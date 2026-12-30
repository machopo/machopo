//! Tiles that the GPU process fills: their shapes, glyphs and paints are
//! worked out here, without a GPU, and written down with the passes that
//! draw them, as words the GPU process checks and plays
//! (`cc::GpuRasterBufferProvider` with Chromium's `RasterInterface`, which
//! writes paint ops: there the GPU process works out the shapes too).

use compositor_paint::DisplayItemList;
use vello_cpu::kurbo::Affine;
use vello_cpu::peniko::FontData;
use vello_cpu::{BlurredRoundedRectDraw, Clip, FillDraw, Layer, Paint, ResetOptions, StrokeDraw};
use vello_gpu::remote::{BatchLimits, Recorder};
use vello_gpu::{
    GlyphCacheConfig, MemorySettings, RenderError, RenderSettings, RenderSize, Resources, Scene,
    SizeU16,
};

use crate::context::Context;
use crate::{PlaybackOptions, PlaybackParams, RasterCache, vello_backend};

impl Context for Scene {
    const ALL: bool = false;
    type Resources = Resources;
    type Glyphs<'r> = vello_gpu::GpuGlyphRunBackend<'r>;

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
        resources: &'r mut Resources,
        font: &FontData,
        paint: &'r Paint,
        transform: Affine,
    ) -> glifo::GlyphRunBuilder<'r, Self::Glyphs<'r>> {
        self.glyph_run(resources, font, paint, transform)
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
    /// What layers are drawn into: how many textures at most, and the largest
    /// side of one, in pixels.
    pub layer_textures: u8,
    pub layer_side: u16,
    /// How much a batch may be: commands, and bytes.
    pub batch_commands: u32,
    pub batch_bytes: usize,
}

impl GpuRasterLimits {
    pub(crate) fn memory_settings(&self) -> MemorySettings {
        let mut memory = MemorySettings::default();
        memory.glyph_atlas_config.max_atlases = self.glyph_pages.into();
        memory.glyph_atlas_config.atlas_size = (self.glyph_page_side, self.glyph_page_side);
        memory.layers_config.max_textures = Some(self.layer_textures.into());
        memory.layers_config.max_texture_size = SizeU16::new(self.layer_side);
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
    /// The recorder is broken, and so is its batch: the GPU process's half
    /// has to be replaced with it.
    Broken,
}

/// Records tiles for one renderer process, with the glyphs it had drawn
/// into the GPU process's glyph cache. Every batch has to be played, in
/// order: if one is lost, both halves are replaced.
pub struct TileRecorder {
    scene: Scene,
    recorder: Recorder,
    resources: Resources,
    max_texture_side: u16,
    /// What a batch that has more is finished at: far from its limits, so
    /// that the next tile's new glyphs have room.
    soft: BatchLimits,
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
        let (recorder, resources) = Recorder::new(settings, batch, limits.max_texture_side);
        Self {
            scene: Scene::new(1, 1),
            recorder,
            resources,
            max_texture_side: limits.max_texture_side,
            soft: BatchLimits {
                commands: limits.batch_commands / 4,
                bytes: limits.batch_bytes / 4,
            },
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

    /// Records `ops` of `list` as `params` say, as the batch's `target`th
    /// tile. What was recorded of a tile that isn't in the batch in the end
    /// (glyphs) is of use to those after it.
    pub fn record(
        &mut self,
        target: u32,
        list: &DisplayItemList,
        ops: &[usize],
        params: &PlaybackParams,
        cache: &RasterCache,
    ) -> Result<(), NotRecorded> {
        if self.broken {
            return Err(NotRecorded::Broken);
        }
        let size = crate::playback_size(params);
        let side = |side: u32| {
            let side = u16::try_from(side).ok()?;
            (1..=self.max_texture_side).contains(&side).then_some(side)
        };
        let (Some(width), Some(height)) = (side(size.width), side(size.height)) else {
            return Err(NotRecorded::CpuOnly);
        };
        let _span = trace_event::trace_event!(
            "raster::record",
            w = size.width,
            h = size.height,
            ops = ops.len(),
            of = list.ops().len()
        );
        let result = crate::caught(cache, || {
            self.record_sized(target, list, ops, params, cache, (width, height))
        });
        match result {
            Ok(recorded) => recorded,
            Err(message) => {
                tracing::error!(%message, "raster: recording a tile panicked");
                self.broken = true;
                Err(NotRecorded::Broken)
            }
        }
    }

    fn record_sized(
        &mut self,
        target: u32,
        list: &DisplayItemList,
        ops: &[usize],
        params: &PlaybackParams,
        cache: &RasterCache,
        (width, height): (u16, u16),
    ) -> Result<(), NotRecorded> {
        let first = self.recorder.commands() == 0;
        if self.recorder.commands() > self.soft.commands || self.recorder.size() > self.soft.bytes {
            return Err(NotRecorded::BatchFull);
        }
        self.scene.reset_with(ResetOptions {
            size: Some((width, height)),
            shrink: false,
        });
        let (cpu_only, _) = vello_backend::build_scene(
            &mut self.scene,
            &mut self.resources,
            list,
            ops,
            params,
            &cache.vello,
            PlaybackOptions::default(),
        );
        if cpu_only.any() {
            // What it drew before that may have put glyphs into the cache
            // that are yet to be drawn there: they are, with the next tile.
            return Err(NotRecorded::CpuOnly);
        }
        let _record = trace_event::trace_event!("raster::batch");
        let recorded = self.recorder.record(
            &self.scene,
            &mut self.resources,
            target,
            RenderSize { width, height },
            vello_backend::color(params.clear_color),
            // Images are drawn by the CPU.
            |_| None,
        );
        recorded.map_err(|error| match error {
            RenderError::BatchTooLarge if !first => NotRecorded::BatchFull,
            RenderError::GlyphsNotDrawn(_) => {
                tracing::error!(%error, "raster: the glyph cache is broken");
                self.broken = true;
                NotRecorded::Broken
            }
            _ => {
                tracing::debug!(%error, "raster: a tile only the CPU draws");
                NotRecorded::CpuOnly
            }
        })
    }

    /// Ends the batch, its words after what `words` has: what the GPU
    /// process plays, unless this recorder is broken.
    pub fn finish(&mut self, words: &mut Vec<u32>) {
        self.recorder.finish(words);
    }
}
