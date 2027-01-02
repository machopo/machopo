//! The images the GPU process has of a renderer process's, each a texture
//! of its own (`cc::GpuImageDecodeCache`): which it has, which it is to be
//! sent before the next batch of tiles, which it draws itself in that, for
//! patterns (Skia's cache of a `SkPictureShader`'s), and which it is to let
//! go of, so that they stay within what a process may have there. Nothing
//! here talks to it.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Weak};

use base::SequenceNumber;
use compositor_paint::{
    DisplayItemList, FilterQuality, GradientShader, PaintShader, ShaderImage, TiledShader,
};
use gfx::{ImageData, Size, SizeF, WeakImageData};
use vello_cpu::Pixmap;
use vello_gpu::TextureId;

use crate::vello_backend::{image_bytes, level_for_target, level_side};
use crate::{GpuRasterLimits, MipmapTarget};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    /// An image's level: its id, which frame of it, and how many times it
    /// was halved.
    Level(u64, u32, u32),
    /// An image that is [lent](LentImage), by its id.
    Lent(u64),
    /// What is no image's, by its texture's id: a pattern's cell is told by
    /// what it is of ([`Cell::is`]).
    Other(u64),
}

/// An image that the batch's tiles draw and no batch before did.
#[derive(Debug, Clone)]
pub struct NewImage {
    id: TextureId,
    pixels: Arc<Pixmap>,
    /// The image it is of, and which frame; `None` for pixels of no image.
    of: Option<(u64, u32)>,
}

impl NewImage {
    /// What the batch calls it. No other image is ever called that.
    pub fn id(&self) -> u64 {
        self.id.0
    }

    pub fn size(&self) -> Size {
        Size::new(self.pixels.width().into(), self.pixels.height().into())
    }

    /// Premultiplied RGBA8, rows tightly packed.
    pub fn pixels(&self) -> &[u8] {
        self.pixels.data_as_u8_slice()
    }
}

/// An image that the batch itself draws, for its tiles and those after to
/// draw with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrawnImage {
    /// As [`NewImage::id`].
    pub id: u64,
    pub size: Size,
    /// How many of the batch's tiles it comes after, as the commands count
    /// what they draw.
    pub after: u32,
}

/// An image whose pixels the GPU process has as something else than a
/// recorder's, such as a canvas's picture: it is there to draw with for this
/// batch alone.
#[derive(Debug, Clone, PartialEq)]
pub struct LentImage {
    /// As [`NewImage::id`].
    pub id: u64,
    pub image: ImageData,
}

/// What the GPU process does before it draws a batch: it lets go of some
/// images, and only then has room for others.
#[derive(Debug, Default)]
pub struct ImageChanges {
    /// No batch from this one on draws them.
    pub gone: Vec<u64>,
    pub new: Vec<NewImage>,
    /// In the order that they are drawn in.
    pub drawn: Vec<DrawnImage>,
    pub lent: Vec<LentImage>,
    /// Those of videos.
    pub videos: Vec<LentImage>,
}

/// Why there is no texture for an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoRoom {
    /// There may be once the batch is over: those it draws have to stay
    /// until then.
    InBatch,
    /// It is too large for a texture, or for all there may be.
    AtAll,
}

/// A pattern's cell, a tile of it and the gap after, to be drawn with as an
/// image of `size`.
#[derive(Clone, Copy)]
pub(crate) struct CellOf<'a> {
    /// What has `tiled`.
    pub(crate) shader: &'a Arc<PaintShader>,
    pub(crate) tiled: &'a TiledShader,
    pub(crate) size: (u16, u16),
}

/// What there is a picture of, by what tells it from others. What is seen of
/// it where, and through what, is the paint's that draws with it.
struct Cell {
    image: CellImage,
    tile: SizeF,
    spacing: SizeF,
    filter: FilterQuality,
}

enum CellImage {
    Image {
        id: u64,
        frame: u32,
        image: WeakImageData,
    },
    /// The one that the last of `used_by` had: there is one for each paint, of
    /// which many can be the same.
    Gradient {
        gradient: GradientShader,
        used_by: Weak<PaintShader>,
    },
    /// One list, wherever it is drawn: an SVG image's.
    Record {
        record: Weak<DisplayItemList>,
        size: SizeF,
    },
}

impl Cell {
    fn new(cell: &CellOf<'_>) -> Self {
        let TiledShader {
            image,
            tile,
            spacing,
            filter,
            ..
        } = cell.tiled;
        let image = match image {
            ShaderImage::Image(data) => CellImage::Image {
                id: data.id,
                frame: data.frame_index,
                image: data.downgrade(),
            },
            ShaderImage::Gradient(gradient) => CellImage::Gradient {
                gradient: gradient.clone(),
                used_by: Arc::downgrade(cell.shader),
            },
            ShaderImage::Record { record, size } => CellImage::Record {
                record: Arc::downgrade(record),
                size: *size,
            },
        };
        Self {
            image,
            tile: tile.size(),
            spacing: *spacing,
            filter: *filter,
        }
    }

    fn is(&self, of: &TiledShader) -> bool {
        let is_image = match (&self.image, &of.image) {
            (CellImage::Image { id, frame, .. }, ShaderImage::Image(data)) => {
                (*id, *frame) == (data.id, data.frame_index)
            }
            (CellImage::Gradient { gradient, .. }, ShaderImage::Gradient(other)) => {
                gradient == other
            }
            (
                CellImage::Record { record, size },
                ShaderImage::Record {
                    record: other,
                    size: s,
                },
            ) => {
                // No other list is where this one was: what is weak keeps
                // its place.
                std::ptr::eq(record.as_ptr(), Arc::as_ptr(other)) && size == s
            }
            _ => false,
        };
        is_image
            && self.tile == of.tile.size()
            && self.spacing == of.spacing
            && self.filter == of.filter
    }
}

/// What a texture is of, which goes when nobody has that any more.
enum Of {
    /// An image, of which it is a level. Its size tells its levels, without
    /// it being decoded again.
    Image {
        image: WeakImageData,
        whole: (u16, u16),
    },
    Cell(Cell),
    /// One tile's alone.
    Nobody,
}

impl Of {
    fn is_gone(&self) -> bool {
        match self {
            Self::Image { image, .. } => image.is_gone(),
            Self::Cell(cell) => match &cell.image {
                CellImage::Image { image, .. } => image.is_gone(),
                CellImage::Gradient { used_by, .. } => used_by.strong_count() == 0,
                CellImage::Record { record, .. } => record.strong_count() == 0,
            },
            Self::Nobody => true,
        }
    }
}

struct Texture {
    id: TextureId,
    size: (u16, u16),
    of: Of,
    /// The last tile that drew it.
    last_used: u64,
    /// Whether the batch draws it.
    in_batch: bool,
}

impl Texture {
    fn bytes(&self) -> usize {
        image_bytes(self.size)
    }
}

/// An image that may be lent to the batch.
struct ToLend {
    size: (u16, u16),
    is_video: bool,
}

/// An image that is lent to the batch.
struct Lent {
    id: TextureId,
    image: ImageData,
    size: (u16, u16),
    is_video: bool,
    /// The first tile that draws it.
    tile: u64,
}

pub(crate) struct GpuImages {
    max_side: u16,
    max_bytes: usize,
    max_count: usize,
    max_drawn: usize,
    max_lent: usize,
    max_videos: usize,
    textures: BTreeMap<Key, Texture>,
    /// What `textures` are together.
    bytes: usize,
    ids: SequenceNumber<u64>,
    /// Counts the tiles.
    tiles: SequenceNumber<u64>,
    /// The tile being recorded, and what it draws.
    tile: u64,
    drawn: HashMap<TextureId, Key>,
    no_room: Option<NoRoom>,
    /// Those the batch is to send first, and how many are of the tiles
    /// before this one.
    new: Vec<NewImage>,
    new_before: usize,
    /// The images (and which frame) that batches were ended with, since
    /// [`take_sent`](Self::take_sent).
    sent: Vec<(u64, u32)>,
    /// Those the batch draws, and how many it did before this tile.
    batch_draws: Vec<DrawnImage>,
    drew_before: usize,
    gone: Vec<u64>,
    /// Those that the canvas being recorded may have lent, and those that the
    /// batch has, by their ids.
    to_lend: HashMap<u64, ToLend>,
    lent: BTreeMap<u64, Lent>,
    /// The picture that the canvas being recorded has, which is the GPU
    /// process's own: what the batch calls it, and its size.
    picture: Option<(TextureId, (u16, u16))>,
}

impl GpuImages {
    pub(crate) fn new(limits: &GpuRasterLimits) -> Self {
        Self {
            max_side: limits.max_texture_side,
            max_bytes: limits.image_bytes,
            max_count: limits.images,
            max_drawn: limits.batch_images,
            max_lent: limits.batch_lent,
            max_videos: limits.batch_videos,
            textures: BTreeMap::new(),
            bytes: 0,
            ids: SequenceNumber::new(),
            tiles: SequenceNumber::starting_at(1),
            tile: 0,
            drawn: HashMap::new(),
            no_room: None,
            new: Vec::new(),
            new_before: 0,
            sent: Vec::new(),
            batch_draws: Vec::new(),
            drew_before: 0,
            gone: Vec::new(),
            to_lend: HashMap::new(),
            lent: BTreeMap::new(),
            picture: None,
        }
    }

    /// The tile being recorded is a canvas's picture, for which the GPU process
    /// has `images` already, and `videos`.
    pub(crate) fn lend(&mut self, images: &[ImageData], videos: &[ImageData]) {
        let images = images.iter().map(|image| (image, false));
        let videos = videos.iter().map(|image| (image, true));
        let to_lend = |(image, is_video): (&ImageData, _)| {
            let size = image.decoded?;
            let size = (size.width.try_into().ok()?, size.height.try_into().ok()?);
            Some((image.id, ToLend { size, is_video }))
        };
        self.to_lend
            .extend(images.chain(videos).filter_map(to_lend));
    }

    /// `data`'s size, if it is one that is lent.
    pub(crate) fn lends(&self, data: &ImageData) -> Option<(u16, u16)> {
        Some(self.to_lend.get(&data.id)?.size)
    }

    /// What the batch calls `data`, for the tile to draw, if it is [lent](Self::lends),
    /// and its size. `None` if it isn't, or if there is [no room](Self::no_room).
    pub(crate) fn lent(&mut self, data: &ImageData) -> Option<(TextureId, (u16, u16))> {
        let &ToLend { size, is_video } = self.to_lend.get(&data.id)?;
        if !self.lent.contains_key(&data.id) {
            if size.0.max(size.1) > self.max_side {
                self.no_room = Some(NoRoom::AtAll);
                return None;
            }
            let as_it = self.lent.values().filter(|it| it.is_video == is_video);
            let most = if is_video {
                self.max_videos
            } else {
                self.max_lent
            };
            if as_it.count() >= most {
                self.no_room = Some(NoRoom::InBatch);
                return None;
            }
            let lent = Lent {
                id: TextureId(self.ids.get_next()),
                image: data.clone(),
                size,
                is_video,
                tile: self.tile,
            };
            self.lent.insert(data.id, lent);
        }
        let id = self.lent.get(&data.id)?.id;
        self.drawn.insert(id, Key::Lent(data.id));
        Some((id, size))
    }

    /// `data`'s size, if there is a texture of it.
    pub(crate) fn whole(&self, data: &ImageData) -> Option<(u16, u16)> {
        if let Some(size) = self.lends(data) {
            return Some(size);
        }
        let level = |level| Key::Level(data.id, data.frame_index, level);
        let (_, texture) = self.textures.range(level(0)..=level(u32::MAX)).next()?;
        let Of::Image { whole, .. } = texture.of else {
            return None;
        };
        Some(whole)
    }

    /// Whether there is a texture of the level that `target` takes.
    pub(crate) fn has(&self, data: &ImageData, target: MipmapTarget) -> bool {
        self.whole(data).is_some_and(|whole| {
            let level = level_for_target(whole, target);
            let key = Key::Level(data.id, data.frame_index, level);
            self.textures.contains_key(&key)
        })
    }

    pub(crate) fn begin_tile(&mut self) {
        self.tile = self.tiles.get_next();
        self.picture = None;
        self.drawn.clear();
        self.no_room = None;
        self.new_before = self.new.len();
        self.drew_before = self.batch_draws.len();
    }

    /// The texture of `data`'s `level` (it is of `whole`), and its size, for
    /// the tile to draw: one of `pixels`, if there is none. `None` if those
    /// are none, or if there is [no room](Self::no_room).
    pub(crate) fn texture(
        &mut self,
        data: &ImageData,
        whole: (u16, u16),
        level: u32,
        pixels: impl FnOnce() -> Option<Arc<Pixmap>>,
    ) -> Option<(TextureId, (u16, u16))> {
        let key = Key::Level(data.id, data.frame_index, level);
        if let Some(texture) = self.textures.get_mut(&key) {
            texture.last_used = self.tile;
            self.drawn.insert(texture.id, key);
            return Some((texture.id, texture.size));
        }
        let size = (level_side(whole.0, level), level_side(whole.1, level));
        self.room_for(size)?;
        let pixels = pixels()?;
        debug_assert_eq!((pixels.width(), pixels.height()), size);
        let image = data.downgrade();
        let id = self.add(size, Of::Image { image, whole }, |_| key);
        let of = Some((data.id, data.frame_index));
        self.new.push(NewImage { id, pixels, of });
        Some((id, size))
    }

    /// A texture of `pixels` for this tile alone: gone with the batch after, if not
    /// [before](Self::take_gone).
    /// `None` if there is [no room](Self::no_room).
    pub(crate) fn texture_once(&mut self, pixels: &Arc<Pixmap>) -> Option<TextureId> {
        let size = (pixels.width(), pixels.height());
        self.room_for(size)?;
        let id = self.add(size, Of::Nobody, |id| Key::Other(id.0));
        let pixels = Arc::clone(pixels);
        let of = None;
        self.new.push(NewImage { id, pixels, of });
        Some(id)
    }

    /// What the batch calls the picture of `size` that the canvas being
    /// recorded has, for its next to be drawn over. It isn't sent, nor counted.
    pub(crate) fn picture(&mut self, size: (u16, u16)) -> TextureId {
        let id = TextureId(self.ids.get_next());
        self.picture = Some((id, size));
        id
    }

    /// The texture of `cell`, if there is one, for the tile to draw.
    pub(crate) fn cell(&mut self, cell: &CellOf<'_>) -> Option<TextureId> {
        let cells = self.textures.range_mut(Key::Other(0)..);
        let mut same = cells.filter_map(|(&key, texture)| match &mut texture.of {
            Of::Cell(of) if texture.size == cell.size && of.is(cell.tiled) => {
                if let CellImage::Gradient { used_by, .. } = &mut of.image {
                    *used_by = Arc::downgrade(cell.shader);
                }
                Some((key, &mut texture.last_used, texture.id))
            }
            _ => None,
        });
        let (key, last_used, id) = same.next()?;
        *last_used = self.tile;
        self.drawn.insert(id, key);
        Some(id)
    }

    /// A texture for `cell`, which the batch is to draw before the tile that
    /// draws with it ([`drew_cell`](Self::drew_cell)): for that tile alone,
    /// if not all of it is there to draw (`is_whole`). `None` if there is
    /// [no room](Self::no_room).
    pub(crate) fn add_cell(&mut self, cell: &CellOf<'_>, is_whole: bool) -> Option<TextureId> {
        self.room_for(cell.size)?;
        let of = if is_whole {
            Of::Cell(Cell::new(cell))
        } else {
            Of::Nobody
        };
        Some(self.add(cell.size, of, |id| Key::Other(id.0)))
    }

    /// The batch draws the cell `id`, after `after` tiles.
    pub(crate) fn drew_cell(&mut self, id: TextureId, after: u32) {
        let (width, height) = self.size(id).unwrap_or_default();
        self.batch_draws.push(DrawnImage {
            id: id.0,
            size: Size::new(width.into(), height.into()),
            after,
        });
    }

    /// The batch doesn't draw the cell `id` after all, nor the tile.
    pub(crate) fn drop_cell(&mut self, id: TextureId) {
        if let Some(key) = self.drawn.remove(&id) {
            self.remove(key);
        }
    }

    /// How many cells the batch draws.
    pub(crate) fn cells_drawn(&self) -> usize {
        self.batch_draws.len()
    }

    /// Whether it has room for one more.
    pub(crate) fn has_room_for_cell(&self) -> bool {
        self.batch_draws.len() < self.max_drawn
    }

    /// Makes room for a texture of `size`: `None` if there is none, which is
    /// kept ([`no_room`](Self::no_room)).
    fn room_for(&mut self, size: (u16, u16)) -> Option<()> {
        let room = if size.0.max(size.1) > self.max_side {
            Err(NoRoom::AtAll)
        } else {
            self.make_room(image_bytes(size))
        };
        room.map_err(|no_room| self.no_room = Some(no_room)).ok()
    }

    /// Adds a texture that the tile draws, there being room for it.
    fn add(&mut self, size: (u16, u16), of: Of, key: impl Fn(TextureId) -> Key) -> TextureId {
        let id = TextureId(self.ids.get_next());
        let key = key(id);
        self.drawn.insert(id, key);
        let texture = Texture {
            id,
            size,
            of,
            last_used: self.tile,
            in_batch: false,
        };
        self.bytes = self.bytes.saturating_add(texture.bytes());
        self.textures.insert(key, texture);
        id
    }

    /// Lets go of what was drawn the longest ago, those nobody has any more
    /// first, until there is room for one more of `bytes`: of none, if there
    /// isn't even then.
    fn make_room(&mut self, bytes: usize) -> Result<(), NoRoom> {
        let (max_bytes, max_count) = (self.max_bytes, self.max_count);
        let fits = |beside: usize, count: usize| {
            beside.saturating_add(bytes) <= max_bytes && count < max_count
        };
        if fits(self.bytes, self.textures.len()) {
            return Ok(());
        }
        if !fits(0, 0) {
            return Err(NoRoom::AtAll);
        }
        let tile = self.tile;
        let stays = |texture: &Texture| texture.in_batch || texture.last_used == tile;
        let staying = self.textures.values().filter(|texture| stays(texture));
        let (staying, count) = staying.fold((0usize, 0usize), |(bytes, count), texture| {
            (
                bytes.saturating_add(texture.bytes()),
                count.saturating_add(1),
            )
        });
        if !fits(staying, count) {
            return Err(NoRoom::InBatch);
        }
        while !fits(self.bytes, self.textures.len()) {
            let others = self.textures.iter().filter(|(_, texture)| !stays(texture));
            let oldest = others
                .min_by_key(|(_, texture)| (!texture.of.is_gone(), texture.last_used))
                .map(|(&key, _)| key);
            let Some(gone) = oldest.and_then(|key| self.remove(key)) else {
                break;
            };
            self.gone.push(gone.0);
        }
        Ok(())
    }

    fn remove(&mut self, key: Key) -> Option<TextureId> {
        let texture = self.textures.remove(&key)?;
        self.bytes = self.bytes.saturating_sub(texture.bytes());
        Some(texture.id)
    }

    /// Whether an image of this tile had no room, and why: the tile can't
    /// be drawn.
    pub(crate) fn no_room(&self) -> Option<NoRoom> {
        self.no_room
    }

    /// The size of a texture this tile draws.
    pub(crate) fn size(&self, id: TextureId) -> Option<(u16, u16)> {
        if let Some((_, size)) = self.picture.filter(|&(picture, _)| picture == id) {
            return Some(size);
        }
        match self.drawn.get(&id)? {
            Key::Lent(image) => self.lent.get(image).map(|lent| lent.size),
            key => self.textures.get(key).map(|texture| texture.size),
        }
    }

    /// The tile is in the batch, or isn't: then those it alone draws are no
    /// more, as nothing would be drawn with them, but for those of a cell
    /// that is in the batch all the same.
    pub(crate) fn end_tile(&mut self, recorded: bool) {
        // Not kept any longer: the GPU process has them for as long as anybody does.
        self.to_lend.clear();
        if recorded || self.batch_draws.len() > self.drew_before {
            for key in self.drawn.values() {
                if let Some(texture) = self.textures.get_mut(key) {
                    texture.in_batch = true;
                }
            }
            return;
        }
        for image in self.new.split_off(self.new_before) {
            if let Some(&key) = self.drawn.get(&image.id) {
                self.remove(key);
            }
        }
        let tile = self.tile;
        self.lent.retain(|_, lent| lent.tile != tile);
    }

    /// What the images that go with the batch are together.
    pub(crate) fn new_bytes(&self) -> usize {
        self.new.iter().fold(0, |sum: usize, image| {
            sum.saturating_add(image.pixels().len())
        })
    }

    /// Ends the batch: what is to be done before it is drawn. Those nobody
    /// has any more go (a canvas's pictures of before), but not before what
    /// draws them.
    pub(crate) fn end_batch(&mut self) -> ImageChanges {
        let gone = self.take_gone();
        self.sent
            .extend(self.new.iter().filter_map(|image| image.of));
        let (videos, lent): (Vec<_>, Vec<_>) = std::mem::take(&mut self.lent)
            .into_values()
            .partition(|lent| lent.is_video);
        let lent_image = |Lent { id, image, .. }| LentImage { id: id.0, image };
        ImageChanges {
            gone,
            new: std::mem::take(&mut self.new),
            drawn: std::mem::take(&mut self.batch_draws),
            lent: lent.into_iter().map(lent_image).collect(),
            videos: videos.into_iter().map(lent_image).collect(),
        }
    }

    /// As a batch ends, or when nothing was recorded since the last: lets go of
    /// what nobody has any more, and the batch doesn't draw. The ids of those, and of
    /// what made room.
    pub(crate) fn take_gone(&mut self) -> Vec<u64> {
        let (gone, bytes) = (&mut self.gone, &mut self.bytes);
        self.textures.retain(|_, texture| {
            let stays = std::mem::take(&mut texture.in_batch) || !texture.of.is_gone();
            if !stays {
                gone.push(texture.id.0);
                *bytes = bytes.saturating_sub(texture.bytes());
            }
            stays
        });
        std::mem::take(&mut self.gone)
    }

    /// The images (and which frame) that the batches ended since the last time
    /// had textures made of.
    pub(crate) fn take_sent(&mut self) -> Vec<(u64, u32)> {
        std::mem::take(&mut self.sent)
    }
}

#[cfg(test)]
mod tests;
