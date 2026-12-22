//! Sound output, in the browser process (Chromium's `media/audio/` and
//! `services/audio/`): every renderer's streams, each at its own rate and
//! with its own channels, mixed into what the output device plays.
//!
//! - [`AudioOutputDevice`]: what the browser has: the thread that mixes. An
//!   [`AudioClient`] is a renderer to it, whose requests it takes.
//! - [`AudioManager`]: opens the [`AudioDevice`] the mixed sound comes out
//!   of. [`CpalAudioManager`] opens the system's, [`FakeAudioManager`] ones
//!   that nobody hears.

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

mod channel_mixer;
mod cpal_device;
mod device;
mod mixer;
mod output_device;
mod output_stream;
mod resampler;
mod ring;

pub use cpal_device::CpalAudioManager;
pub use device::{AudioDevice, AudioManager, FakeAudioManager};
pub use mixer::{BadAudioRequest, MAX_PLAYING_OF_CLIENT};
pub use output_device::{AudioClient, AudioOutputDevice};

/// The samples of a moment: left, right. What a stream has more or fewer
/// channels than is mixed to these as it comes in, so the rest is done for
/// two of them, whatever the stream has.
pub type StereoFrame = [f32; 2];

/// A renderer process, as the browser numbers them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClientId(pub u64);
