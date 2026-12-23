//! Files taken apart by Symphonia.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, OnceLock};

use protocol::audio::MAX_CHANNELS;
use symphonia::core::codecs::CodecParameters;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatReader, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::units::TimeBase;

use crate::audio::{AudioConfig, AudioTrack, Demuxer, Packet};
use crate::symphonia_decoder::codec_of;
use crate::{DataSource, Error, ReadError, or_malformed};

/// The packets a track's length is guessed by, if the file doesn't say it.
const GUESSED_BY: usize = 16;

pub(crate) struct SymphoniaDemuxer {
    reader: Box<dyn FormatReader>,
    failure: Failure,
    audio: AudioTrack,
    track: u32,
    /// Packets that have been read and not given yet.
    read: VecDeque<Packet>,
}

impl SymphoniaDemuxer {
    pub(crate) fn open(source: Arc<dyn DataSource>) -> Result<Self, Error> {
        let (start, head) = skip_id3(&*source).map_err(Error::Read)?;
        let bytes = source.byte_len().map(|len| len.saturating_sub(start));
        let failure = Failure::default();
        let stream = Stream {
            source,
            head,
            position: start,
            len: bytes,
            failure: failure.clone(),
        };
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
        let frames = track.num_frames;
        let track = track.id;

        let mut demuxer = Self {
            reader,
            failure,
            audio: AudioTrack { config, frames },
            track,
            read: VecDeque::new(),
        };
        if frames.is_none()
            && let Some(bytes) = bytes
        {
            demuxer.audio.frames = demuxer.guess_frames(bytes)?;
        }
        Ok(demuxer)
    }

    /// How many frames `bytes` have, if the rest is like the first packets: an
    /// MP3 file that doesn't say it is seldom of a changing bit rate.
    fn guess_frames(&mut self, bytes: u64) -> Result<Option<u64>, Error> {
        let config = self.audio.config;
        if let Some(sample) = config.codec.bytes_per_sample() {
            let frame = sample.saturating_mul(u64::from(config.channels));
            return Ok(bytes.checked_div(frame));
        }
        let mut frames = 0_u64;
        let mut size = 0_u64;
        while self.read.len() < GUESSED_BY {
            let Some((packet, lasts)) = self.read_packet()? else {
                // That was all of it.
                return Ok(Some(frames));
            };
            frames = frames.saturating_add(lasts);
            size = size.saturating_add(packet.data.len().try_into().unwrap_or(u64::MAX));
            self.read.push_back(packet);
        }
        Ok((u128::from(bytes))
            .checked_mul(u128::from(frames))
            .and_then(|product| product.checked_div(u128::from(size)))
            .and_then(|frames| u64::try_from(frames).ok()))
    }

    /// The next packet of the file, and how many frames it is decoded to.
    fn read_packet(&mut self) -> Result<Option<(Packet, u64)>, Error> {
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
            return Ok(Some((
                Packet {
                    data: packet.data,
                    // One that is all before the start plays nothing.
                    start: u64::try_from(start).unwrap_or(0),
                    skip_start,
                    skip_end: frames(packet.trim_end),
                },
                packet.dur.get(),
            )));
        }
    }
}

impl Demuxer for SymphoniaDemuxer {
    fn audio(&self) -> AudioTrack {
        self.audio
    }

    fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
        if let Some(packet) = self.read.pop_front() {
            return Ok(Some(packet));
        }
        let packet = or_malformed(|| self.read_packet())?;
        Ok(packet.map(|(packet, _)| packet))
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

const ID3_HEADER: usize = 10;

/// Reads past the ID3v2 tags at the start of `source`: titles and pictures,
/// which nothing here has a use for, so nothing is to go wrong in them either.
/// Where they end, and what was read from there on.
fn skip_id3(source: &dyn DataSource) -> Result<(u64, Vec<u8>), ReadError> {
    let mut start = 0_u64;
    loop {
        let mut head = [0; ID3_HEADER];
        let mut filled = 0;
        while let Some(rest) = head.get_mut(filled..).filter(|rest| !rest.is_empty()) {
            let position = start.saturating_add(filled as u64);
            match source.read(position, rest)? {
                0 => break,
                read => filled = filled.saturating_add(read),
            }
        }
        let Some(mut left) = id3_len(&head).filter(|_| filled == ID3_HEADER) else {
            return Ok((start, head.get(..filled).unwrap_or_default().to_vec()));
        };
        start = start.saturating_add(ID3_HEADER as u64);
        let mut skipped = vec![0; 16 * 1024];
        while left > 0 {
            let most = usize::try_from(left).map_or(skipped.len(), |left| left.min(skipped.len()));
            match source.read(start, skipped.get_mut(..most).unwrap_or_default())? {
                0 => return Ok((start, Vec::new())),
                read => {
                    start = start.saturating_add(read as u64);
                    left = left.saturating_sub(read as u64);
                }
            }
        }
    }
}

/// How long the ID3v2 tag that starts with `head` is after it, if it is one.
fn id3_len(head: &[u8; ID3_HEADER]) -> Option<u64> {
    let [b'I', b'D', b'3', major, minor, flags, size @ ..] = *head else {
        return None;
    };
    // The bytes that no tag has there.
    if major == 0xff || minor == 0xff || size.iter().any(|byte| *byte >= 0x80) {
        return None;
    }
    let size = size
        .iter()
        .fold(0_u64, |size, byte| size << 7 | u64::from(*byte));
    let footer = if flags & 0x10 != 0 { ID3_HEADER } else { 0 };
    Some(size.saturating_add(footer as u64))
}

/// A source, as Symphonia reads one: from the start of the file's sound on.
struct Stream {
    source: Arc<dyn DataSource>,
    /// What was read of it already.
    head: Vec<u8>,
    position: u64,
    len: Option<u64>,
    failure: Failure,
}

impl io::Read for Stream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let read = if self.head.is_empty() {
            self.source.read(self.position, buffer).map_err(|error| {
                let _: &ReadError = self.failure.0.get_or_init(|| error);
                // Not `Interrupted` for an abort: that is tried again.
                io::Error::from(io::ErrorKind::Other)
            })?
        } else {
            let read = self.head.len().min(buffer.len());
            for (to, from) in buffer.iter_mut().zip(self.head.drain(..read)) {
                *to = from;
            }
            read
        };
        self.position = self.position.saturating_add(read as u64);
        Ok(read)
    }
}

impl io::Seek for Stream {
    fn seek(&mut self, _: io::SeekFrom) -> io::Result<u64> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

impl MediaSource for Stream {
    /// It would look for more at the file's end first, if it were.
    fn is_seekable(&self) -> bool {
        false
    }

    fn byte_len(&self) -> Option<u64> {
        self.len
    }
}
