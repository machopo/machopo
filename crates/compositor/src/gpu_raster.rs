//! Tiles of a renderer process that the GPU process draws
//! (`cc::GpuRasterBufferProvider`): their shapes are worked out here
//! ([`raster::TileRecorder`]) and sent as commands
//! ([`protocol::gpu_raster`]), and the GPU process fills them, each as a
//! shared image under the number it is given here.
//!
//! The process has one [`GpuRaster`], as it has one glyph cache in the GPU
//! process: the compositor thread's loop owns it, and lends it to the local
//! root whose tiles are drawn, one at a time. A batch builds on those before
//! it, whichever local root they were for.

use std::borrow::Borrow;
use std::num::NonZeroUsize;
use std::sync::Arc;

use gfx::Size;
use protocol::control_channel::SendError;
use protocol::frame_sink_channel::TILE_REGION_LEN;
use protocol::gpu_raster::{
    BatchImage, BatchTile, DrawnOver, GLYPH_PAGE_SIDE, GLYPH_PAGES, GpuRasterClientMsg,
    GpuRasterMsg, ImagePart, ImagePixels, LAYER_TEXTURES, LentVideo, MAX_BATCH_BYTES,
    MAX_BATCH_COMMANDS, MAX_BATCH_IMAGES, MAX_BATCH_LENT, MAX_BATCH_REGIONS, MAX_BATCH_TILES,
    MAX_BATCH_VIDEOS, MAX_IMAGE_PARTS, MAX_IMAGES, RasterRecorder, TileBatch, ToGpuRaster,
};
use protocol::viz::{FrameSinkId, MAX_TEXTURE_SIZE, NoRegion};
use protocol::{BoundedVec, RegionBuffer, SharedBufferWriter};
use raster::{
    DrawnImage, GpuRasterLimits, ImageChanges, ImageDecodeRequest, LentImage, NewImage,
    NotRecorded, PlaybackOptions, RasterCache, TileRecorder,
};

use self::canvases::{GpuCanvases, VideoOnGpu, lent_pictures};
use crate::SharedImages;
use crate::layer_tree_host_impl::{DrawnHere, PartOfTile, RasterJob, Rastered, scan};

pub(crate) mod canvases;
#[cfg(test)]
pub(crate) mod tests;

/// How many recorders may break before the process draws its tiles itself
/// for good: what broke one is on the page, and breaks the next as well.
const MAX_BROKEN: u32 = 3;

#[expect(
    clippy::cast_possible_truncation,
    reason = "8192, which a u16 has room for"
)]
const MAX_TEXTURE_SIDE: u16 = MAX_TEXTURE_SIZE as u16;

/// What the GPU process's half of `recorder` is made with, which that keeps to. How
/// much images may take there, `image_bytes`, it says itself.
fn limits(recorder: RasterRecorder, image_bytes: usize) -> GpuRasterLimits {
    GpuRasterLimits {
        max_texture_side: MAX_TEXTURE_SIDE,
        glyph_pages: GLYPH_PAGES,
        glyph_page_side: GLYPH_PAGE_SIDE,
        layer_textures: LAYER_TEXTURES,
        layer_size: recorder.layer_size(),
        batch_commands: MAX_BATCH_COMMANDS,
        batch_bytes: MAX_BATCH_BYTES,
        image_bytes,
        images: MAX_IMAGES,
        batch_images: MAX_BATCH_IMAGES,
        batch_lent: MAX_BATCH_LENT,
        batch_videos: MAX_BATCH_VIDEOS,
    }
}

/// A renderer process's way to the GPU process that draws its tiles and canvases.
pub struct GpuRasterLink {
    send: Box<dyn Fn(ToGpuRaster) -> Result<(), SendError> + Send + Sync>,
    wait_region: Box<dyn Fn(usize) -> Result<SharedBufferWriter, NoRegion> + Send + Sync>,
}

impl GpuRasterLink {
    /// `send` takes each message there, in order with what the process's
    /// sinks are sent ([`SharedImages::with_regions`]'s `send`): a frame
    /// that shows a tile comes after it. `wait_region` gives a region of the
    /// same channel to write in, waiting for one to be free.
    pub fn new(
        send: impl Fn(ToGpuRaster) -> Result<(), SendError> + Send + Sync + 'static,
        wait_region: impl Fn(usize) -> Result<SharedBufferWriter, NoRegion> + Send + Sync + 'static,
    ) -> Self {
        Self {
            send: Box::new(send),
            wait_region: Box::new(wait_region),
        }
    }

    /// A region that begins with `pieces`, one after another: it has room for
    /// them.
    fn region<'a>(
        &self,
        pieces: impl IntoIterator<Item = &'a [u8]>,
    ) -> Result<RegionBuffer, NotSent> {
        let region = (self.wait_region)(TILE_REGION_LEN);
        let mut region = region.map_err(|_| NotSent::NoRegion)?;
        let mut left = region.bytes_mut();
        for piece in pieces {
            let (into, after) = left.split_at_mut(piece.len());
            into.copy_from_slice(piece);
            left = after;
        }
        Ok(region.into())
    }

    /// `words` in regions, one after another.
    fn regions(
        &self,
        words: &[u32],
    ) -> Result<BoundedVec<RegionBuffer, MAX_BATCH_REGIONS>, NotSent> {
        let parts = bytemuck::cast_slice::<u32, u8>(words).chunks(TILE_REGION_LEN);
        // Before any is waited for: there may never be as many at once.
        if parts.len() > MAX_BATCH_REGIONS {
            return Err(NotSent::TooLong);
        }
        let regions: Vec<_> = parts
            .map(|part| self.region([part]))
            .collect::<Result<_, _>>()?;
        let regions = BoundedVec::try_new(regions);
        Ok(regions.expect("they were counted"))
    }

    /// `msg` of `recorder`'s to the GPU process, as [`SharedImages::send`] sends Viz
    /// its own: with none there, the local roots are told their context is lost.
    fn send(&self, recorder: RasterRecorder, msg: GpuRasterMsg) -> Result<(), NotSent> {
        match (self.send)(ToGpuRaster { recorder, msg }) {
            Ok(()) => return Ok(()),
            Err(SendError::Gone) => {}
            Err(SendError::Refused) => {
                if cfg!(debug_assertions) {
                    panic!("a message to the GPU process about tiles was refused");
                }
                tracing::error!("a message to the GPU process about tiles was refused");
            }
        }
        Err(NotSent::Gone)
    }
}

/// The renderer's half of what draws its tiles in the GPU process. The
/// default draws none: a compositor with no GPU process, or the browser's.
#[derive(Default)]
pub(crate) struct GpuRaster {
    link: Option<GpuRasterLink>,
    /// The process's canvases, which are recorded apart, and hear what this does.
    canvases: Option<Arc<GpuCanvases>>,
    /// The GPU process said that it draws them.
    on: bool,
    /// And how many bytes of images it keeps for it.
    image_bytes: usize,
    /// What is recorded with. None: the next batch is another's, which begins
    /// anew there.
    recording: Option<Recording>,
    /// How many recorders broke.
    broken: u32,
}

/// What tiles or canvases are recorded with, for the GPU process's half of it to draw.
struct Recording {
    recorder: TileRecorder,
    of: RasterRecorder,
    /// The GPU process was told that it began: from then on it has something of
    /// its.
    begun: bool,
    /// What a batch is written into before it is in regions.
    words: Vec<u32>,
}

impl Recording {
    fn new(of: RasterRecorder, image_bytes: usize) -> Self {
        Self {
            recorder: TileRecorder::new(&limits(of, image_bytes)),
            of,
            begun: false,
            words: Vec::new(),
        }
    }

    /// Ends the batch, and sends it by `link` as `tiles` of `sink`'s, or as canvases'
    /// pictures, after what has to be done before it is drawn. What the GPU process has the
    /// images of videos as that it is drawn with, `video` says by their ids. If it can't be
    /// sent, there is nothing to build on.
    fn send_batch<'a>(
        &mut self,
        link: &GpuRasterLink,
        sink: Option<FrameSinkId>,
        tiles: Vec<BatchTile>,
        video: impl Fn(u64) -> Option<&'a VideoOnGpu>,
    ) -> Result<(), NotSent> {
        self.words.clear();
        let changes = self.recorder.finish(&mut self.words);
        let ImageChanges {
            gone,
            new,
            drawn,
            lent,
            videos,
        } = changes;
        if !std::mem::replace(&mut self.begun, true) {
            link.send(self.of, GpuRasterMsg::Begin)?;
        }
        self.let_go_of(link, gone)?;
        self.send_images(link, &new)?;
        let commands = link.regions(&self.words)?;
        let words = u32::try_from(self.words.len());
        let image = |&DrawnImage { id, size, after }: &_| BatchImage {
            image: id,
            size,
            after,
        };
        let drawn = drawn.iter().map(image).collect();
        let lent_video = |LentImage { id, image }: &LentImage| {
            let video = video(image.id)?;
            Some(LentVideo {
                picture: video.picture,
                conversion: video.conversion,
                image: *id,
            })
        };
        let videos = videos.iter().filter_map(lent_video).collect();
        let batch = TileBatch {
            sink,
            tiles: BoundedVec::try_new(tiles).expect("no more than a batch has"),
            images: BoundedVec::try_new(drawn).expect("no more than a batch draws"),
            lent: BoundedVec::try_new(lent_pictures(&lent)).expect("no more than are lent to one"),
            videos: BoundedVec::try_new(videos).expect("no more than are lent to one"),
            words: words.expect("a recorder's batch is no longer than its limit"),
            commands,
        };
        link.send(self.of, GpuRasterMsg::Draw(batch))
    }

    /// The GPU process lets go of `images`, by what the batches called them.
    fn let_go_of(&self, link: &GpuRasterLink, images: Vec<u64>) -> Result<(), NotSent> {
        if images.is_empty() {
            return Ok(());
        }
        let images = BoundedVec::try_new(images).expect("no more than there may be");
        link.send(self.of, GpuRasterMsg::LetGoOfImages(images))
    }

    /// Sends the pixels of `images`: a region is on its way before the next is
    /// waited for.
    fn send_images(&self, link: &GpuRasterLink, images: &[NewImage]) -> Result<(), NotSent> {
        if images.is_empty() {
            return Ok(());
        }
        let _span = trace_event::trace_event!("GpuRaster::SendImages", images = images.len());
        for Packed { parts, rows, .. } in pack(images) {
            let pixels = link.region(rows)?;
            let parts = BoundedVec::try_new(parts).expect("no more than a region has");
            link.send(self.of, GpuRasterMsg::Images(ImagePixels { parts, pixels }))?;
        }
        Ok(())
    }

    /// What it drew with goes, here and in the GPU process.
    fn let_go(self, link: &GpuRasterLink) {
        if self.begun {
            // With the GPU process gone, there is nothing that it keeps.
            link.send(self.of, GpuRasterMsg::LetGo).ok();
        }
    }
}

/// The tiles recorded since the last batch.
type Recorded = Vec<RecordedTile>;

struct RecordedTile {
    /// Which of the jobs it is.
    index: usize,
    tile: BatchTile,
    /// Whether only the CPU draws it, and the images left out of it.
    cpu_only: bool,
    skipped: Vec<ImageDecodeRequest>,
}

/// A new image, a tile of which so much is drawn: all of it, or `part`.
fn batch_tile(images: &SharedImages, drawn: Size, part: Option<PartOfTile>) -> BatchTile {
    BatchTile {
        mailbox: images.next_mailbox(),
        size: part.map_or(drawn, |part| part.tile_size),
        over: part.map_or(DrawnOver::Nothing, |part| DrawnOver::Part(part.part)),
    }
}

/// Why the GPU process isn't sent something.
enum NotSent {
    /// It has gone: the local roots are told that their context is lost.
    Gone,
    /// The channel to it is over, or the renderer is ending.
    NoRegion,
    /// The batch is longer than it takes: its recorder didn't keep to its
    /// limits.
    TooLong,
}

/// Rows of images that go in one region, one after another.
#[derive(Default)]
struct Packed<'a> {
    parts: Vec<ImagePart>,
    /// Each part's pixels.
    rows: Vec<&'a [u8]>,
    /// All of these together.
    len: usize,
}

/// `images` in as few regions as take them in order: one that isn't whole in a
/// region goes on in the next.
fn pack(images: &[NewImage]) -> Vec<Packed<'_>> {
    let mut regions = Vec::new();
    let mut region = Packed::default();
    for image in images {
        let size = image.size();
        // At most an eighth of a region, as a texture is no wider.
        let row = Size::new(size.width, 1).checked_byte_size();
        let row = row.and_then(NonZeroUsize::new);
        let row = row.expect("a texture has a width, which isn't so large");
        let mut left = image.pixels();
        while !left.is_empty() {
            let room = TILE_REGION_LEN.saturating_sub(region.len) / row;
            if room == 0 || region.parts.len() == MAX_IMAGE_PARTS {
                regions.push(std::mem::take(&mut region));
                continue;
            }
            let height = left.len() / row;
            let rows = height.min(room);
            let (now, after) = left.split_at(rows.saturating_mul(row.get()));
            left = after;
            region.len = region.len.saturating_add(now.len());
            region.rows.push(now);
            region.parts.push(ImagePart {
                image: image.id(),
                size,
                rows: u32::try_from(rows).expect("no more than a texture has"),
            });
        }
    }
    if !region.parts.is_empty() {
        regions.push(region);
    }
    regions
}

impl GpuRaster {
    pub(crate) fn new(link: Option<GpuRasterLink>, canvases: Option<Arc<GpuCanvases>>) -> Self {
        Self {
            link,
            canvases,
            ..Self::default()
        }
    }

    /// The GPU process says whether it draws tiles. Whether it does from now
    /// on, and didn't: those there are are then to be drawn again, so that a
    /// page's are all drawn the same way.
    pub(crate) fn told(&mut self, msg: GpuRasterClientMsg) -> bool {
        if let Some(canvases) = &self.canvases {
            canvases.told(msg);
        }
        self.let_go();
        let on = match msg {
            GpuRasterClientMsg::On { image_bytes, .. } => {
                self.image_bytes = usize::try_from(image_bytes).unwrap_or(usize::MAX);
                self.link.is_some() && self.broken < MAX_BROKEN
            }
            GpuRasterClientMsg::Off => false,
        };
        let was_on = std::mem::replace(&mut self.on, on);
        on && !was_on
    }

    /// A local root's sink lost what was on the GPU. A batch that was to draw
    /// some of it may not have been drawn, and none that builds on it is: the
    /// next is the first of another recorder's.
    pub(crate) fn lost_context(&mut self) {
        if let Some(canvases) = &self.canvases {
            canvases.lost_context();
        }
        self.let_go();
    }

    /// None of the process's local roots is shown any more.
    pub(crate) fn hidden(&self) {
        if let Some(canvases) = &self.canvases {
            canvases.hidden();
        }
    }

    /// What tiles are recorded with now, if the GPU process draws them.
    pub(crate) fn recorder(&self) -> Option<&TileRecorder> {
        self.recording.as_ref().map(|recording| &recording.recorder)
    }

    /// Whether it draws the tiles of the local root whose sink is `sink`: those
    /// are of a size of their own.
    pub(crate) fn draws_for(&self, sink: Option<FrameSinkId>) -> bool {
        self.on && sink.is_some()
    }

    /// Whether there is a glyph cache to let go of.
    pub(crate) fn has_glyphs(&self) -> bool {
        self.recording.is_some()
    }

    /// What the tiles are drawn with goes, here and in the GPU process: none of
    /// the process's local roots is shown, or nothing is to build on it.
    pub(crate) fn let_go(&mut self) {
        if let Some((recording, link)) = self.recording.take().zip(self.link.as_ref()) {
            recording.let_go(link);
        }
    }

    /// The images that nobody has any more go in the GPU process, once a frame is drawn:
    /// with the next batch they would too, but a page whose canvases or videos alone change
    /// may have none for as long as it is shown. `cc::GpuImageDecodeCache` lets go of one as
    /// its last user does.
    pub(crate) fn let_go_of_gone_images(&mut self) {
        let Some((recording, link)) = self.recording.as_mut().zip(self.link.as_ref()) else {
            return;
        };
        let gone = recording.recorder.take_gone_images();
        if recording.let_go_of(link, gone).is_err() {
            self.recording = None;
        }
    }

    /// Has the GPU process draw what it can of `jobs`, tiles of the local root
    /// whose sink is `sink`, as shared images of `images`, as `options` say:
    /// what each came out as, or `None` for one that the CPU has to draw, whose
    /// pixels it draws then ([`raster_pixels`](Self::raster_pixels)).
    pub(crate) fn raster(
        &mut self,
        sink: Option<FrameSinkId>,
        images: &Arc<SharedImages>,
        cache: &RasterCache,
        jobs: &[impl Borrow<RasterJob>],
        options: PlaybackOptions,
    ) -> Vec<Option<Rastered>> {
        let mut rastered = Vec::new();
        rastered.resize_with(jobs.len(), || None);
        let Some(sink) = sink.filter(|_| self.on) else {
            return rastered;
        };
        let _span = trace_event::trace_event!("GpuRaster::Record", tiles = jobs.len());
        let mut recorded = Recorded::new();
        for (index, job) in jobs.iter().enumerate() {
            let job = job.borrow();
            // One a debug build draws to check its color, which takes its
            // pixels.
            if job.expect.is_some() {
                continue;
            }
            let record = |recorder: &mut TileRecorder, target| {
                recorder.record(target, &job.list, &job.ops, &job.params, cache, options)
            };
            match self.record(sink, images, &mut recorded, &mut rastered, record) {
                Ok(skipped) => recorded.push(RecordedTile {
                    index,
                    tile: batch_tile(images, raster::playback_size(&job.params), job.part),
                    cpu_only: false,
                    skipped,
                }),
                // One that no batch has room for is the CPU's too.
                Err(NotRecorded::CpuOnly | NotRecorded::TooLarge | NotRecorded::BatchFull) => {}
                Err(NotRecorded::Broken) => {
                    // Those recorded since the last batch went with it.
                    recorded.clear();
                    self.broke();
                }
            }
            if !self.on {
                return rastered;
            }
        }
        if !recorded.is_empty()
            && let Err(_broken) = self.send_batch(sink, images, &mut recorded, &mut rastered)
        {
            self.broke();
        }
        if let Some(recording) = &mut self.recording {
            recording.recorder.let_go_of_sent(cache);
        }
        rastered
    }

    /// Has the GPU process draw `drawn`, which the CPU drew: each of the jobs
    /// that [`raster`](Self::raster) left to it, and which that is. What one
    /// came out as is put into `rastered`. It draws no tiles any more if one
    /// can't be sent.
    pub(crate) fn raster_pixels(
        &mut self,
        sink: Option<FrameSinkId>,
        images: &Arc<SharedImages>,
        drawn: Vec<(usize, DrawnHere)>,
        rastered: &mut [Option<Rastered>],
    ) {
        let Some(sink) = sink.filter(|_| self.on) else {
            return;
        };
        let _span = trace_event::trace_event!("GpuRaster::RecordPixels", tiles = drawn.len());
        let mut recorded = Recorded::new();
        for (index, drawn) in drawn {
            let DrawnHere {
                pixels,
                part,
                cpu_only,
                skipped,
            } = drawn;
            // One color of a part says nothing of the tile's.
            if part.is_none()
                && let Some(color) = scan(pixels.bytes())
            {
                rastered[index] = Some(Rastered::Solid {
                    color,
                    cpu_only,
                    skipped,
                });
                continue;
            }
            let record =
                |recorder: &mut TileRecorder, target| recorder.record_pixels(target, &pixels);
            if let Err(why) = self.record(sink, images, &mut recorded, rastered, record) {
                self.cant_send_pixels(why);
            }
            if !self.on {
                return;
            }
            recorded.push(RecordedTile {
                index,
                tile: batch_tile(images, pixels.size(), part),
                cpu_only,
                skipped,
            });
        }
        if !recorded.is_empty()
            && let Err(why) = self.send_batch(sink, images, &mut recorded, rastered)
        {
            self.cant_send_pixels(why);
        }
    }

    /// The GPU process can't have what the CPU drew, which has no other way to
    /// it: it draws no tiles any more.
    fn cant_send_pixels(&mut self, why: NotRecorded) {
        tracing::error!(?why, "the tiles are drawn on the CPU from now on");
        self.on = false;
        self.let_go();
    }

    /// Does `record` as the next tile's, after those of `recorded`: these go
    /// first, if the batch has no room for one more.
    fn record<T>(
        &mut self,
        sink: FrameSinkId,
        images: &Arc<SharedImages>,
        recorded: &mut Recorded,
        rastered: &mut [Option<Rastered>],
        record: impl Fn(&mut TileRecorder, u32) -> Result<T, NotRecorded>,
    ) -> Result<T, NotRecorded> {
        if recorded.len() == MAX_BATCH_TILES {
            self.send_batch(sink, images, recorded, rastered)?;
        }
        let image_bytes = self.image_bytes;
        let once = |recording: &mut Option<Recording>, target: usize| {
            let target = u32::try_from(target).map_err(|_| NotRecorded::BatchFull)?;
            let recording =
                recording.get_or_insert_with(|| Recording::new(RasterRecorder::Tiles, image_bytes));
            record(&mut recording.recorder, target)
        };
        match once(&mut self.recording, recorded.len()) {
            Err(NotRecorded::BatchFull) => {
                self.send_batch(sink, images, recorded, rastered)?;
                once(&mut self.recording, recorded.len())
            }
            result => result,
        }
    }

    /// Sends what was recorded since the last batch: `recorded`'s tiles are
    /// images from now on. The only error is that the recorder is broken: they
    /// are the CPU's to draw.
    fn send_batch(
        &mut self,
        sink: FrameSinkId,
        images: &Arc<SharedImages>,
        recorded: &mut Recorded,
        rastered: &mut [Option<Rastered>],
    ) -> Result<(), NotRecorded> {
        let tiles = recorded.iter().map(|recorded| recorded.tile).collect();
        let sent = match (&mut self.recording, &self.link) {
            (Some(recording), Some(link)) => {
                recording.send_batch(link, Some(sink), tiles, |_| None)
            }
            _ => Ok(()),
        };
        match sent {
            Err(NotSent::NoRegion) => {
                // They go nowhere, as those drawn here don't. Another GPU process
                // says itself that it draws tiles, once the local roots lost what
                // the one before had.
                self.on = false;
                self.recording = None;
                for RecordedTile { index, .. } in recorded.drain(..) {
                    rastered[index] = Some(Rastered::Gone);
                }
                return Ok(());
            }
            Err(NotSent::TooLong) => {
                let words = self.recording.as_ref().map(|it| it.words.len());
                tracing::error!(
                    words,
                    "a batch of tiles is longer than the GPU process takes"
                );
                return Err(NotRecorded::Broken);
            }
            // They are lost with the context.
            Err(NotSent::Gone) => self.recording = None,
            Ok(()) => {}
        }
        for recorded in recorded.drain(..) {
            let RecordedTile {
                index,
                tile: BatchTile { mailbox, size, .. },
                cpu_only,
                skipped,
            } = recorded;
            rastered[index] = Some(Rastered::Pixels {
                size,
                image: images.drawn_in_viz(mailbox),
                cpu_only,
                skipped,
            });
        }
        Ok(())
    }

    /// The recorder broke, with what it recorded since the last batch.
    fn broke(&mut self) {
        self.broken = self.broken.saturating_add(1);
        if self.broken >= MAX_BROKEN {
            tracing::error!("the tiles are drawn on the CPU from now on");
            self.on = false;
        }
        self.let_go();
    }
}
