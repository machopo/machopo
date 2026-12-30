//! UAX #24 Script Run resolution (`//third_party/blink/renderer/platform/fonts/script_run_iterator.cc`).
//!
//! Resolves `Common`, `Inherited`, and `Unknown` characters to concrete
//! ISO 15924 scripts using `icu_properties::ScriptWithExtensions` and paired
//! bracket matching so punctuation and enclosing brackets stay in the same
//! shaping run as their surrounding text.

use fontique::Script as FontiqueScript;
use icu_properties::props::{BidiMirroringGlyph, BidiPairedBracketType, Script as IcuScript};
use icu_properties::script::ScriptWithExtensions;
use icu_properties::{CodePointMapData, PropertyNamesShort};

pub(super) const LATIN: FontiqueScript = FontiqueScript::from_bytes(*b"Latn");

/// Maximum paired bracket nesting tracked for UAX #24 script matching.
const MAX_BRACKET_STACK: usize = 64;

/// Converts an ICU4X `Script` enum value to a 4-byte ISO 15924 `fontique::Script`.
pub fn icu_to_fontique_script(script: IcuScript) -> FontiqueScript {
    let names = PropertyNamesShort::<IcuScript>::new();
    names
        .get(script)
        .and_then(|s| FontiqueScript::parse(s).ok())
        .unwrap_or(LATIN)
}

fn is_neutral(script: IcuScript) -> bool {
    matches!(
        script,
        IcuScript::Common | IcuScript::Inherited | IcuScript::Unknown
    )
}

struct BracketEntry {
    /// Expected closing bracket character.
    close: char,
    /// Char index in `out` of the opening bracket so we can backfill its
    /// script if the bracket opened before the run's script was determined.
    open_index: usize,
    /// Script active at the opening bracket (`None` if not yet resolved).
    script: Option<IcuScript>,
}

/// Whether `ch` is one of the characters a text of which, and of nothing
/// else, is Latin throughout: each is Latin itself, or takes the script of
/// what it is among and may be among Latin (its script is Common or
/// Inherited, and its script extensions, if it has any, have Latin). Whole
/// blocks, for a check that reads no table: Latin and its punctuation up to
/// Latin Extended-B, General Punctuation up to U+204E (three of those after
/// it are of other scripts alone), the currency signs, arrows and
/// mathematical operators. Blink's `ScriptRunIterator` keeps such a set for
/// each script, of the characters that leave a run of it going.
pub(crate) fn stays_latin(ch: char) -> bool {
    matches!(
        ch,
        '\0'..='\u{24F}'
            | '\u{2000}'..='\u{204E}'
            | '\u{20A0}'..='\u{20CF}'
            | '\u{2190}'..='\u{22FF}'
    )
}

/// Resolves one concrete [`fontique::Script`] per `char` of `text` following
/// UAX #24 with paired-bracket script propagation.
pub fn resolve_scripts(text: &str) -> Vec<FontiqueScript> {
    let mut char_count: usize = 0;
    let mut latin = true;
    for ch in text.chars() {
        char_count = char_count.saturating_add(1);
        latin &= stays_latin(ch);
    }
    if latin {
        debug_assert!(
            resolve_each(text).iter().all(|&script| script == LATIN),
            "a script other than Latin in a text of characters that stay Latin: {text:?}"
        );
        return vec![LATIN; char_count];
    }
    resolve_each(text)
}

/// [`resolve_scripts`], looking at every character.
fn resolve_each(text: &str) -> Vec<FontiqueScript> {
    let char_count = text.chars().count();
    if char_count == 0 {
        return Vec::new();
    }

    let scx = ScriptWithExtensions::new();
    let brackets = CodePointMapData::<BidiMirroringGlyph>::new();

    let mut resolved: Vec<Option<IcuScript>> = vec![None; char_count];
    let mut stack: Vec<BracketEntry> = Vec::new();
    let mut current: Option<IcuScript> = None;
    let mut pending_start: usize = 0;

    for (idx, ch) in text.chars().enumerate() {
        let mut script = scx.get_script_val(ch);
        let mirror = brackets.get(ch);

        // Paired bracket handling (UAX #24 §5.1): opening brackets record the
        // current script; closing brackets match the nearest open entry and
        // inherit its script.
        if mirror.paired_bracket_type == BidiPairedBracketType::Open {
            if let Some(close) = mirror.mirroring_glyph
                && stack.len() < MAX_BRACKET_STACK
            {
                stack.push(BracketEntry {
                    close,
                    open_index: idx,
                    script: current,
                });
            }
            resolved[idx] = current;
            continue;
        }
        if mirror.paired_bracket_type == BidiPairedBracketType::Close
            && let Some(pos) = stack.iter().rposition(|entry| entry.close == ch)
        {
            let entry = stack[pos].script;
            let open_index = stack[pos].open_index;
            stack.truncate(pos);
            if let Some(s) = entry {
                resolved[idx] = Some(s);
                if resolved[open_index].is_none() {
                    resolved[open_index] = Some(s);
                }
                continue;
            }
        }

        if is_neutral(script) {
            // Check Script_Extensions: if the character has extensions and
            // does NOT include the current script, wait or pick a concrete
            // extension when no current script exists: Han if it is one. An
            // ideographic full stop is Bopomofo's as well, which would come
            // first, and is in its fonts then; Chrome's is in Han's.
            let exts = scx.get_script_extensions_val(ch);
            if let Some(cur) = current {
                if exts.contains(&cur) || exts.iter().all(is_neutral) {
                    resolved[idx] = Some(cur);
                } else if let Some(concrete) = exts
                    .contains(&IcuScript::Han)
                    .then_some(IcuScript::Han)
                    .or_else(|| exts.iter().find(|&s| !is_neutral(s)))
                {
                    script = concrete;
                    current = Some(script);
                    resolved[idx] = Some(script);
                } else {
                    resolved[idx] = Some(cur);
                }
            } else {
                // Leading Common/Inherited characters will be backfilled once
                // the first concrete script appears (or default to Latin).
                resolved[idx] = None;
            }
            continue;
        }

        // Concrete script encountered: backfill any leading unresolved chars
        // and any open bracket entries waiting for the first script.
        if current.is_none() {
            for slot in &mut resolved[pending_start..idx] {
                if slot.is_none() {
                    *slot = Some(script);
                }
            }
            for entry in &mut stack {
                if entry.script.is_none() {
                    entry.script = Some(script);
                }
            }
            pending_start = idx;
        }
        current = Some(script);
        resolved[idx] = Some(script);
    }

    resolved
        .into_iter()
        .map(|s| s.map_or(LATIN, icu_to_fontique_script))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_resolves_to_latin() {
        assert_eq!(resolve_scripts("Hello 123!"), vec![LATIN; 10]);
    }

    #[test]
    fn leading_punctuation_adopts_following_script() {
        let scripts = resolve_scripts("123 \u{03B1}\u{03B2}");
        let greek = FontiqueScript::from_bytes(*b"Grek");
        assert_eq!(scripts, vec![greek; 6]);
    }

    #[test]
    fn paired_brackets_keep_outer_script() {
        // Latin "(" + Greek "α" + ")" -> closing ")" matches opening "(" (Latin).
        let scripts = resolve_scripts("a(\u{03B1})");
        let greek = FontiqueScript::from_bytes(*b"Grek");
        assert_eq!(scripts, [LATIN, LATIN, greek, LATIN]);
    }

    #[test]
    fn punctuation_written_among_han_is_han_after_another_script() {
        let han = FontiqueScript::from_bytes(*b"Hani");
        assert_eq!(resolve_scripts("a\u{3002}"), [LATIN, han]);
        // It goes with kana, Bopomofo and Hangul it follows.
        for (letter, script) in [
            ('\u{3042}', b"Hira"),
            ('\u{3105}', b"Bopo"),
            ('\u{AC00}', b"Hang"),
        ] {
            let script = FontiqueScript::from_bytes(*script);
            assert_eq!(resolve_scripts(&format!("{letter}\u{3002}")), [script; 2]);
        }
    }

    #[test]
    fn common_only_text_defaults_to_latin() {
        assert_eq!(resolve_scripts("12345 !?"), vec![LATIN; 8]);
    }

    #[test]
    fn the_characters_that_stay_latin_do_by_the_data() {
        let scx = ScriptWithExtensions::new();
        let mut all = String::new();
        let mut others = Vec::new();
        for ch in ('\0'..='\u{22FF}').filter(|&ch| stays_latin(ch)) {
            let script = scx.get_script_val(ch);
            let extensions = scx.get_script_extensions_val(ch);
            if script != IcuScript::Latin
                && !(is_neutral(script)
                    && (extensions.contains(&IcuScript::Latin)
                        || extensions.iter().all(is_neutral)))
            {
                others.push(format!("U+{:04X}", u32::from(ch)));
            }
            all.push(ch);
        }
        assert!(others.is_empty(), "these don't stay Latin: {others:?}");
        // And looking at every character says so: all of them in one text,
        // in order and backwards (the punctuation before any letter).
        assert!(resolve_each(&all).iter().all(|&script| script == LATIN));
        let backwards: String = all.chars().rev().collect();
        assert!(
            resolve_each(&backwards)
                .iter()
                .all(|&script| script == LATIN)
        );
    }

    #[test]
    fn a_character_of_another_script_has_every_character_looked_at() {
        let greek = FontiqueScript::from_bytes(*b"Grek");
        // Characters outside the blocks that stay Latin: the first IPA
        // extension, a combining mark, a semicolon of Arabic and Adlam, the
        // Greek ohm sign, the first after the mathematical operators.
        for other in ['\u{250}', '\u{300}', '\u{204F}', '\u{2126}', '\u{2300}'] {
            assert!(!stays_latin(other), "{other:?}");
        }
        // A text with one Greek letter among characters that stay Latin.
        assert_eq!(resolve_scripts("\u{201C}\u{3B1}\u{2014}"), vec![greek; 3]);
        // And one of those characters alone is a text of Latin.
        assert_eq!(
            resolve_scripts("\u{201C}a\u{2014}\u{E9}\u{20AC}\u{2192}"),
            vec![LATIN; 6]
        );
    }

    #[test]
    fn mixed_latin_and_han_split_scripts() {
        let scripts = resolve_scripts("hi 中");
        let han = FontiqueScript::from_bytes(*b"Hani");
        assert_eq!(scripts, [LATIN, LATIN, LATIN, han]);
    }
}
