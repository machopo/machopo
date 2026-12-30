//! What pages and their servers are told of the languages the user reads.

use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

use crate::{Locale, UiStrings, application_locale, locale_fallback_candidates};

/// The languages pages are told the user reads: `navigator.languages`,
/// `Accept-Language`, SVG's `systemLanguage`, what `Intl` formats for without a
/// language of its own, and what [`UiStrings`] in a page are in (Chromium's
/// `IDS_ACCEPT_LANGUAGES` and `blink::RendererPreferences::accept_languages`).
///
/// One of [`TABLE`]'s rows, so that who reads the same first language is told
/// alike of: a list of the user's own, or one no other browser has, would tell
/// them from the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcceptLanguages {
    locale: &'static str,
    languages: &'static [&'static str],
}

impl AcceptLanguages {
    /// Who isn't known to read anything else, and what drives machopo.
    pub const ENGLISH: Self = Self {
        locale: "en-US",
        languages: &["en-US", "en"],
    };

    /// Of who reads `languages`, best first: the first's that has a row, or
    /// is near one; [`Self::ENGLISH`] if none does.
    pub fn of(languages: impl IntoIterator<Item = Locale>) -> Self {
        let mut rows = languages.into_iter().filter_map(|language| {
            let nearer_and_nearer = locale_fallback_candidates(&language).into_iter();
            nearer_and_nearer
                .filter_map(|locale| Self::row(&locale.to_string()))
                .next()
        });
        rows.next().unwrap_or(Self::ENGLISH)
    }

    /// The row of `locale` itself.
    fn row(locale: &str) -> Option<Self> {
        let mut others = FOUND_AS.iter();
        let other = others.find(|(name, _)| *name == locale);
        let locale = other.map_or(locale, |(_, row)| row);
        let mut rows = TABLE.iter();
        let row = rows.find(|(name, _)| *name == locale);
        row.map(|&(locale, languages)| Self { locale, languages })
    }

    /// The first, as `Intl` has it: `de`, where the list begins with `de-DE`.
    pub fn locale(self) -> &'static str {
        self.locale
    }

    /// Best first; one at least.
    pub fn languages(self) -> &'static [&'static str] {
        self.languages
    }

    /// The browser's own words in a page: in the first of these languages there
    /// are any in, which may not be the UI's. The page can read them, and would
    /// learn of a language it wasn't told.
    pub fn strings(self) -> UiStrings {
        let languages = self.languages.iter();
        UiStrings::new(&application_locale(
            languages.filter_map(|language| language.parse().ok()),
        ))
    }
}

impl Default for AcceptLanguages {
    fn default() -> Self {
        Self::ENGLISH
    }
}

/// To another process, by its row's name.
impl Serialize for AcceptLanguages {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.locale)
    }
}

impl<'de> Deserialize<'de> for AcceptLanguages {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let locale = String::deserialize(deserializer)?;
        Self::row(&locale).ok_or_else(|| D::Error::custom("not a language of the table"))
    }
}

/// What a row is found as, beside its name: where CLDR looks next when a
/// language with a script or a region isn't there (`pt-AO` by `pt-PT`, `pt-US`
/// by `pt`, which is Brazil's). Chrome finds the same rows.
const FOUND_AS: &[(&str, &str)] = &[
    ("en", "en-US"),
    ("en-001", "en-GB"),
    ("no", "nb"),
    ("pt", "pt-BR"),
    ("zh", "zh-CN"),
    ("zh-Hant", "zh-TW"),
    // Chrome's, where CLDR has it by `en`.
    ("en-CA", "en-GB"),
    // Tags no longer written so.
    ("in", "id"),
    ("iw", "he"),
    ("tl", "fil"),
];

/// Chrome's own, whole, whether or not there is a translation: a website may
/// have one.
#[rustfmt::skip]
const TABLE: &[(&str, &[&str])] = &[
    ("af", &["en-US", "en"]),
    ("am", &["am", "en-GB", "en"]),
    ("ar", &["ar", "en-US", "en"]),
    ("bg", &["bg-BG", "bg"]),
    ("bn", &["bn-IN", "bn", "en-US", "en"]),
    ("ca", &["ca-ES", "ca"]),
    ("cs", &["cs-CZ", "cs"]),
    ("da", &["da-DK", "da", "en-US", "en"]),
    ("de", &["de-DE", "de", "en-US", "en"]),
    ("el", &["el-GR", "el"]),
    ("en-GB", &["en-GB", "en-US", "en"]),
    ("en-US", &["en-US", "en"]),
    ("es-419", &["es-419", "es"]),
    ("es", &["es-ES", "es"]),
    ("et", &["et-EE", "et", "en-US", "en"]),
    ("fa", &["fa", "en-US", "en"]),
    ("fi", &["fi-FI", "fi", "en-US", "en"]),
    ("fil", &["fil", "fil-PH", "tl", "en-US", "en"]),
    ("fr", &["fr-FR", "fr", "en-US", "en"]),
    ("gu", &["gu-IN", "gu", "hi-IN", "hi", "en-US", "en"]),
    ("he", &["he-IL", "he", "en-US", "en"]),
    ("hi", &["hi-IN", "hi", "en-US", "en"]),
    ("hr", &["hr-HR", "hr", "en-US", "en"]),
    ("hu", &["hu-HU", "hu", "en-US", "en"]),
    ("id", &["id-ID", "id", "en-US", "en"]),
    ("it", &["it-IT", "it", "en-US", "en"]),
    ("ja", &["ja", "en-US", "en"]),
    ("kn", &["kn-IN", "kn", "en-US", "en"]),
    ("ko", &["ko-KR", "ko", "en-US", "en"]),
    ("lt", &["lt", "en-US", "en", "ru", "pl"]),
    ("lv", &["lv-LV", "lv", "en-US", "en"]),
    ("ml", &["ml-IN", "ml", "en-US", "en"]),
    ("mr", &["mr-IN", "mr", "hi-IN", "hi", "en-US", "en"]),
    ("ms", &["en-US", "en"]),
    ("nb", &["nb-NO", "nb", "no", "nn", "en-US", "en"]),
    ("nl", &["nl-NL", "nl", "en-US", "en"]),
    ("pl", &["pl-PL", "pl", "en-US", "en"]),
    ("pt-BR", &["pt-BR", "pt", "en-US", "en"]),
    ("pt-PT", &["pt-PT", "pt", "en-US", "en"]),
    ("ro", &["ro-RO", "ro", "en-US", "en"]),
    ("ru", &["ru-RU", "ru", "en-US", "en"]),
    ("sk", &["sk-SK", "sk", "cs", "en-US", "en"]),
    ("sl", &["sl-SI", "sl", "en-GB", "en"]),
    ("sr", &["sr-RS", "sr", "en-US", "en"]),
    ("sv", &["sv-SE", "sv", "en-US", "en"]),
    ("sw", &["sw", "en-GB", "en"]),
    ("ta", &["ta-IN", "ta", "en-US", "en"]),
    ("te", &["te-IN", "te", "hi-IN", "hi", "en-US", "en"]),
    ("th", &["th-TH", "th"]),
    ("tr", &["tr-TR", "tr", "en-US", "en"]),
    ("uk", &["uk-UA", "uk", "en-US", "en"]),
    ("ur", &["en-US", "en"]),
    ("vi", &["vi-VN", "vi", "fr-FR", "fr", "en-US", "en"]),
    ("zh-CN", &["zh-CN", "zh"]),
    ("zh-TW", &["zh-TW", "zh", "en-US", "en"]),
];

#[cfg(test)]
mod tests {
    use serde::de::IntoDeserializer;

    use super::*;

    fn of(languages: &[&str]) -> AcceptLanguages {
        AcceptLanguages::of(languages.iter().map(|language| language.parse().unwrap()))
    }

    /// What a process has that was sent `locale`.
    fn received(locale: &str) -> Result<AcceptLanguages, serde::de::value::Error> {
        AcceptLanguages::deserialize(locale.into_deserializer())
    }

    /// As Chrome 159 was seen to say, started with `--lang` as these.
    #[test]
    fn a_language_is_told_as_chrome_tells_it() {
        for (language, locale, languages) in [
            ("zh-TW", "zh-TW", "zh-TW,zh,en-US,en"),
            ("ja", "ja", "ja,en-US,en"),
            ("de", "de", "de-DE,de,en-US,en"),
            ("en-US", "en-US", "en-US,en"),
            ("zh-CN", "zh-CN", "zh-CN,zh"),
            ("af", "af", "en-US,en"),
        ] {
            let told = of(&[language]);
            assert_eq!(told.locale(), locale);
            assert_eq!(told.languages().join(","), languages, "{language}");
        }
    }

    /// Where Chrome 159 was seen to look, started with `--lang` as these.
    #[test]
    fn a_language_without_a_row_is_told_as_the_one_near_it() {
        for (languages, locale) in [
            ("zh-HK zh-MO zh-Hant zh-Hant-TW zh-Hant-CN", "zh-TW"),
            ("zh zh-SG zh-Hans zh-Hans-TW", "zh-CN"),
            ("en en-PH en-TW en-JP en-KR en-TH en-PR", "en-US"),
            ("en-AU en-CA en-IN en-NZ en-ZA en-HK en-150", "en-GB"),
            ("es-ES es-PH es-EA", "es"),
            ("es-MX es-AR es-US es-JP", "es-419"),
            ("pt pt-US pt-JP", "pt-BR"),
            ("pt-AO pt-MO", "pt-PT"),
            ("no nn nb-NO", "nb"),
            ("ja-JP", "ja"),
            ("de-AT", "de"),
            ("fr-CA", "fr"),
            ("he-IL iw", "he"),
            ("in", "id"),
            ("tl fil-PH", "fil"),
        ] {
            for language in languages.split(' ') {
                assert_eq!(of(&[language]).locale(), locale, "{language}");
            }
        }
    }

    #[test]
    fn it_is_of_the_first_language_with_a_row() {
        assert_eq!(of(&["ja", "zh-TW"]).locale(), "ja");
        // None for these.
        assert_eq!(of(&["gsw", "sr-Latn", "und", "zh-TW"]).locale(), "zh-TW");
        assert_eq!(of(&["gsw"]), AcceptLanguages::ENGLISH);
        assert_eq!(of(&[]), AcceptLanguages::ENGLISH);
        // Whether or not the browser itself speaks it.
        assert_eq!(of(&["fr-FR", "zh-TW"]).locale(), "fr");
    }

    #[test]
    fn a_pages_words_are_in_the_first_of_them_there_is() {
        for (languages, submit) in [
            ("zh-TW", "提交"),
            ("ko-KR", "제출"),
            ("zh-SG", "提交"),
            // As the page is told, though the UI is in Chinese.
            ("fr zh-TW", "Submit"),
            // Told of no English either.
            ("bg", "Submit"),
        ] {
            let told = of(&languages.split(' ').collect::<Vec<_>>());
            assert_eq!(told.strings().submit(), submit, "{languages}");
        }
    }

    #[test]
    fn every_row_is_found_by_its_name() {
        assert_eq!(
            AcceptLanguages::row("en-US"),
            Some(AcceptLanguages::ENGLISH)
        );
        for &(locale, languages) in TABLE {
            let told = of(&[locale]);
            assert_eq!((told.locale(), told.languages()), (locale, languages));
            assert!(!languages.is_empty());
            assert_eq!(received(locale), Ok(told));
        }
        for &(name, locale) in FOUND_AS {
            assert_eq!(of(&[name]).locale(), locale);
        }
        assert!(received("xx").is_err());
    }
}
