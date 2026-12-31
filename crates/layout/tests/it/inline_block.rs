//! Atomic inlines: `inline-block` boxes on lines, sized to fit their
//! content, on the baseline, and placed by the lines they are on.

use gfx::{RectF, SizeF};
use layout::AtomicInline;

use crate::page::{Laid, lay_out};

impl Laid {
    /// The baselines of the runs on `id`'s lines, in LayoutView
    /// coordinates, line by line.
    fn baselines(&self, id: &str) -> Vec<Vec<f32>> {
        let origin = self.origin(id);
        self.fragment(id)
            .lines
            .iter()
            .map(|line| line.runs.iter().map(|r| origin.y + r.baseline).collect())
            .collect()
    }
}

const AHEM: &str = "<style>body { margin: 0 } div { font: 20px/1 Ahem }
    span { display: inline-block }</style>";

#[test]
fn sized_to_fit_their_content() {
    let laid = lay_out(&format!(
        "{AHEM}<div>A<span id=a>BB</span>C<span id=b style='width: 60px'>D</span>E<span id=c
           style='padding: 4px; border: 2px solid; margin: 0 5px'>F</span></div>
         <div style='width: 100px'><span id=wraps>XX XX XX</span></div>
         <div style='width: 10px'><span id=narrow>XX XX</span></div>
         <div style='width: 200px'><span id=half style='width: 50%'>X</span></div>
         <div style='width: 100px'><span id=text-margins style='margin: 0 10px'>XX XX XX</span></div>
         <div style='width: 100px'><span id=block-margins style='margin: 0 10px'><div>XX XX XX</div></span></div>
         <div><span id=fits><span style='margin: 0 10px'>XX</span></span></div>"
    ));
    // As wide as its text, on the line after `A`; 6px down, as `#c`'s
    // padding and border above its baseline make the line taller.
    assert_eq!(laid.rect("a"), RectF::new(20.0, 6.0, 40.0, 20.0));
    assert_eq!(laid.rect("b"), RectF::new(80.0, 6.0, 60.0, 20.0));
    // Its border box after its left margin.
    assert_eq!(laid.rect("c"), RectF::new(165.0, 0.0, 32.0, 32.0));
    // No wider than the room: its text wraps inside it, `XX XX` filling
    // the first line.
    assert_eq!(laid.rect("wraps").size(), SizeF::new(100.0, 40.0));
    // No narrower than its longest word.
    assert_eq!(laid.rect("narrow").size(), SizeF::new(40.0, 40.0));
    // A percentage of the line's containing block.
    assert_eq!(laid.rect("half").width, 100.0);
    // In the room its margins leave: 80px, a line for each `XX`.
    assert_eq!(laid.rect("text-margins").size(), SizeF::new(80.0, 60.0));
    assert_eq!(laid.rect("block-margins").size(), SizeF::new(80.0, 60.0));
    // What it adds to the max-content width of an inline-block around it:
    // its own, and its margins.
    assert_eq!(laid.rect("fits").width, 60.0);
}

/// An intrinsic size keyword for its `width` sizes it from its content,
/// whatever the room (Blink's `ComputeInlineSizeFromKeyword`): `min-content`
/// as its longest word, `max-content` as its line unbroken, `fit-content`
/// as `auto`. Its min-content and max-content contributions are that size
/// too, and a float on a line is sized the same way.
#[test]
fn intrinsic_size_keywords() {
    let laid = lay_out(&format!(
        "{AHEM}<div style='width: 300px'><span id=min style='width: min-content'>XX XXX</span></div>
         <div style='width: 300px'><span id=min-block style='width: min-content'><div>XX XXX</div></span></div>
         <div style='width: 50px'><span id=max style='width: max-content'>XX XXX</span></div>
         <div style='width: 100px'><span id=fit style='width: fit-content'>XX XXX X</span></div>
         <div><span id=around><span style='width: min-content'>XX XXX</span></span></div>
         <div style='width: 300px'>A<span id=float style='float: left; width: min-content'>XX XXX</span></div>"
    ));
    assert_eq!(laid.rect("min").size(), SizeF::new(60.0, 40.0));
    assert_eq!(laid.rect("min-block").size(), SizeF::new(60.0, 40.0));
    // Wider than the room.
    assert_eq!(laid.rect("max").size(), SizeF::new(120.0, 20.0));
    // The room, between its min-content and max-content widths.
    assert_eq!(laid.rect("fit").size(), SizeF::new(100.0, 40.0));
    // The max-content width of the inline-block around it is its
    // min-content width.
    assert_eq!(laid.rect("around").width, 60.0);
    assert_eq!(laid.rect("float").size(), SizeF::new(60.0, 40.0));
}

#[test]
fn on_the_baseline() {
    let laid = lay_out(&format!(
        "{AHEM}<div id=lines>X<span id=two>A<br>B</span>Y</div>
         <div id=clips>X<span id=clipped style='overflow: hidden'>A<br>B</span>Y</div>
         <div id=clip>X<span id=clip-only style='overflow: clip'>A<br>B</span>Y</div>
         <div id=empty>X<span id=nothing style='height: 30px'></span>Y</div>
         <div id=blocks>X<span id=nested><div>A</div><div>B</div></span>Y</div>
         <div id=margin>X<span id=below style='margin-top: 10px'>A</span>Y</div>
         <div id=out-of-flow>X<span style='position: relative'><div>A</div><div style='position: absolute; top: 50px'>B</div></span>Y</div>
         <div id=only-oof>X<span id=oof style='height: 30px; position: relative'><div style='position: absolute'>B</div></span>Y</div>
         <div id=oof-after>X<span style='position: relative'>A<br><b style='position: absolute'>B</b></span>Y</div>
         <div id=break>X<span><br></span>Y</div>
         <div id=nested-atomic>X<span><span>A</span></span>Y</div>"
    ));
    // Its last line's baseline on the line's: 36px down, and the line as
    // tall as it.
    let top = laid.rect("lines").y;
    assert_eq!(laid.rect("two"), RectF::new(20.0, top, 20.0, 40.0));
    assert_eq!(laid.baselines("lines")[0], [top + 36.0, top + 36.0]);
    // A scroll container, or one with no line: its bottom margin edge.
    let top = laid.rect("clips").y;
    assert_eq!(laid.rect("clipped").y, top);
    assert_eq!(laid.baselines("clips")[0], [top + 40.0, top + 40.0]);
    // `overflow: clip` isn't a scroll container: its last line's, as
    // with `visible` (Blink's `IsOverflowVisibleOrClip`).
    let top = laid.rect("clip").y;
    assert_eq!(laid.baselines("clip")[0], [top + 36.0, top + 36.0]);
    let top = laid.rect("empty").y;
    assert_eq!(laid.baselines("empty")[0], [top + 30.0, top + 30.0]);
    // The last line of its last block.
    let top = laid.rect("blocks").y;
    assert_eq!(laid.rect("nested").height, 40.0);
    assert_eq!(laid.baselines("blocks")[0], [top + 36.0, top + 36.0]);
    // Its margin box on the line: the baseline below its top margin.
    let top = laid.rect("margin").y;
    assert_eq!(laid.rect("below").y, top + 10.0);
    assert_eq!(laid.baselines("margin")[0], [top + 26.0, top + 26.0]);
    // An out-of-flow last child has no say, even laid out already (it is
    // the containing block): the last in-flow one's.
    let top = laid.rect("out-of-flow").y;
    assert_eq!(laid.baselines("out-of-flow")[0], [top + 16.0, top + 16.0]);
    // A line with only out-of-flow boxes is empty: it gives no baseline
    // (Blink's empty line box), so one with nothing else has none, its
    // bottom margin edge on the line's; one after the last line of text
    // leaves that line's. A forced break alone isn't empty.
    let top = laid.rect("only-oof").y;
    assert_eq!(laid.rect("oof").y, top);
    assert_eq!(laid.baselines("only-oof")[0], [top + 30.0, top + 30.0]);
    let top = laid.rect("oof-after").y;
    assert_eq!(laid.rect("oof-after").height, 20.0);
    assert_eq!(laid.baselines("oof-after")[0], [top + 16.0, top + 16.0]);
    assert_eq!(laid.rect("break").height, 20.0);
    // Nor is an atomic inline alone: the one inside gives its baseline.
    assert_eq!(laid.rect("nested-atomic").height, 20.0);
}

/// What a flex or grid container in it stands on: its first line or row,
/// also where it scrolls, and nothing without an item; what other boxes
/// that aren't of text do.
#[test]
fn on_a_containers_or_a_clipped_boxs_baseline() {
    let laid = lay_out(&format!(
        "{AHEM}<style>i {{ display: block; height: 60px }} u {{ display: block }}
           .flex {{ display: flex }} .grid {{ display: grid }} .end {{ align-items: end }}
           .hidden {{ overflow: hidden }}</style>
         <div id=flex>X<span><i class='flex end'><b>A</b></i></span></div>
         <div id=flex-hidden>X<span><i class='flex end hidden'><b>A</b></i></span></div>
         <div id=flex-below>X<span><i class='flex end hidden' style='margin: 5px 0; padding-bottom: 7px'><b>A</b></i></span></div>
         <div id=grid-hidden>X<span><i class='grid end hidden'><b>A</b></i></span></div>
         <div id=first-item>X<span><i class='flex hidden'><b>A</b><b style='align-self: end'>B</b></i></span></div>
         <div id=first-line>X<span><i class=flex style='flex-direction: column'><b>A</b><b>B</b></i></span></div>
         <div id=first-row>X<span><i class=grid><b>A</b><b>B</b></i></span></div>
         <div id=in-a-block>X<span><u><i class='flex end hidden'><b>A</b></i></u></span></div>
         <div id=no-item>X<span>A<i class='flex hidden'></i></span></div>
         <div id=contained>X<span>A<i class=flex style='contain: layout'><b>A</b></i></span></div>
         <div id=block-hidden>X<span><i class=hidden>A</i></span></div>
         <div id=block-clip>X<span><i style='overflow: clip'>A</i></span></div>
         <div id=replaced>X<span>A<canvas class=hidden style='display: block; height: 60px'></canvas></span></div>
         <div id=foreign>X<span>A<svg style='display: block; height: 60px'><foreignObject width=60 height=60><p>B</p></foreignObject></svg></span></div>
         <div id=video>X<span>A<video controls style='display: block; height: 60px'></video></span></div>
         <div id=short>X<span><i class='flex hidden' style='height: 30px; margin-top: 3px'><b style='margin-top: 40px'>A</b></i></span></div>
         <div id=short-clip>X<span><i class=flex style='overflow: clip; height: 30px; margin-top: 3px'><b style='margin-top: 40px'>A</b></i></span></div>
         <div id=short-inline>X<b class=hidden style='display: inline-flex; height: 30px'><b style='margin-top: 40px'>A</b></b></div>
         <div id=float>X<span>A<u><u style='float: left; margin-top: 30px'>B</u></u></span></div>
         <div id=button>X<span><button class=hidden style='display: block; font: inherit; height: 60px; padding: 0; border: 0'>A</button></span></div>"
    ));
    let baseline = |id: &str| laid.baselines(id)[0][0] - laid.rect(id).y;
    // Its item's line at its end: 40px down, and 16px to the baseline.
    assert_eq!(baseline("flex"), 56.0);
    assert_eq!(baseline("flex-hidden"), 56.0);
    assert_eq!(baseline("flex-below"), 61.0);
    assert_eq!(baseline("grid-hidden"), 56.0);
    assert_eq!(baseline("first-item"), 16.0);
    assert_eq!(baseline("first-line"), 16.0);
    assert_eq!(baseline("first-row"), 16.0);
    assert_eq!(baseline("in-a-block"), 56.0);
    // The text's before it.
    assert_eq!(baseline("no-item"), 16.0);
    assert_eq!(baseline("contained"), 16.0);
    // A block that scrolls: its bottom margin edge; one that only clips:
    // its line.
    assert_eq!(baseline("block-hidden"), 60.0);
    assert_eq!(baseline("block-clip"), 16.0);
    // A replaced element has none, whatever is laid out in it, nor does it
    // scroll; nor does a button.
    assert_eq!(baseline("replaced"), 16.0);
    assert_eq!(baseline("foreign"), 16.0);
    assert_eq!(baseline("video"), 16.0);
    assert_eq!(baseline("button"), 36.0);
    // Not below a container that scrolls, or a button.
    assert_eq!(baseline("short"), 33.0);
    assert_eq!(baseline("short-clip"), 59.0);
    assert_eq!(baseline("short-inline"), 30.0);
    // A float has no say.
    assert_eq!(baseline("float"), 16.0);
}

/// A form control in it, a block: its text's, centered in it, though it
/// has an `overflow`; one that shows none has no say, and one that scrolls
/// is on its bottom margin edge.
#[test]
fn on_a_controls_text() {
    let laid = lay_out(&format!(
        "{AHEM}<style>input, select, textarea, audio {{ display: block; box-sizing: border-box; font: inherit;
           width: 60px; height: 60px; border: solid; border-width: 1px 0 3px; padding: 2px 0 4px; margin: 5px 0 6px }}
           .hidden {{ overflow: hidden }}</style>
         <div id=field>X<span>A<input></span></div>
         <div id=field-hidden>X<span>A<input class=hidden></span></div>
         <div id=menu>X<span>A<select><option>B</select></span></div>
         <div id=menu-hidden>X<span>A<select class=hidden><option>B</select></span></div>
         <div id=area>X<span>A<textarea></textarea></span></div>
         <div id=slider>X<span>A<input type=range></span></div>
         <div id=box>X<span>A<input type=checkbox></span></div>
         <div id=player>X<span>A<audio controls></audio></span></div>"
    ));
    let baseline = |id: &str| laid.baselines(id)[0][0] - laid.rect(id).y;
    // 20px of text, 5px of margin, 3px to its content box, 50px high, its
    // 20px line in its middle, and 16px.
    for id in ["field", "field-hidden", "menu", "menu-hidden"] {
        assert_eq!(baseline(id), 59.0, "{id}");
    }
    assert_eq!(baseline("area"), 91.0);
    for id in ["slider", "box", "player"] {
        assert_eq!(baseline(id), 16.0, "{id}");
    }
}

/// Its own layout alone changes the baseline of a container in it.
#[test]
fn a_containers_baseline_is_its_last_layouts() {
    let page = |align: &str| {
        format!(
            "{AHEM}<div id=line>X<span><b style='display: flex; height: 60px; align-items: {align}'><i>A</i></b></span></div>"
        )
    };
    for (align, baseline) in [("start", 16.0), ("center", 36.0), ("end", 56.0)] {
        let laid = lay_out(&page(align));
        assert_eq!(laid.baselines("line")[0], [laid.rect("line").y + baseline]);
    }
}

#[test]
fn placed_whole_by_their_lines() {
    let laid = lay_out(&format!(
        "{AHEM}<div id=wrap style='width: 100px'>XX <span id=moved>YYYY</span> Z</div>"
    ));
    // Too wide for what is left of the first line: on the next, whole.
    let top = laid.rect("wrap").y;
    assert_eq!(laid.rect("moved"), RectF::new(0.0, top + 20.0, 80.0, 20.0));
    // It is the block's child, which the second line paints first,
    // before `Z`.
    let wrap = &laid.fragments["wrap"];
    assert_eq!(wrap.children.len(), 1);
    assert_eq!(
        wrap.lines[1].atomic_inlines,
        [AtomicInline {
            child: 0,
            paint_before: 0,
            after_boxes: 0,
            hidden: false,
        }]
    );
    assert!(wrap.lines[0].atomic_inlines.is_empty());
}

#[test]
fn in_an_inline_element_and_an_anonymous_block() {
    let laid = lay_out(&format!(
        "{AHEM}<div id=outer>X<b id=b style='padding: 0 10px'>Y<span id=in>Z</span></b><div>after</div></div>"
    ));
    // After `X`, the inline element's padding and `Y`; it is in the
    // anonymous block around the first run, which holds it.
    assert_eq!(laid.rect("in").x, 50.0);
    let outer = &laid.fragments["outer"];
    assert!(outer.children[0].fragment.node.is_none());
    assert_eq!(outer.children[0].fragment.children.len(), 1);
}

#[test]
fn text_that_fits_exactly_stays_on_one_line() {
    // Lato's advances aren't whole pixels: the width it fits in comes back
    // through its border box and padding with float noise.
    let laid = lay_out(
        "<p style='font: 16px sans-serif'>x<span id=fit style='display: inline-block;
           padding: 4px; border: 2px solid; margin: 0 5px'>About us</span>y</p>",
    );
    assert_eq!(laid.fragments["fit"].lines.len(), 1);
}

#[test]
fn long_text_that_fits_exactly_stays_on_one_line() {
    // The width a long text fits in is what its advances come to, however
    // they are added up when it is measured and when its line is broken:
    // in one run, and in a run for each stretch of a direction (the Hebrew
    // letters have no glyph here, and are runs of their own all the same).
    let phrases = [
        "lorem ipsum, dolor sit amet ",
        "lorem \u{5D0}\u{5D1}\u{5D2} ipsum, \u{5D3}\u{5D4} sit amet ",
    ];
    for phrase in phrases {
        for size in ["13.333px", "16px", "17.3px", "11pt"] {
            for words in [50, 400, 1500, 4000] {
                let text = phrase.repeat(words / 5);
                let laid = lay_out(&format!(
                    "<div style='width: 10000000px'><span id=fit style='display: inline-block;
                       font: {size} sans-serif'>{text}</span></div>"
                ));
                assert_eq!(
                    laid.fragments["fit"].lines.len(),
                    1,
                    "{words} words of {phrase:?} at {size}"
                );
            }
        }
    }
}

#[test]
fn inline_flex_and_grid_containers() {
    let laid = lay_out(&format!(
        "{AHEM}<div>A<b id=flex style='display: inline-flex; margin: 0 10px'><i>XX</i><i>Y</i></b>Z</div>
         <div>A<b id=grid style='display: inline-grid; grid-template-columns: auto auto'><i>XX</i><i>Y</i></b>Z</div>
         <div id=column>A<b id=col style='display: inline-flex; flex-direction: column'><i>X</i><i>Y</i></b>Z</div>
         <div style='width: 100px'><b id=wraps style='display: inline-flex; margin: 0 10px;
           flex-wrap: wrap'><i>XX</i><i>YY</i></b></div>"
    ));
    // As wide as their items, after the margin.
    let flex = laid.rect("flex");
    assert_eq!((flex.x, flex.size()), (30.0, SizeF::new(60.0, 20.0)));
    assert_eq!(laid.rect("grid").size(), SizeF::new(60.0, 20.0));
    // On its first baseline: the first item's, in a column.
    let top = laid.rect("column").y;
    assert_eq!(laid.rect("col").size(), SizeF::new(20.0, 40.0));
    assert_eq!(laid.baselines("column")[0], [top + 16.0, top + 16.0]);
    // Its margins taken off the room once: both items fit on its line.
    assert_eq!(laid.rect("wraps").size(), SizeF::new(80.0, 20.0));
}

#[test]
fn what_resolves_against_its_containing_block_and_its_own_width() {
    let laid = lay_out(&format!(
        "{AHEM}<div id=clipping>X<span id=has-clipper><div style='overflow: hidden; height: 30px;
           margin-bottom: 5px'>A</div></span>Y</div>
         <div><span style='height: 100px'>X<span id=half style='height: 50%'>Y</span></span></div>
         <div><span style='height: 200px; max-height: 100px'>X<span id=clamped
           style='height: 100%'>Y</span></span></div>
         <div style='display: flex; height: 100px'><div>X<span id=stretched
           style='height: 50%'>Y</span></div></div>
         <div><b id=gaps style='display: inline-grid; grid-template-columns: 40px 40px;
           column-gap: 20%'><i id=first></i><i id=second></i></b></div>"
    ));
    // A block in it that clips: its bottom margin edge, not its line.
    let top = laid.rect("clipping").y;
    assert_eq!(laid.baselines("clipping")[0], [top + 35.0, top + 35.0]);
    // Percentages of its containing block's height, when definite: its
    // style's, between its minimum and maximum.
    assert_eq!(laid.rect("half").height, 50.0);
    assert_eq!(laid.rect("clamped").height, 100.0);
    // Or the height layout gives it: a flex item stretched to its line.
    assert_eq!(laid.rect("stretched").height, 50.0);
    // A grid's percentage gap, of the width its tracks give it: 16px.
    assert_eq!(laid.rect("gaps").width, 80.0);
    assert_eq!(laid.rect("second").x - laid.rect("first").x, 56.0);
}

/// An iframe is a replaced element (Blink's `LayoutIFrame`): with no
/// natural size or ratio it is 300×150 (CSS's default object size), plus
/// the UA stylesheet's 2px border; `width` and `height` are presentational
/// hints and `frameborder=0` takes the border off; a percentage width and a
/// grid area size it, the other axis staying 150; its children make no
/// boxes.
#[test]
fn iframes_are_replaced_elements() {
    let laid = lay_out(
        "<body style='margin: 0'>
           <iframe id=plain></iframe>
           <iframe id=sized width=100 height=50 frameborder=0></iframe>
           <iframe id=half style='display: block; width: 50%'></iframe>
           <div style='display: flex'><iframe id=item></iframe></div>
           <div style='display: grid; grid-template: 200px / 400px'><iframe id=cell></iframe></div>
           <iframe id=fallback>text the parser keeps</iframe>",
    );
    assert_eq!(laid.rect("plain").size(), SizeF::new(304.0, 154.0));
    assert_eq!(laid.rect("sized").size(), SizeF::new(100.0, 50.0));
    assert_eq!(laid.rect("half").size(), SizeF::new(404.0, 154.0));
    assert_eq!(laid.rect("item").size(), SizeF::new(304.0, 154.0));
    // No natural size: stretched, unlike an image (css-align 3).
    assert_eq!(laid.rect("cell").size(), SizeF::new(400.0, 200.0));
    assert!(laid.fragments["fallback"].children.is_empty());
    assert!(laid.fragments["fallback"].lines.is_empty());
}

/// A canvas is a replaced element (Blink's `LayoutHTMLCanvas`) as big as
/// its bitmap: its `width` and `height` attributes, 300×150 by default,
/// which aren't presentational hints; a CSS size on one axis keeps its
/// ratio; its fallback content makes no boxes; one 0 wide has no ratio.
#[test]
fn canvases_are_replaced_elements_as_big_as_their_bitmaps() {
    let laid = lay_out(
        "<body style='margin: 0'>
           <canvas id=plain></canvas>
           <canvas id=sized width=100 height=50></canvas>
           <canvas id=wide width=100 height=50 style='width: 200px'></canvas>
           <canvas id=styled width=100 height=50 style='width: 30px; height: 40px'></canvas>
           <canvas id=bad width=-4 height=x></canvas>
           <canvas id=empty width=0 height=50 style='width: 20px'></canvas>
           <div style='display: flex'><canvas id=item width=60 height=30></canvas></div>
           <canvas id=fallback width=10 height=10><p>Your browser has no canvas</p></canvas>",
    );
    assert_eq!(laid.rect("plain").size(), SizeF::new(300.0, 150.0));
    assert_eq!(laid.rect("sized").size(), SizeF::new(100.0, 50.0));
    assert_eq!(laid.rect("wide").size(), SizeF::new(200.0, 100.0));
    assert_eq!(laid.rect("styled").size(), SizeF::new(30.0, 40.0));
    assert_eq!(laid.rect("bad").size(), SizeF::new(300.0, 150.0));
    // No ratio: the height is the natural one.
    assert_eq!(laid.rect("empty").size(), SizeF::new(20.0, 50.0));
    assert_eq!(laid.rect("item").size(), SizeF::new(60.0, 30.0));
    assert_eq!(laid.rect("fallback").size(), SizeF::new(10.0, 10.0));
    assert!(laid.fragments["fallback"].children.is_empty());
    assert!(laid.fragments["fallback"].lines.is_empty());
}

/// A percentage of its containing block's height sizes a replaced element,
/// on a line, among blocks, floated or out of flow, and its width follows
/// through its ratio (CSS 2 § 10.5; Chrome 152's sizes).
#[test]
fn replaced_elements_take_percentages_of_a_definite_height() {
    let canvas = "canvas width=200 height=100";
    let iframe = "iframe frameborder=0";
    let mut cases = vec![];
    for at in [
        "",
        "display: block",
        "float: left",
        "position: absolute; left: 0; top: 0",
    ] {
        let positioned = at.contains("absolute");
        for (container, element, style, expected) in [
            ("height: 300px", canvas, "height: 100%", (600.0, 300.0)),
            (
                "height: 300px",
                canvas,
                "height: 50%; width: 40px",
                (40.0, 150.0),
            ),
            (
                "height: 300px",
                canvas,
                "height: 50%; width: 400px; max-width: 50px",
                (50.0, 150.0),
            ),
            // Its minimum and maximum height aren't its width's.
            (
                "height: 300px",
                canvas,
                "min-height: 50%; width: 40px",
                (40.0, 150.0),
            ),
            (
                "height: 300px",
                canvas,
                "max-height: 10%; width: 400px",
                (400.0, 30.0),
            ),
            (
                "height: 300px",
                canvas,
                "height: calc(100% - 20px)",
                (560.0, 280.0),
            ),
            ("height: 300px", canvas, "min-height: 100%", (600.0, 300.0)),
            ("height: 60px", canvas, "max-height: 100%", (120.0, 60.0)),
            (
                "height: 60px",
                canvas,
                "height: 80px; max-height: 50%",
                (60.0, 30.0),
            ),
            (
                "height: 300px",
                canvas,
                "height: 100%; max-width: 50px",
                (50.0, 300.0),
            ),
            // The ratio is the content box's, whatever `box-sizing`.
            (
                "height: 300px",
                canvas,
                "height: 100%; padding: 10px; border: 1px solid; box-sizing: border-box",
                (578.0, 300.0),
            ),
            (
                "height: 300px",
                canvas,
                "height: 100%; padding: 10px",
                (620.0, 320.0),
            ),
            // The height its ratio gives the containing block.
            (
                "aspect-ratio: 2; width: 200px",
                canvas,
                "height: 50%",
                (100.0, 50.0),
            ),
            ("aspect-ratio: 10", canvas, "height: 100%", (120.0, 60.0)),
            (
                "aspect-ratio: 10; box-sizing: border-box; padding: 10px",
                canvas,
                "height: 100%",
                if positioned {
                    (120.0, 60.0)
                } else {
                    (80.0, 40.0)
                },
            ),
            // With `auto`, the content box's.
            (
                "aspect-ratio: auto 10; box-sizing: border-box; padding: 10px",
                canvas,
                "height: 100%",
                if positioned {
                    (156.0, 78.0)
                } else {
                    (116.0, 58.0)
                },
            ),
            (
                "aspect-ratio: 2; width: 200px; box-sizing: border-box; padding: 20px;
                 border: 5px solid",
                canvas,
                "height: 50%; width: 10px",
                // Out of flow, of the padding box.
                (10.0, if positioned { 45.0 } else { 25.0 }),
            ),
            // One without a ratio keeps its width.
            ("height: 60px", iframe, "height: 100%", (300.0, 60.0)),
            (
                "height: 60px",
                iframe,
                "height: 100%; width: 100%",
                (600.0, 60.0),
            ),
            // A control's is of the same height.
            (
                "height: 60px",
                "textarea",
                "height: 100%; width: 50px; box-sizing: border-box",
                (50.0, 60.0),
            ),
        ] {
            cases.push((container, element, format!("{at}; {style}"), expected));
        }
    }
    let mut html = String::from("<body style='margin: 0; width: 600px'>");
    for (i, (container, element, style, _)) in cases.iter().enumerate() {
        let name = element.split(' ').next().unwrap_or(element);
        html += &format!(
            "<div style='display: flow-root'><div style='position: relative; {container}'>
               <{element} id=e{i} style='{style}'></{name}></div></div>"
        );
    }
    let laid = lay_out(&html);
    for (i, (container, element, style, (width, height))) in cases.iter().enumerate() {
        assert_eq!(
            laid.rect(&format!("e{i}")).size(),
            SizeF::new(*width, *height),
            "{element}, {style} in {container}"
        );
    }
}

/// Whatever makes the containing block's height definite: a `calc()`, its
/// line in a flex container, its track; and where a percentage of it goes
/// between insets and margins.
#[test]
fn percentage_heights_in_flex_items_grid_items_and_between_insets() {
    let canvas = |id: &str, style: &str| {
        format!("<canvas id={id} width=200 height=100 style='height: 100%; {style}'></canvas>")
    };
    let iframe = |id: &str, style: &str| {
        format!(
            "<iframe id={id} frameborder=0 style='position: absolute; inset: 0; height: 50%;
               {style}'></iframe>"
        )
    };
    let laid = lay_out(&format!(
        "<body style='margin: 0; width: 600px; font-size: 0'>
         <div style='height: 200px'><div style='height: calc(50% + 10px)'>{}</div></div>
         <div style='height: 200px'><div style='height: calc(50% + 10px); float: left'>{}</div></div>
         <div style='display: flex; height: 60px'><div>{}</div></div>
         <div style='display: flex; flex-direction: column; height: 60px'>
           <div style='flex: 1; min-height: 0'>{}</div></div>
         <div style='display: flex; flex-direction: column; height: 60px'>
           <div style='flex: 1; min-height: 0; height: fit-content'>{}</div></div>
         <div style='position: relative; height: 60px'>
           <div style='position: absolute; height: stretch'>{}</div></div>
         <div style='display: grid; grid-template-rows: 60px'><div>{}</div></div>
         <div style='display: flex; flex-direction: column; height: 100px; align-items: start'>{}
           <div id=beside style='flex: 0 1 100px'></div></div>
         <div style='width: 300px; height: 60px'>{}{}</div>
         <div style='height: 60px'><div id=shrunk style='float: left; height: 100%'>{}</div></div>
         <div id=narrow style='width: min-content; height: 60px'>{}</div>
         <div style='position: relative; height: 60px'>{}{}{}{}{}{}{}{}</div>",
        canvas("calc", ""),
        canvas("float-calc", "display: block"),
        canvas("item", "display: block"),
        canvas("column-item", "display: block"),
        canvas("flexed", ""),
        canvas("stretched", ""),
        canvas("cell", "display: block"),
        canvas("kept", "min-height: 70%"),
        canvas("centered", "display: block; margin: 0 auto"),
        canvas("justified", "display: block; justify-self: stretch"),
        canvas("wider", "display: block; min-width: 150%"),
        canvas("compressed", "display: block; max-width: 100%"),
        iframe("inset", ""),
        iframe("tall", "align-self: stretch"),
        iframe("wide", "justify-self: stretch"),
        iframe(
            "stretch",
            "left: 10px; right: 10px; width: stretch; justify-self: center"
        ),
        iframe("end", "justify-self: end; align-self: end"),
        iframe("wide-given", "width: 100px; justify-self: stretch"),
        iframe("end-given", "width: 100px; justify-self: end"),
        iframe(
            "tall-auto",
            "height: auto; min-height: 50%; align-self: stretch"
        ),
    ));
    for id in ["calc", "float-calc"] {
        assert_eq!(laid.rect(id).size(), SizeF::new(220.0, 110.0), "{id}");
    }
    for id in [
        "item",
        "column-item",
        "flexed",
        "stretched",
        "cell",
        "centered",
    ] {
        assert_eq!(laid.rect(id).size(), SizeF::new(120.0, 60.0), "{id}");
    }
    assert_eq!(laid.rect("centered").x, 90.0);
    assert_eq!(laid.rect("justified").size(), SizeF::new(300.0, 60.0));
    // Its percentage `min-width` is of the width it gives its container.
    assert_eq!(laid.rect("shrunk").width, 120.0);
    assert_eq!(laid.rect("wider").size(), SizeF::new(180.0, 60.0));
    // An item is a flex container's to size: shrunk down to its minimum.
    assert_eq!(laid.rect("kept").size(), SizeF::new(140.0, 70.0));
    assert_eq!(laid.rect("beside").height, 30.0);
    // A percentage `max-width` takes no room in a min-content width.
    assert_eq!(laid.rect("narrow").width, 0.0);
    assert_eq!(laid.rect("compressed").width, 0.0);
    // A percentage isn't `auto`, which alone stretches.
    let top = laid.rect("inset").y;
    let at = |id| {
        let rect = laid.rect(id);
        (rect.x, rect.y - top, rect.width, rect.height)
    };
    assert_eq!(at("inset"), (0.0, 0.0, 300.0, 30.0));
    assert_eq!(at("tall"), (0.0, 0.0, 300.0, 30.0));
    assert_eq!(at("wide"), (0.0, 0.0, 600.0, 30.0));
    assert_eq!(at("stretch"), (10.0, 0.0, 580.0, 30.0));
    assert_eq!(at("end"), (300.0, 30.0, 300.0, 30.0));
    assert_eq!(at("wide-given"), (0.0, 0.0, 100.0, 30.0));
    assert_eq!(at("end-given"), (500.0, 0.0, 100.0, 30.0));
    assert_eq!(at("tall-auto"), (0.0, 0.0, 300.0, 60.0));
}

/// How narrow a percentage lets an element be: a replaced element by its
/// `width` or `max-width`, a control by its `width` alone (Chrome 152).
#[test]
fn percentages_that_narrow_a_replaced_element_or_control() {
    for at in ["", "display: block; height: 50%"] {
        let narrowest = |element: &str, style: &str| {
            let laid = lay_out(&format!(
                "<body style='margin: 0; font-size: 0'><div style='height: 90px'><div id=around
                   style='height: 100%; width: min-content'><{element}
                   style='border: 0; padding: 0; {at}; {style}'></{element}></div></div>"
            ));
            laid.rect("around").width
        };
        for element in ["canvas", "iframe"] {
            assert!(narrowest(element, "") > 0.0);
            assert_eq!(narrowest(element, "width: 50%"), 0.0, "{element} {at}");
            assert_eq!(narrowest(element, "max-width: 50%"), 0.0, "{element} {at}");
        }
        for element in ["textarea", "select"] {
            let auto = narrowest(element, "width: 70px");
            assert_eq!(auto, 70.0);
            assert_eq!(narrowest(element, "width: 50%"), 0.0, "{element} {at}");
            let limited = narrowest(element, "width: 70px; max-width: 50%");
            assert_eq!(limited, 70.0, "{element} {at}");
        }
    }
}

/// With no definite height to be of, a percentage height is `auto` and a
/// percentage `min-height` or `max-height` none.
#[test]
fn percentage_heights_of_no_definite_height_are_auto() {
    let containers = [
        "",
        "min-height: 300px",
        "max-height: 60px",
        "position: absolute",
        "position: absolute; height: fit-content",
        "height: fit-content",
        "float: left; height: min-content",
        "float: left",
        "display: inline-block",
    ];
    let cases: Vec<(&str, &str)> = ["", "display: block", "float: left"]
        .into_iter()
        .flat_map(|at| containers.map(|container| (at, container)))
        .collect();
    let mut html = String::from("<body style='margin: 0; width: 600px; font-size: 0'>");
    for (i, (at, container)) in cases.iter().enumerate() {
        html += &format!(
            "<div style='display: flow-root'><div id=c{i} style='{container}'><canvas id=half{i}
               width=200 height=100 style='{at}; height: 50%'></canvas></div></div>
             <div style='display: flow-root'><div style='{container}'><canvas id=clamped{i}
               width=200 height=100 style='{at}; min-height: 200%; max-height: 10%'></canvas></div>
             </div>"
        );
    }
    let laid = lay_out(&html);
    for (i, (at, container)) in cases.iter().enumerate() {
        let natural = SizeF::new(200.0, 100.0);
        let what = format!("{at} in {container}");
        assert_eq!(laid.rect(&format!("half{i}")).size(), natural, "{what}");
        assert_eq!(laid.rect(&format!("clamped{i}")).size(), natural, "{what}");
        // Nor does it make the container wider or narrower.
        if container.contains("absolute") || container.contains("float") {
            assert_eq!(laid.rect(&format!("c{i}")).width, 200.0, "{what}");
        }
    }
    // With only a ratio, it is as wide as the containing block then.
    let laid = lay_out(
        "<body style='margin: 0'>
           <div style='width: 100px'><svg id=block viewBox='0 0 2 1'
             style='display: block; height: 100%'></svg></div>
           <div style='width: 100px'><svg id=inline viewBox='0 0 2 1' style='height: 100%'></svg></div>
           <div style='width: 100px; height: 30px'><svg id=definite viewBox='0 0 2 1'
             style='height: 100%'></svg></div>",
    );
    assert_eq!(laid.rect("block").size(), SizeF::new(100.0, 50.0));
    assert_eq!(laid.rect("inline").size(), SizeF::new(100.0, 50.0));
    assert_eq!(laid.rect("definite").size(), SizeF::new(60.0, 30.0));
}

/// Beside a block, what is on a line is in an anonymous block: percentage
/// heights there are of the block's around it (CSS 2 § 9.2.1.1), as wide
/// as its content where it is shrunk to fit.
#[test]
fn percentage_heights_in_an_anonymous_block_are_of_its_parents() {
    let laid = lay_out(
        "<body style='margin: 0; font-size: 0'>
         <div style='height: 300px'><p style='margin: 0; height: 10px'></p>
           <canvas id=inline width=200 height=100 style='height: 100%'></canvas>
           <b id=atomic style='display: inline-block; height: 50%; width: 5px'></b>
           <canvas id=float width=20 height=10 style='float: left; height: 100%'></canvas></div>
         <div style='overflow: hidden'>
         <div id=fits style='float: left; height: 60px'><p style='margin: 0'></p>
           <canvas id=in-fits width=200 height=100 style='height: 100%'></canvas></div>
         <div id=fits-block style='float: left; height: 60px'>
           <canvas id=block width=200 height=100 style='display: block; height: 100%'></canvas></div>
         <div id=fits-line style='float: left; height: 60px'>
           <canvas width=200 height=100 style='height: 100%'></canvas></div>
         <div id=fits-floats style='float: left; height: 60px'>.
           <canvas width=200 height=100 style='height: 100%; float: left'></canvas></div>
         <div style='height: 80px'><div id=fits-calc style='float: left; height: calc(50% + 20px)'>
           <p style='margin: 0'></p><canvas width=200 height=100 style='height: 100%'></canvas>
         </div></div>
         <div id=fits-padded style='float: left; height: 60px; padding: 10px'>
           <canvas width=200 height=100 style='height: 100%'></canvas></div></div>",
    );
    assert_eq!(laid.rect("inline").size(), SizeF::new(600.0, 300.0));
    assert_eq!(laid.rect("atomic").height, 150.0);
    assert_eq!(laid.rect("float").size(), SizeF::new(600.0, 300.0));
    let fitted = SizeF::new(120.0, 60.0);
    assert_eq!(laid.rect("in-fits").size(), fitted);
    assert_eq!(laid.rect("block").size(), fitted);
    for id in [
        "fits",
        "fits-block",
        "fits-line",
        "fits-floats",
        "fits-calc",
    ] {
        assert_eq!(laid.rect(id).size(), fitted, "{id}");
    }
    assert_eq!(laid.rect("fits-padded").size(), SizeF::new(140.0, 80.0));
}

/// Atomic inline-blocks and replaced canvases honor `fit-content(<lp>)`,
/// `stretch` / `-webkit-fill-available`, and keyword `min-width` / `max-width`.
#[test]
fn atomic_inline_and_replaced_sizing_keywords() {
    let laid = lay_out(&format!(
        "{AHEM}
         <div style='width: 200px'>
           <span id=ib-stretch style='width: stretch; margin: 0 10px'>X</span>
         </div>
         <div style='width: 200px'>
           <span id=ib-fit-px style='width: fit-content(80px)'>XX XXX X</span>
         </div>
         <div style='width: 200px'>
           <span id=ib-fit-pct style='width: fit-content(40%)'>XX XXX X</span>
         </div>
         <div style='width: 200px'>
           <span id=ib-min-max style='width: 20px; min-width: max-content'>XX XXX</span>
         </div>
         <div style='width: 200px'>
           <span id=ib-max-min style='width: 180px; max-width: min-content'>XX XXX</span>
         </div>
         <div style='width: 200px'>
           <span id=ib-max-stretch style='width: 260px; max-width: stretch; margin: 0 15px'>X</span>
         </div>
         <div style='width: 200px'>
           <canvas id=cv-stretch width=100 height=50 style='width: -webkit-fill-available; margin: 0 20px'></canvas>
         </div>
         <div style='width: 200px'>
           <canvas id=cv-stretch-maxh width=100 height=50 style='width: stretch; max-height: 40px'></canvas>
         </div>
         <div style='width: 200px'>
           <canvas id=cv-max-min width=80 height=40 style='width: 160px; max-width: min-content'></canvas>
         </div>
         <div style='width: 200px'>
           <canvas id=cv-min-max width=100 height=50 style='width: 40px; min-width: max-content'></canvas>
         </div>"
    ));
    assert_eq!(laid.rect("ib-stretch").width, 180.0);
    assert_eq!(laid.rect("ib-fit-px").width, 80.0);
    assert_eq!(laid.rect("ib-fit-pct").width, 80.0);
    assert_eq!(laid.rect("ib-min-max").width, 120.0);
    assert_eq!(laid.rect("ib-max-min").width, 60.0);
    assert_eq!(laid.rect("ib-max-stretch").width, 170.0);
    // Replaced canvas keeps its 2:1 natural ratio under `stretch` and keyword bounds.
    assert_eq!(laid.rect("cv-stretch").size(), SizeF::new(160.0, 80.0));
    // Definite `width: stretch` keeps stretched width when `max-height` clamps height.
    assert_eq!(laid.rect("cv-stretch-maxh").size(), SizeF::new(200.0, 40.0));
    assert_eq!(laid.rect("cv-max-min").size(), SizeF::new(80.0, 40.0));
    assert_eq!(laid.rect("cv-min-max").size(), SizeF::new(100.0, 50.0));
}

/// Replaced canvases honor `aspect-ratio` with `contain: size`, `box-sizing:
/// border-box` (standalone `<ratio>` vs `auto <ratio>`), auto-auto intrinsic
/// width transfer, degenerate fallback, and flex item measurement.
#[test]
fn aspect_ratio_replaced_elements_and_containment() {
    let laid = lay_out(
        "<body style='margin: 0'>
           <canvas id=contain-hint width=250 height=100 style='contain: size; width: 100px; height: auto'></canvas>
           <canvas id=contain-override width=200 height=100 style='contain: size; width: 100px; aspect-ratio: auto 1 / 1'></canvas>
           <canvas id=contain-auto width=200 height=100 style='contain: size; width: 100px; aspect-ratio: auto'></canvas>
           <canvas id=bb-ratio width=100 height=100 style='width: 100px; padding: 10px; box-sizing: border-box; aspect-ratio: 2 / 1'></canvas>
           <canvas id=bb-auto width=100 height=100 style='width: 100px; padding: 10px; box-sizing: border-box; aspect-ratio: auto 2 / 1'></canvas>
           <canvas id=auto-both width=50 height=25 style='aspect-ratio: 1'></canvas>
           <canvas id=degen width=80 height=40 style='width: 120px; aspect-ratio: 0 / 1'></canvas>
           <div style='display: flex'>
             <canvas id=flex-cv width=100 height=100 style='width: 120px; aspect-ratio: 2 / 1'></canvas>
           </div>
         </body>",
    );
    assert_eq!(laid.rect("contain-hint").size(), SizeF::new(100.0, 40.0));
    assert_eq!(
        laid.rect("contain-override").size(),
        SizeF::new(100.0, 100.0)
    );
    assert_eq!(laid.rect("contain-auto").size(), SizeF::new(100.0, 0.0));
    assert_eq!(laid.rect("bb-ratio").size(), SizeF::new(100.0, 50.0));
    assert_eq!(laid.rect("bb-auto").size(), SizeF::new(100.0, 100.0));
    assert_eq!(laid.rect("auto-both").size(), SizeF::new(50.0, 50.0));
    assert_eq!(laid.rect("degen").size(), SizeF::new(120.0, 60.0));
    assert_eq!(laid.rect("flex-cv").size(), SizeF::new(120.0, 60.0));
}
