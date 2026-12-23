//! Files taken apart by Symphonia.

use std::io;
use std::sync::{Arc, OnceLock};

use protocol::audio::MAX_CHANNELS;
use symphonia::core::codecs::CodecParameters;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::units::{TimeBase, Timestamp};

use crate::audio::{AudioConfig, AudioTrack, Demuxer, Packet, Sought};
use crate::bytes::Bytes;
use crate::symphonia_decoder::codec_of;
use crate::{Error, ReadError, or_malformed};

pub(crate) struct SymphoniaDemuxer {
    reader: Box<dyn FormatReader>,
    failure: Failure,
    audio: AudioTrack,
    track: u32,
}

impl SymphoniaDemuxer {
    /// Of the file that `bytes` has from `start` on.
    pub(crate) fn open(bytes: Bytes, start: u64) -> Result<Self, Error> {
        let failure = Failure::default();
        let stream = Stream {
            bytes,
            start,
            position: 0,
            failure: failure.clone(),
        };
        let len = stream.byte_len();
        let reader = symphonia::default::get_probe()
            .probe(
                &Hint::new(),
                MediaSourceStream::new(Box::new(stream), Default::default()),
                Default::default(),
                Default::default(),
            )
            .map_err(|_| failure.or(Error::NotSupported))?;

        let track = reader
            .default_track(TrackType::Audio)
            .ok_or(Error::NotSupported)?;
        let Some(CodecParameters::Audio(params)) = &track.codec_params else {
            return Err(Error::NotSupported);
        };
        let config = AudioConfig {
            codec: codec_of(params.codec).ok_or(Error::NotSupported)?,
            sample_rate: params
                .sample_rate
                .filter(|rate| *rate != 0)
                .ok_or(Error::NotSupported)?,
            channels: params
                .channels
                .as_ref()
                .and_then(|channels| u8::try_from(channels.count()).ok())
                .filter(|channels| (1..=MAX_CHANNELS).contains(channels))
                .ok_or(Error::NotSupported)?,
        };
        // A packet's times are frames then.
        if track.time_base != TimeBase::try_from_recip(config.sample_rate) {
            return Err(Error::NotSupported);
        }
        // One that doesn't say has as many as there is room for.
        let size = config
            .codec
            .bytes_per_sample()
            .map(|sample| sample.saturating_mul(u64::from(config.channels)));
        let room = len.zip(size).and_then(|(len, size)| len.checked_div(size));
        Ok(Self {
            failure,
            audio: AudioTrack {
                config,
                frames: track.num_frames.or(room),
            },
            track: track.id,
            reader,
        })
    }

    fn read_packet(&mut self) -> Result<Option<Packet>, Error> {
        loop {
            let packet = match self.reader.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => return Ok(None),
                Err(SymphoniaError::IoError(error))
                    if error.kind() == io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(None);
                }
                Err(_) => return Err(self.failure.or(Error::Malformed)),
            };
            if packet.track_id != self.track {
                continue;
            }
            let frames = |duration: symphonia::core::units::Duration| {
                u32::try_from(duration.get()).unwrap_or(u32::MAX)
            };
            let skip_start = frames(packet.trim_start);
            let start = packet.pts.get().saturating_add(i64::from(skip_start));
            return Ok(Some(Packet {
                data: packet.data,
                // One that is all before the start plays nothing.
                start: u64::try_from(start).unwrap_or(0),
                skip_start,
                skip_end: frames(packet.trim_end),
            }));
        }
    }

    fn go_to(&mut self, frame: u64) -> Result<Sought, Error> {
        let frame = frame.min(self.audio.frames.unwrap_or(u64::MAX));
        let to = SeekTo::Timestamp {
            ts: Timestamp::new(i64::try_from(frame).unwrap_or(i64::MAX)),
            track_id: self.track,
        };
        self.reader
            .seek(SeekMode::Accurate, to)
            .map_err(|_| self.failure.or(Error::Malformed))?;
        Ok(Sought::Exactly)
    }
}

impl Demuxer for SymphoniaDemuxer {
    fn audio(&self) -> AudioTrack {
        self.audio
    }

    fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
        or_malformed(|| self.read_packet())
    }

    fn seek(&mut self, to: u64) -> Result<Sought, Error> {
        or_malformed(|| self.go_to(to))
    }
}

/// What the source failed with, if it did: as Symphonia opens a file, it says
/// of that that it doesn't know the format.
#[derive(Clone, Default)]
struct Failure(Arc<OnceLock<ReadError>>);

impl Failure {
    fn or(&self, error: Error) -> Error {
        self.0.get().map_or(error, |failure| Error::Read(*failure))
    }
}

/// A file, as Symphonia reads one: from `start` on.
struct Stream {
    bytes: Bytes,
    start: u64,
    position: u64,
    failure: Failure,
}

impl io::Read for Stream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let position = self.start.saturating_add(self.position);
        let found = self.bytes.some_at(position).map_err(|error| {
            let _: &ReadError = self.failure.0.get_or_init(|| error);
            // Not `Interrupted` for an abort: that is tried again.
            io::Error::from(io::ErrorKind::Other)
        })?;
        let read = found.len().min(buffer.len());
        for (to, from) in buffer.iter_mut().zip(found) {
            *to = *from;
        }
        self.position = self.position.saturating_add(read as u64);
        Ok(read)
    }
}

impl io::Seek for Stream {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        let position = match to {
            io::SeekFrom::Start(position) => Some(position),
            io::SeekFrom::Current(by) => self.position.checked_add_signed(by),
            io::SeekFrom::End(by) => self.byte_len().and_then(|end| end.checked_add_signed(by)),
        };
        self.position = position.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.position)
    }
}

impl MediaSource for Stream {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        let len = self.bytes.source().byte_len()?;
        Some(len.saturating_sub(self.start))
    }
}
