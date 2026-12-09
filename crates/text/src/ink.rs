//! Where glyphs put ink, kept for each strike they are drawn in (Blink's
//! `SimpleFontData` keeps its glyphs' precise bounds, WebKit's `Font` its
//! `GlyphMetricsMap` of them): a glyph's outline's bounds, or the rect its
//! bitmap is drawn in, made bold and slanted as raster draws it. A glyph
//! is measured from its font the first time its strike is asked for it;
//! what is kept is a function of the strike and the glyph alone, so it is
//! never out of date.

use base::numerics::f32_from_f64;
use gfx::{FontData, FontVariation, GlyphRun, RectF};
use kurbo::{Affine, BezPath, PathEl, Point, Rect, Vec2};
use rustc_hash::FxHashMap;
use skrifa::bitmap::{BitmapData, BitmapFormat, BitmapGlyph, Origin};
use skrifa::instance::{LocationRef, NormalizedCoord, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::TableProvider;
use skrifa::{FontRef, GlyphId, MetadataProvider};
use smallvec::SmallVec;

/// Where a glyph puts ink from its origin on the baseline, y down, or
/// where glyphs do together: its edges. [`InkBounds::EMPTY`] (its left
/// past its right) is none, which adding to any leaves as it was.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InkBounds {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl InkBounds {
    pub const EMPTY: Self = Self {
        left: f32::INFINITY,
        top: f32::INFINITY,
        right: f32::NEG_INFINITY,
        bottom: f32::NEG_INFINITY,
    };

    /// Where both put ink. An edge of `other` that is NaN is left out:
    /// compared, not `f32::min`, so that adding a glyph's ink to a text's
    /// is an instruction an edge (no NaN is looked for in `self`, which
    /// gets none this way).
    #[must_use]
    #[inline]
    pub fn union(self, other: Self) -> Self {
        let less = |a: f32, b: f32| if a < b { a } else { b };
        let more = |a: f32, b: f32| if a > b { a } else { b };
        Self {
            left: less(other.left, self.left),
            top: less(other.top, self.top),
            right: more(other.right, self.right),
            bottom: more(other.bottom, self.bottom),
        }
    }

    /// Moved by `dx` across and `dy` down (none stays none).
    #[must_use]
    #[inline]
    pub fn moved(self, dx: f32, dy: f32) -> Self {
        Self {
            left: self.left + dx,
            top: self.top + dy,
            right: self.right + dx,
            bottom: self.bottom + dy,
        }
    }

    pub fn is_empty(self) -> bool {
        !(self.left < self.right && self.top < self.bottom)
    }

    /// As a rect; `None` for none.
    pub fn to_rect(self) -> Option<RectF> {
        (!self.is_empty()).then(|| {
            RectF::new(
                self.left,
                self.top,
                self.right - self.left,
                self.bottom - self.top,
            )
        })
    }
}

/// Glyphs on a page of a strike's table (WebKit's `GlyphMetricsMap`'s
/// pages): a text's glyphs are mostly on a few, and finding one's is an
/// index, not a hash.
const PAGE: usize = 256;

/// Not measured yet: a NaN, which no glyph's ink has.
const UNKNOWN: InkBounds = InkBounds {
    left: f32::NAN,
    top: f32::NAN,
    right: f32::NAN,
    bottom: f32::NAN,
};

/// How many pages are kept, all strikes' together, before all are
/// dropped: 256 of 4 KiB, 1 MiB. A page of a document has a few fonts at a
/// few sizes, and their text's glyphs on a few pages each; what one
/// strike adds while it is asked (at most its 256 pages) may go past it
/// until the next strike is.
const MAX_PAGES: usize = 256;

/// The glyphs' ink of each strike text was drawn in on this thread (one
/// [`crate::FontContext`]'s): a font face at a size, under axis values,
/// made bold or slanted or neither.
#[derive(Default)]
pub struct GlyphInk {
    strikes: FxHashMap<StrikeKey, Strike>,
    /// Pages kept, all strikes' together.
    pages: usize,
    /// Glyphs measured from their fonts since the last
    /// [`GlyphInk::take_measured`].
    measured: usize,
}

/// A blob's id, the face's index in it, the size's bits, whether bold is
/// made up, the slant's bits, and each axis's tag and value's bits.
type StrikeKey = (u64, u32, u32, bool, u32, SmallVec<[([u8; 4], u32); 2]>);

/// One strike's glyphs' ink, measured as they are asked for.
struct Strike {
    font: FontData,
    /// What its glyphs are measured with, read when it is made; `None` for
    /// a font that can't be read, none of whose glyphs has ink.
    measure: Option<Measure>,
    /// By the glyph's id's high byte; each page by the low byte.
    pages: Vec<Option<Box<[InkBounds; PAGE]>>>,
}

impl GlyphInk {
    /// Where the glyphs of `font` at `size` px under `variations`, made
    /// bold if `embolden` and slanted by `skew` degrees, put ink (Blink's
    /// `SimpleFontData` of a `FontPlatformData`: a typeface, its size and
    /// synthesis).
    pub fn strike(
        &mut self,
        font: &FontData,
        size: f32,
        embolden: bool,
        skew: f32,
        variations: &[FontVariation],
    ) -> StrikeInk<'_> {
        if self.pages >= MAX_PAGES {
            self.strikes.clear();
            self.pages = 0;
        }
        let key = (
            font.id,
            font.index,
            size.to_bits(),
            embolden,
            skew.to_bits(),
            variations
                .iter()
                .map(|variation| (variation.tag, variation.value.to_bits()))
                .collect(),
        );
        let strike = self.strikes.entry(key).or_insert_with(|| {
            let measure = FontRef::from_index((*font.bytes).as_ref(), font.index)
                .ok()
                .and_then(|face| Measure::new(&face, size, embolden, skew, variations));
            if measure.is_none() {
                tracing::warn!(font = ?font, "font data that can't be read");
            }
            Strike {
                font: font.clone(),
                measure,
                pages: Vec::new(),
            }
        });
        StrikeInk {
            strike,
            pages: &mut self.pages,
            measured: &mut self.measured,
        }
    }

    /// Where `runs` put ink, y down: each glyph's at its position, all
    /// together; glyphs with no ink (spaces) left out, and an empty rect at
    /// the origin if none has any (Blink's `TextMetrics::MeasureRuns`).
    /// The bounds are the outline's points', not rounded, as Blink's for a
    /// canvas's metrics (`SkFontGetPreciseBoundsForGlyph`: the path's
    /// bounds).
    pub fn ink_bounds(&mut self, runs: &[GlyphRun]) -> RectF {
        // Placed in f64, as the glyphs were measured: f32 sums would lose
        // the low bits a canvas's metrics keep.
        let (mut left, mut top) = (f64::INFINITY, f64::INFINITY);
        let (mut right, mut bottom) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for run in runs {
            let mut strike =
                self.strike(&run.font, run.size, run.embolden, run.skew, &run.variations);
            for (&glyph, position) in run.glyphs.iter().zip(&run.positions) {
                let ink = strike.glyph(u32::from(glyph));
                if ink.is_empty() {
                    continue;
                }
                let (x, y) = (f64::from(position.x), f64::from(position.y));
                left = left.min(f64::from(ink.left) + x);
                top = top.min(f64::from(ink.top) + y);
                right = right.max(f64::from(ink.right) + x);
                bottom = bottom.max(f64::from(ink.bottom) + y);
            }
        }
        if left > right {
            return RectF::default();
        }
        RectF::new(
            f32_from_f64(left),
            f32_from_f64(top),
            f32_from_f64(right - left),
            f32_from_f64(bottom - top),
        )
    }

    /// How many glyphs were measured from a font (not answered from the
    /// ones kept) since the last call.
    pub fn take_measured(&mut self) -> usize {
        std::mem::take(&mut self.measured)
    }
}

/// A strike's glyphs' ink ([`GlyphInk::strike`]).
pub struct StrikeInk<'a> {
    strike: &'a mut Strike,
    pages: &'a mut usize,
    measured: &'a mut usize,
}

impl StrikeInk<'_> {
    /// Where `glyph` puts ink from its origin, y down: none for a space,
    /// or a glyph the font hasn't.
    #[inline]
    pub fn glyph(&mut self, glyph: u32) -> InkBounds {
        match self.kept(glyph) {
            Some(ink) => ink,
            None => self.measure(glyph),
        }
    }

    /// [`Self::glyph`] for a glyph measured before, `None` for one not
    /// measured yet. It only reads, with no call: a walk over a text's
    /// glyphs that adds up their ink with it keeps what it adds up in
    /// registers, where a call in the walk, even one not made, has it
    /// stored and read back for each glyph.
    #[inline]
    pub fn kept(&self, glyph: u32) -> Option<InkBounds> {
        let Ok(id) = u16::try_from(glyph) else {
            // No font has it.
            return Some(InkBounds::EMPTY);
        };
        let page = self.strike.pages.get(usize::from(id >> 8))?.as_deref()?;
        let kept = page[usize::from(id & 0xff)];
        if kept.left.is_nan() {
            return None;
        }
        debug_assert_eq!(
            kept,
            measure_glyph(&self.strike.font, self.strike.measure.as_ref(), id),
            "the ink kept isn't the glyph's"
        );
        Some(kept)
    }

    /// [`Self::glyph`] for a glyph not kept: measured from its font, and
    /// kept.
    #[cold]
    #[inline(never)]
    fn measure(&mut self, glyph: u32) -> InkBounds {
        let Ok(glyph) = u16::try_from(glyph) else {
            return InkBounds::EMPTY;
        };
        let Strike {
            font,
            measure,
            pages,
        } = &mut *self.strike;
        let (page, slot) = (usize::from(glyph >> 8), usize::from(glyph & 0xff));
        if pages.len() <= page {
            pages.resize_with(page.saturating_add(1), || None);
        }
        let page = pages[page].get_or_insert_with(|| {
            *self.pages = self.pages.saturating_add(1);
            Box::new([UNKNOWN; PAGE])
        });
        let ink = measure_glyph(font, measure.as_ref(), glyph);
        *self.measured = self.measured.saturating_add(1);
        page[slot] = ink;
        ink
    }
}

/// Where `glyph` of `font` puts ink, measured with `measure` (none
/// without), each edge the f32 nearest it; none for a glyph whose ink has
/// no area.
fn measure_glyph(font: &FontData, measure: Option<&Measure>, glyph: u16) -> InkBounds {
    let ink = measure.and_then(|measure| {
        let face = FontRef::from_index((*font.bytes).as_ref(), font.index).ok()?;
        measure.ink(&face, GlyphId::new(u32::from(glyph)))
    });
    match ink {
        Some(ink) if ink.width() > 0.0 && ink.height() > 0.0 => InkBounds {
            left: f32_from_f64(ink.x0),
            top: f32_from_f64(ink.y0),
            right: f32_from_f64(ink.x1),
            bottom: f32_from_f64(ink.y1),
        },
        _ => InkBounds::EMPTY,
    }
}

/// How an outline is made bold: by `side` each way, with the joins Vello's
/// glyph runs have (`glifo::FontEmbolden`'s defaults).
const EMBOLDEN_JOIN: kurbo::Join = kurbo::Join::Miter;
const EMBOLDEN_MITER_LIMIT: f64 = 4.0;
const EMBOLDEN_TOLERANCE: f64 = 0.1;

/// An outline as a path, y up as the font has it.
#[derive(Default)]
struct PathPen(BezPath);

impl OutlinePen for PathPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to((f64::from(x), f64::from(y)));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to((f64::from(x), f64::from(y)));
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.0.quad_to(
            (f64::from(cx0), f64::from(cy0)),
            (f64::from(x), f64::from(y)),
        );
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.0.curve_to(
            (f64::from(cx0), f64::from(cy0)),
            (f64::from(cx1), f64::from(cy1)),
            (f64::from(x), f64::from(y)),
        );
    }

    fn close(&mut self) {
        self.0.close_path();
    }
}

/// The bounds of `path`'s points, control points too (Skia's
/// `SkPath::getBounds`, which Blink's `TextMetrics` are made from), each
/// through `transform`; `None` for a path with no points.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "kurbo's `Affine * Point`, on f64s, which the lint takes for integers': no overflow"
)]
fn control_bounds(path: &BezPath, transform: Affine) -> Option<Rect> {
    let mut bounds: Option<Rect> = None;
    let mut add = |point: Point| {
        let point = transform * point;
        let at = Rect::from_points(point, point);
        bounds = Some(bounds.map_or(at, |bounds| bounds.union(at)));
    };
    for element in path.elements() {
        match *element {
            PathEl::MoveTo(p) | PathEl::LineTo(p) => add(p),
            PathEl::QuadTo(c, p) => {
                add(c);
                add(p);
            }
            PathEl::CurveTo(c1, c2, p) => {
                add(c1);
                add(c2);
                add(p);
            }
            PathEl::ClosePath => {}
        }
    }
    bounds
}

/// A PNG's width and height in pixels, from its header (`IHDR`, its first
/// chunk), as Vello's glyph runs decode a bitmap glyph's (no EXIF
/// orientation); `None` for bytes that aren't one, or have no pixels.
fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    let header = png.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    if header.get(4..8)? != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(header.get(8..12)?.try_into().ok()?);
    let height = u32::from_be_bytes(header.get(12..16)?.try_into().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

/// What a strike's glyphs are measured with: its face's axis values and
/// units, at its size, made bold and slanted as it is.
struct Measure {
    size: f32,
    coords: SmallVec<[NormalizedCoord; 4]>,
    /// The font's units per em.
    upem: f64,
    /// Bold made up: how much wider on each side.
    embolden: Option<f64>,
    /// The glyph's own transform, y down (its slant).
    transform: Affine,
    /// Whether the font is Apple Color Emoji, whose bitmaps Apple (and
    /// Vello) place by a rule of their own.
    apple_color_emoji: bool,
}

impl Measure {
    fn new(
        face: &FontRef<'_>,
        size: f32,
        embolden: bool,
        skew: f32,
        variations: &[FontVariation],
    ) -> Option<Self> {
        let settings = variations
            .iter()
            .map(|variation| (skrifa::Tag::new(&variation.tag), variation.value));
        let location = face.axes().location(settings);
        let apple_color_emoji = face.bitmap_strikes().format() == Some(BitmapFormat::Sbix)
            && face
                .localized_strings(skrifa::string::StringId::POSTSCRIPT_NAME)
                .any(|name| name.chars().eq("AppleColorEmoji".chars()));
        let upem = f64::from(face.head().ok()?.units_per_em());
        if upem == 0.0 {
            return None;
        }
        Some(Self {
            size,
            coords: SmallVec::from_slice(location.coords()),
            upem,
            embolden: embolden.then(|| gfx::embolden_side(size)),
            transform: gfx::slant(skew),
            apple_color_emoji,
        })
    }

    /// Where `glyph` of `face` at the origin puts ink, y down; `None` for
    /// none. What Vello draws of a glyph, in its order: a color glyph's
    /// layers (measured by its outline, if it has one), else its bitmap,
    /// else its outline.
    fn ink(&self, face: &FontRef<'_>, glyph: GlyphId) -> Option<Rect> {
        if face.color_glyphs().get(glyph).is_none()
            && let Some(bitmap) = face
                .bitmap_strikes()
                .glyph_for_size(Size::new(self.size), glyph)
            && let Some(rect) = self.bitmap_ink(&bitmap)
        {
            return Some(rect);
        }
        self.outline_ink(face, glyph)
    }

    /// The bounds of `glyph`'s outline, made bold and slanted.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "kurbo's `Affine * Affine`, on f64s, which the lint takes for integers': no overflow"
    )]
    fn outline_ink(&self, face: &FontRef<'_>, glyph: GlyphId) -> Option<Rect> {
        let outline = face.outline_glyphs().get(glyph)?;
        let mut pen = PathPen::default();
        // In the font's units, scaled here: skrifa scales an outline to
        // 64ths of a pixel, which at a canvas's small sizes is a good part
        // of a glyph. Not hinted, as it is drawn: layout places the glyphs.
        let settings = DrawSettings::unhinted(Size::unscaled(), LocationRef::new(&self.coords));
        outline.draw(settings, &mut pen).ok()?;
        let mut path = pen.0;
        path.apply_affine(Affine::scale(f64::from(self.size) / self.upem));
        if let Some(side) = self.embolden {
            // As the font has it, y up: which way is out goes by the
            // path's winding, as when it is drawn.
            path = kurbo::expand_path(
                &path,
                kurbo::Diagonal2::new(side, side),
                EMBOLDEN_JOIN,
                EMBOLDEN_MITER_LIMIT,
                EMBOLDEN_TOLERANCE,
            );
        }
        control_bounds(&path, self.transform * Affine::FLIP_Y)
    }

    /// The rect `bitmap` is drawn in, as Vello's glyph runs place one
    /// (`glifo`'s `calculate_bitmap_transform`): the strike's pixels scaled
    /// to the size, moved by its bearings. Only a PNG is drawn.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "kurbo's `Affine * Affine`, on f64s, which the lint takes for integers': no overflow"
    )]
    fn bitmap_ink(&self, bitmap: &BitmapGlyph<'_>) -> Option<Rect> {
        let BitmapData::Png(png) = bitmap.data else {
            return None;
        };
        let (width, height) = png_size(png)?;
        let (width, height) = (f64::from(width), f64::from(height));
        let to_size = self.size / f32_from_f64(self.upem);
        let outer = if self.apple_color_emoji {
            Vec2::new(0.0, f64::from(self.size) / 8.0)
        } else {
            Vec2::new(
                f64::from(bitmap.bearing_x * to_size),
                -f64::from(bitmap.bearing_y * to_size),
            )
        };
        let origin = match bitmap.placement_origin {
            Origin::TopLeft => Vec2::ZERO,
            Origin::BottomLeft => Vec2::new(0.0, -height),
        };
        let transform = self.transform
            * Affine::translate(outer)
            * Affine::scale_non_uniform(
                f64::from(self.size / bitmap.ppem_x),
                f64::from(self.size / bitmap.ppem_y),
            )
            * Affine::translate((
                f64::from(bitmap.inner_bearing_x),
                -f64::from(bitmap.inner_bearing_y),
            ))
            * Affine::translate(origin);
        Some(transform.transform_rect_bbox(Rect::new(0.0, 0.0, width, height)))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gfx::{FontData, PointF};

    use super::*;
    use crate::{AHEM, LATO};

    fn glyph(font: &[u8], c: char) -> u16 {
        let id = FontRef::new(font).unwrap().charmap().map(c).unwrap();
        u16::try_from(id.to_u32()).unwrap()
    }

    fn ahem(text: &str, x: f32, y: f32) -> GlyphRun {
        GlyphRun {
            font: FontData {
                bytes: Arc::new(AHEM.to_vec()),
                index: 0,
                id: 1,
            },
            size: 13.0,
            glyphs: text.chars().map(|c| glyph(AHEM, c)).collect(),
            positions: (0..text.len())
                .map(|i| PointF::new(x + i as f32 * 13.0, y))
                .collect(),
            embolden: false,
            skew: 0.0,
            variations: Arc::new([]),
        }
    }

    fn ink_bounds(runs: &[GlyphRun]) -> RectF {
        GlyphInk::default().ink_bounds(runs)
    }

    #[track_caller]
    fn close(a: RectF, b: RectF) {
        let d = [a.x - b.x, a.y - b.y, a.width - b.width, a.height - b.height];
        assert!(d.iter().all(|d| d.abs() < 1e-4), "{a:?} vs {b:?}");
    }

    /// A collection of `fonts`, each face's tables moved to where it is.
    fn ttc(fonts: &[&[u8]]) -> Vec<u8> {
        let header = 12 + 4 * fonts.len();
        let mut out = Vec::new();
        out.extend(b"ttcf");
        out.extend(0x0001_0000u32.to_be_bytes());
        out.extend((fonts.len() as u32).to_be_bytes());
        out.resize(header, 0);
        for (i, font) in fonts.iter().enumerate() {
            let base = out.len();
            out[12 + 4 * i..16 + 4 * i].copy_from_slice(&(base as u32).to_be_bytes());
            out.extend_from_slice(font);
            let records = u16::from_be_bytes(font[4..6].try_into().unwrap()) as usize;
            for r in 0..records {
                let at = base + 12 + 16 * r + 8;
                let offset = u32::from_be_bytes(out[at..at + 4].try_into().unwrap());
                out[at..at + 4].copy_from_slice(&(offset + base as u32).to_be_bytes());
            }
            out.resize(out.len().next_multiple_of(4), 0);
        }
        out
    }

    /// Ahem's "X"s are em squares, 0.8em above the baseline; its spaces
    /// have no ink. At 13px the squares' edges fall between pixels, and
    /// the bounds keep them there: not rounded out to whole pixels, nor
    /// to the 64ths of one a scaled outline has.
    #[test]
    fn ink_bounds_are_the_glyphs_outlines_together() {
        close(
            ink_bounds(&[ahem("X X", 0.5, 0.0)]),
            RectF::new(0.5, -10.4, 39.0, 13.0),
        );
        // Each run's glyphs where they are.
        close(
            ink_bounds(&[ahem("X", 0.0, 0.0), ahem("X", 100.0, 3.0)]),
            RectF::new(0.0, -10.4, 113.0, 16.0),
        );
        // No ink: an empty rect at the origin.
        assert_eq!(ink_bounds(&[ahem("  ", 5.0, 5.0)]), RectF::default());
        assert_eq!(ink_bounds(&[]), RectF::default());
        // At a size a canvas may have: 64ths of a pixel would be 1.5625
        // and 1.203125.
        close(
            ink_bounds(&[GlyphRun {
                size: 1.5,
                ..ahem("X", 0.0, 0.0)
            }]),
            RectF::new(0.0, -1.2, 1.5, 1.5),
        );
    }

    /// A curve's control points are in the bounds, as in Skia's of a
    /// path: past where the curve itself goes.
    #[test]
    fn bounds_are_the_points_control_points_too() {
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        path.quad_to((5.0, 10.0), (10.0, 0.0));
        path.curve_to((12.0, -3.0), (14.0, 8.0), (10.0, 2.0));
        path.close_path();
        assert_eq!(
            control_bounds(&path, Affine::IDENTITY),
            Some(Rect::new(0.0, -3.0, 14.0, 10.0))
        );
        assert_eq!(
            control_bounds(&path, Affine::FLIP_Y),
            Some(Rect::new(0.0, -10.0, 14.0, 3.0))
        );
        assert_eq!(control_bounds(&BezPath::new(), Affine::IDENTITY), None);
    }

    /// Made bold, the square is wider by the same on every side, as much
    /// as it is drawn wider; slanted, its top goes right and its bottom
    /// left, about the baseline.
    #[test]
    fn ink_bounds_are_made_bold_and_slanted() {
        let side = gfx::embolden_side(13.0) as f32;
        assert!((side - 0.25).abs() < 0.03, "{side}");
        close(
            ink_bounds(&[GlyphRun {
                embolden: true,
                ..ahem("X", 0.0, 0.0)
            }]),
            RectF::new(-side, -10.4 - side, 13.0 + 2.0 * side, 13.0 + 2.0 * side),
        );
        let tan = 20f32.to_radians().tan();
        close(
            ink_bounds(&[GlyphRun {
                skew: 20.0,
                ..ahem("X", 0.0, 0.0)
            }]),
            RectF::new(-2.6 * tan, -10.4, 13.0 + 13.0 * tan, 13.0),
        );
        // Both: made bold, then slanted.
        close(
            ink_bounds(&[GlyphRun {
                embolden: true,
                skew: 20.0,
                ..ahem("X", 0.0, 0.0)
            }]),
            RectF::new(
                -side - (2.6 + side) * tan,
                -10.4 - side,
                13.0 + 2.0 * side + (13.0 + 2.0 * side) * tan,
                13.0 + 2.0 * side,
            ),
        );
    }

    /// A variable font's glyph is measured at the axis values it was
    /// shaped with: WPT's `RobotoExtremo` subset's "x" is wider at `wght`
    /// 900 than at its default, and wider there than at 100.
    #[test]
    fn a_variable_font_is_measured_at_its_axes() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../third_party/wpt/css/css-fonts/support/fonts/RobotoExtremo-VF.subset.ttf"
        );
        let bytes = std::fs::read(path).unwrap();
        let x = glyph(&bytes, 'x');
        let font = FontData {
            bytes: Arc::new(bytes),
            index: 0,
            id: 7,
        };
        let mut glyph_ink = GlyphInk::default();
        let mut ink = |weight: Option<f32>| {
            glyph_ink.ink_bounds(&[GlyphRun {
                font: font.clone(),
                size: 100.0,
                glyphs: vec![x],
                positions: vec![PointF::new(0.0, 0.0)],
                embolden: false,
                skew: 0.0,
                variations: weight
                    .map(|value| gfx::FontVariation {
                        tag: *b"wght",
                        value,
                    })
                    .into_iter()
                    .collect(),
            }])
        };
        let (thin, black, default) = (ink(Some(100.0)), ink(Some(900.0)), ink(None));
        assert!(black.width > default.width, "{black:?} {default:?}");
        assert!(default.width > thin.width, "{default:?} {thin:?}");
    }

    /// A face of a collection is measured as that face, each face a strike
    /// of its own; a face it hasn't, and bytes that are no font, have no
    /// ink.
    #[test]
    fn a_collections_face_is_measured_and_no_font_has_no_ink() {
        let collection = Arc::new(ttc(&[LATO, AHEM]));
        let run = |index: u32| GlyphRun {
            font: FontData {
                bytes: collection.clone(),
                index,
                id: 2,
            },
            ..ahem("X", 0.0, 0.0)
        };
        let mut glyph_ink = GlyphInk::default();
        let square = glyph_ink.ink_bounds(&[run(1)]);
        close(square, RectF::new(0.0, -10.4, 13.0, 13.0));
        // Lato's glyph of that id is no em square: measured in its face,
        // not the other's kept.
        assert_ne!(glyph_ink.ink_bounds(&[run(0)]), square);
        assert_eq!(ink_bounds(&[run(2)]), RectF::default());
        let none = GlyphRun {
            font: FontData {
                bytes: Arc::new(b"not a font".to_vec()),
                index: 0,
                id: 3,
            },
            ..ahem("X", 0.0, 0.0)
        };
        assert_eq!(ink_bounds(&[none]), RectF::default());
        // An id no font has (past 16 bits) has none either.
        let ahem_x = ahem("X", 0.0, 0.0);
        let mut glyph_ink = GlyphInk::default();
        let mut strike = glyph_ink.strike(&ahem_x.font, 13.0, false, 0.0, &[]);
        assert!(
            strike
                .glyph(0x1_0000 + u32::from(ahem_x.glyphs[0]))
                .is_empty()
        );
        assert!(!strike.glyph(u32::from(ahem_x.glyphs[0])).is_empty());
    }

    /// A glyph that is a bitmap (a color emoji of WPT's Noto Color Emoji
    /// subset) has the rect the bitmap is drawn in: the strike's pixels
    /// scaled to the size, about as large as the size, most of it above
    /// the baseline.
    #[test]
    fn a_bitmap_glyph_has_the_rect_it_is_drawn_in() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../third_party/wpt/fonts/noto/color-emoji/NotoColorEmoji-subset.ttf"
        );
        let bytes = std::fs::read(path).unwrap();
        let font = FontRef::new(&bytes).unwrap();
        assert!(font.outline_glyphs().get(GlyphId::new(2)).is_none());
        let strike = font
            .bitmap_strikes()
            .glyph_for_size(Size::new(40.0), GlyphId::new(2))
            .unwrap();
        let run = |size: f32, skew: f32| GlyphRun {
            font: FontData {
                bytes: Arc::new(bytes.clone()),
                index: 0,
                id: 9,
            },
            size,
            glyphs: vec![2],
            positions: vec![PointF::new(10.0, 0.0)],
            embolden: true,
            skew,
            variations: Arc::new([]),
        };
        let ink = ink_bounds(&[run(40.0, 0.0)]);
        let BitmapData::Png(png) = strike.data else {
            panic!("a PNG");
        };
        // Its size as a PNG decoder reads it.
        let info = png::Decoder::new(std::io::Cursor::new(png))
            .read_info()
            .unwrap()
            .info()
            .clone();
        assert_eq!(png_size(png), Some((info.width, info.height)));
        let scale = 40.0 / strike.ppem_x;
        close(
            ink,
            RectF::new(
                10.0 + strike.bearing_x * 40.0 / 2048.0 + strike.inner_bearing_x * scale,
                -strike.bearing_y * 40.0 / 2048.0 - strike.inner_bearing_y * scale,
                info.width as f32 * scale,
                info.height as f32 * scale,
            ),
        );
        assert!((40.0..56.0).contains(&ink.width), "{ink:?}");
        assert!(ink.y < -30.0 && ink.bottom() > 0.0, "{ink:?}");
        // Twice the size, twice the rect; slanted, wider.
        let twice = ink_bounds(&[run(80.0, 0.0)]);
        assert!((twice.width - 2.0 * ink.width).abs() < 1e-3, "{twice:?}");
        assert!(ink_bounds(&[run(40.0, 20.0)]).width > ink.width + 10.0);
    }

    /// A PNG's size is read from its header; what isn't one has none.
    #[test]
    fn a_pngs_size_is_its_headers() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend(300u32.to_be_bytes());
        png.extend(7u32.to_be_bytes());
        assert_eq!(png_size(&png), Some((300, 7)));
        assert_eq!(png_size(&png[..png.len() - 1]), None);
        let mut other = png.clone();
        other[12..16].copy_from_slice(b"IDAT");
        assert_eq!(png_size(&other), None);
        let mut empty = png.clone();
        empty[20..24].copy_from_slice(&0u32.to_be_bytes());
        assert_eq!(png_size(&empty), None);
        assert_eq!(png_size(b"GIF89a"), None);
    }

    /// A glyph is measured from its font once for each strike: again at
    /// another size, made bold or slanted, or under other axis values,
    /// not when asked again; its ink there is what the strike measures.
    #[test]
    fn a_glyph_is_measured_once_for_each_strike() {
        let run = ahem("X", 0.0, 0.0);
        let x = u32::from(run.glyphs[0]);
        let wght = [gfx::FontVariation {
            tag: *b"wght",
            value: 700.0,
        }];
        let mut glyph_ink = GlyphInk::default();
        let mut ask = |size: f32, embolden: bool, skew: f32, variations: &[FontVariation]| {
            let ink = glyph_ink
                .strike(&run.font, size, embolden, skew, variations)
                .glyph(x);
            (ink, glyph_ink.take_measured())
        };
        let square = InkBounds {
            left: 0.0,
            top: -10.4,
            right: 13.0,
            bottom: 2.6,
        };
        let (ink, measured) = ask(13.0, false, 0.0, &[]);
        assert_eq!(measured, 1);
        assert!((ink.top - square.top).abs() < 1e-5 && ink.right == square.right);
        assert_eq!(ask(13.0, false, 0.0, &[]), (ink, 0));
        let (twice, measured) = ask(26.0, false, 0.0, &[]);
        assert!(
            (twice.right - 26.0).abs() < 1e-5 && measured == 1,
            "{twice:?}"
        );
        let (bold, measured) = ask(13.0, true, 0.0, &[]);
        assert!(bold.right > square.right && measured == 1, "{bold:?}");
        let (slanted, measured) = ask(13.0, false, 20.0, &[]);
        assert!(slanted.right > square.right && measured == 1, "{slanted:?}");
        // Ahem has no axes: the values change nothing but are another
        // strike.
        assert_eq!(ask(13.0, false, 0.0, &wght), (ink, 1));
        assert_eq!(ask(13.0, false, 0.0, &wght), (ink, 0));
        // A space, kept as none.
        let space = u32::from(glyph(AHEM, ' '));
        let mut strike = glyph_ink.strike(&run.font, 13.0, false, 0.0, &[]);
        assert!(strike.glyph(space).is_empty());
        assert!(strike.glyph(space).is_empty());
        assert_eq!(glyph_ink.take_measured(), 1);
    }

    /// Past the most pages kept, the next strike asked for drops them all:
    /// its glyphs are measured again.
    #[test]
    fn all_are_dropped_past_the_most_kept() {
        let run = ahem("X", 0.0, 0.0);
        let x = u32::from(run.glyphs[0]);
        let mut glyph_ink = GlyphInk::default();
        for size in 1..=MAX_PAGES {
            glyph_ink
                .strike(&run.font, size as f32, false, 0.0, &[])
                .glyph(x);
        }
        assert_eq!(glyph_ink.take_measured(), MAX_PAGES);
        glyph_ink.strike(&run.font, 1.0, false, 0.0, &[]).glyph(x);
        assert_eq!(glyph_ink.take_measured(), 1);
        glyph_ink.strike(&run.font, 1.0, false, 0.0, &[]).glyph(x);
        glyph_ink.strike(&run.font, 2.0, false, 0.0, &[]).glyph(x);
        assert_eq!(glyph_ink.take_measured(), 1);
    }

    /// Bounds together are the outermost edges; none leaves the other as
    /// it was, moved or not.
    #[test]
    fn bounds_together() {
        let a = InkBounds {
            left: 1.0,
            top: -5.0,
            right: 4.0,
            bottom: 2.0,
        };
        let b = InkBounds {
            left: -2.0,
            top: -1.0,
            right: 3.0,
            bottom: 6.0,
        };
        let both = InkBounds {
            left: -2.0,
            top: -5.0,
            right: 4.0,
            bottom: 6.0,
        };
        assert_eq!(a.union(b), both);
        assert_eq!(a.union(InkBounds::EMPTY), a);
        assert_eq!(InkBounds::EMPTY.moved(3.0, 4.0).union(a), a);
        assert!(InkBounds::EMPTY.moved(3.0, 4.0).is_empty());
        assert_eq!(
            a.moved(1.0, 2.0).to_rect(),
            Some(RectF::new(2.0, -3.0, 3.0, 7.0))
        );
        assert_eq!(InkBounds::EMPTY.to_rect(), None);
    }
}
