//! What the GPU decodes, against what the CPU does, or of H.264 what is known of the
//! track: each picture is drawn from the texture that the driver left it in, and is to be
//! the same to the last pixel.
//!
//! A driver that goes wrong takes more than its process with it: one did till
//! the machine was started again. So none of these is run with the others, but
//! by hand, one after the other, on a GPU that has nothing else to decode.

use std::collections::VecDeque;
use std::ops::Range;
use std::time::Duration;

use media_base::h264::{ParameterSets, Sps};
use protocol::BoundedBigBuffer;
use protocol::video_decoder::{
    DecodedBy, DecodedPictureInfo, MAX_PICTURES_HELD, VideoCodec, VideoDecoderConfig,
};

use super::*;
use crate::h264_stream::info_of;
use crate::test_decoder::{
    PictureTextures, SoftwareDecoders, Track, full_range, h264_grays, hidden, moving, odd,
};
#[cfg(target_os = "linux")]
use crate::video_decoders::MOST_DECODERS;
use crate::{
    CantDecode, Decoded, PictureDecoder, PictureDecoderFactory, SizeChanged, UnfinishedPicture,
};

/// A sample of `media_ffmpeg`'s, and how large its pictures are.
#[cfg(target_os = "macos")]
macro_rules! small {
    ($name:literal, $width:literal, $height:literal) => {{
        macro_rules! file {
            ($kind:literal) => {
                include_bytes!(concat!(
                    "../../../../../../media_ffmpeg/tests/samples/",
                    $name,
                    $kind
                ))
            };
        }
        let size = Size::new($width, $height);
        crate::test_decoder::Track::known(size, file!(".packets"), file!(".pictures"))
    }};
}
#[cfg(target_os = "macos")]
pub(super) use small;

/// What makes this system's decoders.
fn decoders() -> impl PictureDecoderFactory {
    #[cfg(windows)]
    let decoders = crate::D3dVideoDecoders::default();
    #[cfg(target_os = "linux")]
    let decoders = crate::VaapiVideoDecoders::default();
    #[cfg(target_os = "macos")]
    let decoders = crate::VideoToolboxDecoders;
    if decoders.has_driver_to_open() {
        // Any other is on the same GPU.
        decoders.open(&device(&display(Size::new(8, 8))));
    }
    decoders
}

/// Whether the GPU decodes what `track` is of. On Linux its driver or the system's FFmpeg
/// may have been built without H.264, for the patents on it: nothing is wrong then, but
/// nothing is tested.
fn has_decoder_of(track: &Track) -> bool {
    if !cfg!(target_os = "linux") || track.codec != VideoCodec::H264 {
        return true;
    }
    let decoders = decoders();
    let decoders = (DecodedBy::Hardware, &decoders as &dyn PictureDecoderFactory);
    let made = Screen::new(track).maker(decoders, track).decoder();
    if let Err(error) = &made {
        println!("skipped: there is no decoder of H.264: {error}");
    }
    made.is_ok()
}

/// Viz may make its device again on another GPU, which can't be left what this one
/// decodes.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "the GPU's driver decodes: run by hand"]
fn a_driver_decodes_for_its_own_gpu() {
    let decoders = decoders();
    let needs = viz_platform::DeviceNeeds::default();
    let gpu = crate::gpu_context::GpuContext::shared(None, &needs).unwrap();
    let mut gpu = gpu.adapter.get_info();
    assert_eq!(decoders.most(&gpu, VideoCodec::Vp9), MOST_DECODERS);
    gpu.device_pci_bus_id = "ffff:ff:1f.7".to_owned();
    assert_eq!(decoders.most(&gpu, VideoCodec::Vp9), 0);
}

/// The packet of [`moving`] that decoding may start at too: pictures shown
/// before its own come after it, and are made from others of before it.
pub(super) const KEY_MIDWAY: usize = 9;

/// That of [`hidden`], which none goes back past.
const VP9_KEY_MIDWAY: usize = 12;

/// What makes decoders, and what they decode by.
pub(super) type By<'a> = (DecodedBy, &'a dyn PictureDecoderFactory);

/// Makes the decoders of a track.
struct Maker<'a> {
    of: &'a dyn PictureDecoderFactory,
    device: DecodingDevice,
    config: VideoDecoderConfig,
}

impl Maker<'_> {
    fn decoder(&self) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        self.of.create(self.device.clone(), &self.config)
    }
}

/// A picture as Viz draws it, and what its decoder says of it.
struct Drawn {
    time: Option<Duration>,
    info: DecodedPictureInfo,
    pixels: CopyOutputResult,
}

/// Shows the pictures of a track, each as large as it is.
struct Screen {
    display: Display<WgpuRenderer>,
    size: Size,
    /// How large the last one was.
    shown: Size,
    images: u64,
}

impl Screen {
    fn new(track: &Track) -> Self {
        Self {
            display: display(track.size),
            size: track.size,
            shown: Size::default(),
            images: 0,
        }
    }

    fn maker<'a>(&self, (by, of): By<'a>, track: &Track) -> Maker<'a> {
        Maker {
            of,
            device: device(&self.display),
            config: VideoDecoderConfig {
                by,
                codec: track.codec,
                extra_data: BoundedBigBuffer::try_copy_from_slice(track.extra_data).unwrap(),
                size: track.size,
            },
        }
    }

    fn draw(&mut self, decoded: Decoded) -> Drawn {
        let Decoded {
            picture,
            time,
            info,
        } = decoded;
        if info.size != self.shown {
            self.shown = info.size;
            let quads = vec![video(area(info.size), WHOLE)];
            let page = frame(self.size, SharedQuadState::default(), quads);
            submit(&mut self.display, page);
        }
        self.images += 1;
        let (id, mailbox) = (picture_id(self.images), Mailbox(self.images));
        let images = &self.display.renderer().shared_images;
        images.add_decoded_picture(ChildProcessId::BROWSER, id, picture);
        let told = self.display.create_decoded_image(SINK, mailbox, id, HD);
        assert_eq!(told, TellClient::Nothing);
        show(&mut self.display, STREAM, Some(mailbox));
        let pixels = draw(&mut self.display);
        self.display.destroy_shared_image(SINK, mailbox);
        Drawn { time, info, pixels }
    }
}

/// Gives `decoder` those of `track`'s packets, whose pictures are shown at `times`,
/// each as the GPU may still be at the picture of the one before, and `takes` each
/// picture as it comes. Where they are of another size, one that `maker` makes may go on
/// in its place, as in the thread that a decoder has.
fn decode(
    (maker, decoder): (&Maker<'_>, &mut Box<dyn PictureDecoder>),
    (track, times): (&Track, &[Option<Duration>]),
    packets: Range<usize>,
    mut takes: impl FnMut(Decoded),
) -> Result<(), CantDecode> {
    let mut unfinished = VecDeque::<Box<dyn UnfinishedPicture>>::new();
    for at in packets {
        if let Err(error) = decoder.send(track.packets[at], times[at]) {
            if !error.is::<SizeChanged>() {
                return Err(error);
            }
            for picture in unfinished.drain(..) {
                takes(picture.wait()?);
            }
            *decoder = maker.decoder()?;
            decoder.send(track.packets[at], times[at])?;
        }
        while let Some(picture) = decoder.receive()? {
            unfinished.push_back(picture);
        }
        while unfinished.len() > 1 {
            takes(unfinished.pop_front().unwrap().wait()?);
        }
    }
    decoder.finish()?;
    while let Some(picture) = decoder.receive()? {
        unfinished.push_back(picture);
    }
    for picture in unfinished {
        takes(picture.wait()?);
    }
    Ok(())
}

/// What is to be made of those of `track`'s packets: by the CPU, but of H.264, for which
/// this program has no decoder, what is known of it.
fn by_the_cpu(screen: &mut Screen, track: &Track, packets: Range<usize>) -> Vec<Drawn> {
    if let Some(known) = &track.decoded {
        assert_eq!(packets.end, track.packets.len());
        let start = track.times()[packets.start];
        let sets = ParameterSets::of_record(track.extra_data).unwrap();
        let info = info_of(&Sps::read(sets.sps[0]).unwrap());
        let drawn = by_the_cpu(screen, known, 0..known.packets.len()).into_iter();
        // Those of before it are made from others that aren't there.
        return drawn
            .filter(|drawn| drawn.time >= start)
            .map(|drawn| Drawn { info, ..drawn })
            .collect();
    }
    let textures = PictureTextures::ALL.last().unwrap();
    let decoders = SoftwareDecoders::new(*textures);
    let maker = &screen.maker((DecodedBy::Hardware, &decoders), track);
    let mut decoder = maker.decoder().unwrap();
    let mut drawn = Vec::new();
    let times = &track.times();
    let decoder = (maker, &mut decoder);
    decode(decoder, (track, times), packets, |decoded| {
        drawn.push(screen.draw(decoded));
    })
    .unwrap();
    drawn
}

#[track_caller]
fn assert_same(by_the_gpu: &[Drawn], by_the_cpu: &[Drawn]) {
    assert_eq!(by_the_gpu.len(), by_the_cpu.len());
    for (at, (gpu, cpu)) in by_the_gpu.iter().zip(by_the_cpu).enumerate() {
        assert_eq!((gpu.time, &gpu.info), (cpu.time, &cpu.info), "picture {at}");
        let both = gpu.pixels.pixels.iter().zip(&cpu.pixels.pixels[..]);
        let other = both.filter(|(gpu, cpu)| gpu != cpu).count();
        assert_eq!(other, 0, "bytes of picture {at} that aren't the same");
    }
}

/// From the start of a track, and from a key that others go back past, as after
/// a seek; one after the other, and as many kept as a renderer may, which the
/// driver is to leave as they are.
#[test]
#[ignore = "the GPU's driver decodes: by hand, one at a time"]
fn the_gpu_decodes_what_the_cpu_does() {
    let _gpu = gpu();
    let (grays, moving, full_range) = (h264_grays(), moving(), full_range());
    let mut tracks = vec![(&grays, 0), (&moving, 0), (&full_range, 0)];
    tracks.push((&moving, KEY_MIDWAY));
    let (hidden, odd) = (hidden(), odd());
    tracks.extend([(&hidden, 0), (&odd, 0), (&hidden, VP9_KEY_MIDWAY)]);
    tracks.retain(|(track, _)| has_decoder_of(track));
    decode_the_same((DecodedBy::Hardware, &decoders()), &tracks);
}

/// Where this process decodes them, down to the smallest that the hardware is given.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "the GPU's driver decodes: by hand, one at a time"]
fn the_gpu_decodes_small_pictures() {
    let _gpu = gpu();
    let (small, smallest) = (small!("h264", 178, 146), small!("h264_colors", 64, 64));
    let tracks = [(&small, 0), (&smallest, 0)];
    decode_the_same((DecodedBy::Hardware, &decoders()), &tracks);
}

/// What `decoders` make of each of `tracks`, from that packet on, is what the CPU does.
pub(super) fn decode_the_same(decoders: By<'_>, tracks: &[(&Track, usize)]) {
    for (track, from) in tracks {
        let (track, from) = (*track, *from);
        let times = &track.times();
        let mut screen = Screen::new(track);
        let packets = from..track.packets.len();
        let expected = by_the_cpu(&mut screen, track, packets.clone());
        assert!(expected.len() + 3 >= packets.len(), "{}", expected.len());

        let maker = &screen.maker(decoders, track);
        let mut decoder = maker.decoder().unwrap();
        let mut drawn = Vec::new();
        let by = (maker, &mut decoder);
        decode(by, (track, times), packets.clone(), |decoded| {
            drawn.push(screen.draw(decoded));
        })
        .unwrap();
        assert_same(&drawn, &expected);

        let mut decoder = maker.decoder().unwrap();
        let (mut kept, mut drawn) = (VecDeque::new(), Vec::new());
        let by = (maker, &mut decoder);
        decode(by, (track, times), packets, |decoded| {
            kept.push_back(decoded);
            if kept.len() == MAX_PICTURES_HELD {
                drawn.push(screen.draw(kept.pop_front().unwrap()));
            }
        })
        .unwrap();
        // They outlive it.
        drop(decoder);
        drawn.extend(kept.into_iter().map(|decoded| screen.draw(decoded)));
        assert_same(&drawn, &expected);
    }
}

/// Viz has each surface that the driver decodes to once, for as long as the decoder is
/// there, and no longer: to import it for each picture is to let go of it as often, which
/// holds up all that is drawn.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "the GPU's driver decodes: by hand, one at a time"]
fn a_surface_is_imported_once() {
    let _gpu = gpu();
    let instance = crate::gpu_context::instance();
    let textures = || instance.generate_report().unwrap().hub_report().textures;
    let textures = || textures().num_kept_from_user;
    for track in &[moving(), hidden()] {
        if !has_decoder_of(track) {
            continue;
        }
        let (times, decoders, screen) = (&track.times(), decoders(), Screen::new(track));
        let maker = &screen.maker((DecodedBy::Hardware, &decoders), track);
        let mut decoder = maker.decoder().unwrap();
        let before = textures();
        let (packets, mut pictures) = (0..track.packets.len(), 0);
        let by = (maker, &mut decoder);
        decode(by, (track, times), packets, |_| pictures += 1).unwrap();
        // Two planes each.
        let surfaces = (textures() - before) / 2;
        assert!((1..pictures).contains(&surfaces), "{surfaces}, {pictures}");
        drop(decoder);
        assert_eq!(textures(), before);
    }
}

/// The pictures may be of another size from a key on, and of another kind: all of
/// those before are still shown, and in the order that they would be.
#[test]
#[ignore = "the GPU's driver decodes: by hand, one at a time"]
fn a_stream_goes_on_as_another() {
    let _gpu = gpu();
    // The second is decoded to as large pictures as the first, but shows more of them,
    // and shows them as they come.
    let h264 = [moving(), h264_grays(), full_range(), moving()];
    if has_decoder_of(&h264[0]) {
        goes_on((DecodedBy::Hardware, &decoders()), &h264);
    }
    goes_on(
        (DecodedBy::Hardware, &decoders()),
        &[hidden(), odd(), hidden()],
    );
}

pub(super) fn goes_on(decoders: By<'_>, tracks: &[Track]) {
    let track = &Track::joined(tracks);
    let mut screen = Screen::new(track);
    // Of VP9 that doesn't say what its colors are, FFmpeg says what the one before did.
    // So each is decoded by itself, but where FFmpeg reads the packets for the GPU too,
    // and says the same.
    let reads_it_too = track.codec == VideoCodec::Vp9 && cfg!(any(windows, target_os = "linux"));
    let parts = if !reads_it_too {
        tracks
    } else {
        std::slice::from_ref(track)
    };
    let (mut times, mut expected) = (Vec::new(), Vec::new());
    for track in parts {
        let start = Duration::from_millis(times.len() as u64);
        let packets = 0..track.packets.len();
        times.extend(
            track
                .times()
                .iter()
                .map(|time| time.map(|time| start + time)),
        );
        for drawn in by_the_cpu(&mut screen, track, packets) {
            let time = drawn.time.map(|time| start + time);
            expected.push(Drawn { time, ..drawn });
        }
    }
    let packets = 0..track.packets.len();
    assert_eq!(expected.len(), packets.len());
    let maker = &screen.maker(decoders, track);
    let mut decoder = maker.decoder().unwrap();
    let mut drawn = Vec::new();
    let by = (maker, &mut decoder);
    decode(by, (track, &times), packets, |decoded| {
        drawn.push(screen.draw(decoded));
    })
    .unwrap();
    assert_same(&drawn, &expected);
}

/// A picture of VP9 may be made from ones of another size, which the CPU can, but not
/// FFmpeg by the GPU: it is an error, and not another picture instead. The driver has
/// heard of none of it, and goes on with what it can.
#[cfg(any(windows, target_os = "linux"))]
#[test]
#[ignore = "the GPU's driver decodes: by hand, one at a time"]
fn another_size_without_a_key_is_an_error() {
    let _gpu = gpu();
    let whole = hidden();
    let mut third = whole.packets[2].to_vec();
    crate::test_decoder::lower(&mut third);
    // There as long as the file that the others are in.
    let packets = vec![whole.packets[0], whole.packets[1], &*third.leak()];
    let track = &Track {
        packets,
        ..hidden()
    };
    let (times, decoders) = (&track.times(), decoders());
    let mut screen = Screen::new(track);
    let mut expected = by_the_cpu(&mut screen, track, 0..3);
    let last = expected.pop().unwrap();
    assert_eq!(last.info.size, Size::new(640, 352));

    let maker = &screen.maker((DecodedBy::Hardware, &decoders), track);
    let mut decoder = maker.decoder().unwrap();
    let mut drawn = Vec::new();
    let by = (maker, &mut decoder);
    let decoded = decode(by, (track, times), 0..3, |decoded| {
        drawn.push(screen.draw(decoded));
    });
    let error = decoded.expect_err("nothing to make it from");
    assert!(!error.is::<SizeChanged>(), "{error}");
    assert_same(&drawn, &expected);

    let (packets, times) = (0..whole.packets.len(), &whole.times());
    let expected = by_the_cpu(&mut screen, &whole, packets.clone());
    let mut decoder = maker.decoder().unwrap();
    let mut drawn = Vec::new();
    let by = (maker, &mut decoder);
    decode(by, (&whole, times), packets, |decoded| {
        drawn.push(screen.draw(decoded));
    })
    .unwrap();
    assert_same(&drawn, &expected);
}

/// The stream has the last word on how large its pictures are, not the file: the driver
/// hears nothing of those that aren't for the GPU.
#[cfg(any(windows, target_os = "linux"))]
#[test]
#[ignore = "the GPU's driver decodes: by hand, one at a time"]
fn what_the_stream_says_is_too_small_is_refused() {
    let _gpu = gpu();
    let file = include_bytes!("../../../../../../media_ffmpeg/tests/samples/vp9.packets");
    let track = &Track::read(Size::new(640, 360), file).unwrap();
    let (times, decoders, screen) = (&track.times(), decoders(), Screen::new(track));
    let maker = &screen.maker((DecodedBy::Hardware, &decoders), track);
    let mut decoder = maker.decoder().unwrap();
    let by = (maker, &mut decoder);
    let decoded = decode(by, (track, times), 0..1, |_| panic!("it isn't for the GPU"));
    assert!(decoded.is_err());
}

/// Those that aren't to be shown are decoded, as others are made from them: a file may
/// be cut anywhere, and a seek goes to a key of before that.
#[test]
#[ignore = "the GPU's driver decodes: by hand, one at a time"]
fn what_is_shown_may_start_after_a_key() {
    let _gpu = gpu();
    if has_decoder_of(&moving()) {
        starts_after_a_key((DecodedBy::Hardware, &decoders()));
    }
}

pub(super) fn starts_after_a_key(decoders: By<'_>) {
    let track = &moving();
    let mut screen = Screen::new(track);
    let packets = 0..track.packets.len();
    let mut expected = by_the_cpu(&mut screen, track, packets.clone());
    let is_shown = |time: &Duration| *time >= Duration::from_millis(7);
    expected.retain(|drawn| drawn.time.as_ref().is_some_and(is_shown));
    assert_eq!(expected.len(), packets.len() - 7);
    let times = track.times().into_iter();
    let times: Vec<_> = times.map(|time| time.filter(is_shown)).collect();
    let maker = &screen.maker(decoders, track);
    let mut decoder = maker.decoder().unwrap();
    let mut drawn = Vec::new();
    let by = (maker, &mut decoder);
    decode(by, (track, &times), packets, |decoded| {
        // It may come all the same.
        if decoded.time.is_some() {
            drawn.push(screen.draw(decoded));
        }
    })
    .unwrap();
    assert_same(&drawn, &expected);
}

/// As many at once as there may be, each on a thread of its own.
#[test]
#[ignore = "the GPU's driver decodes: by hand, one at a time"]
fn as_many_decoders_as_there_may_be_decode_at_once() {
    let _gpu = gpu();
    for track in [moving(), hidden()] {
        if has_decoder_of(&track) {
            decode_at_once((DecodedBy::Hardware, &decoders()), &track);
        }
    }
}

pub(super) fn decode_at_once(decoders: By<'_>, track: &Track) {
    let times = &track.times();
    let mut screen = Screen::new(track);
    let packets = 0..track.packets.len();
    let expected = by_the_cpu(&mut screen, track, packets.clone());
    let maker = &screen.maker(decoders, track);
    let most = maker.of.most(&maker.device.adapter_info(), track.codec);
    assert!(most > 1);
    // None begins before all are there, or goes before all are done, whatever
    // becomes of the others.
    let all_there = std::sync::Barrier::new(most);
    let last_of_each: Vec<Decoded> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..most)
            .map(|_| {
                scope.spawn(|| {
                    let mut made = maker.decoder();
                    let (mut count, mut last) = (0, None);
                    all_there.wait();
                    let decoded = made.as_mut().map(|decoder| {
                        let by = (maker, decoder);
                        decode(by, (track, times), packets.clone(), |decoded| {
                            count += 1;
                            last = Some(decoded);
                        })
                    });
                    all_there.wait();
                    decoded.unwrap().unwrap();
                    assert_eq!(count, track.packets.len());
                    last.unwrap()
                })
            })
            .collect();
        let joined = threads.into_iter().map(|thread| thread.join().unwrap());
        joined.collect()
    });
    let expected = &expected[expected.len() - 1..];
    for decoded in last_of_each {
        assert_same(&[screen.draw(decoded)], expected);
    }
}
