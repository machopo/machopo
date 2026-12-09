//! `blink::CullRect`: what of a property tree state's space can show, and
//! whether what a box paints can. Paint skips a box whose ink (layout's
//! `BoxFragment::ink`, which holds what is in it but the stacked boxes) is
//! outside the cull rect of its state, and all in it but those, which their
//! stacking contexts judge on their own (Blink's `PaintLayerPainter` and
//! `BoxFragmentPainter` checks).
//!
//! A state's cull rect is worked out when paint first asks for it, once a
//! paint: Blink until 2021 mapped the cull rect as paint went down its
//! `PaintLayer`s, as here; it now keeps one on each, worked out before
//! paint (`CullRectUpdater`). Each of the state's clips, out from the
//! innermost, is mapped into its space and cuts it, up to one outside a
//! transform the compositor moves without paint: what is under that one
//! may show anywhere in the clip (Blink expands the cull rect there,
//! `CullRect::ApplyScrollTranslation`; here nothing cuts it). Nor past the
//! output clip of a filter that moves pixels: what is under the filter may
//! be drawn into it (Blink's `ShouldUseInfiniteCullRect`).
//!
//! A stacking context taken whole from the last paint must judge its boxes
//! as it did: each cull rect it judged them at is the same now ([`Judged`]).
//! A state's cull rect is worked out from its nodes' values alone, so one
//! whose nodes, and those they are under, are as they were last paint has
//! the same ([`Changes`]): only the others are worked out again to compare.

use gfx::{RectF, Transform};
use layout::BoxFragment;
use rustc_hash::FxHashMap;

use crate::property_trees::{
    ClipNodeId, EffectNode, EffectNodeId, PropertyTreeState, PropertyTrees, TransformNodeId,
};
use crate::{FragmentProperties, PrePaint, composited_scrollers, composited_sticky};

/// How far past a box's ink, in device pixels, paint may draw what it
/// records for it: it snaps edges and widths to them after layout placed
/// them in CSS px. A box's edge moves to the nearest, half a pixel; an
/// outline's rect and offset each do, and its width rounds up to a whole
/// pixel; a decoration's line takes three roundings of its offset (the
/// ascent's, the gap's, `text-underline-offset`'s) and its thickness's.
pub(crate) const SNAP_SLACK: f32 = 3.0;

/// The cull rects of one paint's states, each worked out the first time it
/// is asked for: the same state, the same rect, all through a paint.
#[derive(Default)]
pub(crate) struct CullRects {
    /// For each transform node, whether the compositor moves what is under
    /// it without paint: worked out for the first state under a clip.
    moves: Option<Vec<bool>>,
    by_state: FxHashMap<PropertyTreeState, Option<RectF>>,
}

impl CullRects {
    /// With what the compositor moves worked out already
    /// ([`moved_by_compositor`]).
    pub(crate) fn with_moves(moves: Vec<bool>) -> Self {
        Self {
            moves: Some(moves),
            by_state: FxHashMap::default(),
        }
    }

    /// `state`'s cull rect, in its transform's space; `None` if nothing
    /// cuts it.
    pub(crate) fn of(&mut self, trees: &PropertyTrees, state: PropertyTreeState) -> Option<RectF> {
        if state.clip == ClipNodeId(0) {
            return None;
        }
        if let Some(&rect) = self.by_state.get(&state) {
            return rect;
        }
        let moves = self.moves.get_or_insert_with(|| moved_by_compositor(trees));
        let rect = cull_rect(trees, moves, state);
        self.by_state.insert(state, rect);
        rect
    }
}

/// For each transform node, whether the compositor moves it without paint:
/// the scroll translation of a container that is a layer, the translation
/// of a sticky box it moves, a box fixed to the main frame's viewport (kept
/// in place as it scrolls the viewport). Asked of the trees as the
/// compositor asks them: the scroll and sticky offsets don't change it.
pub(crate) fn moved_by_compositor(trees: &PropertyTrees) -> Vec<bool> {
    let scrollers = composited_scrollers(trees);
    let mut moves = composited_sticky(trees, &scrollers);
    for (moved, node) in moves.iter_mut().zip(&trees.transform) {
        *moved |= node.fixed;
    }
    for (id, node) in trees.scroll_nodes() {
        if scrollers[id.0] {
            moves[node.scroll_translation.0] = true;
        }
    }
    moves
}

/// `state`'s cull rect (see the module).
fn cull_rect(trees: &PropertyTrees, moves: &[bool], state: PropertyTreeState) -> Option<RectF> {
    // The output clips of the filters around it that move pixels, from
    // each of which on nothing cuts. Each is one of its clips: a filter is
    // the containing block of what is positioned in it. Were one not,
    // nothing would tell which clips come before the filter: none does.
    let mut outputs: Vec<ClipNodeId> = Vec::new();
    let mut effect = Some(state.effect);
    while let Some(id) = effect {
        let node = &trees.effect[id.0];
        if moves_pixels(node) {
            outputs.push(node.output_clip);
        }
        effect = node.parent;
    }
    let mut rect: Option<RectF> = None;
    // Whether the clips still cut: none past an output clip or a moving
    // transform has.
    let mut cutting = true;
    // The transform node the clips so far are in, and the matrix from the
    // state's space into its.
    let (mut at, mut to_at) = (state.transform, Transform::IDENTITY);
    let mut clip = state.clip;
    loop {
        if outputs.contains(&clip) {
            outputs.retain(|&output| output != clip);
            cutting = false;
        }
        let node = &trees.clip[clip.0];
        let Some(parent) = node.parent else {
            break;
        };
        // Up to the clip's space, through no transform the compositor
        // moves; a clip in a space not around the state's cuts no more.
        while cutting && at != node.transform {
            let transform = &trees.transform[at.0];
            match transform.parent {
                Some(parent) if !moves[at.0] => {
                    to_at = transform.matrix.then(&to_at);
                    at = parent;
                }
                _ => cutting = false,
            }
        }
        if cutting && let Some(clip_rect) = node.rect {
            match unmap(&to_at, clip_rect) {
                Some(cut) => rect = Some(rect.map_or(cut, |rect| rect.intersect(&cut))),
                None => cutting = false,
            }
        }
        if !cutting && outputs.is_empty() {
            break;
        }
        clip = parent;
    }
    if outputs.is_empty() { rect } else { None }
}

/// Whether `effect` has a filter that moves pixels: nothing outside its
/// output clip cuts what is under it.
fn moves_pixels(effect: &EffectNode) -> bool {
    effect
        .filter
        .as_ref()
        .is_some_and(|filter| filter.reach() > 0.0)
}

/// What a paint's states' cull rects are worked out from, node by node: the
/// values of each that [`cull_rect`] reads. Kept from a paint for the
/// next, which tells by its own which nodes changed.
#[derive(Default)]
pub(crate) struct CullInputs {
    /// Each transform node's parent, its matrix, and whether the compositor
    /// moves it without paint.
    transform: Vec<(Option<TransformNodeId>, Transform, bool)>,
    /// Each clip node's parent, the space it is in and its rect.
    clip: Vec<(Option<ClipNodeId>, TransformNodeId, Option<RectF>)>,
    /// Each effect node's parent, whether its filter moves pixels, and its
    /// output clip.
    effect: Vec<(Option<EffectNodeId>, bool, ClipNodeId)>,
}

impl CullInputs {
    /// Those of `trees`, the compositor moving the transform nodes `moves`
    /// says.
    pub(crate) fn of(trees: &PropertyTrees, moves: &[bool]) -> Self {
        Self {
            transform: trees
                .transform
                .iter()
                .zip(moves)
                .map(|(node, &moved)| (node.parent, node.matrix, moved))
                .collect(),
            clip: trees
                .clip
                .iter()
                .map(|node| (node.parent, node.transform, node.rect))
                .collect(),
            effect: trees
                .effect
                .iter()
                .map(|node| (node.parent, moves_pixels(node), node.output_clip))
                .collect(),
        }
    }
}

/// Which nodes are not as they were in the last paint, or are under one
/// that isn't: a state of none of them has the cull rect it had then.
/// (Blink marks the layers whose property nodes changed as it builds them,
/// `CullRectUpdater::PaintPropertiesChanged`; here paint compares, without
/// a mark to set wherever a node is written.)
#[derive(Default)]
pub(crate) struct Changes {
    transform: Vec<bool>,
    clip: Vec<bool>,
    effect: Vec<bool>,
}

impl Changes {
    /// Those of `new` against `old`.
    pub(crate) fn between(old: &CullInputs, new: &CullInputs) -> Self {
        Self {
            transform: changed(&old.transform, &new.transform, |node| node.0.map(|id| id.0)),
            clip: changed(&old.clip, &new.clip, |node| node.0.map(|id| id.0)),
            effect: changed(&old.effect, &new.effect, |node| node.0.map(|id| id.0)),
        }
    }

    /// Whether `state`'s cull rect may be other than it was in the last
    /// paint: any with no last paint to compare with.
    pub(crate) fn touch(&self, state: PropertyTreeState) -> bool {
        let at = |changed: &[bool], index: usize| changed.get(index).copied().unwrap_or(true);
        at(&self.transform, state.transform.0)
            || at(&self.clip, state.clip.0)
            || at(&self.effect, state.effect.0)
    }
}

/// For each of `new`'s nodes, whether it or one it is under is not as it
/// was in `old`. A node comes after its parent (pre-paint gives it a
/// place after it), so its parent's is known by then; were it not, the
/// node would count as changed.
fn changed<T: PartialEq>(old: &[T], new: &[T], parent: impl Fn(&T) -> Option<usize>) -> Vec<bool> {
    let mut changed: Vec<bool> = Vec::with_capacity(new.len());
    for (index, node) in new.iter().enumerate() {
        let own = old.get(index) != Some(node);
        let under = parent(node).is_some_and(|parent| changed.get(parent).copied().unwrap_or(true));
        changed.push(own || under);
    }
    changed
}

/// The rect around `rect`, in the space `to` maps into, mapped back to the
/// space it maps from (Blink's `CullRect::ApplyTransform`); `None` if `to`
/// flattens that space, which nothing maps back.
fn unmap(to: &Transform, rect: RectF) -> Option<RectF> {
    match to.as_translation() {
        Some(by) => Some(rect.offset(-by.x, -by.y)),
        None => Some(to.inverse()?.map_rect(rect)),
    }
}

/// The state `fragment`, painted at `local`, is judged in: `local`, but
/// outside a filter of its own that moves pixels, as far as which layout
/// already grew its ink.
pub(crate) fn judged_state(
    trees: &PropertyTrees,
    fragment: &BoxFragment,
    local: PropertyTreeState,
) -> PropertyTreeState {
    // A box with a `filter` has an effect node of its own: pre-paint makes
    // one for any.
    if fragment.style.rare.filter.is_empty() {
        return local;
    }
    let effect = &trees.effect[local.effect.0];
    match (&effect.filter, effect.parent) {
        (Some(filter), Some(parent)) if filter.reach() > 0.0 => PropertyTreeState {
            effect: parent,
            ..local
        },
        _ => local,
    }
}

/// How paint judged a box: in which state, at that state's cull rect
/// (`None` if nothing cuts it), and whether nothing the box paints, nor
/// what is in it but what is stacked, can show there.
pub(crate) struct Judgment {
    pub(crate) state: PropertyTreeState,
    pub(crate) cull: Option<RectF>,
    pub(crate) culled: bool,
}

/// Judges `fragment`, painted at `properties`: culled if its ink, with what
/// snapping may add, is outside the cull rect of the state it is judged in.
pub(crate) fn judge(
    pre: &PrePaint,
    rects: &mut CullRects,
    fragment: &BoxFragment,
    properties: &FragmentProperties,
) -> Judgment {
    let state = judged_state(&pre.trees, fragment, properties.local);
    let cull = rects.of(&pre.trees, state);
    let culled = cull.is_some_and(|cull| {
        let (at, ink) = (properties.offset, fragment.ink);
        let slack = SNAP_SLACK / pre.device_scale_factor;
        let (x0, y0) = (at.x + ink.x - slack, at.y + ink.y - slack);
        let (x1, y1) = (at.x + ink.right() + slack, at.y + ink.bottom() + slack);
        // An empty cull rect shows nothing; a NaN culls nothing.
        cull.is_empty() || x1 <= cull.x || cull.right() <= x0 || y1 <= cull.y || cull.bottom() <= y0
    });
    Judgment {
        state,
        cull,
        culled,
    }
}

/// A cull rect a stacking context judged boxes of its own at, with its
/// state: not that of a state under no clip, which nothing ever cuts. A
/// paint keeps them in paint order, as it does its items: a stacking
/// context's own, and those of the ones in it, are in a row (Blink keeps
/// its subsequences so, `PaintController`'s `SubsequencesData`). Painting
/// it again judges its boxes the same while each is the same, and so
/// paints what it did. It goes by the same, not by whether what it culled
/// stays culled: a box it painted may be culled by a cull rect that moved,
/// and taking it whole would keep items painting anew doesn't give. (Blink
/// keeps the cull rect of a layer and repaints the layer when it changes,
/// `CullRectUpdater`'s `SetFragmentCullRect`; but not a layer that was
/// fully painted, those items too, unless it checks what it takes against
/// painting anew, its under-invalidation checking. Here debug builds and
/// the tests always check. A layer's boxes are judged at its cull rect;
/// here a stacking context's are judged in their states.)
pub(crate) type Judged = (PropertyTreeState, Option<RectF>);

/// Adds the cull rect `judgment` was made at to a paint's, `judged`, in
/// which the stacking context judging it has those from `from` on. Not if
/// the last of those is in the same state, the boxes in a row being mostly
/// in the state of the one before: a state may be there twice, at the same
/// rect (a paint has one for each).
pub(crate) fn keep(judged: &mut Vec<Judged>, from: usize, judgment: &Judgment) {
    if judgment.state.clip == ClipNodeId(0)
        || judged
            .get(from..)
            .and_then(<[Judged]>::last)
            .is_some_and(|&(state, _)| state == judgment.state)
    {
        return;
    }
    judged.push((judgment.state, judgment.cull));
}
