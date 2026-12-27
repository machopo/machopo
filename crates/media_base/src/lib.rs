//! What more than one process works media out with (Chromium's `media/base/` and
//! `media/parsers/`): the renderer, which plays it (`media`), the browser, which
//! has the sound heard (`audio`), and the GPU process, which has the pictures
//! decoded (`viz`). It knows of no file or device, and only counts.
//!
//! - [`SincKernel`]: sound between two of its frames.
//! - [`Resampler`], [`to_stereo`]: sound at another rate, and as left and right.
//! - [`h264`], [`vp9`]: what a video says of its pictures, read by [`BitReader`].
//! - [`H264Stream`]: what a decoder is to have of H.264, packet by packet.
//! - [`ComingPictures`]: which packet a picture is of that comes out of a decoder.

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
mod channel_mixer;
mod coming_pictures;
pub mod h264;
mod h264_stream;
mod resampler;
mod sinc_kernel;
pub mod vp9;

pub use bit_reader::BitReader;
pub use channel_mixer::to_stereo;
pub use coming_pictures::ComingPictures;
pub use h264_stream::{H264Error, H264Rules, H264Step, H264Stream, MOST_BYTES_OF_SETS};
pub use resampler::Resampler;
pub use sinc_kernel::SincKernel;

/// The samples of a moment: left, right.
pub type StereoFrame = [f32; 2];
