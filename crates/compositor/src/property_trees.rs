//! The compositor's property trees (cc's `TransformTree`, `ClipTree`,
//! `EffectTree` and `ScrollTree`): where each layer is in the document,
//! what clips it, what group it is drawn in, and what the compositor may
//! scroll, and where. The renderer builds them from
//! paint's (Blink's `PropertyTreeManager`).
//!
//! A transform node is paint's 2D matrix. The scroll offsets of the
//! containers that are layers are applied here rather than painted: a
//! container's scroll translation node moves its content by its
//! element's offset, so scrolling it, on either thread, changes no
//! display list.

use std::collections::HashMap;
use std::sync::Arc;

use compositor_paint::ImageFilter;
use gfx::{PointF, RRectF, RectF, SizeF, Transform};
use protocol::viz::BlendMode;

use crate::ScrollNode;
use crate::proxy_impl::InputAttribution;

/// `cc::ElementId`: the element a scroll offset belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ElementId(pub u64);

impl ElementId {
    /// The main frame's viewport, the root of cc's scroll tree, which has
    /// no node here: its offset is in the offsets only where a sticky box
    /// sticks in it.
    pub const VIEWPORT: Self = Self(u64::MAX);
}

/// Each scroll container's offset, CSS px.
pub type ScrollOffsets = HashMap<ElementId, PointF>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TransformNodeId(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ClipNodeId(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScrollNodeId(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct EffectNodeId(pub usize);

/// Why an effect is drawn into a render surface of its own (cc's
/// `RenderSurfaceReason`: those machopo has).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderSurfaceReason {
    /// A group's opacity, conditional (Blink's
    /// `UpdateConditionalRenderSurfaceReasons`): only where it controls two
    /// layers or render surfaces or more, which may overlap; over one, it
    /// is that one's opacity.
    Opacity,
    /// A rounded clip that a layer's quads, which have one of their own,
    /// can't take too (Blink's synthetic effect, `kRoundedCorner`): the
    /// effect's `clip`, which the render surface's quad is cut to.
    RoundedCorner,
    /// A clip that keeps neither the axes of what it is drawn into nor the
    /// layer's (Blink's synthetic effect, `kClipAxisAlignment`): the clip
    /// inside the effect's `clip`, drawn in the render surface, whose
    /// space is the clip's, where it is a rect.
    ClipAxisAlignment,
    /// A filter, which Viz draws on what the render surface drew (cc's
    /// `kFilter`).
    Filter,
    /// A `backdrop-filter`, which Viz applies to pixels behind the surface
    /// before compositing its foreground (cc's `kBackdropFilter`).
    BackdropFilter,
    /// What is under something in it that takes it is only what is in it
    /// (cc's `kBackdropScope`): the Backdrop Root (Filter Effects Level 2
    /// §4.1) of an active `backdrop-filter`, or the group of what has a
    /// [`EffectNode::blend_mode`].
    BackdropScope,
    /// A blend mode, which mixes what the render surface drew with what is
    /// under it (cc's `kBlendMode`).
    BlendMode,
    /// A path clip (Blink's synthetic effect, `kClipPath`): the effect's
    /// `clip`, whose bounds the render surface's quad is cut to, its paths
    /// a mask layer's, drawn last in it.
    ClipPath,
    /// A mask, a layer drawn last in it (cc's `kMask`).
    Mask,
    /// The mask of the effect around it, which has a `backdrop-filter`: Viz
    /// masks with it what that draws with what is behind it, once both are
    /// filtered (cc's `EffectNode::backdrop_mask_element_id`).
    BackdropMask,
    /// Flattens a nested 3D rendering context onto its enclosing flat leaf's
    /// 3D plane inside an outer 3D rendering context.
    Flatten3d,
}

/// `cc::EffectNode`: a group of layers drawn as one, faded by `opacity`,
/// into a render surface of its own where it needs one. Paint hands only
/// those with layers under them to the compositor (Blink decomposites the
/// others into their layers).
#[derive(Debug, Clone, PartialEq)]
pub struct EffectNode {
    pub parent: Option<EffectNodeId>,
    /// The space its render surface is in (cc's `transform_id`), scaled to
    /// the screen.
    pub transform: TransformNodeId,
    /// The clip it is in (cc's `clip_id`): this one and those around it
    /// are drawn on its render surface's quad, those inside it in the
    /// render surface (but around a layer that escapes it, as a fixed box
    /// does its scroller's: from the clip around both).
    pub clip: ClipNodeId,
    pub opacity: f32,
    /// What its render surface drew is drawn through before its opacity
    /// (cc's `filters`), in its space's CSS px.
    pub filter: Option<ImageFilter>,
    /// Filter Viz applies to pixels already drawn in the parent pass behind
    /// `backdrop_filter_bounds` (cc's `backdrop_filters`), in its space's CSS px.
    pub backdrop_filter: Option<ImageFilter>,
    /// Element border box (including `border-radius`) in `transform`'s CSS px
    /// space limiting `backdrop_filter` (cc's `backdrop_filter_bounds`).
    pub backdrop_filter_bounds: Option<RRectF>,
    /// How its render surface is put on what is under it (cc's
    /// `blend_mode`): over it, or mixed with it (`mix-blend-mode`), which it
    /// has a render surface for and is in one for.
    pub blend_mode: BlendMode,
    pub render_surface_reason: Option<RenderSurfaceReason>,
}

/// Where a layer's clips are drawn into, which they are mapped to: the
/// document (CSS px, which the root and render surfaces only moved by whole
/// pixels are), or a render surface's transform node's space (CSS px,
/// which a render surface turned or scaled is).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ClipSpace {
    Document,
    Node(TransformNodeId),
}

/// `cc::TransformNode`: a 4×4 matrix with flattening and backface-visibility
/// flags.
#[derive(Debug, Clone, PartialEq)]
pub struct TransformNode {
    pub parent: Option<TransformNodeId>,
    /// Maps this node's space into its parent's, CSS px (cc's
    /// `to_parent`). A scroll translation or a sticky box's translation
    /// only moves (paint makes no node that turns and scrolls or sticks),
    /// and moves on by its offset.
    pub matrix: Transform,
    /// Whether this node flattens its inherited 4×4 transform before
    /// pre-multiplying `matrix` (`cc::TransformNode::flattens_inherited_transform`).
    pub flattens_inherited_transform: bool,
    /// Non-zero 3D rendering context id (`transform-style: preserve-3d`),
    /// matching `paint::TransformNode::sorting_context_id` (`cc::TransformNode::sorting_context_id`).
    pub sorting_context_id: u32,
    /// Whether this node hides its content when its accumulated 4×4 transform
    /// faces away from the viewer (`backface-visibility: hidden`).
    pub backface_hidden: bool,
    /// A scroll container's scroll translation: its content also moves up
    /// and left by that element's scroll offset.
    pub scroll: Option<ElementId>,
    /// A sticky box's translation: it also moves by how far the box sticks
    /// (cc's `StickyPositionNodeData`).
    pub sticky: Option<StickyPositionConstraint>,
    /// Fixed to the main frame's viewport (`paint::TransformNode::fixed`):
    /// stays pinned to the viewport when the root viewport scrolls.
    pub fixed: bool,
    /// Its matrix is another in the next frames (cc's field of the name,
    /// `will-change: transform`'s): the layers it scales keep the tiles they
    /// have at the device's scale, drawn larger or smaller, instead of new
    /// ones each frame.
    pub will_change_transform: bool,
}

impl Default for TransformNode {
    fn default() -> Self {
        Self {
            parent: None,
            matrix: Transform::IDENTITY,
            flattens_inherited_transform: true,
            sorting_context_id: 0,
            backface_hidden: false,
            scroll: None,
            sticky: None,
            fixed: false,
            will_change_transform: false,
        }
    }
}

/// cc's `StickyPositionConstraint`, with what moves it: a sticky box's
/// rects in its scroller's content space before it scrolls, its insets,
/// and the sticky box around it whose moving moves its containing block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StickyPositionConstraint {
    /// The container whose offset moves the scrollport;
    /// [`ElementId::VIEWPORT`] for the main frame's viewport.
    pub scroller: ElementId,
    /// What it stays inside: the scrollport's content box, unscrolled.
    pub constraining_rect: RectF,
    pub sticky_box: RectF,
    /// As far as it may move.
    pub containing_block: RectF,
    /// `top`, `right`, `bottom`, `left`; `None` for `auto`.
    pub inset: [Option<f32>; 4],
    /// The sticky box's translation that moves its containing block (cc's
    /// `nearest_node_shifting_containing_block`).
    pub shifting_containing_block: Option<TransformNodeId>,
    /// Where the box is in the node's space, and the device pixels per
    /// CSS px: the box is painted snapped there, so its offset is snapped
    /// with it (Blink's `pixel_snap_offset`), as the main thread snaps it.
    pub pixel_snap_offset: PointF,
    pub device_scale_factor: f32,
}

/// `cc::ClipNode`: an axis-aligned rect, its corners maybe rounded.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipNode {
    pub parent: Option<ClipNodeId>,
    /// The space `rect` is in.
    pub transform: TransformNodeId,
    /// `None` for the root: no clip.
    pub rect: Option<RectF>,
    /// Its corners' radii (top left, top right, bottom right, bottom
    /// left), all 0 for a plain rect: a scroll container's
    /// `border-radius`, which Viz cuts the layer's quads to.
    pub radii: [SizeF; 4],
    /// A `clip-path`'s paths, in `rect` (their bounds), filled by their
    /// rules: drawn by a mask layer, in the render surface of an effect
    /// synthesized at it; here for a wheel's hit test, which they cut as
    /// the main thread's does (cc's clip nodes have none: Blink's mask
    /// layer is hit-testable, and cc asks the main thread).
    pub paths: Option<Arc<[gfx::Path]>>,
}

/// A node of cc's `ScrollTree`: a scroll container that is a layer, which
/// the compositor scrolls by its element's offset; or one that isn't, since
/// the user can't scroll it, but whose `overscroll-behavior` keeps what is
/// scrolled over it. The viewport, the root of cc's tree, is kept apart
/// (`LayerTreeHost::set_viewport_scroll_node`).
#[derive(Debug, Clone, PartialEq)]
pub struct ScrollTreeNode {
    /// The nearest container around it that has a node too, which takes
    /// what it can't; `None`: the viewport. A container between them that
    /// has none can't be scrolled by the user, or a wheel there goes to the
    /// main thread.
    pub parent: Option<ScrollNodeId>,
    pub element: ElementId,
    /// Its port and content.
    pub scroller: ScrollNode,
    /// Where a wheel picks it: its border box, in `transform`'s space (the
    /// one it is in, outside its own scroll offset), cut by the clips
    /// around it (`clip`).
    pub transform: TransformNodeId,
    pub border_box: RectF,
    /// The padding box in `transform`'s space where overlay scrollbars are
    /// positioned.
    pub container: RectF,
    pub clip: ClipNodeId,
    /// Its own overflow clip, clipping its content and overlay scrollbars.
    pub overflow_clip: ClipNodeId,
    /// The effect node owning this scroll container (for opacity / render
    /// surface ordering of its overlay scrollbars).
    pub effect: EffectNodeId,
    /// Whether this scroll container's inline direction is RTL (placing
    /// vertical overlay scrollbars on the left edge).
    pub is_rtl: bool,
    /// What the page says of its scrollbars.
    pub scrollbars: Option<Arc<gfx::ScrollbarStyle>>,
    /// The space its content is in, which its offset moves.
    pub scroll_translation: TransformNodeId,
    /// Where over its content a wheel needs the main thread, in
    /// `scroll_translation`'s space (cc's
    /// `main_thread_scroll_hit_test_region`).
    pub main_thread_scroll_hit_test_region: Arc<[RectF]>,
    /// Where over its content a wheel waits for the main thread, as a
    /// listener there may cancel it (cc's `wheel_event_region`), in the
    /// same space.
    pub wheel_event_handler_region: Arc<[RectF]>,
}

/// The trees; each node's parent comes before it.
#[derive(Debug, Clone, PartialEq)]
pub struct PropertyTrees {
    pub transform: Vec<TransformNode>,
    pub clip: Vec<ClipNode>,
    pub effect: Vec<EffectNode>,
    /// Each container a scroll translation node scrolls by its element, and
    /// each that only keeps what is scrolled over it.
    pub scroll: Vec<ScrollTreeNode>,
    /// Where a wheel needs the main thread, in the document's space,
    /// outside every container in `scroll`. Painted with the layers, so the
    /// two always commit together.
    pub main_thread_scroll_hit_test_region: Arc<[RectF]>,
    /// Where a wheel waits for the main thread's `wheel` listeners, which
    /// may cancel it, in the document's space, outside every container in
    /// `scroll`.
    pub wheel_event_handler_region: Arc<[RectF]>,
    /// Whether the page may have `wheel` listeners at all (cc's
    /// `EventListenerProperties` for the wheel): if so, the main thread
    /// gets the wheels the compositor scrolled too, to dispatch.
    pub wheel_event_listeners: bool,
    /// The two regions of what a sticky box's translation moves, in its
    /// space: they move with the box as it sticks.
    pub sticky_regions: Vec<StickyRegions>,
    /// Which frame input at a point is for, as paint has it.
    pub frame_attribution: FrameAttributionRegion,
}

/// Which frame input at a point is for (cc's `FindFrameElementIdAtPoint`
/// over its layers' frames), as paint's `frame_attribution_region` gives it:
/// the child frames, and where their canvases and what is painted after them
/// are. Empty without child frames: all of it is the main frame's.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameAttributionRegion {
    /// Each after the one it is in.
    pub frames: Arc<[AttributedFrame]>,
    /// In paint order.
    pub rects: Arc<[AttributionRect]>,
}

/// A child frame: its document, and the child frame it is in (an index in
/// the frames), `None` for the main frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttributedFrame {
    pub document: ElementId,
    pub parent: Option<usize>,
}

/// Where something of a frame is, in its space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AttributionRect {
    pub rect: RectF,
    pub space: AttributionSpace,
    /// Its place in paint order.
    pub order: u32,
    /// Its child frame (an index in the frames); `None` for the main
    /// frame's.
    pub frame: Option<usize>,
    /// A child frame's canvas under a rounded clip or a `clip-path`.
    pub masked: bool,
}

/// An [`AttributionRect`]'s space: the document's, a container's that is a
/// layer (its scroll translation's), or a sticky box's translation's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttributionSpace {
    Document,
    Scroller(ScrollNodeId),
    Sticky(TransformNodeId),
}

/// The regions in a sticky box's translation's space.
#[derive(Debug, Clone, PartialEq)]
pub struct StickyRegions {
    pub transform: TransformNodeId,
    pub main_thread_scroll_hit_test_region: Arc<[RectF]>,
    pub wheel_event_handler_region: Arc<[RectF]>,
}

/// How a layer's clips are drawn into what it is drawn into: what cc draws
/// without a render surface (Blink's `PropertyTreeManager` synthesizes an
/// effect with one, `kClipAxisAlignment` or `kRoundedCorner`, for the
/// rest).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct DrawClips {
    /// What the clips that keep the axes of what it is drawn into leave,
    /// in its [`ClipSpace`]: Viz's scissor (cc's `clip_rect`), once in its
    /// pixels.
    pub(crate) rect: Option<RectF>,
    /// What those that don't, but keep them with the layer, leave, in the
    /// layer's space (CSS px, from its origin): its quads are cut to it,
    /// which cc has no need of (it draws such a clip into a render
    /// surface of its own axes).
    pub(crate) in_layer: Option<RectF>,
    /// The rounded one, in the [`ClipSpace`]: paint makes only layers
    /// under one at most that keeps its axes (Viz's fast rounded corners;
    /// a synthesized effect has another), so there is one at most (the
    /// innermost, if not).
    pub(crate) rounded: Option<RRectF>,
}

/// What a wheel at a point is for (cc's `ScrollTree` hit test, with
/// `InputHandler`'s main thread hit test).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScrollHitTest {
    /// The main thread picks the scroller; `blocking` if a `wheel`
    /// listener may cancel the scrolling first (the wheel event handler
    /// region).
    MainThread { blocking: bool },
    /// The innermost container that is a layer there, then those around
    /// it; `None`: only the viewport.
    Scroll(Option<ScrollNodeId>),
}

impl Default for PropertyTrees {
    /// Just the roots: the document, unclipped.
    fn default() -> Self {
        Self {
            transform: vec![TransformNode::default()],
            clip: vec![ClipNode {
                parent: None,
                transform: TransformNodeId(0),
                rect: None,
                radii: Default::default(),
                paths: None,
            }],
            effect: vec![EffectNode {
                parent: None,
                transform: TransformNodeId(0),
                clip: ClipNodeId(0),
                opacity: 1.0,
                filter: None,
                backdrop_filter: None,
                backdrop_filter_bounds: None,
                blend_mode: BlendMode::SrcOver,
                render_surface_reason: None,
            }],
            scroll: Vec::new(),
            main_thread_scroll_hit_test_region: Arc::from([]),
            wheel_event_handler_region: Arc::from([]),
            wheel_event_listeners: false,
            sticky_regions: Vec::new(),
            frame_attribution: FrameAttributionRegion::default(),
        }
    }
}

impl PropertyTrees {
    /// Whether `node` or any ancestor transform node is fixed to the main
    /// frame's viewport.
    pub(crate) fn is_fixed(&self, mut node: TransformNodeId) -> bool {
        loop {
            let n = &self.transform[node.0];
            if n.fixed {
                return true;
            }
            match n.parent {
                Some(parent) => node = parent,
                None => return false,
            }
        }
    }

    /// Whether the matrix of `node`, or of one around it, is to change (cc's
    /// `node_or_ancestors_will_change_transform`).
    pub(crate) fn will_change_transform(&self, node: TransformNodeId) -> bool {
        let mut at = self.transform.get(node.0);
        while let Some(node) = at {
            if node.will_change_transform {
                return true;
            }
            at = node.parent.and_then(|id| self.transform.get(id.0));
        }
        false
    }

    /// Whether what moves `space` moves `node` with it: it is that node, or
    /// one around it.
    pub(crate) fn moves_with(&self, node: TransformNodeId, space: TransformNodeId) -> bool {
        let mut at = Some(node);
        while let Some(id) = at {
            if id == space {
                return true;
            }
            at = self.transform.get(id.0).and_then(|node| node.parent);
        }
        false
    }

    /// Whether `effect` and every ancestor effect along its chain have
    /// non-zero opacity (drawn on screen).
    pub(crate) fn is_effect_drawn(&self, mut effect: EffectNodeId) -> bool {
        while let Some(node) = self.effect.get(effect.0) {
            if node.opacity <= 0.0 || !node.opacity.is_finite() {
                return false;
            }
            match node.parent {
                Some(parent) => effect = parent,
                None => return true,
            }
        }
        false
    }

    /// What maps `node`'s space into the document's, CSS px, each
    /// container scrolled by its offset in `offsets` and each sticky box
    /// stuck (cc's `TransformTree::ToScreen`, before the device scale):
    /// those drawn. Honors each node's `flattens_inherited_transform` and
    /// anchors flattened descendants onto their enclosing flat leaf's 3D
    /// plane when inside an outer 3D rendering context (matching
    /// Advances `(to, anchor)` across one transform node `n` with `local`
    /// matrix, matching `paint::PropertyTrees::resolve_transforms`.
    fn step_transform(
        to: &mut Transform,
        anchor: &mut Option<(Transform, Transform)>,
        local: Transform,
        flatten: bool,
        sorting_context_id: u32,
        parent_ctx: u32,
    ) {
        if flatten {
            if sorting_context_id != 0 && sorting_context_id == parent_ctx {
                let base = *to;
                *to = base.then(&local.flatten());
                *anchor = Some((base, local));
            } else {
                *to = to.flatten().then(&local);
                *anchor = None;
            }
        } else if let Some((base, in_plane)) = *anchor {
            if sorting_context_id != 0 && sorting_context_id != parent_ctx {
                *to = base.flatten().then(&in_plane).then(&local);
                *anchor = None;
            } else {
                let combined = in_plane.then(&local);
                *to = base.then(&combined.flatten());
                *anchor = Some((base, combined));
            }
        } else {
            *to = to.then(&local);
        }
    }

    /// `paint::PropertyTrees::to_root`).
    pub(crate) fn to_document(
        &self,
        mut node: TransformNodeId,
        offsets: &ScrollOffsets,
    ) -> Transform {
        let mut chain = Vec::new();
        loop {
            chain.push(node);
            match self.transform[node.0].parent {
                Some(parent) => node = parent,
                None => break,
            }
        }
        let mut to = Transform::IDENTITY;
        let mut anchor: Option<(Transform, Transform)> = None;
        for id in chain.into_iter().rev() {
            let n = &self.transform[id.0];
            let local = self.local_matrix(id, offsets);
            let parent_ctx = n
                .parent
                .map_or(0, |p| self.transform[p.0].sorting_context_id);
            Self::step_transform(
                &mut to,
                &mut anchor,
                local,
                n.parent.is_some() && n.flattens_inherited_transform,
                n.sorting_context_id,
                parent_ctx,
            );
        }
        to
    }

    /// Whether `node` or any ancestor has a non-invertible 4×4 transform
    /// (e.g. `scale(0)`, `scaleZ(0)`), which hides the subtree per CSS
    /// Transforms 1 §5 & 2 §2 even when a descendant flattens.
    pub(crate) fn is_singular(&self, mut node: TransformNodeId, offsets: &ScrollOffsets) -> bool {
        let mut chain = Vec::new();
        loop {
            chain.push(node);
            match self.transform[node.0].parent {
                Some(parent) => node = parent,
                None => break,
            }
        }
        let mut to = Transform::IDENTITY;
        let mut anchor: Option<(Transform, Transform)> = None;
        for id in chain.into_iter().rev() {
            let n = &self.transform[id.0];
            let local = self.local_matrix(id, offsets);
            if !local.is_invertible() {
                return true;
            }
            let parent_ctx = n
                .parent
                .map_or(0, |p| self.transform[p.0].sorting_context_id);
            Self::step_transform(
                &mut to,
                &mut anchor,
                local,
                n.parent.is_some() && n.flattens_inherited_transform,
                n.sorting_context_id,
                parent_ctx,
            );
            if !to.is_invertible() {
                return true;
            }
        }
        false
    }

    /// Whether `node` or any ancestor along its chain has
    /// `backface-visibility: hidden` while facing away from the viewer.
    ///
    /// For a node inside the flattened subtree of a flat leaf in an outer 3D
    /// context, only transforms within its own flattened rendering context
    /// affect its `backface-visibility` (CSS Transforms 2 §4.3).
    pub(crate) fn is_backface_culled(
        &self,
        mut node: TransformNodeId,
        offsets: &ScrollOffsets,
    ) -> bool {
        let mut chain = Vec::new();
        loop {
            chain.push(node);
            match self.transform[node.0].parent {
                Some(parent) => node = parent,
                None => break,
            }
        }
        let mut to = Transform::IDENTITY;
        let mut anchor: Option<(Transform, Transform)> = None;
        for id in chain.into_iter().rev() {
            let n = &self.transform[id.0];
            let local = self.local_matrix(id, offsets);
            let parent_ctx = n
                .parent
                .map_or(0, |p| self.transform[p.0].sorting_context_id);
            Self::step_transform(
                &mut to,
                &mut anchor,
                local,
                n.parent.is_some() && n.flattens_inherited_transform,
                n.sorting_context_id,
                parent_ctx,
            );
            let backface_matrix = anchor.map_or(to, |(_, in_plane)| in_plane);
            if n.backface_hidden && backface_matrix.is_back_face_visible() {
                return true;
            }
        }
        false
    }

    /// What maps `node`'s space into `ancestor`'s, if that is `node` or
    /// one around it, the containers at `offsets`: the nodes' matrices up
    /// to it multiplied, no inverse taken, so what keeps the axes keeps
    /// them exactly (cc's `TransformTree::CombineTransformsBetween`; paint's
    /// `PropertyTrees::to_ancestor`, which tells whether a clip around a
    /// layer keeps its axes the same way).
    pub(crate) fn to_ancestor(
        &self,
        mut node: TransformNodeId,
        ancestor: TransformNodeId,
        offsets: &ScrollOffsets,
    ) -> Option<Transform> {
        let mut chain = Vec::new();
        while node != ancestor {
            chain.push(node);
            node = self.transform[node.0].parent?;
        }
        let mut to = Transform::IDENTITY;
        let mut anchor: Option<(Transform, Transform)> = None;
        for id in chain.into_iter().rev() {
            let n = &self.transform[id.0];
            let local = self.local_matrix(id, offsets);
            let parent_ctx = n
                .parent
                .map_or(0, |p| self.transform[p.0].sorting_context_id);
            Self::step_transform(
                &mut to,
                &mut anchor,
                local,
                n.flattens_inherited_transform,
                n.sorting_context_id,
                parent_ctx,
            );
        }
        Some(to)
    }

    /// This node's own local matrix in its parent's space: its matrix,
    /// then its scroll offset and how far its sticky box sticks.
    fn local_matrix(&self, node: TransformNodeId, offsets: &ScrollOffsets) -> Transform {
        let n = &self.transform[node.0];
        let mut m = n.matrix;
        if let Some(scroll) = n.scroll.and_then(|element| offsets.get(&element)) {
            m = Transform::translate(f64::from(-scroll.x), f64::from(-scroll.y)).then(&m);
        }
        if let Some(sticky) = &n.sticky {
            let by = sticky.snapped(self.sticky_offset(node, offsets));
            m = Transform::translate(f64::from(by.x), f64::from(by.y)).then(&m);
        }
        m
    }

    /// Where `at` (the document's space, CSS px) is in `node`'s space, the
    /// containers at `offsets` (cc's `PointHitsRect` projecting a ray onto
    /// the layer's `z = 0` plane); `None` where edge-on or behind the camera.
    /// What is fixed to the viewport starts from its top left, wherever the
    /// document is scrolled to ([`ElementId::VIEWPORT`]'s offset).
    pub(crate) fn point_in(
        &self,
        node: TransformNodeId,
        mut at: PointF,
        offsets: &ScrollOffsets,
    ) -> Option<PointF> {
        if let Some(scrolled) = offsets.get(&ElementId::VIEWPORT)
            && self.is_fixed(node)
        {
            at = PointF::new(at.x - scrolled.x, at.y - scrolled.y);
        }
        self.to_document(node, offsets).project_point_2d(at)
    }

    /// Whether `at` (the document's space) is inside `clip` and the clips
    /// around it, each in its own space: their rects, and a path clip's
    /// paths, as the main thread's hit test has them (a rounded clip's
    /// curves aren't looked at).
    pub(crate) fn clips_contain(
        &self,
        mut clip: ClipNodeId,
        at: PointF,
        offsets: &ScrollOffsets,
    ) -> bool {
        loop {
            let node = &self.clip[clip.0];
            if let Some(rect) = node.rect {
                // In the rect, and in a path's paths (a mask layer cuts
                // what is under them to them).
                let inside = self
                    .point_in(node.transform, at, offsets)
                    .is_some_and(|at| {
                        rect.contains(at)
                            && node.paths.as_ref().is_none_or(|paths| {
                                paths.iter().any(|path| path.contains(at, path.fill_rule()))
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

    /// Where `at` (the document's space) is in `node`'s content, if it is
    /// where a wheel picks it: in its border box, inside the clips around
    /// it.
    fn picked(&self, node: &ScrollTreeNode, at: PointF, offsets: &ScrollOffsets) -> Option<PointF> {
        if self.is_backface_culled(node.transform, offsets)
            || self.is_singular(node.transform, offsets)
        {
            return None;
        }
        let in_box = self
            .point_in(node.transform, at, offsets)
            .is_some_and(|at| node.border_box.contains(at));
        if !in_box || !self.clips_contain(node.clip, at, offsets) {
            return None;
        }
        self.point_in(node.scroll_translation, at, offsets)
    }

    /// How far the sticky box of translation `node` moves with the
    /// scrollers at `offsets`, unsnapped (cc's `StickyPositionOffset`, the
    /// main thread's `ComputeStickyOffset`): into its scrollport by its
    /// insets, no further than its containing block, after the sticky box
    /// around that moved.
    pub fn sticky_offset(&self, node: TransformNodeId, offsets: &ScrollOffsets) -> PointF {
        let Some(c) = &self.transform[node.0].sticky else {
            return PointF::new(0.0, 0.0);
        };
        let ancestor = c
            .shifting_containing_block
            .map_or(PointF::new(0.0, 0.0), |n| {
                self.total_sticky_offset(n, offsets)
            });
        let scrolled = offsets.get(&c.scroller).copied().unwrap_or_default();
        let sticky_box = c.sticky_box.offset(ancestor.x, ancestor.y);
        let containing = c.containing_block.offset(ancestor.x, ancestor.y);
        let content = c.constraining_rect.offset(scrolled.x, scrolled.y);
        let [top, right, bottom, left] = c.inset;
        PointF::new(
            sticky_axis_offset(
                (sticky_box.x, sticky_box.right()),
                (containing.x, containing.right()),
                (content.x, content.right()),
                left,
                right,
            ),
            sticky_axis_offset(
                (sticky_box.y, sticky_box.bottom()),
                (containing.y, containing.bottom()),
                (content.y, content.bottom()),
                top,
                bottom,
            ),
        )
    }

    /// The sticky box of `node`'s offset with those of the sticky boxes
    /// moving its containing block (cc's
    /// `total_containing_block_sticky_offset`).
    fn total_sticky_offset(&self, node: TransformNodeId, offsets: &ScrollOffsets) -> PointF {
        let own = self.sticky_offset(node, offsets);
        let around = self.transform[node.0]
            .sticky
            .and_then(|c| c.shifting_containing_block)
            .map_or(PointF::new(0.0, 0.0), |n| {
                self.total_sticky_offset(n, offsets)
            });
        PointF::new(own.x + around.x, own.y + around.y)
    }

    /// What a wheel at `at` (the document's space, CSS px) is for, the
    /// containers at `offsets`: the main thread, if a region says so, else
    /// the innermost container whose border box, cut by its clips, is
    /// there. Those that are layers don't overlap but where one is in
    /// another, or a region covers the overlap.
    pub(crate) fn scroll_hit_test(
        &self,
        at: PointF,
        offsets: &ScrollOffsets,
        ignore_wheel_handlers: bool,
    ) -> ScrollHitTest {
        let in_region = |region: &[RectF], at: PointF| region.iter().any(|rect| rect.contains(at));
        let mut main_thread = in_region(&self.main_thread_scroll_hit_test_region, at);
        let mut blocking =
            !ignore_wheel_handlers && in_region(&self.wheel_event_handler_region, at);
        let mut innermost = None;
        for (index, node) in self.scroll.iter().enumerate() {
            let Some(inside) = self.picked(node, at, offsets) else {
                continue;
            };
            main_thread |= in_region(&node.main_thread_scroll_hit_test_region, inside);
            if !ignore_wheel_handlers {
                blocking |= in_region(&node.wheel_event_handler_region, inside);
            }
            // Parents come first: the last is the innermost.
            innermost = Some(ScrollNodeId(index));
        }
        for sticky in &self.sticky_regions {
            if self.is_backface_culled(sticky.transform, offsets)
                || self.is_singular(sticky.transform, offsets)
            {
                continue;
            }
            let Some(inside) = self.point_in(sticky.transform, at, offsets) else {
                continue;
            };
            main_thread |= in_region(&sticky.main_thread_scroll_hit_test_region, inside);
            if !ignore_wheel_handlers {
                blocking |= in_region(&sticky.wheel_event_handler_region, inside);
            }
        }
        if main_thread || blocking {
            return ScrollHitTest::MainThread { blocking };
        }
        ScrollHitTest::Scroll(innermost)
    }

    /// Which frame input at `at` (the document's space, CSS px) is for, the
    /// containers at `offsets` (cc's `FindClosestMatchingLayerForAttribution`
    /// over the attribution's rects): the frame of the rect there painted
    /// last; none can be told if another rect there is of a frame that
    /// isn't that one or one around it, or that one is a child frame's
    /// masked canvas. The main frame's where there is no rect. A rect in a
    /// container's space counts only where the container is picked, as for
    /// a wheel.
    pub(crate) fn frame_attribution(
        &self,
        at: PointF,
        offsets: &ScrollOffsets,
    ) -> InputAttribution {
        let attribution = &self.frame_attribution;
        if attribution.rects.is_empty() {
            return InputAttribution::TargetedFrame(None);
        }
        let inside = |space: AttributionSpace| -> Option<PointF> {
            match space {
                AttributionSpace::Document => Some(at),
                AttributionSpace::Scroller(id) => self.picked(&self.scroll[id.0], at, offsets),
                AttributionSpace::Sticky(transform) => (!self
                    .is_backface_culled(transform, offsets)
                    && !self.is_singular(transform, offsets))
                .then(|| self.point_in(transform, at, offsets))
                .flatten(),
            }
        };
        let hits: Vec<&AttributionRect> = attribution
            .rects
            .iter()
            .filter(|r| inside(r.space).is_some_and(|point| r.rect.contains(point)))
            .collect();
        let Some(top) = hits.iter().max_by_key(|r| r.order) else {
            return InputAttribution::TargetedFrame(None);
        };
        if top.masked {
            return InputAttribution::Unknown;
        }
        // The top one's frame and those around it.
        let mut path = vec![top.frame];
        while let Some(Some(frame)) = path.last().copied() {
            path.push(attribution.frames[frame].parent);
        }
        if hits.iter().any(|r| !path.contains(&r.frame)) {
            return InputAttribution::Unknown;
        }
        InputAttribution::TargetedFrame(top.frame.map(|f| attribution.frames[f].document))
    }

    /// How `clip` and the clips around it, up to `stop` (not with it), are
    /// drawn for a layer whose space `layer` maps into the document's (CSS
    /// px, its origin at `origin`), into what is mapped from `space`, the
    /// containers at `offsets`. One that neither keeps the axes of `space`
    /// nor the layer's, or a rounded one that doesn't keep `space`'s, isn't
    /// one paint leaves to the layer (it synthesizes an effect drawn in a
    /// render surface of the clip's own): a debug build stops, and else it
    /// is drawn as its bounds or not rounded.
    pub(crate) fn draw_clips(
        &self,
        clip: ClipNodeId,
        stop: ClipNodeId,
        layer: TransformNodeId,
        origin: PointF,
        space: ClipSpace,
        offsets: &ScrollOffsets,
    ) -> DrawClips {
        self.draw_clips_inner(clip, stop, layer, origin, space, offsets, true)
    }

    /// Like [`Self::draw_clips`], without asserting that every clip along the
    /// chain keeps `space`'s axes (used for compositor-synthesized overlay
    /// scrollbars whose scroll container may have no painted layers to trigger
    /// a synthesized `AxisAlignment` render surface).
    pub(crate) fn draw_clips_relaxed(
        &self,
        clip: ClipNodeId,
        stop: ClipNodeId,
        layer: TransformNodeId,
        origin: PointF,
        space: ClipSpace,
        offsets: &ScrollOffsets,
    ) -> DrawClips {
        self.draw_clips_inner(clip, stop, layer, origin, space, offsets, false)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "shared clip chain walker for layer and overlay scrollbar draws"
    )]
    fn draw_clips_inner(
        &self,
        mut clip: ClipNodeId,
        stop: ClipNodeId,
        layer: TransformNodeId,
        origin: PointF,
        space: ClipSpace,
        offsets: &ScrollOffsets,
        strict: bool,
    ) -> DrawClips {
        let mut out = DrawClips::default();
        let add = |to: &mut Option<RectF>, rect: RectF| {
            *to = Some(to.map_or(rect, |o| o.intersect(&rect)));
        };
        while clip != stop {
            let node = &self.clip[clip.0];
            if let Some(rect) = node.rect {
                let mut to_space = self.to_space(node.transform, space, offsets);
                if space == ClipSpace::Document
                    && self.is_fixed(node.transform)
                    && let Some(&viewport) = offsets.get(&ElementId::VIEWPORT)
                {
                    to_space = Transform::translate(f64::from(viewport.x), f64::from(viewport.y))
                        .then(&to_space);
                }
                // Only moved, as most are: moved exactly, its size kept.
                let moved = to_space.as_translation();
                let in_space = || match moved {
                    Some(at) => rect.offset(at.x, at.y),
                    None => to_space.map_rect(rect),
                };
                if to_space.preserves_2d_axis_alignment() {
                    add(&mut out.rect, in_space());
                } else if let Some(in_layer) = self
                    .to_ancestor(layer, node.transform, offsets)
                    .filter(Transform::preserves_2d_axis_alignment)
                    .and_then(|to_clip| {
                        to_clip
                            .then(&Transform::translate(
                                f64::from(origin.x),
                                f64::from(origin.y),
                            ))
                            .inverse_2d_projection()
                    })
                {
                    add(&mut out.in_layer, in_layer.map_rect(rect));
                } else {
                    debug_assert!(!strict, "a layer under a clip that keeps no axes: {node:?}");
                    add(&mut out.rect, in_space());
                }
                let rrect = RRectF {
                    rect,
                    radii: node.radii,
                };
                if out.rounded.is_none() && !rrect.is_rect() {
                    out.rounded = match moved {
                        Some(at) => Some(rrect.offset(at.x, at.y)),
                        None => rrect.map(&to_space),
                    };
                    debug_assert!(
                        !strict || out.rounded.is_some(),
                        "a rounded clip turned: {node:?}"
                    );
                }
            }
            match node.parent {
                Some(parent) => clip = parent,
                None => break,
            }
        }
        out
    }

    /// What maps `node`'s space into `space` (CSS px), the containers at
    /// `offsets`: up to the space's node if it is one around `node` (no
    /// inverse taken, so what keeps the axes keeps them exactly), else
    /// through the document.
    pub(crate) fn to_space(
        &self,
        node: TransformNodeId,
        space: ClipSpace,
        offsets: &ScrollOffsets,
    ) -> Transform {
        match space {
            ClipSpace::Document => self.to_document(node, offsets),
            ClipSpace::Node(target) => {
                self.to_ancestor(node, target, offsets).unwrap_or_else(|| {
                    let target_doc = self.to_document(target, offsets);
                    let from_target = target_doc
                        .inverse()
                        .or_else(|| target_doc.inverse_2d_projection());
                    let to_document = self.to_document(node, offsets);
                    from_target.map_or(Transform::IDENTITY, |from| from.then(&to_document))
                })
            }
        }
    }

    /// The innermost clip around both `a` and `b` (either, if it is around
    /// the other).
    pub(crate) fn common_clip(&self, a: ClipNodeId, b: ClipNodeId) -> ClipNodeId {
        let mut around_a = std::collections::HashSet::new();
        let mut at = Some(a);
        while let Some(clip) = at {
            around_a.insert(clip);
            at = self.clip[clip.0].parent;
        }
        let mut at = b;
        loop {
            if around_a.contains(&at) {
                return at;
            }
            match self.clip[at.0].parent {
                Some(parent) => at = parent,
                None => return at,
            }
        }
    }
}

impl StickyPositionConstraint {
    /// `by`, snapped with the box's position: the two land on the device
    /// pixel the main thread paints the box at.
    fn snapped(&self, by: PointF) -> PointF {
        let scale = self.device_scale_factor;
        let snap = |v: f32| (v * scale).round() / scale;
        let at = self.pixel_snap_offset;
        PointF::new(
            snap(at.x + by.x) - snap(at.x),
            snap(at.y + by.y) - snap(at.y),
        )
    }
}

/// One axis of cc's `StickyPositionOffset`: the box's, its containing
/// block's and the scrollport's start and end; the end inset first, then
/// the start one, which wins.
fn sticky_axis_offset(
    sticky_box: (f32, f32),
    containing: (f32, f32),
    content: (f32, f32),
    min: Option<f32>,
    max: Option<f32>,
) -> f32 {
    let mut delta = 0.0;
    if let Some(max) = max {
        let wanted = (content.1 - max - sticky_box.1).min(0.0);
        let available = (containing.0 - sticky_box.0).min(0.0);
        delta += wanted.max(available);
    }
    if let Some(min) = min {
        let wanted = (content.0 + min - sticky_box.0).max(0.0);
        let available = (containing.1 - sticky_box.1).max(0.0);
        delta += wanted.min(available);
    }
    delta
}

#[cfg(test)]
mod tests {
    use super::*;

    impl PropertyTrees {
        /// Where `node`'s origin is in the document.
        fn position(&self, node: TransformNodeId, offsets: &ScrollOffsets) -> PointF {
            self.to_document(node, offsets)
                .map_point_2d(PointF::new(0.0, 0.0))
                .expect("finite 2D test point")
        }
    }

    /// A container at (10, 20) whose content is its element 7's, clipped to
    /// its 100x50 padding box at (12, 22) in its space.
    fn container() -> PropertyTrees {
        let mut trees = PropertyTrees::default();
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: Transform::translate(10.0, 20.0),
            scroll: None,
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(1)),
            matrix: Transform::IDENTITY,
            scroll: Some(ElementId(7)),
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        trees.clip.push(ClipNode {
            parent: Some(ClipNodeId(0)),
            transform: TransformNodeId(1),
            rect: Some(RectF::new(2.0, 2.0, 100.0, 50.0)),
            radii: Default::default(),
            paths: None,
        });
        trees
    }

    #[test]
    fn a_scroll_translation_moves_by_its_elements_offset() {
        let trees = container();
        let mut offsets = ScrollOffsets::default();
        assert_eq!(
            trees.position(TransformNodeId(2), &offsets),
            PointF::new(10.0, 20.0)
        );
        offsets.insert(ElementId(7), PointF::new(0.0, 30.5));
        assert_eq!(
            trees.position(TransformNodeId(2), &offsets),
            PointF::new(10.0, -10.5)
        );
        assert_eq!(
            trees.position(TransformNodeId(1), &offsets),
            PointF::new(10.0, 20.0),
            "the container itself doesn't move"
        );
    }

    /// `container()` as a container that is a layer: its border box is
    /// its padding box grown by 2px, at (10, 20) in the root's space, under
    /// a clip of the root's from y 0 to 50.
    fn picked() -> PropertyTrees {
        let mut trees = container();
        trees.clip.push(ClipNode {
            parent: Some(ClipNodeId(0)),
            transform: TransformNodeId(0),
            rect: Some(RectF::new(0.0, 0.0, 500.0, 50.0)),
            radii: Default::default(),
            paths: None,
        });
        trees.scroll.push(ScrollTreeNode {
            parent: None,
            element: ElementId(7),
            scroller: ScrollNode {
                container_bounds: gfx::SizeF::new(100.0, 50.0),
                bounds: gfx::SizeF::new(100.0, 300.0),
                user_scrollable_horizontal: true,
                user_scrollable_vertical: true,
                overscroll_behavior: crate::OverscrollBehavior::AUTO,
            },
            transform: TransformNodeId(1),
            border_box: RectF::new(0.0, 0.0, 104.0, 54.0),
            container: RectF::new(2.0, 2.0, 100.0, 50.0),
            clip: ClipNodeId(2),
            overflow_clip: ClipNodeId(2),
            effect: EffectNodeId::default(),
            is_rtl: false,
            scrollbars: None,
            scroll_translation: TransformNodeId(2),
            main_thread_scroll_hit_test_region: Arc::from([]),
            wheel_event_handler_region: Arc::from([]),
        });
        trees
    }

    fn hit(trees: &PropertyTrees, x: f32, y: f32, offsets: &ScrollOffsets) -> ScrollHitTest {
        trees.scroll_hit_test(PointF::new(x, y), offsets, false)
    }

    const CONTAINER: ScrollHitTest = ScrollHitTest::Scroll(Some(ScrollNodeId(0)));
    const VIEWPORT: ScrollHitTest = ScrollHitTest::Scroll(None);

    /// A container fixed to the viewport is picked where it shows, wherever
    /// the document is scrolled to, as are the clip and the region that
    /// move with it.
    #[test]
    fn a_wheel_picks_a_fixed_container_where_it_shows() {
        let mut trees = picked();
        trees.transform[1].fixed = true;
        // Its space is at (10, 20) in the viewport: what shows of it, its
        // top 30px.
        trees.clip[2].transform = TransformNodeId(1);
        trees.clip[2].rect = Some(RectF::new(0.0, 0.0, 104.0, 30.0));
        trees.scroll[0].main_thread_scroll_hit_test_region =
            Arc::from([RectF::new(0.0, 0.0, 20.0, 200.0)]);
        for (x, y) in [(0.0, 0.0), (40.0, 300.0)] {
            let scroll = scrolled(ElementId::VIEWPORT, x, y);
            let at = |px: f32, py: f32| hit(&trees, x + px, y + py, &scroll);
            assert_eq!(at(60.0, 30.0), CONTAINER, "{y}");
            assert_eq!(at(60.0, 49.0), CONTAINER, "{y}");
            assert_eq!(at(60.0, 51.0), VIEWPORT, "{y}: clipped away");
            assert_eq!(at(60.0, 19.0), VIEWPORT, "{y}: above it");
            let region = ScrollHitTest::MainThread { blocking: false };
            assert_eq!(at(20.0, 30.0), region, "{y}");
        }
        // Where it was in the document before that scrolled.
        let scroll = scrolled(ElementId::VIEWPORT, 0.0, 300.0);
        assert_eq!(hit(&trees, 60.0, 30.0, &scroll), VIEWPORT);
    }

    /// A path clip around a container cuts where a wheel picks it to its
    /// paths, as the main thread's hit test has them (a mask layer draws
    /// them): in their bounds but outside them, a wheel is the viewport's.
    #[test]
    fn a_wheel_picks_a_container_inside_a_path_clips_paths() {
        let mut trees = picked();
        // A triangle over the root's top left, 0..100 both ways: its
        // bounds take in the container (at 10, 20, 104 x 54 under the
        // clip to y 50).
        trees.clip[2].rect = Some(RectF::new(0.0, 0.0, 100.0, 100.0));
        trees.clip[2].paths = Some(Arc::from([gfx::Path::polygons([[
            PointF::new(0.0, 0.0),
            PointF::new(100.0, 0.0),
            PointF::new(0.0, 100.0),
        ]])]));
        let none = ScrollOffsets::default();
        assert_eq!(hit(&trees, 20.0, 30.0, &none), CONTAINER);
        assert_eq!(hit(&trees, 90.0, 40.0, &none), VIEWPORT);
        trees.clip[2].paths = None;
        assert_eq!(hit(&trees, 90.0, 40.0, &none), CONTAINER);
    }

    #[test]
    fn a_wheel_picks_a_container_by_its_border_box_cut_by_its_clips() {
        let trees = picked();
        let none = ScrollOffsets::default();
        assert_eq!(hit(&trees, 10.0, 20.0, &none), CONTAINER, "its border");
        assert_eq!(hit(&trees, 113.0, 49.0, &none), CONTAINER);
        assert_eq!(hit(&trees, 114.0, 30.0, &none), VIEWPORT, "beside it");
        assert_eq!(hit(&trees, 9.0, 30.0, &none), VIEWPORT);
        assert_eq!(hit(&trees, 50.0, 50.0, &none), VIEWPORT, "clipped away");
        // Its own offset doesn't move it.
        let scrolled: ScrollOffsets = [(ElementId(7), PointF::new(0.0, 100.0))].into();
        assert_eq!(hit(&trees, 10.0, 20.0, &scrolled), CONTAINER);
    }

    #[test]
    fn the_regions_send_a_wheel_to_the_main_thread() {
        let mut trees = picked();
        trees.main_thread_scroll_hit_test_region = Arc::from([RectF::new(0.0, 40.0, 20.0, 5.0)]);
        // A container that isn't a layer, in this one's content at y 100.
        trees.scroll[0].main_thread_scroll_hit_test_region =
            Arc::from([RectF::new(0.0, 100.0, 50.0, 10.0)]);
        let none = ScrollOffsets::default();
        assert_eq!(
            hit(&trees, 12.0, 42.0, &none),
            ScrollHitTest::MainThread { blocking: false }
        );
        assert_eq!(hit(&trees, 12.0, 30.0, &none), CONTAINER);
        // The one in the content comes into view as this one scrolls:
        // y 100 in it is at 120 unscrolled, 30 scrolled by 90.
        let scrolled: ScrollOffsets = [(ElementId(7), PointF::new(0.0, 90.0))].into();
        assert_eq!(
            hit(&trees, 30.0, 30.0, &scrolled),
            ScrollHitTest::MainThread { blocking: false }
        );
        assert_eq!(hit(&trees, 30.0, 45.0, &scrolled), CONTAINER);
        assert_eq!(hit(&trees, 70.0, 30.0, &scrolled), CONTAINER);
        // Only where this one shows it: not below the clip, where it is
        // unscrolled.
        trees.scroll[0].main_thread_scroll_hit_test_region =
            Arc::from([RectF::new(0.0, 0.0, 50.0, 300.0)]);
        assert_eq!(hit(&trees, 30.0, 60.0, &none), VIEWPORT);
    }

    /// The wheel event handler regions send a wheel to the main thread too,
    /// blocking (a listener may cancel it): the document's, and one in the
    /// container's content, which moves with it. Over both regions, it is
    /// blocking.
    #[test]
    fn the_wheel_event_handler_regions_send_a_wheel_to_the_main_thread_blocking() {
        let mut trees = picked();
        trees.wheel_event_handler_region = Arc::from([RectF::new(0.0, 40.0, 20.0, 5.0)]);
        trees.scroll[0].wheel_event_handler_region =
            Arc::from([RectF::new(0.0, 100.0, 50.0, 10.0)]);
        let none = ScrollOffsets::default();
        let blocking = ScrollHitTest::MainThread { blocking: true };
        assert_eq!(hit(&trees, 12.0, 42.0, &none), blocking);
        assert_eq!(hit(&trees, 12.0, 30.0, &none), CONTAINER);
        let scrolled: ScrollOffsets = [(ElementId(7), PointF::new(0.0, 90.0))].into();
        assert_eq!(hit(&trees, 30.0, 30.0, &scrolled), blocking);
        assert_eq!(hit(&trees, 30.0, 45.0, &scrolled), CONTAINER);
        trees.main_thread_scroll_hit_test_region = Arc::from([RectF::new(0.0, 40.0, 20.0, 5.0)]);
        assert_eq!(hit(&trees, 12.0, 42.0, &none), blocking);
    }

    #[test]
    fn a_wheel_picks_the_innermost_container_where_it_is_now() {
        let mut trees = picked();
        // Another at y 100 in the first one's content, 100x40.
        trees.scroll.push(ScrollTreeNode {
            parent: Some(ScrollNodeId(0)),
            element: ElementId(8),
            transform: TransformNodeId(2),
            border_box: RectF::new(0.0, 100.0, 100.0, 40.0),
            clip: ClipNodeId(1),
            scroll_translation: TransformNodeId(2),
            ..trees.scroll[0].clone()
        });
        let inner = ScrollHitTest::Scroll(Some(ScrollNodeId(1)));
        let none = ScrollOffsets::default();
        assert_eq!(hit(&trees, 30.0, 30.0, &none), CONTAINER);
        let scrolled: ScrollOffsets = [(ElementId(7), PointF::new(0.0, 90.0))].into();
        assert_eq!(hit(&trees, 30.0, 30.0, &scrolled), inner);
        assert_eq!(hit(&trees, 30.0, 25.0, &scrolled), CONTAINER, "above it");
    }

    #[test]
    fn a_clip_is_where_its_space_is_and_doesnt_scroll() {
        let trees = container();
        let offsets: ScrollOffsets = [(ElementId(7), PointF::new(0.0, 30.0))].into();
        let clip = |id| {
            trees
                .draw_clips(
                    id,
                    ClipNodeId(0),
                    TransformNodeId(0),
                    PointF::default(),
                    ClipSpace::Document,
                    &offsets,
                )
                .rect
        };
        assert_eq!(clip(ClipNodeId(0)), None);
        assert_eq!(
            clip(ClipNodeId(1)),
            Some(RectF::new(12.0, 22.0, 100.0, 50.0))
        );
    }

    /// `trees` with a sticky box's translation under `parent`: laid out
    /// at `sticky_box` in a 100x100 scrollport of `scroller`, in
    /// `containing_block`, with `inset`.
    fn add_sticky(
        trees: &mut PropertyTrees,
        parent: TransformNodeId,
        scroller: ElementId,
        sticky_box: RectF,
        containing_block: RectF,
        inset: [Option<f32>; 4],
        around: Option<TransformNodeId>,
    ) -> TransformNodeId {
        trees.transform.push(TransformNode {
            parent: Some(parent),
            matrix: Transform::IDENTITY,
            scroll: None,
            sticky: Some(StickyPositionConstraint {
                scroller,
                constraining_rect: RectF::new(0.0, 0.0, 100.0, 100.0),
                sticky_box,
                containing_block,
                inset,
                shifting_containing_block: around,
                pixel_snap_offset: PointF::new(sticky_box.x, sticky_box.y),
                device_scale_factor: 1.0,
            }),
            fixed: false,
            ..TransformNode::default()
        });
        TransformNodeId(trees.transform.len() - 1)
    }

    fn scrolled(scroller: ElementId, x: f32, y: f32) -> ScrollOffsets {
        ScrollOffsets::from([(scroller, PointF::new(x, y))])
    }

    /// Each inset keeps the box inside the scrollport as it scrolls, no
    /// further than its containing block lets it; the end one first, then
    /// the start one, which wins.
    #[test]
    fn a_sticky_box_sticks_by_its_insets_inside_its_containing_block() {
        let viewport = ElementId::VIEWPORT;
        let mut trees = PropertyTrees::default();
        let root = TransformNodeId(0);
        let cb = RectF::new(0.0, 0.0, 300.0, 300.0);
        let top = add_sticky(
            &mut trees,
            root,
            viewport,
            RectF::new(0.0, 50.0, 10.0, 20.0),
            cb,
            [Some(5.0), None, None, None],
            None,
        );
        let bottom = add_sticky(
            &mut trees,
            root,
            viewport,
            RectF::new(0.0, 200.0, 10.0, 20.0),
            cb,
            [None, None, Some(5.0), None],
            None,
        );
        let sides = add_sticky(
            &mut trees,
            root,
            viewport,
            RectF::new(150.0, 0.0, 20.0, 10.0),
            cb,
            [None, Some(5.0), None, Some(5.0)],
            None,
        );
        let at = |node, x, y| trees.sticky_offset(node, &scrolled(viewport, x, y));
        assert_eq!(at(top, 0.0, 0.0), PointF::new(0.0, 0.0));
        assert_eq!(at(top, 0.0, 100.0), PointF::new(0.0, 55.0));
        // No further than the containing block's end, 300.
        assert_eq!(at(top, 0.0, 500.0), PointF::new(0.0, 230.0));
        // Up into the scrollport, no higher than the containing block's
        // top.
        assert_eq!(at(bottom, 0.0, 0.0), PointF::new(0.0, -125.0));
        assert_eq!(at(bottom, 0.0, -500.0), PointF::new(0.0, -200.0));
        assert_eq!(at(bottom, 0.0, 200.0), PointF::new(0.0, 0.0));
        // Both sides: at 150 to 170, moved left to end at 95 (the
        // scrollport's end less 5); scrolled 200 across, right to 205,
        // which wins.
        assert_eq!(at(sides, 0.0, 0.0), PointF::new(-75.0, 0.0));
        assert_eq!(at(sides, 200.0, 0.0), PointF::new(55.0, 0.0));
        // The offsets of others don't move it.
        assert_eq!(
            trees.sticky_offset(top, &scrolled(ElementId(7), 0.0, 100.0)),
            PointF::new(0.0, 0.0)
        );
    }

    /// A sticky box in another moves with it: its containing block is
    /// moved by the outer box's offset, and the outer box's by those
    /// around it.
    #[test]
    fn a_sticky_box_moves_with_the_sticky_boxes_around_it() {
        let viewport = ElementId::VIEWPORT;
        let mut trees = PropertyTrees::default();
        let root = TransformNodeId(0);
        let body = RectF::new(0.0, 0.0, 100.0, 2700.0);
        let a = add_sticky(
            &mut trees,
            root,
            viewport,
            RectF::new(0.0, 100.0, 100.0, 600.0),
            body,
            [Some(0.0), None, None, None],
            None,
        );
        let b = add_sticky(
            &mut trees,
            a,
            viewport,
            RectF::new(0.0, 200.0, 100.0, 300.0),
            RectF::new(0.0, 100.0, 100.0, 600.0),
            [Some(0.0), None, None, None],
            Some(a),
        );
        let c = add_sticky(
            &mut trees,
            b,
            viewport,
            RectF::new(0.0, 300.0, 100.0, 50.0),
            RectF::new(0.0, 200.0, 100.0, 300.0),
            [Some(0.0), None, None, None],
            Some(b),
        );
        let offsets = |y| {
            let scroll = scrolled(viewport, 0.0, y);
            [a, b, c].map(|node| trees.sticky_offset(node, &scroll).y)
        };
        assert_eq!(offsets(400.0), [300.0, 0.0, 0.0]);
        assert_eq!(offsets(2500.0), [2000.0, 200.0, 0.0]);
        // Each translation by its own offset: `c` is where `a` and `b`
        // put it, at the top.
        let at = trees.position(c, &scrolled(viewport, 0.0, 2500.0));
        assert_eq!(at, PointF::new(0.0, 2200.0));
    }

    /// The offset lands where the main thread paints the box: snapped
    /// with the box's place, not alone.
    #[test]
    fn a_sticky_offset_is_snapped_with_its_box() {
        let mut trees = PropertyTrees::default();
        let node = add_sticky(
            &mut trees,
            TransformNodeId(0),
            ElementId(7),
            RectF::new(0.0, 10.5, 100.0, 50.0),
            RectF::new(0.0, 0.0, 100.0, 1000.0),
            [Some(0.0), None, None, None],
            None,
        );
        let scroll = scrolled(ElementId(7), 0.0, 20.0);
        assert_eq!(trees.sticky_offset(node, &scroll), PointF::new(0.0, 9.5));
        // The box at 10.5 is painted at 11: 11 + 9 is 20, where it sticks.
        assert_eq!(trees.position(node, &scroll), PointF::new(0.0, 9.0));
    }

    /// The regions in a sticky box's space move with it: a wheel over
    /// them goes to the main thread where the box is now.
    #[test]
    fn a_sticky_boxs_regions_move_with_it() {
        let mut trees = picked();
        let node = add_sticky(
            &mut trees,
            TransformNodeId(0),
            ElementId::VIEWPORT,
            RectF::new(200.0, 50.0, 100.0, 20.0),
            RectF::new(0.0, 0.0, 800.0, 1000.0),
            [Some(0.0), None, None, None],
            None,
        );
        trees.sticky_regions.push(StickyRegions {
            transform: node,
            main_thread_scroll_hit_test_region: Arc::from([RectF::new(200.0, 50.0, 100.0, 20.0)]),
            wheel_event_handler_region: Arc::from([RectF::new(250.0, 50.0, 10.0, 20.0)]),
        });
        let scroll = scrolled(ElementId::VIEWPORT, 0.0, 300.0);
        // Laid out at 50; stuck at 300 with the viewport scrolled 300.
        assert_eq!(
            hit(&trees, 210.0, 55.0, &Default::default()),
            ScrollHitTest::MainThread { blocking: false }
        );
        assert_eq!(
            hit(&trees, 210.0, 55.0, &scroll),
            ScrollHitTest::Scroll(None)
        );
        assert_eq!(
            hit(&trees, 210.0, 305.0, &scroll),
            ScrollHitTest::MainThread { blocking: false }
        );
        assert_eq!(
            hit(&trees, 255.0, 305.0, &scroll),
            ScrollHitTest::MainThread { blocking: true }
        );
    }

    /// A rect of `frame` (`None`: the main frame's) at `order`.
    fn of(frame: Option<usize>, order: u32, rect: RectF) -> AttributionRect {
        AttributionRect {
            rect,
            space: AttributionSpace::Document,
            order,
            frame,
            masked: false,
        }
    }

    /// Child frames 0 (in the main frame) and 1 (in 0), with `rects`.
    fn attributed(rects: Vec<AttributionRect>) -> PropertyTrees {
        PropertyTrees {
            frame_attribution: FrameAttributionRegion {
                frames: Arc::from([
                    AttributedFrame {
                        document: ElementId(100),
                        parent: None,
                    },
                    AttributedFrame {
                        document: ElementId(101),
                        parent: Some(0),
                    },
                ]),
                rects: rects.into(),
            },
            ..PropertyTrees::default()
        }
    }

    /// Input is for the frame of the rect at the point painted last, the
    /// main frame's where there is none; no frame is told where another
    /// rect there is of a frame that isn't that one or around it (cc's
    /// `FindClosestMatchingLayerForAttribution`), or a masked canvas is on
    /// top.
    #[test]
    fn input_is_for_the_frame_on_top() {
        let none = ScrollOffsets::default();
        let at = |trees: &PropertyTrees, x: f32, y: f32| {
            trees.frame_attribution(PointF::new(x, y), &none)
        };
        let main = InputAttribution::TargetedFrame(None);
        let child = InputAttribution::TargetedFrame(Some(ElementId(100)));
        let grandchild = InputAttribution::TargetedFrame(Some(ElementId(101)));
        assert_eq!(at(&PropertyTrees::default(), 5.0, 5.0), main);
        let canvas = RectF::new(0.0, 0.0, 100.0, 60.0);
        let trees = attributed(vec![
            of(Some(0), 1, canvas),
            of(Some(1), 2, RectF::new(0.0, 0.0, 50.0, 30.0)),
            // The child frame's own box over the grandchild: the
            // grandchild isn't around it.
            of(Some(0), 3, RectF::new(40.0, 20.0, 5.0, 5.0)),
            // The main frame's box over the child frame.
            of(None, 4, RectF::new(80.0, 40.0, 10.0, 10.0)),
            // And beside it.
            of(None, 5, RectF::new(200.0, 0.0, 10.0, 10.0)),
        ]);
        assert_eq!(at(&trees, 70.0, 50.0), child, "the child frame's canvas");
        assert_eq!(
            at(&trees, 10.0, 10.0),
            grandchild,
            "the main frame and the child around it"
        );
        assert_eq!(
            at(&trees, 42.0, 22.0),
            InputAttribution::Unknown,
            "over the grandchild"
        );
        assert_eq!(
            at(&trees, 85.0, 45.0),
            InputAttribution::Unknown,
            "over the child"
        );
        assert_eq!(at(&trees, 205.0, 5.0), main, "the main frame's alone");
        assert_eq!(at(&trees, 300.0, 300.0), main, "nothing there");
        let masked = attributed(vec![AttributionRect {
            masked: true,
            ..of(Some(0), 1, canvas)
        }]);
        assert_eq!(at(&masked, 10.0, 10.0), InputAttribution::Unknown);
    }

    /// A rect in a container's space moves with its scroll offset, and
    /// counts only where the container is picked (its border box, cut by
    /// its clips).
    #[test]
    fn a_rect_in_a_container_moves_with_it() {
        let mut trees = picked();
        trees.frame_attribution = attributed(vec![AttributionRect {
            space: AttributionSpace::Scroller(ScrollNodeId(0)),
            ..of(Some(0), 1, RectF::new(0.0, 0.0, 100.0, 40.0))
        }])
        .frame_attribution;
        let child = InputAttribution::TargetedFrame(Some(ElementId(100)));
        let main = InputAttribution::TargetedFrame(None);
        let mut offsets = ScrollOffsets::default();
        // The container is at (10, 20); its content's (0, 0) there.
        assert_eq!(
            trees.frame_attribution(PointF::new(15.0, 25.0), &offsets),
            child
        );
        // Past the root's clip (y 50) the container isn't picked.
        assert_eq!(
            trees.frame_attribution(PointF::new(15.0, 55.0), &offsets),
            main
        );
        // Scrolled 30px: (15, 25) is the content's (5, 35), in the rect;
        // (15, 45) its (5, 55), past it.
        offsets.insert(ElementId(7), PointF::new(0.0, 30.0));
        assert_eq!(
            trees.frame_attribution(PointF::new(15.0, 25.0), &offsets),
            child
        );
        assert_eq!(
            trees.frame_attribution(PointF::new(15.0, 45.0), &offsets),
            main
        );
        // One further down the content, at y 60 to 80: under (15, 35) only
        // once scrolled 50.
        trees.frame_attribution = attributed(vec![AttributionRect {
            space: AttributionSpace::Scroller(ScrollNodeId(0)),
            ..of(Some(0), 1, RectF::new(0.0, 60.0, 100.0, 20.0))
        }])
        .frame_attribution;
        offsets.insert(ElementId(7), PointF::new(0.0, 0.0));
        assert_eq!(
            trees.frame_attribution(PointF::new(15.0, 35.0), &offsets),
            main
        );
        offsets.insert(ElementId(7), PointF::new(0.0, 50.0));
        assert_eq!(
            trees.frame_attribution(PointF::new(15.0, 35.0), &offsets),
            child
        );
    }

    /// A rect in a sticky box's space moves as the box sticks.
    #[test]
    fn a_rect_in_a_sticky_box_moves_with_it() {
        let mut trees = PropertyTrees::default();
        let node = add_sticky(
            &mut trees,
            TransformNodeId(0),
            ElementId::VIEWPORT,
            RectF::new(200.0, 50.0, 100.0, 20.0),
            RectF::new(0.0, 0.0, 800.0, 1000.0),
            [Some(0.0), None, None, None],
            None,
        );
        trees.frame_attribution = attributed(vec![AttributionRect {
            space: AttributionSpace::Sticky(node),
            ..of(Some(0), 1, RectF::new(200.0, 50.0, 100.0, 20.0))
        }])
        .frame_attribution;
        let child = InputAttribution::TargetedFrame(Some(ElementId(100)));
        let main = InputAttribution::TargetedFrame(None);
        // Laid out at 50; stuck at 300 with the viewport scrolled 300.
        let scroll = scrolled(ElementId::VIEWPORT, 0.0, 300.0);
        assert_eq!(
            trees.frame_attribution(PointF::new(210.0, 55.0), &Default::default()),
            child
        );
        assert_eq!(
            trees.frame_attribution(PointF::new(210.0, 55.0), &scroll),
            main
        );
        assert_eq!(
            trees.frame_attribution(PointF::new(210.0, 305.0), &scroll),
            child
        );
    }

    /// A node's matrix is after its parent's, its scroll offset moving its
    /// own space; a chain of offsets only adds up as before.
    #[test]
    fn a_nodes_space_maps_through_its_matrices_and_scroll() {
        let mut trees = PropertyTrees::default();
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: Transform::translate(10.0, 0.0).then(&Transform::scale(2.0, 2.0)),
            scroll: None,
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(1)),
            matrix: Transform::IDENTITY,
            scroll: Some(ElementId(7)),
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        let offsets = ScrollOffsets::from([(ElementId(7), PointF::new(0.0, 5.0))]);
        let to = trees.to_document(TransformNodeId(2), &offsets);
        // Up 5 in the scaled space, then scaled, then moved.
        assert_eq!(
            to.map_point_2d(PointF::new(1.0, 1.0)),
            Some(PointF::new(12.0, -8.0))
        );
        assert_eq!(
            trees.position(TransformNodeId(2), &offsets),
            PointF::new(10.0, -10.0)
        );
        // Offsets alone: the sum, in the order they always were added in.
        let moved = container();
        let offsets = ScrollOffsets::from([(ElementId(7), PointF::new(0.1, 0.2))]);
        let to = moved.to_document(TransformNodeId(2), &offsets);
        assert_eq!(
            to.as_translation(),
            Some(PointF::new(10.0 - 0.1, 20.0 - 0.2))
        );
    }

    /// A layer turned in a container turned with it: the container's clip
    /// isn't on the document's axes but is on the layer's, so the layer's
    /// quads are cut to it there; a clip of the document's stays a rect of
    /// the document's (Viz's scissor), and a rounded one of a space only
    /// scaled is its corners scaled.
    #[test]
    fn a_clip_is_drawn_by_whose_axes_it_keeps() {
        let mut trees = PropertyTrees::default();
        let turned = Transform::translate(100.0, 0.0).then(&Transform::rotate(30.0));
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: turned,
            scroll: None,
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(1)),
            matrix: Transform::IDENTITY,
            scroll: Some(ElementId(7)),
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: Transform::scale(2.0, 2.0),
            scroll: None,
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        // The document's, the container's (turned), a rounded one scaled.
        for (parent, transform, rect, radius) in [
            (0, 0, RectF::new(0.0, 0.0, 300.0, 200.0), 0.0),
            (1, 1, RectF::new(0.0, 0.0, 80.0, 30.0), 0.0),
            (1, 3, RectF::new(0.0, 0.0, 100.0, 100.0), 5.0),
        ] {
            trees.clip.push(ClipNode {
                parent: Some(ClipNodeId(parent)),
                transform: TransformNodeId(transform),
                rect: Some(rect),
                radii: [SizeF::new(radius, radius); 4],
                paths: None,
            });
        }
        let offsets = ScrollOffsets::from([(ElementId(7), PointF::new(0.0, 10.0))]);
        // The layer: the container's content, scrolled 10 down; its
        // clip, there, exactly (the matrices from the layer up to the
        // clip's space only move).
        let layer = TransformNodeId(2);
        let clips = trees.draw_clips(
            ClipNodeId(2),
            ClipNodeId(0),
            layer,
            PointF::default(),
            ClipSpace::Document,
            &offsets,
        );
        assert_eq!(clips.rect, Some(RectF::new(0.0, 0.0, 300.0, 200.0)));
        assert_eq!(clips.in_layer, Some(RectF::new(0.0, 10.0, 80.0, 30.0)));
        assert_eq!(clips.rounded, None);
        // From the layer's origin (5, 5) in its space.
        let moved = trees.draw_clips(
            ClipNodeId(2),
            ClipNodeId(0),
            layer,
            PointF::new(5.0, 5.0),
            ClipSpace::Document,
            &offsets,
        );
        assert_eq!(moved.in_layer, Some(RectF::new(-5.0, 5.0, 80.0, 30.0)));
        // A quarter turn keeps the document's axes: its clip is a rect of
        // the document's.
        trees.transform[1].matrix = Transform::translate(100.0, 0.0).then(&Transform::rotate(90.0));
        let clips = trees.draw_clips(
            ClipNodeId(2),
            ClipNodeId(0),
            layer,
            PointF::default(),
            ClipSpace::Document,
            &offsets,
        );
        assert_eq!(clips.rect, Some(RectF::new(70.0, 0.0, 30.0, 80.0)));
        assert_eq!(clips.in_layer, None);
        // Under the rounded one (in the document's clip): in the document,
        // scaled, its corners with it; its rect a rect of the document's.
        let clips = trees.draw_clips(
            ClipNodeId(3),
            ClipNodeId(0),
            layer,
            PointF::default(),
            ClipSpace::Document,
            &offsets,
        );
        assert_eq!(clips.rect, Some(RectF::new(0.0, 0.0, 200.0, 200.0)));
        assert_eq!(
            clips.rounded,
            Some(RRectF {
                rect: RectF::new(0.0, 0.0, 200.0, 200.0),
                radii: [SizeF::new(10.0, 10.0); 4],
            })
        );
    }

    /// A container turned 45 degrees about the middle of its 100x100
    /// border box at (100, 100): content of 100x300 that is its element
    /// 7's, clipped to its border box in its space, with a region of the
    /// main thread's 10 px tall across its content's top.
    fn turned() -> PropertyTrees {
        let mut trees = PropertyTrees::default();
        let about_the_middle = Transform::translate(150.0, 150.0)
            .then(&Transform::rotate(45.0))
            .then(&Transform::translate(-50.0, -50.0));
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: about_the_middle,
            scroll: None,
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(1)),
            matrix: Transform::IDENTITY,
            scroll: Some(ElementId(7)),
            sticky: None,
            fixed: false,
            ..TransformNode::default()
        });
        trees.clip.push(ClipNode {
            parent: Some(ClipNodeId(0)),
            transform: TransformNodeId(1),
            rect: Some(RectF::new(0.0, 0.0, 100.0, 100.0)),
            radii: Default::default(),
            paths: None,
        });
        trees.scroll.push(ScrollTreeNode {
            parent: None,
            element: ElementId(7),
            scroller: ScrollNode {
                container_bounds: gfx::SizeF::new(100.0, 100.0),
                bounds: gfx::SizeF::new(100.0, 300.0),
                user_scrollable_horizontal: true,
                user_scrollable_vertical: true,
                overscroll_behavior: crate::OverscrollBehavior::AUTO,
            },
            transform: TransformNodeId(1),
            border_box: RectF::new(0.0, 0.0, 100.0, 100.0),
            container: RectF::new(0.0, 0.0, 100.0, 100.0),
            clip: ClipNodeId(1),
            overflow_clip: ClipNodeId(1),
            effect: EffectNodeId::default(),
            is_rtl: false,
            scrollbars: None,
            scroll_translation: TransformNodeId(2),
            main_thread_scroll_hit_test_region: Arc::from([RectF::new(0.0, 0.0, 100.0, 10.0)]),
            wheel_event_handler_region: Arc::from([]),
        });
        trees
    }

    /// A wheel picks a turned container where its turned border box is,
    /// not its bounds; its region is in its content's space, which its
    /// offset moves.
    #[test]
    fn a_wheel_picks_a_turned_container_where_it_is_turned_to() {
        let trees = turned();
        let none = ScrollOffsets::default();
        // The middle, the corner of its bounds (outside the turned box),
        // and the turned box's top corner, at (150, 79.3).
        assert_eq!(hit(&trees, 150.0, 150.0, &none), CONTAINER);
        assert_eq!(hit(&trees, 82.0, 82.0, &none), VIEWPORT);
        assert_eq!(
            hit(&trees, 150.0, 82.0, &none),
            ScrollHitTest::MainThread { blocking: false },
            "its content's top"
        );
        // Scrolled down 20, its content's top is above the box: what is
        // there now is below the region.
        assert_eq!(
            hit(&trees, 150.0, 82.0, &scrolled(ElementId(7), 0.0, 20.0)),
            CONTAINER
        );
        // Flattened, nothing of it is anywhere.
        let mut flat = turned();
        flat.transform[1].matrix = Transform::scale(0.0, 1.0);
        assert_eq!(hit(&flat, 150.0, 150.0, &none), VIEWPORT);
    }

    /// A rect of a turned container's content is where the container is
    /// turned to.
    #[test]
    fn a_frame_in_a_turned_container_is_found_where_it_is_turned_to() {
        let mut trees = turned();
        trees.frame_attribution = attributed(vec![AttributionRect {
            space: AttributionSpace::Scroller(ScrollNodeId(0)),
            ..of(Some(0), 1, RectF::new(0.0, 40.0, 100.0, 20.0))
        }])
        .frame_attribution;
        let none = ScrollOffsets::default();
        let child = InputAttribution::TargetedFrame(Some(ElementId(100)));
        let main = InputAttribution::TargetedFrame(None);
        assert_eq!(
            trees.frame_attribution(PointF::new(150.0, 150.0), &none),
            child
        );
        // Off the turned box's left corner, though in its bounds (and
        // the rect's, mapped): the main frame's.
        assert_eq!(
            trees.frame_attribution(PointF::new(110.0, 110.0), &none),
            main
        );
    }

    #[test]
    fn flattens_inherited_transform_backface_culling_and_3d_ray_hit_test() {
        let none = ScrollOffsets::default();
        let mut trees = PropertyTrees::default();
        // Node 1: perspective(500) container.
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: Transform::perspective(500.0),
            flattens_inherited_transform: true,
            ..TransformNode::default()
        });
        // Node 2: direct child (flattens_inherited_transform = false) rotated 45deg around Y.
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(1)),
            matrix: Transform::rotate_y(45.0),
            flattens_inherited_transform: false,
            ..TransformNode::default()
        });
        // Node 3: same rotation, but flattening parent perspective first (grandchild).
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(1)),
            matrix: Transform::rotate_y(45.0),
            flattens_inherited_transform: true,
            ..TransformNode::default()
        });
        let direct = trees.to_document(TransformNodeId(2), &none);
        assert!(
            direct.has_perspective() && direct.rc(3, 0).abs() > 1e-4,
            "unflattened child must inherit parent perspective into its rotated X axis: {direct:?}"
        );
        let flattened = trees.to_document(TransformNodeId(3), &none);
        assert!(
            flattened.rc(3, 0).abs() < 1e-12,
            "flattened descendant must decouple Z from parent perspective: {flattened:?}"
        );

        // 3D ray-plane `point_in` hits the projected perspective point accurately.
        let screen = direct.map_point_2d(PointF::new(80.0, 40.0)).unwrap();
        let hit_local = trees.point_in(TransformNodeId(2), screen, &none).unwrap();
        assert!(
            (hit_local.x - 80.0).abs() < 1e-3 && (hit_local.y - 40.0).abs() < 1e-3,
            "got {hit_local:?}"
        );

        // Node 4: backface-visibility: hidden rotated 180deg around Y -> culled,
        // and propagates to Node 5 (child with backface_hidden: false).
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(0)),
            matrix: Transform::rotate_y(180.0),
            backface_hidden: true,
            ..TransformNode::default()
        });
        trees.transform.push(TransformNode {
            parent: Some(TransformNodeId(4)),
            matrix: Transform::translate(10.0, 10.0),
            backface_hidden: false,
            ..TransformNode::default()
        });
        assert!(trees.is_backface_culled(TransformNodeId(4), &none));
        assert!(trees.is_backface_culled(TransformNodeId(5), &none));
        assert!(!trees.is_backface_culled(TransformNodeId(2), &none));

        // Scroll container on the culled backface node is skipped by wheel hit testing.
        trees.scroll.push(ScrollTreeNode {
            parent: None,
            element: ElementId(9),
            scroller: ScrollNode {
                container_bounds: SizeF::new(100.0, 100.0),
                bounds: SizeF::new(100.0, 300.0),
                user_scrollable_horizontal: true,
                user_scrollable_vertical: true,
                overscroll_behavior: crate::OverscrollBehavior::AUTO,
            },
            transform: TransformNodeId(4),
            border_box: RectF::new(-100.0, 0.0, 100.0, 100.0),
            container: RectF::new(-100.0, 0.0, 100.0, 100.0),
            clip: ClipNodeId(0),
            overflow_clip: ClipNodeId(0),
            effect: EffectNodeId::default(),
            is_rtl: false,
            scrollbars: None,
            scroll_translation: TransformNodeId(4),
            main_thread_scroll_hit_test_region: Arc::from([]),
            wheel_event_handler_region: Arc::from([]),
        });
        assert_eq!(
            trees.scroll_hit_test(PointF::new(50.0, 50.0), &none, true),
            ScrollHitTest::Scroll(None)
        );
    }
}
