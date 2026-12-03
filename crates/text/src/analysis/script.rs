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

const LATIN: FontiqueScript = FontiqueScript::from_bytes(*b"Latn");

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

/// Resolves one concrete [`fontique::Script`] per `char` of `text` following
/// UAX #24 with paired-bracket script propagation.
pub fn resolve_scripts(text: &str) -> Vec<FontiqueScript> {
    let char_count = text.chars().count();
    if char_count == 0 {
        return Vec::new();
    }
    if text.is_ascii() {
        return vec![LATIN; char_count];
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
            // does NOT include the current script, wait or pick its first
            // concrete extension when no current script exists.
            let exts = scx.get_script_extensions_val(ch);
            if let Some(cur) = current {
                if exts.contains(&cur) || exts.iter().all(is_neutral) {
                    resolved[idx] = Some(cur);
                } else if let Some(first_concrete) = exts.iter().find(|&s| !is_neutral(s)) {
                    script = first_concrete;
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
    fn common_only_text_defaults_to_latin() {
        assert_eq!(resolve_scripts("12345 !?"), vec![LATIN; 8]);
    }

    #[test]
    fn mixed_latin_and_han_split_scripts() {
        let scripts = resolve_scripts("hi 中");
        let han = FontiqueScript::from_bytes(*b"Hani");
        assert_eq!(scripts, [LATIN, LATIN, LATIN, han]);
    }
}
