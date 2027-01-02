//! Clients' tiles, and their canvases' pictures, drawn on Viz's device
//! (`protocol::gpu_raster`; Chromium's `RasterDecoder`): what a renderer process's
//! recorder wrote is checked and encoded by its player (`vello_gpu::remote`), which
//! has the glyphs drawn for the batches before, beside the images that were sent
//! for them (`ServiceTransferCache`).
//!
//! A batch is untrusted: whatever its words are, it draws nothing but its own
//! tiles, its glyph cache and its layers, with nothing but its recorder's
//! images, all of whose pixels have come, the pictures that its tiles are
//! drawn over, and those that it is lent. What goes wrong in drawing one is no one's
//! but its process's: that draws all of its tiles itself from then on.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::thread::JoinHandle;

use base::memory::{self, Part};
use base::memory_dump::{Counted, Kind};
use crossbeam_channel::Receiver;
use protocol::SharedBuffer;
use protocol::gpu_channel::GpuRasterDrivers;
use protocol::gpu_raster::{
    BatchImage, DrawnOver, GLYPH_PAGE_SIDE, GLYPH_PAGES, ImagePart, LAYER_TEXTURES,
    MAX_BATCH_BYTES, MAX_BATCH_COMMANDS, RasterRecorder,
};
use protocol::viz::ChildProcessId;
use vello_gpu::remote::{BatchLimits, PlayError, Player, PlayerPrograms};
use vello_gpu::{MemorySettings, RenderSettings, SizeU16, TextureBindings, TextureId};

use crate::display::{
    BeforeTiles, Lent, NoMoreTiles, RecorderId, SharedImageHandle, TileToDraw, Tiles,
    TilesNotDrawn, VideoToLend,
};
use crate::gpu_context::{DRAWN_ON, GpuContext, GpuError, ImageRows, RENDER_PASS_FORMAT};
use crate::gpu_texture::Texture;
use crate::webgl_converter::as_canvas;
use crate::wgpu_renderer::{
    UploadedResource, shared_image_of_canvas, shared_image_of_tile, uploaded,
};

#[cfg(test)]
mod tests;

/// How much of the memory a batch is copied into is kept for the next.
const KEPT_WORDS: usize = 1 << 18;

/// How many bytes of images wait for the batch that draws them, in buffers of
/// the GPU's: past it they are copied out of those without it.
const MAX_WAITING_BYTES: usize = 8 << 20;

/// What draws the tiles of each renderer process, on one device.
#[derive(Default)]
pub(crate) struct GpuRaster {
    drivers: GpuRasterDrivers,
    programs: Programs,
    clients: HashMap<RecorderId, Drawn>,
    /// The processes that draw their tiles themselves, for as long as they have
    /// their channels: none of their recorders is a client.
    refused: HashSet<ChildProcessId>,
    /// What a batch is copied into, out of the memory its renderer can write,
    /// before it is checked.
    words: Vec<u32>,
}

/// What every player draws with: its shaders, compiled.
#[derive(Default)]
enum Programs {
    /// None: no tiles are drawn here.
    #[default]
    None,
    Compiling(Compiling),
    Compiled(Box<PlayerPrograms>),
}

/// The thread that compiles them, which others don't wait for: the renderers
/// draw their tiles themselves meanwhile.
struct Compiling {
    thread: JoinHandle<Option<PlayerPrograms>>,
    /// Hung up as the thread is over.
    over: Receiver<Infallible>,
}

/// The images that a recorder's commands draw with, by what it calls them.
#[derive(Default)]
struct Images {
    views: TextureBindings,
    /// The textures of those that are its own. A view has its texture stay without what
    /// counts that, which stays with this.
    own: HashMap<TextureId, Texture>,
}

impl Images {
    fn contains(&self, id: TextureId) -> bool {
        self.views.contains(id)
    }

    /// `texture` is the recorder's image `id`. Its view.
    fn insert(&mut self, id: TextureId, texture: Texture) -> wgpu::TextureView {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.views.insert(id, view.clone());
        self.own.insert(id, texture);
        view
    }

    /// `view` is called `id`, of a picture that is another's.
    fn lend(&mut self, id: TextureId, view: wgpu::TextureView) {
        self.views.insert(id, view);
    }

    fn remove(&mut self, id: TextureId) {
        self.views.remove(id);
        self.own.remove(&id);
    }
}

/// What a recorder's next tiles build on.
struct Drawn {
    player: Player,
    /// What the player has of the GPU's memory.
    counted: Counted,
    /// Its images, by what it calls them.
    images: Images,
    /// The image whose rows are coming, and how many have.
    coming: Option<(Texture, u32)>,
    /// Has the images' pixels copied to them before the next batch, and how
    /// many bytes.
    copies: Option<(wgpu::CommandEncoder, usize)>,
}

impl GpuRaster {
    /// Has tiles drawn on `gpu`, and on those that come after it, if it is one
    /// of `drivers`: once its shaders are compiled.
    pub(crate) fn open(&mut self, gpu: &Arc<GpuContext>, drivers: GpuRasterDrivers) {
        self.drivers = drivers;
        let device_type = gpu.adapter.get_info().device_type;
        let is_one = match drivers {
            GpuRasterDrivers::Off => false,
            GpuRasterDrivers::Gpu => device_type != wgpu::DeviceType::Cpu,
            GpuRasterDrivers::Any => true,
        };
        if !is_one {
            tracing::info!(?drivers, ?device_type, "viz: no tiles are drawn on the GPU");
            return;
        }
        let (over, is_over) = crossbeam_channel::bounded(0);
        let gpu = Arc::clone(gpu);
        let compile = move || {
            let _part = memory::part(Part::Raster);
            let programs = compile(&gpu);
            drop(over);
            programs
        };
        let thread = std::thread::Builder::new()
            .name("GpuRasterCompile".into())
            .spawn(compile);
        match thread {
            Ok(thread) => {
                self.programs = Programs::Compiling(Compiling {
                    thread,
                    over: is_over,
                });
            }
            Err(error) => {
                tracing::warn!(%error, "viz: no tiles are drawn on the GPU: no thread for its shaders");
            }
        }
    }

    /// What is ready once the shaders are compiled, or can't be: none if they
    /// aren't being.
    pub(crate) fn compiling(&self) -> Option<&Receiver<Infallible>> {
        match &self.programs {
            Programs::Compiling(compiling) => Some(&compiling.over),
            Programs::None | Programs::Compiled(_) => None,
        }
    }

    /// Takes the shaders, waiting for them if they aren't compiled yet: whether
    /// there are any, and tiles are drawn from now on.
    pub(crate) fn compiled(&mut self) -> bool {
        if let Programs::Compiling(Compiling { thread, .. }) = std::mem::take(&mut self.programs)
            // A panic is told by the thread's own message.
            && let Ok(Some(programs)) = thread.join()
        {
            self.programs = Programs::Compiled(Box::new(programs));
            return true;
        }
        tracing::warn!("viz: no tiles are drawn on the GPU: its shaders didn't compile");
        false
    }

    /// The device was lost, and what was on it goes.
    pub(crate) fn lose_device(&mut self) {
        self.clients.clear();
        if let Programs::Compiling(Compiling { thread, .. }) = std::mem::take(&mut self.programs) {
            // It holds the device, which is to be gone before the next is made.
            drop(thread.join());
        }
    }

    /// There is another device, which draws them if it can.
    pub(crate) fn take_new_device(&mut self, gpu: &Arc<GpuContext>) {
        self.open(gpu, self.drivers);
    }

    /// Draws no more of `process`'s tiles.
    pub(crate) fn no_more_tiles(&mut self, process: ChildProcessId, why: NoMoreTiles) {
        self.clients.retain(|of, _| of.process != process);
        match why {
            NoMoreTiles::Refused => self.refused.insert(process),
            NoMoreTiles::Gone => self.refused.remove(&process),
        };
    }

    /// Does `what` for `of`: false, if the GPU couldn't, and its process draws its
    /// tiles itself from now on.
    pub(crate) fn before_tiles(
        &mut self,
        gpu: &GpuContext,
        of: RecorderId,
        what: BeforeTiles,
    ) -> bool {
        let _part = memory::part(memory_part(of.recorder));
        // Whoever was refused still is.
        if self.refused.contains(&of.process) {
            return true;
        }
        if let BeforeTiles::Begin | BeforeTiles::LetGo = what {
            // Its textures go before others are made.
            self.clients.remove(&of);
        }
        // What builds on something that is gone does nothing.
        match (what, &self.programs, self.clients.get_mut(&of)) {
            (BeforeTiles::Begin, Programs::Compiled(programs), _) => {
                let player = Player::new(programs, settings(of.recorder), LIMITS);
                let begun = Drawn {
                    counted: Counted::new(Kind::Raster, player.gpu_bytes()),
                    player,
                    images: Images::default(),
                    coming: None,
                    copies: None,
                };
                self.clients.insert(of, begun);
            }
            (BeforeTiles::LetGoOfImages(images), _, Some(drawn)) => drawn.let_go_of(&images),
            (BeforeTiles::Images { parts, pixels }, _, Some(drawn)) => {
                let _images = trace_event::trace_event!("GpuRaster::Images", parts = parts.len());
                let ((), error) = gpu.scoped("images of tiles", || {
                    drawn.add_images(gpu, &parts, &pixels);
                });
                if error.is_some() && !gpu.is_lost() {
                    tracing::error!(
                        ?of,
                        "viz: a process's tiles aren't drawn on the GPU any more: no images"
                    );
                    self.no_more_tiles(of.process, NoMoreTiles::Refused);
                    return false;
                }
            }
            _ => {}
        }
        true
    }

    /// As [`DirectRenderer::draw_webgl`](crate::DirectRenderer::draw_webgl). Once the GPU
    /// couldn't, its process draws its tiles itself, and its canvases.
    pub(crate) fn draw_webgl(
        &mut self,
        gpu: &GpuContext,
        process: ChildProcessId,
        picture: &SharedImageHandle,
        size: gfx::Size,
    ) -> Result<Option<SharedImageHandle>, TilesNotDrawn> {
        if self.refused.contains(&process) {
            return Ok(None);
        }
        let Some(picture) = uploaded(gpu, picture).filter(|picture| picture.size == size) else {
            return Ok(None);
        };
        let (made, error) = gpu.scoped("a picture of WebGL's", || as_canvas(gpu, picture));
        if gpu.is_lost() {
            return Ok(None);
        }
        if error.is_some() {
            self.no_more_tiles(process, NoMoreTiles::Refused);
            return Err(TilesNotDrawn::Failed);
        }
        Ok(Some(shared_image_of_canvas(gpu, made)))
    }

    /// Draws `tiles`, each on a texture of its own.
    pub(crate) fn draw(
        &mut self,
        gpu: &GpuContext,
        mut tiles: Tiles<'_>,
    ) -> Result<Vec<Option<SharedImageHandle>>, TilesNotDrawn> {
        let of = tiles.of;
        let _part = memory::part(memory_part(of.recorder));
        let (Programs::Compiled(programs), Some(client)) =
            (&self.programs, self.clients.get_mut(&of))
        else {
            // It was refused, or what it builds on is gone.
            return Err(TilesNotDrawn::Dropped);
        };
        let _draw = trace_event::trace_event!("GpuRaster::Draw", tiles = tiles.tiles.len());
        let copied = copy(&tiles.commands, tiles.words, &mut self.words);
        // The renderer writes its next into them.
        tiles.commands.clear();
        let drawn = if copied {
            client.draw(gpu, programs, &self.words, &tiles)
        } else {
            Err(TilesNotDrawn::Invalid)
        };
        self.words.truncate(KEPT_WORDS);
        self.words.shrink_to(KEPT_WORDS);
        if !gpu.is_lost() {
            // Their decoders write over them once they have them back.
            for picture in tiles.videos.into_iter().filter_map(|video| video.picture) {
                Arc::unwrap_or_clone(picture).drop_once_read(gpu);
            }
        }
        match &drawn {
            // What is on a lost device goes with it.
            Ok(_) | Err(TilesNotDrawn::Dropped) => {}
            Err(why @ (TilesNotDrawn::Invalid | TilesNotDrawn::Failed)) => {
                tracing::error!(
                    ?of,
                    ?why,
                    "viz: a process's tiles aren't drawn on the GPU any more"
                );
                self.no_more_tiles(of.process, NoMoreTiles::Refused);
            }
        }
        drawn
    }
}

/// The thread that compiles has the device too, which is to go with its renderer
/// and not after.
impl Drop for GpuRaster {
    fn drop(&mut self) {
        self.lose_device();
    }
}

fn compile(gpu: &GpuContext) -> Option<PlayerPrograms> {
    let _compile = trace_event::trace_event!("GpuRaster::Compile");
    let start = std::time::Instant::now();
    let (programs, error) = gpu.scoped("the shaders that draw tiles", || {
        PlayerPrograms::new(&gpu.device, RENDER_PASS_FORMAT, None)
    });
    if error.is_some() || gpu.is_lost() {
        return None;
    }
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    tracing::info!(ms, "viz: the shaders that draw tiles are compiled");
    Some(programs)
}

const LIMITS: BatchLimits = BatchLimits {
    commands: MAX_BATCH_COMMANDS,
    bytes: MAX_BATCH_BYTES,
};

/// What the memory is for that drawing `recorder`'s batches takes.
fn memory_part(recorder: RasterRecorder) -> Part {
    match recorder {
        RasterRecorder::Tiles => Part::Raster,
        RasterRecorder::Canvases => Part::Canvas,
    }
}

/// What `recorder`'s glyphs and layers are kept in: what it is made with
/// (`raster::GpuRasterLimits`).
fn settings(recorder: RasterRecorder) -> RenderSettings {
    let mut memory = MemorySettings::default();
    memory.glyph_atlas_config.max_atlases = GLYPH_PAGES.into();
    memory.glyph_atlas_config.atlas_size = (GLYPH_PAGE_SIDE, GLYPH_PAGE_SIDE);
    memory.layers_config.max_textures = Some(LAYER_TEXTURES.into());
    let (width, height) = recorder.layer_size();
    memory.layers_config.max_texture_size = SizeU16::from_wh(width, height);
    RenderSettings::default().with_memory_settings(memory)
}

/// The `count` words that are in `regions`, one after another, in `words`: false,
/// if there are fewer, or they can't be read.
fn copy(regions: &[SharedBuffer], count: u32, words: &mut Vec<u32>) -> bool {
    let count = usize::try_from(count).unwrap_or(usize::MAX);
    let len = regions.iter().map(SharedBuffer::len);
    if count.saturating_mul(size_of::<u32>()) > len.fold(0, usize::saturating_add) {
        return false;
    }
    // What it had is written over.
    words.resize(count, 0);
    let mut left: &mut [u8] = bytemuck::cast_slice_mut(words);
    regions.iter().all(|region| {
        let len = region.len().min(left.len());
        let (into, after) = std::mem::take(&mut left).split_at_mut(len);
        left = after;
        region.copy_to(0, into)
    })
}

impl Drawn {
    fn let_go_of(&mut self, images: &[u64]) {
        let images: Vec<_> = images.iter().copied().map(TextureId).collect();
        self.player.forget(&images);
        for &image in &images {
            self.images.remove(image);
        }
    }

    /// Adds `parts` of images, which Viz has let in, out of `pixels`: an image
    /// is there to draw with once all of its rows are.
    fn add_images(&mut self, gpu: &GpuContext, parts: &[ImagePart], pixels: &SharedBuffer) {
        let mut rows = Vec::with_capacity(parts.len());
        for part in parts {
            let (texture, y) = self
                .coming
                .take()
                .unwrap_or_else(|| (gpu.raster_image(part.size), 0));
            let come = y.saturating_add(part.rows);
            if come < part.size.height {
                self.coming = Some((texture.clone(), come));
            } else {
                self.images.insert(TextureId(part.image), texture.clone());
            }
            let size = gfx::Size::new(part.size.width, part.rows);
            rows.push(ImageRows { texture, y, size });
        }
        let (mut encoder, waiting) = self.copies.take().unwrap_or_else(|| {
            let descriptor = wgpu::CommandEncoderDescriptor {
                label: Some("viz images of tiles"),
            };
            (gpu.device.create_command_encoder(&descriptor), 0)
        });
        gpu.stage_rows(&mut encoder, &rows, pixels);
        let waiting = waiting.saturating_add(pixels.len());
        if waiting > MAX_WAITING_BYTES {
            let _submitting = gpu.submit_lock.lock().unwrap_or_else(|e| e.into_inner());
            gpu.queue.submit([encoder.finish()]);
        } else {
            self.copies = Some((encoder, waiting));
        }
    }

    /// What the commands draw on, as they count it: `tiles` and, each before the
    /// tile that comes after it, `images`. These are there to draw with from now
    /// on, which is no matter to what comes before them: no pass draws with what
    /// it draws on, by wgpu's checks, and one that has yet to be drawn is empty.
    fn views(
        &mut self,
        gpu: &GpuContext,
        tiles: &[UploadedResource],
        images: &[BatchImage],
    ) -> Vec<wgpu::TextureView> {
        let mut views = Vec::with_capacity(tiles.len().saturating_add(images.len()));
        let mut images = images.iter().peekable();
        let mut add_until = |views: &mut Vec<_>, tile: u32| {
            while let Some(image) = images.next_if(|image| image.after <= tile) {
                let texture = gpu.drawn_image(image.size);
                views.push(self.images.insert(TextureId(image.image), texture));
            }
        };
        for (tile, drawn) in (0..).zip(tiles) {
            add_until(&mut views, tile);
            views.push(drawn.view.clone());
        }
        add_until(&mut views, u32::MAX);
        views
    }

    /// The pictures that `tiles` are drawn over, and those `lent`, are there to draw
    /// with, as the commands call them: false, if one is called as another image that
    /// is there, kept or the batch's own.
    fn add_pictures<'a>(
        &mut self,
        gpu: &GpuContext,
        tiles: &[TileToDraw<'a>],
        lent: impl Iterator<Item = (u64, Option<&'a UploadedResource>)>,
        added: &mut Vec<TextureId>,
    ) -> bool {
        let under = tiles.iter().filter_map(|tile| match tile.over {
            DrawnOver::Picture(picture) => {
                let was = tile.was.and_then(|was| uploaded(gpu, was));
                Some((picture.image, was))
            }
            DrawnOver::Nothing | DrawnOver::Part(_) => None,
        });
        for (image, picture) in under.chain(lent) {
            let id = TextureId(image);
            if self.images.contains(id) {
                return false;
            }
            match picture {
                Some(picture) => self.images.lend(id, picture.view.clone()),
                // Whoever lost it hears of that. Nothing is empty, as none of it
                // has been written.
                None => {
                    self.images
                        .insert(id, gpu.raster_image(gfx::Size::new(1, 1)));
                }
            }
            added.push(id);
        }
        true
    }

    /// Has the GPU draw what `words` say as `tiles`, and as their images, which Viz
    /// has let in.
    fn draw(
        &mut self,
        gpu: &GpuContext,
        programs: &PlayerPrograms,
        words: &[u32],
        tiles: &Tiles<'_>,
    ) -> Result<Vec<Option<SharedImageHandle>>, TilesNotDrawn> {
        let &Tiles {
            of: RecorderId { recorder, .. },
            tiles,
            images,
            lent,
            ref videos,
            ..
        } = tiles;
        if !tiles.iter().all(|tile| is_over_a_tile(gpu, tile))
            || !lent.iter().all(|lent| is_drawn(gpu, lent))
        {
            tracing::warn!("viz: drawn over what isn't such a tile, or with what isn't a picture");
            return Err(TilesNotDrawn::Invalid);
        }
        let (played, error) = gpu.scoped("a batch of tiles", || {
            let drawn_on = |tile: &TileToDraw<'_>| match (recorder, tile.over) {
                (_, DrawnOver::Part(part)) => gpu.tile(part.rect.size()),
                (RasterRecorder::Tiles, _) => gpu.tile(tile.size),
                (RasterRecorder::Canvases, _) => gpu.canvas(tile.size),
            };
            let drawn: Vec<_> = tiles.iter().map(drawn_on).collect();
            let views = self.views(gpu, &drawn, images);
            let converted: Vec<_> = videos.iter().map(|video| converted(gpu, video)).collect();
            let of_canvases = lent.iter().map(|lent| {
                let picture = lent.picture.and_then(|picture| uploaded(gpu, picture));
                (lent.image, picture)
            });
            let of_videos = videos.iter().zip(&converted).map(|(video, made)| {
                let picture = made.as_ref().map(|(picture, _)| picture);
                (video.image, picture)
            });
            let mut pictures = Vec::new();
            if !self.add_pictures(gpu, tiles, of_canvases.chain(of_videos), &mut pictures) {
                return None;
            }
            let mut encoder = gpu
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("viz tiles"),
                });
            // Vello checks the words, and isn't to panic at any. If it does, it is
            // this process's tiles that aren't drawn, not everyone's.
            let played = catch_unwind(AssertUnwindSafe(|| {
                self.player
                    .play(programs, &mut encoder, words, &views, &self.images.views)
            }));
            self.counted.resize(self.player.gpu_bytes());
            // Each is another's to draw on again, and called so by this batch alone.
            self.player.forget(&pictures);
            for picture in pictures {
                self.images.remove(picture);
            }
            let mut made = Vec::with_capacity(tiles.len());
            // What was drawn with, and is no one's after.
            let mut passing = Vec::new();
            if let Ok(Ok(())) = played {
                for (tile, drawn) in tiles.iter().zip(drawn) {
                    let DrawnOver::Part(part) = tile.over else {
                        made.push(Some(drawn));
                        continue;
                    };
                    let was = tile.was.and_then(|was| uploaded(gpu, was));
                    made.push(was.map(|was| with_part(gpu, &mut encoder, was, &drawn, part.rect)));
                    passing.push(drawn);
                }
                let copies = self.copies.take().map(|(copies, _)| copies);
                let commands = copies.into_iter().chain([encoder]);
                let commands = commands.map(wgpu::CommandEncoder::finish);
                let (used, converting): (Vec<_>, Vec<_>) = converted.into_iter().flatten().unzip();
                passing.extend(used);
                let _submitting = gpu.submit_lock.lock().unwrap_or_else(|e| e.into_inner());
                gpu.queue.submit(converting.into_iter().chain(commands));
            }
            Some(played.map(|played| played.map(|()| (made, passing))))
        });
        if gpu.is_lost() {
            return Err(TilesNotDrawn::Dropped);
        }
        let Some(played) = played else {
            tracing::warn!("viz: a picture called as another image is");
            return Err(TilesNotDrawn::Invalid);
        };
        match (played, error) {
            (Ok(Ok((made, passing))), None) => {
                passing.into_iter().for_each(|it| gpu.pool.put(it));
                let shared = match recorder {
                    RasterRecorder::Tiles => shared_image_of_tile,
                    RasterRecorder::Canvases => shared_image_of_canvas,
                };
                let image = |tile: Option<_>| tile.map(|tile| shared(gpu, tile));
                Ok(made.into_iter().map(image).collect())
            }
            (Ok(Err(error)), None) => Err(invalid(error)),
            (_, Some(GpuError::Validation | GpuError::OutOfMemory | GpuError::Internal))
            | (Err(_), None) => Err(TilesNotDrawn::Failed),
        }
    }
}

/// Whether what `tile` is drawn over, if that is on `gpu`, is a tile as large, that
/// was drawn as this one is.
fn is_over_a_tile(gpu: &GpuContext, tile: &TileToDraw<'_>) -> bool {
    let was = tile.was.and_then(|was| uploaded(gpu, was));
    was.is_none_or(|was| was.size == tile.size && was.texture.usage() == DRAWN_ON)
}

/// Whether what is `lent`, if that is on `gpu`, was drawn as a batch's tiles are.
fn is_drawn(gpu: &GpuContext, lent: &Lent<'_>) -> bool {
    let picture = lent.picture.and_then(|picture| uploaded(gpu, picture));
    picture.is_none_or(|picture| picture.texture.usage() == DRAWN_ON)
}

/// The picture of `video`, as it is RGB and upright, and what makes it that: none if it
/// isn't there, on `gpu`.
fn converted(
    gpu: &GpuContext,
    video: &VideoToLend,
) -> Option<(UploadedResource, wgpu::CommandBuffer)> {
    let conversion = &video.conversion;
    let picture = video.picture.as_ref()?.on(gpu, conversion.color_space)?;
    let made = gpu.converted(picture.upright_size(conversion.rotation));
    let commands = picture.converted(gpu, conversion, &made.texture)?;
    Some((made, commands))
}

/// What `of` is once `part` is what it is in `rect`, as another tile: a frame
/// that shows `of` may be drawn again.
fn with_part(
    gpu: &GpuContext,
    encoder: &mut wgpu::CommandEncoder,
    of: &UploadedResource,
    part: &UploadedResource,
    rect: gfx::Rect,
) -> UploadedResource {
    let made = gpu.tile(of.size);
    let mut copy = |from: &UploadedResource, x: u32, y: u32| {
        encoder.copy_texture_to_texture(
            from.texture.as_image_copy(),
            wgpu::TexelCopyTextureInfo {
                origin: wgpu::Origin3d { x, y, z: 0 },
                ..made.texture.as_image_copy()
            },
            from.texture.size(),
        );
    };
    copy(of, 0, 0);
    copy(part, rect.x.unsigned_abs(), rect.y.unsigned_abs());
    made
}

fn invalid(error: PlayError) -> TilesNotDrawn {
    tracing::warn!(%error, "viz: not a recorder's tiles");
    TilesNotDrawn::Invalid
}
