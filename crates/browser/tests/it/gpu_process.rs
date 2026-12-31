//! Viz in a GPU process of its own: the test starts itself again as the
//! GPU process (`child`, below), as an embedder starts its own executable.
//! The browser's side is the same `GpuHost` as with Viz in its process,
//! and a client of Viz's is the test: it registers a sink, sends it
//! frames and shared images, and reads back what was drawn.

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use browser::{GpuHost, GpuHostEvent, GpuHostOutcome, GpuLauncher};
use crossbeam_channel::{Receiver, Sender, unbounded};
use gfx::{Color, RectF, Size};
use ipc::endpoint::{self, Handler, IoLoop, Received};
use ipc::platform::Channel;
use protocol::BoundedVec;
use protocol::gpu_channel::{self, GpuInit, GpuOutput, GpuPreferences, to_browser, to_gpu};
use protocol::viz::{
    AggregatedHitTestRegion, ChildProcessId, CompositorFrame, CompositorFrameMetadata,
    CompositorFrameSinkClientMsg, CompositorFrameSinkMsg, CompositorFrameSinkSender,
    CompositorRenderPass, CopyOutputResult, DecodedPictureId, DrawQuad, FrameSinkClient,
    FrameSinkId, HitTestFlags, I420Layout, LocalSurfaceId, MAX_AGGREGATED_HIT_TEST_REGIONS,
    Mailbox, Material, RenderPassId, ResourceFormat, ResourceId, SharedImage, SharedImageFormat,
    SharedQuadState, ShownVideoFrame, TransferableResource, VideoDecoderId, VideoFrame,
    VideoStreamId, VizHostMsg, VizInit, VizMsg, YuvColorSpace, YuvMatrix, YuvRange,
};

use viz::test_decoder::{Opens, PictureTextures, SoftwareDecoders};

use crate::navigation::TIMEOUT;

/// Set in the test run that is to be the GPU process.
const GPU: &str = "MACHOPO_TEST_GPU";

/// Where the GPU process writes how Viz ended, if it is set: as it exits
/// by itself, and not if it is killed.
const ENDED: &str = "MACHOPO_TEST_GPU_ENDED";

/// The GPU process's side: is the GPU process when `GPU` says so, or one
/// that isn't Viz, and exits. Without it (the test run itself) it does
/// nothing.
#[test]
fn child() {
    let Some(role) = std::env::var_os(GPU) else {
        return;
    };
    // Whatever it is, it ends by itself in the end: one the browser's side
    // failed to end keeps the test run's output open.
    std::thread::spawn(|| {
        std::thread::sleep(TIMEOUT * 3);
        std::process::exit(9);
    });
    // None when the browser's side ended before it was taken (a test that
    // shuts its GPU process down at once).
    let Some(channel) = ipc::platform::inherited() else {
        std::process::exit(2);
    };
    match role.to_str() {
        // No watchdog: this test binary is in cargo's `deps`, among
        // thousands of files, where finding the GPUs the first time takes
        // seconds on macOS, more as the folder grows, past any timeout in
        // the end. The watchdog is tried in machopo's own GPU process.
        Some("viz") => {
            let sandbox = viz::GpuSandbox::BeforeViz;
            let exit =
                viz::run_gpu_process(channel, viz::Watchdog::Off, sandbox, Default::default());
            if let Some(ended) = std::env::var_os(ENDED) {
                std::fs::write(ended, format!("{exit:?}")).expect("how it ended, written");
            }
            std::process::exit(if exit == viz::GpuExit::Ended { 0 } else { 3 });
        }
        // Viz, and in the place of the GPU's decoders some that are always there.
        Some("viz that decodes") => {
            let textures = PictureTextures::ALL.last().expect("this system's");
            let decoders = Box::new(SoftwareDecoders::new(*textures));
            let sandbox = viz::GpuSandbox::BeforeViz;
            let exit = viz::run_gpu_process(
                channel,
                viz::Watchdog::Off,
                sandbox,
                in_place_of_hardware(decoders),
            );
            std::process::exit(if exit == viz::GpuExit::Ended { 0 } else { 3 });
        }
        // The same, but for one codec alone.
        Some("viz that decodes H.264") => {
            let decoders = Box::new(crate::video_element::H264Alone);
            let sandbox = viz::GpuSandbox::BeforeViz;
            let exit = viz::run_gpu_process(
                channel,
                viz::Watchdog::Off,
                sandbox,
                in_place_of_hardware(decoders),
            );
            std::process::exit(if exit == viz::GpuExit::Ended { 0 } else { 3 });
        }
        // Viz, and decoders that see nothing but white.
        Some("viz that sees white") => {
            let decoders = Box::new(crate::video_element::White);
            let sandbox = viz::GpuSandbox::BeforeViz;
            let exit = viz::run_gpu_process(
                channel,
                viz::Watchdog::Off,
                sandbox,
                in_place_of_hardware(decoders),
            );
            std::process::exit(if exit == viz::GpuExit::Ended { 0 } else { 3 });
        }
        // Viz, which ends as a video is to be decoded.
        #[cfg(target_os = "macos")]
        Some("viz that a video ends") => {
            let decoders = viz::PictureDecoderFactories {
                hardware: None,
                software: Some(Box::new(crate::video_element::EndsIt)),
            };
            let sandbox = viz::GpuSandbox::BeforeViz;
            let exit = viz::run_gpu_process(channel, viz::Watchdog::Off, sandbox, decoders);
            std::process::exit(if exit == viz::GpuExit::Ended { 0 } else { 3 });
        }
        // Viz, and the decoder of the system's that uses no hardware.
        #[cfg(target_os = "macos")]
        Some("viz with the system's software") => {
            let decoders = viz::PictureDecoderFactories {
                hardware: None,
                software: Some(Box::new(viz::VideoToolboxDecoders)),
            };
            let sandbox = viz::GpuSandbox::BeforeViz;
            let exit = viz::run_gpu_process(channel, viz::Watchdog::Off, sandbox, decoders);
            std::process::exit(if exit == viz::GpuExit::Ended { 0 } else { 3 });
        }
        // Viz, which its sandbox says isn't to draw with the device made.
        Some("viz that isn't to draw") => {
            let before = Box::new(|| -> viz::EnterSandbox {
                Box::new(|_| Err("not with this device".to_owned()))
            });
            let sandbox = viz::GpuSandbox::OnceDeviceMade(before);
            let exit =
                viz::run_gpu_process(channel, viz::Watchdog::Off, sandbox, Default::default());
            std::process::exit(if exit == viz::GpuExit::Ended { 0 } else { 3 });
        }
        // Viz, whose sandbox lets it draw with nothing, and says whether the driver
        // that decodes videos is open by then.
        Some("viz that says whether a driver is open") => {
            let before = Box::new(|| -> viz::EnterSandbox {
                Box::new(|_| Err(format!("open: {}", IS_OPEN.load(Ordering::SeqCst))))
            });
            let sandbox = viz::GpuSandbox::OnceDeviceMade(before);
            let decoders = Box::new(Opens(|| IS_OPEN.store(true, Ordering::SeqCst)));
            let exit = viz::run_gpu_process(
                channel,
                viz::Watchdog::Off,
                sandbox,
                in_place_of_hardware(decoders),
            );
            std::process::exit(if exit == viz::GpuExit::Ended { 0 } else { 3 });
        }
        // Viz, whose sandbox says whether WebGL's thread is there, and can't be entered.
        #[cfg(target_os = "linux")]
        Some("viz that says whether WebGL is open") => {
            let before = Box::new(|| -> viz::EnterSandbox {
                Box::new(|_| {
                    let mut names = std::fs::read_dir("/proc/self/task")
                        .expect("this process's threads")
                        .filter_map(|thread| {
                            std::fs::read_to_string(thread.ok()?.path().join("comm")).ok()
                        });
                    Err(format!("open: {}", names.any(|name| name == "WebGL\n")))
                })
            });
            let sandbox = viz::GpuSandbox::OnceDeviceMade(before);
            let watchdog = viz::Watchdog::default();
            let exit = viz::run_gpu_process(channel, watchdog, sandbox, Default::default());
            std::process::exit(if exit == viz::GpuExit::Ended { 0 } else { 3 });
        }
        // Viz, which the driver that decodes videos ends as it is opened.
        Some("viz whose driver ends it") => {
            let sandbox = viz::GpuSandbox::BeforeViz;
            let decoders = Box::new(Opens(|| std::process::exit(1)));
            let exit = viz::run_gpu_process(
                channel,
                viz::Watchdog::Off,
                sandbox,
                in_place_of_hardware(decoders),
            );
            std::process::exit(if exit == viz::GpuExit::Ended { 0 } else { 3 });
        }
        // Not Viz: what no Viz sends, and then it stays.
        Some("garbage") => rogue(channel, |link| {
            let _ = link.send(to_browser::HOST, "no message of Viz's");
        }),
        // A hit-test list longer than Viz makes one.
        Some("a hit-test list past the limit") => rogue(channel, |link| {
            let region = AggregatedHitTestRegion {
                frame_sink_id: FrameSinkId {
                    client_id: 1,
                    sink_id: 1,
                },
                flags: HitTestFlags::MINE,
                rect: RectF::default(),
                child_count: 0,
                transform: gfx::Transform::IDENTITY,
                device_scale_factor: 1.0,
                sorting_context_id: 0,
            };
            let longer = vec![region; MAX_AGGREGATED_HIT_TEST_REGIONS + 1];
            let _ = link.send(to_browser::HOST, &UncheckedHitTest::List(longer));
        }),
        // Says that it decodes a video if it may, and goes; stays otherwise.
        Some("decodes") => {
            let (told, may_decode) = unbounded();
            let link = serve(channel, HearsWhetherItDecodes(told));
            let decodes = may_decode.recv().expect("told how to start");
            for msg in [
                VizHostMsg::GpuInfo(Default::default()),
                VizHostMsg::DecodesVideos(decodes),
            ] {
                link.send(to_browser::HOST, &msg).expect("the browser");
            }
            if decodes {
                std::process::exit(1);
            }
            stay()
        }
        // Gone as soon as it is told how to start. Not before: on Unix the
        // browser may then find it gone as it tells it, and has started no
        // GPU process at all.
        Some("gone") => {
            let _link = serve(channel, Goes);
            stay()
        }
        other => panic!("no such role: {other:?}"),
    }
}

/// Those that `hardware` makes, and the system's own where they are for more than that.
fn in_place_of_hardware(
    hardware: Box<dyn viz::PictureDecoderFactory>,
) -> viz::PictureDecoderFactories {
    viz::PictureDecoderFactories {
        hardware: Some(hardware),
        #[cfg(target_os = "macos")]
        software: Some(Box::new(viz::VideoToolboxDecoders)),
        #[cfg(not(target_os = "macos"))]
        software: None,
    }
}

/// Whether the driver was opened in this process.
static IS_OPEN: AtomicBool = AtomicBool::new(false);

/// `VizHostMsg::AggregatedHitTestRegionListUpdated` as it is on the wire,
/// without its limit.
#[derive(serde::Serialize)]
enum UncheckedHitTest {
    #[expect(dead_code, reason = "a variant before the one sent, for its index")]
    FirstSurfaceActivation,
    #[expect(dead_code, reason = "a variant before the one sent, for its index")]
    FrameTokenChanged,
    List(Vec<AggregatedHitTestRegion>),
}

/// A GPU process that isn't Viz: it reads nothing and does what `act`
/// says with its end, then stays, its channel over or not, until the
/// browser kills it.
fn rogue(channel: Channel, act: impl FnOnce(&protocol::control_channel::ChannelLink)) -> ! {
    act(&serve(channel, Deaf));
    stay()
}

/// Hears nothing.
struct Deaf;

impl Handler<Channel> for Deaf {
    fn message(&mut self, _: Received<'_, Channel>) -> Result<(), ipc::core::frame::BadMessage> {
        Ok(())
    }
    fn gone(&mut self, _: ipc::core::channel::Gone) {}
}

/// Ends the process at the first message.
struct Goes;

impl Handler<Channel> for Goes {
    fn message(&mut self, _: Received<'_, Channel>) -> Result<(), ipc::core::frame::BadMessage> {
        std::process::exit(0);
    }
    fn gone(&mut self, _: ipc::core::channel::Gone) {}
}

/// Tells whether the first message says that it may decode videos.
struct HearsWhetherItDecodes(Sender<bool>);

impl Handler<Channel> for HearsWhetherItDecodes {
    fn message(
        &mut self,
        mut message: Received<'_, Channel>,
    ) -> Result<(), ipc::core::frame::BadMessage> {
        if message.destination() == to_gpu::INIT {
            let init = message.decode::<GpuInit>()?;
            self.0
                .send(init.preferences.decodes_videos)
                .expect("the process waits for it");
        }
        Ok(())
    }
    fn gone(&mut self, _: ipc::core::channel::Gone) {}
}

/// The GPU process's end of `channel`, what comes by it `handler`'s, on a
/// thread of its own.
fn serve(
    channel: Channel,
    handler: impl Handler<Channel> + Send + 'static,
) -> protocol::control_channel::ChannelLink {
    let (link, endpoint) = endpoint::endpoint(channel, gpu_channel::config(false));
    let (io, handle) = IoLoop::new().expect("an IO loop");
    handle.serve(endpoint, handler);
    std::thread::spawn(move || io.run());
    link
}

/// Till the browser kills the process.
fn stay() -> ! {
    loop {
        std::thread::park();
    }
}

/// Starts this test binary again as what `role` says ([`child`]), drawing
/// into `size`, writing how Viz ended to `ended` if it is given.
fn launching(role: &'static str, size: Size, ended: Option<PathBuf>) -> GpuLauncher {
    launching_ticked(role, size, ended, None)
}

/// [`launching`], ticked by `vsync`'s display, which stays in the browser.
fn launching_ticked(
    role: &'static str,
    size: Size,
    ended: Option<PathBuf>,
    vsync: Option<Box<dyn viz::VSyncSource>>,
) -> GpuLauncher {
    GpuLauncher::Process {
        start: Box::new(move || {
            let mut command = Command::new(std::env::current_exe().expect("the test's own path"));
            command
                .args([
                    "--exact",
                    "gpu_process::child",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(GPU, role);
            if let Some(ended) = &ended {
                command.env(ENDED, ended);
            }
            browser::ChildProcess::new(command)
        }),
        output: GpuOutput::Offscreen(size),
        vsync,
        fall_back: None,
        presentation: None,
        preferences: GpuPreferences {
            decodes_videos: true,
            ..Default::default()
        },
    }
}

pub(crate) const ROOT: FrameSinkId = FrameSinkId {
    client_id: 0,
    sink_id: 1,
};

/// A `GpuHost` with Viz in a process that `role` says, drawing into
/// `size`, and what Viz tells the browser.
pub(crate) fn launched(role: &'static str, size: Size) -> (GpuHost, Receiver<VizHostMsg>) {
    launched_noting_its_end(role, size, None)
}

/// [`launched`], the GPU process writing how Viz ended to `ended` if it is
/// given.
fn launched_noting_its_end(
    role: &'static str,
    size: Size,
    ended: Option<PathBuf>,
) -> (GpuHost, Receiver<VizHostMsg>) {
    launched_by(launching(role, size, ended))
}

/// A `GpuHost` with Viz in a process, as [`launched`]'s, ticked by `vsync`
/// if it is given, in place of which none starts again: the host falls
/// back to `sent`, which stands in for Viz threads of the browser's.
pub(crate) fn launched_falling_back_to(
    role: &'static str,
    size: Size,
    sent: Sender<VizMsg>,
    vsync: Option<Box<dyn viz::VSyncSource>>,
) -> (GpuHost, Receiver<VizHostMsg>) {
    let GpuLauncher::Process { start, output, .. } = launching(role, size, None) else {
        unreachable!("a process's launcher");
    };
    let started = AtomicBool::new(false);
    launched_by(GpuLauncher::Process {
        start: Box::new(move || {
            if started.swap(true, Ordering::SeqCst) {
                browser::ChildProcess::new(Command::new("/a path no GPU process is at"))
            } else {
                start()
            }
        }),
        output,
        vsync,
        fall_back: Some(Box::new(move |_| {
            Ok(GpuLauncher::Detached {
                sent,
                fall_back: None,
                presentation: None,
            })
        })),
        presentation: None,
        preferences: GpuPreferences {
            decodes_videos: true,
            ..Default::default()
        },
    })
}

/// The GPU process `launcher` starts, and what its Viz tells the browser.
fn launched_by(launcher: GpuLauncher) -> (GpuHost, Receiver<VizHostMsg>) {
    let (told, from_viz) = unbounded();
    let host = GpuHost::launch(
        launcher,
        VizInit {
            root_frame_sink: ROOT,
            shared_image_limits: Default::default(),
        },
        Arc::new(move |msg| drop(told.send(msg))),
    )
    .expect("the GPU process starts");
    (host, from_viz)
}

/// The next of what Viz tells the browser that `pick` takes.
pub(crate) fn next<T>(
    from_viz: &Receiver<VizHostMsg>,
    mut pick: impl FnMut(VizHostMsg) -> Option<T>,
) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let msg = from_viz
            .recv_deadline(deadline)
            .expect("Viz tells the browser in time");
        if let Some(picked) = pick(msg) {
            return picked;
        }
    }
}

/// The next frame Viz draws, read back through `host`.
fn copy(host: &mut GpuHost, from_viz: &Receiver<VizHostMsg>) -> Option<CopyOutputResult> {
    copy_hearing(host, from_viz, drop)
}

/// [`copy`], what Viz tells the browser before that `hear`'s.
pub(crate) fn copy_hearing(
    host: &mut GpuHost,
    from_viz: &Receiver<VizHostMsg>,
    mut hear: impl FnMut(VizHostMsg),
) -> Option<CopyOutputResult> {
    let (answer, answered) = unbounded();
    host.request_copy_of_output(move |copy| drop(answer.send(copy)));
    let event = next(from_viz, |msg| match msg {
        VizHostMsg::CopyOutputResult(request, copy) => {
            Some(GpuHostEvent::CopyOutputResult(request, copy))
        }
        other => {
            hear(other);
            None
        }
    });
    assert_eq!(host.on_event(event), GpuHostOutcome::Nothing);
    answered.try_recv().expect("the copy is answered")
}

/// A frame of `size`, a quad over all of it of `material`, which uses
/// `resources`.
pub(crate) fn frame(
    frame_token: u64,
    size: Size,
    material: Material,
    resources: Vec<TransferableResource>,
) -> CompositorFrame {
    let rect = RectF::new(0.0, 0.0, size.width as f32, size.height as f32);
    CompositorFrame {
        metadata: CompositorFrameMetadata {
            device_scale_factor: 1.0,
            frame_token,
            root_background_color: Color::WHITE,
            ..Default::default()
        },
        resource_list: resources,
        render_pass_list: vec![CompositorRenderPass {
            filters: Vec::new(),
            backdrop_filters: Vec::new(),
            backdrop_filter_bounds: None,
            backdrop_mask: None,
            id: RenderPassId(1),
            output_rect: rect,
            damage_rect: rect,
            shared_quad_state_list: vec![SharedQuadState::default()],
            quad_list: vec![DrawQuad {
                rect,
                shared_quad_state: 0,
                material,
            }],
        }],
        hit_test: None,
    }
}

/// Viz in a GPU process draws a client's frames, its shared images too,
/// and the browser reads back what it drew: the client's messages cross
/// on the GPU process's channel (a shared image's pixels in a region of
/// it), what Viz tells the client comes back to the client's end the
/// browser kept, and what Viz tells the browser to the browser.
#[test]
fn viz_in_a_gpu_process_draws_a_clients_frames() {
    let size = Size::new(4, 2);
    let ended =
        std::env::temp_dir().join(format!("machopo-gpu-process-ended-{}", std::process::id()));
    drop(std::fs::remove_file(&ended));
    let (mut host, from_viz) = launched_noting_its_end("viz", size, Some(ended.clone()));
    // What Viz says of its GPU, first.
    next(&from_viz, |msg| match msg {
        VizHostMsg::GpuInfo(info) => Some(info),
        _ => None,
    });
    let (to_client, told_client) = unbounded();
    let client = FrameSinkClient::new(move |msg| drop(to_client.send(msg)));
    host.viz()
        .send(VizMsg::RegisterFrameSinkId(
            ROOT,
            ChildProcessId::BROWSER,
            client,
        ))
        .unwrap();
    let sink = CompositorFrameSinkSender::new(ROOT, host.viz().clone());
    sink.send(CompositorFrameSinkMsg::SetNeedsBeginFrame(true))
        .unwrap();
    let begin_frame = told_client.recv_timeout(TIMEOUT).expect("a BeginFrame");
    assert!(matches!(
        begin_frame,
        CompositorFrameSinkClientMsg::OnBeginFrame(_)
    ));
    sink.send(CompositorFrameSinkMsg::SetNeedsBeginFrame(false))
        .unwrap();

    let red = Color::rgba(255, 0, 0, 255);
    sink.send(CompositorFrameSinkMsg::SubmitCompositorFrame {
        local_surface_id: LocalSurfaceId::default(),
        frame: frame(1, size, Material::SolidColor { color: red }, Vec::new()),
    })
    .unwrap();
    let drawn = copy(&mut host, &from_viz).expect("a copy");
    assert_eq!(drawn.size, size);
    assert_eq!(drawn.pixels[..], [255, 0, 0, 255].repeat(8)[..]);

    // A shared image the browser's own compositor made, its pixels the
    // browser's: copied into a region of the GPU process's channel.
    let blue = [0, 0, 255, 255].repeat(8);
    sink.send(CompositorFrameSinkMsg::CreateSharedImage {
        mailbox: Mailbox(1),
        size,
        format: protocol::viz::SharedImageFormat::Rgba8Premul,
        pixels: protocol::RegionBuffer::from(bytes::Bytes::from(blue.clone())),
    })
    .unwrap();
    let returned = told_client.recv_timeout(TIMEOUT).expect("its pixels back");
    assert_eq!(
        returned,
        CompositorFrameSinkClientMsg::SharedImagePixelsReturned(Mailbox(1))
    );
    sink.send(CompositorFrameSinkMsg::SubmitCompositorFrame {
        local_surface_id: LocalSurfaceId::default(),
        frame: frame(
            2,
            size,
            Material::Texture {
                resource_id: ResourceId(1),
                tex_coord_rect: RectF::new(0.0, 0.0, 1.0, 1.0),
                nearest_neighbor: true,
            },
            vec![TransferableResource {
                id: ResourceId(1),
                size,
                format: ResourceFormat::Rgba8Premul,
                shared_image: SharedImage::from_mailbox(Mailbox(1)),
            }],
        ),
    })
    .unwrap();
    let drawn = copy(&mut host, &from_viz).expect("a copy");
    assert_eq!(drawn.pixels[..], blue[..]);

    // A video: its pictures cross as a tile's do, in the regions that are
    // theirs, and the one it shows changes with no new frame, as its
    // client hears.
    let color_space = YuvColorSpace {
        matrix: YuvMatrix::Bt709,
        range: YuvRange::Full,
    };
    let (layout, len) = I420Layout::for_size(size, color_space).unwrap();
    let gray = |mailbox: u64, luma: u8| {
        let mut planes = vec![128; len];
        planes[..layout.u.offset as usize].fill(luma);
        sink.send(CompositorFrameSinkMsg::CreateSharedImage {
            mailbox: Mailbox(mailbox),
            size,
            format: SharedImageFormat::I420(layout),
            pixels: protocol::RegionBuffer::from(bytes::Bytes::from(planes)),
        })
        .unwrap();
        let returned = told_client.recv_timeout(TIMEOUT).expect("its pixels back");
        assert_eq!(
            returned,
            CompositorFrameSinkClientMsg::SharedImagePixelsReturned(Mailbox(mailbox))
        );
    };
    let show = |image| {
        let stream = VideoStreamId(3);
        let next = VideoFrame {
            image,
            show_at: ipc::TimeTicks::now(),
        };
        sink.send(CompositorFrameSinkMsg::SetVideoFrames {
            stream,
            frames: BoundedVec::try_new(vec![next]).unwrap(),
        })
        .unwrap();
        let told = told_client.recv_timeout(TIMEOUT).expect("it is shown");
        let CompositorFrameSinkClientMsg::VideoFramesShown(shown) = told else {
            panic!("{told:?}");
        };
        assert_eq!(shown.frames.as_slice(), [ShownVideoFrame { stream, image }]);
        // The clock both processes read.
        let ahead = shown.at.saturating_since(next.show_at);
        assert!(!ahead.is_zero() && ahead < TIMEOUT, "{ahead:?}");
    };
    let video = Material::Video {
        stream: VideoStreamId(3),
        uv_rect: RectF::new(0.0, 0.0, 1.0, 1.0),
    };
    sink.send(CompositorFrameSinkMsg::SubmitCompositorFrame {
        local_surface_id: LocalSurfaceId::default(),
        frame: frame(3, size, video, Vec::new()),
    })
    .unwrap();
    for (mailbox, luma) in [(2, 200), (3, 50)] {
        gray(mailbox, luma);
        show(Mailbox(mailbox));
        let drawn = copy(&mut host, &from_viz).expect("a copy");
        for pixel in drawn.pixels.chunks(4) {
            let near = |channel: &u8| channel.abs_diff(luma) <= 2;
            assert!(pixel[..3].iter().all(near), "{luma}: {pixel:?}");
        }
    }
    // One of a decoder's that isn't there is none: the video shows what it
    // did, and the GPU process goes on.
    sink.send(CompositorFrameSinkMsg::CreateDecodedImage {
        mailbox: Mailbox(4),
        picture: DecodedPictureId {
            decoder: VideoDecoderId(1),
            number: 1,
        },
        color_space,
    })
    .unwrap();
    let drawn = copy(&mut host, &from_viz).expect("a copy");
    assert!(drawn.pixels[0].abs_diff(50) <= 2);

    // Ended, Viz finishes and the process exits by itself: the browser
    // kills one only once it has waited as long as a shutdown may for it.
    let started = Instant::now();
    host.shutdown();
    assert!(started.elapsed() < browser::shutdown::LIMIT);
    assert!(!host.runs_viz());
    let how = std::fs::read_to_string(&ended);
    drop(std::fs::remove_file(&ended));
    assert_eq!(how.ok().as_deref(), Some("Ended"));
    // Its end is no failure of Viz's.
    assert!(
        from_viz
            .try_iter()
            .all(|msg| !matches!(msg, VizHostMsg::GpuFailed(_)))
    );
}

/// A GPU process that ran and has crashed (as `about:gpucrash` asks) is
/// started again in its place, another process, which the browser's
/// sink is told again, and draws. Who held the way to Viz before sends to
/// the new one; the copy the one gone was asked for gets none; the display
/// stays, paused till the new one asks for its ticks, and its ticks go
/// there. Shut down, the way to Viz is gone for good.
#[test]
fn a_gpu_process_that_crashed_is_started_again_and_draws() {
    let size = Size::new(4, 2);
    let (display, seen) = Display::watched(true);
    let (mut host, from_viz) = launched_by(launching_ticked("viz", size, None, Some(display)));
    let forward = seen
        .forwarding
        .try_recv()
        .expect("the display's ticks go to the GPU process");
    let ran = |host: &mut GpuHost, from_viz: &Receiver<VizHostMsg>| {
        let info = next(from_viz, |msg| match msg {
            VizHostMsg::GpuInfo(info) => Some(info),
            _ => None,
        });
        assert_eq!(
            host.on_event(GpuHostEvent::GpuInfo(info)),
            GpuHostOutcome::Nothing
        );
    };
    ran(&mut host, &from_viz);
    let first = host.gpu_process_id().expect("a GPU process");
    let client = FrameSinkClient::new(|_| {});
    let register = |host: &GpuHost| {
        host.viz()
            .send(VizMsg::RegisterFrameSinkId(
                ROOT,
                ChildProcessId::BROWSER,
                client.clone(),
            ))
            .unwrap();
    };
    register(&host);
    let sink = CompositorFrameSinkSender::new(ROOT, host.viz().clone());
    let draw = |color, frame_token| {
        sink.send(CompositorFrameSinkMsg::SubmitCompositorFrame {
            local_surface_id: LocalSurfaceId::default(),
            frame: frame(
                frame_token,
                size,
                Material::SolidColor { color },
                Vec::new(),
            ),
        })
    };
    let red = Color::rgba(255, 0, 0, 255);
    draw(red, 1).unwrap();
    let drawn = copy(&mut host, &from_viz).expect("a copy");
    assert_eq!(drawn.pixels[..], [255, 0, 0, 255].repeat(8)[..]);

    let (answer, answered) = unbounded();
    host.request_copy_of_output(move |copy| drop(answer.send(copy)));
    host.viz()
        .debug_gpu_process(gpu_channel::GpuDebug::Crash)
        .unwrap();
    let failed = next(&from_viz, |msg| match msg {
        VizHostMsg::GpuFailed(error) => Some(error.into_inner()),
        _ => None,
    });
    assert_eq!(failed, "the GPU process has gone");
    assert_eq!(
        host.on_event(GpuHostEvent::GpuFailed(failed)),
        GpuHostOutcome::StartedAgain
    );
    assert!(answered.try_recv().is_ok_and(|copy| copy.is_none()));
    let again = host.gpu_process_id().expect("another GPU process");
    assert_ne!(again, first);
    assert_eq!(host.gpu_info(), None, "what the one gone said is no more");
    assert!(!seen.gone.load(Ordering::SeqCst), "the display stays");
    assert_eq!(seen.starts.try_iter().last(), Some(false));

    ran(&mut host, &from_viz);
    register(&host);
    let blue = Color::rgba(0, 0, 255, 255);
    draw(blue, 2).unwrap();
    let drawn = copy(&mut host, &from_viz).expect("a copy from the new one");
    assert_eq!(drawn.pixels[..], [0, 0, 255, 255].repeat(8)[..]);
    let tick = viz::VSyncTick::new(Instant::now(), Duration::from_micros(8_333));
    assert!(forward(tick), "ticks go to the new one");

    host.shutdown();
    assert!(!forward(tick), "Viz has gone for good");
    assert_eq!(
        draw(blue, 3),
        Err(protocol::control_channel::SendError::Gone)
    );
}

/// A GPU process none starts again in place of falls back to Viz threads
/// of the browser's, which tick themselves: the display the GPU process
/// was ticked by is let go, what it forwarded to takes no more ticks, and
/// what is sent Viz goes to those threads.
#[test]
fn a_gpu_process_none_starts_again_in_place_of_falls_back_without_its_display() {
    let (display, seen) = Display::watched(true);
    let (fallen_back_to, sent) = unbounded();
    let (mut host, from_viz) =
        launched_falling_back_to("viz", Size::new(1, 1), fallen_back_to, Some(display));
    let forward = seen
        .forwarding
        .try_recv()
        .expect("the display's ticks go to the GPU process");
    let info = next(&from_viz, |msg| match msg {
        VizHostMsg::GpuInfo(info) => Some(info),
        _ => None,
    });
    assert_eq!(
        host.on_event(GpuHostEvent::GpuInfo(info)),
        GpuHostOutcome::Nothing
    );
    host.viz()
        .debug_gpu_process(gpu_channel::GpuDebug::Crash)
        .unwrap();
    let failed = next(&from_viz, |msg| match msg {
        VizHostMsg::GpuFailed(error) => Some(error.into_inner()),
        _ => None,
    });
    assert_eq!(
        host.on_event(GpuHostEvent::GpuFailed(failed)),
        GpuHostOutcome::FellBack
    );
    assert_eq!(host.gpu_process_id(), None);
    assert!(seen.gone.load(Ordering::SeqCst), "the display is let go");
    let tick = viz::VSyncTick::new(Instant::now(), Duration::from_micros(8_333));
    assert!(!forward(tick), "a tick forwarded");
    host.viz()
        .send(VizMsg::Display(protocol::viz::DisplayMsg::ForceRedraw))
        .unwrap();
    assert!(matches!(
        sent.try_recv(),
        Ok(VizMsg::Display(protocol::viz::DisplayMsg::ForceRedraw))
    ));
    host.shutdown();
}

/// A GPU process that made its device and isn't to draw with it (its
/// sandbox keeps it from the machine's GPU) fails as it starts, not having
/// said what it draws with: Viz falls back, where it may, at once.
#[test]
fn a_gpu_process_that_isnt_to_draw_with_its_device_fails_as_it_starts() {
    let (sent, falls_back_to) = unbounded();
    let mut launcher = launching("viz that isn't to draw", Size::new(1, 1), None);
    if let GpuLauncher::Process { fall_back, .. } = &mut launcher {
        *fall_back = Some(Box::new(move |_| {
            Ok(GpuLauncher::Detached {
                sent,
                fall_back: None,
                presentation: None,
            })
        }));
    }
    let (mut host, from_viz) = launched_by(launcher);
    let failed = match from_viz.recv_timeout(TIMEOUT).unwrap() {
        VizHostMsg::GpuFailed(error) => error.into_inner(),
        other => panic!("{other:?}"),
    };
    assert_eq!(failed, "not with this device");
    assert_eq!(
        host.on_event(GpuHostEvent::GpuFailed(failed)),
        GpuHostOutcome::FellBack
    );
    host.viz()
        .send(VizMsg::Display(protocol::viz::DisplayMsg::ForceRedraw))
        .unwrap();
    assert!(falls_back_to.recv_timeout(TIMEOUT).is_ok());
    host.shutdown();
}

/// What shows a GPU process's drawing, which has something for the first
/// `given` to draw into and nothing for the rest; how often it was asked,
/// and whether it was closed.
#[derive(Default)]
struct GivesSome {
    given: u64,
    asked: base::AtomicSequenceNumber<u64>,
    closed: AtomicBool,
}

impl browser::GpuPresentation for GivesSome {
    fn connect(
        &self,
        _: Box<dyn Fn(gpu_channel::BufferId) + Send + Sync>,
    ) -> Result<browser::GpuConnected, String> {
        let generation = self.asked.get_next();
        if generation >= self.given {
            return Err("the window has no more".to_owned());
        }
        Ok(browser::GpuConnected {
            generation,
            surfaces: None,
        })
    }

    fn take(&self, _: u64, _: gpu_channel::PresentationMsg) -> Result<(), String> {
        Ok(())
    }

    fn hand_over(&self) {}

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

/// A GPU process with nothing to draw into isn't one that starts: neither
/// the first, which is an error, nor one in place of one gone, where Viz
/// fails for good. What had nothing is closed.
#[test]
fn a_gpu_process_with_nothing_to_draw_into_doesnt_start() {
    let shown_by = |shows: &Arc<GivesSome>| {
        let mut launcher = launching("viz", Size::new(1, 1), None);
        if let GpuLauncher::Process { presentation, .. } = &mut launcher {
            *presentation = Some(Arc::clone(shows) as Arc<dyn browser::GpuPresentation>);
        }
        launcher
    };
    let shows = Arc::new(GivesSome::default());
    let init = protocol::viz::VizInit {
        root_frame_sink: ROOT,
        shared_image_limits: Default::default(),
    };
    let Err(error) = GpuHost::launch(shown_by(&shows), init, Arc::new(|_| {})) else {
        panic!("nothing to draw into");
    };
    assert!(
        error.to_string().contains("the window has no more"),
        "{error}"
    );
    assert!(shows.closed.load(Ordering::SeqCst));

    let shows = Arc::new(GivesSome {
        given: 1,
        ..Default::default()
    });
    let (mut host, from_viz) = launched_by(shown_by(&shows));
    let info = next(&from_viz, |msg| match msg {
        VizHostMsg::GpuInfo(info) => Some(info),
        _ => None,
    });
    assert_eq!(
        host.on_event(GpuHostEvent::GpuInfo(info)),
        GpuHostOutcome::Nothing
    );
    host.viz()
        .debug_gpu_process(gpu_channel::GpuDebug::Crash)
        .unwrap();
    let failed = next(&from_viz, |msg| match msg {
        VizHostMsg::GpuFailed(error) => Some(error.into_inner()),
        _ => None,
    });
    assert_eq!(
        host.on_event(GpuHostEvent::GpuFailed(failed.clone())),
        GpuHostOutcome::Failed(failed)
    );
    assert_eq!(host.gpu_process_id(), None);
    assert_eq!(shows.asked.get_next(), 2, "asked twice before");
    host.shutdown();
    assert!(shows.closed.load(Ordering::SeqCst));
}

/// A display of the test's: it hands the test where the host forwards its
/// ticks, if it can forward them (`forwards`), and tells it as it is
/// started and stopped, and gone.
struct Display {
    forwards: bool,
    forwarded: Sender<viz::ForwardTicks>,
    started: Sender<bool>,
    gone: Arc<AtomicBool>,
}

/// What the test hears of a [`Display`].
struct DisplaySeen {
    forwarding: Receiver<viz::ForwardTicks>,
    starts: Receiver<bool>,
    gone: Arc<AtomicBool>,
}

impl Display {
    /// A display that can forward its ticks or not (`forwards`), and what
    /// the test hears of it.
    fn watched(forwards: bool) -> (Box<dyn viz::VSyncSource>, DisplaySeen) {
        let (forwarded, forwarding) = unbounded();
        let (started, starts) = unbounded();
        let gone = Arc::new(AtomicBool::new(false));
        let display = Self {
            forwards,
            forwarded,
            started,
            gone: Arc::clone(&gone),
        };
        let seen = DisplaySeen {
            forwarding,
            starts,
            gone,
        };
        (Box::new(display), seen)
    }
}

impl viz::VSyncSource for Display {
    fn set_active(&mut self, active: bool) {
        self.started.send(active).unwrap();
    }
    fn is_active(&self) -> bool {
        false
    }
    fn interval(&self) -> Duration {
        Duration::from_micros(8_333)
    }
    fn forward_ticks(&mut self, to: viz::ForwardTicks) -> bool {
        self.forwards && self.forwarded.send(to).is_ok()
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        self.gone.store(true, Ordering::SeqCst);
    }
}

/// The display stays in the browser and Viz in the GPU process is ticked
/// by it: Viz asks for its ticks as a client wants `BeginFrame`s and lets
/// them go as none does, the browser starting and stopping the display so;
/// a tick the browser forwards is a `BeginFrame` there, at the display's
/// interval (not Viz's own 60 Hz). Shut down, the display is stopped,
/// and what it forwards to is gone.
#[test]
fn a_gpu_process_is_ticked_by_the_browsers_display() {
    let (display, seen) = Display::watched(true);
    let (mut host, from_viz) = launched_by(launching_ticked(
        "viz",
        Size::new(4, 2),
        None,
        Some(display),
    ));
    let forward = seen
        .forwarding
        .try_recv()
        .expect("the display's ticks go to the GPU process");

    let (to_client, told_client) = unbounded();
    let client = FrameSinkClient::new(move |msg| drop(to_client.send(msg)));
    host.viz()
        .send(VizMsg::RegisterFrameSinkId(
            ROOT,
            ChildProcessId::BROWSER,
            client,
        ))
        .unwrap();
    let sink = CompositorFrameSinkSender::new(ROOT, host.viz().clone());
    let needs_vsync = |from_viz: &Receiver<VizHostMsg>| {
        next(from_viz, |msg| match msg {
            VizHostMsg::NeedsVSync(on) => Some(on),
            _ => None,
        })
    };
    sink.send(CompositorFrameSinkMsg::SetNeedsBeginFrame(true))
        .unwrap();
    assert!(needs_vsync(&from_viz));
    assert_eq!(
        host.on_event(GpuHostEvent::NeedsVSync(true)),
        GpuHostOutcome::Nothing
    );
    assert_eq!(seen.starts.try_recv(), Ok(true));

    let tick = viz::VSyncTick::new(Instant::now(), Duration::from_micros(8_333));
    assert!(forward(tick));
    let deadline = Instant::now() + TIMEOUT;
    let args = loop {
        match told_client.recv_deadline(deadline).expect("a BeginFrame") {
            CompositorFrameSinkClientMsg::OnBeginFrame(args) => break args,
            _ => continue,
        }
    };
    assert!((args.interval_ms - 8.333).abs() < 0.01, "{args:?}");

    sink.send(CompositorFrameSinkMsg::SetNeedsBeginFrame(false))
        .unwrap();
    assert!(!needs_vsync(&from_viz));
    assert_eq!(
        host.on_event(GpuHostEvent::NeedsVSync(false)),
        GpuHostOutcome::Nothing
    );
    assert_eq!(seen.starts.try_recv(), Ok(false));

    host.shutdown();
    assert!(seen.gone.load(Ordering::SeqCst), "the display stopped");
    assert!(!forward(tick), "the GPU process has gone");
}

/// A GPU process hears whether its GPU may decode videos: not if the browser
/// was told that none may, nor once one has gone as its did.
#[test]
fn a_gpu_process_is_told_whether_it_may_decode_videos() {
    let said = |from_viz: &Receiver<VizHostMsg>| {
        next(from_viz, |msg| match msg {
            VizHostMsg::DecodesVideos(on) => Some(on),
            _ => None,
        })
    };
    let (mut host, from_viz) = launched("decodes", Size::new(1, 1));
    assert!(said(&from_viz));
    let _ = host.on_event(GpuHostEvent::GpuInfo(Default::default()));
    let _ = host.on_event(GpuHostEvent::DecodesVideos(true));
    let failed = next(&from_viz, |msg| match msg {
        VizHostMsg::GpuFailed(error) => Some(error.into_inner()),
        _ => None,
    });
    let outcome = host.on_event(GpuHostEvent::GpuFailed(failed));
    assert_eq!(outcome, GpuHostOutcome::StartedAgain);
    assert!(!said(&from_viz));

    let mut launcher = launching("decodes", Size::new(1, 1), None);
    if let GpuLauncher::Process { preferences, .. } = &mut launcher {
        preferences.decodes_videos = false;
    }
    let (_host, from_viz) = launched_by(launcher);
    assert!(!said(&from_viz));
}

/// The driver that decodes videos is open before the GPU process is in its sandbox,
/// which has none of its files; and isn't opened at all where no video is decoded.
#[test]
fn a_driver_is_open_before_the_sandbox() {
    for may_decode in [true, false] {
        let role = "viz that says whether a driver is open";
        let mut launcher = launching(role, Size::new(1, 1), None);
        if let GpuLauncher::Process { preferences, .. } = &mut launcher {
            preferences.decodes_videos = may_decode;
        }
        let (_host, from_viz) = launched_by(launcher);
        let mut said = Vec::new();
        let failed = next(&from_viz, |msg| match msg {
            VizHostMsg::GpuFailed(error) => Some(error.into_inner()),
            VizHostMsg::DecodesVideos(on) => {
                said.push(on);
                None
            }
            _ => None,
        });
        assert_eq!(failed, format!("open: {may_decode}"));
        let opening: &[bool] = if may_decode { &[true, false] } else { &[] };
        assert_eq!(said, opening);
    }
}

/// WebGL's, too, and the browser hears of it: one that draws on the CPU only if any may.
#[cfg(target_os = "linux")]
#[test]
fn webgl_is_open_before_the_sandbox() {
    use protocol::gpu_channel::WebGlDrivers;

    for drivers in [WebGlDrivers::Any, WebGlDrivers::Off] {
        let role = "viz that says whether WebGL is open";
        let mut launcher = launching(role, Size::new(1, 1), None);
        if let GpuLauncher::Process { preferences, .. } = &mut launcher {
            preferences.webgl = drivers;
        }
        let (mut host, from_viz) = launched_by(launcher);
        // The one started after it does as it did.
        for _ in 0..2 {
            let mut said = Vec::new();
            let failed = next(&from_viz, |msg| match msg {
                VizHostMsg::GpuFailed(error) => Some(error.into_inner()),
                VizHostMsg::OpensWebGl(on) => {
                    said.push(on);
                    None
                }
                _ => None,
            });
            let opens = drivers == WebGlDrivers::Any;
            assert_eq!(failed, format!("open: {opens}"));
            let opening: &[bool] = if opens { &[true, false] } else { &[] };
            assert_eq!(said, opening);
            let _ = host.on_event(GpuHostEvent::GpuInfo(Default::default()));
            let outcome = host.on_event(GpuHostEvent::GpuFailed(failed));
            assert_eq!(outcome, GpuHostOutcome::StartedAgain);
        }
        host.shutdown();
    }
}

/// A driver may take the GPU process down as it is opened, each time: the next
/// draws without.
#[test]
fn a_driver_that_ends_the_gpu_process_is_opened_once() {
    let (mut host, from_viz) = launched("viz whose driver ends it", Size::new(1, 1));
    let failed = next(&from_viz, |msg| match msg {
        VizHostMsg::GpuFailed(error) => Some(error.into_inner()),
        VizHostMsg::DecodesVideos(on) => {
            let _ = host.on_event(GpuHostEvent::DecodesVideos(on));
            None
        }
        VizHostMsg::GpuInfo(info) => panic!("it draws: {info:?}"),
        _ => None,
    });
    let outcome = host.on_event(GpuHostEvent::GpuFailed(failed));
    assert_eq!(outcome, GpuHostOutcome::StartedAgain);
    next(&from_viz, |msg| match msg {
        VizHostMsg::GpuInfo(_) => Some(()),
        other => panic!("{other:?}"),
    });
    host.shutdown();
}

/// A display whose ticks can't be forwarded (a timer's, which Viz polls)
/// isn't kept: the GPU process ticks itself, at 60 Hz.
#[test]
fn a_gpu_process_ticks_itself_by_a_display_that_cant_forward() {
    let (display, seen) = Display::watched(false);
    let (host, _from_viz) = launched_by(launching_ticked(
        "viz",
        Size::new(4, 2),
        None,
        Some(display),
    ));
    assert!(seen.gone.load(Ordering::SeqCst), "the display isn't kept");

    let (to_client, told_client) = unbounded();
    let client = FrameSinkClient::new(move |msg| drop(to_client.send(msg)));
    host.viz()
        .send(VizMsg::RegisterFrameSinkId(
            ROOT,
            ChildProcessId::BROWSER,
            client,
        ))
        .unwrap();
    CompositorFrameSinkSender::new(ROOT, host.viz().clone())
        .send(CompositorFrameSinkMsg::SetNeedsBeginFrame(true))
        .unwrap();
    let deadline = Instant::now() + TIMEOUT;
    let args = loop {
        match told_client.recv_deadline(deadline).expect("a BeginFrame") {
            CompositorFrameSinkClientMsg::OnBeginFrame(args) => break args,
            _ => continue,
        }
    };
    assert!((args.interval_ms - 16.667).abs() < 0.01, "{args:?}");
    assert!(seen.starts.try_recv().is_err());
}

/// The browser keeps a sink's client's end while the sink is registered
/// with a GPU process, and lets go of it as the sink is invalidated, or
/// if it isn't registered after all (the GPU process has gone).
#[test]
fn a_sinks_client_is_kept_while_it_is_registered() {
    let (mut host, _from_viz) = launched("viz", Size::new(1, 1));
    let held = Arc::new(());
    let client = |held: &Arc<()>| {
        let held = held.clone();
        FrameSinkClient::new(move |_| {
            let _ = &held;
        })
    };
    let sink = FrameSinkId {
        client_id: 3,
        sink_id: 1,
    };
    host.viz()
        .send(VizMsg::RegisterFrameSinkId(
            sink,
            ChildProcessId::BROWSER,
            client(&held),
        ))
        .unwrap();
    assert_eq!(Arc::strong_count(&held), 2);
    host.viz()
        .send(VizMsg::InvalidateFrameSinkId(sink))
        .unwrap();
    assert_eq!(Arc::strong_count(&held), 1);

    host.shutdown();
    let refused = host.viz().send(VizMsg::RegisterFrameSinkId(
        sink,
        ChildProcessId::BROWSER,
        client(&held),
    ));
    assert!(refused.is_err());
    assert_eq!(Arc::strong_count(&held), 1);
}

/// A GPU process that has gone, or sends what Viz never does, is Viz
/// failing: the browser is told once, and ends the process as it is, and
/// stops the display that ticked it.
#[test]
fn a_gpu_process_gone_or_bad_is_viz_failing() {
    for (role, why) in [
        ("gone", "the GPU process has gone"),
        ("garbage", "the GPU process sent a bad message"),
        (
            "a hit-test list past the limit",
            "the GPU process sent a bad message",
        ),
    ] {
        let (display, seen) = Display::watched(true);
        let (mut host, from_viz) =
            launched_by(launching_ticked(role, Size::new(1, 1), None, Some(display)));
        let failed = next(&from_viz, |msg| match msg {
            VizHostMsg::GpuFailed(error) => Some(error.into_inner()),
            _ => None,
        });
        assert_eq!(failed, why, "{role}");
        let started = Instant::now();
        assert_eq!(
            host.on_event(GpuHostEvent::GpuFailed(failed)),
            GpuHostOutcome::Failed(why.into()),
            "{role}: it never ran, and isn't started again"
        );
        // Ended there and then, not waited for.
        assert!(!host.runs_viz(), "{role}");
        assert!(seen.gone.load(Ordering::SeqCst), "{role}");
        assert!(started.elapsed() < Duration::from_secs(1), "{role}");
        assert!(
            host.viz()
                .send(VizMsg::InvalidateFrameSinkId(ROOT))
                .is_err()
        );
        // Said once.
        assert!(
            from_viz
                .try_iter()
                .all(|msg| !matches!(msg, VizHostMsg::GpuFailed(_))),
            "{role}"
        );
    }
}
