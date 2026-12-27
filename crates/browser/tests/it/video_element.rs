//! A page's `<video>`, from its file on a server to the device and to Viz: what is seen
//! and what is heard come together, and the pictures are seen whoever decodes them.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use audio::{AudioDevice, AudioManager, StereoFrame};
use browser::{
    AudioService, ContentsEvent, GpuHost, GpuHostEvent, GpuHostOutcome, RenderProcessHosts,
    RendererLauncher, WebContents,
};
use crossbeam_channel::{Receiver, unbounded};
use gfx::{Color, Size};
use ipc::TimeTicks;
use net::test_server::{Route, TestServer};
use protocol::gpu_channel::GpuDebug;
use protocol::renderer::RendererHostMsg;
use protocol::video_decoder::{DecodedPictureInfo, VideoCodec, VideoDecoderConfig};
use protocol::viz::{
    ChildProcessId, CompositorFrameSinkMsg, CompositorFrameSinkSender, FrameSinkClient,
    LocalSurfaceId, Material, SharedImageFormat, SurfaceRange, VizHostMsg, VizMsg,
};
use viz::test_decoder::{PictureTextures, SoftwareDecoders, TexturePool, nth_gray};
use viz::{
    CantDecode, Decoded, DecodingDevice, PictureDecoder, PictureDecoderFactory, UnfinishedPicture,
};

use crate::dom_storage::titles_until;
#[cfg(target_os = "macos")]
use crate::gpu_process::launched_falling_back_to;
use crate::gpu_process::{ROOT, copy_hearing, frame, launched};
use crate::navigation::{
    SCRIPT_ENGINES, TIMEOUT, TestTab, in_memory, next_tab_id, renderer_message, server,
    tab_shown_to, tab_with_renderer_flags,
};
use crate::renderer_process::launching;

/// 3 s of black and silence, but for a white picture and the beginning of a beep each
/// at 0.52 s and every 0.68 s from there: four of them.
const FLASH_AND_BEEP: [(&str, &str, &[u8]); 2] = [
    (
        "/mp4",
        "video/mp4",
        include_bytes!("../../../media/tests/data/flash-and-beep.mp4"),
    ),
    (
        "/webm",
        "video/webm",
        include_bytes!("../../../media/tests/data/flash-and-beep.webm"),
    ),
];
const RATE: u32 = 48_000;

/// When each beep is heard.
type Beeps = Arc<Mutex<Vec<TimeTicks>>>;

/// Opens devices that nobody hears but the test.
struct Listening {
    manager: audio::FakeAudioManager<fn(&[StereoFrame])>,
    beeps: Beeps,
    /// For how long a device is to have nothing to play, once, after the second beep.
    dry_for: Option<Duration>,
}

struct ListenedTo {
    device: Box<dyn AudioDevice>,
    /// How many frames of silence came last.
    silent: usize,
    beeps: Beeps,
    dry_for: Option<Duration>,
}

impl AudioManager for Listening {
    fn open_output(&mut self, now: TimeTicks) -> Option<Box<dyn AudioDevice>> {
        Some(Box::new(ListenedTo {
            device: self.manager.open_output(now)?,
            silent: usize::MAX,
            beeps: self.beeps.clone(),
            dry_for: self.dry_for,
        }))
    }
}

impl AudioDevice for ListenedTo {
    fn sample_rate(&self) -> u32 {
        self.device.sample_rate()
    }

    fn is_lost(&self, now: TimeTicks) -> bool {
        self.device.is_lost(now)
    }

    fn room(&mut self, now: TimeTicks) -> usize {
        if self.beeps.lock().unwrap().len() == 2
            && let Some(dry_for) = self.dry_for.take()
        {
            // The thread that fills it is late, as a busy machine has it.
            let runs_out = self.next_heard().saturating_since(TimeTicks::now());
            std::thread::sleep(runs_out + dry_for);
            return self.device.room(TimeTicks::now());
        }
        self.device.room(now)
    }

    fn next_heard(&self) -> TimeTicks {
        self.device.next_heard()
    }

    fn write(&mut self, frames: &[StereoFrame]) {
        let first = self.next_heard();
        for (at, [left, _]) in frames.iter().enumerate() {
            if left.abs() < 0.1 {
                self.silent = self.silent.saturating_add(1);
                continue;
            }
            // Longer than a wave of the beep goes through 0 for.
            if std::mem::take(&mut self.silent) > RATE as usize / 10 {
                let after = Duration::from_secs(at as u64) / RATE;
                self.beeps
                    .lock()
                    .unwrap()
                    .push(first.checked_add(after).unwrap());
            }
        }
        self.device.write(frames);
    }
}

/// When Viz shows the white pictures, by image: as it was told last before that came.
#[derive(Default)]
struct Flashes {
    white: BTreeMap<u64, Option<TimeTicks>>,
}

impl Flashes {
    fn see(&mut self, msg: CompositorFrameSinkMsg) {
        match msg {
            CompositorFrameSinkMsg::CreateSharedImage {
                mailbox,
                format: SharedImageFormat::I420(layout),
                pixels,
                ..
            } => {
                let pixels = protocol::SharedBuffer::from(pixels);
                let mut first = [0];
                assert!(pixels.copy_to(layout.y.offset as usize, &mut first));
                if first[0] > 128 {
                    self.white.insert(mailbox.0, None);
                }
            }
            CompositorFrameSinkMsg::SetVideoFrames { frames, .. } => {
                let now = TimeTicks::now();
                for frame in frames.iter() {
                    if let Some(at) = self.white.get_mut(&frame.image.0)
                        && at.is_none_or(|at| at > now)
                    {
                        *at = Some(frame.show_at);
                    }
                }
            }
            _ => {}
        }
    }
}

/// How far from its beep a flash may be: what the audio service lets the time that
/// sound comes out be off by before it says so (5 ms), and where in its first wave a
/// beep is one.
const TOGETHER: Duration = Duration::from_millis(6);

/// How far apart each flash and its beep are, as the file at `path` is played by a page in
/// a process of `launcher`'s, on a device that is `dry_for` so long.
///
/// Not when either came, which a busy machine makes later, but when they were to.
fn apart(
    server: &TestServer,
    launcher: RendererLauncher,
    path: &str,
    dry_for: Option<Duration>,
) -> Vec<Duration> {
    let beeps = Beeps::default();
    let nobody: fn(&[StereoFrame]) = |_| {};
    let manager = Listening {
        manager: audio::FakeAudioManager::new(RATE, nobody),
        beeps: beeps.clone(),
        dry_for,
    };
    let partition = in_memory().with_audio(AudioService::new(Box::new(manager)));
    let flags = browser::RendererFlags {
        autoplay_without_gesture: true,
        ..crate::window_open::flags(false)
    };
    let flashes = Arc::new(Mutex::new(Flashes::default()));
    let sees = flashes.clone();
    let (mut web_contents, host_rx) = tab_shown_to(
        tab_with_renderer_flags(launcher, flags, partition),
        move |msg| sees.lock().unwrap().see(msg),
    );
    web_contents.navigate(server.url(&format!("/?{path}")));
    titles_until(&mut web_contents, &host_rx, |title| title == "[]");
    web_contents.shutdown();
    let beeps = std::mem::take(&mut *beeps.lock().unwrap());
    let flashes = std::mem::take(&mut flashes.lock().unwrap().white);
    let flashes: Vec<_> = flashes.into_values().flatten().collect();
    assert_eq!((beeps.len(), flashes.len()), (4, 4), "{path}");
    std::iter::zip(&beeps, &flashes)
        .map(|(beep, flash)| flash.saturating_since(*beep) + beep.saturating_since(*flash))
        .collect()
}

/// Has the files, and a page that plays the one that its URL says.
fn flash_and_beep_server() -> TestServer {
    const PAGE: &str = r"<!DOCTYPE html><video></video><script>
const v = document.querySelector('video');
v.src = location.search.slice(1);
v.onended = () => document.title = '[]';
v.play();
</script>";
    let mut routes = vec![("/", Route::ok("text/html", PAGE))];
    routes.extend(FLASH_AND_BEEP.map(|(path, of_type, file)| (path, Route::ok(of_type, file))));
    server(&routes)
}

/// Whichever process the page is in, and of whichever kind the file is.
#[test]
fn a_flash_is_seen_as_its_beep_is_heard() {
    let server = &flash_and_beep_server();
    std::thread::scope(|scope| {
        for (launcher, (path, ..)) in [
            RendererLauncher::InProcess(SCRIPT_ENGINES),
            launching("a renderer"),
        ]
        .into_iter()
        .flat_map(|launcher| FLASH_AND_BEEP.map(|file| (launcher.clone(), file)))
        {
            scope.spawn(move || {
                let apart = apart(server, launcher, path, None);
                assert!(
                    apart.iter().all(|apart| *apart < TOGETHER),
                    "{path}: {apart:?}"
                );
            });
        }
    });
}

/// The sound after a break comes later by as long as that was, and what is seen with it:
/// by all of it, but for so little that nobody is told.
#[test]
fn a_flash_is_seen_as_its_beep_is_heard_after_a_break() {
    let server = &flash_and_beep_server();
    std::thread::scope(|scope| {
        for dry_for in [3, 20].map(Duration::from_millis) {
            scope.spawn(move || {
                let launcher = RendererLauncher::InProcess(SCRIPT_ENGINES);
                let apart = apart(server, launcher, "/mp4", Some(dry_for));
                assert!(
                    apart.iter().all(|apart| *apart < TOGETHER),
                    "{dry_for:?}: {apart:?}"
                );
            });
        }
    });
}

/// Decoders that see white in whatever they are sent, one picture for each packet:
/// what is seen tells whether they decoded it.
pub(crate) struct White;

struct WhiteDecoder {
    pictures: TexturePool,
    size: Size,
    /// The times of those that it was sent and wasn't asked for yet.
    next: VecDeque<Option<Duration>>,
}

impl PictureDecoderFactory for White {
    fn create(
        &self,
        device: DecodingDevice,
        config: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        let textures = PictureTextures::ALL.last().expect("this system's");
        Ok(Box::new(WhiteDecoder {
            pictures: TexturePool::new(device, *textures, config.size),
            size: config.size,
            next: VecDeque::new(),
        }))
    }
}

impl PictureDecoder for WhiteDecoder {
    fn send(&mut self, _: &[u8], time: Option<Duration>) -> Result<(), CantDecode> {
        self.next.push_back(time);
        Ok(())
    }

    fn finish(&mut self) -> Result<(), CantDecode> {
        Ok(())
    }

    fn receive(&mut self) -> Result<Option<Box<dyn UnfinishedPicture>>, CantDecode> {
        let Some(time) = self.next.pop_front() else {
            return Ok(None);
        };
        Ok(Some(Box::new(Decoded {
            picture: self.pictures.gray(235)?,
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

/// What ends its process in the place of making a decoder.
#[cfg(target_os = "macos")]
pub(crate) struct EndsIt;

#[cfg(target_os = "macos")]
impl PictureDecoderFactory for EndsIt {
    fn create(
        &self,
        _: DecodingDevice,
        _: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        std::process::exit(1);
    }
}

/// What decodes videos of H.264, and turns down the others.
pub(crate) struct H264Alone;

impl PictureDecoderFactory for H264Alone {
    fn create(
        &self,
        device: DecodingDevice,
        config: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        if config.codec != VideoCodec::H264 {
            return Err("not of this codec".into());
        }
        let textures = PictureTextures::ALL.last().expect("this system's");
        SoftwareDecoders::new(*textures).create(device, config)
    }
}

/// How large the tab is, which its video fills.
const TAB: Size = Size::new(200, 100);

/// Plays a second of 24 pictures, each of another gray ([`nth_gray`]), none of them
/// white. It waits at some time, which its title says, until the tab goes back.
const GRAYS: &str = r"<!DOCTYPE html>
<style>body { margin: 0; background: blue } video { width: 200px }</style>
<video src=/grays></video><script>
const v = document.querySelector('video');
v.onended = () => document.title = 'ended';
v.onerror = () => document.title = `error ${v.error.code}`;
onpopstate = () => v.play();
function look() {
  if (v.currentTime < 0.25) return requestAnimationFrame(look);
  v.pause();
  history.pushState(null, '');
  document.title = v.currentTime;
}
v.play();
look();
</script>";

/// One that is on no page: nothing but its player hears of the GPU process.
#[cfg(target_os = "macos")]
const UNSEEN: &str = r"<!DOCTYPE html><script>
const v = document.createElement('video');
v.onloadeddata = () => document.title = 'loaded';
v.onerror = () => document.title = `error ${v.error.code}`;
v.preload = 'auto';
v.src = '/grays';
</script>";

/// What the `n`th of them is on the screen, or the last.
fn is_gray(n: usize, pixel: [u8; 3]) -> bool {
    let gray = (f32::from(nth_gray(n.min(23))) - 16.0) * 255.0 / 219.0;
    pixel.iter().all(|one| (f32::from(*one) - gray).abs() < 2.5)
}

/// A tab with a renderer process, drawn in a GPU process, and what the test's browser
/// has of both.
struct Drawn {
    gpu: GpuHost,
    from_viz: Receiver<VizHostMsg>,
    tab: TestTab,
    from_tab: Receiver<ContentsEvent>,
    /// The tab's surface that the browser's frame shows.
    shows: Option<SurfaceRange>,
    title: String,
    /// Whether the GPU process said that it decodes something, and then that it
    /// doesn't, and so on.
    decodes: Vec<bool>,
}

impl Drawn {
    /// The GPU process is what `role` says.
    fn new(role: &'static str) -> Self {
        Self::by(launched(role, TAB))
    }

    /// The GPU process is that of `gpu`, whose Viz says things there.
    fn by((gpu, from_viz): (GpuHost, Receiver<VizHostMsg>)) -> Self {
        let (tell, from_tab) = unbounded();
        let tell = Arc::new(tell);
        let viz_host = Arc::downgrade(&tell);
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            next_tab_id(),
            &mut hosts,
            browser::RendererFlags {
                autoplay_without_gesture: true,
                ..crate::window_open::flags(false)
            },
            launching("a renderer"),
            gpu.viz().clone(),
            in_memory(),
            Box::new(move |_, event| drop(tell.send(event))),
        )
        .expect("the renderer starts");
        contents.resize(TAB, 1.0);
        let tab = TestTab {
            contents,
            hosts,
            viz_host,
        };
        let drawn = Self {
            gpu,
            from_viz,
            tab,
            from_tab,
            shows: None,
            title: String::new(),
            decodes: Vec::new(),
        };
        drawn.register();
        drawn
    }

    /// Tells the GPU process of the browser's own frames, which show the tab's.
    fn register(&self) {
        let client = FrameSinkClient::new(|_| ());
        for msg in [
            VizMsg::RegisterFrameSinkId(ROOT, ChildProcessId::BROWSER, client),
            VizMsg::RegisterFrameSinkHierarchy {
                parent: ROOT,
                child: self.tab.contents.frame_sink_id(),
            },
        ] {
            self.gpu.viz().send(msg).unwrap();
        }
    }

    fn hears(&mut self, event: ContentsEvent) {
        if let ContentsEvent::Gpu(event) = event {
            if let GpuHostEvent::DecodesVideos(on) = event {
                self.decodes.push(on);
            }
            assert_eq!(self.gpu.on_event(event), GpuHostOutcome::Nothing);
            return;
        }
        if let Some(msg) = renderer_message(&mut self.tab, event) {
            self.tab.on_renderer_message(&msg);
            if let RendererHostMsg::UpdateTitle(title) = msg {
                self.title = title.into_inner();
            }
        }
    }

    /// Goes on until `is_it` says so of the title and of what is in the middle of the
    /// tab.
    fn until(&mut self, what: &str, is_it: impl Fn(&str, [u8; 3]) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            while let Ok(event) = self.from_tab.try_recv() {
                self.hears(event);
            }
            let surface_range = self.tab.contents.surface_range();
            if self.shows.replace(surface_range) != Some(surface_range) {
                let tab = Material::Surface {
                    surface_range,
                    default_background_color: Color::BLACK,
                };
                let sink = CompositorFrameSinkSender::new(ROOT, self.gpu.viz().clone());
                sink.send(CompositorFrameSinkMsg::SubmitCompositorFrame {
                    local_surface_id: LocalSurfaceId::default(),
                    frame: frame(1, TAB, tab, Vec::new()),
                })
                .unwrap();
            }
            let mut told = Vec::new();
            let copy = copy_hearing(&mut self.gpu, &self.from_viz, |msg| told.push(msg));
            for msg in told {
                if let Some((_, event)) = browser::viz_host_event(msg) {
                    self.hears(event);
                }
            }
            let pixels = copy.expect("a copy").pixels;
            let middle = (TAB.width * (TAB.height / 2) + TAB.width / 2) as usize * 4;
            let pixel = [0, 1, 2].map(|channel| pixels[middle + channel]);
            if is_it(&self.title, pixel) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{what}: {pixel:?}, {:?}",
                self.title
            );
        }
    }

    fn gpu_process_crashes(&mut self) {
        self.gpu.viz().debug_gpu_process(GpuDebug::Crash).unwrap();
        assert_eq!(self.gpu_process_goes(), GpuHostOutcome::StartedAgain);
    }

    /// Waits until the GPU process has gone, and has another take its place, or whatever
    /// the browser has in the place of that.
    fn gpu_process_goes(&mut self) -> GpuHostOutcome {
        let deadline = Instant::now() + TIMEOUT;
        let (from_tab, from_viz) = (self.from_tab.clone(), self.from_viz.clone());
        // It may only come to that once the tab has got further.
        let failed = loop {
            crossbeam_channel::select! {
                recv(from_tab) -> event => self.hears(event.expect("the tab's")),
                recv(from_viz) -> msg => match msg.expect("the GPU process's") {
                    VizHostMsg::GpuFailed(error) => break error.into_inner(),
                    msg => if let Some((_, event)) = browser::viz_host_event(msg) {
                        self.hears(event);
                    }
                },
                recv(crossbeam_channel::at(deadline)) -> _ => panic!("the GPU process stays"),
            }
        };
        let outcome = self.gpu.on_event(GpuHostEvent::GpuFailed(failed));
        if let GpuHostOutcome::StartedAgain | GpuHostOutcome::FellBack = outcome {
            self.register();
            self.tab.contents.gpu_process_started_again();
            self.tab.hosts.gpu_process_started_again();
            self.shows = None;
        }
        outcome
    }

    /// Goes on until its title is `title`, whatever is on the screen.
    #[cfg(target_os = "macos")]
    fn until_title(&mut self, title: &str) {
        let deadline = Instant::now() + TIMEOUT;
        while self.title != title {
            let event = self.from_tab.recv_deadline(deadline);
            self.hears(event.unwrap_or_else(|_| panic!("{:?}, not {title}", self.title)));
        }
    }
}

/// Goes from each of the first 20 pictures to the next, and keeps something made of
/// each, more than a decoder has pictures: a canvas that isn't on the page, or a pattern.
/// Its title says in the end what colors those are, and an image made of the last.
const KEPT: &str = r"<!DOCTYPE html>
<style>body { margin: 0 } video { width: 200px }</style>
<video src=/grays></video><script>
const v = document.querySelector('video');
const context = settings => document.createElement('canvas').getContext('2d', settings);
v.onloadeddata = async () => {
  const kept = [];
  for (let at = 0; at < 20; at++) {
    v.currentTime = (at + 0.5) / 24;
    await new Promise(done => v.onseeked = done);
    const canvas = context({ willReadFrequently: at % 4 == 3 });
    if (at % 2) canvas.fillStyle = canvas.createPattern(v, 'repeat');
    else canvas.drawImage(v, 0, 0);
    kept.push(canvas);
  }
  const image = context();
  image.drawImage(await createImageBitmap(v), 0, 0);
  const colors = kept.map((canvas, at) => {
    if (at % 2) canvas.fillRect(0, 0, 100, 100);
    return canvas;
  }).concat(image).map(canvas => canvas.getImageData(50, 50, 1, 1).data.join());
  document.title = `${colors.length} of ${[...new Set(colors)].join(' ')}`;
};
</script>";

fn grays() -> net::test_server::TestServer {
    grays_on(GRAYS)
}

/// The video, and a page that has it.
fn grays_on(page: &'static str) -> net::test_server::TestServer {
    // A renderer decodes it by itself on every system.
    let file = include_bytes!("../../../media/tests/data/grays.webm");
    server(&[
        ("/", Route::ok("text/html", page)),
        ("/grays", Route::ok("video/webm", file)),
    ])
}

/// The same as H.264, which only the GPU process decodes here.
#[cfg(target_os = "macos")]
fn grays_of_h264() -> net::test_server::TestServer {
    let file = include_bytes!("../../../media/tests/data/grays.mp4");
    server(&[
        ("/", Route::ok("text/html", GRAYS)),
        ("/unseen", Route::ok("text/html", UNSEEN)),
        ("/grays", Route::ok("video/mp4", file)),
    ])
}

/// A video that is for the GPU is decoded in the GPU process. Once that is gone, the
/// renderer does it by itself: the picture that is seen comes again, though the video is
/// paused, and it goes on from there to its end.
#[test]
fn a_video_outlives_the_gpu_process_that_decodes_it() {
    const WHITE: [u8; 3] = [255; 3];
    let server = grays();
    let mut drawn = Drawn::new("viz that sees white");
    drawn.tab.navigate(server.url("/"));
    drawn.until("the GPU process decodes it", |_, pixel| pixel == WHITE);
    assert_eq!(drawn.decodes.first(), Some(&true));
    drawn.until("it waits", |title, pixel| {
        assert_eq!(pixel, WHITE);
        title.parse::<f64>().is_ok()
    });
    let is_at = drawn.title.parse::<f64>().unwrap();

    drawn.gpu_process_crashes();
    let nth = (is_at * 24.0) as usize;
    drawn.until("the renderer decodes it", |_, pixel| {
        // Which it is when one follows the other isn't what this is about.
        (nth - 1..=nth + 1).any(|n| is_gray(n, pixel))
    });
    assert!(drawn.tab.go_back());
    drawn.until("its end", |title, pixel| {
        title == "ended" && is_gray(23, pixel)
    });
    assert!(!drawn.tab.is_crashed());
    drawn.tab.shutdown();
}

/// What the renderer can't decode by itself waits for the next GPU process, and goes on
/// there. Where the hardware doesn't decode it, the system's software does, of which the
/// browser hears nothing: no driver has a part in it.
#[cfg(target_os = "macos")]
#[test]
fn a_video_goes_on_in_the_next_gpu_process() {
    let server = grays_of_h264();
    for (role, said) in [
        ("viz that sees white", Some(true)),
        ("viz with the system's software", None),
    ] {
        let mut drawn = Drawn::new(role);
        drawn.tab.navigate(server.url("/"));
        drawn.until("it waits", |title, _| title.parse::<f64>().is_ok());
        assert_eq!(drawn.decodes.first().copied(), said, "{role}");
        let nth = (drawn.title.parse::<f64>().unwrap() * 24.0) as usize;
        // The first time by the software after the hardware, and then by the same again.
        for _ in 0..2 {
            drawn.decodes.clear();
            drawn.gpu_process_crashes();
            drawn.until("another decodes it", |_, pixel| {
                (nth - 1..=nth + 1).any(|n| is_gray(n, pixel))
            });
            assert!(drawn.decodes.is_empty(), "{role}: {:?}", drawn.decodes);
        }
        assert!(drawn.tab.go_back());
        drawn.until("its end", |title, pixel| {
            title == "ended" && is_gray(23, pixel)
        });
        drawn.tab.shutdown();
    }
}

/// One that the GPU process goes for each time isn't played, and that is all: its page
/// goes on.
#[cfg(target_os = "macos")]
#[test]
fn a_video_that_ends_each_gpu_process_is_an_error() {
    let server = grays_of_h264();
    for page in ["/", "/unseen"] {
        let mut drawn = Drawn::new("viz that a video ends");
        drawn.tab.navigate(server.url(page));
        for _ in 0..2 {
            assert_eq!(drawn.gpu_process_goes(), GpuHostOutcome::StartedAgain);
        }
        // The browser would do without any by then.
        let outcome = drawn.gpu_process_goes();
        assert!(matches!(outcome, GpuHostOutcome::Failed(_)), "{outcome:?}");
        drawn.until_title("error 3");
        assert!(!drawn.tab.is_crashed());
        drawn.tab.shutdown();
    }
}

/// Nor is one that waits for a GPU process when it turns out that there is no other.
#[cfg(target_os = "macos")]
#[test]
fn a_video_that_no_gpu_process_comes_for_is_an_error() {
    let server = grays_of_h264();
    let (fallen_back_to, _viz) = unbounded();
    let role = "viz with the system's software";
    let mut drawn = Drawn::by(launched_falling_back_to(role, TAB, fallen_back_to, None));
    drawn.tab.navigate(server.url("/"));
    drawn.until("it waits", |title, _| title.parse::<f64>().is_ok());
    drawn.gpu.viz().debug_gpu_process(GpuDebug::Crash).unwrap();
    assert_eq!(drawn.gpu_process_goes(), GpuHostOutcome::FellBack);
    drawn.until_title("error 3");
    assert!(!drawn.tab.is_crashed());
    drawn.tab.shutdown();

    // It has nothing yet, and is on no page.
    let (fallen_back_to, _viz) = unbounded();
    let role = "viz that a video ends";
    let mut drawn = Drawn::by(launched_falling_back_to(role, TAB, fallen_back_to, None));
    drawn.tab.navigate(server.url("/unseen"));
    assert_eq!(drawn.gpu_process_goes(), GpuHostOutcome::FellBack);
    drawn.until_title("error 3");
    drawn.tab.shutdown();
}

/// Script has the pictures that only the GPU process has, and may keep as many as it
/// likes: the video goes on, and all of them are there when they are drawn.
#[test]
fn script_keeps_the_pictures_that_the_gpu_process_decodes() {
    let server = grays_on(KEPT);
    let mut drawn = Drawn::new("viz that sees white");
    drawn.tab.navigate(server.url("/"));
    drawn.until("all are drawn", |title, _| title.contains(" of "));
    assert_eq!(drawn.title, "21 of 255,255,255,255");
    assert_eq!(drawn.decodes.first(), Some(&true));
    drawn.tab.shutdown();
}

/// Goes to half of the places in the video that its address names, and to the others
/// once the tab goes back, on either side of a key midway. Its title says what a canvas
/// has at each.
const PLACES: &str = r"<!DOCTYPE html>
<video preload=auto></video><script>
const v = document.querySelector('video');
const canvas = document.createElement('canvas');
const context = canvas.getContext('2d', { willReadFrequently: true });
const seen = [];
async function visit(pictures) {
  for (const n of pictures) {
    v.currentTime = (n + 0.5) / 24;
    await new Promise(done => v.onseeked = done);
    context.drawImage(v, 0, 0);
    const { data } = context.getImageData(0, 0, canvas.width, canvas.height);
    const digest = await crypto.subtle.digest('SHA-256', data);
    seen.push(new Uint32Array(digest)[0]);
  }
  document.title = seen.join();
}
v.onloadedmetadata = async () => {
  [canvas.width, canvas.height] = [v.videoWidth, v.videoHeight];
  history.pushState(null, '');
  await visit([0, 12, 3, 13]);
};
onpopstate = () => visit([9, 23, 1, 17]);
v.src = location.search.slice(1);
</script>";

/// Whether the renderer goes on from every key of `moving.mp4`, as OpenH264 doesn't, which
/// is all that some Linuxes have.
fn starts_at_every_key() -> bool {
    #[cfg(target_os = "linux")]
    return media_ffmpeg::SystemH264Decoder::takes_fields();
    #[cfg(not(target_os = "linux"))]
    true
}

/// Of either codec, the GPU process is sent the video, and what comes back is what the
/// renderer makes of it by itself: as it does once the GPU process is gone, and from the
/// start if that has no decoder of the codec. What the renderer doesn't decode, as macOS
/// does that, is the same by all that the system has, and before and after.
#[test]
fn a_video_looks_the_same_whichever_process_decodes_it() {
    let mp4 = include_bytes!("../../../media/tests/data/moving.mp4");
    let webm = include_bytes!("../../../media/tests/data/moving.webm");
    let server = server(&[
        ("/", Route::ok("text/html", PLACES)),
        ("/h264", Route::ok("video/mp4", mp4)),
        ("/vp9", Route::ok("video/webm", webm)),
    ]);
    let mut paths = vec!["/h264", "/vp9"];
    if !starts_at_every_key() {
        println!("skipped: this system's decoder of H.264 starts at an IDR alone");
        paths.remove(0);
    }
    for path in paths {
        let seen = |role: &'static str| {
            let mut drawn = Drawn::new(role);
            drawn.tab.navigate(server.url(&format!("/?{path}")));
            let count = |title: &str| title.split(',').count();
            drawn.until("half of them", |title, _| count(title) == 4);
            match (role, path) {
                ("viz", _) => assert!(drawn.decodes.is_empty(), "{path}"),
                ("viz with the system's software", _) => {
                    assert!(drawn.decodes.is_empty(), "{path}");
                    drawn.gpu_process_crashes();
                }
                // Asked once, and not again for the other places.
                ("viz that decodes H.264", "/vp9") => {
                    assert_eq!(drawn.decodes, [true, false]);
                }
                _ => {
                    assert_eq!(drawn.decodes.last(), Some(&true), "{path}");
                    drawn.gpu_process_crashes();
                }
            }
            assert!(drawn.tab.go_back());
            drawn.until("all of them", |title, _| count(title) == 8);
            drawn.tab.shutdown();
            drawn.title
        };
        let the_systems = "viz with the system's software";
        let is_macos = cfg!(target_os = "macos");
        let expected = seen(match path {
            "/h264" if is_macos => the_systems,
            _ => "viz",
        });
        let different: BTreeSet<_> = expected.split(',').collect();
        assert_eq!(different.len(), 8, "{path}: {expected}");
        let mut roles = vec!["viz that decodes", "viz that decodes H.264"];
        if is_macos {
            roles.push(the_systems);
        }
        for role in roles {
            assert_eq!(seen(role), expected, "{path}, {role}");
        }
    }
}

/// Where no GPU decodes videos, or not this one, the renderer does.
#[test]
fn a_video_is_seen_without_a_gpu_that_decodes_it() {
    let server = grays();
    let mut drawn = Drawn::new("viz");
    drawn.tab.navigate(server.url("/"));
    drawn.until("it waits", |title, _| title.parse::<f64>().is_ok());
    assert!(drawn.tab.go_back());
    drawn.until("its end", |title, pixel| {
        title == "ended" && is_gray(23, pixel)
    });
    assert!(drawn.decodes.is_empty(), "{:?}", drawn.decodes);
    drawn.tab.shutdown();
}
