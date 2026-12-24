//! WebM files.

use std::sync::Arc;

use media::{AudioCodec, Error, Jumps, PlayerEvent, ReadError, Sought, Tracks};

use crate::files::{Decoded, File, Seeking, Sound, data, decode, open_sound};
use crate::mp4::jumps;
use crate::player::player;
use crate::player_seek::Station;

const EBML: u32 = 0x1a45_dfa3;
const SEGMENT: u32 = 0x1853_8067;
const CLUSTER: u32 = 0x1f43_b675;
const CUES: u32 = 0x1c53_bb6b;
const INFO: u32 = 0x1549_a966;

/// The element `id`, with `body` in it.
pub(crate) fn element(id: u32, body: &[u8]) -> Vec<u8> {
    let len = body.len() as u64;
    let len = if len < 0x7f {
        vec![0x80 | len as u8]
    } else {
        (len | 1 << 56).to_be_bytes().to_vec()
    };
    [named(id), len, body.to_vec()].concat()
}

/// One that doesn't say how long it is.
pub(crate) fn open(id: u32, body: &[u8]) -> Vec<u8> {
    [named(id), vec![0xff], body.to_vec()].concat()
}

fn named(id: u32) -> Vec<u8> {
    let zeros = id.leading_zeros() as usize / 8;
    id.to_be_bytes()[zeros..].to_vec()
}

/// One that is a number.
pub(crate) fn number(id: u32, number: u64) -> Vec<u8> {
    element(id, &number.to_be_bytes())
}

/// How the packets of a block are told from each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lacing {
    None,
    Xiph,
    Fixed,
    Ebml,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cues {
    None,
    First,
    Last,
}

/// A file of one sound.
#[derive(Clone)]
pub(crate) struct Webm {
    pub(crate) codec: &'static str,
    pub(crate) private: Vec<u8>,
    /// How much of the start isn't played, in nanoseconds.
    pub(crate) delay: Option<u64>,
    /// And of the end.
    pub(crate) discarded: i64,
    /// What each packet has, and when it is played, in nanoseconds.
    pub(crate) packets: Vec<(Vec<u8>, u64)>,
    /// How many there are in a cluster, and how many in a block.
    pub(crate) in_cluster: usize,
    pub(crate) in_block: usize,
    pub(crate) lacing: Lacing,
    /// How many nanoseconds its times are of.
    pub(crate) tick: u64,
    pub(crate) duration: Option<f64>,
    pub(crate) cues: Cues,
    /// It says how long its clusters are, and all of it.
    pub(crate) says_len: bool,
    /// What it has before its own track, and in each cluster.
    pub(crate) others: Vec<u8>,
    pub(crate) between: Vec<u8>,
    /// More that it says of the track.
    pub(crate) more: Vec<u8>,
}

/// What `name` has, which is an Ogg file, by a clock that says exactly when
/// each packet starts.
pub(crate) fn of(name: &str) -> (Webm, Decoded) {
    let alone = decode(File::new(data(name))).unwrap();
    let mut demuxer = open_sound(Arc::new(File::new(data(name)))).unwrap();
    let config = demuxer.sound().config.clone();
    let head = &config.extra_data;
    let rate = u64::from(config.sample_rate);
    let mut webm = Webm {
        codec: "A_OPUS",
        private: head.to_vec(),
        delay: None,
        discarded: 0,
        packets: Vec::new(),
        in_cluster: 13,
        in_block: 1,
        lacing: Lacing::None,
        tick: 10_000,
        duration: None,
        cues: Cues::None,
        says_len: true,
        others: Vec::new(),
        between: Vec::new(),
        more: Vec::new(),
    };
    if config.codec == AudioCodec::Vorbis {
        webm.codec = "A_VORBIS";
        // Its first header is of 30 bytes; and there are comments.
        let comments = [7; 300];
        webm.private = [&[2, 30, 255, 45], &head[..30], &comments, &head[30..]].concat();
    }
    let unheard = webm.unheard();
    let mut at = 0;
    let (mut end, mut skipped) = (0, 0);
    while let Some(packet) = demuxer.next_sound().unwrap() {
        let time = |frame: u64| frame * 1_000_000_000 / rate;
        // Those of Opus are all as long; and Ogg says when the others start.
        let start = if webm.codec == "A_OPUS" {
            at * 960
        } else if at == 0 {
            0
        } else {
            packet.start + unheard
        };
        webm.packets.push((packet.data.to_vec(), time(start)));
        (end, skipped) = (packet.start, u64::from(packet.skip_end));
        at += 1;
    }
    assert!(end > 0);
    webm.discarded = (skipped * 1_000_000_000).div_ceil(rate) as i64;
    (webm, alone)
}

/// What `name` has, so many times over, with four times as much of something
/// else between it, and an index at its end.
pub(crate) fn long(name: &str, times: usize) -> Webm {
    let (mut webm, _) = of(name);
    let packets = webm.packets.clone();
    // As long as one of Opus is.
    let len = packets.last().unwrap().1 + 20_000_000;
    webm.packets = Vec::new();
    for at in 0..times as u64 {
        let packets = packets.iter().cloned();
        let later = packets.map(|(data, time)| (data, time + at * len));
        webm.packets.extend(later);
    }
    webm.between = element(0xec, &[0; 30_000]);
    webm.cues = Cues::Last;
    webm
}

impl Webm {
    /// How many frames at its start are only what the encoder needed.
    fn unheard(&self) -> u64 {
        if self.codec == "A_OPUS" {
            return u64::from(u16::from_le_bytes([self.private[10], self.private[11]]));
        }
        // Half of a short block.
        1 << (self.private[4 + 28] & 0xf) >> 1
    }

    /// The packets of a cluster that starts at `start`, in ticks.
    fn blocks(&self, start: u64, packets: &[(Vec<u8>, u64)], is_last: bool) -> Vec<u8> {
        let mut blocks = Vec::new();
        let count = packets.len().div_ceil(self.in_block);
        for (at, packets) in (1..).zip(packets.chunks(self.in_block)) {
            let time = (packets[0].1 + self.tick / 2) / self.tick;
            let time = (time as i64 - start as i64) as i16;
            // Its track is number 200.
            let mut block = vec![0x40, 200];
            block.extend(time.to_be_bytes());
            let sizes: Vec<_> = packets.iter().map(|(data, _)| data.len()).collect();
            let (_, others) = sizes.split_last().unwrap();
            match self.lacing {
                Lacing::None => {
                    assert_eq!(packets.len(), 1);
                    block.push(0x80);
                }
                Lacing::Xiph => {
                    block.extend([0x82, others.len() as u8]);
                    for size in others {
                        block.extend(vec![255; size / 255]);
                        block.push((size % 255) as u8);
                    }
                }
                Lacing::Fixed => {
                    assert!(others.iter().all(|size| *size == sizes[0]));
                    block.extend([0x84, others.len() as u8]);
                }
                Lacing::Ebml => {
                    block.extend([0x86, others.len() as u8]);
                    let mut last = None;
                    for size in others {
                        let size = *size as i64;
                        // How much more than the last one, from a middle.
                        let number = last.map_or(size, |last| size - last + 0x1fff);
                        block.extend((number as u16 | 0x4000).to_be_bytes());
                        last = Some(size);
                    }
                }
            }
            block.extend(packets.iter().flat_map(|(data, _)| data));
            blocks.extend(if at == count && is_last && self.discarded != 0 {
                let block = element(0xa1, &block);
                let length = number(0x9b, 1);
                let discarded = number(0x75a2, self.discarded as u64);
                element(0xa0, &[block, length, discarded].concat())
            } else {
                element(0xa3, &block)
            });
        }
        blocks
    }

    /// The whole file.
    pub(crate) fn file(&self) -> Vec<u8> {
        let head = element(EBML, &element(0x4282, b"webm"));
        let mut info = number(0x2a_d7b1, self.tick);
        if let Some(duration) = self.duration {
            info.extend(element(0x4489, &duration.to_be_bytes()));
        }
        let mut track = [number(0xd7, 200), number(0x83, 2)].concat();
        track.extend(element(0x86, self.codec.as_bytes()));
        track.extend(element(0x63a2, &self.private));
        track.extend(self.delay.iter().flat_map(|delay| number(0x56aa, *delay)));
        track.extend(&self.more);
        let tracks = [self.others.clone(), element(0xae, &track)].concat();
        let start = [element(INFO, &info), element(0x1654_ae6b, &tracks)].concat();

        let (mut clusters, mut starts) = (Vec::new(), Vec::new());
        let count = self.packets.len().div_ceil(self.in_cluster);
        for (at, packets) in (1..).zip(self.packets.chunks(self.in_cluster)) {
            let time = packets[0].1 / self.tick;
            let blocks = self.blocks(time, packets, at == count);
            let body = [number(0xe7, time), self.between.clone(), blocks].concat();
            starts.push((time, clusters.len()));
            clusters.extend(if self.says_len {
                element(CLUSTER, &body)
            } else {
                open(CLUSTER, &body)
            });
        }
        // Those at the end are in no order, and not just after the sound.
        if self.cues == Cues::Last {
            starts.reverse();
            clusters.extend(&self.between);
        }
        let cues = |clusters: usize| {
            let points = starts.iter().flat_map(|(time, start)| {
                let place = number(0xf1, (clusters + start) as u64);
                let track = element(0xb7, &[number(0xf7, 200), place].concat());
                element(0xbb, &[number(0xb3, *time), track].concat())
            });
            element(CUES, &points.collect::<Vec<_>>())
        };
        // All that is before the clusters is as long, whatever it says.
        let seek = |place: usize| {
            let seek = [element(0x53ab, &named(CUES)), number(0x53ac, place as u64)];
            let info = [element(0x53ab, &named(INFO)), number(0x53ac, 99)];
            let seeks = [
                element(0x4dbb, &info.concat()),
                element(0x4dbb, &seek.concat()),
            ];
            element(0x114d_9b74, &seeks.concat())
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
            element(SEGMENT, &body)
        } else {
            open(SEGMENT, &body)
        };
        [head, segment].concat()
    }
}

/// Files of all kinds there are.
fn kinds(webm: &Webm) -> Vec<(String, Webm)> {
    let mut kinds = Vec::new();
    for cues in [Cues::None, Cues::First, Cues::Last] {
        for says_len in [true, false] {
            for in_cluster in [1, 13, 1_000] {
                let mut webm = webm.clone();
                (webm.cues, webm.says_len, webm.in_cluster) = (cues, says_len, in_cluster);
                if in_cluster == 1_000 {
                    webm.tick = 1_000_000;
                }
                kinds.push((format!("{cues:?}, {says_len}, {in_cluster}"), webm));
            }
        }
    }
    kinds
}

const FILES: [&str; 6] = [
    "stereo-opus.oga",
    "surround-opus.oga",
    "chirp-opus.oga",
    "stereo.oga",
    "surround.oga",
    "chirp.oga",
];

#[test]
fn it_is_what_was_put_into_it() {
    for name in FILES {
        let (webm, alone) = of(name);
        for (kind, webm) in kinds(&webm) {
            // It is read once, from its start to its end.
            let decoded = decode(File::new(webm.file())).unwrap();
            assert_eq!(decoded.track.config.codec, alone.track.config.codec);
            assert_eq!(
                decoded.track.config.sample_rate,
                alone.track.config.sample_rate
            );
            assert_eq!(decoded.track.config.channels, alone.track.config.channels);
            assert_eq!(decoded.track.frames, None, "{name}, {kind}");
            assert_eq!((decoded.end, decoded.silent), (Ok(()), 0), "{name}, {kind}");
            assert_eq!(decoded.frames(), alone.frames(), "{name}, {kind}");
            assert!(decoded.samples == alone.samples, "{name}, {kind}");
        }
    }
}

#[test]
fn any_moment_is_found() {
    for (name, apart) in [("chirp-opus.oga", 0.001), ("chirp.oga", 0.0)] {
        let (webm, all) = of(name);
        let len = all.frames() as u64;
        for (kind, webm) in kinds(&webm) {
            // Its clock can't say it to the frame.
            if webm.tick != 10_000 {
                continue;
            }
            for can_jump in [Jumps::Yes, Jumps::Perhaps, Jumps::No] {
                let mut file = jumps(webm.file());
                file.jumps = can_jump;
                let mut seeking = Seeking::new(file);
                seeking.apart = apart;
                let what = format!("{name}, {kind}, {can_jump:?}");
                for to in [len - 7_000, 0, 1, len / 2, len / 3, len / 3 * 2, len - 1] {
                    seeking.assert_found(&what, to, &all);
                }
                for after in [len, 1 << 40, u64::MAX] {
                    assert_eq!(seeking.demuxer.seek(after), Ok(Sought::Exactly));
                    while let Some(packet) = seeking.demuxer.next_sound().unwrap() {
                        assert!(packet.start < len, "{what}");
                    }
                }
                seeking.assert_found(&what, 55_555, &all);
            }
        }
    }
}

/// By milliseconds, as nearly all of them are, it is there within one.
#[test]
fn a_moment_is_found_as_well_as_its_clock_can_say() {
    for (name, apart) in [("chirp-opus.oga", 0.001), ("chirp.oga", 0.0)] {
        let (mut webm, all) = of(name);
        webm.tick = 1_000_000;
        let rate = all.track.config.sample_rate as usize;
        // Its start exactly.
        Seeking::new(jumps(webm.file())).assert_found(name, 0, &all);
        let mut demuxer = open_sound(Arc::new(jumps(webm.file()))).unwrap();
        let mut decoder = media::audio_decoder(&all.track.config).unwrap();
        for to in [all.frames() / 2, all.frames() - 9_000, rate * 2] {
            demuxer.seek(to as u64).unwrap();
            decoder.reset();
            let mut found = Vec::new();
            while found.len() < 6_000 {
                let packet = demuxer.next_sound().unwrap().unwrap();
                decoder.send(&packet).unwrap();
                while let Some(buffer) = decoder.receive().unwrap() {
                    let before = (to as u64).saturating_sub(buffer.start) as usize;
                    found.extend(buffer.samples.into_iter().skip(before));
                }
            }
            let is_at = |start: usize| {
                let both = all.samples[start..].iter().zip(&found);
                both.take(3_000)
                    .all(|(was, found)| (was - found).abs() <= apart)
            };
            let most = rate / 1_000 + 1;
            assert!((to - most..=to + most).any(is_at), "{name}, {to}");
        }
    }
}

#[test]
fn what_an_index_says_is_not_looked_for() {
    let (mut webm, all) = of("chirp-opus.oga");
    // As long as it would be with a picture.
    webm.between = element(0xec, &[0; 100_000]);
    let to = all.frames() as u64 - 7_000;
    let mut read_with = |cues, says_len, can_jump| {
        (webm.cues, webm.says_len) = (cues, says_len);
        let mut source = jumps(webm.file());
        source.jumps = can_jump;
        let source = Arc::new(source);
        let mut seeking = Seeking::of(Arc::clone(&source));
        seeking.apart = 0.001;
        let read = || *source.read.lock().unwrap();
        let before = read();
        assert!(before < 200_000, "{before}");
        // It needs no index for what it has come by.
        seeking.demuxer.seek(0).unwrap();
        seeking.demuxer.next_sound().unwrap();
        assert!(read() < 2 * before + 200_000, "{}", read());
        let before = read();
        seeking.assert_found("far on", to, &all);
        let first = read() - before;
        // It knows the way now.
        seeking.assert_found("back a little", to - 30_000, &all);
        let second = read() - before - first;
        seeking.demuxer.seek(0).unwrap();
        seeking.demuxer.next_sound().unwrap();
        let before = read();
        seeking.assert_found("far on again", to, &all);
        let again = read() - before;
        // And what the index said.
        assert!(again < first || cues == Cues::First, "{again}, {first}");
        (first / 16_384, second / 16_384)
    };
    for (cues, says_len, first) in [
        (Cues::First, true, 1..8),
        (Cues::Last, true, 1..8),
        (Cues::Last, false, 1..8),
        // It has to look at each of 20 clusters, but not at what else is there.
        (Cues::None, true, 15..45),
        (Cues::None, false, 15..45),
    ] {
        for can_jump in [Jumps::Yes, Jumps::Perhaps] {
            let what = format!("{cues:?}, {says_len}, {can_jump:?}");
            let read = read_with(cues, says_len, can_jump);
            assert!(first.contains(&read.0), "{what}: {read:?}");
            assert!(read.1 < 8, "{what}: {read:?}");
        }
    }
    // What is better read in order is, without what is at its end.
    let len = webm.file().len() as u64;
    (webm.cues, webm.says_len) = (Cues::Last, true);
    let mut source = jumps(webm.file());
    source.jumps = Jumps::No;
    let source = Arc::new(source);
    let mut seeking = Seeking::of(Arc::clone(&source));
    seeking.apart = 0.001;
    seeking.assert_found("in order", all.frames() as u64 / 2, &all);
    let read = *source.read.lock().unwrap();
    assert!((len / 3..len / 4 * 3).contains(&read), "{read} of {len}");
}

#[test]
fn an_index_is_read_once() {
    let (mut webm, _) = of("chirp-opus.oga");
    // The last cluster is of more than the second that is gone back.
    (webm.cues, webm.in_cluster) = (Cues::Last, 90);
    webm.between = element(0xec, &[0; 100_000]);
    let source = Arc::new(jumps(webm.file()));
    let mut demuxer = open_sound(Arc::clone(&source) as _).unwrap();
    let mut read_for = |to| {
        let before = *source.read.lock().unwrap();
        demuxer.seek(to).unwrap();
        demuxer.next_sound().unwrap().unwrap();
        *source.read.lock().unwrap() - before
    };
    let [first, second] = [(); 2].map(|()| read_for(4_850 * 48));
    assert!(second < first, "{second}, {first}");
}

/// What is there isn't taken for it, nor is it hidden that nothing came.
#[test]
fn an_index_that_isnt_there() {
    let (mut webm, all) = of("chirp-opus.oga");
    webm.between = element(0xec, &[0; 100_000]);
    (webm.cues, webm.says_len) = (Cues::Last, false);
    let bytes = webm.file();
    let at = |id| {
        bytes
            .windows(4)
            .rposition(|part| part == named(id))
            .unwrap()
    };
    let cues = at(CUES);

    let mut file = jumps(bytes.clone());
    file.fails = Some((cues as u64 + 20, ReadError::Network));
    let mut demuxer = open_sound(Arc::new(file)).unwrap();
    // It isn't asked for what has shown already.
    for _ in 0..100 {
        demuxer.next_sound().unwrap().unwrap();
    }
    assert_eq!(demuxer.seek(72_000), Ok(Sought::Exactly));
    let failed = Err(Error::Read(ReadError::Network));
    assert_eq!(demuxer.seek(200_000), failed);

    // It says that the first cluster is it, which is as long as all the rest.
    let first = bytes.windows(4).position(|part| part == named(CLUSTER));
    let segment = bytes.windows(4).position(|part| part == named(SEGMENT));
    let place = number(0x53ac, (first.unwrap() - segment.unwrap() - 5) as u64);
    let said = number(0x53ac, (cues - segment.unwrap() - 5) as u64);
    let said = bytes.windows(said.len()).position(|part| part == said);
    let mut wrong = bytes.clone();
    wrong[said.unwrap()..][..place.len()].copy_from_slice(&place);
    let source = Arc::new(jumps(wrong));
    let mut seeking = Seeking::of(Arc::clone(&source));
    seeking.apart = 0.001;
    seeking.assert_found("without", 60_000, &all);
    let read = *source.read.lock().unwrap();
    assert!(read < bytes.len() as u64 / 2, "{read}");
}

/// Where it is, whatever it was in the middle of.
#[test]
fn what_is_next_is_a_second_before() {
    for name in ["chirp-opus.oga", "chirp.oga", "stereo-opus.oga"] {
        let (mut webm, all) = of(name);
        for (_, time) in &mut webm.packets {
            *time += 100_000_000_000;
        }
        (webm.lacing, webm.in_block, webm.in_cluster) = (Lacing::Ebml, 4, 1_000);
        webm.tick = 1_000_000;
        let rate = u64::from(all.track.config.sample_rate);
        let mut fresh = open_sound(Arc::new(jumps(webm.file()))).unwrap();
        let start = fresh.next_sound().unwrap().unwrap();
        for to in [0, 5, rate * 2, rate * 3 + 77, rate * 5 / 2] {
            // One that has just begun with a block, and one in its middle; and
            // one that is just there.
            for before in [0, 1, 2, 60, 78, 79, 80, 81, 82, 90] {
                let mut demuxer = open_sound(Arc::new(jumps(webm.file()))).unwrap();
                for _ in 0..before {
                    demuxer.next_sound().unwrap();
                }
                demuxer.seek(to).unwrap();
                let Some(packet) = demuxer.next_sound().unwrap() else {
                    assert!(to >= all.frames() as u64, "{name}, {to}");
                    continue;
                };
                let what = format!("{name}, {to} after {before}");
                if to < rate {
                    assert_eq!(packet, start, "{what}");
                    continue;
                }
                fresh.seek(to).unwrap();
                assert_eq!(
                    Some(&packet),
                    fresh.next_sound().unwrap().as_ref(),
                    "{what}"
                );
                // A block is of 80 ms at most.
                let from = to - rate;
                assert!(
                    (from..=from + rate / 10).contains(&packet.start),
                    "{what}: {}",
                    packet.start
                );
            }
        }
    }
}

/// So that a player can say how far it can go back.
#[test]
fn it_says_where_its_cluster_is() {
    for name in ["chirp-opus.oga", "chirp.oga"] {
        let (webm, _) = of(name);
        let bytes = webm.file();
        let mut demuxer = open_sound(Arc::new(jumps(bytes.clone()))).unwrap();
        let mut places = Vec::new();
        while let Some(packet) = demuxer.next_sound().unwrap() {
            let (frame, byte) = demuxer.place().unwrap();
            assert_eq!(bytes[byte as usize..][..4], named(CLUSTER));
            if places.last() != Some(&byte) {
                // The first one of it.
                assert!(packet.start.abs_diff(frame) <= 1, "{name}, {frame}");
                places.push(byte);
            }
        }
        assert_eq!(places.len(), webm.packets.len().div_ceil(webm.in_cluster));
    }
}

#[test]
fn how_long_it_is() {
    for name in FILES {
        let (mut webm, alone) = of(name);
        let len = alone.frames() as u64;
        let mut file = File::new(webm.file());
        // All of it is there, and shows how long it is.
        file.come = file.bytes.len() as u64;
        file.in_order = false;
        let decoded = decode(file).unwrap();
        assert_eq!(decoded.track.frames, Some(len), "{name}");
        assert!(decoded.samples == alone.samples, "{name}");
        // Not if there is more to come.
        let mut file = File::new(webm.file());
        file.come = file.bytes.len() as u64 - 1;
        let demuxer = open_sound(Arc::new(file)).unwrap();
        assert_eq!(demuxer.sound().frames, None, "{name}");
        // As it says, by its clock, and with what isn't played at its start.
        let rate = f64::from(alone.track.config.sample_rate);
        webm.duration = Some(5_000.0 / rate * 100_000.0);
        let said = Some(5_000 - webm.unheard());
        for come in [0, 1 << 30] {
            let mut file = File::new(webm.file());
            file.come = come;
            let demuxer = open_sound(Arc::new(file)).unwrap();
            assert_eq!(demuxer.sound().frames, said, "{name}, {come}");
        }
        // Nothing is none.
        webm.duration = Some(0.0);
        let demuxer = open_sound(Arc::new(File::new(webm.file()))).unwrap();
        assert_eq!(demuxer.sound().frames, None, "{name}");
    }
}

/// So a recording has a length, once all of it is there.
#[test]
fn how_long_it_is_shows_to_who_plays_it() {
    let (webm, alone) = of("stereo-opus.oga");
    let duration = alone.frames() as f64 / 48_000.0;
    let station = Station::new(webm.file());
    let (playing, _speaker, told) = player(station.clone());
    assert_eq!(
        told.next(),
        PlayerEvent::Metadata {
            duration: None,
            video: None,
            has_sound: true
        }
    );
    station.is_over();
    playing.loaded();
    let mut told = std::iter::from_fn(|| Some(told.next()));
    let found = told.find(|event| matches!(event, PlayerEvent::Duration(_)));
    assert_eq!(found, Some(PlayerEvent::Duration(duration)));

    let (_player, _speaker, told) = player(station);
    let duration = Some(duration);
    assert_eq!(
        told.next(),
        PlayerEvent::Metadata {
            duration,
            video: None,
            has_sound: true
        }
    );
}

#[test]
fn what_is_before_the_sound_is_left_out() {
    for name in FILES {
        let (mut webm, alone) = of(name);
        let rate = u64::from(alone.track.config.sample_rate);
        let time = |frames: u64| (frames * 1_000_000_000).div_ceil(rate);
        let channels = usize::from(alone.track.config.channels);
        // It may say it for all codecs alike, and then that is what counts.
        for more in [0, 100, 1_500] {
            webm.delay = Some(time(webm.unheard() + more));
            let decoded = decode(File::new(webm.file())).unwrap();
            let rest = &alone.samples[more as usize * channels..];
            assert_eq!(decoded.silent, 0);
            assert!(decoded.samples == rest, "{name}, {more}");
        }
    }
}

/// As one that was cut out of a longer one.
#[test]
fn it_starts_when_its_first_packet_does() {
    for name in ["chirp-opus.oga", "chirp.oga"] {
        let (mut webm, alone) = of(name);
        for (_, time) in &mut webm.packets {
            *time += 100_000_000_000;
        }
        let len = alone.frames() as u64;
        let end = (100.0 + len as f64 / f64::from(alone.track.config.sample_rate)) * 100_000.0;
        webm.duration = Some(end);
        let decoded = decode(File::new(webm.file())).unwrap();
        assert_eq!(decoded.silent, 0);
        assert!(decoded.samples == alone.samples, "{name}");
        // What isn't played is in it.
        let said = decoded.track.frames.unwrap();
        assert!((len - 400..len).contains(&said), "{name}: {said}");
        let mut seeking = Seeking::new(jumps(webm.file()));
        seeking.apart = 0.001;
        for to in [90_000, 0, 60_000] {
            seeking.assert_found(name, to, &alone);
        }
    }
}

#[test]
fn a_block_may_have_several_packets() {
    for name in ["chirp-opus.oga", "chirp.oga", "surround-opus.oga"] {
        let (mut webm, alone) = of(name);
        // Two of them are longer than a byte can say.
        assert!(
            name != "surround-opus.oga" || webm.packets.iter().any(|(data, _)| data.len() > 255)
        );
        for (lacing, in_block) in [
            (Lacing::Xiph, 1),
            (Lacing::Xiph, 2),
            (Lacing::Xiph, 8),
            (Lacing::Ebml, 1),
            (Lacing::Ebml, 2),
            (Lacing::Ebml, 8),
            (Lacing::Fixed, 1),
        ] {
            (webm.lacing, webm.in_block, webm.in_cluster) = (lacing, in_block, 24);
            webm.tick = 100_000;
            let what = format!("{name}, {lacing:?}, {in_block}");
            let decoded = decode(File::new(webm.file())).unwrap();
            assert_eq!(decoded.silent, 0, "{what}");
            assert!(decoded.samples == alone.samples, "{what}");
        }
    }
    // All as long.
    let (mut webm, _) = of("stereo-opus.oga");
    for (at, (data, _)) in webm.packets.iter_mut().enumerate() {
        *data = vec![at as u8; 50];
        data[0] = 0xfc;
    }
    let packets = |webm: &Webm| {
        let mut demuxer = open_sound(Arc::new(File::new(webm.file()))).unwrap();
        let mut packets = Vec::new();
        while let Some(packet) = demuxer.next_sound().unwrap() {
            packets.push(packet);
        }
        packets
    };
    let expected = packets(&webm);
    assert_eq!(expected.len(), webm.packets.len());
    for in_block in [2, 3, 7] {
        (webm.lacing, webm.in_block, webm.in_cluster) = (Lacing::Fixed, in_block, in_block);
        let found = packets(&webm);
        assert!(found == expected, "{in_block}");
    }
}

/// Each packet comes when it does: Chrome's are of 60 ms, and up to 12 ms off.
#[test]
fn packets_that_came_a_little_early_or_late() {
    let (mut webm, alone) = of("stereo-opus.oga");
    webm.tick = 1_000_000;
    for (at, (_, time)) in (0..).zip(&mut webm.packets) {
        *time += at * 7 % 13 * 1_000_000;
    }
    let decoded = decode(File::new(webm.file())).unwrap();
    assert_eq!(decoded.silent, 0);
    assert!(decoded.samples == alone.samples);
    // But where nothing came for a while, there is nothing.
    for (_, time) in &mut webm.packets[10..] {
        *time += 300_000_000;
    }
    let decoded = decode(File::new(webm.file())).unwrap();
    let before = (10 * 960 - 312) * 2;
    assert!(decoded.samples[..before] == alone.samples[..before]);
    assert!(
        (300 * 48..315 * 48).contains(&decoded.silent),
        "{}",
        decoded.silent
    );
    let rest = &decoded.samples[before + decoded.silent * 2..];
    // What the decoder makes of it doesn't depend on that.
    assert!(rest == &alone.samples[before..]);
}

/// The sound of a film may start after its picture.
#[test]
fn it_is_when_it_is_in_the_whole_file() {
    for name in FILES {
        let (mut webm, alone) = of(name);
        // Of another track, 300 ms before the first cluster has any of its own.
        webm.between = element(0xa3, &[0x81, 0xfe, 0xd4, 0x80, 1, 2, 3]);
        for (_, time) in &mut webm.packets {
            *time += 1_000_000_000;
        }
        (webm.tick, webm.in_cluster) = (1_000_000, 1_000);
        let decoded = decode(File::new(webm.file())).unwrap();
        let before = alone.track.config.sample_rate as usize * 3 / 10;
        assert_eq!((decoded.end, decoded.silent), (Ok(()), before), "{name}");
        let channels = usize::from(alone.track.config.channels);
        assert!(
            decoded.samples[before * channels..] == alone.samples,
            "{name}"
        );
        // Or before it, which isn't heard.
        webm.between = element(0xa3, &[0x81, 0, 100, 0x80, 1, 2, 3]);
        let before = before / 3;
        let decoded = decode(File::new(webm.file())).unwrap();
        assert_eq!((decoded.end, decoded.silent), (Ok(()), 0), "{name}");
        assert!(
            decoded.samples == alone.samples[before * channels..],
            "{name}"
        );
    }
}

/// So that it isn't one that never ends, and isn't kept as a whole.
#[test]
fn one_with_numbers_that_cant_be() {
    let (mut webm, alone) = of("chirp.oga");
    // Its clock stands still: it is one of milliseconds.
    webm.tick = 1_000_000;
    let bytes = webm.file();
    let mut still = bytes.clone();
    let scale = still.windows(3).position(|part| part == [0x2a, 0xd7, 0xb1]);
    still[scale.unwrap() + 4..][..8].fill(0);
    assert!(decode(File::new(still)).unwrap().samples == alone.samples);
    // A packet that is as long as a file.
    let mut huge = webm.clone();
    huge.between = element(0xa3, &vec![0x40; 17 << 20]);
    huge.between[9..14].copy_from_slice(&[0x40, 200, 0, 0, 0x80]);
    huge.in_cluster = 1_000;
    assert!(decode(File::new(huge.file())).unwrap().samples == alone.samples);
    // A time as well.
    huge.between = element(0xe7, &vec![0; 2 << 20]);
    let source = Arc::new(jumps(huge.file()));
    let mut demuxer = open_sound(Arc::clone(&source) as _).unwrap();
    while demuxer.next_sound().unwrap().is_some() {}
    let read = *source.read.lock().unwrap();
    assert!(read < 1 << 20, "{read}");
}

/// What a file says of the end of a packet can be anything.
#[test]
fn what_is_left_out_at_the_end() {
    let (webm, alone) = of("stereo-opus.oga");
    let frames = |discarded| {
        let mut webm = webm.clone();
        webm.discarded = discarded;
        let mut file = File::new(webm.file());
        (file.come, file.in_order) = (file.bytes.len() as u64, false);
        let decoded = decode(file).unwrap();
        let frames = decoded.frames();
        assert_eq!(decoded.track.frames, Some(frames as u64), "{discarded}");
        let both = decoded.samples.iter().zip(&alone.samples);
        assert!(both.into_iter().all(|(found, was)| found == was));
        frames
    };
    let all = webm.packets.len() * 960 - 312;
    assert_eq!(frames(0), all);
    assert_eq!(frames(10_000_000), all - 480);
    // Nothing is before its end but the rest of it.
    assert_eq!(frames(-10_000_000), all);
    for more in [20_000_000, 90_000_000, i64::MAX] {
        assert_eq!(frames(more), all - 960);
    }
}

/// A piece of a longer one: its first packet is a long one, and is only for the
/// next.
#[test]
fn vorbis_from_its_middle_on() {
    for name in ["chirp.oga", "stereo.oga"] {
        let (mut webm, alone) = of(name);
        webm.packets.drain(..6);
        webm.tick = 1_000_000;
        let first = webm.packets[0].1;
        for (_, time) in &mut webm.packets {
            *time -= first;
        }
        let decoded = decode(File::new(webm.file())).unwrap();
        assert_eq!((decoded.end, decoded.silent), (Ok(()), 0), "{name}");
        let (found, all) = (decoded.samples.len(), alone.samples.len());
        assert!((all / 2..all).contains(&found), "{name}: {found} of {all}");
        assert!(decoded.samples == alone.samples[all - found..], "{name}");
    }
}

/// Why `webm` isn't one that can be played.
fn opened(webm: &Webm) -> Option<Error> {
    open_sound(Arc::new(File::new(webm.file()))).err()
}

#[test]
fn of_several_tracks_the_first_that_can_be_played_is() {
    let (webm, alone) = of("chirp.oga");
    let entry = |number_of: u64, kind: u64, codec: &[u8], more: &[u8]| {
        let entry = [
            number(0xd7, number_of),
            number(0x83, kind),
            element(0x86, codec),
            element(0x63a2, &webm.private),
            more.to_vec(),
        ];
        element(0xae, &entry.concat())
    };
    let locked = element(0x6d80, &element(0x6240, &[]));
    let mut more = webm.clone();
    more.others = [
        entry(1, 1, b"V_VP8", &[]),
        entry(2, 1, b"A_VORBIS", &[]),
        entry(3, 2, b"A_AC3", &[]),
        entry(4, 2, b"A_VORBIS", &locked),
        // What it needs isn't there.
        entry(5, 2, b"A_OPUS", &[]),
        // One that was, and was written over in part.
        element(0xec, &entry(6, 2, b"A_VORBIS", &[])[9..]),
    ]
    .concat();
    // Blocks of theirs, and one of nothing that is known.
    let block = |track: u8| element(0xa3, &[&[0x80 | track, 0, 0, 0x80][..], &[0; 700]].concat());
    more.between = [block(1), block(4), block(5), element(0xec, &[0; 9])].concat();
    let decoded = decode(File::new(more.file())).unwrap();
    assert!(decoded.samples == alone.samples);
    // Who wants to see it, too, may have another file with pictures that can be.
    let to_see = |webm: &Webm| {
        let file = Arc::new(File::new(webm.file()));
        media::open(file, Tracks::SoundAndPictures)
    };
    assert_eq!(to_see(&more).err(), Some(Error::NotSupported));
    let demuxer = to_see(&webm).unwrap();
    assert!(demuxer.audio().is_some() && demuxer.video().is_none());

    // Without the last one there is none.
    let mut none = more.clone();
    none.more = locked;
    assert_eq!(
        decode(File::new(none.file())).err(),
        Some(Error::NotSupported)
    );
    for (codec, at, byte) in [
        // A rate of 0, no channels, more than there may be, sizes of blocks
        // that can't be, and other headers.
        ("A_VORBIS", 4 + 11, 0),
        ("A_VORBIS", 4 + 11, 9),
        ("A_VORBIS", 4 + 28, 0x5b),
        ("A_VORBIS", 4 + 28, 0xe8),
        ("A_VORBIS", 4, 3),
        ("A_VORBIS", 0, 1),
        ("A_VORBIS", 4 + 30 + 300, 1),
        ("A_FLAC", 0, 2),
    ] {
        let mut broken = webm.clone();
        broken.codec = codec;
        broken.private[at] = byte;
        assert_eq!(opened(&broken), Some(Error::NotSupported), "{codec}, {at}");
    }
    let mut broken = webm.clone();
    broken.private[4 + 12..4 + 16].fill(0);
    assert_eq!(opened(&broken), Some(Error::NotSupported));
    let (mut opus, _) = of("stereo-opus.oga");
    for channels in [0, 9] {
        opus.private[9] = channels;
        assert_eq!(opened(&opus), Some(Error::NotSupported), "{channels}");
    }
}

#[test]
fn one_without_its_start_is_none() {
    let (webm, alone) = of("chirp.oga");
    let bytes = webm.file();
    let first = bytes.windows(4).position(|part| part == named(CLUSTER));
    let first = first.unwrap();
    for len in [4, 5, 12, 17, 30, 100, first / 2, first - 1] {
        let result = decode(jumps(bytes[..len].to_vec()));
        assert!(
            matches!(result.err(), Some(Error::NotSupported | Error::Malformed)),
            "{len}"
        );
    }
    // Something else is in its place.
    let mut other = bytes.clone();
    let segment = other.windows(4).position(|part| part == named(SEGMENT));
    other[segment.unwrap() + 3] ^= 1;
    assert_eq!(decode(File::new(other)).err(), Some(Error::NotSupported));
    // With nothing in it.
    let decoded = decode(jumps(bytes[..first].to_vec())).unwrap();
    assert_eq!((decoded.end, decoded.frames()), (Ok(()), 0));
    // Cut short, it ends there; and what is after it isn't of it.
    let decoded = decode(File::new(bytes[..bytes.len() / 2].to_vec())).unwrap();
    assert_eq!((decoded.end, decoded.silent), (Ok(()), 0));
    let len = decoded.samples.len();
    let all = alone.samples.len();
    assert!((all / 8..all / 2).contains(&len));
    assert!(decoded.samples == alone.samples[..len]);
    let decoded = decode(File::new([bytes.clone(), bytes.clone()].concat())).unwrap();
    assert!(decoded.samples == alone.samples);

    // All that there is of it is whole.
    let packets = |len| {
        let mut demuxer = open_sound(Arc::new(jumps(bytes[..len].to_vec()))).unwrap();
        std::iter::from_fn(move || demuxer.next_sound().unwrap())
            .map(|packet| packet.data)
            .collect::<Vec<_>>()
    };
    let all = packets(bytes.len());
    for len in (first..bytes.len()).step_by(41) {
        let found = packets(len);
        assert!(all.starts_with(&found), "{len}");
    }
}

/// There is less than was encoded of what is broken, but the rest is there when
/// it was.
#[test]
fn broken_packets_are_looked_past() {
    let (webm, alone) = of("stereo-opus.oga");
    for change in [|data: &mut Vec<u8>| data.fill(0xff), Vec::clear] {
        let mut broken = webm.clone();
        for (data, _) in &mut broken.packets[4..6] {
            change(data);
        }
        // Nothing isn't one.
        let mut demuxer = open_sound(Arc::new(File::new(broken.file()))).unwrap();
        while let Some(packet) = demuxer.next_sound().unwrap() {
            assert!(!packet.data.is_empty());
        }
        let decoded = decode(File::new(broken.file())).unwrap();
        assert_eq!((decoded.end, decoded.silent), (Ok(()), 1_920));
        assert_eq!(decoded.frames(), alone.frames());
        let after = 16 * 960 * 2;
        let both = decoded.samples[after..].iter().zip(&alone.samples[after..]);
        assert!(
            both.into_iter()
                .all(|(found, was)| (found - was).abs() < 0.01)
        );
    }
}
