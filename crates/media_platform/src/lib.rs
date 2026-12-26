//! The decoders of AAC that the system has, behind a safe API (what Chromium's
//! `media::AudioToolboxAudioDecoder` is on macOS): a packet in, sound out. It
//! knows no container and no web page.
//!
//! `unsafe` is allowed here: the decoders are the system's, and speak C.
//! Whatever a caller does with this crate, and whatever the packets hold, there
//! is no undefined behaviour as long as the system keeps its own word;
//! `soundness.md` says what that takes. A bug of the system's own is the
//! renderer's sandbox's to hold.
//!
//! There is only macOS's so far: elsewhere this crate is empty.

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

#[cfg(target_os = "macos")]
mod aac;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod sbr;

#[cfg(target_os = "macos")]
pub use aac::{AacFormat, AacKind, Error};
#[cfg(target_os = "macos")]
pub use macos::{AacDecoder, load};
