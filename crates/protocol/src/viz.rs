//! Compositing types (`viz/public/mojom/compositing/*.mojom`).
//!
//! A [`CompositorFrame`] is what a client (the renderer's cc) submits to Viz:
//! a list of render passes, each a list of [`DrawQuad`]s, plus the resources
//! (textures) those quads reference. Viz aggregates the frames of every
//! surface into one and draws it.

use std::sync::{Arc, Weak};

use crate::MaxWireLen;
use crate::bounded::{checked_add, checked_mul, varint_max_len};
use crate::control_channel::{ChannelLink, SendError, send_over, to_browser};
use crate::message_name::Named;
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
}

impl SharedImage {
    pub fn from_mailbox(mailbox: Mailbox) -> Self {
        Self { mailbox }
    }
}

/// Viz's GPU as the browser sees it (Chromium's `viz::ContextProvider`):
/// whether there is one for a renderer's shared images, and where to hear
/// that it was lost. The browser's alone: a renderer hears through a
/// message.
pub trait ContextProvider: Send + Sync {
    /// Tells `observer` when the GPU is lost. Held weakly: it is told until
    /// its client drops it (Chromium's clients remove theirs).
    fn add_context_lost_observer(&self, observer: Weak<dyn ContextLostObserver>);
}

/// `viz::ContextLostObserver`: the GPU the shared images were on was lost
/// (a driver reset, say) and Viz has a new one. Every shared image made
/// before is gone: the client drops them and makes new ones. Called on
/// Viz's thread, so it posts to the client's own.
pub trait ContextLostObserver: Send + Sync {
    fn on_context_lost(&self);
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
    checked_add(len, <Option<RRectF>>::MAX_WIRE_LEN)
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
    /// Monotonic embed-revocation ack barrier echoed back to the browser's
    /// `SinkAuth` so retired `(child_sink, embed_token)` grants are reclaimed
    /// only after the compositor activates a frame that no longer embeds them.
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

/// How much of the GPU's memory Viz lets clients' shared images take
/// (cc's limits, a renderer's own, held once more where the GPU is: in
/// Chromium a GPU process out of memory ends, and the browser starts
/// another; here the GPU is the browser's). A `CreateSharedImage` past one
/// isn't made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedImageLimits {
    /// The bytes of a client process's images, all its frame sinks'.
    pub bytes_per_client: u64,
    /// How many a client process has.
    pub images_per_client: usize,
    /// The bytes of every client's together.
    pub bytes: u64,
}

impl Default for SharedImageLimits {
    /// Twice the default tile memory a client, and no limit together (the
    /// machine's memory not known).
    fn default() -> Self {
        Self {
            bytes_per_client: DEFAULT_TILE_MEMORY_LIMIT.saturating_mul(2),
            images_per_client: SHARED_IMAGES_PER_CLIENT,
            bytes: u64::MAX,
        }
    }
}

/// The most render passes a frame may have (Viz draws the last).
pub const MAX_RENDER_PASSES: usize = 1024;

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    /// render surface of its own).
    RootBlendMode,
    /// A quad drawing a render pass that isn't before its own in the list
    /// (none of that id, itself, or one after it: Chromium's
    /// `ResolvedFrameData` refuses a frame so, which also keeps a pass from
    /// drawing itself).
    RenderPassNotDrawnBefore,
    /// A `CreateSharedImage` of no size, or pixels that aren't those of a
    /// texture of its size Viz can make.
    SharedImagePixels,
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
        for pass in &self.render_pass_list {
            for quad in &pass.quad_list {
                if quad.shared_quad_state >= pass.shared_quad_state_list.len() {
                    return Err(InvalidFrameSinkMsg::SharedQuadStateOutOfRange);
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
    /// @boundary size=bounded(89MiB); retain=viz-surface; auth=view-sinks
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
    /// pixels; Chromium's client makes the mailbox too): tightly packed
    /// RGBA, premultiplied, `size` of them. Sent as soon as they are drawn,
    /// before the frame that shows them, which names the mailbox alone; the
    /// channel keeps the two in order, so there are no sync tokens. Viz
    /// hands the buffer back once the pixels are on the GPU
    /// ([`BeginFrameObserver::on_pixels_returned`]): the client draws its next
    /// into it. The pixels are shared with whoever drew them, not copied
    /// into the message: the client's own buffer within a process, and a
    /// region of the channel's it drew in from a process of its own
    /// (which is its to draw in again when Viz lets the pixels go). From a
    /// process of its own they are never in the message, and are a tile's
    /// at most ([`MAX_SHARED_IMAGE_BYTES`]): a client waits for a region
    /// rather than send them any other way, so what Viz has yet to take of
    /// a renderer's pixels is never more than the regions it was given.
    /// @boundary size=region(256KiB); retain=viz-surface; auth=view-sinks
    CreateSharedImage {
        mailbox: Mailbox,
        size: Size,
        pixels: crate::RegionBuffer,
    },
    /// The client is done with the shared image `mailbox`
    /// (`DestroySharedImage`). Viz lets its texture go once no frame it
    /// holds draws it.
    DestroySharedImage { mailbox: Mailbox },
}

/// The most bytes of pixels a `CreateSharedImage` from a renderer process
/// has: a tile's (256 by 256, four bytes each), which is all a renderer
/// makes shared images of. The regions a renderer is given to draw them
/// in are as long.
pub const MAX_SHARED_IMAGE_BYTES: usize = 256 * 256 * 4;

/// Whether a `CreateSharedImage` of `size` and `bytes` of pixels from a
/// renderer process can be right: some size, the pixels of it
/// ([`pixels_fit`]), and no more than a tile's.
pub fn check_shared_image(size: Size, bytes: usize) -> Result<(), InvalidFrameSinkMsg> {
    if size.is_empty() || !pixels_fit(size, bytes) || bytes > MAX_SHARED_IMAGE_BYTES {
        Err(InvalidFrameSinkMsg::SharedImagePixels)
    } else {
        Ok(())
    }
}

impl CompositorFrameSinkMsg {
    /// Whether the message can be right, from a client that `may_embed`
    /// others' surfaces or not ([`CompositorFrame::check`]).
    pub fn check(&self, may_embed: bool) -> Result<(), InvalidFrameSinkMsg> {
        match self {
            Self::SubmitCompositorFrame { frame, .. } => frame.check(may_embed),
            Self::CreateSharedImage { size, pixels, .. } => check_shared_image(*size, pixels.len()),
            Self::SetNeedsBeginFrame(_)
            | Self::DidNotProduceFrame
            | Self::DestroySharedImage { .. } => Ok(()),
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
}

/// Browser -> Viz (`viz.mojom.DisplayPrivate`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DisplayMsg {
    /// The output surface (window) changed size, in physical pixels.
    Resize(Size),
    /// Updates the theme-matched OS window backdrop color behind the primary
    /// swapchain (used by native OS compositor presenters during resize).
    SetBackgroundColor(Color),
    /// Draw again even without new frames (e.g. the window was exposed).
    ForceRedraw,
    /// Loses the GPU device, as a driver reset would: `about:gpucrash`
    /// (Chromium's `chrome://gpucrash`, which crashes the GPU process).
    LoseContext,
    /// A copy of the next frame drawn, even if nothing changed
    /// (`viz::Surface::RequestCopyOfOutput`, which DevTools' screenshots
    /// and web tests' pixel dumps use).
    RequestCopyOfOutput(CopyOutputRequest),
    Shutdown,
}

/// `viz::CopyOutputRequest`: asks for a copy of what Viz draws next, which
/// it hands to the callback once drawn. The callback stands in, in one
/// process, for the pipe the result would go back on; it isn't sent across
/// processes. Dropped unanswered if Viz goes first.
#[derive(Clone, Serialize, Deserialize)]
pub struct CopyOutputRequest {
    #[serde(skip)]
    callback: Option<Arc<dyn Fn(Option<CopyOutputResult>) + Send + Sync>>,
}

impl CopyOutputRequest {
    /// `callback` gets the copy, or `None` if the output can't be read
    /// back.
    pub fn new(callback: impl Fn(Option<CopyOutputResult>) + Send + Sync + 'static) -> Self {
        Self {
            callback: Some(Arc::new(callback)),
        }
    }

    pub fn send_result(self, result: Option<CopyOutputResult>) {
        if let Some(callback) = self.callback {
            callback(result);
        }
    }
}

impl std::fmt::Debug for CopyOutputRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CopyOutputRequest")
    }
}

/// Where Viz sends a client's `BeginFrame`s
/// (`CompositorFrameSinkClient::OnBeginFrame`): the browser makes it, for
/// the client's compositor. The callback stands in, in one process, for
/// the pipe to the client; it isn't sent across processes (Viz stays in
/// the browser process, which forwards it).
#[derive(Clone, Serialize, Deserialize)]
pub struct BeginFrameObserver {
    #[serde(skip)]
    send: Option<Arc<dyn Fn(BeginFrameArgs) + Send + Sync>>,
    #[serde(skip)]
    pixels_returned: Option<Arc<dyn Fn(Mailbox) + Send + Sync>>,
    #[serde(skip)]
    first_frame: Option<Arc<dyn Fn() + Send + Sync>>,
    #[serde(skip)]
    frame_token: Option<Arc<dyn Fn(u64, LocalSurfaceId) + Send + Sync>>,
    #[serde(skip)]
    context_lost: Option<Arc<dyn Fn() + Send + Sync>>,
    #[serde(skip)]
    bad_message: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl BeginFrameObserver {
    pub fn new(send: impl Fn(BeginFrameArgs) + Send + Sync + 'static) -> Self {
        Self {
            send: Some(Arc::new(send)),
            pixels_returned: None,
            first_frame: None,
            frame_token: None,
            context_lost: None,
            bad_message: None,
        }
    }

    /// Also told when Viz couldn't make a shared image of the client's
    /// process for want of memory (every client's together at Viz's limit,
    /// or the GPU's out): the process's compositor lets all its tiles go
    /// and rasters them again (Chromium's GPU process loses the client's
    /// context, its channel stopped).
    #[must_use]
    pub fn with_context_lost(mut self, lost: impl Fn() + Send + Sync + 'static) -> Self {
        self.context_lost = Some(Arc::new(lost));
        self
    }

    /// Viz made the client's process no shared image for want of memory.
    pub fn on_context_lost(&self) {
        if let Some(lost) = &self.context_lost {
            lost();
        }
    }

    /// Also told when the client's process asked Viz for more shared
    /// images than it may have, which its compositor, keeping to its own
    /// tile memory, never does (Chromium's `mojo::ReportBadMessage`): the
    /// browser ends the process.
    #[must_use]
    pub fn with_bad_message(mut self, bad: impl Fn() + Send + Sync + 'static) -> Self {
        self.bad_message = Some(Arc::new(bad));
        self
    }

    /// The client's process asked for more shared images than it may have.
    pub fn on_bad_message(&self) {
        if let Some(bad) = &self.bad_message {
            bad();
        }
    }

    /// Also told when the client's first frame has come (Chromium's
    /// `OnFirstSurfaceActivation`): what showed in its place till then
    /// may go.
    #[must_use]
    pub fn with_first_frame(mut self, first: impl Fn() + Send + Sync + 'static) -> Self {
        self.first_frame = Some(Arc::new(first));
        self
    }

    /// The client's first frame has come.
    pub fn on_first_frame(&self) {
        if let Some(first) = &self.first_frame {
            first();
        }
    }

    /// Also told each time Viz activates a submitted frame of this client
    /// (Chromium's `HostFrameSinkClient::OnFrameTokenChanged` /
    /// `OnRenderFrameMetadataChangedAfterActivation`), carrying both the
    /// frame's `frame_token` and activated `LocalSurfaceId` so browser-side
    /// visual-state waits and resize backpressure observe exact activation.
    #[must_use]
    pub fn with_frame_token(
        mut self,
        on_token: impl Fn(u64, LocalSurfaceId) + Send + Sync + 'static,
    ) -> Self {
        self.frame_token = Some(Arc::new(on_token));
        self
    }

    /// Viz has activated a frame carrying `token` and `local_surface_id`
    /// from this client.
    pub fn on_frame_token(&self, token: u64, local_surface_id: LocalSurfaceId) {
        if let Some(on_token) = &self.frame_token {
            on_token(token, local_surface_id);
        }
    }

    /// Also told when the pixels of a shared image the client made have
    /// gone to the GPU, and their buffer is the client's again.
    #[must_use]
    pub fn with_pixels_returned(
        mut self,
        returned: impl Fn(Mailbox) + Send + Sync + 'static,
    ) -> Self {
        self.pixels_returned = Some(Arc::new(returned));
        self
    }

    /// The pixels `CreateSharedImage` brought for `mailbox` are on the GPU
    /// (or weren't taken): Viz holds their buffer no more.
    pub fn on_pixels_returned(&self, mailbox: Mailbox) {
        if let Some(returned) = &self.pixels_returned {
            returned(mailbox);
        }
    }

    pub fn on_begin_frame(&self, args: BeginFrameArgs) {
        if let Some(send) = &self.send {
            send(args);
        }
    }
}

impl std::fmt::Debug for BeginFrameObserver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BeginFrameObserver")
    }
}

/// `viz::CopyOutputResult`: the output as drawn, in physical pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CopyOutputResult {
    pub size: Size,
    /// RGBA8, premultiplied, tightly packed.
    pub pixels: Vec<u8>,
}

/// Everything the Viz thread receives. In Chromium these arrive on separate
/// mojo pipes; here they share one channel so the Viz thread has a single
/// place to block.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum VizMsg {
    FrameSink(FrameSinkId, CompositorFrameSinkMsg),
    Display(DisplayMsg),
    /// `HostFrameSinkManager::RegisterFrameSinkId`, from the browser: a new
    /// client (a tab's renderer) may submit frames for this sink and ask
    /// for `BeginFrame`s, which go to the observer. Its shared images are
    /// counted with the rest of its process's.
    RegisterFrameSinkId(FrameSinkId, ChildProcessId, BeginFrameObserver),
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

/// A client's way to its `CompositorFrameSink` in Viz (a
/// `mojom::CompositorFrameSink` remote, which the browser's
/// `FrameSinkManager` binds to the client's `FrameSinkId`): the browser
/// makes it for the client's sink, and the client can't change which, so
/// it speaks for no other. A renderer in a process of its own names its
/// local root's sink ([`ToSink`]), which the browser's IO thread checks is
/// one it gave that renderer.
#[derive(Clone)]
pub struct CompositorFrameSinkSender(Way);

#[derive(Clone)]
enum Way {
    /// A client in the browser's process: the message is moved. `None`
    /// while held as a process-level template before [`for_sink`] binds it.
    Local {
        frame_sink_id: Option<FrameSinkId>,
        viz: crossbeam_channel::Sender<VizMsg>,
    },
    /// A renderer in a process of its own: the message is written to its
    /// channel in a [`ToSink`] envelope once [`for_sink`] binds a sink.
    Channel(ChannelLink, Option<FrameSinkId>),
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
/// local root to, checked against the renderer's `ViewSinks` allowlist on
/// the browser's IO thread.
#[derive(Debug, Clone, Serialize, Deserialize, MaxWireLen)]
pub struct ToSink {
    pub frame_sink_id: FrameSinkId,
    pub msg: CompositorFrameSinkMsg,
}

impl CompositorFrameSinkSender {
    /// For the browser: `frame_sink_id`'s way to Viz, at `viz`.
    pub fn new(frame_sink_id: FrameSinkId, viz: crossbeam_channel::Sender<VizMsg>) -> Self {
        Self(Way::Local {
            frame_sink_id: Some(frame_sink_id),
            viz,
        })
    }

    /// Process-level factory for a renderer in the browser's process:
    /// unbound until [`for_sink`](Self::for_sink) binds a local root's sink.
    pub fn local_factory(viz: crossbeam_channel::Sender<VizMsg>) -> Self {
        Self(Way::Local {
            frame_sink_id: None,
            viz,
        })
    }

    /// For a renderer in a process of its own, whose channel `link` is:
    /// unbound until [`for_sink`](Self::for_sink) binds a local root's sink.
    pub fn over(link: ChannelLink) -> Self {
        Self(Way::Channel(link, None))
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
        })
    }

    /// A region of the channel's to draw `len` bytes of pixels in, for a
    /// `CreateSharedImage` sent by this sender: the pixels cross without
    /// being copied. With none free it waits for one: the browser is
    /// asked for one more, up to what it gives a renderer, and past that
    /// it is Viz letting go of one. So a Viz that is behind slows whoever
    /// draws, and the pixels on their way to it are never more than the
    /// regions. Not on the channel's IO thread, which frees them.
    pub fn wait_region(&self, len: usize) -> Result<crate::SharedBufferWriter, NoRegion> {
        match &self.0 {
            Way::Local { .. } => Err(NoRegion::WithinAProcess),
            Way::Channel(link, _) => link.wait_region(len).ok_or(NoRegion::Gone),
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
            } => viz
                .send(VizMsg::FrameSink(*frame_sink_id, msg))
                .map_err(|_| SendError::Gone),
            Way::Channel(link, Some(frame_sink_id)) => {
                let to_sink = ToSink {
                    frame_sink_id: *frame_sink_id,
                    msg,
                };
                send_over(link, to_browser::FRAME_SINK, &to_sink)
            }
            Way::Local {
                frame_sink_id: None,
                ..
            }
            | Way::Channel(_, None) => Err(SendError::Gone),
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// The hand-written bounds of a frame and its parts are what a frame
    /// with every list at the most `check` lets it have, and every element
    /// at its longest, takes: each field is counted, and none twice. The
    /// literals name every field, so one added fails to build here till
    /// it is counted. A frame's passes but its root have no quads, so
    /// their lists' lengths take a byte each, not the most a frame's quads
    /// can make them.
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
                check_shared_image(size, bytes),
                Err(InvalidFrameSinkMsg::SharedImagePixels),
                "{size:?} {bytes}"
            );
        }
        assert_eq!(check_shared_image(Size::new(2, 2), 16), Ok(()));
        assert_eq!(
            check_shared_image(Size::new(256, 256), MAX_SHARED_IMAGE_BYTES),
            Ok(())
        );
        assert_eq!(
            check_shared_image(Size::new(1024, 64), MAX_SHARED_IMAGE_BYTES),
            Ok(()),
            "a tile's bytes, whatever its shape"
        );
    }

    /// A message checks what it carries: a frame, or nothing.
    #[test]
    fn a_message_is_checked_for_what_it_carries() {
        for fine in [
            CompositorFrameSinkMsg::SetNeedsBeginFrame(true),
            CompositorFrameSinkMsg::DidNotProduceFrame,
            CompositorFrameSinkMsg::DestroySharedImage {
                mailbox: Mailbox(1),
            },
        ] {
            assert_eq!(fine.check(false), Ok(()));
        }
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
}
