//! `layout`'s integration tests, one binary: a change in `layout` or below links this
//! once, not once per file, and a new test file joins it (a module here).

#![allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "tests"
)]

mod alt_text;
mod block;
mod calc;
mod caret;
mod contain;
mod direction;
mod fieldset;
mod flex;
mod float;
mod font_features;
mod font_selection;
mod font_service;
mod form_controls;
mod generated;
mod geometry;
mod grid;
mod images;
mod ink;
mod inline;
mod inline_block;
mod inner_text;
mod line_breaks;
mod line_clamp;
mod lists;
mod page;
mod platform_fonts;
mod position;
mod scroll_anchor;
mod shadow;
mod shaping;
mod stacking;
mod sticky;
mod svg;
mod symbols;
mod tables;
mod text_ink;
mod text_overflow;
mod text_rects;
mod text_words;
mod update;
