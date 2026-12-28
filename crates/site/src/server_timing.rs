//! `Server-Timing`: what a server says of where it spent its time (Server
//! Timing's header; Chromium's `ParseServerTimingHeader` and
//! `HeaderFieldTokenizer`, which forgive more than the header's grammar).

use crate::mime::is_http_token_byte;

/// One thing a server measured.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Metric {
    pub name: String,
    /// `dur`, in milliseconds by convention; 0 if it isn't a number.
    pub duration: f64,
    /// `desc`.
    pub description: String,
}

/// The metrics of `value`, a response's header (several are one, joined with
/// commas: a quoted string that one leaves open goes on in the next): up to the
/// first that has no name. Of a parameter given twice the first holds, though it
/// be malformed; those nobody knows are passed over.
pub fn parse(value: &str) -> Vec<Metric> {
    let mut rest = Tokenizer::new(value);
    let mut metrics = Vec::new();
    while let Some(name) = rest.token() {
        let (mut duration, mut description) = (None, None);
        rest.skip_to_delimiter();
        while rest.take(';') {
            let Some(parameter) = rest.token() else {
                break;
            };
            let mut value = String::new();
            if rest.take('=') {
                value = rest.token_or_quoted_string().unwrap_or_default();
                rest.skip_to_delimiter();
            }
            if parameter.eq_ignore_ascii_case("dur") {
                duration.get_or_insert_with(|| number(&value));
            } else if parameter.eq_ignore_ascii_case("desc") {
                description.get_or_insert(value);
            }
        }
        metrics.push(Metric {
            name: name.to_owned(),
            duration: duration.unwrap_or_default(),
            description: description.unwrap_or_default(),
        });
        if !rest.take(',') {
            break;
        }
    }
    metrics
}

/// `value` as a decimal number, with an exponent or not (Blink's
/// `String::ToDouble`); 0 if it isn't one.
fn number(value: &str) -> f64 {
    let value = value.trim_start_matches(|c: char| c.is_ascii_whitespace());
    // Rust reads `inf` and `nan` too.
    let decimal = |c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E');
    if value.chars().all(decimal) {
        value.parse().unwrap_or_default()
    } else {
        0.0
    }
}

/// What is left of a header's value: spaces and tabs are skipped before
/// everything that is taken.
struct Tokenizer<'a>(&'a str);

impl<'a> Tokenizer<'a> {
    fn new(value: &'a str) -> Self {
        let mut tokenizer = Self(value);
        tokenizer.go_on(value);
        tokenizer
    }

    fn go_on(&mut self, rest: &'a str) {
        self.0 = rest.trim_start_matches([' ', '\t']);
    }

    fn take(&mut self, c: char) -> bool {
        let rest = self.0.strip_prefix(c);
        if let Some(rest) = rest {
            self.go_on(rest);
        }
        rest.is_some()
    }

    fn token(&mut self) -> Option<&'a str> {
        let is_other = |c: char| !u8::try_from(c).is_ok_and(is_http_token_byte);
        let end = self.0.find(is_other).unwrap_or(self.0.len());
        let (token, rest) = self.0.split_at_checked(end)?;
        self.go_on(rest);
        (!token.is_empty()).then_some(token)
    }

    /// None for a quoted string without its end, which takes the rest.
    fn token_or_quoted_string(&mut self) -> Option<String> {
        let Some(quoted) = self.0.strip_prefix('"') else {
            return self.token().map(str::to_owned);
        };
        let mut string = String::new();
        let mut chars = quoted.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => {
                    self.go_on(chars.as_str());
                    return Some(string);
                }
                '\\' => string.extend(chars.next()),
                c => string.push(c),
            }
        }
        self.0 = "";
        None
    }

    /// To the next `,` or `;`, whatever comes before it.
    fn skip_to_delimiter(&mut self) {
        let end = self.0.find([',', ';']).unwrap_or(self.0.len());
        self.0 = self.0.get(end..).unwrap_or_default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(value: &str) -> Vec<(String, f64, String)> {
        parse(value)
            .into_iter()
            .map(|metric| (metric.name, metric.duration, metric.description))
            .collect()
    }

    /// As Chrome 159 has each.
    #[test]
    fn what_a_header_measures() {
        for (value, metrics) in [
            ("a", &[("a", 0.0, "")][..]),
            ("a;dur=1.5;desc=b", &[("a", 1.5, "b")]),
            (r#"a;desc="b c""#, &[("a", 0.0, "b c")]),
            (r#"a;desc="b\"c""#, &[("a", 0.0, r#"b"c"#)]),
            (r#"a;dur=1;desc="x\\y""#, &[("a", 1.0, r"x\y")]),
            (" a ; dur = 5 , B", &[("a", 5.0, ""), ("B", 0.0, "")]),
            ("a\t;\tdur=3", &[("a", 3.0, "")]),
            ("a;desc=x;desc=y;dur=1;dur=2", &[("a", 1.0, "x")]),
            ("a;dur;dur=4", &[("a", 0.0, "")]),
            ("a;desc;dur=4;desc=b", &[("a", 4.0, "")]),
            ("a;DUR=3;Desc=q;other=1", &[("a", 3.0, "q")]),
            (
                r#"a;desc="b,c;d",e"#,
                &[("a", 0.0, "b,c;d"), ("e", 0.0, "")],
            ),
            // What follows a name or a value is passed over.
            ("a b;dur=1", &[("a", 1.0, "")]),
            ("a dur=8", &[("a", 0.0, "")]),
            ("a=1;dur=2", &[("a", 2.0, "")]),
            ("a(;dur=1", &[("a", 1.0, "")]),
            ("a;desc=b c;dur=7", &[("a", 7.0, "b")]),
            (r#"a;desc="b"c;dur=4"#, &[("a", 4.0, "b")]),
            ("a;desc=(;dur=4", &[("a", 4.0, "")]),
            ("a;desc='b c'", &[("a", 0.0, "'b")]),
            // A parameter without a name ends its metric; a metric without one,
            // or what isn't delimited, everything.
            ("a;dur=1;,b", &[("a", 1.0, ""), ("b", 0.0, "")]),
            ("a;dur=1;;desc=b, c", &[("a", 1.0, "")]),
            ("a;d(=1;dur=1, b", &[("a", 0.0, "")]),
            ("a;dur x, b", &[("a", 0.0, "")]),
            ("a,,b", &[("a", 0.0, "")]),
            ("a,", &[("a", 0.0, "")]),
            (",a", &[]),
            ("", &[]),
            (";dur=1", &[]),
            (r#""a";dur=1"#, &[]),
            // A string without its end takes the rest, and is none.
            (r#"a;desc="b;dur=1"#, &[("a", 0.0, "")]),
            (r#"a;desc="b\"#, &[("a", 0.0, "")]),
            ("a;desc=\"\u{e9}\";dur=2", &[("a", 2.0, "\u{e9}")]),
            ("a;desc=\u{e9}", &[("a", 0.0, "")]),
        ] {
            let metrics: Vec<_> = metrics
                .iter()
                .map(|&(name, duration, desc)| (name.to_owned(), duration, desc.to_owned()))
                .collect();
            assert_eq!(parsed(value), metrics, "{value}");
        }
    }

    /// As Chrome 159 has each.
    #[test]
    fn a_duration_is_a_decimal_number() {
        for (value, duration) in [
            ("6", 6.0),
            ("1e2", 100.0),
            ("-1", -1.0),
            ("+3", 3.0),
            (".5", 0.5),
            ("5.", 5.0),
            ("\" 1\"", 1.0),
            ("\"\t2\"", 2.0),
            ("\"-.5e1\"", -5.0),
            ("1e999", f64::INFINITY),
            ("-1e999", f64::NEG_INFINITY),
            ("1e-400", 0.0),
        ] {
            assert_eq!(parsed(&format!("a;dur={value}"))[0].1, duration, "{value}");
        }
        for value in [
            "", "foo", "1x", "0x10", "1_0", "1.5.5", ".", "-", "1e", "NaN", "nan", "Infinity",
            "inf", "\"\"", "\"1 \"", "\"1,2\"", "\"+ 3\"",
        ] {
            assert_eq!(parsed(&format!("a;dur={value}"))[0].1, 0.0, "{value}");
        }
    }
}
