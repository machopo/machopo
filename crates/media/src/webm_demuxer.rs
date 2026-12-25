//! WebM files taken apart (Chromium has FFmpeg's `matroskadec.c`).
//!
//! Such a file is a list of clusters, each a few seconds of all of its tracks,
//! in blocks. It may have an index of the clusters, mostly at its end. One that
//! is written as it is recorded has none, nor says how long it or any cluster
//! is.

use std::collections::VecDeque;
use std::time::Duration;

use base::numerics::clamp_round;
use media_base::vp9::FrameHeader;
use protocol::audio::MAX_CHANNELS;

use crate::audio::{AudioPacket, AudioTrack};
use crate::bytes::Bytes;
use crate::demuxer::{Demuxer, Packet, Sought, Tracks};
use crate::ebml::{Element, Number, elements, find, float, unsigned};
use crate::fields::Fields;
use crate::packet_times::{PacketTimes, last_while, scale, time_of};
use crate::places::{Place, Places};
use crate::video::{VideoConfig, VideoPacket};
use crate::vorbis::{Vorbis, laced};
use crate::vp9;
use crate::webm_track::{NANOSECONDS, PictureTrack, SoundTrack, has_pictures};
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
const BLOCK_DURATION: u32 = 0x9b;
const DISCARD_PADDING: u32 = 0x75a2;
const CUES: u32 = 0x1c53_bb6b;
const CUE_POINT: u32 = 0xbb;
const CUE_TIME: u32 = 0xb3;
const CUE_TRACK_POSITIONS: u32 = 0xb7;
const CUE_TRACK: u32 = 0xf7;
const CUE_CLUSTER_POSITION: u32 = 0xf1;

/// The most that is needed to know what a block has: which track's it is, when
/// it is played, how long each of up to 256 packets is, and what its first one
/// says of itself.
const BLOCK_HEADER: usize = 4_096;

/// A longer one isn't read, for all of a packet is kept at once: that of any
/// sound is far shorter, and so is that of any picture.
const MOST_BLOCK: usize = 16 * 1024 * 1024;

/// How much later than what goes with it a block may come, in nanoseconds.
/// Blocks are to be in the order of their times, whichever track they are of.
const MOST_APART: u64 = 1_000_000_000;

/// How much of what is before a moment its sound needs at least, in nanoseconds:
/// of Opus it is 80 ms (RFC 7845), of Vorbis a packet, which is of up to 8,192
/// frames.
const LEAST_BEFORE: u64 = 200_000_000;

pub(crate) struct WebmDemuxer {
    blocks: Blocks,
    sound: Option<Sound>,
    pictures: Option<Pictures>,
    /// The latest time of those blocks that were read since it was sent
    /// elsewhere.
    passed: u64,
    /// There are no more.
    is_over: bool,
}

struct Sound {
    track: AudioTrack,
    vorbis: Option<Vorbis>,
    times: PacketTimes,
    /// How many frames at the start are only what the encoder needed, and which
    /// of those that the packets have is the first one of the track.
    before: u64,
    start: u64,
    /// And which is the first one that is sound; none if that hasn't been read yet.
    first: Option<u64>,
    /// What is read is all from the start of the file on.
    is_from_start: bool,
    /// Where the last packet ends in the track.
    end: u64,
}

struct Pictures {
    config: VideoConfig,
    /// When the file starts.
    began: u64,
    /// How many nanoseconds each is shown for: as the file says, or as the last
    /// one was.
    said: Option<u64>,
    was: u64,
    /// When the last one is shown that was read since they were sent elsewhere.
    last: Option<u64>,
    /// When the last one is shown that was read that is made from no other, and
    /// where its cluster is.
    key: Option<Place>,
    /// When the last one ends, and how long they are, as far as is known.
    end: Duration,
    len: Option<Duration>,
}

impl WebmDemuxer {
    /// Of the file that `bytes` has from `start` on.
    pub(crate) fn open(bytes: Bytes, start: u64, tracks: Tracks) -> Result<Self, Error> {
        let (mut blocks, info) = Blocks::open(bytes, start, tracks)?;
        let (first_sound, first_picture) = blocks.look_ahead().map_err(Error::Read)?;
        if first_picture.is_some_and(|picture| !vp9::is_supported(picture.profile)) {
            return Err(Error::NotSupported);
        }
        let began = blocks.began.unwrap_or(0);
        let mut sound = None;
        if let Some(track) = info.sound {
            sound = Some(Sound::open(track, &mut blocks, first_sound).map_err(Error::Read)?);
        }
        let pictures = info.pictures.map(|track| Pictures {
            config: track.config,
            began,
            said: track.duration,
            was: 0,
            last: None,
            key: None,
            end: Duration::ZERO,
            // How long the file is, whichever of its tracks is as long.
            len: info.duration.map(|end| since(began, end)),
        });
        if let (Some(sound), None) = (&mut sound, &pictures) {
            let said = info.duration.map(|end| sound.frames(end));
            sound.track.frames = said.map(|end| end.saturating_sub(sound.start));
        }

        let source = blocks.bytes.source();
        let is_there = source
            .byte_len()
            .is_some_and(|len| source.available(0) >= len);
        let mut demuxer = Self {
            blocks,
            sound,
            pictures,
            passed: 0,
            is_over: false,
        };
        // To go through it is quick then.
        if info.duration.is_none() && is_there {
            while demuxer.next_packet()?.is_some() {}
            if let Some(sound) = &mut demuxer.sound {
                sound.track.frames = Some(sound.end);
            }
            if let Some(pictures) = &mut demuxer.pictures {
                pictures.len = Some(pictures.end);
            }
            demuxer.go_to(0).map_err(Error::Read)?;
        }
        Ok(demuxer)
    }

    /// What is next is a second before frame `to`: more than its codecs need. Of
    /// pictures it is the last one before it that is made from no other.
    fn go_to(&mut self, to: u64) -> Result<(), ReadError> {
        let rate = self.rate();
        self.passed = 0;
        self.is_over = false;
        let shown = self.pictures.as_mut().map(|pictures| {
            pictures.last = None;
            let tick = last_while(to, NANOSECONDS, rate);
            pictures.began.saturating_add(tick)
        });
        let from = self.sound.as_mut().map(|sound| sound.go_to(to));
        self.blocks.seek(from, shown)
    }

    /// From which time on there may be blocks that haven't been read.
    fn read_to(&self) -> u64 {
        self.passed.saturating_sub(MOST_APART)
    }
}

/// `time`, since the file `began`.
fn since(began: u64, time: u64) -> Duration {
    time_of(time.saturating_sub(began), NANOSECONDS)
}

impl Demuxer for WebmDemuxer {
    fn audio(&self) -> Option<&AudioTrack> {
        self.sound.as_ref().map(|sound| &sound.track)
    }

    fn video(&self) -> Option<&VideoConfig> {
        self.pictures.as_ref().map(|pictures| &pictures.config)
    }

    fn video_len(&self) -> Option<Duration> {
        self.pictures.as_ref()?.len
    }

    fn audio_to(&self) -> Option<u64> {
        let sound = self.sound.as_ref().filter(|_| !self.is_over)?;
        self.pictures.as_ref()?;
        Some(sound.frames(self.read_to()).saturating_sub(sound.start))
    }

    fn video_to(&self) -> Option<Duration> {
        let pictures = self.pictures.as_ref().filter(|_| !self.is_over)?;
        // No two are shown at once.
        let after = |last| since(pictures.began, last).saturating_add(Duration::from_micros(1));
        let next = pictures.last.map_or(Duration::ZERO, after);
        Some(next.max(since(pictures.began, self.read_to())))
    }

    fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
        loop {
            let coded = self.blocks.next().map_err(Error::Read)?;
            let Some(coded) = coded else {
                break;
            };
            let data = self.blocks.data(coded).map_err(Error::Read)?;
            if data.len() < coded.size {
                break;
            }
            self.passed = self.passed.max(coded.time);
            let packet = match (coded.of, &mut self.sound, &mut self.pictures) {
                (Of::Sound, Some(sound), _) => sound.packet(coded, data).map(Packet::Audio),
                (Of::Pictures(_), _, Some(pictures)) => {
                    pictures.packet(coded, data).map(Packet::Video)
                }
                _ => None,
            };
            if packet.is_some() {
                return Ok(packet);
            }
        }
        self.is_over = true;
        Ok(None)
    }

    fn seek(&mut self, to: u64) -> Result<Sought, Error> {
        self.go_to(to).map_err(Error::Read)?;
        Ok(Sought::Exactly)
    }

    fn place(&self) -> Option<(u64, u64)> {
        if let Some(pictures) = &self.pictures {
            let Place { tick, byte } = pictures.key?;
            let since = tick.saturating_sub(pictures.began);
            let Some(sound) = &self.sound else {
                return Some((scale(since, self.rate(), NANOSECONDS), byte));
            };
            // The sound that goes with it needs what is before it.
            let moment = sound.frames(since.saturating_add(LEAST_BEFORE));
            let from = self.blocks.places.before(tick, 0).byte;
            return (!sound.is_from_start(moment)).then_some((moment, byte.min(from)));
        }
        let sound = self.sound.as_ref()?;
        let Place { tick, byte } = self.blocks.cluster;
        Some((sound.frames(tick).saturating_sub(sound.start), byte))
    }
}

impl Sound {
    /// Of a file that has `blocks`, of which the first one of the track is `first`,
    /// if that isn't far.
    fn open(
        track: SoundTrack,
        blocks: &mut Blocks,
        first: Option<Coded>,
    ) -> Result<Self, ReadError> {
        let SoundTrack {
            config,
            delay,
            mut vorbis,
            ..
        } = track;
        let rate = config.sample_rate;
        // Vorbis's first packet is only for the next one.
        let unheard = match (&mut vorbis, first) {
            (Some(vorbis), Some(first)) => {
                vorbis.reset(true);
                vorbis.frames(blocks.data(first)?).map_or(0, u64::from)
            }
            _ => 0,
        };
        if let Some(vorbis) = &mut vorbis {
            vorbis.reset(true);
        }
        let before = delay.unwrap_or(unheard);
        // One that was cut out of another may have its times still.
        let began = scale(blocks.began.unwrap_or(0), rate, NANOSECONDS);
        let mut sound = Self {
            track: AudioTrack {
                config,
                frames: None,
            },
            vorbis,
            times: PacketTimes::new(rate),
            before,
            start: began.saturating_add(before),
            first: None,
            is_from_start: true,
            end: 0,
        };
        if let Some(first) = first {
            sound.starts(sound.frames(first.time));
        }
        Ok(sound)
    }

    /// The file says that its first packet starts at frame `said`: that may be after
    /// the picture does.
    fn starts(&mut self, said: u64) {
        let began = self.start.saturating_sub(self.before);
        self.first = Some(said.max(began).saturating_add(self.before));
    }

    /// How many frames there are until `time`.
    fn frames(&self, time: u64) -> u64 {
        scale(time, self.track.config.sample_rate, NANOSECONDS)
    }

    /// Whether all of it is wanted for what is heard from frame `to` on.
    fn is_from_start(&self, to: u64) -> bool {
        to < u64::from(self.track.config.sample_rate)
    }

    /// Returns from when on it is wanted for what is heard from frame `to` on.
    fn go_to(&mut self, to: u64) -> u64 {
        let rate = self.track.config.sample_rate;
        self.is_from_start = self.is_from_start(to);
        self.times.reset();
        if let Some(vorbis) = &mut self.vorbis {
            vorbis.reset(self.is_from_start);
        }
        if self.is_from_start {
            return 0;
        }
        let from = to.saturating_sub(u64::from(rate));
        scale(self.start.saturating_add(from), NANOSECONDS, rate)
    }

    /// The packet that `coded` is; none if there is nothing in it.
    fn packet(&mut self, coded: Coded, data: &[u8]) -> Option<AudioPacket> {
        if data.is_empty() {
            // It is known to be missing.
            self.times.reset();
            return None;
        }
        let len = match &mut self.vorbis {
            Some(vorbis) => vorbis.frames(data),
            None => opus::frames(data),
        };
        let len = len.map(u64::from);
        let said = self.frames(coded.time);
        if self.is_from_start && self.first.is_none() {
            self.starts(said);
        }
        let start = if coded.follows {
            self.times.follow(said, len)
        } else {
            self.times.start(said, len)
        };
        let len = len.unwrap_or(0);
        let after = self.frames(coded.discarded).min(len);
        let end = start.saturating_add(len).saturating_sub(after);
        self.end = end.saturating_sub(self.start);
        let from = start.max(self.first.unwrap_or(self.start));
        let short = |frames| u32::try_from(frames).unwrap_or(u32::MAX);
        Some(AudioPacket {
            data: data.into(),
            start: from.saturating_sub(self.start),
            skip_start: short(from.saturating_sub(start)),
            skip_end: short(after),
        })
    }
}

impl Pictures {
    /// The packet that `coded` is; none if there is nothing in it.
    fn packet(&mut self, coded: Coded, data: &[u8]) -> Option<VideoPacket> {
        if data.is_empty() {
            return None;
        }
        let is_shown = self.config.is_shown(data);
        if is_shown {
            let last = self.last.replace(coded.time);
            let after = last.map_or(0, |last| coded.time.saturating_sub(last));
            if after > 0 {
                self.was = after;
            }
        }
        let shown_for = coded.duration.or(self.said).unwrap_or(self.was);
        let time = since(self.began, coded.time);
        let end = since(self.began, coded.time.saturating_add(shown_for));
        if is_shown {
            self.end = self.end.max(end);
        }
        let is_key = coded.is_key();
        if is_key {
            self.key = Some(Place {
                tick: coded.time,
                byte: coded.cluster,
            });
        }
        Some(VideoPacket {
            data: data.into(),
            time: is_shown.then_some(time),
            duration: end.saturating_sub(time),
            is_key,
        })
    }
}

/// Which track a packet is of.
#[derive(Debug, Clone, Copy)]
enum Of {
    Sound,
    /// With what it says of itself, if that is anything.
    Pictures(Option<FrameHeader>),
}

/// A packet, as it is in the file.
#[derive(Debug, Clone, Copy)]
struct Coded {
    of: Of,
    byte: u64,
    size: usize,
    /// Where the cluster starts that it is in.
    cluster: u64,
    /// When it is played, for how long, if that is said, and how much of its end
    /// isn't, in nanoseconds.
    time: u64,
    duration: Option<u64>,
    discarded: u64,
    /// It is in the block of the one before it, which has a time for all.
    follows: bool,
}

impl Coded {
    /// Whether it is a picture that is made from no other.
    fn is_key(&self) -> bool {
        matches!(self.of, Of::Pictures(Some(header)) if header.is_key)
    }
}

/// What a file says before its first cluster.
struct Info {
    /// Those that are played: one of them at least.
    sound: Option<SoundTrack>,
    pictures: Option<PictureTrack>,
    /// When it ends, in nanoseconds.
    duration: Option<u64>,
}

/// The packets of the tracks that are played, in the file's clusters.
struct Blocks {
    bytes: Bytes,
    /// The numbers of those tracks.
    sound: Option<u64>,
    pictures: Option<u64>,
    /// How many nanoseconds a tick of the file's clock is.
    tick: u64,
    /// Where the places start that the file says.
    segment: u64,
    /// Where an index is that wasn't read yet.
    cues: Option<u64>,
    /// Of clusters, by nanoseconds. If there are pictures, all of those that are made
    /// from no other are known up to the last one of these, or as many as the file
    /// says.
    places: Places,
    /// Of the clusters that have those, by when they are shown.
    keys: Places,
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
    /// What sound is before this isn't wanted.
    from: u64,
    /// Nor are pictures before the first one from then on that is made from no
    /// other; none once that was read.
    key_from: Option<u64>,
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

        let (mut sound, mut pictures) = (None, None);
        let (mut duration, mut tick) = (None, 1_000_000);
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
                        pictures = PictureTrack::read(&entries);
                        if pictures.is_none() {
                            return Err(Error::NotSupported);
                        }
                    }
                    let is_one = |track: &SoundTrack| {
                        let config = &track.config;
                        config.sample_rate != 0 && (1..=MAX_CHANNELS).contains(&config.channels)
                    };
                    sound = SoundTrack::read(&entries).filter(is_one);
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

        if sound.is_none() && pictures.is_none() {
            return Err(Error::NotSupported);
        }
        let first = Place {
            tick: 0,
            byte: position,
        };
        let mut blocks = Self {
            bytes,
            sound: sound.as_ref().map(|track| track.number),
            pictures: pictures.as_ref().map(|track| track.number),
            tick,
            segment,
            cues,
            places: Places::new(first),
            keys: Places::new(first),
            next: position,
            entered: position,
            cluster: first,
            began: None,
            rest: VecDeque::new(),
            from: 0,
            key_from: Some(0),
        };
        blocks.index(&index);
        let duration = duration
            .map(|duration| duration * tick as f64)
            .filter(|duration| *duration > 0.0)
            .map(clamp_round);
        let info = Info {
            sound,
            pictures,
            duration,
        };
        Ok((blocks, info))
    }

    /// The first packet of the sound, and what the first picture says of itself.
    /// They are next all the same. If there are pictures, neither is looked for far
    /// from where the file starts.
    fn look_ahead(&mut self) -> Result<(Option<Coded>, Option<FrameHeader>), ReadError> {
        let (mut sound, mut picture) = (None, None);
        let mut ahead = VecDeque::new();
        while (sound.is_none() && self.sound.is_some())
            || (picture.is_none() && self.pictures.is_some())
        {
            let Some(coded) = self.next()? else {
                break;
            };
            ahead.push_back(coded);
            match coded.of {
                Of::Sound => sound = sound.or(Some(coded)),
                Of::Pictures(header) => picture = picture.or(header),
            }
            let began = self.began.unwrap_or(0);
            if self.pictures.is_some() && coded.time > began.saturating_add(MOST_APART) {
                break;
            }
        }
        ahead.append(&mut self.rest);
        self.rest = ahead;
        Ok((sound, picture))
    }

    /// Takes the places that `cues` has: of clusters, by when what is in them
    /// can be shown from. The sound may be a little ahead of that, but not by
    /// as much as is read before what is wanted.
    fn index(&mut self, cues: &[u8]) {
        let (mut places, mut keys) = (Vec::new(), Vec::new());
        for (_, point) in elements(cues).filter(|(id, _)| *id == CUE_POINT) {
            let Some(time) = find(point, CUE_TIME).and_then(unsigned) else {
                continue;
            };
            for (_, positions) in elements(point).filter(|(id, _)| *id == CUE_TRACK_POSITIONS) {
                let said = |id| find(positions, id).and_then(unsigned);
                let Some(byte) = said(CUE_CLUSTER_POSITION) else {
                    continue;
                };
                let place = Place {
                    tick: time.saturating_mul(self.tick),
                    byte: self.segment.saturating_add(byte),
                };
                places.push(place);
                if self.pictures.is_some() && said(CUE_TRACK) == self.pictures {
                    keys.push(place);
                }
            }
        }
        // What it says of other tracks doesn't lead to a picture.
        if self.pictures.is_none() || !keys.is_empty() {
            self.places.know_all(places.into_iter());
        }
        self.keys.know_all(keys.into_iter());
    }

    /// The next packets are those of the sound from `from` on, and pictures from the
    /// last one on that is made from no other, of those that are there by `shown`;
    /// if there are such tracks.
    fn seek(&mut self, from: Option<u64>, shown: Option<u64>) -> Result<(), ReadError> {
        self.rest.clear();
        // What is near what is known is looked for from there: an index may be far
        // away.
        let wanted = from.or(shown).unwrap_or(0);
        if let Some(cues) = self.cues
            && wanted > self.places.last().tick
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

        let mut place = from.map(|from| self.place_of_sound(from, from));
        if let Some(shown) = shown {
            self.look_for_keys(shown)?;
            let key = self.keys.before(shown, 0);
            self.key_from = Some(key.tick);
            // It goes on from where it needs to, not from a second before.
            let least = shown.saturating_sub(LEAST_BEFORE);
            let sound = from.map(|from| self.place_of_sound(from, least));
            place = sound.filter(|sound| sound.byte < key.byte).or(Some(key));
        }
        self.from = from.unwrap_or(0);
        self.next = place.map_or(self.next, |place| place.byte);
        Ok(())
    }

    /// From where on there is all sound from `least` on; or all there is, if it is
    /// wanted `from` its start on: more than one cluster may start then.
    fn place_of_sound(&self, from: u64, least: u64) -> Place {
        if from == 0 {
            self.places.first()
        } else {
            self.places.before(least, 0)
        }
    }

    /// Goes on from the last cluster that is known until `shown`, to know which
    /// pictures by then are made from no other.
    fn look_for_keys(&mut self, shown: u64) -> Result<(), ReadError> {
        let last = self.places.last();
        if shown < last.tick {
            return Ok(());
        }
        self.next = last.byte;
        // The pictures may be over.
        let far = shown.saturating_add(MOST_APART);
        let is_by_then = |coded: Coded| matches!(coded.of, Of::Pictures(_)) && coded.time >= shown;
        while self.step()? {
            if self.rest.drain(..).any(is_by_then) || self.cluster.tick > far {
                break;
            }
        }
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
                let is_wanted = match (coded.of, self.key_from) {
                    (Of::Sound, _) => coded.time >= self.from,
                    (Of::Pictures(_), None) => true,
                    (Of::Pictures(_), Some(from)) => coded.is_key() && coded.time >= from,
                };
                if !is_wanted {
                    continue;
                }
                if matches!(coded.of, Of::Pictures(_)) {
                    self.key_from = None;
                }
                return Ok(Some(coded));
            }
            if !self.step()? {
                return Ok(None);
            }
        }
    }

    /// Goes on by an element, which may have packets; false if there are none.
    fn step(&mut self) -> Result<bool, ReadError> {
        let Some(element) = Element::at(&mut self.bytes, self.next)? else {
            return Ok(false);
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
            SIMPLE_BLOCK => self.block(element, None, 0)?,
            BLOCK_GROUP => self.group(element)?,
            _ => {}
        }
        // The length of nothing else may be unknown.
        let Some(next) = next else {
            return Ok(false);
        };
        self.next = next;
        Ok(true)
    }

    /// Takes the block of a group, which may say more of it.
    fn group(&mut self, group: Element) -> Result<(), ReadError> {
        let (mut block, mut duration, mut discarded) = (None, None, 0);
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
                BLOCK_DURATION => {
                    let ticks = unsigned(&self.number(element)?);
                    duration = ticks.map(|ticks| ticks.saturating_mul(self.tick));
                }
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
        block.map_or(Ok(()), |block| self.block(block, duration, discarded))
    }

    /// Takes the packets that `block` has, if they are of a track that is played.
    fn block(
        &mut self,
        block: Element,
        duration: Option<u64>,
        discarded: u64,
    ) -> Result<(), ReadError> {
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
        let is_sound = Some(track.value) == self.sound;
        if !(is_sound || Some(track.value) == self.pictures) || len > MOST_BLOCK {
            return Ok(());
        }
        let before = start.len().saturating_sub(fields.0.len());
        let Some(sizes) = sizes(&mut fields, len.saturating_sub(before)) else {
            return Ok(());
        };
        let of = if is_sound {
            Of::Sound
        } else {
            Of::Pictures(FrameHeader::read(fields.0))
        };
        let all = sizes
            .iter()
            .fold(0_u64, |all, size| all.saturating_add(*size as u64));
        let mut coded = Coded {
            of,
            byte: end.saturating_sub(all),
            size: 0,
            cluster: self.cluster.byte,
            time,
            duration,
            discarded: 0,
            follows: false,
        };
        if coded.is_key() {
            self.keys.know(Place {
                tick: time,
                byte: coded.cluster,
            });
        }
        let last = sizes.len().saturating_sub(1);
        for (at, size) in sizes.into_iter().enumerate() {
            coded.size = size;
            coded.discarded = if at == last { discarded } else { 0 };
            self.rest.push_back(coded);
            coded.byte = coded.byte.saturating_add(size as u64);
            coded.follows = true;
            if !is_sound {
                // What the others say wasn't read.
                coded.of = Of::Pictures(None);
            }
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
