//! Whose font a Chinese character is drawn in: its text's language's, else the
//! user's, and what goes with it (kana, Bopomofo, punctuation).

use fontique::{FallbackKey, Script};
use gfx::HanLanguage;
use text::{AnalysisOptions, Attributes, ShapeInput, ShapeStyle, StyleRange};

use crate::shape_words::WordContexts;
use crate::shape_words_space::{Rules, font, font_named};

const LANGUAGES: [(&str, &str); 4] = [
    ("Ja", "ja"),
    ("Ko", "ko"),
    // Where the system's font for Simplified Chinese is asked for: `zh-CN`'s
    // is text in no language's too.
    ("Cn", "zh-SG"),
    ("Tw", "zh-TW"),
];

/// A font for Latin letters, `Made`, and one of `ch` for each language; the
/// system's own choice is `System`'s. Those of `lacking` haven't got it.
fn contexts(ch: char, lacking: &[&str]) -> WordContexts {
    let han = |name: &str| {
        let also = (!lacking.contains(&name)).then_some(ch);
        let rules = Rules {
            also,
            ..Default::default()
        };
        font_named(name, rules)
    };
    let mut files = vec![font(Rules::default()), han("System")];
    files.extend(LANGUAGES.map(|(name, _)| han(name)));
    let mut cx = WordContexts::with_files(&files);
    let hani = Script::from_bytes(*b"Hani");
    for (name, tag) in LANGUAGES {
        let family = cx.family(name);
        let key = FallbackKey::from((hani, tag));
        cx.fonts.collection.set_fallbacks(key, family.into_iter());
    }
    let family = cx.family("System");
    cx.fonts
        .collection
        .set_fallbacks(FallbackKey::new(hani, None), family.into_iter());
    cx
}

/// The font each of `text`'s characters is in, each in the language of the
/// same place among `languages`.
fn fonts_of(cx: &mut WordContexts, text: &str, languages: &[Option<&str>]) -> Vec<&'static str> {
    let made = cx.family("Made");
    let styles: Vec<ShapeStyle<'_>> = languages
        .iter()
        .map(|&language| ShapeStyle {
            language,
            ..ShapeStyle::new(&made, 20.0)
        })
        .collect();
    let ranges: Vec<StyleRange> = text
        .char_indices()
        .zip(0..)
        .take(languages.len())
        .map(|((byte, _), style)| StyleRange {
            start: u32::try_from(byte).unwrap(),
            style,
        })
        .collect();
    let input = ShapeInput {
        styles: &styles,
        style_ranges: &ranges,
        ..ShapeInput::single(text, &styles[0], AnalysisOptions::default())
    };
    let shaped = cx.shaper.shape(&mut cx.fonts, &input);
    let names = ["Made", "System", "Ja", "Ko", "Cn", "Tw"].map(|name| {
        let family = cx.family(name);
        let font = cx
            .fonts
            .first_available_font(&family, Attributes::default());
        (font.expect("a font").blob.id(), name)
    });
    let mut each = Vec::new();
    for (at, _) in text.char_indices() {
        let mut runs = shaped.runs.iter();
        let run = runs.find(|run| run.text_range.contains(&at)).unwrap();
        let blob = shaped.fonts[run.font_index].blob.id();
        each.push(names.iter().find(|(id, _)| *id == blob).unwrap().1);
    }
    each
}

fn font_of(cx: &mut WordContexts, text: &str, language: Option<&str>) -> &'static str {
    fonts_of(cx, text, &[language]).pop().unwrap()
}

#[test]
fn a_character_is_in_its_languages_font() {
    let mut cx = contexts('\u{76F4}', &[]);
    // No one said whose: the system does.
    assert_eq!(font_of(&mut cx, "\u{76F4}", None), "System");
    cx.fonts.set_han_language(HanLanguage::TraditionalChinese);
    for (language, name) in [
        (None, "Tw"),
        (Some("en"), "Tw"),
        (Some("ja"), "Ja"),
        (Some("ko-KR"), "Ko"),
        (Some("zh-Hans"), "Cn"),
        (Some("zh-HK"), "Tw"),
    ] {
        let font = font_of(&mut cx, "\u{76F4}", language);
        assert_eq!(font, name, "{language:?}");
    }
    // The user's, as it is told again.
    cx.fonts.set_han_language(HanLanguage::Korean);
    assert_eq!(font_of(&mut cx, "\u{76F4}", None), "Ko");
    assert_eq!(font_of(&mut cx, "\u{76F4}", Some("ja")), "Ja");
}

/// The same word in two languages beside each other, and in one after it was
/// shaped in the other: neither is taken for the other's.
#[test]
fn the_same_word_in_two_languages_is_in_two_fonts() {
    let mut cx = contexts('\u{76F4}', &[]);
    cx.fonts.set_han_language(HanLanguage::SimplifiedChinese);
    let text = "\u{76F4}\u{76F4}\u{76F4}";
    let fonts = fonts_of(&mut cx, text, &[Some("ja"), Some("ko"), None]);
    assert_eq!(fonts, ["Ja", "Ko", "Cn"]);
    for (language, name) in [("ko", "Ko"), ("ja", "Ja"), ("zh-TW", "Tw")] {
        let fonts = fonts_of(&mut cx, "a \u{76F4}\u{76F4} b", &[Some(language)]);
        assert_eq!(fonts, ["Made", "Made", name, name, "Made", "Made"]);
    }
}

#[test]
fn letters_written_among_them_are_in_the_same_font() {
    for (letter, own) in [
        ('\u{3042}', "Ja"),
        ('\u{30A2}', "Ja"),
        ('\u{3105}', "Tw"),
        // Of no script: after a Latin letter it is of its.
        ('\u{3002}', "Cn"),
        ('\u{FF21}', "Cn"),
    ] {
        let mut cx = contexts(letter, &[]);
        cx.fonts.set_han_language(HanLanguage::SimplifiedChinese);
        let text = format!("a{letter}");
        assert_eq!(font_of(&mut cx, &text, None), own, "{letter}");
        assert_eq!(font_of(&mut cx, &text, Some("ko")), "Ko", "{letter}");
    }
}

/// A Japanese or a Korean font has the characters its language uses: others
/// are in a Chinese one, the user's if there is one.
#[test]
fn a_character_a_language_has_no_use_for_is_in_a_chinese_font() {
    let mut cx = contexts('\u{4EEC}', &["Ja", "Ko"]);
    for (user, name) in [
        (HanLanguage::TraditionalChinese, "Tw"),
        (HanLanguage::Japanese, "Cn"),
        (HanLanguage::SimplifiedChinese, "Cn"),
    ] {
        cx.fonts.set_han_language(user);
        for language in ["ja", "ko"] {
            let font = font_of(&mut cx, "\u{4EEC}", Some(language));
            assert_eq!(font, name, "{user:?} {language}");
        }
    }
}

/// A script's own font goes before them: Hangul in Chinese text is in a
/// Korean font, not in what a Chinese one has of it.
#[test]
fn a_script_s_own_font_is_first() {
    let mut cx = contexts('\u{AC00}', &[]);
    cx.fonts.set_han_language(HanLanguage::SimplifiedChinese);
    let own = cx.family("System");
    cx.fonts.collection.set_fallbacks(
        FallbackKey::new(Script::from_bytes(*b"Hang"), None),
        own.into_iter(),
    );
    for language in [None, Some("ja"), Some("zh-TW")] {
        assert_eq!(font_of(&mut cx, "\u{AC00}", language), "System");
    }
}

/// `lang` is whatever a page says: none of it is more than a language no
/// font has shapes for.
#[test]
fn any_language_shapes() {
    let mut cx = contexts('\u{76F4}', &[]);
    cx.fonts.set_han_language(HanLanguage::SimplifiedChinese);
    let long = "ja-".repeat(1 << 12);
    let latin = fonts_of(&mut cx, "ab", &[None]);
    for language in [
        "-",
        "--",
        "ja_JP",
        " ja ",
        "\0",
        "x-",
        "x-hbot",
        "x-hbotABCD",
        "\u{65E5}\u{672C}",
        "en-\u{e9}",
        "i-",
        "zh-",
        &long,
    ] {
        assert_eq!(fonts_of(&mut cx, "ab", &[Some(language)]), latin);
        font_of(&mut cx, "\u{76F4}", Some(language));
    }
}
