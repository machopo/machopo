//! The characters at which a line is left whole by an `auto`
//! `text-decoration-skip-ink` (those Blink's
//! `Character::CanTextDecorationSkipInk` says no of): there would be little
//! of it left.

use icu_properties::CodePointSetData;
use icu_properties::props::EmojiPresentation;

/// Whether an under- or overline that skips ink isn't cut at `ch`: a slash,
/// a backslash and a low line, which run along it or right through it; a
/// CJK ideograph or a symbol written like one, a Hangul syllable or its
/// parts, a Linear B ideogram, and an emoji.
///
/// The characters are Blink's: `Character::IsCjkIdeographOrSymbol`'s (what
/// `character_property_data.h` lists, the emoji shown as such, and the
/// pictographs in Unicode's emoji ZWJ and modifier sequences) and the
/// blocks it asks for next to them.
pub(crate) fn keeps_decoration_line(ch: char) -> bool {
    match ch {
        '/' | '\\' | '_' => true,
        // Most text: nothing else before the first of the symbols, and an
        // ideograph is found first.
        '\0'..'\u{2C7}' => false,
        '\u{4E00}'..='\u{9FFF}' => true,
        _ => is_ideograph_or_symbol(ch) || is_shown_as_emoji(ch),
    }
}

/// Blink's lists of CJK ideographs and symbols, and its blocks.
fn is_ideograph_or_symbol(ch: char) -> bool {
    matches!(
        ch,
        '\u{2C7}'
            | '\u{2CA}'..='\u{2CB}'
            | '\u{2D9}'
            | '\u{1100}'..='\u{11FF}'
            | '\u{2020}'..='\u{2021}'
            | '\u{2030}'
            | '\u{203B}'..='\u{203C}'
            | '\u{2042}'
            | '\u{2047}'..='\u{2049}'
            | '\u{2051}'
            | '\u{20DD}'..='\u{20DE}'
            | '\u{2100}'
            | '\u{2103}'
            | '\u{2105}'
            | '\u{2109}'..='\u{210A}'
            | '\u{2113}'
            | '\u{2116}'
            | '\u{2121}'
            | '\u{212B}'
            | '\u{213B}'
            | '\u{2150}'..='\u{2152}'
            | '\u{2156}'..='\u{215A}'
            | '\u{2160}'..='\u{216B}'
            | '\u{2170}'..='\u{217B}'
            | '\u{217F}'
            | '\u{2189}'
            | '\u{2194}'..='\u{2195}'
            | '\u{2307}'
            | '\u{2312}'
            | '\u{23BE}'..='\u{23CC}'
            | '\u{23CE}'
            | '\u{2423}'
            | '\u{2460}'..='\u{2492}'
            | '\u{249C}'..='\u{24FF}'
            | '\u{25A0}'..='\u{25A2}'
            | '\u{25AA}'..='\u{25AB}'
            | '\u{25B1}'..='\u{25B3}'
            | '\u{25B6}'..='\u{25B7}'
            | '\u{25BC}'..='\u{25BD}'
            | '\u{25C0}'..='\u{25C1}'
            | '\u{25C6}'..='\u{25C7}'
            | '\u{25C9}'
            | '\u{25CB}'..='\u{25CC}'
            | '\u{25CE}'..='\u{25D3}'
            | '\u{25E2}'..='\u{25E6}'
            | '\u{25EF}'
            | '\u{2600}'..='\u{2603}'
            | '\u{2605}'..='\u{2606}'
            | '\u{260E}'
            | '\u{2616}'..='\u{2617}'
            | '\u{261D}'
            | '\u{2620}'
            | '\u{2640}'
            | '\u{2642}'
            | '\u{2660}'..='\u{266F}'
            | '\u{2672}'..='\u{267D}'
            | '\u{2695}'..='\u{2696}'
            | '\u{26A0}'
            | '\u{26A7}'
            | '\u{26D3}'
            | '\u{26F9}'
            | '\u{2708}'
            | '\u{270C}'..='\u{270D}'
            | '\u{2713}'
            | '\u{271A}'
            | '\u{273F}'..='\u{2740}'
            | '\u{2756}'
            | '\u{2763}'..='\u{2764}'
            | '\u{2776}'..='\u{277F}'
            | '\u{27A1}'
            | '\u{2B1A}'
            | '\u{2E80}'..='\u{2FDF}'
            | '\u{2FF0}'..='\u{302D}'
            | '\u{3031}'..='\u{31EF}'
            | '\u{3200}'..='\u{9FFF}'
            | '\u{A960}'..='\u{A97F}'
            | '\u{AC00}'..='\u{D7FF}'
            | '\u{F860}'..='\u{F862}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FE10}'..='\u{FE12}'
            | '\u{FE19}'
            | '\u{FE30}'..='\u{FE6F}'
            | '\u{FF00}'..='\u{FF0C}'
            | '\u{FF0E}'..='\u{FF1A}'
            | '\u{FF1D}'
            | '\u{FF1F}'..='\u{FFEF}'
            | '\u{10080}'..='\u{100FF}'
            | '\u{16FE0}'..='\u{18AFF}'
            | '\u{1B000}'..='\u{1B12F}'
            | '\u{1B170}'..='\u{1B2FF}'
            | '\u{1F100}'
            | '\u{1F110}'..='\u{1F129}'
            | '\u{1F130}'..='\u{1F149}'
            | '\u{1F150}'..='\u{1F169}'
            | '\u{1F170}'..='\u{1F189}'
            | '\u{1F200}'
            | '\u{1F202}'..='\u{1F219}'
            | '\u{1F21B}'..='\u{1F22E}'
            | '\u{1F230}'..='\u{1F231}'
            | '\u{1F237}'
            | '\u{1F23B}'..='\u{1F24F}'
            | '\u{1F252}'..='\u{1F2FF}'
            | '\u{1F321}'..='\u{1F32C}'
            | '\u{1F336}'
            | '\u{1F37D}'
            | '\u{1F394}'..='\u{1F39F}'
            | '\u{1F3CB}'..='\u{1F3CE}'
            | '\u{1F3D4}'..='\u{1F3DF}'
            | '\u{1F3F1}'..='\u{1F3F3}'
            | '\u{1F3F5}'..='\u{1F3F7}'
            | '\u{1F43F}'
            | '\u{1F441}'
            | '\u{1F4FD}'..='\u{1F4FE}'
            | '\u{1F53E}'..='\u{1F54A}'
            | '\u{1F54F}'
            | '\u{1F568}'..='\u{1F579}'
            | '\u{1F57B}'..='\u{1F594}'
            | '\u{1F597}'..='\u{1F5A3}'
            | '\u{1F5A5}'..='\u{1F5FA}'
            | '\u{1F650}'..='\u{1F67F}'
            | '\u{1F6C6}'..='\u{1F6CB}'
            | '\u{1F6CD}'..='\u{1F6CF}'
            | '\u{1F6D3}'..='\u{1F6D4}'
            | '\u{1F6D9}'..='\u{1F6DB}'
            | '\u{1F6E0}'..='\u{1F6EA}'
            | '\u{1F6ED}'..='\u{1F6F3}'
            | '\u{1F6FD}'..='\u{1F6FF}'
            | '\u{1F900}'..='\u{1F90B}'
            | '\u{1F93B}'
            | '\u{1F946}'
            | '\u{1FAC9}'..='\u{1FACC}'
            | '\u{20000}'..='\u{2FFFF}'
    )
}

/// Whether `ch` is an emoji unless told to be text. None is before U+231A.
fn is_shown_as_emoji(ch: char) -> bool {
    ch >= '\u{231A}' && CodePointSetData::new::<EmojiPresentation>().contains(ch)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Characters Chrome 160 draws an underline through whole, raised to
    /// cross their middle, and others it cuts it at.
    #[test]
    fn the_characters_chrome_keeps_a_line_whole_at() {
        for ch in
            "_/\\中文、。「Ａ！ｶㄅあ한①※★❤♀\u{1F600}\u{1F3F3}\u{20000}\u{1100}\u{10080}†‰".chars()
        {
            assert!(keeps_decoration_line(ch), "{ch:?}");
        }
        for ch in "gjpqy8|(,;·—…µקيปΡ\u{2022}\u{2193}\u{FF1B}\u{FF1E}\u{10000}".chars() {
            assert!(!keeps_decoration_line(ch), "{ch:?}");
        }
        assert!(!is_shown_as_emoji('\u{2319}'));
        assert!(is_shown_as_emoji('\u{231A}'));
    }

    /// None of what a shorter way out leaves behind is one.
    #[test]
    fn none_is_before_the_first_of_the_symbols() {
        let emoji = CodePointSetData::new::<EmojiPresentation>();
        assert!(('\0'..'\u{231A}').all(|ch| !emoji.contains(ch)));
        assert!(('\0'..'\u{2C7}').all(|ch| !is_ideograph_or_symbol(ch)));
    }
}
