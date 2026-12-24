//! Opus, whose decoder gives more than there was to encode, and may keep some
//! of a packet until the next.

use std::f32::consts::TAU;
use std::sync::Arc;

use media::{AudioCodec, Error};

use crate::files::{Decoded, File, Seeking, Sound, data, decode, jumps_if, open_sound};
use crate::ogg;

/// How many frames more its files have at the start than was encoded.
const PRE_SKIP: usize = 312;

fn whole(bytes: Vec<u8>) -> Decoded {
    let decoded = decode(File::new(bytes)).unwrap();
    assert_eq!((decoded.end, decoded.silent), (Ok(()), 0));
    assert_eq!(decoded.track.config.codec, AudioCodec::Opus);
    assert_eq!(decoded.track.config.sample_rate, 48_000);
    decoded
}

#[test]
fn it_sounds_as_what_was_made_to_it() {
    let decoded = whole(data("stereo-opus.oga"));
    assert_eq!(decoded.frames(), 19_200);
    for (at, both) in decoded.samples.chunks(2).enumerate() {
        let tone = |hertz: f32| (TAU * hertz * at as f32 / 48_000.0).sin();
        let was = [0.1 * tone(440.0), 0.05 * tone(1_000.0)];
        // It takes a moment, and sounds into the silence after it.
        let off = if (480..18_720).contains(&at) {
            0.01
        } else {
            0.05
        };
        for (sample, was) in both.iter().zip(was) {
            assert!((sample - was).abs() < off, "{at}: {sample} for {was}");
        }
    }
}

#[test]
fn how_long_it_is_shows_on_its_last_page() {
    for (can_jump, frames) in [(false, None), (true, Some(19_200))] {
        let mut file = File::new(data("stereo-opus.oga"));
        (file.jumps, file.in_order) = (jumps_if(can_jump), !can_jump);
        assert_eq!(decode(file).unwrap().track.frames, frames);
    }
}

/// Opus has them in Vorbis's order.
#[test]
fn channels_sound_as_what_was_made_to_them() {
    let lossless = decode(File::new(data("surround.flac"))).unwrap();
    let decoded = whole(data("surround-opus.oga"));
    assert_eq!(decoded.track.config.channels, 6);
    assert_eq!(decoded.frames(), lossless.frames());
    for (at, (sample, was)) in decoded.samples.iter().zip(&lossless.samples).enumerate() {
        // The start of the tones is sharp, and the fourth channel has only low
        // ones.
        if at >= 6 * 960 {
            assert!((sample - was).abs() < 0.07, "{at}: {sample} for {was}");
        }
    }
}

/// `name`, of which so many frames at the start aren't played.
fn skipping(name: &str, frames: usize) -> Vec<u8> {
    let mut pages = ogg::pages(&data(name));
    pages[0].body[10..12].copy_from_slice(&(frames as u16).to_le_bytes());
    ogg::file(&pages)
}

/// The decoder of its narrowest sound gives 24 frames less for the first
/// packet, and has them before those of the second, and so on.
#[test]
fn what_the_decoder_keeps_is_played_where_it_belongs() {
    for name in ["narrow-opus.oga", "stereo-opus.oga"] {
        let all = whole(skipping(name, 0));
        let channels = usize::from(all.track.config.channels);
        for skipped in [
            1, 23, 24, 25, PRE_SKIP, 935, 936, 937, 959, 960, 961, 1_920, 3_000,
        ] {
            let decoded = whole(skipping(name, skipped));
            assert_eq!(
                decoded.frames(),
                all.frames() - skipped,
                "{name}, {skipped}"
            );
            assert!(
                decoded.samples == all.samples[skipped * channels..],
                "{name}, {skipped}"
            );
        }
    }
}

/// A tone of 200 Hz that swells and ebbs: where its waves are shows whether it
/// is where it was.
#[test]
fn the_narrowest_is_not_moved() {
    let decoded = whole(data("narrow-opus.oga"));
    assert_eq!(decoded.frames(), 28_800);
    for (piece, samples) in decoded.samples.chunks(4_800).enumerate() {
        let (mut sine, mut cosine) = (0.0, 0.0);
        for (at, sample) in samples.iter().enumerate() {
            let turn = TAU * 200.0 * at as f32 / 48_000.0;
            sine += sample * turn.sin();
            cosine += sample * turn.cos();
        }
        // Coding it moves it by some 11 frames, or 0.3 of it. 24 would be 0.63.
        let moved = cosine.atan2(sine);
        assert!((0.1..0.5).contains(&moved), "{piece}: {moved}");
    }
}

#[test]
fn any_moment_is_found() {
    let bytes = data("chirp-opus.oga");
    let all = whole(bytes.clone());
    assert_eq!(all.frames(), 240_000);
    for can_jump in [true, false] {
        let mut file = File::new(bytes.clone());
        (file.jumps, file.in_order) = (jumps_if(can_jump), false);
        let mut seeking = Seeking::new(file);
        seeking.apart = 0.001;
        for to in [
            100_000, 0, 239_999, 1, 311, 50_000, 16_383, 16_385, 200_000, 961,
        ] {
            seeking.assert_found(&format!("jumps: {can_jump}"), to, &all);
        }
    }
}

#[test]
fn nothing_is_kept_through_a_seek() {
    let bytes = data("narrow-opus.oga");
    let all = whole(bytes.clone());
    let mut file = File::new(bytes);
    file.in_order = false;
    let mut seeking = Seeking::new(file);
    // 24 frames more or less would be 0.3.
    seeking.apart = 0.1;
    for to in [20_000, 18_000, 22_000, 0] {
        seeking.assert_found("narrow", to, &all);
    }
}

/// The ones after it are where they were.
#[test]
fn a_packet_that_is_broken_is_left_out() {
    let mut demuxer = open_sound(Arc::new(File::new(data("narrow-opus.oga")))).unwrap();
    let mut decoder = media::audio_decoder(&demuxer.sound().config).unwrap();
    let mut starts = Vec::new();
    for number in 0..10 {
        let mut packet = demuxer.next_sound().unwrap().unwrap();
        if number == 5 {
            // One that has no part.
            packet.data = [packet.data[0] | 3, 0].into();
        }
        decoder.send(&packet).unwrap();
        if let Some(buffer) = decoder.receive().unwrap() {
            starts.push((buffer.start, buffer.samples.len()));
        }
    }
    // Where each packet would start, but for the 24.
    let expected = [0, 1, 2, 3, 4, 6, 7, 8, 9].map(|number: u64| {
        let end = (number + 1) * 960 - 312 - 24;
        let start = (number * 960).saturating_sub(312 + 24);
        (start, (end - start) as usize)
    });
    assert_eq!(starts, expected);
}

#[test]
fn sound_of_another_form_than_was_said_is_an_error() {
    let mut demuxer = open_sound(Arc::new(File::new(data("stereo-opus.oga")))).unwrap();
    let packet = demuxer.next_sound().unwrap().unwrap();
    let config = demuxer.sound().config.clone();
    let mut mono = config.clone();
    mono.channels = 1;
    let mut slow = config.clone();
    slow.sample_rate = 24_000;
    for (config, sent) in [
        (config, Ok(())),
        (mono, Err(Error::Malformed)),
        (slow, Err(Error::Malformed)),
    ] {
        let mut decoder = media::audio_decoder(&config).unwrap();
        assert_eq!(decoder.send(&packet), sent);
    }
}
