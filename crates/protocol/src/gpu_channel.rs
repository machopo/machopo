//! The channel between the browser and a GPU process (Chromium's
//! `viz.mojom.VizMain` and `FrameSinkManager`, and the
//! `FrameSinkManagerClient` back, over the GPU process's channel): which
//! of an end's destinations takes which kind of message, and what goes on
//! it in place of what can't cross.
//!
//! The browser is the end that attaches handles and makes the shared
//! memory, and takes nothing the GPU process sends on trust: every message
//! the GPU process sends is bounded, read on the browser's IO thread as a
//! renderer's is.
//!
//! Viz as threads of the browser's process has no such channel: its
//! messages are moved, not serialized ([`crate::viz::VizSender`]).

use ipc::channel_end::ChannelEnd;
use ipc::core::channel::MAX_QUEUED_BYTES;
use ipc::endpoint::{Config, Platform};
use ipc::platform::Channel;
use serde::{Deserialize, Serialize};

use crate::viz::{
    ChildProcessId, CompositorFrameSinkClientMsg, CompositorFrameSinkMsg, DisplayMsg,
    FrameSinkClient, FrameSinkId, MAX_SHARED_IMAGE_BYTES, Mailbox, SinkGrant, VizInit, VizMsg,
};
use crate::{BoundedSharedBuffer, MaxWireLen};

/// The destinations at the GPU process's end: what the browser's messages
/// are for.
pub mod to_gpu {
    /// [`super::GpuInit`]: the first message, and only that one.
    pub const INIT: u32 = 0;
    /// [`super::ToGpu`], for Viz.
    pub const VIZ: u32 = 1;
    /// [`super::RendererChannel`]: a renderer process's channel to the GPU
    /// process.
    pub const RENDERER: u32 = 2;
    /// [`super::VSyncTick`]: the browser's display ticked, for Viz's
    /// `BeginFrame`s, while Viz wants its ticks
    /// (`crate::viz::VizHostMsg::NeedsVSync`).
    pub const VSYNC: u32 = 3;
    /// [`super::GpuDebug`]: what a debug URL asks of the GPU process.
    pub const DEBUG: u32 = 4;
    /// How many there are.
    pub const COUNT: u32 = 5;
}

/// The destinations at the browser's end: what the GPU process's messages
/// are for.
pub mod to_browser {
    /// [`crate::viz::VizHostMsg`], for the browser.
    pub const HOST: u32 = 0;
    /// [`super::ToClient`], for the client of a sink the browser
    /// registered.
    pub const CLIENT: u32 = 1;
    /// How many there are.
    pub const COUNT: u32 = 2;
}

/// The most bytes of shared memory the browser writes into for the GPU
/// process (its own compositor's tiles' pixels): past it, they go in the
/// message. As much as a renderer's channel has.
const REGION_LIMIT: usize = 64 << 20;

/// The most bytes of shared memory the browser makes for the GPU process
/// to write into: one copy of the output as large as a copy may be
/// ([`crate::viz::MAX_COPY_OUTPUT_BYTES`]), so a copy is in a region when
/// one is free and in the message otherwise.
const COPY_REGION_LIMIT: usize = 128 << 20;

/// How the browser's end of a GPU process's channel is made (`browser`),
/// and the GPU process's. Only the browser attaches handles, so it makes
/// the shared memory both ways; neither opens pipes to the other.
pub const fn config(browser: bool) -> Config {
    Config {
        destinations: if browser {
            to_browser::COUNT
        } else {
            to_gpu::COUNT
        },
        may_attach: browser,
        peer_may_attach: !browser,
        child_attaches_platform_handles: false,
        peer_may_open_pipes: false,
        region_limit: if browser {
            REGION_LIMIT
        } else {
            COPY_REGION_LIMIT
        },
        ring_limit: 0,
        ring_spare: 0,
        pulled_ring_limit: 0,
        pulled_ring_spare: 0,
        peer_region_limit: if browser { COPY_REGION_LIMIT } else { 0 },
        queue_limit: MAX_QUEUED_BYTES,
    }
}

/// What the GPU process starts with (Chromium's `VizMain`'s
/// `CreateGpuService` and `CreateFrameSinkManager` parameters): Viz's own,
/// and what it draws into.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub struct GpuInit {
    pub viz: VizInit,
    pub output: GpuOutput,
    /// Whether the browser sends its display's VSync ticks
    /// ([`to_gpu::VSYNC`]; Chromium's `ExternalBeginFrameSource`, as its
    /// `kCADisplayLinkInBrowser` has it): the window's display, which the
    /// browser has (macOS's display link is the window's view's).
    /// Otherwise Viz ticks itself, at 60 Hz.
    pub forwarded_vsync: bool,
}

/// Browser -> GPU process ([`to_gpu::VSYNC`]): the browser's display
/// ticked (Chromium's `BeginFrameArgs`' `frame_time` and `interval`):
/// `at` on the clock every process of the machine reads alike, so the GPU
/// process has the time on its own; `interval` until the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct VSyncTick {
    pub at: ipc::TimeTicks,
    pub interval: std::time::Duration,
}

/// What a GPU process draws into.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub enum GpuOutput {
    /// A texture of its own, this many physical pixels, which copies of
    /// the output are read back from: there is no platform window.
    Offscreen(gfx::Size),
    /// The browser's window, which stays in the browser's process: `size`
    /// physical pixels, `scale` of them a point of the platform's window
    /// (whatever `--scale` says), `background` where nothing is drawn yet.
    /// The GPU process draws into a layer of its own and tells the browser
    /// how to show it in the window
    /// ([`crate::viz::VizHostMsg::CaLayerParams`]); only macOS's can.
    /// `readback` is whether copies of the output are wanted (they cost
    /// the driver's framebuffer-only path).
    Window {
        size: gfx::Size,
        scale: f32,
        background: gfx::Color,
        readback: bool,
    },
}

/// Browser -> GPU process: a [`VizMsg`] as it crosses. A client's end
/// stays in the browser, so a sink is registered with its number and its
/// process alone; a shared image's pixels are a buffer of the browser's
/// own compositor's, which crosses in one of this channel's regions or in
/// the message. What a renderer process sends Viz doesn't come this way,
/// which the GPU process trusts, but by the renderer's own channel there
/// (`crate::frame_sink_channel`).
#[derive(Debug, Clone, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum ToGpu {
    /// A client's message to its sink, but a shared image's pixels.
    /// @boundary size=bounded(89MiB); retain=viz-surface; auth=browser
    FrameSink(FrameSinkId, CompositorFrameSinkMsg),
    /// `CompositorFrameSinkMsg::CreateSharedImage`, from the sink.
    /// @boundary size=bounded(256KiB); retain=viz-surface; auth=browser
    CreateSharedImage {
        frame_sink_id: FrameSinkId,
        mailbox: Mailbox,
        size: gfx::Size,
        pixels: BoundedSharedBuffer<MAX_SHARED_IMAGE_BYTES>,
    },
    Display(DisplayMsg),
    /// `VizMsg::RegisterFrameSinkId`, but the client's end.
    RegisterFrameSinkId(FrameSinkId, ChildProcessId),
    InvalidateFrameSinkId(FrameSinkId),
    RegisterFrameSinkHierarchy {
        parent: FrameSinkId,
        child: FrameSinkId,
    },
    UnregisterFrameSinkHierarchy {
        parent: FrameSinkId,
        child: FrameSinkId,
    },
    /// `VizMsg::Grant`: what the browser lets a renderer process do.
    Grant(ChildProcessId, SinkGrant),
}

impl ToGpu {
    /// `msg` as it crosses, and the client's end it brings with the sink,
    /// which stays; `None` for what doesn't cross: a renderer process's
    /// message (`VizMsg::FrameSinkFrom`, `RetiredAckFrom`), which goes by
    /// its own channel, and a shared image whose pixels are more than a
    /// tile's, which no compositor makes.
    pub fn from_viz_msg(msg: VizMsg) -> Option<(Self, Option<(FrameSinkId, FrameSinkClient)>)> {
        Some(match msg {
            VizMsg::FrameSink(
                frame_sink_id,
                CompositorFrameSinkMsg::CreateSharedImage {
                    mailbox,
                    size,
                    pixels,
                },
            ) => (
                Self::CreateSharedImage {
                    frame_sink_id,
                    mailbox,
                    size,
                    pixels: BoundedSharedBuffer::try_new(pixels).ok()?,
                },
                None,
            ),
            VizMsg::FrameSink(sink, msg) => (Self::FrameSink(sink, msg), None),
            VizMsg::FrameSinkFrom(..) | VizMsg::RetiredAckFrom(..) => return None,
            VizMsg::Grant(process, grant) => (Self::Grant(process, grant), None),
            VizMsg::Display(msg) => (Self::Display(msg), None),
            VizMsg::RegisterFrameSinkId(sink, process, client) => (
                Self::RegisterFrameSinkId(sink, process),
                Some((sink, client)),
            ),
            VizMsg::InvalidateFrameSinkId(sink) => (Self::InvalidateFrameSinkId(sink), None),
            VizMsg::RegisterFrameSinkHierarchy { parent, child } => {
                (Self::RegisterFrameSinkHierarchy { parent, child }, None)
            }
            VizMsg::UnregisterFrameSinkHierarchy { parent, child } => {
                (Self::UnregisterFrameSinkHierarchy { parent, child }, None)
            }
        })
    }

    /// The [`VizMsg`] the GPU process's Viz takes this as, a registered
    /// sink's client being `client`'s for it and the process it is of
    /// (what writes to the channel back).
    pub fn into_viz_msg(
        self,
        client: impl FnOnce(FrameSinkId, ChildProcessId) -> FrameSinkClient,
    ) -> VizMsg {
        match self {
            Self::FrameSink(sink, msg) => VizMsg::FrameSink(sink, msg),
            Self::CreateSharedImage {
                frame_sink_id,
                mailbox,
                size,
                pixels,
            } => VizMsg::FrameSink(
                frame_sink_id,
                CompositorFrameSinkMsg::CreateSharedImage {
                    mailbox,
                    size,
                    pixels: pixels.into_buffer().into(),
                },
            ),
            Self::Grant(process, grant) => VizMsg::Grant(process, grant),
            Self::Display(msg) => VizMsg::Display(msg),
            Self::RegisterFrameSinkId(sink, process) => {
                VizMsg::RegisterFrameSinkId(sink, process, client(sink, process))
            }
            Self::InvalidateFrameSinkId(sink) => VizMsg::InvalidateFrameSinkId(sink),
            Self::RegisterFrameSinkHierarchy { parent, child } => {
                VizMsg::RegisterFrameSinkHierarchy { parent, child }
            }
            Self::UnregisterFrameSinkHierarchy { parent, child } => {
                VizMsg::UnregisterFrameSinkHierarchy { parent, child }
            }
        }
    }
}

/// Browser -> GPU process (`to_gpu::RENDERER`): the GPU process's end of a
/// renderer process's channel to it (`crate::frame_sink_channel`), which
/// the browser makes as the renderer starts, before it tells Viz anything
/// of the process's; what comes by it is `process`'s.
#[derive(Debug, Serialize, Deserialize, MaxWireLen)]
#[serde(bound = "")]
pub struct RendererChannel<P: Platform = Channel> {
    pub process: ChildProcessId,
    pub end: ChannelEnd<P>,
}

/// Browser -> GPU process (`to_gpu::DEBUG`): what a debug URL typed in the
/// browser asks of the GPU process (Chromium's `GpuService`'s `Crash` and
/// `Hang`, for `chrome://gpucrash` and `chrome://gpuhang`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum GpuDebug {
    /// It crashes: it ends abnormally, there and then.
    Crash,
    /// Its `CrGpuMain` hangs, never to take another command, and its
    /// watchdog ends it.
    Hang,
}

/// GPU process -> browser: what Viz tells a sink's client
/// (`viz.mojom.CompositorFrameSinkClient`), with the sink's number, for
/// the browser to take to the client's end it kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub struct ToClient {
    pub frame_sink_id: FrameSinkId,
    pub msg: CompositorFrameSinkClientMsg,
}
