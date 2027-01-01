//! Viz in a process of its own, the GPU process (Chromium's `VizMainImpl`,
//! with the `GpuServiceImpl` and `FrameSinkManagerImpl` it starts): the
//! process's one IO thread reads the channel to the browser and each
//! renderer process's channel (`protocol::frame_sink_channel`), and posts
//! what comes to Viz's queue; Viz's threads are the same as in the
//! browser's process, and send the browser and the sinks' clients what
//! they tell them by the channels themselves.
//!
//! What the browser sends is trusted here. What a renderer sends is not:
//! the IO thread checks it can be right as it reads it, as the browser's
//! does with Viz threads of its own, and Viz checks the rest by what the
//! browser let the process do (`SinkGrants`). What a renderer got wrong
//! is told the browser, which ends it. A process that enters its sandbox
//! late reads no renderer's channel before it has entered it.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Instant;

use base::memory::{self, Part};
use crossbeam_channel::{Receiver, SendError, Sender};
use ipc::core::channel::Gone;
use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Endpoint, Handler, IoLoop, Link, LoopHandle, Platform, Received};
use ipc::platform::Channel;
use protocol::frame_sink_channel;
use protocol::gpu_channel::{
    self, BufferId, BufferReleased, GpuDebug, GpuInit, GpuOutput, GpuRasterDrivers,
    RendererChannel, ToClient, ToGpu, to_browser, to_gpu,
};
use protocol::gpu_raster::{
    GpuRasterClient, GpuRasterMsg, InvalidGpuRasterMsg, PictureForWebGl, ToGpuRaster,
};
use protocol::memory_instrumentation::MemoryDumpRequest;
use protocol::message_name::Named;
use protocol::video_decoder::ToVideoDecoder;
#[cfg(target_os = "macos")]
use protocol::viz::CaContextId;
use protocol::viz::{
    ChildProcessId, DisplayMsg, FrameSinkBadMessage, FrameSinkClient, FrameSinkId, HeldForRaster,
    SinkGrant, ToSink, VizHostMsg, VizMsg,
};
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use protocol::webgl::ToWebGl;
use serde::Serialize;

use crate::gpu_watchdog::{GpuWatchdog, Watchdog, WatchedThread};
use crate::thread::{FrameSinkManagerClient, VizThreadsWatched};
use crate::video_decoders::{
    AllVideoDecoders, ClientVideoDecoders, PastRoom, PictureDecoderFactories,
};
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use crate::webgl::{ClientWebGl, WebGl};
use crate::webgl_images::WebGlImages;
use crate::{
    DirectRenderer, GpuSharedImages, SoftwareVSyncSource, VSyncSource, VSyncTick, WgpuRenderer,
};

/// How many of the browser's display's ticks wait for Viz: as many as the
/// display link keeps for Viz in the browser's process. Viz takes only
/// the latest; one that comes when they are full is dropped.
const FORWARDED_TICKS: usize = 4;

/// What hears that the browser's compositor let go of buffer `id` of the
/// window's: whether Viz is to draw again, a frame not drawn for want of
/// a buffer since.
pub type OnBufferReleased = Box<dyn Fn(u32) -> bool + Send>;

/// When the GPU process enters its sandbox, as the program that runs Viz
/// in it says (Chromium's `GpuSandboxHelper`, which `GpuInit` has start
/// the sandbox).
pub enum GpuSandbox {
    /// Before Viz runs (first thing in the process), or not at all.
    BeforeViz,
    /// On `CrGpuMain`, once it has made Viz's device and its window's
    /// presenter, and opened the driver that decodes videos (Linux's is another
    /// than what draws), before Viz draws: what loading a driver does that the
    /// sandbox wouldn't let it (open its files and devices, start its
    /// threads) is done by then. The renderers' channels are held unread
    /// until it has entered, not just till the device is made, so every byte
    /// a renderer sends is read in the sandbox.
    OnceDeviceMade(BeforeDevice),
}

/// What `CrGpuMain` calls before it makes Viz's device: what the thread
/// has to have to load the driver (on Windows, the token the process's
/// first thread started with). What it returns is called there too, once
/// the device is made.
pub type BeforeDevice = Box<dyn FnOnce() -> EnterSandbox + Send>;

/// Enters the sandbox, every thread of the process, or ends the process.
/// An error is why Viz isn't to draw with the device made: it fails as it
/// starts, in no sandbox and with no renderer's channel read. Dropped
/// without being called (no device could be made), the thread gives back
/// what [`BeforeDevice`] gave it.
pub type EnterSandbox = Box<dyn FnOnce(&MadeDevice) -> Result<(), String>>;

/// The device `CrGpuMain` made before the sandbox was entered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MadeDevice {
    /// Viz draws on the CPU, as no GPU was found: in a sandbox its driver
    /// may be there and not have been let load.
    pub no_gpu: bool,
}

/// How a GPU process ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuExit {
    /// Viz ended as its channel did: the browser closed it, or went.
    Ended,
    /// It could not start: no IO thread, or no Viz thread.
    NotStarted,
}

/// The IO thread's side of the channel to the browser: what the browser
/// says Viz starts with, then each message to Viz, and the renderers'
/// channels.
struct GpuChannel<P: Platform> {
    /// What decodes the renderers' videos: not by the hardware once the browser
    /// says that nothing is to be.
    video_decoders: AllVideoDecoders,
    /// What draws the renderers' WebGL.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    webgl: Option<Arc<WebGl>>,
    /// Where the first message goes, kept after it came: let go of as the
    /// channel is over, it tells whoever waits there that the browser has
    /// gone.
    init: Option<Sender<GpuInit>>,
    /// The first message came: another is a bad one.
    initialized: bool,
    /// Viz's queue; none once the channel is over.
    viz: Option<Sender<VizMsg>>,
    link: Link<P>,
    /// What serves the renderers' channels, once they are to be read.
    renderer_channels: Arc<HeldChannels<P>>,
    /// Each renderer process's channel, till the browser lets go of the
    /// process.
    renderers: HashMap<ChildProcessId, Renderer<P>>,
    /// Where the browser's display's ticks go (`to_gpu::VSYNC`), as Viz
    /// takes a display link's: not by its queue, but by a source of its
    /// VSync's own.
    vsync: Option<Sender<VSyncTick>>,
    /// Where the window's buffers the browser gives back go
    /// (`to_gpu::PRESENTATION`): only a window drawn into buffers the
    /// browser shows has them.
    released: Option<OnBufferReleased>,
}

/// Ends this process abnormally, as a crash does (`chrome://gpucrash`'s
/// `GpuServiceImpl::Crash`): nothing is unwound or flushed.
fn crash() -> ! {
    // Linux hands a process that aborts to whatever takes its core dumps
    // first, and the process isn't over (its channel isn't closed) until
    // that is done with its memory: half a minute and more on a machine
    // that pipes them to a collector. A crash asked for has nothing in it
    // to look at. If it can't be, the process still ends, only later.
    #[cfg(target_os = "linux")]
    if let Err(error) =
        rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)
    {
        tracing::warn!(%error, "the crash can't skip the core dump");
    }
    // Windows' error reporting takes a process that aborts the same way, and
    // may send what it had to Microsoft before the process is over (50
    // seconds, once). This one ends at once, with the status of one that
    // aborted (STATUS_STACK_BUFFER_OVERRUN, `__fastfail`'s).
    #[cfg(windows)]
    ipc::platform::terminate_current_process_immediately(0xC000_0409_u32.cast_signed());
    #[cfg(not(windows))]
    std::process::abort()
}

/// A renderer process's channel, as the IO thread keeps it.
struct Renderer<P: Platform> {
    link: Link<P>,
    /// How many of what the browser lets it do Viz has been given
    /// ([`SinkGrant::is_numbered`]).
    granted: u64,
}

impl<P: Platform> Handler<P> for GpuChannel<P> {
    fn message(&mut self, mut message: Received<'_, P>) -> Result<(), BadMessage> {
        match message.destination() {
            to_gpu::INIT => {
                // Once: Viz starts with what it was told first.
                if std::mem::replace(&mut self.initialized, true) {
                    return Err(BadMessage::Rejected);
                }
                let init = self.init.as_ref().ok_or(BadMessage::Rejected)?;
                let first = message.decode::<GpuInit>()?;
                if !first.preferences.decodes_videos {
                    tracing::debug!("the GPU decodes no videos, as the browser says");
                    self.video_decoders.hardware = None;
                }
                if init.send(first).is_err() {
                    tracing::debug!("the GPU process ended before Viz started");
                }
            }
            to_gpu::VIZ => {
                let msg = message.decode::<ToGpu>()?;
                let _span = trace_event::trace_event!("GpuChannel::OnMessage");
                if let ToGpu::AnswersWebGl(ask, there_may_be) = msg {
                    // Not Viz's thread's to hear: what asked is this one's.
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    if let Some(webgl) = &self.webgl {
                        webgl.answered(ask, there_may_be);
                    }
                    return Ok(());
                }
                let granted = match &msg {
                    ToGpu::Grant(process, grant) => Some((*process, *grant)),
                    _ => None,
                };
                let msg =
                    msg.into_viz_msg(
                        |frame_sink_id, process| match self.renderers.get(&process) {
                            Some(renderer) => {
                                client_of_renderer(renderer.link.clone(), frame_sink_id)
                            }
                            None => client_over(self.link.clone(), frame_sink_id),
                        },
                    );
                self.to_viz(msg);
                if let Some((process, grant)) = granted {
                    self.granted(process, grant);
                }
            }
            to_gpu::RENDERER => {
                let RendererChannel { process, end } = message.decode::<RendererChannel<P>>()?;
                let (link, endpoint) = end
                    .into_endpoint(frame_sink_channel::config(true))
                    .ok_or(BadMessage::Rejected)?;
                self.connect(process, link, endpoint);
            }
            to_gpu::VSYNC => {
                let tick = message.decode::<gpu_channel::VSyncTick>()?;
                let tick = tick_here(tick, Instant::now(), ipc::TimeTicks::now());
                // Full, Viz has the latest few still; gone, Viz isn't
                // taken by the display's ticks (it ticks itself) or has
                // ended.
                if let Some(vsync) = &self.vsync
                    && vsync.try_send(tick).is_err()
                {
                    tracing::trace!("a tick of the browser's display Viz doesn't take");
                }
            }
            to_gpu::PRESENTATION => {
                let BufferReleased(BufferId(id)) = message.decode()?;
                let released = self.released.as_ref().ok_or(BadMessage::Rejected)?;
                if released(id) {
                    self.to_viz(VizMsg::Display(DisplayMsg::ForceRedraw));
                }
            }
            to_gpu::DEBUG => match message.decode::<GpuDebug>()? {
                GpuDebug::Crash => {
                    tracing::warn!("the GPU process crashes, as the browser asked");
                    crash();
                }
                // As Chromium's `GpuServiceImpl::Hang`, which posts it to
                // the GPU main thread from here.
                GpuDebug::Hang => self.to_viz(VizMsg::Display(DisplayMsg::Hang)),
            },
            to_gpu::MEMORY => {
                let link = self.link.clone();
                message
                    .decode::<MemoryDumpRequest>()?
                    .answer(move |answer| {
                        send_on(
                            &link,
                            to_browser::MEMORY,
                            &answer,
                            "what memory is used for after the channel to the browser",
                        );
                    });
            }
            _ => return Err(BadMessage::Rejected),
        }
        Ok(())
    }

    fn gone(&mut self, gone: Gone) {
        // No browser: nothing to draw for. Whoever waits for the first
        // message, or for the browser to go, hears it has; Viz, if it runs,
        // is told to end (which the process doesn't wait for,
        // `run_gpu_process`).
        tracing::debug!(?gone, "the channel to the browser is over");
        self.init = None;
        if let Some(viz) = self.viz.take()
            && viz.send(VizMsg::Display(DisplayMsg::Shutdown)).is_err()
        {
            tracing::debug!("Viz had ended before its channel");
        }
    }
}

impl<P: Platform> GpuChannel<P> {
    fn to_viz(&self, msg: VizMsg) {
        // Viz gone: the process is ending.
        if let Some(viz) = &self.viz
            && viz.send(msg).is_err()
        {
            tracing::debug!("a message for Viz after it ended");
        }
    }

    /// `process`'s channel came: what comes by it goes to Viz as the
    /// process's, and its sinks' clients are told by it.
    fn connect(&mut self, process: ChildProcessId, link: Link<P>, endpoint: Endpoint<P>) {
        let Some(viz) = self.viz.clone() else {
            // Viz has ended: the channel goes, and the renderer hears it.
            return;
        };
        // Viz can tell it what it tells its sinks from now on; what it
        // sends is read once the process may read it.
        let (to_decoders_client, to_reader) = (link.clone(), link.clone());
        let video_decoders = ClientVideoDecoders::new(
            process,
            self.video_decoders.clone(),
            move |msg| {
                send_on(
                    &to_decoders_client,
                    frame_sink_channel::to_renderer::VIDEO_DECODER,
                    &msg,
                    "what a renderer's decoder says after its channel",
                );
            },
            move |samples| {
                send_on(
                    &to_reader,
                    frame_sink_channel::to_renderer::PICTURE_SAMPLES,
                    &samples,
                    "a picture that a renderer reads after its channel",
                );
            },
        );
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let webgl = {
            let (to_contexts_client, to_browser) = (link.clone(), self.link.clone());
            ClientWebGl::new(
                process,
                self.webgl.clone(),
                move |msg| {
                    send_on(
                        &to_contexts_client,
                        frame_sink_channel::to_renderer::WEBGL,
                        &msg,
                        "what a renderer's WebGL says after its channel",
                    );
                },
                move || tell_bad(&to_browser, process, FrameSinkBadMessage::WebGl),
            )
        };
        let (to_raster_client, to_canvas_reader) = (link.clone(), link.clone());
        let raster_client = GpuRasterClient::new(
            move |msg| {
                send_on(
                    &to_raster_client,
                    frame_sink_channel::to_renderer::GPU_RASTER,
                    &msg,
                    "whether a renderer's tiles are drawn on the GPU after its channel",
                );
            },
            move |rows| {
                send_on(
                    &to_canvas_reader,
                    frame_sink_channel::to_renderer::CANVAS_ROWS,
                    &rows,
                    "what a renderer reads of a canvas after its channel",
                );
            },
        );
        self.to_viz(VizMsg::GpuRasterClient(process, Some(raster_client)));
        self.renderer_channels.serve(
            endpoint,
            FromRenderer {
                process,
                viz,
                browser: self.link.clone(),
                video_decoders,
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                webgl,
                refused: None,
            },
        );
        let renderer = Renderer { link, granted: 0 };
        if self.renderers.insert(process, renderer).is_some() {
            tracing::warn!(?process, "a renderer process's second channel");
        }
    }

    /// Viz was given `grant` for `process`: the renderer is told how many
    /// it has, after the grant is on Viz's queue, so what it sends once it
    /// hears comes to Viz after the grant. Once the browser has let go of
    /// the process it grants nothing more.
    fn granted(&mut self, process: ChildProcessId, grant: SinkGrant) {
        if grant == SinkGrant::HostGone {
            self.renderers.remove(&process);
            return;
        }
        if !grant.is_numbered() {
            return;
        }
        let Some(renderer) = self.renderers.get_mut(&process) else {
            return;
        };
        // One a grant: never near the end of a `u64`.
        renderer.granted = renderer.granted.saturating_add(1);
        send_on(
            &renderer.link,
            frame_sink_channel::to_renderer::GRANTED,
            &renderer.granted,
            "the number of grants after the renderer's channel",
        );
    }
}

/// Sends `msg` on `link`: one that isn't sent is `what`, logged. Each is a
/// message to someone who is gone (the channel is over) or this end's own
/// mistake (which the channel logs as it refuses it); nothing waits for
/// it.
fn send_on<P: Platform, T: Serialize + ?Sized>(
    link: &Link<P>,
    destination: u32,
    msg: &T,
    what: &'static str,
) {
    if let Err(error) = link.send(destination, msg) {
        tracing::debug!(?error, what);
    }
}

/// Tells the browser, by the channel to it, what `process` got wrong: it ends it.
fn tell_bad<P: Platform>(browser: &Link<P>, process: ChildProcessId, bad: FrameSinkBadMessage) {
    tracing::warn!(?process, ?bad, "a renderer's channel to Viz refused");
    send_on(
        browser,
        to_browser::HOST,
        &VizHostMsg::BadMessage(process, bad),
        "a renderer's bad message after the channel to the browser",
    );
}

/// A sink's client as the GPU process has it, when the browser keeps its
/// end: what Viz tells it goes to the browser, with the sink's number.
fn client_over<P: Platform>(link: Link<P>, frame_sink_id: FrameSinkId) -> FrameSinkClient {
    FrameSinkClient::new(move |msg| {
        send_on(
            &link,
            to_browser::CLIENT,
            &ToClient { frame_sink_id, msg },
            "a sink's client's message after the channel",
        );
    })
}

/// A sink's client of a renderer process's with a channel to the GPU
/// process: what Viz tells it goes by that channel, with the sink's
/// number.
fn client_of_renderer<P: Platform>(link: Link<P>, frame_sink_id: FrameSinkId) -> FrameSinkClient {
    FrameSinkClient::new(move |msg| {
        // A renderer's frame has its sends in the trace once, as when Viz
        // is the browser's threads (the browser's `CompositorSender`). Not
        // in `client_over`: what goes by the browser is counted as the
        // browser passes it on.
        let _span = trace_event::trace_event!("Send", message = %Named(&msg));
        send_on(
            &link,
            frame_sink_channel::to_renderer::CLIENT,
            &ToClient { frame_sink_id, msg },
            "a renderer's sink's client's message after its channel",
        );
    })
}

/// The IO thread's side of a renderer process's channel: what it sends
/// its sinks is checked can be right as it is read (as the browser's IO
/// thread does with Viz threads of the browser's) and goes on to Viz as
/// the process's, which checks it by what the browser let the process do.
/// What it got wrong here, and its not reading what Viz tells it, the
/// browser is told; the channel is then over.
struct FromRenderer<P: Platform> {
    process: ChildProcessId,
    viz: Sender<VizMsg>,
    /// The channel to the browser, to tell it what the process got wrong.
    browser: Link<P>,
    /// Those that the process has here, which go with the channel.
    video_decoders: ClientVideoDecoders,
    /// As those.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    webgl: ClientWebGl,
    /// What the message the channel was ended for got wrong, if it was
    /// read.
    refused: Option<FrameSinkBadMessage>,
}

impl<P: Platform> Handler<P> for FromRenderer<P> {
    fn message(&mut self, mut message: Received<'_, P>) -> Result<(), BadMessage> {
        // What the browser's IO thread spent on a renderer's frames with
        // Viz threads of its own is spent here.
        let _span = trace_event::trace_event!("FrameSinkChannel::OnMessage");
        let msg = match message.destination() {
            frame_sink_channel::to_gpu::FRAME_SINK => {
                let ToSink { frame_sink_id, msg } = message.decode::<ToSink>()?;
                let _span = trace_event::trace_event!("Receive", message = %Named(&msg));
                if let Err(invalid) = msg.check(true) {
                    self.refused = Some(FrameSinkBadMessage::Invalid(invalid));
                    return Err(BadMessage::Rejected);
                }
                VizMsg::FrameSinkFrom(self.process, frame_sink_id, msg)
            }
            frame_sink_channel::to_gpu::ACK_RETIRED => {
                VizMsg::RetiredAckFrom(self.process, message.decode::<u64>()?)
            }
            frame_sink_channel::to_gpu::GPU_RASTER => {
                let to_raster = message.decode::<ToGpuRaster>()?;
                if let Err(InvalidGpuRasterMsg) = to_raster.check() {
                    self.refused = Some(FrameSinkBadMessage::GpuRaster);
                    return Err(BadMessage::Rejected);
                }
                let held = match &to_raster.msg {
                    GpuRasterMsg::Draw(batch) => self.video_decoders.hold(&batch.videos),
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    GpuRasterMsg::ForWebGl(PictureForWebGl { picture, .. }) => {
                        let give = self.webgl.canvas(*picture);
                        HeldForRaster(vec![give.map(|give| Arc::new(give) as _)])
                    }
                    _ => HeldForRaster::default(),
                };
                VizMsg::GpuRasterFrom(self.process, to_raster, held)
            }
            // Past Viz, whose threads have no part in it.
            frame_sink_channel::to_gpu::VIDEO_DECODER => {
                let msg = message.decode::<ToVideoDecoder>()?;
                return self.video_decoders.received(msg).map_err(|PastRoom| {
                    self.refused = Some(FrameSinkBadMessage::VideoDecoder);
                    BadMessage::Rejected
                });
            }
            // Nor in this.
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            frame_sink_channel::to_gpu::WEBGL => {
                let msg = message.decode::<ToWebGl>()?;
                return self.webgl.received(msg).map_err(|PastRoom| {
                    self.refused = Some(FrameSinkBadMessage::WebGl);
                    BadMessage::Rejected
                });
            }
            _ => return Err(BadMessage::Rejected),
        };
        if self.viz.send(msg).is_err() {
            tracing::debug!("a renderer's message for Viz after it ended");
        }
        Ok(())
    }

    fn gone(&mut self, gone: Gone) {
        tracing::debug!(?gone, process = ?self.process, "a renderer's channel is over");
        // After the last of its messages, on the same way.
        let over = [
            VizMsg::GpuRasterClient(self.process, None),
            VizMsg::Grant(self.process, SinkGrant::ChannelGone),
        ];
        for msg in over {
            if self.viz.send(msg).is_err() {
                tracing::debug!("a renderer's channel over after Viz ended");
            }
        }
        let bad = match gone {
            Gone::BadMessage(_) => {
                Some(self.refused.take().unwrap_or(FrameSinkBadMessage::Channel))
            }
            Gone::QueueFull => Some(FrameSinkBadMessage::NotReading),
            // The renderer ended, or the GPU process is ending.
            Gone::PeerClosed | Gone::Closed => None,
        };
        if let Some(bad) = bad {
            tell_bad(&self.browser, self.process, bad);
        }
    }
}

/// Where what comes by the GPU process's channel to the browser goes that
/// isn't for Viz's queue: each none where there is no such thing.
#[derive(Default)]
pub struct BesideViz {
    /// The first message, which says how Viz starts. Let go of as the channel
    /// is over.
    pub init: Option<Sender<GpuInit>>,
    /// The browser's display's ticks.
    pub vsync: Option<Sender<VSyncTick>>,
    /// The window's buffers that the browser gives back.
    pub released: Option<OnBufferReleased>,
    /// What decodes the renderers' videos here: not by the hardware if the first
    /// message says that nothing is to be.
    pub video_decoders: AllVideoDecoders,
    /// What draws the renderers' WebGL here.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub webgl: Option<Arc<WebGl>>,
}

/// Serves the GPU process's end of its channel to the browser (`link`'s,
/// read by `endpoint`) on `io`, the process's IO thread, as
/// [`run_gpu_process`] does: what is for Viz goes to `viz`, Viz's queue, a
/// renderer process's checked can be right as it is read, and the rest as
/// `beside` says. The renderers' channels the browser gives it
/// are held unread until what this returns is opened. On a platform of
/// their own, a test or a fuzzer is the browser, the renderers and Viz
/// around it.
pub fn serve_gpu_channel<P: Platform>(
    io: &LoopHandle<P>,
    endpoint: Endpoint<P>,
    link: Link<P>,
    viz: Sender<VizMsg>,
    beside: BesideViz,
) -> RendererChannels<P> {
    let BesideViz {
        init,
        vsync,
        released,
        video_decoders,
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        webgl,
    } = beside;
    let held = Arc::new(HeldChannels {
        io: io.clone(),
        channels: Mutex::new(Some(Vec::new())),
    });
    io.serve(
        endpoint,
        GpuChannel {
            init,
            initialized: false,
            viz: Some(viz),
            link,
            renderer_channels: Arc::clone(&held),
            renderers: HashMap::new(),
            vsync,
            released,
            video_decoders,
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            webgl,
        },
    );
    RendererChannels(held)
}

/// The renderers' channels the GPU process's IO thread is given, held
/// unread until [`open`](Self::open)ed, then each read as it comes: what a
/// renderer sends is read only once the process is as it will be while
/// it reads it, with its device, without which a video's decoder would be
/// refused, and in its sandbox, where it enters one late
/// ([`GpuSandbox::OnceDeviceMade`]).
pub struct RendererChannels<P: Platform>(Arc<HeldChannels<P>>);

impl<P: Platform> RendererChannels<P> {
    /// Has the channels held read, and every one given from now on as it
    /// comes.
    pub fn open(&self) {
        let held = self
            .0
            .channels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        for (endpoint, handler) in held.into_iter().flatten() {
            self.0.io.serve(endpoint, handler);
        }
    }

    /// How many channels are held unread.
    pub fn held(&self) -> usize {
        self.0
            .channels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map_or(0, Vec::len)
    }
}

/// What `CrGpuMain` does before it makes Viz's device and the window's
/// presenter, and what that returns, called there once they are made and
/// before Viz draws, as `sandbox` says: enters the sandbox, if it is to
/// then, and has the renderers' channels read. Whether a lost device may be
/// made again in this process: not in a sandbox entered so late, where the
/// driver can no longer read what it makes one with.
fn around_device<P: Platform>(
    sandbox: GpuSandbox,
    renderer_channels: RendererChannels<P>,
) -> Box<dyn FnOnce() -> OnceDeviceMade + Send> {
    match sandbox {
        GpuSandbox::BeforeViz => Box::new(move || {
            Box::new(move |_| {
                renderer_channels.open();
                Ok(true)
            })
        }),
        GpuSandbox::OnceDeviceMade(before) => Box::new(move || {
            let enter = before();
            Box::new(move |made| {
                enter(made)?;
                renderer_channels.open();
                Ok(false)
            })
        }),
    }
}

/// What [`around_device`] has `CrGpuMain` do once the device is made.
type OnceDeviceMade = Box<dyn FnOnce(&MadeDevice) -> Result<bool, String>>;

/// What [`RendererChannels`] shares with the IO thread: given a channel
/// there, opened on another thread (`CrGpuMain`, once in the sandbox).
/// The lock is taken once a renderer process and once to open, never on
/// a frame's way; the IO thread can't be asked to open it itself, being
/// in its loop.
struct HeldChannels<P: Platform> {
    io: LoopHandle<P>,
    /// The channels not read yet; none once they are read as they come.
    channels: Mutex<Option<Vec<HeldChannel<P>>>>,
}

/// A renderer's channel not read yet, and what is to read it.
type HeldChannel<P> = (Endpoint<P>, FromRenderer<P>);

impl<P: Platform> HeldChannels<P> {
    fn serve(&self, endpoint: Endpoint<P>, handler: FromRenderer<P>) {
        let mut channels = self.channels.lock().unwrap_or_else(PoisonError::into_inner);
        match &mut *channels {
            Some(held) => held.push((endpoint, handler)),
            None => {
                drop(channels);
                self.io.serve(endpoint, handler);
            }
        }
    }
}

/// A tick of the browser's display, on this process's clock: as long ago
/// as the clock every process reads (`now_ticks`, read with `now`) says
/// it was. The interval is a display's, whatever the browser said.
fn tick_here(tick: gpu_channel::VSyncTick, now: Instant, now_ticks: ipc::TimeTicks) -> VSyncTick {
    let here = |at| {
        let ago = now_ticks.saturating_since(at);
        now.checked_sub(ago).unwrap_or(now)
    };
    VSyncTick {
        timestamp: here(tick.at),
        refresh: here(tick.refresh),
        interval: viz_platform::clamp_vsync_interval(tick.interval),
    }
}

/// A browser's window, as the GPU process draws it (`GpuOutput::Window`).
#[expect(dead_code, reason = "what another platform's windows need")]
struct WindowOutput {
    /// What is put on Viz's device.
    images: Arc<GpuSharedImages>,
    size: gfx::Size,
    scale: f32,
    background: gfx::Color,
    readback: bool,
    /// What the window's compositor takes buffers as, on Linux.
    dmabuf: Option<Box<gpu_channel::DmabufTarget>>,
    /// What the window shows of this process, on Windows.
    surfaces: Option<gpu_channel::CompositionSurfaces>,
    /// Whether Viz's ticks are a display's, not a timer's.
    display_ticks: bool,
    /// What Viz tells the browser.
    host: FrameSinkManagerClient,
    /// The window's buffers, on Linux: what the browser is told of them,
    /// and what it gives back.
    #[cfg(target_os = "linux")]
    buffers: (
        Box<dyn Fn(viz_platform::linux::BufferEvent) + Send>,
        viz_platform::linux::BufferReleases,
    ),
    /// Tells the browser there is a frame in `surfaces`, on Windows.
    #[cfg(windows)]
    first_frame: Box<dyn FnOnce() + Send>,
}

/// What Viz draws a browser's window with in the GPU process
/// (`GpuOutput::Window`; Chromium's `ImageTransportSurfaceOverlayMac`): on
/// `CrGpuMain`, a layer in a context of this process's, whose number the
/// browser hears (`VizHostMsg::CaLayerParams`) to show it in the window.
#[cfg(target_os = "macos")]
fn window_renderer(window: WindowOutput) -> Result<WgpuRenderer, String> {
    let presenter = viz_platform::macos::RemoteLayerPresenter::new(
        &crate::gpu_context::instance(),
        window.size,
        window.scale,
        window.background,
        window.readback,
    )?;
    (window.host)(VizHostMsg::CaLayerParams(CaContextId(
        presenter.context_id(),
    )));
    WgpuRenderer::with_presenter(Box::new(presenter), window.images)
}

/// What Viz draws a browser's Wayland window with in the GPU process
/// (`GpuOutput::Window`; Chromium's `GbmSurfacelessWayland`): on
/// `CrGpuMain`, buffers shared with the browser, which shows them as it
/// is told (`to_browser::PRESENTATION`). The window's backdrop is the
/// browser's.
#[cfg(target_os = "linux")]
fn window_renderer(window: WindowOutput) -> Result<WgpuRenderer, String> {
    let target = window
        .dmabuf
        .ok_or("the browser said nothing of the window's buffers")?;
    let compositor = viz_platform::linux::CompositorFormats {
        pci_bus_id: target.device.map(|device| device.to_string()),
        modifiers: target.modifiers.as_slice().to_vec(),
    };
    let (send, releases) = window.buffers;
    let presenter = viz_platform::linux::DmabufPresenter::new(
        window.size,
        window.scale,
        window.readback,
        compositor,
        send,
        releases,
    );
    WgpuRenderer::with_presenter(Box::new(presenter), window.images)
}

/// The message that tells the browser of a buffer of the window's.
#[cfg(target_os = "linux")]
fn presentation_msg(
    event: viz_platform::linux::BufferEvent,
) -> Option<gpu_channel::PresentationMsg> {
    use gpu_channel::{BufferPlane, DmabufBuffer, PresentationMsg};
    use viz_platform::linux::BufferEvent;
    Some(match event {
        BufferEvent::Created {
            id,
            dmabuf,
            size,
            modifier,
            planes,
        } => {
            let planes = planes
                .into_iter()
                .map(|plane| BufferPlane {
                    offset: plane.offset,
                    stride: plane.stride,
                })
                .collect();
            PresentationMsg::CreateBuffer(DmabufBuffer {
                id: BufferId(id),
                dmabuf: dmabuf.into(),
                size,
                modifier,
                // No more than Vulkan's memory planes, 4.
                planes: protocol::BoundedVec::try_new(planes).ok()?,
            })
        }
        BufferEvent::Present(id) => PresentationMsg::Present(BufferId(id)),
        BufferEvent::Destroyed(id) => PresentationMsg::DestroyBuffer(BufferId(id)),
    })
}

/// What Viz draws a browser's window with in the GPU process on Windows
/// (`GpuOutput::Window`; Chromium's `DCompPresenter`): on `CrGpuMain`, swap
/// chains on the composition surfaces the browser gave this process, whose
/// window's tree shows them once it hears there is a frame in them
/// (`PresentationMsg::FirstFrame`).
#[cfg(windows)]
fn window_renderer(window: WindowOutput) -> Result<WgpuRenderer, String> {
    let surfaces = window
        .surfaces
        .ok_or("the browser gave nothing of the window's to draw into")?;
    let presenter = viz_platform::windows::WindowsDCompPresenter::new(
        viz_platform::windows::WindowSurfaces {
            content: surfaces.content.into(),
            backdrop: surfaces.backdrop.into(),
        },
        &crate::gpu_context::instance(),
        window.size,
        window.scale,
        window.background,
        window.readback,
        window.display_ticks,
        Some(window.first_frame),
    )?;
    WgpuRenderer::with_presenter(Box::new(presenter), window.images)
}

/// Elsewhere a window's output stays in the browser's process: a browser
/// that asks for it here is told Viz can't draw.
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn window_renderer(_: WindowOutput) -> Result<WgpuRenderer, String> {
    Err("a GPU process draws no browser's window on this platform".to_owned())
}

/// What [`run_gpu_process`] stops waiting at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Over {
    /// Viz's threads are over: by themselves (Viz couldn't draw, or
    /// panicked), or as told once the browser had gone.
    Viz,
    /// The browser has gone, Viz left as it is.
    BrowserGone,
}

/// Waits for Viz's threads (`viz`) to be over or the browser to go
/// (`browser`, where its first message came, let go of), whichever is
/// first. A thread of its own joins Viz's, as a join can't be waited on
/// with a channel; if none can start, Viz alone is waited for.
fn viz_over_or_browser_gone<T>(viz: JoinHandle<()>, browser: &Receiver<T>) -> Over {
    let (to_joiner, joined) = crossbeam_channel::bounded::<JoinHandle<()>>(1);
    let (over, viz_over) = crossbeam_channel::bounded::<Infallible>(0);
    let joiner = std::thread::Builder::new()
        .name("VizJoiner".into())
        .spawn(move || {
            // Viz that panicked is over all the same.
            if let Ok(viz) = joined.recv() {
                drop(viz.join());
            }
            drop(over);
        });
    if joiner.is_err() {
        drop(viz.join());
        return Over::Viz;
    }
    if let Err(SendError(viz)) = to_joiner.send(viz) {
        drop(viz.join());
        return Over::Viz;
    }
    crossbeam_channel::select! {
        recv(viz_over) -> _ => Over::Viz,
        recv(browser) -> _ => Over::BrowserGone,
    }
}

/// Runs Viz in this process until its channel is over: `channel` is the
/// process's end of the channel to its browser
/// (`ipc::platform::inherited`), Viz's threads watched as `watchdog`
/// says, the sandbox entered as `sandbox` says. What `picture_decoders`
/// make, if anything, decodes the renderers' videos: not the hardware if the
/// browser says that it isn't to. Returns on the thread it
/// was called on, once Viz's threads are over, or its browser has gone,
/// whichever is first, and the IO thread is over. Viz isn't waited for
/// once the browser has gone: nothing it draws is seen, and it may be
/// waiting for the GPU, which, shared with whatever else draws, may take
/// longer than the browser waits for the process to end (Chromium's GPU
/// process ends at once as its channel to the browser errs,
/// `VizMainImpl::ExitProcess`). The process, ending, takes it with it.
pub fn run_gpu_process(
    channel: Channel,
    watchdog: Watchdog,
    sandbox: GpuSandbox,
    picture_decoders: PictureDecoderFactories,
) -> GpuExit {
    let (link, endpoint) = endpoint::endpoint(channel, gpu_channel::config(false));
    let Some((io, io_handle)) = IoLoop::new() else {
        return GpuExit::NotStarted;
    };
    // Viz's queue, as in the browser's process: what comes is the
    // browser's, and the renderers' checked as it was read, and is read as
    // it comes.
    let (to_viz, from_browser) = crossbeam_channel::unbounded();
    // The one first message.
    let (init, first) = crossbeam_channel::bounded(1);
    let (ticks, forwarded) = crossbeam_channel::bounded(FORWARDED_TICKS);
    // What the browser gives back of the window's buffers goes from the IO
    // thread to the presenter on `CrGpuMain`.
    #[cfg(target_os = "linux")]
    let (releaser, releases) = viz_platform::linux::buffer_releases();
    #[cfg(target_os = "linux")]
    let released: Option<OnBufferReleased> = Some(Box::new(move |id| releaser.released(id)));
    #[cfg(not(target_os = "linux"))]
    let released = None;
    // What the decoders leave is on the device that Viz draws with.
    let images = GpuSharedImages::new();
    let to_browser = link.clone();
    let all_video_decoders = AllVideoDecoders::new(&images, picture_decoders, move |decodes| {
        send_on(
            &to_browser,
            to_browser::HOST,
            &VizHostMsg::DecodesVideos(decodes),
            "whether videos are decoded after the channel",
        );
    });
    let watched = || match watchdog {
        Watchdog::On { .. } => WatchedThread::watched(),
        Watchdog::Off => WatchedThread::default(),
    };
    // What WebGL draws for Viz's thread.
    let promised = Arc::<WebGlImages>::default();
    // It is here till the process ends, and ANGLE with it.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    let (webgl, webgl_watched) = {
        let to_browser = link.clone();
        let webgl_watched = watched();
        let tell_browser = move |msg| {
            send_on(
                &to_browser,
                to_browser::HOST,
                &msg,
                "what WebGL tells the browser after the channel",
            );
        };
        let webgl = WebGl::new(
            Arc::clone(&images),
            Arc::clone(&promised),
            webgl_watched.clone(),
            tell_browser,
        );
        (webgl, webgl_watched)
    };
    let renderer_channels = serve_gpu_channel(
        &io_handle,
        endpoint,
        link.clone(),
        to_viz,
        BesideViz {
            init: Some(init),
            vsync: Some(ticks),
            released,
            video_decoders: all_video_decoders.clone(),
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            webgl: Some(Arc::clone(&webgl)),
        },
    );
    let before_device = around_device(sandbox, renderer_channels);
    // Chromium's `Chrome_ChildIOThread`.
    let Ok(io_thread) = std::thread::Builder::new()
        .name("Chrome_ChildIOThread".into())
        .spawn(move || {
            let _part = memory::part(Part::Ipc);
            io.run()
        })
    else {
        return GpuExit::NotStarted;
    };
    tracing::info!("the GPU process has its channel");
    // From now, as Chromium's from `GpuInit::InitializeAndStartSandbox`
    // on: Viz's threads are watched from their start.
    let watched = VizThreadsWatched {
        viz: watched(),
        gpu_main: watched(),
    };
    let watching = match watchdog {
        Watchdog::On { timeout } => {
            let threads = vec![
                ("VizCompositorThread", watched.viz.clone()),
                ("CrGpuMain", watched.gpu_main.clone()),
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                (crate::webgl::THREAD, webgl_watched),
            ];
            match GpuWatchdog::start(timeout, threads, move |thread| {
                crate::gpu_watchdog::hung(thread, timeout)
            }) {
                Ok(watching) => Some(watching),
                Err(error) => {
                    tracing::warn!(%error, "the GPU process has no watchdog: its thread didn't start");
                    None
                }
            }
        }
        Watchdog::Off => {
            tracing::info!("the GPU process has no watchdog, as its switch says");
            None
        }
    };
    let exit = match first.recv() {
        Ok(GpuInit {
            viz,
            output,
            surfaces,
            forwarded_vsync,
            // The IO thread heeded them, too, before it read any renderer's channel.
            preferences,
        }) => {
            // The others have no driver.
            let video_decoders = all_video_decoders
                .hardware
                .filter(|_| preferences.decodes_videos);
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            let webgl = Arc::clone(&webgl);
            type Make = Box<dyn FnOnce() -> Result<WgpuRenderer, String> + Send>;
            let make_renderer = move |make: Make| {
                let once_made = before_device();
                let mut renderer = make()?;
                // At once, for the shaders to be there as the first page is.
                renderer.open_gpu_raster(preferences.gpu_raster);
                if let Some(video_decoders) = &video_decoders {
                    video_decoders.open_driver();
                }
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                webgl.open_beside(video_decoders.as_deref(), preferences.webgl);
                let made = MadeDevice {
                    no_gpu: renderer.found_no_gpu(),
                };
                if !once_made(&made)? {
                    renderer.make_no_device_again();
                }
                // A test's, which looks at what is drawn: no frame is begun before
                // this is over, so the first page's tiles are drawn here, too.
                if preferences.gpu_raster == GpuRasterDrivers::Any
                    && let Some(compiling) = renderer.compiling()
                {
                    let Err(_over) = compiling.recv();
                }
                Ok(renderer)
            };
            let host_link = link.clone();
            let host: FrameSinkManagerClient = Arc::new(move |msg: VizHostMsg| {
                send_on(
                    &host_link,
                    to_browser::HOST,
                    &msg,
                    "Viz's message to the browser after the channel",
                );
            });
            // There is no display here: a window's is the browser's, which
            // starts and stops its ticks as Viz says. With none to forward
            // (no window, or none whose display ticks), Viz's own
            // `BeginFrame`s, at 60 Hz.
            let vsync: Box<dyn VSyncSource> = if forwarded_vsync {
                let told = Arc::clone(&host);
                Box::new(viz_platform::ForwardedVSyncSource::new(
                    forwarded,
                    Box::new(move |on| told(VizHostMsg::NeedsVSync(on))),
                ))
            } else {
                Box::new(SoftwareVSyncSource::default_60hz())
            };
            tracing::info!(forwarded_vsync, "Viz's VSync");
            let started = match output {
                GpuOutput::Offscreen(size) => crate::spawn_viz_compositor_thread_watched(
                    from_browser,
                    viz,
                    host,
                    vsync,
                    watched,
                    promised,
                    move || make_renderer(Box::new(move || WgpuRenderer::offscreen(size, images))),
                ),
                GpuOutput::Window {
                    size,
                    scale,
                    background,
                    readback,
                    dmabuf,
                } => {
                    #[cfg(target_os = "linux")]
                    let buffers = {
                        let to_browser = link.clone();
                        let send = move |event| {
                            if let Some(msg) = presentation_msg(event) {
                                send_on(
                                    &to_browser,
                                    to_browser::PRESENTATION,
                                    &msg,
                                    "a buffer of the window's after the channel",
                                );
                            }
                        };
                        let send: Box<dyn Fn(viz_platform::linux::BufferEvent) + Send> =
                            Box::new(send);
                        (send, releases)
                    };
                    #[cfg(windows)]
                    let first_frame = {
                        let to_browser = link.clone();
                        Box::new(move || {
                            send_on(
                                &to_browser,
                                to_browser::PRESENTATION,
                                &gpu_channel::PresentationMsg::FirstFrame,
                                "the window's first frame after the channel",
                            );
                        })
                    };
                    let window = WindowOutput {
                        images,
                        size,
                        scale,
                        background,
                        readback,
                        dmabuf,
                        surfaces,
                        display_ticks: forwarded_vsync,
                        host: Arc::clone(&host),
                        #[cfg(target_os = "linux")]
                        buffers,
                        #[cfg(windows)]
                        first_frame,
                    };
                    crate::spawn_viz_compositor_thread_watched(
                        from_browser,
                        viz,
                        host,
                        vsync,
                        watched,
                        promised,
                        move || make_renderer(Box::new(move || window_renderer(window))),
                    )
                }
            };
            match started {
                Ok(viz_thread) => {
                    tracing::info!("Viz has started in the GPU process");
                    if viz_over_or_browser_gone(viz_thread, &first) == Over::BrowserGone {
                        tracing::debug!("the browser has gone: the GPU process ends");
                    }
                    GpuExit::Ended
                }
                Err(_) => GpuExit::NotStarted,
            }
        }
        // The browser went before it said how to start.
        Err(crossbeam_channel::RecvError) => GpuExit::Ended,
    };
    // Nothing left to watch.
    drop(watching);
    // Viz is over: the browser hears it by the channel.
    link.close();
    io_handle.stop();
    drop(io_thread.join());
    exit
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;
    use std::time::Duration;

    use crossbeam_channel::{Receiver, unbounded};
    use ipc::core::channel::{MAX_QUEUED_BYTES, waiting_len};
    use ipc::local::{self, Local};
    use protocol::gpu_raster::{
        CanvasRead, CanvasRows, DrawnOver, GpuRasterClientMsg, GpuRasterMsg, LentVideo,
        RasterRecorder,
    };
    use protocol::video_decoder::{
        DecodedBy, FromVideoDecoder, VideoCodec, VideoDecoderClientMsg, VideoDecoderConfig,
        VideoDecoderMsg,
    };
    use protocol::viz::{
        BeginFrameArgs, CompositorFrame, CompositorFrameSinkClientMsg, CompositorFrameSinkMsg,
        InvalidFrameSinkMsg, LocalSurfaceId, VideoDecoderId,
    };

    use protocol::BoundedBigBuffer;
    use protocol::webgl::{
        Answer, CanvasConversion, CanvasForWebGl, FromWebGl, ToWebGl, WebGlClientMsg,
        WebGlContextId, WebGlMsg, WebGlVersion,
    };

    use super::*;
    use crate::video_decoders::tests::NoDriver;
    use crate::wgpu_renderer::drawing_tests;

    /// Longer than anything here takes on a machine as busy as it gets.
    const TIMEOUT: Duration = Duration::from_secs(30);

    const PROCESS: ChildProcessId = ChildProcessId(7);

    const SINK: FrameSinkId = FrameSinkId {
        client_id: 7,
        sink_id: 1,
    };

    /// What an end that stands in for the browser, or for a renderer,
    /// hears from the GPU process.
    #[derive(Debug, PartialEq)]
    enum Heard {
        Host(VizHostMsg),
        Client(ToClient),
        Granted(u64),
        VideoDecoder(FromVideoDecoder),
        WebGl(FromWebGl),
        GpuRaster(GpuRasterClientMsg),
        CanvasRows(CanvasRows),
    }

    struct Hears {
        renderer: bool,
        told: Sender<Heard>,
    }

    impl Handler<Local> for Hears {
        fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
            let heard = match (self.renderer, message.destination()) {
                (false, to_browser::HOST) => Heard::Host(message.decode()?),
                (false, to_browser::CLIENT) | (true, frame_sink_channel::to_renderer::CLIENT) => {
                    Heard::Client(message.decode()?)
                }
                (true, frame_sink_channel::to_renderer::GRANTED) => {
                    Heard::Granted(message.decode()?)
                }
                (true, frame_sink_channel::to_renderer::VIDEO_DECODER) => {
                    Heard::VideoDecoder(message.decode()?)
                }
                (true, frame_sink_channel::to_renderer::WEBGL) => Heard::WebGl(message.decode()?),
                (true, frame_sink_channel::to_renderer::GPU_RASTER) => {
                    Heard::GpuRaster(message.decode()?)
                }
                (true, frame_sink_channel::to_renderer::CANVAS_ROWS) => {
                    Heard::CanvasRows(message.decode()?)
                }
                _ => return Err(BadMessage::Rejected),
            };
            drop(self.told.send(heard));
            Ok(())
        }

        fn gone(&mut self, _: Gone) {}
    }

    /// The GPU process's IO thread, as a browser's end and Viz's queue
    /// see it.
    struct Gpu {
        browser: Link<Local>,
        /// What the browser hears.
        heard: Receiver<Heard>,
        viz: Receiver<VizMsg>,
        io: LoopHandle<Local>,
    }

    /// As the process ends its own: the thread would keep what it serves, and
    /// with a renderer's decoders the device, which another test loses.
    impl Drop for Gpu {
        fn drop(&mut self) {
            self.io.stop();
        }
    }

    impl Gpu {
        fn new() -> Self {
            Self::serving(BesideViz::default())
        }

        fn serving(beside: BesideViz) -> Self {
            let (gpu, renderer_channels) = Self::holding(beside);
            renderer_channels.open();
            gpu
        }

        /// One whose renderers' channels are held unread until what comes
        /// with it is opened.
        fn holding(beside: BesideViz) -> (Self, RendererChannels<Local>) {
            let (io, handle) = IoLoop::<Local>::new().unwrap();
            std::thread::spawn(move || io.run());
            let (browser_end, gpu_end) = local::pair(None);
            let (browser, browser_endpoint) =
                endpoint::endpoint(browser_end, gpu_channel::config(true));
            let (link, gpu_endpoint) = endpoint::endpoint(gpu_end, gpu_channel::config(false));
            let (to_viz, viz) = unbounded();
            let (told, heard) = unbounded();
            let renderer_channels = serve_gpu_channel(&handle, gpu_endpoint, link, to_viz, beside);
            handle.serve(
                browser_endpoint,
                Hears {
                    renderer: false,
                    told,
                },
            );
            let gpu = Self {
                browser,
                heard,
                viz,
                io: handle,
            };
            (gpu, renderer_channels)
        }

        /// A channel between `process` and the GPU process, made by the
        /// browser, which gives each its end; the renderer's end is served,
        /// what it hears going to the receiver, if it reads (`reads`), and
        /// is otherwise left unread, `room` bytes of it at most.
        fn renderer(
            &self,
            process: ChildProcessId,
            reads: bool,
            room: Option<usize>,
        ) -> (Link<Local>, Receiver<Heard>) {
            let renderer = local::Child::new(&self.io, room);
            let ends = renderer
                .host()
                .direct_channel(&self.browser, frame_sink_channel::REGIONS)
                .unwrap();
            self.browser
                .send(
                    to_gpu::RENDERER,
                    &RendererChannel {
                        process,
                        end: ends.reader,
                    },
                )
                .unwrap();
            let (link, endpoint) = renderer
                .given(ends.writer)
                .unwrap()
                .into_endpoint(frame_sink_channel::config(false))
                .unwrap();
            let (told, heard) = unbounded();
            if reads {
                self.io.serve(
                    endpoint,
                    Hears {
                        renderer: true,
                        told,
                    },
                );
            } else {
                std::mem::forget(endpoint);
            }
            (link, heard)
        }

        fn to_viz(&self, msg: ToGpu) {
            self.browser.send(to_gpu::VIZ, &msg).unwrap();
        }

        /// The next but for who hears whether the GPU draws tiles, which
        /// comes with a renderer's channel, and as it is over.
        fn next_for_viz(&self) -> VizMsg {
            loop {
                match next(&self.viz) {
                    VizMsg::GpuRasterClient(..) => {}
                    msg => return msg,
                }
            }
        }

        /// The next sink registered, its client.
        fn registered(&self, sink: FrameSinkId, process: ChildProcessId) -> FrameSinkClient {
            self.to_viz(ToGpu::RegisterFrameSinkId(sink, process));
            match self.next_for_viz() {
                VizMsg::RegisterFrameSinkId(registered, of, client)
                    if registered == sink && of == process =>
                {
                    client
                }
                msg => panic!("not the sink registered: {msg:?}"),
            }
        }
    }

    fn next<T>(heard: &Receiver<T>) -> T {
        heard.recv_timeout(TIMEOUT).expect("heard in time")
    }

    /// A browser's first message, that `decodes_videos` or doesn't.
    fn init_that(decodes_videos: bool) -> GpuInit {
        GpuInit {
            viz: protocol::viz::VizInit {
                root_frame_sink: SINK,
                shared_image_limits: protocol::viz::SharedImageLimits::default(),
            },
            output: GpuOutput::Offscreen(gfx::Size::new(8, 8)),
            surfaces: None,
            forwarded_vsync: false,
            preferences: gpu_channel::GpuPreferences {
                decodes_videos,
                ..Default::default()
            },
        }
    }

    fn begin_frame(sequence: u64) -> CompositorFrameSinkClientMsg {
        // The same each time: what comes of them is compared with them.
        static SEEN_AT: LazyLock<ipc::TimeTicks> = LazyLock::new(ipc::TimeTicks::now);
        CompositorFrameSinkClientMsg::OnBeginFrame(BeginFrameArgs {
            sequence,
            frame_time: 0.0,
            interval_ms: 16.0,
            seen_at: *SEEN_AT,
        })
    }

    /// The browser's first message, which says how Viz starts, goes once to
    /// whoever waits for it, which is then left waiting while the browser
    /// is there: another first message is a bad one, the channel is over,
    /// and the wait with it.
    #[test]
    fn the_first_message_comes_once_and_then_the_browsers_going() {
        let (init, first) = unbounded();
        let (gpu, renderer_channels) = Gpu::holding(BesideViz {
            init: Some(init),
            ..BesideViz::default()
        });
        renderer_channels.open();
        let gpu_init = init_that(true);
        gpu.browser.send(to_gpu::INIT, &gpu_init).unwrap();
        let came = first.recv_timeout(TIMEOUT).unwrap();
        assert_eq!(
            (came.viz, came.output),
            (gpu_init.viz, gpu_init.output.clone())
        );
        assert_eq!(
            first.recv_timeout(Duration::from_millis(50)).unwrap_err(),
            crossbeam_channel::RecvTimeoutError::Timeout
        );
        gpu.browser.send(to_gpu::INIT, &gpu_init).unwrap();
        assert_eq!(
            first.recv_timeout(TIMEOUT).unwrap_err(),
            crossbeam_channel::RecvTimeoutError::Disconnected
        );
    }

    /// The GPU process waits for Viz till its browser goes, and no longer:
    /// Viz that doesn't end (here, it waits for what never comes; in the
    /// process, for the GPU) isn't waited for then. Viz over first is.
    #[test]
    fn the_gpu_process_waits_for_viz_till_its_browser_goes() {
        let (unstick, stuck) = crossbeam_channel::bounded::<()>(0);
        // Nothing is sent: the end goes.
        let viz = std::thread::spawn(move || assert!(stuck.recv().is_err()));
        let (browser, first) = crossbeam_channel::bounded::<()>(1);
        let (waited_tx, waited) = crossbeam_channel::bounded(1);
        let waiting = std::thread::spawn(move || {
            waited_tx
                .send(viz_over_or_browser_gone(viz, &first))
                .unwrap();
        });
        // Not before the browser goes: Viz runs still.
        assert!(waited.recv_timeout(Duration::from_millis(100)).is_err());
        drop(browser);
        assert_eq!(waited.recv_timeout(TIMEOUT), Ok(Over::BrowserGone));
        waiting.join().unwrap();
        drop(unstick);

        let (_browser, first) = crossbeam_channel::bounded::<()>(1);
        let viz = std::thread::spawn(|| {});
        assert_eq!(viz_over_or_browser_gone(viz, &first), Over::Viz);
    }

    /// What a renderer sends its sinks goes to Viz as its process's, its
    /// ack too, and once its channel is over Viz is told so, after them;
    /// a renderer that ended has done nothing wrong.
    #[test]
    fn a_renderer_s_messages_go_to_viz_as_its_process_s() {
        let gpu = Gpu::new();
        let (renderer, _heard) = gpu.renderer(PROCESS, true, None);
        let to_sink = ToSink {
            frame_sink_id: SINK,
            msg: CompositorFrameSinkMsg::SetNeedsBeginFrame(true),
        };
        renderer
            .send(frame_sink_channel::to_gpu::FRAME_SINK, &to_sink)
            .unwrap();
        renderer
            .send(frame_sink_channel::to_gpu::ACK_RETIRED, &3_u64)
            .unwrap();
        assert!(matches!(
            gpu.next_for_viz(),
            VizMsg::FrameSinkFrom(
                PROCESS,
                SINK,
                CompositorFrameSinkMsg::SetNeedsBeginFrame(true)
            )
        ));
        assert!(matches!(
            gpu.next_for_viz(),
            VizMsg::RetiredAckFrom(PROCESS, 3)
        ));
        renderer.close();
        assert!(matches!(
            gpu.next_for_viz(),
            VizMsg::Grant(PROCESS, SinkGrant::ChannelGone)
        ));
        // The browser hears nothing of it: what it hears next is what comes
        // after.
        gpu.registered(SINK, ChildProcessId::BROWSER)
            .send(begin_frame(1));
        assert_eq!(
            next(&gpu.heard),
            Heard::Client(ToClient {
                frame_sink_id: SINK,
                msg: begin_frame(1),
            })
        );
    }

    /// A renderer's channel given before the GPU process may read it (it
    /// isn't in its sandbox yet) is held unread: Viz can tell its sinks'
    /// clients by it, but what the renderer sends reaches Viz only once
    /// the channels are opened. One given after is read as it comes.
    #[test]
    fn a_renderers_channel_is_read_only_once_the_channels_are_opened() {
        let (gpu, renderer_channels) = Gpu::holding(BesideViz::default());
        let (renderer, heard) = gpu.renderer(PROCESS, true, None);
        let to_sink = ToSink {
            frame_sink_id: SINK,
            msg: CompositorFrameSinkMsg::SetNeedsBeginFrame(true),
        };
        renderer
            .send(frame_sink_channel::to_gpu::FRAME_SINK, &to_sink)
            .unwrap();
        // Given after the channel on the same way: the channel was given.
        gpu.registered(SINK, PROCESS).send(begin_frame(1));
        assert_eq!(
            next(&heard),
            Heard::Client(ToClient {
                frame_sink_id: SINK,
                msg: begin_frame(1),
            })
        );
        assert_eq!(renderer_channels.held(), 1);
        assert!(gpu.viz.try_recv().is_err(), "read before it was opened");
        renderer_channels.open();
        assert_eq!(renderer_channels.held(), 0);
        assert!(matches!(
            gpu.next_for_viz(),
            VizMsg::FrameSinkFrom(
                PROCESS,
                SINK,
                CompositorFrameSinkMsg::SetNeedsBeginFrame(true)
            )
        ));
        let other = ChildProcessId(8);
        let (renderer, _heard) = gpu.renderer(other, true, None);
        renderer
            .send(frame_sink_channel::to_gpu::ACK_RETIRED, &3_u64)
            .unwrap();
        assert!(matches!(
            gpu.next_for_viz(),
            VizMsg::RetiredAckFrom(process, 3) if process == other
        ));
        assert_eq!(renderer_channels.held(), 0);
    }

    /// A GPU process reads no renderer's channel till its device is made. One
    /// that enters its sandbox then reads none till it has entered, and makes
    /// no lost device again; one in its sandbox before Viz runs (or in none)
    /// does.
    #[test]
    fn a_renderers_channel_is_read_once_there_is_a_device_and_the_sandbox() {
        let to_sink = ToSink {
            frame_sink_id: SINK,
            msg: CompositorFrameSinkMsg::SetNeedsBeginFrame(true),
        };
        // A renderer's channel, given and held, what it sent unread.
        let held = |gpu: &Gpu, renderer_channels: &RendererChannels<Local>| {
            let (renderer, heard) = gpu.renderer(PROCESS, true, None);
            renderer
                .send(frame_sink_channel::to_gpu::FRAME_SINK, &to_sink)
                .unwrap();
            gpu.registered(SINK, PROCESS).send(begin_frame(1));
            next(&heard);
            assert_eq!(renderer_channels.held(), 1);
            renderer
        };
        let read = |gpu: &Gpu| {
            assert!(matches!(
                gpu.next_for_viz(),
                VizMsg::FrameSinkFrom(
                    PROCESS,
                    SINK,
                    CompositorFrameSinkMsg::SetNeedsBeginFrame(true)
                )
            ));
        };
        const MADE: MadeDevice = MadeDevice { no_gpu: true };

        let (gpu, renderer_channels) = Gpu::holding(BesideViz::default());
        let _renderer = held(&gpu, &renderer_channels);
        let seen = RendererChannels(Arc::clone(&renderer_channels.0));
        let once_made = around_device(GpuSandbox::BeforeViz, renderer_channels)();
        assert_eq!(seen.held(), 1, "read before the device");
        assert_eq!(once_made(&MADE), Ok(true));
        read(&gpu);

        let (gpu, renderer_channels) = Gpu::holding(BesideViz::default());
        let _renderer = held(&gpu, &renderer_channels);
        let seen = RendererChannels(Arc::clone(&renderer_channels.0));
        let (did, done) = unbounded();
        let before = Box::new(move || {
            did.send(("before the device", seen.held(), None)).unwrap();
            let enter: EnterSandbox = Box::new(move |made| {
                did.send(("entered", seen.held(), Some(*made))).unwrap();
                Ok(())
            });
            enter
        });
        let before_device = around_device(GpuSandbox::OnceDeviceMade(before), renderer_channels);
        assert!(done.try_recv().is_err(), "called before `CrGpuMain` did");
        let once_made = before_device();
        assert_eq!(done.try_recv(), Ok(("before the device", 1, None)));
        assert!(done.try_recv().is_err(), "entered before the device");
        assert!(gpu.viz.try_recv().is_err(), "read before it entered");
        assert_eq!(once_made(&MADE), Ok(false));
        assert_eq!(done.try_recv(), Ok(("entered", 1, Some(MADE))));
        read(&gpu);

        // One that isn't to draw with the device made reads none.
        let (gpu, renderer_channels) = Gpu::holding(BesideViz::default());
        let _renderer = held(&gpu, &renderer_channels);
        let seen = RendererChannels(Arc::clone(&renderer_channels.0));
        let before = Box::new(|| -> EnterSandbox { Box::new(|_| Err("not this one".into())) });
        let before_device = around_device(GpuSandbox::OnceDeviceMade(before), renderer_channels);
        assert_eq!(before_device()(&MADE), Err("not this one".into()));
        assert_eq!(seen.held(), 1);
        assert!(gpu.viz.try_recv().is_err(), "read in no sandbox");
    }

    /// Each grant that allows a renderer something is counted to it once
    /// Viz has it; the browser letting go of the process ends the count,
    /// and the channel's use for its clients.
    #[test]
    fn what_the_browser_grants_is_counted_to_the_renderer_once_viz_has_it() {
        let gpu = Gpu::new();
        let (_renderer, heard) = gpu.renderer(PROCESS, true, None);
        gpu.to_viz(ToGpu::Grant(PROCESS, SinkGrant::Own(SINK)));
        assert!(matches!(
            gpu.next_for_viz(),
            VizMsg::Grant(PROCESS, SinkGrant::Own(SINK))
        ));
        assert_eq!(next(&heard), Heard::Granted(1));
        // Of another process, or allowing nothing: not counted to it.
        gpu.to_viz(ToGpu::Grant(ChildProcessId(8), SinkGrant::Own(SINK)));
        gpu.to_viz(ToGpu::Grant(PROCESS, SinkGrant::ChannelGone));
        let retire = SinkGrant::Retire {
            sink: SINK,
            epoch: Some(1),
        };
        gpu.to_viz(ToGpu::Grant(PROCESS, retire));
        assert_eq!(next(&heard), Heard::Granted(2));
        gpu.to_viz(ToGpu::Grant(PROCESS, SinkGrant::HostGone));
        gpu.to_viz(ToGpu::Grant(PROCESS, SinkGrant::Own(SINK)));
        for _ in 0..5 {
            assert!(matches!(gpu.next_for_viz(), VizMsg::Grant(..)));
        }
        // Its sinks' clients are the browser's to tell from now on, and
        // what the renderer hears next comes after.
        gpu.registered(SINK, PROCESS).send(begin_frame(2));
        assert_eq!(
            next(&gpu.heard),
            Heard::Client(ToClient {
                frame_sink_id: SINK,
                msg: begin_frame(2),
            })
        );
        assert!(heard.try_recv().is_err(), "the last grant not counted");
    }

    /// A batch of one tile, of no commands.
    fn tiles(size: gfx::Size) -> ToGpuRaster {
        let tile = protocol::gpu_raster::BatchTile {
            mailbox: protocol::viz::Mailbox(1),
            size,
            over: DrawnOver::Nothing,
        };
        of_tiles(GpuRasterMsg::Draw(protocol::gpu_raster::TileBatch {
            sink: Some(SINK),
            tiles: protocol::BoundedVec::try_new(vec![tile]).unwrap(),
            images: Default::default(),
            lent: Default::default(),
            videos: Default::default(),
            words: 0,
            commands: Default::default(),
        }))
    }

    fn of_tiles(msg: GpuRasterMsg) -> ToGpuRaster {
        let recorder = RasterRecorder::Tiles;
        ToGpuRaster { recorder, msg }
    }

    /// A renderer process's tiles go to Viz as its, and it hears whether the
    /// GPU draws them by its channel, which Viz has before anything that comes
    /// by that; and lets go of before it is told that nothing more does.
    #[test]
    fn a_renderer_s_tiles_go_to_viz_by_its_channel() {
        let gpu = Gpu::new();
        let (renderer, heard) = gpu.renderer(PROCESS, true, None);
        // What no tile is, a canvas's picture may be.
        let mut picture = tiles(gfx::Size::new(8192, 8192));
        picture.recorder = RasterRecorder::Canvases;
        if let GpuRasterMsg::Draw(batch) = &mut picture.msg {
            batch.sink = None;
        }
        let tile = tiles(gfx::Size::new(256, 256));
        for msg in [tile, picture, of_tiles(GpuRasterMsg::LetGo)] {
            renderer
                .send(frame_sink_channel::to_gpu::GPU_RASTER, &msg)
                .unwrap();
        }
        let VizMsg::GpuRasterClient(PROCESS, Some(client)) = next(&gpu.viz) else {
            panic!("not the process's end");
        };
        for told in [
            GpuRasterClientMsg::On {
                image_bytes: 7,
                canvas_bytes: 9,
            },
            GpuRasterClientMsg::Off,
        ] {
            client.send(told);
            assert_eq!(next(&heard), Heard::GpuRaster(told));
        }
        let read = CanvasRead {
            picture: protocol::viz::Mailbox(3),
            from: 5,
        };
        let rows = protocol::BoundedBigBuffer::try_new(vec![6; 8]).ok();
        let rows = CanvasRows { read, rows };
        client.give(rows.clone());
        assert_eq!(next(&heard), Heard::CanvasRows(rows));
        let next_from = |of| {
            let VizMsg::GpuRasterFrom(PROCESS, ToGpuRaster { recorder, msg }, _) = next(&gpu.viz)
            else {
                panic!("not what a recorder sent");
            };
            assert_eq!(recorder, of);
            msg
        };
        for (recorder, sink) in [
            (RasterRecorder::Tiles, Some(SINK)),
            (RasterRecorder::Canvases, None),
        ] {
            let GpuRasterMsg::Draw(batch) = next_from(recorder) else {
                panic!("not the tiles");
            };
            assert_eq!((batch.sink, batch.tiles.len()), (sink, 1));
        }
        assert!(matches!(
            next_from(RasterRecorder::Tiles),
            GpuRasterMsg::LetGo
        ));
        renderer.close();
        assert!(matches!(
            next(&gpu.viz),
            VizMsg::GpuRasterClient(PROCESS, None)
        ));
        assert!(matches!(
            next(&gpu.viz),
            VizMsg::Grant(PROCESS, SinkGrant::ChannelGone)
        ));
    }

    /// Canvases are drawn with a video's picture though the renderer says next that it is done
    /// with that: it is held from when the batch is read till it was drawn. One that the
    /// process doesn't have is none.
    #[test]
    fn a_batch_has_its_videos_pictures_though_they_are_done_with() {
        let (decoders, device) = video_decoders();
        let images = decoders.images().unwrap().clone();
        let gpu = Gpu::serving(BesideViz {
            video_decoders: decoders,
            ..BesideViz::default()
        });
        let (renderer, _heard) = gpu.renderer(PROCESS, true, None);
        create_decoder(&renderer, 1, 360);
        let id = |number| protocol::viz::DecodedPictureId {
            decoder: VideoDecoderId(1),
            number,
        };
        let (give_back, given_back) = crossbeam_channel::bounded::<()>(0);
        drawing_tests::video::decoded::leave(&images, PROCESS, id(5), give_back);
        drawing_tests::video::decoded::leave(&images, ChildProcessId(8), id(6), ());

        let mut picture = tiles(gfx::Size::new(256, 256));
        picture.recorder = RasterRecorder::Canvases;
        let GpuRasterMsg::Draw(batch) = &mut picture.msg else {
            unreachable!()
        };
        batch.sink = None;
        let video = |number| LentVideo {
            picture: id(number),
            conversion: protocol::webgl::VideoConversion {
                color_space: drawing_tests::video::HD,
                rotation: gfx::VideoRotation::None,
                is_flipped: false,
            },
            image: number,
        };
        batch.videos = protocol::BoundedVec::try_new(vec![video(6), video(5)]).unwrap();
        renderer
            .send(frame_sink_channel::to_gpu::GPU_RASTER, &picture)
            .unwrap();
        let release = ToVideoDecoder {
            decoder: VideoDecoderId(1),
            msg: VideoDecoderMsg::Release { picture: 5 },
        };
        renderer
            .send(frame_sink_channel::to_gpu::VIDEO_DECODER, &release)
            .unwrap();
        // All that was before is done by then.
        renderer
            .send(
                frame_sink_channel::to_gpu::GPU_RASTER,
                &of_tiles(GpuRasterMsg::LetGo),
            )
            .unwrap();
        let VizMsg::GpuRasterFrom(PROCESS, _, HeldForRaster(held)) = gpu.next_for_viz() else {
            panic!("not the batch");
        };
        let VizMsg::GpuRasterFrom(PROCESS, _, HeldForRaster(none)) = gpu.next_for_viz() else {
            panic!("not what is after it");
        };
        assert!(none.is_empty());
        assert!(images.decoded_picture_to_read(PROCESS, id(5)).is_none());
        let [None, Some(its)] = &held[..] else {
            panic!("{}", held.len());
        };
        assert!(its.is::<crate::picture_reader::PictureToRead>());
        let is_back =
            || given_back.try_recv() == Err(crossbeam_channel::TryRecvError::Disconnected);
        assert!(!is_back());
        drop(held);
        assert!(is_back());
        drop((gpu, device));
    }

    /// What Viz tells a renderer process's sink's client goes by its
    /// channel; a client of a process with none, by the browser's.
    #[test]
    fn a_renderer_s_sinks_clients_are_told_by_its_channel() {
        let gpu = Gpu::new();
        let (_renderer, heard) = gpu.renderer(PROCESS, true, None);
        gpu.registered(SINK, PROCESS).send(begin_frame(1));
        assert_eq!(
            next(&heard),
            Heard::Client(ToClient {
                frame_sink_id: SINK,
                msg: begin_frame(1),
            })
        );
        let other = FrameSinkId {
            client_id: 8,
            sink_id: 1,
        };
        gpu.registered(other, ChildProcessId(8))
            .send(begin_frame(2));
        assert_eq!(
            next(&gpu.heard),
            Heard::Client(ToClient {
                frame_sink_id: other,
                msg: begin_frame(2),
            })
        );
    }

    /// What a renderer writes that isn't a message of its channel's, or
    /// is one that can't be right, the browser is told, with the process;
    /// Viz has nothing of it but that the channel is over.
    #[test]
    fn what_a_renderer_gets_wrong_on_its_channel_is_told_the_browser() {
        let no_pass = ToSink {
            frame_sink_id: SINK,
            msg: CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame: CompositorFrame {
                    metadata: Default::default(),
                    resource_list: Vec::new(),
                    render_pass_list: Vec::new(),
                    hit_test: None,
                },
            },
        };
        type Send = fn(&Link<Local>, &ToSink);
        let cases: [(Send, FrameSinkBadMessage); 7] = [
            (
                |link, _| {
                    link.send(frame_sink_channel::to_gpu::FRAME_SINK, "no sink's message")
                        .unwrap();
                },
                FrameSinkBadMessage::Channel,
            ),
            (
                |link, _| {
                    link.send(frame_sink_channel::to_gpu::ACK_RETIRED, "no epoch")
                        .unwrap();
                },
                FrameSinkBadMessage::Channel,
            ),
            (
                |link, _| {
                    link.send(frame_sink_channel::to_gpu::VIDEO_DECODER, "no decoder's")
                        .unwrap();
                },
                FrameSinkBadMessage::Channel,
            ),
            (
                |link, _| {
                    link.send(frame_sink_channel::to_gpu::WEBGL, "no context's")
                        .unwrap();
                },
                FrameSinkBadMessage::Channel,
            ),
            (
                |link, _| {
                    link.send(frame_sink_channel::to_gpu::GPU_RASTER, "no tiles")
                        .unwrap();
                },
                FrameSinkBadMessage::Channel,
            ),
            (
                |link, _| {
                    let tiles = tiles(gfx::Size::new(0, 1));
                    link.send(frame_sink_channel::to_gpu::GPU_RASTER, &tiles)
                        .unwrap();
                },
                FrameSinkBadMessage::GpuRaster,
            ),
            (
                |link, no_pass| {
                    link.send(frame_sink_channel::to_gpu::FRAME_SINK, no_pass)
                        .unwrap();
                },
                FrameSinkBadMessage::Invalid(InvalidFrameSinkMsg::NoRenderPass),
            ),
        ];
        for (send, bad) in cases {
            let gpu = Gpu::new();
            let (renderer, _heard) = gpu.renderer(PROCESS, true, None);
            send(&renderer, &no_pass);
            assert!(matches!(
                gpu.next_for_viz(),
                VizMsg::Grant(PROCESS, SinkGrant::ChannelGone)
            ));
            assert_eq!(
                next(&gpu.heard),
                Heard::Host(VizHostMsg::BadMessage(PROCESS, bad))
            );
        }
    }

    /// The decoders of a process whose Viz draws on a device, for as long as
    /// what comes with them is kept, and other tests kept from it.
    fn video_decoders() -> (AllVideoDecoders, impl Sized) {
        let alone = drawing_tests::gpu();
        let images = GpuSharedImages::new();
        let size = gfx::Size::new(4, 4);
        let renderer = WgpuRenderer::offscreen(size, Arc::clone(&images)).unwrap();
        let factories = PictureDecoderFactories {
            hardware: Some(Box::new(NoDriver)),
            software: Some(Box::new(NoDriver)),
        };
        let decoders = AllVideoDecoders::new(&images, factories, |_| {});
        (decoders, (renderer, alone))
    }

    /// Has a renderer's decoder made, for pictures of `height` pixels.
    fn create_decoder(renderer: &Link<Local>, decoder: u64, height: u32) {
        create_decoder_by(DecodedBy::Hardware, renderer, decoder, height);
    }

    fn create_decoder_by(by: DecodedBy, renderer: &Link<Local>, decoder: u64, height: u32) {
        let msg = ToVideoDecoder {
            decoder: VideoDecoderId(decoder),
            msg: VideoDecoderMsg::Create(VideoDecoderConfig {
                by,
                codec: VideoCodec::H264,
                extra_data: Default::default(),
                size: gfx::Size::new(640, height),
            }),
        };
        renderer
            .send(frame_sink_channel::to_gpu::VIDEO_DECODER, &msg)
            .unwrap();
    }

    fn lost(decoder: u64) -> Heard {
        Heard::VideoDecoder(FromVideoDecoder {
            decoder: VideoDecoderId(decoder),
            msg: VideoDecoderClientMsg::Lost,
        })
    }

    /// A renderer's decoders hear it, and tell it what they say, by its channel,
    /// and go with that. One that sends a decoder what it can't is told on, as
    /// for anything else that it gets wrong.
    #[test]
    fn a_renderers_decoders_are_its_channels() {
        let (decoders, _device) = video_decoders();
        let gpu = Gpu::serving(BesideViz {
            video_decoders: decoders.clone(),
            ..BesideViz::default()
        });
        // Whoever has a decoder has the process's, as its thread does.
        let decoders = decoders.hardware.unwrap();
        let none_is_left = || {
            let deadline = Instant::now() + TIMEOUT;
            while Arc::strong_count(&decoders) > 2 {
                assert!(Instant::now() < deadline, "a decoder is left");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let (renderer, heard) = gpu.renderer(PROCESS, true, None);
        // Too small a picture for a GPU, then one that is not.
        create_decoder(&renderer, 1, 48);
        assert_eq!(next(&heard), lost(1));
        create_decoder(&renderer, 2, 360);
        renderer.close();
        assert!(matches!(
            gpu.next_for_viz(),
            VizMsg::Grant(PROCESS, SinkGrant::ChannelGone)
        ));
        none_is_left();
        assert!(heard.try_recv().is_err());
        assert!(gpu.heard.try_recv().is_err(), "it did nothing wrong");

        // Two of one number.
        let (renderer, _heard) = gpu.renderer(PROCESS, true, None);
        create_decoder(&renderer, 1, 360);
        create_decoder(&renderer, 1, 360);
        assert!(matches!(
            gpu.next_for_viz(),
            VizMsg::Grant(PROCESS, SinkGrant::ChannelGone)
        ));
        assert_eq!(
            next(&gpu.heard),
            Heard::Host(VizHostMsg::BadMessage(
                PROCESS,
                FrameSinkBadMessage::VideoDecoder
            ))
        );
        none_is_left();
    }

    /// What gives a canvas's picture to the context that waits for it goes to Viz with where
    /// that is, once. What no context waits for is no mistake: one may be closed meanwhile.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn a_canvas_goes_to_viz_with_the_context_that_waits() {
        let gpu = Gpu::new();
        let (renderer, _heard) = gpu.renderer(PROCESS, true, None);
        let send = |msg| {
            let context = WebGlContextId(1);
            let msg = ToWebGl { context, msg };
            renderer
                .send(frame_sink_channel::to_gpu::WEBGL, &msg)
                .unwrap();
        };
        send(WebGlMsg::Create {
            version: WebGlVersion::One,
            size: gfx::Size::new(4, 4),
            buffer: Default::default(),
            local_root: None,
        });
        send(WebGlMsg::Canvas {
            picture: CanvasForWebGl(3),
            size: gfx::Size::new(4, 4),
            conversion: CanvasConversion {
                is_flipped: false,
                is_unpremultiplied: false,
            },
        });
        for picture in [4, 3, 3] {
            let msg = GpuRasterMsg::ForWebGl(PictureForWebGl {
                mailbox: protocol::viz::Mailbox(9),
                picture: CanvasForWebGl(picture),
            });
            let recorder = RasterRecorder::Canvases;
            renderer
                .send(
                    frame_sink_channel::to_gpu::GPU_RASTER,
                    &ToGpuRaster { recorder, msg },
                )
                .unwrap();
        }
        for is_waited_for in [false, true, false] {
            let VizMsg::GpuRasterFrom(PROCESS, _, HeldForRaster(held)) = gpu.next_for_viz() else {
                panic!("not where it is");
            };
            let [give] = &held[..] else {
                panic!("{}", held.len());
            };
            let is_there = |give: &Arc<dyn std::any::Any + Send + Sync>| {
                give.is::<crate::canvases_for_webgl::CanvasToGive>()
            };
            assert_eq!(give.as_ref().is_some_and(is_there), is_waited_for);
        }
    }

    /// So are its WebGL contexts, of which some show only as they are drawn with that what
    /// they were sent is wrong.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn a_renderers_webgl_contexts_are_its_channels() {
        let _alone = drawing_tests::gpu();
        let images = GpuSharedImages::new();
        let size = gfx::Size::new(4, 4);
        let _renderer = WgpuRenderer::offscreen(size, Arc::clone(&images)).unwrap();
        let (ask, asks) = unbounded();
        let webgl = crate::webgl::tests::webgl_that_asks(Arc::clone(&images), move |msg| {
            ask.send(msg).unwrap();
        });
        let without = Arc::strong_count(&images);
        let gpu = Gpu::serving(BesideViz {
            webgl: Some(webgl),
            ..BesideViz::default()
        });
        let send = |renderer: &Link<Local>, msg| {
            let context = WebGlContextId(1);
            let msg = ToWebGl { context, msg };
            renderer
                .send(frame_sink_channel::to_gpu::WEBGL, &msg)
                .unwrap();
        };
        let create_msg = || WebGlMsg::Create {
            version: WebGlVersion::One,
            size,
            buffer: Default::default(),
            local_root: None,
        };
        // What Viz's thread doesn't hear of.
        let answers = |there_may_be| {
            let VizHostMsg::AsksForWebGl { ask, process, .. } = next(&asks) else {
                panic!("the browser is asked")
            };
            assert_eq!(process, PROCESS);
            let answer = ToGpu::AnswersWebGl(ask, there_may_be);
            gpu.browser.send(to_gpu::VIZ, &answer).unwrap();
            ask
        };
        let is_gone = |ask| assert_eq!(next(&asks), VizHostMsg::WebGlGone(ask));
        let create = |renderer: &Link<Local>, heard: &Receiver<Heard>| {
            send(renderer, create_msg());
            let ask = answers(true);
            let Heard::WebGl(FromWebGl { context, msg }) = next(heard) else {
                panic!("the context says that it is there")
            };
            assert_eq!(context, WebGlContextId(1));
            assert!(matches!(msg, WebGlClientMsg::Answer(Answer::Created(_))));
            ask
        };
        let none_is_left = || {
            let deadline = Instant::now() + TIMEOUT;
            while Arc::strong_count(&images) > without {
                assert!(Instant::now() < deadline, "a context is left");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let channel_gone = || {
            assert!(matches!(
                gpu.next_for_viz(),
                VizMsg::Grant(PROCESS, SinkGrant::ChannelGone)
            ));
        };
        let refused = VizHostMsg::BadMessage(PROCESS, FrameSinkBadMessage::WebGl);
        let (renderer, heard) = gpu.renderer(PROCESS, true, None);
        send(&renderer, create_msg());
        answers(false);
        let not_allowed = FromWebGl {
            context: WebGlContextId(1),
            msg: WebGlClientMsg::Blocked,
        };
        assert_eq!(next(&heard), Heard::WebGl(not_allowed));
        send(&renderer, WebGlMsg::Close);
        let ask = create(&renderer, &heard);
        renderer.close();
        channel_gone();
        none_is_left();
        is_gone(ask);
        assert!(gpu.heard.try_recv().is_err(), "it did nothing wrong");

        // Two of one number.
        let (renderer, heard) = gpu.renderer(PROCESS, true, None);
        let ask = create(&renderer, &heard);
        send(&renderer, create_msg());
        channel_gone();
        is_gone(ask);
        assert_eq!(next(&gpu.heard), Heard::Host(refused.clone()));
        none_is_left();

        // No command, which the browser hears of by whoever finds it.
        let (renderer, heard) = gpu.renderer(PROCESS, true, None);
        create(&renderer, &heard);
        let no_command = BoundedBigBuffer::try_new(vec![0x7F]).unwrap();
        send(&renderer, WebGlMsg::Commands(no_command));
        assert_eq!(next(&gpu.heard), Heard::Host(refused));
        let lost = FromWebGl {
            context: WebGlContextId(1),
            msg: WebGlClientMsg::Lost,
        };
        assert_eq!(next(&heard), Heard::WebGl(lost));
        none_is_left();
    }

    /// No video is decoded in a GPU process that the browser says is not to,
    /// nor where there is nothing to decode by. What needs none of the GPU's hardware is.
    #[test]
    fn the_browser_says_whether_videos_are_decoded() {
        let (decoders, _device) = video_decoders();
        let none = AllVideoDecoders::default();
        for (video_decoders, decodes_videos) in
            [(&decoders, true), (&decoders, false), (&none, true)]
        {
            let (init, _first) = unbounded();
            let gpu = Gpu::serving(BesideViz {
                init: Some(init),
                video_decoders: video_decoders.clone(),
                ..BesideViz::default()
            });
            // The first message comes before any renderer's channel.
            gpu.browser
                .send(to_gpu::INIT, &init_that(decodes_videos))
                .unwrap();
            let (renderer, heard) = gpu.renderer(PROCESS, true, None);
            create_decoder(&renderer, 1, 360);
            // The next is lost wherever it is.
            create_decoder(&renderer, 2, 48);
            create_decoder_by(DecodedBy::Software, &renderer, 3, 48);
            create_decoder(&renderer, 4, 48);
            let is_none = video_decoders.hardware.is_none();
            if is_none || !decodes_videos {
                assert_eq!(next(&heard), lost(1));
            }
            assert_eq!(next(&heard), lost(2));
            if is_none {
                assert_eq!(next(&heard), lost(3));
            }
            assert_eq!(next(&heard), lost(4));
        }
    }

    /// A tick of the browser's display is when it was on this process's
    /// clock, however the two clocks are read: one the browser stamped
    /// later than the GPU process reads (the reads aren't at once) is now.
    /// An interval no display has is the nearest one does.
    #[test]
    fn a_tick_of_the_browsers_display_is_on_this_processs_clock() {
        let (now, now_ticks) = (Instant::now(), ipc::TimeTicks::now());
        let tick = |ago: Duration, interval| gpu_channel::VSyncTick {
            at: now_ticks.checked_sub(ago).unwrap(),
            refresh: now_ticks.checked_sub(ago / 3).unwrap(),
            interval,
        };
        let eight = Duration::from_micros(8_333);
        let here = tick_here(tick(Duration::from_millis(3), eight), now, now_ticks);
        assert_eq!(here.timestamp, now - Duration::from_millis(3));
        assert_eq!(here.refresh, now - Duration::from_millis(1));
        assert_eq!(here.interval, eight);

        let ahead = gpu_channel::VSyncTick {
            at: now_ticks.checked_add(Duration::from_millis(3)).unwrap(),
            refresh: now_ticks,
            interval: eight,
        };
        assert_eq!(tick_here(ahead, now, now_ticks).timestamp, now);
        let ages_ago = tick(Duration::from_secs_f64(now_ticks.as_secs_f64()), eight);
        let long_ago = tick_here(ages_ago, now, now_ticks).timestamp;
        assert!(long_ago <= now - Duration::from_millis(3), "{long_ago:?}");

        let at = |interval| tick_here(tick(Duration::ZERO, interval), now, now_ticks).interval;
        assert_eq!(at(Duration::ZERO), viz_platform::MIN_VSYNC_INTERVAL);
        assert_eq!(
            at(Duration::from_secs(3600)),
            viz_platform::MAX_HARDWARE_VSYNC_INTERVAL
        );
    }

    /// The browser's display's ticks go by the IO thread to Viz's VSync,
    /// not its queue; with no VSync that takes them (Viz ticks itself, or
    /// is behind by a few), they are dropped, and the channel goes on.
    #[test]
    fn the_browsers_display_ticks_go_to_vizs_vsync() {
        let (ticks, ticked) = crossbeam_channel::bounded(1);
        let gpu = Gpu::serving(BesideViz {
            vsync: Some(ticks),
            ..BesideViz::default()
        });
        let tick = |micros| gpu_channel::VSyncTick {
            at: ipc::TimeTicks::now(),
            refresh: ipc::TimeTicks::now(),
            interval: Duration::from_micros(micros),
        };
        gpu.browser.send(to_gpu::VSYNC, &tick(8_333)).unwrap();
        let got = ticked.recv_timeout(TIMEOUT).expect("a tick");
        assert_eq!(got.interval, Duration::from_micros(8_333));
        assert!(got.timestamp <= Instant::now());
        // Full: the next is dropped.
        gpu.browser.send(to_gpu::VSYNC, &tick(16_667)).unwrap();
        gpu.browser.send(to_gpu::VSYNC, &tick(6_944)).unwrap();
        let _client = gpu.registered(SINK, PROCESS);
        assert_eq!(
            ticked.recv_timeout(TIMEOUT).map(|tick| tick.interval),
            Ok(Duration::from_micros(16_667))
        );
        assert!(ticked.try_recv().is_err(), "the one that came full is gone");
        assert!(gpu.viz.try_recv().is_err(), "a tick isn't Viz's queue's");

        // Ticking itself, Viz takes none.
        let gpu = Gpu::new();
        gpu.browser.send(to_gpu::VSYNC, &tick(8_333)).unwrap();
        let _client = gpu.registered(SINK, PROCESS);
    }

    /// The window's buffers the browser gives back go by the IO thread to
    /// the presenter; one given back as a frame wasn't drawn for want of
    /// it has Viz draw again. A process whose window has no such buffers
    /// takes none: the browser has its channel wrong.
    #[test]
    fn a_buffer_given_back_goes_to_the_presenter_and_may_redraw() {
        let (heard, released) = unbounded();
        let released_buffer: OnBufferReleased = Box::new(move |id| {
            heard.send(id).unwrap();
            id == 2
        });
        let gpu = Gpu::serving(BesideViz {
            released: Some(released_buffer),
            ..BesideViz::default()
        });
        gpu.browser
            .send(to_gpu::PRESENTATION, &BufferReleased(BufferId(1)))
            .unwrap();
        assert_eq!(released.recv_timeout(TIMEOUT), Ok(1));
        gpu.browser
            .send(to_gpu::PRESENTATION, &BufferReleased(BufferId(2)))
            .unwrap();
        assert_eq!(released.recv_timeout(TIMEOUT), Ok(2));
        // Only the second redraws.
        assert!(matches!(
            gpu.next_for_viz(),
            VizMsg::Display(DisplayMsg::ForceRedraw)
        ));
        let _client = gpu.registered(SINK, PROCESS);

        let gpu = Gpu::new();
        gpu.browser
            .send(to_gpu::PRESENTATION, &BufferReleased(BufferId(1)))
            .unwrap();
        assert!(matches!(
            gpu.next_for_viz(),
            VizMsg::Display(DisplayMsg::Shutdown)
        ));
    }

    /// A renderer that doesn't read what Viz tells it has its channel
    /// ended once a bounded lot waits, and the browser is told.
    #[test]
    fn a_renderer_that_doesnt_read_is_told_the_browser() {
        let gpu = Gpu::new();
        let (_renderer, _heard) = gpu.renderer(PROCESS, false, Some(1024));
        let client = gpu.registered(SINK, PROCESS);
        // Past the limit even at the least that one counts for.
        let past = MAX_QUEUED_BYTES / waiting_len(0) + 1;
        for sequence in 0..past {
            client.send(begin_frame(sequence as u64));
        }
        assert!(matches!(
            gpu.next_for_viz(),
            VizMsg::Grant(PROCESS, SinkGrant::ChannelGone)
        ));
        assert_eq!(
            next(&gpu.heard),
            Heard::Host(VizHostMsg::BadMessage(
                PROCESS,
                FrameSinkBadMessage::NotReading
            ))
        );
    }
}
