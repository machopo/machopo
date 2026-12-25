//! Tracks decoded by FFmpeg (Chromium's `media::FFmpegAudioDecoder`): the codecs
//! that Symphonia doesn't have, or not all of.

use media_ffmpeg::{
    AudioCodec as Codec, AudioDecoder as Decoder, AudioFrame, Error as FfmpegError,
};

use crate::audio::{AudioBuffer, AudioCodec, AudioConfig, AudioDecoder, AudioPacket};
use crate::{Error, opus};

pub(crate) struct FfmpegAudioDecoder {
    decoder: Decoder,
    config: AudioConfig,
    /// How many frames of what it was sent the decoder has kept so far: they
    /// come before those of the next packet.
    held: u32,
    decoded: Option<AudioBuffer>,
}

/// A decoder of tracks like `config`, that has decoded nothing.
fn open(config: &AudioConfig) -> Result<Decoder, Error> {
    let codec = match config.codec {
        AudioCodec::Aac => Codec::Aac,
        AudioCodec::Opus => Codec::Opus,
        AudioCodec::Mp3
        | AudioCodec::Flac
        | AudioCodec::Vorbis
        | AudioCodec::PcmU8
        | AudioCodec::PcmS16
        | AudioCodec::PcmS24
        | AudioCodec::PcmS32
        | AudioCodec::PcmF32
        | AudioCodec::PcmF64
        | AudioCodec::PcmAlaw
        | AudioCodec::PcmMulaw => return Err(Error::NotSupported),
    };
    Decoder::new(codec, &config.extra_data).map_err(|_| Error::NotSupported)
}

impl FfmpegAudioDecoder {
    pub(crate) fn new(config: &AudioConfig) -> Result<Self, Error> {
        Ok(Self {
            decoder: open(config)?,
            config: config.clone(),
            held: 0,
            decoded: None,
        })
    }

    /// `frame`, which came for `packet`, without the frames that aren't played.
    fn played(&mut self, frame: &AudioFrame, packet: &AudioPacket) -> Result<(), Error> {
        let count = usize::from(self.config.channels);
        // Of AAC it may only be known that there are two if one has what they are made
        // from. If it doesn't, both are that one.
        let is_one_for_both = frame.channels() == 1 && count == 2;
        if frame.channels() != count && !is_one_for_both
            || frame.sample_rate() != self.config.sample_rate
        {
            return Err(Error::Malformed);
        }
        let short = |frames: usize| u32::try_from(frames).unwrap_or(u32::MAX);
        let came = short(frame.len());
        let sent = match self.config.codec {
            AudioCodec::Opus => opus::frames(&packet.data).unwrap_or(came),
            _ => came,
        };
        let held = self.held;
        self.held = held.saturating_add(sent).saturating_sub(came);

        // Those that were held are of the packet before, whose end isn't left
        // out where this one's start is played.
        let (start, before) = if packet.skip_start > 0 {
            (packet.start, packet.skip_start.saturating_add(held))
        } else {
            let start = packet.start.saturating_sub(u64::from(held));
            let short_of = u64::from(held).saturating_sub(packet.start);
            (start, u32::try_from(short_of).unwrap_or(u32::MAX))
        };
        let after = packet.skip_end.saturating_sub(self.held);
        let played = before..came.saturating_sub(after);
        let played = played.start as usize..played.end as usize;

        let mut samples = Vec::with_capacity(played.len().saturating_mul(count));
        let channels: Vec<_> = (0..count)
            .map(|channel| if is_one_for_both { 0 } else { channel })
            .filter_map(|channel| frame.samples(channel)?.get(played.clone()))
            .collect();
        for at in 0..played.len() {
            samples.extend(channels.iter().filter_map(|channel| channel.get(at)));
        }
        if !samples.is_empty() {
            self.decoded = Some(AudioBuffer { start, samples });
        }
        Ok(())
    }
}

/// What a packet of AAC is decoded to. Its header may say of it only what a
/// decoder of the first kind of AAC makes of it, at half the rate or in one
/// channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AacForm {
    pub(crate) sample_rate: u32,
    pub(crate) channels: u8,
    /// How many frames.
    pub(crate) frames: u32,
}

impl AacForm {
    /// Of `packet`, of a track with `extra_data`; none if it is broken.
    pub(crate) fn of(extra_data: &[u8], packet: &[u8]) -> Option<Self> {
        let mut decoder = Decoder::new(Codec::Aac, extra_data).ok()?;
        decoder.send(packet, 0).ok()?;
        let frame = decoder.receive().ok()??;
        Some(Self {
            sample_rate: frame.sample_rate(),
            channels: u8::try_from(frame.channels()).ok()?,
            frames: u32::try_from(frame.len()).ok()?,
        })
    }
}

impl AudioDecoder for FfmpegAudioDecoder {
    fn send(&mut self, packet: &AudioPacket) -> Result<(), Error> {
        // It gives a frame for a packet, at once.
        let frame = self
            .decoder
            .send(&packet.data, 0)
            .and_then(|()| self.decoder.receive());
        match frame {
            Ok(Some(frame)) => self.played(&frame, packet),
            Ok(None) | Err(FfmpegError::InvalidData) => Ok(()),
            Err(_) => Err(Error::Malformed),
        }
    }

    fn receive(&mut self) -> Result<Option<AudioBuffer>, Error> {
        Ok(self.decoded.take())
    }

    fn reset(&mut self) {
        // Its own way to start anew leaves some of the sound of HE-AAC, which is
        // heard then at the start of the file.
        match open(&self.config) {
            Ok(decoder) => self.decoder = decoder,
            Err(_) => self.decoder.flush(),
        }
        self.held = 0;
        self.decoded = None;
    }
}
