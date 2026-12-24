//! How an MP3 file is taken apart, by files made here whose frames have no
//! sound: held against Symphonia's way, which goes through a file from its start
//! alone; and how a moment is found in one.

use std::io::Cursor;
use std::sync::Arc;

use media::{AudioPacket, Demuxer};
use symphonia::core::formats::probe::Hint;
use symphonia::core::io::{MediaSourceStream, ReadOnlySource};

use crate::files::{File, Sound, data, open_sound};

/// Xorshift: the same numbers each time.
pub(crate) struct Random(pub(crate) u64);

impl Random {
    pub(crate) fn below(&mut self, most: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % most as u64) as usize
    }
}

/// Frames of one kind: the header's second byte, its sample rate, and whether
/// it is of one channel.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Kind {
    pub(crate) version: u8,
    pub(crate) rate: u8,
    pub(crate) mono: bool,
}

pub(crate) const CD: Kind = Kind {
    version: 0xfb,
    rate: 0,
    mono: false,
};

impl Kind {
    fn mpeg1(self) -> bool {
        self.version & 0xfe == 0xfa
    }

    fn sample_rate(self) -> usize {
        let rate = [44_100, 48_000, 32_000][usize::from(self.rate)];
        match self.version & 0xfe {
            0xfa => rate,
            0xf2 => rate / 2,
            _ => rate / 4,
        }
    }

    /// How many frames of sound each has.
    pub(crate) fn frames(self) -> u64 {
        if self.mpeg1() { 1_152 } else { 576 }
    }

    /// Where its sound starts, or what is in place of it.
    fn sound(self) -> usize {
        match (self.mpeg1(), self.mono) {
            (true, false) => 36,
            (true, true) | (false, false) => 21,
            (false, true) => 13,
        }
    }

    /// One of the `rate`th bit rate, 1 to 14, with nothing in it.
    pub(crate) fn frame(self, rate: u8, padded: bool) -> Vec<u8> {
        let kilobits = if self.mpeg1() {
            [
                32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
            ]
        } else {
            [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]
        }[usize::from(rate) - 1];
        let scale = if self.mpeg1() { 144_000 } else { 72_000 };
        let mut frame = vec![0; kilobits * scale / self.sample_rate() + usize::from(padded)];
        frame[..4].copy_from_slice(&[
            0xff,
            self.version,
            rate << 4 | self.rate << 2 | u8::from(padded) << 1,
            if self.mono { 0xc0 } else { 0x40 },
        ]);
        frame
    }

    /// `count` of them, each with anything in it, of the bit rates that
    /// `rates` says.
    pub(crate) fn stream(
        self,
        random: &mut Random,
        count: usize,
        rates: impl Fn(usize) -> u8,
    ) -> Vec<Vec<u8>> {
        (0..count)
            .map(|at| {
                let mut frame = self.frame(rates(at), random.below(2) == 0);
                if !self.mono {
                    // Each of the ways to code two channels.
                    frame[3] = (random.below(3) << 6) as u8;
                }
                for byte in &mut frame[4..] {
                    *byte = random.below(256) as u8;
                }
                frame
            })
            .collect()
    }

    /// A first frame that says how many come after it, and with `places` where
    /// each hundredth of their time is.
    pub(crate) fn xing(
        self,
        frames: &[Vec<u8>],
        places: bool,
        lame: Option<(u32, u32)>,
    ) -> Vec<u8> {
        let mut first = self.frame(14, false);
        let bytes = first.len() + frames.iter().map(Vec::len).sum::<usize>();
        let mut tag = b"Xing".to_vec();
        tag.extend([0, 0, 0, if places { 0xf } else { 0xb }]);
        tag.extend((frames.len() as u32).to_be_bytes());
        tag.extend((bytes as u32).to_be_bytes());
        if places {
            let ends: Vec<usize> = frames
                .iter()
                .scan(first.len(), |end, frame| {
                    *end += frame.len();
                    Some(*end - frame.len())
                })
                .collect();
            tag.extend((0..100).map(|at| (ends[at * frames.len() / 100] * 256 / bytes) as u8));
        }
        tag.extend([0, 0, 0, 80]);
        if let Some((delay, padding)) = lame {
            tag.extend(b"Lavc60.31\0\0\0\0\0\0\0\0\0\0\0\0");
            tag.extend(&(delay << 12 | padding).to_be_bytes()[1..]);
        }
        let at = self.sound();
        first[at..][..tag.len()].copy_from_slice(&tag);
        first
    }

    /// The same, as Fraunhofer's encoder says it.
    pub(crate) fn vbri(self, frames: &[Vec<u8>]) -> Vec<u8> {
        const STEP: usize = 10;
        let mut first = self.frame(14, false);
        let bytes = first.len() + frames.iter().map(Vec::len).sum::<usize>();
        let mut tag = b"VBRI\0\x01\0\0\0\x50".to_vec();
        tag.extend((bytes as u32).to_be_bytes());
        tag.extend((frames.len() as u32).to_be_bytes());
        let steps: Vec<_> = frames.chunks(STEP).collect();
        for number in [steps.len(), 3, 2, STEP] {
            tag.extend((number as u16).to_be_bytes());
        }
        for step in steps {
            let bytes = step.iter().map(Vec::len).sum::<usize>();
            tag.extend((bytes.div_ceil(3) as u16).to_be_bytes());
        }
        first[36..][..tag.len()].copy_from_slice(&tag);
        first
    }
}

fn kinds() -> impl Iterator<Item = Kind> {
    let versions = [0xfb, 0xfa, 0xf3, 0xf2, 0xe3, 0xe2];
    versions.into_iter().flat_map(|version| {
        (0..3).flat_map(move |rate| {
            [false, true].map(|mono| Kind {
                version,
                rate,
                mono,
            })
        })
    })
}

fn open(file: File) -> Box<dyn Demuxer> {
    open_sound(Arc::new(file)).unwrap()
}

fn rest(demuxer: &mut dyn Demuxer) -> Vec<AudioPacket> {
    std::iter::from_fn(|| demuxer.next_sound().unwrap()).collect()
}

/// What Symphonia takes `file` apart to, and how long it says that is.
fn theirs(file: Vec<u8>) -> (Vec<AudioPacket>, Option<u64>) {
    let source = ReadOnlySource::new(Cursor::new(file));
    let mut reader = symphonia::default::get_probe()
        .probe(
            &Hint::new(),
            MediaSourceStream::new(Box::new(source), Default::default()),
            Default::default(),
            Default::default(),
        )
        .unwrap();
    let frames = reader.tracks()[0].num_frames;
    // One that is cut short ends with an error.
    let packets = std::iter::from_fn(|| reader.next_packet().ok().flatten())
        .map(|packet| {
            let skip_start = packet.trim_start.get();
            // It may say so of more than the packet has.
            let has = if packet.data[1] & 8 == 0 { 576 } else { 1_152 };
            let skip_end = packet.trim_end.get().min(has);
            let start = packet.pts.get() + skip_start as i64;
            AudioPacket {
                data: packet.data,
                start: start.max(0) as u64,
                skip_start: skip_start as u32,
                skip_end: skip_end as u32,
            }
        })
        .collect();
    (packets, frames)
}

fn assert_as_theirs(what: &str, file: Vec<u8>) -> Box<dyn Demuxer> {
    let (expected, frames) = theirs(file.clone());
    assert!(!expected.is_empty(), "{what}");
    let mut demuxer = open(File::new(file));
    let packets = rest(&mut *demuxer);
    assert_eq!(packets.len(), expected.len(), "{what}");
    for (at, (ours, theirs)) in packets.iter().zip(&expected).enumerate() {
        let times = |packet: &AudioPacket| (packet.start, packet.skip_start, packet.skip_end);
        assert_eq!(times(ours), times(theirs), "{what}, packet {at}");
        assert!(ours.data == theirs.data, "{what}, packet {at}");
    }
    if frames.is_some() {
        assert_eq!(demuxer.sound().frames, frames, "{what}");
    }
    demuxer
}

#[test]
fn every_kind_is_taken_apart_as_symphonia_does() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    for kind in kinds() {
        let rate = |at: usize| (at % 14) as u8 + 1;
        let frames = kind.stream(&mut random, 56, rate);
        let file = frames.concat();
        let demuxer = assert_as_theirs(&format!("{kind:?}"), file.clone());
        let config = &demuxer.sound().config;
        assert_eq!(config.sample_rate as usize, kind.sample_rate());
        assert_eq!(config.channels, if kind.mono { 1 } else { 2 });

        for (what, first) in [
            ("Xing", kind.xing(&frames, true, None)),
            ("no places", kind.xing(&frames, false, None)),
            ("LAME", kind.xing(&frames, true, Some((576, 1_105)))),
            ("little added", kind.xing(&frames, true, Some((0, 100)))),
            (
                "much added",
                kind.xing(&frames, false, Some((3_000, 4_000))),
            ),
        ] {
            // What is long of the last frame's sound is one packet's alone.
            let file = [first, file.clone()].concat();
            assert_as_theirs(&format!("{kind:?}, {what}"), file);
        }
    }
    for kind in [CD, Kind { mono: true, ..CD }] {
        let frames = kind.stream(&mut random, 40, |_| 9);
        let file = [kind.vbri(&frames), frames.concat()].concat();
        assert_as_theirs("VBRI", file);
    }
}

#[test]
fn files_that_were_encoded_are_taken_apart_as_symphonia_does() {
    for name in ["cbr.mp3", "vbr.mp3", "mono.mp3", "no-xing.mp3"] {
        assert_as_theirs(name, data(name));
    }
}

#[test]
fn files_that_are_cut_short_are_taken_apart_as_symphonia_does() {
    let mut random = Random(0x1234_5678_9abc_def0);
    let frames = CD.stream(&mut random, 40, |at| (at % 14) as u8 + 1);
    let whole = frames.concat();
    for len in (4_000..whole.len()).step_by(331) {
        assert_as_theirs(&format!("{len} bytes"), whole[..len].to_vec());
    }
}

#[test]
fn files_that_are_damaged_lose_no_more_than_symphonia_loses() {
    let mut random = Random(0x0dd0_bee5_cafe_f00d);
    let mut same = 0;
    for round in 0..1_500 {
        let kind = kinds().nth(random.below(36)).unwrap();
        let frames = kind.stream(&mut random, 40, |at| (at % 14) as u8 + 1);
        let mut file = frames.concat();
        // In the middle: a header, bytes that are gone, or some that aren't of
        // it.
        let which = 5 + random.below(30);
        let at: usize = frames[..which].iter().map(Vec::len).sum();
        match round % 3 {
            0 => file[at + random.below(3)] ^= 1 << random.below(8),
            1 => {
                file.drain(at + 50..at + 51 + random.below(20));
            }
            _ => {
                let count = 1 + random.below(3_000);
                let junk = (0..count).map(|_| random.below(256) as u8);
                file.splice(at..at, junk);
            }
        }
        let (theirs, _) = theirs(file.clone());
        let ours = rest(&mut *open(File::new(file)));
        let whole = |packets: &[AudioPacket]| {
            let is_whole =
                |packet: &&AudioPacket| frames.iter().any(|frame| **frame == *packet.data);
            packets.iter().filter(is_whole).count()
        };
        assert!(whole(&ours) >= whole(&theirs), "round {round}, {kind:?}");
        same += usize::from(ours == theirs);
    }
    // They differ in how they find the next frame after what is none.
    assert!(same > 1_200, "{same}");
}
