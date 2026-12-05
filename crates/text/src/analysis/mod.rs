//! Unicode text analysis: Bidi (UAX #9), Script runs (UAX #24), Emoji
//! presentation sequences (UTS #51), line break opportunities (UAX #14 with
//! fast pair table), and grapheme / word boundaries (UAX #29).

pub mod bidi;
pub mod emoji;
pub mod line_table;
pub mod script;

use fontique::Script;
use icu_properties::CodePointSetData;
use icu_properties::props::DefaultIgnorableCodePoint;
use icu_segmenter::options::{
    LineBreakOptions, LineBreakStrictness, LineBreakWordOption, WordBreakInvariantOptions,
};
use icu_segmenter::{GraphemeClusterSegmenter, LineSegmenter, WordSegmenter};

pub use bidi::{BaseDirection, BidiAnalysis, reorder_visual};
pub use emoji::scan_emoji_presentation;
pub use script::{icu_to_fontique_script, resolve_scripts};

/// CSS `word-break` / `line-break` rules governing UAX #14 opportunity lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LineBreakRule {
    #[default]
    Normal,
    BreakAll,
    KeepAll,
}

/// Options for [`Analyzer::analyze`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct AnalysisOptions {
    pub base_direction: BaseDirection,
    pub line_break: LineBreakRule,
    /// Whether to compute UAX #29 word boundaries (off by default for web
    /// layout, matching our previous optimization).
    pub word_boundaries: bool,
}

/// Per-character analysis flags and resolved properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CharInfo {
    /// Byte offset of this character in the analyzed source `&str`.
    pub byte_offset: u32,
    /// Resolved ISO 15924 script (UAX #24).
    pub script: Script,
    /// Resolved bidi embedding level (even = LTR, odd = RTL).
    pub bidi_level: u8,
    /// Bitflags (see `FLAG_*` constants).
    flags: u16,
}

const FLAG_GRAPHEME_START: u16 = 1 << 0;
const FLAG_WORD_BOUNDARY: u16 = 1 << 1;
const FLAG_LINE_BREAK: u16 = 1 << 2;
const FLAG_MANDATORY_BREAK: u16 = 1 << 3;
const FLAG_WHITESPACE: u16 = 1 << 4;
const FLAG_DEFAULT_IGNORABLE: u16 = 1 << 5;
const FLAG_INLINE_OBJECT: u16 = 1 << 6;
const FLAG_EMOJI: u16 = 1 << 7;
const FLAG_SOFT_HYPHEN: u16 = 1 << 8;

impl CharInfo {
    #[inline]
    pub fn is_grapheme_start(self) -> bool {
        self.flags & FLAG_GRAPHEME_START != 0
    }

    #[inline]
    pub fn is_word_boundary(self) -> bool {
        self.flags & FLAG_WORD_BOUNDARY != 0
    }

    #[inline]
    pub fn is_line_break_opportunity(self) -> bool {
        self.flags & FLAG_LINE_BREAK != 0
    }

    #[inline]
    pub fn is_mandatory_break(self) -> bool {
        self.flags & FLAG_MANDATORY_BREAK != 0
    }

    #[inline]
    pub fn is_whitespace(self) -> bool {
        self.flags & FLAG_WHITESPACE != 0
    }

    #[inline]
    pub fn is_default_ignorable(self) -> bool {
        self.flags & FLAG_DEFAULT_IGNORABLE != 0
    }

    #[inline]
    pub fn is_inline_object(self) -> bool {
        self.flags & FLAG_INLINE_OBJECT != 0
    }

    #[inline]
    pub fn is_emoji(self) -> bool {
        self.flags & FLAG_EMOJI != 0
    }

    #[inline]
    pub fn is_soft_hyphen(self) -> bool {
        self.flags & FLAG_SOFT_HYPHEN != 0
    }

    #[inline]
    pub fn is_rtl(self) -> bool {
        self.bidi_level & 1 != 0
    }
}

/// Complete analysis of one paragraph of text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextAnalysis {
    pub paragraph_level: u8,
    pub is_pure_ltr: bool,
    pub chars: Vec<CharInfo>,
}

/// Reusable text analyzer carrying lookup counters for tests.
#[derive(Default)]
pub struct Analyzer {
    line_positions: Vec<usize>,
    texts_looked_up: usize,
    words_given: usize,
}

impl Analyzer {
    pub fn new() -> Self {
        Self::default()
    }

    /// `(texts_looked_up_in_table, words_handed_to_icu4x)` counters for tests.
    pub fn line_breaks_looked_up(&self) -> (usize, usize) {
        (self.texts_looked_up, self.words_given)
    }

    /// Analyzes `text` under `options`. `U+FFFC` (Object Replacement
    /// Character) marks inline objects (atomic inlines).
    pub fn analyze(&mut self, text: &str, options: AnalysisOptions) -> TextAnalysis {
        self.analyze_with_char_rules(text, options, &[])
    }

    /// Analyzes `text`, using per-character [`LineBreakRule`]s when
    /// `char_line_breaks` is non-empty (e.g. a paragraph mixing `word-break`
    /// values across inline elements); when empty, `options.line_break` applies
    /// uniformly.
    pub fn analyze_with_char_rules(
        &mut self,
        text: &str,
        options: AnalysisOptions,
        char_line_breaks: &[LineBreakRule],
    ) -> TextAnalysis {
        let bidi = bidi::analyze_bidi(text, options.base_direction);
        let scripts = script::resolve_scripts(text);
        let emoji = emoji::scan_emoji_presentation(text);

        let char_count = scripts.len();
        if char_count == 0 {
            return TextAnalysis {
                paragraph_level: bidi.paragraph_level,
                is_pure_ltr: bidi.is_pure_ltr,
                chars: Vec::new(),
            };
        }

        // Line break opportunities (byte positions BEFORE which a break may occur).
        self.line_positions.clear();
        if char_line_breaks.is_empty() {
            let segmenter = make_line_segmenter(options.line_break);
            if options.line_break == LineBreakRule::Normal {
                self.texts_looked_up = self.texts_looked_up.wrapping_add(1);
                let given = line_table::line_breaks(text, segmenter, &mut self.line_positions);
                self.words_given = self.words_given.wrapping_add(given);
                #[cfg(debug_assertions)]
                {
                    let expected: Vec<usize> = segmenter
                        .segment_str(text)
                        .filter(|&pos| pos != 0 && pos != text.len())
                        .collect();
                    debug_assert_eq!(
                        self.line_positions, expected,
                        "line_table diverged from ICU4X for {text:?}"
                    );
                }
            } else {
                self.line_positions.extend(
                    segmenter
                        .segment_str(text)
                        .filter(|&pos| pos != 0 && pos != text.len()),
                );
            }
        } else {
            let has_normal = char_line_breaks.contains(&LineBreakRule::Normal);
            let has_break_all = char_line_breaks.contains(&LineBreakRule::BreakAll);
            let has_keep_all = char_line_breaks.contains(&LineBreakRule::KeepAll);
            let collect_for = |present: bool, rule: LineBreakRule| -> Vec<usize> {
                if !present {
                    return Vec::new();
                }
                make_line_segmenter(rule)
                    .segment_str(text)
                    .filter(|&pos| pos != 0 && pos != text.len())
                    .collect()
            };
            let normal_pos = collect_for(has_normal, LineBreakRule::Normal);
            let break_all_pos = collect_for(has_break_all, LineBreakRule::BreakAll);
            let keep_all_pos = collect_for(has_keep_all, LineBreakRule::KeepAll);
            for (char_idx, (byte_pos, _)) in text.char_indices().enumerate() {
                if byte_pos == 0 {
                    continue;
                }
                let rule = char_line_breaks
                    .get(char_idx)
                    .copied()
                    .unwrap_or(options.line_break);
                let list = match rule {
                    LineBreakRule::Normal => &normal_pos,
                    LineBreakRule::BreakAll => &break_all_pos,
                    LineBreakRule::KeepAll => &keep_all_pos,
                };
                if list.binary_search(&byte_pos).is_ok() {
                    self.line_positions.push(byte_pos);
                }
            }
        }

        // A text of characters that are each a grapheme cluster of their own
        // (most are: Latin and its punctuation) isn't given to the segmenter,
        // but for the debug build to check it against.
        let alone = text.chars().all(alone_in_grapheme);
        let grapheme_seg = GraphemeClusterSegmenter::new();
        let mut gb_iter =
            (!alone || cfg!(debug_assertions)).then(|| grapheme_seg.segment_str(text).peekable());
        let mut after_carriage_return = false;
        let word_seg = options
            .word_boundaries
            .then(|| WordSegmenter::new_auto(WordBreakInvariantOptions::default()));
        let mut wb_iter = word_seg
            .as_ref()
            .map(|seg| seg.segment_str(text).peekable());
        let mut lb_idx: usize = 0;

        let ignorables = CodePointSetData::new::<DefaultIgnorableCodePoint>();
        let mut chars = Vec::with_capacity(char_count);

        for (char_idx, (byte_pos, ch)) in text.char_indices().enumerate() {
            let segmented = gb_iter.as_mut().map(|gb_iter| {
                while let Some(&g) = gb_iter.peek()
                    && g < byte_pos
                {
                    let _ = gb_iter.next();
                }
                let starts = gb_iter.peek() == Some(&byte_pos);
                if starts {
                    let _ = gb_iter.next();
                }
                starts
            });
            let is_grapheme = if alone {
                // Only a line feed stays with the carriage return before it.
                let starts = !(ch == '\n' && after_carriage_return);
                debug_assert!(
                    segmented.is_none_or(|segmented| segmented == starts),
                    "a character alone in its grapheme cluster isn't, at {byte_pos} of {text:?}"
                );
                starts
            } else {
                segmented.unwrap_or(true)
            };
            after_carriage_return = ch == '\r';

            let mut is_word = false;
            if let Some(wb) = &mut wb_iter {
                while let Some(&w) = wb.peek()
                    && w < byte_pos
                {
                    let _ = wb.next();
                }
                if wb.peek() == Some(&byte_pos) {
                    is_word = true;
                    let _ = wb.next();
                }
            }

            while lb_idx < self.line_positions.len() && self.line_positions[lb_idx] < byte_pos {
                lb_idx = lb_idx.wrapping_add(1);
            }
            let is_line_break =
                lb_idx < self.line_positions.len() && self.line_positions[lb_idx] == byte_pos;
            if is_line_break {
                lb_idx = lb_idx.wrapping_add(1);
            }

            let mut flags: u16 = 0;
            if is_grapheme {
                flags |= FLAG_GRAPHEME_START;
            }
            if is_word {
                flags |= FLAG_WORD_BOUNDARY;
            }
            if is_line_break {
                flags |= FLAG_LINE_BREAK;
            }
            if matches!(
                ch,
                '\n' | '\r' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
            ) {
                flags |= FLAG_MANDATORY_BREAK;
            }
            if ch.is_whitespace() {
                flags |= FLAG_WHITESPACE;
            }
            // No ASCII character is one.
            if !ch.is_ascii() && ignorables.contains(ch) {
                flags |= FLAG_DEFAULT_IGNORABLE;
            }
            if ch == '\u{FFFC}' {
                flags |= FLAG_INLINE_OBJECT;
            }
            if emoji[char_idx] {
                flags |= FLAG_EMOJI;
            }
            if ch == '\u{00AD}' {
                flags |= FLAG_SOFT_HYPHEN;
            }

            let byte_offset = u32::try_from(byte_pos).unwrap_or(u32::MAX);
            chars.push(CharInfo {
                byte_offset,
                script: scripts[char_idx],
                bidi_level: bidi.char_levels[char_idx],
                flags,
            });
        }

        // CSS Text 3 §5.1 / CSS Text 4 atomic inline wrapping: each inline
        // object (`U+FFFC`) is its own grapheme cluster and carries soft wrap
        // opportunities both before and after it, except adjacent to a
        // mandatory break.
        for i in 0..chars.len() {
            if !chars[i].is_inline_object() {
                continue;
            }
            chars[i].flags |= FLAG_GRAPHEME_START;
            if i > 0 && !chars[i.saturating_sub(1)].is_mandatory_break() {
                chars[i].flags |= FLAG_LINE_BREAK;
            }
            if let Some(next) = chars.get_mut(i.saturating_add(1)) {
                next.flags |= FLAG_GRAPHEME_START;
                if !next.is_mandatory_break() {
                    next.flags |= FLAG_LINE_BREAK;
                }
            }
        }

        TextAnalysis {
            paragraph_level: bidi.paragraph_level,
            is_pure_ltr: bidi.is_pure_ltr,
            chars,
        }
    }
}

/// Whether `ch` is a grapheme cluster of its own wherever it is among such
/// characters, but a line feed after a carriage return: one that UAX #29
/// joins to nothing (`Grapheme_Cluster_Break` is `Other`, `Control`, `CR` or
/// `LF`). The rules that join such characters all need one that isn't (an
/// extending mark, ZWJ, a regional indicator, a Hangul syllable part, a
/// prepended mark). Whole blocks, for a check that reads no table: everything
/// before the combining marks, and General Punctuation from the dashes to
/// U+205E.
fn alone_in_grapheme(ch: char) -> bool {
    matches!(ch, '\0'..='\u{2FF}' | '\u{2010}'..='\u{205E}')
}

fn make_line_segmenter(rule: LineBreakRule) -> icu_segmenter::LineSegmenterBorrowed<'static> {
    let mut lb_opts = LineBreakOptions::default();
    match rule {
        LineBreakRule::Normal => {}
        LineBreakRule::BreakAll => {
            lb_opts.word_option = Some(LineBreakWordOption::BreakAll);
        }
        LineBreakRule::KeepAll => {
            lb_opts.word_option = Some(LineBreakWordOption::KeepAll);
            lb_opts.strictness = Some(LineBreakStrictness::Strict);
        }
    }
    LineSegmenter::new_auto(lb_opts)
}

/// Returns the previous UAX #29 grapheme cluster boundary strictly before
/// `offset` in `text`, or `0`.
pub fn prev_grapheme_boundary(text: &str, offset: usize) -> usize {
    let clamped = offset.min(text.len());
    let seg = GraphemeClusterSegmenter::new();
    let mut prev = 0;
    for pos in seg.segment_str(text) {
        if pos >= clamped {
            break;
        }
        prev = pos;
    }
    prev
}

/// Returns the next UAX #29 grapheme cluster boundary strictly after `offset`
/// in `text`, or `text.len()`.
pub fn next_grapheme_boundary(text: &str, offset: usize) -> usize {
    let clamped = offset.min(text.len());
    let seg = GraphemeClusterSegmenter::new();
    for pos in seg.segment_str(text) {
        if pos > clamped {
            return pos;
        }
    }
    text.len()
}

/// Returns the previous UAX #29 word boundary strictly before `offset` in
/// `text`, skipping pure whitespace runs so word-left lands on the start of a
/// word (standard desktop editor behavior).
pub fn prev_word_boundary(text: &str, offset: usize) -> usize {
    let clamped = offset.min(text.len());
    let seg = WordSegmenter::new_auto(WordBreakInvariantOptions::default());
    let boundaries: Vec<usize> = seg.segment_str(text).collect();
    let mut idx = boundaries.partition_point(|&b| b < clamped);
    while idx > 0 {
        idx = idx.wrapping_sub(1);
        let start = boundaries[idx];
        let end = boundaries
            .get(idx.wrapping_add(1))
            .copied()
            .unwrap_or(clamped)
            .min(clamped);
        if start < end && !text[start..end].chars().all(char::is_whitespace) {
            return start;
        }
    }
    0
}

/// Returns the next UAX #29 word boundary strictly after `offset` in `text`,
/// skipping pure whitespace runs so word-right lands at the end of a word.
pub fn next_word_boundary(text: &str, offset: usize) -> usize {
    let clamped = offset.min(text.len());
    let seg = WordSegmenter::new_auto(WordBreakInvariantOptions::default());
    let boundaries: Vec<usize> = seg.segment_str(text).collect();
    let mut idx = boundaries.partition_point(|&b| b <= clamped);
    while idx < boundaries.len() {
        let end = boundaries[idx];
        let start = idx
            .checked_sub(1)
            .map_or(clamped, |p| boundaries[p].max(clamped));
        if start < end && !text[start..end].chars().all(char::is_whitespace) {
            return end;
        }
        idx = idx.wrapping_add(1);
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use icu_properties::CodePointMapData;
    use icu_properties::props::GraphemeClusterBreak;

    use super::*;

    #[test]
    fn the_characters_alone_in_their_grapheme_are_by_the_data() {
        let breaks = CodePointMapData::<GraphemeClusterBreak>::new();
        let ignorables = CodePointSetData::new::<DefaultIgnorableCodePoint>();
        let mut all = String::new();
        let mut others = Vec::new();
        for ch in ('\0'..='\u{205E}').filter(|&ch| alone_in_grapheme(ch)) {
            if !matches!(
                breaks.get(ch),
                GraphemeClusterBreak::Other
                    | GraphemeClusterBreak::Control
                    | GraphemeClusterBreak::CR
                    | GraphemeClusterBreak::LF
            ) {
                others.push(format!("U+{:04X}", u32::from(ch)));
            }
            assert!(!(ch.is_ascii() && ignorables.contains(ch)), "{ch:?}");
            all.push(ch);
        }
        assert!(others.is_empty(), "these join their neighbors: {others:?}");
        // Those just outside don't count: a combining mark, ZWJ.
        assert!(!alone_in_grapheme('\u{300}') && !alone_in_grapheme('\u{200D}'));

        // And the segmenter says so, of all of them in one text: every
        // character starts a cluster.
        let analysis = Analyzer::new().analyze(&all, AnalysisOptions::default());
        assert!(analysis.chars.iter().all(|info| info.is_grapheme_start()));
    }

    #[test]
    fn a_line_feed_stays_with_its_carriage_return() {
        let starts = |text: &str| -> Vec<bool> {
            Analyzer::new()
                .analyze(text, AnalysisOptions::default())
                .chars
                .iter()
                .map(|info| info.is_grapheme_start())
                .collect()
        };
        assert_eq!(
            starts("a\r\nb\n\r\r\n"),
            [true, true, false, true, true, true, true, false]
        );
        // With a character that joins its neighbor, the segmenter decides
        // all of them: the mark and the line feed alike.
        assert_eq!(starts("e\u{301}\r\nb"), [true, false, true, false, true]);
        assert_eq!(starts("\u{201C}e\u{2014}"), [true, true, true]);
    }

    #[test]
    fn characters_ignored_by_default_are_flagged_outside_ascii_alone() {
        let analysis = Analyzer::new().analyze("a\u{AD}\u{200B}b", AnalysisOptions::default());
        let flagged: Vec<bool> = analysis
            .chars
            .iter()
            .map(|info| info.is_default_ignorable())
            .collect();
        assert_eq!(flagged, [false, true, true, false]);
    }
}
