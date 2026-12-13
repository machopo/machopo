//! Property trees (`blink/renderer/platform/graphics/paint`): transform,
//! clip and effect nodes that paint chunks refer to, so the compositor can
//! apply them without re-painting.
//!
//! Pre-paint adds a transform node for a `transform`, a clip node for
//! `overflow: hidden` and an effect node for `opacity < 1`. A scroll
//! container gets a clip node, a transform node for its scroll offset (the
//! scroll translation, which its content is in) and a scroll node.
//!
//! A node keeps its id from one pre-paint to the next while its owner has
//! it (`NodeIds`, Blink's `ObjectPaintProperties` held by the
//! `LayoutObject`): what was painted under it is the same. A node's place
//! may be empty (a scroll node's is `None`; another's holds a node nothing
//! is under). Each node comes after its parent, as in cc's trees, so they
//! are resolved in one pass: a node whose place is before its parent's (a
//! node new around it) takes another.

use std::sync::Arc;

use compositor_paint::ImageFilter;
use computed_style::PseudoId;
use gfx::{NodeId, Path, PointF, RRectF, RectF, SizeF, Transform};
use rustc_hash::FxHashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TransformNodeId(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClipNodeId(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EffectNodeId(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScrollNodeId(pub usize);

/// The nodes a paint chunk is painted under (`blink::PropertyTreeState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PropertyTreeState {
    pub transform: TransformNodeId,
    pub clip: ClipNodeId,
    pub effect: EffectNodeId,
}

impl PropertyTreeState {
    pub const ROOT: Self = Self {
        transform: TransformNodeId(0),
        clip: ClipNodeId(0),
        effect: EffectNodeId(0),
    };
}

#[derive(Debug, Clone, PartialEq)]
pub struct TransformNode {
    pub parent: Option<TransformNodeId>,
    /// Exact 4×4 transform from this node's space to the parent's.
    pub matrix: Transform,
    /// Whether this node flattens its inherited 4×4 transform before
    /// pre-multiplying `matrix` (Chromium `cc::TransformNode::
    /// flattens_inherited_transform`).
    pub flattens_inherited_transform: bool,
    /// Non-zero id of the 3D rendering context (`transform-style: preserve-3d`)
    /// this node participates in, or `0` outside any 3D rendering context
    /// (Chromium `cc::TransformNode::sorting_context_id`).
    pub sorting_context_id: u32,
    /// Whether this node hides its content when its accumulated 4×4 transform
    /// faces away from the viewer (`backface-visibility: hidden`).
    pub backface_hidden: bool,
    /// Whether what is under it stays where it is when the frame's
    /// viewport scrolls (`position: fixed`): in a
    /// child frame the node already sits above the frame's scroll
    /// translation, so this says so only for the main frame, whose
    /// viewport the compositor scrolls without a node of its own.
    pub fixed: bool,
    /// A sticky box's translation (Blink's sticky translation node, with
    /// its `StickyConstraint`): by how far the box sticks, set as its
    /// scrollport scrolls.
    pub sticky: Option<StickyTranslation>,
}

/// What a sticky box's translation node moves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StickyTranslation {
    pub key: layout::StickyKey,
    /// Where the box is in the node's space: the box is snapped there, so
    /// the offset is snapped with it, the two landing on the pixel the box
    /// moved to does (Blink's `pixel_snap_offset`).
    pub at: PointF,
    /// What scrolls it.
    pub scroll: StickyScroll,
    /// The effect and clip the box is under: those its layer would be
    /// under.
    pub effect: EffectNodeId,
    pub clip: ClipNodeId,
    /// The offsets it may take as its scrollport scrolls (layout's
    /// `StickyReaches`), set in place with its offset.
    pub reach: RectF,
}

/// What scrolls a sticky box's scrollport (Blink's sticky constraint's
/// scroll ancestor).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StickyScroll {
    /// The main frame's viewport, which the compositor scrolls with no
    /// node of its own.
    Viewport,
    /// A scroll node's container, or a child frame's viewport.
    Scroller(ScrollNodeId),
    /// Nothing: it is in a box fixed to its frame's viewport, which
    /// doesn't move it.
    Fixed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClipNode {
    pub parent: Option<ClipNodeId>,
    /// The space `rect` is in.
    pub transform: TransformNodeId,
    /// `None` for the root: no clip.
    pub rect: Option<RectF>,
    /// Its corners' radii (top left, top right, bottom right, bottom
    /// left): rounded by `border-radius` (Blink's clip node holds a
    /// `FloatRoundedRect`); all 0 for a plain rect.
    pub radii: [SizeF; 4],
    /// Paths it clips to as well, each filled by its fill rule, their
    /// union (`clip-path`; Blink's clip node's `ClipPath`): `rect` is then
    /// their bounds, what needs only an area reads.
    pub paths: Option<Arc<[Path]>>,
}

impl ClipNode {
    /// The clip as a rounded rect; `None` for the root.
    pub fn rrect(&self) -> Option<RRectF> {
        self.rect.map(|rect| RRectF {
            rect,
            radii: self.radii,
        })
    }

    /// Whether its corners are rounded.
    pub fn is_rounded(&self) -> bool {
        self.rrect().is_some_and(|r| !r.is_rect())
    }
}

/// An opacity and a filter applied to what is painted under it as a
/// group (`blink::EffectPaintPropertyNode`).
#[derive(Debug, Clone, PartialEq)]
pub struct EffectNode {
    pub parent: Option<EffectNodeId>,
    pub opacity: f32,
    /// `filter`, applied before the opacity.
    pub filter: Option<ImageFilter>,
    /// `backdrop-filter` (filter-effects 2), applied to the parent render
    /// surface pixels behind `backdrop_filter_bounds`.
    pub backdrop_filter: Option<ImageFilter>,
    /// Border box (including `border-radius`) in `transform`'s CSS px space
    /// clipped to when drawing `backdrop_filter`.
    pub backdrop_filter_bounds: Option<RRectF>,
    /// Whether this node forms a Backdrop Root (Filter Effects Level 2 §4.1);
    /// promoted to an unconditional render surface only when a descendant
    /// draws an active `backdrop-filter`.
    pub is_backdrop_root: bool,
    /// The space the filter is in (Blink's `LocalTransformSpace`), and
    /// the clip on what it makes, which reaches past what it filtered
    /// (`OutputClip`): what was painted under it is in clips of its own.
    pub transform: TransformNodeId,
    pub output_clip: ClipNodeId,
}

/// A scroll container (`blink::ScrollPaintPropertyNode`): what scrolling
/// it needs to know. Only data, as Blink's: how far it scrolls is the
/// compositor's math. The main frame's viewport isn't one; the compositor
/// scrolls it.
#[derive(Debug, Clone, PartialEq)]
pub struct ScrollNode {
    /// The iframe whose child frame the container is in (whose scroll
    /// offsets it is among); `None` in the main frame. A child frame's
    /// viewport is one, its element the document.
    pub frame: Option<NodeId>,
    /// The nearest scroll container around this one, in a frame around
    /// too.
    pub parent: Option<ScrollNodeId>,
    pub element: NodeId,
    /// The padding box, in `transform`'s space: what shows the content.
    pub container: RectF,
    /// The border box, in `transform`'s space: where a wheel picks this
    /// container (hit testing counts the border as the box's own).
    pub border_box: RectF,
    /// The space the container is in (outside its own scroll offset).
    pub transform: TransformNodeId,
    /// The clip the container is under: what is outside it, not its own
    /// overflow clip.
    pub clip: ClipNodeId,
    /// Its own overflow clip, which its content is under.
    pub overflow_clip: ClipNodeId,
    /// The effect the container is under (its own opacity included).
    pub effect: EffectNodeId,
    /// Its scroll translation: the content's space.
    pub scroll_translation: TransformNodeId,
    /// The scrollable overflow's size.
    pub contents: SizeF,
    /// How far it reaches left and up past the container's padding box:
    /// the scroll origin (`layout::scroll_origin`), which the scroll
    /// offsets are from.
    pub origin: PointF,
    /// Whether the user can scroll each axis (`auto` / `scroll`).
    pub user_scrollable_x: bool,
    pub user_scrollable_y: bool,
}

impl ScrollNode {
    /// Whether a wheel can move this container: on an axis the user may
    /// scroll, with something to scroll on that axis. One the user can't
    /// move (`overflow: hidden` with overflow) only script scrolls.
    pub fn user_can_scroll(&self) -> bool {
        (self.user_scrollable_x && self.contents.width > self.container.width)
            || (self.user_scrollable_y && self.contents.height > self.container.height)
    }

    /// Where a wheel picks this container, in its space: its border box,
    /// and where its content may be hit past it, its overflow clip (the
    /// padding box with each edge rounded, which a scale stretches past
    /// the border box: hit testing finds the content there, and so the
    /// container).
    pub fn picked_box(&self, trees: &PropertyTrees) -> RectF {
        let clip = &trees.clip[self.overflow_clip.0];
        match clip.rect {
            Some(rect) if clip.transform == self.transform => self.border_box.union(&rect),
            _ => self.border_box,
        }
    }
}

/// All the trees, each node at its id: a parent may come after its
/// children, and a place may be empty (see the module).
#[derive(Debug, Clone, PartialEq)]
pub struct PropertyTrees {
    pub transform: Vec<TransformNode>,
    pub clip: Vec<ClipNode>,
    pub effect: Vec<EffectNode>,
    /// No root: the viewport isn't in it. `None`: an empty place.
    pub scroll: Vec<Option<ScrollNode>>,
}

impl PropertyTrees {
    /// Just the roots: identity transform, no clip, opacity 1.
    pub fn root_only() -> Self {
        Self {
            transform: vec![TransformNode {
                parent: None,
                matrix: Transform::IDENTITY,
                flattens_inherited_transform: true,
                sorting_context_id: 0,
                backface_hidden: false,
                fixed: false,
                sticky: None,
            }],
            clip: vec![ClipNode {
                parent: None,
                transform: TransformNodeId(0),
                rect: None,
                radii: [SizeF::new(0.0, 0.0); 4],
                paths: None,
            }],
            effect: vec![EffectNode {
                parent: None,
                opacity: 1.0,
                filter: None,
                backdrop_filter: None,
                backdrop_filter_bounds: None,
                is_backdrop_root: true,
                transform: TransformNodeId(0),
                output_clip: ClipNodeId(0),
            }],
            scroll: Vec::new(),
        }
    }

    pub fn add_scroll(&mut self, node: ScrollNode) -> ScrollNodeId {
        let id = ScrollNodeId(self.scroll.len());
        self.scroll.push(Some(node));
        id
    }

    /// Scroll node `id`, which a chunk, a node or a fragment refers to.
    pub fn scroll(&self, id: ScrollNodeId) -> &ScrollNode {
        self.scroll[id.0]
            .as_ref()
            .expect("a scroll node referred to is there")
    }

    /// The scroll nodes there, each after its parent.
    pub fn scroll_nodes(&self) -> impl Iterator<Item = (ScrollNodeId, &ScrollNode)> {
        self.scroll
            .iter()
            .enumerate()
            .filter_map(|(index, node)| Some((ScrollNodeId(index), node.as_ref()?)))
    }

    pub fn add_transform(&mut self, parent: TransformNodeId, matrix: Transform) -> TransformNodeId {
        self.add_transform_node(parent, matrix, false)
    }

    /// [`Self::add_transform`] for the content of a box fixed to the main
    /// frame's viewport.
    pub fn add_fixed_transform(
        &mut self,
        parent: TransformNodeId,
        matrix: Transform,
    ) -> TransformNodeId {
        self.add_transform_node(parent, matrix, true)
    }

    fn add_transform_node(
        &mut self,
        parent: TransformNodeId,
        matrix: Transform,
        fixed: bool,
    ) -> TransformNodeId {
        let id = TransformNodeId(self.transform.len());
        self.transform.push(TransformNode {
            parent: Some(parent),
            matrix,
            flattens_inherited_transform: true,
            sorting_context_id: 0,
            backface_hidden: false,
            fixed,
            sticky: None,
        });
        id
    }

    /// Whether what is painted under transform node `id` is fixed to the
    /// main frame's viewport: it or one of its ancestors says so.
    pub fn is_fixed(&self, id: TransformNodeId) -> bool {
        let mut next = Some(id);
        while let Some(id) = next {
            let node = &self.transform[id.0];
            if node.fixed {
                return true;
            }
            next = node.parent;
        }
        false
    }

    pub fn add_clip(
        &mut self,
        parent: ClipNodeId,
        transform: TransformNodeId,
        rect: RectF,
    ) -> ClipNodeId {
        self.add_rounded_clip(parent, transform, RRectF::from_rect(rect))
    }

    /// A clip with rounded corners: `overflow` or a replaced element's
    /// content under `border-radius`.
    pub fn add_rounded_clip(
        &mut self,
        parent: ClipNodeId,
        transform: TransformNodeId,
        rrect: RRectF,
    ) -> ClipNodeId {
        let id = ClipNodeId(self.clip.len());
        self.clip.push(ClipNode {
            parent: Some(parent),
            transform,
            rect: Some(rrect.rect),
            radii: rrect.radii,
            paths: None,
        });
        id
    }

    pub fn add_effect(&mut self, parent: EffectNodeId, opacity: f32) -> EffectNodeId {
        let id = EffectNodeId(self.effect.len());
        self.effect.push(EffectNode {
            parent: Some(parent),
            opacity,
            filter: None,
            backdrop_filter: None,
            backdrop_filter_bounds: None,
            is_backdrop_root: opacity < 1.0,
            transform: TransformNodeId(0),
            output_clip: ClipNodeId(0),
        });
        id
    }

    /// What maps `node`'s space into `ancestor`'s, if that is `node` or
    /// one around it: the matrices up to it multiplied, no inverse taken,
    /// so what keeps the axes keeps them exactly (cc's
    /// `TransformTree::CombineTransformsBetween`).
    pub fn to_ancestor(
        &self,
        mut node: TransformNodeId,
        ancestor: TransformNodeId,
    ) -> Option<Transform> {
        let mut chain = Vec::new();
        while node != ancestor {
            let n = &self.transform[node.0];
            chain.push(node);
            node = n.parent?;
        }
        let mut to = Transform::IDENTITY;
        let mut anchor: Option<(Transform, Transform)> = None;
        for id in chain.into_iter().rev() {
            let n = &self.transform[id.0];
            let parent_ctx = n
                .parent
                .map_or(0, |p| self.transform[p.0].sorting_context_id);
            if n.flattens_inherited_transform {
                if n.sorting_context_id != 0 && n.sorting_context_id == parent_ctx {
                    let base = to;
                    to = base.then(&n.matrix.flatten());
                    anchor = Some((base, n.matrix));
                } else {
                    to = to.flatten().then(&n.matrix);
                    anchor = None;
                }
            } else if let Some((base, in_plane)) = anchor {
                if n.sorting_context_id != 0 && n.sorting_context_id != parent_ctx {
                    to = base.flatten().then(&in_plane).then(&n.matrix);
                    anchor = None;
                } else {
                    let combined = in_plane.then(&n.matrix);
                    to = base.then(&combined.flatten());
                    anchor = Some((base, combined));
                }
            } else {
                to = to.then(&n.matrix);
            }
        }
        Some(to)
    }

    /// Resolves each transform node to `(to_root, plane_anchor)`, where
    /// `plane_anchor = Some((base_to_root, in_plane))` for descendants
    /// flattened onto a flat leaf's 3D plane inside an outer 3D rendering
    /// context.
    fn resolve_transforms(&self) -> Vec<ResolvedTransform> {
        fn resolve(
            trees: &[TransformNode],
            i: usize,
            memo: &mut [Option<ResolvedTransform>],
        ) -> ResolvedTransform {
            if let Some(entry) = memo[i] {
                return entry;
            }
            let node = &trees[i];
            let entry = match node.parent {
                None => ResolvedTransform {
                    to_root: node.matrix,
                    plane_anchor: None,
                },
                Some(parent_id) => {
                    let parent = resolve(trees, parent_id.0, memo);
                    let parent_ctx = trees[parent_id.0].sorting_context_id;
                    if node.flattens_inherited_transform {
                        if node.sorting_context_id != 0 && node.sorting_context_id == parent_ctx {
                            // Flattened descendant inside a flat leaf of a 3D
                            // rendering context: keep the leaf's 3D plane and
                            // project this subtree onto its local z = 0.
                            let to_root = parent.to_root.then(&node.matrix.flatten());
                            ResolvedTransform {
                                to_root,
                                plane_anchor: Some((parent.to_root, node.matrix)),
                            }
                        } else {
                            let to_root = parent.to_root.flatten().then(&node.matrix);
                            ResolvedTransform {
                                to_root,
                                plane_anchor: None,
                            }
                        }
                    } else if let Some((base_to_root, in_plane)) = parent.plane_anchor {
                        if node.sorting_context_id != 0 && node.sorting_context_id != parent_ctx {
                            // Entering a nested 3D context below a flat
                            // perspective container inside an outer 3D context:
                            // `base.flatten() * in_plane * matrix` preserves
                            // the exact outer 2D projection while keeping the
                            // nested context's internal Z unflattened.
                            ResolvedTransform {
                                to_root: base_to_root.flatten().then(&in_plane).then(&node.matrix),
                                plane_anchor: None,
                            }
                        } else {
                            let combined = in_plane.then(&node.matrix);
                            let to_root = base_to_root.then(&combined.flatten());
                            ResolvedTransform {
                                to_root,
                                plane_anchor: Some((base_to_root, combined)),
                            }
                        }
                    } else {
                        ResolvedTransform {
                            to_root: parent.to_root.then(&node.matrix),
                            plane_anchor: None,
                        }
                    }
                }
            };
            memo[i] = Some(entry);
            entry
        }
        let mut memo = vec![None; self.transform.len()];
        (0..self.transform.len())
            .map(|i| resolve(&self.transform, i, &mut memo))
            .collect()
    }

    /// Each transform node's accumulated 4×4 matrix to the root space,
    /// applying `flattens_inherited_transform` at each step.
    pub fn to_root(&self) -> Vec<Transform> {
        self.resolve_transforms()
            .into_iter()
            .map(|r| r.to_root)
            .collect()
    }

    /// For each transform node, whether it or any ancestor has
    /// `backface-visibility: hidden` while facing away from the viewer.
    ///
    /// For a node inside the flattened subtree of a flat leaf in an outer 3D
    /// context, only transforms within its own flattened rendering context
    /// affect its `backface-visibility` (CSS Transforms 2 §4.3).
    pub fn backface_culled(&self, _to_root: &[Transform]) -> Vec<bool> {
        let resolved = self.resolve_transforms();
        fn resolve(
            trees: &[TransformNode],
            resolved: &[ResolvedTransform],
            i: usize,
            memo: &mut [Option<bool>],
        ) -> bool {
            if let Some(v) = memo[i] {
                return v;
            }
            let node = &trees[i];
            let parent_culled = node
                .parent
                .is_some_and(|p| resolve(trees, resolved, p.0, memo));
            let backface_matrix = resolved[i]
                .plane_anchor
                .map_or(resolved[i].to_root, |(_, in_plane)| in_plane);
            let self_culled = node.backface_hidden && backface_matrix.is_back_face_visible();
            let v = parent_culled || self_culled;
            memo[i] = Some(v);
            v
        }
        let mut memo = vec![None; self.transform.len()];
        (0..self.transform.len())
            .map(|i| resolve(&self.transform, &resolved, i, &mut memo))
            .collect()
    }

    /// For each transform node, whether it or any ancestor has a non-invertible
    /// 4×4 transform (e.g. `scale(0)`, `scaleZ(0)`, `scale: 1 1 0`). Per CSS
    /// Transforms 1 §5 & 2 §2, a non-invertible transform hides the element
    /// and its subtree even if a descendant later flattens the inherited matrix.
    pub fn singular_transforms(&self, to_root: &[Transform]) -> Vec<bool> {
        fn resolve(
            trees: &[TransformNode],
            to_root: &[Transform],
            i: usize,
            memo: &mut [Option<bool>],
        ) -> bool {
            if let Some(v) = memo[i] {
                return v;
            }
            let node = &trees[i];
            let parent_singular = node
                .parent
                .is_some_and(|p| resolve(trees, to_root, p.0, memo));
            let self_singular = !node.matrix.is_invertible() || !to_root[i].is_invertible();
            let v = parent_singular || self_singular;
            memo[i] = Some(v);
            v
        }
        let mut memo = vec![None; self.transform.len()];
        (0..self.transform.len())
            .map(|i| resolve(&self.transform, to_root, i, &mut memo))
            .collect()
    }

    /// Whether a single transform node (or any ancestor) has a non-invertible
    /// 4×4 transform.
    pub fn is_singular(&self, node: TransformNodeId) -> bool {
        let to_root = self.to_root();
        let mut at = Some(node);
        while let Some(id) = at {
            let current = &self.transform[id.0];
            if !current.matrix.is_invertible() || !to_root[id.0].is_invertible() {
                return true;
            }
            at = current.parent;
        }
        false
    }

    /// Whether a single transform node is hidden by `backface-visibility:
    /// hidden` on itself or an ancestor.
    pub fn is_backface_culled(&self, node: TransformNodeId) -> bool {
        let resolved = self.resolve_transforms();
        let mut at = Some(node);
        while let Some(id) = at {
            let current = &self.transform[id.0];
            let backface_matrix = resolved[id.0]
                .plane_anchor
                .map_or(resolved[id.0].to_root, |(_, in_plane)| in_plane);
            if current.backface_hidden && backface_matrix.is_back_face_visible() {
                return true;
            }
            at = current.parent;
        }
        false
    }

    /// The clip nodes from the outermost to `clip`, without the root.
    pub fn clip_chain(&self, mut clip: ClipNodeId) -> Vec<ClipNodeId> {
        let mut chain = Vec::new();
        while let Some(parent) = self.clip[clip.0].parent {
            chain.push(clip);
            clip = parent;
        }
        chain.reverse();
        chain
    }

    /// The innermost clip around both `a` and `b` (either, if it is around
    /// the other): the compositor's `PropertyTrees::common_clip`.
    pub fn common_clip(&self, a: ClipNodeId, b: ClipNodeId) -> ClipNodeId {
        let around_a = self.clip_chain(a);
        let mut at = b;
        loop {
            if at == a || around_a.contains(&at) {
                return at;
            }
            match self.clip[at.0].parent {
                Some(parent) => at = parent,
                None => return at,
            }
        }
    }

    /// The effect nodes from the outermost to `effect`, without the root.
    pub fn effect_chain(&self, mut effect: EffectNodeId) -> Vec<EffectNodeId> {
        let mut chain = Vec::new();
        while let Some(parent) = self.effect[effect.0].parent {
            chain.push(effect);
            effect = parent;
        }
        chain.reverse();
        chain
    }
}

/// Whose a property node is, and which of its nodes: pre-paint gives a
/// node the id it had while its key comes up (Blink's
/// `ObjectPaintProperties`, which the `LayoutObject` holds).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct NodeKey {
    pub(crate) owner: NodeOwner,
    pub(crate) role: NodeRole,
}

/// What a property node is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum NodeOwner {
    /// An element's box, or its pseudo-element's, in the frame (by its
    /// iframe) it is in.
    Box {
        frame: Option<NodeId>,
        node: NodeId,
        pseudo: Option<PseudoId>,
    },
    /// An element in an outermost `<svg>`'s content, by its place there
    /// in tree order (a `<use>`'s copies are each drawn as the `<use>`).
    Svg {
        frame: Option<NodeId>,
        svg: NodeId,
        index: u32,
    },
}

/// Which of its owner's nodes a property node is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum NodeRole {
    /// Fixed to the main frame's viewport.
    Fixed,
    /// How far a sticky box sticks.
    StickyTranslation,
    Transform,
    /// Own-plane `backface-visibility: hidden` node on a `preserve-3d`
    /// element so hiding its own plane does not cull 3D-participating children.
    BackfaceSelf,
    Perspective,
    Effect,
    /// Hidden by layout.
    Hidden,
    /// `clip` and `clip-path` (Blink's `CssClip`, `ClipPathClip`): a
    /// node for each union of paths `clip-path` intersects, by its place.
    CssClip,
    ClipPath(usize),
    OverflowClip,
    ScrollTranslation,
    Scroll,
    /// A replaced element's content's curve.
    InnerClip,
    /// An `<svg>`'s content box clip, and its content's position.
    SvgViewport,
    SvgContent,
    /// An iframe's content box clip, its child frame's origin, viewport
    /// scroll translation and viewport.
    FrameClip,
    /// Backdrop Root boundary isolating an embedded same-process iframe from
    /// its embedder when a descendant draws `backdrop-filter`.
    FrameEffect,
    FrameOrigin,
    FrameScrollTranslation,
    FrameScroll,
    /// An element in an `<svg>`'s content: its transform, opacity, clip
    /// and its content's transform.
    SvgTransform,
    SvgEffect,
    SvgClip,
    SvgContentTransform,
}

/// The ids pre-paint gave its nodes, by key: the next pre-paint gives the
/// same keys the same ids (see [`NodeKey`]).
#[derive(Debug, Clone)]
pub(crate) struct NodeIds {
    pub(crate) transform: Slots,
    pub(crate) clip: Slots,
    pub(crate) effect: Slots,
    pub(crate) scroll: Slots,
}

impl NodeIds {
    /// The ids of [`PropertyTrees::root_only`]'s trees.
    pub(crate) fn root_only() -> Self {
        Self {
            transform: Slots::with_roots(1),
            clip: Slots::with_roots(1),
            effect: Slots::with_roots(1),
            scroll: Slots::with_roots(0),
        }
    }

    /// Whether a tree's empty places are more than its nodes (and at least
    /// [`Slots::FREE_TO_START_AGAIN`]): the next pre-paint gives every node
    /// a new id, in a tree as small as it can be.
    pub(crate) fn mostly_free(&self) -> bool {
        [&self.transform, &self.clip, &self.effect, &self.scroll]
            .into_iter()
            .any(|slots| {
                let free = slots.free.len();
                // More than half: `free * 2 > len`, for whole numbers.
                free >= Slots::FREE_TO_START_AGAIN && free > slots.state.len() / 2
            })
    }

    /// Lets go of the node at `place`: the pre-paint's end frees it unless
    /// its key takes it again.
    pub(crate) fn release(&mut self, place: NodePlace) {
        match place {
            NodePlace::Transform(place) => self.transform.release(place),
            NodePlace::Clip(place) => self.clip.release(place),
            NodePlace::Effect(place) => self.effect.release(place),
            NodePlace::Scroll(place) => self.scroll.release(place),
        }
    }
}

/// A node's place in one of the trees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NodePlace {
    Transform(usize),
    Clip(usize),
    Effect(usize),
    Scroll(usize),
}

/// What a place in a tree holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlaceState {
    /// A root, there for good.
    Root,
    /// A node a fragment's pre-paint made.
    Live,
    /// A node let go of in this pre-paint: its key may take it again, or
    /// its end frees it.
    Released,
    /// Empty.
    Free,
}

/// One tree's places and ids by key.
#[derive(Debug, Clone)]
pub(crate) struct Slots {
    by_key: FxHashMap<NodeKey, usize>,
    /// Each place's key, if its node has one.
    keys: Vec<Option<NodeKey>>,
    state: Vec<PlaceState>,
    /// The free places, going up: given before new ones at the end.
    free: Vec<usize>,
    /// The places let go of in this pre-paint.
    released: Vec<usize>,
}

impl Slots {
    pub(crate) const FREE_TO_START_AGAIN: usize = 32;

    fn with_roots(roots: usize) -> Self {
        Self {
            by_key: FxHashMap::default(),
            keys: vec![None; roots],
            state: vec![PlaceState::Root; roots],
            free: Vec::new(),
            released: Vec::new(),
        }
    }

    /// The place for a node with `key` (a new one without, or for a key
    /// whose node another holds) under the node at `parent`, after it.
    /// The tree's next place at the end is the place count.
    pub(crate) fn give(&mut self, key: Option<NodeKey>, parent: Option<usize>) -> usize {
        let after_parent = |place: usize| parent.is_none_or(|parent| place > parent);
        let kept = key.and_then(|key| self.by_key.get(&key).copied());
        if let Some(place) = kept
            && self.state[place] == PlaceState::Released
            && after_parent(place)
        {
            self.state[place] = PlaceState::Live;
            return place;
        }
        // The free places go up: the last is the one most likely after the
        // parent.
        let place = match self.free.last() {
            Some(&free) if after_parent(free) => {
                self.free.pop();
                free
            }
            _ => self.state.len(),
        };
        if place == self.state.len() {
            self.state.push(PlaceState::Live);
            self.keys.push(key);
        } else {
            self.state[place] = PlaceState::Live;
            self.keys[place] = key;
        }
        // A key whose node another holds keeps its place; one whose place
        // was before its parent's takes this one (and the old place is
        // freed at the end).
        if let Some(key) = key
            && kept.is_none_or(|kept| self.state[kept] != PlaceState::Live)
        {
            self.by_key.insert(key, place);
        }
        place
    }

    fn release(&mut self, place: usize) {
        debug_assert_eq!(self.state[place], PlaceState::Live);
        self.state[place] = PlaceState::Released;
        self.released.push(place);
    }

    /// The pre-paint is over: the places let go of and not taken again
    /// are free for the next. Returns them, which it empties.
    pub(crate) fn end(&mut self) -> Vec<usize> {
        let mut freed = Vec::new();
        for place in std::mem::take(&mut self.released) {
            if self.state[place] != PlaceState::Released {
                continue;
            }
            self.state[place] = PlaceState::Free;
            if let Some(key) = self.keys[place].take()
                && self.by_key.get(&key) == Some(&place)
            {
                self.by_key.remove(&key);
            }
            freed.push(place);
        }
        if !freed.is_empty() {
            self.free.extend_from_slice(&freed);
            self.free.sort_unstable();
        }
        freed
    }

    /// How many places hold a node (for checks).
    #[cfg(debug_assertions)]
    pub(crate) fn nodes(&self) -> usize {
        self.state
            .iter()
            .filter(|state| matches!(state, PlaceState::Root | PlaceState::Live))
            .count()
    }
}

#[derive(Clone, Copy)]
struct ResolvedTransform {
    to_root: Transform,
    plane_anchor: Option<(Transform, Transform)>,
}

impl TransformNode {
    /// What an empty place holds.
    pub(crate) const EMPTY: Self = Self {
        parent: Some(TransformNodeId(0)),
        matrix: Transform::IDENTITY,
        flattens_inherited_transform: true,
        sorting_context_id: 0,
        backface_hidden: false,
        fixed: false,
        sticky: None,
    };
}

impl ClipNode {
    /// What an empty place holds.
    pub(crate) fn empty() -> Self {
        Self {
            parent: Some(ClipNodeId(0)),
            transform: TransformNodeId(0),
            rect: None,
            radii: [SizeF::new(0.0, 0.0); 4],
            paths: None,
        }
    }
}

impl EffectNode {
    /// What an empty place holds.
    pub(crate) const EMPTY: Self = Self {
        parent: Some(EffectNodeId(0)),
        opacity: 1.0,
        filter: None,
        backdrop_filter: None,
        backdrop_filter_bounds: None,
        is_backdrop_root: false,
        transform: TransformNodeId(0),
        output_clip: ClipNodeId(0),
    };
}
