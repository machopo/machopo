//! Tracks decoded by Symphonia.

use symphonia::core::audio::Channels;
use symphonia::core::codecs::audio::{
    AudioCodecId, AudioCodecParameters, AudioDecoder as Decoder, AudioDecoderOptions, well_known,
};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::packet::PacketBuilder;
use symphonia::core::units::{Duration, Timestamp};

use crate::audio::{AudioBuffer, AudioCodec, AudioConfig, AudioDecoder, AudioPacket};
use crate::{Error, or_malformed};

/// Its names for them: of some it knows the files only.
const CODECS: &[(AudioCodec, AudioCodecId)] = &[
    (AudioCodec::Mp3, well_known::CODEC_ID_MP3),
    (AudioCodec::Flac, well_known::CODEC_ID_FLAC),
    (AudioCodec::Vorbis, well_known::CODEC_ID_VORBIS),
    (AudioCodec::Opus, well_known::CODEC_ID_OPUS),
    (AudioCodec::PcmU8, well_known::CODEC_ID_PCM_U8),
    (AudioCodec::PcmS16, well_known::CODEC_ID_PCM_S16LE),
    (AudioCodec::PcmS24, well_known::CODEC_ID_PCM_S24LE),
    (AudioCodec::PcmS32, well_known::CODEC_ID_PCM_S32LE),
    (AudioCodec::PcmF32, well_known::CODEC_ID_PCM_F32LE),
    (AudioCodec::PcmF64, well_known::CODEC_ID_PCM_F64LE),
    (AudioCodec::PcmAlaw, well_known::CODEC_ID_PCM_ALAW),
    (AudioCodec::PcmMulaw, well_known::CODEC_ID_PCM_MULAW),
];

pub(crate) fn codec_of(id: AudioCodecId) -> Option<AudioCodec> {
    CODECS
        .iter()
        .find(|(_, known)| *known == id)
        .map(|(codec, _)| *codec)
}

pub(crate) struct SymphoniaDecoder {
    decoder: Box<dyn Decoder>,
    sample_rate: u32,
    channels: usize,
    decoded: Option<AudioBuffer>,
}

impl SymphoniaDecoder {
    pub(crate) fn new(config: &AudioConfig) -> Result<Self, Error> {
        let (_, id) = CODECS
            .iter()
            .find(|(codec, _)| *codec == config.codec)
            .ok_or(Error::NotSupported)?;
        let mut params = AudioCodecParameters::new();
        params
            .for_codec(*id)
            .with_sample_rate(config.sample_rate)
            .with_channels(Channels::Discrete(u16::from(config.channels)))
            .with_extra_data(config.extra_data.clone());
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .map_err(|_| Error::NotSupported)?;
        Ok(Self {
            decoder,
            sample_rate: config.sample_rate,
            channels: usize::from(config.channels),
            decoded: None,
        })
    }
}

impl SymphoniaDecoder {
    fn decode(&mut self, packet: &AudioPacket) -> Result<(), Error> {
        // It needs the bytes alone: the frames that aren't played are left out
        // here, for every codec alike.
        let bytes = PacketBuilder::new()
            .track_id(0)
            .pts(Timestamp::ZERO)
            .dur(Duration::ZERO)
            .data_by_ref(&packet.data)
            .build_packet_ref();
        let decoded = match self.decoder.decode_ref(&bytes) {
            Ok(decoded) => decoded,
            Err(SymphoniaError::DecodeError(_) | SymphoniaError::IoError(_)) => return Ok(()),
            Err(_) => return Err(Error::Malformed),
        };
        let channels = self.channels;
        if decoded.is_empty() {
            return Ok(());
        }
        // An MP4 file may say of MP3 that it has two channels, whatever it has: both
        // are the one that there is, then.
        let is_one_for_both = decoded.num_planes() == 1 && channels == 2;
        if decoded.num_planes() != channels && !is_one_for_both
            || decoded.spec().rate() != self.sample_rate
        {
            return Err(Error::Malformed);
        }
        let mut samples = Vec::new();
        decoded.copy_to_vec_interleaved::<f32>(&mut samples);
        if is_one_for_both {
            samples = samples.into_iter().flat_map(|sample| [sample; 2]).collect();
        }
        let skipped = |frames: u32| {
            usize::try_from(frames)
                .unwrap_or(usize::MAX)
                .saturating_mul(channels)
        };
        samples.truncate(samples.len().saturating_sub(skipped(packet.skip_end)));
        samples.drain(..skipped(packet.skip_start).min(samples.len()));
        if !samples.is_empty() {
            self.decoded = Some(AudioBuffer {
                start: packet.start,
                samples,
            });
        }
        Ok(())
    }
}

impl AudioDecoder for SymphoniaDecoder {
    fn send(&mut self, packet: &AudioPacket) -> Result<(), Error> {
        or_malformed(|| self.decode(packet))
    }

    fn receive(&mut self) -> Result<Option<AudioBuffer>, Error> {
        Ok(self.decoded.take())
    }

    fn reset(&mut self) {
        self.decoder.reset();
        self.decoded = None;
    }
}
