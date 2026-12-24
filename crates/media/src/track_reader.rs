//! A file's sound, from its first frame on, whatever is wrong in the middle of
//! it (Chromium's `media::DecoderStream` and `AudioDiscardHelper`).

use std::sync::Arc;

use protocol::audio::AudioFormat;

use crate::audio::{AudioBuffer, AudioDecoder, AudioTrack};
use crate::demuxer::{Demuxer, Packet, Sought, Tracks};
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
        /// Where the last sound that was decoded ends, of what was read since
        /// it was last elsewhere; and whether that is where it is in the track,
        /// and not about there.
        end: Option<u64>,
        exact: bool,
    },
}

pub(crate) enum Read {
    /// What is in the file: the first of all.
    Track(Track),
    /// It goes on from elsewhere, and so many frames the track has as far as is
    /// known by now.
    Sought(Sought, Option<u64>),
    /// The samples that follow.
    Samples(Vec<f32>),
    /// There are none. The track has so many frames, if that has shown.
    End(Option<u64>),
}

/// What a player has to know of a file.
#[derive(Clone, Copy)]
pub(crate) struct Track {
    pub(crate) format: AudioFormat,
    /// See [`AudioTrack::frames`](crate::AudioTrack::frames).
    pub(crate) frames: Option<u64>,
}

impl Track {
    fn of(track: &AudioTrack) -> Self {
        Self {
            format: AudioFormat {
                sample_rate: track.config.sample_rate,
                channels: track.config.channels,
            },
            frames: track.frames,
        }
    }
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
                end,
                exact,
            } => loop {
                let buffer = match next.take() {
                    Some(buffer) => buffer,
                    None => match decoder.receive()? {
                        Some(buffer) => {
                            let frames = buffer.samples.len().checked_div(*channels);
                            let last = buffer.start.saturating_add(frames.unwrap_or(0) as u64);
                            *end = Some(end.map_or(last, |end| end.max(last)));
                            buffer
                        }
                        None => match demuxer.next_packet()? {
                            Some(Packet::Audio(packet)) => {
                                decoder.send(&packet)?;
                                continue;
                            }
                            Some(Packet::Video(_)) => continue,
                            None => return Ok(Read::End(end.filter(|_| *exact))),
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

    /// See [`Demuxer::place`].
    pub(crate) fn place(&self) -> Option<(u64, u64)> {
        match self {
            Self::New(_) => None,
            Self::Open { demuxer, .. } => demuxer.place(),
        }
    }

    /// The next read is from frame `to` on, wherever the last one ended. What
    /// that failed with is over, if it was only interrupted.
    pub(crate) fn seek(&mut self, to: u64) -> Result<Read, Error> {
        let Self::Open {
            demuxer,
            decoder,
            next,
            end,
            exact,
            ..
        } = self
        else {
            return Err(Error::NotSupported);
        };
        let sought = demuxer.seek(to)?;
        decoder.reset();
        (*next, *end) = (None, None);
        *exact = sought == Sought::Exactly;
        let frames = demuxer.audio().and_then(|track| track.frames);
        Ok(Read::Sought(sought, frames))
    }
}

/// How many samples `frames` have.
fn samples(frames: u64, channels: usize) -> usize {
    usize::try_from(frames)
        .unwrap_or(usize::MAX)
        .saturating_mul(channels)
}

fn open(source: Arc<dyn DataSource>) -> Result<(Track, TrackReader), Error> {
    let demuxer = crate::open(source, Tracks::Sound)?;
    let audio = demuxer.audio().ok_or(Error::NotSupported)?;
    let track = Track::of(audio);
    if !track.format.check() {
        return Err(Error::NotSupported);
    }
    let open = TrackReader::Open {
        channels: usize::from(track.format.channels),
        decoder: crate::audio_decoder(&audio.config)?,
        demuxer,
        next: None,
        end: Some(0),
        exact: true,
    };
    Ok((track, open))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{AudioCodec, AudioConfig, AudioPacket};

    /// Buffers of one channel, whose samples are their frames' numbers: where
    /// each starts, and how many it has. A seek leaves out none; to an odd frame
    /// it is about there.
    struct Buffers(std::vec::IntoIter<(u64, usize)>, AudioTrack);

    impl Demuxer for Buffers {
        fn audio(&self) -> Option<&AudioTrack> {
            Some(&self.1)
        }

        fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
            Ok(self.0.next().map(|(start, frames)| {
                Packet::Audio(AudioPacket {
                    data: vec![0; frames].into(),
                    start,
                    skip_start: 0,
                    skip_end: 0,
                })
            }))
        }

        fn seek(&mut self, to: u64) -> Result<Sought, Error> {
            Ok(if to.is_multiple_of(2) {
                Sought::Exactly
            } else {
                Sought::About
            })
        }
    }

    struct Numbers(Option<AudioBuffer>);

    impl AudioDecoder for Numbers {
        fn send(&mut self, packet: &AudioPacket) -> Result<(), Error> {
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

    fn reader(buffers: Vec<(u64, usize)>) -> TrackReader {
        let config = AudioConfig {
            codec: AudioCodec::PcmF32,
            sample_rate: 8_000,
            channels: 1,
            extra_data: Box::default(),
        };
        let track = AudioTrack {
            config,
            frames: None,
        };
        TrackReader::Open {
            channels: 1,
            demuxer: Box::new(Buffers(buffers.into_iter(), track)),
            decoder: Box::new(Numbers(None)),
            next: None,
            end: Some(0),
            exact: true,
        }
    }

    fn read(buffers: Vec<(u64, usize)>) -> Vec<Vec<f32>> {
        let mut reader = reader(buffers);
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

    #[test]
    fn sent_elsewhere_it_has_nothing_from_before() {
        let mut reader = reader(vec![(9_000, 2), (4, 2)]);
        // Its first sound comes after silence that isn't at its end yet.
        assert!(matches!(reader.read(0), Ok(Read::Samples(_))));
        assert!(matches!(
            reader.seek(4),
            Ok(Read::Sought(Sought::Exactly, _))
        ));
        let Ok(Read::Samples(samples)) = reader.read(4) else {
            panic!("no samples");
        };
        assert_eq!(samples, [4.0, 5.0]);
        assert!(matches!(reader.read(6), Ok(Read::End(Some(6)))));
    }

    #[test]
    fn where_the_end_is_shows_only_if_it_is_known_where_it_is() {
        let end = |seeks: &[u64]| {
            let mut reader = reader(vec![(10, 2)]);
            for to in seeks {
                reader.seek(*to).unwrap();
            }
            let mut from = seeks.last().copied().unwrap_or(10);
            loop {
                match reader.read(from).unwrap() {
                    Read::Samples(samples) => from += samples.len() as u64,
                    Read::End(end) => return end,
                    Read::Track(_) | Read::Sought(..) => panic!("not read"),
                }
            }
        };
        assert_eq!(end(&[]), Some(12));
        assert_eq!(end(&[8]), Some(12));
        assert_eq!(end(&[9]), None);
        assert_eq!(end(&[9, 8]), Some(12));
        // Though that is after it.
        assert_eq!(end(&[50]), Some(12));
    }
}
