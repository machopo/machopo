//! A video that the GPU process decodes for a renderer in a process of its own:
//! the renderer sends it there still compressed, by its own channel, and names
//! the pictures that come of it for Viz to draw. Both are this test binary
//! started again (`gpu_process::child`, `renderer_process::child`): the GPU
//! process with a decoder that works on the CPU in the place of a GPU's, and the
//! renderer with the real `GpuVideoDecoders` and nothing else of a renderer's.

use std::sync::Arc;
use std::time::{Duration, Instant};

use compositor::CompositorSender;
use crossbeam_channel::{Receiver, Sender, unbounded};
use gfx::{RectF, Size};
use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Handler, IoLoop, LoopHandle, Received};
use ipc::platform::Channel;
use protocol::BoundedVec;
use protocol::control_channel::{config, to_renderer};
use protocol::frame_sink_channel::{FromBrowser, VizChannel};
use protocol::video_decoder::DecodedPictureInfo;
use protocol::viz::{
    ChildProcessId, CompositorFrameSinkMsg, CompositorFrameSinkSender, FrameSinkClient,
    LocalSurfaceId, Mailbox, Material, SinkGrant, VideoFrame, VideoStreamId, VizHostMsg, VizMsg,
    YuvColorSpace, YuvMatrix, YuvRange,
};
use renderer::video_decoder::{
    GpuPicture, GpuVideoDecoder, GpuVideoDecoders, Lost, Received as Answer, Sent,
};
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
            FromBrowser::Channel { end, grants } => {
                let to_compositor = self.to_compositor.clone();
                let (viz, decoders) = (&self.viz, &self.video_decoders);
                renderer::serve_viz_channel(&self.io, end, grants, viz, decoders, to_compositor)
                    .ok_or(BadMessage::Rejected)?;
            }
            FromBrowser::GrantsUpTo(grants) => self.viz.grants_up_to(grants),
            FromBrowser::ViaBrowser => panic!("there is no Viz in the test"),
        }
        Ok(())
    }
}

/// The renderer's process, which plays [`grays`].
pub(crate) fn plays() -> ! {
    let channel = ipc::platform::inherited().expect("its end of the channel");
    let (_link, endpoint) = endpoint::endpoint(channel, config(false));
    let (io, io_handle) = IoLoop::new().expect("a way to wait");
    let viz = VizChannel::new();
    let video_decoders = GpuVideoDecoders::new(viz.clone());
    let (to_compositor, _from_viz) = compositor::channel();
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

    // The channel to the GPU process has come before this.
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
            pixel_aspect: Some((1, 1)),
            matrix: 1,
            is_full_range: false,
        };
        assert_eq!(info, expected);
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
        let decoder = video_decoders.create(track.size, track.extra_data, Arc::new(wake));
        Self {
            decoder: decoder.expect("one to try"),
            track,
            sent: 0,
            woken,
        }
    }

    /// The next picture, once there is one. After the last there is none, till
    /// the decoder is lost.
    fn next(&mut self) -> Result<GpuPicture, Lost> {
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

/// Each of a video's pictures is drawn as the renderer shows it, and the browser
/// hears when something is decoded: from before the first picture till after the
/// last. The renderer hears that its decoder has gone with the GPU process.
#[test]
fn a_renderers_video_is_decoded_in_the_gpu_process() {
    let (mut host, from_viz) = launched("viz that decodes", OUTPUT);
    let mut started = process_as("a renderer that plays a video");
    let (mut renderer, channel) =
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

    let mut decodes = Vec::new();
    for n in 0..grays().packets.len() {
        link.send(to_renderer::MAIN, &(n as u64)).unwrap();
        let gray = (f32::from(nth_gray(n)) - 16.0) * 255.0 / 219.0;
        let is_gray = |pixel: &[u8]| {
            let near = |channel: &u8| (f32::from(*channel) - gray).abs() < 2.0;
            pixel[..3].iter().all(near)
        };
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let copy = copy_hearing(&mut host, &from_viz, |msg| {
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
        next(&from_viz, stops);
    }

    host.shutdown();
    let status = renderer.wait().expect("it ends by itself");
    assert_eq!(status.code(), Some(ITS_DECODER_IS_LOST));
    link.close();
    io_handle.stop();
    io.join().unwrap();
}
