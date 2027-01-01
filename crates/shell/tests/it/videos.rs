//! A video whose player hands its pictures to Viz as they are decoded, with
//! their times, on a page whose main and compositor threads may be busy: it
//! goes on without them. They are in memory, or a decoder of Viz's process has
//! left them on the GPU, which the player sent the packets to.

use std::collections::VecDeque;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use compositor::mojo_embedder::ChannelLayerTreeFrameSink;
use compositor::{
    ClientSharedImage, CompositorHandle, CompositorSender, Layer, LayerId, LayerTreeHost,
    LayerTreeSettings, OverscrollBehavior, PictureLayer, PropertyTrees, ProxyMain, ScrollNode,
    SharedImages, ToMainThread, VideoEvent, VideoLayer, VideoMemory, VideoStream, channel,
};
use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
use crossbeam_channel::{Receiver, Sender, unbounded};
use gfx::{Color, PointF, RectF, Size, SizeF};
use ipc::TimeTicks;
use protocol::LocalFrameToken;
use protocol::renderer::CompositorMsg;
use protocol::video_decoder::{
    DecodedPictureInfo, MAX_PICTURES_HELD, VideoCodec, VideoDecoderConfig,
};
use protocol::viz::{
    ChildProcessId, CompositorFrameSinkSender, CopyOutputRequestId, DisplayMsg, FrameSinkClient,
    FrameSinkId, LocalSurfaceId, Mailbox, SharedImageLimits, VizHostMsg, VizInit, VizMsg,
    YuvColorSpace, YuvMatrix, YuvRange, chroma_size,
};
use renderer::video_decoder::{GpuPicture, GpuVideoDecoder, Over, Received, Sent};
use viz::test_decoder::{PictureTextures, SoftwareDecoders, TexturePool, Track, grays, nth_gray};
use viz::{
    AggregatedFrame, CantDecode, Decoded, DecodingDevice, DirectRenderer, GpuSharedImages,
    PictureDecoder, PictureDecoderFactory, Pixels, UnfinishedPicture, VSyncSource, VSyncTick,
    WgpuRenderer,
};

use crate::video_decoders::{Decoders, wait_until};

/// How long what should come soon is waited for: much longer than it takes.
const LONG: Duration = Duration::from_secs(60);
const VIEWPORT: Size = Size::new(1280, 720);
const SINK: FrameSinkId = FrameSinkId {
    client_id: 1,
    sink_id: 1,
};
const LOCAL_ROOT: LocalFrameToken = LocalFrameToken([1; 16]);
/// 60 times a second.
const REFRESH: Duration = Duration::from_nanos(16_666_667);

/// A display that refreshes 60 times a second, from a thread of its own, as
/// a window's does.
struct Display {
    ticks: Receiver<VSyncTick>,
    active: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Display {
    fn new() -> Self {
        let (to, ticks) = unbounded();
        let active = Arc::new(AtomicBool::new(false));
        let ended = Arc::new(AtomicBool::new(false));
        let (is_active, has_ended) = (active.clone(), ended.clone());
        let thread = std::thread::spawn(move || {
            let mut timestamp = Instant::now();
            while !has_ended.load(Ordering::Relaxed) {
                timestamp += REFRESH;
                std::thread::sleep(timestamp.saturating_duration_since(Instant::now()));
                let tick = VSyncTick::new(timestamp, REFRESH);
                if is_active.load(Ordering::Relaxed) && to.send(tick).is_err() {
                    return;
                }
            }
        });
        Self {
            ticks,
            active,
            ended,
            thread: Some(thread),
        }
    }
}

impl VSyncSource for Display {
    fn set_active(&mut self, active: bool) {
        self.active.store(active, Ordering::Relaxed);
    }

    fn is_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    fn interval(&self) -> Duration {
        REFRESH
    }

    fn external_receiver(&self) -> Option<&Receiver<VSyncTick>> {
        Some(&self.ticks)
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        self.ended.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

/// Draws nothing, with no GPU, though one is lost when it is told so.
#[derive(Default)]
struct NoGpu {
    new_device: bool,
}

impl DirectRenderer for NoGpu {
    fn lose_context(&mut self) {
        self.new_device = true;
    }
    fn took_new_device(&mut self) -> bool {
        std::mem::take(&mut self.new_device)
    }
    fn resize(&mut self, _: Size, _: f32) {}
    fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {}
    fn create_shared_image(
        &mut self,
        _: Size,
        _: Pixels<'_>,
    ) -> Result<Arc<dyn std::any::Any + Send + Sync>, viz::SharedImageFailure> {
        Ok(Arc::new(()))
    }
}

/// A page and all it is drawn by. The test is its main thread.
struct Page {
    host: Option<LayerTreeHost<ProxyMain>>,
    compositor: Option<CompositorHandle>,
    asked: Receiver<ToMainThread>,
    images: Arc<SharedImages>,
    viz: Sender<VizMsg>,
    /// What Viz tells the browser.
    told: Receiver<VizHostMsg>,
    viz_thread: Option<JoinHandle<()>>,
    scrolled: f32,
}

/// How far down the page goes.
const PAGE_HEIGHT: f32 = 100_000.0;

/// Where a video is on it.
const VIDEO: RectF = RectF {
    x: 100.0,
    y: 100.0,
    width: 960.0,
    height: 540.0,
};

impl Page {
    /// Drawn by what `renderer` makes.
    fn new<R: DirectRenderer + 'static>(
        renderer: impl FnOnce() -> Result<R, String> + Send + 'static,
    ) -> Self {
        let (viz, rx) = unbounded();
        let init = VizInit {
            root_frame_sink: SINK,
            shared_image_limits: SharedImageLimits::default(),
        };
        let (host, told) = unbounded();
        let viz_thread = viz::spawn_viz_compositor_thread_with_vsync(
            rx,
            init,
            Arc::new(move |msg| {
                // The page may have gone before Viz has.
                let _ = host.send(msg);
            }),
            Box::new(Display::new()),
            renderer,
        )
        .unwrap();
        let (to_compositor, receiver) = channel();
        let client = client_of(to_compositor);
        let process = ChildProcessId::BROWSER;
        viz.send(VizMsg::RegisterFrameSinkId(SINK, process, client))
            .unwrap();
        let resized = DisplayMsg::Resize(VIEWPORT, 1.0);
        viz.send(VizMsg::Display(resized)).unwrap();

        let sink = CompositorFrameSinkSender::new(SINK, viz.clone());
        let to_viz = sink.clone();
        let images = SharedImages::new(move |msg| to_viz.send(msg));
        let compositor = CompositorHandle::spawn(receiver, 1, 0).unwrap();
        let (ask, asked) = unbounded();
        let mut host = LayerTreeHost::new_threaded(
            LOCAL_ROOT,
            LayerTreeSettings {
                shared_images: images.clone(),
                ..LayerTreeSettings::default()
            },
            Box::new(ChannelLayerTreeFrameSink::new(sink)),
            &compositor,
            move |task| {
                let _ = ask.send(task);
            },
            unbounded().0.into(),
        );
        host.set_viewport_rect_and_scale(VIEWPORT, 1.0, LocalSurfaceId::default());
        host.set_viewport_scroll_node(Some(ScrollNode {
            container_bounds: VIEWPORT.to_f32(),
            bounds: SizeF::new(VIEWPORT.width as f32, PAGE_HEIGHT),
            user_scrollable_horizontal: false,
            user_scrollable_vertical: true,
            overscroll_behavior: OverscrollBehavior::AUTO,
        }));
        Self {
            host: Some(host),
            compositor: Some(compositor),
            asked,
            images,
            viz,
            told,
            viz_thread: Some(viz_thread),
            scrolled: 0.0,
        }
    }

    /// The color in the middle of the video, drawn again: RGBA.
    fn color_of_video(&self) -> [u8; 4] {
        let copy = DisplayMsg::RequestCopyOfOutput(CopyOutputRequestId(1));
        self.viz.send(VizMsg::Display(copy)).unwrap();
        let copy = loop {
            let told = self.told.recv_timeout(LONG).expect("a copy");
            if let VizHostMsg::CopyOutputResult(_, copy) = told {
                break copy.expect("a renderer whose output is read back");
            }
        };
        let x = (VIDEO.x + VIDEO.width / 2.0) as usize;
        let y = (VIDEO.y + VIDEO.height / 2.0) as usize;
        let at = 4 * (y * copy.size.width as usize + x);
        copy.pixels[at..at + 4].try_into().unwrap()
    }

    fn host(&mut self) -> &mut LayerTreeHost<ProxyMain> {
        self.host.as_mut().unwrap()
    }

    /// Puts `video` on it, over stripes all the way down.
    fn show(&mut self, video: &VideoStream) {
        let width = VIEWPORT.width as f32;
        let mut stripes = DisplayItemList::new();
        for row in 0..(PAGE_HEIGHT as u32 / 20) {
            let shade = (row * 7 % 200) as u8;
            stripes.push_op(PaintOp::DrawRect {
                rect: RectF::new((row % 9) as f32, row as f32 * 20.0, width * 0.8, 10.0),
                flags: PaintFlags::fill(Color::rgb(shade, 90, 200 - shade)),
            });
        }
        stripes.finalize();
        let page = PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(width, PAGE_HEIGHT),
            display_list: Arc::new(stripes),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        };
        let mut fixed = PropertyTrees::default();
        fixed.transform.push(compositor::TransformNode {
            parent: Some(compositor::TransformNodeId(0)),
            fixed: true,
            ..Default::default()
        });
        let bounds = SizeF::new(VIDEO.width, VIDEO.height);
        let video = VideoLayer {
            id: LayerId(2),
            bounds,
            stream: video.id(),
            rotation: Default::default(),
            properties: compositor::LayerProperties {
                transform: compositor::TransformNodeId(1),
                origin: PointF::new(VIDEO.x, VIDEO.y),
                fixed: true,
                ..Default::default()
            },
        };
        self.host()
            .set_layers([Layer::from(page), Layer::from(video)], fixed);
        self.host().set_needs_begin_main_frame(true);
    }

    /// A main frame, when one is asked for, before `until`: `scrolls`, or
    /// nothing new. Whether there was one.
    fn main_frame(&mut self, scrolls: bool, until: Instant) -> bool {
        match self.asked.recv_deadline(until) {
            Ok(ToMainThread::BeginMainFrame { .. }) => {
                if scrolls {
                    self.scrolled = (self.scrolled + 37.0) % (PAGE_HEIGHT - 1000.0);
                    let offset = PointF::new(0.0, self.scrolled);
                    self.host().set_root_scroll_offset(offset);
                }
                self.host().commit(Vec::new());
                true
            }
            Ok(_) | Err(_) => false,
        }
    }

    /// Its first main frame, after which it changes no more.
    fn run_till_it_is_drawn(&mut self) {
        while !self.main_frame(false, Instant::now() + LONG) {}
        self.host().set_needs_begin_main_frame(false);
    }

    /// The next draw, which is soon, is on another.
    fn lose_the_gpu(&self) {
        for msg in [DisplayMsg::LoseContext, DisplayMsg::ForceRedraw] {
            self.viz.send(VizMsg::Display(msg)).unwrap();
        }
    }

    /// Has the compositor thread do nothing till what this returns is sent
    /// to or dropped, and waits till it does nothing.
    fn stop_the_compositor_thread(&self) -> Sender<()> {
        let (go_on, waits) = unbounded::<()>();
        let (stops, stopped) = unbounded();
        let compositor = self.compositor.as_ref().unwrap();
        assert!(compositor.post_barrier(move || {
            stops.send(()).unwrap();
            let _ = waits.recv();
        }));
        stopped.recv_timeout(LONG).expect("it gets to it");
        go_on
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        drop(self.host.take());
        drop(self.compositor.take());
        let shut_down = VizMsg::Display(DisplayMsg::Shutdown);
        let sent = self.viz.send(shut_down);
        let ended = self.viz_thread.take().unwrap().join();
        if !std::thread::panicking() {
            sent.unwrap();
            ended.unwrap();
        }
    }
}

/// The renderer's end of what Viz tells it, as in the browser's process.
fn client_of(to_compositor: CompositorSender) -> FrameSinkClient {
    FrameSinkClient::new(move |msg| {
        let msg = CompositorMsg::from(msg);
        // It may have ended before Viz.
        let _ = to_compositor.send(Some(LOCAL_ROOT), msg);
    })
}

/// How a video is played.
#[derive(Clone, Copy)]
struct Video {
    size: Size,
    /// How long each picture shows.
    period: Duration,
    pictures: usize,
}

/// Pictures the player keeps ready: what Firefox's aims for.
const AHEAD: usize = 10;

/// Those of a decoder's on the GPU: fewer, as each keeps the decoder from one
/// of its few textures.
const AHEAD_ON_GPU: usize = 4;

const COLOR_SPACE: YuvColorSpace = YuvColorSpace {
    matrix: YuvMatrix::Bt709,
    range: YuvRange::Limited,
};

/// A video that is decoded in Viz's process.
struct GpuVideo {
    decoder: GpuVideoDecoder,
    /// After its last packet the first comes again.
    track: Track,
    /// How many were sent.
    sent: usize,
    woken: Receiver<()>,
}

impl GpuVideo {
    /// `track`, which one of `decoders` begins to decode.
    fn new(decoders: &Decoders, track: Track) -> Self {
        let (decoder, woken) = decoders.create(track.codec, track.size, track.extra_data);
        Self {
            decoder,
            track,
            sent: 0,
            woken,
        }
    }

    /// The next picture, once there is one.
    fn next(&mut self) -> Result<GpuPicture, Over> {
        loop {
            if let Received::Picture(picture) = self.decoder.receive()? {
                return Ok(picture);
            }
            let packets = &self.track.packets;
            while self
                .decoder
                .send(packets[self.sent % packets.len()], Some(Duration::ZERO))?
                == Sent::Taken
            {
                self.sent += 1;
            }
            self.woken.recv_timeout(LONG).expect("it answers");
        }
    }
}

/// What came of it: which picture was seen when.
struct Played {
    start: TimeTicks,
    shown: Vec<(usize, TimeTicks)>,
}

/// A video's player.
struct Player {
    images: Arc<SharedImages>,
    stream: VideoStream,
    events: Receiver<VideoEvent>,
    memory: Arc<VideoMemory>,
    size: Size,
    /// What gives it its pictures on the GPU. The others are of one gray, in
    /// memory.
    decoder: Option<GpuVideo>,
}

impl Player {
    /// Opens a video of pictures of `size`, and puts it on `page`.
    fn on(page: &mut Page, size: Size) -> Self {
        let (hear, events) = unbounded();
        let stream = page
            .images
            .open_video(move |event| {
                let _ = hear.send(event);
            })
            .expect("room for one");
        page.show(&stream);
        Self {
            images: page.images.clone(),
            stream,
            events,
            memory: VideoMemory::new(),
            size,
            decoder: None,
        }
    }

    fn picture(&mut self) -> ClientSharedImage {
        if let Some(decoder) = &mut self.decoder {
            let GpuPicture { held, .. } = decoder.next().expect("its decoder goes on");
            let id = held.id();
            let image = self
                .images
                .create_decoded(&self.memory, id, COLOR_SPACE, held);
            return image.expect("room for as few as these");
        }
        let row = vec![128_u8; self.size.width as usize];
        let rows =
            |plane: Size| std::iter::repeat_n(&row[..plane.width as usize], plane.height as usize);
        let chroma = chroma_size(self.size);
        let planes = [rows(self.size), rows(chroma), rows(chroma)];
        self.images
            .create_video(&self.memory, self.size, COLOR_SPACE, planes)
            .expect("room for as few as these")
    }

    /// Shows one picture, from now on, as a video that hasn't begun or is
    /// paused does, and waits till it is seen.
    fn show_one(&mut self) {
        let picture = self.picture();
        let name = picture.mailbox();
        self.stream.set_frames(&[(picture, TimeTicks::now())]);
        self.hear(|event| matches!(event, VideoEvent::Shown { image, .. } if *image == name));
    }

    /// Waits for `event`.
    fn hear(&self, event: impl Fn(&VideoEvent) -> bool) {
        while !event(&self.events.recv_timeout(LONG).expect("it is told")) {}
    }

    /// Plays `video` on a thread of its own, from the picture it shows
    /// ([`show_one`](Self::show_one)). Ends as the last picture is seen, as
    /// it is however late, or was to be long ago.
    fn play(mut self, video: Video) -> JoinHandle<Played> {
        std::thread::spawn(move || {
            let Video {
                period, pictures, ..
            } = video;
            let ahead = match self.decoder {
                Some(_) => AHEAD_ON_GPU,
                None => AHEAD,
            };
            // The first ones are made in the meantime.
            let start = after(TimeTicks::now(), Duration::from_millis(300));
            let show_at = |n: usize| after(start, period * n as u32);
            let mut names: Vec<Mailbox> = Vec::new();
            let mut next: VecDeque<(ClientSharedImage, TimeTicks)> = VecDeque::new();
            let mut shown = Vec::new();
            let last = after(show_at(pictures), LONG);
            while TimeTicks::now() < last && shown.last().is_none_or(|&(n, _)| n + 1 < pictures) {
                // Past, seen or not: Viz has those to come.
                let now = TimeTicks::now();
                while next.get(1).is_some_and(|(_, show_at)| *show_at <= now) {
                    next.pop_front();
                }
                while next.len() < ahead && names.len() < pictures {
                    let picture = self.picture();
                    names.push(picture.mailbox());
                    next.push_back((picture, show_at(names.len() - 1)));
                    self.stream.set_frames(next.make_contiguous());
                }
                if let Ok(VideoEvent::Shown { image, at }) = self.events.recv_timeout(period) {
                    let n = names.iter().position(|name| *name == image).unwrap();
                    shown.push((n, at));
                }
            }
            Played { start, shown }
        })
    }
}

fn after(at: TimeTicks, time: Duration) -> TimeTicks {
    at.checked_add(time).unwrap()
}

/// The video goes on to its last picture while the compositor thread and
/// the main thread do nothing at all, and its player hears of it: neither
/// goes on till it has.
#[test]
fn a_video_plays_on_while_the_page_does_nothing() {
    let mut page = Page::new(|| Ok(NoGpu::default()));
    let player = Player::on(&mut page, SMALL);
    page.run_till_it_is_drawn();
    plays_on_while_nothing_else_does(&page, player, 40);
}

const SMALL: Size = Size::new(64, 36);

fn plays_on_while_nothing_else_does(page: &Page, mut player: Player, pictures: usize) {
    let video = Video {
        size: SMALL,
        period: Duration::from_millis(20),
        pictures,
    };
    player.show_one();
    let go_on = page.stop_the_compositor_thread();
    let shown = player.play(video).join().unwrap().shown;
    // On a busy computer some may be passed over, but none comes again.
    assert!(shown.is_sorted_by(|a, b| a.0 < b.0), "{shown:?}");
    assert_eq!(shown.last().map(|&(n, _)| n), Some(video.pictures - 1));
    assert!(shown.len() > 1, "more than where it ends: {shown:?}");
    drop(go_on);
}

/// A page drawn by the GPU, with a video that `factory`'s decoders decode there,
/// each picture lighter than the one before.
fn page_with_decoder(factory: SoftwareDecoders) -> (Page, Player, Decoders) {
    let images = GpuSharedImages::new();
    let of_viz = images.clone();
    let mut page = Page::new(move || WgpuRenderer::offscreen(VIEWPORT, of_viz));
    let track = grays();
    let mut player = Player::on(&mut page, track.size);
    page.run_till_it_is_drawn();
    let decoders = Decoders::new(&images, factory);
    player.decoder = Some(GpuVideo::new(&decoders, track));
    (page, player, decoders)
}

/// Those whose pictures are as this system's decoders leave them.
fn software_decoders() -> SoftwareDecoders {
    SoftwareDecoders::new(*PictureTextures::ALL.last().unwrap())
}

/// The video on `page` is of `gray`, black being 16 and white 235.
fn assert_is_gray(page: &Page, gray: u8) {
    let shown = page.color_of_video();
    let expected = (f32::from(gray) - 16.0) * 255.0 / 219.0;
    let near = |channel: &u8| (f32::from(*channel) - expected).abs() < 3.0;
    assert!(shown[..3].iter().all(near), "{gray}: {shown:?}, {expected}");
}

/// A decoder on the GPU has all its pictures shown with a few textures, each
/// picture as it is while it is shown: the textures are the decoder's again once
/// another picture is shown, the last picture's too, though nothing more is
/// drawn.
#[test]
fn a_decoders_few_textures_show_all_its_pictures() {
    for &textures in PictureTextures::ALL {
        let factory = SoftwareDecoders::new(textures);
        let (page, mut player, _decoders) = page_with_decoder(factory.clone());
        let mut last = 0;
        for n in 0..30 {
            player.show_one();
            last = nth_gray(n);
            assert_is_gray(&page, last);
            // Those that the player has, or is about to, the one before, and
            // the next.
            let out = factory.pictures_out();
            assert!(out <= MAX_PICTURES_HELD + 2, "{textures:?}, {n}: {out}");
        }
        player.decoder = None;
        let out = |count| move || factory.pictures_out() == count;
        wait_until("only the one it shows is out", out.clone()(1));
        assert_is_gray(&page, last);
        drop(player);
        wait_until("it has all its pictures back", out(0));
    }
}

/// So does a video whose decoder is on the GPU.
#[test]
fn a_video_decoded_on_the_gpu_plays_on_while_the_page_does_nothing() {
    let (page, player, _decoders) = page_with_decoder(software_decoders());
    plays_on_while_nothing_else_does(&page, player, 20);
}

/// Set in the process a test runs in by itself.
const ALONE: &str = "MACHOPO_TEST_VIDEO_ALONE";

/// The GPU lost with a decoder's textures on it, the decoder is lost too, and
/// there is no other, as what it decoded may be why. The video is seen again as
/// its player decodes it by itself.
#[test]
fn a_video_decoded_on_the_gpu_is_seen_again_once_it_is_lost() {
    // All that is drawn in a process is on one device: lost here, other
    // tests' would go with it.
    if std::env::var_os(ALONE).is_none() {
        let name = "videos::a_video_decoded_on_the_gpu_is_seen_again_once_it_is_lost";
        let output = Command::new(std::env::current_exe().unwrap())
            .args([name, "--exact"])
            .env(ALONE, "1")
            .output()
            .unwrap();
        let said = |bytes| String::from_utf8_lossy(bytes).into_owned();
        let (stdout, stderr) = (said(&output.stdout), said(&output.stderr));
        let passed = output.status.success() && stdout.contains("1 passed");
        assert!(passed, "{stdout}{stderr}");
        return;
    }
    let (page, mut player, decoders) = page_with_decoder(software_decoders());
    player.show_one();
    page.lose_the_gpu();
    player.hear(|event| *event == VideoEvent::ContextLost);
    // What it had told of went with the GPU.
    let mut lost = player.decoder.take().unwrap();
    let left = std::iter::from_fn(|| lost.next().ok()).count();
    assert!(left <= MAX_PICTURES_HELD, "{left}");
    assert!(GpuVideo::new(&decoders, grays()).next().is_err(), "another");
    player.show_one();
    assert_is_gray(&page, 128);
}

/// The GPU lost with what was on it, a paused video's player hears of it,
/// and has its picture seen again by giving it again, the page doing
/// nothing for it.
#[test]
fn a_paused_video_is_seen_again_once_its_gpu_is_lost() {
    let mut page = Page::new(|| Ok(NoGpu::default()));
    let mut player = Player::on(&mut page, SMALL);
    page.run_till_it_is_drawn();
    player.show_one();
    page.lose_the_gpu();
    player.hear(|event| *event == VideoEvent::ContextLost);
    player.show_one();
}

/// What a measurement is of: a video or none, on a page that scrolls or
/// doesn't, something of which stops for three seconds or doesn't.
#[derive(Clone, Copy)]
struct Measured {
    video: Option<Video>,
    /// Its decoder leaves its pictures on the GPU; they aren't copied there.
    on_gpu: bool,
    scrolls: bool,
    stops: Stops,
}

#[derive(Clone, Copy, PartialEq)]
enum Stops {
    Nothing,
    Main,
    Compositor,
}

/// How long a video that is measured is, and when what stops does.
const MEASURED: Duration = Duration::from_secs(5);
const STOPS_AT: Duration = Duration::from_millis(1300);
const STOPPED: Duration = Duration::from_secs(3);

impl Measured {
    /// `1080p60-scrolls-main`: the video (`4k30`, `none`; `4k30gpu`, decoded
    /// there), what the page does (`still`), and what stops (`compositor`,
    /// `nothing`).
    fn named(name: &str) -> Option<Self> {
        let mut parts = name.split('-');
        let video = |size, per_second: u32| {
            let period = Duration::from_secs(1) / per_second;
            Some(Video {
                size,
                period,
                pictures: MEASURED.as_secs() as usize * per_second as usize,
            })
        };
        let name = parts.next()?;
        let on_gpu = name.ends_with("gpu");
        let video = match name.strip_suffix("gpu").unwrap_or(name) {
            "1080p60" => video(Size::new(1920, 1080), 60),
            "4k30" => video(Size::new(3840, 2160), 30),
            "none" => None,
            _ => return None,
        };
        let scrolls = match parts.next()? {
            "scrolls" => true,
            "still" => false,
            _ => return None,
        };
        let stops = match parts.next()? {
            "nothing" => Stops::Nothing,
            "main" => Stops::Main,
            "compositor" => Stops::Compositor,
            _ => return None,
        };
        Some(Self {
            video,
            on_gpu,
            scrolls,
            stops,
        })
    }
}

/// Makes a picture of the same gray of any packet, and writes each texture once:
/// what a decoder's own work costs the CPU isn't what is measured.
struct AllGray;

impl PictureDecoderFactory for AllGray {
    fn create(
        &self,
        device: DecodingDevice,
        config: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        let textures = *PictureTextures::ALL.last().unwrap();
        Ok(Box::new(Gray {
            textures: TexturePool::new(device, textures, config.size),
            size: config.size,
            next: None,
        }))
    }
}

struct Gray {
    textures: TexturePool,
    size: Size,
    /// The time of the picture that it has yet to give.
    next: Option<Option<Duration>>,
}

impl PictureDecoder for Gray {
    fn send(&mut self, _: &[u8], time: Option<Duration>) -> Result<(), CantDecode> {
        self.next = Some(time);
        Ok(())
    }

    fn finish(&mut self) -> Result<(), CantDecode> {
        Ok(())
    }

    fn receive(&mut self) -> Result<Option<Box<dyn UnfinishedPicture>>, CantDecode> {
        let Some(time) = self.next.take() else {
            return Ok(None);
        };
        Ok(Some(Box::new(Decoded {
            picture: self.textures.gray(128)?,
            time,
            info: DecodedPictureInfo {
                size: self.size,
                pixel_aspect: None,
                matrix: 1,
                is_full_range: false,
            },
        })))
    }
}

/// Five seconds of what `MACHOPO_BENCH_VIDEO` names, drawn by this
/// computer's GPU for a display of 60 refreshes a second: how many of its
/// pictures no one sees, and how many a refresh or more late. It says
/// nothing of a computer that isn't this one, so only `bench.py video` runs
/// it, once for each name, whose CPU time is what its process took.
#[test]
#[ignore = "a measurement: scripts/bench.py video"]
fn bench_video() {
    let name = std::env::var("MACHOPO_BENCH_VIDEO").expect("what to measure");
    let measured = Measured::named(&name).expect("something there is");
    let images = GpuSharedImages::new();
    let of_viz = images.clone();
    let mut page = Page::new(move || WgpuRenderer::offscreen(VIEWPORT, of_viz));
    let size = measured.video.map_or(SMALL, |video| video.size);
    let mut player = Player::on(&mut page, size);
    page.run_till_it_is_drawn();
    let mut decoders = None;
    if measured.on_gpu {
        let decoders = decoders.insert(Decoders::new(&images, AllGray));
        let track = Track {
            codec: VideoCodec::H264,
            size,
            extra_data: &[],
            packets: vec![&[0]],
        };
        player.decoder = Some(GpuVideo::new(decoders, track));
    }
    // A video is seen before it plays: the GPU has drawn one by then.
    player.show_one();
    page.host().set_needs_begin_main_frame(measured.scrolls);
    let (played, _paused) = match measured.video {
        Some(video) => (Some(player.play(video)), None),
        None => (None, Some(player)),
    };
    let started = Instant::now();
    let mut stops = measured.stops;
    let goes_on = || match &played {
        Some(played) => !played.is_finished(),
        None => started.elapsed() < MEASURED,
    };
    while goes_on() {
        page.main_frame(measured.scrolls, Instant::now() + Duration::from_millis(50));
        if started.elapsed() > STOPS_AT && stops != Stops::Nothing {
            let go_on = (stops == Stops::Compositor).then(|| page.stop_the_compositor_thread());
            std::thread::sleep(STOPPED);
            drop(go_on);
            stops = Stops::Nothing;
        }
    }
    if let (Some(video), Some(played)) = (measured.video, played) {
        let Played { start, shown } = played.join().unwrap();
        let late = shown.iter().filter(|&&(n, at)| {
            // Seen at the refresh after it was to be, or that at which it
            // was to be, give or take the clocks.
            let refresh_after = video.period * n as u32 + REFRESH;
            at > after(start, refresh_after + Duration::from_millis(2))
        });
        let unseen: Vec<usize> = (0..video.pictures)
            .filter(|n| shown.iter().all(|(seen, _)| seen != n))
            .collect();
        println!(
            "bench_video: {{\"pictures\": {}, \"unseen\": {unseen:?}, \"late\": {}}}",
            video.pictures,
            late.count(),
        );
    }
}
