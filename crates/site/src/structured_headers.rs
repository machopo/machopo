//! RFC 8941 Structured Field Values for HTTP (Chromium's
//! `net/http/structured_headers.h`): Dictionary, List, Inner List, Item, and
//! Parameters parsing for `Permissions-Policy`, `Accept-CH`, and Client Hints.
//!
//! All non-test code is strictly panic-free (`unwrap_used`, `expect_used`,
//! `indexing_slicing`, `panic`, `unreachable` warned) because both browser and
//! network layers feed untrusted HTTP header bytes into this parser.

#![cfg_attr(
    not(test),
    warn(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::unreachable,
    )
)]

/// Maximum number of members parsed from a single dictionary or list to bound
/// CPU/memory work on adversarial headers.
const MAX_MEMBERS: usize = 1024;
/// Maximum number of parameters parsed on a single item or inner list.
const MAX_PARAMS: usize = 64;

/// A bare item value (RFC 8941 §3.3).
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Integer(i64),
    Decimal(f64),
    String(String),
    Token(String),
    ByteSequence(String),
    Boolean(bool),
}

impl Item {
    /// Returns the inner string if this item is a [`Item::Token`].
    pub fn as_token(&self) -> Option<&str> {
        match self {
            Self::Token(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Returns the inner string if this item is a [`Item::String`].
    pub fn as_string(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Returns the inner value if this item is a [`Item::Boolean`].
    pub fn as_boolean(&self) -> Option<bool> {
        match self {
            Self::Boolean(b) => Some(*b),
            _ => None,
        }
    }
}

/// An item paired with its RFC 8941 parameters (`;key=value`).
#[derive(Debug, Clone, PartialEq)]
pub struct ParameterizedItem {
    pub item: Item,
    pub params: Vec<(String, Item)>,
}

/// A member of a Dictionary or List: either a single [`ParameterizedItem`] or
/// an inner list `(item1 item2);params` (RFC 8941 §3.1.1 / §3.2).
#[derive(Debug, Clone, PartialEq)]
pub enum Member {
    Item(ParameterizedItem),
    InnerList {
        items: Vec<ParameterizedItem>,
        params: Vec<(String, Item)>,
    },
}

/// Parses an RFC 8941 Structured Dictionary (RFC 8941 §4.2.2).
///
/// Returns `None` if the input violates RFC 8941 syntax. Duplicate dictionary
/// keys preserve the first position's slot and overwrite its value with the
/// last occurrence, matching RFC 8941 §4.2.2 step 2.6.
pub fn parse_dictionary(input: &str) -> Option<Vec<(String, Member)>> {
    let mut cursor = Cursor::new(input);
    cursor.skip_sp();
    if cursor.is_eof() {
        return Some(Vec::new());
    }
    let mut entries: Vec<(String, Member)> = Vec::new();
    loop {
        if entries.len() >= MAX_MEMBERS {
            return None;
        }
        let key = cursor.parse_key()?;
        let member = if cursor.eat(b'=') {
            cursor.parse_item_or_inner_list()?
        } else {
            let params = cursor.parse_parameters()?;
            Member::Item(ParameterizedItem {
                item: Item::Boolean(true),
                params,
            })
        };
        if let Some((_, existing)) = entries.iter_mut().find(|(k, _)| k == &key) {
            *existing = member;
        } else {
            entries.push((key, member));
        }
        cursor.skip_ows();
        if cursor.is_eof() {
            return Some(entries);
        }
        if !cursor.eat(b',') {
            return None;
        }
        cursor.skip_ows();
        if cursor.is_eof() {
            // Trailing comma is forbidden by RFC 8941 §4.2.2.
            return None;
        }
    }
}

/// Parses an RFC 8941 Structured List (RFC 8941 §4.2.1).
///
/// Returns `None` if the input violates RFC 8941 syntax.
pub fn parse_list(input: &str) -> Option<Vec<Member>> {
    let mut cursor = Cursor::new(input);
    cursor.skip_sp();
    if cursor.is_eof() {
        return Some(Vec::new());
    }
    let mut members: Vec<Member> = Vec::new();
    loop {
        if members.len() >= MAX_MEMBERS {
            return None;
        }
        members.push(cursor.parse_item_or_inner_list()?);
        cursor.skip_ows();
        if cursor.is_eof() {
            return Some(members);
        }
        if !cursor.eat(b',') {
            return None;
        }
        cursor.skip_ows();
        if cursor.is_eof() {
            return None;
        }
    }
}

/// Joins multiple HTTP header values with `", "` per RFC 9110 §5.3 before
/// passing to [`parse_dictionary`] or [`parse_list`].
pub fn join_header_values<'a>(values: impl IntoIterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for (i, value) in values.into_iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(value);
    }
    out
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos = self.pos.saturating_add(1);
        Some(b)
    }

    fn eat(&mut self, expected: u8) -> bool {
        if self.peek() == Some(expected) {
            self.pos = self.pos.saturating_add(1);
            true
        } else {
            false
        }
    }

    /// Skips ASCII SP (`0x20`) only (RFC 8941 §4.2).
    fn skip_sp(&mut self) {
        while self.peek() == Some(b' ') {
            self.pos = self.pos.saturating_add(1);
        }
    }

    /// Skips HTTP OWS (`SP` or `HTAB`, RFC 8941 §4.2).
    fn skip_ows(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t')) {
            self.pos = self.pos.saturating_add(1);
        }
    }

    fn slice_str(&self, start: usize, end: usize) -> Option<&'a str> {
        let slice = self.bytes.get(start..end)?;
        std::str::from_utf8(slice).ok()
    }

    /// RFC 8941 §4.2.3.3: `key = ( lcalpha / "*" ) *( lcalpha / DIGIT / "_" / "-" / "." / "*" )`.
    fn parse_key(&mut self) -> Option<String> {
        let start = self.pos;
        let first = self.peek()?;
        if !(first.is_ascii_lowercase() || first == b'*') {
            return None;
        }
        self.pos = self.pos.saturating_add(1);
        while let Some(b) = self.peek() {
            if b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || matches!(b, b'_' | b'-' | b'.' | b'*')
            {
                self.pos = self.pos.saturating_add(1);
            } else {
                break;
            }
        }
        self.slice_str(start, self.pos).map(str::to_owned)
    }

    /// RFC 8941 §4.2.1.1 / §4.2.1.2.
    fn parse_item_or_inner_list(&mut self) -> Option<Member> {
        if self.peek() == Some(b'(') {
            self.parse_inner_list()
        } else {
            self.parse_item().map(Member::Item)
        }
    }

    fn parse_item(&mut self) -> Option<ParameterizedItem> {
        let item = self.parse_bare_item()?;
        let params = self.parse_parameters()?;
        Some(ParameterizedItem { item, params })
    }

    /// RFC 8941 §4.2.1.2: inner list `( item1 item2 );params`.
    fn parse_inner_list(&mut self) -> Option<Member> {
        if !self.eat(b'(') {
            return None;
        }
        let mut items = Vec::new();
        loop {
            self.skip_sp();
            if self.eat(b')') {
                let params = self.parse_parameters()?;
                return Some(Member::InnerList { items, params });
            }
            if items.len() >= MAX_MEMBERS {
                return None;
            }
            items.push(self.parse_item()?);
            match self.peek() {
                Some(b' ' | b')') => {}
                _ => return None,
            }
        }
    }

    /// RFC 8941 §4.2.3.2: parameters `;key[=bare-item]`.
    fn parse_parameters(&mut self) -> Option<Vec<(String, Item)>> {
        let mut params: Vec<(String, Item)> = Vec::new();
        while self.eat(b';') {
            if params.len() >= MAX_PARAMS {
                return None;
            }
            self.skip_sp();
            let key = self.parse_key()?;
            let value = if self.eat(b'=') {
                self.parse_bare_item()?
            } else {
                Item::Boolean(true)
            };
            if let Some((_, existing)) = params.iter_mut().find(|(k, _)| k == &key) {
                *existing = value;
            } else {
                params.push((key, value));
            }
        }
        Some(params)
    }

    /// RFC 8941 §4.2.3.1: bare item dispatch.
    fn parse_bare_item(&mut self) -> Option<Item> {
        match self.peek()? {
            b'"' => self.parse_string().map(Item::String),
            b'?' => self.parse_boolean().map(Item::Boolean),
            b':' => self.parse_byte_sequence().map(Item::ByteSequence),
            b'-' | b'0'..=b'9' => self.parse_number(),
            b if b.is_ascii_alphabetic() || b == b'*' => self.parse_token().map(Item::Token),
            _ => None,
        }
    }

    /// RFC 8941 §4.2.5: quoted string with `\\` and `\"` escapes only.
    fn parse_string(&mut self) -> Option<String> {
        if !self.eat(b'"') {
            return None;
        }
        let mut out = String::new();
        while let Some(b) = self.bump() {
            match b {
                b'\\' => {
                    let escaped = self.bump()?;
                    if matches!(escaped, b'\\' | b'"') {
                        out.push(char::from(escaped));
                    } else {
                        return None;
                    }
                }
                b'"' => return Some(out),
                0x20..=0x7E => out.push(char::from(b)),
                _ => return None,
            }
        }
        None
    }

    /// RFC 8941 §4.2.6: `token = ( ALPHA / "*" ) *( tchar / ":" / "/" )`.
    fn parse_token(&mut self) -> Option<String> {
        let start = self.pos;
        let first = self.peek()?;
        if !(first.is_ascii_alphabetic() || first == b'*') {
            return None;
        }
        self.pos = self.pos.saturating_add(1);
        while let Some(b) = self.peek() {
            if is_token_char(b) {
                self.pos = self.pos.saturating_add(1);
            } else {
                break;
            }
        }
        self.slice_str(start, self.pos).map(str::to_owned)
    }

    /// RFC 8941 §4.2.8: `?0` or `?1`.
    fn parse_boolean(&mut self) -> Option<bool> {
        if !self.eat(b'?') {
            return None;
        }
        match self.bump()? {
            b'0' => Some(false),
            b'1' => Some(true),
            _ => None,
        }
    }

    /// RFC 8941 §4.2.7: `:base64:`.
    fn parse_byte_sequence(&mut self) -> Option<String> {
        if !self.eat(b':') {
            return None;
        }
        let start = self.pos;
        while let Some(b) = self.bump() {
            if b == b':' {
                let end = self.pos.checked_sub(1)?;
                return self.slice_str(start, end).map(str::to_owned);
            }
            if !(b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')) {
                return None;
            }
        }
        None
    }

    /// RFC 8941 §4.2.4: integer (up to 15 digits) or decimal (up to 12 integer
    /// digits + `.` + 1..=3 fractional digits).
    fn parse_number(&mut self) -> Option<Item> {
        let start = self.pos;
        let negative = self.eat(b'-');
        let mut int_digits: usize = 0;
        let mut int_val: i64 = 0;
        while let Some(b) = self.peek() {
            if !b.is_ascii_digit() {
                break;
            }
            self.pos = self.pos.saturating_add(1);
            int_digits = int_digits.checked_add(1)?;
            if int_digits > 15 {
                return None;
            }
            let d = i64::from(b.checked_sub(b'0')?);
            int_val = int_val.checked_mul(10)?.checked_add(d)?;
        }
        if int_digits == 0 {
            return None;
        }
        if self.eat(b'.') {
            if int_digits > 12 {
                return None;
            }
            let mut frac_digits: usize = 0;
            while let Some(b) = self.peek() {
                if !b.is_ascii_digit() {
                    break;
                }
                self.pos = self.pos.saturating_add(1);
                frac_digits = frac_digits.checked_add(1)?;
                if frac_digits > 3 {
                    return None;
                }
            }
            if frac_digits == 0 {
                return None;
            }
            let text = self.slice_str(start, self.pos)?;
            let value = text.parse::<f64>().ok()?;
            return value.is_finite().then_some(Item::Decimal(value));
        }
        let signed = if negative {
            int_val.checked_neg()?
        } else {
            int_val
        };
        Some(Item::Integer(signed))
    }
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
                | b':'
                | b'/'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionary_parses_tokens_inner_lists_strings_and_booleans() {
        let dict = parse_dictionary(
            r#"geolocation=(self "https://*.example.com"), sync-xhr=(), ch-ua-arch=*, flag;a=1;b="x\"\\y""#,
        )
        .unwrap();
        assert_eq!(dict.len(), 4);
        assert_eq!(dict[0].0, "geolocation");
        match &dict[0].1 {
            Member::InnerList { items, params } => {
                assert!(params.is_empty());
                assert_eq!(items.len(), 2);
                assert_eq!(items[0].item.as_token(), Some("self"));
                assert_eq!(items[1].item.as_string(), Some("https://*.example.com"));
            }
            other => panic!("expected inner list, got {other:?}"),
        }
        assert_eq!(dict[1].0, "sync-xhr");
        assert!(matches!(&dict[1].1, Member::InnerList { items, .. } if items.is_empty()));
        assert_eq!(dict[2].0, "ch-ua-arch");
        assert!(matches!(
            &dict[2].1,
            Member::Item(ParameterizedItem { item: Item::Token(t), .. }) if t == "*"
        ));
        assert_eq!(dict[3].0, "flag");
        match &dict[3].1 {
            Member::Item(ParameterizedItem {
                item: Item::Boolean(true),
                params,
            }) => {
                assert_eq!(params.len(), 2);
                assert_eq!(params[0], ("a".to_owned(), Item::Integer(1)));
                assert_eq!(
                    params[1],
                    ("b".to_owned(), Item::String(r#"x"\y"#.to_owned()))
                );
            }
            other => panic!("expected boolean item, got {other:?}"),
        }
    }

    #[test]
    fn duplicate_dictionary_key_last_wins() {
        let dict = parse_dictionary("geolocation=*, geolocation=()").unwrap();
        assert_eq!(dict.len(), 1);
        assert!(matches!(&dict[0].1, Member::InnerList { items, .. } if items.is_empty()));
    }

    #[test]
    fn empty_and_whitespace_inputs_return_empty() {
        assert_eq!(parse_dictionary(""), Some(Vec::new()));
        assert_eq!(parse_dictionary("   "), Some(Vec::new()));
        assert_eq!(parse_list(""), Some(Vec::new()));
        assert_eq!(parse_list("  "), Some(Vec::new()));
    }

    #[test]
    fn list_parses_client_hints_style_members() {
        let list = parse_list(
            r#""Chromium";v="152", "Not:A-Brand";v="99", Sec-CH-UA-Arch, ?0, :YWJj:, -12.345"#,
        )
        .unwrap();
        assert_eq!(list.len(), 6);
        match &list[0] {
            Member::Item(ParameterizedItem {
                item: Item::String(s),
                params,
            }) => {
                assert_eq!(s, "Chromium");
                assert_eq!(params, &[("v".to_owned(), Item::String("152".to_owned()))]);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(
            &list[2],
            Member::Item(ParameterizedItem { item: Item::Token(t), .. }) if t == "Sec-CH-UA-Arch"
        ));
        assert!(matches!(
            &list[3],
            Member::Item(ParameterizedItem {
                item: Item::Boolean(false),
                ..
            })
        ));
        assert!(matches!(
            &list[4],
            Member::Item(ParameterizedItem { item: Item::ByteSequence(b), .. }) if b == "YWJj"
        ));
        assert!(matches!(
            &list[5],
            Member::Item(ParameterizedItem { item: Item::Decimal(d), .. }) if (*d + 12.345).abs() < 1e-9
        ));
    }

    #[test]
    fn malformed_inputs_return_none_without_panicking() {
        for bad in [
            "UPPER=1",
            "Upper=1",
            "A=1",
            "a=1,",
            ",a=1",
            "a=\"unterminated",
            "a=\"bad\\escape\"",
            "a=\"ctrl\x07\"",
            "a=\"non-ascii\u{00e9}\"",
            "a=(self\"nospace\")",
            "a=(self",
            "a=?2",
            "a=1234567890123456",
            "a=1.1234",
            "a=1.",
            "a=:",
            "a=:bad!char:",
            "a=1 b=2",
        ] {
            assert_eq!(parse_dictionary(bad), None, "should reject {bad:?}");
        }
        for bad_list in ["a,", ",a", "(a", "a b", "\"unclosed"] {
            assert_eq!(
                parse_list(bad_list),
                None,
                "should reject list {bad_list:?}"
            );
        }
    }

    #[test]
    fn join_header_values_uses_comma_space() {
        assert_eq!(join_header_values(["a=*", "b=()"]), "a=*, b=()");
        assert_eq!(join_header_values(std::iter::empty::<&str>()), "");
    }
}
