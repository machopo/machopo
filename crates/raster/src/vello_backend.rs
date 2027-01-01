//! The raster backend: tiles and canvases drawn by vello_cpu (Linebender's
//! CPU renderer; our fork's, which follows upstream's main).
//!
//! Each `PaintOp` is drawn on a [`Context`]: a `RenderContext`, one per
//! raster thread, which is then rendered into the pixels, or a GPU's scene
//! (`gpu`). What Vello has no call for is made up here from what it has: a
//! clip to a union of paths (a layer drawn over the others), shadows and
//! blurs of any shape (a layer with a blur), patterns of records or with
//! gaps (drawn off to the side). Each such place has a comment that begins
//! `vello:`, saying what Vello lacks or does wrong.

#![expect(
    clippy::arithmetic_side_effects,
    reason = "kurbo's operators on f64 points, vectors and matrices (its `Add`, `Mul` \
              and the like, which the lint takes for integers'), and f64 arithmetic: \
              none overflows"
)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use base::numerics::{clamp_ceil, clamp_floor, clamp_round, f32_from_f64, saturated_cast};
use compositor_paint::{
    BlendMode, ColorInterpolation, DisplayItemList, FilterQuality, GradientShader,
    GradientShaderKind, ImageFilter, LineCap, LineJoin, MAX_BLUR_SIGMA, PaintFlags, PaintOp,
    PaintShader, PaintStyle, ShaderImage, TileMode, TiledShader,
};
use gfx::{
    Color, FillRule, FontData, ImageData, PathElement, PointF, RRectF, RectF, Size, SizeF,
    WeakImageData,
};
use vello_cpu::filter_effects::{EdgeMode, Filter, FilterGraph, FilterPrimitive};
use vello_cpu::kurbo::{self, Affine, BezPath, Cap, Join, Point, Rect, Shape, Stroke};
use vello_cpu::peniko::{
    self, Compose, Extend, Fill, Gradient, ImageAlphaType, ImageQuality, ImageSampler,
    InterpolationAlphaSpace, Mix,
};
use vello_cpu::{
    BlurredRoundedRect, BlurredRoundedRectDraw, Clip, DrawShape, FillDraw, Image, ImageSource,
    Layer, Paint, PaintRef, PixelMetadata, Pixmap, PixmapMut, RasterizerSettings, RenderContext,
    ResetOptions, Resources, StrokeDraw, TargetInit,
};
use vello_gpu::{RectU16, TextureId, TextureRegion};

use crate::animation::AnimState;
use crate::context::Context;
use crate::gpu_images::{CellOf, GpuImages};
use crate::{
    ImageDecodeRequest, MAX_COLLECT_SCAN_OPS, MAX_COLLECTED_IMAGES, MipmapTarget, PlaybackOptions,
    PlaybackParams, should_decode_async,
};

pub(crate) mod gpu_canvas;

/// Default decoded image + mipmap cache budget per compositor (128 MiB,
/// matching Chromium's `cc::SoftwareImageDecodeCache::kNormalMaxDecodedImageBytes`).
pub(crate) const DEFAULT_IMAGE_CACHE_BYTES: usize = 128 * 1024 * 1024;

/// Maximum number of parked per-image sequential animation decoders retained
/// simultaneously in `VelloCache`.
const MAX_ACTIVE_ANIM_DECODERS: usize = 16;

/// What playback keeps between tiles: fonts as Vello takes them, decoded
/// image frames bounded by an LRU byte budget, and parked per-image animation
/// decoders.
pub(crate) struct VelloCache {
    tables: Mutex<Tables>,
    max_image_bytes: usize,
    /// Monotonic access tick for lock-free LRU timestamp updates on cache hit.
    access_clock: AtomicU64,
    /// How many images/frames were decoded.
    #[cfg(test)]
    decodes: AtomicUsize,
    /// A test panics on the Nth op drawn (`1` = next op, `0` = off) to
    /// exercise mid-playback panic recovery after earlier ops have run.
    #[cfg(test)]
    pub(crate) fail_on_op: AtomicUsize,
}

impl Default for VelloCache {
    fn default() -> Self {
        Self::with_image_budget(DEFAULT_IMAGE_CACHE_BYTES)
    }
}

#[derive(Default)]
struct Tables {
    /// By font id and face index: Vello keys what it keeps for a font on
    /// the id of the blob it was handed, so each font is one blob.
    fonts: HashMap<(u64, u32), peniko::FontData>,
    /// Decoded frames keyed by `(image_id, frame_index)`, each with a weak
    /// handle on what it is made of. Filled once outside the lock and bounded
    /// by `VelloCache::max_image_bytes`.
    images: HashMap<ImageKey, CacheEntry>,
    /// Total decoded pixel + mipmap bytes currently accounted for in `images`.
    image_bytes: usize,
    /// Parked per-image sequential animation decoders keyed by `image_id`,
    /// each behind its own mutex so distinct animated images decode in
    /// parallel without holding `Tables`.
    animations: HashMap<u64, AnimEntry>,
}

type ImageKey = (u64, u32);
type ImageSlot = Arc<Decoded>;

struct CacheEntry {
    image: WeakImageData,
    slot: ImageSlot,
    charged_bytes: usize,
}

struct AnimEntry {
    image: WeakImageData,
    state: Arc<Mutex<AnimState>>,
    last_used: u64,
}

/// An image frame's pixels, and those of it made smaller, by level (the first
/// is level 1, half the size): each made once, when first drawn, and kept
/// within the cache's LRU byte budget (cc's `SoftwareImageDecodeCache`).
#[derive(Default)]
struct Decoded {
    pixels: OnceLock<Option<Arc<Pixmap>>>,
    /// A side is a `u16`: 16 halvings make it 1.
    levels: [OnceLock<Arc<Pixmap>>; 16],
    /// Monotonic access tick updated via `Relaxed` store on every use.
    last_used: AtomicU64,
    /// Total decoded bytes held by `pixels` and initialized `levels`.
    bytes: AtomicUsize,
}

/// A side of `side` pixels at `level`: halved that many times, rounded
/// up (cc's `MipMapUtil::GetSizeForLevel`).
pub(crate) fn level_side(side: u16, level: u32) -> u16 {
    let rounding = 1u32
        .checked_shl(level)
        .map_or(u32::MAX, |one| one.saturating_sub(1));
    let side = u32::from(side)
        .saturating_add(rounding)
        .checked_shr(level)
        .unwrap_or(0);
    saturated_cast::<u16, _>(side.max(1))
}

/// What an image of `size` takes, four bytes a pixel.
pub(crate) fn image_bytes(size: (u16, u16)) -> usize {
    usize::from(size.0)
        .saturating_mul(usize::from(size.1))
        .saturating_mul(4)
}

/// The level an image of `size` is drawn from to be `target` pixels: the
/// smallest that is no smaller than that either way, so that it is only
/// ever made smaller (cc's `MipMapUtil::GetLevelForSize`).
fn level_for(size: (u16, u16), target: (u16, u16)) -> u32 {
    let mut level = 0u32;
    loop {
        let next = level.saturating_add(1);
        let (width, height) = (level_side(size.0, next), level_side(size.1, next));
        if width < target.0 || height < target.1 {
            return level;
        }
        if (level_side(size.0, level), level_side(size.1, level)) == (1, 1) {
            return level;
        }
        level = next;
    }
}

/// For each of `to` pixels along a side of `from`, the first pixel it
/// covers and how much of it each of those is: `from / to` pixels'
/// worth, the ends in part.
fn coverage(from: u16, to: u16) -> Vec<(usize, Vec<f32>)> {
    let scale = f64::from(from) / f64::from(to);
    (0..to)
        .map(|index| {
            let low = f64::from(index) * scale;
            let high = (f64::from(index) + 1.0) * scale;
            let first = clamp_floor::<u16>(low).min(from.saturating_sub(1));
            let last = clamp_ceil::<u16>(high).clamp(first.saturating_add(1), from);
            let weights = (first..last)
                .map(|pixel| {
                    let pixel = f64::from(pixel);
                    let covered = (high.min(pixel + 1.0) - low.max(pixel)).max(0.0);
                    f32_from_f64(covered / scale)
                })
                .collect();
            (usize::from(first), weights)
        })
        .collect()
}

/// Resolves a [`MipmapTarget`] against an image's decoded `(width, height)`
/// into the mipmap level (`0` = base image).
pub(crate) fn level_for_target(size: (u16, u16), target: MipmapTarget) -> u32 {
    match target {
        MipmapTarget::BaseOnly => 0,
        MipmapTarget::TargetPixels(tw, th) => level_for(size, (tw.max(1), th.max(1))),
        MipmapTarget::PixelScale(sx, sy) => {
            let tw = clamp_round::<u16>(f64::from(size.0) * sx.abs()).max(1);
            let th = clamp_round::<u16>(f64::from(size.1) * sy.abs()).max(1);
            level_for(size, (tw, th))
        }
    }
}

/// Computes the [`MipmapTarget`] for a `PaintOp::DrawImage` under `transform`:
/// the image, or what of it is the level that size takes if `filter` has one
/// (cc's decode cache scales an image to its level and draws that with
/// `kLow`). A canvas's images (`Low`) are sampled as they are, and so is one
/// whose pixels are to show (`None`).
fn draw_image_mipmap_target(
    transform: Affine,
    src: Option<RectF>,
    dst: RectF,
    filter: FilterQuality,
) -> MipmapTarget {
    if !matches!(filter, FilterQuality::Medium | FilterQuality::High) {
        return MipmapTarget::BaseOnly;
    }
    let seen = axis_scales(transform);
    match src {
        Some(src) if src.width > 0.0 && src.height > 0.0 => MipmapTarget::PixelScale(
            seen.0 * f64::from(dst.width) / f64::from(src.width),
            seen.1 * f64::from(dst.height) / f64::from(src.height),
        ),
        Some(_) => MipmapTarget::BaseOnly,
        None => MipmapTarget::TargetPixels(
            clamp_round::<u16>((seen.0 * f64::from(dst.width)).abs()).max(1),
            clamp_round::<u16>((seen.1 * f64::from(dst.height)).abs()).max(1),
        ),
    }
}

/// Computes the [`MipmapTarget`] for a `TiledShader` image under `transform * local`.
fn tiled_image_mipmap_target(
    transform: Affine,
    local: Affine,
    tile: RectF,
    filter: FilterQuality,
) -> MipmapTarget {
    if !matches!(filter, FilterQuality::Medium | FilterQuality::High) {
        return MipmapTarget::BaseOnly;
    }
    let seen = axis_scales(transform * local);
    MipmapTarget::TargetPixels(
        clamp_round::<u16>((seen.0 * f64::from(tile.width)).abs()).max(1),
        clamp_round::<u16>((seen.1 * f64::from(tile.height)).abs()).max(1),
    )
}

/// Merges `(image, target)` into a deduplicated request list, respecting
/// `MAX_COLLECTED_IMAGES`.
fn push_decode_request(
    requests: &mut Vec<ImageDecodeRequest>,
    index_by_key: &mut HashMap<(u64, u32), usize>,
    image: &ImageData,
    target: MipmapTarget,
) {
    let key = (image.id, image.frame_index);
    if let Some(&idx) = index_by_key.get(&key) {
        if let Some(req) = requests.get_mut(idx) {
            req.merge_target(target);
        }
        return;
    }
    if requests.len() >= MAX_COLLECTED_IMAGES {
        return;
    }
    let idx = requests.len();
    requests.push(ImageDecodeRequest::new(image.clone(), target));
    index_by_key.insert(key, idx);
}

/// `pixmap` made `width` by `height`, each pixel the average of those it
/// covers (premultiplied, as they are).
///
/// vello: no mipmaps (linebender/vello#1289). A smaller image is sampled from four pixels of the
/// whole one, whatever it leaves out.
fn shrunk(pixmap: &Pixmap, width: u16, height: u16) -> Pixmap {
    let columns = coverage(pixmap.width(), width);
    let rows = coverage(pixmap.height(), height);
    let data = pixmap.data_as_u8_slice();
    let stride = usize::from(pixmap.width()) * 4;
    let mut out = Vec::with_capacity(usize::from(width) * usize::from(height) * 4);
    let mut sums = vec![0.0f32; usize::from(width) * 4];
    for (first_row, row_weights) in &rows {
        sums.fill(0.0);
        for (row, row_weight) in data[first_row * stride..]
            .chunks_exact(stride)
            .zip(row_weights)
        {
            for ((first, weights), sum) in columns.iter().zip(sums.as_chunks_mut::<4>().0) {
                let mut pixel_sum = [0.0f32; 4];
                for (pixel, weight) in row[first * 4..].as_chunks::<4>().0.iter().zip(weights) {
                    for (channel, value) in pixel_sum.iter_mut().zip(pixel) {
                        *channel += f32::from(*value) * weight;
                    }
                }
                for (channel, value) in sum.iter_mut().zip(pixel_sum) {
                    *channel += value * row_weight;
                }
            }
        }
        out.extend(sums.iter().map(|&sum| clamp_round::<u8>(sum)));
    }
    premultiplied_pixmap(out, width, height)
}

impl VelloCache {
    pub(crate) fn with_image_budget(max_image_bytes: usize) -> Self {
        Self {
            tables: Mutex::default(),
            max_image_bytes,
            access_clock: AtomicU64::new(1),
            #[cfg(test)]
            decodes: AtomicUsize::new(0),
            #[cfg(test)]
            fail_on_op: AtomicUsize::new(0),
        }
    }

    fn tables(&self) -> std::sync::MutexGuard<'_, Tables> {
        self.tables
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "monotonic 64-bit LRU access tick: even at 1 billion accesses/s, wrapping takes > 500 years"
    )]
    fn next_tick(&self) -> u64 {
        self.access_clock.fetch_add(1, Ordering::Relaxed)
    }

    fn touch(&self, slot: &Decoded) -> u64 {
        let tick = self.next_tick();
        slot.last_used.store(tick, Ordering::Relaxed);
        tick
    }

    /// How many fonts it holds.
    pub(crate) fn font_count(&self) -> usize {
        self.tables().fonts.len()
    }

    /// How many image frame entries it holds (decoded, or found not to be images).
    pub(crate) fn image_count(&self) -> usize {
        self.tables().images.len()
    }

    /// Total decoded image + mipmap bytes currently cached.
    pub(crate) fn image_bytes(&self) -> usize {
        self.tables().image_bytes
    }

    #[cfg(test)]
    pub(crate) fn has_image(&self, id: u64) -> bool {
        self.tables().images.keys().any(|&(img_id, _)| img_id == id)
    }

    #[cfg(test)]
    pub(crate) fn has_image_frame(&self, id: u64, frame: u32) -> bool {
        self.tables().images.contains_key(&(id, frame))
    }

    #[cfg(test)]
    pub(crate) fn has_animation_state(&self, id: u64) -> bool {
        self.tables().animations.contains_key(&id)
    }

    #[cfg(test)]
    pub(crate) fn decodes(&self) -> usize {
        self.decodes.load(Ordering::Relaxed)
    }

    /// The size `data` is drawn from (decoding it if it isn't yet).
    #[cfg(test)]
    pub(crate) fn image_dimensions(&self, data: &ImageData) -> Option<(u16, u16)> {
        self.image(data)
            .map(|pixmap| (pixmap.width(), pixmap.height()))
    }

    /// `font` as Vello takes it.
    fn font(&self, font: &FontData) -> peniko::FontData {
        self.tables()
            .fonts
            .entry((font.id, font.index))
            .or_insert_with(|| {
                peniko::FontData::new(peniko::Blob::new(font.bytes.clone()), font.index)
            })
            .clone()
    }

    /// Ensures mipmap `level` (`>= 1`) exists on `slot` and charges its bytes.
    fn ensure_level(
        &self,
        key: ImageKey,
        slot: &ImageSlot,
        image: &Arc<Pixmap>,
        level: u32,
    ) -> Option<Arc<Pixmap>> {
        let made = level
            .checked_sub(1)
            .and_then(|index| slot.levels.get(usize::try_from(index).ok()?))?;
        let (width, height) = (
            level_side(image.width(), level),
            level_side(image.height(), level),
        );
        let mut newly_allocated = false;
        let small = made
            .get_or_init(|| {
                newly_allocated = true;
                let pixmap = Arc::new(shrunk(image, width, height));
                let level_bytes = image_bytes((width, height));
                #[expect(
                    clippy::disallowed_methods,
                    reason = "per-slot mipmap byte total: a single image's mipmaps stay well below usize::MAX"
                )]
                let _ = slot.bytes.fetch_add(level_bytes, Ordering::Relaxed);
                pixmap
            })
            .clone();
        if newly_allocated {
            self.sync_charge_and_evict(key, slot);
        }
        Some(small)
    }

    /// Returns `true` if `data` and any mipmap level required by `target` are
    /// already cached (including negative-cached corrupt images), without
    /// triggering decoding.
    pub(crate) fn is_image_ready(&self, data: &ImageData, target: MipmapTarget) -> bool {
        if data.decoded.is_some() {
            return true;
        }
        let slot = {
            let tables = self.tables();
            let Some(entry) = tables.images.get(&(data.id, data.frame_index)) else {
                return false;
            };
            entry.slot.clone()
        };
        let Some(decoded) = slot.pixels.get() else {
            return false;
        };
        let Some(image) = decoded else {
            // Corrupt/unrecognized image already negative-cached; do not retry.
            return true;
        };
        let level = level_for_target((image.width(), image.height()), target);
        let Some(index) = level.checked_sub(1) else {
            return true;
        };
        let Some(made) = usize::try_from(index).ok().and_then(|i| slot.levels.get(i)) else {
            return true;
        };
        made.get().is_some()
    }

    /// Decodes `data` and computes any mipmap levels required by `targets`
    /// into this cache (`cc::SoftwareImageDecodeCache` worker entry point).
    pub(crate) fn predecode_image(&self, data: &ImageData, targets: &[MipmapTarget]) {
        let Some((slot, image)) = self.decoded(data) else {
            return;
        };
        let key = (data.id, data.frame_index);
        let size = (image.width(), image.height());
        for &target in targets {
            let level = level_for_target(size, target);
            if level > 0 {
                let _ = self.ensure_level(key, &slot, &image, level);
            }
        }
    }

    /// `data`'s pixels at `level`.
    fn image_at(&self, data: &ImageData, level: u32) -> Option<Arc<Pixmap>> {
        let (slot, image) = self.decoded(data)?;
        if level == 0 {
            return Some(image);
        }
        Some(
            self.ensure_level((data.id, data.frame_index), &slot, &image, level)
                .unwrap_or(image),
        )
    }

    fn image(&self, data: &ImageData) -> Option<Arc<Pixmap>> {
        self.decoded(data).map(|(_, image)| image)
    }

    /// Lets go of the pixels of `images`. An animation's decoder stays, for its
    /// next frame.
    pub(crate) fn let_go(&self, images: &[ImageKey]) {
        let mut gone = Vec::new();
        {
            let mut tables = self.tables();
            for key in images {
                if let Some(entry) = tables.images.remove(key) {
                    tables.image_bytes = tables.image_bytes.saturating_sub(entry.charged_bytes);
                    gone.push(entry.slot);
                }
            }
        }
        // Freed with no other thread waiting for the tables.
        drop(gone);
    }

    /// Removes cache entries whose image nobody has any more,
    /// pushing evicted handles into `evicted_*` so they drop outside `tables`.
    fn reap_dead(
        tables: &mut Tables,
        evicted_slots: &mut Vec<ImageSlot>,
        evicted_anims: &mut Vec<Arc<Mutex<AnimState>>>,
    ) {
        let dead_keys: Vec<ImageKey> = tables
            .images
            .iter()
            .filter_map(|(&k, entry)| entry.image.is_gone().then_some(k))
            .collect();
        for key in dead_keys {
            if let Some(entry) = tables.images.remove(&key) {
                tables.image_bytes = tables.image_bytes.saturating_sub(entry.charged_bytes);
                evicted_slots.push(entry.slot);
            }
        }
        let dead_anims: Vec<u64> = tables
            .animations
            .iter()
            .filter_map(|(&id, entry)| entry.image.is_gone().then_some(id))
            .collect();
        for id in dead_anims {
            if let Some(entry) = tables.animations.remove(&id) {
                evicted_anims.push(entry.state);
            }
        }
    }

    /// Charges any newly allocated pixels/mipmaps of `(key, slot)` against
    /// `Tables::image_bytes` and evicts least-recently-used entries outside
    /// `key` until within `self.max_image_bytes`. All evicted `Arc`s drop after
    /// releasing `tables`.
    fn sync_charge_and_evict(&self, key: ImageKey, slot: &ImageSlot) {
        let mut evicted_slots = Vec::new();
        let mut evicted_anims = Vec::new();
        {
            let mut tables = self.tables();
            let actual = slot.bytes.load(Ordering::Relaxed);
            if let Some(entry) = tables.images.get_mut(&key)
                && Arc::ptr_eq(&entry.slot, slot)
                && actual > entry.charged_bytes
            {
                let delta = actual.saturating_sub(entry.charged_bytes);
                entry.charged_bytes = actual;
                tables.image_bytes = tables.image_bytes.saturating_add(delta);
            }
            if tables.image_bytes > self.max_image_bytes {
                Self::reap_dead(&mut tables, &mut evicted_slots, &mut evicted_anims);
            }
            while tables.image_bytes > self.max_image_bytes {
                let victim_key = tables
                    .images
                    .iter()
                    .filter(|&(&k, entry)| k != key && entry.charged_bytes > 0)
                    .min_by_key(|(_, entry)| entry.slot.last_used.load(Ordering::Relaxed))
                    .map(|(&k, _)| k);
                let Some(victim_key) = victim_key else {
                    break;
                };
                if let Some(victim) = tables.images.remove(&victim_key) {
                    tables.image_bytes = tables.image_bytes.saturating_sub(victim.charged_bytes);
                    evicted_slots.push(victim.slot);
                    let victim_id = victim_key.0;
                    if !tables.images.keys().any(|&(id, _)| id == victim_id)
                        && let Some(anim) = tables.animations.remove(&victim_id)
                    {
                        evicted_anims.push(anim.state);
                    }
                }
            }
        }
        drop(evicted_slots);
        drop(evicted_anims);
    }

    /// Returns the per-image sequential animation decoder for `data`, keeping
    /// the number of parked decoders bounded and dropping evicted ones outside
    /// `tables`.
    fn anim_state(&self, data: &ImageData) -> Arc<Mutex<AnimState>> {
        let tick = self.next_tick();
        let mut evicted_slots = Vec::new();
        let mut evicted_anims = Vec::new();
        let state = {
            let mut tables = self.tables();
            if let Some(entry) = tables.animations.get_mut(&data.id) {
                entry.last_used = tick;
                entry.state.clone()
            } else {
                Self::reap_dead(&mut tables, &mut evicted_slots, &mut evicted_anims);
                while tables.animations.len() >= MAX_ACTIVE_ANIM_DECODERS {
                    let oldest = tables
                        .animations
                        .iter()
                        .min_by_key(|(_, entry)| entry.last_used)
                        .map(|(&id, _)| id);
                    let Some(oldest) = oldest else {
                        break;
                    };
                    if let Some(entry) = tables.animations.remove(&oldest) {
                        evicted_anims.push(entry.state);
                    }
                }
                let state = Arc::new(Mutex::new(AnimState::default()));
                tables.animations.insert(
                    data.id,
                    AnimEntry {
                        image: data.downgrade(),
                        state: state.clone(),
                        last_used: tick,
                    },
                );
                state
            }
        };
        drop(evicted_slots);
        drop(evicted_anims);
        state
    }

    fn decoded(&self, data: &ImageData) -> Option<(ImageSlot, Arc<Pixmap>)> {
        if !data.wait_ready() {
            return None;
        }
        let key = (data.id, data.frame_index);
        let mut evicted_slots = Vec::new();
        let mut evicted_anims = Vec::new();
        let slot = {
            let mut tables = self.tables();
            match tables.images.get(&key) {
                Some(entry) => entry.slot.clone(),
                None => {
                    Self::reap_dead(&mut tables, &mut evicted_slots, &mut evicted_anims);
                    let slot = ImageSlot::default();
                    tables.images.insert(
                        key,
                        CacheEntry {
                            image: data.downgrade(),
                            slot: slot.clone(),
                            charged_bytes: 0,
                        },
                    );
                    slot
                }
            }
        };
        drop(evicted_slots);
        drop(evicted_anims);

        let _ = self.touch(&slot);
        let mut newly_allocated = false;
        let image = slot
            .pixels
            .get_or_init(|| {
                newly_allocated = true;
                let (size, pixels) = match data.decoded {
                    Some(size) => (size, data.pixels()?.into_owned()),
                    None => {
                        #[cfg(test)]
                        #[expect(
                            clippy::disallowed_methods,
                            reason = "a count a test reads: it never gets near wrapping"
                        )]
                        let _ = self.decodes.fetch_add(1, Ordering::Relaxed);
                        let is_animated = data.frame_index > 0
                            || crate::animation::image_animation_info(data.as_bytes()).is_some();
                        let decoded = if is_animated {
                            let anim = self.anim_state(data);
                            let mut guard =
                                anim.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                            guard.decode_frame_premultiplied(data.file()?, data.frame_index)?
                        } else {
                            crate::image_decode::decode(data.as_bytes())?
                        };
                        (decoded.size, decoded.pixels)
                    }
                };
                let width = u16::try_from(size.width).ok()?;
                let height = u16::try_from(size.height).ok()?;
                let pixmap = Arc::new(premultiplied_pixmap(pixels, width, height));
                let pixmap_bytes = image_bytes((width, height));
                #[expect(
                    clippy::disallowed_methods,
                    reason = "per-slot byte total initialized once: stays well below usize::MAX"
                )]
                let _ = slot.bytes.fetch_add(pixmap_bytes, Ordering::Relaxed);
                Some(pixmap)
            })
            .clone();
        if newly_allocated {
            self.sync_charge_and_evict(key, &slot);
        }
        Some((slot, image?))
    }
}

/// Premultiplied RGBA8 `pixels` as a pixmap.
fn premultiplied_pixmap(pixels: Vec<u8>, width: u16, height: u16) -> Pixmap {
    Pixmap::from_parts(
        pixels,
        width,
        height,
        PixelMetadata {
            may_have_transparency: true,
            alpha_type: ImageAlphaType::AlphaPremultiplied,
        },
    )
}

thread_local! {
    /// This raster thread's context, kept from tile to tile for its
    /// allocations.
    static CONTEXT: RefCell<Option<(RenderContext, Resources)>> = const { RefCell::new(None) };
    /// How many times this thread left each thing out.
    static SKIPPED: RefCell<HashMap<&'static str, usize>> = RefCell::new(HashMap::new());
}

/// Something that isn't drawn (a layer too large to draw off to the side,
/// a glyph Vello can't draw): counted, and logged when the count doubles,
/// so that a page that keeps asking for it doesn't fill the log.
fn skipped(what: &'static str) {
    SKIPPED.with_borrow_mut(|counts| {
        let count = counts.entry(what).or_insert(0);
        *count = count.saturating_add(1);
        if count.is_power_of_two() {
            tracing::warn!(what, count = *count, "raster: not drawn");
        }
    });
}

/// Maximum recursion depth for nested `DrawRecord` / `DrawClipped` /
/// `ShaderImage::Record` scans in [`collect_uncached_images`].
const MAX_COLLECT_DEPTH: usize = 32;

/// Whether `image` is worth decoding ahead, and isn't yet for `target`, nor
/// is that on the GPU.
fn is_uncached(
    image: &ImageData,
    target: MipmapTarget,
    cache: &VelloCache,
    on_gpu: Option<&GpuImages>,
) -> bool {
    should_decode_async(image)
        && !cache.is_image_ready(image, target)
        && !on_gpu.is_some_and(|images| images.has(image, target))
}

struct ImageCollector<'a> {
    cache: &'a VelloCache,
    on_gpu: Option<&'a GpuImages>,
    frame_overrides: Option<&'a [(u64, u32)]>,
    base: Affine,
    transform: Affine,
    saves: Vec<Affine>,
    scanned_ops: usize,
    requests: Vec<ImageDecodeRequest>,
    index_by_key: HashMap<(u64, u32), usize>,
}

impl<'a> ImageCollector<'a> {
    fn new(
        cache: &'a VelloCache,
        on_gpu: Option<&'a GpuImages>,
        base: Affine,
        frame_overrides: Option<&'a [(u64, u32)]>,
    ) -> Self {
        Self {
            cache,
            on_gpu,
            frame_overrides,
            base,
            transform: base,
            saves: vec![base],
            scanned_ops: 0,
            requests: Vec::new(),
            index_by_key: HashMap::new(),
        }
    }

    fn record_if_uncached(&mut self, image: &ImageData, target: MipmapTarget) {
        if let Some(overrides) = self.frame_overrides {
            let Some(&(_, next_frame)) = overrides.iter().find(|(id, _)| *id == image.id) else {
                return;
            };
            if image.decoded.is_some() {
                return;
            }
            let next = image.with_frame_index(next_frame);
            if is_uncached(&next, target, self.cache, self.on_gpu) {
                push_decode_request(&mut self.requests, &mut self.index_by_key, &next, target);
            }
            return;
        }
        if is_uncached(image, target, self.cache, self.on_gpu) {
            push_decode_request(&mut self.requests, &mut self.index_by_key, image, target);
        }
    }

    fn inspect_flags(&mut self, flags: &PaintFlags, depth: usize) {
        let Some(PaintShader::Tiled(tiled)) = flags.shader.as_deref() else {
            return;
        };
        let local = affine(&tiled.transform);
        match &tiled.image {
            ShaderImage::Image(data) => {
                let target =
                    tiled_image_mipmap_target(self.transform, local, tiled.tile, tiled.filter);
                self.record_if_uncached(data, target);
            }
            ShaderImage::Record { record, size } => {
                if depth >= MAX_COLLECT_DEPTH || size.width <= 0.0 || size.height <= 0.0 {
                    return;
                }
                let saved_transform = self.transform;
                let saved_base = self.base;
                let saved_len = self.saves.len();
                self.transform = self.transform
                    * local
                    * Affine::translate((f64::from(tiled.tile.x), f64::from(tiled.tile.y)))
                    * Affine::scale_non_uniform(
                        f64::from(tiled.tile.width) / f64::from(size.width),
                        f64::from(tiled.tile.height) / f64::from(size.height),
                    );
                self.base = self.transform;
                self.saves.push(self.transform);
                self.scan_slice(record.ops(), depth.saturating_add(1));
                self.saves.truncate(saved_len);
                self.base = saved_base;
                self.transform = saved_transform;
            }
            ShaderImage::Gradient(_) => {}
        }
    }

    fn scan_op(&mut self, op: &PaintOp, depth: usize) {
        if self.scanned_ops >= MAX_COLLECT_SCAN_OPS || self.requests.len() >= MAX_COLLECTED_IMAGES {
            return;
        }
        self.scanned_ops = self.scanned_ops.saturating_add(1);
        match op {
            PaintOp::Save | PaintOp::SaveLayer { .. } | PaintOp::SaveLayerAlpha { .. } => {
                self.saves.push(self.transform);
            }
            PaintOp::Restore => {
                if self.saves.len() > 1
                    && let Some(prev) = self.saves.pop()
                {
                    self.transform = prev;
                }
            }
            PaintOp::Translate { dx, dy } => {
                self.transform *= Affine::translate((f64::from(*dx), f64::from(*dy)));
            }
            PaintOp::Concat { transform } => {
                self.transform *= affine(transform);
            }
            PaintOp::SetMatrix { transform } => {
                self.transform = self.base * affine(transform);
            }
            PaintOp::DrawImage {
                image,
                src,
                dst,
                filter,
                ..
            } => {
                let target = draw_image_mipmap_target(self.transform, *src, *dst, *filter);
                self.record_if_uncached(image, target);
            }
            PaintOp::DrawRect { flags, .. }
            | PaintOp::DrawRRect { flags, .. }
            | PaintOp::DrawDRRect { flags, .. }
            | PaintOp::DrawLine { flags, .. }
            | PaintOp::DrawShadow { flags, .. }
            | PaintOp::DrawPath { flags, .. }
            | PaintOp::DrawGlyphs { flags, .. } => {
                self.inspect_flags(flags, depth);
            }
            PaintOp::DrawClipped { op, .. } => {
                if depth < MAX_COLLECT_DEPTH {
                    self.scan_op(op, depth.saturating_add(1));
                }
            }
            PaintOp::DrawRecord { record, size, dst } => {
                if depth >= MAX_COLLECT_DEPTH || size.width <= 0.0 || size.height <= 0.0 {
                    return;
                }
                let saved_transform = self.transform;
                let saved_base = self.base;
                let saved_len = self.saves.len();
                self.transform = self.transform
                    * Affine::translate((f64::from(dst.x), f64::from(dst.y)))
                    * Affine::scale_non_uniform(
                        f64::from(dst.width) / f64::from(size.width),
                        f64::from(dst.height) / f64::from(size.height),
                    );
                self.base = self.transform;
                self.saves.push(self.transform);
                self.scan_slice(record.ops(), depth.saturating_add(1));
                self.saves.truncate(saved_len);
                self.base = saved_base;
                self.transform = saved_transform;
            }
            PaintOp::ClipRect { .. }
            | PaintOp::ClipRRect { .. }
            | PaintOp::ClipPath { .. }
            | PaintOp::ClipPaths { .. }
            | PaintOp::DrawColor { .. }
            | PaintOp::ClearRect { .. }
            | PaintOp::WritePixels { .. } => {}
        }
    }

    fn scan_slice(&mut self, ops: &[PaintOp], depth: usize) {
        for op in ops {
            if self.scanned_ops >= MAX_COLLECT_SCAN_OPS
                || self.requests.len() >= MAX_COLLECTED_IMAGES
            {
                break;
            }
            self.scan_op(op, depth);
        }
    }
}

/// Scans `ops` of `list` under `params` and returns deduplicated async-eligible
/// images not yet ready in `cache`.
pub(crate) fn collect_uncached_images(
    list: &DisplayItemList,
    ops: &[usize],
    params: &PlaybackParams,
    cache: &VelloCache,
    on_gpu: Option<&GpuImages>,
) -> Vec<ImageDecodeRequest> {
    collect_uncached_images_impl(list, ops, params, cache, on_gpu, None)
}

/// Scans `ops` of `list` under `params` for images matching `frame_overrides`
/// (`(image_id, next_frame_index)`), returning deduplicated uncached
/// [`ImageDecodeRequest`]s targeting the exact mipmap scales used in `list`.
pub(crate) fn collect_uncached_images_for_frames(
    list: &DisplayItemList,
    ops: &[usize],
    params: &PlaybackParams,
    cache: &VelloCache,
    on_gpu: Option<&GpuImages>,
    frame_overrides: &[(u64, u32)],
) -> Vec<ImageDecodeRequest> {
    if frame_overrides.is_empty() {
        return Vec::new();
    }
    collect_uncached_images_impl(list, ops, params, cache, on_gpu, Some(frame_overrides))
}

fn collect_uncached_images_impl(
    list: &DisplayItemList,
    ops: &[usize],
    params: &PlaybackParams,
    cache: &VelloCache,
    on_gpu: Option<&GpuImages>,
    frame_overrides: Option<&[(u64, u32)]>,
) -> Vec<ImageDecodeRequest> {
    if ops.is_empty() {
        return Vec::new();
    }
    let scale = params.contents_scale;
    let base = Affine::translate((
        -f64::from(params.content_rect.x),
        -f64::from(params.content_rect.y),
    )) * Affine::scale_non_uniform(f64::from(scale.x), f64::from(scale.y));
    let mut collector = ImageCollector::new(cache, on_gpu, base, frame_overrides);
    let all = list.ops();
    for &op_idx in ops {
        if collector.scanned_ops >= MAX_COLLECT_SCAN_OPS
            || collector.requests.len() >= MAX_COLLECTED_IMAGES
        {
            break;
        }
        if let Some(op) = all.get(op_idx) {
            collector.scan_op(op, 0);
        }
    }
    collector.requests
}

/// Plays `ops` of `list` back into `pixels` (`size`, RGBA8 premultiplied),
/// cleared first, as `params` says. Returns whether only a CPU draws it and
/// any uncached async-eligible images skipped under `options`.
pub(crate) fn playback(
    list: &DisplayItemList,
    ops: &[usize],
    params: &PlaybackParams,
    cache: &VelloCache,
    size: Size,
    pixels: &mut [u8],
    options: PlaybackOptions,
) -> (bool, Vec<ImageDecodeRequest>) {
    // A context's side is a `u16`.
    let (Ok(width), Ok(height)) = (u16::try_from(size.width), u16::try_from(size.height)) else {
        skipped("pixels with a side over 65535");
        return (false, Vec::new());
    };
    CONTEXT.with_borrow_mut(|slot| {
        let (context, resources) =
            slot.get_or_insert_with(|| (RenderContext::new(width, height), Resources::new()));
        context.reset_with(ResetOptions {
            size: Some((width, height)),
            shrink: false,
        });
        let (cpu_only, skipped_images) =
            build_scene(context, resources, list, ops, params, cache, options);
        let Some(target) = PixmapMut::new(width, height, pixels) else {
            return (cpu_only, skipped_images);
        };
        let _render = trace_event::trace_event!("raster::render");
        context.flush();
        context.render_with(
            target,
            resources,
            settings(TargetInit::Clear(color(params.clear_color))),
        );
        (cpu_only, skipped_images)
    })
}

/// Plays `ops` of `list` on `context` (empty, of the size `params` say):
/// the half of a playback that finds the shapes (paths flattened into
/// strips of coverage), whoever fills them. Returns as [`playback`].
pub(crate) fn build_scene<C: Context>(
    context: &mut C,
    resources: &mut C::Resources,
    list: &DisplayItemList,
    ops: &[usize],
    params: &PlaybackParams,
    cache: &VelloCache,
    options: PlaybackOptions,
) -> (bool, Vec<ImageDecodeRequest>) {
    let _scene = trace_event::trace_event!("raster::scene");
    let scale = params.contents_scale;
    let base = Affine::translate((
        -f64::from(params.content_rect.x),
        -f64::from(params.content_rect.y),
    )) * Affine::scale_non_uniform(f64::from(scale.x), f64::from(scale.y));
    let mut player = Player::new(context, resources, cache, base);
    player.skip_uncached_images = options.skip_uncached_images;
    let all = list.ops();
    player.play(ops.iter().map(|&op| &all[op]));
    player.finish();
    (player.cpu_only, player.skipped_images)
}

/// Plays `list` back onto a canvas's `pixels` (`size`), over what they
/// have.
pub(crate) fn draw_into(list: &DisplayItemList, cache: &VelloCache, size: Size, pixels: &mut [u8]) {
    // A context's side is a `u16`.
    let (Ok(width), Ok(height)) = (u16::try_from(size.width), u16::try_from(size.height)) else {
        skipped("pixels with a side over 65535");
        return;
    };
    CONTEXT.with_borrow_mut(|slot| {
        let (context, resources) =
            slot.get_or_insert_with(|| (RenderContext::new(width, height), Resources::new()));
        context.reset_with(ResetOptions {
            size: Some((width, height)),
            shrink: false,
        });
        let mut canvas = Canvas {
            player: Player::new(context, resources, cache, Affine::IDENTITY),
            pixels,
        };
        canvas.seed();
        for op in list.ops() {
            canvas.draw(op);
        }
        canvas.player.finish();
        canvas.render();
    });
}

/// Drops this thread's context: the next playback makes one.
pub(crate) fn forget_context() {
    CONTEXT.set(None);
}

/// Whether this thread has a context kept.
#[cfg(test)]
pub(crate) fn has_context() -> bool {
    CONTEXT.with_borrow(Option::is_some)
}

/// How a context is rendered: over `target_init`, with Vello's u8
/// pipeline (its f32 one made five of WPT's reftests pass that are off by
/// a level in a gradient or a blur, and took 1.3 to 2 times as long).
pub(crate) fn settings(target_init: TargetInit) -> RasterizerSettings {
    RasterizerSettings {
        target_init,
        ..RasterizerSettings::default()
    }
}

/// What a `Save` remembers, and what was pushed on the context since: a
/// `Restore` pops those, last first.
struct Save {
    transform: Affine,
    visible: Rect,
    pushed: Vec<Pushed>,
}

enum Pushed {
    /// A clip wholly outside the context: not pushed on it, and nothing
    /// is drawn until it is popped.
    Hidden,
    /// A clip, with what it takes to push it again (a canvas's context is
    /// rendered and reset where pixels are written into it).
    Clip {
        path: BezPath,
        transform: Affine,
        fill: Fill,
        anti_alias: bool,
    },
    Layer,
    /// What was drawn stays only where one of the paths is, as they were in
    /// the space that `transform` is.
    ClippedToPaths {
        paths: Vec<gfx::Path>,
        transform: Affine,
        anti_alias: bool,
    },
}

/// What an op's flags draw with, as Vello takes it.
struct Ink {
    paint: Paint,
    stroke: Stroke,
    /// The coverage from which a pixel is drawn, where edges aren't smoothed.
    threshold: Option<u8>,
    /// What a pattern that doesn't repeat is cut to, in the current space.
    decal: Option<BezPath>,
}

impl Ink {
    fn new(paint: Paint) -> Self {
        Self {
            paint,
            stroke: Stroke::default(),
            threshold: None,
            decal: None,
        }
    }
}

/// The coverage from which a pixel is drawn with `anti_alias`, as Vello
/// takes it.
fn threshold(anti_alias: bool) -> Option<u8> {
    (!anti_alias).then_some(128)
}

struct Player<'a, C: Context = RenderContext> {
    context: &'a mut C,
    resources: &'a mut C::Resources,
    cache: &'a VelloCache,
    /// What `SetMatrix` is relative to.
    base: Affine,
    /// The current matrix: Vello's layers and clips don't keep it.
    transform: Affine,
    /// What is seen of what is drawn, in whole pixels: the context, and in
    /// a layer with a filter what the filter takes in from past its edges.
    visible: Rect,
    saves: Vec<Save>,
    /// How many clips in force are wholly outside the context: while any
    /// is, nothing is drawn.
    hidden: usize,
    /// What was drawn so far that only a CPU draws.
    cpu_only: bool,
    /// When `true`, skip drawing uncached async-eligible images and record them
    /// in `skipped_images` (`CheckerImaging`).
    skip_uncached_images: bool,
    skipped_images: Vec<ImageDecodeRequest>,
    skipped_index: HashMap<(u64, u32), usize>,
}

pub(crate) fn color(c: Color) -> peniko::Color {
    peniko::Color::from_rgba8(c.r, c.g, c.b, c.a)
}

fn point(p: PointF) -> Point {
    Point::new(f64::from(p.x), f64::from(p.y))
}

fn rect(r: RectF) -> Rect {
    Rect::new(
        f64::from(r.x),
        f64::from(r.y),
        f64::from(r.x) + f64::from(r.width),
        f64::from(r.y) + f64::from(r.height),
    )
}

fn affine(t: &gfx::Affine) -> Affine {
    Affine::new(t.0.map(f64::from))
}

/// How much `transform` enlarges lengths along x and along y.
fn axis_scales(transform: Affine) -> (f64, f64) {
    let [a, b, c, d, ..] = transform.as_coeffs();
    ((a * a + b * b).sqrt(), (c * c + d * d).sqrt())
}

/// How much `transform` enlarges lengths, along the axis it enlarges most.
fn scale_of(transform: Affine) -> f64 {
    let [a, b, c, d, ..] = transform.as_coeffs();
    (a * a + b * b).sqrt().max((c * c + d * d).sqrt())
}

/// What of `tiled` is seen if it draws nothing past its tile on an axis it
/// doesn't repeat on, in the space it is in.
fn decal(tiled: &TiledShader) -> Option<BezPath> {
    if !tiled.decal || (tiled.repeat_x && tiled.repeat_y) {
        return None;
    }
    const FAR: f64 = 1e7;
    let t = rect(tiled.tile);
    let seen = Rect::new(
        if tiled.repeat_x { -FAR } else { t.x0 },
        if tiled.repeat_y { -FAR } else { t.y0 },
        if tiled.repeat_x { FAR } else { t.x1 },
        if tiled.repeat_y { FAR } else { t.y1 },
    );
    Some(affine(&tiled.transform) * seen.to_path(0.1))
}

fn polygon_path(polygon: &[PointF]) -> BezPath {
    let mut path = BezPath::new();
    if let Some(first) = polygon.first() {
        path.move_to(point(*first));
        for p in &polygon[1..] {
            path.line_to(point(*p));
        }
        path.close_path();
    }
    path
}

/// A rounded rect's outline added to `path`: the one `gfx::Path` makes
/// (Skia's, each corner a conic), so that a rounded clip, a rounded fill
/// and a path of the same shape have the same edge.
fn rrect_path(rrect: &RRectF, path: &mut BezPath) {
    let mut outline = gfx::Path::new();
    outline.add_round_rect(rrect.rect, rrect.radii, true);
    path.extend(bez_path(&outline));
}

fn rrect(rrect: &RRectF) -> BezPath {
    let mut path = BezPath::new();
    rrect_path(rrect, &mut path);
    path
}

/// A `gfx::Path` as kurbo's: a segment after a close (or first) starts
/// where the last subpath did, as Skia has it; a conic is cut in sixteen
/// and each part drawn as a quadratic (four left an arc scaled up a
/// hundred times off by most of a pixel).
fn bez_path(path: &gfx::Path) -> BezPath {
    let mut out = BezPath::new();
    let mut start = Point::ZERO;
    let mut current = Point::ZERO;
    let mut open = false;
    for element in path.elements() {
        if !matches!(element, PathElement::MoveTo(_) | PathElement::Close) && !open {
            out.move_to(start);
            current = start;
            open = true;
        }
        match *element {
            PathElement::MoveTo(p) => {
                start = point(p);
                current = start;
                out.move_to(start);
                open = true;
            }
            PathElement::LineTo(p) => {
                current = point(p);
                out.line_to(current);
            }
            PathElement::QuadTo(c, p) => {
                current = point(p);
                out.quad_to(point(c), current);
            }
            PathElement::CubicTo(c1, c2, p) => {
                current = point(p);
                out.curve_to(point(c1), point(c2), current);
            }
            PathElement::ConicTo(c, p, weight) => {
                conic(&mut out, current, point(c), point(p), f64::from(weight), 4);
                current = point(p);
            }
            PathElement::Close => {
                if open {
                    out.close_path();
                }
                current = start;
                open = false;
            }
        }
    }
    out
}

/// A conic from `p0` by `p1` to `p2` of `weight`, halved `depth` times.
fn conic(out: &mut BezPath, p0: Point, p1: Point, p2: Point, weight: f64, depth: u32) {
    if depth == 0 || !weight.is_finite() || weight <= 0.0 {
        out.quad_to(p1, p2);
        return;
    }
    let scale = 1.0 / (1.0 + weight);
    let weighted = p1.to_vec2() * weight;
    let left = ((p0.to_vec2() + weighted) * scale).to_point();
    let right = ((weighted + p2.to_vec2()) * scale).to_point();
    let middle = ((p0.to_vec2() + weighted * 2.0 + p2.to_vec2()) * (scale * 0.5)).to_point();
    let half_weight = ((1.0 + weight) * 0.5).sqrt();
    conic(out, p0, left, middle, half_weight, depth.saturating_sub(1));
    conic(out, middle, right, p2, half_weight, depth.saturating_sub(1));
}

fn fill_rule(path: &gfx::Path) -> Fill {
    match path.fill_rule() {
        FillRule::NonZero => Fill::NonZero,
        FillRule::EvenOdd => Fill::EvenOdd,
    }
}

fn blend_mode(mode: BlendMode) -> peniko::BlendMode {
    let compose = |compose| peniko::BlendMode::new(Mix::Normal, compose);
    let mix = |mix| peniko::BlendMode::new(mix, Compose::SrcOver);
    match mode {
        BlendMode::Clear => compose(Compose::Clear),
        BlendMode::Src => compose(Compose::Copy),
        BlendMode::SrcOver => compose(Compose::SrcOver),
        BlendMode::DstOver => compose(Compose::DestOver),
        BlendMode::SrcIn => compose(Compose::SrcIn),
        BlendMode::DstIn => compose(Compose::DestIn),
        BlendMode::SrcOut => compose(Compose::SrcOut),
        BlendMode::DstOut => compose(Compose::DestOut),
        BlendMode::SrcATop => compose(Compose::SrcAtop),
        BlendMode::DstATop => compose(Compose::DestAtop),
        BlendMode::Xor => compose(Compose::Xor),
        BlendMode::Plus => compose(Compose::Plus),
        BlendMode::Multiply => mix(Mix::Multiply),
        BlendMode::Screen => mix(Mix::Screen),
        BlendMode::Overlay => mix(Mix::Overlay),
        BlendMode::Darken => mix(Mix::Darken),
        BlendMode::Lighten => mix(Mix::Lighten),
        BlendMode::ColorDodge => mix(Mix::ColorDodge),
        BlendMode::ColorBurn => mix(Mix::ColorBurn),
        BlendMode::HardLight => mix(Mix::HardLight),
        BlendMode::SoftLight => mix(Mix::SoftLight),
        BlendMode::Difference => mix(Mix::Difference),
        BlendMode::Exclusion => mix(Mix::Exclusion),
        BlendMode::Hue => mix(Mix::Hue),
        BlendMode::Saturation => mix(Mix::Saturation),
        BlendMode::Color => mix(Mix::Color),
        BlendMode::Luminosity => mix(Mix::Luminosity),
    }
}

fn gradient(shader: &GradientShader) -> Gradient {
    // vello: pads past a hard stop at the end with the color before it.
    // A hard stop at the very end (the last two stops both at offset 1, of
    // two colors: `blue 0% 50px, green 50px`; one before the end Vello
    // has right): past the end Vello pads with the color it has at offset
    // 1, which is the first of the two, where Skia pads with the last
    // (and CSS means the last). So the gradient is made twice as
    // long and its offsets halved: the hard stop is then in the middle,
    // and the last color from there on. (Not one that repeats, whose
    // period that would change; not a sweep, which ends where it began.)
    let last_two = shader.stops.last_chunk::<2>();
    let stretch = shader.tile_mode == TileMode::Clamp
        && !matches!(shader.kind, GradientShaderKind::Sweep { .. })
        && last_two
            .is_some_and(|[a, b]| a.offset == b.offset && b.offset >= 1.0 && a.color != b.color);
    let twice = |from: PointF, to: PointF| {
        let (from, to) = (point(from), point(to));
        if stretch {
            from + (to - from) * 2.0
        } else {
            to
        }
    };
    let mut gradient = match shader.kind {
        GradientShaderKind::Linear { start, end } => {
            Gradient::new_linear(point(start), twice(start, end))
        }
        GradientShaderKind::TwoPointConical {
            start,
            start_radius,
            end,
            end_radius,
        } => Gradient::new_two_point_radial(
            point(start),
            start_radius,
            twice(start, end),
            if stretch {
                start_radius + (end_radius - start_radius) * 2.0
            } else {
                end_radius
            },
        ),
        GradientShaderKind::Sweep {
            center,
            start_angle,
            end_angle,
        } => Gradient::new_sweep(
            point(center),
            start_angle.to_radians(),
            end_angle.to_radians(),
        ),
    };
    gradient.extend = match shader.tile_mode {
        TileMode::Clamp => Extend::Pad,
        TileMode::Repeat => Extend::Repeat,
        TileMode::Mirror => Extend::Reflect,
    };
    gradient.interpolation_alpha_space = match shader.interpolation {
        ColorInterpolation::Premultiplied => InterpolationAlphaSpace::Premultiplied,
        ColorInterpolation::Unpremultiplied => InterpolationAlphaSpace::Unpremultiplied,
    };
    let mut stops: Vec<peniko::ColorStop> = shader
        .stops
        .iter()
        .map(|stop| {
            let offset = if stretch {
                stop.offset * 0.5
            } else {
                stop.offset
            };
            peniko::ColorStop::from((offset, color(stop.color)))
        })
        .collect();
    if let (true, Some(last)) = (stretch, shader.stops.last()) {
        stops.push(peniko::ColorStop::from((1.0, color(last.color))));
    }
    gradient.with_stops(&stops[..])
}

fn quality(filter: FilterQuality) -> ImageQuality {
    match filter {
        FilterQuality::None => ImageQuality::Low,
        // `Medium` is drawn from a smaller level of the image
        // (`draw_image_mipmap_target`), and so is `High` made smaller.
        FilterQuality::Low | FilterQuality::Medium => ImageQuality::Medium,
        FilterQuality::High => ImageQuality::High,
    }
}

/// What an image is drawn from: one of its levels, here or on the GPU.
enum Level {
    Here(Arc<Pixmap>),
    OnGpu(TextureId, (u16, u16)),
}

impl Level {
    fn size(&self) -> (u16, u16) {
        match self {
            Self::Here(pixmap) => (pixmap.width(), pixmap.height()),
            Self::OnGpu(_, size) => *size,
        }
    }

    fn whole(self) -> ImageSource {
        match self {
            Self::Here(pixmap) => ImageSource::Pixmap(pixmap),
            Self::OnGpu(id, _) => ImageSource::external_texture(id, TextureRegion::Full, true),
        }
    }

    /// Those of its pixels that `src` covers (whole ones) as an image of
    /// their own, and `src` in it; `None` if it covers none.
    fn part(self, src: RectF) -> Option<(ImageSource, RectF)> {
        let (width, height) = self.size();
        let part = RectU16::new(
            clamp_floor::<u16>(src.x).min(width),
            clamp_floor::<u16>(src.y).min(height),
            clamp_ceil::<u16>(src.x + src.width).min(width),
            clamp_ceil::<u16>(src.y + src.height).min(height),
        );
        if part.is_empty() {
            return None;
        }
        if part == RectU16::new(0, 0, width, height) {
            return Some((self.whole(), src));
        }
        let within = RectF::new(
            src.x - f32::from(part.x0),
            src.y - f32::from(part.y0),
            src.width,
            src.height,
        );
        let source = match self {
            Self::Here(pixmap) => ImageSource::Pixmap(Arc::new(cut_out(&pixmap, part))),
            Self::OnGpu(id, _) => {
                ImageSource::external_texture(id, TextureRegion::Rect(part), true)
            }
        };
        Some((source, within))
    }
}

/// `part` of `pixmap`, which it is within.
fn cut_out(pixmap: &Pixmap, part: RectU16) -> Pixmap {
    let bytes = |pixels: u16| usize::from(pixels) * 4;
    let (left, right) = (bytes(part.x0), bytes(part.x1));
    let rows = pixmap
        .data_as_u8_slice()
        .chunks_exact(bytes(pixmap.width()))
        .take(part.y1.into())
        .skip(part.y0.into());
    let mut out = Vec::with_capacity(image_bytes((part.width(), part.height())));
    for row in rows {
        out.extend_from_slice(&row[left..right]);
    }
    premultiplied_pixmap(out, part.width(), part.height())
}

/// `pixmap` as a paint, each pixel where it is (not smoothed, not repeated).
fn pixmap_paint(pixmap: Pixmap) -> Image {
    paint_in_place(ImageSource::Pixmap(Arc::new(pixmap)))
}

/// So is the texture `id`.
pub(crate) fn texture_paint(id: TextureId) -> Paint {
    paint_in_place(ImageSource::external_texture(id, TextureRegion::Full, true)).into()
}

fn paint_in_place(image: ImageSource) -> Image {
    Image {
        image,
        sampler: ImageSampler {
            x_extend: Extend::Pad,
            y_extend: Extend::Pad,
            quality: ImageQuality::Low,
            alpha: 1.0,
        },
    }
}

/// How far past the context's edges, in its pixels, filters take in what
/// is drawn. A layer's pixmap may be larger than the context by this on
/// every side, and a page asks for any blur, shadow's offset and number of
/// them one in another. The largest blur fits.
const MOST_REACH: f64 = 2048.0;

/// `filter`, which is in a space `to_device` maps to the context's, as
/// Vello takes it, in the context's; `None` if it changes nothing. It
/// reaches no farther than `left`: a blur is made smaller, a shadow from
/// farther away left out.
fn vello_filter(filter: &ImageFilter, to_device: Affine, left: f64) -> Option<Filter> {
    fn add(graph: &mut FilterGraph, filter: &ImageFilter, to_device: Affine, left: &mut f64) {
        let blur = |sigma: f32, left: &mut f64| {
            let sigma = (f64::from(sigma) * scale_of(to_device))
                .min(f64::from(MAX_BLUR_SIGMA))
                .clamp(0.0, *left / 3.0);
            *left -= sigma * 3.0;
            f32_from_f64(sigma)
        };
        let primitive = match filter {
            ImageFilter::ColorMatrix(matrix) => FilterPrimitive::ColorMatrix { matrix: *matrix },
            ImageFilter::Chain(filters) => {
                for filter in filters.iter() {
                    add(graph, filter, to_device, left);
                }
                return;
            }
            ImageFilter::Blur { sigma } => {
                let sigma = blur(*sigma, left);
                if sigma == 0.0 {
                    return;
                }
                FilterPrimitive::gaussian_blur(sigma, EdgeMode::None)
            }
            ImageFilter::DropShadow {
                offset,
                sigma,
                color: c,
                shadow_only,
            } => {
                // The offset is a vector: turned and scaled, not moved.
                let [a, b, c2, d, ..] = to_device.as_coeffs();
                let (x, y) = (f64::from(offset.0), f64::from(offset.1));
                let (dx, dy) = (a * x + c2 * y, b * x + d * y);
                let std_deviation = blur(*sigma, left);
                let (color, edge_mode) = (color(*c), EdgeMode::None);
                let away = dx.abs().max(dy.abs());
                if away > *left {
                    if !shadow_only {
                        return;
                    }
                    // Nothing but the shadow is drawn, and it isn't.
                    FilterPrimitive::ColorMatrix { matrix: [0.0; 20] }
                } else {
                    *left -= away;
                    let (dx, dy) = (f32_from_f64(dx), f32_from_f64(dy));
                    if *shadow_only {
                        FilterPrimitive::DropShadowOnly {
                            dx,
                            dy,
                            std_deviation,
                            color,
                            edge_mode,
                        }
                    } else {
                        FilterPrimitive::DropShadow {
                            dx,
                            dy,
                            std_deviation,
                            color,
                            edge_mode,
                        }
                    }
                }
            }
        };
        graph.add(primitive, None);
    }
    let mut graph = FilterGraph::new();
    add(&mut graph, filter, to_device, &mut left.max(0.0));
    (!graph.primitives().is_empty()).then(|| Filter {
        graph: Arc::new(graph),
    })
}

/// The flags an op is drawn with, if it has any to blur it by.
fn flags_mut(op: &mut PaintOp) -> Option<&mut PaintFlags> {
    match op {
        PaintOp::DrawRect { flags, .. }
        | PaintOp::DrawRRect { flags, .. }
        | PaintOp::DrawDRRect { flags, .. }
        | PaintOp::DrawLine { flags, .. }
        | PaintOp::DrawPath { flags, .. }
        | PaintOp::DrawGlyphs { flags, .. } => Some(flags),
        PaintOp::DrawImage { flags, .. } => flags.as_mut(),
        _ => None,
    }
}

/// Whether `op` draws nothing itself: those after it draw by it.
fn is_state(op: &PaintOp) -> bool {
    matches!(
        op,
        PaintOp::Save
            | PaintOp::Restore
            | PaintOp::Translate { .. }
            | PaintOp::Concat { .. }
            | PaintOp::SetMatrix { .. }
            | PaintOp::ClipRect { .. }
            | PaintOp::ClipRRect { .. }
            | PaintOp::ClipPath { .. }
            | PaintOp::ClipPaths { .. }
            | PaintOp::SaveLayer { .. }
            | PaintOp::SaveLayerAlpha { .. }
    )
}

/// The flags an op is drawn with, if it has any to blur it by.
fn flags(op: &PaintOp) -> Option<&PaintFlags> {
    match op {
        PaintOp::DrawRect { flags, .. }
        | PaintOp::DrawRRect { flags, .. }
        | PaintOp::DrawDRRect { flags, .. }
        | PaintOp::DrawLine { flags, .. }
        | PaintOp::DrawPath { flags, .. }
        | PaintOp::DrawGlyphs { flags, .. } => Some(flags),
        PaintOp::DrawImage { flags, .. } => flags.as_ref(),
        _ => None,
    }
}

/// The blur an op's flags ask for (a mask blur), if any.
fn mask_blur(op: &PaintOp) -> Option<f32> {
    let blur = flags(op)?.blur;
    (blur > 0.0).then_some(blur)
}

/// Whether `op` draws with a blend mode that takes away what is there
/// where it draws nothing itself.
///
/// vello: none of these on a GPU's draw, only on a layer. Pages have them
/// on layers alone; a canvas has them on any op ([`gpu_canvas`]).
fn draws_destructively(op: &PaintOp) -> bool {
    let mode = match op {
        PaintOp::DrawColor { blend_mode, .. } => *blend_mode,
        PaintOp::DrawShadow { flags, .. } => flags.blend_mode,
        _ => match flags(op) {
            Some(flags) => flags.blend_mode,
            None => return false,
        },
    };
    blend_mode(mode).is_destructive()
}

/// A playback onto a canvas's pixels: what was drawn is rendered over them
/// at the end, and where pixels are written into them.
struct Canvas<'a> {
    player: Player<'a>,
    pixels: &'a mut [u8],
}

impl Canvas<'_> {
    fn draw(&mut self, op: &PaintOp) {
        if let PaintOp::WritePixels { x, y, size, pixels } = op {
            self.write_pixels(*x, *y, *size, pixels);
        } else {
            self.player.draw(op);
        }
    }

    /// vello: a scene's blend modes see what is in the scene, not what
    /// the pixels it is rendered onto have.
    ///
    /// Draws the canvas's pixels as they are, first thing on the context:
    /// what is drawn after blends with them inside the scene, as on
    /// Skia's canvas over the bitmap (a blend mode that takes away, like
    /// a clear, needs what it takes from to be there). A copy of them a
    /// time; Skia draws on the bitmap in place.
    fn seed(&mut self) {
        let (width, height) = self.player.size();
        let pixmap = premultiplied_pixmap(self.pixels.to_vec(), width, height);
        let image = pixmap_paint(pixmap);
        let draw = FillDraw::new(self.player.visible, &image);
        self.player.context.fill(draw);
    }

    /// Renders what was drawn so far (the canvas's pixels first) as the
    /// canvas's pixels. Nothing may be pushed on the context.
    fn render(&mut self) {
        let (width, height) = self.player.size();
        let Some(target) = PixmapMut::new(width, height, self.pixels) else {
            return;
        };
        self.player.context.flush();
        self.player.context.render_with(
            target,
            self.player.resources,
            settings(TargetInit::Clear(peniko::Color::TRANSPARENT)),
        );
    }

    /// `pixels` (`size`, premultiplied RGBA8) written over the canvas's
    /// at `(x, y)` as they are: what was drawn before is rendered first,
    /// and the clips in force put back for what comes after.
    fn write_pixels(&mut self, x: u32, y: u32, size: Size, pixels: &[u8]) {
        let pushed = || self.player.saves.iter().flat_map(|save| &save.pushed);
        if pushed().any(|p| matches!(p, Pushed::Layer | Pushed::ClippedToPaths { .. })) {
            skipped("WritePixels: inside a layer");
            return;
        }
        let clips = pushed()
            .filter(|pushed| matches!(pushed, Pushed::Clip { .. }))
            .count();
        for _ in 0..clips {
            self.player.context.pop_clip();
        }
        self.render();
        let (width, height) = self.player.size();
        let stride = usize::from(width) * 4;
        let columns = (size.width as usize).min(usize::from(width).saturating_sub(x as usize));
        for row in 0..size.height as usize {
            let target_row = y as usize + row;
            if target_row >= usize::from(height) || columns == 0 {
                break;
            }
            let source = row * size.width as usize * 4;
            let target = target_row * stride + x as usize * 4;
            self.pixels[target..target + columns * 4]
                .copy_from_slice(&pixels[source..source + columns * 4]);
        }
        self.player.context.reset();
        self.seed();
        self.player.push_clips_again();
    }
}

impl<'a, C: Context> Player<'a, C> {
    fn new(
        context: &'a mut C,
        resources: &'a mut C::Resources,
        cache: &'a VelloCache,
        transform: Affine,
    ) -> Self {
        let visible = Rect::new(
            0.0,
            0.0,
            f64::from(context.width()),
            f64::from(context.height()),
        );
        Self {
            context,
            resources,
            cache,
            base: transform,
            transform,
            visible,
            saves: vec![Save {
                transform,
                visible,
                pushed: Vec::new(),
            }],
            hidden: 0,
            cpu_only: false,
            skip_uncached_images: false,
            skipped_images: Vec::new(),
            skipped_index: HashMap::new(),
        }
    }

    fn record_skipped_image(&mut self, image: &ImageData, target: MipmapTarget) {
        push_decode_request(
            &mut self.skipped_images,
            &mut self.skipped_index,
            image,
            target,
        );
    }

    /// Whether an image is left for later, being neither decoded nor on the
    /// GPU: it is told of, and not drawn.
    fn skips_image(&mut self, image: &ImageData, target: MipmapTarget) -> bool {
        let skips = self.skip_uncached_images
            && is_uncached(
                image,
                target,
                self.cache,
                C::textures(self.resources).as_deref(),
            );
        if skips {
            self.record_skipped_image(image, target);
        }
        skips
    }

    /// The size of `image`, decoded for it if it has to be; `None` if it
    /// isn't one, or has no pixels.
    fn image_size(&mut self, image: &ImageData) -> Option<(u16, u16)> {
        let on_gpu = C::textures(self.resources).and_then(|textures| textures.whole(image));
        let size = on_gpu.or_else(|| {
            let whole = self.cache.image(image)?;
            Some((whole.width(), whole.height()))
        })?;
        (size.0 > 0 && size.1 > 0).then_some(size)
    }

    /// The level of `image` (which is of `whole`) that `target` takes.
    /// `None` if there is none; or no room for it on the GPU, and then the
    /// playback stops.
    fn image_level(
        &mut self,
        image: &ImageData,
        whole: (u16, u16),
        target: MipmapTarget,
    ) -> Option<Level> {
        self.level(image, whole, level_for_target(whole, target))
    }

    fn level(&mut self, image: &ImageData, whole: (u16, u16), level: u32) -> Option<Level> {
        let pixels = || self.cache.image_at(image, level);
        let Some(textures) = C::textures(self.resources) else {
            return pixels().map(Level::Here);
        };
        let (id, size) = match (textures.lends(image), level) {
            (None, _) => textures.texture(image, whole, level, pixels)?,
            (Some(_), 0) => textures.lent(image)?,
            (Some(_), _) => return self.drawn_level(image, whole, level),
        };
        Some(Level::OnGpu(id, size))
    }

    /// As [`level`](Self::level), of an image whose pixels aren't here: the GPU draws it, of
    /// the one before, each pixel sampled between four of that's (as Skia makes a texture's
    /// mipmaps). Of sides that halve evenly it is what the CPU makes.
    fn drawn_level(&mut self, image: &ImageData, whole: (u16, u16), level: u32) -> Option<Level> {
        let size = (level_side(whole.0, level), level_side(whole.1, level));
        let sides = (f64::from(size.0), f64::from(size.1));
        // No pattern has one of its own of an image with no gaps: that is an image.
        let tiled = TiledShader {
            image: ShaderImage::Image(image.clone()),
            tile: RectF::new(0.0, 0.0, size.0.into(), size.1.into()),
            spacing: SizeF::new(0.0, 0.0),
            repeat_x: false,
            repeat_y: false,
            transform: gfx::Affine::IDENTITY,
            filter: FilterQuality::Low,
            decal: false,
        };
        let shader = Arc::new(PaintShader::Tiled(tiled.clone()));
        let cell = CellOf {
            shader: &shader,
            tiled: &tiled,
            size,
        };
        let cache = self.cache;
        let drawn = C::cell(self.resources, &cell, |context, resources| {
            let mut player = Player::new(context, resources, cache, Affine::IDENTITY);
            let larger = player.level(image, whole, level.saturating_sub(1));
            if let Some(larger) = larger {
                let (width, height) = larger.size();
                let scale = (sides.0 / f64::from(width), sides.1 / f64::from(height));
                let mut paint = paint_in_place(larger.whole());
                paint.sampler.quality = ImageQuality::Medium;
                let paint =
                    Paint::from(paint).with_transform(Affine::scale_non_uniform(scale.0, scale.1));
                let all = Rect::new(0.0, 0.0, sides.0, sides.1);
                player
                    .context
                    .fill(FillDraw::new(&all.to_path(0.1), &paint));
            }
            player.finish();
            true
        })?;
        let ImageSource::ExternalTexture { id, .. } = drawn else {
            return None;
        };
        Some(Level::OnGpu(id, size))
    }

    fn merge_skipped_images(&mut self, skipped: Vec<ImageDecodeRequest>) {
        for req in skipped {
            for target in req.targets {
                self.record_skipped_image(&req.image, target);
            }
        }
    }

    fn size(&self) -> (u16, u16) {
        (self.context.width(), self.context.height())
    }

    fn top(&mut self) -> &mut Save {
        self.saves.last_mut().expect("the first save stays")
    }

    /// Pushes a clip on the context as the op that asked for it has it.
    fn push_clip_now(
        &mut self,
        path: &BezPath,
        transform: Affine,
        fill_rule: Fill,
        anti_alias: bool,
    ) {
        let clip = Clip {
            shape: path.into(),
            fill_rule,
            aliasing_threshold: threshold(anti_alias),
        };
        self.context.push_clip(clip, transform);
    }

    /// Pushes the clips in force on a context that was reset.
    fn push_clips_again(&mut self) {
        let saves = std::mem::take(&mut self.saves);
        for pushed in saves.iter().flat_map(|save| &save.pushed) {
            if let Pushed::Clip {
                path,
                transform,
                fill,
                anti_alias,
            } = pushed
            {
                self.push_clip_now(path, *transform, *fill, *anti_alias);
            }
        }
        self.saves = saves;
    }

    /// Whether anything of `path`, in the current space, is seen. What
    /// isn't doesn't go to Vello: it shows nothing.
    fn shows(&self, path: &BezPath) -> bool {
        let seen = self.transform.transform_rect_bbox(path.bounding_box());
        let bounds = self.visible;
        seen.x0 < bounds.x1 && seen.x1 > bounds.x0 && seen.y0 < bounds.y1 && seen.y1 > bounds.y0
    }

    /// A clip that stays until the save it is in is restored.
    fn push_clip(&mut self, path: BezPath, fill: Fill, anti_alias: bool) {
        if !self.shows(&path) {
            self.hidden += 1;
            self.top().pushed.push(Pushed::Hidden);
            return;
        }
        let transform = self.transform;
        self.push_clip_now(&path, transform, fill, anti_alias);
        self.top().pushed.push(Pushed::Clip {
            path,
            transform,
            fill,
            anti_alias,
        });
    }

    fn pop(&mut self, pushed: &Pushed) {
        match pushed {
            Pushed::Hidden => self.hidden = self.hidden.saturating_sub(1),
            Pushed::Clip { .. } => self.context.pop_clip(),
            Pushed::Layer => self.context.pop_layer(),
            Pushed::ClippedToPaths {
                paths,
                transform,
                anti_alias,
            } => {
                self.keep_in_paths(paths, *transform, *anti_alias);
                self.context.pop_layer();
            }
        }
    }

    /// Takes away what the layer has outside all of `paths`.
    fn keep_in_paths(&mut self, paths: &[gfx::Path], transform: Affine, anti_alias: bool) {
        let keep = peniko::BlendMode::new(Mix::Normal, Compose::DestIn);
        let layer = Layer::default().with_blend_mode(keep);
        self.context.push_layer(layer, Affine::IDENTITY);
        for path in paths {
            self.context.fill(FillDraw {
                transform,
                fill_rule: fill_rule(path),
                aliasing_threshold: threshold(anti_alias),
                ..FillDraw::new(&bez_path(path), peniko::Color::WHITE)
            });
        }
        self.context.pop_layer();
    }

    fn save(&mut self) {
        self.saves.push(Save {
            transform: self.transform,
            visible: self.visible,
            pushed: Vec::new(),
        });
    }

    fn restore(&mut self) {
        // The first save is the playback's own: a `Restore` without its
        // `Save` (a tile's ops are a part of the list) pops nothing.
        if self.saves.len() <= 1 {
            return;
        }
        let save = self.saves.pop().expect("more than one");
        for pushed in save.pushed.iter().rev() {
            self.pop(pushed);
        }
        self.transform = save.transform;
        self.visible = save.visible;
    }

    /// Pops what is left.
    fn finish(&mut self) {
        while let Some(save) = self.saves.pop() {
            for pushed in save.pushed.iter().rev() {
                self.pop(pushed);
            }
        }
    }

    /// What `flags` (but their blur, which `draw` sees to) draw with;
    /// `None` if they draw nothing.
    fn ink(&mut self, flags: &PaintFlags) -> Option<Ink> {
        // A shader takes the color's place, but not its alpha's (a
        // canvas's `globalAlpha` over a gradient or a pattern).
        let alpha = f32::from(flags.color.a) / 255.0;
        let shader = flags.shader.as_ref();
        let mut ink = match shader.map(|shader| &**shader) {
            None => Ink::new(color(flags.color).into()),
            Some(PaintShader::Empty) => return None,
            Some(PaintShader::Gradient(shader)) => Ink::new(
                Paint::from(gradient(shader).multiply_alpha(alpha))
                    .with_transform(affine(&shader.transform)),
            ),
            Some(PaintShader::Tiled(tiled)) => self.tiled(shader?, tiled, alpha)?,
        };
        if let PaintStyle::Stroke { width } = flags.style {
            ink.stroke = Stroke::new(f64::from(width))
                .with_caps(match flags.cap {
                    LineCap::Butt => Cap::Butt,
                    LineCap::Round => Cap::Round,
                    LineCap::Square => Cap::Square,
                })
                .with_join(match flags.join {
                    LineJoin::Miter => Join::Miter,
                    LineJoin::Round => Join::Round,
                    LineJoin::Bevel => Join::Bevel,
                })
                .with_miter_limit(f64::from(flags.miter_limit));
            if let Some(dash) = &flags.dash {
                ink.stroke = ink.stroke.with_dashes(
                    f64::from(dash.phase()),
                    // A dash of no length is a dot under a round or
                    // square cap (Skia's); kurbo drops it, so it gets a
                    // length too small to see.
                    dash.intervals().iter().map(|&i| f64::from(i).max(1e-3)),
                );
            }
        }
        ink.paint.blend_mode = blend_mode(flags.blend_mode);
        ink.threshold = threshold(flags.anti_alias);
        Some(ink)
    }

    /// A pattern as the paint. An image, or a gradient that isn't seen to
    /// repeat, is Vello's own; a record, a gradient that repeats and tiles
    /// with gaps are drawn as an image of one tile (and its gap) at the
    /// size it is seen at first.
    ///
    /// vello: no pattern of a recording, none with gaps between its tiles
    /// or that stops after one tile along an axis.
    fn tiled(&mut self, shader: &Arc<PaintShader>, tiled: &TiledShader, alpha: f32) -> Option<Ink> {
        let tile = Affine::translate((f64::from(tiled.tile.x), f64::from(tiled.tile.y)));
        let local = affine(&tiled.transform);
        let extend = |repeat| if repeat { Extend::Repeat } else { Extend::Pad };
        let gaps = tiled.spacing.width != 0.0 || tiled.spacing.height != 0.0;
        let one = matches!(tiled.image, ShaderImage::Gradient(_))
            && !(gaps || tiled.repeat_x || tiled.repeat_y);
        let paint = match &tiled.image {
            ShaderImage::Image(data) if !gaps => {
                let target =
                    tiled_image_mipmap_target(self.transform, local, tiled.tile, tiled.filter);
                if self.skips_image(data, target) {
                    return None;
                }
                let whole = self.image_size(data)?;
                let level = self.image_level(data, whole, target)?;
                let (width, height) = level.size();
                let scale = Affine::scale_non_uniform(
                    f64::from(tiled.tile.width) / f64::from(width),
                    f64::from(tiled.tile.height) / f64::from(height),
                );
                Paint::from(Image {
                    image: level.whole(),
                    sampler: ImageSampler {
                        x_extend: extend(tiled.repeat_x),
                        y_extend: extend(tiled.repeat_y),
                        quality: quality(tiled.filter),
                        alpha,
                    },
                })
                .with_transform(local * tile * scale)
            }
            ShaderImage::Gradient(shader) if one => {
                Paint::from(gradient(shader).multiply_alpha(alpha))
                    .with_transform(local * tile * affine(&shader.transform))
            }
            _ => {
                let cell = (
                    f64::from(tiled.tile.width) + f64::from(tiled.spacing.width),
                    f64::from(tiled.tile.height) + f64::from(tiled.spacing.height),
                );
                if !(cell.0 > 0.0 && cell.1 > 0.0) {
                    return None;
                }
                let [a, b, c, d, ..] = (self.transform * local).as_coeffs();
                let seen = ((a * a + b * b).sqrt(), (c * c + d * d).sqrt());
                let side = |length: f64| clamp_ceil::<u16>(length).clamp(1, 4096);
                let (width, height) = (side(cell.0 * seen.0), side(cell.1 * seen.1));
                let scale = (f64::from(width) / cell.0, f64::from(height) / cell.1);
                let target =
                    tiled_image_mipmap_target(self.transform, local, tiled.tile, tiled.filter);
                let (cache, skip_uncached_images) = (self.cache, self.skip_uncached_images);
                let (mut cpu_only, mut skipped) = (false, Vec::new());
                let cell = CellOf {
                    shader,
                    tiled,
                    size: (width, height),
                };
                let image = C::cell(self.resources, &cell, |context, resources| {
                    let transform = Affine::scale_non_uniform(scale.0, scale.1);
                    let mut player = Player::new(context, resources, cache, transform);
                    player.skip_uncached_images = skip_uncached_images;
                    player.draw_cell(tiled, target);
                    player.finish();
                    (cpu_only, skipped) = (player.cpu_only, player.skipped_images);
                    skipped.is_empty()
                });
                self.cpu_only |= cpu_only;
                self.merge_skipped_images(skipped);
                Paint::from(Image {
                    image: image?,
                    sampler: ImageSampler {
                        x_extend: extend(tiled.repeat_x),
                        y_extend: extend(tiled.repeat_y),
                        quality: ImageQuality::Medium,
                        alpha,
                    },
                })
                .with_transform(
                    local * tile * Affine::scale_non_uniform(1.0 / scale.0, 1.0 / scale.1),
                )
            }
        };
        let mut ink = Ink::new(paint);
        ink.decal = decal(tiled);
        Some(ink)
    }

    /// The first tile of `tiled`, at the origin: the gap after it stays as it
    /// is. An image that has yet to be decoded for `target` may be left out.
    fn draw_cell(&mut self, tiled: &TiledShader, target: MipmapTarget) {
        let tile = RectF::from_size(tiled.tile.size());
        match &tiled.image {
            ShaderImage::Image(data) => {
                if !self.skips_image(data, target) {
                    self.draw(&PaintOp::DrawImage {
                        image: data.clone(),
                        src: None,
                        dst: tile,
                        filter: tiled.filter,
                        flags: None,
                    });
                }
            }
            ShaderImage::Gradient(shader) => {
                let gradient = gradient(shader);
                let paint = PaintRef::from(&gradient).with_transform(affine(&shader.transform));
                let fill = FillDraw::new(rect(tile), paint);
                self.context.fill(fill.with_transform(self.transform));
            }
            ShaderImage::Record { record, size } => self.draw(&PaintOp::DrawRecord {
                record: Arc::clone(record),
                size: *size,
                dst: tile,
            }),
        }
    }

    /// `shape` filled or stroked as `flags` say.
    fn draw_shape<'s>(
        &mut self,
        shape: impl Into<DrawShape<'s>>,
        fill_rule: Fill,
        flags: &PaintFlags,
    ) {
        if let Some(PaintShader::Tiled(tiled)) = flags.shader.as_deref()
            && let ShaderImage::Record { record, size } = &tiled.image
            && !(tiled.repeat_x || tiled.repeat_y)
            && matches!(flags.style, PaintStyle::Fill)
        {
            let clip = Clip {
                shape: shape.into(),
                fill_rule,
                aliasing_threshold: threshold(flags.anti_alias),
            };
            self.draw_record_once(clip, tiled, record, *size, flags);
            return;
        }
        let Some(ink) = self.ink(flags) else {
            return;
        };
        self.within(ink.decal.as_ref(), |player| match flags.style {
            PaintStyle::Fill => player.context.fill(FillDraw {
                shape: shape.into(),
                paint: (&ink.paint).into(),
                transform: player.transform,
                fill_rule,
                aliasing_threshold: ink.threshold,
                mask: None,
            }),
            PaintStyle::Stroke { .. } => player.context.stroke(StrokeDraw {
                shape: shape.into(),
                stroke: &ink.stroke,
                paint: (&ink.paint).into(),
                transform: player.transform,
                aliasing_threshold: ink.threshold,
                mask: None,
            }),
        });
    }

    /// `record`, the image of `tiled`, which doesn't repeat, as it is seen in
    /// `clip`: its shapes, with no picture made of it first (Blink's
    /// `OptimizeToSingleTileDraw`, then `SVGImage::Draw`). It is most of the
    /// SVG backgrounds there are.
    fn draw_record_once(
        &mut self,
        clip: Clip<'_>,
        tiled: &TiledShader,
        record: &DisplayItemList,
        size: SizeF,
        flags: &PaintFlags,
    ) {
        if size.width <= 0.0 || size.height <= 0.0 {
            return;
        }
        self.context.push_clip(clip, self.transform);
        self.within(decal(tiled).as_ref(), |player| {
            let alpha = f32::from(flags.color.a) / 255.0;
            let blend = blend_mode(flags.blend_mode);
            if alpha < 1.0 || blend != peniko::BlendMode::default() {
                player.save_layer(None, alpha, Some(blend));
            } else {
                player.save();
            }
            player.transform *= affine(&tiled.transform);
            player.play_record(record, size, tiled.tile);
            player.restore();
        });
        self.context.pop_clip();
    }

    /// `draw`, cut to `clip` (in the current space) if there is one.
    fn within(&mut self, clip: Option<&BezPath>, draw: impl FnOnce(&mut Self)) {
        if let Some(clip) = clip {
            self.context.push_clip(clip.into(), self.transform);
        }
        draw(self);
        if clip.is_some() {
            self.context.pop_clip();
        }
    }

    /// Plays `ops`, which may be a part of a list (a tile's).
    fn play<'o>(&mut self, ops: impl IntoIterator<Item = &'o PaintOp>) {
        for op in ops {
            self.draw(op);
        }
    }

    /// Opens a layer, up to the `Restore` of the save it makes, that is
    /// put through `filter` (in the current space) and then put back with
    /// `alpha` and `blend`.
    fn save_filter_layer(&mut self, filter: &ImageFilter, alpha: f32, blend: peniko::BlendMode) {
        self.save();
        if self.hidden > 0 {
            return;
        }
        let visible = self.visible;
        let (width, height) = self.size();
        let past = [
            -visible.x0,
            -visible.y0,
            visible.x1 - f64::from(width),
            visible.y1 - f64::from(height),
        ];
        let left = MOST_REACH - past.into_iter().fold(0.0, f64::max);
        let filter = vello_filter(filter, self.transform, left);
        if let Some(filter) = &filter {
            // As Vello has it, which rounds each side up to its tiles.
            const TILE: f64 = 4.0;
            let taken = filter.source_expansion(&Affine::IDENTITY);
            let out = |side: f64| (side / TILE).ceil() * TILE;
            self.visible = Rect::new(
                visible.x0 - out(-taken.x0),
                visible.y0 - out(-taken.y0),
                visible.x1 + out(taken.x1),
                visible.y1 + out(taken.y1),
            );
        }
        let layer = Layer {
            blend_mode: blend,
            opacity: alpha,
            filter,
            ..Layer::default()
        };
        // The filter is in the context's space already.
        self.context.push_layer(layer, Affine::IDENTITY);
        self.top().pushed.push(Pushed::Layer);
    }

    /// `op`, whose flags blur it by `sigma`: drawn sharp on a layer that
    /// is blurred, and put back with its blend mode.
    ///
    /// vello: no blur on a paint (Skia's mask filter), only of a rounded
    /// rect of one radius.
    fn draw_blurred(&mut self, op: &PaintOp, sigma: f32) {
        let mut sharp = op.clone();
        let Some(flags) = flags_mut(&mut sharp) else {
            return;
        };
        let blend = std::mem::replace(&mut flags.blend_mode, BlendMode::SrcOver);
        flags.blur = 0.0;
        let blur = ImageFilter::Blur { sigma };
        self.save_filter_layer(&blur, 1.0, blend_mode(blend));
        self.draw(&sharp);
        self.restore();
    }

    fn draw(&mut self, op: &PaintOp) {
        #[cfg(test)]
        if self.cache.fail_on_op.try_update(
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
            |n| n.checked_sub(1),
        ) == Ok(1)
        {
            panic!("a test asked this op to fail");
        }
        if let Some(textures) = C::textures(self.resources)
            && (textures.no_room().is_some() || self.cpu_only)
        {
            return;
        }
        if self.hidden > 0 && !is_state(op) {
            return;
        }
        if let Some(sigma) = mask_blur(op) {
            self.draw_blurred(op, sigma);
            return;
        }
        if draws_destructively(op) {
            self.cpu_only = true;
            if !C::ALL {
                return;
            }
        }
        match op {
            PaintOp::Save => self.save(),
            PaintOp::Restore => self.restore(),
            PaintOp::Translate { dx, dy } => {
                self.transform *= Affine::translate((f64::from(*dx), f64::from(*dy)));
            }
            PaintOp::Concat { transform } => {
                self.transform *= affine(transform);
            }
            PaintOp::SetMatrix { transform } => {
                self.transform = self.base * affine(transform);
            }
            PaintOp::ClipRect {
                rect: r,
                anti_alias,
            } => {
                self.push_clip(rect(*r).to_path(0.1), Fill::NonZero, *anti_alias);
            }
            PaintOp::ClipRRect {
                rrect: r,
                anti_alias,
            } => {
                self.push_clip(rrect(r), Fill::NonZero, *anti_alias);
            }
            PaintOp::ClipPath { path, anti_alias } => {
                self.push_clip(bez_path(path), fill_rule(path), *anti_alias);
            }
            // vello: no union of paths. What follows is drawn on a layer, and
            // what of it is outside them all taken away at the end. With no
            // path, that is everything.
            PaintOp::ClipPaths { paths, anti_alias } => {
                self.context.push_layer(Layer::default(), Affine::IDENTITY);
                let clip = Pushed::ClippedToPaths {
                    paths: paths.clone(),
                    transform: self.transform,
                    anti_alias: *anti_alias,
                };
                self.top().pushed.push(clip);
            }
            PaintOp::SaveLayerAlpha { bounds, alpha } => {
                self.save_layer(*bounds, *alpha, None);
            }
            PaintOp::SaveLayer { bounds, flags } => {
                let blend = blend_mode(flags.blend_mode);
                if let Some(filter) = &flags.image_filter {
                    self.save_filter_layer(filter, flags.alpha, blend);
                    if let Some(bounds) = bounds {
                        self.push_clip(rect(*bounds).to_path(0.1), Fill::NonZero, true);
                    }
                } else {
                    self.save_layer(*bounds, flags.alpha, Some(blend));
                }
            }
            PaintOp::DrawColor {
                color: c,
                blend_mode: mode,
            } => {
                let paint = PaintRef::from(color(*c)).with_blend_mode(blend_mode(*mode));
                self.context.fill(FillDraw::new(self.visible, paint));
            }
            PaintOp::DrawRect { rect: r, flags } => {
                self.draw_shape(rect(*r), Fill::NonZero, flags);
            }
            PaintOp::ClearRect { rect: r } => {
                // As `Clear` does, black being opaque; and a GPU has it.
                let clear = PaintRef::from(peniko::Color::BLACK)
                    .with_blend_mode(blend_mode(BlendMode::DstOut));
                self.context
                    .fill(FillDraw::new(rect(*r), clear).with_transform(self.transform));
            }
            PaintOp::DrawRRect { rrect: r, flags } => {
                self.draw_shape(&rrect(r), Fill::NonZero, flags);
            }
            PaintOp::DrawDRRect {
                outer,
                inner,
                clip,
                flags,
            } => {
                let mut ring = BezPath::new();
                rrect_path(outer, &mut ring);
                rrect_path(inner, &mut ring);
                if let Some(polygon) = clip {
                    let clip = polygon_path(polygon);
                    if self.shows(&clip) {
                        self.within(Some(&clip), |player| {
                            player.draw_shape(&ring, Fill::EvenOdd, flags);
                        });
                    }
                } else {
                    self.draw_shape(&ring, Fill::EvenOdd, flags);
                }
            }
            PaintOp::DrawLine { p0, p1, flags } => {
                if matches!(flags.style, PaintStyle::Fill) {
                    // A line has no area to fill.
                    return;
                }
                let mut line = BezPath::new();
                line.move_to(point(*p0));
                line.line_to(point(*p1));
                let Some(ink) = self.ink(flags) else {
                    return;
                };
                self.within(ink.decal.as_ref(), |player| {
                    player.context.stroke(StrokeDraw {
                        transform: player.transform,
                        aliasing_threshold: ink.threshold,
                        ..StrokeDraw::new(&line, &ink.stroke, &ink.paint)
                    });
                });
            }
            PaintOp::DrawClipped { polygon, op } => {
                let clip = polygon_path(polygon);
                if self.shows(&clip) {
                    self.within(Some(&clip), |player| player.draw(op));
                }
            }
            PaintOp::DrawShadow {
                shape,
                hole,
                clip,
                inside,
                flags,
            } => self.draw_shadow(shape, hole.as_ref(), clip, *inside, flags),
            PaintOp::DrawPath { path, flags } => {
                self.draw_shape(&bez_path(path), fill_rule(path), flags);
            }
            PaintOp::DrawGlyphs {
                font,
                size,
                glyphs,
                positions,
                rotations,
                flags,
                embolden,
                skew,
                variations,
                bounds: _,
            } => {
                self.draw_glyphs(
                    font, *size, glyphs, positions, rotations, flags, *embolden, *skew, variations,
                );
            }
            PaintOp::DrawImage {
                image,
                src,
                dst,
                filter,
                flags,
            } => {
                let target = draw_image_mipmap_target(self.transform, *src, *dst, *filter);
                if self.skips_image(image, target) {
                    return;
                }
                let Some(whole) = self.image_size(image) else {
                    return;
                };
                let Some(level) = self.image_level(image, whole, target) else {
                    return;
                };
                let size = level.size();
                // A part of the image is drawn as one of its own, so that
                // smoothing takes no pixel from outside it (Skia's strict
                // constraint): the whole pixels it covers, and `src` within
                // those.
                let (source, src) = match src {
                    Some(src) => {
                        // It is in the image's pixels: in the level's, it is
                        // as much smaller as the level is.
                        let x = f32_from_f64(f64::from(size.0) / f64::from(whole.0));
                        let y = f32_from_f64(f64::from(size.1) / f64::from(whole.1));
                        let src = RectF::new(src.x * x, src.y * y, src.width * x, src.height * y);
                        match level.part(src) {
                            Some(part) => part,
                            None => return,
                        }
                    }
                    None => {
                        let whole = RectF::new(0.0, 0.0, size.0.into(), size.1.into());
                        (level.whole(), whole)
                    }
                };
                if src.width <= 0.0 || src.height <= 0.0 {
                    return;
                }
                let scale = (
                    f64::from(dst.width) / f64::from(src.width),
                    f64::from(dst.height) / f64::from(src.height),
                );
                let image = Image {
                    image: source,
                    sampler: ImageSampler {
                        x_extend: Extend::Pad,
                        y_extend: Extend::Pad,
                        quality: quality(*filter),
                        alpha: flags
                            .as_ref()
                            .map_or(1.0, |flags| f32::from(flags.color.a) / 255.0),
                    },
                };
                let mut paint = PaintRef::from(&image).with_transform(
                    Affine::translate((
                        f64::from(dst.x) - f64::from(src.x) * scale.0,
                        f64::from(dst.y) - f64::from(src.y) * scale.1,
                    )) * Affine::scale_non_uniform(scale.0, scale.1),
                );
                if let Some(flags) = flags {
                    paint = paint.with_blend_mode(blend_mode(flags.blend_mode));
                }
                self.context
                    .fill(FillDraw::new(rect(*dst), paint).with_transform(self.transform));
            }
            // [`Canvas`] sees to those of its list.
            PaintOp::WritePixels { .. } => skipped("WritePixels: not on a canvas"),
            // Its ops in its own space, mapped onto `dst` and cut to it;
            // its `SetMatrix`es are relative to that space.
            PaintOp::DrawRecord { record, size, dst } => {
                if size.width <= 0.0 || size.height <= 0.0 {
                    return;
                }
                self.save();
                self.push_clip(rect(*dst).to_path(0.1), Fill::NonZero, true);
                self.play_record(record, *size, *dst);
                self.restore();
            }
        }
    }

    /// Plays `record`, whose space is `size` large, scaled into `dst`. The
    /// matrix is left as it was in it.
    fn play_record(&mut self, record: &DisplayItemList, size: SizeF, dst: RectF) {
        self.transform = self.transform
            * Affine::translate((f64::from(dst.x), f64::from(dst.y)))
            * Affine::scale_non_uniform(
                f64::from(dst.width) / f64::from(size.width),
                f64::from(dst.height) / f64::from(size.height),
            );
        let base = std::mem::replace(&mut self.base, self.transform);
        let depth = self.saves.len();
        self.play(record.ops());
        while self.saves.len() > depth {
            self.restore();
        }
        self.base = base;
    }

    fn save_layer(&mut self, bounds: Option<RectF>, alpha: f32, blend: Option<peniko::BlendMode>) {
        self.save();
        // Inside a clip that isn't on the context, a layer would be put
        // back unclipped: a blend mode that clears what the layer doesn't
        // cover (`source-in` and the like) would clear everything.
        if self.hidden > 0 {
            return;
        }
        let layer = Layer {
            clip: bounds.map(|bounds| rect(bounds).into()),
            blend_mode: blend.unwrap_or_default(),
            opacity: alpha,
            ..Layer::default()
        };
        self.context.push_layer(layer, self.transform);
        self.top().pushed.push(Pushed::Layer);
    }

    /// A box shadow: `shape`, less `hole`, blurred by the flags' blur and
    /// drawn only outside `clip`, or only inside it. A rounded rect of one
    /// round radius, without a hole, is Vello's own blurred one; any other
    /// is drawn sharp on a layer that is blurred.
    ///
    /// vello: a blurred rounded rect has one radius for its four corners,
    /// both ways (linebender/vello#1245), and no hole.
    fn draw_shadow(
        &mut self,
        shape: &RRectF,
        hole: Option<&RRectF>,
        clip: &RRectF,
        inside: bool,
        flags: &PaintFlags,
    ) {
        let sigma = flags.blur.max(0.0);
        let mut region = BezPath::new();
        let fill = if inside {
            rrect_path(clip, &mut region);
            Fill::NonZero
        } else {
            // Everywhere the shadow may reach, less the box.
            let reach = f64::from(sigma) * 3.0 + 1.0;
            let around = rect(shape.rect)
                .union(rect(clip.rect))
                .inflate(reach, reach);
            region.extend(around.to_path(0.1));
            rrect_path(clip, &mut region);
            Fill::EvenOdd
        };
        self.push_clip_now(&region, self.transform, fill, true);
        let first = shape.radii[0];
        let round = shape
            .radii
            .iter()
            .all(|radius| *radius == first && radius.width == radius.height);
        let blend = blend_mode(flags.blend_mode);
        if hole.is_none() && round && sigma > 0.0 {
            let blurred = BlurredRoundedRect {
                rect: rect(shape.rect),
                radius: first.width,
                std_dev: sigma,
                color: color(flags.color),
            };
            self.context.fill_blurred_rounded_rect(
                BlurredRoundedRectDraw::new(blurred)
                    .with_blend_mode(blend)
                    .with_transform(self.transform),
            );
        } else {
            let mut outline = rrect(shape);
            if let Some(hole) = hole {
                rrect_path(hole, &mut outline);
            }
            let paint = color(flags.color);
            let sharp = |player: &mut Self, blend| {
                player.context.fill(
                    FillDraw::new(&outline, PaintRef::from(paint).with_blend_mode(blend))
                        .with_transform(player.transform)
                        .with_fill_rule(Fill::EvenOdd),
                );
            };
            if sigma > 0.0 {
                self.save_filter_layer(&ImageFilter::Blur { sigma }, 1.0, blend);
                sharp(self, peniko::BlendMode::default());
                self.restore();
            } else {
                sharp(self, blend);
            }
        }
        self.context.pop_clip();
    }

    #[expect(clippy::too_many_arguments, reason = "an op's fields")]
    fn draw_glyphs(
        &mut self,
        font: &FontData,
        size: f32,
        glyphs: &[u16],
        positions: &[PointF],
        rotations: &[f32],
        flags: &PaintFlags,
        embolden: bool,
        skew: f32,
        variations: &[gfx::FontVariation],
    ) {
        // vello: glyphs outside the context cost as much as those inside.
        // A run is drawn for every tile it touches, most of its glyphs
        // outside each: Vello flattens a glyph's outline before it finds
        // that out, so those too far from the tile to reach it (twice the
        // size, and the stroke's width) are left out here. Skia does as
        // much with its glyph bounds.
        let to_device = self.transform;
        let reach = {
            let stroke = match flags.style {
                PaintStyle::Fill => 0.0,
                PaintStyle::Stroke { width } => f64::from(width),
            };
            (f64::from(size) * 2.0 + stroke) * scale_of(to_device)
        };
        let visible = self.visible.inflate(reach, reach);
        let near = move |position: &PointF| visible.contains(to_device * point(*position));
        if !positions.iter().any(near) {
            return;
        }
        let Some(ink) = self.ink(flags) else {
            return;
        };
        let slant = gfx::slant(skew);
        let font = self.cache.font(font);
        let coords = normalized_coords(&font, variations);
        let stroked = matches!(flags.style, PaintStyle::Stroke { .. });
        // vello: draws a glyph exactly where it is put.
        // Each glyph's origin moved to the nearest of a few places a
        // device pixel, as Skia's glyph cache has it (a quarter along the
        // line, whole pixels across it), where the matrix only scales and
        // moves. Vello draws a glyph exactly where it is put, so the same
        // text a hair apart (a reftest and its reference, whose positions
        // differ in the last bits of a float) would differ by a level at
        // an edge. (A sixty-fourth did worse: the more places, the likelier
        // a hair's difference straddles two.)
        const SNAP: f64 = 4.0;
        // One halfway goes up on either side of zero, unlike `round`'s: a
        // glyph that begins left of a tile, or above it, is where the tile
        // that it begins in has it.
        let nearest = |at: f64| (at + 0.5).floor();
        let [a, b, c, d, e, f] = to_device.as_coeffs();
        let aligned = b == 0.0 && c == 0.0 && a > 0.0 && d > 0.0;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a position in the layer's space, far inside an f32's range"
        )]
        let glyph = move |(&id, position): (&u16, &PointF)| {
            let (mut x, mut y) = (position.x, position.y);
            if aligned {
                let device_x = f64::from(x) * a + e;
                let device_y = f64::from(y) * d + f;
                x = ((nearest(device_x * SNAP) / SNAP - e) / a) as f32;
                y = ((nearest(device_y) - f) / d) as f32;
            }
            vello_cpu::Glyph {
                id: u32::from(id),
                x,
                y,
            }
        };
        let pairs = glyphs.iter().zip(positions.iter());
        let mut failed = false;
        self.within(ink.decal.as_ref(), |player| {
            if rotations.is_empty() {
                let run = player.glyph_run(
                    &font,
                    size,
                    &coords,
                    embolden,
                    (skew != 0.0).then_some(slant),
                    &ink,
                );
                let glyphs = pairs.filter(|(_, position)| near(position)).map(glyph);
                failed = if stroked {
                    run.stroke_glyphs(&ink.stroke, glyphs).is_err()
                } else {
                    run.fill_glyphs(glyphs).is_err()
                };
                return;
            }
            // Each glyph turned about its origin (SVG's `rotate`): a run
            // of its own, as a run has one transform for its glyphs.
            let turns = rotations.iter().chain(std::iter::repeat(&0.0));
            for (pair, degrees) in pairs.zip(turns).filter(|((_, p), _)| near(p)) {
                let turn = Affine::rotate(f64::from(degrees.to_radians())) * slant;
                let run = player.glyph_run(&font, size, &coords, embolden, Some(turn), &ink);
                let one = std::iter::once(glyph(pair));
                failed |= if stroked {
                    run.stroke_glyphs(&ink.stroke, one).is_err()
                } else {
                    run.fill_glyphs(one).is_err()
                };
            }
        });
        if failed {
            skipped("DrawGlyphs: a glyph Vello can't draw");
        }
    }

    /// A run of `font`'s glyphs at `size`, not hinted (their positions come
    /// from layout: nothing moves them), each through `glyph_transform`.
    fn glyph_run<'r>(
        &'r mut self,
        font: &peniko::FontData,
        size: f32,
        coords: &'r [i16],
        embolden: bool,
        glyph_transform: Option<Affine>,
        ink: &'r Ink,
    ) -> glifo::GlyphRunBuilder<'r, C::Glyphs<'r>> {
        let mut run = self
            .context
            .glyph_run(self.resources, font, &ink.paint, self.transform)
            .font_size(size)
            .hint(false)
            .normalized_coords(coords);
        if let Some(transform) = glyph_transform {
            run = run.glyph_transform(transform);
        }
        if embolden {
            // With `FontEmbolden`'s own joins, which text measures glyphs'
            // ink with too.
            let side = gfx::embolden_side(size);
            run = run.font_embolden(glifo::FontEmbolden::new(kurbo::Diagonal2::new(side, side)));
        }
        run
    }
}

/// A variable font's axis values as the normalized coordinates Vello draws
/// with; none for a font that isn't one, or can't be read.
fn normalized_coords(font: &peniko::FontData, variations: &[gfx::FontVariation]) -> Vec<i16> {
    use skrifa::MetadataProvider;
    if variations.is_empty() {
        return Vec::new();
    }
    let Ok(font) = skrifa::FontRef::from_index(font.data.as_ref(), font.index) else {
        return Vec::new();
    };
    let settings = variations
        .iter()
        .map(|variation| (skrifa::Tag::new(&variation.tag), variation.value));
    font.axes()
        .location(settings)
        .coords()
        .iter()
        .map(|coord| coord.to_bits())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Clips with segments starting exactly at the context's right edge —
    /// both wholly past it and partially visible inside it — do not panic
    /// in Vello's clip intersection (`vello_common/src/tile.rs` culls
    /// `line_left_x >= tile_columns`), and `shows` still skips clips wholly
    /// outside the context.
    #[test]
    fn clips_touching_the_right_edge_do_not_panic() {
        for width in [32_u16, 256] {
            let edge = f64::from(width);

            // Wholly past the right edge, starting right on it.
            let mut outside_clip = BezPath::new();
            outside_clip.move_to((edge + 3.0, -3.0));
            outside_clip.line_to((edge + 3.0, 11.0));
            outside_clip.line_to((edge, 8.0));
            outside_clip.line_to((edge, 0.0));
            outside_clip.close_path();

            let mut line = BezPath::new();
            line.move_to((edge + 1.5, -3.0));
            line.line_to((edge + 1.5, 11.0));

            let mut context = RenderContext::new(width, 256);
            let mut resources = Resources::new();
            let cache = VelloCache::default();
            let player = Player::new(&mut context, &mut resources, &cache, Affine::IDENTITY);
            assert!(!player.shows(&outside_clip));
            drop(player);

            context.push_clip(&outside_clip, Affine::IDENTITY);
            let stroke = Stroke::new(3.0).with_caps(Cap::Butt).with_join(Join::Miter);
            context.stroke(StrokeDraw::new(&line, &stroke, peniko::Color::BLACK));
            context.pop_clip();
            context.flush();
            let mut pixmap = Pixmap::new(width, 256);
            context.render_with(
                &mut pixmap,
                &mut resources,
                settings(TargetInit::Clear(peniko::Color::TRANSPARENT)),
            );
            assert!(
                pixmap
                    .take_rgba8(ImageAlphaType::AlphaPremultiplied)
                    .iter()
                    .all(|&b| b == 0)
            );

            // Partially visible clip with a single-tile segment starting at `edge`,
            // combined with a filled rect whose edge row coincides with that row.
            let mut visible_clip = BezPath::new();
            visible_clip.move_to((0.0, 0.0));
            visible_clip.line_to((edge + 3.0, 0.0));
            visible_clip.line_to((edge + 3.0, 11.0));
            visible_clip.line_to((edge, 8.0));
            visible_clip.line_to((edge, 16.0));
            visible_clip.line_to((0.0, 16.0));
            visible_clip.close_path();

            context.reset();
            context.push_clip(&visible_clip, Affine::IDENTITY);
            let across = Rect::new(0.0, 8.5, edge + 4.0, 11.5);
            context.fill(FillDraw::new(across, peniko::Color::from_rgb8(255, 0, 0)));
            context.pop_clip();
            context.flush();
            let mut pixmap = Pixmap::new(width, 256);
            context.render_with(
                &mut pixmap,
                &mut resources,
                settings(TargetInit::Clear(peniko::Color::TRANSPARENT)),
            );
            let pixels = pixmap.take_rgba8(ImageAlphaType::AlphaPremultiplied);
            let right_pixel = (9 * usize::from(width) + usize::from(width - 1)) * 4;
            assert_eq!(&pixels[right_pixel..right_pixel + 4], &[255, 0, 0, 255]);
        }
    }

    /// The level an image is drawn from is cc's: the smallest whose sides
    /// are both no smaller than what is drawn, each side halved and
    /// rounded up a level.
    #[test]
    fn an_image_is_drawn_from_the_smallest_level_that_is_large_enough() {
        assert_eq!(level_side(100, 0), 100);
        assert_eq!(level_side(100, 1), 50);
        assert_eq!(level_side(101, 1), 51);
        assert_eq!(level_side(5, 2), 2);
        assert_eq!(level_side(5, 3), 1);
        assert_eq!(level_side(5, 9), 1);
        assert_eq!(level_side(65535, 16), 1);
        assert_eq!(level_side(65535, 40), 1);
        // As large, larger, or more than half: the image itself.
        assert_eq!(level_for((100, 100), (100, 100)), 0);
        assert_eq!(level_for((100, 100), (300, 300)), 0);
        assert_eq!(level_for((100, 100), (51, 51)), 0);
        // Half or less: the level that is half; a quarter: the next.
        assert_eq!(level_for((100, 100), (50, 50)), 1);
        assert_eq!(level_for((100, 100), (26, 26)), 1);
        assert_eq!(level_for((100, 100), (25, 25)), 2);
        // The side that is made smaller the least decides.
        assert_eq!(level_for((100, 100), (10, 50)), 1);
        assert_eq!(level_for((100, 100), (60, 10)), 0);
        // A side rounded up is large enough for one more pixel.
        assert_eq!(level_for((101, 101), (51, 51)), 1);
        // Down to one pixel, and no further.
        assert_eq!(level_for((8, 1), (1, 1)), 3);
        assert_eq!(level_for((1, 1), (1, 1)), 0);
        assert_eq!(level_for((65535, 65535), (1, 1)), 16);
    }

    /// Made smaller, a pixel is the average of those it covers, the ones
    /// at its ends by the part of them it covers: 3 pixels into 2 are the
    /// first and half the second, half the second and the third.
    #[test]
    fn a_smaller_level_averages_what_each_pixel_covers() {
        let image = |width: u16, height: u16, pixels: &[[u8; 4]]| {
            premultiplied_pixmap(pixels.concat(), width, height)
        };
        let gray = |v: u8| [v, v, v, 255];
        let bytes = |pixmap: Pixmap| pixmap.take_rgba8(ImageAlphaType::AlphaPremultiplied);
        let row = image(3, 1, &[gray(0), gray(90), gray(240)]);
        assert_eq!(bytes(shrunk(&row, 2, 1)), [gray(30), gray(190)].concat());
        let column = image(1, 3, &[gray(0), gray(90), gray(240)]);
        assert_eq!(bytes(shrunk(&column, 1, 2)), [gray(30), gray(190)].concat());
        // Both ways at once, each channel on its own, alpha too.
        let square = image(
            2,
            2,
            &[
                [200, 0, 0, 200],
                [0, 100, 0, 100],
                [0, 0, 40, 40],
                [0, 0, 0, 0],
            ],
        );
        assert_eq!(bytes(shrunk(&square, 1, 1)), [50, 25, 10, 85]);
        // A whole number of pixels each: no part of another.
        let four = image(4, 1, &[gray(10), gray(30), gray(100), gray(200)]);
        assert_eq!(bytes(shrunk(&four, 2, 1)), [gray(20), gray(150)].concat());
        // The same size: the same pixels.
        assert_eq!(bytes(shrunk(&four, 4, 1)), bytes(four));
    }

    /// A level is made once, when it is first drawn from, and only those
    /// drawn from are made; `Low` and `None` draw from the image itself.
    #[test]
    fn a_level_is_made_once_and_only_when_drawn_from() {
        let cache = VelloCache::default();
        let data = ImageData::decoded(Size::new(16, 16), vec![255; 16 * 16 * 4]);
        let made = |cache: &VelloCache| {
            let tables = cache.tables();
            let slot = &tables.images[&(data.id, data.frame_index)].slot;
            slot.levels
                .iter()
                .map(|level| level.get().map(|pixmap| pixmap.width()))
                .collect::<Vec<_>>()
        };
        let drawn = |filter, scale: (f32, f32)| {
            let dst = RectF::new(0.0, 0.0, 16.0 * scale.0, 16.0 * scale.1);
            let target = draw_image_mipmap_target(Affine::IDENTITY, None, dst, filter);
            let level = level_for_target((16, 16), target);
            cache.image_at(&data, level).unwrap()
        };
        let whole = drawn(FilterQuality::Medium, (1.0, 1.0));
        assert_eq!(whole.width(), 16);
        assert!(made(&cache).iter().all(Option::is_none));
        for filter in [FilterQuality::None, FilterQuality::Low] {
            assert!(Arc::ptr_eq(&drawn(filter, (0.1, 0.1)), &whole));
        }
        assert!(made(&cache).iter().all(Option::is_none));
        // A quarter the size: level 2, and not level 1.
        let quarter = drawn(FilterQuality::Medium, (0.25, 0.25));
        assert_eq!((quarter.width(), quarter.height()), (4, 4));
        let again = drawn(FilterQuality::High, (0.2, 0.25));
        assert!(Arc::ptr_eq(&again, &quarter));
        let levels = made(&cache);
        assert_eq!(&levels[..3], [None, Some(4), None]);
        // Turned over (a negative scale) is as small.
        let half = drawn(FilterQuality::Medium, (-0.5, 0.5));
        assert_eq!(half.width(), 8);
        // With the image go its levels.
        drop(data);
        let other = ImageData::decoded(Size::new(1, 1), vec![0; 4]);
        let _ = cache.image(&other);
        assert_eq!(cache.image_count(), 1);
    }

    /// Upstream's bug, at the commit pinned: past the end of a gradient
    /// whose last two stops are both at offset 1, Vello pads with the
    /// first of the two (red here) where the second (blue) is meant.
    /// `gradient` makes such a gradient twice as long. When this fails,
    /// upstream fixed it.
    #[test]
    fn upstream_pads_a_gradient_past_a_hard_stop_with_the_color_before_it() {
        let (red, blue) = (
            peniko::Color::from_rgb8(255, 0, 0),
            peniko::Color::from_rgb8(0, 0, 255),
        );
        let stops = [
            peniko::ColorStop::from((0.0, red)),
            peniko::ColorStop::from((1.0, red)),
            peniko::ColorStop::from((1.0, blue)),
        ];
        let mut gradient = Gradient::new_linear((0.0, 0.0), (10.0, 0.0)).with_stops(&stops[..]);
        gradient.extend = Extend::Pad;
        let mut context = RenderContext::new(32, 4);
        let mut resources = Resources::new();
        context.fill(FillDraw::new(Rect::new(0.0, 0.0, 32.0, 4.0), &gradient));
        let mut pixmap = Pixmap::new(32, 4);
        context.flush();
        context.render_with(
            &mut pixmap,
            &mut resources,
            settings(TargetInit::Clear(peniko::Color::TRANSPARENT)),
        );
        let pixels = pixmap.take_rgba8(ImageAlphaType::AlphaPremultiplied);
        assert_eq!(pixels[(32 + 25) * 4..][..4], [255, 0, 0, 255]);
    }
}
