//! FFmpeg's decoders behind a safe API (Chromium's `//media/ffmpeg`, and what its
//! `FFmpegVideoDecoder` and `FFmpegAudioDecoder` do with a packet): a compressed
//! packet in, pictures or sound out. It knows no container, no web page and no
//! screen. VP9 and Opus are decoded by the FFmpeg that is linked, and on Linux H.264
//! and AAC, which are patented, by the one that is installed, if there is one.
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
#[cfg(windows)]
mod d3d12;
mod error;
mod ffi;
mod frame;
#[cfg(any(windows, target_os = "linux"))]
mod hardware;
#[cfg(target_os = "linux")]
mod libva;
mod memory;
#[cfg(target_os = "linux")]
mod system;
#[cfg(target_os = "linux")]
mod vaapi;
mod video;

#[cfg(target_os = "linux")]
pub use audio::has_aac;
pub use audio::{AudioCodec, AudioDecoder, AudioFrame};
#[cfg(windows)]
pub use d3d12::{D3d12VideoDecoder, D3d12VideoFrame, UnfinishedVideoFrame};
pub use error::Error;
#[cfg(any(windows, target_os = "linux"))]
pub use hardware::{IsForGpu, VisibleRect};
#[cfg(target_os = "linux")]
pub use libva::{CantOpen, VaDisplay, VideoCodec};
#[cfg(target_os = "linux")]
pub use system::{SystemH264Decoder, SystemVideoFrame, VaapiH264Decoder, VaapiH264Frame, load};
#[cfg(target_os = "linux")]
pub use vaapi::{Dmabuf, Nv12Memory, UnfinishedVideoFrame, VaapiVideoDecoder, VaapiVideoFrame};
pub use video::{ColorSpace, VideoDecoder, VideoFrame, VideoLimits, VideoPlane};
