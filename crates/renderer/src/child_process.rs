//! A renderer in a process of its own (Chromium's `RendererMain` and the
//! `ChildProcess` it makes): the process's one IO thread reads the
//! channel to the browser, and with Viz in a GPU process the channel
//! there (till none runs any more, and Viz is the browser's), and posts
//! what comes to the renderer's threads, which send by the channels
//! themselves.
//!
//! The renderer's threads are the same as in the browser's process: they
//! know nothing of which they are in.

use std::sync::mpsc;

use base::memory::{self, Part};
use compositor::CompositorSender;
use ipc::core::channel::Gone;
use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, DirectEnd, Handler, IoLoop, LoopHandle, Platform, Received};
use ipc::platform::Channel;
use protocol::control_channel::{self, BrowserSender, to_browser, to_renderer};
use protocol::frame_sink_channel::{self, FromBrowser, VizChannel};
use protocol::gpu_channel::ToClient;
use protocol::gpu_raster::{CanvasRows, GpuRasterClientMsg};
use protocol::memory_instrumentation::MemoryDumpRequest;
use protocol::message_name::Named;
use protocol::renderer::{CompositorMsg, RendererMsg, Routed};
use protocol::video_decoder::{FromVideoDecoder, PictureSamples};
use protocol::viz::CompositorFrameSinkSender;
use protocol::webgl::FromWebGl;
use serde::{Deserialize, Serialize};

use crate::canvas_readback::CanvasReadback;
use crate::video_decoder::GpuVideoDecoders;
use crate::webgl::WebGlContexts;
use crate::{
    RendererEndpoints, RendererFlags, RendererReceiver, RendererSender, ScriptEngineFactory,
    SystemFontSource, spawn_renderer_main_thread,
};

/// What a renderer process starts with: the first message on its channel,
/// to the main thread's destination. Not its command line: a value has a
/// type here, and whatever starts the process (a test that runs itself
/// again) needs no arguments of the renderer's.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChildInit {
    pub flags: RendererFlags,
    /// What the browser says of the system's fonts, if the renderer's text
    /// is to ask it for them ([`SystemFontSource::Browser`]).
    pub fonts: Option<protocol::font::FontNames>,
    /// True for a worker-only renderer process that hosts no `LocalRoot` and
    /// never falls back to local font discovery inside the sandbox when the
    /// browser supplied no `FontDataService` names (`fonts: None`).
    pub worker_only: bool,
    /// Viz is in a GPU process, and the renderer's channel there comes
    /// next ([`FromBrowser::Channel`]), and another each time a GPU
    /// process is started in place of one gone: what its compositors send
    /// their sinks goes by it, and by nothing else, till no GPU process
    /// runs any more ([`FromBrowser::ViaBrowser`]). False with Viz threads
    /// of the browser's (it goes by the channel to the browser then), and
    /// for a worker-only renderer, which draws nothing.
    pub gpu_process: bool,
}

/// What a renderer process exits with when what it sends the browser
/// waits past the queue's limit: the browser isn't reading it, and a
/// message can't be dropped from a channel whose messages come in order.
/// A number of its own, so that the browser tells it from another end
/// (Chromium's queues have no limit, so it has none); the same on every
/// platform, and 8 bits, all an exit code carries on Linux and macOS.
pub const QUEUE_FULL_EXIT: u8 = 7;

/// How a renderer process ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildExit {
    /// Its main thread ended as it was told to, or its browser went
    /// (where the process isn't ended there and then for it: Windows).
    Ended,
    /// It could not start: no IO thread, or no threads of the renderer's.
    NotStarted,
    /// Its main thread panicked. (A panic of its compositor thread ends the
    /// process there and then.)
    Crashed,
}

/// The IO thread's side of the channel: each message to the thread it is
/// for.
struct ChildHandler {
    /// Where the first message goes; none once it came.
    init: Option<mpsc::Sender<ChildInit>>,
    to_main: RendererSender,
    to_compositor: CompositorSender,
    io: LoopHandle<Channel>,
    /// The way to Viz in a GPU process, for its channel when it comes and
    /// what the browser says it lets the renderer do.
    viz: VizChannel<Channel>,
    video_decoders: GpuVideoDecoders,
    webgl: WebGlContexts,
    canvases: CanvasReadback,
    /// The channel to the browser, which the way to Viz takes once no GPU
    /// process runs.
    link: control_channel::ChannelLink,
}

impl Handler<Channel> for ChildHandler {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        // A thread that has gone takes nothing: the renderer is ending,
        // and the browser hears of it by the channel.
        match message.destination() {
            to_renderer::MAIN => {
                if let Some(init) = self.init.take() {
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "legacy unhandled send result"
                    )]
                    let _ = init.send(message.decode::<ChildInit>()?);
                } else {
                    let routed = message.decode::<Routed<RendererMsg>>()?;
                    let _span = trace_event::trace_event!("Receive", message = %Named(&routed.msg));
                    if matches!(routed.msg, RendererMsg::Crash) {
                        // Here, not on the main thread: a renderer that
                        // hangs crashes too.
                        crash();
                    }
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "legacy unhandled send result"
                    )]
                    let _ = self.to_main.deliver(routed.local_root, routed.msg);
                }
            }
            to_renderer::COMPOSITOR => {
                let routed = message.decode::<Routed<CompositorMsg>>()?;
                let _span = trace_event::trace_event!("Receive", message = %Named(&routed.msg));
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "legacy unhandled send result"
                )]
                let _ = self.to_compositor.deliver(routed.local_root, routed.msg);
            }
            to_renderer::VIZ => match message.decode::<FromBrowser>()? {
                FromBrowser::Channel { end, grants, webgl } => {
                    let number = serve_viz_channel(
                        &self.io,
                        NewVizChannel { end, grants, webgl },
                        &self.viz,
                        &self.video_decoders,
                        &self.webgl,
                        &self.canvases,
                        self.to_compositor.clone(),
                    )
                    .ok_or(BadMessage::Rejected)?;
                    // In place of one whose GPU process has gone: what the
                    // compositors' sinks had there went with it, as their
                    // context does when Viz loses its device, and they
                    // make it all again (Chromium's renderer has its
                    // `LayerTreeFrameSink` lost, and makes another).
                    if number > 1
                        && let Err(error) =
                            self.to_compositor.deliver(None, CompositorMsg::ContextLost)
                    {
                        tracing::debug!(?error, "a new channel to Viz after the compositor thread");
                    }
                }
                FromBrowser::GrantsUpTo(n) => self.viz.grants_up_to(n),
                // Viz threads of the browser's in place of a GPU process:
                // the sinks' context is lost there too, and they make it
                // all again, by the browser.
                FromBrowser::ViaBrowser => {
                    self.viz.via_browser(self.link.clone());
                    self.video_decoders.may_go_on();
                    if let Err(error) = self.to_compositor.deliver(None, CompositorMsg::ContextLost)
                    {
                        tracing::debug!(?error, "Viz by the browser after the compositor thread");
                    }
                }
            },
            // Here: the main thread may be in a script that never returns.
            to_renderer::MEMORY => {
                let link = self.link.clone();
                message
                    .decode::<MemoryDumpRequest>()?
                    .answer(move |answer| {
                        if let Err(error) =
                            control_channel::send_over(&link, to_browser::MEMORY, &answer)
                        {
                            tracing::debug!(?error, "what memory is used for after the browser");
                        }
                    });
            }
            _ => return Err(BadMessage::Rejected),
        }
        Ok(())
    }

    fn gone(&mut self, gone: Gone) {
        // No browser: nothing to render for. Whoever waits for the first
        // message hears there is none, and a renderer that runs ends.
        tracing::debug!(?gone, "the channel to the browser is over");
        if gone == Gone::QueueFull {
            tracing::warn!(
                "the browser isn't reading what this renderer sends: more than a queue's \
                 limit waits; the renderer ends"
            );
        }
        if let Some(code) = ends_at_once(gone) {
            ipc::platform::terminate_current_process_immediately(i32::from(code));
        }
        self.init = None;
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.to_main.send(None, RendererMsg::Shutdown);
        self.io.stop();
    }
}

/// What the browser gives a renderer process with its channel to the GPU process
/// ([`FromBrowser::Channel`]).
pub struct NewVizChannel<P: Platform> {
    pub end: DirectEnd<P>,
    /// How many of the process's grants it has told the GPU process.
    pub grants: u64,
    /// Whether a driver draws WebGL there.
    pub webgl: bool,
}

/// Serves the renderer's end of its channel to the GPU process, that of `new`, on
/// `io`, its IO thread, from now on: `viz` sends by it, what Viz tells the renderer's
/// sinks goes to `to_compositor`, what its decoders and its WebGL contexts there
/// say to `video_decoders` and `webgl`, and what it reads of its 2D canvases to
/// `canvases`. The channel's number ([`VizChannel::connect`]).
/// `None` when the end isn't one this process was given. On a platform of their own, a
/// test or a fuzzer is the browser, the GPU process and the compositor thread around it.
pub fn serve_viz_channel<P: Platform>(
    io: &LoopHandle<P>,
    new: NewVizChannel<P>,
    viz: &VizChannel<P>,
    video_decoders: &GpuVideoDecoders,
    webgl: &WebGlContexts,
    canvases: &CanvasReadback,
    to_compositor: CompositorSender,
) -> Option<u64> {
    let NewVizChannel {
        end,
        grants,
        webgl: draws,
    } = new;
    let (link, endpoint) = end.into_endpoint(frame_sink_channel::config(false))?;
    let channel = viz.connect(link, grants, draws);
    io.serve(
        endpoint,
        FromGpu {
            viz: viz.clone(),
            video_decoders: video_decoders.clone(),
            webgl: webgl.clone(),
            canvases: canvases.clone(),
            channel,
            to_compositor,
        },
    );
    video_decoders.may_go_on();
    Some(channel)
}

/// The IO thread's side of the channel to the GPU process: what Viz tells
/// a sink's client goes to the compositor thread, which finds the local
/// root whose sink it is, as does whether the GPU process draws tiles, which
/// is for all of them; and the GPU process saying how many of the browser's
/// grants Viz has lets what waits for them go. What a decoder or a WebGL
/// context says is noted, for whoever plays its video or draws with it, and whoever
/// reads a 2D canvas is given it.
struct FromGpu<P: Platform> {
    viz: VizChannel<P>,
    video_decoders: GpuVideoDecoders,
    webgl: WebGlContexts,
    canvases: CanvasReadback,
    /// Which of the process's channels to Viz it is.
    channel: u64,
    to_compositor: CompositorSender,
}

impl<P: Platform> Handler<P> for FromGpu<P> {
    fn message(&mut self, mut message: Received<'_, P>) -> Result<(), BadMessage> {
        match message.destination() {
            frame_sink_channel::to_renderer::CLIENT => {
                let ToClient { frame_sink_id, msg } = message.decode::<ToClient>()?;
                let _span = trace_event::trace_event!("Receive", message = %Named(&msg));
                // The compositor thread gone: the renderer is ending.
                if let Err(error) = self.to_compositor.deliver_to_sink(frame_sink_id, msg) {
                    tracing::debug!(?error, "Viz's message after the compositor thread");
                }
            }
            frame_sink_channel::to_renderer::GRANTED => {
                self.viz.granted(self.channel, message.decode::<u64>()?);
            }
            frame_sink_channel::to_renderer::VIDEO_DECODER => {
                self.video_decoders
                    .received(self.channel, message.decode::<FromVideoDecoder>()?);
            }
            frame_sink_channel::to_renderer::PICTURE_SAMPLES => {
                self.video_decoders
                    .has_read(self.channel, message.decode::<PictureSamples>()?);
            }
            frame_sink_channel::to_renderer::WEBGL => {
                self.webgl
                    .received(self.channel, message.decode::<FromWebGl>()?);
            }
            frame_sink_channel::to_renderer::GPU_RASTER => {
                let msg = message.decode::<GpuRasterClientMsg>()?;
                let _span = trace_event::trace_event!("Receive", message = %Named(&msg));
                // Never of a GPU process that another took the place of: its
                // channel was closed as the other's came, and what a closed
                // one still brings is dropped.
                if let Err(error) = self.to_compositor.deliver_gpu_raster(msg) {
                    tracing::debug!(?error, "Viz's message after the compositor thread");
                }
            }
            frame_sink_channel::to_renderer::CANVAS_ROWS => {
                self.canvases
                    .received(self.channel, message.decode::<CanvasRows>()?);
            }
            _ => return Err(BadMessage::Rejected),
        }
        Ok(())
    }

    fn gone(&mut self, gone: Gone) {
        // The GPU process went, or this one is ending: nothing sent Viz
        // gets there till another comes, and nothing waits to be.
        tracing::debug!(
            ?gone,
            channel = self.channel,
            "the channel to the GPU process is over"
        );
        self.viz.gone(self.channel);
        // Now that no other is made there.
        self.video_decoders.gone(self.channel);
        self.webgl.gone(self.channel);
        self.canvases.gone(self.channel);
    }
}

/// Has the process crash as its compositor thread panics. The main thread alone
/// would go on with a page that shows nothing new and hears no input: the browser
/// says that it crashed, and can load it again.
fn crashes_with_its_compositor(receiver: RendererReceiver) -> RendererReceiver {
    RendererReceiver {
        compositor: receiver.compositor.on_panic(|| crash()),
        ..receiver
    }
}

/// What the process exits with there and then as its channel is over
/// for `gone`, if it does.
fn ends_at_once(gone: Gone) -> Option<u8> {
    match gone {
        // What it sent waits past the limit: it ends everywhere, with a
        // code that says so. On Windows too, where the browser, still
        // there, would end it later with a code of its own.
        Gone::QueueFull => Some(QUEUE_FULL_EXIT),
        // Over from the browser's side, the process ends here (Chromium's
        // `ChildThreadImpl`, which ends its process from the IO thread
        // when the channel has an error): the main thread may be in a
        // script that never returns, and would never read that it is to
        // end. Windows needs none of it: the browser's job ends the
        // process there.
        Gone::PeerClosed | Gone::BadMessage(_) => cfg!(unix).then_some(0),
        // This process closed it: the renderer ending as it was told to,
        // which goes on as it was.
        Gone::Closed => None,
    }
}

/// Ends this process abnormally, as a crash does: nothing is unwound or
/// flushed.
fn crash() -> ! {
    // Linux hands a process that aborts to whatever takes its core dumps
    // first, and the process isn't over (its channel isn't closed) until
    // that is done with its memory: half a minute and more, measured on a
    // machine that pipes them to a collector. A crash that was asked for
    // has nothing in it to look at, and a thread that panicked has said where.
    // If it can't be, the process still ends, only later.
    #[cfg(target_os = "linux")]
    if let Err(error) =
        rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)
    {
        tracing::warn!(%error, "the crash can't skip the core dump");
    }
    std::process::abort()
}

/// The longest a renderer process that ends waits for the browser to
/// pull what it posted last: as long as the browser waits for one told to
/// end (to exit, or to unload with such bytes) before it ends it.
const RELAY_GETTERS_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Runs a renderer in this process until it ends: `channel` is the
/// process's end of the channel to its browser
/// (`ipc::platform::inherited`), and `script_engine` the engines whoever
/// built the process picked. Returns on the thread it was called on, once
/// the renderer's main thread and the IO thread are over.
pub fn run_child_process(channel: Channel, script_engine: ScriptEngineFactory) -> ChildExit {
    let (link, endpoint) = endpoint::endpoint(channel, control_channel::config(false));
    let Some((io, io_handle)) = IoLoop::new() else {
        return ChildExit::NotStarted;
    };
    let (to_main, to_compositor, from_browser) = crate::channel();
    let from_browser = crashes_with_its_compositor(from_browser);
    let scheduler = from_browser.scheduler.clone();
    // Install the port bridge (and its isolate-free codec) before the IO
    // thread starts serving so early port messages arriving right after
    // `ChildInit` are never routed as unhandled main-thread tasks.
    crate::render_thread::install_port_bridge(
        &scheduler,
        BrowserSender::over(link.clone()),
        script_engine,
    );
    crate::render_thread::install_audio_output(&scheduler, BrowserSender::over(link.clone()));
    let (init, first) = mpsc::channel();
    let viz = VizChannel::new();
    let video_decoders = GpuVideoDecoders::new(viz.clone());
    scheduler.set_video_decoders(video_decoders.clone());
    let webgl = WebGlContexts::new(viz.clone());
    scheduler.set_webgl(webgl.clone());
    let canvases = CanvasReadback::new(viz.clone());
    scheduler.set_canvas_readback(canvases.clone());
    io_handle.serve(
        endpoint,
        ChildHandler {
            init: Some(init),
            to_main,
            to_compositor,
            io: io_handle.clone(),
            viz: viz.clone(),
            video_decoders,
            webgl,
            canvases,
            link: link.clone(),
        },
    );
    // Chromium's `Chrome_ChildIOThread`.
    let Ok(io_thread) = std::thread::Builder::new()
        .name("Chrome_ChildIOThread".into())
        .spawn(move || {
            let _part = memory::part(Part::Ipc);
            io.run()
        })
    else {
        scheduler.close_ways_to_browser();
        return ChildExit::NotStarted;
    };
    // Said once the process reads its channel: whoever watches a renderer
    // start (a test) knows from here that it hears its browser go.
    tracing::info!("the renderer process has its channel");
    let exit = match first.recv() {
        Ok(ChildInit {
            flags,
            fonts,
            worker_only,
            gpu_process,
        }) => {
            let endpoints = RendererEndpoints {
                from_browser,
                to_browser: BrowserSender::over(link.clone()),
                viz: if gpu_process {
                    CompositorFrameSinkSender::direct(viz)
                } else {
                    // No channel to a GPU process comes, which has the videos'
                    // decoders.
                    viz.via_browser(link.clone());
                    CompositorFrameSinkSender::over(link.clone())
                },
            };
            // A process of its own is killed if it doesn't end: nothing
            // stops its script from another thread.
            let system_fonts = match fonts {
                Some(names) => SystemFontSource::Browser(names),
                None if worker_only => SystemFontSource::None,
                None => SystemFontSource::FindHere,
            };
            match spawn_renderer_main_thread(endpoints, flags, script_engine, None, system_fonts) {
                Ok(main) => {
                    tracing::info!("the renderer's threads are started");
                    match main.join() {
                        Ok(()) => ChildExit::Ended,
                        Err(_) => ChildExit::Crashed,
                    }
                }
                Err(_) => ChildExit::NotStarted,
            }
        }
        // The browser went before it said what to start with.
        Err(mpsc::RecvError) => ChildExit::Ended,
    };
    // What it posted last that the browser had no region free for, and
    // is still to pull (its `pagehide`'s, say), gets there: its IO thread
    // serves the pulls till the browser lets go of them, up to as long as
    // the browser waits for a renderer told to end before it ends it.
    if matches!(exit, ChildExit::Ended) {
        // A clock seconds from its end can't wait: it doesn't.
        let now = std::time::Instant::now();
        let left = link.wait_relay_getters(now.checked_add(RELAY_GETTERS_WAIT).unwrap_or(now));
        if left > 0 {
            tracing::warn!(left, "the renderer ends with what it posted not all pulled");
        }
    }
    // Even if `ChildInit` never arrived or the main thread failed to spawn.
    scheduler.close_ways_to_browser();
    // The renderer is over: the browser hears it by the channel.
    link.close();
    io_handle.stop();
    drop(io_thread.join());
    exit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_process_ends_at_once_as_its_channel_says() {
        // Its own queue past the limit: everywhere, and saying so.
        assert_eq!(ends_at_once(Gone::QueueFull), Some(QUEUE_FULL_EXIT));
        // The browser's side over: where no job ends it.
        let from_the_browser = cfg!(unix).then_some(0);
        assert_eq!(ends_at_once(Gone::PeerClosed), from_the_browser);
        assert_eq!(
            ends_at_once(Gone::BadMessage(BadMessage::Rejected)),
            from_the_browser
        );
        // It closed it itself: it ends as it was told to.
        assert_eq!(ends_at_once(Gone::Closed), None);
    }

    /// Started again by itself: a process with a compositor thread that panics.
    #[test]
    fn the_process_crashes_with_its_compositor_thread() {
        const PANICS: &str = "MACHOPO_TEST_COMPOSITOR_PANICS";
        if std::env::var_os(PANICS).is_some() {
            let (_to_main, _to_compositor, receiver) = crate::channel();
            let compositor = crashes_with_its_compositor(receiver).compositor;
            let compositor = compositor::CompositorHandle::spawn(compositor, 1, 0).unwrap();
            assert!(compositor.post_barrier(|| panic!("the compositor thread panics")));
            // Over only if nothing ends the process.
            compositor.shutdown();
            std::process::exit(0);
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture"])
            .arg("child_process::tests::the_process_crashes_with_its_compositor_thread")
            .env(PANICS, "1")
            .stderr(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        #[cfg(unix)]
        let (crashed, aborted) = (std::os::unix::process::ExitStatusExt::signal(&status), 6);
        #[cfg(windows)]
        let (crashed, aborted) = (status.code(), 0xC000_0409_u32.cast_signed());
        assert_eq!(crashed, Some(aborted), "{status:?}");
    }
}
