//! Tiles that the GPU process fills: their shapes, glyphs and paints are
//! worked out here, without a GPU, and written down with the passes that
//! draw them, as words the GPU process checks and plays
//! (`cc::GpuRasterBufferProvider` with Chromium's `RasterInterface`, which
//! writes paint ops: there the GPU process works out the shapes too).

use std::sync::Arc;

use compositor_paint::DisplayItemList;
use gfx::{Color, Size};
use vello_cpu::kurbo::{Affine, Rect, Shape};
use vello_cpu::peniko::FontData;
use vello_cpu::{
    BlurredRoundedRectDraw, Clip, FillDraw, ImageSource, Layer, Paint, Pixmap, ResetOptions,
    StrokeDraw,
};
use vello_gpu::remote::{BatchLimits, Recorder};
use vello_gpu::{
    GlyphCacheConfig, MemorySettings, RenderError, RenderSettings, RenderSize, Resources, Scene,
    SizeU16, TextureId, TextureRegion,
};

use crate::context::Context;
use crate::gpu_images::{CellOf, GpuImages, ImageChanges, NoRoom};
use crate::vello_backend::gpu_canvas::{CanvasDrawing, build_canvas_scene};
use crate::{ImageDecodeRequest, PlaybackOptions, PlaybackParams, RasterCache, vello_backend};

/// What the GPU process has of a renderer process's from one batch to the
/// next: glyphs, and images.
pub(crate) struct OnGpu {
    glyphs: Resources,
    images: GpuImages,
    /// The patterns' cells that the tile draws with and that have to be drawn
    /// before it, one that another draws with before that.
    cells: Vec<(TextureId, Scene)>,
}

impl OnGpu {
    /// The tile is in the batch, or isn't: then the cells left aren't either.
    fn end_tile(&mut self, recorded: bool) {
        for (id, _) in self.cells.drain(..) {
            self.images.drop_cell(id);
        }
        self.images.end_tile(recorded);
    }
}

impl Context for Scene {
    const ALL: bool = false;
    type Resources = OnGpu;
    type Glyphs<'r> = vello_gpu::GpuGlyphRunBackend<'r>;

    fn textures(on_gpu: &mut OnGpu) -> Option<&mut GpuImages> {
        Some(&mut on_gpu.images)
    }

    fn cell(
        on_gpu: &mut OnGpu,
        cell: &CellOf<'_>,
        draw: impl FnOnce(&mut Self, &mut OnGpu) -> bool,
    ) -> Option<ImageSource> {
        let id = if let Some(id) = on_gpu.images.cell(cell) {
            id
        } else {
            let (width, height) = cell.size;
            let mut scene = Self::new(width, height);
            let is_whole = draw(&mut scene, on_gpu);
            let id = on_gpu.images.add_cell(cell, is_whole)?;
            on_gpu.cells.push((id, scene));
            id
        };
        let whole = TextureRegion::Full;
        Some(ImageSource::external_texture(id, whole, true))
    }

    fn width(&self) -> u16 {
        self.width()
    }

    fn height(&self) -> u16 {
        self.height()
    }

    fn push_clip(&mut self, clip: Clip<'_>, transform: Affine) {
        self.push_clip(clip, transform);
    }

    fn pop_clip(&mut self) {
        self.pop_clip();
    }

    fn push_layer(&mut self, layer: Layer<'_>, transform: Affine) {
        self.push_layer(layer, transform);
    }

    fn pop_layer(&mut self) {
        self.pop_layer();
    }

    fn fill(&mut self, draw: FillDraw<'_>) {
        self.fill(draw);
    }

    fn stroke(&mut self, draw: StrokeDraw<'_>) {
        self.stroke(draw);
    }

    fn fill_blurred_rounded_rect(&mut self, draw: BlurredRoundedRectDraw<'_>) {
        self.fill_blurred_rounded_rect(draw);
    }

    fn glyph_run<'r>(
        &'r mut self,
        on_gpu: &'r mut OnGpu,
        font: &FontData,
        paint: &'r Paint,
        transform: Affine,
    ) -> glifo::GlyphRunBuilder<'r, Self::Glyphs<'r>> {
        self.glyph_run(&mut on_gpu.glyphs, font, paint, transform)
            .atlas_cache(true)
    }
}

/// What the GPU process's half was made with: this half has to keep to the
/// same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuRasterLimits {
    /// The largest side of a texture, in pixels.
    pub max_texture_side: u16,
    /// The glyph cache: how many pages it has at most, and a page's side in
    /// pixels.
    pub glyph_pages: u8,
    pub glyph_page_side: u16,
    /// What layers are drawn into: how many textures at most, and how wide
    /// and how high one may be, in pixels.
    pub layer_textures: u8,
    pub layer_size: (u16, u16),
    /// The images it keeps: their pixels in bytes, and how many.
    pub image_bytes: usize,
    pub images: usize,
    /// How much a batch may be: commands, and bytes.
    pub batch_commands: u32,
    pub batch_bytes: usize,
    /// How many images it may draw itself.
    pub batch_images: usize,
    /// How many others may be lent to it, and how many
    /// [videos](crate::CanvasDrawing::videos) besides.
    pub batch_lent: usize,
    pub batch_videos: usize,
}

impl GpuRasterLimits {
    pub(crate) fn memory_settings(&self) -> MemorySettings {
        let mut memory = MemorySettings::default();
        memory.glyph_atlas_config.max_atlases = self.glyph_pages.into();
        memory.glyph_atlas_config.atlas_size = (self.glyph_page_side, self.glyph_page_side);
        memory.layers_config.max_textures = Some(self.layer_textures.into());
        let (width, height) = self.layer_size;
        memory.layers_config.max_texture_size = SizeU16::from_wh(width, height);
        memory
    }
}

/// Why a tile isn't in the batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotRecorded {
    /// Only a CPU draws it.
    CpuOnly,
    /// It may fit into the next batch, once this one is finished.
    BatchFull,
    /// It is too much for a batch, even alone: as one, only a CPU draws it.
    TooLarge,
    /// The recorder is broken, and so is its batch: the GPU process's half
    /// has to be replaced with it.
    Broken,
}

/// The pixels of a tile that the CPU draws for the GPU process to have:
/// premultiplied RGBA8, rows tightly packed.
#[derive(Debug, Clone)]
pub struct TilePixels(Arc<Pixmap>);

impl TilePixels {
    /// Of `size`, transparent: `None` if no texture is as large.
    pub fn new(size: Size) -> Option<Self> {
        let (width, height) = (size.width.try_into().ok()?, size.height.try_into().ok()?);
        Some(Self(Arc::new(Pixmap::new(width, height))))
    }

    pub fn size(&self) -> Size {
        Size::new(self.0.width().into(), self.0.height().into())
    }

    pub fn bytes(&self) -> &[u8] {
        self.0.data_as_u8_slice()
    }

    /// To draw in: once recorded they are the batch's too, and are copied.
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        Arc::make_mut(&mut self.0).data_as_u8_slice_mut()
    }
}

/// Records tiles for one renderer process, with the glyphs it had drawn
/// into the GPU process's glyph cache and the images that has. Every batch
/// has to be played, in order: if one is lost, both halves are replaced.
pub struct TileRecorder {
    scene: Scene,
    recorder: Recorder,
    on_gpu: OnGpu,
    max_texture_side: u16,
    /// What a batch that has more is finished at: far from its limits, so
    /// that the next tile's new glyphs have room.
    soft: BatchLimits,
    /// And with this much of new images: until they are sent, their pixels
    /// are kept here, whatever the cache lets go of.
    soft_images: usize,
    broken: bool,
}

impl std::fmt::Debug for TileRecorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TileRecorder")
            .field("commands", &self.commands())
            .field("size", &self.size())
            .field("broken", &self.broken)
            .finish_non_exhaustive()
    }
}

impl TileRecorder {
    pub fn new(limits: &GpuRasterLimits) -> Self {
        let settings = RenderSettings::default()
            .with_memory_settings(limits.memory_settings())
            // Glyphs stay until there is no room for another.
            .with_glyph_cache_config(GlyphCacheConfig {
                max_entry_age: u64::MAX,
                eviction_frequency: u64::MAX,
                ..GlyphCacheConfig::default()
            });
        let batch = BatchLimits {
            commands: limits.batch_commands,
            bytes: limits.batch_bytes,
        };
        let (recorder, glyphs) = Recorder::new(settings, batch, limits.max_texture_side);
        Self {
            scene: Scene::new(1, 1),
            recorder,
            on_gpu: OnGpu {
                glyphs,
                images: GpuImages::new(limits),
                cells: Vec::new(),
            },
            max_texture_side: limits.max_texture_side,
            soft: BatchLimits {
                commands: limits.batch_commands / 4,
                bytes: limits.batch_bytes / 4,
            },
            soft_images: limits.image_bytes / 16,
            broken: false,
        }
    }

    /// The commands recorded since the last batch.
    pub fn commands(&self) -> u32 {
        self.recorder.commands()
    }

    /// The batch's size in bytes, with what was recorded since the last.
    pub fn size(&self) -> usize {
        self.recorder.size()
    }

    /// The images that the GPU process has, or is to be sent with this batch:
    /// they aren't decoded to be drawn.
    pub(crate) fn images(&self) -> &GpuImages {
        &self.on_gpu.images
    }

    /// Records `ops` of `list` as `params` say, as the batch's `target`th
    /// tile, which are recorded in order, and returns the images left out of
    /// it under `options`. What was recorded of a tile that isn't in the batch
    /// in the end (glyphs, patterns) is of use to those after it.
    pub fn record(
        &mut self,
        target: u32,
        list: &DisplayItemList,
        ops: &[usize],
        params: &PlaybackParams,
        cache: &RasterCache,
        options: PlaybackOptions,
    ) -> Result<Vec<ImageDecodeRequest>, NotRecorded> {
        let size = crate::playback_size(params);
        let of_scene = self.begin(size)?;
        let _span = trace_event::trace_event!(
            "raster::record",
            w = size.width,
            h = size.height,
            ops = ops.len(),
            of = list.ops().len()
        );
        let result = crate::caught(cache, || {
            self.reset_scene(of_scene);
            let (cpu_only, skipped) = vello_backend::build_scene(
                &mut self.scene,
                &mut self.on_gpu,
                list,
                ops,
                params,
                &cache.vello,
                options,
            );
            let recorded = self.record_scene(target, params.clear_color, cpu_only);
            self.on_gpu.end_tile(recorded.is_ok());
            recorded.map(|()| skipped)
        });
        self.unless_panicked(result)
    }

    /// Records what `drawing` says as the batch's `target`th tile: a canvas's
    /// next picture, as large as the canvas. If the one it has shows in it, what
    /// is returned is what the batch calls that, for the GPU process to have it
    /// be drawn with. [`TooLarge`](NotRecorded::TooLarge), it may be recorded in
    /// [parts](CanvasDrawing::part).
    pub fn record_canvas(
        &mut self,
        target: u32,
        drawing: &CanvasDrawing<'_>,
        cache: &RasterCache,
    ) -> Result<Option<u64>, NotRecorded> {
        let size = drawing.size;
        let of_scene = self.begin(size)?;
        let _span = trace_event::trace_event!(
            "raster::record_canvas",
            w = size.width,
            h = size.height,
            ops = drawing.part.len(),
            of = drawing.ops.len()
        );
        let result = crate::caught(cache, || {
            self.reset_scene(of_scene);
            self.on_gpu.images.lend(drawing.on_gpu, drawing.videos);
            let picture = drawing
                .shows_picture()
                .then(|| self.on_gpu.images.picture(of_scene));
            let cpu_only = build_canvas_scene(
                &mut self.scene,
                &mut self.on_gpu,
                drawing,
                picture,
                &cache.vello,
            );
            let recorded = self.record_scene(target, Color::TRANSPARENT, cpu_only);
            self.on_gpu.end_tile(recorded.is_ok());
            recorded.map(|()| picture.map(|id| id.0))
        });
        self.unless_panicked(result)
    }

    /// The sides of the scene of a tile of `size`, if it may be in this batch.
    fn begin(&self, size: Size) -> Result<(u16, u16), NotRecorded> {
        if self.broken {
            return Err(NotRecorded::Broken);
        }
        let side = |side: u32| {
            let side = u16::try_from(side).ok()?;
            (1..=self.max_texture_side).contains(&side).then_some(side)
        };
        let (Some(width), Some(height)) = (side(size.width), side(size.height)) else {
            return Err(NotRecorded::CpuOnly);
        };
        if self.is_batch_full() {
            return Err(NotRecorded::BatchFull);
        }
        Ok((width, height))
    }

    /// Has nothing drawn yet of the next tile, whose sides are `size`.
    fn reset_scene(&mut self, size: (u16, u16)) {
        self.on_gpu.images.begin_tile();
        self.scene.reset_with(ResetOptions {
            size: Some(size),
            shrink: false,
        });
    }

    /// What was recorded, unless it panicked, with this `message`.
    fn unless_panicked<T>(
        &mut self,
        recorded: Result<Result<T, NotRecorded>, String>,
    ) -> Result<T, NotRecorded> {
        recorded.unwrap_or_else(|message| {
            tracing::error!(%message, "raster: recording a tile panicked");
            self.broken = true;
            Err(NotRecorded::Broken)
        })
    }

    /// Whether the next tile is for another batch.
    fn is_batch_full(&self) -> bool {
        self.recorder.commands() > self.soft.commands
            || self.recorder.size() > self.soft.bytes
            || self.on_gpu.images.new_bytes() > self.soft_images
    }

    /// Records `pixels`, drawn here, as the batch's `target`th tile: one that
    /// [`record`](Self::record) left to the CPU. They go as an image that no
    /// other tile draws.
    pub fn record_pixels(&mut self, target: u32, pixels: &TilePixels) -> Result<(), NotRecorded> {
        let (width, height) = self.begin(pixels.size())?;
        self.reset_scene((width, height));
        let TilePixels(pixels) = pixels;
        if let Some(id) = self.on_gpu.images.texture_once(pixels) {
            let paint = vello_backend::texture_paint(id);
            let all = Rect::new(0.0, 0.0, width.into(), height.into());
            self.scene.fill(FillDraw::new(&all.to_path(0.1), &paint));
        }
        let recorded = self.record_scene(target, Color::TRANSPARENT, false);
        self.on_gpu.end_tile(recorded.is_ok());
        recorded
    }

    /// Records the tile's scene over `clear_color`, after the patterns' cells
    /// that it needs, unless `cpu_only` or its images tell it can't be drawn.
    fn record_scene(
        &mut self,
        target: u32,
        clear_color: Color,
        cpu_only: bool,
    ) -> Result<(), NotRecorded> {
        let first = self.recorder.commands() == 0;
        if cpu_only {
            // What it drew before that may have put glyphs into the cache
            // that are yet to be drawn there: they are, with the next tile.
            return Err(NotRecorded::CpuOnly);
        }
        match self.on_gpu.images.no_room() {
            Some(NoRoom::InBatch) if !first => return Err(NotRecorded::BatchFull),
            Some(NoRoom::InBatch) => return Err(NotRecorded::TooLarge),
            Some(NoRoom::AtAll) => return Err(NotRecorded::CpuOnly),
            None => {}
        }
        let _record = trace_event::trace_event!("raster::batch");
        let not_recorded = |error: RenderError| match error {
            RenderError::BatchTooLarge if first => NotRecorded::TooLarge,
            RenderError::BatchTooLarge => NotRecorded::BatchFull,
            RenderError::GlyphsNotDrawn(_) => {
                tracing::error!(%error, "raster: the glyph cache is broken");
                NotRecorded::Broken
            }
            _ => {
                tracing::debug!(%error, "raster: a tile only the CPU draws");
                NotRecorded::CpuOnly
            }
        };
        let OnGpu {
            glyphs,
            images,
            cells,
        } = &mut self.on_gpu;
        let mut record = |scene: &Scene, clear: Color, images: &GpuImages| {
            // The commands count the cells as well.
            let cells = u32::try_from(images.cells_drawn()).unwrap_or(u32::MAX);
            let size = RenderSize {
                width: scene.width(),
                height: scene.height(),
            };
            let (target, clear) = (target.saturating_add(cells), vello_backend::color(clear));
            let texture_size = |id| images.size(id);
            self.recorder
                .record(scene, glyphs, target, size, clear, texture_size)
                .map_err(not_recorded)
        };
        let mut recorded = Ok(());
        for (id, scene) in cells.drain(..) {
            recorded = recorded.and_then(|()| {
                if !images.has_room_for_cell() {
                    // The next has those that this one draws.
                    return Err(NotRecorded::BatchFull);
                }
                record(&scene, Color::TRANSPARENT, images)
            });
            match recorded {
                Ok(()) => images.drew_cell(id, target),
                Err(_) => images.drop_cell(id),
            }
        }
        let recorded = recorded.and_then(|()| record(&self.scene, clear_color, images));
        self.broken |= recorded == Err(NotRecorded::Broken);
        recorded
    }

    /// Ends the batch, its words after what `words` has: what the GPU
    /// process plays, unless this recorder is broken, once it has done what
    /// is returned.
    pub fn finish(&mut self, words: &mut Vec<u32>) -> ImageChanges {
        self.recorder.finish(words);
        self.on_gpu.images.end_batch()
    }

    /// Between batches: the GPU process's images that nobody has any more, by what the
    /// batches called them. It is to let go of them, as the next batch may be long in coming.
    pub fn take_gone_images(&mut self) -> Vec<u64> {
        self.on_gpu.images.take_gone()
    }

    /// Lets go of the pixels that `cache` has of the images sent with the
    /// batches finished since the last time. The tiles draw the GPU process's
    /// from then on, and what is seldom needed again is as large as those:
    /// `cc::GpuImageDecodeCache` keeps none either. After the last batch of a
    /// frame, as more than one of them may draw an image, each at a size of its
    /// own.
    pub fn let_go_of_sent(&mut self, cache: &RasterCache) {
        cache.vello.let_go(&self.on_gpu.images.take_sent());
    }
}
