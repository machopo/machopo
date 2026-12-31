//! XPath 1.0 (<https://www.w3.org/TR/1999/REC-xpath-19991116/>), what of it
//! needs no DOM: a string parsed to an `Expression` and simplified (Blink's
//! `xpath::Parser`, `xpath::Expression` and `Step::Optimize`), and the rules
//! for its numbers and strings (`xpath::Value`, `xpath_functions.cc`). What
//! walks a tree is its user's (`dom_api`).

#![forbid(unsafe_code)]
#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "tests"
    )
)]

mod expression;
mod lexer;
mod parser;
mod value;

pub use expression::{
    Arithmetic, Axis, Comparison, Expr, ExprId, Expression, Function, NameTest, NodeTest,
    Predicate, PredicateTest, Start, Step, Type,
};
pub use parser::{MAX_DEPTH, SyntaxError};
pub use value::{
    is_language, is_space, normalize_space, number_from_str, number_to_string, round, substring,
    substring_after, substring_before, translate,
};
