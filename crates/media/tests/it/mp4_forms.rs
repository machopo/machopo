//! MP4 files that say the same as others in another way, or say what can't be.

use std::sync::Arc;

use media::{AudioConfig, Error};

use crate::files::{File, Seeking, Sound, data, decode, is_same_aac, open_sound};
use crate::flac;
use crate::mp4::{
    BLOCK, Index, Mp4, RATE, assert_counts, assert_near, counting, entry, esds, jumps, mp4_box,
    numbers,
};

const COUNT: usize = 60_500;

/// What a file says its sound is, and each packet: from which frame on, how
/// much of it isn't played, and what is in it.
fn packets(file: File) -> (AudioConfig, Vec<(u64, u32, Vec<u8>)>) {
    let mut demuxer = open_sound(Arc::new(file)).unwrap();
    let mut packets = Vec::new();
    while let Some(packet) = demuxer.next_sound().unwrap() {
        let left_out = packet.skip_start + packet.skip_end;
        packets.push((packet.start, left_out, packet.data.to_vec()));
    }
    (demuxer.sound().config.clone(), packets)
}

/// Where the box `name` is in `bytes`: the first one.
pub(crate) fn place(bytes: &[u8], name: &[u8; 4]) -> std::ops::Range<usize> {
    let at = bytes.windows(4).position(|part| part == name).unwrap() - 4;
    let len = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    at..at + len as usize
}

/// `stbl` with `other` for the box `name`.
pub(crate) fn replaced(mut stbl: Vec<u8>, name: &[u8; 4], other: &[u8]) -> Vec<u8> {
    let place = place(&stbl, name);
    stbl.splice(place, other.iter().copied());
    stbl
}

#[test]
fn a_box_may_say_its_length_in_other_ways() {
    let bytes = counting(COUNT).file(Index::Last, 0);
    let index = place(&bytes, b"moov");
    let (before, body) = (&bytes[..index.start], &bytes[index.start + 8..]);
    let long = |len: u64| [&numbers(&[1]), &b"moov"[..], &len.to_be_bytes()].concat();
    let decode = |header: &[u8], rest: &[u8]| {
        let file = [before, header, body, rest].concat();
        decode(jumps(file))
    };
    let after = mp4_box(b"free", &[&[0; 100]]);
    let len = body.len() as u64 + 16;
    let decoded = decode(&long(len), &after).unwrap();
    assert_counts("64 bits", &decoded, 0..COUNT);
    // To the end of the file.
    let decoded = decode(&[&[0; 4], &b"moov"[..]].concat(), &[]).unwrap();
    assert_counts("no length", &decoded, 0..COUNT);
    // Not even as long as that says it.
    for len in [0, 15] {
        let result = decode(&long(len), &after);
        assert_eq!(result.err(), Some(Error::NotSupported), "{len}");
    }
}

/// It would have to be kept.
#[test]
fn an_index_may_not_be_of_any_length() {
    let mut mp4 = counting(BLOCK);
    for (len, ends) in [(60, Ok(())), (64, Err(Error::Malformed))] {
        mp4.more = mp4_box(b"free", &[&vec![0; len << 20]]);
        let result = decode(jumps(mp4.file(Index::Last, 0)));
        assert_eq!(result.map(|_| ()), ends, "{len} MiB");
    }
}

#[test]
fn times_may_be_of_64_bits() {
    let mut mp4 = counting(COUNT);
    mp4.wide = true;
    mp4.edits = vec![(200, -1), (500, 1_000), (100, 0)];
    let wide = decode(File::new(mp4.file(Index::First, 0))).unwrap();
    mp4.wide = false;
    let narrow = decode(File::new(mp4.file(Index::First, 0))).unwrap();
    assert_eq!(wide.track.frames, Some(35_280));
    assert_eq!((wide.track, wide.silent), (narrow.track, narrow.silent));
    assert!(wide.samples == narrow.samples);
}

#[test]
fn what_is_after_a_table_isnt_of_it() {
    let bytes = counting(COUNT).with_index(Index::First, 0, |mut stbl| {
        for name in [b"stts", b"stsc", b"stsz", b"stco"] {
            let place = place(&stbl, name);
            let whole = &stbl[place.start + 8..place.end];
            // As if there were two lines more.
            let longer = mp4_box(name, &[whole, &numbers(&[1; 6])]);
            stbl.splice(place, longer);
        }
        stbl
    });
    let decoded = decode(File::new(bytes)).unwrap();
    assert_eq!(decoded.track.frames, Some(COUNT as u64));
    assert_counts("longer", &decoded, 0..COUNT);
}

#[test]
fn samples_of_a_few_bytes() {
    let mut mp4 = counting(BLOCK * 41);
    for (at, (sample, _)) in mp4.samples.iter_mut().enumerate() {
        // Each has a length of its own, and now and then there is nothing.
        *sample = vec![at as u8; at * 7 % 16];
    }
    let sizes: Vec<_> = mp4.samples.iter().map(|(data, _)| data.len()).collect();
    let expected: Vec<_> = (0..)
        .zip(&mp4.samples)
        .filter(|(_, (data, _))| !data.is_empty())
        .map(|(at, (data, _))| (at * BLOCK as u64, 0, data.clone()))
        .collect();
    assert_eq!(expected.len(), 38);
    assert_eq!(packets(File::new(mp4.file(Index::First, 0))).1, expected);
    let nibbles: Vec<_> = sizes
        .chunks(2)
        .map(|two| (two[0] << 4 | two.get(1).unwrap_or(&0)) as u8)
        .collect();
    let bytes: Vec<_> = sizes.iter().map(|size| *size as u8).collect();
    for (bits, sizes) in [(4, nibbles), (8, bytes)] {
        // What is above the bits is for nothing.
        let head = numbers(&[0, 0xab00 | bits, 41]);
        let other = mp4_box(b"stz2", &[&head, &sizes]);
        let file = mp4.with_index(Index::First, 0, |stbl| replaced(stbl, b"stsz", &other));
        assert_eq!(packets(File::new(file.clone())).1, expected, "{bits}");
        let mut demuxer = open_sound(Arc::new(jumps(file))).unwrap();
        for to in [40_000, 30_500, 17_000] {
            demuxer.seek(to + u64::from(RATE)).unwrap();
            // Not one of those without anything.
            let packet = demuxer.next_sound().unwrap().unwrap();
            let at = (to / BLOCK as u64) as u8;
            assert_eq!((packet.start, packet.data[0]), (to / 1_000 * 1_000, at));
        }
    }
}

/// It ends where one of them does.
#[test]
fn tables_may_not_agree() {
    let mut mp4 = counting(COUNT);
    for (at, (sample, _)) in mp4.samples.iter_mut().enumerate() {
        *sample = flac::frame(at as u32, &[at as i16; BLOCK]);
        sample.resize(2_020, 0);
    }
    let sizes = mp4_box(b"stsz", &[&numbers(&[0, 2_020, 30])]);
    let file = mp4.with_index(Index::First, 0, |stbl| replaced(stbl, b"stsz", &sizes));
    assert_eq!(packets(File::new(file)).1.len(), 30);
    let bytes = mp4.file(Index::First, 0);
    let (_, found) = packets(File::new(bytes[..bytes.len() / 2].to_vec()));
    assert!((25..35).contains(&found.len()));
    // The last one isn't a part of one.
    assert!(found.iter().all(|(_, _, data)| data.len() == 2_020));
}

/// A track may have several, and its chunks say which they are of.
#[test]
fn how_the_sound_is_described_may_change() {
    let mut mp4 = counting(COUNT);
    let whole = mp4.entry.clone();
    let of = |stbl: Vec<u8>, lines: &[u32]| {
        let head = numbers(&[0, lines.len() as u32 / 3]);
        replaced(stbl, b"stsc", &mp4_box(b"stsc", &[&head, &numbers(lines)]))
    };
    mp4.entry = [entry(b"enca", &[]), whole.clone()].concat();
    let file = mp4.with_index(Index::First, 0, |stbl| of(stbl, &[1, 4, 2]));
    let decoded = decode(File::new(file)).unwrap();
    assert_counts("the second", &decoded, 0..COUNT);
    for none in [0, 3] {
        let file = mp4.with_index(Index::First, 0, |stbl| of(stbl, &[1, 4, none]));
        let result = decode(File::new(file));
        assert_eq!(result.err(), Some(Error::NotSupported), "{none}");
    }
    // What can't be told by the same decoder isn't played.
    mp4.entry = [whole.clone(), whole].concat();
    let file = mp4.with_index(Index::First, 0, |stbl| of(stbl, &[1, 4, 1, 6, 4, 2]));
    let decoded = decode(File::new(file)).unwrap();
    assert_counts("until it changes", &decoded, 0..BLOCK * 20);
}

#[test]
fn an_edit_is_as_long_as_the_clock_can_say() {
    for (edits, frames) in [
        // Part of a tick more is one.
        (vec![(333, 0)], 14_686),
        (vec![(333, 0), (333, 0)], 29_372),
        (vec![(333, -1), (100, 0)], 14_686 + 4_410),
    ] {
        let mut mp4 = counting(COUNT);
        mp4.edits = edits.clone();
        let decoded = decode(File::new(mp4.file(Index::First, 0))).unwrap();
        assert_eq!(decoded.track.frames, Some(frames), "{edits:?}");
        assert_eq!(decoded.frames() as u64, frames, "{edits:?}");
    }
    // Nothing of what is after it is told to be played.
    let mut mp4 = counting(COUNT);
    (mp4.movie_clock, mp4.edits) = (RATE, vec![(20_000, 5_000)]);
    let (_, found) = packets(File::new(mp4.file(Index::First, 0)));
    let last = found.last().unwrap();
    assert_eq!((last.0, last.1), (19_000, 0));
}

#[test]
fn a_seek_is_not_far_from_there() {
    let mut mp4 = counting(COUNT * 5);
    mp4.chunks = vec![7, 7, 2];
    let mut demuxer = open_sound(Arc::new(jumps(mp4.file(Index::First, 0)))).unwrap();
    for to in [250_000, 60_000, 299_999, 100_000, 99_999] {
        assert_near(&mut *demuxer, to);
    }
}

/// So that it can be gone back to, once what is before it is gone.
#[test]
fn it_says_where_the_next_packet_is() {
    let mut mp4 = counting(COUNT);
    mp4.edits = vec![(1_000, 0), (300, 0)];
    let bytes = mp4.file(Index::First, 9);
    let mut demuxer = open_sound(Arc::new(jumps(bytes.clone()))).unwrap();
    let mut places = Vec::new();
    while let Some((frame, byte)) = demuxer.place() {
        let Some(packet) = demuxer.next_sound().unwrap() else {
            break;
        };
        places.push(frame);
        // But for the first of an edit, where it wasn't in that yet.
        if packet.start != 44_100 {
            assert_eq!(frame, packet.start);
            assert!(bytes[byte as usize..].starts_with(&packet.data), "{frame}");
        }
    }
    assert_eq!(places.len(), 45 + 14);
}

/// AAC's, by `esds`, are what `stereo.m4a` has.
#[test]
fn mpeg_says_it_in_several_ways() {
    let alone = decode(File::new(data("stereo.m4a"))).unwrap();
    let (config, samples) = packets(File::new(data("stereo.m4a")));
    let mp4 = |esds: Vec<u8>| Mp4 {
        entry: entry(b"mp4a", &esds),
        samples: samples
            .iter()
            .map(|(_, _, data)| (data.clone(), 1_024))
            .collect(),
        clock: 48_000,
        movie_clock: 48_000,
        edits: vec![(alone.frames() as u32, 1_024)],
        ..counting(0)
    };
    let specific = &config.extra_data;
    // It may have what nobody needs after it.
    let mut longer = specific.to_vec();
    longer.resize(128, 0);
    for (what, esds) in [
        ("MPEG-4", esds(0x40, specific, &[0], 4)),
        ("MPEG-2, main", esds(0x66, specific, &[0], 4)),
        ("MPEG-2", esds(0x67, specific, &[0], 4)),
        ("MPEG-2, SSR", esds(0x68, specific, &[0], 4)),
        ("short lengths", esds(0x40, specific, &[0], 1)),
        ("long ones", esds(0x40, &longer, &[0], 2)),
        ("of another stream", esds(0x40, specific, &[0x80, 0, 9], 4)),
        ("elsewhere", esds(0x40, specific, b"\x40\x03abc", 4)),
        ("by a clock", esds(0x40, specific, &[0x20, 0, 9], 4)),
        (
            "all of it",
            esds(0x40, specific, b"\xe5\x00\x09\x02ab\x00\x08", 4),
        ),
    ] {
        let decoded = decode(File::new(mp4(esds).file(Index::First, 0))).unwrap();
        assert_eq!(decoded.track.frames, alone.track.frames, "{what}");
        assert!(is_same_aac(&decoded.samples, &alone.samples), "{what}");
    }
    let vorbis = mp4(esds(0xdd, specific, &[0], 4)).file(Index::First, 0);
    let result = decode(File::new(vorbis));
    assert_eq!(result.err(), Some(Error::NotSupported));
}

/// `dOps`, of `version`, for `channels`.
fn d_ops(version: u8, channels: u8) -> Vec<u8> {
    let mut body = vec![version, channels, 1, 56, 0, 0, 0xbb, 0x80, 0, 0];
    if channels > 2 {
        // All of them in streams of their own.
        body.extend([255, channels, 0]);
        body.extend(0..channels);
    } else {
        body.push(0);
    }
    entry(b"Opus", &mp4_box(b"dOps", &[&body]))
}

/// The last sample's time is what is played of it.
#[test]
fn opus_may_end_before_its_last_packet() {
    let alone = decode(File::new(data("stereo-opus.oga"))).unwrap();
    let (_, samples) = packets(File::new(data("stereo-opus.oga")));
    let mut mp4 = Mp4 {
        entry: d_ops(0, 2),
        samples: samples
            .iter()
            .map(|(_, _, data)| (data.clone(), 960))
            .collect(),
        clock: 48_000,
        ..counting(0)
    };
    let before = 960 * (mp4.samples.len() as u32 - 1);
    mp4.samples.last_mut().unwrap().1 = 312 + alone.frames() as u32 - before;
    let decoded = decode(File::new(mp4.file(Index::First, 0))).unwrap();
    assert_eq!(decoded.track.frames, Some(alone.frames() as u64));
    assert!(decoded.samples == alone.samples);
}

#[test]
fn what_no_decoder_takes_is_none() {
    let mp4 = counting(COUNT);
    let flac = |change: &dyn Fn(&mut [u8])| {
        let mut entry = mp4.entry.clone();
        // Its rate comes after the sizes of its blocks and its frames.
        let info = place(&entry, b"dfLa").start + 16;
        change(&mut entry[info + 10..]);
        entry
    };
    for (what, entry, plays) in [
        ("it is one", flac(&|_| ()), true),
        ("no rate", flac(&|rate| rate[..3].fill(0)), false),
        ("Opus", d_ops(0, 8), true),
        ("no channel", d_ops(0, 0), false),
        ("nine", d_ops(0, 9), false),
        ("another version", d_ops(1, 2), false),
    ] {
        let mut mp4 = mp4.clone();
        mp4.entry = entry;
        let opened = open_sound(Arc::new(File::new(mp4.file(Index::First, 0))));
        let opened = opened.map(|_| ()).err();
        assert_eq!(opened, (!plays).then_some(Error::NotSupported), "{what}");
    }
    // Its first block has to be what says all this.
    let mut other = mp4.clone();
    let at = place(&other.entry, b"dfLa").start + 12;
    other.entry[at] = 4;
    let result = open_sound(Arc::new(File::new(other.file(Index::First, 0))));
    assert_eq!(result.map(|_| ()).err(), Some(Error::NotSupported));
}

/// Ogg has it the other way round.
#[test]
fn what_opus_says_of_itself_is_as_in_ogg() {
    let body = [0, 2, 1, 2, 3, 4, 5, 6, 7, 8, 0];
    let mut mp4 = counting(BLOCK);
    mp4.entry = entry(b"Opus", &mp4_box(b"dOps", &[&body]));
    let (config, _) = packets(File::new(mp4.file(Index::First, 0)));
    let head = b"OpusHead\x01\x02\x02\x01\x06\x05\x04\x03\x08\x07\x00";
    assert_eq!(*config.extra_data, *head);
    assert_eq!((config.sample_rate, config.channels), (48_000, 2));
}

/// One that is broken, for two channels.
#[test]
fn flac_says_how_many_channels() {
    for channels in [1, 2, 6, 8] {
        let mut mp4 = counting(BLOCK);
        let info = place(&mp4.entry, b"dfLa").start + 16;
        mp4.entry[info + 12] |= (channels - 1) << 1;
        let (config, _) = packets(File::new(mp4.file(Index::First, 0)));
        assert_eq!((config.channels, config.sample_rate), (channels, RATE));
    }
}

/// The first packets of a sound may be broken.
#[test]
fn what_the_sound_is_a_later_packet_may_say() {
    let bytes = data("chirp.m4a");
    let all = decode(File::new(bytes.clone())).unwrap();
    let (_, samples) = packets(File::new(bytes.clone()));
    let mut broken = bytes;
    for (_, _, sample) in &samples[..3] {
        let len = sample.len();
        let at = broken.windows(len).position(|part| part == sample).unwrap();
        broken[at..at + len].fill(0xff);
    }
    let mut seeking = Seeking::new(jumps(broken));
    assert_eq!(seeking.demuxer.sound(), &all.track);
    seeking.apart = 0.001;
    seeking.assert_found("after them", 60_000, &all);
}
