use std::sync::Arc;

use media::mime::{CanPlay, can_play_type};
use media::{DataSource, Error, ReadError};

use crate::files::{File, data, decode};

#[test]
fn a_source_that_fails_is_not_taken_for_the_file() {
    for name in ["no-xing.mp3", "vbr.mp3", "tone.wav"] {
        let bytes = if name == "tone.wav" {
            wav()
        } else {
            data(name)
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

    fn abort(&self) {}
}

#[test]
fn a_panic_is_an_error() {
    let mut wav = wav();
    // It goes on for longer than it says.
    wav[4..8].fill(0xff);
    wav[40..44].fill(0xff);
    wav.resize(200_000, 0);
    let mut demuxer = media::open(Arc::new(Panics(File::new(wav)))).unwrap();
    let mut read = 0;
    let end = loop {
        match demuxer.next_packet() {
            Ok(Some(packet)) => read += packet.data.len(),
            end => break end,
        }
    };
    assert_eq!(end, Err(Error::Malformed));
    assert!(read > 60_000, "{read}");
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
    for bytes in [data("vbr.mp3"), data("no-xing.mp3"), wav()] {
        let frames = decode(File::new(bytes.clone())).unwrap().frames();
        for len in (0..bytes.len()).step_by(37) {
            if let Ok(decoded) = decode(File::new(bytes[..len].to_vec())) {
                assert!(decoded.frames() <= frames, "{len} bytes");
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
            file.says_len = random(2) == 0;
            let says_len = file.says_len;
            if let Ok(decoded) = decode(file) {
                assert!(decoded.samples.len() < 1 << 24);
            }
            let mut file = File::new(damaged);
            (file.says_len, file.in_order) = (says_len, false);
            file.come = random(file.bytes.len() + 1) as u64;
            let Ok(mut demuxer) = media::open(Arc::new(file)) else {
                continue;
            };
            let mut decoder = media::audio_decoder(demuxer.audio().config).unwrap();
            for _ in 0..4 {
                let to = random(frames * 5 / 4) as u64;
                if demuxer.seek(to).is_err() {
                    break;
                }
                decoder.reset();
                for _ in 0..5 {
                    let Ok(Some(packet)) = demuxer.next_packet() else {
                        break;
                    };
                    if decoder.send(&packet).is_err() {
                        break;
                    }
                    while decoder.receive().unwrap().is_some() {}
                }
            }
        }
    }
}

#[test]
fn the_types_it_says_it_plays_it_plays() {
    for (essence, codecs, bytes) in [
        ("audio/mpeg", "mp3", data("cbr.mp3")),
        ("audio/wav", "1", wav()),
    ] {
        assert_eq!(can_play_type(essence, codecs), CanPlay::Probably);
        assert!(decode(File::new(bytes)).is_ok(), "{essence}");
    }
}
