//! What each video of H.264 is decoded to is what FFmpeg decodes it to.

use std::collections::HashSet;

use media_base::h264::{ParameterSets, Sps, length_bytes, to_annex_b};
use media_platform::{Error, H264Decoder, VideoFrame};

use crate::bad_data::{Random, broken};
use crate::clip;

/// As many as any of these has.
const MOST_PIXELS: u32 = 1_024 * 1_024;

/// A video: what is known of it, and a packet for each picture, the first with that.
struct Clip {
    sps: Sps,
    packets: Vec<Vec<u8>>,
}

impl Clip {
    fn new(file: &[u8]) -> Self {
        let len = u32::from_le_bytes(file[12..16].try_into().unwrap()) as usize;
        let record = &file[20..20 + len];
        let sets = ParameterSets::of_record(record).unwrap();
        let sps = Sps::read(sets.sps[0]).unwrap();
        let mut packets: Vec<_> = clip::packets(file)
            .iter()
            .map(|packet| to_annex_b(packet, length_bytes(record)))
            .collect();
        packets[0].splice(0..0, sets.to_annex_b());
        Self { sps, packets }
    }

    fn decoder(&self, threads: u32) -> H264Decoder {
        let size = self.sps.coded_size;
        H264Decoder::new((size.width, size.height), MOST_PIXELS, threads).unwrap()
    }

    /// What is seen of `frame`.
    fn seen(&self, frame: &VideoFrame) -> Vec<u8> {
        let (coded, visible) = (self.sps.coded_size, self.sps.visible_rect);
        assert_eq!((frame.width(), frame.height()), (coded.width, coded.height));
        let mut seen = Vec::new();
        for (plane, part) in frame.planes().into_iter().zip([1, 2, 2]) {
            let of = |pixels: u32| pixels as usize / part;
            assert_eq!(plane.len(), of(coded.width) * of(coded.height));
            let (left, top) = (of(visible.x as u32), of(visible.y as u32));
            let rows = plane.chunks(of(coded.width)).skip(top);
            for row in rows.take(of(visible.height)) {
                seen.extend(&row[left..][..of(visible.width)]);
            }
        }
        seen
    }
}

macro_rules! clip {
    ($name:literal) => {
        Clip::new(include_bytes!(concat!(
            "../../../media_ffmpeg/tests/samples/",
            $name,
            ".packets"
        )))
    };
}

/// How many pictures the clip `name` has, and their hash, as `ffmpeg` decodes them.
fn expected(name: &str) -> (usize, u64) {
    let lines = include_str!("../../../media_ffmpeg/tests/samples/expected.txt").lines();
    let mut lines = lines.map(|line| line.split(' ').collect::<Vec<_>>());
    let line = lines.find(|line| line[0] == name).unwrap();
    (
        line[1].parse().unwrap(),
        u64::from_str_radix(line[2], 16).unwrap(),
    )
}

/// FNV-1a 64.
fn hash(bytes: impl IntoIterator<Item = u8>) -> u64 {
    bytes.into_iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
    })
}

/// What there is without another packet.
fn receive(decoder: &mut H264Decoder) -> Result<Vec<VideoFrame>, Error> {
    let mut frames = Vec::new();
    while let Some(frame) = decoder.receive()? {
        frames.push(frame);
    }
    Ok(frames)
}

/// What comes of `packets`, though more may follow. Their times are from `first` on.
fn decode_some(
    decoder: &mut H264Decoder,
    first: i64,
    packets: &[Vec<u8>],
) -> Result<Vec<VideoFrame>, Error> {
    let mut frames = Vec::new();
    for (time, packet) in (first..).zip(packets) {
        frames.extend(receive(decoder)?);
        decoder.send(packet, time)?;
    }
    frames.extend(receive(decoder)?);
    Ok(frames)
}

/// All of a video.
fn decode(decoder: &mut H264Decoder, packets: &[Vec<u8>]) -> Result<Vec<VideoFrame>, Error> {
    let mut frames = decode_some(decoder, 0, packets)?;
    decoder.finish()?;
    frames.extend(receive(decoder)?);
    Ok(frames)
}

/// The format has every decoder make the same of it, to the byte.
#[test]
fn it_is_as_ffmpeg_decodes_it() {
    for (name, clip) in [
        ("h264", clip!("h264")),
        ("h264_colors", clip!("h264_colors")),
        ("h264_cropped", clip!("h264_cropped")),
        ("h264_full_range", clip!("h264_full_range")),
        ("h264_grays", clip!("h264_grays")),
        ("h264_interlaced", clip!("h264_interlaced")),
        ("h264_large", clip!("h264_large")),
    ] {
        let (count, expected) = expected(name);
        for threads in [1, 3] {
            let mut decoder = clip.decoder(threads);
            let frames = decode(&mut decoder, &clip.packets).unwrap();
            assert_eq!(frames.len(), count, "{name}, {threads} threads");
            let seen = frames.iter().flat_map(|frame| clip.seen(frame));
            assert_eq!(hash(seen), expected, "{name}, {threads} threads");
            let mut times: Vec<_> = frames.iter().map(VideoFrame::time).collect();
            times.sort_unstable();
            assert!(
                times.iter().copied().eq(0..count as i64),
                "{name}: {times:?}"
            );
        }
    }
}

/// Each picture comes with the number of its own packet: here each is of one gray, that
/// its packet's place says.
#[test]
fn a_picture_has_the_time_of_its_packet() {
    let clip = clip!("h264_grays");
    for frame in decode(&mut clip.decoder(1), &clip.packets).unwrap() {
        let gray = 30 + 8 * frame.time() as u8;
        let [y, u, v] = frame.planes();
        assert!(y.iter().all(|byte| byte.abs_diff(gray) <= 1), "{gray}");
        assert!(u.iter().chain(v).all(|byte| byte.abs_diff(128) <= 1));
    }
}

/// It holds back only those that others have yet to come before.
#[test]
fn pictures_come_as_soon_as_they_can() {
    for (clip, most) in [(clip!("h264_grays"), 0), (clip!("h264_large"), 2)] {
        for threads in [1, 3] {
            let mut decoder = clip.decoder(threads);
            let (mut sent, mut came, mut held) = (0, 0, 0);
            for packet in &clip.packets {
                decoder.send(packet, 0).unwrap();
                sent += 1;
                came += receive(&mut decoder).unwrap().len();
                held = held.max(sent - came);
            }
            assert_eq!(held, most, "{threads} threads");
        }
    }
}

/// Without another decoder.
#[test]
fn it_may_change_its_size_midway() {
    let clips = [
        clip!("h264_large"),
        clip!("h264"),
        clip!("h264_full_range"),
        clip!("h264_interlaced"),
        clip!("h264_large"),
    ];
    let mut decoder = clips[0].decoder(3);
    let (mut frames, mut first) = (Vec::new(), 0);
    for clip in &clips {
        frames.extend(decode_some(&mut decoder, first, &clip.packets).unwrap());
        first += clip.packets.len() as i64;
    }
    decoder.finish().unwrap();
    frames.extend(receive(&mut decoder).unwrap());
    assert_eq!(frames.len() as i64, first);
    let mut frames = frames.iter();
    let names = [
        "h264_large",
        "h264",
        "h264_full_range",
        "h264_interlaced",
        "h264_large",
    ];
    for (clip, name) in clips.iter().zip(names) {
        let (count, expected) = expected(name);
        let seen = frames.by_ref().take(count);
        let seen = seen.flat_map(|frame| clip.seen(frame));
        assert_eq!(hash(seen), expected, "{name}");
    }
}

#[test]
fn it_starts_anew() {
    let (one, other) = (clip!("h264_large"), clip!("h264"));
    let expected = expected("h264").1;
    let mut decoder = one.decoder(3);
    // With pictures left, after all of them, with none of them asked for, and with nothing.
    for before in 0..5 {
        match before {
            0 => drop(decode_some(&mut decoder, 0, &one.packets[..7]).unwrap()),
            1 => drop(decode(&mut decoder, &one.packets).unwrap()),
            2 => {
                decoder.send(&one.packets[0], 0).unwrap();
                decoder.finish().unwrap();
            }
            3 => decoder.finish().unwrap(),
            _ => {}
        }
        decoder.reset();
        assert!(decoder.receive().unwrap().is_none(), "{before}");
        let frames = decode(&mut decoder, &other.packets).unwrap();
        let seen = frames.iter().flat_map(|frame| other.seen(frame));
        assert_eq!(hash(seen), expected, "{before}");
        decoder.reset();
    }
}

/// On any thread, and without its decoder; and nothing is written to it any more.
#[test]
fn a_picture_may_be_kept() {
    let clip = clip!("h264_large");
    let (count, expected) = expected("h264_large");
    let mut decoder = clip.decoder(3);
    let frames = decode(&mut decoder, &clip.packets).unwrap();
    decoder.reset();
    drop(decode(&mut decoder, &clip.packets).unwrap());
    let decoder = std::thread::spawn(move || drop(decoder));
    decoder.join().unwrap();
    let of_frames = |frames: &[VideoFrame]| hash(frames.iter().flat_map(|one| clip.seen(one)));
    assert_eq!(frames.len(), count);
    assert_eq!(of_frames(&frames), expected);
    let found = std::thread::scope(|scope| scope.spawn(|| of_frames(&frames)).join().unwrap());
    assert_eq!(found, expected);
    std::thread::spawn(move || drop(frames)).join().unwrap();
}

/// Those that nobody has any more are where the next ones go, if they are as large.
#[test]
fn memory_is_used_again() {
    let (one, other) = (clip!("h264_grays"), clip!("h264_large"));
    let mut decoder = one.decoder(1);
    let mut places = |clip: &Clip, kept: usize| {
        let (mut places, mut frames) = (HashSet::new(), Vec::new());
        for packet in &clip.packets {
            decoder.send(packet, 0).unwrap();
            for frame in receive(&mut decoder).unwrap() {
                places.insert(frame.planes()[0].as_ptr());
                frames.push(frame);
                if frames.len() > kept {
                    frames.remove(0);
                }
            }
        }
        places.len()
    };
    // Those that are kept, the one that comes, and the one that is written to next.
    assert_eq!(places(&one, 0), 2);
    assert_eq!(places(&one, 5), 7);
    assert!(places(&other, 0) <= 4);
}

/// Whoever knows how large they are can say so; it doesn't.
#[test]
fn it_gives_none_of_the_smallest() {
    let clip = clip!("h264_narrow");
    let mut decoder = clip.decoder(1);
    assert_eq!(
        decode(&mut decoder, &clip.packets).map(|all| all.len()),
        Ok(0)
    );
}

/// Nor of what it has no way to give; but of that it says so.
#[test]
fn it_gives_none_of_another_kind() {
    let clip = clip!("h264_10bit");
    let mut decoder = clip.decoder(1);
    let error = decode(&mut decoder, &clip.packets).err();
    assert_eq!(error, Some(Error::InvalidData));
}

/// They are as large as they say, which may not be what was said before.
#[test]
fn it_gives_none_that_are_too_large() {
    let clip = clip!("h264_large");
    let small = (64, 64);
    let mut enough = H264Decoder::new(small, 640 * 368, 1).unwrap();
    assert_eq!(decode(&mut enough, &clip.packets).unwrap().len(), 24);
    let mut less = H264Decoder::new(small, 640 * 368 - 1, 1).unwrap();
    let error = decode(&mut less, &clip.packets).err();
    assert_eq!(error, Some(Error::InvalidData));
}

/// Whatever they hold; and never does it take for ever.
#[test]
fn nothing_comes_of_broken_packets_but_pictures_or_an_error() {
    let clips = [
        clip!("h264"),
        clip!("h264_cropped"),
        clip!("h264_interlaced"),
        clip!("h264_large"),
    ];
    let clips = &clips;
    let one_of_them = |seed: u64| {
        let mut random = Random(seed * 2 + 1);
        let mut pictures = 0;
        for _ in 0..12 {
            let clip = &clips[random.below(clips.len())];
            let mut decoder = clip.decoder(1 + random.below(3) as u32);
            for round in 0..60 {
                // The first ones say what the others are.
                let at = if round % 20 == 0 {
                    0
                } else {
                    random.below(clip.packets.len())
                };
                let mut packet = clip.packets[at].clone();
                if random.below(3) > 0 {
                    packet = broken(&packet, &mut random);
                }
                // Most are pictures, whatever is seen on them.
                if let Ok(frames) = receive(&mut decoder) {
                    pictures += frames.len();
                    let seen = frames.iter().flat_map(|frame| frame.planes());
                    let _ = std::hint::black_box(seen.flatten().max());
                    let _ = decoder.send(&packet, round);
                }
                match random.below(20) {
                    0 => decoder.reset(),
                    1 => drop(decode_some(&mut decoder, 0, &clip.packets)),
                    2 => drop(decode(&mut decoder, &[])),
                    _ => {}
                }
            }
        }
        pictures
    };
    let pictures: usize = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|seed| scope.spawn(move || one_of_them(seed)))
            .collect();
        threads.into_iter().map(|one| one.join().unwrap()).sum()
    });
    assert!(pictures > 1_000, "{pictures}");
}
