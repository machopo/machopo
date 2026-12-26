//! WebM files that have pictures, and sound with them or not.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use gfx::Size;
use media::{
    AudioPacket, Demuxer, Error, Jumps, Packet, Sought, Tracks, VideoCodec, VideoConfig,
    VideoPacket, VideoRotation,
};
use protocol::viz::{YuvColorSpace, YuvMatrix, YuvRange};

use crate::files::{File, Sound, clip, data, open_sound};
use crate::mp4::jumps;
use crate::mp4_pictures::{apart, open, open_shared, rest};
use crate::webm::{Cues, Webm, element, number, of, open as open_element};

const MS: u64 = 1_000_000;

/// How long a picture is shown.
const LONG: Duration = Duration::from_millis(40);

/// What a picture starts with that is made from no other, one that is made from
/// others, and one that is only there for others to be made from it.
const KEY: u8 = 0x82;
const FOLLOWS: u8 = 0x86;
const HIDDEN: u8 = 0x84;

/// The one of number `at`: each is another one, and as long as no other near it.
fn coded(head: u8, at: usize) -> Vec<u8> {
    let body = (at as u32).to_be_bytes().repeat(30 + at * 7 % 40);
    [&[head, 0x49][..], &body].concat()
}

/// Which it is.
fn number_of(coded: &[u8]) -> usize {
    u32::from_be_bytes(coded[2..6].try_into().unwrap()) as usize
}

/// How a file says which of its pictures are made from no other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flags {
    True,
    /// It says it of all of them, or of none.
    All,
    None,
    /// By what else is in a group with the picture.
    Groups,
}

/// A file of pictures, and of a sound.
#[derive(Clone)]
pub(crate) struct Film {
    sound: Option<Webm>,
    /// What each has, and when it is shown, in nanoseconds.
    pictures: Vec<(Vec<u8>, u64)>,
    /// How many nanoseconds each is shown for, if it is said of all or of each.
    default_duration: Option<u64>,
    durations: Option<u64>,
    flags: Flags,
    /// How many milliseconds of sound are in the file between the sound that
    /// starts as a picture does and that picture; it comes before that if it is
    /// less than 0.
    later: i64,
    /// How many milliseconds a cluster has at most: one starts with each picture that
    /// is made from no other, too, if `at_keys`.
    long: u64,
    at_keys: bool,
    pub(crate) cues: Cues,
    /// They are of the sound.
    cues_of_sound: bool,
    says_len: bool,
    /// What each cluster has before its own blocks.
    between: Vec<u8>,
    duration: Option<f64>,
    /// What it says of its pictures.
    entry: Vec<u8>,
}

/// What a file says of its pictures' size, with `more` of it.
fn settings((width, height): (u64, u64), more: &[u8]) -> Vec<u8> {
    let size = [number(0xb0, width), number(0xba, height)].concat();
    element(0xe0, &[&size, more].concat())
}

impl Film {
    /// Of so many pictures, 25 a second, and 5 seconds of sound. Each 25th is made
    /// from no other.
    pub(crate) fn new(count: usize) -> Self {
        let head = |at| if at % 25 == 0 { KEY } else { FOLLOWS };
        let picture = |at| (coded(head(at), at), at as u64 * 40 * MS);
        Self {
            sound: Some(of("chirp-opus.oga").0),
            pictures: (0..count).map(picture).collect(),
            default_duration: Some(40 * MS),
            durations: None,
            flags: Flags::True,
            later: 0,
            long: 2_000,
            at_keys: true,
            cues: Cues::Last,
            cues_of_sound: false,
            says_len: true,
            between: Vec::new(),
            duration: Some(50_000.0),
            entry: [element(0x86, b"V_VP9"), settings((320, 240), &[])].concat(),
        }
    }

    /// The same, all of which is so many seconds later.
    fn after(mut self, seconds: u64) -> Self {
        let sounds = self.sound.iter_mut().flat_map(|sound| &mut sound.packets);
        for (_, time) in self.pictures.iter_mut().chain(sounds) {
            *time += seconds * 1_000 * MS;
        }
        self.duration = self.duration.map(|end| end + seconds as f64 * 10_000.0);
        self
    }

    /// Whether each block is a picture, and which of its track, in the order in
    /// which the file has them.
    fn order(&self) -> Vec<(bool, usize)> {
        let later = self.later * MS as i64;
        let pictures = self.pictures.iter().enumerate();
        let pictures = pictures.map(|(at, (_, time))| (*time as i64 + later, true, at));
        let sounds = self.sound.iter().flat_map(|sound| &sound.packets);
        let sounds = sounds.enumerate();
        let sounds = sounds.map(|(at, (_, time))| (*time as i64, false, at));
        let mut all: Vec<_> = pictures.chain(sounds).collect();
        all.sort_unstable();
        let order = all.into_iter();
        order.map(|(_, is_picture, at)| (is_picture, at)).collect()
    }

    fn is_key(&self, at: usize) -> bool {
        self.pictures[at].0.first() == Some(&KEY)
    }

    /// The block of a picture or of a sound, in a cluster that starts at `start`, by
    /// a clock whose ticks are of 0.1 ms.
    fn block(&self, is_picture: bool, at: usize, start: u64) -> Vec<u8> {
        let (track, (data, time)) = if is_picture {
            (1, &self.pictures[at])
        } else {
            (2, &self.sound.as_ref().unwrap().packets[at])
        };
        let since = ((time / 100_000) as i64 - start as i64) as i16;
        let head = |flags| [&[0x80 | track][..], &since.to_be_bytes(), &[flags]].concat();
        let is_key = !is_picture || self.is_key(at);
        let flags = match self.flags {
            Flags::All => 0x80,
            Flags::True if is_key => 0x80,
            _ => 0,
        };
        if !is_picture || (self.flags != Flags::Groups && self.durations.is_none()) {
            return element(0xa3, &[&head(flags), &data[..]].concat());
        }
        let mut group = element(0xa1, &[&head(0), &data[..]].concat());
        if let Some(long) = self.durations {
            group.extend(number(0x9b, long / 100_000));
        }
        if !is_key {
            group.extend(element(0xfb, &(-400_i16).to_be_bytes()));
        }
        element(0xa0, &group)
    }

    /// The whole file.
    pub(crate) fn file(&self) -> Vec<u8> {
        let head = element(0x1a45_dfa3, &element(0x4282, b"webm"));
        let mut info = number(0x2a_d7b1, 100_000);
        if let Some(duration) = self.duration {
            info.extend(element(0x4489, &duration.to_be_bytes()));
        }
        let mut tracks = Vec::new();
        if let Some(sound) = &self.sound {
            let track = [
                number(0xd7, 2),
                number(0x83, 2),
                element(0x86, sound.codec.as_bytes()),
                element(0x63a2, &sound.private),
            ];
            tracks.extend(element(0xae, &track.concat()));
        }
        let mut track = [number(0xd7, 1), number(0x83, 1), self.entry.clone()].concat();
        if let Some(long) = self.default_duration {
            track.extend(number(0x23_e383, long));
        }
        tracks.extend(element(0xae, &track));
        let start = [element(0x1549_a966, &info), element(0x1654_ae6b, &tracks)].concat();

        let (mut clusters, mut points) = (Vec::new(), Vec::new());
        let mut body = Vec::new();
        let mut began = None;
        let mut close = |body: &mut Vec<u8>| {
            if !body.is_empty() {
                clusters.extend(if self.says_len {
                    element(0x1f43_b675, body)
                } else {
                    open_element(0x1f43_b675, body)
                });
                body.clear();
            }
            clusters.len()
        };
        for (is_picture, at) in self.order() {
            let time = if is_picture {
                self.pictures[at].1
            } else {
                self.sound.as_ref().unwrap().packets[at].1
            };
            let time = time / 100_000;
            let is_key = is_picture && self.is_key(at);
            let is_new = match began {
                None => true,
                Some((began, _)) => time > began + self.long * 10 || (is_key && self.at_keys),
            };
            if is_new {
                began = Some((time, close(&mut body)));
                body.extend(number(0xe7, time));
                body.extend(&self.between);
            }
            let (began, place) = began.unwrap();
            if is_key && !self.cues_of_sound || (self.cues_of_sound && is_new) {
                points.push((time, place));
            }
            body.extend(self.block(is_picture, at, began));
        }
        close(&mut body);

        let cues = |clusters: usize| {
            let track = if self.cues_of_sound { 2 } else { 1 };
            let points = points.iter().flat_map(|(time, start)| {
                let place = number(0xf1, (clusters + start) as u64);
                let track = element(0xb7, &[number(0xf7, track), place].concat());
                element(0xbb, &[number(0xb3, *time), track].concat())
            });
            element(0x1c53_bb6b, &points.collect::<Vec<_>>())
        };
        let seek = |place: usize| {
            let cues = element(0x53ab, &0x1c53_bb6b_u32.to_be_bytes());
            let seek = [cues, number(0x53ac, place as u64)].concat();
            element(0x114d_9b74, &element(0x4dbb, &seek))
        };
        let body = match self.cues {
            Cues::None => [start, clusters].concat(),
            Cues::First => {
                let before = start.len() + cues(0).len();
                [start, cues(before), clusters].concat()
            }
            Cues::Last => {
                let before = seek(0).len() + start.len();
                let seek = seek(before + clusters.len());
                [seek, start, clusters, cues(before)].concat()
            }
        };
        let segment = if self.says_len {
            element(0x1853_8067, &body)
        } else {
            open_element(0x1853_8067, &body)
        };
        [head, segment].concat()
    }

    /// The packets of its sound, as they come if all of it is played.
    fn sounds(&self) -> Vec<AudioPacket> {
        let mut demuxer = open_sound(Arc::new(File::new(self.file()))).unwrap();
        std::iter::from_fn(|| demuxer.next_sound().unwrap()).collect()
    }

    /// The pictures, as they come then.
    fn packets(&self) -> Vec<VideoPacket> {
        let first = self.pictures.iter().map(|(_, time)| *time).min().unwrap();
        let sounds = self.sound.iter().flat_map(|sound| &sound.packets);
        let first = sounds.map(|(_, time)| *time).min().map_or(first, |sound| {
            let began = self.order()[0].0;
            if began { first } else { sound }
        });
        let packet = |at: usize| VideoPacket {
            data: self.pictures[at].0.clone().into(),
            time: Some(Duration::from_nanos(self.pictures[at].1 - first)),
            duration: LONG,
            is_key: self.is_key(at),
        };
        (0..self.pictures.len()).map(packet).collect()
    }
}

/// Which each is, and what of it is shown: it says more than the packets
/// themselves would where they aren't the same.
fn told(pictures: &[VideoPacket]) -> Vec<(usize, Option<Duration>, Duration, bool)> {
    let one = |one: &VideoPacket| (number_of(&one.data), one.time, one.duration, one.is_key);
    pictures.iter().map(one).collect()
}

#[track_caller]
fn assert_same(what: &str, found: &[VideoPacket], expected: &[VideoPacket]) {
    assert_eq!(told(found), told(expected), "{what}");
    assert!(found == expected, "{what}");
}

/// Files of all kinds there are.
fn kinds() -> Vec<(String, Film)> {
    let mut kinds = Vec::new();
    for cues in [Cues::None, Cues::First, Cues::Last] {
        for (long, at_keys, says_len) in [
            (2_000, true, true),
            (2_000, true, false),
            (2_500, false, true),
            (100, false, false),
        ] {
            for later in [0, 100, -100] {
                let mut film = Film::new(125);
                (film.cues, film.later) = (cues, later);
                (film.long, film.at_keys, film.says_len) = (long, at_keys, says_len);
                kinds.push((format!("{cues:?}, {long}, {at_keys}, {later}"), film));
            }
        }
    }
    let flags = [Flags::All, Flags::None, Flags::Groups];
    kinds.extend(flags.map(|flags| {
        let film = Film {
            flags,
            ..Film::new(125)
        };
        (format!("{flags:?}"), film)
    }));
    kinds
}

/// It is read once, from its start to its end.
#[test]
fn both_come_as_the_file_has_them() {
    for (what, film) in kinds() {
        let mut demuxer = open(File::new(film.file()));
        assert_eq!(demuxer.rate(), 48_000, "{what}");
        assert_eq!(demuxer.sound().frames, None, "{what}");
        assert_eq!(demuxer.video_len(), Some(LONG * 125), "{what}");
        let packets = rest(&mut *demuxer);
        let kinds = packets.iter().map(|one| matches!(one, Packet::Video(_)));
        let order = film.order();
        assert!(kinds.eq(order.iter().map(|(is_picture, _)| *is_picture)));
        let (sounds, pictures) = apart(packets);
        assert!(sounds.len() == 251 && sounds == film.sounds(), "{what}");
        assert_same(&what, &pictures, &film.packets());
    }
}

/// What comes after it was sent to frame `to` are the picture that is there then,
/// after what that is made from, and the sound that is needed for what is heard
/// then, but none that is from long before.
fn assert_found(what: &str, demuxer: &mut dyn Demuxer, film: &Film, to: u64) {
    let what = format!("{what}, frame {to}");
    assert_eq!(demuxer.seek(to), Ok(Sought::Exactly), "{what}");
    let (sounds, pictures) = apart(rest(demuxer));
    let all = film.packets();
    let is_by = |packet: &VideoPacket| packet.time.unwrap().as_micros() as u64 * 48 / 1_000 <= to;
    let key = all.iter().rposition(|one| one.is_key && is_by(one));
    assert_same(&what, &pictures, &all[key.unwrap_or(0)..]);
    let all = film.sounds();
    assert!(all.ends_with(&sounds), "{what}: {}", sounds.len());
    let Some(first) = sounds.first() else {
        assert!(to >= 240_000, "{what}");
        return;
    };
    let needed = to.saturating_sub(48 * 80).min(239_000);
    let is_all = to < 48_000 && sounds.len() == all.len();
    assert!(first.start <= needed || is_all, "{what}: {}", first.start);
    let most = to.saturating_sub(48_000);
    assert!(first.start >= most, "{what}: {}", first.start);
    assert!(to >= 48_000 || is_all, "{what}: {}", first.start);
}

/// The moments where a picture that is made from no other starts, and just before;
/// and any others.
const MOMENTS: [u64; 12] = [
    230_000, 48_000, 47_999, 0, 191_999, 192_000, 1, 100_000, 57_600, 49_000, 143_999, 239_999,
];

#[test]
fn any_moment_is_found() {
    for (what, film) in kinds() {
        for film in [film.clone(), film.after(100)] {
            for can_jump in [Jumps::Yes, Jumps::No] {
                let mut file = jumps(film.file());
                file.jumps = can_jump;
                let mut demuxer = open(file);
                let what = format!("{what}, {can_jump:?}");
                for to in MOMENTS {
                    assert_found(&what, &mut *demuxer, &film, to);
                }
                for to in [240_000, 1 << 40, u64::MAX] {
                    assert_found(&what, &mut *demuxer, &film, to);
                }
                assert_found(&what, &mut *demuxer, &film, 77_777);
            }
        }
    }
}

/// Whatever was read before. An index may be of the sound alone, and then says
/// nothing of where the pictures are.
#[test]
fn the_first_moment_is_found_as_any_other() {
    for (what, mut film) in kinds() {
        for cues_of_sound in [false, true] {
            film.cues_of_sound = cues_of_sound;
            let bytes = film.file();
            for to in MOMENTS {
                let mut demuxer = open(jumps(bytes.clone()));
                let what = format!("{what}, {cues_of_sound}");
                assert_found(&what, &mut *demuxer, &film, to);
            }
        }
    }
}

/// How many bytes are read to get to the picture at frame `to`, at first and once
/// more; of how many.
fn read_for(film: &Film, to: u64) -> ([u64; 2], u64) {
    let bytes = film.file();
    let len = bytes.len() as u64;
    let source = Arc::new(jumps(bytes));
    let mut demuxer = media::open(Arc::clone(&source) as _, Tracks::SoundAndPictures).unwrap();
    let read = [(); 2].map(|()| {
        let before = *source.read.lock().unwrap();
        demuxer.seek(to).unwrap();
        demuxer.next_packet().unwrap().unwrap();
        let read = *source.read.lock().unwrap() - before;
        demuxer.seek(0).unwrap();
        demuxer.next_packet().unwrap().unwrap();
        read
    });
    (read, len)
}

#[test]
fn an_index_leads_to_a_picture() {
    let mut film = Film::new(125);
    for (data, _) in &mut film.pictures {
        data.resize(100_000, 0);
    }
    for (cues, of_sound, first) in [
        (Cues::First, false, 0..900_000),
        (Cues::Last, false, 0..900_000),
        // Each block is looked at, but not what is in it.
        (Cues::None, false, 1_500_000..5_000_000),
        (Cues::First, true, 1_500_000..5_000_000),
        (Cues::Last, true, 1_500_000..5_000_000),
    ] {
        (film.cues, film.cues_of_sound) = (cues, of_sound);
        let first: Range<u64> = first;
        let ([once, again], len) = read_for(&film, 200_000);
        assert!(len > 12_000_000);
        assert!(first.contains(&once), "{cues:?}, {of_sound}: {once}");
        // It knows the way now.
        assert!(again < 900_000, "{cues:?}, {of_sound}: {again}");
    }

    // It is looked for as far as it is, and then nowhere else.
    film.cues = Cues::None;
    let bytes = film.file();
    let len = bytes.len() as u64;
    let source = Arc::new(jumps(bytes));
    let mut demuxer = open_shared(&source);
    demuxer.seek(100_000).unwrap();
    let farthest = *source.farthest.lock().unwrap();
    assert!(
        (len / 5 * 2..len / 2).contains(&farthest),
        "{farthest} of {len}"
    );
    demuxer.seek(200_000).unwrap();
    *source.farthest.lock().unwrap() = 0;
    demuxer.seek(100_000).unwrap();
    demuxer.next_packet().unwrap().unwrap();
    let again = *source.farthest.lock().unwrap();
    assert!(again < farthest, "{again}, {farthest}");

    // Not through all of the sound if the pictures are over.
    let mut over = film.clone();
    over.long = 500;
    over.pictures.truncate(25);
    over.sound
        .as_mut()
        .unwrap()
        .packets
        .iter_mut()
        .for_each(|(data, _)| {
            data.resize(20_000, 0);
        });
    let bytes = over.file();
    let len = bytes.len() as u64;
    let source = Arc::new(jumps(bytes));
    open_shared(&source).seek(60_000).unwrap();
    let farthest = *source.farthest.lock().unwrap();
    assert!(farthest < len / 5 * 4, "{farthest} of {len}");

    // Nor is the index gone for, which is at the end, if it is near.
    film.cues = Cues::Last;
    let source = Arc::new(jumps(film.file()));
    let mut demuxer = open_shared(&source);
    while demuxer.video_to() < Some(LONG * 60) {
        demuxer.next_packet().unwrap();
    }
    demuxer.seek(130_000).unwrap();
    let farthest = *source.farthest.lock().unwrap();
    assert!(farthest < film.file().len() as u64 / 5 * 3, "{farthest}");
}

/// There may be more than a second, and a cluster, between two of them.
#[test]
fn pictures_may_be_seconds_apart() {
    let mut film = Film::new(5);
    film.sound = None;
    film.cues = Cues::None;
    for (at, (data, time)) in film.pictures.iter_mut().enumerate() {
        (*data, *time) = (coded(KEY, at), at as u64 * 3_000 * MS);
    }
    let mut demuxer = open(jumps(film.file()));
    for (to, first) in [
        (1_000_000, 0),
        (3_000_000, 1),
        (5_999_999, 1),
        (6_000_000, 2),
    ] {
        demuxer.seek(to).unwrap();
        let Some(Packet::Video(found)) = demuxer.next_packet().unwrap() else {
            panic!("no picture");
        };
        assert_eq!(number_of(&found.data), first, "{to}");
    }

    // Or the last one that was come by hasn't been looked at.
    let mut demuxer = open(jumps(film.file()));
    demuxer.seek(4_000_000).unwrap();
    demuxer.seek(6_000_000).unwrap();
    let Some(Packet::Video(found)) = demuxer.next_packet().unwrap() else {
        panic!("no picture");
    };
    assert_eq!(number_of(&found.data), 2);
}

/// What the encoder needed first isn't heard, though nobody heard what is before
/// that.
#[test]
fn sound_may_start_later_than_the_pictures() {
    // If it is found as the file is opened, or else as it is played.
    for (later, to) in [(800, 48_000), (2_000, 0)] {
        let mut film = Film::new(125);
        let sound = film.sound.as_mut().unwrap();
        sound.packets.truncate(100);
        for (_, time) in &mut sound.packets {
            *time += later * MS;
        }
        let mut demuxer = open(jumps(film.file()));
        demuxer.seek(to).unwrap();
        let (sounds, _) = apart(rest(&mut *demuxer));
        let first = (sounds[0].start, sounds[0].skip_start);
        assert_eq!(first, (later * 48, 120));
        assert!(sounds == film.sounds());
    }
}

/// Nothing comes later that is from before what it says, and what it says goes on
/// though one of the tracks doesn't.
#[test]
fn it_says_from_when_on_there_may_be_more() {
    let short = |sounds: Range<usize>, pictures: Range<usize>| {
        let mut film = Film::new(125);
        film.pictures = film.pictures[pictures].to_vec();
        let sound = film.sound.as_mut().unwrap();
        sound.packets = sound.packets[sounds].to_vec();
        film
    };
    for (what, film) in [
        ("both", short(0..250, 0..125)),
        ("the sound ends early", short(0..50, 0..125)),
        ("the sound starts late", short(150..250, 0..125)),
        ("the pictures end early", short(0..250, 0..25)),
        ("the pictures start late", short(0..250, 75..125)),
        ("the pictures are later", {
            let film = short(0..250, 0..125);
            Film { later: 300, ..film }
        }),
    ] {
        let mut demuxer = open(jumps(film.file()));
        for to in [0, 120_000] {
            demuxer.seek(to).unwrap();
            let mut packets = Vec::new();
            loop {
                let more = (demuxer.audio_to(), demuxer.video_to());
                let Some(packet) = demuxer.next_packet().unwrap() else {
                    break;
                };
                packets.push((packet, more));
            }
            assert_eq!((demuxer.audio_to(), demuxer.video_to()), (None, None));
            let (mut sound, mut picture) = (u64::MAX, Duration::MAX);
            for (packet, (audio_to, video_to)) in packets.iter().rev() {
                match packet {
                    Packet::Audio(packet) => sound = sound.min(packet.start),
                    Packet::Video(packet) => picture = picture.min(packet.time.unwrap()),
                    Packet::AudioConfig(_) | Packet::VideoConfig(_) => panic!("a file has none"),
                }
                assert!(audio_to.unwrap() <= sound, "{what}: {audio_to:?}, {sound}");
                assert!(video_to.unwrap() <= picture, "{what}: {video_to:?}");
            }
            // By the end, whatever the other did, it is only a second behind.
            let (_, (audio_to, video_to)) = packets.last().unwrap();
            assert!(audio_to.unwrap() >= 3_900 * 48, "{what}: {audio_to:?}");
            let least = Duration::from_millis(3_900);
            assert!(video_to.unwrap() >= least, "{what}: {video_to:?}");
        }
    }

    // The time at which it starts isn't in it.
    let film = Film::new(125).after(100);
    let mut demuxer = open(jumps(film.file()));
    assert_eq!(demuxer.audio_to(), Some(0));
    assert_eq!(demuxer.video_to(), Some(Duration::ZERO));
    while demuxer.next_packet().unwrap().is_some() {
        assert!(demuxer.audio_to().is_none_or(|to| to < 5 * 48_000));
    }

    // The next picture isn't shown at once with the last one.
    let mut alone = Film::new(50);
    alone.sound = None;
    let mut demuxer = open(jumps(alone.file()));
    assert_eq!(demuxer.video_to(), Some(Duration::ZERO));
    for at in 0..50 {
        demuxer.next_packet().unwrap().unwrap();
        let after = LONG * at + Duration::from_micros(1);
        assert_eq!(demuxer.video_to(), Some(after));
        assert_eq!(demuxer.audio_to(), None);
    }
    // Of sound alone there is nothing to say.
    let demuxer = open(jumps(of("chirp-opus.oga").0.file()));
    assert_eq!((demuxer.audio_to(), demuxer.video_to()), (None, None));
}

#[test]
fn pictures_may_come_alone() {
    let mut film = Film::new(125);
    film.sound = None;
    for cues in [Cues::None, Cues::Last] {
        film.cues = cues;
        let film = film.clone().after(7);
        let mut demuxer = open(jumps(film.file()));
        assert!(demuxer.audio().is_none());
        assert_eq!(demuxer.rate(), 1_000_000);
        assert_eq!(demuxer.video_len(), Some(LONG * 125));
        let all = film.packets();
        assert_same("all", &apart(rest(&mut *demuxer)).1, &all);
        for (to, first) in [
            (2_000_000, 50),
            (1_999_999, 25),
            (0, 0),
            (4_900_000, 100),
            (u64::MAX, 100),
        ] {
            demuxer.seek(to).unwrap();
            let (sounds, pictures) = apart(rest(&mut *demuxer));
            assert!(sounds.is_empty());
            assert_same("later", &pictures, &all[first..]);
        }
    }
    // Nobody hears it.
    let error = open_sound(Arc::new(File::new(film.file()))).err();
    assert_eq!(error, Some(Error::NotSupported));
}

#[test]
fn a_picture_without_anything_is_none() {
    let mut film = Film::new(60);
    film.pictures[3].0.clear();
    let mut expected = film.packets();
    expected.remove(3);
    let (_, pictures) = apart(rest(&mut *open(File::new(film.file()))));
    assert_same("one is empty", &pictures, &expected);
}

/// Others are made from them, so they are decoded.
#[test]
fn some_pictures_are_not_shown() {
    let mut film = Film::new(60);
    let hidden = [3, 24, 26, 59];
    for at in hidden {
        film.pictures[at].0[0] = HIDDEN;
    }
    // One of these is in a packet with one that is.
    let index = [0xc9, 170, 0, 20, 0, 0xc9];
    let mut both = coded(HIDDEN, 10);
    both.truncate(170);
    both.extend(&coded(FOLLOWS, 10)[..20]);
    both.extend(index);
    film.pictures[10].0 = both;
    let mut expected = film.packets();
    for at in hidden {
        expected[at].time = None;
    }
    let mut demuxer = open(File::new(film.file()));
    assert_same("all", &apart(rest(&mut *demuxer)).1, &expected);

    // The one before it is shown until the one after it is.
    film.default_duration = None;
    let (_, pictures) = apart(rest(&mut *open(File::new(film.file()))));
    assert_eq!(pictures[4].duration, LONG * 2);
    assert_eq!(pictures[5].duration, LONG);
}

/// A piece of a longer one: what the first pictures were made from isn't there.
#[test]
fn it_starts_with_a_picture_that_is_made_from_no_other() {
    let mut film = Film::new(125);
    film.pictures.drain(..12);
    let expected = &film.packets()[13..];
    let mut demuxer = open(jumps(film.file()));
    assert_same("all", &apart(rest(&mut *demuxer)).1, expected);
    demuxer.seek(20_000).unwrap();
    assert_same("before it", &apart(rest(&mut *demuxer)).1, expected);

    // If there is none, there is nothing to be seen, but it isn't looked for
    // through all of it before anything is heard.
    let mut none = Film::new(125);
    for (at, (data, _)) in none.pictures.iter_mut().enumerate() {
        *data = coded(FOLLOWS, at);
        data.resize(40_000, 0);
    }
    let source = Arc::new(jumps(none.file()));
    let mut demuxer = media::open(Arc::clone(&source) as _, Tracks::SoundAndPictures).unwrap();
    let read = *source.read.lock().unwrap();
    assert!(read < 1_200_000, "{read}");
    let (sounds, pictures) = apart(rest(&mut *demuxer));
    assert_eq!((sounds.len(), pictures.len()), (251, 0));
}

#[test]
fn how_long_the_pictures_are() {
    let durations = |film: &Film| {
        let (_, pictures) = apart(rest(&mut *open(File::new(film.file()))));
        let durations = pictures.iter().map(|one| one.duration.as_millis() as u64);
        durations.collect::<Vec<_>>()
    };
    let mut film = Film::new(4);
    film.default_duration = Some(33 * MS);
    assert_eq!(durations(&film), [33; 4]);
    // What is said of each counts.
    film.durations = Some(35 * MS);
    assert_eq!(durations(&film), [35; 4]);
    (film.default_duration, film.durations) = (Some(0), None);
    film.pictures[3].1 += 10 * MS;
    assert_eq!(durations(&film), [0, 40, 40, 50]);
    film.default_duration = None;
    assert_eq!(durations(&film), [0, 40, 40, 50]);

    // How long all of it is shows if all of it is there.
    let len = |film: &Film, come: u64| {
        let mut file = jumps(film.file());
        file.come = come;
        let mut demuxer = open(file);
        // It is as if it hadn't been gone through.
        let (sounds, pictures) = apart(rest(&mut *demuxer));
        assert_eq!(sounds.len(), film.sounds().len());
        assert_eq!(pictures.len(), film.pictures.len());
        demuxer.video_len().map(|len| len.as_millis())
    };
    film.duration = None;
    let all = film.file().len() as u64;
    assert_eq!(len(&film, all - 1), None);
    assert_eq!(len(&film, all), Some(180));
    // With one at its end that isn't shown.
    film.pictures.push((coded(HIDDEN, 4), 400 * MS));
    assert_eq!(len(&film, 1 << 30), Some(180));
    let demuxer = {
        let mut file = jumps(film.file());
        file.come = 1 << 30;
        open(file)
    };
    assert_eq!(demuxer.sound().frames, Some(251 * 960 - 120));
    // The time at which it ends isn't how long it is.
    let mut film = Film::new(4).after(3);
    assert_eq!(len(&film, 0), Some(5_000));
    film.duration = Some(0.0);
    assert_eq!(len(&film, 0), None);
}

/// So that it can be gone back to, once what is before it is gone.
#[test]
fn it_says_from_where_on_it_can_be_decoded() {
    for sound_too in [true, false] {
        for (what, mut film) in kinds() {
            if !sound_too {
                film.sound = None;
            }
            let bytes = film.after(3).file();
            let mut demuxer = open(jumps(bytes.clone()));
            assert_eq!(demuxer.place(), None);
            let mut places = Vec::new();
            while let Some(packet) = demuxer.next_packet().unwrap() {
                match packet {
                    Packet::Video(packet) if packet.is_key => {
                        let time = packet.time.unwrap();
                        let place = demuxer.place();
                        // In its first second its sound is played from its start.
                        assert_eq!(place.is_none(), sound_too && places.is_empty());
                        places.push((time, place));
                    }
                    _ => assert_eq!(demuxer.place(), places.last().and_then(|(_, place)| *place)),
                }
            }
            assert_eq!(places.len(), 5, "{what}");
            for (time, place) in places {
                let Some((moment, byte)) = place else {
                    continue;
                };
                assert_eq!(bytes[byte as usize..][..4], [0x1f, 0x43, 0xb6, 0x75]);
                // The sound needs a little of what is before.
                let before = if sound_too { 200 } else { 0 };
                let time = time + Duration::from_millis(before);
                let rate = u64::from(demuxer.rate());
                assert_eq!(moment, time.as_millis() as u64 * rate / 1_000, "{what}");
                // All that is played from then on is after that.
                demuxer.seek(moment).unwrap();
                let (sounds, pictures) = apart(rest(&mut *demuxer));
                assert!(pictures[0].time.unwrap() <= time, "{what}");
                let first = sounds.first().map_or(&pictures[0].data, |one| &one.data);
                for data in [first, &pictures[0].data] {
                    let mut parts = bytes.windows(data.len());
                    let at = parts.position(|part| part == &data[..]).unwrap();
                    assert!(at as u64 > byte, "{what}: {at}, {byte}");
                }
            }
        }
    }
}

/// What a file says of its pictures, with `video` and `more` in what it says of the
/// track.
fn config(size: (u64, u64), video: &[u8], more: &[u8]) -> VideoConfig {
    let mut film = Film::new(9);
    let entry = [element(0x86, b"V_VP9"), settings(size, video)].concat();
    film.entry = [&entry, more].concat();
    let demuxer = open(File::new(film.file()));
    demuxer.video().unwrap().clone()
}

#[test]
fn it_says_how_its_pictures_are_shown() {
    let plain = VideoConfig {
        codec: VideoCodec::Vp9,
        size: Size::new(320, 240),
        pixel_aspect: None,
        rotation: VideoRotation::None,
        color_space: None,
        is_pushed: false,
        extra_data: [].into(),
    };
    let size = (320, 240);
    assert_eq!(config(size, &[], &[]), plain);

    let shown = |width, height| [number(0x54b0, width), number(0x54ba, height)].concat();
    for (video, aspect) in [
        (shown(640, 240), Some((240 * 640, 320 * 240))),
        (shown(320, 480), Some((240 * 320, 320 * 480))),
        // As they are, or larger.
        (shown(320, 240), None),
        // Of the one, or of the other alone.
        (number(0x54b0, 640), Some((240 * 640, 320 * 240))),
        (number(0x54ba, 480), Some((240 * 320, 320 * 480))),
        // In centimeters, as an aspect alone, and as nobody knows what.
        (
            [shown(16, 9), number(0x54b2, 1)].concat(),
            Some((240 * 16, 320 * 9)),
        ),
        (
            [shown(16, 9), number(0x54b2, 3)].concat(),
            Some((240 * 16, 320 * 9)),
        ),
        ([shown(16, 9), number(0x54b2, 4)].concat(), None),
        // Nothing at all, and more than can be.
        (shown(0, 240), None),
        (shown(320, 0), None),
        (shown(1 << 31, 9), None),
        (shown(1 << 40, 240), None),
    ] {
        let expected = VideoConfig {
            pixel_aspect: aspect,
            ..plain.clone()
        };
        assert_eq!(config(size, &video, &[]), expected);
    }

    let said = |matrix, range| Some(YuvColorSpace { matrix, range });
    let (sd, hd) = (YuvMatrix::Bt601, YuvMatrix::Bt709);
    let (limited, full) = (YuvRange::Limited, YuvRange::Full);
    let colour = |matrix, range| {
        let matrix = number(0x55b1, matrix);
        element(0x55b0, &[matrix, number(0x55b9, range)].concat())
    };
    for (video, expected) in [
        (colour(1, 1), said(hd, limited)),
        (colour(6, 1), said(sd, limited)),
        (colour(6, 2), said(sd, full)),
        (colour(1, 0), said(hd, limited)),
        (element(0x55b0, &number(0x55b1, 1)), said(hd, limited)),
        (element(0x55b0, &number(0x55b9, 1)), None),
        (colour(2, 1), None),
        (colour(1 << 16 | 1, 1), None),
    ] {
        assert_eq!(config(size, &video, &[]).color_space, expected);
    }
}

/// A page may have another file for those who can't show this one. Whoever only
/// wants to hear it doesn't mind.
#[test]
fn what_of_a_file_can_be_played() {
    let open = |film: &Film, tracks| media::open(Arc::new(File::new(film.file())), tracks);
    let vp9 = |settings: Vec<u8>| [element(0x86, b"V_VP9"), settings].concat();
    let locked = element(0x6d80, &element(0x6240, &[]));
    let plain = settings((320, 240), &[]);
    for (what, entry, is_shown) in [
        ("as large", vp9(settings((4_096, 2_304), &[])), true),
        ("too large", vp9(settings((4_096, 2_306), &[])), false),
        ("too wide", vp9(settings((1 << 32 | 16, 16), &[])), false),
        ("none", vp9(settings((0, 240), &[])), false),
        ("without a size", vp9(Vec::new()), false),
        (
            "VP8",
            [element(0x86, b"V_VP8"), plain.clone()].concat(),
            false,
        ),
        ("of no kind", plain.clone(), false),
        ("locked", vp9([plain.clone(), locked].concat()), false),
    ] {
        let mut film = Film::new(9);
        film.entry = entry;
        let error = open(&film, Tracks::SoundAndPictures).map(|_| ()).err();
        assert_eq!(error, (!is_shown).then_some(Error::NotSupported), "{what}");
        let mut demuxer = open(&film, Tracks::Sound).unwrap();
        assert!(demuxer.video().is_none() && demuxer.video_len().is_none());
        assert_eq!(rest(&mut *demuxer).len(), 251, "{what}");
    }

    // Of more bits, or with more places of its colors: only a picture says it.
    for profile in [0xa2, 0x92, 0xb1] {
        let mut film = Film::new(50);
        for (data, _) in film.pictures.iter_mut().filter(|(data, _)| data[0] == KEY) {
            data[0] = profile;
        }
        let error = open(&film, Tracks::SoundAndPictures).map(|_| ()).err();
        assert_eq!(error, Some(Error::NotSupported), "{profile:#x}");
        assert!(open(&film, Tracks::Sound).is_ok());
    }

    // Pictures without the sound, if that is of no kind that is known.
    let mut film = Film::new(125);
    film.sound.as_mut().unwrap().codec = "A_AC3";
    let mut demuxer = open(&film, Tracks::SoundAndPictures).unwrap();
    assert!(demuxer.audio().is_none());
    let (sounds, pictures) = apart(rest(&mut *demuxer));
    assert!(sounds.is_empty());
    assert_same("no sound", &pictures, &film.packets());
}

/// One block may have several, of which only the first says what it is.
#[test]
fn pictures_may_share_a_block() {
    let mut film = Film::new(0);
    let (one, two) = (coded(KEY, 0), coded(KEY, 1));
    let len = [vec![255; one.len() / 255], vec![(one.len() % 255) as u8]].concat();
    let block = [&[0x81, 0, 0, 0x82, 1][..], &len, &one, &two].concat();
    film.between = element(0xa3, &block);
    let mut demuxer = open(File::new(film.file()));
    let (_, pictures) = apart(rest(&mut *demuxer));
    let found: Vec<_> = pictures
        .iter()
        .map(|one| (number_of(&one.data), one.is_key))
        .collect();
    assert_eq!(found, [(0, true), (1, false)].repeat(3));
}

/// A file of FFmpeg's, with the pictures that `media_ffmpeg`'s tests have, twice.
#[test]
fn a_file_of_ffmpeg() {
    let (_, packets) = clip("vp9");
    let mut demuxer = open(jumps(data("pictures.webm")));
    // With the end of its sound.
    assert_eq!(demuxer.video_len(), Some(Duration::from_millis(2_021)));
    let (sounds, pictures) = apart(rest(&mut *demuxer));
    assert_eq!(pictures.len(), 48);
    for (at, picture) in pictures.iter().enumerate() {
        assert!(*picture.data == packets[at % 24][..], "{at}");
        assert_eq!(picture.is_key, at % 24 == 0, "{at}");
        // It says when to the millisecond.
        let time = picture.time.unwrap().as_micros() as i64;
        let expected = at as i64 * 1_000_000 / 24;
        assert!((time - expected).abs() <= 1_000, "{at}: {time}");
    }
    assert!(sounds.len() > 90);
    for (to, first) in [(48_100, 24), (47_900, 0), (90_000, 24), (0, 0)] {
        demuxer.seek(to).unwrap();
        let (_, found) = apart(rest(&mut *demuxer));
        assert!(found == pictures[first..], "{to}");
    }
}
