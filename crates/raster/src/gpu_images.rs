//! The images the GPU process has of a renderer process's, each a texture
//! of its own (`cc::GpuImageDecodeCache`): which it has, which it is to be
//! sent before the next batch of tiles, and which it is to let go of, so
//! that they stay within what a process may have there. Nothing here talks
//! to it.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use base::SequenceNumber;
use gfx::{ImageData, Size, WeakImageData};
use vello_cpu::Pixmap;
use vello_gpu::TextureId;

use crate::vello_backend::{image_bytes, level_for_target, level_side};
use crate::{GpuRasterLimits, MipmapTarget};

/// An image's level: its id, which frame of it, and how many times it was
/// halved.
type Key = (u64, u32, u32);

/// An image that the batch's tiles draw and no batch before did.
#[derive(Debug, Clone)]
pub struct NewImage {
    id: TextureId,
    pixels: Arc<Pixmap>,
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

/// What the GPU process does before it draws a batch: it lets go of some
/// images, and only then has room for others.
#[derive(Debug, Default)]
pub struct ImageChanges {
    /// No batch from this one on draws them.
    pub gone: Vec<u64>,
    pub new: Vec<NewImage>,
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

struct Texture {
    id: TextureId,
    size: (u16, u16),
    /// The size of the image, of which this is a level: what tells its
    /// levels, without the image being decoded again.
    whole: (u16, u16),
    image: WeakImageData,
    /// The last tile that drew it.
    last_used: u64,
    /// Whether a tile of the batch draws it.
    in_batch: bool,
}

impl Texture {
    fn bytes(&self) -> usize {
        image_bytes(self.size)
    }
}

pub(crate) struct GpuImages {
    max_side: u16,
    max_bytes: usize,
    max_count: usize,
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
    gone: Vec<u64>,
}

impl GpuImages {
    pub(crate) fn new(limits: &GpuRasterLimits) -> Self {
        Self {
            max_side: limits.max_texture_side,
            max_bytes: limits.image_bytes,
            max_count: limits.images,
            textures: BTreeMap::new(),
            bytes: 0,
            ids: SequenceNumber::new(),
            tiles: SequenceNumber::starting_at(1),
            tile: 0,
            drawn: HashMap::new(),
            no_room: None,
            new: Vec::new(),
            new_before: 0,
            gone: Vec::new(),
        }
    }

    /// `data`'s size, if there is a texture of it.
    pub(crate) fn whole(&self, data: &ImageData) -> Option<(u16, u16)> {
        let level = |level| (data.id, data.frame_index, level);
        let (_, texture) = self.textures.range(level(0)..=level(u32::MAX)).next()?;
        Some(texture.whole)
    }

    /// Whether there is a texture of the level that `target` takes.
    pub(crate) fn has(&self, data: &ImageData, target: MipmapTarget) -> bool {
        self.whole(data).is_some_and(|whole| {
            let level = level_for_target(whole, target);
            let key = (data.id, data.frame_index, level);
            self.textures.contains_key(&key)
        })
    }

    pub(crate) fn begin_tile(&mut self) {
        self.tile = self.tiles.get_next();
        self.drawn.clear();
        self.no_room = None;
        self.new_before = self.new.len();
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
        let key = (data.id, data.frame_index, level);
        if let Some(texture) = self.textures.get_mut(&key) {
            texture.last_used = self.tile;
            self.drawn.insert(texture.id, key);
            return Some((texture.id, texture.size));
        }
        let size = (level_side(whole.0, level), level_side(whole.1, level));
        let bytes = image_bytes(size);
        let room = if size.0.max(size.1) > self.max_side {
            Err(NoRoom::AtAll)
        } else {
            self.make_room(bytes)
        };
        if let Err(no_room) = room {
            self.no_room = Some(no_room);
            return None;
        }
        let pixels = pixels()?;
        debug_assert_eq!((pixels.width(), pixels.height()), size);
        let id = TextureId(self.ids.get_next());
        self.new.push(NewImage { id, pixels });
        self.drawn.insert(id, key);
        self.bytes = self.bytes.saturating_add(bytes);
        self.textures.insert(
            key,
            Texture {
                id,
                size,
                whole,
                image: data.downgrade(),
                last_used: self.tile,
                in_batch: false,
            },
        );
        Some((id, size))
    }

    /// A texture of `pixels` for this tile alone: gone with the batch after.
    /// `None` if there is [no room](Self::no_room).
    pub(crate) fn texture_once(&mut self, pixels: &Arc<Pixmap>) -> Option<TextureId> {
        let nobodys = ImageData::new(Vec::new());
        let size = (pixels.width(), pixels.height());
        let texture = self.texture(&nobodys, size, 0, || Some(Arc::clone(pixels)));
        texture.map(|(id, _)| id)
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
                .min_by_key(|(_, texture)| (!texture.image.is_gone(), texture.last_used))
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
        let key = self.drawn.get(&id)?;
        self.textures.get(key).map(|texture| texture.size)
    }

    /// The tile is in the batch, or isn't: then those it alone draws are no
    /// more, as nothing would be drawn with them.
    pub(crate) fn end_tile(&mut self, recorded: bool) {
        if recorded {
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
        let (gone, bytes) = (&mut self.gone, &mut self.bytes);
        self.textures.retain(|_, texture| {
            let stays = std::mem::take(&mut texture.in_batch) || !texture.image.is_gone();
            if !stays {
                gone.push(texture.id.0);
                *bytes = bytes.saturating_sub(texture.bytes());
            }
            stays
        });
        ImageChanges {
            gone: std::mem::take(&mut self.gone),
            new: std::mem::take(&mut self.new),
        }
    }
}

#[cfg(test)]
mod tests;
