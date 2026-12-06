//! Unicode text analysis: Bidi (UAX #9), Script runs (UAX #24), Emoji
//! presentation sequences (UTS #51), line break opportunities (UAX #14 with
//! fast pair table), and grapheme / word boundaries (UAX #29).

pub mod bidi;
pub mod emoji;
pub mod line_table;
pub mod script;

use std::ops::Range;

use fontique::Script;
use icu_properties::CodePointSetData;
use icu_properties::props::DefaultIgnorableCodePoint;
use icu_segmenter::options::{
    LineBreakOptions, LineBreakStrictness, LineBreakWordOption, WordBreakInvariantOptions,
};
use icu_segmenter::{
    GraphemeClusterSegmenter, LineSegmenter, LineSegmenterBorrowed, WordSegmenter,
};
use smallvec::SmallVec;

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

/// What the analysis found of one character but its script and embedding
/// level: a byte, kept for each byte of the text (see [`TextAnalysis`]).
/// Blink keeps none of these: it asks ICU for a break opportunity when a
/// line gets there, and reads the rest off the text.
///
/// Five flags, and in the top three bits which of the characters a line
/// treats on their own it is, if any: a character is at most one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CharFlags(u8);

const FLAG_GRAPHEME_START: u8 = 1 << 0;
const FLAG_LINE_BREAK: u8 = 1 << 1;
const FLAG_WHITESPACE: u8 = 1 << 2;
const FLAG_DEFAULT_IGNORABLE: u8 = 1 << 3;
const FLAG_EMOJI: u8 = 1 << 4;
const KIND: u8 = 0b111 << 5;
/// U+0020.
const KIND_SPACE: u8 = 1 << 5;
/// U+00A0.
const KIND_NO_BREAK_SPACE: u8 = 2 << 5;
const KIND_TAB: u8 = 3 << 5;
const KIND_MANDATORY_BREAK: u8 = 4 << 5;
const KIND_SOFT_HYPHEN: u8 = 5 << 5;
const KIND_INLINE_OBJECT: u8 = 6 << 5;
/// What is of the place before a character, not of the character: only its
/// first byte has these, the others repeat the rest.
const FLAGS_OF_PLACE: u8 = FLAG_GRAPHEME_START | FLAG_LINE_BREAK;

/// What `ch` is of the characters a line treats on their own.
#[inline]
fn kind_of(ch: char) -> u8 {
    match ch {
        ' ' => KIND_SPACE,
        '\u{A0}' => KIND_NO_BREAK_SPACE,
        '\t' => KIND_TAB,
        '\n' | '\r' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}' => {
            KIND_MANDATORY_BREAK
        }
        '\u{AD}' => KIND_SOFT_HYPHEN,
        '\u{FFFC}' => KIND_INLINE_OBJECT,
        _ => 0,
    }
}

impl CharFlags {
    #[inline]
    pub fn is_grapheme_start(self) -> bool {
        self.0 & FLAG_GRAPHEME_START != 0
    }

    #[inline]
    pub fn is_line_break_opportunity(self) -> bool {
        self.0 & FLAG_LINE_BREAK != 0
    }

    #[inline]
    pub fn is_mandatory_break(self) -> bool {
        self.0 & KIND == KIND_MANDATORY_BREAK
    }

    #[inline]
    pub fn is_whitespace(self) -> bool {
        self.0 & FLAG_WHITESPACE != 0
    }

    #[inline]
    pub fn is_default_ignorable(self) -> bool {
        self.0 & FLAG_DEFAULT_IGNORABLE != 0
    }

    #[inline]
    pub fn is_inline_object(self) -> bool {
        self.0 & KIND == KIND_INLINE_OBJECT
    }

    #[inline]
    pub fn is_emoji(self) -> bool {
        self.0 & FLAG_EMOJI != 0
    }

    #[inline]
    pub fn is_soft_hyphen(self) -> bool {
        self.0 & KIND == KIND_SOFT_HYPHEN
    }

    #[inline]
    pub fn is_tab(self) -> bool {
        self.0 & KIND == KIND_TAB
    }

    /// U+0020.
    #[inline]
    pub fn is_space(self) -> bool {
        self.0 & KIND == KIND_SPACE
    }

    /// U+00A0.
    #[inline]
    pub fn is_no_break_space(self) -> bool {
        self.0 & KIND == KIND_NO_BREAK_SPACE
    }

    /// Whether it is one of the characters a line treats on their own
    /// wherever they are: a forced break or an inline object.
    #[inline]
    pub(crate) fn is_break_or_object(self) -> bool {
        matches!(self.0 & KIND, KIND_MANDATORY_BREAK | KIND_INLINE_OBJECT)
    }

    /// What either has: of a stretch's first and last characters, to ask
    /// [`Self::may_be_on_its_own`] of both at once.
    #[inline]
    #[must_use]
    pub(crate) fn or(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Whether it may be a tab, a forced break, a soft hyphen or an inline
    /// object: no other character is, and of two put together by
    /// [`Self::or`], neither is when this isn't.
    #[inline]
    pub(crate) fn may_be_on_its_own(self) -> bool {
        // The kinds of those are the ones from the tab's up, and a space
        // with a no-break space comes to the tab's.
        self.0 >= KIND_TAB
    }

    /// What a character's bytes after the first have of these.
    #[inline]
    #[must_use]
    pub(crate) fn of_other_bytes(self) -> Self {
        Self(self.0 & !FLAGS_OF_PLACE)
    }

    /// What both have: of every character of a stretch, when folded over
    /// them from [`CharFlags::EVERY`].
    #[inline]
    #[must_use]
    pub fn and(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    /// Every flag, to fold [`CharFlags::and`] from.
    pub const EVERY: Self = Self(u8::MAX);
}

/// A stretch of the text under one script and one embedding level: what
/// Blink's `InlineItemSegment` (script) and an `InlineItem`'s bidi level are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnalysisRun {
    /// The byte of the text it ends before; it starts where the one before
    /// it ends.
    pub end: u32,
    /// Resolved ISO 15924 script (UAX #24).
    pub script: Script,
    /// Resolved bidi embedding level (even = LTR, odd = RTL).
    pub bidi_level: u8,
}

/// One character's record, as the analysis kept one for every character:
/// the debug build still makes them, and checks what is kept in their place
/// against them.
#[cfg(debug_assertions)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CharInfo {
    byte_offset: u32,
    script: Script,
    bidi_level: u8,
    flags: CharFlags,
    is_word_boundary: bool,
}

/// Complete analysis of one paragraph of text.
///
/// Nothing in it is a record for each character: the flags are a byte for
/// each byte of the text, a character's at its first byte, so that what
/// reads a place in the text (a byte) reads its flags there, with no table
/// from bytes to characters; scripts and levels change seldom, and are kept
/// as the stretches they hold over.
///
/// A character's other bytes repeat its flags but the two of the place
/// before it (a grapheme cluster starting, a line break opportunity): what
/// every character of a stretch is, and what its last one is, are then read
/// off the stretch's bytes without knowing where its characters start.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextAnalysis {
    pub paragraph_level: u8,
    pub is_pure_ltr: bool,
    /// A character's flags at its first byte, and at its other bytes all
    /// of them but the two of the place before it.
    flags: Vec<CharFlags>,
    /// In order, to the text's end; none of an empty text.
    runs: SmallVec<[AnalysisRun; 1]>,
    /// The bytes UAX #29 words start at, in order: only when asked for
    /// ([`AnalysisOptions::word_boundaries`]), which laying text out doesn't.
    word_starts: Vec<u32>,
    #[cfg(debug_assertions)]
    chars: Vec<CharInfo>,
}

impl TextAnalysis {
    /// The analyzed text's length in bytes.
    #[inline]
    pub fn len(&self) -> usize {
        self.flags.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.flags.is_empty()
    }

    /// The flags of the character that starts at `byte` of the text; none
    /// past the text. Inside a character, what the character is, with
    /// nothing of the place before it.
    #[inline]
    pub fn flags(&self, byte: usize) -> CharFlags {
        self.flags.get(byte).copied().unwrap_or_default()
    }

    /// The flags of every byte of the text: a character's at its first
    /// byte, what its others repeat of them at those.
    #[inline]
    pub(crate) fn flags_of_bytes(&self) -> &[CharFlags] {
        &self.flags
    }

    /// Whether every character in `bytes` of the text is whitespace.
    #[inline]
    pub(crate) fn all_whitespace(&self, bytes: Range<usize>) -> bool {
        self.every(bytes, FLAG_WHITESPACE)
    }

    /// Whether every character in `bytes` of the text is default ignorable.
    #[inline]
    pub(crate) fn all_default_ignorable(&self, bytes: Range<usize>) -> bool {
        self.every(bytes, FLAG_DEFAULT_IGNORABLE)
    }

    /// Whether no character in `bytes` of the text may be a tab, a forced
    /// break, a soft hyphen or an inline object.
    #[inline]
    pub(crate) fn none_on_its_own(&self, bytes: Range<usize>) -> bool {
        self.flags
            .get(bytes)
            .is_some_and(|flags| flags.iter().all(|of| !of.may_be_on_its_own()))
    }

    /// Whether every byte of `bytes` has `flag`, which a character's bytes
    /// all have or all lack.
    #[inline]
    fn every(&self, bytes: Range<usize>, flag: u8) -> bool {
        self.flags
            .get(bytes)
            .is_some_and(|flags| flags.iter().all(|of| of.0 & flag != 0))
    }

    /// Whether a grapheme cluster ends at `byte`, with the default
    /// ignorable characters after it left out: a format control that
    /// extends one (a joiner) isn't what it ends with.
    #[inline]
    pub(crate) fn ends_grapheme(&self, byte: usize) -> bool {
        let mut next = byte;
        // An ignorable character's other bytes are flagged as it is, with
        // no grapheme cluster starting at them: gone over as it is.
        while let Some(flags) = self.flags.get(next)
            && !flags.is_grapheme_start()
            && flags.is_default_ignorable()
        {
            next = next.saturating_add(1);
        }
        self.starts_grapheme(next)
    }

    /// Whether a grapheme cluster starts at `byte`: one does at the text's
    /// end.
    #[inline]
    pub fn starts_grapheme(&self, byte: usize) -> bool {
        self.flags
            .get(byte)
            .is_none_or(|flags| flags.is_grapheme_start())
    }

    /// Where the grapheme cluster that has the character at `byte` ends: the
    /// first start of one after `byte`, or `end`, which is after `byte` and
    /// within the text.
    #[inline]
    pub fn grapheme_end(&self, byte: usize, end: usize) -> usize {
        debug_assert!(byte < end && end <= self.flags.len());
        // Most are a character of one byte: the next byte starts another.
        let mut at = byte.saturating_add(1);
        while at < end
            && self
                .flags
                .get(at)
                .is_some_and(|flags| !flags.is_grapheme_start())
        {
            at = at.saturating_add(1);
        }
        at
    }

    /// Whether a character in `bytes` is in an emoji presentation sequence.
    #[inline]
    pub fn has_emoji(&self, bytes: Range<usize>) -> bool {
        self.flags
            .get(bytes)
            .is_some_and(|flags| flags.iter().any(|flags| flags.is_emoji()))
    }

    /// The stretches of one script and one embedding level, in order.
    #[inline]
    pub fn runs(&self) -> &[AnalysisRun] {
        &self.runs
    }

    /// The stretch the character at `byte` is in; `None` past the text.
    pub fn run_at(&self, byte: usize) -> Option<&AnalysisRun> {
        let index = self.runs.partition_point(|run| run.end as usize <= byte);
        self.runs.get(index)
    }

    /// Whether a UAX #29 word starts at `byte`: of no byte unless the text
    /// was analyzed with [`AnalysisOptions::word_boundaries`].
    pub fn is_word_boundary(&self, byte: usize) -> bool {
        u32::try_from(byte).is_ok_and(|byte| self.word_starts.binary_search(&byte).is_ok())
    }

    /// Checks what is kept against a record for each character, the way the
    /// analysis was kept before.
    #[cfg(debug_assertions)]
    fn debug_check(&self, text: &str) {
        assert_eq!(self.flags.len(), text.len());
        assert_eq!(self.chars.len(), text.chars().count());
        for (info, (byte, ch)) in self.chars.iter().zip(text.char_indices()) {
            assert_eq!(info.byte_offset as usize, byte);
            assert_eq!(self.flags(byte), info.flags, "at {byte} of {text:?}");
            // Its other bytes repeat what it is.
            for other in byte.saturating_add(1)..byte.saturating_add(ch.len_utf8()) {
                assert_eq!(
                    self.flags(other),
                    info.flags.of_other_bytes(),
                    "at {other} of {text:?}"
                );
            }
            assert_eq!(self.is_word_boundary(byte), info.is_word_boundary);
            let run = self.run_at(byte);
            assert_eq!(
                run.map(|run| (run.script, run.bidi_level)),
                Some((info.script, info.bidi_level)),
                "at {byte} of {text:?}"
            );
        }
        // A grapheme cluster starts with the text.
        assert!(text.is_empty() || self.flags(0).is_grapheme_start());
        // The stretches are in order, to the text's end, and each as long
        // as it can be.
        assert!(self.runs.windows(2).all(|pair| pair[0].end < pair[1].end
            && (pair[0].script, pair[0].bidi_level) != (pair[1].script, pair[1].bidi_level)));
        assert_eq!(
            self.runs.last().map(|run| run.end as usize),
            (!text.is_empty()).then_some(text.len())
        );
    }
}

/// Reusable text analyzer carrying lookup counters for tests.
#[derive(Default)]
pub struct Analyzer {
    line_positions: Vec<usize>,
    /// The line segmenter of each [`LineBreakRule`], made when first asked
    /// for: making one looks its dictionaries and models up in ICU4X's data.
    segmenters: [Option<LineSegmenterBorrowed<'static>>; 3],
    texts_looked_up: usize,
    words_given: usize,
    plain_texts: usize,
}

impl Analyzer {
    pub fn new() -> Self {
        Self::default()
    }

    /// `(texts_looked_up_in_table, words_handed_to_icu4x)` counters for tests.
    pub fn line_breaks_looked_up(&self) -> (usize, usize) {
        (self.texts_looked_up, self.words_given)
    }

    /// How many texts were analyzed as plain ones, in one pass over their
    /// characters, for tests.
    pub fn plain_texts(&self) -> usize {
        self.plain_texts
    }

    fn line_segmenter(&mut self, rule: LineBreakRule) -> LineSegmenterBorrowed<'static> {
        let [normal, break_all, keep_all] = &mut self.segmenters;
        let kept = match rule {
            LineBreakRule::Normal => normal,
            LineBreakRule::BreakAll => break_all,
            LineBreakRule::KeepAll => keep_all,
        };
        *kept.get_or_insert_with(|| make_line_segmenter(rule))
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
        if text.is_empty() {
            let rtl = options.base_direction == BaseDirection::Rtl;
            return TextAnalysis {
                paragraph_level: u8::from(rtl),
                is_pure_ltr: !rtl,
                ..TextAnalysis::default()
            };
        }
        self.find_line_breaks(text, options, char_line_breaks);

        // Most texts are plain ones, and say so by their characters alone:
        // one pass tells and fills them in, where the passes below each go
        // over the text to find the same of it. Blink knows as much of a
        // text when it collects it (an 8-bit string, or one of Latin and
        // punctuation alone), and then neither resolves its bidi levels nor
        // segments its scripts.
        if options.base_direction != BaseDirection::Rtl
            && !options.word_boundaries
            && let Some(flags) = plain_flags_of(text, &self.line_positions)
        {
            self.plain_texts = self.plain_texts.wrapping_add(1);
            #[cfg_attr(
                not(debug_assertions),
                expect(unused_mut, reason = "the debug build's check fills it in")
            )]
            let mut analysis = TextAnalysis {
                paragraph_level: 0,
                is_pure_ltr: true,
                flags,
                runs: SmallVec::from_buf([AnalysisRun {
                    end: u32::try_from(text.len()).unwrap_or(u32::MAX),
                    script: script::LATIN,
                    bidi_level: 0,
                }]),
                ..TextAnalysis::default()
            };
            #[cfg(debug_assertions)]
            {
                let each = self.analyze_each(text, options);
                analysis.chars.clone_from(&each.chars);
                assert_eq!(
                    analysis, each,
                    "a plain text isn't as its characters say: {text:?}"
                );
            }
            return analysis;
        }
        self.analyze_each(text, options)
    }

    /// Finds `text`'s line break opportunities, the byte positions before
    /// which a line may break, into `line_positions`.
    fn find_line_breaks(
        &mut self,
        text: &str,
        options: AnalysisOptions,
        char_line_breaks: &[LineBreakRule],
    ) {
        self.line_positions.clear();
        if char_line_breaks.is_empty() {
            let segmenter = self.line_segmenter(options.line_break);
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
            let mut collect_for = |present: bool, rule: LineBreakRule| -> Vec<usize> {
                if !present {
                    return Vec::new();
                }
                self.line_segmenter(rule)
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
    }

    /// The analysis of `text`, not empty, with the line break opportunities
    /// found: each of bidi levels, scripts, emoji and grapheme clusters by a
    /// pass of its own.
    fn analyze_each(&self, text: &str, options: AnalysisOptions) -> TextAnalysis {
        let bidi = bidi::analyze_bidi(text, options.base_direction);
        let scripts = script::resolve_scripts(text);
        let emoji = emoji::scan_emoji_presentation(text);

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
        let mut flags_of = vec![CharFlags::default(); text.len()];
        let mut runs: SmallVec<[AnalysisRun; 1]> = SmallVec::new();
        let mut word_starts = Vec::new();
        let mut has_inline_object = false;
        #[cfg(debug_assertions)]
        let mut chars = Vec::with_capacity(scripts.len());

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

            let mut flags: u8 = kind_of(ch);
            if is_grapheme {
                flags |= FLAG_GRAPHEME_START;
            }
            if is_line_break {
                flags |= FLAG_LINE_BREAK;
            }
            if ch.is_whitespace() {
                flags |= FLAG_WHITESPACE;
            }
            // No ASCII character is one.
            if !ch.is_ascii() && ignorables.contains(ch) {
                flags |= FLAG_DEFAULT_IGNORABLE;
            }
            has_inline_object |= ch == '\u{FFFC}';
            if emoji[char_idx] {
                flags |= FLAG_EMOJI;
            }

            let byte_offset = u32::try_from(byte_pos).unwrap_or(u32::MAX);
            let (script, bidi_level) = (scripts[char_idx], bidi.char_levels[char_idx]);
            flags_of[byte_pos] = CharFlags(flags);
            // What its other bytes repeat: nothing, of most characters.
            let others = CharFlags(flags).of_other_bytes();
            if others != CharFlags::default()
                && let Some(rest) = flags_of
                    .get_mut(byte_pos.saturating_add(1)..byte_pos.saturating_add(ch.len_utf8()))
            {
                rest.fill(others);
            }
            if is_word {
                word_starts.push(byte_offset);
            }
            let continues = runs
                .last()
                .is_some_and(|run| run.script == script && run.bidi_level == bidi_level);
            if !continues {
                if let Some(last) = runs.last_mut() {
                    last.end = byte_offset;
                }
                runs.push(AnalysisRun {
                    end: u32::try_from(text.len()).unwrap_or(u32::MAX),
                    script,
                    bidi_level,
                });
            }
            #[cfg(debug_assertions)]
            chars.push(CharInfo {
                byte_offset,
                script,
                bidi_level,
                flags: CharFlags(flags),
                is_word_boundary: is_word,
            });
        }

        // CSS Text 3 §5.1 / CSS Text 4 atomic inline wrapping: each inline
        // object (`U+FFFC`) is its own grapheme cluster and carries soft wrap
        // opportunities both before and after it, except adjacent to a
        // mandatory break.
        if has_inline_object {
            for (at, object) in text.match_indices('\u{FFFC}') {
                flags_of[at].0 |= FLAG_GRAPHEME_START;
                let before = text[..at].chars().next_back();
                if before.is_some_and(|ch| {
                    !flags_of[at.saturating_sub(ch.len_utf8())].is_mandatory_break()
                }) {
                    flags_of[at].0 |= FLAG_LINE_BREAK;
                }
                if let Some(next) = flags_of.get_mut(at.saturating_add(object.len())) {
                    next.0 |= FLAG_GRAPHEME_START;
                    if !next.is_mandatory_break() {
                        next.0 |= FLAG_LINE_BREAK;
                    }
                }
            }
        }
        // The same of the records, by where each is among them.
        #[cfg(debug_assertions)]
        for i in 0..chars.len() {
            if !chars[i].flags.is_inline_object() {
                continue;
            }
            chars[i].flags.0 |= FLAG_GRAPHEME_START;
            if i > 0 && !chars[i.saturating_sub(1)].flags.is_mandatory_break() {
                chars[i].flags.0 |= FLAG_LINE_BREAK;
            }
            if let Some(next) = chars.get_mut(i.saturating_add(1)) {
                next.flags.0 |= FLAG_GRAPHEME_START;
                if !next.flags.is_mandatory_break() {
                    next.flags.0 |= FLAG_LINE_BREAK;
                }
            }
        }

        let analysis = TextAnalysis {
            paragraph_level: bidi.paragraph_level,
            is_pure_ltr: bidi.is_pure_ltr,
            flags: flags_of,
            runs,
            word_starts,
            #[cfg(debug_assertions)]
            chars,
        };
        #[cfg(debug_assertions)]
        analysis.debug_check(text);
        analysis
    }
}

/// The flags of each ASCII character in a plain text, but for the line break
/// opportunity before it and a line feed's after a carriage return.
const PLAIN_ASCII: [u8; 0x80] = {
    let mut flags = [FLAG_GRAPHEME_START; 0x80];
    flags[0x09] |= FLAG_WHITESPACE | KIND_TAB;
    flags[0x0A] |= FLAG_WHITESPACE | KIND_MANDATORY_BREAK;
    flags[0x0B] |= FLAG_WHITESPACE | KIND_MANDATORY_BREAK;
    flags[0x0C] |= FLAG_WHITESPACE | KIND_MANDATORY_BREAK;
    flags[0x0D] |= FLAG_WHITESPACE | KIND_MANDATORY_BREAK;
    flags[0x20] |= FLAG_WHITESPACE | KIND_SPACE;
    flags
};

/// The flags of `ch`, not ASCII, in a plain text, but for the line break
/// opportunity before it; `None` of a character a plain text has none of.
///
/// A plain text's characters are those that are all of: Latin or of the
/// script around them ([`script::resolve_scripts`]'s own such set has them),
/// a grapheme cluster each ([`alone_in_grapheme`]), in no emoji-presentation
/// sequence (before the first character that makes one), and of no bidi class
/// that makes a text other than left to right throughout (which leaves out
/// the embeddings and overrides, U+202A to U+202E). Whole blocks: up to Latin
/// Extended-B, and General Punctuation from the dashes to U+204E.
fn plain_flags(ch: char) -> Option<u8> {
    Some(match ch {
        '\u{85}' | '\u{2028}' | '\u{2029}' => {
            FLAG_GRAPHEME_START | FLAG_WHITESPACE | KIND_MANDATORY_BREAK
        }
        '\u{A0}' => FLAG_GRAPHEME_START | FLAG_WHITESPACE | KIND_NO_BREAK_SPACE,
        '\u{202F}' => FLAG_GRAPHEME_START | FLAG_WHITESPACE,
        '\u{AD}' => FLAG_GRAPHEME_START | FLAG_DEFAULT_IGNORABLE | KIND_SOFT_HYPHEN,
        '\u{80}'..='\u{24F}' | '\u{2010}'..='\u{2027}' | '\u{2030}'..='\u{204E}' => {
            FLAG_GRAPHEME_START
        }
        _ => return None,
    })
}

/// The flags of `text`'s characters, a byte for each of its bytes, if it is
/// a plain one (see [`plain_flags`]), with its line break opportunities at
/// `line_breaks`: what the passes over a text find of such a one, in one.
fn plain_flags_of(text: &str, line_breaks: &[usize]) -> Option<Vec<CharFlags>> {
    let bytes = text.as_bytes();
    let mut flags_of = Vec::with_capacity(bytes.len());
    let mut line_breaks = line_breaks.iter().copied();
    let mut next_break = line_breaks.next();
    let mut after_carriage_return = false;
    let mut at: usize = 0;
    while let Some(&byte) = bytes.get(at) {
        let (mut flags, length) = if byte.is_ascii() {
            (PLAIN_ASCII[usize::from(byte)], 1)
        } else {
            let ch = text.get(at..)?.chars().next()?;
            (plain_flags(ch)?, ch.len_utf8())
        };
        // Only a line feed stays with the carriage return before it.
        if byte == b'\n' && after_carriage_return {
            flags &= !FLAG_GRAPHEME_START;
        }
        after_carriage_return = byte == b'\r';
        // The opportunities are in order, each before a character.
        if next_break == Some(at) {
            flags |= FLAG_LINE_BREAK;
            next_break = line_breaks.next();
        }
        flags_of.push(CharFlags(flags));
        at = at.saturating_add(length);
        // A character's other bytes repeat what it is.
        if length > 1 {
            flags_of.resize(at, CharFlags(flags).of_other_bytes());
        }
    }
    debug_assert!(next_break.is_none(), "an opportunity inside a character");
    Some(flags_of)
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

    /// The bytes of the text a line may break before.
    fn breaks(analysis: &TextAnalysis) -> Vec<usize> {
        (0..analysis.len())
            .filter(|&at| analysis.flags(at).is_line_break_opportunity())
            .collect()
    }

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
        assert!(
            all.char_indices()
                .all(|(at, _)| analysis.flags(at).is_grapheme_start())
        );
    }

    #[test]
    fn a_line_feed_stays_with_its_carriage_return() {
        let starts = |text: &str| -> Vec<bool> {
            let analysis = Analyzer::new().analyze(text, AnalysisOptions::default());
            text.char_indices()
                .map(|(at, _)| analysis.flags(at).is_grapheme_start())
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

    fn plain(ch: char) -> bool {
        ch.is_ascii() || plain_flags(ch).is_some()
    }

    /// What `analyzer` gives of `text`, checked against the passes that each
    /// go over it, and whether it took the text for a plain one.
    fn analyzed(analyzer: &mut Analyzer, text: &str, base: BaseDirection) -> (TextAnalysis, bool) {
        let options = AnalysisOptions {
            base_direction: base,
            ..AnalysisOptions::default()
        };
        let before = analyzer.plain_texts();
        let analysis = analyzer.analyze(text, options);
        assert_eq!(analysis, analyzer.analyze_each(text, options), "{text:?}");
        (analysis, analyzer.plain_texts() != before)
    }

    #[test]
    fn a_plain_text_s_characters_are_what_each_pass_finds_of_them() {
        let mut analyzer = Analyzer::new();
        let mut all = String::new();
        let mut count: usize = 0;
        for ch in ('\0'..='\u{2100}').filter(|&ch| plain(ch)) {
            count += 1;
            all.push(ch);
            // Alone, where a character of the script around it has none to
            // take, and among letters.
            for text in [String::from(ch), format!("a{ch}a")] {
                for base in [BaseDirection::Ltr, BaseDirection::Auto] {
                    let (analysis, was_plain) = analyzed(&mut analyzer, &text, base);
                    assert!(was_plain, "{text:?}");
                    assert!(analysis.is_pure_ltr && analysis.paragraph_level == 0);
                }
            }
        }
        // The blocks: U+0000 to U+024F, U+2010 to U+2029, U+202F to U+204E.
        assert_eq!(count, 0x250 + 0x1A + 0x20);
        let (analysis, was_plain) = analyzed(&mut analyzer, &all, BaseDirection::Ltr);
        assert!(was_plain);
        assert_eq!(analysis.len(), all.len());
        // And in the other order, for what a character is after another.
        let reversed: String = all.chars().rev().collect();
        assert!(analyzed(&mut analyzer, &reversed, BaseDirection::Ltr).1);
    }

    #[test]
    fn a_text_with_another_character_is_not_a_plain_one() {
        let mut analyzer = Analyzer::new();
        // Those just outside the blocks, and one of each thing a plain text
        // has none of: a letter of another script, a combining mark, a bidi
        // control, an emoji, an inline object.
        for ch in [
            '\u{250}',
            '\u{2B0}',
            '\u{300}',
            '\u{5D0}',
            '\u{200B}',
            '\u{200D}',
            '\u{200F}',
            '\u{202A}',
            '\u{202B}',
            '\u{202C}',
            '\u{202D}',
            '\u{202E}',
            '\u{204F}',
            '\u{205F}',
            '\u{2192}',
            '\u{231A}',
            '\u{4E2D}',
            '\u{FFFC}',
            '\u{1F600}',
        ] {
            assert!(!plain(ch), "U+{:04X}", u32::from(ch));
            for text in [String::from(ch), format!("ab {ch}"), format!("{ch} ab")] {
                let (_, was_plain) = analyzed(&mut analyzer, &text, BaseDirection::Ltr);
                assert!(!was_plain, "{text:?}");
            }
        }
        assert_eq!(analyzer.plain_texts(), 0);
    }

    #[test]
    fn a_plain_text_is_one_under_a_direction_from_left_and_no_word_boundaries() {
        let mut analyzer = Analyzer::new();
        let (rtl, was_plain) = analyzed(&mut analyzer, "ab cd", BaseDirection::Rtl);
        assert!(!was_plain);
        assert_eq!((rtl.paragraph_level, rtl.is_pure_ltr), (1, false));

        let words = analyzer.analyze(
            "ab cd",
            AnalysisOptions {
                word_boundaries: true,
                ..AnalysisOptions::default()
            },
        );
        assert_eq!(analyzer.plain_texts(), 0);
        let boundaries: Vec<bool> = (0..5).map(|at| words.is_word_boundary(at)).collect();
        assert_eq!(boundaries, [true, false, true, true, false]);
        assert!(!words.is_word_boundary(5));

        assert!(analyzed(&mut analyzer, "ab cd", BaseDirection::Auto).1);
        assert!(analyzed(&mut analyzer, "ab cd", BaseDirection::Ltr).1);
        assert_eq!(analyzer.plain_texts(), 2);
    }

    #[test]
    fn a_plain_text_s_characters_have_their_bytes_breaks_and_flags() {
        let mut analyzer = Analyzer::new();
        // Two and three bytes a character before the ones looked at.
        let text = "\u{E9}\u{2014} b\u{AD}c\u{A0}d\r\ne\n\rf\u{2028}g\u{85}h\u{202F}\ti";
        let (analysis, was_plain) = analyzed(&mut analyzer, text, BaseDirection::Ltr);
        assert!(was_plain);
        // A byte of flags for each byte of the text, a character's at its
        // first; its other bytes say what it is too, and nothing of the
        // place before it.
        assert_eq!(analysis.len(), text.len());
        let is = |flags: CharFlags| {
            [
                flags.is_whitespace(),
                flags.is_default_ignorable(),
                flags.is_emoji(),
                flags.is_space(),
                flags.is_no_break_space(),
                flags.is_tab(),
                flags.is_mandatory_break(),
                flags.is_soft_hyphen(),
                flags.is_inline_object(),
            ]
        };
        let mut repeated = String::new();
        for (at, ch) in text.char_indices() {
            for other in at + 1..at + ch.len_utf8() {
                let flags = analysis.flags(other);
                assert!(!flags.is_grapheme_start() && !flags.is_line_break_opportunity());
                assert_eq!(is(flags), is(analysis.flags(at)), "at {other}");
                if flags != CharFlags::default() && !repeated.ends_with(ch) {
                    repeated.push(ch);
                }
            }
        }
        assert_eq!(repeated, "\u{AD}\u{A0}\u{2028}\u{85}\u{202F}");
        assert_eq!(analysis.flags(text.len()), CharFlags::default());
        // One stretch of one script and level, to the text's end.
        assert_eq!(
            analysis.runs(),
            [AnalysisRun {
                end: u32::try_from(text.len()).unwrap(),
                script: script::LATIN,
                bidi_level: 0,
            }]
        );
        assert_eq!(analysis.run_at(text.len() - 1), analysis.runs().first());
        assert_eq!(analysis.run_at(text.len()), None);
        let flags = || text.char_indices().map(|(at, _)| analysis.flags(at));
        assert!(flags().all(|c| !c.is_emoji() && !c.is_inline_object()));
        assert!(!analysis.has_emoji(0..text.len()));
        assert!((0..text.len()).all(|at| !analysis.is_word_boundary(at)));
        let of = |flag: fn(CharFlags) -> bool| -> String {
            text.chars()
                .zip(flags())
                .filter(|&(_, flags)| flag(flags))
                .map(|(ch, _)| ch)
                .collect()
        };
        assert_eq!(
            of(CharFlags::is_whitespace),
            " \u{A0}\r\n\n\r\u{2028}\u{85}\u{202F}\t"
        );
        assert_eq!(of(CharFlags::is_mandatory_break), "\r\n\n\r\u{2028}\u{85}");
        assert_eq!(of(CharFlags::is_soft_hyphen), "\u{AD}");
        assert_eq!(of(CharFlags::is_default_ignorable), "\u{AD}");
        assert_eq!(of(CharFlags::is_space), " ");
        assert_eq!(of(CharFlags::is_no_break_space), "\u{A0}");
        assert_eq!(of(CharFlags::is_tab), "\t");
        assert_eq!(of(CharFlags::is_break_or_object), "\r\n\n\r\u{2028}\u{85}");
        // Every character starts a cluster but the line feed after the
        // first carriage return: the one after the second is before it.
        let starts: Vec<usize> = text
            .char_indices()
            .enumerate()
            .filter(|&(_, (at, _))| !analysis.flags(at).is_grapheme_start())
            .map(|(index, _)| index)
            .collect();
        assert_eq!(starts, [9]);
        // Before the dash, after the space, the soft hyphen, each mandatory
        // break and the tab.
        assert_eq!(breaks(&analysis), [2, 6, 9, 15, 17, 18, 22, 25, 30]);
        // A grapheme cluster ends where the next starts: the line feed's
        // carriage return (byte 13) has it; and no further than asked.
        assert_eq!(analysis.grapheme_end(0, text.len()), 2);
        assert_eq!(analysis.grapheme_end(2, text.len()), 5);
        assert_eq!(analysis.grapheme_end(13, text.len()), 15);
        assert_eq!(analysis.grapheme_end(13, 14), 14);
        assert_eq!(
            analysis.grapheme_end(text.len() - 1, text.len()),
            text.len()
        );
        assert!(analysis.starts_grapheme(13) && !analysis.starts_grapheme(14));
        assert!(!analysis.starts_grapheme(1) && analysis.starts_grapheme(text.len()));
    }

    #[test]
    fn a_plain_text_takes_its_breaks_under_each_rule() {
        let mut analyzer = Analyzer::new();
        let break_all = AnalysisOptions {
            line_break: LineBreakRule::BreakAll,
            ..AnalysisOptions::default()
        };
        let analysis = analyzer.analyze("\u{E9}bc d", break_all);
        assert_eq!(breaks(&analysis), [2, 3, 5]);
        assert_eq!(analysis, analyzer.analyze_each("\u{E9}bc d", break_all));

        // A rule a character: the first word's may break anywhere.
        let rules = [
            LineBreakRule::BreakAll,
            LineBreakRule::BreakAll,
            LineBreakRule::BreakAll,
            LineBreakRule::Normal,
            LineBreakRule::Normal,
            LineBreakRule::Normal,
        ];
        let options = AnalysisOptions::default();
        let analysis = analyzer.analyze_with_char_rules("\u{E9}bc de", options, &rules);
        assert_eq!(breaks(&analysis), [2, 3, 5]);
        assert_eq!(analysis, analyzer.analyze_each("\u{E9}bc de", options));
        assert_eq!(analyzer.plain_texts(), 2);
    }

    #[test]
    fn an_empty_text_has_its_direction_s_level() {
        let mut analyzer = Analyzer::new();
        for (base, level) in [
            (BaseDirection::Ltr, 0),
            (BaseDirection::Auto, 0),
            (BaseDirection::Rtl, 1),
        ] {
            let analysis = analyzer.analyze(
                "",
                AnalysisOptions {
                    base_direction: base,
                    ..AnalysisOptions::default()
                },
            );
            assert_eq!(analysis.paragraph_level, level);
            assert_eq!(analysis.is_pure_ltr, level == 0);
            assert!(analysis.is_empty() && analysis.runs().is_empty());
            assert_eq!(analysis.run_at(0), None);
        }
        assert_eq!(analyzer.line_breaks_looked_up(), (0, 0));
        assert_eq!(analyzer.plain_texts(), 0);
    }

    #[test]
    fn characters_ignored_by_default_are_flagged_outside_ascii_alone() {
        let text = "a\u{AD}\u{200B}b";
        let analysis = Analyzer::new().analyze(text, AnalysisOptions::default());
        let flagged: Vec<bool> = text
            .char_indices()
            .map(|(at, _)| analysis.flags(at).is_default_ignorable())
            .collect();
        assert_eq!(flagged, [false, true, true, false]);
    }

    #[test]
    fn what_every_character_of_a_stretch_is_is_read_off_its_bytes() {
        // Not a plain text: a character of three bytes that is whitespace
        // (U+3000), one that is ignorable (U+200D), an inline object.
        let text = "a \u{3000}\u{A0}b\u{AD}\u{200D}c\u{FFFC}";
        let analysis = Analyzer::new().analyze(text, AnalysisOptions::default());
        let at = |ch: char| text.find(ch).unwrap();
        // The two spaces and the no-break space, and no further.
        let spaces = at(' ')..at('b');
        assert!(analysis.all_whitespace(spaces.clone()));
        assert!(analysis.all_whitespace(spaces.start + 1..spaces.end - 2));
        assert!(!analysis.all_whitespace(spaces.start - 1..spaces.end));
        assert!(!analysis.all_whitespace(spaces.start..spaces.end + 1));
        assert!(!analysis.all_default_ignorable(spaces));
        // The soft hyphen and the joiner.
        let ignorables = at('\u{AD}')..at('c');
        assert!(analysis.all_default_ignorable(ignorables.clone()));
        assert!(!analysis.all_default_ignorable(ignorables.start - 1..ignorables.end));
        assert!(!analysis.all_default_ignorable(ignorables.start..ignorables.end + 1));
        assert!(!analysis.all_whitespace(ignorables.clone()));
        // Past the text, nothing is.
        assert!(!analysis.all_whitespace(text.len()..text.len() + 1));
        // A character's last byte says what it is.
        assert!(analysis.flags(ignorables.start + 1).is_soft_hyphen());
        assert!(analysis.flags(text.len() - 1).is_inline_object());
        assert!(analysis.flags(at('\u{A0}') + 1).is_no_break_space());
        assert!(!analysis.flags(at('\u{3000}') + 2).is_space());
    }

    #[test]
    fn a_grapheme_cluster_ends_before_one_starts_past_what_is_ignorable() {
        // `e` and its accent are one; the joiner after `b` extends it, and
        // the letter after the joiner starts another.
        let text = "e\u{301}ab\u{200D}c";
        let analysis = Analyzer::new().analyze(text, AnalysisOptions::default());
        let ends: Vec<usize> = (0..=text.len())
            .filter(|&byte| text.is_char_boundary(byte) && analysis.ends_grapheme(byte))
            .collect();
        // Not between `e` and its accent; before the joiner as after it.
        assert_eq!(ends, [0, 3, 4, 5, 8, 9]);
        assert!(!analysis.starts_grapheme(5));
        // Not ignorable, and no cluster starts with it.
        assert!(!analysis.ends_grapheme(1));
        // The text's end is one, and what is past it.
        assert!(analysis.ends_grapheme(text.len() + 1));

        // An ignorable character that starts a cluster is what one ends
        // before, whatever extends it: a Hangul filler and the vowel
        // after it are one.
        let text = "a\u{115F}\u{1161}";
        let analysis = Analyzer::new().analyze(text, AnalysisOptions::default());
        assert!(analysis.starts_grapheme(1) && !analysis.starts_grapheme(4));
        assert!(
            analysis.flags(1).is_default_ignorable() && !analysis.flags(4).is_default_ignorable()
        );
        assert!(analysis.ends_grapheme(1));
        assert!(!analysis.ends_grapheme(4));
    }
}
