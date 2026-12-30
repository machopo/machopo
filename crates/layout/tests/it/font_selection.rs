//! Which font each part of a text is shaped in, with the built-in Ahem
//! (every glyph a 1em square, but no `€`) and Lato (one face, Medium, so
//! italic is synthesized): a character the first font of the list has no
//! glyph for takes the next one's, and the text after it the first one's
//! again; each family list and each style picks from its own. (In a debug
//! build every font picked without the whole query is checked against it.)

use layout::{BoxFragment, TextContext};

use crate::page::{Page, find, font_of};

/// The text of `html`'s lines a font at a time, in the order it is drawn:
/// each stretch's font (its data's id), skew and advance.
fn runs(html: &str) -> Vec<(u64, f32, f32)> {
    let html = format!("<style>html, body {{ margin: 0 }}</style>{html}");
    let view = crate::page::lay_out(&html).view;
    fn collect(fragment: &BoxFragment, out: &mut Vec<(u64, f32, f32)>) {
        for line in &fragment.lines {
            for run in &line.runs {
                for part in run.font_runs() {
                    out.push((part.font.font.id, part.font.skew, part.advance));
                }
            }
        }
        for child in &fragment.children {
            collect(&child.fragment, out);
        }
    }
    let mut out = Vec::new();
    collect(&view, &mut out);
    out
}

/// The fonts of `runs`, as the index of each one's first appearance.
fn fonts(runs: &[(u64, f32, f32)]) -> Vec<usize> {
    let mut seen = Vec::new();
    runs.iter()
        .map(|&(id, ..)| {
            seen.iter().position(|&s| s == id).unwrap_or_else(|| {
                seen.push(id);
                seen.len() - 1
            })
        })
        .collect()
}

/// A character the first font has no glyph for is in the next one; the
/// characters after it are in the first again, not in the one before them.
#[test]
fn a_missing_glyph_falls_back_and_back_again() {
    let runs = runs("<div style='font: 20px/1 Ahem, Lato'>XX\u{20AC}X\u{20AC}\u{20AC}XX</div>");
    assert_eq!(fonts(&runs), [0, 1, 0, 1, 0]);
    let advances: Vec<f32> = runs
        .iter()
        .map(|&(_, _, advance)| advance.round())
        .collect();
    assert_eq!(advances[0], 40.0, "Ahem: {advances:?}");
    assert_eq!(advances[2], 20.0, "Ahem: {advances:?}");
    assert_eq!(advances[4], 40.0, "Ahem: {advances:?}");
    assert_eq!(advances[1], 12.0, "Lato: {advances:?}");
}

/// An element with other families picks from its own list, and the text
/// after it from the first list again: one with a box (its edges split
/// the shaping), and one with none (`display: contents`), shaped with the
/// text around it.
#[test]
fn each_family_list_picks_its_own() {
    for display in ["inline", "contents"] {
        let runs = runs(&format!(
            "<div style='font: 20px/1 Ahem'>XX<span style='display: {display}; font-family: Lato'>XX</span>XX</div>"
        ));
        assert_eq!(fonts(&runs), [0, 1, 0], "{display}");
    }
}

/// A generic family is the families it stands for: in the tests, Lato.
#[test]
fn a_generic_family_is_its_families() {
    let runs = runs(
        "<div style='font: 20px/1 Ahem'>XX<span style='font-family: Lato'>XX</span>XX<span style='font-family: serif'>XX</span></div>",
    );
    assert_eq!(fonts(&runs), [0, 1, 0, 1]);
}

/// An italic element takes the font's italic, synthesized as a skew since
/// Lato has none; the text after it, upright again, has none. With a box
/// and without.
#[test]
fn each_style_picks_its_own() {
    for display in ["inline", "contents"] {
        let runs = runs(&format!(
            "<div style='font: 20px/1 Lato'>ab<i style='display: {display}'>ab</i>ab</div>"
        ));
        assert_eq!(fonts(&runs), [0, 0, 0], "{display}");
        let skews: Vec<f32> = runs.iter().map(|&(_, skew, _)| skew).collect();
        assert_eq!(skews[0], 0.0, "{display}: {skews:?}");
        assert_ne!(skews[1], 0.0, "{display}: {skews:?}");
        assert_eq!(skews[2], 0.0, "{display}: {skews:?}");
    }
}

/// A `font-family` value's names are looked up in the fonts when text is
/// first shaped in it, whichever span has it: the block, an inline
/// element, or a run in an element with no box (`display: contents`).
/// Text in a value seen before looks none up, in another block or another
/// kind of span too, and neither does an update that shapes nothing.
#[test]
fn a_font_family_value_is_looked_up_once() {
    let mut page = Page::new(
        "<div id=d>XX <span id=s>XX</span> <span id=c style='display: contents'>XX</span></div>         <div id=e>XX</div>",
    );
    let mut names = |id: &str, style: &str| {
        let update = page.change(|cx, document| {
            cx.set_attribute(find(cx, document, id), "style", style);
        });
        (update.shaped, update.font_family_names)
    };
    // The list's own names, and those every list ends in.
    let (shaped, one) = names("d", "font-family: f1");
    assert_eq!(shaped, 1);
    assert!(one > 0);
    assert_eq!(names("d", "font-family: f1, f2"), (1, one + 1));
    assert_eq!(names("s", "font-family: g1, g2, g3"), (1, one + 2));
    assert_eq!(
        names("c", "display: contents; font-family: h1, h2, h3, h4"),
        (1, one + 3)
    );
    // Seen before: the same value, not the same style.
    assert_eq!(names("e", "font-family: f1, f2; font-size: 30px"), (1, 0));
    assert_eq!(names("e", "font-family: g1, g2, g3"), (1, 0));
    assert_eq!(names("s", "font-family: h1, h2, h3, h4"), (1, 0));
    assert_eq!(names("c", "display: contents; font-family: f1"), (1, 0));
    assert_eq!(names("d", "font-family: f1; font-size: 30px"), (1, 0));
    // The same names in another order are another value.
    assert_eq!(names("e", "font-family: f2, f1"), (1, one + 1));
    // A generic family is no name to look up: `serif` is at most the names
    // every list ends in, `monospace` none on any platform (`cursive` and
    // the like are a name of their own where the fonts are Linux's).
    assert_eq!(names("e", "font-family: k1, serif, monospace"), (1, one));
    assert_eq!(page.update().font_family_names, 0);
}

/// Adding fonts forgets what the `font-family` values were looked up as:
/// a name that was no family's may be one of theirs.
#[test]
fn adding_fonts_looks_the_family_names_up_again() {
    let exo = || {
        let path = format!(
            "{}/../../../third_party/wpt/css/css-fonts/support/fonts/Exo2-SemiBold.otf",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    };
    let name = TextContext::new(true)
        .register_fonts_for_testing(exo())
        .remove(0);
    let mut page = Page::new(&format!(
        "<div id=d style=\"font: 20px/1 '{name}', Ahem\">XX</div>"
    ));
    fn run(page: &mut Page) -> (u64, f32) {
        let view = page.lay_out().view;
        let mut out = Vec::new();
        fn collect(fragment: &BoxFragment, out: &mut Vec<(u64, f32)>) {
            for line in &fragment.lines {
                out.extend(
                    line.runs
                        .iter()
                        .map(|run| (font_of(run).font.id, run.advance)),
                );
            }
            for child in &fragment.children {
                collect(&child.fragment, out);
            }
        }
        collect(&view, &mut out);
        assert_eq!(out.len(), 1, "{out:?}");
        out[0]
    }
    let (ahem, advance) = run(&mut page);
    assert_eq!(advance, 40.0);
    assert_eq!(
        page.text.register_fonts_for_testing(exo()),
        std::slice::from_ref(&name)
    );
    let update = page.change(|cx, document| {
        let style = format!("font: 30px/1 '{name}', Ahem");
        cx.set_attribute(find(cx, document, "d"), "style", &style);
    });
    assert!(update.font_family_names > 0);
    let (font, advance) = run(&mut page);
    assert_ne!(font, ahem);
    assert_ne!(advance, 60.0);
}

/// A line with nothing on it is as high as the block's font makes it,
/// like the lines with text around it: the block's families are looked
/// up for it too, not only for the text.
#[test]
fn a_line_with_nothing_on_it_is_in_the_blocks_font() {
    let heights = |family: &str| -> Vec<f32> {
        let laid = crate::page::lay_out(&format!(
            "<div id=d style='font: 40px {family}; white-space: pre'>x\n\nx</div>"
        ));
        laid.lines("d")
            .iter()
            .map(|line| line.size().height)
            .collect()
    };
    let lato = heights("Lato");
    assert_eq!(lato.len(), 3, "{lato:?}");
    assert_eq!(lato[1], lato[0], "{lato:?}");
    let ahem = heights("Ahem");
    assert_eq!(ahem, [40.0, 40.0, 40.0]);
    assert_ne!(lato[1], ahem[1]);
}

/// A canvas's text is in its font's families, looked up as a page's are.
#[test]
fn a_canvass_text_is_in_its_families() {
    use computed_style::{CanvasFont, CanvasTextStyle, Direction, FontFamily, FontKerning};
    let mut text = TextContext::new(true);
    let mut width = |family: &str| {
        let style = CanvasTextStyle {
            font: CanvasFont {
                family: std::sync::Arc::new([FontFamily::Named(family.into())]),
                size: 20.0,
                ..CanvasFont::default()
            },
            direction: Direction::Ltr,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            kerning: FontKerning::Auto,
            locale: None,
        };
        layout::shape_canvas_text(&mut text, "XX", &style).width
    };
    assert_eq!(width("Ahem"), 40.0);
    let lato = width("Lato");
    assert_ne!(lato, 40.0);
    // And again, from what the names were looked up as.
    assert_eq!(width("Ahem"), 40.0);
    assert_eq!(width("Lato"), lato);
}

/// The text runs of `html`'s lines, in order: the fonts each is drawn in
/// (their data's ids), then its ascent, descent, and its underline's and
/// line-through's offset and thickness.
fn metrics(html: &str) -> Vec<(Vec<u64>, [f32; 6])> {
    let html = format!("<style>html, body {{ margin: 0 }}</style>{html}");
    let view = crate::page::lay_out(&html).view;
    fn collect(fragment: &BoxFragment, out: &mut Vec<(Vec<u64>, [f32; 6])>) {
        for line in &fragment.lines {
            for run in &line.runs {
                out.push((
                    run.font_runs()
                        .iter()
                        .map(|part| part.font.font.id)
                        .collect(),
                    [
                        run.ascent(),
                        run.descent(),
                        run.underline_offset(),
                        run.underline_size(),
                        run.strikethrough_offset(),
                        run.strikethrough_size(),
                    ],
                ));
            }
        }
        for child in &fragment.children {
            collect(&child.fragment, out);
        }
    }
    let mut out = Vec::new();
    collect(&view, &mut out);
    out
}

/// A text is measured with its style's first font, whatever font draws
/// it: where a fallback font draws some of it, it is as tall as it is
/// without and its decorations are where they are (Blink's text items take
/// their style's primary font's metrics).
#[test]
fn a_text_is_measured_with_its_style_s_first_font_whatever_draws_it() {
    let ahem = metrics("<div style='font: 20px/1 Ahem'>XX</div>");
    let lato = metrics("<div style='font: 20px/1 Lato'>\u{20AC}</div>");
    // Ahem's ascent and descent fill the em box; Lato's are others, as
    // are its decorations'.
    assert_eq!(ahem[0].1[..2], [16.0, 4.0]);
    for (of_ahem, of_lato) in ahem[0].1.iter().zip(&lato[0].1) {
        assert_ne!(of_ahem, of_lato);
    }

    // One run of the text, in Ahem, Lato and Ahem again.
    let mixed = metrics("<div style='font: 20px/1 Ahem, Lato'>XX\u{20AC}X</div>");
    assert_eq!(mixed.len(), 1);
    let (fonts, of_run) = &mixed[0];
    assert_eq!(fonts.len(), 3);
    assert_ne!(fonts[0], fonts[1]);
    assert_eq!(fonts[0], fonts[2]);
    assert_eq!(*of_run, ahem[0].1);
    // Where Lato draws all of it too.
    let fallen = metrics("<div style='font: 20px/1 Ahem, Lato'>\u{20AC}</div>");
    assert_eq!(fallen[0].1, ahem[0].1);
    // Each style its own first font: an element's text is measured with
    // the element's.
    let mixed = metrics(
        "<div style='font: 20px/1 Ahem'>X<span style='font-family: Lato, Ahem'>e</span></div>",
    );
    assert_eq!(mixed[0].1, ahem[0].1);
    assert_eq!(mixed[1].1, lato[0].1);
}

/// An inline box is as tall as its style's first font says, where its text
/// is in a fallback font: its text is.
#[test]
fn an_inline_box_of_fallback_text_is_as_tall_as_its_first_font() {
    let html = "<style>html, body { margin: 0 }</style>\
                <div style='font: 20px/2 Ahem, Lato'><span id=a>X</span><span id=b>\u{20AC}</span></div>";
    let view = crate::page::lay_out(html).view;
    fn collect(fragment: &BoxFragment, out: &mut Vec<(f32, f32)>) {
        for line in &fragment.lines {
            out.extend(line.boxes.iter().map(|b| (b.rect.y, b.rect.height)));
        }
        for child in &fragment.children {
            collect(&child.fragment, out);
        }
    }
    let mut boxes = Vec::new();
    collect(&view, &mut boxes);
    // 20px of half-leading above Ahem's em box.
    assert_eq!(boxes, [(10.0, 20.0), (10.0, 20.0)]);
}

/// The text runs of `html`'s lines, in order.
fn text_runs(view: &BoxFragment) -> Vec<&layout::TextFragment> {
    fn collect<'a>(fragment: &'a BoxFragment, out: &mut Vec<&'a layout::TextFragment>) {
        out.extend(fragment.lines.iter().flat_map(|line| &line.runs));
        for child in &fragment.children {
            collect(&child.fragment, out);
        }
    }
    let mut out = Vec::new();
    collect(view, &mut out);
    out
}

/// The text of one style on a line is one run, in whatever fonts draw it:
/// its glyphs are in the order they are drawn, each font's stretch after
/// the one before it, from the right where the text is.
#[test]
fn a_run_of_text_has_the_fonts_that_draw_it_in_the_order_they_are_drawn() {
    let html = |style: &str, text: &str| {
        format!(
            "<style>html, body {{ margin: 0 }}</style>\
             <div style='font: 20px/1 Ahem, Lato; width: 200px; {style}'>{text}</div>"
        )
    };
    let laid = crate::page::lay_out(&html("", "XX\u{20AC}\u{20AC}X"));
    let runs = text_runs(&laid.view);
    assert_eq!(runs.len(), 1);
    let fonts = runs[0].font_runs();
    let glyphs: Vec<usize> = fonts.iter().map(|part| part.glyphs).collect();
    assert_eq!(glyphs, [2, 2, 1]);
    assert_eq!(fonts[0].font, fonts[2].font);
    assert_ne!(fonts[0].font, fonts[1].font);
    let euro = fonts[1].advance / 2.0;
    assert_eq!(fonts[0].advance, 40.0);
    assert_eq!(fonts[2].advance, 20.0);
    assert_eq!(runs[0].advance, 60.0 + 2.0 * euro);
    let xs: Vec<f32> = runs[0].glyphs().map(|(_, at)| at.x).collect();
    assert_eq!(xs, [0.0, 20.0, 40.0, 40.0 + euro, 40.0 + 2.0 * euro]);
    // Each character where its glyph is.
    let clusters: Vec<(u32, f32)> = runs[0].clusters().iter().map(|c| (c.start, c.x)).collect();
    assert_eq!(
        clusters,
        [
            (0, 0.0),
            (1, 20.0),
            (2, 40.0),
            (3, 40.0 + euro),
            (4, 40.0 + 2.0 * euro)
        ]
    );

    // From right to left: the last characters' font first, and its glyphs
    // the last first.
    let laid = crate::page::lay_out(&html(
        "direction: rtl; unicode-bidi: bidi-override",
        "XX\u{20AC}\u{20AC}X",
    ));
    let runs: Vec<_> = text_runs(&laid.view)
        .into_iter()
        .filter(|run| run.glyphs().len() > 0)
        .collect();
    assert_eq!(runs.len(), 1);
    let fonts = runs[0].font_runs();
    let glyphs: Vec<usize> = fonts.iter().map(|part| part.glyphs).collect();
    assert_eq!(glyphs, [1, 2, 2]);
    assert_ne!(fonts[0].font, fonts[1].font);
    // To a hundredth of a pixel: the run starts where the line's width
    // less its advance is.
    let hundredths = |x: f32| (x * 100.0).round();
    let from_left = [0.0, 20.0, 20.0 + euro, 20.0 + 2.0 * euro, 40.0 + 2.0 * euro];
    let left = 200.0 - (60.0 + 2.0 * euro);
    let xs: Vec<f32> = runs[0]
        .glyphs()
        .map(|(_, at)| hundredths(at.x - left))
        .collect();
    assert_eq!(xs, from_left.map(hundredths));
    let mut clusters: Vec<(u32, f32)> = runs[0]
        .clusters()
        .iter()
        .map(|c| (c.start, hundredths(c.x)))
        .collect();
    clusters.sort_by_key(|&(start, _)| start);
    let starts: Vec<(u32, f32)> = (0..5)
        .zip(from_left.map(hundredths).into_iter().rev())
        .collect();
    assert_eq!(clusters, starts);

    // Two scripts in one font are two shaped runs, and one stretch.
    let laid = crate::page::lay_out(
        "<style>html, body { margin: 0 }</style>\
         <div style='font: 20px/1 Lato'>ab\u{0436}\u{0437}</div>",
    );
    let runs = text_runs(&laid.view);
    assert_eq!(runs.len(), 1);
    let fonts = runs[0].font_runs();
    assert_eq!(fonts.len(), 1);
    assert_eq!(fonts[0].glyphs, 4);
    assert_eq!(fonts[0].advance, runs[0].advance);
}

/// A run of text ends where the direction changes, in one style as it is:
/// the text from the right is a run of its own, its characters from the
/// right.
#[test]
fn a_run_of_text_ends_where_its_direction_does() {
    let laid = crate::page::lay_out(
        "<style>html, body { margin: 0 }</style>\
         <div style='font: 20px/1 Ahem'>ab\u{05D0}\u{05D1}\u{05D2}</div>",
    );
    let runs = text_runs(&laid.view);
    assert_eq!(runs.len(), 2);
    let starts = |run: &layout::TextFragment| -> Vec<u32> {
        let mut clusters: Vec<_> = run.clusters().to_vec();
        clusters.sort_by(|a, b| a.x.total_cmp(&b.x));
        clusters.iter().map(|cluster| cluster.start).collect()
    };
    // Each run's characters from the left.
    assert_eq!(starts(runs[0]), [0, 1]);
    assert_eq!(starts(runs[1]), [4, 3, 2]);
    assert_eq!(runs[1].x, runs[0].x + runs[0].advance);
}
