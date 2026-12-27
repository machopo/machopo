use std::sync::Arc;

use media::mime::{CanPlay, can_play_type};
use media::{DataSource, Error, Jumps, ReadError, Sought, Tracks};

use crate::files::{File, Seeking, Sound, counting, data, decode, jumps_if, open_sound, send};
use crate::mp4::Index;
use crate::webm::Cues;

#[test]
fn a_source_that_fails_is_not_taken_for_the_file() {
    for name in [
        "no-xing.mp3",
        "vbr.mp3",
        "tone.wav",
        "stereo.flac",
        "stereo.oga",
        "stereo-flac.oga",
        "stereo-opus.oga",
        "stereo.m4a",
        "chirp-fragments.m4a",
        "opus.webm",
        "vorbis.webm",
        "chirp.aac",
    ] {
        let bytes = match name {
            "tone.wav" => wav(),
            "opus.webm" => webm("stereo-opus.oga"),
            "vorbis.webm" => webm("stereo.oga"),
            "chirp.aac" => aac(),
            _ => data(name),
        };
        let len = bytes.len() as u64;
        for error in [ReadError::Aborted, ReadError::Network] {
            // Anywhere in what is read as it is opened, and here and there.
            for at in (0..1_000).chain((1_000..len).step_by(61)) {
                let mut file = File::new(bytes.clone());
                file.fails = Some((at, error));
                let failed = match decode(file) {
                    Ok(decoded) => decoded.end.err(),
                    Err(error) => Some(error),
                };
                assert_eq!(failed, Some(Error::Read(error)), "{name}, byte {at}");
            }
        }
    }
}

/// Not one that there is: it stands for what is wrong in the code that takes a
/// file apart, which is all that is on the way.
struct Panics(File);

impl DataSource for Panics {
    fn read(&self, position: u64, buffer: &mut [u8]) -> Result<usize, ReadError> {
        assert!(position < 100_000, "a panic, for the test");
        self.0.read(position, buffer)
    }

    fn available(&self, position: u64) -> u64 {
        position
    }

    fn byte_len(&self) -> Option<u64> {
        self.0.byte_len()
    }

    fn can_jump(&self) -> Jumps {
        Jumps::Yes
    }

    fn interrupt(&self, _: bool) {}

    fn abort(&self) {}
}

#[test]
fn a_panic_is_an_error() {
    let mut wav = wav();
    // It goes on for longer than it says.
    wav[4..8].fill(0xff);
    wav[40..44].fill(0xff);
    wav.resize(200_000, 0);
    let mut file = File::new(wav);
    file.in_order = false;
    let source = Arc::new(Panics(file));
    let mut demuxer = open_sound(Arc::clone(&source) as _).unwrap();
    let mut read = 0;
    let end = loop {
        match demuxer.next_sound() {
            Ok(Some(packet)) => read += packet.data.len(),
            end => break end,
        }
    };
    assert_eq!(end, Err(Error::Malformed));
    assert!(read > 60_000, "{read}");
    // Whatever that left behind isn't used again.
    let starts = || *source.0.starts.lock().unwrap();
    let before = starts();
    assert_eq!(demuxer.seek(0), Ok(Sought::Exactly));
    assert!(demuxer.next_sound().unwrap().is_some());
    assert_eq!(starts(), before + 1);
}

#[test]
fn what_came_before_the_failure_is_played() {
    let whole = decode(File::new(data("no-xing.mp3"))).unwrap();
    // A frame is 209 bytes, and the length is guessed by 16 of them.
    let bytes = data("no-xing.mp3").repeat(4);
    let mut file = File::new(bytes);
    file.fails = Some((209 * 40, ReadError::Network));
    let decoded = decode(file).unwrap();
    assert_eq!(decoded.end, Err(Error::Read(ReadError::Network)));
    assert!(decoded.frames() > 35 * 576, "{}", decoded.frames());
    assert_eq!(decoded.samples[..10_000], whole.samples[..10_000]);
}

/// Whatever it was in the middle of, what it is sent to next is as it was.
#[test]
fn what_was_interrupted_is_found_all_the_same() {
    let flac = crate::flac::counting(100_000, 100_000, None);
    for (name, bytes, frames) in [
        ("WAV", counting(44_100, 100_000), 100_000),
        ("MP3", data("vbr.mp3").repeat(40), 350_000),
        ("FLAC", flac, 100_000),
        ("Ogg", crate::ogg::long(), 110_250),
        (
            "MP4",
            crate::mp4::counting(100_000).file(Index::Last, 0),
            100_000,
        ),
        ("fragments", crate::mp4_fragments::indexed(100_000), 100_000),
        ("WebM", crate::webm::long("chirp.oga", 1).file(), 110_250),
        ("AAC", aac().repeat(8), 892_928),
    ] {
        let mut file = File::new(bytes.clone());
        file.in_order = false;
        let all = decode(file).unwrap();
        for jumps in [true, false] {
            // Until nothing is left to be interrupted.
            for after in 0.. {
                let mut file = File::new(bytes.clone());
                // So that there are many.
                (file.piece, file.come) = (1_500, bytes.len() as u64);
                (file.jumps, file.in_order) = (jumps_if(jumps), false);
                let file = Arc::new(file);
                let mut seeking = Seeking::of(Arc::clone(&file));
                *file.interrupted_after.lock().unwrap() = Some(after);
                let mut interrupted = false;
                for _ in 0..5 {
                    interrupted |= seeking.demuxer.next_sound().is_err();
                }
                interrupted = interrupted
                    || seeking.demuxer.seek(frames / 2).is_err()
                    || seeking.demuxer.next_sound().is_err();
                *file.interrupted_after.lock().unwrap() = None;
                let what = format!("{name}, {jumps}, after {after}");
                for to in [frames * 2 / 3, frames / 4] {
                    seeking.assert_found(&what, to, &all);
                }
                if !interrupted {
                    assert!(after > 3, "{what}");
                    break;
                }
            }
        }
    }
}

#[test]
fn what_is_no_sound() {
    let page = "<!doctype html><title>Not found</title><p>404</p>".repeat(100);
    for (what, bytes) in [
        ("nothing", Vec::new()),
        ("a page", page.into_bytes()),
        ("zeros", vec![0; 100_000]),
        ("a picture", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec()),
        ("a word", b"RIFF".to_vec()),
    ] {
        let result = decode(File::new(bytes));
        assert_eq!(result.err(), Some(Error::NotSupported), "{what}");
    }
}

/// Who wants to see an Ogg file, too, may have another one with pictures that can be.
#[test]
fn ogg_with_pictures() {
    // The first page of FFmpeg's Theora, with all that its first packet has.
    let theora = b"OggS\0\x02\0\0\0\0\0\0\0\0\x37\x96\x43\xbb\0\0\0\0\xa9\xcd\x7b\xbe\x01\x2a\
        \x80theora\x03\x02\x01\0\x01\0\x01\0\0\x10\0\0\x10\0\0\0\0\0\x05\0\0\0\x01\0\0\x01\0\
        \0\x01\0\x03\x0d\x40\0\xc0";
    let sound = data("stereo.oga");
    let first = sound
        .windows(4)
        .skip(1)
        .position(|at| at == b"OggS")
        .unwrap()
        + 1;
    let (before, after) = sound.split_at(first);
    let opened = |bytes: &[u8], tracks| {
        let opened = media::open(Arc::new(File::new(bytes.to_vec())), tracks);
        opened.map(|_| ()).err()
    };
    assert_eq!(opened(&sound, Tracks::SoundAndPictures), None);
    for with in [
        [&theora[..], &sound].concat(),
        [before, theora, after].concat(),
    ] {
        let error = opened(&with, Tracks::SoundAndPictures);
        assert_eq!(error, Some(Error::NotSupported));
        assert_eq!(opened(&with, Tracks::Sound), None);
    }
    // Where its sound is, or in what is no page, such words are nothing.
    let no_page = [before, b"oggs", &theora[4..], after].concat();
    for with in [[&sound[..], theora].concat(), no_page] {
        let error = opened(&with, Tracks::Sound);
        assert_eq!(opened(&with, Tracks::SoundAndPictures), error);
    }
    // One that ends before is as broken as it is without pictures.
    for len in [27, 28, 30, first, first + 27] {
        let cut = &sound[..len];
        let error = opened(cut, Tracks::Sound);
        assert_eq!(opened(cut, Tracks::SoundAndPictures), error, "{len}");
    }
}

/// What `name` has, with an index at its end.
fn webm(name: &str) -> Vec<u8> {
    let (mut webm, _) = crate::webm::of(name);
    webm.cues = Cues::Last;
    webm.file()
}

fn aac() -> Vec<u8> {
    crate::adts::chirp().concat()
}

fn wav() -> Vec<u8> {
    let samples = data("cbr.s16");
    let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0".to_vec();
    wav[4..8].copy_from_slice(&(samples.len() as u32 + 36).to_le_bytes());
    wav.extend(22_050_u32.to_le_bytes());
    wav.extend(88_200_u32.to_le_bytes());
    wav.extend([4, 0, 16, 0]);
    wav.extend(b"data");
    wav.extend((samples.len() as u32).to_le_bytes());
    wav.extend(samples);
    wav
}

/// Of Vorbis, whose decoder has a file's word for how it is set up.
#[test]
fn a_panic_of_a_decoder_is_an_error() {
    let mut demuxer = open_sound(Arc::new(File::new(data("stereo.oga")))).unwrap();
    let packet = demuxer.next_sound().unwrap().unwrap();
    let mut config = demuxer.sound().config.clone();
    // Two points of a curve are at the same place, and Symphonia divides by the
    // distance between them.
    config.extra_data[3_393] ^= 0x40;
    let mut decoder = media::audio_decoder(&config).unwrap();
    assert_eq!(decoder.send(&packet), Err(Error::Malformed));
}

#[test]
fn it_may_be_sent_elsewhere_any_number_of_times() {
    let mut file = File::new(wav());
    file.jumps = Jumps::Yes;
    file.in_order = false;
    let source = Arc::new(file);
    let mut demuxer = open_sound(Arc::clone(&source) as _).unwrap();
    let before = *source.starts.lock().unwrap();
    for to in (0..1_000).map(|at| at * 1_709 % 8_000) {
        assert_eq!(demuxer.seek(to), Ok(Sought::Exactly));
        let packet = demuxer.next_sound().unwrap().unwrap();
        assert!((packet.start..packet.start + 2_000).contains(&to));
    }
    // By no other way after a while.
    assert_eq!(*source.starts.lock().unwrap(), before);
}

/// How many samples a file is decoded to, whenever they are played.
fn sounds(file: File) -> usize {
    let mut all = 0;
    let Ok(mut demuxer) = open_sound(Arc::new(file)) else {
        return all;
    };
    let Ok(mut decoder) = media::audio_decoder(&demuxer.sound().config) else {
        return all;
    };
    let mut has_more = true;
    while has_more {
        let packet = demuxer.next_sound().unwrap_or(None);
        if send(&mut *decoder, packet.as_ref()).is_err() {
            break;
        }
        has_more = packet.is_some();
        while let Some(buffer) = decoder.receive().unwrap() {
            all += buffer.samples.len();
        }
    }
    all
}

/// A file cut anywhere is what is left of it, or none; one with bytes changed
/// is something or other. Neither takes the thread down, nor goes on forever.
#[test]
fn one_that_is_damaged_does_no_harm() {
    // Xorshift: the same damage each time.
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut random = move |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % below as u64) as usize
    };
    for bytes in [
        data("vbr.mp3"),
        data("no-xing.mp3"),
        wav(),
        data("stereo.flac"),
        crate::flac::counting(30_000, 30_000, Some(&|_| {})),
        data("stereo-flac.oga"),
        data("stereo.oga"),
        data("chirp.oga"),
        data("stereo-opus.oga"),
        data("narrow-opus.oga"),
        webm("stereo-opus.oga"),
        webm("chirp.oga"),
        webm("surround.oga"),
        data("stereo.m4a"),
        data("chirp-fragments.m4a"),
        crate::mp4::counting(20_000).file(Index::First, 0),
        crate::mp4_fragments::indexed(30_000),
        aac(),
    ] {
        let frames = decode(File::new(bytes.clone())).unwrap().frames();
        for len in (0..bytes.len()).step_by(37) {
            if let Ok(decoded) = decode(File::new(bytes[..len].to_vec())) {
                // How much of its last packet isn't played may be cut off.
                assert!(decoded.frames() <= frames + 960, "{len} bytes");
            }
        }
        for _ in 0..1_500 {
            let mut damaged = bytes.clone();
            for _ in 0..=random(8) {
                // Half of it where the headers are.
                let within = if random(2) == 0 { 64 } else { damaged.len() };
                let at = random(within);
                damaged[at] = random(256) as u8;
            }
            let mut file = File::new(damaged.clone());
            (file.says_len, file.in_order) = (random(2) == 0, false);
            let says_len = file.says_len;
            assert!(sounds(file) < 1 << 24);
            let mut file = File::new(damaged);
            (file.says_len, file.in_order) = (says_len, false);
            file.jumps = [Jumps::Yes, Jumps::Perhaps, Jumps::No][random(3)];
            file.come = random(file.bytes.len() + 1) as u64;
            let Ok(mut demuxer) = open_sound(Arc::new(file)) else {
                continue;
            };
            let Ok(mut decoder) = media::audio_decoder(&demuxer.sound().config) else {
                continue;
            };
            for _ in 0..4 {
                let to = random(frames * 5 / 4) as u64;
                if demuxer.seek(to).is_err() {
                    break;
                }
                decoder.reset();
                for _ in 0..5 {
                    let Ok(Some(packet)) = demuxer.next_sound() else {
                        break;
                    };
                    if decoder.send(&packet).is_err() {
                        break;
                    }
                    while decoder.receive().unwrap().is_some() {}
                    if packet.start % 8 == 0 && decoder.finish() == Ok(true) {
                        assert!(decoder.receive().unwrap().is_some());
                    }
                }
            }
        }
    }
}

#[test]
fn the_types_it_says_it_plays_it_plays() {
    // Its pictures may be for another process to decode.
    let decoders = media::Decoders {
        h264: true,
        ..media::Decoders::of_this_process()
    };
    for (essence, codecs, bytes) in [
        ("audio/mpeg", "mp3", data("cbr.mp3")),
        ("audio/wav", "1", wav()),
        ("audio/ogg", "vorbis", data("stereo.oga")),
        ("audio/ogg", "flac", data("stereo-flac.oga")),
        ("audio/ogg", "opus", data("stereo-opus.oga")),
        ("audio/flac", "", data("stereo.flac")),
        ("audio/mp4", "mp4a.40.2", data("stereo.m4a")),
        ("audio/x-m4a", "mp4a.40.2", data("stereo.m4a")),
        ("audio/aac", "", aac()),
        ("video/mp4", "avc1.64000C, mp4a.40.2", data("pictures.mp4")),
    ] {
        let can_play = can_play_type(essence, codecs, decoders);
        assert_eq!(can_play, CanPlay::Probably);
        assert!(decode(File::new(bytes)).is_ok(), "{essence}");
    }
}
