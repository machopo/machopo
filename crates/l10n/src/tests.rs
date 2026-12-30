use super::*;

fn strings(locale: &str) -> UiStrings {
    UiStrings::new(&locale.parse().unwrap())
}

/// Without the characters that keep a site's direction from the sentence's.
fn plain(text: &str) -> String {
    text.replace(['\u{2068}', '\u{2069}'], "")
}

#[test]
fn every_sentence_can_be_formatted_in_every_language() {
    let texts = ["", "https://example.com", "https://דוגמה.example", "{$x}"];
    let numbers = [0, 1, 2, 30, 5_000, u64::MAX];
    for (locale, _) in CATALOGS {
        let mut strings = strings(locale);
        for (id, variables) in SENTENCES {
            for (text, number) in texts.iter().zip(numbers).chain([(&"a", u64::MAX)]) {
                let values = variables.iter().map(|(name, is_number)| {
                    let value = if *is_number {
                        Value::from(number)
                    } else {
                        Value::from(*text)
                    };
                    (*name, value)
                });
                let result = strings.formatter.format(id, values);
                assert!(!result.expect(id).trim().is_empty(), "{locale}: {id}");
            }
        }
    }
}

#[test]
fn a_language_is_the_nearest_there_is() {
    for (locale, new_tab) in [
        ("en-US", "New Tab"),
        ("en", "New Tab"),
        ("en-GB", "New Tab"),
        ("zh-TW", "新分頁"),
        ("zh-HK", "新分頁"),
        ("zh-MO", "新分頁"),
        ("zh-Hant", "新分頁"),
        ("zh-Hant-CN", "新分頁"),
        ("zh-CN", "新标签页"),
        ("zh-SG", "新标签页"),
        ("zh", "新标签页"),
        ("zh-Hans-TW", "新标签页"),
        ("ja", "新しいタブ"),
        ("ja-JP", "新しいタブ"),
        ("ko-KR", "새 탭"),
        // None near.
        ("de-DE", "New Tab"),
        ("und", "New Tab"),
    ] {
        assert_eq!(strings(locale).new_tab(), new_tab, "{locale}");
    }
}

#[test]
fn the_ui_is_in_the_first_language_there_are_sentences_in() {
    let first = |languages: &[&str]| {
        let languages = languages.iter().map(|language| language.parse().unwrap());
        application_locale(languages).to_string()
    };
    assert_eq!(first(&["zh-TW", "en-US"]), "zh-TW");
    // As the user has it, not as the folder is called.
    assert_eq!(first(&["zh-HK", "en-US"]), "zh-HK");
    assert_eq!(first(&["zh-Hant-TW", "en-US"]), "zh-Hant-TW");
    // Any English will do, before the next.
    assert_eq!(first(&["en-GB", "zh-TW"]), "en-GB");
    assert_eq!(first(&["en-TW", "zh-TW"]), "en-TW");
    assert_eq!(first(&["ko-KR", "ja-JP", "en-US"]), "ko-KR");
    // Nothing to read in Danish.
    assert_eq!(first(&["da-DK", "zh-TW", "en-US"]), "zh-TW");
    assert_eq!(first(&["da-DK"]), "en-US");
    assert_eq!(first(&["und", "zh-TW"]), "zh-TW");
    assert_eq!(first(&[]), "en-US");
}

#[test]
fn every_language_with_sentences_is_listed() {
    let listed = ["en-US", "ja", "ko", "zh-CN", "zh-TW"];
    assert_eq!(LOCALES_WITH_STRINGS, listed);
    for locale in LOCALES_WITH_STRINGS {
        let locale: Locale = locale.parse().unwrap();
        assert_eq!(application_locale([locale.clone()]), locale);
    }
}

#[test]
fn numbers_are_written_and_counted_as_the_language_does() {
    let mut english = strings("en-US");
    assert_eq!(english.cookies_duration(1), "Allowed access lasts 1 day.");
    assert_eq!(
        english.cookies_duration(30),
        "Allowed access lasts 30 days."
    );
    assert_eq!(english.popups_more_blocked(5_000), "+5,000 more blocked");
    let mut chinese = strings("zh-TW");
    assert_eq!(chinese.cookies_duration(1), "允許後 1 天內有效。");
}

#[test]
fn values_go_where_their_names_are() {
    let values = OpenApplicationAllowed {
        origin: "https://example.com",
        scheme: "slack",
    };
    let english = strings("en-US").open_application_allowed(values);
    assert_eq!(plain(&english), "https://example.com can open slack: links");
    // Kept apart, so one written from right to left doesn't take the rest.
    assert!(english.starts_with("\u{2068}https://example.com\u{2069} "));
}

#[test]
fn what_is_on_a_key_is_a_part_of_its_own() {
    let parts = |locale| strings(locale).fullscreen_exit("Esc");
    let text = |text: &str| Part::Text(text.to_owned());
    let key = Part::Key("\u{2068}Esc\u{2069}".to_owned());
    let english = [text("Press "), key.clone(), text(" to exit full screen")];
    assert_eq!(parts("en-US"), english);
    let chinese = [text("按 "), key.clone(), text(" 即可結束全螢幕")];
    assert_eq!(parts("zh-TW"), chinese);
    // Before the verb.
    let japanese = [text("全画面表示を終了するには "), key, text(" を押します")];
    assert_eq!(parts("ja"), japanese);
}

#[test]
fn a_sentence_may_begin_and_end_with_a_key() {
    let mut parts = Parts::default();
    parts.markup_open("key", &[]);
    parts.expression("Esc");
    parts.markup_close("key", &[]);
    assert_eq!(parts.finish(), [Part::Key("Esc".to_owned())]);
}

#[test]
fn a_sentence_is_shown_as_far_as_it_can_be() {
    let mut strings = strings("en-US");
    assert_eq!(
        plain(&strings.text("dialog-page-says", &[])),
        "{$site} says"
    );
    assert_eq!(strings.text("no-such-sentence", &[]), "");
}

#[test]
fn the_pseudo_language_is_english_with_other_letters() {
    let mut pseudo = strings("en-XA");
    assert_eq!(pseudo.new_tab(), "Ñéŵ Ţáƀ~~~");
    assert_eq!(
        pseudo.cookies_duration(1),
        "Åĺĺöŵéđ áççéšš ĺášţš 1 đáý.~~~~~~~~~"
    );
    // Each of the plural's sentences by its own length.
    assert_eq!(
        pseudo.cookies_duration(30),
        "Åĺĺöŵéđ áççéšš ĺášţš 30 đáýš.~~~~~~~~~"
    );
    let says = pseudo.dialog_page_says("example.com");
    assert_eq!(plain(&says), "example.com šáýš~~");
}

#[test]
fn what_a_page_reads_has_the_words_alone() {
    let mut english = strings("en-US");
    let low = english.invalid_too_low("0.5");
    assert_eq!(low, "Value must be greater than or equal to 0.5.");
    let values = InvalidTooLong {
        length: 2_001,
        limit: 2_000,
    };
    assert_eq!(
        strings("ja").invalid_too_long(values),
        "このテキストを 2000 文字以下にしてください（現在は 2001 文字です）。"
    );
}
