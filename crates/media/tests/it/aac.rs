//! AAC, whose header may say of it only half of what it is.

use std::f32::consts::TAU;
use std::sync::Arc;

use media::{AudioCodec, AudioConfig, Error, Jumps};

use crate::files::{
    self, Decoded, File, Seeking, Sound, data, decode, is_same_aac, open_sound, send,
};
use crate::mp4::{Index, Mp4, counting, entry, esds, jumps};

fn whole(bytes: Vec<u8>) -> Decoded {
    let decoded = decode(File::new(bytes)).unwrap();
    assert_eq!((decoded.end, decoded.silent), (Ok(()), 0));
    assert_eq!(decoded.track.config.codec, AudioCodec::Aac);
    assert_eq!(decoded.track.frames, Some(decoded.frames() as u64));
    decoded
}

#[test]
fn it_sounds_as_what_was_made_to_it() {
    let decoded = whole(data("stereo.m4a"));
    let config = &decoded.track.config;
    assert_eq!((config.sample_rate, config.channels), (48_000, 2));
    assert_eq!(decoded.frames(), 19_200);
    for (at, both) in decoded.samples.chunks(2).enumerate() {
        let tone = |hertz: f32| (TAU * hertz * at as f32 / 48_000.0).sin();
        let was = [0.1 * tone(440.0), 0.05 * tone(1_000.0)];
        // Its start is sharp.
        let off = if at < 2_048 { 0.1 } else { 0.03 };
        for (sample, was) in both.iter().zip(was) {
            assert!((sample - was).abs() < off, "{at}: {sample} for {was}");
        }
    }
}

/// AAC has the middle one first.
#[test]
fn channels_sound_as_what_was_made_to_them() {
    let lossless = decode(File::new(data("surround.flac"))).unwrap();
    let decoded = whole(data("surround.m4a"));
    assert_eq!(decoded.track.config.channels, 6);
    assert_eq!(decoded.frames(), lossless.frames());
    for (at, (sample, was)) in decoded.samples.iter().zip(&lossless.samples).enumerate() {
        // Each has a tone of its own, which is 0.125 loud, and starts and ends
        // sharply.
        let off = if (6 * 2_048..6 * 8_500).contains(&at) {
            0.05
        } else {
            0.13
        };
        assert!((sample - was).abs() < off, "{at}: {sample} for {was}");
    }
}

#[test]
fn any_moment_is_found() {
    for (name, frames) in [("chirp.m4a", 110_250), ("chirp-fragments.m4a", 111_616)] {
        let bytes = data(name);
        let all = decode(jumps(bytes.clone())).unwrap();
        assert_eq!((all.end, all.silent), (Ok(()), 0));
        assert_eq!(all.frames(), frames);
        for can_jump in [Jumps::Yes, Jumps::No] {
            let mut file = jumps(bytes.clone());
            file.jumps = can_jump;
            let mut seeking = Seeking::new(file);
            for to in [50_000, 0, 109_999, 1, 30_000, 100_000, 1_023, 85_000] {
                // What only the encoder needed isn't left out of the second, and
                // depends on what the decoder had before.
                if to >= 1_024 || frames == 110_250 {
                    seeking.assert_found(name, to, &all);
                }
            }
        }
    }
}

/// `media_ffmpeg`'s clip `name`, and what it is decoded to, in two channels.
pub(crate) fn packets(name: &str) -> (Vec<u8>, Vec<Vec<u8>>, Vec<f32>) {
    let (said, packets) = files::clip(name);
    let decoded = data(&format!("../../../media_ffmpeg/tests/samples/{name}.s16"))
        .chunks(2)
        .map(|two| f32::from(i16::from_le_bytes(two.try_into().unwrap())) / 32_768.0)
        .collect();
    (said, packets, decoded)
}

/// How far the clip `name` may be from what FFmpeg decodes it to. Some of the first
/// kind's is only said to be noise, which another decoder makes its own way.
pub(crate) fn most_off(name: &str) -> f32 {
    match name {
        "aac" if cfg!(any(target_os = "macos", windows)) => 0.1,
        _ => 0.0001,
    }
}

/// The same, in a file whose clock has `clock` ticks a second. With `specific`
/// in place of what it says of itself.
fn clip(name: &str, clock: u32, specific: Option<&[u8]>) -> (Mp4, Vec<f32>) {
    let (said, packets, decoded) = packets(name);
    // Each is as long as the first kind of AAC's, at its rate.
    let ticks = if name == "aac" { 1_024 } else { 2_048 } * clock / 48_000;
    let samples = packets.into_iter().map(|packet| (packet, ticks));
    let mp4 = Mp4 {
        samples: samples.collect(),
        entry: entry(b"mp4a", &esds(0x40, specific.unwrap_or(&said), &[0], 4)),
        clock,
        ..counting(0)
    };
    (mp4, decoded)
}

/// The two later kinds have the upper half of the sound, or one of two channels,
/// where a decoder of the first kind doesn't look. A file says so, or it shows.
#[test]
fn it_is_what_shows_as_it_is_decoded() {
    for (name, clock, specific) in [
        ("aac", 48_000, None),
        ("he_aac", 48_000, None),
        ("he_aac", 24_000, None),
        ("he_aac", 24_000, Some([0x13, 0x10])),
        ("he_aac_v2", 48_000, None),
        ("he_aac_v2", 24_000, None),
        ("he_aac_v2", 24_000, Some([0x13, 0x08])),
    ] {
        let what = format!("{name}, {clock}, {specific:?}");
        let (mp4, expected) = clip(name, clock, specific.as_ref().map(|two| &two[..]));
        let decoded = whole(mp4.file(Index::First, 0));
        let config = &decoded.track.config;
        assert_eq!((config.sample_rate, config.channels), (48_000, 2), "{what}");
        assert_eq!(decoded.samples.len(), expected.len(), "{what}");
        for (sample, was) in decoded.samples.iter().zip(&expected) {
            let off = (sample - was).abs();
            assert!(off < most_off(name), "{what}: {sample} for {was}");
        }
    }
}

/// There may be two channels made from one, which only shows as it is decoded. If
/// there aren't, both are that one.
#[test]
fn one_channel_may_be_taken_for_two() {
    for (name, frames) in [("chirp.m4a", 110_250), ("mono.mp3", 17_640)] {
        let mut demuxer = open_sound(Arc::new(jumps(data(name)))).unwrap();
        let config = demuxer.sound().config.clone();
        assert_eq!(config.channels, 1);
        let packets: Vec<_> = std::iter::from_fn(|| demuxer.next_sound().unwrap()).collect();
        let decoded = |channels| {
            let config = config.clone();
            let mut decoder = media::audio_decoder(&AudioConfig { channels, ..config }).unwrap();
            let (mut starts, mut samples) = (Vec::new(), Vec::new());
            for packet in packets.iter().map(Some).chain([None]) {
                send(&mut *decoder, packet)?;
                while let Some(buffer) = decoder.receive()? {
                    starts.push(buffer.start);
                    samples.extend(buffer.samples);
                }
            }
            Ok((starts, samples))
        };
        let (one, two) = (decoded(1).unwrap(), decoded(2).unwrap());
        assert!(one.0 == two.0 && one.1.len() == frames, "{name}");
        let twice: Vec<_> = one.1.iter().flat_map(|sample| [*sample; 2]).collect();
        assert!(is_same_aac(&two.1, &twice), "{name}");
        assert_eq!(decoded(3), Err(Error::Malformed), "{name}");
    }
}

#[test]
fn what_is_after_the_sound_is_left_out() {
    let (mut mp4, _) = clip("he_aac", 24_000, None);
    let all = whole(mp4.file(Index::First, 0));
    let count = mp4.samples.len();
    // It may say so by its last packet, which then is said to be shorter, or by
    // where it ends.
    mp4.samples[count - 1].1 = 100;
    let short = whole(mp4.file(Index::First, 0));
    assert_eq!(short.frames(), (count - 1) * 2_048 + 200);
    let start = &all.samples[..short.samples.len()];
    assert!(is_same_aac(&short.samples, start));
    mp4.edits = vec![(200, 1_000)];
    let edited = whole(mp4.file(Index::First, 0));
    assert_eq!(edited.frames(), 9_600);
    let middle = &all.samples[4_000..4_000 + 19_200];
    assert!(is_same_aac(&edited.samples, middle));
}

#[test]
fn broken_packets_are_looked_past() {
    let (mut mp4, _) = clip("he_aac", 24_000, None);
    let all = whole(mp4.file(Index::First, 0));
    let count = mp4.samples.len();
    for broken in [1, 3, 7] {
        for (sample, _) in &mut mp4.samples[..broken] {
            sample.fill(0xff);
        }
        let decoded = decode(File::new(mp4.file(Index::First, 0))).unwrap();
        assert_eq!(decoded.track, all.track);
        assert_eq!(decoded.silent, broken * 2_048);
        assert_eq!(decoded.frames(), count * 2_048);
    }
    // Nor is the sound of those next to them heard in their place.
    let (mut mp4, _) = clip("he_aac", 24_000, None);
    for (sample, _) in &mut mp4.samples[4..6] {
        sample.fill(0xff);
    }
    let decoded = decode(File::new(mp4.file(Index::First, 0))).unwrap();
    assert_eq!(decoded.silent, 2 * 2_048);
    assert_eq!(decoded.frames(), count * 2_048);
    for (sample, _) in &mut mp4.samples {
        sample.fill(0xff);
    }
    let result = decode(File::new(mp4.file(Index::First, 0)));
    assert_eq!(result.err(), Some(Error::NotSupported));
}
