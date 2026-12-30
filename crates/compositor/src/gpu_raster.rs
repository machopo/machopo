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

use std::sync::Arc;

use protocol::control_channel::SendError;
use protocol::frame_sink_channel::TILE_REGION_LEN;
use protocol::gpu_raster::{
    BatchTile, GLYPH_PAGE_SIDE, GLYPH_PAGES, GpuRasterClientMsg, GpuRasterMsg, LAYER_SIDE,
    LAYER_TEXTURES, MAX_BATCH_BYTES, MAX_BATCH_COMMANDS, MAX_BATCH_REGIONS, MAX_BATCH_TILES,
    TileBatch,
};
use protocol::viz::{FrameSinkId, MAX_TEXTURE_SIZE, NoRegion};
use protocol::{BoundedVec, RegionBuffer, SharedBufferWriter};
use raster::{CpuOnly, GpuRasterLimits, NotRecorded, PlaybackOptions, RasterCache, TileRecorder};

use crate::SharedImages;
use crate::layer_tree_host_impl::{RasterJob, Rastered};

#[cfg(test)]
mod tests;

/// How many recorders may break before the process draws its tiles itself
/// for good: what broke one is on the page, and breaks the next as well.
const MAX_BROKEN: u32 = 3;

#[expect(
    clippy::cast_possible_truncation,
    reason = "8192, which a u16 has room for"
)]
const MAX_TEXTURE_SIDE: u16 = MAX_TEXTURE_SIZE as u16;

/// What the GPU process's half is made with, which the recorder keeps to.
const LIMITS: GpuRasterLimits = GpuRasterLimits {
    max_texture_side: MAX_TEXTURE_SIDE,
    glyph_pages: GLYPH_PAGES,
    glyph_page_side: GLYPH_PAGE_SIDE,
    layer_textures: LAYER_TEXTURES,
    layer_side: LAYER_SIDE,
    batch_commands: MAX_BATCH_COMMANDS,
    batch_bytes: MAX_BATCH_BYTES,
    // It keeps none: the tiles that have some are drawn here.
    image_bytes: 0,
    images: 0,
};

/// A renderer process's way to the GPU process that draws its tiles.
pub struct GpuRasterLink {
    send: Box<dyn Fn(GpuRasterMsg) -> Result<(), SendError> + Send + Sync>,
    wait_region: Box<dyn Fn(usize) -> Result<SharedBufferWriter, NoRegion> + Send + Sync>,
}

impl GpuRasterLink {
    /// `send` takes each message there, in order with what the process's
    /// sinks are sent ([`SharedImages::with_regions`]'s `send`): a frame
    /// that shows a tile comes after it. `wait_region` gives a region of the
    /// same channel to write in, waiting for one to be free.
    pub fn new(
        send: impl Fn(GpuRasterMsg) -> Result<(), SendError> + Send + Sync + 'static,
        wait_region: impl Fn(usize) -> Result<SharedBufferWriter, NoRegion> + Send + Sync + 'static,
    ) -> Self {
        Self {
            send: Box::new(send),
            wait_region: Box::new(wait_region),
        }
    }

    /// `words` in regions, one after another. `None` when the channel is
    /// over.
    fn regions(&self, words: &[u32]) -> Option<BoundedVec<RegionBuffer, MAX_BATCH_REGIONS>> {
        let mut regions = Vec::new();
        for part in bytemuck::cast_slice::<u32, u8>(words).chunks(TILE_REGION_LEN) {
            let mut region = (self.wait_region)(TILE_REGION_LEN).ok()?;
            region.bytes_mut()[..part.len()].copy_from_slice(part);
            regions.push(region.into());
        }
        let regions = BoundedVec::try_new(regions);
        Some(regions.expect("a recorder's batch is no longer than its limit"))
    }
}

/// The renderer's half of what draws its tiles in the GPU process. The
/// default draws none: a compositor with no GPU process, or the browser's.
#[derive(Default)]
pub(crate) struct GpuRaster {
    link: Option<GpuRasterLink>,
    /// The GPU process said that it draws them.
    on: bool,
    /// What is recorded with. None: the next batch is another's, which begins
    /// anew there.
    recording: Option<Recording>,
    /// How many recorders broke.
    broken: u32,
    /// What a batch is written into before it is in regions.
    words: Vec<u32>,
}

struct Recording {
    recorder: TileRecorder,
    /// The GPU process was told that it began: from then on it has something of
    /// its.
    begun: bool,
}

/// The tiles recorded since the last batch: which of the jobs each is, and
/// what it will be.
type Recorded = Vec<(usize, BatchTile)>;

impl GpuRaster {
    pub(crate) fn new(link: Option<GpuRasterLink>) -> Self {
        Self {
            link,
            ..Self::default()
        }
    }

    /// The GPU process says whether it draws tiles. Whether it does from now
    /// on, and didn't: those there are are then to be drawn again, so that a
    /// page's are all drawn the same way.
    pub(crate) fn told(&mut self, msg: GpuRasterClientMsg) -> bool {
        self.let_go();
        let on = match msg {
            GpuRasterClientMsg::On { .. } => self.link.is_some() && self.broken < MAX_BROKEN,
            GpuRasterClientMsg::Off => false,
        };
        let was_on = std::mem::replace(&mut self.on, on);
        on && !was_on
    }

    /// A local root's sink lost what was on the GPU. A batch that was to draw
    /// some of it may not have been drawn, and none that builds on it is: the
    /// next is the first of another recorder's.
    pub(crate) fn lost_context(&mut self) {
        self.let_go();
    }

    /// Whether there is a glyph cache to let go of.
    pub(crate) fn has_glyphs(&self) -> bool {
        self.recording.is_some()
    }

    /// What the tiles are drawn with goes, here and in the GPU process: none of
    /// the process's local roots is shown, or nothing is to build on it.
    pub(crate) fn let_go(&mut self) {
        let Some(Recording { begun, .. }) = self.recording.take() else {
            return;
        };
        self.words = Vec::new();
        if begun {
            self.send(GpuRasterMsg::LetGo);
        }
    }

    /// Has the GPU process draw what it can of `jobs`, tiles of the local root
    /// whose sink is `sink`, as shared images of `images`: what each came out
    /// as, or `None` for one to be drawn here.
    pub(crate) fn raster(
        &mut self,
        sink: Option<FrameSinkId>,
        images: &Arc<SharedImages>,
        cache: &RasterCache,
        jobs: &[RasterJob],
    ) -> Vec<Option<Rastered>> {
        let mut rastered = Vec::new();
        rastered.resize_with(jobs.len(), || None);
        let Some(sink) = sink.filter(|_| self.on) else {
            return rastered;
        };
        let _span = trace_event::trace_event!("GpuRaster::Record", tiles = jobs.len());
        let mut recorded = Recorded::new();
        for (index, job) in jobs.iter().enumerate() {
            // One a debug build draws to check its color, which takes its
            // pixels.
            if job.expect.is_some() {
                continue;
            }
            if recorded.len() == MAX_BATCH_TILES {
                self.send_batch(sink, images, &mut recorded, &mut rastered);
            }
            let mut result = self.record(job, recorded.len(), cache);
            if result == Err(NotRecorded::BatchFull) {
                self.send_batch(sink, images, &mut recorded, &mut rastered);
                result = self.record(job, recorded.len(), cache);
            }
            match result {
                Ok(()) => {
                    let mailbox = images.next_mailbox();
                    let size = raster::playback_size(&job.params);
                    recorded.push((index, BatchTile { mailbox, size }));
                }
                // One that no batch has room for is the CPU's too.
                Err(NotRecorded::CpuOnly | NotRecorded::BatchFull) => {}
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
        if !recorded.is_empty() {
            self.send_batch(sink, images, &mut recorded, &mut rastered);
        }
        rastered
    }

    fn record(
        &mut self,
        job: &RasterJob,
        target: usize,
        cache: &RasterCache,
    ) -> Result<(), NotRecorded> {
        let target = u32::try_from(target).map_err(|_| NotRecorded::BatchFull)?;
        let recording = self.recording.get_or_insert_with(|| Recording {
            recorder: TileRecorder::new(&LIMITS),
            begun: false,
        });
        let options = PlaybackOptions::default();
        let recorded =
            recording
                .recorder
                .record(target, &job.list, &job.ops, &job.params, cache, options);
        recorded.map(|_| ())
    }

    /// Sends what was recorded since the last batch: `recorded`'s tiles are
    /// images from now on.
    fn send_batch(
        &mut self,
        sink: FrameSinkId,
        images: &Arc<SharedImages>,
        recorded: &mut Recorded,
        rastered: &mut [Option<Rastered>],
    ) {
        let (Some(link), Some(recording)) = (&self.link, &mut self.recording) else {
            return;
        };
        self.words.clear();
        recording.recorder.finish(&mut self.words);
        let begins = !std::mem::replace(&mut recording.begun, true);
        let Some(commands) = link.regions(&self.words) else {
            // The GPU process has gone, or the renderer is ending: they go
            // nowhere, as those drawn here don't. Another says itself that it
            // draws tiles, once the local roots lost what the one before had.
            self.on = false;
            self.recording = None;
            for (index, _) in recorded.drain(..) {
                rastered[index] = Some(Rastered::Gone);
            }
            return;
        };
        let tiles = recorded.iter().map(|&(_, tile)| tile).collect();
        let words = u32::try_from(self.words.len());
        let batch = GpuRasterMsg::Draw(TileBatch {
            sink,
            tiles: BoundedVec::try_new(tiles).expect("no more than a batch has"),
            words: words.expect("a recorder's batch is no longer than its limit"),
            commands,
        });
        if !begins || self.send(GpuRasterMsg::Begin) {
            self.send(batch);
        }
        for (index, BatchTile { mailbox, size }) in recorded.drain(..) {
            rastered[index] = Some(Rastered::Pixels {
                size,
                image: images.drawn_in_viz(mailbox),
                cpu_only: CpuOnly::default(),
                skipped: Vec::new(),
            });
        }
    }

    /// `msg` to the GPU process, as [`SharedImages::send`] sends Viz its own:
    /// with none there, the local roots are told their context is lost.
    /// Whether there is one.
    fn send(&mut self, msg: GpuRasterMsg) -> bool {
        let Some(link) = &self.link else { return false };
        match (link.send)(msg) {
            Ok(()) => return true,
            Err(SendError::Gone) => {}
            Err(SendError::Refused) => {
                if cfg!(debug_assertions) {
                    panic!("a message to the GPU process about tiles was refused");
                }
                tracing::error!("a message to the GPU process about tiles was refused");
            }
        }
        self.recording = None;
        false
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
