//! Tiles that the GPU process fills: a renderer works out their shapes, its
//! glyphs and paints, and writes them down as commands (`raster`'s
//! `TileRecorder`); the GPU process checks the commands and has the GPU
//! carry them out (Chromium's `mojom::RasterCHROMIUM`, whose commands are
//! paint ops: there the GPU process works out the shapes too).
//!
//! Both ends keep to one renderer process's glyph cache, the renderer where
//! each glyph is in it and the GPU process the pixels, so each batch builds
//! on those before it: they come in order, by the one channel, whichever of
//! the process's sinks their tiles are for.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::frame_sink_channel::TILE_REGION_LEN;
use crate::viz::{FrameSinkId, Mailbox, SharedImageFormat, check_shared_image};
use crate::{BoundedVec, MaxWireLen, RegionBuffer};

/// The most tiles a batch has.
pub const MAX_BATCH_TILES: usize = 256;

/// The most regions a batch's commands are in. Each is as long as a tile's
/// pixels are, so that the two take turns with the same regions: with
/// others as long as each batch happens to be, whoever comes first could
/// leave the other waiting for a region that is never made.
pub const MAX_BATCH_REGIONS: usize = 64;

/// The most bytes of commands a batch has: several times the most that a
/// page's tiles took, and what the GPU process has at a time.
pub const MAX_BATCH_BYTES: usize = MAX_BATCH_REGIONS * TILE_REGION_LEN;

/// The most commands a batch has, as Vello counts them (`BatchLimits`): some
/// tens of times the most that a page's tiles took. It bounds how long the GPU
/// process is at one batch.
pub const MAX_BATCH_COMMANDS: u32 = 16_384;

/// The glyph cache of a renderer process: how many pages at most, and a
/// page's side in pixels (of four bytes).
pub const GLYPH_PAGES: u8 = 4;
pub const GLYPH_PAGE_SIDE: u16 = 1024;

/// What the layers of a process's tiles are drawn into before they are drawn
/// into the tiles: how many textures at most, and the largest side of one, in
/// pixels (of four bytes). A tile with layers past them is drawn on the CPU.
pub const LAYER_TEXTURES: u8 = 8;
pub const LAYER_SIDE: u16 = 2048;

/// Renderer -> GPU process
/// ([`to_gpu::GPU_RASTER`](crate::frame_sink_channel::to_gpu::GPU_RASTER)).
#[derive(Debug, Clone, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum GpuRasterMsg {
    /// @boundary size=region(16MiB); retain=viz-surface; auth=sink-grants
    Draw(TileBatch),
    /// The renderer keeps nothing of the glyph cache any more (none of its
    /// pages is on a screen), and what the GPU process has of it may go. The
    /// next batch is the first of another.
    LetGo,
}

/// Tiles to draw, each as a shared image, which a frame sent after shows by
/// its mailbox as it does one that came with its pixels
/// (`CompositorFrameSinkMsg::CreateSharedImage`).
#[derive(Debug, Clone, Serialize, Deserialize, MaxWireLen)]
pub struct TileBatch {
    /// Whose tiles they are.
    pub sink: FrameSinkId,
    /// Nothing came before: the glyph cache is empty, and what the GPU
    /// process had of the last goes. Any other builds on the one before it,
    /// and isn't drawn if that wasn't.
    pub first: bool,
    /// In the order the commands count them.
    pub tiles: BoundedVec<BatchTile, MAX_BATCH_TILES>,
    /// How many words the commands are, one after another in the regions:
    /// what the last region has after them is nothing.
    pub words: u32,
    pub commands: BoundedVec<RegionBuffer, MAX_BATCH_REGIONS>,
}

/// A tile of a [`TileBatch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct BatchTile {
    pub mailbox: Mailbox,
    pub size: gfx::Size,
}

/// A batch that no renderer makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidTileBatch;

impl GpuRasterMsg {
    /// Whether the message can be right: every tile is one that Viz can make,
    /// no larger than those that come with pixels, and the commands are all in
    /// the regions. What they say is the GPU process's to check, once it has
    /// copied them.
    pub fn check(&self) -> Result<(), InvalidTileBatch> {
        let Self::Draw(batch) = self else {
            return Ok(());
        };
        let lens = || batch.commands.iter().map(RegionBuffer::len);
        let len = lens().fold(0, usize::saturating_add);
        let words = usize::try_from(batch.words).unwrap_or(usize::MAX);
        let can_be = |tile: &BatchTile| {
            let bytes = tile.size.checked_byte_size().unwrap_or(usize::MAX);
            check_shared_image(tile.size, SharedImageFormat::Rgba8Premul, bytes).is_ok()
        };
        if words.saturating_mul(size_of::<u32>()) <= len
            && lens().all(|len| len <= TILE_REGION_LEN)
            && batch.tiles.iter().all(can_be)
        {
            Ok(())
        } else {
            Err(InvalidTileBatch)
        }
    }
}

/// GPU process -> renderer
/// ([`to_renderer::GPU_RASTER`](crate::frame_sink_channel::to_renderer::GPU_RASTER)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum GpuRasterClientMsg {
    /// It draws tiles from now on. Till it says so (its shaders take a while
    /// to compile), and where it never does, the renderer draws them itself.
    On,
    /// It draws none any more, or none till it says so again. What was sent
    /// it and isn't drawn yet won't be; the tiles that go with that are said
    /// to be gone as every shared image is
    /// (`CompositorFrameSinkClientMsg::ContextLost`), after this.
    Off,
}

/// A renderer process's end that Viz tells it by whether the GPU process
/// draws its tiles, as [`FrameSinkClient`](crate::viz::FrameSinkClient) is a
/// sink's client's: a callback, which doesn't cross a process.
#[derive(Clone, Serialize, Deserialize)]
pub struct GpuRasterClient {
    #[serde(skip)]
    send: Option<Arc<dyn Fn(GpuRasterClientMsg) + Send + Sync>>,
}

impl GpuRasterClient {
    /// `send` is called on Viz's thread, so it only posts the message.
    pub fn new(send: impl Fn(GpuRasterClientMsg) + Send + Sync + 'static) -> Self {
        Self {
            send: Some(Arc::new(send)),
        }
    }

    pub fn send(&self, msg: GpuRasterClientMsg) {
        if let Some(send) = &self.send {
            send(msg);
        }
    }
}

impl std::fmt::Debug for GpuRasterClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GpuRasterClient")
    }
}

#[cfg(test)]
mod tests {
    use gfx::Size;

    use super::*;

    fn batch(tiles: &[Size], commands: &[usize], words: u32) -> GpuRasterMsg {
        let tile = |(number, &size)| BatchTile {
            mailbox: Mailbox(number),
            size,
        };
        let buffer = |&len| ipc::local::writer(len).unwrap().into();
        GpuRasterMsg::Draw(TileBatch {
            sink: FrameSinkId {
                client_id: 1,
                sink_id: 1,
            },
            first: true,
            tiles: BoundedVec::try_new((0..).zip(tiles).map(tile).collect()).unwrap(),
            words,
            commands: BoundedVec::try_new(commands.iter().map(buffer).collect()).unwrap(),
        })
    }

    /// A tile is as large as one that comes with its pixels, and what a
    /// batch's commands are in has them all, each no longer than such a one's
    /// pixels.
    #[test]
    fn a_batch_is_checked_as_it_is_read() {
        let tile = Size::new(256, 256);
        assert_eq!(GpuRasterMsg::LetGo.check(), Ok(()));
        let region = u32::try_from(TILE_REGION_LEN / 4).unwrap();
        let sizes = [tile, Size::new(1, 1)];
        for words in [0, 1, region + 1] {
            let right = batch(&sizes, &[TILE_REGION_LEN, 4], words);
            assert_eq!(right.check(), Ok(()), "{words}");
        }
        for size in [
            Size::new(0, 256),
            Size::new(256, 257),
            Size::new(u32::MAX, u32::MAX),
        ] {
            let wrong = batch(&[tile, size], &[4], 1);
            assert_eq!(wrong.check(), Err(InvalidTileBatch), "{size:?}");
        }
        for (commands, words) in [
            (&[TILE_REGION_LEN + 4][..], 1),
            (&[4, 7], 3),
            (&[], 1),
            (&[TILE_REGION_LEN], u32::MAX),
        ] {
            let wrong = batch(&[tile], commands, words);
            assert_eq!(
                wrong.check(),
                Err(InvalidTileBatch),
                "{commands:?}, {words}"
            );
        }
    }
}
