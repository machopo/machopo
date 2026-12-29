//! Text fragments' ink: where their glyphs paint with their text box,
//! measured as their line is made, from their start on their baseline.

use gfx::{PointF, RectF, SizeF};
use layout::TextFragment;

use crate::page::{Laid, Page, lay_out};

const AHEM: &str = "<style>html, body { margin: 0 } div { font: 20px/1 Ahem }</style>";

/// The runs of `id`'s line `line`.
fn runs<'a>(laid: &'a Laid, id: &str, line: usize) -> &'a [TextFragment] {
    &laid.fragment(id).lines[line].runs
}

fn rect(ink: text::InkBounds) -> RectF {
    RectF::new(
        ink.left,
        ink.top,
        ink.right - ink.left,
        ink.bottom - ink.top,
    )
}

/// An Ahem glyph's ink is its em box, or the part of it above the
/// baseline (`É`) or below it (`p`): a run's is its text box, the ascent
/// (16px) above its baseline to the descent (4px) below, its advance
/// across, whatever part its glyphs fill. It is from its start: moved, it
/// stays as it was.
#[test]
fn an_ahem_runs_ink_is_its_text_box() {
    let laid = lay_out(&format!(
        "{AHEM}<div id=a>X X</div><div id=b style='padding-left: 30px'>X X</div>\
         <div id=above>\u{c9}\u{c9}</div><div id=below>pp</div>"
    ));
    let (a, b) = (&runs(&laid, "a", 0)[0], &runs(&laid, "b", 0)[0]);
    assert_eq!(a.ink, RectF::new(0.0, -16.0, 60.0, 20.0));
    assert_eq!(b.x - a.x, 30.0);
    assert_eq!(b.ink, a.ink);
    for id in ["above", "below"] {
        assert_eq!(
            runs(&laid, id, 0)[0].ink,
            RectF::new(0.0, -16.0, 40.0, 20.0),
            "#{id}"
        );
    }
}

/// The glyphs' ink is kept with the text context's fonts, which layout
/// holds only while it lays the tree out: laid out again at another
/// width, its lines broken anew, the same text measures no glyph. What is
/// measured between (a canvas's text) is not counted as the layout's.
#[test]
fn glyphs_are_measured_once_across_layouts() {
    let mut page = Page::build(&format!("{AHEM}<div id=d>XX XX</div>"));
    let lay_out = |page: &mut Page, width: f32| {
        page.viewport = SizeF::new(width, 600.0);
        page.lay_out()
    };
    let laid = lay_out(&mut page, 800.0);
    assert_eq!(laid.fragment("d").lines.len(), 1);
    // `X` and the space.
    assert_eq!(laid.layout.glyph_inks_measured, 2);
    let run = &runs(&laid, "d", 0)[0];
    let glyph = run.glyphs().next().expect("`X`").0;
    let canvas = gfx::GlyphRun {
        font: run.font_runs()[0].font.font.clone(),
        size: 33.0,
        glyphs: vec![u16::try_from(glyph).expect("a font's glyph")],
        positions: vec![PointF::default()],
        embolden: false,
        skew: 0.0,
        variations: Default::default(),
    };
    assert_eq!(
        page.text.ink_bounds(&[canvas]),
        RectF::new(0.0, -26.4, 33.0, 33.0)
    );
    let laid = lay_out(&mut page, 50.0);
    assert_eq!(laid.fragment("d").lines.len(), 2);
    assert_eq!(laid.layout.glyph_inks_measured, 0);
}

/// A synthesized bold glyph is grown on each side, and a synthesized
/// oblique one leans right above its baseline and left below it: their
/// runs' ink goes as far past their text box.
#[test]
fn bold_and_oblique_glyphs_reach_past_their_text_box() {
    let laid = lay_out(&format!(
        "{AHEM}<div id=b style='font-weight: bold'>XX</div>\
         <div id=i style='font-style: italic'>XX</div>"
    ));
    let bold = runs(&laid, "b", 0)[0].ink;
    let side = gfx::embolden_side(20.0) as f32;
    let grown = RectF::new(-side, -16.0 - side, 40.0 + 2.0 * side, 20.0 + 2.0 * side);
    for (got, want) in [
        (bold.x, grown.x),
        (bold.y, grown.y),
        (bold.right(), grown.right()),
        (bold.bottom(), grown.bottom()),
    ] {
        assert!((got - want).abs() < 1e-3, "{bold:?} isn't {grown:?}");
    }
    let oblique = runs(&laid, "i", 0)[0].ink;
    assert_eq!((oblique.y, oblique.bottom()), (-16.0, 4.0));
    assert!(oblique.x < 0.0, "{oblique:?}");
    // As far right at the top as left at the bottom, by how far each is
    // from the baseline.
    let ratio = (oblique.right() - 40.0) / -oblique.x;
    assert!((ratio - 4.0).abs() < 1e-3, "{oblique:?}");
}

/// Each glyph is measured in the font it is drawn in, and in no other: a
/// run whose fallback font's glyph reaches above the first font's ascent
/// has that glyph's ink, in that font; the first font's `~` isn't measured
/// in the fallback one too, whose glyph of the same id (Lato's `ĥ`)
/// reaches left of its origin.
#[test]
fn each_glyph_is_measured_in_its_font() {
    let laid = lay_out(&format!(
        "{AHEM}<div id=m style='font-family: Ahem, Lato'>~\u{174}X</div>"
    ));
    let run = &runs(&laid, "m", 0)[0];
    let fonts = run.font_runs();
    assert_eq!(fonts.len(), 3, "Ahem, Lato, Ahem");
    let mut glyph_ink = text::GlyphInk::default();
    let mut want = text::InkBounds {
        left: 0.0,
        top: -16.0,
        right: run.visible_advance,
        bottom: 4.0,
    };
    let mut glyphs = run.glyphs();
    for stretch in &fonts {
        let font = stretch.font;
        let mut strike = glyph_ink.strike(
            &font.font,
            run.font_size(),
            font.embolden,
            font.skew,
            &font.variations,
        );
        for (id, at) in glyphs.by_ref().take(stretch.glyphs) {
            want = want.union(strike.glyph(id).moved(at.x - run.x, at.y - run.baseline));
        }
    }
    assert_eq!(run.ink, rect(want));
    // The circumflex, above Ahem's ascent; nothing left of Ahem's `~`.
    assert!(run.ink.y < -16.0, "{:?}", run.ink);
    assert_eq!(run.ink.x, 0.0);
}

/// A soft hyphen's hyphen and a cut line's ellipsis are measured as the
/// line's text is: placed on it before its runs' ink is.
#[test]
fn a_hyphen_and_an_ellipsis_have_their_ink() {
    let laid = lay_out(&format!(
        "{AHEM}<div id=h style='width: 70px; hyphens: manual'>XX&shy;XX</div>\
         <div id=e style='width: 70px; overflow: hidden; text-overflow: ellipsis; \
         white-space: nowrap'>XXXXXX</div>"
    ));
    let (hyphen, ellipsis) = (
        runs(&laid, "h", 0).last().expect("the hyphen"),
        runs(&laid, "e", 0).last().expect("the ellipsis"),
    );
    assert!(hyphen.source.is_none() && ellipsis.source.is_none());
    for run in [hyphen, ellipsis] {
        assert_eq!(run.ink, RectF::new(0.0, -16.0, 20.0, 20.0));
    }
}

/// Where `run`'s glyphs cross a line from `top` to `bottom` below its
/// baseline, from its start.
fn crossings(run: &TextFragment, top: f32, bottom: f32, every_glyph: bool) -> Vec<(f32, f32)> {
    let mut crossings = Vec::new();
    run.for_each_crossing(
        top..bottom,
        every_glyph,
        &mut text::GlyphInk::default(),
        |_, left, right| crossings.push((left, right)),
    );
    crossings
}

/// A line under a run is crossed by each glyph that reaches down to it,
/// where the glyph is: an Ahem square, not one that is all above the
/// baseline; not at a character that leaves such a line whole, unless
/// every glyph is asked for.
#[test]
fn a_line_is_crossed_where_the_glyphs_are() {
    let laid = lay_out(&format!(
        "{AHEM}<div id=d style='padding: 7px 0 0 30px'>X\u{c9} pX</div>\
         <div id=s>X/_X</div><div id=all>/_</div><div id=c>\u{4E2D}X</div>"
    ));
    let run = &runs(&laid, "d", 0)[0];
    assert_eq!(
        crossings(run, 1.0, 3.0, false),
        [(0.0, 20.0), (60.0, 80.0), (80.0, 100.0)]
    );
    // Above the baseline `p` has nothing.
    assert_eq!(
        crossings(run, -3.0, -1.0, false),
        [(0.0, 20.0), (20.0, 40.0), (80.0, 100.0)]
    );
    assert_eq!(crossings(run, 4.0, 6.0, false), []);
    let run = &runs(&laid, "s", 0)[0];
    assert_eq!(crossings(run, 1.0, 3.0, false), [(0.0, 20.0), (60.0, 80.0)]);
    assert_eq!(crossings(run, 1.0, 3.0, true).len(), 4);
    let run = &runs(&laid, "all", 0)[0];
    assert_eq!(crossings(run, 1.0, 3.0, false), []);
    assert_eq!(crossings(run, 1.0, 3.0, true).len(), 2);
}

/// Only the glyphs that show are crossed, each going by its own character:
/// not those `text-overflow` hides, at the end or before the first that
/// shows; the ellipsis as any.
#[test]
fn only_glyphs_that_show_cross_a_line() {
    let cut = "width: 70px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap";
    let laid = lay_out(&format!(
        "{AHEM}<div id=e style='{cut}'>_X_XXX</div>\
         <div id=s dir=rtl style='{cut}'>XXXX_X</div>"
    ));
    let of = |id: &str| -> Vec<(f32, f32)> {
        runs(&laid, id, 0)
            .iter()
            .flat_map(|run| {
                crossings(run, 1.0, 3.0, false)
                    .into_iter()
                    .map(|c| (c.0 + run.x, c.1 + run.x))
            })
            .collect()
    };
    // `_X`, and the ellipsis after them.
    assert_eq!(of("e"), [(20.0, 40.0), (40.0, 60.0)]);
    // `_X` at the right, and the ellipsis left of them.
    let mut from_the_left = of("s");
    from_the_left.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(from_the_left, [(10.0, 30.0), (50.0, 70.0)]);
}

/// The glyphs of a part of a run's text (what of it is selected) are told,
/// and what crosses a line is told with which glyph it is: each of a
/// cluster's, from the left whatever the direction, and only of those that
/// show.
#[test]
fn the_glyphs_of_a_part_are_told() {
    let cut = "width: 70px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap";
    let laid = lay_out(&format!(
        "{AHEM}<div id=p style='padding-left: 30px'>\u{c9}X\u{c9}X</div>\
         <div id=m style='font: 100px/1 Lato'>aQ\u{326}Q</div>\
         <div id=r><bdo dir=rtl>abcd</bdo></div>\
         <div id=s dir=rtl style='{cut}'>XXXX\u{c9}X</div>"
    ));
    let between = |id: &str, start: u32, end: u32| {
        let mut of_text = runs(&laid, id, 0).iter().filter(|run| run.source.is_some());
        let run = of_text.next().expect("a run of text");
        run.visible_glyphs_of(&(start..end))
    };
    assert_eq!(between("p", 0, 4), 0..4);
    assert_eq!(between("p", 1, 3), 1..3);
    assert_eq!(between("p", 0, 1), 0..1);
    assert_eq!(between("p", 3, u32::MAX), 3..4);
    // A letter and its mark are two glyphs.
    assert_eq!(between("m", 1, 3), 1..3);
    assert_eq!(between("m", 3, 4), 3..4);
    assert_eq!(between("m", 0, 1), 0..1);
    assert_eq!(between("r", 0, 1), 3..4);
    assert_eq!(between("r", 1, 3), 1..3);
    // The last two show, of six.
    assert_eq!(between("s", 4, 5), 0..1);
    assert_eq!(between("s", 5, 6), 1..2);
    assert_eq!(between("s", 0, 3), 0..0);

    let run = &runs(&laid, "p", 0)[0];
    let mut which = Vec::new();
    let glyph_ink = &mut text::GlyphInk::default();
    run.for_each_crossing(1.0..3.0, false, glyph_ink, |glyph, _, _| which.push(glyph));
    assert_eq!(which, [1, 3]);
}

/// Each glyph is crossed in the font it is drawn in, and where it is drawn:
/// a mark moved off the baseline is as much nearer the line.
#[test]
fn a_glyph_is_crossed_in_its_font_and_place() {
    let laid = lay_out(&format!(
        "{AHEM}<div id=m style='font-family: Ahem, Lato'>X\u{174}X</div>\
         <div id=k style='font: 100px/1 Lato'>Q\u{326}</div>"
    ));
    let run = &runs(&laid, "m", 0)[0];
    assert_eq!(run.font_runs().len(), 3, "Ahem, Lato, Ahem");
    let across = crossings(run, -1.0, 1.0, false);
    assert_eq!(across.len(), 3);
    assert_eq!(across[0], (0.0, 20.0));
    let wide = run.visible_advance;
    assert_eq!(across[2], (wide - 20.0, wide));
    // Two of `W`'s strokes meet the baseline, inside its advance.
    assert!(
        20.0 < across[1].0 && across[1].1 < wide - 20.0,
        "{across:?}"
    );

    let run = &runs(&laid, "k", 0)[0];
    let (mark, at) = run.glyphs().nth(1).expect("the comma");
    let down = at.y - run.baseline;
    assert!(down > 10.0, "Lato puts it lower under a capital: {down}");
    let font = run.font_runs()[0].font;
    let mut glyph_ink = text::GlyphInk::default();
    let own = glyph_ink
        .strike(&font.font, 100.0, false, 0.0, &[])
        .crossing(mark, 30.0 - down, 32.0 - down)
        .expect("the comma is there");
    let (x, across) = (at.x - run.x, crossings(run, 30.0, 32.0, false));
    // The tail of `Q` ends above it.
    assert_eq!(across, [(x + own.0, x + own.1)]);
}
