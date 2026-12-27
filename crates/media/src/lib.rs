//! What plays a media element's file (Chromium's `media/filters/` and
//! `media/renderers/`): it reads the file, takes it apart, decodes it, and
//! knows nothing of elements, documents or requests. Each part is behind an
//! interface, so that another file format or decoder takes one's place alone.
//!
//! - [`DataSource`]: where a file's bytes come from. [`Download`] is one that is
//!   downloaded as far as it is needed, by requests that others send.
//! - [`Demuxer`]: takes a file apart into packets. [`open`] finds out what a
//!   file is.
//! - [`AudioDecoder`]: turns packets into samples. [`audio_decoder`] makes the
//!   one for a codec.
//! - [`VideoDecoder`]: turns packets into pictures. [`video_decoder`] makes one
//!   that does so in this process, a [`VideoDecoderFactory`] those of others.
//! - [`AudioSink`]: where the sound goes, and what says when it is heard.
//! - [`VideoSink`]: where the pictures go, which are told ahead when each is seen.
//! - [`Player`]: plays a file: has it read and decoded ahead, gives its sinks
//!   what they need, and knows where it is.
//! - [`ChunkDemuxer`]: what a player plays instead of a file, if a page gives it
//!   piece by piece.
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

mod aac;
mod adts;
mod audio;
mod audio_clock;
mod audio_converter;
mod audio_renderer_algorithm;
mod audio_sink;
mod bytes;
mod chunk_demuxer;
mod data_source;
mod decoded_audio;
mod demuxer;
mod download;
mod ebml;
mod ffmpeg_audio_decoder;
mod ffmpeg_video_decoder;
mod fields;
mod file_cache;
mod frame_processor;
mod h264;
mod id3;
mod media_threads;
pub mod mime;
mod mp3_frame;
mod mp4_box;
mod mp4_demuxer;
mod mp4_samples;
mod mp4_stream_parser;
mod mp4_track;
mod mp4_walk;
mod mpeg_audio_demuxer;
mod ogg;
mod opus;
mod packet_times;
mod places;
#[cfg(any(target_os = "macos", windows))]
mod platform_audio_decoder;
#[cfg(any(target_os = "linux", windows))]
mod platform_video_decoder;
mod player;
mod source_buffer_stream;
mod stream_parser;
mod supported_types;
mod symphonia_decoder;
mod symphonia_demuxer;
mod track_reader;
mod video;
mod video_decoder;
mod video_frame;
mod video_image;
mod video_planes;
mod video_renderer_algorithm;
mod video_sink;
mod vorbis;
mod vp9;
mod webm_demuxer;
mod webm_stream_parser;
mod webm_track;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

pub use audio::{AudioBuffer, AudioCodec, AudioConfig, AudioDecoder, AudioPacket, AudioTrack};
pub use audio_sink::{AudioEvent, AudioSink, AudioSinkFactory, AudioSource, Rendered};
use bytes::Bytes;
pub use chunk_demuxer::{AddError, ChunkDemuxer, SourceBufferState};
pub use data_source::{DataSource, Jumps, ReadError};
pub use demuxer::{Demuxer, Packet, Sought, Tracks};
pub use download::{Download, DownloadClient, DownloadEvent, FileInfo, Ranges};
use ffmpeg_audio_decoder::FfmpegAudioDecoder;
use ffmpeg_video_decoder::FfmpegVideoDecoder;
pub use file_cache::MAX_KEPT;
pub use frame_processor::AppendMode;
pub use media_threads::{MAX_MEDIA_THREADS, MediaThreads};
use mp4_demuxer::Mp4Demuxer;
use mpeg_audio_demuxer::MpegAudioDemuxer;
#[cfg(any(target_os = "macos", windows))]
use platform_audio_decoder::PlatformAudioDecoder;
#[cfg(any(target_os = "linux", windows))]
use platform_video_decoder::PlatformVideoDecoder;
use symphonia_decoder::SymphoniaDecoder;
use symphonia_demuxer::{Format, SymphoniaDemuxer};
use webm_demuxer::WebmDemuxer;

pub use gfx::VideoRotation;
pub use player::{Player, PlayerClient, PlayerEvent, Preload, Ready, SeenPicture};
pub use supported_types::Decoders;
pub use video::{VideoCodec, VideoConfig, VideoInfo, VideoPacket};
pub use video_decoder::{
    NoDecoder, OwnVideoDecoders, Received, Sent, VideoDecoder, VideoDecoderError,
    VideoDecoderFactory, Wake,
};
pub use video_frame::{DecodedInfo, PictureOnGpu, VideoFrame, VideoPixels};
pub use video_planes::{PictureInMemory, VideoPlane};
pub use video_renderer_algorithm::PlaybackQuality;
pub use video_sink::{VideoEvent, VideoOutput, VideoSink, VideoSinkFactory, VideoSource};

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

/// Finds out what file `source` has, by what is in it, and reads as far as the
/// first of its `tracks`.
pub fn open(source: Arc<dyn DataSource>, tracks: Tracks) -> Result<Box<dyn Demuxer>, Error> {
    let mut bytes = Bytes::new(source);
    let start = id3::skip(&mut bytes).map_err(Error::Read)?;
    let head = bytes.at(start, 8).map_err(Error::Read)?;
    if head.get(4..) == Some(b"ftyp") {
        return Ok(Box::new(Mp4Demuxer::open(bytes, start, tracks)?));
    }
    Ok(match head.get(..4).unwrap_or_default() {
        b"\x1a\x45\xdf\xa3" => Box::new(WebmDemuxer::open(bytes, start, tracks)?),
        b"RIFF" => Box::new(SymphoniaDemuxer::open(bytes, start, Format::Wav)?),
        b"fLaC" => Box::new(SymphoniaDemuxer::open(bytes, start, Format::Flac)?),
        b"OggS" => {
            if tracks == Tracks::SoundAndPictures && ogg::has_pictures(&mut bytes, start)? {
                return Err(Error::NotSupported);
            }
            Box::new(SymphoniaDemuxer::open(bytes, start, Format::Ogg)?)
        }
        // It has nothing to know one by: whether it is one shows as its first
        // frames are looked for.
        _ => Box::new(MpegAudioDemuxer::open(bytes, start)?),
    })
}

/// A decoder of tracks like `config`.
pub fn audio_decoder(config: &AudioConfig) -> Result<Box<dyn AudioDecoder>, Error> {
    Ok(match config.codec {
        #[cfg(any(target_os = "macos", windows))]
        AudioCodec::Aac => Box::new(PlatformAudioDecoder::new(config)?),
        #[cfg(not(any(target_os = "macos", windows)))]
        AudioCodec::Aac => Box::new(FfmpegAudioDecoder::new(config)?),
        AudioCodec::Opus => Box::new(FfmpegAudioDecoder::new(config)?),
        _ => Box::new(or_malformed(|| SymphoniaDecoder::new(config))?),
    })
}

/// A decoder of tracks like `config`, in this process.
pub fn video_decoder(config: &VideoConfig) -> Result<Box<dyn VideoDecoder>, Error> {
    if !Decoders::of_this_process().can_decode_pictures(config.codec) {
        return Err(Error::NotSupported);
    }
    #[cfg(any(target_os = "linux", windows))]
    if config.codec == VideoCodec::H264 {
        return Ok(Box::new(PlatformVideoDecoder::new(config)?));
    }
    ffmpeg_video_decoder(config)
}

/// The same by our own FFmpeg, though it isn't to be used for that where the system has a
/// decoder: tests see by it what the others are to make of a file.
#[doc(hidden)]
pub fn ffmpeg_video_decoder(config: &VideoConfig) -> Result<Box<dyn VideoDecoder>, Error> {
    Ok(Box::new(FfmpegVideoDecoder::new(config)?))
}

/// Runs `call`, into code of others that reads what is in a file. One that is
/// made to can have it panic, which is the file's fault, then, and not to take
/// the page down. (That needs the workspace to unwind on panics.) What it was
/// called on isn't to be used after.
fn or_malformed<T>(call: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    catch_unwind(AssertUnwindSafe(call)).unwrap_or(Err(Error::Malformed))
}
