//! The thread canvases' 2D contexts are drawn on, off the main thread
//! (Chromium sends an accelerated canvas's paint ops to the GPU process,
//! whose `RasterDecoder` plays them into the canvas's shared image). The
//! main thread sends what a context recorded and asks for snapshots; it
//! waits only when script reads the pixels, or when the thread falls too
//! far behind. What the thread is sent refers to snapshots that it was sent
//! the making of before, or to pictures that the GPU process has: for one that
//! another window's thread is to have drawn, it waits till that did.
//!
//! A canvas that the GPU process draws has no bitmap here: the thread records what the
//! context did for it, as a picture in the GPU process that the compositor shows in a
//! layer of the canvas's own. To read one it waits for the GPU process, which the IO
//! thread hears from.

use std::any::Any;
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread::JoinHandle;

use base::SequenceNumber;
use base::memory::{self, Part};
use canvas::CanvasResource;
use compositor::{CanvasToDraw, ClientSharedImage, GpuCanvas, GpuCanvases, Texture};
use compositor_paint::{DisplayItemList, PaintOp};
use dom::NodeId;
use gfx::{ImageData, PixelsFiller, Size};
use raster::RasterCache;

/// How many recorded ops may be sent and not drawn yet before the main
/// thread waits for the thread to catch up, so a script drawing without
/// end doesn't queue without end. Script's own batches only; a frame's go
/// by `MAX_FRAMES_BEHIND`. (Chromium has no such limit: the command
/// buffer to the GPU process is what fills up.)
pub(crate) const MAX_QUEUED_OPS: usize = 100_000;

/// How many frames' canvases may be sent and not drawn yet before the main
/// thread waits for the oldest (Blink's `kMaxCanvasAnimationBacklog`, and
/// its `SharedContextRateLimiter`).
pub(crate) const MAX_FRAMES_BEHIND: usize = 2;

/// One thing for the thread to do, on the bitmap it knows by `id`.
pub(crate) enum Item {
    /// A bitmap of `size`: `pixels` if it had some on the main thread,
    /// else each pixel `background` (premultiplied). One there isn't the
    /// memory for is never made: what is sent to it is dropped.
    Create {
        id: u64,
        size: Size,
        opaque: bool,
        background: [u8; 4],
        pixels: Option<Vec<u8>>,
    },
    /// What a context recorded, drawn onto the bitmap.
    Draw { id: u64, ops: Vec<PaintOp> },
    /// What a context recorded, for the GPU process to draw over the canvas's picture.
    DrawOnGpu(CanvasToDraw),
    /// As `DrawOnGpu`, the first time: over the bitmap's pixels, which the thread has
    /// till then.
    MoveToGpu { id: u64, canvas: CanvasToDraw },
    /// The bitmap's pixels as they are now, shared until it is drawn on
    /// again: a snapshot's filled in with them.
    Snapshot { id: u64, filler: PixelsFiller },
    /// As `Snapshot`, of what the GPU process drew last as a canvas, if it has that still:
    /// none, and nothing was. Each pixel is `background` (premultiplied) then. For what it
    /// has no room to keep as it is.
    SnapshotOfGpu {
        picture: Option<ClientSharedImage>,
        size: Size,
        background: [u8; 4],
        filler: PixelsFiller,
    },
    /// The bitmap let go of: its context is gone, or reset.
    Release { id: u64 },
    /// Waits until `resume` says to go on, panicking if it never will: what
    /// lets a test hold the thread.
    #[cfg(test)]
    Pause(Receiver<()>),
}

/// What a bitmap is like.
#[derive(Clone, Copy)]
pub(crate) struct BitmapInfo {
    pub(crate) size: Size,
    pub(crate) opaque: bool,
    /// Each pixel, premultiplied, where nothing was drawn.
    pub(crate) background: [u8; 4],
}

/// What is sent at once: what a flush or a frame needs.
struct Batch {
    items: Vec<Item>,
    /// Its `Draw`s' ops.
    ops: usize,
    /// Whether it is a frame's.
    frame: bool,
}

/// What was sent and not drawn yet, which the main thread waits on.
#[derive(Default)]
struct Backlog {
    state: Mutex<BacklogState>,
    changed: Condvar,
}

#[derive(Default)]
struct BacklogState {
    /// Script's batches' ops.
    ops: usize,
    frames: usize,
    /// The thread is gone: nobody waits for it.
    closed: bool,
}

impl BacklogState {
    /// Whether a batch of `ops` (a frame's if `frame`) would go past the
    /// limits. A batch past `MAX_QUEUED_OPS` on its own isn't, once nothing
    /// else is queued.
    fn full(&self, ops: usize, frame: bool) -> bool {
        if frame {
            self.frames >= MAX_FRAMES_BEHIND
        } else {
            self.ops > 0 && self.ops.saturating_add(ops) > MAX_QUEUED_OPS
        }
    }
}

impl Backlog {
    fn state(&self) -> MutexGuard<'_, BacklogState> {
        // Counts, each updated in one step: a panic leaves them whole.
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Waits until a batch of `ops` (a frame's if `frame`) can be sent
    /// without going past the limits (`full`), and counts it in.
    fn add(&self, ops: usize, frame: bool) {
        let mut state = self.state();
        while !state.closed && state.full(ops, frame) {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        if frame {
            state.frames = state.frames.saturating_add(1);
        } else {
            state.ops = state.ops.saturating_add(ops);
        }
    }

    /// Counts a batch out, drawn.
    fn done(&self, ops: usize, frame: bool) {
        let mut state = self.state();
        if frame {
            state.frames = state.frames.saturating_sub(1);
        } else {
            state.ops = state.ops.saturating_sub(ops);
        }
        self.changed.notify_all();
    }

    fn close(&self) {
        self.state().closed = true;
        self.changed.notify_all();
    }
}

/// Closes the backlog when the thread ends, a panic included, so the main
/// thread never waits for it after.
struct CloseOnExit(Arc<Backlog>);

impl Drop for CloseOnExit {
    fn drop(&mut self) {
        self.0.close();
    }
}

struct RasterThread {
    sender: Option<Sender<Batch>>,
    backlog: Arc<Backlog>,
    handle: Option<JoinHandle<()>>,
}

/// The side of the thread that runs the script, a page's or a worker's (in Chromium, the
/// canvas's `CanvasResourceProvider` and its `RasterInterface`): the thread, made
/// the first time a canvas is moved there, and the bitmaps it has.
pub(crate) struct CanvasRaster {
    /// Typefaces and decoded images: the thread draws with them, script's
    /// thread too (a canvas that stays there, `measureText`'s ink).
    cache: Arc<RasterCache>,
    thread: Option<RasterThread>,
    /// Whether the thread draws the bitmaps that the GPU process doesn't, or script's own
    /// thread does.
    has_bitmaps: bool,
    ids: SequenceNumber<u64>,
    /// The bitmaps that the thread or the GPU process has, by their ids.
    resources: HashMap<u64, Resource>,
    /// The process's that the GPU process draws.
    gpu: Option<Arc<GpuCanvases>>,
    /// Whether one was presented that no frame sent has.
    is_frame_due: bool,
    /// How many batches were sent (or dropped, with no thread), for tests.
    batches_sent: usize,
}

/// A bitmap that is not on the main thread.
struct Resource {
    /// What its context holds: gone, the bitmap is let go of at the next frame.
    held: Weak<CanvasResource>,
    /// The GPU process has it, not the thread.
    on_gpu: Option<OnGpu>,
}

/// What has a context whose bitmap this is, for it to hear once that is lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CanvasOf {
    Element(NodeId),
    /// An `OffscreenCanvas`, which the DOM finds by its bitmap.
    Offscreen,
}

/// Whom the GPU process would draw a bitmap for, and why.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Wanted {
    pub(crate) by: CanvasOf,
    /// What is drawn on it now has images that the GPU process has, for which it is worth
    /// it though the bitmap is small (Blink's `WillDrawImage`).
    pub(crate) with_its_images: bool,
}

struct OnGpu {
    of: CanvasOf,
    canvas: GpuCanvas,
    size: Size,
    /// What it was last drawn as, if it was.
    picture: Option<ClientSharedImage>,
}

impl OnGpu {
    fn new(gpu: Option<&Arc<GpuCanvases>>, wanted: Wanted, size: Size) -> Option<Self> {
        let canvas = if wanted.with_its_images {
            gpu?.canvas_for_its_images(size)?
        } else {
            gpu?.canvas(size)?
        };
        Some(Self {
            of: wanted.by,
            canvas,
            size,
            picture: None,
        })
    }
}

/// What the DOM has a canvas as that is shown past its page.
#[derive(Debug)]
struct Presented(Arc<compositor::PresentedCanvas>);

/// The canvas that `on` is, if it is one of these.
fn presented(on: Option<&dyn canvas::PresentedCanvas>) -> Option<Arc<compositor::PresentedCanvas>> {
    let Presented(canvas) = (on? as &dyn Any).downcast_ref()?;
    Some(Arc::clone(canvas))
}

impl canvas::PresentedCanvas for Presented {
    fn id(&self) -> u64 {
        let Self(canvas) = self;
        canvas.id().0
    }

    fn image(&self) -> Option<ImageData> {
        let Self(canvas) = self;
        canvas.image()
    }
}

impl Default for CanvasRaster {
    fn default() -> Self {
        Self::new(None)
    }
}

impl std::fmt::Debug for CanvasRaster {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CanvasRaster")
            .field("started", &self.thread.is_some())
            .field("resources", &self.resources.len())
            .finish()
    }
}

impl CanvasRaster {
    /// With `gpu`, the GPU process draws those of its canvases that it takes.
    pub(crate) fn new(gpu: Option<Arc<GpuCanvases>>) -> Self {
        Self {
            cache: Arc::default(),
            thread: None,
            has_bitmaps: true,
            ids: SequenceNumber::starting_at(1),
            resources: HashMap::new(),
            gpu,
            is_frame_due: false,
            batches_sent: 0,
        }
    }

    /// A worker's: what the GPU process doesn't draw, the worker does, which has no one
    /// wait for it. There is only a thread once that draws some.
    pub(crate) fn of_worker() -> Self {
        let mut raster = Self::new(None);
        raster.has_bitmaps = false;
        raster
    }

    /// Has the GPU process draw those of its canvases from now on that `gpu` takes, if it
    /// had none.
    pub(crate) fn draw_by(&mut self, gpu: impl FnOnce() -> Option<Arc<GpuCanvases>>) {
        if self.gpu.is_none() {
            self.gpu = gpu();
        }
    }

    /// Whether the bitmaps that the GPU process doesn't draw go to the thread.
    pub(crate) fn has_bitmaps(&self) -> bool {
        self.has_bitmaps
    }

    pub(crate) fn cache(&self) -> &RasterCache {
        &self.cache
    }

    /// A new bitmap for the thread, and what the context holds it by; the
    /// `Create` for it is the caller's to send.
    pub(crate) fn new_resource(&mut self) -> Arc<CanvasResource> {
        self.add(None)
    }

    /// As [`Self::new_resource`], but the GPU process has it, transparent, and there is
    /// nothing to send. `None` if it isn't to draw one of `size` that is so `wanted`.
    pub(crate) fn new_resource_on_gpu(
        &mut self,
        wanted: Wanted,
        size: Size,
    ) -> Option<Arc<CanvasResource>> {
        let on_gpu = OnGpu::new(self.gpu.as_ref(), wanted, size)?;
        Some(self.add(Some(on_gpu)))
    }

    fn add(&mut self, on_gpu: Option<OnGpu>) -> Arc<CanvasResource> {
        let id = self.ids.get_next();
        let resource = Arc::new(CanvasResource::new(id));
        let held = Arc::downgrade(&resource);
        self.resources.insert(id, Resource { held, on_gpu });
        resource
    }

    /// Whether `resource` is one of these: another's may have the same id.
    pub(crate) fn has(&self, resource: &Arc<CanvasResource>) -> bool {
        let its = self.resources.get(&resource.id());
        its.is_some_and(|its| std::ptr::eq(its.held.as_ptr(), Arc::as_ptr(resource)))
    }

    /// Those that the GPU process had and lost, each with whose it is.
    pub(crate) fn lost(&self) -> Vec<(CanvasOf, Arc<CanvasResource>)> {
        let lost = |resource: &Resource| {
            let on_gpu = resource.on_gpu.as_ref().filter(|it| it.canvas.is_lost())?;
            Some((on_gpu.of, resource.held.upgrade()?))
        };
        self.resources.values().filter_map(lost).collect()
    }

    /// Has `ops` drawn, by `items`, on the bitmap `id`, which is as `info` says: over the
    /// last picture of one that the GPU process has. Not if that lost it ([`Self::lost`]):
    /// its page is to hear of it first. One that the thread has goes there, as it is
    /// `wanted`, once the GPU process draws such: it may have begun to since, or what is
    /// drawn has its images.
    pub(crate) fn draw(
        &mut self,
        id: u64,
        ops: Vec<PaintOp>,
        info: BitmapInfo,
        wanted: Wanted,
        items: &mut Vec<Item>,
    ) {
        let Some(Resource { on_gpu, .. }) = self.resources.get_mut(&id) else {
            return;
        };
        let BitmapInfo { size, opaque, .. } = info;
        let is_moved = on_gpu.is_none();
        if is_moved {
            *on_gpu = OnGpu::new(self.gpu.as_ref(), wanted, size);
        }
        let Some(on_gpu) = on_gpu else {
            items.push(Item::Draw { id, ops });
            return;
        };
        if on_gpu.canvas.is_lost() {
            return;
        }
        let (image, picture) = on_gpu.canvas.next_picture();
        let canvas = CanvasToDraw {
            picture,
            over: on_gpu.picture.replace(image),
            ops,
            opaque,
        };
        items.push(if is_moved {
            Item::MoveToGpu { id, canvas }
        } else {
            Item::DrawOnGpu(canvas)
        });
    }

    /// The pixels of the bitmap `id`, which is as `info` says, once what `items` has before
    /// is drawn. Those that the GPU process has stay there till somebody reads them: it
    /// draws them on other canvases as they are.
    pub(crate) fn snapshot(&self, id: u64, info: BitmapInfo, items: &mut Vec<Item>) -> ImageData {
        let BitmapInfo {
            size, background, ..
        } = info;
        let resource = self.resources.get(&id);
        let on_gpu = resource.and_then(|it| it.on_gpu.as_ref());
        let there = on_gpu.and_then(|it| it.canvas.snapshot(it.picture.as_ref()?));
        if let Some(snapshot) = there {
            return snapshot;
        }
        let (snapshot, filler) = ImageData::pending(size);
        items.push(match on_gpu {
            Some(OnGpu { picture, .. }) => Item::SnapshotOfGpu {
                picture: picture.clone(),
                size,
                background,
                filler,
            },
            None => Item::Snapshot { id, filler },
        });
        snapshot
    }

    /// What the GPU process last drew the bitmap `id` as, if it has that.
    pub(crate) fn texture(&self, id: u64) -> Option<Texture> {
        let OnGpu { size, picture, .. } = self.resources.get(&id)?.on_gpu.as_ref()?;
        Some(Texture::Image {
            image: picture.clone()?,
            size: *size,
        })
    }

    /// Has what the GPU process last drew the bitmap `id` as, if it has that, be shown past
    /// the page from now on: on the canvas that `on` is, or a new one. It is of the next frame
    /// sent, so that not too many of them wait to be drawn.
    pub(crate) fn present(
        &mut self,
        id: u64,
        on: Option<&dyn canvas::PresentedCanvas>,
    ) -> Option<Arc<dyn canvas::PresentedCanvas>> {
        let OnGpu {
            canvas, picture, ..
        } = self.resources.get(&id)?.on_gpu.as_ref()?;
        if canvas.is_lost() {
            return None;
        }
        let shown = canvas.present(picture.as_ref()?, presented(on));
        self.is_frame_due = true;
        Some(Arc::new(Presented(shown)))
    }

    /// Has `image`, if the GPU process has it, be shown past the page from now on, as it is: on
    /// the canvas that `on` is, or a new one. It is of the next frame sent, as
    /// [`Self::present`]'s is, if this has anything drawn: the image may be of that.
    pub(crate) fn present_image(
        &mut self,
        image: &ImageData,
        on: Option<&dyn canvas::PresentedCanvas>,
    ) -> Option<Arc<dyn canvas::PresentedCanvas>> {
        let shown = self.gpu.as_ref()?.present(image, presented(on))?;
        self.is_frame_due |= self.thread.is_some();
        Some(Arc::new(Presented(shown)))
    }

    /// At the end of a worker's task, which may have been a frame of its canvases: lets go of
    /// the bitmaps that no context has any more.
    pub(crate) fn end_task(&mut self) {
        let items = self.releases();
        self.send(items, self.is_frame_due);
    }

    /// `Release`s for the bitmaps whose contexts let go of them.
    pub(crate) fn releases(&mut self) -> Vec<Item> {
        let mut released = Vec::new();
        self.resources.retain(|&id, resource| {
            let is_held = resource.held.strong_count() > 0;
            if !is_held && resource.on_gpu.is_none() {
                released.push(Item::Release { id });
            }
            is_held
        });
        released
    }

    /// Sends `items` (a frame's if `frame`), once the thread is far enough
    /// along. Nothing for none, unless a frame was presented. If the thread is
    /// gone, they are dropped: the snapshots in them say their pixels never come.
    pub(crate) fn send(&mut self, items: Vec<Item>, frame: bool) {
        let is_due = frame && std::mem::take(&mut self.is_frame_due);
        if items.is_empty() && !is_due {
            return;
        }
        let ops = items
            .iter()
            .map(|item| match item {
                Item::Draw { ops, .. }
                | Item::DrawOnGpu(CanvasToDraw { ops, .. })
                | Item::MoveToGpu {
                    canvas: CanvasToDraw { ops, .. },
                    ..
                } => ops.len(),
                _ => 0,
            })
            .fold(0, usize::saturating_add);
        self.batches_sent = self.batches_sent.wrapping_add(1);
        let Some(thread) = self.thread() else {
            return;
        };
        let _span = trace_event::trace_event!("CanvasRaster::send", ops, frame);
        thread.backlog.add(ops, frame);
        let batch = Batch { items, ops, frame };
        let sent = thread
            .sender
            .as_ref()
            .is_some_and(|sender| sender.send(batch).is_ok());
        if !sent {
            thread.backlog.done(ops, frame);
        }
    }

    /// The thread, started the first time. `None` if it can't be.
    fn thread(&mut self) -> Option<&RasterThread> {
        if self.thread.is_none() {
            let (sender, receiver) = mpsc::channel();
            let backlog = Arc::new(Backlog::default());
            let handle = std::thread::Builder::new()
                .name("CanvasRaster".into())
                .spawn({
                    let backlog = backlog.clone();
                    let cache = self.cache.clone();
                    let gpu = self.gpu.clone();
                    move || {
                        let _part = memory::part(Part::Canvas);
                        run(&receiver, &backlog, &cache, gpu.as_ref())
                    }
                });
            let handle = match handle {
                Ok(handle) => handle,
                Err(error) => {
                    tracing::error!(%error, "can't start the canvas raster thread");
                    return None;
                }
            };
            self.thread = Some(RasterThread {
                sender: Some(sender),
                backlog,
                handle: Some(handle),
            });
        }
        self.thread.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn batches_sent_for_testing(&self) -> usize {
        self.batches_sent
    }

    /// Script's ops and frames queued, not drawn yet. For tests.
    #[cfg(test)]
    pub(crate) fn backlog_for_testing(&self) -> (usize, usize) {
        let state = self.thread.as_ref().expect("started").backlog.state();
        (state.ops, state.frames)
    }

    /// Waits until everything sent so far is drawn. For tests.
    #[cfg(test)]
    pub(crate) fn wait_for_idle_for_testing(&mut self) {
        let Some(thread) = &self.thread else {
            return;
        };
        let mut state = thread.backlog.state();
        while !state.closed && (state.ops > 0 || state.frames > 0) {
            state = thread
                .backlog
                .changed
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }
}

impl Drop for CanvasRaster {
    fn drop(&mut self) {
        let Some(mut thread) = self.thread.take() else {
            return;
        };
        // What is still queued is drawn before it ends (in Chromium it is in the GPU process's
        // hands by now): another window, or a worker's page, may have an image of it yet. It is
        // no more than script waits for at times as it is.
        drop(thread.sender.take());
        if let Some(handle) = thread.handle.take() {
            drop(handle.join());
        }
    }
}

/// A bitmap on the thread: its pixels shared with the snapshots made of
/// them since it was last drawn on.
struct Bitmap {
    size: Size,
    opaque: bool,
    pixels: Arc<Vec<u8>>,
}

fn run(
    receiver: &Receiver<Batch>,
    backlog: &Arc<Backlog>,
    cache: &RasterCache,
    gpu: Option<&Arc<GpuCanvases>>,
) {
    let _close = CloseOnExit(backlog.clone());
    let mut bitmaps: HashMap<u64, Bitmap> = HashMap::new();
    while let Ok(batch) = receiver.recv() {
        let _span = trace_event::trace_event!("CanvasRaster::batch", ops = batch.ops);
        // Those after each other go to the GPU process as one.
        let mut on_gpu = Vec::new();
        let draw_on_gpu = |canvases: &mut Vec<CanvasToDraw>| {
            if let Some(gpu) = gpu {
                gpu.draw(std::mem::take(canvases), cache);
            }
        };
        for item in batch.items {
            match for_gpu(item, &mut bitmaps) {
                Ok(canvas) => on_gpu.push(canvas),
                Err(item) => {
                    draw_on_gpu(&mut on_gpu);
                    run_item(item, &mut bitmaps, cache, gpu);
                }
            }
        }
        draw_on_gpu(&mut on_gpu);
        backlog.done(batch.ops, batch.frame);
    }
}

/// What `item` has the GPU process draw, over what the thread had of it till now: `item`
/// itself, if it is the thread's.
fn for_gpu(item: Item, bitmaps: &mut HashMap<u64, Bitmap>) -> Result<CanvasToDraw, Item> {
    let (id, mut canvas) = match item {
        Item::DrawOnGpu(canvas) => return Ok(canvas),
        Item::MoveToGpu { id, canvas } => (id, canvas),
        item => return Err(item),
    };
    // There is none if there was no memory for it.
    if let Some(Bitmap { size, pixels, .. }) = bitmaps.remove(&id) {
        let pixels = Arc::from(pixels.as_slice());
        let (x, y) = (0, 0);
        canvas
            .ops
            .insert(0, PaintOp::WritePixels { x, y, size, pixels });
    }
    Ok(canvas)
}

fn run_item(
    item: Item,
    bitmaps: &mut HashMap<u64, Bitmap>,
    cache: &RasterCache,
    gpu: Option<&Arc<GpuCanvases>>,
) {
    match item {
        Item::Create {
            id,
            size,
            opaque,
            background,
            pixels,
        } => {
            let pixels = pixels.or_else(|| filled(size, background));
            match pixels {
                Some(pixels) if Some(pixels.len()) == size.checked_byte_size() => {
                    bitmaps.insert(
                        id,
                        Bitmap {
                            size,
                            opaque,
                            pixels: Arc::new(pixels),
                        },
                    );
                }
                _ => tracing::warn!(?size, "no memory for a canvas's bitmap"),
            }
        }
        Item::Draw { id, ops } => {
            let Some(bitmap) = bitmaps.get_mut(&id) else {
                return;
            };
            // Shared with a snapshot: drawn on a copy (Blink's
            // copy-on-write of a canvas's resource a snapshot holds).
            if Arc::get_mut(&mut bitmap.pixels).is_none() {
                let mut copy = Vec::new();
                if copy.try_reserve_exact(bitmap.pixels.len()).is_err() {
                    tracing::warn!(size = ?bitmap.size, "no memory to draw on a canvas");
                    return;
                }
                copy.extend_from_slice(&bitmap.pixels);
                bitmap.pixels = Arc::new(copy);
            }
            let pixels = Arc::get_mut(&mut bitmap.pixels).expect("copied if shared");
            let mut list = DisplayItemList::record();
            for op in ops {
                list.push(op, None);
            }
            list.finalize();
            raster::draw_into(&list, cache, bitmap.size, bitmap.opaque, pixels);
        }
        // `run`'s, with those after it.
        Item::DrawOnGpu(_) | Item::MoveToGpu { .. } => {}
        Item::Snapshot { id, filler } => {
            // No bitmap: the filler dropped says the pixels never come.
            if let Some(bitmap) = bitmaps.get(&id) {
                filler.fill(bitmap.pixels.clone());
            }
        }
        Item::SnapshotOfGpu {
            picture,
            size,
            background,
            filler,
        } => {
            // The picture goes before whoever waits hears: what it takes there is free by then.
            let pixels = match picture {
                Some(picture) => gpu.and_then(|gpu| gpu.read(&picture, size)),
                None => filled(size, background),
            };
            if let Some(pixels) = pixels {
                filler.fill(Arc::new(pixels));
            }
        }
        Item::Release { id } => {
            bitmaps.remove(&id);
        }
        #[cfg(test)]
        Item::Pause(resume) => resume.recv().expect("a paused thread is resumed"),
    }
}

/// `size`'s pixels, each `background`; `None` without the memory.
fn filled(size: Size, background: [u8; 4]) -> Option<Vec<u8>> {
    let len = size.checked_byte_size()?;
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(len).ok()?;
    if background == [0; 4] {
        pixels.resize(len, 0);
    } else {
        pixels.extend(std::iter::repeat_n(background, len / 4).flatten());
    }
    Some(pixels)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::{Duration, Instant};

    use compositor::GpuRasterLink;
    use compositor_paint::{FilterQuality, PaintFlags};
    use gfx::{Affine, Color, ImageData, RectF};
    use protocol::gpu_raster::{CanvasRead, GpuRasterClientMsg, GpuRasterMsg};
    use protocol::viz::{CANVAS_PICTURES, NoRegion};

    use super::*;

    const SIZE: Size = Size::new(2, 1);

    /// The left pixel filled with `color`.
    fn fill(color: Color) -> Vec<PaintOp> {
        vec![
            PaintOp::SetMatrix {
                transform: Affine::IDENTITY,
            },
            PaintOp::DrawRect {
                rect: RectF::new(0.0, 0.0, 1.0, 1.0),
                flags: PaintFlags::fill(color),
            },
        ]
    }

    /// A transparent 2×1 bitmap on the thread.
    fn bitmap(raster: &mut CanvasRaster) -> (Arc<CanvasResource>, u64) {
        let resource = raster.new_resource();
        let id = resource.id();
        raster.send(
            vec![Item::Create {
                id,
                size: SIZE,
                opaque: false,
                background: [0; 4],
                pixels: None,
            }],
            false,
        );
        (resource, id)
    }

    fn snapshot(raster: &mut CanvasRaster, id: u64) -> ImageData {
        let (image, filler) = ImageData::pending(SIZE);
        raster.send(vec![Item::Snapshot { id, filler }], false);
        image
    }

    fn read(image: &ImageData) -> Vec<u8> {
        assert!(image.wait_ready(), "the pixels of {image:?} came");
        image.as_bytes().to_vec()
    }

    #[test]
    fn the_main_thread_waits_past_either_limit() {
        let mut state = BacklogState::default();
        // A batch past the limit on its own goes when nothing is queued.
        assert!(!state.full(MAX_QUEUED_OPS + 1, false));
        state.ops = 1;
        assert!(!state.full(MAX_QUEUED_OPS - 1, false));
        assert!(state.full(MAX_QUEUED_OPS, false));
        // Frames go by how many are behind, not by the ops queued.
        assert!(!state.full(0, true));
        state.frames = MAX_FRAMES_BEHIND - 1;
        assert!(!state.full(0, true));
        state.frames = MAX_FRAMES_BEHIND;
        assert!(state.full(0, true));
        state.frames = 0;
        state.ops = MAX_QUEUED_OPS;
        assert!(!state.full(MAX_QUEUED_OPS, true));
    }

    /// Nobody waits for a thread that is gone.
    #[test]
    fn a_closed_backlog_takes_any_batch() {
        let backlog = Backlog::default();
        backlog.add(MAX_QUEUED_OPS, false);
        backlog.close();
        backlog.add(MAX_QUEUED_OPS, false);
        for _ in 0..=MAX_FRAMES_BEHIND {
            backlog.add(0, true);
        }
    }

    /// What is sent is drawn in order, on the thread, pixels written
    /// between the draws too; a snapshot keeps the pixels it was made of,
    /// the bitmap drawn on a copy after.
    #[test]
    fn a_bitmap_is_drawn_in_order_and_its_snapshots_copied_on_write() {
        let draws = raster::draws_into_for_testing();
        let mut raster = CanvasRaster::default();
        let (_resource, id) = bitmap(&mut raster);
        let empty = snapshot(&mut raster, id);
        raster.send(
            vec![Item::Draw {
                id,
                ops: fill(Color::rgb(255, 0, 0)),
            }],
            false,
        );
        let red = snapshot(&mut raster, id);
        let mut ops = vec![PaintOp::WritePixels {
            x: 1,
            y: 0,
            size: Size::new(1, 1),
            pixels: Arc::from([0, 0, 255, 255]),
        }];
        ops.extend(fill(Color::rgb(0, 255, 0)));
        raster.send(vec![Item::Draw { id, ops }], false);
        let green = snapshot(&mut raster, id);
        assert_eq!(read(&empty), [0; 8]);
        assert_eq!(read(&red), [255, 0, 0, 255, 0, 0, 0, 0]);
        assert_eq!(read(&green), [0, 255, 0, 255, 0, 0, 255, 255]);
        assert_eq!(raster::draws_into_for_testing(), draws, "not drawn here");
        assert_eq!(raster.batches_sent_for_testing(), 6);
    }

    /// A bitmap draws a snapshot of another, and of itself, as they were
    /// when it was made: what is sent only refers to what was sent before.
    #[test]
    fn a_bitmap_draws_snapshots_as_they_were_made() {
        let mut raster = CanvasRaster::default();
        let (_a, a) = bitmap(&mut raster);
        let (_b, b) = bitmap(&mut raster);
        raster.send(
            vec![Item::Draw {
                id: a,
                ops: fill(Color::rgb(255, 0, 0)),
            }],
            false,
        );
        let red = snapshot(&mut raster, a);
        let draw = |image: &ImageData, x| PaintOp::DrawImage {
            image: image.clone(),
            src: None,
            dst: RectF::new(x, 0.0, 2.0, 1.0),
            filter: FilterQuality::None,
            flags: None,
        };
        raster.send(
            vec![
                Item::Draw {
                    id: b,
                    ops: vec![draw(&red, 0.0)],
                },
                // Itself, moved right, over what it had cleared.
                Item::Draw {
                    id: a,
                    ops: vec![
                        PaintOp::ClearRect {
                            rect: RectF::new(0.0, 0.0, 2.0, 1.0),
                        },
                        draw(&red, 1.0),
                    ],
                },
            ],
            false,
        );
        let (b, a) = (snapshot(&mut raster, b), snapshot(&mut raster, a));
        assert_eq!(read(&b), [255, 0, 0, 255, 0, 0, 0, 0]);
        assert_eq!(read(&a), [0, 0, 0, 0, 255, 0, 0, 255]);
        assert_eq!(read(&red), [255, 0, 0, 255, 0, 0, 0, 0]);
    }

    /// A bitmap starts as the pixels it had on the main thread, or all its
    /// background.
    #[test]
    fn a_bitmap_starts_with_its_pixels_or_background() {
        let mut raster = CanvasRaster::default();
        let [moved, black] = [Some(vec![1, 2, 3, 4, 5, 6, 7, 8]), None].map(|pixels| {
            let resource = raster.new_resource();
            raster.send(
                vec![Item::Create {
                    id: resource.id(),
                    size: SIZE,
                    opaque: true,
                    background: [0, 0, 0, 255],
                    pixels,
                }],
                false,
            );
            snapshot(&mut raster, resource.id())
        });
        assert_eq!(read(&moved), [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(read(&black), [0, 0, 0, 255, 0, 0, 0, 255]);
    }

    /// A bitmap no context holds is let go of: what is sent to it after is
    /// dropped, a snapshot's pixels never coming. One held is kept.
    #[test]
    fn a_bitmap_no_context_holds_is_let_go_of() {
        let mut raster = CanvasRaster::default();
        let (held, kept) = bitmap(&mut raster);
        let (resource, gone) = bitmap(&mut raster);
        assert!(raster.releases().is_empty());
        drop(resource);
        let released = raster.releases();
        assert!(matches!(released[..], [Item::Release { id }] if id == gone));
        raster.send(released, true);
        assert!(raster.releases().is_empty(), "once");
        assert!(!snapshot(&mut raster, gone).wait_ready());
        assert!(snapshot(&mut raster, kept).wait_ready());
        assert_eq!(held.id(), kept);
    }

    /// One that is drawn there, however large.
    const ON: GpuRasterClientMsg = GpuRasterClientMsg::On {
        image_bytes: 0,
        canvas_bytes: 1 << 30,
    };

    /// With a GPU process that says that it draws canvases: what it is sent is counted, and
    /// nothing is drawn of it, as there is no room on the way. All that is read there is
    /// lost.
    pub(crate) fn on_gpu() -> (CanvasRaster, Arc<GpuCanvases>, Arc<Mutex<usize>>) {
        on_gpu_that_has(|_, _| None)
    }

    /// One whose canvases have what `read` says; and how much was sent for what is drawn.
    pub(crate) fn on_gpu_that_has(
        read: impl Fn(CanvasRead, Size) -> Option<Vec<u8>> + Send + Sync + 'static,
    ) -> (CanvasRaster, Arc<GpuCanvases>, Arc<Mutex<usize>>) {
        let sent = Arc::new(Mutex::new(0));
        let count = sent.clone();
        let link = GpuRasterLink::new(
            move |msg| {
                let draws = !matches!(msg.msg, GpuRasterMsg::DestroyPicture(_));
                *count.lock().unwrap() += usize::from(draws);
                Ok(())
            },
            |_| Err(NoRegion::Gone),
        );
        let canvases = GpuCanvases::new(link, read, |_| None, || ());
        canvases.told(ON);
        (CanvasRaster::new(Some(canvases.clone())), canvases, sent)
    }

    /// What shows a canvas.
    pub(crate) const ELEMENT: NodeId = NodeId::from_raw(7);

    const WANTED: Wanted = Wanted {
        by: CanvasOf::Element(ELEMENT),
        with_its_images: false,
    };

    /// The least size that the GPU process draws.
    const ON_GPU: Size = Size::new(128, 128);

    /// A bitmap of that size, blue where nothing is drawn.
    const INFO: BitmapInfo = BitmapInfo {
        size: ON_GPU,
        opaque: false,
        background: [0, 0, 255, 255],
    };

    /// What a bitmap has there is let go of with its context, and the thread hears nothing
    /// of that, which has none.
    #[test]
    fn a_bitmap_the_gpu_has_goes_with_its_context() {
        let (mut raster, canvases, _) = on_gpu();
        canvases.told(GpuRasterClientMsg::On {
            image_bytes: 0,
            canvas_bytes: 128 * 128 * 4 * CANVAS_PICTURES as u64,
        });
        let resource = raster.new_resource_on_gpu(WANTED, ON_GPU).unwrap();
        assert!(raster.new_resource_on_gpu(WANTED, ON_GPU).is_none());
        assert!(raster.releases().is_empty());
        assert!(raster.new_resource_on_gpu(WANTED, ON_GPU).is_none());
        drop(resource);
        assert!(raster.releases().is_empty());
        assert!(raster.new_resource_on_gpu(WANTED, ON_GPU).is_some());
        assert!(
            CanvasRaster::default()
                .new_resource_on_gpu(WANTED, ON_GPU)
                .is_none()
        );
    }

    /// The thread gives the GPU process what it is to draw in its turn: after what was sent
    /// before it, whose snapshots it may draw, and before what is sent after.
    #[test]
    fn what_the_gpu_draws_is_sent_there_in_order() {
        let (mut raster, _, sent) = on_gpu();
        let (_resource, on_thread) = bitmap(&mut raster);
        let there = raster.new_resource_on_gpu(WANTED, ON_GPU).unwrap();
        let mut items = Vec::new();
        let draw = |raster: &mut CanvasRaster, items: &mut _| {
            raster.draw(there.id(), fill(Color::BLACK), INFO, WANTED, items);
        };
        let pause = |items: &mut Vec<Item>| {
            let (resume, paused) = mpsc::channel();
            items.push(Item::Pause(paused));
            resume
        };
        let before = pause(&mut items);
        draw(&mut raster, &mut items);
        let (image, filler) = ImageData::pending(SIZE);
        items.push(Item::Snapshot {
            id: on_thread,
            filler,
        });
        let after = pause(&mut items);
        draw(&mut raster, &mut items);
        raster.send(items, true);
        assert_eq!(*sent.lock().unwrap(), 0);
        before.send(()).unwrap();
        assert!(image.wait_ready());
        let one = *sent.lock().unwrap();
        assert!(one > 0);
        after.send(()).unwrap();
        raster.wait_for_idle_for_testing();
        assert!(*sent.lock().unwrap() > one);
    }

    /// A snapshot of what the GPU process has stays there, and nothing has the thread read
    /// it: unless there is no room for it to be kept.
    #[test]
    fn a_snapshot_of_what_the_gpu_has_stays_there() {
        let (mut raster, canvases, _) = on_gpu_that_has(|read, _| panic!("{read:?}"));
        let bytes = 128 * 128 * 4;
        canvases.told(GpuRasterClientMsg::On {
            image_bytes: 0,
            canvas_bytes: bytes * (CANVAS_PICTURES as u64 + 1),
        });
        let there = raster.new_resource_on_gpu(WANTED, ON_GPU).unwrap();
        let mut items = Vec::new();
        let id = there.id();
        raster.draw(id, fill(Color::BLACK), INFO, WANTED, &mut items);
        let snapshot = raster.snapshot(id, INFO, &mut items);
        assert!(snapshot.is_on_gpu() && items.len() == 1);
        let another = raster.snapshot(id, INFO, &mut items);
        assert!(!another.is_on_gpu());
        assert!(matches!(items[1..], [Item::SnapshotOfGpu { .. }]));
    }

    /// What the GPU process drew last is presented, on the same canvas each time, if there is
    /// any that isn't lost. What was presented is one frame, whoever sends it, though nothing
    /// else is to be sent with it: nobody goes on for long with more of them to be drawn.
    #[test]
    fn a_bitmap_is_presented_past_its_page() {
        let (mut raster, canvases, _) = on_gpu();
        let there = raster.new_resource_on_gpu(WANTED, ON_GPU).unwrap();
        let id = there.id();
        assert!(raster.present(id, None).is_none(), "nothing is drawn");
        let on_thread = raster.new_resource();
        assert!(raster.present(on_thread.id(), None).is_none());
        let resume = pause(&mut raster);
        let frames = |raster: &CanvasRaster| raster.backlog_for_testing().1;
        raster.end_task();
        raster.send(Vec::new(), true);
        assert_eq!(frames(&raster), 0);

        let draw = |raster: &mut CanvasRaster| {
            let mut items = Vec::new();
            raster.draw(id, fill(Color::BLACK), INFO, WANTED, &mut items);
            raster.send(items, false);
        };
        draw(&mut raster);
        let on = raster.present(id, None).unwrap();
        assert!(on.image().unwrap().is_on_gpu());
        raster.send(Vec::new(), false);
        assert_eq!(frames(&raster), 0);
        raster.end_task();
        assert_eq!(frames(&raster), 1);
        raster.end_task();
        assert_eq!(frames(&raster), 1, "it was presented once");
        draw(&mut raster);
        let again = raster.present(id, Some(&*on)).unwrap();
        assert_eq!(again.id(), on.id());
        assert_ne!(raster.present(id, None).unwrap().id(), on.id());
        raster.send(Vec::new(), true);
        assert_eq!(frames(&raster), 2);
        drop(resume);

        canvases.told(GpuRasterClientMsg::Off);
        assert!(raster.present(id, Some(&*on)).is_none());
        assert!(on.image().is_none());
    }

    /// So is an image that it has of any canvas, as it is. That is a frame too, but of nothing
    /// if nobody has anything drawn here.
    #[test]
    fn an_image_is_presented_past_its_page() {
        let (mut raster, canvases, _) = on_gpu();
        let there = raster.new_resource_on_gpu(WANTED, ON_GPU).unwrap();
        let resume = pause(&mut raster);
        let mut items = Vec::new();
        raster.draw(there.id(), fill(Color::BLACK), INFO, WANTED, &mut items);
        let image = raster.snapshot(there.id(), INFO, &mut items);
        raster.send(items, false);
        let frames = |raster: &CanvasRaster| raster.backlog_for_testing().1;
        let on = raster.present_image(&image, None).unwrap();
        assert_eq!(on.image().as_ref(), Some(&image));
        raster.end_task();
        assert_eq!(frames(&raster), 1);
        let again = raster.present_image(&image, Some(&*on)).unwrap();
        assert_eq!(again.id(), on.id());

        let mut other = CanvasRaster::new(Some(canvases.clone()));
        assert!(other.present_image(&image, None).is_some());
        let batches = other.batches_sent;
        other.end_task();
        assert_eq!(other.batches_sent, batches);
        drop(resume);

        let in_memory = ImageData::decoded(Size::new(1, 1), vec![0; 4]);
        assert!(raster.present_image(&in_memory, None).is_none());
        canvases.told(GpuRasterClientMsg::Off);
        assert!(raster.present_image(&image, Some(&*on)).is_none());
        assert!(on.image().is_none());
        assert!(
            CanvasRaster::default()
                .present_image(&image, None)
                .is_none()
        );
    }

    /// What the GPU process has of a bitmap is read there, after it was sent what that is
    /// drawn by: of the last picture, which doesn't come if that is lost. One that was never
    /// drawn on is its background.
    #[test]
    fn a_bitmap_the_gpu_has_is_read_there() {
        let (told, reads) = mpsc::channel();
        let told = Mutex::new(told);
        let sent = Arc::new(Mutex::new(None::<Arc<Mutex<usize>>>));
        let before = sent.clone();
        let (mut raster, _, count) = on_gpu_that_has(move |read, size| {
            let sent = *before.lock().unwrap().as_ref().unwrap().lock().unwrap();
            told.lock().unwrap().send((read, size, sent)).unwrap();
            let is_first = sent == 1;
            is_first.then(|| vec![7; size.checked_byte_size().unwrap()])
        });
        *sent.lock().unwrap() = Some(count.clone());
        let there = raster.new_resource_on_gpu(WANTED, ON_GPU).unwrap();
        let id = there.id();
        let read = |raster: &mut CanvasRaster, mut items: Vec<Item>| {
            let snapshot = raster.snapshot(id, INFO, &mut items);
            raster.send(items, false);
            snapshot.wait_ready().then(|| snapshot.as_bytes().to_vec())
        };
        let all = |pixel: [u8; 4]| pixel.repeat(128 * 128);
        assert!(read(&mut raster, Vec::new()) == Some(all(INFO.background)));
        assert!(reads.try_recv().is_err());
        for (is, had) in [(1, Some(all([7; 4]))), (2, None)] {
            let mut items = Vec::new();
            raster.draw(id, fill(Color::BLACK), INFO, WANTED, &mut items);
            let Some(Texture::Image { image, .. }) = raster.texture(id) else {
                panic!("it is drawn");
            };
            assert!(read(&mut raster, items) == had);
            let (of, size, sent) = reads.try_recv().unwrap();
            let first = CanvasRead {
                picture: image.mailbox(),
                from: 0,
            };
            assert_eq!((of, size), (first, ON_GPU));
            assert_eq!(sent, is, "what it is drawn by was sent before");
        }
    }

    /// A bitmap that the thread has goes to the GPU process with its pixels, the next time
    /// that it is drawn on once that draws canvases. The thread has none after.
    #[test]
    fn a_bitmap_goes_from_the_thread_to_the_gpu() {
        let (mut raster, canvases, _) = on_gpu_that_has(|_, _| Some(vec![7; 128 * 128 * 4]));
        canvases.told(GpuRasterClientMsg::Off);
        let resource = raster.new_resource();
        let id = resource.id();
        let create = Item::Create {
            id,
            size: ON_GPU,
            opaque: false,
            background: INFO.background,
            pixels: None,
        };
        raster.send(vec![create], false);
        let draw = |raster: &mut CanvasRaster| {
            let mut items = Vec::new();
            raster.draw(id, fill(Color::BLACK), INFO, WANTED, &mut items);
            assert_eq!(items.len(), 1);
            items.remove(0)
        };
        assert!(matches!(draw(&mut raster), Item::Draw { .. }));
        assert!(raster.texture(id).is_none());
        canvases.told(ON);
        let moves = draw(&mut raster);
        let Item::MoveToGpu { id: moved, canvas } = &moves else {
            panic!("it stays");
        };
        assert!(*moved == id && canvas.over.is_none());
        assert!(raster.texture(id).is_some());
        raster.send(vec![moves], false);
        let draws = draw(&mut raster);
        assert!(matches!(&draws, Item::DrawOnGpu(canvas) if canvas.over.is_some()));
        assert!(!snapshot(&mut raster, id).wait_ready(), "the thread has it");
        let mut items = vec![draws];
        let there = raster.snapshot(id, INFO, &mut items);
        raster.send(items, false);
        assert!(read(&there) == [7; 128 * 128 * 4]);
        assert_eq!(resource.id(), id);
    }

    /// What it had is under what it is then drawn with.
    #[test]
    fn a_bitmap_that_is_moved_keeps_its_pixels() {
        let (mut raster, _, _) = on_gpu();
        let there = raster.new_resource_on_gpu(WANTED, ON_GPU).unwrap();
        let mut items = Vec::new();
        raster.draw(there.id(), fill(Color::BLACK), INFO, WANTED, &mut items);
        let Some(Item::DrawOnGpu(canvas)) = items.pop() else {
            panic!("the GPU has it");
        };
        let bitmap = Bitmap {
            size: SIZE,
            opaque: false,
            pixels: Arc::new(vec![1, 2, 3, 4, 5, 6, 7, 8]),
        };
        let mut bitmaps = HashMap::from([(3, bitmap)]);
        let moves = Item::MoveToGpu { id: 3, canvas };
        let Ok(CanvasToDraw { ops, .. }) = for_gpu(moves, &mut bitmaps) else {
            panic!("the thread's");
        };
        assert!(bitmaps.is_empty());
        let write = PaintOp::WritePixels {
            x: 0,
            y: 0,
            size: SIZE,
            pixels: [1, 2, 3, 4, 5, 6, 7, 8].into(),
        };
        assert_eq!(ops[0], write);
        assert_eq!(ops[1..], fill(Color::BLACK));
    }

    /// A small one is the thread's till it is drawn with what the GPU process has, and that
    /// process's from then on, whatever it is drawn with.
    #[test]
    fn a_small_bitmap_goes_to_the_gpu_for_its_images() {
        let (mut raster, _, _) = on_gpu();
        let with_its_images = Wanted {
            with_its_images: true,
            ..WANTED
        };
        assert!(raster.new_resource_on_gpu(WANTED, SIZE).is_none());
        let made = raster.new_resource_on_gpu(with_its_images, SIZE);
        assert!(made.is_some());
        let resource = raster.new_resource();
        let info = BitmapInfo { size: SIZE, ..INFO };
        let mut draw = |wanted| {
            let mut items = Vec::new();
            raster.draw(resource.id(), fill(Color::BLACK), info, wanted, &mut items);
            items.pop().unwrap()
        };
        assert!(matches!(draw(WANTED), Item::Draw { .. }));
        assert!(matches!(draw(with_its_images), Item::MoveToGpu { .. }));
        assert!(matches!(draw(WANTED), Item::DrawOnGpu(_)));
    }

    /// What it is to draw counts as what the thread is.
    #[test]
    fn what_the_gpu_is_to_draw_is_in_the_backlog() {
        let (mut raster, _, _) = on_gpu();
        let there = raster.new_resource_on_gpu(WANTED, ON_GPU).unwrap();
        let resume = pause(&mut raster);
        let mut items = Vec::new();
        raster.draw(there.id(), fill(Color::BLACK), INFO, WANTED, &mut items);
        raster.send(items, false);
        assert_eq!(raster.backlog_for_testing(), (2, 0));
        drop(resume);
    }

    /// The thread held until the sender returned is dropped (or told to go
    /// on).
    pub(crate) fn pause(raster: &mut CanvasRaster) -> Sender<()> {
        let (resume, paused) = mpsc::channel();
        raster.send(vec![Item::Pause(paused)], false);
        resume
    }

    /// What is sent counts until it is drawn: a script's batch by its ops,
    /// a frame's as a frame.
    #[test]
    fn what_is_sent_counts_until_drawn() {
        let mut raster = CanvasRaster::default();
        let (_resource, id) = bitmap(&mut raster);
        let resume = pause(&mut raster);
        let red = fill(Color::rgb(255, 0, 0));
        raster.send(
            vec![Item::Draw {
                id,
                ops: red.clone(),
            }],
            false,
        );
        raster.send(vec![Item::Draw { id, ops: red }], true);
        assert_eq!(raster.backlog_for_testing(), (2, 1));
        resume.send(()).unwrap();
        raster.wait_for_idle_for_testing();
        assert_eq!(raster.backlog_for_testing(), (0, 0));
    }

    /// A frame past `MAX_FRAMES_BEHIND` waits for the oldest to be drawn.
    #[test]
    fn a_frame_too_far_ahead_waits() {
        let mut raster = CanvasRaster::default();
        let (_resource, id) = bitmap(&mut raster);
        let resume = pause(&mut raster);
        for _ in 0..MAX_FRAMES_BEHIND {
            raster.send(
                vec![Item::Draw {
                    id,
                    ops: Vec::new(),
                }],
                true,
            );
        }
        let resumed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let resumer = std::thread::spawn({
            let resumed = resumed.clone();
            move || {
                // Late enough that the next frame is waiting by then.
                std::thread::sleep(std::time::Duration::from_millis(50));
                resumed.store(true, std::sync::atomic::Ordering::SeqCst);
                resume.send(()).unwrap();
            }
        });
        raster.send(
            vec![Item::Draw {
                id,
                ops: Vec::new(),
            }],
            true,
        );
        assert!(
            resumed.load(std::sync::atomic::Ordering::SeqCst),
            "sent before the thread went on"
        );
        resumer.join().unwrap();
    }

    /// A thread that panicked is waited for by nobody: what is sent after
    /// is dropped, a snapshot's pixels never coming.
    #[test]
    fn a_thread_that_panicked_is_waited_for_by_nobody() {
        let mut raster = CanvasRaster::default();
        let (_resource, id) = bitmap(&mut raster);
        // Never resumed: it panics.
        drop(pause(&mut raster));
        for _ in 0..=MAX_FRAMES_BEHIND {
            raster.send(
                vec![Item::Draw {
                    id,
                    ops: Vec::new(),
                }],
                true,
            );
        }
        assert!(!snapshot(&mut raster, id).wait_ready());
    }

    /// What was sent is drawn though its window is closed before it was: another may have an
    /// image of it.
    #[test]
    fn what_was_sent_is_drawn_though_its_window_is_closed() {
        let (mut raster, _, sent) = on_gpu();
        let (_resource, id) = bitmap(&mut raster);
        let there = raster.new_resource_on_gpu(WANTED, ON_GPU).unwrap();
        let resume = pause(&mut raster);
        let ops = fill(Color::rgb(255, 0, 0));
        raster.send(vec![Item::Draw { id, ops }], false);
        let red = snapshot(&mut raster, id);
        let mut items = Vec::new();
        raster.draw(there.id(), fill(Color::BLACK), INFO, WANTED, &mut items);
        let _image = raster.snapshot(there.id(), INFO, &mut items);
        raster.send(items, false);

        // The thread goes on once the window is closing, which would be heard at once if what
        // is queued weren't to be drawn.
        let backlog = raster.thread.as_ref().expect("started").backlog.clone();
        let resumer = std::thread::spawn(move || {
            let start = Instant::now();
            while !backlog.state().closed && start.elapsed() < Duration::from_millis(50) {
                std::thread::yield_now();
            }
            resume.send(()).unwrap();
        });
        assert_eq!(*sent.lock().unwrap(), 0);
        drop(raster);
        resumer.join().unwrap();
        assert_eq!(read(&red), [255, 0, 0, 255, 0, 0, 0, 0]);
        assert!(*sent.lock().unwrap() > 0);
    }
}
