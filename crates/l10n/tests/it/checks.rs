//! What the build script says of languages with something wrong.

use message_format::{CatalogSet, NO_ARGS};

use crate::compile::{Files, Locales, Output, compile};

const ENGLISH: &str = r#"
[messages]
new-tab = "New Tab"
says = "{$site} says"
more = "+{$count :integer} more"
exit = "Press {#key}{$key}{/key} to exit"
"#;

/// What is made of a language's one file, beside [`ENGLISH`].
fn translated(text: &str) -> Result<Output, String> {
    compile(&locales(&[("en-US", ENGLISH), ("zh-TW", text)]))
}

fn locales(files: &[(&str, &str)]) -> Locales {
    let files = files.iter().map(|(locale, text)| {
        let files = Files::from([("browser.toml".to_owned(), (*text).to_owned())]);
        ((*locale).to_owned(), files)
    });
    files.collect()
}

/// Why `sentence`, which is a line of `zh-TW`'s file, doesn't build.
#[track_caller]
fn error(sentence: &str) -> String {
    let result = translated(&format!("[messages]\n{sentence}"));
    let error = result.err().expect("an error");
    assert!(error.contains("locales/zh-TW/browser.toml"), "{error}");
    error
}

/// Why `text`, which is `en-US`'s file, doesn't build.
#[track_caller]
fn english_error(text: &str) -> String {
    let result = compile(&locales(&[("en-US", text)]));
    result.err().expect("an error")
}

#[test]
fn a_whole_translation_is_silent() {
    let output = translated(
        r#"
[messages]
new-tab = "新分頁"
says = "{$site} 顯示"
more = "還有 {$count :integer} 個"
exit = "按 {#key}{$key}{/key} 結束"
"#,
    );
    let output = output.unwrap();
    assert_eq!(output.warnings, [""; 0]);
    let locales = output.catalogs.iter().map(|(locale, _)| locale.as_str());
    assert_eq!(locales.collect::<Vec<_>>(), ["en-US", "zh-TW", "en-XA"]);
}

#[test]
fn what_isnt_toml_is_an_error() {
    error("new-tab = 新分頁");
    error("new-tab = 5");
}

#[test]
fn an_error_of_the_syntax_is_an_error() {
    assert!(error("says = '{$site 顯示'").contains("says"));
    error("says = '{$site} 顯示}'");
    error("more = '.match $count one {{x}}'");
}

#[test]
fn an_empty_sentence_is_an_error() {
    assert!(error("new-tab = ' '").contains("`new-tab` is empty"));
}

#[test]
fn a_sentence_english_hasnt_is_an_error() {
    let error = error("new-tabs = '新分頁'");
    assert!(error.contains("`new-tabs` isn't in locales/en-US/browser.toml"));
}

#[test]
fn a_sentence_in_another_file_is_an_error() {
    let mut locales = locales(&[("en-US", ENGLISH), ("zh-TW", "[messages]\nsays = 'x'")]);
    let files = locales.get_mut("zh-TW").unwrap();
    let text = "[messages]\nnew-tab = '新分頁'".to_owned();
    files.insert("errors.toml".to_owned(), text);
    let error = compile(&locales).err().expect("an error");
    assert!(error.contains("`new-tab` isn't in locales/en-US/errors.toml"));
}

#[test]
fn a_variable_english_hasnt_is_an_error() {
    assert!(error("says = '{$sites} 顯示'").contains("`says` has no $sites"));
    assert!(error("new-tab = '新分頁 {$n}'").contains("`new-tab` has no $n"));
}

#[test]
fn a_function_there_isnt_is_an_error() {
    assert!(error("more = '還有 {$count :integr} 個'").contains("integr"));
    assert!(
        error("more = '還有 {$count :integer useGroupings=never} 個'").contains("useGroupings")
    );
}

#[test]
fn markup_other_than_englishs_is_an_error() {
    for (sentence, why) in [
        ("{#keys}{$key}{/keys}", "`exit` has {#keys}{/keys}, not"),
        ("{#key}{$key}{/keys}", "`exit` has {#key}{/keys}, not"),
        ("{#key}{$key}", "`exit` has {#key}, not"),
        ("{/key}{$key}{#key}", "`exit` has {/key}{#key}, not"),
        ("{#key}{$key}{#key}", "`exit` has {#key}{#key}, not"),
        ("{ #key }{$key}{/key}", "`exit` has { #key }{/key}, not"),
        ("{$key}", "`exit` has no {#key}, unlike"),
    ] {
        let error = error(&format!("exit = '按 {sentence} 結束'"));
        assert!(error.contains(why), "{sentence}: {error}");
    }
    let error = error("new-tab = '{#key}新分頁{/key}'");
    assert!(error.contains("`new-tab` has a {#key}, unlike"));
}

#[test]
fn every_error_is_told_at_once() {
    let error = error("news = 'x'\nsays = '{$sites} 顯示'");
    assert!(error.contains("`news`") && error.contains("$sites"));
}

#[test]
fn a_file_that_isnt_toml_is_an_error() {
    let mut locales = locales(&[("en-US", ENGLISH)]);
    let files = locales.get_mut("en-US").unwrap();
    files.insert("browser.toml~".to_owned(), String::new());
    let error = compile(&locales).err().expect("an error");
    assert!(error.contains("locales/en-US/browser.toml~: not a .toml file"));
}

#[test]
fn a_name_that_isnt_one_of_a_function_is_an_error() {
    for name in ["newTab", "new_tab", "2-tabs", "new--tab", "\"new tab\""] {
        let error = english_error(&format!("[messages]\n{name} = 'x'"));
        assert!(error.contains("isn't lowercase words"), "{name}: {error}");
    }
}

#[test]
fn a_sentence_there_twice_is_an_error() {
    let mut locales = locales(&[("en-US", ENGLISH)]);
    let files = locales.get_mut("en-US").unwrap();
    let text = "[messages]\nnew-tab = 'New Tab'".to_owned();
    files.insert("errors.toml".to_owned(), text);
    assert!(
        compile(&locales)
            .err()
            .expect("an error")
            .contains("new-tab")
    );
}

#[test]
fn no_english_is_an_error() {
    assert!(compile(&locales(&[("zh-TW", ENGLISH)])).is_err());
}

#[test]
fn a_sentence_not_translated_is_a_warning_and_in_english() {
    let output = translated("[messages]\nsays = '{$site} 顯示'\nexit = '{#key}{$key}{/key}'");
    let output = output.unwrap();
    let missing = "locales/zh-TW/browser.toml: not translated: more, new-tab";
    assert_eq!(output.warnings, [missing]);

    let catalogs = output.catalogs.into_iter();
    let catalogs: Vec<(String, &'static [u8])> = catalogs
        .map(|(locale, bytes)| (locale, &*bytes.leak()))
        .collect();
    let catalogs = catalogs.iter().map(|(locale, bytes)| (&**locale, *bytes));
    let set = CatalogSet::from_static("en-US", &catalogs.collect::<Vec<_>>()).unwrap();
    let mut formatter = set.formatter(&"zh-TW".parse().unwrap()).unwrap();
    assert_eq!(formatter.format("new-tab", NO_ARGS).unwrap(), "New Tab");
    assert!(
        formatter
            .format("says", [("site", "a")])
            .unwrap()
            .ends_with("顯示")
    );
}

#[test]
fn a_variable_not_used_is_a_warning() {
    let text = ENGLISH.replace("{$site} says", "有網站說");
    let output = translated(&text).unwrap();
    let unused = "locales/zh-TW/browser.toml: `says` doesn't say $site";
    assert_eq!(output.warnings, [unused]);
}

#[test]
fn a_function_has_the_sentences_variables() {
    let output = compile(&locales(&[(
        "en-US",
        "[messages]\n\
         none = 'x'\n\
         one-text = '{$site}'\n\
         one-number = '{$count :integer}'\n\
         both = '{$site} {$count :integer}'\n\
         numbers = '{$count :integer} {$days :integer}'\n\
         key = '{#key}{$name}{/key}'",
    )]));
    let code = output.unwrap().code;
    for part in [
        "pub fn none(&mut self) -> String {",
        "pub fn one_text(&mut self, site: &str) -> String {",
        "pub fn one_number(&mut self, count: u64) -> String {",
        "pub fn both(&mut self, values: Both<'_>) -> String {",
        "pub struct Both<'a> {\n    pub count: u64,\n    pub site: &'a str,\n}",
        "pub fn numbers(&mut self, values: Numbers) -> String {",
        "pub struct Numbers {\n    pub count: u64,\n    pub days: u64,\n}",
        "pub fn key(&mut self, name: &str) -> Vec<Part> {",
        "    ///     {$site} {$count :integer}\n    pub fn both",
    ] {
        assert!(code.contains(part), "no {part}\nin\n{code}");
    }
}
