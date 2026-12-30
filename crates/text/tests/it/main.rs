#![allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "tests"
)]

mod analysis;
mod font_service;
mod fonts;
mod han_fonts;
mod line;
mod shape_cache;
mod shape_fonts;
mod shape_read;
mod shape_records;
mod shape_stretch;
mod shape_words;
mod shape_words_space;
mod shaping_golden;
