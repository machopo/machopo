//! Whose fonts Chinese characters are drawn in (Blink's
//! `LayoutLocale::LocaleForHan`, and the scripts `FontCache` guesses a
//! locale for on Windows): the same character is written differently in
//! Chinese, Japanese and Korean, so the system has a font for each, and the
//! language says which.

use fontique::{FallbackKey, Language, Script};
use gfx::HanLanguage;
use smallvec::{SmallVec, smallvec};

const HANI: Script = Script::from_bytes(*b"Hani");

/// Whether text of `script` falls back to a language's font for Chinese
/// characters and to none of its own: these are written among them, and such a
/// font has their letters in the same style.
pub(crate) fn is_written_among_han(script: Script) -> bool {
    matches!(
        &script.to_bytes(),
        b"Hani" | b"Hira" | b"Kana" | b"Hrkt" | b"Bopo"
    )
}

/// The languages whose fonts for Chinese characters text of `script` falls
/// back to, in turn. `own` is what the text's `lang` says, `user` what the
/// languages the user reads do. `None` among them: as the system has it.
///
/// Text that isn't of Chinese characters has them too: punctuation written
/// after a Latin letter is of its script, and only their fonts have
/// an ideographic full stop.
pub(crate) fn languages(
    script: Script,
    own: Option<HanLanguage>,
    user: Option<HanLanguage>,
) -> SmallVec<[Option<HanLanguage>; 2]> {
    let of_script = match &script.to_bytes() {
        b"Hira" | b"Kana" | b"Hrkt" => Some(HanLanguage::Japanese),
        b"Bopo" => Some(HanLanguage::TraditionalChinese),
        _ => None,
    };
    let first = own.or(of_script).or(user);
    let mut languages = smallvec![first];
    if first.is_some_and(|language| !language.is_chinese()) {
        languages.push(Some(
            user.filter(|user| user.is_chinese())
                .unwrap_or(HanLanguage::SimplifiedChinese),
        ));
    }
    languages
}

/// Where a font collection has the system's font for Chinese characters as
/// `language` writes them; `None`: as the system does.
pub(crate) fn fallback_key(language: Option<HanLanguage>) -> FallbackKey {
    let tag = language.map(|language| match language {
        HanLanguage::Japanese => "ja",
        HanLanguage::Korean => "ko",
        // Singapore writes the characters `zh-CN` does. That one shares its
        // place with text in no language.
        HanLanguage::SimplifiedChinese => "zh-SG",
        HanLanguage::TraditionalChinese => "zh-TW",
    });
    let language = tag.and_then(|tag| Language::parse(tag).ok());
    FallbackKey::new(HANI, language.as_ref())
}

/// Where [`crate::FontContext`] keeps the fonts text of `script` falls back to
/// when its `lang` says `own`. fontique looks for one list, by script: these
/// are under tags no script has, `script`'s with some letters in the other
/// case.
pub(crate) fn list_key(script: Script, own: Option<HanLanguage>) -> FallbackKey {
    const OTHER: u8 = b'a' ^ b'A';
    let changed = match own {
        None => [0, 0, 0, OTHER],
        Some(HanLanguage::Japanese) => [0, 0, OTHER, 0],
        Some(HanLanguage::Korean) => [0, 0, OTHER, OTHER],
        Some(HanLanguage::SimplifiedChinese) => [0, OTHER, 0, 0],
        Some(HanLanguage::TraditionalChinese) => [0, OTHER, 0, OTHER],
    };
    let mut tag = script.to_bytes();
    for (letter, change) in tag.iter_mut().zip(changed) {
        *letter ^= change;
    }
    FallbackKey::new(Script::from_bytes(tag), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use HanLanguage::{Japanese, Korean, SimplifiedChinese, TraditionalChinese};

    fn of(
        script: &[u8; 4],
        own: Option<HanLanguage>,
        user: Option<HanLanguage>,
    ) -> Vec<Option<HanLanguage>> {
        languages(Script::from_bytes(*script), own, user).to_vec()
    }

    #[test]
    fn the_text_s_language_goes_before_the_user_s() {
        for script in [b"Hani", b"Latn", b"Hang", b"Hira", b"Bopo"] {
            let own = Some(SimplifiedChinese);
            assert_eq!(of(script, own, Some(TraditionalChinese)), [own]);
        }
        let user = Some(TraditionalChinese);
        for script in [b"Hani", b"Latn", b"Hang"] {
            assert_eq!(of(script, None, user), [user]);
            assert_eq!(of(script, None, None), [None]);
        }
    }

    #[test]
    fn letters_of_one_language_are_in_its_fonts() {
        let (ja, tw) = (Some(Japanese), Some(TraditionalChinese));
        for kana in [b"Hira", b"Kana", b"Hrkt"] {
            assert_eq!(of(kana, None, tw), [ja, tw]);
            assert_eq!(of(kana, tw, ja), [tw]);
        }
        assert_eq!(of(b"Bopo", None, ja), [tw]);
        assert_eq!(
            of(b"Bopo", Some(SimplifiedChinese), None),
            [Some(SimplifiedChinese)]
        );
    }

    #[test]
    fn chinese_has_what_japanese_and_korean_lack() {
        for own in [Some(Japanese), Some(Korean)] {
            let (cn, tw) = (Some(SimplifiedChinese), Some(TraditionalChinese));
            assert_eq!(of(b"Hani", own, tw), [own, tw]);
            assert_eq!(of(b"Hani", own, own), [own, cn]);
            assert_eq!(of(b"Hani", own, None), [own, cn]);
        }
    }

    #[test]
    fn every_list_has_a_place_of_its_own() {
        let languages = [
            None,
            Some(Japanese),
            Some(Korean),
            Some(SimplifiedChinese),
            Some(TraditionalChinese),
        ];
        let mut keys = Vec::new();
        for script in [HANI, Script::from_bytes(*b"Latn")] {
            keys.push(FallbackKey::new(script, None));
            keys.extend(languages.map(|own| list_key(script, own)));
        }
        keys.extend(languages.into_iter().skip(1).map(fallback_key));
        for (at, key) in keys.iter().enumerate() {
            assert!(key.is_tracked());
            assert!(!keys[..at].contains(key), "{key:?}");
        }
    }
}
