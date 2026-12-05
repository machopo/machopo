//! UTS #51 Emoji presentation sequence scanner (`//third_party/blink/renderer/platform/fonts/symbols_iterator.cc`).
//!
//! Marks every `char` belonging to an emoji-presentation sequence so font
//! selection appends the emoji generic family and keeps multi-codepoint
//! sequences (ZWJ chains, Fitzpatrick skin-tone modifiers, regional indicator
//! flags, keycaps, black-flag tag sequences, VS16 overrides) in a single run.

use icu_properties::props::{
    Emoji, EmojiModifier, EmojiModifierBase, EmojiPresentation, ExtendedPictographic,
};
use icu_properties::{CodePointSetData, CodePointSetDataBorrowed};

const VS15_TEXT: char = '\u{FE0E}';
const VS16_EMOJI: char = '\u{FE0F}';
const ZWJ: char = '\u{200D}';
const COMBINING_ENCLOSING_KEYCAP: char = '\u{20E3}';
const BLACK_FLAG: char = '\u{1F3F4}';
const CANCEL_TAG: char = '\u{E007F}';

fn is_regional_indicator(ch: char) -> bool {
    matches!(ch, '\u{1F1E6}'..='\u{1F1FF}')
}

fn is_tag_spec(ch: char) -> bool {
    matches!(ch, '\u{E0020}'..='\u{E007E}')
}

fn is_keycap_base(ch: char) -> bool {
    matches!(ch, '0'..='9' | '#' | '*')
}

/// The first character with `Emoji_Presentation` (U+231A WATCH). Every
/// character that makes a sequence one of emoji presentation is here or
/// after it (a base with `Emoji_Presentation`, VS16, an emoji modifier, a
/// regional indicator, the black flag), but for the two [`may_make_emoji`]
/// names.
const FIRST_EMOJI_PRESENTATION: char = '\u{231A}';

/// Whether a text with `ch` in it may have an emoji-presentation sequence:
/// one without any such character has none, whatever else is in it (digits,
/// `#`, `*`, U+00A9 and the other characters with `Emoji` that default to
/// text). Blink's `Character::MaybeEmojiPresentation` asks the same of each
/// character before its scanner looks at it.
fn may_make_emoji(ch: char) -> bool {
    ch >= FIRST_EMOJI_PRESENTATION || ch == ZWJ || ch == COMBINING_ENCLOSING_KEYCAP
}

/// Scans `text` and returns one `bool` per `char`: `true` if that character
/// belongs to an emoji-presentation sequence (UTS #51).
pub fn scan_emoji_presentation(text: &str) -> Vec<bool> {
    let mut len: usize = 0;
    let mut may_have = false;
    for ch in text.chars() {
        len = len.saturating_add(1);
        may_have |= may_make_emoji(ch);
    }
    if !may_have {
        debug_assert!(
            !scan_sequences(text).contains(&true),
            "an emoji-presentation sequence in a text without a character that makes one: {text:?}"
        );
        return vec![false; len];
    }
    scan_sequences(text)
}

/// [`scan_emoji_presentation`], looking at every character.
fn scan_sequences(text: &str) -> Vec<bool> {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    if len == 0 {
        return Vec::new();
    }

    let emoji_set = CodePointSetData::new::<Emoji>();
    let emoji_pres = CodePointSetData::new::<EmojiPresentation>();
    let emoji_mod = CodePointSetData::new::<EmojiModifier>();
    let emoji_mod_base = CodePointSetData::new::<EmojiModifierBase>();
    let ext_pict = CodePointSetData::new::<ExtendedPictographic>();

    let mut out = vec![false; len];
    let mut i = 0;

    while i < len {
        // 1. Keycap sequence: [0-9#*] + optional VS16 + U+20E3.
        if is_keycap_base(chars[i]) {
            if i.checked_add(2).is_some_and(|end| {
                end < len
                    && chars[i.wrapping_add(1)] == VS16_EMOJI
                    && chars[end] == COMBINING_ENCLOSING_KEYCAP
            }) {
                out[i] = true;
                out[i.wrapping_add(1)] = true;
                out[i.wrapping_add(2)] = true;
                i = i.wrapping_add(3);
                continue;
            }
            if i.checked_add(1)
                .is_some_and(|next| next < len && chars[next] == COMBINING_ENCLOSING_KEYCAP)
            {
                out[i] = true;
                out[i.wrapping_add(1)] = true;
                i = i.wrapping_add(2);
                continue;
            }
        }

        // 2. Regional indicator flag pair: RI + RI.
        if is_regional_indicator(chars[i]) {
            if let Some(next) = i.checked_add(1)
                && next < len
                && is_regional_indicator(chars[next])
            {
                out[i] = true;
                out[next] = true;
                i = i.wrapping_add(2);
                continue;
            }
            out[i] = true;
            i = i.wrapping_add(1);
            continue;
        }

        // 3. Emoji tag sequence: U+1F3F4 + tag_spec+ + U+E007F.
        if chars[i] == BLACK_FLAG {
            let mut j = i.wrapping_add(1);
            while j < len && is_tag_spec(chars[j]) {
                j = j.wrapping_add(1);
            }
            if j > i.wrapping_add(1) && j < len && chars[j] == CANCEL_TAG {
                let end = j.wrapping_add(1);
                for slot in &mut out[i..end] {
                    *slot = true;
                }
                i = end;
                continue;
            }
        }

        // 4. General emoji / Extended_Pictographic sequence (possibly with
        //    VS15/VS16, Fitzpatrick modifier, and ZWJ chains).
        let start = i;
        if let Some((end, is_emoji_seq)) = consume_emoji_chain(
            &chars,
            start,
            emoji_set,
            emoji_pres,
            emoji_mod,
            emoji_mod_base,
            ext_pict,
        ) {
            if is_emoji_seq {
                for slot in &mut out[start..end] {
                    *slot = true;
                }
            }
            i = end;
            continue;
        }

        i = i.wrapping_add(1);
    }

    out
}

/// Attempts to consume an emoji / Extended_Pictographic item starting at
/// `start`, including optional VS15/VS16, skin-tone modifier, and ZWJ-joined
/// emoji elements. Returns `Some((end_index, is_emoji_presentation))` if
/// `chars[start]` is an emoji/pictographic base.
fn consume_emoji_chain(
    chars: &[char],
    start: usize,
    emoji_set: CodePointSetDataBorrowed<'_>,
    emoji_pres: CodePointSetDataBorrowed<'_>,
    emoji_mod: CodePointSetDataBorrowed<'_>,
    emoji_mod_base: CodePointSetDataBorrowed<'_>,
    ext_pict: CodePointSetDataBorrowed<'_>,
) -> Option<(usize, bool)> {
    let (mut pos, mut is_emoji_pres) = consume_single_emoji(
        chars,
        start,
        emoji_set,
        emoji_pres,
        emoji_mod,
        emoji_mod_base,
        ext_pict,
    )?;

    // Follow ZWJ-joined emoji elements: ZWJ + another emoji element turns the
    // whole sequence into emoji presentation (unless explicitly text-only).
    while pos < chars.len() && chars[pos] == ZWJ {
        let after_zwj = pos.wrapping_add(1);
        if let Some((next_end, _next_pres)) = consume_single_emoji(
            chars,
            after_zwj,
            emoji_set,
            emoji_pres,
            emoji_mod,
            emoji_mod_base,
            ext_pict,
        ) {
            pos = next_end;
            is_emoji_pres = true;
        } else {
            break;
        }
    }

    Some((pos, is_emoji_pres))
}

fn consume_single_emoji(
    chars: &[char],
    start: usize,
    emoji_set: CodePointSetDataBorrowed<'_>,
    emoji_pres: CodePointSetDataBorrowed<'_>,
    emoji_mod: CodePointSetDataBorrowed<'_>,
    emoji_mod_base: CodePointSetDataBorrowed<'_>,
    ext_pict: CodePointSetDataBorrowed<'_>,
) -> Option<(usize, bool)> {
    let ch = *chars.get(start)?;
    let is_candidate = emoji_set.contains(ch) || ext_pict.contains(ch);
    if !is_candidate || is_keycap_base(ch) {
        return None;
    }

    let mut pos = start.wrapping_add(1);
    let mut is_emoji = emoji_pres.contains(ch);

    if let Some(&next) = chars.get(pos) {
        if next == VS15_TEXT {
            return Some((pos.wrapping_add(1), false));
        }
        if next == VS16_EMOJI {
            is_emoji = true;
            pos = pos.wrapping_add(1);
        }
    }

    if emoji_mod_base.contains(ch)
        && let Some(&next) = chars.get(pos)
        && emoji_mod.contains(next)
    {
        is_emoji = true;
        pos = pos.wrapping_add(1);
    }

    Some((pos, is_emoji))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_has_no_emoji() {
        assert_eq!(scan_emoji_presentation("Hello 123 #*"), vec![false; 12]);
    }

    #[test]
    fn variation_selectors_control_emoji_vs_text_presentation() {
        // U+2764 HEAVY BLACK HEART defaults to text presentation.
        assert_eq!(scan_emoji_presentation("\u{2764}"), [false]);
        // With VS16 -> emoji presentation.
        assert_eq!(scan_emoji_presentation("\u{2764}\u{FE0F}"), [true, true]);
        // U+1F600 GRINNING FACE defaults to emoji presentation.
        assert_eq!(scan_emoji_presentation("\u{1F600}"), [true]);
        // With VS15 -> forced text presentation.
        assert_eq!(scan_emoji_presentation("\u{1F600}\u{FE0E}"), [false, false]);
    }

    #[test]
    fn zwj_modifier_flag_and_keycap_sequences_stay_marked_whole() {
        // Family ZWJ sequence.
        let zwj = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        assert_eq!(scan_emoji_presentation(zwj), vec![true; 5]);

        // Waving hand + medium skin tone.
        let mod_seq = "\u{1F44B}\u{1F3FD}";
        assert_eq!(scan_emoji_presentation(mod_seq), [true, true]);

        // US flag (regional indicator pair).
        let flag = "\u{1F1FA}\u{1F1F8}";
        assert_eq!(scan_emoji_presentation(flag), [true, true]);

        // Keycap '1' + VS16 + U+20E3.
        let keycap = "1\u{FE0F}\u{20E3}";
        assert_eq!(scan_emoji_presentation(keycap), [true, true, true]);
    }

    #[test]
    fn the_characters_that_make_a_sequence_emoji_are_looked_for() {
        // Each has one of them and nothing else that would have the text
        // looked into: the first character with emoji presentation, a
        // keycap without VS16, two that default to text joined by ZWJ.
        assert_eq!(scan_emoji_presentation("a\u{231A}"), [false, true]);
        assert_eq!(scan_emoji_presentation("1\u{20E3}"), [true, true]);
        assert_eq!(
            scan_emoji_presentation("\u{A9}\u{200D}\u{AE}"),
            [true, true, true]
        );
        // The one before the first with emoji presentation isn't one.
        assert_eq!(scan_emoji_presentation("a\u{2319}"), [false, false]);
    }

    #[test]
    fn no_other_character_makes_a_sequence_emoji() {
        // What the scan reads of the data: none of these properties is on a
        // character that isn't looked for.
        let presentation = CodePointSetData::new::<EmojiPresentation>();
        let modifier = CodePointSetData::new::<EmojiModifier>();
        let below = || ('\0'..FIRST_EMOJI_PRESENTATION).filter(|&ch| !may_make_emoji(ch));
        for ch in below() {
            assert!(!presentation.contains(ch), "{ch:?}");
            assert!(!modifier.contains(ch), "{ch:?}");
            assert!(!is_regional_indicator(ch) && ch != VS16_EMOJI && ch != BLACK_FLAG);
        }
        assert!(presentation.contains(FIRST_EMOJI_PRESENTATION));

        // And the scan itself: each alone, and beside the characters with
        // `Emoji` among them (keycap bases, and those that default to text),
        // on either side.
        let emoji = CodePointSetData::new::<Emoji>();
        let pictographic = CodePointSetData::new::<ExtendedPictographic>();
        let candidates: Vec<char> = below()
            .filter(|&ch| emoji.contains(ch) || pictographic.contains(ch))
            .collect();
        assert!(candidates.contains(&'1') && candidates.contains(&'\u{A9}'));
        let mut text = String::new();
        for ch in below() {
            text.clear();
            text.push(ch);
            for &other in &candidates {
                text.extend([other, ch, other, other, ch, ch]);
            }
            assert!(!scan_sequences(&text).contains(&true), "{ch:?}");
        }
    }
}
