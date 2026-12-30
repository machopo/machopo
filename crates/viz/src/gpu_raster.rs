//! Clients' tiles drawn on Viz's device (`protocol::gpu_raster`; Chromium's
//! `RasterDecoder`): what a renderer process's recorder wrote is checked and
//! encoded by its player (`vello_gpu::remote`), which has the glyphs drawn for
//! the batches before, beside the images that were sent for them
//! (`ServiceTransferCache`).
//!
//! A batch is untrusted: whatever its words are, it draws nothing but its own
//! tiles, its glyph cache and its layers, with nothing but its process's
//! images, all of whose pixels have come. What goes wrong in drawing one is no
//! one's but that process's: it draws its tiles itself from then on.

use std::collections::HashMap;
use std::convert::Infallible;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::thread::JoinHandle;

use crossbeam_channel::Receiver;
use protocol::SharedBuffer;
use protocol::gpu_channel::GpuRasterDrivers;
use protocol::gpu_raster::{
    BatchImage, GLYPH_PAGE_SIDE, GLYPH_PAGES, ImagePart, LAYER_SIZE, LAYER_TEXTURES,
    MAX_BATCH_BYTES, MAX_BATCH_COMMANDS,
};
use protocol::viz::ChildProcessId;
use vello_gpu::remote::{BatchLimits, PlayError, Player, PlayerPrograms};
use vello_gpu::{MemorySettings, RenderSettings, SizeU16, TextureBindings, TextureId};

use crate::display::{BeforeTiles, SharedImageHandle, TileToDraw, Tiles, TilesNotDrawn};
use crate::gpu_context::{DRAWN_ON, GpuContext, GpuError, ImageRows, RENDER_PASS_FORMAT};
use crate::wgpu_renderer::{UploadedResource, shared_image_of_tile, uploaded};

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
    clients: HashMap<ChildProcessId, Client>,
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
    Compiled(PlayerPrograms),
}

/// The thread that compiles them, which others don't wait for: the renderers
/// draw their tiles themselves meanwhile.
struct Compiling {
    thread: JoinHandle<Option<PlayerPrograms>>,
    /// Hung up as the thread is over.
    over: Receiver<Infallible>,
}

/// A renderer process whose tiles are drawn here.
enum Client {
    Drawn(Box<Drawn>),
    /// It draws them itself, for as long as it has its channel.
    Refused,
}

/// What a process's next tiles build on.
struct Drawn {
    player: Player,
    /// Its images, by what it calls them.
    images: TextureBindings,
    /// The image whose rows are coming, and how many have.
    coming: Option<(wgpu::Texture, u32)>,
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
            self.programs = Programs::Compiled(programs);
            return true;
        }
        tracing::warn!("viz: no tiles are drawn on the GPU: its shaders didn't compile");
        false
    }

    /// The device was lost, and what was on it goes.
    pub(crate) fn lose_device(&mut self) {
        self.clients
            .retain(|_, client| matches!(client, Client::Refused));
        if let Programs::Compiling(Compiling { thread, .. }) = std::mem::take(&mut self.programs) {
            // It holds the device, which is to be gone before the next is made.
            drop(thread.join());
        }
    }

    /// There is another device, which draws them if it can.
    pub(crate) fn take_new_device(&mut self, gpu: &Arc<GpuContext>) {
        self.open(gpu, self.drivers);
    }

    /// Does `what` for `process`: false, if the GPU couldn't, and it draws its
    /// tiles itself from now on.
    pub(crate) fn before_tiles(
        &mut self,
        gpu: &GpuContext,
        process: ChildProcessId,
        what: BeforeTiles,
    ) -> bool {
        match what {
            BeforeTiles::Remove => {
                self.clients.remove(&process);
                return true;
            }
            BeforeTiles::Refuse => {
                self.clients.insert(process, Client::Refused);
                return true;
            }
            _ => {}
        }
        // Whoever was refused still is, and what builds on something that is
        // gone does nothing.
        let mut drawn = match (self.clients.remove(&process), &what) {
            (Some(Client::Refused), _) => {
                self.clients.insert(process, Client::Refused);
                return true;
            }
            (last, BeforeTiles::Begin) => {
                // Its textures go before others are made.
                drop(last);
                let Programs::Compiled(programs) = &self.programs else {
                    return true;
                };
                Box::new(Drawn {
                    player: Player::new(programs, settings(), LIMITS),
                    images: TextureBindings::new(),
                    coming: None,
                    copies: None,
                })
            }
            (_, BeforeTiles::LetGo) | (None, _) => return true,
            (Some(Client::Drawn(drawn)), _) => drawn,
        };
        match what {
            BeforeTiles::LetGoOfImages(images) => drawn.let_go_of(&images),
            BeforeTiles::Images { parts, pixels } => {
                let _images = trace_event::trace_event!("GpuRaster::Images", parts = parts.len());
                let ((), error) = gpu.scoped("images of tiles", || {
                    drawn.add_images(gpu, &parts, &pixels);
                });
                if gpu.is_lost() {
                    return true;
                }
                if error.is_some() {
                    tracing::error!(
                        ?process,
                        "viz: a process's tiles aren't drawn on the GPU any more: no images"
                    );
                    self.clients.insert(process, Client::Refused);
                    return false;
                }
            }
            _ => {}
        }
        self.clients.insert(process, Client::Drawn(drawn));
        true
    }

    /// Draws `tiles`, each on a texture of its own.
    pub(crate) fn draw(
        &mut self,
        gpu: &GpuContext,
        tiles: Tiles<'_>,
    ) -> Result<Vec<Option<SharedImageHandle>>, TilesNotDrawn> {
        let Programs::Compiled(programs) = &self.programs else {
            return Err(TilesNotDrawn::Dropped);
        };
        let Tiles {
            process,
            tiles,
            images,
            words,
            commands,
        } = tiles;
        let mut client = match self.clients.remove(&process) {
            Some(Client::Drawn(client)) => client,
            Some(Client::Refused) => {
                self.clients.insert(process, Client::Refused);
                return Err(TilesNotDrawn::Dropped);
            }
            // What it builds on is gone.
            None => return Err(TilesNotDrawn::Dropped),
        };
        let _draw = trace_event::trace_event!("GpuRaster::Draw", tiles = tiles.len());
        let copied = copy(&commands, words, &mut self.words);
        // The renderer writes its next into them.
        drop(commands);
        let drawn = if copied {
            client.draw(gpu, programs, &self.words, tiles, images)
        } else {
            Err(TilesNotDrawn::Invalid)
        };
        self.words.truncate(KEPT_WORDS);
        self.words.shrink_to(KEPT_WORDS);
        match &drawn {
            Ok(_) => {
                self.clients.insert(process, Client::Drawn(client));
            }
            // The player goes: it isn't as its recorder has it any more.
            Err(TilesNotDrawn::Dropped) => {}
            Err(why @ (TilesNotDrawn::Invalid | TilesNotDrawn::Failed)) => {
                tracing::error!(
                    ?process,
                    ?why,
                    "viz: a process's tiles aren't drawn on the GPU any more"
                );
                self.clients.insert(process, Client::Refused);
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

/// What a process's glyphs and layers are kept in: what its recorder is made with
/// (`raster::GpuRasterLimits`).
fn settings() -> RenderSettings {
    let mut memory = MemorySettings::default();
    memory.glyph_atlas_config.max_atlases = GLYPH_PAGES.into();
    memory.glyph_atlas_config.atlas_size = (GLYPH_PAGE_SIDE, GLYPH_PAGE_SIDE);
    memory.layers_config.max_textures = Some(LAYER_TEXTURES.into());
    let (width, height) = LAYER_SIZE;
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
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                self.images.insert(TextureId(part.image), view);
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
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                self.images.insert(TextureId(image.image), view.clone());
                views.push(view);
            }
        };
        for (tile, drawn) in (0..).zip(tiles) {
            add_until(&mut views, tile);
            views.push(drawn.view.clone());
        }
        add_until(&mut views, u32::MAX);
        views
    }

    /// Has the GPU draw what `words` say as `tiles`, and as `images`, which Viz
    /// has let in.
    fn draw(
        &mut self,
        gpu: &GpuContext,
        programs: &PlayerPrograms,
        words: &[u32],
        tiles: &[TileToDraw<'_>],
        images: &[BatchImage],
    ) -> Result<Vec<Option<SharedImageHandle>>, TilesNotDrawn> {
        if !tiles.iter().all(|tile| is_of_a_tile(gpu, tile)) {
            tracing::warn!("viz: a part of what isn't such a tile");
            return Err(TilesNotDrawn::Invalid);
        }
        let (played, error) = gpu.scoped("a batch of tiles", || {
            let drawn_on = |tile: &TileToDraw<'_>| {
                gpu.tile(
                    tile.part
                        .as_ref()
                        .map_or(tile.size, |part| part.rect.size()),
                )
            };
            let drawn: Vec<_> = tiles.iter().map(drawn_on).collect();
            let views = self.views(gpu, &drawn, images);
            let mut encoder = gpu
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("viz tiles"),
                });
            // Vello checks the words, and isn't to panic at any. If it does, it is
            // this process's tiles that aren't drawn, not everyone's.
            let played = catch_unwind(AssertUnwindSafe(|| {
                self.player
                    .play(programs, &mut encoder, words, &views, &self.images)
            }));
            let mut made = Vec::with_capacity(tiles.len());
            let mut parts = Vec::new();
            if let Ok(Ok(())) = played {
                for (tile, drawn) in tiles.iter().zip(drawn) {
                    let Some(part) = &tile.part else {
                        made.push(Some(drawn));
                        continue;
                    };
                    let of = part.of.and_then(|of| uploaded(gpu, of));
                    made.push(of.map(|of| with_part(gpu, &mut encoder, of, &drawn, part.rect)));
                    parts.push(drawn);
                }
                let copies = self.copies.take().map(|(copies, _)| copies);
                let commands = copies.into_iter().chain([encoder]);
                let _submitting = gpu.submit_lock.lock().unwrap_or_else(|e| e.into_inner());
                gpu.queue.submit(commands.map(wgpu::CommandEncoder::finish));
            }
            played.map(|played| played.map(|()| (made, parts)))
        });
        if gpu.is_lost() {
            return Err(TilesNotDrawn::Dropped);
        }
        match (played, error) {
            (Ok(Ok((made, parts))), None) => {
                // They are where they are shown.
                parts.into_iter().for_each(|part| gpu.pool.put(part));
                let image = |tile: Option<_>| tile.map(|tile| shared_image_of_tile(gpu, tile));
                Ok(made.into_iter().map(image).collect())
            }
            (Ok(Err(error)), None) => Err(invalid(error)),
            (_, Some(GpuError::Validation | GpuError::OutOfMemory | GpuError::Internal))
            | (Err(_), None) => Err(TilesNotDrawn::Failed),
        }
    }
}

/// Whether what `tile` was, if a part of it is drawn and that is on `gpu`, is a
/// tile as large, that can be copied.
fn is_of_a_tile(gpu: &GpuContext, tile: &TileToDraw<'_>) -> bool {
    let of = tile.part.as_ref().and_then(|part| uploaded(gpu, part.of?));
    of.is_none_or(|of| of.size == tile.size && of.texture.usage() == DRAWN_ON)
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
