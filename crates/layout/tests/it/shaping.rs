//! What shaping a text gave is kept, for a layout with the same text, styled
//! the same in what changes shaping, with its inline elements' edges in
//! the same places. (In a debug build every kept shaping is also shaped
//! again and compared.)

use layout::TextContext;

/// How many layouts of `html`'s blocks took a kept shaping, building its
/// box tree once.
fn reused(html: &str) -> usize {
    let mut text = TextContext::new(true);
    build(html, &mut text);
    text.shapings_reused_for_testing()
}

/// Builds `html`'s box tree with `text`.
pub(crate) fn build(html: &str, text: &mut TextContext) {
    crate::page::build(html, text);
}

#[test]
fn alike_text_takes_the_shaping_of_the_first() {
    let style = "<style>p { font: 20px/1 Lato }</style>";
    assert_eq!(
        reused(&format!("{style}<p>Some words</p><p>Some words</p>")),
        1
    );
    // Colors don't change shaping; a line height doesn't either.
    assert_eq!(
        reused(&format!(
            "{style}<p>Some words</p><p style='color: red; line-height: 3'>Some words</p>"
        )),
        1
    );
    // Other text, another size, a bolder weight, other letter spacing:
    // shaped again.
    assert_eq!(
        reused(&format!("{style}<p>Some words</p><p>Other words</p>")),
        0
    );
    assert_eq!(
        reused(&format!(
            "{style}<p>Some words</p><p style='font-size: 30px'>Some words</p>"
        )),
        0
    );
    assert_eq!(
        reused(&format!(
            "{style}<p>Some words</p><p style='font-weight: bold'>Some words</p>"
        )),
        0
    );
    assert_eq!(
        reused(&format!(
            "{style}<p>Some words</p><p style='letter-spacing: 2px'>Some words</p>"
        )),
        0
    );
    // An inline element's edges split the shaping: in the same places, it
    // is taken, with each character's own style; elsewhere, not.
    assert_eq!(
        reused(&format!(
            "{style}<p>Some <b style='font-weight: normal'>wor</b>ds</p><p>Some <i style='font-style: normal; color: red'>wor</i>ds</p>"
        )),
        1
    );
    assert_eq!(
        reused(&format!(
            "{style}<p>Some words</p><p>Some <span>wor</span>ds</p>"
        )),
        0
    );
    // Text styled otherwise in parts, with no edges between: each part
    // takes its own style.
    assert_eq!(
        reused(&format!(
            "{style}<p>Some words</p><p><span style='display: contents; color: red'>Some</span> words</p>"
        )),
        1
    );
}

/// Adding fonts forgets the shapings kept, and the words: font selection
/// may pick the new fonts.
#[test]
fn adding_fonts_forgets_what_shaping_gave() {
    let mut text = TextContext::new(true);
    let html = "<p style='font: 20px/1 Ahem'>aa aa</p>";
    build(html, &mut text);
    assert_eq!(text.words_reused_and_shaped_for_testing(), (1, 2));
    text.register_fonts_for_testing(
        include_bytes!("../../../../resources/test_fonts/Lato-Medium.ttf").to_vec(),
    );
    build(html, &mut text);
    assert_eq!(text.shapings_reused_for_testing(), 0);
    assert_eq!(text.words_reused_and_shaped_for_testing(), (2, 4));
}

/// How many font descriptions building `html`'s box tree looked up among
/// the fonts.
fn fonts_resolved(html: &str) -> usize {
    let mut text = TextContext::new(true);
    build(html, &mut text);
    text.fonts_resolved_for_testing()
}

#[test]
fn spans_that_ask_for_the_same_font_have_it_resolved_once() {
    let style = "<style>p { font: 20px/1 Lato; margin: 0 }</style>";
    // A block's own and its text's.
    assert_eq!(fonts_resolved(&format!("{style}<p>Some words</p>")), 1);
    // Elements that inherit it and their texts, whatever else they change.
    assert_eq!(
        fonts_resolved(&format!(
            "{style}<p>Some <span>words <i style='font-style: inherit; color: red'>in</i></span> \
             a <span style='letter-spacing: 2px'>line</span></p>"
        )),
        1
    );
    // Another block's content in it.
    assert_eq!(
        fonts_resolved(&format!("{style}<p>Some words</p><p>Other words</p>")),
        1
    );
    // One of another size or weight has its own, once however many times
    // it comes.
    assert_eq!(
        fonts_resolved(&format!(
            "{style}<p>Some <b>bold</b> and <b>bold</b> and <b>bold</b> words</p>"
        )),
        2
    );
    assert_eq!(
        fonts_resolved(&format!(
            "{style}<p>Some <b>bold</b> and <small>small</small> and <b>bold</b> words</p>"
        )),
        3
    );
}

/// Elements whose fonts are set alike by a rule each have a font
/// description each, which say the same.
#[test]
fn font_descriptions_that_say_the_same_resolve_to_one_font() {
    let rules = ".a { font: 20px/1 Lato } .b { font: 20px/1 Lato } \
                 .c { font: 20px/1 Lato; font-kerning: none }";
    assert_eq!(
        fonts_resolved(&format!(
            "<style>{rules}</style><p class='a'>Some words</p><p class='b'>Other words</p>"
        )),
        1
    );
    // One that differs only in what isn't hashed is another, and the one
    // before it is still found after it.
    assert_eq!(
        fonts_resolved(&format!(
            "<style>{rules}</style><p class='a'>Some words</p><p class='c'>Other words</p>\
             <p class='b'>More words</p><p class='c'>And more</p>"
        )),
        2
    );
}

#[test]
fn the_fonts_resolved_are_dropped_when_there_are_many() {
    // More sizes than are kept, a block each: all there when the last
    // block's content begins.
    let blocks = |sizes: std::ops::Range<u16>| -> String {
        sizes
            .map(|size| format!("<p style='font: {}px/1 Ahem'>X</p>", f32::from(size) / 64.0))
            .collect()
    };
    let mut text = TextContext::new(true);
    build(&blocks(64..64 + 1024), &mut text);
    assert_eq!(text.fonts_resolved_for_testing(), 1024);
    // As many as are kept: the first is still one of them.
    build(&blocks(64..65), &mut text);
    assert_eq!(text.fonts_resolved_for_testing(), 1024);
    // One more, and the next content starts over.
    build(&blocks(2000..2001), &mut text);
    assert_eq!(text.fonts_resolved_for_testing(), 1025);
    build(&blocks(64..65), &mut text);
    assert_eq!(text.fonts_resolved_for_testing(), 1026);
    build(&blocks(64..65), &mut text);
    assert_eq!(text.fonts_resolved_for_testing(), 1026);
}

#[test]
fn a_shaping_style_looked_for_among_the_last_few_is_the_one_found() {
    // Nine sizes after the block's own, then the last of them again: each
    // font is resolved once, however far back it was asked for.
    // By a rule each: elements a rule matches alike share their style's
    // font description.
    let rules: String = (10..19)
        .map(|size| format!(".s{size} {{ font-size: {size}px }}"))
        .collect();
    let sizes: String = (10..19)
        .map(|size| format!("<b class='s{size}'>X</b>"))
        .collect();
    let html = format!(
        "<style>body {{ margin: 0 }} p {{ font: 20px/1 Ahem; margin: 0 }} \
         b {{ font-weight: inherit }} {rules}</style>\
         <p>{sizes}<b class='s18'>X</b>X</p>"
    );
    assert_eq!(fonts_resolved(&html), 10);
    // Each X is as wide as its size: the one after the repeated size starts
    // where that size, not an earlier one, ends.
    let glyphs = crate::inline::first_line_glyph_x(&html);
    let mut x = 0.0;
    let mut expected = Vec::new();
    for size in (10..19).chain([18, 20]) {
        expected.push(x);
        x += f32::from(u8::try_from(size).unwrap());
    }
    assert_eq!(glyphs, expected);
}

#[test]
fn a_font_s_metrics_are_read_once_for_the_layouts_that_have_it() {
    let style = "<style>html { font: 20px/1 Lato } body, p { margin: 0 }</style>";
    let mut text = TextContext::new(true);
    build(&format!("{style}<p>Some words</p>"), &mut text);
    // The run's, by its variation coordinates; the spans' are their font
    // description's, read as it is resolved.
    assert_eq!(text.take_font_metrics_read_for_testing(), 1);
    assert_eq!(text.fonts_resolved_for_testing(), 1);
    // Other texts in the font, with elements that inherit it.
    build(
        &format!("{style}<p>Other words</p><p>And <span>some</span> more</p>"),
        &mut text,
    );
    assert_eq!(text.take_font_metrics_read_for_testing(), 0);
    assert_eq!(text.fonts_resolved_for_testing(), 1);
    // Another size is read; a span with no text has no run.
    build(
        &format!("{style}<p style='font-size: 30px'>Other words</p>"),
        &mut text,
    );
    assert_eq!(text.take_font_metrics_read_for_testing(), 1);
    assert_eq!(text.fonts_resolved_for_testing(), 2);
    let empty_span = format!("{style}<p>Other <span style='font-size: 40px'></span>words</p>");
    build(&empty_span, &mut text);
    assert_eq!(text.take_font_metrics_read_for_testing(), 0);
    assert_eq!(text.fonts_resolved_for_testing(), 3);
    build(&empty_span, &mut text);
    assert_eq!(text.take_font_metrics_read_for_testing(), 0);
    assert_eq!(text.fonts_resolved_for_testing(), 3);
}
