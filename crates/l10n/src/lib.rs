//! What the browser itself says to the user, in the languages it is
//! translated to (Chromium's `ui/base/l10n` and its `.grd` files): a function
//! for each sentence, generated from `locales/en-US/`.
//!
//! The build script reads, checks and compiles `locales/`. Nothing is read as
//! the program runs: a renderer process's sandbox lets it open no file, and
//! machopo is one executable.

#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    warn(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::unreachable
    )
)]
#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "tests"
    )
)]

mod accept_languages;

use std::sync::LazyLock;

pub use accept_languages::AcceptLanguages;
pub use message_format::Locale;
use message_format::parts::{FormatOption, FormatSink};
use message_format::{
    CatalogSet, FormatError, Formatter, Value, locale, locale_fallback_candidates,
};

include!(concat!(env!("OUT_DIR"), "/strings.rs"));

/// The languages' sentences, one of each in a process: only read, so every
/// [`UiStrings`] borrows them.
static LANGUAGES: LazyLock<CatalogSet> = LazyLock::new(|| {
    #[expect(
        clippy::expect_used,
        reason = "the build script made them, and the tests load them: nothing from outside is in them"
    )]
    CatalogSet::from_static(SOURCE, CATALOGS).expect("the languages compiled into the program")
});

/// What the UI is in without a reason for another language.
pub const ENGLISH: Locale = locale!("en-US");

/// The language of the UI for who reads `languages`, best first: the first of
/// them there are sentences in, or near ([`UiStrings::new`]), as it is there;
/// [`ENGLISH`] without one (Chromium's
/// `l10n_util::GetApplicationLocale`).
pub fn application_locale(languages: impl IntoIterator<Item = Locale>) -> Locale {
    let mut languages = languages.into_iter();
    let has_strings = |language: &Locale| {
        let nearer_and_nearer = locale_fallback_candidates(language);
        nearer_and_nearer
            .iter()
            .any(|locale| LANGUAGES.get(locale).is_some())
    };
    languages.find(has_strings).unwrap_or(ENGLISH)
}

/// The sentences in one language (Chromium's `l10n_util`, for the language its
/// process is started in). Which one goes with each of these, not with the
/// process: a test has browsers in several.
///
/// Formatting keeps what it made of the language's numbers for the next
/// sentence, so it is `&mut`: whoever draws the UI has one, and lends it.
#[derive(Debug)]
pub struct UiStrings {
    formatter: Formatter<'static>,
}

impl UiStrings {
    /// In `locale`, or the nearest there is: Traditional Chinese for `zh-HK`.
    /// A sentence that language lacks, and every one if there is none near, is
    /// in English.
    pub fn new(locale: &Locale) -> Self {
        #[expect(
            clippy::expect_used,
            reason = "fails only without any language to look in, and English is always there"
        )]
        let formatter = LANGUAGES.formatter(locale).expect("English");
        Self { formatter }
    }

    fn text(&mut self, id: &str, values: &[(&str, Value<'_>)]) -> String {
        let mut text = String::new();
        self.write(id, values, &mut text);
        text
    }

    /// Without the characters that keep a value's direction from the
    /// sentence's: a page would find them in what it reads.
    fn plain(&mut self, id: &str, values: &[(&str, Value<'_>)]) -> String {
        let mut text = Plain::default();
        self.write(id, values, &mut text);
        text.0
    }

    fn parts(&mut self, id: &str, values: &[(&str, Value<'_>)]) -> Vec<Part> {
        let mut parts = Parts::default();
        self.write(id, values, &mut parts);
        parts.finish()
    }

    /// The build script has checked every sentence against its function. If
    /// one can't be formatted all the same, it is shown as far as it can be,
    /// `{$site}` for a site: the UI has nothing better to do about it.
    fn write(&mut self, id: &str, values: &[(&str, Value<'_>)], out: &mut impl FormatSink) {
        let mut errors: Vec<FormatError> = Vec::new();
        let values = values.iter().map(|(name, value)| (*name, value.clone()));
        let result = self.formatter.stream_to(id, values, out, Some(&mut errors));
        errors.extend(result.err());
        for error in errors {
            tracing::error!("the UI's sentence `{id}`: {error}");
        }
    }
}

/// A sentence's text, with nothing added to it.
#[derive(Default)]
struct Plain(String);

impl FormatSink for Plain {
    fn literal(&mut self, text: &str) {
        self.0.push_str(text);
    }

    fn expression(&mut self, text: &str) {
        self.0.push_str(text);
    }

    fn bidi_isolation(&mut self, _character: &str) {}

    // A page has no way to draw a part of a sentence apart.
    fn markup_open(&mut self, _name: &str, _options: &[FormatOption<'_>]) {}

    fn markup_close(&mut self, _name: &str, _options: &[FormatOption<'_>]) {}
}

/// A run of a sentence that isn't all drawn alike.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Text(String),
    /// What is on a key: `{#key}Esc{/key}`.
    Key(String),
}

/// Cuts a sentence into its [`Part`]s as it is written.
#[derive(Default)]
struct Parts {
    done: Vec<Part>,
    text: String,
}

impl Parts {
    /// What was written since the last part, as one of its own, if it is any.
    fn end(&mut self, part: fn(String) -> Part) {
        let text = std::mem::take(&mut self.text);
        if !text.is_empty() {
            self.done.push(part(text));
        }
    }

    fn finish(mut self) -> Vec<Part> {
        self.end(Part::Text);
        self.done
    }
}

impl FormatSink for Parts {
    fn literal(&mut self, text: &str) {
        self.text.push_str(text);
    }

    fn expression(&mut self, text: &str) {
        self.text.push_str(text);
    }

    // The build script lets through no markup but `key`.
    fn markup_open(&mut self, _name: &str, _options: &[FormatOption<'_>]) {
        self.end(Part::Text);
    }

    fn markup_close(&mut self, _name: &str, _options: &[FormatOption<'_>]) {
        self.end(Part::Key);
    }
}

#[cfg(test)]
mod tests;
