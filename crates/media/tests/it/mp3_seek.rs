//! How a moment is found in an MP3 file, which doesn't say where any is.

use std::sync::Arc;

use media::{Demuxer, Jumps, ReadError, Sought};

use crate::files::{Decoded, File, Seeking, Sound, data, decode, open_sound};
use crate::mp3_frames::{CD, Kind, Random};

/// One of which anything may be read at any time, `come` bytes of it at once.
fn file(bytes: Vec<u8>, come: usize) -> File {
    let mut file = File::new(bytes);
    file.come = come as u64;
    (file.jumps, file.in_order) = (Jumps::Perhaps, false);
    file
}

fn open(file: File) -> Box<dyn Demuxer> {
    open_sound(Arc::new(file)).unwrap()
}

/// Files of more than a second, with sound: of all their frames, some of MPEG
/// 1, and some that have others' first frames in the middle.
fn sounds() -> impl Iterator<Item = (&'static str, Vec<u8>, Decoded)> {
    ["no-xing.mp3", "mono.mp3", "vbr.mp3", "aac"]
        .into_iter()
        .map(|name| {
            // Files of AAC are the same but for their frames.
            let bytes = if name == "aac" {
                crate::adts::chirp().concat().repeat(2)
            } else {
                data(name).repeat(12)
            };
            let all = decode(File::new(bytes.clone())).unwrap();
            assert!(all.frames() > 4 * all.track.config.sample_rate as usize);
            (name, bytes, all)
        })
}

/// The sound's first frame, without what the encoder put before it.
#[test]
fn it_says_where_the_next_packet_is() {
    for (name, bytes, _) in sounds() {
        let len = bytes.len();
        let mut demuxer = open(file(bytes, len));
        let mut places = Vec::new();
        loop {
            let place = demuxer.place().unwrap();
            let Some(packet) = demuxer.next_sound().unwrap() else {
                break;
            };
            assert_eq!(place.0, packet.start, "{name}");
            places.push(place.1);
        }
        assert!(
            places.is_sorted_by(|before, after| before < after),
            "{name}"
        );
        assert!(places.len() > 10 && *places.last().unwrap() < len as u64);
    }
}

#[test]
fn where_it_was_before_it_finds_exactly() {
    for (name, bytes, all) in sounds() {
        let mut seeking = Seeking::new(file(bytes, 0));
        while seeking.demuxer.next_sound().unwrap().is_some() {}
        let frames = all.frames() as u64;
        for to in (0..frames).step_by(7_919).chain([1, frames - 1]) {
            seeking.assert_found(name, to, &all);
        }
    }
}

#[test]
fn what_has_come_it_goes_through_to_find_it_exactly() {
    for (name, bytes, all) in sounds() {
        let (len, frames) = (bytes.len(), all.frames() as u64);
        for to in [0, frames / 3, frames - 1, frames / 2] {
            Seeking::new(file(bytes.clone(), len)).assert_found(name, to, &all);
        }
        // As far as it has.
        let mut half = Seeking::new(file(bytes, len / 2));
        half.assert_found(name, frames / 3, &all);
        assert_eq!(half.demuxer.seek(frames - 1), Ok(Sought::About), "{name}");
        half.assert_found(name, frames / 5 * 2, &all);
    }
}

/// On the way through what has come, it isn't waited for what hasn't: that comes
/// late, or never, as it goes on elsewhere then.
#[test]
fn it_goes_no_further_than_what_has_come() {
    for (name, bytes, all) in sounds() {
        // What is near is read on to.
        let times = 400_000 / bytes.len();
        let (bytes, frames) = (bytes.repeat(times), all.frames() as u64 * times as u64);
        for less in 0..700 {
            let half = bytes.len() / 2 - less;
            let mut file = file(bytes.clone(), half);
            file.fails = Some((half as u64, ReadError::Network));
            let mut demuxer = open_sound(Arc::new(file)).unwrap();
            assert_eq!(
                demuxer.seek(frames - 1),
                Ok(Sought::About),
                "{name}, {less}"
            );
        }
    }
}

/// What it says of its sound is said once.
#[test]
fn frames_of_another_kind_are_left_out() {
    let (stereo, mono) = (data("no-xing.mp3"), data("mono.mp3"));
    let alone = decode(File::new(stereo.repeat(2))).unwrap();
    let mixed = [&stereo[..], &mono, &stereo].concat();
    let decoded = decode(File::new(mixed)).unwrap();
    assert_eq!((decoded.end, decoded.silent), (Ok(()), 0));
    assert_eq!(decoded.samples.len(), alone.samples.len());
}

/// It is told nothing of how much has come, and each byte is read once.
#[test]
fn what_has_to_come_first_it_goes_through_to_find_it_exactly() {
    for (name, bytes, all) in sounds() {
        let frames = all.frames() as u64;
        let mut seeking = Seeking::new(File::new(bytes));
        for to in [frames / 4, frames / 2, frames - 1] {
            seeking.assert_found(name, to, &all);
        }
    }
}

/// A file of `frames` after `first`, and how one tells which of them a packet
/// is.
struct Made {
    kind: Kind,
    frames: Vec<Vec<u8>>,
    bytes: Vec<u8>,
}

impl Made {
    fn new(kind: Kind, first: Vec<u8>, frames: Vec<Vec<u8>>) -> Self {
        let bytes = [first, frames.concat()].concat();
        Self {
            kind,
            frames,
            bytes,
        }
    }

    /// When frame `at` is played.
    fn start(&self, at: usize) -> i64 {
        at as i64 * self.kind.frames() as i64
    }

    fn end(&self) -> u64 {
        self.start(self.frames.len()) as u64
    }

    /// The next packet's time, and when it is played in fact.
    fn next(&self, demuxer: &mut dyn Demuxer) -> (i64, i64) {
        let packet = demuxer.next_sound().unwrap().unwrap();
        let at = self.frames.iter().position(|frame| **frame == *packet.data);
        (packet.start as i64, self.start(at.unwrap()))
    }

    /// How far off, in MPEG frames, it is at most where it is sent to by a
    /// guess, and that it reads little for one.
    fn off(&self, seeks: usize) -> f64 {
        let mut most = 0;
        for at in 1..seeks {
            let source = Arc::new(file(self.bytes.clone(), 0));
            let mut demuxer = open_sound(Arc::clone(&source) as _).unwrap();
            let to = self.end() * at as u64 / seeks as u64;
            assert_eq!(demuxer.seek(to), Ok(Sought::About));
            let (told, true_start) = self.next(&mut *demuxer);
            assert!(told <= to as i64 - 40_000, "{told}, before {to}");
            most = most.max((told - true_start).abs());
            let read = *source.read.lock().unwrap();
            assert!(read < 160 * 1024, "{read}");
        }
        most as f64 / self.kind.frames() as f64
    }
}

#[test]
fn a_guess_is_right_in_a_file_of_one_bit_rate() {
    let frames = CD.stream(&mut Random(1), 3_000, |_| 9);
    let xing = CD.xing(&frames, false, None);
    // Whose places are none.
    let mut mixed_up = CD.xing(&frames, true, None);
    mixed_up[52..152].rotate_left(50);
    let mut zeros = mixed_up.clone();
    zeros[52..152].fill(0);
    for first in [Vec::new(), xing, mixed_up, zeros] {
        let off = Made::new(CD, first, frames.clone()).off(12);
        assert!(off < 2.0, "{off}");
    }
}

/// A quiet half, and a loud one.
fn halves(random: &mut Random) -> Vec<Vec<u8>> {
    CD.stream(random, 6_000, |at| if at < 3_000 { 1 } else { 11 })
}

#[test]
fn a_guess_goes_by_what_the_file_says_of_its_places() {
    let frames = halves(&mut Random(2));
    let of = |first| Made::new(CD, first, frames.clone()).off(12);
    // By its length alone it is at 14 of 100 where it should be at 50.
    assert!(of(CD.xing(&frames, false, None)) > 1_500.0);
    // One says it in parts of 256 of its bytes: half of 82 of the quiet ones.
    // They are counted from where it is itself.
    let before = vec![0; 30_000];
    let xing = of([before.clone(), CD.xing(&frames, true, None)].concat());
    assert!(xing < 44.0, "{xing}");

    // The other one for each so many frames.
    let few: Vec<_> = frames.into_iter().skip(2_700).take(600).collect();
    let vbri = Made::new(CD, [before, CD.vbri(&few)].concat(), few).off(5);
    assert!(vbri < 11.0, "{vbri}");
}

#[test]
fn a_guess_goes_by_what_is_known_already() {
    let frames = halves(&mut Random(3));
    let xing = CD.xing(&frames, false, None);
    let made = Made::new(CD, xing, frames);
    let mut demuxer = open(file(made.bytes.clone(), 0));
    for _ in 0..3_000 {
        demuxer.next_sound().unwrap();
    }
    // What is left is of one bit rate.
    for part in [6, 8, 9] {
        let to = made.end() * part / 10;
        assert_eq!(demuxer.seek(to), Ok(Sought::About));
        let (told, true_start) = made.next(&mut *demuxer);
        assert!(
            (told - true_start).abs() < 2 * 1_152,
            "{told}, {true_start}"
        );
    }
}

#[test]
fn a_guess_is_not_taken_in_by_what_looks_like_a_frame() {
    // In all of each are starts of others: not at an even distance, so that
    // none has another one after it.
    let frames = (0..2_000_u32)
        .map(|count| {
            let mut frame = CD.frame(9, false);
            for (at, byte) in frame.iter_mut().enumerate().skip(8) {
                *byte = [0xff, 0xfb, 0x50, 0x40, 0x00][at % 5];
            }
            frame[4..8].copy_from_slice(&count.to_be_bytes());
            frame
        })
        .collect();
    let made = Made::new(CD, Vec::new(), frames);
    assert!(made.off(37) < 2.0);
}

#[test]
fn after_a_guess_a_moment_stays_where_it_was() {
    let made = Made::new(CD, Vec::new(), halves(&mut Random(4)));
    let mut demuxer = open(file(made.bytes.clone(), 0));
    let first: Vec<_> = (0..200).map(|_| made.next(&mut *demuxer)).collect();
    let to = made.end() / 2;
    assert_eq!(demuxer.seek(to), Ok(Sought::About));
    let heard: Vec<_> = (0..300).map(|_| made.next(&mut *demuxer)).collect();
    // Its times follow each other, as its frames do.
    assert_ne!(heard[0].0, heard[0].1);
    for (at, (told, found)) in heard.iter().enumerate() {
        let after = made.start(at);
        assert_eq!((told - after, found - after), heard[0]);
    }

    let back = |demuxer: &mut dyn Demuxer, times: &[(i64, i64)], sought| {
        for (told, _) in [times[60], times[150], times[90]] {
            assert_eq!(demuxer.seek(told as u64), Ok(sought));
            let next = made.next(demuxer);
            let again = times.iter().position(|time| *time == next);
            let again = again.expect("another sound at the same time");
            // From a second to two before.
            let before = (told - times[again].0) as f64 / 44_100.0;
            assert!((1.0..2.1).contains(&before) || again == 0, "{before}");
        }
    };
    back(&mut *demuxer, &heard, Sought::About);
    back(&mut *demuxer, &first, Sought::Exactly);
    back(&mut *demuxer, &heard, Sought::About);

    // It goes on from there after it went back, too.
    let last = heard[299].0;
    assert_eq!(demuxer.seek(last as u64), Ok(Sought::About));
    let next = std::iter::from_fn(|| Some(made.next(&mut *demuxer)))
        .find(|(told, _)| *told > last)
        .unwrap();
    let after = made.start(1);
    assert_eq!(next, (last + after, heard[299].1 + after));

    // Another guess is another place, but the first part stays.
    assert_eq!(demuxer.seek(made.end() / 4), Ok(Sought::About));
    back(&mut *demuxer, &first, Sought::Exactly);
}

#[test]
fn one_of_no_known_length_it_goes_through() {
    let frames = CD.stream(&mut Random(5), 1_000, |at| (at % 14) as u8 + 1);
    let made = Made::new(CD, Vec::new(), frames);
    let mut source = file(made.bytes.clone(), 0);
    source.says_len = false;
    let mut demuxer = open(source);
    assert_eq!(demuxer.sound().frames, None);
    assert_eq!(demuxer.seek(made.end() / 2), Ok(Sought::Exactly));
    let (told, true_start) = made.next(&mut *demuxer);
    assert_eq!(told, true_start);
    assert!(told < made.start(500), "{told}");
}

#[test]
fn after_the_end_there_is_nothing() {
    let frames = CD.stream(&mut Random(6), 400, |_| 9);
    let xing = CD.xing(&frames, true, None);
    let made = Made::new(CD, xing, frames);
    for come in [0, made.bytes.len()] {
        for after in [45_000, u64::MAX / 2, u64::MAX] {
            let mut demuxer = open(file(made.bytes.clone(), come));
            demuxer.seek(after.saturating_add(made.end())).unwrap();
            assert_eq!(demuxer.next_sound(), Ok(None), "{after}");
            assert_eq!(demuxer.seek(0), Ok(Sought::Exactly));
            assert_eq!(made.next(&mut *demuxer), (0, 0));
        }
    }
}

#[test]
fn files_put_into_one_are_as_long_as_all_of_them() {
    let bytes = data("vbr.mp3");
    let one = decode(File::new(bytes.clone())).unwrap().frames() as f64;
    let all = decode(File::new(bytes.repeat(10))).unwrap();
    // The first one's added sound isn't there; the others' is.
    let frames = all.frames() as f64;
    assert!((10.0..12.0).contains(&(frames / one)), "{frames}");
    let told = all.track.frames.unwrap() as f64;
    assert!(
        (0.8..1.2).contains(&(told / frames)),
        "{told}, not {frames}"
    );
}

#[test]
fn what_is_after_the_end_it_says_is_played() {
    let frames = CD.stream(&mut Random(7), 103, |_| 9);
    let xing = CD.xing(&frames[..100], true, Some((576, 1_105)));
    let made = Made::new(CD, xing, frames);
    let mut demuxer = open(File::new(made.bytes.clone()));
    let added = 576 + 529;
    assert_eq!(demuxer.sound().frames, Some(100 * 1_152 - added - 576));
    let packets: Vec<_> = std::iter::from_fn(|| demuxer.next_sound().unwrap()).collect();
    let skipped: Vec<_> = packets.iter().map(|packet| packet.skip_end).collect();
    assert_eq!(skipped[98..], [0, 576, 0, 0, 0]);
    assert_eq!(packets[102].start, 102 * 1_152 - added);

    // The same once more.
    assert_eq!(demuxer.seek(0), Ok(Sought::Exactly));
    let again: Vec<_> = std::iter::from_fn(|| demuxer.next_sound().unwrap()).collect();
    assert!(again == packets);
}

#[test]
fn a_short_one_is_as_long_as_the_frames_it_has_all_of() {
    let made = Made::new(CD, Vec::new(), CD.stream(&mut Random(12), 10, |_| 9));
    for cut in [0, 1, 200, 410] {
        let bytes = made.bytes[..made.bytes.len() - cut].to_vec();
        let count = if cut == 0 { 10 } else { 9 };
        let mut demuxer = open(File::new(bytes));
        assert_eq!(demuxer.sound().frames, Some(count * 1_152), "{cut}");
        let packets = std::iter::from_fn(|| demuxer.next_sound().unwrap());
        assert_eq!(packets.count() as u64, count, "{cut}");
    }
}

#[test]
fn what_has_come_it_goes_through_to_its_last_byte() {
    // 1,000 bytes are a second.
    let slow = Kind {
        version: 0xe3,
        rate: 2,
        mono: true,
    };
    let made = Made::new(slow, Vec::new(), slow.stream(&mut Random(13), 200, |_| 1));
    let mut demuxer = open(file(made.bytes.clone(), made.bytes.len()));
    assert_eq!(demuxer.seek(made.end() - 1), Ok(Sought::Exactly));
    let (told, true_start) = made.next(&mut *demuxer);
    assert_eq!(told, true_start);
}

#[test]
fn the_first_frame_is_near_the_start() {
    let frames = CD.stream(&mut Random(14), 20, |_| 9).concat();
    for (before, is_one) in [(60_000, true), (70_000, false)] {
        let bytes = [vec![0; before], frames.clone()].concat();
        let opened = open_sound(Arc::new(File::new(bytes)));
        assert_eq!(opened.is_ok(), is_one, "{before}");
    }
}

#[test]
fn what_the_first_frame_says_and_what_only_looks_like_it() {
    // Before it there may be a checksum.
    let checked = Kind {
        version: 0xfa,
        ..CD
    };
    let mut frames = checked.stream(&mut Random(15), 100, |_| 9);
    let mut xing = checked.xing(&frames, true, Some((576, 1_105)));
    xing[4..6].fill(0x5a);
    // Sound may be anything, and that there is some shows before it.
    let says = xing[36..190].to_vec();
    frames[50][36..190].copy_from_slice(&says);
    let made = Made::new(checked, xing, frames);
    let mut demuxer = open(File::new(made.bytes.clone()));
    let added = 576 + 529;
    assert_eq!(demuxer.sound().frames, Some(100 * 1_152 - added - 576));
    let packets = std::iter::from_fn(|| demuxer.next_sound().unwrap());
    assert_eq!(packets.count(), 100);
}

#[test]
fn what_is_no_frame_is_passed_over() {
    let mut random = Random(8);
    let frames = CD.stream(&mut random, 120, |_| 9);
    let (before, after) = frames.split_at(50);
    let mut junk: Vec<u8> = (0..5_000).map(|_| random.below(255) as u8).collect();
    // Some of other kinds; and the starts of ones that would be like the rest,
    // but that one of these comes after, or none.
    let [mono, slower] = [Kind { mono: true, ..CD }, Kind { rate: 1, ..CD }];
    junk.splice(1_000..1_000, mono.stream(&mut random, 3, |_| 9).concat());
    junk.splice(4_000..4_000, slower.stream(&mut random, 3, |_| 9).concat());
    for at in [100, 1_000 - frames[0].len(), 4_000 - frames[0].len()] {
        junk.splice(at..at + 4, frames[0][..4].iter().copied());
    }
    // The last one has none after it.
    let (after, last) = after.split_at(69);
    let after = [junk.clone(), after.concat(), junk, last.concat()];
    let bytes = [before.concat(), after.concat()].concat();
    let made = Made {
        kind: CD,
        frames,
        bytes,
    };
    let mut demuxer = open(File::new(made.bytes.clone()));
    for at in 0..120 {
        assert_eq!(made.next(&mut *demuxer), (made.start(at), made.start(at)));
    }
    assert_eq!(demuxer.next_sound(), Ok(None));
}

#[test]
fn a_count_of_none_is_no_count() {
    let frames = CD.stream(&mut Random(9), 200, |_| 9);
    let mut xing = CD.xing(&frames, false, None);
    xing[44..48].fill(0);
    let made = Made::new(CD, xing, frames);
    let told = open(File::new(made.bytes.clone())).sound().frames.unwrap();
    assert!(told.abs_diff(made.end()) <= 1_152, "{told}");
}

#[test]
fn a_look_ahead_for_the_length_reads_the_file_in_order() {
    // As many as are looked at but for one, each as long as there are, and then
    // something else for as far as that is looked into.
    let mut random = Random(10);
    let kind = Kind { rate: 2, ..CD };
    let frames = kind.stream(&mut random, 15, |_| 14);
    let rest = (0..30_000).map(|_| random.below(255) as u8).collect();
    let bytes = [frames.concat(), rest].concat();
    let made = Made {
        kind,
        frames,
        bytes,
    };
    let mut demuxer = open(File::new(made.bytes.clone()));
    assert_eq!(demuxer.sound().frames, Some(made.end()));
    for at in 0..15 {
        assert_eq!(made.next(&mut *demuxer).0, made.start(at));
    }
    assert_eq!(demuxer.next_sound(), Ok(None));
}
