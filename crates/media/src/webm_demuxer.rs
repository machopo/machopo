//! WebM files taken apart (Chromium has FFmpeg's `matroskadec.c`).
//!
//! Such a file is a list of clusters, each a few seconds of all of its tracks,
//! in blocks. It may have an index of the clusters, mostly at its end. One that
//! is written as it is recorded has none, nor says how long it or any cluster
//! is.

use std::collections::VecDeque;

use base::numerics::clamp_round;
use protocol::audio::MAX_CHANNELS;

use crate::audio::{AudioPacket, AudioTrack};
use crate::bytes::Bytes;
use crate::demuxer::{Demuxer, Packet, Sought, Tracks};
use crate::ebml::{Element, Number, elements, find, float, unsigned};
use crate::fields::Fields;
use crate::packet_times::{PacketTimes, scale};
use crate::places::{Place, Places};
use crate::vorbis::{Vorbis, laced};
use crate::webm_track::{NANOSECONDS, Track, has_pictures};
use crate::{Error, Jumps, ReadError, opus};

const SEGMENT: u32 = 0x1853_8067;
const SEEK_HEAD: u32 = 0x114d_9b74;
const SEEK: u32 = 0x4dbb;
const SEEK_ID: u32 = 0x53ab;
const SEEK_POSITION: u32 = 0x53ac;
const INFO: u32 = 0x1549_a966;
const TIMESTAMP_SCALE: u32 = 0x2a_d7b1;
const DURATION: u32 = 0x4489;
const TRACKS: u32 = 0x1654_ae6b;
const CLUSTER: u32 = 0x1f43_b675;
const TIMESTAMP: u32 = 0xe7;
const SIMPLE_BLOCK: u32 = 0xa3;
const BLOCK_GROUP: u32 = 0xa0;
const BLOCK: u32 = 0xa1;
const DISCARD_PADDING: u32 = 0x75a2;
const CUES: u32 = 0x1c53_bb6b;
const CUE_POINT: u32 = 0xbb;
const CUE_TIME: u32 = 0xb3;
const CUE_TRACK_POSITIONS: u32 = 0xb7;
const CUE_CLUSTER_POSITION: u32 = 0xf1;

/// The most that is needed to know what a block has: which track's it is, when
/// it is played, and how long each of up to 256 packets is.
const BLOCK_HEADER: usize = 4_096;

/// A longer one isn't read, for all of a packet is kept at once: that of any
/// sound is far shorter.
const MOST_BLOCK: usize = 16 * 1024 * 1024;

pub(crate) struct WebmDemuxer {
    blocks: Blocks,
    audio: AudioTrack,
    vorbis: Option<Vorbis>,
    times: PacketTimes,
    /// Which of the frames that the packets have is the first one of the track.
    start: u64,
    /// And which is the first one that is sound.
    sound: u64,
    /// Where the last packet ends in the track.
    end: u64,
}

impl WebmDemuxer {
    /// Of the file that `bytes` has from `start` on.
    pub(crate) fn open(bytes: Bytes, start: u64, tracks: Tracks) -> Result<Self, Error> {
        let (mut blocks, info) = Blocks::open(bytes, start, tracks)?;
        let Track {
            config,
            delay,
            mut vorbis,
            ..
        } = info.track;
        let rate = config.sample_rate;
        if rate == 0 || !(1..=MAX_CHANNELS).contains(&config.channels) {
            return Err(Error::NotSupported);
        }

        let first = blocks.next().map_err(Error::Read)?;
        // One that was cut out of another may have its times still. The sound
        // may start after the picture.
        let began = scale(blocks.began.unwrap_or(0), rate, NANOSECONDS);
        let sound = first.map_or(0, |first| scale(first.time, rate, NANOSECONDS));
        // Vorbis's first packet is only for the next one.
        let unheard = match (&mut vorbis, first) {
            (Some(vorbis), Some(first)) => {
                vorbis.reset(true);
                let data = blocks.data(first).map_err(Error::Read)?;
                vorbis.frames(data).map_or(0, u64::from)
            }
            _ => 0,
        };
        let before = delay.unwrap_or(unheard);
        let start = began.saturating_add(before);
        let sound = sound.max(began).saturating_add(before);

        let source = blocks.bytes.source();
        let is_there = source
            .byte_len()
            .is_some_and(|len| source.available(0) >= len);
        let said = info.duration.map(|end| scale(end, rate, NANOSECONDS));
        // It is the next one again.
        if let Some(first) = first {
            blocks.rest.push_front(first);
        }
        if let Some(vorbis) = &mut vorbis {
            vorbis.reset(true);
        }
        let mut demuxer = Self {
            blocks,
            audio: AudioTrack {
                config,
                frames: said.map(|end| end.saturating_sub(start)),
            },
            vorbis,
            times: PacketTimes::new(rate),
            start,
            sound,
            end: 0,
        };
        // To go through it is quick then.
        if said.is_none() && is_there {
            while demuxer.next_packet()?.is_some() {}
            demuxer.audio.frames = Some(demuxer.end);
            demuxer.go_to(0).map_err(Error::Read)?;
        }
        Ok(demuxer)
    }

    /// What is next is a second before `frame`: more than its codecs need.
    fn go_to(&mut self, frame: u64) -> Result<(), ReadError> {
        let rate = self.audio.config.sample_rate;
        let is_first = frame < u64::from(rate);
        self.times.reset();
        if let Some(vorbis) = &mut self.vorbis {
            vorbis.reset(is_first);
        }
        let from = if is_first {
            0
        } else {
            let since = frame.saturating_sub(u64::from(rate));
            self.start.saturating_add(since)
        };
        self.blocks.seek(scale(from, NANOSECONDS, rate))
    }
}

impl Demuxer for WebmDemuxer {
    fn audio(&self) -> Option<&AudioTrack> {
        Some(&self.audio)
    }

    fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
        loop {
            let Some(coded) = self.blocks.next().map_err(Error::Read)? else {
                return Ok(None);
            };
            let data = self.blocks.data(coded).map_err(Error::Read)?;
            if data.len() < coded.size {
                return Ok(None);
            }
            if data.is_empty() {
                // It is known to be missing.
                self.times.reset();
                continue;
            }
            let data: Box<[u8]> = data.into();
            let len = match &mut self.vorbis {
                Some(vorbis) => vorbis.frames(&data),
                None => opus::frames(&data),
            };
            let len = len.map(u64::from);
            let rate = self.audio.config.sample_rate;
            let said = scale(coded.time, rate, NANOSECONDS);
            let start = if coded.follows {
                self.times.follow(said, len)
            } else {
                self.times.start(said, len)
            };
            let len = len.unwrap_or(0);
            let after = scale(coded.discarded, rate, NANOSECONDS).min(len);
            let end = start.saturating_add(len).saturating_sub(after);
            self.end = end.saturating_sub(self.start);
            let from = start.max(self.sound);
            let short = |frames| u32::try_from(frames).unwrap_or(u32::MAX);
            return Ok(Some(Packet::Audio(AudioPacket {
                data,
                start: from.saturating_sub(self.start),
                skip_start: short(from.saturating_sub(start)),
                skip_end: short(after),
            })));
        }
    }

    fn seek(&mut self, to: u64) -> Result<Sought, Error> {
        self.go_to(to).map_err(Error::Read)?;
        Ok(Sought::Exactly)
    }

    fn place(&self) -> Option<(u64, u64)> {
        let Place { tick, byte } = self.blocks.cluster;
        let frame = scale(tick, self.audio.config.sample_rate, NANOSECONDS);
        Some((frame.saturating_sub(self.start), byte))
    }
}

/// A packet, as it is in the file.
#[derive(Debug, Clone, Copy)]
struct Coded {
    byte: u64,
    size: usize,
    /// When it is played, and how much of its end isn't, in nanoseconds.
    time: u64,
    discarded: u64,
    /// It is in the block of the one before it, which has a time for all.
    follows: bool,
}

/// What a file says before its first cluster.
struct Info {
    track: Track,
    /// When it ends, in nanoseconds.
    duration: Option<u64>,
}

/// A track's packets, in the file's clusters.
struct Blocks {
    bytes: Bytes,
    track: u64,
    /// How many nanoseconds a tick of the file's clock is.
    tick: u64,
    /// Where the places start that the file says.
    segment: u64,
    /// Where an index is that wasn't read yet.
    cues: Option<u64>,
    /// Of clusters, by nanoseconds.
    places: Places,
    /// What comes after what was read.
    next: u64,
    /// Where the cluster starts that this is in; and the last one whose time was
    /// read, by which the times of its blocks are.
    entered: u64,
    cluster: Place,
    /// When the file starts, whichever track that is of.
    began: Option<u64>,
    /// The rest of the last block.
    rest: VecDeque<Coded>,
    /// What is before this isn't wanted.
    from: u64,
}

impl Blocks {
    fn open(mut bytes: Bytes, start: u64, tracks: Tracks) -> Result<(Self, Info), Error> {
        // What says of what kind the file is, which can only be this one.
        let header = Element::at(&mut bytes, start).map_err(Error::Read)?;
        let end = header.and_then(|header| header.end);
        let end = end.ok_or(Error::NotSupported)?;
        let segment = Element::at(&mut bytes, end).map_err(Error::Read)?;
        let segment = segment.filter(|segment| segment.id == SEGMENT);
        let segment = segment.ok_or(Error::NotSupported)?.body;

        let (mut track, mut duration, mut tick) = (None, None, 1_000_000);
        let (mut cues, mut index) = (None, Vec::new());
        let mut position = segment;
        while let Some(element) = Element::at(&mut bytes, position).map_err(Error::Read)? {
            match element.id {
                CLUSTER => break,
                INFO => {
                    let info = element.read(&mut bytes)?;
                    let said = find(&info, TIMESTAMP_SCALE).and_then(unsigned);
                    tick = said.filter(|said| *said > 0).unwrap_or(tick);
                    duration = find(&info, DURATION).and_then(float);
                }
                TRACKS => {
                    let entries = element.read(&mut bytes)?;
                    if tracks == Tracks::SoundAndPictures && has_pictures(&entries) {
                        return Err(Error::NotSupported);
                    }
                    track = Track::read(&entries);
                }
                SEEK_HEAD => {
                    let place = place_of_cues(&element.read(&mut bytes)?);
                    cues = place.map(|place| segment.saturating_add(place));
                }
                CUES => index = element.read(&mut bytes)?,
                _ => {}
            }
            position = element.end.ok_or(Error::NotSupported)?;
        }

        let track = track.ok_or(Error::NotSupported)?;
        let first = Place {
            tick: 0,
            byte: position,
        };
        let mut blocks = Self {
            bytes,
            track: track.number,
            tick,
            segment,
            cues,
            places: Places::new(first),
            next: position,
            entered: position,
            cluster: first,
            began: None,
            rest: VecDeque::new(),
            from: 0,
        };
        blocks.index(&index);
        let duration = duration
            .map(|duration| duration * tick as f64)
            .filter(|duration| *duration > 0.0)
            .map(clamp_round);
        Ok((blocks, Info { track, duration }))
    }

    /// Takes the places that `cues` has: of clusters, by when what is in them
    /// can be shown from. The sound may be a little ahead of that, but not by
    /// as much as is read before what is wanted.
    fn index(&mut self, cues: &[u8]) {
        let points = elements(cues).filter(|(id, _)| *id == CUE_POINT);
        let places = points.filter_map(|(_, point)| {
            let time = unsigned(find(point, CUE_TIME)?)?;
            let positions = find(point, CUE_TRACK_POSITIONS)?;
            let byte = unsigned(find(positions, CUE_CLUSTER_POSITION)?)?;
            Some(Place {
                tick: time.saturating_mul(self.tick),
                byte: self.segment.saturating_add(byte),
            })
        });
        self.places.know_all(places);
    }

    /// The next packet is the first one from `time` on.
    fn seek(&mut self, time: u64) -> Result<(), ReadError> {
        self.rest.clear();
        self.from = time;
        if let Some(cues) = self.cues
            && time > self.places.last().tick
            && self.bytes.source().can_jump() != Jumps::No
        {
            let element = Element::at(&mut self.bytes, cues)?;
            let element = element.filter(|element| element.id == CUES);
            match element.map(|element| element.read(&mut self.bytes)) {
                Some(Ok(cues)) => self.index(&cues),
                Some(Err(Error::Read(error))) => return Err(error),
                _ => {}
            }
            self.cues = None;
        }
        self.next = self.places.before(time, 0).byte;
        Ok(())
    }

    /// What a cluster's `Timestamp` says, in nanoseconds.
    fn time(&mut self, timestamp: Element) -> Result<u64, ReadError> {
        let ticks = unsigned(&self.number(timestamp)?).unwrap_or(0);
        Ok(ticks.saturating_mul(self.tick))
    }

    /// The bytes of the number that is all of `element`.
    fn number(&mut self, element: Element) -> Result<Vec<u8>, ReadError> {
        let end = element.end.unwrap_or(element.body);
        let len = end.saturating_sub(element.body);
        self.bytes.copy(element.body, len.min(8))
    }

    fn data(&mut self, coded: Coded) -> Result<&[u8], ReadError> {
        self.bytes.at(coded.byte, coded.size)
    }

    fn next(&mut self) -> Result<Option<Coded>, ReadError> {
        loop {
            while let Some(coded) = self.rest.pop_front() {
                if coded.time >= self.from {
                    return Ok(Some(coded));
                }
            }
            let Some(element) = Element::at(&mut self.bytes, self.next)? else {
                return Ok(None);
            };
            let mut next = element.end;
            match element.id {
                CLUSTER => {
                    self.entered = self.next;
                    next = Some(element.body);
                }
                TIMESTAMP => {
                    let tick = self.time(element)?;
                    let byte = self.entered;
                    self.cluster = Place { tick, byte };
                    self.places.know(self.cluster);
                }
                SIMPLE_BLOCK => self.block(element, 0)?,
                BLOCK_GROUP => self.group(element)?,
                _ => {}
            }
            // The length of nothing else may be unknown.
            let Some(next) = next else {
                return Ok(None);
            };
            self.next = next;
        }
    }

    /// Takes the block of a group, which may say more of it.
    fn group(&mut self, group: Element) -> Result<(), ReadError> {
        let (mut block, mut discarded) = (None, 0);
        let mut position = group.body;
        while group.end.is_some_and(|end| position < end) {
            let Some(element) = Element::at(&mut self.bytes, position)? else {
                break;
            };
            let Some(end) = element.end else {
                break;
            };
            match element.id {
                BLOCK => block = Some(element),
                DISCARD_PADDING => {
                    let data = self.number(element)?;
                    // Below 0 it would be of the start.
                    let below = data.first().is_some_and(|byte| byte & 0x80 != 0);
                    discarded = unsigned(&data).filter(|_| !below).unwrap_or(0);
                }
                _ => {}
            }
            position = end;
        }
        block.map_or(Ok(()), |block| self.block(block, discarded))
    }

    /// Takes the packets that `block` has, if they are of the track.
    fn block(&mut self, block: Element, discarded: u64) -> Result<(), ReadError> {
        let end = block.end.unwrap_or(block.body);
        let len = usize::try_from(end.saturating_sub(block.body)).unwrap_or(usize::MAX);
        let start = self.bytes.at(block.body, len.min(BLOCK_HEADER))?;
        let mut fields = Fields(start);
        let track = Number::read(&mut fields);
        let (Some(track), Some(ticks)) = (track, fields.u16()) else {
            return Ok(());
        };
        let since = i64::from(ticks.cast_signed()).saturating_mul(self.tick.cast_signed());
        let time = self.cluster.tick.saturating_add_signed(since);
        self.began.get_or_insert(time);
        if track.value != self.track || len > MOST_BLOCK {
            return Ok(());
        }
        let before = start.len().saturating_sub(fields.0.len());
        let Some(sizes) = sizes(&mut fields, len.saturating_sub(before)) else {
            return Ok(());
        };
        let all = sizes
            .iter()
            .fold(0_u64, |all, size| all.saturating_add(*size as u64));
        let mut byte = end.saturating_sub(all);
        let last = sizes.len().saturating_sub(1);
        for (at, size) in sizes.into_iter().enumerate() {
            self.rest.push_back(Coded {
                byte,
                size,
                time,
                discarded: if at == last { discarded } else { 0 },
                follows: at > 0,
            });
            byte = byte.saturating_add(size as u64);
        }
        Ok(())
    }
}

/// Where the `Cues` are, by a `SeekHead`.
fn place_of_cues(seek_head: &[u8]) -> Option<u64> {
    let seeks = elements(seek_head).filter(|(id, _)| *id == SEEK);
    let of_cues = |seek: &&[u8]| find(seek, SEEK_ID).and_then(unsigned) == Some(u64::from(CUES));
    let seek = seeks.map(|(_, seek)| seek).find(of_cues)?;
    unsigned(find(seek, SEEK_POSITION)?)
}

/// How long each packet of a block is, with `fields` after its time, and `len`
/// bytes from there on; none if it is broken.
fn sizes(fields: &mut Fields, len: usize) -> Option<Vec<usize>> {
    let all = fields.0.len();
    let lacing = fields.u8()? & 0x06;
    let mut sizes = Vec::new();
    // The last one has what is left.
    let others = if lacing == 0 { 0 } else { fields.u8()? };
    match lacing {
        0x02 => {
            for _ in 0..others {
                sizes.push(laced(fields)?);
            }
        }
        0x06 => {
            let mut size = 0_i64;
            for at in 0..others {
                let number = Number::read(fields)?;
                // After the first it is by how much each is longer.
                let middle = if at == 0 { 0 } else { number.most / 2 };
                let more = number.value.cast_signed();
                size = size.checked_add(more.checked_sub(middle.cast_signed())?)?;
                sizes.push(usize::try_from(size).ok()?);
            }
        }
        _ => {}
    }
    let mut left = len.checked_sub(all.checked_sub(fields.0.len())?)?;
    if lacing == 0x04 {
        let count = usize::from(others).checked_add(1)?;
        sizes.resize(usize::from(others), left.checked_div(count)?);
    }
    for size in &sizes {
        left = left.checked_sub(*size)?;
    }
    sizes.push(left);
    Some(sizes)
}
