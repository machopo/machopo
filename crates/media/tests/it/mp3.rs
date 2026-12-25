use std::sync::Arc;

use media::{AudioCodec, AudioConfig, Error};

use crate::files::{Decoded, File, Sound, data, decode, open_sound};

/// What `ffmpeg` decodes `name` to.
fn expected(name: &str) -> Vec<f32> {
    data(name)
        .as_chunks()
        .0
        .iter()
        .map(|sample| f32::from(i16::from_le_bytes(*sample)) / 32_768.0)
        .collect()
}

fn assert_same(name: &str, decoded: &Decoded, expected: &[f32]) {
    assert_eq!(decoded.end, Ok(()), "{name}");
    assert_eq!(decoded.silent, 0, "{name}");
    assert_eq!(decoded.samples.len(), expected.len(), "{name}");
    for (at, (ours, theirs)) in decoded.samples.iter().zip(expected).enumerate() {
        // It rounded its own to 16 bits, with a dither of up to one more.
        assert!(
            (ours - theirs).abs() < 2.5 / 32_768.0,
            "{name}: sample {at} is {ours}, not {theirs}"
        );
    }
}

#[test]
fn it_is_decoded_as_ffmpeg_does() {
    for (name, sample_rate, channels) in [
        ("cbr", 22_050, 2),
        ("no-xing", 22_050, 2),
        ("vbr", 22_050, 2),
        ("mono", 44_100, 1),
    ] {
        let decoded = decode(File::new(data(&format!("{name}.mp3")))).unwrap();
        assert_eq!(
            decoded.track.config,
            AudioConfig {
                codec: AudioCodec::Mp3,
                sample_rate,
                channels,
                extra_data: Box::default(),
            },
            "{name}"
        );
        assert_same(name, &decoded, &expected(&format!("{name}.s16")));
    }
}

#[test]
fn it_says_how_long_it_is() {
    for (name, frames) in [("cbr", 8_820), ("vbr", 8_820), ("mono", 17_640)] {
        let decoded = decode(File::new(data(&format!("{name}.mp3")))).unwrap();
        assert_eq!(decoded.track.frames, Some(frames), "{name}");
        assert_eq!(decoded.frames() as u64, frames, "{name}");
    }
}

#[test]
fn one_that_does_not_say_is_guessed_by_its_length() {
    // Long enough for the guess to be by a part of it.
    let bytes = data("no-xing.mp3").repeat(20);
    let decoded = decode(File::new(bytes.clone())).unwrap();
    let guessed = decoded.track.frames.unwrap() as f64;
    let frames = decoded.frames() as f64;
    assert!(
        (guessed / frames - 1.0).abs() < 0.02,
        "{guessed}, not {frames}"
    );

    // One so short that it has been read by then says exactly, whatever comes
    // after its sound: here, the older kind of tag.
    let mut short = data("no-xing.mp3")[..209 * 9 - 1].to_vec();
    short.extend(b"TAG");
    short.extend([b' '; 125]);
    let short = decode(File::new(short)).unwrap();
    assert_eq!(short.track.frames, Some(9 * 576));
    assert_eq!(short.frames(), 9 * 576);

    let mut unknown = File::new(bytes);
    unknown.says_len = false;
    let decoded = decode(unknown).unwrap();
    assert_eq!(decoded.track.frames, None);
    assert_eq!(decoded.frames() as f64, frames);
}

#[test]
fn however_its_bytes_come_it_is_the_same() {
    let expected = expected("vbr.s16");
    for piece in [1, 7, 418, 4_096] {
        let mut file = File::new(data("vbr.mp3"));
        file.piece = piece;
        let decoded = decode(file).unwrap();
        assert_same(&format!("{piece} at a time"), &decoded, &expected);
    }
}

fn id3(size: usize, flags: u8) -> Vec<u8> {
    let mut tag = vec![b'I', b'D', b'3', 4, 0, flags];
    tag.extend([21, 14, 7, 0].map(|shift| (size >> shift) as u8 & 0x7f));
    // Anything may be in one: here, what an MP3 frame starts with.
    tag.extend([0xff, 0xfb, 0x90, 0x64].iter().cycle().take(size));
    if flags & 0x10 != 0 {
        tag.extend(b"3DI\x04\x00\x10\0\0\0\0");
    }
    tag
}

#[test]
fn its_tags_are_passed_over() {
    let expected = expected("cbr.s16");
    // The last is longer than what is looked through for the first frame.
    for tags in [
        vec![(0, 0)],
        vec![(200, 0)],
        vec![(200, 0x10)],
        vec![(300, 0), (1_500_000, 0)],
        vec![(200, 0x10), (1_500_000, 0x10)],
    ] {
        let mut bytes: Vec<u8> = tags
            .iter()
            .flat_map(|(size, flags)| id3(*size, *flags))
            .collect();
        bytes.extend(data("cbr.mp3"));
        let decoded = decode(File::new(bytes)).unwrap();
        assert_same(&format!("{tags:?}"), &decoded, &expected);
    }

    // They aren't taken for sound where the length is guessed either.
    let sound = data("no-xing.mp3");
    let alone = decode(File::new(sound.clone())).unwrap().track.frames;
    let tagged = [id3(100_000, 0), sound].concat();
    assert_eq!(decode(File::new(tagged)).unwrap().track.frames, alone);
}

#[test]
fn what_only_looks_like_a_tag_is_none() {
    let expected = expected("cbr.s16");
    // Each would be longer than the file.
    for head in [
        *b"ID3\xff\x00\x00\x01\x00\x00\x00",
        *b"ID3\x04\xff\x00\x01\x00\x00\x00",
        *b"ID3\x04\x00\x00\x00\x80\x00\x00",
        *b"ID4\x04\x00\x00\x01\x00\x00\x00",
    ] {
        let bytes = [head.to_vec(), data("cbr.mp3")].concat();
        let decoded = decode(File::new(bytes)).unwrap();
        assert_same(&format!("{head:?}"), &decoded, &expected);
    }
}

#[test]
fn a_decoder_of_something_else_says_so() {
    let mut demuxer = open_sound(Arc::new(File::new(data("mono.mp3")))).unwrap();
    let config = demuxer.sound().config.clone();
    demuxer.next_sound().unwrap().unwrap();
    let packet = demuxer.next_sound().unwrap().unwrap();
    for config in [
        // Two are taken for the one that there is.
        AudioConfig {
            channels: 3,
            ..config.clone()
        },
        AudioConfig {
            sample_rate: 48_000,
            ..config.clone()
        },
    ] {
        let mut decoder = media::audio_decoder(&config).unwrap();
        assert_eq!(decoder.send(&packet), Err(Error::Malformed), "{config:?}");
    }
    assert_eq!(media::audio_decoder(&config).unwrap().send(&packet), Ok(()));
}

#[test]
fn a_tag_that_does_not_end_is_no_sound() {
    let bytes = id3(1_000, 0);
    for len in [3, 9, 10, 11, 500, 1_010] {
        let result = decode(File::new(bytes[..len].to_vec()));
        assert_eq!(result.err(), Some(Error::NotSupported), "{len} bytes");
    }
}

#[test]
fn a_broken_frame_is_silent_and_the_rest_is_where_it_was() {
    let mut bytes = data("no-xing.mp3");
    let whole = decode(File::new(bytes.clone())).unwrap();
    // The seventh frame's side information (frames are 208 or 209 bytes).
    let at = 6 * 209 - 3;
    let frame = at
        + bytes[at..]
            .windows(2)
            .position(|two| two == [0xff, 0xf3])
            .unwrap();
    bytes[frame + 4..frame + 21].fill(0xff);
    let decoded = decode(File::new(bytes)).unwrap();
    assert_eq!(decoded.end, Ok(()));
    assert_eq!(decoded.frames(), whole.frames());
    assert_eq!(decoded.silent, 576);
    // Frames borrow bits of the ones before and overlap: five after it,
    // all is as it was.
    let (before, after) = (6 * 576 * 2, 11 * 576 * 2);
    assert_eq!(decoded.samples[..before], whole.samples[..before]);
    assert_eq!(decoded.samples[after..], whole.samples[after..]);
}
