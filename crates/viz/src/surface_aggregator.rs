//! `viz::SurfaceAggregator`: flattens the surface tree into one frame.
//!
//! The root surface (the browser's own frame in a window, the tab's in
//! headless mode) embeds others with `SurfaceDrawQuad`s. Aggregation copies
//! the root frame and puts each embedded surface where its
//! `SurfaceDrawQuad` was: its passes but the root as passes of their own,
//! and its root pass merged into the embedding pass (its quads' matrices
//! after the quad's, moved to its origin, clipped to it, with the surface's
//! background behind them) or, where merging would draw it wrong (faded,
//! turned, under two rounded clips), as a pass of its own the quad draws.
//! Resource and render pass ids are only unique per client, so each one is
//! renumbered (`DisplayResourceProvider`'s child to parent mapping,
//! `ResolvedFrameData`'s of passes), the same way for as long as the
//! client uses it, so a renderer can keep its upload and its texture.

use std::collections::{HashMap, HashSet};

use base::SequenceNumber;
use gfx::{Color, RRectF, RectF, Size, Transform};
use protocol::viz::{
    BlendMode, CompositorFrame, CompositorRenderPass, DrawQuad, EmbedToken, FilterOperation,
    FrameSinkId, LocalSurfaceId, Material, RenderPassId, ResourceId, SharedQuadState,
    TransferableResource,
};

use crate::display::SharedImageHandle;

/// Latest frame per frame sink and embedding hierarchy (`viz::SurfaceManager`
/// and `viz::FrameSinkManagerImpl`'s hierarchy table, much simplified).
#[derive(Default)]
pub struct SurfaceManager {
    surfaces: HashMap<FrameSinkId, Surface>,
    /// Authorized `(parent -> children)` embedding edges
    /// (`FrameSinkManagerImpl::RegisterFrameSinkHierarchy`).
    hierarchy: HashMap<FrameSinkId, HashSet<FrameSinkId>>,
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
    /// Stores `frame` unless a frame for a newer `LocalSurfaceId` of the same
    /// [`EmbedToken`] is already held. Returns whether the frame was accepted.
    pub fn submit(
        &mut self,
        sink: FrameSinkId,
        local_surface_id: LocalSurfaceId,
        frame: CompositorFrame,
        images: HashMap<ResourceId, SharedImageHandle>,
    ) -> bool {
        if let Some(current) = self.surfaces.get(&sink)
            && local_surface_id.is_older_than(&current.local_surface_id)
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

    /// Authorizes `parent` to embed `child` via `Material::Surface`. Returns
    /// whether the edge was newly added.
    pub fn register_hierarchy(&mut self, parent: FrameSinkId, child: FrameSinkId) -> bool {
        self.hierarchy.entry(parent).or_default().insert(child)
    }

    /// Revokes `parent`'s authorization to embed `child`. Returns whether the
    /// edge existed.
    pub fn unregister_hierarchy(&mut self, parent: FrameSinkId, child: FrameSinkId) -> bool {
        let Some(children) = self.hierarchy.get_mut(&parent) else {
            return false;
        };
        let removed = children.remove(&child);
        if children.is_empty() {
            self.hierarchy.remove(&parent);
        }
        removed
    }

    /// Whether `parent` is currently authorized to embed `child`.
    pub fn allows_embed(&self, parent: FrameSinkId, child: FrameSinkId) -> bool {
        self.hierarchy
            .get(&parent)
            .is_some_and(|children| children.contains(&child))
    }

    pub fn latest(&self, sink: FrameSinkId) -> Option<&CompositorFrame> {
        self.surfaces.get(&sink).map(|surface| &surface.frame)
    }

    /// `sink`'s latest frame if its submitted [`EmbedToken`] matches `token`.
    pub fn latest_for_token(
        &self,
        sink: FrameSinkId,
        token: EmbedToken,
    ) -> Option<&CompositorFrame> {
        let surface = self.surfaces.get(&sink)?;
        (surface.local_surface_id.embed_token == token).then_some(&surface.frame)
    }

    /// The shared image `sink`'s latest frame holds for its resource
    /// `resource`.
    fn image(&self, sink: FrameSinkId, resource: ResourceId) -> Option<&SharedImageHandle> {
        self.surfaces.get(&sink)?.images.get(&resource)
    }

    pub fn remove(&mut self, sink: FrameSinkId) {
        self.surfaces.remove(&sink);
        self.hierarchy.remove(&sink);
        self.hierarchy.retain(|_, children| {
            children.remove(&sink);
            !children.is_empty()
        });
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

/// The most a client's frame's passes other than its root may cover
/// together, in its root pass's areas: Viz's own cap on what a client makes
/// it draw offscreen (its GPU is the browser's, where Chromium's is a
/// process of its own, which ends and is started again when it runs out). A
/// page's compositor makes passes no larger than what is seen (a render
/// surface is clipped to it), and few deep.
const PASS_AREA_PER_ROOT: f32 = 8.0;

/// Chromium's `kOpacityEpsilon`: a surface embedded this close to opaque is
/// merged.
const OPACITY_EPSILON: f32 = 0.001;

/// Key for stable aggregated [`RenderPassId`] assignment across frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum PassKey {
    /// A client's own render pass (root or non-root).
    Own(FrameSinkId, RenderPassId),
    /// An embedded surface's root pass rendered offscreen at a specific
    /// embedding quad size (`width_bits`, `height_bits`).
    Surface(FrameSinkId, RenderPassId, u32, u32),
}

fn size_bits(rect: RectF) -> (u32, u32) {
    let w = if rect.width > 0.0 { rect.width } else { 0.0 };
    let h = if rect.height > 0.0 { rect.height } else { 0.0 };
    (w.to_bits(), h.to_bits())
}

/// The aggregator's state across frames: how resource and render pass ids
/// are renumbered.
pub struct SurfaceAggregator {
    resource_ids: HashMap<(FrameSinkId, ResourceId), ResourceId>,
    /// From 1, never handed out twice: the renderer keeps what it uploaded
    /// under these.
    aggregated_ids: SequenceNumber<u64>,
    /// Clients' passes' ids, renumbered as resources are, and the same as
    /// long as the client's frames have the pass (Chromium's
    /// `ResolvedFrameData`): the renderer keeps a pass's texture by it.
    pass_ids: HashMap<PassKey, RenderPassId>,
    pass_numbers: SequenceNumber<u64>,
}

impl Default for SurfaceAggregator {
    fn default() -> Self {
        Self {
            resource_ids: HashMap::new(),
            aggregated_ids: SequenceNumber::starting_at(1),
            pass_ids: HashMap::new(),
            pass_numbers: SequenceNumber::starting_at(1),
        }
    }
}

/// What one aggregation builds.
struct Output<'a> {
    /// The passes made so far: each before the passes whose quads draw it.
    passes: Vec<CompositorRenderPass>,
    resources: HashMap<ResourceId, &'a TransferableResource>,
    images: HashMap<ResourceId, &'a SharedImageHandle>,
    embedded: HashSet<FrameSinkId>,
    /// The ids used this time; the rest are dropped after.
    used_ids: HashMap<(FrameSinkId, ResourceId), ResourceId>,
    /// The pass ids used this time: a pass copied already (its surface
    /// embedded twice at the same size) is drawn again, not copied again.
    used_pass_ids: HashMap<PassKey, RenderPassId>,
    /// The area each client's passes may still cover this time
    /// ([`PASS_AREA_PER_ROOT`]).
    budgets: HashMap<FrameSinkId, f32>,
}

impl Output<'_> {
    /// Takes `area` from `sink`'s budget, if it has that much left.
    fn charge(&mut self, sink: FrameSinkId, area: f32) -> bool {
        match self.budgets.get_mut(&sink) {
            Some(left) if area <= *left => {
                *left -= area;
                true
            }
            _ => false,
        }
    }
}

/// A pass being made: its quads, front to back, and their states.
#[derive(Default)]
struct PassOut {
    quads: Vec<DrawQuad>,
    shared_quad_states: Vec<SharedQuadState>,
}

impl PassOut {
    /// The pass of `id`, drawing `output_rect`, its texture through
    /// `filters` before a quad draws it.
    fn finish(
        self,
        id: RenderPassId,
        output_rect: RectF,
        filters: Vec<FilterOperation>,
    ) -> CompositorRenderPass {
        CompositorRenderPass {
            filters,
            id,
            output_rect,
            damage_rect: output_rect,
            shared_quad_state_list: self.shared_quad_states,
            quad_list: self.quads,
        }
    }
}

/// How a client's root pass is drawn into the pass being made: mapped by
/// `to_target` into its space, clipped to `clip` and `rounded` and faded by
/// `opacity` (in that space).
#[derive(Clone, Copy)]
struct Embedding {
    to_target: Transform,
    clip: Option<RectF>,
    rounded: Option<RRectF>,
    opacity: f32,
}

impl Embedding {
    /// Into a pass of its own, as it is.
    const NONE: Self = Self {
        to_target: Transform::IDENTITY,
        clip: None,
        rounded: None,
        opacity: 1.0,
    };
}

/// The area `rect` covers: infinite for one of infinity (which no budget
/// takes), none for one of NaN or of no size (which draws nothing).
fn area(rect: RectF) -> f32 {
    rect.width.max(0.0) * rect.height.max(0.0)
}

/// Whether a surface's root `pass`, drawn under `embedding`, goes into the
/// pass embedding it rather than into one of its own (Chromium's
/// `CanPotentiallyMergePass`, `CanMergeMaskFilterInfo`): it is opaque,
/// keeps its axes (its clips stay rects), and each of its quads with a
/// rounded clip of its own has it inside the embedder's, which then cuts
/// nothing of that quad (a quad takes one rounded clip).
fn merges(pass: &CompositorRenderPass, embedding: &Embedding) -> bool {
    if embedding.opacity < 1.0 - OPACITY_EPSILON
        || !embedding.to_target.preserves_2d_axis_alignment()
    {
        return false;
    }
    let Some(outer) = embedding.rounded else {
        return true;
    };
    pass.quad_list.iter().all(|quad| {
        let own = pass
            .shared_quad_state_list
            .get(quad.shared_quad_state)
            .and_then(|state| state.rounded_clip);
        own.is_none_or(|own| {
            own.map(&embedding.to_target)
                .is_some_and(|own| outer.contains_rect(&own.rect))
        })
    })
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
            passes: Vec::new(),
            resources: HashMap::new(),
            images: HashMap::new(),
            embedded: HashSet::new(),
            used_ids: HashMap::new(),
            used_pass_ids: HashMap::new(),
            budgets: HashMap::new(),
        };
        let mut into = PassOut::default();
        let mut path = vec![root];
        self.copy_frame(
            manager,
            root,
            frame,
            &Embedding::NONE,
            &mut into,
            &mut path,
            &mut out,
        );
        let id = self.pass_id(PassKey::Own(root, root_pass.id), &mut out);
        out.passes
            .push(into.finish(id, root_pass.output_rect, Vec::new()));
        // Ids nothing uses any more are forgotten, as a renderer drops
        // their uploads and their textures.
        self.resource_ids = out.used_ids;
        self.pass_ids = out.used_pass_ids;
        Some(AggregatedFrame {
            render_pass_list: out.passes,
            resources: out.resources,
            images: out.images,
            background_color: frame.metadata.root_background_color,
            size_in_pixels: frame.size_in_pixels(),
            embedded: out.embedded,
        })
    }

    /// Copies `frame`, from `sink`: its passes but the root as passes of
    /// their own (up to its budget, [`PASS_AREA_PER_ROOT`]), and its root
    /// pass into `into` under `embedding`. `path`: the sinks being copied,
    /// to stop a surface embedding itself.
    #[expect(
        clippy::too_many_arguments,
        reason = "what a copy needs, borrowed apart"
    )]
    fn copy_frame<'a>(
        &mut self,
        manager: &'a SurfaceManager,
        sink: FrameSinkId,
        frame: &'a CompositorFrame,
        embedding: &Embedding,
        into: &mut PassOut,
        path: &mut Vec<FrameSinkId>,
        out: &mut Output<'a>,
    ) {
        let Some((root_pass, others)) = frame.render_pass_list.split_last() else {
            return;
        };
        out.budgets
            .entry(sink)
            .or_insert_with(|| area(root_pass.output_rect) * PASS_AREA_PER_ROOT);
        // Its passes as aggregated, by its own ids.
        let mut passes: HashMap<RenderPassId, RenderPassId> = HashMap::new();
        for pass in others {
            if let Some(&id) = out.used_pass_ids.get(&PassKey::Own(sink, pass.id)) {
                passes.insert(pass.id, id);
                continue;
            }
            if !out.charge(sink, area(pass.output_rect)) {
                tracing::debug!(?sink, id = ?pass.id, "a render pass past its client's cap");
                continue;
            }
            let mut pass_out = PassOut::default();
            self.copy_pass(
                manager,
                sink,
                frame,
                pass,
                &passes,
                &Embedding::NONE,
                &mut pass_out,
                path,
                out,
            );
            let id = self.pass_id(PassKey::Own(sink, pass.id), out);
            out.passes
                .push(pass_out.finish(id, pass.output_rect, pass.filters.clone()));
            passes.insert(pass.id, id);
        }
        self.copy_pass(
            manager, sink, frame, root_pass, &passes, embedding, into, path, out,
        );
    }

    /// Appends `pass`'s quads, of `sink`'s `frame`, to `into` under
    /// `embedding`; a quad drawing one of the frame's passes draws it as
    /// `passes` has it, or nothing if it isn't there.
    ///
    /// Its clips are in its own target space: they stay rects mapped by a
    /// matrix that keeps the axes; a surface turned isn't merged, and its
    /// root pass is drawn turned as a pass of its own.
    #[expect(
        clippy::too_many_arguments,
        reason = "what a copy needs, borrowed apart"
    )]
    fn copy_pass<'a>(
        &mut self,
        manager: &'a SurfaceManager,
        sink: FrameSinkId,
        frame: &'a CompositorFrame,
        pass: &CompositorRenderPass,
        passes: &HashMap<RenderPassId, RenderPassId>,
        embedding: &Embedding,
        into: &mut PassOut,
        path: &mut Vec<FrameSinkId>,
        out: &mut Output<'a>,
    ) {
        let resources: HashMap<ResourceId, &'a TransferableResource> =
            frame.resource_list.iter().map(|r| (r.id, r)).collect();
        let to_target = &embedding.to_target;
        let offset = to_target.as_translation();
        // This pass's shared quad states, as added to the output.
        let mut states: HashMap<usize, usize> = HashMap::new();
        for quad in &pass.quad_list {
            let state = pass
                .shared_quad_state_list
                .get(quad.shared_quad_state)
                .copied()
                .unwrap_or_default();
            let quad_clip = intersect(
                embedding.clip,
                state.clip_rect.map(|r| to_target.map_rect(r)),
            );
            // One rounded clip per quad: its own, moved with the frame
            // (inside the embedder's: see `merges`), else the embedder's.
            let quad_rounded = match (state.rounded_clip, offset) {
                (Some(own), Some(offset)) => Some(own.offset(offset.x, offset.y)),
                (Some(own), None) => own.map(to_target).or(embedding.rounded),
                (None, _) => embedding.rounded,
            };
            let quad_opacity = embedding.opacity * state.opacity;
            let quad_to_target = to_target.then(&state.quad_to_target_transform);
            let quad_state = SharedQuadState {
                quad_to_target_transform: quad_to_target,
                quad_layer_rect: state.quad_layer_rect,
                clip_rect: quad_clip,
                rounded_clip: quad_rounded,
                opacity: quad_opacity,
                blend_mode: state.blend_mode,
            };
            match quad.material {
                Material::Surface {
                    surface_id,
                    fallback,
                    default_background_color,
                } => {
                    // The surface's frame, or else its fallback's
                    // (`SurfaceManager::GetLatestInFlightSurface`), only when
                    // the hierarchy authorizes `sink` to embed it and its
                    // submitted `EmbedToken` matches: a frame of either
                    // authorized sink may change what is drawn.
                    let primary_allowed = manager.allows_embed(sink, surface_id.frame_sink_id);
                    if primary_allowed {
                        out.embedded.insert(surface_id.frame_sink_id);
                    }
                    let fallback_allowed =
                        fallback.filter(|fb| manager.allows_embed(sink, fb.frame_sink_id));
                    if let Some(fb) = fallback_allowed {
                        out.embedded.insert(fb.frame_sink_id);
                    }
                    let surface_clip =
                        intersect(quad_clip, Some(quad_to_target.map_rect(quad.rect)));
                    let (child_sink, child) = primary_allowed
                        .then_some(surface_id)
                        .into_iter()
                        .chain(fallback_allowed)
                        .find_map(|id| {
                            let child_sink = id.frame_sink_id;
                            (!path.contains(&child_sink))
                                .then(|| {
                                    manager.latest_for_token(
                                        child_sink,
                                        id.local_surface_id.embed_token,
                                    )
                                })
                                .flatten()
                                .map(|frame| (child_sink, frame))
                        })
                        .unzip();
                    let child_sink = child_sink.unwrap_or(surface_id.frame_sink_id);
                    // Without a frame (or unauthorized / mismatched token /
                    // embedding itself), the default background.
                    let background = child.map_or(default_background_color, |child| {
                        child.metadata.root_background_color
                    });
                    let child_embedding = Embedding {
                        to_target: quad_to_target
                            .then(&Transform::translate(quad.rect.x, quad.rect.y)),
                        clip: surface_clip,
                        rounded: quad_rounded,
                        opacity: quad_opacity,
                    };
                    let behind = SharedQuadState {
                        quad_to_target_transform: quad_to_target,
                        quad_layer_rect: None,
                        clip_rect: surface_clip,
                        rounded_clip: quad_rounded,
                        opacity: quad_opacity,
                        blend_mode: BlendMode::SrcOver,
                    };
                    let child = child.and_then(|child| Some((child, child.root_pass()?)));
                    match child {
                        Some((child, child_root)) if merges(child_root, &child_embedding) => {
                            path.push(child_sink);
                            self.copy_frame(
                                manager,
                                child_sink,
                                child,
                                &child_embedding,
                                into,
                                path,
                                out,
                            );
                            path.pop();
                        }
                        Some((child, child_root)) => {
                            // A pass of its own, drawn by a quad with the
                            // embedding: its quads and its background
                            // faded, turned and rounded together.
                            let drawn = self.surface_pass(
                                manager, sink, child_sink, child, child_root, quad.rect,
                                background, path, out,
                            );
                            if let Some((id, rect)) = drawn {
                                let index = push_state(
                                    into,
                                    SharedQuadState {
                                        quad_to_target_transform: child_embedding.to_target,
                                        quad_layer_rect: Some(rect),
                                        ..behind
                                    },
                                );
                                into.quads.push(DrawQuad {
                                    rect,
                                    shared_quad_state: index,
                                    material: Material::RenderPass { render_pass_id: id },
                                });
                                continue;
                            }
                        }
                        None => {}
                    }
                    // Behind the surface's quads (the list is front to back);
                    // skip a fully transparent background quad.
                    if background.a != 0 {
                        let index = push_state(into, behind);
                        into.quads.push(DrawQuad {
                            rect: quad.rect,
                            shared_quad_state: index,
                            material: Material::SolidColor { color: background },
                        });
                    }
                }
                Material::RenderPass { render_pass_id } => {
                    let Some(&id) = passes.get(&render_pass_id) else {
                        continue;
                    };
                    let index = *states
                        .entry(quad.shared_quad_state)
                        .or_insert_with(|| push_state(into, quad_state));
                    into.quads.push(DrawQuad {
                        rect: quad.rect,
                        shared_quad_state: index,
                        material: Material::RenderPass { render_pass_id: id },
                    });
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
                        .or_insert_with(|| push_state(into, quad_state));
                    into.quads.push(DrawQuad {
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
                        .or_insert_with(|| push_state(into, quad_state));
                    into.quads.push(DrawQuad {
                        rect: quad.rect,
                        shared_quad_state: index,
                        material: Material::SolidColor { color },
                    });
                }
            }
        }
    }

    /// `child`'s root pass (`child_root`, of `child_sink`) as a pass of its
    /// own, as a surface quad of `rect` (`embedder`'s) shows it: what of it
    /// is in the quad, from the quad's origin, over `background`. Its id
    /// and output rect, unless past the embedder's budget (it is the
    /// embedder that has it drawn offscreen); a surface embedded twice is
    /// copied once.
    #[expect(
        clippy::too_many_arguments,
        reason = "what a copy needs, borrowed apart"
    )]
    fn surface_pass<'a>(
        &mut self,
        manager: &'a SurfaceManager,
        embedder: FrameSinkId,
        child_sink: FrameSinkId,
        child: &'a CompositorFrame,
        child_root: &CompositorRenderPass,
        rect: RectF,
        background: Color,
        path: &mut Vec<FrameSinkId>,
        out: &mut Output<'a>,
    ) -> Option<(RenderPassId, RectF)> {
        let (w_bits, h_bits) = size_bits(rect);
        let key = PassKey::Surface(child_sink, child_root.id, w_bits, h_bits);
        let output_rect = RectF::new(0.0, 0.0, rect.width, rect.height);
        if let Some(&id) = out.used_pass_ids.get(&key) {
            return Some((id, output_rect));
        }
        if !out.charge(embedder, area(output_rect)) {
            tracing::debug!(
                ?embedder,
                ?child_sink,
                "a surface's pass past its embedder's cap"
            );
            return None;
        }
        let mut pass_out = PassOut::default();
        path.push(child_sink);
        self.copy_frame(
            manager,
            child_sink,
            child,
            &Embedding::NONE,
            &mut pass_out,
            path,
            out,
        );
        path.pop();
        if background.a != 0 {
            let index = push_state(&mut pass_out, SharedQuadState::default());
            pass_out.quads.push(DrawQuad {
                rect: output_rect,
                shared_quad_state: index,
                material: Material::SolidColor { color: background },
            });
        }
        let id = self.pass_id(key, out);
        out.passes
            .push(pass_out.finish(id, output_rect, Vec::new()));
        Some((id, output_rect))
    }

    /// The aggregated id of `key`: the one it had last time, or a new one.
    fn pass_id(&mut self, key: PassKey, out: &mut Output<'_>) -> RenderPassId {
        let aggregated = match self.pass_ids.get(&key) {
            Some(&aggregated) => aggregated,
            None => RenderPassId(self.pass_numbers.get_next()),
        };
        out.used_pass_ids.insert(key, aggregated);
        aggregated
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

fn push_state(into: &mut PassOut, state: SharedQuadState) -> usize {
    let index = into.shared_quad_states.len();
    into.shared_quad_states.push(state);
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
                filters: Vec::new(),
                id: RenderPassId(1),
                output_rect: RectF::new(0.0, 0.0, 8.0, 8.0),
                damage_rect: RectF::new(0.0, 0.0, 8.0, 8.0),
                shared_quad_state_list: vec![SharedQuadState::default()],
                quad_list: quads,
            }],
            hit_test: None,
        }
    }

    fn submit(manager: &mut SurfaceManager, sink: FrameSinkId, frame: CompositorFrame) {
        manager.submit(sink, LocalSurfaceId::default(), frame, HashMap::new());
    }

    fn manager_with_tab() -> SurfaceManager {
        let mut manager = SurfaceManager::default();
        manager.register_hierarchy(BROWSER, TAB);
        manager
    }

    /// The aggregated quads: where they are drawn (their rects mapped),
    /// clip, and what they draw.
    fn quads(frame: &AggregatedFrame<'_>) -> Vec<(RectF, Option<RectF>, Material)> {
        let pass = frame.render_pass_list.last().unwrap();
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
        let mut manager = manager_with_tab();
        manager.register_hierarchy(BROWSER, BEFORE);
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
        let mut manager = manager_with_tab();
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
        let mut manager = manager_with_tab();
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
        let mut manager = manager_with_tab();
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
        let mut manager = manager_with_tab();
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
        let mut manager = manager_with_tab();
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
        manager.register_hierarchy(TAB, TAB);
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

    /// A pass of `id` drawing `output_rect`, its quads of one default state
    /// (and any more in `states`).
    fn render_pass(id: u64, output_rect: RectF, quads: Vec<DrawQuad>) -> CompositorRenderPass {
        CompositorRenderPass {
            filters: Vec::new(),
            id: RenderPassId(id),
            output_rect,
            damage_rect: output_rect,
            shared_quad_state_list: vec![SharedQuadState::default()],
            quad_list: quads,
        }
    }

    fn draws(id: u64, rect: RectF) -> DrawQuad {
        DrawQuad {
            rect,
            shared_quad_state: 0,
            material: Material::RenderPass {
                render_pass_id: RenderPassId(id),
            },
        }
    }

    fn pass_drawn(material: Material) -> RenderPassId {
        match material {
            Material::RenderPass { render_pass_id } => render_pass_id,
            other => panic!("not a render pass: {other:?}"),
        }
    }

    /// The root pass and its quads' states, in the order of its quads.
    fn root_states(frame: &AggregatedFrame<'_>) -> Vec<(DrawQuad, SharedQuadState)> {
        let pass = frame.render_pass_list.last().unwrap();
        pass.quad_list
            .iter()
            .map(|q| (*q, pass.shared_quad_state_list[q.shared_quad_state]))
            .collect()
    }

    /// A surface's passes other than its root are passes of the aggregated
    /// frame, before the root, each of an id of its own (the browser's and
    /// the tab's pass 5 aren't one), the same in the next frame while the
    /// client's frames have the pass; once one hasn't, the id is
    /// forgotten.
    #[test]
    fn a_surfaces_passes_are_passes_of_their_own_with_ids_they_keep() {
        let mut manager = manager_with_tab();
        let small = RectF::new(0.0, 0.0, 2.0, 2.0);
        let mut browser = frame(
            vec![
                draws(5, small),
                surface(TAB, RectF::new(0.0, 0.0, 8.0, 8.0)),
            ],
            vec![],
            Color::WHITE,
        );
        browser
            .render_pass_list
            .insert(0, render_pass(5, small, vec![solid(GREEN, small)]));
        submit(&mut manager, BROWSER, browser);
        let tab_with = |pass| {
            let mut tab = frame(vec![draws(5, small)], vec![], GREEN);
            if pass {
                tab.render_pass_list
                    .insert(0, render_pass(5, small, vec![solid(RED, small)]));
            }
            tab
        };
        submit(&mut manager, TAB, tab_with(true));
        let mut aggregator = SurfaceAggregator::default();
        let ids = |aggregator: &mut SurfaceAggregator, manager: &SurfaceManager| {
            let frame = aggregator.aggregate(manager, BROWSER).unwrap();
            let passes: Vec<RenderPassId> = frame.render_pass_list.iter().map(|p| p.id).collect();
            let drawn: Vec<Material> = frame
                .render_pass_list
                .last()
                .unwrap()
                .quad_list
                .iter()
                .map(|q| q.material)
                .collect();
            (passes, drawn)
        };
        let (passes, drawn) = ids(&mut aggregator, &manager);
        let [browsers, tabs, root] = passes[..] else {
            panic!("{passes:?}");
        };
        assert!(browsers != tabs && tabs != root && browsers != root);
        // The browser's, the tab's (its root merged into the browser's),
        // the tab's background.
        assert_eq!(pass_drawn(drawn[0]), browsers);
        assert_eq!(pass_drawn(drawn[1]), tabs);
        assert!(matches!(drawn[2], Material::SolidColor { .. }));
        assert_eq!(ids(&mut aggregator, &manager).0, passes);

        // Gone, then back: another id.
        submit(&mut manager, TAB, tab_with(false));
        let (without, drawn) = ids(&mut aggregator, &manager);
        assert_eq!(without, [browsers, root]);
        // The quad drawing a pass the tab hasn't draws nothing.
        assert_eq!(drawn.len(), 2);
        submit(&mut manager, TAB, tab_with(true));
        let (again, _) = ids(&mut aggregator, &manager);
        assert_eq!(again[0], browsers);
        assert_ne!(again[1], tabs);
    }

    /// A client's pass keeps its quads' blend modes (a mask layer's
    /// `DstIn`), when copied as a pass of its own.
    #[test]
    fn a_clients_pass_keeps_its_masks() {
        let mut manager = manager_with_tab();
        submit(
            &mut manager,
            BROWSER,
            frame(
                vec![surface(TAB, RectF::new(0.0, 0.0, 8.0, 8.0))],
                vec![],
                Color::WHITE,
            ),
        );
        let small = RectF::new(0.0, 0.0, 2.0, 2.0);
        let mut tab = frame(vec![draws(5, small)], vec![], GREEN);
        let mut masked = render_pass(5, small, vec![solid(RED, small)]);
        masked.shared_quad_state_list[0].blend_mode = BlendMode::DstIn;
        tab.render_pass_list.insert(0, masked);
        submit(&mut manager, TAB, tab);
        let mut aggregator = SurfaceAggregator::default();
        let frame = aggregator.aggregate(&manager, BROWSER).unwrap();
        let blends: Vec<Vec<BlendMode>> = frame
            .render_pass_list
            .iter()
            .map(|p| {
                p.shared_quad_state_list
                    .iter()
                    .map(|s| s.blend_mode)
                    .collect()
            })
            .collect();
        assert_eq!(blends[0], [BlendMode::DstIn]);
        assert!(
            blends[1..]
                .iter()
                .flatten()
                .all(|b| *b == BlendMode::SrcOver)
        );
    }

    /// A client's pass keeps its filters; a surface's pass of its own, and
    /// the frame's root, have none.
    #[test]
    fn a_clients_pass_keeps_its_filters() {
        let mut manager = manager_with_tab();
        let mut browser = frame(
            vec![surface(TAB, RectF::new(0.0, 0.0, 8.0, 8.0))],
            vec![],
            Color::WHITE,
        );
        browser.render_pass_list[0].shared_quad_state_list[0].opacity = 0.5;
        submit(&mut manager, BROWSER, browser);
        let small = RectF::new(0.0, 0.0, 2.0, 2.0);
        let blur = FilterOperation::Blur {
            sigma: gfx::Vector2dF::new(1.0, 1.0),
        };
        let mut tab = frame(vec![draws(5, small)], vec![], GREEN);
        let mut filtered = render_pass(5, small, vec![solid(RED, small)]);
        filtered.filters = vec![blur];
        tab.render_pass_list.insert(0, filtered);
        tab.render_pass_list[1].filters = vec![blur];
        submit(&mut manager, TAB, tab);
        let mut aggregator = SurfaceAggregator::default();
        let frame = aggregator.aggregate(&manager, BROWSER).unwrap();
        let filters: Vec<usize> = frame
            .render_pass_list
            .iter()
            .map(|p| p.filters.len())
            .collect();
        // The tab's pass, the tab's (faded) as a pass of its own, the root.
        assert_eq!(filters, [1, 0, 0]);
    }

    /// A surface embedded faded is a pass of its own (Chromium merges only
    /// an opaque one): its quads and its background faded together by the
    /// quad drawing it, which has the embedding's place and clip.
    #[test]
    fn a_surface_faded_is_a_pass_of_its_own() {
        let mut manager = manager_with_tab();
        let mut browser = frame(
            vec![surface(TAB, RectF::new(1.0, 2.0, 6.0, 6.0))],
            vec![],
            Color::WHITE,
        );
        browser.render_pass_list[0].shared_quad_state_list[0].opacity = 0.5;
        submit(&mut manager, BROWSER, browser);
        let red = RectF::new(0.0, 0.0, 4.0, 4.0);
        submit(
            &mut manager,
            TAB,
            frame(vec![solid(RED, red)], vec![], GREEN),
        );
        let mut aggregator = SurfaceAggregator::default();
        let frame = aggregator.aggregate(&manager, BROWSER).unwrap();
        let [tab, _root] = &frame.render_pass_list[..] else {
            panic!("{:?}", frame.render_pass_list);
        };
        let area = RectF::new(0.0, 0.0, 6.0, 6.0);
        assert_eq!(tab.output_rect, area);
        let in_tab: Vec<(RectF, Material, f32)> = tab
            .quad_list
            .iter()
            .map(|q| {
                let state = tab.shared_quad_state_list[q.shared_quad_state];
                (q.rect, q.material, state.opacity)
            })
            .collect();
        assert_eq!(
            in_tab,
            [
                (red, Material::SolidColor { color: RED }, 1.0),
                (area, Material::SolidColor { color: GREEN }, 1.0),
            ]
        );
        let [(quad, state)] = root_states(&frame)[..] else {
            panic!("one quad");
        };
        assert_eq!(pass_drawn(quad.material), tab.id);
        assert_eq!(quad.rect, area);
        assert_eq!(state.opacity, 0.5);
        assert_eq!(
            state.quad_to_target_transform,
            Transform::translate(1.0, 2.0)
        );
        assert_eq!(state.clip_rect, Some(RectF::new(1.0, 2.0, 6.0, 6.0)));
        assert_eq!(state.quad_layer_rect, Some(area));
    }

    /// A tab's quad with a rounded clip of its own that the tab's corners
    /// would cut more of (a rounded scroller at the tab's corner) puts the
    /// tab in a pass of its own, drawn with the tab's corners: both cut
    /// it. One inside them (`an_embedded_surfaces_quads_keep_one_rounded_
    /// clip`) is merged.
    #[test]
    fn a_surface_under_two_rounded_clips_is_a_pass_of_its_own() {
        use gfx::{RRectF, SizeF};
        let mut manager = manager_with_tab();
        let tab_corners = RRectF::uniform(RectF::new(0.0, 2.0, 8.0, 6.0), 2.0);
        let mut browser = frame(
            vec![surface(TAB, RectF::new(0.0, 2.0, 8.0, 6.0))],
            vec![],
            Color::WHITE,
        );
        browser.render_pass_list[0].shared_quad_state_list[0].rounded_clip = Some(tab_corners);
        submit(&mut manager, BROWSER, browser);
        // At the tab's top left corner.
        let own = RRectF::new(RectF::new(0.0, 0.0, 4.0, 4.0), [SizeF::new(1.0, 1.0); 4]);
        let mut tab = frame(
            vec![DrawQuad {
                shared_quad_state: 1,
                ..solid(RED, RectF::new(0.0, 0.0, 4.0, 4.0))
            }],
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
        let [tab, _root] = &frame.render_pass_list[..] else {
            panic!("{:?}", frame.render_pass_list);
        };
        let red = tab.quad_list[0];
        assert_eq!(
            tab.shared_quad_state_list[red.shared_quad_state].rounded_clip,
            Some(own),
            "its own, in the tab's space"
        );
        let [(quad, state)] = root_states(&frame)[..] else {
            panic!("one quad");
        };
        assert_eq!(pass_drawn(quad.material), tab.id);
        assert_eq!(state.rounded_clip, Some(tab_corners));
        assert_eq!(state.opacity, 1.0);
    }

    /// A surface embedded turned is a pass of its own, turned: its clips
    /// stay the rects they are in it, not bounds of them turned.
    #[test]
    fn a_surface_turned_is_a_pass_of_its_own() {
        let mut manager = manager_with_tab();
        let mut browser = frame(
            vec![surface(TAB, RectF::new(1.0, 2.0, 6.0, 6.0))],
            vec![],
            Color::WHITE,
        );
        let turned = Transform::translate(8.0, 0.0).then(&Transform::rotate(30.0));
        browser.render_pass_list[0].shared_quad_state_list[0].quad_to_target_transform = turned;
        submit(&mut manager, BROWSER, browser);
        let mut tab = frame(
            vec![solid(RED, RectF::new(0.0, 0.0, 4.0, 4.0))],
            vec![],
            GREEN,
        );
        let clip = RectF::new(1.0, 1.0, 2.0, 2.0);
        tab.render_pass_list[0].shared_quad_state_list[0].clip_rect = Some(clip);
        submit(&mut manager, TAB, tab);
        let mut aggregator = SurfaceAggregator::default();
        let frame = aggregator.aggregate(&manager, BROWSER).unwrap();
        let [tab, _root] = &frame.render_pass_list[..] else {
            panic!("{:?}", frame.render_pass_list);
        };
        let red = tab.quad_list[0];
        let red_state = tab.shared_quad_state_list[red.shared_quad_state];
        assert_eq!(red_state.clip_rect, Some(clip));
        assert_eq!(red_state.quad_to_target_transform, Transform::IDENTITY);
        let [(_, state)] = root_states(&frame)[..] else {
            panic!("one quad");
        };
        assert_eq!(
            state.quad_to_target_transform,
            turned.then(&Transform::translate(1.0, 2.0))
        );
    }

    /// A client's passes but its root cover eight times its root pass at
    /// most: past that a pass is left out, and the quad drawing it draws
    /// nothing. A surface's pass of its own is its embedder's.
    #[test]
    fn a_clients_passes_cover_eight_times_its_root_at_most() {
        let mut manager = manager_with_tab();
        submit(
            &mut manager,
            BROWSER,
            frame(
                vec![surface(TAB, RectF::new(0.0, 0.0, 8.0, 8.0))],
                vec![],
                Color::WHITE,
            ),
        );
        // 8x8 a root: 512 for the rest, two of 256 and no more.
        let large = RectF::new(0.0, 0.0, 16.0, 16.0);
        let tiny = RectF::new(0.0, 0.0, 1.0, 1.0);
        let mut tab = frame(
            vec![draws(2, large), draws(3, large), draws(4, tiny)],
            vec![],
            GREEN,
        );
        for (id, rect) in [(4, tiny), (3, large), (2, large)] {
            tab.render_pass_list
                .insert(0, render_pass(id, rect, vec![solid(RED, rect)]));
        }
        submit(&mut manager, TAB, tab);
        let mut aggregator = SurfaceAggregator::default();
        let aggregated = aggregator.aggregate(&manager, BROWSER).unwrap();
        let kept: Vec<RectF> = aggregated
            .render_pass_list
            .iter()
            .map(|p| p.output_rect)
            .collect();
        // The two large ones (the second just fits), the root.
        assert_eq!(kept, [large, large, RectF::new(0.0, 0.0, 8.0, 8.0)]);
        let drawn: Vec<Material> = quads(&aggregated).into_iter().map(|q| q.2).collect();
        assert_eq!(drawn.len(), 3, "two passes and the background: {drawn:?}");

        // The browser's 2x2 root has 32 for a surface's pass: a faded 8x8
        // tab is past it, and shows its background only.
        let mut manager = manager_with_tab();
        let mut browser = frame(
            vec![surface(TAB, RectF::new(0.0, 0.0, 8.0, 8.0))],
            vec![],
            Color::WHITE,
        );
        browser.render_pass_list[0].output_rect = RectF::new(0.0, 0.0, 2.0, 2.0);
        browser.render_pass_list[0].shared_quad_state_list[0].opacity = 0.5;
        submit(&mut manager, BROWSER, browser);
        submit(
            &mut manager,
            TAB,
            frame(vec![solid(RED, large)], vec![], GREEN),
        );
        let aggregated = aggregator.aggregate(&manager, BROWSER).unwrap();
        assert_eq!(aggregated.render_pass_list.len(), 1);
        assert_eq!(
            quads(&aggregated)
                .into_iter()
                .map(|q| q.2)
                .collect::<Vec<_>>(),
            [Material::SolidColor { color: GREEN }]
        );
    }

    /// A surface embedded scaled, its axes kept, is merged: a quad's own
    /// rounded clip is scaled with it.
    #[test]
    fn an_embedded_surface_scaled_keeps_its_quads_rounded_clips_scaled() {
        use gfx::{RRectF, SizeF};
        let mut manager = manager_with_tab();
        let mut browser = frame(
            vec![surface(TAB, RectF::new(0.0, 0.0, 4.0, 4.0))],
            vec![],
            Color::WHITE,
        );
        browser.render_pass_list[0].shared_quad_state_list[0].quad_to_target_transform =
            Transform::scale(2.0, 2.0);
        submit(&mut manager, BROWSER, browser);
        let own = RRectF::new(RectF::new(1.0, 1.0, 2.0, 2.0), [SizeF::new(1.0, 1.0); 4]);
        let mut tab = frame(
            vec![solid(RED, RectF::new(1.0, 1.0, 2.0, 2.0))],
            vec![],
            GREEN,
        );
        tab.render_pass_list[0].shared_quad_state_list[0].rounded_clip = Some(own);
        submit(&mut manager, TAB, tab);
        let mut aggregator = SurfaceAggregator::default();
        let frame = aggregator.aggregate(&manager, BROWSER).unwrap();
        assert_eq!(frame.render_pass_list.len(), 1, "merged");
        let (_, state) = root_states(&frame)[0];
        assert_eq!(
            state.rounded_clip,
            Some(RRectF::new(
                RectF::new(2.0, 2.0, 4.0, 4.0),
                [SizeF::new(2.0, 2.0); 4]
            ))
        );
    }

    /// A surface embedded twice has its passes copied once, which each of
    /// its embeddings draws.
    #[test]
    fn a_surface_embedded_twice_has_its_passes_copied_once() {
        let mut manager = manager_with_tab();
        submit(
            &mut manager,
            BROWSER,
            frame(
                vec![
                    surface(TAB, RectF::new(0.0, 0.0, 4.0, 4.0)),
                    surface(TAB, RectF::new(4.0, 4.0, 4.0, 4.0)),
                ],
                vec![],
                Color::WHITE,
            ),
        );
        let small = RectF::new(0.0, 0.0, 2.0, 2.0);
        let mut tab = frame(vec![draws(5, small)], vec![], GREEN);
        tab.render_pass_list
            .insert(0, render_pass(5, small, vec![solid(RED, small)]));
        submit(&mut manager, TAB, tab);
        let mut aggregator = SurfaceAggregator::default();
        let frame = aggregator.aggregate(&manager, BROWSER).unwrap();
        assert_eq!(frame.render_pass_list.len(), 2);
        let tabs = frame.render_pass_list[0].id;
        let drawn: Vec<RenderPassId> = quads(&frame)
            .into_iter()
            .filter_map(|q| match q.2 {
                Material::RenderPass { render_pass_id } => Some(render_pass_id),
                _ => None,
            })
            .collect();
        assert_eq!(drawn, [tabs, tabs]);
    }

    #[test]
    fn unauthorized_surface_embedding_is_ignored_and_not_tracked() {
        const FALLBACK: FrameSinkId = FrameSinkId {
            client_id: 2,
            sink_id: 2,
        };
        let mut manager = SurfaceManager::default();
        let mut quad = surface(TAB, RectF::new(0.0, 0.0, 8.0, 8.0));
        if let Material::Surface { fallback, .. } = &mut quad.material {
            *fallback = Some(SurfaceId {
                frame_sink_id: FALLBACK,
                local_surface_id: LocalSurfaceId::default(),
            });
        }
        submit(
            &mut manager,
            BROWSER,
            frame(vec![quad], vec![], Color::WHITE),
        );
        submit(
            &mut manager,
            TAB,
            frame(
                vec![solid(RED, RectF::new(0.0, 0.0, 4.0, 4.0))],
                vec![],
                GREEN,
            ),
        );
        submit(
            &mut manager,
            FALLBACK,
            frame(
                vec![solid(RED, RectF::new(0.0, 0.0, 4.0, 4.0))],
                vec![],
                GREEN,
            ),
        );
        let mut aggregator = SurfaceAggregator::default();
        let aggregated = aggregator.aggregate(&manager, BROWSER).unwrap();
        // Neither primary nor fallback is authorized: only the default
        // background is emitted, and neither sink enters `embedded`.
        assert_eq!(
            quads(&aggregated)
                .into_iter()
                .map(|q| q.2)
                .collect::<Vec<_>>(),
            [Material::SolidColor {
                color: Color::WHITE
            }]
        );
        assert!(aggregated.embedded.is_empty());

        // Authorizing only the fallback lets the fallback draw while primary
        // stays blocked.
        manager.register_hierarchy(BROWSER, FALLBACK);
        let aggregated = aggregator.aggregate(&manager, BROWSER).unwrap();
        assert_eq!(
            quads(&aggregated)
                .into_iter()
                .map(|q| q.2)
                .collect::<Vec<_>>(),
            [
                Material::SolidColor { color: RED },
                Material::SolidColor { color: GREEN },
            ]
        );
        assert_eq!(aggregated.embedded, HashSet::from([FALLBACK]));
    }

    #[test]
    fn embed_token_mismatch_blocks_aggregation_and_rotation_accepts_reset_sequences() {
        let token_a = EmbedToken([0x11; 16]);
        let token_b = EmbedToken([0x22; 16]);
        let mut manager = manager_with_tab();
        let embed_with = |token| DrawQuad {
            rect: RectF::new(0.0, 0.0, 8.0, 8.0),
            shared_quad_state: 0,
            material: Material::Surface {
                surface_id: SurfaceId {
                    frame_sink_id: TAB,
                    local_surface_id: LocalSurfaceId {
                        parent_sequence_number: 1,
                        child_sequence_number: 0,
                        embed_token: token,
                    },
                },
                fallback: None,
                default_background_color: Color::WHITE,
            },
        };
        submit(
            &mut manager,
            BROWSER,
            frame(vec![embed_with(token_a)], vec![], Color::WHITE),
        );
        assert!(manager.submit(
            TAB,
            LocalSurfaceId {
                parent_sequence_number: 5,
                child_sequence_number: 0,
                embed_token: token_b,
            },
            frame(
                vec![solid(RED, RectF::new(0.0, 0.0, 4.0, 4.0))],
                vec![],
                GREEN
            ),
            HashMap::new(),
        ));
        let mut aggregator = SurfaceAggregator::default();
        // Token mismatch (`token_a` vs `token_b`): child surface is not drawn.
        let aggregated = aggregator.aggregate(&manager, BROWSER).unwrap();
        assert_eq!(
            quads(&aggregated)
                .into_iter()
                .map(|q| q.2)
                .collect::<Vec<_>>(),
            [Material::SolidColor {
                color: Color::WHITE
            }]
        );
        // Rotating to `token_a` with lower sequence numbers is accepted.
        assert!(manager.submit(
            TAB,
            LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: token_a,
            },
            frame(
                vec![solid(RED, RectF::new(0.0, 0.0, 4.0, 4.0))],
                vec![],
                GREEN
            ),
            HashMap::new(),
        ));
        let aggregated = aggregator.aggregate(&manager, BROWSER).unwrap();
        assert_eq!(
            quads(&aggregated)
                .into_iter()
                .map(|q| q.2)
                .collect::<Vec<_>>(),
            [
                Material::SolidColor { color: RED },
                Material::SolidColor { color: GREEN },
            ]
        );
    }

    #[test]
    fn surface_pass_key_distinguishes_different_embedding_sizes() {
        let mut manager = manager_with_tab();
        let mut browser = frame(
            vec![
                surface(TAB, RectF::new(0.0, 0.0, 2.0, 2.0)),
                surface(TAB, RectF::new(2.0, 0.0, 4.0, 4.0)),
            ],
            vec![],
            Color::WHITE,
        );
        // Force both embeddings into offscreen `surface_pass` via opacity.
        browser.render_pass_list[0].shared_quad_state_list[0].opacity = 0.5;
        submit(&mut manager, BROWSER, browser);
        submit(
            &mut manager,
            TAB,
            frame(
                vec![solid(RED, RectF::new(0.0, 0.0, 2.0, 2.0))],
                vec![],
                GREEN,
            ),
        );
        let mut aggregator = SurfaceAggregator::default();
        let aggregated = aggregator.aggregate(&manager, BROWSER).unwrap();
        // Two distinct surface passes (2x2 and 4x4) plus the root pass.
        assert_eq!(aggregated.render_pass_list.len(), 3);
        let sizes: Vec<RectF> = aggregated.render_pass_list[..2]
            .iter()
            .map(|p| p.output_rect)
            .collect();
        assert_eq!(
            sizes,
            [
                RectF::new(0.0, 0.0, 2.0, 2.0),
                RectF::new(0.0, 0.0, 4.0, 4.0),
            ]
        );
    }

    #[test]
    fn transparent_surface_background_skips_solid_color_quad() {
        let mut manager = manager_with_tab();
        let rect = RectF::new(0.0, 0.0, 4.0, 4.0);
        // Merged path.
        submit(
            &mut manager,
            BROWSER,
            frame(vec![surface(TAB, rect)], vec![], Color::WHITE),
        );
        submit(
            &mut manager,
            TAB,
            frame(
                vec![solid(RED, RectF::new(0.0, 0.0, 2.0, 2.0))],
                vec![],
                Color::TRANSPARENT,
            ),
        );
        let mut aggregator = SurfaceAggregator::default();
        let merged = aggregator.aggregate(&manager, BROWSER).unwrap();
        assert_eq!(
            quads(&merged).into_iter().map(|q| q.2).collect::<Vec<_>>(),
            [Material::SolidColor { color: RED }]
        );

        // Offscreen `surface_pass` path (opacity < 1).
        let mut faded = frame(vec![surface(TAB, rect)], vec![], Color::WHITE);
        faded.render_pass_list[0].shared_quad_state_list[0].opacity = 0.5;
        submit(&mut manager, BROWSER, faded);
        let offscreen = aggregator.aggregate(&manager, BROWSER).unwrap();
        assert_eq!(offscreen.render_pass_list.len(), 2);
        assert_eq!(
            offscreen.render_pass_list[0]
                .quad_list
                .iter()
                .map(|q| q.material)
                .collect::<Vec<_>>(),
            [Material::SolidColor { color: RED }]
        );
    }

    #[test]
    fn remove_sink_clears_hierarchy_edges_as_parent_and_child() {
        const CHILD: FrameSinkId = FrameSinkId {
            client_id: 3,
            sink_id: 1,
        };
        let mut manager = SurfaceManager::default();
        assert!(manager.register_hierarchy(BROWSER, TAB));
        assert!(manager.register_hierarchy(TAB, CHILD));
        assert!(manager.allows_embed(BROWSER, TAB));
        assert!(manager.allows_embed(TAB, CHILD));
        manager.remove(TAB);
        assert!(!manager.allows_embed(BROWSER, TAB));
        assert!(!manager.allows_embed(TAB, CHILD));
    }
}
