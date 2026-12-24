use std::sync::Arc;

use media::{AudioCodec, Error, Sought};

use crate::files::{File, Seeking, Sound, chunk, counting, decode, format, open_sound, riff, s16};

/// A format as what has more than two channels is to have it, with which
/// speakers they are for, and what the samples are.
fn extensible(tag: u16, channels: u16, speakers: u32, bits: u16) -> Vec<u8> {
    let mut chunk = format(0xfffe, channels, 48_000, bits);
    chunk[4] = 40;
    let more = chunk.len() - 2;
    chunk[more] = 22;
    chunk.extend(bits.to_le_bytes());
    chunk.extend(speakers.to_le_bytes());
    chunk.extend(tag.to_le_bytes());
    chunk.extend(b"\0\0\0\0\x10\0\x80\0\0\xaa\0\x38\x9b\x71");
    chunk
}

#[test]
fn each_kind_of_sample() {
    let s24 = [0x80_0000_i32, 0, 0x40_0000, 0x7f_ffff]
        .iter()
        .flat_map(|value| value.to_le_bytes()[..3].to_vec())
        .collect::<Vec<_>>();
    let s32 = [i32::MIN, 0, 1 << 30, i32::MAX]
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect::<Vec<_>>();
    let f32 = [-1.0_f32, 0.0, 0.5, 1.0]
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect::<Vec<_>>();
    let f64 = [-1.0_f64, 0.0, 0.5, 1.0]
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect::<Vec<_>>();
    for (codec, tag, bits, data) in [
        (AudioCodec::PcmU8, 1, 8, vec![0, 128, 192, 255]),
        (
            AudioCodec::PcmS16,
            1,
            16,
            s16(&[i16::MIN, 0, 16_384, i16::MAX]),
        ),
        (AudioCodec::PcmS24, 1, 24, s24),
        (AudioCodec::PcmS32, 1, 32, s32),
        (AudioCodec::PcmF32, 3, 32, f32),
        (AudioCodec::PcmF64, 3, 64, f64),
    ] {
        let wav = riff(&[format(tag, 2, 48_000, bits), chunk(b"data", &data)]);
        let decoded = decode(File::new(wav)).unwrap();
        assert_eq!(decoded.track.config.codec, codec);
        assert_eq!(decoded.track.config.sample_rate, 48_000);
        assert_eq!(decoded.track.config.channels, 2);
        assert_eq!(decoded.track.frames, Some(2), "{codec:?}");
        assert_eq!(decoded.end, Ok(()));
        assert_eq!(decoded.samples.len(), 4, "{codec:?}");
        for (sample, expected) in decoded.samples.iter().zip([-1.0, 0.0, 0.5, 1.0]) {
            assert!(
                (sample - expected).abs() < 0.01,
                "{codec:?}: {:?}",
                decoded.samples
            );
        }
    }
}

#[test]
fn the_two_laws() {
    // Silence, and the loudest on either side.
    for (codec, tag, data, loudest) in [
        (AudioCodec::PcmAlaw, 6, [0xd5, 0xaa, 0x2a], 32_256.0),
        (AudioCodec::PcmMulaw, 7, [0xff, 0x80, 0x00], 32_124.0),
    ] {
        let wav = riff(&[format(tag, 1, 8_000, 8), chunk(b"data", &data)]);
        let decoded = decode(File::new(wav)).unwrap();
        assert_eq!(decoded.track.config.codec, codec);
        let loudest = loudest / 32_768.0;
        for (sample, expected) in decoded.samples.iter().zip([0.0, loudest, -loudest]) {
            assert!(
                (sample - expected).abs() < 0.001,
                "{codec:?}: {:?}",
                decoded.samples
            );
        }
        assert_eq!(decoded.samples.len(), 3);
    }
}

#[test]
fn more_channels() {
    let values: Vec<i16> = (1..=12).map(|value| value * 1_024).collect();
    let expected: Vec<f32> = values.iter().map(|v| f32::from(*v) / 32_768.0).collect();
    let floats: Vec<u8> = expected.iter().flat_map(|v| v.to_le_bytes()).collect();
    for (codec, tag, bits, data) in [
        (AudioCodec::PcmS16, 1, 16, s16(&values)),
        (AudioCodec::PcmF32, 3, 32, floats),
    ] {
        let wav = riff(&[extensible(tag, 6, 0x3f, bits), chunk(b"data", &data)]);
        let decoded = decode(File::new(wav)).unwrap();
        assert_eq!(decoded.track.config.codec, codec);
        assert_eq!(decoded.track.config.channels, 6);
        assert_eq!(decoded.track.frames, Some(2));
        assert_eq!(decoded.samples, expected);
    }
}

#[test]
fn a_long_one_is_whole_and_in_order() {
    let values: Vec<i16> = (0..30_000).map(|value| value as i16).collect();
    let wav = riff(&[format(1, 3, 44_100, 16), chunk(b"data", &s16(&values))]);
    for piece in [1, 1_000, usize::MAX] {
        let mut file = File::new(wav.clone());
        file.piece = piece;
        let decoded = decode(file).unwrap();
        assert_eq!(decoded.track.frames, Some(10_000));
        assert_eq!(decoded.silent, 0);
        let expected: Vec<f32> = values.iter().map(|v| f32::from(*v) / 32_768.0).collect();
        assert_eq!(decoded.samples, expected);
    }
}

#[test]
fn what_else_is_in_it_is_passed_over() {
    let wav = riff(&[
        chunk(b"junk", &[0xff; 101]),
        format(1, 1, 8_000, 16),
        chunk(b"LIST", b"INFOINAM\x04\0\0\0name"),
        chunk(b"data", &s16(&[8_192, -8_192])),
        chunk(b"LIST", b"INFO"),
    ]);
    let decoded = decode(File::new(wav)).unwrap();
    assert_eq!(decoded.end, Ok(()));
    assert_eq!(decoded.samples, [0.25, -0.25]);
}

/// `wav` as it is written before it is known how long it gets.
fn of_unknown_length(mut wav: Vec<u8>) -> Vec<u8> {
    wav[4..8].fill(0xff);
    let at = wav.windows(4).position(|four| four == b"data").unwrap() + 4;
    wav[at..at + 4].fill(0xff);
    wav
}

#[test]
fn the_length_of_each_kind_is_known_by_its_bytes() {
    for (tag, bits) in [
        (1, 8),
        (1, 16),
        (1, 24),
        (1, 32),
        (3, 32),
        (3, 64),
        (6, 8),
        (7, 8),
    ] {
        let frame = 2 * usize::from(bits) / 8;
        let sound = chunk(b"data", &vec![0; 1_000 * frame]);
        let wav = of_unknown_length(riff(&[format(tag, 2, 48_000, bits), sound]));
        let decoded = decode(File::new(wav.clone())).unwrap();
        assert_eq!(decoded.frames(), 1_000);
        // The header is taken for sound too.
        assert_eq!(
            decoded.track.frames,
            Some((wav.len() / frame) as u64),
            "{tag}, {bits}"
        );
    }
}

#[test]
fn one_written_before_its_length_was_known() {
    let wav = riff(&[
        format(1, 1, 8_000, 16),
        chunk(b"data", &s16(&[8_192; 5_000])),
    ]);
    let wav = of_unknown_length(wav);
    let decoded = decode(File::new(wav.clone())).unwrap();
    assert_eq!(decoded.end, Ok(()));
    assert_eq!(decoded.samples, [0.25; 5_000]);

    let mut unknown = File::new(wav);
    unknown.says_len = false;
    let decoded = decode(unknown).unwrap();
    assert_eq!(decoded.track.frames, None);
    assert_eq!(decoded.samples, [0.25; 5_000]);
}

#[test]
fn one_cut_short_ends_where_it_is_cut() {
    let wav = riff(&[
        format(1, 2, 8_000, 16),
        chunk(b"data", &s16(&[8_192; 6_000])),
    ]);
    // In the middle of a frame.
    let decoded = decode(File::new(wav[..44 + 4 * 1_500 + 3].to_vec())).unwrap();
    assert_eq!(decoded.end, Ok(()));
    assert_eq!(decoded.track.frames, Some(3_000));
    assert_eq!(decoded.samples, [0.25; 3_000]);
}

#[test]
fn what_there_is_no_playing_of() {
    let data = chunk(b"data", &s16(&[0; 64]));
    for (what, wav) in [
        (
            "no channels",
            riff(&[format(1, 0, 8_000, 16), data.clone()]),
        ),
        (
            "nine channels",
            riff(&[format(1, 9, 8_000, 16), data.clone()]),
        ),
        ("no rate", riff(&[format(1, 1, 0, 16), data.clone()])),
        ("ADPCM", riff(&[format(2, 1, 8_000, 4), data.clone()])),
        ("no format", riff(std::slice::from_ref(&data))),
        ("no sound", riff(&[format(1, 1, 8_000, 16)])),
    ] {
        let result = decode(File::new(wav));
        assert_eq!(result.err(), Some(Error::NotSupported), "{what}");
    }
}

#[test]
fn any_moment_is_found() {
    let wav = counting(44_100, 30_000);
    let all = decode(File::new(wav.clone())).unwrap();
    // Longer than what Symphonia looks through for what a file is.
    let mut tag = b"ID3\x04\0\0\x01\0\0\0".to_vec();
    tag.resize(tag.len() + (1 << 21), 0xff);
    let tagged = [tag.clone(), wav.clone()].concat();
    let unknown = [tag, of_unknown_length(wav.clone())].concat();
    let opened = open_sound(Arc::new(File::new(unknown))).unwrap();
    assert_eq!(opened.sound().frames, Some(30_022));
    for (what, bytes, says_len) in [
        ("as it is", wav.clone(), true),
        ("after a tag", tagged, true),
        ("one of no known length", wav.clone(), false),
        (
            "one that doesn't say its length",
            of_unknown_length(wav),
            true,
        ),
    ] {
        let mut file = File::new(bytes);
        (file.in_order, file.says_len) = (false, says_len);
        let mut seeking = Seeking::new(file);
        for to in [20_000, 0, 29_999, 1, 12_345, 1_152, 28_000] {
            seeking.assert_found(what, to, &all);
        }
        for after in [30_000, 1 << 40, u64::MAX] {
            assert_eq!(seeking.demuxer.seek(after), Ok(Sought::Exactly), "{what}");
            let rest = std::iter::from_fn(|| seeking.demuxer.next_sound().unwrap());
            assert!(rest.count() <= 1, "{what}, {after}");
        }
        seeking.assert_found(what, 5_000, &all);
    }
}

#[test]
fn it_is_opened_without_a_look_at_its_end() {
    let wav = counting(44_100, 200_000);
    let source = Arc::new(File::new(wav));
    let mut demuxer = open_sound(Arc::clone(&source) as _).unwrap();
    assert!(demuxer.next_sound().unwrap().is_some());
    let read = *source.read.lock().unwrap();
    assert!(read < 100_000, "{read}");
}
