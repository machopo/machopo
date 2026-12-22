//! `media_ffmpeg`'s integration tests, one binary, as every crate's: a new
//! test file joins it (a module here) instead of being a binary of its own.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "tests"
)]

mod bad_data;
mod clip;
mod decode;
mod decoder_fuzz;
mod h264_fields;
mod release;
mod use_of_it;
