//! What both the renderer's playback (`media`) and the browser's sound output
//! (`audio`) work samples out with (Chromium's `media/base/`). It knows of no
//! file, stream or device, and only counts.
//!
//! - [`SincKernel`]: sound between two of its frames.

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

mod sinc_kernel;

pub use sinc_kernel::SincKernel;
