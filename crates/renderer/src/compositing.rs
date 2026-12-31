//! Paint's output into the compositor's layers (the end of Blink's
//! `PaintArtifactCompositor`, and its `PropertyTreeManager`): each pending
//! layer becomes a `PictureLayer` (or a remote frame's a `SurfaceLayer`),
//! and the paint property tree nodes the layers are under become the
//! compositor's. A layer keeps its id from one
//! paint to the next, with what it painted, so the compositor rasters again
//! only what changed (Blink's `RasterInvalidator`).

use std::collections::HashMap;
use std::sync::Arc;

use compositor::{
    ClipNode, ClipNodeId, EffectNode, EffectNodeId, ElementId, Layer, LayerId, LayerProperties,
    PictureLayer, PropertyTrees, RenderSurfaceReason, ScrollNode, ScrollNodeId, ScrollTreeNode,
    StickyPositionConstraint, StickyRegions, SurfaceLayer, TextureLayer, TransformNode,
    TransformNodeId, VideoLayer,
};
use compositor_paint::{DisplayItemList, PaintOp};
use gfx::{Color, SizeF};
use layout::{StickyConstraints, StickyKey};
use paint::{PaintArtifact, PaintedLayer};
use protocol::viz::{BlendMode, LocalSurfaceId, SurfaceId, SurfaceRange, VideoStreamId};

/// Builds a same-allocation [`SurfaceRange`] allowing fallback to earlier
/// versions under the same `(FrameSinkId, EmbedToken)`.
pub(crate) fn same_token_surface_range(surface_id: SurfaceId) -> SurfaceRange {
    let lsid = surface_id.local_surface_id;
    let start =
        (lsid.parent_sequence_number > 0 || lsid.child_sequence_number > 0).then_some(SurfaceId {
            frame_sink_id: surface_id.frame_sink_id,
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 0,
                child_sequence_number: 0,
                embed_token: lsid.embed_token,
            },
        });
    SurfaceRange::new(start, surface_id)
}

/// Which layer is which from one paint to the next (Blink's
/// `PendingLayer::Matches`, by the first paint chunk): what moves it (its
/// container and sticky box, or none for the document's own), what it
/// starts with, and how many layers moved by the same before it start with
/// the same. What it starts with is its first item's element and what that
/// paints (Blink's `PaintChunk::Id`), not where it comes: a layer coming or
/// going before it (one with all it has culled) leaves it the same.
type LayerKey = (
    Option<gfx::NodeId>,
    Option<StickyKey>,
    bool,
    LayerStart,
    usize,
);

/// A layer's first item's element and what it paints; `None` for the
/// document's own layer, always first whatever it starts with.
type LayerStart = Option<(Option<gfx::NodeId>, paint::DisplayItemKind)>;

/// Where a layer comes among those moved by the same: one whose first item
/// changed takes the last paint's in its place, if none starting the same
/// took it, and rasters again only what changed. (Blink makes it a new
/// layer, rastered whole.)
type LayerPlace = (Option<gfx::NodeId>, Option<StickyKey>, bool, usize);

/// A picture layer as the next paint finds it: its id, what it painted and
/// the display list made of it.
type KeptLayer = (LayerId, PaintedLayer, Arc<DisplayItemList>);

/// The key and place of each of `pending` that is a picture layer, by
/// index: what moves it, as the compositor's nodes are, and what it
/// starts with.
fn layer_keys(
    artifact: &PaintArtifact,
    trees: &paint::PropertyTrees,
    pending: &[paint::PendingLayer],
) -> Vec<Option<(LayerKey, LayerPlace)>> {
    let mut places: HashMap<(Option<gfx::NodeId>, Option<StickyKey>, bool), usize> = HashMap::new();
    let mut starts: HashMap<(Option<gfx::NodeId>, Option<StickyKey>, bool, LayerStart), usize> =
        HashMap::new();
    pending
        .iter()
        .enumerate()
        .map(|(index, layer)| {
            if layer.foreign.is_some() {
                return None;
            }
            let scroller = layer.scroller.map(|s| trees.scroll(s).element);
            let stuck = layer
                .sticky
                .and_then(|s| trees.transform[s.0].sticky)
                .map(|s| s.key);
            let perspective = layer.perspective.is_some();
            let start = if index == 0 {
                None
            } else {
                artifact
                    .chunks
                    .get(layer.chunks.start)
                    .and_then(|chunk| artifact.items.get(chunk.items.start))
                    .map(|first| (first.client, first.kind))
            };
            let place = places.entry((scroller, stuck, perspective)).or_default();
            let ordinal = starts
                .entry((scroller, stuck, perspective, start))
                .or_default();
            let keyed = (
                (scroller, stuck, perspective, start, *ordinal),
                (scroller, stuck, perspective, *place),
            );
            #[expect(
                clippy::arithmetic_side_effects,
                reason = "one per layer of a container: fewer than usize::MAX"
            )]
            {
                *place += 1;
                *ordinal += 1;
            }
            Some(keyed)
        })
        .collect()
}

/// The sticky boxes of a frame tree as layout has them, for the
/// compositor's nodes of those it moves.
#[derive(Default)]
pub(crate) struct StickyBoxes {
    /// Each box's constraints, and the box moving its containing block.
    pub(crate) constraints: HashMap<StickyKey, (StickyConstraints, Option<StickyKey>)>,
    /// How far each sticks with the main thread's offsets, and those
    /// offsets as the compositor keeps them (the main frame's viewport's
    /// as `ElementId::VIEWPORT`): a debug build checks the compositor's
    /// math against layout's with them.
    pub(crate) offsets: layout::StickyOffsets,
    pub(crate) scroll: compositor::ScrollOffsets,
}

/// `blink::PaintArtifactCompositor`, across paints of a document: each
/// layer's id, what it last painted, and the display list made of it.
#[derive(Default)]
pub(crate) struct PaintArtifactCompositor {
    layers: HashMap<LayerKey, KeptLayer>,
    /// The keys of the layers in `layers` by their places.
    places: HashMap<LayerPlace, LayerKey>,
    /// The remote frames, the videos and WebGL's canvases that are layers, by
    /// their elements: each keeps its layer's id while it is one.
    foreign: HashMap<gfx::NodeId, LayerId>,
    /// The mask layers of the path clips the compositor draws, by clip:
    /// each keeps its id, and its display list, while its paths and bounds
    /// are the same (nothing to raster again).
    masks: HashMap<paint::ClipNodeId, Mask>,
}

/// A path clip's mask layer: its id, the paths and bounds it was made of,
/// and its display list.
type Mask = (LayerId, Arc<[gfx::Path]>, gfx::RectF, Arc<DisplayItemList>);

/// An attached remote `<iframe>`'s Viz [`SurfaceId`] and optional activation
/// synchronization deadline in frames, or `None` if no live surface is
/// currently bound.
pub(crate) type RemoteFrameSurface<'a> =
    &'a dyn Fn(gfx::NodeId) -> Option<(SurfaceId, Option<u32>)>;

/// What shows a `<video>`'s pictures: its player's stream, and how they are turned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ShownVideo {
    pub(crate) stream: VideoStreamId,
    pub(crate) rotation: gfx::VideoRotation,
}

impl PaintArtifactCompositor {
    /// The layers of `artifact` (painted with the composited containers
    /// unscrolled), in paint order, and the trees they are in, with the
    /// containers that are layers (`composited`, by scroll node, as the
    /// regions were made with) in the scroll tree, the main thread's
    /// scroll hit test `region` and the frames' `attribution` for input.
    /// The first layer is the document's own, opaque. A layer that was
    /// there last time ([`LayerKey`], or else [`LayerPlace`]) keeps its id,
    /// and says what to raster again; a new one is rastered whole.
    #[expect(
        clippy::too_many_arguments,
        reason = "each is a part of what paint made that the compositor's trees take"
    )]
    pub(crate) fn update(
        &mut self,
        artifact: &Arc<PaintArtifact>,
        trees: &paint::PropertyTrees,
        document: SizeF,
        composited: &[bool],
        region: &paint::ScrollHitTestRegion,
        attribution: &paint::FrameAttributionRegion,
        remote_ask: &gfx::NodeIdHashSet,
        sticky: &StickyBoxes,
        is_main_frame: bool,
        remote_frames: RemoteFrameSurface<'_>,
        videos: &HashMap<gfx::NodeId, ShownVideo>,
    ) -> (Vec<Layer>, PropertyTrees) {
        let pending = paint::layerize_with(artifact, trees, document, composited);
        let effects = paint::composited_effects(trees, &pending);
        let mut manager =
            PropertyTreeManager::new(trees, composited, sticky, artifact.device_scale_factor);
        manager.scroll_tree(region);
        manager.frame_attribution(attribution);
        let keys = layer_keys(artifact, trees, &pending);
        let mut last = std::mem::take(&mut self.layers);
        let last_places = std::mem::take(&mut self.places);
        // The last paint's layer each is: the one of its key, then for
        // those with none, the one in its place no other took. Not one
        // after another, which would give a layer whose first item changed
        // the one another starts with.
        let mut taken: Vec<Option<KeptLayer>> = keys
            .iter()
            .map(|key| key.and_then(|(key, _)| last.remove(&key)))
            .collect();
        for (taken, key) in taken.iter_mut().zip(&keys) {
            if taken.is_none()
                && let Some((_, place)) = key
            {
                *taken = last_places.get(place).and_then(|key| last.remove(key));
            }
        }
        let mut last_foreign = std::mem::take(&mut self.foreign);
        let mut last_masks = std::mem::take(&mut self.masks);
        let mut layers = Vec::with_capacity(pending.len());
        for (index, layer) in pending.iter().enumerate() {
            let built = (|| {
                let bounds = layer.bounds;
                let properties = LayerProperties {
                    transform: manager.transform(layer.transform(trees)),
                    clip: manager.clip(layer.clip(trees)),
                    effect: manager.effect(effects.get(index).map_or(&[][..], |e| &e[..])),
                    origin: gfx::PointF::new(bounds.x, bounds.y),
                    fixed: layer.fixed,
                    blend_mode: match effects.get(index).and_then(|e| e.last()) {
                        // Viz masks with it instead.
                        Some(paint::CompositedEffect::BackdropMask(_)) => BlendMode::SrcOver,
                        _ if layer.mask.is_some() => BlendMode::DstIn,
                        _ => BlendMode::SrcOver,
                    },
                };
                if let Some(paint::ForeignLayer {
                    element, content, ..
                }) = layer.foreign
                {
                    let id = last_foreign.remove(&element).unwrap_or_else(LayerId::next);
                    let made = match content {
                        paint::ForeignContent::RemoteFrame { hittable } => {
                            let (surface_id, deadline_in_frames) = remote_frames(element)?;
                            Layer::Surface(SurfaceLayer {
                                id,
                                bounds: bounds.size(),
                                surface_range: same_token_surface_range(surface_id),
                                deadline_in_frames,
                                background_color: Color::TRANSPARENT,
                                properties,
                                hit_testable: hittable,
                                hit_test_ask: hittable && remote_ask.contains(&element),
                            })
                        }
                        paint::ForeignContent::Video => {
                            let &ShownVideo { stream, rotation } = videos.get(&element)?;
                            Layer::Video(VideoLayer {
                                id,
                                bounds: bounds.size(),
                                stream,
                                rotation,
                                properties,
                            })
                        }
                        // It is given its picture apart from this.
                        paint::ForeignContent::Canvas { nearest_neighbor } => {
                            Layer::Texture(TextureLayer {
                                id,
                                bounds: bounds.size(),
                                texture: None,
                                nearest_neighbor,
                                properties,
                            })
                        }
                    };
                    self.foreign.insert(element, id);
                    return Some(made);
                }
                let (key, place) = keys.get(index).copied().flatten()?;
                let (painted, id, invalidation, display_list) =
                    match taken.get_mut(index).and_then(Option::take) {
                        Some((id, old, display_list)) => {
                            let (painted, invalidation) =
                                PaintedLayer::after(artifact, trees, layer, &old);
                            // Nothing to raster again: it paints what it did,
                            // the same way.
                            let kept = invalidation.is_empty().then_some(display_list);
                            (painted, id, Some(invalidation.into()), kept)
                        }
                        None => (
                            PaintedLayer::new(artifact, trees, layer),
                            LayerId::next(),
                            None,
                            None,
                        ),
                    };
                let display_list =
                    display_list.unwrap_or_else(|| Arc::new(layer.display_list(artifact, trees)));
                self.layers.insert(key, (id, painted, display_list.clone()));
                self.places.insert(place, key);
                let first = index == 0;
                Some(Layer::Picture(PictureLayer {
                    id,
                    invalidation,
                    bounds: SizeF::new(bounds.width, bounds.height),
                    display_list,
                    // Only a main frame's bottom layer has an opaque white
                    // document canvas; an out-of-process subframe root stays
                    // transparent so the embedder's background shows through.
                    contents_opaque: first && is_main_frame,
                    background_color: if is_main_frame {
                        Color::WHITE
                    } else {
                        Color::TRANSPARENT
                    },
                    properties,
                }))
            })();
            layers.extend(built);
            // The masks of the path clips' effects that end with it, the
            // innermost first: each last in its effect (Blink's
            // `EmitClipMaskLayer`).
            let chain = effects.get(index).map_or(&[][..], |e| &e[..]);
            let next = effects
                .get(index.saturating_add(1))
                .map_or(&[][..], |e| &e[..]);
            let common = chain.iter().zip(next).take_while(|(a, b)| a == b).count();
            for at in (common..chain.len()).rev() {
                let Some(&paint::CompositedEffect::ClipPath(clip)) = chain.get(at) else {
                    continue;
                };
                let effect = manager.effect(chain.get(..=at).unwrap_or_default());
                layers.push(self.mask_layer(
                    trees,
                    &mut manager,
                    clip,
                    effect,
                    &mut last_masks,
                    artifact.device_scale_factor,
                ));
            }
        }
        #[cfg(debug_assertions)]
        manager.check_sticky_offsets();
        manager.resolve_scroll_effects();
        (layers, manager.out)
    }

    /// The mask layer of path clip `clip`, last in its effect `effect`
    /// (Blink's `SynthesizedClip`): its paths filled, as paint clips to
    /// them (the same anti-aliased edges), in the clip's space, over their
    /// bounds made whole device pixels; blended `DstIn`, so that the
    /// render surface keeps only what they cover. The one in `last` of the
    /// same paths and bounds goes on, nothing to raster again.
    fn mask_layer(
        &mut self,
        trees: &paint::PropertyTrees,
        manager: &mut PropertyTreeManager<'_>,
        clip: paint::ClipNodeId,
        effect: EffectNodeId,
        last: &mut HashMap<paint::ClipNodeId, Mask>,
        device_scale_factor: f32,
    ) -> Layer {
        let node = &trees.clip[clip.0];
        let paths = node.paths.clone().unwrap_or_else(|| Arc::from([]));
        let rect = node.rect.unwrap_or_default();
        let dsf = device_scale_factor;
        let (x0, y0) = ((rect.x * dsf).floor() / dsf, (rect.y * dsf).floor() / dsf);
        let (x1, y1) = (
            (rect.right() * dsf).ceil() / dsf,
            (rect.bottom() * dsf).ceil() / dsf,
        );
        let bounds = gfx::RectF::new(x0, y0, x1 - x0, y1 - y0);
        let (id, invalidation, display_list) = match last.remove(&clip) {
            Some((id, was, at, list)) if was == paths && at == bounds => {
                (id, Some(Arc::from([])), list)
            }
            _ => {
                let mut list = DisplayItemList::new();
                list.push_op(PaintOp::Translate {
                    dx: -bounds.x,
                    dy: -bounds.y,
                });
                list.push_op(match &paths[..] {
                    [path] => PaintOp::ClipPath {
                        path: path.clone(),
                        anti_alias: true,
                    },
                    paths => PaintOp::ClipPaths {
                        paths: paths.to_vec(),
                        anti_alias: true,
                    },
                });
                list.push_op(PaintOp::DrawColor {
                    color: Color::BLACK,
                    blend_mode: compositor_paint::BlendMode::SrcOver,
                });
                list.finalize();
                (LayerId::next(), None, Arc::new(list))
            }
        };
        self.masks
            .insert(clip, (id, paths, bounds, display_list.clone()));
        Layer::Picture(PictureLayer {
            id,
            invalidation,
            bounds: SizeF::new(bounds.width, bounds.height),
            display_list,
            contents_opaque: false,
            background_color: Color::TRANSPARENT,
            properties: LayerProperties {
                transform: manager.transform(node.transform),
                clip: manager.clip(clip),
                effect,
                origin: gfx::PointF::new(bounds.x, bounds.y),
                fixed: trees.is_fixed(node.transform),
                blend_mode: BlendMode::DstIn,
            },
        })
    }

    /// The layer that `element` is, a remote `<iframe>`, a video or a canvas of
    /// WebGL's, if the last update made it one.
    pub(crate) fn foreign_layer(&self, element: gfx::NodeId) -> Option<LayerId> {
        self.foreign.get(&element).copied()
    }
}

/// The element a composited container's scroll offset is kept under.
pub(crate) fn element_id(element: gfx::NodeId) -> ElementId {
    ElementId(u64::from(element.get()))
}

/// A scroll container from paint's scroll tree, as the compositor's math
/// takes it (`PropertyTreeManager` building cc's scroll node from Blink's
/// `ScrollPaintPropertyNode`).
pub(crate) fn scroll_node(node: &paint::ScrollNode) -> ScrollNode {
    ScrollNode {
        container_bounds: node.container.size(),
        bounds: node.contents,
        user_scrollable_horizontal: node.user_scrollable_x,
        user_scrollable_vertical: node.user_scrollable_y,
        overscroll_behavior: overscroll_behavior(
            node.overscroll_behavior_x,
            node.overscroll_behavior_y,
        ),
    }
}

/// `overscroll-behavior-x` and `-y` as the compositor has them.
pub(crate) fn overscroll_behavior(
    x: computed_style::OverscrollBehavior,
    y: computed_style::OverscrollBehavior,
) -> compositor::OverscrollBehavior {
    compositor::OverscrollBehavior {
        propagates_x: x.propagates(),
        propagates_y: y.propagates(),
    }
}

/// How the compositor puts an effect's render surface on what is under it: by
/// the effect's `mix-blend-mode`, else over it (paint's own modes, for
/// backgrounds and masks, are none of an effect handed to it).
fn blend_mode(mode: compositor_paint::BlendMode) -> BlendMode {
    use compositor_paint::BlendMode as Paint;
    match mode {
        Paint::Plus => BlendMode::Plus,
        Paint::Multiply => BlendMode::Multiply,
        Paint::Screen => BlendMode::Screen,
        Paint::Overlay => BlendMode::Overlay,
        Paint::Darken => BlendMode::Darken,
        Paint::Lighten => BlendMode::Lighten,
        Paint::ColorDodge => BlendMode::ColorDodge,
        Paint::ColorBurn => BlendMode::ColorBurn,
        Paint::HardLight => BlendMode::HardLight,
        Paint::SoftLight => BlendMode::SoftLight,
        Paint::Difference => BlendMode::Difference,
        Paint::Exclusion => BlendMode::Exclusion,
        Paint::Hue => BlendMode::Hue,
        Paint::Saturation => BlendMode::Saturation,
        Paint::Color => BlendMode::Color,
        Paint::Luminosity => BlendMode::Luminosity,
        Paint::SrcOver
        | Paint::Clear
        | Paint::Src
        | Paint::DstOver
        | Paint::SrcIn
        | Paint::DstIn
        | Paint::SrcOut
        | Paint::DstOut
        | Paint::SrcATop
        | Paint::DstATop
        | Paint::Xor => BlendMode::SrcOver,
    }
}

/// `PropertyTreeManager`: paint's nodes into the compositor's, only those
/// the layers and the scroll tree are under, each once.
struct PropertyTreeManager<'a> {
    paint: &'a paint::PropertyTrees,
    /// By paint's scroll node.
    composited: Vec<bool>,
    out: PropertyTrees,
    transforms: HashMap<paint::TransformNodeId, TransformNodeId>,
    clips: HashMap<paint::ClipNodeId, ClipNodeId>,
    /// The scroll translations of the containers that are layers, and
    /// their elements.
    scrolls: HashMap<paint::TransformNodeId, ElementId>,
    /// By paint's transform node, whether it is a sticky box's
    /// translation the compositor moves; and each sticky box's, by its
    /// key.
    composited_sticky: Vec<bool>,
    sticky_nodes: HashMap<StickyKey, paint::TransformNodeId>,
    sticky: &'a StickyBoxes,
    device_scale_factor: f32,
    /// The scroll tree's node of each container that is a layer, by
    /// paint's.
    scroll_ids: HashMap<paint::ScrollNodeId, ScrollNodeId>,
    /// Maps composited paint effect nodes to their first created compositor
    /// `EffectNodeId` so each `ScrollTreeNode` resolves its enclosing effect.
    effect_map: HashMap<paint::EffectNodeId, EffectNodeId>,
    /// The effects of the layer before, outermost first, and their nodes.
    effect_run: Vec<(paint::CompositedEffect, EffectNodeId)>,
}

impl<'a> PropertyTreeManager<'a> {
    fn new(
        paint: &'a paint::PropertyTrees,
        composited: &[bool],
        sticky: &'a StickyBoxes,
        device_scale_factor: f32,
    ) -> Self {
        let composited = composited.to_vec();
        let scrolls = paint
            .scroll_nodes()
            .filter(|(id, _)| composited[id.0])
            .map(|(_, node)| (node.scroll_translation, element_id(node.element)))
            .collect();
        let composited_sticky = paint::composited_sticky(paint, &composited);
        let sticky_nodes = paint
            .transform
            .iter()
            .enumerate()
            .filter_map(|(index, node)| Some((node.sticky?.key, paint::TransformNodeId(index))))
            .collect();
        Self {
            paint,
            composited,
            out: PropertyTrees::default(),
            transforms: [(paint::TransformNodeId(0), TransformNodeId(0))].into(),
            clips: [(paint::ClipNodeId(0), ClipNodeId(0))].into(),
            scrolls,
            composited_sticky,
            sticky_nodes,
            sticky,
            device_scale_factor,
            scroll_ids: HashMap::new(),
            effect_map: HashMap::new(),
            effect_run: Vec::new(),
        }
    }

    /// What moves the sticky box of paint's translation `id` (Blink's
    /// `CompositorStickyConstraint`): layout's constraints, its scroller's
    /// element, and the compositor's node of the box moving its containing
    /// block; `None` unless the compositor moves it.
    fn sticky_constraint(
        &mut self,
        id: paint::TransformNodeId,
    ) -> Option<StickyPositionConstraint> {
        if !self.composited_sticky[id.0] {
            return None;
        }
        let node = self.paint.transform[id.0].sticky?;
        let (c, around) = self.sticky.constraints.get(&node.key)?;
        let scroller = match node.scroll {
            paint::StickyScroll::Viewport => ElementId::VIEWPORT,
            paint::StickyScroll::Scroller(s) => element_id(self.paint.scroll(s).element),
            paint::StickyScroll::Fixed => return None,
        };
        // Around it in the same scrollport: the compositor moves it too.
        let around = around
            .and_then(|key| self.sticky_nodes.get(&key).copied())
            .filter(|&n| self.composited_sticky[n.0])
            .map(|n| self.transform(n));
        Some(StickyPositionConstraint {
            scroller,
            constraining_rect: c.constraining_rect,
            sticky_box: c.sticky_box,
            containing_block: c.containing_block,
            inset: c.inset,
            shifting_containing_block: around,
            pixel_snap_offset: node.at,
            device_scale_factor: self.device_scale_factor,
        })
    }

    /// Checks that the compositor puts each sticky box it moves where
    /// layout does, with the main thread's offsets.
    #[cfg(debug_assertions)]
    fn check_sticky_offsets(&self) {
        for (&key, &node) in &self.sticky_nodes {
            let Some(&out) = self.transforms.get(&node) else {
                continue;
            };
            if self.out.transform[out.0].sticky.is_none() {
                continue;
            }
            let theirs = self.out.sticky_offset(out, &self.sticky.scroll);
            let ours = self.sticky.offsets.get(&key).copied().unwrap_or_default();
            assert!(
                (theirs.x - ours.x).abs() < 1e-3 && (theirs.y - ours.y).abs() < 1e-3,
                "the compositor moves {key:?} by {theirs:?}, layout by {ours:?}"
            );
        }
    }

    /// A scroll node for each container that is a layer, or that isn't but
    /// keeps what is scrolled over it, its parent the nearest such around
    /// it, with the region: what is in it in its node, the rest in the
    /// trees'.
    fn scroll_tree(&mut self, region: &paint::ScrollHitTestRegion) {
        let mut ids: HashMap<paint::ScrollNodeId, ScrollNodeId> = HashMap::new();
        // Each after its parent.
        for (id, node) in self.paint.scroll_nodes() {
            let index = id.0;
            if !self.composited[index] && !node.only_keeps_overscroll() {
                continue;
            }
            let mut parent = node.parent;
            while let Some(p) = parent.filter(|p| !ids.contains_key(p)) {
                parent = self.paint.scroll(p).parent;
            }
            let scroll_node = ScrollTreeNode {
                parent: parent.map(|p| ids[&p]),
                element: element_id(node.element),
                scroller: scroll_node(node),
                transform: self.transform(node.transform),
                border_box: node.picked_box(self.paint),
                container: node.container,
                clip: self.clip(node.clip),
                overflow_clip: self.clip(node.overflow_clip),
                effect: EffectNodeId::default(),
                is_rtl: node.is_rtl,
                scrollbars: node.scrollbars.clone(),
                scroll_translation: self.transform(node.scroll_translation),
                main_thread_scroll_hit_test_region: region.scrollers[index].as_slice().into(),
                wheel_event_handler_region: Arc::from([]),
            };
            ids.insert(
                paint::ScrollNodeId(index),
                ScrollNodeId(self.out.scroll.len()),
            );
            self.out.scroll.push(scroll_node);
        }
        self.scroll_ids = ids;
        self.out.main_thread_scroll_hit_test_region = region.root.as_slice().into();
        // One for each sticky box the compositor moves, in order.
        let sticky: Vec<paint::TransformNodeId> = composited_sticky_nodes(&self.composited_sticky);
        self.out.sticky_regions = sticky
            .into_iter()
            .map(|node| StickyRegions {
                transform: self.transform(node),
                main_thread_scroll_hit_test_region: sticky_region(region, node).into(),
                wheel_event_handler_region: Arc::from([]),
            })
            .collect();
    }

    /// Which frame input at a point is for, `region` in the compositor's
    /// spaces: a container's that is a layer by its scroll tree node, a
    /// sticky box's by its translation node.
    fn frame_attribution(&mut self, region: &paint::FrameAttributionRegion) {
        let frames = region
            .frames
            .iter()
            .map(|frame| compositor::AttributedFrame {
                document: element_id(frame.document),
                parent: frame.parent,
            })
            .collect();
        let rects = region
            .rects
            .iter()
            .map(|rect| compositor::AttributionRect {
                rect: rect.rect,
                space: match rect.space {
                    paint::AttributionSpace::Document => compositor::AttributionSpace::Document,
                    paint::AttributionSpace::Scroller(scroller) => {
                        compositor::AttributionSpace::Scroller(self.scroll_ids[&scroller])
                    }
                    paint::AttributionSpace::Sticky(node) => {
                        compositor::AttributionSpace::Sticky(self.transform(node))
                    }
                },
                order: rect.order,
                frame: rect.frame,
                masked: rect.masked,
            })
            .collect();
        self.out.frame_attribution = compositor::FrameAttributionRegion { frames, rects };
    }

    fn transform(&mut self, id: paint::TransformNodeId) -> TransformNodeId {
        if let Some(&out) = self.transforms.get(&id) {
            return out;
        }
        let node = &self.paint.transform[id.0];
        let parent = self.transform(node.parent.expect("only the root has no parent"));
        // Paint's matrix (`cc::TransformNode` from Blink's
        // `TransformPaintPropertyNode`). A composited container's scroll
        // translation was painted unscrolled; the compositor moves it by
        // the element's offset. So is a sticky box's translation the
        // compositor moves as it sticks.
        let sticky = self.sticky_constraint(id);
        let out = TransformNodeId(self.out.transform.len());
        self.out.transform.push(TransformNode {
            parent: Some(parent),
            matrix: node.matrix,
            flattens_inherited_transform: node.flattens_inherited_transform,
            sorting_context_id: node.sorting_context_id,
            backface_hidden: node.backface_hidden,
            scroll: self.scrolls.get(&id).copied(),
            sticky,
            fixed: node.fixed,
            will_change_transform: false,
        });
        self.transforms.insert(id, out);
        out
    }

    /// The compositor's effect a layer drawn in `chain` (outermost first,
    /// `paint::composited_effects`) is in, the layers in paint order: the
    /// layer before's nodes where its chain begins the same, new ones from
    /// where it differs (an effect synthesized at a clip is one for each
    /// run of layers, as Blink's are; one handed to the compositor, its
    /// layers one run, once).
    fn effect(&mut self, chain: &[paint::CompositedEffect]) -> EffectNodeId {
        let common = self
            .effect_run
            .iter()
            .zip(chain)
            .take_while(|((a, _), b)| a == *b)
            .count();
        self.effect_run.truncate(common);
        let paint = self.paint;
        for &effect in chain.get(common..).unwrap_or_default() {
            // The mode of an effect handed, unless one around it has it.
            let blend_mode = effect.handed().map_or(BlendMode::SrcOver, |id| {
                if chain.contains(&paint::CompositedEffect::Mixed(id)) {
                    BlendMode::SrcOver
                } else {
                    blend_mode(paint.effect[id.0].blend_mode)
                }
            });
            let parent = self
                .effect_run
                .last()
                .map_or(EffectNodeId::default(), |(_, id)| *id);
            let node = match effect {
                paint::CompositedEffect::Effect(id) => {
                    let node = &paint.effect[id.0];
                    EffectNode {
                        parent: Some(parent),
                        transform: self.transform(node.transform),
                        clip: self.clip(node.output_clip),
                        opacity: node.opacity,
                        filter: node.filter.clone(),
                        backdrop_filter: node.backdrop_filter.clone(),
                        backdrop_filter_bounds: node.backdrop_filter_bounds,
                        // `backdrop-filter` and `filter` always create a render
                        // surface; plain `opacity` only when controlling two or more.
                        blend_mode,
                        render_surface_reason: if node.backdrop_filter.is_some() {
                            Some(RenderSurfaceReason::BackdropFilter)
                        } else if node.filter.is_some() {
                            Some(RenderSurfaceReason::Filter)
                        } else if node.mixes() {
                            Some(RenderSurfaceReason::BlendMode)
                        } else {
                            (node.opacity < 1.0).then_some(RenderSurfaceReason::Opacity)
                        },
                    }
                }
                paint::CompositedEffect::BackdropScope(id)
                | paint::CompositedEffect::Masked(id)
                | paint::CompositedEffect::BackdropMask(id) => {
                    let node = &paint.effect[id.0];
                    EffectNode {
                        parent: Some(parent),
                        transform: self.transform(node.transform),
                        clip: self.clip(node.output_clip),
                        opacity: node.opacity,
                        filter: None,
                        backdrop_filter: None,
                        backdrop_filter_bounds: None,
                        blend_mode,
                        render_surface_reason: Some(match effect {
                            paint::CompositedEffect::Masked(_) => RenderSurfaceReason::Mask,
                            paint::CompositedEffect::BackdropMask(_) => {
                                RenderSurfaceReason::BackdropMask
                            }
                            _ => RenderSurfaceReason::BackdropScope,
                        }),
                    }
                }
                // In the clip's space; the clip itself drawn in it.
                paint::CompositedEffect::AxisAlignment(id) => {
                    let node = &paint.clip[id.0];
                    EffectNode {
                        parent: Some(parent),
                        transform: self.transform(node.transform),
                        clip: self.clip(node.parent.expect("only the root has no parent")),
                        opacity: 1.0,
                        filter: None,
                        backdrop_filter: None,
                        backdrop_filter_bounds: None,
                        blend_mode,
                        render_surface_reason: Some(RenderSurfaceReason::ClipAxisAlignment),
                    }
                }
                // As its group is, in it.
                paint::CompositedEffect::Mixed(id) => {
                    let node = &paint.effect[id.0];
                    let group = &paint.effect[node.parent.expect("the root isn't mixed").0];
                    EffectNode {
                        parent: Some(parent),
                        transform: self.transform(group.transform),
                        clip: self.clip(group.output_clip),
                        opacity: 1.0,
                        filter: None,
                        backdrop_filter: None,
                        backdrop_filter_bounds: None,
                        blend_mode: self::blend_mode(node.blend_mode),
                        render_surface_reason: Some(RenderSurfaceReason::BlendMode),
                    }
                }
                // Its quad cut to the clip's bounds; its mask layer, last in
                // it, cuts what is in it to the paths.
                paint::CompositedEffect::ClipPath(id) => EffectNode {
                    parent: Some(parent),
                    transform: self.transform(paint.clip[id.0].transform),
                    clip: self.clip(id),
                    opacity: 1.0,
                    filter: None,
                    backdrop_filter: None,
                    backdrop_filter_bounds: None,
                    blend_mode,
                    render_surface_reason: Some(RenderSurfaceReason::ClipPath),
                },
                // Its quad cut to the clip.
                paint::CompositedEffect::RoundedCorner(id) => EffectNode {
                    parent: Some(parent),
                    transform: self.transform(paint.clip[id.0].transform),
                    clip: self.clip(id),
                    opacity: 1.0,
                    filter: None,
                    backdrop_filter: None,
                    backdrop_filter_bounds: None,
                    blend_mode,
                    render_surface_reason: Some(RenderSurfaceReason::RoundedCorner),
                },
                // Flattens a nested 3D rendering context onto its enclosing flat
                // leaf's 3D plane inside an outer 3D rendering context.
                paint::CompositedEffect::Flatten3d(transform, clip) => EffectNode {
                    parent: Some(parent),
                    transform: self.transform(transform),
                    clip: self.clip(clip),
                    opacity: 1.0,
                    filter: None,
                    backdrop_filter: None,
                    backdrop_filter_bounds: None,
                    blend_mode,
                    render_surface_reason: Some(RenderSurfaceReason::Flatten3d),
                },
            };
            let id = EffectNodeId(self.out.effect.len());
            self.out.effect.push(node);
            if let Some(paint_id) = effect.handed() {
                self.effect_map.entry(paint_id).or_insert(id);
            }
            self.effect_run.push((effect, id));
        }
        self.effect_run
            .last()
            .map_or(EffectNodeId::default(), |(_, id)| *id)
    }

    /// Resolves each `ScrollTreeNode::effect` from its paint `ScrollNode::effect`
    /// chain once all layer effect nodes have been emitted.
    fn resolve_scroll_effects(&mut self) {
        for (&paint_scroll_id, &comp_scroll_id) in &self.scroll_ids {
            let mut pe = Some(self.paint.scroll(paint_scroll_id).effect);
            let mut resolved = EffectNodeId::default();
            while let Some(curr) = pe {
                if let Some(&mapped) = self.effect_map.get(&curr) {
                    resolved = mapped;
                    break;
                }
                pe = self.paint.effect.get(curr.0).and_then(|n| n.parent);
            }
            if let Some(node) = self.out.scroll.get_mut(comp_scroll_id.0) {
                node.effect = resolved;
            }
        }
    }

    fn clip(&mut self, id: paint::ClipNodeId) -> ClipNodeId {
        if let Some(&out) = self.clips.get(&id) {
            return out;
        }
        let node = &self.paint.clip[id.0];
        let parent = self.clip(node.parent.expect("only the root has no parent"));
        let transform = self.transform(node.transform);
        let out = ClipNodeId(self.out.clip.len());
        self.out.clip.push(ClipNode {
            parent: Some(parent),
            transform,
            rect: node.rect,
            radii: node.radii,
            paths: node.paths.clone(),
        });
        self.clips.insert(id, out);
        out
    }
}

/// Puts the wheel event handler region (`paint::wheel_event_handler_region`
/// of the same pre-paint, `composited` the containers that are layers) in
/// `trees`, made by `update` from it, and whether the page may have `wheel`
/// listeners: with the layers, or alone when only the listeners changed.
pub(crate) fn set_wheel_event_handler_region(
    trees: &mut PropertyTrees,
    composited: &[bool],
    composited_sticky: &[bool],
    region: &paint::ScrollHitTestRegion,
    listeners: bool,
) {
    trees.wheel_event_handler_region = region.root.as_slice().into();
    trees.wheel_event_listeners = listeners;
    // The scroll tree has the containers that are layers, in order.
    let composited = composited.iter().enumerate().filter(|(_, c)| **c);
    for (node, (index, _)) in trees.scroll.iter_mut().zip(composited) {
        node.wheel_event_handler_region = region.scrollers[index].as_slice().into();
    }
    // And the regions, the sticky boxes the compositor moves.
    let sticky = composited_sticky_nodes(composited_sticky);
    for (regions, node) in trees.sticky_regions.iter_mut().zip(sticky) {
        regions.wheel_event_handler_region = sticky_region(region, node).into();
    }
}

/// Paint's translations of the sticky boxes the compositor moves
/// (`composited_sticky`), in order.
fn composited_sticky_nodes(composited_sticky: &[bool]) -> Vec<paint::TransformNodeId> {
    composited_sticky
        .iter()
        .enumerate()
        .filter(|(_, sticky)| **sticky)
        .map(|(index, _)| paint::TransformNodeId(index))
        .collect()
}

/// What `region` has in the space of the sticky box of translation `node`.
fn sticky_region(
    region: &paint::ScrollHitTestRegion,
    node: paint::TransformNodeId,
) -> &[gfx::RectF] {
    region
        .sticky
        .iter()
        .find(|(n, _)| *n == node)
        .map_or(&[], |(_, rects)| rects.as_slice())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `html` laid out, painted and turned into layers by `compositor`.
    fn compose(
        compositor: &mut PaintArtifactCompositor,
        html: &str,
    ) -> (Vec<PictureLayer>, PropertyTrees) {
        let (layers, trees) = compose_with(compositor, html, &|_| None);
        let pictures = layers
            .into_iter()
            .map(|layer| match layer {
                Layer::Picture(layer) => layer,
                _ => panic!("a picture layer"),
            })
            .collect();
        (pictures, trees)
    }

    /// A canvas's snapshot as paint asks for it; `None` if it shows
    /// nothing.
    type CanvasSnapshot<'a> = &'a dyn Fn(gfx::NodeId) -> Option<gfx::ImageData>;

    /// The canvases' snapshots as paint asks for them.
    struct Painted<'a>(CanvasSnapshot<'a>);

    impl paint::PaintImages for Painted<'_> {
        fn canvas(&self, element: gfx::NodeId) -> Option<gfx::ImageData> {
            (self.0)(element)
        }
    }

    /// [`compose`], the canvases painted with what `painted` says.
    fn compose_with(
        compositor: &mut PaintArtifactCompositor,
        html: &str,
        painted: CanvasSnapshot<'_>,
    ) -> (Vec<Layer>, PropertyTrees) {
        compose_layers(compositor, html, painted, None)
    }

    /// [`compose_with`], the containers that are layers `layers` (by scroll
    /// node) if given, else as paint has them: one with something to
    /// scroll that isn't, which no CSS makes now but one scaled to nothing
    /// (seen nowhere), is hit-tested on the main thread.
    fn compose_layers(
        compositor: &mut PaintArtifactCompositor,
        html: &str,
        painted: CanvasSnapshot<'_>,
        layers: Option<Vec<bool>>,
    ) -> (Vec<Layer>, PropertyTrees) {
        let (mut tree, _, mut text) = crate::testing::box_tree(html);
        let viewport = SizeF::new(400.0, 300.0);
        let view = tree.layout(viewport, &mut text);
        let size = layout::document_size(&view);
        // The sticky boxes where they were laid out, as `FrameView`
        // hands them over.
        let positions = layout::StickyPositions::new(&view, viewport);
        let stuck = layout::StickyState {
            offsets: positions.offsets(&Default::default(), gfx::PointF::new(0.0, 0.0)),
            reaches: positions.reaches(),
        };
        let sticky = StickyBoxes {
            constraints: positions
                .boxes
                .iter()
                .map(|c| {
                    let around = c
                        .shifting_containing_block
                        .map(|index| positions.boxes[index].key);
                    (c.key, (c.clone(), around))
                })
                .collect(),
            offsets: stuck.offsets.clone(),
            scroll: compositor::ScrollOffsets::from([(
                ElementId::VIEWPORT,
                gfx::PointF::new(0.0, 0.0),
            )]),
        };
        let view = Arc::new(view);
        let pre = paint::pre_paint_frame_tree(
            &view,
            &Default::default(),
            &stuck,
            &Default::default(),
            1.0,
            gfx::PointF::new(0.0, 0.0),
            None,
        );
        let composited = layers.unwrap_or_else(|| paint::composited_scrollers(&pre.trees));
        let artifact = Arc::new(paint::paint(
            &view,
            &pre,
            size,
            &Painted(painted),
            &mut Default::default(),
        ));
        let region = paint::main_thread_scroll_hit_test_region(&artifact, &pre, &composited);
        let attribution = paint::frame_attribution_region(&artifact, &pre, &composited);
        let remote_ask = paint::remote_frame_hit_test_ask(&view, &artifact, &pre, &composited);
        compositor.update(
            &artifact,
            &pre.trees,
            size,
            &composited,
            &region,
            &attribution,
            &remote_ask,
            &sticky,
            true,
            &|_| None,
            &HashMap::new(),
        )
    }

    /// A layer that was there last time keeps its id and says what changed
    /// in it; a new one gets a new id and is rastered whole.
    /// Layers' bounds snap to whole tiles, so content changing size in one
    /// keeps its tiles.
    #[test]
    fn layers_snap_to_the_compositors_tiles() {
        assert_eq!(
            paint::LAYER_GRID,
            compositor::LayerTreeSettings::default().default_tile_size as f32
        );
    }

    #[test]
    fn a_layer_keeps_its_id_and_says_what_to_raster_again() {
        let page = |first: &str, scroller: &str| {
            format!(
                "<style>html, body {{ margin: 0 }} div {{ width: 100px }}</style>
                 {first}
                 <div style='height: 50px; background-color: COLOR'></div>
                 <div style='height: 100px; overflow: auto'><div style='height: 300px; background-color: green'></div></div>
                 <div style='height: 50px; background-color: blue'></div>{scroller}"
            )
        };
        let mut compositor = PaintArtifactCompositor::default();
        let (first, _) = compose(&mut compositor, &page("", "").replace("COLOR", "green"));
        assert_eq!(first.len(), 3, "before, the scroller, after");
        assert!(first.iter().all(|layer| layer.invalidation.is_none()));

        // The first box turned red: the document's layer rasters it again,
        // the others nothing.
        let (second, _) = compose(&mut compositor, &page("", "").replace("COLOR", "red"));
        let ids = |layers: &[PictureLayer]| layers.iter().map(|l| l.id).collect::<Vec<_>>();
        assert_eq!(ids(&second), ids(&first));
        let invalidation = |layer: &PictureLayer| layer.invalidation.as_deref().map(<[_]>::to_vec);
        assert_eq!(
            invalidation(&second[0]),
            Some(vec![gfx::RectF::new(0.0, 0.0, 100.0, 50.0)])
        );
        assert_eq!(invalidation(&second[1]), Some(vec![]));
        assert_eq!(invalidation(&second[2]), Some(vec![]));
        // Those with nothing to raster again keep their display lists.
        let same_list =
            |a: &PictureLayer, b: &PictureLayer| Arc::ptr_eq(&a.display_list, &b.display_list);
        assert!(!same_list(&second[0], &first[0]));
        assert!(same_list(&second[1], &first[1]) && same_list(&second[2], &first[2]));

        // Another scroller after the rest: the layers before it are the
        // same ones; it and the document's layer after it are new.
        let more = "<div style='height: 100px; overflow: auto'><div style='height: 300px; background-color: green'></div></div>
                    <div style='height: 50px; background-color: blue'></div>";
        let (third, _) = compose(&mut compositor, &page("", more).replace("COLOR", "red"));
        assert_eq!(third.len(), 5, "and the new scroller, and what is after it");
        assert_eq!(ids(&third)[..3], ids(&first)[..]);
        assert_ne!(third[3].id, third[4].id);
        assert!(
            third[3..]
                .iter()
                .all(|l| l.invalidation.is_none() && !ids(&first).contains(&l.id))
        );
    }

    /// A layer is known by what it starts with, not by where it comes: the
    /// box between two scrollers hidden, its layer goes and the scrollers
    /// are side by side, and the document's layer after them is the same,
    /// nothing to raster again. The first box in that one hidden too, it
    /// starts with another and takes the one in its place, rastering again
    /// only what that box painted: the next box's items, and the rest (the
    /// box clipped after them), are found as they were.
    #[test]
    fn a_layer_is_known_by_what_it_starts_with() {
        let page = |between: &str, first: &str| {
            format!(
                "<style>html, body {{ margin: 0 }} div {{ width: 100px; height: 50px }} \
                 .s {{ height: 100px; overflow: auto }} \
                 .s > div {{ height: 300px; background-color: green }}</style>\
                 <div style='background-color: green'></div><div class=s><div></div></div>\
                 <div style='background-color: blue; visibility: {between}'></div>\
                 <div class=s><div></div></div>\
                 <div style='background-color: yellow; visibility: {first}'></div>\
                 <div style='background-color: red'></div>\
                 <div style='overflow: hidden'><div style='background-color: purple'></div></div>"
            )
        };
        let ids = |layers: &[PictureLayer]| layers.iter().map(|l| l.id).collect::<Vec<_>>();
        let mut compositor = PaintArtifactCompositor::default();
        let (shown, _) = compose(&mut compositor, &page("visible", "visible"));
        assert_eq!(
            shown.len(),
            5,
            "the document's, between the scrollers, after them"
        );
        let (hidden, _) = compose(&mut compositor, &page("hidden", "visible"));
        assert_eq!(
            ids(&hidden),
            [shown[0].id, shown[1].id, shown[3].id, shown[4].id]
        );
        assert_eq!(hidden[3].invalidation.as_deref(), Some(&[][..]));
        assert!(Arc::ptr_eq(&hidden[3].display_list, &shown[4].display_list));

        let (first_hidden, _) = compose(&mut compositor, &page("hidden", "hidden"));
        assert_eq!(ids(&first_hidden), ids(&hidden));
        let origin = first_hidden[3].properties.origin;
        let at = |y: f32| gfx::RectF::new(-origin.x, y - origin.y, 100.0, 50.0);
        assert_eq!(
            first_hidden[3].invalidation.as_deref(),
            Some(&[at(300.0)][..]),
            "the yellow box then, not the red one"
        );
    }

    /// A layer that starts with an item no layer did takes the one in its
    /// place only if no layer starting the same takes it, and the
    /// document's layer is the same one whatever it starts with: a
    /// scroller come before the rest, the document's layer is empty, and
    /// the green box starts a layer where the red box's was, which keeps
    /// its id.
    #[test]
    fn a_new_layer_takes_none_another_starts_with() {
        let page = |before: &str| {
            format!(
                "<style>html, body {{ margin: 0 }} div {{ width: 100px; height: 50px }} \
                 .s {{ height: 100px; overflow: auto }} \
                 .s > div {{ height: 300px; background-color: green }}</style>\
                 <div class=s style='display: {before}'><div></div></div>\
                 <div style='background-color: green'></div>\
                 <div class=s><div></div></div><div style='background-color: red'></div>"
            )
        };
        let mut compositor = PaintArtifactCompositor::default();
        let (without, _) = compose(&mut compositor, &page("none"));
        assert_eq!(without.len(), 3);
        let (with, _) = compose(&mut compositor, &page("block"));
        assert_eq!(with.len(), 5);
        assert_eq!(
            [with[0].id, with[3].id, with[4].id],
            [without[0].id, without[1].id, without[2].id],
            "the document's, the scroller, the document's after it"
        );
        let old: Vec<_> = without.iter().map(|l| l.id).collect();
        assert!(!old.contains(&with[1].id) && !old.contains(&with[2].id));
    }

    /// Each container that is a layer has a scroll node, its parent the
    /// nearest such around it (past one that isn't, with nothing to
    /// scroll), and the region goes where what it covers moves: in the
    /// outer one's node, or the trees'.
    #[test]
    fn the_scroll_tree_has_the_containers_that_are_layers_and_their_regions() {
        // The first box and the box in the outer one not layers.
        let (_, trees) = compose_layers(
            &mut PaintArtifactCompositor::default(),
            "<style>html, body { margin: 0 } .layer { width: 200px; height: 100px; overflow: auto }</style>
             <div style='width: 100px; height: 50px; overflow: auto'><div style='height: 300px'></div></div>
             <div class=layer id=outer>
               <div style='overflow: auto'>
                 <div class=layer id=inner><div style='height: 300px'></div></div>
               </div>
               <div style='width: 100px; height: 50px; overflow: auto'><div style='height: 300px'></div></div>
               <div style='height: 300px'></div>
             </div>",
            &|_| None,
            Some(vec![false, true, false, true, false]),
        );
        let parents: Vec<_> = trees.scroll.iter().map(|node| node.parent).collect();
        assert_eq!(parents, [None, Some(ScrollNodeId(0))], "outer, then inner");
        assert_eq!(
            trees.main_thread_scroll_hit_test_region.len(),
            1,
            "the first box"
        );
        assert_eq!(
            trees.scroll[0].main_thread_scroll_hit_test_region.len(),
            1,
            "the box in the outer one"
        );
        assert!(
            trees.scroll[1]
                .main_thread_scroll_hit_test_region
                .is_empty()
        );
    }

    /// A container the user can't scroll but that keeps what is scrolled
    /// over it has a scroll node, no layer: its parent the container around
    /// it, the one in it its child; one that keeps nothing has none.
    #[test]
    fn the_scroll_tree_has_the_containers_that_keep_overscroll() {
        let nodes = |style: &str| {
            let (layers, trees) = compose(
                &mut PaintArtifactCompositor::default(),
                &format!(
                    "<style>html, body {{ margin: 0 }} .s {{ height: 50px; overflow: auto }}</style>
                     <div class=s><div style='{style}'>
                       <div class=s><div style='height: 300px'></div></div>
                     </div><div style='height: 300px'></div></div>"
                ),
            );
            let nodes: Vec<_> = trees
                .scroll
                .iter()
                .map(|node| {
                    let keeps = node.scroller.overscroll_behavior;
                    let parent = node.parent.map(|parent| parent.0);
                    (parent, keeps.propagates_x, keeps.propagates_y)
                })
                .collect();
            (layers.len(), nodes)
        };
        let (layers, plain) = nodes("overflow: hidden");
        assert_eq!(plain, [(None, true, true), (Some(0), true, true)]);
        for (style, x, y) in [
            ("overflow: hidden; overscroll-behavior: none", false, false),
            (
                "overflow: auto; overscroll-behavior-y: contain",
                true,
                false,
            ),
            (
                "overflow: auto; overscroll-behavior-x: contain",
                false,
                true,
            ),
        ] {
            let all = [(None, true, true), (Some(0), x, y), (Some(1), true, true)];
            assert_eq!(nodes(style), (layers, all.to_vec()), "{style}");
        }
        let visible = nodes("overscroll-behavior: contain");
        assert_eq!(visible, (layers, plain), "not a scroll container");
    }

    /// What a container's scrollbars look like goes along with it, whose
    /// they are: a fieldset's are on the box in it, which scrolls.
    #[test]
    fn the_scroll_tree_has_what_the_page_says_of_the_scrollbars() {
        use gfx::{Color, ScrollbarBarStyle, ScrollbarThickness, ScrollbarThumbStyle};
        for tag in ["div", "fieldset"] {
            let scrollbars_of = |class: &str, style: &str| {
                let (_, trees) = compose(
                    &mut PaintArtifactCompositor::default(),
                    &format!(
                        "<style>.ours::-webkit-scrollbar {{ width: 7px; height: 7px }}</style>
                         <{tag} class='{class}' style='overflow: auto; height: 50px; {style}'>
                           <div style='height: 300px'></div></{tag}>"
                    ),
                );
                let [node] = &trees.scroll[..] else {
                    panic!("one container: {:?}", trees.scroll);
                };
                let style = node.scrollbars.as_deref()?;
                assert_eq!(style.vertical, style.horizontal);
                Some(style.vertical)
            };
            let scrollbars = |style: &str| scrollbars_of("", style);
            let thickness = |thickness| ScrollbarBarStyle {
                thickness,
                ..Default::default()
            };
            assert_eq!(scrollbars(""), None, "{tag}");
            assert_eq!(scrollbars("scrollbar-gutter: stable"), None, "{tag}");
            assert_eq!(
                scrollbars("scrollbar-width: none"),
                Some(thickness(ScrollbarThickness::None)),
                "{tag}"
            );
            assert_eq!(
                scrollbars("scrollbar-width: thin"),
                Some(thickness(ScrollbarThickness::Thin)),
                "{tag}"
            );
            assert_eq!(
                scrollbars("color: #010203; scrollbar-color: currentcolor lime"),
                Some(ScrollbarBarStyle {
                    thickness: ScrollbarThickness::Auto,
                    thumb: Some(ScrollbarThumbStyle::of_color(Color::rgb(1, 2, 3))),
                    track: Some(Color::rgb(0, 255, 0)),
                }),
                "{tag}"
            );
            assert_eq!(
                scrollbars_of("ours", ""),
                Some(ScrollbarBarStyle {
                    thickness: ScrollbarThickness::Px(7.0),
                    thumb: Some(ScrollbarThumbStyle::of_color(Color::TRANSPARENT)),
                    track: Some(Color::TRANSPARENT),
                }),
                "{tag}"
            );
            assert_eq!(
                scrollbars_of("ours", "scrollbar-width: thin"),
                Some(thickness(ScrollbarThickness::Thin)),
                "{tag}"
            );
        }
    }

    /// A page with a canvas, `style` around it, between two boxes.
    /// The effects around the layers are the compositor's: an opacity
    /// around a scroller's layers (its background's and its content's)
    /// handed to it; an effect synthesized at a rounded clip around a
    /// rounded scroller (its quad cut to that one), and at a turned one
    /// (drawn in its space); each layer in its innermost.
    #[test]
    fn the_effects_around_the_layers_are_the_compositors() {
        use compositor::RenderSurfaceReason::{ClipAxisAlignment, Opacity, RoundedCorner};
        let (layers, trees) = compose(
            &mut PaintArtifactCompositor::default(),
            "<style>html, body { margin: 0 } .scroller { height: 50px; overflow: auto }
               .tall { height: 300px; background-color: green }</style>
             <div style='opacity: 0.5'>
               <div class=scroller style='background-color: yellow'><div class=tall></div></div>
             </div>
             <div style='height: 100px; overflow: hidden; border-radius: 20px'>
               <div class=scroller style='border-radius: 10px'><div class=tall></div></div>
             </div>
             <div class=scroller style='width: 100px; border-radius: 10px; transform: rotate(30deg)'>
               <div class=tall></div>
             </div>",
        );
        // In paint order: the rounded scroller in flow, then the stacking
        // contexts.
        let reasons: Vec<_> = trees
            .effect
            .iter()
            .map(|e| e.render_surface_reason)
            .collect();
        assert_eq!(
            reasons,
            [
                None,
                Some(RoundedCorner),
                Some(Opacity),
                Some(ClipAxisAlignment)
            ]
        );
        let of = |reason| {
            trees
                .effect
                .iter()
                .position(|e| e.render_surface_reason == Some(reason))
                .unwrap()
        };
        assert_eq!(trees.effect[of(Opacity)].opacity, 0.5);
        let in_effect = |effect: usize| {
            layers
                .iter()
                .filter(|l| l.properties.effect == EffectNodeId(effect))
                .count()
        };
        assert_eq!(
            in_effect(of(Opacity)),
            2,
            "the scroller's background and content"
        );
        assert_eq!(
            in_effect(of(RoundedCorner)),
            1,
            "the rounded scroller's content"
        );
        assert_eq!(
            in_effect(of(ClipAxisAlignment)),
            1,
            "the turned scroller's content"
        );
        // The one synthesized at the outer rounded clip has it, which its
        // quad is cut to; the one at the turned clip is in the clip around
        // it (the root's), the clip drawn in its render surface.
        let rounded = &trees.clip[trees.effect[of(RoundedCorner)].clip.0];
        assert_eq!(rounded.radii[0].width, 20.0);
        assert_eq!(trees.effect[of(ClipAxisAlignment)].clip, ClipNodeId(0));
    }

    /// A filter around a scroller's layers is the compositor's, with a
    /// render surface whatever it controls (Viz draws the filter on it).
    #[test]
    fn a_filter_around_layers_is_the_compositors() {
        let (layers, trees) = compose(
            &mut PaintArtifactCompositor::default(),
            "<style>html, body { margin: 0 }</style>
             <div style='filter: blur(2px)'>
               <div style='height: 50px; overflow: auto; background-color: yellow'>
                 <div style='height: 300px; background-color: green'></div>
               </div>
             </div>",
        );
        let [_, filter] = &trees.effect[..] else {
            panic!("the root's and the filter's: {:?}", trees.effect);
        };
        assert_eq!(
            filter.render_surface_reason,
            Some(compositor::RenderSurfaceReason::Filter)
        );
        assert_eq!(
            filter.filter,
            Some(compositor_paint::ImageFilter::Blur { sigma: 2.0 })
        );
        assert_eq!(filter.opacity, 1.0);
        let in_filter = layers
            .iter()
            .filter(|l| l.properties.effect == EffectNodeId(1))
            .count();
        assert_eq!(in_filter, 2, "the scroller's background and content");
    }

    #[test]
    fn backdrop_filter_maps_reasons_combined_filter_and_backdrop_root() {
        use compositor::RenderSurfaceReason;
        let (layers, trees) = compose(
            &mut PaintArtifactCompositor::default(),
            "<style>html, body { margin: 0 }</style>
             <div style='clip-path: inset(2px)'>
               <div style='opacity: 0.6'>
                 <div style='width: 80px; height: 40px; border-radius: 8px;
                      opacity: 0.5; backdrop-filter: blur(4px); filter: sepia(1)'></div>
               </div>
             </div>",
        );
        let [_, outer, mid, bf] = &trees.effect[..] else {
            panic!(
                "expected root, clip-path effect, opacity BackdropScope, combined backdrop-filter: {:?}",
                trees.effect
            );
        };
        assert_eq!(outer.render_surface_reason, None);
        assert_eq!(
            mid.render_surface_reason,
            Some(RenderSurfaceReason::BackdropScope)
        );
        assert_eq!(mid.opacity, 0.6);
        assert_eq!(
            bf.render_surface_reason,
            Some(RenderSurfaceReason::BackdropFilter)
        );
        assert_eq!(bf.opacity, 0.5);
        assert!(bf.filter.is_some());
        assert_eq!(
            bf.backdrop_filter,
            Some(compositor_paint::ImageFilter::Blur { sigma: 4.0 })
        );
        assert_eq!(
            bf.backdrop_filter_bounds,
            Some(gfx::RRectF::uniform(
                gfx::RectF::new(0.0, 0.0, 80.0, 40.0),
                8.0,
            ))
        );
        assert!(
            layers
                .iter()
                .any(|l| l.properties.effect == EffectNodeId(3)
                    && l.bounds == SizeF::new(0.0, 0.0)),
            "empty backdrop-filter element retains a zero-sized picture layer: {layers:?}"
        );
    }

    /// What is mixed with other layers is mixed by the compositor: its
    /// effect has the mode, and a render surface, as its group has.
    #[test]
    fn what_is_mixed_with_other_layers_has_its_mode() {
        use BlendMode as Viz;
        use compositor::RenderSurfaceReason as Reason;
        let of = |style: &str| {
            let html = format!(
                "<style>html, body {{ margin: 0 }} \
                 .s {{ position: relative; height: 50px; overflow: auto; width: 100px }}\
                 .t {{ height: 300px; background: green }}</style>\
                 <div><div class=s><div class=t></div></div>\
                   <div style='{style}'><div class=s style='border-radius: 9px'>\
                     <div class=t></div></div></div></div>"
            );
            let (_, trees) = compose(&mut PaintArtifactCompositor::default(), &html);
            let effects = trees.effect.into_iter().skip(1);
            effects.collect::<Vec<EffectNode>>()
        };
        let nodes = |effects: &[EffectNode]| {
            let nodes = effects.iter();
            nodes
                .map(|e| (e.parent.unwrap().0, e.blend_mode, e.render_surface_reason))
                .collect::<Vec<_>>()
        };
        let page = (0, Viz::SrcOver, Some(Reason::BackdropScope));
        for (name, mode) in [
            ("multiply", Viz::Multiply),
            ("screen", Viz::Screen),
            ("overlay", Viz::Overlay),
            ("darken", Viz::Darken),
            ("lighten", Viz::Lighten),
            ("color-dodge", Viz::ColorDodge),
            ("color-burn", Viz::ColorBurn),
            ("hard-light", Viz::HardLight),
            ("soft-light", Viz::SoftLight),
            ("difference", Viz::Difference),
            ("exclusion", Viz::Exclusion),
            ("hue", Viz::Hue),
            ("saturation", Viz::Saturation),
            ("color", Viz::Color),
            ("luminosity", Viz::Luminosity),
            ("plus-lighter", Viz::Plus),
        ] {
            assert_eq!(
                nodes(&of(&format!("mix-blend-mode: {name}"))),
                [page, (1, mode, Some(Reason::BlendMode))],
                "{name}"
            );
        }
        // Whatever else its render surface is for.
        for (style, reason) in [
            ("filter: blur(1px)", Reason::Filter),
            ("backdrop-filter: blur(1px)", Reason::BackdropFilter),
            ("mask: linear-gradient(red, red)", Reason::Mask),
        ] {
            let mixed = of(&format!("mix-blend-mode: hue; opacity: 0.5; {style}"));
            assert_eq!(
                nodes(&mixed)[..2],
                [page, (1, Viz::Hue, Some(reason))],
                "{style}"
            );
            assert_eq!(mixed[1].opacity, 0.5);
        }
        // The outermost has it, of those between the two, in the space and
        // the clip of the group.
        let path = "clip-path: polygon(0 0, 90px 0, 9px 90px); transform: translate(5px)";
        let effects = of(&format!("mix-blend-mode: hue; opacity: 0.5; {path}"));
        assert_eq!(
            nodes(&effects),
            [
                page,
                (1, Viz::Hue, Some(Reason::BlendMode)),
                (2, Viz::SrcOver, Some(Reason::ClipPath)),
                (3, Viz::SrcOver, Some(Reason::BlendMode)),
            ]
        );
        let [group, outer, path, own] = &effects[..] else {
            unreachable!()
        };
        assert_eq!((outer.transform, outer.clip), (group.transform, group.clip));
        assert_ne!(path.transform, group.transform);
        assert_eq!((outer.opacity, own.opacity), (1.0, 0.5));
    }

    /// A path clip around layers is the compositor's: an effect
    /// synthesized at it (`ClipPath`, its clip the path's), and a mask
    /// layer of its paths last in it, blended `DstIn`, in the clip's
    /// space over their bounds; painted again the same, the same layer,
    /// nothing to raster again. In a fixed box, the mask is fixed too.
    #[test]
    fn a_path_clips_mask_layer_is_last_in_its_effect() {
        let page = |position: &str| {
            format!(
                "<style>html, body {{ margin: 0 }}</style>
                 <div style='{position}; left: 10px; top: 20px; width: 100px; height: 50px; overflow: auto;
                             background-color: yellow; clip-path: polygon(0 0, 100% 0, 0 100%)'>
                   <div style='height: 300px; background-color: green'></div>
                 </div>"
            )
        };
        let mut compositor = PaintArtifactCompositor::default();
        let (layers, trees) = compose(&mut compositor, &page("position: absolute"));
        let masks: Vec<usize> = (0..layers.len())
            .filter(|&at| layers[at].properties.blend_mode == BlendMode::DstIn)
            .collect();
        assert_eq!(masks, [layers.len() - 1], "last");
        let mask = &layers[masks[0]];
        let effect = &trees.effect[mask.properties.effect.0];
        assert_eq!(
            effect.render_surface_reason,
            Some(RenderSurfaceReason::ClipPath)
        );
        assert_eq!(effect.clip, mask.properties.clip);
        assert!(trees.clip[effect.clip.0].paths.is_some());
        // The scroller's content and the mask (its background is in the
        // page's layer, which paint cuts to the paths itself).
        let in_effect = layers
            .iter()
            .filter(|l| l.properties.effect == mask.properties.effect)
            .count();
        assert_eq!(in_effect, 2);
        assert_eq!(mask.bounds, SizeF::new(100.0, 50.0));
        assert_eq!(mask.properties.origin, gfx::PointF::new(10.0, 20.0));
        assert!(!mask.contents_opaque && !mask.properties.fixed);
        let (id, list) = (mask.id, mask.display_list.clone());

        let (again, _) = compose(&mut compositor, &page("position: absolute"));
        let mask = again.last().unwrap();
        assert_eq!(mask.id, id);
        assert!(Arc::ptr_eq(&mask.display_list, &list));
        assert_eq!(mask.invalidation.as_deref(), Some(&[][..]));

        let (fixed, _) = compose(&mut compositor, &page("position: fixed"));
        let mask = fixed.last().unwrap();
        assert_eq!(mask.properties.blend_mode, BlendMode::DstIn);
        assert!(mask.properties.fixed);

        // Bounds of half pixels: the mask over the whole pixels around.
        let (half, _) = compose(
            &mut compositor,
            &page("position: absolute").replace("left: 10px", "left: 10.5px"),
        );
        let mask = half.last().unwrap();
        assert_eq!(mask.properties.origin, gfx::PointF::new(10.0, 20.0));
        assert_eq!(mask.bounds, SizeF::new(101.0, 50.0));
    }

    /// The mask of what is in layers is a layer, last in the effect it masks,
    /// over what the box is, blended `DstIn`; painted again the same, the same
    /// layer, nothing to raster again. The scroller's scrollbars are in that
    /// effect.
    #[test]
    fn a_mask_layer_is_last_in_its_effect() {
        let page = "<style>html, body { margin: 0 }</style>
             <div style='width: 100px; height: 50px; overflow: auto; background-color: yellow;
                         margin: 20px 10px; opacity: 0.5;
                         mask-image: linear-gradient(red, transparent)'>
               <div style='height: 300px; background-color: green'></div>
             </div>
             <div style='position: relative'>After</div>";
        let mut compositor = PaintArtifactCompositor::default();
        let (layers, trees) = compose(&mut compositor, page);
        let masks: Vec<usize> = (0..layers.len())
            .filter(|&at| layers[at].properties.blend_mode == BlendMode::DstIn)
            .collect();
        let [at] = masks[..] else {
            panic!("a mask: {masks:?}");
        };
        let mask = &layers[at];
        let in_effect: Vec<usize> = (0..layers.len())
            .filter(|&at| layers[at].properties.effect == mask.properties.effect)
            .collect();
        assert_eq!(in_effect, [at - 2, at - 1, at]);
        assert_eq!(at, layers.len() - 2);
        let effect = &trees.effect[mask.properties.effect.0];
        assert_eq!(
            effect.render_surface_reason,
            Some(RenderSurfaceReason::Mask)
        );
        assert_eq!(effect.opacity, 0.5);
        assert_eq!(trees.scroll[0].effect, mask.properties.effect);
        assert_eq!(mask.bounds, SizeF::new(100.0, 50.0));
        assert_eq!(mask.properties.origin, gfx::PointF::new(10.0, 20.0));
        let (id, list) = (mask.id, mask.display_list.clone());

        let (again, _) = compose(&mut compositor, page);
        assert_eq!(again[at].id, id);
        assert!(Arc::ptr_eq(&again[at].display_list, &list));
        assert_eq!(again[at].invalidation.as_deref(), Some(&[][..]));
    }

    /// With a `backdrop-filter`, it is drawn as it is, in an effect in that
    /// one's, which Viz masks with.
    #[test]
    fn a_mask_of_a_backdrop_filter_is_in_an_effect_of_its_own() {
        let (layers, trees) = compose(
            &mut PaintArtifactCompositor::default(),
            "<div style='width: 100px; height: 50px; backdrop-filter: blur(4px);
                         mask-image: linear-gradient(red, transparent)'>Text</div>",
        );
        let mask = layers.last().unwrap();
        assert_eq!(mask.properties.blend_mode, BlendMode::SrcOver);
        let effect = &trees.effect[mask.properties.effect.0];
        assert_eq!(
            effect.render_surface_reason,
            Some(RenderSurfaceReason::BackdropMask)
        );
        let of_box = effect.parent.unwrap();
        assert!(trees.effect[of_box.0].backdrop_filter.is_some());
        let before = &layers[layers.len() - 2];
        assert_eq!(before.properties.effect, of_box);
        assert!(
            layers
                .iter()
                .all(|l| l.properties.blend_mode == BlendMode::SrcOver)
        );
    }

    fn canvas_page(style: &str) -> String {
        format!(
            "<style>html, body {{ margin: 0 }}</style>
             <div style='height: 10px; background: red'></div>
             <div style='{style}'><canvas width=20 height=10 style='display: block; margin: 5px; border: 1px solid'></canvas></div>
             <div>after</div>"
        )
    }

    /// A canvas is painted into the layer it is in, between what is
    /// painted before and after it, its snapshot an image there as paint
    /// has it: no layer of its own, whatever the size of its bitmap (past
    /// the biggest texture Viz takes too), turned or scaled to nothing.
    #[test]
    fn a_canvas_is_painted_into_the_layer_it_is_in() {
        let too_big = protocol::viz::MAX_TEXTURE_SIZE + 1;
        for (style, size) in [
            ("", gfx::Size::new(1, 1)),
            ("", gfx::Size::new(too_big, 1)),
            ("transform: rotate(10deg)", gfx::Size::new(1, 1)),
            ("transform: scale(0, 1)", gfx::Size::new(1, 1)),
        ] {
            let pixels = vec![0; gfx::Size::checked_byte_size(size).unwrap()];
            let snapshot = gfx::ImageData::decoded(size, pixels);
            let (layers, _) = compose_with(
                &mut PaintArtifactCompositor::default(),
                &canvas_page(style),
                &|_| Some(snapshot.clone()),
            );
            let [Layer::Picture(picture)] = &layers[..] else {
                panic!("{style} {size:?}: {layers:?}");
            };
            assert!(
                picture.display_list.ops().iter().any(|op| matches!(
                    op,
                    compositor_paint::PaintOp::DrawImage { image, .. } if image.id == snapshot.id
                )),
                "{style} {size:?}"
            );
        }
    }

    /// A sticky box the compositor moves: its translation node has layout's
    /// constraints, its scroller the viewport, and the sticky box moving
    /// its containing block the node of that box; the regions in it are in
    /// its space.
    #[test]
    fn a_sticky_boxs_node_has_its_constraints() {
        // The container in the outer box not a layer.
        let (layers, trees) = compose_layers(
            &mut PaintArtifactCompositor::default(),
            "<style>html, body { margin: 0 }</style>
             <div style='height: 50px'></div>
             <div style='position: sticky; top: 0; height: 100px; background: green'>
               <div style='height: 20px'></div>
               <div style='position: sticky; top: 5px; height: 20px; background: blue'></div>
               <div style='width: 50px; height: 40px; overflow: auto'>
                 <div style='height: 100px'></div>
               </div>
             </div>
             <div style='height: 2000px'></div>",
            &|_| None,
            Some(vec![false]),
        );
        let layers: Vec<PictureLayer> = layers
            .into_iter()
            .map(|layer| match layer {
                Layer::Picture(layer) => layer,
                _ => panic!("a picture layer"),
            })
            .collect();
        let sticky: Vec<(TransformNodeId, StickyPositionConstraint)> = trees
            .transform
            .iter()
            .enumerate()
            .filter_map(|(index, node)| Some((TransformNodeId(index), node.sticky?)))
            .collect();
        let [(outer, o), (_, inner)] = sticky[..] else {
            panic!("two sticky boxes the compositor moves: {sticky:?}");
        };
        assert_eq!(o.scroller, ElementId::VIEWPORT);
        assert_eq!(o.sticky_box, gfx::RectF::new(0.0, 50.0, 400.0, 100.0));
        assert_eq!(o.inset, [Some(0.0), None, None, None]);
        assert_eq!(o.shifting_containing_block, None);
        assert_eq!(o.pixel_snap_offset, gfx::PointF::new(0.0, 50.0));
        assert_eq!(inner.shifting_containing_block, Some(outer));
        assert_eq!(inner.inset, [Some(5.0), None, None, None]);
        // The two boxes' own layers.
        let in_sticky = layers
            .iter()
            .filter(|layer| {
                trees.transform[layer.properties.transform.0]
                    .sticky
                    .is_some()
            })
            .count();
        assert_eq!(in_sticky, 2);
        // Regions for each, in order: the container that isn't a layer, at
        // 40 in the outer box (laid out at 50), 1px grown; none in the
        // inner one.
        let [regions, inner_regions] = &trees.sticky_regions[..] else {
            panic!("two sticky boxes' regions: {:?}", trees.sticky_regions);
        };
        assert_eq!(regions.transform, outer);
        assert_eq!(
            regions.main_thread_scroll_hit_test_region[..],
            [gfx::RectF::new(-1.0, 89.0, 52.0, 42.0)]
        );
        assert!(inner_regions.main_thread_scroll_hit_test_region.is_empty());
    }

    #[test]
    fn subframe_root_is_transparent_and_remote_frame_becomes_surface_layer() {
        struct RemotePainted {
            owner: gfx::NodeId,
        }
        impl paint::PaintImages for RemotePainted {
            fn remote_frame(&self, element: gfx::NodeId) -> Option<paint::RemoteFramePaint> {
                (element == self.owner).then_some(paint::RemoteFramePaint::Live)
            }
        }

        let html = "<style>html, body { margin: 0 }</style>
             <iframe style='display: block; width: 120px; height: 80px; border: 0'></iframe>";
        let (mut tree, _, mut text) = crate::testing::box_tree(html);
        let viewport = SizeF::new(400.0, 300.0);
        let view = Arc::new(tree.layout(viewport, &mut text));
        let size = layout::document_size(&view);
        let iframe = {
            fn find_iframe(fragment: &layout::BoxFragment) -> Option<gfx::NodeId> {
                if fragment.object_rect.is_some() {
                    return fragment.node;
                }
                fragment
                    .children
                    .iter()
                    .find_map(|c| find_iframe(&c.fragment))
            }
            find_iframe(&view).expect("iframe node")
        };
        let stuck = layout::StickyState::default();
        let sticky = StickyBoxes::default();
        let pre = paint::pre_paint_frame_tree(
            &view,
            &Default::default(),
            &stuck,
            &Default::default(),
            1.0,
            gfx::PointF::new(0.0, 0.0),
            None,
        );
        let composited = paint::composited_scrollers(&pre.trees);
        let artifact = Arc::new(paint::paint(
            &view,
            &pre,
            size,
            &RemotePainted { owner: iframe },
            &mut Default::default(),
        ));
        let region = paint::main_thread_scroll_hit_test_region(&artifact, &pre, &composited);
        let attribution = paint::frame_attribution_region(&artifact, &pre, &composited);
        let remote_ask = paint::remote_frame_hit_test_ask(&view, &artifact, &pre, &composited);
        let surface_id = SurfaceId {
            frame_sink_id: protocol::viz::FrameSinkId {
                client_id: 9,
                sink_id: 2,
            },
            local_surface_id: protocol::viz::LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: protocol::viz::EmbedToken([0x33; 16]),
            },
        };

        // Subframe root (`is_main_frame = false`) paints onto a transparent
        // canvas and emits a `Layer::Surface` for the remote iframe.
        let mut compositor = PaintArtifactCompositor::default();
        let (layers, _) = compositor.update(
            &artifact,
            &pre.trees,
            size,
            &composited,
            &region,
            &attribution,
            &remote_ask,
            &sticky,
            false,
            &|node| (node == iframe).then_some((surface_id, None)),
            &HashMap::new(),
        );
        let pic = layers
            .iter()
            .find_map(|l| match l {
                Layer::Picture(p) => Some(p),
                _ => None,
            })
            .expect("subframe root picture layer");
        assert!(!pic.contents_opaque);
        assert_eq!(pic.background_color, Color::TRANSPARENT);

        let surface = layers
            .iter()
            .find_map(|l| match l {
                Layer::Surface(s) => Some(s),
                _ => None,
            })
            .expect("remote iframe surface layer");
        assert_eq!(surface.surface_range.end, surface_id);
        assert_eq!(surface.bounds, SizeF::new(120.0, 80.0));
        assert_eq!(compositor.foreign_layer(iframe), Some(surface.id));

        // Stable `LayerId` across a second update; main frame (`is_main_frame =
        // true`) has an opaque white root layer.
        let first_id = surface.id;
        let (layers2, _) = compositor.update(
            &artifact,
            &pre.trees,
            size,
            &composited,
            &region,
            &attribution,
            &remote_ask,
            &sticky,
            true,
            &|node| (node == iframe).then_some((surface_id, None)),
            &HashMap::new(),
        );
        let pic2 = layers2
            .iter()
            .find_map(|l| match l {
                Layer::Picture(p) => Some(p),
                _ => None,
            })
            .unwrap();
        assert!(pic2.contents_opaque);
        assert_eq!(pic2.background_color, Color::WHITE);
        let surface2 = layers2
            .iter()
            .find_map(|l| match l {
                Layer::Surface(s) => Some(s),
                _ => None,
            })
            .unwrap();
        assert_eq!(surface2.id, first_id);
    }

    #[test]
    fn perspective_layer_keeps_id_and_zero_invalidation_across_rotation_animation() {
        let html_for = |deg: i32| {
            format!(
                "<style>html, body {{ margin: 0 }}</style>
                 <div style='perspective: 400px; overflow: hidden; border-radius: 8px; width: 200px; height: 200px'>
                   <div id='card' style='width: 100px; height: 80px; background: red; transform: rotateY({deg}deg)'>
                     <div style='width: 30px; height: 20px; background: blue; transform: translate(10px, 5px)'></div>
                   </div>
                 </div>"
            )
        };
        let viewport = SizeF::new(400.0, 300.0);
        let mut compositor = PaintArtifactCompositor::default();
        let mut paint_one = |deg: i32| {
            let (mut tree, _, mut text) = crate::testing::box_tree(&html_for(deg));
            let view = Arc::new(tree.layout(viewport, &mut text));
            let size = layout::document_size(&view);
            let pre = paint::pre_paint(&view, &Default::default(), 1.0);
            let composited = paint::composited_scrollers(&pre.trees);
            let artifact = Arc::new(paint::paint(
                &view,
                &pre,
                size,
                &(),
                &mut Default::default(),
            ));
            let region = paint::main_thread_scroll_hit_test_region(&artifact, &pre, &composited);
            let attribution = paint::frame_attribution_region(&artifact, &pre, &composited);
            compositor.update(
                &artifact,
                &pre.trees,
                size,
                &composited,
                &region,
                &attribution,
                &Default::default(),
                &StickyBoxes::default(),
                true,
                &|_| None,
                &HashMap::new(),
            )
        };

        let (layers1, trees1) = paint_one(20);
        assert_eq!(layers1.len(), 2, "document + promoted perspective card");
        let Layer::Picture(card1) = &layers1[1] else {
            panic!("expected picture layer for perspective card");
        };
        let node1 = &trees1.transform[card1.properties.transform.0];
        assert!(
            !node1.flattens_inherited_transform,
            "direct child of perspective container must not flatten parent perspective"
        );
        let mut has_perspective_ancestor = false;
        let mut cur = Some(card1.properties.transform);
        while let Some(id) = cur {
            let n = &trees1.transform[id.0];
            if n.matrix.has_perspective() {
                has_perspective_ancestor = true;
                break;
            }
            assert!(
                !n.flattens_inherited_transform,
                "nodes between perspective container and rotated card must not flatten"
            );
            cur = n.parent;
        }
        assert!(
            has_perspective_ancestor,
            "ancestor compositor transform node carries perspective matrix: {:?}",
            trees1.transform
        );
        assert_ne!(
            card1.properties.clip,
            ClipNodeId(0),
            "ancestor rounded clip is handed to compositor"
        );

        // Rotate card to 40deg: keeps the same LayerId, reuses the exact same
        // DisplayItemList (zero raster invalidation), and updates the 4x4 matrix.
        let (layers2, trees2) = paint_one(40);
        assert_eq!(layers2.len(), 2);
        let Layer::Picture(card2) = &layers2[1] else {
            panic!("expected picture layer for perspective card");
        };
        assert_eq!(card2.id, card1.id, "LayerId stays stable across animation");
        assert!(
            card2
                .invalidation
                .as_ref()
                .is_some_and(|rects| rects.is_empty()),
            "pure transform rotation must produce zero raster invalidation: {:?}",
            card2.invalidation
        );
        assert!(Arc::ptr_eq(&card2.display_list, &card1.display_list));
        let node2 = &trees2.transform[card2.properties.transform.0];
        assert_ne!(node1.matrix, node2.matrix);
    }

    #[test]
    fn preserve_3d_transfers_sorting_context_id_and_flatten3d_reason() {
        let html = "<style>html, body { margin: 0 }</style>
            <div style='transform-style: preserve-3d; transform: rotateY(30deg)'>
              <div style='transform: translateZ(20px)'>
                <div style='transform-style: preserve-3d'>
                  <div style='width: 40px; height: 40px; background: red; transform: translateZ(-10px)'></div>
                  <div style='width: 40px; height: 40px; background: green; transform: translateZ(10px)'></div>
                </div>
              </div>
            </div>";
        let mut compositor = PaintArtifactCompositor::default();
        let (layers, trees) = compose(&mut compositor, html);
        let non_zero_ctxs: Vec<u32> = trees
            .transform
            .iter()
            .map(|n| n.sorting_context_id)
            .filter(|&id| id != 0)
            .collect();
        assert!(
            !non_zero_ctxs.is_empty(),
            "compositor transform tree must copy non-zero sorting_context_id"
        );
        assert!(
            trees
                .effect
                .iter()
                .any(|e| e.render_surface_reason == Some(RenderSurfaceReason::Flatten3d)),
            "nested preserve-3d must map CompositedEffect::Flatten3d to RenderSurfaceReason::Flatten3d"
        );
        let picture_ctxs: Vec<u32> = layers
            .iter()
            .map(|p| trees.transform[p.properties.transform.0].sorting_context_id)
            .filter(|&id| id != 0)
            .collect();
        assert_eq!(picture_ctxs.len(), 2);
        assert_eq!(picture_ctxs[0], picture_ctxs[1]);
    }

    #[test]
    fn composited_scroll_node_carries_padding_container_clip_effect_and_rtl() {
        let html = "<style>html, body { margin: 0 }</style>
            <div style='opacity: 0.5'>
              <div dir='rtl' style='width: 100px; height: 60px; border: 4px solid black; overflow: auto'>
                <div style='width: 80px; height: 240px; background: blue'></div>
              </div>
            </div>";
        let mut compositor = PaintArtifactCompositor::default();
        let (_layers, trees) = compose(&mut compositor, html);
        let node = trees
            .scroll
            .first()
            .expect("expected composited scroll container");
        assert!(
            node.is_rtl,
            "dir=rtl must propagate to ScrollTreeNode::is_rtl"
        );
        assert_eq!(
            node.container,
            gfx::RectF::new(4.0, 4.0, 100.0, 60.0),
            "container must be the padding box inside the 4px border"
        );
        assert_ne!(
            node.overflow_clip,
            ClipNodeId(0),
            "overflow_clip must reference the container's padding-box clip"
        );
        assert_ne!(
            node.effect,
            EffectNodeId(0),
            "effect must resolve to the ancestor opacity effect node"
        );
        assert!(
            (trees.effect[node.effect.0].opacity - 0.5).abs() < 1e-4,
            "resolved effect node carries container opacity"
        );
    }
}
