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

/// Scans `text` and returns one `bool` per `char`: `true` if that character
/// belongs to an emoji-presentation sequence (UTS #51).
pub fn scan_emoji_presentation(text: &str) -> Vec<bool> {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    if len == 0 {
        return Vec::new();
    }
    if text.is_ascii() {
        return vec![false; len];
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
}
