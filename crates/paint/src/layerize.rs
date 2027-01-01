//! `PaintArtifactCompositor`: which paint chunks go into which compositor
//! layer.
//!
//! Scroll containers become layers of their own (as do out-of-process
//! frames, and the boxes [`PendingLayer`] lists): a container, so the
//! compositor moves its content by the scroll offset without painting or
//! rastering it again. A canvas doesn't: it is painted into the layer it
//! is in, its snapshot an image, so a draw on it rasters again the tiles
//! it covers, and what goes to Viz is tiles, whatever the size of the
//! canvas or how many there are (Blink's canvas drawn on the CPU while Viz
//! composites on the GPU, on Linux and Windows: `IsComposited()` false). A
//! layer of its own would carry its whole bitmap to Viz each time it
//! changed, however small it is shown.
//! Each one only where the compositor can draw it by itself ([`can_be_layer`]):
//! its space not flattened, under no opacity (the compositor draws no
//! group), and its clips ones it draws without a render surface; a
//! container also has to be one the user can scroll.
//! Transforms and opacity stay painted into their layer: without a reason
//! such as an animation, Blink doesn't composite them either.
//!
//! The chunks go into layers in paint order, a new layer each time a chunk
//! is under a different composited container than the one before: what is
//! painted before a container, its content, and what is painted after it.
//! Later content that overlaps the container is thus above it; no overlap
//! testing merges layers back (Blink's `PendingLayer` merging).
//!
//! A layer is as big as what it has: a container's, what scrolls in it;
//! the document's own (the first), the whole document, as its background
//! is the page's; the others, the union of their chunks, out to
//! `LAYER_GRID` (Blink's `PendingLayer` bounds are the exact union).

use std::ops::Range;

use compositor_paint::DisplayItemList;
use gfx::{NodeId, RectF, SizeF, Transform};

/// The grid, in device pixels, that the bounds of a layer of what is
/// painted after a container snap out to. Content that grows or shrinks
/// in it without crossing a line keeps the layer's origin, and so its
/// tiles. What is drawn around it for that is memory for nothing, of each
/// layer: no more than Chromium's, whose layers begin where their content
/// does, and round the tile of a small one up to as much
/// (`TileSizeCalculator`'s `kTileRoundUp`).
const LAYER_GRID: f32 = 64.0;

use crate::{
    ClipNodeId, DisplayItemKind, EffectNodeId, LayerSpace, PaintArtifact, PropertyTreeState,
    PropertyTrees, ScrollNodeId, StickyScroll, TransformNodeId, chunks_to_display_list,
};

/// A run of consecutive paint chunks for one compositor layer
/// (`blink::PendingLayer`).
#[derive(Debug, Clone, PartialEq)]
pub struct PendingLayer {
    /// The composited scroll container whose content this is; `None` for
    /// the document's own.
    pub scroller: Option<ScrollNodeId>,
    /// The sticky box whose content this is, if the compositor moves it
    /// ([`composited_sticky`]) and it is in `scroller`: the layer is in
    /// its translation's space, which the compositor moves as the box
    /// sticks.
    pub sticky: Option<TransformNodeId>,
    /// The promoted 3D perspective transform node whose space this layer is
    /// in, when chunks cannot be painted into their enclosing layer space via
    /// a 2D affine map and must be warped by Viz's 4×4 GPU pipeline.
    pub perspective: Option<TransformNodeId>,
    /// When [`Self::perspective`] is `Some`, the innermost clip strictly
    /// outside that transform space, handed to the compositor so ancestor
    /// clips are applied in their own space rather than projected through a
    /// non-affine inverse into the layer's flat display list.
    pub perspective_clip: Option<ClipNodeId>,
    /// Whether its content is fixed to the main frame's viewport: the
    /// compositor keeps it where it is drawn when it scrolls the viewport,
    /// so it is a layer of its own.
    pub fixed: bool,
    /// The clip of the background fixed to its frame's viewport this is
    /// ([`DisplayItemKind::FixedAttachmentBackground`]), which something
    /// moves over it: handed to the compositor, as painted in it would stay
    /// with it.
    pub background_clip: Option<ClipNodeId>,
    /// Indices into the artifact's chunks.
    pub chunks: Range<usize>,
    /// The innermost effect handed to the compositor its chunks are in
    /// (the root's if none): it and those around it are the compositor's;
    /// those inside it are painted into the layer.
    pub effect: EffectNodeId,
    /// Where the layer is in its space (see [`layerize`]), snapped to device
    /// pixels like what is painted in it, so its content lands on the
    /// pixel grid in the layer as in the document.
    pub bounds: RectF,
    /// A layer whose content paint has only the place of: its one chunk is the
    /// item that says so.
    pub foreign: Option<ForeignLayer>,
    /// The space of the mask this is, handed to the compositor with the
    /// element's effect as what it masks is in layers of their own: its one
    /// chunk is the mask's. It is in that space, whatever the others are in,
    /// for its edges to be the mask's.
    pub mask: Option<TransformNodeId>,
}

/// What a layer of content that isn't painted is of (Blink's foreign layer): the
/// element, and where its item is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ForeignLayer {
    pub element: NodeId,
    /// Its chunk's: the layer's space and clip are its own.
    pub state: PropertyTreeState,
    pub content: ForeignContent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForeignContent {
    /// An out-of-process `<iframe>`'s frame, which the compositor draws as a
    /// `SurfaceLayer` (Blink's `RemoteFrameView`'s).
    RemoteFrame {
        /// Whether hit testing may target this remote frame (`pointer-events`
        /// is not `none` on the iframe or on an enclosing local iframe).
        hittable: bool,
    },
    /// A video's pictures: a `VideoLayer`.
    Video,
    /// A canvas's pictures that the GPU draws: a `TextureLayer`.
    Canvas {
        /// Whether they are scaled without anything between their pixels.
        nearest_neighbor: bool,
    },
}

/// Whether content under `transform` can be a layer of its own: its space
/// not flattened (a layer scaled to nothing isn't drawn). Every clip around
/// it the compositor draws, with an effect synthesized where it needs a
/// render surface, a path's with a mask layer in it
/// ([`composited_effects`]), as an effect around it is handed to it
/// ([`layerize`]).
pub(crate) fn can_be_layer(trees: &PropertyTrees, transform: TransformNodeId) -> bool {
    if trees.is_backface_culled(transform) || trees.is_singular(transform) {
        return false;
    }
    let root = TransformNodeId(0);
    let to_root = |node: TransformNodeId| {
        trees
            .to_ancestor(node, root)
            .map(|to| trees.transform[root.0].matrix.then(&to))
    };
    to_root(transform).is_some_and(|to| to.is_invertible() && to.has_invertible_2d_projection())
}

/// For each scroll node, whether its container becomes a layer: the user
/// can scroll it ([`ScrollNode::user_can_scroll`]), and it can be one
/// ([`can_be_layer`]; the rounded clip on its content: its own
/// `border-radius` or one around it). One only script scrolls
/// (`overflow: hidden`) is painted in the layer it is in, again as it is
/// scrolled, as Blink composites no scroller that isn't user scrollable
/// (`PaintArtifactCompositor::ComputeNeedsCompositedScrolling`): a layer
/// is for the compositor to move without the main thread, which only a
/// wheel or a drag asks for.
pub fn composited_scrollers(trees: &PropertyTrees) -> Vec<bool> {
    trees
        .scroll
        .iter()
        .map(|node| {
            node.as_ref()
                .is_some_and(|node| node.user_can_scroll() && can_be_layer(trees, node.transform))
        })
        .collect()
}

/// What layer of its own `chunk` is, if what it has isn't painted and its space is
/// not flattened.
fn foreign_layer(
    artifact: &PaintArtifact,
    trees: &PropertyTrees,
    chunk: usize,
) -> Option<ForeignLayer> {
    let chunk = &artifact.chunks[chunk];
    let item = &artifact.items[chunk.items.start];
    let state = chunk.state;
    let content = match item.kind {
        DisplayItemKind::RemoteFrame { hittable } => ForeignContent::RemoteFrame { hittable },
        DisplayItemKind::Video => ForeignContent::Video,
        DisplayItemKind::CanvasLayer { nearest_neighbor } => {
            ForeignContent::Canvas { nearest_neighbor }
        }
        _ => return None,
    };
    can_be_layer(trees, state.transform).then_some(ForeignLayer {
        element: item.client?,
        state,
        content,
    })
}

/// For each transform node, whether it is a sticky box's translation that
/// the compositor moves as the box's scrollport scrolls (Blink composites
/// a sticky translation with a composited scroll ancestor): its scrollport
/// is the main frame's viewport or a container that is a layer
/// (`composited`), and what is in it can be a layer of its own
/// ([`can_be_layer`]). Any other is painted where it sticks and painted
/// again as it moves. A sticky box in another, in the same scrollport, is
/// under all the other is under: the compositor moves it only if it moves
/// the other.
pub fn composited_sticky(trees: &PropertyTrees, composited: &[bool]) -> Vec<bool> {
    trees
        .transform
        .iter()
        .enumerate()
        .map(|(index, node)| {
            node.sticky.is_some_and(|sticky| {
                let scrolls = match sticky.scroll {
                    StickyScroll::Viewport => true,
                    StickyScroll::Scroller(scroller) => composited[scroller.0],
                    StickyScroll::Fixed => false,
                };
                scrolls && can_be_layer(trees, TransformNodeId(index))
            })
        })
        .collect()
}

/// For each transform node, the innermost container that is a layer
/// (`composited`) whose content it is in: what moves it when the
/// compositor scrolls.
pub(crate) fn composited_scroller_of(
    trees: &PropertyTrees,
    composited: &[bool],
) -> Vec<Option<ScrollNodeId>> {
    // The container whose scroll translation each node is, of those that
    // are layers.
    let mut own: Vec<Option<ScrollNodeId>> = vec![None; trees.transform.len()];
    for (id, node) in trees.scroll_nodes() {
        if composited[id.0] {
            own[node.scroll_translation.0] = Some(id);
        }
    }
    let mut scroller_of: Vec<Option<ScrollNodeId>> = Vec::with_capacity(trees.transform.len());
    for (index, node) in trees.transform.iter().enumerate() {
        let scroller = own[index].or_else(|| node.parent.and_then(|p| scroller_of[p.0]));
        scroller_of.push(scroller);
    }
    scroller_of
}

/// For each transform node, the innermost sticky box's translation that
/// the compositor moves ([`composited_sticky`]) whose content it is in,
/// inside the innermost composited container around it (`scroller_of`):
/// a container inside the box moves what is in it instead.
pub(crate) fn composited_sticky_of(
    trees: &PropertyTrees,
    composited: &[bool],
    scroller_of: &[Option<ScrollNodeId>],
) -> Vec<Option<TransformNodeId>> {
    let sticky = composited_sticky(trees, composited);
    let mut out: Vec<Option<TransformNodeId>> = Vec::with_capacity(trees.transform.len());
    for (index, node) in trees.transform.iter().enumerate() {
        let inherited = node.parent.and_then(|p| out[p.0]).filter(|&s| {
            // Not past a composited container's scroll translation: the
            // sticky box is around the container, which moves it.
            scroller_of[index] == scroller_of[s.0]
        });
        out.push(if sticky[index] {
            Some(TransformNodeId(index))
        } else {
            inherited
        });
    }
    out
}

/// For each transform node, the innermost ancestor (or itself) below its
/// enclosing scroller/sticky layer space that must become a composited layer
/// for GPU projective rendering: either its transform relative to the current
/// layer space cannot be represented as a 2D affine map (`to_2d_affine()` is
/// `None`), or it writes non-zero `z` into a non-root layer space whose
/// accumulated transform has perspective (e.g. `translateZ()` inside a
/// `perspective` scroll container) without flattening first.
fn composited_perspective_of(
    trees: &PropertyTrees,
    scroller_of: &[Option<ScrollNodeId>],
    sticky_of: &[Option<TransformNodeId>],
) -> Vec<Option<TransformNodeId>> {
    let to_root = trees.to_root();
    let backface_culled = trees.backface_culled();
    let singular = trees.singular_transforms();
    let mut out = vec![None; trees.transform.len()];
    let mut chain = Vec::new();
    for index in 0..trees.transform.len() {
        let base = sticky_of[index]
            .or_else(|| scroller_of[index].map(|s| trees.scroll(s).scroll_translation))
            .unwrap_or(TransformNodeId(0));
        chain.clear();
        let mut cur = TransformNodeId(index);
        while cur != base {
            chain.push(cur);
            match trees.transform[cur.0].parent {
                Some(parent) => cur = parent,
                None => break,
            }
        }
        let mut current = base;
        let mut promoted = None;
        let mut flattened_since_current = false;
        for &node in chain.iter().rev() {
            let n = &trees.transform[node.0];
            let entering_3d_context = n.sorting_context_id != 0
                && n.sorting_context_id != trees.transform[current.0].sorting_context_id;
            if n.flattens_inherited_transform {
                flattened_since_current = true;
            }
            let Some(rel) = trees.to_ancestor(node, current) else {
                continue;
            };
            let needs_projective = rel.to_2d_affine().is_none();
            let has_z_output = rel.0[2] != 0.0 || rel.0[6] != 0.0 || rel.0[14] != 0.0;
            let needs_3d_under_persp_layer = current != TransformNodeId(0)
                && to_root[current.0].has_perspective()
                && !flattened_since_current
                && has_z_output;
            // Inside a 3D rendering context (`sorting_context_id != 0`), promote
            // the context's base plane and every descendant that moves onto a
            // distinct 3D plane (`has_z_output`; descendants flattened onto a
            // flat leaf already have `has_z_output == false` via `to_ancestor`),
            // keeping coplanar 2D descendants merged in the same layer.
            let needs_3d_plane = entering_3d_context || (n.sorting_context_id != 0 && has_z_output);
            if (needs_projective || needs_3d_under_persp_layer || needs_3d_plane)
                && !backface_culled[node.0]
                && !singular[node.0]
                && to_root[node.0].has_invertible_2d_projection()
            {
                current = node;
                promoted = Some(node);
                flattened_since_current = false;
            }
        }
        out[index] = promoted;
    }
    out
}

/// Innermost clip in `clip`'s chain strictly outside `perspective`'s transform
/// subtree (longest prefix of `clip_chain(clip)` whose transform is not
/// `perspective` or a descendant of `perspective`).
fn outer_clip_for_perspective(
    trees: &PropertyTrees,
    clip: ClipNodeId,
    perspective: TransformNodeId,
) -> ClipNodeId {
    let mut outer = ClipNodeId(0);
    for c in trees.clip_chain(clip) {
        let clip_space = trees.clip[c.0].transform;
        if trees.to_ancestor(clip_space, perspective).is_none() {
            outer = c;
        } else {
            break;
        }
    }
    outer
}

/// `rect` snapped outward to whole device pixels (`floor` min, `ceil` max),
/// keeping empty rects empty.
pub(crate) fn enclosing_snap(rect: RectF, dsf: f32) -> RectF {
    if rect.is_empty() {
        return RectF::default();
    }
    let (x0, y0) = ((rect.x * dsf).floor() / dsf, (rect.y * dsf).floor() / dsf);
    let (x1, y1) = (
        (rect.right() * dsf).ceil() / dsf,
        (rect.bottom() * dsf).ceil() / dsf,
    );
    RectF::new(x0, y0, x1 - x0, y1 - y0)
}

/// The artifact's chunks as layers, in paint order. The first is always
/// the document's own, empty if nothing is painted outside the containers:
/// the opaque layer everything else is over, as big as the `document`. A
/// container's is its padding box, as big as what scrolls in it; another
/// is the union of what its chunks paint, in the document and out to
/// `LAYER_GRID`.
pub fn layerize(
    artifact: &PaintArtifact,
    trees: &PropertyTrees,
    document: SizeF,
) -> Vec<PendingLayer> {
    let composited = composited_scrollers(trees);
    layerize_with(artifact, trees, document, &composited)
}

/// [`layerize`], the containers that are layers `composited` (by scroll
/// node: what [`composited_scrollers`] has, or what a test says).
pub fn layerize_with(
    artifact: &PaintArtifact,
    trees: &PropertyTrees,
    document: SizeF,
    composited: &[bool],
) -> Vec<PendingLayer> {
    let scroller_of = composited_scroller_of(trees, composited);
    let sticky_of = composited_sticky_of(trees, composited, &scroller_of);
    let perspective_of = composited_perspective_of(trees, &scroller_of, &sticky_of);
    let mut layers = vec![PendingLayer {
        scroller: None,
        sticky: None,
        perspective: None,
        perspective_clip: None,
        fixed: false,
        background_clip: None,
        chunks: 0..0,
        effect: EffectNodeId(0),
        bounds: RectF::default(),
        foreign: None,
        mask: None,
    }];
    for (index, chunk) in artifact.chunks.iter().enumerate() {
        let scroller = scroller_of[chunk.state.transform.0];
        let sticky = sticky_of[chunk.state.transform.0];
        let perspective = perspective_of[chunk.state.transform.0];
        let perspective_clip =
            perspective.map(|p| outer_clip_for_perspective(trees, chunk.state.clip, p));
        let fixed = trees.is_fixed(chunk.state.transform);
        // What moves a space.
        let mover = |space: TransformNodeId| {
            let by = (scroller_of[space.0], sticky_of[space.0]);
            (by, trees.is_fixed(space))
        };
        let background_clip = Some(chunk.state.clip).filter(|clip| {
            artifact.items[chunk.items.start].kind == DisplayItemKind::FixedAttachmentBackground
                && mover(trees.clip[clip.0].transform) != mover(chunk.state.transform)
        });
        let foreign = foreign_layer(artifact, trees, index);
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "index < artifact.chunks.len()"
        )]
        let next = index + 1;
        match layers.last_mut() {
            Some(last)
                if last.scroller == scroller
                    && last.sticky == sticky
                    && last.perspective == perspective
                    && last.perspective_clip == perspective_clip
                    && last.fixed == fixed
                    && last.background_clip == background_clip
                    && last.foreign.is_none()
                    && foreign.is_none() =>
            {
                if last.chunks.is_empty() {
                    last.chunks.start = index;
                }
                last.chunks.end = next;
            }
            _ => layers.push(PendingLayer {
                scroller,
                sticky,
                perspective,
                perspective_clip,
                fixed,
                background_clip,
                chunks: index..next,
                effect: EffectNodeId(0),
                bounds: RectF::default(),
                foreign,
                mask: None,
            }),
        }
    }
    let handed = handed_effects(artifact, trees, &layers);
    let mut layers = split_at_effects(artifact, trees, layers, &handed);
    let dsf = artifact.device_scale_factor;
    let root = TransformNodeId(0);
    for (index, layer) in layers.iter_mut().enumerate() {
        // Content that isn't painted: its item's rect, in its own space
        // (snapped already).
        if layer.foreign.is_some() {
            layer.bounds =
                artifact.items[artifact.chunks[layer.chunks.start].items.start].visual_rect;
            continue;
        }
        // A mask's: where it is. All past that is masked away.
        if let Some(space) = layer.mask {
            let around = layer.clip(trees);
            let painted = painted_rect(artifact, trees, layer.chunks.clone(), space, around);
            layer.bounds = enclosing_snap(painted, dsf);
            continue;
        }
        // A fixed background's: what it paints of the viewport.
        if layer.background_clip.is_some() {
            let (space, around) = (layer.transform(trees), layer.clip(trees));
            let painted = painted_rect(artifact, trees, layer.chunks.clone(), space, around);
            layer.bounds = enclosing_snap(painted, dsf);
            continue;
        }
        // A promoted perspective layer's: tight enclosing bounds in its own
        // local space so all four edges participate in Viz per-edge AA and
        // no excess transparent padding crosses the `w = 0` near plane.
        if let Some(perspective) = layer.perspective {
            let around = layer.clip(trees);
            let painted = painted_rect(artifact, trees, layer.chunks.clone(), perspective, around);
            layer.bounds = enclosing_snap(painted, dsf);
            continue;
        }
        // A sticky box's: as big as what it paints, in its space, where
        // the compositor moves it.
        if let Some(sticky) = layer.sticky {
            let around = layer.clip(trees);
            let painted = painted_rect(artifact, trees, layer.chunks.clone(), sticky, around);
            layer.bounds = crate::snap(snap_out(painted, LAYER_GRID / dsf), dsf);
            continue;
        }
        let bounds = match layer.scroller {
            Some(s) => {
                let node = &trees.scroll(s);
                // From its content's start, which is left or up of its box
                // where it scrolls from the end (`direction: rtl`).
                RectF::new(
                    node.container.x - node.origin.x,
                    node.container.y - node.origin.y,
                    node.contents.width.max(node.container.width),
                    node.contents.height.max(node.container.height),
                )
            }
            // Fixed content: as big as what it paints, wherever that is
            // in the viewport (the compositor keeps it there).
            None if layer.fixed => {
                let painted =
                    painted_rect(artifact, trees, layer.chunks.clone(), root, ClipNodeId(0));
                snap_out(painted, LAYER_GRID / dsf)
            }
            None if index == 0 => RectF::new(0.0, 0.0, document.width, document.height),
            None => {
                let painted =
                    painted_rect(artifact, trees, layer.chunks.clone(), root, ClipNodeId(0))
                        .intersect(&RectF::new(0.0, 0.0, document.width, document.height));
                snap_out(painted, LAYER_GRID / dsf)
            }
        };
        layer.bounds = crate::snap(bounds, dsf);
    }
    layers
}

/// Marks the nearest non-root ancestor Backdrop Root (Filter Effects Level 2
/// §4.1) for every active `backdrop-filter` effect on `effect`'s chain.
fn mark_backdrop_roots(trees: &PropertyTrees, mut effect: EffectNodeId, roots: &mut [bool]) {
    while let Some(parent) = trees.effect[effect.0].parent {
        if trees.effect[effect.0].backdrop_filter.is_some() {
            let mut ancestor = parent;
            while let Some(above) = trees.effect[ancestor.0].parent {
                if trees.effect[ancestor.0].is_backdrop_root {
                    roots[ancestor.0] = true;
                    break;
                }
                ancestor = above;
            }
        }
        effect = parent;
    }
}

/// For each effect, whether it is handed to the compositor (Blink's
/// effects `Layerizer::DecompositeEffect` doesn't paint into a layer): one
/// whose chunks are in two layers or more, which only the compositor can
/// draw as a group, or in a remote frame's (a surface, with no effect painted
/// in), and its mask with it; and one with a filter whose output clip isn't
/// around its layer's clip (a scroller's layer, of a filter on the scroller):
/// painted in, it would be cut by the clips the compositor puts on the layer,
/// where it spreads past them (Blink doesn't decomposite an effect its layer's
/// state can't be upcast to, `PropertyTreeState::CanUpcastWith`); and one with
/// a `mix-blend-mode`, if what its group has before it isn't all painted into
/// its layer, for that to be what it is mixed with. Those around one handed
/// are handed too, so what is handed runs from the root: they have its chunks,
/// and their own in another layer (painted outside the scroller whose layer it
/// is in) if any.
fn handed_effects(
    artifact: &PaintArtifact,
    trees: &PropertyTrees,
    layers: &[PendingLayer],
) -> Vec<bool> {
    let mut handed = vec![false; trees.effect.len()];
    // The layer what is painted in each effect starts in; and whether what is
    // so far is in others too, or will be: a layer is split at those handed
    // ([`split_at_effects`]).
    let mut first: Vec<Option<usize>> = vec![None; trees.effect.len()];
    let mut apart = vec![false; trees.effect.len()];
    // Each mask painted, and the effect it masks.
    let masks: Vec<(EffectNodeId, EffectNodeId)> = artifact
        .chunks
        .iter()
        .filter(|chunk| trees.is_mask(chunk.state.effect))
        .filter_map(|chunk| {
            let mask = chunk.state.effect;
            Some((mask, trees.effect[mask.0].parent?))
        })
        .collect();
    let mut masked = vec![false; trees.effect.len()];
    for (_, effect) in &masks {
        masked[effect.0] = true;
    }
    for (index, layer) in layers.iter().enumerate() {
        let layer_clips = trees.clip_chain(layer.clip(trees));
        for chunk in &artifact.chunks[layer.chunks.clone()] {
            let mut effect = chunk.state.effect;
            while let Some(parent) = trees.effect[effect.0].parent {
                let node = &trees.effect[effect.0];
                apart[effect.0] |= *first[effect.0].get_or_insert(index) != index;
                let is_group =
                    node.opacity < 1.0 || node.filter.is_some() || masked[effect.0] || node.mixes();
                // Its group's are yet without this chunk; those of the same
                // effect after it find its group as it did.
                let is_mixed_with_others = node.mixes()
                    && first[parent.0].is_some_and(|at| at != index || apart[parent.0]);
                let is_cut = node.filter.is_some()
                    && (layer.perspective.is_some()
                        || !trees.clip_chain(node.output_clip).starts_with(&layer_clips));
                if is_group && (apart[effect.0] || layer.foreign.is_some())
                    || node.backdrop_filter.is_some()
                    || is_mixed_with_others
                    || is_cut
                {
                    let mut around = effect;
                    while !handed[around.0]
                        && let Some(parent) = trees.effect[around.0].parent
                    {
                        handed[around.0] = true;
                        apart[parent.0] = true;
                        around = parent;
                    }
                }
                effect = parent;
            }
        }
    }
    for (mask, effect) in masks {
        handed[mask.0] = handed[effect.0];
    }
    handed
}

/// The innermost effect `handed` has around `effect` (the root if none).
fn innermost_handed(
    trees: &PropertyTrees,
    handed: &[bool],
    mut effect: EffectNodeId,
) -> EffectNodeId {
    while !handed[effect.0] {
        match trees.effect[effect.0].parent {
            Some(parent) => effect = parent,
            None => return effect,
        }
    }
    effect
}

/// `layers` split where the innermost effect `handed` has around their
/// chunks changes: a layer is in one, and its edges are the group's. The
/// document's layer stays first, in none (empty if what it has first is in
/// one): it has the document's background, under all.
fn split_at_effects(
    artifact: &PaintArtifact,
    trees: &PropertyTrees,
    layers: Vec<PendingLayer>,
    handed: &[bool],
) -> Vec<PendingLayer> {
    let mut out = Vec::with_capacity(layers.len());
    for layer in layers {
        let mut start = layer.chunks.start;
        let mut current: Option<EffectNodeId> = None;
        if out.is_empty()
            && let Some(chunk) = artifact.chunks.get(start)
            && layer.chunks.contains(&start)
            && innermost_handed(trees, handed, chunk.state.effect) != EffectNodeId(0)
        {
            out.push(PendingLayer {
                chunks: start..start,
                effect: EffectNodeId(0),
                ..layer.clone()
            });
        }
        let space_of_mask = |effect: EffectNodeId, chunk: usize| {
            let transform = artifact.chunks[chunk].state.transform;
            trees.is_mask(effect).then_some(transform)
        };
        for index in layer.chunks.clone() {
            let effect = innermost_handed(trees, handed, artifact.chunks[index].state.effect);
            match current {
                Some(at) if at != effect => {
                    out.push(PendingLayer {
                        chunks: start..index,
                        effect: at,
                        mask: space_of_mask(at, start),
                        ..layer.clone()
                    });
                    start = index;
                    current = Some(effect);
                }
                Some(_) => {}
                None => current = Some(effect),
            }
        }
        out.push(PendingLayer {
            chunks: start..layer.chunks.end,
            effect: current.unwrap_or(EffectNodeId(0)),
            mask: current.and_then(|effect| space_of_mask(effect, start)),
            ..layer
        });
    }
    out
}

/// An effect the compositor draws a layer in: one handed to it, or one
/// synthesized at a clip around the layer that it can't draw on what the
/// layer, or a render surface around it, is drawn into (Blink's
/// `PropertyTreeManager::SynthesizeCcEffectsForClipsIfNeeded`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompositedEffect {
    Effect(EffectNodeId),
    /// One that is a render surface because something in it takes what is
    /// under that out of it (cc's `kBackdropScope`): the Backdrop Root of an
    /// active `backdrop-filter` (Filter Effects Level 2 §4.1), or the group of
    /// what has a `mix-blend-mode`.
    BackdropScope(EffectNodeId),
    /// One with a mask, which is the last layer in it.
    Masked(EffectNodeId),
    /// The mask of one with a `backdrop-filter`, a render surface of its own:
    /// Viz masks with it what it blurred of the backdrop too (Blink's
    /// `backdrop_mask_element_id`).
    BackdropMask(EffectNodeId),
    /// A render surface in the clip's space, the clip drawn in it, where it
    /// keeps the axes (`kClipAxisAlignment`); rounded, its quads' rounded
    /// clip.
    AxisAlignment(ClipNodeId),
    /// A render surface whose quad is cut to the rounded clip, so that the
    /// quads inside may have one of their own (`kRoundedCorner`).
    RoundedCorner(ClipNodeId),
    /// A render surface whose quad is cut to the path clip's bounds, a
    /// mask layer of its paths last in it (`kClipPath`, Blink's
    /// `EmitClipMaskLayer`).
    ClipPath(ClipNodeId),
    /// A render surface that has the effect's `mix-blend-mode` in its place,
    /// right in the effect's group: around those synthesized between the two,
    /// in which the effect would be mixed with nothing (Blink gives the mode
    /// to the outermost of those).
    Mixed(EffectNodeId),
    /// A render surface flattening a nested 3D rendering context onto its
    /// enclosing flat leaf's 3D plane (`transform`) inside an outer 3D
    /// rendering context, with `clip` applied outside the flattened surface.
    Flatten3d(TransformNodeId, ClipNodeId),
}

/// For each of `layers`, the effects the compositor draws it in, the
/// outermost first: those handed to it, and those synthesized at its clips
/// (the compositor's, from its clip out). Each clip of a layer is drawn on
/// one quad (the layer's, or a render surface's around it, its bearer)
/// into one pass (its target): a rect where it keeps the axes of every
/// target it may be drawn into, or of every bearer that may have it (its
/// quads cut to it in its space); a rounded one where it keeps the
/// target's, one to a bearer. Which it is may be one of two: the
/// compositor drops the render surface of an opacity over one layer or
/// surface (Blink's conditional reason), which paint doesn't know, so
/// both count (Blink's `EffectStateMayBe2dAxisMisalignedToRenderSurface`).
/// Any other clip gets an effect of its own space, each rounded one but
/// the innermost an effect whose quad has it, and each of paths an effect
/// whose quad has its bounds, with a mask layer of its paths in it.
pub fn composited_effects(
    trees: &PropertyTrees,
    layers: &[PendingLayer],
) -> Vec<Vec<CompositedEffect>> {
    // Each handed effect's clip as the compositor groups it: around its
    // own and all in it, layers and effects (its `render_surfaces`), each
    // effect after those it is in.
    let mut grouped: Vec<ClipNodeId> = trees.effect.iter().map(|e| e.output_clip).collect();
    for layer in layers {
        let clip = layer.clip(trees);
        for effect in trees.effect_chain(layer.effect) {
            grouped[effect.0] = trees.common_clip(grouped[effect.0], clip);
        }
    }
    let handed: Vec<bool> = {
        let mut handed = vec![false; trees.effect.len()];
        for layer in layers {
            for effect in trees.effect_chain(layer.effect) {
                handed[effect.0] = true;
            }
        }
        handed
    };
    for index in (1..trees.effect.len()).rev() {
        if !handed[index] {
            continue;
        }
        if let Some(parent) = trees.effect[index].parent.filter(|p| handed[p.0]) {
            grouped[parent.0] = trees.common_clip(grouped[parent.0], grouped[index]);
        }
    }
    let mut scopes = vec![false; trees.effect.len()];
    let mut masked = vec![false; trees.effect.len()];
    for layer in layers {
        mark_backdrop_roots(trees, layer.effect, &mut scopes);
        if let Some(effect) = layer.masks(trees) {
            masked[effect.0] = true;
        }
    }
    for (node, _) in trees.effect.iter().zip(&handed).filter(|(_, h)| **h) {
        if let Some(group) = node.parent.filter(|_| node.mixes()) {
            scopes[group.0] = true;
        }
    }
    let entry = |effect: EffectNodeId| {
        let node = &trees.effect[effect.0];
        if node.filter.is_some() || node.backdrop_filter.is_some() {
            CompositedEffect::Effect(effect)
        } else if scopes[effect.0] {
            CompositedEffect::BackdropScope(effect)
        } else if masked[effect.0] {
            CompositedEffect::Masked(effect)
        } else {
            CompositedEffect::Effect(effect)
        }
    };
    let mut all: Vec<Vec<CompositedEffect>> = Vec::with_capacity(layers.len());
    for layer in layers {
        let mut effects = layer_effects(trees, &grouped, &entry, layer);
        // What is around the render surface of an effect handed is around all
        // in it, whichever layer it was synthesized for: as the first has it,
        // for them to be in the same one.
        let before = all.last().map_or(&[][..], |before| &before[..]);
        let shared = effects.iter().enumerate().rev().find_map(|(at, effect)| {
            if effect.handed().is_none() || !is_render_surface(trees, *effect) {
                return None;
            }
            let there = before.iter().position(|e| e == effect)?;
            Some((at, before.get(..=there)?))
        });
        if let Some((at, around)) = shared {
            effects.splice(..=at, around.iter().copied());
        }
        // What was synthesized between one that is mixed and its group.
        let mut group = None;
        let mut at = 0;
        while let Some(effect) = effects.get(at).copied() {
            if let Some(mixed) = effect.handed() {
                let inside = group.map_or(0, |at: usize| at.saturating_add(1));
                let mixed = trees.effect[mixed.0]
                    .mixes()
                    .then_some(CompositedEffect::Mixed(mixed));
                if let Some(mixed) = mixed
                    && inside != at
                    && effects.get(inside) != Some(&mixed)
                {
                    effects.insert(inside, mixed);
                    at = at.saturating_add(1);
                }
                group = Some(at);
            }
            at = at.saturating_add(1);
        }
        // A mask's end with the effect it masks, or with its own in that:
        // whatever is around it is around that too.
        if let Some(masked) = layer.masks(trees) {
            let at = effects.iter().position(|e| *e == entry(masked));
            effects.truncate(at.map_or(0, |at| at.saturating_add(1)));
            if trees.effect[masked.0].backdrop_filter.is_some() {
                effects.push(CompositedEffect::BackdropMask(layer.effect));
            }
        }
        all.push(effects);
    }
    all
}

impl CompositedEffect {
    /// The effect handed to the compositor that it is, if it is one, not
    /// synthesized (a mask with a render surface of its own is in the one it
    /// masks).
    pub fn handed(self) -> Option<EffectNodeId> {
        match self {
            Self::Effect(e) | Self::BackdropScope(e) | Self::Masked(e) => Some(e),
            Self::BackdropMask(_)
            | Self::AxisAlignment(_)
            | Self::RoundedCorner(_)
            | Self::ClipPath(_)
            | Self::Mixed(_)
            | Self::Flatten3d(..) => None,
        }
    }
}

/// What a layer's clips and effects are, from the outside in.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Around {
    Clip(ClipNodeId),
    Effect(CompositedEffect),
}

/// The space a clip is drawn into, or on: the root's, or a node's.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Space {
    Root,
    Node(TransformNodeId),
}

/// Whether `effect` is sure to be a render surface: a synthesized effect's, a
/// filter's, a backdrop-filter's, a `mix-blend-mode`'s, a mask's, or that of
/// what is around one that takes what is under it (an opacity's alone the
/// compositor may drop).
fn is_render_surface(trees: &PropertyTrees, effect: CompositedEffect) -> bool {
    match effect {
        CompositedEffect::Effect(e) => {
            let node = &trees.effect[e.0];
            node.filter.is_some() || node.backdrop_filter.is_some() || node.mixes()
        }
        CompositedEffect::BackdropScope(_)
        | CompositedEffect::Mixed(_)
        | CompositedEffect::Masked(_)
        | CompositedEffect::BackdropMask(_)
        | CompositedEffect::AxisAlignment(_)
        | CompositedEffect::RoundedCorner(_)
        | CompositedEffect::ClipPath(_)
        | CompositedEffect::Flatten3d(_, _) => true,
    }
}

/// The effects of `layer` ([`composited_effects`]), each handed effect's
/// clip as the compositor groups it in `grouped`, and what it is there
/// `effect_entry`.
fn layer_effects(
    trees: &PropertyTrees,
    grouped: &[ClipNodeId],
    effect_entry: &dyn Fn(EffectNodeId) -> CompositedEffect,
    layer: &PendingLayer,
) -> Vec<CompositedEffect> {
    let definite = |effect: CompositedEffect| is_render_surface(trees, effect);
    let clips = trees.clip_chain(layer.clip(trees));
    let effects = trees.effect_chain(layer.masks(trees).unwrap_or(layer.effect));
    let rounded: Vec<ClipNodeId> = clips
        .iter()
        .copied()
        .filter(|c| trees.clip[c.0].is_rounded())
        .collect();
    // Each rounded clip but the innermost, on a render surface's quad.
    let outer_rounded = rounded.split_last().map_or(&[][..], |(_, outer)| outer);
    let layer_space = layer.transform(trees);
    // Collect any flat-leaf boundaries between distinct non-zero 3D rendering
    // contexts along `layer_space`'s ancestor chain (outermost first) so nested
    // 3D contexts flatten into a render surface on their parent leaf's plane.
    let mut flatten_boundaries: Vec<(TransformNodeId, ClipNodeId)> = Vec::new();
    let mut cur = layer_space;
    while let Some(parent) = trees.transform[cur.0].parent {
        let cur_ctx = trees.transform[cur.0].sorting_context_id;
        let parent_ctx = trees.transform[parent.0].sorting_context_id;
        if cur_ctx != 0 && parent_ctx != 0 && cur_ctx != parent_ctx {
            // If `parent` is a flattening `perspective` node on a flat leaf
            // inside the outer 3D context, anchor the `Flatten3d` render
            // surface on `parent`'s parent so the perspective matrix stays
            // inside the flattened nested 3D pass.
            let surface_transform = if trees.transform[parent.0].flattens_inherited_transform
                && trees.transform[parent.0].matrix.has_perspective()
                && let Some(grandparent) = trees.transform[parent.0].parent
                && trees.transform[grandparent.0].sorting_context_id == parent_ctx
            {
                grandparent
            } else {
                parent
            };
            let outer_clip =
                outer_clip_for_perspective(trees, layer.clip(trees), surface_transform);
            flatten_boundaries.push((surface_transform, outer_clip));
        }
        cur = parent;
    }
    flatten_boundaries.reverse();
    // Each handed effect after its clip, those at the root's first; a
    // synthesized rounded one right after its clip, around the effects
    // there.
    let mut items: Vec<Around> = Vec::new();
    let mut next = effects.iter().peekable();
    let mut next_flatten = flatten_boundaries.iter().peekable();
    while let Some(&&effect) = next.peek() {
        if grouped[effect.0] != ClipNodeId(0) {
            break;
        }
        items.push(Around::Effect(effect_entry(effect)));
        next.next();
    }
    while let Some(&&(flat_t, flat_c)) = next_flatten.peek() {
        if flat_c != ClipNodeId(0) {
            break;
        }
        items.push(Around::Effect(CompositedEffect::Flatten3d(flat_t, flat_c)));
        next_flatten.next();
    }
    for &clip in &clips {
        items.push(Around::Clip(clip));
        if outer_rounded.contains(&clip) {
            items.push(Around::Effect(CompositedEffect::RoundedCorner(clip)));
        }
        if trees.clip[clip.0].paths.is_some() {
            items.push(Around::Effect(CompositedEffect::ClipPath(clip)));
        }
        while let Some(&&effect) = next.peek() {
            if grouped[effect.0] != clip {
                break;
            }
            items.push(Around::Effect(effect_entry(effect)));
            next.next();
        }
        while let Some(&&(flat_t, flat_c)) = next_flatten.peek() {
            if flat_c != clip {
                break;
            }
            items.push(Around::Effect(CompositedEffect::Flatten3d(flat_t, flat_c)));
            next_flatten.next();
        }
    }
    // Any whose clip isn't around the layer's (none: it is around all in
    // the effect): innermost.
    for &effect in next {
        items.push(Around::Effect(effect_entry(effect)));
    }
    for &(flat_t, flat_c) in next_flatten {
        items.push(Around::Effect(CompositedEffect::Flatten3d(flat_t, flat_c)));
    }
    let space_of = |effect: CompositedEffect| match effect {
        CompositedEffect::Effect(e)
        | CompositedEffect::BackdropScope(e)
        | CompositedEffect::Mixed(e)
        | CompositedEffect::Masked(e)
        | CompositedEffect::BackdropMask(e) => trees.effect[e.0].transform,
        CompositedEffect::AxisAlignment(c)
        | CompositedEffect::RoundedCorner(c)
        | CompositedEffect::ClipPath(c) => trees.clip[c.0].transform,
        CompositedEffect::Flatten3d(t, _) => t,
    };
    // Until no clip needs an effect of its own space: one synthesized
    // changes what is drawn into it and what bears it, outside and inside.
    loop {
        let mut synthesize = None;
        for (at, item) in items.iter().enumerate() {
            let Around::Clip(clip) = *item else {
                continue;
            };
            let node = &trees.clip[clip.0];
            let synthesized = Around::Effect(CompositedEffect::AxisAlignment(clip));
            if at.checked_sub(1).and_then(|before| items.get(before)) == Some(&synthesized) {
                continue;
            }
            // The targets it may be drawn into: out to the first render
            // surface sure to be one, those that may be on the way.
            let mut targets = Vec::new();
            let mut sure = false;
            for item in items[..at].iter().rev() {
                if let Around::Effect(effect) = *item {
                    targets.push(Space::Node(space_of(effect)));
                    if definite(effect) {
                        sure = true;
                        break;
                    }
                }
            }
            if !sure {
                targets.push(Space::Root);
            }
            // The bearers it may be on: in to the first sure to be one.
            let mut bearers = Vec::new();
            sure = false;
            for item in items.get(at.saturating_add(1)..).unwrap_or_default() {
                if let Around::Effect(effect) = *item {
                    bearers.push(space_of(effect));
                    if definite(effect) {
                        sure = true;
                        break;
                    }
                }
            }
            // A remote frame's `SurfaceDrawQuad` has no texture-coordinate crop,
            // so it cannot bear a non-axis-aligned clip in layer space without
            // shifting the child surface's origin; synthesize an axis-alignment
            // render surface instead when no definite intermediate surface
            // already bears the clip.
            let is_remote_frame = |foreign: ForeignLayer| {
                matches!(foreign.content, ForeignContent::RemoteFrame { .. })
            };
            let layer_can_bear = !layer.foreign.is_some_and(is_remote_frame);
            if !sure && layer_can_bear {
                bearers.push(layer_space);
            }
            let in_targets = targets
                .iter()
                .all(|&target| keeps_axes(trees, node.transform, target));
            let on_bearers = !node.is_rounded()
                && (sure || layer_can_bear)
                && bearers.iter().all(|&bearer| {
                    trees
                        .to_ancestor(bearer, node.transform)
                        .is_some_and(|to| to.preserves_2d_axis_alignment())
                });
            if !in_targets && !on_bearers {
                synthesize = Some((at, clip));
                break;
            }
        }
        match synthesize {
            Some((at, clip)) => {
                items.insert(at, Around::Effect(CompositedEffect::AxisAlignment(clip)))
            }
            None => break,
        }
    }
    items
        .into_iter()
        .filter_map(|item| match item {
            Around::Effect(effect) => Some(effect),
            Around::Clip(_) => None,
        })
        .collect()
}

/// Whether `node`'s space keeps the axes of `space`, as the compositor
/// maps a clip into what it is drawn into (its `PropertyTrees::to_space`):
/// the matrices up to it multiplied, else through the root's.
fn keeps_axes(trees: &PropertyTrees, node: TransformNodeId, space: Space) -> bool {
    let root = TransformNodeId(0);
    let to_root = |node: TransformNodeId| {
        trees
            .to_ancestor(node, root)
            .map(|to| trees.transform[root.0].matrix.then(&to))
    };
    let to = match space {
        Space::Root => to_root(node),
        Space::Node(target) => trees.to_ancestor(node, target).or_else(|| {
            let target_to_root = to_root(target)?;
            let from = target_to_root
                .inverse()
                .or_else(|| target_to_root.inverse_2d_projection())?;
            Some(from.then(&to_root(node)?))
        }),
    };
    to.is_some_and(|to| to.preserves_2d_axis_alignment())
}

/// What `chunks` (of a layer in `space`) paint, there: each item's visual
/// rect through its chunk's transform, cut by its clips inside `around`
/// (the layer's, which the compositor applies where the layer is), a pixel
/// more where anti-aliasing reaches past it (where it isn't only moved). A
/// mask, with what it masks, adds nothing; alone, a layer of its own, it is
/// where it is, as no clip cuts it.
pub(crate) fn painted_rect(
    artifact: &PaintArtifact,
    trees: &PropertyTrees,
    chunks: Range<usize>,
    space: TransformNodeId,
    around: ClipNodeId,
) -> RectF {
    let outside = trees.clip_chain(around);
    let to_root = trees.to_root();
    let backface_culled = trees.backface_culled();
    // What maps a space into the layer's: where that is only moved, the
    // root's moved back, as always; else the matrices up to it (a layer's
    // content is under its space), or through the root's.
    let moved = to_root[space.0].as_translation();
    let from_root = to_root[space.0]
        .inverse_2d_projection()
        .unwrap_or(Transform::IDENTITY);
    let into = |node: TransformNodeId| match moved {
        Some(origin) => {
            Transform::translate(f64::from(-origin.x), f64::from(-origin.y)).then(&to_root[node.0])
        }
        None => trees
            .to_ancestor(node, space)
            .unwrap_or_else(|| from_root.then(&to_root[node.0])),
    };
    let mut painted: Option<RectF> = None;
    let alone = chunks.len() == 1;
    for chunk in &artifact.chunks[chunks] {
        let is_mask = trees.is_mask(chunk.state.effect);
        if backface_culled[chunk.state.transform.0] || (is_mask && !alone) {
            continue;
        }
        let matrix = &into(chunk.state.transform);
        let bleed = if matrix.as_translation().is_some() {
            0.0
        } else {
            1.0
        };
        let clip = trees
            .clip_chain(chunk.state.clip)
            .iter()
            .filter(|clip| !is_mask && !outside.contains(clip))
            .filter_map(|clip| {
                let node = &trees.clip[clip.0];
                Some(into(node.transform).map_rect(node.rect?))
            })
            .reduce(|a, b| a.intersect(&b));
        for item in &artifact.items[chunk.items.clone()] {
            if item.kind == DisplayItemKind::BackdropFilter {
                continue;
            }
            let mut rect = matrix.map_rect(item.visual_rect).inset(-bleed);
            if let Some(clip) = clip {
                rect = rect.intersect(&clip);
            }
            if rect.is_empty() {
                continue;
            }
            painted = Some(match painted {
                Some(p) => union(p, rect),
                None => rect,
            });
        }
    }
    painted.unwrap_or_default()
}

fn union(a: RectF, b: RectF) -> RectF {
    let (x0, y0) = (a.x.min(b.x), a.y.min(b.y));
    let (x1, y1) = (a.right().max(b.right()), a.bottom().max(b.bottom()));
    RectF::new(x0, y0, x1 - x0, y1 - y0)
}

/// `rect` grown out to multiples of `grid`. Nothing painted is an empty
/// rect at the origin, which stays one.
fn snap_out(rect: RectF, grid: f32) -> RectF {
    let (x0, y0) = (
        (rect.x / grid).floor() * grid,
        (rect.y / grid).floor() * grid,
    );
    let (x1, y1) = (
        (rect.right() / grid).ceil() * grid,
        (rect.bottom() / grid).ceil() * grid,
    );
    RectF::new(x0, y0, x1 - x0, y1 - y0)
}

impl PendingLayer {
    /// The effect that the mask this is masks, if it is one.
    pub fn masks(&self, trees: &PropertyTrees) -> Option<EffectNodeId> {
        self.mask.and(trees.effect[self.effect.0].parent)
    }

    /// The space the layer's content is in: a foreign layer's or a mask's
    /// own, its sticky box's translation, its container's scroll
    /// translation, or the root's.
    pub fn transform(&self, trees: &PropertyTrees) -> TransformNodeId {
        if let Some(foreign) = self.foreign {
            return foreign.state.transform;
        }
        if let Some(space) = self.mask {
            return space;
        }
        if let Some(perspective) = self.perspective {
            return perspective;
        }
        if let Some(sticky) = self.sticky {
            return sticky;
        }
        self.scroller
            .map_or(TransformNodeId(0), |s| trees.scroll(s).scroll_translation)
    }

    /// The clip the compositor applies to the whole layer: a foreign layer's
    /// own or a fixed background's (and so all around it), the ancestor
    /// clip outside a promoted perspective layer, the one its sticky box is
    /// under, its container's overflow clip, or none.
    pub fn clip(&self, trees: &PropertyTrees) -> ClipNodeId {
        let base = if let Some(foreign) = self.foreign {
            foreign.state.clip
        } else if let Some(clip) = self.background_clip {
            clip
        } else if let Some(clip) = self.perspective_clip {
            clip
        } else if let Some(sticky) = self.sticky {
            trees.transform[sticky.0]
                .sticky
                .expect("a sticky box's translation")
                .clip
        } else {
            self.scroller
                .map_or(ClipNodeId(0), |s| trees.scroll(s).overflow_clip)
        };
        // A non-root `backdrop-filter` box contains all absolute and fixed
        // descendants, so none of its chunks can escape its `output_clip`.
        // Keep that clip on the layer when non-composited ancestor clips (such
        // as `overflow: hidden`) sit deeper than `base`, otherwise grouping
        // widens the render surface clip back to `base` and leaks backdrop
        // filtering past the ancestor clip.
        let mut effect = self.effect;
        while let Some(parent) = trees.effect[effect.0].parent {
            let node = &trees.effect[effect.0];
            if node.backdrop_filter.is_some() {
                if base == ClipNodeId(0) || trees.clip_chain(node.output_clip).contains(&base) {
                    return node.output_clip;
                }
                break;
            }
            effect = parent;
        }
        base
    }

    /// The layer's chunks as a display list in its own space, its origin at
    /// the top left of its bounds.
    pub fn display_list(&self, artifact: &PaintArtifact, trees: &PropertyTrees) -> DisplayItemList {
        let mut list = chunks_to_display_list(
            artifact,
            trees,
            &artifact.chunks[self.chunks.clone()],
            self.space(trees),
            DisplayItemList::new(),
        );
        list.finalize();
        list
    }

    /// The layer's space: its transform node, the clip around it, and its
    /// origin there.
    pub(crate) fn space(&self, trees: &PropertyTrees) -> LayerSpace {
        LayerSpace {
            transform: self.transform(trees),
            clip: self.clip(trees),
            effect: self.effect,
            origin: gfx::PointF::new(self.bounds.x, self.bounds.y),
        }
    }
}
