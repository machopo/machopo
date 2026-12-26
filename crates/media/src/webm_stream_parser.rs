//! WebM that a page gives piece by piece, in clusters (MSE's "WebM Byte Stream
//! Format"; Chromium's `media::WebMStreamParser` and `media::WebMClusterParser`).
//!
//! What is in it comes out the same however it was cut into pieces.

use std::collections::VecDeque;
use std::ops::ControlFlow;

use media_base::vp9::FrameHeader;

use crate::ebml::{Element, Number, elements, unsigned};
use crate::fields::Fields;
use crate::packet_times::{MICROSECONDS, most_off, scale, time_of};
use crate::stream_parser::{ByteQueue, CodedFrame, InitSegment, Parsed, StreamParser, TrackKind};
use crate::video::VideoConfig;
use crate::vorbis::Vorbis;
use crate::webm_demuxer::{
    BLOCK, BLOCK_DURATION, BLOCK_GROUP, CLUSTER, CUES, DISCARD_PADDING, INFO, SEEK_HEAD, SEGMENT,
    SIMPLE_BLOCK, TIMESTAMP, TRACKS, discarded,
};
use crate::webm_track::{
    NANOSECONDS, PictureTrack, SegmentInfo, SoundTrack, has_pictures, has_sound, numbers,
};
use crate::{Error, opus};

const EBML: u32 = 0x1a45_dfa3;
const CHAPTERS: u32 = 0x1043_a770;
const TAGS: u32 = 0x1254_c367;
const ATTACHMENTS: u32 = 0x1941_a469;
const VOID: u32 = 0xec;
const CRC_32: u32 = 0xbf;
const POSITION: u32 = 0xa7;
const PREV_SIZE: u32 = 0xab;
const SILENT_TRACKS: u32 = 0x5854;
const REFERENCE_BLOCK: u32 = 0xfb;

/// What isn't in a cluster: one that doesn't say how long it is ends where one of
/// these starts.
const OUTSIDE: [u32; 10] = [
    EBML,
    SEGMENT,
    SEEK_HEAD,
    INFO,
    TRACKS,
    CLUSTER,
    CUES,
    CHAPTERS,
    TAGS,
    ATTACHMENTS,
];

/// How long a frame is taken to be that nothing is known of, in microseconds: of sound,
/// and a picture. (Chromium's.)
const SOUND_LEN: i64 = 23_000;
const PICTURE_LEN: i64 = 63_000;

pub(crate) struct WebmStreamParser {
    pushed: ByteQueue,
    /// Where the next element starts.
    next: u64,
    /// Of the tracks that are to be named next.
    info: Option<SegmentInfo>,
    blocks: Blocks,
}

/// What clusters have.
#[derive(Default)]
struct Blocks {
    /// None until it is known what they are of.
    tracks: Option<Tracks>,
    /// The one that this is in the middle of.
    cluster: Option<Cluster>,
    /// In the order in which they come, for as long as it isn't known how long the first
    /// of them is.
    waiting: VecDeque<Waiting>,
}

struct Tracks {
    /// How many nanoseconds a tick of the clock is.
    tick: i64,
    sound: Option<Track>,
    pictures: Option<Track>,
    /// Of all there are, whether they are played or not.
    numbers: Vec<u64>,
}

/// One that is played. Its times are microseconds.
struct Track {
    number: u64,
    /// How much earlier it is played than its blocks say: what its encoder needed at the
    /// start is before 0.
    delay: i64,
    /// How long a frame is if its block doesn't say it, if that is said.
    duration: Option<i64>,
    /// The longest that any was.
    longest: Option<i64>,
    /// When the last one of the cluster is played.
    last: Option<i64>,
    codec: Codec,
}

enum Codec {
    Opus,
    Vorbis {
        packets: Vorbis,
        /// Where the last one ends, by the blocks.
        end: Option<i64>,
    },
    Vp9,
}

struct Cluster {
    /// None if that shows only by what comes after it.
    end: Option<u64>,
    /// By which the times of its blocks are, in ticks; none until that has come.
    time: Option<i64>,
    /// There is no more of it.
    is_over: bool,
}

struct Waiting {
    kind: TrackKind,
    frame: CodedFrame,
    /// How long it is.
    is_len_known: bool,
}

/// A block, and what is said of it besides.
struct Block<'a> {
    data: &'a [u8],
    /// Whether a decoder can start with it; it says it itself if that is none.
    is_key: Option<bool>,
    /// How many ticks it is played for, if that is said.
    duration: Option<u64>,
    /// How many nanoseconds of its end aren't.
    discarded: u64,
}

impl WebmStreamParser {
    pub(crate) fn new() -> Self {
        Self {
            pushed: ByteQueue::default(),
            next: 0,
            info: None,
            blocks: Blocks::default(),
        }
    }

    /// The element at `next`; none until enough of it has come.
    fn element(&self) -> Result<Option<Element>, Error> {
        let data = self.pushed.rest(self.next);
        let element = Element::parse(data, self.next);
        if element.is_none() && data.len() >= Element::LEN {
            return Err(Error::Malformed);
        }
        Ok(element)
    }

    /// Goes on by an element, if enough of it has come. It breaks with what that is of
    /// use for, or with nothing if there has to be more.
    fn step(&mut self) -> Result<ControlFlow<Option<Parsed>>, Error> {
        self.pushed.skip_to(self.next);
        if let Some(cluster) = &self.blocks.cluster
            && cluster.end.is_some_and(|end| self.next >= end)
        {
            self.blocks.finish()?;
            return Ok(ControlFlow::Continue(()));
        }
        let Some(element) = self.element()? else {
            return Ok(ControlFlow::Break(None));
        };
        let Some(cluster) = &self.blocks.cluster else {
            return self.outside(element);
        };
        if cluster.end.is_none() && OUTSIDE.contains(&element.id) {
            self.blocks.finish()?;
            return Ok(ControlFlow::Continue(()));
        }
        let end = element.end.ok_or(Error::Malformed)?;
        if cluster.end.is_some_and(|all| end > all) {
            return Err(Error::Malformed);
        }
        match element.id {
            TIMESTAMP | SIMPLE_BLOCK | BLOCK_GROUP => {
                let Some(data) = self.pushed.part(element.body, end) else {
                    return Ok(ControlFlow::Break(None));
                };
                match element.id {
                    TIMESTAMP => self.blocks.set_time(data)?,
                    BLOCK_GROUP => self.blocks.add(&Block::of_group(data)?)?,
                    _ => self.blocks.add(&Block {
                        data,
                        is_key: None,
                        duration: None,
                        discarded: 0,
                    })?,
                }
            }
            POSITION | PREV_SIZE | SILENT_TRACKS | VOID | CRC_32 => {}
            _ => return Err(Error::Malformed),
        }
        self.next = end;
        Ok(ControlFlow::Continue(()))
    }

    /// The same, of one that isn't in a cluster.
    fn outside(&mut self, element: Element) -> Result<ControlFlow<Option<Parsed>>, Error> {
        let mut parsed = ControlFlow::Continue(());
        self.next = match element.id {
            // Only what is in it counts: a page may go on with another one at any time.
            SEGMENT => element.body,
            CLUSTER => {
                self.blocks.tracks.as_mut().ok_or(Error::Malformed)?.enter();
                self.blocks.cluster = Some(Cluster {
                    end: element.end,
                    time: None,
                    is_over: false,
                });
                element.body
            }
            INFO | TRACKS => {
                let end = element.end.ok_or(Error::Malformed)?;
                let Some(data) = self.pushed.part(element.body, end) else {
                    return Ok(ControlFlow::Break(None));
                };
                if element.id == INFO {
                    self.info = Some(SegmentInfo::read(data));
                } else {
                    let info = self.info.take().ok_or(Error::Malformed)?;
                    let (init, tracks) = Tracks::read(&info, data)?;
                    self.blocks.tracks = Some(tracks);
                    parsed = ControlFlow::Break(Some(Parsed::Init(init)));
                }
                end
            }
            EBML | SEEK_HEAD | CUES | CHAPTERS | TAGS | ATTACHMENTS | VOID | CRC_32 => {
                element.end.ok_or(Error::Malformed)?
            }
            _ => return Err(Error::Malformed),
        };
        Ok(parsed)
    }
}

impl StreamParser for WebmStreamParser {
    fn push(&mut self, data: Vec<u8>) {
        self.pushed.push(data);
    }

    fn reset(&mut self) {
        self.pushed = ByteQueue::default();
        self.next = 0;
        self.info = None;
        self.blocks.cluster = None;
        self.blocks.waiting.clear();
    }

    fn is_in_segment(&self) -> bool {
        self.blocks.cluster.is_some()
    }

    fn next(&mut self) -> Result<Option<Parsed>, Error> {
        loop {
            if let Some(parsed) = self.blocks.next() {
                return Ok(Some(parsed));
            }
            if let ControlFlow::Break(parsed) = self.step()? {
                return Ok(parsed);
            }
        }
    }
}

impl<'a> Block<'a> {
    fn of_group(group: &'a [u8]) -> Result<Self, Error> {
        let (mut block, mut duration, mut left_out, mut is_key) = (None, None, 0, true);
        for (id, data) in elements(group) {
            match id {
                BLOCK => block = Some(data),
                BLOCK_DURATION => duration = unsigned(data),
                DISCARD_PADDING => left_out = discarded(data),
                REFERENCE_BLOCK => is_key = false,
                _ => {}
            }
        }
        Ok(Self {
            data: block.ok_or(Error::Malformed)?,
            is_key: Some(is_key),
            duration,
            discarded: left_out,
        })
    }
}

impl Blocks {
    /// The next of what came out of them, if that is all known.
    fn next(&mut self) -> Option<Parsed> {
        if self.waiting.front().is_some_and(|first| first.is_len_known) {
            let Waiting { kind, frame, .. } = self.waiting.pop_front()?;
            return Some(Parsed::Frame(kind, frame));
        }
        self.cluster.take_if(|cluster| cluster.is_over)?;
        Some(Parsed::SegmentEnd)
    }

    /// `data` is the time of the cluster.
    fn set_time(&mut self, data: &[u8]) -> Result<(), Error> {
        let time = unsigned(data).and_then(|time| i64::try_from(time).ok());
        if let Some(cluster) = &mut self.cluster {
            cluster.time = Some(time.ok_or(Error::Malformed)?);
        }
        Ok(())
    }

    /// Takes the frame that `block` has, if it is of a track that is played.
    fn add(&mut self, block: &Block) -> Result<(), Error> {
        let (Some(tracks), Some(cluster)) = (&mut self.tracks, &mut self.cluster) else {
            return Err(Error::Malformed);
        };
        let mut fields = Fields(block.data);
        let number = Number::read(&mut fields).ok_or(Error::Malformed)?.value;
        let since = fields.u16().ok_or(Error::Malformed)?.cast_signed();
        let flags = fields.u8().ok_or(Error::Malformed)?;
        let time = cluster.time.ok_or(Error::Malformed)?;
        if !tracks.numbers.contains(&number) {
            return Err(Error::Malformed);
        }
        // Several in one, which nobody has.
        if flags & 0x06 != 0 {
            return Err(Error::NotSupported);
        }
        let data = fields.0;
        let tick = tracks.tick;
        let Some((kind, track)) = tracks.track(number).filter(|_| !data.is_empty()) else {
            return Ok(());
        };

        let ticks = time.checked_add(since.into());
        let nanos = ticks.and_then(|ticks| ticks.checked_mul(tick));
        let time = nanos.ok_or(Error::Malformed)? / 1_000;
        let pts = time.saturating_sub(track.delay);
        // Those of the other track may be a little later than this one: FFmpeg goes by when
        // sound is played, not by what its block says. (Chromium takes no such file.)
        if track.last.replace(pts).is_some_and(|last| pts < last) {
            return Err(Error::Malformed);
        }
        // The last one of the track is there until this one.
        let last = self.waiting.iter_mut().rev().find(|last| last.kind == kind);
        if let Some(last) = last.filter(|last| !last.is_len_known) {
            last.frame.duration = pts.saturating_sub(last.frame.pts);
            last.is_len_known = true;
            track.know(last.frame.duration);
        }
        let said = || Some(block.duration?.saturating_mul(tick.cast_unsigned()) / 1_000);
        let said = || said().map(|said| i64::try_from(said).unwrap_or(i64::MAX));
        let len = track.len_of(data, time).or_else(said).or(track.duration);
        if let Some(len) = len {
            track.know(len);
        }
        let all = len.unwrap_or(0);
        let left_out = i64::try_from(block.discarded / 1_000).unwrap_or(i64::MAX);
        let left_out = left_out.min(all);
        let is_said = || block.is_key.unwrap_or(flags & 0x80 != 0);
        let is_key = match kind {
            TrackKind::Sound => true,
            // Some files say it of all of them.
            TrackKind::Pictures => {
                FrameHeader::read(data).map_or_else(is_said, |header| header.is_key)
            }
        };
        self.waiting.push_back(Waiting {
            kind,
            frame: CodedFrame {
                data: data.into(),
                pts,
                dts: pts,
                duration: all.saturating_sub(left_out),
                skip_start: 0,
                skip_end: left_out,
                is_key,
                is_len_guessed: false,
            },
            is_len_known: len.is_some(),
        });
        Ok(())
    }

    /// There is no more of the cluster, by which one would know how long the last of each
    /// track is.
    fn finish(&mut self) -> Result<(), Error> {
        for last in self.waiting.iter_mut().filter(|last| !last.is_len_known) {
            let tracks = self.tracks.as_ref();
            let (track, otherwise) = match last.kind {
                TrackKind::Sound => (tracks.and_then(|all| all.sound.as_ref()), SOUND_LEN),
                TrackKind::Pictures => (tracks.and_then(|all| all.pictures.as_ref()), PICTURE_LEN),
            };
            // Rather too long than that something seems to be missing after it.
            let longest = track.and_then(|track| track.longest);
            last.frame.duration = longest.unwrap_or(otherwise);
            last.frame.is_len_guessed = true;
            last.is_len_known = true;
        }
        if let Some(cluster) = &mut self.cluster {
            cluster.is_over = true;
            cluster.time.ok_or(Error::Malformed)?;
        }
        Ok(())
    }
}

impl Tracks {
    /// Of `entries`, which are all there are. All that it has of sound or pictures has to
    /// be such as can be played.
    fn read(info: &SegmentInfo, entries: &[u8]) -> Result<(InitSegment, Self), Error> {
        let (sound, pictures) = (SoundTrack::read(entries), PictureTrack::read(entries));
        let is_all = sound.is_some() == has_sound(entries);
        if !is_all || pictures.is_some() != has_pictures(entries) {
            return Err(Error::NotSupported);
        }
        if sound.is_none() && pictures.is_none() {
            return Err(Error::NotSupported);
        }
        let init = InitSegment {
            audio: sound.as_ref().map(|track| track.config.clone()),
            video: pictures.as_ref().map(|track| VideoConfig {
                is_pushed: true,
                ..track.config.clone()
            }),
            duration: info.duration.map(|end| time_of(end, NANOSECONDS)),
        };
        let tracks = Self {
            tick: i64::try_from(info.tick).map_err(|_| Error::Malformed)?,
            sound: sound.map(Track::of_sound),
            pictures: pictures.map(|track| Track::of_pictures(&track, info.tick)),
            numbers: numbers(entries).collect(),
        };
        Ok((init, tracks))
    }

    /// What follows is in another cluster.
    fn enter(&mut self) {
        for track in self.sound.iter_mut().chain(&mut self.pictures) {
            track.last = None;
        }
    }

    /// The one that `number` is, if it is played.
    fn track(&mut self, number: u64) -> Option<(TrackKind, &mut Track)> {
        let sound = self.sound.as_mut().map(|track| (TrackKind::Sound, track));
        let pictures = self.pictures.as_mut();
        let pictures = pictures.map(|track| (TrackKind::Pictures, track));
        let mut both = sound.into_iter().chain(pictures);
        both.find(|(_, track)| track.number == number)
    }
}

impl Track {
    fn of_sound(track: SoundTrack) -> Self {
        let delay = scale(
            track.delay.unwrap_or(0),
            MICROSECONDS,
            track.config.sample_rate,
        );
        Self {
            number: track.number,
            delay: i64::try_from(delay).unwrap_or(i64::MAX),
            duration: None,
            longest: None,
            last: None,
            codec: track
                .vorbis
                .map_or(Codec::Opus, |packets| Codec::Vorbis { packets, end: None }),
        }
    }

    fn of_pictures(track: &PictureTrack, tick: u64) -> Self {
        // In whole ticks, as the times of the blocks are: it isn't to end after the next
        // one starts.
        let duration = track.duration.and_then(|nanos| {
            let ticks = nanos.checked_div(tick).filter(|ticks| *ticks > 0)?;
            i64::try_from(ticks.saturating_mul(tick) / 1_000).ok()
        });
        Self {
            number: track.number,
            delay: 0,
            duration,
            longest: None,
            last: None,
            codec: Codec::Vp9,
        }
    }

    /// One of its frames is so long.
    fn know(&mut self, len: i64) {
        if len > 0 {
            self.longest = self.longest.max(Some(len));
        }
    }

    /// How long that is which `data` is decoded to, if it shows in it. Its block is at
    /// `time`.
    fn len_of(&mut self, data: &[u8], time: i64) -> Option<i64> {
        let (frames, rate) = match &mut self.codec {
            Codec::Opus => (opus::frames(data)?, 48_000),
            Codec::Vorbis { packets, end } => {
                // It is by the one before it, if that is what was given last.
                let near = most_off(MICROSECONDS);
                if end.is_none_or(|end| end.abs_diff(time) > near) {
                    packets.reset(false);
                }
                let frames = packets.frames(data);
                let len =
                    frames.map(|frames| scale(frames.into(), MICROSECONDS, packets.sample_rate));
                *end = Some(time.saturating_add_unsigned(len.unwrap_or(0)));
                (frames?, packets.sample_rate)
            }
            Codec::Vp9 => return None,
        };
        i64::try_from(scale(frames.into(), MICROSECONDS, rate)).ok()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::mp4_stream_parser::tests::{PIECES, Whole, file, push};
    use crate::{AudioCodec, Packet, Tracks as Wanted, VideoCodec};

    fn element(id: u32, body: &[u8]) -> Vec<u8> {
        let len = (body.len() as u64 | 1 << 56).to_be_bytes();
        [&named(id), &len[..], body].concat()
    }

    /// One that doesn't say how long it is.
    fn open(id: u32, body: &[u8]) -> Vec<u8> {
        [&named(id), &[0xff][..], body].concat()
    }

    fn named(id: u32) -> Vec<u8> {
        let zeros = id.leading_zeros() as usize / 8;
        id.to_be_bytes()[zeros..].to_vec()
    }

    fn number(id: u32, number: u64) -> Vec<u8> {
        element(id, &number.to_be_bytes())
    }

    /// Ticks of a millisecond.
    fn info() -> Vec<u8> {
        element(INFO, &[])
    }

    /// The track `number`, which is of `kind`, and `more` of it.
    fn entry(which: u64, kind: u64, codec: &[u8], more: &[u8]) -> Vec<u8> {
        let codec = element(0x86, codec);
        element(
            0xae,
            &[&number(0xd7, which), &number(0x83, kind), &codec, more].concat(),
        )
    }

    fn pictures(more: &[u8]) -> Vec<u8> {
        let size = [number(0xb0, 320), number(0xba, 240)].concat();
        entry(1, 1, b"V_VP9", &[&element(0xe0, &size), more].concat())
    }

    /// 312 frames of which are only what its encoder needed.
    fn opus() -> Vec<u8> {
        let head = b"OpusHead\x01\x02\x38\x01\x80\xbb\0\0\0\0\0";
        entry(2, 2, b"A_OPUS", &element(0x63a2, head))
    }

    fn tracks(entries: &[Vec<u8>]) -> Vec<u8> {
        [info(), element(TRACKS, &entries.concat())].concat()
    }

    /// Both of those.
    fn both() -> Vec<u8> {
        tracks(&[pictures(&[]), opus()])
    }

    const KEY: u8 = 0x82;
    const FOLLOWS: u8 = 0x86;

    /// What a packet of Opus has that is of 20 ms.
    const OPUS: [u8; 3] = [0xfc, 1, 2];

    fn block(track: u8, time: i16, flags: u8, data: &[u8]) -> Vec<u8> {
        [&[0x80 | track][..], &time.to_be_bytes(), &[flags], data].concat()
    }

    fn simple(track: u8, time: i16, data: &[u8]) -> Vec<u8> {
        element(SIMPLE_BLOCK, &block(track, time, 0x80, data))
    }

    fn picture(time: i16) -> Vec<u8> {
        simple(1, time, &[KEY, 9])
    }

    fn sound(time: i16) -> Vec<u8> {
        simple(2, time, &OPUS)
    }

    /// A picture, with `more` said of it.
    fn group(time: i16, data: &[u8], more: &[u8]) -> Vec<u8> {
        let block = element(BLOCK, &block(1, time, 0, data));
        element(BLOCK_GROUP, &[&block, more].concat())
    }

    fn cluster(time: u64, blocks: &[Vec<u8>]) -> Vec<u8> {
        element(
            CLUSTER,
            &[number(TIMESTAMP, time), blocks.concat()].concat(),
        )
    }

    /// What `parser` makes of `data`, however that is cut.
    fn parsed(data: &[u8]) -> (Vec<Parsed>, Option<Error>) {
        let mut found = PIECES.map(|piece| {
            let (all, error) = push(&mut WebmStreamParser::new(), data, piece);
            let all: Vec<_> = all.into_iter().map(|(one, _)| one).collect();
            (all, error)
        });
        assert!(found.iter().all(|one| *one == found[0]));
        std::mem::take(&mut found[0])
    }

    /// Of each frame: whether it is a picture, when it is played and for how long, in
    /// microseconds, and whether that is only a guess. A segment's end is none.
    fn told(data: &[u8]) -> Vec<Option<(bool, i64, i64, bool)>> {
        let (all, error) = parsed(data);
        assert_eq!(error, None);
        let told = all.into_iter().filter_map(|one| match one {
            Parsed::Init(_) => None,
            Parsed::Frame(kind, frame) => {
                assert_eq!(frame.pts, frame.dts);
                let is_picture = kind == TrackKind::Pictures;
                let len = (frame.duration, frame.is_len_guessed);
                Some(Some((is_picture, frame.pts, len.0, len.1)))
            }
            Parsed::SegmentEnd => Some(None),
        });
        told.collect()
    }

    fn seen(at: i64, len: i64) -> Option<(bool, i64, i64, bool)> {
        Some((true, at * 1_000, len * 1_000, false))
    }

    fn guessed(at: i64, len: i64) -> Option<(bool, i64, i64, bool)> {
        Some((true, at * 1_000, len * 1_000, true))
    }

    /// 6.5 ms earlier than its block says.
    fn heard(at: i64) -> Option<(bool, i64, i64, bool)> {
        Some((false, at * 1_000 - 6_500, 20_000, false))
    }

    /// FFmpeg's, which have both, or only pictures.
    #[test]
    fn it_is_what_the_file_is() {
        for (name, clusters) in [
            ("pictures.webm", 2),
            ("flash-and-beep.webm", 2),
            ("moving.webm", 2),
        ] {
            let file = file(name);
            let source = Arc::new(Whole(file.clone()));
            let mut demuxer = crate::open(source, Wanted::SoundAndPictures).unwrap();
            let (parsed, error) = parsed(&file);
            assert_eq!(error, None, "{name}");
            let mut parsed = parsed.into_iter();
            let Some(Parsed::Init(init)) = parsed.next() else {
                panic!("{name}");
            };
            let audio = demuxer.audio().map(|audio| &audio.config);
            assert_eq!(init.audio.as_ref(), audio, "{name}");
            let video = demuxer.video().map(|video| VideoConfig {
                is_pushed: true,
                ..video.clone()
            });
            assert_eq!(init.video, video, "{name}");
            let len = demuxer.video_len().unwrap();
            assert!(
                init.duration.unwrap().abs_diff(len).as_millis() < 10,
                "{name}"
            );

            let (mut segments, mut last) = (0, 0);
            for one in parsed {
                let (kind, frame) = match one {
                    Parsed::Init(_) => panic!("{name}"),
                    Parsed::SegmentEnd => {
                        segments += 1;
                        continue;
                    }
                    Parsed::Frame(kind, frame) => (kind, frame),
                };
                let packet = demuxer.next_packet().unwrap().unwrap();
                let (is_picture, data, time) = match packet {
                    Packet::Audio(packet) => {
                        // What its encoder needed is before all else.
                        let start = packet.start as i64 * 1_000 / 48
                            - i64::from(packet.skip_start) * 1_000 / 48;
                        assert!(
                            (0..1_000).contains(
                                &(frame.skip_end - i64::from(packet.skip_end) * 1_000 / 48).abs()
                            ),
                            "{name}"
                        );
                        assert_eq!(frame.duration + frame.skip_end, 20_000, "{name}");
                        (false, packet.data, start)
                    }
                    Packet::Video(packet) => {
                        assert_eq!(frame.is_key, packet.is_key, "{name}");
                        // One that isn't shown has no time of its own.
                        let time = packet.time.map_or(last, |time| time.as_micros() as i64);
                        (true, packet.data, time)
                    }
                    Packet::AudioConfig(_) | Packet::VideoConfig(_) => panic!("a file has none"),
                };
                assert_eq!(kind == TrackKind::Pictures, is_picture, "{name}");
                assert_eq!(frame.data, data, "{name}");
                last = frame.pts;
                assert!(
                    frame.pts.abs_diff(time) <= 1_000,
                    "{name}, {frame:?}, {time}"
                );
            }
            assert!(demuxer.next_packet().unwrap().is_none(), "{name}");
            assert_eq!(segments, clusters, "{name}");
        }
    }

    /// By what its block says, or else its track, or else when the next one is, or else
    /// as long as the longest there was.
    #[test]
    fn how_long_a_picture_is() {
        let blocks = [picture(0), picture(33), picture(67)];
        let first = [both(), cluster(0, &blocks)].concat();
        let known = [seen(0, 33), seen(33, 34), guessed(67, 34), None];
        assert_eq!(told(&first), known);
        // Of those before it counts, too.
        let more = [
            first,
            cluster(500, &[picture(0)]),
            cluster(100, &[picture(-7), picture(2)]),
        ];
        let expected = [
            &known[..],
            &[guessed(500, 34), None, seen(93, 9), guessed(102, 34), None],
        ];
        assert_eq!(told(&more.concat()), expected.concat());
        // Nothing is known of it.
        let alone = [both(), cluster(7, &[picture(0)])].concat();
        assert_eq!(told(&alone), [guessed(7, 63), None]);

        let said = |len| group(10, &[KEY, 9], &number(BLOCK_DURATION, len));
        let file = [both(), cluster(0, &[said(5), picture(40)])].concat();
        assert_eq!(told(&file), [seen(10, 5), guessed(40, 5), None]);
        // In whole ticks.
        for (nanos, len) in [(41_708_333, 41), (1_000_000, 1)] {
            let track = pictures(&number(0x23_e383, nanos));
            let blocks = [picture(0), said(5), picture(60)];
            let file = [tracks(&[track]), cluster(0, &blocks)].concat();
            let expected = [seen(0, len), seen(10, 5), seen(60, len), None];
            assert_eq!(told(&file), expected, "{nanos}");
        }
        let short = pictures(&number(0x23_e383, 999_999));
        let file = [tracks(&[short]), cluster(0, &[picture(0), picture(60)])].concat();
        assert_eq!(told(&file), [seen(0, 60), guessed(60, 60), None]);
        // Two at once, and nothing.
        let empty = simple(1, 30, &[]);
        let blocks = [picture(0), picture(0), empty, picture(40)];
        let file = [both(), cluster(0, &blocks)].concat();
        assert_eq!(
            told(&file),
            [seen(0, 0), seen(0, 40), guessed(40, 40), None]
        );
    }

    /// Before 0 as after it: see `micros` of what a page says.
    #[test]
    fn times_are_cut() {
        let thirds = element(INFO, &number(0x2a_d7b1, 333_333));
        let tracks = element(TRACKS, &pictures(&[]));
        let blocks = cluster(0, &[picture(-1), picture(1)]);
        let at = |time, is_guess| Some((true, time, 666, is_guess));
        assert_eq!(
            told(&[thirds, tracks, blocks].concat()),
            [at(-333, false), at(333, true), None]
        );
    }

    /// Not of the first that waits, if that is because of what is before it: sound that isn't
    /// said how long it is, and can't be read.
    #[test]
    fn each_is_as_long_as_until_the_next() {
        let broken = simple(2, 0, &[0xff, 0]);
        let blocks = [broken, picture(0), picture(33), picture(70), sound(80)];
        let file = [both(), cluster(0, &blocks)].concat();
        let first = Some((false, -6_500, 80_000, false));
        let rest = [seen(0, 33), seen(33, 37), guessed(70, 37)];
        let last = Some((false, 73_500, 20_000, false));
        assert_eq!(told(&file), [&[first][..], &rest, &[last, None]].concat());
    }

    /// What comes first is known first: how long sound is shows in it.
    #[test]
    fn both_come_as_the_file_has_them() {
        let blocks = [
            sound(0),
            picture(0),
            sound(20),
            sound(41),
            picture(40),
            sound(60),
        ];
        let file = [both(), cluster(0, &blocks)].concat();
        let expected = [
            heard(0),
            seen(0, 40),
            heard(20),
            heard(41),
            guessed(40, 40),
            heard(60),
            None,
        ];
        assert_eq!(told(&file), expected);

        let mut parser = WebmStreamParser::new();
        let mut count = |data: &[u8]| push(&mut parser, data, usize::MAX).0.len();
        assert_eq!(count(&both()), 1);
        let start = [open(CLUSTER, &number(TIMESTAMP, 0)), blocks[..4].concat()].concat();
        assert_eq!(count(&start), 1);
        assert_eq!(count(&blocks[4]), 3);
        assert_eq!(count(&blocks[5]), 0);
    }

    /// As a recorder writes it: it ends where something starts that isn't in it.
    #[test]
    fn one_may_not_say_how_long_it_is() {
        let part = |time, blocks: &[Vec<u8>]| {
            open(
                CLUSTER,
                &[number(TIMESTAMP, time), blocks.concat()].concat(),
            )
        };
        let first = part(0, &[picture(0), number(PREV_SIZE, 7), picture(40)]);
        let known = [seen(0, 40), guessed(40, 40), None];
        for id in OUTSIDE {
            let next = match id {
                CLUSTER => part(80, &[]),
                INFO => both(),
                TRACKS => continue,
                _ => element(id, &[]),
            };
            let file = [open(SEGMENT, &both()), first.clone(), next].concat();
            assert_eq!(told(&file), known, "{id:x}");
        }
        let file = [both(), first.clone(), part(80, &[picture(0), picture(20)])].concat();
        // What it has last may be still to come.
        assert_eq!(told(&file), [&known[..], &[seen(80, 20)]].concat());
        let (all, error) = parsed(&[both(), first, element(TRACKS, &[])].concat());
        assert_eq!((all.len(), error), (4, Some(Error::Malformed)));
    }

    #[test]
    fn it_is_known_whether_it_is_in_a_segment() {
        let mut parser = WebmStreamParser::new();
        let whole = cluster(0, &[picture(0)]);
        let first = both();
        push(&mut parser, &first, usize::MAX);
        assert!(!parser.is_in_segment());
        // Its name, and how long it is.
        push(&mut parser, &whole[..11], usize::MAX);
        assert!(!parser.is_in_segment());
        push(&mut parser, &whole[11..12], usize::MAX);
        assert!(parser.is_in_segment());
        push(&mut parser, &whole[12..whole.len() - 1], usize::MAX);
        assert!(parser.is_in_segment());
        let (last, error) = push(&mut parser, &whole[whole.len() - 1..], usize::MAX);
        assert_eq!((last.len(), error), (2, None));
        assert!(!parser.is_in_segment());

        // And what it has after it started over: the tracks are as they were.
        let start = [open(CLUSTER, &number(TIMESTAMP, 9)), picture(0), info()].concat();
        push(&mut parser, &start, usize::MAX);
        assert!(!parser.is_in_segment());
        push(
            &mut parser,
            &open(CLUSTER, &[number(TIMESTAMP, 9), picture(0)].concat()),
            1,
        );
        parser.reset();
        assert!(!parser.is_in_segment());
        let (all, error) = push(&mut parser, &cluster(20, &[picture(0)]), 3);
        assert_eq!(error, None);
        let [(Parsed::Frame(_, frame), _), (Parsed::SegmentEnd, _)] = &all[..] else {
            panic!("{all:?}");
        };
        assert_eq!((frame.pts, frame.duration), (20_000, 63_000));
        // What says how it goes on doesn't.
        push(&mut parser, &info(), usize::MAX);
        parser.reset();
        let (_, error) = push(&mut parser, &element(TRACKS, &pictures(&[])), usize::MAX);
        assert_eq!(error, Some(Error::Malformed));
    }

    #[test]
    fn what_is_played_of_sound() {
        let discard = |nanos: i64| {
            let left_out = element(DISCARD_PADDING, &nanos.to_be_bytes());
            let block = element(BLOCK, &block(2, 40, 0, &OPUS));
            let file = [block, number(BLOCK_DURATION, 1), left_out].concat();
            let file = [both(), cluster(0, &[element(BLOCK_GROUP, &file)])].concat();
            let Some(Parsed::Frame(TrackKind::Sound, frame)) = parsed(&file).0.into_iter().nth(1)
            else {
                panic!("{nanos}");
            };
            assert!(frame.is_key && !frame.is_len_guessed);
            assert_eq!((frame.pts, frame.skip_start), (33_500, 0));
            (frame.duration, frame.skip_end)
        };
        assert_eq!(discard(0), (20_000, 0));
        assert_eq!(discard(13_500_000), (6_500, 13_500));
        assert_eq!(discard(90_000_000), (0, 20_000));
        // Of its start it isn't.
        assert_eq!(discard(-3_000_000), (20_000, 0));

        // What can't be read is as long as is said, or until the next one.
        let broken = |time| simple(2, time, &[0xff]);
        let file = [both(), cluster(0, &[broken(10), sound(40), broken(60)])].concat();
        let known =
            |at: i64, len: i64, is_guess| Some((false, at * 1_000 - 6_500, len * 1_000, is_guess));
        let expected = [known(10, 30, false), heard(40), known(60, 30, true), None];
        assert_eq!(told(&file), expected);
        let file = [both(), cluster(0, &[broken(10)])].concat();
        assert_eq!(told(&file), [known(10, 23, true), None]);
        // More is said to be needed at its start than its header does.
        let delay = number(0x56aa, 80_000_000);
        let head = &opus()[..];
        let more = element(0xae, &[&head[9..], &delay].concat());
        let file = [tracks(&[more]), cluster(0, &[sound(0), sound(100)])].concat();
        let at = |at: i64| Some((false, at * 1_000, 20_000, false));
        assert_eq!(told(&file), [at(-80), at(20), None]);
    }

    /// Vorbis of one channel, of blocks of 256 and of 2,048: the first mode is of the short
    /// ones.
    fn vorbis(rate: u32) -> Vec<u8> {
        let mut first = b"\x01vorbis\0\0\0\0\x01".to_vec();
        first.extend(rate.to_le_bytes());
        first.extend([[0; 12].as_slice(), &[0xb8, 1]].concat());
        // Two modes: how many there are less one, what each is, and the last bit.
        let modes: u128 = 1 | (1 << (6 + 41)) | (1 << (6 + 41 + 41));
        let setup = [b"\x05vorbis".as_slice(), &modes.to_le_bytes()[..12]].concat();
        let private = [&[2, first.len() as u8, 0][..], &first, &setup].concat();
        entry(2, 2, b"A_VORBIS", &element(0x63a2, &private))
    }

    /// How long a short packet of Vorbis is shows by the one before it, wherever the
    /// clusters start; but not by one that has nothing to do with it.
    #[test]
    fn vorbis_goes_on_from_cluster_to_cluster() {
        let start = tracks(&[vorbis(44_100)]);
        let (init, error) = parsed(&start);
        assert_eq!(error, None);
        let [Parsed::Init(init)] = &init[..] else {
            panic!("{init:?}");
        };
        let config = init.audio.as_ref().unwrap();
        assert_eq!(
            (config.codec, config.sample_rate, config.channels),
            (AudioCodec::Vorbis, 44_100, 1)
        );

        let (short, long, after_long) = ([0_u8, 7], [2_u8, 7], [6_u8, 7]);
        let len = |frames: i64| (frames * 1_000_000 + 22_050) / 44_100;
        let one = |time, data: &[u8]| simple(2, time, data);
        let known = |at: i64, frames| Some((false, at * 1_000, len(frames), false));
        for (what, next, expected) in [
            ("goes on", 126, known(126, 576)),
            ("nearly does", 160, known(160, 576)),
            ("doesn't", 190, Some((false, 190_000, 5_000, false))),
            ("nor before", 0, Some((false, 0, 5_000, false))),
        ] {
            let clusters = [
                cluster(100, &[one(0, &long), one(3, &after_long)]),
                cluster(next, &[one(0, &short), one(5, &short)]),
            ];
            let file = [start.clone(), clusters.concat()].concat();
            // The first is long after a short one, and the next one after a long one.
            let all = [known(100, 576), known(103, 1_024), None, expected];
            let last = known(next as i64 + 5, 128);
            assert_eq!(told(&file), [&all[..], &[last, None]].concat(), "{what}");
        }
    }

    /// What the picture itself says is so, whatever the file does.
    #[test]
    fn whether_a_picture_is_a_key_shows_in_it() {
        let flagged = |flags, data: &[u8]| element(SIMPLE_BLOCK, &block(1, 0, flags, data));
        let needs = element(REFERENCE_BLOCK, &[0xff]);
        for (what, picture, is_key) in [
            ("a key", flagged(0x80, &[KEY, 9]), true),
            ("not said", flagged(0, &[KEY, 9]), true),
            ("none", flagged(0, &[FOLLOWS, 9]), false),
            ("said wrongly", flagged(0x80, &[FOLLOWS, 9]), false),
            ("only said", flagged(0x80, &[0]), true),
            ("not even that", flagged(0, &[0]), false),
            ("alone", group(0, &[0], &[]), true),
            ("not alone", group(0, &[0], &needs), false),
            ("alone, wrongly", group(0, &[FOLLOWS, 9], &[]), false),
            ("not alone, wrongly", group(0, &[KEY, 9], &needs), true),
        ] {
            let (all, _) = parsed(&[both(), cluster(0, &[picture])].concat());
            let Parsed::Frame(TrackKind::Pictures, frame) = &all[1] else {
                panic!("{what}");
            };
            assert_eq!(frame.is_key, is_key, "{what}");
        }
    }

    #[test]
    fn what_it_says_of_its_tracks() {
        let first = |file: &[u8]| {
            let (all, error) = parsed(file);
            match all.into_iter().next() {
                Some(Parsed::Init(init)) => Ok(init),
                _ => Err(error),
            }
        };
        let init = first(&both()).unwrap();
        let (audio, video) = (init.audio.unwrap(), init.video.unwrap());
        assert_eq!(
            (audio.codec, audio.sample_rate, audio.channels),
            (AudioCodec::Opus, 48_000, 2)
        );
        assert_eq!((video.codec, video.size.width), (VideoCodec::Vp9, 320));
        assert_eq!(init.duration, None);
        let alone = first(&tracks(&[opus()])).unwrap();
        assert!(alone.audio.is_some() && alone.video.is_none());
        let alone = first(&tracks(&[pictures(&[])])).unwrap();
        assert!(alone.audio.is_none() && alone.video.is_some());

        let len = |ticks: f64| element(0x4489, &ticks.to_be_bytes());
        let entries = element(TRACKS, &opus());
        for (what, info, millis) in [
            ("said", len(1_500.0), Some(1_500)),
            (
                "by another clock",
                [len(1_500.0), number(0x2a_d7b1, 2_000_000)].concat(),
                Some(3_000),
            ),
            (
                "by no clock",
                [len(1_500.0), number(0x2a_d7b1, 0)].concat(),
                Some(1_500),
            ),
            ("nothing", len(0.0), None),
            ("less", len(-1.0), None),
        ] {
            let init = first(&[element(INFO, &info), entries.clone()].concat()).unwrap();
            let found = init.duration.map(|len| len.as_millis());
            assert_eq!(found, millis, "{what}");
        }

        let vp8 = entry(1, 1, b"V_VP8", &element(0xe0, &[]));
        let flac = entry(2, 2, b"A_FLAC", &element(0x63a2, &[]));
        let mut silent = opus();
        let head = silent.windows(4).position(|part| part == b"Head").unwrap();
        silent[head + 5] = 0;
        let words = entry(3, 17, b"S_TEXT/UTF8", &[]);
        for (what, entries) in [
            ("other pictures", vec![vp8.clone()]),
            ("with sound", vec![vp8.clone(), opus()]),
            ("other sound", vec![pictures(&[]), flac]),
            ("sound of no channels", vec![pictures(&[]), silent]),
            ("nor of any rate", vec![vorbis(0)]),
            ("only words", vec![words.clone()]),
            ("nothing", vec![]),
        ] {
            assert_eq!(
                first(&tracks(&entries)),
                Err(Some(Error::NotSupported)),
                "{what}"
            );
        }
        // Of more than one, one is played, and what is of the others is none of an error.
        let second = entry(4, 1, b"V_VP9", &element(0xe0, &[]));
        let start = tracks(&[words, vp8, second, opus(), pictures(&[])]);
        let blocks = [
            simple(3, 0, b"a"),
            simple(4, 0, &[KEY]),
            sound(0),
            picture(0),
        ];
        let file = [start, cluster(0, &blocks)].concat();
        assert_eq!(told(&file), [heard(0), guessed(0, 63), None]);
    }

    #[test]
    fn what_is_not_as_it_should_be_is_told() {
        let malformed = Error::Malformed;
        let of = |blocks: &[Vec<u8>]| [both(), cluster(0, blocks)].concat();
        let raw = |body: &[u8]| [both(), element(CLUSTER, body)].concat();
        let laced = |flags| of(&[element(SIMPLE_BLOCK, &block(1, 0, flags, &[KEY, 9]))]);
        let far = |time| [both(), cluster(time, &[picture(0)])].concat();
        for (what, file, count, error) in [
            ("nothing of it", vec![0; 12], 0, malformed),
            (
                "another format",
                b"\0\0\0\x20ftypisom".to_vec(),
                0,
                malformed,
            ),
            (
                "an element nobody knows",
                [both(), element(0x4242, &[])].concat(),
                1,
                malformed,
            ),
            (
                "the same, in a cluster",
                of(&[picture(0), element(0x4242, &[])]),
                1,
                malformed,
            ),
            (
                "in a cluster what isn't",
                of(&[picture(0), element(CUES, &[])]),
                1,
                malformed,
            ),
            (
                "out of one what is",
                [both(), picture(0)].concat(),
                1,
                malformed,
            ),
            ("a cluster before all", cluster(0, &[]), 0, malformed),
            ("tracks before all", element(TRACKS, &opus()), 0, malformed),
            (
                "the same tracks again",
                [both(), element(TRACKS, &opus())].concat(),
                1,
                malformed,
            ),
            (
                "cues of any length",
                [both(), open(CUES, &[])].concat(),
                1,
                malformed,
            ),
            (
                "tracks of any length",
                [info(), open(TRACKS, &opus())].concat(),
                0,
                malformed,
            ),
            (
                "a block of any length",
                of(&[open(SIMPLE_BLOCK, &[])]),
                1,
                malformed,
            ),
            ("a block before its time", raw(&picture(0)), 1, malformed),
            ("nothing in a cluster", raw(&[]), 1, malformed),
            ("no time at all", raw(&number(POSITION, 0)), 1, malformed),
            (
                "a time of too many bytes",
                raw(&element(TIMESTAMP, &[0; 9])),
                1,
                malformed,
            ),
            (
                "a time that can't be",
                raw(&number(TIMESTAMP, 1 << 63)),
                1,
                malformed,
            ),
            (
                "too late a time",
                far(i64::MAX as u64 / 1_000_000 + 1),
                1,
                malformed,
            ),
            (
                "the last time, and later",
                far(i64::MAX as u64),
                1,
                malformed,
            ),
            (
                "a block of nothing",
                of(&[element(SIMPLE_BLOCK, &[])]),
                1,
                malformed,
            ),
            (
                "one of a track",
                of(&[element(SIMPLE_BLOCK, &[0x81])]),
                1,
                malformed,
            ),
            (
                "one without flags",
                of(&[element(SIMPLE_BLOCK, &[0x81, 0, 0])]),
                1,
                malformed,
            ),
            (
                "a track nobody named",
                of(&[picture(0), simple(9, 0, &[1])]),
                1,
                malformed,
            ),
            (
                "a group of nothing",
                of(&[element(BLOCK_GROUP, &[])]),
                1,
                malformed,
            ),
            ("back in time", of(&[picture(9), picture(8)]), 1, malformed),
            ("the same of sound", of(&[sound(9), sound(8)]), 2, malformed),
            ("one after the other", laced(0x82), 1, Error::NotSupported),
            ("as long as the others", laced(0x84), 1, Error::NotSupported),
        ] {
            let (all, found) = parsed(&file);
            assert_eq!((all.len(), found), (count, Some(error)), "{what}");
        }
        let mut longer = cluster(0, &[picture(0)]);
        longer[11] -= 1;
        let (all, found) = parsed(&[both(), longer].concat());
        assert_eq!((all.len(), found), (1, Some(malformed)));
        // It is as far as it goes.
        let last = far(i64::MAX as u64 / 1_000_000);
        assert_eq!(parsed(&last).1, None);
    }

    #[test]
    fn what_else_there_is_does_not_matter() {
        let blocks = [picture(0), picture(40)];
        let plain = told(&[both(), cluster(0, &blocks)].concat());
        let void = element(VOID, &[7; 300]);
        let more = [
            element(EBML, &element(0x4282, b"webm")),
            open(SEGMENT, &[]),
            element(SEEK_HEAD, &[1]),
            void.clone(),
            info(),
            element(CRC_32, &[0; 4]),
            element(TRACKS, &[pictures(&[]), opus()].concat()),
            element(TAGS, &[7; 90]),
            element(CHAPTERS, &[]),
            element(ATTACHMENTS, &[7; 1_000]),
            cluster(
                0,
                &[
                    void.clone(),
                    number(POSITION, 9),
                    blocks[0].clone(),
                    number(PREV_SIZE, 9),
                    element(SILENT_TRACKS, &[]),
                    element(CRC_32, &[0; 4]),
                    blocks[1].clone(),
                    void,
                ],
            ),
            element(CUES, &[7; 100]),
        ];
        assert_eq!(told(&more.concat()), plain);
        // Another one after it is as well come, of another clock.
        let slow = element(INFO, &number(0x2a_d7b1, 10_000_000));
        let next = [slow, element(TRACKS, &pictures(&[])), cluster(100, &blocks)];
        let all = told(
            &[
                more.concat(),
                element(EBML, &[]),
                element(SEGMENT, &next.concat()),
            ]
            .concat(),
        );
        assert_eq!(all[3..], [seen(1_000, 400), guessed(1_400, 400), None]);
    }

    #[test]
    fn what_nobody_needs_is_not_kept() {
        let blocks: Vec<_> = (0..50).map(|at| simple(3, at, &[7; 300])).collect();
        let words = entry(3, 17, b"S_TEXT/UTF8", &[]);
        let start = tracks(&[words, opus()]);
        for (what, file) in [
            ("cues", [start.clone(), element(CUES, &[7; 9_000])].concat()),
            (
                "another track",
                [start.clone(), cluster(0, &blocks)].concat(),
            ),
            (
                "nothing",
                [start.clone(), open(CLUSTER, &element(VOID, &[7; 9_000]))].concat(),
            ),
        ] {
            let mut parser = WebmStreamParser::new();
            push(&mut parser, &file[..start.len()], usize::MAX);
            for pushed in (start.len()..file.len() - 10).step_by(10) {
                push(&mut parser, &file[pushed..pushed + 10], usize::MAX);
                // As long as the longest there is that is needed whole.
                let kept = (pushed as u64 + 10).saturating_sub(340);
                assert!(!parser.pushed.has_kept(kept), "{what}, {pushed}");
            }
        }
    }

    /// Whatever is wrong is so however it is cut, and takes nothing down.
    #[test]
    fn what_is_broken_is_the_same_too() {
        let mut random = 1_u32;
        let mut random = |below: usize| {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (random >> 8) as usize % below
        };
        let mut errors = 0;
        for name in ["pictures.webm", "flash-and-beep.webm"] {
            let whole = file(name);
            let clusters = whole.windows(4).enumerate();
            let clusters = clusters.filter(|(_, part)| **part == named(CLUSTER)[..]);
            let places: Vec<_> = clusters.map(|(at, _)| at).chain([0, 200, 400]).collect();
            for _ in 0..500 {
                let mut file = whole.clone();
                for _ in 0..=random(3) {
                    let at = places[random(places.len())] + random(300);
                    file[at] = [0, 1, 0xff, random(256) as u8][random(4)];
                }
                let [one, other] = [97, usize::MAX].map(|piece| {
                    let (all, error) = push(&mut WebmStreamParser::new(), &file, piece);
                    let all: Vec<_> = all.into_iter().map(|(one, _)| one).collect();
                    (all, error)
                });
                assert!(one == other);
                errors += u32::from(one.1.is_some());
            }
        }
        assert!((100..900).contains(&errors), "{errors}");
    }
}
