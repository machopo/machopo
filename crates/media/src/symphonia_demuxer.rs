//! Files taken apart by Symphonia.

use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use protocol::audio::MAX_CHANNELS;
use symphonia::core::codecs::CodecParameters;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::units::{TimeBase, Timestamp};

use crate::audio::{AudioCodec, AudioConfig, AudioPacket, AudioTrack};
use crate::bytes::Bytes;
use crate::demuxer::{Demuxer, Packet, Sought};
use crate::symphonia_decoder::codec_of;
use crate::{DataSource, Error, Jumps, ReadError, or_malformed};

/// How often the reader may go elsewhere in the file for one moment. It looks
/// for that in the middle of what is left each time, so it needs few; but a
/// file whose index is wrong may have it look for ever.
const MOST_JUMPS: u32 = 128;

/// How much of what is before a moment is decoded for it, in frames, where the
/// reader doesn't see to that: more than two of Vorbis's longest blocks, and
/// what it takes Opus to sound as it does without a seek. (After the 80 ms of
/// RFC 7845 a tone may still be a fifth too loud.)
const PREROLL: u64 = 16_384;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    /// Where a frame is follows from its number.
    Wav,
    Flac,
    Ogg,
}

pub(crate) struct SymphoniaDemuxer {
    source: Arc<dyn DataSource>,
    /// Where in it the file starts.
    start: u64,
    format: Format,
    /// The reader doesn't find a moment in it.
    unsearchable: bool,
    opened: Opened,
}

/// A file as it is after it was opened. That happens again where the reader is
/// of no more use.
struct Opened {
    reader: Box<dyn FormatReader>,
    link: Arc<Link>,
    audio: AudioTrack,
    track: u32,
    /// When the track starts: what was cut out of a longer one may not start
    /// at 0.
    start: i64,
    /// The reader takes any part of the file; otherwise it only goes on.
    jumps: bool,
    /// Where the last packet ended, or a little after that: at the start, what
    /// isn't played counts too.
    end: u64,
    /// Packets that end before this aren't wanted.
    from: u64,
    /// It is at another file, which comes after the first in the same one, or
    /// in no known state.
    lost: bool,
}

impl Opened {
    fn new(bytes: Bytes, start: u64, format: Format, jumps: bool) -> Result<Self, Error> {
        or_malformed(|| Self::open(bytes, start, format, jumps))
    }

    fn open(bytes: Bytes, start: u64, format: Format, jumps: bool) -> Result<Self, Error> {
        let link = Arc::new(Link::default());
        let stream = Stream {
            bytes,
            start,
            position: 0,
            format,
            jumps,
            link: Arc::clone(&link),
        };
        let len = stream.byte_len();
        let reader = symphonia::default::get_probe()
            .probe(
                &Hint::new(),
                MediaSourceStream::new(Box::new(stream), Default::default()),
                Default::default(),
                Default::default(),
            )
            .map_err(|_| link.failure().unwrap_or(Error::NotSupported))?;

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
            extra_data: params.extra_data.clone().unwrap_or_default(),
        };
        // A packet's times are frames then.
        if track.time_base != TimeBase::try_from_recip(config.sample_rate) {
            return Err(Error::NotSupported);
        }
        // What the decoder needs before its first sound isn't of the track.
        let delay = i64::from(track.delay.unwrap_or(0));
        let start = track.start_ts.get().saturating_add(delay).max(0);
        // One that doesn't say has as many as there is room for.
        let size = config
            .codec
            .bytes_per_sample()
            .map(|sample| sample.saturating_mul(u64::from(config.channels)));
        let room = len.zip(size).and_then(|(len, size)| len.checked_div(size));
        let frames = track
            .num_frames
            .map(|end| end.saturating_sub(start.unsigned_abs()));
        Ok(Self {
            audio: AudioTrack {
                config,
                frames: frames.or(room),
            },
            track: track.id,
            start,
            jumps,
            end: 0,
            from: 0,
            lost: false,
            link,
            reader,
        })
    }

    fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
        while !self.lost {
            let packet = match self.reader.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => return Ok(None),
                Err(SymphoniaError::IoError(error))
                    if error.kind() == io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(None);
                }
                Err(SymphoniaError::ResetRequired) => {
                    self.lost = true;
                    break;
                }
                Err(_) => return Err(self.link.failure().unwrap_or(Error::Malformed)),
            };
            if packet.track_id != self.track {
                continue;
            }
            let frames = |duration: symphonia::core::units::Duration| {
                u32::try_from(duration.get()).unwrap_or(u32::MAX)
            };
            let start = packet.pts.get().saturating_sub(self.start);
            // What is before the start plays nothing.
            let before = start.min(0).unsigned_abs().min(packet.dur.get());
            let skip_start = u32::try_from(before)
                .unwrap_or(u32::MAX)
                .saturating_add(frames(packet.trim_start));
            let start = start.saturating_add(i64::from(skip_start));
            let start = u64::try_from(start).unwrap_or(0);
            self.end = start.saturating_add(packet.dur.get());
            if self.end < self.from {
                continue;
            }
            return Ok(Some(Packet::Audio(AudioPacket {
                data: packet.data,
                start,
                skip_start,
                skip_end: frames(packet.trim_end),
            })));
        }
        Ok(None)
    }

    /// Looks for a packet from which on the decoder has all from `frame` on as
    /// it is: the next one. If there is none, the reader is of no more use,
    /// unless it was the source's fault.
    fn search(&mut self, frame: u64) -> Result<(), Error> {
        let preroll = match self.audio.config.codec {
            AudioCodec::Opus => PREROLL,
            _ => 0,
        };
        let to = i64::try_from(frame.saturating_sub(preroll)).unwrap_or(i64::MAX);
        let ts = Timestamp::new(to.saturating_add(self.start));
        let track_id = self.track;
        self.link.restart();
        or_malformed(|| {
            let to = SeekTo::Timestamp { ts, track_id };
            match self.reader.seek(SeekMode::Accurate, to) {
                Ok(sought) if sought.actual_ts <= ts => Ok(()),
                // An index that is wrong can have it pass by what is wanted.
                Ok(_) => Err(Error::Malformed),
                Err(_) => Err(self.link.failure().unwrap_or(Error::Malformed)),
            }
        })
    }
}

impl SymphoniaDemuxer {
    /// Of the file that `bytes` has from `start` on.
    pub(crate) fn open(bytes: Bytes, start: u64, format: Format) -> Result<Self, Error> {
        let source = Arc::clone(bytes.source());
        let jumps = is_searchable(format, &*source);
        let opened = Opened::new(bytes, start, format, jumps)?;
        Ok(Self {
            source,
            start,
            format,
            unsearchable: false,
            opened,
        })
    }

    fn open_again(&mut self, jumps: bool) -> Result<(), Error> {
        let bytes = Bytes::new(Arc::clone(&self.source));
        self.opened = Opened::new(bytes, self.start, self.format, jumps)?;
        Ok(())
    }
}

/// Whether a reader of `source` is to go anywhere in the file for a moment. It
/// goes to where that is in one of WAV; in others it looks for it in many
/// places, and needs to know where the file ends.
fn is_searchable(format: Format, source: &dyn DataSource) -> bool {
    format == Format::Wav || source.can_jump() == Jumps::Yes && source.byte_len().is_some()
}

impl Demuxer for SymphoniaDemuxer {
    fn audio(&self) -> Option<&AudioTrack> {
        Some(&self.opened.audio)
    }

    fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
        let packet = or_malformed(|| self.opened.next_packet());
        // It may have stopped in the middle of something, which a reader that
        // goes elsewhere leaves behind.
        self.opened.lost |= match packet {
            Ok(_) => false,
            Err(Error::Read(_)) => !self.opened.jumps,
            Err(Error::NotSupported | Error::Malformed) => true,
        };
        packet
    }

    fn seek(&mut self, to: u64) -> Result<Sought, Error> {
        if !self.unsearchable && is_searchable(self.format, &*self.source) {
            // Symphonia may still take a frame of FLAC for none if it
            // isn't after the last one, though it was sent back.
            let goes_back = self.format == Format::Flac && self.opened.end > to;
            if self.opened.lost || !self.opened.jumps || goes_back {
                self.open_again(true)?;
            }
            let audio = &self.opened.audio;
            let mut last = audio.frames.unwrap_or(u64::MAX);
            if self.format != Format::Wav {
                // It may not find what is in the last packets of a file, as it
                // looks for the start of another after them.
                last = last.saturating_sub(u64::from(audio.config.sample_rate));
            }
            match self.opened.search(to.min(last)) {
                Ok(()) => return Ok(Sought::Exactly),
                Err(Error::Read(error)) => return Err(Error::Read(error)),
                // Something is wrong in the file, or it is shorter than it says.
                Err(Error::NotSupported | Error::Malformed) => self.unsearchable = true,
            }
        }
        // Through all that is before it: from where it is, if that is before
        // it, or from the start.
        let from = to.saturating_sub(PREROLL);
        if self.opened.lost || self.opened.jumps || self.opened.end > from {
            self.open_again(false)?;
        }
        self.opened.from = from;
        Ok(Sought::Exactly)
    }
}

/// What the reader's stream and the demuxer have to tell each other.
// Shared, as the reader has the stream for its own.
#[derive(Default)]
struct Link(Mutex<LinkState>);

#[derive(Default)]
struct LinkState {
    /// What the source failed with, if it did: as Symphonia opens a file, it
    /// says of that that it doesn't know the format.
    failure: Option<ReadError>,
    /// How often the reader went elsewhere.
    jumps: u32,
}

impl Link {
    fn lock(&self) -> MutexGuard<'_, LinkState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn failure(&self) -> Option<Error> {
        self.lock().failure.map(Error::Read)
    }

    fn restart(&self) {
        *self.lock() = LinkState::default();
    }
}

/// A file, as Symphonia reads one: from `start` on.
struct Stream {
    bytes: Bytes,
    start: u64,
    position: u64,
    format: Format,
    jumps: bool,
    link: Arc<Link>,
}

impl io::Read for Stream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let position = self.start.saturating_add(self.position);
        let found = self.bytes.some_at(position).map_err(|error| {
            self.link.lock().failure.get_or_insert(error);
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
        let mut link = self.link.lock();
        link.jumps = link.jumps.saturating_add(1);
        // It has turned out by now, maybe, that the source can't: each place
        // where a moment is looked for has all before it come once more.
        let looks = self.format != Format::Wav;
        if link.jumps > MOST_JUMPS || looks && self.bytes.source().can_jump() == Jumps::No {
            return Err(io::ErrorKind::QuotaExceeded.into());
        }
        Ok(self.position)
    }
}

impl MediaSource for Stream {
    fn is_seekable(&self) -> bool {
        self.jumps
    }

    fn byte_len(&self) -> Option<u64> {
        let len = self.bytes.source().byte_len()?;
        Some(len.saturating_sub(self.start))
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Seek, SeekFrom};

    use super::*;

    struct Nothing;

    impl DataSource for Nothing {
        fn read(&self, _: u64, _: &mut [u8]) -> Result<usize, ReadError> {
            Ok(0)
        }

        fn available(&self, position: u64) -> u64 {
            position
        }

        fn byte_len(&self) -> Option<u64> {
            None
        }

        fn can_jump(&self) -> Jumps {
            Jumps::Yes
        }

        fn interrupt(&self, _: bool) {}

        fn abort(&self) {}
    }

    /// In a file that is broken, Symphonia may look for a moment for ever: a
    /// release build does, whose numbers wrap around.
    #[test]
    fn a_moment_is_looked_for_in_so_many_places() {
        let link = Arc::new(Link::default());
        let mut stream = Stream {
            bytes: Bytes::new(Arc::new(Nothing)),
            start: 0,
            position: 0,
            format: Format::Flac,
            jumps: true,
            link: Arc::clone(&link),
        };
        for _ in 0..2 {
            for place in 0..u64::from(MOST_JUMPS) {
                assert_eq!(stream.seek(SeekFrom::Start(place)).unwrap(), place);
            }
            stream.seek(SeekFrom::Start(0)).unwrap_err();
            link.restart();
        }
    }
}
