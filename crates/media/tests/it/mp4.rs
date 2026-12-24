//! MP4 files, whose index says where everything is.

use std::sync::Arc;

use media::{AudioCodec, Demuxer, Error, Jumps, Sought};

use crate::files::{Decoded, File, Seeking, Sound, data, decode, open_sound};
use crate::flac;

/// A box of the kind `name`.
pub(crate) fn mp4_box(name: &[u8; 4], body: &[&[u8]]) -> Vec<u8> {
    let body = body.concat();
    let mut one = (body.len() as u32 + 8).to_be_bytes().to_vec();
    one.extend(name);
    one.extend(body);
    one
}

/// Numbers of 32 bits.
pub(crate) fn numbers(numbers: &[u32]) -> Vec<u8> {
    numbers.iter().flat_map(|one| one.to_be_bytes()).collect()
}

/// One with a table: how many lines there are, and those.
pub(crate) fn table(name: &[u8; 4], lines: usize, line: &[u32]) -> Vec<u8> {
    mp4_box(name, &[&numbers(&[0, lines as u32]), &numbers(line)])
}

/// How a track's sound is described, with `inner` for the codec.
pub(crate) fn entry(kind: &[u8; 4], inner: &[u8]) -> Vec<u8> {
    // Two channels and 44,100 Hz, whatever it has.
    let head = numbers(&[0, 1, 0, 0, 2 << 16 | 16, 0, 44_100 << 16]);
    mp4_box(kind, &[&head, inner])
}

/// MPEG-4's way to write how something is coded: `kind` is what kind of codec
/// it is, and `specific` is for that. `flags` has what they say follows, too.
/// Lengths are of at least `len` bytes, which may be more than they need.
pub(crate) fn esds(kind: u8, specific: &[u8], flags: &[u8], len: usize) -> Vec<u8> {
    let descriptor = |tag: u8, body: Vec<u8>| {
        let len = len.max(if body.len() < 0x80 { 1 } else { 2 });
        let mut one = vec![tag];
        for left in (0..len).rev() {
            let more = if left > 0 { 0x80 } else { 0 };
            one.push(more | (body.len() >> (7 * left)) as u8 & 0x7f);
        }
        one.extend(body);
        one
    };
    let mut config = vec![kind, 0x15];
    config.extend([0; 11]);
    config.extend(descriptor(5, specific.to_vec()));
    let mut stream = [&[0, 1], flags].concat();
    stream.extend(descriptor(4, config));
    stream.extend(descriptor(6, vec![2]));
    mp4_box(b"esds", &[&[0; 4], &descriptor(3, stream)])
}

/// A file of one sound, or a track that is one of several.
#[derive(Clone)]
pub(crate) struct Mp4 {
    /// Which kind of track it is, and how it is shown: where its points go, and
    /// how large it is.
    pub(crate) kind: [u8; 4],
    pub(crate) look: [u32; 11],
    pub(crate) entry: Vec<u8>,
    /// What each sample has, and how long it plays, in the track's ticks.
    pub(crate) samples: Vec<(Vec<u8>, u32)>,
    /// How many ticks a second has, by the track's clock and by the movie's.
    pub(crate) clock: u32,
    pub(crate) movie_clock: u32,
    /// How long each is, by the movie's clock, and where it starts, by the
    /// track's.
    pub(crate) edits: Vec<(u32, i32)>,
    /// Its times are written with 64 bits.
    pub(crate) wide: bool,
    /// How many samples there are in each chunk: these, over and over.
    pub(crate) chunks: Vec<u32>,
    /// What comes after the track in the index.
    pub(crate) more: Vec<u8>,
}

/// How many frames a sample of [`counting`] has.
pub(crate) const BLOCK: usize = 1_000;
pub(crate) const RATE: u32 = 44_100;

/// One whose frames are 0, 1, 2... of 32,768, of `count` of them: a FLAC file
/// that is in this one.
pub(crate) fn counting(count: usize) -> Mp4 {
    let whole = flac::counting(1, 1, None);
    let mut info = whole[4..42].to_vec();
    info[4..8].copy_from_slice(&[
        (BLOCK >> 8) as u8,
        BLOCK as u8,
        (BLOCK >> 8) as u8,
        BLOCK as u8,
    ]);
    // How many there are isn't said.
    info[21] = 0;
    let values: Vec<i16> = (0..count).map(|at| at as i16).collect();
    let samples = (0..).zip(values.chunks(BLOCK));
    Mp4 {
        kind: *b"soun",
        look: [0; 11],
        entry: entry(b"fLaC", &mp4_box(b"dfLa", &[&[0; 4], &info])),
        samples: samples
            .map(|(number, values)| (flac::frame(number, values), values.len() as u32))
            .collect(),
        clock: RATE,
        movie_clock: 1_000,
        edits: Vec::new(),
        wide: false,
        chunks: vec![4],
        more: Vec::new(),
    }
}

/// How a file has its index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Index {
    First,
    /// After all else.
    Last,
}

impl Mp4 {
    /// What a box starts with that has times.
    fn version(&self) -> u32 {
        u32::from(self.wide) << 24
    }

    fn time(&self, time: u32, below_0: bool) -> Vec<u8> {
        let high = if below_0 { u32::MAX } else { 0 };
        if self.wide {
            numbers(&[high, time])
        } else {
            numbers(&[time])
        }
    }

    /// When it was made, and when it was changed.
    fn when(&self) -> Vec<u8> {
        self.time(77, false).repeat(2)
    }

    /// The start of one that says how many ticks a second has.
    fn head(&self, clock: u32) -> Vec<u8> {
        [numbers(&[self.version()]), self.when(), numbers(&[clock])].concat()
    }

    /// The boxes of its track, whose samples `stbl` says all of but what they
    /// are.
    pub(crate) fn track(&self, id: u32, stbl: &[u8]) -> Vec<u8> {
        let stsd = mp4_box(b"stsd", &[&numbers(&[0, 1]), &self.entry]);
        let edits: Vec<_> = self
            .edits
            .iter()
            .flat_map(|(len, from)| {
                let from = self.time(*from as u32, *from < 0);
                [self.time(*len, false), from, numbers(&[1 << 16])].concat()
            })
            .collect();
        let head = numbers(&[self.version(), self.edits.len() as u32]);
        let elst = mp4_box(b"elst", &[&head, &edits]);
        let head = [
            numbers(&[self.version() | 7]),
            self.when(),
            numbers(&[id, 0]),
        ]
        .concat();
        let look = [vec![0; 16], numbers(&self.look)].concat();
        let mut parts = vec![mp4_box(b"tkhd", &[&head, &self.time(0, false), &look])];
        if !self.edits.is_empty() {
            parts.push(mp4_box(b"edts", &[&elst]));
        }
        let mdhd = mp4_box(b"mdhd", &[&self.head(self.clock), &[0; 12]]);
        let hdlr = mp4_box(b"hdlr", &[&[0; 8], &self.kind, &[0; 13]]);
        let minf = mp4_box(b"minf", &[&mp4_box(b"stbl", &[&stsd, stbl])]);
        parts.push(mp4_box(b"mdia", &[&mdhd, &hdlr, &minf]));
        mp4_box(b"trak", &[&parts.concat()])
    }

    /// How long all of it is.
    pub(crate) fn ticks(&self) -> u32 {
        self.samples.iter().map(|(_, ticks)| ticks).sum()
    }

    pub(crate) fn movie(&self, parts: &[&[u8]]) -> Vec<u8> {
        let mvhd = mp4_box(b"mvhd", &[&self.head(self.movie_clock), &[0; 84]]);
        mp4_box(b"moov", &[&mvhd, &parts.concat(), &self.more])
    }

    /// Where its samples are, if the first one is at `start`, with `between` bytes
    /// between two chunks.
    pub(crate) fn index(&self, start: usize, between: usize) -> Vec<u8> {
        let mut times: Vec<u32> = Vec::new();
        for (_, ticks) in &self.samples {
            match &mut times[..] {
                [.., count, last] if last == ticks => *count += 1,
                _ => times.extend([1, *ticks]),
            }
        }
        let sizes: Vec<_> = self.samples.iter().map(|(data, _)| data.len()).collect();
        let (mut chunks, mut places, mut before) = (Vec::new(), Vec::new(), (0, start));
        for (number, count) in (1..).zip(self.chunks.iter().cycle()) {
            if before.0 >= sizes.len() {
                break;
            }
            if chunks.len() < 3 || chunks[chunks.len() - 2] != *count {
                chunks.extend([number, *count, 1]);
            }
            places.push(before.1 as u32);
            let end = (before.0 + *count as usize).min(sizes.len());
            let len: usize = sizes[before.0..end].iter().sum();
            before = (end, before.1 + len + between);
        }
        let sizes: Vec<_> = sizes.iter().map(|size| *size as u32).collect();
        let lens = [numbers(&[0, 0, sizes.len() as u32]), numbers(&sizes)].concat();
        [
            table(b"stts", times.len() / 2, &times),
            table(b"stsc", chunks.len() / 3, &chunks),
            mp4_box(b"stsz", &[&lens]),
            table(b"stco", places.len(), &places),
        ]
        .concat()
    }

    /// The whole file.
    pub(crate) fn file(&self, index: Index, between: usize) -> Vec<u8> {
        self.with_index(index, between, |stbl| stbl)
    }

    /// The same, with `change` made to what says where its samples are.
    pub(crate) fn with_index(
        &self,
        index: Index,
        between: usize,
        change: impl Fn(Vec<u8>) -> Vec<u8>,
    ) -> Vec<u8> {
        let start = mp4_box(b"ftyp", &[b"M4A ", &[0; 4], b"isom"]);
        let mut data = Vec::new();
        let mut samples = self.samples.iter();
        for count in self.chunks.iter().cycle() {
            if samples.len() == 0 {
                break;
            }
            for (sample, _) in samples.by_ref().take(*count as usize) {
                data.extend(sample);
            }
            data.resize(data.len() + between, 0xaa);
        }
        let data = mp4_box(b"mdat", &[&data]);
        let movie = |start| self.movie(&[&self.track(1, &change(self.index(start, between)))]);
        match index {
            Index::First => {
                let at = start.len() + movie(0).len() + 8;
                [start, movie(at), data].concat()
            }
            Index::Last => {
                let at = start.len() + 8;
                [start, data, movie(at)].concat()
            }
        }
    }
}

/// One of which any part may be asked for.
pub(crate) fn jumps(bytes: Vec<u8>) -> File {
    let mut file = File::new(bytes);
    (file.jumps, file.in_order) = (Jumps::Yes, false);
    file
}

/// It has these frames of those that are 0, 1, 2... of 32,768.
pub(crate) fn assert_counts(
    what: &str,
    decoded: &Decoded,
    expected: impl IntoIterator<Item = usize>,
) {
    let expected: Vec<_> = expected.into_iter().collect();
    assert_eq!((decoded.end, decoded.silent), (Ok(()), 0), "{what}");
    assert_eq!(decoded.frames(), expected.len(), "{what}");
    for (sample, at) in decoded.samples.iter().zip(expected) {
        assert_eq!(*sample, f32::from(at as i16) / 32_768.0, "{what}, {at}");
    }
}

/// What is next after it was sent `to` a frame is a second before that, which is
/// for the decoder: neither later nor much earlier.
pub(crate) fn assert_near(demuxer: &mut dyn Demuxer, to: u64) {
    demuxer.seek(to).unwrap();
    let packet = demuxer.next_sound().unwrap().unwrap();
    let before = to - u64::from(RATE);
    assert_eq!(packet.start, before - before % BLOCK as u64, "{to}");
}

const COUNT: usize = 60_500;

#[test]
fn it_is_what_was_put_into_it() {
    for chunks in [vec![1], vec![4], vec![3, 3, 1, 5], vec![1_000]] {
        for (index, between) in [(Index::First, 0), (Index::Last, 0), (Index::First, 999)] {
            let what = format!("{chunks:?}, {index:?}, {between}");
            let mut mp4 = counting(COUNT);
            mp4.chunks = chunks.clone();
            let bytes = mp4.file(index, between);
            let file = if index == Index::First {
                // It is read once, from its start to its end.
                File::new(bytes)
            } else {
                jumps(bytes)
            };
            let decoded = decode(file).unwrap();
            assert_eq!(decoded.track.config.codec, AudioCodec::Flac);
            assert_eq!(decoded.track.config.sample_rate, RATE);
            assert_eq!(decoded.track.config.channels, 1);
            assert_eq!(decoded.track.frames, Some(COUNT as u64), "{what}");
            assert_counts(&what, &decoded, 0..COUNT);
        }
    }
}

#[test]
fn any_moment_is_found() {
    let mut mp4 = counting(COUNT * 5);
    mp4.chunks = vec![7, 7, 2];
    // They change now and then: some are of half a block.
    for at in [100, 101, 200] {
        let (_, ticks) = &mut mp4.samples[at];
        *ticks = 1_000;
    }
    for index in [Index::First, Index::Last] {
        let bytes = mp4.file(index, 500);
        let all = decode(jumps(bytes.clone())).unwrap();
        for can_jump in [Jumps::Yes, Jumps::No] {
            let mut file = jumps(bytes.clone());
            file.jumps = can_jump;
            let mut seeking = Seeking::new(file);
            let what = format!("{index:?}, {can_jump:?}");
            for to in [250_000, 0, 1, 302_499, 44_100, 45_099, 45_100, 120_000] {
                seeking.assert_found(&what, to, &all);
            }
            for after in [COUNT as u64 * 5, 1 << 40, u64::MAX] {
                assert_eq!(seeking.demuxer.seek(after), Ok(Sought::Exactly));
                while let Some(packet) = seeking.demuxer.next_sound().unwrap() {
                    assert!(packet.start < COUNT as u64 * 5, "{what}");
                }
            }
            seeking.assert_found(&what, 7_777, &all);
        }
    }
}

/// Each says it in its own way.
#[test]
fn where_its_samples_are_may_be_written_in_other_ways() {
    let mut mp4 = counting(COUNT - 500);
    // As long, all of them.
    for (at, (sample, _)) in mp4.samples.iter_mut().enumerate() {
        *sample = flac::frame(at as u32, &vec![at as i16; BLOCK]);
        sample.resize(2_020, 0);
    }
    let expected = decode(File::new(mp4.file(Index::First, 0))).unwrap();
    assert_eq!(expected.frames(), COUNT - 500);
    let count = mp4.samples.len() as u32;
    let find = |stbl: &[u8], name: &[u8; 4]| {
        let at = stbl.windows(4).position(|part| part == name).unwrap() - 4;
        let len = u32::from_be_bytes(stbl[at..at + 4].try_into().unwrap());
        at..at + len as usize
    };
    let replace = |mut stbl: Vec<u8>, name: &[u8; 4], other: Vec<u8>| {
        let place = find(&stbl, name);
        stbl.splice(place, other);
        stbl
    };
    let same = |stbl| {
        let other = mp4_box(b"stsz", &[&numbers(&[0, 2_020, count])]);
        replace(stbl, b"stsz", other)
    };
    let short = |stbl| {
        let sizes = [2_020_u16.to_be_bytes(); 60].concat();
        let other = mp4_box(b"stz2", &[&numbers(&[0, 16, count]), &sizes]);
        replace(stbl, b"stsz", other)
    };
    let wide = |stbl: Vec<u8>| {
        let place = find(&stbl, b"stco");
        let lines = stbl[place.start + 16..place.end].chunks(4);
        let head = numbers(&[0, lines.len() as u32]);
        let wide: Vec<_> = lines.flat_map(|line| [&[0; 4], line].concat()).collect();
        replace(stbl, b"stco", mp4_box(b"co64", &[&head, &wide]))
    };
    for change in [&same as &dyn Fn(Vec<u8>) -> Vec<u8>, &short, &wide] {
        let bytes = mp4.with_index(Index::First, 0, change);
        let decoded = decode(File::new(bytes.clone())).unwrap();
        assert!(decoded.samples == expected.samples);
        let mut seeking = Seeking::new(jumps(bytes));
        for to in [50_000, 59_999, 3_500] {
            seeking.assert_found("written in another way", to, &expected);
        }
    }
}

#[test]
fn only_what_its_edits_say_is_played() {
    let second = RATE as usize;
    for (edits, expected) in [
        // All of it, by a clock that can't say how long that is.
        (vec![(1_371, 0)], vec![(0, COUNT)]),
        (vec![(1_372, 0)], vec![(0, COUNT)]),
        // To the end.
        (vec![(0, 1_500)], vec![(1_500, COUNT)]),
        (vec![(1_338, 1_500)], vec![(1_500, COUNT)]),
        // To the middle of a sample, and from there.
        (vec![(1_000, 1_024)], vec![(1_024, second + 1_024)]),
        (vec![(500, 0)], vec![(0, second / 2)]),
        (vec![(100, 50_000)], vec![(50_000, 54_410)]),
        // More than there is.
        (vec![(5_000, 30_000)], vec![(30_000, COUNT)]),
        // One after the other, and what was already.
        (
            vec![(1_000, 10_000), (100, 0), (200, 40_001)],
            vec![(10_000, second + 10_000), (0, 4_410), (40_001, 48_821)],
        ),
        // Of nothing.
        (vec![(100, 70_000), (100, 0)], vec![(0, 4_410)]),
        (vec![(100, 70_000)], vec![(0, COUNT)]),
    ] {
        let mut mp4 = counting(COUNT);
        mp4.edits = edits.clone();
        let what = format!("{edits:?}");
        let bytes = mp4.file(Index::First, 0);
        let decoded = decode(jumps(bytes.clone())).unwrap();
        let expected: Vec<_> = expected.iter().flat_map(|(from, to)| *from..*to).collect();
        let frames = expected.len() as u64;
        assert_eq!(decoded.track.frames, Some(frames), "{what}");
        assert_counts(&what, &decoded, expected);
        let mut seeking = Seeking::new(jumps(bytes));
        for to in [frames - 1, 0, frames / 2, frames / 3, 1] {
            seeking.assert_found(&what, to, &decoded);
        }
    }
}

#[test]
fn nothing_is_heard_until_the_first_edit_starts() {
    let mut mp4 = counting(COUNT);
    mp4.edits = vec![(200, -1), (500, 1_000)];
    let bytes = mp4.file(Index::First, 0);
    let decoded = decode(jumps(bytes.clone())).unwrap();
    assert_eq!(decoded.track.frames, Some(8_820 + 22_050));
    assert_eq!((decoded.frames(), decoded.silent), (8_820 + 22_050, 8_820));
    assert_eq!(decoded.samples[8_820], 1_000.0 / 32_768.0);
    let mut seeking = Seeking::new(jumps(bytes));
    seeking.assert_found("the sound", 9_000, &decoded);
    // From where there is none yet, the first there is comes next.
    seeking.demuxer.seek(100).unwrap();
    let packet = seeking.demuxer.next_sound().unwrap().unwrap();
    assert_eq!((packet.start, packet.skip_start), (8_820, 1_000));
}

/// What iTunes adds to a file, with `numbers` in it.
fn itunes(numbers: &str) -> Vec<u8> {
    let text = |name, text: &str| mp4_box(name, &[&[0; 4], text.as_bytes()]);
    let other = mp4_box(
        b"----",
        &[
            &text(b"mean", "com.apple.iTunes"),
            &text(b"name", "Encoding Params"),
            &mp4_box(b"data", &[&[0; 8], b"vers"]),
        ],
    );
    let smooth = mp4_box(
        b"----",
        &[
            &text(b"mean", "com.apple.iTunes"),
            &text(b"name", "iTunSMPB"),
            &mp4_box(b"data", &[&[0, 0, 0, 1, 0, 0, 0, 0], numbers.as_bytes()]),
        ],
    );
    let ilst = mp4_box(b"ilst", &[&other, &smooth]);
    mp4_box(b"udta", &[&mp4_box(b"meta", &[&[0; 4], &ilst])])
}

#[test]
fn itunes_says_it_in_its_own_way() {
    let all = " 00000000 00000840 00000204 000000000000E210 00000000 00000000";
    assert_eq!(0x840 + 0x204 + 0xe210, COUNT);
    let sound = 0x840..0x840 + 0xe210;
    for (numbers, edits, expected) in [
        (all, vec![], sound.clone()),
        // One that says nothing.
        (all, vec![(1_372, 0)], sound),
        // One that does.
        (all, vec![(1_338, 1_500)], 1_500..COUNT),
        // Of other ticks than the track's.
        (
            " 00000000 00000840 00000204 0000000000001000",
            vec![],
            0..COUNT,
        ),
        (" 00000000 00000840 what", vec![], 0..COUNT),
    ] {
        let mut mp4 = counting(COUNT);
        (mp4.edits, mp4.more) = (edits, itunes(numbers));
        let decoded = decode(File::new(mp4.file(Index::First, 0))).unwrap();
        assert_eq!(decoded.track.frames, Some(expected.len() as u64));
        assert_counts(numbers, &decoded, expected);
    }
}

/// What is an MP3's sound by itself, by a clock of so many ticks a second, each
/// packet as long as `ticks` says of when it starts.
fn by_clock(clock: u32, ticks: impl Fn(u64) -> u64) -> (Vec<u8>, Decoded) {
    let alone = decode(File::new(data("no-xing.mp3"))).unwrap();
    let mut demuxer = open_sound(Arc::new(File::new(data("no-xing.mp3")))).unwrap();
    let mut mp4 = Mp4 {
        entry: entry(b".mp3", &[]),
        clock,
        ..counting(0)
    };
    while let Some(packet) = demuxer.next_sound().unwrap() {
        let at = mp4.samples.len() as u64;
        let len = ticks(at + 1) - ticks(at);
        mp4.samples.push((packet.data.to_vec(), len as u32));
    }
    (mp4.file(Index::First, 0), alone)
}

/// How many frames an MP3's packet has, at [`by_clock`]'s rate.
const MP3: u64 = 576;

/// Its times are rounded then, but its sound has no gaps for it.
#[test]
fn a_clock_too_slow_for_its_sound() {
    for clock in [11_025, 22_000, 1_000, 90_000, 44_100] {
        let ticks = |at| at * MP3 * u64::from(clock) / 22_050;
        let (bytes, alone) = by_clock(clock, ticks);
        let decoded = decode(File::new(bytes.clone())).unwrap();
        // To the nearest one that this clock can say.
        let count = alone.frames() as u64 / MP3;
        let frames = (ticks(count) * 44_100 + u64::from(clock)) / (u64::from(clock) * 2);
        assert_eq!(decoded.track.frames, Some(frames), "{clock}");
        assert_eq!((decoded.end, decoded.silent), (Ok(()), 0), "{clock}");
        assert_eq!(decoded.frames() as u64, frames.min(count * MP3));
        let len = decoded.samples.len();
        assert!(decoded.samples == alone.samples[..len], "{clock}");
    }
}

/// As a browser records it: each packet is said to start when it came.
#[test]
fn packets_that_came_a_little_early_or_late() {
    // By up to 10 ms, and 100 ms late from the tenth on, as there was nothing.
    let late = |at: u64| if at >= 10 { 2_205 } else { 0 };
    let ticks = |at: u64| (at * MP3 + at * 7 % 11 * 20 + late(at)).saturating_sub(at.min(1) * 100);
    let (bytes, alone) = by_clock(22_050, ticks);
    let decoded = decode(File::new(bytes)).unwrap();
    let first = 10 * MP3 as usize * 2;
    assert!(decoded.samples[..first] == alone.samples[..first]);
    assert!((1_900..2_500).contains(&decoded.silent));
    let rest = &decoded.samples[first + decoded.silent * 2..];
    assert!(rest.len() > 4 * MP3 as usize);
    assert!(*rest == alone.samples[first..][..rest.len()]);
}

#[test]
fn of_several_tracks_the_first_that_can_be_played_is() {
    let mp4 = counting(COUNT);
    let start = mp4_box(b"ftyp", &[b"mp42", &[0; 4]]);
    let data: Vec<_> = mp4
        .samples
        .iter()
        .flat_map(|(data, _)| data.clone())
        .collect();
    let whole = |others: &[Vec<u8>], sound: &Mp4| {
        let movie = |at| {
            let mut mp4 = sound.clone();
            mp4.chunks = vec![1_000];
            let track = mp4.track(9, &mp4.index(at, 0));
            mp4.movie(&[&others.concat(), &track])
        };
        let at = start.len() + movie(0).len() + 8;
        [start.clone(), movie(at), mp4_box(b"mdat", &[&data])].concat()
    };
    let picture = Mp4 {
        kind: *b"vide",
        ..mp4.clone()
    };
    let locked = Mp4 {
        entry: entry(b"enca", &[]),
        ..mp4.clone()
    };
    let others = [
        picture.track(1, &mp4.index(0, 0)),
        locked.track(2, &mp4.index(0, 0)),
    ];
    let decoded = decode(File::new(whole(&others, &mp4))).unwrap();
    assert_counts("the third", &decoded, 0..COUNT);
    for unknown in [
        locked,
        Mp4 {
            entry: entry(b"ac-3", &[]),
            ..mp4.clone()
        },
        // What it needs isn't there.
        Mp4 {
            entry: entry(b"fLaC", &[]),
            ..mp4.clone()
        },
    ] {
        let result = decode(File::new(whole(&others, &unknown)));
        assert_eq!(result.err(), Some(Error::NotSupported));
    }
}

#[test]
fn other_codecs_in_it_are_as_alone() {
    // In both, a packet is what a sample is.
    let sound = |name: &str| {
        let mut demuxer = open_sound(Arc::new(File::new(data(name)))).unwrap();
        let mut samples = Vec::new();
        while let Some(packet) = demuxer.next_sound().unwrap() {
            samples.push(packet.data.to_vec());
        }
        (demuxer.sound().config.clone(), samples)
    };
    let of = |entry, clock, ticks, samples: Vec<Vec<u8>>| Mp4 {
        entry,
        samples: samples.into_iter().map(|sample| (sample, ticks)).collect(),
        clock,
        movie_clock: clock,
        chunks: vec![5],
        ..counting(0)
    };

    for name in ["stereo-opus.oga", "surround-opus.oga"] {
        let alone = decode(File::new(data(name))).unwrap();
        let (config, samples) = sound(name);
        let head = &config.extra_data;
        // The same, but for the order of its numbers' bytes.
        let mut d_ops = vec![0, head[9], head[11], head[10], 0, 0, 0xbb, 0x80];
        d_ops.extend([head[17], head[16]]);
        d_ops.extend(&head[18..]);
        let entry = entry(b"Opus", &mp4_box(b"dOps", &[&d_ops]));
        let mut mp4 = of(entry, 48_000, 960, samples);
        let decoded = decode(File::new(mp4.file(Index::First, 0))).unwrap();
        assert_eq!(decoded.track.config, config, "{name}");
        // Nothing says where it ends: there may be more than was encoded.
        let len = alone.samples.len();
        assert!(decoded.samples[..len] == alone.samples, "{name}");
        mp4.edits = vec![(alone.frames() as u32, 312)];
        let decoded = decode(File::new(mp4.file(Index::First, 0))).unwrap();
        assert!(decoded.samples == alone.samples, "{name}");
    }

    // All of what is decoded, as it doesn't say what isn't the sound.
    let alone = decode(File::new(data("no-xing.mp3"))).unwrap();
    let (config, samples) = sound("no-xing.mp3");
    for entry in [
        entry(b"mp4a", &esds(0x6b, &[], &[0], 4)),
        entry(b"mp4a", &esds(0x69, &[], &[0], 4)),
        entry(b".mp3", &[]),
    ] {
        let mp4 = of(entry, 22_050, 576, samples.clone());
        let decoded = decode(File::new(mp4.file(Index::First, 0))).unwrap();
        assert_eq!(decoded.track.config, config);
        assert!(decoded.samples == alone.samples);
        let mut seeking = Seeking::new(jumps(mp4.file(Index::Last, 0)));
        seeking.assert_found("MP3", 5_000, &alone);
    }
}

#[test]
fn one_without_its_index_is_none() {
    let bytes = counting(COUNT).file(Index::Last, 0);
    let index = bytes.windows(4).position(|part| part == b"moov").unwrap() - 4;
    for len in [
        8,
        24,
        32,
        1_000,
        index,
        index + 4,
        index + 100,
        bytes.len() - 1,
    ] {
        let result = decode(jumps(bytes[..len].to_vec()));
        assert!(
            matches!(result.err(), Some(Error::NotSupported | Error::Malformed)),
            "{len}"
        );
    }
    // Cut short, it ends there.
    let bytes = counting(COUNT).file(Index::First, 0);
    let decoded = decode(File::new(bytes[..bytes.len() / 2].to_vec())).unwrap();
    assert_eq!(decoded.track.frames, Some(COUNT as u64));
    assert_counts("half", &decoded, 0..decoded.frames());
    assert!((25_000..COUNT).contains(&decoded.frames()));
}
