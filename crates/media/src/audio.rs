//! A file's sound, between what takes the file apart and what decodes it.
//!
//! A moment is a frame: a sample of every channel, counted from the start of
//! the track, at its sample rate.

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
pub struct Packet {
    pub data: Box<[u8]>,
    /// The first frame of it that is played.
    pub start: u64,
    /// How many decoded frames before that one, and at the end, are only what
    /// the encoder needed: they aren't played.
    pub skip_start: u32,
    pub skip_end: u32,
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

/// How well a [`Demuxer`] found a moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sought {
    Exactly,
    /// It is about there: the file doesn't say where its moments are. What
    /// follows has its times counted from there, and what is sought from now on
    /// is found by them as long as it was gone through since.
    About,
}

/// Takes a file apart (Chromium's `media::Demuxer`).
pub trait Demuxer: Send {
    /// The track that is played.
    fn audio(&self) -> &AudioTrack;

    /// The track's next packet; none at its end. A file that is cut short ends
    /// where it is cut. After an error there is nothing more.
    fn next_packet(&mut self) -> Result<Option<Packet>, Error>;

    /// The next packet is one so far before frame `to` that a decoder that was
    /// [reset](AudioDecoder::reset) has all from `to` on as it is. If the track
    /// ends before that, there may be some of its end, or none.
    fn seek(&mut self, to: u64) -> Result<Sought, Error>;

    /// The next packet's first frame, and the byte of the file where it is; none
    /// if a seek back to it needs the start of the file too.
    fn place(&self) -> Option<(u64, u64)> {
        None
    }
}

/// Decodes a track (Chromium's `media::AudioDecoder`).
pub trait AudioDecoder: Send {
    /// Takes the next packet. One that is broken gives no sound, and the next
    /// ones do again. After an error the decoder is of no use.
    fn send(&mut self, packet: &Packet) -> Result<(), Error>;

    /// What there is of the packets so far, without the frames that aren't
    /// played: a buffer at a time, until there is none.
    fn receive(&mut self) -> Result<Option<AudioBuffer>, Error>;

    /// What it was sent is forgotten: the next packet is from elsewhere.
    fn reset(&mut self);
}
