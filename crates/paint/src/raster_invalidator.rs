//! `blink::RasterInvalidator`: what changed in a layer between two paints,
//! as the rects of its space to raster again.
//!
//! Display items are matched across the layer by an id that stays the same
//! across paints (`blink::DisplayItem::Id`): the element they paint, what
//! they paint, the box that painted them and where on its lines
//! (`ItemScope`), and which of those in their chunk they are. Not chunk by
//! chunk, as Blink matches them (`PaintChunk::Id`): which chunks a paint
//! has changes with what it culls (a chunk whose first item is culled, the
//! two on either side of a box culled with its own clip running into one),
//! while the items in them paint where they did. An item that changed,
//! moved, came or went, or whose chunk is now transformed, clipped or faded
//! differently, needs its old and its new rect rastered again; so does one
//! painted before one it was after (matched before the last matched, as
//! Blink's `DisplayItemRasterInvalidator` takes it). An item paint copied
//! unchanged needs no comparing what it paints; the others are compared by
//! it. A chunk whose items paint copied, in order, from one old chunk
//! (`PaintController`'s) under the same transform, clips and opacities
//! paints as it did, and is taken whole, its items neither placed nor
//! compared again, ordered as one.

use std::ops::Range;
use std::sync::Arc;

use compositor_paint::{BlendMode, ImageFilter};
use gfx::{NodeId, Path, RRectF, RectF, Transform};
use rustc_hash::FxHashMap;

use crate::{DisplayItemKind, ItemScope, PaintArtifact, PendingLayer, PropertyTrees};

/// `blink::DisplayItem::Id`: unique in a layer (debug builds check).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ItemId {
    client: Option<NodeId>,
    kind: DisplayItemKind,
    scope: ItemScope,
    /// Its chunk's items with the rest of its id before it: a box's
    /// decoration (each run of it under one state), a text's shadows and
    /// decorations, in a row under one state.
    ordinal: u32,
}

/// How a chunk's items are drawn into the layer: the matrix into its
/// space, the clips between the layer's and the chunk's (each with its
/// matrix, its corners and its paths; none for a mask's, which isn't cut),
/// and the effects around it that the layer paints as groups, inside those
/// the compositor draws it in (each its opacity, its filter, the filter's
/// space's matrix, its blend mode and whether it is isolated: what is in it
/// is masked, away from where the mask is too, or mixed with what it has).
#[derive(Debug, Clone, PartialEq)]
struct ChunkState {
    matrix: Transform,
    clips: Vec<ChunkClip>,
    effects: Vec<ChunkEffect>,
}

impl ChunkState {
    /// How far past an item its effects' filters may draw, in the layer's
    /// space: each one's reach (Blink's `FilterOperations::MapRect`) as
    /// far as its matrix stretches it.
    fn filter_reach(&self) -> f32 {
        self.effects
            .iter()
            .filter_map(|(_, filter, matrix, ..)| {
                let filter = filter.as_ref()?;
                let [a, b, c, d, _, _] = matrix.to_2d_f64();
                let stretch =
                    base::numerics::f32_from_f64((a.abs() + c.abs()).max(b.abs() + d.abs()));
                Some(filter.reach() * stretch)
            })
            .sum()
    }
}

/// An effect of a chunk's: its opacity, its filter, that one's matrix, its
/// blend mode and whether it is isolated.
type ChunkEffect = (f32, Option<ImageFilter>, Transform, BlendMode, bool);

/// A clip of a chunk's: its matrix, its corners and its paths.
type ChunkClip = (Transform, RRectF, Option<Arc<[Path]>>);

#[derive(Debug, Clone, Copy)]
struct PaintedItem {
    id: ItemId,
    /// Into the artifact's items.
    index: usize,
    /// Into the layer's chunks.
    chunk: usize,
    /// What it may touch, in the layer's space, cut by its clips.
    rect: RectF,
}

#[derive(Debug, Clone)]
struct PaintedChunk {
    state: ChunkState,
    /// Into the layer's items.
    items: Range<usize>,
    /// Into the artifact's items.
    artifact_items: Range<usize>,
    /// The chunk of the layer this was painted after, by its artifact,
    /// that it paints as: taken whole from it.
    taken_from: Option<usize>,
}

/// What one layer painted, kept until its next paint to compare with
/// (what Blink's `RasterInvalidator` keeps of the old paint chunks).
#[derive(Debug, Clone)]
pub struct PaintedLayer {
    artifact: Arc<PaintArtifact>,
    chunks: Vec<PaintedChunk>,
    items: Vec<PaintedItem>,
    /// The paint `taken_from` is of.
    after: Option<crate::PaintId>,
}

impl PaintedLayer {
    /// What `layer` of `artifact` paints, in its space.
    pub fn new(artifact: &Arc<PaintArtifact>, trees: &PropertyTrees, layer: &PendingLayer) -> Self {
        Self::painted(artifact, trees, layer, None)
    }

    /// What `layer` of `artifact` paints, painted after `old`, and the
    /// rects to raster again ([`Self::invalidation`]): the chunks it paints
    /// as they were are taken whole from `old`.
    pub fn after(
        artifact: &Arc<PaintArtifact>,
        trees: &PropertyTrees,
        layer: &PendingLayer,
        old: &PaintedLayer,
    ) -> (Self, Vec<RectF>) {
        let painted = Self::painted(artifact, trees, layer, Some(old));
        let invalidation = painted.invalidation(old);
        (painted, invalidation)
    }

    fn painted(
        artifact: &Arc<PaintArtifact>,
        trees: &PropertyTrees,
        layer: &PendingLayer,
        old: Option<&PaintedLayer>,
    ) -> Self {
        let space = layer.space(trees);
        let outside = trees.clip_chain(space.clip).len();
        // The effects the compositor draws the layer in, which it doesn't
        // paint: those up to its own.
        let handed = trees.effect_chain(space.effect).len();
        // What `artifact` copied from `old`'s paint.
        let copied = old.and_then(|old| {
            artifact
                .cached
                .as_ref()
                .filter(|cached| cached.from == old.artifact.id)
                .map(|cached| (old, &cached.indices))
        });
        let mut ordinals: FxHashMap<(Option<NodeId>, DisplayItemKind, ItemScope), u32> =
            FxHashMap::default();
        let mut chunks = Vec::new();
        let mut items = Vec::new();
        let to_root = trees.to_root();
        let backface_culled = trees.backface_culled();
        let from_root = to_root[space.transform.0]
            .inverse_2d_projection()
            .unwrap_or(Transform::IDENTITY);
        let shift = Transform::translate(f64::from(-space.origin.x), f64::from(-space.origin.y));
        let origin = shift.then(&from_root);
        let matrix_of = |transform: crate::TransformNodeId| {
            if transform == space.transform {
                shift
            } else if let Some(rel) = trees.to_ancestor(transform, space.transform) {
                shift.then(&rel)
            } else {
                origin.then(&to_root[transform.0])
            }
        };
        for chunk in &artifact.chunks[layer.chunks.clone()] {
            if backface_culled[chunk.state.transform.0] {
                continue;
            }
            let matrix = matrix_of(chunk.state.transform);
            let is_mask = trees.is_mask(chunk.state.effect);
            let clips: Vec<_> = trees.clip_chain(chunk.state.clip)[outside..]
                .iter()
                .filter(|_| !is_mask)
                .map(|clip| {
                    let node = &trees.clip[clip.0];
                    let rrect = node.rrect().expect("only the root clip has no rect");
                    (matrix_of(node.transform), rrect, node.paths.clone())
                })
                .collect();
            let effects = trees
                .effect_chain(chunk.state.effect)
                .get(handed..)
                .unwrap_or_default()
                .iter()
                .filter_map(|effect| {
                    let node = &trees.effect[effect.0];
                    let mixed = node.blend_mode != BlendMode::SrcOver;
                    (node.opacity < 1.0 || node.filter.is_some() || node.isolated || mixed).then(
                        || {
                            let matrix = matrix_of(node.transform);
                            (
                                node.opacity,
                                node.filter.clone(),
                                matrix,
                                node.blend_mode,
                                node.isolated,
                            )
                        },
                    )
                })
                .collect();
            let state = ChunkState {
                matrix,
                clips,
                effects,
            };
            let (position, start) = (chunks.len(), items.len());
            // Its items copied, in order, from one old chunk, under the
            // same state: that one's, placed as they were.
            let taken_from = copied.and_then(|(old, indices)| {
                let from = indices[chunk.items.start]?;
                let at = old
                    .chunks
                    .binary_search_by_key(&from, |c| c.artifact_items.start)
                    .ok()?;
                let was = &old.chunks[at];
                let len = chunk.items.len();
                (was.artifact_items.len() == len
                    && was.state == state
                    && chunk
                        .items
                        .clone()
                        .zip(from..)
                        .all(|(index, from)| indices[index] == Some(from)))
                .then_some(at)
            });
            match taken_from {
                Some(at) => {
                    let (old, _) = copied.expect("taken from it");
                    let was = &old.chunks[at];
                    items.extend(
                        old.items[was.items.clone()]
                            .iter()
                            .zip(chunk.items.clone())
                            .map(|(item, index)| PaintedItem {
                                index,
                                chunk: position,
                                ..*item
                            }),
                    );
                }
                None => {
                    // Anti-aliasing reaches a pixel past what isn't drawn
                    // on whole pixels.
                    let bleed = if state.matrix.as_translation().is_some() {
                        0.0
                    } else {
                        1.0
                    };
                    let clip = state
                        .clips
                        .iter()
                        .map(|(matrix, rrect, _)| matrix.map_rect(rrect.rect))
                        .reduce(|a, b| a.intersect(&b));
                    let reach = state.filter_reach();
                    ordinals.clear();
                    for index in chunk.items.clone() {
                        let item = &artifact.items[index];
                        let ordinal = ordinals
                            .entry((item.client, item.kind, item.scope))
                            .or_default();
                        let id = ItemId {
                            client: item.client,
                            kind: item.kind,
                            scope: item.scope,
                            ordinal: *ordinal,
                        };
                        #[expect(
                            clippy::arithmetic_side_effects,
                            reason = "one per item of a client: fewer than 2^32"
                        )]
                        {
                            *ordinal += 1;
                        }
                        let mut rect = state.matrix.map_rect(item.visual_rect).inset(-bleed);
                        if let Some(clip) = clip {
                            rect = rect.intersect(&clip);
                        }
                        // What a filter makes of it reaches past it, and
                        // past the clips inside the filter.
                        if reach > 0.0 && !rect.is_empty() {
                            rect = rect.inset(-reach);
                        }
                        items.push(PaintedItem {
                            id,
                            index,
                            chunk: position,
                            rect,
                        });
                    }
                }
            }
            chunks.push(PaintedChunk {
                state,
                items: start..items.len(),
                artifact_items: chunk.items.clone(),
                taken_from,
            });
        }
        #[cfg(debug_assertions)]
        {
            let mut ids = rustc_hash::FxHashSet::default();
            for item in &items {
                assert!(
                    ids.insert(item.id),
                    "two items of the layer have the id {:?}",
                    item.id
                );
            }
        }
        Self {
            artifact: artifact.clone(),
            chunks,
            items,
            after: copied.map(|(old, _)| old.artifact.id),
        }
    }

    /// How many of its chunks it took whole, and how many it has. For
    /// tests.
    pub fn chunks_taken_for_testing(&self) -> (usize, usize) {
        let taken = self
            .chunks
            .iter()
            .filter(|chunk| chunk.taken_from.is_some());
        (taken.count(), self.chunks.len())
    }

    /// The rects of the layer's space to raster again, this having been
    /// painted after `old`: each item that changed, moved, came or went,
    /// where it was and where it is.
    pub fn invalidation(&self, old: &PaintedLayer) -> Vec<RectF> {
        let mut rects: Vec<RectF> = Vec::new();
        let mut push = |rect: RectF| {
            if !rect.is_empty() && rects.last() != Some(&rect) {
                rects.push(rect);
            }
        };
        // The old chunks taken whole, each once: their items are matched
        // with them, and looked at no further.
        let taken = self.after == Some(old.artifact.id);
        let mut took = vec![false; old.chunks.len()];
        let taken_from: Vec<Option<usize>> = self
            .chunks
            .iter()
            .map(|chunk| {
                let at = chunk.taken_from.filter(|_| taken)?;
                (!std::mem::replace(&mut took[at], true)).then_some(at)
            })
            .collect();
        let left = || {
            old.chunks
                .iter()
                .zip(&took)
                .filter(|(_, took)| !**took)
                .flat_map(|(chunk, _)| chunk.items.clone())
        };
        // The other old items, by id: were two the same, the second matches
        // none, and is rastered again where it was.
        let mut old_by_id: FxHashMap<ItemId, usize> = FxHashMap::default();
        for position in left() {
            old_by_id.entry(old.items[position].id).or_insert(position);
        }
        let mut matched = vec![false; old.items.len()];
        // The last item matched that was painted after those before it,
        // in the old paint: one matched before it was painted before.
        let mut last: Option<usize> = None;
        let mut reordered = |at: Range<usize>| {
            if last.is_some_and(|last| at.start < last) {
                true
            } else {
                last = at.end.checked_sub(1).or(last);
                false
            }
        };
        // Whether a new chunk and an old one are drawn the same: the last
        // pair compared, a chunk's items mostly from one.
        let mut same_state: Option<(usize, usize, bool)> = None;
        for (position, chunk) in self.chunks.iter().enumerate() {
            if let Some(at) = taken_from[position] {
                let was = &old.chunks[at];
                if reordered(was.items.clone()) {
                    for (was, item) in old.items[was.items.clone()]
                        .iter()
                        .zip(&self.items[chunk.items.clone()])
                    {
                        push(was.rect);
                        push(item.rect);
                    }
                }
                continue;
            }
            for item in &self.items[chunk.items.clone()] {
                let Some(at) = old_by_id.get(&item.id).copied().filter(|&at| !matched[at]) else {
                    push(item.rect);
                    continue;
                };
                matched[at] = true;
                let was = &old.items[at];
                let state = match same_state {
                    Some((new, old_chunk, same)) if new == item.chunk && old_chunk == was.chunk => {
                        same
                    }
                    _ => {
                        let same = chunk.state == old.chunks[was.chunk].state;
                        same_state = Some((item.chunk, was.chunk, same));
                        same
                    }
                };
                // Its rect follows from the two, so it needs no comparing.
                let same = state
                    && (self
                        .artifact
                        .is_cached_from(item.index, &old.artifact, was.index)
                        || self.artifact.items[item.index] == old.artifact.items[was.index]);
                #[expect(
                    clippy::arithmetic_side_effects,
                    reason = "`at` is an old item's position, below `usize::MAX`"
                )]
                let reordered = reordered(at..at + 1);
                if !same || reordered {
                    push(was.rect);
                    push(item.rect);
                }
            }
        }
        for position in left().filter(|&position| !matched[position]) {
            push(old.items[position].rect);
        }
        rects
    }
}
