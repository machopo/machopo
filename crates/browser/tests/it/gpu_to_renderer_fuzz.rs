//! A GPU process taken over, against a renderer's side of its channel to
//! it: the checks the fifth fuzzer runs
//! (`fuzz/fuzz_targets/gpu_to_renderer.rs`), which are these, so what it
//! finds is replayed here (`fuzz/regressions/gpu_to_renderer/`).
//!
//! The renderer's side is its own: its IO thread's end of the channel
//! (`renderer::serve_viz_channel`), its threads' way to Viz (`VizChannel`),
//! its videos' decoders (`GpuVideoDecoders`), what reads its 2D canvases
//! (`CanvasReadback`) and its compositor thread, on a platform within this process (`ipc::local`). The harness is what is around
//! it: the browser, which makes the channels and gives each of the two its
//! end, and the GPU process at the other end. The renderer has no local root,
//! so what Viz tells one's client is read, posted to the compositor thread and
//! let go there.
//!
//! An input is steps. The GPU process tells a sink's client what it likes
//! (made as its type says), or says it of a decoder, says how many of the
//! browser's grants Viz has, or sends bytes as they come, to whichever
//! destination; the browser tells the renderer of grants, or gives it a
//! channel to another GPU process; the renderer sends a sink a message, or a
//! tile's pixels in a region, or plays a video, which waits while there is no
//! GPU process, or reads a canvas.
//!
//! What it looks for: a panic, on the renderer's IO thread or its compositor
//! thread; a channel that is over for a message the renderer takes, or isn't
//! for one it doesn't; a message of the renderer's that waits though the GPU
//! process said Viz has the grants; a decoder that is sent what an honest
//! renderer would be ended for, or that doesn't have each of its pictures back
//! once; a video that waits, and doesn't hear of the next GPU process; and a renderer that, whatever a GPU process sent it, no longer hears
//! its browser, or doesn't draw by the next GPU process.

use std::collections::HashMap;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use compositor::{CompositorHandle, CompositorSender};
use crossbeam_channel::{Receiver, Sender, unbounded};
use ipc::codec::{self, NoRegions};
use ipc::core::channel::Gone;
use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Handler, IoLoop, Link, LoopHandle, Received};
use ipc::local::{self, Local};
use protocol::BoundedBigBuffer;
use protocol::control_channel::{self, SendError};
use protocol::frame_sink_channel::{self, TILE_REGION_LEN, VizChannel, to_gpu, to_renderer};
use protocol::gpu_channel::ToClient;
use protocol::gpu_raster::{CanvasRead, CanvasRows, GpuRasterClientMsg, GpuRasterMsg, ToGpuRaster};
use protocol::video_decoder::{
    DecodedBy, DecodedPictureInfo, FromVideoDecoder, MAX_PACKETS_ON_THE_WAY, PictureSamples,
    ToVideoDecoder, VideoCodec, VideoDecoderClientMsg, VideoDecoderMsg,
};
use protocol::viz::{
    CompositorFrameSinkMsg, DecodedPictureId, FrameSinkId, Mailbox, SharedImageFormat, ToSink,
    VideoDecoderId,
};
use protocol::webgl::FromWebGl;
use renderer::canvas_readback::CanvasReadback;
use renderer::video_decoder::{
    GpuVideoDecoder, GpuVideoDecoders, HeldPicture, Received as Answer, Sent,
};
use renderer::webgl::WebGlContexts;
use serde::Serialize;
use serde::ser::SerializeTuple;

use crate::fake_renderer::Given;
use crate::message_generator::{Context, generate};

/// Longer than the renderer's threads take to read a message on a machine
/// as busy as it gets: past it, what was to come of it didn't.
const WAIT: Duration = Duration::from_secs(30);

/// The renderer's sink.
const SINK: FrameSinkId = FrameSinkId {
    client_id: 2,
    sink_id: 1,
};

/// The most grants a step speaks of. More is what the harness ends an input
/// with, when all the renderer has still to send is to go.
const MOST_GRANTS: u64 = u64::MAX >> 1;

/// The most tiles an input has: they wait for the GPU process to have the
/// grants with their regions, and past what the channel has of those the
/// renderer would wait for one, as it is to.
const MOST_TILES: u32 = 64;

/// The most videos the renderer has at a time.
const MOST_VIDEOS: usize = 3;

/// What a decoder calls whenever it has another answer.
type Wake = Arc<dyn Fn() + Send + Sync>;

/// What an input came to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// How many of the GPU processes' messages the renderer took.
    pub taken: usize,
    /// How many of their channels were over for one it didn't take.
    pub ended: usize,
    /// How many of the renderer's messages for its sink the GPU processes
    /// heard.
    pub sent: usize,
    /// How many pictures the renderer's decoders gave it.
    pub pictures: usize,
    /// How many of them it read.
    pub read: usize,
    /// How many videos waited for a GPU process, and heard of one.
    pub waited: usize,
    /// How many canvases it read.
    pub canvases: usize,
}

/// `bytes` as they are, with nothing around them: a tuple of bytes is
/// each of them, as the channel's codec writes it.
struct Raw<'a>(&'a [u8]);

impl Serialize for Raw<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut tuple = serializer.serialize_tuple(self.0.len())?;
        for byte in self.0 {
            tuple.serialize_element(byte)?;
        }
        tuple.end()
    }
}

/// What a GPU process hears from the renderer.
#[derive(Debug, PartialEq)]
enum Heard {
    ToSink,
    AckRetired(u64),
    Over(Gone),
}

/// The GPU process's end of a channel to the renderer: what comes goes to
/// the harness, which may have gone on to another's.
struct GpuEnd {
    heard: Sender<Heard>,
    to_decoders: Sender<ToVideoDecoder>,
    reads: Sender<CanvasRead>,
}

impl Handler<Local> for GpuEnd {
    fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
        let heard = match message.destination() {
            to_gpu::FRAME_SINK => {
                message.decode::<ToSink>()?;
                Heard::ToSink
            }
            to_gpu::ACK_RETIRED => Heard::AckRetired(message.decode::<u64>()?),
            to_gpu::VIDEO_DECODER => {
                drop(self.to_decoders.send(message.decode()?));
                return Ok(());
            }
            to_gpu::GPU_RASTER => {
                let msg = message.decode::<ToGpuRaster>()?;
                assert_eq!(msg.check(), Ok(()));
                let GpuRasterMsg::Read(read) = msg.msg else {
                    panic!("{msg:?} as nothing is drawn");
                };
                // The harness may have gone on to another GPU process.
                self.reads.send(read).ok();
                return Ok(());
            }
            _ => return Err(BadMessage::Rejected),
        };
        drop(self.heard.send(heard));
        Ok(())
    }

    fn gone(&mut self, gone: Gone) {
        assert!(
            !matches!(gone, Gone::BadMessage(_)),
            "the renderer sent the GPU process what it doesn't take"
        );
        drop(self.heard.send(Heard::Over(gone)));
    }
}

/// The GPU process as the harness has it: its end of its channel to the
/// renderer, and what it hears there.
struct Gpu {
    link: Link<Local>,
    heard: Receiver<Heard>,
    to_decoders: Receiver<ToVideoDecoder>,
    reads: Receiver<CanvasRead>,
    decoders: HashMap<VideoDecoderId, Decoder>,
    /// The last that was made.
    made: Option<VideoDecoderId>,
}

/// A decoder there, or what was said to be one's.
#[derive(Default)]
struct Decoder {
    /// How many packets it was sent and hasn't said that it took.
    packets: usize,
    has_finished: bool,
    /// How many times the renderer has yet to say of each of its pictures that
    /// it is done with it.
    pictures: HashMap<u64, usize>,
}

/// A decoder that the renderer has none of: it gives back a picture of its as
/// it reads of it.
const NO_DECODER: VideoDecoderId = VideoDecoderId(u64::MAX);

const PICTURE_INFO: DecodedPictureInfo = DecodedPictureInfo {
    size: gfx::Size::new(640, 360),
    pixel_aspect: None,
    matrix: 1,
    is_full_range: false,
};

impl Gpu {
    /// Tells the renderer `msg`, which it takes.
    fn say(&mut self, msg: &FromVideoDecoder) {
        let decoder = self.decoders.entry(msg.decoder).or_default();
        match msg.msg {
            // There may be fewer than it says.
            VideoDecoderClientMsg::Taken { packets } => {
                decoder.packets = decoder.packets.saturating_sub(packets as usize);
            }
            VideoDecoderClientMsg::Picture { picture, .. } => {
                *decoder.pictures.entry(picture).or_default() += 1;
            }
            VideoDecoderClientMsg::Finished { .. } | VideoDecoderClientMsg::Lost => {}
        }
    }

    /// Hears all that the renderer has its decoders do by itself, and for what
    /// they have said: it has read that once it gives back what they say last.
    fn hear_decoders(&mut self) {
        let last = FromVideoDecoder {
            decoder: NO_DECODER,
            msg: VideoDecoderClientMsg::Picture {
                epoch: 0,
                picture: 0,
                time: Duration::ZERO,
                info: PICTURE_INFO,
            },
        };
        let sent = self.link.send(to_renderer::VIDEO_DECODER, &last);
        sent.expect("the channel is open");
        loop {
            let to_decoder = self.to_decoders.recv_timeout(WAIT);
            let ToVideoDecoder { decoder: id, msg } =
                to_decoder.expect("the GPU process hears the renderer");
            let decoder = self.decoders.entry(id).or_default();
            match msg {
                VideoDecoderMsg::Create(_) => self.made = Some(id),
                VideoDecoderMsg::Decode { .. } => {
                    assert!(!decoder.has_finished, "a packet after the last");
                    decoder.packets += 1;
                    assert!(decoder.packets <= MAX_PACKETS_ON_THE_WAY);
                }
                VideoDecoderMsg::Finish => decoder.has_finished = true,
                VideoDecoderMsg::Reset => decoder.has_finished = false,
                VideoDecoderMsg::Release { .. } if id == NO_DECODER => return,
                VideoDecoderMsg::Release { picture } => {
                    let held = decoder.pictures.get_mut(&picture);
                    let held = held.filter(|held| **held > 0);
                    *held.expect("a picture that the renderer was told of") -= 1;
                }
                VideoDecoderMsg::Read { .. } => panic!("who reads a picture waits for it"),
                VideoDecoderMsg::Close => {}
            }
        }
    }
}

/// A video that the renderer plays.
struct Video {
    id: VideoDecoderId,
    channel: u64,
    decoder: GpuVideoDecoder,
    /// Its decoder may have another answer than before.
    woken: Receiver<()>,
    has_finished: bool,
}

impl Video {
    /// Asks its decoder for all the pictures that it has.
    fn ask(&mut self) -> Vec<HeldPicture> {
        let mut pictures = Vec::new();
        loop {
            match self.decoder.receive() {
                Ok(Answer::Picture(picture)) => pictures.push(picture.held),
                Ok(Answer::NeedsPacket) if !self.has_finished => {
                    let sent = self.decoder.send(&[1], None);
                    assert!(matches!(sent, Ok(Sent::Taken) | Err(_)), "{sent:?}");
                    return pictures;
                }
                Ok(Answer::NeedsPacket | Answer::Working) | Err(_) => return pictures,
            }
        }
    }
}

/// The renderer's end of its channel to the browser: says back the number
/// it is told.
struct Echo(Link<Local>);

impl Handler<Local> for Echo {
    fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
        let number = message.decode::<u64>()?;
        self.0.send(0, &number).expect("the browser is there");
        Ok(())
    }

    fn gone(&mut self, _: Gone) {}
}

/// The browser's end of it.
struct Echoed(Sender<u64>);

impl Handler<Local> for Echoed {
    fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
        self.0
            .send(message.decode()?)
            .expect("the harness hears it");
        Ok(())
    }

    fn gone(&mut self, _: Gone) {}
}

/// An IO loop on a thread of its own.
struct Io {
    handle: LoopHandle<Local>,
    thread: JoinHandle<()>,
}

impl Io {
    fn new() -> Self {
        let (io, handle) = IoLoop::<Local>::new().expect("an IO loop");
        let thread = std::thread::spawn(move || io.run());
        Self { handle, thread }
    }

    /// Stops it: whether its thread ended without a panic.
    fn stop(self) -> bool {
        self.handle.stop();
        self.thread.join().is_ok()
    }
}

/// The renderer, and what is around it.
struct Renderer {
    /// The renderer's IO thread, and the one the ends of the others are
    /// served on.
    io: Io,
    others: Io,
    /// The renderer's threads' way to Viz, and its compositor thread.
    viz: VizChannel<Local>,
    to_compositor: CompositorSender,
    compositor: CompositorHandle,
    video_decoders: GpuVideoDecoders,
    webgl: WebGlContexts,
    canvases: CanvasReadback,
    videos: Vec<Video>,
    /// Pictures that its videos show.
    shown: Vec<HeldPicture>,
    /// What wakes the videos that wait for a GPU process, and what hears of it.
    waiting: Vec<(Wake, Receiver<()>)>,
    /// The renderer as whom the browser gives its ends of the channels.
    given_ends: local::Child,
    /// The browser's end of its channel to the renderer, and what the
    /// renderer says back there.
    browser: Link<Local>,
    echoed: Receiver<u64>,
    echoes: u64,
    /// None once the renderer ended its channel.
    gpu: Option<Gpu>,
    /// The number of the last channel, the grants the renderer knows of there
    /// and those the GPU process said Viz has, and how many messages for its
    /// sink the renderer sent by it and the GPU process heard.
    channel: u64,
    known: u64,
    granted: u64,
    posted: usize,
    heard: usize,
    /// The renderer's sink, for the messages made to name.
    given: Given,
    tiles: u32,
    outcome: Outcome,
}

impl Renderer {
    fn new() -> Self {
        let (io, others) = (Io::new(), Io::new());
        let (browser_end, renderer_end) = local::pair(None);
        let (browser, endpoint) = endpoint::endpoint(browser_end, control_channel::config(true));
        let (told, echoed) = unbounded();
        others.handle.serve(endpoint, Echoed(told));
        let (link, endpoint) = endpoint::endpoint(renderer_end, control_channel::config(false));
        io.handle.serve(endpoint, Echo(link));
        let (to_compositor, receiver) = compositor::channel();
        let compositor =
            CompositorHandle::spawn(receiver, 1, 1).expect("a compositor thread starts");
        let given_ends = local::Child::new(&io.handle, None);
        let mut given = Given::default();
        given.hear(&SINK);
        let viz = VizChannel::new();
        let mut renderer = Self {
            io,
            others,
            video_decoders: GpuVideoDecoders::new(viz.clone()),
            webgl: WebGlContexts::new(viz.clone()),
            canvases: CanvasReadback::new(viz.clone()),
            viz,
            to_compositor,
            compositor,
            videos: Vec::new(),
            shown: Vec::new(),
            waiting: Vec::new(),
            given_ends,
            browser,
            echoed,
            echoes: 0,
            gpu: None,
            channel: 0,
            known: 0,
            granted: 0,
            posted: 0,
            heard: 0,
            given,
            tiles: 0,
            outcome: Outcome::default(),
        };
        renderer.connect(0);
        renderer
    }

    /// The browser gives the renderer a channel to a GPU process, in place
    /// of the one it had, which has gone; Viz is to have `grants` of the
    /// renderer's there.
    fn connect(&mut self, grants: u64) {
        if let Some(before) = self.gpu.take() {
            before.link.close();
        }
        let gpu = local::Child::new(&self.others.handle, None);
        let ends = self
            .given_ends
            .host()
            .direct_channel(gpu.host(), frame_sink_channel::REGIONS)
            .expect("the browser makes the channel");
        let (link, endpoint) = gpu
            .given(ends.reader)
            .and_then(|end| end.into_endpoint(frame_sink_channel::config(true)))
            .expect("the GPU process is given its end");
        let (told, heard) = unbounded();
        let (told_decoders, to_decoders) = unbounded();
        let (asked, reads) = unbounded();
        let end = GpuEnd {
            heard: told,
            to_decoders: told_decoders,
            reads: asked,
        };
        self.others.handle.serve(endpoint, end);
        let end = self
            .given_ends
            .given(ends.writer)
            .expect("the renderer is given its end");
        let channel = renderer::serve_viz_channel(
            &self.io.handle,
            renderer::NewVizChannel {
                end,
                grants,
                webgl: true,
            },
            &self.viz,
            &self.video_decoders,
            &self.webgl,
            &self.canvases,
            self.to_compositor.clone(),
        )
        .expect("an end it was given");
        assert!(channel > self.channel, "{channel}, after {}", self.channel);
        for (_wake, woken) in self.waiting.drain(..) {
            assert_eq!(woken.try_recv(), Ok(()), "one that waits hears of it");
            self.outcome.waited += 1;
        }
        self.channel = channel;
        (self.known, self.granted) = (grants, 0);
        (self.posted, self.heard) = (0, 0);
        self.gpu = Some(Gpu {
            link,
            heard,
            to_decoders,
            reads,
            decoders: HashMap::new(),
            made: None,
        });
    }

    /// The browser tells the renderer it has given Viz `count` grants.
    fn grants_up_to(&mut self, count: u64) {
        self.viz.grants_up_to(count);
        self.known = self.known.max(count);
    }

    /// The GPU process sends `msg` to `destination`. The renderer takes it,
    /// if it is one the channel has there; if it isn't, the channel is over
    /// once this returns, and the renderer's browser is heard as before.
    fn gpu_sends<T: Serialize>(&mut self, destination: u32, msg: &T) {
        let Some(gpu) = &mut self.gpu else {
            return;
        };
        let payload = encoded(msg);
        let mut granted = self.granted;
        let mut of_decoder = None;
        let takes = match destination {
            to_renderer::CLIENT => codec::decode::<ToClient>(&payload, &mut NoRegions).is_ok(),
            to_renderer::GRANTED => match codec::decode::<u64>(&payload, &mut NoRegions) {
                Ok(count) if count > MOST_GRANTS => return,
                Ok(count) => {
                    granted = granted.max(count);
                    true
                }
                Err(_) => false,
            },
            to_renderer::VIDEO_DECODER => {
                of_decoder = codec::decode::<FromVideoDecoder>(&payload, &mut NoRegions).ok();
                // What the harness says itself.
                let of_none = |msg: &FromVideoDecoder| msg.decoder == NO_DECODER;
                if of_decoder.as_ref().is_some_and(of_none) {
                    return;
                }
                of_decoder.is_some()
            }
            to_renderer::PICTURE_SAMPLES => {
                codec::decode::<PictureSamples>(&payload, &mut NoRegions).is_ok()
            }
            to_renderer::WEBGL => codec::decode::<FromWebGl>(&payload, &mut NoRegions).is_ok(),
            to_renderer::GPU_RASTER => {
                codec::decode::<GpuRasterClientMsg>(&payload, &mut NoRegions).is_ok()
            }
            to_renderer::CANVAS_ROWS => {
                codec::decode::<CanvasRows>(&payload, &mut NoRegions).is_ok()
            }
            _ => false,
        };
        // Its own end refuses one too long.
        if gpu.link.send(destination, msg).is_err() {
            return;
        }
        if takes {
            self.outcome.taken += 1;
            self.granted = granted;
            if let Some(msg) = of_decoder {
                gpu.say(&msg);
                gpu.hear_decoders();
                let channel = self.channel;
                let is_its = |video: &&Video| (video.id, video.channel) == (msg.decoder, channel);
                if let Some(video) = self.videos.iter().find(is_its) {
                    let woken = video.woken.try_recv();
                    woken.expect("whoever plays the video hears of it");
                }
            } else if destination == to_renderer::PICTURE_SAMPLES {
                // It is read before a step asks for the same picture, or it would be
                // taken for the answer to that.
                gpu.hear_decoders();
            }
            self.hears_what_may_go();
            return;
        }
        let gone = self.hears_till(|heard| matches!(heard, Heard::Over(_)));
        assert_eq!(gone, Heard::Over(Gone::PeerClosed));
        self.gpu = None;
        self.outcome.ended += 1;
        // Read by its IO thread after the end of the channel was: the
        // renderer's threads have been told.
        self.hears_its_browser();
        assert_eq!(self.viz.ack_retired(0), Err(SendError::Gone));
        for video in &mut self.videos {
            assert!(video.decoder.receive().is_err(), "its decoder has gone");
        }
    }

    /// What the GPU process hears from the renderer, up to what `last` is.
    fn hears_till(&mut self, last: impl Fn(&Heard) -> bool) -> Heard {
        let gpu = self.gpu.as_ref().expect("a channel");
        loop {
            match gpu
                .heard
                .recv_timeout(WAIT)
                .expect("the GPU process hears the renderer")
            {
                heard if last(&heard) => return heard,
                Heard::ToSink => {
                    self.heard += 1;
                    self.outcome.sent += 1;
                }
                Heard::AckRetired(_) => {}
                Heard::Over(gone) => panic!("over for a message the renderer takes: {gone:?}"),
            }
        }
    }

    /// The GPU process hears all the renderer sent its sink, if it said Viz
    /// has every grant the renderer knows of: nothing waits then.
    fn hears_what_may_go(&mut self) {
        while self.granted >= self.known && self.heard < self.posted {
            let heard = self.hears_till(|heard| *heard == Heard::ToSink);
            assert_eq!(heard, Heard::ToSink);
            self.heard += 1;
            self.outcome.sent += 1;
        }
    }

    fn hears_its_browser(&mut self) {
        // One a step: never near the end of a `u64`.
        self.echoes = self.echoes.saturating_add(1);
        self.browser
            .send(0, &self.echoes)
            .expect("the renderer is there");
        assert_eq!(self.echoed.recv_timeout(WAIT), Ok(self.echoes));
    }

    /// The renderer sends its sink `msg`, which goes, or waits for the
    /// grants to, while there is a channel.
    fn sends(&mut self, msg: CompositorFrameSinkMsg) {
        let sent = self.viz.send_sink(ToSink {
            frame_sink_id: SINK,
            msg,
        });
        assert_eq!(sent.is_ok(), self.gpu.is_some(), "{sent:?}");
        if sent.is_ok() {
            self.posted += 1;
            self.hears_what_may_go();
        }
    }

    /// A tile's pixels, in a region of the channel's, waited for as a raster
    /// thread does.
    fn sends_a_tile(&mut self) {
        if self.tiles == MOST_TILES {
            return;
        }
        self.tiles = self.tiles.saturating_add(1);
        let region = self.viz.wait_region(TILE_REGION_LEN);
        assert_eq!(region.is_some(), self.gpu.is_some());
        if let Some(region) = region {
            self.sends(CompositorFrameSinkMsg::CreateSharedImage {
                mailbox: Mailbox(self.tiles.into()),
                size: gfx::Size::new(256, 256),
                format: SharedImageFormat::Rgba8Premul,
                pixels: region.into(),
            });
        }
    }

    /// The renderer begins a video, or goes on with one, as `bytes` say: what
    /// it does, with which, and with what. What it does says of a video that begins
    /// which format it is of.
    fn plays(&mut self, bytes: &[u8]) {
        let [does, which, rest @ ..] = bytes else {
            return;
        };
        let which = usize::from(*which) % MOST_VIDEOS;
        let Some(video) = self.videos.get_mut(which) else {
            let (wake, woken) = unbounded();
            // The video may have gone.
            let wake: Wake = Arc::new(move || {
                wake.send(()).ok();
            });
            let codec = match does % 2 {
                0 => VideoCodec::H264,
                _ => VideoCodec::Vp9,
            };
            let decoder = self.video_decoders.create(
                DecodedBy::Hardware,
                codec,
                PICTURE_INFO.size,
                rest,
                Arc::clone(&wake),
            );
            assert_eq!(decoder.is_ok(), self.gpu.is_some());
            if decoder.is_err() {
                self.waiting.push((wake, woken));
                return;
            }
            if let (Ok(decoder), Some(gpu)) = (decoder, &mut self.gpu) {
                gpu.hear_decoders();
                let id = gpu.made.take().expect("the GPU process is to make one");
                self.videos.push(Video {
                    id,
                    channel: self.channel,
                    decoder,
                    woken,
                    has_finished: false,
                });
                // For it to say more of, in the epoch that it is in.
                self.given.hear(&FromVideoDecoder {
                    decoder: id,
                    msg: VideoDecoderClientMsg::Finished { epoch: 0 },
                });
            }
            return;
        };
        match does % 9 {
            0..=2 => {
                // Told in the end if it isn't taken, or is lost.
                let _ = video.decoder.send(rest, Some(Duration::ZERO));
            }
            3 => {
                video.decoder.finish();
                video.has_finished = true;
            }
            4 => {
                video.decoder.reset();
                video.has_finished = false;
            }
            5 => {
                let pictures = video.ask();
                self.outcome.pictures += pictures.len();
                self.shown.extend(pictures);
            }
            6 => drop(self.shown.pop()),
            7 => drop(self.videos.remove(which)),
            _ => self.reads(rest),
        }
        if let Some(gpu) = &mut self.gpu {
            gpu.hear_decoders();
        }
    }

    /// The renderer reads the last of the pictures that it shows, and has what the
    /// GPU process says of that one: what it says before is made from `bytes`.
    fn reads(&mut self, bytes: &[u8]) {
        let (Some(held), Some(gpu)) = (self.shown.last(), &self.gpu) else {
            return;
        };
        let context = Context {
            given: &self.given,
            page: None,
        };
        let answers = |id: DecodedPictureId| {
            let samples = BoundedBigBuffer::try_copy_from_slice(bytes);
            let its_own = PictureSamples {
                picture: id,
                samples: samples.ok(),
            };
            let made = generate::<PictureSamples>(bytes, &context);
            let first = made.into_iter().chain([its_own.clone()]);
            let first = first.inspect(|answer| {
                let sent = gpu.link.send(to_renderer::PICTURE_SAMPLES, answer);
                sent.expect("the channel is open");
            });
            let to_all: Vec<_> = first.collect();
            let to_it = to_all.into_iter().find(|answer| answer.picture == id);
            to_it.expect("the last is").samples
        };
        let (read, answer) = std::thread::scope(|scope| {
            let read = scope.spawn(|| held.read());
            loop {
                // Nothing is asked of a GPU process that has gone.
                let is_over = read.is_finished();
                let asked = self.to_decoders_soon();
                if let Some(ToVideoDecoder { decoder, msg }) = asked {
                    let VideoDecoderMsg::Read { picture: number } = msg else {
                        panic!("{msg:?} as nothing is played");
                    };
                    let id = DecodedPictureId { decoder, number };
                    assert_eq!(id, held.id());
                    let answer = answers(id);
                    break (read.join().expect("it doesn't panic"), answer);
                }
                if is_over {
                    break (read.join().expect("it doesn't panic"), None);
                }
            }
        });
        let answer = answer.map(BoundedBigBuffer::into_bytes);
        assert_eq!(read, answer);
        self.outcome.read += usize::from(read.is_some());
    }

    /// The renderer reads a canvas's picture, which the GPU process says has rows as
    /// `bytes` say, each time that it is asked: a byte is how many, or that there are
    /// none or that they are no rows, and whether something else is said first, made
    /// from the bytes after. They are the next, as often as there are any.
    fn reads_a_canvas(&mut self, bytes: &[u8]) {
        // What is asked waits here for that, as all that goes there in order does.
        let known = self.known;
        if self.granted < known {
            self.gpu_sends(to_renderer::GRANTED, &known);
        }
        let size = gfx::Size::new(3, 5);
        let row = 3 * 4;
        let first = CanvasRead {
            sink: SINK,
            picture: Mailbox(1),
            from: 0,
        };
        let context = Context {
            given: &self.given,
            page: None,
        };
        // What the renderer has to have in the end: all rows, or nothing.
        let mut expected = Some(Vec::new());
        let mut bytes = bytes;
        let mut has_gone = false;
        let mut answer = |gpu: &Gpu, read: CanvasRead| {
            let (says, rest) = bytes.split_first().unwrap_or((&0xff, &[]));
            bytes = rest;
            if says & 0x80 != 0 && !rest.is_empty() {
                let made = generate::<CanvasRows>(rest, &context);
                // Not the answer itself.
                if let Some(made) = made.filter(|made| made.read != read) {
                    let sent = gpu.link.send(to_renderer::CANVAS_ROWS, &made);
                    sent.expect("the channel is open");
                }
            }
            if says & 0x40 != 0 {
                // It goes, and whoever reads hears of that.
                (expected, has_gone) = (None, true);
                gpu.link.close();
                return;
            }
            let rows = match says % 8 {
                0 => None,
                7 => Some(vec![*says; row + 1]),
                6 => Some(Vec::new()),
                rows => Some(vec![*says; usize::from(rows) * row]),
            };
            let so_far = expected.as_mut().expect("it asks for no more after that");
            assert_eq!(
                read,
                CanvasRead {
                    from: u32::try_from(so_far.len() / row).unwrap(),
                    ..first
                }
            );
            let left = size.checked_byte_size().unwrap() - so_far.len();
            match &rows {
                Some(rows) if rows.len() % row == 0 && (1..=left).contains(&rows.len()) => {
                    so_far.extend_from_slice(rows);
                }
                _ => expected = None,
            }
            let rows = rows.map(|rows| BoundedBigBuffer::try_new(rows).unwrap());
            let sent = gpu
                .link
                .send(to_renderer::CANVAS_ROWS, &CanvasRows { read, rows });
            sent.expect("the channel is open");
        };
        let pixels = std::thread::scope(|scope| {
            let read = scope.spawn(|| self.canvases.read(first, size));
            // Nothing is asked of a GPU process that has gone.
            while let Some(gpu) = self.gpu.as_ref().filter(|_| !read.is_finished()) {
                if let Ok(asked) = gpu.reads.recv_timeout(Duration::from_millis(1)) {
                    answer(gpu, asked);
                }
            }
            read.join().expect("it doesn't panic")
        });
        assert_eq!(pixels, expected.filter(|_| self.gpu.is_some()));
        self.outcome.canvases += usize::from(pixels.is_some());
        self.gpu.take_if(|_| has_gone);
    }

    /// What its decoders are told, if anything is soon.
    fn to_decoders_soon(&self) -> Option<ToVideoDecoder> {
        let gpu = self.gpu.as_ref()?;
        gpu.to_decoders.recv_timeout(Duration::from_millis(1)).ok()
    }

    /// The end of an input: the renderer draws by the channel it has, or by
    /// another when a GPU process's message ended that, its decoders have
    /// their pictures back, and none of its threads panicked.
    fn end(mut self) -> Outcome {
        if self.gpu.is_none() {
            self.connect(0);
        }
        // All it sent goes once the GPU process says Viz has every grant,
        // and it is read after all the GPU process sent before.
        self.viz.grants_up_to(u64::MAX);
        self.viz.ack_retired(u64::MAX).expect("the channel is open");
        let gpu = self.gpu.as_ref().expect("a channel");
        gpu.link
            .send(to_renderer::GRANTED, &u64::MAX)
            .expect("the channel is open");
        self.hears_till(|heard| *heard == Heard::AckRetired(u64::MAX));
        assert_eq!(self.heard, self.posted, "all it sent went");
        self.videos.clear();
        self.shown.clear();
        let gpu = self.gpu.as_mut().expect("a channel");
        gpu.hear_decoders();
        for decoder in gpu.decoders.values() {
            let mut held = decoder.pictures.values();
            assert!(held.all(|held| *held == 0), "it has all its pictures back");
        }
        self.hears_its_browser();
        assert!(self.io.stop(), "the renderer's IO thread panicked");
        assert!(self.others.stop(), "a thread of the harness's panicked");
        assert!(self.compositor.shutdown(), "the compositor thread panicked");
        self.outcome
    }
}

/// The bytes the channel's codec writes `msg` as.
fn encoded<T: Serialize>(msg: &T) -> Vec<u8> {
    let mut payload = Vec::new();
    codec::encode(msg, &mut NoRegions, &mut payload).expect("it serializes");
    payload
}

/// One input: steps of an operation, a length (two bytes) and that many
/// bytes, which a message is made from.
pub fn run(data: &[u8]) -> Outcome {
    let mut renderer = Renderer::new();
    let mut rest = data;
    while let [op, low, high, after @ ..] = rest {
        let len = usize::from(u16::from_le_bytes([*low, *high])).min(after.len());
        let (bytes, after) = after.split_at(len);
        rest = after;
        let first = bytes.first().copied().unwrap_or(0);
        match op % 11 {
            // Viz tells a sink's client something, made.
            0 | 1 => {
                let context = Context {
                    given: &renderer.given,
                    page: None,
                };
                if let Some(msg) = generate::<ToClient>(bytes, &context) {
                    renderer.gpu_sends(to_renderer::CLIENT, &msg);
                }
            }
            // The GPU process says how many grants Viz has: few, as the
            // browser gives, or any number.
            2 => renderer.gpu_sends(to_renderer::GRANTED, &u64::from(first % 8)),
            // Bytes as they come, to the destination the first is: one of
            // the renderer's, or one it hasn't.
            3 | 4 => {
                let (destination, payload) = bytes
                    .split_first()
                    .map_or((to_renderer::CLIENT, bytes), |(first, payload)| {
                        (u32::from(*first), payload)
                    });
                renderer.gpu_sends(destination, &Raw(payload));
            }
            // The browser tells the renderer it has so many grants.
            5 => renderer.grants_up_to(u64::from(first % 8)),
            // The renderer sends its sink a message, or a tile.
            6 => {
                if first % 2 == 0 {
                    renderer.sends(CompositorFrameSinkMsg::SetNeedsBeginFrame(true));
                } else {
                    renderer.sends_a_tile();
                }
            }
            // Another GPU process in place of the one there was.
            7 => renderer.connect(u64::from(first % 8)),
            // A decoder says something, made.
            8 => {
                let context = Context {
                    given: &renderer.given,
                    page: None,
                };
                if let Some(msg) = generate::<FromVideoDecoder>(bytes, &context) {
                    renderer.gpu_sends(to_renderer::VIDEO_DECODER, &msg);
                }
            }
            // The renderer plays a video.
            9 => renderer.plays(bytes),
            _ => renderer.reads_a_canvas(bytes),
        }
    }
    renderer.end()
}

/// An operation's step: `op`, and `payload`'s length and bytes.
fn step(op: u8, payload: &[u8]) -> Vec<u8> {
    let mut step = vec![op];
    step.extend_from_slice(
        &u16::try_from(payload.len())
            .expect("a short payload")
            .to_le_bytes(),
    );
    step.extend_from_slice(payload);
    step
}

#[test]
fn an_inputs_steps_are_taken() {
    let outcome = |taken, ended, sent| Outcome {
        taken,
        ended,
        sent,
        pictures: 0,
        read: 0,
        waited: 0,
        canvases: 0,
    };
    assert_eq!(run(&[]), Outcome::default());
    // What Viz tells a sink's client, and how many grants it has.
    let lost = encoded(&ToClient {
        frame_sink_id: SINK,
        msg: protocol::viz::CompositorFrameSinkClientMsg::ContextLost,
    });
    let told = step(3, &[&[0][..], &lost].concat());
    let granted = step(3, &[&[1][..], &encoded(&1_u64)].concat());
    assert_eq!(run(&told), outcome(1, 0, 0));
    assert_eq!(run(&granted), outcome(1, 0, 0));
    assert_eq!(run(&step(2, &[1])), outcome(1, 0, 0));
    // The renderer's message and its tile, the GPU process saying Viz has
    // the grant they wait for.
    let sends = [step(6, &[0]), step(6, &[1])].concat();
    assert_eq!(run(&sends), outcome(0, 0, 2));
    let waited = [step(5, &[1]), sends.clone(), granted].concat();
    assert_eq!(run(&waited), outcome(1, 0, 2));
    // What waited for one GPU process to have the grants doesn't go to the
    // next.
    let replaced = [step(5, &[1]), sends.clone(), step(7, &[1])].concat();
    assert_eq!(run(&replaced), outcome(0, 0, 0));
    // What needed none went to the first.
    let went = [sends.clone(), step(7, &[1])].concat();
    assert_eq!(run(&went), outcome(0, 0, 2));
    // Bytes that are no message, of a client or of the grants, and a
    // destination there is none of: the channel is over, and what either
    // sends after goes nowhere, till there is another.
    for bad in [&[0, 0xff, 0xff, 0xff][..], &[1], &[9, 1]] {
        let bad = step(3, bad);
        let after = [bad.clone(), told.clone(), sends.clone()].concat();
        assert_eq!(run(&after), outcome(0, 1, 0), "{bad:?}");
        let again = [after, step(7, &[0]), told.clone(), sends.clone()].concat();
        assert_eq!(run(&again), outcome(1, 1, 2), "{bad:?}");
        // Nothing waits for the grants of a channel that is over.
        let waits = [step(5, &[1]), bad.clone(), sends.clone()].concat();
        assert_eq!(run(&waits), outcome(0, 1, 0), "{bad:?}");
    }
}

#[test]
fn a_video_is_played_whatever_its_decoder_says() {
    // What the renderer does with its first video.
    let plays = |does: u8| step(9, &[does, 0, 1]);
    let [sends, finishes, resets, asks, lets_go, ends] = [0, 3, 4, 5, 6, 7].map(plays);
    let begins = sends.clone();
    let says = |msg| {
        let decoder = VideoDecoderId(0);
        let msg = encoded(&FromVideoDecoder { decoder, msg });
        step(3, &[&[2][..], &msg].concat())
    };
    let taken = says(VideoDecoderClientMsg::Taken { packets: u32::MAX });
    let picture = |epoch| {
        says(VideoDecoderClientMsg::Picture {
            epoch,
            picture: 5,
            time: Duration::from_secs(1),
            info: PICTURE_INFO,
        })
    };
    let finished = says(VideoDecoderClientMsg::Finished { epoch: 0 });
    let lost = says(VideoDecoderClientMsg::Lost);
    let another = step(7, &[0]);
    let run_all = |steps: &[&Vec<u8>]| {
        let steps: Vec<u8> = steps.iter().flat_map(|step| step.iter().copied()).collect();
        let outcome = run(&steps);
        assert_eq!((outcome.ended, outcome.sent), (0, 0), "{outcome:?}");
        (outcome.taken, outcome.pictures)
    };
    let picture_of_first = picture(0);
    // More packets than there is room for, and as many again.
    let sends_many = sends.repeat(6);
    let input = [
        &begins,
        &sends_many,
        &picture_of_first,
        &taken,
        &sends_many,
        &asks,
        &lets_go,
    ];
    assert_eq!(run_all(&input), (2, 1));
    // One number for two of them, both of which are the renderer's.
    let input = [
        &begins,
        &sends,
        &picture_of_first,
        &picture_of_first,
        &asks,
        &ends,
    ];
    assert_eq!(run_all(&input), (2, 2));
    // Those of before a reset, or after the decoder's end, are of no use.
    let input = [
        &begins,
        &sends,
        &picture_of_first,
        &resets,
        &picture_of_first,
        &asks,
        &ends,
        &picture_of_first,
    ];
    assert_eq!(run_all(&input), (3, 0));
    let of_second = picture(1);
    let input = [&begins, &sends, &resets, &of_second, &taken, &asks];
    assert_eq!(run_all(&input), (2, 1));
    // That it has finished is said to one that wasn't told to: it still takes
    // a packet, as `asks` sees to.
    let input = [&begins, &finished, &asks, &finishes, &finished, &asks];
    assert_eq!(run_all(&input), (2, 0));
    // Of one that is lost those that it told of can still be shown.
    let input = [&begins, &sends, &picture_of_first, &lost, &asks, &sends];
    assert_eq!(run_all(&input), (2, 1));
    // They go with their GPU process.
    let input = [&begins, &sends, &picture_of_first, &asks, &another, &sends];
    assert_eq!(run_all(&input), (1, 1));
    // The next one says that it has one of theirs: it has that back.
    let input = [&begins, &another, &picture_of_first, &asks];
    assert_eq!(run_all(&input), (1, 0));
}

/// One that begins while there is no GPU process hears of the next, once.
#[test]
fn a_video_that_waits_hears_of_the_next_gpu_process() {
    let begins = step(9, &[0, 0, 1]);
    let another = step(7, &[0]);
    let ends_the_channel = step(3, &[3, 7]);
    let input = [
        &ends_the_channel,
        &begins,
        &begins,
        &another,
        &another,
        &begins,
    ];
    let outcome = run(&input.map(Vec::as_slice).concat());
    assert_eq!((outcome.ended, outcome.waited), (1, 2), "{outcome:?}");
}

/// A picture is read as the GPU process that has it says, whatever that says before;
/// and one whose GPU process has gone isn't.
#[test]
fn a_picture_is_read_whatever_else_is_said() {
    let plays = |does: u8| step(9, &[does, 0, 1]);
    let info = PICTURE_INFO;
    let picture = VideoDecoderClientMsg::Picture {
        epoch: 0,
        picture: 5,
        time: Duration::ZERO,
        info,
    };
    let picture = encoded(&FromVideoDecoder {
        decoder: VideoDecoderId(0),
        msg: picture,
    });
    let picture = step(3, &[&[2][..], &picture].concat());
    let (begins, asks) = (plays(0), plays(5));
    let shows = [&begins[..], &begins, &picture, &asks].concat();
    let reads = |seed| {
        let bytes = crate::message_generator::bytes(seed, 64);
        step(9, &[&[8, 0][..], &bytes].concat())
    };
    let many: Vec<u8> = (0..20).flat_map(reads).collect();
    // What no one asked for is taken, and what isn't one ends the channel.
    let unasked = encoded(&PictureSamples {
        picture: DecodedPictureId {
            decoder: VideoDecoderId(0),
            number: 5,
        },
        samples: None,
    });
    let unasked = step(3, &[&[3][..], &unasked].concat());
    let outcome = run(&[&shows[..], &unasked, &many].concat());
    assert_eq!((outcome.taken, outcome.ended, outcome.read), (2, 0, 20));
    let another = step(7, &[0]);
    let outcome = run(&[&shows[..], &another, &many].concat());
    assert_eq!((outcome.ended, outcome.read), (0, 0));
    let outcome = run(&[&shows[..], &step(3, &[3, 7]), &many].concat());
    assert_eq!((outcome.ended, outcome.read), (1, 0));
}

/// A canvas is read in as many parts as the GPU process gives, whatever else that says; or
/// not at all, if that says so, gives what are no rows or too many, or has gone.
#[test]
fn a_canvas_is_read_whatever_else_is_said() {
    let reads = |says: &[u8]| step(10, says);
    let another = step(7, &[0]);
    let canvases = |steps: &[&[u8]]| {
        let outcome = run(&steps.concat());
        (outcome.ended, outcome.canvases)
    };
    for (says, are_read) in [
        (&[5][..], true),
        (&[1, 2, 2], true),
        (&[4, 1], true),
        (&[0], false),
        (&[2, 0], false),
        (&[6], false),
        (&[7], false),
        (&[4, 2], false),
    ] {
        let read = usize::from(are_read);
        assert_eq!(canvases(&[&reads(says)]), (0, read), "{says:?}");
        // One after another, by whichever channel.
        let twice = [&reads(says)[..], &reads(&[5]), &another, &reads(says)];
        assert_eq!(canvases(&twice), (0, 1 + 2 * read), "{says:?}");
    }
    for goes in [&[0x40][..], &[3, 0x40]] {
        let steps = [&reads(goes)[..], &reads(&[5]), &another, &reads(&[5])];
        assert_eq!(canvases(&steps), (0, 1), "{goes:?}");
    }
    let gone = step(3, &[3, 7]);
    assert_eq!(canvases(&[&gone, &reads(&[5])]), (1, 0));
    assert_eq!(canvases(&[&gone, &another, &reads(&[5])]), (1, 1));
    // What it asks goes once Viz has every grant that the renderer knows of.
    let grants = step(5, &[3]);
    assert_eq!(canvases(&[&grants, &reads(&[5])]), (0, 1));
    // What no one asked for is taken.
    let made = |seed| {
        let mut says = crate::message_generator::bytes(seed, 64);
        says[0] = 0x80 | 5;
        reads(&says)
    };
    let many: Vec<u8> = (0..20).flat_map(made).collect();
    assert_eq!(canvases(&[&many]), (0, 20));
}

#[test]
fn made_messages_are_ones_the_renderer_takes() {
    let mut taken = 0;
    for seed in 0..50 {
        let steps: Vec<u8> = (0..4)
            .flat_map(|n| step(0, &crate::message_generator::bytes(seed * 4 + n, 64)))
            .collect();
        let outcome = run(&steps);
        assert_eq!(outcome.ended, 0, "{outcome:?}");
        taken += outcome.taken;
    }
    assert!(taken > 100, "{taken}");
}

#[test]
fn made_messages_are_of_the_videos_the_renderer_plays() {
    let (mut taken, mut pictures) = (0, 0);
    for seed in 0..50 {
        let bytes = |n| crate::message_generator::bytes(seed * 40 + u64::from(n), 64);
        let steps: Vec<u8> = (0..40_u8)
            .flat_map(|n| step(8 + n % 2, &bytes(n)))
            .collect();
        let outcome = run(&steps);
        assert_eq!(outcome.ended, 0, "{outcome:?}");
        taken += outcome.taken;
        pictures += outcome.pictures;
    }
    assert!(taken > 500, "{taken}");
    assert!(pictures > 10, "{pictures}");
}

#[test]
fn regressions_run() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/regressions/gpu_to_renderer");
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "bin") {
            run(&std::fs::read(&path).unwrap());
        }
    }
}
