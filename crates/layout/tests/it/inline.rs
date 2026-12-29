//! Inline layout with Ahem, where every glyph is a 1em square: line boxes,
//! wrapping, white space, line height, alignment, forced breaks and
//! anonymous blocks.

use std::sync::Arc;

use dom::{QualifiedName, names};
use gfx::{NodeId, PointF, RectF, SizeF};
use layout::{BoxFragment, BoxRole, LineEndKind};

use crate::page::{Page, VIEWPORT, font_of};

fn lay_out(html: &str) -> Arc<BoxFragment> {
    lay_out_counting(html).0
}

/// Also how many times it broke lines.
fn lay_out_counting(html: &str) -> (Arc<BoxFragment>, usize) {
    let laid = crate::page::lay_out(html);
    (laid.view, laid.layout.lines_broken)
}

/// A line in LayoutView coordinates, with its runs' glyph x positions.
#[derive(Debug, PartialEq)]
struct Line {
    rect: RectF,
    baseline: Vec<f32>,
    glyph_x: Vec<f32>,
}

/// Where each glyph of `html`'s first line starts.
pub(crate) fn first_line_glyph_x(html: &str) -> Vec<f32> {
    lines(&lay_out(html)).swap_remove(0).glyph_x
}

fn lines(view: &BoxFragment) -> Vec<Line> {
    fn walk(fragment: &BoxFragment, origin: PointF, out: &mut Vec<Line>) {
        for line in &fragment.lines {
            let r = line.rect;
            out.push(Line {
                rect: RectF::new(origin.x + r.x, origin.y + r.y, r.width, r.height),
                baseline: line
                    .runs
                    .iter()
                    .map(|run| origin.y + run.baseline)
                    .collect(),
                glyph_x: line
                    .runs
                    .iter()
                    .flat_map(|run| run.glyphs().map(move |(_, p)| origin.x + p.x))
                    .collect(),
            });
        }
        for child in &fragment.children {
            let at = PointF::new(origin.x + child.offset.x, origin.y + child.offset.y);
            walk(&child.fragment, at, out);
        }
    }
    let mut out = Vec::new();
    walk(view, PointF::new(0.0, 0.0), &mut out);
    out
}

/// The widths of the boxes with lines, in tree order.
fn line_box_widths(view: &BoxFragment) -> Vec<f32> {
    fn walk(fragment: &BoxFragment, out: &mut Vec<f32>) {
        if !fragment.lines.is_empty() {
            out.push(fragment.size.width);
        }
        for child in &fragment.children {
            walk(&child.fragment, out);
        }
    }
    let mut out = Vec::new();
    walk(view, &mut out);
    out
}

const AHEM: &str = "<style>html, body { margin: 0 } div { font: 20px/1 Ahem }</style>";

#[test]
fn one_glyph_is_a_square() {
    let l = lines(&lay_out(&format!("{AHEM}<div>X</div>")));
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].rect, RectF::new(0.0, 0.0, 20.0, 20.0));
    // Ahem's ascent is 0.8em.
    assert_eq!(l[0].baseline, [16.0]);
    assert_eq!(l[0].glyph_x, [0.0]);
}

#[test]
fn wraps_at_spaces() {
    let l = lines(&lay_out(&format!(
        "{AHEM}<div style='width: 100px'>XX XX XX</div>"
    )));
    let rects: Vec<RectF> = l.iter().map(|l| l.rect).collect();
    assert_eq!(
        rects,
        [
            RectF::new(0.0, 0.0, 100.0, 20.0),
            RectF::new(0.0, 20.0, 40.0, 20.0)
        ]
    );
    // The space between the lines hangs off the end of the first: it is
    // still a (blank) glyph, at 100, but not part of the line's width.
    assert_eq!(l[0].glyph_x, [0.0, 20.0, 40.0, 60.0, 80.0, 100.0]);
    assert_eq!(l[1].glyph_x, [0.0, 20.0]);
}

#[test]
fn white_space() {
    let normal = lines(&lay_out(&format!("{AHEM}<div>  X  \n\t X  </div>")));
    assert_eq!(normal.len(), 1);
    assert_eq!(normal[0].glyph_x, [0.0, 20.0, 40.0]);
    let pre = lines(&lay_out(&format!(
        "{AHEM}<div style='white-space: pre'> X  X\nX</div>"
    )));
    assert_eq!(pre.len(), 2);
    assert_eq!(pre[0].glyph_x, [0.0, 20.0, 40.0, 60.0, 80.0]);
    assert_eq!(pre[1].rect.y, 20.0);
    let nowrap = lines(&lay_out(&format!(
        "{AHEM}<div style='width: 50px; white-space: nowrap'>XX XX XX</div>"
    )));
    assert_eq!(nowrap.len(), 1);
    assert_eq!(nowrap[0].rect.width, 160.0);
}

/// `letter-spacing` goes after every character (the last too, as in
/// Chrome), `word-spacing` after every space, `text-indent` before the
/// element's first line only (a percentage of the containing block's
/// width); the spacing counts in the intrinsic widths.
#[test]
fn spacing_and_indent() {
    let l = lines(&lay_out(&format!(
        "{AHEM}<div style='letter-spacing: 5px'>XX<span style='letter-spacing: normal'>XX</span></div>
         <div style='word-spacing: 10px'>X X<span style='word-spacing: normal'>X X</span></div>
         <div style='text-indent: 30px'>X<br>X</div>
         <div style='width: 100px; text-indent: 10%'>X</div>
         <div><div style='display: inline-block; letter-spacing: 5px'>XX</div></div>
         <div style='text-indent: 30px'>X<div style='height: 10px'></div>X</div>"
    )));
    // `normal` in a spaced element is 0, not the parent's.
    assert_eq!(l[0].glyph_x, [0.0, 25.0, 50.0, 70.0]);
    assert_eq!(l[1].glyph_x, [0.0, 20.0, 50.0, 70.0, 90.0, 110.0]);
    assert_eq!(l[2].glyph_x, [30.0]);
    assert_eq!(l[3].glyph_x, [0.0]);
    assert_eq!(l[4].glyph_x, [10.0]);
    let inline_block = l
        .iter()
        .find(|l| l.glyph_x == [0.0, 25.0] && l.rect.y > 0.0);
    assert_eq!(inline_block.map(|l| l.rect.width), Some(50.0));
    // The first anonymous block's line is the element's first formatted
    // line, the one after the block isn't.
    let anonymous: Vec<&[f32]> = l[l.len() - 2..].iter().map(|l| &l.glyph_x[..]).collect();
    assert_eq!(anonymous, [&[30.0][..], &[0.0]]);
}

/// An anonymous block's first line is its element's first formatted line,
/// and indented, unless a block box comes before it in the flow: a float
/// or an out-of-flow box doesn't count, and a block in an inline element
/// is as any. An anonymous flex or grid item's is always indented
/// (Chrome).
#[test]
fn the_first_anonymous_block_is_indented() {
    let l = lines(&lay_out(&format!(
        "{AHEM}<div style='text-indent: 30px'><div style='float: left; width: 10px; height: 10px'></div>X<div></div></div>
         <div style='text-indent: 30px'><div style='position: absolute'></div>X<div></div></div>
         <div style='display: flex; text-indent: 30px'>X<div></div></div>
         <div style='display: flex; text-indent: 30px'><div></div>X</div>
         <div style='display: grid; text-indent: 30px'><div></div>X</div>
         <div style='text-indent: 30px'><span>X<div></div>X</span></div>
         <div style='text-indent: 30px'><div style='height: 10px'></div><div style='float: left; width: 10px; height: 10px'></div>X</div>"
    )));
    let x: Vec<f32> = l.iter().map(|l| l.glyph_x[0]).collect();
    // Beside the 10px floats, the first indented and the last not.
    assert_eq!(x, [40.0, 30.0, 30.0, 30.0, 30.0, 30.0, 0.0, 10.0]);
}

/// A preserved tab reaches the next tab stop from the line's start edge
/// (`text-indent` included): every 8 spaces by default, `tab-size` spaces
/// (with letter spacing) or px; one nearer than half a space goes on to
/// the stop after it. The tabs count in a line that wraps, and in the
/// intrinsic widths, from where they are on each of their lines.
#[test]
fn tabs_reach_the_next_tab_stop() {
    let laid = lay_out(&format!(
        "{AHEM}<div style='white-space: pre'>X\tX</div>
         <div style='white-space: pre; tab-size: 4'>X\tX\tX</div>
         <div style='white-space: pre; tab-size: 2; letter-spacing: 5px'>X\tX</div>
         <div style='white-space: pre; tab-size: 50px'>X\tXX\tX</div>
         <div style='white-space: pre; tab-size: 25px'>X\tX</div>
         <div style='white-space: pre; tab-size: 4; text-indent: 10px'>X\tX</div>
         <div style='white-space: pre-wrap; width: 100px; tab-size: 4'>XXXX XX\tX</div>
         <div style='width: max-content; white-space: pre; tab-size: 4'>X\tX</div>
         <div style='width: min-content; white-space: break-spaces; tab-size: 4'>XX X\tX</div>"
    ));
    let l = lines(&laid);
    // A tab stop every 160 (8 spaces of 20).
    assert_eq!(l[0].glyph_x, [0.0, 20.0, 160.0]);
    // Every 80.
    assert_eq!(l[1].glyph_x, [0.0, 20.0, 80.0, 100.0, 160.0]);
    // Every 2 × 25: from 25 to 50, the gaps in the tab's advance.
    assert_eq!(l[2].glyph_x, [0.0, 25.0, 50.0]);
    // Every 50px.
    assert_eq!(l[3].glyph_x, [0.0, 20.0, 50.0, 70.0, 90.0, 100.0]);
    // At 20 the stop at 25 is nearer than half a space (10): the next one.
    assert_eq!(l[4].glyph_x, [0.0, 20.0, 50.0]);
    // From the start edge: the indent is 10, the tab reaches 80.
    assert_eq!(l[5].glyph_x, [10.0, 30.0, 80.0]);
    // Wrapped after `XXXX `, the tab on the second line reaches its stop
    // from that line's start: `XX` at 0, the tab to 80.
    assert_eq!(l[7].glyph_x, [0.0, 20.0, 40.0, 80.0]);
    let widths = line_box_widths(&laid);
    let [max, min] = widths[widths.len() - 2..] else {
        unreachable!()
    };
    // The max-content width has the tab to 80 and an `X`.
    assert_eq!(max, 100.0);
    // The min-content width is its widest piece between opportunities
    // (preserved white space doesn't hang in `break-spaces`): `X` and the
    // tab from 20 to 80, where on one line the tab would be from 80 to 160.
    assert_eq!(min, 80.0);
    // Shrink-to-fit takes the measured widths, not a line broken: an
    // inline-block and a float as wide as the tab to 80 and an `X`.
    for html in [
        "<div style='width: 300px'><div style='display: inline-block; white-space: pre; tab-size: 4'>X\tX</div></div>",
        "<div style='width: 300px'><div style='float: left; white-space: pre; tab-size: 4'>X\tX</div></div>",
    ] {
        let widths = line_box_widths(&lay_out(&format!("{AHEM}{html}")));
        assert_eq!(widths.last(), Some(&100.0), "{html}");
    }
}

/// A line may break after a soft hyphen, with a hyphen at its end
/// (css-text 3 § 5.4), where the hyphen fits, or with no other
/// opportunity on the line; not with `hyphens: none`. The intrinsic widths
/// count the hyphen too.
#[test]
fn a_line_breaks_after_a_soft_hyphen_with_a_hyphen() {
    let laid = lay_out(&format!(
        "{AHEM}<div style='width: 100px'>XXX&shy;XXX</div>
         <div style='width: 80px'>XX&shy;XX&shy;XX</div>
         <div style='width: 60px'>XXX&shy;X</div>
         <div style='width: 100px; hyphens: none'>XXX&shy;XXX</div>
         <div style='width: 100px; text-align: right'>XXX&shy;XXX</div>
         <div style='width: 100px; direction: rtl'>XXX&shy;XXX</div>
         <div style='width: 100px'><span style='font-size: 10px'>XXXXXXXXX&shy;XX</span></div>
         <div style='width: 100px'>X<span style='font-size: 10px'>XXXXXXX&shy;XXX</span></div>
         <div style='width: 100px'><span style='position: relative; left: 5px; top: 2px'>XXX&shy;XXX</span></div>
         <div style='width: 60px; hyphens: none; overflow-wrap: anywhere'>XXX&shy;XXX</div>
         <div style='width: min-content'>XX&shy;XXX</div>
         <div style='width: min-content'>XXX&shy;X</div>
         <div style='width: min-content; hyphens: none'>XX&shy;XXX</div>"
    ));
    let l = lines(&laid);
    // The soft hyphen is a glyph with no advance; the hyphen, a 20px
    // square, comes last on its line.
    assert_eq!(l[0].glyph_x, [0.0, 20.0, 40.0, 60.0, 60.0]);
    assert_eq!(l[0].rect.width, 80.0);
    assert_eq!(l[1].glyph_x, [0.0, 20.0, 40.0]);
    // After `XXXX` the hyphen wouldn't fit: the line breaks at the first
    // soft hyphen, and the second one breaks nothing.
    assert_eq!(l[2].glyph_x, [0.0, 20.0, 40.0, 40.0]);
    assert_eq!(l[3].glyph_x, [0.0, 20.0, 40.0, 40.0, 60.0]);
    // Nowhere else to break: the hyphen overflows.
    assert_eq!(l[4].rect.width, 80.0);
    assert_eq!(l[5].glyph_x, [0.0]);
    // `hyphens: none`: one line, no hyphen.
    assert_eq!(l[6].rect.width, 120.0);
    assert_eq!(l[6].glyph_x.len(), 7);
    // Aligned with the hyphen.
    assert_eq!(l[7].rect, RectF::new(20.0, 140.0, 80.0, 20.0));
    assert_eq!(l[7].glyph_x, [20.0, 40.0, 60.0, 80.0, 80.0]);
    // In a right-to-left paragraph the hyphen goes on the left of the
    // line's text.
    assert_eq!(l[9].rect, RectF::new(20.0, 180.0, 80.0, 20.0));
    assert_eq!(l[9].glyph_x.last(), Some(&20.0));
    assert_eq!(l[9].glyph_x[..3], [40.0, 60.0, 80.0]);
    // The hyphen is in the soft hyphen's style: 10px, so it fits.
    assert_eq!(l[11].rect.width, 100.0);
    assert_eq!(l[11].glyph_x.last(), Some(&90.0));
    // After a run of the block's: `X`, seven 10px squares, the soft hyphen
    // and the hyphen.
    assert_eq!(l[13].rect.width, 100.0);
    assert_eq!(l[13].glyph_x.len(), 10);
    assert_eq!(l[13].glyph_x.last(), Some(&90.0));
    // Moved with the element it is in.
    assert_eq!(l[15].glyph_x.last(), Some(&65.0));
    assert_eq!(l[15].baseline.last(), l[15].baseline.first());
    // With none, `overflow-wrap` may break after the soft hyphen, as
    // anywhere else.
    assert_eq!(l[17].glyph_x, [0.0, 20.0, 40.0, 60.0]);
    assert_eq!(l[18].glyph_x, [0.0, 20.0, 40.0]);
    // The min-content widths: `XX-` and `XXX`; `XXX-`; without breaking.
    let widths = line_box_widths(&laid);
    assert_eq!(widths[widths.len() - 3..], [60.0, 80.0, 100.0]);
}

/// The opportunity after a soft hyphen that an inline element's start edge
/// takes is taken as the soft hyphen has it, in the line breaking and the
/// intrinsic widths; an atomic inline after a soft hyphen has its own
/// opportunities, with no hyphen.
#[test]
fn a_soft_hyphen_before_an_inline_element() {
    const BOX: &str = "<span style='display: inline-block; width: 20px; height: 20px'></span>";
    let laid = lay_out(&format!(
        "{AHEM}<div style='width: 100px'>XXX&shy;<span>XXX</span></div>
         <div style='width: 100px; hyphens: none'>XXX&shy;<span>XXX</span></div>
         <div style='width: 100px'>XX&shy;{BOX}XXX</div>
         <div style='width: min-content'>XX&shy;<span>XXX</span></div>
         <div style='width: min-content; hyphens: none'>XX&shy;<span>XXX</span></div>"
    ));
    let l = lines(&laid);
    assert_eq!(l[0].rect.width, 80.0);
    assert_eq!(l[0].glyph_x, [0.0, 20.0, 40.0, 60.0, 60.0]);
    assert_eq!(l[1].glyph_x, [0.0, 20.0, 40.0]);
    assert_eq!(l[2].rect.width, 120.0);
    // Broken after the box, where `X` would have fitted a hyphen.
    assert_eq!(l[3].rect.width, 60.0);
    assert_eq!(l[3].glyph_x, [0.0, 20.0, 40.0]);
    let widths = line_box_widths(&laid);
    assert_eq!(widths[widths.len() - 2..], [60.0, 100.0]);
}

/// An atomic inline the text starts with has no opportunity before it, and
/// is inside no word either: a line doesn't end between an inline element's
/// start edge and it, whatever `overflow-wrap` lets lines do inside words,
/// and the min-content width has them together.
#[test]
fn no_line_ends_between_a_start_edge_and_the_atomic_inline_a_text_starts_with() {
    const BOX: &str = "<span style='display: inline-block; width: 30px; height: 20px'></span>";
    const EDGE: &str = "<span style='padding-left: 30px'>";
    let laid = lay_out(&format!(
        "{AHEM}<div style='width: 40px; overflow-wrap: anywhere'>{EDGE}{BOX}</span></div>
         <div style='width: 0'><div style='float: left; overflow-wrap: anywhere'>{EDGE}{BOX}</span></div></div>"
    ));
    let l = lines(&laid);
    // One line each, of the edge and the box, past the room.
    assert_eq!(l.len(), 2);
    assert_eq!(l[0].rect.width, 60.0);
    assert_eq!(l[1].rect.width, 60.0);
    assert_eq!(line_box_widths(&laid), [40.0, 60.0]);
}

/// The min-content width shrink-to-fit takes (measured, not a line broken)
/// counts the hyphen at the end of each piece a soft hyphen ends, after an
/// inline element's edge too; with `hyphens: none` the soft hyphen ends
/// none; past an atomic inline it is forgotten.
#[test]
fn the_measured_min_content_width_counts_the_hyphen() {
    const BOX: &str = "<span style='display: inline-block; width: 20px; height: 20px'></span>";
    let laid = lay_out(&format!(
        "{AHEM}<div style='width: 0'><div style='float: left'>XXX&shy;X</div></div>
         <div style='width: 0'><div style='float: left; hyphens: none'>XX&shy;XXX</div></div>
         <div style='width: 0'><div style='float: left'>XXX&shy;<span>X</span></div></div>
         <div style='width: 0'><div style='float: left; hyphens: none'>XX&shy;<span>XXX</span></div></div>
         <div style='width: 0'><div style='float: left'>X<span style='font-size: 60px'>&shy;</span>{BOX}X</div></div>"
    ));
    let widths = line_box_widths(&laid);
    // `XXX-`; `XXXXX`; `XXX-` before the span; `XXXXX`; `X`, the box, `X`.
    assert_eq!(widths, [80.0, 100.0, 80.0, 100.0, 20.0]);
}

/// The measured min-content width keeps an inline element's start edge with
/// the word after it: the opportunity before the word is taken before the
/// edge, and the word doesn't start a piece of its own.
#[test]
fn the_measured_min_content_width_keeps_a_start_edge_with_its_word() {
    let laid = lay_out(&format!(
        "{AHEM}<div style='width: 0'><div style='float: left'>XX <span style='padding-left: 30px'>XXX</span></div></div>
         <div style='width: 0'><div style='float: left'>XX <span style='padding-left: 30px'>X XXX</span></div></div>"
    ));
    // `XX`, then the edge and `XXX`; the edge and `X`, with `XXX` a piece
    // of its own, narrower than `XX`.
    assert_eq!(line_box_widths(&laid), [90.0, 60.0]);
}

/// An inline element's negative margin on the line's left moves what is
/// after it once, past the line's start too: the line starts where it did.
#[test]
fn a_negative_margin_moves_the_content_once() {
    let laid = lay_out(&format!(
        "{AHEM}<div><span style='margin-left: -15px'>XX</span>X</div>
         <div>X<span style='margin-left: -30px'>XX</span></div>
         <div><span style='margin-left: -5px'><span style='margin-left: -10px'>XX</span></span></div>
         <div style='text-align: center'><span style='margin-left: -30px'>XX</span></div>
         <div style='direction: rtl'><span style='margin-left: -15px'>XX</span></div>"
    ));
    let glyphs: Vec<_> = lines(&laid).into_iter().map(|line| line.glyph_x).collect();
    let want: [&[f32]; 5] = [
        &[-15.0, 5.0, 25.0],
        &[0.0, -10.0, 10.0],
        &[-15.0, 5.0],
        // A line 10px long, in the middle of 800.
        &[365.0, 385.0],
        &[760.0, 780.0],
    ];
    assert_eq!(glyphs, want);
}

/// Tab stops are counted in the block container's space, Chrome's: its
/// font's and its spacing, whatever the tab's own; the tab's own
/// `tab-size` says how many, a `display: contents` element's too. They are
/// from the container's start edge, where a float beside the line takes
/// room too, and go on before it (a negative indent); without any (a size
/// of 0), a tab has only its letter spacing.
#[test]
fn tab_stops_are_the_block_containers() {
    let l = lines(&lay_out(&format!(
        "{AHEM}<div style='white-space: pre; tab-size: 2'><span style='font-size: 40px'>\tX</span></div>
         <div style='white-space: pre; tab-size: 2'>X<span style='tab-size: 4'>\tX</span></div>
         <div style='white-space: pre; tab-size: 2; word-spacing: 10px'><span style='word-spacing: 0'>\tX</span></div>
         <div style='white-space: pre; tab-size: 25px'>X<span style='font-size: 4px'>\tX</span></div>
         <div style='white-space: pre; tab-size: 4'><span style='float: left; width: 30px; height: 20px'></span>X\tX</div>
         <div style='white-space: pre; tab-size: 2'><span style='display: contents; tab-size: 4'>X\tX</span></div>
         <div style='white-space: pre; tab-size: 0; letter-spacing: 5px'>X\tX</div>
         <div style='white-space: pre; tab-size: 4; text-indent: -30px'>X\tX</div>"
    )));
    // Two of the block's 20px spaces, not of the span's 40px ones.
    assert_eq!(l[0].glyph_x, [0.0, 40.0]);
    // The span's 4 spaces.
    assert_eq!(l[1].glyph_x, [0.0, 20.0, 80.0]);
    // With the block's word spacing: every 2 × 30.
    assert_eq!(l[2].glyph_x, [0.0, 60.0]);
    // At 20 the stop at 25 is nearer than half the block's space (10).
    assert_eq!(l[3].glyph_x, [0.0, 20.0, 50.0]);
    // Beside the float, `X` at 30 and the tab to 80, not to 30 + 80.
    assert_eq!(l[4].glyph_x, [30.0, 50.0, 80.0]);
    // Text whose element has no span of its own has its `tab-size` too.
    assert_eq!(l[5].glyph_x, [0.0, 20.0, 80.0]);
    // No tab stops: the tab has only its letter spacing.
    assert_eq!(l[6].glyph_x, [0.0, 25.0, 30.0]);
    // Outdented, the tab at -10 reaches the stop at 0.
    assert_eq!(l[7].glyph_x, [-30.0, -10.0, 0.0]);
}

/// A line far into a long text has room for what the first has: what its
/// glyphs come to doesn't depend on how much text is before them.
#[test]
fn a_line_far_into_a_long_text_fits_what_the_first_does() {
    // Eighty glyphs come to the box's width, but for the last bits.
    for (size, width) in [("7.3px", 584.0), ("9.1px", 728.0), ("13.333px", 1066.64)] {
        let text = "X".repeat(80 * 150);
        let laid = lay_out(&format!(
            "<div style='font: {size}/1 Ahem; width: {width}px; word-break: break-all'>{text}</div>"
        ));
        let glyphs: Vec<usize> = lines(&laid).iter().map(|l| l.glyph_x.len()).collect();
        assert_eq!(glyphs, [80; 150], "at {size}");
    }
}

/// `word-break: break-all` breaks between any two characters,
/// `overflow-wrap: anywhere` (and Chrome's `word-break: break-word`)
/// where a word would overflow; `break-spaces` wraps preserved spaces
/// instead of hanging them; the longhands of `white-space` work alone.
#[test]
fn breaking_words_and_spaces() {
    let l = lines(&lay_out(&format!(
        "{AHEM}<div style='width: 40px; word-break: break-all'>XXX</div>
         <div style='width: 40px; overflow-wrap: anywhere'>XXX</div>
         <div style='width: 40px; word-break: break-word'>XXX</div>
         <div style='width: 40px; white-space: break-spaces'>X     X</div>
         <div style='width: 40px; text-wrap-mode: nowrap'>XX XX</div>
         <div style='white-space-collapse: preserve'>X  X</div>"
    )));
    let glyphs: Vec<&[f32]> = l.iter().map(|l| &l.glyph_x[..]).collect();
    assert_eq!(
        glyphs,
        [
            &[0.0, 20.0][..],
            &[0.0],
            &[0.0, 20.0],
            &[0.0],
            &[0.0, 20.0],
            &[0.0],
            // `X ` then two spaces, two spaces, `X`.
            &[0.0, 20.0],
            &[0.0, 20.0],
            &[0.0, 20.0],
            &[0.0],
            &[0.0, 20.0, 40.0, 60.0, 80.0],
            &[0.0, 20.0, 40.0, 60.0],
        ]
    );
}

/// `text-transform` changes the text that is shaped: `ab` in uppercase
/// is as wide as `AB`.
#[test]
fn text_transform() {
    let l = lines(&lay_out(
        "<div style='text-transform: uppercase'>ab</div><div>AB</div><div>ab</div>",
    ));
    assert_eq!(l[0].rect.width, l[1].rect.width);
    assert_ne!(l[0].rect.width, l[2].rect.width);
}

/// `vertical-align`: a length raises the box's baseline (a percentage of
/// its own `line-height`, `normal` being the font's), `sub` lowers it by
/// a fifth of the font size, `top` and `bottom` put the box against the
/// line box; the line grows around them. The block's own text isn't
/// moved by the block's.
#[test]
fn vertical_align() {
    let l = lines(&lay_out(&format!(
        "{AHEM}<div>X<span style='vertical-align: 5px'>X</span></div>
         <div>X<span style='vertical-align: 50%'>X</span></div>
         <div>X<span style='vertical-align: 50%; line-height: normal'>X</span></div>
         <div>X<span style='vertical-align: sub'>X</span></div>
         <div style='line-height: 40px'><span style='vertical-align: top; line-height: 20px'>X</span>X<span style='vertical-align: bottom; line-height: 20px'>X</span></div>
         <div style='vertical-align: sub'>X<span style='vertical-align: 5px'>X</span></div>
         <div style='font: 20px serif'>x</div>
         <div style='font: 20px serif'>x<span style='vertical-align: 100%'>x</span></div>
         <div>X<span style='display: inline-block; vertical-align: 5px'>X</span></div>"
    )));
    let line = height_and_baselines;
    assert_eq!(line(&l[0]), (25.0, vec![21.0, 16.0]));
    assert_eq!(line(&l[1]), (30.0, vec![26.0, 16.0]));
    assert_eq!(
        line(&l[2]),
        (30.0, vec![26.0, 16.0]),
        "Ahem's normal line height is 1em"
    );
    assert_eq!(line(&l[3]), (24.0, vec![16.0, 20.0]));
    assert_eq!(line(&l[4]), (40.0, vec![16.0, 26.0, 36.0]));
    // Not the block's own text: its `vertical-align` is for where it is
    // inline-level, if anywhere.
    assert_eq!(line(&l[5]), (25.0, vec![21.0, 16.0]));
    // A percentage of a `normal` line height is of the font's, which
    // isn't the font size for a font with a line gap (Lato here).
    let normal = l[6].rect.height;
    assert_ne!(normal, 20.0);
    assert_eq!(
        (l[7].rect.height, l[7].baseline[0] - l[7].baseline[1]),
        (2.0 * normal, normal)
    );
    // An atomic inline's own: the inline-block's line (the last) is 5px
    // above the block's baseline.
    assert_eq!(line(&l[8]), (25.0, vec![21.0]));
    assert_eq!(line(&l[9]), (20.0, vec![16.0]));
    assert_eq!(l[9].rect.y, l[8].rect.y);
}

/// A line's height and its runs' baselines from its top.
fn height_and_baselines(l: &Line) -> (f32, Vec<f32>) {
    let baselines: Vec<f32> = l.baseline.iter().map(|b| b - l.rect.y).collect();
    (l.rect.height, baselines)
}

#[test]
fn vertical_align_nests() {
    let l = lines(&lay_out(&format!(
        "{AHEM}<div>X<span style='vertical-align: 5px'>X<span style='vertical-align: 5px'>X</span>X</span>X</div>
         <div style='font-size: 30px'>X<span style='vertical-align: super'>X<span style='vertical-align: super'>X</span></span></div>
         <div style='font-size: 40px'><span style='font-size: 20px'>X<span style='vertical-align: middle'>X</span></span></div>
         <div>X<span style='vertical-align: 5px'><span style='display: inline-block'>X</span></span></div>"
    )));
    let line = height_and_baselines;
    // Each shift is from the parent's baseline, so they add up, and ends
    // with its element.
    assert_eq!(line(&l[0]), (30.0, vec![26.0, 21.0, 16.0, 21.0, 26.0]));
    // `super` is a third of the parent's font size.
    assert_eq!(line(&l[1]), (50.0, vec![44.0, 34.0, 24.0]));
    // `middle` is half the parent's x-height (Ahem's is 0.8em) above its
    // baseline, less half the box's own height above its baseline: the
    // parent is the 20px span, not the 40px block.
    assert_eq!(line(&l[2]), (40.0, vec![32.0, 30.0]));
    // An atomic inline moves with the span it is in: the inline-block's
    // line (the second here) sits 5px above the block's baseline.
    assert_eq!(line(&l[3]), (25.0, vec![21.0]));
    assert_eq!(line(&l[4]), (20.0, vec![16.0]));
    assert_eq!(l[4].rect.y, l[3].rect.y);
}

/// `middle`, `text-top` and `text-bottom` move an inline element by the
/// height of all it has on the line, not by its own `line-height` alone: text
/// beside an icon is at its middle, whether the icon is in a `<span>` of
/// that `vertical-align` or has it itself. The numbers are Chrome's.
#[test]
fn vertical_align_of_an_element_with_taller_contents() {
    /// Of each line its height; each text's baseline, and each box's top,
    /// from the top of the first line.
    fn placed(html: &str) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
        fn boxes(fragment: &BoxFragment, y: f32, out: &mut Vec<f32>) {
            if fragment.style.display == computed_style::Display::InlineBlock {
                out.push(y);
            }
            for child in &fragment.children {
                boxes(&child.fragment, y + child.offset.y, out);
            }
        }
        let view = lay_out(&format!(
            "{AHEM}<style>i {{ display: inline-block; width: 10px; height: 60px }}</style>
             <div>{html}</div>"
        ));
        let lines = lines(&view);
        let mut tops = Vec::new();
        boxes(&view, 0.0, &mut tops);
        (
            lines.iter().map(|line| line.rect.height).collect(),
            lines
                .iter()
                .flat_map(|line| line.baseline.clone())
                .collect(),
            tops,
        )
    }
    /// What is in a block, and what [`placed`] gives.
    type Case = (&'static str, &'static [f32], &'static [f32], &'static [f32]);
    let cases: [Case; 16] = [
        // The icon is 60px above the span's baseline and the text 4px under
        // it: their middle is at half the x-height (16px) of the block.
        (
            "X<span style='vertical-align: middle'>X<i></i></span>",
            &[64.0],
            &[40.0, 60.0],
            &[0.0],
        ),
        (
            "X<span style='vertical-align: middle'><i></i></span>",
            &[64.0],
            &[40.0],
            &[0.0],
        ),
        (
            "X<span style='vertical-align: text-top'>X<i></i></span>",
            &[64.0],
            &[16.0, 60.0],
            &[0.0],
        ),
        (
            "X<span style='vertical-align: text-bottom'>X<i style='vertical-align: -30px'></i></span>",
            &[60.0],
            &[56.0, 30.0],
            &[0.0],
        ),
        // Of the element it is in, not of the block.
        (
            "<p style='font-size: 40px; margin: 0'><span style='font-size: 20px'>X<span \
             style='vertical-align: middle'>X<i></i></span>X</span></p>",
            &[64.0],
            &[40.0, 60.0, 40.0],
            &[0.0],
        ),
        // However deep the contents are, and what moves them there.
        (
            "X<span style='vertical-align: middle'>X<span style='vertical-align: 10px'>X<i></i></span></span>",
            &[74.0],
            &[45.0, 70.0, 60.0],
            &[0.0],
        ),
        (
            "X<span style='vertical-align: middle'>X<span style='font-size: 60px'>X</span></span>",
            &[60.0],
            &[38.0, 48.0, 48.0],
            &[],
        ),
        (
            "X<span style='vertical-align: middle'>X<span style='line-height: 80px'>X</span></span>",
            &[80.0],
            &[48.0, 46.0, 46.0],
            &[],
        ),
        // One in another: the outer is as high as the inner makes it, once
        // that is where it goes.
        (
            "X<span style='vertical-align: middle'>X<span style='vertical-align: middle'>X<i></i></span>\
             <i style='height: 80px'></i></span>",
            &[104.0],
            &[60.0, 80.0, 100.0],
            &[40.0, 0.0],
        ),
        (
            "X<span style='vertical-align: text-top'>X<span style='vertical-align: text-bottom'>X\
             <i style='vertical-align: -30px'></i></span></span>",
            &[60.0],
            &[16.0, 56.0, 30.0],
            &[0.0],
        ),
        (
            "X<span style='vertical-align: 10px'>X<span style='vertical-align: middle'>X<i></i></span></span>",
            &[64.0],
            &[50.0, 40.0, 60.0],
            &[0.0],
        ),
        (
            "X<span style='vertical-align: top'>X<span style='vertical-align: middle'>X<i></i></span></span>",
            &[64.0],
            &[16.0, 40.0, 60.0],
            &[0.0],
        ),
        // Each by its own.
        (
            "X<span style='vertical-align: middle'>X<i></i></span><span style='vertical-align: middle'>X\
             <i style='height: 40px'></i></span>",
            &[64.0],
            &[40.0, 60.0, 50.0],
            &[0.0, 10.0],
        ),
        // On each line by what is on it: of the lines here, the first alone
        // has the icon. (The second ends with the block's own space.)
        (
            "<p style='width: 90px; margin: 0'>X<span style='vertical-align: middle'>X X<i></i> XX X</span> X</p>",
            &[64.0, 22.0, 20.0],
            &[40.0, 60.0, 60.0, 80.0, 82.0, 102.0],
            &[0.0],
        ),
        // Not by what was tried on it and didn't fit.
        (
            "<p style='width: 70px; margin: 0'>X<span style='vertical-align: middle'>X X \
             <i style='width: 20px'></i></span></p>",
            &[22.0, 64.0],
            &[18.0, 16.0, 82.0],
            &[22.0],
        ),
        (
            "<p style='width: 70px; margin: 0'>X<span style='vertical-align: middle'>X<i></i> \
             <i style='height: 100px; width: 30px'></i></span></p>",
            &[64.0, 104.0],
            &[40.0, 60.0, 60.0],
            &[0.0, 64.0],
        ),
    ];
    for (html, heights, baselines, tops) in cases {
        assert_eq!(
            placed(html),
            (heights.to_vec(), baselines.to_vec(), tops.to_vec()),
            "{html}"
        );
    }
}

#[test]
fn vertical_align_goes_on_after_a_block() {
    // A block inside inline elements splits them: the anonymous block after
    // it is inside the same elements, nested the same way (the shift is
    // `super` of the 30px block, not of the 60px span).
    let l = lines(&lay_out(&format!(
        "{AHEM}<div style='font-size: 30px'><span style='vertical-align: super'><span style='font-size: 60px'>X<div>X</div>X</span></span></div>"
    )));
    let line = height_and_baselines;
    assert_eq!(line(&l[0]), (64.0, vec![48.0]));
    assert_eq!(line(&l[1]), (20.0, vec![16.0]), "the div's own 20px font");
    assert_eq!(line(&l[2]), (64.0, vec![48.0]));
}

#[test]
fn line_height_and_alignment() {
    let l = lines(&lay_out(&format!(
        "{AHEM}<div style='line-height: 50px'>X</div>
         <div style='width: 100px; text-align: center'>XX</div>
         <div style='width: 100px; text-align: right'>XX</div>"
    )));
    // Half-leading: (50 - 20) / 2 above the glyph.
    assert_eq!(l[0].rect, RectF::new(0.0, 0.0, 20.0, 50.0));
    assert_eq!(l[0].baseline, [15.0 + 16.0]);
    assert_eq!(l[1].glyph_x, [30.0, 50.0]);
    assert_eq!(l[2].glyph_x, [60.0, 80.0]);
    assert_eq!(l[2].rect.y, 70.0);
}

#[test]
fn forced_breaks_and_anonymous_blocks() {
    let view = lay_out(&format!(
        "{AHEM}<div id=d>X<br>XX<div style='height: 10px'></div>  <span>X</span></div>"
    ));
    let l = lines(&view);
    let rects: Vec<RectF> = l.iter().map(|l| l.rect).collect();
    assert_eq!(
        rects,
        [
            RectF::new(0.0, 0.0, 20.0, 20.0),
            RectF::new(0.0, 20.0, 40.0, 20.0),
            // After the 10px block, in the second anonymous block.
            RectF::new(0.0, 50.0, 20.0, 20.0),
        ]
    );
    // The div holds two anonymous blocks around its block child.
    // `head` has no box, so `body` is the root's only child.
    let body = &view.children[0].fragment.children[0].fragment;
    let div = &body.children[0].fragment;
    let roles: Vec<BoxRole> = div.children.iter().map(|c| c.fragment.role).collect();
    assert_eq!(
        roles,
        [
            BoxRole::AnonymousBlock,
            BoxRole::Other,
            BoxRole::AnonymousBlock
        ]
    );
    assert!(div.lines.is_empty());
}

/// A forced break that ends the content (`<br>`, a preserved newline) is
/// followed by no line (Chrome 152: `<div>X<br></div>` is one line tall),
/// beside floats too; one before it is.
#[test]
fn a_final_forced_break_makes_no_line() {
    let view = lay_out(&format!(
        "{AHEM}<div>X<br></div><div><br></div><div>X<br><br></div>
         <div style='white-space: pre'>X\n</div><div style='white-space: pre'>X\n\n</div>
         <div style='display: flow-root'><div style='float: left; width: 10px; height: 5px'></div>X<br></div>"
    ));
    let body = &view.children[0].fragment.children[0].fragment;
    let heights: Vec<f32> = body
        .children
        .iter()
        .map(|child| child.fragment.size.height)
        .collect();
    assert_eq!(heights, [20.0, 20.0, 40.0, 20.0, 40.0, 20.0]);
}

#[test]
fn white_space_between_blocks_makes_no_anonymous_block() {
    let view = lay_out(&format!(
        "{AHEM}<div>\n  <div style='height: 10px'></div>\n  <div style='height: 10px'></div>\n</div>"
    ));
    // `head` has no box, so `body` is the root's only child.
    let body = &view.children[0].fragment.children[0].fragment;
    assert_eq!(body.children[0].fragment.children.len(), 2);
    assert!(lines(&view).is_empty());
}

#[test]
fn real_text_is_shaped_with_lato() {
    // Every generic family is Lato in test-fonts mode; it has proportional
    // widths, so "iii" is narrower than "WWW".
    let l = lines(&lay_out(
        "<div style='font-family: sans-serif; font-size: 20px'>iii</div>
         <div style='font-family: serif; font-size: 20px'>WWW</div>",
    ));
    assert_eq!(l.len(), 2);
    assert!(l[0].rect.width < l[1].rect.width / 2.0, "{l:?}");
    assert!(
        l[0].rect.height > 20.0,
        "normal line height uses the font's metrics"
    );
}

#[test]
fn bold_is_synthesized_on_a_lighter_face() {
    // Lato is only there in Medium (500). fontique alone asks for emboldening
    // only above 700, so `bold` came out as thin as the rest of the text.
    fn embolden(fragment: &BoxFragment) -> Vec<bool> {
        fragment
            .lines
            .iter()
            .flat_map(|l| l.runs.iter().map(|r| font_of(r).embolden))
            .chain(fragment.children.iter().flat_map(|c| embolden(&c.fragment)))
            .collect()
    }
    let view = lay_out(
        "<style>div { font: 20px sans-serif }</style>
         <div>normal</div>
         <div style='font-weight: 500'>medium</div>
         <div style='font-weight: 599'>just below</div>
         <div style='font-weight: 600'>semibold</div>
         <div style='font-weight: bold'>bold</div>
         <div><b>b</b></div>
         <div style='font-weight: 900'>black</div>",
    );
    assert_eq!(
        embolden(&view),
        [false, false, false, true, true, true, true]
    );
}

/// Each line's inline boxes in LayoutView coordinates: the rect, and
/// whether the start and end borders are drawn there.
pub(crate) fn inline_boxes(view: &BoxFragment) -> Vec<Vec<(RectF, bool, bool)>> {
    fn walk(fragment: &BoxFragment, origin: PointF, out: &mut Vec<Vec<(RectF, bool, bool)>>) {
        for line in &fragment.lines {
            out.push(
                line.boxes
                    .iter()
                    .map(|b| {
                        let r = b.rect;
                        (
                            RectF::new(origin.x + r.x, origin.y + r.y, r.width, r.height),
                            b.border.left > 0.0,
                            b.border.right > 0.0,
                        )
                    })
                    .collect(),
            );
        }
        for child in &fragment.children {
            let at = PointF::new(origin.x + child.offset.x, origin.y + child.offset.y);
            walk(&child.fragment, at, out);
        }
    }
    let mut out = Vec::new();
    walk(view, PointF::new(0.0, 0.0), &mut out);
    out
}

#[test]
fn inline_box_split_by_a_block() {
    // The span is split around the block: its first part (in the first
    // anonymous block) has only the start border, the last part only the
    // end one, as when it wraps.
    let view = lay_out(&format!(
        "{AHEM}<div><span style='border: 5px solid'>aa<div>b</div>cc</span></div>"
    ));
    let boxes = inline_boxes(&view);
    assert_eq!(
        boxes,
        [
            vec![(RectF::new(0.0, -5.0, 45.0, 30.0), true, false)],
            vec![],
            vec![(RectF::new(0.0, 35.0, 45.0, 30.0), false, true)],
        ]
    );
    // The text after the block starts at the line's start: no start edge.
    assert_eq!(lines(&view)[2].glyph_x, [0.0, 20.0]);
}

/// The hyphen of a word broken in an element is in its box, on its line's
/// side (Chrome 160).
#[test]
fn an_inline_box_has_its_words_hyphen_in_it() {
    let rects = |html: &str| -> Vec<Vec<RectF>> {
        inline_boxes(&lay_out(&format!("{AHEM}{html}")))
            .iter()
            .map(|line| line.iter().map(|b| b.0).collect())
            .collect()
    };
    let r = |x, y, width| RectF::new(x, y, width, 20.0);
    assert_eq!(
        rects("<div style='width: 70px'><span>XX&shy;XX</span></div>"),
        [vec![r(0.0, 0.0, 60.0)], vec![r(0.0, 20.0, 40.0)]]
    );
    assert_eq!(
        rects("<div style='width: 70px' dir=rtl><span>XX&shy;XX</span></div>"),
        [vec![r(10.0, 0.0, 60.0)], vec![r(30.0, 20.0, 40.0)]]
    );
    // Not in the box of the element after it, nor of one before it.
    assert_eq!(
        rects("<div style='width: 70px'><b>X</b><span>X&shy;</span><i>XX</i></div>"),
        [
            vec![r(0.0, 0.0, 20.0), r(20.0, 0.0, 40.0)],
            vec![r(0.0, 20.0, 40.0)]
        ]
    );
}

#[test]
fn inline_box_edges_resolve_percentages_against_the_block() {
    // 10% of the 200px block, on each side.
    let view = lay_out(&format!(
        "{AHEM}<div style='width: 200px'>a<span style='padding: 0 10%'>b</span>c</div>"
    ));
    assert_eq!(lines(&view)[0].glyph_x, [0.0, 40.0, 80.0]);
    assert_eq!(
        inline_boxes(&view)[0][0].0,
        RectF::new(20.0, 0.0, 60.0, 20.0)
    );
}

#[test]
fn edges_keep_to_their_content() {
    // The start edge (10px) fits on the first line, its word doesn't: it
    // goes down with the word. "XX XXX" fits the 125px line, not with the
    // end edge after it: the word goes down with its edge.
    let l = lines(&lay_out(&format!(
        "{AHEM}<div style='width: 100px'>XXX <span style='padding-left: 10px'>XXX</span></div>
         <div style='width: 125px'>XX <span style='padding-right: 10px'>XXX</span> XXX</div>"
    )));
    // The spaces have glyphs too, after the edge on the fourth line.
    let glyphs: Vec<&[f32]> = l.iter().map(|l| &l.glyph_x[..]).collect();
    assert_eq!(
        glyphs,
        [
            &[0.0, 20.0, 40.0, 60.0][..],
            &[10.0, 30.0, 50.0],
            &[0.0, 20.0, 40.0],
            &[0.0, 20.0, 40.0, 70.0],
            &[0.0, 20.0, 40.0],
        ]
    );
}

#[test]
fn text_knows_its_element() {
    let mut page = Page::build(&format!("{AHEM}<div>a<a href=x>b</a></div>"));
    let find = |local| {
        page.read(|cx, document| {
            let mut found = None;
            crate::page::each_node(cx, document, &mut |node| {
                if found.is_none() && cx.qualified_name(node) == Some(QualifiedName::html(local)) {
                    found = Some(cx.node_id(node));
                }
            });
            found.unwrap()
        })
    };
    let (div, link) = (find(names::local::DIV), find(names::local::A));
    let view = page.tree.layout(VIEWPORT, &mut page.text);
    fn runs(fragment: &BoxFragment) -> Vec<Option<NodeId>> {
        fragment
            .lines
            .iter()
            .flat_map(|l| l.runs.iter().map(|r| r.node))
            .chain(fragment.children.iter().flat_map(|c| runs(&c.fragment)))
            .collect()
    }
    assert_eq!(runs(&view), [Some(div), Some(link)]);
}

/// How each line ends, with the box a selection over its end draws
/// (Chrome 152 paints a space's box after the line's text), in tree
/// order: the kind, where the box is and how wide.
fn ends(html: &str) -> Vec<Option<(String, f32, f32)>> {
    fn walk(fragment: &BoxFragment, out: &mut Vec<Option<(String, f32, f32)>>) {
        for line in &fragment.lines {
            out.push(line.end.as_ref().map(|end| {
                let kind = match end.kind(&line.runs) {
                    LineEndKind::Wrap { offset, .. } => format!("wrap {offset}"),
                    LineEndKind::End { offset, .. } => format!("end {offset}"),
                    LineEndKind::Newline { offset, .. } => format!("newline {offset}"),
                    LineEndKind::Break(_) => "break".to_string(),
                };
                (kind, end.x(&line.runs), end.width)
            }));
        }
        for child in &fragment.children {
            walk(&child.fragment, out);
        }
    }
    let mut out = Vec::new();
    walk(&lay_out(&format!("{AHEM}{html}")), &mut out);
    out
}

#[test]
fn how_lines_end() {
    let end = |kind: &str, x: f32, width: f32| Some((kind.to_string(), x, width));
    // A `<br>` in its own font, on an empty line too.
    assert_eq!(
        ends("<div>XX<br style='font-size: 10px'><br style='font-size: 40px'>X</div>"),
        [
            end("break", 40.0, 10.0),
            end("break", 0.0, 40.0),
            end("end 1", 20.0, 20.0)
        ]
    );
    // A space hanging past a wrapped line isn't before it.
    assert_eq!(
        ends("<div style='width: 50px'>XX XX</div>"),
        [end("wrap 2", 40.0, 20.0), end("end 5", 40.0, 20.0)]
    );
    assert_eq!(
        ends("<div style='white-space: pre'>XX\nX</div>"),
        [end("newline 2", 40.0, 20.0), end("end 4", 20.0, 20.0)]
    );
    // Likewise in text that starts further on the line (its clusters are
    // placed from its start).
    assert_eq!(
        ends("<div style='width: 50px'>X<b>X X</b></div>"),
        [end("wrap 1", 40.0, 20.0), end("end 3", 20.0, 20.0)]
    );
    assert_eq!(
        ends("<div style='white-space: pre'>X<b>X\nX</b></div>"),
        [end("newline 1", 40.0, 20.0), end("end 3", 20.0, 20.0)]
    );
    // After the text, not the edges of the element it ends in.
    assert_eq!(
        ends("<div>X<span style='padding-right: 10px'>X</span></div>"),
        [end("end 1", 40.0, 20.0)]
    );
    assert_eq!(
        ends("<div><img style='width: 10px; height: 10px'></div>"),
        [None]
    );
}

/// Measured for its width alone, inline content breaks no lines: its
/// content widths give it. A shrink-to-fit box's text is broken once, at
/// the width the box ends up; a float in it is placed beside its lines,
/// and an indent moves where they end, which the width needs.
#[test]
fn a_width_alone_breaks_no_lines() {
    let ahem = "<style>body { margin: 0; font: 20px/1 Ahem }</style>";
    for (html, width, broken) in [
        ("<div style='width: max-content'>XX XX</div>", 100.0, 1),
        ("<div style='width: min-content'>XX XX</div>", 40.0, 1),
        (
            "<div style='width: 70px'><div style='width: fit-content'>XX XX</div></div>",
            70.0,
            1,
        ),
        // A percentage width is `auto` in the min-content contribution
        // (css-sizing 3, "cyclic percentage"): its content counts, not the
        // percentage of the width measured. (Its own text is broken too.)
        (
            "<div style='width: min-content'><span style='display: inline-block; width: 50%'>XX</span> X</div>",
            40.0,
            2,
        ),
        // An indent is in the widths it is asked for, so its lines are
        // broken no more often for it.
        (
            "<div style='width: max-content; text-indent: 10px'>XX XX</div>",
            110.0,
            1,
        ),
        (
            "<div style='width: min-content; text-indent: 10px'>XX XX</div>",
            50.0,
            1,
        ),
        // Shrunk to fit in a definite width, it is as wide as its indented
        // line.
        (
            "<div style='width: 500px'><div style='width: fit-content; text-indent: 10px'>XX XX</div></div>",
            110.0,
            1,
        ),
        (
            "<div style='width: 500px'><div style='float: left; text-indent: 10px'>XX XX</div></div>",
            110.0,
            1,
        ),
        // A percentage is 0 there, as in Blink.
        (
            "<div style='width: max-content; text-indent: 10%'>XX XX</div>",
            100.0,
            1,
        ),
        (
            "<div style='width: fit-content'>XX <span style='display: inline-block; width: 50px'></span></div>",
            110.0,
            1,
        ),
        // A float is placed beside the lines broken to measure it.
        (
            "<div style='width: fit-content'><span style='float: left'>X</span>XX XX</div>",
            120.0,
            3,
        ),
    ] {
        let (view, lines_broken) = lay_out_counting(&format!("{ahem}{html}"));
        let body = &view.children[0].fragment.children[0].fragment;
        let mut a = &body.children[0].fragment;
        while a.lines.is_empty() {
            a = &a.children[0].fragment;
        }
        assert_eq!(
            a.size.width,
            width,
            "{html}
{}",
            view.dump()
        );
        assert_eq!(lines_broken, broken, "{html}");
    }
}

/// The fragments are made from the lines as they were broken when the box
/// was laid out, at the width it ends up with: its fit-content width if
/// its content sizes it (a float in room it doesn't fill, or in none), and
/// the width it was broken at where the content box's width, found from
/// the border box's, is a rounding error away from it.
#[test]
fn lines_are_broken_once_for_their_fragments() {
    let ahem = "<style>body { margin: 0; font: 20px/1 Ahem }</style>";
    for html in [
        "<div style='width: 100px'>XX XX</div>",
        "<div style='width: 100px'><div style='float: left'>XX XX</div></div>",
        "<div style='width: 0'><div style='float: left'>XX XX</div></div>",
        // Wider than its content by its own width, which is the room.
        "<div style='width: 500px'><div style='float: left; width: 200px'>XX XX</div></div>",
        "<div style='width: 1000px'><div style='width: 33.3%; padding: 0 3.3px'>XX XX</div></div>",
    ] {
        let layout = crate::page::lay_out(&format!("{ahem}{html}")).layout;
        assert_eq!(
            (layout.lines_broken, layout.lines_broken_for_fragments),
            (1, 0),
            "{html}"
        );
    }
}

/// A line ends at the last opportunity in ordinary text when what follows
/// it, in a style that doesn't wrap, doesn't fit; and what follows text
/// that doesn't wrap can't start a line of its own.
#[test]
fn a_line_ends_at_an_opportunity_before_text_that_does_not_wrap() {
    let ahem = "<style>body { margin: 0; font: 20px/1 Ahem } \
                s { white-space: nowrap; text-decoration: none }</style>";
    let laid = lay_out(&format!(
        "{ahem}<div style='width: 100px'>XX XX<s>XX XX</s></div>"
    ));
    let l = lines(&laid);
    assert_eq!(l.len(), 2);
    assert_eq!(l[0].rect, RectF::new(0.0, 0.0, 40.0, 20.0));
    assert_eq!(l[1].rect, RectF::new(0.0, 20.0, 140.0, 20.0));

    // The space is the nowrap text's: no line starts after it.
    let laid = lay_out(&format!(
        "{ahem}<div style='width: 100px'><s>XXX </s>XXX XX</div>"
    ));
    let l = lines(&laid);
    assert_eq!(l.len(), 2);
    assert_eq!(l[0].rect, RectF::new(0.0, 0.0, 140.0, 20.0));
    assert_eq!(l[1].rect, RectF::new(0.0, 20.0, 40.0, 20.0));
}

/// After a space that `break-spaces` keeps, a line may start before what
/// follows it in another style, a closing bracket too, which no line starts
/// with after an ordinary space.
#[test]
fn a_line_may_start_after_a_space_that_breaks() {
    let ahem = "<style>body { margin: 0; font: 20px/1 Ahem } \
                s { white-space: break-spaces; text-decoration: none }</style>";
    for (html, widths) in [
        ("<s>XX </s>)X", [60.0, 40.0]),
        ("<s>XX </s>X)", [60.0, 40.0]),
    ] {
        let laid = lay_out(&format!("{ahem}<div style='width: 60px'>{html}</div>"));
        let l = lines(&laid);
        assert_eq!(l.len(), 2, "{html}");
        assert_eq!([l[0].rect.width, l[1].rect.width], widths, "{html}");
        // And its min-content width is the wider of the two.
        let laid = crate::page::lay_out(&format!(
            "{ahem}<div id=t style='width: min-content'>{html}</div>"
        ));
        assert_eq!(laid.rects["t"].width, 60.0, "{html}");
    }
    // The line ends there when what doesn't fit comes after the text the
    // bracket starts, in a style that doesn't wrap.
    let laid = lay_out(&format!(
        "{ahem}<div style='width: 100px'><s>XX </s>)X\
         <span style='white-space: nowrap'>XXX</span></div>"
    ));
    let l = lines(&laid);
    assert_eq!(l.len(), 2);
    assert_eq!([l[0].rect.width, l[1].rect.width], [60.0, 100.0]);
    // With an ordinary space, the bracket stays with the word before it.
    let laid = crate::page::lay_out(&format!(
        "{ahem}<div id=t style='width: min-content'>XX )X</div>"
    ));
    assert_eq!(laid.rects["t"].width, 100.0);
}

/// An inline formatting context's content is gone over once for its
/// min-content and max-content widths, and twice with an atomic inline in
/// it, whose own two widths differ; and not at all for a box whose width
/// its content doesn't make, a block in its container's.
#[test]
fn content_is_gone_over_once_for_both_content_widths() {
    let ahem = "<style>body { margin: 0; font: 20px/1 Ahem }</style>";
    for (html, measured, width) in [
        ("<div id=t style='float: left'>XX XXX X</div>", 1, 160.0),
        (
            "<div id=t style='float: left'>XX <span>XXX</span> X</div>",
            1,
            160.0,
        ),
        (
            "<div id=t style='width: min-content'>XX XXX X</div>",
            1,
            60.0,
        ),
        (
            "<div id=t style='float: left'>XX \
             <span style='display: inline-block'>XXX X</span></div>",
            // The float's, twice; and the inline block's own.
            3,
            160.0,
        ),
        ("<div id=t style='width: 100px'>XX XXX X</div>", 0, 100.0),
        ("<div id=t>XX XXX X</div>", 0, 800.0),
    ] {
        let laid = crate::page::lay_out(&format!("{ahem}{html}"));
        assert_eq!(laid.layout.content_widths_measured, measured, "{html}");
        assert_eq!(laid.rects["t"].width, width, "{html}");
    }
}

/// A float in more room than its content fills: its lines are broken at
/// its own width, where they are aligned.
#[test]
fn a_float_aligns_its_lines_in_its_own_width() {
    let laid = crate::page::lay_out(
        "<style>body { margin: 0; font: 20px/1 Ahem }</style>\
         <div style='width: 500px'>\
         <div style='float: left; text-align: center'>XX XX XX<br>XX</div></div>",
    );
    let l = lines(&laid.view);
    assert_eq!(l[0].rect, RectF::new(0.0, 0.0, 160.0, 20.0));
    assert_eq!(l[1].rect, RectF::new(60.0, 20.0, 40.0, 20.0));
    assert_eq!(
        (
            laid.layout.lines_broken,
            laid.layout.lines_broken_for_fragments
        ),
        (1, 0)
    );
}

/// A box sized by its content is as high as its lines broken at its own
/// width: an inline-block half as wide as it leaves no room for the word
/// after it, which fit beside it in the room the box was offered.
#[test]
fn a_shrunk_box_is_as_high_as_its_lines_at_its_width() {
    let laid = crate::page::lay_out(
        "<style>body { margin: 0; font: 20px/1 Ahem }</style>\
         <div style='width: 500px'><div style='float: left'>XX \
         <span style='display: inline-block; width: 50%; height: 20px'></span> XX</div></div>",
    );
    let mut float = &laid.view.children[0].fragment;
    while float.lines.is_empty() {
        float = &float.children[0].fragment;
    }
    assert_eq!(float.lines.len(), 2);
    assert_eq!(float.size, SizeF::new(120.0, 44.0), "{}", laid.view.dump());
    assert_eq!(
        (
            laid.layout.lines_broken,
            laid.layout.lines_broken_for_fragments
        ),
        (1, 0)
    );
}

/// A box its minimum width makes wider than its content: its lines were
/// broken at its content's width, so they are broken again at the box's
/// for its fragments, and aligned there.
#[test]
fn lines_are_broken_again_in_a_box_wider_than_they_were_broken_at() {
    let laid = crate::page::lay_out(
        "<style>body { margin: 0; font: 20px/1 Ahem }</style>\
         <div style='width: 500px'>\
         <div style='float: left; min-width: 200px; text-align: right'>XX XX</div></div>",
    );
    assert_eq!(
        lines(&laid.view)[0].rect,
        RectF::new(100.0, 0.0, 100.0, 20.0)
    );
    assert_eq!(
        (
            laid.layout.lines_broken,
            laid.layout.lines_broken_for_fragments
        ),
        (2, 1)
    );
}

/// A button is as wide as its content, and its lines are broken there. A
/// box given a width breaks its lines there with a float among them too:
/// once more than the float's own.
#[test]
fn lines_with_floats_are_broken_once_in_the_width_their_box_is_given() {
    for (html, broken) in [
        ("<button style='float: right'>XX XX</button>", 1),
        (
            "<button style='float: right'>XX XX</button><span>a</span>",
            2,
        ),
    ] {
        let layout = crate::page::lay_out(&format!(
            "<style>body {{ margin: 0 }}</style><div style='width: 500px'>{html}</div>"
        ))
        .layout;
        assert_eq!(
            (layout.lines_broken, layout.lines_broken_for_fragments),
            (broken, 0),
            "{html}"
        );
    }
}

/// A float among the lines of a box that is given its width is placed in
/// that width: a right float at the box's right edge, however narrow the
/// box's content is.
#[test]
fn a_float_among_lines_is_placed_in_the_width_its_box_is_given() {
    let laid = crate::page::lay_out(
        "<style>body { margin: 0; font: 20px/1 Ahem }</style>         <div style='display: flow-root'>         <div id=float style='float: right; width: 10px; height: 5px'></div>X</div>",
    );
    assert_eq!(laid.rect("float"), RectF::new(790.0, 0.0, 10.0, 5.0));
    assert_eq!(lines(&laid.view)[0].rect, RectF::new(0.0, 0.0, 20.0, 20.0));
}

/// A paragraph whose inline elements and text runs are more than a `u16`
/// counts lays out (Blink has no such limit): each element and each text
/// run is a style of the text layout's, and every run still finds its text
/// node. It used to end the renderer when the text layout ran out of style
/// indices. Each span is two styles, which 33,000 spans take past 65,536.
#[test]
fn a_paragraph_of_more_styles_than_a_u16_counts_lays_out() {
    const SPANS: usize = 33_000;
    let html = format!(
        "{AHEM}<div style='width: 400px; word-break: break-all'>{}</div>",
        "<span>x</span>".repeat(SPANS)
    );
    let view = lay_out(&html);
    let lines = lines(&view);
    // Twenty 20px squares a line, broken anywhere.
    assert_eq!(lines.len(), SPANS / 20);
    let last = lines.last().expect("a line");
    assert_eq!(last.glyph_x.len(), 20);
    assert_eq!(last.glyph_x.last().copied(), Some(380.0));
    fn walk(fragment: &BoxFragment, nodes: &mut std::collections::HashSet<NodeId>) -> usize {
        let mut runs = 0;
        for line in &fragment.lines {
            for run in &line.runs {
                runs += 1;
                nodes.insert(run.node.expect("a text node's run"));
            }
        }
        for child in &fragment.children {
            runs += walk(&child.fragment, nodes);
        }
        runs
    }
    let mut nodes = std::collections::HashSet::new();
    let runs = walk(&view, &mut nodes);
    assert_eq!((runs, nodes.len()), (SPANS, SPANS));
}
