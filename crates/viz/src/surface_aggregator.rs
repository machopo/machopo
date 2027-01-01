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

use std::collections::{HashMap, HashSet, VecDeque};

use base::SequenceNumber;
use gfx::{Color, RRectF, RectF, Size, Transform};
use protocol::viz::{
    BlendMode, ChildProcessId, CompositorFrame, CompositorRenderPass, DrawQuad, EmbedToken,
    FrameSinkId, LocalSurfaceId, MAX_RENDER_PASS_AREAS, Material, Presenter, RenderPassId,
    ResourceId, SharedQuadState, SurfaceId, SurfaceRange, TransferableResource, VideoStreamId,
    pass_area,
};

use crate::display::SharedImageHandle;
use crate::presented::{PresenterOf, ShownPicture, ShownPictures};
use crate::thread::is_held_back;
use crate::video_streams::VideoStreams;
use crate::webgl_images::PromisedImageLease;

/// Maximum number of activated `LocalSurfaceId` versions kept per
/// [`FrameSinkId`] within a single [`EmbedToken`] allocation. Bounds GPU
/// texture retention while keeping recent versions available for `SurfaceRange`
/// resolution when a child frame arrives ahead of its embedder.
pub const MAX_ACTIVE_SURFACES_PER_SINK: usize = 4;

/// A surface whose frame transitioned to active in [`SurfaceManager`]
/// (Chromium's `Surface::ActivateFrame` notification).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActivatedSurface {
    pub sink: FrameSinkId,
    pub frame_token: u64,
    pub local_surface_id: LocalSurfaceId,
}

/// One stored compositor frame and the GPU shared-image handles it locks.
pub struct Surface {
    local_surface_id: LocalSurfaceId,
    frame: CompositorFrame,
    /// The shared images the frame's resources name, held while the frame
    /// is (Chromium's `DisplayResourceProvider` locks what a frame uses):
    /// one its client has destroyed since is still what this frame draws.
    images: HashMap<ResourceId, SharedImageHandle>,
}

impl Surface {
    pub fn local_surface_id(&self) -> LocalSurfaceId {
        self.local_surface_id
    }

    pub fn frame(&self) -> &CompositorFrame {
        &self.frame
    }

    pub(crate) fn image(&self, resource: ResourceId) -> Option<&SharedImageHandle> {
        self.images.get(&resource)
    }

    pub(crate) fn surface_id(&self, sink: FrameSinkId) -> SurfaceId {
        SurfaceId {
            frame_sink_id: sink,
            local_surface_id: self.local_surface_id,
        }
    }

    /// Whether some image that the frame draws is yet to be drawn itself.
    fn awaits_images(&self) -> bool {
        let is_to_come = |image: &SharedImageHandle| {
            let promised = image.downcast_ref::<PromisedImageLease>();
            promised.is_some_and(|image| !image.is_settled()) || is_held_back(image)
        };
        self.images.values().any(is_to_come)
    }
}

/// A frame that waits: for other clients' surfaces, some frames long at most, and for the
/// images it draws that are yet to be drawn, however long that takes.
struct PendingSurface {
    surface: Surface,
    dependencies: Vec<SurfaceId>,
    /// How many frames it waits for those longer.
    remaining_frames: u32,
}

impl PendingSurface {
    fn is_ready(&self) -> bool {
        self.dependencies.is_empty() && !self.surface.awaits_images()
    }
}

#[derive(Default)]
struct SinkSurfaces {
    /// Activated surfaces for the current [`EmbedToken`], oldest to newest.
    active: VecDeque<Surface>,
    /// At most one frame that waits: the newest.
    pending: Option<PendingSurface>,
    /// Child `LocalSurfaceId`s whose activation deadline already expired on
    /// this embedder sink under its current `EmbedToken`. Subsequent frames
    /// from the embedder (e.g. compositor scrolls or animations) citing the
    /// same or older child `LocalSurfaceId` skip waiting instead of re-stalling
    /// every 4 frames, while a newer resize (`seq + 1`) or fresh token gets a
    /// full deadline again.
    expired_dependencies: HashMap<FrameSinkId, LocalSurfaceId>,
}

impl SinkSurfaces {
    fn newest_local_surface_id(&self) -> Option<LocalSurfaceId> {
        self.pending
            .as_ref()
            .map(|pending| pending.surface.local_surface_id)
            .or_else(|| self.active.back().map(|surface| surface.local_surface_id))
    }
}

/// Multi-version surface table, activation dependency tracker, and embedding
/// hierarchy (`viz::SurfaceManager`, `viz::SurfaceDependencyTracker`, and
/// `viz::FrameSinkManagerImpl`'s hierarchy table).
#[derive(Default)]
pub struct SurfaceManager {
    surfaces: HashMap<FrameSinkId, SinkSurfaces>,
    /// Authorized `(parent -> children)` embedding edges
    /// (`FrameSinkManagerImpl::RegisterFrameSinkHierarchy`).
    hierarchy: HashMap<FrameSinkId, HashSet<FrameSinkId>>,
    /// The registered sinks, with the process each is in.
    pub(crate) processes: HashMap<FrameSinkId, ChildProcessId>,
    /// The pictures of the sinks' videos.
    pub(crate) videos: VideoStreams,
    /// Those of the processes' canvases that are shown past their pages.
    pub(crate) presented: ShownPictures,
}

impl SurfaceManager {
    /// Queues or activates `frame` for `(sink, local_surface_id)` unless a
    /// newer `LocalSurfaceId` of the same [`EmbedToken`] has already been
    /// submitted. Returns every surface activated as a result (including any
    /// embedders unblocked in a cascade).
    pub fn submit(
        &mut self,
        sink: FrameSinkId,
        local_surface_id: LocalSurfaceId,
        frame: CompositorFrame,
        images: HashMap<ResourceId, SharedImageHandle>,
    ) -> Vec<ActivatedSurface> {
        if let Some(entry) = self.surfaces.get(&sink)
            && let Some(newest) = entry.newest_local_surface_id()
            && local_surface_id.is_older_than(&newest)
        {
            return Vec::new();
        }
        let deadline = frame.metadata.deadline_in_frames;
        let same_embedder_token = self
            .surfaces
            .get(&sink)
            .and_then(|entry| entry.active.back())
            .is_some_and(|active| {
                active.local_surface_id.embed_token == local_surface_id.embed_token
            });
        let expired_deps = same_embedder_token
            .then(|| {
                self.surfaces
                    .get(&sink)
                    .map(|entry| &entry.expired_dependencies)
            })
            .flatten();
        let mut dependencies: Vec<SurfaceId> = frame
            .metadata
            .activation_dependencies
            .iter()
            .copied()
            .filter(|dep| {
                dep.frame_sink_id != sink
                    && self.allows_embed(sink, dep.frame_sink_id)
                    && !self.is_dependency_satisfied(*dep)
                    && !expired_deps
                        .and_then(|deps| deps.get(&dep.frame_sink_id))
                        .is_some_and(|expired| expired.is_same_or_newer_than(&dep.local_surface_id))
            })
            .collect();
        let entry = self.surfaces.entry(sink).or_default();
        let remaining_frames = match entry.pending.take() {
            // Inherit remaining deadline within the same EmbedToken so
            // continuous drag resizes cannot starve activation indefinitely
            // (Chromium's `DeadlinePolicy::UseExistingDeadline`). One that waits for
            // images alone has none.
            Some(old)
                if old.surface.local_surface_id.embed_token == local_surface_id.embed_token
                    && !old.dependencies.is_empty() =>
            {
                old.remaining_frames.min(deadline)
            }
            _ => deadline,
        };
        if remaining_frames == 0 {
            dependencies.clear();
        }
        let pending = PendingSurface {
            surface: Surface {
                local_surface_id,
                frame,
                images,
            },
            dependencies,
            remaining_frames,
        };
        if pending.is_ready() {
            return self.activate_queue(vec![(sink, pending.surface)]);
        }
        entry.pending = Some(pending);
        Vec::new()
    }

    /// Some of the images that frames wait for are drawn, or never will be: the frames
    /// that wait for nothing else are active.
    pub(crate) fn images_settled(&mut self) -> Vec<ActivatedSurface> {
        let ready = |entry: &mut SinkSurfaces| entry.pending.take_if(|pending| pending.is_ready());
        let surfaces = self.surfaces.iter_mut();
        let ready = surfaces.filter_map(|(&sink, entry)| Some((sink, ready(entry)?.surface)));
        let ready = ready.collect();
        self.activate_queue(ready)
    }

    /// Whether `sink`'s newest frame waits for an image that is yet to be drawn.
    pub(crate) fn awaits_images(&self, sink: FrameSinkId) -> bool {
        let pending = self.surfaces.get(&sink).and_then(|s| s.pending.as_ref());
        pending.is_some_and(|pending| pending.surface.awaits_images())
    }

    /// Whether `dep` is already satisfied by an active surface on
    /// `dep.frame_sink_id`.
    fn is_dependency_satisfied(&self, dep: SurfaceId) -> bool {
        self.surfaces
            .get(&dep.frame_sink_id)
            .and_then(|entry| entry.active.back())
            .is_some_and(|active| {
                active
                    .local_surface_id
                    .is_same_or_newer_than(&dep.local_surface_id)
            })
    }

    /// Activates each `(sink, surface)` in `initial` and cascades to any
    /// pending embedders whose dependencies become satisfied (or whose awaited
    /// old `EmbedToken` is superseded).
    fn activate_queue(&mut self, initial: Vec<(FrameSinkId, Surface)>) -> Vec<ActivatedSurface> {
        let mut queue: VecDeque<(FrameSinkId, Surface)> = initial.into();
        let mut activated = Vec::new();
        while let Some((sink, surface)) = queue.pop_front() {
            let lsid = surface.local_surface_id;
            let frame_token = surface.frame.metadata.frame_token;
            let entry = self.surfaces.entry(sink).or_default();
            let replaced_token = entry
                .active
                .back()
                .map(|prev| prev.local_surface_id.embed_token)
                .filter(|&prev_tok| prev_tok != lsid.embed_token);
            if replaced_token.is_some() {
                entry.active.clear();
                entry.expired_dependencies.clear();
            }
            if entry
                .active
                .back()
                .is_some_and(|prev| prev.local_surface_id == lsid)
            {
                if let Some(back) = entry.active.back_mut() {
                    *back = surface;
                }
            } else {
                entry.active.push_back(surface);
                while entry.active.len() > MAX_ACTIVE_SURFACES_PER_SINK {
                    entry.active.pop_front();
                }
            }
            activated.push(ActivatedSurface {
                sink,
                frame_token,
                local_surface_id: lsid,
            });
            let mut unblocked = Vec::new();
            for (&other_sink, other) in &mut self.surfaces {
                if let Some(expired) = other.expired_dependencies.get(&sink)
                    && (lsid.is_same_or_newer_than(expired)
                        || replaced_token == Some(expired.embed_token))
                {
                    other.expired_dependencies.remove(&sink);
                }
                let Some(pending) = &mut other.pending else {
                    continue;
                };
                pending.dependencies.retain(|dep| {
                    if dep.frame_sink_id != sink {
                        return true;
                    }
                    if lsid.is_same_or_newer_than(&dep.local_surface_id) {
                        return false;
                    }
                    if replaced_token == Some(dep.local_surface_id.embed_token) {
                        return false;
                    }
                    true
                });
                if pending.is_ready() {
                    unblocked.push(other_sink);
                }
            }
            for other_sink in unblocked {
                if let Some(other) = self.surfaces.get_mut(&other_sink)
                    && let Some(pending) = other.pending.take()
                {
                    queue.push_back((other_sink, pending.surface));
                }
            }
        }
        activated
    }

    /// Advances activation deadlines by one `BeginFrame` tick: a pending surface
    /// whose deadline reaches zero waits for no other surface any more, and is
    /// activated unless it waits for images too.
    pub fn tick_deadlines(&mut self) -> Vec<ActivatedSurface> {
        let mut expired = Vec::new();
        for (&sink, entry) in &mut self.surfaces {
            let Some(pending) = &mut entry.pending else {
                continue;
            };
            pending.remaining_frames = pending.remaining_frames.saturating_sub(1);
            if pending.remaining_frames == 0 {
                expired.push(sink);
            }
        }
        let mut to_activate = Vec::with_capacity(expired.len());
        for sink in expired {
            if let Some(entry) = self.surfaces.get_mut(&sink)
                && let Some(pending) = &mut entry.pending
            {
                for dep in std::mem::take(&mut pending.dependencies) {
                    entry
                        .expired_dependencies
                        .entry(dep.frame_sink_id)
                        .and_modify(|prev| {
                            if dep.local_surface_id.embed_token != prev.embed_token
                                || dep.local_surface_id.is_same_or_newer_than(prev)
                            {
                                *prev = dep.local_surface_id;
                            }
                        })
                        .or_insert(dep.local_surface_id);
                }
                if let Some(pending) = entry.pending.take_if(|pending| pending.is_ready()) {
                    to_activate.push((sink, pending.surface));
                }
            }
        }
        if to_activate.is_empty() {
            Vec::new()
        } else {
            self.activate_queue(to_activate)
        }
    }

    /// Whether any sink has a pending frame that waits for another's surface, and so
    /// for its deadline to pass: not one that waits for images alone.
    pub fn has_pending_surfaces(&self) -> bool {
        let pending = |entry: &SinkSurfaces| {
            let pending = entry.pending.as_ref();
            pending.is_some_and(|pending| !pending.dependencies.is_empty())
        };
        self.surfaces.values().any(pending)
    }

    /// The pixel size of `sink`'s pending frame, if one is awaiting activation.
    pub fn pending_size(&self, sink: FrameSinkId) -> Option<Size> {
        self.surfaces
            .get(&sink)?
            .pending
            .as_ref()
            .map(|pending| pending.surface.frame.size_in_pixels())
    }

    /// Authorizes `parent` to embed `child` via `Material::Surface`. Returns
    /// whether the edge was newly added.
    pub fn register_hierarchy(&mut self, parent: FrameSinkId, child: FrameSinkId) -> bool {
        self.hierarchy.entry(parent).or_default().insert(child)
    }

    /// Revokes `parent`'s authorization to embed `child`, immediately dropping
    /// any pending activation dependency `parent` held on `child`. Returns
    /// whether the edge existed and any surfaces activated as a result.
    pub fn unregister_hierarchy(
        &mut self,
        parent: FrameSinkId,
        child: FrameSinkId,
    ) -> (bool, Vec<ActivatedSurface>) {
        let removed = if let Some(children) = self.hierarchy.get_mut(&parent) {
            let removed = children.remove(&child);
            if children.is_empty() {
                self.hierarchy.remove(&parent);
            }
            removed
        } else {
            false
        };
        let activated = if let Some(entry) = self.surfaces.get_mut(&parent) {
            entry.expired_dependencies.remove(&child);
            if let Some(pending) = &mut entry.pending {
                pending
                    .dependencies
                    .retain(|dep| dep.frame_sink_id != child);
                if let Some(pending) = entry.pending.take_if(|pending| pending.is_ready()) {
                    self.activate_queue(vec![(parent, pending.surface)])
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        (removed, activated)
    }

    /// Whether `parent` is currently authorized to embed `child`.
    pub fn allows_embed(&self, parent: FrameSinkId, child: FrameSinkId) -> bool {
        self.hierarchy
            .get(&parent)
            .is_some_and(|children| children.contains(&child))
    }

    /// `sink`'s newest activated frame.
    pub fn latest(&self, sink: FrameSinkId) -> Option<&CompositorFrame> {
        self.latest_surface(sink).map(Surface::frame)
    }

    /// `sink`'s newest activated [`Surface`].
    pub fn latest_surface(&self, sink: FrameSinkId) -> Option<&Surface> {
        self.surfaces.get(&sink)?.active.back()
    }

    /// `sink`'s newest activated frame if its [`EmbedToken`] matches `token`.
    pub fn latest_for_token(
        &self,
        sink: FrameSinkId,
        token: EmbedToken,
    ) -> Option<&CompositorFrame> {
        let surface = self.latest_surface(sink)?;
        (surface.local_surface_id.embed_token == token).then_some(&surface.frame)
    }

    /// Resolves `range` for `embedder` (`SurfaceManager::GetLatestInFlightSurface`),
    /// skipping any sinks already in `excluding` (cycle protection).
    ///
    /// - `start == None`: exact match `lsid == end` on `end.frame_sink_id`.
    /// - `start == Some(s)` on the same `(FrameSinkId, EmbedToken)` as `end`:
    ///   newest active surface with `s <= lsid <= end`.
    /// - `start == Some(s)` on a different sink or token (cross-site fallback):
    ///   newest active on `end` with `lsid <= end`, else newest active on `s`
    ///   with `s`'s token.
    pub fn resolve_surface_range_excluding(
        &self,
        embedder: FrameSinkId,
        range: SurfaceRange,
        excluding: &[FrameSinkId],
    ) -> Option<(FrameSinkId, &Surface)> {
        let end = range.end;
        let same_allocation_start = range.start.filter(|start| {
            start.frame_sink_id == end.frame_sink_id
                && start.local_surface_id.embed_token == end.local_surface_id.embed_token
        });
        if !excluding.contains(&end.frame_sink_id)
            && self.allows_embed(embedder, end.frame_sink_id)
            && let Some(entry) = self.surfaces.get(&end.frame_sink_id)
        {
            let matched = match (range.start, same_allocation_start) {
                (None, _) => entry
                    .active
                    .iter()
                    .rev()
                    .find(|s| s.local_surface_id == end.local_surface_id),
                (Some(_), Some(start)) => entry.active.iter().rev().find(|s| {
                    let lsid = s.local_surface_id;
                    lsid.embed_token == end.local_surface_id.embed_token
                        && end.local_surface_id.is_same_or_newer_than(&lsid)
                        && lsid.is_same_or_newer_than(&start.local_surface_id)
                }),
                (Some(_), None) => entry.active.iter().rev().find(|s| {
                    let lsid = s.local_surface_id;
                    lsid.embed_token == end.local_surface_id.embed_token
                        && end.local_surface_id.is_same_or_newer_than(&lsid)
                }),
            };
            if let Some(surface) = matched {
                return Some((end.frame_sink_id, surface));
            }
        }
        if let Some(start) = range.start
            && same_allocation_start.is_none()
            && !excluding.contains(&start.frame_sink_id)
            && self.allows_embed(embedder, start.frame_sink_id)
            && let Some(entry) = self.surfaces.get(&start.frame_sink_id)
            && let Some(surface) = entry
                .active
                .iter()
                .rev()
                .find(|s| s.local_surface_id.embed_token == start.local_surface_id.embed_token)
        {
            return Some((start.frame_sink_id, surface));
        }
        None
    }

    /// Removes `sink`'s surfaces and hierarchy edges, immediately unblocking
    /// any pending embedders waiting on `sink`.
    pub fn remove(&mut self, sink: FrameSinkId) -> Vec<ActivatedSurface> {
        self.surfaces.remove(&sink);
        self.videos.sink_gone(sink);
        self.hierarchy.remove(&sink);
        self.hierarchy.retain(|_, children| {
            children.remove(&sink);
            !children.is_empty()
        });
        let mut unblocked = Vec::new();
        for (&other_sink, entry) in &mut self.surfaces {
            entry.expired_dependencies.remove(&sink);
            let Some(pending) = &mut entry.pending else {
                continue;
            };
            pending.dependencies.retain(|dep| dep.frame_sink_id != sink);
            if pending.is_ready() {
                unblocked.push(other_sink);
            }
        }
        let mut to_activate = Vec::with_capacity(unblocked.len());
        for other_sink in unblocked {
            if let Some(entry) = self.surfaces.get_mut(&other_sink)
                && let Some(pending) = entry.pending.take()
            {
                to_activate.push((other_sink, pending.surface));
            }
        }
        if to_activate.is_empty() {
            Vec::new()
        } else {
            self.activate_queue(to_activate)
        }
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
    /// The pictures of the videos its quads draw, by the aggregated
    /// numbers those use (this frame's alone).
    pub videos: HashMap<VideoStreamId, &'a SharedImageHandle>,
    pub background_color: Color,
    /// Size the root client produced the frame for, physical pixels.
    pub size_in_pixels: Size,
    /// Every frame sink a `SurfaceDrawQuad` pointed at, with a frame or not:
    /// a new frame from one of them needs a new draw.
    pub embedded: HashSet<FrameSinkId>,
}

/// Owned snapshot of an [`AggregatedFrame`] sent from `VizCompositorThread` to
/// `CrGpuMain`.
///
/// Resource pixel payloads are `BigBuffer` (`Bytes`) and clone in O(1) without
/// copying pixel bytes; `images` hold shared-image leases alive for the
/// duration of the draw on `CrGpuMain`.
pub struct OwnedAggregatedFrame {
    pub render_pass_list: Vec<CompositorRenderPass>,
    pub resources: HashMap<ResourceId, TransferableResource>,
    pub images: HashMap<ResourceId, SharedImageHandle>,
    pub videos: HashMap<VideoStreamId, SharedImageHandle>,
    pub background_color: Color,
    pub size_in_pixels: Size,
    pub embedded: HashSet<FrameSinkId>,
}

impl AggregatedFrame<'_> {
    /// Converts this borrowed frame into an owned cross-thread snapshot.
    pub fn into_owned(self) -> OwnedAggregatedFrame {
        OwnedAggregatedFrame {
            render_pass_list: self.render_pass_list,
            resources: self
                .resources
                .into_iter()
                .map(|(id, res)| (id, res.clone()))
                .collect(),
            images: self
                .images
                .into_iter()
                .map(|(id, img)| (id, std::sync::Arc::clone(img)))
                .collect(),
            videos: self
                .videos
                .into_iter()
                .map(|(stream, img)| (stream, std::sync::Arc::clone(img)))
                .collect(),
            background_color: self.background_color,
            size_in_pixels: self.size_in_pixels,
            embedded: self.embedded,
        }
    }
}

/// Chromium's `kOpacityEpsilon`: a surface embedded this close to opaque is
/// merged.
const OPACITY_EPSILON: f32 = 0.001;

/// Key for stable aggregated [`RenderPassId`] assignment across frames.
/// Keyed by [`SurfaceId`] so distinct versions of the same sink never collide.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum PassKey {
    /// A client's own render pass (root or non-root).
    Own(SurfaceId, RenderPassId),
    /// An embedded surface's root pass rendered offscreen at a specific
    /// embedding quad size (`width_bits`, `height_bits`).
    Surface(SurfaceId, RenderPassId, u32, u32),
}

fn size_bits(rect: RectF) -> (u32, u32) {
    let w = if rect.width > 0.0 { rect.width } else { 0.0 };
    let h = if rect.height > 0.0 { rect.height } else { 0.0 };
    (w.to_bits(), h.to_bits())
}

/// The aggregator's state across frames: how resource and render pass ids
/// are renumbered.
pub struct SurfaceAggregator {
    resource_ids: HashMap<(SurfaceId, ResourceId), ResourceId>,
    /// From 1, never handed out twice: the renderer keeps what it uploaded
    /// under these.
    aggregated_ids: SequenceNumber<u64>,
    /// Clients' passes' ids, renumbered as resources are, and the same as
    /// long as the client's frames have the pass (Chromium's
    /// `ResolvedFrameData`): the renderer keeps a pass's texture by it.
    pass_ids: HashMap<PassKey, RenderPassId>,
    pass_numbers: SequenceNumber<u64>,
    /// The videos the last frame made has, whether they had a picture or
    /// not: another picture of one of them needs a new draw.
    videos: HashSet<(FrameSinkId, VideoStreamId)>,
    /// The WebGL contexts whose pictures it has, as the videos'.
    presented: HashSet<PresenterOf>,
}

impl Default for SurfaceAggregator {
    fn default() -> Self {
        Self {
            resource_ids: HashMap::new(),
            aggregated_ids: SequenceNumber::starting_at(1),
            pass_ids: HashMap::new(),
            pass_numbers: SequenceNumber::starting_at(1),
            videos: HashSet::new(),
            presented: HashSet::new(),
        }
    }
}

/// What one aggregation builds.
struct Output<'a> {
    /// The passes made so far: each before the passes whose quads draw it.
    passes: Vec<CompositorRenderPass>,
    resources: HashMap<ResourceId, &'a TransferableResource>,
    images: HashMap<ResourceId, &'a SharedImageHandle>,
    videos: HashMap<VideoStreamId, &'a SharedImageHandle>,
    /// Those `videos` of each sink's, as numbered in it.
    video_numbers: HashMap<(FrameSinkId, VideoStreamId), VideoStreamId>,
    /// Every video a quad drew, with a picture or not.
    videos_seen: HashSet<(FrameSinkId, VideoStreamId)>,
    /// Every WebGL context a quad drew the picture of, as well.
    presented_seen: HashSet<PresenterOf>,
    embedded: HashSet<FrameSinkId>,
    /// The ids used this time; the rest are dropped after.
    used_ids: HashMap<(SurfaceId, ResourceId), ResourceId>,
    /// The pass ids used this time: a pass copied already (its surface
    /// embedded twice at the same size) is drawn again, not copied again.
    used_pass_ids: HashMap<PassKey, RenderPassId>,
    /// The area each client's passes may still cover this time
    /// ([`MAX_RENDER_PASS_AREAS`]).
    budgets: HashMap<FrameSinkId, f64>,
    /// Next globally unique non-zero `sorting_context_id` handed out to
    /// isolate each surface/pass's 3D rendering contexts during aggregation.
    next_sorting_context_id: u32,
}

impl<'a> Output<'a> {
    /// `sink`'s video `stream`, as the aggregated frame numbers it; `None`
    /// while it has no picture.
    fn video(
        &mut self,
        manager: &'a SurfaceManager,
        sink: FrameSinkId,
        stream: VideoStreamId,
    ) -> Option<VideoStreamId> {
        self.videos_seen.insert((sink, stream));
        if let Some(&number) = self.video_numbers.get(&(sink, stream)) {
            return Some(number);
        }
        let picture = &manager.videos.shown(sink, stream)?.image;
        let number = VideoStreamId(u64::try_from(self.videos.len()).ok()?);
        self.videos.insert(number, picture);
        self.video_numbers.insert((sink, stream), number);
        Some(number)
    }

    /// What `by` of `sink`'s process shows, which is among the frame's resources from
    /// now on; `None` while it shows nothing.
    fn presented(
        &mut self,
        manager: &'a SurfaceManager,
        sink: FrameSinkId,
        by: Presenter,
    ) -> Option<&'a TransferableResource> {
        let presenter = (*manager.processes.get(&sink)?, by);
        self.presented_seen.insert(presenter);
        let ShownPicture {
            resource, image, ..
        } = manager.presented.get(presenter)?;
        self.resources.insert(resource.id, resource);
        self.images.insert(resource.id, image);
        Some(resource)
    }

    /// Takes `area` from `sink`'s budget, if it has that much left.
    fn charge(&mut self, sink: FrameSinkId, area: f64) -> bool {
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
    /// The pass of `id`, drawing `output_rect`, nothing done to its texture
    /// before a quad draws it.
    fn finish(self, id: RenderPassId, output_rect: RectF) -> CompositorRenderPass {
        CompositorRenderPass {
            filters: Vec::new(),
            backdrop_filters: Vec::new(),
            backdrop_filter_bounds: None,
            backdrop_mask: None,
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
    sorting_context_id: u32,
}

impl Embedding {
    /// Into a pass of its own, as it is.
    const NONE: Self = Self {
        to_target: Transform::IDENTITY,
        clip: None,
        rounded: None,
        opacity: 1.0,
        sorting_context_id: 0,
    };
}

/// Whether `root` directly draws an earlier render pass of `frame` carrying
/// `backdrop_filters`. Such a surface must stay in its own intermediate pass
/// when embedded so its backdrop readback stops at the surface boundary and
/// cannot read pixels belonging to the embedder or browser UI.
fn draws_backdrop_filter(frame: &CompositorFrame, root: &CompositorRenderPass) -> bool {
    let Some((_, others)) = frame.render_pass_list.split_last() else {
        return false;
    };
    root.quad_list.iter().any(|quad| {
        let Material::RenderPass { render_pass_id } = quad.material else {
            return false;
        };
        others
            .iter()
            .any(|pass| pass.id == render_pass_id && !pass.backdrop_filters.is_empty())
    })
}

/// Whether a surface's root `pass`, drawn under `embedding`, goes into the
/// pass embedding it rather than into one of its own (Chromium's
/// `CanPotentiallyMergePass`, `CanMergeMaskFilterInfo`): it is opaque,
/// keeps its axes (its clips stay rects), does not directly sample its
/// backdrop via `backdrop_filters`, and each of its quads with a rounded
/// clip of its own has it inside the embedder's, which then cuts nothing of
/// that quad (a quad takes one rounded clip).
fn merges(frame: &CompositorFrame, pass: &CompositorRenderPass, embedding: &Embedding) -> bool {
    // An embedded surface inside a parent 3D sorting context must flatten into
    // its own offscreen pass so the whole child surface sorts as a single 3D
    // leaf plane in the parent's BSP tree (matching Chromium's SurfaceAggregator
    // and CSS Transforms 2 iframe flattening).
    if embedding.opacity < 1.0 - OPACITY_EPSILON
        || embedding.sorting_context_id != 0
        || !embedding.to_target.preserves_2d_axis_alignment()
        || draws_backdrop_filter(frame, pass)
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
    /// `SurfaceAggregator::Aggregate`: the root sink's latest active frame,
    /// with the surfaces it embeds (and theirs) put in. `None` until the root
    /// has an active frame.
    pub fn aggregate<'a>(
        &mut self,
        manager: &'a SurfaceManager,
        root: FrameSinkId,
    ) -> Option<AggregatedFrame<'a>> {
        let surface = manager.latest_surface(root)?;
        let frame = surface.frame();
        let root_pass = frame.root_pass()?;
        let root_sid = surface.surface_id(root);
        let mut out = Output {
            passes: Vec::new(),
            resources: HashMap::new(),
            images: HashMap::new(),
            videos: HashMap::new(),
            video_numbers: HashMap::new(),
            videos_seen: HashSet::new(),
            presented_seen: HashSet::new(),
            embedded: HashSet::new(),
            used_ids: HashMap::new(),
            used_pass_ids: HashMap::new(),
            budgets: HashMap::new(),
            next_sorting_context_id: 1,
        };
        let mut into = PassOut::default();
        let mut path = vec![root];
        self.copy_frame(
            manager,
            root,
            surface,
            &Embedding::NONE,
            &mut into,
            &mut path,
            &mut out,
        );
        let id = self.pass_id(PassKey::Own(root_sid, root_pass.id), &mut out);
        out.passes.push(into.finish(id, root_pass.output_rect));
        // Ids nothing uses any more are forgotten, as a renderer drops
        // their uploads and their textures.
        self.resource_ids = out.used_ids;
        self.pass_ids = out.used_pass_ids;
        self.videos = out.videos_seen;
        self.presented = out.presented_seen;
        Some(AggregatedFrame {
            render_pass_list: out.passes,
            resources: out.resources,
            images: out.images,
            videos: out.videos,
            background_color: frame.metadata.root_background_color,
            size_in_pixels: frame.size_in_pixels(),
            embedded: out.embedded,
        })
    }

    /// The videos the last frame made has, with a picture or not.
    pub(crate) fn videos(&self) -> impl Iterator<Item = (FrameSinkId, VideoStreamId)> + '_ {
        self.videos.iter().copied()
    }

    /// Those whose presented pictures the last frame made has, those with none among them.
    pub(crate) fn presented(&self) -> impl Iterator<Item = PresenterOf> + '_ {
        self.presented.iter().copied()
    }

    /// For a picture that comes with no client's frame.
    pub(crate) fn next_resource_id(&mut self) -> ResourceId {
        ResourceId(self.aggregated_ids.get_next())
    }

    /// Copies `surface`, from `sink`: its passes but the root as passes of
    /// their own (up to its budget, [`MAX_RENDER_PASS_AREAS`]), and its root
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
        surface: &'a Surface,
        embedding: &Embedding,
        into: &mut PassOut,
        path: &mut Vec<FrameSinkId>,
        out: &mut Output<'a>,
    ) {
        let frame = surface.frame();
        let surface_id = surface.surface_id(sink);
        let Some((root_pass, others)) = frame.render_pass_list.split_last() else {
            return;
        };
        out.budgets
            .entry(sink)
            .or_insert_with(|| pass_area(root_pass.output_rect) * MAX_RENDER_PASS_AREAS);
        // Its passes as aggregated, by its own ids.
        let mut passes: HashMap<RenderPassId, RenderPassId> = HashMap::new();
        for pass in others {
            if let Some(&id) = out.used_pass_ids.get(&PassKey::Own(surface_id, pass.id)) {
                passes.insert(pass.id, id);
                continue;
            }
            // Of a mask past the cap, which masks all of it away.
            let backdrop_mask = match pass.backdrop_mask {
                Some(mask) => match passes.get(&mask) {
                    Some(&mask) => Some(mask),
                    None => continue,
                },
                None => None,
            };
            if !out.charge(sink, pass_area(pass.output_rect)) {
                tracing::debug!(?sink, id = ?pass.id, "a render pass past its client's cap");
                continue;
            }
            let mut pass_out = PassOut::default();
            self.copy_pass(
                manager,
                sink,
                surface,
                pass,
                &passes,
                &Embedding::NONE,
                &mut pass_out,
                path,
                out,
            );
            let id = self.pass_id(PassKey::Own(surface_id, pass.id), out);
            out.passes.push(CompositorRenderPass {
                filters: pass.filters.clone(),
                backdrop_filters: pass.backdrop_filters.clone(),
                backdrop_filter_bounds: pass.backdrop_filter_bounds,
                backdrop_mask,
                ..pass_out.finish(id, pass.output_rect)
            });
            passes.insert(pass.id, id);
        }
        self.copy_pass(
            manager, sink, surface, root_pass, &passes, embedding, into, path, out,
        );
    }

    /// Appends `pass`'s quads, of `sink`'s `surface`, to `into` under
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
        surface: &'a Surface,
        pass: &CompositorRenderPass,
        passes: &HashMap<RenderPassId, RenderPassId>,
        embedding: &Embedding,
        into: &mut PassOut,
        path: &mut Vec<FrameSinkId>,
        out: &mut Output<'a>,
    ) {
        let frame = surface.frame();
        let owner_sid = surface.surface_id(sink);
        let resources: HashMap<ResourceId, &'a TransferableResource> =
            frame.resource_list.iter().map(|r| (r.id, r)).collect();
        let to_target = &embedding.to_target;
        let offset = to_target.as_translation();
        // This pass's shared quad states, as added to the output.
        let mut states: HashMap<usize, usize> = HashMap::new();
        // Remap non-zero `sorting_context_id`s locally within this pass copy
        // so separate surfaces (or separate embeddings of the same surface)
        // never accidentally share a 3D sorting context in a merged pass.
        let mut sorting_ids: HashMap<u32, u32> = HashMap::new();
        for quad in &pass.quad_list {
            let state = pass
                .shared_quad_state_list
                .get(quad.shared_quad_state)
                .copied()
                .unwrap_or_default();
            let quad_sorting_context = if state.sorting_context_id == 0 {
                0
            } else {
                *sorting_ids
                    .entry(state.sorting_context_id)
                    .or_insert_with(|| {
                        let id = out.next_sorting_context_id;
                        out.next_sorting_context_id =
                            out.next_sorting_context_id.saturating_add(1).max(1);
                        id
                    })
            };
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
                sorting_context_id: quad_sorting_context,
            };
            match quad.material {
                Material::Surface {
                    surface_range,
                    default_background_color,
                } => {
                    // Track every authorized sink in `surface_range` so a new
                    // frame from either primary or fallback triggers a redraw.
                    for id in surface_range.surface_ids() {
                        if manager.allows_embed(sink, id.frame_sink_id) {
                            out.embedded.insert(id.frame_sink_id);
                        }
                    }
                    let surface_clip =
                        intersect(quad_clip, Some(quad_to_target.map_rect(quad.rect)));
                    let resolved =
                        manager.resolve_surface_range_excluding(sink, surface_range, path);
                    let child_embedding = Embedding {
                        to_target: quad_to_target.then(&Transform::translate(
                            f64::from(quad.rect.x),
                            f64::from(quad.rect.y),
                        )),
                        clip: surface_clip,
                        rounded: quad_rounded,
                        opacity: quad_opacity,
                        sorting_context_id: quad_sorting_context,
                    };
                    let behind = SharedQuadState {
                        quad_to_target_transform: quad_to_target,
                        quad_layer_rect: None,
                        clip_rect: surface_clip,
                        rounded_clip: quad_rounded,
                        opacity: quad_opacity,
                        blend_mode: BlendMode::SrcOver,
                        sorting_context_id: quad_sorting_context,
                    };
                    let child = resolved.and_then(|(child_sink, child_surface)| {
                        Some((
                            child_sink,
                            child_surface,
                            child_surface.frame().root_pass()?,
                        ))
                    });
                    match child {
                        Some((child_sink, child_surface, child_root))
                            if merges(child_surface.frame(), child_root, &child_embedding) =>
                        {
                            path.push(child_sink);
                            self.copy_frame(
                                manager,
                                child_sink,
                                child_surface,
                                &child_embedding,
                                into,
                                path,
                                out,
                            );
                            path.pop();
                            let meta = &child_surface.frame().metadata;
                            emit_background_and_gutter_quads(
                                into,
                                behind,
                                quad.rect,
                                child_root.output_rect,
                                meta.root_background_color,
                                meta.gutter_color,
                            );
                        }
                        Some((child_sink, child_surface, child_root)) => {
                            // A pass of its own, drawn by a quad with the
                            // embedding: its quads, backdrop, and gutter strips
                            // faded, turned and rounded together.
                            let meta = &child_surface.frame().metadata;
                            let drawn = self.surface_pass(
                                manager,
                                sink,
                                child_sink,
                                child_surface,
                                child_root,
                                quad.rect,
                                meta.root_background_color,
                                meta.gutter_color,
                                path,
                                out,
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
                            } else {
                                let fallback_bg = if meta.gutter_color.a != 0 {
                                    meta.gutter_color
                                } else {
                                    meta.root_background_color
                                };
                                if fallback_bg.a != 0 {
                                    let index = push_state(into, behind);
                                    into.quads.push(DrawQuad {
                                        rect: quad.rect,
                                        shared_quad_state: index,
                                        material: Material::SolidColor { color: fallback_bg },
                                    });
                                }
                            }
                        }
                        None => {
                            if default_background_color.a != 0 {
                                let index = push_state(into, behind);
                                into.quads.push(DrawQuad {
                                    rect: quad.rect,
                                    shared_quad_state: index,
                                    material: Material::SolidColor {
                                        color: default_background_color,
                                    },
                                });
                            }
                        }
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
                    let id = self.aggregated_id(owner_sid, resource_id, out);
                    out.resources.insert(id, resource);
                    if let Some(image) = surface.image(resource_id) {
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
                Material::Video { stream, uv_rect } => {
                    let Some(number) = out.video(manager, sink, stream) else {
                        continue;
                    };
                    let index = *states
                        .entry(quad.shared_quad_state)
                        .or_insert_with(|| push_state(into, quad_state));
                    into.quads.push(DrawQuad {
                        rect: quad.rect,
                        shared_quad_state: index,
                        material: Material::Video {
                            stream: number,
                            uv_rect,
                        },
                    });
                }
                Material::Presented {
                    by,
                    uv_rect,
                    nearest_neighbor,
                } => {
                    let Some(picture) = out.presented(manager, sink, by) else {
                        continue;
                    };
                    let index = *states
                        .entry(quad.shared_quad_state)
                        .or_insert_with(|| push_state(into, quad_state));
                    into.quads.push(DrawQuad {
                        rect: quad.rect,
                        shared_quad_state: index,
                        material: Material::Texture {
                            resource_id: picture.id,
                            tex_coord_rect: in_texels(uv_rect, picture.size),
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

    /// `child_surface`'s root pass (`child_root`, of `child_sink`) as a pass of
    /// its own, as a surface quad of `rect` (`embedder`'s) shows it: what of it
    /// is in the quad, from the quad's origin, over its backdrop and right/bottom
    /// gutter strips. Its id and output rect, unless past the embedder's budget
    /// (it is the embedder that has it drawn offscreen); a surface embedded
    /// twice at the same size is copied once.
    #[expect(
        clippy::too_many_arguments,
        reason = "what a copy needs, borrowed apart"
    )]
    fn surface_pass<'a>(
        &mut self,
        manager: &'a SurfaceManager,
        embedder: FrameSinkId,
        child_sink: FrameSinkId,
        child_surface: &'a Surface,
        child_root: &CompositorRenderPass,
        rect: RectF,
        root_background: Color,
        gutter_color: Color,
        path: &mut Vec<FrameSinkId>,
        out: &mut Output<'a>,
    ) -> Option<(RenderPassId, RectF)> {
        let (w_bits, h_bits) = size_bits(rect);
        let child_sid = child_surface.surface_id(child_sink);
        let key = PassKey::Surface(child_sid, child_root.id, w_bits, h_bits);
        let output_rect = RectF::new(0.0, 0.0, rect.width, rect.height);
        if let Some(&id) = out.used_pass_ids.get(&key) {
            return Some((id, output_rect));
        }
        if !out.charge(embedder, pass_area(output_rect)) {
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
            child_surface,
            &Embedding::NONE,
            &mut pass_out,
            path,
            out,
        );
        path.pop();
        emit_background_and_gutter_quads(
            &mut pass_out,
            SharedQuadState::default(),
            output_rect,
            child_root.output_rect,
            root_background,
            gutter_color,
        );
        let id = self.pass_id(key, out);
        out.passes.push(pass_out.finish(id, output_rect));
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

    /// The aggregated id for `surface_id`'s `id`: the one it had last time, or
    /// a new one.
    fn aggregated_id(
        &mut self,
        surface_id: SurfaceId,
        id: ResourceId,
        out: &mut Output<'_>,
    ) -> ResourceId {
        let key = (surface_id, id);
        let aggregated = match out
            .used_ids
            .get(&key)
            .or_else(|| self.resource_ids.get(&key))
        {
            Some(&aggregated) => aggregated,
            None => ResourceId(self.aggregated_ids.get_next()),
        };
        out.used_ids.insert(key, aggregated);
        aggregated
    }
}

/// `part` of a whole of `size`, whose sides are 1 there.
fn in_texels(part: RectF, size: Size) -> RectF {
    let (width, height) = (size.width as f32, size.height as f32);
    RectF::new(
        part.x * width,
        part.y * height,
        part.width * width,
        part.height * height,
    )
}

/// Appends the surface's backdrop (strictly inside `child_size`) and, when the
/// embedding quad exceeds a fallback surface's size, up to two non-overlapping
/// right/bottom gutter quads (`SurfaceAggregator::EmitGutterQuadsIfNecessary`).
fn emit_background_and_gutter_quads(
    into: &mut PassOut,
    state: SharedQuadState,
    quad_rect: RectF,
    child_size: RectF,
    root_background: Color,
    gutter_color: Color,
) {
    if !(quad_rect.width > 0.0 && quad_rect.height > 0.0) {
        return;
    }
    let child_w = if child_size.width > 0.0 {
        child_size.width
    } else {
        0.0
    };
    let child_h = if child_size.height > 0.0 {
        child_size.height
    } else {
        0.0
    };
    let cover_w = child_w.min(quad_rect.width);
    let cover_h = child_h.min(quad_rect.height);
    let gutter = if gutter_color.a != 0 {
        gutter_color
    } else {
        root_background
    };
    if root_background.a != 0 && root_background == gutter {
        let index = push_state(into, state);
        into.quads.push(DrawQuad {
            rect: quad_rect,
            shared_quad_state: index,
            material: Material::SolidColor {
                color: root_background,
            },
        });
        return;
    }
    let mut shared_index: Option<usize> = None;
    let mut push_solid = |rect: RectF, color: Color| {
        if color.a == 0 || !(rect.width > 0.0 && rect.height > 0.0) {
            return;
        }
        let index = *shared_index.get_or_insert_with(|| push_state(into, state));
        into.quads.push(DrawQuad {
            rect,
            shared_quad_state: index,
            material: Material::SolidColor { color },
        });
    };
    push_solid(
        RectF::new(quad_rect.x, quad_rect.y, cover_w, cover_h),
        root_background,
    );
    if quad_rect.width > child_w && cover_h > 0.0 {
        push_solid(
            RectF::new(
                quad_rect.x + child_w,
                quad_rect.y,
                quad_rect.width - child_w,
                cover_h,
            ),
            gutter,
        );
    }
    if quad_rect.height > child_h {
        push_solid(
            RectF::new(
                quad_rect.x,
                quad_rect.y + child_h,
                quad_rect.width,
                quad_rect.height - child_h,
            ),
            gutter,
        );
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
    use std::sync::Arc;

    use protocol::viz::{CompositorFrameMetadata, FilterOperation, ResourceFormat, SurfaceId};
    use protocol::webgl::WebGlContextId;

    use super::*;
    use crate::presented::PresentedCanvases;
    use crate::video_streams::Picture;
    use crate::webgl_images::{Promise, WebGlImages};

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
            shared_image: protocol::viz::SharedImage::from_mailbox(protocol::viz::Mailbox(id)),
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
                surface_range: SurfaceRange::single(SurfaceId {
                    frame_sink_id: sink,
                    local_surface_id: LocalSurfaceId::default(),
                }),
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
                ..Default::default()
            },
            resource_list: resources,
            render_pass_list: vec![CompositorRenderPass {
                filters: Vec::new(),
                backdrop_filters: Vec::new(),
                backdrop_filter_bounds: None,
                backdrop_mask: None,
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

    /// A video's place is where its page has it, under its page's
    /// transform and clip, and a picture two of one page's places show is
    /// one of the frame's; two pages' videos of one number are two. A
    /// place whose video shows nothing isn't drawn, nor is its state kept,
    /// but the frame says it is one of its own.
    #[test]
    fn each_pages_videos_are_its_own_numbered_in_the_frame() {
        let uv_rect = RectF::new(0.25, 0.0, 0.5, 1.0);
        let video = |stream, rect| DrawQuad {
            rect,
            shared_quad_state: 0,
            material: Material::Video {
                stream: VideoStreamId(stream),
                uv_rect,
            },
        };
        let now = ipc::TimeTicks::now();
        let place = RectF::new(0.0, 0.0, 2.0, 2.0);
        let mut manager = manager_with_tab();
        let mut set = |sink, stream, mailbox, n: u32| {
            let picture = Picture {
                mailbox: protocol::viz::Mailbox(mailbox),
                image: std::sync::Arc::new(n),
                show_at: now,
            };
            manager
                .videos
                .set_next(sink, VideoStreamId(stream), [picture], now)
                .unwrap();
        };
        set(BROWSER, 7, 1, 10);
        set(TAB, 7, 1, 20);
        set(TAB, 8, 2, 21);
        manager.videos.pick(now);
        let mut embedding = surface(TAB, RectF::new(0.0, 0.0, 4.0, 4.0));
        embedding.shared_quad_state = 1;
        let mut page = frame(vec![video(7, place), embedding], vec![], Color::WHITE);
        page.render_pass_list[0]
            .shared_quad_state_list
            .push(SharedQuadState {
                quad_to_target_transform: Transform::translate(3.0, 1.0),
                ..Default::default()
            });
        submit(&mut manager, BROWSER, page);
        submit(
            &mut manager,
            TAB,
            frame(
                vec![video(7, place), video(7, place), video(9, place)],
                vec![],
                Color::WHITE,
            ),
        );
        let mut aggregator = SurfaceAggregator::default();
        let made = aggregator.aggregate(&manager, BROWSER).unwrap();
        let shown: Vec<_> = quads(&made)
            .into_iter()
            .filter_map(|(rect, clip, material)| match material {
                Material::Video {
                    stream,
                    uv_rect: uv,
                } => {
                    assert_eq!(uv, uv_rect);
                    let picture = made.videos[&stream].downcast_ref::<u32>().unwrap();
                    Some((rect, clip, *picture))
                }
                _ => None,
            })
            .collect();
        let moved = RectF::new(3.0, 1.0, 2.0, 2.0);
        let clip = Some(RectF::new(3.0, 1.0, 4.0, 4.0));
        assert_eq!(
            shown,
            [(place, None, 10), (moved, clip, 20), (moved, clip, 20)]
        );
        assert_eq!(made.videos.len(), 2, "one for each video that shows one");
        let held = made.into_owned();
        assert_eq!(held.videos.len(), 2);
        let draws = |aggregator: &SurfaceAggregator, sink, stream| {
            aggregator
                .videos()
                .any(|video| video == (sink, VideoStreamId(stream)))
        };
        assert!(draws(&aggregator, BROWSER, 7) && draws(&aggregator, TAB, 7));
        assert!(draws(&aggregator, TAB, 9), "though it shows nothing");
        assert!(!draws(&aggregator, TAB, 8), "in no frame");
        assert!(!draws(&aggregator, BROWSER, 9));
        // The next frame's are the next frame's.
        submit(&mut manager, TAB, frame(vec![], vec![], Color::WHITE));
        let made = aggregator.aggregate(&manager, BROWSER).unwrap();
        assert_eq!(made.videos.len(), 1);
        assert!(!draws(&aggregator, TAB, 7) && !draws(&aggregator, TAB, 9));
        assert!(draws(&aggregator, BROWSER, 7));
    }

    /// What a page's process presents is drawn as any texture is, wherever the page has it: as
    /// one of the frame's, with ids of its own, and in its own pixels. Nothing is of a process
    /// or a context that presents nothing, nor of a page that isn't known, but the frame says
    /// of which it would have some.
    #[test]
    fn what_a_pages_process_presents_is_a_texture_of_the_frames() {
        let (one, other) = (ChildProcessId(1), ChildProcessId(2));
        let of_webgl = |context| Presenter::WebGl(WebGlContextId(context));
        let canvas = |context, rect| DrawQuad {
            rect,
            shared_quad_state: 0,
            material: Material::Presented {
                by: of_webgl(context),
                uv_rect: RectF::new(0.25, 0.5, 0.5, 0.25),
                nearest_neighbor: context == 2,
            },
        };
        let images = WebGlImages::default();
        let canvases = PresentedCanvases::default();
        let present = |process, context, image: u32, size| {
            let image = std::sync::Arc::new(image) as SharedImageHandle;
            images.present((process, WebGlContextId(context)), Some((image, size)));
        };
        present(one, 1, 10, Size::new(8, 4));
        present(other, 1, 20, Size::new(100, 200));
        let mut aggregator = SurfaceAggregator::default();
        let mut manager = manager_with_tab();
        let let_go: crate::webgl_images::LetGo = std::sync::Arc::new(drop);
        let look = |manager: &mut SurfaceManager, aggregator: &mut SurfaceAggregator| {
            let mut ids = || aggregator.next_resource_id();
            manager
                .presented
                .look(&images, &canvases, &let_go, &mut ids);
        };
        look(&mut manager, &mut aggregator);
        manager.processes.insert(BROWSER, other);
        let place = RectF::new(0.0, 0.0, 2.0, 2.0);
        let embeds = surface(TAB, RectF::new(0.0, 0.0, 4.0, 4.0));
        let page = frame(vec![canvas(1, place), embeds], vec![], Color::WHITE);
        submit(&mut manager, BROWSER, page);
        // Its own resources have ids that are others in the frame.
        let quads_of_it = vec![
            texture(1, place),
            canvas(1, place),
            canvas(1, place),
            canvas(2, place),
        ];
        let page = frame(quads_of_it, vec![resource(1)], Color::WHITE);
        submit(&mut manager, TAB, page);
        // The image, and which of its pixels.
        let shown = |made: &AggregatedFrame<'_>| -> Vec<(u32, RectF, bool)> {
            let ids: HashSet<_> = made.resources.keys().collect();
            assert_eq!(ids.len(), made.resources.len());
            let presented = quads(made).into_iter().filter_map(|(_, _, material)| {
                let Material::Texture {
                    resource_id,
                    tex_coord_rect,
                    nearest_neighbor,
                } = material
                else {
                    return None;
                };
                let lease = made.images.get(&resource_id)?;
                let lease = lease.downcast_ref::<PromisedImageLease>().unwrap();
                let image = lease.image().unwrap().downcast_ref::<u32>().unwrap();
                Some((*image, tex_coord_rect, nearest_neighbor))
            });
            presented.collect()
        };
        let of_browser = (20, RectF::new(25.0, 100.0, 50.0, 50.0), false);
        let made = aggregator.aggregate(&manager, BROWSER).unwrap();
        assert_eq!(shown(&made), [of_browser], "nobody knows whose the tab is");
        let seen = |aggregator: &SurfaceAggregator| {
            let mut seen: Vec<_> = aggregator.presented().collect();
            seen.sort_unstable_by_key(|presenter| format!("{presenter:?}"));
            seen
        };
        assert_eq!(seen(&aggregator), [(other, of_webgl(1))]);

        manager.processes.insert(TAB, one);
        let made = aggregator.aggregate(&manager, BROWSER).unwrap();
        let of_tab = (10, RectF::new(2.0, 2.0, 4.0, 1.0), false);
        assert_eq!(shown(&made), [of_browser, of_tab, of_tab]);
        // The tile, and each picture once.
        assert_eq!((made.resources.len(), made.images.len()), (3, 2));
        let all = [(one, of_webgl(1)), (one, of_webgl(2)), (other, of_webgl(1))];
        assert_eq!(seen(&aggregator), all);
        // Of a frame, all is as of when it was looked at.
        present(one, 1, 11, Size::new(8, 4));
        let made = aggregator.aggregate(&manager, BROWSER).unwrap();
        assert_eq!(shown(&made), [of_browser, of_tab, of_tab]);
        look(&mut manager, &mut aggregator);
        let made = aggregator.aggregate(&manager, BROWSER).unwrap();
        assert_eq!(shown(&made)[1].0, 11);
        present(one, 2, 12, Size::new(4, 4));
        look(&mut manager, &mut aggregator);
        let made = aggregator.aggregate(&manager, BROWSER).unwrap();
        let without_a_blend = (12, RectF::new(1.0, 2.0, 2.0, 1.0), true);
        assert_eq!(shown(&made)[3], without_a_blend);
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
            if let Material::Surface { surface_range, .. } = &mut quad.material {
                surface_range.start = Some(SurfaceId {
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
                    // Sampled bilinearly (a turned layer's tile).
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
            backdrop_filters: Vec::new(),
            backdrop_filter_bounds: None,
            backdrop_mask: None,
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
        if let Material::Surface { surface_range, .. } = &mut quad.material {
            surface_range.start = Some(SurfaceId {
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
                surface_range: SurfaceRange::single(SurfaceId {
                    frame_sink_id: TAB,
                    local_surface_id: LocalSurfaceId {
                        parent_sequence_number: 1,
                        child_sequence_number: 0,
                        embed_token: token,
                    },
                }),
                default_background_color: Color::WHITE,
            },
        };
        submit(
            &mut manager,
            BROWSER,
            frame(vec![embed_with(token_a)], vec![], Color::WHITE),
        );
        assert!(
            !manager
                .submit(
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
                )
                .is_empty()
        );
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
        assert!(
            !manager
                .submit(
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
                )
                .is_empty()
        );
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

    fn lsid(parent_seq: u32, tok: u8) -> LocalSurfaceId {
        LocalSurfaceId {
            parent_sequence_number: parent_seq,
            child_sequence_number: 0,
            embed_token: EmbedToken([tok; 16]),
        }
    }

    fn sid(sink: FrameSinkId, parent_seq: u32, tok: u8) -> SurfaceId {
        SurfaceId {
            frame_sink_id: sink,
            local_surface_id: lsid(parent_seq, tok),
        }
    }

    fn sized_frame(
        size: (f32, f32),
        quads: Vec<DrawQuad>,
        resources: Vec<TransferableResource>,
        background: Color,
        gutter_color: Color,
    ) -> CompositorFrame {
        let rect = RectF::new(0.0, 0.0, size.0, size.1);
        CompositorFrame {
            metadata: CompositorFrameMetadata {
                device_scale_factor: 1.0,
                frame_token: 1,
                root_background_color: background,
                gutter_color,
                ..Default::default()
            },
            resource_list: resources,
            render_pass_list: vec![CompositorRenderPass {
                filters: Vec::new(),
                backdrop_filters: Vec::new(),
                backdrop_filter_bounds: None,
                backdrop_mask: None,
                id: RenderPassId(1),
                output_rect: rect,
                damage_rect: rect,
                shared_quad_state_list: vec![SharedQuadState::default()],
                quad_list: quads,
            }],
            hit_test: None,
        }
    }

    #[test]
    fn multi_version_retention_cap_child_ahead_of_parent_and_token_switch_eviction() {
        let mut manager = manager_with_tab();
        let make = |r: u8, token: u64| {
            let mut f = frame(vec![], vec![], Color::rgb(r, 0, 0));
            f.metadata.frame_token = token;
            f
        };

        // Submit 4 versions under token 0x11: all MAX_ACTIVE_SURFACES_PER_SINK = 4 retained.
        for seq in 1..=4_u32 {
            let act = manager.submit(
                TAB,
                lsid(seq, 0x11),
                make((seq * 10) as u8, u64::from(seq)),
                HashMap::new(),
            );
            assert_eq!(act.len(), 1);
            assert_eq!(act[0].local_surface_id, lsid(seq, 0x11));
        }
        // Child ahead of parent: parent still targeting seq=1 resolves seq=1 exactly.
        let (_, s1) = manager
            .resolve_surface_range_excluding(BROWSER, SurfaceRange::single(sid(TAB, 1, 0x11)), &[])
            .expect("seq=1 retained");
        assert_eq!(
            s1.frame().metadata.root_background_color,
            Color::rgb(10, 0, 0)
        );

        // Same-LSID in-place update replaces seq=4 without evicting seq=1.
        let act = manager.submit(TAB, lsid(4, 0x11), make(44, 44), HashMap::new());
        assert_eq!(act.len(), 1);
        assert!(
            manager
                .resolve_surface_range_excluding(
                    BROWSER,
                    SurfaceRange::single(sid(TAB, 1, 0x11)),
                    &[]
                )
                .is_some(),
            "in-place update must not evict oldest"
        );
        let (_, s4) = manager
            .resolve_surface_range_excluding(BROWSER, SurfaceRange::single(sid(TAB, 4, 0x11)), &[])
            .unwrap();
        assert_eq!(
            s4.frame().metadata.root_background_color,
            Color::rgb(44, 0, 0)
        );

        // Strictly older LSID is rejected silently and does not mutate existing seq=3.
        let rejected = manager.submit(TAB, lsid(3, 0x11), make(99, 99), HashMap::new());
        assert!(rejected.is_empty());
        let (_, s3) = manager
            .resolve_surface_range_excluding(BROWSER, SurfaceRange::single(sid(TAB, 3, 0x11)), &[])
            .unwrap();
        assert_eq!(
            s3.frame().metadata.root_background_color,
            Color::rgb(30, 0, 0)
        );

        // 5th distinct version evicts oldest (seq=1), keeping seq=2..=5.
        manager.submit(TAB, lsid(5, 0x11), make(50, 5), HashMap::new());
        assert!(
            manager
                .resolve_surface_range_excluding(
                    BROWSER,
                    SurfaceRange::single(sid(TAB, 1, 0x11)),
                    &[]
                )
                .is_none(),
            "seq=1 evicted past retention cap"
        );
        for seq in 2..=5_u32 {
            assert!(
                manager
                    .resolve_surface_range_excluding(
                        BROWSER,
                        SurfaceRange::single(sid(TAB, seq, 0x11)),
                        &[]
                    )
                    .is_some()
            );
        }

        // Switching EmbedToken immediately clears all active versions of the old token.
        manager.submit(TAB, lsid(1, 0x22), make(200, 6), HashMap::new());
        for seq in 2..=5_u32 {
            assert!(
                manager
                    .resolve_surface_range_excluding(
                        BROWSER,
                        SurfaceRange::single(sid(TAB, seq, 0x11)),
                        &[]
                    )
                    .is_none(),
                "old token active versions cleared on token switch"
            );
        }
        let (_, fresh) = manager
            .resolve_surface_range_excluding(BROWSER, SurfaceRange::single(sid(TAB, 1, 0x22)), &[])
            .unwrap();
        assert_eq!(
            fresh.frame().metadata.root_background_color,
            Color::rgb(200, 0, 0)
        );

        // Stale rejection also compares against pending LSID (not just active).
        let mut pending_browser = make(1, 10);
        pending_browser.metadata.activation_dependencies = vec![sid(TAB, 9, 0x22)];
        pending_browser.metadata.deadline_in_frames = 4;
        assert!(
            manager
                .submit(BROWSER, lsid(2, 0x01), pending_browser, HashMap::new())
                .is_empty()
        );
        assert!(
            manager
                .submit(BROWSER, lsid(1, 0x01), make(2, 11), HashMap::new())
                .is_empty()
        );
        assert!(manager.latest(BROWSER).is_none());
    }

    #[test]
    fn surface_range_exact_same_allocation_and_cross_allocation_resolution() {
        const OLD: FrameSinkId = FrameSinkId {
            client_id: 2,
            sink_id: 2,
        };
        const UNAUTH: FrameSinkId = FrameSinkId {
            client_id: 9,
            sink_id: 1,
        };
        let mut manager = manager_with_tab();
        manager.register_hierarchy(BROWSER, OLD);

        let submit_color = |manager: &mut SurfaceManager, sink, seq, tok, r| {
            manager.submit(
                sink,
                lsid(seq, tok),
                frame(vec![], vec![], Color::rgb(r, 0, 0)),
                HashMap::new(),
            );
        };
        submit_color(&mut manager, OLD, 1, 0xaa, 100);
        submit_color(&mut manager, UNAUTH, 1, 0xbb, 111);
        submit_color(&mut manager, TAB, 1, 0x11, 10);
        submit_color(&mut manager, TAB, 3, 0x11, 30);

        // 1. start == None: exact match only (never falls back to seq=1 or picks seq=3).
        assert!(
            manager
                .resolve_surface_range_excluding(
                    BROWSER,
                    SurfaceRange::single(sid(TAB, 2, 0x11)),
                    &[]
                )
                .is_none()
        );
        let (_, exact) = manager
            .resolve_surface_range_excluding(BROWSER, SurfaceRange::single(sid(TAB, 3, 0x11)), &[])
            .unwrap();
        assert_eq!(exact.local_surface_id(), lsid(3, 0x11));

        // 2. Same-allocation range [start, end]: newest with start <= lsid <= end.
        let (_, capped) = manager
            .resolve_surface_range_excluding(
                BROWSER,
                SurfaceRange::new(Some(sid(TAB, 1, 0x11)), sid(TAB, 2, 0x11)),
                &[],
            )
            .unwrap();
        assert_eq!(capped.local_surface_id(), lsid(1, 0x11));
        assert!(
            manager
                .resolve_surface_range_excluding(
                    BROWSER,
                    SurfaceRange::new(Some(sid(TAB, 2, 0x11)), sid(TAB, 2, 0x11)),
                    &[],
                )
                .is_none(),
            "seq=1 is strictly below start=2"
        );
        let (_, newest_in_range) = manager
            .resolve_surface_range_excluding(
                BROWSER,
                SurfaceRange::new(Some(sid(TAB, 1, 0x11)), sid(TAB, 4, 0x11)),
                &[],
            )
            .unwrap();
        assert_eq!(newest_in_range.local_surface_id(), lsid(3, 0x11));

        // 3. Cross-allocation range: falls back to OLD until TAB activates under tok=0x22.
        let (sink_hit, surf) = manager
            .resolve_surface_range_excluding(
                BROWSER,
                SurfaceRange::new(Some(sid(OLD, 1, 0xaa)), sid(TAB, 1, 0x22)),
                &[],
            )
            .unwrap();
        assert_eq!(sink_hit, OLD);
        assert_eq!(surf.local_surface_id(), lsid(1, 0xaa));

        // Unauthorized fallback is ignored.
        assert!(
            manager
                .resolve_surface_range_excluding(
                    BROWSER,
                    SurfaceRange::new(Some(sid(UNAUTH, 1, 0xbb)), sid(TAB, 1, 0x22)),
                    &[],
                )
                .is_none()
        );

        // Once TAB activates tok=0x22 seq=1 & seq=3:
        // end=seq 2 resolves TAB seq=1 (preferring end's <= end over OLD),
        // while end=seq 0 has no <= 0 on TAB and still falls back to OLD.
        submit_color(&mut manager, TAB, 1, 0x22, 21);
        submit_color(&mut manager, TAB, 3, 0x22, 23);
        let (sink_hit, surf) = manager
            .resolve_surface_range_excluding(
                BROWSER,
                SurfaceRange::new(Some(sid(OLD, 1, 0xaa)), sid(TAB, 2, 0x22)),
                &[],
            )
            .unwrap();
        assert_eq!(sink_hit, TAB);
        assert_eq!(surf.local_surface_id(), lsid(1, 0x22));
        let (sink_hit, _) = manager
            .resolve_surface_range_excluding(
                BROWSER,
                SurfaceRange::new(Some(sid(OLD, 1, 0xaa)), sid(TAB, 0, 0x22)),
                &[],
            )
            .unwrap();
        assert_eq!(sink_hit, OLD);

        // Excluding TAB forces fallback to OLD (cycle protection).
        let (sink_hit, _) = manager
            .resolve_surface_range_excluding(
                BROWSER,
                SurfaceRange::new(Some(sid(OLD, 1, 0xaa)), sid(TAB, 3, 0x22)),
                &[TAB],
            )
            .unwrap();
        assert_eq!(sink_hit, OLD);
    }

    /// A picture of WebGL's that `TAB` was promised, and its image as the frames have it.
    fn promised(images: &WebGlImages, number: u64) -> (Promise, SharedImageHandle) {
        let process = protocol::viz::ChildProcessId(1);
        let picture = protocol::webgl::WebGlPictureId {
            context: protocol::webgl::WebGlContextId(1),
            number,
        };
        let promise = images.promise(process, picture).unwrap();
        let image = images.take(process, picture).unwrap();
        let lease = PromisedImageLease::new(image, Arc::new(drop));
        (promise, Arc::new(lease))
    }

    /// `TAB`'s frame `token`, which draws `image`, if given, and waits `deadline` frames for
    /// `BROWSER`'s surfaces `deps`.
    fn submit_drawing(
        manager: &mut SurfaceManager,
        token: u64,
        image: Option<&SharedImageHandle>,
        deps: Vec<SurfaceId>,
        deadline: u32,
    ) -> Vec<u64> {
        let mut frame = frame(vec![], vec![resource(1)], Color::WHITE);
        frame.metadata.frame_token = token;
        frame.metadata.activation_dependencies = deps;
        frame.metadata.deadline_in_frames = deadline;
        let images = image.map(|image| (ResourceId(1), Arc::clone(image)));
        let activated = manager.submit(TAB, lsid(1, 0x11), frame, images.into_iter().collect());
        tokens(&activated)
    }

    fn tokens(activated: &[ActivatedSurface]) -> Vec<u64> {
        activated
            .iter()
            .map(|surface| surface.frame_token)
            .collect()
    }

    /// However long that takes, and till then the one before is what is shown.
    #[test]
    fn a_frame_waits_for_the_images_it_draws() {
        let mut manager = manager_with_tab();
        let images = WebGlImages::default();
        let (promise, image) = promised(&images, 1);
        assert_eq!(submit_drawing(&mut manager, 1, None, vec![], 0), [1]);
        assert!(submit_drawing(&mut manager, 2, Some(&image), vec![], 0).is_empty());
        assert!(manager.awaits_images(TAB) && !manager.awaits_images(BROWSER));
        assert!(!manager.has_pending_surfaces(), "no deadline is to pass");
        for _ in 0..100 {
            assert!(manager.tick_deadlines().is_empty());
        }
        assert!(manager.images_settled().is_empty(), "another's was");
        assert_eq!(manager.latest(TAB).unwrap().metadata.frame_token, 1);
        promise.keep(Some(Arc::new(())));
        assert!(!manager.awaits_images(TAB));
        assert_eq!(tokens(&manager.images_settled()), [2]);
        assert_eq!(manager.latest(TAB).unwrap().metadata.frame_token, 2);
        assert!(manager.images_settled().is_empty(), "once");
        // Once it is there, no frame waits for it.
        assert_eq!(
            submit_drawing(&mut manager, 3, Some(&image), vec![], 0),
            [3]
        );

        // Nor for one that won't be.
        let (promise, image) = promised(&images, 2);
        assert!(submit_drawing(&mut manager, 4, Some(&image), vec![], 0).is_empty());
        drop(promise);
        assert_eq!(tokens(&manager.images_settled()), [4]);

        // A newer takes its place, and waits or doesn't as it is itself.
        let (_first, image) = promised(&images, 3);
        let (second, other) = promised(&images, 4);
        assert!(submit_drawing(&mut manager, 5, Some(&image), vec![], 0).is_empty());
        assert!(submit_drawing(&mut manager, 6, Some(&other), vec![], 0).is_empty());
        second.keep(None);
        assert_eq!(tokens(&manager.images_settled()), [6]);
        assert!(submit_drawing(&mut manager, 7, Some(&image), vec![], 0).is_empty());
        assert_eq!(submit_drawing(&mut manager, 8, None, vec![], 0), [8]);
        assert!(!manager.awaits_images(TAB));
    }

    /// One that waits for both is there once it has both, whichever comes first, or once it
    /// waits no longer for the other surface.
    #[test]
    fn a_frame_waits_for_images_and_surfaces() {
        const CHILD: FrameSinkId = FrameSinkId {
            client_id: 3,
            sink_id: 1,
        };
        let mut manager = manager_with_tab();
        manager.register_hierarchy(TAB, CHILD);
        let images = WebGlImages::default();
        let mut numbers = 0..;
        let mut next = || {
            let number = numbers.next().unwrap();
            let (promise, image) = promised(&images, number);
            let dep = sid(CHILD, u32::try_from(number).unwrap() + 1, 0x22);
            (promise, image, dep)
        };
        let child = |manager: &mut SurfaceManager, dep: SurfaceId| {
            let frame = frame(vec![], vec![], Color::WHITE);
            let surface = dep.local_surface_id;
            let activated = manager.submit(CHILD, surface, frame, HashMap::new());
            activated
                .iter()
                .map(|surface| surface.sink)
                .collect::<Vec<_>>()
        };
        let (promise, image, dep) = next();
        assert!(submit_drawing(&mut manager, 1, Some(&image), vec![dep], 4).is_empty());
        assert!(manager.awaits_images(TAB) && manager.has_pending_surfaces());
        assert_eq!(child(&mut manager, dep), [CHILD]);
        assert!(manager.awaits_images(TAB) && !manager.has_pending_surfaces());
        promise.keep(None);
        assert_eq!(tokens(&manager.images_settled()), [1]);

        let (promise, image, dep) = next();
        assert!(submit_drawing(&mut manager, 2, Some(&image), vec![dep], 4).is_empty());
        promise.keep(None);
        assert!(manager.images_settled().is_empty());
        assert!(!manager.awaits_images(TAB) && manager.has_pending_surfaces());
        assert_eq!(child(&mut manager, dep), [CHILD, TAB]);

        // The surface comes too late.
        let (promise, image, dep) = next();
        assert!(submit_drawing(&mut manager, 3, Some(&image), vec![dep], 2).is_empty());
        assert!(manager.tick_deadlines().is_empty());
        assert!(manager.has_pending_surfaces());
        assert!(manager.tick_deadlines().is_empty());
        assert!(!manager.has_pending_surfaces());
        // The next doesn't begin to wait for it again.
        assert_eq!(submit_drawing(&mut manager, 4, None, vec![dep], 2), [4]);
        drop(promise);

        // One that waited for an image alone had no deadline, which the next would keep to.
        let (_promise, image, dep) = next();
        assert!(submit_drawing(&mut manager, 5, Some(&image), vec![], 0).is_empty());
        assert!(submit_drawing(&mut manager, 6, None, vec![dep], 2).is_empty());
        assert!(manager.tick_deadlines().is_empty());
        assert_eq!(tokens(&manager.tick_deadlines()), [6]);

        // Whoever was to have the surface goes.
        type Goes = fn(&mut SurfaceManager);
        let goes: [Goes; 2] = [
            |manager| drop(manager.unregister_hierarchy(TAB, CHILD)),
            |manager| drop(manager.remove(CHILD)),
        ];
        for goes in goes {
            manager.register_hierarchy(TAB, CHILD);
            let (promise, image, dep) = next();
            assert!(submit_drawing(&mut manager, 7, Some(&image), vec![dep], 4).is_empty());
            goes(&mut manager);
            assert!(manager.awaits_images(TAB) && !manager.has_pending_surfaces());
            promise.keep(None);
            assert_eq!(tokens(&manager.images_settled()), [7]);
        }
    }

    #[test]
    fn activation_dependencies_cascade_deadline_inheritance_and_early_unblock() {
        const CHILD: FrameSinkId = FrameSinkId {
            client_id: 3,
            sink_id: 1,
        };
        let mut manager = manager_with_tab();
        manager.register_hierarchy(TAB, CHILD);

        let dep_frame = |token: u64, deps: Vec<SurfaceId>, deadline: u32| {
            let mut f = frame(vec![], vec![], Color::WHITE);
            f.metadata.frame_token = token;
            f.metadata.activation_dependencies = deps;
            f.metadata.deadline_in_frames = deadline;
            f
        };

        // 1. 3-level cascade: BROWSER -> TAB -> CHILD activates all three in one submit.
        assert!(
            manager
                .submit(
                    BROWSER,
                    lsid(1, 0x01),
                    dep_frame(10, vec![sid(TAB, 1, 0x11)], 4),
                    HashMap::new()
                )
                .is_empty()
        );
        assert!(
            manager
                .submit(
                    TAB,
                    lsid(1, 0x11),
                    dep_frame(20, vec![sid(CHILD, 1, 0x22)], 4),
                    HashMap::new()
                )
                .is_empty()
        );
        assert!(manager.has_pending_surfaces());
        let activated = manager.submit(
            CHILD,
            lsid(1, 0x22),
            dep_frame(30, vec![], 0),
            HashMap::new(),
        );
        let tokens: Vec<(FrameSinkId, u64)> =
            activated.iter().map(|a| (a.sink, a.frame_token)).collect();
        assert_eq!(tokens, vec![(CHILD, 30), (TAB, 20), (BROWSER, 10)]);
        assert!(!manager.has_pending_surfaces());

        // 2. Continuous drag deadline inheritance within same EmbedToken.
        assert!(
            manager
                .submit(
                    TAB,
                    lsid(2, 0x11),
                    dep_frame(21, vec![sid(CHILD, 2, 0x22)], 4),
                    HashMap::new()
                )
                .is_empty()
        );
        assert!(manager.tick_deadlines().is_empty()); // remaining: 3
        assert!(manager.tick_deadlines().is_empty()); // remaining: 2
        // Newer same-token pending inherits min(old=2, new=4) = 2 instead of resetting to 4.
        assert!(
            manager
                .submit(
                    TAB,
                    lsid(3, 0x11),
                    dep_frame(22, vec![sid(CHILD, 3, 0x22)], 4),
                    HashMap::new()
                )
                .is_empty()
        );
        assert!(manager.tick_deadlines().is_empty()); // remaining: 1
        let expired = manager.tick_deadlines(); // remaining: 0 -> forced activation
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].frame_token, 22);
        assert_eq!(manager.latest(TAB).unwrap().metadata.frame_token, 22);

        // Smaller new deadline tightens existing remaining_frames.
        assert!(
            manager
                .submit(
                    TAB,
                    lsid(4, 0x11),
                    dep_frame(23, vec![sid(CHILD, 4, 0x22)], 4),
                    HashMap::new()
                )
                .is_empty()
        );
        assert!(
            manager
                .submit(
                    TAB,
                    lsid(5, 0x11),
                    dep_frame(24, vec![sid(CHILD, 5, 0x22)], 1),
                    HashMap::new()
                )
                .is_empty()
        );
        let expired = manager.tick_deadlines();
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].frame_token, 24);

        // Fresh EmbedToken gets a fresh deadline rather than inheriting old token's remaining=1.
        assert!(
            manager
                .submit(
                    TAB,
                    lsid(6, 0x11),
                    dep_frame(25, vec![sid(CHILD, 6, 0x22)], 1),
                    HashMap::new()
                )
                .is_empty()
        );
        assert!(
            manager
                .submit(
                    TAB,
                    lsid(1, 0x33),
                    dep_frame(26, vec![sid(CHILD, 7, 0x22)], 3),
                    HashMap::new()
                )
                .is_empty()
        );
        assert!(manager.tick_deadlines().is_empty()); // remaining: 2
        assert!(manager.tick_deadlines().is_empty()); // remaining: 1
        assert_eq!(manager.tick_deadlines()[0].frame_token, 26);

        // deadline == 0 activates immediately and discards any pending frame.
        assert!(
            manager
                .submit(
                    TAB,
                    lsid(2, 0x33),
                    dep_frame(27, vec![sid(CHILD, 8, 0x22)], 4),
                    HashMap::new()
                )
                .is_empty()
        );
        let immediate = manager.submit(
            TAB,
            lsid(3, 0x33),
            dep_frame(28, vec![sid(CHILD, 9, 0x22)], 0),
            HashMap::new(),
        );
        assert_eq!(immediate.len(), 1);
        assert_eq!(immediate[0].frame_token, 28);
        assert!(!manager.has_pending_surfaces());

        // 3. Self/unauthorized dependencies are ignored and activate immediately.
        let unauth_sink = FrameSinkId {
            client_id: 99,
            sink_id: 1,
        };
        let immediate = manager.submit(
            TAB,
            lsid(4, 0x33),
            dep_frame(29, vec![sid(TAB, 99, 0x33), sid(unauth_sink, 1, 0xaa)], 4),
            HashMap::new(),
        );
        assert_eq!(immediate.len(), 1);
        assert_eq!(immediate[0].frame_token, 29);

        // 4. Early unblock on unregister_hierarchy and remove.
        assert!(
            manager
                .submit(
                    BROWSER,
                    lsid(2, 0x01),
                    dep_frame(11, vec![sid(TAB, 99, 0x33)], 4),
                    HashMap::new()
                )
                .is_empty()
        );
        let (removed, activated) = manager.unregister_hierarchy(BROWSER, TAB);
        assert!(removed);
        assert_eq!(activated.len(), 1);
        assert_eq!(activated[0].frame_token, 11);
        manager.register_hierarchy(BROWSER, TAB);

        assert!(
            manager
                .submit(
                    TAB,
                    lsid(5, 0x33),
                    dep_frame(31, vec![sid(CHILD, 99, 0x22)], 4),
                    HashMap::new()
                )
                .is_empty()
        );
        let activated = manager.remove(CHILD);
        assert_eq!(activated.len(), 1);
        assert_eq!(activated[0].frame_token, 31);

        // 5. In-flight old-token frame must NOT falsely unblock a parent waiting on a new token,
        // while switching away from the old token DOES unblock a waiter on that old token.
        manager.register_hierarchy(TAB, CHILD);
        manager.register_hierarchy(BROWSER, CHILD);
        manager.submit(
            CHILD,
            lsid(1, 0x44),
            dep_frame(40, vec![], 0),
            HashMap::new(),
        );
        // TAB awaits CHILD's future token 0x55; BROWSER awaits CHILD's current token 0x44 seq=5.
        assert!(
            manager
                .submit(
                    TAB,
                    lsid(6, 0x33),
                    dep_frame(32, vec![sid(CHILD, 1, 0x55)], 4),
                    HashMap::new()
                )
                .is_empty()
        );
        assert!(
            manager
                .submit(
                    BROWSER,
                    lsid(3, 0x01),
                    dep_frame(12, vec![sid(CHILD, 5, 0x44)], 4),
                    HashMap::new()
                )
                .is_empty()
        );
        // An in-flight frame for CHILD's old token 0x44 seq=2 arrives: neither waiter unblocks!
        let act = manager.submit(
            CHILD,
            lsid(2, 0x44),
            dep_frame(41, vec![], 0),
            HashMap::new(),
        );
        assert_eq!(act.len(), 1);
        assert_eq!(act[0].sink, CHILD);
        assert!(manager.has_pending_surfaces());
        // Now CHILD switches to token 0x55 seq=1: TAB is satisfied AND BROWSER's superseded
        // token 0x44 dependency is dropped.
        let act = manager.submit(
            CHILD,
            lsid(1, 0x55),
            dep_frame(42, vec![], 0),
            HashMap::new(),
        );
        let sinks: HashSet<FrameSinkId> = act.iter().map(|a| a.sink).collect();
        assert_eq!(sinks, HashSet::from([CHILD, TAB, BROWSER]));
        assert!(!manager.has_pending_surfaces());
    }

    #[test]
    fn emit_gutter_quads_merged_offscreen_transparent_and_shrink() {
        let dark = Color::rgb(30, 30, 30);
        let semi_blue = Color::rgba(0, 0, 255, 128);
        let mut manager = manager_with_tab();
        let mut aggregator = SurfaceAggregator::default();

        // 1. Dark main frame grown from 4x4 to 10x8 at offset (10, 20):
        // cover (WHITE) + non-overlapping right & bottom strips (DARK).
        submit(
            &mut manager,
            BROWSER,
            sized_frame(
                (30.0, 30.0),
                vec![surface(TAB, RectF::new(10.0, 20.0, 10.0, 8.0))],
                vec![],
                Color::WHITE,
                Color::WHITE,
            ),
        );
        submit(
            &mut manager,
            TAB,
            sized_frame(
                (4.0, 4.0),
                vec![solid(RED, RectF::new(0.0, 0.0, 2.0, 2.0))],
                vec![],
                Color::WHITE,
                dark,
            ),
        );
        let agg = aggregator.aggregate(&manager, BROWSER).unwrap();
        let q: Vec<(RectF, Material)> = quads(&agg).into_iter().map(|(r, _, m)| (r, m)).collect();
        assert_eq!(
            q,
            vec![
                (
                    RectF::new(10.0, 20.0, 2.0, 2.0),
                    Material::SolidColor { color: RED }
                ),
                (
                    RectF::new(10.0, 20.0, 4.0, 4.0),
                    Material::SolidColor {
                        color: Color::WHITE
                    }
                ),
                (
                    RectF::new(14.0, 20.0, 6.0, 4.0),
                    Material::SolidColor { color: dark }
                ),
                (
                    RectF::new(10.0, 24.0, 10.0, 4.0),
                    Material::SolidColor { color: dark }
                ),
            ]
        );
        assert!(
            q[2].0.intersect(&q[3].0).is_empty(),
            "gutter strips never overlap"
        );

        // 2. Semi-transparent OOPIF grown from 4x4 to 10x8:
        // zero backdrop inside child_rect (no double-blending), only right + bottom gutters.
        submit(
            &mut manager,
            BROWSER,
            sized_frame(
                (20.0, 20.0),
                vec![surface(TAB, RectF::new(0.0, 0.0, 10.0, 8.0))],
                vec![],
                Color::WHITE,
                Color::WHITE,
            ),
        );
        submit(
            &mut manager,
            TAB,
            sized_frame(
                (4.0, 4.0),
                vec![solid(semi_blue, RectF::new(0.0, 0.0, 4.0, 4.0))],
                vec![],
                Color::TRANSPARENT,
                semi_blue,
            ),
        );
        let agg = aggregator.aggregate(&manager, BROWSER).unwrap();
        let q: Vec<(RectF, Material)> = quads(&agg).into_iter().map(|(r, _, m)| (r, m)).collect();
        assert_eq!(
            q,
            vec![
                (
                    RectF::new(0.0, 0.0, 4.0, 4.0),
                    Material::SolidColor { color: semi_blue }
                ),
                (
                    RectF::new(4.0, 0.0, 6.0, 4.0),
                    Material::SolidColor { color: semi_blue }
                ),
                (
                    RectF::new(0.0, 4.0, 10.0, 4.0),
                    Material::SolidColor { color: semi_blue }
                ),
            ]
        );

        // 3. Fully transparent OOPIF: no cover, no gutter.
        submit(
            &mut manager,
            TAB,
            sized_frame(
                (4.0, 4.0),
                vec![],
                vec![],
                Color::TRANSPARENT,
                Color::TRANSPARENT,
            ),
        );
        let agg = aggregator.aggregate(&manager, BROWSER).unwrap();
        assert!(quads(&agg).is_empty());

        // 4. Shrunk embedding (4x4 inside 8x8 child): cover only, zero gutter.
        submit(
            &mut manager,
            BROWSER,
            sized_frame(
                (20.0, 20.0),
                vec![surface(TAB, RectF::new(0.0, 0.0, 4.0, 4.0))],
                vec![],
                Color::WHITE,
                Color::WHITE,
            ),
        );
        submit(
            &mut manager,
            TAB,
            sized_frame((8.0, 8.0), vec![], vec![], Color::WHITE, dark),
        );
        let agg = aggregator.aggregate(&manager, BROWSER).unwrap();
        let q: Vec<(RectF, Material)> = quads(&agg).into_iter().map(|(r, _, m)| (r, m)).collect();
        assert_eq!(
            q,
            vec![(
                RectF::new(0.0, 0.0, 4.0, 4.0),
                Material::SolidColor {
                    color: Color::WHITE
                }
            )]
        );

        // 5. Wider-and-shorter embedding (10x2 over 4x4 child): cover + right strip of height 2, no bottom strip.
        submit(
            &mut manager,
            BROWSER,
            sized_frame(
                (20.0, 20.0),
                vec![surface(TAB, RectF::new(0.0, 0.0, 10.0, 2.0))],
                vec![],
                Color::WHITE,
                Color::WHITE,
            ),
        );
        submit(
            &mut manager,
            TAB,
            sized_frame((4.0, 4.0), vec![], vec![], Color::WHITE, dark),
        );
        let agg = aggregator.aggregate(&manager, BROWSER).unwrap();
        let q: Vec<(RectF, Material)> = quads(&agg).into_iter().map(|(r, _, m)| (r, m)).collect();
        assert_eq!(
            q,
            vec![
                (
                    RectF::new(0.0, 0.0, 4.0, 2.0),
                    Material::SolidColor {
                        color: Color::WHITE
                    }
                ),
                (
                    RectF::new(4.0, 0.0, 6.0, 2.0),
                    Material::SolidColor { color: dark }
                ),
            ]
        );

        // 6. Offscreen surface_pass path (opacity < 1): emits cover + right + bottom inside offscreen pass.
        let mut faded = sized_frame(
            (20.0, 20.0),
            vec![surface(TAB, RectF::new(0.0, 0.0, 10.0, 8.0))],
            vec![],
            Color::WHITE,
            Color::WHITE,
        );
        faded.render_pass_list[0].shared_quad_state_list[0].opacity = 0.5;
        submit(&mut manager, BROWSER, faded);
        let agg = aggregator.aggregate(&manager, BROWSER).unwrap();
        assert_eq!(agg.render_pass_list.len(), 2);
        let offscreen = &agg.render_pass_list[0];
        assert_eq!(offscreen.output_rect, RectF::new(0.0, 0.0, 10.0, 8.0));
        let off_quads: Vec<(RectF, Material)> = offscreen
            .quad_list
            .iter()
            .map(|quad| (quad.rect, quad.material))
            .collect();
        assert_eq!(
            off_quads,
            vec![
                (
                    RectF::new(0.0, 0.0, 4.0, 4.0),
                    Material::SolidColor {
                        color: Color::WHITE
                    }
                ),
                (
                    RectF::new(4.0, 0.0, 6.0, 4.0),
                    Material::SolidColor { color: dark }
                ),
                (
                    RectF::new(0.0, 4.0, 10.0, 4.0),
                    Material::SolidColor { color: dark }
                ),
            ]
        );
    }

    #[test]
    fn surface_id_keying_isolates_resources_and_passes_across_versions() {
        use protocol::viz::{Mailbox, SharedImage};
        use std::sync::Arc;

        let mut manager = manager_with_tab();
        let small = RectF::new(0.0, 0.0, 2.0, 2.0);
        let tab_version = |color: Color, mailbox: u64| {
            let mut f = frame(
                vec![draws(5, small), texture(1, RectF::new(0.0, 0.0, 4.0, 4.0))],
                vec![TransferableResource {
                    id: ResourceId(1),
                    size: Size::new(4, 4),
                    format: ResourceFormat::Rgba8Premul,
                    shared_image: SharedImage::from_mailbox(protocol::viz::Mailbox(mailbox)),
                }],
                color,
            );
            f.render_pass_list
                .insert(0, render_pass(5, small, vec![solid(color, small)]));
            f
        };
        let mut img_v1 = HashMap::new();
        img_v1.insert(ResourceId(1), Arc::new(101_u32) as SharedImageHandle);
        let mut img_v2 = HashMap::new();
        img_v2.insert(ResourceId(1), Arc::new(202_u32) as SharedImageHandle);
        manager.submit(TAB, lsid(1, 0x11), tab_version(RED, 10), img_v1);
        manager.submit(TAB, lsid(2, 0x11), tab_version(GREEN, 20), img_v2);

        let browser = frame(
            vec![
                DrawQuad {
                    rect: RectF::new(0.0, 0.0, 4.0, 4.0),
                    shared_quad_state: 0,
                    material: Material::Surface {
                        surface_range: SurfaceRange::single(sid(TAB, 1, 0x11)),
                        default_background_color: Color::WHITE,
                    },
                },
                DrawQuad {
                    rect: RectF::new(4.0, 0.0, 4.0, 4.0),
                    shared_quad_state: 0,
                    material: Material::Surface {
                        surface_range: SurfaceRange::single(sid(TAB, 2, 0x11)),
                        default_background_color: Color::WHITE,
                    },
                },
            ],
            vec![],
            Color::WHITE,
        );
        submit(&mut manager, BROWSER, browser);

        let mut aggregator = SurfaceAggregator::default();
        let mut first_tex_ids = None;
        let mut first_pass_ids = None;
        // Aggregate twice to verify both intra-frame isolation and across-frame ID stability.
        for _ in 0..2 {
            let agg = aggregator.aggregate(&manager, BROWSER).unwrap();
            // Two child passes (one per LocalSurfaceId) plus root pass.
            assert_eq!(agg.render_pass_list.len(), 3);
            let pass_v1 = agg.render_pass_list[0].id;
            let pass_v2 = agg.render_pass_list[1].id;
            assert_ne!(pass_v1, pass_v2);
            if let Some((prev_v1, prev_v2)) = first_pass_ids {
                assert_eq!((pass_v1, pass_v2), (prev_v1, prev_v2));
            } else {
                first_pass_ids = Some((pass_v1, pass_v2));
            }

            let root_quads = quads(&agg);
            let tex_ids: Vec<ResourceId> = root_quads
                .iter()
                .filter_map(|(_, _, m)| match *m {
                    Material::Texture { resource_id, .. } => Some(resource_id),
                    _ => None,
                })
                .collect();
            assert_eq!(tex_ids.len(), 2);
            assert_ne!(tex_ids[0], tex_ids[1]);
            if let Some(prev) = &first_tex_ids {
                assert_eq!(&tex_ids, prev);
            } else {
                first_tex_ids = Some(tex_ids.clone());
            }
            assert_eq!(
                agg.resources[&tex_ids[0]].shared_image,
                SharedImage::from_mailbox(Mailbox(10))
            );
            assert_eq!(
                agg.resources[&tex_ids[1]].shared_image,
                SharedImage::from_mailbox(Mailbox(20))
            );
            assert_eq!(*agg.images[&tex_ids[0]].downcast_ref::<u32>().unwrap(), 101);
            assert_eq!(*agg.images[&tex_ids[1]].downcast_ref::<u32>().unwrap(), 202);
        }
    }

    #[test]
    fn expired_dependency_does_not_re_stall_subsequent_frames_until_newer_sequence() {
        const CHILD: FrameSinkId = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let mut manager = SurfaceManager::default();
        manager.register_hierarchy(TAB, CHILD);

        let dep_frame = |token: u64, deps: Vec<SurfaceId>, deadline: u32| {
            let mut f = frame(vec![], vec![], Color::WHITE);
            f.metadata.frame_token = token;
            f.metadata.activation_dependencies = deps;
            f.metadata.deadline_in_frames = deadline;
            f
        };

        // Initial active surfaces for both child and parent.
        assert_eq!(
            manager
                .submit(
                    CHILD,
                    lsid(1, 0x22),
                    dep_frame(1, vec![], 0),
                    HashMap::new()
                )
                .len(),
            1
        );
        assert_eq!(
            manager
                .submit(TAB, lsid(1, 0x11), dep_frame(2, vec![], 0), HashMap::new())
                .len(),
            1
        );

        // Parent waits on hung CHILD(2) for 4 ticks, then force-activates.
        assert!(
            manager
                .submit(
                    TAB,
                    lsid(1, 0x11),
                    dep_frame(3, vec![sid(CHILD, 2, 0x22)], 4),
                    HashMap::new()
                )
                .is_empty()
        );
        for _ in 0..3 {
            assert!(manager.tick_deadlines().is_empty());
        }
        let expired = manager.tick_deadlines();
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].frame_token, 3);

        // Subsequent animated/scrolled parent frames still citing hung CHILD(2)
        // activate immediately in 0 frames instead of re-stalling for 4 ticks.
        let anim = manager.submit(
            TAB,
            lsid(1, 0x11),
            dep_frame(4, vec![sid(CHILD, 2, 0x22)], 4),
            HashMap::new(),
        );
        assert_eq!(anim.len(), 1);
        assert_eq!(anim[0].frame_token, 4);
        assert!(!manager.has_pending_surfaces());

        // A newer resize dependency CHILD(3) is NOT expired and waits 4 ticks.
        assert!(
            manager
                .submit(
                    TAB,
                    lsid(1, 0x11),
                    dep_frame(5, vec![sid(CHILD, 3, 0x22)], 4),
                    HashMap::new()
                )
                .is_empty()
        );
        assert!(manager.has_pending_surfaces());
        let activated = manager.submit(
            CHILD,
            lsid(3, 0x22),
            dep_frame(6, vec![], 0),
            HashMap::new(),
        );
        assert_eq!(activated.len(), 2);
        assert_eq!(activated[0].sink, CHILD);
        assert_eq!(activated[1].sink, TAB);
        assert_eq!(activated[1].frame_token, 5);
    }

    /// Intermediate passes keep `backdrop_filters` and
    /// `backdrop_filter_bounds`; an embedded surface whose root pass draws
    /// such a pass is wrapped in its own intermediate pass so backdrop
    /// readback cannot escape into the embedder.
    #[test]
    fn surface_with_root_backdrop_filter_stays_isolated() {
        let mut manager = manager_with_tab();
        let full = RectF::new(0.0, 0.0, 8.0, 8.0);
        let small = RectF::new(1.0, 1.0, 4.0, 4.0);
        let bounds = RRectF::from_rect(small);
        let blur = vec![FilterOperation::Blur {
            sigma: gfx::Vector2dF::new(3.0, 3.0),
        }];
        submit(
            &mut manager,
            BROWSER,
            frame(vec![surface(TAB, full)], vec![], Color::WHITE),
        );
        let mut child = render_pass(5, small, vec![solid(RED, small)]);
        child.backdrop_filters = blur.clone();
        child.backdrop_filter_bounds = Some(bounds);
        let mut tab = frame(vec![draws(5, small)], vec![], GREEN);
        tab.render_pass_list[0].backdrop_filters = blur.clone();
        tab.render_pass_list.insert(0, child);
        submit(&mut manager, TAB, tab);

        let mut aggregator = SurfaceAggregator::default();
        let aggregated = aggregator.aggregate(&manager, BROWSER).unwrap();
        // Child backdrop pass (0), isolated tab wrapper surface pass (1), root pass (2).
        assert_eq!(aggregated.render_pass_list.len(), 3);
        let backdrop_pass = &aggregated.render_pass_list[0];
        assert_eq!(backdrop_pass.backdrop_filters, blur);
        assert_eq!(backdrop_pass.backdrop_filter_bounds, Some(bounds));
        let wrapper_pass = &aggregated.render_pass_list[1];
        assert!(wrapper_pass.backdrop_filters.is_empty());
        assert_eq!(wrapper_pass.backdrop_filter_bounds, None);
        let root_pass = &aggregated.render_pass_list[2];
        assert!(root_pass.backdrop_filters.is_empty());
        assert_eq!(pass_drawn(root_pass.quad_list[0].material), wrapper_pass.id);
    }

    /// An embedded surface whose backdrop filter already lives inside a
    /// non-root intermediate pass is already isolated from the embedder and
    /// still merges its root pass normally.
    #[test]
    fn surface_with_nested_backdrop_filter_still_merges() {
        let mut manager = manager_with_tab();
        let full = RectF::new(0.0, 0.0, 8.0, 8.0);
        let small = RectF::new(1.0, 1.0, 4.0, 4.0);
        submit(
            &mut manager,
            BROWSER,
            frame(vec![surface(TAB, full)], vec![], Color::WHITE),
        );
        let mut inner = render_pass(5, small, vec![]);
        inner.backdrop_filters = vec![FilterOperation::Blur {
            sigma: gfx::Vector2dF::new(2.0, 2.0),
        }];
        inner.backdrop_filter_bounds = Some(RRectF::from_rect(small));
        let outer = render_pass(6, full, vec![draws(5, small)]);
        let mut tab = frame(vec![draws(6, full)], vec![], GREEN);
        tab.render_pass_list.insert(0, inner);
        tab.render_pass_list.insert(1, outer);
        submit(&mut manager, TAB, tab);

        let mut aggregator = SurfaceAggregator::default();
        let aggregated = aggregator.aggregate(&manager, BROWSER).unwrap();
        // Inner backdrop pass (0), enclosing outer pass (1), merged root pass (2).
        assert_eq!(aggregated.render_pass_list.len(), 3);
        assert_eq!(
            pass_drawn(aggregated.render_pass_list[2].quad_list[0].material),
            aggregated.render_pass_list[1].id
        );
    }

    /// A pass is masked by the aggregated pass of its mask, whose id is its
    /// client's. One whose mask is past the client's cap isn't there: it would
    /// be drawn unmasked.
    #[test]
    fn a_pass_goes_on_with_its_mask() {
        let mut manager = manager_with_tab();
        let full = RectF::new(0.0, 0.0, 8.0, 8.0);
        submit(
            &mut manager,
            BROWSER,
            frame(vec![surface(TAB, full)], vec![], Color::WHITE),
        );
        let masked_by = |area: RectF| {
            let mut masked = render_pass(6, full, vec![]);
            masked.backdrop_mask = Some(RenderPassId(5));
            let mut tab = frame(vec![draws(6, full)], vec![], GREEN);
            tab.render_pass_list.insert(0, render_pass(5, area, vec![]));
            tab.render_pass_list.insert(1, masked);
            tab
        };
        submit(&mut manager, TAB, masked_by(full));
        let mut aggregator = SurfaceAggregator::default();
        let aggregated = aggregator.aggregate(&manager, BROWSER).unwrap();
        let [mask, masked, root] = &aggregated.render_pass_list[..] else {
            panic!("{:?}", aggregated.render_pass_list);
        };
        assert_eq!(masked.backdrop_mask, Some(mask.id));
        assert_eq!(mask.backdrop_mask, None);
        assert_eq!(pass_drawn(root.quad_list[0].material), masked.id);

        let past = RectF::new(0.0, 0.0, 8.0, 8.0 * MAX_RENDER_PASS_AREAS as f32 + 1.0);
        submit(&mut manager, TAB, masked_by(past));
        let aggregated = aggregator.aggregate(&manager, BROWSER).unwrap();
        let [root] = &aggregated.render_pass_list[..] else {
            panic!("{:?}", aggregated.render_pass_list);
        };
        let draws_a_pass = |quad: &DrawQuad| matches!(quad.material, Material::RenderPass { .. });
        assert!(!root.quad_list.iter().any(draws_a_pass));
    }

    /// Non-zero `sorting_context_id`s from separate surfaces are remapped to
    /// disjoint aggregated IDs so merged surfaces never collide, and a surface
    /// embedded inside a parent 3D sorting context (`sorting_context_id != 0`)
    /// is forced into its own offscreen pass and tagged with the parent's
    /// remapped sorting context ID.
    #[test]
    fn sorting_context_id_isolated_across_surfaces_and_flattened_when_embedded_in_3d() {
        let mut manager = manager_with_tab();
        let full = RectF::new(0.0, 0.0, 16.0, 16.0);
        let half = RectF::new(0.0, 0.0, 8.0, 8.0);

        // Part A: BROWSER merges TAB (embedding sorting_context_id == 0), while
        // both BROWSER and TAB independently use local sorting_context_id == 1.
        let mut browser_frame = frame(
            vec![
                solid(RED, half),
                DrawQuad {
                    rect: full,
                    shared_quad_state: 1,
                    material: surface(TAB, full).material,
                },
            ],
            vec![],
            Color::WHITE,
        );
        browser_frame.render_pass_list[0].shared_quad_state_list = vec![
            SharedQuadState {
                sorting_context_id: 1,
                ..SharedQuadState::default()
            },
            SharedQuadState::default(),
        ];
        submit(&mut manager, BROWSER, browser_frame);

        let mut tab_frame = frame(
            vec![
                DrawQuad {
                    rect: half,
                    shared_quad_state: 0,
                    material: Material::SolidColor { color: GREEN },
                },
                DrawQuad {
                    rect: half,
                    shared_quad_state: 1,
                    material: Material::SolidColor {
                        color: Color::rgb(0, 0, 255),
                    },
                },
                DrawQuad {
                    rect: half,
                    shared_quad_state: 2,
                    material: Material::SolidColor { color: RED },
                },
            ],
            vec![],
            Color::TRANSPARENT,
        );
        tab_frame.render_pass_list[0].shared_quad_state_list = vec![
            SharedQuadState {
                sorting_context_id: 1,
                ..SharedQuadState::default()
            },
            SharedQuadState {
                sorting_context_id: 1,
                ..SharedQuadState::default()
            },
            SharedQuadState {
                sorting_context_id: 2,
                ..SharedQuadState::default()
            },
        ];
        submit(&mut manager, TAB, tab_frame);

        let mut aggregator = SurfaceAggregator::default();
        let aggregated = aggregator.aggregate(&manager, BROWSER).unwrap();
        assert_eq!(
            aggregated.render_pass_list.len(),
            1,
            "axis-aligned 2D embed merges"
        );
        let states = root_states(&aggregated);
        assert_eq!(states.len(), 4);
        let browser_id = states[0].1.sorting_context_id;
        let tab_id_a = states[1].1.sorting_context_id;
        let tab_id_b = states[2].1.sorting_context_id;
        let tab_id_c = states[3].1.sorting_context_id;
        assert_ne!(browser_id, 0);
        assert_ne!(tab_id_a, 0);
        assert_ne!(tab_id_c, 0);
        // Same client pass keeps matching IDs identical, different passes/clients get disjoint IDs.
        assert_eq!(tab_id_a, tab_id_b);
        assert_ne!(browser_id, tab_id_a);
        assert_ne!(tab_id_a, tab_id_c);
        assert_ne!(browser_id, tab_id_c);

        // Part B: BROWSER embeds TAB inside a 3D sorting context (even with an
        // axis-aligned translate_3d(0, 0, 50)!): TAB must flatten into its own
        // surface pass whose RenderPassDrawQuad shares BROWSER's sorting context.
        let mut browser_3d = frame(
            vec![
                solid(RED, half),
                DrawQuad {
                    rect: full,
                    shared_quad_state: 1,
                    material: surface(TAB, full).material,
                },
            ],
            vec![],
            Color::WHITE,
        );
        browser_3d.render_pass_list[0].shared_quad_state_list = vec![
            SharedQuadState {
                sorting_context_id: 7,
                ..SharedQuadState::default()
            },
            SharedQuadState {
                quad_to_target_transform: Transform::translate_3d(0.0, 0.0, 50.0),
                sorting_context_id: 7,
                ..SharedQuadState::default()
            },
        ];
        submit(&mut manager, BROWSER, browser_3d);

        let aggregated_3d = aggregator.aggregate(&manager, BROWSER).unwrap();
        assert_eq!(
            aggregated_3d.render_pass_list.len(),
            2,
            "surface embedded in sorting_context_id != 0 must flatten into its own pass"
        );
        let root_3d = root_states(&aggregated_3d);
        assert_eq!(root_3d.len(), 2);
        assert_eq!(
            pass_drawn(root_3d[1].0.material),
            aggregated_3d.render_pass_list[0].id
        );
        assert_ne!(root_3d[0].1.sorting_context_id, 0);
        assert_eq!(
            root_3d[0].1.sorting_context_id, root_3d[1].1.sorting_context_id,
            "flattened child RenderPassDrawQuad must join the embedder's sorting context"
        );
    }
}
