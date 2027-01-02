//! Tiles that the GPU process fills, and canvases' pictures: a renderer works out
//! their shapes, its glyphs and paints, and writes them down as commands (`raster`'s
//! `TileRecorder`); the GPU process checks the commands and has the GPU
//! carry them out (Chromium's `mojom::RasterCHROMIUM`, whose commands are
//! paint ops: there the GPU process works out the shapes too).
//!
//! Both ends keep to one recorder's glyph cache, the renderer where each glyph
//! is in it and the GPU process the pixels, and to the images that its tiles
//! draw, each sent once, before the first batch that does (Chromium's transfer
//! cache). So each batch builds on those before it: they come in order, by the
//! one channel, whichever of the process's sinks their tiles are for.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::frame_sink_channel::TILE_REGION_LEN;
use crate::viz::{DecodedPictureId, FrameSinkId, MAX_TEXTURE_SIZE, Mailbox};
use crate::webgl::{CanvasForWebGl, VideoConversion, WebGlPictureId};
use crate::{BoundedBigBuffer, BoundedVec, MaxWireLen, RegionBuffer};

/// The largest tile there is, whatever the screen's size. Each costs the GPU
/// some time however small it is, so smaller ones take longer together; with
/// larger ones, what is new at a scroll takes longer at once.
pub const MAX_TILE_SIZE: gfx::Size = gfx::Size::new(2048, 512);

/// The most tiles, or canvases' pictures, a batch has: few, as the GPU process keeps
/// memory for as many as its largest batches had. Each is at least one render pass, for
/// which wgpu has two of D3D12's command lists (or Vulkan's command buffers), and every
/// encoder of its pool keeps all that it ever had at once, to use them again. Whichever
/// encoder comes next draws the next batch, so each has as many as the largest in the end:
/// with batches of a hundred, thousands of lists, which are more than a gigabyte.
pub const MAX_BATCH_TILES: usize = 8;

/// The most regions a batch's commands are in. Each is as long as the pixels
/// of a tile that the CPU drew are, so that the two take turns with the same regions: with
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

/// The glyph cache of a recorder: how many pages at most, and a page's side in
/// pixels (of four bytes).
pub const GLYPH_PAGES: u8 = 4;
pub const GLYPH_PAGE_SIDE: u16 = 1024;

/// What the layers of a recorder's tiles are drawn into before they are drawn
/// into the tiles: how many textures at most, and how wide and high one may be
/// ([`RasterRecorder::layer_size`]), in pixels (of four bytes); each is as large
/// as a layer has needed. A tile with layers past them is drawn on the CPU.
pub const LAYER_TEXTURES: u8 = 8;

/// How many images the GPU process keeps for a recorder at most, each
/// a texture (Chromium's `kNormalMaxItemsInCacheForGpu`, about as many).
pub const MAX_IMAGES: usize = 2048;

/// The most images that a batch draws itself: some times the most different
/// patterns that a page's tile had. A tile that needs more waits for the next.
pub const MAX_BATCH_IMAGES: usize = 64;

/// The most pictures that are lent to a batch ([`LentPicture`]): more than the canvases
/// that a page draws on another at once. What draws more is for the next.
pub const MAX_BATCH_LENT: usize = 256;

/// The most videos' pictures that are lent to a batch ([`LentVideo`]): the GPU has memory
/// for all of each, made RGB, however little the commands draw of it.
pub const MAX_BATCH_VIDEOS: usize = 4;

/// How many bytes they are at most, on a machine with memory enough
/// (`SharedImageLimits::raster_image_bytes_per_client`): apart from the tiles, as
/// Chromium counts them (`ImageDecodeCacheUtils::GetWorkingSetBytesForImageDecode`).
pub const IMAGE_MEMORY_PER_CLIENT: u64 = 256 << 20;

/// The most parts of images that come in one region.
pub const MAX_IMAGE_PARTS: usize = 256;

/// The most pixels that a batch's canvases have together: as many as the
/// largest one, whose sides are [`MAX_TEXTURE_SIZE`]. The GPU has memory for what
/// it draws a batch on, whether or not it is anyone's after.
pub const MAX_CANVAS_PIXELS: usize = 8192 * 8192;

/// The most bytes of a canvas's picture that are read back at a time: more are asked for
/// in several.
pub const MAX_READ_BYTES: usize = 8 << 20;

/// What a renderer process records with, each of its own: what it draws needn't
/// wait for the others, which are on other threads. The GPU process keeps as many
/// glyph caches, and as many images, for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub enum RasterRecorder {
    /// Its pages' tiles.
    Tiles,
    /// Its pages' 2D canvases: a [`BatchTile`] is one's next picture.
    Canvases,
}

impl RasterRecorder {
    /// How wide and high what its layers are drawn into may be. A layer that is
    /// blurred is larger than its tile by what is blurred into it.
    pub fn layer_size(self) -> (u16, u16) {
        match self {
            Self::Tiles => (4096, 2048),
            Self::Canvases => (8192, 8192),
        }
    }
}

/// Renderer -> GPU process
/// ([`to_gpu::GPU_RASTER`](crate::frame_sink_channel::to_gpu::GPU_RASTER)): what
/// one of its recorders sends.
#[derive(Debug, Clone, Serialize, Deserialize, MaxWireLen)]
pub struct ToGpuRaster {
    pub recorder: RasterRecorder,
    pub msg: GpuRasterMsg,
}

/// What a recorder sends the GPU process, each in its turn.
#[derive(Debug, Clone, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum GpuRasterMsg {
    /// What comes after builds on nothing that came before: the glyph cache is
    /// empty and there are no images, and what the GPU process had of the last
    /// goes. Without it, what builds on something that isn't there (it was on
    /// a device that is lost, or in a GPU process that has gone) isn't drawn.
    Begin,
    /// No batch from now on draws these images: there is room for others.
    /// @boundary size=bounded(20KiB); retain=none; auth=renderer->gpu
    LetGoOfImages(BoundedVec<u64, MAX_IMAGES>),
    /// @boundary size=region(256KiB); retain=raster-images; auth=renderer->gpu
    Images(ImagePixels),
    /// @boundary size=region(16MiB); retain=viz-surface; auth=sink-grants
    Draw(TileBatch),
    /// Asks for rows of a canvas's picture, once what came before is drawn. Each is
    /// answered, whatever becomes of the picture, and there is no other till it is.
    /// @boundary size=fixed; reply=CanvasRows; retain=none; auth=renderer->gpu
    Read(CanvasRead),
    /// What a WebGL context drew is a canvas's picture from now on.
    /// @boundary size=fixed; retain=viz-surface; auth=renderer->gpu
    WebGl(PictureOfWebGl),
    /// A canvas's picture is what a WebGL context waits for
    /// ([`WebGlMsg::Canvas`](crate::webgl::WebGlMsg::Canvas)), once what came before is drawn.
    /// If it isn't there, or the context is gone by now, there is nothing to do.
    /// @boundary size=fixed; retain=webgl-context; auth=renderer->gpu
    ForWebGl(PictureForWebGl),
    /// A canvas that is shown past its page ([`Presenter::Canvas`](crate::viz::Presenter))
    /// shows this picture from now on, in whatever frames have the canvas: till it shows
    /// another, or the picture is let go of. If the picture isn't there, there is nothing to
    /// do.
    /// @boundary size=fixed; retain=viz-surface; auth=renderer->gpu
    Present(PresentedPicture),
    /// A canvas's picture is let go of (as `CompositorFrameSinkMsg::DestroySharedImage`):
    /// nothing is drawn with it from now on, and no frame sent after shows it.
    DestroyPicture(Mailbox),
    /// As that, of all that have a number less than this one's: what was drawn before is lost
    /// to the canvases. Another thread may have sent the first of the next by now.
    DestroyPictures(Mailbox),
    /// The renderer keeps nothing of the glyph cache or of the images any more
    /// (none of its pages is on a screen, or what they were on is lost), and
    /// what the GPU process has of them may go.
    LetGo,
}

/// What a WebGL context of the process's drew
/// ([`WebGlMsg::Copy`](crate::webgl::WebGlMsg::Copy)) is a canvas's picture from now on, for
/// others to be drawn with. What comes after waits for it to be drawn. If it never is, there is
/// nothing to draw with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct PictureOfWebGl {
    pub mailbox: Mailbox,
    pub picture: WebGlPictureId,
    pub size: gfx::Size,
}

/// A canvas's picture, and as what a WebGL context of the process's waits for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct PictureForWebGl {
    pub mailbox: Mailbox,
    pub picture: CanvasForWebGl,
}

/// A canvas that is shown past its page, as its process calls it, and never another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct PresentedCanvasId(pub u64);

/// A canvas's picture, which is on no other that is shown past its page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct PresentedPicture {
    pub canvas: PresentedCanvasId,
    pub mailbox: Mailbox,
    pub size: gfx::Size,
}

/// Rows of a canvas's picture: from `from` on, counted from the uppermost, as many as go
/// into [`MAX_READ_BYTES`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct CanvasRead {
    pub picture: Mailbox,
    pub from: u32,
}

/// GPU process -> renderer
/// ([`to_renderer::CANVAS_ROWS`](crate::frame_sink_channel::to_renderer::CANVAS_ROWS)):
/// what it asked for with a [`GpuRasterMsg::Read`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct CanvasRows {
    pub read: CanvasRead,
    /// Premultiplied RGBA of a byte each, with nothing between them. None if the picture
    /// isn't there, or went with the GPU, or has no such rows.
    pub rows: Option<BoundedBigBuffer<MAX_READ_BYTES>>,
}

/// Pixels of images that the next batches draw, premultiplied RGBA8: whole
/// ones, as many as there is room for, or some rows of a larger one, the rest
/// of which come next. None is drawn before all of it has come.
#[derive(Debug, Clone, Serialize, Deserialize, MaxWireLen)]
pub struct ImagePixels {
    /// One after another in the region, each row right after the one before.
    pub parts: BoundedVec<ImagePart, MAX_IMAGE_PARTS>,
    pub pixels: RegionBuffer,
}

/// Rows of an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct ImagePart {
    /// What the batches call it, as none that there is is called.
    pub image: u64,
    /// The whole image's.
    pub size: gfx::Size,
    /// How many rows, after those that have come.
    pub rows: u32,
}

impl ImagePart {
    /// How many bytes its rows are, if there can be such an image, with so many.
    pub fn bytes(&self) -> Option<usize> {
        let gfx::Size { width, height } = self.size;
        (is_texture(self.size) && (1..=height).contains(&self.rows))
            .then(|| gfx::Size::new(width, self.rows).checked_byte_size())?
    }
}

/// Whether an image can be so large.
fn is_texture(size: gfx::Size) -> bool {
    let sides = 1..=MAX_TEXTURE_SIZE;
    sides.contains(&size.width) && sides.contains(&size.height)
}

/// An image that a [`TileBatch`] draws itself, for its tiles and those of the
/// batches after to draw with: what a pattern repeats. It is let go of as
/// others are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct BatchImage {
    /// As [`ImagePart::image`].
    pub image: u64,
    pub size: gfx::Size,
    /// How many of the batch's tiles it comes after, where the commands count
    /// what they draw.
    pub after: u32,
}

/// A canvas's picture that canvases are drawn with as it is: no pixels of it are sent
/// (Chromium's `PaintImage` with a mailbox's texture). If there isn't that picture, as it
/// was lost, what is drawn of it is nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct LentPicture {
    pub picture: Mailbox,
    /// What the commands call it, as an image that is there for this batch alone,
    /// and is none of those that are kept.
    pub image: u64,
}

/// A video's picture that canvases are drawn with, as [`LentPicture`]: one that a decoder of
/// the process's left on the GPU, which the renderer may be done with once it has said this.
/// It is made RGB for the batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct LentVideo {
    pub picture: DecodedPictureId,
    pub conversion: VideoConversion,
    /// As [`LentPicture::image`].
    pub image: u64,
}

/// Tiles to draw, each as a shared image, which a frame sent after shows by
/// its mailbox as it does one that came with its pixels
/// (`CompositorFrameSinkMsg::CreateSharedImage`).
#[derive(Debug, Clone, Serialize, Deserialize, MaxWireLen)]
pub struct TileBatch {
    /// Whose tiles they are. None for canvases' pictures, which are their process's
    /// (`SharedImageOf::Canvases`): one page draws with another's, and has them when that is
    /// gone.
    pub sink: Option<FrameSinkId>,
    /// In the order the commands count them, with the images between.
    pub tiles: BoundedVec<BatchTile, MAX_BATCH_TILES>,
    /// In that order too.
    pub images: BoundedVec<BatchImage, MAX_BATCH_IMAGES>,
    /// Canvases are drawn with others' pictures, and tiles with none.
    pub lent: BoundedVec<LentPicture, MAX_BATCH_LENT>,
    /// And with videos'.
    pub videos: BoundedVec<LentVideo, MAX_BATCH_VIDEOS>,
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
    pub over: DrawnOver,
}

/// What there is of a [`BatchTile`] that the commands don't draw: another of the
/// same sink's, or of the canvases', from an earlier batch, as large. It stays as it
/// is, as a frame may show it yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum DrawnOver {
    /// They draw all of it.
    Nothing,
    Part(TilePart),
    /// The one that the canvas had, which its next is drawn with first: what is drawn
    /// after blends with it.
    Picture(LentPicture),
}

/// A part of a tile, which the commands draw as one of its size: the rest is as
/// it was (Chromium's partial raster).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct TilePart {
    /// What it was.
    pub of: Mailbox,
    /// Where in the tile.
    pub rect: gfx::Rect,
}

impl BatchTile {
    /// Whether `recorder` can have one so large, and what it is drawn over.
    fn check(&self, recorder: RasterRecorder) -> bool {
        let gfx::Size { width, height } = self.size;
        let most = match recorder {
            RasterRecorder::Tiles => MAX_TILE_SIZE,
            RasterRecorder::Canvases => gfx::Size::new(MAX_TEXTURE_SIZE, MAX_TEXTURE_SIZE),
        };
        let is_in = |start: i32, length: u32, side: u32| {
            let end = u32::try_from(start)
                .ok()
                .and_then(|start| start.checked_add(length));
            length > 0 && end.is_some_and(|end| end <= side)
        };
        let over = match (self.over, recorder) {
            (DrawnOver::Nothing, _) => true,
            (DrawnOver::Part(TilePart { rect, .. }), RasterRecorder::Tiles) => {
                is_in(rect.x, rect.width, width) && is_in(rect.y, rect.height, height)
            }
            (DrawnOver::Picture(_), RasterRecorder::Canvases) => true,
            (DrawnOver::Part(_), RasterRecorder::Canvases)
            | (DrawnOver::Picture(_), RasterRecorder::Tiles) => false,
        };
        (1..=most.width).contains(&width) && (1..=most.height).contains(&height) && over
    }
}

/// A message that no renderer makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidGpuRasterMsg;

impl ToGpuRaster {
    /// Whether the message can be right, whatever came before it.
    pub fn check(&self) -> Result<(), InvalidGpuRasterMsg> {
        match &self.msg {
            GpuRasterMsg::Begin | GpuRasterMsg::LetGoOfImages(_) | GpuRasterMsg::LetGo => Ok(()),
            GpuRasterMsg::Images(images) => images.check(),
            GpuRasterMsg::Draw(batch) => batch.check(self.recorder),
            // Tiles are shown by frames alone.
            GpuRasterMsg::WebGl(PictureOfWebGl { size, .. })
            | GpuRasterMsg::Present(PresentedPicture { size, .. }) => {
                let is_right = self.recorder == RasterRecorder::Canvases && is_texture(*size);
                is_right.then_some(()).ok_or(InvalidGpuRasterMsg)
            }
            // Tiles aren't read, no texture is made of one, and they are let go of by their
            // sinks.
            GpuRasterMsg::Read(_)
            | GpuRasterMsg::ForWebGl(_)
            | GpuRasterMsg::DestroyPicture(_)
            | GpuRasterMsg::DestroyPictures(_) => match self.recorder {
                RasterRecorder::Canvases => Ok(()),
                RasterRecorder::Tiles => Err(InvalidGpuRasterMsg),
            },
        }
    }
}

impl ImagePixels {
    /// Whether there are rows, all in the region, and of no image larger than
    /// a texture.
    fn check(&self) -> Result<(), InvalidGpuRasterMsg> {
        let mut parts = self.parts.iter();
        let bytes = parts.try_fold(0usize, |sum, part| sum.checked_add(part.bytes()?));
        let len = self.pixels.len();
        if len <= TILE_REGION_LEN && bytes.is_some_and(|bytes| (1..=len).contains(&bytes)) {
            Ok(())
        } else {
            Err(InvalidGpuRasterMsg)
        }
    }
}

impl TileBatch {
    /// Whether every tile is one that Viz can make, whosever `recorder`'s are and no
    /// larger than any of them is, the images have a place among them, and the commands
    /// are all in the regions. What they say is the GPU process's to check, once
    /// it has copied them.
    fn check(&self, recorder: RasterRecorder) -> Result<(), InvalidGpuRasterMsg> {
        let lens = || self.commands.iter().map(RegionBuffer::len);
        let len = lens().fold(0, usize::saturating_add);
        let words = usize::try_from(self.words).unwrap_or(usize::MAX);
        let images = &self.images;
        let after = |image: &BatchImage| usize::try_from(image.after).unwrap_or(usize::MAX);
        let last = images.iter().next_back();
        let mut sizes = self.tiles.iter().map(|tile| tile.size);
        let pixels = sizes.try_fold(0usize, |sum, size| sum.checked_add(size.checked_area()?));
        let fits = match recorder {
            // As many of the largest as a batch has.
            RasterRecorder::Tiles => true,
            RasterRecorder::Canvases => pixels.is_some_and(|pixels| pixels <= MAX_CANVAS_PIXELS),
        };
        let are_whose_they_say = match recorder {
            RasterRecorder::Tiles => {
                self.sink.is_some() && self.lent.is_empty() && self.videos.is_empty()
            }
            RasterRecorder::Canvases => self.sink.is_none(),
        };
        if words.saturating_mul(size_of::<u32>()) <= len
            && lens().all(|len| len <= TILE_REGION_LEN)
            && fits
            && are_whose_they_say
            && self.tiles.iter().all(|tile| tile.check(recorder))
            && images.iter().all(|image| is_texture(image.size))
            && images.iter().is_sorted_by_key(|image| image.after)
            && last.is_none_or(|image| after(image) <= self.tiles.len())
        {
            Ok(())
        } else {
            Err(InvalidGpuRasterMsg)
        }
    }
}

/// GPU process -> renderer
/// ([`to_renderer::GPU_RASTER`](crate::frame_sink_channel::to_renderer::GPU_RASTER)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum GpuRasterClientMsg {
    /// It draws tiles and canvases from now on. Till it says so (its shaders take a while
    /// to compile), and where it never does, the renderer draws them itself.
    On {
        /// How many bytes the images that it keeps for the process may be
        /// together, by their sizes: more is a bad message.
        image_bytes: u64,
        /// How many bytes its 2D canvases' pictures may be: more is one as well.
        /// None, and it draws no canvases.
        canvas_bytes: u64,
    },
    /// It draws none any more, or none till it says so again. What was sent
    /// it and isn't drawn yet won't be; the tiles that go with that are said
    /// to be gone as every shared image is
    /// (`CompositorFrameSinkClientMsg::ContextLost`), after this.
    Off,
}

/// A renderer process's end that Viz tells it by whether the GPU process
/// draws its tiles, and gives it what it reads of its canvases, as
/// [`FrameSinkClient`](crate::viz::FrameSinkClient) is a
/// sink's client's: callbacks, which don't cross a process.
#[derive(Clone, Serialize, Deserialize)]
pub struct GpuRasterClient {
    #[serde(skip)]
    send: Option<Arc<dyn Fn(GpuRasterClientMsg) + Send + Sync>>,
    #[serde(skip)]
    give: Option<Arc<dyn Fn(CanvasRows) + Send + Sync>>,
}

impl GpuRasterClient {
    /// `send` is called on Viz's thread, so it only posts the message. `give` is called on
    /// whichever has the rows.
    pub fn new(
        send: impl Fn(GpuRasterClientMsg) + Send + Sync + 'static,
        give: impl Fn(CanvasRows) + Send + Sync + 'static,
    ) -> Self {
        Self {
            send: Some(Arc::new(send)),
            give: Some(Arc::new(give)),
        }
    }

    pub fn give(&self, rows: CanvasRows) {
        if let Some(give) = &self.give {
            give(rows);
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
    use crate::viz::{VideoDecoderId, YuvColorSpace, YuvMatrix, YuvRange};

    impl GpuRasterMsg {
        /// Whether it can be right as one of the tiles' recorder.
        fn check(self) -> Result<(), InvalidGpuRasterMsg> {
            self.check_as(RasterRecorder::Tiles)
        }

        fn check_as(self, recorder: RasterRecorder) -> Result<(), InvalidGpuRasterMsg> {
            let msg = self;
            ToGpuRaster { recorder, msg }.check()
        }
    }

    fn batch(tiles: &[Size], commands: &[usize], words: u32) -> GpuRasterMsg {
        let tile = |(number, &size)| BatchTile {
            mailbox: Mailbox(number),
            size,
            over: DrawnOver::Nothing,
        };
        let buffer = |&len| ipc::local::writer(len).unwrap().into();
        GpuRasterMsg::Draw(TileBatch {
            sink: Some(FrameSinkId {
                client_id: 1,
                sink_id: 1,
            }),
            tiles: BoundedVec::try_new((0..).zip(tiles).map(tile).collect()).unwrap(),
            images: BoundedVec::new(),
            lent: BoundedVec::new(),
            videos: BoundedVec::new(),
            words,
            commands: BoundedVec::try_new(commands.iter().map(buffer).collect()).unwrap(),
        })
    }

    /// A tile is no larger than the largest, and what a batch's commands are in
    /// has them all, each no longer than a region is.
    #[test]
    fn a_batch_is_checked_as_it_is_read() {
        let tile = MAX_TILE_SIZE;
        for msg in [
            GpuRasterMsg::Begin,
            GpuRasterMsg::LetGoOfImages(BoundedVec::try_new(vec![7]).unwrap()),
            GpuRasterMsg::LetGo,
        ] {
            assert_eq!(msg.check(), Ok(()));
        }
        let region = u32::try_from(TILE_REGION_LEN / 4).unwrap();
        let sizes = [tile, Size::new(1, 1)];
        for words in [0, 1, region + 1] {
            let right = batch(&sizes, &[TILE_REGION_LEN, 4], words);
            assert_eq!(right.check(), Ok(()), "{words}");
        }
        for size in [
            Size::new(0, 512),
            Size::new(256, 0),
            Size::new(2049, 1),
            Size::new(1, 513),
            Size::new(u32::MAX, u32::MAX),
        ] {
            let wrong = batch(&[tile, size], &[4], 1);
            assert_eq!(wrong.check(), Err(InvalidGpuRasterMsg), "{size:?}");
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
                Err(InvalidGpuRasterMsg),
                "{commands:?}, {words}"
            );
        }
    }

    /// The part of a tile that is drawn is in it, and there is some.
    #[test]
    fn a_part_is_of_its_tile() {
        let part = |x, y, width, height| {
            let mut msg = batch(&[Size::new(300, 200)], &[], 0);
            let GpuRasterMsg::Draw(TileBatch { tiles, .. }) = &mut msg else {
                unreachable!("a batch");
            };
            let rect = gfx::Rect::new(x, y, width, height);
            let of = Mailbox(9);
            let mut tile = tiles[0];
            tile.over = DrawnOver::Part(TilePart { of, rect });
            *tiles = BoundedVec::try_new(vec![tile]).unwrap();
            msg.check()
        };
        for (x, y, width, height) in [(0, 0, 300, 200), (299, 199, 1, 1), (0, 100, 5, 100)] {
            assert_eq!(part(x, y, width, height), Ok(()));
        }
        for (x, y, width, height) in [
            (0, 0, 301, 200),
            (0, 0, 300, 201),
            (299, 0, 2, 1),
            (0, 199, 1, 2),
            (-1, 0, 1, 1),
            (0, -1, 1, 1),
            (0, 0, 0, 1),
            (0, 0, 1, 0),
            (1, 0, u32::MAX, 1),
            (0, 1, 1, u32::MAX),
        ] {
            let checked = part(x, y, width, height);
            assert_eq!(
                checked,
                Err(InvalidGpuRasterMsg),
                "{x}, {y}: {width} by {height}"
            );
        }
    }

    /// Canvases are read, given to WebGL and let go of, and no tiles.
    #[test]
    fn what_is_read_is_a_canvas() {
        let read = CanvasRead {
            picture: Mailbox(3),
            from: u32::MAX,
        };
        let read = || GpuRasterMsg::Read(read);
        assert_eq!(read().check_as(RasterRecorder::Canvases), Ok(()));
        assert_eq!(read().check(), Err(InvalidGpuRasterMsg));
        let for_webgl = || {
            GpuRasterMsg::ForWebGl(PictureForWebGl {
                mailbox: Mailbox(3),
                picture: CanvasForWebGl(1),
            })
        };
        for msg in [
            for_webgl,
            || GpuRasterMsg::DestroyPicture(Mailbox(3)),
            || GpuRasterMsg::DestroyPictures(Mailbox(3)),
        ] {
            assert_eq!(msg().check_as(RasterRecorder::Canvases), Ok(()));
            assert_eq!(msg().check(), Err(InvalidGpuRasterMsg));
        }
    }

    /// What WebGL drew is a canvas's picture, as large as one may be, and never a tile; and so
    /// is what is shown past a page.
    #[test]
    fn what_webgl_drew_or_is_presented_is_a_canvas() {
        let messages = |width, height| {
            let (mailbox, size) = (Mailbox(3), Size::new(width, height));
            let context = crate::webgl::WebGlContextId(1);
            [
                GpuRasterMsg::WebGl(PictureOfWebGl {
                    mailbox,
                    picture: WebGlPictureId { context, number: 2 },
                    size,
                }),
                GpuRasterMsg::Present(PresentedPicture {
                    canvas: PresentedCanvasId(1),
                    mailbox,
                    size,
                }),
            ]
        };
        let most = MAX_TEXTURE_SIZE;
        for (width, height) in [(1, 1), (most, most)] {
            for msg in messages(width, height) {
                assert_eq!(msg.check_as(RasterRecorder::Canvases), Ok(()));
            }
            for msg in messages(width, height) {
                assert_eq!(msg.check(), Err(InvalidGpuRasterMsg));
            }
        }
        for (width, height) in [(0, 1), (1, 0), (most + 1, 1), (1, most + 1)] {
            for msg in messages(width, height) {
                let checked = msg.check_as(RasterRecorder::Canvases);
                assert_eq!(checked, Err(InvalidGpuRasterMsg), "{width} by {height}");
            }
        }
    }

    /// A canvas is as large as a texture, those of a batch no larger together than
    /// the largest one, and what one is drawn over is a picture and no part.
    #[test]
    fn a_batch_of_canvases_is_checked_as_one() {
        let check = |sizes: &[(u32, u32)], over, recorder| {
            let sizes: Vec<_> = sizes.iter().map(|&(w, h)| Size::new(w, h)).collect();
            let mut msg = batch(&sizes, &[], 0);
            let GpuRasterMsg::Draw(TileBatch { tiles, sink, .. }) = &mut msg else {
                unreachable!("a batch");
            };
            if recorder == RasterRecorder::Canvases {
                *sink = None;
            }
            let with = tiles.iter().map(|&tile| BatchTile { over, ..tile });
            *tiles = BoundedVec::try_new(with.collect()).unwrap();
            msg.check_as(recorder)
        };
        let most = MAX_TEXTURE_SIZE;
        let of = Mailbox(9);
        let picture = DrawnOver::Picture(LentPicture {
            picture: of,
            image: 1,
        });
        let part = DrawnOver::Part(TilePart {
            of,
            rect: gfx::Rect::new(0, 0, 1, 1),
        });
        for sizes in [
            &[(1, 1)][..],
            &[(most, most)],
            &[(most, most / 2), (most / 4, most), (most / 4, most)],
        ] {
            for over in [DrawnOver::Nothing, picture] {
                let checked = check(sizes, over, RasterRecorder::Canvases);
                assert_eq!(checked, Ok(()), "{sizes:?} over {over:?}");
            }
            let checked = check(sizes, part, RasterRecorder::Canvases);
            assert_eq!(checked, Err(InvalidGpuRasterMsg), "{sizes:?}");
        }
        for sizes in [
            &[(0, 1)][..],
            &[(1, 0)],
            &[(most + 1, 1)],
            &[(1, most + 1)],
            &[(most, most), (1, 1)],
            &[(most, most); MAX_BATCH_TILES],
            &[(u32::MAX, u32::MAX); 3],
        ] {
            let checked = check(sizes, picture, RasterRecorder::Canvases);
            assert_eq!(checked, Err(InvalidGpuRasterMsg), "{sizes:?}");
        }
        let tile = [(256, 256)];
        let checked = |over| check(&tile, over, RasterRecorder::Tiles);
        assert_eq!(checked(part), Ok(()));
        assert_eq!(checked(picture), Err(InvalidGpuRasterMsg));
        // Canvases are lent pictures, and are no sink's.
        let lent = LentPicture {
            picture: of,
            image: 1,
        };
        let (canvases, tiles) = (RasterRecorder::Canvases, RasterRecorder::Tiles);
        let video = LentVideo {
            picture: DecodedPictureId {
                decoder: VideoDecoderId(1),
                number: 2,
            },
            conversion: VideoConversion {
                color_space: YuvColorSpace {
                    matrix: YuvMatrix::Bt709,
                    range: YuvRange::Limited,
                },
                rotation: gfx::VideoRotation::None,
                is_flipped: false,
            },
            image: 2,
        };
        for (recorder, of_a_sink, lent, videos, checked) in [
            (canvases, false, &[lent][..], &[video][..], Ok(())),
            (canvases, true, &[], &[], Err(InvalidGpuRasterMsg)),
            (tiles, true, &[], &[], Ok(())),
            (tiles, true, &[lent], &[], Err(InvalidGpuRasterMsg)),
            (tiles, true, &[], &[video], Err(InvalidGpuRasterMsg)),
            (tiles, false, &[], &[], Err(InvalidGpuRasterMsg)),
        ] {
            let mut msg = batch(&[Size::new(256, 256)], &[], 0);
            let GpuRasterMsg::Draw(batch) = &mut msg else {
                unreachable!("a batch");
            };
            batch.sink.take_if(|_| !of_a_sink);
            batch.lent = BoundedVec::try_new(lent.to_vec()).unwrap();
            batch.videos = BoundedVec::try_new(videos.to_vec()).unwrap();
            let is_right = msg.check_as(recorder);
            assert_eq!(is_right, checked, "{recorder:?}, {of_a_sink}, {lent:?}");
        }
        let tiles = [(MAX_TILE_SIZE.width, MAX_TILE_SIZE.height); MAX_BATCH_TILES];
        let checked = check(&tiles, DrawnOver::Nothing, RasterRecorder::Tiles);
        assert_eq!(checked, Ok(()));
    }

    /// The images that a batch draws are as large as any, each at a place among its
    /// tiles, in order.
    #[test]
    fn a_batch_s_images_are_drawn_among_its_tiles() {
        let images = |tiles: usize, images: &[(u32, u32, u32)]| {
            let mut msg = batch(&vec![Size::new(1, 1); tiles], &[], 0);
            let GpuRasterMsg::Draw(batch) = &mut msg else {
                unreachable!("a batch");
            };
            let image = |&(width, height, after)| BatchImage {
                image: 0,
                size: Size::new(width, height),
                after,
            };
            batch.images = BoundedVec::try_new(images.iter().map(image).collect()).unwrap();
            msg.check()
        };
        let most = MAX_TEXTURE_SIZE;
        for (tiles, right) in [
            (0, &[(1, 1, 0), (most, most, 0)][..]),
            (2, &[(1, 1, 0), (1, 1, 1), (1, 1, 1), (1, 1, 2)]),
            (2, &[(1, 1, 1)]),
        ] {
            assert_eq!(images(tiles, right), Ok(()), "{right:?}");
        }
        for (tiles, wrong) in [
            (0, &[(1, 1, 1)][..]),
            (2, &[(1, 1, 1), (1, 1, 0)]),
            (2, &[(1, 1, 0), (1, 1, 3)]),
            (2, &[(1, 1, u32::MAX)]),
            (1, &[(0, 1, 0)]),
            (1, &[(1, 0, 0)]),
            (1, &[(1, 1, 0), (most + 1, 1, 0)]),
            (1, &[(1, most + 1, 0), (1, 1, 0)]),
        ] {
            assert_eq!(images(tiles, wrong), Err(InvalidGpuRasterMsg), "{wrong:?}");
        }
    }

    /// An image is as large as a texture may be, and what comes of it is in the
    /// region, no longer than any other.
    #[test]
    fn images_are_checked_as_they_are_read() {
        let images = |parts: &[(u32, u32, u32)], len| {
            let part = |&(width, height, rows)| ImagePart {
                image: 0,
                size: Size::new(width, height),
                rows,
            };
            let images = ImagePixels {
                parts: BoundedVec::try_new(parts.iter().map(part).collect()).unwrap(),
                pixels: ipc::local::writer(len).unwrap().into(),
            };
            GpuRasterMsg::Images(images).check()
        };
        let row = 4 * MAX_TEXTURE_SIZE as usize;
        for (parts, len) in [
            (&[(3, 2, 2)][..], 24),
            (&[(3, 2, 1), (1, 1, 1)], 16),
            (&[(MAX_TEXTURE_SIZE, MAX_TEXTURE_SIZE, 1)], row),
            (&[(256, 256, 256)], TILE_REGION_LEN),
        ] {
            assert_eq!(images(parts, len), Ok(()), "{parts:?} in {len}");
        }
        for (parts, len) in [
            (&[][..], 4),
            (&[(3, 2, 2)], 20),
            (&[(3, 2, 1), (1, 1, 1)], 12),
            (&[(3, 2, 0)], 24),
            (&[(3, 2, 3)], 64),
            (&[(0, 2, 1)], 24),
            (&[(3, 0, 0)], 24),
            (&[(MAX_TEXTURE_SIZE + 1, 1, 1)], TILE_REGION_LEN),
            (&[(1, MAX_TEXTURE_SIZE + 1, 1)], 24),
            (&[(1, 1, 1)], TILE_REGION_LEN + 4),
        ] {
            assert_eq!(
                images(parts, len),
                Err(InvalidGpuRasterMsg),
                "{parts:?} in {len}"
            );
        }
    }
}
