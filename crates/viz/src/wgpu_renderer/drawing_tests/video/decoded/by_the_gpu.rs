//! What the GPU decodes, against what the CPU does: each picture is drawn from
//! the texture that the driver left it in, and is to be the same to the last
//! pixel.
//!
//! A driver that goes wrong takes more than its process with it: one did till
//! the machine was started again. So none of these is run with the others, but
//! by hand, one after the other, on a GPU that has nothing else to decode.

use std::collections::VecDeque;
use std::ops::Range;
use std::time::Duration;

use protocol::BoundedBigBuffer;
use protocol::video_decoder::{DecodedPictureInfo, MAX_PICTURES_HELD, VideoDecoderConfig};

use super::*;
use crate::test_decoder::{PictureTextures, SoftwareDecoders, Track, grays, moving};
use crate::video_decoders::MOST_DECODERS;
use crate::{CantDecode, D3d12VideoDecoders, Decoded, PictureDecoder, PictureDecoderFactory};

/// The packet of [`moving`] that decoding may start at too: pictures shown
/// before its own come after it, and are made from others of before it.
const KEY_MIDWAY: usize = 9;

/// A picture as Viz draws it, and what its decoder says of it.
struct Drawn {
    time: Option<Duration>,
    info: DecodedPictureInfo,
    pixels: CopyOutputResult,
}

/// Shows the pictures of a track, each as large as it is.
struct Screen {
    display: Display<WgpuRenderer>,
    images: u64,
}

impl Screen {
    fn new(track: &Track) -> Self {
        let mut display = display(track.size);
        let quads = vec![video(area(track.size), WHOLE)];
        let page = frame(track.size, SharedQuadState::default(), quads);
        submit(&mut display, page);
        Self { display, images: 0 }
    }

    fn decoder(&self, of: &dyn PictureDecoderFactory, track: &Track) -> Box<dyn PictureDecoder> {
        let config = VideoDecoderConfig {
            extra_data: BoundedBigBuffer::try_copy_from_slice(track.extra_data).unwrap(),
            size: track.size,
        };
        of.create(device(&self.display), &config).unwrap()
    }

    fn draw(&mut self, decoded: Decoded) -> Drawn {
        let Decoded {
            picture,
            time,
            info,
        } = decoded;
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

/// Gives `decoder` those of `track`'s packets, each as the GPU may still be at
/// the picture of the one before, and `takes` each picture as it comes.
fn decode(
    decoder: &mut dyn PictureDecoder,
    track: &Track,
    packets: Range<usize>,
    mut takes: impl FnMut(Decoded),
) -> Result<(), CantDecode> {
    let mut unfinished = VecDeque::new();
    for at in packets {
        let time = Duration::from_millis(at as u64);
        decoder.send(track.packets[at], Some(time))?;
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

/// What the CPU makes of those of `track`'s packets.
fn by_the_cpu(screen: &mut Screen, track: &Track, packets: Range<usize>) -> Vec<Drawn> {
    let decoders = SoftwareDecoders::new(PictureTextures::Together);
    let mut decoder = screen.decoder(&decoders, track);
    let mut drawn = Vec::new();
    decode(&mut *decoder, track, packets, |decoded| {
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
    let (grays, moving) = (grays(), moving());
    let decoders = D3d12VideoDecoders::default();
    for (track, from) in [(&grays, 0), (&moving, 0), (&moving, KEY_MIDWAY)] {
        let mut screen = Screen::new(track);
        let packets = from..track.packets.len();
        let expected = by_the_cpu(&mut screen, track, packets.clone());
        assert!(expected.len() >= packets.len() - 3, "{}", expected.len());

        let mut decoder = screen.decoder(&decoders, track);
        let mut drawn = Vec::new();
        decode(&mut *decoder, track, packets.clone(), |decoded| {
            drawn.push(screen.draw(decoded));
        })
        .unwrap();
        assert_same(&drawn, &expected);

        let mut decoder = screen.decoder(&decoders, track);
        let (mut kept, mut drawn) = (VecDeque::new(), Vec::new());
        decode(&mut *decoder, track, packets, |decoded| {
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

/// As many at once as there may be, each on a thread of its own.
#[test]
#[ignore = "the GPU's driver decodes: by hand, one at a time"]
fn as_many_decoders_as_there_may_be_decode_at_once() {
    let _gpu = gpu();
    let track = &moving();
    let mut screen = Screen::new(track);
    let packets = 0..track.packets.len();
    let expected = by_the_cpu(&mut screen, track, packets.clone());
    let device = device(&screen.display);
    let config = VideoDecoderConfig {
        extra_data: BoundedBigBuffer::try_copy_from_slice(track.extra_data).unwrap(),
        size: track.size,
    };
    let decoders = D3d12VideoDecoders::default();
    // None begins before all are there, or goes before all are done, whatever
    // becomes of the others.
    let all_there = std::sync::Barrier::new(MOST_DECODERS);
    let last_of_each: Vec<Decoded> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..MOST_DECODERS)
            .map(|_| {
                scope.spawn(|| {
                    let mut made = decoders.create(device.clone(), &config);
                    let (mut count, mut last) = (0, None);
                    all_there.wait();
                    let decoded = made.as_mut().map(|decoder| {
                        decode(&mut **decoder, track, packets.clone(), |decoded| {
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
