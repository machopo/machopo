//! What more than one process works media out with (Chromium's `media/base/` and
//! `media/parsers/`): the renderer, which plays it (`media`), the browser, which
//! has the sound heard (`audio`), and the GPU process, which has the pictures
//! decoded (`viz`). It knows of no file or device, and only counts.
//!
//! - [`SincKernel`]: sound between two of its frames.
//! - [`h264`], [`vp9`]: what a video says of its pictures, read by [`BitReader`].

#![warn(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unreachable
)]
#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::unreachable,
        reason = "tests"
    )
)]

mod bit_reader;
pub mod h264;
mod sinc_kernel;
pub mod vp9;

pub use bit_reader::BitReader;
pub use sinc_kernel::SincKernel;
