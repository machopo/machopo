//! MP4 files that have pictures, and sound with them or not.

use std::sync::Arc;
use std::time::Duration;

use gfx::Size;
use media::{
    AudioPacket, DataSource, Demuxer, Error, Jumps, Packet, ReadError, Sought, Tracks, VideoCodec,
    VideoConfig, VideoPacket, VideoRotation,
};
use protocol::viz::{YuvColorSpace, YuvMatrix, YuvRange};

use crate::files::{File, Sound, clip, data, open_sound};
use crate::mp4::{BLOCK, Index, Mp4, RATE, counting, entry, jumps, mp4_box, numbers, table};
use crate::mp4_forms::{place, replaced};

/// What a decoder of H.264 is told first (`avcC`): the pictures are of 4:2:0 and
/// 8 bits.
pub(crate) const RECORD: &[u8] = b"\x01\x64\x00\x0c\xff\xe1\x00\x1a\x67\x64\x00\x0c\xac\xd9\x83\
    \x05\x78\x88\x8c\x04\x40\x00\x00\x03\x00\x40\x00\x00\x0f\x03\xc5\x0a\x66\x80\x01\x00\x06\x68\
    \xe9\x78\x44\xb2\x2c\xfd\xf8\xf8\x00";

/// How many ticks of its clock a picture is shown for, and how long that is.
pub(crate) const TICKS: u32 = 512;
const CLOCK: u32 = 12_800;
const LONG: Duration = Duration::from_millis(40);

/// As which of nine each is shown, in the order in which they are decoded. The
/// first is made from no other. Then the last of four comes, the middle one
/// that is made from both, and what is made from that.
const GROUP: [usize; 9] = [0, 4, 2, 1, 3, 8, 6, 5, 7];

/// As which of all the one is shown that is decoded as number `at`.
pub(crate) fn shown(at: usize) -> usize {
    at - at % GROUP.len() + GROUP[at % GROUP.len()]
}

/// What a picture is coded as that is decoded as number `at`: a unit that says
/// whether others are made from it, and has its number, so many times over.
fn coded(at: usize, count: usize) -> Vec<u8> {
    let head = match GROUP[at % GROUP.len()] {
        0 => 0x65,
        shown if shown % 2 == 0 => 0x41,
        _ => 0x01,
    };
    let body = (at as u32).to_be_bytes().repeat(count);
    let len = body.len() as u32 + 1;
    [&len.to_be_bytes()[..], &[head], &body].concat()
}

/// Which it is.
pub(crate) fn number(coded: &[u8]) -> usize {
    u32::from_be_bytes(coded[5..9].try_into().unwrap()) as usize
}

/// How pictures are described, of `width` by `height`, with `inner` for the
/// codec and for what else is said.
pub(crate) fn picture_entry(kind: &[u8; 4], (width, height): (u32, u32), inner: &[u8]) -> Vec<u8> {
    let mut head = numbers(&[0, 1, 0, 0, 0, 0, width << 16 | height]);
    head.resize(78, 0);
    mp4_box(kind, &[&head, inner])
}

/// How `tkhd` says that a track is shown: where a point to the right goes, and
/// one below, and how large it is.
pub(crate) fn look([a, b, c, d]: [i32; 4], (width, height): (u32, u32)) -> [u32; 11] {
    let [a, b, c, d] = [a, b, c, d].map(|one| (one << 16) as u32);
    let size = [width << 16, height << 16];
    [a, b, 0, c, d, 0, 0, 0, 1 << 30, size[0], size[1]]
}

/// A file's pictures, in the order in which they are decoded.
#[derive(Clone)]
pub(crate) struct Pictures {
    /// What they have as sound has it, too.
    pub(crate) mp4: Mp4,
    /// How many ticks later than it is decoded each is shown.
    pub(crate) offsets: Vec<i32>,
    /// Which are made from no other.
    pub(crate) keys: Vec<usize>,
}

impl Pictures {
    /// So many of them, the first of which is shown as the file starts.
    pub(crate) fn new(count: usize) -> Self {
        // Two later than they could be: so none is shown before it is decoded.
        let offset = |at| (shown(at) + 2 - at) as i32 * TICKS as i32;
        // Each is another one, and as long as no other near it.
        let data = |at: usize| coded(at, 30 + at * 7 % 40);
        let size = (320, 240);
        Self {
            mp4: Mp4 {
                kind: *b"vide",
                look: look([1, 0, 0, 1], size),
                entry: picture_entry(b"avc1", size, &mp4_box(b"avcC", &[RECORD])),
                samples: (0..count).map(|at| (data(at), TICKS)).collect(),
                clock: CLOCK,
                movie_clock: CLOCK,
                edits: vec![(0, 2 * TICKS as i32)],
                ..counting(0)
            },
            offsets: (0..count).map(offset).collect(),
            keys: (0..count).step_by(GROUP.len()).collect(),
        }
    }

    /// Each as it comes out of the file, if all are played.
    pub(crate) fn packets(&self) -> Vec<VideoPacket> {
        let packet = |(at, (data, _)): (usize, &(Vec<u8>, u32))| VideoPacket {
            data: data.clone().into(),
            time: Some(LONG * shown(at) as u32),
            duration: LONG,
            is_key: self.keys.contains(&at),
        };
        self.mp4.samples.iter().enumerate().map(packet).collect()
    }

    /// Where they are, and what each is.
    fn index(&self, places: &[u32]) -> Vec<u8> {
        let offsets: Vec<_> = self
            .offsets
            .chunk_by(i32::eq)
            .flat_map(|alike| [alike.len() as u32, alike[0] as u32])
            .collect();
        let keys: Vec<_> = self.keys.iter().map(|at| *at as u32 + 1).collect();
        let mut index = index(&self.mp4, places);
        index.extend(table(b"ctts", offsets.len() / 2, &offsets));
        // If there is no list, all are.
        if keys.len() < self.offsets.len() {
            index.extend(table(b"stss", keys.len(), &keys));
        }
        index
    }
}

/// Where the samples of `mp4` are: each at its own of `places`.
fn index(mp4: &Mp4, places: &[u32]) -> Vec<u8> {
    let mut mp4 = mp4.clone();
    mp4.chunks = vec![1];
    let places = table(b"stco", places.len(), places);
    replaced(mp4.index(0, 0), b"stco", &places)
}

/// A file of two tracks.
#[derive(Clone)]
pub(crate) struct Movie {
    /// It isn't there if it has nothing.
    pub(crate) sound: Mp4,
    pub(crate) pictures: Pictures,
    /// How many milliseconds of sound are in the file between the sound that
    /// starts as a picture is decoded and that picture; it comes before that if
    /// it is less than 0.
    pub(crate) later: i64,
}

impl Movie {
    /// Of so many pictures, and as much sound.
    pub(crate) fn new(count: usize) -> Self {
        Self {
            sound: counting(count * RATE as usize / 25),
            pictures: Pictures::new(count),
            later: 0,
        }
    }

    /// The samples in the order in which the file has them: whether each is a
    /// picture, and which of its track.
    pub(crate) fn order(&self) -> Vec<(bool, usize)> {
        let starts = |mp4: &Mp4, is_picture| {
            let later = if is_picture { self.later } else { 0 };
            let (clock, mut start) = (i64::from(mp4.clock), 0);
            let mut of_track = Vec::new();
            for (at, (_, ticks)) in mp4.samples.iter().enumerate() {
                of_track.push((start * 1_000 / clock + later, is_picture, at));
                start += i64::from(*ticks);
            }
            of_track
        };
        let mut all = starts(&self.sound, false);
        all.extend(starts(&self.pictures.mp4, true));
        all.sort_unstable();
        let order = all.into_iter();
        order.map(|(_, is_picture, at)| (is_picture, at)).collect()
    }

    /// The whole file.
    pub(crate) fn file(&self, index_is: Index) -> Vec<u8> {
        self.with(index_is, !self.sound.samples.is_empty(), &[])
    }

    /// The same, with a track for its sound or without one, and with `more` in
    /// its index.
    fn with(&self, index_is: Index, has_sound: bool, more: &[u8]) -> Vec<u8> {
        let start = mp4_box(b"ftyp", &[b"isom", &[0; 4], b"avc1"]);
        let mut data = Vec::new();
        let (mut sounds, mut pictures) = (Vec::new(), Vec::new());
        for (is_picture, at) in self.order() {
            let (mp4, places) = if is_picture {
                (&self.pictures.mp4, &mut pictures)
            } else {
                (&self.sound, &mut sounds)
            };
            places.push(data.len() as u32);
            data.extend(&mp4.samples[at].0);
        }
        let data = mp4_box(b"mdat", &[&data]);
        let movie = |at: usize| {
            let from = |places: &[u32]| -> Vec<_> {
                places.iter().map(|place| place + at as u32 + 8).collect()
            };
            let mut tracks = Vec::new();
            if has_sound {
                let index = index(&self.sound, &from(&sounds));
                tracks.extend(self.sound.track(1, &index));
            }
            let index = self.pictures.index(&from(&pictures));
            tracks.extend(self.pictures.mp4.track(2, &index));
            let mut movie = self.pictures.mp4.clone();
            movie.more.extend(more);
            movie.movie(&[&tracks])
        };
        match index_is {
            Index::First => {
                let at = start.len() + movie(0).len();
                [start, movie(at), data].concat()
            }
            Index::Last => {
                let movie = movie(start.len());
                [start, data, movie].concat()
            }
        }
    }

    /// The packets of its sound.
    fn sounds(&self) -> Vec<AudioPacket> {
        let file = File::new(self.sound.file(Index::First, 0));
        let mut demuxer = open_sound(Arc::new(file)).unwrap();
        std::iter::from_fn(|| demuxer.next_sound().unwrap()).collect()
    }
}

pub(crate) fn open(file: impl DataSource + 'static) -> Box<dyn Demuxer> {
    open_shared(&Arc::new(file))
}

/// The same, of one that is looked at while it is read.
fn open_shared(file: &Arc<impl DataSource + 'static>) -> Box<dyn Demuxer> {
    media::open(Arc::clone(file) as _, Tracks::SoundAndPictures).unwrap()
}

/// All that is left of it.
fn rest(demuxer: &mut dyn Demuxer) -> Vec<Packet> {
    std::iter::from_fn(|| demuxer.next_packet().unwrap()).collect()
}

/// The sound of `packets`, and the pictures.
fn apart(packets: Vec<Packet>) -> (Vec<AudioPacket>, Vec<VideoPacket>) {
    let (mut sounds, mut pictures) = (Vec::new(), Vec::new());
    for packet in packets {
        match packet {
            Packet::Audio(packet) => sounds.push(packet),
            Packet::Video(packet) => pictures.push(packet),
        }
    }
    (sounds, pictures)
}

/// Which each is, and what of it is shown: it says more than the packets
/// themselves would where they aren't the same.
fn told(pictures: &[VideoPacket]) -> Vec<(usize, Option<Duration>, Duration, bool)> {
    let one = |one: &VideoPacket| (number(&one.data), one.time, one.duration, one.is_key);
    pictures.iter().map(one).collect()
}

fn assert_same(what: &str, found: &[VideoPacket], expected: &[VideoPacket]) {
    assert_eq!(told(found), told(expected), "{what}");
    assert!(found == expected, "{what}");
}

/// Until they are a second apart, which is more than files have on the way: it
/// is read once, from its start to its end.
#[test]
fn both_come_as_the_file_has_them() {
    for (index, later) in [
        (Index::First, 0),
        (Index::First, 900),
        (Index::First, -900),
        (Index::Last, 0),
    ] {
        let what = format!("{index:?}, {later}");
        let movie = Movie {
            later,
            ..Movie::new(99)
        };
        let mut file = File::new(movie.file(index));
        file.jumps = Jumps::Yes;
        file.in_order = index == Index::First;
        let mut demuxer = open(file);
        assert_eq!(demuxer.rate(), RATE, "{what}");
        assert_eq!(demuxer.sound().frames, Some(99 * 1_764), "{what}");
        assert_eq!(demuxer.video_len(), Some(LONG * 99), "{what}");
        let packets = rest(&mut *demuxer);
        let kinds = packets.iter().map(|one| matches!(one, Packet::Video(_)));
        let order = movie.order();
        assert!(kinds.eq(order.iter().map(|(is_picture, _)| *is_picture)));
        let (sounds, pictures) = apart(packets);
        assert!(sounds == movie.sounds(), "{what}");
        assert_same(&what, &pictures, &movie.pictures.packets());
    }
}

/// Neither is given a second ahead of the other, wherever they are; but a file
/// that comes only once is taken as it comes.
#[test]
fn tracks_that_are_far_apart_take_turns() {
    // How much later the pictures are in the file, and how many seconds later
    // they start, which only shows in when they are played.
    for (later, delay) in [(5_000, 0), (-5_000, 0), (0, 5)] {
        let mut movie = Movie {
            later,
            ..Movie::new(198)
        };
        let mut pictures = movie.pictures.packets();
        if delay > 0 {
            movie.pictures.mp4.edits.insert(0, (delay * CLOCK, -1));
            for packet in &mut pictures {
                packet.time = packet
                    .time
                    .map(|time| time + Duration::from_secs(delay.into()));
            }
        }
        let both = (movie.sounds(), pictures);
        let bytes = movie.file(Index::First);
        let mut demuxer = open(jumps(bytes.clone()));
        let packets = rest(&mut *demuxer);
        // When the next one of each is decoded, in frames; the first pictures are
        // before anything is shown.
        let (mut sound, mut decoded) = (0, 0);
        for packet in &packets {
            let picture = delay * RATE + 1_764 * u32::saturating_sub(decoded, 2);
            match packet {
                Packet::Audio(_) => {
                    assert!(
                        decoded == 198 || sound <= picture + RATE,
                        "{later}, {delay}"
                    );
                    sound += BLOCK as u32;
                }
                Packet::Video(_) => {
                    let is_all = sound >= 198 * 1_764;
                    assert!(is_all || picture <= sound + RATE, "{later}, {delay}");
                    decoded += 1;
                }
            }
        }
        assert!(apart(packets) == both, "{later}, {delay}");

        let mut demuxer = open(File::new(bytes));
        let packets = rest(&mut *demuxer);
        let kinds = packets.iter().map(|one| matches!(one, Packet::Video(_)));
        let order = movie.order();
        assert!(kinds.eq(order.iter().map(|(is_picture, _)| *is_picture)));
        assert!(apart(packets) == both, "{later}, {delay}");
    }
}

/// From when on there may be more sound, and more pictures.
type More = (Option<u64>, Option<Duration>);

/// All that is left of it, each with what was said before it came; and what is after
/// the last.
fn rest_and_more(demuxer: &mut dyn Demuxer) -> (Vec<(Packet, More)>, More) {
    let mut packets = Vec::new();
    loop {
        let more = (demuxer.audio_to(), demuxer.video_to());
        match demuxer.next_packet().unwrap() {
            Some(packet) => packets.push((packet, more)),
            None => return (packets, (demuxer.audio_to(), demuxer.video_to())),
        }
    }
}

/// No picture of `packets` is from before what was said until it came.
fn assert_none_is_earlier(what: &str, packets: &[(Packet, More)]) {
    let mut first = Duration::MAX;
    for (packet, (_, pictures_to)) in packets.iter().rev() {
        if let Packet::Video(packet) = packet {
            first = first.min(packet.time.unwrap_or(Duration::MAX));
        }
        let to = pictures_to.unwrap_or(Duration::MAX);
        assert!(to <= first, "{what}: {to:?}, {first:?}");
    }
    assert!(first < Duration::MAX, "{what}: there is none");
}

/// Nothing comes later that is from before what it says.
#[test]
fn it_says_from_when_on_there_may_be_more() {
    for (later, sound_starts, pictures_start, is_early) in [
        (0, 0, 0, false),
        (0, 0, 0, true),
        (900, 0, 0, false),
        (-900, 0, 3, false),
        (0, 5, 0, false),
    ] {
        let what = format!("{later}, {sound_starts}, {pictures_start}, {is_early}");
        let mut movie = Movie {
            later,
            ..Movie::new(99)
        };
        if is_early {
            // Some are shown before they are decoded, by what the file says.
            for offset in &mut movie.pictures.offsets {
                *offset -= 2 * TICKS as i32;
            }
            movie.pictures.mp4.edits = vec![(0, 0)];
        }
        if sound_starts > 0 {
            movie.sound.edits = vec![(sound_starts * CLOCK, -1), (99 * TICKS, 0)];
        }
        if pictures_start > 0 {
            let edits = &mut movie.pictures.mp4.edits;
            edits.insert(0, (pictures_start * CLOCK, -1));
        }
        let mut demuxer = open(jumps(movie.file(Index::First)));
        let (packets, after) = rest_and_more(&mut *demuxer);
        assert_eq!(after, (None, None), "{what}");
        // How many there were by then.
        let (mut sounds, mut pictures) = (0, 0_u32);
        for (packet, (sound_to, pictures_to)) in packets {
            let sound = u64::from(sound_starts * RATE) + sounds * BLOCK as u64;
            let sound = (sounds < movie.sound.samples.len() as u64).then_some(sound);
            assert_eq!(sound_to, sound, "{what}");
            // One that is decoded two later may be shown next.
            let picture = LONG * pictures.saturating_sub(2);
            let picture = picture + Duration::from_secs(pictures_start.into());
            let picture = (pictures < 99).then_some(picture);
            assert_eq!(pictures_to, picture, "{what}");
            match packet {
                Packet::Audio(_) => sounds += 1,
                Packet::Video(_) => pictures += 1,
            }
        }
    }

    // Though a part of them is left out in the middle of one, or comes again.
    for (edits, count) in [
        (
            [(TICKS * 19 / 2, 2 * TICKS as i32), (0, 20 * TICKS as i32)],
            10 + 81,
        ),
        (
            [
                (TICKS * 99, 2 * TICKS as i32),
                (TICKS * 9, 2 * TICKS as i32),
            ],
            99 + 9,
        ),
    ] {
        let what = format!("{edits:?}");
        let mut movie = Movie::new(99);
        movie.pictures.mp4.edits = edits.to_vec();
        let mut demuxer = open(jumps(movie.file(Index::First)));
        let (packets, after) = rest_and_more(&mut *demuxer);
        assert_eq!(after, (None, None), "{what}");
        assert_none_is_earlier(&what, &packets);
        let (_, pictures) = apart(packets.into_iter().map(|(packet, _)| packet).collect());
        let shown = pictures.iter().filter(|one| one.time.is_some());
        assert_eq!(shown.count(), count, "{what}");
    }

    let movie = Movie::new(99);
    for kind in kinds() {
        let mut demuxer = open(jumps(movie.fragments(kind)));
        for sought in [None, Some(100_000), Some(20_000)] {
            let what = format!("{kind:?}, {sought:?}");
            if let Some(to) = sought {
                demuxer.seek(to).unwrap();
            }
            let (packets, after) = rest_and_more(&mut *demuxer);
            assert_eq!(after, (None, None), "{what}");
            let (mut sound, mut picture) = (u64::MAX, Duration::MAX);
            for (packet, (sound_to, picture_to)) in packets.iter().rev() {
                match packet {
                    Packet::Audio(packet) => sound = sound.min(packet.start),
                    Packet::Video(packet) => picture = picture.min(packet.time.unwrap()),
                }
                assert!(sound_to.unwrap_or(u64::MAX) <= sound, "{what}");
                assert!(picture_to.unwrap_or(Duration::MAX) <= picture, "{what}");
                // Nor is it much earlier: where a fragment starts may only be known
                // once it is read.
                let is_near = sound == u64::MAX || sound_to.unwrap() + 2_000 >= sound;
                assert!(is_near, "{what}: {sound_to:?} {sound}");
                let is_near = picture == Duration::MAX || picture_to.unwrap() + LONG * 5 >= picture;
                assert!(is_near, "{what}: {picture_to:?} {picture:?}");
            }
        }
    }
}

/// How a file in fragments is made.
#[derive(Clone, Copy, Debug)]
struct Kind {
    /// How many pictures are before the first fragment, with the sound that goes
    /// with them, as in a file that has none.
    whole: usize,
    /// How many each has.
    count: usize,
    /// It isn't said when each starts.
    no_times: bool,
    /// What isn't said of each picture is said of the first of a fragment, and of
    /// all others.
    first_apart: bool,
    /// An index of them all is before the first one, or after the last one.
    index: Option<Index>,
}

const KIND: Kind = Kind {
    whole: 0,
    count: 9,
    no_times: false,
    first_apart: false,
    index: None,
};

/// A fragment of a file, with its index.
struct Part {
    data: Vec<u8>,
    /// How long its pictures are, and when the first of them is shown, and the
    /// first that is made from no other.
    ticks: u32,
    shown: u32,
    key: Option<u32>,
    /// When its sound starts.
    sound: u32,
}

impl Movie {
    /// The first `count` of its pictures, and the sound until they end.
    fn first(&self, count: usize) -> Self {
        let mut first = self.clone();
        let mp4 = &mut first.pictures.mp4;
        mp4.samples.truncate(count);
        first.pictures.offsets.truncate(count);
        first.pictures.keys.retain(|at| *at < count);
        let end = u64::from(mp4.ticks()) * u64::from(self.sound.clock);
        let end = end / u64::from(mp4.clock);
        let mut have = 0;
        first.sound.samples.retain(|(_, ticks)| {
            let is_before = have < end;
            have += u64::from(*ticks);
            is_before
        });
        first
    }

    /// The same in fragments.
    fn fragments(&self, kind: Kind) -> Vec<u8> {
        /// What says that a sample needs others, and that nobody can start with it.
        const NO_KEY: u32 = 0x101_0000;

        let trex = |id, flags| mp4_box(b"trex", &[&numbers(&[0, id, 1, 0, 0, flags])]);
        let trex = [trex(1, 0), trex(2, NO_KEY)].concat();
        let first = self.first(kind.whole);
        // One that has fragments of sound has a track for that.
        let has_sound = !self.sound.samples.is_empty();
        let mut file = first.with(Index::First, has_sound, &mp4_box(b"mvex", &[&trex]));
        if kind.whole == 0 {
            // There is nothing in what comes after the index.
            file.truncate(file.len() - 8);
        }

        let run = |id: u32, time: u32, samples: &[(&[u8], u32, i32, u32)], place: u32| {
            let tfhd = mp4_box(b"tfhd", &[&numbers(&[0x2_0000, id])]);
            let tfdt = mp4_box(b"tfdt", &[&numbers(&[1 << 24, 0, time])]);
            let tfdt = if kind.no_times { Vec::new() } else { tfdt };
            let apart = kind.first_apart && id == 2;
            let of_each = if apart { 0x4 } else { 0x400 };
            let head = [1 << 24 | 0xb01 | of_each, samples.len() as u32, place];
            let mut trun = numbers(&head);
            if apart {
                trun.extend(samples[0].3.to_be_bytes());
            }
            for (data, ticks, offset, flags) in samples {
                trun.extend(numbers(&[*ticks, data.len() as u32]));
                if !apart {
                    trun.extend(flags.to_be_bytes());
                }
                trun.extend(offset.to_be_bytes());
            }
            mp4_box(b"traf", &[&tfhd, &tfdt, &mp4_box(b"trun", &[&trun])])
        };
        let pictures: Vec<_> = (0..)
            .zip(&self.pictures.mp4.samples)
            .skip(kind.whole)
            .map(|(at, (data, ticks))| {
                let flags = match at % 3 {
                    _ if self.pictures.keys.contains(&at) => 0x200_0000,
                    // Either is enough.
                    1 => NO_KEY & 0x100_0000,
                    2 => NO_KEY & 0x1_0000,
                    _ => NO_KEY,
                };
                (&data[..], *ticks, self.pictures.offsets[at], flags)
            })
            .collect();
        let sounds = self.sound.samples[first.sound.samples.len()..].iter();
        let mut sounds = sounds.map(|(data, ticks)| (&data[..], *ticks, 0, 0));
        let mut parts: Vec<Part> = Vec::new();
        let mut picture_time = first.pictures.mp4.ticks();
        let mut sound_time = first.sound.ticks();
        let count = pictures.len().div_ceil(kind.count);
        for (number, pictures) in (1..).zip(pictures.chunks(kind.count)) {
            let ticks: u32 = pictures.iter().map(|(_, ticks, ..)| ticks).sum();
            let end = u64::from(picture_time + ticks) * u64::from(self.sound.clock);
            let end = (end / u64::from(self.pictures.mp4.clock)) as u32;
            let mut sound = Vec::new();
            let mut sound_end = sound_time;
            while number == count || sound_end < end {
                let Some(one) = sounds.next() else { break };
                sound_end += one.1;
                sound.push(one);
            }
            let len: usize = pictures.iter().map(|(data, ..)| data.len()).sum();
            let moof = |place: u32| {
                let mfhd = mp4_box(b"mfhd", &[&numbers(&[0, number as u32])]);
                let mut parts = [mfhd, run(2, picture_time, pictures, place)].concat();
                if !sound.is_empty() {
                    parts.extend(run(1, sound_time, &sound, place + len as u32));
                }
                mp4_box(b"moof", &[&parts])
            };
            let place = moof(0).len() as u32 + 8;
            let all = pictures.iter().chain(&sound);
            let data: Vec<_> = all.flat_map(|(data, ..)| data.to_vec()).collect();
            let mut time = picture_time as i32;
            let times = pictures.iter().map(|(_, ticks, offset, flags)| {
                time += *ticks as i32;
                ((time - *ticks as i32 + offset) as u32, flags & NO_KEY == 0)
            });
            let times: Vec<_> = times.collect();
            parts.push(Part {
                data: [moof(place), mp4_box(b"mdat", &[&data])].concat(),
                ticks,
                shown: times[0].0,
                key: times
                    .iter()
                    .find(|(_, is_key)| *is_key)
                    .map(|(time, _)| *time),
                sound: sound_time,
            });
            (picture_time, sound_time) = (picture_time + ticks, sound_end);
        }

        if kind.index == Some(Index::First) {
            let first = parts[0].shown;
            let head = [0, 2, self.pictures.mp4.clock, first, 0, parts.len() as u32];
            let mut sidx = numbers(&head);
            for part in &parts {
                let len = part.data.len() as u32;
                sidx.extend(numbers(&[len, part.ticks, 0x9000_0000]));
            }
            file.extend(mp4_box(b"sidx", &[&sidx]));
        }
        let mut places = Vec::new();
        for part in &parts {
            places.push(file.len() as u32);
            file.extend(&part.data);
        }
        if kind.index == Some(Index::Last) {
            // Of each track, those that something can be started with. FFmpeg has all
            // of them, and a byte is enough for each of the last three numbers: here
            // they are of 2, 3 and 4.
            let tfra = |id: u32, time: fn(&Part) -> Option<u32>| {
                let mut listed = Vec::new();
                for (part, place) in parts.iter().zip(&places) {
                    let Some(time) = time(part) else { continue };
                    listed.extend(numbers(&[0, time, 0, *place]));
                    listed.extend([0, 1, 0, 0, 1, 0, 0, 0, 1]);
                }
                let count = listed.len() / 25;
                let head = numbers(&[1 << 24, id, 0b1_1011, count as u32]);
                mp4_box(b"tfra", &[&head, &listed])
            };
            let mut mfra = tfra(2, |part| part.key);
            mfra.extend(tfra(1, |part| Some(part.sound)));
            let len = mfra.len() as u32 + 8 + 16;
            let mfro = mp4_box(b"mfro", &[&numbers(&[0, len])]);
            file.extend(mp4_box(b"mfra", &[&mfra, &mfro]));
        }
        file
    }
}

/// Of all kinds, however much a fragment has: a picture, some, or a few groups.
fn kinds() -> Vec<Kind> {
    let mut kinds = Vec::new();
    for index in [None, Some(Index::First), Some(Index::Last)] {
        for no_times in [false, true] {
            let kind = Kind {
                no_times,
                index,
                ..KIND
            };
            for count in [1, 4, 9, 27, 1_000] {
                kinds.push(Kind { count, ..kind });
            }
            for count in [1, 9] {
                let first_apart = true;
                kinds.push(Kind {
                    count,
                    first_apart,
                    ..kind
                });
            }
            // The last key of the index of the whole is that of the first of these,
            // too.
            for (whole, count) in [(20, 4), (45, 27)] {
                kinds.push(Kind {
                    whole,
                    count,
                    ..kind
                });
            }
        }
    }
    kinds
}

#[test]
fn in_fragments_it_is_the_same() {
    let movie = Movie::new(99);
    let both = (movie.sounds(), movie.pictures.packets());
    for kind in kinds() {
        let bytes = movie.fragments(kind);
        for can_jump in [Jumps::Yes, Jumps::No] {
            let what = format!("{kind:?}, {can_jump:?}");
            // One that comes only once is read once, from its start to its end; but
            // for how long it is the first fragment is looked at first.
            let mut file = File::new(bytes.clone());
            file.in_order = can_jump == Jumps::No && kind.whole == 0;
            file.jumps = can_jump;
            let (sounds, pictures) = apart(rest(&mut *open(file)));
            assert_same(&what, &pictures, &both.1);
            assert!(sounds == both.0, "{what}");
        }
    }
}

/// What comes after it was sent to frame `to` are the picture that is there then,
/// after what that is made from, and the sound from a second before it on, or
/// from a little earlier: an index may say when the pictures start alone.
fn assert_found(what: &str, demuxer: &mut dyn Demuxer, movie: &Movie, to: usize) {
    let what = format!("{what}, frame {to}");
    assert_eq!(demuxer.seek(to as u64), Ok(Sought::Exactly), "{what}");
    let all = movie.pictures.packets();
    // The frame lasts until the next one. Each picture is 1,764 of them.
    let is_by = |at: usize| shown(at) * 1_764 < to + 1;
    let keys = movie.pictures.keys.iter().copied();
    let key = keys.filter(|at| is_by(*at)).max().unwrap_or(0);
    let first = to.saturating_sub(RATE as usize) / BLOCK;
    let count = movie.sound.samples.len();
    let (mut sounds, mut pictures) = (None, key);
    let is_heard = |sounds: Option<usize>| sounds >= Some((to / BLOCK + 3).min(count));
    while pictures < (key + 10).min(all.len()) || !is_heard(sounds) {
        match demuxer.next_packet().unwrap().expect(&what) {
            Packet::Audio(packet) => {
                let at = packet.start as usize / BLOCK;
                let is_next = sounds.map_or(at <= first && at + 4 > first, |next| at == next);
                assert!(is_next, "{what}: {at} after {sounds:?}, from {first}");
                assert_eq!(packet.start, (at * BLOCK) as u64, "{what}");
                assert!(*packet.data == movie.sound.samples[at].0[..], "{what}");
                sounds = Some(at + 1);
            }
            Packet::Video(packet) => {
                assert!(pictures < all.len(), "{what}");
                let expected = std::slice::from_ref(&all[pictures]);
                assert_same(&what, std::slice::from_ref(&packet), expected);
                pictures += 1;
            }
        }
    }
}

/// The moments where a picture made from no other starts, and just before; and
/// any others.
const MOMENTS: [usize; 12] = [
    174_000, 15_876, 15_875, 0, 158_759, 158_760, 1, 100_000, 63_503, 63_504, 44_099, 174_635,
];

#[test]
fn any_moment_is_found() {
    for (index, later) in [
        (Index::First, 0),
        (Index::First, 2_000),
        (Index::First, -2_000),
        (Index::Last, 300),
    ] {
        let movie = Movie {
            later,
            ..Movie::new(99)
        };
        for can_jump in [Jumps::Yes, Jumps::No] {
            let mut file = jumps(movie.file(index));
            file.jumps = can_jump;
            let mut demuxer = open(file);
            let what = format!("{index:?}, {later}, {can_jump:?}");
            for to in MOMENTS {
                assert_found(&what, &mut *demuxer, &movie, to);
            }
            assert_end(&what, &mut *demuxer, &movie);
        }
    }
}

#[test]
fn any_moment_is_found_in_fragments() {
    let movie = Movie::new(99);
    // An index that is first has when pictures are shown. A file with one says
    // of each fragment when it starts.
    let is_one = |kind: &Kind| !kind.no_times || kind.index != Some(Index::First);
    for kind in kinds().into_iter().filter(is_one) {
        let bytes = movie.fragments(kind);
        for can_jump in [Jumps::Yes, Jumps::No] {
            let mut file = jumps(bytes.clone());
            file.jumps = can_jump;
            let mut demuxer = open(file);
            let what = format!("{kind:?}, {can_jump:?}");
            for to in MOMENTS {
                assert_found(&what, &mut *demuxer, &movie, to);
            }
            assert_end(&what, &mut *demuxer, &movie);
        }
    }
}

/// After its end there is the last picture, with what that is made from.
fn assert_end(what: &str, demuxer: &mut dyn Demuxer, movie: &Movie) {
    let all = movie.pictures.packets();
    for to in [174_636, 1 << 40, u64::MAX] {
        assert_eq!(demuxer.seek(to), Ok(Sought::Exactly), "{what}, {to}");
        let (_, pictures) = apart(rest(demuxer));
        assert_same(&format!("{what}, {to}"), &pictures, &all[90..]);
    }
    assert_found(what, demuxer, movie, 77_777);
}

/// A clock may not have a whole number of ticks for a picture, nor the sound a
/// whole number of frames.
#[test]
fn a_picture_is_there_from_the_moment_it_starts() {
    let mut movie = Movie::new(90);
    let mp4 = &mut movie.pictures.mp4;
    (mp4.clock, mp4.movie_clock, mp4.edits) = (30_000, 30_000, Vec::new());
    for (_, ticks) in &mut mp4.samples {
        *ticks = 1_001;
    }
    // Each can be started with. There is none for one moment: those after it are
    // shown later than they are decoded.
    movie.pictures.keys = (0..90).collect();
    let is_late = |at: usize| usize::from(at >= 40);
    let offsets = (0..90).map(|at| is_late(at) as i32 * 1_001);
    movie.pictures.offsets = offsets.collect();
    let micros = |at: usize| (at + is_late(at)) as u64 * 1_001 * 1_000_000 / 30_000;
    let frame = |at: usize| (at + is_late(at)) as u64 * 1_001 * u64::from(RATE) / 30_000;
    for bytes in [
        movie.file(Index::First),
        movie.fragments(KIND),
        movie.fragments(Kind { count: 1, ..KIND }),
    ] {
        let mut demuxer = open(jumps(bytes));
        let (_, all) = apart(rest(&mut *demuxer));
        assert_eq!(all.len(), 90);
        for (at, packet) in all.iter().enumerate() {
            let from = Duration::from_micros(micros(at));
            assert_eq!(packet.time, Some(from), "{at}");
            // To the microsecond in which the next one starts.
            let to = (at + is_late(at) + 1) as u64 * 1_001 * 1_000_000 / 30_000;
            assert_eq!(packet.duration, Duration::from_micros(to) - from, "{at}");
        }
        let mut found = |to: u64| {
            demuxer.seek(to).unwrap();
            apart(rest(&mut *demuxer)).1
        };
        for at in [1, 2, 10, 30, 47, 89] {
            // In the frame in which it starts, and in the one before.
            assert_same("then", &found(frame(at)), &all[at..]);
            assert_same("before", &found(frame(at) - 1), &all[at - 1..]);
        }
        assert_same("after the end", &found(u64::MAX), &all[89..]);
    }
}

/// Some don't say how long the last one is: it is there all the same.
#[test]
fn a_last_picture_of_no_length_is_shown() {
    let mut movie = Movie::new(9);
    movie.sound.samples.clear();
    movie.pictures.mp4.samples[8].1 = 0;
    movie.pictures.offsets.fill(0);
    let mut files = Vec::new();
    for edits in [vec![], vec![(0, 0)], vec![(8 * TICKS, 0)]] {
        movie.pictures.mp4.edits = edits;
        files.push(movie.file(Index::First));
    }
    movie.pictures.mp4.edits.clear();
    files.push(movie.fragments(KIND));
    // It may be the only one.
    let mut one = movie.first(1);
    one.pictures.mp4.samples[0].1 = 0;
    for bytes in [one.file(Index::First), one.fragments(KIND)] {
        let mut demuxer = open(jumps(bytes));
        assert_eq!(demuxer.video_len(), Some(Duration::ZERO));
        for _ in 0..2 {
            let (_, pictures) = apart(rest(&mut *demuxer));
            assert_eq!(pictures.len(), 1);
            assert_eq!(pictures[0].time, Some(Duration::ZERO));
            demuxer.seek(1 << 40).unwrap();
        }
    }
    for bytes in files {
        let mut demuxer = open(jumps(bytes));
        assert_eq!(demuxer.video_len(), Some(LONG * 8));
        // Without sound, a moment is a microsecond.
        assert!(demuxer.audio().is_none());
        assert_eq!(demuxer.rate(), 1_000_000);
        let (_, pictures) = apart(rest(&mut *demuxer));
        let times: Vec<_> = pictures.iter().map(|one| one.time).collect();
        assert!(times.iter().copied().eq((0..9).map(|at| Some(LONG * at))));
        assert_eq!(pictures[8].duration, Duration::ZERO);
        demuxer.seek(320_000).unwrap();
        assert_eq!(rest(&mut *demuxer).len(), 9);
    }
}

/// What comes of a picture that its edit says to be shown: which it is, from when
/// on and for how long, in milliseconds. If it says so of none of it, others are
/// made from it.
type Edited = (usize, Option<(u64, u64)>);

/// The edits of a file, by its pictures' clock, what comes then, and for how many
/// milliseconds.
type Edits = (Vec<(u32, i32)>, Vec<Edited>, u64);

fn edits() -> Vec<Edits> {
    // When the picture that is number `number` starts, in the track.
    let from = |number: u32| ((number + 2) * TICKS) as i32;
    let all = |first: usize, off: i64| -> Vec<Edited> {
        let one = |at| {
            let time = shown(at) as i64 * 40 + off;
            (at, u64::try_from(time).ok().map(|time| (time, 40)))
        };
        (first..18).map(one).collect()
    };
    vec![
        (vec![(0, from(0))], all(0, 0), 720),
        // More than there is.
        (vec![(100 * TICKS, from(0))], all(0, 0), 720),
        // From one that others were made for.
        (vec![(0, from(5))], all(0, -200), 520),
        (vec![(0, from(9))], all(9, -360), 360),
        // From the middle of one to the middle of another. The last of all that is
        // shown comes after others that aren't.
        (
            vec![(4 * TICKS, from(1) + 256)],
            vec![
                (0, None),
                (1, Some((100, 40))),
                (2, Some((20, 40))),
                (3, Some((0, 20))),
                (4, Some((60, 40))),
                (5, None),
                (6, None),
                (7, Some((140, 20))),
            ],
            160,
        ),
        // Two, of which the second starts further on, with another key.
        (
            vec![(3 * TICKS, from(0)), (2 * TICKS, from(9))],
            vec![
                (0, Some((0, 40))),
                (1, None),
                (2, Some((80, 40))),
                (3, Some((40, 40))),
                (4, None),
                (9, Some((120, 40))),
                (10, None),
                (11, None),
                (12, Some((160, 40))),
            ],
            200,
        ),
        // Two, of which the second is earlier in the track.
        (
            vec![(2 * TICKS, from(9)), (3 * TICKS, from(0))],
            vec![
                (9, Some((0, 40))),
                (10, None),
                (11, None),
                (12, Some((40, 40))),
                (0, Some((80, 40))),
                (1, None),
                (2, Some((160, 40))),
                (3, Some((120, 40))),
                (4, None),
            ],
            200,
        ),
        // Nothing for a tenth of a second.
        (vec![(1_280, -1), (0, from(0))], all(0, 100), 820),
    ]
}

#[test]
fn only_what_its_edits_say_is_shown() {
    for (edits, expected, len) in edits() {
        // By how many ticks less than it could be a picture is shown later than it
        // is decoded: that may be before it is.
        for less in [0, 2 * TICKS as i32] {
            let mut movie = Movie::new(18);
            for offset in &mut movie.pictures.offsets {
                *offset -= less;
            }
            let of_track = |(len, from): &(u32, i32)| (*len, (from - less).max(-1));
            movie.pictures.mp4.edits = edits.iter().map(of_track).collect();
            let of_count = |count| movie.fragments(Kind { count, ..KIND });
            for (form, bytes) in [
                ("first", movie.file(Index::First)),
                ("last", movie.file(Index::Last)),
                ("1", of_count(1)),
                ("4", of_count(4)),
                ("all", of_count(1_000)),
            ] {
                let what = format!("{edits:?}, {less}, {form}");
                let mut demuxer = open(jumps(bytes));
                let known = demuxer.video_len();
                let packets = movie.pictures.packets();
                let packet = |(at, time): &Edited| VideoPacket {
                    time: time.map(|(from, _)| Duration::from_millis(from)),
                    duration: Duration::from_millis(time.map_or(0, |(_, long)| long)),
                    ..packets[*at].clone()
                };
                let expected: Vec<_> = expected.iter().map(packet).collect();
                let (sounds, pictures) = apart(rest(&mut *demuxer));
                assert_same(&what, &pictures, &expected);
                assert!(sounds == movie.sounds(), "{what}");
                let len = Duration::from_millis(len);
                // Nothing says where fragments end but the end of the last edit.
                let ends = (1..100 * TICKS).contains(&edits.last().unwrap().0);
                if ends || form == "first" || form == "last" {
                    assert_eq!(known, Some(len), "{what}");
                }

                // Each picture is found, with what it is made from.
                for (at, one) in expected.iter().enumerate() {
                    let Some(time) = one.time else { continue };
                    let frame = time.as_micros() as u64 * u64::from(RATE) / 1_000_000;
                    demuxer.seek(frame + 1).unwrap();
                    let (_, pictures) = apart(rest(&mut *demuxer));
                    let first = expected.len() - pictures.len();
                    assert_same(&what, &pictures, &expected[first..]);
                    assert!(first <= at && expected[first].is_key, "{what}, {time:?}");
                    let needless = expected[first + 1..=at].iter().any(|one| one.is_key);
                    assert!(!needless, "{what}, {time:?}");
                }
                // After its end there is the last one, not what comes after that.
                demuxer.seek(u64::MAX).unwrap();
                let (_, pictures) = apart(rest(&mut *demuxer));
                let first = expected.len() - pictures.len();
                assert_same(&what, &pictures, &expected[first..]);
                let last = expected.iter().map(|one| one.time).max().unwrap();
                assert!(pictures.iter().any(|one| one.time == last), "{what}");
            }
        }
    }
}

/// It is known if the file says so, or has an index of its fragments; else it is
/// a guess.
#[test]
fn how_long_the_pictures_are() {
    let mut movie = Movie::new(99);
    let len = |file: File, tracks| media::open(Arc::new(file), tracks).unwrap().video_len();
    let all = LONG * 99;
    for index in [Index::First, Index::Last] {
        let mut shorter = movie.clone();
        shorter.sound.samples.truncate(50);
        // Sound that is played alone is as long as the file is.
        for tracks in [Tracks::Sound, Tracks::SoundAndPictures] {
            assert_eq!(len(jumps(shorter.file(index)), tracks), Some(all));
        }
    }
    let guessed = |file: File, apart: f64| {
        let len = len(file, Tracks::SoundAndPictures).unwrap();
        let ratio = len.as_secs_f64() / all.as_secs_f64();
        assert!((1.0 - apart..1.0 + apart).contains(&ratio), "{len:?}");
        assert_ne!(len, all);
    };
    for kind in kinds() {
        let bytes = movie.fragments(kind);
        // It is guessed once, for what is longer.
        assert_eq!(open(jumps(bytes.clone())).sound().frames, None);
        let is_known = match kind.index {
            Some(Index::First) => true,
            // When its pictures are shown doesn't say when they are decoded.
            Some(Index::Last) => !kind.no_times || kind.count >= 99,
            None => kind.count >= 99,
        };
        if is_known {
            let known = len(jumps(bytes), Tracks::SoundAndPictures);
            assert_eq!(known, Some(all), "{kind:?}");
        } else {
            guessed(jumps(bytes), 0.2);
        }
    }
    // Nobody waits for an index at the end if the rest is needed for it.
    let last = Kind {
        index: Some(Index::Last),
        ..KIND
    };
    let bytes = movie.fragments(last);
    guessed(File::new(bytes.clone()), 0.2);
    // It may be of another file, or of none: here its name is another, then where
    // the last of the eleven starts, then the name of the whole. Or that one has
    // no pictures.
    let index = place(&bytes, b"tfra").start;
    let last = index + 24 + 10 * 25;
    let part = bytes.windows(4).rposition(|name| name == b"moof").unwrap() - 4;
    let pictures = part + place(&bytes[part..], b"trun").start;
    for (at, value) in [
        (index + 4, 0),
        (last + 12, 1),
        (index - 1, b'b'),
        (pictures + 4, b'x'),
    ] {
        let mut other = bytes.clone();
        other[at] = value;
        guessed(jumps(other), 0.2);
    }
    let mut cut = bytes;
    cut.pop();
    guessed(jumps(cut), 0.2);

    // One by one, the first tells nothing of the others.
    for at in 0..99 {
        if movie.pictures.keys.contains(&at) {
            movie.pictures.mp4.samples[at].0 = coded(at, 8_000);
        }
    }
    guessed(jumps(movie.fragments(Kind { count: 1, ..KIND })), 0.3);

    // One that says it is taken at its word.
    let mehd = mp4_box(b"mehd", &[&numbers(&[0, 100 * TICKS])]);
    let mvex = |bytes: Vec<u8>| {
        let at = place(&bytes, b"mvex");
        let trex = &bytes[at.start + 8..at.end];
        replaced(bytes.clone(), b"mvex", &mp4_box(b"mvex", &[&mehd, trex]))
    };
    let bytes = movie.fragments(KIND);
    let longer = mvex(bytes);
    let moov = place(&longer, b"moov");
    let len_of_moov = (moov.len() + mehd.len()) as u32;
    let mut said = longer;
    said[moov.start..moov.start + 4].copy_from_slice(&len_of_moov.to_be_bytes());
    assert_eq!(
        len(File::new(said), Tracks::SoundAndPictures),
        Some(LONG * 100)
    );
}

/// The rest isn't read for it.
#[test]
fn an_index_leads_to_a_picture() {
    let mut movie = Movie::new(1_800);
    for at in 0..1_800 {
        // As large as if they were of a real one.
        movie.pictures.mp4.samples[at].0 = coded(at, 300);
    }
    let kind = |count, index| Kind {
        count,
        index,
        ..KIND
    };
    let mut silent = movie.clone();
    silent.sound.samples.clear();
    // With the sound there are 2 KB for each of 44 packets a second.
    for (movie, more) in [(&silent, 0), (&movie, 200_000)] {
        for (bytes, opened_by, found_by) in [
            (movie.file(Index::First), 50_000, 40_000),
            (movie.file(Index::Last), 60_000, 40_000),
            (
                movie.fragments(kind(18, Some(Index::First))),
                40_000,
                80_000,
            ),
            // Its index is longer than what is looked at for it first.
            (movie.fragments(kind(1, Some(Index::Last))), 200_000, 80_000),
            (movie.fragments(kind(18, Some(Index::Last))), 90_000, 80_000),
        ] {
            let len = bytes.len() as u64;
            assert!(len > 2_000_000);
            let source = Arc::new(jumps(bytes));
            let read = || *source.read.lock().unwrap();
            let mut demuxer = open_shared(&source);
            assert_eq!(demuxer.video_len(), Some(LONG * 1_800));
            let before = read();
            assert!(before < opened_by + more, "{before} of {len}");
            // The picture that is number 1,205, in the group from 1,197 on.
            demuxer
                .seek(1_205 * u64::from(demuxer.rate()) / 25)
                .unwrap();
            let mut found = Vec::new();
            while found.len() < 9 {
                if let Some(Packet::Video(packet)) = demuxer.next_packet().unwrap() {
                    found.push(packet);
                }
            }
            assert_same("found", &found, &movie.pictures.packets()[1_197..1_206]);
            let read = read() - before;
            assert!(read < found_by + more, "{read} of {len}");
        }
    }
}

/// Without an index, all is looked at until there: once for both.
#[test]
fn what_is_looked_at_for_the_one_is_known_of_the_other() {
    let mut movie = Movie::new(1_800);
    for (data, _) in &mut movie.pictures.mp4.samples {
        *data = data.repeat(4);
    }
    let bytes = movie.fragments(KIND);
    let len = bytes.len() as u64;
    let source = Arc::new(jumps(bytes));
    let mut demuxer = open_shared(&source);
    let before = *source.read.lock().unwrap();
    demuxer.seek(1_700 * 1_764).unwrap();
    let read = *source.read.lock().unwrap() - before;
    assert!(
        (len * 8 / 10..len * 11 / 10).contains(&read),
        "{read} of {len}"
    );
}

/// There may be a fragment for each picture, and the last one that is made from
/// no other a thousand before.
#[test]
fn a_key_far_back_is_found_in_a_few_steps() {
    let mut movie = Movie::new(999);
    movie.sound.samples.clear();
    movie.pictures.keys = vec![0];
    let bytes = movie.fragments(Kind { count: 1, ..KIND });
    let len = bytes.len() as u64;
    let source = Arc::new(jumps(bytes));
    let mut demuxer = open_shared(&source);
    // Where all of them are is known then.
    rest(&mut *demuxer);
    let before = *source.read.lock().unwrap();
    demuxer.seek(u64::MAX).unwrap();
    let read = *source.read.lock().unwrap() - before;
    assert!(read < len * 4, "{read} of {len}");
    let (_, pictures) = apart(rest(&mut *demuxer));
    assert_same("all", &pictures, &movie.pictures.packets());
}

/// So that it can be gone back to, once what is before it is gone.
#[test]
fn it_says_from_where_on_it_can_be_decoded() {
    let mut movie = Movie::new(99);
    let mut files = vec![(movie.fragments(KIND), true)];
    // The sound may be before the pictures or after them, also so far that they
    // aren't read in the file's order.
    for later in [300, 1_500, -1_500] {
        movie.later = later;
        files.push((movie.file(Index::First), false));
    }
    let sounds = movie.sounds();
    for (bytes, in_parts) in files {
        let place_of = |data: &[u8]| bytes.windows(data.len()).position(|part| part == data);
        let mut demuxer = open(jumps(bytes.clone()));
        assert_eq!(demuxer.place(), None);
        let (mut expected, mut sounds) = (None, sounds.iter());
        while let Some(packet) = demuxer.next_packet().unwrap() {
            match packet {
                Packet::Audio(packet) => assert!(sounds.next() == Some(&packet)),
                Packet::Video(packet) if packet.is_key => {
                    let shown = packet.time.unwrap().as_millis() as u64 * 441 / 10;
                    let mut from = (shown, place_of(&packet.data).unwrap());
                    // What is next of the sound may be later, or come earlier.
                    if let Some(next) = sounds.as_slice().first() {
                        let place = place_of(&next.data).unwrap();
                        from = (shown.max(next.start), from.1.min(place));
                    }
                    if in_parts {
                        let mut names = bytes[..from.1].windows(4);
                        from.1 = names.rposition(|name| name == b"moof").unwrap() - 4;
                    }
                    expected = Some((from.0, from.1 as u64));
                }
                Packet::Video(_) => {}
            }
            assert_eq!(demuxer.place(), expected);
        }
        assert!(expected.is_some());
    }
}

/// What a file of nine pictures says of them, with `change` made to it.
fn config(change: impl Fn(&mut Mp4)) -> VideoConfig {
    let mut movie = Movie::new(9);
    change(&mut movie.pictures.mp4);
    let demuxer = open(File::new(movie.file(Index::First)));
    demuxer.video().unwrap().clone()
}

#[test]
fn it_says_how_its_pictures_are_shown() {
    let plain = VideoConfig {
        codec: VideoCodec::H264,
        size: Size::new(320, 240),
        pixel_aspect: None,
        rotation: VideoRotation::None,
        color_space: None,
        extra_data: RECORD.into(),
    };
    assert_eq!(config(|_| ()), plain);
    let size = (320, 240);
    let record = mp4_box(b"avcC", &[RECORD]);
    let entry_with = |more: &[u8]| picture_entry(b"avc3", size, &[&record, more].concat());
    assert_eq!(config(|mp4| mp4.entry = entry_with(&[])), plain);

    for (matrix, rotation) in [
        ([1, 0, 0, 1], VideoRotation::None),
        ([0, 1, -1, 0], VideoRotation::Quarter),
        ([-1, 0, 0, -1], VideoRotation::Half),
        ([0, -1, 1, 0], VideoRotation::ThreeQuarters),
        // Larger, too: how large it is shown is up to the page.
        ([0, 2, -2, 0], VideoRotation::Quarter),
        // By half of that, and seen in a mirror.
        ([1, 1, -1, 1], VideoRotation::None),
        ([-1, 0, 0, 1], VideoRotation::None),
        ([0, 0, 0, 0], VideoRotation::None),
    ] {
        for wide in [false, true] {
            let turned = config(|mp4| (mp4.look, mp4.wide) = (look(matrix, size), wide));
            let expected = VideoConfig {
                rotation,
                ..plain.clone()
            };
            assert_eq!(turned, expected, "{matrix:?}, {wide}");
        }
    }

    let pasp = |width, height| mp4_box(b"pasp", &[&numbers(&[width, height])]);
    for (more, shown, aspect) in [
        (pasp(4, 3), size, Some((4, 3))),
        (pasp(1, 1), size, Some((1, 1))),
        // As wide as it is high: 640 by 240 is twice as wide as what it has.
        (Vec::new(), (640, 240), Some((153_600, 76_800))),
        (Vec::new(), (320, 480), Some((76_800, 153_600))),
        // What a pixel is like is the better word for it.
        (pasp(8, 9), (640, 240), Some((8, 9))),
        // These say nothing.
        (pasp(0, 1), size, None),
        (pasp(1, 0), (640, 240), Some((153_600, 76_800))),
        (Vec::new(), (0, 0), None),
        (Vec::new(), (640, 0), None),
    ] {
        let found = config(|mp4| {
            (mp4.entry, mp4.look) = (entry_with(&more), look([1, 0, 0, 1], shown));
        });
        assert_eq!(found.pixel_aspect, aspect, "{shown:?}");
    }

    let space = |matrix, range| Some(YuvColorSpace { matrix, range });
    let colr = |kind: &[u8; 4], matrix: u8, range: &[u8]| {
        mp4_box(b"colr", &[kind, &[0, 9, 0, 16, 0, matrix], range])
    };
    let (hd, full) = (YuvMatrix::Bt709, YuvRange::Full);
    let profile = mp4_box(b"colr", &[b"prof", &[0; 40]]);
    for (what, more, expected) in [
        ("HD", colr(b"nclx", 1, &[0]), space(hd, YuvRange::Limited)),
        ("all of it", colr(b"nclx", 1, &[0x80]), space(hd, full)),
        (
            "SD, in QuickTime's way",
            colr(b"nclc", 6, &[]),
            space(YuvMatrix::Bt601, YuvRange::Limited),
        ),
        ("nothing", colr(b"nclx", 2, &[0x80]), None),
        ("a profile alone", profile.clone(), None),
        (
            "a profile, too",
            [profile, colr(b"nclx", 1, &[0x80])].concat(),
            space(hd, full),
        ),
        ("cut short", colr(b"nclx", 1, &[]), None),
    ] {
        let found = config(|mp4| mp4.entry = entry_with(&more));
        assert_eq!(found.color_space, expected, "{what}");
    }
}

/// A page may have another file for those who can't show this one. Whoever only
/// wants to hear it doesn't mind.
#[test]
fn what_of_a_file_can_be_played() {
    let open =
        |movie: &Movie, tracks| media::open(Arc::new(File::new(movie.file(Index::First))), tracks);
    let size = (320, 240);
    let record = mp4_box(b"avcC", &[RECORD]);
    let of_size = |size| picture_entry(b"avc1", size, &record);
    // Of the profile that has 4:4:4, and says so.
    let other = b"\x01\xf4\x00\x0c\xff\xe1\x00\x19\x67\xf4\x00\x0c\x91\x9b\x28\x28\x3f\x60\
        \x22\x00\x00\x03\x00\x02\x00\x00\x03\x00\x28\x1e\x28\x53\x2c";
    for (what, entry, is_shown) in [
        ("as large as they may be", of_size((4_096, 2_304)), true),
        ("as wide as they may be", of_size((8_192, 16)), true),
        ("too large", of_size((4_096, 2_306)), false),
        ("too wide", of_size((8_194, 16)), false),
        ("none", of_size((0, 240)), false),
        (
            "HEVC",
            picture_entry(b"hvc1", size, &mp4_box(b"hvcC", &[RECORD])),
            false,
        ),
        (
            "without what goes first",
            picture_entry(b"avc1", size, &[]),
            false,
        ),
        (
            "4:4:4",
            picture_entry(b"avc1", size, &mp4_box(b"avcC", &[other])),
            false,
        ),
        ("cut short", mp4_box(b"avc1", &[&[0; 27]]), false),
    ] {
        let mut movie = Movie::new(9);
        movie.pictures.mp4.entry = entry;
        let opened = open(&movie, Tracks::SoundAndPictures);
        let error = opened.map(|_| ()).err();
        assert_eq!(error, (!is_shown).then_some(Error::NotSupported), "{what}");
        let mut demuxer = open(&movie, Tracks::Sound).unwrap();
        assert!(demuxer.video().is_none());
        assert_eq!(demuxer.video_len(), Some(LONG * 9), "{what}");
        let (sounds, pictures) = apart(rest(&mut *demuxer));
        assert!(sounds == movie.sounds() && pictures.is_empty(), "{what}");
    }

    // The first pictures that can be, if there are several.
    let mut movie = Movie::new(9);
    movie.sound.kind = *b"vide";
    movie.sound.entry = picture_entry(b"hvc1", size, &[]);
    let mut demuxer = open(&movie, Tracks::SoundAndPictures).unwrap();
    assert!(demuxer.audio().is_none());
    let (_, pictures) = apart(rest(&mut *demuxer));
    assert_same("the second", &pictures, &movie.pictures.packets());
    assert!(open(&movie, Tracks::Sound).is_err());

    // Pictures without the sound, if that is of no kind that is known, or if there
    // is nothing by which to know it.
    for entry in [entry(b"ac-3", &[]), entry(b".mp3", &[])] {
        let mut movie = Movie::new(99);
        movie.sound.entry = entry;
        let file = jumps(movie.file(Index::First));
        let mut demuxer = media::open(Arc::new(file), Tracks::SoundAndPictures).unwrap();
        assert!(demuxer.audio().is_none());
        assert_eq!(demuxer.rate(), 1_000_000);
        let (sounds, pictures) = apart(rest(&mut *demuxer));
        assert!(sounds.is_empty());
        assert_same("no sound", &pictures, &movie.pictures.packets());
        demuxer.seek(2_000_000).unwrap();
        let Some(Packet::Video(first)) = demuxer.next_packet().unwrap() else {
            panic!("no picture");
        };
        assert_eq!(first.time, Some(LONG * 45));
        assert!(open(&movie, Tracks::Sound).is_err());
    }

    // Sound alone.
    let sound = counting(20_000).file(Index::First, 0);
    let mut demuxer = media::open(Arc::new(File::new(sound)), Tracks::SoundAndPictures).unwrap();
    assert_eq!((demuxer.video(), demuxer.video_len()), (None, None));
    assert_eq!(rest(&mut *demuxer).len(), 20);
}

/// What the sound is may only show in a packet of it. The pictures that are
/// before that in the file aren't lost.
#[test]
fn pictures_may_come_long_before_the_first_sound() {
    let mut mp3 = open_sound(Arc::new(File::new(data("no-xing.mp3")))).unwrap();
    let mut movie = Movie::new(45);
    movie.sound.entry = entry(b".mp3", &[]);
    (movie.sound.clock, movie.sound.samples) = (22_050, Vec::new());
    while let Some(packet) = mp3.next_sound().unwrap() {
        movie.sound.samples.push((packet.data.to_vec(), 576));
    }
    for later in [0, -900, -1_500] {
        movie.later = later;
        let mut file = File::new(movie.file(Index::First));
        file.jumps = Jumps::Yes;
        file.in_order = later > -1_000;
        let mut demuxer = open(file);
        assert_eq!(demuxer.sound().config, mp3.sound().config);
        let (packets, _) = rest_and_more(&mut *demuxer);
        assert_none_is_earlier(&format!("{later}"), &packets);
        let packets: Vec<_> = packets.into_iter().map(|(packet, _)| packet).collect();
        if later > -1_000 {
            let kinds = packets.iter().map(|one| matches!(one, Packet::Video(_)));
            let order = movie.order();
            assert!(kinds.eq(order.iter().map(|(is_picture, _)| *is_picture)));
        }
        let (sounds, pictures) = apart(packets);
        assert_same("first", &pictures, &movie.pictures.packets());
        let samples = movie.sound.samples.iter();
        assert!(
            sounds
                .iter()
                .map(|one| &*one.data)
                .eq(samples.map(|(data, _)| &data[..]))
        );
        // Nor are they there twice after it was sent elsewhere.
        for to in [0, 30_000] {
            let mut file = File::new(movie.file(Index::First));
            (file.jumps, file.in_order) = (Jumps::Yes, false);
            let mut demuxer = open(file);
            demuxer.seek(to).unwrap();
            let (_, pictures) = apart(rest(&mut *demuxer));
            // At 22,050 Hz, a picture is 882 frames.
            let first = to as usize / 882 / 9 * 9;
            assert_same("again", &pictures, &movie.pictures.packets()[first..]);
        }
    }
}

/// A picture without anything isn't one; nor is one that no decoder would take,
/// with which the pictures end, but not the sound.
#[test]
fn samples_that_are_no_pictures() {
    let mut movie = Movie::new(18);
    movie.pictures.mp4.samples[3].0.clear();
    let (sounds, pictures) = apart(rest(&mut *open(File::new(movie.file(Index::First)))));
    let mut expected = movie.pictures.packets();
    expected.remove(3);
    assert_same("one is empty", &pictures, &expected);
    assert!(sounds == movie.sounds());

    let bytes = Movie::new(18).file(Index::First);
    // The sizes of the pictures are after what they are.
    let entry = place(&bytes, b"avcC").end;
    let sizes = entry + place(&bytes[entry..], b"stsz").start + 20;
    for (size, count) in [(16_u32 << 20, 18), ((16 << 20) + 1, 4)] {
        let mut long = bytes.clone();
        long[sizes + 16..sizes + 20].copy_from_slice(&size.to_be_bytes());
        // It is there.
        long.resize(18 << 20, 0);
        let (sounds, pictures) = apart(rest(&mut *open(jumps(long))));
        assert_eq!(pictures.len(), count, "{size}");
        assert!(sounds == movie.sounds(), "{size}");
    }
}

/// Files of FFmpeg's, with the pictures that `media_ffmpeg`'s tests have, twice.
#[test]
fn files_of_ffmpeg() {
    let (record, packets) = clip("h264");
    assert_eq!(record, RECORD);
    let shown = [
        0, 4, 2, 1, 3, 8, 6, 5, 7, 12, 10, 9, 11, 16, 14, 13, 15, 20, 18, 17, 19, 23, 21, 22,
    ];
    let micros = |number: usize| Duration::from_micros(number as u64 * 1_000_000 / 24);
    let expected: Vec<_> = (0..48)
        .map(|at| {
            let number = at / 24 * 24 + shown[at % 24];
            VideoPacket {
                data: packets[at % 24].clone().into(),
                time: Some(micros(number)),
                duration: micros(number + 1) - micros(number),
                is_key: at % 24 == 0,
            }
        })
        .collect();
    let mut chirp = open_sound(Arc::new(File::new(data("chirp.m4a")))).unwrap();
    for name in ["pictures.mp4", "pictures-fragments.mp4"] {
        let mut demuxer = open(jumps(data(name)));
        assert_eq!(demuxer.video_len(), Some(Duration::from_secs(2)), "{name}");
        assert_eq!(demuxer.video().unwrap().size, Size::new(178, 146));
        assert_eq!(*demuxer.video().unwrap().extra_data, *RECORD);
        assert_eq!(demuxer.sound().config, chirp.sound().config, "{name}");
        let (sounds, pictures) = apart(rest(&mut *demuxer));
        assert_same(name, &pictures, &expected);
        assert_eq!(sounds.len(), 45);
        chirp.seek(0).unwrap();
        for found in sounds {
            let sound = chirp.next_sound().unwrap().unwrap();
            assert!(
                (sound.start, sound.data) == (found.start, found.data),
                "{name}"
            );
        }
        for (to, first) in [(22_050, 24), (22_049, 0), (40_000, 24), (0, 0)] {
            demuxer.seek(to).unwrap();
            let (_, pictures) = apart(rest(&mut *demuxer));
            assert_same(name, &pictures, &expected[first..]);
        }
    }
}

/// Those that may be read again and again, or be damaged.
fn files() -> Vec<Vec<u8>> {
    let movie = Movie::new(45);
    let kind = |count, index| Kind {
        count,
        index,
        ..KIND
    };
    vec![
        data("pictures.mp4"),
        data("pictures-fragments.mp4"),
        movie.file(Index::First),
        movie.fragments(kind(9, Some(Index::First))),
        movie.fragments(kind(4, Some(Index::Last))),
    ]
}

#[test]
fn a_source_that_fails_is_not_taken_for_the_file() {
    for bytes in files() {
        let len = bytes.len() as u64;
        for at in (0..2_000).step_by(7).chain((2_000..len).step_by(997)) {
            let mut file = jumps(bytes.clone());
            file.fails = Some((at, ReadError::Network));
            let mut opened = media::open(Arc::new(file), Tracks::SoundAndPictures);
            let error = loop {
                match &mut opened {
                    Err(error) => break Some(*error),
                    Ok(demuxer) => match demuxer.next_packet() {
                        Ok(Some(_)) => {}
                        Ok(None) => break None,
                        Err(error) => break Some(error),
                    },
                }
            };
            // An index at the end may not have been needed.
            let is_whole = error.is_none() && len - at < 1_000;
            assert!(
                is_whole || error == Some(Error::Read(ReadError::Network)),
                "byte {at}"
            );
        }
    }
}

/// Whatever it was in the middle of, what it is sent to next is as it was.
#[test]
fn what_was_interrupted_is_found_all_the_same() {
    for bytes in files() {
        let mut demuxer = open(jumps(bytes.clone()));
        let mut from = |to: u64| {
            demuxer.seek(to).unwrap();
            rest(&mut *demuxer)
        };
        let expected = [from(60_000), from(20_000)];
        // Until nothing is left to be interrupted.
        for after in 0.. {
            let mut file = jumps(bytes.clone());
            // So that there are many.
            file.piece = 1_500;
            let file = Arc::new(file);
            let mut demuxer = open_shared(&file);
            *file.interrupted_after.lock().unwrap() = Some(after);
            let mut interrupted = false;
            for _ in 0..5 {
                interrupted |= demuxer.next_packet().is_err();
            }
            interrupted =
                interrupted || demuxer.seek(40_000).is_err() || demuxer.next_packet().is_err();
            *file.interrupted_after.lock().unwrap() = None;
            for (to, expected) in [60_000, 20_000].into_iter().zip(&expected) {
                demuxer.seek(to).unwrap();
                assert!(rest(&mut *demuxer) == *expected, "after {after}, {to}");
            }
            if !interrupted {
                // The small ones are there by then, all of them.
                assert!(after > 3 || bytes.len() < 1 << 16);
                break;
            }
        }
    }
}

/// It is something or other, or nothing; but it neither takes the thread down
/// nor goes on forever.
#[test]
fn one_that_is_damaged_does_no_harm() {
    // Xorshift: the same damage each time.
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut random = move |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % below as u64) as usize
    };
    let read = |file: File, to: &[u64]| {
        let Ok(mut demuxer) = media::open(Arc::new(file), Tracks::SoundAndPictures) else {
            return;
        };
        let mut packets = 0;
        while let Ok(Some(_)) = demuxer.next_packet() {
            packets += 1;
            assert!(packets < 1 << 21);
        }
        for to in to {
            if demuxer.seek(*to).is_err() {
                return;
            }
            for _ in 0..20 {
                let _ = demuxer.next_packet();
            }
        }
    };
    for bytes in files() {
        for len in (0..bytes.len()).step_by(bytes.len() / 500) {
            read(jumps(bytes[..len].to_vec()), &[]);
        }
        // Where the headers are, and the indexes of the fragments.
        let end = bytes.len();
        let headers: Vec<_> = [b"moov", b"moof", b"sidx", b"mfra"]
            .into_iter()
            .flat_map(|name| {
                let places = bytes.windows(4).enumerate();
                let places = places.filter(move |(_, part)| part == name);
                places.map(|(at, _)| at - 4..(at + 2_000).min(end))
            })
            .collect();
        for _ in 0..3_000 {
            let mut damaged = bytes.clone();
            for _ in 0..=random(4) {
                let within = headers[random(headers.len())].clone();
                let at = within.start + random(within.len());
                damaged[at] = [0, 1, 0x7f, 0x80, 0xff, random(256) as u8][random(6)];
            }
            let mut file = jumps(damaged);
            file.jumps = [Jumps::Yes, Jumps::No][random(2)];
            file.says_len = random(4) > 0;
            let to = [random(90_000) as u64, random(90_000) as u64];
            read(file, &to);
        }
    }
}
