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

use ipc::core::channel::MAX_QUEUED_BYTES;
use ipc::endpoint::{Config, DirectEnd, Platform};
use ipc::platform::Channel;
use serde::{Deserialize, Serialize};

use crate::viz::{
    ChildProcessId, CompositorFrameSinkClientMsg, CompositorFrameSinkMsg, DisplayMsg,
    FrameSinkClient, FrameSinkId, MAX_VIDEO_IMAGE_BYTES, Mailbox, SharedImageFormat, SinkGrant,
    VizInit, VizMsg,
};
use crate::webgl::WebGlAsk;
use crate::{BoundedSharedBuffer, BoundedVec, MaxWireLen};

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
    /// [`super::BufferReleased`]: the window's compositor is done with a
    /// buffer the GPU process draws the window into.
    pub const PRESENTATION: u32 = 5;
    /// [`crate::memory_instrumentation::MemoryDumpRequest`]: what the GPU
    /// process uses memory for.
    pub const MEMORY: u32 = 6;
    /// How many there are.
    pub const COUNT: u32 = 7;
}

/// The destinations at the browser's end: what the GPU process's messages
/// are for.
pub mod to_browser {
    /// [`crate::viz::VizHostMsg`], for the browser.
    pub const HOST: u32 = 0;
    /// [`super::ToClient`], for the client of a sink the browser
    /// registered.
    pub const CLIENT: u32 = 1;
    /// [`super::PresentationMsg`]: what the GPU process draws the window
    /// into, for the browser to show.
    pub const PRESENTATION: u32 = 2;
    /// [`crate::memory_instrumentation::MemoryDumpAnswer`], once for each
    /// [`super::to_gpu::MEMORY`].
    pub const MEMORY: u32 = 3;
    /// How many there are.
    pub const COUNT: u32 = 4;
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
/// and the GPU process's. The browser attaches handles, so it makes the
/// shared memory both ways; neither opens pipes to the other. The GPU
/// process attaches one kind, where the platform lets it: the buffer it
/// drew the window into ([`DmabufBuffer`]), for the browser to hand the
/// window's compositor, which the browser checks is fit for that before
/// it does.
pub const fn config(browser: bool) -> Config {
    Config {
        destinations: if browser {
            to_browser::COUNT
        } else {
            to_gpu::COUNT
        },
        may_attach: browser,
        peer_may_attach: !browser,
        child_attaches_platform_handles: true,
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
        large_regions: None,
        queue_limit: MAX_QUEUED_BYTES,
    }
}

/// What the GPU process starts with (Chromium's `VizMain`'s
/// `CreateGpuService` and `CreateFrameSinkManager` parameters): Viz's own,
/// and what it draws into.
#[derive(Debug, Serialize, Deserialize, MaxWireLen)]
pub struct GpuInit {
    pub viz: VizInit,
    pub output: GpuOutput,
    /// What the browser's window shows of this GPU process, on Windows.
    pub surfaces: Option<CompositionSurfaces>,
    /// Whether the browser sends its display's VSync ticks
    /// ([`to_gpu::VSYNC`]; Chromium's `ExternalBeginFrameSource`, as its
    /// `kCADisplayLinkInBrowser` has it): the window's display, which the
    /// browser has (macOS's display link is the window's view's).
    /// Otherwise Viz ticks itself, at 60 Hz.
    pub forwarded_vsync: bool,
    pub preferences: GpuPreferences,
}

/// What a GPU process may have drivers do besides draw the browser's window
/// (Chromium's `gpu::GpuPreferences`): nothing, unless the browser says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, MaxWireLen)]
pub struct GpuPreferences {
    /// Whether the renderers may have its GPU decode their videos
    /// ([`crate::video_decoder`]; Chromium's
    /// `disable_accelerated_video_decode`, the other way round).
    pub decodes_videos: bool,
    /// By what it may draw WebGL.
    pub webgl: WebGlDrivers,
    /// By what it may draw the renderers' tiles.
    pub gpu_raster: GpuRasterDrivers,
}

/// The drivers that pages' tiles may be drawn by ([`crate::gpu_raster`];
/// Chromium's `--disable-gpu-rasterization` and
/// `--enable-gpu-rasterization`). By none, the renderers draw them on the CPU,
/// as they do till the GPU process says that it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize, MaxWireLen)]
pub enum GpuRasterDrivers {
    #[default]
    Off,
    /// A GPU's.
    Gpu,
    /// Also one that draws on the CPU, which is slower at it than the renderers
    /// are: for tests. They look at what is drawn, so the GPU process draws
    /// nothing till it can draw tiles, too.
    Any,
}

/// The drivers that WebGL may be drawn by, where they are good enough for it
/// (Chromium's `--disable-webgl` and `--enable-unsafe-swiftshader`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize, MaxWireLen)]
pub enum WebGlDrivers {
    /// None: there is no WebGL.
    #[default]
    Off,
    /// A GPU's. On Windows also WARP's, which draws on the CPU, where there is no GPU: it
    /// is the system's own, and kept up with it.
    Gpu,
    /// Also one that draws on the CPU, as where there is no GPU: for tests, as it is
    /// slow, and a page's shaders are compiled to machine code by it.
    Any,
}

/// Browser -> GPU process ([`to_gpu::VSYNC`]): the browser's display
/// ticked (Chromium's `BeginFrameArgs`' `frame_time` and `interval`):
/// `at` on the clock every process of the machine reads alike, so the GPU
/// process has the time on its own; the display's last `refresh` before it,
/// on the same; `interval` until the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct VSyncTick {
    pub at: ipc::TimeTicks,
    pub refresh: ipc::TimeTicks,
    pub interval: std::time::Duration,
}

/// What a GPU process draws into.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub enum GpuOutput {
    /// A texture of its own, this many physical pixels, which copies of
    /// the output are read back from: there is no platform window.
    Offscreen(gfx::Size),
    /// The browser's window, which stays in the browser's process: `size`
    /// physical pixels, `scale` of them a point of the platform's window
    /// (whatever `--scale` says), `background` where nothing is drawn yet.
    /// On macOS the GPU process draws into a layer of its own and tells
    /// the browser how to show it in the window
    /// ([`crate::viz::VizHostMsg::CaLayerParams`]); on Linux into buffers
    /// it shares with the browser, which shows them
    /// ([`to_browser::PRESENTATION`]), made as `dmabuf` says; on Windows
    /// into the surfaces the browser gave it ([`GpuInit::surfaces`]),
    /// which the window shows once it has drawn a frame
    /// ([`PresentationMsg::FirstFrame`]). `readback`
    /// is whether copies of the output are wanted (they cost the driver's
    /// framebuffer-only path).
    Window {
        size: gfx::Size,
        scale: f32,
        background: gfx::Color,
        readback: bool,
        dmabuf: Option<Box<DmabufTarget>>,
    },
}

/// The composition surfaces a window shows on Windows, by their handles
/// (`DCompositionCreateSurfaceHandle`), for one GPU process to make its
/// swap chains on: each takes one, and keeps a process's after it has gone,
/// so the next GPU process gets others.
#[derive(Debug, Serialize, Deserialize, MaxWireLen)]
pub struct CompositionSurfaces {
    /// The output, as large as the window.
    pub content: ipc::platform_handle::PlatformHandle,
    /// One pixel, the color where nothing is drawn yet.
    pub backdrop: ipc::platform_handle::PlatformHandle,
}

/// What the window's compositor takes a GPU process's buffers as (a
/// Wayland compositor's default `zwp_linux_dmabuf_feedback_v1`, as the
/// browser read it as it opened the window; Chromium's
/// `WaylandBufferManagerGpu::Initialize`): the GPU it composites on, and
/// the layouts of XRGB8888 it takes from that GPU. A buffer drawn on
/// another GPU is taken only in a linear layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct DmabufTarget {
    /// `None` where the compositor's GPU isn't one on PCI.
    pub device: Option<PciAddress>,
    pub modifiers: DrmModifiers,
}

/// Where a GPU is on the PCI bus: as Linux names it in sysfs
/// (`0000:c1:00.0`), and wgpu its adapter (`AdapterInfo::device_pci_bus_id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct PciAddress {
    pub domain: u32,
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

impl PciAddress {
    /// `domain:bus:device.function`, in hexadecimal (the function a
    /// digit): `None` for anything else.
    pub fn parse(text: &str) -> Option<Self> {
        let (domain, rest) = text.split_once(':')?;
        let (bus, rest) = rest.split_once(':')?;
        let (device, function) = rest.split_once('.')?;
        // Digits alone: `from_str_radix` would take a sign too.
        let hex = |digits: &str, max_len: usize| -> Option<u32> {
            if digits.is_empty()
                || digits.len() > max_len
                || !digits.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return None;
            }
            u32::from_str_radix(digits, 16).ok()
        };
        Some(Self {
            domain: hex(domain, 8)?,
            bus: u8::try_from(hex(bus, 2)?).ok()?,
            // Five bits, and three: what the bus has room for.
            device: u8::try_from(hex(device, 2)?).ok().filter(|d| *d < 32)?,
            function: u8::try_from(hex(function, 1)?).ok().filter(|f| *f < 8)?,
        })
    }
}

impl std::fmt::Display for PciAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:04x}:{:02x}:{:02x}.{:x}",
            self.domain, self.bus, self.device, self.function
        )
    }
}

/// The most layouts a [`DrmModifiers`] holds: as many as a fixed array
/// serializes as, more than a GPU has for one format (8 on an AMD one,
/// LINEAR among them).
pub const MAX_DRM_MODIFIERS: usize = 32;

/// `DRM_FORMAT_MOD_LINEAR`: rows one after another, which every GPU reads.
pub const DRM_FORMAT_MOD_LINEAR: u64 = 0;

/// `DRM_FORMAT_MOD_INVALID`: no layout said, the driver's own.
pub const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

/// Layouts of a buffer's memory (Linux's DRM format modifiers), each once,
/// [`MAX_DRM_MODIFIERS`] at most; never [`DRM_FORMAT_MOD_INVALID`], which
/// a buffer one process makes for another can't have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct DrmModifiers {
    list: [u64; MAX_DRM_MODIFIERS],
    len: u8,
}

impl DrmModifiers {
    /// The layouts of `modifiers` but [`DRM_FORMAT_MOD_INVALID`], each
    /// once, as many as fit: [`DRM_FORMAT_MOD_LINEAR`] first if it is
    /// among them, so it is never what is left out.
    pub fn new(modifiers: impl IntoIterator<Item = u64>) -> Self {
        let mut all: Vec<u64> = modifiers
            .into_iter()
            .filter(|modifier| *modifier != DRM_FORMAT_MOD_INVALID)
            .collect();
        all.sort_unstable_by_key(|modifier| (*modifier != DRM_FORMAT_MOD_LINEAR, *modifier));
        all.dedup();
        let mut out = Self {
            list: [0; MAX_DRM_MODIFIERS],
            len: 0,
        };
        for (slot, modifier) in out.list.iter_mut().zip(all) {
            *slot = modifier;
            out.len = out.len.saturating_add(1);
        }
        out
    }

    /// Only the linear layout.
    pub fn linear() -> Self {
        Self::new([DRM_FORMAT_MOD_LINEAR])
    }

    pub fn as_slice(&self) -> &[u64] {
        // A count past the array (read off the wire) is the whole array.
        self.list.get(..usize::from(self.len)).unwrap_or(&self.list)
    }

    pub fn contains(&self, modifier: u64) -> bool {
        self.as_slice().contains(&modifier)
    }
}

/// A buffer the GPU process draws the window into, by its number: unique
/// among the buffers one GPU process has made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct BufferId(pub u32);

/// The most planes a buffer has (a format with a modifier's compression
/// data has 2 or 3; `zwp_linux_buffer_params_v1` takes 4).
pub const MAX_BUFFER_PLANES: usize = 4;

/// One plane of a buffer: where it is in the buffer's memory, and how
/// many bytes apart its rows are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct BufferPlane {
    pub offset: u32,
    pub stride: u32,
}

/// A buffer the GPU process made to draw the window into (Chromium's
/// `WaylandBufferManagerHost::CreateDmabufBasedBuffer`): its memory, a
/// dmabuf, which crosses with the message; `size` pixels of XRGB8888,
/// laid out as `modifier` says, in `planes`. What the GPU process says of
/// it isn't trusted: the browser checks it before the compositor gets it.
#[derive(Debug, Serialize, Deserialize, MaxWireLen)]
pub struct DmabufBuffer {
    pub id: BufferId,
    pub dmabuf: ipc::platform_handle::PlatformHandle,
    pub size: gfx::Size,
    pub modifier: u64,
    pub planes: BoundedVec<BufferPlane, MAX_BUFFER_PLANES>,
}

/// GPU process -> browser ([`to_browser::PRESENTATION`]): what it draws the
/// window into, for the browser to show, taken on the browser's IO thread
/// as it comes: the buffers a Wayland window's are (Chromium's
/// `ozone.mojom.WaylandBufferManagerHost`), or that there is a frame in the
/// surfaces the browser gave it.
#[derive(Debug, Serialize, Deserialize, MaxWireLen)]
pub enum PresentationMsg {
    /// A new buffer, not shown yet.
    CreateBuffer(DmabufBuffer),
    /// Show this buffer, the frame in it drawn (or being drawn, the
    /// compositor waiting for it): the GPU process draws into it again
    /// only once the browser says the compositor is done with it
    /// ([`BufferReleased`]).
    Present(BufferId),
    /// The buffer is gone: the GPU process never draws into it again.
    DestroyBuffer(BufferId),
    /// The first frame is in [`GpuInit::surfaces`]: the window shows them
    /// from now on, in place of what it showed.
    FirstFrame,
}

/// Browser -> GPU process ([`to_gpu::PRESENTATION`]): the window's
/// compositor is done with this buffer (`wl_buffer.release`): the GPU
/// process may draw into it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct BufferReleased(pub BufferId);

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
    /// @boundary size=bounded(16MiB); retain=viz-surface; auth=browser
    CreateSharedImage {
        frame_sink_id: FrameSinkId,
        mailbox: Mailbox,
        size: gfx::Size,
        format: SharedImageFormat,
        pixels: BoundedSharedBuffer<MAX_VIDEO_IMAGE_BYTES>,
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
    /// `VizMsg::AnswersWebGl`: whether there may be a context that was asked for.
    AnswersWebGl(WebGlAsk, bool),
}

impl ToGpu {
    /// `msg` as it crosses, and the client's end it brings with the sink,
    /// which stays; `None` for what doesn't cross: a renderer process's
    /// message (`VizMsg::FrameSinkFrom`, `RetiredAckFrom`, `GpuRasterFrom`),
    /// which goes by its own channel, and a shared image whose pixels are more than a
    /// video's picture's, which no compositor makes.
    pub fn from_viz_msg(msg: VizMsg) -> Option<(Self, Option<(FrameSinkId, FrameSinkClient)>)> {
        Some(match msg {
            VizMsg::FrameSink(
                frame_sink_id,
                CompositorFrameSinkMsg::CreateSharedImage {
                    mailbox,
                    size,
                    format,
                    pixels,
                },
            ) => (
                Self::CreateSharedImage {
                    frame_sink_id,
                    mailbox,
                    size,
                    format,
                    pixels: BoundedSharedBuffer::try_new(pixels).ok()?,
                },
                None,
            ),
            VizMsg::FrameSink(sink, msg) => (Self::FrameSink(sink, msg), None),
            VizMsg::FrameSinkFrom(..)
            | VizMsg::RetiredAckFrom(..)
            | VizMsg::GpuRasterClient(..)
            | VizMsg::GpuRasterFrom(..) => return None,
            VizMsg::Grant(process, grant) => (Self::Grant(process, grant), None),
            VizMsg::AnswersWebGl(ask, may) => (Self::AnswersWebGl(ask, may), None),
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
                format,
                pixels,
            } => VizMsg::FrameSink(
                frame_sink_id,
                CompositorFrameSinkMsg::CreateSharedImage {
                    mailbox,
                    size,
                    format,
                    pixels: pixels.into_buffer().into(),
                },
            ),
            Self::Grant(process, grant) => VizMsg::Grant(process, grant),
            Self::AnswersWebGl(ask, may) => VizMsg::AnswersWebGl(ask, may),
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
    pub end: DirectEnd<P>,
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A PCI address reads as sysfs and wgpu write one, and writes back the
    /// same; anything else, or past what the bus has room for, is none.
    #[test]
    fn a_pci_address_is_read_as_written() {
        let address = PciAddress::parse("0000:c1:00.0").unwrap();
        assert_eq!(address.to_string(), "0000:c1:00.0");
        assert_eq!(
            PciAddress::parse("10000:0a:1f.7").map(|a| a.to_string()),
            Some("10000:0a:1f.7".to_owned())
        );
        for bad in [
            "",
            "0000:c1:00",
            "0000:c1.00.0",
            "0000:c1:00.8",
            "0000:c1:20.0",
            "0000:100:00.0",
            "0000:c1:00.00",
            "000000000:c1:00.0",
            "0000:+1:00.0",
            "0000:c1:00.0.0",
            "0000:g1:00.0",
        ] {
            assert_eq!(PciAddress::parse(bad), None, "{bad}");
        }
    }

    /// The layouts a GPU process is told of: each once, without the
    /// invalid one, linear first so it is never what is left out of a
    /// list too long.
    #[test]
    fn layouts_are_told_once_linear_first_as_many_as_fit() {
        let told = DrmModifiers::new([7, DRM_FORMAT_MOD_INVALID, 3, 7, DRM_FORMAT_MOD_LINEAR]);
        assert_eq!(told.as_slice(), [DRM_FORMAT_MOD_LINEAR, 3, 7]);
        assert!(told.contains(3));
        assert!(!told.contains(DRM_FORMAT_MOD_INVALID));
        let many = DrmModifiers::new((1..=40).chain([DRM_FORMAT_MOD_LINEAR]));
        assert_eq!(many.as_slice().len(), MAX_DRM_MODIFIERS);
        assert_eq!(many.as_slice().first(), Some(&DRM_FORMAT_MOD_LINEAR));
        assert_eq!(DrmModifiers::linear().as_slice(), [DRM_FORMAT_MOD_LINEAR]);
        // A count past the array, as a message may say: the array.
        let past = DrmModifiers {
            list: [5; MAX_DRM_MODIFIERS],
            len: u8::MAX,
        };
        assert_eq!(past.as_slice().len(), MAX_DRM_MODIFIERS);
    }
}
