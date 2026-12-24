//! Ogg files, whose pages say when they end.

use std::sync::Arc;

use media::{AudioCodec, Error, Jumps, Sought};

use crate::files::{Decoded, File, Seeking, Sound, data, decode, jumps_if, open_sound};

const FIRST: u8 = 2;
const LAST: u8 = 4;

#[derive(Clone)]
pub(crate) struct Page {
    flags: u8,
    /// How many frames there are by its end.
    end: i64,
    stream: u32,
    number: u32,
    /// How long the parts of its packets are.
    parts: Vec<u8>,
    pub(crate) body: Vec<u8>,
}

impl Page {
    fn bytes(&self) -> Vec<u8> {
        let mut page = b"OggS\0".to_vec();
        page.push(self.flags);
        page.extend(self.end.to_le_bytes());
        page.extend(self.stream.to_le_bytes());
        page.extend(self.number.to_le_bytes());
        page.extend([0; 4]);
        page.push(self.parts.len() as u8);
        page.extend(&self.parts);
        page.extend(&self.body);
        let mut crc = 0_u32;
        for byte in &page {
            crc ^= u32::from(*byte) << 24;
            for _ in 0..8 {
                crc = (crc << 1) ^ ((crc >> 31) * 0x04c1_1db7);
            }
        }
        page[22..26].copy_from_slice(&crc.to_le_bytes());
        page
    }

    /// One of a stream that nobody knows, which is as long as one can be.
    fn other(number: u32) -> Self {
        Self {
            flags: 0,
            end: 0,
            stream: 77,
            number,
            parts: vec![255; 255],
            body: (0..255 * 255).map(|at| at as u8).collect(),
        }
    }
}

pub(crate) fn pages(mut bytes: &[u8]) -> Vec<Page> {
    let mut pages = Vec::new();
    while !bytes.is_empty() {
        let four = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let parts = bytes[27..27 + usize::from(bytes[26])].to_vec();
        let body = 27 + parts.len();
        let end = body + parts.iter().copied().map(usize::from).sum::<usize>();
        let page = Page {
            flags: bytes[5],
            end: i64::from(four(10)) << 32 | i64::from(four(6)),
            stream: four(14),
            number: four(18),
            parts,
            body: bytes[body..end].to_vec(),
        };
        assert_eq!(page.bytes(), bytes[..end]);
        pages.push(page);
        bytes = &bytes[end..];
    }
    pages
}

pub(crate) fn file(pages: &[Page]) -> Vec<u8> {
    pages.iter().flat_map(Page::bytes).collect()
}

/// One of which any part may be asked for.
fn jumps(bytes: Vec<u8>) -> File {
    let mut file = File::new(bytes);
    (file.jumps, file.in_order) = (Jumps::Yes, false);
    file
}

/// A tone that rises for five seconds.
fn chirp() -> (Vec<Page>, Decoded) {
    let bytes = data("chirp.oga");
    let all = decode(File::new(bytes.clone())).unwrap();
    assert_eq!(
        (all.end, all.silent, all.frames()),
        (Ok(()), 0, FRAMES as usize)
    );
    (pages(&bytes), all)
}

/// `pages` with so much between them that where a moment is has to be looked
/// for.
fn beside(pages: &[Page]) -> Vec<Page> {
    let mut beside = pages[..3].to_vec();
    for (number, page) in (0..).zip(&pages[3..]) {
        beside.extend([Page::other(number), page.clone()]);
    }
    beside
}

/// One of a megabyte and more, of 110,250 frames.
pub(crate) fn long() -> Vec<u8> {
    file(&beside(&pages(&data("chirp.oga"))))
}

/// As many frames, a second to a page.
fn of_long_pages() -> Vec<u8> {
    let pages = pages(&data("chirp.oga"));
    let mut long = pages[..3].to_vec();
    for (number, pages) in (3..).zip(pages[3..].chunks(5)) {
        let last = pages.last().unwrap();
        long.push(Page {
            flags: last.flags & LAST,
            end: last.end,
            stream: last.stream,
            number,
            parts: pages.iter().flat_map(|page| page.parts.clone()).collect(),
            body: pages.iter().flat_map(|page| page.body.clone()).collect(),
        });
    }
    file(&beside(&long))
}

const FRAMES: u64 = 110_250;
const MOMENTS: [u64; 8] = [50_000, 0, FRAMES - 1, 1, 30_000, 100_000, 577, 85_000];

#[test]
fn vorbis_sounds_as_what_was_made_to_it() {
    let lossless = decode(File::new(data("stereo.flac"))).unwrap();
    for (can_jump, frames) in [(false, None), (true, Some(8_820))] {
        let mut file = File::new(data("stereo.oga"));
        (file.jumps, file.in_order) = (jumps_if(can_jump), !can_jump);
        let decoded = decode(file).unwrap();
        let track = &decoded.track;
        assert_eq!(track.config.codec, AudioCodec::Vorbis);
        assert_eq!(
            (track.config.sample_rate, track.config.channels),
            (22_050, 2)
        );
        // Its last page has to be read for that.
        assert_eq!(track.frames, frames);
        assert_eq!((decoded.end, decoded.silent), (Ok(()), 0));
        assert_eq!(decoded.frames(), lossless.frames());
        for (at, (sample, was)) in decoded.samples.iter().zip(&lossless.samples).enumerate() {
            assert!((sample - was).abs() < 0.02, "{at}: {sample} for {was}");
        }
    }
}

#[test]
fn flac_in_it_is_the_same_as_alone() {
    let alone = decode(File::new(data("stereo.flac"))).unwrap();
    let decoded = decode(File::new(data("stereo-flac.oga"))).unwrap();
    assert_eq!(decoded.track.config.codec, AudioCodec::Flac);
    assert_eq!((decoded.end, decoded.silent), (Ok(()), 0));
    assert!(decoded.samples == alone.samples);
}

/// Vorbis has them in an order of its own, and says of some two what they have
/// in common.
#[test]
fn channels_sound_as_what_was_made_to_them() {
    let lossless = decode(File::new(data("surround.flac"))).unwrap();
    let decoded = decode(File::new(data("surround.oga"))).unwrap();
    assert_eq!(decoded.track.config.channels, 6);
    assert_eq!(decoded.frames(), lossless.frames());
    // Each has a tone of its own, which is 0.125 loud.
    for (at, (sample, was)) in decoded.samples.iter().zip(&lossless.samples).enumerate() {
        assert!((sample - was).abs() < 0.07, "{at}: {sample} for {was}");
    }
}

#[test]
fn any_moment_is_found() {
    let (pages, all) = chirp();
    let small = file(&pages);
    let beside = file(&beside(&pages));
    for (name, bytes) in [("small", small), ("beside another", beside)] {
        for (can_jump, says_len) in [(true, true), (true, false), (false, true)] {
            let what = format!("{name}, {can_jump}, {says_len}");
            let mut file = jumps(bytes.clone());
            (file.jumps, file.says_len) = (jumps_if(can_jump), says_len);
            let mut seeking = Seeking::new(file);
            for to in MOMENTS {
                seeking.assert_found(&what, to, &all);
            }
            for after in [FRAMES + 20_000, 1 << 40, u64::MAX] {
                assert_eq!(seeking.demuxer.seek(after), Ok(Sought::Exactly), "{what}");
                while let Some(packet) = seeking.demuxer.next_sound().unwrap() {
                    assert!(packet.start <= FRAMES, "{what}");
                }
            }
            seeking.assert_found(&what, 5_000, &all);
        }
    }
}

/// What someone kept of a radio station, say.
#[test]
fn one_that_was_cut_out_of_another_starts_at_0() {
    let (mut pages, all) = chirp();
    for page in &mut pages {
        if page.end > 0 {
            page.end += 1 << 33;
        }
    }
    let bytes = file(&pages);
    for (can_jump, frames) in [(true, Some(FRAMES)), (false, None)] {
        let mut file = jumps(bytes.clone());
        file.jumps = jumps_if(can_jump);
        let mut seeking = Seeking::new(file);
        assert_eq!(seeking.demuxer.sound().frames, frames);
        for to in MOMENTS {
            seeking.assert_found("cut", to, &all);
        }
    }
}

#[test]
fn of_two_tracks_it_has_the_first() {
    let (first, all) = chirp();
    let mut second = pages(&data("stereo.oga"));
    for page in &mut second {
        page.stream = 5;
    }
    // Each says what it is before there is anything else; then they alternate.
    let mut both = [&first[..], &second].concat();
    both.sort_by_key(|page| (page.end > 0, page.flags & FIRST == 0, page.number));
    let mut seeking = Seeking::new(jumps(file(&both)));
    assert_eq!(seeking.demuxer.sound().config, all.track.config);
    for to in MOMENTS {
        seeking.assert_found("two", to, &all);
    }
}

/// As a radio station has them: a file for each song.
#[test]
fn of_files_in_a_row_it_has_the_first() {
    let (pages, all) = chirp();
    let mut second = pages.clone();
    for page in &mut second {
        page.stream = 5;
    }
    let bytes = file(&[pages, second].concat());
    let decoded = decode(File::new(bytes.clone())).unwrap();
    assert_eq!((decoded.end, decoded.silent), (Ok(()), 0));
    assert!(decoded.samples == all.samples);
    for can_jump in [true, false] {
        let mut file = jumps(bytes.clone());
        file.jumps = jumps_if(can_jump);
        let mut seeking = Seeking::new(file);
        for _ in 0..2 {
            while seeking.demuxer.next_sound().unwrap().is_some() {}
            assert_eq!(seeking.demuxer.next_sound(), Ok(None));
            for to in MOMENTS {
                seeking.assert_found("in a row", to, &all);
            }
        }
    }
}

/// Symphonia leaves out a page that it didn't get all of.
#[test]
fn a_page_in_which_it_was_interrupted_is_played() {
    let bytes = of_long_pages();
    let all = decode(File::new(bytes.clone())).unwrap();
    assert_eq!((all.frames() as u64, all.silent), (FRAMES, 0));
    let mut interrupted = 0;
    loop {
        let mut file = File::new(bytes.clone());
        (file.piece, file.in_order) = (500, false);
        let file = Arc::new(file);
        let mut seeking = Seeking::of(Arc::clone(&file));
        // In the second page, which is read for that.
        seeking.demuxer.seek(40_000).unwrap();
        *file.interrupted_after.lock().unwrap() = Some(interrupted);
        let packet = seeking.demuxer.next_sound();
        *file.interrupted_after.lock().unwrap() = None;
        seeking.assert_found(&format!("after {interrupted}"), 42_000, &all);
        if packet.is_ok() {
            break;
        }
        interrupted += 1;
    }
    assert!(interrupted > 3, "{interrupted}");
}

/// What comes after it may never end.
#[test]
fn of_files_in_a_row_it_reads_no_more_than_the_first() {
    let pages = beside(&chirp().0);
    let mut second = pages.clone();
    for page in &mut second {
        page.stream = 5;
    }
    let first = file(&pages).len() as u64;
    let source = Arc::new(File::new(file(&[pages, second].concat())));
    let mut demuxer = open_sound(Arc::clone(&source) as _).unwrap();
    while demuxer.next_sound().unwrap().is_some() {}
    let read = *source.read.lock().unwrap();
    assert!(
        (first..first + 128 * 1024).contains(&read),
        "{read}, {first}"
    );
}

#[test]
fn one_without_its_last_page_ends_where_it_does() {
    let (mut pages, all) = chirp();
    let last = pages.pop().unwrap();
    assert_ne!(last.flags & LAST, 0);
    let cut = decode(File::new(file(&pages))).unwrap();
    assert_eq!((cut.end, cut.silent), (Ok(()), 0));
    assert!(cut.frames() > 90_000);
    assert!(cut.samples == all.samples[..cut.samples.len()]);
}

#[test]
fn what_it_has_may_be_nothing_that_is_played() {
    let (pages, _) = chirp();
    // Nine channels, each on its own.
    let mut nine = pages[0].clone();
    nine.body = b"OpusHead\x01\x09\x38\x01\x80\xbb\0\0\0\0\xff\x09\0".to_vec();
    nine.body.extend(0..9);
    nine.parts = vec![nine.body.len() as u8];
    let mut tags = pages[1].clone();
    tags.body = b"OpusTags\0\0\0\0\0\0\0\0".to_vec();
    tags.parts = vec![tags.body.len() as u8];
    let mut sound = pages[3].clone();
    sound.body = vec![0xfc; 100];
    sound.parts = vec![100];
    for (what, pages) in [
        ("another stream", vec![Page::other(0)]),
        ("only the first page", pages[..1].to_vec()),
        ("nine channels", vec![nine, tags, sound]),
    ] {
        for can_jump in [true, false] {
            let mut file = jumps(file(&pages));
            file.jumps = jumps_if(can_jump);
            assert_eq!(decode(file).err(), Some(Error::NotSupported), "{what}");
        }
    }
}

/// How many bytes are read for `to`, once all of the file was gone through.
fn read_for(bytes: Vec<u8>, to: u64) -> u64 {
    let source = Arc::new(jumps(bytes));
    let mut demuxer = open_sound(Arc::clone(&source) as _).unwrap();
    while demuxer.next_sound().unwrap().is_some() {}
    let before = *source.read.lock().unwrap();
    demuxer.seek(to).unwrap();
    let packet = demuxer.next_sound().unwrap().unwrap();
    // Of the last second, all of it.
    let from = to.min(FRAMES - 22_050) - 20_000;
    assert!((from..=to).contains(&packet.start), "{}", packet.start);
    *source.read.lock().unwrap() - before
}

#[test]
fn it_reads_little_for_a_moment_where_it_can_jump() {
    let (pages, _) = chirp();
    let pages = beside(&pages);
    let mut cut = pages.clone();
    for page in &mut cut {
        if page.end > 0 {
            page.end += 1 << 33;
        }
    }
    let mut second = pages.clone();
    for page in &mut second {
        page.stream = 5;
    }
    // Of which it has to find out again where the first ends.
    let in_a_row = [&pages[..], &second].concat();
    let mut two = in_a_row.clone();
    two.sort_by_key(|page| (page.end > 0, page.flags & FIRST == 0, page.number));
    for (what, pages) in [
        ("one", pages),
        ("cut", cut),
        ("in a row", in_a_row),
        ("two tracks", two),
    ] {
        let bytes = file(&pages);
        let len = bytes.len() as u64;
        for to in [60_000, FRAMES - 1] {
            let read = read_for(bytes.clone(), to);
            assert!(read < len / 4, "{what}, {to}: {read} of {len}");
        }
    }
}
