//! Compositing types (`viz/public/mojom/compositing/*.mojom`).
//!
//! A [`CompositorFrame`] is what a client (the renderer's cc) submits to Viz:
//! a list of render passes, each a list of [`DrawQuad`]s, plus the resources
//! (textures) those quads reference. Viz aggregates the frames of every
//! surface into one and draws it.

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use crate::bounded::{checked_add, checked_mul, varint_max_len};
use crate::control_channel::{ChannelLink, SendError, send_over, to_browser};
use crate::frame_sink_channel::VizChannel;
use crate::gpu_raster::{GpuRasterClient, IMAGE_MEMORY_PER_CLIENT, ToGpuRaster};
use crate::message_name::Named;
use crate::webgl::WebGlAsk;
use crate::{BigBuffer, LocalFrameToken, MaxWireLen};
use base::numerics::saturated_cast;
use gfx::{Color, RRectF, RectF, Size, Transform, Vector2dF};
use serde::{Deserialize, Serialize};

/// The widest and tallest texture Viz makes, in pixels (Chromium's
/// `ContextCapabilities::max_texture_size`): of a render pass, a window, an
/// out-of-process frame, or a client's resource or shared image. What
/// WebGPU guarantees of `max_texture_dimension_2d`, and Viz takes no
/// device with less. Fixed rather than the device's own: a renderer starts
/// before Viz has a device, and a lost device is replaced by another.
pub const MAX_TEXTURE_SIZE: u32 = 8192;

/// `content::ChildProcessId`: the process a frame sink's client is in, as
/// the browser numbers them: a renderer's from 1, and the browser's own
/// UI [`ChildProcessId::BROWSER`]. Viz counts a process's shared images
/// together, whichever of its sinks made them (Chromium's GPU process
/// counts by `GpuChannel`, one a client process); a sink's `client_id` is
/// its tab's, and a renderer process draws for several tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct ChildProcessId(pub u64);

impl ChildProcessId {
    /// The browser's own: its UI's compositor.
    pub const BROWSER: Self = Self(0);
}

/// `viz::FrameSinkId`: identifies one frame producer (one cc instance).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct FrameSinkId {
    pub client_id: u32,
    pub sink_id: u32,
}

/// Unpredictable 128-bit token identifying an embedding allocation
/// (`base::UnguessableToken` inside `viz::LocalSurfaceId`).
///
/// Allocated by the browser for each embedded surface so a compromised
/// embedder cannot guess another client's surface or bind to a stale
/// generation across a frame swap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, MaxWireLen)]
pub struct EmbedToken(pub [u8; 16]);

/// `viz::LocalSurfaceId`: bumped by the embedder whenever visual properties
/// (size, scale) change, so Viz knows which frames match the current geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, MaxWireLen)]
pub struct LocalSurfaceId {
    pub parent_sequence_number: u32,
    pub child_sequence_number: u32,
    pub embed_token: EmbedToken,
}

impl LocalSurfaceId {
    /// Whether `self` is strictly older than `other` within the same
    /// [`EmbedToken`] allocation. Different tokens belong to different
    /// allocations and are not ordered against each other.
    pub fn is_older_than(&self, other: &Self) -> bool {
        self.embed_token == other.embed_token
            && (self.parent_sequence_number, self.child_sequence_number)
                < (other.parent_sequence_number, other.child_sequence_number)
    }

    /// Whether `self` is the same or newer than `other` within the same
    /// [`EmbedToken`] allocation.
    pub fn is_same_or_newer_than(&self, other: &Self) -> bool {
        self.embed_token == other.embed_token
            && (self.parent_sequence_number, self.child_sequence_number)
                >= (other.parent_sequence_number, other.child_sequence_number)
    }
}

/// `viz::SurfaceId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct SurfaceId {
    pub frame_sink_id: FrameSinkId,
    pub local_surface_id: LocalSurfaceId,
}

/// `viz::SurfaceRange`: range of acceptable surfaces for an embedded
/// `SurfaceDrawQuad` or `HitTestRegion`, from `start` (oldest fallback) to
/// `end` (primary target).
///
/// When `start` and `end` share the same `(FrameSinkId, EmbedToken)`, any
/// active surface of that allocation with `start <= lsid <= end` is acceptable
/// (newest preferred). When `start` names a different sink or token (such as a
/// previous site's tab renderer kept during cross-site navigation), `start`
/// serves as fallback while `end` has no matching active frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct SurfaceRange {
    pub start: Option<SurfaceId>,
    pub end: SurfaceId,
}

impl SurfaceRange {
    pub const fn new(start: Option<SurfaceId>, end: SurfaceId) -> Self {
        Self { start, end }
    }

    pub const fn single(end: SurfaceId) -> Self {
        Self { start: None, end }
    }

    /// Whether the range's bounds are well-formed: if `start` and `end` share
    /// the same `(FrameSinkId, EmbedToken)`, `end` must not be older than
    /// `start`.
    pub fn is_valid(&self) -> bool {
        match self.start {
            Some(start)
                if start.frame_sink_id == self.end.frame_sink_id
                    && start.local_surface_id.embed_token
                        == self.end.local_surface_id.embed_token =>
            {
                !self
                    .end
                    .local_surface_id
                    .is_older_than(&start.local_surface_id)
            }
            _ => true,
        }
    }

    /// Every [`SurfaceId`] named by this range (`end`, then `start` if any).
    pub fn surface_ids(self) -> impl Iterator<Item = SurfaceId> {
        std::iter::once(self.end).chain(self.start)
    }
}

/// `viz::ParentLocalSurfaceIdAllocator`: monotonically advances
/// `parent_sequence_number` under a browser-minted [`EmbedToken`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ParentLocalSurfaceIdAllocator {
    current: LocalSurfaceId,
}

impl ParentLocalSurfaceIdAllocator {
    /// Starts an allocation at sequence 0 under `embed_token`.
    pub const fn new(embed_token: EmbedToken) -> Self {
        Self {
            current: LocalSurfaceId {
                parent_sequence_number: 0,
                child_sequence_number: 0,
                embed_token,
            },
        }
    }

    /// Starts tracking an existing [`LocalSurfaceId`].
    pub const fn from_local_surface_id(current: LocalSurfaceId) -> Self {
        Self { current }
    }

    /// The most recently allocated [`LocalSurfaceId`].
    pub const fn current(&self) -> LocalSurfaceId {
        self.current
    }

    /// Increments `parent_sequence_number` by one (saturating at `u32::MAX`)
    /// and returns the new [`LocalSurfaceId`].
    pub fn generate_id(&mut self) -> LocalSurfaceId {
        self.current.parent_sequence_number = self.current.parent_sequence_number.saturating_add(1);
        self.current
    }

    /// Resets to a fresh browser-minted `embed_token` at `initial_parent_seq`.
    pub fn reset_with_token(
        &mut self,
        embed_token: EmbedToken,
        initial_parent_seq: u32,
    ) -> LocalSurfaceId {
        self.current = LocalSurfaceId {
            parent_sequence_number: initial_parent_seq,
            child_sequence_number: 0,
            embed_token,
        };
        self.current
    }

    /// Merges an incoming [`LocalSurfaceId`] from the embedder or browser:
    /// adopts a new `embed_token` wholesale, or advances sequence numbers
    /// monotonically without moving backwards within the same token.
    pub fn update_from_parent(&mut self, incoming: LocalSurfaceId) -> LocalSurfaceId {
        if incoming.embed_token != self.current.embed_token {
            self.current = incoming;
        } else {
            self.current.parent_sequence_number = self
                .current
                .parent_sequence_number
                .max(incoming.parent_sequence_number);
            self.current.child_sequence_number = self
                .current
                .child_sequence_number
                .max(incoming.child_sequence_number);
        }
        self.current
    }
}

/// Default `BeginFrame` deadline Viz waits for a frame's
/// `activation_dependencies` before forcing activation (Chromium's
/// `viz::kDefaultActivationDeadlineInFrames`).
pub const DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES: u32 = 4;

/// Maximum `deadline_in_frames` an untrusted client may request in a
/// [`CompositorFrameMetadata`], preventing indefinite display stalls.
pub const MAX_ACTIVATION_DEADLINE_IN_FRAMES: u32 = 16;

/// Maximum number of `activation_dependencies` a single [`CompositorFrame`]
/// may declare.
pub const MAX_ACTIVATION_DEPENDENCIES: usize = 64;

/// `viz::ResourceId`, unique per frame sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct ResourceId(pub u64);

/// Pixel layout of a [`TransferableResource`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum ResourceFormat {
    /// 8-bit RGBA, premultiplied alpha, sRGB-encoded (no linearisation).
    Rgba8Premul,
}

impl ResourceFormat {
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            ResourceFormat::Rgba8Premul => 4,
        }
    }
}

/// How the pixels a [`CompositorFrameSinkMsg::CreateSharedImage`] brings are
/// laid out, and what they are (`viz::SharedImageFormat`, with the color
/// space of its `SharedImageInfo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum SharedImageFormat {
    /// [`ResourceFormat::Rgba8Premul`], its rows with nothing between them:
    /// what a compositor rasters, which a frame draws as a
    /// [`TransferableResource`].
    Rgba8Premul,
    /// A video's picture (`MultiPlaneFormat::kI420`), which a stream shows
    /// ([`CompositorFrameSinkMsg::SetVideoFrames`]).
    I420(I420Layout),
}

impl SharedImageFormat {
    /// How many bytes the textures of an image of `size` take: what it is
    /// counted as.
    pub fn texture_bytes(self, size: Size) -> Option<u64> {
        match self {
            Self::Rgba8Premul => u64::try_from(size.checked_byte_size()?).ok(),
            Self::I420(_) => {
                let pixels = |size: Size| u64::from(size.width).checked_mul(u64::from(size.height));
                pixels(size)?.checked_add(pixels(chroma_size(size))?.checked_mul(2)?)
            }
        }
    }
}

/// Where the three planes of an 8-bit 4:2:0 picture are among the bytes
/// that came with it, one byte a sample (`viz::SharedImageFormat`'s planes,
/// and a `media::VideoFrameLayout`'s offset and stride for each). They may
/// be anywhere apart from each other, with anything between their rows: a
/// decoder pads its rows, and a GPU copies out of a buffer rows some
/// multiple of bytes apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct I420Layout {
    pub y: PlaneLayout,
    pub u: PlaneLayout,
    pub v: PlaneLayout,
    pub color_space: YuvColorSpace,
}

/// Where a plane's rows are: the first `offset` bytes in, each of the rest
/// `stride` bytes after the one before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct PlaneLayout {
    pub offset: u32,
    pub stride: u32,
}

impl PlaneLayout {
    /// The bytes a plane of `size` samples takes, from its first to its
    /// last (what is after the last row's isn't its); `None` if its rows
    /// lie over each other, or it has none.
    fn bytes(self, size: Size) -> Option<std::ops::Range<u64>> {
        if self.stride < size.width || size.is_empty() {
            return None;
        }
        let start = u64::from(self.offset);
        let last_row = u64::from(size.height)
            .checked_sub(1)?
            .checked_mul(u64::from(self.stride))?;
        let end = start
            .checked_add(last_row)?
            .checked_add(u64::from(size.width))?;
        Some(start..end)
    }
}

/// What a picture's samples stand for (`gfx::ColorSpace`, those machopo
/// draws): the player settles on one for a picture whose file doesn't say,
/// or says another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct YuvColorSpace {
    pub matrix: YuvMatrix,
    pub range: YuvRange,
}

impl YuvColorSpace {
    /// The rows that make R', G' and B' of Y', Cb, Cr and 1, all of them with a
    /// byte's 255 as 1, as ITU-T H.273 has them (`matrix_coefficients` 6 and 1,
    /// and `video_full_range_flag`; `gfx::ColorSpace::GetTransferMatrix` and
    /// `GetRangeAdjustMatrix`).
    pub fn to_rgb(self) -> [[f64; 4]; 3] {
        // How much of Y' is R' and B'; the rest is G'.
        let (kr, kb) = match self.matrix {
            YuvMatrix::Bt601 => (0.299, 0.114),
            YuvMatrix::Bt709 => (0.2126, 0.0722),
        };
        let kg = 1.0 - kr - kb;
        // Y' is 0 to 1, Cb and Cr -0.5 to 0.5: a sample times the one, and the
        // other added.
        let ((y, y0), (c, c0)) = match self.range {
            YuvRange::Limited => (
                (255.0 / 219.0, -16.0 / 219.0),
                (255.0 / 224.0, -128.0 / 224.0),
            ),
            YuvRange::Full => ((1.0, 0.0), (1.0, -128.0 / 255.0)),
        };
        let row = |cb: f64, cr: f64| [y, cb * c, cr * c, y0 + (cb + cr) * c0];
        let (cb, cr) = (2.0 * (1.0 - kb), 2.0 * (1.0 - kr));
        [
            row(0.0, cr),
            row(-cb * kb / kg, -cr * kr / kg),
            row(cb, 0.0),
        ]
    }
}

/// How RGB was made into Y'CbCr (`gfx::ColorSpace::MatrixID`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub enum YuvMatrix {
    /// Standard definition's (`SMPTE170M`).
    Bt601,
    /// High definition's (`BT709`).
    Bt709,
}

/// Which of a byte's values the samples take (`gfx::ColorSpace::RangeID`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub enum YuvRange {
    /// 16 to 235, and 16 to 240 for the color differences (`LIMITED`).
    Limited,
    /// All of them (`FULL`).
    Full,
}

/// The samples of each color difference in a 4:2:0 picture of `size`: one
/// for each two by two pixels, and for what is left of them at an odd edge.
pub const fn chroma_size(size: Size) -> Size {
    Size::new(size.width.div_ceil(2), size.height.div_ceil(2))
}

/// What the rows of a buffer a GPU copies into a texture are a multiple of
/// bytes apart (WebGPU's `bytesPerRow`).
const GPU_ROW_ALIGNMENT: u32 = 256;

impl I420Layout {
    /// How a picture of `size` is laid out by whoever writes it for Viz,
    /// and how many bytes that is, [`MAX_VIDEO_IMAGE_BYTES`] at most: its
    /// planes one after the other, their rows as far apart as a GPU copies
    /// them, or, where that is too long (a picture tall and narrow), with
    /// nothing between them. `None` for a size no video has
    /// ([`is_video_size`]).
    pub fn for_size(size: Size, color_space: YuvColorSpace) -> Option<(Self, usize)> {
        if !is_video_size(size) {
            return None;
        }
        Self::with_row_alignment(size, color_space, GPU_ROW_ALIGNMENT)
            .or_else(|| Self::with_row_alignment(size, color_space, 1))
    }

    fn with_row_alignment(
        size: Size,
        color_space: YuvColorSpace,
        alignment: u32,
    ) -> Option<(Self, usize)> {
        let mut end = 0_u32;
        let mut place = |size: Size| {
            let stride = size.width.checked_next_multiple_of(alignment)?;
            let offset = end;
            end = offset.checked_add(stride.checked_mul(size.height)?)?;
            Some(PlaneLayout { offset, stride })
        };
        let chroma = chroma_size(size);
        let layout = Self {
            y: place(size)?,
            u: place(chroma)?,
            v: place(chroma)?,
            color_space,
        };
        let len = usize::try_from(end).ok()?;
        (len <= MAX_VIDEO_IMAGE_BYTES).then_some((layout, len))
    }

    /// Each plane, and how many samples a picture of `size` has in it.
    pub const fn planes(&self, size: Size) -> [(PlaneLayout, Size); 3] {
        let chroma = chroma_size(size);
        [(self.y, size), (self.u, chroma), (self.v, chroma)]
    }

    /// Whether they are the planes of a picture of `size` among `bytes`
    /// bytes: each whole, and none where another is.
    fn fits(&self, size: Size, bytes: usize) -> bool {
        let Ok(bytes) = u64::try_from(bytes) else {
            return false;
        };
        let [y, u, v] = self.planes(size).map(|(plane, size)| plane.bytes(size));
        let (Some(y), Some(u), Some(v)) = (y, u, v) else {
            return false;
        };
        let apart = |a: &std::ops::Range<u64>, b: &std::ops::Range<u64>| {
            a.end <= b.start || b.end <= a.start
        };
        [&y, &u, &v].iter().all(|plane| plane.end <= bytes)
            && apart(&y, &u)
            && apart(&y, &v)
            && apart(&u, &v)
    }
}

/// The most bytes a video's picture is written in, and how long each region
/// of shared memory for one is (`crate::frame_sink_channel`): all are as
/// long, whatever the picture's size, so that a video that changes size
/// writes into those it has.
pub const MAX_VIDEO_IMAGE_BYTES: usize = 16 << 20;

/// The most pixels a video's picture has, few enough to fit in
/// [`MAX_VIDEO_IMAGE_BYTES`]: 4K, lying or standing.
pub const MAX_VIDEO_PIXELS: u32 = 4096 * 2304;

/// Whether Viz takes a video's picture of `size`: some, no side past
/// [`MAX_TEXTURE_SIZE`], and no more than [`MAX_VIDEO_PIXELS`].
pub fn is_video_size(size: Size) -> bool {
    !size.is_empty()
        && size.width <= MAX_TEXTURE_SIZE
        && size.height <= MAX_TEXTURE_SIZE
        && size
            .width
            .checked_mul(size.height)
            .is_some_and(|pixels| pixels <= MAX_VIDEO_PIXELS)
}

/// A video on a page, as its frame sink's client numbers it (Firefox's
/// `ImageContainer`'s `AsyncImagePipeline`; Chromium's video has a frame
/// sink of its own): the page's frames say where it is
/// ([`Material::Video`]), and its player which pictures it shows, and when
/// ([`CompositorFrameSinkMsg::SetVideoFrames`]), without a new frame of the
/// page's. A sink's streams are its own: another's of the same number is
/// another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct VideoStreamId(pub u64);

/// A video's decoder in Viz's process, as the client process it decodes for
/// numbers it (Chromium's has a pipe of its own, `media.mojom.VideoDecoder`).
/// A process's decoders are its own: another's of the same number is
/// another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct VideoDecoderId(pub u64);

/// A picture a decoder in Viz's process left on the GPU, till its client
/// makes it a shared image ([`CompositorFrameSinkMsg::CreateDecodedImage`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct DecodedPictureId {
    pub decoder: VideoDecoderId,
    /// The decoder's own, which counts the pictures it gives.
    pub number: u64,
}

/// The most videos a frame sink has pictures of in Viz, and the most a
/// frame draws: more than a page plays at once (Chromium lets one have a
/// thousand players).
pub const MAX_VIDEO_STREAMS: usize = 1024;

/// The most pictures a player says at once are next in a video: half a
/// second of them at 60 a second, more than any player keeps ready
/// (Chromium's keeps 24 at most, and Firefox's asks for 10).
pub const MAX_VIDEO_FRAMES: usize = 32;

/// A picture of a video's, and when it is to be seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct VideoFrame {
    /// A shared image of the client's: one in [`SharedImageFormat::I420`],
    /// or a decoder's picture
    /// ([`CompositorFrameSinkMsg::CreateDecodedImage`]).
    pub image: Mailbox,
    /// On the clock every process reads alike: the display shows it from
    /// its first refresh at or after this, until the next picture's.
    pub show_at: ipc::TimeTicks,
}

/// How far Viz takes a picture's time to be from what its player said, at
/// most (Firefox's `BIAS_TIME_MS`). A video of as many pictures a second as
/// the display shows, whose times fall just about when it shows them, would
/// have some picture shown twice and the next not at all each time one fell
/// just after rather than just before: Viz moves the times a little to one
/// side of the display's while they are that close.
///
/// So one whose time is as long past as this is one Viz takes to have come,
/// whichever way it moves them: its player may let go of those before it.
pub const VIDEO_TIME_BIAS: std::time::Duration = std::time::Duration::from_millis(1);

/// A video that shows a picture it didn't, in the frame Viz just drew.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct ShownVideoFrame {
    pub stream: VideoStreamId,
    pub image: Mailbox,
}

/// The videos of one client's that show another picture in the frame Viz
/// just drew than in the one before, or are back on the screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct VideoFramesShown {
    pub frames: crate::BoundedVec<ShownVideoFrame, MAX_VIDEO_STREAMS>,
    /// About when they are seen: the display's refresh the frame was drawn
    /// for.
    pub at: ipc::TimeTicks,
}

/// `gpu::Mailbox`: names a [`SharedImage`] across threads (and, once the
/// renderer is its own process, processes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct Mailbox(pub u64);

/// A GPU image its client made (`CompositorFrameSinkMsg::CreateSharedImage`;
/// Chromium's `gpu::ClientSharedImage`), as a frame names it: by the
/// client's number for it. Viz draws it as it is, with no pixels sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct SharedImage {
    pub mailbox: Mailbox,
    pub of: SharedImageOf,
}

/// Whose a shared image is, each with numbers of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum SharedImageOf {
    /// The sink's whose frame shows it.
    Sink,
    /// The 2D canvases' of that sink's process
    /// ([`TileBatch::sink`](crate::gpu_raster::TileBatch::sink)).
    Canvases,
}

impl SharedImage {
    /// The one that the sink has as `mailbox`.
    pub fn from_mailbox(mailbox: Mailbox) -> Self {
        let of = SharedImageOf::Sink;
        Self { mailbox, of }
    }
}

/// `viz::TransferableResource`: a shared image its client made, as a
/// frame draws it (Chromium's names a GPU `SharedImage` by its mailbox and
/// sync token). Its pixels went to Viz once, when it was made; a frame
/// carries none.
#[derive(Debug, Clone, Serialize, Deserialize, MaxWireLen)]
pub struct TransferableResource {
    pub id: ResourceId,
    pub size: Size,
    pub format: ResourceFormat,
    pub shared_image: SharedImage,
}

/// `viz::CompositorRenderPassId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct RenderPassId(pub u64);

/// `viz::SharedQuadState`: state shared by consecutive quads from one layer.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub struct SharedQuadState {
    /// Maps the quads' `rect`s, in the layer's content space, into the
    /// render pass's (target) space
    /// (`viz::SharedQuadState::quad_to_target_transform`). One that can't
    /// be inverted (a layer scaled to nothing) draws nothing.
    pub quad_to_target_transform: Transform,
    /// The layer's bounds in the quads' space, as its clips in that space
    /// have cut them (`viz::SharedQuadState::quad_layer_rect`): a quad's
    /// edge on one of its edges is the layer's outside, which the renderer
    /// anti-aliases where it doesn't fall on the pixels' edges. `None` (a
    /// layer only moved to whole pixels): no edge is, and none is.
    pub quad_layer_rect: Option<RectF>,
    /// Clip in render pass (target) space, if any.
    pub clip_rect: Option<RectF>,
    /// A clip with rounded corners, in the same space, inside `clip_rect`
    /// (`viz::SharedQuadState::mask_filter_info`, Chromium's fast rounded
    /// corners): a scroll container's `border-radius`. The renderer draws
    /// only what is inside its curves, anti-aliased.
    pub rounded_clip: Option<RRectF>,
    pub opacity: f32,
    /// How the quads are combined with what is under them in the pass
    /// (`viz::SharedQuadState::blend_mode`).
    pub blend_mode: BlendMode,
    /// Non-zero id of the 3D rendering context (`transform-style: preserve-3d`)
    /// this quad participates in (`viz::SharedQuadState::sorting_context_id`).
    /// `0` means normal paint order; consecutive quads sharing a non-zero id
    /// are depth-sorted and split along plane intersections in Viz.
    pub sorting_context_id: u32,
}

impl Default for SharedQuadState {
    fn default() -> Self {
        Self {
            quad_to_target_transform: Transform::IDENTITY,
            quad_layer_rect: None,
            clip_rect: None,
            rounded_clip: None,
            opacity: 1.0,
            blend_mode: BlendMode::SrcOver,
            sorting_context_id: 0,
        }
    }
}

/// How a quad is combined with what is under it (`SkBlendMode`: those
/// machopo draws with).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, MaxWireLen)]
pub enum BlendMode {
    /// Over it (`kSrcOver`).
    #[default]
    SrcOver,
    /// What is under it kept only as much as the quad covers it (`kDstIn`):
    /// a mask layer's, last in the render surface of a `clip-path`.
    DstIn,
    // The rest are `mix-blend-mode`'s (compositing 1 and 2), only a quad's
    // that draws a render pass ([`Self::mixes`]).
    /// Added to it, up to 1 (`kPlus`, CSS's `plus-lighter`).
    Plus,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

impl BlendMode {
    /// Whether it is one of `mix-blend-mode`'s, which mix the colors of a
    /// quad with those under it.
    pub fn mixes(self) -> bool {
        !matches!(self, Self::SrcOver | Self::DstIn)
    }
}

/// `viz::DrawQuad` material.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub enum Material {
    /// `viz::SolidColorDrawQuad`.
    SolidColor { color: Color },
    /// `viz::TileDrawQuad` / `TextureDrawQuad`: samples `resource_id` over
    /// `tex_coord_rect` (in texels of the resource): the nearest texel if
    /// asked (`TextureDrawQuad::nearest_neighbor`), else bilinearly (a
    /// tile), which Viz makes the nearest texel where the quad is drawn 1:1
    /// on whole pixels.
    Texture {
        resource_id: ResourceId,
        tex_coord_rect: RectF,
        nearest_neighbor: bool,
    },
    /// `viz::SurfaceDrawQuad`: another client's surface, embedded here.
    /// Viz's aggregator replaces it with the newest active surface in
    /// `surface_range`, moved to the quad's origin and clipped to it, so a
    /// `DirectRenderer` never sees one.
    Surface {
        surface_range: SurfaceRange,
        /// Shown while no surface in `surface_range` has an active frame.
        default_background_color: Color,
    },
    /// `viz::CompositorRenderPassDrawQuad`: what the frame's pass
    /// `render_pass_id` drew, which comes before this quad's pass in the
    /// list. `rect` is in that pass's own space (its `output_rect`'s): the
    /// quad shows what the pass drew there, moved by its shared state as
    /// any quad's content is.
    RenderPass { render_pass_id: RenderPassId },
    /// The picture `stream` shows as Viz draws the frame, or nothing while
    /// it has none (Chromium's video is a `SurfaceDrawQuad`, or a
    /// `TextureDrawQuad` of a multi-planar image): bilinearly, `uv_rect` of
    /// it over the quad. That is a part of the whole picture, whose sides
    /// are 1, not so many texels: a stream's next picture may be another
    /// size, and shows in the same place.
    Video {
        stream: VideoStreamId,
        uv_rect: RectF,
    },
    /// What the client process has presented last for one of its canvases as Viz draws the
    /// frame, or nothing while there is none: a part of it as a video's is, for the same
    /// reason. Viz's aggregator replaces it with a `Texture` of that picture, so a
    /// `DirectRenderer` never sees one.
    Presented {
        by: Presenter,
        uv_rect: RectF,
        /// As a `Texture`'s.
        nearest_neighbor: bool,
    },
}

/// What a canvas of a process's that is shown past its page is drawn by: whoever draws it
/// presents its pictures, and no frame of the page's comes with them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub enum Presenter {
    /// A WebGL context ([`WebGlMsg::Present`](crate::webgl::WebGlMsg::Present)).
    WebGl(crate::webgl::WebGlContextId),
    /// What canvases' pictures are made by
    /// ([`GpuRasterMsg::Present`](crate::gpu_raster::GpuRasterMsg::Present)).
    Canvas(crate::gpu_raster::PresentedCanvasId),
}

/// `viz::DrawQuad`. `rect` is in its layer's content space, which its
/// shared quad state's `quad_to_target_transform` maps into the render
/// pass's.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub struct DrawQuad {
    pub rect: RectF,
    /// Index into [`CompositorRenderPass::shared_quad_state_list`].
    pub shared_quad_state: usize,
    pub material: Material,
}

/// `viz::CompositorRenderPass`. Quads are ordered front-to-back, as in
/// Chromium, so renderers draw them in reverse.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompositorRenderPass {
    pub id: RenderPassId,
    pub output_rect: RectF,
    pub damage_rect: RectF,
    pub shared_quad_state_list: Vec<SharedQuadState>,
    pub quad_list: Vec<DrawQuad>,
    /// What the pass drew goes through these, one after the other, before
    /// a quad draws it (`CompositorRenderPass::filters`, cc's
    /// `FilterOperations`), in the pass's pixels: the compositor scales
    /// them into its space (Chromium's `filters_scale`). The root's are
    /// ignored.
    pub filters: Vec<FilterOperation>,
    /// Filters applied to what was already drawn behind a quad drawing this
    /// pass, inside [`Self::backdrop_filter_bounds`]
    /// (`CompositorRenderPass::backdrop_filters`), in the pass's pixels.
    /// The root's are ignored.
    pub backdrop_filters: Vec<FilterOperation>,
    /// The region in this pass's coordinate space where
    /// [`Self::backdrop_filters`] takes effect: the element's border box
    /// with its rounded corners (`CompositorRenderPass::backdrop_filter_bounds`).
    /// `None`, empty, or non-finite bounds leave the backdrop unfiltered.
    pub backdrop_filter_bounds: Option<RRectF>,
    /// An earlier pass, in this one's space, that masks what a quad drawing
    /// this one draws, the filtered backdrop with what the pass drew, after
    /// [`Self::filters`]: kept is only what the mask's alpha covers, nothing
    /// past its output rect (`RenderPassDrawQuad::mask_resource_id`, of a
    /// layer that is a backdrop filter's mask). The root's is ignored.
    pub backdrop_mask: Option<RenderPassId>,
}

/// The wire length of a list of at most `max_len` elements of at most
/// `element` bytes: its length, then each (postcard's sequence, as a
/// [`crate::BoundedVec`]'s).
const fn list_max_wire_len(max_len: usize, element: usize) -> usize {
    checked_add(varint_max_len(max_len), checked_mul(max_len, element))
}

/// A render pass on the wire but its quads and shared quad states: what
/// each of a frame's passes takes, its lists' lengths as long as a frame's
/// quads can make them.
const RENDER_PASS_MAX_WIRE_LEN_BUT_QUADS: usize = {
    let filters = list_max_wire_len(MAX_FILTERS, FilterOperation::MAX_WIRE_LEN);
    let mut len = RenderPassId::MAX_WIRE_LEN;
    len = checked_add(len, checked_mul(2, RectF::MAX_WIRE_LEN));
    len = checked_add(len, varint_max_len(MAX_QUADS.saturating_add(1)));
    len = checked_add(len, varint_max_len(MAX_QUADS));
    len = checked_add(len, checked_mul(2, filters));
    len = checked_add(len, <Option<RRectF>>::MAX_WIRE_LEN);
    checked_add(len, <Option<RenderPassId>>::MAX_WIRE_LEN)
};

/// A frame's quads and shared quad states, those of all its passes.
const QUADS_MAX_WIRE_LEN: usize = checked_add(
    checked_mul(MAX_QUADS, DrawQuad::MAX_WIRE_LEN),
    checked_mul(MAX_QUADS.saturating_add(1), SharedQuadState::MAX_WIRE_LEN),
);

/// Audited by hand, as its lists' limits are a frame's
/// ([`CompositorFrame::check`]), not each pass's: a pass alone in its frame,
/// with all of the frame's quads and states and the most filters. Every
/// field is counted: the worst-case test builds a pass of all of them.
impl MaxWireLen for CompositorRenderPass {
    const MAX_WIRE_LEN: usize = checked_add(RENDER_PASS_MAX_WIRE_LEN_BUT_QUADS, QUADS_MAX_WIRE_LEN);
}

/// `cc::FilterOperation`, those CSS `filter` makes: what a render pass drew
/// (premultiplied) made into another image, the size of its texture.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub enum FilterOperation {
    /// Each color (not premultiplied, 0 to 1) through a 4×5 matrix, row by
    /// row, the last column added (`COLOR_MATRIX`: CSS's `brightness()`,
    /// `grayscale()`, `opacity()`... are such).
    ColorMatrix([f32; 20]),
    /// What was drawn blurred with a Gaussian of `sigma` pixels along each
    /// axis (`BLUR`).
    Blur { sigma: Vector2dF },
    /// A shadow of what was drawn: its alpha blurred by `sigma`, moved by
    /// `offset` and filled with `color`, under what was drawn, or alone if
    /// `shadow_only` (`DROP_SHADOW`).
    DropShadow {
        offset: Vector2dF,
        sigma: Vector2dF,
        color: Color,
        shadow_only: bool,
    },
}

impl FilterOperation {
    /// Whether its numbers are ones Viz can draw with: finite, a blur of
    /// no negative sigma.
    fn can_be_right(&self) -> bool {
        let finite = |v: &[f32]| v.iter().all(|v| v.is_finite());
        match self {
            Self::ColorMatrix(matrix) => finite(matrix),
            Self::Blur { sigma } => finite(&[sigma.x, sigma.y]) && sigma.x >= 0.0 && sigma.y >= 0.0,
            Self::DropShadow { offset, sigma, .. } => {
                finite(&[offset.x, offset.y, sigma.x, sigma.y]) && sigma.x >= 0.0 && sigma.y >= 0.0
            }
        }
    }
}

/// The most filters a render pass has: each is a few passes over its
/// texture on the one thread that draws every client's frames. CSS lists
/// rarely have more than a few; a compositor leaves the rest out.
pub const MAX_FILTERS: usize = 32;

/// `viz::CompositorFrameMetadata`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompositorFrameMetadata {
    pub device_scale_factor: f32,
    /// Monotonic per sink; lets the client match presentation feedback.
    pub frame_token: u64,
    /// Background painted behind all quads (`root_background_color`).
    pub root_background_color: Color,
    /// Background color used for right/bottom gutter strips when an embedded
    /// fallback surface is smaller than the embedder's quad rect (kept apart
    /// from `root_background_color` so semi-transparent subframes do not
    /// double-blend inside their own content rect).
    pub gutter_color: Color,
    /// Child surfaces that must activate at or newer than the named
    /// `LocalSurfaceId` (within the same `EmbedToken`) before this frame
    /// activates (`viz::CompositorFrameMetadata::activation_dependencies`).
    pub activation_dependencies: Vec<SurfaceId>,
    /// Maximum `BeginFrame` ticks Viz waits for `activation_dependencies`
    /// before forcing activation (`0` activates immediately; default
    /// [`DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES`]).
    pub deadline_in_frames: u32,
    /// Monotonic embed-revocation ack barrier, the browser's number, echoed
    /// back to Viz so the `(child_sink, embed_token)` grants the browser
    /// revoked are let go only after the compositor activates a frame that
    /// no longer embeds them.
    pub embed_epoch: u64,
}

/// Audited by hand, as its list's limit is [`CompositorFrame::check`]'s:
/// at most [`MAX_ACTIVATION_DEPENDENCIES`]. Every field is counted: the
/// worst-case test builds metadata of all of them.
impl MaxWireLen for CompositorFrameMetadata {
    const MAX_WIRE_LEN: usize = {
        let mut len = f32::MAX_WIRE_LEN;
        len = checked_add(len, u64::MAX_WIRE_LEN);
        len = checked_add(len, checked_mul(2, Color::MAX_WIRE_LEN));
        len = checked_add(
            len,
            list_max_wire_len(MAX_ACTIVATION_DEPENDENCIES, SurfaceId::MAX_WIRE_LEN),
        );
        len = checked_add(len, u32::MAX_WIRE_LEN);
        checked_add(len, u64::MAX_WIRE_LEN)
    };
}

impl Default for CompositorFrameMetadata {
    fn default() -> Self {
        Self {
            device_scale_factor: 1.0,
            frame_token: 0,
            root_background_color: Color::TRANSPARENT,
            gutter_color: Color::TRANSPARENT,
            activation_dependencies: Vec::new(),
            deadline_in_frames: 0,
            embed_epoch: 0,
        }
    }
}

/// The most hit-test regions a single [`CompositorFrame`] may carry
/// (Chromium's `kMaxHitTestRegionsPerFrame`). Prevents a compromised renderer
/// from flooding Viz or the browser UI thread with unbounded hit-test entries.
pub const MAX_HIT_TEST_REGIONS: usize = 1024;

/// Bitmask of hit-test flags (`viz::HitTestRegionFlags`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct HitTestFlags(u8);

impl HitTestFlags {
    pub const NONE: Self = Self(0);
    /// Events hitting this region belong to the surface itself (`kHitTestMine`).
    pub const MINE: Self = Self(1 << 0);
    /// This region embeds a child surface (`kHitTestChildSurface`).
    pub const CHILD_SURFACE: Self = Self(1 << 1);
    /// Hit test cannot be resolved purely from compositor geometry; ask the
    /// owning renderer for an exact hit test (`kHitTestAsk`).
    pub const ASK: Self = Self(1 << 2);

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn contains(self, flag: Self) -> bool {
        (self.0 & flag.0) == flag.0
    }

    pub const fn has_unknown_bits(self) -> bool {
        (self.0 & !(Self::MINE.0 | Self::CHILD_SURFACE.0 | Self::ASK.0)) != 0
    }
}

/// One embedded child surface hit-test region submitted by a client
/// (`viz::HitTestRegion`).
///
/// `rect` is the visible (clipped) area of the child surface in the child
/// surface's own physical pixel space (so a top-left clip shifts `rect.x`/
/// `rect.y` while keeping the child's `(0, 0)` origin intact). `transform`
/// maps points from the child surface's physical pixel space into the parent
/// surface's physical pixel space (same direction as
/// [`SharedQuadState::quad_to_target_transform`]).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub struct HitTestRegion {
    pub surface_range: SurfaceRange,
    pub flags: HitTestFlags,
    pub rect: RectF,
    pub transform: Transform,
    /// Non-zero 3D rendering context id among siblings in this parent frame
    /// (`0` means standard front-to-back paint order).
    pub sorting_context_id: u32,
}

/// Per-frame hit-test data submitted alongside a [`CompositorFrame`]
/// (`viz::HitTestRegionList`).
///
/// `regions` are ordered front-to-back (topmost child surface first). Omitted
/// (`None` on [`CompositorFrame`]) when the frame has no hittable child
/// surfaces.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HitTestRegionList {
    pub flags: HitTestFlags,
    /// Bounds of this surface in its own physical pixel space.
    pub bounds: RectF,
    pub regions: Vec<HitTestRegion>,
}

/// Audited by hand, as its list's limit is [`CompositorFrame::check`]'s:
/// at most [`MAX_HIT_TEST_REGIONS`]. Every field is counted: the
/// worst-case test builds a list of all of them.
impl MaxWireLen for HitTestRegionList {
    const MAX_WIRE_LEN: usize = checked_add(
        checked_add(HitTestFlags::MAX_WIRE_LEN, RectF::MAX_WIRE_LEN),
        list_max_wire_len(MAX_HIT_TEST_REGIONS, HitTestRegion::MAX_WIRE_LEN),
    );
}

/// One node in Viz's flattened pre-order hit-test tree
/// (`viz::AggregatedHitTestRegion`).
///
/// Children immediately follow their parent in front-to-back order;
/// `child_count` is the total number of descendants (direct and indirect) in
/// this subtree, so skipping a subtree advances by `1 + child_count`.
///
/// `rect` is this region's visible area in its own physical pixel space;
/// `transform` maps this region's physical pixel space to its immediate
/// parent's physical pixel space (`Transform::IDENTITY` for the root).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub struct AggregatedHitTestRegion {
    pub frame_sink_id: FrameSinkId,
    pub flags: HitTestFlags,
    pub rect: RectF,
    pub child_count: u32,
    pub transform: Transform,
    pub device_scale_factor: f32,
    /// Non-zero 3D rendering context id shared among sibling child regions
    /// under the same parent (`0` means standard front-to-back paint order).
    pub sorting_context_id: u32,
}

/// `viz::CompositorFrame`. The last render pass is the root.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompositorFrame {
    pub metadata: CompositorFrameMetadata,
    pub resource_list: Vec<TransferableResource>,
    pub render_pass_list: Vec<CompositorRenderPass>,
    /// Optional per-frame hit-test regions for embedded child surfaces; `None`
    /// when the frame embeds no hittable child surfaces. Boxed so frames
    /// without embedded surfaces pay only a single pointer width.
    pub hit_test: Option<Box<HitTestRegionList>>,
}

/// Audited by hand, as its lists' limits are joint
/// ([`CompositorFrame::check`]'s): its quads and shared quad states are
/// counted together, whichever passes they are in, and each pass but for
/// them. A frame `check` refuses may be longer: a compositor sends none
/// (it keeps to the limits, and debug builds check before they send), and
/// the browser's IO thread passes Viz none. Every field is counted: the
/// worst-case test builds a frame of all of them, every count at its limit.
impl MaxWireLen for CompositorFrame {
    const MAX_WIRE_LEN: usize = {
        let mut len = CompositorFrameMetadata::MAX_WIRE_LEN;
        len = checked_add(
            len,
            list_max_wire_len(MAX_RESOURCES, TransferableResource::MAX_WIRE_LEN),
        );
        len = checked_add(
            len,
            list_max_wire_len(MAX_RENDER_PASSES, RENDER_PASS_MAX_WIRE_LEN_BUT_QUADS),
        );
        len = checked_add(len, QUADS_MAX_WIRE_LEN);
        checked_add(len, <Option<Box<HitTestRegionList>>>::MAX_WIRE_LEN)
    };
}

impl CompositorFrame {
    pub fn root_pass(&self) -> Option<&CompositorRenderPass> {
        self.render_pass_list.last()
    }

    /// Size of the root render pass in physical pixels.
    pub fn size_in_pixels(&self) -> Size {
        self.root_pass()
            .map(|p| {
                Size::new(
                    saturated_cast(p.output_rect.width),
                    saturated_cast(p.output_rect.height),
                )
            })
            .unwrap_or_default()
    }
}

/// The most quads a frame may draw, in all its render passes. Viz puts a
/// frame's vertices in one buffer (six of 104 bytes a quad: 156 MiB, under
/// the 256 MiB a buffer may have on any device it takes) and draws every
/// client's frames on one thread: a frame of millions would hold up every
/// tab's. A page's compositor draws a quad a visible tile, a few thousand
/// at most, and draws no more than this (it leaves the rest out).
pub const MAX_QUADS: usize = 1 << 18;

/// The tile memory a renderer process's compositor keeps, all its local
/// roots together, when it isn't told another (Blink's `kDefaultMemoryMB`,
/// desktops' least): the browser tells its renderers one for their screen
/// and the machine.
pub const DEFAULT_TILE_MEMORY_LIMIT: u64 = 512 << 20;

/// The most shared images a client process keeps in Viz: a texture and
/// what draws it each, whatever their size. A page's compositor keeps a
/// tile one, a few thousand.
pub const SHARED_IMAGES_PER_CLIENT: usize = 65_536;

/// The most tiles with pixels a renderer process's compositor keeps, all
/// its local roots together (cc's `num_resources_limit`): half of what Viz
/// takes, as its tile memory is, so that while one local root waits for
/// another to let its prepainted tiles go it never gets to Viz's.
pub const TILE_IMAGES_PER_PROCESS: usize = SHARED_IMAGES_PER_CLIENT / 2;

// Viz ends a process past its limit, which its compositor never gets to
// only while it keeps to half of it.
const _: () = assert!(TILE_IMAGES_PER_PROCESS.saturating_mul(2) <= SHARED_IMAGES_PER_CLIENT);

/// The bytes of its videos' pictures Viz takes of a client process.
pub const VIDEO_MEMORY_PER_CLIENT: u64 = 512 << 20;

/// The bytes of its videos' pictures a renderer process keeps in Viz, all
/// its local roots together: past it, a picture more isn't made, and its
/// video shows the one it has. Half of what Viz takes, as its tile memory
/// is: a process past Viz's limit is ended.
pub const VIDEO_MEMORY_PER_PROCESS: u64 = VIDEO_MEMORY_PER_CLIENT / 2;

/// The most pictures of videos a renderer process keeps, however small:
/// with its tiles, still no more than Viz takes.
pub const VIDEO_IMAGES_PER_PROCESS: usize = SHARED_IMAGES_PER_CLIENT / 4;

/// The bytes of its 2D canvases' pictures, those that the GPU draws, that Viz
/// takes of a client process, on a machine whose memory isn't known; and, on any,
/// of those of them that its WebGL contexts have.
pub const CANVAS_MEMORY_PER_CLIENT: u64 = 1 << 30;

/// How many pictures of a canvas there are in Viz at once, at most: the one that is
/// shown, the one that a frame yet to be shown has, and one that the next is drawn
/// over. A renderer process counts as many of each of its canvases, so that it is never
/// past what Viz takes: one that there is no room for is drawn on the CPU.
pub const CANVAS_PICTURES: usize = 4;

/// The most pictures that a renderer process has of those canvases, however small.
pub const CANVAS_IMAGES_PER_PROCESS: usize = SHARED_IMAGES_PER_CLIENT / 8;

const _: () = assert!(
    TILE_IMAGES_PER_PROCESS
        .saturating_add(VIDEO_IMAGES_PER_PROCESS)
        .saturating_add(CANVAS_IMAGES_PER_PROCESS)
        <= SHARED_IMAGES_PER_CLIENT
);

/// How much of the GPU's memory Viz lets clients' shared images take
/// (cc's limits, a renderer's own, held once more where the GPU is: in
/// Chromium a GPU process out of memory ends, and the browser starts
/// another; here the GPU is the browser's). A `CreateSharedImage` past one
/// isn't made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct SharedImageLimits {
    /// The bytes of a client process's images, all its frame sinks', but
    /// its videos' and canvases'.
    pub bytes_per_client: u64,
    /// The bytes of its videos' pictures, apart from the rest, so that
    /// neither a page's tiles nor its videos leave the other without.
    pub video_bytes_per_client: u64,
    /// The bytes of its 2D canvases' pictures, apart from both.
    pub canvas_bytes_per_client: u64,
    /// How many a client process has, videos' and canvases' among them.
    pub images_per_client: usize,
    /// The bytes of the images that what each of its recorders has the GPU draw
    /// is drawn with ([`crate::gpu_raster`]): apart from the rest too.
    pub raster_image_bytes_per_client: u64,
    /// The bytes of every client's together, those among them.
    pub bytes: u64,
}

impl Default for SharedImageLimits {
    /// Twice the default tile memory a client, and no limit together (the
    /// machine's memory not known).
    fn default() -> Self {
        Self {
            bytes_per_client: DEFAULT_TILE_MEMORY_LIMIT.saturating_mul(2),
            video_bytes_per_client: VIDEO_MEMORY_PER_CLIENT,
            canvas_bytes_per_client: CANVAS_MEMORY_PER_CLIENT,
            images_per_client: SHARED_IMAGES_PER_CLIENT,
            raster_image_bytes_per_client: IMAGE_MEMORY_PER_CLIENT,
            bytes: u64::MAX,
        }
    }
}

/// What Viz starts with that a process could be sent: the GPU process's
/// first message, once Viz is one (Chromium's `FrameSinkManagerParams`,
/// and the `--gpu-preferences` on a GPU process's command line). What
/// only this process has (how it makes its renderer, its VSync) is the
/// browser's `GpuLauncher`'s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct VizInit {
    /// The browser's own frame, which embeds the tabs': what Viz draws.
    pub root_frame_sink: FrameSinkId,
    /// How much of the GPU's memory the clients' shared images may take.
    pub shared_image_limits: SharedImageLimits,
}

/// The most render passes a frame may have (Viz draws the last).
pub const MAX_RENDER_PASSES: usize = 1024;

/// The most a client's frame's passes other than its root may cover
/// together, in its root pass's areas ([`pass_area`]): Viz draws none past
/// that. Viz's own cap on what a client makes it draw offscreen: its GPU is
/// every client's, and Chromium's only ends its process and starts it again
/// when it runs out. A page's compositor makes passes no larger than what is
/// seen (a render surface is clipped to it), and few deep; it draws those past
/// the cap into the ones around them.
pub const MAX_RENDER_PASS_AREAS: f64 = 8.0;

/// The area a pass of `output_rect` covers: infinite for one of infinity
/// (which no budget takes), none for one of NaN or of no size (which draws
/// nothing). Exact for whole pixels, for a compositor and Viz to add up to the
/// same.
pub fn pass_area(output_rect: RectF) -> f64 {
    f64::from(output_rect.width.max(0.0)) * f64::from(output_rect.height.max(0.0))
}

/// The most resources a frame may have: as many shared images as a client
/// process may have in Viz (more, and some draw nothing). A compositor's
/// frame has a tile with pixels one, and it keeps no more of those than
/// half of this.
pub const MAX_RESOURCES: usize = SHARED_IMAGES_PER_CLIENT;

const _: () = assert!(TILE_IMAGES_PER_PROCESS <= MAX_RESOURCES);

/// What makes a client's message to Viz wrong whatever Viz holds (Chromium's
/// checks as the mojo traits read a `CompositorFrame`, and as
/// `SharedImageStub` validates a shared image's pixels): the client's bad
/// message. What depends on Viz (a shared image it no longer has after a
/// lost device, a sink no longer registered) isn't one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum InvalidFrameSinkMsg {
    /// A frame without a render pass.
    NoRenderPass,
    /// A frame whose root pass draws nothing: an output that is empty, or
    /// no rect at all (NaN).
    EmptyOutput,
    /// More than [`MAX_RENDER_PASSES`].
    TooManyRenderPasses,
    /// More than [`MAX_RESOURCES`].
    TooManyResources,
    /// More than [`MAX_QUADS`] in all the passes.
    TooManyQuads,
    /// More shared quad states than [`MAX_QUADS`] and one (a layer's clip
    /// is a state, whether any of its tiles is drawn or not).
    TooManySharedQuadStates,
    /// A quad of a shared quad state its pass hasn't.
    SharedQuadStateOutOfRange,
    /// A quad of a resource its frame hasn't.
    UnknownResource,
    /// Two resources of one id.
    DuplicateResource,
    /// A resource bigger than a texture Viz can make.
    ResourceSize,
    /// A surface embedded by a client that may embed none (a renderer's
    /// compositor embeds no other's).
    EmbedsSurface,
    /// Two render passes of one id.
    DuplicateRenderPass,
    /// A render pass with more than [`MAX_FILTERS`], or one of numbers Viz
    /// can't draw with (not finite, a negative blur).
    Filters,
    /// A quad of the root pass blended other than over what is under it:
    /// a client's root pass may be merged into the pass embedding it, where
    /// a mask would cut away what the embedder drew (a mask layer is in a
    /// render surface of its own), and a `mix-blend-mode` would be with the
    /// embedder's colors, which are none of the client's to know.
    RootBlendMode,
    /// A quad with a `mix-blend-mode` that doesn't draw a render pass: what
    /// is mixed is a group, drawn whole first.
    MixedQuad,
    /// A quad drawing a render pass that isn't before its own in the list
    /// (none of that id, itself, or one after it: Chromium's
    /// `ResolvedFrameData` refuses a frame so, which also keeps a pass from
    /// drawing itself).
    RenderPassNotDrawnBefore,
    /// A `CreateSharedImage` of no size, or pixels that aren't those of a
    /// texture of its size Viz can make, or of a video's picture of it.
    SharedImagePixels,
    /// More than [`MAX_VIDEO_STREAMS`] quads of videos in all the passes.
    TooManyVideos,
    /// A `HitTestRegionList` exceeding [`MAX_HIT_TEST_REGIONS`], containing
    /// unknown flags, or containing non-finite or negative-size geometry.
    HitTestRegions,
    /// A `SurfaceRange` whose `end` is strictly older than `start` within the
    /// same `(FrameSinkId, EmbedToken)`.
    InvalidSurfaceRange,
    /// `activation_dependencies` past [`MAX_ACTIVATION_DEPENDENCIES`] or
    /// `deadline_in_frames` past [`MAX_ACTIVATION_DEADLINE_IN_FRAMES`].
    InvalidActivationSync,
}

fn rect_is_finite_non_negative(r: RectF) -> bool {
    r.x.is_finite()
        && r.y.is_finite()
        && r.width.is_finite()
        && r.height.is_finite()
        && r.width >= 0.0
        && r.height >= 0.0
}

fn transform_is_finite(t: Transform) -> bool {
    t.is_finite()
}

/// Whether `pixels` bytes are the pixels of an RGBA8 texture of `size`
/// Viz can make: no side past [`MAX_TEXTURE_SIZE`], and as many as the
/// size has (Chromium's `CheckedNumeric` size of a shared bitmap).
pub fn pixels_fit(size: Size, pixels: usize) -> bool {
    size.width <= MAX_TEXTURE_SIZE
        && size.height <= MAX_TEXTURE_SIZE
        && size.checked_byte_size() == Some(pixels)
}

impl CompositorFrame {
    /// Whether the frame can be right, from a client that `may_embed`
    /// others' surfaces (the browser's own UI) or not (a renderer's).
    /// Coordinates of NaN or infinity are not checked, nor are matrices:
    /// they draw nothing, and wgpu takes them (vertices aren't validated);
    /// a quad of a matrix that can't be inverted isn't drawn.
    pub fn check(&self, may_embed: bool) -> Result<(), InvalidFrameSinkMsg> {
        let Some(root) = self.root_pass() else {
            return Err(InvalidFrameSinkMsg::NoRenderPass);
        };
        if !(root.output_rect.width > 0.0 && root.output_rect.height > 0.0) {
            return Err(InvalidFrameSinkMsg::EmptyOutput);
        }
        if self.render_pass_list.len() > MAX_RENDER_PASSES {
            return Err(InvalidFrameSinkMsg::TooManyRenderPasses);
        }
        if self.resource_list.len() > MAX_RESOURCES {
            return Err(InvalidFrameSinkMsg::TooManyResources);
        }
        let (mut quads, mut states) = (0_usize, 0_usize);
        for pass in &self.render_pass_list {
            quads = quads.saturating_add(pass.quad_list.len());
            states = states.saturating_add(pass.shared_quad_state_list.len());
            if pass.filters.len() > MAX_FILTERS
                || !pass.filters.iter().all(FilterOperation::can_be_right)
                || pass.backdrop_filters.len() > MAX_FILTERS
                || !pass
                    .backdrop_filters
                    .iter()
                    .all(FilterOperation::can_be_right)
            {
                return Err(InvalidFrameSinkMsg::Filters);
            }
        }
        if quads > MAX_QUADS {
            return Err(InvalidFrameSinkMsg::TooManyQuads);
        }
        if states > MAX_QUADS.saturating_add(1) {
            return Err(InvalidFrameSinkMsg::TooManySharedQuadStates);
        }
        if root
            .shared_quad_state_list
            .iter()
            .any(|state| state.blend_mode != BlendMode::SrcOver)
        {
            return Err(InvalidFrameSinkMsg::RootBlendMode);
        }
        let mut resources = std::collections::HashSet::with_capacity(self.resource_list.len());
        for resource in &self.resource_list {
            if !resources.insert(resource.id) {
                return Err(InvalidFrameSinkMsg::DuplicateResource);
            }
            // Its size is what the quads sample in.
            if resource.size.width > MAX_TEXTURE_SIZE || resource.size.height > MAX_TEXTURE_SIZE {
                return Err(InvalidFrameSinkMsg::ResourceSize);
            }
        }
        // The passes before the one being looked at: what its quads may
        // draw.
        let mut drawn = std::collections::HashSet::with_capacity(self.render_pass_list.len());
        let mut videos = 0_usize;
        for pass in &self.render_pass_list {
            if pass
                .backdrop_mask
                .is_some_and(|mask| !drawn.contains(&mask))
            {
                return Err(InvalidFrameSinkMsg::RenderPassNotDrawnBefore);
            }
            for quad in &pass.quad_list {
                let Some(state) = pass.shared_quad_state_list.get(quad.shared_quad_state) else {
                    return Err(InvalidFrameSinkMsg::SharedQuadStateOutOfRange);
                };
                if state.blend_mode.mixes() && !matches!(quad.material, Material::RenderPass { .. })
                {
                    return Err(InvalidFrameSinkMsg::MixedQuad);
                }
                match quad.material {
                    Material::RenderPass { render_pass_id } => {
                        if !drawn.contains(&render_pass_id) {
                            return Err(InvalidFrameSinkMsg::RenderPassNotDrawnBefore);
                        }
                    }
                    Material::SolidColor { .. } => {}
                    Material::Texture { resource_id, .. } => {
                        if !resources.contains(&resource_id) {
                            return Err(InvalidFrameSinkMsg::UnknownResource);
                        }
                    }
                    Material::Surface { surface_range, .. } => {
                        if !may_embed {
                            return Err(InvalidFrameSinkMsg::EmbedsSurface);
                        }
                        if !surface_range.is_valid() {
                            return Err(InvalidFrameSinkMsg::InvalidSurfaceRange);
                        }
                    }
                    // One that presented nothing, or that there isn't, draws nothing.
                    // There may be more of them than contexts: those of canvases whose
                    // contexts went.
                    Material::Presented { .. } => {}
                    // One of a stream Viz has no picture of draws nothing,
                    // as one whose player has sent none yet.
                    Material::Video { .. } => {
                        videos = videos.saturating_add(1);
                        if videos > MAX_VIDEO_STREAMS {
                            return Err(InvalidFrameSinkMsg::TooManyVideos);
                        }
                    }
                }
            }
            if !drawn.insert(pass.id) {
                return Err(InvalidFrameSinkMsg::DuplicateRenderPass);
            }
        }
        if self.metadata.activation_dependencies.len() > MAX_ACTIVATION_DEPENDENCIES
            || self.metadata.deadline_in_frames > MAX_ACTIVATION_DEADLINE_IN_FRAMES
        {
            return Err(InvalidFrameSinkMsg::InvalidActivationSync);
        }
        if !may_embed && !self.metadata.activation_dependencies.is_empty() {
            return Err(InvalidFrameSinkMsg::EmbedsSurface);
        }
        if let Some(hit_test) = &self.hit_test {
            if hit_test.regions.len() > MAX_HIT_TEST_REGIONS
                || hit_test.flags.has_unknown_bits()
                || !rect_is_finite_non_negative(hit_test.bounds)
            {
                return Err(InvalidFrameSinkMsg::HitTestRegions);
            }
            for region in &hit_test.regions {
                if region.flags.has_unknown_bits()
                    || !rect_is_finite_non_negative(region.rect)
                    || !transform_is_finite(region.transform)
                {
                    return Err(InvalidFrameSinkMsg::HitTestRegions);
                }
                if !region.surface_range.is_valid() {
                    return Err(InvalidFrameSinkMsg::InvalidSurfaceRange);
                }
            }
            if !may_embed && !hit_test.regions.is_empty() {
                return Err(InvalidFrameSinkMsg::EmbedsSurface);
            }
        }
        Ok(())
    }

    /// Every [`SurfaceId`] embedded by any render pass in this frame (both
    /// primary `end` and fallback `start`).
    pub fn embedded_surfaces(&self) -> impl Iterator<Item = SurfaceId> + '_ {
        self.render_pass_list
            .iter()
            .flat_map(|pass| {
                pass.quad_list
                    .iter()
                    .filter_map(|quad| match quad.material {
                        Material::Surface { surface_range, .. } => {
                            Some(surface_range.surface_ids())
                        }
                        _ => None,
                    })
            })
            .flatten()
    }

    /// Every [`SurfaceId`] referenced by [`Self::hit_test`] (both primary `end`
    /// and fallback `start`).
    pub fn hit_test_surfaces(&self) -> impl Iterator<Item = SurfaceId> + '_ {
        self.hit_test
            .iter()
            .flat_map(|list| list.regions.iter())
            .flat_map(|region| region.surface_range.surface_ids())
    }

    /// Every [`SurfaceId`] declared in [`CompositorFrameMetadata::activation_dependencies`].
    pub fn activation_dependency_surfaces(&self) -> impl Iterator<Item = SurfaceId> + '_ {
        self.metadata.activation_dependencies.iter().copied()
    }
}

/// Client -> Viz (`viz.mojom.CompositorFrameSink`).
#[derive(Debug, Clone, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum CompositorFrameSinkMsg {
    /// A frame, in answer to a `BeginFrame` (the browser's own UI submits
    /// without one).
    /// @boundary size=bounded(89MiB); retain=viz-surface; auth=sink-grants
    SubmitCompositorFrame {
        local_surface_id: LocalSurfaceId,
        frame: CompositorFrame,
    },
    /// Whether the client wants `BeginFrame`s (`SetNeedsBeginFrame`): it has
    /// something to draw, or animation frame callbacks to run.
    SetNeedsBeginFrame(bool),
    /// The answer to a `BeginFrame` that produced no frame
    /// (`DidNotProduceFrame`), so the source may send the next.
    DidNotProduceFrame,
    /// Pixels to put on the GPU as the shared image `mailbox`, a number of
    /// the client's own (`SharedImageInterface::CreateSharedImage` with
    /// pixels; Chromium's client makes the mailbox too): `size` of them, a
    /// tile's or a video's picture's, as `format` says. Sent as soon as
    /// they are drawn (or decoded), before the frame that shows them, which
    /// names the mailbox alone, or the stream's message that does; the
    /// channel keeps the two in order, so there are no sync tokens. Viz
    /// hands the buffer back once the pixels are on the GPU
    /// ([`CompositorFrameSinkClientMsg::SharedImagePixelsReturned`]): the client draws its next
    /// into it. The pixels are shared with whoever drew them, not copied
    /// into the message: the client's own buffer within a process, and a
    /// region of the channel's it drew in from a process of its own
    /// (which is its to draw in again when Viz lets the pixels go). From a
    /// process of its own they are never in the message, and are a tile's
    /// at most ([`MAX_SHARED_IMAGE_BYTES`]), or a video's picture's
    /// ([`MAX_VIDEO_IMAGE_BYTES`]): a client waits for a region
    /// rather than send them any other way, so what Viz has yet to take of
    /// a renderer's pixels is never more than the regions it was given.
    /// @boundary size=region(16MiB); retain=viz-surface; auth=sink-grants
    CreateSharedImage {
        mailbox: Mailbox,
        size: Size,
        format: SharedImageFormat,
        pixels: crate::RegionBuffer,
    },
    /// The picture a decoder of the client process's, in Viz's process, left
    /// on the GPU, as the shared image `mailbox`: for a stream to show as it
    /// does one whose pixels came with it. (Chromium's decoder makes the
    /// shared image itself, and its client hears the mailbox.) Nothing is
    /// copied: Viz draws the decoder's own textures, and the decoder has them
    /// again once the image is gone and the GPU has read it for the last
    /// time.
    ///
    /// What its samples stand for is the client's to say, who settles it for
    /// each of a video's pictures alike, whoever decoded them. Its first
    /// image is a picture's only one. Of one that isn't there (its decoder
    /// may have gone meanwhile) none is made, which isn't a bad message.
    /// @boundary size=fixed; retain=viz-surface; auth=sink-grants
    CreateDecodedImage {
        mailbox: Mailbox,
        picture: DecodedPictureId,
        color_space: YuvColorSpace,
    },
    /// A picture that a WebGL context of the client process's draws, as the shared image
    /// `mailbox`: the process has asked the context to show it before
    /// ([`WebGlMsg::Show`](crate::webgl::WebGlMsg::Show)). It may be yet to be drawn: a
    /// frame that draws the image is shown once it is, however long that takes, and the
    /// client gets no `BeginFrame` till then. (Chromium's context makes its shared images
    /// itself, and a frame's resource says by a sync token when it is drawn.)
    ///
    /// Its first image is a picture's only one. Of one that isn't there (its context may
    /// have gone with another GPU process) none is made, which isn't a bad message.
    /// @boundary size=fixed; retain=viz-surface; auth=sink-grants
    CreateWebGlImage {
        mailbox: Mailbox,
        picture: crate::webgl::WebGlPictureId,
    },
    /// The client is done with the shared image `mailbox`
    /// (`DestroySharedImage`). Viz lets its texture go once no frame it
    /// holds draws it. A stream that shows it shows nothing from then on,
    /// and one it was next in goes on without it.
    DestroySharedImage { mailbox: Mailbox },
    /// The pictures the video `stream` shows next, wherever the client's
    /// frames have it, in the order of their times (Firefox's
    /// `CompositableOperation`'s `OpUseTexture`), in place of those it was
    /// told of before and hasn't come to. From the video's player,
    /// whatever the compositor and the page are doing: as each display
    /// refresh comes Viz picks the last whose time has come, and draws
    /// again for it with the page's last frame.
    ///
    /// Until the time of one comes the video keeps the picture it has: the
    /// last of those before whose time had come as this did. So with none
    /// it stays where it is, which is how a player pauses. One naming an
    /// image the client has none of is passed over.
    /// @boundary size=bounded(1KiB); retain=viz-surface; auth=sink-grants
    SetVideoFrames {
        stream: VideoStreamId,
        frames: crate::BoundedVec<VideoFrame, MAX_VIDEO_FRAMES>,
    },
    /// The video `stream` is gone: it shows nothing.
    RemoveVideo { stream: VideoStreamId },
}

/// The most bytes of pixels a `CreateSharedImage` from a renderer process
/// has, but a video's picture's ([`MAX_VIDEO_IMAGE_BYTES`]): a tile's (256
/// by 256, four bytes each), which is all else a renderer makes shared
/// images of. The regions a renderer is given to draw them in are as long.
pub const MAX_SHARED_IMAGE_BYTES: usize = 256 * 256 * 4;

/// Whether `bytes` bytes are the pixels of a shared image of `size` and
/// `format` Viz can make: some size, and those of it ([`pixels_fit`]), or
/// a video's picture ([`is_video_size`]) with each of its planes among
/// them.
pub fn is_shared_image(size: Size, format: SharedImageFormat, bytes: usize) -> bool {
    match format {
        SharedImageFormat::Rgba8Premul => !size.is_empty() && pixels_fit(size, bytes),
        SharedImageFormat::I420(layout) => is_video_size(size) && layout.fits(size, bytes),
    }
}

/// Whether a `CreateSharedImage` from a renderer process can be right:
/// pixels of an image Viz can make ([`is_shared_image`]), no more of them
/// than a tile's, or than a video's picture is written in.
pub fn check_shared_image(
    size: Size,
    format: SharedImageFormat,
    bytes: usize,
) -> Result<(), InvalidFrameSinkMsg> {
    let most = match format {
        SharedImageFormat::Rgba8Premul => MAX_SHARED_IMAGE_BYTES,
        SharedImageFormat::I420(_) => MAX_VIDEO_IMAGE_BYTES,
    };
    if is_shared_image(size, format, bytes) && bytes <= most {
        Ok(())
    } else {
        Err(InvalidFrameSinkMsg::SharedImagePixels)
    }
}

impl CompositorFrameSinkMsg {
    /// Whether the message can be right, from a client that `may_embed`
    /// others' surfaces or not ([`CompositorFrame::check`]).
    pub fn check(&self, may_embed: bool) -> Result<(), InvalidFrameSinkMsg> {
        match self {
            Self::SubmitCompositorFrame { frame, .. } => frame.check(may_embed),
            Self::CreateSharedImage {
                size,
                format,
                pixels,
                ..
            } => check_shared_image(*size, *format, pixels.len()),
            Self::SetNeedsBeginFrame(_)
            | Self::DidNotProduceFrame
            // Which pictures there are, Viz knows.
            | Self::CreateDecodedImage { .. }
            | Self::CreateWebGlImage { .. }
            | Self::DestroySharedImage { .. }
            // Whose images they are, and how many streams there are, Viz
            // knows.
            | Self::SetVideoFrames { .. }
            | Self::RemoveVideo { .. } => Ok(()),
        }
    }
}

/// Default 60 Hz frame interval in milliseconds (`1000.0 / 60.0`), used when
/// headless or when no native display refresh rate is known.
pub const DEFAULT_BEGIN_FRAME_INTERVAL_MS: f64 = 1000.0 / 60.0;

/// `viz::BeginFrameArgs`: a frame is due. Viz sends it to the clients that
/// asked (`CompositorFrameSinkClient::OnBeginFrame`), and each answers with
/// a frame or `DidNotProduceFrame` before it gets the next.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub struct BeginFrameArgs {
    /// Increases by one with every `BeginFrame` the source sends.
    pub sequence: u64,
    /// When the frame is for, in milliseconds on the source's clock (real
    /// time in a window; frames times 1000/60 when headless, so tests see
    /// the same times every run). `requestAnimationFrame` callbacks get it.
    pub frame_time: f64,
    /// Nominal interval between frames on the display driving this source, in
    /// milliseconds (e.g. ~16.667 at 60 Hz, ~8.333 at 120 Hz). Compositor
    /// schedulers scale their commit deadline from this so high-refresh
    /// displays never burn an entire frame waiting on a slow main thread.
    pub interval_ms: f64,
    /// When what is drawn for it is seen: the display's next refresh, on the
    /// clock all processes share. From one frame to the next it goes on as
    /// evenly as the display refreshes, as the moments at which a client
    /// comes to them don't, and a page's script has a video's picture by it.
    pub seen_at: ipc::TimeTicks,
}

/// Browser -> Viz (`viz.mojom.DisplayPrivate`).
#[derive(Debug, Clone, Serialize, Deserialize, MaxWireLen)]
pub enum DisplayMsg {
    /// The output surface (window) changed size, in physical pixels, or
    /// its device scale factor: both as they are now, so a window moved
    /// to a screen of another scale has the two change together
    /// (Chromium's `CALayerTreeCoordinator::Resize`). Viz in the browser's
    /// process has the window, and takes its scale from that.
    Resize(Size, f32),
    /// Updates the theme-matched OS window backdrop color behind the primary
    /// swapchain (used by native OS compositor presenters during resize).
    SetBackgroundColor(Color),
    /// Draw again even without new frames (e.g. the window was exposed).
    ForceRedraw,
    /// Loses the GPU device, as a driver reset would: `about:gpulost`
    /// (Chromium has no such URL; its `chrome://gpucrash` crashes the GPU
    /// process, as `about:gpucrash` does).
    LoseContext,
    /// A copy of the next frame drawn, even if nothing changed
    /// (`viz::Surface::RequestCopyOfOutput`, which DevTools' screenshots
    /// and web tests' pixel dumps use).
    /// Viz answers it with `VizHostMsg::CopyOutputResult`, under the
    /// number the browser gave it.
    RequestCopyOfOutput(CopyOutputRequestId),
    /// `CrGpuMain` hangs, for the GPU process's watchdog to end the
    /// process: `about:gpuhang`, which the GPU process's IO thread is told
    /// (`gpu_channel::GpuDebug::Hang`). Viz with no watchdog (the
    /// browser's threads) doesn't hang.
    Hang,
    Shutdown,
}

/// The number the browser gives a copy request
/// (`DisplayMsg::RequestCopyOfOutput`; Chromium's `viz::CopyOutputRequest`,
/// whose result goes back on a pipe of its own), which Viz's answer names
/// (`VizHostMsg::CopyOutputResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct CopyOutputRequestId(pub u64);

/// Viz -> client (`viz.mojom.CompositorFrameSinkClient`): what Viz tells
/// the client that submits frames for a sink, by way of the client's
/// [`FrameSinkClient`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub enum CompositorFrameSinkClientMsg {
    /// `OnBeginFrame`: a frame is due.
    OnBeginFrame(BeginFrameArgs),
    /// The pixels `CreateSharedImage` brought for the mailbox are on the
    /// GPU (or weren't taken): Viz holds their buffer no more, and the
    /// client draws its next into it.
    SharedImagePixelsReturned(Mailbox),
    /// The client's shared images are gone: Viz took a new GPU device
    /// (every client hears it), or couldn't make one of the client's
    /// process for want of memory (every client's together at Viz's
    /// limit, or the GPU's out; each of that process's clients hears it).
    /// The client lets all its tiles go and rasters them again (Chromium's
    /// GPU process loses the client's context,
    /// `CommandBufferClient::OnDestroyed`).
    ContextLost,
    /// What the client's videos show in the frame just drawn that they
    /// didn't in the last (Firefox's `ImageCompositeNotification`): one
    /// message a frame, however many they are, and none for a frame in
    /// which none changed. For their players, which count by it the
    /// pictures no one saw, whatever the client's compositor is doing.
    VideoFramesShown(VideoFramesShown),
}

/// The client's end that Viz tells it by ([`CompositorFrameSinkClientMsg`]),
/// handed to Viz with the sink (`VizMsg::RegisterFrameSinkId`; Chromium's
/// `PendingRemote<CompositorFrameSinkClient>`, which the browser passes on
/// to Viz in `CreateCompositorFrameSink`). Viz owns it, and its GPU thread
/// a copy for each shared image it puts on the GPU: no table is shared
/// between the threads. Within the browser process it is a callback, called
/// on Viz's threads, that puts the message on the client's way; what goes
/// by it is data, but the end itself doesn't cross a process.
#[derive(Clone, Serialize, Deserialize)]
pub struct FrameSinkClient {
    #[serde(skip)]
    send: Option<Arc<dyn Fn(CompositorFrameSinkClientMsg) + Send + Sync>>,
}

impl FrameSinkClient {
    /// `send` is called on Viz's threads, so it only posts `msg` to the
    /// client's own (as a channel write does).
    pub fn new(send: impl Fn(CompositorFrameSinkClientMsg) + Send + Sync + 'static) -> Self {
        Self {
            send: Some(Arc::new(send)),
        }
    }

    pub fn send(&self, msg: CompositorFrameSinkClientMsg) {
        if let Some(send) = &self.send {
            send(msg);
        }
    }
}

impl std::fmt::Debug for FrameSinkClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FrameSinkClient")
    }
}

/// The most regions Viz's aggregated hit-test list has: four times what one
/// frame may have ([`MAX_HIT_TEST_REGIONS`]), past which Viz stops adding
/// (the regions behind are hit as the surface they are in).
pub const MAX_AGGREGATED_HIT_TEST_REGIONS: usize = MAX_HIT_TEST_REGIONS * 4;

/// Viz's aggregated hit-test regions
/// (`VizHostMsg::AggregatedHitTestRegionListUpdated`), no more than
/// [`MAX_AGGREGATED_HIT_TEST_REGIONS`]: shared, not copied, from Viz's
/// thread to the browser's UI thread within a process, and refused past
/// the limit when read from a GPU process.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(transparent)]
pub struct AggregatedHitTestRegions(Arc<[AggregatedHitTestRegion]>);

impl AggregatedHitTestRegions {
    /// `regions`, if there are no more than the limit.
    pub fn new(regions: Arc<[AggregatedHitTestRegion]>) -> Option<Self> {
        (regions.len() <= MAX_AGGREGATED_HIT_TEST_REGIONS).then_some(Self(regions))
    }

    pub fn into_regions(self) -> Arc<[AggregatedHitTestRegion]> {
        self.0
    }
}

impl std::ops::Deref for AggregatedHitTestRegions {
    type Target = [AggregatedHitTestRegion];

    fn deref(&self) -> &[AggregatedHitTestRegion] {
        &self.0
    }
}

/// Read as a list of the limit's length at most: a longer one is a GPU
/// process's bad message.
impl<'de> Deserialize<'de> for AggregatedHitTestRegions {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let regions = crate::BoundedVec::<
            AggregatedHitTestRegion,
            MAX_AGGREGATED_HIT_TEST_REGIONS,
        >::deserialize(deserializer)?;
        Ok(Self(Arc::from(regions.into_inner())))
    }
}

/// Audited by hand, as its list's limit is its constructor's and its
/// reader's: at most [`MAX_AGGREGATED_HIT_TEST_REGIONS`] regions, each as
/// long as a region can be (`the_longest_hit_test_list_is_as_long_as_its_bound`).
impl MaxWireLen for AggregatedHitTestRegions {
    const MAX_WIRE_LEN: usize = list_max_wire_len(
        MAX_AGGREGATED_HIT_TEST_REGIONS,
        AggregatedHitTestRegion::MAX_WIRE_LEN,
    );
}

/// The most bytes of text Viz tells the browser of its GPU: why it can't
/// draw, and each of what its adapter says of itself. Longer is cut.
pub const MAX_GPU_TEXT_BYTES: usize = 1024;

/// Text Viz tells the browser of its GPU ([`MAX_GPU_TEXT_BYTES`] at most).
pub type GpuText = crate::BoundedString<MAX_GPU_TEXT_BYTES>;

/// `text` as Viz tells it the browser: cut to [`MAX_GPU_TEXT_BYTES`], at a
/// character's end.
pub fn gpu_text(text: &str) -> GpuText {
    GpuText::try_new(crate::bounded::truncate_utf8_bytes(
        text,
        MAX_GPU_TEXT_BYTES,
    ))
    .unwrap_or_default()
}

/// The most bytes of pixels a copy of the output has: what one message
/// holds (a little less than its limit, for the rest of it), 33 million
/// pixels and more (an 8K screen's 7680 by 4320 is 33.2 million). Viz has
/// no copy of a larger output, in a process of its own or not.
pub const MAX_COPY_OUTPUT_BYTES: usize = crate::bounded::MAX_MESSAGE_WIRE_LEN - 1024;

/// Viz -> browser (`viz.mojom.FrameSinkManagerClient`): what Viz tells the
/// browser, each of a frame sink the browser registered. The browser, which
/// keeps whose each sink is, takes it to them on its UI thread; one of a
/// sink it doesn't know (invalidated already, or a number it never gave)
/// is dropped.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum VizHostMsg {
    /// `OnFirstSurfaceActivation`: the sink's first frame has come, once
    /// for each time it is registered. What showed in its place may go.
    FirstSurfaceActivation(FrameSinkId),
    /// `OnFrameTokenChanged`: Viz activated a frame of the sink carrying
    /// this frame token and `LocalSurfaceId`, so visual-state waits and
    /// resize backpressure observe exact activation.
    FrameTokenChanged(FrameSinkId, u64, LocalSurfaceId),
    /// `OnAggregatedHitTestRegionListUpdated`: the display's aggregated
    /// hit-test regions changed. Sent before the `FrameTokenChanged` of the
    /// activation that changed them, so input that follows a frame token
    /// sees the new regions.
    /// @boundary size=bounded(676KiB); retain=none; auth=gpu-process
    AggregatedHitTestRegionListUpdated(AggregatedHitTestRegions),
    /// A renderer process sent Viz what it can't have sent
    /// (Chromium's `mojo::ReportBadMessage`): the browser ends it. Viz
    /// takes nothing more of it.
    BadMessage(ChildProcessId, FrameSinkBadMessage),
    /// The copy the request with this number asked for, of the next frame
    /// drawn; `None` if the output can't be read back, or is larger than a
    /// copy may be ([`MAX_COPY_OUTPUT_BYTES`]; Chromium's
    /// `CopyOutputResultSender`).
    /// @boundary size=bounded(128MiB); retain=none; auth=gpu-process
    CopyOutputResult(CopyOutputRequestId, Option<CopyOutputResult>),
    /// Viz has no GPU device that draws, and draws nothing more: none
    /// could be made, or a lost one's next one can't draw (Chromium's GPU
    /// process ends itself so, `GpuHostImpl::DidFailInitialize`). The
    /// browser ends as closing it does.
    /// @boundary size=bounded(1KiB); retain=none; auth=gpu-process
    GpuFailed(GpuText),
    /// The GPU Viz draws with: once it has a device, and again each time it
    /// takes a new one (Chromium's `GpuHostImpl::DidInitialize`).
    /// @boundary size=bounded(5KiB); retain=none; auth=gpu-process
    GpuInfo(GpuInfo),
    /// Where a GPU process draws a window's output
    /// (`GpuOutput::Window`), for the browser to show in the window
    /// (Chromium's `DisplayClient::OnDisplayReceivedCALayerParams`): once
    /// it has made it. The browser hosts whatever is named; a number that
    /// names nothing shows nothing.
    CaLayerParams(CaContextId),
    /// Whether Viz in a GPU process wants the ticks of the display the
    /// browser has (`GpuInit::forwarded_vsync`; Chromium's
    /// `ExternalBeginFrameSourceClient::OnNeedsBeginFrames`): as it starts
    /// and stops needing `BeginFrame`s, not each frame. The browser starts
    /// and stops the display's VSync so; with nothing to forward, it does
    /// nothing.
    NeedsVSync(bool),
    /// Whether a GPU process has its GPU decode videos: said before it has a
    /// driver do any of that, and once the last of its decoders is gone; and as it
    /// opens the driver, before it says what it draws with. If the
    /// process ends in between, that may be why.
    DecodesVideos(bool),
    /// A GPU process is about to open the driver that WebGL is drawn by, or has: before
    /// it says what it draws with, or on macOS once a page draws. If the process ends in
    /// between, that may be why.
    OpensWebGl(bool),
    /// A renderer process wants a WebGL context for the page that it says it has in this local
    /// root, or for a shared worker of its (`WebGlMsg::Create`). There is none till the browser
    /// answers ([`VizMsg::AnswersWebGl`]), which knows what site that is and whether it keeps
    /// breaking the GPU: a renderer isn't asked, as it may be the page's. Of a renderer process,
    /// no more of them wait for their answers than it may have contexts.
    /// @boundary size=fixed; reply=VizMsg::AnswersWebGl; retain=webgl-context; auth=gpu-process
    AsksForWebGl {
        ask: WebGlAsk,
        process: ChildProcessId,
        local_root: Option<LocalFrameToken>,
    },
    /// The driver gave up the WebGL context that there might be by the answer to this ask, for
    /// what its page had it do, and goes on with the others: it is gone next. The browser
    /// ignores one that it knows nothing of.
    WebGlBroke(WebGlAsk),
    /// Nothing is drawn any more with a context that the browser said there may be, or never
    /// was: said once of each.
    WebGlGone(WebGlAsk),
}

/// The number of a Core Animation context (macOS's `CAContextID`,
/// Chromium's `gfx::CALayerParams::ca_context_id`): what a process that
/// draws a layer gives the process that shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct CaContextId(pub u32);

/// Why Viz refused a renderer process's message
/// ([`VizHostMsg::BadMessage`]), as the browser's reasons for ending a
/// renderer name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum FrameSinkBadMessage {
    /// For a sink the browser never let the process have, or let go of
    /// after the process said it was done with it ([`SinkGrant`]).
    UnknownFrameSink,
    /// What it says can't be right: a surface embedded the browser didn't
    /// let the frame's sink embed, or a revocation the frame says it was
    /// drawn after that the browser never made.
    Invalid(InvalidFrameSinkMsg),
    /// More shared images than it may have, or more videos: which its
    /// compositor, keeping to its own memory for tiles and for videos'
    /// pictures, never asks for.
    SharedImagesPastLimit,
    /// What it wrote to its channel to the GPU process isn't a message of
    /// that channel's: one that doesn't decode, or for no destination.
    Channel,
    /// It doesn't read what Viz tells it: more than its channel to the
    /// GPU process keeps for it waits (`ipc::core::channel::MAX_QUEUED_BYTES`).
    NotReading,
    /// It sent one of its videos' decoders more than that has room for, or a
    /// packet after the last, or it made two of one number, or asked for a
    /// picture's samples before it had those of the last
    /// ([`crate::video_decoder::VideoDecoderMsg`]).
    VideoDecoder,
    /// It sent one of its WebGL contexts more than there is room for, or what is
    /// no command, or it asked two things at once; or it made more contexts than
    /// it may have, or two of one number, or named one that there never was
    /// ([`crate::webgl::WebGlMsg`]).
    WebGl,
    /// It sent tiles to draw ([`crate::gpu_raster::TileBatch`]) that can't be, or
    /// whose commands are none that a recorder writes.
    GpuRaster,
}

/// `viz::CopyOutputResult`: the output as drawn, in physical pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub struct CopyOutputResult {
    pub size: Size,
    /// RGBA8, premultiplied, tightly packed: `size`'s width times its
    /// height times 4 bytes, which the browser checks.
    pub pixels: crate::BoundedBigBuffer<MAX_COPY_OUTPUT_BYTES>,
}

impl CopyOutputResult {
    /// A copy of `size` whose pixels are `pixels`; `None` if they are more
    /// than a copy may have ([`MAX_COPY_OUTPUT_BYTES`]).
    pub fn new(size: Size, pixels: impl Into<BigBuffer>) -> Option<Self> {
        Some(Self {
            size,
            pixels: crate::BoundedBigBuffer::try_new(pixels).ok()?,
        })
    }
}

/// The GPU Viz draws with, as its adapter says (Chromium's
/// `gpu::GPUInfo::GPUDevice`, with what else machopo knows of it).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct GpuInfo {
    /// PCI ids; 0 where the platform has none.
    pub vendor_id: u32,
    pub device_id: u32,
    /// The adapter's name.
    pub device_string: GpuText,
    /// The driver's name, and its version or what else it says of itself.
    pub driver_vendor: GpuText,
    pub driver_version: GpuText,
    /// What kind of adapter: integrated, discrete, a CPU...
    pub adapter_type: GpuText,
    /// The graphics API drawn with: Vulkan, Metal, DX12...
    pub backend: GpuText,
}

/// What the browser lets a renderer process's frame sinks do, or no
/// longer: Viz checks what the process sends for its sinks
/// ([`VizMsg::FrameSinkFrom`]) by these, and what doesn't keep to them is
/// the process's bad message (Chromium's Viz needs no such grants: each
/// sink has a pipe of its own, which the browser hands Viz, and a surface
/// is embedded by an unguessable token alone).
///
/// The browser sends one before it tells the renderer what it allows: by
/// the way the renderer's messages take to Viz while Viz is threads of the
/// browser's, so Viz has it first; with Viz in a GPU process, by the
/// browser's channel to it, numbered, and the renderer waits for the GPU
/// process to say it has them (`crate::frame_sink_channel`). The epochs are
/// the browser's: a frame that says it was drawn before one
/// (`CompositorFrameMetadata::embed_epoch`) may still embed what that
/// revoked, as it may have been on its way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum SinkGrant {
    /// A local root of the process draws into `sink` from now on.
    Own(FrameSinkId),
    /// The local root that drew into `sink` is gone: what the process sent
    /// for it before it heard is dropped, till it acknowledges the local
    /// root's lifecycle `epoch` (with none, as long as the process lives:
    /// it is ending), and what it sends for it after is its bad message.
    Retire {
        sink: FrameSinkId,
        epoch: Option<u64>,
    },
    /// `parent`'s frames may embed `child`'s surfaces of `token`; what
    /// `parent` could embed of `child` under another token it may no more
    /// as of `epoch`.
    Embed {
        parent: FrameSinkId,
        child: FrameSinkId,
        token: EmbedToken,
        epoch: u64,
    },
    /// `parent`'s frames may embed `child`'s surfaces no more, as of
    /// `epoch`.
    RevokeEmbed {
        parent: FrameSinkId,
        child: FrameSinkId,
        epoch: u64,
    },
    /// `parent`'s frames may embed none of what they could, as of `epoch`.
    RevokeAllEmbeds { parent: FrameSinkId, epoch: u64 },
    /// Viz is in a GPU process started again: `parent`'s revocations are
    /// as of `epoch`, and what they were is unknown here (the browser told
    /// the process gone). A frame of `parent`'s that says it was drawn
    /// before (it may have been on its way as one was) and embeds what
    /// Viz wasn't let it is dropped, not the process's bad message; one
    /// drawn as of `epoch` or after is checked as any is.
    Restored { parent: FrameSinkId, epoch: u64 },
    /// The browser let go of the process: it grants nothing more.
    HostGone,
    /// The channel the process's messages to Viz came by is over (its
    /// channel to the browser, or with Viz in a GPU process, its channel
    /// to it): nothing more of the process's comes. With
    /// [`Self::HostGone`], what it was let do goes.
    ChannelGone,
}

impl SinkGrant {
    /// Whether it allows the renderer what it is told next, which it may
    /// act on at once: with Viz in a GPU process, the browser numbers
    /// these for each process, and what the renderer sends Viz waits till
    /// the GPU process has given Viz as many (`crate::frame_sink_channel`).
    /// The two that end the process's grants allow nothing.
    pub const fn is_numbered(&self) -> bool {
        !matches!(self, Self::HostGone | Self::ChannelGone)
    }
}

/// What a recorder's message goes with that whoever reads it has: a batch's pictures of
/// [`videos`](crate::gpu_raster::TileBatch::videos), in their order, each if it is there, as
/// what its process says next may be that it is done with them; or the WebGL context that waits
/// for a canvas's picture ([`ForWebGl`](crate::gpu_raster::GpuRasterMsg::ForWebGl)). They never
/// leave the GPU process.
#[derive(Clone, Default)]
pub struct HeldForRaster(pub Vec<Option<Arc<dyn Any + Send + Sync>>>);

impl fmt::Debug for HeldForRaster {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("HeldForRaster").field(&self.0.len()).finish()
    }
}

/// Everything the Viz thread receives. In Chromium these arrive on separate
/// mojo pipes; here they share one channel so the Viz thread has a single
/// place to block.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum VizMsg {
    /// A client's message to its sink, from a client the browser trusts:
    /// its own compositor, or a renderer in its process.
    FrameSink(FrameSinkId, CompositorFrameSinkMsg),
    /// A renderer process's message to one of its sinks, checked can be
    /// right (`CompositorFrameSinkMsg::check`) as it was read: Viz takes it
    /// as the sink's if the browser let the process have the sink and
    /// embed what it embeds ([`SinkGrant`]).
    FrameSinkFrom(ChildProcessId, FrameSinkId, CompositorFrameSinkMsg),
    /// A renderer process's `AckFrameLifecycleEpoch` again, after what it
    /// sent its sinks, by the same way: its local roots gone up to that
    /// epoch send nothing more, and their sinks are let go.
    RetiredAckFrom(ChildProcessId, u64),
    /// A renderer process has a channel to the GPU process, and is told by its
    /// end whether its tiles are drawn there, now and as that changes; or its
    /// channel is over, and what was kept for its tiles goes.
    GpuRasterClient(ChildProcessId, Option<GpuRasterClient>),
    /// A renderer process's tiles to draw, checked can be right
    /// ([`ToGpuRaster::check`]) as it was read: Viz takes them as their sink's
    /// if the browser let the process have it. Those of a sink that is gone are
    /// drawn for no one: the next batch builds on what glyphs they left.
    GpuRasterFrom(ChildProcessId, ToGpuRaster, #[serde(skip)] HeldForRaster),
    /// What the browser lets a renderer process do, or no longer.
    Grant(ChildProcessId, SinkGrant),
    /// Whether there may be the WebGL context that the GPU process asked for
    /// ([`VizHostMsg::AsksForWebGl`]): once for each.
    AnswersWebGl(WebGlAsk, bool),
    Display(DisplayMsg),
    /// `HostFrameSinkManager::RegisterFrameSinkId`, from the browser: a new
    /// client (a tab's renderer) may submit frames for this sink and ask
    /// for `BeginFrame`s, which go to its end, with the rest Viz tells it.
    /// Its shared images are counted with the rest of its process's.
    RegisterFrameSinkId(FrameSinkId, ChildProcessId, FrameSinkClient),
    /// `HostFrameSinkManager::InvalidateFrameSinkId`: the client has gone
    /// (its tab was closed). No more `BeginFrame`s, and its surface goes.
    InvalidateFrameSinkId(FrameSinkId),
    /// `HostFrameSinkManager::RegisterFrameSinkHierarchy`: authorizes `parent`
    /// to embed `child` via [`Material::Surface`].
    RegisterFrameSinkHierarchy {
        parent: FrameSinkId,
        child: FrameSinkId,
    },
    /// `HostFrameSinkManager::UnregisterFrameSinkHierarchy`: revokes
    /// `parent`'s authorization to embed `child`.
    UnregisterFrameSinkHierarchy {
        parent: FrameSinkId,
        child: FrameSinkId,
    },
}

/// The browser's way to Viz (Chromium's `HostFrameSinkManager`'s
/// `mojom::FrameSinkManager` remote, and the GPU process's channel under
/// it), from any of its threads, without waiting: Viz's queue when Viz is
/// threads of the browser's process, where the message is moved; the
/// channel to the GPU process when it is a process of its own, where it is
/// written by the sending thread (`crate::gpu_channel`). A client's end
/// that comes with a sink (`VizMsg::RegisterFrameSinkId`) doesn't cross: it
/// stays in the browser, in the table the GPU process's messages for the
/// sink's client are taken to by ([`FrameSinkClients`]).
///
/// Every copy sends by one way, which they share: a GPU process gone and
/// another started in its place, or Viz threads of the browser's in place
/// of one that can't run any more, the way is changed once
/// ([`Self::bind_over`], [`Self::bind_queue`]; Chromium's
/// `HostFrameSinkManager` binds its one remote to the new process), and
/// whoever holds a copy sends there from then on without being told.
// The copies are held on the browser's UI thread, its IO thread and the
// thread its display ticks on, and the way is changed only as a GPU
// process is started again, or Viz in its place, on the UI thread: a read
// lock a message, which
// nothing but that change ever waits for. A send doesn't wait while it
// holds it (a channel queues what it can't write), so neither does the
// change for long.
#[derive(Clone)]
pub struct VizSender(Arc<std::sync::RwLock<VizWay>>);

enum VizWay {
    Queue(crossbeam_channel::Sender<VizMsg>),
    Channel {
        link: ChannelLink,
        clients: FrameSinkClients,
        /// Whether the GPU process has a driver opened that draws WebGL.
        webgl: bool,
    },
    /// Viz has gone for good: a GPU process (`process`), or threads of
    /// the browser's.
    Gone {
        process: bool,
    },
}

impl VizSender {
    /// Over the channel to a GPU process whose end `link` is; the clients'
    /// ends it is sent go to `clients`. `webgl` is whether a driver draws WebGL there.
    pub fn over(link: ChannelLink, clients: FrameSinkClients, webgl: bool) -> Self {
        Self::by(VizWay::Channel {
            link,
            clients,
            webgl,
        })
    }

    fn by(way: VizWay) -> Self {
        Self(Arc::new(std::sync::RwLock::new(way)))
    }

    fn way(&self) -> std::sync::RwLockReadGuard<'_, VizWay> {
        // A thread that panicked holding it left a whole way: it is
        // changed by one assignment.
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Viz is in another GPU process from now on, whose channel's end
    /// `link` is, the clients' ends it is sent going to `clients`, and
    /// where a driver draws WebGL if `webgl`: every copy sends there. What
    /// was sent the one before that hadn't got there is lost with it.
    pub fn bind_over(&self, link: ChannelLink, clients: FrameSinkClients, webgl: bool) {
        let mut way = self
            .0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *way = VizWay::Channel {
            link,
            clients,
            webgl,
        };
    }

    /// Viz is threads of the browser's from now on, whose queue `queue`
    /// is, in place of a GPU process that can't run any more: every copy
    /// sends there, and Viz is no process ([`Self::is_process`]). What was
    /// sent the GPU process that hadn't got there is lost with it.
    pub fn bind_queue(&self, queue: crossbeam_channel::Sender<VizMsg>) {
        let mut way = self
            .0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *way = VizWay::Queue(queue);
    }

    /// Viz has gone for good (the browser shut it down, or nothing is
    /// started in place of a GPU process gone): every copy's send fails
    /// from now on, and nothing it sends waits anywhere.
    pub fn unbind(&self) {
        let mut way = self
            .0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let process = matches!(
            *way,
            VizWay::Channel { .. } | VizWay::Gone { process: true }
        );
        *way = VizWay::Gone { process };
    }

    /// Whether Viz is a GPU process of its own, or was, gone for good.
    pub fn is_process(&self) -> bool {
        matches!(
            *self.way(),
            VizWay::Channel { .. } | VizWay::Gone { process: true }
        )
    }

    /// Whether Viz takes a display's ticks the browser forwards it
    /// ([`Self::send_vsync`]): it is in a GPU process, which may have gone
    /// with another started in its place, but not for good.
    pub fn takes_vsync(&self) -> bool {
        matches!(*self.way(), VizWay::Channel { .. })
    }

    /// With Viz in a GPU process: a renderer process's channel to it
    /// (`crate::frame_sink_channel`), made between the GPU process and the
    /// renderer whose channel `renderer` is (both the browser's to attach
    /// handles to), the GPU process sent its end with the process it is
    /// for. The renderer's end is what is returned, for the browser to
    /// give it. `None` with Viz threads of the browser's, or if the GPU
    /// process's end wasn't sent (it has gone, and the browser hears so).
    pub fn connect_renderer(
        &self,
        process: ChildProcessId,
        renderer: &ChannelLink,
    ) -> Option<crate::frame_sink_channel::RendererEnd> {
        let way = self.way();
        let VizWay::Channel { link, webgl, .. } = &*way else {
            return None;
        };
        let ends = renderer.direct_channel(link, crate::frame_sink_channel::REGIONS)?;
        // First, as the regions the renderer has mapped go to the GPU
        // process at once.
        send_over(
            link,
            crate::gpu_channel::to_gpu::RENDERER,
            &crate::gpu_channel::RendererChannel {
                process,
                end: ends.reader,
            },
        )
        .ok()?;
        Some(crate::frame_sink_channel::RendererEnd {
            renderer: renderer.clone(),
            end: ends.writer,
            channel: ends.channel,
            webgl: *webgl,
        })
    }

    /// Sends Viz in a GPU process a tick of the browser's display
    /// (`crate::gpu_channel::to_gpu::VSYNC`), from the thread the display
    /// ticks on. Viz threads of the browser's have the display's VSync
    /// themselves, and there is no such message: it is refused. Fails as
    /// [`Self::send`] does once Viz has gone.
    pub fn send_vsync(&self, tick: crate::gpu_channel::VSyncTick) -> Result<(), SendError> {
        match &*self.way() {
            VizWay::Queue(_) => Err(SendError::Refused),
            VizWay::Channel { link, .. } => {
                send_over(link, crate::gpu_channel::to_gpu::VSYNC, &tick)
            }
            VizWay::Gone { .. } => Err(SendError::Gone),
        }
    }

    /// Asks the GPU process to do what a debug URL says
    /// (`crate::gpu_channel::to_gpu::DEBUG`; Chromium's `GpuService`'s
    /// `Crash` and `Hang`). Viz threads of the browser's are the browser's
    /// own: it is refused.
    pub fn debug_gpu_process(&self, debug: crate::gpu_channel::GpuDebug) -> Result<(), SendError> {
        match &*self.way() {
            VizWay::Queue(_) => Err(SendError::Refused),
            VizWay::Channel { link, .. } => {
                send_over(link, crate::gpu_channel::to_gpu::DEBUG, &debug)
            }
            VizWay::Gone { .. } => Err(SendError::Gone),
        }
    }

    /// Sends `msg` to Viz. Fails once Viz has gone, or the way to it, or if
    /// the channel refuses the message; it is dropped. To a GPU process a
    /// renderer process's message is refused: it goes by the renderer's
    /// own channel there, not this, which the GPU process trusts. A
    /// client's end it
    /// brings is kept for the sink before the message goes, so the first
    /// message Viz tells the client finds it, and let go when the sink is
    /// invalidated.
    pub fn send(&self, msg: VizMsg) -> Result<(), SendError> {
        match &*self.way() {
            VizWay::Gone { .. } => Err(SendError::Gone),
            VizWay::Queue(viz) => viz.send(msg).map_err(|_| SendError::Gone),
            VizWay::Channel { link, clients, .. } => {
                let invalidated = match &msg {
                    VizMsg::InvalidateFrameSinkId(sink) => Some(*sink),
                    _ => None,
                };
                let renderers = matches!(
                    msg,
                    VizMsg::FrameSinkFrom(..)
                        | VizMsg::RetiredAckFrom(..)
                        | VizMsg::GpuRasterClient(..)
                        | VizMsg::GpuRasterFrom(..)
                );
                let Some((wire, client)) = crate::gpu_channel::ToGpu::from_viz_msg(msg) else {
                    if renderers {
                        tracing::error!(
                            "a renderer process's message for Viz goes by its own channel to the \
                             GPU process, not the browser's"
                        );
                    } else {
                        tracing::error!("a shared image larger than a tile doesn't cross");
                    }
                    return Err(SendError::Refused);
                };
                let registered = client.map(|(sink, client)| {
                    clients.insert(sink, client);
                    sink
                });
                let sent = send_over(link, crate::gpu_channel::to_gpu::VIZ, &wire);
                if let Some(sink) = invalidated.or(registered.filter(|_| sent.is_err())) {
                    clients.remove(sink);
                }
                sent
            }
        }
    }
}

/// Viz as threads of the browser's process, whose queue `viz` is.
impl From<crossbeam_channel::Sender<VizMsg>> for VizSender {
    fn from(viz: crossbeam_channel::Sender<VizMsg>) -> Self {
        Self::by(VizWay::Queue(viz))
    }
}

impl std::fmt::Debug for VizSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match *self.way() {
            VizWay::Queue(_) => "VizSender(queue)",
            VizWay::Channel { .. } => "VizSender(channel)",
            VizWay::Gone { .. } => "VizSender(gone)",
        })
    }
}

/// The clients' ends of the sinks registered with a GPU process, by sink,
/// in the browser (Chromium's GPU process holds each client's
/// `CompositorFrameSinkClient` remote; here the end is the browser's, and
/// what the GPU process tells a client comes to the browser with the
/// sink's number). Kept by [`VizSender`] as it sends the sink, read by the
/// browser's IO thread as the GPU process's messages come: shared between
/// them, so in a lock, taken once a message and never held while one is
/// sent.
#[derive(Clone, Default)]
pub struct FrameSinkClients(
    Arc<std::sync::Mutex<std::collections::HashMap<FrameSinkId, FrameSinkClient>>>,
);

impl FrameSinkClients {
    fn clients(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::HashMap<FrameSinkId, FrameSinkClient>> {
        // A thread that panicked holding it left a whole map: nothing is
        // half done between taking it and letting it go.
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Keeps `client` for `sink`: as a sink is registered by a way to a GPU
    /// process ([`VizSender::send`]), or by what stands in for one.
    pub fn insert(&self, sink: FrameSinkId, client: FrameSinkClient) {
        self.clients().insert(sink, client);
    }

    fn remove(&self, sink: FrameSinkId) {
        self.clients().remove(&sink);
    }

    /// Tells `sink`'s client `msg`; `false` if it has none (the sink was
    /// invalidated, or never registered), and the message is dropped.
    pub fn send(&self, sink: FrameSinkId, msg: CompositorFrameSinkClientMsg) -> bool {
        let client = self.clients().get(&sink).cloned();
        client.is_some_and(|client| {
            client.send(msg);
            true
        })
    }

    /// Whether `sink` has a client here.
    pub fn contains(&self, sink: FrameSinkId) -> bool {
        self.clients().contains_key(&sink)
    }
}

/// A client's way to its `CompositorFrameSink` in Viz (a
/// `mojom::CompositorFrameSink` remote, which the browser's
/// `FrameSinkManager` binds to the client's `FrameSinkId`): the browser
/// makes it for the client's sink, and the client can't change which, so
/// it speaks for no other. A renderer in a process of its own names its
/// local root's sink ([`ToSink`]), which Viz checks is one the browser gave
/// that process.
#[derive(Clone)]
pub struct CompositorFrameSinkSender(Way);

#[derive(Clone)]
enum Way {
    /// A client in the browser's process: the message goes by the
    /// browser's way to Viz. `None` while held as a process-level template
    /// before [`for_sink`] binds it.
    Local {
        frame_sink_id: Option<FrameSinkId>,
        viz: VizSender,
    },
    /// A renderer in a process of its own, with Viz threads of the
    /// browser's: the message is written to its channel to the browser in a
    /// [`ToSink`] envelope once [`for_sink`] binds a sink.
    Channel(ChannelLink, Option<FrameSinkId>),
    /// A renderer in a process of its own, with Viz in a GPU process: the
    /// message goes in a [`ToSink`] envelope by its channel to the GPU
    /// process, once it may, once [`for_sink`] binds a sink.
    Direct(VizChannel<ipc::platform::Channel>, Option<FrameSinkId>),
}

/// Why [`CompositorFrameSinkSender::wait_region`] gave no region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoRegion {
    /// A client in the browser's process: its own buffer is shared as it
    /// is.
    WithinAProcess,
    /// The channel is over (the renderer is ending): nothing would take
    /// the pixels to Viz.
    Gone,
}

/// A renderer's message to one of its local roots' sinks as it crosses its
/// channel (`to_browser::FRAME_SINK`): the sink the browser bound that
/// local root to. The browser's IO thread checks it can be right; Viz,
/// that the sink is the process's and embeds what the browser let it.
#[derive(Debug, Clone, Serialize, Deserialize, MaxWireLen)]
pub struct ToSink {
    pub frame_sink_id: FrameSinkId,
    pub msg: CompositorFrameSinkMsg,
}

impl CompositorFrameSinkSender {
    /// For the browser: `frame_sink_id`'s way to Viz, by `viz`.
    pub fn new(frame_sink_id: FrameSinkId, viz: impl Into<VizSender>) -> Self {
        Self(Way::Local {
            frame_sink_id: Some(frame_sink_id),
            viz: viz.into(),
        })
    }

    /// Process-level factory for a renderer in the browser's process:
    /// unbound until [`for_sink`](Self::for_sink) binds a local root's sink.
    pub fn local_factory(viz: impl Into<VizSender>) -> Self {
        Self(Way::Local {
            frame_sink_id: None,
            viz: viz.into(),
        })
    }

    /// For a renderer in a process of its own, whose channel to the
    /// browser `link` is, with Viz threads of the browser's: unbound until
    /// [`for_sink`](Self::for_sink) binds a local root's sink.
    pub fn over(link: ChannelLink) -> Self {
        Self(Way::Channel(link, None))
    }

    /// For a renderer in a process of its own, with Viz in a GPU process,
    /// whose way there `channel` is: unbound until
    /// [`for_sink`](Self::for_sink) binds a local root's sink.
    pub fn direct(channel: VizChannel<ipc::platform::Channel>) -> Self {
        Self(Way::Direct(channel, None))
    }

    /// The same way, bound to `frame_sink_id` (the sink the browser gave a
    /// local root in `CreateLocalRoot`).
    #[must_use]
    pub fn for_sink(&self, frame_sink_id: FrameSinkId) -> Self {
        Self(match &self.0 {
            Way::Local { viz, .. } => Way::Local {
                frame_sink_id: Some(frame_sink_id),
                viz: viz.clone(),
            },
            Way::Channel(link, _) => Way::Channel(link.clone(), Some(frame_sink_id)),
            Way::Direct(channel, _) => Way::Direct(channel.clone(), Some(frame_sink_id)),
        })
    }

    /// The sink this sender is bound to, if it is: what Viz tells that
    /// sink's client is the sender's compositor's.
    pub fn frame_sink_id(&self) -> Option<FrameSinkId> {
        match &self.0 {
            Way::Local { frame_sink_id, .. } => *frame_sink_id,
            Way::Channel(_, frame_sink_id) | Way::Direct(_, frame_sink_id) => *frame_sink_id,
        }
    }

    /// A region of the channel's to draw `len` bytes of pixels in, for a
    /// `CreateSharedImage` sent by this sender: the pixels cross without
    /// being copied. With none free it waits for one: the end that makes
    /// them (the browser, or the GPU process) is asked for one more, up to
    /// what it gives a renderer, and past that it is Viz letting go of one;
    /// with Viz in a GPU process, it waits for the channel there first. So
    /// a Viz that is behind slows whoever draws, and the pixels on their
    /// way to it are never more than the regions. Not on the channel's IO
    /// thread, which frees them.
    pub fn wait_region(&self, len: usize) -> Result<crate::SharedBufferWriter, NoRegion> {
        match &self.0 {
            Way::Local { .. } => Err(NoRegion::WithinAProcess),
            Way::Channel(link, _) => link.wait_region(len).ok_or(NoRegion::Gone),
            Way::Direct(channel, _) => channel.wait_region(len).ok_or(NoRegion::Gone),
        }
    }

    /// Sends the GPU process tiles to draw, or what else there is about them, in
    /// order with what is sent by this sender and those of the process's other
    /// sinks; it needn't be bound to one. Fails where there is no GPU process
    /// apart, and once it has gone.
    pub fn send_gpu_raster(&self, to_raster: ToGpuRaster) -> Result<(), SendError> {
        let _span = trace_event::trace_event!("Send", message = %Named(&to_raster.msg));
        match &self.0 {
            Way::Local { .. } | Way::Channel(..) => Err(SendError::Gone),
            Way::Direct(channel, _) => channel.send_gpu_raster(to_raster),
        }
    }

    /// Sends `msg` to Viz, from this sink. Fails once Viz has gone, or the
    /// way to it (or before [`for_sink`](Self::for_sink) binds a sink), or
    /// if the channel refuses the message; it is dropped.
    pub fn send(&self, msg: CompositorFrameSinkMsg) -> Result<(), SendError> {
        let _span = trace_event::trace_event!("Send", message = %Named(&msg));
        match &self.0 {
            Way::Local {
                frame_sink_id: Some(frame_sink_id),
                viz,
            } => viz.send(VizMsg::FrameSink(*frame_sink_id, msg)),
            Way::Channel(link, Some(frame_sink_id)) => {
                let to_sink = ToSink {
                    frame_sink_id: *frame_sink_id,
                    msg,
                };
                send_over(link, to_browser::FRAME_SINK, &to_sink)
            }
            Way::Direct(channel, Some(frame_sink_id)) => channel.send_sink(ToSink {
                frame_sink_id: *frame_sink_id,
                msg,
            }),
            Way::Local {
                frame_sink_id: None,
                ..
            }
            | Way::Channel(_, None)
            | Way::Direct(_, None) => Err(SendError::Gone),
        }
    }

    /// `AckFrameLifecycleEpoch` again, for Viz, by the way this sender's
    /// messages go and after them: Viz lets go of the process's sinks
    /// retired up to `epoch` once it has what came for them. A renderer in
    /// the browser's process has nothing checked by them, and nothing to
    /// say.
    pub fn ack_retired(&self, epoch: u64) -> Result<(), SendError> {
        match &self.0 {
            Way::Local { .. } => Ok(()),
            Way::Channel(link, _) => send_over(link, to_browser::ACK_RETIRED, &epoch),
            Way::Direct(channel, _) => channel.ack_retired(epoch),
        }
    }
}

impl std::fmt::Debug for CompositorFrameSinkSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Way::Local { frame_sink_id, .. } => f
                .debug_tuple("CompositorFrameSinkSender")
                .field(frame_sink_id)
                .finish(),
            Way::Channel(_, frame_sink_id) => f
                .debug_tuple("CompositorFrameSinkSender(channel)")
                .field(frame_sink_id)
                .finish(),
            Way::Direct(_, frame_sink_id) => f
                .debug_tuple("CompositorFrameSinkSender(direct)")
                .field(frame_sink_id)
                .finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu_raster::{GpuRasterMsg, RasterRecorder};

    fn quad(shared_quad_state: usize, material: Material) -> DrawQuad {
        DrawQuad {
            rect: RectF::new(0.0, 0.0, 4.0, 4.0),
            shared_quad_state,
            material,
        }
    }

    fn solid() -> Material {
        Material::SolidColor {
            color: Color::WHITE,
        }
    }

    fn texture(id: u64) -> Material {
        Material::Texture {
            resource_id: ResourceId(id),
            tex_coord_rect: RectF::new(0.0, 0.0, 2.0, 2.0),
            nearest_neighbor: true,
        }
    }

    fn resource(id: u64, size: Size, mailbox: u64) -> TransferableResource {
        TransferableResource {
            id: ResourceId(id),
            size,
            format: ResourceFormat::Rgba8Premul,
            shared_image: SharedImage::from_mailbox(Mailbox(mailbox)),
        }
    }

    fn pass(states: usize, quads: Vec<DrawQuad>) -> CompositorRenderPass {
        pass_of(1, states, quads)
    }

    fn pass_of(id: u64, states: usize, quads: Vec<DrawQuad>) -> CompositorRenderPass {
        let area = RectF::new(0.0, 0.0, 8.0, 8.0);
        CompositorRenderPass {
            filters: Vec::new(),
            backdrop_filters: Vec::new(),
            backdrop_filter_bounds: None,
            backdrop_mask: None,
            id: RenderPassId(id),
            output_rect: area,
            damage_rect: area,
            shared_quad_state_list: vec![SharedQuadState::default(); states],
            quad_list: quads,
        }
    }

    /// What a page's compositor sends: tiles of shared images, a solid
    /// one, and a clipped layer with no tile drawn (its state is there all
    /// the same).
    fn page() -> CompositorFrame {
        CompositorFrame {
            metadata: CompositorFrameMetadata {
                device_scale_factor: 2.0,
                frame_token: 1,
                root_background_color: Color::WHITE,
                ..Default::default()
            },
            resource_list: vec![
                resource(1, Size::new(2, 2), 9),
                resource(2, Size::new(2, 2), 10),
                // An empty one draws nothing.
                resource(3, Size::new(0, 3), 11),
            ],
            render_pass_list: vec![pass(
                3,
                vec![
                    quad(0, texture(1)),
                    quad(1, texture(2)),
                    quad(1, texture(3)),
                    quad(0, solid()),
                ],
            )],
            hit_test: None,
        }
    }

    #[track_caller]
    fn refused(frame: &CompositorFrame, why: InvalidFrameSinkMsg) {
        assert_eq!(frame.check(false), Err(why));
        assert_eq!(frame.check(true), Err(why));
    }

    #[test]
    fn a_pages_frame_can_be_right() {
        assert_eq!(page().check(false), Ok(()));
    }

    /// The root pass's output is the frame's size: one without a pass,
    /// or whose root draws no rect, can't be.
    #[test]
    fn a_frame_draws_somewhere() {
        let mut frame = page();
        frame.render_pass_list.clear();
        refused(&frame, InvalidFrameSinkMsg::NoRenderPass);
        for (width, height) in [
            (0.0, 8.0),
            (8.0, 0.0),
            (-1.0, 8.0),
            (f32::NAN, 8.0),
            (8.0, f32::NAN),
        ] {
            let mut frame = page();
            frame.render_pass_list[0].output_rect = RectF::new(0.0, 0.0, width, height);
            refused(&frame, InvalidFrameSinkMsg::EmptyOutput);
        }
        // Only the root's counts: Viz draws only it.
        let mut frame = page();
        frame.render_pass_list.insert(0, pass_of(2, 1, Vec::new()));
        frame.render_pass_list[0].output_rect = RectF::default();
        assert_eq!(frame.check(false), Ok(()));
    }

    #[test]
    fn a_frame_has_so_many_passes_resources_quads_and_states_at_most() {
        let mut frame = page();
        frame.render_pass_list = (0..MAX_RENDER_PASSES as u64)
            .map(|id| pass_of(id, 1, Vec::new()))
            .collect();
        assert_eq!(frame.check(false), Ok(()));
        frame
            .render_pass_list
            .push(pass_of(MAX_RENDER_PASSES as u64, 1, Vec::new()));
        refused(&frame, InvalidFrameSinkMsg::TooManyRenderPasses);

        // Resources, those its quads draw among them.
        let mut frame = page();
        frame.resource_list = (0..MAX_RESOURCES as u64)
            .map(|id| resource(id, Size::new(2, 2), id))
            .collect();
        assert_eq!(frame.check(false), Ok(()));
        frame.resource_list.push(resource(
            MAX_RESOURCES as u64,
            Size::new(2, 2),
            MAX_RESOURCES as u64,
        ));
        refused(&frame, InvalidFrameSinkMsg::TooManyResources);

        // Quads of every pass, together.
        let mut frame = page();
        let others = MAX_QUADS - frame.render_pass_list[0].quad_list.len();
        frame
            .render_pass_list
            .insert(0, pass_of(2, 1, vec![quad(0, solid()); others]));
        assert_eq!(frame.check(false), Ok(()));
        frame.render_pass_list[1].quad_list.push(quad(0, solid()));
        refused(&frame, InvalidFrameSinkMsg::TooManyQuads);

        // States too, though no quad is of them.
        let mut frame = page();
        let others = MAX_QUADS + 1 - frame.render_pass_list[0].shared_quad_state_list.len();
        frame
            .render_pass_list
            .insert(0, pass_of(2, others, Vec::new()));
        assert_eq!(frame.check(false), Ok(()));
        frame.render_pass_list[0]
            .shared_quad_state_list
            .push(SharedQuadState::default());
        refused(&frame, InvalidFrameSinkMsg::TooManySharedQuadStates);

        // Videos of every pass, together, of one stream or many.
        let video = Material::Video {
            stream: VideoStreamId(1),
            uv_rect: RectF::new(0.0, 0.0, 1.0, 1.0),
        };
        let mut frame = page();
        frame
            .render_pass_list
            .insert(0, pass_of(2, 1, vec![quad(0, video); MAX_VIDEO_STREAMS]));
        assert_eq!(frame.check(false), Ok(()));
        frame.render_pass_list[1].quad_list.push(quad(0, video));
        refused(&frame, InvalidFrameSinkMsg::TooManyVideos);
    }

    fn wire_len<T: Serialize>(value: &T) -> usize {
        let mut wire = Vec::new();
        ipc::codec::encode(value, &mut ipc::codec::NoRegions, &mut wire).unwrap();
        wire.len()
    }

    /// The longest a surface id is: its numbers at their most.
    fn longest_surface() -> SurfaceId {
        SurfaceId {
            frame_sink_id: FrameSinkId {
                client_id: u32::MAX,
                sink_id: u32::MAX,
            },
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: u32::MAX,
                child_sequence_number: u32::MAX,
                embed_token: EmbedToken([u8::MAX; 16]),
            },
        }
    }

    fn longest_range() -> SurfaceRange {
        SurfaceRange {
            start: Some(longest_surface()),
            end: longest_surface(),
        }
    }

    /// What names a client's videos is as long, at the most of them and of
    /// their pictures, as its bound: under what each message says of its
    /// size.
    #[test]
    fn what_names_a_clients_videos_is_as_long_as_its_bound() {
        // The clock's last moments: a time is no longer than those.
        let time = ipc::TimeTicks::MAX_WIRE_LEN;
        let now = ipc::TimeTicks::now();
        let times = |n: usize| n * (time - wire_len(&now));
        let next = CompositorFrameSinkMsg::SetVideoFrames {
            stream: VideoStreamId(u64::MAX),
            frames: crate::BoundedVec::try_new(vec![
                VideoFrame {
                    image: Mailbox(u64::MAX),
                    show_at: now,
                };
                MAX_VIDEO_FRAMES
            ])
            .unwrap(),
        };
        let longest = wire_len(&next) + times(MAX_VIDEO_FRAMES);
        assert!(longest <= 1 << 10, "{longest}");
        let shown = VideoFramesShown {
            frames: crate::BoundedVec::try_new(vec![
                ShownVideoFrame {
                    stream: VideoStreamId(u64::MAX),
                    image: Mailbox(u64::MAX),
                };
                MAX_VIDEO_STREAMS
            ])
            .unwrap(),
            at: now,
        };
        let longest = wire_len(&shown) + times(1);
        assert_eq!(longest, VideoFramesShown::MAX_WIRE_LEN);
        assert!((20 << 10..=21 << 10).contains(&longest), "{longest}");
    }

    /// The hand-written bounds of a frame and its parts are what a frame
    /// with every list at the most `check` lets it have, and every element
    /// at its longest, takes: each field is counted, and none twice. The
    /// literals name every field, so one added fails to build here till
    /// it is counted. A frame's passes but its root have no quads, so
    /// their lists' lengths take a byte each, not the most a frame's quads
    /// can make them.
    /// Viz's longest aggregated hit-test list, each region as long as one
    /// can be, is as long as the list's bound.
    #[test]
    fn the_longest_hit_test_list_is_as_long_as_its_bound() {
        let region = AggregatedHitTestRegion {
            frame_sink_id: FrameSinkId {
                client_id: u32::MAX,
                sink_id: u32::MAX,
            },
            flags: HitTestFlags::ASK,
            rect: RectF::default(),
            child_count: u32::MAX,
            transform: Transform::IDENTITY,
            device_scale_factor: 1.0,
            sorting_context_id: u32::MAX,
        };
        assert_eq!(wire_len(&region), AggregatedHitTestRegion::MAX_WIRE_LEN);
        let longest =
            AggregatedHitTestRegions::new(Arc::from(vec![region; MAX_AGGREGATED_HIT_TEST_REGIONS]))
                .unwrap();
        assert_eq!(wire_len(&longest), AggregatedHitTestRegions::MAX_WIRE_LEN);
    }

    #[test]
    fn a_frame_at_every_limit_is_as_long_as_its_bound() {
        let quad = DrawQuad {
            rect: RectF::default(),
            shared_quad_state: usize::MAX,
            material: Material::Surface {
                surface_range: longest_range(),
                default_background_color: Color::WHITE,
            },
        };
        let rrect = RRectF {
            rect: RectF::default(),
            radii: [gfx::SizeF::default(); 4],
        };
        let state = SharedQuadState {
            quad_to_target_transform: Transform::IDENTITY,
            quad_layer_rect: Some(RectF::default()),
            clip_rect: Some(RectF::default()),
            rounded_clip: Some(rrect),
            opacity: 1.0,
            blend_mode: BlendMode::SrcOver,
            sorting_context_id: u32::MAX,
        };
        let filter = FilterOperation::ColorMatrix([0.0; 20]);
        let resource = TransferableResource {
            id: ResourceId(u64::MAX),
            size: Size::new(u32::MAX, u32::MAX),
            format: ResourceFormat::Rgba8Premul,
            shared_image: SharedImage::from_mailbox(Mailbox(u64::MAX)),
        };
        let region = HitTestRegion {
            surface_range: longest_range(),
            flags: HitTestFlags::ASK,
            rect: RectF::default(),
            transform: Transform::IDENTITY,
            sorting_context_id: u32::MAX,
        };
        assert_eq!(wire_len(&quad), DrawQuad::MAX_WIRE_LEN);
        assert_eq!(wire_len(&state), SharedQuadState::MAX_WIRE_LEN);
        assert_eq!(wire_len(&filter), FilterOperation::MAX_WIRE_LEN);
        assert_eq!(wire_len(&resource), TransferableResource::MAX_WIRE_LEN);
        assert_eq!(wire_len(&region), HitTestRegion::MAX_WIRE_LEN);

        let metadata = CompositorFrameMetadata {
            device_scale_factor: 1.0,
            frame_token: u64::MAX,
            root_background_color: Color::WHITE,
            gutter_color: Color::WHITE,
            activation_dependencies: vec![longest_surface(); MAX_ACTIVATION_DEPENDENCIES],
            deadline_in_frames: u32::MAX,
            embed_epoch: u64::MAX,
        };
        assert_eq!(wire_len(&metadata), CompositorFrameMetadata::MAX_WIRE_LEN);
        let hit_test = HitTestRegionList {
            flags: HitTestFlags::ASK,
            bounds: RectF::default(),
            regions: vec![region; MAX_HIT_TEST_REGIONS],
        };
        assert_eq!(wire_len(&hit_test), HitTestRegionList::MAX_WIRE_LEN);
        let pass = |quads: usize, states: usize| CompositorRenderPass {
            id: RenderPassId(u64::MAX),
            output_rect: RectF::default(),
            damage_rect: RectF::default(),
            shared_quad_state_list: vec![state; states],
            quad_list: vec![quad; quads],
            filters: vec![filter; MAX_FILTERS],
            backdrop_filters: vec![filter; MAX_FILTERS],
            backdrop_filter_bounds: Some(rrect),
            backdrop_mask: Some(RenderPassId(u64::MAX)),
        };
        let root = pass(MAX_QUADS, MAX_QUADS + 1);
        assert_eq!(wire_len(&root), CompositorRenderPass::MAX_WIRE_LEN);

        let mut render_pass_list = vec![pass(0, 0); MAX_RENDER_PASSES - 1];
        render_pass_list.push(root);
        let frame = CompositorFrame {
            metadata,
            resource_list: vec![resource; MAX_RESOURCES],
            render_pass_list,
            hit_test: Some(Box::new(hit_test)),
        };
        let empty_lists = (MAX_RENDER_PASSES - 1)
            * (varint_max_len(MAX_QUADS + 1) - 1 + varint_max_len(MAX_QUADS) - 1);
        assert_eq!(
            wire_len(&frame) + empty_lists,
            CompositorFrame::MAX_WIRE_LEN
        );
    }

    /// A mask (a quad blended `DstIn`) is only in a pass that isn't the
    /// root: one the root's could cut away what the frame's embedder drew.
    #[test]
    fn a_mask_is_in_a_pass_not_the_roots() {
        let masked = |root: bool| {
            let mut frame = page();
            let mut pass = pass_of(2, 1, Vec::new());
            pass.shared_quad_state_list[0].blend_mode = BlendMode::DstIn;
            frame.render_pass_list.insert(0, pass);
            if root {
                let last = frame.render_pass_list.len() - 1;
                frame.render_pass_list[last].shared_quad_state_list[0].blend_mode =
                    BlendMode::DstIn;
            }
            frame
        };
        assert_eq!(masked(false).check(false), Ok(()));
        refused(&masked(true), InvalidFrameSinkMsg::RootBlendMode);
    }

    /// What has a `mix-blend-mode` is a render pass, drawn in one that isn't
    /// the root: from the root's, how it comes out would tell of the
    /// embedder's colors.
    #[test]
    fn what_is_mixed_is_a_pass_drawn_in_one_not_the_root() {
        // Passes 2 and 3 before the root, 2 mixed in 3 or in the root.
        let mixed = |in_root: bool, material: Material, blend_mode: BlendMode| {
            let mut frame = page();
            frame.render_pass_list.insert(0, pass_of(2, 1, Vec::new()));
            frame.render_pass_list.insert(1, pass_of(3, 1, Vec::new()));
            let at = if in_root { 2 } else { 1 };
            let pass = &mut frame.render_pass_list[at];
            pass.shared_quad_state_list.push(SharedQuadState {
                blend_mode,
                ..SharedQuadState::default()
            });
            pass.quad_list.push(DrawQuad {
                rect: RectF::new(0.0, 0.0, 1.0, 1.0),
                shared_quad_state: pass.shared_quad_state_list.len() - 1,
                material,
            });
            frame
        };
        let pass = Material::RenderPass {
            render_pass_id: RenderPassId(2),
        };
        let color = Material::SolidColor {
            color: Color::WHITE,
        };
        for mode in [BlendMode::Plus, BlendMode::Multiply, BlendMode::Luminosity] {
            assert_eq!(mixed(false, pass, mode).check(false), Ok(()));
            refused(&mixed(true, pass, mode), InvalidFrameSinkMsg::RootBlendMode);
            refused(&mixed(false, color, mode), InvalidFrameSinkMsg::MixedQuad);
        }
        let mask = mixed(false, color, BlendMode::DstIn);
        assert_eq!(mask.check(false), Ok(()));
    }

    /// A pass's filters are so many at most, of numbers Viz can draw with:
    /// finite, a blur's sigma not negative.
    #[test]
    fn a_passs_filters_are_so_many_at_most_of_numbers_that_draw() {
        let blur = |x: f32, y: f32| FilterOperation::Blur {
            sigma: Vector2dF::new(x, y),
        };
        let with = |filters: Vec<FilterOperation>| {
            let mut frame = page();
            let mut pass = pass_of(2, 1, Vec::new());
            pass.filters = filters;
            frame.render_pass_list.insert(0, pass);
            frame
        };
        assert_eq!(with(vec![blur(2.0, 0.0); MAX_FILTERS]).check(false), Ok(()));
        refused(
            &with(vec![blur(2.0, 0.0); MAX_FILTERS + 1]),
            InvalidFrameSinkMsg::Filters,
        );
        let mut matrix = [0.0; 20];
        matrix[7] = f32::NAN;
        for filter in [
            blur(-1.0, 0.0),
            blur(f32::INFINITY, 1.0),
            FilterOperation::ColorMatrix(matrix),
            FilterOperation::DropShadow {
                offset: Vector2dF::new(f32::NAN, 0.0),
                sigma: Vector2dF::new(1.0, 1.0),
                color: Color::BLACK,
                shadow_only: false,
            },
            FilterOperation::DropShadow {
                offset: Vector2dF::new(0.0, 0.0),
                sigma: Vector2dF::new(1.0, -1.0),
                color: Color::BLACK,
                shadow_only: false,
            },
        ] {
            refused(&with(vec![filter]), InvalidFrameSinkMsg::Filters);
        }
    }

    /// A pass's backdrop filters obey the same count and finite/non-negative
    /// limits as `filters`; missing, empty, or non-finite bounds are accepted
    /// and treated as no-ops during rendering (matching `rounded_clip`).
    #[test]
    fn a_passs_backdrop_filters_follow_filter_limits() {
        let blur = |x: f32, y: f32| FilterOperation::Blur {
            sigma: Vector2dF::new(x, y),
        };
        let with = |backdrop_filters: Vec<FilterOperation>, bounds: Option<RRectF>| {
            let mut frame = page();
            let mut pass = pass_of(2, 1, Vec::new());
            pass.backdrop_filters = backdrop_filters;
            pass.backdrop_filter_bounds = bounds;
            frame.render_pass_list.insert(0, pass);
            frame
        };
        assert_eq!(
            with(vec![blur(2.0, 0.0); MAX_FILTERS], None).check(false),
            Ok(())
        );
        assert_eq!(
            with(
                vec![blur(2.0, 0.0)],
                Some(RRectF::from_rect(RectF::new(f32::NAN, 0.0, 0.0, -1.0)))
            )
            .check(false),
            Ok(())
        );
        refused(
            &with(vec![blur(2.0, 0.0); MAX_FILTERS + 1], None),
            InvalidFrameSinkMsg::Filters,
        );
        let mut matrix = [0.0; 20];
        matrix[3] = f32::NEG_INFINITY;
        for filter in [
            blur(0.0, -0.5),
            blur(f32::NAN, 1.0),
            FilterOperation::ColorMatrix(matrix),
        ] {
            refused(&with(vec![filter], None), InvalidFrameSinkMsg::Filters);
        }
    }

    /// A quad draws a pass drawn before its own (Chromium's
    /// `ResolvedFrameData` refuses a frame otherwise): an earlier one, from
    /// any pass after it, as many times as it likes; not one after, nor its
    /// own pass, nor one the frame hasn't. Passes' ids are their own.
    #[test]
    fn a_quad_draws_a_pass_drawn_before_its_own() {
        let draws = |id| {
            quad(
                0,
                Material::RenderPass {
                    render_pass_id: RenderPassId(id),
                },
            )
        };
        let mut frame = page();
        frame
            .render_pass_list
            .insert(0, pass_of(2, 1, vec![quad(0, solid())]));
        frame
            .render_pass_list
            .insert(1, pass_of(3, 1, vec![draws(2)]));
        frame.render_pass_list[2].quad_list.push(draws(2));
        frame.render_pass_list[2].quad_list.push(draws(3));
        assert_eq!(frame.check(false), Ok(()));

        for (into, id) in [
            // One after its own.
            (1, 1),
            // Its own.
            (1, 3),
            // None.
            (2, 4),
        ] {
            let mut frame = frame.clone();
            frame.render_pass_list[into].quad_list.push(draws(id));
            refused(&frame, InvalidFrameSinkMsg::RenderPassNotDrawnBefore);
        }

        let mut frame = frame.clone();
        frame.render_pass_list[1].id = RenderPassId(2);
        refused(&frame, InvalidFrameSinkMsg::DuplicateRenderPass);
        // The root's too.
        let mut frame = page();
        frame.render_pass_list.insert(0, pass_of(1, 1, Vec::new()));
        refused(&frame, InvalidFrameSinkMsg::DuplicateRenderPass);
    }

    /// What masks a pass is drawn before it too: it isn't itself, nor one
    /// after it, nor one the frame hasn't.
    #[test]
    fn a_passs_mask_is_drawn_before_it() {
        let with = |mask: u64| {
            let mut frame = page();
            frame.render_pass_list.insert(0, pass_of(2, 1, Vec::new()));
            frame.render_pass_list.insert(1, pass_of(3, 1, Vec::new()));
            frame.render_pass_list[1].backdrop_mask = Some(RenderPassId(mask));
            frame
        };
        assert_eq!(with(2).check(false), Ok(()));
        // Itself, the root, none.
        for mask in [3, 1, 4] {
            refused(&with(mask), InvalidFrameSinkMsg::RenderPassNotDrawnBefore);
        }
    }

    /// A quad's state and resource are its frame's: one of none it has
    /// can't be right (they used to draw with the default state, and not
    /// at all).
    #[test]
    fn a_quad_is_of_its_frames_state_and_resource() {
        let mut frame = page();
        frame.render_pass_list[0].quad_list[1].shared_quad_state = 3;
        refused(&frame, InvalidFrameSinkMsg::SharedQuadStateOutOfRange);
        frame.render_pass_list[0].quad_list[1].shared_quad_state = usize::MAX;
        refused(&frame, InvalidFrameSinkMsg::SharedQuadStateOutOfRange);
        // Each pass's own states.
        let mut frame = page();
        frame
            .render_pass_list
            .insert(0, pass_of(2, 1, vec![quad(2, solid())]));
        refused(&frame, InvalidFrameSinkMsg::SharedQuadStateOutOfRange);

        let mut frame = page();
        frame.render_pass_list[0].quad_list[0].material = texture(4);
        refused(&frame, InvalidFrameSinkMsg::UnknownResource);

        let mut frame = page();
        frame.resource_list.push(resource(2, Size::new(1, 1), 12));
        refused(&frame, InvalidFrameSinkMsg::DuplicateResource);
    }

    #[test]
    fn a_resource_is_at_most_a_textures_size() {
        for bad in [
            resource(1, Size::new(MAX_TEXTURE_SIZE + 1, 1), 9),
            resource(1, Size::new(1, MAX_TEXTURE_SIZE + 1), 9),
        ] {
            let mut frame = page();
            let at = frame
                .resource_list
                .iter()
                .position(|r| r.id == bad.id)
                .unwrap();
            frame.resource_list[at] = bad;
            refused(&frame, InvalidFrameSinkMsg::ResourceSize);
        }
        let mut frame = page();
        frame.resource_list[0] = resource(1, Size::new(MAX_TEXTURE_SIZE, MAX_TEXTURE_SIZE), 9);
        assert_eq!(frame.check(false), Ok(()));
    }

    /// Only a client that may embed others' surfaces (the browser's UI)
    /// sends a surface's quad: a renderer's compositor embeds none.
    #[test]
    fn only_a_client_that_may_embed_embeds() {
        let mut frame = page();
        frame.render_pass_list[0].quad_list.push(quad(
            0,
            Material::Surface {
                surface_range: SurfaceRange::single(SurfaceId {
                    frame_sink_id: FrameSinkId {
                        client_id: 2,
                        sink_id: 1,
                    },
                    local_surface_id: LocalSurfaceId::default(),
                }),
                default_background_color: Color::WHITE,
            },
        ));
        assert_eq!(frame.check(false), Err(InvalidFrameSinkMsg::EmbedsSurface));
        assert_eq!(frame.check(true), Ok(()));
    }

    /// Coordinates and matrices aren't checked: NaN and infinity draw
    /// nothing, and wgpu takes them; nor is a matrix that can't be
    /// inverted wrong.
    #[test]
    fn odd_coordinates_can_be_right() {
        for odd in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX] {
            let mut frame = page();
            let pass = &mut frame.render_pass_list[0];
            pass.quad_list[0].rect = RectF::new(odd, odd, odd, odd);
            pass.shared_quad_state_list[1].clip_rect = Some(RectF::new(odd, 0.0, odd, 1.0));
            pass.shared_quad_state_list[1].quad_layer_rect = Some(RectF::new(0.0, odd, odd, 1.0));
            pass.shared_quad_state_list[1].opacity = odd;
            pass.shared_quad_state_list[0].quad_to_target_transform =
                Transform::from_2d_f64(f64::from(odd), 0.0, 0.0, 1.0, f64::from(odd), 0.0);
            pass.shared_quad_state_list[2].quad_to_target_transform =
                Transform::scale(0.0, f64::from(odd));
            pass.damage_rect = RectF::new(odd, odd, odd, odd);
            frame.metadata.device_scale_factor = odd;
            assert_eq!(frame.check(false), Ok(()));
        }
    }

    #[test]
    fn a_shared_images_pixels_are_those_of_its_size() {
        let wide = (MAX_TEXTURE_SIZE as usize + 1) * 4;
        for (size, bytes) in [
            (Size::new(0, 0), 0),
            (Size::new(0, 4), 0),
            (Size::new(2, 2), 15),
            (Size::new(2, 2), 17),
            (Size::new(MAX_TEXTURE_SIZE + 1, 1), wide),
            (Size::new(1, MAX_TEXTURE_SIZE + 1), wide),
            // Pixels of their size, past a tile's.
            (Size::new(257, 256), 257 * 256 * 4),
            (Size::new(4096, 17), 4096 * 17 * 4),
        ] {
            assert_eq!(
                check_shared_image(size, RGBA, bytes),
                Err(InvalidFrameSinkMsg::SharedImagePixels),
                "{size:?} {bytes}"
            );
        }
        assert_eq!(check_shared_image(Size::new(2, 2), RGBA, 16), Ok(()));
        assert_eq!(
            check_shared_image(Size::new(256, 256), RGBA, MAX_SHARED_IMAGE_BYTES),
            Ok(())
        );
        assert_eq!(
            check_shared_image(Size::new(1024, 64), RGBA, MAX_SHARED_IMAGE_BYTES),
            Ok(()),
            "a tile's bytes, whatever its shape"
        );
    }

    const RGBA: SharedImageFormat = SharedImageFormat::Rgba8Premul;

    const HD: YuvColorSpace = YuvColorSpace {
        matrix: YuvMatrix::Bt709,
        range: YuvRange::Limited,
    };

    fn space(matrix: YuvMatrix, range: YuvRange) -> YuvColorSpace {
        YuvColorSpace { matrix, range }
    }

    /// The bytes of R'G'B' for those of Y'CbCr.
    fn rgb(color_space: YuvColorSpace, yuv: [u8; 3]) -> [i32; 3] {
        let [y, u, v] = yuv.map(|v| f64::from(v) / 255.0);
        color_space
            .to_rgb()
            .map(|row| row[0] * y + row[1] * u + row[2] * v + row[3])
            .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as i32)
    }

    /// The colors of each color space's samples, those of color bars: what
    /// BT.601 and BT.709 have for them, to a byte.
    #[test]
    fn samples_stand_for_the_colors_their_color_space_has() {
        use YuvMatrix::*;
        use YuvRange::*;
        for (color_space, bars) in [
            (
                space(Bt601, Limited),
                [
                    ([235, 128, 128], [255, 255, 255]),
                    ([16, 128, 128], [0, 0, 0]),
                    ([81, 90, 240], [255, 0, 0]),
                    ([145, 54, 34], [0, 255, 0]),
                    ([41, 240, 110], [0, 0, 255]),
                ],
            ),
            (
                space(Bt709, Limited),
                [
                    ([235, 128, 128], [255, 255, 255]),
                    ([16, 128, 128], [0, 0, 0]),
                    ([63, 102, 240], [255, 0, 0]),
                    ([173, 42, 26], [0, 255, 0]),
                    ([32, 240, 118], [0, 0, 255]),
                ],
            ),
            (
                space(Bt601, Full),
                [
                    ([255, 128, 128], [255, 255, 255]),
                    ([0, 128, 128], [0, 0, 0]),
                    ([76, 85, 255], [255, 0, 0]),
                    ([150, 44, 21], [0, 255, 0]),
                    ([29, 255, 107], [0, 0, 255]),
                ],
            ),
            (
                space(Bt709, Full),
                [
                    ([255, 128, 128], [255, 255, 255]),
                    ([0, 128, 128], [0, 0, 0]),
                    ([54, 99, 255], [255, 0, 0]),
                    ([182, 30, 12], [0, 255, 0]),
                    ([18, 255, 116], [0, 0, 255]),
                ],
            ),
        ] {
            for (yuv, expected) in bars {
                let got = rgb(color_space, yuv);
                // The samples are rounded to bytes, and U and V weigh up to
                // 2.1 of one.
                assert!(
                    got.iter().zip(expected).all(|(g, e)| (g - e).abs() <= 2),
                    "{color_space:?} {yuv:?}: {got:?}, not {expected:?}"
                );
            }
        }
    }

    /// Planes at each (offset, stride).
    fn planes(y: (u32, u32), u: (u32, u32), v: (u32, u32)) -> I420Layout {
        let plane = |(offset, stride)| PlaneLayout { offset, stride };
        I420Layout {
            y: plane(y),
            u: plane(u),
            v: plane(v),
            color_space: HD,
        }
    }

    /// A video's picture is three planes among the bytes that came: each
    /// whole, rows apart by its width or more, and none over another,
    /// wherever they are.
    #[test]
    fn a_videos_planes_are_among_its_bytes_and_apart() {
        // 5 by 3: 15 samples of Y, 3 by 2 of U and of V.
        let size = Size::new(5, 3);
        let check =
            |layout, bytes| check_shared_image(size, SharedImageFormat::I420(layout), bytes);
        let packed = planes((0, 5), (15, 3), (21, 3));
        for (layout, bytes, what) in [
            (packed, 27, "nothing between them"),
            (packed, 40, "more after them"),
            (planes((12, 5), (0, 3), (6, 3)), 27, "in another order"),
            // Their last rows end at their widths, whatever the strides.
            (planes((0, 8), (24, 4), (32, 4)), 39, "rows apart"),
            (
                planes((0, 9), (23, 3), (29, 3)),
                35,
                "right after a last row",
            ),
        ] {
            assert_eq!(check(layout, bytes), Ok(()), "{what}");
        }
        for (layout, bytes, what) in [
            (packed, 26, "a byte short"),
            (packed, 0, "none"),
            (planes((0, 8), (24, 4), (32, 4)), 38, "a last row short"),
            (planes((12, 5), (0, 3), (6, 3)), 26, "a byte of Y short"),
            (planes((0, 5), (21, 3), (15, 3)), 26, "a byte of U short"),
            (planes((0, 4), (15, 3), (21, 3)), 27, "Y's rows overlap"),
            (planes((0, 5), (15, 2), (21, 3)), 27, "U's rows overlap"),
            (planes((0, 5), (15, 3), (21, 2)), 27, "V's rows overlap"),
            (planes((0, 0), (15, 0), (21, 0)), 27, "no rows"),
            (planes((0, 5), (14, 3), (21, 3)), 27, "U in Y's last byte"),
            (planes((0, 5), (21, 3), (14, 3)), 27, "V in Y's last byte"),
            (planes((0, 5), (15, 3), (20, 3)), 27, "V in U's last byte"),
            (planes((0, 5), (15, 3), (15, 3)), 27, "V where U is"),
            (planes((1, 5), (0, 3), (21, 3)), 27, "Y in U"),
            (planes((0, 5), (15, 3), (u32::MAX, 3)), 27, "V far past"),
            (planes((0, u32::MAX), (15, 3), (21, 3)), 27, "Y past"),
            (
                planes((u32::MAX, u32::MAX), (u32::MAX, u32::MAX), (0, 3)),
                usize::MAX,
                "numbers as large as they get",
            ),
        ] {
            assert_eq!(
                check(layout, bytes),
                Err(InvalidFrameSinkMsg::SharedImagePixels),
                "{what}"
            );
        }
    }

    /// How large a video's picture is, and how it is laid out for Viz: in
    /// the bytes there are whatever its shape, as Viz takes it.
    #[test]
    fn a_video_is_as_large_as_its_pixels_let_it_be() {
        let too_large = [
            Size::new(0, 0),
            Size::new(0, 8),
            Size::new(8, 0),
            Size::new(4096, 2305),
            Size::new(4097, 2304),
            Size::new(MAX_TEXTURE_SIZE + 1, 1),
            Size::new(1, MAX_TEXTURE_SIZE + 1),
            Size::new(u32::MAX, u32::MAX),
            Size::new(1 << 16, 1 << 16),
        ];
        for size in too_large {
            assert!(!is_video_size(size), "{size:?}");
            assert_eq!(I420Layout::for_size(size, HD), None, "{size:?}");
            // Though its planes be among the bytes and apart, as those of
            // the ones just past are.
            let chroma = chroma_size(size);
            let y = size.width.saturating_mul(size.height);
            let u = chroma.width.saturating_mul(chroma.height);
            let layout = planes(
                (0, size.width),
                (y, chroma.width),
                (y.saturating_add(u), chroma.width),
            );
            assert_eq!(
                check_shared_image(size, SharedImageFormat::I420(layout), MAX_VIDEO_IMAGE_BYTES),
                Err(InvalidFrameSinkMsg::SharedImagePixels),
                "{size:?}"
            );
        }
        // Every height, with the widest there is at it: the most bytes a
        // picture of that height takes, and odd sides, widths that pad to
        // much more, among them.
        for height in 1..=MAX_TEXTURE_SIZE {
            let width = (MAX_VIDEO_PIXELS / height).min(MAX_TEXTURE_SIZE);
            let size = Size::new(width, height);
            let (layout, bytes) = I420Layout::for_size(size, HD).unwrap();
            let format = SharedImageFormat::I420(layout);
            assert_eq!(check_shared_image(size, format, bytes), Ok(()), "{size:?}");
            let strides = [layout.y.stride, layout.u.stride, layout.v.stride];
            assert!(
                strides.iter().all(|stride| stride % 256 == 0)
                    || strides == [width, width.div_ceil(2), width.div_ceil(2)],
                "{size:?} {strides:?}"
            );
        }
        // One whose rows aren't padded, as they would take too many bytes.
        let (layout, bytes) = I420Layout::for_size(Size::new(1537, 6140), HD).unwrap();
        assert_eq!((layout.y.stride, layout.u.stride), (1537, 769));
        assert_eq!(bytes, 1537 * 6140 + 2 * 769 * 3070);
        // One whose are.
        let (layout, bytes) = I420Layout::for_size(Size::new(1920, 1080), HD).unwrap();
        assert_eq!((layout.y.stride, layout.u.stride), (2048, 1024));
        assert_eq!(bytes, 2048 * 1080 + 2 * 1024 * 540);
        // More bytes than a picture's go in: not one from a renderer.
        let size = Size::new(16, 16);
        let (layout, _) = I420Layout::for_size(size, HD).unwrap();
        let format = SharedImageFormat::I420(layout);
        let most = MAX_VIDEO_IMAGE_BYTES;
        assert_eq!(check_shared_image(size, format, most), Ok(()));
        assert_eq!(
            check_shared_image(size, format, most + 1),
            Err(InvalidFrameSinkMsg::SharedImagePixels)
        );
    }

    /// An image is counted as what its textures take, not what its bytes
    /// came in.
    #[test]
    fn an_image_is_counted_as_its_textures() {
        assert_eq!(RGBA.texture_bytes(Size::new(3, 5)), Some(60));
        assert_eq!(RGBA.texture_bytes(Size::new(u32::MAX, u32::MAX)), None);
        let (layout, bytes) = I420Layout::for_size(Size::new(5, 3), HD).unwrap();
        assert_eq!(bytes, 256 * (3 + 2 + 2));
        let video = SharedImageFormat::I420(layout);
        assert_eq!(video.texture_bytes(Size::new(5, 3)), Some(15 + 2 * 6));
        assert_eq!(video.texture_bytes(Size::new(u32::MAX, u32::MAX)), None);
    }

    /// A message checks what it carries: a frame, or nothing.
    #[test]
    fn a_message_is_checked_for_what_it_carries() {
        for fine in [
            CompositorFrameSinkMsg::SetNeedsBeginFrame(true),
            CompositorFrameSinkMsg::DidNotProduceFrame,
            CompositorFrameSinkMsg::CreateDecodedImage {
                mailbox: Mailbox(1),
                picture: DecodedPictureId {
                    decoder: VideoDecoderId(1),
                    number: 1,
                },
                color_space: HD,
            },
            CompositorFrameSinkMsg::DestroySharedImage {
                mailbox: Mailbox(1),
            },
            CompositorFrameSinkMsg::SetVideoFrames {
                stream: VideoStreamId(1),
                frames: crate::BoundedVec::try_new(vec![VideoFrame {
                    image: Mailbox(1),
                    show_at: ipc::TimeTicks::now(),
                }])
                .unwrap(),
            },
            CompositorFrameSinkMsg::RemoveVideo {
                stream: VideoStreamId(1),
            },
        ] {
            assert_eq!(fine.check(false), Ok(()));
        }
        // A shared image is checked as its format is: these bytes are the
        // pixels of one and not of the other.
        let image = |format| CompositorFrameSinkMsg::CreateSharedImage {
            mailbox: Mailbox(1),
            size: Size::new(2, 2),
            format,
            pixels: ipc::local::writer(6).unwrap().into(),
        };
        let video = SharedImageFormat::I420(planes((0, 2), (4, 1), (5, 1)));
        assert_eq!(image(video).check(false), Ok(()));
        assert_eq!(
            image(RGBA).check(false),
            Err(InvalidFrameSinkMsg::SharedImagePixels)
        );
        let submitted = |frame| CompositorFrameSinkMsg::SubmitCompositorFrame {
            local_surface_id: LocalSurfaceId::default(),
            frame,
        };
        assert_eq!(submitted(page()).check(false), Ok(()));
        let none = CompositorFrame {
            render_pass_list: Vec::new(),
            ..page()
        };
        assert_eq!(
            submitted(none).check(true),
            Err(InvalidFrameSinkMsg::NoRenderPass)
        );
    }

    /// What a client sends goes as its own sink's: it names no other.
    #[test]
    fn a_frame_sink_sender_speaks_for_its_sink() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let sink = FrameSinkId {
            client_id: 3,
            sink_id: 1,
        };
        let sender = CompositorFrameSinkSender::new(sink, tx);
        sender
            .send(CompositorFrameSinkMsg::DidNotProduceFrame)
            .unwrap();
        sender
            .send(CompositorFrameSinkMsg::SetNeedsBeginFrame(true))
            .unwrap();
        let sent: Vec<_> = rx
            .try_iter()
            .map(|msg| match msg {
                VizMsg::FrameSink(id, msg) => (id, format!("{msg:?}")),
                msg => panic!("not a frame sink's: {msg:?}"),
            })
            .collect();
        assert_eq!(
            sent,
            [
                (sink, "DidNotProduceFrame".to_owned()),
                (sink, "SetNeedsBeginFrame(true)".to_owned())
            ]
        );
        // Within a process, there is no other to draw its tiles.
        let to_gpu = sender.send_gpu_raster(ToGpuRaster {
            recorder: RasterRecorder::Tiles,
            msg: GpuRasterMsg::LetGo,
        });
        assert_eq!(to_gpu, Err(SendError::Gone));
        drop(rx);
        assert_eq!(
            sender.send(CompositorFrameSinkMsg::DidNotProduceFrame),
            Err(SendError::Gone)
        );
    }

    #[test]
    fn local_surface_id_only_orders_within_the_same_embed_token() {
        let token_a = EmbedToken([1; 16]);
        let token_b = EmbedToken([2; 16]);
        let old_a = LocalSurfaceId {
            parent_sequence_number: 1,
            child_sequence_number: 2,
            embed_token: token_a,
        };
        let new_a = LocalSurfaceId {
            parent_sequence_number: 2,
            child_sequence_number: 0,
            embed_token: token_a,
        };
        let child_bumped_a = LocalSurfaceId {
            parent_sequence_number: 1,
            child_sequence_number: 3,
            embed_token: token_a,
        };
        let reset_b = LocalSurfaceId {
            parent_sequence_number: 0,
            child_sequence_number: 0,
            embed_token: token_b,
        };
        assert!(old_a.is_older_than(&new_a));
        assert!(old_a.is_older_than(&child_bumped_a));
        assert!(!new_a.is_older_than(&old_a));
        assert!(!old_a.is_older_than(&old_a));
        // A fresh allocation with a different embed token is never considered
        // older, even when its sequence numbers restart from zero.
        assert!(!reset_b.is_older_than(&new_a));
        assert!(!new_a.is_older_than(&reset_b));
    }

    #[test]
    fn embedded_surfaces_yields_primary_and_fallback_across_all_passes() {
        let primary = SurfaceId {
            frame_sink_id: FrameSinkId {
                client_id: 2,
                sink_id: 1,
            },
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: EmbedToken([0xaa; 16]),
            },
        };
        let fallback = SurfaceId {
            frame_sink_id: FrameSinkId {
                client_id: 3,
                sink_id: 1,
            },
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: EmbedToken([0xbb; 16]),
            },
        };
        let child_pass_surface = SurfaceId {
            frame_sink_id: FrameSinkId {
                client_id: 4,
                sink_id: 2,
            },
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 2,
                child_sequence_number: 0,
                embed_token: EmbedToken([0xcc; 16]),
            },
        };
        let frame = CompositorFrame {
            metadata: CompositorFrameMetadata {
                device_scale_factor: 1.0,
                frame_token: 1,
                root_background_color: Color::WHITE,
                ..Default::default()
            },
            resource_list: Vec::new(),
            render_pass_list: vec![
                pass_of(
                    2,
                    1,
                    vec![quad(
                        0,
                        Material::Surface {
                            surface_range: SurfaceRange::single(child_pass_surface),
                            default_background_color: Color::TRANSPARENT,
                        },
                    )],
                ),
                pass_of(
                    1,
                    1,
                    vec![
                        quad(0, solid()),
                        quad(
                            0,
                            Material::Surface {
                                surface_range: SurfaceRange::new(Some(fallback), primary),
                                default_background_color: Color::WHITE,
                            },
                        ),
                    ],
                ),
            ],
            hit_test: None,
        };
        let embedded: Vec<_> = frame.embedded_surfaces().collect();
        assert_eq!(embedded, vec![child_pass_surface, primary, fallback]);
    }

    #[test]
    fn hit_test_regions_validation_and_surfaces() {
        let primary = SurfaceId {
            frame_sink_id: FrameSinkId {
                client_id: 2,
                sink_id: 1,
            },
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: EmbedToken([0x11; 16]),
            },
        };
        let fallback = SurfaceId {
            frame_sink_id: FrameSinkId {
                client_id: 3,
                sink_id: 1,
            },
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: EmbedToken([0x22; 16]),
            },
        };
        let valid_region = HitTestRegion {
            surface_range: SurfaceRange::new(Some(fallback), primary),
            flags: HitTestFlags::CHILD_SURFACE.union(HitTestFlags::ASK),
            rect: RectF::new(0.0, 10.0, 100.0, 80.0),
            transform: Transform::translate(50.0, 20.0),
            sorting_context_id: 0,
        };
        let mut frame = page();
        frame.hit_test = Some(Box::new(HitTestRegionList {
            flags: HitTestFlags::MINE,
            bounds: RectF::new(0.0, 0.0, 800.0, 600.0),
            regions: vec![valid_region],
        }));
        assert_eq!(frame.check(false), Err(InvalidFrameSinkMsg::EmbedsSurface));
        assert_eq!(frame.check(true), Ok(()));
        assert_eq!(
            frame.hit_test_surfaces().collect::<Vec<_>>(),
            vec![primary, fallback]
        );

        // Exceeding MAX_HIT_TEST_REGIONS is rejected even with may_embed = true.
        let mut too_many = page();
        too_many.hit_test = Some(Box::new(HitTestRegionList {
            flags: HitTestFlags::MINE,
            bounds: RectF::new(0.0, 0.0, 800.0, 600.0),
            regions: vec![valid_region; MAX_HIT_TEST_REGIONS + 1],
        }));
        refused(&too_many, InvalidFrameSinkMsg::HitTestRegions);

        // Exactly MAX_HIT_TEST_REGIONS is allowed when may_embed = true.
        too_many.hit_test.as_mut().unwrap().regions.pop();
        assert_eq!(too_many.check(true), Ok(()));

        // Non-finite or negative bounds / rect / transform are rejected.
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0] {
            let mut bad_bounds = page();
            bad_bounds.hit_test = Some(Box::new(HitTestRegionList {
                flags: HitTestFlags::MINE,
                bounds: RectF::new(0.0, 0.0, bad, 10.0),
                regions: vec![valid_region],
            }));
            refused(&bad_bounds, InvalidFrameSinkMsg::HitTestRegions);

            let mut bad_rect = page();
            bad_rect.hit_test = Some(Box::new(HitTestRegionList {
                flags: HitTestFlags::MINE,
                bounds: RectF::new(0.0, 0.0, 10.0, 10.0),
                regions: vec![HitTestRegion {
                    rect: RectF::new(0.0, 0.0, 10.0, bad),
                    ..valid_region
                }],
            }));
            refused(&bad_rect, InvalidFrameSinkMsg::HitTestRegions);
        }
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut bad_x = page();
            bad_x.hit_test = Some(Box::new(HitTestRegionList {
                flags: HitTestFlags::MINE,
                bounds: RectF::new(0.0, 0.0, 10.0, 10.0),
                regions: vec![HitTestRegion {
                    rect: RectF::new(bad, 0.0, 10.0, 10.0),
                    ..valid_region
                }],
            }));
            refused(&bad_x, InvalidFrameSinkMsg::HitTestRegions);

            let mut bad_tx = page();
            bad_tx.hit_test = Some(Box::new(HitTestRegionList {
                flags: HitTestFlags::MINE,
                bounds: RectF::new(0.0, 0.0, 10.0, 10.0),
                regions: vec![HitTestRegion {
                    transform: Transform::from_2d_f64(f64::from(bad), 0.0, 0.0, 1.0, 0.0, 0.0),
                    ..valid_region
                }],
            }));
            refused(&bad_tx, InvalidFrameSinkMsg::HitTestRegions);

            let mut bad_persp = page();
            let mut m = Transform::IDENTITY.0;
            m[11] = f64::from(bad);
            bad_persp.hit_test = Some(Box::new(HitTestRegionList {
                flags: HitTestFlags::MINE,
                bounds: RectF::new(0.0, 0.0, 10.0, 10.0),
                regions: vec![HitTestRegion {
                    transform: Transform(m),
                    ..valid_region
                }],
            }));
            refused(&bad_persp, InvalidFrameSinkMsg::HitTestRegions);
        }

        // Unknown flag bits are rejected.
        let mut bad_flags = page();
        bad_flags.hit_test = Some(Box::new(HitTestRegionList {
            flags: HitTestFlags(0x80),
            bounds: RectF::new(0.0, 0.0, 10.0, 10.0),
            regions: vec![valid_region],
        }));
        refused(&bad_flags, InvalidFrameSinkMsg::HitTestRegions);
    }

    #[test]
    fn parent_local_surface_id_allocator_is_monotonic_and_resets_on_token_change() {
        let tok_a = EmbedToken([0x10; 16]);
        let tok_b = EmbedToken([0x20; 16]);
        let mut alloc = ParentLocalSurfaceIdAllocator::new(tok_a);
        assert_eq!(alloc.current().parent_sequence_number, 0);
        assert_eq!(alloc.current().child_sequence_number, 0);
        assert_eq!(alloc.current().embed_token, tok_a);

        let id1 = alloc.generate_id();
        assert_eq!(id1.parent_sequence_number, 1);
        assert_eq!(id1.embed_token, tok_a);
        let id2 = alloc.generate_id();
        assert_eq!(id2.parent_sequence_number, 2);
        assert!(id2.is_same_or_newer_than(&id1));
        assert!(id2.is_same_or_newer_than(&id2));
        assert!(!id1.is_same_or_newer_than(&id2));

        // Monotonic merge within same token ignores older sequences.
        let merged = alloc.update_from_parent(id1);
        assert_eq!(merged, id2);
        let jumped = LocalSurfaceId {
            parent_sequence_number: 5,
            child_sequence_number: 2,
            embed_token: tok_a,
        };
        assert_eq!(alloc.update_from_parent(jumped), jumped);

        // New token replaces wholesale, even with lower sequence numbers.
        let reset = alloc.reset_with_token(tok_b, 1);
        assert_eq!(reset.parent_sequence_number, 1);
        assert_eq!(reset.child_sequence_number, 0);
        assert_eq!(reset.embed_token, tok_b);
        assert!(!reset.is_same_or_newer_than(&jumped));

        // Saturation at u32::MAX never wraps or panics.
        let mut at_max = ParentLocalSurfaceIdAllocator::from_local_surface_id(LocalSurfaceId {
            parent_sequence_number: u32::MAX,
            child_sequence_number: 0,
            embed_token: tok_b,
        });
        assert_eq!(at_max.generate_id().parent_sequence_number, u32::MAX);
    }

    #[test]
    fn surface_range_and_activation_sync_validation() {
        let sink_a = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let sink_b = FrameSinkId {
            client_id: 3,
            sink_id: 1,
        };
        let tok_a = EmbedToken([0x31; 16]);
        let tok_b = EmbedToken([0x32; 16]);
        let sid = |sink, tok, seq| SurfaceId {
            frame_sink_id: sink,
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: seq,
                child_sequence_number: 0,
                embed_token: tok,
            },
        };

        // Valid ranges: single, monotonic same-token, equal same-token, cross-token, cross-sink.
        assert!(SurfaceRange::single(sid(sink_a, tok_a, 2)).is_valid());
        assert!(SurfaceRange::new(Some(sid(sink_a, tok_a, 1)), sid(sink_a, tok_a, 3)).is_valid());
        assert!(SurfaceRange::new(Some(sid(sink_a, tok_a, 3)), sid(sink_a, tok_a, 3)).is_valid());
        assert!(SurfaceRange::new(Some(sid(sink_a, tok_b, 5)), sid(sink_a, tok_a, 1)).is_valid());
        assert!(SurfaceRange::new(Some(sid(sink_b, tok_a, 5)), sid(sink_a, tok_a, 1)).is_valid());

        // Invalid range: end older than start within same (sink, token).
        let reversed = SurfaceRange::new(Some(sid(sink_a, tok_a, 4)), sid(sink_a, tok_a, 2));
        assert!(!reversed.is_valid());

        // Rejected in Material::Surface.
        let mut bad_quad = page();
        bad_quad.render_pass_list[0].quad_list.push(quad(
            0,
            Material::Surface {
                surface_range: reversed,
                default_background_color: Color::WHITE,
            },
        ));
        assert_eq!(
            bad_quad.check(true),
            Err(InvalidFrameSinkMsg::InvalidSurfaceRange)
        );
        assert_eq!(
            bad_quad.check(false),
            Err(InvalidFrameSinkMsg::EmbedsSurface)
        );

        // Rejected in HitTestRegion.
        let mut bad_ht = page();
        bad_ht.hit_test = Some(Box::new(HitTestRegionList {
            flags: HitTestFlags::MINE,
            bounds: RectF::new(0.0, 0.0, 100.0, 100.0),
            regions: vec![HitTestRegion {
                surface_range: reversed,
                flags: HitTestFlags::CHILD_SURFACE,
                rect: RectF::new(0.0, 0.0, 50.0, 50.0),
                transform: Transform::IDENTITY,
                sorting_context_id: 0,
            }],
        }));
        assert_eq!(
            bad_ht.check(true),
            Err(InvalidFrameSinkMsg::InvalidSurfaceRange)
        );

        // Activation dependencies and deadline validation.
        let dep = sid(sink_a, tok_a, 2);
        let mut with_dep = page();
        with_dep.metadata.activation_dependencies = vec![dep];
        with_dep.metadata.deadline_in_frames = DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES;
        assert_eq!(
            with_dep.check(false),
            Err(InvalidFrameSinkMsg::EmbedsSurface)
        );
        assert_eq!(with_dep.check(true), Ok(()));
        assert_eq!(
            with_dep
                .activation_dependency_surfaces()
                .collect::<Vec<_>>(),
            vec![dep]
        );

        // Exact limits are accepted; one past limit is refused.
        let mut at_limit = page();
        at_limit.metadata.activation_dependencies = vec![dep; MAX_ACTIVATION_DEPENDENCIES];
        at_limit.metadata.deadline_in_frames = MAX_ACTIVATION_DEADLINE_IN_FRAMES;
        assert_eq!(at_limit.check(true), Ok(()));

        let mut too_many_deps = at_limit.clone();
        too_many_deps.metadata.activation_dependencies.push(dep);
        refused(&too_many_deps, InvalidFrameSinkMsg::InvalidActivationSync);

        let mut huge_deadline = page();
        huge_deadline.metadata.deadline_in_frames = MAX_ACTIVATION_DEADLINE_IN_FRAMES + 1;
        refused(&huge_deadline, InvalidFrameSinkMsg::InvalidActivationSync);
    }

    /// A way to Viz bound to another queue (Viz threads of the browser's
    /// in place of a GPU process) sends there, every copy of it.
    #[test]
    fn a_way_to_viz_bound_to_a_queue_sends_there_from_every_copy() {
        let (to_first, first) = crossbeam_channel::unbounded();
        let way = VizSender::from(to_first);
        let copy = way.clone();
        let (to_viz, viz) = crossbeam_channel::unbounded();
        way.bind_queue(to_viz);
        let sink = FrameSinkId {
            client_id: 1,
            sink_id: 1,
        };
        assert_eq!(copy.send(VizMsg::InvalidateFrameSinkId(sink)), Ok(()));
        assert!(viz.try_recv().is_ok());
        assert!(first.try_recv().is_err());
        assert!(!copy.is_process());
        assert!(!copy.takes_vsync());
    }

    /// Every copy of the way to Viz goes as one: gone for good, each
    /// copy's send fails at once, and nothing it sends waits anywhere.
    /// Viz in the browser's threads stays no GPU process, and takes no
    /// ticks or debug requests the browser would forward a GPU process.
    #[test]
    fn a_way_to_viz_gone_for_good_is_gone_for_every_copy() {
        let (to_viz, viz) = crossbeam_channel::unbounded();
        let way = VizSender::from(to_viz);
        let copy = way.clone();
        let sink = FrameSinkId {
            client_id: 1,
            sink_id: 1,
        };
        assert_eq!(copy.send(VizMsg::InvalidateFrameSinkId(sink)), Ok(()));
        assert!(viz.try_recv().is_ok());
        assert_eq!(
            copy.debug_gpu_process(crate::gpu_channel::GpuDebug::Crash),
            Err(SendError::Refused)
        );
        way.unbind();
        assert_eq!(
            copy.send(VizMsg::InvalidateFrameSinkId(sink)),
            Err(SendError::Gone)
        );
        assert!(viz.try_recv().is_err());
        assert!(!copy.is_process());
        assert!(!copy.takes_vsync());
        assert_eq!(
            copy.debug_gpu_process(crate::gpu_channel::GpuDebug::Crash),
            Err(SendError::Gone)
        );
    }
}
