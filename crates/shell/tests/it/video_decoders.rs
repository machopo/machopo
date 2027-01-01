//! The two ends of a video that is decoded in Viz's process, against each other:
//! the renderer's (`renderer::video_decoder`), whose packets and pictures come
//! and go in any order, and Viz's (`viz::ClientVideoDecoders`), each on threads
//! of its own.

use std::collections::VecDeque;
use std::sync::{Arc, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use gfx::{Rect, Size};
use protocol::control_channel::SendError;
use protocol::video_decoder::{
    DecodedBy, DecodedPictureInfo, FromVideoDecoder, MAX_PICTURES_HELD, PictureSamples,
    ToVideoDecoder, VideoCodec, VideoDecoderConfig,
};
use protocol::viz::ChildProcessId;
use renderer::video_decoder::{
    DecoderChannel, GpuVideoDecoder, GpuVideoDecoders, HeldPicture, Over, Received, Sent, Wake,
};
use viz::{
    CantDecode, ClientVideoDecoders, Decoded, DecodedPlanes, DecodingDevice, GpuSharedImages,
    PictureDecoder, PictureDecoderFactory, UnfinishedPicture, VideoDecoders, WgpuRenderer,
};

/// How long what should come soon is waited for: much longer than it takes.
const LONG: Duration = Duration::from_secs(60);

pub(crate) fn wait_until(what: &str, is_so: impl Fn() -> bool) {
    let started = Instant::now();
    while !is_so() {
        assert!(started.elapsed() < LONG, "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// What a renderer's videos are decoded by in Viz's process: the renderer's end,
/// and Viz's, each with a thread that reads what the other says, as the IO
/// threads of the two processes do.
pub(crate) struct Decoders {
    of_renderer: GpuVideoDecoders,
    to_viz: Sender<Option<ToVideoDecoder>>,
    threads: Vec<JoinHandle<()>>,
}

/// What Viz's process says to the renderer.
enum ToRenderer {
    Said(FromVideoDecoder),
    Read(PictureSamples),
}

/// The renderer's channel to Viz's process. `None` is its end.
struct ToViz(Sender<Option<ToVideoDecoder>>);

impl DecoderChannel for ToViz {
    fn is_to_gpu_process(&self) -> bool {
        true
    }

    fn open_channel(&self) -> Option<u64> {
        Some(1)
    }

    fn send(&self, _: u64, msg: &ToVideoDecoder) -> Result<(), SendError> {
        let sent = self.0.send(Some(msg.clone()));
        sent.map_err(|_| SendError::Gone)
    }
}

impl Decoders {
    /// Those that `factory` makes, which leave their pictures where `images`
    /// are, once that is somewhere.
    pub(crate) fn new(
        images: &Arc<GpuSharedImages>,
        factory: impl PictureDecoderFactory + 'static,
    ) -> Self {
        wait_until("Viz has a GPU", || images.decoding_device().is_some());
        let of_viz = VideoDecoders::new(
            images.clone(),
            DecodedBy::Hardware,
            Box::new(factory),
            |_| (),
        );
        let (to_viz, from_renderer) = unbounded::<Option<ToVideoDecoder>>();
        let (to_renderer, from_viz) = unbounded();
        let process = ChildProcessId::BROWSER;
        // The renderer may have gone.
        let say = move |msg| drop(to_renderer.send(msg));
        let (tell, give) = (say.clone(), say);
        let mut of_client = ClientVideoDecoders::new(
            process,
            viz::AllVideoDecoders {
                hardware: Some(of_viz),
                software: None,
            },
            move |msg| tell(ToRenderer::Said(msg)),
            move |samples| give(ToRenderer::Read(samples)),
        );
        let of_renderer = GpuVideoDecoders::new(ToViz(to_viz.clone()));
        let its_own = of_renderer.clone();
        let viz_reads = std::thread::spawn(move || {
            while let Ok(Some(msg)) = from_renderer.recv() {
                of_client.received(msg).expect("what a renderer says");
            }
        });
        let renderer_reads = std::thread::spawn(move || {
            for msg in from_viz {
                match msg {
                    ToRenderer::Said(msg) => its_own.received(1, msg),
                    ToRenderer::Read(samples) => its_own.has_read(1, samples),
                }
            }
        });
        Self {
            of_renderer,
            to_viz,
            threads: vec![viz_reads, renderer_reads],
        }
    }

    /// One for a video of `codec`, of pictures of `size`, which `extra_data` comes
    /// before, and what is told whenever it has another answer.
    pub(crate) fn create(
        &self,
        codec: VideoCodec,
        size: Size,
        extra_data: &[u8],
    ) -> (GpuVideoDecoder, Receiver<()>) {
        let (wake, woken) = unbounded();
        let wake: Wake = Arc::new(move || {
            // Who plays it may have gone.
            let _ = wake.send(());
        });
        let decoder = self
            .of_renderer
            .create(DecodedBy::Hardware, codec, size, extra_data, wake);
        (decoder.expect("one to try"), woken)
    }
}

impl Drop for Decoders {
    fn drop(&mut self) {
        let _ = self.to_viz.send(None);
        for thread in self.threads.drain(..) {
            let ended = thread.join();
            if !std::thread::panicking() {
                ended.unwrap();
            }
        }
    }
}

/// Numbers that look random and are the same each run (xorshift64*).
struct Random(u64);

impl Random {
    fn below(&mut self, end: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) % end
    }
}

/// Makes decoders that do what their packets say: a packet's first byte is how
/// many pictures it gives, its second how many come at the end, and its third is
/// 1 if the driver fails at it.
#[derive(Clone, Default)]
struct Driver {
    /// Held weakly by each picture that something may read.
    out: Arc<()>,
}

struct Fake {
    device: DecodingDevice,
    /// What all its pictures are in, as nothing draws them.
    planes: [wgpu::Texture; 2],
    next: VecDeque<Option<Duration>>,
    at_the_end: VecDeque<Option<Duration>>,
    out: Arc<()>,
}

impl PictureDecoderFactory for Driver {
    #[expect(
        clippy::disallowed_methods,
        reason = "a test's decoder's, which nothing counts"
    )]
    fn create(
        &self,
        device: DecodingDevice,
        _: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        let plane = |side, format| {
            device.device().create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: side,
                    height: side,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        let planes = [
            plane(16, wgpu::TextureFormat::R8Unorm),
            plane(8, wgpu::TextureFormat::Rg8Unorm),
        ];
        Ok(Box::new(Fake {
            planes,
            device,
            next: VecDeque::new(),
            at_the_end: VecDeque::new(),
            out: self.out.clone(),
        }))
    }
}

impl PictureDecoder for Fake {
    fn send(&mut self, packet: &[u8], time: Option<Duration>) -> Result<(), CantDecode> {
        assert!(self.next.is_empty(), "asked for them all before");
        let [gives, keeps, fails] = packet.try_into()?;
        if fails == 1 {
            return Err("the driver fails".into());
        }
        self.next.extend((0..gives).map(|_| time));
        self.at_the_end.extend((0..keeps).map(|_| time));
        Ok(())
    }

    fn finish(&mut self) -> Result<(), CantDecode> {
        self.next.append(&mut self.at_the_end);
        Ok(())
    }

    fn receive(&mut self) -> Result<Option<Box<dyn UnfinishedPicture>>, CantDecode> {
        let Some(time) = self.next.pop_front() else {
            return Ok(None);
        };
        let [y, uv] = &self.planes;
        let size = Size::new(16, 16);
        let held: Weak<()> = Arc::downgrade(&self.out);
        let picture = self.device.picture(
            DecodedPlanes::Apart { y, uv },
            Rect::new(0, 0, size.width, size.height),
            held,
        );
        Ok(Some(Box::new(Decoded {
            picture: picture.ok_or("no picture")?,
            time,
            info: DecodedPictureInfo {
                size,
                pixel_aspect: None,
                matrix: 1,
                is_full_range: false,
            },
        })))
    }
}

/// A video, and what is to come of it.
struct Video {
    decoder: GpuVideoDecoder,
    woken: Receiver<()>,
    /// The times of the pictures that are to come of what it was sent.
    to_come: VecDeque<Duration>,
    /// Those of the pictures that come at the end.
    at_the_end: Vec<Duration>,
    /// Its pictures that are out.
    pictures: Vec<HeldPicture>,
    has_finished: bool,
    /// It said so, since the last packet.
    needs_packet: bool,
    /// The driver fails at something that it was sent, which nothing comes after.
    fails: bool,
    /// So it did, or was about to, before a reset, which may have come first.
    may_have_failed: bool,
}

impl Video {
    fn new(decoders: &Decoders) -> Self {
        let (decoder, woken) = decoders.create(VideoCodec::H264, Size::new(640, 360), &[]);
        Self {
            decoder,
            woken,
            to_come: VecDeque::new(),
            at_the_end: Vec::new(),
            pictures: Vec::new(),
            has_finished: false,
            needs_packet: true,
            fails: false,
            may_have_failed: false,
        }
    }

    /// Sends it a packet of `time`: what gives as many pictures, keeps as many,
    /// and may be one that the driver fails at.
    fn send(&mut self, time: Duration, gives: u8, keeps: u8, fails: bool) -> Result<(), Over> {
        let packet = [gives, keeps, u8::from(fails)];
        let sent = self.decoder.send(&packet, Some(time));
        // Its driver may have failed at this one by now.
        self.fails |= fails && sent != Ok(Sent::Full);
        if sent? == Sent::Full {
            assert!(!self.needs_packet || self.has_finished, "it takes one");
            return Ok(());
        }
        self.needs_packet = false;
        if self.fails {
            return Ok(());
        }
        self.to_come.extend((0..gives).map(|_| time));
        self.at_the_end.extend((0..keeps).map(|_| time));
        Ok(())
    }

    /// Takes its next picture, if there is one, or comes to be if it is waited
    /// for: whether there was.
    fn ask(&mut self, waits: bool) -> Result<bool, Over> {
        loop {
            match self.decoder.receive()? {
                Received::Picture(picture) => {
                    assert_eq!(Some(picture.time), self.to_come.pop_front());
                    self.pictures.push(picture.held);
                    assert!(self.pictures.len() <= MAX_PICTURES_HELD);
                    return Ok(true);
                }
                Received::NeedsPacket => {
                    assert!(self.to_come.is_empty(), "{:?} is to come", self.to_come);
                    self.needs_packet = true;
                    return Ok(false);
                }
                Received::Working if waits && self.pictures.len() < MAX_PICTURES_HELD => {
                    self.woken.recv_timeout(LONG).expect("it answers");
                }
                Received::Working => return Ok(false),
            }
        }
    }

    fn finish(&mut self) {
        self.decoder.finish();
        self.has_finished = true;
        // It doesn't come to that after a packet that the driver fails at.
        if !self.fails {
            self.to_come.extend(self.at_the_end.drain(..));
        }
    }

    fn reset(&mut self) {
        self.decoder.reset();
        self.has_finished = false;
        self.to_come.clear();
        self.at_the_end.clear();
        self.may_have_failed |= std::mem::take(&mut self.fails);
    }

    /// It can't go on. It gives those that it told of before that.
    fn end(mut self) -> Vec<HeldPicture> {
        while self.ask(true).is_ok() {
            self.pictures.truncate(3);
        }
        assert!(self.fails || self.may_have_failed, "nothing failed");
        assert!(self.may_have_failed || self.to_come.is_empty());
        self.pictures
    }
}

/// Has a few videos do so many things, which `seed` picks: how many pictures
/// they gave, how many of the videos were lost, and how many pictures were read.
fn play(decoders: &Decoders, seed: u64, things: u64) -> [usize; 3] {
    let mut random = Random(seed);
    let [mut given, mut lost, mut read] = [0; 3];
    let mut videos: Vec<_> = (0..3).map(|_| Video::new(decoders)).collect();
    // Of videos that are over. A few, as a decoder counts till its client has
    // none of its pictures.
    let mut left = Vec::new();
    let leave = |left: &mut Vec<_>, pictures| {
        left.extend(pictures);
        left.drain(..left.len().saturating_sub(3));
    };
    for n in 0..things {
        let which = random.below(3) as usize;
        let video = &mut videos[which];
        let is_lost = match random.below(100) {
            0..40 => {
                let gives = [1, 1, 1, 0, 2, 9][random.below(6) as usize];
                let keeps = u8::from(random.below(8) == 0);
                let fails = random.below(40) == 0;
                let sent = video.send(Duration::from_micros(n), gives, keeps, fails);
                sent.is_err()
            }
            does @ 40..75 => {
                let asked = video.ask(does < 60);
                given += usize::from(asked == Ok(true));
                asked.is_err()
            }
            // None if another of the renderer's threads is at one.
            75..80 => {
                let held = video.pictures.len().max(1) as u64;
                let picture = video.pictures.get(random.below(held) as usize);
                if let Some(samples) = picture.and_then(HeldPicture::read) {
                    assert_eq!(samples.len(), 16 * 16 * 3 / 2);
                    read += 1;
                }
                false
            }
            80..92 => {
                let held = video.pictures.len() as u64;
                if held > 0 {
                    drop(video.pictures.swap_remove(random.below(held) as usize));
                }
                false
            }
            92..95 => {
                video.finish();
                false
            }
            95..98 => {
                video.reset();
                false
            }
            // Closed whatever it is at.
            98 => {
                let closed = std::mem::replace(video, Video::new(decoders));
                leave(&mut left, closed.pictures);
                false
            }
            _ => {
                left.clear();
                false
            }
        };
        if is_lost {
            lost += 1;
            let before = std::mem::replace(video, Video::new(decoders));
            leave(&mut left, before.end());
        }
    }
    for mut video in videos {
        video.finish();
        loop {
            match video.ask(true) {
                Ok(true) => video.pictures.truncate(2),
                Ok(false) => break,
                Err(over) => {
                    assert_eq!(over, Over::Lost);
                    video.end();
                    break;
                }
            }
        }
    }
    [given, lost, read]
}

/// Whatever a renderer has its decoders do, and however their threads take
/// turns, each gives the pictures of its packets, each once, in turn, and none
/// of before a reset; it has room again for others, and all its pictures back;
/// a picture is read, one at a time; and neither end waits for ever, or is sent
/// what it doesn't take.
#[test]
fn whatever_a_renderer_does_each_picture_comes_once_and_goes_back() {
    let images = GpuSharedImages::new();
    let _viz = WgpuRenderer::offscreen(Size::new(16, 16), images.clone()).unwrap();
    let driver = Driver::default();
    let decoders = Decoders::new(&images, driver.clone());
    let play = |seed| play(&decoders, seed, 3000);
    let came = std::thread::scope(|scope| {
        let play = &play;
        let players = [1, 2, 3].map(|seed| scope.spawn(move || play(seed)));
        players.map(|player| player.join().unwrap())
    });
    let [given, lost, read] = [0, 1, 2].map(|n| came.iter().map(|came| came[n]).sum::<usize>());
    // How many are read is the others' doing too: one is at a time.
    assert!(
        given > 500 && lost > 0 && read > 0,
        "{given}, {lost}, {read}"
    );
    drop(decoders);
    wait_until("they have all their pictures back", || {
        Arc::weak_count(&driver.out) == 0
    });
}
