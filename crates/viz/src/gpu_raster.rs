//! Clients' tiles drawn on Viz's device (`protocol::gpu_raster`; Chromium's
//! `RasterDecoder`): what a renderer process's recorder wrote is checked and
//! encoded by its player (`vello_gpu::remote`), which has the glyphs drawn for
//! the batches before.
//!
//! A batch is untrusted: whatever its words are, it draws nothing but its own
//! tiles, its glyph cache and its layers. What goes wrong in drawing one is no
//! one's but that process's: it draws its tiles itself from then on.

use std::collections::HashMap;
use std::convert::Infallible;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::thread::JoinHandle;

use crossbeam_channel::Receiver;
use protocol::gpu_channel::GpuRasterDrivers;
use protocol::gpu_raster::{
    GLYPH_PAGE_SIDE, GLYPH_PAGES, LAYER_SIDE, LAYER_TEXTURES, MAX_BATCH_BYTES, MAX_BATCH_COMMANDS,
};
use protocol::viz::ChildProcessId;
use vello_gpu::remote::{BatchLimits, PlayError, Player, PlayerPrograms};
use vello_gpu::{MemorySettings, RenderSettings, SizeU16, TextureBindings};

use crate::display::{SharedImageHandle, Tiles, TilesNotDrawn};
use crate::gpu_context::{GpuContext, GpuError, RENDER_PASS_FORMAT};
use crate::wgpu_renderer::shared_image_of_tile;

#[cfg(test)]
mod tests;

/// How much of the memory a batch is copied into is kept for the next.
const KEPT_WORDS: usize = 1 << 18;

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
    Player(Box<Player>),
    /// It draws them itself, for as long as it has its channel.
    Refused,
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

    /// `process` keeps nothing of its glyph cache.
    pub(crate) fn let_go(&mut self, process: ChildProcessId) {
        if let Some(Client::Player(_)) = self.clients.get(&process) {
            self.clients.remove(&process);
        }
    }

    /// `process`'s channel is over.
    pub(crate) fn remove(&mut self, process: ChildProcessId) {
        self.clients.remove(&process);
    }

    /// Draws `tiles`, each on a texture of its own.
    pub(crate) fn draw(
        &mut self,
        gpu: &GpuContext,
        tiles: Tiles<'_>,
    ) -> Result<Vec<SharedImageHandle>, TilesNotDrawn> {
        let Programs::Compiled(programs) = &self.programs else {
            return Err(TilesNotDrawn::Dropped);
        };
        let Tiles {
            process,
            first,
            sizes,
            words,
            commands,
        } = tiles;
        let mut player = match self.clients.remove(&process) {
            Some(Client::Refused) => {
                self.clients.insert(process, Client::Refused);
                return Err(TilesNotDrawn::Dropped);
            }
            Some(Client::Player(player)) if !first => player,
            // What it builds on was dropped.
            None if !first => return Err(TilesNotDrawn::Dropped),
            // The last one's textures go before others are made.
            last => {
                drop(last);
                Box::new(Player::new(programs, settings(), LIMITS))
            }
        };
        let _draw = trace_event::trace_event!("GpuRaster::Draw", tiles = sizes.len());
        let copied = copy(&commands, words, &mut self.words);
        // The renderer writes its next into them.
        drop(commands);
        let drawn = if copied {
            draw(gpu, programs, &mut player, &self.words, sizes)
        } else {
            Err(TilesNotDrawn::Invalid)
        };
        self.words.truncate(KEPT_WORDS);
        self.words.shrink_to(KEPT_WORDS);
        match &drawn {
            Ok(_) => {
                self.clients.insert(process, Client::Player(player));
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

/// What a process's textures are made as: what its recorder is made with
/// (`raster::GpuRasterLimits`).
fn settings() -> RenderSettings {
    let mut memory = MemorySettings::default();
    memory.glyph_atlas_config.max_atlases = GLYPH_PAGES.into();
    memory.glyph_atlas_config.atlas_size = (GLYPH_PAGE_SIDE, GLYPH_PAGE_SIDE);
    memory.layers_config.max_textures = Some(LAYER_TEXTURES.into());
    memory.layers_config.max_texture_size = SizeU16::new(LAYER_SIDE);
    RenderSettings::default().with_memory_settings(memory)
}

/// The `count` words that are in `regions`, one after another, in `words`: false,
/// if there are fewer, or they can't be read.
fn copy(regions: &[protocol::SharedBuffer], count: u32, words: &mut Vec<u32>) -> bool {
    let count = usize::try_from(count).unwrap_or(usize::MAX);
    let len = regions.iter().map(protocol::SharedBuffer::len);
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

/// Has the GPU draw what `words` say on textures of `sizes`.
fn draw(
    gpu: &GpuContext,
    programs: &PlayerPrograms,
    player: &mut Player,
    words: &[u32],
    sizes: &[gfx::Size],
) -> Result<Vec<SharedImageHandle>, TilesNotDrawn> {
    let (played, error) = gpu.scoped("a batch of tiles", || {
        let tiles: Vec<_> = sizes.iter().map(|&size| gpu.tile(size)).collect();
        let views: Vec<_> = tiles.iter().map(|tile| tile.view.clone()).collect();
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("viz tiles"),
            });
        // Vello checks the words, and isn't to panic at any. If it does, it is
        // this process's tiles that aren't drawn, not everyone's.
        let played = catch_unwind(AssertUnwindSafe(|| {
            let none = TextureBindings::new();
            player.play(programs, &mut encoder, words, &views, &none)
        }));
        if let Ok(Ok(())) = played {
            let _submitting = gpu.submit_lock.lock().unwrap_or_else(|e| e.into_inner());
            gpu.queue.submit([encoder.finish()]);
        }
        played.map(|played| played.map(|()| tiles))
    });
    if gpu.is_lost() {
        return Err(TilesNotDrawn::Dropped);
    }
    match (played, error) {
        (Ok(Ok(tiles)), None) => {
            let image = |tile| shared_image_of_tile(gpu, tile);
            Ok(tiles.into_iter().map(image).collect())
        }
        (Ok(Err(error)), None) => Err(invalid(error)),
        (_, Some(GpuError::Validation | GpuError::OutOfMemory | GpuError::Internal))
        | (Err(_), None) => Err(TilesNotDrawn::Failed),
    }
}

fn invalid(error: PlayError) -> TilesNotDrawn {
    tracing::warn!(%error, "viz: not a recorder's tiles");
    TilesNotDrawn::Invalid
}
