use std::borrow::Borrow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use base::SequenceNumber;
use base::numerics::{clamp_ceil, clamp_floor};
use compositor_paint::{ImageFilter, MAX_BLUR_SIGMA};
use gfx::{Color, PointF, RRectF, Rect, RectF, Size, SizeF, Transform, Vector2dF};
use protocol::gpu_raster::TilePart;
use protocol::input::{InputEvent, MouseButton};
use protocol::viz::{
    BlendMode, CompositorFrame, CompositorFrameMetadata, CompositorRenderPass, DrawQuad,
    FilterOperation, HitTestFlags, HitTestRegion, HitTestRegionList, LocalSurfaceId,
    MAX_ACTIVATION_DEADLINE_IN_FRAMES, MAX_ACTIVATION_DEPENDENCIES, MAX_HIT_TEST_REGIONS,
    MAX_RENDER_PASS_AREAS, MAX_VIDEO_STREAMS, Material, RenderPassId, ResourceFormat, ResourceId,
    SharedQuadState, SurfaceId, TransferableResource, VideoStreamId, pass_area,
};
use raster::PlaybackParams;

use crate::DocumentId;
use crate::gpu_raster::GpuRaster;
use crate::input_handler::{EventDisposition, InputOutcome};
use crate::overlay_scrollbar::{
    AxisGeometry, OverlayScrollbarController, SCROLLBAR_PAGE_RATIO,
    SCROLLBAR_THUMB_CORE_ACTIVE_COLOR, SCROLLBAR_THUMB_CORE_IDLE_COLOR, SCROLLBAR_THUMB_HALO_COLOR,
    SCROLLBAR_TRACK_COLOR, ScrollbarAxis, ScrollbarPart, ScrollerGeometry,
};
use crate::property_trees::{ClipSpace, DrawClips, ScrollHitTest};
use crate::proxy_impl::CompositorScrollDelta;
use crate::scroll_animator::{
    ScrollAnimator, SmoothScrollCommand, SmoothScrollOp, SmoothScrollTarget,
};
use crate::synced_scroll_offset::SyncedScrollOffset;
use crate::{
    ClipNodeId, EffectNode, EffectNodeId, ElementId, Layer, LayerProperties, LayerTreeFrameSink,
    LayerTreeSettings, PictureLayer, PresentedTexture, PropertyTrees, RenderSurfaceReason,
    ScrollNode, ScrollNodeId, ScrollOffsets, ScrollTreeNode, SurfaceLayer, SwapPromise, Texture,
    TextureLayer, TransformNodeId, VideoLayer,
};

/// Outcome of [`LayerTreeHostImpl::scroll_from`] or smooth scroll: whether any
/// scroller moved, how much delta (CSS px) remained unconsumed, and which
/// targets moved (`ElementId::VIEWPORT` for viewport).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ScrollResult {
    pub moved: bool,
    pub remaining: PointF,
    pub moved_targets: Vec<ElementId>,
}

/// Result of hit-testing a viewport CSS-px coordinate against overlay scrollbar
/// hot zones.
#[derive(Debug, Clone, Copy)]
struct ScrollbarHit {
    element: ElementId,
    geometry: AxisGeometry,
    part: ScrollbarPart,
    local_axis_pos: f32,
}

/// Everything the main thread hands over at commit
/// (`LayerTreeHost::FinishCommitOnImplThread`'s input).
pub(crate) struct CommitState {
    /// In paint order, the last on top.
    pub layers: Vec<Layer>,
    pub property_trees: PropertyTrees,
    /// The offsets of the containers in the scroll tree, CSS px; one
    /// missing is at 0, 0.
    pub scroll_offsets: ScrollOffsets,
    pub viewport_size: Size,
    pub viewport_intersection: Option<RectF>,
    pub device_scale_factor: f32,
    pub background_color: Color,
    pub gutter_color: Color,
    pub embed_epoch: u64,
    pub local_surface_id: LocalSurfaceId,
    /// Which document the layers show.
    pub document_id: DocumentId,
    /// The viewport's scroll offset, CSS px.
    pub root_scroll_offset: PointF,
    /// Where the document starts: the root scroll offset less this is the
    /// shown part's start in the document.
    pub root_scroll_origin: PointF,
    /// The viewport as a scroller; `None` until the main thread has laid
    /// a document out, and for hosts that don't scroll.
    pub viewport_scroll_node: Option<ScrollNode>,
    /// Whether the document root's inline direction is RTL (placing the
    /// viewport vertical overlay scrollbar on the left edge).
    pub viewport_is_rtl: bool,
    /// Low-priority 1-frame lookahead hints (`(image_id, next_frame_index)`)
    /// for visible active animated images.
    pub animated_next_frames: Vec<(u64, u32)>,
    /// Main-thread smooth-scroll start/retarget/cancel directives to apply
    /// once this commit's scroll tree is installed.
    pub smooth_scrolls: Vec<SmoothScrollCommand>,
    pub source_frame_number: u64,
    /// Kept until a frame shows this commit.
    pub swap_promises: Vec<SwapPromise>,
}

/// What changed since the last frame drawn (the damage cc tracks for a
/// frame's `damage_rect`).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Damage {
    None,
    /// In the document's physical pixels.
    Rect(RectF),
    /// All of the frame.
    Full,
}

impl Damage {
    fn add(self, other: Damage) -> Damage {
        match (self, other) {
            (Damage::Full, _) | (_, Damage::Full) => Damage::Full,
            (Damage::None, damage) | (damage, Damage::None) => damage,
            (Damage::Rect(a), Damage::Rect(b)) => Damage::Rect(a.union(&b)),
        }
    }
}

/// `cc::Tile`: one rectangle of a layer's scaled content.
#[derive(Clone)]
struct Tile {
    /// In the layer's content space, physical pixels: what it draws
    /// (`TilingData::TileBounds`).
    content_rect: RectF,
    /// What is rastered: its content rect and the border texels around it
    /// (`TileBoundsWithBorder`), its texture's.
    raster_rect: RectF,
    /// What it is drawn with, once rastered.
    draw_info: Option<TileDrawInfo>,
    /// True when rastered with `skip_uncached_images` during a fast scroll so
    /// non-image content appeared immediately; cleared and re-rastered once
    /// the skipped images finish decoding (`cc::CheckerImageTracker`).
    incomplete_images: bool,
    /// What it was before some of it changed, until it is rastered: if it is
    /// kept, only that is.
    invalidated: Option<Invalidated>,
}

impl Tile {
    /// One that is yet to be rastered.
    fn new((content_rect, raster_rect): (RectF, RectF)) -> Self {
        Self {
            content_rect,
            raster_rect,
            draw_info: None,
            incomplete_images: false,
            invalidated: None,
        }
    }

    /// It is rastered, or needn't be.
    fn is_now(&mut self, draw_info: TileDrawInfo) {
        self.draw_info = Some(draw_info);
        self.invalidated = None;
    }

    /// Whether it holds an image: its own, or what it was.
    fn holds_image(&self) -> bool {
        self.invalidated.is_some() || matches!(self.draw_info, Some(TileDrawInfo::Resource(..)))
    }

    /// What an image of it holds: all that it rasters, with its borders.
    fn image_held(&self) -> Held {
        Held {
            bytes: clamp_ceil::<u64>(self.raster_rect.width)
                .saturating_mul(clamp_ceil(self.raster_rect.height))
                .saturating_mul(4),
            images: 1,
        }
    }
}

/// A tile that the GPU process drew, and what of it changed since
/// (`cc::Tile::invalidated_id` and `invalidated_content_rect`).
#[derive(Clone)]
struct Invalidated {
    was: crate::ClientSharedImage,
    /// Around all that did, in the layer's content space.
    rect: RectF,
}

/// The sides of the part of a tile that is drawn are of so many texels, so that
/// textures of only a few sizes are made for them.
const PART_STEP: f64 = 64.0;

/// What of a tile, whose raster rect is `raster`, is drawn for `changed` of it to
/// be drawn, in the tile and in the layer's content space. `None`, if that is
/// more than half of it: the rest is copied, which isn't free either.
fn part_to_draw(raster: RectF, changed: RectF) -> Option<(Rect, RectF)> {
    let span = |changed: (f32, f32), raster: (f32, f32)| {
        let (origin, side) = (f64::from(raster.0), f64::from(raster.1));
        // What is drawn to an edge is a texel past it, where it is smoothed.
        let start = f64::from(changed.0) - origin - 1.0;
        let end = f64::from(changed.0) - origin + f64::from(changed.1) + 1.0;
        let start = ((start / PART_STEP).floor() * PART_STEP).max(0.0);
        let end = ((end / PART_STEP).ceil() * PART_STEP).min(side);
        (start, end - start)
    };
    let (x, width) = span((changed.x, changed.width), (raster.x, raster.width));
    let (y, height) = span((changed.y, changed.height), (raster.y, raster.height));
    if 2.0 * width * height > f64::from(raster.width) * f64::from(raster.height) {
        return None;
    }
    let part = Rect::new(
        clamp_floor(x),
        clamp_floor(y),
        clamp_ceil(width),
        clamp_ceil(height),
    );
    let of_content = part.to_f32().offset(raster.x, raster.y);
    // Past f32's integers it may not be where that is.
    let is_there = |at: f32, origin: f32, x: f64| f64::from(at) == f64::from(origin) + x;
    (is_there(of_content.x, raster.x, x) && is_there(of_content.y, raster.y, y))
        .then_some((part, of_content))
}

/// What tiles hold (`cc::TileManager::MemoryUsage`): the bytes of their
/// pixels, and the shared images those are, a tile one. Viz counts both of
/// a process's, and takes no more than twice what its compositor keeps.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Held {
    pub(crate) bytes: u64,
    pub(crate) images: usize,
}

impl Held {
    /// Both together: saturating, as what tiles keep never gets near the
    /// types' most.
    pub(crate) fn plus(self, other: Self) -> Self {
        Self {
            bytes: self.bytes.saturating_add(other.bytes),
            images: self.images.saturating_add(other.images),
        }
    }

    /// What is left of `self` without `other`: none, past it.
    pub(crate) fn minus(self, other: Self) -> Self {
        Self {
            bytes: self.bytes.saturating_sub(other.bytes),
            images: self.images.saturating_sub(other.images),
        }
    }

    /// Whether `self` and `more` together are within `limit`, both of it.
    fn fits(self, more: Self, limit: Self) -> bool {
        self.bytes
            .checked_add(more.bytes)
            .is_some_and(|bytes| bytes <= limit.bytes)
            && self
                .images
                .checked_add(more.images)
                .is_some_and(|images| images <= limit.images)
    }
}

/// What a local root's tiles hold, as its last tile preparation left them
/// (`cc::TileManager`'s memory usage, split as its two limits are): those
/// touching the visible rect, and those prepainted around it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TileMemory {
    pub(crate) visible: Held,
    pub(crate) prepaint: Held,
}

impl TileMemory {
    pub(crate) fn total(self) -> Held {
        self.visible.plus(self.prepaint)
    }

    /// Both together.
    pub(crate) fn plus(self, other: Self) -> Self {
        Self {
            visible: self.visible.plus(other.visible),
            prepaint: self.prepaint.plus(other.prepaint),
        }
    }

    /// What is left of `self` without `other`, which is part of it.
    pub(crate) fn minus(self, other: Self) -> Self {
        Self {
            visible: self.visible.minus(other.visible),
            prepaint: self.prepaint.minus(other.prepaint),
        }
    }
}

/// What one tile preparation may hold (`cc::GlobalStateThatImpactsTile
/// Priority`'s hard and soft limits): its visible tiles up to `visible`,
/// and all of its tiles up to `total`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TileMemoryLimits {
    visible: Held,
    total: Held,
}

/// What one `prepare_tiles` did: counts of tiles, each in memory, so
/// adding to them saturates as it never gets to.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TilesPrepared {
    pub(crate) rastered: usize,
    /// Of those rastered, of one color: no pixels kept.
    pub(crate) solid: usize,
    /// Not rastered: of one color, as their ops tell (none draws in them,
    /// or an opaque fill covers them).
    pub(crate) skipped: usize,
    pub(crate) kept: usize,
    /// Left out for the tile memory: let go, or not rastered.
    pub(crate) over_budget: usize,
    /// Of those rastered, what a renderer that fills on the GPU could have
    /// drawn.
    pub(crate) gpu: usize,
    /// Of those rastered, those that the GPU process draws.
    pub(crate) on_gpu: usize,
    /// Of those rastered, those that only a part is drawn of.
    pub(crate) parts: usize,
}

impl TilesPrepared {
    fn count(&mut self, cpu_only: bool) {
        if !cpu_only {
            self.gpu = self.gpu.saturating_add(1);
        }
    }
}

/// `cc::TileDrawInfo`: a tile's raster, or the one color it came out as.
/// Raster is checked rather than predicted (cc's `SolidColorAnalyzer`
/// looks at the paint ops before rastering), but for a tile no op draws in,
/// which is the color its layer is cleared to: a tile of one opaque color,
/// or nothing at all, keeps no pixels, here or in Viz.
#[derive(Clone)]
enum TileDrawInfo {
    /// With the shared image it names: held while the tile is, and
    /// destroyed with its last holder.
    Resource(TransferableResource, crate::ClientSharedImage),
    /// Drawn as a `SolidColor` quad; not at all if transparent.
    SolidColor(Color),
    /// Visible, but past the tile memory (cc's `OOM_MODE`): drawn in its
    /// layer's background color (not at all if the layer isn't opaque),
    /// and rastered once the memory fits it.
    OutOfMemory(Color),
}

impl TileDrawInfo {
    /// What `pixels` (RGBA, premultiplied) come to: one opaque color, or
    /// transparent everywhere, as a color; anything else, `None`. A
    /// translucent color isn't one: unpremultiplied, it might not draw
    /// back the same.
    fn solid_color(pixels: &[u8]) -> Option<Color> {
        let (first, rest) = pixels.split_first_chunk::<4>()?;
        let (rest, _) = rest.as_chunks::<4>();
        if !rest.iter().all(|pixel| pixel == first) {
            return None;
        }
        let [r, g, b, a] = *first;
        match a {
            255 => Some(Color::rgba(r, g, b, a)),
            0 => Some(Color::TRANSPARENT),
            _ => None,
        }
    }
}

/// The texels each tile has past its bounds on each side, its
/// neighbors' (cc's `PictureLayerTiling::kBorderTexels`): what a bilinear
/// sample at a tile's edge reads, so the tiles of a layer turned or
/// scaled meet without a seam.
const BORDER_TEXELS: f64 = 1.0;

/// How many tiles are prepainted at once where the GPU process draws them.
const GPU_PREPAINT_TILES: usize = 2;

/// `rect` scaled by `scale` along each axis.
fn scale_rect(rect: RectF, scale: Vector2dF) -> RectF {
    RectF::new(
        rect.x * scale.x,
        rect.y * scale.y,
        rect.width * scale.x,
        rect.height * scale.y,
    )
}

/// `rect` mapped by `t`: moved exactly, its size kept, where `t` only
/// moves (as most layers' do); else its bounds mapped.
fn map_rect(t: &Transform, rect: RectF) -> RectF {
    match t.as_translation() {
        Some(by) => rect.offset(by.x, by.y),
        None => t.map_rect(rect),
    }
}

/// `cc::PictureLayerTiling` at a single scale, over `cc::TilingData`: the
/// layer's content cut into a grid of tiles, of which only those near the
/// viewport exist (`prepare_tiles` makes them, and drops the others), so a
/// layer of any size costs only what is near. Each tile's texture is of
/// `tile_size`, its bounds and [`BORDER_TEXELS`] on each side
/// within the content (a layer as small as a tile has one tile, of no
/// border). The grid is worked out in whole numbers: a content size past
/// f32's integers, where adding a tile's width no longer moves on, still
/// has a last tile.
#[derive(Clone)]
struct PictureLayerTiling {
    /// Along each axis.
    contents_scale: Vector2dF,
    /// The content's size, physical pixels, rounded up.
    content_size: (f64, f64),
    /// Whoever draws the tiles tells it ([`cut_into`](Self::cut_into)).
    tile_size: Size,
    /// It is the GPU process.
    on_gpu: bool,
    /// The tiles there are, by row and column: in row order, as drawn.
    tiles: BTreeMap<(u64, u64), Tile>,
}

impl PictureLayerTiling {
    fn new(content_size: SizeF, contents_scale: Vector2dF, tile_size: Size) -> Self {
        let size = |v: f32| f64::from(v).ceil().max(0.0);
        Self {
            contents_scale,
            content_size: (size(content_size.width), size(content_size.height)),
            tile_size,
            on_gpu: false,
            tiles: BTreeMap::new(),
        }
    }

    /// Its tiles are of `tile_size` from now on, drawn by the GPU process if
    /// `on_gpu`: whether some of another size, or drawn by another, went.
    fn cut_into(&mut self, tile_size: Size, on_gpu: bool) -> bool {
        if (self.tile_size, self.on_gpu) == (tile_size, on_gpu) {
            return false;
        }
        (self.tile_size, self.on_gpu) = (tile_size, on_gpu);
        !std::mem::take(&mut self.tiles).is_empty()
    }

    /// How far apart the tiles start along an axis they are `side` long on: a
    /// texture less its two borders (`TilingData`'s inner size), a texel at
    /// least.
    fn inner(side: u32) -> f64 {
        (f64::from(side) - 2.0 * BORDER_TEXELS).max(1.0)
    }

    /// How many tiles, `side` long, there are along an axis of `size`
    /// (`TilingData::ComputeNumTiles`): those past the first take the
    /// texels the first's texture doesn't, an inner size each.
    fn tile_count(side: u32, size: f64) -> f64 {
        if size <= 0.0 {
            return 0.0;
        }
        (1.0 + ((size - 1.0 - 2.0 * BORDER_TEXELS) / Self::inner(side)).floor()).max(1.0)
    }

    /// Where tile `index`, `side` long, starts and ends along an axis of
    /// `size`, without its borders (`TilingData::TileBounds`): the first
    /// from 0, the last to the end.
    fn bounds(side: u32, index: f64, size: f64) -> (f64, f64) {
        let inner = Self::inner(side);
        let count = Self::tile_count(side, size);
        let start = if index == 0.0 {
            0.0
        } else {
            index * inner + BORDER_TEXELS
        };
        let end = if index + 1.0 >= count {
            size
        } else {
            (index + 1.0) * inner + BORDER_TEXELS
        };
        (start, end)
    }

    /// The tile at `row`, `column`: its bounds and its raster rect (the
    /// bounds and the border texels within the content), in the layer's
    /// content space.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "worked out in f64, the rects are f32s': the nearest ones are wanted"
    )]
    #[expect(
        clippy::cast_precision_loss,
        reason = "a tile's index, as f64 for the arithmetic: no tiling has 2^53 of them"
    )]
    fn tile_rects(&self, (row, column): (u64, u64)) -> (RectF, RectF) {
        let (width, height) = self.content_size;
        let (x0, x1) = Self::bounds(self.tile_size.width, column as f64, width);
        let (y0, y1) = Self::bounds(self.tile_size.height, row as f64, height);
        let rect = |x0: f64, y0: f64, x1: f64, y1: f64| {
            RectF::new(x0 as f32, y0 as f32, (x1 - x0) as f32, (y1 - y0) as f32)
        };
        let border = BORDER_TEXELS;
        (
            rect(x0, y0, x1, y1),
            rect(
                (x0 - border).max(0.0),
                (y0 - border).max(0.0),
                (x1 + border).min(width),
                (y1 + border).min(height),
            ),
        )
    }

    /// The rows and columns of the tiles whose bounds `rect` (the layer's
    /// content space) touches, half-open
    /// (`TilingData::TileXIndexFromSrcCoord`).
    fn tiles_in(&self, rect: RectF) -> (std::ops::Range<u64>, std::ops::Range<u64>) {
        let (width, height) = self.content_size;
        let span = |side: u32, start: f32, length: f32, size: f64| {
            let inner = Self::inner(side);
            let (start, end) = (f64::from(start), f64::from(start) + f64::from(length));
            let (start, end) = (start.max(0.0), end.min(size));
            if end <= start {
                return 0..0;
            }
            let last = (Self::tile_count(side, size) - 1.0).max(0.0);
            // The tile `start` is in, and the last that starts before
            // `end`.
            let first = ((start - BORDER_TEXELS) / inner).floor().clamp(0.0, last);
            let past = ((end - BORDER_TEXELS) / inner)
                .ceil()
                .clamp(1.0, last + 1.0);
            clamp_floor::<u64>(first)..clamp_floor::<u64>(past)
        };
        (
            span(self.tile_size.height, rect.y, rect.height, height),
            span(self.tile_size.width, rect.x, rect.width, width),
        )
    }

    /// A tiling for `content_size` that keeps the tiles of `self` (a layer
    /// at the same scale, with another recording) that are where they were
    /// and whose rastered texels, borders and all, `invalidation` (the
    /// layer's space, CSS px) doesn't touch (cc's `PictureLayerTiling`
    /// taking over the active tree's tiles but the invalidated ones). A
    /// tile at the edge that grew or shrank is rastered again. Of one that
    /// the GPU process drew, what it was is kept, for only what is touched to
    /// be drawn again.
    fn keeping(&self, content_size: SizeF, invalidation: &[RectF]) -> Self {
        let scale = self.contents_scale;
        let invalidated: Vec<RectF> = invalidation
            .iter()
            .map(|rect| scale_rect(*rect, scale))
            .collect();
        let mut tiling = Self::new(content_size, scale, self.tile_size);
        tiling.on_gpu = self.on_gpu;
        for (&index, tile) in &self.tiles {
            let rects = tiling.tile_rects(index);
            if (tile.content_rect, tile.raster_rect) != rects || tile.incomplete_images {
                continue;
            }
            let invalid = invalidated.iter().map(|rect| rect.intersect(&rects.1));
            let invalid = invalid.fold(RectF::default(), |all, rect| all.union(&rect));
            if invalid.is_empty() {
                tiling.tiles.insert(index, tile.clone());
                continue;
            }
            let (was, rect) = match (&tile.draw_info, &tile.invalidated) {
                (Some(TileDrawInfo::Resource(_, image)), _) if self.on_gpu => (image, invalid),
                (_, Some(Invalidated { was, rect })) => (was, rect.union(&invalid)),
                _ => continue,
            };
            let was = was.clone();
            let mut tile = Tile::new(rects);
            tile.invalidated = Some(Invalidated { was, rect });
            tiling.tiles.insert(index, tile);
        }
        tiling
    }
}

/// `cc::PictureLayerImpl`.
struct PictureLayerImpl {
    layer: PictureLayer,
    tiling: PictureLayerTiling,
}

impl PictureLayerImpl {
    /// What its tiles are rastered onto: its background color if it is
    /// opaque, else nothing.
    fn clear_color(&self) -> Color {
        if self.layer.contents_opaque {
            self.layer.background_color
        } else {
            Color::TRANSPARENT
        }
    }

    /// Whether `layer`'s tiles would come out the same as this one's: the
    /// same recording (the same `Arc`, as paint hands out a new display list
    /// whenever anything in it changes), size, scale and tile clearing.
    fn rasters_like(&self, layer: &PictureLayer, contents_scale: Vector2dF) -> bool {
        Arc::ptr_eq(&self.layer.display_list, &layer.display_list)
            && self.layer.bounds == layer.bounds
            && self.clears_like(layer, contents_scale)
    }

    /// Whether `layer`'s tiles are rastered at the same scale onto the same
    /// clear color as this one's: those its invalidation doesn't touch come
    /// out the same.
    fn clears_like(&self, layer: &PictureLayer, contents_scale: Vector2dF) -> bool {
        self.tiling.contents_scale == contents_scale
            && self.layer.contents_opaque == layer.contents_opaque
            && self.layer.background_color == layer.background_color
    }
}

/// `cc::LayerImpl`'s kinds.
enum LayerImpl {
    Picture(PictureLayerImpl),
    Surface(SurfaceLayer),
    Texture(TextureLayerImpl),
    Video(VideoLayer),
}

/// `cc::TextureLayerImpl`.
struct TextureLayerImpl {
    layer: TextureLayer,
    /// What the frames name the layer's image by, if it shows one.
    resource: Option<TransferableResource>,
}

impl LayerImpl {
    fn id(&self) -> crate::LayerId {
        match self {
            Self::Picture(layer) => layer.layer.id,
            Self::Surface(layer) => layer.id,
            Self::Texture(layer) => layer.layer.id,
            Self::Video(layer) => layer.id,
        }
    }

    fn bounds(&self) -> SizeF {
        match self {
            Self::Picture(layer) => layer.layer.bounds,
            Self::Surface(layer) => layer.bounds,
            Self::Texture(layer) => layer.layer.bounds,
            Self::Video(layer) => layer.bounds,
        }
    }

    fn properties(&self) -> LayerProperties {
        match self {
            Self::Picture(layer) => layer.layer.properties,
            Self::Surface(layer) => layer.properties,
            Self::Texture(layer) => layer.layer.properties,
            Self::Video(layer) => layer.properties,
        }
    }

    /// Its content's physical pixels per CSS px along each axis: its
    /// tiles', or a surface's, a texture's or a video's, at the device's.
    fn contents_scale(&self, device_scale_factor: f32) -> Vector2dF {
        match self {
            Self::Picture(layer) => layer.tiling.contents_scale,
            Self::Surface(_) | Self::Texture(_) | Self::Video(_) => {
                Vector2dF::new(device_scale_factor, device_scale_factor)
            }
        }
    }
}

/// `cc::LayerTreeImpl`: the pending tree a commit builds, or the active tree
/// frames are drawn from.
struct LayerTreeImpl {
    /// In paint order, the last on top.
    layers: Vec<LayerImpl>,
    property_trees: PropertyTrees,
    viewport_size: Size,
    viewport_intersection: Option<RectF>,
    device_scale_factor: f32,
    background_color: Color,
    gutter_color: Color,
    embed_epoch: u64,
    local_surface_id: LocalSurfaceId,
    document_id: DocumentId,
    viewport_scroll_node: Option<ScrollNode>,
    viewport_is_rtl: bool,
    root_scroll_origin: PointF,
    source_frame_number: u64,
}

impl LayerTreeImpl {
    fn has_videos(&self) -> bool {
        let is_video = |layer: &LayerImpl| matches!(layer, LayerImpl::Video(_));
        self.layers.iter().any(is_video)
    }

    /// Whether it has canvases that the GPU process draws.
    fn has_canvases(&self) -> bool {
        self.layers.iter().any(|layer| match layer {
            LayerImpl::Texture(TextureLayerImpl { layer, .. }) => {
                matches!(layer.texture, Some(Texture::Image { .. }))
            }
            _ => false,
        })
    }

    /// The canvases it has that are shown past the page.
    fn presented(&self) -> impl Iterator<Item = &PresentedTexture> {
        self.layers.iter().filter_map(|layer| match layer {
            LayerImpl::Texture(TextureLayerImpl { layer, .. }) => match &layer.texture {
                Some(Texture::Presented(presented)) => Some(presented),
                _ => None,
            },
            _ => None,
        })
    }
}

/// Process-wide tile raster worker pool (`cc::CategorizedWorkerPool`),
/// shared by all `LayerTreeHostImpl` instances in a renderer process. Built
/// lazily the first time a frame has more than one tile to raster and
/// `num_threads > 1`.
pub struct RasterPool {
    num_threads: usize,
    pool: OnceLock<Option<rayon::ThreadPool>>,
}

impl RasterPool {
    /// Creates a lazy pool configured for `num_threads` workers. Values
    /// `<= 1` raster inline on the compositor thread without spawning workers.
    pub fn new(num_threads: usize) -> Self {
        Self {
            num_threads,
            pool: OnceLock::new(),
        }
    }

    /// The configured worker count.
    pub fn num_threads(&self) -> usize {
        self.num_threads
    }

    /// Whether the underlying worker pool has been initialized (for tests).
    pub fn is_initialized(&self) -> bool {
        self.pool.get().is_some()
    }

    pub(crate) fn get_or_init(&self) -> Option<&rayon::ThreadPool> {
        if self.num_threads <= 1 {
            return None;
        }
        self.pool
            .get_or_init(|| {
                #[expect(
                    clippy::arithmetic_side_effects,
                    reason = "a thread's index, below the number of threads asked for"
                )]
                let built = rayon::ThreadPoolBuilder::new()
                    .num_threads(self.num_threads)
                    .thread_name(|i| format!("CompositorTileWorker{}", i + 1))
                    .build();
                match built {
                    Ok(pool) => Some(pool),
                    Err(e) => {
                        tracing::warn!("no raster threads, rastering on the compositor's: {e}");
                        None
                    }
                }
            })
            .as_ref()
    }
}

/// `cc::LayerTreeHostImpl`: the impl-side half. Owns tiles and resources and
/// produces compositor frames.
pub struct LayerTreeHostImpl {
    settings: LayerTreeSettings,
    frame_sink: Box<dyn LayerTreeFrameSink>,
    /// The last commit, until its tiles are rastered and it is activated.
    /// Raster runs inline, so activation follows in the same task.
    pending_tree: Option<LayerTreeImpl>,
    active_tree: Option<LayerTreeImpl>,
    /// The promises of every commit activated since the last draw: the
    /// next frame shows them all.
    swap_promises: Vec<SwapPromise>,
    /// The document of the last frame submitted: what the user sees.
    drawn_document: Option<DocumentId>,
    /// The commit (its source frame number) of the last frame submitted.
    drawn_commit: Option<u64>,
    /// The canvases that the frame submitted last has past the page: Viz draws it again till
    /// it has another, so what they show is to be there.
    presented: Vec<PresentedTexture>,
    /// The videos the last frame submitted has; none while it is hidden.
    videos_on_screen: HashSet<VideoStreamId>,
    /// The viewport's scroll offset: the main thread's, and what the impl
    /// side scrolled since. Scrolling here needs no commit, and the tiles
    /// stay.
    scroll: SyncedScrollOffset,
    /// The same for each container in the scroll tree, by element.
    container_scrolls: HashMap<ElementId, SyncedScrollOffset>,
    /// Smooth scroll curves, wheel-gesture `scrollend` tracking, and completed
    /// `scrollend` targets for the active document.
    animator: ScrollAnimator,
    /// Compositor-native overlay scrollbar visibility, fade-out, hover, and
    /// active thumb drag state.
    overlay_scrollbars: OverlayScrollbarController,
    /// The viewport's offset, in physical pixels, and the containers', the
    /// tiles were last prepared for: a scroll since may need others.
    tiles_prepared_for: Option<(PointF, ScrollOffsets)>,
    /// What the last `prepare_tiles` did: tiles rastered (of which of one
    /// color), and kept from before.
    tiles_prepared: TilesPrepared,
    /// Whether offscreen prepaint tiles inside the active tree's interest rect
    /// remain unrastered after a visible-only or chunked prepaint pass.
    needs_prepaint: bool,
    /// What its tiles hold, as the last `prepare_tiles` left them.
    tile_memory: TileMemory,
    /// What the other local roots of its process hold: the tile memory
    /// limit is the process's, and `CompositorRunner` tells each what the
    /// others took. Its visible tiles get what the others' visible ones
    /// leave, its prepaint what all of theirs do.
    others_tile_memory: TileMemory,
    /// `LayerTreeHostImpl::SetVisible`: hidden, it holds no tiles (cc's
    /// limit of nothing for a compositor not visible).
    visible: bool,
    /// What commits changed since the last frame drawn.
    damage: Damage,
    /// Where the viewport (physical pixels) and the containers were in the
    /// last frame drawn: moved since, all of the next is damaged.
    drawn_at: Option<(PointF, ScrollOffsets)>,
    /// From 1, never handed out twice: Viz keys what it uploaded by it.
    resource_ids: SequenceNumber<u64>,
    /// From 1, in order: what the browser and headless compare.
    frame_tokens: SequenceNumber<u64>,
    /// This compositor's own: no other renderer shares it. Wrapped in one `Arc`
    /// per `LayerTreeHostImpl` (off the hot path) so background image decode
    /// workers in `ImageDecodePool` can populate decoded frames directly.
    raster_cache: Arc<raster::RasterCache>,
    /// Shared tile raster worker pool (`cc::CategorizedWorkerPool`), made
    /// the first time there are tiles for more than one worker.
    raster_pool: Arc<RasterPool>,
    /// Shared lazy off-compositor image decode worker pool.
    image_decode_pool: Arc<crate::ImageDecodePool>,
}

/// A tile to raster: which, how, and with which of its list's ops. With
/// `expect`, it is of one color already, as its ops told; a debug build
/// rasters it to check.
pub(crate) struct RasterJob {
    pub(crate) layer: usize,
    pub(crate) tile: (u64, u64),
    pub(crate) list: Arc<compositor_paint::DisplayItemList>,
    pub(crate) params: PlaybackParams,
    pub(crate) ops: Vec<usize>,
    pub(crate) expect: Option<Color>,
    /// What `params` rasters is a part of the tile.
    pub(crate) part: Option<PartOfTile>,
}

/// A part of a tile, which the GPU process draws over what the tile was.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PartOfTile {
    pub(crate) part: TilePart,
    /// The whole tile's.
    pub(crate) tile_size: Size,
}

/// What a tile came out as: of one color, or its pixels, made a shared
/// image (and not kept) by the thread that rastered it, or by the GPU process.
pub(crate) enum Rastered {
    Solid {
        color: Color,
        cpu_only: bool,
        skipped: Vec<raster::ImageDecodeRequest>,
    },
    Pixels {
        size: Size,
        image: crate::ClientSharedImage,
        cpu_only: bool,
        skipped: Vec<raster::ImageDecodeRequest>,
    },
    /// Not rastered: the channel to Viz is over (the renderer is ending),
    /// and there is nowhere to draw the pixels or to send them.
    Gone,
}

/// A tile that the CPU drew for the GPU process to have.
pub(crate) struct DrawnHere {
    pub(crate) pixels: raster::TilePixels,
    /// As the job's.
    pub(crate) part: Option<PartOfTile>,
    pub(crate) cpu_only: bool,
    pub(crate) skipped: Vec<raster::ImageDecodeRequest>,
}

/// Images of frames that were asked for: a tile that has yet to have one asks
/// no more.
type AskedFor = std::collections::HashSet<(u64, u32)>;

/// What each of some tiles came out as and whether it has yet to have some of
/// its images, and those of all of them.
type RasteredOrAsked = (Vec<(Rastered, bool)>, Vec<raster::ImageDecodeRequest>);

/// Draws a local root's tiles (`cc::RasterBufferProvider`): the GPU process
/// what it can of them, if it does, and else the CPU.
struct TileRasterer<'a> {
    sink: Option<protocol::viz::FrameSinkId>,
    images: &'a Arc<crate::SharedImages>,
    cache: &'a raster::RasterCache,
    pool: &'a RasterPool,
    /// Counts those that the GPU process draws.
    tiles: &'a mut usize,
}

impl TileRasterer<'_> {
    /// `jobs` drawn as `options` say. An image that is missing is asked for
    /// once: a tile whose missing ones were all in `asked` before is drawn with
    /// them now (the cache may have let go of them since). `None` as
    /// [`raster`](Self::raster).
    fn raster_or_ask(
        mut self,
        gpu: &mut GpuRaster,
        jobs: &[RasterJob],
        options: raster::PlaybackOptions,
        asked: Option<&AskedFor>,
    ) -> Option<RasteredOrAsked> {
        let rastered = self.raster(gpu, jobs, options)?;
        let mut rastered: Vec<_> = rastered.into_iter().map(|one| (one, false)).collect();
        let mut requests: Vec<raster::ImageDecodeRequest> = Vec::new();
        let Some(asked) = asked else {
            return Some((rastered, requests));
        };
        let mut index_by_key: HashMap<(u64, u32), usize> = HashMap::new();
        let mut again = Vec::new();
        for (index, (result, incomplete)) in rastered.iter_mut().enumerate() {
            let skipped = match result {
                Rastered::Solid { skipped, .. } | Rastered::Pixels { skipped, .. } => skipped,
                Rastered::Gone => continue,
            };
            if skipped.is_empty() {
                continue;
            }
            let is_new = |request: &&raster::ImageDecodeRequest| {
                !asked.contains(&(request.image.id, request.image.frame_index))
            };
            let new: Vec<_> = skipped.iter().filter(is_new).cloned().collect();
            if new.is_empty() {
                again.push(index);
            } else {
                *incomplete = true;
                merge_decode_requests(&mut requests, &mut index_by_key, new);
            }
        }
        if !again.is_empty() {
            let jobs: Vec<_> = again.iter().map(|&index| &jobs[index]).collect();
            // They are counted already.
            let mut counted = 0;
            let mut rasterer = TileRasterer {
                tiles: &mut counted,
                ..self
            };
            let whole = rasterer.raster(gpu, &jobs, raster::PlaybackOptions::default())?;
            for (index, one) in again.into_iter().zip(whole) {
                rastered[index].0 = one;
            }
        }
        Some((rastered, requests))
    }

    /// What each of `jobs` came out as. `None` once the GPU process, which
    /// drew them, draws no more: they aren't of the size that the CPU's are.
    fn raster<J: Borrow<RasterJob> + Sync>(
        &mut self,
        gpu: &mut GpuRaster,
        jobs: &[J],
        options: raster::PlaybackOptions,
    ) -> Option<Vec<Rastered>> {
        if !gpu.draws_for(self.sink) {
            // Done with each where it was rastered: its pixels go to the GPU
            // right away, not all of a frame's at once on this thread.
            return Some(self.on_pool(jobs, |job| self.raster_here(job.borrow(), options)));
        }
        let mut rastered = gpu.raster(self.sink, self.images, self.cache, jobs, options);
        let is_left = |(index, one): (usize, &Option<Rastered>)| one.is_none().then_some(index);
        let left: Vec<usize> = rastered.iter().enumerate().filter_map(is_left).collect();
        *self.tiles = jobs.len().saturating_sub(left.len());
        // The CPU's pixels are the GPU process's to draw too: as many are kept
        // here as are drawn at once.
        for left in left.chunks(self.pool.num_threads().max(1)) {
            let drawn = self.on_pool(left, |&index| self.draw_here(jobs[index].borrow(), options));
            let drawn = left.iter().copied().zip(drawn).collect();
            gpu.raster_pixels(self.sink, self.images, drawn, &mut rastered);
        }
        if !gpu.draws_for(self.sink) {
            return None;
        }
        let all = rastered.into_iter();
        Some(
            all.map(|one| one.expect("drawn there or here, while it draws"))
                .collect(),
        )
    }

    /// Does `work` for each of `items`: on the pool's threads, if there are
    /// some for more than one.
    fn on_pool<T: Sync, R: Send>(
        &self,
        items: &[T],
        work: impl Fn(&T) -> R + Send + Sync,
    ) -> Vec<R> {
        match (items.len() > 1).then(|| self.pool.get_or_init()).flatten() {
            Some(pool) => {
                use rayon::prelude::*;
                pool.install(|| items.par_iter().map(work).collect())
            }
            None => items.iter().map(work).collect(),
        }
    }

    /// Into a buffer of the pool, which goes to Viz as it is: the pixels aren't
    /// copied here.
    fn raster_here(&self, job: &RasterJob, options: raster::PlaybackOptions) -> Rastered {
        let size = raster::playback_size(&job.params);
        let len = size
            .checked_byte_size()
            .expect("a tile's pixels fit a usize");
        debug_assert!(
            len <= protocol::viz::MAX_SHARED_IMAGE_BYTES,
            "a tile Viz takes from a renderer process"
        );
        // From a process apart from Viz's, waits for a region while none is
        // free.
        let Some(mut buffer) = self.images.take_buffer(len) else {
            return Rastered::Gone;
        };
        let (cpu_only, skipped) = self.play(job, options, buffer.pixels_mut());
        if let Some(color) = scan(buffer.pixels()) {
            self.images.recycle(buffer);
            return Rastered::Solid {
                color,
                cpu_only,
                skipped,
            };
        }
        let _upload = trace_event::trace_event!("TileManager::UploadTile");
        let image = self.images.create(size, buffer);
        Rastered::Pixels {
            size,
            image,
            cpu_only,
            skipped,
        }
    }

    /// For the GPU process to be sent with its next batch.
    fn draw_here(&self, job: &RasterJob, options: raster::PlaybackOptions) -> DrawnHere {
        let size = raster::playback_size(&job.params);
        let pixels = raster::TilePixels::new(size);
        let mut pixels = pixels.expect("a tile is no larger than a texture may be");
        let (cpu_only, skipped) = self.play(job, options, pixels.bytes_mut());
        DrawnHere {
            pixels,
            part: job.part,
            cpu_only,
            skipped,
        }
    }

    fn play(
        &self,
        job: &RasterJob,
        options: raster::PlaybackOptions,
        pixels: &mut [u8],
    ) -> (bool, Vec<raster::ImageDecodeRequest>) {
        let RasterJob {
            list, ops, params, ..
        } = job;
        let played = raster::playback_into_slice_with_options(
            list, ops, params, self.cache, pixels, options,
        );
        (played.cpu_only, played.skipped_images)
    }
}

/// The one color that `pixels` are, if they are.
pub(crate) fn scan(pixels: &[u8]) -> Option<Color> {
    let _scan = trace_event::trace_event!("TileManager::ScanTile");
    TileDrawInfo::solid_color(pixels)
}

impl LayerTreeHostImpl {
    pub(crate) fn new(
        settings: LayerTreeSettings,
        frame_sink: Box<dyn LayerTreeFrameSink>,
    ) -> Self {
        let raster_pool = settings
            .raster_pool
            .clone()
            .unwrap_or_else(|| Arc::new(RasterPool::new(settings.num_raster_threads)));
        let image_decode_pool = settings.image_decode_pool.clone().unwrap_or_else(|| {
            Arc::new(crate::ImageDecodePool::new(
                settings.num_image_decode_threads,
            ))
        });
        Self {
            settings,
            frame_sink,
            pending_tree: None,
            active_tree: None,
            swap_promises: Vec::new(),
            drawn_document: None,
            drawn_commit: None,
            presented: Vec::new(),
            videos_on_screen: HashSet::new(),
            scroll: SyncedScrollOffset::default(),
            container_scrolls: HashMap::new(),
            animator: ScrollAnimator::default(),
            overlay_scrollbars: OverlayScrollbarController::default(),
            tiles_prepared_for: None,
            tiles_prepared: TilesPrepared::default(),
            needs_prepaint: false,
            tile_memory: TileMemory::default(),
            others_tile_memory: TileMemory::default(),
            visible: true,
            damage: Damage::None,
            drawn_at: None,
            resource_ids: SequenceNumber::starting_at(1),
            frame_tokens: SequenceNumber::starting_at(1),
            raster_cache: Arc::new(raster::RasterCache::default()),
            raster_pool,
            image_decode_pool,
        }
    }

    /// Shared handle to this local root's [`raster::RasterCache`] for
    /// background decode workers.
    pub(crate) fn raster_cache(&self) -> Arc<raster::RasterCache> {
        Arc::clone(&self.raster_cache)
    }

    /// Shared handle to the process-wide [`crate::ImageDecodePool`].
    pub(crate) fn image_decode_pool(&self) -> Arc<crate::ImageDecodePool> {
        Arc::clone(&self.image_decode_pool)
    }

    /// Builds the pending tree from a commit. Each layer keeps the tiles its
    /// last commit's (the same id) has when they would come out the same:
    /// all of them with the same display list (a commit that only moved the
    /// viewport, or scrolled a container that is a layer, rasters nothing),
    /// else those its invalidation doesn't touch. Another document's layer
    /// keeps nothing.
    pub(crate) fn commit(&mut self, state: CommitState) {
        self.commit_at(state, Instant::now());
    }

    /// Deterministic counterpart to [`Self::commit`] taking an explicit `now`
    /// timestamp for smooth-scroll curve start times.
    pub(crate) fn commit_at(&mut self, mut state: CommitState, now: Instant) {
        let _span = trace_event::trace_event!("LayerTreeHostImpl::commit");
        let smooth_scrolls = std::mem::take(&mut state.smooth_scrolls);
        let scale = state.device_scale_factor;
        let previous = self.pending_tree.as_ref().or(self.active_tree.as_ref());
        let previous_document = previous.map(|tree| tree.document_id);
        let same_document = previous_document == Some(state.document_id);
        // As the CPU draws them, till they are prepared: there are none.
        let tile_size = self.settings.tile_size(false);
        let mut dropped_incomplete = false;
        let layers: Vec<LayerImpl> = std::mem::take(&mut state.layers)
            .into_iter()
            .map(|layer| {
                let last = previous
                    .filter(|_| same_document)
                    .and_then(|tree| tree.layers.iter().find(|l| l.id() == layer.id()));
                match layer {
                    Layer::Picture(layer) => {
                        let contents_scale = ideal_contents_scale(
                            &state.property_trees,
                            &layer.properties,
                            layer.bounds,
                            scale,
                        );
                        let size = SizeF::new(
                            layer.bounds.width * contents_scale.x,
                            layer.bounds.height * contents_scale.y,
                        );
                        let last = match last {
                            Some(LayerImpl::Picture(last)) => Some(last),
                            _ => None,
                        };
                        let tiling = match (last, &layer.invalidation) {
                            (Some(last), _) if last.rasters_like(&layer, contents_scale) => {
                                let mut tiling = last.tiling.clone();
                                let before = tiling.tiles.len();
                                tiling.tiles.retain(|_, tile| !tile.incomplete_images);
                                if tiling.tiles.len() < before {
                                    dropped_incomplete = true;
                                }
                                tiling
                            }
                            (Some(last), Some(invalidation))
                                if last.clears_like(&layer, contents_scale) =>
                            {
                                if last.tiling.tiles.values().any(|t| t.incomplete_images) {
                                    dropped_incomplete = true;
                                }
                                last.tiling.keeping(size, invalidation)
                            }
                            _ => PictureLayerTiling::new(size, contents_scale, tile_size),
                        };
                        LayerImpl::Picture(PictureLayerImpl { layer, tiling })
                    }
                    Layer::Surface(layer) => LayerImpl::Surface(layer),
                    Layer::Texture(layer) => {
                        let last = match last {
                            Some(LayerImpl::Texture(last)) => last
                                .resource
                                .clone()
                                .filter(|_| last.layer.texture == layer.texture),
                            _ => None,
                        };
                        let resource = last.or_else(|| match &layer.texture {
                            Some(Texture::Image { image, size }) => Some(TransferableResource {
                                id: ResourceId(self.resource_ids.get_next()),
                                size: *size,
                                format: ResourceFormat::Rgba8Premul,
                                shared_image: image.shared_image(),
                            }),
                            Some(Texture::Presented(_)) | None => None,
                        });
                        LayerImpl::Texture(TextureLayerImpl { layer, resource })
                    }
                    Layer::Video(layer) => LayerImpl::Video(layer),
                }
            })
            .collect();
        let damage = if dropped_incomplete {
            Damage::Full
        } else {
            match previous {
                Some(previous) if same_document => self.damage_of_commit(previous, &layers, &state),
                _ => Damage::Full,
            }
        };
        self.damage = self.damage.add(damage);
        // What was scrolled here belongs to the document it was scrolled
        // in: another's starts where its main thread put it.
        if previous_document.is_some_and(|document| document != state.document_id) {
            self.scroll.reset(state.root_scroll_offset);
            self.container_scrolls.clear();
            self.animator.reset();
            self.overlay_scrollbars.reset();
        } else {
            let prev_root = self.scroll.current();
            self.scroll.push_from_main(
                state.root_scroll_offset,
                state.viewport_scroll_node.as_ref(),
            );
            if same_document
                && self.settings.overlay_scrollbars
                && self.scroll.current() != prev_root
                && self.overlay_scrollbars.on_scroll(ElementId::VIEWPORT, now)
            {
                self.damage = Damage::Full;
            }
        }
        // Each container in the scroll tree likewise. One that left it (no
        // longer a layer, or gone) takes along what was scrolled here and
        // not handed over yet: the main thread paints it where it has it.
        let mut container_scrolls = HashMap::new();
        for node in &state.property_trees.scroll {
            let base = state
                .scroll_offsets
                .get(&node.element)
                .copied()
                .unwrap_or_default();
            let prev_offset = self
                .container_scrolls
                .get(&node.element)
                .map(SyncedScrollOffset::current);
            let mut scroll = self
                .container_scrolls
                .remove(&node.element)
                .unwrap_or_default();
            scroll.push_from_main(base, Some(&node.scroller));
            if same_document
                && self.settings.overlay_scrollbars
                && prev_offset.unwrap_or_default() != scroll.current()
                && self.overlay_scrollbars.on_scroll(node.element, now)
            {
                self.damage = Damage::Full;
            }
            container_scrolls.insert(node.element, scroll);
        }
        self.container_scrolls = container_scrolls;
        if self.settings.overlay_scrollbars && !self.overlay_scrollbars.is_empty() {
            let mut live: HashSet<ElementId> = state
                .property_trees
                .scroll
                .iter()
                .map(|node| node.element)
                .collect();
            if state.viewport_scroll_node.is_some() {
                live.insert(ElementId::VIEWPORT);
            }
            if self.overlay_scrollbars.reconcile(&live) {
                self.damage = Damage::Full;
            }
        }
        self.swap_promises.extend(state.swap_promises);
        let root_scroll_base = state.root_scroll_offset;
        let container_bases = state.scroll_offsets;
        self.pending_tree = Some(LayerTreeImpl {
            layers,
            property_trees: state.property_trees,
            viewport_size: state.viewport_size,
            viewport_intersection: state.viewport_intersection,
            device_scale_factor: state.device_scale_factor,
            background_color: state.background_color,
            gutter_color: state.gutter_color,
            embed_epoch: state.embed_epoch,
            local_surface_id: state.local_surface_id,
            document_id: state.document_id,
            viewport_scroll_node: state.viewport_scroll_node,
            viewport_is_rtl: state.viewport_is_rtl,
            root_scroll_origin: state.root_scroll_origin,
            source_frame_number: state.source_frame_number,
        });
        self.reconcile_and_apply_smooth_scrolls(
            &smooth_scrolls,
            root_scroll_base,
            &container_bases,
            now,
        );
        // The active tree isn't drawn again: the raster is synchronous, and
        // the pending tree is rastered and activated as soon as it is
        // committed (`ProxyImpl::commit`, `SingleThreadProxy::composite`).
        // The tiles the pending tree took over are its own too (the same
        // shared images), as is what others were that only a part of is drawn
        // again; the rest go now, before it rasters, so the two
        // trees never hold the tile memory twice. A raster that went on
        // while the active tree was drawn (cc's, asynchronous) would need
        // them kept, and the tile memory shared between the trees (cc's
        // `TileManager` gives it to both).
        if let Some(active) = &mut self.active_tree {
            for layer in &mut active.layers {
                if let LayerImpl::Picture(layer) = layer {
                    layer.tiling.tiles.clear();
                }
            }
        }
    }

    /// What a commit to the same document changes of what is drawn, in the
    /// document's physical pixels: each layer with a new display list, its
    /// invalidation where the layer is, cut by its clip. Anything else that
    /// changed (the layers or where they are, the viewport, the surface and
    /// video layers, the background) changes all of it.
    fn damage_of_commit(
        &self,
        previous: &LayerTreeImpl,
        layers: &[LayerImpl],
        state: &CommitState,
    ) -> Damage {
        let same_frame = previous.viewport_size == state.viewport_size
            && previous.viewport_intersection == state.viewport_intersection
            && previous.device_scale_factor == state.device_scale_factor
            && previous.background_color == state.background_color
            && previous.gutter_color == state.gutter_color
            && previous.embed_epoch == state.embed_epoch
            && previous.viewport_is_rtl == state.viewport_is_rtl
            && previous.property_trees == state.property_trees
            && previous.layers.len() == layers.len()
            && previous.layers.iter().zip(layers).all(|(was, is)| {
                was.id() == is.id()
                    && was.bounds() == is.bounds()
                    && was.properties() == is.properties()
            });
        if !same_frame {
            return Damage::Full;
        }
        let scale = state.device_scale_factor;
        let offsets = self.drawn_scroll_offsets(scale, previous.root_scroll_origin);
        let drawn_scroll = self.scroll_offset_in_pixels(previous);
        let mut damage = Damage::None;
        for (was, is) in previous.layers.iter().zip(layers) {
            let all = [RectF::from_size(is.bounds())];
            let rects = match (was, is) {
                (LayerImpl::Picture(was), LayerImpl::Picture(is)) => {
                    if Arc::ptr_eq(&was.layer.display_list, &is.layer.display_list) {
                        continue;
                    }
                    is.layer.invalidation.as_deref().unwrap_or(&all)
                }
                // A new embedded surface id, fallback, or background color.
                (LayerImpl::Surface(was), LayerImpl::Surface(is)) => {
                    if was == is {
                        continue;
                    }
                    &all
                }
                // Another picture.
                (LayerImpl::Texture(was), LayerImpl::Texture(is)) => {
                    if was.layer == is.layer {
                        continue;
                    }
                    &all
                }
                // Another video, or its picture elsewhere in it.
                (LayerImpl::Video(was), LayerImpl::Video(is)) => {
                    if was == is {
                        continue;
                    }
                    &all
                }
                _ => return Damage::Full,
            };
            // The trees are the same as before: where the layer was is
            // where it is.
            let properties = is.properties();
            let contents_scale = is.contents_scale(scale);
            let to_document = Self::content_to_document(
                previous,
                &offsets,
                &properties,
                drawn_scroll,
                contents_scale,
            );
            // Cut to its clips where it is drawn into the frame's pass;
            // in a group drawn into a render surface, not cut (more, never
            // less): its clips may keep neither the document's axes nor
            // its own.
            let clips = if properties.effect == EffectNodeId::default() {
                previous.property_trees.draw_clips(
                    properties.clip,
                    ClipNodeId::default(),
                    properties.transform,
                    properties.origin,
                    ClipSpace::Document,
                    &offsets,
                )
            } else {
                DrawClips::default()
            };
            let cut = clips.in_layer.map(|r| scale_rect(r, contents_scale));
            for rect in rects {
                let mut content = scale_rect(*rect, contents_scale);
                if let Some(cut) = cut {
                    content = content.intersect(&cut);
                }
                let mut rect = map_rect(&to_document, content);
                if let Some(clip) = clips.rect {
                    rect = rect.intersect(&clip.scale(scale));
                }
                // Spread by the filters around it.
                let rect = grown_by_filters(
                    &previous.property_trees,
                    &offsets,
                    properties.effect,
                    &Transform::scale(f64::from(scale), f64::from(scale)),
                    rect,
                );
                if !rect.is_empty() {
                    damage = damage.add(Damage::Rect(rect));
                }
            }
        }
        damage
    }

    /// `ActivateSyncTree`: the pending tree becomes the one frames are
    /// drawn from. Call after `prepare_tiles`, which rasters what it shows.
    /// Whether there was one.
    pub(crate) fn activate(&mut self) -> bool {
        let Some(pending) = self.pending_tree.take() else {
            return false;
        };
        self.active_tree = Some(pending);
        true
    }

    /// Viz holds the buffer that went with the shared image `mailbox` no
    /// more.
    pub(crate) fn shared_image_pixels_returned(&self, mailbox: protocol::viz::Mailbox) {
        self.settings.shared_images.pixels_returned(mailbox);
    }

    /// `DidLoseLayerTreeFrameSink`, and what cc does on getting a new one
    /// (`RecreateTileResources`, `SetFullViewportDamage`): the GPU the
    /// tiles' shared images were on was lost. Every tile with a resource is
    /// rastered again at the next `prepare_tiles`, the ones of one color
    /// (no resource) stay, and all of the next frame is damaged. The
    /// videos' players make their pictures again. A texture layer's Viz
    /// draws no more: it shows nothing till it is given another.
    pub(crate) fn did_lose_layer_tree_frame_sink(&mut self) {
        self.release_tile_resources();
        self.settings.shared_images.videos_lost_context();
    }

    /// `ReleaseTileResources`: every tile with a resource goes (its shared
    /// image with it), to be rastered again at the next `prepare_tiles`;
    /// those of one color stay, and all of the next frame is damaged. Whether
    /// any did.
    pub(crate) fn release_tile_resources(&mut self) -> bool {
        let mut released = false;
        for tree in [&mut self.pending_tree, &mut self.active_tree]
            .into_iter()
            .flatten()
        {
            for layer in &mut tree.layers {
                match layer {
                    LayerImpl::Picture(layer) => {
                        let before = layer.tiling.tiles.len();
                        let tiles = &mut layer.tiling.tiles;
                        tiles.retain(|_, tile| !tile.incomplete_images && !tile.holds_image());
                        released |= layer.tiling.tiles.len() != before;
                    }
                    LayerImpl::Surface(_) | LayerImpl::Texture(_) | LayerImpl::Video(_) => {}
                }
            }
        }
        self.tiles_prepared_for = None;
        self.needs_prepaint = false;
        self.drawn_at = None;
        self.tile_memory = TileMemory::default();
        released
    }

    /// `SetVisible`: hidden, it lets go of its tiles at once (it draws no
    /// frame while it is, and their memory is its process's); shown again,
    /// they are prepared before the next frame is drawn. Its videos are on
    /// no screen while it is.
    pub(crate) fn set_visible(&mut self, visible: bool) {
        if visible == self.visible {
            return;
        }
        self.visible = visible;
        if visible {
            self.tiles_prepared_for = None;
        } else {
            self.release_tile_resources();
            self.set_videos_on_screen(HashSet::new());
        }
    }

    /// The videos on the screen are `videos` now: the player of each that
    /// wasn't, or isn't any more, hears so.
    fn set_videos_on_screen(&mut self, videos: HashSet<VideoStreamId>) {
        let before = std::mem::replace(&mut self.videos_on_screen, videos);
        let images = &self.settings.shared_images;
        for &gone in before.difference(&self.videos_on_screen) {
            images.video_visible(gone, false);
        }
        for &new in self.videos_on_screen.difference(&before) {
            images.video_visible(new, true);
        }
    }

    /// What its tiles hold.
    pub(crate) fn tile_memory(&self) -> TileMemory {
        self.tile_memory
    }

    /// What the other local roots of its process hold now. If that leaves
    /// it less than its tiles hold, those over go at its next preparation:
    /// one idle prepares a chunk for it.
    pub(crate) fn set_others_tile_memory(&mut self, others: TileMemory) {
        if others == self.others_tile_memory {
            return;
        }
        self.others_tile_memory = others;
        if !Held::default().fits(self.tile_memory.total(), self.tile_memory_limits().total) {
            self.needs_prepaint = true;
        }
    }

    /// What a tile preparation may hold now: nothing hidden; else the
    /// process's limit less what the other local roots hold, their visible
    /// tiles' for its visible ones, all of theirs for all of its.
    fn tile_memory_limits(&self) -> TileMemoryLimits {
        if !self.visible {
            return TileMemoryLimits {
                visible: Held::default(),
                total: Held::default(),
            };
        }
        let limit = Held {
            bytes: self.settings.tile_memory_limit,
            images: self.settings.tile_image_limit,
        };
        TileMemoryLimits {
            visible: limit.minus(self.others_tile_memory.visible),
            total: limit.minus(self.others_tile_memory.total()),
        }
    }

    /// What the last `prepare_tiles` did.
    #[cfg(test)]
    pub(crate) fn tiles_prepared(&self) -> TilesPrepared {
        self.tiles_prepared
    }

    #[cfg(test)]
    pub(crate) fn set_tile_memory_limit(&mut self, bytes: u64) {
        self.settings.tile_memory_limit = bytes;
    }

    #[cfg(test)]
    pub(crate) fn set_tile_image_limit(&mut self, images: usize) {
        self.settings.tile_image_limit = images;
    }

    /// How many of the active tree's tiles have been rastered and kept.
    #[cfg(test)]
    pub(crate) fn resident_tiles(&self) -> usize {
        self.active_tree.as_ref().map_or(0, |tree| {
            tree.layers
                .iter()
                .filter_map(|layer| match layer {
                    LayerImpl::Picture(layer) => Some(layer),
                    LayerImpl::Surface(_) | LayerImpl::Texture(_) | LayerImpl::Video(_) => None,
                })
                .flat_map(|layer| layer.tiling.tiles.values())
                .filter(|t| t.draw_info.is_some())
                .count()
        })
    }

    /// The resources of the active tree's tiles, drawn or not.
    #[cfg(test)]
    pub(crate) fn resident_resources(&self) -> Vec<u64> {
        let layers = self.active_tree.iter().flat_map(|tree| &tree.layers);
        layers
            .filter_map(|layer| match layer {
                LayerImpl::Picture(layer) => Some(layer.tiling.tiles.values()),
                LayerImpl::Surface(_) | LayerImpl::Texture(_) | LayerImpl::Video(_) => None,
            })
            .flatten()
            .filter_map(|tile| match &tile.draw_info {
                Some(TileDrawInfo::Resource(resource, _)) => Some(resource.id.0),
                _ => None,
            })
            .collect()
    }

    /// How many of the active tree's tiles are currently marked incomplete
    /// waiting on `CheckerImaging` image decoding.
    #[cfg(test)]
    pub(crate) fn incomplete_tile_count(&self) -> usize {
        self.active_tree.as_ref().map_or(0, |tree| {
            tree.layers
                .iter()
                .filter_map(|layer| match layer {
                    LayerImpl::Picture(layer) => Some(layer),
                    LayerImpl::Surface(_) | LayerImpl::Texture(_) | LayerImpl::Video(_) => None,
                })
                .flat_map(|layer| layer.tiling.tiles.values())
                .filter(|t| t.incomplete_images)
                .count()
        })
    }

    /// The viewport's offset as the main thread has it, with nothing
    /// scrolled here: a single-threaded host's, which the impl side never
    /// scrolls.
    pub(crate) fn reset_scroll_offset(&mut self, offset: PointF) {
        self.scroll.reset(offset);
    }

    /// The active tree, if the impl side may scroll in it: only the
    /// document the user sees scrolls, none before a frame shows the active
    /// tree, so whatever is scrolled belongs to the drawn document.
    fn scrollable_tree(&self) -> Option<&LayerTreeImpl> {
        let tree = self.active_tree.as_ref()?;
        (self.drawn_document == Some(tree.document_id)).then_some(tree)
    }

    /// The viewport as a scroller, if the impl side may scroll it.
    pub(crate) fn scrollable_viewport(&self) -> Option<ScrollNode> {
        self.scrollable_tree()?.viewport_scroll_node
    }

    /// Whether discrete user wheel gestures (`ScrollDelta::Lines`) animate
    /// smoothly on this compositor.
    pub(crate) fn smooth_scroll_gestures(&self) -> bool {
        self.settings.smooth_scroll_gestures
    }

    /// Whether compositor-native overlay scrollbars are enabled for this host.
    pub(crate) fn overlay_scrollbars_enabled(&self) -> bool {
        self.settings.overlay_scrollbars
    }

    /// Whether any overlay scrollbar is currently fading out (needs vsync ticks).
    pub(crate) fn has_active_scrollbar_fade(&self) -> bool {
        self.settings.overlay_scrollbars && self.overlay_scrollbars.has_active_fade()
    }

    /// Earliest instant an idle visible overlay scrollbar will begin fading out.
    pub(crate) fn scrollbar_deadline(&self) -> Option<Instant> {
        self.settings
            .overlay_scrollbars
            .then(|| self.overlay_scrollbars.next_fade_deadline())
            .flatten()
    }

    /// Whether the pointer is hovering or dragging an overlay scrollbar and
    /// should show the default arrow cursor (`CursorType::Pointer`).
    pub(crate) fn scrollbar_wants_default_cursor(&self) -> bool {
        self.settings.overlay_scrollbars && self.overlay_scrollbars.is_pointer_over_or_dragging()
    }

    /// Advances overlay scrollbar fade-out delays and animations to `now`.
    /// Returns `true` if visual state changed and requires a redraw.
    pub(crate) fn tick_overlay_scrollbars(&mut self, now: Instant) -> bool {
        if !self.settings.overlay_scrollbars {
            return false;
        }
        if self.overlay_scrollbars.tick(now) {
            self.damage = Damage::Full;
            true
        } else {
            false
        }
    }

    /// Whether any compositor smooth scroll animation is active.
    pub(crate) fn has_active_scroll_animations(&self) -> bool {
        self.animator.has_active_animations()
    }

    /// Next idle wheel-gesture `scrollend` deadline, if any.
    pub(crate) fn scrollend_deadline(&self) -> Option<Instant> {
        self.animator.scrollend_deadline()
    }

    /// Fires the idle wheel-gesture `scrollend` timer if due by `now`.
    pub(crate) fn on_scrollend_deadline(&mut self, now: Instant) -> bool {
        self.animator.on_scrollend_deadline(now)
    }

    /// Records wheel phase lifecycle transitions for `moved_targets`.
    pub(crate) fn on_wheel_phase(
        &mut self,
        phase: protocol::input::WheelPhase,
        moved_targets: &[ElementId],
        now: Instant,
    ) -> bool {
        self.animator.on_wheel_event(phase, moved_targets, now)
    }

    /// Advances active smooth scroll curves to `now`, updating
    /// `SyncedScrollOffset`s and queuing `scrollend` for completed curves.
    pub(crate) fn tick_scroll_animations(&mut self, now: Instant) -> bool {
        let Some(tree) = self.active_tree.as_ref() else {
            return false;
        };
        let scroll = &mut self.scroll;
        let container_scrolls = &mut self.container_scrolls;
        let overlay_scrollbars = &mut self.overlay_scrollbars;
        let show_scrollbars = self.settings.overlay_scrollbars;
        let mut bar_revealed = false;
        let moved = self.animator.tick(now, |target, pos| {
            let changed = match target {
                SmoothScrollTarget::Viewport => tree
                    .viewport_scroll_node
                    .is_some_and(|node| scroll.scroll_to_clamped(&node, pos)),
                SmoothScrollTarget::Container(id) => tree
                    .property_trees
                    .scroll
                    .iter()
                    .find(|node| node.element == id)
                    .zip(container_scrolls.get_mut(&id))
                    .is_some_and(|(node, synced)| synced.scroll_to_clamped(&node.scroller, pos)),
            };
            if changed && show_scrollbars {
                bar_revealed |= overlay_scrollbars.on_scroll(target.element_id(), now);
            }
            changed
        });
        if bar_revealed {
            self.damage = Damage::Full;
        }
        moved
    }

    /// Reconciles active animations against the newly committed `pending_tree`
    /// and applies main-thread [`SmoothScrollCommand`]s.
    fn reconcile_and_apply_smooth_scrolls(
        &mut self,
        commands: &[SmoothScrollCommand],
        root_base: PointF,
        container_bases: &ScrollOffsets,
        now: Instant,
    ) {
        let Some(tree) = self.pending_tree.as_ref() else {
            return;
        };
        let scroller_for = |target: SmoothScrollTarget| -> Option<ScrollNode> {
            match target {
                SmoothScrollTarget::Viewport => tree.viewport_scroll_node,
                SmoothScrollTarget::Container(id) => tree
                    .property_trees
                    .scroll
                    .iter()
                    .find(|node| node.element == id)
                    .map(|node| node.scroller),
            }
        };
        self.animator.reconcile_after_commit(|target, p| {
            scroller_for(target).map(|node| node.clamp_scroll_offset(p))
        });
        for &cmd in commands {
            match cmd.op {
                SmoothScrollOp::Cancel => {
                    self.animator.cancel(cmd.target);
                    match cmd.target {
                        SmoothScrollTarget::Viewport => self.scroll.reset(root_base),
                        SmoothScrollTarget::Container(id) => {
                            if let Some(synced) = self.container_scrolls.get_mut(&id) {
                                let base = container_bases.get(&id).copied().unwrap_or_default();
                                synced.reset(base);
                            }
                        }
                    }
                }
                SmoothScrollOp::AnimateTo(dest) => {
                    let Some(node) = scroller_for(cmd.target) else {
                        continue;
                    };
                    let dest = node.clamp_scroll_offset(dest);
                    let synced = match cmd.target {
                        SmoothScrollTarget::Viewport => Some(&mut self.scroll),
                        SmoothScrollTarget::Container(id) => self.container_scrolls.get_mut(&id),
                    };
                    let Some(synced) = synced else {
                        continue;
                    };
                    let current = synced.current();
                    if dest == current && self.animator.active_target(cmd.target).is_none() {
                        continue;
                    }
                    if self
                        .animator
                        .start_or_retarget(cmd.target, current, dest, now)
                    {
                        if self.settings.overlay_scrollbars
                            && self
                                .overlay_scrollbars
                                .on_scroll(cmd.target.element_id(), now)
                        {
                            self.damage = Damage::Full;
                        }
                    } else if synced.scroll_to_clamped(&node, dest) {
                        self.animator.push_scrollend(cmd.target.element_id());
                        if self.settings.overlay_scrollbars
                            && self
                                .overlay_scrollbars
                                .on_scroll(cmd.target.element_id(), now)
                        {
                            self.damage = Damage::Full;
                        }
                    }
                }
                SmoothScrollOp::AnimateBy(delta) => {
                    let Some(node) = scroller_for(cmd.target) else {
                        continue;
                    };
                    let synced = match cmd.target {
                        SmoothScrollTarget::Viewport => Some(&mut self.scroll),
                        SmoothScrollTarget::Container(id) => self.container_scrolls.get_mut(&id),
                    };
                    let Some(synced) = synced else {
                        continue;
                    };
                    let current = synced.current();
                    let mut dest = self.animator.active_target(cmd.target).unwrap_or(current);
                    let mut rest = delta;
                    if node.scroll_by(&mut dest, &mut rest) {
                        if self
                            .animator
                            .start_or_retarget(cmd.target, current, dest, now)
                        {
                            if self.settings.overlay_scrollbars
                                && self
                                    .overlay_scrollbars
                                    .on_scroll(cmd.target.element_id(), now)
                            {
                                self.damage = Damage::Full;
                            }
                        } else if synced.scroll_to_clamped(&node, dest) {
                            self.animator.push_scrollend(cmd.target.element_id());
                            if self.settings.overlay_scrollbars
                                && self
                                    .overlay_scrollbars
                                    .on_scroll(cmd.target.element_id(), now)
                            {
                                self.damage = Damage::Full;
                            }
                        }
                    }
                }
            }
        }
    }

    /// The impl side scrolls by `delta` (CSS px), as far as it goes
    /// (`LayerTreeHostImpl::ScrollUpdate`): from the container `from`, each
    /// takes what it can and the one around it the rest, then the viewport
    /// (scroll chaining, as the main thread does). Returns whether anything
    /// moved together with the unconsumed remainder for cross-process scroll
    /// bubbling.
    #[cfg(test)]
    pub(crate) fn scroll_from(
        &mut self,
        from: Option<ScrollNodeId>,
        delta: PointF,
    ) -> ScrollResult {
        self.scroll_from_with_phase(
            from,
            delta,
            protocol::input::WheelPhase::None,
            Instant::now(),
        )
    }

    /// Like [`Self::scroll_from`], also interrupting active smooth scroll
    /// animations on targets moved by 1:1 `Pixels` input and updating wheel
    /// gesture `scrollend` tracking for `phase`.
    pub(crate) fn scroll_from_with_phase(
        &mut self,
        from: Option<ScrollNodeId>,
        delta: PointF,
        phase: protocol::input::WheelPhase,
        now: Instant,
    ) -> ScrollResult {
        let Some(tree) = self.scrollable_tree() else {
            self.animator.on_wheel_event(phase, &[], now);
            return ScrollResult {
                moved: false,
                remaining: delta,
                moved_targets: Vec::new(),
            };
        };
        let mut chain = Vec::new();
        let mut next = from;
        while let Some(id) = next {
            let node = &tree.property_trees.scroll[id.0];
            chain.push((node.element, node.scroller));
            next = node.parent;
        }
        let viewport = tree.viewport_scroll_node;
        let mut rest = delta;
        let mut moved = false;
        let mut moved_targets = Vec::new();
        for (element, scroller) in chain {
            if let Some(scroll) = self.container_scrolls.get_mut(&element)
                && scroll.scroll_by(&scroller, &mut rest)
            {
                self.animator
                    .cancel_animation_only(SmoothScrollTarget::Container(element));
                moved = true;
                moved_targets.push(element);
            }
        }
        if let Some(viewport) = viewport
            && self.scroll.scroll_by(&viewport, &mut rest)
        {
            self.animator
                .cancel_animation_only(SmoothScrollTarget::Viewport);
            moved = true;
            moved_targets.push(ElementId::VIEWPORT);
        }
        if self.settings.overlay_scrollbars {
            for &target in &moved_targets {
                if self.overlay_scrollbars.on_scroll(target, now) {
                    self.damage = Damage::Full;
                }
            }
        }
        self.animator.on_wheel_event(phase, &moved_targets, now);
        ScrollResult {
            moved,
            remaining: rest,
            moved_targets,
        }
    }

    /// Smoothly scrolls along the chain starting at `from` by `delta` (CSS px)
    /// for windowed discrete wheel input (`ScrollDelta::Lines`), accumulating
    /// onto active animation targets and returning the unconsumed remainder.
    pub(crate) fn smooth_scroll_from(
        &mut self,
        from: Option<ScrollNodeId>,
        delta: PointF,
        now: Instant,
    ) -> ScrollResult {
        let Some(tree) = self.scrollable_tree() else {
            return ScrollResult {
                moved: false,
                remaining: delta,
                moved_targets: Vec::new(),
            };
        };
        let mut chain = Vec::new();
        let mut next = from;
        while let Some(id) = next {
            let node = &tree.property_trees.scroll[id.0];
            chain.push((node.element, node.scroller));
            next = node.parent;
        }
        let viewport = tree.viewport_scroll_node;
        let mut rest = delta;
        let mut moved = false;
        let mut moved_targets = Vec::new();
        for (element, scroller) in chain {
            if let Some(scroll) = self.container_scrolls.get_mut(&element) {
                let target = SmoothScrollTarget::Container(element);
                let current = scroll.current();
                let mut dest = self.animator.active_target(target).unwrap_or(current);
                if scroller.scroll_by(&mut dest, &mut rest) {
                    moved = true;
                    moved_targets.push(element);
                    if !self.animator.start_or_retarget(target, current, dest, now) {
                        scroll.scroll_to_clamped(&scroller, dest);
                    }
                }
            }
        }
        if let Some(viewport) = viewport {
            let target = SmoothScrollTarget::Viewport;
            let current = self.scroll.current();
            let mut dest = self.animator.active_target(target).unwrap_or(current);
            if viewport.scroll_by(&mut dest, &mut rest) {
                moved = true;
                moved_targets.push(ElementId::VIEWPORT);
                if !self.animator.start_or_retarget(target, current, dest, now) {
                    self.scroll.scroll_to_clamped(&viewport, dest);
                }
            }
        }
        if self.settings.overlay_scrollbars {
            for &target in &moved_targets {
                if self.overlay_scrollbars.on_scroll(target, now) {
                    self.damage = Damage::Full;
                }
            }
        }
        ScrollResult {
            moved,
            remaining: rest,
            moved_targets,
        }
    }

    /// Computes overlay scrollbar geometry for the root viewport in viewport
    /// CSS pixels, if the viewport has any user-scrollable overflow.
    fn viewport_scrollbar_geometry(&self, tree: &LayerTreeImpl) -> Option<ScrollerGeometry> {
        let scroller = tree.viewport_scroll_node?;
        let scale = if tree.device_scale_factor.is_finite() && tree.device_scale_factor > 0.0 {
            tree.device_scale_factor
        } else {
            1.0
        };
        let vp_px = tree.viewport_size.to_f32();
        let viewport_css = RectF::new(0.0, 0.0, vp_px.width / scale, vp_px.height / scale);
        let container = RectF::from_size(scroller.container_bounds).intersect(&viewport_css);
        let expanded = self.overlay_scrollbars.expanded_axis(ElementId::VIEWPORT);
        let geom = ScrollerGeometry::compute(
            container,
            scroller,
            self.scroll.current(),
            tree.viewport_is_rtl,
            expanded,
        );
        (geom.vertical.is_some() || geom.horizontal.is_some()).then_some(geom)
    }

    /// Computes overlay scrollbar geometry for one composited scroll container
    /// in its `node.transform` CSS-pixel space.
    fn container_scrollbar_geometry(&self, node: &ScrollTreeNode) -> Option<ScrollerGeometry> {
        let offset = self
            .container_scrolls
            .get(&node.element)
            .map_or(PointF::default(), SyncedScrollOffset::current);
        let expanded = self.overlay_scrollbars.expanded_axis(node.element);
        let geom =
            ScrollerGeometry::compute(node.container, node.scroller, offset, node.is_rtl, expanded);
        (geom.vertical.is_some() || geom.horizontal.is_some()).then_some(geom)
    }

    fn current_scroll_offset(&self, element: ElementId) -> PointF {
        if element == ElementId::VIEWPORT {
            self.scroll.current()
        } else {
            self.container_scrolls
                .get(&element)
                .map_or(PointF::default(), SyncedScrollOffset::current)
        }
    }

    /// Maps `point` (viewport CSS px) into `transform`'s CSS-px space, handling
    /// both document-scrolled and `position: fixed` transforms.
    fn point_in_transform(
        tree: &LayerTreeImpl,
        transform: TransformNodeId,
        point: PointF,
        doc_at: PointF,
        offsets: &ScrollOffsets,
    ) -> Option<PointF> {
        let sample = if tree.property_trees.is_fixed(transform) {
            point
        } else {
            doc_at
        };
        tree.property_trees.point_in(transform, sample, offsets)
    }

    /// Checks whether `point` (viewport CSS px) lies inside `clip` and every
    /// ancestor clip along its chain.
    fn clips_contain_viewport(
        tree: &LayerTreeImpl,
        mut clip: ClipNodeId,
        point: PointF,
        doc_at: PointF,
        offsets: &ScrollOffsets,
    ) -> bool {
        let trees = &tree.property_trees;
        loop {
            let Some(node) = trees.clip.get(clip.0) else {
                return true;
            };
            if let Some(rect) = node.rect {
                let inside = Self::point_in_transform(tree, node.transform, point, doc_at, offsets)
                    .is_some_and(|local| {
                        rect.contains(local)
                            && node.paths.as_ref().is_none_or(|paths| {
                                paths
                                    .iter()
                                    .any(|path| path.contains(local, path.fill_rule()))
                            })
                    });
                if !inside {
                    return false;
                }
            }
            match node.parent {
                Some(parent) => clip = parent,
                None => return true,
            }
        }
    }

    /// Hit-tests `point` (viewport CSS px) against overlay scrollbar hot zones:
    /// root viewport first (always topmost), then composited containers in
    /// reverse scroll-tree order unless occluded by
    /// `main_thread_scroll_hit_test_region`.
    fn scrollbar_hit_test(&self, point: PointF) -> Option<ScrollbarHit> {
        let tree = self.scrollable_tree()?;
        if let Some(geom) = self.viewport_scrollbar_geometry(tree)
            && let Some((axis_geom, part)) = geom.hit_test(point)
        {
            return Some(ScrollbarHit {
                element: ElementId::VIEWPORT,
                geometry: axis_geom,
                part,
                local_axis_pos: axis_geom.pointer_axis_pos(point),
            });
        }
        let trees = &tree.property_trees;
        if trees.scroll.is_empty() {
            return None;
        }
        let offset = Self::viewport_offset(self.scroll.current(), tree);
        let doc_at = PointF::new(point.x + offset.x, point.y + offset.y);
        let drawn_offsets = self.drawn_offsets(tree);
        // Any element painted over a composited scroll container (modal, fixed
        // overlay, non-composited scroller) records itself in the main-thread
        // scroll hit-test regions; yield container scrollbars there.
        if trees
            .main_thread_scroll_hit_test_region
            .iter()
            .any(|rect| rect.contains(doc_at))
        {
            return None;
        }
        for sticky in &trees.sticky_regions {
            if trees.is_backface_culled(sticky.transform, &drawn_offsets)
                || trees.is_singular(sticky.transform, &drawn_offsets)
            {
                continue;
            }
            if Self::point_in_transform(tree, sticky.transform, point, doc_at, &drawn_offsets)
                .is_some_and(|local| {
                    sticky
                        .main_thread_scroll_hit_test_region
                        .iter()
                        .any(|rect| rect.contains(local))
                })
            {
                return None;
            }
        }
        for node in trees.scroll.iter().rev() {
            if !trees.is_effect_drawn(node.effect)
                || trees.is_backface_culled(node.transform, &drawn_offsets)
                || trees.is_singular(node.transform, &drawn_offsets)
            {
                continue;
            }
            let Some(local) =
                Self::point_in_transform(tree, node.transform, point, doc_at, &drawn_offsets)
            else {
                continue;
            };
            if !node.container.contains(local) {
                continue;
            }
            let clip_to_check = if node.overflow_clip != ClipNodeId(0) {
                node.overflow_clip
            } else {
                node.clip
            };
            if !Self::clips_contain_viewport(tree, clip_to_check, point, doc_at, &drawn_offsets) {
                continue;
            }
            // Check ancestor scrollers' covering regions (e.g. a sibling painted
            // later inside an outer composited scroller covering this inner one).
            let mut occluded = false;
            let mut anc = node.parent;
            while let Some(anc_id) = anc {
                let Some(anc_node) = trees.scroll.get(anc_id.0) else {
                    break;
                };
                if Self::point_in_transform(
                    tree,
                    anc_node.scroll_translation,
                    point,
                    doc_at,
                    &drawn_offsets,
                )
                .is_some_and(|anc_local| {
                    anc_node
                        .main_thread_scroll_hit_test_region
                        .iter()
                        .any(|rect| rect.contains(anc_local))
                }) {
                    occluded = true;
                    break;
                }
                anc = anc_node.parent;
            }
            if occluded {
                continue;
            }
            if let Some(geom) = self.container_scrollbar_geometry(node)
                && let Some((axis_geom, part)) = geom.hit_test(local)
            {
                return Some(ScrollbarHit {
                    element: node.element,
                    geometry: axis_geom,
                    part,
                    local_axis_pos: axis_geom.pointer_axis_pos(local),
                });
            }
        }
        None
    }

    /// Maps `point` (viewport CSS px) to `element`'s local CSS-px coordinate
    /// along `axis` during an active thumb drag.
    fn drag_pointer_axis_pos(
        &self,
        element: ElementId,
        axis: ScrollbarAxis,
        point: PointF,
    ) -> Option<f32> {
        let local = if element == ElementId::VIEWPORT {
            point
        } else {
            let tree = self.scrollable_tree()?;
            let node = tree
                .property_trees
                .scroll
                .iter()
                .find(|n| n.element == element)?;
            let offset = Self::viewport_offset(self.scroll.current(), tree);
            let doc_at = PointF::new(point.x + offset.x, point.y + offset.y);
            let drawn_offsets = self.drawn_offsets(tree);
            Self::point_in_transform(tree, node.transform, point, doc_at, &drawn_offsets)?
        };
        Some(match axis {
            ScrollbarAxis::Vertical => local.y,
            ScrollbarAxis::Horizontal => local.x,
        })
    }

    /// Applies an absolute scroll coordinate along `axis` to `element`,
    /// preserving the orthogonal axis and canceling any active smooth curve on
    /// `element`. Returns `true` if the scroll offset changed.
    fn drag_scroll_to(&mut self, element: ElementId, axis: ScrollbarAxis, target_pos: f32) -> bool {
        let Some(tree) = self.scrollable_tree() else {
            return false;
        };
        let (scroller, anim_target) = if element == ElementId::VIEWPORT {
            let Some(scroller) = tree.viewport_scroll_node else {
                return false;
            };
            (scroller, SmoothScrollTarget::Viewport)
        } else {
            let Some(node) = tree
                .property_trees
                .scroll
                .iter()
                .find(|n| n.element == element)
            else {
                return false;
            };
            (node.scroller, SmoothScrollTarget::Container(element))
        };
        let synced = if element == ElementId::VIEWPORT {
            Some(&mut self.scroll)
        } else {
            self.container_scrolls.get_mut(&element)
        };
        let Some(synced) = synced else {
            return false;
        };
        let current = synced.current();
        let next = match axis {
            ScrollbarAxis::Vertical => PointF::new(current.x, target_pos),
            ScrollbarAxis::Horizontal => PointF::new(target_pos, current.y),
        };
        self.animator.cancel_animation_only(anim_target);
        synced.scroll_to_clamped(&scroller, next)
    }

    /// Scrolls `element` alone (no scroll chaining) by one page `delta` after a
    /// scrollbar track click, smoothly when `smooth_scroll_gestures` is enabled
    /// or instantaneously otherwise.
    fn page_scroll_scroller(&mut self, element: ElementId, delta: PointF, now: Instant) -> bool {
        let Some(tree) = self.scrollable_tree() else {
            return false;
        };
        let (scroller, anim_target) = if element == ElementId::VIEWPORT {
            let Some(scroller) = tree.viewport_scroll_node else {
                return false;
            };
            (scroller, SmoothScrollTarget::Viewport)
        } else {
            let Some(node) = tree
                .property_trees
                .scroll
                .iter()
                .find(|n| n.element == element)
            else {
                return false;
            };
            (node.scroller, SmoothScrollTarget::Container(element))
        };
        let smooth = self.settings.smooth_scroll_gestures;
        let synced = if element == ElementId::VIEWPORT {
            Some(&mut self.scroll)
        } else {
            self.container_scrolls.get_mut(&element)
        };
        let Some(synced) = synced else {
            return false;
        };
        if smooth {
            let current = synced.current();
            let mut dest = self.animator.active_target(anim_target).unwrap_or(current);
            let mut rest = delta;
            if !scroller.scroll_by(&mut dest, &mut rest) {
                return false;
            }
            if !self
                .animator
                .start_or_retarget(anim_target, current, dest, now)
            {
                if synced.scroll_to_clamped(&scroller, dest) {
                    self.animator.push_scrollend(element);
                } else {
                    return false;
                }
            }
            true
        } else {
            let mut rest = delta;
            if synced.scroll_by(&scroller, &mut rest) {
                self.animator.cancel_animation_only(anim_target);
                self.animator.push_scrollend(element);
                true
            } else {
                false
            }
        }
    }

    /// Handles pointer events for compositor-native overlay scrollbars:
    /// hover reveal/expansion, thumb dragging (surviving `MouseLeave` until
    /// `MouseUp`), and track page jumps.
    pub(crate) fn handle_scrollbar_mouse_event(
        &mut self,
        event: &InputEvent,
        now: Instant,
    ) -> InputOutcome {
        if let Some(drag) = self.overlay_scrollbars.active_drag() {
            return match *event {
                InputEvent::MouseMove { x, y, .. } => {
                    let point = PointF::new(x, y);
                    let Some(local_pos) =
                        self.drag_pointer_axis_pos(drag.element, drag.axis, point)
                    else {
                        if let Some((el, moved)) = self.overlay_scrollbars.end_drag(now)
                            && moved
                        {
                            self.animator.push_scrollend(el);
                        }
                        self.damage = Damage::Full;
                        return InputOutcome {
                            disposition: EventDisposition::DropEvent {
                                wheel_outcome: None,
                            },
                            visual_changed: true,
                        };
                    };
                    let moved = if let Some((el, axis, target)) =
                        self.overlay_scrollbars.drag_target_offset(local_pos)
                    {
                        self.drag_scroll_to(el, axis, target)
                    } else {
                        false
                    };
                    if moved {
                        self.overlay_scrollbars.mark_drag_moved();
                        if self.overlay_scrollbars.on_scroll(drag.element, now) {
                            self.damage = Damage::Full;
                        }
                        InputOutcome {
                            disposition: EventDisposition::DidHandle {
                                wheel_outcome: None,
                            },
                            visual_changed: false,
                        }
                    } else {
                        InputOutcome {
                            disposition: EventDisposition::DropEvent {
                                wheel_outcome: None,
                            },
                            visual_changed: false,
                        }
                    }
                }
                InputEvent::MouseUp {
                    button: MouseButton::Left,
                    x,
                    y,
                    ..
                } => {
                    let prev_expanded = self.overlay_scrollbars.expanded_axis(drag.element);
                    if let Some((el, moved)) = self.overlay_scrollbars.end_drag(now)
                        && moved
                    {
                        self.animator.push_scrollend(el);
                    }
                    let next_hover = self
                        .scrollbar_hit_test(PointF::new(x, y))
                        .map(|h| (h.element, h.geometry.axis));
                    let mut visual_changed = self.overlay_scrollbars.on_hover(next_hover, now);
                    if self.overlay_scrollbars.expanded_axis(drag.element) != prev_expanded {
                        visual_changed = true;
                    }
                    if visual_changed {
                        self.damage = Damage::Full;
                    }
                    InputOutcome {
                        disposition: EventDisposition::DropEvent {
                            wheel_outcome: None,
                        },
                        visual_changed,
                    }
                }
                // Leaving the window during a thumb drag does not cancel the
                // drag (`BrowserView` / `InputRouter` keep mouse capture until
                // `MouseUp`), while forwarding lets the main thread clear page
                // `:hover` cleanly.
                InputEvent::MouseLeave => {
                    let _ = self.overlay_scrollbars.on_hover(None, now);
                    InputOutcome {
                        disposition: EventDisposition::DidNotHandle { cancelable: true },
                        visual_changed: false,
                    }
                }
                _ => InputOutcome {
                    disposition: EventDisposition::DropEvent {
                        wheel_outcome: None,
                    },
                    visual_changed: false,
                },
            };
        }

        match *event {
            InputEvent::MouseMove { x, y, .. } => {
                let hit = self.scrollbar_hit_test(PointF::new(x, y));
                let next_hover = hit.map(|h| (h.element, h.geometry.axis));
                let visual_changed = self.overlay_scrollbars.on_hover(next_hover, now);
                if visual_changed {
                    self.damage = Damage::Full;
                }
                let disposition = if hit.is_some() {
                    EventDisposition::DropEvent {
                        wheel_outcome: None,
                    }
                } else {
                    EventDisposition::DidNotHandle { cancelable: true }
                };
                InputOutcome {
                    disposition,
                    visual_changed,
                }
            }
            InputEvent::MouseLeave => {
                let visual_changed = self.overlay_scrollbars.on_hover(None, now);
                if visual_changed {
                    self.damage = Damage::Full;
                }
                InputOutcome {
                    disposition: EventDisposition::DidNotHandle { cancelable: true },
                    visual_changed,
                }
            }
            InputEvent::MouseDown {
                button: MouseButton::Left,
                x,
                y,
                ..
            } => {
                let Some(hit) = self.scrollbar_hit_test(PointF::new(x, y)) else {
                    return EventDisposition::DidNotHandle { cancelable: true }.into();
                };
                // Only capture clicks when the overlay scrollbar is visible
                // (revealed by prior hover or scrolling) so direct clicks near
                // edges on hidden scrollbars are never hijacked.
                if self.overlay_scrollbars.opacity(hit.element) <= 0.0 {
                    return EventDisposition::DidNotHandle { cancelable: true }.into();
                }
                match hit.part {
                    ScrollbarPart::Thumb => {
                        let current = self.current_scroll_offset(hit.element);
                        let scroll_start = match hit.geometry.axis {
                            ScrollbarAxis::Vertical => current.y,
                            ScrollbarAxis::Horizontal => current.x,
                        };
                        let anim_target = if hit.element == ElementId::VIEWPORT {
                            SmoothScrollTarget::Viewport
                        } else {
                            SmoothScrollTarget::Container(hit.element)
                        };
                        self.animator.cancel_animation_only(anim_target);
                        let mut visual_changed = self.overlay_scrollbars.begin_drag(
                            hit.element,
                            hit.geometry.axis,
                            hit.local_axis_pos,
                            scroll_start,
                            hit.geometry.max_scroll,
                            hit.geometry.movable_length,
                        );
                        visual_changed |= self
                            .overlay_scrollbars
                            .on_hover(Some((hit.element, hit.geometry.axis)), now);
                        if visual_changed {
                            self.damage = Damage::Full;
                        }
                        InputOutcome {
                            disposition: EventDisposition::DropEvent {
                                wheel_outcome: None,
                            },
                            visual_changed,
                        }
                    }
                    ScrollbarPart::TrackBeforeThumb | ScrollbarPart::TrackAfterThumb => {
                        let step = (hit.geometry.visible_length * SCROLLBAR_PAGE_RATIO).max(1.0);
                        let signed = match hit.part {
                            ScrollbarPart::TrackBeforeThumb => -step,
                            ScrollbarPart::TrackAfterThumb => step,
                            ScrollbarPart::Thumb => 0.0,
                        };
                        let delta = match hit.geometry.axis {
                            ScrollbarAxis::Vertical => PointF::new(0.0, signed),
                            ScrollbarAxis::Horizontal => PointF::new(signed, 0.0),
                        };
                        if self.page_scroll_scroller(hit.element, delta, now) {
                            self.overlay_scrollbars.on_scroll(hit.element, now);
                            self.damage = Damage::Full;
                            InputOutcome {
                                disposition: EventDisposition::DidHandle {
                                    wheel_outcome: None,
                                },
                                visual_changed: false,
                            }
                        } else {
                            InputOutcome {
                                disposition: EventDisposition::DropEvent {
                                    wheel_outcome: None,
                                },
                                visual_changed: false,
                            }
                        }
                    }
                }
            }
            _ => EventDisposition::DidNotHandle { cancelable: true }.into(),
        }
    }

    /// Scrolls the viewport alone, as keys do.
    #[cfg(test)]
    pub(crate) fn scroll_viewport(&mut self, delta: PointF) -> bool {
        self.scroll_from(None, delta).moved
    }

    #[cfg(test)]
    pub(crate) fn active_property_trees(&self) -> PropertyTrees {
        self.active_tree
            .as_ref()
            .expect("a tree")
            .property_trees
            .clone()
    }

    /// The container that is `element`'s, in the active tree.
    #[cfg(test)]
    pub(crate) fn scroll_node_of(&self, element: ElementId) -> Option<ScrollNodeId> {
        let tree = self.active_tree.as_ref()?;
        let index = tree
            .property_trees
            .scroll
            .iter()
            .position(|node| node.element == element)?;
        Some(ScrollNodeId(index))
    }

    /// What a wheel at `point` (viewport CSS px) is for, in the active
    /// tree, with everything where it is drawn now: the viewport unrounded,
    /// the containers as drawn, unsent scrolling included (where the main
    /// thread's will be once it has it all). When `ignore_wheel_handlers` is
    /// true (bubbled scrolls), `wheel_event_handler_region` is ignored so
    /// ancestor DOM `wheel` listeners never intercept a bubbled scroll.
    pub(crate) fn scroll_hit_test(
        &self,
        point: PointF,
        ignore_wheel_handlers: bool,
    ) -> ScrollHitTest {
        let Some(tree) = self.active_tree.as_ref() else {
            return ScrollHitTest::MainThread {
                blocking: !ignore_wheel_handlers,
            };
        };
        let offset = Self::viewport_offset(self.scroll.current(), tree);
        let at = PointF::new(point.x + offset.x, point.y + offset.y);
        tree.property_trees
            .scroll_hit_test(at, &self.drawn_offsets(tree), ignore_wheel_handlers)
    }

    /// Which frame input at `point` (viewport CSS px) is for, in the active
    /// tree, with everything where it is drawn now, as for a wheel; the
    /// drawn document's before any tree.
    pub(crate) fn frame_attribution(&self, point: PointF) -> crate::InputAttribution {
        let Some(tree) = self.active_tree.as_ref() else {
            return crate::InputAttribution::TargetedFrame(None);
        };
        let offset = Self::viewport_offset(self.scroll.current(), tree);
        let at = PointF::new(point.x + offset.x, point.y + offset.y);
        tree.property_trees
            .frame_attribution(at, &self.drawn_offsets(tree))
    }

    /// Whether the active tree's page may have `wheel` listeners: the
    /// wheels the compositor handles go to the main thread too.
    pub(crate) fn wheel_event_listeners(&self) -> bool {
        self.active_tree
            .as_ref()
            .is_some_and(|tree| tree.property_trees.wheel_event_listeners)
    }

    /// `QueuePinnedSwapPromise`: answered by the next frame drawn, whatever
    /// commits before it.
    pub(crate) fn queue_swap_promise(&mut self, promise: SwapPromise) {
        self.swap_promises.push(promise);
    }

    /// Answers the input acks waiting for a frame with `None`: the tab is
    /// hidden and draws none. The other promises keep waiting.
    pub(crate) fn break_input_acks(&mut self) {
        let (acks, rest) = std::mem::take(&mut self.swap_promises)
            .into_iter()
            .partition::<Vec<_>, _>(SwapPromise::is_input_ack);
        self.swap_promises = rest;
        for ack in acks {
            ack.did_not_swap();
        }
    }

    /// What a `BeginMainFrame` hands the main thread: what was scrolled
    /// here since the last, plus any completed `scrollend` targets, in the
    /// drawn document.
    pub(crate) fn take_scroll_for_main_frame(&mut self) -> Option<CompositorScrollDelta> {
        let viewport = self.scroll.take_for_main_frame();
        let containers = self
            .container_scrolls
            .iter_mut()
            .filter_map(|(element, scroll)| Some((*element, scroll.take_for_main_frame()?)))
            .collect();
        let scrollend_targets = self.animator.take_pending_scrollends();
        self.scroll_delta(viewport, containers, scrollend_targets)
    }

    /// What an input forwarded to the main thread hands it: what was
    /// scrolled here since the last handed over.
    pub(crate) fn take_scroll_for_input(&mut self) -> Option<CompositorScrollDelta> {
        let viewport = self.scroll.take_for_input();
        let containers = self
            .container_scrolls
            .iter_mut()
            .filter_map(|(element, scroll)| Some((*element, scroll.take_for_input()?)))
            .collect();
        self.scroll_delta(viewport, containers, Vec::new())
    }

    fn scroll_delta(
        &self,
        viewport: Option<PointF>,
        mut containers: Vec<(ElementId, PointF)>,
        scrollend_targets: Vec<ElementId>,
    ) -> Option<CompositorScrollDelta> {
        if viewport.is_none() && containers.is_empty() && scrollend_targets.is_empty() {
            return None;
        }
        let document = self.drawn_document?;
        containers.sort_by_key(|(element, _)| *element);
        Some(CompositorScrollDelta {
            document,
            viewport: viewport.unwrap_or_default(),
            containers,
            scrollend_targets,
        })
    }

    /// Whether the main thread has scrolling still to get, `scrollend` events
    /// to dispatch, or deltas to confirm with a commit: a reason for a main
    /// frame of its own.
    pub(crate) fn scroll_needs_main_frame(&self) -> bool {
        self.scroll.needs_main_frame()
            || self
                .container_scrolls
                .values()
                .any(SyncedScrollOffset::needs_main_frame)
            || self.animator.has_pending_scrollends()
    }

    #[cfg(test)]
    pub(crate) fn scroll_offset(&self) -> PointF {
        self.scroll.current()
    }

    /// Each container's offset where it is drawn, snapped to `scale`'s
    /// device pixels as paint snaps the ones it paints, so a layer lands
    /// where it would have been painted; and the viewport's, as drawn, for
    /// the sticky boxes that stick in it ([`ElementId::VIEWPORT`]).
    fn drawn_scroll_offsets(&self, scale: f32, origin: PointF) -> ScrollOffsets {
        let snap = |v: f32| (v * scale).round() / scale;
        let viewport = sub(self.scroll.current(), origin);
        self.scroll_offsets()
            .into_iter()
            .chain([(ElementId::VIEWPORT, viewport)])
            .map(|(element, offset)| (element, PointF::new(snap(offset.x), snap(offset.y))))
            .collect()
    }

    /// Each container's offset: the main thread's, and what the impl side
    /// scrolled since.
    pub(crate) fn scroll_offsets(&self) -> ScrollOffsets {
        self.container_scrolls
            .iter()
            .map(|(element, scroll)| (*element, scroll.current()))
            .collect()
    }

    /// [`Self::drawn_scroll_offsets`] for `tree`.
    fn drawn_offsets(&self, tree: &LayerTreeImpl) -> ScrollOffsets {
        self.drawn_scroll_offsets(tree.device_scale_factor, tree.root_scroll_origin)
    }

    /// Where the part of `tree`'s document the viewport shows starts: the
    /// viewport's position `scroll` (from the document's start) less the
    /// scroll origin.
    fn viewport_offset(scroll: PointF, tree: &LayerTreeImpl) -> PointF {
        sub(scroll, tree.root_scroll_origin)
    }

    /// The viewport's offset in `tree`'s physical pixels, snapped to whole
    /// ones so tiles land on the pixel grid.
    fn scroll_offset_in_pixels(&self, tree: &LayerTreeImpl) -> PointF {
        let offset = Self::viewport_offset(self.scroll.current(), tree);
        let scale = tree.device_scale_factor;
        PointF::new((offset.x * scale).round(), (offset.y * scale).round())
    }

    /// What maps `properties`' layer's space (CSS px, from its origin)
    /// into the document's, with the containers at `offsets`.
    fn layer_to_document_in(
        property_trees: &PropertyTrees,
        offsets: &ScrollOffsets,
        properties: &LayerProperties,
    ) -> Transform {
        property_trees
            .to_document(properties.transform, offsets)
            .then(&Transform::translate(
                f64::from(properties.origin.x),
                f64::from(properties.origin.y),
            ))
    }

    /// What maps `properties`' layer's content space (physical pixels at
    /// `contents_scale`, from its origin) into the document's physical
    /// pixels, with the containers at `offsets` (cc's draw transform, but
    /// for the viewport's scroll `scroll`, which the draw takes off). A
    /// layer only moved is moved to whole pixels, its content at the
    /// device's scale (cc's `TransformTree::UpdateSnapping`), so its tiles
    /// land on the pixel grid.
    fn content_to_document_in(
        property_trees: &PropertyTrees,
        scale: f32,
        offsets: &ScrollOffsets,
        properties: &LayerProperties,
        scroll: PointF,
        contents_scale: Vector2dF,
    ) -> Transform {
        let properties = *properties;
        let layer = Self::layer_to_document_in(property_trees, offsets, &properties);
        // A layer fixed to the viewport stays where it is drawn: the
        // scroll offset the draw takes off again goes back in here (RFC
        // 0013's decision 16).
        let fixed = if properties.fixed {
            scroll
        } else {
            PointF::new(0.0, 0.0)
        };
        match layer.as_translation() {
            Some(at) => Transform::translate(
                f64::from((at.x * scale).round() + fixed.x),
                f64::from((at.y * scale).round() + fixed.y),
            ),
            None => Transform::translate(f64::from(fixed.x), f64::from(fixed.y))
                .then(&Transform::scale(f64::from(scale), f64::from(scale)))
                .then(&layer)
                .then(&Transform::scale(
                    1.0 / f64::from(contents_scale.x),
                    1.0 / f64::from(contents_scale.y),
                )),
        }
    }

    fn content_to_document(
        tree: &LayerTreeImpl,
        offsets: &ScrollOffsets,
        properties: &LayerProperties,
        scroll: PointF,
        contents_scale: Vector2dF,
    ) -> Transform {
        Self::content_to_document_in(
            &tree.property_trees,
            tree.device_scale_factor,
            offsets,
            properties,
            scroll,
            contents_scale,
        )
    }

    /// Scans the visible viewport region of `state` without mutating
    /// `active_tree` or scroll offsets and returns deduplicated async-eligible
    /// images not yet ready in `self.raster_cache`, nor in the GPU process.
    ///
    /// Layers whose display list and raster parameters match the existing tree
    /// and whose visible tiles are already resident reuse all visible tiles and
    /// are skipped in O(1) so scroll/transform commits take the zero-overhead
    /// synchronous path.
    pub(crate) fn collect_uncached_visible_images(
        &self,
        state: &CommitState,
        gpu: &GpuRaster,
    ) -> Vec<raster::ImageDecodeRequest> {
        if !state
            .layers
            .iter()
            .any(|layer| matches!(layer, Layer::Picture(p) if p.display_list.has_images()))
        {
            return Vec::new();
        }
        let previous = self.pending_tree.as_ref().or(self.active_tree.as_ref());
        let same_document = previous.is_some_and(|tree| tree.document_id == state.document_id);
        let scale = state.device_scale_factor;
        let root_scroll_css = if same_document {
            self.scroll.preview_after_commit(
                state.root_scroll_offset,
                state.viewport_scroll_node.as_ref(),
            )
        } else {
            state.root_scroll_offset
        };
        let viewport_css = sub(root_scroll_css, state.root_scroll_origin);
        let scroll = PointF::new(
            (viewport_css.x * scale).round(),
            (viewport_css.y * scale).round(),
        );
        let snap = |v: f32| (v * scale).round() / scale;
        let mut offsets =
            ScrollOffsets::with_capacity(state.property_trees.scroll.len().saturating_add(1));
        for node in &state.property_trees.scroll {
            let base = state
                .scroll_offsets
                .get(&node.element)
                .copied()
                .unwrap_or_default();
            let current = if same_document {
                self.container_scrolls
                    .get(&node.element)
                    .map_or(base, |existing| {
                        existing.preview_after_commit(base, Some(&node.scroller))
                    })
            } else {
                base
            };
            offsets.insert(node.element, PointF::new(snap(current.x), snap(current.y)));
        }
        offsets.insert(
            ElementId::VIEWPORT,
            PointF::new(snap(viewport_css.x), snap(viewport_css.y)),
        );

        let full_viewport = RectF::from_size(state.viewport_size.to_f32());
        let viewport = match state.viewport_intersection {
            Some(intersection) => intersection.intersect(&full_viewport),
            None => full_viewport,
        };
        if viewport.is_empty() {
            return Vec::new();
        }
        let drawn = drawn_effects(&state.property_trees);
        let mut shown = ShownRects::new(&state.property_trees, &offsets, scroll, scale);

        let mut collected: Vec<raster::ImageDecodeRequest> = Vec::new();
        let mut index_by_key: HashMap<(u64, u32), usize> = HashMap::new();
        for layer in &state.layers {
            let Layer::Picture(layer) = layer else {
                continue;
            };
            if !layer.display_list.has_images() {
                continue;
            }
            if drawn.get(layer.properties.effect.0) != Some(&true)
                || state
                    .property_trees
                    .is_backface_culled(layer.properties.transform, &offsets)
                || state
                    .property_trees
                    .is_singular(layer.properties.transform, &offsets)
            {
                continue;
            }
            let contents_scale = ideal_contents_scale(
                &state.property_trees,
                &layer.properties,
                layer.bounds,
                scale,
            );
            let Some(from_target) =
                Transform::translate(f64::from(-scroll.x), f64::from(-scroll.y))
                    .then(&Self::content_to_document_in(
                        &state.property_trees,
                        scale,
                        &offsets,
                        &layer.properties,
                        scroll,
                        contents_scale,
                    ))
                    .inverse_2d_projection()
            else {
                continue;
            };
            let vis_rect = map_rect(&from_target, shown.seen(&layer.properties, viewport));
            let layer_bounds = RectF::new(
                0.0,
                0.0,
                layer.bounds.width * contents_scale.x,
                layer.bounds.height * contents_scale.y,
            );
            let vis_rect = vis_rect.intersect(&layer_bounds);
            if vis_rect.is_empty() {
                continue;
            }
            if same_document
                && let Some(prev_tree) = previous
                && let Some(LayerImpl::Picture(prev_layer)) =
                    prev_tree.layers.iter().find(|l| l.id() == layer.id)
                && prev_layer.rasters_like(layer, contents_scale)
            {
                let (vis_rows, vis_cols) = prev_layer.tiling.tiles_in(vis_rect);
                let all_visible_ready = vis_rows.clone().all(|r| {
                    vis_cols.clone().all(|c| {
                        prev_layer
                            .tiling
                            .tiles
                            .get(&(r, c))
                            .is_some_and(|t| t.draw_info.is_some() && !t.incomplete_images)
                    })
                });
                if all_visible_ready {
                    continue;
                }
            }
            let params = PlaybackParams {
                content_rect: vis_rect,
                contents_scale,
                clear_color: if layer.contents_opaque {
                    layer.background_color
                } else {
                    Color::TRANSPARENT
                },
            };
            let ops = raster::ops_for(&layer.display_list, &params);
            let found = raster::collect_uncached_images(
                &layer.display_list,
                &ops,
                &params,
                &self.raster_cache,
                gpu.recorder(),
            );
            merge_decode_requests(&mut collected, &mut index_by_key, found);
            if collected.len() >= raster::MAX_COLLECTED_IMAGES {
                break;
            }
        }
        collected
    }

    /// Scans the visible viewport of `active_tree` for animated images named in
    /// `wanted` (`(image_id, next_frame_index)`) and returns deduplicated
    /// uncached [`raster::ImageDecodeRequest`]s at the exact mipmap targets
    /// drawn in the active tree, for low-priority 1-frame lookahead decoding.
    pub(crate) fn collect_animated_prefetch_images(
        &self,
        wanted: &[(u64, u32)],
        gpu: &GpuRaster,
    ) -> Vec<raster::ImageDecodeRequest> {
        if wanted.is_empty() {
            return Vec::new();
        }
        let Some(tree) = self.active_tree.as_ref() else {
            return Vec::new();
        };
        let scale = tree.device_scale_factor;
        let offsets = self.drawn_offsets(tree);
        let scroll = self.scroll_offset_in_pixels(tree);
        let full_viewport = RectF::from_size(tree.viewport_size.to_f32());
        let viewport = match tree.viewport_intersection {
            Some(intersection) => intersection.intersect(&full_viewport),
            None => full_viewport,
        };
        if viewport.is_empty() {
            return Vec::new();
        }
        let drawn = drawn_effects(&tree.property_trees);
        let mut shown = ShownRects::new(&tree.property_trees, &offsets, scroll, scale);
        let mut collected: Vec<raster::ImageDecodeRequest> = Vec::new();
        let mut index_by_key: HashMap<(u64, u32), usize> = HashMap::new();
        for layer in &tree.layers {
            let LayerImpl::Picture(layer) = layer else {
                continue;
            };
            if !layer.layer.display_list.has_images() {
                continue;
            }
            if drawn.get(layer.layer.properties.effect.0) != Some(&true)
                || tree
                    .property_trees
                    .is_backface_culled(layer.layer.properties.transform, &offsets)
                || tree
                    .property_trees
                    .is_singular(layer.layer.properties.transform, &offsets)
            {
                continue;
            }
            let contents_scale = layer.tiling.contents_scale;
            let Some(from_target) =
                Transform::translate(f64::from(-scroll.x), f64::from(-scroll.y))
                    .then(&Self::content_to_document(
                        tree,
                        &offsets,
                        &layer.layer.properties,
                        scroll,
                        contents_scale,
                    ))
                    .inverse_2d_projection()
            else {
                continue;
            };
            let seen = shown.seen(&layer.layer.properties, viewport);
            let vis_rect = map_rect(&from_target, seen);
            let layer_bounds = RectF::new(
                0.0,
                0.0,
                layer.layer.bounds.width * contents_scale.x,
                layer.layer.bounds.height * contents_scale.y,
            );
            let vis_rect = vis_rect.intersect(&layer_bounds);
            if vis_rect.is_empty() {
                continue;
            }
            let params = PlaybackParams {
                content_rect: vis_rect,
                contents_scale,
                clear_color: layer.clear_color(),
            };
            let ops = raster::ops_for(&layer.layer.display_list, &params);
            let found = raster::collect_uncached_images_for_frames(
                &layer.layer.display_list,
                &ops,
                &params,
                &self.raster_cache,
                gpu.recorder(),
                wanted,
            );
            merge_decode_requests(&mut collected, &mut index_by_key, found);
            if collected.len() >= wanted.len() {
                break;
            }
        }
        collected
    }

    /// `TileManager::PrepareTiles`: raster each tile near the viewport that
    /// has no resource yet, and let go of the ones far from it. "Near" is
    /// the interest rect: the visible rect grown by a viewport on each
    /// side, so a scroll finds its tiles ready. The pending tree's, if
    /// there is one, so it can be activated; else the active tree's. Runs
    /// inline, on whichever thread the impl side is on.
    pub(crate) fn prepare_tiles(&mut self, gpu: &mut GpuRaster) {
        let _ =
            self.prepare_tiles_with_mode(PrepareTilesMode::FullInterest, None, None, false, gpu);
    }

    /// Visible-only (`cc::TilePriorityBin::NOW`) tile preparation: rasters
    /// only tiles intersecting the visible viewport (plus filter spread) so
    /// activation and frame submission are never blocked by offscreen prepaint,
    /// while retaining already-rastered tiles across the full interest rect
    /// and marking `needs_prepaint` if offscreen tiles remain to fill when idle.
    pub(crate) fn prepare_tiles_visible(&mut self, gpu: &mut GpuRaster) {
        let _ = self.prepare_tiles_with_mode(PrepareTilesMode::VisibleOnly, None, None, false, gpu);
    }

    /// Incremental background prepaint (`cc::TilePriorityBin::SOON`): rasters
    /// up to `max_jobs` nearest-to-viewport unrastered tiles on the active
    /// tree so `CompositorRunner` can interleave prepaint with incoming frames
    /// and input without starving active resizes or scrolls.
    #[cfg(test)]
    pub(crate) fn prepare_prepaint_chunk(&mut self, max_jobs: usize) {
        let _ = self.prepare_tiles_with_mode(
            PrepareTilesMode::PrepaintChunk(max_jobs.max(1)),
            None,
            None,
            false,
            &mut GpuRaster::default(),
        );
    }

    /// Like [`Self::prepare_prepaint_chunk`], but when `async_skip_attempted`
    /// is `Some`, scans the planned `max_jobs` chunk for uncached async-eligible
    /// images not yet in `async_skip_attempted`. If any are found, returns them
    /// immediately without rastering so the caller can predecode them at
    /// `Prepaint` priority off the compositor thread.
    pub(crate) fn prepare_prepaint_chunk_or_collect_images(
        &mut self,
        max_jobs: usize,
        async_skip_attempted: Option<&std::collections::HashSet<(u64, u32)>>,
        gpu: &mut GpuRaster,
    ) -> Vec<raster::ImageDecodeRequest> {
        self.prepare_tiles_with_mode(
            PrepareTilesMode::PrepaintChunk(max_jobs.max(1)),
            async_skip_attempted,
            None,
            false,
            gpu,
        )
    }

    /// Clears `draw_info` and `incomplete_images` on all currently visible
    /// tiles of `active_tree` that skipped images during fast scrolling
    /// (`cc::CheckerImageTracker` invalidation). Returns `true` if at least one
    /// visible tile was invalidated and needs redrawing.
    pub(crate) fn invalidate_visible_incomplete_tiles(&mut self) -> bool {
        let Some(tree) = self.active_tree.as_ref() else {
            return false;
        };
        let offsets = self.drawn_offsets(tree);
        let scroll = self.scroll_offset_in_pixels(tree);
        let full_viewport = RectF::from_size(tree.viewport_size.to_f32());
        let viewport = match tree.viewport_intersection {
            Some(intersection) => intersection.intersect(&full_viewport),
            None => full_viewport,
        };
        let drawn = drawn_effects(&tree.property_trees);
        let scale = tree.device_scale_factor;
        let mut shown = ShownRects::new(&tree.property_trees, &offsets, scroll, scale);
        let visible: Vec<Option<RectF>> = tree
            .layers
            .iter()
            .map(|layer| {
                if drawn.get(layer.properties().effect.0) != Some(&true)
                    || tree
                        .property_trees
                        .is_backface_culled(layer.properties().transform, &offsets)
                    || tree
                        .property_trees
                        .is_singular(layer.properties().transform, &offsets)
                {
                    return None;
                }
                let contents_scale = layer.contents_scale(tree.device_scale_factor);
                let from_target = Transform::translate(f64::from(-scroll.x), f64::from(-scroll.y))
                    .then(&Self::content_to_document(
                        tree,
                        &offsets,
                        &layer.properties(),
                        scroll,
                        contents_scale,
                    ))
                    .inverse_2d_projection()?;
                Some(map_rect(
                    &from_target,
                    shown.seen(&layer.properties(), viewport),
                ))
            })
            .collect();

        let Some(tree) = self.active_tree.as_mut() else {
            return false;
        };
        let mut invalidated = false;
        for (layer, vis) in tree.layers.iter_mut().zip(&visible) {
            let LayerImpl::Picture(layer) = layer else {
                continue;
            };
            let Some(vis_rect) = *vis else {
                continue;
            };
            let (vis_rows, vis_cols) = layer.tiling.tiles_in(vis_rect);
            for row in vis_rows {
                for col in vis_cols.clone() {
                    if let Some(tile) = layer.tiling.tiles.get_mut(&(row, col))
                        && tile.incomplete_images
                    {
                        tile.draw_info = None;
                        tile.incomplete_images = false;
                        invalidated = true;
                    }
                }
            }
        }
        if invalidated {
            self.tiles_prepared_for = None;
            self.damage = Damage::Full;
            self.tile_memory = actual_tile_memory(&tree.layers, &visible);
        }
        invalidated
    }

    /// Default tile batch per idle prepaint slice: one parallel wave across
    /// the raster pool (at least 4 tiles, ~1-2 ms) before yielding back to
    /// `CompositorRunner`'s message queue; of the larger ones that the GPU
    /// process draws, which are recorded one after another,
    /// [`GPU_PREPAINT_TILES`].
    pub(crate) fn prepaint_chunk_size(&mut self, gpu: &GpuRaster) -> usize {
        if gpu.draws_for(self.frame_sink.frame_sink_id()) {
            GPU_PREPAINT_TILES
        } else {
            self.raster_pool.num_threads().max(4)
        }
    }

    /// Whether offscreen prepaint tiles remain inside the active tree's
    /// interest rect and within budget.
    pub(crate) fn needs_prepaint(&self) -> bool {
        self.needs_prepaint
    }

    /// Whether the pending tree resized or rescaled the active tree's document.
    pub(crate) fn is_pending_viewport_resize(&self) -> bool {
        self.pending_tree
            .as_ref()
            .zip(self.active_tree.as_ref())
            .is_some_and(|(pending, active)| {
                pending.document_id == active.document_id
                    && (pending.viewport_size != active.viewport_size
                        || pending.device_scale_factor != active.device_scale_factor)
            })
    }

    fn prepare_tiles_with_mode(
        &mut self,
        mode: PrepareTilesMode,
        prepaint_skip_attempted: Option<&std::collections::HashSet<(u64, u32)>>,
        checker_skip_attempted: Option<&std::collections::HashSet<(u64, u32)>>,
        retry_incomplete_visible: bool,
        gpu: &mut GpuRaster,
    ) -> Vec<raster::ImageDecodeRequest> {
        let Some(tree) = (match mode {
            PrepareTilesMode::PrepaintChunk(_) => {
                if self.pending_tree.is_some() {
                    return Vec::new();
                }
                self.active_tree.as_ref()
            }
            PrepareTilesMode::FullInterest | PrepareTilesMode::VisibleOnly => {
                self.pending_tree.as_ref().or(self.active_tree.as_ref())
            }
        }) else {
            self.needs_prepaint = false;
            return Vec::new();
        };
        let offsets = self.drawn_offsets(tree);
        let scroll = self.scroll_offset_in_pixels(tree);
        if !matches!(mode, PrepareTilesMode::PrepaintChunk(_)) {
            self.tiles_prepared_for = Some((scroll, self.scroll_offsets()));
        }
        let full_viewport = RectF::from_size(tree.viewport_size.to_f32());
        let (viewport, interest) = match tree.viewport_intersection {
            Some(intersection) => {
                let visible = intersection.intersect(&full_viewport);
                let interest = if visible.is_empty() {
                    RectF::default()
                } else {
                    // 256 CSS px prepaint margin (2x the parent's 128 CSS px
                    // scroll-update threshold) so smooth parent scrolling
                    // never exposes unrastered tiles.
                    let margin = 256.0 * tree.device_scale_factor;
                    visible.inset(-margin).intersect(&full_viewport)
                };
                (visible, interest)
            }
            None => (
                full_viewport,
                full_viewport.inset(-full_viewport.width.max(full_viewport.height)),
            ),
        };
        let limits = self.tile_memory_limits();
        let sink = self.frame_sink.frame_sink_id();
        let on_gpu = gpu.draws_for(sink);
        let tile_size = self.settings.tile_size(on_gpu);
        let Some(tree) = (match mode {
            PrepareTilesMode::PrepaintChunk(_) => self.active_tree.as_mut(),
            PrepareTilesMode::FullInterest | PrepareTilesMode::VisibleOnly => {
                self.pending_tree.as_mut().or(self.active_tree.as_mut())
            }
        }) else {
            self.needs_prepaint = false;
            return Vec::new();
        };
        let _span = match mode {
            PrepareTilesMode::PrepaintChunk(_) => {
                trace_event::trace_event!("TileManager::PrepaintTiles")
            }
            PrepareTilesMode::FullInterest | PrepareTilesMode::VisibleOnly => {
                trace_event::trace_event!("TileManager::PrepareTiles")
            }
        };
        // What maps the target's pixels into each layer's content space
        // (`None`: one scaled to nothing, or in an effect not drawn).
        let drawn = drawn_effects(&tree.property_trees);
        let from_target: Vec<Option<Transform>> = tree
            .layers
            .iter()
            .map(|layer| {
                if drawn.get(layer.properties().effect.0) != Some(&true)
                    || tree
                        .property_trees
                        .is_backface_culled(layer.properties().transform, &offsets)
                    || tree
                        .property_trees
                        .is_singular(layer.properties().transform, &offsets)
                {
                    return None;
                }
                let contents_scale = layer.contents_scale(tree.device_scale_factor);
                Transform::translate(f64::from(-scroll.x), f64::from(-scroll.y))
                    .then(&Self::content_to_document(
                        tree,
                        &offsets,
                        &layer.properties(),
                        scroll,
                        contents_scale,
                    ))
                    .inverse_2d_projection()
            })
            .collect();
        // What of the viewport and of the interest rect is of each layer.
        let scale = tree.device_scale_factor;
        let mut shown = ShownRects::new(&tree.property_trees, &offsets, scroll, scale);
        let (visible, nearest, interests) = {
            let mut visible: Vec<Option<RectF>> = Vec::with_capacity(tree.layers.len());
            // What the tiles that aren't are near to: that, or the viewport
            // for a layer clipped out of it.
            let mut nearest = Vec::with_capacity(tree.layers.len());
            let mut interests = Vec::with_capacity(tree.layers.len());
            for (layer, from) in tree.layers.iter().zip(&from_target) {
                let properties = layer.properties();
                let seen = shown.seen(&properties, viewport);
                let near = if seen.is_empty() { viewport } else { seen };
                let in_layer = |rect| from.map(|from| map_rect(&from, rect));
                visible.push(in_layer(seen));
                nearest.push(in_layer(near).unwrap_or_default());
                interests.push(in_layer(shown.near(&properties, interest)).unwrap_or_default());
            }
            (visible, nearest, interests)
        };
        let mut prepared = TilesPrepared::default();
        // The tiles to raster, in the order they are drawn: their resources
        // are numbered in that order, however many threads raster them.
        let mut jobs = Vec::new();
        let mut has_unprepared_prepaint = false;
        for (index, (layer, interest)) in tree.layers.iter_mut().zip(interests).enumerate() {
            let layer = match layer {
                LayerImpl::Picture(layer) => layer,
                LayerImpl::Surface(_) | LayerImpl::Texture(_) | LayerImpl::Video(_) => continue,
            };
            if layer.tiling.cut_into(tile_size, on_gpu)
                && matches!(mode, PrepareTilesMode::PrepaintChunk(_))
            {
                // The visible ones went too: they are prepared before the next
                // frame is drawn.
                self.tiles_prepared_for = None;
            }
            // Always retain already-rastered tiles across the full interest
            // rect so a visible-only pass (e.g. during window shrink) does not
            // discard valid offscreen tiles.
            let (keep_rows, keep_columns) = layer.tiling.tiles_in(interest);
            layer.tiling.tiles.retain(|(row, column), _| {
                keep_rows.contains(row) && keep_columns.contains(column)
            });
            match mode {
                PrepareTilesMode::VisibleOnly => {
                    let vis_rect = visible[index].unwrap_or_default();
                    let (vis_rows, vis_columns) = layer.tiling.tiles_in(vis_rect);
                    for row in vis_rows.clone() {
                        for column in vis_columns.clone() {
                            let rects = layer.tiling.tile_rects((row, column));
                            let tile = layer.tiling.tiles.entry((row, column));
                            let tile = tile.or_insert(Tile::new(rects));
                            if retry_incomplete_visible && tile.incomplete_images {
                                tile.draw_info = None;
                                tile.incomplete_images = false;
                            }
                        }
                    }
                    if !has_unprepared_prepaint {
                        'check_prepaint: for row in keep_rows {
                            for column in keep_columns.clone() {
                                if vis_rows.contains(&row) && vis_columns.contains(&column) {
                                    continue;
                                }
                                if !layer
                                    .tiling
                                    .tiles
                                    .get(&(row, column))
                                    .is_some_and(|t| t.draw_info.is_some())
                                {
                                    has_unprepared_prepaint = true;
                                    break 'check_prepaint;
                                }
                            }
                        }
                    }
                }
                PrepareTilesMode::FullInterest | PrepareTilesMode::PrepaintChunk(_) => {
                    for row in keep_rows {
                        for column in keep_columns.clone() {
                            let rects = layer.tiling.tile_rects((row, column));
                            let tile = layer.tiling.tiles.entry((row, column));
                            tile.or_insert(Tile::new(rects));
                        }
                    }
                }
            }
        }
        // The tile memory, the tiles nearest the viewport first; the rest
        // aren't rastered (and let go if they were). What it plans to raster
        // it has looked at already, to tell those of one color.
        let include_hidden_unrastered = !matches!(mode, PrepareTilesMode::VisibleOnly);
        let (mut planned, order, held) = assign_tile_memory(
            &mut tree.layers,
            &visible,
            &nearest,
            limits,
            include_hidden_unrastered,
            &mut prepared,
        );
        self.tile_memory = held;
        let mut has_more_prepaint = false;
        match mode {
            PrepareTilesMode::FullInterest | PrepareTilesMode::VisibleOnly => {
                for (index, layer) in tree.layers.iter_mut().enumerate() {
                    let LayerImpl::Picture(layer) = layer else {
                        continue;
                    };
                    let list = &layer.layer.display_list;
                    for (&key, tile) in layer.tiling.tiles.iter_mut() {
                        let Some(Planned {
                            params,
                            ops,
                            predicted,
                            part,
                        }) = planned.remove(&(index, key))
                        else {
                            // Rastered already, or over.
                            if tile.draw_info.is_some() {
                                prepared.kept = prepared.kept.saturating_add(1);
                            }
                            continue;
                        };
                        if let Some(color) = predicted {
                            prepared.skipped = prepared.skipped.saturating_add(1);
                            tile.is_now(TileDrawInfo::SolidColor(color));
                            // Debug builds raster it anyway, to check.
                            if !cfg!(debug_assertions) {
                                continue;
                            }
                        }
                        jobs.push(RasterJob {
                            layer: index,
                            tile: key,
                            list: list.clone(),
                            params,
                            ops,
                            expect: predicted,
                            part,
                        });
                    }
                }
            }
            PrepareTilesMode::PrepaintChunk(max_jobs) => {
                // Process planned tiles in `assign_tile_memory`'s nearest-to-
                // viewport priority order so adjacent offscreen rows become
                // ready for scrolling first, stopping once one parallel wave
                // is queued so incoming frames/input preempt within ~1-2 ms.
                for (index, key) in order {
                    let Some(Planned {
                        params,
                        ops,
                        predicted,
                        part,
                    }) = planned.remove(&(index, key))
                    else {
                        continue;
                    };
                    let LayerImpl::Picture(layer) = &mut tree.layers[index] else {
                        continue;
                    };
                    let Some(tile) = layer.tiling.tiles.get_mut(&key) else {
                        continue;
                    };
                    if let Some(color) = predicted {
                        if !cfg!(debug_assertions) {
                            prepared.skipped = prepared.skipped.saturating_add(1);
                            tile.is_now(TileDrawInfo::SolidColor(color));
                            continue;
                        }
                        if jobs.len() >= max_jobs {
                            has_more_prepaint = true;
                            break;
                        }
                        prepared.skipped = prepared.skipped.saturating_add(1);
                        tile.is_now(TileDrawInfo::SolidColor(color));
                    } else if jobs.len() >= max_jobs {
                        has_more_prepaint = true;
                        break;
                    }
                    jobs.push(RasterJob {
                        layer: index,
                        tile: key,
                        list: layer.layer.display_list.clone(),
                        params,
                        ops,
                        expect: predicted,
                        part,
                    });
                }
            }
        }

        if let (PrepareTilesMode::PrepaintChunk(_), Some(attempted)) =
            (mode, prepaint_skip_attempted)
        {
            let mut uncached: Vec<raster::ImageDecodeRequest> = Vec::new();
            let mut index_by_key: HashMap<(u64, u32), usize> = HashMap::new();
            for job in &jobs {
                if !job.list.has_images() {
                    continue;
                }
                let found = raster::collect_uncached_images(
                    &job.list,
                    &job.ops,
                    &job.params,
                    &self.raster_cache,
                    gpu.recorder(),
                )
                .into_iter()
                .filter(|req| !attempted.contains(&(req.image.id, req.image.frame_index)));
                merge_decode_requests(&mut uncached, &mut index_by_key, found);
                if uncached.len() >= raster::MAX_COLLECTED_IMAGES {
                    break;
                }
            }
            if !uncached.is_empty() {
                self.tile_memory = actual_tile_memory(&tree.layers, &visible);
                self.needs_prepaint = true;
                return uncached;
            }
        }

        let rasterer = TileRasterer {
            sink,
            images: &self.settings.shared_images,
            cache: self.raster_cache.as_ref(),
            pool: self.raster_pool.as_ref(),
            tiles: &mut prepared.on_gpu,
        };
        let options = raster::PlaybackOptions {
            skip_uncached_images: checker_skip_attempted.is_some(),
        };
        let Some((rastered, checker_requests)) =
            rasterer.raster_or_ask(gpu, &jobs, options, checker_skip_attempted)
        else {
            // The GPU process draws no more, and the CPU's tiles are of another
            // size.
            return self.prepare_tiles_with_mode(
                mode,
                prepaint_skip_attempted,
                checker_skip_attempted,
                retry_incomplete_visible,
                gpu,
            );
        };

        let Some(tree) = (match mode {
            PrepareTilesMode::PrepaintChunk(_) => self.active_tree.as_mut(),
            PrepareTilesMode::FullInterest | PrepareTilesMode::VisibleOnly => {
                self.pending_tree.as_mut().or(self.active_tree.as_mut())
            }
        }) else {
            self.needs_prepaint = false;
            return Vec::new();
        };
        for (job, (result, incomplete_images)) in jobs.into_iter().zip(rastered) {
            if matches!(result, Rastered::Gone) {
                continue;
            }
            if let Some(color) = job.expect {
                let came = match &result {
                    Rastered::Solid { color, .. } => Some(*color),
                    Rastered::Pixels { .. } | Rastered::Gone => None,
                };
                debug_assert_eq!(
                    came,
                    Some(color),
                    "the color predicted for the tile at {:?}",
                    job.params.content_rect
                );
                continue;
            }
            let LayerImpl::Picture(layer) = &mut tree.layers[job.layer] else {
                unreachable!("only picture layers' tiles are rastered");
            };
            let tile = layer
                .tiling
                .tiles
                .get_mut(&job.tile)
                .expect("a tile rastered is there");
            tile.incomplete_images = incomplete_images;
            prepared.rastered = prepared.rastered.saturating_add(1);
            if job.part.is_some() {
                prepared.parts = prepared.parts.saturating_add(1);
            }
            let (size, image) = match result {
                Rastered::Solid {
                    color, cpu_only, ..
                } => {
                    prepared.solid = prepared.solid.saturating_add(1);
                    prepared.count(cpu_only);
                    tile.is_now(TileDrawInfo::SolidColor(color));
                    continue;
                }
                Rastered::Pixels {
                    size,
                    image,
                    cpu_only,
                    ..
                } => {
                    prepared.count(cpu_only);
                    (size, image)
                }
                Rastered::Gone => continue,
            };
            // Numbered here, in the order tiles are drawn.
            let id = ResourceId(self.resource_ids.get_next());
            tile.is_now(TileDrawInfo::Resource(
                TransferableResource {
                    id,
                    size,
                    format: ResourceFormat::Rgba8Premul,
                    shared_image: image.shared_image(),
                },
                image,
            ));
        }
        if prepared.rastered > 0 || prepared.skipped > 0 || prepared.over_budget > 0 {
            tracing::debug!(
                rastered = prepared.rastered,
                solid = prepared.solid,
                skipped = prepared.skipped,
                kept = prepared.kept,
                over_budget = prepared.over_budget,
                gpu = prepared.gpu,
                on_gpu = prepared.on_gpu,
                parts = prepared.parts,
                "prepared tiles"
            );
        }
        self.tiles_prepared = prepared;
        self.needs_prepaint = match mode {
            PrepareTilesMode::FullInterest => false,
            PrepareTilesMode::VisibleOnly => has_unprepared_prepaint,
            PrepareTilesMode::PrepaintChunk(_) => has_more_prepaint,
        };
        checker_requests
    }

    /// Prepares the active tree's tiles again if the impl side scrolled
    /// the viewport or a container since they were last prepared. Unlike cc, which prepares after
    /// drawing and draws a checkerboard where nothing is rastered yet,
    /// raster is synchronous here: do it before drawing, so what scrolled
    /// into view is there.
    /// The tile whose raster panicked that the page's log is to be told
    /// of, if one did since the last taken (`raster::RasterCache::
    /// take_failure`). Such a tile is its layer's background color.
    pub(crate) fn take_raster_failure(&self) -> Option<raster::RasterFailure> {
        self.raster_cache.take_failure()
    }

    /// Makes the next `times` tiles' raster fail.
    #[cfg(test)]
    pub(crate) fn fail_next_rasters(&self, times: u32) {
        self.raster_cache.fail_next_for_testing(times);
    }

    pub(crate) fn prepare_tiles_if_scrolled(&mut self, gpu: &mut GpuRaster) {
        let Some(tree) = &self.active_tree else {
            return;
        };
        let now = (self.scroll_offset_in_pixels(tree), self.scroll_offsets());
        if self.tiles_prepared_for.as_ref() != Some(&now) {
            self.prepare_tiles(gpu);
        }
    }

    #[cfg(test)]
    pub(crate) fn prepare_tiles_visible_if_scrolled(&mut self) -> bool {
        self.prepare_tiles_visible_if_scrolled_with_checker(None, false, &mut GpuRaster::default())
            .0
    }

    /// Like [`Self::prepare_tiles_if_scrolled`], rastering only newly exposed
    /// visible (`NOW`) tiles before drawing and leaving offscreen prepaint for
    /// idle `PrepaintChunk` slices. When `checker_skip_attempted` is `Some`,
    /// skips uncached async-eligible images (`CheckerImaging`) so non-image
    /// content renders at 60 fps immediately and returns the deduplicated
    /// images to decode off the compositor thread.
    pub(crate) fn prepare_tiles_visible_if_scrolled_with_checker(
        &mut self,
        checker_skip_attempted: Option<&std::collections::HashSet<(u64, u32)>>,
        retry_incomplete_visible: bool,
        gpu: &mut GpuRaster,
    ) -> (bool, Vec<raster::ImageDecodeRequest>) {
        let Some(tree) = &self.active_tree else {
            return (false, Vec::new());
        };
        let now = (self.scroll_offset_in_pixels(tree), self.scroll_offsets());
        if self.tiles_prepared_for.as_ref() != Some(&now) {
            let skipped = self.prepare_tiles_with_mode(
                PrepareTilesMode::VisibleOnly,
                None,
                checker_skip_attempted,
                retry_incomplete_visible,
                gpu,
            );
            return (true, skipped);
        }
        (false, Vec::new())
    }

    /// Whether the active tree has canvases that the GPU process draws.
    pub(crate) fn shows_canvases(&self) -> bool {
        let tree = self.active_tree.as_ref();
        tree.is_some_and(LayerTreeImpl::has_canvases)
    }

    /// The document of the last frame submitted, if any was.
    pub(crate) fn drawn_document(&self) -> Option<DocumentId> {
        self.drawn_document
    }

    /// The commit (its source frame number) of the last frame submitted,
    /// if any was.
    pub(crate) fn drawn_commit(&self) -> Option<u64> {
        self.drawn_commit
    }

    pub(crate) fn frame_sink(&mut self) -> &mut dyn LayerTreeFrameSink {
        self.frame_sink.as_mut()
    }

    /// `LayerTreeHostImpl::DrawLayers` + `SubmitCompositorFrame`, from the
    /// active tree. Returns the submitted frame's token, or `None` if there
    /// was nothing to draw (no tree, or an empty viewport). Either way the
    /// swap promises waiting for a frame get that answer.
    pub(crate) fn draw_and_submit(&mut self) -> Option<u64> {
        let token = self.generate_compositor_frame().and_then(|frame| {
            let token = frame.metadata.frame_token;
            let tree = self
                .active_tree
                .as_ref()
                .expect("a frame comes from the active tree");
            let (local_surface_id, document, commit) = (
                tree.local_surface_id,
                tree.document_id,
                tree.source_frame_number,
            );
            let videos = if tree.has_videos() {
                videos_of(&frame)
            } else {
                HashSet::new()
            };
            let presented = tree.presented().cloned().collect();
            // A frame Viz didn't get is one the user doesn't see: what was
            // drawn last stays what input is aimed at, and the promises
            // hear of no frame.
            if !self
                .frame_sink
                .submit_compositor_frame(local_surface_id, frame)
            {
                return None;
            }
            self.drawn_document = Some(document);
            self.drawn_commit = Some(commit);
            self.set_videos_on_screen(videos);
            // What only the frame before has goes now that Viz has this one.
            self.presented = presented;
            // With Viz's "frame drawn" of the same token: how long a
            // frame takes from here to the screen.
            tracing::debug!(frame_token = token, "frame submitted");
            Some(token)
        });
        for promise in self.swap_promises.drain(..) {
            promise.fulfill(token);
        }
        token
    }

    fn generate_compositor_frame(&mut self) -> Option<CompositorFrame> {
        let tree = self.active_tree.as_ref()?;
        if tree.viewport_size.is_empty() {
            return None;
        }
        let _span = trace_event::trace_event!("LayerTreeHostImpl::DrawLayers");
        let viewport = RectF::from_size(tree.viewport_size.to_f32());
        let scroll = self.scroll_offset_in_pixels(tree);
        let offsets = self.drawn_offsets(tree);
        let scale = tree.device_scale_factor;
        let groups = render_surfaces(tree);
        let container_scrollbars = if self.settings.overlay_scrollbars {
            self.schedule_container_scrollbars(tree, &groups)
        } else {
            Vec::new()
        };
        let drawing = Drawing {
            tree,
            offsets: &offsets,
            scroll,
            viewport,
            groups,
            container_scrollbars,
        };
        let mut resources = Vec::new();
        let mut passes = Vec::new();
        let mut root = PassQuads::default();
        // Viewport overlay scrollbars sit strictly topmost above all page
        // content (including `position: fixed`). Viz draws `quad_list`
        // back-to-front (`len - 1` down to `0`), so emitting them first puts
        // them visually in front of every layer.
        if self.settings.overlay_scrollbars {
            let vp_opacity = self.overlay_scrollbars.opacity(ElementId::VIEWPORT);
            if vp_opacity > 0.0
                && let Some(geom) = self.viewport_scrollbar_geometry(tree)
            {
                let to_target = Transform::scale(f64::from(scale), f64::from(scale));
                let expanded = self.overlay_scrollbars.expanded_axis(ElementId::VIEWPORT);
                for axis in geom.axes() {
                    emit_axis_scrollbar_quads(
                        axis,
                        vp_opacity,
                        expanded == Some(axis.axis),
                        to_target,
                        Some(viewport),
                        None,
                        0,
                        &mut root,
                    );
                }
            }
        }
        let own = (root.quads.len(), root.states.len());
        let whole = pass_area(viewport);
        let most = whole * MAX_RENDER_PASS_AREAS;
        let mut budget = PassBudget {
            remaining: protocol::viz::MAX_RENDER_PASSES.saturating_sub(1),
            area: f64::INFINITY,
            whole,
            flattened: 0,
        };
        let mut draw = |budget: &mut PassBudget| {
            root.quads.truncate(own.0);
            root.states.truncate(own.1);
            root.activation = ActivationSync::default();
            passes.clear();
            resources.clear();
            let target = Target::root(scale, scroll);
            drawing.draw_group(0, &target, &mut root, &mut passes, budget, &mut resources);
            let areas = passes.iter().map(|pass| pass_area(pass.output_rect));
            areas.sum::<f64>()
        };
        // Past what Viz draws, which would leave out the last passes, those
        // that have the others in them: again, within it.
        let unlimited = budget;
        if draw(&mut budget) > most {
            budget = PassBudget {
                area: most,
                ..unlimited
            };
            draw(&mut budget);
        }
        if budget.flattened > 0 {
            tracing::warn!(
                flattened = budget.flattened,
                limit = protocol::viz::MAX_RENDER_PASSES,
                areas = MAX_RENDER_PASS_AREAS,
                "compositor: render pass limit reached; flattened excess surfaces into parent pass"
            );
        }
        let PassQuads {
            quads,
            states,
            activation,
        } = root;
        let hit_test = Self::build_hit_test_data(tree, viewport, scroll, &offsets);
        // What changed since the last frame drawn, where it is drawn now;
        // everything if anything moved.
        let drawn_at = (scroll, offsets);
        let damage = if self.drawn_at.as_ref() == Some(&drawn_at) {
            self.damage
        } else {
            Damage::Full
        };
        let damage_rect = match damage {
            Damage::None => RectF::default(),
            Damage::Rect(rect) => rect
                .offset(-scroll.x, -scroll.y)
                .enclosing()
                .intersect(&viewport),
            Damage::Full => viewport,
        };
        self.damage = Damage::None;
        self.drawn_at = Some(drawn_at);
        passes.push(CompositorRenderPass {
            filters: Vec::new(),
            backdrop_filters: Vec::new(),
            backdrop_filter_bounds: None,
            backdrop_mask: None,
            id: RenderPassId(1),
            output_rect: viewport,
            damage_rect,
            shared_quad_state_list: states,
            quad_list: quads,
        });
        if tree.has_videos() {
            fit_videos_to_limit(&mut passes);
        }
        fit_to_limits(&mut passes);
        let token = self.frame_tokens.get_next();
        let (activation_dependencies, deadline_in_frames) = activation.into_metadata();
        let frame = CompositorFrame {
            metadata: CompositorFrameMetadata {
                device_scale_factor: tree.device_scale_factor,
                frame_token: token,
                root_background_color: tree.background_color,
                gutter_color: tree.gutter_color,
                activation_dependencies,
                deadline_in_frames,
                embed_epoch: tree.embed_epoch,
            },
            resource_list: resources,
            render_pass_list: passes,
            hit_test,
        };
        // What Viz takes: a frame that can't be right is the renderer's bad
        // message, which ends it. Only the browser's own UI embeds others'
        // surfaces.
        debug_assert_eq!(frame.check(true), Ok(()));
        debug_assert!(
            frame.render_pass_list.iter().all(drawn_where_it_is),
            "a quad or clip nowhere: {frame:?}"
        );
        Some(frame)
    }

    /// Builds a physical-pixel [`HitTestRegionList`] directly from `tree` and
    /// live scroll/sticky `offsets` (`cc::LayerTreeHostImpl::BuildHitTestData`).
    ///
    /// Iterates `tree.layers` rather than rendered quads so `opacity: 0` child
    /// surfaces remain hit-testable, in reverse paint order (topmost first).
    /// Returns `None` when the tree has no visible hittable child surfaces.
    fn build_hit_test_data(
        tree: &LayerTreeImpl,
        viewport: RectF,
        scroll: PointF,
        offsets: &ScrollOffsets,
    ) -> Option<Box<HitTestRegionList>> {
        let scale = tree.device_scale_factor;
        if !(scale.is_finite() && scale > 0.0) {
            return None;
        }
        let mut regions = Vec::new();
        for layer in tree.layers.iter().rev() {
            let LayerImpl::Surface(surface) = layer else {
                continue;
            };
            if !surface.hit_testable {
                continue;
            }
            if regions.len() >= MAX_HIT_TEST_REGIONS {
                break;
            }
            if tree
                .property_trees
                .is_backface_culled(surface.properties.transform, offsets)
                || tree
                    .property_trees
                    .is_singular(surface.properties.transform, offsets)
            {
                continue;
            }
            let contents_scale = layer.contents_scale(scale);
            let to_document = Self::content_to_document(
                tree,
                offsets,
                &surface.properties,
                scroll,
                contents_scale,
            );
            let to_surface =
                Transform::translate(f64::from(-scroll.x), f64::from(-scroll.y)).then(&to_document);
            if !to_surface.is_finite() {
                continue;
            }
            let Some(from_surface) = to_surface.inverse_2d_projection() else {
                continue;
            };
            let size = SizeF::new(surface.bounds.width * scale, surface.bounds.height * scale);
            let mut rect = if to_surface.as_translation().is_some() {
                RectF::new(0.0, 0.0, size.width.round(), size.height.round())
            } else {
                RectF::from_size(size)
            };
            if rect.is_empty() {
                continue;
            }
            // Clip to the parent surface's viewport in child physical space.
            rect = rect.intersect(&map_rect(&from_surface, viewport));
            if rect.is_empty() {
                continue;
            }
            // Intersect with every ancestor clip node along the layer's clip chain.
            // Mapping each clip into child physical space preserves the child's
            // (0, 0) origin even when the top or left side is clipped away.
            let clip_shift = if surface.properties.fixed {
                PointF::new(0.0, 0.0)
            } else {
                PointF::new(-scroll.x, -scroll.y)
            };
            let mut clip_id = surface.properties.clip;
            while clip_id != ClipNodeId(0) {
                let Some(node) = tree.property_trees.clip.get(clip_id.0) else {
                    break;
                };
                if let Some(clip_rect_css) = node.rect {
                    let clip_to_doc = tree.property_trees.to_document(node.transform, offsets);
                    let clip_to_surface = match clip_to_doc.as_translation() {
                        Some(at) => Transform::translate(
                            f64::from((at.x * scale).round() + clip_shift.x),
                            f64::from((at.y * scale).round() + clip_shift.y),
                        )
                        .then(&Transform::scale(f64::from(scale), f64::from(scale))),
                        None => {
                            Transform::translate(f64::from(clip_shift.x), f64::from(clip_shift.y))
                                .then(&Transform::scale(f64::from(scale), f64::from(scale)))
                                .then(&clip_to_doc)
                        }
                    };
                    let clip_to_child = from_surface.then(&clip_to_surface);
                    rect = rect.intersect(&map_rect(&clip_to_child, clip_rect_css));
                    if rect.is_empty() {
                        break;
                    }
                }
                match node.parent {
                    Some(parent) => clip_id = parent,
                    None => break,
                }
            }
            if rect.is_empty()
                || !rect.x.is_finite()
                || !rect.y.is_finite()
                || !rect.width.is_finite()
                || !rect.height.is_finite()
            {
                continue;
            }
            let mut flags = HitTestFlags::CHILD_SURFACE;
            if surface.hit_test_ask {
                flags = flags.union(HitTestFlags::ASK);
            }
            let sorting_context_id = tree
                .property_trees
                .transform
                .get(surface.properties.transform.0)
                .map_or(0, |n| n.sorting_context_id);
            regions.push(HitTestRegion {
                surface_range: surface.surface_range,
                flags,
                rect,
                transform: to_surface,
                sorting_context_id,
            });
        }
        (!regions.is_empty()).then(|| {
            Box::new(HitTestRegionList {
                flags: HitTestFlags::MINE,
                bounds: viewport,
                regions,
            })
        })
    }
    /// Schedules visible composited container overlay scrollbars into their
    /// enclosing render-surface [`Group`] right before the frontmost item
    /// scrolled by each container (front-to-back order, innermost first).
    fn schedule_container_scrollbars(
        &self,
        tree: &LayerTreeImpl,
        groups: &[Group],
    ) -> Vec<ContainerScrollbarDraw> {
        let trees = &tree.property_trees;
        let mut scheduled = Vec::new();
        for (scroll_index, node) in trees.scroll.iter().enumerate().rev() {
            let opacity = self.overlay_scrollbars.opacity(node.element);
            if opacity <= 0.0 || !opacity.is_finite() || !trees.is_effect_drawn(node.effect) {
                continue;
            }
            let Some(geometry) = self.container_scrollbar_geometry(node) else {
                continue;
            };
            // Resolve the container's deepest enclosing render-surface group.
            // Checking the frontmost scrolled layer's effect chain (skipping
            // descendant effects moved by `scroll_translation`) catches
            // synthesized clip render surfaces (`ClipAxisAlignment`,
            // `RoundedCorner`, `ClipPath`) created for `node.overflow_clip`,
            // ensuring rotated rounded scrollbars draw inside the container's
            // axis-aligned render surface without blurring under child filters.
            let mut start_effect = node.effect;
            if let Some(layer) = tree.layers.iter().rev().find(|l| {
                let props = l.properties();
                props.blend_mode == BlendMode::SrcOver
                    && is_transform_descendant(trees, props.transform, node.scroll_translation)
            }) {
                let mut e = Some(layer.properties().effect);
                while let Some(eff_id) = e {
                    let Some(eff) = trees.effect.get(eff_id.0) else {
                        break;
                    };
                    if !is_transform_descendant(trees, eff.transform, node.scroll_translation) {
                        start_effect = eff_id;
                        break;
                    }
                    e = eff.parent;
                }
            }
            let mut group_index = 0;
            let mut at = Some(start_effect);
            while let Some(effect) = at {
                if let Some(idx) = groups.iter().position(|g| g.effect == effect) {
                    group_index = idx;
                    break;
                }
                at = trees.effect.get(effect.0).and_then(|e| e.parent);
            }
            let item_index = groups
                .get(group_index)
                .and_then(|group| {
                    group.items.iter().rposition(|item| {
                        item_scrolled_by(
                            groups,
                            tree,
                            *item,
                            node.scroll_translation,
                            node.overflow_clip,
                        )
                    })
                })
                .unwrap_or_else(|| groups.get(group_index).map_or(0, |g| g.items.len()));
            scheduled.push(ContainerScrollbarDraw {
                group_index,
                item_index,
                scroll_index,
                geometry,
                opacity,
                expanded_axis: self.overlay_scrollbars.expanded_axis(node.element),
            });
        }
        scheduled
    }
}

/// One visible composited container's overlay scrollbar scheduled into a
/// render-surface [`Group`] at a specific paint-order anchor.
struct ContainerScrollbarDraw {
    group_index: usize,
    /// Anchor item index in `groups[group_index].items` (or `items.len()` to
    /// emit at the very top of the group).
    item_index: usize,
    scroll_index: usize,
    geometry: ScrollerGeometry,
    opacity: f32,
    expanded_axis: Option<ScrollbarAxis>,
}

fn is_transform_descendant(
    trees: &PropertyTrees,
    mut node: TransformNodeId,
    ancestor: TransformNodeId,
) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        match trees.transform.get(node.0).and_then(|n| n.parent) {
            Some(parent) => node = parent,
            None => return false,
        }
    }
}

fn is_clip_descendant(trees: &PropertyTrees, mut node: ClipNodeId, ancestor: ClipNodeId) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        match trees.clip.get(node.0).and_then(|n| n.parent) {
            Some(parent) => node = parent,
            None => return false,
        }
    }
}

fn item_scrolled_by(
    groups: &[Group],
    tree: &LayerTreeImpl,
    item: Item,
    scroll_tx: TransformNodeId,
    overflow_clip: ClipNodeId,
) -> bool {
    match item {
        Item::Layer(layer_idx) => {
            let Some(layer) = tree.layers.get(layer_idx) else {
                return false;
            };
            let props = layer.properties();
            if props.blend_mode != BlendMode::SrcOver {
                return false;
            }
            is_transform_descendant(&tree.property_trees, props.transform, scroll_tx)
                || (overflow_clip != ClipNodeId(0)
                    && is_clip_descendant(&tree.property_trees, props.clip, overflow_clip))
        }
        Item::Surface(child_group) => groups.get(child_group).is_some_and(|g| {
            g.items
                .iter()
                .any(|sub| item_scrolled_by(groups, tree, *sub, scroll_tx, overflow_clip))
        }),
    }
}

/// Emits one rounded capsule `SolidColor` quad (using target-space
/// `rounded_clip` when axis-aligned for crisp rounded ends, falling back to
/// transformed rect quad for rotated/3D containers).
#[expect(
    clippy::too_many_arguments,
    reason = "each parameter maps directly to one SharedQuadState/DrawQuad field"
)]
fn emit_capsule_quad(
    rrect_css: RRectF,
    color: Color,
    opacity: f32,
    to_target: Transform,
    clip_rect: Option<RectF>,
    outer_rounded_clip: Option<RRectF>,
    sorting_context_id: u32,
    out: &mut PassQuads,
) -> Option<RectF> {
    let opacity = opacity.clamp(0.0, 1.0);
    if !(opacity > 0.0 && opacity.is_finite()) || !to_target.is_finite() {
        return None;
    }
    let rect_finite = |r: RectF| {
        !r.is_empty()
            && r.x.is_finite()
            && r.y.is_finite()
            && r.width.is_finite()
            && r.height.is_finite()
    };
    if let Some(mapped) = rrect_css.map(&to_target)
        && rect_finite(mapped.rect)
        && mapped
            .radii
            .iter()
            .all(|r| r.width.is_finite() && r.height.is_finite())
    {
        let mapped = RRectF::new(mapped.rect, mapped.radii);
        let index = out.states.len();
        out.states.push(SharedQuadState {
            quad_to_target_transform: Transform::IDENTITY,
            quad_layer_rect: Some(mapped.rect),
            clip_rect,
            rounded_clip: Some(mapped),
            opacity,
            blend_mode: BlendMode::SrcOver,
            sorting_context_id,
        });
        out.quads.push(DrawQuad {
            rect: mapped.rect,
            shared_quad_state: index,
            material: Material::SolidColor { color },
        });
        return Some(mapped.rect);
    }
    if !rect_finite(rrect_css.rect) {
        return None;
    }
    let bounds = map_rect(&to_target, rrect_css.rect);
    if !rect_finite(bounds) {
        return None;
    }
    let index = out.states.len();
    out.states.push(SharedQuadState {
        quad_to_target_transform: to_target,
        quad_layer_rect: Some(rrect_css.rect),
        clip_rect,
        rounded_clip: outer_rounded_clip,
        opacity,
        blend_mode: BlendMode::SrcOver,
        sorting_context_id,
    });
    out.quads.push(DrawQuad {
        rect: rrect_css.rect,
        shared_quad_state: index,
        material: Material::SolidColor { color },
    });
    Some(bounds)
}

/// Emits one axis's high-contrast overlay scrollbar quads in Viz's
/// front-to-back order: thumb core → outer halo → optional hover track.
#[expect(
    clippy::too_many_arguments,
    reason = "forwards geometry, visual state, transform, clips, and pass output"
)]
fn emit_axis_scrollbar_quads(
    axis: AxisGeometry,
    opacity: f32,
    expanded: bool,
    to_target: Transform,
    clip_rect: Option<RectF>,
    outer_rounded_clip: Option<RRectF>,
    sorting_context_id: u32,
    out: &mut PassQuads,
) -> Option<RectF> {
    let mut covered: Option<RectF> = None;
    let mut merge = |r: Option<RectF>| {
        if let Some(r) = r {
            covered = Some(covered.map_or(r, |c| c.union(&r)));
        }
    };
    let core_color = if expanded {
        SCROLLBAR_THUMB_CORE_ACTIVE_COLOR
    } else {
        SCROLLBAR_THUMB_CORE_IDLE_COLOR
    };
    // Front-to-back: thumb core on top of outer contrast halo on top of hover track.
    merge(emit_capsule_quad(
        axis.thumb_rrect(),
        core_color,
        opacity,
        to_target,
        clip_rect,
        outer_rounded_clip,
        sorting_context_id,
        out,
    ));
    merge(emit_capsule_quad(
        axis.halo_rrect(),
        SCROLLBAR_THUMB_HALO_COLOR,
        opacity,
        to_target,
        clip_rect,
        outer_rounded_clip,
        sorting_context_id,
        out,
    ));
    if expanded {
        merge(emit_capsule_quad(
            axis.track_rrect(),
            SCROLLBAR_TRACK_COLOR,
            opacity,
            to_target,
            clip_rect,
            outer_rounded_clip,
            sorting_context_id,
            out,
        ));
    }
    covered
}

/// A group of what a frame draws into one pass: the root's, or an effect's
/// render surface's (cc's `RenderSurfaceImpl`), its layers and the render
/// surfaces in it in paint order.
struct Group {
    effect: EffectNodeId,
    items: Vec<Item>,
    /// The clip around all of it: those inside it, up to this one, are
    /// drawn in its pass; this one and those around it, on its quad.
    clip: ClipNodeId,
}

#[derive(Clone, Copy)]
enum Item {
    /// The tree's layer of this index.
    Layer(usize),
    /// The group of this index.
    Surface(usize),
}

/// Which effects have render surfaces and what each draws, the root's
/// group first (cc's `ComputeRenderSurfaceReason`, the conditional reasons
/// as Blink's `UpdateConditionalRenderSurfaceReasons` has them): an effect
/// controls the layers in it and the render surfaces, and what those
/// without one in it control. One of opacity 0, and all in it, isn't
/// drawn (cc's `EffectNode::is_drawn`).
fn render_surfaces(tree: &LayerTreeImpl) -> Vec<Group> {
    let effects = &tree.property_trees.effect;
    let drawn = drawn_effects(&tree.property_trees);
    let drawn_layer = |properties: &LayerProperties| drawn.get(properties.effect.0) == Some(&true);
    let mut controls = vec![0_u32; effects.len()];
    for layer in &tree.layers {
        let properties = layer.properties();
        if drawn_layer(&properties)
            && let Some(count) = controls.get_mut(properties.effect.0)
        {
            *count = count.saturating_add(1);
        }
    }
    let mut surface = vec![false; effects.len()];
    // Children before their parents; the root draws into the frame's
    // pass.
    for (index, node) in effects.iter().enumerate().skip(1).rev() {
        let count = controls.get(index).copied().unwrap_or(0);
        let has = drawn.get(index) == Some(&true)
            && match node.render_surface_reason {
                None => false,
                Some(RenderSurfaceReason::Opacity) => count >= 2,
                Some(_) => count >= 1,
            };
        if let Some(at) = surface.get_mut(index) {
            *at = has;
        }
        if let Some(parent) = node.parent.and_then(|p| controls.get_mut(p.0)) {
            *parent = parent.saturating_add(if has { 1 } else { count });
        }
    }
    // The groups, from the layers in paint order: each layer in its
    // effects' render surfaces, outermost first. An effect's layers are one
    // run (it is a stacking context, painted whole).
    let mut groups = vec![Group {
        effect: EffectNodeId::default(),
        items: Vec::new(),
        clip: ClipNodeId::default(),
    }];
    let mut open: Vec<usize> = vec![0];
    for (index, layer) in tree.layers.iter().enumerate() {
        let properties = layer.properties();
        if !drawn_layer(&properties) {
            continue;
        }
        let mut chain = Vec::new();
        let mut at = Some(properties.effect);
        while let Some(effect) = at {
            if surface.get(effect.0) == Some(&true) {
                chain.push(effect);
            }
            at = effects.get(effect.0).and_then(|node| node.parent);
        }
        chain.reverse();
        let kept = open
            .iter()
            .skip(1)
            .zip(&chain)
            .take_while(|(group, effect)| groups.get(**group).is_some_and(|g| g.effect == **effect))
            .count();
        open.truncate(kept.saturating_add(1));
        for &effect in chain.iter().skip(kept) {
            debug_assert!(
                !groups.iter().any(|g| g.effect == effect),
                "an effect's layers aren't one run"
            );
            let group = groups.len();
            groups.push(Group {
                effect,
                items: Vec::new(),
                clip: ClipNodeId::default(),
            });
            if let Some(parent) = open.last().and_then(|g| groups.get_mut(*g)) {
                parent.items.push(Item::Surface(group));
            }
            open.push(group);
        }
        if let Some(group) = open.last().and_then(|g| groups.get_mut(*g)) {
            group.items.push(Item::Layer(index));
        }
    }
    // Each render surface's clip: around its effect's and all in it, the
    // layers and the effects, whether those have render surfaces or not
    // (paint's `composited_effects` finds it so, not knowing which do).
    let trees = &tree.property_trees;
    let mut grouped: Vec<ClipNodeId> = effects.iter().map(|node| node.clip).collect();
    for layer in &tree.layers {
        let properties = layer.properties();
        let mut at = Some(properties.effect);
        while let Some(effect) = at {
            if let Some(clip) = grouped.get_mut(effect.0) {
                *clip = trees.common_clip(*clip, properties.clip);
            }
            at = effects.get(effect.0).and_then(|node| node.parent);
        }
    }
    for (index, node) in effects.iter().enumerate().skip(1).rev() {
        let (Some(inner), Some(parent)) = (grouped.get(index).copied(), node.parent) else {
            continue;
        };
        if let Some(clip) = grouped.get_mut(parent.0) {
            *clip = trees.common_clip(*clip, inner);
        }
    }
    for group in groups.iter_mut().skip(1) {
        if let Some(&clip) = grouped.get(group.effect.0) {
            group.clip = clip;
        }
    }
    groups
}

/// Whether each effect is drawn: not of opacity 0, nor in one (cc's
/// `EffectNode::is_drawn`); what is in one that isn't draws nothing, and
/// has no tiles rastered.
fn drawn_effects(trees: &PropertyTrees) -> Vec<bool> {
    let mut drawn = vec![true; trees.effect.len()];
    // A node's parent comes before it.
    for (index, node) in trees.effect.iter().enumerate() {
        let parent = node.parent.and_then(|p| drawn.get(p.0).copied());
        if let Some(at) = drawn.get_mut(index) {
            *at = node.opacity > 0.0 && parent.unwrap_or(true);
        }
    }
    drawn
}

/// What a frame is drawn from.
struct Drawing<'a> {
    tree: &'a LayerTreeImpl,
    offsets: &'a ScrollOffsets,
    /// The viewport's scroll offset, physical pixels.
    scroll: PointF,
    viewport: RectF,
    groups: Vec<Group>,
    container_scrollbars: Vec<ContainerScrollbarDraw>,
}

/// Activation dependencies and deadline collected from drawn [`SurfaceLayer`]s.
#[derive(Default)]
struct ActivationSync {
    dependencies: Vec<SurfaceId>,
    deadline_in_frames: Option<u32>,
}

impl ActivationSync {
    fn record(&mut self, surface_id: SurfaceId, deadline_in_frames: Option<u32>) {
        let Some(frames) = deadline_in_frames.filter(|&frames| frames > 0) else {
            return;
        };
        let clamped = frames.min(MAX_ACTIVATION_DEADLINE_IN_FRAMES);
        if !self.dependencies.contains(&surface_id)
            && self.dependencies.len() < MAX_ACTIVATION_DEPENDENCIES
        {
            self.dependencies.push(surface_id);
        }
        self.deadline_in_frames = Some(
            self.deadline_in_frames
                .map_or(clamped, |prev| prev.min(clamped)),
        );
    }

    fn merge(&mut self, other: Self) {
        for dep in other.dependencies {
            if !self.dependencies.contains(&dep)
                && self.dependencies.len() < MAX_ACTIVATION_DEPENDENCIES
            {
                self.dependencies.push(dep);
            }
        }
        if let Some(frames) = other.deadline_in_frames {
            self.deadline_in_frames = Some(
                self.deadline_in_frames
                    .map_or(frames, |prev| prev.min(frames)),
            );
        }
    }

    fn into_metadata(self) -> (Vec<SurfaceId>, u32) {
        if self.dependencies.is_empty() {
            (Vec::new(), 0)
        } else {
            (self.dependencies, self.deadline_in_frames.unwrap_or(0))
        }
    }
}

/// Remaining sub-pass slots before hitting [`protocol::viz::MAX_RENDER_PASSES`]
/// (one slot is always reserved for the root pass), and what they may cover
/// before [`MAX_RENDER_PASS_AREAS`]: infinite in a frame not known to be past
/// that.
#[derive(Clone, Copy)]
struct PassBudget {
    remaining: usize,
    area: f64,
    /// The viewport's, which a pass covers at most, but for what a filter
    /// adds: set apart for one until what is in it is drawn, for the passes in
    /// it to leave it that.
    whole: f64,
    flattened: usize,
}

impl PassBudget {
    /// What is left with `passes` more passes that cover `area`, if they are
    /// within it.
    fn take(mut self, passes: usize, area: f64) -> Option<Self> {
        self.remaining = self.remaining.checked_sub(passes)?;
        self.area -= area;
        (self.area >= 0.0).then_some(self)
    }
}

/// A pass's quads (front to back), their states, and activation dependencies
/// collected from drawn surface quads in the pass.
struct PassQuads {
    quads: Vec<DrawQuad>,
    states: Vec<SharedQuadState>,
    activation: ActivationSync,
}

impl Default for PassQuads {
    fn default() -> Self {
        Self {
            quads: Vec::new(),
            states: vec![SharedQuadState::default()],
            activation: ActivationSync::default(),
        }
    }
}

/// Where a pass is drawn from (cc's render surface's draw transform and
/// clip): what maps its pixels into the document's physical pixels and
/// back, and how clips are mapped into it.
#[derive(Clone, Copy)]
struct Target {
    to_document: Transform,
    from_document: Transform,
    /// Where clips are mapped from ([`DrawClips`]): the document's CSS px,
    /// then scaled by `scale` and moved back by `offset`; or its effect's
    /// space, then scaled by `scale`.
    space: ClipSpace,
    scale: Vector2dF,
    offset: PointF,
}

impl Target {
    /// The frame's pass: the viewport, scrolled by `scroll`.
    fn root(scale: f32, scroll: PointF) -> Self {
        Self {
            to_document: Transform::translate(f64::from(scroll.x), f64::from(scroll.y)),
            from_document: Transform::translate(f64::from(-scroll.x), f64::from(-scroll.y)),
            space: ClipSpace::Document,
            scale: Vector2dF::new(scale, scale),
            offset: scroll,
        }
    }

    /// An effect's render surface (cc's `RenderSurfaceImpl`): in its
    /// space, scaled to the screen by its scale along each axis (cc's
    /// surface contents scale, falling back to `device_scale_factor` when the
    /// transform has perspective); one only moved, the document's pixels
    /// moved by whole ones, so what is in it is drawn 1:1. `None` where it
    /// is flattened.
    fn surface(drawing: &Drawing<'_>, effect: &EffectNode) -> Option<Self> {
        let scale = drawing.tree.device_scale_factor;
        let fixed = if drawing.tree.property_trees.is_fixed(effect.transform) {
            drawing.scroll
        } else {
            PointF::new(0.0, 0.0)
        };
        let to_document = drawing
            .tree
            .property_trees
            .to_document(effect.transform, drawing.offsets);
        if let Some(at) = to_document.as_translation() {
            let offset = PointF::new(
                (at.x * scale).round() + fixed.x,
                (at.y * scale).round() + fixed.y,
            );
            return Some(Self {
                to_document: Transform::translate(f64::from(offset.x), f64::from(offset.y)),
                from_document: Transform::translate(f64::from(-offset.x), f64::from(-offset.y)),
                space: ClipSpace::Document,
                scale: Vector2dF::new(scale, scale),
                offset,
            });
        }
        let screen = Transform::translate(f64::from(fixed.x), f64::from(fixed.y))
            .then(&Transform::scale(f64::from(scale), f64::from(scale)))
            .then(&to_document);
        let contents = screen
            .scale_components_2d()
            .unwrap_or(Vector2dF::new(scale, scale));
        if !(contents.x > 0.0 && contents.y > 0.0) {
            return None;
        }
        let to_document = screen.then(&Transform::scale(
            1.0 / f64::from(contents.x),
            1.0 / f64::from(contents.y),
        ));
        let from_document = to_document
            .inverse()
            .or_else(|| to_document.inverse_2d_projection())?;
        Some(Self {
            from_document,
            to_document,
            space: ClipSpace::Node(effect.transform),
            scale: contents,
            offset: PointF::new(0.0, 0.0),
        })
    }

    /// `rect` of its clip space in its pixels (exactly, where the space is
    /// the document's).
    fn rect(&self, rect: RectF) -> RectF {
        match self.space {
            ClipSpace::Document => rect
                .scale(self.scale.x)
                .offset(-self.offset.x, -self.offset.y),
            ClipSpace::Node(_) => scale_rect(rect, self.scale),
        }
    }

    fn rrect(&self, rrect: RRectF) -> RRectF {
        RRectF {
            rect: self.rect(rrect.rect),
            radii: rrect
                .radii
                .map(|r| SizeF::new(r.width * self.scale.x, r.height * self.scale.y)),
        }
    }
}

/// The whole pixels `content` covers, a side at most the largest texture:
/// a render surface's output rect. `None` if it covers none.
fn pass_rect(content: RectF) -> Option<RectF> {
    let rect = content.enclosing();
    let finite = [rect.x, rect.y, rect.width, rect.height]
        .iter()
        .all(|v| v.is_finite());
    if !finite || rect.is_empty() {
        return None;
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "MAX_TEXTURE_SIZE, 16384, is an f32 exactly"
    )]
    let max = protocol::viz::MAX_TEXTURE_SIZE as f32;
    Some(RectF::new(
        rect.x,
        rect.y,
        rect.width.min(max),
        rect.height.min(max),
    ))
}

/// `filter` as Viz draws it on a render surface scaled by `scale` along
/// each axis from the filter's space (cc's `filters_scale`, which the
/// compositor applies here): an operation for each filter function, at
/// most [`MAX_FILTERS`](protocol::viz::MAX_FILTERS) (cc's are as many as
/// CSS has), of numbers Viz takes: a sigma at most the largest raster
/// draws with, the rest finite.
fn filter_operations(filter: &ImageFilter, scale: Vector2dF) -> Vec<FilterOperation> {
    fn push(filter: &ImageFilter, scale: Vector2dF, out: &mut Vec<FilterOperation>) {
        let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
        let sigma = |sigma: f32| {
            Vector2dF::new(
                (sigma * scale.x).clamp(0.0, MAX_BLUR_SIGMA),
                (sigma * scale.y).clamp(0.0, MAX_BLUR_SIGMA),
            )
        };
        let operation = match filter {
            ImageFilter::Chain(filters) => {
                for filter in filters.iter() {
                    push(filter, scale, out);
                }
                return;
            }
            ImageFilter::ColorMatrix(matrix) => FilterOperation::ColorMatrix(matrix.map(finite)),
            ImageFilter::Blur { sigma: s } => FilterOperation::Blur { sigma: sigma(*s) },
            ImageFilter::DropShadow {
                offset,
                sigma: s,
                color,
                shadow_only,
            } => FilterOperation::DropShadow {
                offset: Vector2dF::new(finite(offset.0 * scale.x), finite(offset.1 * scale.y)),
                sigma: sigma(*s),
                color: *color,
                shadow_only: *shadow_only,
            },
        };
        if out.len() < protocol::viz::MAX_FILTERS {
            out.push(operation);
        }
    }
    let mut out = Vec::new();
    push(filter, scale, &mut out);
    out
}

/// How far `filters` draw past what they filter, along each axis, in the
/// pixels they are in (cc's `FilterOperations::MapRect`): three sigmas of
/// a blur, and a shadow's offset too, each filter's from the last's.
fn filters_reach(filters: &[FilterOperation]) -> Vector2dF {
    let mut reach = Vector2dF::new(0.0, 0.0);
    for filter in filters {
        let (by, sigma) = match *filter {
            FilterOperation::ColorMatrix(_) => continue,
            FilterOperation::Blur { sigma } => (Vector2dF::new(0.0, 0.0), sigma),
            FilterOperation::DropShadow { offset, sigma, .. } => {
                (Vector2dF::new(offset.x.abs(), offset.y.abs()), sigma)
            }
        };
        reach.x += by.x + 3.0 * sigma.x;
        reach.y += by.y + 3.0 * sigma.y;
    }
    reach
}

/// `rect` grown by `reach` along each axis.
fn grow(rect: RectF, reach: Vector2dF) -> RectF {
    RectF::new(
        rect.x - reach.x,
        rect.y - reach.y,
        rect.width + 2.0 * reach.x,
        rect.height + 2.0 * reach.y,
    )
}

/// What of each layer the screen shows, in its physical pixels (cc's
/// `visible_layer_rect`, before it is mapped into the layer): which of its
/// tiles to raster first, or at all.
struct ShownRects<'a> {
    trees: &'a PropertyTrees,
    offsets: &'a ScrollOffsets,
    /// Maps the document's CSS px into them.
    to_screen: Transform,
    /// The clips asked for, there: most layers are in the same few.
    clips: HashMap<ClipNodeId, Option<RectF>>,
}

impl<'a> ShownRects<'a> {
    /// With the viewport scrolled by `scroll` (physical pixels).
    fn new(
        trees: &'a PropertyTrees,
        offsets: &'a ScrollOffsets,
        scroll: PointF,
        scale: f32,
    ) -> Self {
        Self {
            trees,
            offsets,
            to_screen: Transform::translate(f64::from(-scroll.x), f64::from(-scroll.y))
                .then(&Transform::scale(f64::from(scale), f64::from(scale))),
            clips: HashMap::new(),
        }
    }

    /// The bounds of `clip` alone, if it cuts anything. A pixel more on each
    /// side: Viz cuts to whole ones.
    fn clip(&mut self, clip: ClipNodeId) -> Option<RectF> {
        let Self {
            trees,
            offsets,
            to_screen,
            clips,
        } = self;
        *clips.entry(clip).or_insert_with(|| {
            let node = trees.clip.get(clip.0)?;
            let rect = node.rect?;
            let mut to = trees.to_document(node.transform, offsets);
            if trees.is_fixed(node.transform)
                && let Some(viewport) = offsets.get(&ElementId::VIEWPORT)
            {
                to = Transform::translate(f64::from(viewport.x), f64::from(viewport.y)).then(&to);
            }
            Some(map_rect(&to_screen.then(&to), rect).inset(-1.0))
        })
    }

    /// The clips around a layer of `properties` that cut what is seen of it,
    /// from the innermost. Not those around a filter that draws past what it
    /// filters: what they cut away of the layer, it spreads into them.
    fn clips_around(&self, properties: &LayerProperties) -> Vec<ClipNodeId> {
        let mut stop = None;
        let mut effect = Some(properties.effect);
        while let Some(node) = effect.and_then(|id| self.trees.effect.get(id.0)) {
            if node.filter.as_ref().is_some_and(|f| f.reach() > 0.0) {
                stop = Some(self.trees.common_clip(node.clip, properties.clip));
                break;
            }
            effect = node.parent;
        }
        let mut clips = Vec::new();
        let mut at = Some(properties.clip);
        while let Some(id) = at.filter(|_| at != stop) {
            clips.push(id);
            at = self.trees.clip.get(id.0).and_then(|node| node.parent);
        }
        clips
    }

    /// What of `viewport` shows a layer of `properties`: through its clips,
    /// and as far past it as the filters around the layer spread what is
    /// there.
    fn seen(&mut self, properties: &LayerProperties, viewport: RectF) -> RectF {
        let mut seen = self.grown(properties, viewport);
        for clip in self.clips_around(properties) {
            if let Some(clip) = self.clip(clip) {
                seen = seen.intersect(&clip);
            }
        }
        seen
    }

    /// `rect` with what the filters around a layer of `properties` spread
    /// into it.
    fn grown(&self, properties: &LayerProperties, rect: RectF) -> RectF {
        let Self {
            trees,
            offsets,
            to_screen,
            ..
        } = self;
        grown_by_filters(trees, offsets, properties.effect, to_screen, rect)
    }

    /// What of `interest`, the viewport and what is around it, to have ready
    /// of a layer of `properties`. Most are scrolled under their clips, and
    /// any of it may be next. One a clip is scrolled over (a background
    /// fixed to the viewport, as big as that however small its box is) isn't:
    /// what is as near the clip as that is big. A page of many such would
    /// hold as many viewports.
    fn near(&mut self, properties: &LayerProperties, interest: RectF) -> RectF {
        let mut near = self.grown(properties, interest);
        for id in self.clips_around(properties) {
            let over = self.trees.clip.get(id.0).is_some_and(|node| {
                // The viewport scrolls the document with no node of its own.
                (properties.fixed && !self.trees.is_fixed(node.transform))
                    || !self.trees.moves_with(properties.transform, node.transform)
            });
            if over && let Some(clip) = self.clip(id) {
                near = near.intersect(&RectF::new(
                    clip.x - clip.width,
                    clip.y - clip.height,
                    clip.width * 3.0,
                    clip.height * 3.0,
                ));
            }
        }
        near
    }
}

/// `rect`, in the pixels `to_pixels` maps the document's CSS px into,
/// grown by how far the filters of `effect` and those around it draw past
/// what they filter: each time mapped into the filter's space, grown there
/// and mapped back, the innermost first. Where what changed may be seen,
/// through them (cc's damage of a render surface, `MapRect`), and what may
/// be seen through them of what they filter, from a viewport (cc's
/// `ExpandClipForPixelMovingFilter`: it is drawn, so they spread it in).
fn grown_by_filters(
    trees: &PropertyTrees,
    offsets: &ScrollOffsets,
    effect: EffectNodeId,
    to_pixels: &Transform,
    mut rect: RectF,
) -> RectF {
    let mut at = Some(effect);
    while let Some(node) = at.and_then(|id| trees.effect.get(id.0)) {
        if let Some(filter) = &node.filter {
            let reach = filter.reach();
            let to = to_pixels.then(&trees.to_document(node.transform, offsets));
            if reach > 0.0
                && let Some(from) = to.inverse_2d_projection()
            {
                rect = rect.union(&map_rect(&to, map_rect(&from, rect).inset(-reach)));
            }
        }
        at = node.parent;
    }
    rect
}

impl Drawing<'_> {
    /// The opacity of the effects from `from` up to `to` (not with it),
    /// those without render surfaces between: what a quad drawn into
    /// `to`'s pass is faded by.
    fn opacity_between(&self, from: EffectNodeId, to: EffectNodeId) -> f32 {
        let effects = &self.tree.property_trees.effect;
        let mut opacity = 1.0;
        let mut at = Some(from);
        while let Some(effect) = at
            && effect != to
        {
            let node = effects.get(effect.0);
            opacity *= node.map_or(1.0, |node| node.opacity);
            at = node.and_then(|node| node.parent);
        }
        opacity
    }

    /// Appends the quads of `group` (of `self.groups`), front to back, to
    /// `out`, drawn from `target`: its layers' (`PictureLayerImpl::
    /// AppendQuads`, `SurfaceLayerImpl::AppendQuads`), and a quad for each
    /// render surface in it, whose pass goes into `passes` first. What it
    /// draws, in `target`'s pixels: where its mask layer is, if it has one,
    /// which clears only what is under its own quads.
    fn draw_group(
        &self,
        index: usize,
        target: &Target,
        out: &mut PassQuads,
        passes: &mut Vec<CompositorRenderPass>,
        budget: &mut PassBudget,
        resources: &mut Vec<TransferableResource>,
    ) -> RectF {
        let mut content = RectF::default();
        let Some(group) = self.groups.get(index) else {
            return content;
        };
        let add = |content: &mut RectF, rect: RectF, clip: Option<RectF>| {
            let rect = clip.map_or(rect, |clip| rect.intersect(&clip));
            if !rect.is_empty() {
                *content = if content.is_empty() {
                    rect
                } else {
                    content.union(&rect)
                };
            }
        };
        let mut mask: Option<RectF> = None;
        self.draw_container_scrollbars_at(
            index,
            group.items.len(),
            group,
            target,
            out,
            &mut content,
        );
        for (item_idx, item) in group.items.iter().enumerate().rev() {
            self.draw_container_scrollbars_at(index, item_idx, group, target, out, &mut content);
            match *item {
                Item::Layer(layer) => {
                    let Some(layer) = self.tree.layers.get(layer) else {
                        continue;
                    };
                    let drawn = self.draw_layer(layer, group, target, out, resources, false);
                    if layer.properties().blend_mode == BlendMode::DstIn {
                        let at = drawn.map_or(RectF::default(), |(rect, clip)| {
                            clip.map_or(rect, |clip| rect.intersect(&clip))
                        });
                        mask = Some(mask.map_or(at, |mask| mask.intersect(&at)));
                    } else if let Some((rect, clip)) = drawn {
                        add(&mut content, rect, clip);
                    }
                }
                // Drawn with what it masks ([`Self::draw_surface`]).
                Item::Surface(child) if self.is_backdrop_mask(child) => {}
                Item::Surface(child) => {
                    let drawn =
                        self.draw_surface(child, group, target, out, passes, budget, resources);
                    if let Some((rect, clip)) = drawn {
                        add(&mut content, rect, clip);
                    }
                }
            }
        }
        mask.map_or(content, |mask| content.intersect(&mask))
    }

    /// Whether group `index` is the mask of the one around it, which Viz
    /// masks with ([`RenderSurfaceReason::BackdropMask`]).
    fn is_backdrop_mask(&self, index: usize) -> bool {
        self.groups
            .get(index)
            .and_then(|group| self.tree.property_trees.effect.get(group.effect.0))
            .is_some_and(|e| e.render_surface_reason == Some(RenderSurfaceReason::BackdropMask))
    }

    /// Draws `index` and all its descendant surfaces inline into `parent`'s
    /// pass (`target`, `out`) without allocating any render pass. Used once a
    /// frame exhausts its [`PassBudget`]: per-surface effects (`filter`,
    /// `backdrop-filter`, mask, blend mode) degrade while visible layers keep
    /// their transforms, clips, opacity, and paint order.
    fn draw_group_flattened(
        &self,
        index: usize,
        parent: &Group,
        target: &Target,
        out: &mut PassQuads,
        resources: &mut Vec<TransferableResource>,
    ) -> RectF {
        let mut content = RectF::default();
        let Some(group) = self.groups.get(index) else {
            return content;
        };
        let add = |content: &mut RectF, rect: RectF, clip: Option<RectF>| {
            let rect = clip.map_or(rect, |clip| rect.intersect(&clip));
            if !rect.is_empty() {
                *content = if content.is_empty() {
                    rect
                } else {
                    content.union(&rect)
                };
            }
        };
        self.draw_container_scrollbars_at(
            index,
            group.items.len(),
            parent,
            target,
            out,
            &mut content,
        );
        for (item_idx, item) in group.items.iter().enumerate().rev() {
            self.draw_container_scrollbars_at(index, item_idx, parent, target, out, &mut content);
            match *item {
                Item::Layer(layer) => {
                    let Some(layer) = self.tree.layers.get(layer) else {
                        continue;
                    };
                    let drawn = self.draw_layer(layer, parent, target, out, resources, true);
                    if let Some((rect, clip)) = drawn {
                        add(&mut content, rect, clip);
                    }
                }
                Item::Surface(child) if self.is_backdrop_mask(child) => {}
                Item::Surface(child) => {
                    let rect = self.draw_group_flattened(child, parent, target, out, resources);
                    if !rect.is_empty() {
                        add(&mut content, rect, None);
                    }
                }
            }
        }
        content
    }

    /// Emits any container overlay scrollbars anchored at
    /// `(group_index, item_index)` into `pass_group`'s pass (`target`, `out`)
    /// and unions their bounds into `content`.
    fn draw_container_scrollbars_at(
        &self,
        group_index: usize,
        item_index: usize,
        pass_group: &Group,
        target: &Target,
        out: &mut PassQuads,
        content: &mut RectF,
    ) {
        if self.container_scrollbars.is_empty() {
            return;
        }
        let trees = &self.tree.property_trees;
        let scale = self.tree.device_scale_factor;
        let target_ctx = if pass_group.effect == EffectNodeId::default() {
            0
        } else {
            trees
                .effect
                .get(pass_group.effect.0)
                .and_then(|e| trees.transform.get(e.transform.0))
                .map_or(0, |n| n.sorting_context_id)
        };
        for bar in &self.container_scrollbars {
            if bar.group_index != group_index || bar.item_index != item_index {
                continue;
            }
            let Some(node) = trees.scroll.get(bar.scroll_index) else {
                continue;
            };
            if trees.is_backface_culled(node.transform, self.offsets)
                || trees.is_singular(node.transform, self.offsets)
            {
                continue;
            }
            let opacity = (bar.opacity * self.opacity_between(node.effect, pass_group.effect))
                .clamp(0.0, 1.0);
            if opacity <= 0.0 || !opacity.is_finite() {
                continue;
            }
            let node_to_doc = trees.to_document(node.transform, self.offsets);
            let fixed = if trees.is_fixed(node.transform) {
                self.scroll
            } else {
                PointF::new(0.0, 0.0)
            };
            let css_to_doc_px = match node_to_doc.as_translation() {
                Some(at) => Transform::translate(
                    f64::from((at.x * scale).round() + fixed.x),
                    f64::from((at.y * scale).round() + fixed.y),
                )
                .then(&Transform::scale(f64::from(scale), f64::from(scale))),
                None => Transform::translate(f64::from(fixed.x), f64::from(fixed.y))
                    .then(&Transform::scale(f64::from(scale), f64::from(scale)))
                    .then(&node_to_doc),
            };
            let to_target = match target.space {
                ClipSpace::Node(surface_transform)
                    if trees.is_fixed(node.transform) == trees.is_fixed(surface_transform) =>
                {
                    if let Some(rel) =
                        trees.to_ancestor(node.transform, surface_transform, self.offsets)
                    {
                        Transform::scale(f64::from(target.scale.x), f64::from(target.scale.y))
                            .then(&rel)
                    } else {
                        target.from_document.then(&css_to_doc_px)
                    }
                }
                _ => target.from_document.then(&css_to_doc_px),
            };
            if !to_target.is_finite() {
                continue;
            }
            let clip_id = if node.overflow_clip != ClipNodeId(0) {
                node.overflow_clip
            } else {
                node.clip
            };
            let clips = trees.draw_clips_relaxed(
                clip_id,
                pass_group.clip,
                node.transform,
                PointF::new(0.0, 0.0),
                target.space,
                self.offsets,
            );
            let clip_rect = clips.rect.map(|clip| target.rect(clip));
            if clip_rect.is_some_and(|c| c.is_empty()) {
                continue;
            }
            let outer_rounded = clips.rounded.map(|r| target.rrect(r));
            let node_ctx = trees
                .transform
                .get(node.transform.0)
                .map_or(0, |n| n.sorting_context_id);
            let sorting_context_id = if node_ctx != 0 && node_ctx != target_ctx {
                node_ctx
            } else {
                0
            };
            for axis in bar.geometry.axes() {
                if let Some(drawn) = emit_axis_scrollbar_quads(
                    axis,
                    opacity,
                    bar.expanded_axis == Some(axis.axis),
                    to_target,
                    clip_rect,
                    outer_rounded,
                    sorting_context_id,
                    out,
                ) {
                    let rect = clip_rect.map_or(drawn, |clip| drawn.intersect(&clip));
                    if !rect.is_empty() {
                        *content = if content.is_empty() {
                            rect
                        } else {
                            content.union(&rect)
                        };
                    }
                }
            }
        }
    }

    /// Appends `layer`'s quads, drawn from `target` into `group`'s pass, to
    /// `out`. What they cover in `target`'s pixels, and the scissor they are
    /// cut to there.
    fn draw_layer(
        &self,
        layer: &LayerImpl,
        group: &Group,
        target: &Target,
        out: &mut PassQuads,
        resources: &mut Vec<TransferableResource>,
        flattened: bool,
    ) -> Option<(RectF, Option<RectF>)> {
        let tree = self.tree;
        let scale = tree.device_scale_factor;
        let properties = layer.properties();
        // Mask layers (`BlendMode::DstIn`) rely on an isolated render surface
        // and would violate `InvalidFrameSinkMsg::RootBlendMode` or punch holes
        // into the parent pass if flattened inline.
        if flattened && properties.blend_mode != BlendMode::SrcOver {
            return None;
        }
        if tree
            .property_trees
            .is_backface_culled(properties.transform, self.offsets)
            || tree
                .property_trees
                .is_singular(properties.transform, self.offsets)
        {
            return None;
        }
        let quads = &mut out.quads;
        let contents_scale = layer.contents_scale(scale);
        let to_document = LayerTreeHostImpl::content_to_document(
            tree,
            self.offsets,
            &properties,
            self.scroll,
            contents_scale,
        );
        // Where it is on the screen: what of it is seen, through the
        // filters around it too.
        let on_screen = Transform::translate(f64::from(-self.scroll.x), f64::from(-self.scroll.y))
            .then(&to_document);
        // Flattened (scaled to nothing or edge-on): not drawn (cc skips it).
        let from_screen = on_screen.inverse_2d_projection()?;
        let seen = grown_by_filters(
            &tree.property_trees,
            self.offsets,
            properties.effect,
            &Transform::translate(f64::from(-self.scroll.x), f64::from(-self.scroll.y))
                .then(&Transform::scale(f64::from(scale), f64::from(scale))),
            self.viewport,
        );
        let visible = map_rect(&from_screen, seen);
        let to_target = match target.space {
            ClipSpace::Node(surface_transform)
                if properties.fixed == tree.property_trees.is_fixed(surface_transform) =>
            {
                if let Some(rel) = tree.property_trees.to_ancestor(
                    properties.transform,
                    surface_transform,
                    self.offsets,
                ) {
                    let rel_layer = rel.then(&Transform::translate(
                        f64::from(properties.origin.x),
                        f64::from(properties.origin.y),
                    ));
                    match rel_layer.as_translation() {
                        Some(at) if target.scale == contents_scale => Transform::translate(
                            f64::from(at.x) * f64::from(target.scale.x),
                            f64::from(at.y) * f64::from(target.scale.y),
                        ),
                        _ => Transform::scale(f64::from(target.scale.x), f64::from(target.scale.y))
                            .then(&rel_layer)
                            .then(&Transform::scale(
                                1.0 / f64::from(contents_scale.x),
                                1.0 / f64::from(contents_scale.y),
                            )),
                    }
                } else {
                    target.from_document.then(&to_document)
                }
            }
            _ => target.from_document.then(&to_document),
        };
        let clips = tree.property_trees.draw_clips(
            properties.clip,
            group.clip,
            properties.transform,
            properties.origin,
            target.space,
            self.offsets,
        );
        // The clips that keep the layer's axes but not the target's, in
        // its content space: its quads are cut to them.
        let cut = clips.in_layer.map(|r| scale_rect(r, contents_scale));
        let cut_to = |rect: RectF| cut.map_or(rect, |cut| rect.intersect(&cut));
        let clip_rect = clips.rect.map(|clip| target.rect(clip));
        let index = out.states.len();
        let layer_ctx = tree
            .property_trees
            .transform
            .get(properties.transform.0)
            .map_or(0, |n| n.sorting_context_id);
        let target_ctx = if group.effect == EffectNodeId::default() {
            0
        } else {
            tree.property_trees
                .effect
                .get(group.effect.0)
                .and_then(|e| tree.property_trees.transform.get(e.transform.0))
                .map_or(0, |n| n.sorting_context_id)
        };
        let sorting_context_id = if layer_ctx != 0 && layer_ctx != target_ctx {
            layer_ctx
        } else {
            0
        };
        let state = |layer_rect: RectF| SharedQuadState {
            quad_to_target_transform: to_target,
            quad_layer_rect: Some(cut_to(layer_rect)),
            clip_rect,
            // A rounded one among the clips: Viz cuts the quads to its
            // curves too.
            rounded_clip: clips.rounded.map(|r| target.rrect(r)),
            opacity: self.opacity_between(properties.effect, group.effect),
            blend_mode: properties.blend_mode,
            sorting_context_id,
        };
        let layer = match layer {
            LayerImpl::Picture(layer) => layer,
            // `SurfaceLayerImpl::AppendQuads`: one `SurfaceDrawQuad` in the
            // layer's bounds. Never crop `quad.rect` with `clips.in_layer`
            // because `SurfaceAggregator` shifts the child by `(rect.x, rect.y)`;
            // non-axis-aligned clips around a remote frame synthesize an
            // `AxisAlignment` render surface in `paint::layerize` instead.
            LayerImpl::Surface(layer) => {
                let bounds = layer.bounds;
                let size = SizeF::new(bounds.width * scale, bounds.height * scale);
                let rect = if to_target.as_translation().is_some() {
                    RectF::new(0.0, 0.0, size.width.round(), size.height.round())
                } else {
                    RectF::from_size(size)
                };
                debug_assert!(
                    flattened || clips.in_layer.is_none(),
                    "a surface layer cannot apply in_layer clip without shifting child origin"
                );
                if rect.is_empty() || rect.intersect(&visible).is_empty() {
                    return None;
                }
                out.states.push(state(rect));
                out.activation
                    .record(layer.surface_range.end, layer.deadline_in_frames);
                quads.push(DrawQuad {
                    rect,
                    shared_quad_state: index,
                    material: Material::Surface {
                        surface_range: layer.surface_range,
                        default_background_color: layer.background_color,
                    },
                });
                return Some((map_rect(&to_target, rect), clip_rect));
            }
            // `TextureLayerImpl::AppendQuads`: one quad, of the part of the
            // picture that is in the layer's clips.
            LayerImpl::Texture(layer) => {
                let texture = layer.layer.texture.as_ref()?;
                let bounds = scale_rect(RectF::from_size(layer.layer.bounds), contents_scale);
                let rect = cut_to(bounds);
                if rect.intersect(&visible).is_empty() {
                    return None;
                }
                let material = match texture {
                    Texture::Image { image, .. } => {
                        image.wait_until_sent();
                        let resource = layer.resource.as_ref()?;
                        resources.push(resource.clone());
                        let texels = Vector2dF::new(
                            resource.size.width as f32 / bounds.width,
                            resource.size.height as f32 / bounds.height,
                        );
                        Material::Texture {
                            resource_id: resource.id,
                            tex_coord_rect: scale_rect(rect, texels),
                            nearest_neighbor: layer.layer.nearest_neighbor,
                        }
                    }
                    Texture::Presented(crate::PresentedTexture { by, .. }) => Material::Presented {
                        by: *by,
                        uv_rect: part_of(&bounds, &rect),
                        nearest_neighbor: layer.layer.nearest_neighbor,
                    },
                };
                out.states.push(state(bounds));
                quads.push(DrawQuad {
                    rect,
                    shared_quad_state: index,
                    material,
                });
                return Some((map_rect(&to_target, rect), clip_rect));
            }
            // `VideoLayerImpl::AppendQuads`: one quad, of the part of the
            // picture that is in the layer's clips. It is in the picture's own
            // space, which is turned into the layer's.
            LayerImpl::Video(layer) => {
                let bounds = scale_rect(RectF::from_size(layer.bounds), contents_scale);
                let rect = cut_to(bounds);
                if rect.intersect(&visible).is_empty() {
                    return None;
                }
                let turn = layer.rotation.to_fill(bounds.size());
                let picture = RectF::from_size(layer.rotation.before(bounds.size()));
                let in_picture = map_rect(&turn.inverse()?, rect);
                out.states.push(SharedQuadState {
                    quad_to_target_transform: to_target.then(&turn),
                    quad_layer_rect: Some(in_picture),
                    ..state(bounds)
                });
                quads.push(DrawQuad {
                    rect: in_picture,
                    shared_quad_state: index,
                    material: Material::Video {
                        stream: layer.stream,
                        uv_rect: part_of(&picture, &in_picture),
                    },
                });
                return Some((map_rect(&to_target, rect), clip_rect));
            }
        };
        let (width, height) = layer.tiling.content_size;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "the content's size, an f32's rounded up in f64: back to the f32 it was"
        )]
        out.states
            .push(state(RectF::new(0.0, 0.0, width as f32, height as f32)));
        let mut covered: Option<RectF> = None;
        for tile in layer.tiling.tiles.values() {
            let Some(draw_info) = &tile.draw_info else {
                continue;
            };
            let drawn = cut_to(tile.content_rect);
            if drawn.is_empty() || drawn.intersect(&visible).is_empty() {
                continue;
            }
            // Outside its clips: a background fixed to the viewport is as big
            // as that, and its box may be small. Not by less than a pixel:
            // Viz cuts to whole ones.
            let past = |clip: RectF| {
                let near = clip.inset(-1.0);
                near.intersect(&map_rect(&to_target, drawn)).is_empty()
            };
            if clip_rect.is_some_and(past) {
                continue;
            }
            let material = match draw_info {
                TileDrawInfo::Resource(resource, _) => {
                    resources.push(resource.clone());
                    // Sampled bilinearly where the layer is turned or
                    // scaled (Viz samples the nearest texel where it is
                    // drawn 1:1), the borders reaching the neighbors'
                    // texels.
                    let raster = tile.raster_rect;
                    Material::Texture {
                        resource_id: resource.id,
                        tex_coord_rect: drawn.offset(-raster.x, -raster.y),
                        nearest_neighbor: false,
                    }
                }
                // Nothing to draw; but a mask's clear tile clears what is
                // under it (outside its paths).
                TileDrawInfo::SolidColor(color) | TileDrawInfo::OutOfMemory(color)
                    if color.a == 0 && properties.blend_mode == BlendMode::SrcOver =>
                {
                    continue;
                }
                TileDrawInfo::SolidColor(color) | TileDrawInfo::OutOfMemory(color) => {
                    Material::SolidColor { color: *color }
                }
            };
            covered = Some(covered.map_or(drawn, |c| c.union(&drawn)));
            quads.push(DrawQuad {
                rect: drawn,
                shared_quad_state: index,
                material,
            });
        }
        // What it paints on, a layer's bounds being up to a tile larger to each
        // side: a render surface is as big as what is in it. Not a mask's,
        // which clears all it is over.
        let painted = scale_rect(layer.layer.display_list.bounds(), contents_scale).enclosing();
        let covered = match properties.blend_mode {
            BlendMode::DstIn => covered?,
            _ => covered?.intersect(&painted),
        };
        Some((map_rect(&to_target, covered), clip_rect))
    }

    /// Draws the render surface of group `index` (in `parent`, drawn from
    /// `target`) into a pass of its own, which goes into `passes`, and
    /// appends the quad drawing it to `out`. What that quad covers in
    /// `target`'s pixels, and the scissor it is cut to there.
    ///
    /// Off-screen or empty surfaces are culled and release their reserved pass
    /// slot; once the [`PassBudget`] is spent, overflowing surfaces flatten
    /// inline into `parent`'s pass instead of exceeding Viz's limits.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors draw_group threading passes, budget, and resources cleanly"
    )]
    fn draw_surface(
        &self,
        index: usize,
        parent: &Group,
        target: &Target,
        out: &mut PassQuads,
        passes: &mut Vec<CompositorRenderPass>,
        budget: &mut PassBudget,
        resources: &mut Vec<TransferableResource>,
    ) -> Option<(RectF, Option<RectF>)> {
        let trees = &self.tree.property_trees;
        let group = self.groups.get(index)?;
        let effect = trees.effect.get(group.effect.0)?;
        let surface = Target::surface(self, effect)?;
        // What Viz masks it with once it is filtered: a pass of its own, in
        // the same space.
        let mask = group.items.iter().rev().find_map(|item| match *item {
            Item::Surface(child) if self.is_backdrop_mask(child) => Some(child),
            _ => None,
        });
        let (own_passes, set_apart) = match mask {
            Some(_) => (2, 2.0 * budget.whole),
            None => (1, budget.whole),
        };
        let flatten = |budget: &mut PassBudget, out: &mut PassQuads, resources: &mut Vec<_>| {
            budget.flattened = budget.flattened.saturating_add(1);
            let rect = self.draw_group_flattened(index, parent, target, out, resources);
            (!rect.is_empty()).then_some((rect, None))
        };
        let Some(next) = budget.take(own_passes, set_apart) else {
            return flatten(budget, out, resources);
        };
        let budget_before = *budget;
        let passes_before = passes.len();
        let resources_before = resources.len();
        *budget = next;
        let mut drawn = PassQuads::default();
        let content = self.draw_group(index, &surface, &mut drawn, passes, budget, resources);
        // What its filter draws, past what was drawn too (cc's render
        // surface's content rect, through `FilterOperations::MapRect`):
        // room for Viz's blur to spread into, clear at the texture's edges.
        let filters = effect
            .filter
            .as_ref()
            .map(|filter| filter_operations(filter, surface.scale))
            .unwrap_or_default();
        let backdrop_filters = effect
            .backdrop_filter
            .as_ref()
            .map(|filter| filter_operations(filter, surface.scale))
            .unwrap_or_default();
        // Those that keep its axes but not the target's: in its pixels.
        let effect_to_surface = match surface.space {
            ClipSpace::Node(_) => {
                Transform::scale(f64::from(surface.scale.x), f64::from(surface.scale.y))
            }
            ClipSpace::Document => {
                let effect_fixed = if trees.is_fixed(effect.transform) {
                    self.scroll
                } else {
                    PointF::new(0.0, 0.0)
                };
                surface
                    .from_document
                    .then(&Transform::translate(
                        f64::from(effect_fixed.x),
                        f64::from(effect_fixed.y),
                    ))
                    .then(&Transform::scale(
                        f64::from(self.tree.device_scale_factor),
                        f64::from(self.tree.device_scale_factor),
                    ))
                    .then(&trees.to_document(effect.transform, self.offsets))
            }
        };
        let backdrop_filter_bounds = (!backdrop_filters.is_empty())
            .then_some(effect.backdrop_filter_bounds)
            .flatten()
            .map(|bounds| match surface.space {
                ClipSpace::Node(_) => surface.rrect(bounds),
                ClipSpace::Document => RRectF {
                    rect: map_rect(&effect_to_surface, bounds.rect),
                    radii: bounds
                        .radii
                        .map(|r| SizeF::new(r.width * surface.scale.x, r.height * surface.scale.y)),
                },
            });
        // Union `backdrop_filter_bounds` before expanding by `filters_reach`
        // because an element's own `filter` applies to the composite of its
        // filtered backdrop and foreground.
        let content = match backdrop_filter_bounds {
            Some(bounds) if !bounds.rect.is_empty() => {
                if content.is_empty() {
                    bounds.rect
                } else {
                    content.union(&bounds.rect)
                }
            }
            _ => content,
        };
        let content = if content.is_empty() {
            content
        } else {
            grow(content, filters_reach(&filters))
        };
        let mut mask_drawn = PassQuads::default();
        // Of the mask, what is over that: none, and nothing is seen.
        let mask = mask.map(|mask| {
            let at = self.draw_group(mask, &surface, &mut mask_drawn, passes, budget, resources);
            (self.pass_id(mask), pass_rect(at.intersect(&content)))
        });
        let (Some(output_rect), None | Some((_, Some(_)))) = (pass_rect(content), &mask) else {
            passes.truncate(passes_before);
            resources.truncate(resources_before);
            *budget = budget_before;
            return None;
        };
        let to_target = match (target.space, surface.space) {
            (ClipSpace::Node(parent_transform), ClipSpace::Node(child_transform))
                if trees.is_fixed(child_transform) == trees.is_fixed(parent_transform) =>
            {
                if let Some(rel) =
                    trees.to_ancestor(child_transform, parent_transform, self.offsets)
                {
                    match rel.as_translation() {
                        Some(at) if target.scale == surface.scale => Transform::translate(
                            f64::from(at.x) * f64::from(target.scale.x),
                            f64::from(at.y) * f64::from(target.scale.y),
                        ),
                        _ => Transform::scale(f64::from(target.scale.x), f64::from(target.scale.y))
                            .then(&rel)
                            .then(&Transform::scale(
                                1.0 / f64::from(surface.scale.x),
                                1.0 / f64::from(surface.scale.y),
                            )),
                    }
                } else {
                    target.from_document.then(&surface.to_document)
                }
            }
            _ => target.from_document.then(&surface.to_document),
        };
        let clips = trees.draw_clips(
            group.clip,
            parent.clip,
            effect.transform,
            PointF::new(0.0, 0.0),
            target.space,
            self.offsets,
        );
        let rect = match clips.in_layer {
            Some(cut) => output_rect.intersect(&map_rect(&effect_to_surface, cut)),
            None => output_rect,
        };
        let clip_rect = clips.rect.map(|clip| target.rect(clip));
        let target_rect = map_rect(&to_target, rect);
        let clipped_in_target = clip_rect.map_or(target_rect, |clip| target_rect.intersect(&clip));
        if rect.is_empty() || clipped_in_target.is_empty() {
            passes.truncate(passes_before);
            resources.truncate(resources_before);
            *budget = budget_before;
            return None;
        }
        // Cull surfaces completely outside the viewport (expanded by ancestor
        // pixel-moving filters) so off-screen elements never consume pass slots
        // or allocate offscreen textures.
        let scale = self.tree.device_scale_factor;
        let doc_to_screen =
            Transform::translate(f64::from(-self.scroll.x), f64::from(-self.scroll.y))
                .then(&Transform::scale(f64::from(scale), f64::from(scale)));
        let seen = match effect.parent {
            Some(parent_effect) => grown_by_filters(
                trees,
                self.offsets,
                parent_effect,
                &doc_to_screen,
                self.viewport,
            ),
            None => self.viewport,
        };
        let on_screen = Transform::translate(f64::from(-self.scroll.x), f64::from(-self.scroll.y))
            .then(&target.to_document);
        if map_rect(&on_screen, clipped_in_target)
            .intersect(&seen)
            .is_empty()
        {
            passes.truncate(passes_before);
            resources.truncate(resources_before);
            *budget = budget_before;
            return None;
        }
        budget.area += set_apart;
        let of_mask = mask.and_then(|(_, rect)| rect).map_or(0.0, pass_area);
        let Some(next) = budget.take(0, pass_area(output_rect) + of_mask) else {
            passes.truncate(passes_before);
            resources.truncate(resources_before);
            *budget = budget_before;
            return flatten(budget, out, resources);
        };
        *budget = next;
        let backdrop_mask = mask.and_then(|(id, output_rect)| {
            let output_rect = output_rect?;
            passes.push(CompositorRenderPass {
                filters: Vec::new(),
                backdrop_filters: Vec::new(),
                backdrop_filter_bounds: None,
                backdrop_mask: None,
                id,
                output_rect,
                damage_rect: output_rect,
                shared_quad_state_list: mask_drawn.states,
                quad_list: mask_drawn.quads,
            });
            Some(id)
        });
        let id = self.pass_id(index);
        passes.push(CompositorRenderPass {
            filters,
            backdrop_filters,
            backdrop_filter_bounds,
            backdrop_mask,
            id,
            output_rect,
            damage_rect: output_rect,
            shared_quad_state_list: drawn.states,
            quad_list: drawn.quads,
        });
        let surface_ctx = trees
            .transform
            .get(effect.transform.0)
            .map_or(0, |n| n.sorting_context_id);
        let parent_ctx = if parent.effect == EffectNodeId::default() {
            0
        } else {
            trees
                .effect
                .get(parent.effect.0)
                .and_then(|e| trees.transform.get(e.transform.0))
                .map_or(0, |n| n.sorting_context_id)
        };
        let sorting_context_id = if surface_ctx != 0 && surface_ctx != parent_ctx {
            surface_ctx
        } else {
            0
        };
        let index = out.states.len();
        out.states.push(SharedQuadState {
            quad_to_target_transform: to_target,
            quad_layer_rect: Some(rect),
            clip_rect,
            rounded_clip: clips.rounded.map(|r| target.rrect(r)),
            opacity: effect.opacity
                * effect
                    .parent
                    .map_or(1.0, |p| self.opacity_between(p, parent.effect)),
            // Nothing is under it to mix it with in the root's pass.
            blend_mode: if parent.effect == EffectNodeId::default() {
                BlendMode::SrcOver
            } else {
                effect.blend_mode
            },
            sorting_context_id,
        });
        out.quads.push(DrawQuad {
            rect,
            shared_quad_state: index,
            material: Material::RenderPass { render_pass_id: id },
        });
        out.activation.merge(drawn.activation);
        Some((target_rect, clip_rect))
    }

    /// The pass that group `index` is drawn into: its effect's own, as Viz
    /// keeps its texture while frames have it.
    fn pass_id(&self, index: usize) -> RenderPassId {
        let effect = self.groups.get(index).map_or(0, |group| group.effect.0);
        RenderPassId(u64::try_from(effect).map_or(u64::MAX, |e| e.saturating_add(2)))
    }
}

/// The scale a picture layer's tiles are rastered at along each axis
/// (cc's `PictureLayerImpl::UpdateIdealScales`): how much its space is
/// scaled on the screen, the device's scale with it
/// (`LayerImpl::GetIdealContentsScale`), the larger of the two no more
/// than 5 times the other (`GetPreferredRasterScale`), between a pixel
/// across its shorter side (`MinimumContentsScale`) and 10000
/// (`kMaxIdealContentsScale`), its size at it within an `i32`
/// (`MaximumContentsScale`). A layer only moved is at the device's scale,
/// exactly, and so is one whose scale is another in the next frame
/// ([`crate::TransformNode::will_change_transform`]), which is drawn from the
/// same tiles until it stops (cc's `ShouldAdjustRasterScale`). The scroll and
/// sticky offsets only move, so it is the same wherever they are.
fn ideal_contents_scale(
    trees: &PropertyTrees,
    properties: &LayerProperties,
    bounds: SizeF,
    device_scale_factor: f32,
) -> Vector2dF {
    let to_document = trees.to_document(properties.transform, &ScrollOffsets::default());
    let device = Vector2dF::new(device_scale_factor, device_scale_factor);
    if to_document.as_translation().is_some() || trees.will_change_transform(properties.transform) {
        return device;
    }
    let Some(scales) = Transform::scale(
        f64::from(device_scale_factor),
        f64::from(device_scale_factor),
    )
    .then(&to_document)
    .scale_components_2d() else {
        // Perspective transform: fall back to device_scale_factor (cc's
        // `ComputeTransform2dScaleComponents` fallback) to prevent near-camera
        // tile explosion and per-frame re-raster on 3D animations.
        return device;
    };
    if !(scales.x > 0.0 && scales.y > 0.0 && scales.x.is_finite() && scales.y.is_finite()) {
        // Flattened (not drawn) or not a number.
        return device;
    }
    let cap = (5.0 * scales.x.min(scales.y)).min(scales.x.max(scales.y));
    let shorter = bounds.width.min(bounds.height);
    let least = if shorter >= 1.0 { 1.0 / shorter } else { 1.0 };
    #[expect(
        clippy::cast_precision_loss,
        reason = "i32::MAX as f32 is a little over it: what is wanted is a scale under it"
    )]
    let most = (i32::MAX as f32 / bounds.width.max(bounds.height).max(1.0)).min(10_000.0);
    let fit = |v: f32| v.min(cap).clamp(least, most.max(least));
    Vector2dF::new(fit(scales.x), fit(scales.y))
}

/// Where `part` is in `whole`, whose sides are 1.
fn part_of(whole: &RectF, part: &RectF) -> RectF {
    let along = |start: f32, size: f32, at: f32| ((at - start) / size).clamp(0.0, 1.0);
    let left = along(whole.x, whole.width, part.x);
    let top = along(whole.y, whole.height, part.y);
    let right = along(whole.x, whole.width, part.right());
    let bottom = along(whole.y, whole.height, part.bottom());
    RectF::new(left, top, right - left, bottom - top)
}

/// The videos `frame` draws.
fn videos_of(frame: &CompositorFrame) -> HashSet<VideoStreamId> {
    let quads = frame.render_pass_list.iter().flat_map(|p| &p.quad_list);
    quads
        .filter_map(|quad| match quad.material {
            Material::Video { stream, .. } => Some(stream),
            _ => None,
        })
        .collect()
}

/// Keeps a frame's videos within what Viz takes ([`MAX_VIDEO_STREAMS`]), as
/// [`fit_to_limits`] does its quads.
fn fit_videos_to_limit(passes: &mut [CompositorRenderPass]) {
    let mut left = MAX_VIDEO_STREAMS;
    for pass in passes {
        pass.quad_list.retain(|quad| match quad.material {
            Material::Video { .. } => {
                let fits = left > 0;
                left = left.saturating_sub(1);
                fits
            }
            _ => true,
        });
    }
}

/// Keeps a frame's quads (front to back) and their states within what Viz
/// takes ([`protocol::viz::MAX_QUADS`]): the ones furthest back are left
/// out (Chromium has no such limit: it draws no quads of one buffer), and
/// a state no quad left is of goes, so there are no more of them than
/// quads, and one.
fn fit_to_limits(passes: &mut [CompositorRenderPass]) {
    use protocol::viz::MAX_QUADS;
    let (quads, states) = passes.iter().fold((0_usize, 0_usize), |(q, s), pass| {
        (
            q.saturating_add(pass.quad_list.len()),
            s.saturating_add(pass.shared_quad_state_list.len()),
        )
    });
    if quads <= MAX_QUADS && states <= MAX_QUADS.saturating_add(1) {
        return;
    }
    tracing::warn!(
        quads,
        states,
        "compositor: more quads than Viz takes: the ones furthest back are left out"
    );
    // What each pass may keep, in the frame's order: the root last, so the
    // passes it draws keep theirs first.
    let (mut quads_left, mut states_left) = (MAX_QUADS, MAX_QUADS.saturating_add(1));
    for pass in passes.iter_mut() {
        let quads = &mut pass.quad_list;
        let states = &mut pass.shared_quad_state_list;
        quads.truncate(quads_left.min(states_left.saturating_sub(1)));
        let mut kept: Vec<SharedQuadState> = vec![SharedQuadState::default()];
        let mut moved = HashMap::new();
        for quad in quads.iter_mut() {
            let at = *moved.entry(quad.shared_quad_state).or_insert_with(|| {
                kept.push(
                    states
                        .get(quad.shared_quad_state)
                        .copied()
                        .unwrap_or_default(),
                );
                kept.len().saturating_sub(1)
            });
            quad.shared_quad_state = at;
        }
        quads_left = quads_left.saturating_sub(quads.len());
        states_left = states_left.saturating_sub(kept.len());
        *states = kept;
    }
}

/// A tile to raster, as [`assign_tile_memory`] looked at it.
struct Planned {
    params: PlaybackParams,
    ops: Vec<usize>,
    /// Of one color, if its ops tell (none drawing in it, or an opaque
    /// fill over it): what rastering it would come to.
    predicted: Option<Color>,
    /// Only this of it is rastered.
    part: Option<PartOfTile>,
}

impl Planned {
    /// How `tile` of `layer` is rastered: only what changed of it, if what it
    /// was is there and that isn't most of it.
    fn new(layer: &PictureLayerImpl, tile: &Tile) -> Self {
        let list = &layer.layer.display_list;
        let params = |content_rect| PlaybackParams {
            content_rect,
            contents_scale: layer.tiling.contents_scale,
            clear_color: layer.clear_color(),
        };
        let raster = tile.raster_rect;
        let whole = params(raster);
        let ops = raster::ops_for(list, &whole);
        let predicted =
            list.color_if_solid_in_rect(&ops, raster, whole.contents_scale, whole.clear_color);
        let invalidated = tile.invalidated.as_ref().filter(|_| predicted.is_none());
        let part = invalidated.and_then(|Invalidated { was, rect }| {
            let (rect, content_rect) = part_to_draw(raster, *rect)?;
            let of = was.mailbox();
            Some((TilePart { of, rect }, params(content_rect)))
        });
        match part {
            Some((part, params)) => Self {
                ops: raster::ops_for(list, &params),
                params,
                predicted,
                part: Some(PartOfTile {
                    part,
                    tile_size: raster::playback_size(&whole),
                }),
            },
            None => Self {
                params: whole,
                ops,
                predicted,
                part: None,
            },
        }
    }
}

/// Scope of a tile preparation pass (`cc::TilePriorityBin`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrepareTilesMode {
    /// Raster visible and offscreen prepaint tiles across the full interest rect.
    FullInterest,
    /// Raster only tiles intersecting the visible viewport (plus filter spread),
    /// retaining already-rastered tiles across the full interest rect.
    VisibleOnly,
    /// Raster at most this many nearest-to-viewport unrastered tiles on the
    /// active tree during an idle background slice.
    PrepaintChunk(usize),
}

/// `TileManager::AssignGpuMemoryToTiles`: gives tile memory to the
/// picture layers' tiles nearest the visible rect (each layer's, in its
/// content space: `visible`, `None` for a layer not drawn), the visible
/// ones first, up to `limits` (the visible ones' bytes and images to its
/// `visible`, with the prepaint after them to its `total`), until a tile
/// doesn't fit;
/// each one after it is over (cc's eviction of the lowest priorities),
/// smaller or not: let go, and drawn in its layer's background color if
/// visible (`OOM_MODE`). One that fits again is rastered again. A tile takes its
/// texels' bytes, its borders' with them, and an image; one of one color takes none:
/// one not rastered yet is looked at first (its ops), so one its ops tell
/// is of one color takes none either, rather than a tile's worth. The
/// tiles to raster, by layer and tile, with what was looked at, and what
/// the tiles that fit hold.
/// Merges `incoming` decode requests into `out`, deduplicating by
/// `(image.id, image.frame_index)` and respecting `raster::MAX_COLLECTED_IMAGES`.
fn merge_decode_requests(
    out: &mut Vec<raster::ImageDecodeRequest>,
    index_by_key: &mut HashMap<(u64, u32), usize>,
    incoming: impl IntoIterator<Item = raster::ImageDecodeRequest>,
) {
    for req in incoming {
        let key = (req.image.id, req.image.frame_index);
        if let Some(&idx) = index_by_key.get(&key) {
            if let Some(existing) = out.get_mut(idx) {
                for target in req.targets {
                    existing.merge_target(target);
                }
            }
            continue;
        }
        if out.len() >= raster::MAX_COLLECTED_IMAGES {
            break;
        }
        let idx = out.len();
        out.push(req);
        index_by_key.insert(key, idx);
    }
}

/// Counts bytes and shared images actually held by materialized
/// `TileDrawInfo::Resource` tiles in `layers` (used when an idle prepaint
/// chunk defers rastering to predecode images asynchronously).
fn actual_tile_memory(layers: &[LayerImpl], visible: &[Option<RectF>]) -> TileMemory {
    let mut mem = TileMemory::default();
    for (layer, vis) in layers.iter().zip(visible) {
        let LayerImpl::Picture(layer) = layer else {
            continue;
        };
        let vis = vis.unwrap_or_default();
        for tile in layer.tiling.tiles.values() {
            if !tile.holds_image() {
                continue;
            }
            let held = tile.image_held();
            if !tile.content_rect.intersect(&vis).is_empty() {
                mem.visible = mem.visible.plus(held);
            } else {
                mem.prepaint = mem.prepaint.plus(held);
            }
        }
    }
    mem
}

type TileKey = (usize, (u64, u64));

fn assign_tile_memory(
    layers: &mut [LayerImpl],
    visible: &[Option<RectF>],
    nearest: &[RectF],
    limits: TileMemoryLimits,
    include_hidden_unrastered: bool,
    prepared: &mut TilesPrepared,
) -> (HashMap<TileKey, Planned>, Vec<TileKey>, TileMemory) {
    let mut wanted = Vec::new();
    let mut planned = HashMap::new();
    for (index, ((layer, visible), nearest)) in layers.iter().zip(visible).zip(nearest).enumerate()
    {
        let LayerImpl::Picture(layer) = layer else {
            continue;
        };
        let Some(visible) = *visible else {
            continue;
        };
        for (&key, tile) in &layer.tiling.tiles {
            let r = tile.content_rect;
            // Touching the visible rect (0 away) isn't in it.
            let shown = !r.intersect(&visible).is_empty();
            let mut bytes = tile.image_held().bytes;
            match tile.draw_info {
                Some(TileDrawInfo::SolidColor(_)) => continue,
                Some(TileDrawInfo::Resource(..)) => {}
                None | Some(TileDrawInfo::OutOfMemory(_)) => {
                    if include_hidden_unrastered || shown {
                        let plan = Planned::new(layer, tile);
                        if plan.predicted.is_some() {
                            bytes = 0;
                        }
                        planned.insert((index, key), plan);
                    } else if tile.invalidated.is_none() {
                        // Not yet, and it holds nothing.
                        continue;
                    }
                }
            }
            wanted.push((!shown, distance_between(r, *nearest), index, key, bytes));
        }
    }
    // The visible first, then the nearest; the same order every time among
    // those as near.
    wanted.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(a.1.total_cmp(&b.1))
            .then(a.2.cmp(&b.2))
            .then(a.3.cmp(&b.3))
    });
    let mut order = Vec::new();
    let mut held = TileMemory::default();
    let mut full = false;
    for (hidden, _, index, key, bytes) in wanted {
        let Some(LayerImpl::Picture(layer)) = layers.get_mut(index) else {
            continue;
        };
        let clear_color = layer.clear_color();
        let Some(tile) = layer.tiling.tiles.get_mut(&key) else {
            continue;
        };
        // One of no pixels fits however full it is. A visible one fits in
        // what the visible take; one prepainted, in what all of them do,
        // the visible first.
        let (used, limit) = if hidden {
            (held.total(), limits.total)
        } else {
            (held.visible, limits.visible)
        };
        let tile_held = Held {
            bytes,
            images: usize::from(bytes > 0),
        };
        full = full || !used.fits(tile_held, limit);
        // One that fits is rastered as planned (one out of memory too:
        // its raster takes the place of its color).
        if !full || bytes == 0 {
            let part = if hidden {
                &mut held.prepaint
            } else {
                &mut held.visible
            };
            *part = part.plus(tile_held);
            if planned.contains_key(&(index, key)) {
                order.push((index, key));
            }
            continue;
        }
        prepared.over_budget = prepared.over_budget.saturating_add(1);
        planned.remove(&(index, key));
        tile.draw_info = (!hidden).then_some(TileDrawInfo::OutOfMemory(clear_color));
        tile.invalidated = None;
    }
    // A tile a part of which is drawn is there twice till it is: where there is
    // no room for that, all of it is, and what it was goes first.
    let mut both = held.total();
    for &(index, key) in &order {
        let Some(plan) = planned.get_mut(&(index, key)) else {
            continue;
        };
        let Some(LayerImpl::Picture(layer)) = layers.get_mut(index) else {
            continue;
        };
        let Some(tile) = layer.tiling.tiles.get_mut(&key) else {
            continue;
        };
        if plan.part.is_none() {
            // It isn't needed for this one.
            tile.invalidated = None;
        } else if both.fits(tile.image_held(), limits.total) {
            both = both.plus(tile.image_held());
        } else {
            tile.invalidated = None;
            let tile = tile.clone();
            *plan = Planned::new(layer, &tile);
        }
    }
    (planned, order, held)
}

/// How far apart `a` and `b` are, across and down (0 if they touch or
/// overlap): cc's Manhattan distance of a tile to the visible rect.
fn distance_between(a: RectF, b: RectF) -> f32 {
    let across = (b.x - a.right()).max(a.x - b.right()).max(0.0);
    let down = (b.y - a.bottom()).max(a.y - b.bottom()).max(0.0);
    across + down
}

/// Whether every quad and clip of `pass` is somewhere: none of NaN or of
/// infinity (Viz takes them, and draws nothing of them).
fn drawn_where_it_is(pass: &CompositorRenderPass) -> bool {
    let finite = |r: &RectF| [r.x, r.y, r.width, r.height].iter().all(|v| v.is_finite());
    pass.quad_list.iter().all(|q| finite(&q.rect))
        && pass
            .shared_quad_state_list
            .iter()
            .all(|s| s.clip_rect.as_ref().is_none_or(finite) && s.opacity.is_finite())
}

fn sub(a: PointF, b: PointF) -> PointF {
    PointF::new(a.x - b.x, a.y - b.y)
}

#[cfg(test)]
mod tests {
    use crate::DocumentId;
    use std::sync::{Arc, Mutex};

    use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
    use gfx::{Color, RectF, Size, SizeF, VideoRotation};
    use protocol::viz::{CompositorFrame, LocalSurfaceId, Material, Presenter};
    use protocol::webgl::WebGlContextId;

    use crate::{
        ClipNode, ClipNodeId, ElementId, LayerId, LayerProperties, LayerTreeHost,
        LayerTreeSettings, PictureLayer, PropertyTrees, ScrollNode, ScrollOffsets, ScrollTreeNode,
        SingleThreadProxy, TransformNode, TransformNodeId,
    };

    use super::{LayerImpl, TileDrawInfo};
    use crate::fake_gpu::FakeGpu;
    use crate::gpu_raster::GpuRaster;

    /// Past the tile memory, the tiles nearest the viewport are kept: the
    /// visible ones first, and of those, those that fit; the visible ones
    /// that don't are drawn in the layer's background color, and rastered
    /// once they fit; the others aren't rastered.
    #[test]
    fn the_tiles_nearest_the_viewport_take_the_tile_memory() {
        // 64px tiles, all of them of more than one color (the dots):
        // 16 KiB each. They start 62px apart (their borders overlap), the
        // first at 0 and the next at 63: a 250px wide layer is four
        // across, and a 249x124 viewport shows rows 0 and 1 of them; the
        // interest rect reaches rows 0 to 5.
        const TILE: u64 = 64 * 64 * 4;
        let (mut host, frames) = host();
        let mut list = DisplayItemList::new();
        dots(&mut list, 250.0, 640.0);
        list.finalize();
        host.set_root_layer(PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(250.0, 640.0),
            display_list: Arc::new(list),
            contents_opaque: true,
            background_color: Color::rgb(0, 0, 255),
            invalidation: None,
            properties: Default::default(),
        });
        let drawn = |frames: &Mutex<Vec<CompositorFrame>>| {
            let frames = frames.lock().unwrap();
            let frame = frames.last().unwrap();
            let mut textures = 0;
            let mut background = Vec::new();
            let pass = frame.root_pass().unwrap();
            for quad in &pass.quad_list {
                match quad.material {
                    Material::Texture { .. } => textures += 1,
                    Material::SolidColor { color } => {
                        assert_eq!(color, Color::rgb(0, 0, 255));
                        let at = drawn_at(pass, quad);
                        background.push((at.x, at.y));
                    }
                    Material::Surface { .. } => panic!("no surface"),
                    Material::RenderPass { .. } => panic!("no render pass"),
                    Material::Video { .. } => panic!("no video"),
                    Material::Presented { .. } => panic!("no canvas"),
                }
            }
            background.sort_by(|a, b| a.partial_cmp(b).unwrap());
            (textures, background, frame.resource_list.len())
        };

        // The visible ones, and no more.
        host.set_tile_memory_limit(8 * TILE);
        host.set_viewport_rect_and_scale(Size::new(249, 124), 1.0, LocalSurfaceId::default());
        assert!(host.composite().is_some());
        let prepared = host.host_impl().tiles_prepared();
        assert_eq!((prepared.rastered, prepared.over_budget), (8, 16));
        assert_eq!(drawn(&frames), (8, Vec::new(), 8));

        // Not all the visible ones: the first five (by row, then column)
        // are kept, the others drawn in the background color.
        let (mut host, frames) = self::host();
        let mut list = DisplayItemList::new();
        dots(&mut list, 250.0, 640.0);
        list.finalize();
        host.set_root_layer(PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(250.0, 640.0),
            display_list: Arc::new(list),
            contents_opaque: true,
            background_color: Color::rgb(0, 0, 255),
            invalidation: None,
            properties: Default::default(),
        });
        host.set_tile_memory_limit(5 * TILE);
        host.set_viewport_rect_and_scale(Size::new(249, 124), 1.0, LocalSurfaceId::default());
        assert!(host.composite().is_some());
        let prepared = host.host_impl().tiles_prepared();
        assert_eq!((prepared.rastered, prepared.over_budget), (5, 19));
        assert_eq!(
            drawn(&frames),
            (5, vec![(63.0, 63.0), (125.0, 63.0), (187.0, 63.0)], 5)
        );

        // With the memory for them, they are rastered.
        host.set_tile_memory_limit(8 * TILE);
        host.set_viewport_rect_and_scale(Size::new(249, 124), 1.0, LocalSurfaceId::default());
        host.set_needs_commit();
        assert!(host.composite().is_some());
        let prepared = host.host_impl().tiles_prepared();
        assert_eq!((prepared.rastered, prepared.kept), (3, 5));
        assert_eq!(drawn(&frames), (8, Vec::new(), 8));

        // Nearest by distance, not by place: scrolled to rows 3 and 4 of a
        // layer twice as wide as the viewport, the visible eight are kept,
        // not the first rows' nor those of the visible rows off to the side.
        let (mut host, frames) = self::host();
        let mut list = DisplayItemList::new();
        dots(&mut list, 498.0, 640.0);
        list.finalize();
        host.set_root_layer(PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(498.0, 640.0),
            display_list: Arc::new(list),
            contents_opaque: true,
            background_color: Color::rgb(0, 0, 255),
            invalidation: None,
            properties: Default::default(),
        });
        host.set_tile_memory_limit(8 * TILE);
        host.set_viewport_rect_and_scale(Size::new(249, 124), 1.0, LocalSurfaceId::default());
        host.set_root_scroll_offset(gfx::PointF::new(0.0, 187.0));
        assert!(host.composite().is_some());
        let prepared = host.host_impl().tiles_prepared();
        assert_eq!(prepared.rastered, 8);
        assert_eq!(drawn(&frames), (8, Vec::new(), 8));
    }

    /// Once a tile doesn't fit, none after it does, though smaller: the
    /// half-wide tile at the layer's edge, touching the visible rect, would
    /// fit the half a tile left, but comes after a visible one that didn't.
    #[test]
    fn once_a_tile_is_over_the_ones_after_it_are() {
        const TILE: u64 = 64 * 64 * 4;
        let (mut host, _frames) = host();
        let mut list = DisplayItemList::new();
        // The fifth column is half a tile's texels: 248 to 280.
        dots(&mut list, 280.0, 640.0);
        list.finalize();
        host.set_root_layer(PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(280.0, 640.0),
            display_list: Arc::new(list),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        });
        host.set_tile_memory_limit(7 * TILE + TILE / 2);
        host.set_viewport_rect_and_scale(Size::new(249, 124), 1.0, LocalSurfaceId::default());
        assert!(host.composite().is_some());
        // Rows 0 to 5, five across: the eighth visible one, and the 22
        // that aren't visible.
        let prepared = host.host_impl().tiles_prepared();
        assert_eq!((prepared.rastered, prepared.over_budget), (7, 23));
    }

    /// A 250x640 layer of dots: four 64px tiles across, every one of more
    /// than one color (16 KiB each); a 249x124 viewport shows rows 0 and 1
    /// of them, and the interest rect reaches rows 0 to 5.
    fn dotted() -> PictureLayer {
        let mut list = DisplayItemList::new();
        dots(&mut list, 250.0, 640.0);
        list.finalize();
        PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(250.0, 640.0),
            display_list: Arc::new(list),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        }
    }

    /// The tile memory limit is the process's: a local root's visible
    /// tiles get what the other local roots' visible ones leave (what they
    /// prepaint doesn't keep them out), its prepaint what all of theirs
    /// leave. One whose prepaint is over once another's visible tiles came
    /// lets it go at its next preparation.
    #[test]
    fn a_local_roots_visible_tiles_take_what_the_others_prepaint() {
        use super::{Held, TileMemory};
        const TILE: u64 = 64 * 64 * 4;
        let tiles = |n: usize| Held {
            bytes: u64::try_from(n).unwrap() * TILE,
            images: n,
        };
        let open = || {
            let (mut host, _frames) = host();
            host.set_root_layer(dotted());
            host.set_tile_memory_limit(16 * TILE);
            host.set_viewport_rect_and_scale(Size::new(249, 124), 1.0, LocalSurfaceId::default());
            host
        };
        // Alone, its eight visible tiles and eight of the others.
        let mut first = open();
        assert!(first.composite().is_some());
        assert_eq!(
            first.host_impl().tile_memory(),
            TileMemory {
                visible: tiles(8),
                prepaint: tiles(8),
            }
        );
        // Another's visible tiles all fit, in what the first prepainted;
        // it prepaints none.
        let mut second = open();
        second
            .host_impl_mut()
            .set_others_tile_memory(first.host_impl().tile_memory());
        assert!(second.composite().is_some());
        assert_eq!(second.host_impl().tiles_prepared().rastered, 8);
        assert_eq!(
            second.host_impl().tile_memory(),
            TileMemory {
                visible: tiles(8),
                prepaint: tiles(0),
            }
        );
        // A third's visible tiles get what the others' visible ones leave:
        // none.
        let mut third = open();
        third.host_impl_mut().set_others_tile_memory(
            first
                .host_impl()
                .tile_memory()
                .plus(second.host_impl().tile_memory()),
        );
        assert!(third.composite().is_some());
        assert_eq!(third.host_impl().tiles_prepared().rastered, 0);
        assert_eq!(third.host_impl().tile_memory(), TileMemory::default());
        // The first, told, lets its prepaint go when next it prepares.
        let others = second.host_impl().tile_memory();
        first.host_impl_mut().set_others_tile_memory(others);
        assert!(first.host_impl().needs_prepaint());
        first.host_impl_mut().prepare_prepaint_chunk(4);
        assert_eq!(
            first.host_impl().tile_memory(),
            TileMemory {
                visible: tiles(8),
                prepaint: tiles(0),
            }
        );
        // Told the same again, it has nothing to do.
        first.host_impl_mut().set_others_tile_memory(others);
        assert!(!first.host_impl().needs_prepaint());
    }

    /// Tiles with pixels are no more than the image limit, as their bytes
    /// are no more than the tile memory, the process's too: a visible one
    /// past it is drawn in its layer's background color, and another local
    /// root's visible tiles get what the others' visible ones leave. One
    /// told it is over lets its prepaint go.
    #[test]
    fn tiles_with_pixels_are_no_more_than_the_image_limit() {
        use super::{Held, TileMemory};
        const TILE: u64 = 64 * 64 * 4;
        let tiles = |n: usize| Held {
            bytes: u64::try_from(n).unwrap() * TILE,
            images: n,
        };
        let open = || {
            let gpu = FakeGpu::default();
            let (mut host, _frames) = host_with(gpu.images.clone());
            host.set_root_layer(dotted());
            host.host_impl_mut().set_tile_image_limit(12);
            host.set_viewport_rect_and_scale(Size::new(249, 124), 1.0, LocalSurfaceId::default());
            (host, gpu)
        };
        // Its eight visible tiles, and four of the sixteen around them.
        let (mut first, first_gpu) = open();
        assert!(first.composite().is_some());
        assert_eq!(first_gpu.alive(), 12);
        assert_eq!(first.host_impl().tiles_prepared().over_budget, 12);
        assert_eq!(
            first.host_impl().tile_memory(),
            TileMemory {
                visible: tiles(8),
                prepaint: tiles(4),
            }
        );
        // Another's: what the first's visible tiles leave, four.
        let (mut second, second_gpu) = open();
        second
            .host_impl_mut()
            .set_others_tile_memory(first.host_impl().tile_memory());
        assert!(second.composite().is_some());
        assert_eq!(second_gpu.alive(), 4);
        assert_eq!(
            second.host_impl().tile_memory(),
            TileMemory {
                visible: tiles(4),
                prepaint: tiles(0),
            }
        );
        // The first, told, lets its prepaint go.
        let others = second.host_impl().tile_memory();
        first.host_impl_mut().set_others_tile_memory(others);
        assert!(first.host_impl().needs_prepaint());
        first.host_impl_mut().prepare_prepaint_chunk(4);
        assert_eq!(first_gpu.alive(), 8);
    }

    /// Hidden, a local root lets go of its tiles (their shared images
    /// with them) and rasters none for a commit; shown again, they are
    /// rastered before it draws.
    #[test]
    fn a_hidden_local_root_holds_no_tiles() {
        use super::TileMemory;
        let gpu = FakeGpu::default();
        let (mut host, frames) = host_with(gpu.images.clone());
        host.set_root_layer(dotted());
        host.set_viewport_rect_and_scale(Size::new(249, 124), 1.0, LocalSurfaceId::default());
        assert!(host.composite().is_some());
        assert_eq!(gpu.alive(), 24);
        host.host_impl_mut().set_visible(false);
        assert_eq!(gpu.alive(), 0);
        assert_eq!(host.host_impl().tile_memory(), TileMemory::default());
        host.set_needs_commit();
        host.composite();
        assert_eq!(host.host_impl().tiles_prepared().rastered, 0);
        assert_eq!(gpu.alive(), 0);
        host.host_impl_mut().set_visible(true);
        // Prepared again before a threaded compositor draws, though not
        // scrolled since the commit that prepared none.
        assert!(host.host_impl_mut().prepare_tiles_visible_if_scrolled());
        assert_eq!(gpu.alive(), 8);
        assert!(host.composite().is_some());
        assert_eq!(gpu.alive(), 24);
        let frames = frames.lock().unwrap();
        let pass = frames.last().unwrap().root_pass().unwrap();
        let textures = pass
            .quad_list
            .iter()
            .filter(|q| matches!(q.material, Material::Texture { .. }))
            .count();
        assert_eq!(textures, 8);
    }

    /// How far a tile is from the visible rect: across and down added up,
    /// none touching or within it.
    #[test]
    fn a_tiles_distance_is_across_and_down() {
        let visible = RectF::new(100.0, 100.0, 50.0, 50.0);
        let at = |x, y| super::distance_between(RectF::new(x, y, 10.0, 10.0), visible);
        assert_eq!(at(120.0, 120.0), 0.0, "within");
        assert_eq!(at(150.0, 120.0), 0.0, "touching");
        assert_eq!(at(170.0, 120.0), 20.0, "right");
        assert_eq!(at(60.0, 120.0), 30.0, "left");
        assert_eq!(at(120.0, 180.0), 30.0, "below");
        assert_eq!(at(120.0, 70.0), 20.0, "above");
        assert_eq!(at(170.0, 180.0), 50.0, "both");
    }

    /// A tile of one color takes no tile memory, though not rastered yet:
    /// its ops tell first. With a tile's worth for eight visible tiles of
    /// which one alone draws anything, that one is rastered, wherever it
    /// is among them.
    #[test]
    fn tiles_of_one_color_take_no_tile_memory() {
        const TILE: u64 = 64 * 64 * 4;
        let one_dot = || {
            let mut list = DisplayItemList::new();
            // In the last visible tile (row 1, column 3) alone.
            list.push_op(PaintOp::DrawRect {
                rect: RectF::new(193.0, 65.0, 1.0, 1.0),
                flags: PaintFlags::fill(Color::BLACK),
            });
            list.finalize();
            PictureLayer {
                id: LayerId(1),
                bounds: SizeF::new(250.0, 640.0),
                display_list: Arc::new(list),
                contents_opaque: true,
                background_color: Color::WHITE,
                invalidation: None,
                properties: Default::default(),
            }
        };
        let (mut host, frames) = host();
        host.set_root_layer(one_dot());
        host.set_tile_memory_limit(TILE);
        host.set_viewport_rect_and_scale(Size::new(249, 124), 1.0, LocalSurfaceId::default());
        assert!(host.composite().is_some());
        assert_eq!(host.host_impl().tiles_prepared().over_budget, 0);
        let frames = frames.lock().unwrap();
        let frame = frames.last().unwrap();
        assert_eq!(frame.resource_list.len(), 1);
        let pass = frame.root_pass().unwrap();
        let textured: Vec<_> = pass
            .quad_list
            .iter()
            .filter(|q| matches!(q.material, Material::Texture { .. }))
            .map(|q| (drawn_at(pass, q).x, drawn_at(pass, q).y))
            .collect();
        assert_eq!(textured, [(187.0, 63.0)]);
        drop(frames);
        // Not even that one fits: it alone is over, not the tiles of one
        // color after it (a new tab's: none told of one color yet).
        let (mut host, _frames) = self::host();
        host.set_root_layer(one_dot());
        host.set_tile_memory_limit(TILE / 2);
        host.set_viewport_rect_and_scale(Size::new(249, 124), 1.0, LocalSurfaceId::default());
        assert!(host.composite().is_some());
        assert_eq!(host.host_impl().tiles_prepared().over_budget, 1);
    }

    /// A commit lets the active tree's tiles it doesn't take over go
    /// before the new ones are rastered: the raster is synchronous, and
    /// the active tree isn't drawn again, so the two never hold a layer's
    /// tiles at once.
    #[test]
    fn a_commit_lets_the_tiles_it_doesnt_keep_go_before_it_rasters() {
        let gpu = FakeGpu::default();
        let (mut host, _frames) = host_with(gpu.images.clone());
        let layer = |invalidation: Option<Vec<RectF>>| {
            let mut list = DisplayItemList::new();
            dots(&mut list, 250.0, 640.0);
            list.finalize();
            PictureLayer {
                id: LayerId(1),
                bounds: SizeF::new(250.0, 640.0),
                display_list: Arc::new(list),
                contents_opaque: true,
                background_color: Color::WHITE,
                invalidation: invalidation.map(Arc::from),
                properties: Default::default(),
            }
        };
        host.set_root_layer(layer(None));
        host.set_viewport_rect_and_scale(Size::new(249, 124), 1.0, LocalSurfaceId::default());
        assert!(host.composite().is_some());
        // The interest rect's: rows 0 to 5, four across.
        assert_eq!(gpu.alive(), 24);
        // All of it changed: every tile is rastered again.
        host.set_root_layer(layer(Some(vec![RectF::new(0.0, 0.0, 250.0, 640.0)])));
        assert!(host.composite().is_some());
        assert_eq!(gpu.made(), 48);
        assert_eq!(gpu.alive(), 24);
        assert_eq!(
            gpu.most_alive(),
            24,
            "the old ones while the new ones were made"
        );
    }

    /// More quads than Viz takes: the ones furthest back (last) are left
    /// out, and the states no quad left is of, and what is left is a frame
    /// Viz takes, each quad with the state it had.
    #[test]
    fn a_frame_keeps_within_what_viz_takes() {
        use protocol::viz::{
            CompositorFrameMetadata, CompositorRenderPass, DrawQuad, MAX_QUADS, RenderPassId,
            SharedQuadState,
        };
        let state = |x: f32| SharedQuadState {
            clip_rect: Some(RectF::new(x, 0.0, 1.0, 1.0)),
            ..SharedQuadState::default()
        };
        // Clipped layers of no quads, then as many quads as Viz takes and
        // ten more, in turn of two states.
        let mut states: Vec<_> = (0..MAX_QUADS + 5).map(|i| state(i as f32)).collect();
        let (a, b) = (MAX_QUADS + 3, MAX_QUADS + 4);
        let mut quads: Vec<_> = (0..MAX_QUADS + 10)
            .map(|i| DrawQuad {
                rect: RectF::new(i as f32, 0.0, 1.0, 1.0),
                shared_quad_state: if i % 2 == 0 { a } else { b },
                material: Material::SolidColor {
                    color: Color::WHITE,
                },
            })
            .collect();
        let before = quads.clone();
        let had = states.clone();
        // One pass of them.
        let fit = |quads: &mut Vec<DrawQuad>, states: &mut Vec<SharedQuadState>| {
            let area = RectF::new(0.0, 0.0, 8.0, 8.0);
            let mut passes = [CompositorRenderPass {
                filters: Vec::new(),
                backdrop_filters: Vec::new(),
                backdrop_filter_bounds: None,
                backdrop_mask: None,
                id: RenderPassId(1),
                output_rect: area,
                damage_rect: area,
                shared_quad_state_list: std::mem::take(states),
                quad_list: std::mem::take(quads),
            }];
            super::fit_to_limits(&mut passes);
            let [pass] = passes;
            *quads = pass.quad_list;
            *states = pass.shared_quad_state_list;
        };
        fit(&mut quads, &mut states);
        assert_eq!(quads.len(), MAX_QUADS);
        for (kept, was) in quads.iter().zip(&before) {
            assert_eq!(kept.rect, was.rect);
            assert_eq!(states[kept.shared_quad_state], had[was.shared_quad_state]);
        }
        let area = RectF::new(0.0, 0.0, 8.0, 8.0);
        let frame = CompositorFrame {
            metadata: CompositorFrameMetadata {
                device_scale_factor: 1.0,
                frame_token: 1,
                root_background_color: Color::WHITE,
                ..Default::default()
            },
            resource_list: Vec::new(),
            render_pass_list: vec![CompositorRenderPass {
                filters: Vec::new(),
                backdrop_filters: Vec::new(),
                backdrop_filter_bounds: None,
                backdrop_mask: None,
                id: RenderPassId(1),
                output_rect: area,
                damage_rect: area,
                shared_quad_state_list: states,
                quad_list: quads,
            }],
            hit_test: None,
        };
        assert_eq!(frame.check(false), Ok(()));

        // States past them alone (clipped layers of no tile drawn): the
        // quads stay, each with its state.
        let mut quads = before[..3].to_vec();
        let mut states = had.clone();
        fit(&mut quads, &mut states);
        assert_eq!(quads.len(), 3);
        assert!(states.len() <= 4, "{} states", states.len());
        for (kept, was) in quads.iter().zip(&before) {
            assert_eq!(states[kept.shared_quad_state], had[was.shared_quad_state]);
        }

        // Within them, nothing changes.
        let mut quads = before[..3].to_vec();
        let mut states = had.clone();
        states.truncate(MAX_QUADS + 1);
        for quad in &mut quads {
            quad.shared_quad_state = 7;
        }
        let (quads_were, states_were) = (quads.clone(), states.clone());
        fit(&mut quads, &mut states);
        assert_eq!(quads, quads_were);
        assert_eq!(states, states_were);
    }

    fn host() -> (
        LayerTreeHost<SingleThreadProxy>,
        Arc<Mutex<Vec<CompositorFrame>>>,
    ) {
        host_with(LayerTreeSettings::default().shared_images)
    }

    /// Where `quad` of `pass` is drawn, in the target's pixels: its rect
    /// mapped by its state's matrix.
    fn drawn_at(
        pass: &protocol::viz::CompositorRenderPass,
        quad: &protocol::viz::DrawQuad,
    ) -> RectF {
        pass.shared_quad_state_list[quad.shared_quad_state]
            .quad_to_target_transform
            .map_rect(quad.rect)
    }

    fn host_with(
        gpu: Arc<crate::SharedImages>,
    ) -> (
        LayerTreeHost<SingleThreadProxy>,
        Arc<Mutex<Vec<CompositorFrame>>>,
    ) {
        host_with_threads(gpu, 1)
    }

    fn host_with_threads(
        gpu: Arc<crate::SharedImages>,
        num_raster_threads: usize,
    ) -> (
        LayerTreeHost<SingleThreadProxy>,
        Arc<Mutex<Vec<CompositorFrame>>>,
    ) {
        let frames = Arc::new(Mutex::new(Vec::new()));
        let sink = frames.clone();
        let host = LayerTreeHost::new_single_threaded(
            LayerTreeSettings {
                default_tile_size: 64,
                shared_images: gpu,
                num_raster_threads,
                ..Default::default()
            },
            Box::new(move |_id: LocalSurfaceId, f: CompositorFrame| sink.lock().unwrap().push(f)),
        );
        (host, frames)
    }

    #[test]
    fn tiles_cover_visible_layer() {
        let gpu = FakeGpu::default();
        let (mut host, frames) = host_with(gpu.images.clone());
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 50.0, 50.0),
            flags: PaintFlags::fill(Color::rgb(255, 0, 0)),
        });
        dots(&mut list, 100.0, 300.0);
        list.finalize();
        host.set_root_layer(PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(100.0, 300.0),
            display_list: Arc::new(list),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        });
        // 2x scale: layer is 200x600 physical; viewport 150x100 physical.
        host.set_viewport_rect_and_scale(Size::new(150, 100), 2.0, LocalSurfaceId::default());
        assert_eq!(host.composite(), Some(1));

        let frames = frames.lock().unwrap();
        let frame = &frames[0];
        let pass = frame.root_pass().unwrap();
        // Visible tiles, 62 apart after the first's 63: columns 0..3 (0,
        // 63, 125) x rows 0..2 (0, 63) = 6.
        assert_eq!(pass.quad_list.len(), 6);
        assert_eq!(frame.resource_list.len(), 6);
        assert_eq!(frame.size_in_pixels(), Size::new(150, 100));
        // Tiles are full-size except at the layer edge (x = 187, not visible).
        let last_col = pass
            .quad_list
            .iter()
            .find(|q| drawn_at(pass, q).x == 125.0)
            .unwrap();
        assert_eq!(last_col.rect.width, 62.0);
        let Material::Texture { resource_id, .. } = pass.quad_list[0].material else {
            panic!("expected texture quad");
        };
        let res = frame
            .resource_list
            .iter()
            .find(|r| r.id == resource_id)
            .unwrap();
        // Top-left tile: red rect (0..100 physical) covers it entirely.
        assert_eq!(
            &gpu.pixels(res.shared_image.mailbox)[0..4],
            &[255, 0, 0, 255]
        );
    }

    #[test]
    fn a_tile_is_one_color_if_every_pixel_is_opaque_and_the_same_or_none_is_there() {
        let solid = |pixels: &[[u8; 4]]| TileDrawInfo::solid_color(pixels.as_flattened());
        let red = [255, 0, 0, 255];
        assert_eq!(solid(&[red, red, red]), Some(Color::rgb(255, 0, 0)));
        assert_eq!(solid(&[[0; 4], [0; 4]]), Some(Color::TRANSPARENT));
        assert_eq!(solid(&[red, red, [0, 0, 255, 255]]), None, "two colors");
        assert_eq!(solid(&[red, [0; 4]]), None, "partly transparent");
        // Translucent: unpremultiplied, it might not draw back the same.
        let translucent = [64, 0, 0, 128];
        assert_eq!(solid(&[translucent, translucent]), None);
        assert_eq!(solid(&[]), None);
    }

    /// Tiles of one color keep no pixels and are drawn as solid color
    /// quads; transparent ones aren't drawn; the others are rastered.
    #[test]
    fn tiles_of_one_color_are_drawn_as_solid_color_quads() {
        let (mut host, frames) = host();
        // 64px tiles at 1x, 62 apart: the red rect fills the first
        // column's texels (0 to 64); the second's (62 to 126) have red at
        // their edge, which their borders reach, and are rastered; the
        // third column of the translucent layer (from 124) is empty.
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 64.0, 128.0),
            flags: PaintFlags::fill(Color::rgb(255, 0, 0)),
        });
        list.finalize();
        host.set_root_layer(PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(128.0, 128.0),
            display_list: Arc::new(list),
            contents_opaque: false,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        });
        host.set_viewport_rect_and_scale(Size::new(128, 128), 1.0, LocalSurfaceId::default());
        host.composite();
        let frames = frames.lock().unwrap();
        let pass = frames[0].root_pass().unwrap();
        let materials: Vec<(f32, f32, Material)> = pass
            .quad_list
            .iter()
            .map(|q| (drawn_at(pass, q).x, drawn_at(pass, q).y, q.material))
            .collect();
        let red = Material::SolidColor {
            color: Color::rgb(255, 0, 0),
        };
        for y in [0.0, 63.0, 125.0] {
            assert!(materials.contains(&(0.0, y, red)), "{materials:?}");
            assert!(
                matches!(
                    materials.iter().find(|m| (m.0, m.1) == (63.0, y)),
                    Some((_, _, Material::Texture { .. }))
                ),
                "{materials:?}"
            );
        }
        // The empty ones at 125, not drawn.
        assert_eq!(materials.len(), 6, "{materials:?}");
        assert_eq!(frames[0].resource_list.len(), 3);
        assert_eq!(host.host_impl().resident_tiles(), 9, "all nine kept");
    }

    /// A tile of one color is kept like another, until something it is in
    /// changes.
    #[test]
    fn a_tile_of_one_color_is_kept_until_it_changes() {
        let (mut host, _frames) = host();
        // Two tiles of 64 across, 62 apart: 125 wide.
        host.set_viewport_rect_and_scale(Size::new(125, 125), 1.0, LocalSurfaceId::default());
        let layer = |invalidation: Option<&[RectF]>| {
            let mut list = DisplayItemList::new();
            // A rounded rect with no rounding: of one color once rastered,
            // which its ops don't tell.
            list.push_op(PaintOp::DrawRRect {
                rrect: gfx::RRectF::uniform(RectF::new(0.0, 0.0, 125.0, 125.0), 0.0),
                flags: PaintFlags::fill(Color::rgb(255, 0, 0)),
            });
            list.finalize();
            PictureLayer {
                id: LayerId(1),
                bounds: SizeF::new(125.0, 125.0),
                display_list: Arc::new(list),
                contents_opaque: true,
                background_color: Color::WHITE,
                invalidation: invalidation.map(Arc::from),
                properties: Default::default(),
            }
        };
        draw(&mut host, layer(None));
        let prepared = host.host_impl().tiles_prepared();
        assert_eq!((prepared.rastered, prepared.solid), (4, 4));
        // Those that came out one color are counted like the others.
        assert_eq!(prepared.gpu, 4);
        // Another display list, changed in the first tile only.
        draw(&mut host, layer(Some(&[RectF::new(10.0, 10.0, 5.0, 5.0)])));
        let prepared = host.host_impl().tiles_prepared();
        assert_eq!((prepared.rastered, prepared.kept), (1, 3));
    }

    /// The tiles rastered are counted by whether a renderer that fills on
    /// the GPU could have drawn them.
    #[test]
    fn tiles_are_counted_by_what_only_a_cpu_draws() {
        let (mut host, _frames) = host();
        host.set_viewport_rect_and_scale(Size::new(128, 128), 1.0, LocalSurfaceId::default());
        // Four tiles of 64: a small rect in each, so none is one color; an
        // image in the second, what only a CPU clears in the third, both in the
        // fourth.
        let mut list = DisplayItemList::new();
        let image = |x: f32, y: f32| PaintOp::DrawImage {
            image: gfx::ImageData::decoded(Size::new(1, 1), vec![255, 0, 0, 255]),
            src: None,
            dst: RectF::new(x, y, 4.0, 4.0),
            filter: compositor_paint::FilterQuality::Low,
            flags: None,
        };
        let cleared = |x: f32, y: f32| PaintOp::DrawRect {
            rect: RectF::new(x, y, 12.0, 4.0),
            flags: PaintFlags {
                blend_mode: compositor_paint::BlendMode::Clear,
                ..PaintFlags::fill(Color::BLACK)
            },
        };
        for (x, y) in [(10.0, 10.0), (74.0, 10.0), (10.0, 74.0), (74.0, 74.0)] {
            list.push_op(PaintOp::DrawRect {
                rect: RectF::new(x, y, 4.0, 4.0),
                flags: PaintFlags::fill(Color::BLACK),
            });
        }
        list.push_op(image(84.0, 10.0));
        list.push_op(image(84.0, 84.0));
        list.push_op(cleared(20.0, 84.0));
        list.push_op(cleared(84.0, 94.0));
        list.finalize();
        draw(
            &mut host,
            PictureLayer {
                id: LayerId(1),
                bounds: SizeF::new(128.0, 128.0),
                display_list: Arc::new(list),
                contents_opaque: true,
                background_color: Color::WHITE,
                invalidation: None,
                properties: Default::default(),
            },
        );
        let prepared = host.host_impl().tiles_prepared();
        assert_eq!((prepared.rastered, prepared.solid), (4, 0));
        assert_eq!(prepared.gpu, 2);
    }

    /// A tile whose ops tell its color isn't rastered: one no op draws in
    /// comes to the color its layer is cleared to, one an opaque fill
    /// covers to the fill's, as rastering it would have; not if the clear
    /// color is translucent, or the ops don't tell.
    #[test]
    fn a_tile_outside_the_content_is_not_rastered() {
        // A 124x124 layer at 1.5x: 186px, 3x3 tiles of 64px, 62 apart
        // (their borders overlap). A red rect from 117,15 to 123.75,150: in
        // the middle column, and within a pixel of the last one's texels
        // (from 124); the first column blank.
        let column = [RectF::new(78.0, 10.0, 4.5, 90.0)];
        let layer = |rects: &[RectF], contents_opaque, background_color, analyzed: bool| {
            let mut list = DisplayItemList::new();
            if !analyzed {
                // A clip to a path, which tells the ops nothing: the tiles
                // that find ops are rastered. It is all around the layer,
                // so it cuts nothing.
                list.push_op(PaintOp::Save);
                let around = [
                    gfx::PointF::new(-1000.0, -1000.0),
                    gfx::PointF::new(1000.0, -1000.0),
                    gfx::PointF::new(1000.0, 1000.0),
                    gfx::PointF::new(-1000.0, 1000.0),
                ];
                list.push_op(PaintOp::ClipPath {
                    path: gfx::Path::polygons([around]),
                    anti_alias: true,
                });
            }
            for &rect in rects {
                list.push_op(PaintOp::DrawRect {
                    rect,
                    flags: PaintFlags::fill(Color::rgb(255, 0, 0)),
                });
            }
            if !analyzed {
                list.push_op(PaintOp::Restore);
            }
            list.finalize();
            PictureLayer {
                id: LayerId(1),
                bounds: SizeF::new(124.0, 124.0),
                display_list: Arc::new(list),
                contents_opaque,
                background_color,
                invalidation: None,
                properties: Default::default(),
            }
        };
        // What was prepared, and what each quad drew: its color, or its
        // tile's pixels.
        let run = |layer: PictureLayer| {
            let gpu = FakeGpu::default();
            let (mut host, frames) = host_with(gpu.images.clone());
            host.set_viewport_rect_and_scale(Size::new(186, 186), 1.5, LocalSurfaceId::default());
            draw(&mut host, layer);
            let prepared = host.host_impl().tiles_prepared();
            let frames = frames.lock().unwrap();
            let frame = &frames[0];
            let mut drawn: Vec<(f32, f32, Result<Color, Vec<u8>>)> = frame
                .root_pass()
                .unwrap()
                .quad_list
                .iter()
                .map(|quad| {
                    let what = match quad.material {
                        Material::SolidColor { color } => Ok(color),
                        Material::Texture { resource_id, .. } => {
                            let resource = frame
                                .resource_list
                                .iter()
                                .find(|r| r.id == resource_id)
                                .unwrap();
                            Err(gpu.pixels(resource.shared_image.mailbox).to_vec())
                        }
                        other => panic!("{other:?}"),
                    };
                    (quad.rect.x, quad.rect.y, what)
                })
                .collect();
            drawn.sort_by(|a, b| (a.1, a.0).partial_cmp(&(b.1, b.0)).unwrap());
            (prepared, drawn)
        };
        let translucent = Color::rgba(255, 255, 255, 128);
        for (contents_opaque, background) in [
            (false, Color::WHITE),
            (true, Color::WHITE),
            (true, translucent),
        ] {
            let (prepared, drawn) = run(layer(&column, contents_opaque, background, true));
            let (all, rastered) = run(layer(&column, contents_opaque, background, false));
            // There, the two columns that find the rect (the last within a
            // pixel of it) are rastered.
            let found = if background == translucent {
                (9, 0)
            } else {
                (6, 3)
            };
            assert_eq!((all.rastered, all.skipped), found);
            assert_eq!(
                drawn, rastered,
                "as if rastered: {contents_opaque} {background:?}"
            );
            if background == translucent {
                assert_eq!((prepared.rastered, prepared.skipped), (9, 0));
                continue;
            }
            // The rect's own edges miss the last column.
            assert_eq!(
                (prepared.rastered, prepared.skipped),
                (3, 6),
                "{contents_opaque} {background:?}"
            );
            // The first column, and the last: not drawn if transparent,
            // white if not.
            let blank = drawn
                .iter()
                .filter(|(_, _, what)| what == &Ok(Color::WHITE))
                .count();
            assert_eq!(blank, if contents_opaque { 6 } else { 0 });
        }
        // Two rects, in the tiles at 0,0 and 125,125: the tiles between
        // them, though inside the content's bounds, aren't rastered either.
        let corners = [
            RectF::new(10.0, 10.0, 10.0, 10.0),
            RectF::new(100.0, 100.0, 10.0, 10.0),
        ];
        let (prepared, drawn) = run(layer(&corners, true, Color::WHITE, true));
        assert_eq!((prepared.rastered, prepared.skipped), (2, 7));
        assert_eq!(drawn, run(layer(&corners, true, Color::WHITE, false)).1);
        // An opaque rect over all of them: each of its color, unrastered.
        let all = [RectF::new(0.0, 0.0, 124.0, 124.0)];
        let (prepared, drawn) = run(layer(&all, true, Color::WHITE, true));
        assert_eq!((prepared.rastered, prepared.skipped), (0, 9));
        let red = Ok(Color::rgb(255, 0, 0));
        assert!(drawn.iter().all(|(_, _, what)| what == &red), "{drawn:?}");
        let (forced, rastered) = run(layer(&all, true, Color::WHITE, false));
        assert_eq!((forced.rastered, forced.skipped), (9, 0));
        assert_eq!(drawn, rastered);
    }

    /// Tiles rastered on raster threads come out as on the compositor's:
    /// the same quads, numbered alike, of the same pixels; each tile has
    /// what it is drawn with. The pool is made only when there are tiles
    /// for more than one thread.
    #[test]
    fn raster_threads_raster_as_the_compositor_thread_does() {
        // 312x312 at 1x: 5x5 tiles of 64px, 62 apart after the first's 63
        // (their borders overlap). A dot in every other tile, a band of one
        // color rastered (a rounded rect's) over the middle row's texels,
        // which the rows beside it reach too, the rest blank.
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRRect {
            rrect: gfx::RRectF::uniform(RectF::new(0.0, 124.0, 312.0, 64.0), 0.0),
            flags: PaintFlags::fill(Color::rgb(0, 0, 255)),
        });
        let start = |i: usize| [0.0, 63.0, 125.0, 187.0, 249.0][i];
        for i in (0..25).step_by(2) {
            let (x, y) = (start(i % 5), start(i / 5));
            list.push_op(PaintOp::DrawRect {
                rect: RectF::new(x + 7.0, y + 9.0, 3.0, 3.0),
                flags: PaintFlags::fill(Color::rgb(255, 0, 0)),
            });
        }
        list.finalize();
        let list = Arc::new(list);
        let run = |threads| {
            let gpu = FakeGpu::default();
            let (mut host, frames) = host_with_threads(gpu.images.clone(), threads);
            host.set_viewport_rect_and_scale(Size::new(312, 312), 1.0, LocalSurfaceId::default());
            draw(
                &mut host,
                PictureLayer {
                    id: LayerId(1),
                    bounds: SizeF::new(312.0, 312.0),
                    display_list: list.clone(),
                    contents_opaque: true,
                    background_color: Color::WHITE,
                    invalidation: None,
                    properties: Default::default(),
                },
            );
            let prepared = host.host_impl().tiles_prepared();
            let pooled = host.host_impl().raster_pool.is_initialized();
            let tiles = host
                .host_impl()
                .active_tree
                .as_ref()
                .unwrap()
                .layers
                .iter()
                .map(|layer| match layer {
                    LayerImpl::Picture(layer) => layer
                        .tiling
                        .tiles
                        .values()
                        .filter(|t| t.draw_info.is_none())
                        .count(),
                    LayerImpl::Surface(_) | LayerImpl::Texture(_) | LayerImpl::Video(_) => 0,
                })
                .sum::<usize>();
            assert_eq!(tiles, 0, "every tile has what it is drawn with");
            let frames = frames.lock().unwrap();
            let frame = &frames[0];
            let quads: Vec<String> = frame
                .root_pass()
                .unwrap()
                .quad_list
                .iter()
                .map(|q| format!("{:?} {:?}", q.rect, q.material))
                .collect();
            let resources: Vec<(protocol::viz::ResourceId, Vec<u8>)> = frame
                .resource_list
                .iter()
                .map(|r| (r.id, gpu.pixels(r.shared_image.mailbox).to_vec()))
                .collect();
            (prepared, pooled, quads, resources)
        };
        let (one, pooled, quads, resources) = run(1);
        assert!(!pooled);
        // Rows 0 and 4, the three dotted tiles; rows 1 to 3, all of them:
        // of the middle row, the two undotted ones come out of one color.
        assert_eq!((one.rastered, one.solid), (21, 2), "{one:?}");
        let (four, pooled, quads4, resources4) = run(4);
        assert!(pooled);
        assert_eq!(one, four);
        assert_eq!(quads, quads4);
        assert_eq!(resources, resources4);
        assert_eq!(resources.len(), 19);
    }

    /// `width` x `height` filled with `color`, with dots on it.
    fn solid(width: f32, height: f32, color: Color) -> Arc<DisplayItemList> {
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, width, height),
            flags: PaintFlags::fill(color),
        });
        dots(&mut list, width, height);
        list.finalize();
        Arc::new(list)
    }

    /// A dot a pixel into every 32 CSS px over `width` x `height`: a tile's
    /// texels (64 across) have one or two, so none of what is filled under
    /// it is of one color: tiles are rastered and kept as resources, not
    /// drawn as solid color quads.
    fn dots(list: &mut DisplayItemList, width: f32, height: f32) {
        for y in (0..(height / 32.0).ceil() as usize).map(|i| i as f32 * 32.0 + 1.0) {
            for x in (0..(width / 32.0).ceil() as usize).map(|i| i as f32 * 32.0 + 1.0) {
                list.push_op(PaintOp::DrawRect {
                    rect: RectF::new(x, y, 1.0, 1.0),
                    flags: PaintFlags::fill(Color::BLACK),
                });
            }
        }
    }

    /// A 200x400 document, and over it a scroll container's layer: element
    /// 7's 100x300 of content, in a 100x100 padding box at (0, 50).
    fn with_a_container_layer(host: &mut LayerTreeHost<SingleThreadProxy>) {
        with_a_rounded_container_layer(host, Default::default(), gfx::PointF::new(0.0, 0.0));
    }

    /// The same, the container's clip's corners rounded by `radii`, its
    /// clip node in a space at `clip_at` (its rect's origin is still the
    /// document's).
    fn with_a_rounded_container_layer(
        host: &mut LayerTreeHost<SingleThreadProxy>,
        radii: [SizeF; 4],
        clip_at: gfx::PointF,
    ) {
        let mut trees = PropertyTrees::default();
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: gfx::Transform::IDENTITY,
            scroll: Some(ElementId(7)),
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: gfx::Transform::translate(f64::from(clip_at.x), f64::from(clip_at.y)),
            scroll: None,
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        trees.clip.push(ClipNode {
            parent: Some(ClipNodeId(0)),
            transform: TransformNodeId(2),
            rect: Some(RectF::new(0.0, 50.0, 100.0, 100.0)),
            radii,
            paths: None,
        });
        trees.scroll.push(ScrollTreeNode {
            parent: None,
            element: ElementId(7),
            scroller: ScrollNode {
                container_bounds: SizeF::new(100.0, 100.0),
                bounds: SizeF::new(100.0, 300.0),
                user_scrollable_horizontal: true,
                user_scrollable_vertical: true,
            },
            transform: TransformNodeId(0),
            border_box: RectF::new(0.0, 50.0, 100.0, 100.0),
            container: RectF::new(0.0, 50.0, 100.0, 100.0),
            clip: ClipNodeId(0),
            overflow_clip: ClipNodeId(1),
            effect: crate::EffectNodeId(0),
            is_rtl: false,
            scroll_translation: TransformNodeId(1),
            main_thread_scroll_hit_test_region: Arc::from([]),
            wheel_event_handler_region: Arc::from([]),
        });
        let document = PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(200.0, 400.0),
            display_list: solid(200.0, 400.0, Color::rgb(255, 0, 0)),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        };
        let container = PictureLayer {
            id: LayerId(2),
            bounds: SizeF::new(100.0, 300.0),
            display_list: solid(100.0, 300.0, Color::rgb(0, 255, 0)),
            contents_opaque: false,
            background_color: Color::WHITE,
            invalidation: None,
            properties: LayerProperties {
                transform: TransformNodeId(1),
                clip: ClipNodeId(1),
                origin: gfx::PointF::new(0.0, 50.0),
                fixed: false,
                ..Default::default()
            },
        };
        host.set_layers(vec![document, container], trees);
        host.set_viewport_rect_and_scale(Size::new(200, 200), 1.0, LocalSurfaceId::default());
    }

    /// Whether `quad` of `pass` is clipped: the container's are.
    fn clipped(pass: &protocol::viz::CompositorRenderPass, quad: &protocol::viz::DrawQuad) -> bool {
        pass.shared_quad_state_list[quad.shared_quad_state]
            .clip_rect
            .is_some()
    }

    /// Where the container's quads (the clipped ones) are drawn, and their
    /// clip.
    fn container_quads(frame: &CompositorFrame) -> (Vec<RectF>, Option<RectF>) {
        let pass = frame.root_pass().unwrap();
        let quads: Vec<_> = pass.quad_list.iter().filter(|q| clipped(pass, q)).collect();
        let clip = quads
            .first()
            .and_then(|q| pass.shared_quad_state_list[q.shared_quad_state].clip_rect);
        (quads.iter().map(|q| drawn_at(pass, q)).collect(), clip)
    }

    #[test]
    fn a_container_layer_is_drawn_over_the_document_where_its_nodes_put_it() {
        let (mut host, frames) = host();
        with_a_container_layer(&mut host);
        host.composite();
        let frames = frames.lock().unwrap();
        let pass = frames[0].root_pass().unwrap();
        // Front to back: the container's quads, then the document's.
        let states: Vec<_> = pass.quad_list.iter().map(|q| clipped(pass, q)).collect();
        let first_document = states.iter().position(|clipped| !clipped).unwrap();
        assert!(first_document > 0, "the container first: {states:?}");
        assert!(
            states[first_document..].iter().all(|clipped| !clipped),
            "{states:?}"
        );
        let (rects, clip) = container_quads(&frames[0]);
        assert_eq!(rects[0], RectF::new(0.0, 50.0, 63.0, 63.0));
        assert_eq!(clip, Some(RectF::new(0.0, 50.0, 100.0, 100.0)));
    }

    /// A container whose clip has rounded corners: its quads carry them for
    /// Viz to cut to, and keep them as it scrolls; a square one's don't.
    #[test]
    fn a_rounded_container_layers_quads_carry_its_corners() {
        let rounded_clip = |frame: &CompositorFrame| {
            let pass = frame.root_pass().unwrap();
            let quad = pass.quad_list.iter().find(|q| clipped(pass, q)).unwrap();
            pass.shared_quad_state_list[quad.shared_quad_state].rounded_clip
        };
        let (mut rounded_host, frames) = host();
        let radii = [SizeF::new(10.0, 20.0); 4];
        with_a_rounded_container_layer(&mut rounded_host, radii, gfx::PointF::new(0.0, 0.0));
        rounded_host.composite();
        rounded_host.set_scroll_offsets(ScrollOffsets::from([(
            ElementId(7),
            gfx::PointF::new(0.0, 30.0),
        )]));
        rounded_host.composite();
        // The viewport scrolled: the corners move up with the page.
        rounded_host.set_root_scroll_offset(gfx::PointF::new(0.0, 10.0));
        rounded_host.composite();
        let frames = frames.lock().unwrap();
        let at = |x, y| {
            Some(gfx::RRectF {
                rect: RectF::new(x, y, 100.0, 100.0),
                radii,
            })
        };
        assert_eq!(rounded_clip(&frames[0]), at(0.0, 50.0));
        assert_eq!(rounded_clip(&frames[1]), at(0.0, 50.0));
        assert_eq!(rounded_clip(&frames[2]), at(0.0, 40.0));
        drop(frames);
        // Where its clip node is.
        let (mut moved_host, frames) = host();
        with_a_rounded_container_layer(&mut moved_host, radii, gfx::PointF::new(10.0, 5.0));
        moved_host.composite();
        assert_eq!(rounded_clip(&frames.lock().unwrap()[0]), at(10.0, 55.0));
        // Its rect too.
        assert_eq!(
            container_quads(&frames.lock().unwrap()[0]).1,
            Some(RectF::new(10.0, 55.0, 100.0, 100.0))
        );
        let (mut square_host, frames) = host();
        with_a_container_layer(&mut square_host);
        square_host.composite();
        assert_eq!(rounded_clip(&frames.lock().unwrap()[0]), None);
    }

    /// A 400x600 document, and over it a background fixed to the viewport
    /// (200x200), cut to a box of 60x40 at (20, 60) that scrolls with the
    /// document, in the effects of `effects` (the last one the layer's).
    fn with_a_fixed_background(
        host: &mut LayerTreeHost<SingleThreadProxy>,
        radii: [SizeF; 4],
        effects: Vec<crate::EffectNode>,
    ) {
        let mut trees = PropertyTrees::default();
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            fixed: true,
            ..TransformNode::default()
        });
        trees.clip.push(ClipNode {
            parent: Some(ClipNodeId(0)),
            transform: TransformNodeId(0),
            rect: Some(RectF::new(20.0, 60.0, 60.0, 40.0)),
            radii,
            paths: None,
        });
        trees.effect.extend(effects);
        let effect = crate::EffectNodeId(trees.effect.len() - 1);
        let document = PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(400.0, 600.0),
            display_list: solid(400.0, 600.0, Color::rgb(255, 0, 0)),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        };
        let background = PictureLayer {
            id: LayerId(2),
            bounds: SizeF::new(200.0, 200.0),
            display_list: solid(200.0, 200.0, Color::rgb(0, 255, 0)),
            properties: LayerProperties {
                transform: TransformNodeId(1),
                clip: ClipNodeId(1),
                effect,
                fixed: true,
                ..Default::default()
            },
            ..document.clone()
        };
        host.set_layers(vec![document, background], trees);
        host.set_viewport_rect_and_scale(Size::new(200, 200), 1.0, LocalSurfaceId::default());
    }

    /// Scrolled, a fixed background stays, and its clip moves over it, its
    /// corners too; in a render surface as well.
    #[test]
    fn a_fixed_backgrounds_clip_scrolls_over_it() {
        let opacity = || effect(0, 0.5, Some(crate::RenderSurfaceReason::Opacity));
        let round = [SizeF::new(8.0, 8.0); 4];
        for (radii, effects) in [
            (Default::default(), vec![]),
            (round, vec![]),
            (Default::default(), vec![opacity()]),
            (round, vec![opacity()]),
        ] {
            let case = format!("{radii:?} {}", effects.len());
            let (mut host, frames) = host();
            with_a_fixed_background(&mut host, radii, effects);
            host.composite();
            host.set_root_scroll_offset(gfx::PointF::new(0.0, 25.0));
            host.composite();
            let frames = frames.lock().unwrap();
            for (frame, top) in [(&frames[0], 60.0), (&frames[1], 35.0)] {
                let (pass, quad) = frame
                    .render_pass_list
                    .iter()
                    .flat_map(|pass| pass.quad_list.iter().map(move |quad| (pass, quad)))
                    .find(|(pass, quad)| clipped(pass, quad) && pass_drawn(quad).is_none())
                    .expect("the background's quads");
                let state = &pass.shared_quad_state_list[quad.shared_quad_state];
                // Where the pass is drawn, if it is one of its own.
                let root = frame.root_pass().unwrap();
                let drawn = root
                    .quad_list
                    .iter()
                    .find(|q| pass_drawn(q) == Some(pass.id));
                let on_screen = |rect: RectF| match drawn {
                    Some(quad) => root.shared_quad_state_list[quad.shared_quad_state]
                        .quad_to_target_transform
                        .map_rect(rect),
                    None => rect,
                };
                let clip = RectF::new(20.0, top, 60.0, 40.0);
                assert_eq!(state.clip_rect.map(on_screen), Some(clip), "{case}");
                assert_eq!(
                    state.rounded_clip.map(|r| (on_screen(r.rect), r.radii)),
                    (radii == round).then_some((clip, radii)),
                    "{case}"
                );
                // Its first tile, at the viewport's corner both times.
                let first = RectF::new(0.0, 0.0, 1.0, 1.0);
                let at = on_screen(state.quad_to_target_transform.map_rect(first));
                assert_eq!((at.x, at.y), (0.0, 0.0), "{case}");
            }
        }
    }

    /// The tiles of the layer `id` there are, by row and column.
    fn tiles_of(host: &LayerTreeHost<SingleThreadProxy>, id: u32) -> Vec<(u64, u64)> {
        let tree = host.host_impl().active_tree.as_ref().unwrap();
        let layer = tree.layers.iter().find(|layer| layer.id() == LayerId(id));
        let Some(super::LayerImpl::Picture(layer)) = layer else {
            panic!("a picture layer")
        };
        let rastered =
            layer.tiling.tiles.iter().filter(|(_, tile)| {
                matches!(tile.draw_info, Some(super::TileDrawInfo::Resource(..)))
            });
        rastered.map(|(&key, _)| key).collect()
    }

    /// Of a background as big as the viewport, only the tiles near its box
    /// are rastered: as far from it as it is big. Scrolled, those it comes
    /// to are.
    #[test]
    fn a_fixed_backgrounds_tiles_are_those_near_its_box() {
        let (mut host, frames) = host();
        with_a_fixed_background(&mut host, Default::default(), vec![]);
        host.composite();
        // Tiles of 64px start 62 apart, after the first's 63. Its box with
        // what is around it: 0 to 141 across, 19 to 141 down.
        let near = |rows: std::ops::Range<u64>| -> Vec<(u64, u64)> {
            rows.flat_map(|row| (0..3).map(move |column| (row, column)))
                .collect()
        };
        assert_eq!(tiles_of(&host, 2), near(0..3));
        // Drawn: only those in the box, 60 to 100 down, 20 to 80 across.
        let (rects, _) = container_quads(&frames.lock().unwrap()[0]);
        assert_eq!(rects.len(), 4);
        // 60 past the viewport's top, it is near nothing of it.
        host.set_root_scroll_offset(gfx::PointF::new(0.0, 240.0));
        host.composite();
        assert_eq!(tiles_of(&host, 2), []);
        // The document's own are all there, wherever its boxes are.
        assert!(!tiles_of(&host, 1).is_empty());
        host.set_root_scroll_offset(gfx::PointF::new(0.0, 110.0));
        host.composite();
        assert_eq!(tiles_of(&host, 2), near(0..1));

        // But where the clip doesn't scroll either, it is where it was.
        let (mut host, _frames) = self::host();
        with_a_fixed_background(&mut host, Default::default(), vec![]);
        host.property_trees_mut().clip[1].transform = TransformNodeId(1);
        host.host_impl_mut().set_tile_image_limit(5 * 4 + 4);
        host.set_root_scroll_offset(gfx::PointF::new(0.0, 240.0));
        host.composite();
        assert_eq!(tiles_of(&host, 2), [(0, 0), (0, 1), (1, 0), (1, 1)]);
    }

    /// With memory for few tiles, those that show through the clips come
    /// first, not those elsewhere in the viewport.
    #[test]
    fn the_tiles_a_clip_shows_come_first_for_the_tile_memory() {
        let (mut host, _frames) = host();
        with_a_container_layer(&mut host);
        // The document's 16 in view, and the container's four in its box:
        // rows 0 and 1 (its box shows 0 to 100 of its 300), 2 across.
        host.host_impl_mut().set_tile_image_limit(20);
        host.composite();
        assert_eq!(tiles_of(&host, 1).len(), 16);
        assert_eq!(tiles_of(&host, 2), [(0, 0), (0, 1), (1, 0), (1, 1)]);
        // Scrolled, those the scroll brings in.
        host.set_scroll_offsets(ScrollOffsets::from([(
            ElementId(7),
            gfx::PointF::new(0.0, 200.0),
        )]));
        host.composite();
        assert_eq!(
            tiles_of(&host, 2),
            [(3, 0), (3, 1), (4, 0), (4, 1)],
            "200 to 300 of it"
        );
    }

    /// All of what a container scrolls is near, as far as the viewport's
    /// is, whatever its clip shows: any of it may be next. Where the clip is
    /// out of view, its tiles come by how near the viewport they are, among
    /// the others.
    #[test]
    fn the_tiles_a_container_scrolls_to_are_near() {
        let (mut host, _frames) = host();
        with_a_container_layer(&mut host);
        // In the space the container scrolls in, as paint's are.
        host.property_trees_mut().clip[1].transform = TransformNodeId(0);
        host.composite();
        // 300 high.
        assert_eq!(tiles_of(&host, 2).len(), 5 * 2);

        // 10 above the container: its first row, that far, comes before the
        // document's second, 23 away.
        let (mut host, _frames) = self::host();
        with_a_container_layer(&mut host);
        host.set_viewport_rect_and_scale(Size::new(200, 40), 1.0, LocalSurfaceId::default());
        host.host_impl_mut().set_tile_image_limit(4 + 2);
        host.composite();
        assert_eq!(tiles_of(&host, 1).len(), 4);
        assert_eq!(tiles_of(&host, 2), [(0, 0), (0, 1)]);
    }

    /// A clip that ends in a pixel shows all of it: Viz cuts to whole ones.
    #[test]
    fn a_tile_that_ends_in_the_pixel_a_clip_starts_in_is_drawn() {
        for (top, rows) in [(63.5, 2), (64.5, 1)] {
            let (mut host, frames) = host();
            with_a_container_layer(&mut host);
            // The first row of tiles ends 63 down, at 113 in the document.
            let clip = &mut host.property_trees_mut().clip[1];
            clip.rect = Some(RectF::new(0.0, 50.0 + top, 60.0, 20.0));
            host.composite();
            let (rects, _) = container_quads(&frames.lock().unwrap()[0]);
            assert_eq!(rects.len(), rows, "{top}");
        }
    }

    /// What is out of a clip around a blur is spread into it, and so is
    /// rastered and drawn; what is out of one in the blur isn't there.
    #[test]
    fn a_clip_around_a_filter_leaves_the_tiles_it_spreads_in() {
        use compositor_paint::ImageFilter;
        let blur = |clip| crate::EffectNode {
            clip: ClipNodeId(clip),
            ..filtered(ImageFilter::Blur { sigma: 20.0 })
        };
        let tiles = |effect| {
            let (mut host, _frames) = host();
            with_a_fixed_background(&mut host, Default::default(), vec![effect]);
            host.composite();
            tiles_of(&host, 2).len()
        };
        // In the blur, the clip cuts what is near; around it, nothing.
        assert_eq!(tiles(blur(0)), 9);
        assert_eq!(tiles(blur(1)), 16);
        // Nor does a filter that spreads nothing leave any.
        let recolored = crate::EffectNode {
            clip: ClipNodeId(1),
            ..filtered(ImageFilter::ColorMatrix([0.5; 20]))
        };
        assert_eq!(tiles(recolored), 9);
    }

    /// The point of a container being a layer: scrolled, it moves, clipped
    /// where it was, and nothing is rastered again.
    #[test]
    fn scrolling_a_container_layer_moves_it_and_rasters_nothing() {
        let (mut host, frames) = host();
        with_a_container_layer(&mut host);
        host.composite();
        // Those out of its clip too, not drawn yet.
        let resident = host.host_impl().resident_tiles();
        host.set_scroll_offsets(ScrollOffsets::from([(
            ElementId(7),
            gfx::PointF::new(0.0, 30.0),
        )]));
        host.composite();
        assert_eq!(host.host_impl().resident_tiles(), resident);
        let frames = frames.lock().unwrap();
        assert_eq!(
            host.host_impl().tiles_prepared().rastered,
            0,
            "rastered again"
        );
        let (rects, clip) = container_quads(&frames[1]);
        assert_eq!(rects[0], RectF::new(0.0, 20.0, 63.0, 63.0), "up by 30");
        assert_eq!(
            clip,
            Some(RectF::new(0.0, 50.0, 100.0, 100.0)),
            "clipped where it was"
        );
    }

    /// A container's offset is drawn snapped to device pixels, as paint
    /// snaps it when it paints the container: whole CSS px at 1x, half ones
    /// at 2x.
    #[test]
    fn a_container_layer_moves_by_its_offset_snapped_to_device_pixels() {
        for (scale, top) in [(1.0, 40.0), (2.0, 79.0)] {
            let (mut host, frames) = host();
            with_a_container_layer(&mut host);
            host.set_viewport_rect_and_scale(
                Size::new((200.0 * scale) as u32, (200.0 * scale) as u32),
                scale,
                LocalSurfaceId::default(),
            );
            host.set_scroll_offsets(ScrollOffsets::from([(
                ElementId(7),
                gfx::PointF::new(0.0, 10.25),
            )]));
            host.composite();
            let frames = frames.lock().unwrap();
            let (rects, _) = container_quads(&frames[0]);
            // At 50 less the offset: 39.75, snapped.
            assert_eq!(rects[0].y, top, "at {scale}x");
        }
    }

    // Raster invalidation: a new display list rasters again only the tiles
    // its invalidation touches.

    /// A `width`x`height` document layer of one color, at 1x in a 200x200
    /// viewport, with 64px tiles: rows and columns at 0, 64, 128 and 192.
    fn document_layer(
        id: u32,
        height: f32,
        color: Color,
        invalidation: Option<&[RectF]>,
    ) -> PictureLayer {
        PictureLayer {
            id: LayerId(id),
            bounds: SizeF::new(200.0, height),
            display_list: solid(200.0, height, color),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: invalidation.map(Arc::from),
            properties: Default::default(),
        }
    }

    /// The resources of each frame drawn.
    fn resources(frames: &[CompositorFrame]) -> Vec<Vec<u64>> {
        frames
            .iter()
            .map(|f| f.resource_list.iter().map(|r| r.id.0).collect())
            .collect()
    }

    /// How many of `frame`'s resources `before` doesn't have: rastered for
    /// it.
    fn rastered(before: &[u64], frame: &[u64]) -> usize {
        frame.iter().filter(|id| !before.contains(id)).count()
    }

    fn draw(host: &mut LayerTreeHost<SingleThreadProxy>, layer: PictureLayer) {
        host.set_root_layer(layer);
        host.composite();
    }

    fn viewport(host: &mut LayerTreeHost<SingleThreadProxy>) {
        host.set_viewport_rect_and_scale(Size::new(200, 200), 1.0, LocalSurfaceId::default());
    }

    #[test]
    fn a_new_display_list_rasters_only_the_tiles_its_invalidation_touches() {
        let (mut host, frames) = host();
        viewport(&mut host);
        let green = Color::rgb(0, 255, 0);
        draw(&mut host, document_layer(1, 200.0, green, None));
        // A change in the top left tile, and one across it and the three
        // around the corner at 64, 64.
        let changed = [
            RectF::new(10.0, 10.0, 20.0, 20.0),
            RectF::new(60.0, 60.0, 10.0, 10.0),
        ];
        draw(
            &mut host,
            document_layer(1, 200.0, Color::rgb(255, 0, 0), Some(&changed)),
        );
        // All of it.
        draw(&mut host, document_layer(1, 200.0, green, None));
        let frames = resources(&frames.lock().unwrap());
        assert_eq!(frames[0].len(), 16);
        assert_eq!(rastered(&frames[0], &frames[1]), 4);
        assert_eq!(rastered(&frames[1], &frames[2]), 16);
    }

    /// The part of a tile that is drawn is all that changed and a texel around
    /// it, in steps, within the tile; none, where that is most of it, or where
    /// f32 can't say where it is.
    #[test]
    fn a_part_of_a_tile_is_what_changed_in_steps() {
        let tile = RectF::new(2046.0, 510.0, 1000.0, 512.0);
        let part = |x: f32, y: f32, width: f32, height: f32| {
            let changed = RectF::new(tile.x + x, tile.y + y, width, height);
            super::part_to_draw(tile, changed).map(|(part, of_content)| {
                assert_eq!(of_content, part.to_f32().offset(tile.x, tile.y));
                (part.x, part.y, part.width, part.height)
            })
        };
        for (changed, expected) in [
            ((1.0, 1.0, 62.0, 62.0), (0, 0, 64, 64)),
            ((0.5, 0.0, 1.0, 1.0), (0, 0, 64, 64)),
            ((1.0, 1.0, 62.5, 62.0), (0, 0, 128, 64)),
            ((1.0, 1.0, 62.0, 62.5), (0, 0, 64, 128)),
            ((65.0, 129.0, 1.0, 1.0), (64, 128, 64, 64)),
            ((64.5, 128.5, 1.0, 1.0), (0, 64, 128, 128)),
            // At its far edges.
            ((970.0, 460.0, 30.0, 52.0), (960, 448, 40, 64)),
            ((0.0, 0.0, 1000.0, 200.0), (0, 0, 1000, 256)),
        ] {
            let (x, y, width, height) = changed;
            assert_eq!(part(x, y, width, height), Some(expected), "{changed:?}");
        }
        assert_eq!(part(0.0, 0.0, 1000.0, 256.0), None);
        assert_eq!(part(0.0, 0.0, 1000.0, 512.0), None);
        let far = RectF::new(16_777_216.0 * 64.0 - 2.0 * 64.0, 0.0, 1024.0, 512.0);
        assert!(super::part_to_draw(far, RectF::new(far.x, 0.0, 64.0, 9.0)).is_some());
        let far = 16_777_216.0 * 64.0 - 64.0;
        for (x, y) in [(far, 0.0), (0.0, far)] {
            let (far, there) = (
                RectF::new(x, y, 1024.0, 1024.0),
                RectF::new(x + 640.0, y + 640.0, 64.0, 64.0),
            );
            assert_eq!(super::part_to_draw(far, there), None, "{x}, {y}");
        }
    }

    /// A tile that images were left out of is drawn again with the next commit,
    /// whatever changed.
    #[test]
    fn a_tile_without_all_of_its_images_isnt_kept() {
        let (size, one) = (SizeF::new(300.0, 100.0), gfx::Vector2dF::new(1.0, 1.0));
        let mut tiling = super::PictureLayerTiling::new(size, one, Size::new(256, 256));
        for column in 0..2 {
            let mut tile = super::Tile::new(tiling.tile_rects((0, column)));
            tile.is_now(super::TileDrawInfo::SolidColor(Color::WHITE));
            tile.incomplete_images = column == 1;
            tiling.tiles.insert((0, column), tile);
        }
        let kept = tiling.keeping(size, &[]);
        assert!(kept.tiles.keys().eq(&[(0, 0)]));
    }

    /// A layer that grew keeps the tiles that are where they were and as
    /// big; the ones at its old edge are rastered again.
    #[test]
    fn a_layer_that_grew_keeps_its_tiles_but_the_ones_at_its_old_edge() {
        let (mut host, frames) = host();
        viewport(&mut host);
        let green = Color::rgb(0, 255, 0);
        // 160 high: the row at 128 is 32 high.
        draw(&mut host, document_layer(1, 160.0, green, None));
        draw(&mut host, document_layer(1, 300.0, green, Some(&[])));
        let frames = resources(&frames.lock().unwrap());
        // The row at 128 is now 64 high, and the one at 192 is new.
        assert_eq!(rastered(&frames[0], &frames[1]), 4 + 4);
        assert_eq!(frames[1].len(), 16);
    }

    /// What isn't the same layer, or the same document, keeps nothing,
    /// whatever it says changed.
    #[test]
    fn another_layer_or_document_keeps_no_tiles() {
        let green = Color::rgb(0, 255, 0);
        let (mut host, frames) = host();
        viewport(&mut host);
        draw(&mut host, document_layer(1, 200.0, green, None));
        draw(&mut host, document_layer(2, 200.0, green, Some(&[])));
        host.set_document_id(DocumentId(7));
        draw(&mut host, document_layer(2, 200.0, green, Some(&[])));
        let frames = resources(&frames.lock().unwrap());
        assert_eq!(rastered(&frames[0], &frames[1]), 16, "another layer");
        assert_eq!(rastered(&frames[1], &frames[2]), 16, "another document");
    }

    fn damage(frame: &CompositorFrame) -> RectF {
        frame.root_pass().unwrap().damage_rect
    }

    /// The damage rect: what a commit changed, where it is drawn; all of
    /// the frame when anything else changed or moved.
    #[test]
    fn a_frame_is_damaged_where_what_changed_is() {
        let (mut host, frames) = host();
        host.set_viewport_rect_and_scale(Size::new(400, 400), 2.0, LocalSurfaceId::default());
        let green = Color::rgb(0, 255, 0);
        draw(&mut host, document_layer(1, 300.0, green, None));
        let changed = [
            RectF::new(10.25, 10.0, 20.0, 20.0),
            RectF::new(100.0, 50.0, 10.0, 10.0),
        ];
        draw(
            &mut host,
            document_layer(1, 300.0, Color::rgb(255, 0, 0), Some(&changed)),
        );
        // The viewport moved: all of it.
        host.set_root_scroll_offset(gfx::PointF::new(0.0, 10.0));
        host.composite();
        // Nothing changed since.
        host.composite();
        let frames = frames.lock().unwrap();
        assert_eq!(
            damage(&frames[0]),
            RectF::new(0.0, 0.0, 400.0, 400.0),
            "the first"
        );
        assert_eq!(
            damage(&frames[1]),
            RectF::new(20.0, 20.0, 200.0, 100.0),
            "both rects, at 2x, whole pixels around them"
        );
        assert_eq!(damage(&frames[2]), RectF::new(0.0, 0.0, 400.0, 400.0));
        assert_eq!(damage(&frames[3]), RectF::default());
    }

    /// At 2x, the invalidation (CSS px) is scaled to the tiles' physical
    /// pixels: a 20px change at 70 is at 140 to 180, in the tiles at 128.
    #[test]
    fn the_invalidation_is_scaled_to_the_tiles() {
        let (mut host, frames) = host();
        host.set_viewport_rect_and_scale(Size::new(400, 400), 2.0, LocalSurfaceId::default());
        let green = Color::rgb(0, 255, 0);
        draw(&mut host, document_layer(1, 200.0, green, None));
        let changed = [RectF::new(70.0, 70.0, 20.0, 20.0)];
        draw(
            &mut host,
            document_layer(1, 200.0, Color::rgb(255, 0, 0), Some(&changed)),
        );
        let frames = frames.lock().unwrap();
        let ids = resources(&frames);
        assert_eq!(ids[0].len(), 49, "7 by 7 tiles of 64, 62 apart, over 400");
        // Where the one tile rastered again is drawn.
        let pass = frames[1].root_pass().unwrap();
        let new: Vec<RectF> = pass
            .quad_list
            .iter()
            .filter_map(|quad| match quad.material {
                Material::Texture { resource_id, .. } if !ids[0].contains(&resource_id.0) => {
                    Some(drawn_at(pass, quad))
                }
                _ => None,
            })
            .collect();
        // 140 to 180 at 2x: only the tile whose texels are 124 to 188.
        assert_eq!(new, [RectF::new(125.0, 125.0, 62.0, 62.0)]);
    }

    /// The document's layer, and over it a 100x100 layer moved by its own
    /// transform node to `x`, of `color`.
    fn two_layers(
        host: &mut LayerTreeHost<SingleThreadProxy>,
        x: f32,
        color: Color,
        invalidation: Option<&[RectF]>,
        document: &Arc<DisplayItemList>,
    ) {
        let mut trees = PropertyTrees::default();
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: gfx::Transform::translate(f64::from(x), 0.0),
            scroll: None,
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        // The same display list each time, with what an earlier paint said
        // changed: a layer the main thread didn't paint again keeps that,
        // and it is no longer to be read.
        let document = PictureLayer {
            display_list: document.clone(),
            invalidation: Some(Arc::from([RectF::new(0.0, 0.0, 200.0, 200.0)])),
            ..document_layer(1, 200.0, Color::WHITE, None)
        };
        let over = PictureLayer {
            id: LayerId(2),
            bounds: SizeF::new(100.0, 100.0),
            display_list: solid(100.0, 100.0, color),
            contents_opaque: false,
            invalidation: invalidation.map(Arc::from),
            properties: LayerProperties {
                transform: TransformNodeId(1),
                ..Default::default()
            },
            ..document_layer(2, 100.0, color, None)
        };
        host.set_layers(vec![document, over], trees);
        host.composite();
    }

    /// Only the layer whose display list changed is damaged, where it is;
    /// a layer moved by its transform node damages all of the frame.
    #[test]
    fn only_what_changed_or_moved_is_damaged() {
        let (mut host, frames) = host();
        viewport(&mut host);
        let document = solid(200.0, 200.0, Color::rgb(0, 0, 255));
        let green = Color::rgb(0, 255, 0);
        two_layers(&mut host, 50.0, green, None, &document);
        let changed = [RectF::new(10.0, 10.0, 5.0, 5.0)];
        two_layers(
            &mut host,
            50.0,
            Color::rgb(255, 0, 0),
            Some(&changed),
            &document,
        );
        two_layers(&mut host, 60.0, Color::rgb(255, 0, 0), Some(&[]), &document);
        let frames = frames.lock().unwrap();
        assert_eq!(damage(&frames[1]), RectF::new(60.0, 10.0, 5.0, 5.0));
        assert_eq!(damage(&frames[2]), RectF::new(0.0, 0.0, 200.0, 200.0));
    }

    fn tall_layer() -> (
        LayerTreeHost<SingleThreadProxy>,
        Arc<Mutex<Vec<CompositorFrame>>>,
    ) {
        tall_layer_with(LayerTreeSettings::default().shared_images)
    }

    fn tall_layer_with(
        gpu: Arc<crate::SharedImages>,
    ) -> (
        LayerTreeHost<SingleThreadProxy>,
        Arc<Mutex<Vec<CompositorFrame>>>,
    ) {
        let (mut host, frames) = host_with(gpu);
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 100.0, 2000.0),
            flags: PaintFlags::fill(Color::rgb(0, 0, 255)),
        });
        dots(&mut list, 100.0, 2000.0);
        list.finalize();
        host.set_root_layer(PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(100.0, 2000.0),
            display_list: Arc::new(list),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        });
        host.set_viewport_rect_and_scale(Size::new(100, 100), 1.0, LocalSurfaceId::default());
        (host, frames)
    }

    fn resource_ids(frame: &CompositorFrame) -> Vec<u64> {
        frame.resource_list.iter().map(|r| r.id.0).collect()
    }

    #[test]
    fn scrolling_moves_the_tiles_without_a_commit() {
        let (mut host, frames) = tall_layer();
        host.composite();
        host.set_root_scroll_offset(gfx::PointF::new(0.0, 250.0));
        assert!(!host.needs_commit());
        host.composite();

        let frames = frames.lock().unwrap();
        let pass = frames[1].root_pass().unwrap();
        // Visible: 250..350, the tile rows at 249 and 311 (62 apart after
        // the first's 63), drawn moved up by 250.
        let mut ys: Vec<f32> = pass.quad_list.iter().map(|q| drawn_at(pass, q).y).collect();
        ys.sort_by(f32::total_cmp);
        ys.dedup();
        assert_eq!(ys, [-1.0, 61.0]);
    }

    /// The root scroll offset is a position from the document's start: with
    /// the document starting 200px above the viewport's origin (its scroll
    /// origin), a position of 450 shows from 250.
    #[test]
    fn the_root_scroll_offset_is_from_the_scroll_origin() {
        let (mut host, frames) = tall_layer();
        host.set_root_scroll_origin(gfx::PointF::new(0.0, 200.0));
        host.composite();
        host.set_root_scroll_offset(gfx::PointF::new(0.0, 450.0));
        host.composite();

        let frames = frames.lock().unwrap();
        let pass = frames[1].root_pass().unwrap();
        let mut ys: Vec<f32> = pass.quad_list.iter().map(|q| drawn_at(pass, q).y).collect();
        ys.sort_by(f32::total_cmp);
        ys.dedup();
        assert_eq!(ys, [-1.0, 61.0]);
    }

    /// A layer fixed to the viewport stays where it is drawn while the
    /// rest scrolls, with no commit and no raster of its own.
    #[test]
    fn a_fixed_layer_stays_where_it_is_while_the_rest_scrolls() {
        let (mut host, frames) = tall_layer();
        let tall = PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(100.0, 2000.0),
            display_list: solid(100.0, 2000.0, Color::rgb(0, 0, 255)),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        };
        let bar = PictureLayer {
            id: LayerId(2),
            bounds: SizeF::new(100.0, 20.0),
            display_list: solid(100.0, 20.0, Color::rgb(0, 255, 0)),
            contents_opaque: true,
            background_color: Color::rgb(0, 255, 0),
            invalidation: None,
            properties: LayerProperties {
                fixed: true,
                ..Default::default()
            },
        };
        host.set_layers(vec![tall, bar], PropertyTrees::default());
        host.composite();
        host.set_root_scroll_offset(gfx::PointF::new(0.0, 250.0));
        assert!(!host.needs_commit(), "the compositor scrolls on its own");
        host.composite();

        let frames = frames.lock().unwrap();
        // The fixed layer's quads are at the top of the viewport before
        // and after the scroll; the rest moved up by 250.
        let fixed_quads = |frame: &CompositorFrame| {
            let pass = frame.root_pass().unwrap();
            let mut ys: Vec<f32> = pass
                .quad_list
                .iter()
                .filter(|q| q.rect.height <= 20.0)
                .map(|q| drawn_at(pass, q).y)
                .collect();
            ys.sort_by(f32::total_cmp);
            ys.dedup();
            ys
        };
        assert_eq!(fixed_quads(&frames[0]), fixed_quads(&frames[1]));
        assert_eq!(fixed_quads(&frames[0]), [0.0]);
    }

    /// A sticky box's layer moves as the compositor scrolls: its
    /// translation node works out how far it sticks, with no commit; with
    /// the viewport's position from a document starting above it (a scroll
    /// origin) too.
    #[test]
    fn a_sticky_layer_sticks_as_the_compositor_scrolls() {
        for origin in [0.0, 200.0] {
            // Where it was laid out, scrolled 10 short of sticking, then
            // stuck at the top.
            assert_eq!(sticky_bar(origin), [[50.0], [40.0], [0.0]], "{origin}");
        }
    }

    /// Where the bar of `a_sticky_layer_sticks_as_the_compositor_scrolls`
    /// is drawn in each of its three frames, with the document starting
    /// `origin` above the viewport's origin.
    fn sticky_bar(origin: f32) -> Vec<Vec<f32>> {
        let (mut host, frames) = tall_layer();
        host.set_root_scroll_origin(gfx::PointF::new(0.0, origin));
        host.set_root_scroll_offset(gfx::PointF::new(0.0, origin));
        let tall = PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(100.0, 2000.0),
            display_list: solid(100.0, 2000.0, Color::rgb(0, 0, 255)),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        };
        // A 20px bar laid out at 50, `top: 0`, in a 2000px block.
        let mut trees = PropertyTrees::default();
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: gfx::Transform::IDENTITY,
            scroll: None,
            sticky: Some(crate::StickyPositionConstraint {
                scroller: ElementId::VIEWPORT,
                constraining_rect: RectF::new(0.0, 0.0, 100.0, 100.0),
                sticky_box: RectF::new(0.0, 50.0, 100.0, 20.0),
                containing_block: RectF::new(0.0, 0.0, 100.0, 2000.0),
                inset: [Some(0.0), None, None, None],
                shifting_containing_block: None,
                pixel_snap_offset: gfx::PointF::new(0.0, 50.0),
                device_scale_factor: 1.0,
            }),
            fixed: false,
            ..TransformNode::default()
        });
        let bar = PictureLayer {
            id: LayerId(2),
            bounds: SizeF::new(100.0, 20.0),
            display_list: solid(100.0, 20.0, Color::rgb(0, 255, 0)),
            contents_opaque: true,
            background_color: Color::rgb(0, 255, 0),
            invalidation: None,
            properties: LayerProperties {
                transform: TransformNodeId(1),
                origin: gfx::PointF::new(0.0, 50.0),
                ..Default::default()
            },
        };
        host.set_layers(vec![tall, bar], trees);
        host.composite();
        host.set_root_scroll_offset(gfx::PointF::new(0.0, origin + 10.0));
        host.composite();
        host.set_root_scroll_offset(gfx::PointF::new(0.0, origin + 250.0));
        assert!(!host.needs_commit(), "the compositor scrolls on its own");
        host.composite();

        let frames = frames.lock().unwrap();
        let bar_at = |frame: &CompositorFrame| {
            let pass = frame.root_pass().unwrap();
            let mut ys: Vec<f32> = pass
                .quad_list
                .iter()
                .filter(|q| q.rect.height <= 20.0)
                .map(|q| drawn_at(pass, q).y)
                .collect();
            ys.dedup();
            ys
        };
        frames.iter().map(bar_at).collect()
    }

    #[test]
    fn scrolling_reuses_the_tiles_it_has() {
        let (mut host, frames) = tall_layer();
        host.composite();
        // A small scroll: the rows at 0 and 64 are still visible, and a
        // row at 128 comes in, rastered already as part of the interest
        // rect.
        host.set_root_scroll_offset(gfx::PointF::new(0.0, 30.0));
        host.composite();
        host.composite();
        let frames = frames.lock().unwrap();
        let (first, second, third) = (
            resource_ids(&frames[0]),
            resource_ids(&frames[1]),
            resource_ids(&frames[2]),
        );
        assert!(
            first.iter().all(|id| second.contains(id)),
            "{first:?} {second:?}"
        );
        assert_eq!(second, third);
    }

    #[test]
    fn tiles_around_the_viewport_are_rastered_ahead() {
        let (mut host, frames) = tall_layer();
        host.composite();
        // Visible: rows 0 and 64, two tiles each. The interest rect reaches
        // 100px further down, to the rows at 128 and 192, so they are
        // ready before they show.
        assert_eq!(frames.lock().unwrap()[0].resource_list.len(), 4);
        assert_eq!(host.host_impl().resident_tiles(), 8);
    }

    #[test]
    fn the_same_background_needs_no_commit() {
        let (mut host, _frames) = tall_layer();
        host.composite();
        host.set_background_color(Color::WHITE);
        assert!(!host.needs_commit());
        host.set_background_color(Color::BLACK);
        assert!(host.needs_commit());
    }

    /// A layer billions of pixels wide and tall has tiles only near the
    /// viewport, and its last ones where they are: past f32's integers,
    /// adding a tile's width to the last one's left edge no longer moves.
    #[test]
    fn a_huge_layer_has_tiles_only_near_the_viewport() {
        let (mut host, frames) = host();
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 50.0, 50.0),
            flags: PaintFlags::fill(Color::rgb(255, 0, 0)),
        });
        list.finalize();
        host.set_root_layer(PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(4.0e9, 4.0e9),
            display_list: Arc::new(list),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        });
        host.set_viewport_rect_and_scale(Size::new(150, 100), 1.0, LocalSurfaceId::default());
        assert_eq!(host.composite(), Some(1));
        // The interest rect: the viewport grown by 150px on each side,
        // -150..300 by -150..250: columns 0..5 by rows 0..5 of 64px tiles,
        // 62 apart after the first's 63 (the fifth at 249).
        assert_eq!(host.host_impl().resident_tiles(), 25);
        assert_eq!(
            frames.lock().unwrap()[0]
                .root_pass()
                .unwrap()
                .quad_list
                .len(),
            6
        );
        let one = gfx::Vector2dF::new(1.0, 1.0);
        let tiling =
            super::PictureLayerTiling::new(SizeF::new(4.0e9, 4.0e9), one, Size::new(256, 256));
        let end = 4.0e9_f32;
        let (rows, columns) = tiling.tiles_in(RectF::new(end - 300.0, end - 300.0, 1000.0, 1000.0));
        // 254 texels apart (256 less the two borders): the first 255 wide,
        // the others 254, the last the rest.
        assert_eq!((rows.end, columns.end), (15_748_032, 15_748_032));
        let (last, _) = tiling.tile_rects((rows.end - 1, columns.end - 1));
        assert_eq!(last.x + last.width, end);
        // A rect up to a tile's end touches it alone; one from its last
        // pixel, it alone too.
        let small =
            super::PictureLayerTiling::new(SizeF::new(300.0, 100.0), one, Size::new(256, 256));
        assert_eq!(small.tiles_in(RectF::new(0.0, 0.0, 255.0, 1.0)).1, 0..1);
        assert_eq!(small.tiles_in(RectF::new(254.5, 0.0, 0.5, 1.0)).1, 0..1);
        assert_eq!(small.tiles_in(RectF::new(254.5, 0.0, 1.0, 1.0)).1, 0..2);
        assert_eq!(small.tiles_in(RectF::new(255.0, 0.0, 1.0, 1.0)).1, 1..2);
        // As wide as they are told to be, and as high; none is as it was
        // once that is another.
        let wide = Size::new(200, 60);
        let mut wide = super::PictureLayerTiling::new(SizeF::new(300.0, 100.0), one, wide);
        assert_eq!(
            wide.tiles_in(RectF::new(0.0, 0.0, 1000.0, 1000.0)),
            (0..2, 0..2)
        );
        assert_eq!(
            wide.tiles_in(RectF::new(199.0, 0.0, 1.0, 59.0)),
            (0..1, 1..2)
        );
        assert_eq!(
            wide.tile_rects((1, 0)),
            (
                RectF::new(0.0, 59.0, 199.0, 41.0),
                RectF::new(0.0, 58.0, 200.0, 42.0)
            )
        );
        assert!(!wide.cut_into(Size::new(200, 60), false));
        assert!(!wide.cut_into(Size::new(200, 60), true), "there were none");
        let tile = super::Tile::new(wide.tile_rects((1, 0)));
        wide.tiles.insert((1, 0), tile.clone());
        assert!(!wide.cut_into(Size::new(200, 60), true));
        assert!(wide.cut_into(Size::new(200, 60), false), "by another");
        wide.tiles.insert((1, 0), tile);
        assert!(wide.cut_into(Size::new(60, 200), false));
        assert!(wide.tiles.is_empty());
        assert_eq!(
            wide.tiles_in(RectF::new(0.0, 0.0, 1000.0, 1000.0)),
            (0..1, 0..6)
        );
        // A last tile cut at the content's edge, its border too.
        assert_eq!(
            small.tile_rects((0, 0)),
            (
                RectF::new(0.0, 0.0, 255.0, 100.0),
                RectF::new(0.0, 0.0, 256.0, 100.0)
            )
        );
        assert_eq!(
            small.tile_rects((0, 1)),
            (
                RectF::new(255.0, 0.0, 45.0, 100.0),
                RectF::new(254.0, 0.0, 46.0, 100.0)
            )
        );
    }

    #[test]
    fn tiles_far_from_the_viewport_are_released() {
        let (mut host, frames) = tall_layer();
        host.composite();
        let first = resource_ids(&frames.lock().unwrap()[0]);
        // 1500 is far past the interest rect around 0..100 (-100..200).
        host.set_root_scroll_offset(gfx::PointF::new(0.0, 1500.0));
        host.composite();
        host.set_root_scroll_offset(gfx::PointF::new(0.0, 0.0));
        host.composite();
        let frames = frames.lock().unwrap();
        // Back at the top, the tiles were rastered again: new resources.
        let again = resource_ids(&frames[2]);
        assert!(
            again.iter().all(|id| !first.contains(id)),
            "{first:?} {again:?}"
        );
    }

    /// [`tall_layer`], whose compositor makes its shared images by messages
    /// to Viz: the host, its frames, its shared images and what it sent.
    #[expect(clippy::type_complexity, reason = "a test's four handles")]
    fn tall_layer_sending() -> (
        LayerTreeHost<SingleThreadProxy>,
        Arc<Mutex<Vec<CompositorFrame>>>,
        Arc<crate::SharedImages>,
        Arc<Mutex<Vec<protocol::viz::CompositorFrameSinkMsg>>>,
    ) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let to = sent.clone();
        let images = crate::SharedImages::new(move |msg| {
            to.lock().unwrap().push(msg);
            Ok(())
        });
        let frames = Arc::new(Mutex::new(Vec::new()));
        let sink = frames.clone();
        let mut host = LayerTreeHost::new_single_threaded(
            LayerTreeSettings {
                default_tile_size: 64,
                shared_images: images.clone(),
                ..Default::default()
            },
            Box::new(move |_id: LocalSurfaceId, f: CompositorFrame| sink.lock().unwrap().push(f)),
        );
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 100.0, 2000.0),
            flags: PaintFlags::fill(Color::rgb(0, 0, 255)),
        });
        dots(&mut list, 100.0, 2000.0);
        list.finalize();
        host.set_root_layer(PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(100.0, 2000.0),
            display_list: Arc::new(list),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        });
        host.set_viewport_rect_and_scale(Size::new(100, 100), 1.0, LocalSurfaceId::default());
        (host, frames, images, sent)
    }

    /// With the channel to Viz over (the renderer is ending), no tile is
    /// drawn or sent, and the frame has none: nothing goes wrong for it.
    #[test]
    fn with_the_channel_to_viz_over_no_tile_is_drawn() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let to = sent.clone();
        let images = crate::SharedImages::with_regions(
            move |msg| {
                to.lock().unwrap().push(msg);
                Ok(())
            },
            |_| Err(protocol::viz::NoRegion::Gone),
        );
        let (mut host, frames) = tall_layer_with(images.clone());
        host.composite();
        assert!(sent.lock().unwrap().is_empty());
        assert_eq!(images.buffers_made(), 0);
        assert_eq!(host.host_impl().resident_tiles(), 0);
        let frames = frames.lock().unwrap();
        assert!(frames[0].resource_list.is_empty());
    }

    /// The `CreateSharedImage`s among `sent`: each one's mailbox and pixels.
    fn created(
        sent: &Mutex<Vec<protocol::viz::CompositorFrameSinkMsg>>,
    ) -> Vec<(protocol::viz::Mailbox, bytes::Bytes)> {
        sent.lock()
            .unwrap()
            .iter()
            .filter_map(|msg| match msg {
                protocol::viz::CompositorFrameSinkMsg::CreateSharedImage {
                    mailbox,
                    pixels,
                    ..
                } => Some((*mailbox, pixels.as_bytes()?.clone())),
                _ => None,
            })
            .collect()
    }

    /// A tile's pixels are copied nowhere on their way to Viz: it is drawn
    /// straight into a buffer of the shared images' pool, and that buffer
    /// is what the message carries. The frame names the tile's mailbox.
    /// Buffers Viz has handed back are drawn into again.
    #[test]
    fn a_tiles_pixels_go_to_viz_uncopied() {
        let (mut host, frames, images, sent) = tall_layer_sending();
        host.composite();
        let first = created(&sent);
        assert_eq!(first.len(), host.host_impl().resident_tiles());
        assert!(first.len() > 1);
        // One buffer made for each, and nothing drawn anywhere else.
        assert_eq!(images.buffers_made(), first.len());
        for (_, pixels) in &first {
            // The top left pixel of every tile is the blue fill.
            assert_eq!(pixels[..4], [0, 0, 255, 255]);
        }
        {
            let frames = frames.lock().unwrap();
            let resources = &frames[0].resource_list;
            assert_eq!(resources.len(), 4);
            for resource in resources {
                let mailbox = resource.shared_image.mailbox;
                let (_, pixels) = first
                    .iter()
                    .find(|(made, _)| *made == mailbox)
                    .expect("made");
                assert_eq!(
                    pixels.len(),
                    (resource.size.width * resource.size.height * 4) as usize
                );
            }
        }

        // Viz gives them all back; the tiles further down are drawn into
        // the same buffers.
        let buffers: Vec<*const u8> = first.iter().map(|(_, pixels)| pixels.as_ptr()).collect();
        sent.lock().unwrap().clear();
        for (mailbox, pixels) in first {
            drop(pixels);
            host.host_impl().shared_image_pixels_returned(mailbox);
        }
        let made = images.buffers_made();
        host.set_root_scroll_offset(gfx::PointF::new(0.0, 1500.0));
        host.composite();
        let second = created(&sent);
        assert!(!second.is_empty());
        assert!(
            second
                .iter()
                .any(|(_, pixels)| buffers.contains(&pixels.as_ptr())),
            "a buffer handed back is used again"
        );
        assert!(images.buffers_made() - made < second.len());
    }

    /// A tile that comes out one color goes to Viz as no shared image, and
    /// the buffer it was drawn into is the pool's again at once.
    #[test]
    fn a_one_color_tiles_buffer_is_the_pools_again() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let to = sent.clone();
        let images = crate::SharedImages::new(move |msg| {
            to.lock().unwrap().push(msg);
            Ok(())
        });
        let mut host = LayerTreeHost::new_single_threaded(
            LayerTreeSettings {
                default_tile_size: 64,
                shared_images: images.clone(),
                ..Default::default()
            },
            Box::new(|_: LocalSurfaceId, _: CompositorFrame| {}),
        );
        // Four tiles down, 62 apart (their texels 64 tall each, the last's
        // too), each all red but the last, which has a dot.
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 64.0, 250.0),
            flags: PaintFlags::fill(Color::rgb(255, 0, 0)),
        });
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(10.0, 200.0, 1.0, 1.0),
            flags: PaintFlags::fill(Color::BLACK),
        });
        list.finalize();
        host.set_root_layer(PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(64.0, 250.0),
            display_list: Arc::new(list),
            contents_opaque: false,
            background_color: Color::TRANSPARENT,
            invalidation: None,
            properties: Default::default(),
        });
        host.set_viewport_rect_and_scale(Size::new(64, 250), 1.0, LocalSurfaceId::default());
        host.composite();
        assert_eq!(created(&sent).len(), 1, "the dotted tile alone");
        // The three before it were drawn into one buffer, and the dotted
        // one into it too.
        assert_eq!(images.buffers_made(), 1);
    }

    /// A tile released tells Viz its shared image is done with.
    #[test]
    fn a_released_tile_destroys_its_shared_image() {
        let (mut host, frames, _images, sent) = tall_layer_sending();
        host.composite();
        let first: Vec<_> = created(&sent)
            .into_iter()
            .map(|(mailbox, _)| mailbox)
            .collect();
        host.set_root_scroll_offset(gfx::PointF::new(0.0, 1500.0));
        host.composite();
        frames.lock().unwrap().clear();
        let destroyed: Vec<_> = sent
            .lock()
            .unwrap()
            .iter()
            .filter_map(|msg| match msg {
                protocol::viz::CompositorFrameSinkMsg::DestroySharedImage { mailbox } => {
                    Some(*mailbox)
                }
                _ => None,
            })
            .collect();
        // Only the tiles around 1500 are left.
        assert!(
            first.iter().all(|mailbox| destroyed.contains(mailbox)),
            "{first:?} {destroyed:?}"
        );
        let alive = created(&sent).len() - destroyed.len();
        assert_eq!(alive, host.host_impl().resident_tiles());
    }

    /// When the GPU is lost, the tiles on it are rastered again into new
    /// shared images and the old ones let go; the tiles of one color stay;
    /// all of the next frame is damaged.
    #[test]
    fn losing_the_gpu_rasters_again_the_tiles_that_were_on_it() {
        let gpu = FakeGpu::default();
        let (mut host, frames) = host_with(gpu.images.clone());
        // Two by two tiles of 64, 62 apart: all red, the one at 63,0
        // dotted.
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 125.0, 125.0),
            flags: PaintFlags::fill(Color::rgb(255, 0, 0)),
        });
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(100.0, 10.0, 1.0, 1.0),
            flags: PaintFlags::fill(Color::BLACK),
        });
        list.finalize();
        host.set_root_layer(PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(125.0, 125.0),
            display_list: Arc::new(list),
            contents_opaque: false,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        });
        host.set_viewport_rect_and_scale(Size::new(125, 125), 1.0, LocalSurfaceId::default());
        host.composite();
        host.composite();
        assert_eq!(gpu.made(), 1);

        host.did_lose_layer_tree_frame_sink();
        host.composite();
        let prepared = host.host_impl().tiles_prepared();
        assert_eq!((prepared.rastered, prepared.kept), (1, 3));
        assert_eq!(gpu.made(), 2);
        let mut frames = frames.lock().unwrap();
        assert_eq!(damage(&frames[1]), RectF::default(), "nothing changed");
        assert_eq!(damage(&frames[2]), RectF::new(0.0, 0.0, 125.0, 125.0));
        assert_ne!(resource_ids(&frames[2]), resource_ids(&frames[1]));
        assert_eq!(frames[2].root_pass().unwrap().quad_list.len(), 4);
        // Viz is done with the frames before.
        frames.drain(..2);
        assert_eq!(gpu.alive(), 1, "the tile holds only the new one");
    }

    /// A layer placed after a `SurfaceLayer` in paint order (e.g. a browser's
    /// popup or higher z-index DOM box) comes before its quad, front to back;
    /// layers before it come after.
    #[test]
    fn a_layer_over_the_surfaces_is_drawn_in_front_of_them() {
        use protocol::viz::{FrameSinkId, SurfaceId};

        use crate::{Layer, SurfaceLayer};

        let (mut host, frames) = host();
        let mut page = DisplayItemList::new();
        dots(&mut page, 100.0, 100.0);
        page.finalize();
        let root = PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(100.0, 100.0),
            display_list: Arc::new(page),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        };
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 40.0, 40.0),
            flags: PaintFlags::fill(Color::rgb(255, 0, 0)),
        });
        list.finalize();
        let popup = PictureLayer {
            id: LayerId(3),
            bounds: SizeF::new(40.0, 40.0),
            display_list: Arc::new(list),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: LayerProperties {
                origin: gfx::PointF::new(10.0, 10.0),
                ..Default::default()
            },
        };
        let surface_id = SurfaceId {
            frame_sink_id: FrameSinkId {
                client_id: 1,
                sink_id: 1,
            },
            local_surface_id: LocalSurfaceId::default(),
        };
        let surface = SurfaceLayer {
            id: LayerId(2),
            bounds: SizeF::new(100.0, 100.0),
            surface_range: protocol::viz::SurfaceRange::single(surface_id),
            deadline_in_frames: None,
            background_color: Color::WHITE,
            properties: Default::default(),
            hit_testable: true,
            hit_test_ask: false,
        };
        host.set_layers(
            [Layer::from(root), Layer::from(surface), Layer::from(popup)],
            PropertyTrees::default(),
        );
        host.set_viewport_rect_and_scale(Size::new(100, 100), 1.0, LocalSurfaceId::default());
        host.composite();
        let frames = frames.lock().unwrap();
        let pass = frames[0].root_pass().unwrap();
        let quads = &pass.quad_list;
        assert_eq!(
            quads[0].material,
            Material::SolidColor {
                color: Color::rgb(255, 0, 0)
            }
        );
        assert_eq!(
            drawn_at(pass, &quads[0]),
            RectF::new(10.0, 10.0, 40.0, 40.0)
        );
        assert!(matches!(quads[1].material, Material::Surface { .. }));
        assert!(
            quads[2..]
                .iter()
                .all(|q| matches!(q.material, Material::Texture { .. }))
        );
    }

    /// A page of 100 by 100 (CSS px).
    fn page_of_dots() -> PictureLayer {
        let mut page = DisplayItemList::new();
        dots(&mut page, 100.0, 100.0);
        page.finalize();
        PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(100.0, 100.0),
            display_list: Arc::new(page),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        }
    }

    /// Draws `page` with `videos` over it, at a scale of 2.
    fn draw_with_videos(
        host: &mut LayerTreeHost<SingleThreadProxy>,
        page: PictureLayer,
        videos: Vec<crate::VideoLayer>,
        trees: PropertyTrees,
    ) {
        let videos = videos.into_iter().map(crate::Layer::from);
        let layers = std::iter::once(crate::Layer::from(page)).chain(videos);
        host.set_layers(layers, trees);
        host.set_viewport_rect_and_scale(Size::new(200, 200), 2.0, LocalSurfaceId::default());
        host.composite();
    }

    /// The video `stream` in a layer of 60 by 40 at (10, 20).
    fn video_layer(stream: u64) -> crate::VideoLayer {
        crate::VideoLayer {
            id: LayerId(1 + u32::try_from(stream).unwrap()),
            bounds: SizeF::new(60.0, 40.0),
            stream: protocol::viz::VideoStreamId(stream),
            rotation: VideoRotation::None,
            properties: LayerProperties {
                origin: gfx::PointF::new(10.0, 20.0),
                ..Default::default()
            },
        }
    }

    /// The videos' quads of `frame`'s root pass, front to back: where each
    /// is drawn, and what part of its picture is there.
    fn videos_in(frame: &CompositorFrame) -> Vec<(u64, RectF, RectF)> {
        let pass = frame.root_pass().unwrap();
        pass.quad_list
            .iter()
            .filter_map(|quad| match quad.material {
                Material::Video { stream, uv_rect } => {
                    Some((stream.0, drawn_at(pass, quad), uv_rect))
                }
                _ => None,
            })
            .collect()
    }

    /// A video layer is one quad naming its video, over what is under it, which its
    /// whole picture fills, at the screen's pixels.
    #[test]
    fn a_video_layer_is_one_quad_that_its_picture_fills() {
        let whole = RectF::new(0.0, 0.0, 1.0, 1.0);
        let (mut shown, frames) = host();
        draw_with_videos(
            &mut shown,
            page_of_dots(),
            vec![video_layer(4)],
            PropertyTrees::default(),
        );
        let frames = frames.lock().unwrap();
        let at = RectF::new(20.0, 40.0, 120.0, 80.0);
        assert_eq!(videos_in(&frames[0]), [(4, at, whole)]);
        let quads = &frames[0].root_pass().unwrap().quad_list;
        assert!(matches!(quads[0].material, Material::Video { .. }));
        assert!(quads.len() > 1, "over the page's");
        // Of no size, or off the screen: nothing.
        let mut flat = video_layer(4);
        flat.bounds.width = 0.0;
        let mut below = video_layer(4);
        below.properties.origin.y = 100.0;
        for layer in [flat, below] {
            let what = format!("{layer:?}");
            let (mut host, frames) = host();
            draw_with_videos(
                &mut host,
                page_of_dots(),
                vec![layer],
                PropertyTrees::default(),
            );
            assert_eq!(videos_in(&frames.lock().unwrap()[0]), [], "{what}");
        }
    }

    /// Its picture is turned to fill the same place: each of its corners comes to
    /// where that of the layer is so many quarters on, clockwise.
    #[test]
    fn a_video_layer_turns_its_picture() {
        use VideoRotation::{Half, None, Quarter, ThreeQuarters};
        // At the screen's pixels, from its top left clockwise.
        let corners = [(20.0, 40.0), (140.0, 40.0), (140.0, 120.0), (20.0, 120.0)];
        for (quarters, rotation) in [None, Quarter, Half, ThreeQuarters].into_iter().enumerate() {
            let mut layer = video_layer(4);
            layer.rotation = rotation;
            // The right half of what is seen is all that is left of it.
            let clipped = |layer: &crate::VideoLayer| {
                let mut trees = PropertyTrees::default();
                trees.clip.push(ClipNode {
                    parent: Some(ClipNodeId(0)),
                    transform: TransformNodeId(0),
                    rect: Some(RectF::new(40.0, 0.0, 100.0, 100.0)),
                    radii: Default::default(),
                    paths: Option::None,
                });
                let mut layer = layer.clone();
                layer.properties.clip = ClipNodeId(1);
                (layer, trees)
            };
            for (layer, trees, is_whole) in [
                (layer.clone(), PropertyTrees::default(), true),
                (clipped(&layer).0, clipped(&layer).1, false),
            ] {
                let (mut host, frames) = host();
                draw_with_videos(&mut host, page_of_dots(), vec![layer], trees);
                let frames = frames.lock().unwrap();
                let pass = frames[0].root_pass().unwrap();
                let quad = &pass.quad_list[0];
                let state = &pass.shared_quad_state_list[quad.shared_quad_state];
                let whole = RectF::new(0.0, 0.0, 1.0, 1.0);
                assert_eq!(videos_in(&frames[0])[0].2, whole, "{rotation:?}");
                assert_eq!(state.quad_layer_rect, Some(quad.rect));
                let clip = RectF::new(80.0, 0.0, 200.0, 200.0);
                assert_eq!(state.clip_rect, (!is_whole).then_some(clip));
                let own = [
                    (quad.rect.x, quad.rect.y),
                    (quad.rect.right(), quad.rect.y),
                    (quad.rect.right(), quad.rect.bottom()),
                    (quad.rect.x, quad.rect.bottom()),
                ];
                for (corner, (x, y)) in own.into_iter().enumerate() {
                    let point = gfx::PointF::new(x, y);
                    let at = state.quad_to_target_transform.map_point_2d(point).unwrap();
                    let expected = corners[(corner + quarters) % 4];
                    assert_eq!((at.x, at.y), expected, "{rotation:?}, corner {corner}");
                }
            }
        }
    }

    /// Where a clip keeps the layer's axes but not the screen's, the quad
    /// is cut to it, and to that part of the picture: it scales nothing.
    #[test]
    fn a_video_layer_cut_by_a_clip_in_its_space_shows_that_part() {
        let mut trees = PropertyTrees::default();
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: gfx::Transform::rotate(30.0),
            ..Default::default()
        });
        trees.clip.push(ClipNode {
            parent: Some(ClipNodeId(0)),
            transform: TransformNodeId(1),
            rect: Some(RectF::new(25.0, 20.0, 30.0, 10.0)),
            radii: Default::default(),
            paths: None,
        });
        let mut layer = video_layer(4);
        layer.properties.transform = TransformNodeId(1);
        layer.properties.clip = ClipNodeId(1);
        // The same part of what is seen, whichever way its picture is turned.
        for (rotation, rect, part) in [
            (
                VideoRotation::None,
                RectF::new(30.0, 0.0, 60.0, 20.0),
                RectF::new(0.25, 0.0, 0.5, 0.25),
            ),
            (
                VideoRotation::Quarter,
                RectF::new(0.0, 30.0, 20.0, 60.0),
                RectF::new(0.0, 0.25, 0.25, 0.5),
            ),
        ] {
            layer.rotation = rotation;
            let (mut host, frames) = host();
            draw_with_videos(
                &mut host,
                page_of_dots(),
                vec![layer.clone()],
                trees.clone(),
            );
            let frames = frames.lock().unwrap();
            let quads = &frames[0].root_pass().unwrap().quad_list;
            let Material::Video { uv_rect, .. } = quads[0].material else {
                panic!("a video: {:?}", quads[0]);
            };
            assert_eq!((quads[0].rect, uv_rect), (rect, part), "{rotation:?}");
        }
    }

    /// Its picture turned, or another video, is damage where the layer
    /// is; a commit with neither is none.
    #[test]
    fn a_video_layer_changed_is_damage_where_it_is() {
        let (mut host, frames) = host();
        let page = page_of_dots();
        let mut damage = |layers| {
            draw_with_videos(&mut host, page.clone(), layers, PropertyTrees::default());
            let frames = frames.lock().unwrap();
            frames.last().unwrap().root_pass().unwrap().damage_rect
        };
        damage(vec![video_layer(4)]);
        assert!(damage(vec![video_layer(4)]).is_empty());
        let there = RectF::new(20.0, 40.0, 120.0, 80.0);
        let mut turned = video_layer(4);
        turned.rotation = VideoRotation::Half;
        assert_eq!(damage(vec![turned]), there);
        let mut other = video_layer(5);
        other.id = video_layer(4).id;
        assert_eq!(damage(vec![other]), there);
    }

    /// A texture layer over the page, as [`video_layer`].
    fn texture_layer() -> crate::TextureLayer {
        let crate::VideoLayer {
            id,
            bounds,
            properties,
            ..
        } = video_layer(4);
        crate::TextureLayer {
            id,
            bounds,
            texture: None,
            nearest_neighbor: false,
            properties,
        }
    }

    /// A picture of 30 by 80 that WebGL draws.
    fn webgl_picture(images: &Arc<crate::SharedImages>, number: u64) -> crate::Texture {
        let context = WebGlContextId(3);
        crate::Texture::Image {
            image: images.create_webgl(protocol::webgl::WebGlPictureId { context, number }),
            size: PICTURE,
        }
    }

    const PICTURE: Size = Size::new(30, 80);

    /// Draws `layer` over `page`, at a scale of 2, with `texture` in it.
    fn draw_with_texture(
        host: &mut LayerTreeHost<SingleThreadProxy>,
        page: &PictureLayer,
        layer: crate::TextureLayer,
        texture: Option<&crate::Texture>,
        trees: PropertyTrees,
    ) {
        let id = layer.id;
        let layers = [crate::Layer::from(page.clone()), layer.into()];
        host.set_layers(layers, trees);
        if let Some(texture) = texture {
            host.set_texture(id, Some(texture));
        }
        host.set_viewport_rect_and_scale(Size::new(200, 200), 2.0, LocalSurfaceId::default());
        host.composite();
    }

    /// `frame`'s quads of `picture`, its resource in the frame, where each is drawn, and
    /// what part of the picture is there, in its pixels.
    fn textures_in(
        frame: &CompositorFrame,
        picture: &crate::Texture,
    ) -> Vec<(protocol::viz::TransferableResource, RectF, RectF)> {
        let crate::Texture::Image { image, .. } = picture else {
            panic!("{picture:?}");
        };
        let pass = frame.root_pass().unwrap();
        let mut resources = frame.resource_list.iter();
        let is_its = |resource: &&protocol::viz::TransferableResource| {
            resource.shared_image == protocol::viz::SharedImage::from_mailbox(image.mailbox())
        };
        let Some(resource) = resources.find(is_its) else {
            return Vec::new();
        };
        pass.quad_list
            .iter()
            .filter_map(|quad| match quad.material {
                Material::Texture {
                    resource_id,
                    tex_coord_rect,
                    ..
                } if resource_id == resource.id => {
                    Some((resource.clone(), drawn_at(pass, quad), tex_coord_rect))
                }
                _ => None,
            })
            .collect()
    }

    /// A texture layer is one quad over what is under it, which all of its picture fills,
    /// whatever its size. Without one it is nothing.
    #[test]
    fn a_texture_layer_is_one_quad_that_its_picture_fills() {
        let page = page_of_dots();
        let images = LayerTreeSettings::default().shared_images;
        let picture = webgl_picture(&images, 1);
        let (mut shown, frames) = host_with(images.clone());
        draw_with_texture(
            &mut shown,
            &page,
            texture_layer(),
            Some(&picture),
            Default::default(),
        );
        let frames = frames.lock().unwrap();
        let [(resource, at, part)] = &textures_in(&frames[0], &picture)[..] else {
            panic!("{:?}", frames[0]);
        };
        assert_eq!(resource.size, PICTURE);
        assert_eq!(*at, RectF::new(20.0, 40.0, 120.0, 80.0));
        assert_eq!(*part, RectF::new(0.0, 0.0, 30.0, 80.0));
        let quads = &frames[0].root_pass().unwrap().quad_list;
        let first = &quads[0].material;
        assert!(
            matches!(first, Material::Texture { resource_id, .. } if *resource_id == resource.id)
        );
        assert!(quads.len() > 1, "over the page's");
        for nearest_neighbor in [false, true] {
            let layer = crate::TextureLayer {
                nearest_neighbor,
                ..texture_layer()
            };
            let (mut host, frames) = host_with(images.clone());
            draw_with_texture(&mut host, &page, layer, Some(&picture), Default::default());
            let frames = frames.lock().unwrap();
            let first = &frames[0].root_pass().unwrap().quad_list[0].material;
            assert!(
                matches!(first, Material::Texture { nearest_neighbor: it, .. } if *it == nearest_neighbor)
            );
        }

        let mut flat = texture_layer();
        flat.bounds.width = 0.0;
        let mut below = texture_layer();
        below.properties.origin.y = 100.0;
        for (layer, has_picture) in [(flat, true), (below, true), (texture_layer(), false)] {
            let what = format!("{layer:?}");
            let (mut host, frames) = host_with(images.clone());
            let texture = has_picture.then_some(&picture);
            draw_with_texture(&mut host, &page, layer, texture, Default::default());
            let frames = frames.lock().unwrap();
            assert!(textures_in(&frames[0], &picture).is_empty(), "{what}");
            assert!(!frames[0].root_pass().unwrap().quad_list.is_empty());
        }
    }

    /// A texture layer that is turned, and a clip that is turned with it: a quarter to three of
    /// its width, and the first of its height.
    fn cut_by_a_clip_in_its_space() -> (crate::TextureLayer, PropertyTrees) {
        let mut trees = PropertyTrees::default();
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: gfx::Transform::rotate(30.0),
            ..Default::default()
        });
        trees.clip.push(ClipNode {
            parent: Some(ClipNodeId(0)),
            transform: TransformNodeId(1),
            rect: Some(RectF::new(25.0, 20.0, 30.0, 10.0)),
            radii: Default::default(),
            paths: None,
        });
        let mut layer = texture_layer();
        layer.properties.transform = TransformNodeId(1);
        layer.properties.clip = ClipNodeId(1);
        (layer, trees)
    }

    /// Where a clip keeps the layer's axes but not the screen's.
    #[test]
    fn a_texture_layer_cut_by_a_clip_in_its_space_shows_that_part() {
        let page = page_of_dots();
        let (layer, trees) = cut_by_a_clip_in_its_space();
        let images = LayerTreeSettings::default().shared_images;
        let picture = webgl_picture(&images, 1);
        let (mut host, frames) = host_with(images);
        draw_with_texture(&mut host, &page, layer, Some(&picture), trees);
        let frames = frames.lock().unwrap();
        let [(_, _, part)] = &textures_in(&frames[0], &picture)[..] else {
            panic!("{:?}", frames[0]);
        };
        assert_eq!(*part, RectF::new(7.5, 0.0, 15.0, 20.0));
    }

    /// What is presented on a canvas is held till Viz has a frame without it: it draws the one
    /// before till then.
    #[test]
    fn what_a_frame_shows_past_the_page_is_there_till_the_next() {
        let held = Arc::new(());
        let canvas = Presenter::Canvas(protocol::gpu_raster::PresentedCanvasId(1));
        // What is shown so by each frame that is sent, and how many have it as that is.
        let sent = Arc::new(Mutex::new(Vec::new()));
        let (sends, held_by) = (sent.clone(), Arc::downgrade(&held));
        let send = move |_: LocalSurfaceId, frame: CompositorFrame| {
            let quads = frame.root_pass().unwrap().quad_list.iter();
            let presented = quads.filter_map(|quad| match quad.material {
                Material::Presented {
                    by,
                    nearest_neighbor,
                    ..
                } => Some((by, nearest_neighbor)),
                _ => None,
            });
            let presented: Vec<_> = presented.collect();
            let is_held = held_by.strong_count() > 1;
            sends.lock().unwrap().push((presented, is_held));
        };
        let mut host =
            LayerTreeHost::new_single_threaded(LayerTreeSettings::default(), Box::new(send));
        let texture = crate::Texture::Presented(crate::PresentedTexture {
            by: canvas,
            held: held.clone(),
        });
        let page = page_of_dots();
        let layer = crate::TextureLayer {
            nearest_neighbor: true,
            ..texture_layer()
        };
        let trees = PropertyTrees::default;
        draw_with_texture(&mut host, &page, layer, Some(&texture), trees());
        drop(texture);
        host.set_layers([crate::Layer::from(page)], trees());
        host.composite();
        let all = [(vec![(canvas, true)], true), (vec![], true)];
        assert_eq!(*sent.lock().unwrap(), all);
        assert_eq!(Arc::strong_count(&held), 1);
    }

    /// What a context presents is one quad that names it, which all of the picture fills,
    /// whatever its size, and no resource of the frame's. Another context is damage where the
    /// layer is, and the same is none.
    #[test]
    fn a_texture_layer_shows_what_a_context_presents() {
        let page = page_of_dots();
        let (mut host, frames) = host_with(LayerTreeSettings::default().shared_images);
        let mut draw = |layer: crate::TextureLayer, context: Option<u64>, trees: PropertyTrees| {
            let texture = context.map(|id| {
                crate::Texture::Presented(crate::PresentedTexture {
                    by: Presenter::WebGl(WebGlContextId(id)),
                    held: Arc::new(()),
                })
            });
            draw_with_texture(&mut host, &page, layer, texture.as_ref(), trees);
            let frames = frames.lock().unwrap();
            let frame = frames.last().unwrap();
            let pass = frame.root_pass().unwrap();
            let quads = pass
                .quad_list
                .iter()
                .filter_map(|quad| match quad.material {
                    Material::Presented {
                        by: Presenter::WebGl(context),
                        uv_rect,
                        ..
                    } => Some((context.0, drawn_at(pass, quad), uv_rect)),
                    _ => None,
                });
            let quads: Vec<_> = quads.collect();
            (quads, frame.resource_list.len(), pass.damage_rect)
        };
        let trees = PropertyTrees::default;
        let there = RectF::new(20.0, 40.0, 120.0, 80.0);
        let whole = RectF::new(0.0, 0.0, 1.0, 1.0);
        let (none, tiles, _) = draw(texture_layer(), None, trees());
        assert!(none.is_empty());
        let drawn = |context| vec![(context, there, whole)];
        assert_eq!(
            draw(texture_layer(), Some(1), trees()),
            (drawn(1), tiles, there)
        );
        let (same, _, damage) = draw(texture_layer(), Some(1), trees());
        assert_eq!(same, drawn(1));
        assert!(damage.is_empty());
        let (other, _, damage) = draw(texture_layer(), Some(2), trees());
        assert_eq!((other, damage), (drawn(2), there));

        let (layer, trees) = cut_by_a_clip_in_its_space();
        let (cut, ..) = draw(layer, Some(2), trees);
        let [(2, _, part)] = cut[..] else {
            panic!("{cut:?}");
        };
        assert_eq!(part, RectF::new(0.25, 0.0, 0.5, 0.25));
    }

    /// Another picture is damage where the layer is, though nothing else of it changed; the
    /// same is none, and no commit, and frames go on naming it as they did.
    #[test]
    fn a_texture_layers_other_picture_is_damage_where_it_is() {
        let page = page_of_dots();
        let images = LayerTreeSettings::default().shared_images;
        let (mut host, frames) = host_with(images.clone());
        let [first, second] = [1, 2].map(|number| webgl_picture(&images, number));
        let last = |picture: &crate::Texture| {
            let frames = frames.lock().unwrap();
            let frame = frames.last().unwrap();
            let [(resource, ..)] = &textures_in(frame, picture)[..] else {
                panic!("{frame:?}");
            };
            (resource.id, frame.root_pass().unwrap().damage_rect)
        };
        draw_with_texture(
            &mut host,
            &page,
            texture_layer(),
            Some(&first),
            Default::default(),
        );
        let (id, _) = last(&first);
        // The layers are made again, as something else was painted.
        draw_with_texture(
            &mut host,
            &page,
            texture_layer(),
            Some(&first),
            Default::default(),
        );
        let (same, damage) = last(&first);
        assert_eq!(same, id);
        assert!(damage.is_empty());

        let layer = texture_layer().id;
        assert!(!host.needs_commit());
        host.set_texture(layer, Some(&first));
        host.set_texture(crate::LayerId(1), Some(&second));
        host.set_texture(crate::LayerId(99), Some(&second));
        assert!(!host.needs_commit());
        host.set_texture(layer, Some(&second));
        assert!(host.needs_commit());
        host.composite();
        let (other, damage) = last(&second);
        assert_ne!(other, id);
        assert_eq!(damage, RectF::new(20.0, 40.0, 120.0, 80.0));

        // There may be nothing on it any more.
        host.set_texture(layer, None);
        assert!(host.needs_commit());
        host.composite();
        let frames = frames.lock().unwrap();
        let frame = frames.last().unwrap();
        assert!(textures_in(frame, &second).is_empty());
        let damage = frame.root_pass().unwrap().damage_rect;
        assert_eq!(damage, RectF::new(20.0, 40.0, 120.0, 80.0));
    }

    /// A video's player hears when the page has it on the screen, and when
    /// it hasn't any more: scrolled away, no layer of the page's, or the
    /// page hidden. Not again while nothing changes.
    #[test]
    fn a_player_hears_when_its_video_is_on_the_screen() {
        use crate::VideoEvent::{ContextLost, Visible};
        let gpu = FakeGpu::default();
        let (mut host, _frames) = host_with(gpu.images.clone());
        let heard = Arc::new(Mutex::new(Vec::new()));
        let videos = ["first", "second"].map(|name| {
            let to = heard.clone();
            gpu.images
                .open_video(move |event| to.lock().unwrap().push((name, event)))
                .expect("room")
        });
        let heard = || std::mem::take(&mut *heard.lock().unwrap());
        let at = |video: &crate::VideoStream, y| {
            let mut layer = video_layer(video.id().0);
            layer.properties.origin.y = y;
            layer
        };
        let show = |host: &mut LayerTreeHost<SingleThreadProxy>, layers| {
            draw_with_videos(host, page_of_dots(), layers, PropertyTrees::default());
        };
        let [first, second] = &videos;
        show(&mut host, vec![at(first, 0.0), at(second, 200.0)]);
        assert_eq!(heard(), [("first", Visible(true))]);
        show(&mut host, vec![at(first, 10.0), at(second, 200.0)]);
        assert_eq!(heard(), []);
        show(&mut host, vec![at(first, -100.0), at(second, 90.0)]);
        assert_eq!(
            heard(),
            [("first", Visible(false)), ("second", Visible(true))]
        );
        host.host_impl_mut().set_visible(false);
        assert_eq!(heard(), [("second", Visible(false))]);
        host.host_impl_mut().set_visible(true);
        assert_eq!(heard(), [], "till it is drawn");
        show(&mut host, vec![at(second, 90.0)]);
        assert_eq!(heard(), [("second", Visible(true))]);
        show(&mut host, Vec::new());
        assert_eq!(heard(), [("second", Visible(false))]);
        host.host_impl_mut().did_lose_layer_tree_frame_sink();
        let mut lost = heard();
        lost.sort_by_key(|(name, _)| *name);
        assert_eq!(lost, [("first", ContextLost), ("second", ContextLost)]);
    }

    /// A frame has no more videos than Viz takes: the ones furthest back
    /// are left out, and nothing else.
    #[test]
    fn a_frame_has_no_more_videos_than_viz_takes() {
        use protocol::viz::MAX_VIDEO_STREAMS;
        let gpu = FakeGpu::default();
        let (mut host, frames) = host_with(gpu.images.clone());
        let last = MAX_VIDEO_STREAMS as u64 + 3;
        let layers = (1..=last).map(video_layer).collect();
        draw_with_videos(&mut host, page_of_dots(), layers, PropertyTrees::default());
        let frames = frames.lock().unwrap();
        assert_eq!(frames[0].check(false), Ok(()));
        let drawn: Vec<_> = videos_in(&frames[0]).iter().map(|v| v.0).collect();
        assert_eq!(drawn, (4..=last).rev().collect::<Vec<_>>());
        let quads = &frames[0].root_pass().unwrap().quad_list;
        assert!(quads.len() > MAX_VIDEO_STREAMS, "the page is there");
    }

    #[test]
    fn a_surface_layer_is_one_surface_quad_over_the_root() {
        use protocol::viz::{FrameSinkId, SurfaceId};

        use crate::{Layer, SurfaceLayer};

        let (mut host, frames) = host();
        let mut page = DisplayItemList::new();
        dots(&mut page, 100.0, 100.0);
        page.finalize();
        let root = PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(100.0, 100.0),
            display_list: Arc::new(page),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        };
        let surface_id = SurfaceId {
            frame_sink_id: FrameSinkId {
                client_id: 1,
                sink_id: 1,
            },
            local_surface_id: LocalSurfaceId::default(),
        };
        let layer = SurfaceLayer {
            id: LayerId(2),
            bounds: SizeF::new(100.0, 30.0),
            surface_range: protocol::viz::SurfaceRange::single(surface_id),
            deadline_in_frames: None,
            background_color: Color::WHITE,
            properties: LayerProperties {
                origin: gfx::PointF::new(0.0, 20.0),
                ..Default::default()
            },
            hit_testable: true,
            hit_test_ask: false,
        };
        host.set_layers(
            [Layer::from(root), Layer::from(layer)],
            PropertyTrees::default(),
        );
        host.set_viewport_rect_and_scale(Size::new(200, 200), 2.0, LocalSurfaceId::default());
        host.composite();
        let frames = frames.lock().unwrap();
        let pass = frames[0].root_pass().unwrap();
        let quads = &pass.quad_list;
        // In front of the tiles, at twice the CSS px.
        assert_eq!(
            drawn_at(pass, &quads[0]),
            RectF::new(0.0, 40.0, 200.0, 60.0)
        );
        assert_eq!(
            quads[0].material,
            Material::Surface {
                surface_range: protocol::viz::SurfaceRange::single(surface_id),
                default_background_color: Color::WHITE
            }
        );
        assert!(
            quads[1..]
                .iter()
                .all(|q| matches!(q.material, Material::Texture { .. }))
        );
        // Square: no rounded clip.
        let state = pass.shared_quad_state_list[quads[0].shared_quad_state];
        assert_eq!(state.rounded_clip, None);
    }

    #[test]
    fn a_surface_layer_s_corners_are_its_quad_s_rounded_clip() {
        use protocol::viz::{FrameSinkId, SurfaceId};

        use crate::{ClipNode, Layer, SurfaceLayer, TransformNodeId};

        let (mut host, frames) = host();
        let mut page = DisplayItemList::new();
        dots(&mut page, 100.0, 100.0);
        page.finalize();
        let root = PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(100.0, 100.0),
            display_list: Arc::new(page),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        };
        let surface_id = SurfaceId {
            frame_sink_id: FrameSinkId {
                client_id: 1,
                sink_id: 1,
            },
            local_surface_id: LocalSurfaceId::default(),
        };
        let mut trees = PropertyTrees::default();
        let clip = ClipNodeId(trees.clip.len());
        trees.clip.push(ClipNode {
            parent: Some(ClipNodeId(0)),
            transform: TransformNodeId(0),
            rect: Some(RectF::new(10.0, 20.0, 80.0, 30.0)),
            radii: [SizeF::new(8.0, 8.0); 4],
            paths: None,
        });
        let surface = SurfaceLayer {
            id: LayerId(2),
            bounds: SizeF::new(80.0, 30.0),
            surface_range: protocol::viz::SurfaceRange::single(surface_id),
            deadline_in_frames: None,
            background_color: Color::WHITE,
            properties: LayerProperties {
                origin: gfx::PointF::new(10.0, 20.0),
                clip,
                ..Default::default()
            },
            hit_testable: true,
            hit_test_ask: false,
        };
        host.set_layers([Layer::from(root), Layer::from(surface)], trees);
        host.set_viewport_rect_and_scale(Size::new(200, 200), 2.0, LocalSurfaceId::default());
        host.composite();
        let frames = frames.lock().unwrap();
        let pass = frames[0].root_pass().unwrap();
        let quad = &pass.quad_list[0];
        assert!(matches!(quad.material, Material::Surface { .. }));
        // Physical px: the quad's rect, radius 16.
        let state = pass.shared_quad_state_list[quad.shared_quad_state];
        assert_eq!(
            state.rounded_clip,
            Some(gfx::RRectF::uniform(
                RectF::new(20.0, 40.0, 160.0, 60.0),
                16.0
            ))
        );
        assert_eq!(
            (state.clip_rect, state.opacity),
            (Some(RectF::new(20.0, 40.0, 160.0, 60.0)), 1.0)
        );
        // The tiles under it aren't cut.
        assert!(pass.quad_list[1..].iter().all(|q| {
            pass.shared_quad_state_list[q.shared_quad_state]
                .rounded_clip
                .is_none()
        }));
    }

    #[test]
    fn surface_layer_moves_with_scroll_and_updates_damage_on_surface_change() {
        use protocol::viz::{EmbedToken, FrameSinkId, SurfaceId};

        use crate::{Layer, SurfaceLayer};

        let (mut host, frames) = host();
        let first_id = SurfaceId {
            frame_sink_id: FrameSinkId {
                client_id: 2,
                sink_id: 1,
            },
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: EmbedToken([1; 16]),
            },
        };
        let second_id = SurfaceId {
            frame_sink_id: FrameSinkId {
                client_id: 3,
                sink_id: 1,
            },
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: EmbedToken([2; 16]),
            },
        };
        let make_surface = |surface_id| SurfaceLayer {
            id: LayerId(2),
            bounds: SizeF::new(40.0, 30.0),
            surface_range: protocol::viz::SurfaceRange::single(surface_id),
            deadline_in_frames: None,
            background_color: Color::TRANSPARENT,
            properties: LayerProperties {
                origin: gfx::PointF::new(10.0, 50.0),
                ..Default::default()
            },
            hit_testable: true,
            hit_test_ask: false,
        };
        host.set_layers(
            [Layer::from(make_surface(first_id))],
            PropertyTrees::default(),
        );
        host.set_viewport_rect_and_scale(Size::new(200, 200), 1.0, LocalSurfaceId::default());
        host.composite();
        {
            let frames = frames.lock().unwrap();
            let pass = frames[0].root_pass().unwrap();
            assert_eq!(
                drawn_at(pass, &pass.quad_list[0]),
                RectF::new(10.0, 50.0, 40.0, 30.0)
            );
        }
        // Swapping only `surface_id` damages just the surface layer's rect.
        host.set_layers(
            [Layer::from(make_surface(second_id))],
            PropertyTrees::default(),
        );
        host.composite();
        {
            let frames = frames.lock().unwrap();
            let pass = frames[1].root_pass().unwrap();
            assert_eq!(pass.damage_rect, RectF::new(10.0, 50.0, 40.0, 30.0));
        }
        // Scrolling the root viewport moves the embedded surface quad too.
        host.set_root_scroll_offset(gfx::PointF::new(0.0, 20.0));
        host.set_needs_commit();
        host.composite();
        {
            let frames = frames.lock().unwrap();
            let pass = frames[2].root_pass().unwrap();
            assert_eq!(
                drawn_at(pass, &pass.quad_list[0]),
                RectF::new(10.0, 30.0, 40.0, 30.0)
            );
        }
    }

    #[test]
    fn viewport_intersection_limits_tile_preparation_and_drops_offscreen_tiles() {
        let (mut host, _frames) = host();
        let mut list = DisplayItemList::new();
        dots(&mut list, 256.0, 4096.0);
        list.finalize();
        let tall = PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(256.0, 4096.0),
            display_list: Arc::new(list),
            contents_opaque: false,
            background_color: Color::TRANSPARENT,
            invalidation: None,
            properties: Default::default(),
        };
        host.set_layers([tall], PropertyTrees::default());
        host.set_viewport_rect_and_scale(Size::new(256, 4096), 1.0, LocalSurfaceId::default());
        // Completely offscreen subframe: zero tiles prepared.
        host.set_viewport_intersection(Some(RectF::default()));
        host.composite();
        assert_eq!(host.host_impl().resident_tiles(), 0);

        // Test host uses 64px tiles (62px stride): 256px wide is 5 columns,
        // and top 100px visible + 256px prepaint margin = 356px is 6 rows (30
        // tiles), far fewer than the full 4096px viewport.
        host.set_viewport_intersection(Some(RectF::new(0.0, 0.0, 256.0, 100.0)));
        host.composite();
        let sliced = host.host_impl().resident_tiles();
        assert_eq!(sliced, 30);

        // Clearing `viewport_intersection` restores full viewport tiling.
        host.set_viewport_intersection(None);
        host.composite();
        assert!(host.host_impl().resident_tiles() > sliced * 4);
    }

    #[test]
    fn empty_viewport_draws_nothing() {
        let (mut host, frames) = host();
        host.set_viewport_rect_and_scale(Size::new(0, 0), 1.0, LocalSurfaceId::default());
        assert_eq!(host.composite(), None);
        assert!(frames.lock().unwrap().is_empty());
    }

    /// `bounds` of `list` alone, under a node of `matrix`, in a 200x200
    /// viewport at 1x.
    fn under(
        host: &mut LayerTreeHost<SingleThreadProxy>,
        matrix: gfx::Transform,
        bounds: SizeF,
        list: Arc<DisplayItemList>,
        invalidation: Option<&[RectF]>,
    ) {
        let mut trees = PropertyTrees::default();
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix,
            scroll: None,
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        host.set_layers(
            vec![PictureLayer {
                id: LayerId(1),
                bounds,
                display_list: list,
                contents_opaque: true,
                background_color: Color::WHITE,
                invalidation: invalidation.map(Arc::from),
                properties: LayerProperties {
                    transform: TransformNodeId(1),
                    ..Default::default()
                },
            }],
            trees,
        );
        viewport(host);
    }

    /// The picture layer `index` of the active tree.
    fn picture(host: &LayerTreeHost<SingleThreadProxy>, index: usize) -> &super::PictureLayerImpl {
        match &host.host_impl().active_tree.as_ref().unwrap().layers[index] {
            LayerImpl::Picture(layer) => layer,
            _ => panic!("not a picture layer"),
        }
    }

    /// A turned layer's quads are its tiles in its content space, which
    /// its state's matrix turns to where it is; its layer rect is its
    /// bounds there, for Viz to anti-alias its outside. A turn scales
    /// nothing: it is rastered at the device's scale.
    #[test]
    fn a_turned_layer_is_drawn_through_its_matrix() {
        let (mut host, frames) = host();
        let turned = gfx::Transform::translate(150.0, 20.0).then(&gfx::Transform::rotate(90.0));
        under(
            &mut host,
            turned,
            SizeF::new(100.0, 50.0),
            solid(100.0, 50.0, Color::rgb(0, 255, 0)),
            None,
        );
        host.composite();
        assert_eq!(
            picture(&host, 0).tiling.contents_scale,
            gfx::Vector2dF::new(1.0, 1.0)
        );
        let frames = frames.lock().unwrap();
        let pass = frames[0].root_pass().unwrap();
        let rects: Vec<RectF> = pass.quad_list.iter().map(|q| q.rect).collect();
        // Two tiles across its 100px: to 63, and the rest.
        assert_eq!(
            rects,
            [
                RectF::new(0.0, 0.0, 63.0, 50.0),
                RectF::new(63.0, 0.0, 37.0, 50.0)
            ]
        );
        let state = pass.shared_quad_state_list[pass.quad_list[0].shared_quad_state];
        assert_eq!(state.quad_to_target_transform, turned);
        assert_eq!(
            state.quad_layer_rect,
            Some(RectF::new(0.0, 0.0, 100.0, 50.0))
        );
        assert_eq!(state.clip_rect, None);
        // Where it is: turned a quarter, 50 wide and 100 tall, from 100.
        let at = pass
            .quad_list
            .iter()
            .map(|q| drawn_at(pass, q))
            .reduce(|a, b| a.union(&b))
            .unwrap();
        assert_eq!(at, RectF::new(100.0, 20.0, 50.0, 100.0));
    }

    /// A layer scaled is rastered at its scale on the screen, along each
    /// axis (the device's with it): its tiles are as many as its scaled
    /// size takes, and drawn the size it is.
    #[test]
    fn a_scaled_layer_is_rastered_at_its_scale() {
        let (mut host, frames) = host();
        let scaled = gfx::Transform::scale(2.0, 3.0);
        under(
            &mut host,
            scaled,
            SizeF::new(20.0, 10.0),
            solid(20.0, 10.0, Color::rgb(0, 255, 0)),
            None,
        );
        host.set_viewport_rect_and_scale(Size::new(400, 400), 2.0, LocalSurfaceId::default());
        host.composite();
        assert_eq!(
            picture(&host, 0).tiling.contents_scale,
            gfx::Vector2dF::new(4.0, 6.0)
        );
        let frames = frames.lock().unwrap();
        // 80x60: two tiles across (texels 0 to 64, and 62 to 80).
        let rastered: Vec<RectF> = picture(&host, 0)
            .tiling
            .tiles
            .values()
            .map(|tile| tile.raster_rect)
            .collect();
        assert_eq!(
            rastered,
            [
                RectF::new(0.0, 0.0, 64.0, 60.0),
                RectF::new(62.0, 0.0, 18.0, 60.0)
            ]
        );
        let pass = frames[0].root_pass().unwrap();
        let at = pass
            .quad_list
            .iter()
            .map(|q| drawn_at(pass, q))
            .reduce(|a, b| a.union(&b))
            .unwrap();
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
        assert!(
            near(at.x, 0.0) && near(at.y, 0.0) && near(at.width, 80.0) && near(at.height, 60.0),
            "{at:?}"
        );
    }

    /// The raster scale: the device's for a layer only moved; else its
    /// scale on the screen along each axis, the larger no more than five
    /// times the other, no less than a pixel across its shorter side, and
    /// no more than 10000 nor what its size can be at.
    #[test]
    fn a_layers_raster_scale_is_its_scale_on_the_screen_within_bounds() {
        let scale = |matrix: gfx::Transform, bounds: SizeF, device: f32| {
            let mut trees = PropertyTrees::default();
            trees.transform.push(TransformNode {
                parent: Some(TransformNodeId(0)),
                matrix,
                scroll: None,
                sticky: None,
                fixed: false,
                ..TransformNode::default()
            });
            let properties = LayerProperties {
                transform: TransformNodeId(1),
                ..Default::default()
            };
            super::ideal_contents_scale(&trees, &properties, bounds, device)
        };
        let v = gfx::Vector2dF::new;
        let size = SizeF::new(100.0, 100.0);
        assert_eq!(
            scale(gfx::Transform::translate(3.5, 0.25), size, 1.5),
            v(1.5, 1.5)
        );
        let turned = gfx::Transform::rotate(30.0).then(&gfx::Transform::scale(2.0, 3.0));
        let s = scale(turned, size, 2.0);
        assert!(
            (s.x - 4.0).abs() < 1e-5 && (s.y - 6.0).abs() < 1e-5,
            "{s:?}"
        );
        assert_eq!(
            scale(gfx::Transform::scale(1.0, 10.0), size, 1.0),
            v(1.0, 5.0)
        );
        assert_eq!(
            scale(gfx::Transform::scale(0.001, 0.001), size, 1.0),
            v(0.01, 0.01)
        );
        assert_eq!(
            scale(gfx::Transform::scale(1e6, 1e6), size, 1.0),
            v(10_000.0, 10_000.0)
        );
        let huge = scale(gfx::Transform::scale(1e4, 1e4), SizeF::new(1e6, 10.0), 1.0);
        assert!(
            (huge.x - 2147.4836).abs() < 1e-2 && huge.x == huge.y,
            "{huge:?}"
        );
        // Flattened: not drawn, at the device's scale meanwhile.
        assert_eq!(
            scale(gfx::Transform::scale(0.0, 1.0), size, 2.0),
            v(2.0, 2.0)
        );
    }

    /// One whose scale is another in the next frame, or that is in one,
    /// keeps the tiles it has at the device's scale, drawn at each.
    #[test]
    fn a_layer_whose_scale_will_change_keeps_its_tiles() {
        let (mut host, frames) = host();
        host.set_viewport_rect_and_scale(Size::new(200, 200), 2.0, LocalSurfaceId::default());
        let list = solid(50.0, 50.0, Color::rgb(0, 255, 0));
        // The first two and the last by the node around the layer's.
        for (scale, around, own) in [
            (0.5, true, false),
            (0.8, true, false),
            (1.1, false, true),
            (1.1, false, false),
            (1.0, false, false),
        ] {
            let mut trees = PropertyTrees::default();
            for (parent, will_change_transform) in [(0, around), (1, own)] {
                trees.transform.push(TransformNode {
                    parent: Some(TransformNodeId(parent)),
                    matrix: if parent == 0 {
                        gfx::Transform::scale(scale, scale)
                    } else {
                        gfx::Transform::IDENTITY
                    },
                    will_change_transform,
                    ..TransformNode::default()
                });
            }
            host.set_layers(
                vec![PictureLayer {
                    id: LayerId(1),
                    bounds: SizeF::new(50.0, 50.0),
                    display_list: Arc::clone(&list),
                    contents_opaque: true,
                    background_color: Color::WHITE,
                    invalidation: Some(Arc::from([])),
                    properties: LayerProperties {
                        transform: TransformNodeId(2),
                        ..Default::default()
                    },
                }],
                trees,
            );
            host.composite();
            let at = if around || own || scale == 1.0 {
                2.0
            } else {
                2.2
            };
            let raster = picture(&host, 0).tiling.contents_scale;
            assert!(
                (raster.x - at).abs() < 1e-5 && raster.x == raster.y,
                "{raster:?}"
            );
        }
        let frames = resources(&frames.lock().unwrap());
        assert_eq!(rastered(&frames[0], &frames[1]), 0);
        assert_eq!(rastered(&frames[1], &frames[2]), 0);
        // It is as it stays: rastered as large as it is.
        assert_eq!(rastered(&frames[2], &frames[3]), frames[3].len());
    }

    /// A layer scaled to nothing isn't drawn, nor are its tiles made.
    #[test]
    fn a_layer_scaled_to_nothing_isnt_drawn() {
        let (mut host, frames) = host();
        under(
            &mut host,
            gfx::Transform::scale(0.0, 1.0),
            SizeF::new(100.0, 50.0),
            solid(100.0, 50.0, Color::rgb(0, 255, 0)),
            None,
        );
        host.composite();
        assert!(picture(&host, 0).tiling.tiles.is_empty());
        assert!(
            frames.lock().unwrap()[0]
                .root_pass()
                .unwrap()
                .quad_list
                .is_empty()
        );
    }

    /// Only the tiles near the viewport of a long layer turned across it
    /// are made: the interest rect turned back into its content.
    #[test]
    fn a_turned_layer_has_tiles_only_near_the_viewport() {
        let (mut host, _frames) = host();
        let turned = gfx::Transform::translate(100.0, 0.0).then(&gfx::Transform::rotate(90.0));
        under(
            &mut host,
            turned,
            SizeF::new(4000.0, 50.0),
            solid(4000.0, 50.0, Color::rgb(0, 255, 0)),
            None,
        );
        host.composite();
        // Its x is the viewport's y: -200 to 400, the tiles from 0, 63,
        // ... to the one at 373.
        assert_eq!(host.host_impl().resident_tiles(), 7);
    }

    /// A turned layer's invalidation damages its bounds where it is drawn.
    #[test]
    fn a_turned_layers_damage_is_where_it_is_drawn() {
        let (mut host, frames) = host();
        let turned = gfx::Transform::translate(150.0, 20.0).then(&gfx::Transform::rotate(90.0));
        let green = solid(100.0, 50.0, Color::rgb(0, 255, 0));
        under(&mut host, turned, SizeF::new(100.0, 50.0), green, None);
        host.composite();
        under(
            &mut host,
            turned,
            SizeF::new(100.0, 50.0),
            solid(100.0, 50.0, Color::rgb(255, 0, 0)),
            Some(&[RectF::new(0.0, 0.0, 10.0, 5.0)]),
        );
        host.composite();
        assert_eq!(
            damage(&frames.lock().unwrap()[1]),
            RectF::new(145.0, 20.0, 5.0, 10.0)
        );
    }

    /// A tile's quad samples its own texels in its texture, past the
    /// border its neighbor's are copied into; an invalidation where a
    /// border reaches rasters both tiles again, one past it only its own.
    #[test]
    fn a_tiles_border_is_its_neighbors_texels() {
        let (mut host, frames) = host();
        let layer = |color, invalidation| PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(125.0, 50.0),
            display_list: solid(125.0, 50.0, color),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation,
            properties: Default::default(),
        };
        viewport(&mut host);
        draw(&mut host, layer(Color::rgb(0, 255, 0), None));
        {
            let frames = frames.lock().unwrap();
            let pass = frames[0].root_pass().unwrap();
            let second = pass.quad_list[1];
            assert_eq!(second.rect, RectF::new(63.0, 0.0, 62.0, 50.0));
            let Material::Texture {
                resource_id,
                tex_coord_rect,
                ..
            } = second.material
            else {
                panic!("{second:?}");
            };
            // Its texels from 62: its own from 63, one in.
            assert_eq!(tex_coord_rect, RectF::new(1.0, 0.0, 62.0, 50.0));
            let resource = frames[0]
                .resource_list
                .iter()
                .find(|r| r.id == resource_id)
                .unwrap();
            assert_eq!(resource.size, Size::new(63, 50));
        }
        let on_the_border = [RectF::new(63.25, 10.0, 0.5, 1.0)];
        draw(
            &mut host,
            layer(Color::rgb(255, 0, 0), Some(Arc::from(on_the_border))),
        );
        let past_it = [RectF::new(64.5, 10.0, 0.5, 1.0)];
        draw(
            &mut host,
            layer(Color::rgb(0, 0, 255), Some(Arc::from(past_it))),
        );
        let frames = frames.lock().unwrap();
        let ids = resources(&frames);
        assert_eq!(rastered(&ids[0], &ids[1]), 2, "the first's texels reach 64");
        assert_eq!(rastered(&ids[1], &ids[2]), 1, "the second's alone");
    }

    /// A container turned with its content: its clip is on the layer's
    /// axes, not the target's, so its quads are cut to it in the layer's
    /// space (and the layer rect with them), as it scrolls; there is no
    /// scissor of it.
    #[test]
    fn a_turned_containers_clip_cuts_its_quads() {
        let (mut host, frames) = host();
        let mut trees = PropertyTrees::default();
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: gfx::Transform::translate(100.0, 20.0).then(&gfx::Transform::rotate(30.0)),
            scroll: None,
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(1)),
            matrix: gfx::Transform::IDENTITY,
            scroll: Some(ElementId(7)),
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        trees.clip.push(ClipNode {
            parent: Some(ClipNodeId(0)),
            transform: TransformNodeId(1),
            rect: Some(RectF::new(0.0, 0.0, 80.0, 30.0)),
            radii: Default::default(),
            paths: None,
        });
        trees.scroll.push(ScrollTreeNode {
            parent: None,
            element: ElementId(7),
            scroller: ScrollNode {
                container_bounds: SizeF::new(80.0, 30.0),
                bounds: SizeF::new(100.0, 300.0),
                user_scrollable_horizontal: true,
                user_scrollable_vertical: true,
            },
            transform: TransformNodeId(1),
            border_box: RectF::new(0.0, 0.0, 80.0, 30.0),
            container: RectF::new(0.0, 0.0, 80.0, 30.0),
            clip: ClipNodeId(0),
            overflow_clip: ClipNodeId(1),
            effect: crate::EffectNodeId(0),
            is_rtl: false,
            scroll_translation: TransformNodeId(2),
            main_thread_scroll_hit_test_region: Arc::from([]),
            wheel_event_handler_region: Arc::from([]),
        });
        let content = PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(100.0, 300.0),
            display_list: solid(100.0, 300.0, Color::rgb(0, 255, 0)),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: LayerProperties {
                transform: TransformNodeId(2),
                clip: ClipNodeId(1),
                ..Default::default()
            },
        };
        host.set_layers(vec![content], trees);
        viewport(&mut host);
        host.composite();
        host.set_scroll_offsets(ScrollOffsets::from([(
            ElementId(7),
            gfx::PointF::new(0.0, 10.0),
        )]));
        host.composite();
        let frames = frames.lock().unwrap();
        let near = |a: RectF, b: RectF| {
            [a.x - b.x, a.y - b.y, a.width - b.width, a.height - b.height]
                .iter()
                .all(|d| d.abs() < 1e-3)
        };
        for (frame, top) in frames.iter().zip([0.0, 10.0]) {
            let pass = frame.root_pass().unwrap();
            let state = pass.shared_quad_state_list[pass.quad_list[0].shared_quad_state];
            assert_eq!(state.clip_rect, None, "no scissor");
            let cut = RectF::new(0.0, top, 80.0, 30.0);
            assert!(near(state.quad_layer_rect.unwrap(), cut), "{state:?}");
            let quads: Vec<(RectF, RectF)> = pass
                .quad_list
                .iter()
                .map(|q| match q.material {
                    Material::Texture { tex_coord_rect, .. } => (q.rect, tex_coord_rect),
                    other => panic!("{other:?}"),
                })
                .collect();
            // Two tiles across, cut at 80; the second's texels from 62.
            assert_eq!(quads.len(), 2, "{quads:?}");
            assert!(
                near(quads[0].0, RectF::new(0.0, top, 63.0, 30.0)),
                "{quads:?}"
            );
            assert!(
                near(quads[0].1, RectF::new(0.0, top, 63.0, 30.0)),
                "{quads:?}"
            );
            assert!(
                near(quads[1].0, RectF::new(63.0, top, 17.0, 30.0)),
                "{quads:?}"
            );
            assert!(
                near(quads[1].1, RectF::new(1.0, top, 17.0, 30.0)),
                "{quads:?}"
            );
        }
    }

    /// A layer only moved, by parts of a pixel, is drawn on whole pixels:
    /// its matrix is the nearest whole move (cc's snapping), at 1x and 2x.
    #[test]
    fn a_layer_only_moved_is_drawn_on_whole_pixels() {
        for (scale, at) in [(1.0, (10.0, 1.0)), (2.0, (21.0, 1.0))] {
            let (mut host, frames) = host();
            let moved = gfx::Transform::translate(10.25, 0.5);
            under(
                &mut host,
                moved,
                SizeF::new(20.0, 20.0),
                solid(20.0, 20.0, Color::rgb(0, 255, 0)),
                None,
            );
            host.set_viewport_rect_and_scale(Size::new(200, 200), scale, LocalSurfaceId::default());
            host.composite();
            let frames = frames.lock().unwrap();
            let pass = frames[0].root_pass().unwrap();
            let state = pass.shared_quad_state_list[pass.quad_list[0].shared_quad_state];
            assert_eq!(
                state.quad_to_target_transform,
                gfx::Transform::translate(at.0, at.1),
                "at {scale}x"
            );
        }
    }

    /// A tile takes its texels' bytes, its border's too: of two tiles of
    /// 64 and 63 texels across (63 and 62 their own), the memory for the
    /// first's and the second's own isn't enough for both.
    #[test]
    fn a_tile_takes_its_borders_bytes_too() {
        let (mut host, _frames) = host();
        let mut list = DisplayItemList::new();
        dots(&mut list, 125.0, 10.0);
        list.finalize();
        host.set_root_layer(PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(125.0, 10.0),
            display_list: Arc::new(list),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        });
        host.set_tile_memory_limit((64 + 62) * 10 * 4);
        viewport(&mut host);
        host.composite();
        let prepared = host.host_impl().tiles_prepared();
        assert_eq!((prepared.rastered, prepared.over_budget), (1, 1));
    }

    /// An effect after the root (`parent` its index), in the document's
    /// space and clip.
    fn effect(
        parent: usize,
        opacity: f32,
        reason: Option<crate::RenderSurfaceReason>,
    ) -> crate::EffectNode {
        crate::EffectNode {
            parent: Some(crate::EffectNodeId(parent)),
            transform: TransformNodeId(0),
            clip: ClipNodeId(0),
            opacity,
            filter: None,
            backdrop_filter: None,
            backdrop_filter_bounds: None,
            blend_mode: protocol::viz::BlendMode::SrcOver,
            render_surface_reason: reason,
        }
    }

    /// 100 x 100 of `color` at `x` (a transform node of its own, after the
    /// root's and `trees`' others), in `effect`.
    fn layer_in(
        trees: &mut PropertyTrees,
        id: u32,
        x: f32,
        effect: usize,
        color: Color,
    ) -> PictureLayer {
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: gfx::Transform::translate(f64::from(x), 0.0),
            scroll: None,
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        PictureLayer {
            id: LayerId(id),
            bounds: SizeF::new(100.0, 100.0),
            display_list: solid(100.0, 100.0, color),
            contents_opaque: false,
            invalidation: None,
            properties: LayerProperties {
                transform: TransformNodeId(trees.transform.len() - 1),
                effect: crate::EffectNodeId(effect),
                ..Default::default()
            },
            ..document_layer(id, 100.0, color, None)
        }
    }

    /// `layers` drawn on a 200 x 200 viewport, under `trees`: the frame.
    fn drawn(trees: PropertyTrees, layers: Vec<PictureLayer>) -> CompositorFrame {
        drawn_in(200, trees, layers)
    }

    /// The same on a viewport of `side` x `side`.
    fn drawn_in(side: u32, trees: PropertyTrees, layers: Vec<PictureLayer>) -> CompositorFrame {
        let (mut host, frames) = host();
        let size = Size::new(side, side);
        host.set_viewport_rect_and_scale(size, 1.0, LocalSurfaceId::default());
        host.set_layers(layers, trees);
        host.composite();
        frames.lock().unwrap().last().unwrap().clone()
    }

    /// The states of `pass`'s quads, in the order of its quads.
    fn states(pass: &protocol::viz::CompositorRenderPass) -> Vec<protocol::viz::SharedQuadState> {
        pass.quad_list
            .iter()
            .map(|q| pass.shared_quad_state_list[q.shared_quad_state])
            .collect()
    }

    /// The pass a quad draws, if it draws one.
    fn pass_drawn(quad: &protocol::viz::DrawQuad) -> Option<protocol::viz::RenderPassId> {
        match quad.material {
            Material::RenderPass { render_pass_id } => Some(render_pass_id),
            _ => None,
        }
    }

    /// A path clip's effect is a render surface over one layer too (cc's
    /// `kClipPath`); its mask layer's quads are drawn `DstIn` in it, its
    /// clear tiles too (outside its paths: they clear what is under them,
    /// where a picture layer's are left out).
    #[test]
    fn a_mask_layers_quads_are_drawn_dst_in_its_clear_tiles_too() {
        use protocol::viz::BlendMode;
        let mut trees = PropertyTrees::default();
        trees
            .effect
            .push(effect(0, 1.0, Some(crate::RenderSurfaceReason::ClipPath)));
        let wide = |layer: PictureLayer, painted: f32, color: Color| PictureLayer {
            bounds: SizeF::new(400.0, 100.0),
            display_list: solid(painted, 100.0, color),
            ..layer
        };
        let content = wide(
            layer_in(&mut trees, 1, 0.0, 1, Color::rgb(0, 128, 0)),
            400.0,
            Color::rgb(0, 128, 0),
        );
        let mut mask = wide(
            layer_in(&mut trees, 2, 0.0, 1, Color::BLACK),
            100.0,
            Color::BLACK,
        );
        mask.properties.blend_mode = BlendMode::DstIn;
        let (mut host, frames) = host();
        host.set_viewport_rect_and_scale(Size::new(400, 400), 1.0, LocalSurfaceId::default());
        host.set_layers(vec![content, mask], trees);
        host.composite();
        let frame = frames.lock().unwrap().last().unwrap().clone();
        let [surface, root] = &frame.render_pass_list[..] else {
            panic!("two passes: {:?}", frame.render_pass_list);
        };
        assert!(
            states(root)
                .iter()
                .all(|s| s.blend_mode == BlendMode::SrcOver)
        );
        let masked: Vec<&protocol::viz::DrawQuad> = surface
            .quad_list
            .iter()
            .filter(|q| {
                surface.shared_quad_state_list[q.shared_quad_state].blend_mode == BlendMode::DstIn
            })
            .collect();
        // Front to back: the mask's first, over the content's.
        assert_eq!(
            surface.shared_quad_state_list[surface.quad_list[0].shared_quad_state].blend_mode,
            BlendMode::DstIn
        );
        assert!(
            masked
                .iter()
                .any(|q| matches!(q.material, Material::SolidColor { color } if color.a == 0)),
            "{masked:?}"
        );
        assert!(
            masked
                .iter()
                .any(|q| !matches!(q.material, Material::SolidColor { color } if color.a == 0))
        );
        assert_eq!(frame.check(false), Ok(()));
    }

    /// `layer` as big as `width` x `height`, all of it `color`.
    fn sized(layer: PictureLayer, width: f32, height: f32, color: Color) -> PictureLayer {
        PictureLayer {
            bounds: SizeF::new(width, height),
            display_list: solid(width, height, color),
            ..layer
        }
    }

    /// What is masked is seen only where the mask is, which clears nothing
    /// past its quads: the render surface is no bigger. Of an empty mask, or
    /// one out of sight, nothing is drawn, nor of what it is over.
    #[test]
    fn a_masks_render_surface_is_where_the_mask_is() {
        use protocol::viz::BlendMode;
        let green = Color::rgb(0, 128, 0);
        let masked = |x: f32, width: f32, height: f32| {
            let mut trees = PropertyTrees::default();
            let of_mask = effect(0, 0.5, Some(crate::RenderSurfaceReason::Mask));
            trees.effect.push(of_mask);
            let content = layer_in(&mut trees, 1, 0.0, 1, green);
            let content = sized(content, 180.0, 90.0, green);
            let mask = layer_in(&mut trees, 2, x, 1, Color::BLACK);
            let mut mask = sized(mask, width, height, Color::BLACK);
            mask.properties.blend_mode = BlendMode::DstIn;
            let frame = drawn(trees, vec![content, mask]);
            assert_eq!(frame.check(false), Ok(()));
            frame
        };
        let frame = masked(10.0, 50.0, 60.0);
        let [surface, root] = &frame.render_pass_list[..] else {
            panic!("two passes: {:?}", frame.render_pass_list);
        };
        assert_eq!(surface.output_rect, RectF::new(10.0, 0.0, 50.0, 60.0));
        assert_eq!(states(surface)[0].blend_mode, BlendMode::DstIn);
        assert!(
            states(surface)
                .iter()
                .any(|s| s.blend_mode == BlendMode::SrcOver)
        );
        let [quad] = &root.quad_list[..] else {
            panic!("the surface's: {root:?}");
        };
        assert_eq!(quad.rect, surface.output_rect);
        assert_eq!(states(root)[0].opacity, 0.5);
        // As big as what is masked, where the mask is bigger.
        let frame = masked(-10.0, 400.0, 400.0);
        assert_eq!(
            frame.render_pass_list[0].output_rect,
            RectF::new(0.0, 0.0, 180.0, 90.0)
        );
        for (x, width) in [(10.0, 0.0), (500.0, 50.0)] {
            let frame = masked(x, width, 60.0);
            let [root] = &frame.render_pass_list[..] else {
                panic!("the root's alone: {:?}", frame.render_pass_list);
            };
            assert!(root.quad_list.is_empty(), "{root:?}");
        }
    }

    /// An effect with a `backdrop-filter`, one in it of its mask, and a layer
    /// of 100 x 100 at (10, 0) in it under one, `mask`, in the other.
    fn backdrop_masked(mask: SizeF, color: Color) -> (PropertyTrees, Vec<PictureLayer>) {
        let mut trees = PropertyTrees::default();
        let parent = trees.effect.len();
        trees.effect.push(crate::EffectNode {
            backdrop_filter: Some(compositor_paint::ImageFilter::Blur { sigma: 2.0 }),
            backdrop_filter_bounds: Some(gfx::RRectF::from_rect(RectF::new(
                10.0, 0.0, 100.0, 100.0,
            ))),
            ..effect(0, 1.0, Some(crate::RenderSurfaceReason::BackdropFilter))
        });
        let reason = Some(crate::RenderSurfaceReason::BackdropMask);
        trees.effect.push(effect(parent, 1.0, reason));
        let green = Color::rgb(0, 128, 0);
        let content = layer_in(&mut trees, 1, 10.0, parent, green);
        let of_mask = layer_in(&mut trees, 2, 10.0, parent + 1, color);
        let of_mask = sized(of_mask, mask.width, mask.height, color);
        (trees, vec![content, of_mask])
    }

    /// The mask of a `backdrop-filter`'s effect is a pass before its own,
    /// which names it: no quad draws it. Of an empty one, nothing is drawn.
    #[test]
    fn a_backdrop_mask_is_a_pass_no_quad_draws() {
        use protocol::viz::BlendMode;
        let (trees, layers) = backdrop_masked(SizeF::new(40.0, 160.0), Color::BLACK);
        let frame = drawn(trees, layers);
        assert_eq!(frame.check(false), Ok(()));
        let [mask, surface, root] = &frame.render_pass_list[..] else {
            panic!("three passes: {:?}", frame.render_pass_list);
        };
        assert_eq!(surface.backdrop_mask, Some(mask.id));
        assert_eq!((mask.backdrop_mask, root.backdrop_mask), (None, None));
        // Over what is there.
        assert_eq!(mask.output_rect, RectF::new(10.0, 0.0, 40.0, 100.0));
        assert_eq!(surface.output_rect, RectF::new(10.0, 0.0, 100.0, 100.0));
        assert!(!mask.quad_list.is_empty());
        assert!(
            states(mask)
                .iter()
                .all(|s| s.blend_mode == BlendMode::SrcOver)
        );
        assert_eq!(surface.quad_list.iter().find_map(pass_drawn), None);
        let of_root: Vec<_> = root.quad_list.iter().filter_map(pass_drawn).collect();
        assert_eq!(of_root, [surface.id]);

        let (trees, layers) = backdrop_masked(SizeF::new(0.0, 0.0), Color::BLACK);
        let frame = drawn(trees, layers);
        assert_eq!(frame.render_pass_list.len(), 1);
        assert!(frame.render_pass_list[0].quad_list.is_empty());
    }

    /// One with a mask takes two passes: with one left, it is drawn into what
    /// it is in, without its mask, which isn't drawn as a picture there.
    #[test]
    fn a_backdrop_mask_isnt_drawn_with_no_pass_for_it() {
        use protocol::viz::MAX_RENDER_PASSES;
        let magenta = Color::rgb(255, 0, 255);
        for (left, passes) in [(2, MAX_RENDER_PASSES), (1, MAX_RENDER_PASSES - 1)] {
            let (mut trees, mut layers) = backdrop_masked(SizeF::new(40.0, 40.0), magenta);
            for layer in &mut layers {
                // Of one color, which its quads say.
                let color = if layer.id == LayerId(2) {
                    magenta
                } else {
                    Color::WHITE
                };
                let mut list = DisplayItemList::new();
                list.push_op(PaintOp::DrawRect {
                    rect: RectF::from_size(layer.bounds),
                    flags: PaintFlags::fill(color),
                });
                list.finalize();
                layer.display_list = Arc::new(list);
            }
            // Painted after it, and so drawn before.
            for id in 0..MAX_RENDER_PASSES - 1 - left {
                let at = trees.effect.len();
                trees.effect.push(crate::EffectNode {
                    backdrop_filter: Some(compositor_paint::ImageFilter::Blur { sigma: 1.0 }),
                    backdrop_filter_bounds: Some(gfx::RRectF::from_rect(RectF::new(
                        0.0, 0.0, 10.0, 10.0,
                    ))),
                    ..effect(0, 1.0, Some(crate::RenderSurfaceReason::BackdropFilter))
                });
                layers.push(empty_layer_in(u32::try_from(id).unwrap() + 3, at));
            }
            let frame = drawn(trees, layers);
            assert_eq!(frame.check(false), Ok(()));
            assert_eq!(frame.render_pass_list.len(), passes, "{left}");
            let root = frame.root_pass().unwrap();
            let has = |color: Color| {
                let is = |q: &protocol::viz::DrawQuad| q.material == Material::SolidColor { color };
                root.quad_list.iter().any(is)
            };
            assert_eq!(has(Color::WHITE), left == 1, "{left}");
            assert!(!has(magenta), "{left}");
        }
    }

    /// An effect with `filter` around what is in it, in the document's
    /// space and clip.
    fn filtered(filter: compositor_paint::ImageFilter) -> crate::EffectNode {
        crate::EffectNode {
            filter: Some(filter),
            ..effect(0, 1.0, Some(crate::RenderSurfaceReason::Filter))
        }
    }

    /// A filter over one layer is a render surface all the same (cc's
    /// `kFilter`): Viz draws it on the pass, in its pixels (at 2x, sigmas
    /// and offsets twice the CSS px), which is grown by how far it reaches
    /// along each axis, so that what it spreads is in it, clear at its
    /// edges.
    #[test]
    fn a_filter_is_drawn_on_a_render_surface_grown_by_its_reach() {
        use compositor_paint::ImageFilter;
        use protocol::viz::FilterOperation;
        let blue = Color::rgb(0, 0, 255);
        let mut trees = PropertyTrees::default();
        trees.effect.push(filtered(ImageFilter::Chain(
            [
                ImageFilter::Blur { sigma: 2.0 },
                ImageFilter::DropShadow {
                    offset: (3.0, -1.0),
                    sigma: 1.0,
                    color: blue,
                    shadow_only: false,
                },
            ]
            .into(),
        )));
        let layers = vec![layer_in(&mut trees, 1, 50.0, 1, Color::rgb(0, 128, 0))];
        let (mut host, frames) = host();
        host.set_viewport_rect_and_scale(Size::new(400, 400), 2.0, LocalSurfaceId::default());
        host.set_layers(layers, trees);
        host.composite();
        let frame = frames.lock().unwrap().last().unwrap().clone();
        let [surface, root] = &frame.render_pass_list[..] else {
            panic!("two passes: {:?}", frame.render_pass_list);
        };
        assert_eq!(
            surface.filters,
            [
                FilterOperation::Blur {
                    sigma: gfx::Vector2dF::new(4.0, 4.0)
                },
                FilterOperation::DropShadow {
                    offset: gfx::Vector2dF::new(6.0, -2.0),
                    sigma: gfx::Vector2dF::new(2.0, 2.0),
                    color: blue,
                    shadow_only: false,
                },
            ]
        );
        // The layer at 100..300 by 0..200 (2x), grown by the blur's 12 and
        // the shadow's 6 + 6 across, 2 + 6 down.
        assert_eq!(surface.output_rect, RectF::new(76.0, -20.0, 248.0, 240.0));
        let [quad] = &root.quad_list[..] else {
            panic!("one quad: {:?}", root.quad_list);
        };
        assert_eq!(pass_drawn(quad), Some(surface.id));
        assert_eq!(quad.rect, surface.output_rect);
        assert!(root.filters.is_empty());
        assert_eq!(frame.check(false), Ok(()));
    }

    /// A filter in a space scaled differently along each axis is drawn in
    /// the render surface's pixels, scaled as it is (cc's `filters_scale`).
    #[test]
    fn a_filter_is_scaled_as_its_render_surface_is() {
        use compositor_paint::ImageFilter;
        let mut trees = PropertyTrees::default();
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: gfx::Transform::scale(2.0, 1.0),
            scroll: None,
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        trees.effect.push(crate::EffectNode {
            transform: TransformNodeId(1),
            ..filtered(ImageFilter::Blur { sigma: 2.0 })
        });
        let layers = vec![layer_in(&mut trees, 1, 0.0, 1, Color::rgb(0, 128, 0))];
        let frame = drawn(trees, layers);
        assert_eq!(
            frame.render_pass_list[0].filters,
            [protocol::viz::FilterOperation::Blur {
                sigma: gfx::Vector2dF::new(4.0, 2.0)
            }]
        );
    }

    fn empty_layer_in(id: u32, effect: usize) -> PictureLayer {
        let mut list = compositor_paint::DisplayItemList::new();
        list.finalize();
        PictureLayer {
            id: LayerId(id),
            bounds: SizeF::new(0.0, 0.0),
            display_list: Arc::new(list),
            contents_opaque: false,
            invalidation: None,
            properties: LayerProperties {
                transform: TransformNodeId(0),
                effect: crate::EffectNodeId(effect),
                ..Default::default()
            },
            ..document_layer(id, 0.0, Color::TRANSPARENT, None)
        }
    }

    #[test]
    fn backdrop_filter_empty_layer_emits_scaled_pass_and_bounds() {
        use compositor_paint::ImageFilter;
        let mut trees = PropertyTrees::default();
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: gfx::Transform::scale(2.0, 1.0),
            scroll: None,
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        let bounds = gfx::RRectF {
            rect: RectF::new(5.0, 10.0, 40.0, 30.0),
            radii: [SizeF::new(6.0, 4.0); 4],
        };
        trees.effect.push(crate::EffectNode {
            transform: TransformNodeId(1),
            backdrop_filter: Some(ImageFilter::Blur { sigma: 2.0 }),
            backdrop_filter_bounds: Some(bounds),
            ..effect(0, 1.0, Some(crate::RenderSurfaceReason::BackdropFilter))
        });
        let frame = drawn(trees, vec![empty_layer_in(1, 1)]);
        assert_eq!(frame.render_pass_list.len(), 2);
        let pass = &frame.render_pass_list[0];
        assert!(pass.quad_list.is_empty());
        assert_eq!(
            pass.backdrop_filters,
            [protocol::viz::FilterOperation::Blur {
                sigma: gfx::Vector2dF::new(4.0, 2.0)
            }]
        );
        assert_eq!(
            pass.backdrop_filter_bounds,
            Some(gfx::RRectF {
                rect: RectF::new(10.0, 10.0, 80.0, 30.0),
                radii: [SizeF::new(12.0, 4.0); 4],
            })
        );
        assert_eq!(pass.output_rect, RectF::new(10.0, 10.0, 80.0, 30.0));
        assert_eq!(frame.check(false), Ok(()));
    }

    #[test]
    fn backdrop_filter_overflowing_child_enlarges_output_without_expanding_bounds() {
        use compositor_paint::ImageFilter;
        let mut trees = PropertyTrees::default();
        let bounds = gfx::RRectF::uniform(RectF::new(0.0, 0.0, 40.0, 30.0), 8.0);
        trees.effect.push(crate::EffectNode {
            backdrop_filter: Some(ImageFilter::Blur { sigma: 3.0 }),
            backdrop_filter_bounds: Some(bounds),
            ..effect(0, 1.0, Some(crate::RenderSurfaceReason::BackdropFilter))
        });
        let layers = vec![layer_in(&mut trees, 1, 0.0, 1, Color::rgb(0, 128, 0))];
        let frame = drawn(trees, layers);
        let pass = &frame.render_pass_list[0];
        assert_eq!(pass.output_rect, RectF::new(0.0, 0.0, 100.0, 100.0));
        assert_eq!(pass.backdrop_filter_bounds, Some(bounds));
    }

    #[test]
    fn backdrop_filter_document_space_translation_maps_bounds_to_surface() {
        use compositor_paint::ImageFilter;
        let mut trees = PropertyTrees::default();
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: gfx::Transform::translate(20.25, 10.0),
            scroll: None,
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        trees.effect.push(crate::EffectNode {
            transform: TransformNodeId(1),
            backdrop_filter: Some(ImageFilter::Blur { sigma: 1.0 }),
            backdrop_filter_bounds: Some(gfx::RRectF::uniform(
                RectF::new(4.0, 6.0, 20.0, 12.0),
                3.0,
            )),
            ..effect(0, 1.0, Some(crate::RenderSurfaceReason::BackdropFilter))
        });
        let frame = drawn(trees, vec![empty_layer_in(1, 1)]);
        let pass = &frame.render_pass_list[0];
        // `Target::surface` rounds offset `(20.25, 10.0)` to `(20.0, 10.0)`,
        // keeping the `0.25` px fractional offset in surface-local bounds.
        assert_eq!(
            pass.backdrop_filter_bounds,
            Some(gfx::RRectF::uniform(RectF::new(4.25, 6.0, 20.0, 12.0), 3.0,))
        );
        assert_eq!(pass.output_rect, RectF::new(4.0, 6.0, 21.0, 12.0));
    }

    #[test]
    fn fixed_backdrop_filter_stays_pinned_to_viewport_when_scrolled() {
        use compositor_paint::ImageFilter;
        let mut trees = PropertyTrees::default();
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: gfx::Transform::IDENTITY,
            scroll: None,
            sticky: None,
            fixed: true,
            ..TransformNode::default()
        });
        trees.effect.push(crate::EffectNode {
            transform: TransformNodeId(1),
            backdrop_filter: Some(ImageFilter::Blur { sigma: 4.0 }),
            backdrop_filter_bounds: Some(gfx::RRectF::uniform(
                RectF::new(0.0, 0.0, 100.0, 100.0),
                0.0,
            )),
            ..effect(0, 1.0, Some(crate::RenderSurfaceReason::BackdropFilter))
        });
        let mut backdrop_layer = empty_layer_in(1, 1);
        backdrop_layer.properties.transform = TransformNodeId(1);
        backdrop_layer.properties.fixed = true;

        let (mut host, frames) = tall_layer();
        host.set_layers(vec![backdrop_layer], trees);
        host.composite();
        host.set_root_scroll_offset(gfx::PointF::new(0.0, 400.0));
        host.composite();

        let frames = frames.lock().unwrap();
        let frame = &frames[1];
        assert_eq!(frame.render_pass_list.len(), 2);
        let backdrop_pass = &frame.render_pass_list[0];
        assert_eq!(
            backdrop_pass.backdrop_filter_bounds,
            Some(gfx::RRectF::uniform(
                RectF::new(0.0, 0.0, 100.0, 100.0),
                0.0
            ))
        );
        assert_eq!(
            backdrop_pass.output_rect,
            RectF::new(0.0, 0.0, 100.0, 100.0)
        );
        let root_pass = &frame.render_pass_list[1];
        let rp_quad = root_pass
            .quad_list
            .iter()
            .find(|q| pass_drawn(q).is_some())
            .expect("backdrop render pass quad in root pass");
        let sqs = &root_pass.shared_quad_state_list[rp_quad.shared_quad_state];
        // Pinned to screen `(0, 0)` despite `scroll.y = 400`.
        assert_eq!(sqs.quad_to_target_transform, gfx::Transform::IDENTITY);
    }

    #[test]
    fn backdrop_root_forces_render_surface_for_single_layer_with_opacity() {
        let mut trees = PropertyTrees::default();
        trees.effect.push(effect(
            0,
            0.5,
            Some(crate::RenderSurfaceReason::BackdropScope),
        ));
        let layers = vec![layer_in(&mut trees, 1, 0.0, 1, Color::rgb(255, 0, 0))];
        let frame = drawn(trees, layers);
        assert_eq!(frame.render_pass_list.len(), 2);
        let root = &frame.render_pass_list[1];
        let quad = root
            .quad_list
            .iter()
            .find(|q| pass_drawn(q).is_some())
            .expect("BackdropScope quad in root pass");
        assert_eq!(
            root.shared_quad_state_list[quad.shared_quad_state].opacity,
            0.5
        );
    }

    /// What an effect with a blend mode drew is mixed with what is under it
    /// in its group, in which it is a pass drawn at once, one layer or not. In
    /// the root's, which Viz doesn't take one in, it is drawn over.
    #[test]
    fn a_blend_mode_is_on_the_quad_of_its_render_surface() {
        use crate::RenderSurfaceReason as Reason;
        use protocol::viz::BlendMode;
        let mut trees = PropertyTrees::default();
        trees
            .effect
            .push(effect(0, 1.0, Some(Reason::BackdropScope)));
        for parent in [1, 0] {
            trees.effect.push(crate::EffectNode {
                blend_mode: BlendMode::Hue,
                ..effect(parent, 0.5, Some(Reason::BlendMode))
            });
        }
        let red = Color::rgb(255, 0, 0);
        let layers = vec![
            layer_in(&mut trees, 1, 0.0, 1, red),
            layer_in(&mut trees, 2, 20.0, 2, red),
            layer_in(&mut trees, 3, 40.0, 3, red),
        ];
        let frame = drawn(trees, layers);
        assert_eq!(frame.check(false), Ok(()));
        // For each pass, the quads that draw one, front to back.
        let drawn: Vec<Vec<_>> = frame
            .render_pass_list
            .iter()
            .map(|pass| {
                let quads = pass.quad_list.iter().filter(|q| pass_drawn(q).is_some());
                let state =
                    |q: &protocol::viz::DrawQuad| pass.shared_quad_state_list[q.shared_quad_state];
                quads
                    .map(state)
                    .map(|s| (s.blend_mode, s.opacity))
                    .collect()
            })
            .collect();
        let over = BlendMode::SrcOver;
        assert_eq!(
            drawn,
            [
                vec![],
                vec![],
                vec![(BlendMode::Hue, 0.5)],
                vec![(over, 0.5), (over, 1.0)]
            ]
        );
    }

    #[test]
    fn backdrop_filter_with_own_filter_grows_output_past_bounds() {
        use compositor_paint::ImageFilter;
        let mut trees = PropertyTrees::default();
        let bounds = gfx::RRectF::from_rect(RectF::new(20.0, 20.0, 40.0, 30.0));
        trees.effect.push(crate::EffectNode {
            filter: Some(ImageFilter::Blur { sigma: 2.0 }),
            backdrop_filter: Some(ImageFilter::Blur { sigma: 5.0 }),
            backdrop_filter_bounds: Some(bounds),
            ..effect(0, 1.0, Some(crate::RenderSurfaceReason::BackdropFilter))
        });
        let frame = drawn(trees, vec![empty_layer_in(1, 1)]);
        let pass = &frame.render_pass_list[0];
        assert_eq!(pass.backdrop_filter_bounds, Some(bounds));
        // Blur sigma 2 grows each side by 6 px around the 40x30 backdrop bounds.
        assert_eq!(pass.output_rect, RectF::new(14.0, 14.0, 52.0, 42.0));
    }

    /// A filter's operations are numbers Viz takes: as many as it takes at
    /// most, a sigma at most the largest raster draws with, the rest
    /// finite.
    #[test]
    fn a_filters_operations_are_numbers_viz_takes() {
        use compositor_paint::{ImageFilter, MAX_BLUR_SIGMA};
        use protocol::viz::{FilterOperation, MAX_FILTERS};
        let one = gfx::Vector2dF::new(1.0, 1.0);
        let many =
            ImageFilter::Chain(vec![ImageFilter::ColorMatrix([0.5; 20]); MAX_FILTERS + 8].into());
        assert_eq!(super::filter_operations(&many, one).len(), MAX_FILTERS);
        let mut matrix = [0.5; 20];
        matrix[3] = f32::NAN;
        let odd = ImageFilter::Chain(
            [
                ImageFilter::Blur { sigma: 1e30 },
                ImageFilter::DropShadow {
                    offset: (f32::MAX, 1.0),
                    sigma: 1.0,
                    color: Color::BLACK,
                    shadow_only: true,
                },
                ImageFilter::ColorMatrix(matrix),
            ]
            .into(),
        );
        let ops = super::filter_operations(&odd, gfx::Vector2dF::new(2.0, 2.0));
        let largest = gfx::Vector2dF::new(MAX_BLUR_SIGMA, MAX_BLUR_SIGMA);
        assert_eq!(ops[0], FilterOperation::Blur { sigma: largest });
        let FilterOperation::DropShadow { offset, sigma, .. } = ops[1] else {
            panic!("{ops:?}");
        };
        assert_eq!(
            (offset, sigma),
            (gfx::Vector2dF::new(0.0, 2.0), gfx::Vector2dF::new(2.0, 2.0))
        );
        let FilterOperation::ColorMatrix(m) = ops[2] else {
            panic!("{ops:?}");
        };
        assert_eq!((m[3], m[4]), (0.0, 0.5));
    }

    /// What a filter spreads into view from past the viewport is drawn
    /// (cc's `ExpandClipForPixelMovingFilter`): a layer 10px past the
    /// viewport's edge, which isn't, is drawn in a blur's render surface
    /// that reaches it (sigma 5, 15px), not in one that doesn't (sigma 1).
    #[test]
    fn a_layer_a_filter_spreads_into_view_is_drawn() {
        use compositor_paint::ImageFilter;
        let mut counts = Vec::new();
        for sigma in [None, Some(5.0), Some(1.0)] {
            let mut trees = PropertyTrees::default();
            trees.effect.push(match sigma {
                Some(sigma) => filtered(ImageFilter::Blur { sigma }),
                None => effect(0, 1.0, None),
            });
            let layers = vec![
                layer_in(&mut trees, 1, 0.0, 1, Color::rgb(0, 128, 0)),
                layer_in(&mut trees, 2, 210.0, 1, Color::rgb(0, 128, 0)),
            ];
            let frame = drawn(trees, layers);
            let tiles = frame
                .render_pass_list
                .iter()
                .flat_map(|pass| &pass.quad_list)
                .filter(|quad| pass_drawn(quad).is_none())
                .count();
            counts.push(tiles);
        }
        // The first layer's tiles; and the second's those the blur
        // reaches (its left column), not the others.
        let [none, reached, short] = counts[..] else {
            unreachable!()
        };
        assert!(reached > none && reached < none * 2, "{counts:?}");
        assert_eq!(short, none);
    }

    /// A filter over nothing seen (its layer past the viewport, farther
    /// than it reaches) has no pass; one of a sigma whose reach is past an
    /// f32's still draws what is in it: seen everywhere (a rect grown by
    /// an infinity, its far edges NaNs, which the intersections with it
    /// pass over), in a space only moved or turned; and one whose pass is too
    /// large for Viz to draw in this viewport, without it.
    #[test]
    fn a_filter_draws_what_is_seen_through_it() {
        use compositor_paint::ImageFilter;
        // The largest pass, 16384 x 16384, is an eighth of the areas of it.
        let large = 5800;
        let passes = |viewport: u32, sigma: f32, x: f32| {
            let mut trees = PropertyTrees::default();
            trees.effect.push(filtered(ImageFilter::Blur { sigma }));
            let layers = vec![layer_in(&mut trees, 1, x, 1, Color::rgb(0, 128, 0))];
            let frame = drawn_in(viewport, trees, layers);
            let tiles = frame
                .render_pass_list
                .iter()
                .flat_map(|pass| &pass.quad_list)
                .filter(|quad| pass_drawn(quad).is_none())
                .count();
            (frame.render_pass_list.len(), tiles)
        };
        assert_eq!(passes(200, 1.0, 300.0), (1, 0));
        let (count, tiles) = passes(large, f32::MAX, 0.0);
        assert_eq!(count, 2);
        assert!(tiles > 0);
        assert_eq!(passes(200, f32::MAX, 0.0), (1, tiles));
        // In a turned space too (its corners mapped, where an infinity
        // times nothing is a NaN).
        let mut trees = PropertyTrees::default();
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: gfx::Transform::rotate(30.0),
            scroll: None,
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        trees.effect.push(crate::EffectNode {
            transform: TransformNodeId(1),
            ..filtered(ImageFilter::Blur { sigma: f32::MAX })
        });
        let layers = vec![layer_in(&mut trees, 1, 0.0, 1, Color::rgb(0, 128, 0))];
        let frame = drawn_in(large, trees, layers);
        let tiles = frame
            .render_pass_list
            .iter()
            .flat_map(|pass| &pass.quad_list)
            .filter(|quad| pass_drawn(quad).is_none())
            .count();
        assert!(tiles > 0, "{frame:?}");
        assert_eq!(frame.render_pass_list.len(), 2);
    }

    /// What a filter spreads into view counts as seen for the tile memory:
    /// with none to raster with, the tiles of a layer 10px past the
    /// viewport that a blur reaches (sigma 5, 15px) are drawn in its color,
    /// as the visible ones are, not left out as those it doesn't reach.
    #[test]
    fn what_a_filter_spreads_in_is_seen_for_the_tile_memory() {
        use compositor_paint::ImageFilter;
        let mut counts = Vec::new();
        for sigma in [5.0, 1.0] {
            let mut trees = PropertyTrees::default();
            trees.effect.push(filtered(ImageFilter::Blur { sigma }));
            let opaque = |layer: PictureLayer| PictureLayer {
                contents_opaque: true,
                background_color: Color::rgb(0, 128, 0),
                ..layer
            };
            let layers = vec![
                opaque(layer_in(&mut trees, 1, 0.0, 1, Color::rgb(0, 128, 0))),
                opaque(layer_in(&mut trees, 2, 210.0, 1, Color::rgb(0, 128, 0))),
            ];
            let (mut host, frames) = host();
            viewport(&mut host);
            host.set_tile_memory_limit(0);
            host.set_layers(layers, trees);
            host.composite();
            let frame = frames.lock().unwrap().last().unwrap().clone();
            let colored = frame
                .render_pass_list
                .iter()
                .flat_map(|pass| &pass.quad_list)
                .filter(|quad| matches!(quad.material, Material::SolidColor { .. }))
                .count();
            counts.push(colored);
        }
        assert!(counts[0] > counts[1], "{counts:?}");
    }

    /// A filter that reaches past the interest rect has the tiles there
    /// made (and rastered), for what it spreads into view: a layer 300px
    /// past a 200px viewport (100px past its interest rect) has tiles under
    /// a blur of sigma 50 (150px), none under one of 10 (30px).
    #[test]
    fn a_filters_reach_grows_the_interest_rect() {
        use compositor_paint::ImageFilter;
        for (sigma, made) in [(50.0, true), (10.0, false)] {
            let mut trees = PropertyTrees::default();
            trees.effect.push(filtered(ImageFilter::Blur { sigma }));
            let layers = vec![
                layer_in(&mut trees, 1, 0.0, 1, Color::rgb(0, 128, 0)),
                layer_in(&mut trees, 2, 500.0, 1, Color::rgb(0, 128, 0)),
            ];
            let (mut host, _frames) = host();
            viewport(&mut host);
            host.set_layers(layers, trees);
            host.composite();
            let tiles = match &host.host_impl().active_tree.as_ref().unwrap().layers[1] {
                LayerImpl::Picture(layer) => layer.tiling.tiles.len(),
                _ => panic!("a picture layer"),
            };
            assert_eq!(tiles > 0, made, "sigma {sigma}");
        }
    }

    /// What changed under a filter is damaged as far as the filter spreads
    /// it: a blur of sigma 2, 6px around.
    #[test]
    fn what_changed_under_a_filter_is_damaged_as_far_as_it_reaches() {
        use compositor_paint::ImageFilter;
        let mut trees = PropertyTrees::default();
        trees
            .effect
            .push(filtered(ImageFilter::Blur { sigma: 2.0 }));
        let layer = layer_in(&mut trees, 1, 0.0, 1, Color::rgb(0, 128, 0));
        let changed = PictureLayer {
            display_list: solid(100.0, 100.0, Color::rgb(255, 0, 0)),
            invalidation: Some(Arc::from(&[RectF::new(10.0, 10.0, 20.0, 20.0)][..])),
            ..layer.clone()
        };
        let (mut host, frames) = host();
        host.set_viewport_rect_and_scale(Size::new(400, 400), 1.0, LocalSurfaceId::default());
        host.set_layers(vec![layer], trees.clone());
        host.composite();
        host.set_layers(vec![changed], trees);
        host.composite();
        let frames = frames.lock().unwrap();
        assert_eq!(damage(&frames[1]), RectF::new(4.0, 4.0, 32.0, 32.0));
    }

    /// A group's opacity over two layers, which overlap, is a render
    /// surface (Blink's conditional reason, kept): their quads go into a
    /// pass of its own, unfaded, which one quad of the root's draws faded,
    /// where they are, 1:1.
    #[test]
    fn an_opacity_over_two_layers_is_a_render_surface() {
        use crate::RenderSurfaceReason::Opacity;
        let mut trees = PropertyTrees::default();
        trees.effect.push(effect(0, 0.5, Some(Opacity)));
        let layers = vec![
            layer_in(&mut trees, 1, 0.0, 1, Color::rgb(0, 128, 0)),
            layer_in(&mut trees, 2, 50.0, 1, Color::rgb(0, 128, 0)),
        ];
        let frame = drawn(trees, layers);
        let [surface, root] = &frame.render_pass_list[..] else {
            panic!("two passes: {:?}", frame.render_pass_list);
        };
        assert_eq!(surface.output_rect, RectF::new(0.0, 0.0, 150.0, 100.0));
        assert!(!surface.quad_list.is_empty());
        assert!(states(surface).iter().all(|s| s.opacity == 1.0));
        let [quad] = &root.quad_list[..] else {
            panic!("one quad: {:?}", root.quad_list);
        };
        assert_eq!(pass_drawn(quad), Some(surface.id));
        assert_eq!(quad.rect, surface.output_rect);
        let state = states(root)[0];
        assert_eq!(state.opacity, 0.5);
        assert_eq!(state.quad_to_target_transform, gfx::Transform::IDENTITY);
        assert_eq!(frame.check(false), Ok(()));
    }

    /// An opacity over one layer is that layer's quads' (Blink's
    /// conditional reason, dropped): no pass of its own. Over one render
    /// surface, it is that one's quad's, with its own.
    #[test]
    fn an_opacity_over_one_layer_or_surface_fades_its_quads() {
        use crate::RenderSurfaceReason::Opacity;
        let mut trees = PropertyTrees::default();
        trees.effect.push(effect(0, 0.5, Some(Opacity)));
        let layers = vec![layer_in(&mut trees, 1, 0.0, 1, Color::rgb(0, 128, 0))];
        let frame = drawn(trees, layers);
        assert_eq!(frame.render_pass_list.len(), 1);
        let root = &frame.render_pass_list[0];
        assert!(!root.quad_list.is_empty());
        assert!(states(root).iter().all(|s| s.opacity == 0.5));

        let mut trees = PropertyTrees::default();
        trees.effect.push(effect(0, 0.5, Some(Opacity)));
        trees.effect.push(effect(1, 0.5, Some(Opacity)));
        let layers = vec![
            layer_in(&mut trees, 1, 0.0, 2, Color::rgb(0, 128, 0)),
            layer_in(&mut trees, 2, 50.0, 2, Color::rgb(0, 128, 0)),
        ];
        let frame = drawn(trees, layers);
        let [surface, root] = &frame.render_pass_list[..] else {
            panic!("two passes: {:?}", frame.render_pass_list);
        };
        assert!(states(surface).iter().all(|s| s.opacity == 1.0));
        assert_eq!(pass_drawn(&root.quad_list[0]), Some(surface.id));
        assert_eq!(states(root)[0].opacity, 0.25);
    }

    /// An effect of opacity 0, and all in it, draws nothing, and has no
    /// tiles rastered (cc's `EffectNode::is_drawn`).
    #[test]
    fn an_effect_of_opacity_zero_draws_nothing() {
        use crate::RenderSurfaceReason::Opacity;
        let mut trees = PropertyTrees::default();
        trees.effect.push(effect(0, 0.0, Some(Opacity)));
        trees.effect.push(effect(1, 1.0, None));
        let layers = vec![
            layer_in(&mut trees, 1, 0.0, 1, Color::rgb(0, 128, 0)),
            layer_in(&mut trees, 2, 50.0, 2, Color::rgb(0, 128, 0)),
        ];
        let (mut host, frames) = host();
        viewport(&mut host);
        host.set_layers(layers, trees);
        host.composite();
        assert_eq!(host.host_impl().tiles_prepared().rastered, 0);
        let frames = frames.lock().unwrap();
        let frame = frames.last().unwrap();
        assert_eq!(frame.render_pass_list.len(), 1);
        assert!(frame.render_pass_list[0].quad_list.is_empty());
    }

    /// A layer's clips inside its render surface (up to its effect's clip)
    /// are drawn in the surface's pass; the effect's clip and those around
    /// it, on the surface's quad. A layer that escapes the effect's clip (a
    /// fixed box its scroller's) takes the surface's clip out to the one
    /// around both: the clip it escapes is on the other layer, in the pass.
    #[test]
    fn a_surfaces_clips_are_its_effects_and_those_around() {
        use crate::RenderSurfaceReason::Opacity;
        let mut trees = PropertyTrees::default();
        let around = RectF::new(0.0, 0.0, 180.0, 180.0);
        let inner = RectF::new(10.0, 10.0, 60.0, 60.0);
        for (parent, rect) in [(0, around), (1, inner)] {
            trees.clip.push(ClipNode {
                parent: Some(ClipNodeId(parent)),
                transform: TransformNodeId(0),
                rect: Some(rect),
                radii: Default::default(),
                paths: None,
            });
        }
        let mut faded = effect(0, 0.5, Some(Opacity));
        faded.clip = ClipNodeId(1);
        trees.effect.push(faded);
        let mut first = layer_in(&mut trees, 1, 0.0, 1, Color::rgb(0, 128, 0));
        first.properties.clip = ClipNodeId(2);
        let mut second = layer_in(&mut trees, 2, 50.0, 1, Color::rgb(0, 128, 0));
        second.properties.clip = ClipNodeId(1);
        let frame = drawn(trees.clone(), vec![first.clone(), second]);
        let [surface, root] = &frame.render_pass_list[..] else {
            panic!("two passes");
        };
        // In the pass: the inner clip on the first; on its quad, the clip
        // around.
        let clips: Vec<Option<RectF>> = states(surface).iter().map(|s| s.clip_rect).collect();
        assert!(clips.contains(&Some(inner)), "{clips:?}");
        assert!(clips.contains(&None), "{clips:?}");
        assert_eq!(states(root)[0].clip_rect, Some(around));

        // The second escapes the clip around (as a fixed box escapes its
        // scroller's): that one is in the pass, on the first, none on the
        // quad.
        let mut escaping = layer_in(&mut trees, 2, 50.0, 1, Color::rgb(0, 128, 0));
        escaping.properties.clip = ClipNodeId(0);
        let frame = drawn(trees, vec![first, escaping]);
        let [surface, root] = &frame.render_pass_list[..] else {
            panic!("two passes");
        };
        let clips: Vec<Option<RectF>> = states(surface).iter().map(|s| s.clip_rect).collect();
        assert!(clips.contains(&Some(inner)), "{clips:?}");
        assert!(clips.contains(&None), "{clips:?}");
        assert_eq!(states(root)[0].clip_rect, None);
    }

    /// Two rounded clips: the layer's quads take the inner one, and the
    /// render surface of the effect synthesized at the outer one (Blink's
    /// `kRoundedCorner`), whose clip it is, the outer one on its quad.
    #[test]
    fn a_rounded_corner_effect_cuts_its_surfaces_quad() {
        use crate::RenderSurfaceReason::RoundedCorner;
        let mut trees = PropertyTrees::default();
        let outer = gfx::RRectF::uniform(RectF::new(0.0, 0.0, 150.0, 100.0), 10.0);
        let inner = gfx::RRectF::uniform(RectF::new(10.0, 10.0, 80.0, 80.0), 5.0);
        for (parent, rrect) in [(0, outer), (1, inner)] {
            trees.clip.push(ClipNode {
                parent: Some(ClipNodeId(parent)),
                transform: TransformNodeId(0),
                rect: Some(rrect.rect),
                radii: rrect.radii,
                paths: None,
            });
        }
        let mut rounded = effect(0, 1.0, Some(RoundedCorner));
        rounded.clip = ClipNodeId(1);
        trees.effect.push(rounded);
        let mut layer = layer_in(&mut trees, 1, 0.0, 1, Color::rgb(0, 128, 0));
        layer.properties.clip = ClipNodeId(2);
        let frame = drawn(trees, vec![layer]);
        let [surface, root] = &frame.render_pass_list[..] else {
            panic!("two passes: {:?}", frame.render_pass_list);
        };
        assert!(
            states(surface)
                .iter()
                .all(|s| s.rounded_clip == Some(inner)),
            "{:?}",
            states(surface)
        );
        assert_eq!(states(root)[0].rounded_clip, Some(outer));
    }

    /// A clip turned off the document's axes and the layer's, around a
    /// layer: the effect synthesized at it (Blink's `kClipAxisAlignment`)
    /// has a render surface in its space, where it is a rect, the pass's
    /// scissor; the surface's quad is turned.
    #[test]
    fn a_clip_axis_alignment_effect_draws_the_clip_in_its_space() {
        use crate::RenderSurfaceReason::ClipAxisAlignment;
        let mut trees = PropertyTrees::default();
        let turned = gfx::Transform::translate(100.0, 20.0).then(&gfx::Transform::rotate(30.0));
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: turned,
            scroll: None,
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        let clip = RectF::new(0.0, 0.0, 50.0, 50.0);
        trees.clip.push(ClipNode {
            parent: Some(ClipNodeId(0)),
            transform: TransformNodeId(1),
            rect: Some(clip),
            radii: Default::default(),
            paths: None,
        });
        let mut synthesized = effect(0, 1.0, Some(ClipAxisAlignment));
        synthesized.transform = TransformNodeId(1);
        trees.effect.push(synthesized);
        // A layer turned the other way in it: the clip keeps neither its
        // axes nor the document's.
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(1)),
            matrix: gfx::Transform::rotate(-60.0),
            scroll: None,
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        let layer = PictureLayer {
            properties: LayerProperties {
                transform: TransformNodeId(2),
                clip: ClipNodeId(1),
                effect: crate::EffectNodeId(1),
                ..Default::default()
            },
            ..layer_in(
                &mut PropertyTrees::default(),
                1,
                0.0,
                0,
                Color::rgb(0, 128, 0),
            )
        };
        let frame = drawn(trees, vec![layer]);
        let [surface, root] = &frame.render_pass_list[..] else {
            panic!("two passes: {:?}", frame.render_pass_list);
        };
        let near = |a: RectF, b: RectF| {
            [a.x - b.x, a.y - b.y, a.width - b.width, a.height - b.height]
                .iter()
                .all(|d| d.abs() < 1e-3)
        };
        for state in states(surface) {
            let scissor = state.clip_rect.expect("the clip, a scissor");
            assert!(near(scissor, clip), "{scissor:?}");
        }
        let to_target = states(root)[0].quad_to_target_transform;
        let corner = to_target.map_point_2d(gfx::PointF::new(0.0, 0.0)).unwrap();
        assert!((corner.x - 100.0).abs() < 1e-3 && (corner.y - 20.0).abs() < 1e-3);
        assert!(!to_target.preserves_2d_axis_alignment());
    }

    /// A render surface only moved, by part of a pixel, is the document's
    /// pixels moved by whole ones: what is in it, and its quad, are drawn
    /// 1:1 on whole pixels.
    #[test]
    fn a_surface_only_moved_is_drawn_one_to_one() {
        use crate::RenderSurfaceReason::Opacity;
        let mut trees = PropertyTrees::default();
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: gfx::Transform::translate(10.5, 20.25),
            scroll: None,
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        let mut faded = effect(0, 0.5, Some(Opacity));
        faded.transform = TransformNodeId(1);
        trees.effect.push(faded);
        let mut layers = vec![
            layer_in(&mut trees, 1, 0.0, 1, Color::rgb(0, 128, 0)),
            layer_in(&mut trees, 2, 50.0, 1, Color::rgb(0, 128, 0)),
        ];
        for layer in &mut layers {
            let node = layer.properties.transform.0;
            trees.transform[node].parent = Some(TransformNodeId(1));
        }
        let frame = drawn(trees, layers);
        let [surface, root] = &frame.render_pass_list[..] else {
            panic!("two passes");
        };
        let whole = |t: gfx::Transform| {
            t.as_translation()
                .is_some_and(|at| at.x.fract() == 0.0 && at.y.fract() == 0.0)
        };
        assert!(
            states(surface)
                .iter()
                .all(|s| whole(s.quad_to_target_transform))
        );
        assert!(whole(states(root)[0].quad_to_target_transform));
        // The first layer at the surface's corner; the surface where the
        // layer would be drawn alone, at the pixel nearest (10.5, 20.25).
        let corner = surface
            .quad_list
            .iter()
            .map(|q| drawn_at(surface, q))
            .fold((f32::MAX, f32::MAX), |(x, y), r| (x.min(r.x), y.min(r.y)));
        assert_eq!(corner, (0.0, 0.0));
        let placed = drawn_at(root, &root.quad_list[0]);
        assert_eq!((placed.x, placed.y), (11.0, 20.0));
    }

    /// Render surfaces side by side, and one in another: a pass each, each
    /// before the pass drawing it.
    #[test]
    fn render_surfaces_side_by_side_and_inside_are_a_pass_each() {
        use crate::RenderSurfaceReason::Opacity;
        let mut trees = PropertyTrees::default();
        trees.effect.push(effect(0, 0.5, Some(Opacity)));
        trees.effect.push(effect(0, 0.5, Some(Opacity)));
        trees.effect.push(effect(2, 0.5, Some(Opacity)));
        let green = Color::rgb(0, 128, 0);
        let layers = vec![
            layer_in(&mut trees, 1, 0.0, 1, green),
            layer_in(&mut trees, 2, 10.0, 1, green),
            layer_in(&mut trees, 3, 20.0, 2, green),
            layer_in(&mut trees, 4, 30.0, 3, green),
            layer_in(&mut trees, 5, 40.0, 3, green),
        ];
        let frame = drawn(trees, layers);
        assert_eq!(frame.check(false), Ok(()));
        let ids: Vec<protocol::viz::RenderPassId> =
            frame.render_pass_list.iter().map(|p| p.id).collect();
        assert_eq!(ids.len(), 4, "{ids:?}");
        // The root draws the first two; the second draws the third.
        let root = frame.render_pass_list.last().unwrap();
        let drawn_by_root: Vec<_> = root.quad_list.iter().filter_map(pass_drawn).collect();
        assert_eq!(drawn_by_root.len(), 2);
        let second = frame
            .render_pass_list
            .iter()
            .find(|p| p.id == drawn_by_root[0])
            .unwrap();
        assert_eq!(second.quad_list.iter().filter_map(pass_drawn).count(), 1);
    }

    /// A clip around a render surface that keeps its axes but not the
    /// target's (around a turned group): its quad is cut to it, in its
    /// pixels.
    #[test]
    fn a_surfaces_quad_is_cut_to_a_clip_on_its_axes() {
        use crate::RenderSurfaceReason::Opacity;
        let mut trees = PropertyTrees::default();
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: gfx::Transform::translate(100.0, 20.0).then(&gfx::Transform::rotate(30.0)),
            scroll: None,
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        let cut = RectF::new(0.0, 0.0, 40.0, 30.0);
        trees.clip.push(ClipNode {
            parent: Some(ClipNodeId(0)),
            transform: TransformNodeId(1),
            rect: Some(cut),
            radii: Default::default(),
            paths: None,
        });
        let mut faded = effect(0, 0.5, Some(Opacity));
        faded.transform = TransformNodeId(1);
        faded.clip = ClipNodeId(1);
        trees.effect.push(faded);
        let mut layers = vec![
            layer_in(&mut trees, 1, 0.0, 1, Color::rgb(0, 128, 0)),
            layer_in(&mut trees, 2, 50.0, 1, Color::rgb(0, 128, 0)),
        ];
        for layer in &mut layers {
            let node = layer.properties.transform.0;
            trees.transform[node].parent = Some(TransformNodeId(1));
            layer.properties.clip = ClipNodeId(1);
        }
        let frame = drawn(trees, layers);
        let root = frame.render_pass_list.last().unwrap();
        let quad = &root.quad_list[0];
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
        assert!(
            near(quad.rect.x, 0.0)
                && near(quad.rect.y, 0.0)
                && near(quad.rect.width, 40.0)
                && near(quad.rect.height, 30.0),
            "{:?}",
            quad.rect
        );
        assert_eq!(states(root)[0].clip_rect, None);
    }

    /// The passes together keep within the quads Viz takes: those drawn
    /// first keep theirs, the root's furthest back are left out.
    #[test]
    fn a_frames_passes_keep_within_what_viz_takes() {
        use protocol::viz::{CompositorRenderPass, DrawQuad, MAX_QUADS, RenderPassId};
        let area = RectF::new(0.0, 0.0, 8.0, 8.0);
        let quads = |n: usize| {
            vec![
                DrawQuad {
                    rect: area,
                    shared_quad_state: 0,
                    material: Material::SolidColor {
                        color: Color::WHITE,
                    },
                };
                n
            ]
        };
        let pass = |id: u64, n: usize| CompositorRenderPass {
            filters: Vec::new(),
            backdrop_filters: Vec::new(),
            backdrop_filter_bounds: None,
            backdrop_mask: None,
            id: RenderPassId(id),
            output_rect: area,
            damage_rect: area,
            shared_quad_state_list: vec![protocol::viz::SharedQuadState::default()],
            quad_list: quads(n),
        };
        let mut passes = [pass(2, 10), pass(1, MAX_QUADS)];
        super::fit_to_limits(&mut passes);
        assert_eq!(passes[0].quad_list.len(), 10);
        assert_eq!(passes[1].quad_list.len(), MAX_QUADS - 10);
    }

    #[test]
    fn hit_test_data_omitted_without_hittable_surfaces_and_includes_opacity_zero() {
        use gfx::{PointF, Transform};
        use protocol::viz::{EmbedToken, FrameSinkId, HitTestFlags, SurfaceId};

        use crate::{EffectNode, EffectNodeId, Layer, SurfaceLayer, TransformNodeId};

        let (mut host, frames) = host();
        let mut page = DisplayItemList::new();
        dots(&mut page, 100.0, 100.0);
        page.finalize();
        let root = PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(100.0, 100.0),
            display_list: Arc::new(page),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        };
        host.set_layers([Layer::from(root.clone())], PropertyTrees::default());
        host.set_viewport_rect_and_scale(Size::new(200, 200), 2.0, LocalSurfaceId::default());
        host.composite();
        assert!(
            frames.lock().unwrap()[0].hit_test.is_none(),
            "frames with no surface layers omit hit_test"
        );

        let make_sid = |client_id: u32, tok: u8| SurfaceId {
            frame_sink_id: FrameSinkId {
                client_id,
                sink_id: 1,
            },
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: EmbedToken([tok; 16]),
            },
        };
        let zero_opacity_sid = make_sid(2, 0x11);
        let fallback_sid = make_sid(3, 0x22);
        let non_hittable_sid = make_sid(4, 0x33);
        let top_ask_sid = make_sid(5, 0x44);
        let singular_sid = make_sid(6, 0x55);

        let mut trees = PropertyTrees::default();
        let zero_effect = EffectNodeId(trees.effect.len());
        trees.effect.push(EffectNode {
            parent: Some(EffectNodeId(0)),
            transform: TransformNodeId(0),
            clip: ClipNodeId(0),
            opacity: 0.0,
            filter: None,
            backdrop_filter: None,
            backdrop_filter_bounds: None,
            blend_mode: protocol::viz::BlendMode::SrcOver,
            render_surface_reason: None,
        });
        let singular_tx = TransformNodeId(trees.transform.len());
        trees.transform.push(crate::TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: Transform::scale(0.0, 1.0),
            scroll: None,
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });

        let zero_layer = SurfaceLayer {
            id: LayerId(2),
            bounds: SizeF::new(50.0, 40.0),
            surface_range: protocol::viz::SurfaceRange::new(Some(fallback_sid), zero_opacity_sid),
            deadline_in_frames: None,
            background_color: Color::TRANSPARENT,
            properties: LayerProperties {
                origin: PointF::new(10.0, 20.0),
                effect: zero_effect,
                ..Default::default()
            },
            hit_testable: true,
            hit_test_ask: false,
        };
        let non_hittable_layer = SurfaceLayer {
            id: LayerId(3),
            bounds: SizeF::new(50.0, 40.0),
            surface_range: protocol::viz::SurfaceRange::single(non_hittable_sid),
            deadline_in_frames: None,
            background_color: Color::TRANSPARENT,
            properties: Default::default(),
            hit_testable: false,
            hit_test_ask: true,
        };
        let singular_layer = SurfaceLayer {
            id: LayerId(4),
            bounds: SizeF::new(50.0, 40.0),
            surface_range: protocol::viz::SurfaceRange::single(singular_sid),
            deadline_in_frames: None,
            background_color: Color::TRANSPARENT,
            properties: LayerProperties {
                transform: singular_tx,
                ..Default::default()
            },
            hit_testable: true,
            hit_test_ask: false,
        };
        let top_layer = SurfaceLayer {
            id: LayerId(5),
            bounds: SizeF::new(30.0, 20.0),
            surface_range: protocol::viz::SurfaceRange::single(top_ask_sid),
            deadline_in_frames: None,
            background_color: Color::TRANSPARENT,
            properties: LayerProperties {
                origin: PointF::new(5.0, 15.0),
                ..Default::default()
            },
            hit_testable: true,
            hit_test_ask: true,
        };
        host.set_layers(
            [
                Layer::from(root),
                Layer::from(zero_layer),
                Layer::from(non_hittable_layer),
                Layer::from(singular_layer),
                Layer::from(top_layer),
            ],
            trees,
        );
        host.composite();

        let frames = frames.lock().unwrap();
        let frame = frames.last().unwrap();
        // `opacity: 0` surface is skipped from drawn quads, yet present in hit_test;
        // `pointer-events: none` (`non_hittable_sid`) is drawn, yet omitted from hit_test.
        let drawn_surfaces: Vec<_> = frame
            .render_pass_list
            .iter()
            .flat_map(|pass| pass.quad_list.iter())
            .filter_map(|quad| match quad.material {
                Material::Surface { surface_range, .. } => Some(surface_range.end),
                _ => None,
            })
            .collect();
        assert_eq!(drawn_surfaces, vec![top_ask_sid, non_hittable_sid]);

        let list = frame.hit_test.as_ref().expect("hit_test present");
        assert_eq!(list.flags, HitTestFlags::MINE);
        assert_eq!(list.bounds, RectF::new(0.0, 0.0, 200.0, 200.0));
        // Front-to-back order: top_ask_sid first, then opacity: 0 zero_opacity_sid.
        assert_eq!(list.regions.len(), 2);
        assert_eq!(list.regions[0].surface_range.end, top_ask_sid);
        assert_eq!(
            list.regions[0].flags,
            HitTestFlags::CHILD_SURFACE.union(HitTestFlags::ASK)
        );
        assert_eq!(list.regions[0].rect, RectF::new(0.0, 0.0, 60.0, 40.0));
        assert_eq!(list.regions[0].transform, Transform::translate(10.0, 30.0));

        assert_eq!(
            list.regions[1].surface_range,
            protocol::viz::SurfaceRange::new(Some(fallback_sid), zero_opacity_sid)
        );
        assert_eq!(list.regions[1].flags, HitTestFlags::CHILD_SURFACE);
        assert_eq!(list.regions[1].rect, RectF::new(0.0, 0.0, 100.0, 80.0));
        assert_eq!(list.regions[1].transform, Transform::translate(20.0, 40.0));
    }

    #[test]
    fn hit_test_data_tracks_live_scroll_top_left_clip_and_transform() {
        use gfx::{PointF, Transform};
        use protocol::viz::{EmbedToken, FrameSinkId, SurfaceId};

        use crate::{
            ClipNode, ElementId, Layer, ScrollNode, ScrollOffsets, ScrollTreeNode, SurfaceLayer,
            TransformNode, TransformNodeId,
        };

        let (mut host, frames) = host();
        let sid = SurfaceId {
            frame_sink_id: FrameSinkId {
                client_id: 9,
                sink_id: 1,
            },
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: EmbedToken([0x77; 16]),
            },
        };
        let scroller_el = ElementId(42);
        let mut trees = PropertyTrees::default();
        let clip_id = ClipNodeId(trees.clip.len());
        trees.clip.push(ClipNode {
            parent: Some(ClipNodeId(0)),
            transform: TransformNodeId(0),
            rect: Some(RectF::new(10.0, 20.0, 100.0, 100.0)),
            radii: [SizeF::new(0.0, 0.0); 4],
            paths: None,
        });
        let scroll_tx = TransformNodeId(trees.transform.len());
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: Transform::IDENTITY,
            scroll: Some(scroller_el),
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        trees.scroll.push(ScrollTreeNode {
            parent: None,
            element: scroller_el,
            scroller: ScrollNode {
                container_bounds: SizeF::new(100.0, 100.0),
                bounds: SizeF::new(100.0, 400.0),
                user_scrollable_horizontal: false,
                user_scrollable_vertical: true,
            },
            transform: TransformNodeId(0),
            border_box: RectF::new(10.0, 20.0, 100.0, 100.0),
            container: RectF::new(10.0, 20.0, 100.0, 100.0),
            clip: ClipNodeId(0),
            overflow_clip: clip_id,
            effect: crate::EffectNodeId(0),
            is_rtl: false,
            scroll_translation: scroll_tx,
            main_thread_scroll_hit_test_region: Arc::from([]),
            wheel_event_handler_region: Arc::from([]),
        });
        let surface = SurfaceLayer {
            id: LayerId(2),
            bounds: SizeF::new(100.0, 100.0),
            surface_range: protocol::viz::SurfaceRange::single(sid),
            deadline_in_frames: None,
            background_color: Color::TRANSPARENT,
            properties: LayerProperties {
                transform: scroll_tx,
                clip: clip_id,
                origin: PointF::new(10.0, 20.0),
                ..Default::default()
            },
            hit_testable: true,
            hit_test_ask: false,
        };
        host.set_layers([Layer::from(surface)], trees);
        host.set_viewport_scroll_node(Some(ScrollNode {
            container_bounds: SizeF::new(200.0, 200.0),
            bounds: SizeF::new(200.0, 600.0),
            user_scrollable_horizontal: false,
            user_scrollable_vertical: true,
        }));
        host.set_scroll_offsets(ScrollOffsets::from([(scroller_el, PointF::new(0.0, 15.0))]));
        host.set_viewport_rect_and_scale(Size::new(400, 400), 2.0, LocalSurfaceId::default());
        host.set_root_scroll_offset(PointF::new(0.0, 5.0));
        host.composite();

        let frames = frames.lock().unwrap();
        let list = frames.last().unwrap().hit_test.as_ref().expect("hit_test");
        assert_eq!(list.regions.len(), 1);
        let region = list.regions[0];
        // Child origin in parent surface space: x = 10*2 = 20, y = (20 - 15 - 5)*2 = 0.
        assert_eq!(region.transform, Transform::translate(20.0, 0.0));
        // Top 15 CSS px (= 30 physical px) are clipped off by the container clip,
        // preserving the child's (0, 0) origin while clipping rect.y to 30.
        assert_eq!(region.rect, RectF::new(0.0, 30.0, 200.0, 170.0));
        // Container top is at (20 - 5)*2 = 30 physical px; click at screen y = 40
        // lands at child physical y = 40 (inside visible rect [30, 200)).
        let child_pt = region
            .transform
            .project_point_2d(PointF::new(50.0, 40.0))
            .unwrap();
        assert_eq!(child_pt, PointF::new(30.0, 40.0));
        assert!(region.rect.contains(child_pt));
        // Click above container top (screen y = 20) lands at child y = 20 < 30 -> missed.
        let clipped_pt = region
            .transform
            .project_point_2d(PointF::new(50.0, 20.0))
            .unwrap();
        assert!(!region.rect.contains(clipped_pt));
    }

    #[test]
    fn surface_layer_collects_visible_activation_dependencies_and_gutter_color() {
        use gfx::PointF;
        use protocol::viz::{
            DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES, EmbedToken, FrameSinkId,
            MAX_ACTIVATION_DEADLINE_IN_FRAMES, SurfaceId, SurfaceRange,
        };

        use crate::{
            EffectNode, EffectNodeId, Layer, RenderSurfaceReason, SurfaceLayer, TransformNodeId,
        };

        let make_sid = |client_id, seq, tok| SurfaceId {
            frame_sink_id: FrameSinkId {
                client_id,
                sink_id: 1,
            },
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: seq,
                child_sequence_number: 0,
                embed_token: EmbedToken([tok; 16]),
            },
        };
        let visible_sid = make_sid(2, 2, 0x11);
        let pass_sid = make_sid(3, 2, 0x22);
        let zero_opacity_sid = make_sid(4, 2, 0x33);
        let offscreen_sid = make_sid(5, 2, 0x44);
        let zero_deadline_sid = make_sid(6, 2, 0x55);

        let mut trees = PropertyTrees::default();
        let zero_effect = EffectNodeId(trees.effect.len());
        trees.effect.push(EffectNode {
            parent: Some(EffectNodeId(0)),
            transform: TransformNodeId(0),
            clip: ClipNodeId(0),
            opacity: 0.0,
            filter: None,
            backdrop_filter: None,
            backdrop_filter_bounds: None,
            blend_mode: protocol::viz::BlendMode::SrcOver,
            render_surface_reason: None,
        });
        let pass_effect = EffectNodeId(trees.effect.len());
        trees.effect.push(EffectNode {
            parent: Some(EffectNodeId(0)),
            transform: TransformNodeId(0),
            clip: ClipNodeId(0),
            opacity: 0.5,
            filter: None,
            backdrop_filter: None,
            backdrop_filter_bounds: None,
            blend_mode: protocol::viz::BlendMode::SrcOver,
            render_surface_reason: Some(RenderSurfaceReason::ClipAxisAlignment),
        });

        let (mut host, frames) = host();
        let dark = Color::rgb(30, 30, 30);
        host.set_gutter_color(dark);
        host.set_layers(
            [
                Layer::from(SurfaceLayer {
                    id: LayerId(1),
                    bounds: SizeF::new(50.0, 50.0),
                    surface_range: SurfaceRange::new(Some(make_sid(2, 1, 0x11)), visible_sid),
                    deadline_in_frames: Some(DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES),
                    background_color: Color::WHITE,
                    properties: Default::default(),
                    hit_testable: true,
                    hit_test_ask: false,
                }),
                Layer::from(SurfaceLayer {
                    id: LayerId(2),
                    bounds: SizeF::new(40.0, 40.0),
                    surface_range: SurfaceRange::single(pass_sid),
                    deadline_in_frames: Some(99),
                    background_color: Color::TRANSPARENT,
                    properties: LayerProperties {
                        origin: PointF::new(60.0, 0.0),
                        effect: pass_effect,
                        ..Default::default()
                    },
                    hit_testable: true,
                    hit_test_ask: false,
                }),
                Layer::from(SurfaceLayer {
                    id: LayerId(3),
                    bounds: SizeF::new(40.0, 40.0),
                    surface_range: SurfaceRange::single(zero_opacity_sid),
                    deadline_in_frames: Some(DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES),
                    background_color: Color::TRANSPARENT,
                    properties: LayerProperties {
                        effect: zero_effect,
                        ..Default::default()
                    },
                    hit_testable: true,
                    hit_test_ask: false,
                }),
                Layer::from(SurfaceLayer {
                    id: LayerId(4),
                    bounds: SizeF::new(40.0, 40.0),
                    surface_range: SurfaceRange::single(offscreen_sid),
                    deadline_in_frames: Some(DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES),
                    background_color: Color::TRANSPARENT,
                    properties: LayerProperties {
                        origin: PointF::new(500.0, 500.0),
                        ..Default::default()
                    },
                    hit_testable: true,
                    hit_test_ask: false,
                }),
                Layer::from(SurfaceLayer {
                    id: LayerId(5),
                    bounds: SizeF::new(40.0, 40.0),
                    surface_range: SurfaceRange::single(zero_deadline_sid),
                    deadline_in_frames: Some(0),
                    background_color: Color::TRANSPARENT,
                    properties: LayerProperties {
                        origin: PointF::new(0.0, 60.0),
                        ..Default::default()
                    },
                    hit_testable: true,
                    hit_test_ask: false,
                }),
            ],
            trees,
        );
        host.set_viewport_rect_and_scale(Size::new(200, 200), 1.0, LocalSurfaceId::default());
        host.composite();

        {
            let guard = frames.lock().unwrap();
            let frame = guard.last().unwrap();
            assert_eq!(frame.metadata.gutter_color, dark);
            // Only drawn layers with deadline > 0 are collected (both root and offscreen pass).
            assert_eq!(frame.metadata.activation_dependencies.len(), 2);
            assert!(
                frame
                    .metadata
                    .activation_dependencies
                    .contains(&visible_sid)
            );
            assert!(frame.metadata.activation_dependencies.contains(&pass_sid));
            // Min of (4, clamp(99) = 16) is 4.
            assert_eq!(
                frame.metadata.deadline_in_frames,
                DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES
            );
        }

        // Single drawn surface with oversized deadline clamps to MAX_ACTIVATION_DEADLINE_IN_FRAMES.
        host.set_layers(
            [Layer::from(SurfaceLayer {
                id: LayerId(10),
                bounds: SizeF::new(50.0, 50.0),
                surface_range: SurfaceRange::single(visible_sid),
                deadline_in_frames: Some(99),
                background_color: Color::WHITE,
                properties: Default::default(),
                hit_testable: true,
                hit_test_ask: false,
            })],
            PropertyTrees::default(),
        );
        host.composite();
        let guard = frames.lock().unwrap();
        let frame = guard.last().unwrap();
        assert_eq!(frame.metadata.activation_dependencies, vec![visible_sid]);
        assert_eq!(
            frame.metadata.deadline_in_frames,
            MAX_ACTIVATION_DEADLINE_IN_FRAMES
        );
    }

    #[test]
    fn visible_only_rasters_viewport_retains_offscreen_and_prepaint_chunk_fills_nearest_first() {
        let mut host = LayerTreeHost::with_proxy(());
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 100.0, 300.0),
            flags: PaintFlags::fill(Color::rgb(0, 0, 255)),
        });
        dots(&mut list, 100.0, 300.0);
        list.finalize();
        host.set_root_layer(PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(100.0, 300.0),
            display_list: Arc::new(list),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        });
        host.set_viewport_rect_and_scale(Size::new(100, 100), 1.0, LocalSurfaceId::default());

        let mut host_impl = super::LayerTreeHostImpl::new(
            LayerTreeSettings {
                default_tile_size: 64,
                ..LayerTreeSettings::default()
            },
            Box::new(|_: LocalSurfaceId, _: CompositorFrame| {}),
        );

        // 1. VisibleOnly pass rasters only the 4 visible tiles (rows 0 and 1,
        //    2 columns each) and marks offscreen prepaint work pending.
        host_impl.commit(host.take_commit_state().unwrap());
        host_impl.prepare_tiles_visible(&mut GpuRaster::default());
        host_impl.activate();
        assert_eq!(host_impl.tiles_prepared().rastered, 4);
        assert_eq!(host_impl.resident_tiles(), 4);
        assert!(host_impl.needs_prepaint());

        // 2. First PrepaintChunk(2) rasters the nearest offscreen row (row 2),
        //    leaving row 3 still queued.
        host_impl.prepare_prepaint_chunk(2);
        assert_eq!(host_impl.tiles_prepared().rastered, 2);
        assert_eq!(host_impl.resident_tiles(), 6);
        assert!(host_impl.needs_prepaint());
        let LayerImpl::Picture(layer) = &host_impl.active_tree.as_ref().unwrap().layers[0] else {
            panic!("expected picture layer");
        };
        assert!(
            layer
                .tiling
                .tiles
                .get(&(2, 0))
                .and_then(|t| t.draw_info.as_ref())
                .is_some()
                && layer
                    .tiling
                    .tiles
                    .get(&(2, 1))
                    .and_then(|t| t.draw_info.as_ref())
                    .is_some(),
            "nearest offscreen row (row 2) must be prepainted before farther row 3"
        );
        assert!(
            layer
                .tiling
                .tiles
                .get(&(3, 0))
                .and_then(|t| t.draw_info.as_ref())
                .is_none(),
            "row 3 should wait for the next prepaint chunk"
        );

        // 3. Second PrepaintChunk(2) finishes row 3 and clears needs_prepaint.
        host_impl.prepare_prepaint_chunk(2);
        assert_eq!(host_impl.tiles_prepared().rastered, 2);
        assert_eq!(host_impl.resident_tiles(), 8);
        assert!(!host_impl.needs_prepaint());

        // 4. Shrinking the viewport via VisibleOnly keeps already-rastered
        //    offscreen tiles within the new interest rect (rows 0..=2 -> 6 tiles)
        //    without re-rastering anything.
        host.set_viewport_rect_and_scale(Size::new(100, 64), 1.0, LocalSurfaceId::default());
        host_impl.commit(host.take_commit_state().unwrap());
        host_impl.prepare_tiles_visible(&mut GpuRaster::default());
        host_impl.activate();
        assert_eq!(host_impl.tiles_prepared().rastered, 0);
        assert_eq!(host_impl.resident_tiles(), 6);
        assert!(!host_impl.needs_prepaint());
    }

    #[test]
    fn prepaint_chunk_stops_when_tile_memory_limit_is_full() {
        let mut host = LayerTreeHost::with_proxy(());
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 100.0, 300.0),
            flags: PaintFlags::fill(Color::rgb(0, 0, 255)),
        });
        dots(&mut list, 100.0, 300.0);
        list.finalize();
        host.set_root_layer(PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(100.0, 300.0),
            display_list: Arc::new(list),
            contents_opaque: true,
            background_color: Color::WHITE,
            invalidation: None,
            properties: Default::default(),
        });
        host.set_viewport_rect_and_scale(Size::new(100, 100), 1.0, LocalSurfaceId::default());

        // Each 64x64 tile takes 64*64*4 = 16_384 bytes (smaller on right/bottom
        // edges). Give room for 5 tiles (4 visible + 1 offscreen), not all 8.
        let mut host_impl = super::LayerTreeHostImpl::new(
            LayerTreeSettings {
                default_tile_size: 64,
                tile_memory_limit: 5 * 64 * 64 * 4,
                ..LayerTreeSettings::default()
            },
            Box::new(|_: LocalSurfaceId, _: CompositorFrame| {}),
        );

        host_impl.commit(host.take_commit_state().unwrap());
        host_impl.prepare_tiles_visible(&mut GpuRaster::default());
        host_impl.activate();
        assert_eq!(host_impl.resident_tiles(), 4);
        assert!(host_impl.needs_prepaint());

        host_impl.prepare_prepaint_chunk(4);
        assert!(
            host_impl.resident_tiles() > 4 && host_impl.resident_tiles() < 8,
            "budget must cap resident offscreen tiles: got {}",
            host_impl.resident_tiles()
        );
        assert!(host_impl.tiles_prepared().over_budget > 0);
        assert!(
            !host_impl.needs_prepaint(),
            "exhausted memory budget must clear needs_prepaint so CompositorRunner does not spin"
        );
    }

    #[test]
    fn perspective_scale_fallback_backface_culling_and_scale_z_zero() {
        use crate::{Layer, SurfaceLayer};
        use gfx::Transform;

        // 1. Perspective layers fall back to `device_scale_factor` in
        // `ideal_contents_scale`, preventing near-camera tile explosion and
        // per-frame re-raster on 3D animations.
        let mut trees = PropertyTrees::default();
        let near_cam = Transform::perspective(500.0)
            .then(&Transform::translate_3d(0.0, 0.0, 450.0))
            .then(&Transform::rotate_y(30.0));
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: near_cam,
            ..TransformNode::default()
        });
        let props = LayerProperties {
            transform: TransformNodeId(1),
            ..Default::default()
        };
        assert_eq!(
            super::ideal_contents_scale(&trees, &props, SizeF::new(100.0, 100.0), 2.0),
            gfx::Vector2dF::new(2.0, 2.0)
        );

        // 2. Animating a perspective rotation reuses existing tiles (0 re-rasters).
        let (mut host1, frames1) = self::host();
        viewport(&mut host1);
        let mut list = DisplayItemList::new();
        dots(&mut list, 50.0, 50.0);
        list.finalize();
        let dl = Arc::new(list);
        let commit_rot = |host: &mut LayerTreeHost<SingleThreadProxy>, deg: f64| {
            let mut trees = PropertyTrees::default();
            trees.transform.push(TransformNode {
                parent: Some(TransformNodeId(0)),
                matrix: Transform::translate(50.0, 50.0)
                    .then(&Transform::perspective(400.0))
                    .then(&Transform::rotate_y(deg)),
                ..TransformNode::default()
            });
            host.set_layers(
                vec![Layer::Picture(PictureLayer {
                    id: LayerId(1),
                    bounds: SizeF::new(50.0, 50.0),
                    display_list: dl.clone(),
                    contents_opaque: true,
                    background_color: Color::rgb(0, 128, 255),
                    invalidation: None,
                    properties: LayerProperties {
                        transform: TransformNodeId(1),
                        ..Default::default()
                    },
                })],
                trees,
            );
            host.composite();
        };
        commit_rot(&mut host1, 20.0);
        let first_rastered = host1.host_impl().tiles_prepared().rastered;
        assert!(
            first_rastered > 0,
            "first perspective frame must raster tiles"
        );
        commit_rot(&mut host1, 40.0);
        assert_eq!(
            host1.host_impl().tiles_prepared().rastered,
            0,
            "perspective animation must reuse tiles at device_scale_factor (first={first_rastered})"
        );
        // The emitted SharedQuadState carries the 4x4 perspective matrix.
        let latest = frames1.lock().unwrap().last().cloned().unwrap();
        let pass = latest.root_pass().unwrap();
        assert!(!pass.quad_list.is_empty());
        let sqs = pass.shared_quad_state_list[pass.quad_list[0].shared_quad_state];
        assert!(sqs.quad_to_target_transform.has_perspective());

        // 3. `backface_hidden` layer rotated 180deg and singular `scaleZ(0)` layer both emit
        // zero quads and zero hit-test regions; an invertible `rotateY(45deg)` surface draws
        // and emits its hit-test region.
        let (mut host2, frames2) = self::host();
        viewport(&mut host2);
        let mut t2 = PropertyTrees::default();
        t2.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: Transform::translate(40.0, 40.0).then(&Transform::rotate_y(180.0)),
            backface_hidden: true,
            ..TransformNode::default()
        });
        t2.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: Transform::translate(10.0, 10.0).then(&Transform::scale_3d(1.0, 1.0, 0.0)),
            ..TransformNode::default()
        });
        t2.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: Transform::translate(10.0, 10.0).then(&Transform::rotate_y(45.0)),
            ..TransformNode::default()
        });
        // Flattened descendant under `scaleZ(0)` must stay singular & hidden.
        t2.transform.push(TransformNode {
            parent: Some(TransformNodeId(2)),
            matrix: Transform::translate(5.0, 5.0),
            flattens_inherited_transform: true,
            ..TransformNode::default()
        });
        let child_sid = protocol::viz::SurfaceId {
            frame_sink_id: protocol::viz::FrameSinkId {
                client_id: 2,
                sink_id: 1,
            },
            local_surface_id: LocalSurfaceId::default(),
        };
        let singular_sid = protocol::viz::SurfaceId {
            frame_sink_id: protocol::viz::FrameSinkId {
                client_id: 4,
                sink_id: 1,
            },
            local_surface_id: LocalSurfaceId::default(),
        };
        let visible_sid = protocol::viz::SurfaceId {
            frame_sink_id: protocol::viz::FrameSinkId {
                client_id: 3,
                sink_id: 1,
            },
            local_surface_id: LocalSurfaceId::default(),
        };
        host2.set_layers(
            vec![
                Layer::Picture(PictureLayer {
                    id: LayerId(10),
                    bounds: SizeF::new(40.0, 40.0),
                    display_list: dl.clone(),
                    contents_opaque: true,
                    background_color: Color::rgb(255, 0, 0),
                    invalidation: None,
                    properties: LayerProperties {
                        transform: TransformNodeId(1),
                        ..Default::default()
                    },
                }),
                Layer::Surface(SurfaceLayer {
                    id: LayerId(11),
                    surface_range: protocol::viz::SurfaceRange::single(child_sid),
                    bounds: SizeF::new(40.0, 40.0),
                    deadline_in_frames: None,
                    background_color: Color::WHITE,
                    properties: LayerProperties {
                        transform: TransformNodeId(1),
                        ..Default::default()
                    },
                    hit_testable: true,
                    hit_test_ask: false,
                }),
                Layer::Surface(SurfaceLayer {
                    id: LayerId(13),
                    surface_range: protocol::viz::SurfaceRange::single(singular_sid),
                    bounds: SizeF::new(30.0, 30.0),
                    deadline_in_frames: None,
                    background_color: Color::WHITE,
                    properties: LayerProperties {
                        transform: TransformNodeId(4),
                        ..Default::default()
                    },
                    hit_testable: true,
                    hit_test_ask: false,
                }),
                Layer::Surface(SurfaceLayer {
                    id: LayerId(12),
                    surface_range: protocol::viz::SurfaceRange::single(visible_sid),
                    bounds: SizeF::new(30.0, 30.0),
                    deadline_in_frames: None,
                    background_color: Color::WHITE,
                    properties: LayerProperties {
                        transform: TransformNodeId(3),
                        ..Default::default()
                    },
                    hit_testable: true,
                    hit_test_ask: false,
                }),
            ],
            t2,
        );
        host2.composite();
        let f2 = frames2.lock().unwrap().last().cloned().unwrap();
        let root2 = f2.root_pass().unwrap();
        assert_eq!(
            root2.quad_list.len(),
            1,
            "only the invertible rotateY(45deg) surface quad should be emitted; backface-culled and scaleZ(0) layers skipped"
        );
        let ht = f2.hit_test.as_ref().expect("visible surface has hit test");
        assert_eq!(ht.regions.len(), 1);
        assert_eq!(ht.regions[0].surface_range.end, visible_sid);
    }

    #[test]
    fn perspective_render_surface_draws_flat_inside_and_projective_into_root() {
        use crate::{EffectNode, EffectNodeId, RenderSurfaceReason::Opacity};
        use gfx::Transform;

        let mut trees = PropertyTrees::default();
        let persp = Transform::translate(50.0, 50.0)
            .then(&Transform::perspective(400.0))
            .then(&Transform::rotate_y(45.0));
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: persp,
            ..TransformNode::default()
        });
        trees.effect.push(EffectNode {
            parent: Some(EffectNodeId(0)),
            transform: TransformNodeId(1),
            clip: ClipNodeId(0),
            opacity: 0.5,
            filter: None,
            backdrop_filter: None,
            backdrop_filter_bounds: None,
            blend_mode: protocol::viz::BlendMode::SrcOver,
            render_surface_reason: Some(Opacity),
        });
        let layer = |id: u32, color: Color| PictureLayer {
            id: LayerId(id),
            bounds: SizeF::new(40.0, 40.0),
            display_list: solid(40.0, 40.0, color),
            contents_opaque: true,
            background_color: color,
            invalidation: None,
            properties: LayerProperties {
                transform: TransformNodeId(1),
                effect: EffectNodeId(1),
                ..Default::default()
            },
        };
        let frame = drawn(
            trees,
            vec![
                layer(1, Color::rgb(255, 0, 0)),
                layer(2, Color::rgb(0, 0, 255)),
            ],
        );
        let [surface, root] = &frame.render_pass_list[..] else {
            panic!("expected surface + root render passes");
        };
        assert_eq!(surface.output_rect, RectF::new(0.0, 0.0, 40.0, 40.0));
        let surface_sqs = surface.shared_quad_state_list[surface.quad_list[0].shared_quad_state];
        assert!(
            !surface_sqs.quad_to_target_transform.has_perspective(),
            "inside the perspective render surface, child quads draw flat: {:?}",
            surface_sqs.quad_to_target_transform,
        );
        assert_eq!(
            surface_sqs.quad_to_target_transform,
            Transform::IDENTITY,
            "child sharing the surface's transform draws 1:1 with zero inverse noise"
        );
        let root_sqs = root.shared_quad_state_list[root.quad_list[0].shared_quad_state];
        assert!(
            root_sqs.quad_to_target_transform.has_perspective(),
            "the render surface quad carries the 4x4 perspective into the root pass: {:?}",
            root_sqs.quad_to_target_transform,
        );
    }

    #[test]
    fn sorting_context_id_flows_to_quads_render_surfaces_and_hit_test_regions() {
        use crate::{
            EffectNode, EffectNodeId, Layer, RenderSurfaceReason::Flatten3d, SurfaceLayer,
        };
        use gfx::Transform;
        use protocol::viz::{EmbedToken, FrameSinkId, LocalSurfaceId, SurfaceId, SurfaceRange};

        let mut trees = PropertyTrees::default();
        // Node 1: outer 3D context (ctx = 1), rotated 30deg around Y.
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: Transform::rotate_y(30.0),
            flattens_inherited_transform: true,
            sorting_context_id: 1,
            ..TransformNode::default()
        });
        // Node 2: flat leaf in outer ctx = 1 at translateZ(20px).
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(1)),
            matrix: Transform::translate_3d(0.0, 0.0, 20.0),
            flattens_inherited_transform: false,
            sorting_context_id: 1,
            ..TransformNode::default()
        });
        // Node 3: nested 3D context (ctx = 2) inside flat leaf (Node 2).
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(2)),
            matrix: Transform::translate_3d(0.0, 0.0, 15.0),
            flattens_inherited_transform: true,
            sorting_context_id: 2,
            ..TransformNode::default()
        });
        // Node 4: flat descendant inside flat leaf (Node 2) sharing ctx = 1.
        // Flattens its own 3D rotation onto Node 2's 3D plane (`plane_anchor`),
        // keeping Node 1's rotateY(30deg) Z-output intact.
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(2)),
            matrix: Transform::rotate_y(45.0),
            flattens_inherited_transform: true,
            sorting_context_id: 1,
            ..TransformNode::default()
        });
        let flat_to_doc = trees.to_document(TransformNodeId(4), &ScrollOffsets::default());
        let expected_leaf_z = 20.0 * 30.0_f64.to_radians().cos();
        assert!(
            (flat_to_doc.0[14] - expected_leaf_z).abs() < 1e-6,
            "flattened descendant inside 3D flat leaf must keep leaf's rotated translateZ(20px) plane: {flat_to_doc:?}"
        );
        // Node 5: nested 3D context (ctx = 3) below Node 4 (`plane_anchor`),
        // verifying `step_transform` keeps the nested context's internal Z.
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(4)),
            matrix: Transform::translate_3d(0.0, 0.0, 35.0),
            flattens_inherited_transform: false,
            sorting_context_id: 3,
            ..TransformNode::default()
        });
        let nested_under_anchor = trees.to_document(TransformNodeId(5), &ScrollOffsets::default());
        assert!(
            nested_under_anchor.0[14].abs() > 20.0,
            "nested 3D context below plane_anchor must preserve internal translateZ(35px): {nested_under_anchor:?}"
        );
        // Flatten3d render surface at Node 2 (ctx = 1).
        trees.effect.push(EffectNode {
            parent: Some(EffectNodeId(0)),
            transform: TransformNodeId(2),
            clip: ClipNodeId(0),
            opacity: 1.0,
            filter: None,
            backdrop_filter: None,
            backdrop_filter_bounds: None,
            blend_mode: protocol::viz::BlendMode::SrcOver,
            render_surface_reason: Some(Flatten3d),
        });
        // Same-context surface (e.g. ClipPath/opacity) at Node 2 (ctx = 1):
        // layers drawn directly in Node 2's ctx = 1 emit sorting_context_id = 0
        // inside the surface so masks stay in paint order, while the surface
        // quad itself carries ctx = 1 into root.
        trees.effect.push(EffectNode {
            parent: Some(EffectNodeId(0)),
            transform: TransformNodeId(2),
            clip: ClipNodeId(0),
            opacity: 1.0,
            filter: None,
            backdrop_filter: None,
            backdrop_filter_bounds: None,
            blend_mode: protocol::viz::BlendMode::SrcOver,
            render_surface_reason: Some(crate::RenderSurfaceReason::ClipPath),
        });

        let child_sid = SurfaceId {
            frame_sink_id: FrameSinkId {
                client_id: 5,
                sink_id: 1,
            },
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: EmbedToken([0x42; 16]),
            },
        };
        let (mut host, frames) = self::host();
        viewport(&mut host);
        host.set_layers(
            vec![
                // Outer 3D layer in ctx = 1.
                Layer::Picture(PictureLayer {
                    id: LayerId(1),
                    bounds: SizeF::new(50.0, 50.0),
                    display_list: solid(50.0, 50.0, Color::rgb(255, 0, 0)),
                    contents_opaque: true,
                    background_color: Color::rgb(255, 0, 0),
                    invalidation: None,
                    properties: LayerProperties {
                        transform: TransformNodeId(1),
                        ..Default::default()
                    },
                }),
                // Nested 3D layer (ctx = 2) inside Flatten3d surface (ctx = 1).
                Layer::Picture(PictureLayer {
                    id: LayerId(2),
                    bounds: SizeF::new(40.0, 40.0),
                    display_list: solid(40.0, 40.0, Color::rgb(0, 255, 0)),
                    contents_opaque: true,
                    background_color: Color::rgb(0, 255, 0),
                    invalidation: None,
                    properties: LayerProperties {
                        transform: TransformNodeId(3),
                        effect: EffectNodeId(1),
                        ..Default::default()
                    },
                }),
                // Same-context layer (ctx = 1) inside ClipPath surface (ctx = 1).
                Layer::Picture(PictureLayer {
                    id: LayerId(4),
                    bounds: SizeF::new(30.0, 30.0),
                    display_list: solid(30.0, 30.0, Color::rgb(0, 0, 255)),
                    contents_opaque: true,
                    background_color: Color::rgb(0, 0, 255),
                    invalidation: None,
                    properties: LayerProperties {
                        transform: TransformNodeId(2),
                        effect: EffectNodeId(2),
                        ..Default::default()
                    },
                }),
                // Embedded OOPIF surface participating in outer ctx = 1.
                Layer::Surface(SurfaceLayer {
                    id: LayerId(3),
                    bounds: SizeF::new(60.0, 60.0),
                    surface_range: SurfaceRange::single(child_sid),
                    deadline_in_frames: None,
                    background_color: Color::WHITE,
                    properties: LayerProperties {
                        transform: TransformNodeId(2),
                        ..Default::default()
                    },
                    hit_testable: true,
                    hit_test_ask: false,
                }),
            ],
            trees,
        );
        host.composite();
        let frame = frames.lock().unwrap().last().cloned().unwrap();
        let [pass_a, pass_b, root_pass] = &frame.render_pass_list[..] else {
            panic!("expected Flatten3d pass + ClipPath pass + root pass");
        };
        let (flat_pass, same_ctx_pass) = if pass_a.quad_list[0].rect.width == 40.0 {
            (pass_a, pass_b)
        } else {
            (pass_b, pass_a)
        };
        // Inside Flatten3d surface (ctx = 1), inner layer keeps its inner ctx = 2.
        let inner_sqs = flat_pass.shared_quad_state_list[flat_pass.quad_list[0].shared_quad_state];
        assert_eq!(inner_sqs.sorting_context_id, 2);
        // Inside ClipPath surface (ctx = 1), same-context layer emits 0.
        let same_sqs =
            same_ctx_pass.shared_quad_state_list[same_ctx_pass.quad_list[0].shared_quad_state];
        assert_eq!(same_sqs.sorting_context_id, 0);
        // In root pass (ctx = 0), all four quads (layer 1, Flatten3d, ClipPath, OOPIF)
        // carry outer sorting_context_id = 1.
        assert_eq!(root_pass.quad_list.len(), 4);
        for q in &root_pass.quad_list {
            let sqs = root_pass.shared_quad_state_list[q.shared_quad_state];
            assert_eq!(sqs.sorting_context_id, 1);
        }
        // HitTestRegion for the OOPIF carries sorting_context_id = 1.
        let ht = frame.hit_test.as_ref().expect("hit test list");
        assert_eq!(ht.regions.len(), 1);
        assert_eq!(ht.regions[0].sorting_context_id, 1);
    }

    #[test]
    fn offscreen_render_surfaces_are_culled_without_consuming_pass_budget() {
        use compositor_paint::ImageFilter;
        use protocol::viz::MAX_RENDER_PASSES;

        let mut trees = PropertyTrees::default();
        let mut layers = Vec::new();
        let visible_count = 10usize;
        let offscreen_count = MAX_RENDER_PASSES + 200;

        // Place 10 visible backdrop-filter elements inside the 200x200 viewport.
        for i in 0..visible_count {
            let t_id = TransformNodeId(trees.transform.len());
            trees.transform.push(TransformNode {
                parent: Some(TransformNodeId(0)),
                matrix: gfx::Transform::translate((i * 12) as f64, 0.0),
                ..TransformNode::default()
            });
            let e_id = trees.effect.len();
            trees.effect.push(crate::EffectNode {
                transform: t_id,
                backdrop_filter: Some(ImageFilter::Blur { sigma: 1.0 }),
                backdrop_filter_bounds: Some(gfx::RRectF::from_rect(RectF::new(
                    0.0, 0.0, 10.0, 10.0,
                ))),
                ..effect(0, 1.0, Some(crate::RenderSurfaceReason::BackdropFilter))
            });
            let mut layer = empty_layer_in((i + 1) as u32, e_id);
            layer.properties.transform = t_id;
            layers.push(layer);
        }

        // Place 1,224 off-screen backdrop-filter elements well below the viewport.
        // Because `draw_group` walks front-to-back, putting them after the visible
        // ones forces them to be visited FIRST so any leaked pass budget would
        // exhaust MAX_RENDER_PASSES before reaching the 10 visible surfaces.
        for j in 0..offscreen_count {
            let t_id = TransformNodeId(trees.transform.len());
            trees.transform.push(TransformNode {
                parent: Some(TransformNodeId(0)),
                matrix: gfx::Transform::translate(0.0, 2000.0 + (j * 20) as f64),
                ..TransformNode::default()
            });
            let e_id = trees.effect.len();
            trees.effect.push(crate::EffectNode {
                transform: t_id,
                backdrop_filter: Some(ImageFilter::Blur { sigma: 1.0 }),
                backdrop_filter_bounds: Some(gfx::RRectF::from_rect(RectF::new(
                    0.0, 0.0, 10.0, 10.0,
                ))),
                ..effect(0, 1.0, Some(crate::RenderSurfaceReason::BackdropFilter))
            });
            let mut layer = empty_layer_in((visible_count + j + 1) as u32, e_id);
            layer.properties.transform = t_id;
            layers.push(layer);
        }

        let (mut host, frames) = host();
        host.set_viewport_rect_and_scale(Size::new(200, 200), 1.0, LocalSurfaceId::default());
        host.set_layers(layers, trees);
        host.composite();
        let frame = frames.lock().unwrap().last().cloned().unwrap();
        assert_eq!(frame.check(false), Ok(()));
        assert_eq!(
            frame.render_pass_list.len(),
            visible_count + 1,
            "off-screen surfaces must be culled and release their pass slots"
        );
        let root = frame.root_pass().unwrap();
        assert_eq!(
            root.quad_list
                .iter()
                .filter(|q| pass_drawn(q).is_some())
                .count(),
            visible_count
        );
    }

    #[test]
    fn render_surfaces_beyond_viz_limit_flatten_into_parent_pass() {
        use compositor_paint::ImageFilter;
        use protocol::viz::MAX_RENDER_PASSES;

        let total = MAX_RENDER_PASSES + 76; // 1,100 visible surfaces
        let mut trees = PropertyTrees::default();
        let mut layers = Vec::with_capacity(total);
        for i in 0..total {
            let x = ((i % 40) * 10) as f64;
            let y = ((i / 40) * 10) as f64;
            let t_id = TransformNodeId(trees.transform.len());
            trees.transform.push(TransformNode {
                parent: Some(TransformNodeId(0)),
                matrix: gfx::Transform::translate(x, y),
                ..TransformNode::default()
            });
            let e_id = trees.effect.len();
            trees.effect.push(crate::EffectNode {
                transform: t_id,
                backdrop_filter: Some(ImageFilter::Blur { sigma: 1.0 }),
                backdrop_filter_bounds: Some(gfx::RRectF::from_rect(RectF::new(
                    0.0, 0.0, 10.0, 10.0,
                ))),
                ..effect(0, 0.5, Some(crate::RenderSurfaceReason::BackdropFilter))
            });
            let mut list = DisplayItemList::new();
            list.push_op(PaintOp::DrawRect {
                rect: RectF::new(0.0, 0.0, 10.0, 10.0),
                flags: PaintFlags::fill(Color::rgb(200, 50, 50)),
            });
            list.finalize();
            layers.push(PictureLayer {
                id: LayerId((i + 1) as u32),
                bounds: SizeF::new(10.0, 10.0),
                display_list: Arc::new(list),
                contents_opaque: true,
                background_color: Color::rgb(200, 50, 50),
                invalidation: None,
                properties: LayerProperties {
                    transform: t_id,
                    effect: crate::EffectNodeId(e_id),
                    ..Default::default()
                },
            });
        }

        let (mut host, frames) = host();
        host.set_viewport_rect_and_scale(Size::new(500, 500), 1.0, LocalSurfaceId::default());
        host.set_layers(layers, trees);
        host.composite();
        let frame = frames.lock().unwrap().last().cloned().unwrap();
        assert_eq!(frame.check(false), Ok(()));
        assert_eq!(frame.render_pass_list.len(), MAX_RENDER_PASSES);

        let root = frame.root_pass().unwrap();
        let render_pass_quads = root
            .quad_list
            .iter()
            .filter(|q| matches!(q.material, Material::RenderPass { .. }))
            .count();
        let flattened_solid_quads = root
            .quad_list
            .iter()
            .filter(|q| matches!(q.material, Material::SolidColor { .. }))
            .count();
        assert_eq!(render_pass_quads, MAX_RENDER_PASSES - 1);
        assert_eq!(
            flattened_solid_quads,
            total - (MAX_RENDER_PASSES - 1),
            "overflowing surfaces must inline their visible quads into root pass"
        );
        // Flattened quads preserve the effect's opacity (0.5).
        for q in root
            .quad_list
            .iter()
            .filter(|q| matches!(q.material, Material::SolidColor { .. }))
        {
            assert_eq!(
                root.shared_quad_state_list[q.shared_quad_state].opacity,
                0.5
            );
        }
    }

    #[test]
    fn nested_render_surfaces_beyond_limit_flatten_without_dangling_passes() {
        use compositor_paint::ImageFilter;
        use protocol::viz::MAX_RENDER_PASSES;

        let mut trees = PropertyTrees::default();
        // Outer container render surface (EffectNodeId(1)) wrapping 1,050 child
        // render surfaces so the outer pass must reserve its own slot before
        // recursing into children.
        trees.effect.push(crate::EffectNode {
            filter: Some(ImageFilter::Blur { sigma: 1.0 }),
            ..effect(0, 1.0, Some(crate::RenderSurfaceReason::Filter))
        });

        let child_count = MAX_RENDER_PASSES + 26;
        let mut layers = Vec::with_capacity(child_count);
        for i in 0..child_count {
            let e_id = trees.effect.len();
            trees.effect.push(crate::EffectNode {
                backdrop_filter: Some(ImageFilter::Blur { sigma: 1.0 }),
                backdrop_filter_bounds: Some(gfx::RRectF::from_rect(RectF::new(
                    0.0, 0.0, 10.0, 10.0,
                ))),
                ..effect(1, 1.0, Some(crate::RenderSurfaceReason::BackdropFilter))
            });
            let mut list = DisplayItemList::new();
            list.push_op(PaintOp::DrawRect {
                rect: RectF::new(0.0, 0.0, 10.0, 10.0),
                flags: PaintFlags::fill(Color::rgb(20, 120, 200)),
            });
            list.finalize();
            layers.push(PictureLayer {
                id: LayerId((i + 1) as u32),
                bounds: SizeF::new(10.0, 10.0),
                display_list: Arc::new(list),
                contents_opaque: true,
                background_color: Color::rgb(20, 120, 200),
                invalidation: None,
                properties: LayerProperties {
                    transform: TransformNodeId(0),
                    effect: crate::EffectNodeId(e_id),
                    ..Default::default()
                },
            });
        }

        // Add a nested grandchild surface inside the first child (visited last
        // in front-to-back order, so both child and grandchild are flattened).
        let grandchild_effect = trees.effect.len();
        trees.effect.push(crate::EffectNode {
            backdrop_filter: Some(ImageFilter::Blur { sigma: 1.0 }),
            backdrop_filter_bounds: Some(gfx::RRectF::from_rect(RectF::new(0.0, 0.0, 10.0, 10.0))),
            ..effect(2, 1.0, Some(crate::RenderSurfaceReason::BackdropFilter))
        });
        let mut grandchild_list = DisplayItemList::new();
        grandchild_list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 10.0, 10.0),
            flags: PaintFlags::fill(Color::rgb(220, 180, 30)),
        });
        grandchild_list.finalize();
        layers.insert(
            1,
            PictureLayer {
                id: LayerId((child_count + 1) as u32),
                bounds: SizeF::new(10.0, 10.0),
                display_list: Arc::new(grandchild_list),
                contents_opaque: true,
                background_color: Color::rgb(220, 180, 30),
                invalidation: None,
                properties: LayerProperties {
                    transform: TransformNodeId(0),
                    effect: crate::EffectNodeId(grandchild_effect),
                    ..Default::default()
                },
            },
        );

        let (mut host, frames) = host();
        host.set_viewport_rect_and_scale(Size::new(200, 200), 1.0, LocalSurfaceId::default());
        host.set_layers(layers, trees);
        host.composite();
        let frame = frames.lock().unwrap().last().cloned().unwrap();
        assert_eq!(frame.check(false), Ok(()));
        assert_eq!(frame.render_pass_list.len(), MAX_RENDER_PASSES);

        // Outer container pass sits directly before root pass and contains
        // 1,022 child RenderPassDrawQuads + (child_count - 1,022) flattened child
        // quads + 1 flattened grandchild quad.
        let outer = &frame.render_pass_list[MAX_RENDER_PASSES - 2];
        let child_rp_quads = outer
            .quad_list
            .iter()
            .filter(|q| matches!(q.material, Material::RenderPass { .. }))
            .count();
        let flattened_quads = outer
            .quad_list
            .iter()
            .filter(|q| matches!(q.material, Material::SolidColor { .. }))
            .count();
        assert_eq!(child_rp_quads, MAX_RENDER_PASSES - 2);
        assert_eq!(flattened_quads, child_count - (MAX_RENDER_PASSES - 2) + 1);
        assert!(outer.quad_list.iter().any(|q| {
            matches!(
                q.material,
                Material::SolidColor { color } if color == Color::rgb(220, 180, 30)
            )
        }));
    }

    /// The passes of a frame cover no more than Viz draws: past that, those
    /// at the back are drawn into what is around them, without their effects,
    /// not left out; and not the one all are in, which is made last.
    #[test]
    fn render_surfaces_past_vizs_area_flatten_into_the_one_around() {
        use crate::RenderSurfaceReason as Reason;
        use protocol::viz::{BlendMode, MAX_RENDER_PASS_AREAS, pass_area};
        let of = |count: u32| {
            let mut trees = PropertyTrees::default();
            let scope = effect(0, 1.0, Some(Reason::BackdropScope));
            trees.effect.push(scope);
            let layers: Vec<_> = (0..count)
                .map(|i| {
                    trees.effect.push(crate::EffectNode {
                        blend_mode: BlendMode::Hue,
                        ..effect(1, 1.0, Some(Reason::BlendMode))
                    });
                    let at = trees.effect.len() - 1;
                    let layer = layer_in(&mut trees, i + 1, 0.0, at, Color::rgb(255, 0, 0));
                    let whole = solid(200.0, 200.0, Color::rgb(255, 0, 0));
                    PictureLayer {
                        bounds: SizeF::new(200.0, 200.0),
                        display_list: whole,
                        ..layer
                    }
                })
                .collect();
            let frame = drawn(trees, layers);
            let (root, others) = frame.render_pass_list.split_last().unwrap();
            let areas: f64 = others.iter().map(|p| pass_area(p.output_rect)).sum();
            assert!(areas <= pass_area(root.output_rect) * MAX_RENDER_PASS_AREAS);
            let scope = others.last().unwrap();
            assert_eq!(pass_drawn(&root.quad_list[0]), Some(scope.id));
            // Front to back: the passes, then what has none.
            let drawn: Vec<_> = scope.quad_list.iter().map(pass_drawn).collect();
            let passes = drawn.iter().take_while(|id| id.is_some()).count();
            assert!(drawn[passes..].iter().all(Option::is_none));
            let modes = states(scope).into_iter().map(|state| state.blend_mode);
            let mixed = modes.filter(|mode| *mode == BlendMode::Hue).count();
            assert_eq!(mixed, passes);
            (passes, drawn.len() - passes)
        };
        assert_eq!(of(7), (7, 0));
        let (passes, tiles) = of(9);
        assert_eq!(passes, 7);
        // Two layers' tiles.
        assert!(tiles > 0 && tiles % 2 == 0, "{tiles}");
    }

    /// A render surface is as big as what its layers paint, which is less than
    /// their tiles.
    #[test]
    fn a_render_surface_is_as_big_as_what_is_painted() {
        let mut trees = PropertyTrees::default();
        let filter = compositor_paint::ImageFilter::Blur { sigma: 0.0 };
        trees.effect.push(filtered(filter));
        let layer = layer_in(&mut trees, 1, 10.0, 1, Color::WHITE);
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRect {
            rect: RectF::new(20.5, 30.0, 10.0, 5.0),
            flags: PaintFlags::fill(Color::rgb(255, 0, 0)),
        });
        list.finalize();
        let layers = vec![PictureLayer {
            display_list: Arc::new(list),
            ..layer
        }];
        let frame = drawn(trees, layers);
        let output = frame.render_pass_list[0].output_rect;
        assert_eq!(output, RectF::new(30.0, 30.0, 11.0, 5.0));
    }

    #[test]
    fn flattened_mask_surface_skips_dst_in_mask_to_preserve_root_blend_mode() {
        use compositor_paint::ImageFilter;
        use protocol::viz::{BlendMode, MAX_RENDER_PASSES};

        let mut trees = PropertyTrees::default();
        let mut layers = Vec::new();

        // Put the clip-path mask surface first in paint order so front-to-back
        // traversal visits it LAST, after all 1,023 sub-pass slots are spent.
        let mask_effect = trees.effect.len();
        trees
            .effect
            .push(effect(0, 1.0, Some(crate::RenderSurfaceReason::ClipPath)));
        let mut content_list = DisplayItemList::new();
        content_list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 20.0, 20.0),
            flags: PaintFlags::fill(Color::rgb(0, 200, 0)),
        });
        content_list.finalize();
        layers.push(PictureLayer {
            id: LayerId(1),
            bounds: SizeF::new(20.0, 20.0),
            display_list: Arc::new(content_list),
            contents_opaque: true,
            background_color: Color::rgb(0, 200, 0),
            invalidation: None,
            properties: LayerProperties {
                transform: TransformNodeId(0),
                effect: crate::EffectNodeId(mask_effect),
                ..Default::default()
            },
        });
        let mut mask_list = DisplayItemList::new();
        mask_list.push_op(PaintOp::DrawRect {
            rect: RectF::new(0.0, 0.0, 20.0, 20.0),
            flags: PaintFlags::fill(Color::WHITE),
        });
        mask_list.finalize();
        layers.push(PictureLayer {
            id: LayerId(2),
            bounds: SizeF::new(20.0, 20.0),
            display_list: Arc::new(mask_list),
            contents_opaque: false,
            background_color: Color::TRANSPARENT,
            invalidation: None,
            properties: LayerProperties {
                transform: TransformNodeId(0),
                effect: crate::EffectNodeId(mask_effect),
                blend_mode: BlendMode::DstIn,
                ..Default::default()
            },
        });

        // Add 1,023 visible backdrop-filter surfaces painted on top to consume
        // the entire sub-pass budget before reaching the ClipPath surface.
        for i in 0..(MAX_RENDER_PASSES - 1) {
            let e_id = trees.effect.len();
            trees.effect.push(crate::EffectNode {
                backdrop_filter: Some(ImageFilter::Blur { sigma: 1.0 }),
                backdrop_filter_bounds: Some(gfx::RRectF::from_rect(RectF::new(
                    0.0, 0.0, 10.0, 10.0,
                ))),
                ..effect(0, 1.0, Some(crate::RenderSurfaceReason::BackdropFilter))
            });
            layers.push(empty_layer_in((i + 3) as u32, e_id));
        }

        let (mut host, frames) = host();
        host.set_viewport_rect_and_scale(Size::new(200, 200), 1.0, LocalSurfaceId::default());
        host.set_layers(layers, trees);
        host.composite();
        let frame = frames.lock().unwrap().last().cloned().unwrap();
        assert_eq!(frame.check(false), Ok(()));
        assert_eq!(frame.render_pass_list.len(), MAX_RENDER_PASSES);

        let root = frame.root_pass().unwrap();
        assert!(
            root.shared_quad_state_list
                .iter()
                .all(|s| s.blend_mode == BlendMode::SrcOver),
            "root pass must never receive DstIn quads when mask surfaces flatten"
        );
        // The green content layer of the flattened mask surface is still drawn.
        assert!(root.quad_list.iter().any(|q| {
            matches!(
                q.material,
                Material::SolidColor { color } if color == Color::rgb(0, 200, 0)
            )
        }));
    }
}
