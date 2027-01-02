//! 2D canvases of a renderer process that the GPU process draws (Chromium's
//! accelerated `CanvasResourceProvider`s, whose paint ops all go by the process's
//! one shared context's `RasterInterface`): what each recorded is a picture of its
//! own there, a shared image as a tile is, drawn over the canvas's last.
//!
//! Whatever thread has a canvas records it. The canvases of a process share what
//! they are recorded with, so that there is one glyph cache and one set of images of
//! theirs in the GPU process, and one thread records at a time. Their pictures are the
//! process's too, and no local root's: what one of a page is drawn with may be another
//! page's, and longer than that is there.
//!
//! One canvas is drawn on another by its picture there ([`GpuCanvas::snapshot`]), which
//! the batch names: its pixels stay where they are. A thread that draws what another
//! has drawn waits till that is sent, before it takes its turn to record. Videos' pictures
//! that a decoder left there are named too ([`VideoOnGpu`]), and what WebGL drew is such a
//! picture once it is asked for ([`GpuCanvases::of_webgl`]). What a WebGL context makes a
//! texture of is such a picture too ([`GpuCanvases::for_webgl`]).
//!
//! What a worker draws is shown past its page ([`GpuCanvas::present`]): the thread that has
//! it drawn tells Viz that it is what the canvas shows, and the page's thread, which may be
//! busy, has no part in it.

use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, TryLockError};

use base::AtomicSequenceNumber;
use compositor_paint::PaintOp;
use gfx::{ImageData, Size, TextureBacking};
use protocol::gpu_raster::{
    BatchTile, CanvasRead, DrawnOver, GpuRasterClientMsg, GpuRasterMsg, LentPicture,
    MAX_BATCH_TILES, MAX_CANVAS_PIXELS, PictureForWebGl, PictureOfWebGl, PresentedCanvasId,
    PresentedPicture, RasterRecorder,
};
use protocol::viz::{
    CANVAS_IMAGES_PER_PROCESS, CANVAS_PICTURES, DecodedPictureId, MAX_TEXTURE_SIZE, Mailbox,
};
use protocol::webgl::{CanvasForWebGl, VideoConversion, WebGlPictureId};
use raster::{CanvasDrawing, LentImage, NotRecorded, RasterCache};

use super::{GpuRasterLink, NotSent, Recording};
use crate::shared_image::ToCome;
use crate::{ClientSharedImage, Texture};

#[cfg(test)]
mod tests;

/// The least a canvas covers, in pixels, for the GPU to draw it (as in Firefox, by its
/// `gfx.canvas.accelerated.min-size`; Chromium has no least on the desktop): for less,
/// a layer of its own costs more than the CPU takes to draw it.
const LEAST_PIXELS: u64 = 128 * 128;

/// The most bytes of a canvas's pixels that go to the GPU process as one image.
const MAX_WRITTEN_BYTES: usize = 8 << 20;

/// What the GPU process has an image as that is a video's picture, for canvases to be drawn
/// with it there.
pub struct VideoOnGpu {
    pub picture: DecodedPictureId,
    pub conversion: VideoConversion,
    /// Has its decoder not have it back. It goes once what is drawn with it is sent.
    pub held: Box<dyn Any + Send + Sync>,
}

/// What says what the GPU process has an image as, if it is a video's picture that is there.
type VideoOf = dyn Fn(&ImageData) -> Option<VideoOnGpu> + Send + Sync;

/// What the canvases of a renderer process are drawn by in the GPU process, for every
/// thread that has some.
pub struct GpuCanvases {
    link: GpuRasterLink,
    read: Box<dyn Fn(CanvasRead, Size) -> Option<Vec<u8>> + Send + Sync>,
    video: Box<VideoOf>,
    on_lost: Box<dyn Fn() + Send + Sync>,
    /// What their pictures are called there.
    mailboxes: AtomicSequenceNumber<u64>,
    /// What those are called that WebGL's textures are made of, each time.
    for_webgl: AtomicSequenceNumber<u64>,
    /// What those are called that are shown past their pages.
    presented: AtomicSequenceNumber<u64>,
    state: Mutex<State>,
    there: Mutex<There>,
}

#[derive(Default)]
struct State {
    /// How many bytes of images the GPU process keeps for them.
    image_bytes: usize,
    /// How many bytes their pictures may take there: none, and it draws none.
    most_bytes: u64,
    /// What the pictures of those that there are may take, and how many they may be.
    used_bytes: u64,
    used_images: usize,
    /// How many times all that was there was lost.
    lost: u64,
    /// What was there as it was lost last is called less than this.
    lost_before: u64,
    /// None of the process's pages is shown any more, and what the canvases are recorded with
    /// is there yet.
    is_to_go: bool,
}

/// What the GPU process has of them, for whoever records one.
#[derive(Default)]
struct There {
    /// What they are recorded with. None: the next batch begins anew.
    recording: Option<Recording>,
    /// [`State::lost`] as all of it began, and [`State::image_bytes`] since.
    lost: u64,
    image_bytes: usize,
}

impl There {
    /// What they are recorded with goes.
    fn let_go(&mut self, link: &GpuRasterLink) {
        if let Some(recording) = self.recording.take() {
            recording.let_go(link);
        }
    }
}

impl GpuCanvases {
    /// None is drawn there till the GPU process that `link` goes to says so. `read` gives
    /// the pixels of a picture so large there, the rows from that on, in order with what
    /// `link` sends: it waits for them. `video` says what an image is that is a video's
    /// picture, if that is there. `on_lost` is called each time some are lost
    /// ([`GpuCanvas::is_lost`]), by the thread that tells: it is not to wait.
    pub fn new(
        link: GpuRasterLink,
        read: impl Fn(CanvasRead, Size) -> Option<Vec<u8>> + Send + Sync + 'static,
        video: impl Fn(&ImageData) -> Option<VideoOnGpu> + Send + Sync + 'static,
        on_lost: impl Fn() + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            link,
            read: Box::new(read),
            video: Box::new(video),
            on_lost: Box::new(on_lost),
            mailboxes: AtomicSequenceNumber::<u64>::starting_at(1),
            for_webgl: AtomicSequenceNumber::<u64>::starting_at(1),
            presented: AtomicSequenceNumber::<u64>::starting_at(1),
            state: Mutex::default(),
            there: Mutex::default(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Room for `images` pictures of `size`, if there is: for a canvas, or for another
    /// that holds one. What is lost by then is lost for it too, which is told with it.
    fn room(self: &Arc<Self>, size: Size, images: usize) -> Option<(Room, u64)> {
        let bytes = size.checked_byte_size()?.checked_mul(images)?;
        let bytes = u64::try_from(bytes).ok()?;
        let mut state = self.state();
        let used_bytes = state.used_bytes.saturating_add(bytes);
        let used_images = state.used_images.saturating_add(images);
        if used_bytes > state.most_bytes || used_images > CANVAS_IMAGES_PER_PROCESS {
            return None;
        }
        (state.used_bytes, state.used_images) = (used_bytes, used_images);
        let room = Room {
            bytes,
            images,
            canvases: self.clone(),
        };
        Some((room, state.lost))
    }

    fn there(&self) -> MutexGuard<'_, There> {
        self.there.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What was lost by now goes from there, for nothing is to build on it: the pictures
    /// too, which script may hold for long yet, of no use to it.
    fn keep_up(&self, there: &mut There) {
        let (lost, lost_before, image_bytes, has_pictures) = {
            let State {
                lost,
                lost_before,
                image_bytes,
                used_images,
                ..
            } = *self.state();
            (lost, lost_before, image_bytes, used_images > 0)
        };
        if there.lost == lost {
            return;
        }
        there.let_go(&self.link);
        (there.lost, there.image_bytes) = (lost, image_bytes);
        if has_pictures {
            self.send_or_gone(GpuRasterMsg::DestroyPictures(Mailbox(lost_before)));
        }
    }

    /// `picture` is let go of.
    pub(crate) fn destroy(&self, picture: Mailbox) {
        self.send_or_gone(GpuRasterMsg::DestroyPicture(picture));
    }

    /// Of what the GPU process is to let go of, or to do with what it has: gone, it has
    /// nothing.
    fn send_or_gone(&self, msg: GpuRasterMsg) {
        self.link.send(RasterRecorder::Canvases, msg).ok();
    }

    fn next_mailbox(&self) -> Mailbox {
        Mailbox(self.mailboxes.get_next())
    }

    /// A picture to come, as [`ClientSharedImage::of_canvas_to_come`].
    pub(crate) fn to_come(
        self: &Arc<Self>,
        held: impl Send + Sync + 'static,
    ) -> (ClientSharedImage, ToCome) {
        ClientSharedImage::of_canvas_to_come(self, self.next_mailbox(), held)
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
        // Of what WebGL draws, the next may be told of before these are destroyed.
        state.lost_before = self.mailboxes.get_next();
        let are_any_lost = state.used_images > 0;
        drop(state);
        self.let_go_if_unused();
        if are_any_lost {
            (self.on_lost)();
        }
    }

    /// None of the process's pages is shown any more: of its canvases their pictures stay,
    /// as script may read them. One that is drawn on all the same begins anew.
    pub(crate) fn hidden(&self) {
        self.state().is_to_go = true;
        self.let_go_if_unused();
    }

    /// What they are recorded with goes, here and in the GPU process, if there is no
    /// canvas nor picture of one, or it was lost, or is [to go](State::is_to_go). Whoever
    /// changes any of these calls this after, and never waits: so does the one that has it
    /// now, once it doesn't.
    fn let_go_if_unused(&self) {
        let mut last = None;
        loop {
            let now = {
                let state = self.state();
                (state.lost, state.used_images == 0, state.is_to_go)
            };
            if last.replace(now) == Some(now) {
                return;
            }
            let mut there = match self.there.try_lock() {
                Ok(there) => there,
                Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
                Err(TryLockError::WouldBlock) => return,
            };
            self.keep_up(&mut there);
            let (_, is_unused, _) = now;
            let is_to_go = std::mem::take(&mut self.state().is_to_go);
            if is_unused || is_to_go {
                there.let_go(&self.link);
            }
        }
    }

    /// A canvas of `size` for the GPU process to draw. `None` if it is to be drawn on
    /// the CPU: the GPU process draws none, or none so small or so large, or there is
    /// no room for its pictures.
    pub fn canvas(self: &Arc<Self>, size: Size) -> Option<GpuCanvas> {
        self.canvas_from(size, LEAST_PIXELS)
    }

    /// As [`Self::canvas`], one to draw with what the GPU process has: however small it is,
    /// as all of that would have to be read to draw it on the CPU, each time.
    pub fn canvas_for_its_images(self: &Arc<Self>, size: Size) -> Option<GpuCanvas> {
        self.canvas_from(size, 1)
    }

    fn canvas_from(self: &Arc<Self>, size: Size, least_pixels: u64) -> Option<GpuCanvas> {
        let pixels = u64::from(size.width).saturating_mul(size.height.into());
        if pixels < least_pixels || size.width.max(size.height) > MAX_TEXTURE_SIZE {
            return None;
        }
        let (room, lost) = self.room(size, CANVAS_PICTURES)?;
        Some(GpuCanvas {
            size,
            lost,
            room: Arc::new(room),
        })
    }

    /// Has `on` show `image` from now on, or a new one if it is none yet, as
    /// [`GpuCanvas::present`] does. `None` if it is no picture of a canvas's that is there.
    pub fn present(
        self: &Arc<Self>,
        image: &ImageData,
        on: Option<Arc<PresentedCanvas>>,
    ) -> Option<Arc<PresentedCanvas>> {
        let picture = image.backing::<Picture>().filter(|it| !it.is_lost())?;
        let shown = (picture.image.clone(), picture.size);
        let held = Shown::Image(image.clone());
        Some(self.show_on(on, shown, held))
    }

    /// Has `on`, or a new one, show a picture of this size from now on, if it doesn't yet.
    fn show_on(
        self: &Arc<Self>,
        on: Option<Arc<PresentedCanvas>>,
        (picture, size): (ClientSharedImage, Size),
        by: Shown,
    ) -> Arc<PresentedCanvas> {
        let on = on.unwrap_or_else(|| {
            Arc::new(PresentedCanvas {
                id: PresentedCanvasId(self.presented.get_next()),
                shown: Mutex::default(),
            })
        });
        let mut shown = on.shown();
        if shown.as_ref().is_some_and(|(its, _)| *its == picture) {
            drop(shown);
            return on;
        }
        let before = shown.replace((picture.clone(), by));
        drop(shown);
        let msg = GpuRasterMsg::Present(PresentedPicture {
            canvas: on.id,
            mailbox: picture.mailbox(),
            size,
        });
        let canvases = Arc::clone(self);
        picture.once_sent(move || {
            canvases.send_or_gone(msg);
            drop(before);
        });
        on
    }

    /// Has the GPU process draw `canvases`, each as its next picture: in batches, each
    /// sent before the next is recorded. Those that can't be sent are left as nothing:
    /// they are lost, or soon will be. For the thread that has them drawn, in the order
    /// that they are to be.
    pub fn draw(self: &Arc<Self>, canvases: Vec<CanvasToDraw>, cache: &RasterCache) {
        if canvases.is_empty() {
            return;
        }
        let _span = trace_event::trace_event!("GpuCanvases::Draw", canvases = canvases.len());
        tracing::debug!(canvases_on_gpu = canvases.len(), "canvases drawn");
        let jobs: VecDeque<_> = canvases
            .into_iter()
            .map(|canvas| Job::new(canvas, &self.video))
            .collect();
        // What other threads have drawn is sent first. Once this one has its turn, they
        // may wait for that.
        for picture in jobs.iter().flat_map(|job| &job.pictures) {
            if !jobs.iter().any(|job| job.picture.image == *picture) {
                picture.wait_until_sent();
            }
        }
        self.draw_all(jobs, cache);
        self.let_go_if_unused();
    }

    /// The pixels of `picture`, which [`Self::draw`] had drawn with a size of `size`:
    /// premultiplied RGBA8, tightly packed. `None` if it is lost. Waits for the GPU.
    pub fn read(&self, picture: &ClientSharedImage, size: Size) -> Option<Vec<u8>> {
        let first = CanvasRead {
            picture: picture.mailbox(),
            from: 0,
        };
        (self.read)(first, size)
    }

    fn draw_all(self: &Arc<Self>, mut jobs: VecDeque<Job>, cache: &RasterCache) {
        let mut there = self.there();
        loop {
            self.keep_up(&mut there);
            let There {
                recording,
                lost,
                image_bytes,
            } = &mut *there;
            jobs.retain(|job| job.picture.lost == *lost);
            if jobs.is_empty() {
                return;
            }
            let recording = recording
                .get_or_insert_with(|| Recording::new(RasterRecorder::Canvases, *image_bytes));
            match self.record(recording, &mut jobs, cache) {
                Ok(()) => recording.recorder.let_go_of_sent(cache),
                Err(Stopped::Broken) => there.let_go(&self.link),
                Err(Stopped::NotSent) => {
                    there.recording = None;
                    return;
                }
            }
        }
    }

    /// Records `jobs`, and sends them: those that are done are gone from there.
    fn record(
        self: &Arc<Self>,
        recording: &mut Recording,
        jobs: &mut VecDeque<Job>,
        cache: &RasterCache,
    ) -> Result<(), Stopped> {
        // Of the first of them, in order.
        let mut batch = Batch::default();
        while let Some(job) = jobs.get_mut(batch.pictures.len()) {
            // What it is drawn over and with is to be there first.
            if job.over.iter().chain(&job.pictures).any(|it| batch.has(it)) {
                self.send(recording, jobs, &mut batch)?;
                continue;
            }
            let drawing = job.drawing(job.end());
            let recorded = match batch.next(job.size) {
                Some(target) => recording.recorder.record_canvas(target, &drawing, cache),
                None => Err(NotRecorded::BatchFull),
            };
            match recorded {
                Ok(under) => {
                    let under = job.over.as_ref().zip(under);
                    let over = under.map_or(DrawnOver::Nothing, |(over, image)| {
                        let picture = over.mailbox();
                        DrawnOver::Picture(LentPicture { picture, image })
                    });
                    let is_last = job.ends.len() == 1;
                    let picture = if is_last {
                        job.picture.image.clone()
                    } else {
                        ClientSharedImage::of_canvas(self, self.next_mailbox())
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
        let _span = trace_event::trace_event!("GpuCanvases::DrawHere");
        let pixels = match &job.over {
            Some(over) => self.read(over, job.size),
            None => job.blank(),
        };
        let Some(mut pixels) = pixels else {
            return false;
        };
        job.drawing(job.ops.len()).draw_into(cache, &mut pixels);
        // No larger than an image may be there.
        let image_bytes = self.state().image_bytes;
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
        let video = |image| jobs.iter().find_map(|job| job.videos.get(&image));
        match recording.send_batch(&self.link, None, tiles, video) {
            Ok(()) => {}
            Err(NotSent::TooLong) => {
                tracing::error!("a batch of canvases is longer than the GPU process takes");
                // Another recorder may make as much of them.
                jobs.drain(..pictures.len());
                return Err(Stopped::Broken);
            }
            Err(NotSent::Gone | NotSent::NoRegion) => return Err(Stopped::NotSent),
        }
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
    /// The images among `ops` that the GPU process has, each once, and what it has each
    /// as: but for those it lost.
    on_gpu: Vec<ImageData>,
    pictures: Vec<ClientSharedImage>,
    /// As those, of videos, and what it has each as, by the image's id.
    video_images: Vec<ImageData>,
    videos: HashMap<u64, VideoOnGpu>,
}

impl Job {
    fn new(canvas: CanvasToDraw, video_of: &VideoOf) -> Self {
        let CanvasToDraw {
            picture,
            over,
            ops,
            opaque,
        } = canvas;
        let mut on_gpu = HashMap::new();
        let mut generated = HashMap::new();
        for op in &ops {
            compositor_paint::images_of(op, &mut |image| {
                if image.backing::<Picture>().is_some() {
                    on_gpu.entry(image.id).or_insert_with(|| image.clone());
                } else if image.generator().is_some() {
                    generated.entry(image.id).or_insert_with(|| image.clone());
                }
            });
        }
        let (mut video_images, mut videos) = (Vec::new(), HashMap::new());
        for (id, image) in generated {
            if let Some(video) = video_of(&image) {
                videos.insert(id, video);
                video_images.push(image);
            }
        }
        let pictures = on_gpu.values().filter_map(ImageData::backing::<Picture>);
        let pictures = pictures.map(|it| it.image.clone()).collect();
        let is_there = |image: &ImageData| {
            let backing = image.backing::<Picture>();
            backing.is_some_and(|it| it.lost == picture.lost)
        };
        Self {
            pictures,
            on_gpu: on_gpu.into_values().filter(is_there).collect(),
            video_images,
            videos,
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

    /// What is left of it up to `end`, to be recorded or drawn.
    fn drawing(&self, end: usize) -> CanvasDrawing<'_> {
        CanvasDrawing {
            ops: &self.ops,
            part: self.start..end,
            size: self.size,
            opaque: self.opaque,
            has_picture: self.over.is_some(),
            on_gpu: &self.on_gpu,
            videos: &self.video_images,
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
#[derive(Clone)]
pub struct GpuCanvas {
    size: Size,
    /// [`State::lost`] as it began.
    lost: u64,
    room: Arc<Room>,
}

impl GpuCanvas {
    /// Whether what it had is lost: no other picture is to be made by this.
    pub fn is_lost(&self) -> bool {
        self.room.canvases.state().lost != self.lost
    }

    /// Its next picture, to be shown from now on, for the thread that has the canvas
    /// to have drawn: a frame that shows it waits till that is sent.
    pub fn next_picture(&self) -> (ClientSharedImage, PictureToCome) {
        let (image, to_come) = self.room.canvases.to_come(self.room.clone());
        let picture = PictureToCome {
            image: image.clone(),
            size: self.size,
            lost: self.lost,
            _to_come: to_come,
        };
        (image, picture)
    }

    /// `picture`, one of its own, as an image to draw, which has the GPU process keep it
    /// (Blink's `AcceleratedStaticBitmapImage`). `None` if there is no room for it to, or
    /// it is lost.
    pub fn snapshot(&self, picture: &ClientSharedImage) -> Option<ImageData> {
        let (room, lost) = self.room.canvases.room(self.size, 1)?;
        (lost == self.lost).then(|| {
            let picture = Picture {
                image: picture.clone(),
                size: self.size,
                lost,
                canvases: Arc::clone(&self.room.canvases),
                _room: Some(room),
            };
            ImageData::on_gpu(self.size, picture)
        })
    }

    /// Has `on` show `picture`, one of its own, from now on, or a new one if it is none yet:
    /// Viz hears of it once the picture is sent, from the thread that has it drawn. What
    /// `on` showed is there till then.
    pub fn present(
        &self,
        picture: &ClientSharedImage,
        on: Option<Arc<PresentedCanvas>>,
    ) -> Arc<PresentedCanvas> {
        let shown = (picture.clone(), self.size);
        let canvases = &self.room.canvases;
        canvases.show_on(on, shown, Shown::Canvas(self.clone()))
    }
}

/// A canvas that is shown past its page, for whoever shows it: in Viz it shows whatever was
/// presented on it last ([`GpuCanvas::present`], [`GpuCanvases::present`]; in Chromium it is a
/// frame sink of its own, by its `CanvasResourceDispatcher`), for as long as anybody has this.
/// The thread that draws it and the one of its page each have it, so a lock.
pub struct PresentedCanvas {
    id: PresentedCanvasId,
    shown: Mutex<Option<(ClientSharedImage, Shown)>>,
}

/// Whose the picture is that is shown.
enum Shown {
    Canvas(GpuCanvas),
    /// Nobody draws on it: an `ImageBitmap`'s.
    Image(ImageData),
}

impl PresentedCanvas {
    /// The one that a frame names it by.
    pub fn id(&self) -> PresentedCanvasId {
        self.id
    }

    fn shown(&self) -> MutexGuard<'_, Option<(ClientSharedImage, Shown)>> {
        self.shown.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What it shows, as an image to draw (Blink's `OffscreenCanvasPlaceholder`'s): `None` if
    /// that is lost. Waits for the GPU if there is no room to keep it there.
    pub fn image(&self) -> Option<ImageData> {
        let (canvas, picture) = match self.shown().as_ref()? {
            (_, Shown::Image(image)) => return (!image.is_lost()).then(|| image.clone()),
            (picture, Shown::Canvas(canvas)) => (canvas.clone(), picture.clone()),
        };
        canvas.snapshot(&picture).or_else(|| {
            picture.wait_until_sent();
            let canvases = &canvas.room.canvases;
            let pixels = (!canvas.is_lost()).then(|| canvases.read(&picture, canvas.size))??;
            Some(ImageData::decoded(canvas.size, pixels))
        })
    }
}

impl std::fmt::Debug for PresentedCanvas {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("PresentedCanvas").field(&self.id).finish()
    }
}

/// What a layer shows `image` by, if it is a picture that the GPU process has for a canvas,
/// and is there (Blink's `ImageBitmapRenderingContext` has a `cc::TextureLayer` of its own).
pub fn texture_of(image: &ImageData) -> Option<Texture> {
    let picture = image.backing::<Picture>().filter(|it| !it.is_lost())?;
    Some(Texture::Image {
        image: picture.image.clone(),
        size: picture.size,
    })
}

/// A WebGL context's way to the canvases of its renderer process: others are drawn with what
/// it draws, and its textures are made of theirs. For the thread that has the context.
pub struct CanvasesOfWebGl {
    canvases: Arc<GpuCanvases>,
    to_give: Arc<ToGive>,
}

/// How many pictures a context waits for that are yet to be sent: by the threads that have
/// them drawn.
#[derive(Default)]
struct ToGive {
    count: Mutex<usize>,
    /// Once there are none again.
    all_given: Condvar,
}

impl ToGive {
    fn count(&self) -> MutexGuard<'_, usize> {
        self.count.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_until_none(&self) {
        let none = self.all_given.wait_while(self.count(), |count| *count > 0);
        drop(none.unwrap_or_else(PoisonError::into_inner));
    }
}

impl CanvasesOfWebGl {
    pub fn new(canvases: Arc<GpuCanvases>) -> Self {
        Self {
            canvases,
            to_give: Arc::default(),
        }
    }

    /// What the context drew, of `size`, as an image to draw, as [`GpuCanvas::snapshot`]
    /// gives one: `copy` has the context give it ([`WebGlMsg::Copy`]), if there is room for
    /// it. `None` if there isn't, or `copy` gives none.
    ///
    /// The GPU process hears of it at once, and waits for it to be drawn. But what the
    /// context waits for of canvases ([`Self::give`]) is sent first, if it isn't yet: after
    /// this, it would wait for the context, and the context for it. What others wait for
    /// holds up nobody else.
    ///
    /// [`WebGlMsg::Copy`]: protocol::webgl::WebGlMsg::Copy
    pub fn picture(
        &self,
        size: Size,
        copy: impl FnOnce() -> Option<WebGlPictureId>,
    ) -> Option<ImageData> {
        let sides = [size.width, size.height];
        let is_one = |side| (1..=MAX_TEXTURE_SIZE).contains(side);
        if !sides.iter().all(is_one) {
            return None;
        }
        let canvases = &self.canvases;
        let (room, lost) = canvases.room(size, 1)?;
        self.to_give.wait_until_none();
        let picture = copy()?;
        let image = ClientSharedImage::of_webgl(canvases, canvases.next_mailbox(), room);
        let made = PictureOfWebGl {
            mailbox: image.mailbox(),
            picture,
            size,
        };
        let sent = canvases
            .link
            .send(RasterRecorder::Canvases, GpuRasterMsg::WebGl(made));
        sent.ok()?;
        let picture = Picture {
            image,
            size,
            lost,
            canvases: Arc::clone(canvases),
            _room: None,
        };
        Some(ImageData::on_gpu(size, picture))
    }

    /// Has the GPU process give `image` to the context, which is told to wait for it by
    /// `tell` ([`WebGlMsg::Canvas`]), if it is a canvas's picture that is there: false if not.
    /// `tell` says whether the context was told. The thread that has the picture drawn has it
    /// given, as soon as it is sent: this one goes on.
    ///
    /// [`WebGlMsg::Canvas`]: protocol::webgl::WebGlMsg::Canvas
    pub fn give(&self, image: &ImageData, tell: impl FnOnce(CanvasForWebGl, Size) -> bool) -> bool {
        let picture = image.backing::<Picture>().filter(|it| !it.is_lost());
        let Some(Picture { image, size, .. }) = picture else {
            return false;
        };
        let number = CanvasForWebGl(self.canvases.for_webgl.get_next());
        if tell(number, *size) {
            let mut count = self.to_give.count();
            *count = count.saturating_add(1);
            drop(count);
            let given = PictureForWebGl {
                mailbox: image.mailbox(),
                picture: number,
            };
            let (canvases, to_give) = (Arc::clone(&self.canvases), Arc::clone(&self.to_give));
            image.once_sent(move || {
                canvases.send_or_gone(GpuRasterMsg::ForWebGl(given));
                let mut count = to_give.count();
                *count = count.saturating_sub(1);
                if *count == 0 {
                    to_give.all_given.notify_all();
                }
            });
        }
        true
    }
}

/// What the GPU process has the pixels of a canvas's snapshot as, whoever drew it.
struct Picture {
    image: ClientSharedImage,
    size: Size,
    /// [`State::lost`] as its canvas began.
    lost: u64,
    canvases: Arc<GpuCanvases>,
    /// What it takes besides what its canvas has for its own. The image of what WebGL drew
    /// has that itself. Given back after Viz is told that the image is let go of.
    _room: Option<Room>,
}

impl TextureBacking for Picture {
    fn read(&self) -> Option<Vec<u8>> {
        self.image.wait_until_sent();
        (!self.is_lost()).then(|| self.canvases.read(&self.image, self.size))?
    }

    fn is_lost(&self) -> bool {
        self.canvases.state().lost != self.lost
    }
}

/// The pictures that a batch is drawn with, as the GPU process has them.
pub(super) fn lent_pictures(lent: &[LentImage]) -> Vec<LentPicture> {
    let picture = |LentImage { id, image }: &LentImage| {
        let Picture { image, .. } = image.backing()?;
        Some(LentPicture {
            picture: image.mailbox(),
            image: *id,
        })
    };
    lent.iter().filter_map(picture).collect()
}

/// What pictures may take in the GPU process: a canvas's, given back with the last that
/// holds it, the canvas or a picture that is shown after it is gone; or one that another
/// holds ([`GpuCanvas::snapshot`], [`CanvasesOfWebGl::picture`]).
struct Room {
    bytes: u64,
    images: usize,
    canvases: Arc<GpuCanvases>,
}

impl Drop for Room {
    fn drop(&mut self) {
        let mut state = self.canvases.state();
        state.used_bytes = state.used_bytes.saturating_sub(self.bytes);
        state.used_images = state.used_images.saturating_sub(self.images);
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
