//! Files with pictures that aren't whole, or don't come as they should.

use std::sync::Arc;

use media::{Error, Jumps, ReadError, Tracks};

use crate::files::{File, data};
use crate::mp4::{Index, jumps};
use crate::mp4_pictures::{KIND, Kind, Movie, open, open_shared, rest};
use crate::webm::Cues;
use crate::webm_pictures::Film;

/// What an MP4 file's headers are called, and the indexes of the fragments.
const MP4_HEADERS: [&[u8; 4]; 4] = [b"moov", b"moof", b"sidx", b"mfra"];

/// The `Tracks`, the `Cluster`s and the `Cues` of a WebM file.
const WEBM_HEADERS: [&[u8; 4]; 3] = [
    &[0x16, 0x54, 0xae, 0x6b],
    &[0x1f, 0x43, 0xb6, 0x75],
    &[0x1c, 0x53, 0xbb, 0x6b],
];

/// Those that may be read again and again, or be damaged.
fn files() -> Vec<Vec<u8>> {
    let movie = Movie::new(45);
    let film = |cues| {
        let mut film = Film::new(45);
        film.cues = cues;
        film
    };
    let kind = |count, index| Kind {
        count,
        index,
        ..KIND
    };
    vec![
        data("pictures.mp4"),
        data("pictures-fragments.mp4"),
        movie.file(Index::First),
        movie.fragments(kind(9, Some(Index::First))),
        movie.fragments(kind(4, Some(Index::Last))),
        data("pictures.webm"),
        film(Cues::None).file(),
        film(Cues::Last).file(),
    ]
}

#[test]
fn a_source_that_fails_is_not_taken_for_the_file() {
    for bytes in files() {
        let len = bytes.len() as u64;
        for at in (0..2_000).step_by(7).chain((2_000..len).step_by(997)) {
            let mut file = jumps(bytes.clone());
            file.fails = Some((at, ReadError::Network));
            let mut opened = media::open(Arc::new(file), Tracks::SoundAndPictures);
            let error = loop {
                match &mut opened {
                    Err(error) => break Some(*error),
                    Ok(demuxer) => match demuxer.next_packet() {
                        Ok(Some(_)) => {}
                        Ok(None) => break None,
                        Err(error) => break Some(error),
                    },
                }
            };
            // An index at the end may not have been needed.
            let is_whole = error.is_none() && len - at < 1_000;
            assert!(
                is_whole || error == Some(Error::Read(ReadError::Network)),
                "byte {at}"
            );
        }
    }
}

/// Whatever it was in the middle of, what it is sent to next is as it was.
#[test]
fn what_was_interrupted_is_found_all_the_same() {
    for bytes in files() {
        let mut demuxer = open(jumps(bytes.clone()));
        let mut from = |to: u64| {
            demuxer.seek(to).unwrap();
            rest(&mut *demuxer)
        };
        let expected = [from(60_000), from(20_000)];
        // Until nothing is left to be interrupted.
        for after in 0.. {
            let mut file = jumps(bytes.clone());
            // So that there are many.
            file.piece = 1_500;
            let file = Arc::new(file);
            let mut demuxer = open_shared(&file);
            *file.interrupted_after.lock().unwrap() = Some(after);
            let mut interrupted = false;
            for _ in 0..5 {
                interrupted |= demuxer.next_packet().is_err();
            }
            interrupted =
                interrupted || demuxer.seek(40_000).is_err() || demuxer.next_packet().is_err();
            *file.interrupted_after.lock().unwrap() = None;
            for (to, expected) in [60_000, 20_000].into_iter().zip(&expected) {
                demuxer.seek(to).unwrap();
                assert!(rest(&mut *demuxer) == *expected, "after {after}, {to}");
            }
            if !interrupted {
                // The small ones are there by then, all of them.
                assert!(after > 3 || bytes.len() < 1 << 16);
                break;
            }
        }
    }
}

/// It is something or other, or nothing; but it neither takes the thread down
/// nor goes on forever.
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
    let read = |file: File, to: &[u64]| {
        let Ok(mut demuxer) = media::open(Arc::new(file), Tracks::SoundAndPictures) else {
            return;
        };
        let mut packets = 0;
        while let Ok(Some(_)) = demuxer.next_packet() {
            packets += 1;
            assert!(packets < 1 << 21);
        }
        for to in to {
            if demuxer.seek(*to).is_err() {
                return;
            }
            for _ in 0..20 {
                let _ = demuxer.next_packet();
            }
        }
    };
    for bytes in files() {
        for len in (0..bytes.len()).step_by(bytes.len() / 500) {
            read(jumps(bytes[..len].to_vec()), &[]);
        }
        // Where the headers are, and the indexes of the fragments.
        let end = bytes.len();
        let headers: Vec<_> = MP4_HEADERS
            .iter()
            .chain(&WEBM_HEADERS)
            .flat_map(|name| {
                let places = bytes.windows(4).enumerate();
                let places = places.filter(move |(_, part)| part == name);
                places.map(|(at, _)| at - 4..(at + 2_000).min(end))
            })
            .collect();
        for _ in 0..3_000 {
            let mut damaged = bytes.clone();
            for _ in 0..=random(4) {
                let within = headers[random(headers.len())].clone();
                let at = within.start + random(within.len());
                damaged[at] = [0, 1, 0x7f, 0x80, 0xff, random(256) as u8][random(6)];
            }
            let mut file = jumps(damaged);
            file.jumps = [Jumps::Yes, Jumps::No][random(2)];
            file.says_len = random(4) > 0;
            let to = [random(90_000) as u64, random(90_000) as u64];
            read(file, &to);
        }
    }
}
