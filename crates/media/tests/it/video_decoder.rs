//! Decoders of pictures: those in this process, and one that behaves as those
//! of hardware do.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::available_parallelism;
use std::time::Duration;

use gfx::Size;
use media::{
    Error, NoDecoder, Packet, Received, Sent, Tracks, VideoCodec, VideoConfig, VideoDecoder,
    VideoDecoderError, VideoDecoderFactory, VideoFrame, VideoPacket, VideoPixels, VideoRotation,
    Wake,
};
use media_base::h264::ParameterSets;
use media_ffmpeg::VideoLimits;
use protocol::viz::{YuvColorSpace, YuvMatrix, YuvRange};

use crate::files::{clip, data};
use crate::h264::Gray;
use crate::hardware::{HELD, Hardware, Kind, ON_THE_WAY, Picture};
use crate::mp4::jumps;

/// What a thread waits for that has a decoder.
#[derive(Default)]
struct Bell {
    rung: Mutex<bool>,
    changed: Condvar,
}

impl Bell {
    fn wake(self: &Arc<Self>) -> Wake {
        let bell = self.clone();
        Arc::new(move || {
            *bell.rung.lock().unwrap() = true;
            bell.changed.notify_all();
        })
    }

    fn wait(&self) {
        let rung = self.rung.lock().unwrap();
        *self.changed.wait_while(rung, |rung| !*rung).unwrap() = false;
    }
}

/// What makes a decoder.
type Make = fn(&VideoConfig) -> Result<Box<dyn VideoDecoder>, Error>;

/// The decoders of H.264 in this process: FFmpeg's, and the system's where that is what
/// this process has it decoded by.
const OF_H264: &[(&str, Make)] = &[
    ("FFmpeg's", media::ffmpeg_video_decoder),
    #[cfg(any(target_os = "linux", windows))]
    ("the system's", media::video_decoder),
];

/// Whoever has a decoder, as a player does.
struct User {
    decoder: Box<dyn VideoDecoder>,
    bell: Arc<Bell>,
    /// The last pictures.
    kept: VecDeque<VideoFrame>,
}

impl User {
    fn of(make: impl FnOnce(Wake) -> Box<dyn VideoDecoder>) -> Self {
        let bell = Arc::<Bell>::default();
        Self {
            decoder: make(bell.wake()),
            bell,
            kept: VecDeque::new(),
        }
    }

    fn of_ffmpeg(config: &VideoConfig) -> Self {
        Self::of(|_| media::ffmpeg_video_decoder(config).unwrap())
    }

    fn of_hardware(hardware: &Hardware, config: &VideoConfig) -> Self {
        Self::of(|wake| hardware.create(config, wake).unwrap())
    }

    /// Sends `packets`, and gets what pictures there are by then: when each is
    /// shown, and what is in it.
    fn send(&mut self, packets: &[VideoPacket]) -> Result<Vec<Seen>, VideoDecoderError> {
        let mut seen = Vec::new();
        for packet in packets {
            loop {
                let needs_one = self.receive(&mut seen)?;
                match self.decoder.send(packet)? {
                    Sent::Taken => break,
                    Sent::Full => assert!(!needs_one, "it needs one, and doesn't take it"),
                }
                self.bell.wait();
            }
        }
        Ok(seen)
    }

    /// The same, with those that come after the last.
    fn send_all(&mut self, packets: &[VideoPacket]) -> Result<Vec<Seen>, VideoDecoderError> {
        let mut seen = self.send(packets)?;
        self.decoder.finish();
        while !self.receive(&mut seen)? {
            self.bell.wait();
        }
        Ok(seen)
    }

    /// Gets the pictures that there are, and whether there are no more without
    /// another packet.
    fn receive(&mut self, seen: &mut Vec<Seen>) -> Result<bool, VideoDecoderError> {
        loop {
            match self.decoder.receive()? {
                Received::Picture(frame) => {
                    seen.push((frame.time, content(&frame)));
                    if self.kept.len() == self.decoder.most_held().min(4) - 1 {
                        self.kept.pop_front();
                    }
                    self.kept.push_back(frame);
                }
                Received::NeedsPacket => return Ok(true),
                Received::Working => return Ok(false),
            }
        }
    }
}

pub(crate) type Seen = (Duration, Vec<u8>);

/// What is in a picture: its planes, or what it was decoded from.
pub(crate) fn content(frame: &VideoFrame) -> Vec<u8> {
    match &frame.pixels {
        VideoPixels::OnGpu(picture) => picture.downcast_ref::<Picture>().unwrap().data.to_vec(),
        VideoPixels::InMemory(_) => {
            let rows = frame.planes().unwrap().map(|plane| plane.rows());
            rows.into_iter().flatten().flatten().copied().collect()
        }
    }
}

/// Makes FFmpeg's decoders, whichever the system has: what is played by this process's
/// own is the same on each.
pub(crate) struct Ffmpegs;

impl VideoDecoderFactory for Ffmpegs {
    fn can_decode(&self, _: &VideoConfig) -> bool {
        true
    }

    fn create(&self, config: &VideoConfig, _: Wake) -> Result<Box<dyn VideoDecoder>, NoDecoder> {
        media::ffmpeg_video_decoder(config).map_err(NoDecoder::Never)
    }
}

/// The pictures of a file: 24, twice, in the order that they are decoded in.
pub(crate) fn pictures() -> (VideoConfig, Vec<VideoPacket>) {
    pictures_of("pictures.mp4")
}

fn pictures_of(name: &str) -> (VideoConfig, Vec<VideoPacket>) {
    let file = Arc::new(jumps(data(name)));
    let mut demuxer = media::open(file, Tracks::SoundAndPictures).unwrap();
    let mut packets = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        if let Packet::Video(packet) = packet {
            packets.push(packet);
        }
    }
    (demuxer.video().unwrap().clone(), packets)
}

/// What each decoder is to make of all of them.
pub(crate) fn expected(packets: &[VideoPacket]) -> [Vec<Seen>; 2] {
    expected_of("h264", media_ffmpeg::VideoCodec::H264, packets)
}

/// The same, of the file that has them as VP9.
pub(crate) fn expected_of_vp9() -> [Vec<Seen>; 2] {
    let (_, packets) = pictures_of("pictures.webm");
    expected_of("vp9", media_ffmpeg::VideoCodec::Vp9, &packets)
}

/// `packets` are those of the clip `name`, twice.
fn expected_of(
    name: &str,
    codec: media_ffmpeg::VideoCodec,
    packets: &[VideoPacket],
) -> [Vec<Seen>; 2] {
    let (said, clip) = clip(name);
    let limits = VideoLimits {
        max_side: 1_000,
        max_pixels: 1_000_000,
    };
    let mut decoder = media_ffmpeg::VideoDecoder::new(codec, &said, limits, 1).unwrap();
    let mut frames = Vec::new();
    for packet in &clip {
        decoder.send(packet, 0).unwrap();
        frames.extend(decoder.receive().unwrap());
    }
    decoder.finish();
    while let Some(frame) = decoder.receive().unwrap() {
        frames.push(frame);
    }
    let bytes = |frame: &media_ffmpeg::VideoFrame| {
        let rows = [frame.y(), frame.u(), frame.v()].map(|plane| plane.rows());
        rows.into_iter().flatten().flatten().copied().collect()
    };
    let decoded: Vec<Vec<u8>> = frames.iter().map(bytes).collect();
    assert_eq!(decoded.iter().collect::<HashSet<_>>().len(), 24);

    let mut shown: Vec<_> = packets
        .iter()
        .map(|packet| (packet.time.unwrap(), packet.data.to_vec()))
        .collect();
    shown.sort();
    let times = shown.iter().map(|(time, _)| *time);
    let decoded = times.zip(decoded.into_iter().cycle()).collect();
    [decoded, shown]
}

/// One of each, and what it makes of the pictures of the file.
fn each(test: impl Fn(User, &[VideoPacket], &[Seen])) {
    let (config, packets) = pictures();
    let [decoded, shown] = expected(&packets);
    for (_, make) in OF_H264 {
        test(User::of(|_| make(&config).unwrap()), &packets, &decoded);
    }
    let (vp9, of_vp9) = pictures_of("pictures.webm");
    test(User::of_ffmpeg(&vp9), &of_vp9, &expected_of_vp9()[0]);
    let hardware = Hardware::new(Kind::Works);
    test(User::of_hardware(&hardware, &config), &packets, &shown);
    assert_eq!(hardware.held(), 0);
}

/// Whether the system's decoder is OpenH264, as on some Linuxes: what it makes of a picture
/// that is made from later ones is a little off.
fn is_a_little_off() -> bool {
    #[cfg(target_os = "linux")]
    return !media_ffmpeg::SystemH264Decoder::takes_fields();
    #[cfg(not(target_os = "linux"))]
    false
}

/// Whether `found` is `expected`: to the byte, where every decoder has it so.
fn is_same(found: &[u8], expected: &[u8]) -> bool {
    if found == expected || !is_a_little_off() || found.len() != expected.len() {
        return found == expected;
    }
    let off = found
        .iter()
        .zip(expected)
        .map(|(one, other)| one.abs_diff(*other));
    let off: u64 = off.map(u64::from).sum();
    // Two pictures of a clip are ten times as far from each other.
    off * 4 < found.len() as u64
}

#[track_caller]
fn assert_same(found: &[Seen], expected: &[Seen]) {
    let times = |seen: &[Seen]| -> Vec<_> { seen.iter().map(|(time, _)| *time).collect() };
    assert_eq!(times(found), times(expected));
    let mut both = found.iter().zip(expected);
    // There are too many bytes to look at.
    assert!(
        both.all(|(one, other)| is_same(&one.1, &other.1)),
        "other pictures"
    );
}

#[test]
fn pictures_come_as_they_are_shown() {
    each(|mut user, packets, expected| {
        assert_same(&user.send_all(packets).unwrap(), expected);
    });
}

/// But others are made from them.
#[test]
fn those_that_are_not_shown_do_not_come() {
    each(|mut user, packets, expected| {
        let mut packets = packets.to_vec();
        let mut expected = expected.to_vec();
        for at in [0, 1, 7, 24, 40, 47] {
            let time = packets[at].time.take().unwrap();
            expected.retain(|(shown, _)| *shown != time);
        }
        assert_eq!(expected.len(), 42);
        assert_same(&user.send_all(&packets).unwrap(), &expected);
    });
}

#[test]
fn it_starts_anew_at_a_key() {
    each(|mut user, packets, expected| {
        // After the last packet, and with pictures left that nobody gets.
        user.send_all(&packets[..24]).unwrap();
        user.decoder.reset();
        let some = user.send(&packets[..10]).unwrap();
        assert!(some.len() < 10);
        user.decoder.reset();
        assert!(matches!(user.decoder.receive(), Ok(Received::NeedsPacket)));
        assert_same(&user.send_all(&packets[24..]).unwrap(), &expected[24..]);
        user.decoder.reset();
        assert_same(&user.send_all(packets).unwrap(), expected);
    });
}

/// Not even those that kept it from taking another packet.
#[test]
fn nothing_of_before_comes_after_it_starts_anew() {
    each(|mut user, packets, expected| {
        let mut all = packets.iter();
        while user.decoder.send(all.next().unwrap()).unwrap() != Sent::Full {}
        user.decoder.reset();
        assert!(matches!(user.decoder.receive(), Ok(Received::NeedsPacket)));
        assert_same(&user.send_all(&packets[24..]).unwrap(), &expected[24..]);
    });
}

/// Those that are shown before the key are made of others that it wasn't sent.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn the_system_gives_none_of_before_the_key() {
    let (config, packets) = pictures();
    let mut user = User::of(|_| media::video_decoder(&config).unwrap());
    user.send_all(&packets[..24]).unwrap();
    user.decoder.reset();
    let (key, mut next) = (&packets[24], packets[25].clone());
    next.time = key.time.map(|time| time - Duration::from_millis(1));
    let seen = user.send_all(&[key.clone(), next]).unwrap();
    let times: Vec<_> = seen.iter().map(|(time, _)| Some(*time)).collect();
    assert_eq!(times, [key.time]);
}

/// Nobody has to ask for them in time.
#[test]
fn a_packet_that_is_not_taken_can_be_sent_again() {
    each(|mut user, packets, expected| {
        let mut seen = Vec::new();
        let mut was_full = 0;
        for packet in packets {
            while user.decoder.send(packet).unwrap() == Sent::Full {
                was_full += 1;
                if !user.receive(&mut seen).unwrap() {
                    user.bell.wait();
                }
            }
        }
        assert!(was_full > 0);
        seen.extend(user.send_all(&[]).unwrap());
        assert_same(&seen, expected);
    });
}

/// The decoder is gone, and the picture on another thread.
#[test]
fn a_picture_may_be_kept() {
    each(|mut user, packets, expected| {
        user.send_all(packets).unwrap();
        user.decoder.reset();
        user.send(&packets[..10]).unwrap();
        let User { decoder, kept, .. } = user;
        drop(decoder);
        let last = kept.back().unwrap();
        let mut its = expected.iter().filter(|(time, _)| *time == last.time);
        assert!(its.any(|(_, expected)| is_same(&content(last), expected)));
        let was: Vec<_> = kept.iter().map(content).collect();
        let kept = std::thread::spawn(move || kept.iter().map(content).collect::<Vec<_>>());
        assert!(kept.join().unwrap() == was);
    });
}

/// Each has a picture of its own to decode, and the first comes when all have
/// one.
/// The pixels are those that it is decoded to, turned upright.
#[test]
fn a_picture_in_memory_is_an_image() {
    let (config, packets) = pictures();
    let images = |rotation| {
        let config = VideoConfig {
            rotation,
            ..config.clone()
        };
        let mut user = User::of_ffmpeg(&config);
        user.send_all(&packets[..24]).unwrap();
        let kept = user.kept.into_iter().map(Arc::new);
        kept.map(|frame| {
            let image = frame.image();
            // It is the same one for whoever asks.
            assert_eq!(frame.image().id, image.id);
            image
        })
        .collect::<Vec<_>>()
    };
    let (upright, turned) = (images(VideoRotation::None), images(VideoRotation::Quarter));
    assert!(upright.len() > 1 && upright.len() == turned.len());
    let ids = upright.iter().chain(&turned).map(|image| image.id);
    assert_eq!(ids.collect::<HashSet<_>>().len(), 2 * upright.len());
    let (width, height) = (config.size.width as usize, config.size.height as usize);
    for (upright, turned) in upright.iter().zip(&turned) {
        assert_eq!(upright.decoded, Some(config.size));
        let size = Size::new(config.size.height, config.size.width);
        assert_eq!(turned.decoded, Some(size));
        let (upright, turned) = (upright.pixels().unwrap(), turned.pixels().unwrap());
        let (upright, turned) = (upright.as_chunks::<4>().0, turned.as_chunks::<4>().0);
        assert_eq!(
            (upright.len(), turned.len()),
            (width * height, width * height)
        );
        for (at, pixel) in turned.iter().enumerate() {
            let (x, y) = (at % height, at / height);
            assert_eq!(*pixel, upright[(height - 1 - x) * width + y], "{x} {y}");
        }
    }
}

#[test]
fn larger_pictures_have_more_threads() {
    let gray = Gray::new(64, 64);
    let cpus = available_parallelism().unwrap().get();
    for (size, threads) in [((320, 240), 2), ((1920, 1080), 3), ((3840, 2160), 12)] {
        let mut decoder = media::ffmpeg_video_decoder(&config(size, gray.record())).unwrap();
        let mut sent = 0;
        while matches!(decoder.receive(), Ok(Received::NeedsPacket)) {
            let packet = packet(sent, gray.packet(sent % 2));
            assert_eq!(decoder.send(&packet), Ok(Sent::Taken));
            sent += 1;
        }
        assert_eq!(sent as usize, threads.min(cpus).max(2), "{size:?}");
    }
}

/// Of a track that says no more than that it is of `size`.
fn config(size: (u32, u32), said: Vec<u8>) -> VideoConfig {
    VideoConfig {
        codec: VideoCodec::H264,
        size: Size::new(size.0, size.1),
        pixel_aspect: None,
        rotation: VideoRotation::None,
        color_space: None,
        is_pushed: false,
        extra_data: said.into(),
    }
}

/// The one shown at the second `at`.
fn packet(at: u32, data: Vec<u8>) -> VideoPacket {
    VideoPacket {
        data: data.into(),
        time: Some(Duration::from_secs(at.into())),
        duration: Duration::from_secs(1),
        is_key: true,
    }
}

/// What becomes of `packets`, each a picture of its own.
fn decode(
    make: Make,
    config: &VideoConfig,
    packets: &[VideoPacket],
) -> Result<Vec<VideoFrame>, Error> {
    let of_file = |error| match error {
        VideoDecoderError::File(error) => error,
        VideoDecoderError::Lost | VideoDecoderError::Gone => panic!("lost"),
    };
    let mut decoder = make(config)?;
    let mut frames = Vec::new();
    let mut receive = |decoder: &mut Box<dyn VideoDecoder>| {
        while let Received::Picture(frame) = decoder.receive().map_err(of_file)? {
            frames.push(frame);
        }
        Ok(())
    };
    for packet in packets {
        assert_eq!(decoder.send(packet).map_err(of_file)?, Sent::Taken);
        receive(&mut decoder)?;
    }
    decoder.finish();
    receive(&mut decoder)?;
    Ok(frames)
}

#[test]
fn a_picture_is_what_its_stream_says() {
    for &(of, make) in OF_H264 {
        let decoded = |gray: &Gray| {
            let config = config(gray.size, gray.record());
            let mut frames = decode(make, &config, &[packet(3, gray.packet(0))]).unwrap();
            assert_eq!(frames.len(), 1, "{of}");
            frames.remove(0)
        };
        let plain = Gray::new(178, 146);
        let frame = decoded(&plain);
        assert_eq!(frame.time, Duration::from_secs(3));
        assert_eq!(frame.size, Size::new(178, 146));
        let planes = frame.planes().unwrap();
        let sizes = planes.map(|plane| (plane.width(), plane.height()));
        assert_eq!(sizes, [(178, 146), (89, 73), (89, 73)]);
        assert!(content(&frame).iter().all(|byte| *byte == 128));

        let natural = |aspect| {
            let gray = Gray {
                aspect,
                ..plain.clone()
            };
            decoded(&gray).natural_size
        };
        assert_eq!(natural(None), Size::new(178, 146));
        assert_eq!(natural(Some((2, 1))), Size::new(356, 146));
        assert_eq!(natural(Some((1, 3))), Size::new(178, 438));
        assert_eq!(natural(Some((0, 3))), Size::new(178, 146));

        let (sd, hd) = (YuvMatrix::Bt601, YuvMatrix::Bt709);
        let (limited, full) = (YuvRange::Limited, YuvRange::Full);
        for (said, matrix, range) in [
            (None, sd, limited),
            (Some((false, None)), sd, limited),
            (Some((true, None)), sd, full),
            (Some((false, Some([1, 1, 1]))), hd, limited),
            (Some((true, Some([1, 13, 1]))), hd, full),
            (Some((true, Some([1, 13, 0]))), hd, limited),
            // Of its matrix alone.
            (Some((false, Some([2, 2, 1]))), hd, limited),
            (Some((false, Some([1, 1, 6]))), sd, limited),
            (Some((true, Some([1, 1, 2]))), sd, full),
        ] {
            let gray = Gray {
                colors: said,
                ..plain.clone()
            };
            let expected = YuvColorSpace { matrix, range };
            assert_eq!(decoded(&gray).color_space, expected, "{said:?}");
        }
    }
}

/// Its track may have been put together from several.
#[test]
fn a_picture_may_be_of_another_size_than_the_last() {
    for &(of, make) in OF_H264 {
        let (one, other) = (Gray::new(178, 146), Gray::new(64, 200));
        let packets = [
            one.packet(0),
            one.packet(1),
            other.packet_after_others(0),
            other.packet(1),
            one.packet_after_others(0),
        ];
        let packets: Vec<_> = (0..)
            .zip(packets)
            .map(|(at, data)| packet(at, data))
            .collect();
        let frames = decode(make, &config(one.size, one.record()), &packets).unwrap();
        let found: Vec<_> = frames
            .iter()
            .map(|frame| (frame.time.as_secs(), (frame.size.width, frame.size.height)))
            .collect();
        let (one, other) = (one.size, other.size);
        let expected = [(0, one), (1, one), (2, other), (3, other), (4, one)];
        assert_eq!(found, expected, "{of}");
    }
}

#[test]
fn what_can_be_drawn_can_be_decoded() {
    for &(of, make) in OF_H264 {
        for (size, is) in [
            ((4_096, 2_304), true),
            ((2_304, 4_096), true),
            ((8_192, 1_152), true),
            ((1_152, 8_192), true),
            // A row of these is longer in memory than those have pixels.
            ((4_082, 2_310), true),
            ((1_026, 8_192), true),
            ((34, 18), true),
            ((32, 18), true),
            ((34, 16), true),
            ((2, 2), true),
            ((4_098, 2_304), false),
            ((4_096, 2_306), false),
            ((8_194, 16), false),
            ((16, 8_194), false),
            ((8_192, 8_192), false),
        ] {
            let gray = Gray::new(size.0, size.1);
            // Though the file says that it is small.
            let config = config((320, 240), gray.record());
            let decoded = decode(make, &config, &[packet(0, gray.packet(0))]).map(|frames| {
                let sizes = frames.iter().map(|frame| frame.size);
                sizes.collect::<Vec<_>>()
            });
            let is_systems = of == "the system's";
            // Windows' gives none that are of fewer blocks than 3 by 2.
            let is_too_small = cfg!(windows) && is_systems && (size.0 <= 32 || size.1 <= 16);
            // OpenH264 doesn't know the level that has as many blocks as these.
            if is_systems && is_a_little_off() && size == (4_082, 2_310) {
                assert_eq!(decoded, Err(Error::Malformed));
                continue;
            }
            let expected = if is && !is_too_small {
                Ok(vec![Size::new(size.0, size.1)])
            } else {
                Err(Error::NotSupported)
            };
            assert_eq!(decoded, expected, "{of}, {size:?}");
        }
    }
}

#[test]
fn a_file_may_be_one_that_no_decoder_makes_anything_of() {
    for &(of, make) in OF_H264 {
        let error = |said, packets: Vec<Vec<u8>>| {
            let packets: Vec<_> = (0..)
                .zip(packets)
                .map(|(at, data)| packet(at, data))
                .collect();
            decode(make, &config((320, 240), said), &packets).err()
        };
        let (said, packets) = clip("h264");
        // One that is empty is as good as none.
        let mut with_none = packets.clone();
        with_none.insert(3, Vec::new());
        assert_eq!(error(said.clone(), with_none), None, "{of}");
        // One that has no slice of a picture, and one that nothing is known of.
        let broken = vec![b"\0\0\0\x02\x0c\xff".to_vec()];
        assert_eq!(error(said, broken), Some(Error::Malformed));
        assert_eq!(error(vec![1, 2, 3], packets), Some(Error::Malformed));
        let (said, packets) = clip("h264_10bit");
        assert_eq!(error(said, packets), Some(Error::NotSupported));
    }
}

/// Whatever the stream says, and wherever it says it: FFmpeg's and the system's make the
/// same of it, to the byte.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn the_systems_pictures_are_ffmpegs() {
    for names in [
        &["h264"][..],
        &["h264_colors"],
        &["h264_cropped"],
        &["h264_full_range"],
        &["h264_interlaced"],
        &["h264_large"],
        &[
            "h264_large",
            "h264_cropped",
            "h264",
            "h264_full_range",
            "h264_colors",
            "h264",
        ],
    ] {
        // It has none of two fields, and nobody is to wait for it to say so.
        if is_a_little_off() && names.contains(&"h264_interlaced") {
            let (said, packets) = clip(names[0]);
            let config = config((320, 240), said);
            let packets: Vec<_> = (0..)
                .zip(packets)
                .map(|(at, data)| packet(at, data))
                .collect();
            let decoded = decode(media::video_decoder, &config, &packets);
            assert_eq!(decoded.err(), Some(Error::NotSupported));
            continue;
        }
        // One after the other, each with its sets before its first packet. FFmpeg has each
        // by itself: the last ones of a clip it has in the colors of the next.
        let (mut packets, mut expected) = (Vec::new(), Vec::new());
        for name in names {
            let config = config((320, 240), clip(name).0);
            let its_packets = with_sets(name);
            let first = u32::try_from(packets.len()).unwrap();
            let its_packets: Vec<_> = (first..)
                .zip(its_packets)
                .map(|(at, data)| packet(at, data))
                .collect();
            expected.extend(decode(media::ffmpeg_video_decoder, &config, &its_packets).unwrap());
            packets.extend(its_packets);
        }
        let config = config((320, 240), clip(names[0]).0);
        let frames = decode(media::video_decoder, &config, &packets).unwrap();
        assert_eq!(expected.len(), packets.len());
        assert_eq!(frames.len(), packets.len());
        for (at, (one, other)) in frames.iter().zip(&expected).enumerate() {
            let said = |frame: &VideoFrame| {
                let (size, natural) = (frame.size, frame.natural_size);
                (frame.time, size, natural, frame.rotation, frame.color_space)
            };
            assert_eq!(said(one), said(other), "{names:?}, {at}");
            assert!(is_same(&content(one), &content(other)), "{names:?}, {at}");
        }
    }
}

/// The packets of `name`, the first with the sets of all.
fn with_sets(name: &str) -> Vec<Vec<u8>> {
    let (said, mut packets) = clip(name);
    let sets = ParameterSets::of_record(&said).unwrap();
    let sets = sets.sps.iter().chain(&sets.pps).map(|set| {
        let len = u32::try_from(set.len()).unwrap().to_be_bytes();
        [&len, *set].concat()
    });
    let sets: Vec<_> = sets.flatten().collect();
    packets[0].splice(0..0, sets);
    packets
}

/// When that is shown, and how large it is.
fn size_of(received: Received) -> Option<(u64, u32, u32)> {
    match received {
        Received::Picture(frame) => {
            Some((frame.time.as_secs(), frame.size.width, frame.size.height))
        }
        _ => None,
    }
}

/// It may take another decoder for the last packet.
#[test]
fn what_is_left_comes_after_the_last_packet() {
    for &(of, make) in OF_H264 {
        let (one, other) = (Gray::new(178, 146), Gray::new(64, 200));
        let mut decoder = make(&config(one.size, one.record())).unwrap();
        let mut sizes = |packets: Vec<Vec<u8>>| {
            decoder.reset();
            let mut sizes = Vec::new();
            for (at, data) in (0..).zip(packets) {
                let packet = packet(at, data);
                while decoder.send(&packet).unwrap() == Sent::Full {
                    sizes.extend(size_of(decoder.receive().unwrap()));
                }
            }
            decoder.finish();
            while let Some(size) = size_of(decoder.receive().unwrap()) {
                sizes.push(size);
            }
            sizes
        };
        let both = [(0, 178, 146), (1, 64, 200)];
        let packets = || vec![one.packet_after_others(0), other.packet_after_others(0)];
        assert_eq!(sizes(packets()), both, "{of}");
        // It is told anew that there are no more, and not before.
        let mut more = packets();
        more.push(other.packet(1));
        assert_eq!(sizes(more), [&both[..], &[(2, 64, 200)]].concat(), "{of}");
        // One that isn't shown before the next is known.
        let cropped = with_sets("h264_cropped").swap_remove(0);
        let both = [(0, 178, 146), (1, 92, 58)];
        assert_eq!(
            sizes(vec![one.packet_after_others(0), cropped]),
            both,
            "{of}"
        );
    }
}

#[test]
fn one_that_waits_for_its_decoder_is_forgotten_too() {
    for &(of, make) in OF_H264 {
        let (one, other) = (Gray::new(178, 146), Gray::new(64, 200));
        let mut decoder = make(&config(one.size, one.record())).unwrap();
        for (at, data) in (0..).zip([one.packet(0), other.packet_after_others(0)]) {
            let packet = packet(at, data);
            while decoder.send(&packet).unwrap() == Sent::Full {
                decoder.receive().unwrap();
            }
        }
        decoder.reset();
        assert!(
            matches!(decoder.receive(), Ok(Received::NeedsPacket)),
            "{of}"
        );
        decoder.finish();
        assert!(
            matches!(decoder.receive(), Ok(Received::NeedsPacket)),
            "{of}"
        );
    }
}

/// What a packet said holds for those from before it, too, once it was there.
#[test]
fn it_starts_anew_with_what_was_said_last() {
    for &(of, make) in OF_H264 {
        let (one, other) = (Gray::new(178, 146), Gray::new(64, 200));
        let mut decoder = make(&config(one.size, one.record())).unwrap();
        let mut size = |data| {
            decoder.reset();
            assert_eq!(decoder.send(&packet(0, data)), Ok(Sent::Taken));
            decoder.finish();
            match decoder.receive() {
                Ok(Received::Picture(frame)) => (frame.size.width, frame.size.height),
                _ => panic!("{of}: no picture"),
            }
        };
        assert_eq!(size(one.packet(0)), one.size);
        assert_eq!(size(other.packet_after_others(0)), other.size);
        assert_eq!(size(other.packet(0)), other.size);
        assert_eq!(size(one.packet_after_others(0)), one.size);
    }
}

/// It is only told how it went.
#[test]
fn hardware_answers_later() {
    let (config, packets) = pictures();
    let hardware = Hardware::new(Kind::Waits);
    let mut user = User::of_hardware(&hardware, &config);
    let needs_one = |user: &mut User| match user.decoder.receive().unwrap() {
        Received::Picture(_) => panic!("a picture"),
        Received::NeedsPacket => true,
        Received::Working => false,
    };
    assert!(needs_one(&mut user));
    for packet in &packets[..ON_THE_WAY] {
        assert_eq!(user.decoder.send(packet), Ok(Sent::Taken));
        assert!(!needs_one(&mut user));
    }
    let fifth = &packets[ON_THE_WAY];
    assert_eq!(user.decoder.send(fifth), Ok(Sent::Full));
    hardware.go_on(1);
    while user.decoder.send(fifth) == Ok(Sent::Full) {
        user.bell.wait();
    }
    // The first is shown before all others, but it doesn't know that yet.
    assert!(!needs_one(&mut user));

    hardware.go_on(100);
    let mut seen = Vec::new();
    while !user.receive(&mut seen).unwrap() {
        user.bell.wait();
    }
    assert_eq!(seen.len(), ON_THE_WAY + 1 - 2);
    seen.extend(user.send_all(&packets[ON_THE_WAY + 1..]).unwrap());
    let [_, expected] = expected(&packets);
    assert_same(&seen, &expected);
}

/// Whoever kept more would wait for ever.
#[test]
fn hardware_has_only_so_many_pictures() {
    let (config, packets) = pictures();
    let hardware = Hardware::new(Kind::Works);
    let mut user = User::of_hardware(&hardware, &config);
    assert_eq!(user.decoder.most_held(), HELD);
    let mut kept = Vec::new();
    let mut packets = packets.iter();
    let mut next = packets.next();
    while kept.len() < HELD {
        match user.decoder.receive().unwrap() {
            Received::Picture(frame) => kept.push(frame),
            _ if user.decoder.send(next.unwrap()) == Ok(Sent::Taken) => next = packets.next(),
            _ => user.bell.wait(),
        }
    }
    // It takes as many packets as it can, and decodes none of them.
    while user.decoder.send(next.unwrap()) == Ok(Sent::Taken) {
        next = packets.next();
    }
    assert!(matches!(user.decoder.receive(), Ok(Received::Working)));
    assert_eq!(hardware.held(), HELD);
    kept.pop();
    let frame = loop {
        match user.decoder.receive().unwrap() {
            Received::Picture(frame) => break frame,
            _ => user.bell.wait(),
        }
    };
    assert!(kept.iter().all(|kept| kept.time < frame.time));
}

/// That is no fault of the file's: another goes on.
#[test]
fn hardware_can_be_lost_at_any_time() {
    let (config, packets) = pictures();
    let [expected, _] = expected(&packets);
    for (decoded, given, key) in [
        (0, 0, 0),
        (20, 18, 0),
        // It was sent the next key, and still has pictures from before that.
        (24, 22, 0),
        // They all came as it got to that one.
        (25, 24, 24),
        (27, 25, 24),
    ] {
        let hardware = Hardware::new(Kind::Waits);
        let mut user = User::of_hardware(&hardware, &config);
        hardware.go_on(decoded);
        let mut seen = user.send(&packets[..decoded + ON_THE_WAY]).unwrap();
        while seen.len() < given {
            user.bell.wait();
            user.receive(&mut seen).unwrap();
        }
        hardware.lose();
        user.bell.wait();
        let lost = Err(VideoDecoderError::Lost);
        assert_eq!(user.receive(&mut seen), lost);
        assert_eq!(user.decoder.send(&packets[0]).map(|_| true), lost);
        assert_eq!(seen.len(), given);
        // Those that came before are as good as ever.
        assert!(user.kept.iter().all(|frame| !content(frame).is_empty()));

        let mut other = User::of_ffmpeg(&config);
        let mut rest = other.send_all(&packets[key..]).unwrap();
        assert_eq!(Some(rest[0].0), packets[key].time);
        rest.retain(|(time, _)| seen.last().is_none_or(|(last, _)| time > last));
        assert_same(&rest, &expected[given..]);
    }

    // Just made, and there is none to begin with.
    let broken = Hardware::new(Kind::Broken);
    let mut user = User::of_hardware(&broken, &config);
    assert_eq!(user.send(&packets), Err(VideoDecoderError::Lost));
    let none = Hardware::new(Kind::Missing);
    let refused = none.create(&config, Arc::new(|| ())).err();
    assert_eq!(refused, Some(NoDecoder::Never(Error::NotSupported)));
}
