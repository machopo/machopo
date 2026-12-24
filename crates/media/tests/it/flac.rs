//! FLAC files, which say little of where a moment is.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use media::{AudioCodec, DataSource, Demuxer, Error, Jumps, ReadError, Sought};

use crate::files::{Decoded, File, Seeking, Sound, data, decode, jumps_if, open_sound};

/// How many samples a frame has.
const BLOCK: usize = 4_096;

fn crc(bytes: &[u8], bits: u32, polynomial: u32) -> u32 {
    let mut crc = 0;
    for byte in bytes {
        crc ^= u32::from(*byte) << (bits - 8);
        for _ in 0..8 {
            let out = crc >> (bits - 1) & 1;
            crc = ((crc << 1) ^ (out * polynomial)) & ((1 << bits) - 1);
        }
    }
    crc
}

/// Frame `number`, of `samples` as they are.
pub(crate) fn frame(number: u32, samples: &[i16]) -> Vec<u8> {
    // Of as many as follow, at the rate of the file, in one channel, of 16 bits.
    let mut frame = vec![0xff, 0xf8, 0x70, 0x08];
    // As UTF-8 has one.
    frame.extend(char::from_u32(number).unwrap().to_string().bytes());
    frame.extend((samples.len() as u16 - 1).to_be_bytes());
    frame.push(crc(&frame, 8, 0x07) as u8);
    // They follow one by one.
    frame.push(0x02);
    frame.extend(samples.iter().flat_map(|sample| sample.to_be_bytes()));
    let check = crc(&frame, 16, 0x8005) as u16;
    frame.extend(check.to_be_bytes());
    frame
}

/// What is to become of the places of a file's frames.
type Change<'a> = &'a dyn Fn(&mut Vec<u64>);

/// A file whose samples are 0, 1, 2... of 32,768, of `count` of them, and says
/// it has `says`. `table` changes the places of its frames for the table of
/// those, if it is to have one.
pub(crate) fn counting(count: usize, says: u64, table: Option<Change>) -> Vec<u8> {
    let samples: Vec<i16> = (0..count).map(|at| at as i16).collect();
    let frames: Vec<_> = (0..).zip(samples.chunks(BLOCK)).collect();
    let frames: Vec<_> = frames
        .iter()
        .map(|(at, samples)| frame(*at, samples))
        .collect();

    let mut info = Vec::new();
    info.extend([BLOCK as u16; 2].iter().flat_map(|size| size.to_be_bytes()));
    info.extend([0; 6]);
    // The rate, 1 channel, 16 bits, and how many samples.
    let rest = 44_100_u64 << 44 | 15 << 36 | says;
    info.extend(rest.to_be_bytes());
    info.extend([0; 16]);

    let last = if table.is_none() { 0x80 } else { 0 };
    let mut file = b"fLaC".to_vec();
    file.extend([last, 0, 0, info.len() as u8]);
    file.extend(info);
    if let Some(change) = table {
        let mut places = vec![0];
        for frame in &frames {
            places.push(places.last().unwrap() + frame.len() as u64);
        }
        places.pop();
        change(&mut places);
        let mut points = Vec::new();
        for (at, place) in places.iter().enumerate().step_by(10) {
            points.extend(((at * BLOCK) as u64).to_be_bytes());
            points.extend(place.to_be_bytes());
            points.extend((BLOCK as u16).to_be_bytes());
        }
        file.extend(((0x83 << 24) | points.len() as u32).to_be_bytes());
        file.extend(points);
    }
    file.extend(frames.concat());
    file
}

/// One of which any part may be asked for.
fn jumps(bytes: Vec<u8>) -> File {
    let mut file = File::new(bytes);
    (file.jumps, file.in_order) = (Jumps::Yes, false);
    file
}

fn assert_counts(what: &str, decoded: &Decoded, count: usize) {
    assert_eq!(decoded.end, Ok(()), "{what}");
    assert_eq!((decoded.frames(), decoded.silent), (count, 0), "{what}");
    for (at, sample) in decoded.samples.iter().enumerate() {
        assert_eq!(*sample, f32::from(at as i16) / 32_768.0, "{what}, {at}");
    }
}

/// The tones of the files, before they are rounded.
fn tone(hertz: f64, volume: f64, rate: f64, at: usize) -> f64 {
    let turns = hertz * at as f64 / rate;
    volume / 8.0 * (std::f64::consts::TAU * turns).sin()
}

#[test]
fn it_is_what_was_made_to_it() {
    let decoded = decode(File::new(data("stereo.flac"))).unwrap();
    let track = &decoded.track;
    assert_eq!(track.config.codec, AudioCodec::Flac);
    assert_eq!(
        (track.config.sample_rate, track.config.channels),
        (22_050, 2)
    );
    assert_eq!((track.frames, decoded.frames()), (Some(8_820), 8_820));
    assert_eq!((decoded.end, decoded.silent), (Ok(()), 0));
    for (at, samples) in decoded.samples.as_chunks::<2>().0.iter().enumerate() {
        for (sample, hertz, volume) in [(samples[0], 440.0, 0.8), (samples[1], 1_000.0, 0.4)] {
            let off = f64::from(sample) - tone(hertz, volume, 22_050.0, at);
            assert!(off.abs() < 2.0 / 32_768.0, "{hertz} Hz, {at}: {off}");
        }
    }
}

#[test]
fn its_channels_are_in_the_order_of_all_files() {
    let decoded = decode(File::new(data("surround.flac"))).unwrap();
    assert_eq!(decoded.track.config.channels, 6);
    for (at, samples) in decoded.samples.as_chunks::<6>().0.iter().enumerate() {
        for (sample, hertz) in samples
            .iter()
            .zip([500.0, 700.0, 300.0, 100.0, 1_100.0, 1_300.0])
        {
            let off = f64::from(*sample) - tone(hertz, 1.0, 48_000.0, at);
            assert!(off.abs() < 2.0 / 32_768.0, "{hertz} Hz, {at}: {off}");
        }
    }
}

#[test]
fn it_is_read_in_order_however_it_comes() {
    let count = 10 * BLOCK + 77;
    for (what, says) in [
        ("as it is", count as u64),
        ("one that doesn't say its length", 0),
    ] {
        for piece in [usize::MAX, 4_097, 7] {
            let mut file = File::new(counting(count, says, None));
            file.piece = piece;
            let decoded = decode(file).unwrap();
            assert_eq!(decoded.track.frames, (says != 0).then_some(says), "{what}");
            assert_counts(what, &decoded, count);
        }
    }
}

const MOMENTS: [u64; 9] = [
    200_000, 0, 399_999, 1, 123_456, 4_096, 380_000, 4_095, 350_000,
];
const COUNT: usize = 400_000;

#[test]
fn any_moment_is_found() {
    let bytes = counting(COUNT, COUNT as u64, None);
    let all = decode(File::new(bytes.clone())).unwrap();
    assert_counts("all", &all, COUNT);
    for (can_jump, says_len, says) in [
        (true, true, COUNT as u64),
        (true, true, 0),
        (true, false, COUNT as u64),
        (false, true, COUNT as u64),
        (false, false, 0),
    ] {
        let what = format!("{can_jump}, {says_len}, {says}");
        let mut file = jumps(counting(COUNT, says, None));
        (file.jumps, file.says_len) = (jumps_if(can_jump), says_len);
        let mut seeking = Seeking::new(file);
        for to in MOMENTS {
            seeking.assert_found(&what, to, &all);
        }
        for after in [COUNT as u64 + 20_000, 1 << 40, u64::MAX] {
            assert_eq!(seeking.demuxer.seek(after), Ok(Sought::Exactly), "{what}");
            let mut rest = 0;
            while let Some(packet) = seeking.demuxer.next_sound().unwrap() {
                assert!(packet.start < COUNT as u64);
                rest += 1;
            }
            // Of the last second at most.
            assert!(rest <= 12, "{what}, {after}: {rest}");
        }
        seeking.assert_found(&what, 5_000, &all);
    }
}

/// Which is found without a look anywhere else: it starts where the file says.
#[test]
fn any_moment_of_a_short_one_is_found() {
    let bytes = counting(5_000, 5_000, None);
    for (what, bytes) in [("counting", bytes), ("a tone", data("stereo.flac"))] {
        let all = decode(File::new(bytes.clone())).unwrap();
        let mut seeking = Seeking::new(jumps(bytes));
        for to in [0, 4_999, 0, 0, 4_096, 1] {
            seeking.assert_found(what, to, &all);
            while seeking.demuxer.next_sound().unwrap().is_some() {}
        }
    }
}

/// One that says where it ends, and that any part of it can be asked for, only
/// once `1` does.
struct Later(File, AtomicBool);

impl DataSource for Later {
    fn read(&self, position: u64, buffer: &mut [u8]) -> Result<usize, ReadError> {
        self.0.read(position, buffer)
    }

    fn available(&self, position: u64) -> u64 {
        position
    }

    fn byte_len(&self) -> Option<u64> {
        self.0.byte_len().filter(|_| self.1.load(Ordering::Relaxed))
    }

    fn can_jump(&self) -> Jumps {
        self.0.jumps
    }

    fn interrupt(&self, _: bool) {}

    fn abort(&self) {}
}

/// A long file that was opened, and what tells how much of it was read since
/// that was asked last.
struct Long {
    demuxer: Box<dyn Demuxer>,
    source: Arc<Later>,
}

impl Long {
    fn new(bytes: Vec<u8>, can_jump: Jumps, says_len: bool) -> Self {
        let mut file = jumps(bytes);
        file.jumps = can_jump;
        let source = Arc::new(Later(file, AtomicBool::new(says_len)));
        let demuxer = open_sound(Arc::clone(&source) as _).unwrap();
        Self { demuxer, source }
    }

    /// How many bytes it reads for `to`, and how often the file's start.
    fn read_for(&mut self, to: u64) -> (u64, u32) {
        let file = &self.source.0;
        (*file.read.lock().unwrap(), *file.starts.lock().unwrap()) = (0, 0);
        self.demuxer.seek(to).unwrap();
        let packet = self.demuxer.next_sound().unwrap().unwrap();
        assert!(packet.start <= to);
        (*file.read.lock().unwrap(), *file.starts.lock().unwrap())
    }
}

const LONG: usize = 3_000_000;

#[test]
fn it_reads_little_for_a_moment_where_it_can_jump() {
    let bytes = counting(LONG, LONG as u64, None);
    let little = bytes.len() as u64 / 8;
    let mut long = Long::new(bytes, Jumps::Yes, true);
    for (to, starts) in [
        (2_000_000, 0),
        (LONG as u64 - 1, 0),
        // Back, it opens the file again.
        (1_500_000, 1),
        (1_000_000, 1),
        (2_500_000, 0),
    ] {
        let read = long.read_for(to);
        assert!(read.0 < little && read.1 == starts, "{to}: {read:?}");
    }

    // What was interrupted isn't of a file in which nothing is found.
    for after in [0, 1, 2, 5_u64] {
        *long.source.0.interrupted_after.lock().unwrap() = Some(after as _);
        let error = Err(Error::Read(ReadError::Interrupted));
        assert_eq!(long.demuxer.seek(2_800_000), error);
        *long.source.0.interrupted_after.lock().unwrap() = None;
        let read = long.read_for(2_600_000 + after * 20_000);
        assert!(read.0 < little && read.1 == 0, "{after}: {read:?}");
    }
    // Nor what was as it read on.
    *long.source.0.interrupted_after.lock().unwrap() = Some(0);
    while long.demuxer.next_sound().is_ok() {}
    *long.source.0.interrupted_after.lock().unwrap() = None;
    let read = long.read_for(2_900_000);
    assert!(read.0 < little && read.1 == 0, "{read:?}");
}

#[test]
fn it_reads_all_that_is_before_a_moment_where_it_can_not_find_it() {
    let bytes = counting(LONG, LONG as u64, None);
    let len = bytes.len() as u64;
    for (can_jump, says_len) in [
        (Jumps::No, true),
        // Many places for one moment, for each of which all may come again.
        (Jumps::Perhaps, true),
        (Jumps::Yes, false),
    ] {
        let mut long = Long::new(bytes.clone(), can_jump, says_len);
        let (read, _) = long.read_for(2_000_000);
        assert!((len / 2..len * 3 / 4).contains(&read), "{read} of {len}");
        // Only until it is known where the file ends.
        long.source.1.store(true, Ordering::Relaxed);
        let (read, _) = long.read_for(1_500_000);
        assert_eq!(read < len / 8, can_jump == Jumps::Yes, "{read} of {len}");
    }
    // Its table is wrong, which is found out once.
    let bytes = counting(LONG, LONG as u64, Some(&|places| places.fill(1 << 40)));
    let mut long = Long::new(bytes, Jumps::Yes, true);
    let (read, _) = long.read_for(1_000_000);
    assert!(read > len / 4, "{read} of {len}");
    let (read, starts) = long.read_for(1_200_000);
    assert!(read < len / 8 && starts == 0, "{read} of {len}");
}

#[test]
fn it_goes_on_from_where_it_is_if_it_can_not_jump() {
    let bytes = counting(COUNT, COUNT as u64, None);
    let len = bytes.len() as u64;
    let mut file = jumps(bytes);
    file.jumps = Jumps::No;
    let source = Arc::new(file);
    let mut demuxer = open_sound(Arc::clone(&source) as _).unwrap();
    for to in (0..COUNT as u64).step_by(20_000) {
        demuxer.seek(to).unwrap();
        let packet = demuxer.next_sound().unwrap().unwrap();
        assert!(packet.start <= to);
    }
    // Only as it was opened again for the second, which is right after the
    // first.
    let read = *source.read.lock().unwrap();
    assert!(read < len * 5 / 4, "{read} of {len}");
}

#[test]
fn a_table_of_its_places_may_be_wrong() {
    let all = decode(File::new(counting(COUNT, COUNT as u64, None))).unwrap();
    let changes: [(&str, Change); 7] = [
        ("right", &|_| {}),
        ("zeros", &|places| places.fill(0)),
        ("after the end", &|places| places.fill(1 << 40)),
        ("the largest", &|places| places.fill(u64::MAX)),
        ("backwards", &|places| places.reverse()),
        ("too early", &|places| places.rotate_right(20)),
        ("too late", &|places| places.rotate_left(20)),
    ];
    for (what, change) in changes {
        let bytes = counting(COUNT, COUNT as u64, Some(change));
        assert_counts(what, &decode(File::new(bytes.clone())).unwrap(), COUNT);
        let mut seeking = Seeking::new(jumps(bytes));
        for to in MOMENTS {
            seeking.assert_found(what, to, &all);
        }
    }
}

#[test]
fn one_that_is_shorter_than_it_says_ends_there() {
    let says = 2 * COUNT as u64;
    let all = decode(File::new(counting(COUNT, says, None))).unwrap();
    assert_eq!(all.track.frames, Some(says));
    assert_counts("all", &all, COUNT);
    for can_jump in [true, false] {
        let mut file = jumps(counting(COUNT, says, None));
        file.jumps = jumps_if(can_jump);
        let mut seeking = Seeking::new(file);
        for to in [says, says - 1, COUNT as u64 + 100_000] {
            assert_eq!(seeking.demuxer.seek(to), Ok(Sought::Exactly));
            assert_eq!(seeking.demuxer.next_sound().unwrap(), None, "{to}");
            seeking.assert_found("after its end", 100_000, &all);
        }
    }
}

#[test]
fn one_of_no_sound_is_none() {
    let whole = counting(COUNT, COUNT as u64, None);
    for len in [4, 8, 41, 42] {
        let result = decode(File::new(whole[..len].to_vec()));
        assert_eq!(result.err(), Some(Error::NotSupported), "{len} bytes");
    }
}
