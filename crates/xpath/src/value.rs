//! XPath's rules for numbers and strings (Blink's `xpath::Value` and the
//! DOM-free part of `xpath_functions.cc`).

use std::borrow::Cow;

/// What XPath calls whitespace: XML's.
pub fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

/// A string as a number (`number()`): digits with at most one point and one
/// minus sign before them, NaN for anything else: no exponent, no plus sign.
pub fn number_from_str(text: &str) -> f64 {
    let text = text.trim_matches(is_space);
    let digits = text.strip_prefix('-').unwrap_or(text);
    if !digits.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return f64::NAN;
    }
    text.parse().unwrap_or(f64::NAN)
}

/// A number as a string (`string()`): the fewest digits that make the same
/// number, all of them and with no exponent, as the spec and Firefox have it
/// (Blink writes six digits, and an exponent from a million on).
pub fn number_to_string(number: f64) -> Cow<'static, str> {
    if number.is_nan() {
        Cow::Borrowed("NaN")
    } else if number.is_infinite() {
        Cow::Borrowed(if number > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        })
    } else if number == 0.0 {
        // Of either sign.
        Cow::Borrowed("0")
    } else {
        Cow::Owned(number.to_string())
    }
}

/// `round()`: to the nearest integer, the greater of two (`Math.round`'s,
/// not `f64::round`'s): -0.5 is -0.
pub fn round(number: f64) -> f64 {
    let floor = number.floor();
    // `floor(number + 0.5)` would round 0.49999999999999994 up.
    let rounded = if number - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    };
    rounded.copysign(number)
}

/// `substring(text, start, length)`, the characters whose positions p,
/// counted from 1, have `round(start) <= p < round(start) + round(length)`;
/// `length` infinite with no third argument. Positions are UTF-16's, as
/// Blink counts them, and a character is in it with its first unit.
pub fn substring(text: &str, start: f64, length: f64) -> &str {
    let start = round(start);
    let end = start + round(length);
    // False for a NaN.
    let within = |position: f64| position >= start && position < end;
    let mut position = 1.0;
    let mut range: Option<(usize, usize)> = None;
    for (at, c) in text.char_indices() {
        if within(position) {
            let (from, _) = range.unwrap_or((at, at));
            range = Some((from, at.saturating_add(c.len_utf8())));
        } else if range.is_some() {
            break;
        }
        position += if c.len_utf16() == 2 { 2.0 } else { 1.0 };
    }
    range.map_or("", |(from, to)| &text[from..to])
}

/// `substring-before(text, separator)`.
pub fn substring_before<'a>(text: &'a str, separator: &str) -> &'a str {
    text.split_once(separator).map_or("", |(before, _)| before)
}

/// `substring-after(text, separator)`: all of it after an empty one.
pub fn substring_after<'a>(text: &'a str, separator: &str) -> &'a str {
    text.split_once(separator).map_or("", |(_, after)| after)
}

/// `normalize-space(text)`.
pub fn normalize_space(text: &str) -> String {
    let mut normalized = String::with_capacity(text.len());
    for word in text.split(is_space).filter(|word| !word.is_empty()) {
        if !normalized.is_empty() {
            normalized.push(' ');
        }
        normalized.push_str(word);
    }
    normalized
}

/// `translate(text, from, to)`: each character of `text` that is in `from`
/// is replaced by the one at its place in `to`, or taken out if there is
/// none.
pub fn translate(text: &str, from: &str, to: &str) -> String {
    // What each ASCII character becomes, none if it is kept: the usual
    // reason to call this is letters' case.
    let mut ascii: [Option<Option<char>>; 128] = [None; 128];
    let mut replacements = to.chars();
    for c in from.chars() {
        let replacement = replacements.next();
        if let Ok(byte) = u8::try_from(c)
            && let Some(becomes) = ascii.get_mut(usize::from(byte))
        {
            // The first counts, of a character that is in `from` twice.
            becomes.get_or_insert(replacement);
        }
    }
    text.chars()
        .filter_map(|c| {
            let becomes = match u8::try_from(c).ok().filter(u8::is_ascii) {
                Some(byte) => ascii[usize::from(byte)],
                None => from
                    .chars()
                    .position(|other| other == c)
                    .map(|place| to.chars().nth(place)),
            };
            becomes.unwrap_or(Some(c))
        })
        .collect()
}

/// Whether a node whose `xml:lang` is `value` is in `language` (`lang()`):
/// it, or it with a suffix that a hyphen starts, whatever the ASCII case.
pub fn is_language(value: &str, language: &str) -> bool {
    value
        .get(..language.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(language))
        && matches!(value.as_bytes().get(language.len()), None | Some(b'-'))
}

#[cfg(test)]
mod tests;
