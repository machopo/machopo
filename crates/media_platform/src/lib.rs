//! The system's own decoders, behind a safe API: of AAC (what Chromium's
//! `media::AudioToolboxAudioDecoder` is on macOS, and
//! `media::MediaFoundationAudioDecoder` on Windows), and on Windows of H.264, by the CPU
//! or by the GPU. A packet in, sound or a picture out. It knows no container and no web
//! page.
//!
//! `unsafe` is allowed here: the decoders are the system's, and speak C.
//! Whatever a caller does with this crate, and whatever the packets hold, there
//! is no undefined behaviour as long as the system keeps its own word;
//! `soundness.md` says what that takes. A bug of the system's own is the
//! sandbox's to hold: the renderer's, or the GPU process' where that decodes.
//!
//! There are macOS's and Windows' so far: elsewhere this crate is empty.

#![allow(
    unsafe_code,
    reason = "the system's decoders speak C: their calls and what they write are kept in this crate (see soundness.md)"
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

#[cfg(any(target_os = "macos", windows))]
mod aac;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod sbr;
#[cfg(windows)]
mod windows;

#[cfg(any(target_os = "macos", windows))]
pub use aac::{AacFormat, AacKind, Error};
#[cfg(target_os = "macos")]
pub use macos::{AacDecoder, has_aac, load};
#[cfg(windows)]
pub use windows::{
    AacDecoder, D3d11Device, D3d11H264Decoder, D3d11Picture, GpuError, H264Decoder,
    UnfinishedPicture, VideoFrame, has_aac, has_h264, load,
};
