use super::*;

#[test]
fn strings_to_numbers() {
    for (text, number) in [
        ("12", 12.0),
        (" 12 ", 12.0),
        ("\t\r\n12\n", 12.0),
        ("-.5", -0.5),
        ("5.", 5.0),
        ("007.50", 7.5),
        ("1234567", 1_234_567.0),
    ] {
        assert_eq!(number_from_str(text), number, "{text:?}");
    }
    // Rust's own `parse` reads some of these.
    for text in [
        "", " ", ".", "-", "-.", "1e3", "+1", "- 1", "--1", "1 2", "1.2.3", "inf", "NaN",
        "Infinity", "0x10", "1_000", "\u{a0}1", "\u{c}1", "１",
    ] {
        assert!(number_from_str(text).is_nan(), "{text:?}");
    }
    assert!(number_from_str("-0").is_sign_negative());
}

#[test]
fn numbers_to_strings() {
    for (number, text) in [
        (0.0, "0"),
        (-0.0, "0"),
        (1.0, "1"),
        (-1.5, "-1.5"),
        (1_234_567.0, "1234567"),
        (0.1 + 0.2, "0.30000000000000004"),
        (1.0 / 3.0, "0.3333333333333333"),
        (1e23, "100000000000000000000000"),
        (1e-7, "0.0000001"),
        (f64::INFINITY, "Infinity"),
        (f64::NEG_INFINITY, "-Infinity"),
        (f64::NAN, "NaN"),
    ] {
        assert_eq!(number_to_string(number), text);
    }
}

#[test]
fn halves_round_up() {
    for (number, rounded) in [
        (2.5, 3.0),
        (-2.5, -2.0),
        (2.4, 2.0),
        (-2.6, -3.0),
        (0.499_999_999_999_999_94, 0.0),
        (4_503_599_627_370_497.0, 4_503_599_627_370_497.0),
        (f64::INFINITY, f64::INFINITY),
    ] {
        assert_eq!(round(number), rounded);
    }
    assert!(round(f64::NAN).is_nan());
    for number in [-0.5, -0.2, -0.0] {
        assert_eq!(round(number), 0.0);
        assert!(round(number).is_sign_negative());
    }
    assert!(round(0.2).is_sign_positive());
}

#[test]
fn substrings_by_position() {
    const ALL: f64 = f64::INFINITY;
    for (text, start, length, part) in [
        // The spec's examples.
        ("12345", 2.0, 3.0, "234"),
        ("12345", 2.0, ALL, "2345"),
        ("12345", 1.5, 2.6, "234"),
        ("12345", 0.0, 3.0, "12"),
        ("12345", f64::NAN, 3.0, ""),
        ("12345", 1.0, f64::NAN, ""),
        ("12345", -42.0, ALL, "12345"),
        ("12345", f64::NEG_INFINITY, ALL, ""),
        ("12345", 6.0, ALL, ""),
        ("12345", 5.0, 1e300, "5"),
        ("12345", 3.0, 0.0, ""),
        ("12345", 3.0, -1.0, ""),
        ("", 1.0, 1.0, ""),
        ("é中x", 2.0, 1.0, "中"),
        // Two units each: with its first.
        ("😀x😀", 1.0, 1.0, "😀"),
        ("😀x😀", 2.0, 2.0, "x"),
        ("😀x😀", 3.0, 2.0, "x😀"),
    ] {
        assert_eq!(
            substring(text, start, length),
            part,
            "{text} {start} {length}"
        );
    }
    assert_eq!(substring_before("1999/04/01", "/"), "1999");
    assert_eq!(substring_after("1999/04/01", "/"), "04/01");
    assert_eq!(substring_before("abc", "x"), "");
    assert_eq!(substring_after("abc", "x"), "");
    assert_eq!(substring_before("abc", ""), "");
    assert_eq!(substring_after("abc", ""), "abc");
}

#[test]
fn whitespace_is_xmls() {
    assert_eq!(normalize_space("  a \t\r\n b  "), "a b");
    assert_eq!(normalize_space(" \n "), "");
    assert_eq!(normalize_space("a\u{a0} \u{c}b"), "a\u{a0} \u{c}b");
}

#[test]
fn translated_by_place() {
    for (text, from, to, translated) in [
        ("bar", "abc", "ABC", "BAr"),
        ("--aaa--", "abc-", "ABC", "AAA"),
        ("aab", "aa", "xy", "xxb"),
        ("aébé", "éb", "e", "aee"),
        ("aéb", "é", "", "ab"),
        ("abc", "", "xyz", "abc"),
        ("a中b", "b中", "中b", "ab中"),
        ("\u{80}\u{7f}", "\u{7f}\u{80}", "xy", "yx"),
    ] {
        assert_eq!(translate(text, from, to), translated, "{text} {from} {to}");
    }
}

#[test]
fn languages_have_suffixes() {
    for (value, language, is) in [
        ("en", "en", true),
        ("EN", "en", true),
        ("en-US", "En", true),
        ("en", "en-US", false),
        ("eng", "en", false),
        ("ja_JP", "ja", false),
        ("", "", true),
        ("en", "", false),
        ("-x", "", true),
        ("\u{212a}o", "ko", false),
        ("é", "e", false),
    ] {
        assert_eq!(is_language(value, language), is, "{value} {language}");
    }
}
