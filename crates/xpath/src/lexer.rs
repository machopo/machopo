//! A string's tokens (the spec's "Lexical Structure", Blink's
//! `Parser::NextTokenInternal`).

use crate::expression::{Arithmetic, Axis, Comparison};
use crate::parser::SyntaxError;
use crate::value::is_space;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Token<'a> {
    LeftParen,
    RightParen,
    LeftBracket,
    RightBracket,
    At,
    Comma,
    Dot,
    DotDot,
    Slash,
    SlashSlash,
    Operator(Operator),
    /// Its text, without the quotes.
    Literal(&'a str),
    Number(f64),
    Variable,
    /// With its `::`.
    Axis(Axis),
    /// A name with a `(` after it.
    Function(&'a str),
    /// A name, none of its own for `*`.
    Name {
        prefix: Option<&'a str>,
        local: Option<&'a str>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operator {
    Or,
    And,
    Compare(Comparison),
    /// `Subtract` before an operand is the minus sign.
    Arithmetic(Arithmetic),
    Union,
}

impl Token<'_> {
    /// Whether an operand may end with it, so that a `*` or an `and` after
    /// it is an operator, not a name (the spec's special tokenization rules).
    fn ends_operand(self) -> bool {
        !matches!(
            self,
            Self::At
                | Self::Axis(_)
                | Self::LeftParen
                | Self::LeftBracket
                | Self::Comma
                | Self::Slash
                | Self::SlashSlash
                | Self::Operator(_)
        )
    }
}

pub(crate) fn tokens(source: &str) -> Result<Vec<Token<'_>>, SyntaxError> {
    let mut lexer = Lexer { rest: source };
    let mut tokens = Vec::new();
    loop {
        lexer.skip_space();
        if lexer.rest.is_empty() {
            return Ok(tokens);
        }
        let after_operand = tokens.last().copied().is_some_and(Token::ends_operand);
        tokens.push(lexer.next(after_operand)?);
    }
}

struct Lexer<'a> {
    /// What of the text is left.
    rest: &'a str,
}

impl<'a> Lexer<'a> {
    fn skip_space(&mut self) {
        self.rest = self.rest.trim_start_matches(is_space);
    }

    /// Past `text`, if it is next.
    fn eat(&mut self, text: &str) -> bool {
        match self.rest.strip_prefix(text) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    /// The next token, of what isn't empty and has no space before it.
    fn next(&mut self, after_operand: bool) -> Result<Token<'a>, SyntaxError> {
        use Arithmetic::{Add, Multiply, Subtract};
        use Comparison::{Equal, Greater, GreaterOrEqual, Less, LessOrEqual, NotEqual};
        use Operator::{Arithmetic as Calculate, Compare, Union};

        let mut bytes = self.rest.bytes();
        let (first, second) = (bytes.next(), bytes.next());
        // How long it is, and what.
        let (length, token) = match (first, second) {
            (Some(b'0'..=b'9'), _) | (Some(b'.'), Some(b'0'..=b'9')) => {
                return Ok(Token::Number(self.number()));
            }
            (Some(quote @ (b'\'' | b'"')), _) => return self.literal(char::from(quote)),
            (Some(b'$'), _) => {
                self.rest = &self.rest[1..];
                self.name()?;
                return Ok(Token::Variable);
            }
            (Some(b'('), _) => (1, Token::LeftParen),
            (Some(b')'), _) => (1, Token::RightParen),
            (Some(b'['), _) => (1, Token::LeftBracket),
            (Some(b']'), _) => (1, Token::RightBracket),
            (Some(b'@'), _) => (1, Token::At),
            (Some(b','), _) => (1, Token::Comma),
            (Some(b'.'), Some(b'.')) => (2, Token::DotDot),
            (Some(b'.'), _) => (1, Token::Dot),
            (Some(b'/'), Some(b'/')) => (2, Token::SlashSlash),
            (Some(b'/'), _) => (1, Token::Slash),
            (Some(b'|'), _) => (1, Token::Operator(Union)),
            (Some(b'+'), _) => (1, Token::Operator(Calculate(Add))),
            (Some(b'-'), _) => (1, Token::Operator(Calculate(Subtract))),
            (Some(b'='), _) => (1, Token::Operator(Compare(Equal))),
            (Some(b'!'), Some(b'=')) => (2, Token::Operator(Compare(NotEqual))),
            (Some(b'<'), Some(b'=')) => (2, Token::Operator(Compare(LessOrEqual))),
            (Some(b'<'), _) => (1, Token::Operator(Compare(Less))),
            (Some(b'>'), Some(b'=')) => (2, Token::Operator(Compare(GreaterOrEqual))),
            (Some(b'>'), _) => (1, Token::Operator(Compare(Greater))),
            (Some(b'*'), _) if after_operand => (1, Token::Operator(Calculate(Multiply))),
            (Some(b'*'), _) => (
                1,
                Token::Name {
                    prefix: None,
                    local: None,
                },
            ),
            _ => return self.named(after_operand),
        };
        self.rest = &self.rest[length..];
        Ok(token)
    }

    /// A string: what is between `quote` and the next one, which can't be in
    /// it.
    fn literal(&mut self, quote: char) -> Result<Token<'a>, SyntaxError> {
        let (text, rest) = self.rest[1..].split_once(quote).ok_or(SyntaxError)?;
        self.rest = rest;
        Ok(Token::Literal(text))
    }

    /// Digits with at most one point among them, before or after them.
    fn number(&mut self) -> f64 {
        let mut points = 0u8;
        let end = self
            .rest
            .find(|c: char| {
                if c == '.' {
                    points = points.saturating_add(1);
                }
                !(c.is_ascii_digit() || c == '.' && points == 1)
            })
            .unwrap_or(self.rest.len());
        let (text, rest) = self.rest.split_at(end);
        self.rest = rest;
        // It has a digit, so it is one Rust reads.
        text.parse().unwrap_or(f64::NAN)
    }

    /// An `NCName`.
    fn name(&mut self) -> Result<&'a str, SyntaxError> {
        if !self.rest.starts_with(is_name_start) {
            return Err(SyntaxError);
        }
        let end = self.rest.find(|c| !is_name(c)).unwrap_or(self.rest.len());
        let (name, rest) = self.rest.split_at(end);
        self.rest = rest;
        Ok(name)
    }

    /// What starts with a name: an operator's, an axis's, a function's or a
    /// node's. Spaces may be around the colon, as Blink lets them.
    fn named(&mut self, after_operand: bool) -> Result<Token<'a>, SyntaxError> {
        let first = self.name()?;
        if after_operand {
            let operator = match first {
                "or" => Some(Operator::Or),
                "and" => Some(Operator::And),
                "div" => Some(Operator::Arithmetic(Arithmetic::Divide)),
                "mod" => Some(Operator::Arithmetic(Arithmetic::Remainder)),
                _ => None,
            };
            if let Some(operator) = operator {
                return Ok(Token::Operator(operator));
            }
        }
        self.skip_space();
        if self.eat("::") {
            return Axis::from_name(first).map(Token::Axis).ok_or(SyntaxError);
        }
        let (prefix, local) = if self.eat(":") {
            self.skip_space();
            if self.eat("*") {
                return Ok(Token::Name {
                    prefix: Some(first),
                    local: None,
                });
            }
            (Some(first), self.name()?)
        } else {
            (None, first)
        };
        self.skip_space();
        if self.rest.starts_with('(') {
            // XPath 1.0 has no function with a prefix.
            return match prefix {
                None => Ok(Token::Function(local)),
                Some(_) => Err(SyntaxError),
            };
        }
        Ok(Token::Name {
            prefix,
            local: Some(local),
        })
    }
}

/// XML 1.0's `NameStartChar` but the colon, and the three letters of Latin-1
/// that it leaves out: Blink goes by Unicode's categories, and HTML's tag
/// names may have them.
fn is_name_start(c: char) -> bool {
    matches!(c,
        'A'..='Z' | '_' | 'a'..='z'
        | '\u{AA}' | '\u{B5}' | '\u{BA}'
        | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{2FF}'
        | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}'
        | '\u{200C}'..='\u{200D}' | '\u{2070}'..='\u{218F}'
        | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}'
        | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}'
        | '\u{10000}'..='\u{EFFFF}')
}

/// `NameChar`, likewise.
fn is_name(c: char) -> bool {
    is_name_start(c)
        || matches!(c,
            '-' | '.' | '0'..='9' | '\u{B7}'
            | '\u{300}'..='\u{36F}' | '\u{203F}'..='\u{2040}')
}
