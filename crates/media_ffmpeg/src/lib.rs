//! FFmpeg's H.264, VP9, AAC and Opus decoders behind a safe API (Chromium's
//! `//media/ffmpeg`, and what its `FFmpegVideoDecoder` and
//! `FFmpegAudioDecoder` do with a packet): a compressed packet in, pictures
//! or sound out. It knows no container, no web page and no screen.
//!
//! `unsafe` is allowed here: FFmpeg is C. Whatever a caller does with this
//! crate, and whatever the packets hold, there is no undefined behaviour as
//! long as FFmpeg keeps its own word; `soundness.md` says what that takes. A
//! bug of FFmpeg's own is the renderer's sandbox's to hold.

#![allow(
    unsafe_code,
    reason = "FFmpeg is C: its calls and its memory are kept in this crate (see soundness.md)"
)]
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

mod audio;
mod context;
mod error;
mod ffi;
mod frame;
mod memory;
mod video;

pub use audio::{AudioCodec, AudioDecoder, AudioFrame};
pub use error::Error;
pub use video::{ColorSpace, VideoCodec, VideoDecoder, VideoFrame, VideoLimits, VideoPlane};
