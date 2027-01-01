//! The browser's side of Viz on the UI thread, for what isn't a tab's:
//! starting and ending Viz, starting a GPU process again in place of one
//! gone, or Viz threads of the browser's in place of one that can't run,
//! the copies it asks Viz for, and the GPU Viz draws with.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use base::SequenceNumber;
use gfx::{Color, Size};
use ipc::codec::{self, NoRegions};
use ipc::core::channel::Gone;
use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Handler, Received};
use ipc::platform::Channel;
use protocol::control_channel::{ChannelLink, SendError, send_over};
use protocol::gpu_channel::{
    self, BufferId, BufferReleased, CompositionSurfaces, GpuInit, GpuOutput, GpuPreferences,
    PresentationMsg, ToClient, WebGlDrivers, to_browser, to_gpu,
};
use protocol::memory_instrumentation::MemoryDumpAnswer;
use protocol::viz::{
    CaContextId, CopyOutputRequestId, CopyOutputResult, DisplayMsg, FrameSinkClients, GpuInfo,
    VizHostMsg, VizInit, VizMsg, VizSender, gpu_text,
};
use protocol::webgl::{MAX_CONTEXTS_IN_ALL, WebGlAsk};

use serde::de::DeserializeOwned;

use crate::child_process_launcher::{self, ChildProcess};
use crate::memory_instrumentation::{ClientProcess, ProcessType};

/// How Viz is run (Chromium's `GpuProcessHost`, whose GPU side is a thread
/// of the browser's with `--in-process-gpu`, or a process of its own).
pub enum GpuLauncher {
    /// As threads of this process (`VizCompositorThread` and `CrGpuMain`):
    /// its messages are moved, not serialized. `make_renderer` runs on
    /// `CrGpuMain` and makes what Viz draws with, into the window it has
    /// taken (Chromium's Viz makes its own from the window's handle);
    /// `vsync` drives its `BeginFrame`s.
    InProcess {
        make_renderer: Box<dyn FnOnce() -> Result<viz::WgpuRenderer, String> + Send>,
        vsync: Box<dyn viz::VSyncSource>,
    },
    /// As a process of its own, which `start` gives the embedder's way to
    /// start (this executable again, as the GPU process), as often as one
    /// is started in place of one gone, drawing into `output`: its
    /// messages are serialized, and what it sends is read on the browser's
    /// IO thread, as a renderer's is. `vsync`, if there is one, is the
    /// display's, which stays here with the window: its ticks go to the
    /// GPU process from the thread they tick on, as Viz there starts and
    /// stops them ([`GpuHostEvent::NeedsVSync`]). A source that can't
    /// forward them (a timer), or none, and Viz ticks itself. With
    /// `fall_back`, GPU processes that can't run (one has gone too often
    /// lately, or none starts) are followed by Viz as it makes, for good;
    /// without, by Viz failing. `presentation` shows the buffers the GPU
    /// process draws the window into, where the window's compositor is
    /// told of them by the browser (Wayland's). What drivers do besides is by
    /// `preferences`, till a GPU process has gone as they did it.
    Process {
        start: Box<dyn Fn() -> ChildProcess + Send>,
        output: GpuOutput,
        vsync: Option<Box<dyn viz::VSyncSource>>,
        fall_back: Option<GpuFallBack>,
        presentation: Option<Arc<dyn GpuPresentation>>,
        preferences: GpuPreferences,
    },
    /// A GPU process with nothing at the other end, for tests and fuzzing:
    /// what the browser sends Viz goes to `sent`, for the caller to read
    /// (or nobody), and the GPU process's messages are whatever the caller
    /// hands in ([`GpuHost::deliver_from_gpu_process`]), each taken before
    /// the call returns by the same object that reads a GPU process's
    /// channel on the browser's IO thread. `fall_back` and `presentation`
    /// as a process's (what the compositor gives back goes nowhere). As
    /// what a GPU process falls back to, a queue the caller reads stands in
    /// for Viz's threads.
    Detached {
        sent: crossbeam_channel::Sender<VizMsg>,
        fall_back: Option<GpuFallBack>,
        presentation: Option<Arc<dyn GpuPresentation>>,
    },
}

/// What shows what a GPU process draws the window into, where the browser
/// tells the window's compositor of it (Chromium's
/// `WaylandBufferManagerHost`): the embedder's, which has the window.
/// Shared (`Arc`, and `Sync`): the UI thread connects each GPU process as
/// it starts and closes it as Viz ends, and the browser's IO thread hands
/// it what each says as it comes.
pub trait GpuPresentation: Send + Sync {
    /// A GPU process starts: what the window's compositor gives back of
    /// its buffers from now on goes to `released`, on whichever thread
    /// hears it. What the one before says is nothing from now on. An
    /// error, why there is nothing for it to draw into: it doesn't start.
    fn connect(
        &self,
        released: Box<dyn Fn(BufferId) + Send + Sync>,
    ) -> Result<GpuConnected, String>;

    /// What GPU process `generation` said of what it draws the window
    /// into. An error, why it can't be shown (a buffer the compositor
    /// wouldn't take, one it never made): its bad message. Nothing from a
    /// GPU process gone, or after [`Self::close`].
    fn take(&self, generation: u64, msg: PresentationMsg) -> Result<(), String>;

    /// No GPU process draws the window any more, and Viz in this process
    /// is about to in its place ([`GpuFallBack`]): what the last one drew
    /// goes, now or, where what Viz here draws is shown the same way, once
    /// it has drawn a frame. On the UI thread.
    fn hand_over(&self);

    /// Viz has ended: nothing of the window is shown from now on. On the
    /// UI thread, before the window goes.
    fn close(&self);
}

/// A GPU process as what shows its drawing knows it
/// ([`GpuPresentation::connect`]).
#[derive(Debug)]
pub struct GpuConnected {
    /// Its number, which what it says comes with.
    pub generation: u64,
    /// What it draws into, where the browser gives it that: its own, no
    /// other GPU process's.
    pub surfaces: Option<CompositionSurfaces>,
}

/// What Viz is in place of GPU processes that can't run any more (one has
/// gone too often lately, or none starts), for good: threads of this
/// process ([`GpuLauncher::InProcess`]; a [`GpuLauncher::Detached`]'s
/// queue in a test), made on the UI thread for the output as it is then
/// (its size and scale, and the background). The way to Viz goes there,
/// and every renderer's messages by the browser
/// ([`GpuHostOutcome::FellBack`]). Chromium falls back to other modes of
/// the GPU process's (software GL, then compositing only), and ends the
/// browser past the last; machopo has no such mode, and its threads are
/// the GPU process's code run in the browser's process, without the
/// sandbox.
pub type GpuFallBack = Box<dyn FnOnce(&GpuOutput) -> Result<GpuLauncher, String> + Send>;

/// What gets a copy Viz was asked for, on the UI thread: the copy, or
/// `None` if there is none (the output can't be read back, the answer
/// didn't hold together, or Viz went first).
pub type CopyOutputCallback = Box<dyn FnOnce(Option<CopyOutputResult>)>;

/// What Viz tells the browser of no tab ([`viz_host_event`] posts it to
/// the UI thread as `ContentsEvent::Gpu`, for [`GpuHost::on_event`]).
///
/// [`viz_host_event`]: crate::viz_host_event
#[derive(Debug)]
pub enum GpuHostEvent {
    /// The answer to the copy request with that number.
    CopyOutputResult(CopyOutputRequestId, Option<CopyOutputResult>),
    /// Viz has no GPU device that draws, or its process has gone: another
    /// is started in its place, or machopo is to end
    /// ([`GpuHost::on_event`]).
    GpuFailed(String),
    /// The GPU Viz draws with now: a GPU process that says so runs.
    GpuInfo(GpuInfo),
    /// Where a GPU process draws the window's output, for the embedder to
    /// show in the window ([`GpuHost::ca_layer_params`]).
    CaLayerParams(CaContextId),
    /// Whether Viz in a GPU process wants the display's ticks the host
    /// forwards it: the display's VSync is started or stopped so.
    NeedsVSync(bool),
    /// Whether a GPU process has its GPU decode videos: if it goes as it does,
    /// none after it has.
    DecodesVideos(bool),
    /// Whether a GPU process is opening the driver that WebGL is drawn by: if it goes
    /// as it does, none after it opens one.
    OpensWebGl(bool),
    /// The driver gave up the WebGL context that there might be ([`GpuHost::answer_webgl`]).
    WebGlBroke(WebGlAsk),
    /// That one is gone.
    WebGlGone(WebGlAsk),
}

/// What the embedder is to do after Viz told the browser something of no
/// tab's ([`GpuHost::on_event`]).
#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub enum GpuHostOutcome {
    /// Nothing.
    Nothing,
    /// A GPU process that ran has gone, and another is started in its
    /// place, which has none of what Viz kept: whoever told Viz what it
    /// keeps tells it again, on the UI thread before anything else is
    /// sent, and whoever drew with it draws all again (Chromium's
    /// `HostFrameSinkManager::OnConnectionLost`, and the lost context of
    /// every `LayerTreeFrameSink`).
    StartedAgain,
    /// No GPU process runs from now on, as none can (the reason is
    /// logged, once): Viz threads of this process are started in its place
    /// ([`GpuFallBack`]), which are told again as for [`Self::StartedAgain`],
    /// and the embedder shows what they draw itself.
    FellBack,
    /// Viz has failed, and nothing is started in its place: machopo is to
    /// end, as closing it does.
    Failed(String),
}

/// The most crashes of late a GPU process that ran is started again after
/// (Chromium's `GetFallbackCrashLimit` on the desktop): the third isn't.
const CRASH_LIMIT: u32 = 3;

/// One crash of late is forgiven for each of these since the last
/// (Chromium's `kForgiveGpuCrashMinutes`): an occasional one never adds up
/// to the limit.
const FORGIVE_CRASH_AFTER_SECS: u64 = 5 * 60;

/// How often a GPU process that ran has gone lately (Chromium's
/// `GpuProcessHost`'s `recent_crash_count_`, counted by
/// `IncrementCrashCount`).
#[derive(Debug, Default)]
struct RecentCrashes {
    count: u32,
    last: Option<Instant>,
}

impl RecentCrashes {
    /// One has gone `now`: whether another may be started in its place.
    /// The time is the monotonic clock's, which stands still while the
    /// machine sleeps, as Chromium's `TimeTicks` does on macOS.
    fn crashed(&mut self, now: Instant) -> bool {
        if let Some(last) = self.last {
            let forgiven = now.saturating_duration_since(last).as_secs() / FORGIVE_CRASH_AFTER_SECS;
            // Past `u32::MAX` forgiven, every crash is.
            self.count = self
                .count
                .saturating_sub(u32::try_from(forgiven).unwrap_or(u32::MAX));
        }
        self.count = self.count.saturating_add(1);
        self.last = Some(now);
        self.count < CRASH_LIMIT
    }
}

/// What a GPU process is started again from, in place of one gone.
struct StartAgain {
    /// The embedder's way to start one; none for one with nothing at the
    /// other end ([`GpuLauncher::Detached`]), which is only its channel's
    /// side again.
    start: Option<Box<dyn Fn() -> ChildProcess + Send>>,
    /// What Viz starts with.
    init: VizInit,
    /// What it draws into, as the embedder last said
    /// ([`GpuHost::resize_output`], [`GpuHost::set_background_color`]).
    output: GpuOutput,
    /// Where what Viz tells the browser goes.
    client: viz::FrameSinkManagerClient,
    crashes: RecentCrashes,
    /// What Viz is once no GPU process can run.
    fall_back: Option<GpuFallBack>,
    /// What shows the window's buffers.
    presentation: Option<Arc<dyn GpuPresentation>>,
    /// What drivers may do in it: not what one has gone as they did.
    preferences: GpuPreferences,
}

/// The Viz a host started.
enum Running {
    /// Viz's thread, in this process.
    Thread(JoinHandle<()>),
    /// The GPU process, and this end of its channel.
    Process {
        child: ipc::platform::Child,
        link: ChannelLink,
    },
    /// A GPU process with nothing at the other end: its channel's side,
    /// `None` once it has gone.
    Detached(Option<GpuChannelHost>),
}

/// The browser's side of Viz on the UI thread (Chromium's
/// `GpuProcessHost`, which starts Viz and ends it, and `viz::GpuHostImpl`,
/// which hears the GPU process's `DidInitialize` and `DidFailInitialize`,
/// with the copy requests that Chromium sends with a pipe for each
/// result): it numbers the copies it asks Viz for and gives each answer to
/// its callback, once; and keeps what Viz last said of its GPU. The UI
/// thread's alone, so no lock.
pub struct GpuHost {
    viz: VizSender,
    /// The Viz it started, till it is shut down.
    running: Option<Running>,
    /// Whether the GPU process running has said what it draws with
    /// ([`GpuHostEvent::GpuInfo`]): one that goes after is started again,
    /// one that fails before isn't (what failed would fail again).
    ran: bool,
    /// What a GPU process is started again from; none with Viz as threads
    /// of this process, or one it didn't start.
    again: Option<StartAgain>,
    copy_requests: HashMap<CopyOutputRequestId, CopyOutputCallback>,
    next_copy_request: SequenceNumber<u64>,
    gpu_info: Option<GpuInfo>,
    ca_layer_params: Option<CaContextId>,
    /// Whether the GPU process running last said that its GPU decodes videos.
    decodes_videos: bool,
    /// Whether it last said that it is opening the driver that WebGL is drawn by.
    opens_webgl: bool,
    /// The WebGL contexts that there may be in it, each with its page's site.
    webgl: HashMap<WebGlAsk, String>,
    /// The sites of those that there were in one that has gone, and of those that the driver
    /// gave up.
    broken_with_webgl: BTreeSet<String>,
    /// The display whose ticks go to the GPU process, till Viz is shut
    /// down.
    vsync: Option<Box<dyn viz::VSyncSource>>,
    /// What shows what GPU processes draw the window into, till Viz is
    /// shut down (once none does, what Viz in this process draws may be
    /// shown by it).
    presentation: Option<Arc<dyn GpuPresentation>>,
}

impl GpuHost {
    /// Asks Viz by `viz`, a Viz it didn't start.
    pub fn new(viz: impl Into<VizSender>) -> Self {
        Self {
            viz: viz.into(),
            running: None,
            ran: false,
            again: None,
            copy_requests: HashMap::new(),
            next_copy_request: SequenceNumber::starting_at(1),
            gpu_info: None,
            ca_layer_params: None,
            decodes_videos: false,
            opens_webgl: false,
            webgl: HashMap::new(),
            broken_with_webgl: BTreeSet::new(),
            vsync: None,
            presentation: None,
        }
    }

    /// Starts Viz as `launcher` says, with `init` (Chromium's
    /// `GpuProcessHost::Init`), and the way to it ([`Self::viz`]), which
    /// what is sent before Viz reads waits in. What Viz tells the browser
    /// goes to `client`: on Viz's thread, or the browser's IO thread from a
    /// GPU process.
    pub fn launch(
        launcher: GpuLauncher,
        init: VizInit,
        client: viz::FrameSinkManagerClient,
    ) -> std::io::Result<Self> {
        let mut fell_back = None;
        let (viz, running, vsync, again) = match launcher {
            launcher @ GpuLauncher::InProcess { .. } => {
                let (viz, running) = in_this_process(launcher, init, client)?;
                (VizSender::from(viz), running, None, None)
            }
            GpuLauncher::Process {
                start,
                output,
                vsync,
                fall_back,
                presentation,
                preferences,
            } => match start_gpu_process(
                &*start,
                init,
                output.clone(),
                client.clone(),
                vsync,
                presentation.as_ref(),
                preferences,
            ) {
                Ok(GpuProcessStarted {
                    viz,
                    running,
                    vsync,
                }) => {
                    let again = StartAgain {
                        start: Some(start),
                        init,
                        output,
                        client,
                        crashes: RecentCrashes::default(),
                        fall_back,
                        presentation,
                        preferences,
                    };
                    (viz, running, vsync, Some(again))
                }
                // None starts, and none would again: Viz falls back, if
                // it may, before anything is sent it.
                Err(error) => {
                    let started = match fall_back {
                        Some(fall_back) => fall_back_to_this_process(
                            &format!("no GPU process starts: {error}"),
                            fall_back,
                            presentation.as_ref(),
                            &output,
                            init,
                            client,
                        ),
                        None => Err(error),
                    };
                    if started.is_err()
                        && let Some(presentation) = &presentation
                    {
                        presentation.close();
                    }
                    let (viz, running) = started?;
                    fell_back = presentation;
                    (VizSender::from(viz), running, None, None)
                }
            },
            GpuLauncher::Detached {
                sent,
                fall_back,
                presentation,
            } => {
                let channel = GpuChannelHost::new(
                    client.clone(),
                    FrameSinkClients::default(),
                    detached_presentation(presentation.as_ref()),
                );
                let again = StartAgain {
                    start: None,
                    init,
                    output: GpuOutput::Offscreen(Size::default()),
                    client,
                    crashes: RecentCrashes::default(),
                    fall_back,
                    presentation,
                    preferences: GpuPreferences::default(),
                };
                (
                    VizSender::from(sent),
                    Running::Detached(Some(channel)),
                    None,
                    Some(again),
                )
            }
        };
        let mut host = Self::new(viz);
        host.presentation = match &again {
            Some(again) => again.presentation.clone(),
            None => fell_back,
        };
        host.running = Some(running);
        host.vsync = vsync;
        host.again = again;
        Ok(host)
    }

    /// The way to Viz.
    pub fn viz(&self) -> &VizSender {
        &self.viz
    }

    /// Whether the Viz it started still runs: it hasn't shut it down.
    pub fn runs_viz(&self) -> bool {
        self.running.is_some()
    }

    /// The GPU process's id while Viz runs in one (Chromium's
    /// `GpuProcessHost::process_id`); `None` for Viz as threads of this
    /// process.
    pub fn gpu_process_id(&self) -> Option<u32> {
        match &self.running {
            Some(Running::Process { child, .. }) => Some(child.id()),
            Some(Running::Thread(_) | Running::Detached(_)) | None => None,
        }
    }

    /// The output is `size` physical px now, at `scale` of them a point of
    /// the platform's window: Viz is told, and a GPU process started again
    /// draws into one as large.
    pub fn resize_output(&mut self, size: Size, scale: f32) -> Result<(), SendError> {
        if let Some(again) = &mut self.again {
            match &mut again.output {
                GpuOutput::Offscreen(offscreen) => *offscreen = size,
                GpuOutput::Window {
                    size: window,
                    scale: window_scale,
                    ..
                } => {
                    *window = size;
                    *window_scale = scale;
                }
            }
        }
        self.viz
            .send(VizMsg::Display(DisplayMsg::Resize(size, scale)))
    }

    /// Where nothing is drawn yet is `color` now: Viz is told, and a GPU
    /// process started again starts with it.
    pub fn set_background_color(&mut self, color: Color) -> Result<(), SendError> {
        if let Some(StartAgain {
            output: GpuOutput::Window { background, .. },
            ..
        }) = &mut self.again
        {
            *background = color;
        }
        self.viz
            .send(VizMsg::Display(DisplayMsg::SetBackgroundColor(color)))
    }

    /// Ends the Viz it started, if it still runs, and is back once Viz has
    /// ended (what it drew is finished, its GPU device let go), or, in a
    /// process that doesn't end in time, is killed; the copies still
    /// waiting get none.
    pub fn shutdown(&mut self) {
        let Some(running) = self.running.take() else {
            // One it didn't start is another's to end; one that failed for
            // good has ended, and what showed its drawing goes now, before
            // the window.
            self.viz_gone();
            self.close_presentation();
            return;
        };
        match running {
            Running::Thread(viz_thread) => {
                // Viz that has gone already has nothing to be told, and one
                // that panicked has ended all the same.
                if self
                    .viz
                    .send(VizMsg::Display(DisplayMsg::Shutdown))
                    .is_err()
                {
                    tracing::debug!("Viz had gone before it was shut down");
                }
                drop(viz_thread.join());
            }
            // The GPU process ends Viz as its channel is over, and then
            // itself.
            Running::Process { child, link } => {
                link.close();
                end_gpu_process(child, Some(crate::shutdown::LIMIT));
            }
            Running::Detached(_) => {}
        }
        // The Viz it started has gone for good: what is sent it from now
        // on fails at once.
        self.viz.unbind();
        self.viz_gone();
        self.close_presentation();
    }

    /// Nothing draws the window any more: what showed it lets go of what it
    /// has, here on the UI thread, while the window is alive.
    fn close_presentation(&mut self) {
        if let Some(presentation) = self.presentation.take() {
            presentation.close();
        }
    }

    /// Asks Viz for a copy of the next frame it draws, which goes to
    /// `callback` on this thread; `None` at once if Viz has gone.
    pub fn request_copy_of_output(
        &mut self,
        callback: impl FnOnce(Option<CopyOutputResult>) + 'static,
    ) {
        let request = CopyOutputRequestId(self.next_copy_request.get_next());
        if self
            .viz
            .send(VizMsg::Display(DisplayMsg::RequestCopyOfOutput(request)))
            .is_err()
        {
            callback(None);
            return;
        }
        self.copy_requests.insert(request, Box::new(callback));
    }

    /// What Viz told of no tab. A copy goes to its request's callback, if
    /// there is one waiting: an answer to no request (one answered
    /// already, or a number never given) is dropped; one whose pixels
    /// aren't as many as its size says is no copy.
    ///
    /// Viz failing in a GPU process ends the process there and then,
    /// whatever it was doing (it has gone, or sent what it can't have, or
    /// draws nothing more). One that ran, or went as it opened the driver that
    /// decodes videos, is started again in its place
    /// (Chromium's `GpuProcessHost::OnProcessCrashed`, and the next
    /// `GpuProcessHost::Get`), unless that has happened too often lately;
    /// the embedder is to tell the new one what Viz kept. Otherwise, and
    /// with Viz as threads of this process, Viz's failure is returned, for
    /// the embedder to end machopo as closing it does.
    pub fn on_event(&mut self, event: GpuHostEvent) -> GpuHostOutcome {
        match event {
            GpuHostEvent::CopyOutputResult(request, copy) => {
                if let Some(callback) = self.copy_requests.remove(&request) {
                    callback(copy.filter(holds_together));
                }
            }
            GpuHostEvent::GpuFailed(error) => return self.gpu_failed(error),
            GpuHostEvent::GpuInfo(info) => {
                self.ran = true;
                self.gpu_info = Some(info);
            }
            GpuHostEvent::CaLayerParams(context) => self.ca_layer_params = Some(context),
            // Without a display whose ticks go to it, Viz ticks itself, and
            // what it says of them is nothing to do.
            GpuHostEvent::NeedsVSync(on) => {
                if let Some(vsync) = &mut self.vsync {
                    vsync.set_active(on);
                }
            }
            GpuHostEvent::DecodesVideos(on) => self.decodes_videos = on,
            GpuHostEvent::OpensWebGl(on) => self.opens_webgl = on,
            GpuHostEvent::WebGlBroke(ask) => {
                let site = self.webgl.get(&ask).cloned();
                self.broken_with_webgl.extend(site);
            }
            GpuHostEvent::WebGlGone(ask) => drop(self.webgl.remove(&ask)),
        }
        GpuHostOutcome::Nothing
    }

    /// Tells the GPU process whether there may be the WebGL context that it asked for
    /// (`VizHostMsg::AsksForWebGl`): for a page of `site`, or none. There are never more than
    /// it says that it may have.
    pub fn answer_webgl(&mut self, ask: WebGlAsk, site: Option<String>) {
        let site = site.filter(|_| self.webgl.len() < MAX_CONTEXTS_IN_ALL);
        let there_may_be = site.is_some();
        if let Some(site) = site {
            self.webgl.insert(ask, site);
        }
        if let Err(error) = self.viz.send(VizMsg::AnswersWebGl(ask, there_may_be)) {
            tracing::debug!(?error, "WebGL for a GPU process gone");
        }
    }

    /// The sites under which the GPU broke since this was asked last: those that had WebGL in
    /// a GPU process that has gone, any of which may be why, or the one whose context the
    /// driver gave up.
    pub fn take_broken_with_webgl(&mut self) -> BTreeSet<String> {
        std::mem::take(&mut self.broken_with_webgl)
    }

    fn gpu_failed(&mut self, error: String) -> GpuHostOutcome {
        let Some(running) = self
            .running
            .take_if(|running| !matches!(running, Running::Thread(_)))
        else {
            return GpuHostOutcome::Failed(error);
        };
        if let Running::Process { child, link } = running {
            link.close();
            end_gpu_process(child, None);
        }
        // What the one gone said is no more: the copies it was asked for
        // get none, where it drew is gone with it, and the display's ticks
        // wait till the next asks for them.
        for (_, callback) in self.copy_requests.drain() {
            callback(None);
        }
        self.gpu_info = None;
        self.ca_layer_params = None;
        if let Some(vsync) = &mut self.vsync {
            vsync.set_active(false);
        }
        // That may be what it has gone for, and would again: some drivers take
        // the window, or the whole session, with them after a few times.
        let decoded = std::mem::take(&mut self.decodes_videos);
        if decoded && let Some(again) = &mut self.again {
            tracing::warn!("a GPU process has gone as it decoded a video: none does any more");
            again.preferences.decodes_videos = false;
        }
        let opened_webgl = std::mem::take(&mut self.opens_webgl);
        if opened_webgl && let Some(again) = &mut self.again {
            tracing::warn!("a GPU process has gone as it opened WebGL's driver: none does again");
            again.preferences.webgl = WebGlDrivers::Off;
        }
        let had_webgl = !self.webgl.is_empty();
        let sites = self.webgl.drain().map(|(_, site)| site);
        self.broken_with_webgl.extend(sites);
        let ran = std::mem::take(&mut self.ran);
        let again = match &mut self.again {
            // A page's doing, most likely, which is kept from doing it again and again by its
            // site having no WebGL: no page is to have the window drawn without a GPU process,
            // and its sandbox.
            Some(_) if ran && had_webgl => true,
            // One that went as it opened a driver besides the one that draws the window,
            // before it ran, does without next time.
            Some(again) if ran || decoded || opened_webgl => again.crashes.crashed(Instant::now()),
            Some(_) | None => false,
        };
        let none_again = if again {
            match self.start_again() {
                Ok(()) => {
                    tracing::warn!(%error, "a GPU process is started in place of the one gone");
                    return GpuHostOutcome::StartedAgain;
                }
                Err(start) => format!("no GPU process starts again: {start}"),
            }
        } else if ran {
            format!(
                "the GPU process has gone {CRASH_LIMIT} times lately (the last: {error}): none is \
                 started again"
            )
        } else {
            // What failed as it started would fail again.
            format!("the GPU process failed as it started: {error}")
        };
        if self.fall_back(&none_again) {
            return GpuHostOutcome::FellBack;
        }
        // One that failed as it started is the embedder's to say, as Viz
        // failing.
        if ran {
            tracing::error!("{none_again}");
        }
        self.viz.unbind();
        self.viz_gone();
        GpuHostOutcome::Failed(error)
    }

    /// No GPU process can run any more, for `why`: Viz is threads of this
    /// process in its place from now on, if it may fall back, and the way
    /// to it goes there. The display that ticked the GPU process stops:
    /// Viz's threads have one of their own. Whether it fell back.
    fn fall_back(&mut self, why: &str) -> bool {
        let Some(StartAgain {
            init,
            output,
            client,
            fall_back: Some(fall_back),
            ..
        }) = self.again.take_if(|again| again.fall_back.is_some())
        else {
            return false;
        };
        self.vsync = None;
        let presentation = self.presentation.as_ref();
        match fall_back_to_this_process(why, fall_back, presentation, &output, init, client) {
            Ok((queue, running)) => {
                self.viz.bind_queue(queue);
                self.running = Some(running);
                true
            }
            Err(_) => false,
        }
    }

    /// Starts a GPU process in place of one gone, as the first was, drawing
    /// into the output as it is now: the way to Viz is changed to it after
    /// it is told how to start, and every copy of it sends there from then
    /// on. What was sent between is lost, as it was sent to the one gone.
    fn start_again(&mut self) -> std::io::Result<()> {
        let Some(again) = &self.again else {
            return Err(std::io::Error::other("no GPU process to start again"));
        };
        let Some(start) = &again.start else {
            self.running = Some(Running::Detached(Some(GpuChannelHost::new(
                again.client.clone(),
                FrameSinkClients::default(),
                detached_presentation(again.presentation.as_ref()),
            ))));
            return Ok(());
        };
        let io = io_thread()?;
        let started = StartedGpuProcess::start(start())?;
        let clients = FrameSinkClients::default();
        let (started, presentation, surfaces) = started.connect(again.presentation.as_ref())?;
        let gpu_init = GpuInit {
            viz: again.init,
            output: again.output.clone(),
            surfaces,
            forwarded_vsync: self.vsync.is_some(),
            preferences: again.preferences,
        };
        let (child, link) = started.init(
            &gpu_init,
            io,
            GpuChannelHost::new(again.client.clone(), clients.clone(), presentation),
        )?;
        let webgl = again.preferences.webgl != WebGlDrivers::Off;
        self.viz.bind_over(link.clone(), clients, webgl);
        self.running = Some(Running::Process { child, link });
        Ok(())
    }

    /// Where the GPU process draws the window's output, as it last said
    /// (Chromium's `DisplayClient::OnDisplayReceivedCALayerParams`): what
    /// the embedder shows in the window. `None` till it has said, and with
    /// Viz in this process, which draws into the window itself. Whatever
    /// it names is shown: the GPU process draws the window's every pixel
    /// anyway.
    pub fn ca_layer_params(&self) -> Option<CaContextId> {
        self.ca_layer_params
    }

    /// The GPU Viz draws with, as it last said; `None` till it has said.
    pub fn gpu_info(&self) -> Option<&GpuInfo> {
        self.gpu_info.as_ref()
    }

    /// Hands the browser `payload`, a message for `destination`, from a GPU
    /// process with nothing at the other end ([`GpuLauncher::Detached`]):
    /// it is read as one off its channel is, its large bytes in it (there
    /// are no regions), and goes where a GPU process's does, before the
    /// call returns. A message its channel would refuse is the error, and
    /// the GPU process goes with it, as one that sends it does. `None` if
    /// there is no such GPU process to send it: another, or one gone.
    pub fn deliver_from_gpu_process(
        &mut self,
        destination: u32,
        payload: &[u8],
    ) -> Option<Result<(), BadMessage>> {
        let Some(Running::Detached(channel)) = &mut self.running else {
            return None;
        };
        let taken = channel.as_mut()?.take(destination, &mut Inline(payload));
        if let Err(bad) = taken
            && let Some(mut host) = channel.take()
        {
            host.gone(Gone::BadMessage(bad));
        }
        Some(taken)
    }

    /// The GPU process with nothing at the other end goes, as one whose
    /// channel is over.
    pub fn deliver_gpu_process_gone(&mut self) {
        if let Some(Running::Detached(channel)) = &mut self.running
            && let Some(mut host) = channel.take()
        {
            host.gone(Gone::PeerClosed);
        }
    }

    /// Viz has gone: the copies still waiting get none, as they would
    /// were their pipes closed, and the display that ticked it stops (what
    /// it sent before is told the GPU process has gone).
    fn viz_gone(&mut self) {
        self.vsync = None;
        for (_, callback) in self.copy_requests.drain() {
            callback(None);
        }
    }
}

/// Viz is gone with the host: the one it started is ended.
impl Drop for GpuHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The browser's IO thread, which reads what a GPU process sends.
fn io_thread() -> std::io::Result<&'static ipc::endpoint::LoopHandle<Channel>> {
    crate::render_process_host::io_thread()
        .ok_or_else(|| std::io::Error::other("the browser has no IO thread"))
}

/// Viz as threads of this process, started with `init` as `launcher`
/// says, what it tells the browser going to `client`: its queue, and its
/// thread. A [`GpuLauncher::Detached`]'s queue stands in for them, with
/// nothing running; a GPU process isn't started here.
fn in_this_process(
    launcher: GpuLauncher,
    init: VizInit,
    client: viz::FrameSinkManagerClient,
) -> std::io::Result<(crossbeam_channel::Sender<VizMsg>, Running)> {
    match launcher {
        GpuLauncher::InProcess {
            make_renderer,
            vsync,
        } => {
            // Viz's queue, as Chromium's mojo pipes to it are: what the
            // browser sends it has no limit but the browser's own.
            let (viz, from_browser) = crossbeam_channel::unbounded();
            let thread = viz::spawn_viz_compositor_thread_with_vsync(
                from_browser,
                init,
                client,
                vsync,
                make_renderer,
            )?;
            Ok((viz, Running::Thread(thread)))
        }
        GpuLauncher::Detached { sent, .. } => Ok((sent, Running::Detached(None))),
        GpuLauncher::Process { .. } => Err(std::io::Error::other(
            "Viz in this process isn't a GPU process",
        )),
    }
}

/// A GPU process [`start_gpu_process`] started.
struct GpuProcessStarted {
    /// The way to its Viz.
    viz: VizSender,
    /// The process.
    running: Running,
    /// The display whose ticks go there, if they do.
    vsync: Option<Box<dyn viz::VSyncSource>>,
}

/// Starts a GPU process as `start` says, told `init` and to draw into
/// `output`, what its Viz tells the browser going to `client`, its ticks
/// `vsync`'s if they can go there, and what drivers do besides by `preferences`.
fn start_gpu_process(
    start: &dyn Fn() -> ChildProcess,
    init: VizInit,
    output: GpuOutput,
    client: viz::FrameSinkManagerClient,
    vsync: Option<Box<dyn viz::VSyncSource>>,
    presentation: Option<&Arc<dyn GpuPresentation>>,
    preferences: GpuPreferences,
) -> std::io::Result<GpuProcessStarted> {
    let io = io_thread()?;
    let (started, presentation, surfaces) =
        StartedGpuProcess::start(start())?.connect(presentation)?;
    let clients = FrameSinkClients::default();
    let webgl = preferences.webgl != WebGlDrivers::Off;
    let viz = VizSender::over(started.link.clone(), clients.clone(), webgl);
    // Paused till Viz asks for its ticks, which it can't before it has
    // heard they come.
    let vsync = vsync.and_then(|mut vsync| {
        vsync
            .forward_ticks(forward_to(viz.clone()))
            .then_some(vsync)
    });
    let gpu_init = GpuInit {
        viz: init,
        output,
        surfaces,
        forwarded_vsync: vsync.is_some(),
        preferences,
    };
    let (child, link) = started.init(
        &gpu_init,
        io,
        GpuChannelHost::new(client, clients, presentation),
    )?;
    Ok(GpuProcessStarted {
        viz,
        running: Running::Process { child, link },
        vsync,
    })
}

/// What shows a GPU process's drawing, and the process's number there.
type Presentation = (Arc<dyn GpuPresentation>, u64);

/// The [`Presentation`] of a GPU process with nothing at the other end:
/// what the compositor gives back goes nowhere, as does what it would draw
/// into. None, if it can't be shown.
fn detached_presentation(presentation: Option<&Arc<dyn GpuPresentation>>) -> Option<Presentation> {
    let presentation = presentation?;
    let connected = presentation.connect(Box::new(|_| {})).ok()?;
    Some((Arc::clone(presentation), connected.generation))
}

/// No GPU process can run, for `why`: Viz is what `fall_back` makes for
/// `output` as it is, started with `init`, what it tells the browser
/// going to `client`; its queue and what runs. `presentation`, which
/// showed what GPU processes drew, hears of it first. Said once, with why,
/// as Viz runs without the GPU process's sandbox from now on; and if it
/// can't, why not.
fn fall_back_to_this_process(
    why: &str,
    fall_back: GpuFallBack,
    presentation: Option<&Arc<dyn GpuPresentation>>,
    output: &GpuOutput,
    init: VizInit,
    client: viz::FrameSinkManagerClient,
) -> std::io::Result<(crossbeam_channel::Sender<VizMsg>, Running)> {
    if let Some(presentation) = presentation {
        presentation.hand_over();
    }
    let started = fall_back(output)
        .map_err(std::io::Error::other)
        .and_then(|launcher| in_this_process(launcher, init, client));
    match &started {
        Ok(_) => tracing::error!(
            "{why}; Viz runs in the browser's process from now on, without the GPU process's \
             sandbox"
        ),
        Err(error) => tracing::error!(%error, "{why}, and Viz can't run in the browser's process"),
    }
    started
}

/// A GPU process started (Chromium's `GpuProcessHost::LaunchGpuProcess`),
/// not yet told anything: the process, this end of its channel, and what
/// reads the channel.
struct StartedGpuProcess {
    child: ipc::platform::Child,
    link: ChannelLink,
    endpoint: endpoint::Endpoint<Channel>,
}

impl StartedGpuProcess {
    fn start(process: ChildProcess) -> std::io::Result<Self> {
        let (child, channel) = child_process_launcher::launch(process)?;
        let (link, endpoint) = endpoint::endpoint(channel, gpu_channel::config(true));
        Ok(Self {
            child,
            link,
            endpoint,
        })
    }

    /// Connects it to `presentation`, before it can say anything: what the
    /// compositor gives back goes to it alone. It, what shows its drawing,
    /// and what it is to draw into. One that has nothing to draw into is
    /// ended.
    fn connect(
        self,
        presentation: Option<&Arc<dyn GpuPresentation>>,
    ) -> std::io::Result<(Self, Option<Presentation>, Option<CompositionSurfaces>)> {
        let Some(presentation) = presentation else {
            return Ok((self, None, None));
        };
        let link = self.link.clone();
        let connected = presentation.connect(Box::new(move |id| {
            if send_over(&link, to_gpu::PRESENTATION, &BufferReleased(id)).is_err() {
                tracing::trace!("a buffer given back as the GPU process has gone");
            }
        }));
        match connected {
            Ok(GpuConnected {
                generation,
                surfaces,
            }) => Ok((self, Some((Arc::clone(presentation), generation)), surfaces)),
            Err(error) => {
                self.link.close();
                end_gpu_process(self.child, None);
                Err(std::io::Error::other(format!(
                    "nothing for the GPU process to draw into: {error}"
                )))
            }
        }
    }

    /// Tells it how to start (Chromium's `GpuProcessHost::Init`), its
    /// channel's first message, and reads what it sends on the browser's
    /// IO thread, `io`, with `host`. One that can't be told is ended.
    fn init(
        self,
        init: &GpuInit,
        io: &ipc::endpoint::LoopHandle<Channel>,
        mut host: GpuChannelHost,
    ) -> std::io::Result<(ipc::platform::Child, ChannelLink)> {
        let Self {
            child,
            link,
            endpoint,
        } = self;
        if send_over(&link, to_gpu::INIT, init).is_err() {
            link.close();
            end_gpu_process(child, None);
            return Err(std::io::Error::other(
                "the GPU process can't be told how to start",
            ));
        }
        let to_memory = link.clone();
        let memory = ClientProcess::new(ProcessType::Gpu, child.id(), move |request| {
            send_over(&to_memory, to_gpu::MEMORY, &request).is_ok()
        });
        host.memory = Some(memory);
        io.serve(endpoint, host);
        Ok((child, link))
    }
}

/// Each tick of the browser's display, to Viz in the GPU process by `viz`,
/// at its time on the clock every process reads alike: taken while Viz
/// takes them. One that comes as a GPU process has gone is lost, and the
/// next goes to the one started in its place.
fn forward_to(viz: VizSender) -> viz::ForwardTicks {
    Box::new(move |tick: viz::VSyncTick| {
        let tick = on_the_shared_clock(tick, Instant::now(), ipc::TimeTicks::now());
        if viz.send_vsync(tick).is_err() {
            tracing::trace!("a tick of the display as the GPU process has gone");
        }
        viz.takes_vsync()
    })
}

/// `tick` on the clock every process reads (`now_ticks`, read with
/// `now`): as long before it as before `now`. One stamped after `now` (the
/// reads aren't at once) is now.
fn on_the_shared_clock(
    tick: viz::VSyncTick,
    now: Instant,
    now_ticks: ipc::TimeTicks,
) -> gpu_channel::VSyncTick {
    let shared = |at| {
        let ago = now.saturating_duration_since(at);
        now_ticks.checked_sub(ago).unwrap_or(now_ticks)
    };
    gpu_channel::VSyncTick {
        at: shared(tick.timestamp),
        refresh: shared(tick.refresh),
        interval: tick.interval,
    }
}

/// Ends the GPU process: waits `wait` for it to exit by itself (its
/// channel is over), then kills it.
fn end_gpu_process(mut child: ipc::platform::Child, wait: Option<Duration>) {
    let asked = Instant::now();
    let exited = wait.is_some_and(|wait| {
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break true,
                Ok(None) if asked.elapsed() < wait => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                _ => break false,
            }
        }
    });
    let status = if exited {
        child.try_wait().ok().flatten()
    } else {
        if wait.is_some() {
            crate::shutdown::gave_up("the GPU process", "its exit", asked.elapsed());
        }
        drop(child.kill());
        child.wait().ok()
    };
    // Its watchdog ended it: one of Viz's tasks ran past its time.
    let hung = status.and_then(|status| status.code()) == Some(viz::GPU_HUNG_EXIT);
    tracing::info!(
        pid = child.id(),
        ?status,
        killed = !exited,
        hung,
        "the GPU process ended"
    );
}

/// The browser's IO thread's side of the GPU process's channel
/// (Chromium's `GpuHostImpl` and `HostFrameSinkManager` as the
/// `FrameSinkManagerClient` they are, and the clients' remotes): Viz's
/// messages to the browser go to its client, a sink's client's to the
/// client's end the browser kept for it. What the GPU process sends is
/// read here and checked, and its channel's end is Viz failing.
///
/// Viz failing is said once, and last: what the GPU process sends after
/// is dropped, the clients' too. So when the UI thread hears of it, it has
/// heard all the process said, and a GPU process started in its place
/// after hears none of it.
struct GpuChannelHost {
    /// None once Viz has failed.
    host: Option<viz::FrameSinkManagerClient>,
    clients: FrameSinkClients,
    /// What shows what it draws the window into; none where nothing does.
    presentation: Option<Presentation>,
    /// What it says it uses memory for is this process's: none for one with
    /// nothing at the other end, and once the channel is over.
    memory: Option<ClientProcess>,
}

impl GpuChannelHost {
    fn new(
        host: viz::FrameSinkManagerClient,
        clients: FrameSinkClients,
        presentation: Option<(Arc<dyn GpuPresentation>, u64)>,
    ) -> Self {
        Self {
            host: Some(host),
            clients,
            presentation,
            memory: None,
        }
    }

    /// What the GPU process sent to `destination`, read from `payload` as
    /// the type the destination takes. An error is a bad message.
    fn take(&mut self, destination: u32, payload: &mut impl Payload) -> Result<(), BadMessage> {
        let _span = trace_event::trace_event!("GpuChannelHost::OnMessage");
        match destination {
            to_browser::HOST => {
                let msg = payload.decode::<VizHostMsg>()?;
                let host = if matches!(msg, VizHostMsg::GpuFailed(_)) {
                    self.host.take()
                } else {
                    self.host.clone()
                };
                if let Some(host) = host {
                    host(msg);
                }
            }
            to_browser::CLIENT => {
                let ToClient { frame_sink_id, msg } = payload.decode::<ToClient>()?;
                if self.host.is_none() {
                    return Ok(());
                }
                // A sink invalidated as Viz told its client: the client
                // has gone with it.
                if !self.clients.send(frame_sink_id, msg) {
                    tracing::debug!(?frame_sink_id, "Viz told a sink with no client");
                }
            }
            to_browser::PRESENTATION => {
                let msg = payload.decode::<PresentationMsg>()?;
                // A buffer with it is let go of.
                if self.host.is_none() {
                    return Ok(());
                }
                let (presentation, generation) =
                    self.presentation.as_ref().ok_or(BadMessage::Rejected)?;
                if let Err(why) = presentation.take(*generation, msg) {
                    tracing::warn!(why, "what the GPU process drew can't be shown");
                    return Err(BadMessage::Rejected);
                }
            }
            to_browser::MEMORY => {
                let answer = payload.decode::<MemoryDumpAnswer>()?;
                let memory = self.memory.as_ref().ok_or(BadMessage::Rejected)?;
                memory.answered(answer)?;
            }
            _ => return Err(BadMessage::Rejected),
        }
        Ok(())
    }
}

impl Handler<Channel> for GpuChannelHost {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        let destination = message.destination();
        self.take(destination, &mut message)
    }

    fn gone(&mut self, gone: Gone) {
        self.memory = None;
        let why = match gone {
            // The browser closed it: Viz is shut down.
            Gone::Closed => return,
            Gone::PeerClosed => "the GPU process has gone",
            Gone::BadMessage(_) => "the GPU process sent a bad message",
            Gone::QueueFull => "the GPU process isn't reading what the browser sends it",
        };
        tracing::warn!(?gone, "{why}");
        // Said once, and last.
        if let Some(host) = self.host.take() {
            host(VizHostMsg::GpuFailed(gpu_text(why)));
        }
    }
}

/// A message's payload, which the destination's type is read from: off the
/// GPU process's channel, or handed in for one with nothing at the other
/// end.
trait Payload {
    fn decode<T: DeserializeOwned>(&mut self) -> Result<T, BadMessage>;
}

impl Payload for Received<'_, Channel> {
    fn decode<T: DeserializeOwned>(&mut self) -> Result<T, BadMessage> {
        Received::decode(self)
    }
}

/// Bytes handed in: with no channel, there are no regions, and what is
/// large is in them.
struct Inline<'a>(&'a [u8]);

impl Payload for Inline<'_> {
    fn decode<T: DeserializeOwned>(&mut self) -> Result<T, BadMessage> {
        codec::decode(self.0, &mut NoRegions)
    }
}

/// Whether `copy`'s pixels are as many as its size says: RGBA, 4 bytes
/// each.
fn holds_together(copy: &CopyOutputResult) -> bool {
    u64::from(copy.size.width)
        .checked_mul(u64::from(copy.size.height))
        .and_then(|pixels| pixels.checked_mul(4))
        .and_then(|bytes| usize::try_from(bytes).ok())
        == Some(copy.pixels.len())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gfx::Size;
    use protocol::viz::{FrameSinkId, VizHostMsg};

    use super::*;

    /// What each callback got, by its name.
    type Answers = Rc<RefCell<Vec<(&'static str, Option<CopyOutputResult>)>>>;

    fn answer_to(
        answers: &Answers,
        name: &'static str,
    ) -> impl FnOnce(Option<CopyOutputResult>) + use<> {
        let answers = Rc::clone(answers);
        move |copy| answers.borrow_mut().push((name, copy))
    }

    fn copy(width: u32, height: u32, bytes: usize) -> CopyOutputResult {
        CopyOutputResult {
            size: Size::new(width, height),
            pixels: protocol::BoundedBigBuffer::try_new(vec![7; bytes]).unwrap(),
        }
    }

    /// The request Viz is sent, by its number.
    fn sent(viz: &crossbeam_channel::Receiver<VizMsg>) -> CopyOutputRequestId {
        match viz.try_recv() {
            Ok(VizMsg::Display(DisplayMsg::RequestCopyOfOutput(request))) => request,
            other => panic!("{other:?}"),
        }
    }

    /// Each answer goes to the callback of the request it names, once;
    /// one naming no request waiting is dropped.
    #[test]
    fn a_copy_goes_to_its_requests_callback_once() {
        let (viz_tx, viz) = crossbeam_channel::unbounded();
        let mut host = GpuHost::new(viz_tx);
        let answers = Answers::default();
        host.request_copy_of_output(answer_to(&answers, "a"));
        host.request_copy_of_output(answer_to(&answers, "b"));
        let (a, b) = (sent(&viz), sent(&viz));
        assert_ne!(a, b);
        let answer = |host: &mut GpuHost, request| {
            host.on_event(GpuHostEvent::CopyOutputResult(request, Some(copy(1, 2, 8))))
        };
        assert_eq!(answer(&mut host, b), GpuHostOutcome::Nothing);
        assert_eq!(answer(&mut host, b), GpuHostOutcome::Nothing);
        assert_eq!(
            answer(&mut host, CopyOutputRequestId(u64::MAX)),
            GpuHostOutcome::Nothing
        );
        assert_eq!(*answers.borrow(), [("b", Some(copy(1, 2, 8)))]);
        assert_eq!(
            host.on_event(GpuHostEvent::CopyOutputResult(a, None)),
            GpuHostOutcome::Nothing
        );
        assert_eq!(answers.borrow().len(), 2);
        assert_eq!(answers.borrow()[1], ("a", None));
    }

    /// A copy whose pixels aren't 4 bytes each of its size is none.
    #[test]
    fn a_copy_that_doesnt_hold_together_is_none() {
        let (viz_tx, viz) = crossbeam_channel::unbounded();
        let mut host = GpuHost::new(viz_tx);
        let answers = Answers::default();
        for (width, height, bytes) in [(2, 2, 15), (2, 2, 17), (u32::MAX, u32::MAX, 0), (0, 5, 0)] {
            host.request_copy_of_output(answer_to(&answers, "copy"));
            let copy = copy(width, height, bytes);
            assert_eq!(
                host.on_event(GpuHostEvent::CopyOutputResult(
                    sent(&viz),
                    Some(copy.clone())
                )),
                GpuHostOutcome::Nothing
            );
            let expected = (width == 0).then_some(copy);
            assert_eq!(answers.borrow_mut().pop(), Some(("copy", expected)));
        }
    }

    /// The copies still waiting as Viz goes, or the host, get none; with
    /// Viz gone, a request gets none at once.
    #[test]
    fn copies_waiting_as_viz_goes_get_none() {
        let (viz_tx, viz) = crossbeam_channel::unbounded();
        let mut host = GpuHost::new(viz_tx);
        let answers = Answers::default();
        host.request_copy_of_output(answer_to(&answers, "waiting"));
        host.viz_gone();
        assert_eq!(*answers.borrow(), [("waiting", None)]);
        host.request_copy_of_output(answer_to(&answers, "with the host"));
        drop(viz);
        host.request_copy_of_output(answer_to(&answers, "after Viz"));
        assert_eq!(answers.borrow()[1], ("after Viz", None));
        drop(host);
        assert_eq!(answers.borrow()[2], ("with the host", None));
    }

    /// Viz starts as the launcher says, and tells the client (here, that
    /// its renderer wasn't made); shut down, it has ended, and nothing
    /// reads what is sent it.
    #[test]
    fn the_host_starts_viz_as_the_launcher_says_and_ends_it() {
        let (to_test, told) = crossbeam_channel::unbounded();
        let mut host = GpuHost::launch(
            GpuLauncher::InProcess {
                make_renderer: Box::new(|| Err("no adapter".into())),
                vsync: Box::new(viz::SoftwareVSyncSource::default_60hz()),
            },
            VizInit {
                root_frame_sink: FrameSinkId {
                    client_id: 0,
                    sink_id: 1,
                },
                shared_image_limits: Default::default(),
            },
            std::sync::Arc::new(move |msg| drop(to_test.send(msg))),
        )
        .unwrap();
        assert!(host.runs_viz());
        assert!(
            matches!(told.recv(), Ok(VizHostMsg::GpuFailed(error)) if error.as_str() == "no adapter")
        );
        host.shutdown();
        assert!(!host.runs_viz());
        assert!(
            host.viz()
                .send(VizMsg::Display(DisplayMsg::ForceRedraw))
                .is_err()
        );
    }

    /// A host dropped ends the Viz it started, and is back only once Viz
    /// has: what Viz said before it ended has been said. Its renderer is
    /// let be made a while after the drop has begun; that the host waited
    /// doesn't hang on the while, which only gives one that didn't wait the
    /// time to be back first.
    #[test]
    fn a_host_dropped_waits_for_its_viz_to_end() {
        let (to_test, told) = crossbeam_channel::unbounded();
        let (open, gate) = crossbeam_channel::bounded::<()>(0);
        let host = GpuHost::launch(
            GpuLauncher::InProcess {
                make_renderer: Box::new(move || {
                    // Either way it may go on: the gate opened, or the
                    // opener gone.
                    let _ = gate.recv();
                    Err("no adapter".into())
                }),
                vsync: Box::new(viz::SoftwareVSyncSource::default_60hz()),
            },
            VizInit {
                root_frame_sink: FrameSinkId {
                    client_id: 0,
                    sink_id: 1,
                },
                shared_image_limits: Default::default(),
            },
            std::sync::Arc::new(move |msg| drop(to_test.send(msg))),
        )
        .unwrap();
        let opener = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            drop(open);
        });
        drop(host);
        assert!(matches!(told.try_recv(), Ok(VizHostMsg::GpuFailed(_))));
        opener.join().unwrap();
    }

    /// The GPU is as Viz last said; its failure is the embedder's.
    #[test]
    fn the_gpu_is_as_viz_last_said() {
        let mut host = GpuHost::new(crossbeam_channel::unbounded().0);
        assert_eq!(host.gpu_info(), None);
        for id in [1, 2] {
            let info = GpuInfo {
                device_id: id,
                ..Default::default()
            };
            assert_eq!(
                host.on_event(GpuHostEvent::GpuInfo(info.clone())),
                GpuHostOutcome::Nothing
            );
            assert_eq!(host.gpu_info(), Some(&info));
        }
        assert_eq!(
            host.on_event(GpuHostEvent::GpuFailed("lost".into())),
            GpuHostOutcome::Failed("lost".into())
        );
    }

    /// A tick of the display goes to the GPU process as long before the
    /// shared clock's now as it was before this process's; one stamped
    /// after the clock was read is now. Its interval is the display's.
    #[test]
    fn a_ticks_time_goes_on_the_clock_every_process_reads() {
        let (now, now_ticks) = (Instant::now(), ipc::TimeTicks::now());
        let interval = Duration::from_micros(8_333);
        let ago = Duration::from_millis(3);
        let tick = |timestamp| viz::VSyncTick {
            refresh: now - ago * 2,
            ..viz::VSyncTick::new(timestamp, interval)
        };
        let sent = on_the_shared_clock(tick(now - ago), now, now_ticks);
        assert_eq!(sent.at, now_ticks.checked_sub(ago).unwrap());
        assert_eq!(sent.refresh, now_ticks.checked_sub(ago * 2).unwrap());
        assert_eq!(sent.interval, interval);
        let ahead = on_the_shared_clock(tick(now + ago), now, now_ticks);
        assert_eq!(ahead.at, now_ticks);
    }

    /// With no display whose ticks go to Viz (Viz ticks itself), what it
    /// says of them is nothing to do.
    #[test]
    fn with_no_display_ticking_viz_its_vsync_is_nothing_to_do() {
        let mut host = GpuHost::new(crossbeam_channel::unbounded().0);
        for on in [true, false] {
            assert_eq!(
                host.on_event(GpuHostEvent::NeedsVSync(on)),
                GpuHostOutcome::Nothing
            );
        }
    }

    /// Of late, the third crash is one too many; one is forgiven for each
    /// five minutes since the last, so an occasional one never adds up.
    #[test]
    fn the_third_crash_of_late_is_one_too_many() {
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        let mut crashes = RecentCrashes::default();
        assert!(crashes.crashed(at(0)));
        assert!(
            crashes.crashed(at(299)),
            "none forgiven within five minutes"
        );
        assert!(!crashes.crashed(at(598)));
        assert!(!crashes.crashed(at(598)), "past the limit, still");

        let mut crashes = RecentCrashes::default();
        for (seconds, again) in [
            (0, true),
            // One forgiven: one of late.
            (300, true),
            (500, true),
            // Two forgiven: one of late.
            (1_100, true),
            (1_101, true),
            (1_102, false),
            // Forgiven all, however many.
            (100_000, true),
        ] {
            assert_eq!(crashes.crashed(at(seconds)), again, "at {seconds} s");
        }
    }

    /// A GPU process with nothing at the other end: the host, what Viz
    /// tells the browser, and what the browser sends Viz.
    fn launched_detached() -> (
        GpuHost,
        crossbeam_channel::Receiver<VizHostMsg>,
        crossbeam_channel::Receiver<VizMsg>,
    ) {
        launched_detached_falling_back(None)
    }

    /// [`launched_detached`], falling back to what `fall_back` makes once
    /// none can run.
    fn launched_detached_falling_back(
        fall_back: Option<GpuFallBack>,
    ) -> (
        GpuHost,
        crossbeam_channel::Receiver<VizHostMsg>,
        crossbeam_channel::Receiver<VizMsg>,
    ) {
        launched_detached_with(fall_back, None)
    }

    fn launched_detached_with(
        fall_back: Option<GpuFallBack>,
        presentation: Option<Arc<dyn GpuPresentation>>,
    ) -> (
        GpuHost,
        crossbeam_channel::Receiver<VizHostMsg>,
        crossbeam_channel::Receiver<VizMsg>,
    ) {
        let (to_test, told) = crossbeam_channel::unbounded();
        let (sent, viz) = crossbeam_channel::unbounded();
        let host = GpuHost::launch(
            GpuLauncher::Detached {
                sent,
                fall_back,
                presentation,
            },
            init(),
            std::sync::Arc::new(move |msg| drop(to_test.send(msg))),
        )
        .unwrap();
        (host, told, viz)
    }

    fn init() -> VizInit {
        VizInit {
            root_frame_sink: FrameSinkId {
                client_id: 0,
                sink_id: 1,
            },
            shared_image_limits: Default::default(),
        }
    }

    /// Falls back to a queue that stands in for Viz's threads, whose other
    /// end is returned, with what it is made for each time.
    fn falling_back() -> (
        GpuFallBack,
        crossbeam_channel::Receiver<VizMsg>,
        crossbeam_channel::Receiver<GpuOutput>,
    ) {
        let (sent, viz) = crossbeam_channel::unbounded();
        let (made_for, outputs) = crossbeam_channel::unbounded();
        let fall_back: GpuFallBack = Box::new(move |output| {
            made_for.send(output.clone()).unwrap();
            Ok(GpuLauncher::Detached {
                sent,
                fall_back: None,
                presentation: None,
            })
        });
        (fall_back, viz, outputs)
    }

    /// Every copy of the way to Viz sends what is sent to `viz`, and Viz is
    /// no process.
    fn sends_to(way: &VizSender, viz: &crossbeam_channel::Receiver<VizMsg>) {
        way.send(VizMsg::Display(DisplayMsg::ForceRedraw)).unwrap();
        assert!(matches!(
            viz.try_recv(),
            Ok(VizMsg::Display(DisplayMsg::ForceRedraw))
        ));
        assert!(!way.is_process());
    }

    /// A GPU process past its crashes of late falls back, made for the
    /// output as it is then, once and for good: every copy of the way to
    /// Viz sends there, and a failure after is Viz failing, with nothing
    /// started again or falling back again.
    #[test]
    fn a_gpu_process_past_its_crashes_falls_back_for_good() {
        let (fall_back, after, outputs) = falling_back();
        let (mut host, told, _viz) = launched_detached_falling_back(Some(fall_back));
        let way = host.viz().clone();
        if let Some(again) = &mut host.again {
            again.output = GpuOutput::Window {
                size: Size::new(1, 1),
                scale: 1.0,
                background: Color::rgba(0, 0, 0, 255),
                readback: true,
                dmabuf: None,
            };
        }
        host.resize_output(Size::new(30, 20), 2.0).unwrap();
        let answers = Answers::default();
        for crash in 1..=3 {
            let _ = host.on_event(GpuHostEvent::GpuInfo(GpuInfo::default()));
            host.request_copy_of_output(answer_to(&answers, "waiting"));
            let outcome = gone(&mut host, &told);
            assert_eq!(answers.borrow_mut().pop(), Some(("waiting", None)));
            if crash < 3 {
                assert_eq!(outcome, GpuHostOutcome::StartedAgain, "crash {crash}");
                assert!(outputs.try_recv().is_err(), "crash {crash}");
            } else {
                assert_eq!(outcome, GpuHostOutcome::FellBack);
            }
        }
        assert_eq!(
            outputs.try_iter().collect::<Vec<_>>(),
            [GpuOutput::Window {
                size: Size::new(30, 20),
                scale: 2.0,
                background: Color::rgba(0, 0, 0, 255),
                readback: true,
                dmabuf: None,
            }]
        );
        sends_to(&way, &after);
        assert!(host.runs_viz());
        assert_eq!(host.gpu_process_id(), None);
        let _ = host.on_event(GpuHostEvent::GpuInfo(GpuInfo::default()));
        assert_eq!(
            host.on_event(GpuHostEvent::GpuFailed("lost".into())),
            GpuHostOutcome::Failed("lost".into())
        );
        assert!(outputs.try_recv().is_err());
        assert!(way.send(VizMsg::Display(DisplayMsg::ForceRedraw)).is_err());
    }

    /// One that fails as it starts falls back at once.
    #[test]
    fn a_gpu_process_that_fails_as_it_starts_falls_back_at_once() {
        let (fall_back, after, outputs) = falling_back();
        let (mut host, told, _viz) = launched_detached_falling_back(Some(fall_back));
        assert_eq!(gone(&mut host, &told), GpuHostOutcome::FellBack);
        assert_eq!(
            outputs.try_recv(),
            Ok(GpuOutput::Offscreen(Size::default()))
        );
        sends_to(host.viz(), &after);
    }

    /// Viz that can't run in this process either is Viz failing: its way
    /// is gone for good.
    #[test]
    fn viz_that_cant_fall_back_is_viz_failing() {
        let (mut host, told, _viz) =
            launched_detached_falling_back(Some(Box::new(|_| Err("no window".into()))));
        assert_eq!(
            gone(&mut host, &told),
            GpuHostOutcome::Failed("the GPU process has gone".into())
        );
        assert!(!host.runs_viz());
        assert!(matches!(
            host.viz().send(VizMsg::Display(DisplayMsg::ForceRedraw)),
            Err(SendError::Gone)
        ));
    }

    /// No GPU process starts at all: Viz falls back as the host is
    /// launched, if it may, what would have shown the GPU process's drawing
    /// told so and closed as Viz ends; the launch fails otherwise, and it
    /// is closed at once.
    #[test]
    fn a_gpu_process_that_doesnt_start_falls_back_as_it_is_launched() {
        let launching =
            |fall_back, presentation: Option<Arc<dyn GpuPresentation>>| GpuLauncher::Process {
                start: Box::new(|| {
                    ChildProcess::new(std::process::Command::new(
                        "/a path no executable of machopo's is at",
                    ))
                }),
                output: GpuOutput::Offscreen(Size::new(3, 2)),
                vsync: None,
                fall_back,
                presentation,
                preferences: GpuPreferences::default(),
            };
        let client = || -> viz::FrameSinkManagerClient { std::sync::Arc::new(drop) };
        let shown = Arc::new(Shown::default());
        assert!(
            GpuHost::launch(
                launching(None, Some(Arc::clone(&shown) as Arc<dyn GpuPresentation>)),
                init(),
                client()
            )
            .is_err()
        );
        assert!(shown.closed());
        assert!(!shown.handed_over());
        // As it is when Viz can't run in this process either.
        let shown = Arc::new(Shown::default());
        assert!(
            GpuHost::launch(
                launching(
                    Some(Box::new(|_| Err("no window".into()))),
                    Some(Arc::clone(&shown) as Arc<dyn GpuPresentation>)
                ),
                init(),
                client()
            )
            .is_err()
        );
        assert!(shown.closed());
        let shown = Arc::new(Shown::default());
        let (fall_back, after, outputs) = falling_back();
        let mut host = GpuHost::launch(
            launching(
                Some(fall_back),
                Some(Arc::clone(&shown) as Arc<dyn GpuPresentation>),
            ),
            init(),
            client(),
        )
        .unwrap();
        assert!(shown.handed_over());
        assert!(!shown.closed());
        assert_eq!(
            outputs.try_recv(),
            Ok(GpuOutput::Offscreen(Size::new(3, 2)))
        );
        sends_to(host.viz(), &after);
        assert!(host.runs_viz());
        assert_eq!(host.gpu_process_id(), None);
        host.shutdown();
        assert!(shown.closed());
    }

    /// `msg` from the GPU process with nothing at the other end.
    fn from_gpu(host: &mut GpuHost, destination: u32, msg: &impl serde::Serialize) {
        let mut payload = Vec::new();
        codec::encode(msg, &mut NoRegions, &mut payload).unwrap();
        assert_eq!(
            host.deliver_from_gpu_process(destination, &payload),
            Some(Ok(()))
        );
    }

    /// The GPU process with nothing at the other end goes, and the UI
    /// thread hears Viz failing as the browser's IO thread says it.
    fn gone(host: &mut GpuHost, told: &crossbeam_channel::Receiver<VizHostMsg>) -> GpuHostOutcome {
        host.deliver_gpu_process_gone();
        let error = match told.try_recv() {
            Ok(VizHostMsg::GpuFailed(error)) => error.into_inner(),
            other => panic!("{other:?}"),
        };
        host.on_event(GpuHostEvent::GpuFailed(error))
    }

    /// Whether the GPU process may have the context that it asked for by this number.
    fn answer(host: &mut GpuHost, viz: &crossbeam_channel::Receiver<VizMsg>, ask: u64) -> bool {
        host.answer_webgl(WebGlAsk(ask), Some("a".into()));
        match viz.try_recv() {
            Ok(VizMsg::AnswersWebGl(WebGlAsk(answered), there_may_be)) if answered == ask => {
                there_may_be
            }
            other => panic!("{other:?}"),
        }
    }

    /// Those that have WebGL are known as the GPU process goes, once, and of no other: any of
    /// them may be why, or whose context the driver gave up alone. As long as they have any, it
    /// is started again however often it goes.
    #[test]
    fn who_had_webgl_as_the_gpu_broke() {
        let (mut host, told, viz) = launched_detached();
        let sites = |sites: &[&str]| -> BTreeSet<String> {
            sites.iter().map(|site| (*site).to_owned()).collect()
        };
        let runs = |host: &mut GpuHost| {
            let _ = host.on_event(GpuHostEvent::GpuInfo(GpuInfo::default()));
        };
        for _ in 0..2 * CRASH_LIMIT {
            runs(&mut host);
            for (ask, site) in [(1, "a"), (2, "b"), (3, "a"), (4, "c"), (5, "d")] {
                host.answer_webgl(WebGlAsk(ask), Some(site.into()));
            }
            host.answer_webgl(WebGlAsk(6), None);
            let answers = viz.try_iter().map(|msg| match msg {
                VizMsg::AnswersWebGl(ask, there_may_be) => (ask.0, there_may_be),
                other => panic!("{other:?}"),
            });
            let all = (1..=6).map(|ask| (ask, ask < 6));
            assert!(answers.eq(all));
            for event in [
                GpuHostEvent::WebGlGone(WebGlAsk(4)),
                GpuHostEvent::WebGlBroke(WebGlAsk(4)),
                GpuHostEvent::WebGlGone(WebGlAsk(1)),
                GpuHostEvent::WebGlGone(WebGlAsk(9)),
            ] {
                assert_eq!(host.on_event(event), GpuHostOutcome::Nothing);
            }
            assert_eq!(host.take_broken_with_webgl(), sites(&[]));
            let _ = host.on_event(GpuHostEvent::WebGlBroke(WebGlAsk(5)));
            assert_eq!(host.take_broken_with_webgl(), sites(&["d"]));
            let _ = host.on_event(GpuHostEvent::WebGlGone(WebGlAsk(5)));
            assert_eq!(gone(&mut host, &told), GpuHostOutcome::StartedAgain);
            assert_eq!(host.take_broken_with_webgl(), sites(&["a", "b"]));
            assert_eq!(host.take_broken_with_webgl(), sites(&[]));
        }
        // None of those was a crash that counts: there are as many as ever, and nobody is why.
        for _ in 1..CRASH_LIMIT {
            runs(&mut host);
            assert_eq!(gone(&mut host, &told), GpuHostOutcome::StartedAgain);
        }
        runs(&mut host);
        assert!(matches!(gone(&mut host, &told), GpuHostOutcome::Failed(_)));
        assert_eq!(host.take_broken_with_webgl(), sites(&[]));
    }

    /// One that fails before it draws isn't started again for that it had WebGL, and there are
    /// never more of it than it may have.
    #[test]
    fn a_gpu_process_that_says_it_has_webgl_is_as_another() {
        let (mut host, told, viz) = launched_detached();
        let mut asks = 1..;
        let mut answers = asks.by_ref().map(|ask| answer(&mut host, &viz, ask));
        assert!(
            answers
                .by_ref()
                .take(MAX_CONTEXTS_IN_ALL)
                .all(|there_may_be| there_may_be)
        );
        assert_eq!(answers.next(), Some(false));
        drop(answers);
        let _ = host.on_event(GpuHostEvent::WebGlGone(WebGlAsk(7)));
        assert!(answer(&mut host, &viz, 7));
        assert!(matches!(gone(&mut host, &told), GpuHostOutcome::Failed(_)));
    }

    /// A GPU process that has gone after it said what it draws with is
    /// started again in its place, as often as its crashes of late allow:
    /// the copies the one gone was asked for get none, what it said is no
    /// more, and the new one's channel is read as the first's was. One
    /// that goes before it said is Viz failing.
    #[test]
    fn a_gpu_process_that_ran_and_went_is_started_again() {
        let (mut host, told, _viz) = launched_detached();
        let answers = Answers::default();
        for crash in 1..=3 {
            assert_eq!(
                host.on_event(GpuHostEvent::GpuInfo(GpuInfo::default())),
                GpuHostOutcome::Nothing
            );
            assert_eq!(
                host.on_event(GpuHostEvent::CaLayerParams(CaContextId(crash))),
                GpuHostOutcome::Nothing
            );
            host.request_copy_of_output(answer_to(&answers, "waiting"));
            let outcome = gone(&mut host, &told);
            assert_eq!(answers.borrow_mut().pop(), Some(("waiting", None)));
            assert_eq!((host.gpu_info(), host.ca_layer_params()), (None, None));
            if crash == 3 {
                assert_eq!(
                    outcome,
                    GpuHostOutcome::Failed("the GPU process has gone".into())
                );
                assert!(!host.runs_viz());
                return;
            }
            assert_eq!(outcome, GpuHostOutcome::StartedAgain, "crash {crash}");
            assert!(host.runs_viz());
            // The new one's channel is read.
            from_gpu(
                &mut host,
                to_browser::HOST,
                &VizHostMsg::GpuInfo(GpuInfo::default()),
            );
            assert!(matches!(told.try_recv(), Ok(VizHostMsg::GpuInfo(_))));
        }
    }

    /// One that goes as its GPU decodes a video may have gone for that: no
    /// GPU process after it is let decode any, also if the next goes for
    /// something else. One that has gone after it was done with them all
    /// went for something else.
    #[test]
    fn no_video_is_decoded_after_a_gpu_process_went_as_it_did() {
        let (mut host, told, _viz) = launched_detached();
        host.again.as_mut().unwrap().preferences.decodes_videos = true;
        let ran = |host: &mut GpuHost, decodes: &[bool]| {
            let _ = host.on_event(GpuHostEvent::GpuInfo(GpuInfo::default()));
            for on in decodes {
                let event = GpuHostEvent::DecodesVideos(*on);
                assert_eq!(host.on_event(event), GpuHostOutcome::Nothing);
            }
        };
        for (decodes, may_still) in [(&[true, false][..], true), (&[true, false, true], false)] {
            ran(&mut host, decodes);
            assert_eq!(gone(&mut host, &told), GpuHostOutcome::StartedAgain);
            assert_eq!(
                host.again.as_ref().unwrap().preferences.decodes_videos,
                may_still
            );
        }
        // As long as machopo runs: the crashes of late are forgiven, this isn't.
        host.again.as_mut().unwrap().crashes = RecentCrashes::default();
        ran(&mut host, &[]);
        assert_eq!(gone(&mut host, &told), GpuHostOutcome::StartedAgain);
        assert!(!host.again.as_ref().unwrap().preferences.decodes_videos);
    }

    /// One that goes before it said what it draws with would fail again:
    /// it is Viz failing, and nothing is started. Every copy of the way to
    /// Viz is gone for good: what is sent after isn't taken.
    #[test]
    fn a_gpu_process_that_never_ran_is_not_started_again() {
        let gone_for_good = |host: &GpuHost| {
            assert!(matches!(
                host.viz().send(VizMsg::Display(DisplayMsg::ForceRedraw)),
                Err(SendError::Gone)
            ));
            assert!(!host.viz().takes_vsync());
        };
        let (mut host, told, _viz) = launched_detached();
        assert!(matches!(gone(&mut host, &told), GpuHostOutcome::Failed(_)));
        assert!(!host.runs_viz());
        assert_eq!(host.deliver_from_gpu_process(to_browser::HOST, &[]), None);
        gone_for_good(&host);

        // Nor one started again that goes before it said.
        let (mut host, told, _viz) = launched_detached();
        let _ = host.on_event(GpuHostEvent::GpuInfo(GpuInfo::default()));
        assert_eq!(gone(&mut host, &told), GpuHostOutcome::StartedAgain);
        assert!(
            host.viz()
                .send(VizMsg::Display(DisplayMsg::ForceRedraw))
                .is_ok()
        );
        assert!(matches!(gone(&mut host, &told), GpuHostOutcome::Failed(_)));
        gone_for_good(&host);
    }

    /// The driver that decodes videos is opened before it says what it draws with.
    /// If that took it down, the next opens none.
    #[test]
    fn a_gpu_process_that_went_as_it_opened_a_driver_is_started_again() {
        let (mut host, told, _viz) = launched_detached();
        host.again.as_mut().unwrap().preferences.decodes_videos = true;
        let _ = host.on_event(GpuHostEvent::DecodesVideos(true));
        assert_eq!(gone(&mut host, &told), GpuHostOutcome::StartedAgain);
        assert!(!host.again.as_ref().unwrap().preferences.decodes_videos);
        assert!(matches!(gone(&mut host, &told), GpuHostOutcome::Failed(_)));

        // One that had it open went for something else.
        let (mut host, told, _viz) = launched_detached();
        for on in [true, false] {
            let _ = host.on_event(GpuHostEvent::DecodesVideos(on));
        }
        assert!(matches!(gone(&mut host, &told), GpuHostOutcome::Failed(_)));
    }

    /// WebGL's as well, and that alone: videos are still decoded.
    #[test]
    fn a_gpu_process_that_went_as_it_opened_webgl_is_started_again_without() {
        let both = GpuPreferences {
            decodes_videos: true,
            webgl: WebGlDrivers::Gpu,
            ..Default::default()
        };
        let (mut host, told, _viz) = launched_detached();
        host.again.as_mut().unwrap().preferences = both;
        for event in [
            GpuHostEvent::DecodesVideos(true),
            GpuHostEvent::DecodesVideos(false),
            GpuHostEvent::OpensWebGl(true),
        ] {
            assert_eq!(host.on_event(event), GpuHostOutcome::Nothing);
        }
        assert_eq!(gone(&mut host, &told), GpuHostOutcome::StartedAgain);
        let without = GpuPreferences {
            webgl: WebGlDrivers::Off,
            ..both
        };
        assert_eq!(host.again.as_ref().unwrap().preferences, without);
        assert!(matches!(gone(&mut host, &told), GpuHostOutcome::Failed(_)));

        // It may be opened only when a page draws.
        let (mut host, told, _viz) = launched_detached();
        host.again.as_mut().unwrap().preferences = both;
        let _ = host.on_event(GpuHostEvent::GpuInfo(GpuInfo::default()));
        let _ = host.on_event(GpuHostEvent::OpensWebGl(true));
        assert_eq!(gone(&mut host, &told), GpuHostOutcome::StartedAgain);
        assert_eq!(host.again.as_ref().unwrap().preferences, without);

        // One that had it open, and ran, went for something else.
        let (mut host, told, _viz) = launched_detached();
        host.again.as_mut().unwrap().preferences = both;
        for on in [true, false] {
            let _ = host.on_event(GpuHostEvent::OpensWebGl(on));
        }
        let _ = host.on_event(GpuHostEvent::GpuInfo(GpuInfo::default()));
        assert_eq!(gone(&mut host, &told), GpuHostOutcome::StartedAgain);
        assert_eq!(host.again.as_ref().unwrap().preferences, both);
    }

    /// Viz failing is the last a GPU process's channel says: what comes
    /// after, Viz's or a sink client's, and the channel's end are said
    /// nothing of.
    #[test]
    fn viz_failing_is_the_last_a_gpu_process_says() {
        let (mut host, told, _viz) = launched_detached();
        let (to_client, client_told) = crossbeam_channel::unbounded();
        let sink = FrameSinkId {
            client_id: 1,
            sink_id: 1,
        };
        if let Some(Running::Detached(Some(channel))) = &host.running {
            channel.clients.insert(
                sink,
                protocol::viz::FrameSinkClient::new(move |msg| drop(to_client.send(msg))),
            );
        }
        let to_client = |host: &mut GpuHost| {
            from_gpu(
                host,
                to_browser::CLIENT,
                &ToClient {
                    frame_sink_id: sink,
                    msg: protocol::viz::CompositorFrameSinkClientMsg::ContextLost,
                },
            );
        };
        to_client(&mut host);
        assert_eq!(client_told.try_iter().count(), 1);
        from_gpu(
            &mut host,
            to_browser::HOST,
            &VizHostMsg::GpuFailed(gpu_text("no device")),
        );
        from_gpu(
            &mut host,
            to_browser::HOST,
            &VizHostMsg::GpuInfo(GpuInfo::default()),
        );
        to_client(&mut host);
        host.deliver_gpu_process_gone();
        let said: Vec<_> = told.try_iter().collect();
        assert!(
            matches!(said.as_slice(), [VizHostMsg::GpuFailed(error)] if error.as_str() == "no device"),
            "{said:?}"
        );
        assert_eq!(client_told.try_iter().count(), 0);
    }

    /// What stands in for the window's: what it was told, by which GPU
    /// process.
    #[derive(Default)]
    struct Shown {
        connected: base::AtomicSequenceNumber<u64>,
        said: std::sync::Mutex<Vec<(u64, String)>>,
        refuses: std::sync::atomic::AtomicBool,
        handed_over: std::sync::atomic::AtomicBool,
        closed: std::sync::atomic::AtomicBool,
    }

    impl GpuPresentation for Shown {
        fn connect(&self, _: Box<dyn Fn(BufferId) + Send + Sync>) -> Result<GpuConnected, String> {
            Ok(GpuConnected {
                generation: self.connected.get_next() + 1,
                surfaces: None,
            })
        }

        fn take(&self, generation: u64, msg: PresentationMsg) -> Result<(), String> {
            if self.refuses.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("refused".to_owned());
            }
            self.said
                .lock()
                .unwrap()
                .push((generation, format!("{msg:?}")));
            Ok(())
        }

        fn hand_over(&self) {
            assert!(!self.closed(), "closed before it was handed over");
            self.handed_over
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }

        fn close(&self) {
            self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl Shown {
        fn said(&self) -> Vec<(u64, String)> {
            std::mem::take(&mut *self.said.lock().unwrap())
        }

        fn handed_over(&self) -> bool {
            self.handed_over.load(std::sync::atomic::Ordering::SeqCst)
        }

        fn closed(&self) -> bool {
            self.closed.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    /// What a GPU process says of the window's buffers goes to what shows
    /// them, with its number: each started again is another. One it can't
    /// show is the GPU process's bad message, and one after Viz failed is
    /// nothing. Shut down, what shows them is closed.
    #[test]
    fn a_gpu_processs_buffers_are_shown_as_its_own() {
        let shown = Arc::new(Shown::default());
        let (mut host, told, _viz) =
            launched_detached_with(None, Some(Arc::clone(&shown) as Arc<dyn GpuPresentation>));
        from_gpu(
            &mut host,
            to_browser::PRESENTATION,
            &PresentationMsg::Present(BufferId(1)),
        );
        from_gpu(
            &mut host,
            to_browser::PRESENTATION,
            &PresentationMsg::DestroyBuffer(BufferId(1)),
        );
        assert_eq!(
            shown.said(),
            [
                (1, "Present(BufferId(1))".to_owned()),
                (1, "DestroyBuffer(BufferId(1))".to_owned())
            ]
        );
        // Started again: the next.
        let _ = host.on_event(GpuHostEvent::GpuInfo(GpuInfo::default()));
        assert_eq!(gone(&mut host, &told), GpuHostOutcome::StartedAgain);
        from_gpu(
            &mut host,
            to_browser::PRESENTATION,
            &PresentationMsg::Present(BufferId(2)),
        );
        assert_eq!(shown.said(), [(2, "Present(BufferId(2))".to_owned())]);
        // One it can't show ends it.
        shown
            .refuses
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let mut payload = Vec::new();
        codec::encode(
            &PresentationMsg::Present(BufferId(3)),
            &mut NoRegions,
            &mut payload,
        )
        .unwrap();
        assert_eq!(
            host.deliver_from_gpu_process(to_browser::PRESENTATION, &payload),
            Some(Err(BadMessage::Rejected))
        );
        assert!(matches!(told.try_recv(), Ok(VizHostMsg::GpuFailed(_))));
        assert!(!shown.closed());
        host.shutdown();
        assert!(shown.closed());

        // After Viz failed, nothing is shown.
        let shown = Arc::new(Shown::default());
        let (mut host, _told, _viz) =
            launched_detached_with(None, Some(Arc::clone(&shown) as Arc<dyn GpuPresentation>));
        from_gpu(
            &mut host,
            to_browser::HOST,
            &VizHostMsg::GpuFailed(gpu_text("no device")),
        );
        from_gpu(
            &mut host,
            to_browser::PRESENTATION,
            &PresentationMsg::Present(BufferId(1)),
        );
        assert!(shown.said().is_empty());
        drop(host);
        assert!(shown.closed());

        // Where nothing shows them, a GPU process has none to say of.
        let (mut host, _told, _viz) = launched_detached();
        assert_eq!(
            host.deliver_from_gpu_process(to_browser::PRESENTATION, &payload),
            Some(Err(BadMessage::Rejected))
        );
    }

    /// Falling back, what showed the GPU process's drawing is told before
    /// Viz in this process is made, which may draw into what it shows, and
    /// closed only as Viz ends.
    #[test]
    fn falling_back_hands_over_what_showed_the_gpu_processs_drawing() {
        let shown = Arc::new(Shown::default());
        let (fall_back, _after, _outputs) = falling_back();
        let seen = Arc::clone(&shown);
        let fall_back: GpuFallBack = Box::new(move |output| {
            assert!(seen.handed_over(), "Viz is made before");
            fall_back(output)
        });
        let (mut host, told, _viz) = launched_detached_with(
            Some(fall_back),
            Some(Arc::clone(&shown) as Arc<dyn GpuPresentation>),
        );
        assert!(!shown.handed_over());
        assert_eq!(gone(&mut host, &told), GpuHostOutcome::FellBack);
        assert!(!shown.closed());
        host.shutdown();
        assert!(shown.closed());
    }

    /// The output Viz is told of is what a GPU process started again
    /// draws into: its size and scale, and the background.
    #[test]
    fn a_gpu_process_started_again_draws_into_the_output_as_it_is() {
        let (mut host, _told, viz) = launched_detached();
        let background = Color::rgba(1, 2, 3, 255);
        if let Some(again) = &mut host.again {
            again.output = GpuOutput::Window {
                size: Size::new(1, 1),
                scale: 1.0,
                background: Color::rgba(0, 0, 0, 255),
                readback: true,
                dmabuf: None,
            };
        }
        host.resize_output(Size::new(30, 20), 2.0).unwrap();
        host.set_background_color(background).unwrap();
        assert!(matches!(
            viz.try_iter().collect::<Vec<_>>().as_slice(),
            [
                VizMsg::Display(DisplayMsg::Resize(..)),
                VizMsg::Display(DisplayMsg::SetBackgroundColor(_)),
            ]
        ));
        assert_eq!(
            host.again.as_ref().map(|again| again.output.clone()),
            Some(GpuOutput::Window {
                size: Size::new(30, 20),
                scale: 2.0,
                background,
                readback: true,
                dmabuf: None,
            })
        );
    }

    /// Where the GPU process draws the window is where it last said.
    #[test]
    fn the_window_is_drawn_where_viz_last_said() {
        let mut host = GpuHost::new(crossbeam_channel::unbounded().0);
        assert_eq!(host.ca_layer_params(), None);
        for id in [3, 4] {
            assert_eq!(
                host.on_event(GpuHostEvent::CaLayerParams(CaContextId(id))),
                GpuHostOutcome::Nothing
            );
            assert_eq!(host.ca_layer_params(), Some(CaContextId(id)));
        }
    }
}
