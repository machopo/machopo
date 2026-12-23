//! MP4 files taken apart (Chromium has FFmpeg's `mov.c`).
//!
//! Such a file has an index. Either that is of all of the file, at its start or
//! at its end; or the file comes in fragments, and each has its own.

use protocol::audio::MAX_CHANNELS;

use crate::audio::{AudioCodec, AudioConfig, AudioTrack, Demuxer, Packet, Sought};
use crate::bytes::Bytes;
use crate::ffmpeg_decoder::AacForm;
use crate::mp3_frame::FrameHeader;
use crate::mp4_box::{BoxHeader, Fields};
use crate::mp4_samples::{Cursor, Defaults, Fragment, Sample, SampleTable};
use crate::mp4_track::{Description, Edit, Track};
use crate::packet_times::PacketTimes;
use crate::{Error, ReadError, opus};

/// How many samples are looked at for what they are decoded to, if the first
/// ones are broken.
const LOOKED_AT: usize = 8;

pub(crate) struct Mp4Demuxer {
    samples: Samples,
    audio: AudioTrack,
    timescale: u32,
    times: PacketTimes,
    /// How many frames each packet has, if they all have as many and may be of
    /// more than their time: what is after the sound is in the last one.
    packet: Option<u32>,
    edits: Vec<Edit>,
    /// The one it is in.
    edit: usize,
}

impl Mp4Demuxer {
    /// Of the file that `bytes` has from `start` on.
    pub(crate) fn open(mut bytes: Bytes, start: u64) -> Result<Self, Error> {
        let mut position = start;
        let moov = loop {
            let header = BoxHeader::at(&mut bytes, position)
                .map_err(Error::Read)?
                .ok_or(Error::NotSupported)?;
            if &header.kind == b"moov" {
                break header;
            }
            position = header.end.ok_or(Error::NotSupported)?;
        };
        let track = Track::read(&moov.read(&mut bytes)?).ok_or(Error::NotSupported)?;
        let start = track.edits.first().map_or(0, |edit| edit.media.start);
        let after = track.table.len();
        let mut samples = Samples {
            bytes,
            table: track.table,
            cursor: Cursor::default(),
            fragments: track.fragments.zip(moov.end).map(|(defaults, end)| {
                let first = Place {
                    tick: after,
                    byte: end,
                };
                Fragments {
                    track: track.id,
                    timescale: track.timescale,
                    defaults,
                    start: first.byte,
                    places: vec![first],
                    next: first,
                    fragment: Fragment::default(),
                    from: end,
                    at: 0,
                    said: None,
                }
            }),
        };
        let form = Form::of(&track.description, &mut samples, start)?;
        let mut demuxer = Self {
            samples,
            audio: AudioTrack {
                config: AudioConfig {
                    codec: track.description.codec,
                    sample_rate: form.sample_rate,
                    channels: form.channels,
                    extra_data: track.description.extra_data,
                },
                frames: None,
            },
            timescale: track.timescale,
            times: PacketTimes::new(form.sample_rate),
            packet: form.packet,
            edits: track.edits,
            edit: 0,
        };
        if let Some(edit) = demuxer.edits.last() {
            demuxer.audio.frames = match (edit.media.end, track.len) {
                (u64::MAX, Some(len)) => Some(demuxer.frames(len)),
                (u64::MAX, None) => {
                    let end = demuxer.samples.guess_end().map_err(Error::Read)?;
                    end.map(|end| demuxer.played_at(edit, demuxer.frames(end)))
                }
                (end, _) => Some(demuxer.played_at(edit, demuxer.frames(end))),
            };
        }
        demuxer.go_to(0, 0).map_err(Error::Read)?;
        Ok(demuxer)
    }

    /// How many frames so many ticks are.
    fn frames(&self, ticks: u64) -> u64 {
        scale(ticks, self.audio.config.sample_rate, self.timescale)
    }

    /// The track's frame that `frame` of the media is, if `edit` has it, or else
    /// where that starts.
    fn played_at(&self, edit: &Edit, frame: u64) -> u64 {
        let since = frame.saturating_sub(self.frames(edit.media.start));
        self.frames(edit.at).saturating_add(since)
    }

    /// What is next is a second before `frames` after the start of `edit`. That
    /// is more than any codec needs: the bytes of a frame of MP3 may be in those
    /// before it, AAC has what its upper half is made of only now and then.
    fn go_to(&mut self, edit: usize, frames: u64) -> Result<(), ReadError> {
        self.edit = edit;
        self.times.reset();
        let Some(edit) = self.edits.get(edit) else {
            return Ok(());
        };
        let rate = self.audio.config.sample_rate;
        let tick = edit
            .media
            .start
            .saturating_add(scale(frames, self.timescale, rate))
            .saturating_sub(u64::from(self.timescale));
        self.samples.seek(tick)
    }

    /// How many frames `sample` is decoded to, which may be more than it plays
    /// for.
    fn len(&self, sample: Sample, data: &[u8]) -> Option<u64> {
        if self.audio.config.codec == AudioCodec::Opus {
            return opus::frames(data).map(u64::from);
        }
        let end = sample.start.saturating_add(u64::from(sample.ticks));
        let said = self.frames(end).saturating_sub(self.frames(sample.start));
        Some(self.packet.map_or(said, u64::from))
    }

    /// The one of `len` frames that starts at `start` of the media.
    fn packet(&self, edit: &Edit, start: u64, len: Option<u64>, data: Box<[u8]>) -> Packet {
        let before = self.frames(edit.media.start).saturating_sub(start);
        let end = start.saturating_add(len.unwrap_or(0));
        let after = end.saturating_sub(self.frames(edit.media.end));
        let short = |frames| u32::try_from(frames).unwrap_or(u32::MAX);
        Packet {
            data,
            start: self.played_at(edit, start),
            skip_start: short(before),
            skip_end: short(after),
        }
    }
}

impl Demuxer for Mp4Demuxer {
    fn audio(&self) -> &AudioTrack {
        &self.audio
    }

    fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
        loop {
            let Some(edit) = self.edits.get(self.edit) else {
                return Ok(None);
            };
            let sample = self.samples.next().map_err(Error::Read)?;
            let Some(sample) = sample.filter(|sample| sample.start < edit.media.end) else {
                self.go_to(self.edit.saturating_add(1), 0)
                    .map_err(Error::Read)?;
                continue;
            };
            let size = usize::try_from(sample.size).unwrap_or(usize::MAX);
            let data = self.samples.bytes.at(sample.byte, size);
            let data = data.map_err(Error::Read)?;
            if data.len() < size {
                return Ok(None);
            }
            if data.is_empty() {
                // It is known to be missing.
                self.times.reset();
                continue;
            }
            let data: Box<[u8]> = data.into();
            let len = self.len(sample, &data);
            let said = self.frames(sample.start);
            let start = self.times.start(said, len);
            return Ok(Some(self.packet(edit, start, len, data)));
        }
    }

    fn seek(&mut self, to: u64) -> Result<Sought, Error> {
        let after = self
            .edits
            .partition_point(|edit| self.frames(edit.at) <= to);
        let edit = after.saturating_sub(1);
        let at = self.edits.get(edit).map_or(0, |edit| self.frames(edit.at));
        self.go_to(edit, to.saturating_sub(at))
            .map_err(Error::Read)?;
        Ok(Sought::Exactly)
    }

    fn place(&self) -> Option<(u64, u64)> {
        let place = self.samples.place()?;
        let edit = self.edits.get(self.edit)?;
        Some((self.played_at(edit, self.frames(place.tick)), place.byte))
    }
}

/// `time` by a clock of `from` ticks a second, by one of `to`, to the nearest.
fn scale(time: u64, to: u32, from: u32) -> u64 {
    let half = u128::from(from / 2);
    let scaled = u128::from(time)
        .saturating_mul(u128::from(to))
        .saturating_add(half)
        .checked_div(u128::from(from));
    u64::try_from(scaled.unwrap_or(0)).unwrap_or(u64::MAX)
}

/// What the sound is decoded to.
struct Form {
    /// Not 0.
    sample_rate: u32,
    /// 1 to [`MAX_CHANNELS`].
    channels: u8,
    packet: Option<u32>,
}

impl Form {
    /// Of `samples`, those from `start` on if there is no other way to know.
    fn of(description: &Description, samples: &mut Samples, start: u64) -> Result<Self, Error> {
        let form = if let Some((sample_rate, channels)) = description.form {
            Some(Self {
                sample_rate,
                channels,
                packet: None,
            })
        } else {
            samples.seek(start).map_err(Error::Read)?;
            let mut form = None;
            for _ in 0..LOOKED_AT {
                let Some(sample) = samples.next().map_err(Error::Read)? else {
                    break;
                };
                let size = usize::try_from(sample.size).unwrap_or(usize::MAX);
                let data = samples.bytes.at(sample.byte, size).map_err(Error::Read)?;
                form = if description.codec == AudioCodec::Aac {
                    AacForm::of(&description.extra_data, data).map(|form| Self {
                        sample_rate: form.sample_rate,
                        channels: form.channels,
                        packet: Some(form.frames),
                    })
                } else {
                    FrameHeader::parse(data).map(|header| Self {
                        sample_rate: header.sample_rate,
                        channels: header.channels,
                        packet: u32::try_from(header.frames()).ok(),
                    })
                };
                if form.is_some() {
                    break;
                }
            }
            form
        };
        form.filter(|form| form.sample_rate != 0 && (1..=MAX_CHANNELS).contains(&form.channels))
            .ok_or(Error::NotSupported)
    }
}

/// Where in the file a time of the track is: a box starts there, and all from
/// that time on is after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Place {
    tick: u64,
    byte: u64,
}

/// A track's samples, in the file's index and in its fragments.
struct Samples {
    bytes: Bytes,
    table: SampleTable,
    cursor: Cursor,
    fragments: Option<Fragments>,
}

struct Fragments {
    track: u32,
    timescale: u32,
    defaults: Defaults,
    /// Where all of the sound starts.
    start: u64,
    /// Where one starts, of those that were come by, and of others as the file
    /// says, which may be off a little. The first one always.
    places: Vec<Place>,
    /// What comes after `fragment`.
    next: Place,
    /// The one it is in, where that starts, and which of its samples is next.
    fragment: Fragment,
    from: u64,
    at: usize,
    /// The part of the file that the file itself says the length of.
    said: Option<(Place, Place)>,
}

impl Samples {
    /// The next one is the one that plays at `tick`; if there is none, about the
    /// last.
    fn seek(&mut self, tick: u64) -> Result<(), ReadError> {
        self.cursor = self.table.find(tick);
        let Some(fragments) = &mut self.fragments else {
            return Ok(());
        };
        let after = fragments.places.partition_point(|place| place.tick <= tick);
        for back in 1..=2 {
            let place = fragments.places.get(after.saturating_sub(back));
            fragments.next = place.copied().unwrap_or(fragments.next);
            fragments.fragment = Fragment::default();
            while tick >= fragments.next.tick && fragments.read(&mut self.bytes)? {}
            let first = fragments.fragment.samples.first();
            if first.is_none_or(|first| first.start <= tick) {
                break;
            }
            // What the file says is where the picture starts: the sound that
            // goes with it may be in the part before that.
        }
        let samples = &fragments.fragment.samples;
        let after = samples.partition_point(|sample| sample.start <= tick);
        fragments.at = after.saturating_sub(1);
        Ok(())
    }

    fn next(&mut self) -> Result<Option<Sample>, ReadError> {
        if let Some(sample) = self.table.next(&mut self.cursor) {
            return Ok(Some(sample));
        }
        let Some(fragments) = &mut self.fragments else {
            return Ok(None);
        };
        loop {
            if let Some(sample) = fragments.fragment.samples.get(fragments.at) {
                fragments.at = fragments.at.saturating_add(1);
                return Ok(Some(*sample));
            }
            if !fragments.read(&mut self.bytes)? {
                return Ok(None);
            }
        }
    }

    /// Where the next one is, or what has to be read for it first.
    fn place(&self) -> Option<Place> {
        if let Some(sample) = self.table.next(&mut self.cursor.clone()) {
            return Some(Place {
                tick: sample.start,
                byte: sample.byte,
            });
        }
        let fragments = self.fragments.as_ref()?;
        let sample = fragments.fragment.samples.get(fragments.at);
        Some(sample.map_or(fragments.next, |sample| Place {
            tick: sample.start,
            byte: fragments.from,
        }))
    }

    /// When the last fragment ends, if all are like the first ones: a file that
    /// is written as it is recorded doesn't say it.
    fn guess_end(&mut self) -> Result<Option<u64>, ReadError> {
        self.seek(self.table.len())?;
        let Some((len, fragments)) = self.bytes.source().byte_len().zip(self.fragments.as_ref())
        else {
            return Ok(None);
        };
        let (from, to) = if let Some(said) = fragments.said {
            said
        } else {
            let Some(first) = fragments.fragment.samples.first() else {
                return Ok(Some(self.table.len()));
            };
            // What the samples are in comes after their index.
            let data = BoxHeader::at(&mut self.bytes, fragments.next.byte)?;
            let from = Place {
                tick: if self.table.len() == 0 {
                    first.start
                } else {
                    0
                },
                byte: fragments.start,
            };
            let to = Place {
                tick: fragments.next.tick,
                byte: data.and_then(|data| data.end).unwrap_or(len),
            };
            (from, to)
        };
        let ticks = to.tick.saturating_sub(from.tick);
        let bytes = to.byte.saturating_sub(from.byte);
        let all = len.saturating_sub(from.byte);
        // Another index may be last, which is no sound.
        if all.saturating_sub(bytes) <= all / 16 {
            return Ok(Some(to.tick));
        }
        let ticks = u128::from(ticks)
            .saturating_mul(u128::from(all))
            .checked_div(u128::from(bytes))
            .and_then(|ticks| u64::try_from(ticks).ok());
        Ok(ticks.map(|ticks| from.tick.saturating_add(ticks)))
    }
}

impl Fragments {
    /// Goes on to the next one that has something of the track; there may be
    /// none.
    fn read(&mut self, bytes: &mut Bytes) -> Result<bool, ReadError> {
        while let Some(header) = BoxHeader::at(bytes, self.next.byte)? {
            let place = self.next;
            let Some(end) = header.end else {
                break;
            };
            let index = matches!(&header.kind, b"moof" | b"sidx");
            let index = match index.then(|| header.read(bytes)) {
                Some(Err(Error::Read(error))) => return Err(error),
                Some(Err(_)) => break,
                Some(Ok(index)) => index,
                None => Vec::new(),
            };
            self.next.byte = end;
            if &header.kind == b"sidx" {
                self.places_said(&index, end);
            }
            if &header.kind != b"moof" {
                continue;
            }
            let fragment =
                Fragment::read(&index, place.byte, self.track, self.defaults, place.tick);
            self.next.tick = fragment.end;
            if let Some(first) = fragment.samples.first() {
                self.know(Place {
                    tick: first.start,
                    byte: place.byte,
                });
                (self.fragment, self.from, self.at) = (fragment, place.byte, 0);
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn know(&mut self, place: Place) {
        let found = self
            .places
            .binary_search_by_key(&place.tick, |place| place.tick);
        match found {
            // The later of two is nearer to what is there.
            Ok(at) => {
                if let Some(known) = self.places.get_mut(at) {
                    known.byte = known.byte.max(place.byte);
                }
            }
            Err(at) => self.places.insert(at, place),
        }
    }

    /// Takes the places that `sidx` has, which ends at `end`: how long the parts
    /// are that come after it. Each may be one with such a box of its own.
    fn places_said(&mut self, sidx: &[u8], end: u64) -> Option<()> {
        let (version, _, mut fields) = Fields::versioned(sidx)?;
        // For which track.
        fields.u32()?;
        let timescale = fields.u32()?;
        let wide = version != 0;
        let mut time = fields.number(wide)?;
        let mut byte = end.saturating_add(fields.number(wide)?);
        let count = fields.u32()? & 0xffff;
        let place = |time, byte| Place {
            tick: scale(time, self.timescale, timescale),
            byte,
        };
        let from = place(time, byte);
        let mut places = Vec::new();
        for _ in 0..count {
            places.push(place(time, byte));
            byte = byte.saturating_add(u64::from(fields.u32()? & 0x7fff_ffff));
            time = time.saturating_add(u64::from(fields.u32()?));
            // Whether a decoder can start there: of sound it can.
            fields.u32()?;
        }
        self.said.get_or_insert((from, place(time, byte)));
        for place in places {
            self.know(place);
        }
        Some(())
    }
}
