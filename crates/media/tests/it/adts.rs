//! AAC with nothing around its frames (`.aac`).

use std::sync::Arc;

use media::{AudioCodec, Error, Jumps, Sought};

use crate::aac::{most_off, packets};
use crate::files::{File, Seeking, Sound, data, decode, is_same_aac, open_sound};

/// A frame of `packet`, for a decoder that is told `specific`; with a checksum,
/// of which nobody asks whether it is right.
fn frame(specific: &[u8], packet: &[u8], checked: bool) -> Vec<u8> {
    let header = if checked { 9 } else { 7 };
    let len = header + packet.len();
    let object = specific[0] >> 3;
    let rate = (specific[0] & 7) << 1 | specific[1] >> 7;
    let channels = specific[1] >> 3 & 0xf;
    let mut frame = vec![
        0xff,
        0xf0 | u8::from(!checked),
        (object - 1) << 6 | rate << 2 | channels >> 2,
        channels << 6 | (len >> 11) as u8,
        (len >> 3) as u8,
        (len << 5) as u8 | 0x1f,
        0xfc,
    ];
    frame.resize(header, 0x55);
    frame.extend(packet);
    frame
}

pub(crate) fn chirp() -> Vec<Vec<u8>> {
    checked_chirp(false)
}

/// The frames of `chirp.m4a`, whose first 1,024 are what its encoder needed.
fn checked_chirp(checked: bool) -> Vec<Vec<u8>> {
    let mut demuxer = open_sound(Arc::new(File::new(data("chirp.m4a")))).unwrap();
    let specific = demuxer.sound().config.extra_data.clone();
    std::iter::from_fn(|| demuxer.next_sound().unwrap())
        .map(|packet| frame(&specific, &packet.data, checked))
        .collect()
}

#[test]
fn it_sounds_as_it_does_in_an_mp4() {
    let there = decode(File::new(data("chirp.m4a"))).unwrap();
    let packets = |bytes| {
        let mut demuxer = open_sound(Arc::new(File::new(bytes))).unwrap();
        let packets = std::iter::from_fn(move || demuxer.next_sound().unwrap());
        packets.map(|packet| packet.data).collect::<Vec<_>>()
    };
    for checked in [false, true] {
        let mut bytes = checked_chirp(checked).concat();
        // What is around a file of MP3 may be around this one.
        for tag in [
            Vec::new(),
            b"ID3\x04\0\0\0\0\0\x05\xff\xf1\x4c\x80\0".to_vec(),
        ] {
            bytes.splice(..0, tag);
            let decoded = decode(File::new(bytes.clone())).unwrap();
            assert_eq!((decoded.end, decoded.silent), (Ok(()), 0));
            let (config, expected) = (&decoded.track.config, &there.track.config);
            assert_eq!(config.codec, AudioCodec::Aac);
            assert_eq!(config.sample_rate, expected.sample_rate);
            assert_eq!(config.channels, expected.channels);
            // Another decoder may not know what is around them here.
            assert!(expected.extra_data.starts_with(&config.extra_data));
            assert!(!config.extra_data.is_empty());
            assert!(packets(bytes.clone()) == packets(data("chirp.m4a")));
            // It says nothing of what isn't to be played.
            let played = &decoded.samples[1_024..][..there.samples.len()];
            assert!(is_same_aac(played, &there.samples));
            assert!(decoded.frames().is_multiple_of(1_024));
        }
    }
}

/// The later kinds of AAC, of which a frame has twice as much as it says.
#[test]
fn it_is_all_of_what_is_in_it() {
    for name in ["aac", "he_aac", "he_aac_v2"] {
        let (specific, packets, samples) = packets(name);
        let frames = packets.iter().map(|packet| frame(&specific, packet, false));
        let decoded = decode(File::new(frames.collect::<Vec<_>>().concat())).unwrap();
        let config = &decoded.track.config;
        assert_eq!((config.sample_rate, config.channels), (48_000, 2), "{name}");
        assert_eq!(config.codec, AudioCodec::Aac);
        assert_eq!((decoded.end, decoded.silent), (Ok(()), 0), "{name}");
        assert_eq!(decoded.samples.len(), samples.len(), "{name}");
        // All of it shows how long it is.
        assert_eq!(
            decoded.track.frames,
            Some(decoded.frames() as u64),
            "{name}"
        );
        let mut both = decoded.samples.iter().zip(&samples);
        let off = most_off(name);
        assert!(both.all(|(found, was)| (found - was).abs() < off), "{name}");

        let mut seeking = Seeking::new(File::new(
            packets
                .iter()
                .flat_map(|packet| frame(&specific, packet, false))
                .collect(),
        ));
        seeking.apart = off;
        for to in [5_000, 0, 3_000] {
            seeking.assert_found(name, to, &decoded);
        }
    }
}

/// As it is with MP3, whose tests these are too.
#[test]
fn how_long_it_is_is_guessed() {
    let frames = chirp();
    let bytes = frames.concat();
    let decoded = decode(File::new(bytes.clone())).unwrap();
    let said = decoded.track.frames.unwrap();
    let is = decoded.frames() as u64;
    assert!(said.abs_diff(is) < is / 5, "{said}, {is}");
    // Nobody knows how much there is.
    let mut file = File::new(bytes);
    file.says_len = false;
    let decoded = decode(file).unwrap();
    assert_eq!(decoded.track.frames, None);
    assert_eq!(decoded.frames() as u64, is);
}

#[test]
fn frames_that_are_none() {
    let mut frames = chirp();
    frames.truncate(20);
    let len = |bytes: Vec<u8>| decode(File::new(bytes)).map(|decoded| decoded.frames());
    assert_eq!(len(frames.concat()), Ok(20 * 1_024));
    for (what, at, byte) in [
        ("another layer", 1, 0xf3),
        ("a rate that isn't one", 2, 0x7c),
        ("channels that aren't said", 3, 0),
        ("two pieces of sound", 6, 0xfd),
    ] {
        let mut broken = frames.clone();
        for frame in &mut broken {
            frame[at] = byte | if at == 3 { frame[3] & 3 } else { 0 };
            if at == 3 {
                frame[2] &= 0xfe;
            }
        }
        assert_eq!(len(broken.concat()), Err(Error::NotSupported), "{what}");
    }
    // Something in the middle, and a frame of another kind, are gone past. What
    // is after is where it follows, as nothing says when it is.
    let mut broken = frames.clone();
    broken[5] = vec![0xff; 100];
    let mut other = broken[9].clone();
    other[2] ^= 0x04;
    broken[9] = other;
    assert_eq!(len(broken.concat()), Ok(18 * 1_024));
    // No frame is less than its header.
    let mut short = frames.clone();
    (short[5][3], short[5][4], short[5][5]) = (0x40, 0, 0xff);
    assert_eq!(len(short.concat()), Ok(19 * 1_024));
    // One that is cut isn't one.
    let whole = frames.concat();
    assert_eq!(len(whole[..whole.len() - 1].to_vec()), Ok(19 * 1_024));
}

#[test]
fn a_moment_that_wasnt_read_is_about_there() {
    let mut file = File::new(chirp().concat());
    (file.jumps, file.in_order) = (Jumps::Yes, false);
    let mut demuxer = open_sound(Arc::new(file)).unwrap();
    assert_eq!(demuxer.seek(90_000), Ok(Sought::About));
    let packet = demuxer.next_sound().unwrap().unwrap();
    // A second before, for the decoder.
    assert_eq!(packet.start, 90_000 - 22_050);
}
