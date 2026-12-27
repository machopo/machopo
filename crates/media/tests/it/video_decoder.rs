//! Decoders of pictures: those in this process, and one that behaves as those
//! of hardware do.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::available_parallelism;
use std::time::Duration;

use gfx::Size;
use media::{
    Error, NoDecoder, Packet, Received, Sent, Tracks, VideoConfig, VideoDecoder, VideoDecoderError,
    VideoDecoderFactory, VideoFrame, VideoPacket, VideoPixels, VideoRotation, Wake,
};
use media_ffmpeg::VideoLimits;
use protocol::viz::{YuvColorSpace, YuvMatrix, YuvRange};

use crate::files::{clip, data, decoded_clip};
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

    fn of_this_process(config: &VideoConfig) -> Self {
        Self::of(|_| media::video_decoder(config).unwrap())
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

/// Makes the decoders of this process.
pub(crate) struct OwnDecoders;

impl VideoDecoderFactory for OwnDecoders {
    fn can_decode(&self, _: &VideoConfig) -> bool {
        true
    }

    fn create(&self, config: &VideoConfig, _: Wake) -> Result<Box<dyn VideoDecoder>, NoDecoder> {
        media::video_decoder(config).map_err(NoDecoder::Never)
    }
}

/// Whether this process has a decoder of H.264. On macOS only the GPU process does.
pub(crate) const HAS_H264: bool = cfg!(any(target_os = "linux", windows));

/// A file that has pictures in earnest: 24, twice, and 24 a second.
pub(crate) struct Real {
    pub(crate) name: &'static str,
    pub(crate) config: VideoConfig,
    /// Those of its pictures, in the order that they are decoded in.
    pub(crate) packets: Vec<VideoPacket>,
    /// What this process is to make of all of them.
    pub(crate) decoded: Vec<Seen>,
    /// The same for [`Hardware`].
    pub(crate) sent: Vec<Seen>,
}

impl Real {
    /// Whose pictures are made from others of before and after them.
    pub(crate) fn h264() -> Self {
        Self::of("pictures.mp4", &decoded_clip("h264").1)
    }

    pub(crate) fn vp9() -> Self {
        Self::of("pictures.webm", &clip("vp9").1)
    }

    /// The one of the two that asks more of this process, which has a decoder of it.
    pub(crate) fn of_this_process() -> Self {
        if HAS_H264 { Self::h264() } else { Self::vp9() }
    }

    /// `known` are its pictures, as VP9.
    fn of(name: &'static str, known: &[Vec<u8>]) -> Self {
        let file = Arc::new(jumps(data(name)));
        let mut demuxer = media::open(file, Tracks::SoundAndPictures).unwrap();
        let mut packets = Vec::new();
        while let Some(packet) = demuxer.next_packet().unwrap() {
            if let Packet::Video(packet) = packet {
                packets.push(packet);
            }
        }
        let decoded = decode_vp9(known);
        assert_eq!(decoded.iter().collect::<HashSet<_>>().len(), 24);

        let mut sent: Vec<_> = packets
            .iter()
            .map(|packet| (packet.time.unwrap(), packet.data.to_vec()))
            .collect();
        sent.sort();
        let times = sent.iter().map(|(time, _)| *time);
        Self {
            name,
            config: demuxer.video().unwrap().clone(),
            packets,
            decoded: times.zip(decoded.into_iter().cycle()).collect(),
            sent,
        }
    }
}

/// The planes of each of the pictures that `packets` have, one after the other.
pub(crate) fn decode_vp9(packets: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let limits = VideoLimits {
        max_side: 1_000,
        max_pixels: 1_000_000,
    };
    let mut decoder = media_ffmpeg::VideoDecoder::new(limits, 1).unwrap();
    let mut decoded = Vec::new();
    for packet in packets {
        decoder.send(packet, 0).unwrap();
        while let Some(frame) = decoder.receive().unwrap() {
            let rows = [frame.y(), frame.u(), frame.v()].map(|plane| plane.rows());
            decoded.push(rows.into_iter().flatten().flatten().copied().collect());
        }
    }
    decoded
}

/// One of each, and what it makes of the pictures of the file.
fn each(test: impl Fn(User, &[VideoPacket], &[Seen])) {
    let (h264, vp9) = (Real::h264(), Real::vp9());
    for real in [HAS_H264.then_some(&h264), Some(&vp9)]
        .into_iter()
        .flatten()
    {
        let user = User::of_this_process(&real.config);
        test(user, &real.packets, &real.decoded);
    }
    let hardware = Hardware::new(Kind::Works);
    let user = User::of_hardware(&hardware, &h264.config);
    test(user, &h264.packets, &h264.sent);
    assert_eq!(hardware.held(), 0);
}

/// Whether the system's decoder is OpenH264, as on some Linuxes: what it makes of a picture
/// that is made from later ones is a little off.
pub(crate) fn is_a_little_off() -> bool {
    #[cfg(target_os = "linux")]
    return !media_ffmpeg::SystemH264Decoder::takes_fields();
    #[cfg(not(target_os = "linux"))]
    false
}

/// Whether `found` is `expected`: to the byte, where every decoder has it so.
pub(crate) fn is_same(found: &[u8], expected: &[u8]) -> bool {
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
    let Real {
        config, packets, ..
    } = Real::h264();
    let mut user = User::of_this_process(&config);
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

/// The pixels are those that it is decoded to, turned upright.
#[test]
fn a_picture_in_memory_is_an_image() {
    let Real {
        config, packets, ..
    } = Real::of_this_process();
    let images = |rotation| {
        let config = VideoConfig {
            rotation,
            ..config.clone()
        };
        let mut user = User::of_this_process(&config);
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

/// Its stream says them, and how large it is, whatever the file does: of pictures as large
/// as this one says, others would be taken for its colors.
#[test]
fn vp9s_colors_are_its_streams() {
    let config = VideoConfig {
        size: Size::new(1920, 1080),
        ..Real::vp9().config
    };
    for (name, size, matrix, range) in [
        (
            "vp9_full_range",
            (501, 363),
            YuvMatrix::Bt601,
            YuvRange::Full,
        ),
        (
            "vp9_hidden",
            (640, 360),
            YuvMatrix::Bt709,
            YuvRange::Limited,
        ),
    ] {
        let mut packet = Real::vp9().packets.swap_remove(0);
        packet.data = clip(name).1.swap_remove(0).into();
        let mut decoder = media::video_decoder(&config).unwrap();
        assert_eq!(decoder.send(&packet), Ok(Sent::Taken));
        decoder.finish();
        let Ok(Received::Picture(frame)) = decoder.receive() else {
            panic!("{name}: no picture");
        };
        assert_eq!((frame.size.width, frame.size.height), size, "{name}");
        assert_eq!(frame.natural_size, frame.size, "{name}");
        let YuvColorSpace {
            matrix: found,
            range: how,
        } = frame.color_space;
        assert_eq!((found, how), (matrix, range), "{name}");
    }
}

/// Each has a picture of its own to decode, and the first comes when all have one.
#[test]
fn larger_pictures_have_more_threads() {
    let vp9 = Real::vp9();
    let cpus = available_parallelism().unwrap().get();
    for (size, threads) in [((320, 240), 2), ((1920, 1080), 3), ((3840, 2160), 12)] {
        // What the file says of them is all that is known by then.
        let config = VideoConfig {
            size: Size::new(size.0, size.1),
            ..vp9.config.clone()
        };
        let mut decoder = media::video_decoder(&config).unwrap();
        let mut packets = vp9.packets.iter();
        let mut sent = 0;
        while matches!(decoder.receive(), Ok(Received::NeedsPacket)) {
            assert_eq!(decoder.send(packets.next().unwrap()), Ok(Sent::Taken));
            sent += 1;
        }
        assert_eq!(sent, threads.min(cpus).max(2), "{size:?}");
    }
}

/// It is only told how it went.
#[test]
fn hardware_answers_later() {
    let Real {
        config,
        packets,
        sent,
        ..
    } = Real::h264();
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
    assert_same(&seen, &sent);
}

/// Whoever kept more would wait for ever.
#[test]
fn hardware_has_only_so_many_pictures() {
    let Real {
        config, packets, ..
    } = Real::h264();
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
    let Real {
        config,
        packets,
        decoded: expected,
        ..
    } = Real::of_this_process();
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

        let mut other = User::of_this_process(&config);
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
