//! `viz::SurfaceAggregator`: flattens the surface tree into one frame.
//!
//! The root surface (the browser's own frame in a window, the tab's in
//! headless mode) embeds others with `SurfaceDrawQuad`s. Aggregation copies
//! the root frame's quads and puts each embedded surface's quads where its
//! `SurfaceDrawQuad` was: their matrices after the quad's, moved to its
//! origin, clipped to it, with the surface's background behind them. Resource ids are only unique per
//! client, so each one is renumbered (`DisplayResourceProvider`'s child to
//! parent mapping), the same way for as long as the client uses it, so a
//! renderer can keep its upload.

use std::collections::{HashMap, HashSet};

use base::SequenceNumber;
use gfx::{Color, RRectF, RectF, Size, Transform};
use protocol::viz::{
    CompositorFrame, CompositorRenderPass, DrawQuad, FrameSinkId, LocalSurfaceId, Material,
    RenderPassId, ResourceId, SharedQuadState, TransferableResource,
};

use crate::display::SharedImageHandle;

/// Latest frame per frame sink (`viz::SurfaceManager`, much simplified).
#[derive(Default)]
pub struct SurfaceManager {
    surfaces: HashMap<FrameSinkId, Surface>,
}

struct Surface {
    local_surface_id: LocalSurfaceId,
    frame: CompositorFrame,
    /// The shared images the frame's resources name, held while the frame
    /// is (Chromium's `DisplayResourceProvider` locks what a frame uses):
    /// one its client has destroyed since is still what this frame draws.
    images: HashMap<ResourceId, SharedImageHandle>,
}

impl SurfaceManager {
    /// Stores `frame` unless a frame for a newer `LocalSurfaceId` is already
    /// held. Returns whether the frame was accepted.
    pub fn submit(
        &mut self,
        sink: FrameSinkId,
        local_surface_id: LocalSurfaceId,
        frame: CompositorFrame,
        images: HashMap<ResourceId, SharedImageHandle>,
    ) -> bool {
        if let Some(current) = self.surfaces.get(&sink)
            && local_surface_id < current.local_surface_id
        {
            return false;
        }
        self.surfaces.insert(
            sink,
            Surface {
                local_surface_id,
                frame,
                images,
            },
        );
        true
    }

    pub fn latest(&self, sink: FrameSinkId) -> Option<&CompositorFrame> {
        self.surfaces.get(&sink).map(|surface| &surface.frame)
    }

    /// The shared image `sink`'s latest frame holds for its resource
    /// `resource`.
    fn image(&self, sink: FrameSinkId, resource: ResourceId) -> Option<&SharedImageHandle> {
        self.surfaces.get(&sink)?.images.get(&resource)
    }

    pub fn remove(&mut self, sink: FrameSinkId) {
        self.surfaces.remove(&sink);
    }
}

/// `viz::AggregatedFrame`: what a `DirectRenderer` draws.
pub struct AggregatedFrame<'a> {
    /// Root last, as in `CompositorFrame`: a pass before the quads that
    /// draw it. The aggregator makes one, of its clients' root passes.
    pub render_pass_list: Vec<CompositorRenderPass>,
    /// By the aggregated ids the quads use.
    pub resources: HashMap<ResourceId, &'a TransferableResource>,
    /// The shared images of those resources whose client made them by
    /// `CreateSharedImage`, by the same ids.
    pub images: HashMap<ResourceId, &'a SharedImageHandle>,
    pub background_color: Color,
    /// Size the root client produced the frame for, physical pixels.
    pub size_in_pixels: Size,
    /// Every frame sink a `SurfaceDrawQuad` pointed at, with a frame or not:
    /// a new frame from one of them needs a new draw.
    pub embedded: HashSet<FrameSinkId>,
}

/// The aggregator's state across frames: how resource ids are renumbered.
pub struct SurfaceAggregator {
    resource_ids: HashMap<(FrameSinkId, ResourceId), ResourceId>,
    /// From 1, never handed out twice: the renderer keeps what it uploaded
    /// under these.
    aggregated_ids: SequenceNumber<u64>,
}

impl Default for SurfaceAggregator {
    fn default() -> Self {
        Self {
            resource_ids: HashMap::new(),
            aggregated_ids: SequenceNumber::starting_at(1),
        }
    }
}

/// What one aggregation builds.
struct Output<'a> {
    quads: Vec<DrawQuad>,
    shared_quad_states: Vec<SharedQuadState>,
    resources: HashMap<ResourceId, &'a TransferableResource>,
    images: HashMap<ResourceId, &'a SharedImageHandle>,
    embedded: HashSet<FrameSinkId>,
    /// The ids used this time; the rest are dropped after.
    used_ids: HashMap<(FrameSinkId, ResourceId), ResourceId>,
}

impl SurfaceAggregator {
    /// `SurfaceAggregator::Aggregate`: the root sink's latest frame, with
    /// the surfaces it embeds (and theirs) put in. `None` until the root
    /// has a frame.
    pub fn aggregate<'a>(
        &mut self,
        manager: &'a SurfaceManager,
        root: FrameSinkId,
    ) -> Option<AggregatedFrame<'a>> {
        let frame = manager.latest(root)?;
        let root_pass = frame.root_pass()?;
        let mut out = Output {
            quads: Vec::new(),
            shared_quad_states: Vec::new(),
            resources: HashMap::new(),
            images: HashMap::new(),
            embedded: HashSet::new(),
            used_ids: HashMap::new(),
        };
        let mut path = vec![root];
        self.copy_frame(
            manager,
            root,
            frame,
            &Transform::IDENTITY,
            None,
            None,
            1.0,
            &mut path,
            &mut out,
        );
        // Ids nothing uses any more are forgotten, as a renderer drops
        // their uploads.
        self.resource_ids = out.used_ids;
        Some(AggregatedFrame {
            render_pass_list: vec![CompositorRenderPass {
                id: RenderPassId(1),
                output_rect: root_pass.output_rect,
                damage_rect: root_pass.output_rect,
                shared_quad_state_list: out.shared_quad_states,
                quad_list: out.quads,
            }],
            resources: out.resources,
            images: out.images,
            background_color: frame.metadata.root_background_color,
            size_in_pixels: frame.size_in_pixels(),
            embedded: out.embedded,
        })
    }

    /// Appends `frame`'s root pass, from `sink`, mapped by `to_target`
    /// into the aggregated frame's space, clipped to `clip` and faded by
    /// `opacity` (in that space). `path`: the sinks being copied, to stop a
    /// surface embedding itself.
    ///
    /// The frame's clips are in its own target space: they stay rects
    /// mapped by one that keeps the axes (Viz's only embedder, the
    /// browser's UI, moves a tab to its place). A turned one would need
    /// the frame drawn into a pass of its own and that turned (Chromium's
    /// render surface), which there isn't: its clips are their bounds
    /// mapped, and its rounded ones are left out.
    #[allow(clippy::too_many_arguments)]
    fn copy_frame<'a>(
        &mut self,
        manager: &'a SurfaceManager,
        sink: FrameSinkId,
        frame: &'a CompositorFrame,
        to_target: &Transform,
        clip: Option<RectF>,
        rounded: Option<RRectF>,
        opacity: f32,
        path: &mut Vec<FrameSinkId>,
        out: &mut Output<'a>,
    ) {
        let Some(pass) = frame.root_pass() else {
            return;
        };
        let resources: HashMap<ResourceId, &'a TransferableResource> =
            frame.resource_list.iter().map(|r| (r.id, r)).collect();
        let keeps_axes = to_target.preserves_2d_axis_alignment();
        let offset = to_target.as_translation();
        if !keeps_axes {
            tracing::debug!(
                ?sink,
                "a surface embedded turned: its clips are their bounds"
            );
        }
        // This pass's shared quad states, as added to the output.
        let mut states: HashMap<usize, usize> = HashMap::new();
        for quad in &pass.quad_list {
            let state = pass
                .shared_quad_state_list
                .get(quad.shared_quad_state)
                .copied()
                .unwrap_or_default();
            let quad_clip = intersect(clip, state.clip_rect.map(|r| to_target.map_rect(r)));
            // One rounded clip per quad: its own, moved with the frame,
            // else the embedder's. A frame scaled or turned keeps only its
            // embedder's (nothing embeds one so).
            let quad_rounded = match (state.rounded_clip, offset) {
                (Some(own), Some(offset)) => Some(own.offset(offset.x, offset.y)),
                _ => rounded,
            };
            let quad_opacity = opacity * state.opacity;
            let quad_to_target = to_target.then(&state.quad_to_target_transform);
            let quad_state = SharedQuadState {
                quad_to_target_transform: quad_to_target,
                quad_layer_rect: state.quad_layer_rect,
                clip_rect: quad_clip,
                rounded_clip: quad_rounded,
                opacity: quad_opacity,
            };
            match quad.material {
                Material::Surface {
                    surface_id,
                    fallback,
                    default_background_color,
                } => {
                    // The surface's frame, or else its fallback's
                    // (`SurfaceManager::GetLatestInFlightSurface`): a frame
                    // of either may change what is drawn.
                    let primary = surface_id.frame_sink_id;
                    out.embedded.insert(primary);
                    if let Some(fallback) = fallback {
                        out.embedded.insert(fallback.frame_sink_id);
                    }
                    let surface_clip =
                        intersect(quad_clip, Some(quad_to_target.map_rect(quad.rect)));
                    let (child_sink, child) = std::iter::once(primary)
                        .chain(fallback.map(|fallback| fallback.frame_sink_id))
                        .find_map(|sink| {
                            manager
                                .latest(sink)
                                .filter(|_| !path.contains(&sink))
                                .map(|frame| (sink, frame))
                        })
                        .unzip();
                    let child_sink = child_sink.unwrap_or(primary);
                    // Without a frame (or embedding itself), the default
                    // background.
                    let background = child.map_or(default_background_color, |child| {
                        child.metadata.root_background_color
                    });
                    if let Some(child) = child {
                        path.push(child_sink);
                        self.copy_frame(
                            manager,
                            child_sink,
                            child,
                            &quad_to_target.then(&Transform::translate(quad.rect.x, quad.rect.y)),
                            surface_clip,
                            quad_rounded,
                            quad_opacity,
                            path,
                            out,
                        );
                        path.pop();
                    }
                    // Behind the surface's quads (the list is front to back).
                    let index = push_state(
                        out,
                        SharedQuadState {
                            quad_to_target_transform: quad_to_target,
                            quad_layer_rect: None,
                            clip_rect: surface_clip,
                            rounded_clip: quad_rounded,
                            opacity: quad_opacity,
                        },
                    );
                    out.quads.push(DrawQuad {
                        rect: quad.rect,
                        shared_quad_state: index,
                        material: Material::SolidColor { color: background },
                    });
                }
                // Only a frame's root pass is copied, so the pass it draws
                // isn't there.
                Material::RenderPass { render_pass_id } => {
                    tracing::debug!(?sink, ?render_pass_id, "a render pass left out");
                }
                Material::Texture {
                    resource_id,
                    tex_coord_rect,
                    nearest_neighbor,
                } => {
                    let Some(&resource) = resources.get(&resource_id) else {
                        tracing::warn!(?sink, ?resource_id, "quad references a missing resource");
                        continue;
                    };
                    let id = self.aggregated_id(sink, resource_id, out);
                    out.resources.insert(id, resource);
                    if let Some(image) = manager.image(sink, resource_id) {
                        out.images.insert(id, image);
                    }
                    let index = *states
                        .entry(quad.shared_quad_state)
                        .or_insert_with(|| push_state(out, quad_state));
                    out.quads.push(DrawQuad {
                        rect: quad.rect,
                        shared_quad_state: index,
                        material: Material::Texture {
                            resource_id: id,
                            tex_coord_rect,
                            nearest_neighbor,
                        },
                    });
                }
                Material::SolidColor { color } => {
                    let index = *states
                        .entry(quad.shared_quad_state)
                        .or_insert_with(|| push_state(out, quad_state));
                    out.quads.push(DrawQuad {
                        rect: quad.rect,
                        shared_quad_state: index,
                        material: Material::SolidColor { color },
                    });
                }
            }
        }
    }

    /// The aggregated id for `sink`'s `id`: the one it had last time, or a
    /// new one.
    fn aggregated_id(
        &mut self,
        sink: FrameSinkId,
        id: ResourceId,
        out: &mut Output<'_>,
    ) -> ResourceId {
        let key = (sink, id);
        let aggregated = match self.resource_ids.get(&key) {
            Some(&aggregated) => aggregated,
            None => ResourceId(self.aggregated_ids.get_next()),
        };
        out.used_ids.insert(key, aggregated);
        aggregated
    }
}

fn push_state(out: &mut Output<'_>, state: SharedQuadState) -> usize {
    let index = out.shared_quad_states.len();
    out.shared_quad_states.push(state);
    index
}

fn intersect(a: Option<RectF>, b: Option<RectF>) -> Option<RectF> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.intersect(&b)),
        (a, None) => a,
        (None, b) => b,
    }
}

#[cfg(test)]
mod tests {
    use protocol::viz::{CompositorFrameMetadata, ResourceFormat, SurfaceId};

    use super::*;

    const BROWSER: FrameSinkId = FrameSinkId {
        client_id: 0,
        sink_id: 1,
    };
    const TAB: FrameSinkId = FrameSinkId {
        client_id: 1,
        sink_id: 1,
    };
    const RED: Color = Color::rgba(255, 0, 0, 255);
    const GREEN: Color = Color::rgba(0, 128, 0, 255);

    fn resource(id: u64) -> TransferableResource {
        TransferableResource {
            id: ResourceId(id),
            size: Size::new(4, 4),
            format: ResourceFormat::Rgba8Premul,
            pixels: protocol::BigBuffer::from(vec![0; 64]),
            shared_image: None,
        }
    }

    fn texture(id: u64, rect: RectF) -> DrawQuad {
        DrawQuad {
            rect,
            shared_quad_state: 0,
            material: Material::Texture {
                resource_id: ResourceId(id),
                tex_coord_rect: RectF::new(0.0, 0.0, 4.0, 4.0),
                nearest_neighbor: true,
            },
        }
    }

    fn bilinear(mut quad: DrawQuad) -> DrawQuad {
        if let Material::Texture {
            nearest_neighbor, ..
        } = &mut quad.material
        {
            *nearest_neighbor = false;
        }
        quad
    }

    fn solid(color: Color, rect: RectF) -> DrawQuad {
        DrawQuad {
            rect,
            shared_quad_state: 0,
            material: Material::SolidColor { color },
        }
    }

    fn surface(sink: FrameSinkId, rect: RectF) -> DrawQuad {
        DrawQuad {
            rect,
            shared_quad_state: 0,
            material: Material::Surface {
                surface_id: SurfaceId {
                    frame_sink_id: sink,
                    local_surface_id: LocalSurfaceId::default(),
                },
                fallback: None,
                default_background_color: Color::WHITE,
            },
        }
    }

    fn frame(
        quads: Vec<DrawQuad>,
        resources: Vec<TransferableResource>,
        background: Color,
    ) -> CompositorFrame {
        CompositorFrame {
            metadata: CompositorFrameMetadata {
                device_scale_factor: 1.0,
                frame_token: 1,
                root_background_color: background,
            },
            resource_list: resources,
            render_pass_list: vec![CompositorRenderPass {
                id: RenderPassId(1),
                output_rect: RectF::new(0.0, 0.0, 8.0, 8.0),
                damage_rect: RectF::new(0.0, 0.0, 8.0, 8.0),
                shared_quad_state_list: vec![SharedQuadState::default()],
                quad_list: quads,
            }],
        }
    }

    fn submit(manager: &mut SurfaceManager, sink: FrameSinkId, frame: CompositorFrame) {
        manager.submit(sink, LocalSurfaceId::default(), frame, HashMap::new());
    }

    /// The aggregated quads: where they are drawn (their rects mapped),
    /// clip, and what they draw.
    fn quads(frame: &AggregatedFrame<'_>) -> Vec<(RectF, Option<RectF>, Material)> {
        let pass = &frame.render_pass_list[0];
        pass.quad_list
            .iter()
            .map(|q| {
                let state = pass.shared_quad_state_list[q.shared_quad_state];
                (
                    state.quad_to_target_transform.map_rect(q.rect),
                    state.clip_rect,
                    q.material,
                )
            })
            .collect()
    }

    fn texture_id(material: Material) -> ResourceId {
        match material {
            Material::Texture { resource_id, .. } => resource_id,
            other => panic!("not a texture: {other:?}"),
        }
    }

    /// A surface with no frame yet shows its fallback's (the tab's
    /// renderer before, as another site's takes its place), then its own
    /// once it has one; with neither, the quad's background.
    #[test]
    fn a_surface_shows_its_fallback_till_it_has_a_frame() {
        const BEFORE: FrameSinkId = FrameSinkId {
            client_id: 2,
            sink_id: 2,
        };
        let embed = |manager: &mut SurfaceManager| {
            let mut quad = surface(TAB, RectF::new(0.0, 0.0, 8.0, 8.0));
            if let Material::Surface { fallback, .. } = &mut quad.material {
                *fallback = Some(SurfaceId {
                    frame_sink_id: BEFORE,
                    local_surface_id: LocalSurfaceId::default(),
                });
            }
            submit(manager, BROWSER, frame(vec![quad], vec![], Color::WHITE));
        };
        let drawn = |manager: &SurfaceManager| {
            let mut aggregator = SurfaceAggregator::default();
            let frame = aggregator.aggregate(manager, BROWSER).unwrap();
            let embedded = frame.embedded.clone();
            (
                quads(&frame).into_iter().map(|q| q.2).collect::<Vec<_>>(),
                embedded,
            )
        };
        let mut manager = SurfaceManager::default();
        embed(&mut manager);
        let (q, _) = drawn(&manager);
        assert_eq!(
            q,
            [Material::SolidColor {
                color: Color::WHITE
            }],
            "neither"
        );
        submit(
            &mut manager,
            BEFORE,
            frame(
                vec![solid(RED, RectF::new(0.0, 0.0, 2.0, 2.0))],
                vec![],
                GREEN,
            ),
        );
        let (q, embedded) = drawn(&manager);
        assert_eq!(
            q,
            [
                Material::SolidColor { color: RED },
                Material::SolidColor { color: GREEN },
            ],
            "the fallback's"
        );
        // A frame of either is drawn again.
        assert!(embedded.contains(&TAB) && embedded.contains(&BEFORE));
        submit(&mut manager, TAB, frame(vec![], vec![], Color::BLACK));
        let (q, _) = drawn(&manager);
        assert_eq!(
            q,
            [Material::SolidColor {
                color: Color::BLACK
            }],
            "its own"
        );
    }

    #[test]
    fn an_embedded_surface_goes_where_its_quad_is() {
        let mut manager = SurfaceManager::default();
        // The browser: a toolbar on top, the tab under it. Both use
        // resource id 1.
        submit(
            &mut manager,
            BROWSER,
            frame(
                vec![
                    texture(1, RectF::new(0.0, 0.0, 8.0, 2.0)),
                    surface(TAB, RectF::new(0.0, 2.0, 8.0, 6.0)),
                ],
                vec![resource(1)],
                Color::WHITE,
            ),
        );
        // The tab's frame is taller than the room it gets.
        submit(
            &mut manager,
            TAB,
            frame(
                vec![
                    solid(RED, RectF::new(1.0, 1.0, 2.0, 2.0)),
                    // Sampled bilinearly (a canvas's layer).
                    bilinear(texture(1, RectF::new(0.0, 0.0, 8.0, 8.0))),
                ],
                vec![resource(1)],
                GREEN,
            ),
        );
        let mut aggregator = SurfaceAggregator::default();
        let frame = aggregator.aggregate(&manager, BROWSER).unwrap();
        let q = quads(&frame);
        assert_eq!(q.len(), 4);
        // The toolbar first (front), then the tab's quads moved down by 2
        // and clipped to its quad, then the tab's background behind them.
        let tab_rect = Some(RectF::new(0.0, 2.0, 8.0, 6.0));
        assert_eq!((q[0].0, q[0].1), (RectF::new(0.0, 0.0, 8.0, 2.0), None));
        assert_eq!(
            q[1],
            (
                RectF::new(1.0, 3.0, 2.0, 2.0),
                tab_rect,
                Material::SolidColor { color: RED }
            )
        );
        assert_eq!((q[2].0, q[2].1), (RectF::new(0.0, 2.0, 8.0, 8.0), tab_rect));
        assert_eq!(
            q[3],
            (
                RectF::new(0.0, 2.0, 8.0, 6.0),
                tab_rect,
                Material::SolidColor { color: GREEN }
            )
        );
        // The two clients' resource 1 are two resources now.
        let (browser_id, tab_id) = (texture_id(q[0].2), texture_id(q[2].2));
        assert_ne!(browser_id, tab_id);
        assert!(std::ptr::eq(
            frame.resources[&browser_id],
            &manager.latest(BROWSER).unwrap().resource_list[0]
        ));
        assert!(std::ptr::eq(
            frame.resources[&tab_id],
            &manager.latest(TAB).unwrap().resource_list[0]
        ));
        assert_eq!(frame.embedded, HashSet::from([TAB]));
        // Each sampled as its client asked.
        let nearest = |material| matches!(material, Material::Texture { nearest_neighbor, .. } if nearest_neighbor);
        assert!(nearest(q[0].2));
        assert!(!nearest(q[2].2));
    }

    /// An embedded surface's quads keep their own matrices, after their
    /// embedding quad's and its place: a tab's turned layer stays turned
    /// where the tab is, its edges on its layer still, its clip moved.
    #[test]
    fn an_embedded_surfaces_quads_keep_their_matrices_after_its_quads() {
        let mut manager = SurfaceManager::default();
        let mut browser = frame(
            vec![surface(TAB, RectF::new(1.0, 2.0, 6.0, 6.0))],
            Vec::new(),
            Color::WHITE,
        );
        // The browser's own quads may be placed by a matrix too.
        browser.render_pass_list[0].shared_quad_state_list[0].quad_to_target_transform =
            Transform::translate(0.0, 1.0);
        submit(&mut manager, BROWSER, browser);
        let turned = Transform::translate(4.0, 0.0).then(&Transform::rotate(90.0));
        let layer = RectF::new(0.0, 0.0, 3.0, 2.0);
        let mut tab = frame(vec![solid(RED, layer)], Vec::new(), GREEN);
        tab.render_pass_list[0].shared_quad_state_list[0] = SharedQuadState {
            quad_to_target_transform: turned,
            quad_layer_rect: Some(layer),
            clip_rect: Some(RectF::new(0.0, 0.0, 4.0, 4.0)),
            ..SharedQuadState::default()
        };
        submit(&mut manager, TAB, tab);
        let mut aggregator = SurfaceAggregator::default();
        let frame = aggregator.aggregate(&manager, BROWSER).unwrap();
        let pass = &frame.render_pass_list[0];
        let red = &pass.quad_list[0];
        let state = pass.shared_quad_state_list[red.shared_quad_state];
        assert_eq!(red.rect, layer, "in its own space still");
        let placed = Transform::translate(1.0, 3.0).then(&turned);
        assert_eq!(state.quad_to_target_transform, placed);
        assert_eq!(state.quad_layer_rect, Some(layer));
        // Its clip, moved with the tab, within the tab's quad.
        assert_eq!(state.clip_rect, Some(RectF::new(1.0, 3.0, 4.0, 4.0)));
        // The tab's background is where its quad is, under the browser's
        // matrix.
        let background = &pass.quad_list[1];
        let behind = pass.shared_quad_state_list[background.shared_quad_state];
        assert_eq!(
            behind.quad_to_target_transform.map_rect(background.rect),
            RectF::new(1.0, 3.0, 6.0, 6.0)
        );
        assert_eq!(behind.clip_rect, Some(RectF::new(1.0, 3.0, 6.0, 6.0)));
    }

    #[test]
    fn an_embedded_surfaces_quads_keep_one_rounded_clip() {
        use gfx::{RRectF, SizeF};
        let mut manager = SurfaceManager::default();
        // The browser's tab quad is cut to rounded corners.
        let tab_corners = RRectF::uniform(RectF::new(0.0, 2.0, 8.0, 6.0), 2.0);
        let mut browser = frame(
            vec![surface(TAB, RectF::new(0.0, 2.0, 8.0, 6.0))],
            vec![],
            Color::WHITE,
        );
        browser.render_pass_list[0].shared_quad_state_list[0].rounded_clip = Some(tab_corners);
        submit(&mut manager, BROWSER, browser);
        // In the tab, one quad has rounded corners of its own (a rounded
        // scroller), the other none.
        let own = RRectF::new(RectF::new(1.0, 1.0, 4.0, 4.0), [SizeF::new(1.0, 1.0); 4]);
        let mut tab = frame(
            vec![
                DrawQuad {
                    shared_quad_state: 1,
                    ..solid(RED, RectF::new(1.0, 1.0, 4.0, 4.0))
                },
                solid(GREEN, RectF::new(0.0, 0.0, 8.0, 8.0)),
            ],
            vec![],
            GREEN,
        );
        tab.render_pass_list[0]
            .shared_quad_state_list
            .push(SharedQuadState {
                rounded_clip: Some(own),
                ..SharedQuadState::default()
            });
        submit(&mut manager, TAB, tab);
        let mut aggregator = SurfaceAggregator::default();
        let frame = aggregator.aggregate(&manager, BROWSER).unwrap();
        let pass = &frame.render_pass_list[0];
        let rounded: Vec<Option<RRectF>> = pass
            .quad_list
            .iter()
            .map(|q| pass.shared_quad_state_list[q.shared_quad_state].rounded_clip)
            .collect();
        // Its own, moved down with the tab; the tab's for the others and
        // the tab's background.
        assert_eq!(
            rounded,
            [
                Some(own.offset(0.0, 2.0)),
                Some(tab_corners),
                Some(tab_corners)
            ]
        );
    }

    #[test]
    fn a_surface_without_a_frame_shows_its_default_background() {
        let mut manager = SurfaceManager::default();
        submit(
            &mut manager,
            BROWSER,
            frame(
                vec![surface(TAB, RectF::new(0.0, 2.0, 8.0, 6.0))],
                vec![],
                RED,
            ),
        );
        let mut aggregator = SurfaceAggregator::default();
        let frame = aggregator.aggregate(&manager, BROWSER).unwrap();
        assert_eq!(
            quads(&frame),
            [(
                RectF::new(0.0, 2.0, 8.0, 6.0),
                Some(RectF::new(0.0, 2.0, 8.0, 6.0)),
                Material::SolidColor {
                    color: Color::WHITE
                }
            )]
        );
        // Still embedded: its first frame needs a draw.
        assert!(frame.embedded.contains(&TAB));
    }

    #[test]
    fn aggregated_ids_last_as_long_as_the_resource_is_used() {
        let mut manager = SurfaceManager::default();
        let tab_frame = |ids: &[u64]| {
            frame(
                ids.iter()
                    .map(|&id| texture(id, RectF::new(0.0, 0.0, 4.0, 4.0)))
                    .collect(),
                ids.iter().map(|&id| resource(id)).collect(),
                GREEN,
            )
        };
        submit(
            &mut manager,
            BROWSER,
            frame(
                vec![surface(TAB, RectF::new(0.0, 0.0, 8.0, 8.0))],
                vec![],
                Color::WHITE,
            ),
        );
        let mut aggregator = SurfaceAggregator::default();
        let ids = |aggregator: &mut SurfaceAggregator, manager: &SurfaceManager| {
            let frame = aggregator.aggregate(manager, BROWSER).unwrap();
            quads(&frame)
                .iter()
                .filter(|q| matches!(q.2, Material::Texture { .. }))
                .map(|q| texture_id(q.2))
                .collect::<Vec<_>>()
        };
        submit(&mut manager, TAB, tab_frame(&[5, 6]));
        let first = ids(&mut aggregator, &manager);
        // 6 stays, 5 goes, 7 is new.
        submit(&mut manager, TAB, tab_frame(&[6, 7]));
        let second = ids(&mut aggregator, &manager);
        assert_eq!(second[0], first[1]);
        assert!(!first.contains(&second[1]));
        // 5 went, so it gets a new id if it comes back.
        submit(&mut manager, TAB, tab_frame(&[5]));
        let third = ids(&mut aggregator, &manager);
        assert!(!first.contains(&third[0]) && !second.contains(&third[0]));
    }

    #[test]
    fn a_surface_embedding_itself_stops() {
        let mut manager = SurfaceManager::default();
        submit(
            &mut manager,
            TAB,
            frame(
                vec![surface(TAB, RectF::new(0.0, 0.0, 8.0, 8.0))],
                vec![],
                GREEN,
            ),
        );
        let mut aggregator = SurfaceAggregator::default();
        let frame = aggregator.aggregate(&manager, TAB).unwrap();
        // Only the default background where it would go again.
        assert_eq!(quads(&frame).len(), 1);
    }
}
