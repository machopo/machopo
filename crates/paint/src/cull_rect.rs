//! `blink::CullRect`: what of a property tree state's space can show, and
//! whether what a box paints can. Paint skips a box whose ink (layout's
//! `BoxFragment::ink`, which holds what is in it but the stacked boxes) is
//! outside the cull rect of its state, and all in it but those, which their
//! stacking contexts judge on their own (Blink's `PaintLayerPainter` and
//! `BoxFragmentPainter` checks); and a line of one it paints whose ink is
//! outside the cull rect of the box's contents' state ([`LineCull`]).
//!
//! A state's cull rect is worked out when paint first asks for it, once a
//! paint: Blink until 2021 mapped the cull rect as paint went down its
//! `PaintLayer`s, as here; it now keeps one on each, worked out before
//! paint (`CullRectUpdater`). Each of the state's clips, out from the
//! innermost, is mapped into its space and cuts it, up to one outside a
//! transform the compositor moves without paint: what is under that one
//! may show anywhere in the clip. Where the compositor scrolls a scroller
//! (a container that is a layer, or the frame's viewport, which it scrolls
//! with no node), paint records what is in it as far as a rect around its
//! scrollport, kept where it was worked out until the scroller is scrolled
//! far enough to show what it doesn't record ([`ScrollRecords`]): that
//! rect cuts, and nothing outside the scroller does, but what is outside,
//! hiding all of the container, empties it (Blink's
//! `CullRect::ApplyScrollTranslation`). Nothing past another transform the
//! compositor moves (a sticky box's, a box fixed to the main frame's
//! viewport) cuts. Nor past the output clip of a filter that moves pixels:
//! what is under the filter may be drawn into it (Blink's
//! `ShouldUseInfiniteCullRect`).
//!
//! A stacking context taken whole from the last paint must judge its boxes
//! as it did: each cull rect it judged them at is the same now ([`Judged`]).
//! A state's cull rect is worked out from its nodes' values and the
//! records cutting it alone, so one whose nodes, and those they are under,
//! are as they were last paint has the same ([`Changes`]): only the others
//! are worked out again to compare.

use gfx::{NodeIdHashMap, PointF, RectF, SizeF, Transform};
use layout::{BoxFragment, LineFragment, ScrollOffsets};
use rustc_hash::FxHashMap;

use crate::property_trees::{
    ClipNodeId, EffectNode, EffectNodeId, PropertyTreeState, PropertyTrees, ScrollNode,
    TransformNodeId,
};
use crate::{FragmentProperties, PrePaint, composited_scrollers, composited_sticky};

/// How far past a box's ink, in device pixels, paint may draw what it
/// records for it: it snaps edges and widths to them after layout placed
/// them in CSS px. A box's edge moves to the nearest, half a pixel; an
/// outline's rect and offset each do, and its width rounds up to a whole
/// pixel; a decoration's line takes three roundings of its offset (the
/// ascent's, the gap's, `text-underline-offset`'s) and its thickness's.
pub(crate) const SNAP_SLACK: f32 = 3.0;

/// How far past a scroller's scrollport paint records what is in it, in
/// CSS px of the root's space (Blink's `kCullRectPixelDistanceToExpand`,
/// its default: Blink's space is in device pixels, and
/// `CullRectUpdater`'s `ExpansionRatio` multiplies it by the device pixel
/// ratio, making it CSS px).
const DISTANCE_TO_EXPAND: f32 = 4000.0;

/// How far a scroller is to be scrolled from where its record was worked
/// out, and how much farther a new record is to reach, for paint to
/// record anew, in CSS px of its content's space (Blink's
/// `kCullRectChangedEnoughDistance`, and `kSmallScrollerChangedEnoughDistance`
/// for a small scroller: the same).
const CHANGED_ENOUGH: f32 = 512.0;

/// The least a record reaches past the scrollport: twice that, so that
/// what isn't recorded doesn't scroll into the scrollport before paint
/// records again (`MinimumLocalPixelDistanceToExpand`).
const MIN_EXPANSION: f32 = 2.0 * CHANGED_ENOUGH;

/// A scrollport no larger, in CSS px², is a small scroller's, whose record
/// reaches only the least past it (`kSmallScrollerArea`): one of many on a
/// page, each recording little.
const SMALL_SCROLLER_AREA: f32 = 100_000.0;

/// Past this, the distance scaled into a scroller's content's space is
/// taken for a nearly flat transform's, and not scaled (Blink's
/// `kReasonablePixelLimit`, `LayoutUnit::kIntMax`).
const REASONABLE_PIXEL_LIMIT: f32 = 33_554_431.0;

/// The frame's viewport, which the compositor scrolls with no scroll node
/// (Blink's `LayoutView` as a scroller): paint records the document around
/// it as it does the content of a container that is a layer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub size: SizeF,
    /// The document's scrollable overflow's size (`layout::document_size`).
    pub document: SizeF,
    /// The scroll origin, which its offsets are from
    /// (`layout::document_origin`).
    pub origin: PointF,
    /// Whether the user can scroll each axis.
    pub user_scrollable_x: bool,
    pub user_scrollable_y: bool,
    /// Whether it is the main frame's: never a small scroller (Blink's
    /// `IsSmallScroller` leaves out the root scroller, the main frame's).
    /// An out-of-process child frame's may be one.
    pub main_frame: bool,
}

/// A scroller the compositor scrolls without paint, as its record is worked
/// out (what Blink's cull rect reads of a `ScrollPaintPropertyNode`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Scroller {
    /// The scrollport at offset zero, in the content's space (where the
    /// container is in the space it is in).
    port: RectF,
    /// The scrollable overflow, in the content's space.
    contents: RectF,
    /// Whether its record reaches past the scrollport: the user can scroll
    /// it, and there is something to scroll (`CullRect::CanExpandForScroll`).
    /// One that doesn't is recorded where its scrollport is, and anew
    /// wherever it is scrolled.
    expands: bool,
    /// How far past the scrollport its record reaches, before that is shared
    /// between the axes, and kept to the least and within how far each
    /// scrolls (`LocalPixelDistanceToExpand`).
    distance: f32,
}

impl Scroller {
    /// The container of scroll node `node`, in `trees`: a small one reaches
    /// the least; another, the distance scaled as the root's space is into
    /// its content's (Blink keeps that to the least here too, which
    /// [`Self::outsets`] does on each axis).
    fn of_node(trees: &PropertyTrees, node: &ScrollNode) -> Self {
        let port = node.container;
        let distance = if is_small(port.size()) {
            MIN_EXPANSION
        } else {
            let scaled =
                DISTANCE_TO_EXPAND * minimum_scale_from_root(trees, node.scroll_translation);
            // NaN too.
            if scaled <= REASONABLE_PIXEL_LIMIT {
                scaled
            } else {
                DISTANCE_TO_EXPAND
            }
        };
        Self::new(
            port,
            node.contents,
            node.origin,
            node.user_scrollable_x || node.user_scrollable_y,
            distance,
        )
    }

    /// The frame's viewport: in the root's space, a small scroller only if
    /// it isn't the main frame's.
    fn of_viewport(viewport: &Viewport) -> Self {
        let distance = if !viewport.main_frame && is_small(viewport.size) {
            MIN_EXPANSION
        } else {
            DISTANCE_TO_EXPAND
        };
        Self::new(
            RectF::from_size(viewport.size),
            viewport.document,
            viewport.origin,
            viewport.user_scrollable_x || viewport.user_scrollable_y,
            distance,
        )
    }

    /// The scrollport `port`, the scrollable overflow `contents` reaching
    /// `origin` left and up past it, the user scrolling it if
    /// `user_scrollable`.
    fn new(
        port: RectF,
        contents: SizeF,
        origin: PointF,
        user_scrollable: bool,
        distance: f32,
    ) -> Self {
        let contents = RectF::new(
            port.x - origin.x,
            port.y - origin.y,
            contents.width,
            contents.height,
        );
        Self {
            port,
            contents,
            expands: user_scrollable
                && (contents.width > port.width || contents.height > port.height),
            distance,
        }
    }

    /// How far past the scrollport its record reaches on each axis: the
    /// distance, half on each if both scroll (a record too large is slow to
    /// paint and composite), what one can't use going to the other; no less
    /// than the least, no more than how far the axis scrolls.
    fn outsets(&self) -> (f32, f32) {
        if !self.expands {
            return (0.0, 0.0);
        }
        let range_x = (self.contents.width - self.port.width).max(0.0);
        let range_y = (self.contents.height - self.port.height).max(0.0);
        let mut x = if range_x > 0.0 { self.distance } else { 0.0 };
        let mut y = if range_y > 0.0 { self.distance } else { 0.0 };
        if x > 0.0 && y > 0.0 {
            x /= 2.0;
            y /= 2.0;
            if x > range_x {
                y += x - range_x;
            }
            if y > range_y {
                x += y - range_y;
            }
        }
        (
            x.max(MIN_EXPANSION).min(range_x),
            y.max(MIN_EXPANSION).min(range_y),
        )
    }

    /// What paint records scrolled to `offset` (from the scroll origin):
    /// the scrollport there, grown by [`Self::outsets`] and cut to the
    /// scrollable overflow (`CullRect::ApplyScrollTranslation`).
    fn record_at(&self, offset: PointF) -> Recorded {
        let port = self.port.offset(offset.x, offset.y);
        let (x, y) = self.outsets();
        let c = &self.contents;
        let (left, top) = (port.x - x, port.y - y);
        let (right, bottom) = (port.right() + x, port.bottom() + y);
        let edges = [
            left <= c.x,
            top <= c.y,
            right >= c.right(),
            bottom >= c.bottom(),
        ];
        // One that doesn't expand is its scrollport, not cut (Blink's,
        // which `ChangedEnough` then compares whole).
        let rect = if self.expands {
            let (left, top) = (left.max(c.x), top.max(c.y));
            let (right, bottom) = (right.min(c.right()), bottom.min(c.bottom()));
            if right > left && bottom > top {
                RectF::new(left, top, right - left, bottom - top)
            } else {
                RectF::default()
            }
        } else {
            port
        };
        Recorded {
            scroller: *self,
            offset,
            rect,
            expanded: (x > 0.0, y > 0.0),
            edges,
        }
    }
}

/// Whether a scrollport of `size` is a small scroller's
/// ([`SMALL_SCROLLER_AREA`]).
fn is_small(size: SizeF) -> bool {
    size.width * size.height <= SMALL_SCROLLER_AREA
}

/// How much a unit square of the root's space is at least across in
/// `node`'s space (Blink's
/// `GeometryMapper::SourceToDestinationApproximateMinimumScale`); 1 if
/// `node`'s space flattens the root's.
fn minimum_scale_from_root(trees: &PropertyTrees, node: TransformNodeId) -> f32 {
    let Some(to_root) = trees.to_ancestor(node, TransformNodeId(0)) else {
        return 1.0;
    };
    let to_root = trees.transform[0].matrix.then(&to_root);
    if to_root.as_translation().is_some() {
        return 1.0;
    }
    match to_root.inverse_2d_projection() {
        Some(from_root) => {
            let unit = from_root.map_rect(RectF::new(0.0, 0.0, 1.0, 1.0));
            unit.width.min(unit.height)
        }
        None => 1.0,
    }
}

/// Where paint records what a scroller shows (Blink's contents cull rect of
/// its `PaintLayer`), and the offset it was worked out at
/// (`LastCullRectUpdateScrollPosition`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Recorded {
    scroller: Scroller,
    offset: PointF,
    /// In the content's space.
    rect: RectF,
    /// Whether it reaches past the scrollport on each axis.
    expanded: (bool, bool),
    /// Which edges of the scrollable overflow it reaches: left, top, right,
    /// bottom. Told as it is cut: its own edges are sums, which may round.
    edges: [bool; 4],
}

impl Recorded {
    /// The record to make instead, the scroller scrolled to `offset`, if
    /// any: scrolled far enough toward what this doesn't record, to where
    /// the record reaches far enough past this one, or to an edge of the
    /// scrollable overflow this doesn't. One that doesn't expand, anywhere
    /// else.
    fn moved_to(&self, offset: PointF) -> Option<Self> {
        if !self.scrolled_far_enough(offset) {
            return None;
        }
        Some(self.scroller.record_at(offset)).filter(|record| record.changed_enough(self))
    }

    /// Whether scrolled to `offset`, it may show what this doesn't record
    /// (`CullRect::HasScrolledEnough`): on an axis as far as a new record is
    /// to reach past this one, toward an edge of the scrollable overflow
    /// this doesn't reach.
    fn scrolled_far_enough(&self, offset: PointF) -> bool {
        let (dx, dy) = (offset.x - self.offset.x, offset.y - self.offset.y);
        if !self.scroller.expands {
            return dx != 0.0 || dy != 0.0;
        }
        if dx.abs() < CHANGED_ENOUGH && dy.abs() < CHANGED_ENOUGH {
            return false;
        }
        let [left, top, right, bottom] = self.edges;
        (dx < 0.0 && !left) || (dx > 0.0 && !right) || (dy < 0.0 && !top) || (dy > 0.0 && !bottom)
    }

    /// Whether this record, worked out in place of `old`, is to replace it
    /// (`CullRect::ChangedEnough`): it moved on an axis it doesn't reach
    /// past the scrollport on, or reaches far enough past `old`, or reaches
    /// an edge of the scrollable overflow `old` doesn't (scrolling that way
    /// would never show far enough more).
    fn changed_enough(&self, old: &Self) -> bool {
        let (new, was) = (&self.rect, &old.rect);
        if was.is_empty() && new.is_empty() {
            return false;
        }
        if !self.expanded.0 && (new.x != was.x || new.width != was.width) {
            return true;
        }
        if !self.expanded.1 && (new.y != was.y || new.height != was.height) {
            return true;
        }
        if contains(was, new) {
            return false;
        }
        if was.is_empty() {
            return true;
        }
        let threshold = RectF::new(
            was.x - CHANGED_ENOUGH,
            was.y - CHANGED_ENOUGH,
            was.width + 2.0 * CHANGED_ENOUGH,
            was.height + 2.0 * CHANGED_ENOUGH,
        );
        if !contains(&threshold, new) {
            return true;
        }
        self.edges
            .iter()
            .zip(&old.edges)
            .any(|(&reaches, &reached)| reaches && !reached)
    }
}

/// Whether `outer` holds all of `inner`.
fn contains(outer: &RectF, inner: &RectF) -> bool {
    outer.x <= inner.x
        && outer.y <= inner.y
        && inner.right() <= outer.right()
        && inner.bottom() <= outer.bottom()
}

/// Where paint records what each scroller the compositor scrolls shows:
/// its record, kept from paint to paint until it is scrolled far enough
/// (Blink's contents cull rects, updated by `CullRectUpdater` on scroll).
/// One record for all a container shows: a stacking context it judges
/// boxes of, painted again, finds the same unless the record changed.
#[derive(Default, Clone)]
pub(crate) struct ScrollRecords {
    /// Those of the containers that are layers, by element.
    containers: NodeIdHashMap<Recorded>,
    viewport: Option<Recorded>,
}

impl ScrollRecords {
    /// The records for the containers in `trees` that are layers
    /// (`composited`, by scroll node), scrolled to `offsets` (by element;
    /// none: the scroll origin), and for the frame's `viewport` if one,
    /// with its offset: each kept unless it moved there
    /// ([`Recorded::moved_to`]); one new, or of a scroller whose bounds
    /// changed, worked out where it is (Blink repaints a scroller whose
    /// scroll node changed, updating its cull rect where it is). Whether any
    /// changed.
    pub(crate) fn update(
        &mut self,
        trees: &PropertyTrees,
        composited: &[bool],
        offsets: &ScrollOffsets,
        viewport: Option<(&Viewport, PointF)>,
    ) -> bool {
        let mut changed = false;
        let mut kept = |old: Option<Recorded>, scroller: Scroller, offset: PointF| match old {
            Some(old) if old.scroller == scroller => match old.moved_to(offset) {
                Some(record) => {
                    changed = true;
                    record
                }
                None => old,
            },
            _ => {
                changed = true;
                scroller.record_at(offset)
            }
        };
        let mut containers = NodeIdHashMap::default();
        for (id, node) in trees.scroll_nodes() {
            if composited.get(id.0).copied().unwrap_or(false) {
                let offset = offsets.get(&node.element).copied().unwrap_or_default();
                let old = self.containers.remove(&node.element);
                containers.insert(
                    node.element,
                    kept(old, Scroller::of_node(trees, node), offset),
                );
            }
        }
        let viewport = viewport
            .map(|(viewport, offset)| kept(self.viewport, Scroller::of_viewport(viewport), offset));
        // Those of scrollers no longer there, or no longer layers, go.
        let gone = !self.containers.is_empty() || (self.viewport.is_some() && viewport.is_none());
        self.containers = containers;
        self.viewport = viewport;
        changed || gone
    }

    /// What the records cut in `trees`, whose containers that are layers
    /// are `composited`: a container's, only if its record was worked out
    /// for it as it is there (not if no [`Self::update`] came before this
    /// paint; then nothing past it cuts).
    pub(crate) fn expansions(&self, trees: &PropertyTrees, composited: &[bool]) -> Expansions {
        let mut list: Vec<(TransformNodeId, Expanded)> = Vec::new();
        if let Some(viewport) = &self.viewport {
            list.push((
                TransformNodeId(0),
                Expanded {
                    rect: viewport.rect,
                    container: None,
                },
            ));
        }
        for (id, node) in trees.scroll_nodes() {
            if !composited.get(id.0).copied().unwrap_or(false) {
                continue;
            }
            let Some(record) = self.containers.get(&node.element) else {
                continue;
            };
            if record.scroller == Scroller::of_node(trees, node) {
                let outside = PropertyTreeState {
                    transform: node.transform,
                    clip: node.clip,
                    effect: node.effect,
                };
                list.push((
                    node.scroll_translation,
                    Expanded {
                        rect: record.rect,
                        container: Some((node.container, outside)),
                    },
                ));
            }
        }
        list.sort_by_key(|(id, _)| id.0);
        Expansions { list }
    }
}

/// What the scrollers' records cut in one paint, by the transform node
/// they cut at: a container's at its scroll translation, the viewport's at
/// the root. In order of the nodes.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Expansions {
    list: Vec<(TransformNodeId, Expanded)>,
}

impl Expansions {
    fn at(&self, node: TransformNodeId) -> Option<&Expanded> {
        self.list
            .binary_search_by_key(&node.0, |(id, _)| id.0)
            .ok()
            .and_then(|index| self.list.get(index))
            .map(|(_, expanded)| expanded)
    }
}

/// A scroller's record as it cuts.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Expanded {
    /// In the content's space.
    rect: RectF,
    /// A container's padding box and the state it is in (none for the
    /// viewport): what cuts there, hiding all of it, hides all it shows.
    container: Option<(RectF, PropertyTreeState)>,
}

/// The cull rects of one paint's states, each worked out the first time it
/// is asked for: the same state, the same rect, all through a paint.
pub(crate) struct CullRects<'e> {
    /// For each transform node, whether the compositor moves what is under
    /// it without paint: worked out for the first state asked for.
    moves: Option<Vec<bool>>,
    expansions: &'e Expansions,
    by_state: FxHashMap<PropertyTreeState, Option<RectF>>,
}

impl<'e> CullRects<'e> {
    /// Cut by `expansions` where the compositor scrolls.
    pub(crate) fn new(expansions: &'e Expansions) -> Self {
        Self {
            moves: None,
            expansions,
            by_state: FxHashMap::default(),
        }
    }

    /// With what the compositor moves worked out already
    /// ([`moved_by_compositor`]).
    pub(crate) fn with_moves(moves: Vec<bool>, expansions: &'e Expansions) -> Self {
        Self {
            moves: Some(moves),
            ..Self::new(expansions)
        }
    }

    /// What cuts where the compositor scrolls: for debug builds' check of
    /// what paint recorded.
    #[cfg(debug_assertions)]
    pub(crate) fn expansions(&self) -> &'e Expansions {
        self.expansions
    }

    /// `state`'s cull rect, in its transform's space; `None` if nothing
    /// cuts it.
    pub(crate) fn of(&mut self, trees: &PropertyTrees, state: PropertyTreeState) -> Option<RectF> {
        // Under no clip, only the viewport's record may cut: what a
        // container shows is under its overflow clip.
        if state.clip == ClipNodeId(0) && self.expansions.at(TransformNodeId(0)).is_none() {
            return None;
        }
        if let Some(&rect) = self.by_state.get(&state) {
            return rect;
        }
        let rect = self.cull_rect(trees, state);
        self.by_state.insert(state, rect);
        rect
    }

    /// Whether the compositor moves transform node `node` without paint.
    fn moved(&mut self, trees: &PropertyTrees, node: TransformNodeId) -> bool {
        self.moves
            .get_or_insert_with(|| moved_by_compositor(trees))
            .get(node.0)
            .copied()
            .unwrap_or(false)
    }

    /// `state`'s cull rect (see the module).
    fn cull_rect(&mut self, trees: &PropertyTrees, state: PropertyTreeState) -> Option<RectF> {
        // The output clips of the filters around it that move pixels, from
        // each of which on nothing cuts. Each is one of its clips: a filter
        // is the containing block of what is positioned in it. Were one
        // not, nothing would tell which clips come before the filter: none
        // does.
        let mut outputs: Vec<ClipNodeId> = Vec::new();
        let mut effect = Some(state.effect);
        while let Some(id) = effect {
            let node = &trees.effect[id.0];
            if moves_pixels(node) {
                outputs.push(node.output_clip);
            }
            effect = node.parent;
        }
        let mut walk = Walk {
            rect: None,
            cutting: true,
            at: state.transform,
            to_at: Transform::IDENTITY,
        };
        let mut clip = state.clip;
        loop {
            if outputs.contains(&clip) {
                outputs.retain(|&output| output != clip);
                walk.cutting = false;
            }
            let node = &trees.clip[clip.0];
            let Some(parent) = node.parent else {
                break;
            };
            // Up to the clip's space; a clip in a space not around the
            // state's cuts no more.
            while walk.cutting && walk.at != node.transform {
                self.step(trees, &mut walk);
            }
            if walk.cutting
                && let Some(clip_rect) = node.rect
            {
                match unmap(&walk.to_at, clip_rect) {
                    Some(cut) => walk.cut(cut),
                    None => walk.cutting = false,
                }
            }
            if !walk.cutting && outputs.is_empty() {
                break;
            }
            clip = parent;
        }
        // Past the clips, up to the root, where the viewport's record cuts.
        let root = TransformNodeId(0);
        while walk.cutting && walk.at != root {
            self.step(trees, &mut walk);
        }
        if walk.cutting
            && let Some(viewport) = self.expansions.at(root)
            && let Some(cut) = unmap(&walk.to_at, viewport.rect)
        {
            walk.cut(cut);
        }
        if outputs.is_empty() { walk.rect } else { None }
    }

    /// `walk` one transform node up, through one the compositor doesn't
    /// move. At one it moves, nothing past it cuts, but the record of the
    /// scroller it scrolls, if one: or nothing at all, what cuts outside
    /// the scroller hiding all of its container.
    fn step(&mut self, trees: &PropertyTrees, walk: &mut Walk) {
        let at = walk.at;
        let transform = &trees.transform[at.0];
        let Some(parent) = transform.parent else {
            walk.cutting = false;
            return;
        };
        if !self.moved(trees, at) {
            walk.to_at = transform.matrix.then(&walk.to_at);
            walk.at = parent;
            return;
        }
        walk.cutting = false;
        let Some(&expanded) = self.expansions.at(at) else {
            return;
        };
        let hidden = expanded.container.is_some_and(|(container, outside)| {
            self.of(trees, outside)
                .is_some_and(|outer| outer.intersect(&container).is_empty())
        });
        if hidden {
            walk.cut(RectF::default());
        } else if let Some(cut) = unmap(&walk.to_at, expanded.rect) {
            walk.cut(cut);
        }
    }
}

/// A state's cull rect as it is worked out, from the state's space out.
struct Walk {
    rect: Option<RectF>,
    /// Whether what is farther out still cuts: nothing past an output
    /// clip or a moving transform does.
    cutting: bool,
    /// The transform node reached, and the matrix from the state's space
    /// into its.
    at: TransformNodeId,
    to_at: Transform,
}

impl Walk {
    /// `cut`, in the state's space, cuts the rect.
    fn cut(&mut self, cut: RectF) {
        self.rect = Some(self.rect.map_or(cut, |rect| rect.intersect(&cut)));
    }
}

/// For each transform node, whether the compositor moves it without paint:
/// the scroll translation of a container that is a layer, the translation
/// of a sticky box it moves, a box fixed to the main frame's viewport (kept
/// in place as it scrolls the viewport). Asked of the trees as the
/// compositor asks them: the scroll and sticky offsets don't change it.
pub(crate) fn moved_by_compositor(trees: &PropertyTrees) -> Vec<bool> {
    moved_by_compositor_with(trees, &composited_scrollers(trees))
}

/// [`moved_by_compositor`], the containers that are layers `scrollers`
/// (by scroll node).
pub(crate) fn moved_by_compositor_with(trees: &PropertyTrees, scrollers: &[bool]) -> Vec<bool> {
    let mut moves = composited_sticky(trees, scrollers);
    for (moved, node) in moves.iter_mut().zip(&trees.transform) {
        *moved |= node.fixed;
    }
    for (id, node) in trees.scroll_nodes() {
        if scrollers.get(id.0).copied().unwrap_or(false) {
            moves[node.scroll_translation.0] = true;
        }
    }
    moves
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
/// values of each that [`CullRects::of`] reads, and the records that cut
/// at them. Kept from a paint for the next, which tells by its own which
/// nodes changed.
#[derive(Default)]
pub(crate) struct CullInputs {
    /// Each transform node's parent, 4×4 matrix, flattening & backface flags,
    /// and whether the compositor moves it without paint.
    transform: Vec<(Option<TransformNodeId>, Transform, bool, bool, bool)>,
    /// Each clip node's parent, the space it is in and its rect.
    clip: Vec<(Option<ClipNodeId>, TransformNodeId, Option<RectF>)>,
    /// Each effect node's parent, whether its filter moves pixels, and its
    /// output clip.
    effect: Vec<(Option<EffectNodeId>, bool, ClipNodeId)>,
    expansions: Expansions,
}

impl CullInputs {
    /// Those of `trees`, the compositor moving the transform nodes `moves`
    /// says, the scrollers' records cutting as `expansions` says.
    pub(crate) fn of(trees: &PropertyTrees, moves: &[bool], expansions: &Expansions) -> Self {
        Self {
            transform: trees
                .transform
                .iter()
                .zip(moves)
                .map(|(node, &moved)| {
                    (
                        node.parent,
                        node.matrix,
                        node.flattens_inherited_transform,
                        node.backface_hidden,
                        moved,
                    )
                })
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
            expansions: expansions.clone(),
        }
    }

    /// What its scrollers' records cut.
    pub(crate) fn expansions(&self) -> &Expansions {
        &self.expansions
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
    /// Those of `new` against `old`. A transform node a record cuts at
    /// changed if the record did.
    pub(crate) fn between(old: &CullInputs, new: &CullInputs) -> Self {
        let (was, is) = (&old.expansions, &new.expansions);
        let recut: Vec<usize> = was
            .list
            .iter()
            .chain(&is.list)
            .map(|(id, _)| *id)
            .filter(|&id| was.at(id) != is.at(id))
            .map(|id| id.0)
            .collect();
        Self {
            transform: changed(
                &old.transform,
                &new.transform,
                |node| node.0.map(|id| id.0),
                &recut,
            ),
            clip: changed(&old.clip, &new.clip, |node| node.0.map(|id| id.0), &[]),
            effect: changed(&old.effect, &new.effect, |node| node.0.map(|id| id.0), &[]),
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
/// was in `old`, the nodes at `recut` counting as not. A node comes after
/// its parent (pre-paint gives it a place after it), so its parent's is
/// known by then; were it not, the node would count as changed.
fn changed<T: PartialEq>(
    old: &[T],
    new: &[T],
    parent: impl Fn(&T) -> Option<usize>,
    recut: &[usize],
) -> Vec<bool> {
    let mut changed: Vec<bool> = Vec::with_capacity(new.len());
    for (index, node) in new.iter().enumerate() {
        let own = old.get(index) != Some(node) || recut.contains(&index);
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
        None => {
            let inv = to.inverse_2d_projection()?;
            if inv.has_perspective() {
                let corners = [
                    PointF::new(rect.x, rect.y),
                    PointF::new(rect.right(), rect.y),
                    PointF::new(rect.right(), rect.bottom()),
                    PointF::new(rect.x, rect.bottom()),
                ];
                if corners.iter().any(|&p| inv.map_point_2d(p).is_none()) {
                    return None;
                }
            }
            Some(inv.map_rect(rect))
        }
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

/// Which of a box's lines paint: those whose ink (`LineFragment::ink_top`
/// and `ink_bottom`), with what snapping may add, reaches into the cull
/// rect of the box's contents' state, in the block direction only (Blink's
/// `PaintLineBoxChildItems`: soft wraps and `<br>`s draw past a line's ink
/// in the other). Kept with what the box painted: painted again at the
/// same, its lines paint as they did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum LineCull {
    /// All of them: nothing cuts.
    All,
    /// Those reaching between these, from the box's border box's origin:
    /// the cull rect's edges, the slack added.
    Between { top: f32, bottom: f32 },
}

impl LineCull {
    /// How paint culls the lines of a box painted at `properties`.
    pub(crate) fn of(
        pre: &PrePaint,
        rects: &mut CullRects,
        properties: &FragmentProperties,
    ) -> Self {
        let Some(cull) = rects.of(&pre.trees, properties.contents) else {
            return Self::All;
        };
        // An empty cull rect shows nothing.
        if cull.is_empty() {
            return Self::Between {
                top: f32::INFINITY,
                bottom: f32::NEG_INFINITY,
            };
        }
        let slack = SNAP_SLACK / pre.device_scale_factor;
        let at = properties.offset.y;
        Self::Between {
            top: cull.y - slack - at,
            bottom: cull.bottom() + slack - at,
        }
    }

    /// Whether `line` paints; a NaN culls nothing.
    pub(crate) fn paints(self, line: &LineFragment) -> bool {
        match self {
            Self::All => true,
            Self::Between { top, bottom } => !(line.ink_bottom <= top || bottom <= line.ink_top),
        }
    }
}

/// A cull rect a stacking context judged boxes of its own at, with its
/// state: of every state, one under no clip too (the viewport's record may
/// cut it) and one nothing cuts (a record may come to). A paint keeps them
/// in paint order, as it does its items: a stacking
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

/// Adds a cull rect boxes were judged at (`Judgment`, or a box's lines at
/// its contents' state's), with its state, to a paint's, `judged`, in
/// which the stacking context judging them has those from `from` on. Not
/// if the last of those is in the same state, the boxes in a row being
/// mostly in the state of the one before: a state may be there twice, at
/// the same rect (a paint has one for each).
pub(crate) fn keep(judged: &mut Vec<Judged>, from: usize, (state, cull): Judged) {
    if judged
        .get(from..)
        .and_then(<[Judged]>::last)
        .is_some_and(|&(last, _)| last == state)
    {
        return;
    }
    judged.push((state, cull));
}
