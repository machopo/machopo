//! A file's sound, from its first frame on, whatever is wrong in the middle of
//! it (Chromium's `media::DecoderStream` and `AudioDiscardHelper`).

use std::sync::Arc;

use protocol::audio::AudioFormat;

use crate::audio::{AudioBuffer, AudioDecoder, AudioTrack, Demuxer};
use crate::{DataSource, Error};

/// The most silence that is made up at once, in frames: what is missing may be
/// long.
const SILENCE: u64 = 4_096;

/// Reads a file as far as it is asked to. All that waits for the file is here.
pub(crate) enum TrackReader {
    /// Nothing has been read.
    New(Arc<dyn DataSource>),
    Open {
        channels: usize,
        demuxer: Box<dyn Demuxer>,
        decoder: Box<dyn AudioDecoder>,
        /// Comes after silence that is still to be made up.
        next: Option<AudioBuffer>,
    },
}

pub(crate) enum Read {
    /// What is in the file: the first of all.
    Track(AudioTrack),
    /// The samples that follow.
    Samples(Vec<f32>),
    /// There are none.
    End,
}

impl TrackReader {
    /// What there is from frame `from` on, which is where the last read ended.
    /// After an error there is nothing more.
    pub(crate) fn read(&mut self, from: u64) -> Result<Read, Error> {
        match self {
            Self::New(source) => {
                let (track, open) = open(Arc::clone(source))?;
                *self = open;
                Ok(Read::Track(track))
            }
            Self::Open {
                channels,
                demuxer,
                decoder,
                next,
            } => loop {
                let buffer = match next.take() {
                    Some(buffer) => buffer,
                    None => match decoder.receive()? {
                        Some(buffer) => buffer,
                        None => match demuxer.next_packet()? {
                            Some(packet) => {
                                decoder.send(&packet)?;
                                continue;
                            }
                            None => return Ok(Read::End),
                        },
                    },
                };
                let missing = buffer.start.saturating_sub(from);
                if missing > 0 {
                    *next = Some(buffer);
                    return Ok(Read::Samples(vec![
                        0.0;
                        samples(missing.min(SILENCE), *channels)
                    ]));
                }
                // What is there twice counts once.
                let twice = samples(from.saturating_sub(buffer.start), *channels);
                let mut found = buffer.samples;
                if twice < found.len() {
                    found.drain(..twice);
                    return Ok(Read::Samples(found));
                }
            },
        }
    }
}

/// How many samples `frames` have.
fn samples(frames: u64, channels: usize) -> usize {
    usize::try_from(frames)
        .unwrap_or(usize::MAX)
        .saturating_mul(channels)
}

fn open(source: Arc<dyn DataSource>) -> Result<(AudioTrack, TrackReader), Error> {
    let demuxer = crate::open(source)?;
    let track = demuxer.audio();
    let format = AudioFormat {
        sample_rate: track.config.sample_rate,
        channels: track.config.channels,
    };
    if !format.check() {
        return Err(Error::NotSupported);
    }
    let open = TrackReader::Open {
        channels: usize::from(track.config.channels),
        demuxer,
        decoder: crate::audio_decoder(track.config)?,
        next: None,
    };
    Ok((track, open))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{AudioCodec, AudioConfig, Packet, Sought};

    /// Buffers of one channel, whose samples are their frames' numbers: where
    /// each starts, and how many it has.
    struct Buffers(std::vec::IntoIter<(u64, usize)>);

    const CONFIG: AudioConfig = AudioConfig {
        codec: AudioCodec::PcmF32,
        sample_rate: 8_000,
        channels: 1,
    };

    impl Demuxer for Buffers {
        fn audio(&self) -> AudioTrack {
            AudioTrack {
                config: CONFIG,
                frames: None,
            }
        }

        fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
            Ok(self.0.next().map(|(start, frames)| Packet {
                data: vec![0; frames].into(),
                start,
                skip_start: 0,
                skip_end: 0,
            }))
        }

        fn seek(&mut self, _: u64) -> Result<Sought, Error> {
            Err(Error::NotSupported)
        }
    }

    struct Numbers(Option<AudioBuffer>);

    impl AudioDecoder for Numbers {
        fn send(&mut self, packet: &Packet) -> Result<(), Error> {
            let samples = (packet.start..).take(packet.data.len());
            self.0 = Some(AudioBuffer {
                start: packet.start,
                samples: samples.map(|frame| frame as f32).collect(),
            });
            Ok(())
        }

        fn receive(&mut self) -> Result<Option<AudioBuffer>, Error> {
            Ok(self.0.take())
        }

        fn reset(&mut self) {}
    }

    fn read(buffers: Vec<(u64, usize)>) -> Vec<Vec<f32>> {
        let mut reader = TrackReader::Open {
            channels: 1,
            demuxer: Box::new(Buffers(buffers.into_iter())),
            decoder: Box::new(Numbers(None)),
            next: None,
        };
        let (mut from, mut all) = (0, Vec::new());
        while let Read::Samples(samples) = reader.read(from).unwrap() {
            from += samples.len() as u64;
            all.push(samples);
        }
        all
    }

    #[test]
    fn what_is_missing_is_silence_so_much_at_a_time() {
        let all = read(vec![(0, 2), (10_002, 2)]);
        let silence = |frames| vec![0.0; frames];
        let expected = [
            vec![0.0, 1.0],
            silence(4_096),
            silence(4_096),
            silence(1_808),
            vec![10_002.0, 10_003.0],
        ];
        assert_eq!(all, expected);
    }

    #[test]
    fn what_is_there_twice_counts_once() {
        let all = read(vec![(0, 4), (2, 4), (3, 3), (1, 2), (5, 3)]);
        let expected = [vec![0.0, 1.0, 2.0, 3.0], vec![4.0, 5.0], vec![6.0, 7.0]];
        assert_eq!(all, expected);
    }
}
