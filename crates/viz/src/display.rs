use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gfx::Size;
use protocol::SharedBuffer;
use protocol::viz::{
    AggregatedHitTestRegion, ChildProcessId, CompositorFrame, CopyOutputRequest, CopyOutputResult,
    FrameSinkId, LocalSurfaceId, Mailbox, SharedImageLimits, pixels_fit,
};

/// A shared image as its renderer keeps it (its texture): what Viz's table
/// and the frames that draw it hold. The renderer that made it knows what
/// is behind it; it never leaves Viz.
pub type SharedImageHandle = Arc<dyn Any + Send + Sync>;

/// Callback invoked on the Viz thread whenever [`Display::draw_and_swap`]
/// produces a changed [`AggregatedHitTestRegion`] snapshot.
pub type HitTestObserver = Arc<dyn Fn(Arc<[AggregatedHitTestRegion]>) + Send + Sync>;

use crate::hit_test::HitTestAggregator;
use crate::surface_aggregator::{
    ActivatedSurface, AggregatedFrame, OwnedAggregatedFrame, SurfaceAggregator, SurfaceManager,
};

/// `viz::DirectRenderer`: draws an aggregated frame to some output.
pub trait DirectRenderer {
    /// The output surface changed size (physical pixels).
    fn resize(&mut self, size: Size);
    /// Updates the theme-matched OS window backdrop color used by native
    /// compositor presenters behind the primary surface during resize.
    fn set_background_color(&mut self, _color: gfx::Color) {}
    /// Draws `frame` and presents / swaps.
    fn draw_frame(&mut self, frame: &AggregatedFrame<'_>);
    /// Draws `frame` as [`draw_frame`](Self::draw_frame) does, and returns
    /// a copy of the output as drawn (for `CopyOutputRequest`s).
    fn draw_frame_and_copy(
        &mut self,
        frame: &AggregatedFrame<'_>,
    ) -> Result<CopyOutputResult, CopyFailure> {
        self.draw_frame(frame);
        Err(CopyFailure::Unsupported)
    }
    /// Puts `pixels` (tightly packed RGBA, premultiplied, of `size`, which
    /// the caller has checked) on the GPU as a shared image. `None` if
    /// there is no GPU to put them on (none yet, or a lost one not made
    /// again yet), or the renderer keeps no shared images.
    fn create_shared_image(
        &mut self,
        _size: Size,
        _pixels: Pixels<'_>,
    ) -> Option<SharedImageHandle> {
        None
    }
    /// Sends the GPU what the shared images made since the last call were
    /// made from: after a batch of them, not each.
    fn flush_shared_images(&mut self) {}
    /// Loses the GPU device as a driver reset would (`about:gpucrash`);
    /// the next draw makes a new one.
    fn lose_context(&mut self) {}
    /// Viz is ending: what was submitted to the GPU is finished, and the
    /// device let go if nothing else draws with it.
    fn shutdown(&mut self) {}
}

/// The bytes and number of each client process's shared images (all its
/// frame sinks'), and the bytes of all of them. What a frame still draws
/// after its image is destroyed isn't counted: it goes with the frame.
#[derive(Default)]
struct SharedImageUsage {
    by_process: HashMap<ChildProcessId, (u64, usize)>,
    bytes: u64,
    /// The most each process's have taken, for the log.
    most: HashMap<ChildProcessId, u64>,
}

/// What a shared image is counted as: whose, and its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SharedImageCharge {
    process: ChildProcessId,
    bytes: u64,
}

impl SharedImageUsage {
    /// Which limit one more image of `bytes` for `process` is past, if
    /// any.
    fn past(
        &self,
        process: ChildProcessId,
        bytes: u64,
        limits: &SharedImageLimits,
    ) -> Option<&'static str> {
        let (process_bytes, images) = self.by_process.get(&process).copied().unwrap_or_default();
        if images >= limits.images_per_client {
            Some("the client's images")
        } else if process_bytes.saturating_add(bytes) > limits.bytes_per_client {
            Some("the client's bytes")
        } else if self.bytes.saturating_add(bytes) > limits.bytes {
            Some("every client's bytes")
        } else {
            None
        }
    }

    /// The process's bytes and images now, if its bytes are more than
    /// they have been.
    fn add(&mut self, charge: SharedImageCharge) -> Option<(u64, usize)> {
        let (process_bytes, images) = self.by_process.entry(charge.process).or_default();
        *process_bytes = process_bytes.saturating_add(charge.bytes);
        *images = images.saturating_add(1);
        self.bytes = self.bytes.saturating_add(charge.bytes);
        let now = (*process_bytes, *images);
        let most = self.most.entry(charge.process).or_default();
        (now.0 > *most).then(|| {
            *most = now.0;
            now
        })
    }

    /// A process with none left is forgotten (one that ended has none).
    fn remove(&mut self, charge: SharedImageCharge) {
        if let Some((process_bytes, images)) = self.by_process.get_mut(&charge.process) {
            *process_bytes = process_bytes.saturating_sub(charge.bytes);
            *images = images.saturating_sub(1);
            if *images == 0 {
                self.by_process.remove(&charge.process);
            }
        }
        self.bytes = self.bytes.saturating_sub(charge.bytes);
    }
}

/// Why a renderer has no copy of the frame it was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyFailure {
    /// Its output can't be read back: the copy requests get `None`.
    Unsupported,
    /// It drew nothing this time (a window hidden or minimised has nothing
    /// to draw into): the copy requests wait for a frame that is drawn.
    NotDrawn,
}

/// Pure-CPU display state owned by `VizCompositorThread` (`SurfaceManager`,
/// `SurfaceAggregator`, `HitTestAggregator`, shared-image quota/lease table,
/// and pending `CopyOutputRequest`s), decoupled from the blocking
/// [`DirectRenderer`] on `CrGpuMain`.
pub(crate) struct DisplayCore {
    root_frame_sink: FrameSinkId,
    /// The other clients that may submit (`FrameSinkManagerImpl`'s
    /// registered sinks), with the process each is in: a frame from any
    /// other sink is dropped, as one from a renderer that has been
    /// replaced.
    frame_sinks: HashMap<FrameSinkId, ChildProcessId>,
    pub(crate) surfaces: SurfaceManager,
    aggregator: SurfaceAggregator,
    /// The sinks the last frame drawn embedded: a new frame from one of
    /// them is drawn too.
    embedded: HashSet<FrameSinkId>,
    /// The shared images each client made (`CreateSharedImage`) and hasn't
    /// destroyed, by the client's sink and its own number for each
    /// (Chromium's `SharedImageManager`, by mailbox): a client names its
    /// own alone. A frame holds those it draws too, so one destroyed is
    /// still drawn until its client's next frame.
    /// With what each is counted as.
    shared_images: HashMap<(FrameSinkId, Mailbox), (SharedImageHandle, SharedImageCharge)>,
    /// What those take, a client process's and all of them (Chromium's
    /// `MemoryTracker`s, and the GPU process's `GpuPeakMemoryMonitor`),
    /// within `limits`.
    usage: SharedImageUsage,
    limits: SharedImageLimits,
    needs_draw: bool,
    /// Most recent physical output size passed to resize.
    output_size: Option<Size>,
    /// Answered by the next draw.
    copy_requests: Vec<CopyOutputRequest>,
    /// Latest aggregated hit-test snapshot emitted on draw.
    hit_test_regions: Option<Arc<[AggregatedHitTestRegion]>>,
    /// Optional observer notified whenever [`Self::hit_test_regions`] changes.
    hit_test_observer: Option<HitTestObserver>,
}

impl DisplayCore {
    pub(crate) fn new(root_frame_sink: FrameSinkId) -> Self {
        Self {
            root_frame_sink,
            frame_sinks: HashMap::new(),
            surfaces: SurfaceManager::default(),
            aggregator: SurfaceAggregator::default(),
            embedded: HashSet::new(),
            shared_images: HashMap::new(),
            usage: SharedImageUsage::default(),
            limits: SharedImageLimits::default(),
            needs_draw: false,
            output_size: None,
            copy_requests: Vec::new(),
            hit_test_regions: None,
            hit_test_observer: None,
        }
    }

    pub(crate) fn set_hit_test_observer(&mut self, observer: HitTestObserver) {
        self.hit_test_observer = Some(observer);
    }

    pub(crate) fn hit_test_regions(&self) -> Option<&Arc<[AggregatedHitTestRegion]>> {
        self.hit_test_regions.as_ref()
    }

    pub(crate) fn set_shared_image_limits(&mut self, limits: SharedImageLimits) {
        self.limits = limits;
    }

    pub(crate) fn add_frame_sink(&mut self, sink: FrameSinkId, process: ChildProcessId) {
        self.frame_sinks.insert(sink, process);
    }

    pub(crate) fn register_frame_sink_hierarchy(
        &mut self,
        parent: FrameSinkId,
        child: FrameSinkId,
    ) {
        if self.surfaces.register_hierarchy(parent, child) {
            self.needs_draw = true;
        }
    }

    pub(crate) fn unregister_frame_sink_hierarchy(
        &mut self,
        parent: FrameSinkId,
        child: FrameSinkId,
    ) -> Vec<ActivatedSurface> {
        let (removed, activated) = self.surfaces.unregister_hierarchy(parent, child);
        if removed || self.should_redraw_for(&activated) {
            self.needs_draw = true;
        }
        activated
    }

    pub(crate) fn has_pending_surfaces(&self) -> bool {
        self.surfaces.has_pending_surfaces()
    }

    pub(crate) fn tick_deadlines(&mut self) -> Vec<ActivatedSurface> {
        let activated = self.surfaces.tick_deadlines();
        if self.should_redraw_for(&activated) {
            self.needs_draw = true;
        }
        activated
    }

    fn should_redraw_for(&self, activated: &[ActivatedSurface]) -> bool {
        activated
            .iter()
            .any(|a| a.sink == self.root_frame_sink || self.embedded.contains(&a.sink))
    }

    pub(crate) fn set_root_frame_sink(&mut self, sink: FrameSinkId) {
        self.root_frame_sink = sink;
        self.needs_draw = true;
    }

    pub(crate) fn submit_compositor_frame(
        &mut self,
        sink: FrameSinkId,
        local_surface_id: LocalSurfaceId,
        frame: CompositorFrame,
    ) -> Vec<ActivatedSurface> {
        if sink != self.root_frame_sink && !self.frame_sinks.contains_key(&sink) {
            tracing::debug!(?sink, "viz: dropping a frame of a sink it doesn't know");
            return Vec::new();
        }
        tracing::debug!(
            client_id = sink.client_id,
            sink_id = sink.sink_id,
            frame_token = frame.metadata.frame_token,
            quads = frame
                .render_pass_list
                .iter()
                .map(|pass| pass.quad_list.len())
                .sum::<usize>(),
            "viz: frame arrived"
        );
        // What the frame draws of its client's shared images, held with
        // it. A mailbox the client made no image for (one of a lost GPU,
        // or a bad one) has none, and its quads draw nothing.
        let images = frame
            .resource_list
            .iter()
            .filter_map(|resource| {
                let mailbox = resource.shared_image.mailbox;
                let (image, _) = self.shared_images.get(&(sink, mailbox))?;
                Some((resource.id, image.clone()))
            })
            .collect();
        let activated = self.surfaces.submit(sink, local_surface_id, frame, images);
        if self.should_redraw_for(&activated) {
            self.needs_draw = true;
        }
        activated
    }

    /// Validates `CreateSharedImage` authority, pixel size, mailbox uniqueness,
    /// and GPU memory quota, returning what it is counted as if accepted.
    pub(crate) fn validate_shared_image(
        &self,
        sink: FrameSinkId,
        mailbox: Mailbox,
        size: Size,
        pixel_bytes: usize,
    ) -> Option<SharedImageCharge> {
        // The root's too: its images are counted with its process's.
        let Some(&process) = self.frame_sinks.get(&sink) else {
            tracing::debug!(?sink, "viz: no shared image for a sink it doesn't know");
            return None;
        };
        if size.is_empty() || !pixels_fit(size, pixel_bytes) {
            tracing::error!(
                ?sink,
                ?size,
                bytes = pixel_bytes,
                "viz: not a shared image's pixels"
            );
            return None;
        }
        if self.shared_images.contains_key(&(sink, mailbox)) {
            tracing::error!(?sink, ?mailbox, "viz: a shared image made twice");
            return None;
        }
        let bytes = u64::try_from(pixel_bytes).unwrap_or(u64::MAX);
        if let Some(past) = self.usage.past(process, bytes, &self.limits) {
            tracing::error!(
                ?sink,
                ?process,
                ?size,
                past,
                "viz: a shared image past the GPU memory's limit isn't made"
            );
            return None;
        }
        Some(SharedImageCharge { process, bytes })
    }

    pub(crate) fn insert_shared_image(
        &mut self,
        sink: FrameSinkId,
        mailbox: Mailbox,
        image: SharedImageHandle,
        charge: SharedImageCharge,
    ) {
        self.shared_images.insert((sink, mailbox), (image, charge));
        if let Some((bytes, images)) = self.usage.add(charge) {
            tracing::debug!(
                process = charge.process.0,
                bytes,
                images,
                all = self.usage.bytes,
                "viz: a client process's shared images at their most yet"
            );
        }
    }

    /// Reclaims a shared-image slot whose asynchronous GPU creation on
    /// `CrGpuMain` returned `None` (e.g. lost device), provided the mailbox
    /// still holds the same handle.
    pub(crate) fn remove_shared_image_if(
        &mut self,
        sink: FrameSinkId,
        mailbox: Mailbox,
        matches: impl FnOnce(&SharedImageHandle) -> bool,
    ) {
        let should_remove = self
            .shared_images
            .get(&(sink, mailbox))
            .is_some_and(|(handle, _)| matches(handle));
        if should_remove {
            self.destroy_shared_image(sink, mailbox);
        }
    }

    pub(crate) fn destroy_shared_image(&mut self, sink: FrameSinkId, mailbox: Mailbox) {
        if let Some((_, charge)) = self.shared_images.remove(&(sink, mailbox)) {
            self.usage.remove(charge);
        }
    }

    pub(crate) fn shared_image_count(&self, sink: FrameSinkId) -> usize {
        self.shared_images
            .keys()
            .filter(|(owner, _)| *owner == sink)
            .count()
    }

    pub(crate) fn set_output_size(&mut self, size: Size) {
        self.output_size = Some(size);
        self.needs_draw = true;
    }

    pub(crate) fn request_copy_of_output(&mut self, request: CopyOutputRequest) {
        self.copy_requests.push(request);
        self.needs_draw = true;
    }

    pub(crate) fn take_copy_requests(&mut self) -> Vec<CopyOutputRequest> {
        std::mem::take(&mut self.copy_requests)
    }

    /// Re-prepends unanswered `CopyOutputRequest`s returned from a skipped
    /// (`CopyFailure::NotDrawn`) draw so they wait for the next drawn frame
    /// without busy-spinning on a hidden/occluded window.
    pub(crate) fn requeue_copy_requests(&mut self, mut retry: Vec<CopyOutputRequest>) {
        if retry.is_empty() {
            return;
        }
        retry.append(&mut self.copy_requests);
        self.copy_requests = retry;
    }

    pub(crate) fn remove_frame_sink(&mut self, sink: FrameSinkId) -> Vec<ActivatedSurface> {
        self.frame_sinks.remove(&sink);
        let activated = self.surfaces.remove(sink);
        // Its shared images go with it (its channel to the GPU closed).
        let usage = &mut self.usage;
        self.shared_images.retain(|(owner, _), (_, charge)| {
            let keep = *owner != sink;
            if !keep {
                usage.remove(*charge);
            }
            keep
        });
        self.embedded.remove(&sink);
        self.needs_draw = true;
        activated
    }

    pub(crate) fn set_needs_draw(&mut self) {
        self.needs_draw = true;
    }

    pub(crate) fn needs_draw(&self) -> bool {
        self.needs_draw
    }

    fn should_defer_root_resize(&self) -> bool {
        if let Some(output_size) = self.output_size
            && self.surfaces.pending_size(self.root_frame_sink) == Some(output_size)
            && self
                .surfaces
                .latest(self.root_frame_sink)
                .is_some_and(|active| active.size_in_pixels() != output_size)
        {
            return true;
        }
        false
    }

    /// Aggregates the current surface tree into an owned snapshot for
    /// `CrGpuMain`, returning `None` if nothing is drawable or the draw is
    /// deferred while a resized root waits on its activation deadline.
    pub(crate) fn aggregate_owned(&mut self) -> Option<OwnedAggregatedFrame> {
        if self.should_defer_root_resize() {
            self.needs_draw = false;
            return None;
        }
        self.needs_draw = false;
        let _span = trace_event::trace_event!("Display::Aggregate");
        let frame = self
            .aggregator
            .aggregate(&self.surfaces, self.root_frame_sink)?;
        Some(frame.into_owned())
    }

    pub(crate) fn finish_draw(&mut self, embedded: HashSet<FrameSinkId>) {
        self.embedded = embedded;
        self.update_hit_test();
        if tracing::enabled!(tracing::Level::DEBUG) {
            let sinks = std::iter::once(self.root_frame_sink).chain(self.embedded.iter().copied());
            for sink in sinks {
                if let Some(drawn) = self.surfaces.latest(sink) {
                    tracing::debug!(
                        client_id = sink.client_id,
                        sink_id = sink.sink_id,
                        frame_token = drawn.metadata.frame_token,
                        "viz: frame drawn"
                    );
                }
            }
        }
    }

    pub(crate) fn update_hit_test(&mut self) {
        let (regions, hit_test_embedded) =
            HitTestAggregator::aggregate(&self.surfaces, self.root_frame_sink);
        self.embedded.extend(hit_test_embedded);
        let changed = self
            .hit_test_regions
            .as_deref()
            .is_none_or(|prev| prev != regions.as_slice());
        if changed {
            let shared: Arc<[AggregatedHitTestRegion]> = Arc::from(regions);
            if let Some(observer) = &self.hit_test_observer {
                observer(Arc::clone(&shared));
            }
            self.hit_test_regions = Some(shared);
        }
    }
}

/// `viz::Display`: owns the surfaces, the aggregator and the renderer for one
/// output (one window).
pub struct Display<R: DirectRenderer> {
    core: DisplayCore,
    renderer: R,
    /// Whether a shared image was made since the last flush.
    shared_images_made: bool,
}

impl<R: DirectRenderer> Display<R> {
    /// `root_frame_sink` is the client whose surface fills the output: in a
    /// window the browser's own compositor (Chromium's `ui::Compositor`),
    /// which embeds the tab; in headless mode the tab itself.
    pub fn new(renderer: R, root_frame_sink: FrameSinkId) -> Self {
        Self {
            core: DisplayCore::new(root_frame_sink),
            renderer,
            shared_images_made: false,
        }
    }

    /// Registers an observer invoked whenever [`Self::draw_and_swap`] produces
    /// a changed [`AggregatedHitTestRegion`] snapshot.
    pub fn set_hit_test_observer(&mut self, observer: HitTestObserver) {
        self.core.set_hit_test_observer(observer);
    }

    /// Returns the most recent aggregated hit-test snapshot produced by
    /// [`Self::draw_and_swap`], if any.
    pub fn hit_test_regions(&self) -> Option<&Arc<[AggregatedHitTestRegion]>> {
        self.core.hit_test_regions()
    }

    /// How much of the GPU's memory clients' shared images may take from
    /// now on: one past it isn't made (those made stay).
    pub fn set_shared_image_limits(&mut self, limits: SharedImageLimits) {
        self.core.set_shared_image_limits(limits);
    }

    /// `sink` may submit frames (`RegisterFrameSinkId`); its shared images
    /// are counted with the rest of `process`'s.
    pub fn add_frame_sink(&mut self, sink: FrameSinkId, process: ChildProcessId) {
        self.core.add_frame_sink(sink, process);
    }

    /// Authorizes `parent` to embed `child` (`RegisterFrameSinkHierarchy`).
    pub fn register_frame_sink_hierarchy(&mut self, parent: FrameSinkId, child: FrameSinkId) {
        self.core.register_frame_sink_hierarchy(parent, child);
    }

    /// Revokes `parent`'s authorization to embed `child`
    /// (`UnregisterFrameSinkHierarchy`). Returns any surfaces unblocked and
    /// activated immediately as a result.
    pub fn unregister_frame_sink_hierarchy(
        &mut self,
        parent: FrameSinkId,
        child: FrameSinkId,
    ) -> Vec<ActivatedSurface> {
        self.core.unregister_frame_sink_hierarchy(parent, child)
    }

    /// Whether any sink currently holds a pending frame waiting on activation
    /// dependencies (`SurfaceDependencyTracker`).
    pub fn has_pending_surfaces(&self) -> bool {
        self.core.has_pending_surfaces()
    }

    /// Advances all pending activation deadlines by one `BeginFrame` tick and
    /// returns every surface forcibly activated.
    pub fn tick_deadlines(&mut self) -> Vec<ActivatedSurface> {
        self.core.tick_deadlines()
    }

    /// The client whose surface fills the output is `sink` from now on (in
    /// headless mode, the tab's next renderer's): drawn once it has a
    /// frame.
    pub fn set_root_frame_sink(&mut self, sink: FrameSinkId) {
        self.core.set_root_frame_sink(sink);
    }

    /// `sink`'s new frame: one from a sink that isn't the root or
    /// registered is dropped (Chromium's comes on a pipe closed with its
    /// sink). What a frame is isn't checked here: a renderer of a process
    /// of its own has had its frames checked as the browser's IO thread
    /// read them ([`CompositorFrame::check`]: one that can't be right is
    /// its bad message, and never comes); the rest are this process's own
    /// compositors', whose debug builds check what they send. Whatever
    /// comes, the renderer draws what it can of it (a state or resource the
    /// frame hasn't is the default one, or nothing), and what wgpu reports
    /// of it is caught.
    ///
    /// Returns every surface activated by this submission (including cascaded
    /// embedders), empty if the frame was dropped as stale or queued pending.
    pub fn submit_compositor_frame(
        &mut self,
        sink: FrameSinkId,
        local_surface_id: LocalSurfaceId,
        frame: CompositorFrame,
    ) -> Vec<ActivatedSurface> {
        self.core
            .submit_compositor_frame(sink, local_surface_id, frame)
    }

    /// `sink`'s `CreateSharedImage`: `pixels` on the GPU as its `mailbox`.
    /// Not made, and the pixels dropped, if the sink isn't one that may
    /// submit, the pixels aren't those of a texture of `size` Viz can make,
    /// the client has an image of that number already, or there is no GPU
    /// (its client hears of a new one, and makes its images again).
    pub fn create_shared_image<'a>(
        &mut self,
        sink: FrameSinkId,
        mailbox: Mailbox,
        size: Size,
        pixels: impl Into<Pixels<'a>>,
    ) {
        let pixels = pixels.into();
        let Some(charge) = self
            .core
            .validate_shared_image(sink, mailbox, size, pixels.len())
        else {
            return;
        };
        if let Some(image) = self.renderer.create_shared_image(size, pixels) {
            self.core.insert_shared_image(sink, mailbox, image, charge);
            self.shared_images_made = true;
        }
    }

    /// `sink`'s `DestroySharedImage`: its `mailbox` is its client's no
    /// more. A frame that draws it holds it until it is replaced.
    pub fn destroy_shared_image(&mut self, sink: FrameSinkId, mailbox: Mailbox) {
        self.core.destroy_shared_image(sink, mailbox);
    }

    /// After a batch of messages: what the shared images made in it were
    /// made from goes to the GPU, once.
    pub fn flush_shared_images(&mut self) {
        if std::mem::take(&mut self.shared_images_made) {
            self.renderer.flush_shared_images();
        }
    }

    /// How many shared images Viz keeps for `sink`.
    pub fn shared_image_count(&self, sink: FrameSinkId) -> usize {
        self.core.shared_image_count(sink)
    }

    pub fn resize(&mut self, size: Size) {
        self.core.set_output_size(size);
        self.renderer.resize(size);
    }

    pub fn set_background_color(&mut self, color: gfx::Color) {
        self.renderer.set_background_color(color);
    }

    /// Loses the renderer's GPU device; the next draw, which comes at once,
    /// makes a new one.
    pub fn lose_context(&mut self) {
        self.renderer.lose_context();
        self.core.set_needs_draw();
    }

    /// Viz is ending: the renderer finishes what it gave the GPU and lets
    /// the device go (Chromium's display, destroyed, takes its output
    /// surface and GPU context with it).
    pub fn shutdown(&mut self) {
        self.renderer.shutdown();
    }

    /// Hands a copy of the next frame drawn to `request`: one is drawn even
    /// if nothing changed.
    pub fn request_copy_of_output(&mut self, request: CopyOutputRequest) {
        self.core.request_copy_of_output(request);
    }

    /// `sink` has gone: its surface goes, any embedder waiting on it is
    /// unblocked immediately, and the next draw shows what is left
    /// (`SurfaceManager::InvalidateFrameSinkId`).
    pub fn remove_frame_sink(&mut self, sink: FrameSinkId) -> Vec<ActivatedSurface> {
        self.core.remove_frame_sink(sink)
    }

    pub fn set_needs_draw(&mut self) {
        self.core.set_needs_draw();
    }

    pub fn needs_draw(&self) -> bool {
        self.core.needs_draw()
    }

    /// `Display::DrawAndSwap`. Returns false if there was nothing to draw (or
    /// the draw was deferred while a resized root surface waits on its
    /// activation deadline).
    pub fn draw_and_swap(&mut self) -> bool {
        if self.core.should_defer_root_resize() {
            self.core.needs_draw = false;
            return false;
        }
        self.core.needs_draw = false;
        let _span = trace_event::trace_event!("Display::DrawAndSwap");
        match self
            .core
            .aggregator
            .aggregate(&self.core.surfaces, self.core.root_frame_sink)
        {
            Some(frame) => {
                if self.core.copy_requests.is_empty() {
                    self.renderer.draw_frame(&frame);
                } else {
                    let copy = match self.renderer.draw_frame_and_copy(&frame) {
                        Ok(copy) => Some(copy),
                        Err(CopyFailure::Unsupported) => None,
                        Err(CopyFailure::NotDrawn) => {
                            self.core.embedded = frame.embedded;
                            self.core.update_hit_test();
                            return true;
                        }
                    };
                    for request in self.core.copy_requests.drain(..) {
                        request.send_result(copy.clone());
                    }
                }
                self.core.finish_draw(frame.embedded);
                true
            }
            None => false,
        }
    }

    pub fn renderer(&self) -> &R {
        &self.renderer
    }

    pub fn renderer_mut(&mut self) -> &mut R {
        &mut self.renderer
    }
}

/// A shared image's pixels, as Viz was given them: tightly packed RGBA,
/// premultiplied.
#[derive(Clone, Copy)]
pub enum Pixels<'a> {
    /// In the process's own memory.
    Own(&'a [u8]),
    /// In memory whoever drew them shares, and may still write (a
    /// renderer in a process of its own): only copied out of, once, to
    /// the GPU.
    Shared(&'a SharedBuffer),
}

impl Pixels<'_> {
    /// How many bytes.
    pub fn len(&self) -> usize {
        match self {
            Self::Own(pixels) => pixels.len(),
            Self::Shared(pixels) => pixels.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl<'a> From<&'a [u8]> for Pixels<'a> {
    fn from(pixels: &'a [u8]) -> Self {
        Self::Own(pixels)
    }
}

impl<'a, const N: usize> From<&'a [u8; N]> for Pixels<'a> {
    fn from(pixels: &'a [u8; N]) -> Self {
        Self::Own(pixels)
    }
}

impl<'a> From<&'a Vec<u8>> for Pixels<'a> {
    fn from(pixels: &'a Vec<u8>) -> Self {
        Self::Own(pixels)
    }
}

impl<'a> From<&'a SharedBuffer> for Pixels<'a> {
    fn from(pixels: &'a SharedBuffer) -> Self {
        match pixels.as_bytes() {
            Some(own) => Self::Own(own),
            None => Self::Shared(pixels),
        }
    }
}

/// A `CreateSharedImage`'s pixels, as they came.
impl<'a> From<&'a protocol::RegionBuffer> for Pixels<'a> {
    fn from(pixels: &'a protocol::RegionBuffer) -> Self {
        pixels.as_buffer().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::{Arc, Mutex};

    use gfx::{Color, RectF};
    use protocol::viz::{
        CompositorFrameMetadata, CompositorRenderPass, DrawQuad, MAX_TEXTURE_SIZE, Material,
        RenderPassId, SharedQuadState, SurfaceId, SurfaceRange,
    };

    #[derive(Default)]
    struct Renderer {
        lost: u32,
        drawn: u32,
    }

    impl DirectRenderer for Renderer {
        fn resize(&mut self, _: Size) {}
        fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {
            self.drawn += 1;
        }
        fn lose_context(&mut self) {
            self.lost += 1;
        }
    }

    /// Reads back a 2×1 output of the frame's background colour: what a
    /// `Display` does with copies, not how a frame is drawn
    /// (`WgpuRenderer`'s own tests).
    struct Copying;

    impl DirectRenderer for Copying {
        fn resize(&mut self, _: Size) {}
        fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {}
        fn draw_frame_and_copy(
            &mut self,
            frame: &AggregatedFrame<'_>,
        ) -> Result<CopyOutputResult, CopyFailure> {
            Ok(copy_of(frame.background_color.premultiplied()).unwrap())
        }
    }

    const ROOT: FrameSinkId = FrameSinkId {
        client_id: 0,
        sink_id: 1,
    };

    /// A 2×1 frame, all `color`.
    fn frame(color: Color) -> CompositorFrame {
        let rect = RectF::new(0.0, 0.0, 2.0, 1.0);
        CompositorFrame {
            metadata: CompositorFrameMetadata {
                device_scale_factor: 1.0,
                frame_token: 1,
                root_background_color: color,
                ..Default::default()
            },
            resource_list: Vec::new(),
            render_pass_list: vec![CompositorRenderPass {
                filters: Vec::new(),
                backdrop_filters: Vec::new(),
                backdrop_filter_bounds: None,
                id: RenderPassId(1),
                output_rect: rect,
                damage_rect: rect,
                shared_quad_state_list: vec![SharedQuadState::default()],
                quad_list: vec![DrawQuad {
                    rect,
                    shared_quad_state: 0,
                    material: Material::SolidColor { color },
                }],
            }],
            hit_test: None,
        }
    }

    /// What each copy request got, in order.
    type Copies = Arc<Mutex<Vec<Option<CopyOutputResult>>>>;

    fn request(copies: &Copies) -> CopyOutputRequest {
        let copies = copies.clone();
        CopyOutputRequest::new(move |result| copies.lock().unwrap().push(result))
    }

    fn copy_of(color: [u8; 4]) -> Option<CopyOutputResult> {
        Some(CopyOutputResult {
            size: Size::new(2, 1),
            pixels: color.repeat(2),
        })
    }

    /// A closed tab's surface goes, and what is left is drawn again.
    #[test]
    fn a_removed_frame_sink_takes_its_surface() {
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let mut display = Display::new(Renderer::default(), ROOT);
        display.add_frame_sink(tab, ChildProcessId(1));
        display.submit_compositor_frame(tab, LocalSurfaceId::default(), frame(Color::WHITE));
        assert!(display.core.surfaces.latest(tab).is_some());
        display.remove_frame_sink(tab);
        assert!(display.core.surfaces.latest(tab).is_none());
        assert!(display.needs_draw());
    }

    /// Only the root and the registered sinks submit: the frames of a sink
    /// not registered yet, or no longer (a renderer that has been
    /// replaced), are dropped.
    #[test]
    fn a_frame_of_a_sink_it_doesnt_know_is_dropped() {
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let mut display = Display::new(Renderer::default(), ROOT);
        display.submit_compositor_frame(tab, LocalSurfaceId::default(), frame(Color::WHITE));
        assert!(
            display.core.surfaces.latest(tab).is_none(),
            "not registered yet"
        );
        display.add_frame_sink(tab, ChildProcessId(1));
        display.submit_compositor_frame(tab, LocalSurfaceId::default(), frame(Color::WHITE));
        assert!(display.core.surfaces.latest(tab).is_some());
        display.remove_frame_sink(tab);
        display.submit_compositor_frame(tab, LocalSurfaceId::default(), frame(Color::WHITE));
        assert!(display.core.surfaces.latest(tab).is_none(), "removed");
    }

    /// `about:gpucrash` reaches the renderer, and a draw follows at once,
    /// which makes the new device.
    #[test]
    fn losing_the_context_loses_the_renderers_and_draws() {
        let root = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        let mut display = Display::new(Renderer::default(), root);
        assert!(!display.needs_draw());
        display.lose_context();
        assert_eq!(display.renderer().lost, 1);
        assert!(display.needs_draw());
    }

    /// A copy request draws again though nothing changed, and every request
    /// made before the draw gets that frame; later draws don't answer them
    /// again.
    #[test]
    fn copy_requests_get_the_next_frame_drawn() {
        let mut display = Display::new(Copying, ROOT);
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame(Color::WHITE));
        assert!(display.draw_and_swap());
        assert!(!display.needs_draw());

        let copies = Copies::default();
        display.request_copy_of_output(request(&copies));
        display.request_copy_of_output(request(&copies));
        assert!(display.needs_draw());
        assert!(copies.lock().unwrap().is_empty());
        assert!(display.draw_and_swap());
        let white = copy_of([255; 4]);
        assert_eq!(*copies.lock().unwrap(), [white.clone(), white]);

        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame(Color::BLACK));
        assert!(display.draw_and_swap());
        assert_eq!(copies.lock().unwrap().len(), 2);
    }

    /// Before anything can be drawn, a request waits for the first frame.
    #[test]
    fn a_copy_request_waits_for_a_frame() {
        let mut display = Display::new(Copying, ROOT);
        let copies = Copies::default();
        display.request_copy_of_output(request(&copies));
        assert!(!display.draw_and_swap());
        assert!(copies.lock().unwrap().is_empty());
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame(Color::BLACK));
        assert!(display.draw_and_swap());
        assert_eq!(*copies.lock().unwrap(), [copy_of([0, 0, 0, 255])]);
    }

    /// A frame drawn into nothing (a hidden window) answers no request:
    /// they wait for the next frame that is drawn.
    #[test]
    fn copy_requests_wait_for_a_frame_that_is_drawn() {
        /// Draws nothing until told it may.
        #[derive(Default)]
        struct Hidden {
            shown: bool,
        }
        impl DirectRenderer for Hidden {
            fn resize(&mut self, _: Size) {}
            fn draw_frame(&mut self, _: &AggregatedFrame<'_>) {}
            fn draw_frame_and_copy(
                &mut self,
                _: &AggregatedFrame<'_>,
            ) -> Result<CopyOutputResult, CopyFailure> {
                if self.shown {
                    Ok(copy_of([1, 2, 3, 255]).unwrap())
                } else {
                    Err(CopyFailure::NotDrawn)
                }
            }
        }
        let mut display = Display::new(Hidden::default(), ROOT);
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame(Color::WHITE));
        let copies = Copies::default();
        display.request_copy_of_output(request(&copies));
        assert!(display.draw_and_swap());
        assert!(copies.lock().unwrap().is_empty());
        display.renderer_mut().shown = true;
        display.set_needs_draw();
        assert!(display.draw_and_swap());
        assert_eq!(*copies.lock().unwrap(), [copy_of([1, 2, 3, 255])]);
    }

    /// A renderer that can't read its output back still draws, and answers
    /// `None`.
    #[test]
    fn a_renderer_that_cant_copy_answers_none() {
        let mut display = Display::new(Renderer::default(), ROOT);
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame(Color::WHITE));
        let copies = Copies::default();
        display.request_copy_of_output(request(&copies));
        assert!(display.draw_and_swap());
        assert_eq!(display.renderer().drawn, 1);
        assert_eq!(*copies.lock().unwrap(), [None]);
    }

    /// The root's frame embeds a tab's surface: a new frame from the tab is
    /// drawn too, though the root's hasn't changed.
    #[test]
    fn a_new_frame_from_an_embedded_surface_is_drawn() {
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let mut display = Display::new(Renderer::default(), ROOT);
        let mut root = frame(Color::WHITE);
        root.render_pass_list[0].quad_list.push(DrawQuad {
            rect: RectF::new(0.0, 0.0, 2.0, 1.0),
            shared_quad_state: 0,
            material: Material::Surface {
                surface_range: SurfaceRange::single(SurfaceId {
                    frame_sink_id: tab,
                    local_surface_id: LocalSurfaceId::default(),
                }),
                default_background_color: Color::WHITE,
            },
        });
        display.add_frame_sink(tab, ChildProcessId(1));
        display.register_frame_sink_hierarchy(ROOT, tab);
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), root);
        assert!(display.draw_and_swap());
        assert!(!display.needs_draw());
        display.submit_compositor_frame(tab, LocalSurfaceId::default(), frame(Color::BLACK));
        assert!(display.needs_draw());
        assert!(display.draw_and_swap());
        assert_eq!(display.renderer().drawn, 2);
    }

    /// Without a registered hierarchy edge, a child sink's frames do not mark
    /// the display dirty; registering and unregistering the edge redraws.
    #[test]
    fn frame_sink_hierarchy_gates_embedded_redraws() {
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let mut display = Display::new(Renderer::default(), ROOT);
        let mut root = frame(Color::WHITE);
        root.render_pass_list[0].quad_list.push(DrawQuad {
            rect: RectF::new(0.0, 0.0, 2.0, 1.0),
            shared_quad_state: 0,
            material: Material::Surface {
                surface_range: SurfaceRange::single(SurfaceId {
                    frame_sink_id: tab,
                    local_surface_id: LocalSurfaceId::default(),
                }),
                default_background_color: Color::WHITE,
            },
        });
        display.add_frame_sink(tab, ChildProcessId(1));
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), root);
        assert!(display.draw_and_swap());
        assert!(!display.needs_draw());
        // Unauthorized: submitting to `tab` must not schedule a redraw.
        display.submit_compositor_frame(tab, LocalSurfaceId::default(), frame(Color::BLACK));
        assert!(!display.needs_draw());
        // Authorizing the edge schedules a redraw immediately.
        display.register_frame_sink_hierarchy(ROOT, tab);
        assert!(display.needs_draw());
        assert!(display.draw_and_swap());
        assert!(!display.needs_draw());
        // Revoking the edge schedules a redraw and stops tracking `tab`.
        display.unregister_frame_sink_hierarchy(ROOT, tab);
        assert!(display.needs_draw());
        assert!(display.draw_and_swap());
        display.submit_compositor_frame(tab, LocalSurfaceId::default(), frame(Color::WHITE));
        assert!(!display.needs_draw());
    }

    /// A frame from a sink the root doesn't embed draws nothing, nor does
    /// one older than the root's surface.
    #[test]
    fn other_sinks_and_stale_surfaces_draw_nothing() {
        let mut display = Display::new(Renderer::default(), ROOT);
        let other = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        display.submit_compositor_frame(other, LocalSurfaceId::default(), frame(Color::WHITE));
        assert!(!display.needs_draw());
        assert!(!display.draw_and_swap());

        let newer = LocalSurfaceId {
            parent_sequence_number: 2,
            child_sequence_number: 1,
            ..Default::default()
        };
        display.submit_compositor_frame(ROOT, newer, frame(Color::WHITE));
        assert!(display.draw_and_swap());
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame(Color::WHITE));
        assert!(!display.needs_draw());
    }

    /// A renderer that keeps shared images as numbers, from 1 in the order
    /// made, and notes which each frame it draws holds.
    #[derive(Default)]
    struct Images {
        no_gpu: bool,
        made: Vec<std::sync::Weak<u32>>,
        flushed: u32,
        drawn: Vec<Vec<u32>>,
    }

    impl DirectRenderer for Images {
        fn resize(&mut self, _: Size) {}
        fn draw_frame(&mut self, frame: &AggregatedFrame<'_>) {
            let mut held: Vec<u32> = frame
                .images
                .values()
                .map(|image| *image.downcast_ref::<u32>().unwrap())
                .collect();
            held.sort_unstable();
            self.drawn.push(held);
        }
        fn create_shared_image(&mut self, _: Size, _: Pixels<'_>) -> Option<SharedImageHandle> {
            if self.no_gpu {
                return None;
            }
            let image = Arc::new(u32::try_from(self.made.len()).unwrap() + 1);
            self.made.push(Arc::downgrade(&image));
            Some(image)
        }
        fn flush_shared_images(&mut self) {
            self.flushed += 1;
        }
    }

    const TAB: FrameSinkId = FrameSinkId {
        client_id: 1,
        sink_id: 1,
    };
    const PIXEL: Size = Size::new(1, 1);

    /// A frame with a texture quad for each of `mailboxes`, its resources
    /// numbered from 1.
    fn frame_of(mailboxes: &[u64]) -> CompositorFrame {
        use protocol::viz::{ResourceFormat, ResourceId, SharedImage, TransferableResource};
        let mut frame = frame(Color::WHITE);
        for (index, &mailbox) in mailboxes.iter().enumerate() {
            let id = ResourceId(index as u64 + 1);
            frame.resource_list.push(TransferableResource {
                id,
                size: PIXEL,
                format: ResourceFormat::Rgba8Premul,
                shared_image: SharedImage::from_mailbox(Mailbox(mailbox)),
            });
            frame.render_pass_list[0].quad_list.push(DrawQuad {
                rect: RectF::new(0.0, 0.0, 1.0, 1.0),
                shared_quad_state: 0,
                material: Material::Texture {
                    resource_id: id,
                    tex_coord_rect: RectF::new(0.0, 0.0, 1.0, 1.0),
                    nearest_neighbor: true,
                },
            });
        }
        frame
    }

    /// A frame draws the shared images its client made, by the client's
    /// numbers for them: not one the client made none for, nor another
    /// client's of the same number.
    #[test]
    fn a_frame_draws_its_own_clients_shared_images() {
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.add_frame_sink(TAB, ChildProcessId(1));
        display.create_shared_image(TAB, Mailbox(5), PIXEL, &[0; 4]);
        display.create_shared_image(ROOT, Mailbox(7), PIXEL, &[0; 4]);
        assert_eq!(
            (
                display.shared_image_count(TAB),
                display.shared_image_count(ROOT)
            ),
            (1, 1)
        );
        // The root's 5 is the tab's, and its 6 no one's.
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame_of(&[5, 6, 7]));
        display.draw_and_swap();
        assert_eq!(display.renderer().drawn, [vec![2]]);
    }

    /// A shared image its client destroyed is still what the frame that
    /// draws it draws; it goes when that frame is replaced. A client that
    /// goes takes its shared images with it.
    #[test]
    fn a_destroyed_shared_image_lasts_as_long_as_the_frame_that_draws_it() {
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.create_shared_image(ROOT, Mailbox(1), PIXEL, &[0; 4]);
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame_of(&[1]));
        display.destroy_shared_image(ROOT, Mailbox(1));
        assert_eq!(display.shared_image_count(ROOT), 0);
        display.draw_and_swap();
        assert_eq!(display.renderer().drawn, [vec![1]]);
        assert!(display.renderer().made[0].upgrade().is_some());
        // A later frame names it, and gets none: it is the client's no more.
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), frame_of(&[1]));
        display.draw_and_swap();
        assert_eq!(display.renderer().drawn, [vec![1], vec![]]);
        assert!(display.renderer().made[0].upgrade().is_none());

        display.add_frame_sink(TAB, ChildProcessId(1));
        display.create_shared_image(TAB, Mailbox(1), PIXEL, &[0; 4]);
        display.remove_frame_sink(TAB);
        assert_eq!(display.shared_image_count(TAB), 0);
        assert!(display.renderer().made[1].upgrade().is_none());
    }

    /// No shared image is made for a sink that may not submit, of pixels
    /// that aren't a texture's of the size, of a number the client has an
    /// image of already, or with no GPU. Those made in a batch are flushed
    /// once.
    #[test]
    fn the_shared_images_that_arent_made() {
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.create_shared_image(TAB, Mailbox(1), PIXEL, &[0; 4]);
        display.create_shared_image(ROOT, Mailbox(1), PIXEL, &[0; 3]);
        display.create_shared_image(ROOT, Mailbox(1), Size::new(0, 1), &[]);
        display.create_shared_image(ROOT, Mailbox(1), Size::new(MAX_TEXTURE_SIZE + 1, 1), &[]);
        assert!(display.renderer().made.is_empty());
        display.flush_shared_images();
        assert_eq!(display.renderer().flushed, 0);

        display.create_shared_image(ROOT, Mailbox(1), PIXEL, &[0; 4]);
        display.create_shared_image(ROOT, Mailbox(1), PIXEL, &[0; 4]);
        display.create_shared_image(ROOT, Mailbox(2), PIXEL, &[0; 4]);
        assert_eq!(display.renderer().made.len(), 2);
        display.flush_shared_images();
        display.flush_shared_images();
        assert_eq!(display.renderer().flushed, 1);

        let mut display = Display::new(
            Images {
                no_gpu: true,
                ..Images::default()
            },
            ROOT,
        );
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.create_shared_image(ROOT, Mailbox(1), PIXEL, &[0; 4]);
        assert_eq!(display.shared_image_count(ROOT), 0);
        display.flush_shared_images();
        assert_eq!(display.renderer().flushed, 0);
    }

    /// A client's shared images take so many bytes and are so many at
    /// most, and all of them so many bytes: one past a limit isn't made
    /// (and the pixels go back all the same); one destroyed, or a client
    /// gone, makes room again. Past one client's, another's are made.
    #[test]
    fn shared_images_past_the_gpu_memorys_limits_arent_made() {
        let quad = Size::new(2, 2);
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.add_frame_sink(TAB, ChildProcessId(1));
        display.set_shared_image_limits(SharedImageLimits {
            bytes_per_client: 40,
            images_per_client: 3,
            bytes: 56,
        });
        // The client's bytes: two of 16, not a third (48 > 40).
        display.create_shared_image(TAB, Mailbox(1), quad, &[0; 16]);
        display.create_shared_image(TAB, Mailbox(2), quad, &[0; 16]);
        display.create_shared_image(TAB, Mailbox(3), quad, &[0; 16]);
        assert_eq!(display.shared_image_count(TAB), 2, "the client's bytes");
        // One destroyed makes room; then its number: a fourth of 4 bytes
        // would fit the bytes (28), not the three images.
        display.destroy_shared_image(TAB, Mailbox(2));
        display.create_shared_image(TAB, Mailbox(3), PIXEL, &[0; 4]);
        display.create_shared_image(TAB, Mailbox(4), PIXEL, &[0; 4]);
        assert_eq!(display.shared_image_count(TAB), 3);
        display.create_shared_image(TAB, Mailbox(5), PIXEL, &[0; 4]);
        assert_eq!(display.shared_image_count(TAB), 3, "the client's images");
        // Every client's bytes: the tab's 24 and the root's 32 are 56;
        // 4 more would be the root's 36, within its own, but past them all.
        display.create_shared_image(ROOT, Mailbox(1), quad, &[0; 16]);
        display.create_shared_image(ROOT, Mailbox(2), quad, &[0; 16]);
        display.create_shared_image(ROOT, Mailbox(3), PIXEL, &[0; 4]);
        assert_eq!(display.shared_image_count(ROOT), 2, "every client's bytes");
        // The tab gone, its room is the root's.
        display.remove_frame_sink(TAB);
        display.create_shared_image(ROOT, Mailbox(3), PIXEL, &[0; 4]);
        assert_eq!(display.shared_image_count(ROOT), 3);
        assert_eq!(display.renderer().made.len(), 7);
    }

    /// A client process's limits are for all its frame sinks together: two
    /// of one process (a tab and its out-of-process subframe, or two tabs
    /// of one site) take from the same bytes, and one of another process
    /// from its own. One sink gone gives back its images alone; the room
    /// is its process's other sinks'.
    #[test]
    fn a_client_processs_sinks_share_its_limits() {
        const SUBFRAME: FrameSinkId = FrameSinkId {
            client_id: 2,
            sink_id: 3,
        };
        const OTHER: FrameSinkId = FrameSinkId {
            client_id: 3,
            sink_id: 1,
        };
        let quad = Size::new(2, 2);
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.add_frame_sink(TAB, ChildProcessId(1));
        display.add_frame_sink(SUBFRAME, ChildProcessId(1));
        display.add_frame_sink(OTHER, ChildProcessId(2));
        display.set_shared_image_limits(SharedImageLimits {
            bytes_per_client: 40,
            images_per_client: 3,
            bytes: 1000,
        });
        // The tab's 32 and the subframe's 16 would be its process's 48.
        display.create_shared_image(TAB, Mailbox(1), quad, &[0; 16]);
        display.create_shared_image(TAB, Mailbox(2), quad, &[0; 16]);
        display.create_shared_image(SUBFRAME, Mailbox(1), quad, &[0; 16]);
        assert_eq!(
            display.shared_image_count(SUBFRAME),
            0,
            "the process's bytes"
        );
        // Its process's images: two and two more would be four.
        display.create_shared_image(SUBFRAME, Mailbox(1), PIXEL, &[0; 4]);
        display.create_shared_image(SUBFRAME, Mailbox(2), PIXEL, &[0; 4]);
        assert_eq!(
            display.shared_image_count(SUBFRAME),
            1,
            "the process's images"
        );
        // Another process's own.
        display.create_shared_image(OTHER, Mailbox(1), quad, &[0; 16]);
        display.create_shared_image(OTHER, Mailbox(2), quad, &[0; 16]);
        assert_eq!(display.shared_image_count(OTHER), 2);
        // The tab gone, its two are the subframe's room.
        display.remove_frame_sink(TAB);
        display.create_shared_image(SUBFRAME, Mailbox(2), quad, &[0; 16]);
        display.create_shared_image(SUBFRAME, Mailbox(3), quad, &[0; 16]);
        assert_eq!(display.shared_image_count(SUBFRAME), 3);
    }

    #[test]
    fn hit_test_observer_fires_only_on_change_and_tracks_opacity_zero_children() {
        use gfx::Transform;
        use protocol::viz::{
            EmbedToken, HitTestFlags, HitTestRegion, HitTestRegionList, SurfaceId,
        };

        let child = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let grandchild = FrameSinkId {
            client_id: 3,
            sink_id: 1,
        };
        let child_sid = SurfaceId {
            frame_sink_id: child,
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: EmbedToken([0x11; 16]),
            },
        };
        let grandchild_sid = SurfaceId {
            frame_sink_id: grandchild,
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: EmbedToken([0x22; 16]),
            },
        };

        let snapshots: Arc<Mutex<Vec<Arc<[AggregatedHitTestRegion]>>>> =
            Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&snapshots);
        let mut display = Display::new(Images::default(), ROOT);
        display.add_frame_sink(ROOT, ChildProcessId::BROWSER);
        display.set_hit_test_observer(Arc::new(move |regions| {
            seen.lock().unwrap().push(regions);
        }));
        display.add_frame_sink(child, ChildProcessId(1));
        display.add_frame_sink(grandchild, ChildProcessId(1));
        display.register_frame_sink_hierarchy(ROOT, child);
        display.register_frame_sink_hierarchy(child, grandchild);

        // Root references `child` ONLY in hit_test (simulating opacity: 0), not in quads.
        let mut root_frame = frame(Color::WHITE);
        root_frame.hit_test = Some(Box::new(HitTestRegionList {
            flags: HitTestFlags::MINE,
            bounds: RectF::new(0.0, 0.0, 200.0, 200.0),
            regions: vec![HitTestRegion {
                surface_range: SurfaceRange::single(child_sid),
                flags: HitTestFlags::CHILD_SURFACE,
                rect: RectF::new(0.0, 0.0, 100.0, 100.0),
                transform: Transform::translate(10.0, 20.0),
                sorting_context_id: 0,
            }],
        }));
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), root_frame.clone());
        assert!(display.draw_and_swap());
        assert_eq!(snapshots.lock().unwrap().len(), 1);
        assert_eq!(display.hit_test_regions().unwrap().len(), 2);

        // Redrawing with an identical frame does NOT notify observer again.
        display.submit_compositor_frame(ROOT, LocalSurfaceId::default(), root_frame);
        assert!(display.draw_and_swap());
        assert_eq!(snapshots.lock().unwrap().len(), 1);

        // Submitting a new frame from the opacity: 0 child (embedding grandchild)
        // marks display needs_draw and pushes the updated snapshot.
        let mut child_frame = frame(Color::WHITE);
        child_frame.hit_test = Some(Box::new(HitTestRegionList {
            flags: HitTestFlags::MINE,
            bounds: RectF::new(0.0, 0.0, 100.0, 100.0),
            regions: vec![HitTestRegion {
                surface_range: SurfaceRange::single(grandchild_sid),
                flags: HitTestFlags::CHILD_SURFACE,
                rect: RectF::new(0.0, 0.0, 40.0, 40.0),
                transform: Transform::translate(5.0, 5.0),
                sorting_context_id: 0,
            }],
        }));
        display.submit_compositor_frame(child, child_sid.local_surface_id, child_frame);
        assert!(display.needs_draw());
        assert!(display.draw_and_swap());
        assert_eq!(snapshots.lock().unwrap().len(), 2);
        assert_eq!(display.hit_test_regions().unwrap().len(), 3);
    }

    #[test]
    fn display_defers_stale_root_draw_during_pending_resize_until_activation_or_deadline() {
        use protocol::viz::{EmbedToken, SurfaceId};

        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let lsid = |seq: u32, tok: u8| LocalSurfaceId {
            parent_sequence_number: seq,
            child_sequence_number: 0,
            embed_token: EmbedToken([tok; 16]),
        };
        let sized = |w: f32, h: f32, color: Color, dep: Option<SurfaceId>, deadline: u32| {
            let rect = RectF::new(0.0, 0.0, w, h);
            CompositorFrame {
                metadata: CompositorFrameMetadata {
                    device_scale_factor: 1.0,
                    frame_token: 1,
                    root_background_color: color,
                    activation_dependencies: dep.into_iter().collect(),
                    deadline_in_frames: deadline,
                    ..Default::default()
                },
                resource_list: Vec::new(),
                render_pass_list: vec![CompositorRenderPass {
                    filters: Vec::new(),
                    backdrop_filters: Vec::new(),
                    backdrop_filter_bounds: None,
                    id: RenderPassId(1),
                    output_rect: rect,
                    damage_rect: rect,
                    shared_quad_state_list: vec![SharedQuadState::default()],
                    quad_list: vec![DrawQuad {
                        rect,
                        shared_quad_state: 0,
                        material: Material::SolidColor { color },
                    }],
                }],
                hit_test: None,
            }
        };

        let mut display = Display::new(Copying, ROOT);
        display.add_frame_sink(tab, ChildProcessId(1));
        display.register_frame_sink_hierarchy(ROOT, tab);

        // Initial 2x1 draw establishes active root size 2x1.
        display.resize(Size::new(2, 1));
        display.submit_compositor_frame(ROOT, lsid(1, 1), sized(2.0, 1.0, Color::WHITE, None, 0));
        assert!(display.draw_and_swap());

        // Resize to 4x2: new root frame is pending on tab(seq=1).
        display.resize(Size::new(4, 2));
        let dep1 = SurfaceId {
            frame_sink_id: tab,
            local_surface_id: lsid(1, 2),
        };
        let activated = display.submit_compositor_frame(
            ROOT,
            lsid(2, 1),
            sized(4.0, 2.0, Color::BLACK, Some(dep1), 4),
        );
        assert!(activated.is_empty());
        assert!(display.has_pending_surfaces());
        let copies = Copies::default();
        display.request_copy_of_output(request(&copies));
        // Must defer drawing stale 2x1 root frame onto 4x2 output while 4x2 root is pending.
        assert!(!display.draw_and_swap());
        assert!(copies.lock().unwrap().is_empty());

        // Child activation cascades root 4x2 activation and unblocks draw + copy request.
        let activated = display.submit_compositor_frame(
            tab,
            lsid(1, 2),
            sized(4.0, 2.0, Color::BLACK, None, 0),
        );
        assert_eq!(activated.len(), 2);
        assert!(display.needs_draw());
        assert!(display.draw_and_swap());
        assert_eq!(*copies.lock().unwrap(), [copy_of([0, 0, 0, 255])]);

        // Second resize to 6x3 with deadline=2: stays deferred through 1 tick, draws on tick 2.
        display.resize(Size::new(6, 3));
        let dep2 = SurfaceId {
            frame_sink_id: tab,
            local_surface_id: lsid(2, 2),
        };
        display.submit_compositor_frame(
            ROOT,
            lsid(3, 1),
            sized(6.0, 3.0, Color::WHITE, Some(dep2), 2),
        );
        assert!(!display.draw_and_swap());
        assert!(display.tick_deadlines().is_empty());
        assert!(!display.draw_and_swap());
        let expired = display.tick_deadlines();
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].sink, ROOT);
        assert!(display.needs_draw());
        assert!(display.draw_and_swap());
    }
}
