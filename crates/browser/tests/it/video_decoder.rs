//! A video that the GPU process decodes for a renderer in a process of its own:
//! the renderer sends it there still compressed, by its own channel, and names
//! the pictures that come of it for Viz to draw. Both are this test binary
//! started again (`gpu_process::child`, `renderer_process::child`): the GPU
//! process with a decoder that works on the CPU in the place of a GPU's, and the
//! renderer with the real `GpuVideoDecoders` and nothing else of a renderer's.

use std::sync::Arc;
use std::time::{Duration, Instant};

use browser::GpuHost;
use compositor::CompositorSender;
use crossbeam_channel::{Receiver, Sender, unbounded};
use gfx::{RectF, Size};
use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Handler, IoLoop, Link, LoopHandle, Received};
use ipc::platform::{Channel, Child};
use protocol::BoundedVec;
use protocol::control_channel::{config, to_renderer};
use protocol::frame_sink_channel::{FromBrowser, VizChannel};
use protocol::video_decoder::{DecodedBy, DecodedPictureInfo, VideoCodec};
use protocol::viz::{
    ChildProcessId, CompositorFrameSinkMsg, CompositorFrameSinkSender, FrameSinkClient,
    LocalSurfaceId, Mailbox, Material, SinkGrant, VideoFrame, VideoStreamId, VizHostMsg, VizMsg,
    YuvColorSpace, YuvMatrix, YuvRange,
};
use renderer::canvas_readback::CanvasReadback;
use renderer::video_decoder::{
    GpuPicture, GpuVideoDecoder, GpuVideoDecoders, HeldPicture, Over, Received as Answer, Sent,
};
use renderer::webgl::WebGlContexts;
use viz::test_decoder::{Track, grays, nth_gray};

use crate::gpu_process::{ROOT, copy_hearing, frame, launched, next};
use crate::navigation::TIMEOUT;
use crate::renderer_process::process_as;

/// What the output of Viz is: all of it shows the video.
const OUTPUT: Size = Size::new(4, 2);

/// What the renderer exits with once its decoder has gone with the GPU process.
const ITS_DECODER_IS_LOST: i32 = 10;

/// The renderer's IO thread: it has the channel to the GPU process, and hears
/// from the test which picture it is to show.
struct FromTest {
    io: LoopHandle<Channel>,
    viz: VizChannel<Channel>,
    video_decoders: GpuVideoDecoders,
    to_compositor: CompositorSender,
    show: Sender<u64>,
}

impl Handler<Channel> for FromTest {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        if message.destination() == to_renderer::MAIN {
            let picture = message.decode::<u64>()?;
            self.show.send(picture).expect("the renderer plays");
            return Ok(());
        }
        match message.decode::<FromBrowser>()? {
            FromBrowser::Channel { end, grants, webgl } => {
                assert!(!webgl, "nobody said that a driver draws it");
                let to_compositor = self.to_compositor.clone();
                let (viz, decoders) = (&self.viz, &self.video_decoders);
                let contexts = WebGlContexts::new(viz.clone());
                renderer::serve_viz_channel(
                    &self.io,
                    renderer::NewVizChannel { end, grants, webgl },
                    viz,
                    decoders,
                    &contexts,
                    &CanvasReadback::new(viz.clone()),
                    to_compositor,
                )
                .ok_or(BadMessage::Rejected)?;
            }
            FromBrowser::GrantsUpTo(grants) => self.viz.grants_up_to(grants),
            FromBrowser::ViaBrowser => panic!("there is no Viz in the test"),
        }
        Ok(())
    }
}

/// The renderer's process, as its videos are decoded: its channel to the GPU
/// process, its decoders there, and what the test has it do, which comes once it has
/// that channel. All as long as the last is there.
fn connected() -> (
    VizChannel<Channel>,
    GpuVideoDecoders,
    Receiver<u64>,
    impl Sized,
) {
    let channel = ipc::platform::inherited().expect("its end of the channel");
    let (link, endpoint) = endpoint::endpoint(channel, config(false));
    let (io, io_handle) = IoLoop::new().expect("a way to wait");
    let viz = VizChannel::new();
    let video_decoders = GpuVideoDecoders::new(viz.clone());
    let (to_compositor, from_viz) = compositor::channel();
    let (show, to_show) = unbounded();
    let from_test = FromTest {
        io: io_handle.clone(),
        viz: viz.clone(),
        video_decoders: video_decoders.clone(),
        to_compositor,
        show,
    };
    io_handle.serve(endpoint, from_test);
    std::thread::spawn(move || io.run());
    (viz, video_decoders, to_show, (link, from_viz))
}

/// The renderer's process, which plays [`grays`].
pub(crate) fn plays() -> ! {
    let (viz, video_decoders, to_show, _held) = connected();
    let mut n = to_show.recv_timeout(TIMEOUT).expect("the first to show");
    let mut player = Player::new(&video_decoders);
    let sink = CompositorFrameSinkSender::direct(viz).for_sink(ROOT);
    let stream = VideoStreamId(3);
    let video = Material::Video {
        stream,
        uv_rect: RectF::new(0.0, 0.0, 1.0, 1.0),
    };
    let send = |msg| sink.send(msg).expect("Viz takes it");
    send(CompositorFrameSinkMsg::SubmitCompositorFrame {
        local_surface_id: LocalSurfaceId::default(),
        frame: frame(1, OUTPUT, video, Vec::new()),
    });
    let mut shown = None;
    let mut left = player.track.packets.len();
    while left > 0 {
        let GpuPicture { time, info, held } = player.next().expect("one more");
        assert_eq!(time, Duration::from_secs(n));
        let expected = DecodedPictureInfo {
            size: player.track.size,
            pixel_aspect: None,
            matrix: 1,
            is_full_range: false,
        };
        assert_eq!(info, expected);
        // Once Viz has an image of it, or before that, as the last is: the GPU
        // process goes when that is seen.
        let is_read_later = n % 2 == 0 && left > 1;
        if !is_read_later {
            assert_reads(&held, info.size, nth_gray(n as usize));
        }
        send(CompositorFrameSinkMsg::CreateDecodedImage {
            mailbox: Mailbox(n),
            picture: held.id(),
            color_space: YuvColorSpace {
                matrix: YuvMatrix::Bt709,
                range: YuvRange::Limited,
            },
        });
        let frame = VideoFrame {
            image: Mailbox(n),
            show_at: ipc::TimeTicks::now(),
        };
        send(CompositorFrameSinkMsg::SetVideoFrames {
            stream,
            frames: BoundedVec::try_new(vec![frame]).expect("room for one"),
        });
        if is_read_later {
            assert_reads(&held, info.size, nth_gray(n as usize));
        }
        // Its decoder may have the one before again, once Viz hears that its
        // image is gone.
        if let Some((mailbox, held)) = shown.replace((Mailbox(n), held)) {
            send(CompositorFrameSinkMsg::DestroySharedImage { mailbox });
            drop(held);
        }
        left -= 1;
        if left > 0 {
            n = to_show.recv_timeout(TIMEOUT).expect("the next to show");
        }
    }
    let lost = player.next().is_err();
    std::process::exit(if lost { ITS_DECODER_IS_LOST } else { 9 });
}

/// The renderer's process, which reads pictures as large as videos have, and says
/// how long that takes.
pub(crate) fn measures() -> ! {
    const TIMES: usize = 120;
    let (_viz, video_decoders, to_start, _held) = connected();
    to_start.recv_timeout(TIMEOUT).expect("it is to start");
    let ms = |time: Duration| time.as_secs_f64() * 1000.0;
    for (name, size) in [
        ("1080p", Size::new(1920, 1080)),
        ("4K", Size::new(3840, 2160)),
    ] {
        let (wakes, woken) = unbounded();
        let wake = Arc::new(move || wakes.send(()).unwrap_or_default());
        let decoder = video_decoders.create(DecodedBy::Hardware, VideoCodec::H264, size, &[], wake);
        let mut decoder = decoder.expect("one to try");
        for every in [Duration::ZERO, Duration::from_millis(16)] {
            let mut took: Vec<Duration> = (0..TIMES)
                .map(|_| {
                    std::thread::sleep(every);
                    let sent = decoder.send(&[0], Some(Duration::ZERO));
                    assert_eq!(sent, Ok(Sent::Taken));
                    let picture = loop {
                        match decoder.receive() {
                            Ok(Answer::Picture(picture)) => break picture,
                            Ok(_) => woken.recv_timeout(TIMEOUT).expect("it answers"),
                            Err(over) => panic!("its decoder: {over:?}"),
                        }
                    };
                    let started = Instant::now();
                    let samples = picture.held.read();
                    let took = started.elapsed();
                    assert_are(&samples.expect("the GPU process answers"), size, 235);
                    took
                })
                .collect();
            took.sort_unstable();
            println!(
                "{name}, one every {} ms: {:.2} ms, nine of ten within {:.2} ms, {:.2} ms at most",
                every.as_millis(),
                ms(took[TIMES / 2]),
                ms(took[TIMES * 9 / 10]),
                ms(took[TIMES - 1]),
            );
        }
    }
    std::process::exit(0);
}

/// `held`, of `size`, is read as `gray` all over.
fn assert_reads(held: &HeldPicture, size: Size, gray: u8) {
    assert_are(&held.read().expect("the GPU process answers"), size, gray);
}

/// `samples` are those of a picture of `size` that is `gray` all over.
fn assert_are(samples: &[u8], size: Size, gray: u8) {
    let (y, uv) = samples.split_at((size.width * size.height) as usize);
    assert_eq!(uv.len(), y.len() / 2);
    let are = |samples: &[u8], gray: u8| samples.iter().all(|one| one.abs_diff(gray) <= 1);
    assert!(are(y, gray) && are(uv, 128), "{gray}: {:?}", &y[..4]);
}

/// Who plays a video in the renderer.
struct Player {
    track: Track,
    /// How many packets were sent.
    sent: usize,
    decoder: GpuVideoDecoder,
    /// The decoder has another answer than before.
    woken: Receiver<()>,
}

impl Player {
    fn new(video_decoders: &GpuVideoDecoders) -> Self {
        let track = grays();
        let (wakes, woken) = unbounded();
        let wake = move || {
            wakes.send(()).ok();
        };
        let wake = Arc::new(wake);
        let decoder = video_decoders.create(
            DecodedBy::Hardware,
            track.codec,
            track.size,
            track.extra_data,
            wake,
        );
        Self {
            decoder: decoder.expect("one to try"),
            track,
            sent: 0,
            woken,
        }
    }

    /// The next picture, once there is one. After the last there is none, till
    /// the decoder is lost.
    fn next(&mut self) -> Result<GpuPicture, Over> {
        loop {
            if let Answer::Picture(picture) = self.decoder.receive()? {
                return Ok(picture);
            }
            while let Some(packet) = self.track.packets.get(self.sent) {
                let time = Duration::from_secs(self.sent as u64);
                if self.decoder.send(packet, Some(time))? == Sent::Full {
                    break;
                }
                self.sent += 1;
            }
            if self.sent == self.track.packets.len() {
                self.decoder.finish();
            }
            self.woken.recv_timeout(TIMEOUT).expect("it answers");
        }
    }
}

/// Reads what the renderer sends its browser, which is nothing.
struct Browser;

impl Handler<Channel> for Browser {
    fn message(&mut self, _: Received<'_, Channel>) -> Result<(), BadMessage> {
        Err(BadMessage::Rejected)
    }
}

/// A GPU process of `gpu`'s role, and a renderer process of `role`'s that has a
/// channel to it.
struct Processes {
    host: GpuHost,
    from_viz: Receiver<VizHostMsg>,
    renderer: Child,
    link: Link<Channel>,
    io_handle: LoopHandle<Channel>,
    io: std::thread::JoinHandle<()>,
}

impl Processes {
    fn new(gpu: &'static str, role: &'static str) -> Self {
        let (host, from_viz) = launched(gpu, OUTPUT);
        let mut started = process_as(role);
        let (renderer, channel) =
            ipc::platform::spawn(&mut started.command).expect("the renderer starts");
        let (io, io_handle) = IoLoop::new().expect("a way to wait");
        let (link, endpoint) = endpoint::endpoint(channel, config(true));
        io_handle.serve(endpoint, Browser);
        let io = std::thread::spawn(move || io.run());

        // What the renderer draws into is all there is to see.
        let process = ChildProcessId(7);
        let viz = host.viz().clone();
        let client = FrameSinkClient::new(|_| ());
        viz.send(VizMsg::RegisterFrameSinkId(ROOT, process, client))
            .unwrap();
        let to_viz = viz.connect_renderer(process, &link).expect("a channel");
        to_viz.give(0).unwrap();
        viz.send(VizMsg::Grant(process, SinkGrant::Own(ROOT)))
            .unwrap();
        link.send(to_renderer::VIZ, &FromBrowser::GrantsUpTo(1))
            .unwrap();
        Self {
            host,
            from_viz,
            renderer,
            link,
            io_handle,
            io,
        }
    }

    /// What the renderer exits with.
    fn end(mut self) -> Option<i32> {
        let status = self.renderer.wait().expect("it ends by itself");
        self.host.shutdown();
        self.link.close();
        self.io_handle.stop();
        self.io.join().unwrap();
        status.code()
    }
}

/// How long a renderer process waits for the samples of a picture that is on the
/// GPU, as a script that draws a video to a canvas does.
/// `cargo test -p browser --profile perf --test it -- --ignored --nocapture
/// how_long_a_picture_takes_to_read`.
#[test]
#[ignore = "a measurement, run by hand"]
fn how_long_a_picture_takes_to_read() {
    let processes = Processes::new(
        "viz that sees white",
        "a renderer that reads large pictures",
    );
    processes.link.send(to_renderer::MAIN, &0_u64).unwrap();
    assert_eq!(processes.end(), Some(0));
}

/// Each of a video's pictures is drawn as the renderer shows it, and comes back to
/// the renderer as it asks for it; and the browser hears when something is decoded:
/// from before the first picture till after the last. The renderer hears that its
/// decoder has gone with the GPU process.
#[test]
fn a_renderers_video_is_decoded_in_the_gpu_process() {
    let mut processes = Processes::new("viz that decodes", "a renderer that plays a video");
    let mut decodes = Vec::new();
    for n in 0..grays().packets.len() {
        let Processes {
            link,
            host,
            from_viz,
            ..
        } = &mut processes;
        link.send(to_renderer::MAIN, &(n as u64)).unwrap();
        let gray = (f32::from(nth_gray(n)) - 16.0) * 255.0 / 219.0;
        let is_gray = |pixel: &[u8]| {
            let near = |channel: &u8| (f32::from(*channel) - gray).abs() < 2.0;
            pixel[..3].iter().all(near)
        };
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let copy = copy_hearing(host, from_viz, |msg| {
                if let VizHostMsg::DecodesVideos(on) = msg {
                    decodes.push(on);
                }
            });
            let pixels = copy.expect("a copy").pixels;
            if pixels.chunks(4).all(is_gray) {
                break;
            }
            assert!(Instant::now() < deadline, "{n}: {:?}", &pixels[..4]);
        }
        // It may have been through with all the packets by now, but not before
        // it had room for the last picture.
        let last = grays().packets.len() - 1;
        let so_far = [true, false];
        assert!(so_far.starts_with(&decodes) && !decodes.is_empty());
        assert!(decodes.len() == 1 || n + 8 > last, "{n}");
    }
    if decodes.len() == 1 {
        let stops = |msg| matches!(msg, VizHostMsg::DecodesVideos(false)).then_some(());
        next(&processes.from_viz, stops);
    }

    processes.host.shutdown();
    assert_eq!(processes.end(), Some(ITS_DECODER_IS_LOST));
}
