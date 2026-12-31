//! Custom properties, `var()` (css-variables-1) and `env()` (css-env-1):
//! checking values that hold either (Blink's `CSSVariableParser`),
//! substituting them, and computing an element's custom properties with
//! their cycles (the substitution in Blink's `StyleCascade`, with
//! `CascadeResolver`'s cycle detection).
//!
//! A declaration whose value has a `var()` or an `env()` is kept unparsed
//! ([`UnparsedValue`]); the cascade substitutes it for the element and
//! only then parses it as its property, so whether it is valid is known
//! only then ("invalid at computed-value time": the property is `unset`).
//! That goes for `env()` too, though its values are the same everywhere:
//! CSSOM reads it as written, and its fallback may have a `var()`.
//! A shorthand's longhands all share the shorthand's unparsed value
//! (Blink's `CSSPendingSubstitutionValue`).

use std::collections::HashMap;
use std::sync::Arc;

use computed_style::StyleVariables;
use cssparser::{ParseError, Parser, ParserInput, Token};

use crate::css_url_data::UrlContext;
use crate::environment_variables::environment_variable;
use crate::properties::{CssWideKeyword, Declaration, LonghandId, Shorthand, parse_longhands};
use crate::property_set::is_css_white_space;

/// The most a substitution may produce (Blink's `kMaxVariableBytes`):
/// `--b: var(--a) var(--a)` and so on doubles at each step.
const MAX_SUBSTITUTION_BYTES: usize = 2 * 1024 * 1024;

/// A value with `var()` or `env()` in it, as written.
#[derive(Debug, Clone, PartialEq)]
pub struct UnparsedValue {
    pub(crate) css: Box<str>,
    /// The shorthand it was written for: each of its longhands holds the
    /// same value, and takes its part of the shorthand's.
    pub(crate) shorthand: Option<Shorthand>,
    /// What the `url()`s it is substituted to resolve in: where it was
    /// parsed's (Blink's `CSSUnparsedDeclarationValue`'s parser context).
    pub(crate) url_context: Option<Arc<UrlContext>>,
}

impl UnparsedValue {
    pub(crate) fn new(css: &str, shorthand: Option<Shorthand>) -> Arc<Self> {
        Arc::new(Self {
            css: css.into(),
            shorthand,
            url_context: None,
        })
    }

    /// Whether this declaration originated from the `all` shorthand.
    #[inline]
    pub fn is_all_shorthand(&self) -> bool {
        self.shorthand == Some(Shorthand::All)
    }

    /// The longhands it stands for (`id` alone, if it isn't a
    /// shorthand's), with `var()` substituted from `variables`, `env()` from
    /// the environment, and the result parsed; `None` if that fails (invalid
    /// at computed-value time).
    pub fn resolve(&self, id: LonghandId, variables: &StyleVariables) -> Option<Vec<Declaration>> {
        self.resolve_with_lookup(id, &mut |name| match variables.get(name) {
            Some(value) => VarLookup::Value(Arc::clone(value)),
            None => VarLookup::Invalid,
        })
    }

    /// [`Self::resolve`] with a custom lookup closure for `var()` (used
    /// when a non-empty [`crate::PropertyRegistry`] requires on-demand custom
    /// property resolution and unit-cycle detection).
    pub fn resolve_with_lookup(
        &self,
        id: LonghandId,
        lookup: &mut dyn FnMut(&str) -> VarLookup,
    ) -> Option<Vec<Declaration>> {
        let css = substitute_var_lookup(&self.css, lookup)?;
        let mut input = ParserInput::new(&css);
        let mut parser = Parser::new(&mut input);
        let longhand = self.shorthand.is_none().then_some(id);
        let declarations = parse_longhands(self.shorthand, longhand, false, &mut parser).ok()?;
        let mut declarations: Vec<Declaration> = declarations.into_iter().map(|(d, _)| d).collect();
        if let Some(base) = &self.url_context {
            let mut shared = Some(Arc::clone(base));
            for declaration in &mut declarations {
                declaration.resolve_urls(base, &mut shared, &mut Vec::new());
            }
        }
        Some(declarations)
    }
}

/// Checks a `<declaration-value>` (any tokens but bad strings and URLs and
/// unmatched closing brackets; at the top level, no `;` or `!`), and each
/// `var()` and `env()` in it ([`check_var`], [`check_env`]). Returns whether
/// it has either.
pub(crate) fn check_declaration_value<'i, E>(
    input: &mut Parser<'i, '_>,
    top_level: bool,
) -> Result<bool, ParseError<'i, E>> {
    let mut has_substitution = false;
    while let Ok(token) = input.next_including_whitespace_and_comments() {
        let token = token.clone();
        match token {
            Token::BadString(_)
            | Token::BadUrl(_)
            | Token::CloseParenthesis
            | Token::CloseSquareBracket
            | Token::CloseCurlyBracket => return Err(input.new_unexpected_token_error(token)),
            Token::Semicolon | Token::Delim('!') if top_level => {
                return Err(input.new_unexpected_token_error(token));
            }
            Token::Function(ref name) if name.eq_ignore_ascii_case("var") => {
                input.parse_nested_block(check_var)?;
                has_substitution = true;
            }
            Token::Function(ref name) if name.eq_ignore_ascii_case("env") => {
                input.parse_nested_block(check_env)?;
                has_substitution = true;
            }
            Token::Function(_)
            | Token::ParenthesisBlock
            | Token::SquareBracketBlock
            | Token::CurlyBracketBlock => {
                has_substitution |=
                    input.parse_nested_block(|input| check_declaration_value(input, false))?;
            }
            _ => {}
        }
    }
    Ok(has_substitution)
}

/// The arguments of a `var()`:
/// `<custom-property-name> [, <declaration-value>? ]?`.
pub(crate) fn check_var<'i, E>(input: &mut Parser<'i, '_>) -> Result<(), ParseError<'i, E>> {
    let name = input.expect_ident()?.clone();
    if !crate::property_set::is_custom_property_name(&name) {
        return Err(input.new_unexpected_token_error(Token::Ident(name)));
    }
    check_fallback(input)
}

/// The arguments of an `env()`:
/// `<custom-ident> <integer [0,∞]>* [, <declaration-value>? ]?`. Any name
/// will do, known or not (Blink's `ConsumeEnvVariableReference`).
pub(crate) fn check_env<'i, E>(input: &mut Parser<'i, '_>) -> Result<(), ParseError<'i, E>> {
    input.expect_ident()?;
    skip_indices(input);
    check_fallback(input)
}

/// Goes past an `env()`'s indices, which name one of its values where it
/// has several (the segments of a folded screen); returns whether there
/// were any.
fn skip_indices(input: &mut Parser<'_, '_>) -> bool {
    let mut any = false;
    while input
        .try_parse(|input| match input.next() {
            Ok(Token::Number {
                int_value: Some(0..),
                ..
            }) => Ok(()),
            _ => Err(()),
        })
        .is_ok()
    {
        any = true;
    }
    any
}

/// What follows the name in a `var()` or `env()`: nothing, or a comma and
/// a fallback, which may be empty.
fn check_fallback<'i, E>(input: &mut Parser<'i, '_>) -> Result<(), ParseError<'i, E>> {
    if input.is_exhausted() {
        return Ok(());
    }
    input.expect_comma()?;
    // The fallback is a `<declaration-value>` of its own: no `;` or `!`
    // outside its blocks.
    check_declaration_value(input, true).map(|_| ())
}

/// `css` without the white space and comments around it: what a value
/// with `var()` or `env()` keeps (Chrome's `cssText` drops them too).
pub(crate) fn trim_value(css: &str) -> &str {
    let mut input = ParserInput::new(css);
    let mut parser = Parser::new(&mut input);
    let (mut first, mut end) = (None, 0);
    loop {
        let start = parser.position().byte_index();
        let Ok(token) = parser.next_including_whitespace_and_comments() else {
            break;
        };
        let significant = !matches!(token, Token::WhiteSpace(_) | Token::Comment(_));
        if matches!(
            token,
            Token::Function(_)
                | Token::ParenthesisBlock
                | Token::SquareBracketBlock
                | Token::CurlyBracketBlock
        ) {
            let _ = parser.parse_nested_block(|input| {
                while input.next_including_whitespace_and_comments().is_ok() {}
                Ok::<_, ParseError<'_, ()>>(())
            });
        }
        if significant {
            first.get_or_insert(start);
            end = parser.position().byte_index();
        }
    }
    first.map_or("", |first| &css[first..end])
}

/// Outcome of looking up a custom property during `var()` substitution.
#[derive(Debug, Clone)]
pub enum VarLookup {
    /// Substitutable value (unregistered raw tokens or canonical CSS of a
    /// registered property).
    Value(Arc<str>),
    /// Guaranteed-invalid value (triggers `var()` fallback when present).
    Invalid,
    /// Reference is part of a dependency cycle reaching the caller: skips
    /// fallback and marks the enclosing substitution failed (CSS Properties
    /// and Values 1 § 2.4).
    Cycle,
}

/// `css` with each `var()` replaced by what `lookup` gives for its name,
/// and each `env()` by the environment's value for its, or else its
/// fallback; `None` if one has neither, hits a cycle, or if the result is
/// too long. White space around the result is trimmed.
pub fn substitute_var_lookup(
    css: &str,
    lookup: &mut dyn FnMut(&str) -> VarLookup,
) -> Option<String> {
    let mut input = ParserInput::new(css);
    let mut parser = Parser::new(&mut input);
    let mut out = Output::default();
    substitute_into(&mut parser, &mut out, lookup).ok()?;
    if out.failed {
        return None;
    }
    Some(out.text.trim_matches(is_css_white_space).to_owned())
}

/// [`substitute_var_lookup`] for a `lookup` that never finds a cycle: a
/// name has a value or not.
pub(crate) fn substitute(
    css: &str,
    lookup: &mut dyn FnMut(&str) -> Option<Arc<str>>,
) -> Option<String> {
    substitute_var_lookup(css, &mut |name| match lookup(name) {
        Some(value) => VarLookup::Value(value),
        None => VarLookup::Invalid,
    })
}

/// The text a substitution builds. Substitution is of tokens, not text:
/// `var(--a)px` with `--a: 1` is a number then an identifier, not `1px`.
/// Where the text on the two sides of a substituted value would run
/// together into one token, a comment keeps them apart (as css-syntax's
/// serialization of tokens does).
#[derive(Default)]
struct Output {
    text: String,
    /// Where the last substituted value ends, if nothing follows it yet.
    after_value: Option<usize>,
    /// A `var()` or `env()` had neither a value nor a fallback. The rest is
    /// still substituted: the custom properties it refers to may be in a
    /// cycle with the one being computed, which makes them all invalid.
    failed: bool,
}

impl Output {
    fn runs_together(a: char, b: char) -> bool {
        let word = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_');
        word(a) && (word(b) || b == '%')
    }

    fn separate(&mut self, next: &str) {
        if let (Some(a), Some(b)) = (self.text.chars().last(), next.chars().next())
            && Self::runs_together(a, b)
        {
            self.text.push_str("/**/");
        }
    }

    /// Text of the value being substituted, as written.
    fn push_raw(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.after_value == Some(self.text.len()) {
            self.separate(text);
        }
        self.text.push_str(text);
        self.after_value = None;
    }

    fn push_char(&mut self, c: char) {
        self.push_raw(c.encode_utf8(&mut [0; 4]));
    }

    /// A substituted value.
    fn push_value(&mut self, value: &str) {
        if value.is_empty() {
            return;
        }
        self.separate(value);
        self.text.push_str(value);
        self.after_value = Some(self.text.len());
    }

    fn too_long(&self) -> bool {
        self.text.len() > MAX_SUBSTITUTION_BYTES
    }
}

/// Copies the tokens of `input` into `out` as written, substituting each
/// `var()` and `env()`.
fn substitute_into<'i>(
    input: &mut Parser<'i, '_>,
    out: &mut Output,
    lookup: &mut dyn FnMut(&str) -> VarLookup,
) -> Result<(), ParseError<'i, ()>> {
    let mut start = input.position();
    loop {
        let before = input.position();
        let Ok(token) = input.next_including_whitespace_and_comments() else {
            break;
        };
        let close = match token {
            Token::Function(name) if name.eq_ignore_ascii_case("var") => {
                out.push_raw(input.slice(start..before));
                input.parse_nested_block(|input| substitute_var(input, out, lookup))?;
                start = input.position();
                continue;
            }
            Token::Function(name) if name.eq_ignore_ascii_case("env") => {
                out.push_raw(input.slice(start..before));
                input.parse_nested_block(|input| substitute_env(input, out, lookup))?;
                start = input.position();
                continue;
            }
            Token::Function(_) | Token::ParenthesisBlock => ')',
            Token::SquareBracketBlock => ']',
            Token::CurlyBracketBlock => '}',
            _ => continue,
        };
        out.push_raw(input.slice_from(start));
        input.parse_nested_block(|input| substitute_into(input, out, lookup))?;
        // The block's closing bracket (added if the input ended first,
        // as the parser closed it).
        out.push_char(close);
        start = input.position();
        if out.too_long() {
            return Err(input.new_custom_error(()));
        }
    }
    out.push_raw(input.slice_from(start));
    if out.too_long() {
        return Err(input.new_custom_error(()));
    }
    Ok(())
}

/// One `var()`'s arguments: its value, or its fallback substituted.
fn substitute_var<'i>(
    input: &mut Parser<'i, '_>,
    out: &mut Output,
    lookup: &mut dyn FnMut(&str) -> VarLookup,
) -> Result<(), ParseError<'i, ()>> {
    let name = input.expect_ident()?.clone();
    match lookup(&name) {
        VarLookup::Value(value) => {
            // The fallback isn't used: skip it.
            while input.next_including_whitespace_and_comments().is_ok() {}
            out.push_value(&value);
        }
        VarLookup::Cycle => {
            // Inside a cycle reaching the caller: skip the fallback and fail
            // the enclosing substitution without creating spurious references.
            while input.next_including_whitespace_and_comments().is_ok() {}
            out.failed = true;
        }
        VarLookup::Invalid => substitute_fallback(input, out, lookup)?,
    }
    if out.too_long() {
        return Err(input.new_custom_error(()));
    }
    Ok(())
}

/// One `env()`'s arguments: its value, or its fallback substituted (Blink's
/// `StyleCascade::ResolveEnvInto`).
fn substitute_env<'i>(
    input: &mut Parser<'i, '_>,
    out: &mut Output,
    lookup: &mut dyn FnMut(&str) -> VarLookup,
) -> Result<(), ParseError<'i, ()>> {
    let name = input.expect_ident()?.clone();
    // None of the names with a value has it by index: those are others.
    let indexed = skip_indices(input);
    match environment_variable(&name).filter(|_| !indexed) {
        Some(value) => {
            // The fallback isn't used: skip it.
            while input.next_including_whitespace_and_comments().is_ok() {}
            out.push_value(value);
        }
        None => substitute_fallback(input, out, lookup)?,
    }
    if out.too_long() {
        return Err(input.new_custom_error(()));
    }
    Ok(())
}

/// The fallback of a `var()` or `env()` without a value, substituted; the
/// whole fails if there is none.
fn substitute_fallback<'i>(
    input: &mut Parser<'i, '_>,
    out: &mut Output,
    lookup: &mut dyn FnMut(&str) -> VarLookup,
) -> Result<(), ParseError<'i, ()>> {
    if input.is_exhausted() {
        out.failed = true;
        return Ok(());
    }
    // Already invalid: a fallback isn't used, so what it refers to isn't a
    // reference (it makes no cycle).
    if out.failed {
        while input.next_including_whitespace_and_comments().is_ok() {}
        return Ok(());
    }
    input.expect_comma()?;
    let mut fallback = Output::default();
    substitute_into(input, &mut fallback, lookup)?;
    out.failed |= fallback.failed;
    // The white space and comments around a fallback aren't of its value.
    let text = fallback.text.trim_matches(is_css_white_space);
    out.push_value(if text.contains("/*") {
        trim_value(text)
    } else {
        text
    });
    Ok(())
}

/// One custom property's declared value, for [`compute_custom_properties`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomDeclared<'a> {
    Value(&'a Arc<str>),
    /// `initial`: registered initial value (or guaranteed-invalid if unregistered).
    Initial,
    /// `inherit`: inherits parent's value even for `inherits: false` registrations.
    Inherit,
    /// `unset`: inherits if unregistered or `inherits: true`, else `initial`.
    Unset,
    /// `revert`: rolls back to the previous cascade origin.
    Revert,
    /// `revert-layer`: rolls back to the previous cascade layer.
    RevertLayer,
}

impl<'a> CustomDeclared<'a> {
    /// What `--name: <value>` declares.
    pub fn new(value: &'a Arc<str>) -> Self {
        let trimmed = if value.contains("/*") {
            trim_value(value)
        } else {
            value.trim_matches(is_css_white_space)
        };
        if trimmed.eq_ignore_ascii_case("initial") {
            Self::Initial
        } else if trimmed.eq_ignore_ascii_case("inherit") {
            Self::Inherit
        } else if trimmed.eq_ignore_ascii_case("unset") {
            Self::Unset
        } else if trimmed.eq_ignore_ascii_case("revert") {
            Self::Revert
        } else if trimmed.eq_ignore_ascii_case("revert-layer") {
            Self::RevertLayer
        } else {
            Self::Value(value)
        }
    }

    /// Whether evaluating this declaration might roll back to a lower-priority
    /// candidate (`revert`, `revert-layer`, or a value containing `var()` or
    /// `env()`).
    #[inline]
    pub fn may_revert(self) -> bool {
        match self {
            Self::Revert | Self::RevertLayer => true,
            Self::Value(value) => has_substitution(value),
            Self::Initial | Self::Inherit | Self::Unset => false,
        }
    }
}

/// An element's custom properties: its parent's, with the ones it
/// declares (the winning declaration of each) computed. A declared value's
/// `var()`s refer to the element's own custom properties, so they are
/// resolved on demand, depth first; every property in a cycle is invalid
/// at computed-value time, and so is one whose `var()` has neither a value
/// nor a fallback.
pub fn compute_custom_properties(
    parent: &StyleVariables,
    declared: &[(&Arc<str>, CustomDeclared<'_>)],
) -> StyleVariables {
    let mut variables = parent.clone();
    if declared.is_empty() {
        return variables;
    }
    let by_name: HashMap<&str, CustomDeclared<'_>> = declared
        .iter()
        .map(|(name, value)| (&***name, *value))
        .collect();
    let mut resolver = Resolver {
        parent,
        declared: &by_name,
        done: HashMap::new(),
        stack: Vec::new(),
        cycle_start: usize::MAX,
        cycle_end: 0,
    };
    for (name, value) in declared {
        let computed = match value {
            CustomDeclared::Initial => None,
            CustomDeclared::Inherit
            | CustomDeclared::Unset
            | CustomDeclared::Revert
            | CustomDeclared::RevertLayer => {
                if !parent.contains(name) {
                    continue;
                }
                parent.get(name).cloned()
            }
            CustomDeclared::Value(_) => match resolver.resolve(name) {
                ResolvedCustom::Inherit => {
                    if !parent.contains(name) {
                        continue;
                    }
                    parent.get(name).cloned()
                }
                ResolvedCustom::Invalid => None,
                ResolvedCustom::Value(v) => Some(v),
            },
        };
        variables.set((*name).clone(), computed);
    }
    variables
}

/// Computes an element's custom properties from priority-ordered candidates
/// (highest priority first per property name), supporting `revert` and
/// `revert-layer` both directly and after `var()` substitution (Blink's
/// `StyleCascade` custom-property rollback with `CascadePriorityList`).
///
/// `cutoff_for(previous, priority, keyword)` tightens the rollback cutoff when
/// a declaration at `priority` evaluates to `Revert` or `RevertLayer`, and
/// `allows(cutoff, candidate_priority)` reports whether a lower-priority
/// candidate survives that cutoff.
pub fn compute_custom_properties_with_rollback<P: Copy, C: Copy>(
    parent: &StyleVariables,
    candidates: &[(&Arc<str>, P, CustomDeclared<'_>)],
    cutoff_for: impl Fn(Option<C>, P, CssWideKeyword) -> C,
    allows: impl Fn(C, P) -> bool,
) -> StyleVariables {
    let mut variables = parent.clone();
    if candidates.is_empty() {
        return variables;
    }
    let mut spans: rustc_hash::FxHashMap<&str, (usize, usize)> =
        rustc_hash::FxHashMap::with_capacity_and_hasher(candidates.len(), Default::default());
    let mut next = vec![usize::MAX; candidates.len()];
    let mut names: Vec<&Arc<str>> = Vec::with_capacity(candidates.len());
    for (i, (name, ..)) in candidates.iter().enumerate() {
        match spans.entry(&***name) {
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert((i, i));
                names.push(*name);
            }
            std::collections::hash_map::Entry::Occupied(mut e) => {
                let (_, last) = e.get_mut();
                next[*last] = i;
                *last = i;
            }
        }
    }
    let mut resolver = RollbackResolver {
        parent,
        candidates,
        spans: &spans,
        next: &next,
        cutoff_for: &cutoff_for,
        allows: &allows,
        done: rustc_hash::FxHashMap::default(),
        stack: Vec::new(),
        cycle_start: usize::MAX,
        cycle_end: 0,
        _cutoff: std::marker::PhantomData,
    };
    for name in names {
        match resolver.resolve(name) {
            ResolvedCustom::Inherit => {
                // `variables` already starts as `parent.clone()`, so inheriting
                // preserves `parent`'s presence/value without inserting a new
                // guaranteed-invalid entry.
            }
            ResolvedCustom::Invalid => variables.set(name.clone(), None),
            ResolvedCustom::Value(value) => variables.set(name.clone(), Some(value)),
        }
    }
    variables
}

#[derive(Clone, Debug)]
enum ResolvedCustom {
    Inherit,
    Invalid,
    Value(Arc<str>),
}

struct Resolver<'a, 'd> {
    parent: &'a StyleVariables,
    declared: &'a HashMap<&'d str, CustomDeclared<'d>>,
    done: HashMap<&'d str, ResolvedCustom>,
    /// The properties being resolved, outermost first.
    stack: Vec<&'d str>,
    /// The places in `stack` of the cycle found (Blink's
    /// `CascadeResolver`): from the property a reference came back to, up
    /// to the one that made it. A property pushed after that, while the
    /// cycle's are still being resolved, isn't in it unless it refers
    /// back too.
    cycle_start: usize,
    cycle_end: usize,
}

impl<'a, 'd> Resolver<'a, 'd> {
    fn resolve(&mut self, name: &str) -> ResolvedCustom {
        let Some((&name, &declared)) = self.declared.get_key_value(name) else {
            return ResolvedCustom::Inherit;
        };
        let value = match declared {
            CustomDeclared::Initial => return ResolvedCustom::Invalid,
            CustomDeclared::Inherit
            | CustomDeclared::Unset
            | CustomDeclared::Revert
            | CustomDeclared::RevertLayer => {
                return ResolvedCustom::Inherit;
            }
            CustomDeclared::Value(value) => value,
        };
        if let Some(done) = self.done.get(name) {
            return done.clone();
        }
        if let Some(i) = self.stack.iter().position(|&n| n == name) {
            self.cycle_start = self.cycle_start.min(i);
            self.cycle_end = self.stack.len();
            return ResolvedCustom::Invalid;
        }
        let computed = if has_substitution(value) {
            // Where it goes on the stack.
            let depth = self.stack.len();
            self.stack.push(name);
            let substituted = substitute(value, &mut |n| match self.resolve(n) {
                ResolvedCustom::Inherit => self.parent.get(n).cloned(),
                ResolvedCustom::Invalid => None,
                ResolvedCustom::Value(v) => Some(v),
            });
            self.stack.pop();
            let in_cycle = (self.cycle_start..self.cycle_end).contains(&depth);
            if self.cycle_start >= self.stack.len() {
                self.cycle_start = usize::MAX;
                self.cycle_end = 0;
            }
            match substituted {
                _ if in_cycle => ResolvedCustom::Invalid,
                // A CSS-wide keyword alone, once substituted, is that
                // keyword (css-variables-2).
                Some(text) => {
                    let text = Arc::from(text);
                    match CustomDeclared::new(&text) {
                        CustomDeclared::Initial => ResolvedCustom::Invalid,
                        CustomDeclared::Inherit
                        | CustomDeclared::Unset
                        | CustomDeclared::Revert
                        | CustomDeclared::RevertLayer => ResolvedCustom::Inherit,
                        CustomDeclared::Value(_) => ResolvedCustom::Value(text),
                    }
                }
                None => ResolvedCustom::Invalid,
            }
        } else {
            ResolvedCustom::Value(value.clone())
        };
        self.done.insert(name, computed.clone());
        computed
    }
}

struct RollbackResolver<'a, 'd, P, C, F, G> {
    parent: &'a StyleVariables,
    candidates: &'a [(&'d Arc<str>, P, CustomDeclared<'d>)],
    spans: &'a rustc_hash::FxHashMap<&'d str, (usize, usize)>,
    next: &'a [usize],
    cutoff_for: &'a F,
    allows: &'a G,
    done: rustc_hash::FxHashMap<&'d str, ResolvedCustom>,
    stack: Vec<&'d str>,
    cycle_start: usize,
    cycle_end: usize,
    _cutoff: std::marker::PhantomData<C>,
}

impl<'a, 'd, P: Copy, C: Copy, F, G> RollbackResolver<'a, 'd, P, C, F, G>
where
    F: Fn(Option<C>, P, CssWideKeyword) -> C,
    G: Fn(C, P) -> bool,
{
    fn resolve(&mut self, name: &str) -> ResolvedCustom {
        let Some((&name, &(first, _))) = self.spans.get_key_value(name) else {
            return ResolvedCustom::Inherit;
        };
        if let Some(done) = self.done.get(name) {
            return done.clone();
        }
        if let Some(i) = self.stack.iter().position(|&n| n == name) {
            self.cycle_start = self.cycle_start.min(i);
            self.cycle_end = self.stack.len();
            return ResolvedCustom::Invalid;
        }
        let mut idx = first;
        let mut cutoff: Option<C> = None;
        let computed = loop {
            if idx == usize::MAX {
                break ResolvedCustom::Inherit;
            }
            let (_, priority, declared) = self.candidates[idx];
            idx = self.next[idx];
            if let Some(active) = cutoff
                && !(self.allows)(active, priority)
            {
                continue;
            }
            match declared {
                CustomDeclared::Initial => break ResolvedCustom::Invalid,
                CustomDeclared::Inherit | CustomDeclared::Unset => break ResolvedCustom::Inherit,
                CustomDeclared::Revert => {
                    cutoff = Some((self.cutoff_for)(cutoff, priority, CssWideKeyword::Revert));
                }
                CustomDeclared::RevertLayer => {
                    cutoff = Some((self.cutoff_for)(
                        cutoff,
                        priority,
                        CssWideKeyword::RevertLayer,
                    ));
                }
                CustomDeclared::Value(value) if !has_substitution(value) => {
                    break ResolvedCustom::Value(value.clone());
                }
                CustomDeclared::Value(value) => {
                    let depth = self.stack.len();
                    self.stack.push(name);
                    let substituted = substitute(value, &mut |n| match self.resolve(n) {
                        ResolvedCustom::Inherit => self.parent.get(n).cloned(),
                        ResolvedCustom::Invalid => None,
                        ResolvedCustom::Value(v) => Some(v),
                    });
                    self.stack.pop();
                    let in_cycle = (self.cycle_start..self.cycle_end).contains(&depth);
                    if self.cycle_start >= self.stack.len() {
                        self.cycle_start = usize::MAX;
                        self.cycle_end = 0;
                    }
                    if in_cycle {
                        break ResolvedCustom::Invalid;
                    }
                    let Some(text) = substituted else {
                        break ResolvedCustom::Invalid;
                    };
                    let text = Arc::from(text);
                    match CustomDeclared::new(&text) {
                        CustomDeclared::Initial => break ResolvedCustom::Invalid,
                        CustomDeclared::Inherit | CustomDeclared::Unset => {
                            break ResolvedCustom::Inherit;
                        }
                        CustomDeclared::Revert => {
                            cutoff =
                                Some((self.cutoff_for)(cutoff, priority, CssWideKeyword::Revert));
                        }
                        CustomDeclared::RevertLayer => {
                            cutoff = Some((self.cutoff_for)(
                                cutoff,
                                priority,
                                CssWideKeyword::RevertLayer,
                            ));
                        }
                        CustomDeclared::Value(_) => break ResolvedCustom::Value(text),
                    }
                }
            }
        };
        self.done.insert(name, computed.clone());
        computed
    }
}

/// Whether `css` may have a `var()` or an `env()`: a quick check before
/// tokenizing.
pub fn has_substitution(css: &str) -> bool {
    css.as_bytes().windows(4).any(|w| {
        w[3] == b'(' && (w[..3].eq_ignore_ascii_case(b"var") || w[..3].eq_ignore_ascii_case(b"env"))
    })
}
