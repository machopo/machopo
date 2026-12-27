//! A file's sound, between what takes the file apart and what decodes it.
//!
//! Its times are frames: a frame is a sample of every channel, counted from the
//! start of the track, at its sample rate.

use std::ops::Range;

use crate::Error;

/// How a track's sound is coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCodec {
    Mp3,
    Flac,
    Vorbis,
    Aac,
    /// It is decoded at 48,000 Hz.
    Opus,
    /// Samples as they are, little-endian: unsigned, signed, floating point.
    PcmU8,
    PcmS16,
    PcmS24,
    PcmS32,
    PcmF32,
    PcmF64,
    /// Samples of G.711's two laws.
    PcmAlaw,
    PcmMulaw,
}

impl AudioCodec {
    /// How long a sample is, if they are all as long.
    pub(crate) fn bytes_per_sample(self) -> Option<u64> {
        match self {
            Self::Mp3 | Self::Flac | Self::Vorbis | Self::Aac | Self::Opus => None,
            Self::PcmU8 | Self::PcmAlaw | Self::PcmMulaw => Some(1),
            Self::PcmS16 => Some(2),
            Self::PcmS24 => Some(3),
            Self::PcmS32 | Self::PcmF32 => Some(4),
            Self::PcmF64 => Some(8),
        }
    }
}

/// What a decoder has to know of a track (Chromium's
/// `media::AudioDecoderConfig`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioConfig {
    pub codec: AudioCodec,
    /// Not 0.
    pub sample_rate: u32,
    /// 1 to [`MAX_CHANNELS`](protocol::audio::MAX_CHANNELS).
    pub channels: u8,
    /// What the file has for the decoder before the first packet, in the form
    /// that the codec has: empty if it has no such.
    pub extra_data: Box<[u8]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioTrack {
    pub config: AudioConfig,
    /// How many frames it has: what the file says, or else a guess by its
    /// length. None if neither is to be had. What is played may be more or
    /// less.
    pub frames: Option<u64>,
}

/// A piece of a track, as the file has it (Chromium's `media::DecoderBuffer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioPacket {
    pub data: Box<[u8]>,
    /// The first frame of it that is played.
    pub start: u64,
    /// How many decoded frames before that one, and at the end, are only what
    /// the encoder needed: they aren't played.
    pub skip_start: u32,
    pub skip_end: u32,
}

impl AudioPacket {
    /// Which are played of the `len` samples, of `channels` channels, that it was
    /// decoded to.
    pub(crate) fn played(&self, len: usize, channels: usize) -> Range<usize> {
        let samples = |frames: u32| {
            usize::try_from(frames)
                .unwrap_or(usize::MAX)
                .saturating_mul(channels)
        };
        let end = len.saturating_sub(samples(self.skip_end));
        samples(self.skip_start).min(end)..end
    }
}

/// Decoded frames that follow each other.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioBuffer {
    /// The first one.
    pub start: u64,
    /// The channels' samples, frame by frame. The channels are in the order
    /// WAVE has them.
    pub samples: Vec<f32>,
}

/// Decodes a track (Chromium's `media::AudioDecoder`).
pub trait AudioDecoder: Send {
    /// Takes the next packet. One that is broken gives no sound, or what the decoder
    /// makes up for it, and the next ones do again. After an error the decoder is of
    /// no use.
    fn send(&mut self, packet: &AudioPacket) -> Result<(), Error>;

    /// What there is of the packets so far, without the frames that aren't
    /// played: a buffer at a time, until there is none.
    fn receive(&mut self) -> Result<Option<AudioBuffer>, Error>;

    /// How many frames of what it was sent are still to come: with the next packet, or
    /// once it is told that there is none.
    fn held(&self) -> u32 {
        0
    }

    /// Nothing follows what it was sent, and the next packet is from elsewhere: whether
    /// there is more to receive (Chromium's `DecoderBuffer::CreateEOSBuffer`).
    fn finish(&mut self) -> Result<bool, Error> {
        Ok(false)
    }

    /// What it was sent is forgotten: the next packet is from elsewhere.
    fn reset(&mut self);
}
