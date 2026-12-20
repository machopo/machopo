//! The browser's side of Viz on the UI thread, for what isn't a tab's:
//! starting and ending Viz, the copies it asks Viz for, and the GPU Viz
//! draws with.

use std::collections::HashMap;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use base::SequenceNumber;
use ipc::codec::{self, NoRegions};
use ipc::core::channel::Gone;
use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Handler, Received};
use ipc::platform::Channel;
use protocol::control_channel::{ChannelLink, SendError, send_over};
use protocol::gpu_channel::{self, GpuInit, GpuOutput, ToClient, to_browser, to_gpu};
use protocol::viz::{
    CaContextId, CopyOutputRequestId, CopyOutputResult, DisplayMsg, FrameSinkClients, GpuInfo,
    VizHostMsg, VizInit, VizMsg, VizSender, gpu_text,
};

use serde::de::DeserializeOwned;

use crate::child_process_launcher::{self, ChildProcess};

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
    /// start (this executable again, as the GPU process), drawing into
    /// `output`: its messages are serialized, and what it sends is read on
    /// the browser's IO thread, as a renderer's is. `vsync`, if there is
    /// one, is the display's, which stays here with the window: its ticks
    /// go to the GPU process from the thread they tick on, as Viz there
    /// starts and stops them ([`GpuHostEvent::NeedsVSync`]). A source that
    /// can't forward them (a timer), or none, and Viz ticks itself.
    Process {
        start: Box<dyn FnOnce() -> ChildProcess + Send>,
        output: GpuOutput,
        vsync: Option<Box<dyn viz::VSyncSource>>,
    },
    /// A GPU process with nothing at the other end, for tests and fuzzing:
    /// what the browser sends Viz goes to `sent`, for the caller to read
    /// (or nobody), and the GPU process's messages are whatever the caller
    /// hands in ([`GpuHost::deliver_from_gpu_process`]), each taken before
    /// the call returns by the same object that reads a GPU process's
    /// channel on the browser's IO thread.
    Detached {
        sent: crossbeam_channel::Sender<VizMsg>,
    },
}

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
    /// Viz has no GPU device that draws, or its process has gone:
    /// machopo is to end.
    GpuFailed(String),
    /// The GPU Viz draws with now.
    GpuInfo(GpuInfo),
    /// Where a GPU process draws the window's output, for the embedder to
    /// show in the window ([`GpuHost::ca_layer_params`]).
    CaLayerParams(CaContextId),
    /// Whether Viz in a GPU process wants the display's ticks the host
    /// forwards it: the display's VSync is started or stopped so.
    NeedsVSync(bool),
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
    copy_requests: HashMap<CopyOutputRequestId, CopyOutputCallback>,
    next_copy_request: SequenceNumber<u64>,
    gpu_info: Option<GpuInfo>,
    ca_layer_params: Option<CaContextId>,
    /// The display whose ticks go to the GPU process, till Viz is shut
    /// down.
    vsync: Option<Box<dyn viz::VSyncSource>>,
}

impl GpuHost {
    /// Asks Viz by `viz`, a Viz it didn't start.
    pub fn new(viz: impl Into<VizSender>) -> Self {
        Self {
            viz: viz.into(),
            running: None,
            copy_requests: HashMap::new(),
            next_copy_request: SequenceNumber::starting_at(1),
            gpu_info: None,
            ca_layer_params: None,
            vsync: None,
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
        let (viz, running, vsync) = match launcher {
            GpuLauncher::InProcess {
                make_renderer,
                vsync,
            } => {
                // Viz's queue, as Chromium's mojo pipes to it are: what
                // the browser sends it has no limit but the browser's own.
                let (viz, from_browser) = crossbeam_channel::unbounded();
                let thread = viz::spawn_viz_compositor_thread_with_vsync(
                    from_browser,
                    init,
                    client,
                    vsync,
                    make_renderer,
                )?;
                (VizSender::from(viz), Running::Thread(thread), None)
            }
            GpuLauncher::Process {
                start,
                output,
                vsync,
            } => {
                let LaunchedGpuProcess {
                    viz,
                    child,
                    link,
                    vsync,
                } = launch_gpu_process(start(), init, output, vsync, client)?;
                (viz, Running::Process { child, link }, vsync)
            }
            GpuLauncher::Detached { sent } => (
                VizSender::from(sent),
                Running::Detached(Some(GpuChannelHost {
                    host: Some(client),
                    clients: FrameSinkClients::default(),
                })),
                None,
            ),
        };
        let mut host = Self::new(viz);
        host.running = Some(running);
        host.vsync = vsync;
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

    /// Ends the Viz it started, if it still runs, and is back once Viz has
    /// ended (what it drew is finished, its GPU device let go), or, in a
    /// process that doesn't end in time, is killed; the copies still
    /// waiting get none.
    pub fn shutdown(&mut self) {
        match self.running.take() {
            Some(Running::Thread(viz_thread)) => {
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
            Some(Running::Process { child, link }) => {
                link.close();
                end_gpu_process(child, Some(crate::shutdown::LIMIT));
            }
            Some(Running::Detached(_)) | None => {}
        }
        self.viz_gone();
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
    /// aren't as many as its size says is no copy. Viz's failure is
    /// returned, for the embedder to end machopo as closing it does; a GPU
    /// process is ended there and then, whatever it was doing (it has
    /// gone, or sent what it can't have, or draws nothing more).
    #[must_use]
    pub fn on_event(&mut self, event: GpuHostEvent) -> Option<String> {
        match event {
            GpuHostEvent::CopyOutputResult(request, copy) => {
                if let Some(callback) = self.copy_requests.remove(&request) {
                    callback(copy.filter(holds_together));
                }
                None
            }
            GpuHostEvent::GpuFailed(error) => {
                if let Some(running) = self
                    .running
                    .take_if(|running| !matches!(running, Running::Thread(_)))
                {
                    if let Running::Process { child, link } = running {
                        link.close();
                        end_gpu_process(child, None);
                    }
                    self.viz_gone();
                }
                Some(error)
            }
            GpuHostEvent::GpuInfo(info) => {
                self.gpu_info = Some(info);
                None
            }
            GpuHostEvent::CaLayerParams(context) => {
                self.ca_layer_params = Some(context);
                None
            }
            // Without a display whose ticks go to it, Viz ticks itself, and
            // what it says of them is nothing to do.
            GpuHostEvent::NeedsVSync(on) => {
                if let Some(vsync) = &mut self.vsync {
                    vsync.set_active(on);
                }
                None
            }
        }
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

/// Starts the GPU process `process` (Chromium's `GpuProcessHost::Init`
/// and `LaunchGpuProcess`): its channel's first message is what Viz
/// starts with, and drawing into `output`; what the process sends is read
/// on the browser's IO thread, Viz's own messages to `client`, a sink's
/// client's to the client's end the browser kept. `vsync`'s ticks go to
/// it, if they can be forwarded.
fn launch_gpu_process(
    process: ChildProcess,
    init: VizInit,
    output: GpuOutput,
    vsync: Option<Box<dyn viz::VSyncSource>>,
    client: viz::FrameSinkManagerClient,
) -> std::io::Result<LaunchedGpuProcess> {
    let io = crate::render_process_host::io_thread()
        .ok_or_else(|| std::io::Error::other("the browser has no IO thread"))?;
    let (child, channel) = child_process_launcher::launch(process)?;
    let (link, endpoint) = endpoint::endpoint(channel, gpu_channel::config(true));
    let clients = FrameSinkClients::default();
    let viz = VizSender::over(link.clone(), clients.clone());
    // Paused till Viz asks for its ticks, which it can't before it has
    // heard they come.
    let vsync = vsync.and_then(|mut vsync| {
        vsync
            .forward_ticks(forward_to(viz.clone()))
            .then_some(vsync)
    });
    let init = GpuInit {
        viz: init,
        output,
        forwarded_vsync: vsync.is_some(),
    };
    if send_over(&link, to_gpu::INIT, &init).is_err() {
        link.close();
        end_gpu_process(child, None);
        return Err(std::io::Error::other(
            "the GPU process can't be told how to start",
        ));
    }
    io.serve(
        endpoint,
        GpuChannelHost {
            host: Some(client),
            clients,
        },
    );
    Ok(LaunchedGpuProcess {
        viz,
        child,
        link,
        vsync,
    })
}

/// A GPU process started: the way to its Viz, the process, this end of
/// its channel, and the display whose ticks go to it, if any.
struct LaunchedGpuProcess {
    viz: VizSender,
    child: ipc::platform::Child,
    link: ChannelLink,
    vsync: Option<Box<dyn viz::VSyncSource>>,
}

/// Each tick of the browser's display, to Viz in the GPU process by `viz`,
/// at its time on the clock every process reads alike: taken till the GPU
/// process has gone.
fn forward_to(viz: VizSender) -> viz::ForwardTicks {
    Box::new(move |tick: viz::VSyncTick| {
        let tick = on_the_shared_clock(tick, Instant::now(), ipc::TimeTicks::now());
        !matches!(viz.send_vsync(tick), Err(SendError::Gone))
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
    let ago = now.saturating_duration_since(tick.timestamp);
    gpu_channel::VSyncTick {
        at: now_ticks.checked_sub(ago).unwrap_or(now_ticks),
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
    tracing::info!(
        pid = child.id(),
        ?status,
        killed = !exited,
        "the GPU process ended"
    );
}

/// The browser's IO thread's side of the GPU process's channel
/// (Chromium's `GpuHostImpl` and `HostFrameSinkManager` as the
/// `FrameSinkManagerClient` they are, and the clients' remotes): Viz's
/// messages to the browser go to its client, a sink's client's to the
/// client's end the browser kept for it. What the GPU process sends is
/// read here and checked, and its channel's end ends machopo as Viz's
/// failure does.
struct GpuChannelHost {
    /// None once the channel is over.
    host: Option<viz::FrameSinkManagerClient>,
    clients: FrameSinkClients,
}

impl GpuChannelHost {
    /// What the GPU process sent to `destination`, read from `payload` as
    /// the type the destination takes. An error is a bad message.
    fn take(&mut self, destination: u32, payload: &mut impl Payload) -> Result<(), BadMessage> {
        let _span = trace_event::trace_event!("GpuChannelHost::OnMessage");
        match destination {
            to_browser::HOST => {
                let msg = payload.decode::<VizHostMsg>()?;
                if let Some(host) = &self.host {
                    host(msg);
                }
            }
            to_browser::CLIENT => {
                let ToClient { frame_sink_id, msg } = payload.decode::<ToClient>()?;
                // A sink invalidated as Viz told its client: the client
                // has gone with it.
                if !self.clients.send(frame_sink_id, msg) {
                    tracing::debug!(?frame_sink_id, "Viz told a sink with no client");
                }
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
        let why = match gone {
            // The browser closed it: Viz is shut down.
            Gone::Closed => return,
            Gone::PeerClosed => "the GPU process has gone",
            Gone::BadMessage(_) => "the GPU process sent a bad message",
            Gone::QueueFull => "the GPU process isn't reading what the browser sends it",
        };
        tracing::warn!(?gone, "{why}");
        // Said once, as Viz's failure is: machopo ends.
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
        assert_eq!(answer(&mut host, b), None);
        assert_eq!(answer(&mut host, b), None);
        assert_eq!(answer(&mut host, CopyOutputRequestId(u64::MAX)), None);
        assert_eq!(*answers.borrow(), [("b", Some(copy(1, 2, 8)))]);
        assert_eq!(host.on_event(GpuHostEvent::CopyOutputResult(a, None)), None);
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
                None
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
            assert_eq!(host.on_event(GpuHostEvent::GpuInfo(info.clone())), None);
            assert_eq!(host.gpu_info(), Some(&info));
        }
        assert_eq!(
            host.on_event(GpuHostEvent::GpuFailed("lost".into()))
                .as_deref(),
            Some("lost")
        );
    }

    /// A tick of the display goes to the GPU process as long before the
    /// shared clock's now as it was before this process's; one stamped
    /// after the clock was read is now. Its interval is the display's.
    #[test]
    fn a_ticks_time_goes_on_the_clock_every_process_reads() {
        let (now, now_ticks) = (Instant::now(), ipc::TimeTicks::now());
        let interval = Duration::from_micros(8_333);
        let tick = |timestamp| viz::VSyncTick {
            timestamp,
            interval,
        };
        let ago = Duration::from_millis(3);
        let sent = on_the_shared_clock(tick(now - ago), now, now_ticks);
        assert_eq!(sent.at, now_ticks.checked_sub(ago).unwrap());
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
            assert_eq!(host.on_event(GpuHostEvent::NeedsVSync(on)), None);
        }
    }

    /// Where the GPU process draws the window is where it last said.
    #[test]
    fn the_window_is_drawn_where_viz_last_said() {
        let mut host = GpuHost::new(crossbeam_channel::unbounded().0);
        assert_eq!(host.ca_layer_params(), None);
        for id in [3, 4] {
            assert_eq!(
                host.on_event(GpuHostEvent::CaLayerParams(CaContextId(id))),
                None
            );
            assert_eq!(host.ca_layer_params(), Some(CaContextId(id)));
        }
    }
}
