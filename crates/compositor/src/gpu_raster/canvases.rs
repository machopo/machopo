//! 2D canvases of a renderer process that the GPU process draws (Chromium's
//! accelerated `CanvasResourceProvider`s, whose paint ops all go by the process's
//! one shared context's `RasterInterface`): what each recorded is a picture of its
//! own there, a shared image as a tile is, drawn over the canvas's last.
//!
//! Whatever thread has a canvas records it. The canvases of a process share what
//! they are recorded with, so that there is one glyph cache and one set of images of
//! theirs in the GPU process, and one thread records at a time.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};

use compositor_paint::PaintOp;
use gfx::Size;
use protocol::gpu_raster::{
    BatchTile, CanvasRead, DrawnOver, GpuRasterClientMsg, MAX_BATCH_TILES, MAX_CANVAS_PIXELS,
    PictureUnder, RasterRecorder,
};
use protocol::viz::{CANVAS_PICTURES, CANVASES_PER_PROCESS, FrameSinkId, MAX_TEXTURE_SIZE};
use raster::{CanvasDrawing, NotRecorded, RasterCache};

use super::{GpuRasterLink, Recording};
use crate::shared_image::ToCome;
use crate::{ClientSharedImage, SharedImages};

#[cfg(test)]
mod tests;

/// The least a canvas covers, in pixels, for the GPU to draw it (as in Firefox, by its
/// `gfx.canvas.accelerated.min-size`; Chromium has no least on the desktop): for less,
/// a layer of its own costs more than the CPU takes to draw it.
const LEAST_PIXELS: u64 = 128 * 128;

/// The most bytes of a canvas's pixels that go to the GPU process as one image.
const MAX_WRITTEN_BYTES: usize = 8 << 20;

/// What the canvases of a renderer process are drawn by in the GPU process, for every
/// thread that has some.
pub struct GpuCanvases {
    link: GpuRasterLink,
    read: Box<dyn Fn(CanvasRead, Size) -> Option<Vec<u8>> + Send + Sync>,
    on_lost: Box<dyn Fn() + Send + Sync>,
    state: Mutex<State>,
    /// What they are recorded with. None: the next batch begins anew there.
    recording: Mutex<Option<Recorded>>,
}

#[derive(Default)]
struct State {
    /// How many bytes of images the GPU process keeps for them.
    image_bytes: usize,
    /// How many bytes their pictures may take there: none, and it draws none.
    most_bytes: u64,
    /// What the pictures of those that there are may take.
    used_bytes: u64,
    canvases: usize,
    /// How many times all that was there was lost.
    lost: u64,
}

struct Recorded {
    recording: Recording,
    /// [`State::lost`] as it began.
    lost: u64,
}

impl GpuCanvases {
    /// None is drawn there till the GPU process that `link` goes to says so. `read` gives
    /// the pixels of a picture so large there, the rows from that on, in order with what
    /// `link` sends: it waits for them. `on_lost` is called each time some are lost
    /// ([`GpuCanvas::is_lost`]), by the thread that tells: it is not to wait.
    pub fn new(
        link: GpuRasterLink,
        read: impl Fn(CanvasRead, Size) -> Option<Vec<u8>> + Send + Sync + 'static,
        on_lost: impl Fn() + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            link,
            read: Box::new(read),
            on_lost: Box::new(on_lost),
            state: Mutex::default(),
            recording: Mutex::default(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn recording(&self) -> MutexGuard<'_, Option<Recorded>> {
        self.recording
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The GPU process says whether it draws canvases. It has none of those it had. The
    /// compositor tells what it hears
    /// ([`CompositorReceiver::draw_canvases_by`](crate::CompositorReceiver::draw_canvases_by)).
    pub fn told(&self, msg: GpuRasterClientMsg) {
        let mut state = self.state();
        (state.image_bytes, state.most_bytes) = match msg {
            GpuRasterClientMsg::On {
                image_bytes,
                canvas_bytes,
            } => {
                let image_bytes = usize::try_from(image_bytes).unwrap_or(usize::MAX);
                (image_bytes, canvas_bytes)
            }
            GpuRasterClientMsg::Off => (0, 0),
        };
        self.lose_all(state);
    }

    /// What the process had on the GPU is lost, its canvases' pictures with it.
    pub(crate) fn lost_context(&self) {
        self.lose_all(self.state());
    }

    fn lose_all(&self, mut state: MutexGuard<'_, State>) {
        state.lost = state.lost.saturating_add(1);
        let are_any_lost = state.canvases > 0;
        drop(state);
        self.let_go_if_unused();
        if are_any_lost {
            (self.on_lost)();
        }
    }

    /// What they are recorded with goes, here and in the GPU process, if there is no
    /// canvas, or it was lost. Whoever changes either calls this after, and never waits:
    /// so does the one that has it now, once it doesn't.
    fn let_go_if_unused(&self) {
        let mut last = None;
        loop {
            let now = {
                let state = self.state();
                (state.lost, state.canvases == 0)
            };
            if last.replace(now) == Some(now) {
                return;
            }
            let mut recording = match self.recording.try_lock() {
                Ok(recording) => recording,
                Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
                Err(TryLockError::WouldBlock) => return,
            };
            let (lost, is_unused) = now;
            let unused = recording.take_if(|recorded| is_unused || recorded.lost != lost);
            if let Some(Recorded { recording, .. }) = unused {
                recording.let_go(&self.link);
            }
        }
    }
}

/// The way there for the canvases of one local root, whose pictures are images of
/// its frames' sink.
#[derive(Clone)]
pub struct CanvasSink {
    canvases: Arc<GpuCanvases>,
    images: Arc<SharedImages>,
    sink: FrameSinkId,
}

impl CanvasSink {
    pub fn new(canvases: Arc<GpuCanvases>, images: Arc<SharedImages>, sink: FrameSinkId) -> Self {
        Self {
            canvases,
            images,
            sink,
        }
    }

    /// A canvas of `size` for the GPU process to draw. `None` if it is to be drawn on
    /// the CPU: the GPU process draws none, or none so small or so large, or there is
    /// no room for its pictures.
    pub fn canvas(&self, size: Size) -> Option<GpuCanvas> {
        let pixels = u64::from(size.width).saturating_mul(size.height.into());
        if pixels < LEAST_PIXELS || size.width.max(size.height) > MAX_TEXTURE_SIZE {
            return None;
        }
        let bytes = size.checked_byte_size()?.checked_mul(CANVAS_PICTURES)?;
        let bytes = u64::try_from(bytes).ok()?;
        let mut state = self.canvases.state();
        let used = state.used_bytes.saturating_add(bytes);
        if used > state.most_bytes || state.canvases >= CANVASES_PER_PROCESS {
            return None;
        }
        state.used_bytes = used;
        state.canvases = state.canvases.saturating_add(1);
        Some(GpuCanvas {
            sink: self.clone(),
            size,
            lost: state.lost,
            room: Arc::new(Room {
                bytes,
                canvases: self.canvases.clone(),
            }),
        })
    }

    /// Has the GPU process draw `canvases`, each as its next picture: in batches, each
    /// sent before the next is recorded. Those that can't be sent are left as nothing:
    /// they are lost, or soon will be. For the thread that has them drawn, in the order
    /// that they are to be.
    pub fn draw(&self, canvases: Vec<CanvasToDraw>, cache: &RasterCache) {
        if canvases.is_empty() {
            return;
        }
        let _span = trace_event::trace_event!("CanvasSink::Draw", canvases = canvases.len());
        tracing::debug!(canvases_on_gpu = canvases.len(), "canvases drawn");
        self.draw_all(canvases.into_iter().map(Job::new).collect(), cache);
        self.canvases.let_go_if_unused();
    }

    /// The pixels of `picture`, which [`Self::draw`] had drawn with a size of `size`:
    /// premultiplied RGBA8, tightly packed. `None` if it is lost. Waits for the GPU, so
    /// it isn't for the main thread nor the compositor's.
    pub fn read(&self, picture: &ClientSharedImage, size: Size) -> Option<Vec<u8>> {
        let first = CanvasRead {
            sink: self.sink,
            picture: picture.mailbox(),
            from: 0,
        };
        (self.canvases.read)(first, size)
    }

    fn draw_all(&self, mut jobs: VecDeque<Job>, cache: &RasterCache) {
        let mut recorded = self.canvases.recording();
        loop {
            let (image_bytes, lost) = {
                let state = self.canvases.state();
                (state.image_bytes, state.lost)
            };
            // Nothing is to build on what was lost.
            if let Some(last) = recorded.take_if(|last| last.lost != lost) {
                last.recording.let_go(&self.canvases.link);
            }
            jobs.retain(|job| job.picture.lost == lost);
            if jobs.is_empty() {
                return;
            }
            let Recorded { recording, .. } = recorded.get_or_insert_with(|| Recorded {
                recording: Recording::new(RasterRecorder::Canvases, image_bytes),
                lost,
            });
            match self.record(recording, &mut jobs, cache) {
                Ok(()) => recording.recorder.let_go_of_sent(cache),
                Err(Stopped::Broken) => {
                    if let Some(broken) = recorded.take() {
                        broken.recording.let_go(&self.canvases.link);
                    }
                }
                Err(Stopped::NotSent) => {
                    *recorded = None;
                    return;
                }
            }
        }
    }

    /// Records `jobs`, and sends them: those that are done are gone from there.
    fn record(
        &self,
        recording: &mut Recording,
        jobs: &mut VecDeque<Job>,
        cache: &RasterCache,
    ) -> Result<(), Stopped> {
        // Of the first of them, in order.
        let mut batch = Batch::default();
        while let Some(job) = jobs.get_mut(batch.pictures.len()) {
            // What it is drawn over is to be there first.
            if job.over.as_ref().is_some_and(|over| batch.has(over)) {
                self.send(recording, jobs, &mut batch)?;
                continue;
            }
            let end = job.end();
            let drawing = CanvasDrawing {
                ops: &job.ops,
                part: job.start..end,
                size: job.size,
                opaque: job.opaque,
                has_picture: job.over.is_some(),
            };
            let recorded = match batch.next(job.size) {
                Some(target) => recording.recorder.record_canvas(target, &drawing, cache),
                None => Err(NotRecorded::BatchFull),
            };
            match recorded {
                Ok(under) => {
                    let under = job.over.as_ref().zip(under);
                    let over = under.map_or(DrawnOver::Nothing, |(over, image)| {
                        let of = over.mailbox();
                        DrawnOver::Picture(PictureUnder { of, image })
                    });
                    let is_last = job.ends.len() == 1;
                    let picture = if is_last {
                        job.picture.image.clone()
                    } else {
                        self.images.drawn_in_viz(self.images.next_mailbox())
                    };
                    batch.push(picture, job.size, over);
                    if !is_last {
                        self.send(recording, jobs, &mut batch)?;
                    }
                }
                Err(NotRecorded::BatchFull) if !batch.pictures.is_empty() => {
                    self.send(recording, jobs, &mut batch)?;
                }
                Err(NotRecorded::TooLarge) if let Some(middle) = drawing.middle() => {
                    job.ends.push(middle);
                }
                // What it is over is there: this batch hasn't that.
                Err(NotRecorded::TooLarge | NotRecorded::CpuOnly)
                    if self.draw_rest_here(job, cache) => {}
                Err(why) => {
                    tracing::error!(?why, "some of a canvas isn't drawn");
                    if !job.leave_out() {
                        jobs.remove(batch.pictures.len());
                    }
                    if why == NotRecorded::Broken {
                        return Err(Stopped::Broken);
                    }
                }
            }
        }
        if !batch.pictures.is_empty() {
            self.send(recording, jobs, &mut batch)?;
        }
        Ok(())
    }

    /// Has the CPU draw all that is left of `job`, over what there is, which is read back
    /// for it, and the GPU process have the pixels: once, and not if they can't be read.
    /// For what is too much for a batch on its own, or an image larger than the GPU process
    /// keeps, which a canvas seldom has; the more so as this waits for the GPU.
    fn draw_rest_here(&self, job: &mut Job, cache: &RasterCache) -> bool {
        if job.is_drawn_here {
            return false;
        }
        let _span = trace_event::trace_event!("CanvasSink::DrawHere");
        let pixels = match &job.over {
            Some(over) => self.read(over, job.size),
            None => job.blank(),
        };
        let Some(mut pixels) = pixels else {
            return false;
        };
        let drawing = CanvasDrawing {
            ops: &job.ops,
            part: job.start..job.ops.len(),
            size: job.size,
            opaque: job.opaque,
            has_picture: job.over.is_some(),
        };
        drawing.draw_into(cache, &mut pixels);
        // No larger than an image may be there.
        let image_bytes = self.canvases.state().image_bytes;
        job.begin_with(&pixels, image_bytes.min(MAX_WRITTEN_BYTES));
        true
    }

    /// Sends `batch`, the pictures of the first of `jobs`: each is what that goes on
    /// over, or done, and then nobody waits for it any more.
    fn send(
        &self,
        recording: &mut Recording,
        jobs: &mut VecDeque<Job>,
        batch: &mut Batch,
    ) -> Result<(), Stopped> {
        let Batch {
            tiles, pictures, ..
        } = std::mem::take(batch);
        recording
            .send_batch(&self.canvases.link, self.sink, tiles)
            .map_err(|_| Stopped::NotSent)?;
        for (job, picture) in jobs.iter_mut().zip(pictures) {
            job.start = job.ends.pop().unwrap_or(job.start);
            job.over = Some(picture);
        }
        while jobs.front().is_some_and(|job| job.ends.is_empty()) {
            jobs.pop_front();
        }
        Ok(())
    }
}

/// Why no more is recorded.
enum Stopped {
    /// The recorder broke, with what it recorded since the last batch. What broke it
    /// is left out from now on.
    Broken,
    /// There is no GPU process that could draw it.
    NotSent,
}

/// The pictures recorded since the last batch.
#[derive(Default)]
struct Batch {
    tiles: Vec<BatchTile>,
    pictures: Vec<ClientSharedImage>,
    /// The pixels of all of them.
    pixels: usize,
}

impl Batch {
    /// Which one of `size` would be, if there is room for it.
    fn next(&self, size: Size) -> Option<u32> {
        let pixels = self.pixels.saturating_add(pixels_of(size));
        let has_room = self.tiles.len() < MAX_BATCH_TILES && pixels <= MAX_CANVAS_PIXELS;
        let next = u32::try_from(self.tiles.len()).ok();
        next.filter(|_| has_room)
    }

    fn has(&self, picture: &ClientSharedImage) -> bool {
        self.pictures.contains(picture)
    }

    fn push(&mut self, picture: ClientSharedImage, size: Size, over: DrawnOver) {
        self.pixels = self.pixels.saturating_add(pixels_of(size));
        self.tiles.push(BatchTile {
            mailbox: picture.mailbox(),
            size,
            over,
        });
        self.pictures.push(picture);
    }
}

fn pixels_of(size: Size) -> usize {
    let side = |side| usize::try_from(side).unwrap_or(usize::MAX);
    side(size.width).saturating_mul(side(size.height))
}

/// A canvas that is being drawn.
struct Job {
    picture: PictureToCome,
    size: Size,
    opaque: bool,
    ops: Vec<PaintOp>,
    /// What there is of it, by the ops before `start`.
    over: Option<ClientSharedImage>,
    start: usize,
    /// Where what is recorded at once ends, the next last: more than one if it is too
    /// much for a batch.
    ends: Vec<usize>,
    /// What is recorded are the pixels that the CPU drew.
    is_drawn_here: bool,
}

impl Job {
    fn new(canvas: CanvasToDraw) -> Self {
        let CanvasToDraw {
            picture,
            over,
            ops,
            opaque,
        } = canvas;
        Self {
            size: picture.size,
            picture,
            opaque,
            over,
            start: 0,
            ends: vec![ops.len()],
            ops,
            is_drawn_here: false,
        }
    }

    /// The pixels of one that nothing was drawn on, if there is the memory for them.
    fn blank(&self) -> Option<Vec<u8>> {
        let len = self.size.checked_byte_size()?;
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(len).ok()?;
        pixels.resize(len, 0);
        if self.opaque {
            for [_, _, _, alpha] in pixels.as_chunks_mut::<4>().0 {
                *alpha = u8::MAX;
            }
        }
        Some(pixels)
    }

    /// Begins anew with `pixels`, all of it, as the only thing to be recorded: in rows of
    /// no more than `most` bytes at a time.
    fn begin_with(&mut self, pixels: &[u8], most: usize) {
        let Size { width, .. } = self.size;
        let row = usize::try_from(width).map_or(usize::MAX, |width| width.saturating_mul(4));
        let rows = most.checked_div(row).unwrap_or(0).max(1);
        let mut y: u32 = 0;
        self.ops.clear();
        for pixels in pixels.chunks(rows.saturating_mul(row).max(1)) {
            let height = pixels.len().checked_div(row).unwrap_or(0);
            let height = u32::try_from(height).unwrap_or(u32::MAX);
            self.ops.push(PaintOp::WritePixels {
                x: 0,
                y,
                size: Size::new(width, height),
                pixels: pixels.into(),
            });
            y = y.saturating_add(height);
        }
        self.over = None;
        self.start = 0;
        self.ends = vec![self.ops.len()];
        self.is_drawn_here = true;
    }

    fn end(&self) -> usize {
        self.ends.last().copied().unwrap_or(self.start)
    }

    /// Goes on without what was to be recorded next, but for its matrix and clips: false,
    /// if that was nothing.
    fn leave_out(&mut self) -> bool {
        let end = self.end();
        if self.ends.len() > 1 {
            self.ends.pop();
        }
        std::mem::replace(&mut self.start, end) < end
    }
}

/// A 2D canvas that the GPU process draws: what its next pictures are made by.
pub struct GpuCanvas {
    sink: CanvasSink,
    size: Size,
    /// [`State::lost`] as it began.
    lost: u64,
    room: Arc<Room>,
}

impl GpuCanvas {
    /// Whether what it had is lost: no other picture is to be made by this.
    pub fn is_lost(&self) -> bool {
        self.sink.canvases.state().lost != self.lost
    }

    /// Its next picture, to be shown from now on, for the thread that has the canvas
    /// to have drawn: a frame that shows it waits till that is sent.
    pub fn next_picture(&self) -> (ClientSharedImage, PictureToCome) {
        let (image, to_come) = self.sink.images.to_come(self.room.clone());
        let picture = PictureToCome {
            image: image.clone(),
            size: self.size,
            lost: self.lost,
            _to_come: to_come,
        };
        (image, picture)
    }
}

/// What a canvas's pictures may take in the GPU process, given back with the last that
/// holds it: the canvas, or a picture that is shown after it is gone.
struct Room {
    bytes: u64,
    canvases: Arc<GpuCanvases>,
}

impl Drop for Room {
    fn drop(&mut self) {
        let mut state = self.canvases.state();
        state.used_bytes = state.used_bytes.saturating_sub(self.bytes);
        state.canvases = state.canvases.saturating_sub(1);
        drop(state);
        self.canvases.let_go_if_unused();
    }
}

/// A canvas's next picture, for the thread that has it drawn. Once this is gone,
/// nobody waits for the picture any more.
pub struct PictureToCome {
    image: ClientSharedImage,
    size: Size,
    /// [`State::lost`] as its canvas began.
    lost: u64,
    _to_come: ToCome,
}

/// A canvas to have drawn, by what it recorded.
pub struct CanvasToDraw {
    pub picture: PictureToCome,
    /// The one it had, if any.
    pub over: Option<ClientSharedImage>,
    pub ops: Vec<PaintOp>,
    /// Whether it has no alpha.
    pub opaque: bool,
}
