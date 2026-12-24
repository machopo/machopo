//! MP4 files that come in fragments, each with an index of its own.

use std::sync::Arc;

use media::{Jumps, Sought};

use crate::files::{File, Seeking, Sound, decode, open_sound};
use crate::mp4::{BLOCK, Mp4, RATE, assert_counts, assert_near, counting, jumps, mp4_box, numbers};

/// What a file in fragments may have or not.
#[derive(Clone, Copy, Debug, Default)]
struct Kind {
    /// All samples but the last are as long, which is said once for all.
    alike: bool,
    /// It doesn't say when each starts.
    no_times: bool,
    /// Each has where it starts in the file, rather than its samples after it.
    places: bool,
    /// Each comes after one of another track, and has one of that in it.
    others: bool,
    /// How many fragments there are in the index of them that is first; and
    /// how many each of those in turn that it then is an index of, if it is.
    index: usize,
    of_indexes: usize,
    /// How many frames before their sound it says they start.
    index_is_off: u32,
    /// How long all of it is, is said.
    says_len: bool,
    /// After how many fragments its sound is described otherwise, if it is.
    changes_after: usize,
}

/// How many samples a fragment has.
const SAMPLES: usize = 10;

/// `mp4` in fragments, but for its first `before` samples, which are in an index
/// for all of them.
fn file(mp4: &Mp4, before: usize, kind: Kind) -> Vec<u8> {
    let defaults = if kind.alike { BLOCK as u32 } else { 7 };
    let trex = mp4_box(b"trex", &[&numbers(&[0, 1, 1, defaults, 0, 0])]);
    let of_another = mp4_box(b"trex", &[&numbers(&[0, 2, 3, 44, 55, 0])]);
    let len = mp4.samples.iter().map(|(_, ticks)| ticks).sum::<u32>();
    let len = (u64::from(len) * u64::from(mp4.movie_clock)).div_ceil(u64::from(RATE)) as u32;
    let mehd = if mp4.wide {
        numbers(&[1 << 24, 0, len])
    } else {
        numbers(&[0, len])
    };
    let mehd = mp4_box(b"mehd", &[&mehd]);
    let said = if kind.says_len { mehd } else { Vec::new() };
    let mut start = mp4.clone();
    let rest = start.samples.split_off(before);
    start.more = mp4_box(b"mvex", &[&said, &of_another, &trex]);
    let mut file = start.file(crate::mp4::Index::First, 0);
    if before == 0 {
        // Nor does it need what would have them.
        let len = file.len() - 8;
        file.truncate(len);
    }

    let mut time = before * BLOCK;
    let mut parts = Vec::new();
    for (number, samples) in (1..).zip(rest.chunks(SAMPLES)) {
        let data: Vec<_> = samples.iter().flat_map(|(data, _)| data.clone()).collect();
        let index = |place: u32, offset: u32| {
            let mut flags = if kind.places { 1 } else { 0x2_0000 };
            let mut said = if kind.places {
                numbers(&[0, place])
            } else {
                Vec::new()
            };
            if kind.changes_after > 0 {
                flags |= 2;
                let changed = number as usize > kind.changes_after;
                said.extend(numbers(&[1 + u32::from(changed)]));
            }
            let tfhd = mp4_box(b"tfhd", &[&numbers(&[flags, 1]), &said]);
            let tfdt = mp4_box(b"tfdt", &[&numbers(&[1 << 24, 0, time as u32])]);
            let tfdt = if kind.no_times { Vec::new() } else { tfdt };
            // In two parts, of which the second goes on where the first ends.
            let (first, second) = samples.split_at(samples.len() / 3);
            let run = |samples: &[(Vec<u8>, u32)], offset: Option<u32>| {
                let short = samples.iter().any(|(_, ticks)| *ticks != BLOCK as u32);
                let times = !kind.alike || short;
                let flags = 0x200 | u32::from(offset.is_some()) | u32::from(times) << 8;
                let mut body = numbers(&[flags, samples.len() as u32]);
                body.extend(offset.map(u32::to_be_bytes).into_iter().flatten());
                for (data, ticks) in samples {
                    if times {
                        body.extend(ticks.to_be_bytes());
                    }
                    body.extend((data.len() as u32).to_be_bytes());
                }
                mp4_box(b"trun", &[&body])
            };
            let traf = [tfhd, tfdt, run(first, Some(offset)), run(second, None)].concat();
            // Of samples that would be some.
            let other = mp4_box(b"tfhd", &[&numbers(&[0x2_0018, 2, 1_000, 50])]);
            let other = mp4_box(b"traf", &[&other, &mp4_box(b"trun", &[&numbers(&[0, 5])])]);
            let mfhd = mp4_box(b"mfhd", &[&numbers(&[0, number])]);
            let traf = mp4_box(b"traf", &[&traf]);
            if kind.others {
                mp4_box(b"moof", &[&mfhd, &other, &traf])
            } else {
                mp4_box(b"moof", &[&mfhd, &traf])
            }
        };
        let mut part = Vec::new();
        if kind.others {
            let tfhd = mp4_box(b"tfhd", &[&numbers(&[0, 2])]);
            let moof = mp4_box(b"moof", &[&mp4_box(b"traf", &[&tfhd])]);
            part = [moof, mp4_box(b"mdat", &[&[0xbb; 150_000]])].concat();
        }
        let len = index(0, 0).len() as u32 + 8;
        let place = file.len()
            + parts
                .iter()
                .map(|(part, _): &(Vec<u8>, _)| part.len())
                .sum::<usize>();
        let place = (place + part.len()) as u32;
        // Where it says where it is in the file, no index may come before it.
        assert!(!kind.places || kind.index == 0);
        part.extend(if kind.places {
            index(place + len, 0)
        } else {
            index(0, len)
        });
        part.extend(mp4_box(b"mdat", &[&data]));
        let ticks: u32 = samples.iter().map(|(_, ticks)| ticks).sum();
        time += ticks as usize;
        parts.push((part, ticks));
    }

    let index = |parts: &[(Vec<u8>, u32)], time: u32, of_indexes: bool| {
        let mut body = numbers(&[0, 1, RATE, time, 0, parts.len() as u32]);
        let last = parts.len() - 1;
        let off = if of_indexes { kind.index_is_off } else { 0 };
        for (at, (part, ticks)) in parts.iter().enumerate() {
            let ticks = match at {
                0 => ticks - off,
                _ if at == last => ticks + off,
                _ => *ticks,
            };
            let of_index = u32::from(of_indexes) << 31;
            body.extend(numbers(&[of_index | part.len() as u32, ticks, 0x9000_0000]));
        }
        mp4_box(b"sidx", &[&body])
    };
    if kind.of_indexes > 0 {
        let mut time = (before * BLOCK) as u32;
        parts = parts
            .chunks(kind.of_indexes)
            .map(|parts| {
                let ticks: u32 = parts.iter().map(|(_, ticks)| ticks).sum();
                let mut whole = index(parts, time, false);
                whole.extend(parts.iter().flat_map(|(part, _)| part));
                time += ticks;
                (whole, ticks)
            })
            .collect();
    }
    if kind.index > 0 {
        let parts = &parts[..kind.index.min(parts.len())];
        file.extend(index(parts, (before * BLOCK) as u32, kind.of_indexes > 0));
    }
    file.extend(parts.into_iter().flat_map(|(part, _)| part));
    file
}

/// One like [`counting`]'s, of `count` frames, with an index of the fragments.
pub(crate) fn indexed(count: usize) -> Vec<u8> {
    let kind = Kind {
        index: 1_000,
        ..Kind::default()
    };
    file(&counting(count), 0, kind)
}

const COUNT: usize = 160_500;

fn kinds() -> Vec<Kind> {
    let kind = Kind::default();
    vec![
        kind,
        Kind {
            alike: true,
            ..kind
        },
        Kind {
            no_times: true,
            ..kind
        },
        Kind {
            places: true,
            ..kind
        },
        Kind {
            others: true,
            ..kind
        },
        Kind { index: 100, ..kind },
        Kind {
            index: 100,
            no_times: true,
            ..kind
        },
        Kind {
            index: 100,
            others: true,
            ..kind
        },
        Kind {
            index: 100,
            of_indexes: 3,
            ..kind
        },
        // For the first of them only.
        Kind { index: 5, ..kind },
        Kind {
            says_len: true,
            ..kind
        },
    ]
}

#[test]
fn it_is_what_was_put_into_it() {
    let mp4 = counting(COUNT);
    for kind in kinds() {
        for before in [0, 14] {
            let what = format!("{kind:?}, {before}");
            let bytes = file(&mp4, before, kind);
            let file = if kind.others && before > 0 {
                // For how long it is, it looks further on first.
                jumps(bytes)
            } else {
                // Read once, from its start to its end.
                File::new(bytes)
            };
            let decoded = decode(file).unwrap();
            assert_counts(&what, &decoded, 0..COUNT);
        }
    }
}

#[test]
fn any_moment_is_found() {
    let mp4 = counting(COUNT);
    for kind in kinds() {
        for before in [0, 14] {
            let bytes = file(&mp4, before, kind);
            let all = decode(jumps(bytes.clone())).unwrap();
            for can_jump in [Jumps::Yes, Jumps::No] {
                let what = format!("{kind:?}, {before}, {can_jump:?}");
                let mut file = jumps(bytes.clone());
                file.jumps = can_jump;
                let mut seeking = Seeking::new(file);
                for to in [150_000, 0, 1, 160_499, 9_999, 10_000, 60_000, 100_000] {
                    seeking.assert_found(&what, to, &all);
                }
                for after in [COUNT as u64, 1 << 40, u64::MAX] {
                    assert_eq!(seeking.demuxer.seek(after), Ok(Sought::Exactly));
                    while let Some(packet) = seeking.demuxer.next_sound().unwrap() {
                        assert!(packet.start < COUNT as u64, "{what}");
                    }
                }
                seeking.assert_found(&what, 77_777, &all);
                for to in [150_000, 59_999, 88_000] {
                    assert_near(&mut *seeking.demuxer, to);
                }
            }
        }
    }
}

/// Only an index of all fragments, or the file itself, says it for sure.
#[test]
fn how_long_it_is_may_be_a_guess() {
    let mp4 = counting(COUNT);
    let len = |before, kind, says_len| {
        let bytes = file(&mp4, before, kind);
        let mut file = jumps(bytes);
        file.says_len = says_len;
        open_sound(Arc::new(file)).unwrap().sound().frames
    };
    for kind in kinds() {
        for before in [0, 14] {
            let frames = len(before, kind, true).unwrap();
            let off = frames.abs_diff(COUNT as u64);
            let most = match kind {
                // What is before the fragments is of this track alone.
                Kind { others: true, .. } if before > 0 => u64::MAX,
                Kind { index: 100, .. } => 0,
                // By the movie's clock.
                Kind { says_len: true, .. } => 44,
                // The last one is half of one.
                _ => 9_000,
            };
            assert!(off <= most, "{kind:?}, {before}: {frames}");
            let frames = len(before, kind, false);
            assert_eq!(frames.is_some(), kind.says_len, "{kind:?}, {before}");
        }
    }
}

#[test]
fn how_long_it_is_may_be_said() {
    let mut mp4 = counting(COUNT);
    // Of what is played.
    mp4.edits = vec![(0, 500)];
    let kind = Kind {
        says_len: true,
        ..Kind::default()
    };
    let len = |bytes| {
        let demuxer = open_sound(Arc::new(File::new(bytes))).unwrap();
        demuxer.sound().frames.unwrap()
    };
    let said = (COUNT as f64 / f64::from(RATE) * 1_000.0).ceil();
    let frames = (said * f64::from(RATE) / 1_000.0).ceil() as u64;
    let mut bytes = file(&mp4, 0, kind);
    assert_eq!(len(bytes.clone()), frames);
    mp4.wide = true;
    assert_eq!(len(file(&mp4, 0, kind)), frames);
    // An index of what isn't sound may come last.
    let index = Kind {
        index: 1_000,
        ..Kind::default()
    };
    let more = mp4_box(b"mfra", &[&[0; 9_000]]);
    let with_more = [file(&mp4, 0, index), more].concat();
    assert_eq!(len(with_more), COUNT as u64 - 500);
    // Nothing is what is written until it is known.
    let at = bytes.windows(4).position(|part| part == b"mehd").unwrap();
    bytes[at + 8..at + 12].fill(0);
    assert!(len(bytes).abs_diff(COUNT as u64 - 500) < 9_000);
    // One that has none, though it could, is as long as what is before them.
    let bytes = file(&counting(BLOCK * 14), 14, Kind::default());
    let decoded = decode(File::new(bytes)).unwrap();
    assert_eq!(decoded.track.frames, Some(14_000));
    assert_counts("no fragments", &decoded, 0..14_000);
}

/// What is needed for the next packet: the fragment it is in, or what is after
/// the one before it.
#[test]
fn it_says_where_the_next_packet_is() {
    for kind in kinds() {
        let bytes = file(&counting(COUNT), 14, kind);
        let mut demuxer = open_sound(Arc::new(jumps(bytes.clone()))).unwrap();
        for at in 0..COUNT.div_ceil(BLOCK) {
            let (frame, byte) = demuxer.place().unwrap();
            let packet = demuxer.next_sound().unwrap().unwrap();
            assert_eq!((frame, packet.start), ((at * BLOCK) as u64, frame));
            let from = &bytes[byte as usize..];
            let len = packet.data.len();
            let there = from.windows(len).position(|part| *part == *packet.data);
            let between = &from[..there.unwrap()];
            let indexes = between.windows(4).filter(|part| part == b"moof").count();
            let needed = match (at < 14, kind.others) {
                (true, _) => 0..1,
                (false, false) => 1..2,
                (false, true) => 1..3,
            };
            assert!(needed.contains(&indexes), "{kind:?}, {at}: {indexes}");
        }
    }
}

/// A few bytes can say that there are more than fit into memory.
#[test]
fn samples_of_nothing_are_not_of_any_number() {
    let mut bytes = file(
        &counting(COUNT),
        0,
        Kind {
            alike: true,
            ..Kind::default()
        },
    );
    // Without the sound of any, nor the time.
    let start = bytes.windows(4).position(|part| part == b"moof").unwrap() - 4;
    bytes.truncate(start);
    let tfhd = mp4_box(b"tfhd", &[&numbers(&[0x2_0010, 1, 0])]);
    let trun = mp4_box(b"trun", &[&numbers(&[0, 3 << 20])]);
    bytes.extend(mp4_box(b"moof", &[&mp4_box(b"traf", &[&tfhd, &trun])]));
    // A sound is needed to open it only where that doesn't say what it is.
    let demuxer = open_sound(Arc::new(jumps(bytes))).unwrap();
    assert_eq!(demuxer.sound().frames, Some((BLOCK as u64) << 20));
}

#[test]
fn how_the_sound_is_described_may_change() {
    let kind = Kind {
        changes_after: 5,
        ..Kind::default()
    };
    for kind in [
        kind,
        Kind {
            places: true,
            ..kind
        },
    ] {
        let decoded = decode(File::new(file(&counting(COUNT), 0, kind))).unwrap();
        let known = 5 * SAMPLES * BLOCK;
        assert_counts("until it changes", &decoded, 0..known);
    }
}

/// A file has one index for all it has, the picture's.
#[test]
fn an_index_may_be_off_a_little() {
    let kind = Kind {
        index: 1_000,
        of_indexes: 10,
        index_is_off: 60_000,
        ..Kind::default()
    };
    let bytes = file(&counting(COUNT * 4), 0, kind);
    let all = decode(File::new(bytes.clone())).unwrap();
    for to in [290_000, 299_999, 300_000, 350_000, 500, 590_000] {
        let mut seeking = Seeking::new(jumps(bytes.clone()));
        seeking.assert_found("off", to, &all);
    }
}

/// The rest of the file isn't read for it.
#[test]
fn an_index_leads_to_a_moment() {
    let mut mp4 = counting(COUNT * 8);
    mp4.edits = vec![(0, 500)];
    for (kind, most) in [
        (
            Kind {
                index: 1_000,
                ..Kind::default()
            },
            200_000,
        ),
        (
            Kind {
                index: 1_000,
                of_indexes: 10,
                ..Kind::default()
            },
            300_000,
        ),
        (
            Kind {
                others: true,
                ..Kind::default()
            },
            7_000_000,
        ),
    ] {
        let bytes = file(&mp4, 0, kind);
        let all = decode(File::new(bytes.clone())).unwrap();
        assert_eq!(all.frames(), COUNT * 8 - 500);
        let len = bytes.len() as u64;
        assert!(len > 2_500_000);
        let source = Arc::new(jumps(bytes));
        let mut seeking = Seeking::of(Arc::clone(&source));
        let before = *source.read.lock().unwrap();
        // How long it is, it guesses by two seconds if nothing says it.
        let opened_by = if kind.others { 400_000 } else { 100_000 };
        assert!(before < opened_by, "{kind:?}: {before}");
        seeking.assert_found("far on", COUNT as u64 * 7, &all);
        let read = *source.read.lock().unwrap() - before;
        assert!(read < most.min(len / 2), "{kind:?}: {read} of {len}");
        // It knows the way now.
        let before = *source.read.lock().unwrap();
        seeking.assert_found("back a little", COUNT as u64 * 6, &all);
        let read = *source.read.lock().unwrap() - before;
        assert!(read < 400_000, "{kind:?}: {read}");
    }
}
