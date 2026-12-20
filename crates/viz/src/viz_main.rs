//! Viz in a process of its own, the GPU process (Chromium's `VizMainImpl`,
//! with the `GpuServiceImpl` and `FrameSinkManagerImpl` it starts): the
//! process's one IO thread reads the channel to the browser and posts what
//! comes to Viz's queue; Viz's threads are the same as in the browser's
//! process, and send the browser what they tell it by the channel
//! themselves.
//!
//! What the browser sends is trusted here: the browser checked what its
//! renderers sent before it sent it on.

use std::sync::Arc;

use crossbeam_channel::Sender;
use ipc::core::channel::Gone;
use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Handler, IoLoop, Received};
use ipc::platform::Channel;
use protocol::control_channel::{ChannelLink, send_over};
use protocol::gpu_channel::{self, GpuInit, GpuOutput, ToClient, ToGpu, to_browser, to_gpu};
use protocol::viz::{DisplayMsg, FrameSinkClient, VizHostMsg, VizMsg};

use crate::thread::FrameSinkManagerClient;
use crate::{GpuSharedImages, SoftwareVSyncSource, WgpuRenderer};

/// How a GPU process ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuExit {
    /// Viz ended as its channel did: the browser closed it, or went.
    Ended,
    /// It could not start: no IO thread, or no Viz thread.
    NotStarted,
}

/// The IO thread's side of the channel: what the browser says Viz starts
/// with, then each message to Viz.
struct GpuChannel {
    /// Where the first message goes; none once it came.
    init: Option<Sender<GpuInit>>,
    /// Viz's queue; none once the channel is over.
    viz: Option<Sender<VizMsg>>,
    link: ChannelLink,
}

impl Handler<Channel> for GpuChannel {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        match message.destination() {
            to_gpu::INIT => {
                // Once: Viz starts with what it was told first.
                let init = self.init.take().ok_or(BadMessage::Rejected)?;
                let first = message.decode::<GpuInit>()?;
                if init.send(first).is_err() {
                    tracing::debug!("the GPU process ended before Viz started");
                }
            }
            to_gpu::VIZ => {
                let msg = message.decode::<ToGpu>()?;
                let _span = trace_event::trace_event!("GpuChannel::OnMessage");
                let link = &self.link;
                let msg =
                    msg.into_viz_msg(|frame_sink_id| client_over(link.clone(), frame_sink_id));
                // Viz gone: the process is ending.
                if let Some(viz) = &self.viz
                    && viz.send(msg).is_err()
                {
                    tracing::debug!("a message for Viz after it ended");
                }
            }
            _ => return Err(BadMessage::Rejected),
        }
        Ok(())
    }

    fn gone(&mut self, gone: Gone) {
        // No browser: nothing to draw for. Whoever waits for the first
        // message hears there is none; Viz, if it runs, finishes what it
        // drew, lets go of its device and ends; the IO thread is stopped
        // once it has.
        tracing::debug!(?gone, "the channel to the browser is over");
        self.init = None;
        if let Some(viz) = self.viz.take()
            && viz.send(VizMsg::Display(DisplayMsg::Shutdown)).is_err()
        {
            tracing::debug!("Viz had ended before its channel");
        }
    }
}

/// A sink's client as the GPU process has it: what Viz tells it goes to
/// the browser, with the sink's number, for the client's end there.
fn client_over(link: ChannelLink, frame_sink_id: protocol::viz::FrameSinkId) -> FrameSinkClient {
    FrameSinkClient::new(move |msg| {
        if send_over(&link, to_browser::CLIENT, &ToClient { frame_sink_id, msg }).is_err() {
            tracing::debug!(
                ?frame_sink_id,
                "a sink's client's message after the channel"
            );
        }
    })
}

/// Runs Viz in this process until its channel is over: `channel` is the
/// process's end of the channel to its browser
/// (`ipc::platform::inherited`). Returns on the thread it was called on,
/// once Viz's threads and the IO thread are over.
pub fn run_gpu_process(channel: Channel) -> GpuExit {
    let (link, endpoint) = endpoint::endpoint(channel, gpu_channel::config(false));
    let Some((io, io_handle)) = IoLoop::new() else {
        return GpuExit::NotStarted;
    };
    // Viz's queue, as in the browser's process: what comes is the
    // browser's, which has checked it, and is read as it comes.
    let (to_viz, from_browser) = crossbeam_channel::unbounded();
    // The one first message.
    let (init, first) = crossbeam_channel::bounded(1);
    io_handle.serve(
        endpoint,
        GpuChannel {
            init: Some(init),
            viz: Some(to_viz),
            link: link.clone(),
        },
    );
    // Chromium's `Chrome_ChildIOThread`.
    let Ok(io_thread) = std::thread::Builder::new()
        .name("Chrome_ChildIOThread".into())
        .spawn(move || io.run())
    else {
        return GpuExit::NotStarted;
    };
    tracing::info!("the GPU process has its channel");
    let exit = match first.recv() {
        Ok(GpuInit { viz, output }) => {
            let host_link = link.clone();
            let host: FrameSinkManagerClient = Arc::new(move |msg: VizHostMsg| {
                if send_over(&host_link, to_browser::HOST, &msg).is_err() {
                    tracing::debug!("Viz's message to the browser after the channel");
                }
            });
            let GpuOutput::Offscreen(size) = output;
            // Viz's own `BeginFrame`s, at 60 Hz: there is no display here.
            match crate::spawn_viz_compositor_thread_with_vsync(
                from_browser,
                viz,
                host,
                Box::new(SoftwareVSyncSource::default_60hz()),
                move || WgpuRenderer::offscreen(size, GpuSharedImages::new()),
            ) {
                Ok(viz_thread) => {
                    tracing::info!("Viz has started in the GPU process");
                    // Viz that panicked has ended all the same.
                    drop(viz_thread.join());
                    GpuExit::Ended
                }
                Err(_) => GpuExit::NotStarted,
            }
        }
        // The browser went before it said how to start.
        Err(crossbeam_channel::RecvError) => GpuExit::Ended,
    };
    // Viz is over: the browser hears it by the channel.
    link.close();
    io_handle.stop();
    drop(io_thread.join());
    exit
}
