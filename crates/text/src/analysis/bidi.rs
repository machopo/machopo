//! UAX #9 Bidirectional Algorithm backed by `unicode-bidi` with
//! `icu_properties` as its [`BidiDataSource`] (zero duplicated Unicode bidi
//! tables, guaranteed same Unicode version as `dom`'s `dir="auto"`).

use icu_properties::CodePointMapData;
use icu_properties::props::BidiClass as IcuBidiClass;
use unicode_bidi::data_source::BidiDataSource;
use unicode_bidi::{BidiClass, BidiInfo, Level};

/// Paragraph base direction input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BaseDirection {
    #[default]
    Ltr,
    Rtl,
    Auto,
}

/// Resolved bidi embedding levels for one paragraph of text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BidiAnalysis {
    /// Paragraph embedding level (`0` for LTR, `1` for RTL).
    pub paragraph_level: u8,
    /// Per-`char` resolved embedding level (even = LTR, odd = RTL).
    pub char_levels: Vec<u8>,
    /// True when the whole paragraph is uniformly level 0 (pure LTR).
    pub is_pure_ltr: bool,
}

/// Bridges `icu_properties::props::BidiClass` to `unicode_bidi::BidiDataSource`
/// so `unicode-bidi` needs no compiled-in hardcoded data tables.
struct IcuBidiData;

impl BidiDataSource for IcuBidiData {
    #[inline]
    fn bidi_class(&self, c: char) -> BidiClass {
        match CodePointMapData::<IcuBidiClass>::new().get(c) {
            IcuBidiClass::LeftToRight => BidiClass::L,
            IcuBidiClass::RightToLeft => BidiClass::R,
            IcuBidiClass::EuropeanNumber => BidiClass::EN,
            IcuBidiClass::EuropeanSeparator => BidiClass::ES,
            IcuBidiClass::EuropeanTerminator => BidiClass::ET,
            IcuBidiClass::ArabicNumber => BidiClass::AN,
            IcuBidiClass::CommonSeparator => BidiClass::CS,
            IcuBidiClass::ParagraphSeparator => BidiClass::B,
            IcuBidiClass::SegmentSeparator => BidiClass::S,
            IcuBidiClass::WhiteSpace => BidiClass::WS,
            IcuBidiClass::OtherNeutral => BidiClass::ON,
            IcuBidiClass::LeftToRightEmbedding => BidiClass::LRE,
            IcuBidiClass::LeftToRightOverride => BidiClass::LRO,
            IcuBidiClass::ArabicLetter => BidiClass::AL,
            IcuBidiClass::RightToLeftEmbedding => BidiClass::RLE,
            IcuBidiClass::RightToLeftOverride => BidiClass::RLO,
            IcuBidiClass::PopDirectionalFormat => BidiClass::PDF,
            IcuBidiClass::NonspacingMark => BidiClass::NSM,
            IcuBidiClass::BoundaryNeutral => BidiClass::BN,
            IcuBidiClass::FirstStrongIsolate => BidiClass::FSI,
            IcuBidiClass::LeftToRightIsolate => BidiClass::LRI,
            IcuBidiClass::RightToLeftIsolate => BidiClass::RLI,
            IcuBidiClass::PopDirectionalIsolate => BidiClass::PDI,
            _ => BidiClass::ON,
        }
    }
}

/// Fast check: whether `text` under `base` is guaranteed to resolve every
/// character to level 0 without invoking `unicode-bidi` (Blink's pure-LTR
/// fast path).
fn is_simple_ltr(text: &str, base: BaseDirection) -> bool {
    if base == BaseDirection::Rtl {
        return false;
    }
    // Pure ASCII has no RTL characters and no bidi control characters.
    if text.is_ascii() {
        return true;
    }
    let classes = CodePointMapData::<IcuBidiClass>::new();
    for ch in text.chars() {
        if ch.is_ascii() {
            continue;
        }
        match classes.get(ch) {
            IcuBidiClass::RightToLeft
            | IcuBidiClass::ArabicLetter
            | IcuBidiClass::ArabicNumber
            | IcuBidiClass::RightToLeftEmbedding
            | IcuBidiClass::RightToLeftOverride
            | IcuBidiClass::RightToLeftIsolate
            | IcuBidiClass::LeftToRightEmbedding
            | IcuBidiClass::LeftToRightOverride
            | IcuBidiClass::LeftToRightIsolate
            | IcuBidiClass::FirstStrongIsolate
            | IcuBidiClass::PopDirectionalFormat
            | IcuBidiClass::PopDirectionalIsolate => return false,
            _ => {}
        }
    }
    true
}

/// Runs UAX #9 over `text` with paragraph direction `base`.
pub fn analyze_bidi(text: &str, base: BaseDirection) -> BidiAnalysis {
    let char_count = text.chars().count();
    if char_count == 0 {
        return BidiAnalysis {
            paragraph_level: u8::from(base == BaseDirection::Rtl),
            char_levels: Vec::new(),
            is_pure_ltr: base != BaseDirection::Rtl,
        };
    }

    if is_simple_ltr(text, base) {
        let result = BidiAnalysis {
            paragraph_level: 0,
            char_levels: vec![0; char_count],
            is_pure_ltr: true,
        };
        #[cfg(debug_assertions)]
        {
            let full = analyze_bidi_full(text, base);
            debug_assert_eq!(result.paragraph_level, full.paragraph_level);
            debug_assert_eq!(result.char_levels, full.char_levels);
        }
        return result;
    }

    analyze_bidi_full(text, base)
}

fn analyze_bidi_full(text: &str, base: BaseDirection) -> BidiAnalysis {
    let default_level = match base {
        BaseDirection::Ltr => Some(Level::ltr()),
        BaseDirection::Rtl => Some(Level::rtl()),
        BaseDirection::Auto => None,
    };
    let info = BidiInfo::new_with_data_source(&IcuBidiData, text, default_level);
    let paragraph_level = info
        .paragraphs
        .first()
        .map_or(u8::from(base == BaseDirection::Rtl), |p| p.level.number());

    let mut char_levels = Vec::with_capacity(text.chars().count());
    let mut is_pure_ltr = paragraph_level == 0;
    for (byte_idx, _) in text.char_indices() {
        let level = info
            .levels
            .get(byte_idx)
            .map_or(paragraph_level, |l| l.number());
        if level != 0 {
            is_pure_ltr = false;
        }
        char_levels.push(level);
    }

    BidiAnalysis {
        paragraph_level,
        char_levels,
        is_pure_ltr,
    }
}

/// Returns visual left-to-right indices for a sequence of items with resolved
/// bidi `levels` (UAX #9 Rule L2).
pub fn reorder_visual(levels: &[u8]) -> Vec<usize> {
    let bidi_levels: Vec<Level> = levels
        .iter()
        .map(|&n| Level::new(n).unwrap_or_else(|_| Level::ltr()))
        .collect();
    BidiInfo::reorder_visual(&bidi_levels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_ltr_ascii_and_latin_take_fast_path() {
        let a = analyze_bidi("Hello, café 123!", BaseDirection::Ltr);
        assert!(a.is_pure_ltr);
        assert_eq!(a.paragraph_level, 0);
        assert!(a.char_levels.iter().all(|&l| l == 0));

        let auto = analyze_bidi("Hello world", BaseDirection::Auto);
        assert!(auto.is_pure_ltr);
        assert_eq!(auto.paragraph_level, 0);
    }

    #[test]
    fn mixed_hebrew_and_latin_resolves_levels_and_reorders_visually() {
        // "ab אב cd" in an LTR paragraph: Hebrew gets level 1.
        let a = analyze_bidi("ab \u{05D0}\u{05D1} cd", BaseDirection::Ltr);
        assert!(!a.is_pure_ltr);
        assert_eq!(a.paragraph_level, 0);
        assert_eq!(a.char_levels, [0, 0, 0, 1, 1, 0, 0, 0]);

        // In an RTL paragraph, "ab" gets level 2, Hebrew gets level 1.
        let r = analyze_bidi("ab \u{05D0}\u{05D1}", BaseDirection::Rtl);
        assert_eq!(r.paragraph_level, 1);
        assert_eq!(r.char_levels, [2, 2, 1, 1, 1]);

        // Visual reorder of [2, 1] -> [1, 0] (Hebrew on left, LTR word on right).
        assert_eq!(reorder_visual(&[2, 1]), [1, 0]);
        assert_eq!(reorder_visual(&[0, 1, 0]), [0, 1, 2]);
    }

    #[test]
    fn auto_direction_follows_first_strong_character() {
        let rtl = analyze_bidi("123 \u{05D0}bc", BaseDirection::Auto);
        assert_eq!(rtl.paragraph_level, 1);
        assert!(!rtl.is_pure_ltr);
    }

    #[test]
    fn isolates_keep_embedded_direction_isolated() {
        // RLI + "abc" + PDI inside LTR text.
        let text = "\u{2067}abc\u{2069} 1";
        let a = analyze_bidi(text, BaseDirection::Ltr);
        assert!(!a.is_pure_ltr);
        assert_eq!(a.paragraph_level, 0);
        // "abc" inside RLI gets level 2 (LTR inside RTL isolate).
        assert_eq!(a.char_levels[1], 2);
        assert_eq!(a.char_levels[2], 2);
        assert_eq!(a.char_levels[3], 2);
        // Trailing "1" outside PDI stays level 0.
        assert_eq!(*a.char_levels.last().unwrap(), 0);
    }
}
