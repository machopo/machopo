//! What plays a media element's file (Chromium's `media/filters/` and
//! `media/renderers/`): it reads the file, takes it apart, decodes it, and
//! knows nothing of elements, documents or requests. Each part is behind an
//! interface, so that another file format or decoder takes one's place alone.
//!
//! - [`DataSource`]: where a file's bytes come from.
//! - [`Demuxer`]: takes a file apart into packets. [`open`] finds out what a
//!   file is.
//! - [`AudioDecoder`]: turns packets into samples. [`audio_decoder`] makes the
//!   one for a codec.
//! - [`AudioSink`]: where the sound goes, and what says when it is heard.
//! - [`Player`]: plays a file: has it read and decoded ahead, gives its sink
//!   what that asks for, and knows where it is.
//! - [`mime`]: which types can be played, for `canPlayType()`.
//!
//! Reading blocks: a source waits for bytes that haven't come. So a player does
//! it on a thread of its own ([`MediaThreads`]).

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
mod audio_clock;
mod audio_sink;
mod data_source;
mod decoded_audio;
mod media_threads;
pub mod mime;
mod player;
mod symphonia_decoder;
mod symphonia_demuxer;
mod track_reader;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

pub use audio::{AudioBuffer, AudioCodec, AudioConfig, AudioDecoder, AudioTrack, Demuxer, Packet};
pub use audio_sink::{AudioEvent, AudioSink, AudioSinkFactory, AudioSource, Rendered};
pub use data_source::{DataSource, ReadError};
pub use media_threads::{MAX_MEDIA_THREADS, MediaThreads};
pub use player::{Player, PlayerClient, PlayerEvent, Preload, Ready};

/// Why a file can't be played, or no further.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Its bytes don't come any more.
    Read(ReadError),
    /// It is nothing that can be played.
    NotSupported,
    /// It is broken.
    Malformed,
}

/// Finds out what file `source` has, by what is in it, and reads as far as its
/// first sound.
pub fn open(source: Arc<dyn DataSource>) -> Result<Box<dyn Demuxer>, Error> {
    let demuxer = or_malformed(|| symphonia_demuxer::SymphoniaDemuxer::open(source))?;
    Ok(Box::new(demuxer))
}

/// A decoder of tracks like `config`.
pub fn audio_decoder(config: AudioConfig) -> Result<Box<dyn AudioDecoder>, Error> {
    Ok(Box::new(symphonia_decoder::SymphoniaDecoder::new(config)?))
}

/// Runs `call`, into code of others that reads what is in a file. One that is
/// made to can have it panic, which is the file's fault, then, and not to take
/// the page down. (That needs the workspace to unwind on panics.) What it was
/// called on isn't to be used after.
fn or_malformed<T>(call: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    catch_unwind(AssertUnwindSafe(call)).unwrap_or(Err(Error::Malformed))
}
