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
