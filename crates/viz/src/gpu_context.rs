//! The GPU a process draws with: one wgpu instance, and one device on it
//! that every renderer and every client's shared images share (Chromium's
//! GPU process, whose one `GpuChannelManager` and shared context serve
//! every compositor). Made the first time something draws, kept until the
//! process ends: making it takes about 180 ms, and a test binary opens a
//! browser many times. When the device is lost it is made again, as a new
//! generation, and whoever drew on the old one moves to the new one.
//!
//! The adapter is a GPU wherever there is one, else the CPU one wgpu falls
//! back to (WARP on Windows, Mesa's lavapipe or llvmpipe on Linux), as
//! Chrome takes the GPU, else SwiftShader. `MACHOPO_GPU_ADAPTER=cpu` takes the
//! CPU one even with a GPU: to reproduce a machine without one, and to
//! test that path.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use base::memory_dump::{self, Amount, Answer, Counted, Kind, MemoryDumpProvider, Source};
use gfx::{PredefinedColorSpace, Size};
use protocol::SharedBuffer;
use protocol::viz::{BlendMode, I420Layout, MAX_TEXTURE_SIZE, chroma_size};
use viz_platform::DeviceNeeds;

use crate::display::{PixelBytes, Pixels};
use crate::gpu_texture::Texture;
use crate::picture_reader::PlanePipelines;
use crate::video::{PICTURE_WGSL, UploadedVideo, VIDEO_WGSL};
use crate::video_converter::{CONVERTED_FORMAT, ConverterPipelines};
use crate::webgl_converter::WebGlConverter;
use crate::wgpu_renderer::{
    AlphaType, DISPLAY_P3_WGSL, QUAD_WGSL, QuadShader, SHADER, SurfaceOrigin, UploadedResource,
    Vertex,
};

/// The environment variable that picks the adapter: `cpu` for the CPU
/// one; unset, empty or `gpu` for a GPU when there is one.
pub const ADAPTER_ENV: &str = "MACHOPO_GPU_ADAPTER";

/// Which adapter to take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdapterPreference {
    /// A GPU, the CPU adapter if there is none.
    Gpu,
    /// Only the CPU adapter.
    Cpu,
}

impl AdapterPreference {
    /// What [`ADAPTER_ENV`] asks for.
    pub fn from_env() -> Self {
        Self::parse(std::env::var(ADAPTER_ENV).ok().as_deref())
    }

    fn parse(value: Option<&str>) -> Self {
        match value {
            Some("cpu") => Self::Cpu,
            None | Some("" | "gpu") => Self::Gpu,
            Some(other) => {
                tracing::warn!(
                    value = other,
                    "viz: {ADAPTER_ENV} is `cpu` or `gpu`; taking a GPU"
                );
                Self::Gpu
            }
        }
    }
}

/// Of adapters of `types` with PCI addresses `pci_bus_ids` (in the order
/// they were found), the one to take for `preference`: a GPU at `on`, the
/// address of the GPU that shows what is drawn, if there is one (as
/// Chromium's Ozone/Wayland takes the compositor's render node); else as
/// [`pick_adapter`] picks.
pub(crate) fn pick_adapter_on(
    types: &[wgpu::DeviceType],
    pci_bus_ids: &[&str],
    preference: AdapterPreference,
    on: Option<&str>,
) -> Option<usize> {
    let at = |(t, id): (&wgpu::DeviceType, &&str)| {
        *t != wgpu::DeviceType::Cpu && on.is_some_and(|on| on == *id)
    };
    if preference == AdapterPreference::Gpu
        && let Some(i) = types.iter().zip(pci_bus_ids).position(at)
    {
        return Some(i);
    }
    pick_adapter(types, preference)
}

/// Of adapters of `types` (in the order they were found), the one to take
/// for `preference`: the GPU most likely the fastest (a discrete one, an
/// integrated one, one of unknown type, a virtual one), the first of each
/// kind; else the first CPU adapter. With [`AdapterPreference::Cpu`], only
/// a CPU adapter.
pub(crate) fn pick_adapter(
    types: &[wgpu::DeviceType],
    preference: AdapterPreference,
) -> Option<usize> {
    let rank = |t: wgpu::DeviceType| match (preference, t) {
        (AdapterPreference::Cpu, wgpu::DeviceType::Cpu) => Some(0),
        (AdapterPreference::Cpu, _) => None,
        (_, wgpu::DeviceType::DiscreteGpu) => Some(0),
        (_, wgpu::DeviceType::IntegratedGpu) => Some(1),
        (_, wgpu::DeviceType::Other) => Some(2),
        (_, wgpu::DeviceType::VirtualGpu) => Some(3),
        (_, wgpu::DeviceType::Cpu) => Some(4),
    };
    types
        .iter()
        .enumerate()
        .filter_map(|(i, &t)| Some((rank(t)?, i)))
        .min()
        .map(|(_, i)| i)
}

/// The backends drawn with: each platform's own, with its CPU adapter.
/// Windows' Direct3D 12, as Chromium draws with Direct3D there (WARP is a
/// Direct3D adapter); Metal on macOS; Vulkan on Linux, with GL where there
/// is no Vulkan driver (Mesa's lavapipe is Vulkan, its llvmpipe GL). Every
/// backend wgpu has takes about 190 ms to list on Windows, Direct3D 12
/// alone about 117.
pub const BACKENDS: wgpu::Backends = if cfg!(windows) {
    wgpu::Backends::DX12
} else if cfg!(target_os = "macos") {
    wgpu::Backends::METAL
} else {
    wgpu::Backends::VULKAN.union(wgpu::Backends::GL)
};

static INSTANCE: OnceLock<wgpu::Instance> = OnceLock::new();

/// The process's wgpu instance, made with `descriptor` (on [`BACKENDS`])
/// by the first caller: a window's, with its display (which some backends
/// need for its surfaces).
pub fn instance_with(descriptor: impl FnOnce() -> wgpu::InstanceDescriptor) -> wgpu::Instance {
    INSTANCE
        .get_or_init(|| {
            let mut descriptor = descriptor();
            descriptor.backends = BACKENDS;
            // A debug build's shaders with debug information, which nobody
            // reads: the system's compiler can't make it in the GPU
            // process's sandbox (it has the system's cryptography name it),
            // and every shader it failed to make would be one not drawn
            // with. Out of the sandbox too, so that the shaders are the same.
            if cfg!(windows) {
                descriptor.flags.remove(wgpu::InstanceFlags::DEBUG);
            }
            if let Some(kind) = wgpu::Dx12SwapchainKind::from_env() {
                descriptor.backend_options.dx12.presentation_system = kind;
            }
            wgpu::Instance::new(descriptor)
        })
        .clone()
}

/// The process's wgpu instance, made with no display if there is none yet.
pub fn instance() -> wgpu::Instance {
    instance_with(wgpu::InstanceDescriptor::new_without_display_handle)
}

/// The device every renderer draws with, and what drawing needs on it.
pub(crate) struct GpuContext {
    /// Which device this is, counting from 0: what was put on another
    /// isn't drawn.
    pub(crate) generation: u64,
    /// What the window it was made for needs of it.
    needs: DeviceNeeds,
    /// Its adapter is the CPU's, as there was no GPU's to pick.
    pub(crate) found_no_gpu: bool,
    /// Set when the device is lost, by wgpu's callback (on whichever thread
    /// polls it) or by `lose`.
    pub(crate) lost: Arc<AtomicBool>,
    pub(crate) adapter: wgpu::Adapter,
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    pub(crate) bind_group_layout: wgpu::BindGroupLayout,
    /// A video's planes, and their sampler (group 0 of its quads' shader).
    video_layout: wgpu::BindGroupLayout,
    /// What a quad is drawn by besides its vertices (group 1 of the quads'
    /// shaders: a pass's color matrices, how a video's planes are drawn),
    /// and how far apart each quad's is in their buffer.
    pub(crate) uniforms_layout: wgpu::BindGroupLayout,
    pub(crate) uniform_stride: u64,
    pub(crate) sampler: wgpu::Sampler,
    pub(crate) linear_sampler: wgpu::Sampler,
    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    /// Of the quads mixed with a copy of what is there.
    mix_layout: wgpu::PipelineLayout,
    /// A video's quads' fragment shader and layout, made when one is first
    /// drawn: few pages have any.
    video_shader: OnceLock<(wgpu::ShaderModule, wgpu::PipelineLayout)>,
    /// What a picture is read back by, made when one first is.
    plane_pipelines: OnceLock<PlanePipelines>,
    /// What a video's picture is made RGB by for WebGL, made when one first is.
    converter_pipelines: OnceLock<ConverterPipelines>,
    /// What makes what WebGL drew a canvas's picture, made when one first is.
    canvas_converter: OnceLock<WebGlConverter>,
    /// And what makes a canvas's picture what WebGL's textures get.
    texture_converter: OnceLock<WebGlConverter>,
    /// The quads' pipeline for each output format drawn to.
    pipelines: Mutex<HashMap<PipelineKey, wgpu::RenderPipeline>>,
    /// 1x1 opaque white, used for solid color quads.
    pub(crate) white: UploadedResource,
    /// Held by whoever submits, and by a renderer while it configures its
    /// surface: wgpu fails `Surface::configure` if another thread submits
    /// while it waits for the GPU to go idle. (Chromium's GPU scheduler
    /// runs shared image and display work in turn, never at once.)
    pub(crate) submit_lock: Arc<Mutex<()>>,
    /// The copies into textures of pixels that came in shared memory,
    /// waiting for the next submit ([`GpuContext::take_staged`]): each
    /// from a buffer the pixels were copied into, once, straight out of
    /// the memory they were drawn in.
    staged: Mutex<Option<wgpu::CommandEncoder>>,
    /// The textures of shared images let go, for the next ones.
    pub(crate) pool: Arc<TexturePool>,
    /// Cloned for each of what [`GpuContext::drop_once_read`] has yet to
    /// drop, and dropped with it: wgpu does that, on whatever thread finds
    /// that the GPU has read it.
    being_read: Arc<()>,
}

/// What tells one of the quads' pipelines from another.
type PipelineKey = (wgpu::TextureFormat, QuadShader, BlendMode);

/// The bytes of what a quad is drawn by besides its vertices: its color
/// matrices', the longest.
pub(crate) const QUAD_UNIFORM_SIZE: u64 =
    std::mem::size_of::<crate::filters::QuadMatrices>() as u64;

const _: () =
    assert!(std::mem::size_of::<crate::video::VideoUniform>() as u64 <= QUAD_UNIFORM_SIZE);

/// How a quad is combined with what is there, both of them premultiplied.
enum Blending {
    /// By the GPU itself.
    Fixed(wgpu::BlendState),
    /// By the quads' shader (`fs_mix`), from a copy of what is there: its
    /// `mix_mode`.
    Mixed(f64),
}

impl Blending {
    fn of(blend: BlendMode) -> Self {
        use wgpu::{BlendComponent, BlendFactor, BlendOperation, BlendState};
        let add = |src_factor, dst_factor| BlendComponent {
            src_factor,
            dst_factor,
            operation: BlendOperation::Add,
        };
        let both = |component| BlendState {
            color: component,
            alpha: component,
        };
        match blend {
            BlendMode::SrcOver => Self::Fixed(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            // What is there times the quad's alpha.
            BlendMode::DstIn => Self::Fixed(both(add(BlendFactor::Zero, BlendFactor::SrcAlpha))),
            // The texture keeps no more than 1.
            BlendMode::Plus => Self::Fixed(both(add(BlendFactor::One, BlendFactor::One))),
            // `s + d - s * d`, which is so of premultiplied colors too.
            BlendMode::Screen => Self::Fixed(BlendState {
                color: add(BlendFactor::One, BlendFactor::OneMinusSrc),
                alpha: add(BlendFactor::One, BlendFactor::OneMinusSrcAlpha),
            }),
            BlendMode::Multiply => Self::Mixed(0.0),
            BlendMode::Overlay => Self::Mixed(1.0),
            BlendMode::Darken => Self::Mixed(2.0),
            BlendMode::Lighten => Self::Mixed(3.0),
            BlendMode::ColorDodge => Self::Mixed(4.0),
            BlendMode::ColorBurn => Self::Mixed(5.0),
            BlendMode::HardLight => Self::Mixed(6.0),
            BlendMode::SoftLight => Self::Mixed(7.0),
            BlendMode::Difference => Self::Mixed(8.0),
            BlendMode::Exclusion => Self::Mixed(9.0),
            BlendMode::Hue => Self::Mixed(10.0),
            BlendMode::Saturation => Self::Mixed(11.0),
            BlendMode::Color => Self::Mixed(12.0),
            BlendMode::Luminosity => Self::Mixed(13.0),
        }
    }
}

/// Whether a quad blended so is drawn from a copy of what is there.
pub(crate) fn needs_backdrop(blend: BlendMode) -> bool {
    matches!(Blending::of(blend), Blending::Mixed(_))
}

/// The quads' shader, whole.
pub(crate) fn quad_shader() -> String {
    format!(
        "{QUAD_WGSL}{DISPLAY_P3_WGSL}{SHADER}{}{}",
        crate::rounded_corner::ROUNDED_CLIP_WGSL,
        crate::filters::COLOR_MATRIX_WGSL
    )
}

/// That of videos' quads.
pub(crate) fn video_shader() -> String {
    format!(
        "{QUAD_WGSL}{PICTURE_WGSL}{VIDEO_WGSL}{}",
        crate::rounded_corner::ROUNDED_CLIP_WGSL
    )
}

/// The kinds of wgpu's errors, as Viz handles them (Chromium's GPU process
/// loses the context on a client's error); the worst last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum GpuError {
    /// Something Viz handed wgpu that it should have checked first
    /// (`CompositorFrameSinkMsg::check`): machopo's bug. What it was of is
    /// dropped; debug builds panic, so that tests see the check missing.
    Validation,
    /// No memory for it: dropped, and the pool's textures let go, so the
    /// next may fit.
    OutOfMemory,
    /// wgpu's or the driver's own: the device is taken as lost, and the
    /// next draw makes another, as `about:gpulost` does.
    Internal,
}

/// Handles `error` of `what` (a scope's, or one no scope took): logs it,
/// and does what its kind asks ([`GpuError`]).
pub(crate) fn report(
    error: &wgpu::Error,
    what: &str,
    lost: &AtomicBool,
    pool: &Weak<TexturePool>,
) -> GpuError {
    match error {
        // What is made on a lost device is invalid from the start, whatever was
        // checked before: another thread may have found that it is lost since.
        wgpu::Error::Validation { .. } if lost.load(Ordering::Acquire) => {
            tracing::debug!(%error, what, "viz: done with a lost device: dropped");
            GpuError::Validation
        }
        wgpu::Error::Validation { .. } => {
            tracing::error!(%error, what, "viz: wgpu's validation error: dropped");
            assert!(
                !cfg!(debug_assertions) || tolerating_validation(),
                "viz: wgpu's validation error, of {what}: a check missing before it: {error}"
            );
            GpuError::Validation
        }
        wgpu::Error::OutOfMemory { .. } => {
            tracing::error!(%error, what, "viz: the GPU's memory is out: dropped");
            if let Some(pool) = pool.upgrade() {
                pool.clear();
            }
            GpuError::OutOfMemory
        }
        wgpu::Error::Internal { .. } => {
            tracing::error!(%error, what, "viz: wgpu's internal error: the device is taken as lost");
            lost.store(true, Ordering::Release);
            GpuError::Internal
        }
    }
}

/// Whether a validation error is taken without a panic in a debug build:
/// only by Viz's tests of catching one.
#[cfg(not(test))]
fn tolerating_validation() -> bool {
    false
}

#[cfg(test)]
static TOLERATE_VALIDATION: AtomicBool = AtomicBool::new(false);

/// Lets Viz's tests of catching a validation error make one without a
/// panic in a debug build, while it is held.
#[cfg(test)]
pub(crate) struct Tolerating;

#[cfg(test)]
impl Tolerating {
    pub(crate) fn new() -> Self {
        TOLERATE_VALIDATION.store(true, Ordering::Release);
        Self
    }
}

#[cfg(test)]
impl Drop for Tolerating {
    fn drop(&mut self) {
        TOLERATE_VALIDATION.store(false, Ordering::Release);
    }
}

#[cfg(test)]
fn tolerating_validation() -> bool {
    TOLERATE_VALIDATION.load(Ordering::Acquire)
}

/// cc's `ResourcePool`, on Viz's side: the textures of shared images their
/// clients and Viz have let go of, kept to be written over by the next
/// shared image of their size rather than made anew (making a tile's
/// texture and what draws it costs about as much as copying its pixels).
/// It keeps the newest, up to `POOL_BYTES` and `POOL_TEXTURES`: a window
/// resized leaves tiles of many sizes that are never asked for again.
/// Videos' pictures, each a few megabytes, are kept as much apart: they
/// would push out every tile's. So are canvases' ([`FreeCanvases`]).
#[derive(Default)]
pub(crate) struct TexturePool {
    free: Mutex<FreeTextures<UploadedResource>>,
    videos: Mutex<FreeTextures<UploadedVideo>>,
    canvases: Mutex<FreeCanvases>,
}

/// The textures of 2D canvases' pictures. A canvas that is drawn on has another
/// picture each frame, of its size, while the last is shown, and more that are of no use by
/// the next: [`CANVAS_SPARES`] are kept for each there is, and none once the canvases are
/// gone. Those that none has needed for [`CANVAS_SPARES_LAST`] go: of canvases that aren't
/// drawn on any more, or whose page is hidden, each has its last picture alone.
#[derive(Default)]
struct FreeCanvases {
    free: FreeTextures<FreeCanvas>,
    /// The bytes of the pictures that there are.
    pictures: usize,
}

struct FreeCanvas {
    texture: UploadedResource,
    since: Instant,
}

impl FreeCanvases {
    /// How many bytes to keep.
    fn most(&self) -> usize {
        let spares = self.pictures.saturating_mul(CANVAS_SPARES);
        spares.min(CANVAS_SPARE_BYTES).max(self.pictures)
    }
}

struct FreeTextures<T> {
    /// The oldest first.
    textures: VecDeque<T>,
    bytes: usize,
}

impl<T> Default for FreeTextures<T> {
    fn default() -> Self {
        Self {
            textures: VecDeque::new(),
            bytes: 0,
        }
    }
}

/// What the pool keeps: how large it is, and the bytes it takes.
trait Pooled {
    fn size(&self) -> Size;
    fn bytes(&self) -> usize;
    /// What its textures were made for: one is no other's.
    fn usage(&self) -> wgpu::TextureUsages;
    /// Its memory is for `kind` from now on.
    fn is_now(&self, kind: Kind);
}

impl Pooled for UploadedResource {
    fn size(&self) -> Size {
        self.size
    }

    fn bytes(&self) -> usize {
        self.size.checked_byte_size().unwrap_or(usize::MAX)
    }

    fn usage(&self) -> wgpu::TextureUsages {
        self.texture.usage()
    }

    fn is_now(&self, kind: Kind) {
        self.texture.is_now(kind);
    }
}

impl Pooled for FreeCanvas {
    fn size(&self) -> Size {
        self.texture.size()
    }

    fn bytes(&self) -> usize {
        self.texture.bytes()
    }

    fn usage(&self) -> wgpu::TextureUsages {
        self.texture.usage()
    }

    fn is_now(&self, kind: Kind) {
        self.texture.is_now(kind);
    }
}

impl Pooled for UploadedVideo {
    fn size(&self) -> Size {
        self.size
    }

    /// A byte a sample.
    fn bytes(&self) -> usize {
        let samples = |size: Size| {
            let (width, height) = (usize::try_from(size.width), usize::try_from(size.height));
            width
                .unwrap_or(usize::MAX)
                .saturating_mul(height.unwrap_or(usize::MAX))
        };
        samples(self.size).saturating_add(samples(chroma_size(self.size)).saturating_mul(2))
    }

    fn usage(&self) -> wgpu::TextureUsages {
        UPLOADED
    }

    fn is_now(&self, kind: Kind) {
        for plane in &self.planes {
            plane.is_now(kind);
        }
    }
}

impl<T: Pooled> FreeTextures<T> {
    /// One of `size` made for `usage`, for `kind` from now on.
    fn take(&mut self, size: Size, usage: wgpu::TextureUsages, kind: Kind) -> Option<T> {
        let is_it = |texture: &T| texture.size() == size && texture.usage() == usage;
        let at = self.textures.iter().rposition(is_it)?;
        let texture = self.textures.remove(at)?;
        self.bytes = self.bytes.saturating_sub(texture.bytes());
        texture.is_now(kind);
        Some(texture)
    }

    /// Adds `texture`, and lets the oldest go till `most` bytes are left.
    fn put(&mut self, texture: T, most: usize) {
        let bytes = texture.bytes();
        // Not one that would push everything else out.
        if bytes <= most {
            self.bytes = self.bytes.saturating_add(bytes);
            texture.is_now(Kind::SpareTextures);
            self.textures.push_back(texture);
        }
        while self.bytes > most || self.textures.len() > POOL_TEXTURES {
            if !self.let_go_of_oldest() {
                break;
            }
        }
    }

    /// Whether there was one.
    fn let_go_of_oldest(&mut self) -> bool {
        let Some(oldest) = self.textures.pop_front() else {
            return false;
        };
        self.bytes = self.bytes.saturating_sub(oldest.bytes());
        true
    }
}

/// The format render passes other than the root are drawn in: premultiplied
/// RGBA of eight bits a channel, as the shared images and the output are
/// (Chromium's render pass backings take the output's format too).
pub(crate) const RENDER_PASS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// The textures that a client's pixels are copied into.
pub(crate) const UPLOADED: wgpu::TextureUsages =
    wgpu::TextureUsages::TEXTURE_BINDING.union(wgpu::TextureUsages::COPY_DST);

/// Those that a client's tiles are drawn on, and copied to the next from where
/// only a part of it is drawn. Others aren't made for it too: a driver lays a
/// texture out by what it is made for.
pub(crate) const DRAWN_ON: wgpu::TextureUsages = wgpu::TextureUsages::TEXTURE_BINDING
    .union(wgpu::TextureUsages::RENDER_ATTACHMENT)
    .union(wgpu::TextureUsages::COPY_SRC)
    .union(wgpu::TextureUsages::COPY_DST);

/// Those that a video's picture is made RGB on, for canvases to be drawn with: the only
/// ones of the pool's that are made for just this, which may be of another format.
const CONVERTED: wgpu::TextureUsages =
    wgpu::TextureUsages::TEXTURE_BINDING.union(wgpu::TextureUsages::RENDER_ATTACHMENT);

/// Those that a client's batches draw images on, for its tiles to be drawn with.
const DRAWN_IMAGE: wgpu::TextureUsages =
    wgpu::TextureUsages::TEXTURE_BINDING.union(wgpu::TextureUsages::RENDER_ATTACHMENT);

/// How much of the driver's memory wgpu asks for at a time, for what fits in it; what
/// doesn't has a block to itself. By default that is 128 MiB, most of which nothing was in,
/// and with small ones it drew no faster or slower. Nor are they of 64 MiB, as Firefox's are
/// (`MemoryHints::MemoryUsage`): a picture of a canvas as large as a 4K screen takes a little
/// more than half of one, whose rest is of use to nothing as large. Chromium asks for 64 KiB
/// at a time.
const DRIVER_MEMORY_BLOCKS: std::ops::Range<u64> = (8 << 20)..(16 << 20);

/// How much the pool keeps: about a screen's worth of tiles twice over at
/// a device scale factor of 2 (cc's pool keeps what its tile manager's
/// memory limit leaves).
pub(crate) const POOL_BYTES: usize = 32 * 1024 * 1024;
/// And how many, whatever their size: taking one looks through them.
pub(crate) const POOL_TEXTURES: usize = 256;

/// How many textures a canvas's picture has free beside it: with it, as many as a canvas has
/// pictures at once ([`protocol::viz::CANVAS_PICTURES`]). Chromium keeps as many for a canvas
/// (`kMaxRecycledCanvasResources`).
const CANVAS_SPARES: usize = protocol::viz::CANVAS_PICTURES - 1;
/// But no more than this, where there are more bytes of pictures than a third of it: they
/// are on nobody's count.
const CANVAS_SPARE_BYTES: usize = 256 * 1024 * 1024;
/// And how long, without being used: as `cc::ResourcePool` its tiles'
/// (`kDefaultExpirationDelay`).
const CANVAS_SPARES_LAST: Duration = Duration::from_secs(5);

impl TexturePool {
    fn free(&self) -> std::sync::MutexGuard<'_, FreeTextures<UploadedResource>> {
        self.free.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn videos(&self) -> std::sync::MutexGuard<'_, FreeTextures<UploadedVideo>> {
        self.videos.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn canvases(&self) -> std::sync::MutexGuard<'_, FreeCanvases> {
        self.canvases.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A texture of `size` made for `usage` to write over, the one put last.
    pub(crate) fn take(&self, size: Size, usage: wgpu::TextureUsages) -> Option<UploadedResource> {
        self.free().take(size, usage, Kind::Tiles)
    }

    /// As [`Self::take`], for a video's picture to be made RGB on.
    fn take_converted(&self, size: Size) -> Option<UploadedResource> {
        self.free().take(size, CONVERTED, Kind::Video)
    }

    /// Keeps `texture`, which nothing draws any more, letting the oldest
    /// go to stay within what the pool keeps.
    pub(crate) fn put(&self, texture: UploadedResource) {
        self.free().put(texture, POOL_BYTES);
    }

    /// As [`Self::take`], a video's picture's planes'.
    pub(crate) fn take_video(&self, size: Size) -> Option<UploadedVideo> {
        self.videos().take(size, UPLOADED, Kind::Video)
    }

    /// As [`Self::put`], a video's picture's planes'.
    pub(crate) fn put_video(&self, video: UploadedVideo) {
        self.videos().put(video, POOL_BYTES);
    }

    /// As [`Self::take`], for a canvas's picture to be drawn on.
    fn take_canvas(&self, size: Size) -> Option<UploadedResource> {
        let free = self.canvases().free.take(size, DRAWN_ON, Kind::Canvases)?;
        Some(free.texture)
    }

    /// `texture` is a canvas's picture from now on, till it is
    /// [put back](Self::put_canvas).
    pub(crate) fn add_canvas(&self, texture: &UploadedResource) {
        let mut canvases = self.canvases();
        canvases.pictures = canvases.pictures.saturating_add(texture.bytes());
    }

    /// As [`Self::put`], a canvas's picture's.
    pub(crate) fn put_canvas(&self, texture: UploadedResource) {
        self.put_canvas_at(texture, Instant::now());
    }

    pub(crate) fn put_canvas_at(&self, texture: UploadedResource, since: Instant) {
        let mut canvases = self.canvases();
        canvases.pictures = canvases.pictures.saturating_sub(texture.bytes());
        let most = canvases.most();
        canvases.free.put(FreeCanvas { texture, since }, most);
    }

    /// Lets go of canvases' textures that were free for [`CANVAS_SPARES_LAST`] by `now`: how
    /// long after that the next of them will have been, if there is one.
    pub(crate) fn let_go_of_unused(&self, now: Instant) -> Option<Duration> {
        let mut canvases = self.canvases();
        loop {
            let oldest = canvases.free.textures.front()?;
            let left = CANVAS_SPARES_LAST.checked_sub(now.saturating_duration_since(oldest.since));
            if let Some(left) = left.filter(|left| !left.is_zero()) {
                return Some(left);
            }
            canvases.free.let_go_of_oldest();
        }
    }

    /// Lets every texture go (the GPU's memory is out).
    pub(crate) fn clear(&self) {
        *self.free() = FreeTextures::default();
        *self.videos() = FreeTextures::default();
        self.canvases().free = FreeTextures::default();
    }

    #[cfg(test)]
    pub(crate) fn sizes(&self) -> Vec<Size> {
        self.free().textures.iter().map(|t| t.size).collect()
    }

    #[cfg(test)]
    pub(crate) fn video_sizes(&self) -> Vec<Size> {
        self.videos().textures.iter().map(|t| t.size).collect()
    }

    #[cfg(test)]
    pub(crate) fn canvas_sizes(&self) -> Vec<Size> {
        let canvases = self.canvases();
        canvases.free.textures.iter().map(Pooled::size).collect()
    }
}

#[cfg(target_os = "linux")]
use viz_platform::linux::{gpu_memory_in_use, request_device_exporting_sync_files};
#[cfg(target_os = "macos")]
use viz_platform::macos::gpu_memory_in_use;
#[cfg(windows)]
use viz_platform::windows::{descriptor_table_memory, gpu_memory_in_use};

/// Only Direct3D's devices have such a table.
#[cfg(not(windows))]
fn descriptor_table_memory(_: &wgpu::Device) -> Option<u64> {
    None
}

/// Only Linux has a sync_file of a submission's end: what a Wayland window drawn in a GPU
/// process needs, and what another driver's pictures come with.
#[cfg(not(target_os = "linux"))]
fn request_device_exporting_sync_files(
    _: &wgpu::Adapter,
    _: &wgpu::DeviceDescriptor<'_>,
) -> Result<(wgpu::Device, wgpu::Queue), String> {
    Err("a sync_file of a GPU's work is Linux's".to_owned())
}

/// The process's device. A static is never dropped, so the Viz thread lets
/// it go as it ends (`release_shared`), having waited for the GPU: a device
/// still working as the process exits runs under the C++ destructors
/// `exit` runs. Mesa's lavapipe compiles shaders with LLVM on its own
/// threads as it draws, and LLVM's globals torn down under them crashed it.
static SHARED: Mutex<Option<Shared>> = Mutex::new(None);

struct Shared {
    context: Arc<GpuContext>,
    /// What its adapter's driver has is the process's GPU memory, once: one
    /// device's driver says it for them all.
    _counted: memory_dump::Registration,
}

impl Shared {
    fn new(context: Arc<GpuContext>) -> Self {
        let driver = DriverMemory::new(&context);
        Self {
            context,
            _counted: memory_dump::register(Arc::new(driver)),
        }
    }
}

/// Says how much memory the driver has for this process, for the GPU to use
/// (Chromium's `SharedContextState` and its `gpu/` allocator dumps, which add
/// up what each made; the driver's own is in this too), and how much of it nothing is in.
struct DriverMemory {
    adapter: wgpu::Adapter,
    /// Not kept by this: whoever asks has this for as long as others take to answer.
    context: Weak<GpuContext>,
    /// As much as it was when last asked.
    reserved: Mutex<Counted>,
}

impl DriverMemory {
    fn new(context: &Arc<GpuContext>) -> Self {
        Self {
            adapter: context.adapter.clone(),
            context: Arc::downgrade(context),
            reserved: Mutex::new(Counted::new(Kind::Reserved, 0)),
        }
    }
}

impl MemoryDumpProvider for DriverMemory {
    fn on_memory_dump(&self, answer: Answer) {
        let bytes = gpu_memory_in_use(&self.adapter);
        let reserved = self.context.upgrade().map_or(0, |gpu| gpu.reserved());
        let mut counted = self.reserved.lock().unwrap_or_else(|e| e.into_inner());
        counted.resize(reserved);
        drop(counted);
        // Of Metal's and Direct3D's, the system says what the process has (the
        // executable's `allocator`): a driver may have what isn't in it, on a
        // GPU with memory of its own. Vulkan's is the one to ask.
        let amount = if cfg!(any(target_os = "macos", windows)) {
            Amount {
                in_use: bytes,
                held: None,
            }
        } else {
            Amount {
                in_use: None,
                held: bytes,
            }
        };
        answer.give(&[(Source::Gpu, amount)]);
    }
}

/// What the device has past what every one does, of what `adapter` can: what
/// its video decoders leave their pictures in, textures of NV12 on Windows, and
/// memory shared as dmabufs on Linux. Without it there are none of theirs to
/// draw.
fn features(adapter: &wgpu::Adapter) -> wgpu::Features {
    let for_decoders = if cfg!(windows) {
        wgpu::Features::TEXTURE_FORMAT_NV12
    } else if cfg!(target_os = "linux") {
        wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF
    } else {
        wgpu::Features::empty()
    };
    adapter.features() & for_decoders
}

/// Whether a device made for what `made_for` says serves a window that
/// `needs` this: one that needs nothing, or the same.
fn serves(made_for: &DeviceNeeds, needs: &DeviceNeeds) -> bool {
    *needs == DeviceNeeds::default() || needs == made_for
}

impl GpuContext {
    /// The process's device, made now if there is none yet. `surface`, a
    /// window's, must be one its adapter can draw to, and the device have
    /// what the window `needs`: the first context is made for it; if a
    /// later one can't be (a process has one window, or none, so this
    /// shouldn't happen), it gets a device of its own.
    pub(crate) fn shared(
        surface: Option<&wgpu::Surface<'_>>,
        needs: &DeviceNeeds,
    ) -> Result<Arc<Self>, String> {
        let mut shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(Shared { context, .. }) = shared.as_ref() {
            let drawable = surface.is_none_or(|s| context.adapter.is_surface_supported(s));
            if drawable && context.serves(needs) {
                return Ok(context.clone());
            }
            tracing::error!(
                "viz: the process's GPU device can't draw this window; it gets a device of \
                 its own"
            );
            return Self::new(surface, needs, 0).map(Arc::new);
        }
        let context = Arc::new(Self::new(surface, needs, 0)?);
        *shared = Some(Shared::new(context.clone()));
        Ok(context)
    }

    /// Whether a window that `needs` this can draw with it.
    fn serves(&self, needs: &DeviceNeeds) -> bool {
        serves(&self.needs, needs)
    }

    /// The device that comes after `lost`'s (lost): made now, unless
    /// another renderer has made it already (and it has what `needs` says).
    pub(crate) fn replace_lost(
        lost: &GpuContext,
        surface: Option<&wgpu::Surface<'_>>,
        needs: &DeviceNeeds,
    ) -> Result<Arc<Self>, String> {
        let mut shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(Shared { context, .. }) = shared.as_ref()
            && context.generation > lost.generation
            && context.serves(needs)
        {
            return Ok(context.clone());
        }
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "one generation a lost device: a u64 never runs out"
        )]
        let generation = lost.generation + 1;
        let context = Arc::new(Self::new(surface, needs, generation)?);
        *shared = Some(Shared::new(context.clone()));
        Ok(context)
    }

    /// The process is done drawing on `context`: it is no longer the
    /// process's device, and goes with the last renderer that holds it. A
    /// renderer made after this makes a new one.
    pub(crate) fn release_shared(context: &Arc<Self>) {
        let mut shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        if shared
            .as_ref()
            .is_some_and(|shared| Arc::ptr_eq(&shared.context, context))
        {
            *shared = None;
        }
    }

    /// Drops `held` once the GPU has done everything submitted to the device
    /// till now, on the thread that finds it has: this one, if so already.
    /// That may have `submit_lock`, as wgpu looks while something is
    /// submitted: nothing that takes it as it is dropped is to be `held`.
    /// [`still_reads`](Self::still_reads) is asked till then.
    pub(crate) fn drop_once_read(&self, held: impl Send + 'static) {
        let being_read = self.being_read.clone();
        {
            // It submits the writes that are waiting for the next submit.
            let _submitting = self.submit_lock.lock().unwrap_or_else(|e| e.into_inner());
            self.queue
                .on_submitted_work_done(move || drop((held, being_read)));
        }
        self.still_reads();
    }

    /// Whether [`drop_once_read`](Self::drop_once_read) has yet to drop
    /// something, what the GPU has read by now dropped. wgpu looks at what
    /// the GPU has done only as something is submitted or the device polled,
    /// and nothing may be submitted for long (a video that is paused).
    pub(crate) fn still_reads(&self) -> bool {
        let waits = || Arc::strong_count(&self.being_read) > 1;
        if !waits() {
            return false;
        }
        if let Err(err) = self.device.poll(wgpu::PollType::Poll) {
            // A lost device's go with its queue.
            tracing::debug!(%err, "viz: looking at what the GPU has done");
            return false;
        }
        waits()
    }

    /// Waits until the GPU has done everything submitted to the device.
    pub(crate) fn finish(&self) {
        if let Err(err) = self.device.poll(wgpu::PollType::wait_indefinitely()) {
            // A lost device has nothing more to do.
            tracing::debug!(%err, "viz: waiting for the GPU to finish");
        }
    }

    /// A new device, on the adapter [`AdapterPreference::from_env`] picks
    /// (one that can draw to `surface`, if any, and has what `needs` says).
    /// Blocks while it is made.
    fn new(
        surface: Option<&wgpu::Surface<'_>>,
        needs: &DeviceNeeds,
        generation: u64,
    ) -> Result<Self, String> {
        let instance = instance();
        let preference = AdapterPreference::from_env();
        let adapters: Vec<wgpu::Adapter> =
            pollster::block_on(instance.enumerate_adapters(BACKENDS))
                .into_iter()
                .filter(|adapter| surface.is_none_or(|s| adapter.is_surface_supported(s)))
                // A sync_file comes only out of Vulkan's semaphores.
                .filter(|adapter| {
                    !needs.exports_sync_files || adapter.get_info().backend == wgpu::Backend::Vulkan
                })
                .collect();
        let infos: Vec<_> = adapters.iter().map(wgpu::Adapter::get_info).collect();
        let types: Vec<_> = infos.iter().map(|info| info.device_type).collect();
        let pci_bus_ids: Vec<_> = infos
            .iter()
            .map(|info| info.device_pci_bus_id.as_str())
            .collect();
        let adapter = pick_adapter_on(
            &types,
            &pci_bus_ids,
            preference,
            needs.pci_bus_id.as_deref(),
        )
        .and_then(|i| adapters.get(i).cloned())
        .ok_or_else(|| match preference {
            AdapterPreference::Gpu => "no GPU adapter, and no CPU one either \
                    (WARP on Windows; on Linux, Mesa's lavapipe or llvmpipe)"
                .to_owned(),
            AdapterPreference::Cpu => format!(
                "{ADAPTER_ENV}=cpu, but there is no CPU adapter \
                     (WARP on Windows; on Linux, Mesa's lavapipe or llvmpipe)"
            ),
        })?;
        let info = adapter.get_info();
        tracing::info!(adapter = ?info, generation, "viz: using adapter");
        // Render passes, windows and out-of-process frames are made up to
        // this, and the device would fail a texture past its own limit.
        let max_texture = adapter.limits().max_texture_dimension_2d;
        if max_texture < MAX_TEXTURE_SIZE {
            return Err(format!(
                "{} takes textures up to {max_texture} px, less than the {MAX_TEXTURE_SIZE} \
                 machopo needs",
                info.name
            ));
        }
        let found_no_gpu =
            info.device_type == wgpu::DeviceType::Cpu && preference == AdapterPreference::Gpu;
        if found_no_gpu {
            tracing::warn!(
                name = info.name,
                "viz: no GPU; drawing on the CPU adapter, much slower"
            );
        }

        let descriptor = wgpu::DeviceDescriptor {
            label: Some("viz"),
            required_features: features(&adapter),
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
            memory_hints: wgpu::MemoryHints::Manual {
                suballocated_device_memory_block_size: DRIVER_MEMORY_BLOCKS,
            },
            ..Default::default()
        };
        // Another driver's pictures need it to, if there are any: no window does without
        // it if it can.
        let (device, queue) = match request_device_exporting_sync_files(&adapter, &descriptor) {
            Ok(made) => made,
            Err(err) if needs.exports_sync_files => return Err(err),
            Err(err) => {
                tracing::debug!(%err, "viz: the device exports no sync_file");
                pollster::block_on(adapter.request_device(&descriptor))
                    .map_err(|e| format!("request_device failed: {e}"))?
            }
        };

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viz quad shader"),
            source: wgpu::ShaderSource::Wgsl(quad_shader().into()),
        });
        let sampled = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let sampler = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("viz quad bgl"),
            entries: &[sampled(0), sampler(1)],
        });
        let video_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("viz video bgl"),
            entries: &[sampled(0), sampled(1), sampled(2), sampler(3)],
        });
        // The color matrices a quad drawing a pass multiplies in, or how a
        // video's planes are drawn: each quad's at its offset into one
        // buffer of the frame's.
        let uniforms_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("viz quad uniforms bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(QUAD_UNIFORM_SIZE),
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("viz quad layout"),
            bind_group_layouts: &[Some(&bind_group_layout), Some(&uniforms_layout)],
            immediate_size: 0,
        });
        // The last: what the quad's target has, copied, that it is mixed
        // with.
        let mix_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("viz mixed quad layout"),
            bind_group_layouts: &[
                Some(&bind_group_layout),
                Some(&uniforms_layout),
                Some(&bind_group_layout),
            ],
            immediate_size: 0,
        });
        // Each quad's starts at a multiple of the device's alignment for a
        // uniform's offset (256 at most, by WebGPU).
        let uniform_stride = QUAD_UNIFORM_SIZE.next_multiple_of(
            u64::from(device.limits().min_uniform_buffer_offset_alignment).max(1),
        );
        // A quad drawn 1:1 is sampled at the nearest texel, which keeps
        // it pixel exact; one scaled or turned (a turned layer's tiles)
        // bilinearly.
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("viz nearest"),
            ..Default::default()
        });
        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("viz linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let white = upload(
            &device,
            &queue,
            &bind_group_layout,
            &sampler,
            Size::new(1, 1),
            &[255, 255, 255, 255],
        );

        let lost = Arc::new(AtomicBool::new(false));
        let flag = lost.clone();
        device.set_device_lost_callback(move |reason, message| {
            tracing::warn!(?reason, %message, generation, "viz: the GPU device was lost");
            flag.store(true, Ordering::Release);
        });
        // What no error scope took (wgpu panics on it by default): handled
        // as a scope's would be, the operation it was of not known.
        let pool: Arc<TexturePool> = Arc::default();
        let (flag, freed) = (lost.clone(), Arc::downgrade(&pool));
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            report(&error, "something no scope was around", &flag, &freed);
        }));

        Ok(Self {
            generation,
            needs: needs.clone(),
            found_no_gpu,
            lost,
            adapter,
            device,
            queue,
            bind_group_layout,
            video_layout,
            uniforms_layout,
            uniform_stride,
            sampler,
            linear_sampler,
            shader,
            pipeline_layout,
            mix_layout,
            video_shader: OnceLock::new(),
            plane_pipelines: OnceLock::new(),
            converter_pipelines: OnceLock::new(),
            canvas_converter: OnceLock::new(),
            texture_converter: OnceLock::new(),
            pipelines: Mutex::default(),
            white,
            submit_lock: Arc::new(Mutex::new(())),
            staged: Mutex::new(None),
            pool,
            being_read: Arc::new(()),
        })
    }

    /// Does `f` in wgpu's error scopes (on this thread: wgpu's scopes are
    /// each thread's own), and handles what they caught, as `what`'s
    /// ([`GpuError`]): the worst of it, if any, for the caller to drop
    /// what `f` made.
    pub(crate) fn scoped<T>(
        &self,
        what: &'static str,
        f: impl FnOnce() -> T,
    ) -> (T, Option<GpuError>) {
        let scopes = [
            wgpu::ErrorFilter::Validation,
            wgpu::ErrorFilter::OutOfMemory,
            wgpu::ErrorFilter::Internal,
        ]
        .map(|filter| self.device.push_error_scope(filter));
        let made = f();
        let mut worst = None;
        // A stack: the last pushed first. The native backend has the
        // errors at once (the future is ready).
        for scope in scopes.into_iter().rev() {
            if let Some(error) = pollster::block_on(scope.pop()) {
                worst = worst.max(Some(report(
                    &error,
                    what,
                    &self.lost,
                    &Arc::downgrade(&self.pool),
                )));
            }
        }
        (made, worst)
    }

    /// How many bytes of the driver's memory wgpu has for what there may come to be: the rest
    /// of the blocks that it asks for, and its table of descriptors, next to all of which is
    /// empty. wgpu's Metal has neither.
    fn reserved(&self) -> u64 {
        let blocks = self.device.generate_allocator_report().map_or(0, |report| {
            report
                .total_reserved_bytes
                .saturating_sub(report.total_allocated_bytes)
        });
        blocks.saturating_add(descriptor_table_memory(&self.device).unwrap_or(0))
    }

    pub(crate) fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }

    /// Loses the device as a driver reset would (`about:gpulost`): every
    /// renderer on it makes a new one at its next draw.
    pub(crate) fn lose(&self) {
        // Before it is, for whoever is at something on another thread.
        self.lost.store(true, Ordering::Release);
        self.device.destroy();
    }

    /// The pipeline of the quads drawn by `shader`, for drawing to
    /// `format`, combined with what is there by `blend`: by the GPU itself,
    /// or over it, already mixed by the shader with a copy of it (a pass's
    /// quads only: `shader` is `Color`).
    pub(crate) fn pipeline(
        &self,
        format: wgpu::TextureFormat,
        shader: QuadShader,
        blend: BlendMode,
    ) -> wgpu::RenderPipeline {
        let (blend_state, mix_mode) = match Blending::of(blend) {
            Blending::Fixed(state) => (state, None),
            Blending::Mixed(mode) => (wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING, Some(mode)),
        };
        let constants = mix_mode.map(|mode| [("mix_mode", mode)]);
        let mut pipelines = self.pipelines.lock().unwrap_or_else(|e| e.into_inner());
        pipelines
            .entry((format, shader, blend))
            .or_insert_with(|| {
                let (fragment, entry_point, layout) = match shader {
                    QuadShader::Color if constants.is_some() => {
                        (&self.shader, "fs_mix", &self.mix_layout)
                    }
                    QuadShader::Color => (&self.shader, "fs_main", &self.pipeline_layout),
                    QuadShader::Unpremultiplied => {
                        (&self.shader, "fs_unpremultiplied", &self.pipeline_layout)
                    }
                    QuadShader::DisplayP3(alpha_type) => {
                        let entry_point = match alpha_type {
                            AlphaType::Premultiplied => "fs_display_p3",
                            AlphaType::Unpremultiplied => "fs_unpremultiplied_display_p3",
                        };
                        (&self.shader, entry_point, &self.pipeline_layout)
                    }
                    QuadShader::Video(config) => {
                        let (module, layout) =
                            self.video_shader.get_or_init(|| self.make_video_shader());
                        (module, config.entry_point(), layout)
                    }
                };
                self.device
                    .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                        label: Some("viz quad pipeline"),
                        layout: Some(layout),
                        vertex: wgpu::VertexState {
                            module: &self.shader,
                            entry_point: Some("vs_main"),
                            compilation_options: Default::default(),
                            buffers: &[Some(wgpu::VertexBufferLayout {
                                array_stride: std::mem::size_of::<Vertex>() as u64,
                                step_mode: wgpu::VertexStepMode::Vertex,
                                attributes: &wgpu::vertex_attr_array![
                                    0 => Float32x4,
                                    1 => Float32x2,
                                    2 => Float32x4,
                                    3 => Float32x4,
                                    4 => Float32x4,
                                    5 => Float32x4,
                                    6 => Float32x4
                                ],
                            })],
                        },
                        primitive: wgpu::PrimitiveState::default(),
                        depth_stencil: None,
                        multisample: wgpu::MultisampleState::default(),
                        fragment: Some(wgpu::FragmentState {
                            module: fragment,
                            entry_point: Some(entry_point),
                            compilation_options: wgpu::PipelineCompilationOptions {
                                constants: constants.as_ref().map_or(&[], |c| &c[..]),
                                ..Default::default()
                            },
                            targets: &[Some(wgpu::ColorTargetState {
                                format,
                                blend: Some(blend_state),
                                write_mask: wgpu::ColorWrites::ALL,
                            })],
                        }),
                        multiview_mask: None,
                        cache: None,
                    })
            })
            .clone()
    }

    pub(crate) fn plane_pipelines(&self) -> &PlanePipelines {
        self.plane_pipelines.get_or_init(|| {
            PlanePipelines::new(&self.device, &self.video_layout, &self.bind_group_layout)
        })
    }

    pub(crate) fn converter_pipelines(&self) -> &ConverterPipelines {
        self.converter_pipelines.get_or_init(|| {
            ConverterPipelines::new(&self.device, &self.video_layout, &self.uniforms_layout)
        })
    }

    pub(crate) fn canvas_converter(&self) -> &WebGlConverter {
        self.canvas_converter
            .get_or_init(|| WebGlConverter::to_canvas(&self.device, &self.bind_group_layout))
    }

    pub(crate) fn texture_converter(&self) -> &WebGlConverter {
        self.texture_converter
            .get_or_init(|| WebGlConverter::to_texture(&self.device, &self.bind_group_layout))
    }

    fn make_video_shader(&self) -> (wgpu::ShaderModule, wgpu::PipelineLayout) {
        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("viz video shader"),
                source: wgpu::ShaderSource::Wgsl(video_shader().into()),
            });
        let layout = self
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("viz video layout"),
                bind_group_layouts: &[Some(&self.video_layout), Some(&self.uniforms_layout)],
                immediate_size: 0,
            });
        (module, layout)
    }

    /// The textures of a video's picture of `size`, with nothing in them
    /// yet.
    pub(crate) fn video(&self, size: Size) -> UploadedVideo {
        let chroma = chroma_size(size);
        let planes = [size, chroma, chroma].map(|size| {
            let format = wgpu::TextureFormat::R8Unorm;
            texture(&self.device, Kind::Video, size, format, UPLOADED)
        });
        let views = planes
            .each_ref()
            .map(|plane| plane.create_view(&wgpu::TextureViewDescriptor::default()));
        UploadedVideo {
            size,
            bind_group: self.video_bind_group(views.each_ref()),
            planes,
        }
    }

    /// What a video's picture is drawn with, its planes these: Y, U and V,
    /// or, U and V in one, that one for both.
    pub(crate) fn video_bind_group(&self, [y, u, v]: [&wgpu::TextureView; 3]) -> wgpu::BindGroup {
        let plane = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("viz video bg"),
            layout: &self.video_layout,
            entries: &[
                plane(0, y),
                plane(1, u),
                plane(2, v),
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.linear_sampler),
                },
            ],
        })
    }

    /// The planes `layout` has in `pixels` over what `video`, of their
    /// size, had: all three through one buffer.
    pub(crate) fn write_video(
        &self,
        video: &UploadedVideo,
        layout: I420Layout,
        pixels: Pixels<'_>,
    ) {
        let [y, u, v] = &video.planes;
        let [of_y, of_u, of_v] = layout.planes(video.size);
        let plane = |texture, (plane, size): (protocol::viz::PlaneLayout, Size)| PlaneCopy {
            texture,
            y: 0,
            size,
            row: size.width,
            offset: plane.offset,
            stride: plane.stride,
        };
        self.stage(&[plane(y, of_y), plane(u, of_u), plane(v, of_v)], pixels);
    }

    /// `pixels` (premultiplied RGBA, `size`) as a texture to draw.
    pub(crate) fn upload<'a>(&self, size: Size, pixels: impl Into<Pixels<'a>>) -> UploadedResource {
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let texture = texture(&self.device, Kind::Tiles, size, format, UPLOADED);
        self.stage(&[PlaneCopy::packed(&texture, size)], pixels.into());
        self.sampled(size, texture)
    }

    /// A texture that a client's tile of `size` is drawn on, all of it: what it
    /// has may be another's.
    pub(crate) fn tile(&self, size: Size) -> UploadedResource {
        let free = self.pool.take(size, DRAWN_ON);
        free.unwrap_or_else(|| self.drawn_on(Kind::Tiles, size))
    }

    /// As [`Self::tile`], a canvas's picture.
    pub(crate) fn canvas(&self, size: Size) -> UploadedResource {
        let free = self.pool.take_canvas(size);
        free.unwrap_or_else(|| self.drawn_on(Kind::Canvases, size))
    }

    fn drawn_on(&self, kind: Kind, size: Size) -> UploadedResource {
        let texture = texture(&self.device, kind, size, RENDER_PASS_FORMAT, DRAWN_ON);
        self.sampled(size, texture)
    }

    /// A texture that a video's picture of `size` is made RGB on, of the pool's.
    pub(crate) fn converted(&self, size: Size) -> UploadedResource {
        let free = self.pool.take_converted(size);
        free.unwrap_or_else(|| {
            let texture = texture(&self.device, Kind::Video, size, CONVERTED_FORMAT, CONVERTED);
            self.sampled(size, texture)
        })
    }

    /// A texture that an image of a client's is drawn on, for its tiles to be
    /// drawn with. Not one of the pool's: it stays for long, and is of any size.
    pub(crate) fn drawn_image(&self, size: Size) -> Texture {
        let format = RENDER_PASS_FORMAT;
        texture(&self.device, Kind::Images, size, format, DRAWN_IMAGE)
    }

    /// `texture`, of `size`, to draw.
    pub(crate) fn sampled(&self, size: Size, texture: Texture) -> UploadedResource {
        resource(
            &self.device,
            &self.bind_group_layout,
            &self.sampler,
            size,
            texture,
        )
    }

    /// A texture of `size` a render pass is drawn into, and sampled from
    /// where a quad draws that pass (Chromium's render pass backing):
    /// drawn in the format an offscreen output is, so one pipeline draws
    /// both.
    pub(crate) fn render_target(&self, size: Size) -> UploadedResource {
        let texture = Texture::new(
            &self.device,
            Kind::RenderPasses,
            "viz render pass",
            size,
            RENDER_PASS_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
        );
        self.sampled(size, texture)
    }

    /// `pixels` over what `resource`, of their size, had.
    pub(crate) fn write<'a>(&self, resource: &UploadedResource, pixels: impl Into<Pixels<'a>>) {
        self.stage(
            &[PlaneCopy::packed(&resource.texture, resource.size)],
            pixels.into(),
        );
    }

    /// `pixels`, which have all of `planes`, on their way to the planes'
    /// textures: copied once, into a buffer of the GPU's mapped for it,
    /// which the next submit copies to them, in the order they come. Every
    /// texture's pixels go this way, whether in memory whoever drew them
    /// shares (which gives no slice for `Queue::write_texture` to copy
    /// out of) or not: the queue's own writes go before every command
    /// buffer of a submit, so a texture written both ways before a submit
    /// is written out of order. A shared image let go puts its texture in
    /// the pool at once, its copy perhaps still waiting: the next image of
    /// its size written by the queue would have that copy land over it.
    fn stage(&self, planes: &[PlaneCopy<'_>], pixels: Pixels<'_>) {
        let Some(buffer) = self.staging_buffer(planes, pixels) else {
            return;
        };
        let _encoding = trace_event::trace_event!("SharedImage::StageEncode");
        let mut staged = self.staged.lock().unwrap_or_else(|e| e.into_inner());
        let encoder = staged.get_or_insert_with(|| {
            self.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("viz shared pixels"),
                })
        });
        copy_from(encoder, &buffer, planes);
    }

    /// The texture of an image that a client's tiles are drawn with, with nothing
    /// in it yet. Not one of the pool's, whose sizes are the tiles'.
    pub(crate) fn raster_image(&self, size: Size) -> Texture {
        let format = wgpu::TextureFormat::Rgba8Unorm;
        texture(&self.device, Kind::Images, size, format, UPLOADED)
    }

    /// `rows` of images, which are in `pixels` one after another, on their way
    /// to the images' textures, as [`Self::stage`] has them: by `encoder`, for
    /// who draws them to submit first.
    pub(crate) fn stage_rows(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        rows: &[ImageRows],
        pixels: &SharedBuffer,
    ) {
        let mut offset = 0_u32;
        let copies: Vec<_> = rows
            .iter()
            .map(|rows| {
                let packed = PlaneCopy::packed(&rows.texture, rows.size);
                let copy = PlaneCopy {
                    y: rows.y,
                    offset,
                    ..packed
                };
                offset = offset.saturating_add(packed.row.saturating_mul(rows.size.height));
                copy
            })
            .collect();
        if let Some(buffer) = self.staging_buffer(&copies, pixels.into()) {
            copy_from(encoder, &buffer, &copies);
        }
    }

    /// A buffer of the GPU's with what `pixels` has of `planes`, one after
    /// another. `None` if it hasn't all of them, or the device is lost.
    fn staging_buffer(&self, planes: &[PlaneCopy<'_>], pixels: Pixels<'_>) -> Option<wgpu::Buffer> {
        let bytes = pixels.bytes();
        // Named for where the pixels come from, as the trace's readers
        // tell them apart (`scripts/bench/raster`).
        let _write = match bytes {
            PixelBytes::Own(_) => trace_event::trace_event!("SharedImage::WriteTexture"),
            PixelBytes::Shared(_) => trace_event::trace_event!("SharedImage::StageTexture"),
        };
        let making = trace_event::trace_event!("SharedImage::StageBuffer");
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viz shared pixels"),
            size: planes.iter().fold(0, |size, plane| {
                u64::saturating_add(size, plane.staged_bytes())
            }),
            usage: wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: true,
        });
        drop(making);
        // A device that was lost makes a buffer that isn't one: nothing
        // is mapped, and there is nothing to unmap (which wgpu takes as
        // a fatal error). The device's textures went with it; the client
        // makes its images again on the next.
        let Ok(mut mapped) = buffer.get_mapped_range_mut(..) else {
            tracing::debug!("viz: no buffer for shared pixels: the device is lost");
            return None;
        };
        let copying = trace_event::trace_event!("SharedImage::StageCopy");
        let mut into = mapped.slice(..);
        let copied = planes.iter().all(|plane| {
            let staged = usize::try_from(plane.staged_bytes()).unwrap_or(usize::MAX);
            let Some(into) = into.split_off(..staged) else {
                return false;
            };
            plane.copy(bytes, into).is_some()
        });
        drop(copying);
        let unmapping = trace_event::trace_event!("SharedImage::StageUnmap");
        drop(mapped);
        buffer.unmap();
        drop(unmapping);
        // Not all there (the caller checked they were): the texture keeps
        // what it had.
        copied.then_some(buffer)
    }

    /// The copies staged since the last call, for whoever submits next
    /// to submit first: what it draws samples those textures.
    pub(crate) fn take_staged(&self) -> Option<wgpu::CommandBuffer> {
        let staged = self.staged.lock().unwrap_or_else(|e| e.into_inner()).take();
        staged.map(wgpu::CommandEncoder::finish)
    }

    /// What `resource` (of this device) is drawn with sampled bilinearly,
    /// made the first time it is.
    pub(crate) fn linear<'a>(&self, resource: &'a UploadedResource) -> &'a wgpu::BindGroup {
        resource.linear_bind_group.get_or_init(|| {
            bind_group(
                &self.device,
                &self.bind_group_layout,
                &resource.view,
                &self.linear_sampler,
            )
        })
    }
}

/// Has `encoder` copy `planes` to their textures out of `buffer`, one after
/// another there.
fn copy_from(encoder: &mut wgpu::CommandEncoder, buffer: &wgpu::Buffer, planes: &[PlaneCopy<'_>]) {
    let mut offset = 0_u64;
    for plane in planes {
        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset,
                    bytes_per_row: Some(plane.padded_row()),
                    rows_per_image: Some(plane.size.height),
                },
            },
            wgpu::TexelCopyTextureInfo {
                texture: plane.texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    y: plane.y,
                    ..wgpu::Origin3d::ZERO
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: plane.size.width,
                height: plane.size.height,
                depth_or_array_layers: 1,
            },
        );
        offset = offset.saturating_add(plane.staged_bytes());
    }
}

/// Some rows of an image that a client's tiles are drawn with, of its texture's
/// width.
pub(crate) struct ImageRows {
    pub(crate) texture: Texture,
    /// The first of them.
    pub(crate) y: u32,
    pub(crate) size: Size,
}

/// Rows of pixels on their way to a texture: a tile's, one plane of a video's
/// picture, or some of an image's.
#[derive(Clone, Copy)]
struct PlaneCopy<'a> {
    texture: &'a wgpu::Texture,
    /// Where in it they go.
    y: u32,
    size: Size,
    /// The bytes of a row, and where the rows are among the pixels: the
    /// first `offset` bytes in, each `stride` bytes after the one before.
    row: u32,
    offset: u32,
    stride: u32,
}

impl<'a> PlaneCopy<'a> {
    /// RGBA of `size`, all there is, with nothing between its rows.
    fn packed(texture: &'a wgpu::Texture, size: Size) -> Self {
        let row = size.width.saturating_mul(4);
        Self {
            texture,
            y: 0,
            size,
            row,
            offset: 0,
            stride: row,
        }
    }

    /// How far apart its rows are in the buffer the GPU copies them from
    /// (it copies rows only at multiples of 256 bytes).
    fn padded_row(&self) -> u32 {
        // No wider than MAX_TEXTURE_SIZE, so 4 bytes a pixel, rounded up,
        // fit; a row that didn't would be no texture's, and not copied.
        self.row
            .checked_next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            .unwrap_or(u32::MAX)
    }

    /// The bytes it takes there.
    fn staged_bytes(&self) -> u64 {
        u64::from(self.padded_row()).saturating_mul(u64::from(self.size.height))
    }

    /// Its rows of `pixels` into `into`, as far apart as
    /// [`Self::padded_row`] says. `None`, with `into` partly written, when
    /// they aren't all in `pixels`, or `into` has no room for them.
    fn copy(&self, pixels: PixelBytes<'_>, mut into: wgpu::WriteOnly<'_, [u8]>) -> Option<()> {
        let row = usize::try_from(self.row).ok()?;
        let padded_row = usize::try_from(self.padded_row()).ok()?;
        let stride = usize::try_from(self.stride).ok()?;
        let mut offset = usize::try_from(self.offset).ok()?;
        let rows = usize::try_from(self.size.height).ok()?;
        // Rows as far apart as they are to be (a tile's, 256 pixels wide; a
        // video's whose player laid it out for this): all of them as one,
        // up to the last one's end.
        let (row, rows) = if stride == padded_row {
            let before_last = rows.checked_sub(1)?.checked_mul(stride)?;
            (before_last.checked_add(row)?, 1)
        } else {
            (row, rows)
        };
        for at in 0..rows {
            if at > 0 {
                offset = offset.checked_add(stride)?;
                // What was left of the row before's room.
                into.split_off(..padded_row.checked_sub(row)?)?;
            }
            let to = into.split_off(..row)?;
            match pixels {
                PixelBytes::Own(pixels) => {
                    let mut to = to;
                    to.copy_from_slice(pixels.get(offset..offset.checked_add(row)?)?);
                }
                PixelBytes::Shared(pixels) => copy_out(pixels, offset, to)?,
            }
        }
        Some(())
    }
}

/// The bytes from `offset` of `pixels` that fill `into`; `None` if there
/// aren't so many.
///
/// `into` is memory that may only be written (a mapped buffer may be
/// write-combining), so it gives no slice to copy into: the bytes go by
/// value, 256 at a time, which costs what a copy does, and what is left
/// after those one at a time.
fn copy_out(pixels: &SharedBuffer, offset: usize, into: wgpu::WriteOnly<'_, [u8]>) -> Option<()> {
    const RUN: usize = 256;
    let (runs, rest) = into.into_chunks::<RUN>();
    let (left, _) = rest.into_chunks::<1>();
    let after_runs = runs.len().checked_mul(RUN)?.checked_add(offset)?;
    let (from_runs, from_left) = (
        pixels.chunks::<RUN>(offset, runs.len())?,
        pixels.chunks::<1>(after_runs, left.len())?,
    );
    runs.write_iter(from_runs);
    left.write_iter(from_left);
    Some(())
}

/// A texture of `size` for `kind`, with nothing in it yet.
fn texture(
    device: &wgpu::Device,
    kind: Kind,
    size: Size,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> Texture {
    let _create = trace_event::trace_event!("SharedImage::CreateTexture");
    Texture::new(device, kind, "viz resource", size, format, usage)
}

fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    nearest: &wgpu::Sampler,
    size: Size,
    pixels: &[u8],
) -> UploadedResource {
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let texture = texture(device, Kind::Images, size, format, UPLOADED);
    write(queue, &texture, size, pixels);
    resource(device, layout, nearest, size, texture)
}

/// `texture`, of `size`, as what quads of it are drawn with.
fn resource(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    nearest: &wgpu::Sampler,
    size: Size,
    texture: Texture,
) -> UploadedResource {
    let _bind = trace_event::trace_event!("SharedImage::BindGroups");
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    UploadedResource {
        size,
        origin: SurfaceOrigin::TopLeft,
        alpha_type: AlphaType::Premultiplied,
        color_space: PredefinedColorSpace::Srgb,
        bind_group: bind_group(device, layout, &view, nearest),
        linear_bind_group: Arc::default(),
        view,
        texture,
    }
}

/// `pixels` (premultiplied RGBA, `size`) as the whole of `texture`, which
/// is that size.
fn write(queue: &wgpu::Queue, texture: &wgpu::Texture, size: Size, pixels: &[u8]) {
    let _write = trace_event::trace_event!("SharedImage::WriteTexture");
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "every caller's pixels fit their size (`pixels_fit`, or a 1x1 white): \
                  no wider than MAX_TEXTURE_SIZE, so 4 bytes a pixel fit a u32"
    )]
    let bytes_per_row = size.width * 4;
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(bytes_per_row),
            rows_per_image: Some(size.height),
        },
        wgpu::Extent3d {
            width: size.width,
            height: size.height,
            depth_or_array_layers: 1,
        },
    );
}

/// What a quad of a resource is drawn with: its texture, sampled by
/// `sampler`.
fn bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("viz resource bg"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::DeviceType::*;

    /// A device of the test's own. One is made at a time, as in `shared`: two
    /// that look for EGL's adapters at once are in each other's way.
    fn own_gpu() -> GpuContext {
        let _making = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        GpuContext::new(None, &DeviceNeeds::default(), 0).unwrap()
    }

    /// Large textures have no more of the driver's memory than they take, and give back that of
    /// each that goes, whichever stay. Only what wgpu's Metal has isn't told.
    #[test]
    fn large_textures_have_only_the_memory_that_they_take() {
        let gpu = own_gpu();
        let has = || {
            let report = gpu.device.generate_allocator_report()?;
            Some((report.total_reserved_bytes, report.total_allocated_bytes))
        };
        let size = Size::new(3840, 2160);
        let bytes = u64::try_from(size.checked_byte_size().unwrap()).unwrap();
        // The more blocks there are, the larger is the next, up to the largest: 4 MiB each.
        let _small: Vec<_> = (0..40).map(|_| gpu.canvas(Size::new(1024, 1024))).collect();
        let Some((reserved, taken)) = has() else {
            return;
        };
        let (stay, go): (Vec<_>, Vec<_>) =
            (0..8).map(|_| (gpu.canvas(size), gpu.canvas(size))).unzip();
        let (all, all_taken) = has().unwrap();
        let (more, more_taken) = (all - reserved, all_taken - taken);
        assert!(more_taken >= 16 * bytes);
        assert!(more <= more_taken + bytes, "{more} bytes for {more_taken}");
        drop(go);
        gpu.finish();
        let (left, _) = has().unwrap();
        assert!(all - left >= 8 * bytes, "{all} bytes, then {left}");
        drop(stay);
    }

    #[test]
    fn the_adapter_is_a_gpu_wherever_there_is_one() {
        let gpu = AdapterPreference::Gpu;
        // The discrete GPU first, wherever it was found.
        assert_eq!(
            pick_adapter(&[Cpu, IntegratedGpu, DiscreteGpu], gpu),
            Some(2)
        );
        assert_eq!(pick_adapter(&[Cpu, IntegratedGpu], gpu), Some(1));
        assert_eq!(pick_adapter(&[Cpu, VirtualGpu, Other], gpu), Some(2));
        assert_eq!(pick_adapter(&[Cpu, VirtualGpu], gpu), Some(1));
        // Of two alike, the first found.
        assert_eq!(pick_adapter(&[DiscreteGpu, DiscreteGpu], gpu), Some(0));
        // No GPU: the CPU adapter.
        assert_eq!(pick_adapter(&[Cpu, Cpu], gpu), Some(0));
        assert_eq!(pick_adapter(&[], gpu), None);
    }

    #[test]
    fn the_gpu_that_shows_the_window_is_taken_first() {
        let gpu = AdapterPreference::Gpu;
        let ids = ["0000:01:00.0", "0000:c1:00.0", ""];
        let types = [DiscreteGpu, IntegratedGpu, Cpu];
        // The compositor's, though the other is discrete.
        assert_eq!(
            pick_adapter_on(&types, &ids, gpu, Some("0000:c1:00.0")),
            Some(1)
        );
        // None at that address, or no address: as ever.
        assert_eq!(
            pick_adapter_on(&types, &ids, gpu, Some("0000:02:00.0")),
            Some(0)
        );
        assert_eq!(pick_adapter_on(&types, &ids, gpu, None), Some(0));
        // Never the CPU adapter for an address, even an empty one.
        assert_eq!(pick_adapter_on(&types, &ids, gpu, Some("")), Some(0));
        // With the CPU adapter asked for, it.
        assert_eq!(
            pick_adapter_on(&types, &ids, AdapterPreference::Cpu, Some("0000:c1:00.0")),
            Some(2)
        );
    }

    /// A device made for a window that needs some of it serves only that
    /// window, and those that need nothing; one made for nothing serves
    /// none that needs something.
    #[test]
    fn a_device_serves_a_window_that_needs_nothing_or_what_it_was_made_for() {
        let nothing = DeviceNeeds::default();
        let window = DeviceNeeds {
            pci_bus_id: Some("0000:c1:00.0".to_owned()),
            exports_sync_files: true,
        };
        assert!(serves(&nothing, &nothing));
        assert!(serves(&window, &nothing));
        assert!(serves(&window, &window));
        assert!(!serves(&nothing, &window));
        let elsewhere = DeviceNeeds {
            pci_bus_id: Some("0000:01:00.0".to_owned()),
            ..window.clone()
        };
        assert!(!serves(&window, &elsewhere));
        let unsynced = DeviceNeeds {
            exports_sync_files: false,
            ..window.clone()
        };
        assert!(!serves(&window, &unsynced));
    }

    #[test]
    fn asked_for_the_cpu_adapter_only_it_is_taken() {
        let cpu = AdapterPreference::Cpu;
        assert_eq!(
            pick_adapter(&[DiscreteGpu, Cpu, IntegratedGpu], cpu),
            Some(1)
        );
        assert_eq!(pick_adapter(&[DiscreteGpu, IntegratedGpu], cpu), None);
    }

    #[test]
    fn the_environment_asks_for_the_cpu_adapter_by_name() {
        assert_eq!(
            AdapterPreference::parse(Some("cpu")),
            AdapterPreference::Cpu
        );
        for gpu in [None, Some(""), Some("gpu"), Some("CPU"), Some("warp")] {
            assert_eq!(AdapterPreference::parse(gpu), AdapterPreference::Gpu);
        }
    }

    /// The driver says what it has for the process, as long as the process
    /// has the device, and for one device alone.
    #[test]
    fn the_processs_device_says_what_its_driver_has() {
        // Other tests let go of the device meanwhile.
        let said = (0..100).find_map(|_| {
            let _context = GpuContext::shared(None, &DeviceNeeds::default()).unwrap();
            let shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
            let Shared { context, .. } = shared.as_ref()?;
            let (done, dump) = std::sync::mpsc::channel();
            memory_dump::collect_on_thread(std::time::Duration::from_secs(60), move |dump| {
                done.send(dump).unwrap();
            })
            .unwrap();
            Some((dump.recv().unwrap(), gpu_memory_in_use(&context.adapter)))
        });
        let (dump, driver) = said.expect("a device");
        let Amount { in_use, held } = dump.of(Source::Gpu);
        let (said, other) = if cfg!(any(target_os = "macos", windows)) {
            (in_use, held)
        } else {
            (held, in_use)
        };
        assert_eq!((said.is_some(), other), (driver.is_some(), None));
        // Two of them would be twice as much. Other tests draw meanwhile.
        if let (Some(said), Some(driver)) = (said, driver) {
            assert!(
                said < driver.saturating_mul(2).max(1 << 20),
                "{said}, {driver}"
            );
        }
    }

    /// What wgpu asks for ahead is reserved until something is in it, a table from the start.
    /// It is said as it is each time, and there is none once the device is gone.
    #[test]
    fn what_nothing_is_in_yet_is_reserved() {
        let gpu = Arc::new(own_gpu());
        let driver = Arc::new(DriverMemory::new(&gpu));
        let asked: [Arc<dyn MemoryDumpProvider>; 1] = [driver.clone()];
        let said = || {
            memory_dump::ask(&asked, std::time::Duration::from_secs(60));
            let counted = driver.reserved.lock().unwrap();
            assert_eq!(counted.kind(), Kind::Reserved);
            counted.bytes()
        };
        let table = descriptor_table_memory(&gpu.device).unwrap_or(0);
        let on_a_gpu = gpu.adapter.get_info().device_type != Cpu;
        assert_eq!(table > 0, cfg!(windows) && on_a_gpu);
        // 256 KiB, and a bind group's little. The first has a block made, which there is room
        // in for the other.
        let tile = || gpu.tile(Size::new(256, 256));
        let first = tile();
        let before = said();
        if gpu.device.generate_allocator_report().is_none() {
            assert_eq!(before, table);
            return;
        }
        assert!(
            before >= table + (1 << 20),
            "{before} bytes, {table} of the table"
        );
        let second = tile();
        let taken = before - said();
        assert!(((256 << 10)..(512 << 10)).contains(&taken), "{taken}");
        drop(second);
        gpu.finish();
        assert_eq!(said(), before);
        drop((first, gpu));
        assert_eq!(said(), 0);
    }

    /// Whoever makes a texture says what it is for; the pool's are for nothing
    /// until they are taken again.
    #[test]
    fn each_texture_is_counted_as_what_it_is_for() {
        let _gpu = crate::wgpu_renderer::drawing_tests::gpu();
        let gpu = GpuContext::shared(None, &DeviceNeeds::default()).unwrap();
        let size = Size::new(30, 20);
        let four = 30 * 20 * 4;
        let planes = |video: &UploadedVideo| video.planes.each_ref().map(Texture::counted);
        let all = |kind, [y, chroma]: [u64; 2]| [y, chroma, chroma].map(|n| Some((kind, n)));

        let pixels = vec![0; 30 * 20 * 4];
        let of = |texture: &UploadedResource| texture.texture.counted();
        let uploaded = gpu.upload(size, &pixels);
        assert_eq!(of(&uploaded), Some((Kind::Tiles, four)));
        assert_eq!(of(&gpu.tile(size)), Some((Kind::Tiles, four)));
        assert_eq!(
            of(&gpu.render_target(size)),
            Some((Kind::RenderPasses, four))
        );
        assert_eq!(gpu.drawn_image(size).counted(), Some((Kind::Images, four)));
        assert_eq!(gpu.raster_image(size).counted(), Some((Kind::Images, four)));
        let canvas = gpu.canvas(size);
        assert_eq!(of(&canvas), Some((Kind::Canvases, four)));
        let converted = gpu.converted(size);
        assert_eq!(of(&converted), Some((Kind::Video, four)));
        let video = gpu.video(size);
        assert_eq!(planes(&video), all(Kind::Video, [30 * 20, 15 * 10]));

        let pool = TexturePool::default();
        let others = Texture::of_another(wgpu::Texture::clone(&uploaded.texture));
        assert_eq!(others.counted(), None, "whoever made it counts it");
        // The same one, still: how it is in the pool.
        let (texture, in_video) = (uploaded.texture.clone(), video.planes.clone());
        pool.put(uploaded);
        pool.put_video(video);
        assert_eq!(texture.counted(), Some((Kind::SpareTextures, four)));
        let spare = all(Kind::SpareTextures, [30 * 20, 15 * 10]);
        assert_eq!(in_video.each_ref().map(Texture::counted), spare);
        let uploaded = pool.take(size, UPLOADED).unwrap();
        let video = pool.take_video(size).unwrap();
        assert!(*uploaded.texture == *texture && *video.planes[0] == *in_video[0]);
        assert_eq!(texture.counted(), Some((Kind::Tiles, four)));
        assert_eq!(planes(&video), all(Kind::Video, [30 * 20, 15 * 10]));

        // There is another picture beside it, or none would be kept.
        pool.add_canvas(&canvas);
        pool.add_canvas(&canvas);
        let (was, made_on) = (canvas.texture.clone(), converted.texture.clone());
        pool.put_canvas(canvas);
        pool.put(converted);
        assert_eq!(was.counted(), Some((Kind::SpareTextures, four)));
        assert_eq!(made_on.counted(), Some((Kind::SpareTextures, four)));
        let canvas = pool.take_canvas(size).unwrap();
        let converted = pool.take_converted(size).unwrap();
        assert!(*canvas.texture == *was && *converted.texture == *made_on);
        assert_eq!(was.counted(), Some((Kind::Canvases, four)));
        assert_eq!(made_on.counted(), Some((Kind::Video, four)));
    }

    /// What the driver is asked for beside what is in it is the whole
    /// machine's: a device with next to nothing takes little.
    #[test]
    fn a_device_takes_no_more_of_the_drivers_memory_than_it_may_soon_use() {
        let gpu = own_gpu();
        let (size, format) = (Size::new(256, 256), wgpu::TextureFormat::Rgba8Unorm);
        let _texture = texture(&gpu.device, Kind::Tiles, size, format, UPLOADED);
        // Metal has none: it takes no blocks of its own.
        if let Some(report) = gpu.device.generate_allocator_report() {
            let reserved = report.total_reserved_bytes;
            assert!(reserved > 0);
            assert!(reserved <= 32 << 20, "{reserved}");
        }
    }
}
