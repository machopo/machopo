use std::sync::Arc;
use std::time::Duration;

use gfx::{Color, PointF, RectF, Size};
use protocol::viz::LocalSurfaceId;

use crate::layer_tree_host_impl::CommitState;
use crate::{
    Layer, LayerId, PictureLayer, PropertyTrees, ScrollNode, ScrollOffsets, SmoothScrollCommand,
    Texture,
};

/// Default `BeginImplFrame` commit deadline when
/// `wait_for_all_pipeline_stages_before_draw` is `false` (cc's `Scheduler`
/// `REGULAR` deadline mode): gives a responsive main thread 8 ms to commit or
/// abort on the same `BeginFrame` while compositor scrolls preempt immediately.
pub const DEFAULT_BEGIN_IMPL_FRAME_DEADLINE: Duration = Duration::from_millis(8);

/// `cc::LayerTreeSettings` (the knobs we have so far).
#[derive(Clone)]
pub struct LayerTreeSettings {
    /// Square tile edge in physical pixels (Chromium's default is 256).
    pub default_tile_size: u32,
    /// The size in physical pixels of a tile that the GPU process draws (cc's
    /// `max_gpu_raster_tile_size`), which has no need to be sent its pixels:
    /// one costs some time however small it is.
    pub gpu_tile_size: Size,
    /// A threaded host draws a `BeginFrame` only once the main frame it
    /// started has committed, so each frame has the main thread's update
    /// (headless and web tests, whose output must come out the same every
    /// run). Off, it draws the active tree right away (or after
    /// `begin_impl_frame_deadline`, if set) so a busy main thread doesn't stop
    /// the compositor drawing what it scrolls (the window). On by default.
    pub wait_for_all_pipeline_stages_before_draw: bool,
    /// Maximum time a threaded host with
    /// `wait_for_all_pipeline_stages_before_draw == false` waits in `REGULAR`
    /// deadline mode for a newly started `BeginMainFrame` to commit or abort
    /// before drawing the active tree / answering `DidNotProduceFrame`.
    /// `None` answers immediately without waiting; ignored when
    /// `wait_for_all_pipeline_stages_before_draw` is `true`.
    pub begin_impl_frame_deadline: Option<Duration>,
    /// The compositor's shared images, made by messages to Viz (cc's
    /// `RasterContextProvider` and its `SharedImageInterface`): a tile is
    /// drawn into a buffer of their pool, or a region of the channel to
    /// Viz, and goes to Viz as it is, keeping no pixels here. The default's
    /// messages go nowhere: a compositor with no Viz.
    pub shared_images: Arc<crate::SharedImages>,
    /// Threads that raster tiles at once (cc's `--num-raster-threads`): a
    /// pool of its own, made when there are two tiles to raster; 1 (the
    /// default) rasters them on the compositor thread, without one. More
    /// raster a page of many tiles (resizing it) several times as fast, but
    /// take CPU and memory from the page while it runs (Speedometer's
    /// suites, a few % more memory), so they are asked for. Chromium's
    /// renderer has 1 too, rastering on the GPU.
    pub num_raster_threads: usize,
    /// Shared process-level tile raster pool (cc's `CategorizedWorkerPool`).
    /// When `None`, the `LayerTreeHostImpl` creates a private pool sized to
    /// `num_raster_threads`.
    pub raster_pool: Option<Arc<crate::RasterPool>>,
    /// Background image decode threads (`--num-image-decode-threads`). `0`
    /// decodes inline on the compositor thread (the default for `SingleThreadProxy`
    /// and isolated unit tests); renderer compositors default to
    /// [`crate::default_image_decode_threads`].
    pub num_image_decode_threads: usize,
    /// Shared process-level lazy image decode worker pool. When `None`, the
    /// `LayerTreeHostImpl` creates a private pool sized to
    /// `num_image_decode_threads`.
    pub image_decode_pool: Option<Arc<crate::ImageDecodePool>>,
    /// The bytes of tiles' pixels kept (cc's
    /// `ManagedMemoryPolicy::bytes_limit_when_visible`, which the browser
    /// gives each renderer for its screen and machine), by all of the
    /// process's local roots together, the visible tiles of all of them
    /// first: past it the tiles furthest from the viewport go, and visible
    /// ones that don't fit are drawn in their layer's background color.
    pub tile_memory_limit: u64,
    /// How many tiles with pixels (each a shared image) are kept, by all of
    /// the process's local roots together, as their bytes are (cc's
    /// `ManagedMemoryPolicy::num_resources_limit`). A frame has a resource
    /// a tile with pixels drawn: no more than `protocol::viz::MAX_RESOURCES`
    /// while this is no more.
    pub tile_image_limit: usize,
    /// Whether discrete user wheel gestures (`ScrollDelta::Lines`) animate
    /// smoothly on the compositor thread (`true` in windowed mode, `false` in
    /// automation / headless tests). Explicit CSS/JS `scroll-behavior: smooth`
    /// always animates regardless of this flag.
    pub smooth_scroll_gestures: bool,
    /// Whether compositor-native overlay scrollbars are drawn and interactive
    /// (cc's `LayerTreeSettings::scrollbar_animator`): not where screenshots
    /// are compared (headless pixel tests, WPT and the reftests), as a
    /// scroll shows them for a second; in a window and the scenarios.
    pub overlay_scrollbars: bool,
}

impl LayerTreeSettings {
    /// The size of a tile, which the GPU process draws or the CPU does.
    pub(crate) fn tile_size(&self, on_gpu: bool) -> Size {
        if on_gpu {
            self.gpu_tile_size
        } else {
            Size::new(self.default_tile_size, self.default_tile_size)
        }
    }
}

impl std::fmt::Debug for LayerTreeSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LayerTreeSettings")
            .field("default_tile_size", &self.default_tile_size)
            .field("gpu_tile_size", &self.gpu_tile_size)
            .field(
                "wait_for_all_pipeline_stages_before_draw",
                &self.wait_for_all_pipeline_stages_before_draw,
            )
            .field("begin_impl_frame_deadline", &self.begin_impl_frame_deadline)
            .field("num_raster_threads", &self.num_raster_threads)
            .field("raster_pool", &self.raster_pool.is_some())
            .field("num_image_decode_threads", &self.num_image_decode_threads)
            .field("image_decode_pool", &self.image_decode_pool.is_some())
            .field("tile_memory_limit", &self.tile_memory_limit)
            .field("tile_image_limit", &self.tile_image_limit)
            .field("smooth_scroll_gestures", &self.smooth_scroll_gestures)
            .field("overlay_scrollbars", &self.overlay_scrollbars)
            .finish()
    }
}

impl Default for LayerTreeSettings {
    fn default() -> Self {
        Self {
            default_tile_size: 256,
            gpu_tile_size: protocol::gpu_raster::MAX_TILE_SIZE,
            wait_for_all_pipeline_stages_before_draw: true,
            begin_impl_frame_deadline: None,
            shared_images: crate::SharedImages::new(|_| Ok(())),
            num_raster_threads: 1,
            raster_pool: None,
            num_image_decode_threads: 0,
            image_decode_pool: None,
            tile_memory_limit: protocol::viz::DEFAULT_TILE_MEMORY_LIMIT,
            tile_image_limit: protocol::viz::TILE_IMAGES_PER_PROCESS,
            smooth_scroll_gestures: false,
            overlay_scrollbars: false,
        }
    }
}

/// Which document a tree shows, as the renderer numbers its documents
/// (Blink's `DocumentToken`; cc itself knows no documents). A new one means
/// another document: what was scrolled or drawn of the old one doesn't
/// carry over. Not a navigation's id: a document need not come from one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct DocumentId(pub u64);

/// `cc::LayerTreeHost`: the main-thread half of the compositor.
///
/// Blink (the `paint` crate) pushes layers here. `P` is the proxy
/// to the impl side, Chromium's `cc::Proxy`, but picked at compile time:
/// what only makes sense in one mode exists only on that mode's
/// `LayerTreeHost`. [`SingleThreadProxy`](crate::SingleThreadProxy) runs
/// the impl side right here, for the browser's UI.
pub struct LayerTreeHost<P> {
    /// The document's layers, in paint order (the last on top).
    layers: Vec<Layer>,
    /// Where the layers are and what clips them.
    property_trees: PropertyTrees,
    /// The offsets of the scroll containers that are layers: moved by the
    /// compositor, not painted.
    scroll_offsets: ScrollOffsets,
    viewport_size: Size,
    /// Visible slice of an out-of-process subframe in its own physical pixels
    /// (`None` for a main frame or before the embedder reports one): limits
    /// tile preparation to what is near the ancestor viewport.
    viewport_intersection: Option<RectF>,
    device_scale_factor: f32,
    background_color: Color,
    /// Document canvas background color reported in
    /// `CompositorFrameMetadata::gutter_color` for Viz gutter fills.
    gutter_color: Color,
    /// Monotonic embed-revocation barrier echoed in `CompositorFrameMetadata`.
    embed_epoch: u64,
    local_surface_id: LocalSurfaceId,
    /// Which document the layers show (the renderer's navigation id). The
    /// impl side tags what it hands back with the document of the frame it
    /// last drew, so the main thread can tell what the user was looking at.
    document_id: DocumentId,
    /// The viewport's scroll offset, CSS px.
    pub(crate) root_scroll_offset: PointF,
    /// Where the document starts, left of and above the viewport's origin
    /// (Blink's scroll origin): `root_scroll_offset` is from the document's
    /// start, so the part of it shown starts at it less this.
    root_scroll_origin: PointF,
    /// The viewport as a scroller, for the impl side to scroll it.
    viewport_scroll_node: Option<ScrollNode>,
    /// Whether the main frame's root element is `direction: rtl`.
    viewport_is_rtl: bool,
    viewport_scrollbars: Option<Arc<gfx::ScrollbarStyle>>,
    /// Next-frame prefetch hints (`(image_id, next_frame_index)`) for visible,
    /// active animated images so the compositor can speculatively predecode one
    /// frame ahead at low priority after activation.
    animated_next_frames: Vec<(u64, u32)>,
    /// Main-thread smooth-scroll start/retarget/cancel commands delivered to
    /// `LayerTreeHostImpl` on the next commit.
    pending_smooth_scrolls: Vec<SmoothScrollCommand>,
    needs_commit: bool,
    source_frame_number: u64,
    pub(crate) proxy: P,
}

impl<P> LayerTreeHost<P> {
    pub(crate) fn with_proxy(proxy: P) -> Self {
        Self {
            layers: Vec::new(),
            property_trees: PropertyTrees::default(),
            scroll_offsets: ScrollOffsets::default(),
            viewport_size: Size::new(0, 0),
            viewport_intersection: None,
            device_scale_factor: 1.0,
            background_color: Color::WHITE,
            gutter_color: Color::TRANSPARENT,
            embed_epoch: 0,
            local_surface_id: LocalSurfaceId::default(),
            document_id: DocumentId::default(),
            root_scroll_offset: PointF::new(0.0, 0.0),
            root_scroll_origin: PointF::new(0.0, 0.0),
            viewport_scroll_node: None,
            viewport_is_rtl: false,
            viewport_scrollbars: None,
            animated_next_frames: Vec::new(),
            pending_smooth_scrolls: Vec::new(),
            needs_commit: false,
            source_frame_number: 0,
            proxy,
        }
    }

    /// One layer, at the document's origin: all the browser's UI has.
    pub fn set_root_layer(&mut self, layer: PictureLayer) {
        self.layers = vec![layer.into()];
        self.property_trees = PropertyTrees::default();
        self.set_needs_commit();
    }

    #[cfg(test)]
    pub(crate) fn property_trees_mut(&mut self) -> &mut PropertyTrees {
        &mut self.property_trees
    }

    /// The document's layers, in paint order, and the trees they are in
    /// (`PaintArtifactCompositor`'s output).
    pub fn set_layers(
        &mut self,
        layers: impl IntoIterator<Item = impl Into<Layer>>,
        property_trees: PropertyTrees,
    ) {
        self.layers = layers.into_iter().map(Into::into).collect();
        self.property_trees = property_trees;
        self.set_needs_commit();
    }

    /// What the texture layer `id` shows from now on, if anything, till the
    /// layers are set again: they come without
    /// (`TextureLayer::SetTransferableResource`). A change commits.
    pub fn set_texture(&mut self, id: LayerId, texture: Option<&Texture>) {
        let mut textures = self.layers.iter_mut().filter_map(|layer| match layer {
            Layer::Texture(layer) => Some(layer),
            _ => None,
        });
        if let Some(layer) = textures.find(|layer| layer.id == id)
            && layer.texture.as_ref() != texture
        {
            layer.texture = texture.cloned();
            self.set_needs_commit();
        }
    }

    /// The scroll containers' offsets, CSS px. A change commits: the impl
    /// side moves those that are layers, from the tiles it has.
    pub fn set_scroll_offsets(&mut self, offsets: ScrollOffsets) {
        if offsets != self.scroll_offsets {
            self.scroll_offsets = offsets;
            self.set_needs_commit();
        }
    }

    /// Sets the visible slice of an out-of-process subframe in its own
    /// physical pixels (`None` for a main frame or full viewport).
    pub fn set_viewport_intersection(&mut self, intersection: Option<RectF>) {
        if intersection != self.viewport_intersection {
            self.viewport_intersection = intersection;
            self.set_needs_commit();
        }
    }

    /// `SetViewportRectAndScale`. `viewport_size` is in physical pixels.
    pub fn set_viewport_rect_and_scale(
        &mut self,
        viewport_size: Size,
        device_scale_factor: f32,
        local_surface_id: LocalSurfaceId,
    ) {
        self.viewport_size = viewport_size;
        self.device_scale_factor = device_scale_factor;
        self.local_surface_id = local_surface_id;
        self.set_needs_commit();
    }

    /// The viewport's scroll offset, in CSS px: how far the root layer is
    /// scrolled. Needs no commit; the next frame draws with it, from the
    /// tiles the impl side has.
    pub fn set_root_scroll_offset(&mut self, offset: PointF) {
        self.root_scroll_offset = offset;
    }

    /// Where the document starts, as the viewport's scroll origin (how far
    /// it reaches left of and above the viewport's origin): the root
    /// scroll offset is from there. A change commits, as the layers'
    /// places in the document do.
    pub fn set_root_scroll_origin(&mut self, origin: PointF) {
        if origin != self.root_scroll_origin {
            self.root_scroll_origin = origin;
            self.set_needs_commit();
        }
    }

    /// What the impl side may scroll the viewport over. A change commits:
    /// the impl side clamps what it scrolled to the node of each commit,
    /// as the main thread will clamp it.
    pub fn set_viewport_scroll_node(&mut self, node: Option<ScrollNode>) {
        if node != self.viewport_scroll_node {
            self.viewport_scroll_node = node;
            self.set_needs_commit();
        }
    }

    /// Sets whether the main frame's root element is right-to-left (`direction: rtl`).
    pub fn set_viewport_is_rtl(&mut self, is_rtl: bool) {
        if is_rtl != self.viewport_is_rtl {
            self.viewport_is_rtl = is_rtl;
            self.set_needs_commit();
        }
    }

    /// Sets what the page says of its viewport's scrollbars.
    pub fn set_viewport_scrollbars(&mut self, style: Option<Arc<gfx::ScrollbarStyle>>) {
        if style != self.viewport_scrollbars {
            self.viewport_scrollbars = style;
            self.set_needs_commit();
        }
    }

    /// Which document the layers show from now on.
    pub fn set_document_id(&mut self, document_id: DocumentId) {
        if document_id != self.document_id {
            self.document_id = document_id;
            self.set_needs_commit();
        }
    }

    pub fn set_background_color(&mut self, color: Color) {
        if color != self.background_color {
            self.background_color = color;
            self.set_needs_commit();
        }
    }

    pub fn set_gutter_color(&mut self, color: Color) {
        if color != self.gutter_color {
            self.gutter_color = color;
            self.set_needs_commit();
        }
    }

    /// Advances the monotonic embed-revocation barrier echoed in
    /// [`CompositorFrameMetadata::embed_epoch`].
    pub fn set_embed_epoch(&mut self, epoch: u64) {
        if epoch > self.embed_epoch {
            self.embed_epoch = epoch;
            self.set_needs_commit();
        }
    }

    /// Updates the low-priority 1-frame lookahead hints (`(image_id, next_frame)`)
    /// for visible active animated images carried on the next commit. Does not
    /// trigger a commit on its own.
    pub fn set_animated_next_frames(&mut self, frames: Vec<(u64, u32)>) {
        self.animated_next_frames = frames;
    }

    /// Queues a smooth-scroll start/retarget/cancel command for the impl thread
    /// and marks the host as needing a commit.
    pub fn queue_smooth_scroll(&mut self, command: SmoothScrollCommand) {
        self.pending_smooth_scrolls.push(command);
        self.set_needs_commit();
    }

    pub fn set_needs_commit(&mut self) {
        self.needs_commit = true;
    }

    pub fn needs_commit(&self) -> bool {
        self.needs_commit
    }

    pub fn source_frame_number(&self) -> u64 {
        self.source_frame_number
    }

    /// What a commit hands the impl side, if one is needed
    /// (`LayerTreeHost::FinishCommitOnImplThread`'s input). Taking it is the
    /// commit, as far as the main side goes: it needs no other until
    /// something changes, and the next gets the next frame number.
    pub(crate) fn take_commit_state(&mut self) -> Option<CommitState> {
        if !self.needs_commit {
            return None;
        }
        let state = CommitState {
            layers: self.layers.clone(),
            property_trees: self.property_trees.clone(),
            scroll_offsets: self.scroll_offsets.clone(),
            viewport_size: self.viewport_size,
            viewport_intersection: self.viewport_intersection,
            device_scale_factor: self.device_scale_factor,
            background_color: self.background_color,
            gutter_color: self.gutter_color,
            embed_epoch: self.embed_epoch,
            local_surface_id: self.local_surface_id,
            document_id: self.document_id,
            root_scroll_offset: self.root_scroll_offset,
            root_scroll_origin: self.root_scroll_origin,
            viewport_scroll_node: self.viewport_scroll_node,
            viewport_is_rtl: self.viewport_is_rtl,
            viewport_scrollbars: self.viewport_scrollbars.clone(),
            animated_next_frames: self.animated_next_frames.clone(),
            smooth_scrolls: std::mem::take(&mut self.pending_smooth_scrolls),
            source_frame_number: self.source_frame_number,
            swap_promises: Vec::new(),
        };
        self.needs_commit = false;
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "one a commit: a u64 never runs out"
        )]
        let next = self.source_frame_number + 1;
        self.source_frame_number = next;
        Some(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Unless asked for more, tiles are rastered on the compositor thread.
    #[test]
    fn tiles_are_rastered_on_the_compositor_thread_unless_asked() {
        assert_eq!(LayerTreeSettings::default().num_raster_threads, 1);
    }
}
