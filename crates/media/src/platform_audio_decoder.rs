//! AAC decoded by the system (Chromium's `media::AudioToolboxAudioDecoder` and
//! `media::MediaFoundationAudioDecoder`).
//!
//! The system's decoder isn't given what a file has for it, but what was understood
//! of that, and it decodes to what it is told to. So a sound is known here before it
//! is decoded, where FFmpeg finds out as it goes.

use media_platform::{AacDecoder, AacFormat, AacKind};

use crate::Error;
use crate::aac::{AacForm, SpecificConfig};
use crate::audio::{AudioBuffer, AudioConfig, AudioDecoder, AudioPacket};

pub(crate) struct PlatformAudioDecoder {
    decoder: AacDecoder,
    track: Track,
    /// The packet that it was sent last, without its data: Windows' decoder gives the
    /// sound of one as it is sent the next.
    #[cfg(windows)]
    late: Option<AudioPacket>,
    decoded: Option<AudioBuffer>,
}

/// How what is decoded is a track's sound.
#[derive(Clone, Copy)]
struct Track {
    /// How many it decodes to.
    channels: usize,
    /// The track has two channels, and both are the one that there is.
    is_one_for_both: bool,
    /// It decodes to what the track is said to be. If not, no packet is of use.
    is_as_said: bool,
}

impl Track {
    /// The sound of `packet`, which the system has as `samples`, if any of it is played.
    fn played(
        self,
        samples: Result<&[f32], media_platform::Error>,
        packet: &AudioPacket,
    ) -> Result<Option<AudioBuffer>, Error> {
        let samples = match samples {
            Ok(samples) if self.is_as_said => samples,
            // A broken one gives no sound.
            Err(media_platform::Error::InvalidData) => return Ok(None),
            Ok(_) | Err(media_platform::Error::NotSupported) => return Err(Error::Malformed),
        };
        let played = &samples[packet.played(samples.len(), self.channels)];
        Ok((!played.is_empty()).then(|| AudioBuffer {
            start: packet.start,
            samples: if self.is_one_for_both {
                played.iter().flat_map(|sample| [*sample; 2]).collect()
            } else {
                played.to_vec()
            },
        }))
    }
}

impl PlatformAudioDecoder {
    pub(crate) fn new(config: &AudioConfig) -> Result<Self, Error> {
        let specific = supported(&config.extra_data).ok_or(Error::NotSupported)?;
        // The rate says whether it has the upper half, as the file or its packets
        // showed. Two channels where there is one may be made from it: if they aren't,
        // the decoder has it for both.
        let has_sbr = config.sample_rate == specific.lower.saturating_mul(2);
        let kind = match (has_sbr, specific.channels, config.channels) {
            (false, ..) => AacKind::LowComplexity,
            (true, 1, 2) => AacKind::HighEfficiencyV2,
            (true, ..) => AacKind::HighEfficiency,
        };
        let format = format(&specific, kind);
        let channels = format.channels().ok_or(Error::NotSupported)?;
        let wanted = usize::from(config.channels);
        let is_one_for_both = channels == 1 && wanted == 2;
        Ok(Self {
            decoder: AacDecoder::new(format).map_err(|_| Error::NotSupported)?,
            track: Track {
                channels,
                is_one_for_both,
                is_as_said: format.sample_rate() == config.sample_rate
                    && (channels == wanted || is_one_for_both),
            },
            #[cfg(windows)]
            late: None,
            decoded: None,
        })
    }
}

/// What `extra_data` says of a sound, if the system decodes such: low complexity, in
/// frames of 1,024, with or without what later kinds add.
fn supported(extra_data: &[u8]) -> Option<SpecificConfig> {
    const LOW_COMPLEXITY: u32 = 2;
    SpecificConfig::parse(extra_data)
        .filter(|config| config.kind == LOW_COMPLEXITY && !config.has_short_frames)
}

fn format(config: &SpecificConfig, kind: AacKind) -> AacFormat {
    AacFormat {
        kind,
        core_rate: config.lower,
        arrangement: config.arrangement,
    }
}

impl AacForm {
    /// Of `packet`, of a track with `extra_data`; none if it is broken.
    pub(crate) fn of(extra_data: &[u8], packet: &[u8]) -> Option<Self> {
        let config = supported(extra_data)?;
        let has_no_more = config.whole.is_some_and(|whole| whole <= config.lower);
        let kind = match config.whole {
            Some(_) if !has_no_more => AacKind::HighEfficiency,
            _ => AacKind::LowComplexity,
        };
        let said = format(&config, kind);
        let decoder = if cfg!(target_os = "macos") && has_no_more {
            // The upper half would be of no use at the lower one's rate. Windows' decoder
            // has it wherever it is.
            let mut decoder = AacDecoder::new(said).ok()?;
            decoder.decode(packet).ok()?;
            decoder
        } else {
            AacDecoder::of_packet(said, packet).ok()?
        };
        let format = decoder.format();
        Some(Self {
            sample_rate: format.sample_rate(),
            channels: u8::try_from(format.channels()?).ok()?,
            frames: u32::try_from(format.frames()).ok()?,
        })
    }
}

impl AudioDecoder for PlatformAudioDecoder {
    #[cfg(target_os = "macos")]
    fn send(&mut self, packet: &AudioPacket) -> Result<(), Error> {
        let samples = self.decoder.decode(&packet.data);
        self.decoded = self.track.played(samples, packet)?;
        Ok(())
    }

    #[cfg(windows)]
    fn send(&mut self, packet: &AudioPacket) -> Result<(), Error> {
        let before = self.late.replace(AudioPacket {
            data: Box::default(),
            ..*packet
        });
        let samples = self.decoder.decode(&packet.data).transpose();
        if let (Some(samples), Some(before)) = (samples, before) {
            self.decoded = self.track.played(samples, &before)?;
        }
        Ok(())
    }

    fn receive(&mut self) -> Result<Option<AudioBuffer>, Error> {
        Ok(self.decoded.take())
    }

    #[cfg(windows)]
    fn held(&self) -> u32 {
        let frames = u32::try_from(self.decoder.format().frames()).unwrap_or(u32::MAX);
        self.late.as_ref().map_or(0, |packet| {
            frames
                .saturating_sub(packet.skip_start)
                .saturating_sub(packet.skip_end)
        })
    }

    #[cfg(windows)]
    fn finish(&mut self) -> Result<bool, Error> {
        let samples = self.decoder.finish().transpose();
        if let (Some(samples), Some(last)) = (samples, self.late.take()) {
            self.decoded = self.track.played(samples, &last)?;
        }
        Ok(self.decoded.is_some())
    }

    fn reset(&mut self) {
        self.decoder.reset();
        #[cfg(windows)]
        {
            self.late = None;
        }
        self.decoded = None;
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::aac::tests::config;
    use crate::audio::AudioCodec;

    // Two channels, whose AAC is at 48,000 and at 24,000 Hz.
    const LOW_COMPLEXITY: &str = "00010 0011 0010 000";
    const LOWER_HALF: &str = "00010 0110 0010 000";

    /// The first packet of `media_ffmpeg`'s clip `name`.
    fn packet(name: &str) -> Vec<u8> {
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../media_ffmpeg/tests/samples");
        let clip = std::fs::read(samples.join(name).with_extension("packets")).unwrap();
        let number = |at: usize| u32::from_le_bytes(clip[at..at + 4].try_into().unwrap()) as usize;
        let start = 20 + number(12);
        clip[start + 4..][..number(start)].to_vec()
    }

    fn decoder(sample_rate: u32, said: &str) -> Result<PlatformAudioDecoder, Error> {
        PlatformAudioDecoder::new(&AudioConfig {
            codec: AudioCodec::Aac,
            sample_rate,
            channels: 2,
            extra_data: config(said).into(),
        })
    }

    fn form(said: &str, packet: &[u8]) -> Option<(u32, u32, u8)> {
        let form = AacForm::of(&config(said), packet)?;
        Some((form.sample_rate, form.frames, form.channels))
    }

    /// How many samples come of a packet with `data`, that nothing follows.
    fn decoded(decoder: &mut PlatformAudioDecoder, data: &[u8]) -> Result<Option<usize>, Error> {
        decoder.send(&AudioPacket {
            data: data.into(),
            start: 0,
            skip_start: 0,
            skip_end: 0,
        })?;
        decoder.finish()?;
        Ok(decoder.receive()?.map(|buffer| buffer.samples.len()))
    }

    #[test]
    fn what_the_system_does_not_decode() {
        let packet = packet("aac");
        assert_eq!(form(LOW_COMPLEXITY, &packet), Some((48_000, 1_024, 2)));
        assert!(decoder(48_000, LOW_COMPLEXITY).is_ok());
        for (what, said) in [
            ("Main", "00001 0011 0010 000"),
            ("a scalable rate", "00011 0011 0010 000"),
            ("long-term prediction", "00100 0011 0010 000"),
            ("960 in a frame", "00010 0011 0010 100"),
        ] {
            assert_eq!(form(said, &packet), None, "{what}");
            let result = decoder(48_000, said).map(|_| ());
            assert_eq!(result, Err(Error::NotSupported), "{what}");
        }
    }

    #[test]
    fn what_a_file_says_of_its_upper_half() {
        const TWICE: &str = "00101 0011 0010 0000 00010 000";
        // It has no rate of its own.
        const NO_MORE: &str = "00101 0011 0010 0011 00010 000";
        let packet = packet("aac");
        // It is believed, though the packet has nothing of it.
        assert_eq!(form(TWICE, &packet), Some((96_000, 2_048, 2)));
        assert_eq!(form(NO_MORE, &packet), Some((48_000, 1_024, 2)));
        for said in [LOW_COMPLEXITY, TWICE, NO_MORE] {
            assert_eq!(form(said, &[0xff; 300]), None);
        }
    }

    #[test]
    fn a_broken_packet_has_no_sound() {
        let mut decoder = decoder(48_000, LOWER_HALF).unwrap();
        for _ in 0..3 {
            assert_eq!(decoded(&mut decoder, &[0xff; 300]), Ok(None));
            assert_eq!(
                decoded(&mut decoder, &packet("he_aac")),
                Ok(Some(2 * 2_048))
            );
        }
    }

    /// What isn't played of a packet is of its own sound, whenever that comes.
    #[cfg(windows)]
    #[test]
    fn a_sound_is_of_the_packet_before() {
        let mut decoder = decoder(48_000, LOW_COMPLEXITY).unwrap();
        let data = packet("aac");
        let mut next = |start, skip_start, skip_end| {
            let packet = AudioPacket {
                data: data.clone().into(),
                start,
                skip_start,
                skip_end,
            };
            decoder.send(&packet).unwrap();
            let sound = decoder.receive().unwrap();
            assert_eq!(decoder.receive(), Ok(None));
            let came = sound.map(|sound| (sound.start, sound.samples.len() / 2));
            (came, decoder.held())
        };
        assert_eq!(next(5, 1_000, 0), (None, 24));
        assert_eq!(next(29, 0, 0), (Some((5, 24)), 1_024));
        // None of it is played.
        assert_eq!(next(1_053, 1_024, 0), (Some((29, 1_024)), 0));
        assert_eq!(next(1_053, 0, 1_022), (None, 2));

        assert_eq!(decoder.finish(), Ok(true));
        assert_eq!(decoder.held(), 0);
        let last = decoder.receive().unwrap().unwrap();
        assert_eq!((last.start, last.samples.len()), (1_053, 4));
        // There is no more, nor is there after one that has nothing.
        assert_eq!(decoder.finish(), Ok(false));
        for bad in [false, true] {
            let packet = AudioPacket {
                data: if bad {
                    [0xff; 300].into()
                } else {
                    data.clone().into()
                },
                start: 0,
                skip_start: 0,
                skip_end: 1_024,
            };
            decoder.send(&packet).unwrap();
            assert_eq!(decoder.finish(), Ok(false), "{bad}");
        }
        // It is forgotten, sent elsewhere.
        decoder
            .send(&AudioPacket {
                data: data.into(),
                start: 0,
                skip_start: 0,
                skip_end: 0,
            })
            .unwrap();
        decoder.reset();
        assert_eq!((decoder.held(), decoder.finish()), (0, Ok(false)));
        assert_eq!(decoder.receive(), Ok(None));
    }

    /// The track has a rate that its sound hasn't: it would be too slow or too fast.
    #[test]
    fn a_rate_that_it_does_not_have() {
        for (rate, said, name) in [
            (44_100, LOW_COMPLEXITY, "aac"),
            (44_100, LOWER_HALF, "he_aac"),
            (96_001, LOW_COMPLEXITY, "aac"),
        ] {
            let mut decoder = decoder(rate, said).unwrap();
            let result = decoded(&mut decoder, &packet(name));
            assert_eq!(result, Err(Error::Malformed), "{rate}, {name}");
        }
    }
}
