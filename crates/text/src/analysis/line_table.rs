//! UAX #14 line break opportunities looked up in a pair table for characters
//! up to U+017F and from U+2000 to U+203F (Latin-1, Latin Extended-A, and the
//! commonest punctuation), giving what ICU4X's line segmenter gives under the
//! default options; words the table can't decide are handed to ICU4X.
//!
//! Corresponds to Blink's `LazyLineBreakIterator`.

use icu_segmenter::LineSegmenterBorrowed;

/// No opportunity.
const N: u8 = 0;
/// An opportunity.
const B: u8 = 1;
/// The table can't decide: depends on more than the two characters, or on a
/// character outside the table.
const S: u8 = 2;

// GENERATED START
// Printed by `tables_are_up_to_date` when they aren't.

/// How many classes there are, with 0 for those the table doesn't decide.
const CLASS_COUNT: usize = 24;

/// [`ENTRIES`]'s previous class at the text's start.
const SOT: u8 = 24;

/// The class of each character up to U+017F.
#[rustfmt::skip]
const CLASSES: [u8; 0x180] = [
     0,  0,  0,  0,  0,  0,  0,  0,  0,  1,  0,  0,  0,  0,  0,  0,
     0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,
     0,  2,  3,  4,  5,  6,  4,  3,  7,  8,  4,  5,  9, 10,  9, 11,
    12, 12, 12, 12, 12, 12, 12, 12, 12, 12,  9,  9,  4,  4,  4,  2,
     4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,
     4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  7,  5,  8,  4,  4,
     4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,
     4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  7,  1, 13,  4,  0,
     0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,
     0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,  0,
    14,  7,  6,  5,  5,  5,  4, 15, 15,  4, 15, 16,  4, 17,  4,  4,
     6,  5, 15, 15, 18,  4, 15, 19, 15, 15, 15, 20, 15, 15, 15,  7,
     4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,
     4,  4,  4,  4,  4,  4,  4, 15,  4,  4,  4,  4,  4,  4,  4,  4,
     4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,
     4,  4,  4,  4,  4,  4,  4, 15,  4,  4,  4,  4,  4,  4,  4,  4,
     4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,
     4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,
     4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,
     4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,
     4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,
     4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,
     4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,
     4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,  4,
];

/// The class of each character from U+2000 to U+203F.
#[rustfmt::skip]
const PUNCTUATION_CLASSES: [u8; 0x40] = [
     1,  1,  1,  1,  1,  1,  1, 14,  1,  1,  1,  0,  0,  0,  0,  0,
    17, 14,  1,  1, 21, 15, 15,  4, 16, 20,  7, 16, 16, 20,  7, 16,
    15, 15,  4,  4, 22, 22, 22,  1,  0,  0,  0,  0,  0,  0,  0, 14,
     6,  6,  6,  6,  6,  6,  6,  6,  4, 16, 20, 15, 23, 23,  4,  4,
];

/// Whether there is an opportunity before a character, by the class of the
/// last character before it that isn't a space (or [`SOT`]), whether there
/// are spaces between them, and its class.
#[rustfmt::skip]
const ENTRIES: [[[u8; CLASS_COUNT]; 2]; CLASS_COUNT + 1] = [
    // 0
    [
        [S, S, S, S, S, S, S, S, S, S, S, S, S, S, S, S, S, S, S, S, S, S, S, S],
        [S, S, S, S, S, S, S, S, S, S, S, S, S, S, S, S, S, S, S, S, S, S, S, S],
    ],
    // 1: BA
    [
        [S, N, N, N, B, B, B, B, N, N, N, N, B, N, B, B, N, N, B, B, N, B, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, B],
    ],
    // 2: EX
    [
        [S, N, N, N, B, B, B, B, N, N, N, N, B, N, N, B, N, N, B, B, N, B, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, B],
    ],
    // 3: QU
    [
        [S, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, B],
    ],
    // 4: AL
    [
        [S, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, B, N, N, B, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, B],
    ],
    // 5: PR
    [
        [S, N, N, N, N, B, B, N, N, N, N, N, N, N, N, N, N, N, B, N, N, B, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, B],
    ],
    // 6: PO
    [
        [S, N, N, N, N, B, B, N, N, N, N, N, N, N, N, N, N, N, B, N, N, B, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, B],
    ],
    // 7: OP
    [
        [S, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N],
        [S, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N],
    ],
    // 8: CP
    [
        [S, N, N, N, N, N, N, B, N, N, N, N, N, N, N, N, N, N, B, N, N, B, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, N],
    ],
    // 9: IS
    [
        [S, N, N, N, N, B, B, B, N, N, N, N, N, N, N, N, N, N, B, N, N, B, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, B],
    ],
    // 10: HY
    [
        [S, N, N, N, B, B, B, B, N, N, N, N, N, N, B, B, N, N, B, B, N, B, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, B],
    ],
    // 11: SY
    [
        [S, N, N, N, B, B, B, B, N, N, N, N, N, N, N, B, N, N, B, B, N, B, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, B],
    ],
    // 12: NU
    [
        [S, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, B, N, N, B, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, B],
    ],
    // 13: CL
    [
        [S, N, N, N, B, N, N, B, N, N, N, N, B, N, N, B, N, N, B, B, N, B, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, N],
    ],
    // 14: GL
    [
        [S, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, B],
    ],
    // 15: AI
    [
        [S, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, B, N, N, B, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, B],
    ],
    // 16: QU Pi
    [
        [S, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N],
        [S, S, N, S, S, S, S, S, N, N, S, N, S, N, S, S, S, S, S, S, S, S, S, S],
    ],
    // 17: HH
    [
        [S, N, N, N, B, B, B, B, N, N, N, N, B, N, B, B, N, N, B, B, N, B, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, B],
    ],
    // 18: BB
    [
        [S, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, B],
    ],
    // 19: IS, as '·'
    [
        [S, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, B, N, N, B, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, B],
    ],
    // 20: QU Pf
    [
        [S, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, B],
    ],
    // 21: B2
    [
        [S, N, N, N, B, B, B, B, N, N, N, N, B, N, N, B, N, N, B, B, N, N, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, N, B, B],
    ],
    // 22: IN
    [
        [S, N, N, N, B, B, B, B, N, N, N, N, B, N, N, B, N, N, B, B, N, B, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, B],
    ],
    // 23: NS
    [
        [S, N, N, N, B, B, B, B, N, N, N, N, B, N, N, B, N, N, B, B, N, B, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, B],
    ],
    // the text's start
    [
        [N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N],
        [S, B, N, B, B, B, B, B, N, N, B, N, B, N, B, B, B, B, B, B, S, B, B, B],
    ],
];
// GENERATED END

#[inline(always)]
fn class_of(c: char) -> u8 {
    let code = u32::from(c);
    let (classes, first): (&[u8], u32) = match code {
        0..0x180 => (&CLASSES, 0),
        0x2000..0x2040 => (&PUNCTUATION_CLASSES, 0x2000),
        _ => return 0,
    };
    usize::try_from(code.wrapping_sub(first)).map_or(0, |index| classes[index])
}

/// Appends the line break opportunities in `text` that ICU4X's line
/// segmenter (`segmenter`, with default options) gives, excluding start and
/// end; returns how many words (text between spaces) were handed to ICU4X.
pub(crate) fn line_breaks(
    text: &str,
    segmenter: LineSegmenterBorrowed<'_>,
    out: &mut Vec<usize>,
) -> usize {
    let bytes = text.as_bytes();
    let mut given: usize = 0;
    let mut prev = SOT;
    let mut spaces = false;
    let mut prev_word_start = None;
    let mut at: usize = 0;
    loop {
        while bytes.get(at) == Some(&b' ') {
            at = at.wrapping_add(1);
            spaces = true;
        }
        if at == bytes.len() {
            return given;
        }
        let start = at;
        let mark = out.len();
        let mut decided = true;
        while let Some(&byte) = bytes.get(at) {
            if byte == b' ' {
                break;
            }
            let (class, length) = match byte {
                0..0x80 => (CLASSES[usize::from(byte)], 1_usize),
                0xC2..=0xC5 => match bytes.get(at.wrapping_add(1)) {
                    Some(&next) => {
                        let index = (usize::from(byte & 0x7) << 6) | usize::from(next & 0x3F);
                        (CLASSES[index], 2_usize)
                    }
                    None => (0, 1),
                },
                0xE2 => match at
                    .checked_add(3)
                    .and_then(|end| bytes.get(at.wrapping_add(1)..end))
                {
                    Some(&[0x80, last]) => (PUNCTUATION_CLASSES[usize::from(last & 0x3F)], 3_usize),
                    _ => (0, 1),
                },
                _ => (0, 1),
            };
            decided = class != 0
                && match ENTRIES[usize::from(prev)][usize::from(spaces)][usize::from(class)] {
                    N => true,
                    B => {
                        out.push(at);
                        true
                    }
                    _ => false,
                };
            if !decided {
                let tail = bytes[at..]
                    .iter()
                    .position(|&byte| byte == b' ')
                    .unwrap_or(bytes.len().wrapping_sub(at));
                at = at.wrapping_add(tail);
                prev = text[start..at].chars().next_back().map_or(0, class_of);
                break;
            }
            prev = class;
            spaces = false;
            at = at.wrapping_add(length);
        }
        let end = at;
        let next_start = bytes[end..]
            .iter()
            .position(|&byte| byte != b' ')
            .map_or(bytes.len(), |n| end.wrapping_add(n));
        if !decided {
            out.truncate(mark);
            given = given.wrapping_add(1);
            let window_start = prev_word_start.unwrap_or(0);
            let window_end = bytes[next_start..]
                .iter()
                .position(|&byte| byte == b' ')
                .map_or(bytes.len(), |word| next_start.wrapping_add(word));
            out.extend(
                segmenter
                    .segment_str(&text[window_start..window_end])
                    .map(|position| window_start.wrapping_add(position))
                    .filter(|&position| {
                        position >= start && position < next_start && position != 0
                    }),
            );
        }
        prev_word_start = Some(start);
        at = end;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fmt::Write as _;

    use icu_properties::props::{GeneralCategory, LineBreak};
    use icu_properties::{CodePointMapData, PropertyNamesShort};
    use icu_segmenter::LineSegmenter;
    use icu_segmenter::options::LineBreakOptions;

    use super::{B, CLASS_COUNT, CLASSES, ENTRIES, N, PUNCTUATION_CLASSES, S, SOT, line_breaks};

    fn default_segmenter() -> icu_segmenter::LineSegmenterBorrowed<'static> {
        LineSegmenter::new_auto(LineBreakOptions::default())
    }

    fn icu(text: &str) -> Vec<usize> {
        default_segmenter()
            .segment_str(text)
            .filter(|&position| position != 0 && position != text.len())
            .collect()
    }

    fn looked_up(text: &str) -> Vec<usize> {
        let mut out = Vec::new();
        line_breaks(text, default_segmenter(), &mut out);
        out
    }

    fn key(c: char) -> Option<(LineBreak, Option<GeneralCategory>)> {
        let class = CodePointMapData::<LineBreak>::new().get(c);
        let slow = [
            LineBreak::SP,
            LineBreak::CM,
            LineBreak::ZWJ,
            LineBreak::BK,
            LineBreak::CR,
            LineBreak::LF,
            LineBreak::NL,
            LineBreak::ZW,
            LineBreak::SA,
            LineBreak::SG,
            LineBreak::XX,
            LineBreak::CB,
        ];
        if slow.contains(&class) {
            return None;
        }
        let category = CodePointMapData::<GeneralCategory>::new().get(c);
        let quote = matches!(
            category,
            GeneralCategory::InitialPunctuation | GeneralCategory::FinalPunctuation
        );
        Some((class, (class == LineBreak::QU && quote).then_some(category)))
    }

    struct Tables {
        representatives: Vec<char>,
        classes: Vec<u8>,
        punctuation: Vec<u8>,
        entries: Vec<[Vec<u8>; 2]>,
    }

    fn contexts(representatives: &[char]) -> Vec<String> {
        let mut contexts = vec![String::new(), String::from(" ")];
        contexts.extend(representatives.iter().skip(1).map(|&c| String::from(c)));
        contexts.extend(
            [
                '\n', '\r', '\u{b}', '\u{85}', '\u{1}', '\u{301}', '\u{200d}', '\u{200b}',
                '\u{2028}', '\u{2060}', '\u{20ac}', '\u{3001}', '中',
            ]
            .map(String::from),
        );
        contexts
    }

    fn characters() -> impl Iterator<Item = char> {
        ('\0'..'\u{180}').chain('\u{2000}'..'\u{2040}')
    }

    /// Whether ICU4X breaks before and after `c` between each two contexts,
    /// with and without spaces.
    fn behavior(c: char, contexts: &[String]) -> Vec<[bool; 2]> {
        let mut behavior = Vec::new();
        for before in contexts {
            for after in contexts {
                for (left, right) in [("", ""), (" ", ""), ("", " "), (" ", " ")] {
                    let start = before.len() + left.len();
                    let end = start + c.len_utf8() + right.len();
                    let breaks = icu(&format!("{before}{left}{c}{right}{after}"));
                    behavior.push([breaks.contains(&start), breaks.contains(&end)]);
                }
            }
        }
        behavior
    }

    /// The tables, with a class for each line break class. The segmenter's data
    /// is of an older Unicode than `icu_properties`' (15.1 and 18 in ICU4X
    /// 2.4), so a character may break otherwise than others of its class do
    /// (U+00B7): it gets a class of its own.
    fn generate() -> Tables {
        let mut samples = vec!['\0'];
        for c in characters().filter(|&c| key(c).is_some()) {
            if !samples.iter().any(|&sample| key(sample) == key(c)) {
                samples.push(c);
            }
        }
        let samples = contexts(&samples);

        let mut keys = Vec::new();
        let mut representatives = vec!['\0'];
        let mut classes = Vec::new();
        let mut punctuation = Vec::new();
        for c in characters() {
            let class = match key(c) {
                None => 0,
                Some(key) => {
                    let key = (key, behavior(c, &samples));
                    match keys.iter().position(|known| *known == key) {
                        Some(index) => index + 1,
                        None => {
                            keys.push(key);
                            representatives.push(c);
                            keys.len()
                        }
                    }
                }
            };
            let class = u8::try_from(class).unwrap();
            if c < '\u{180}' {
                classes.push(class);
            } else {
                punctuation.push(class);
            }
        }
        let count = representatives.len();
        let contexts = contexts(&representatives);
        let mut entries = Vec::new();
        for prev in 0..=count {
            let mut row = [vec![S; count], vec![S; count]];
            for (spaces, row) in row.iter_mut().enumerate() {
                for (class, entry) in row.iter_mut().enumerate() {
                    let gap = if spaces == 1 { " " } else { "" };
                    if prev == count && spaces == 0 {
                        *entry = N;
                        continue;
                    }
                    if prev == 0 || class == 0 {
                        continue;
                    }
                    let mut seen = BTreeMap::new();
                    let before: &[String] = if prev == count {
                        &[String::new()]
                    } else {
                        &contexts
                    };
                    for before in before {
                        for after in &contexts {
                            let mut text = before.clone();
                            if prev != count {
                                text.push(representatives[prev]);
                            }
                            text.push_str(gap);
                            let position = text.len();
                            text.push(representatives[class]);
                            text.push_str(after);
                            *seen.entry(icu(&text).contains(&position)).or_insert(0) += 1;
                        }
                    }
                    *entry = match (seen.get(&false), seen.get(&true)) {
                        (Some(_), None) => N,
                        (None, Some(_)) => B,
                        _ => S,
                    };
                }
            }
            entries.push(row);
        }
        Tables {
            representatives,
            classes,
            punctuation,
            entries,
        }
    }

    /// The source between `GENERATED START` and `GENERATED END`.
    fn print(tables: &Tables) -> String {
        let count = tables.representatives.len();
        let classes = |classes: &[u8]| {
            let mut out = String::new();
            for row in classes.chunks(16) {
                let row: Vec<String> = row.iter().map(|class| format!("{class:2}")).collect();
                writeln!(out, "    {},", row.join(", ")).unwrap();
            }
            out
        };
        let mut out = format!(
            "// Printed by `tables_are_up_to_date` when they aren't.\n\n\
             /// How many classes there are, with 0 for those the table doesn't decide.\n\
             const CLASS_COUNT: usize = {count};\n\n\
             /// [`ENTRIES`]'s previous class at the text's start.\n\
             const SOT: u8 = {count};\n\n\
             /// The class of each character up to U+017F.\n\
             #[rustfmt::skip]\n\
             const CLASSES: [u8; 0x180] = [\n{}];\n\n\
             /// The class of each character from U+2000 to U+203F.\n\
             #[rustfmt::skip]\n\
             const PUNCTUATION_CLASSES: [u8; 0x40] = [\n{}];\n\n\
             /// Whether there is an opportunity before a character, by the class of the\n\
             /// last character before it that isn't a space (or [`SOT`]), whether there\n\
             /// are spaces between them, and its class.\n\
             #[rustfmt::skip]\n\
             const ENTRIES: [[[u8; CLASS_COUNT]; 2]; CLASS_COUNT + 1] = [\n",
            classes(&tables.classes),
            classes(&tables.punctuation)
        );
        for (prev, rows) in tables.entries.iter().enumerate() {
            let name = match tables.representatives.get(prev) {
                None => String::from("the text's start"),
                Some('\0') => String::from("0"),
                Some(&c) => {
                    let (class, category) = key(c).unwrap();
                    let name = PropertyNamesShort::<LineBreak>::new().get(class).unwrap();
                    let earlier = &tables.representatives[1..prev];
                    match category {
                        None if earlier.iter().any(|&c| key(c).unwrap().0 == class) => {
                            format!("{prev}: {name}, as {c:?}")
                        }
                        None => format!("{prev}: {name}"),
                        Some(GeneralCategory::InitialPunctuation) => format!("{prev}: {name} Pi"),
                        Some(_) => format!("{prev}: {name} Pf"),
                    }
                }
            };
            writeln!(out, "    // {name}\n    [").unwrap();
            for row in rows {
                let row: Vec<&str> = row
                    .iter()
                    .map(|&entry| match entry {
                        N => "N",
                        B => "B",
                        _ => "S",
                    })
                    .collect();
                writeln!(out, "        [{}],", row.join(", ")).unwrap();
            }
            out.push_str("    ],\n");
        }
        out.push_str("];\n");
        out
    }

    #[test]
    fn tables_are_up_to_date() {
        let tables = generate();
        let entries: Vec<[Vec<u8>; 2]> = ENTRIES
            .iter()
            .map(|row| [row[0].to_vec(), row[1].to_vec()])
            .collect();
        let current = tables.representatives.len() == CLASS_COUNT
            && usize::from(SOT) == CLASS_COUNT
            && tables.classes == CLASSES
            && tables.punctuation == PUNCTUATION_CLASSES
            && tables.entries == entries;
        assert!(
            current,
            "the line break tables are out of date with ICU4X: put this between GENERATED START \
             and GENERATED END\n{}",
            print(&tables)
        );
    }

    #[test]
    fn short_texts_break_as_icu4x_breaks_them() {
        let tables = generate();
        let mut alphabet = tables.representatives[1..].to_vec();
        alphabet.extend([' ', '\n', '\u{2060}']);
        let mut texts = vec![String::new()];
        for _ in 0..4 {
            texts = texts
                .iter()
                .flat_map(|text| {
                    alphabet.iter().map(move |&c| {
                        let mut text = text.clone();
                        text.push(c);
                        text
                    })
                })
                .collect();
            for text in &texts {
                assert_eq!(looked_up(text), icu(text), "{text:?}");
            }
        }
    }

    #[test]
    fn long_texts_break_as_icu4x_breaks_them() {
        let outside = [
            '\u{2060}',
            '\u{20ac}',
            '\u{301}',
            '\u{3001}',
            '中',
            '\u{1f600}',
        ];
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..50_000 {
            let length = next() % 48;
            let text: String = (0..length)
                .map(|_| match next() % 32 {
                    0..=7 => ' ',
                    8..=15 => 'a',
                    16 => outside[usize::try_from(next() % 6).unwrap()],
                    17..=20 => {
                        char::from_u32(0x2000 + u32::try_from(next() % 0x40).unwrap()).unwrap()
                    }
                    _ => char::from_u32(u32::try_from(next() % 0x180).unwrap()).unwrap(),
                })
                .collect();
            assert_eq!(looked_up(&text), icu(&text), "{text:?}");
        }
    }
}
