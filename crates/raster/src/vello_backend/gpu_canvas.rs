//! A canvas's recording as a scene for the GPU (Skia's Ganesh or Graphite
//! under `cc::PaintOpBufferSerializer`'s ops): what [`Canvas`](super::Canvas)
//! is for the CPU, with no pixels of the canvas's here.
//!
//! The GPU blends most modes as it draws. The rest need what is under them
//! read first, which takes a layer and a pass of its own: draws that follow
//! one another by one such mode, and don't meet, share one.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

use compositor_paint::{BlendMode, DisplayItemList, PaintFlags, PaintOp, PaintStyle};
use gfx::{Color, Size};
use vello_cpu::kurbo::{Affine, Rect};
use vello_cpu::{FillDraw, PaintRef};
use vello_gpu::{Scene, TextureId};

use super::{
    Player, Pushed, VelloCache, blend_mode, color, flags, is_state, premultiplied_pixmap, skipped,
};
use crate::RasterCache;
use crate::context::Context;
use crate::gpu::OnGpu;

/// A canvas's next picture, to be drawn by what its context recorded.
#[derive(Debug, Clone)]
pub struct CanvasDrawing<'a> {
    pub ops: &'a [PaintOp],
    /// Which of them the picture is drawn by. Those before have been drawn: all
    /// they leave is their matrix and their clips.
    pub part: Range<usize>,
    pub size: Size,
    /// Whether it has no alpha.
    pub opaque: bool,
    /// Whether the canvas has a picture, which stays where nothing is drawn.
    pub has_picture: bool,
}

impl CanvasDrawing<'_> {
    /// Whether the picture that the canvas has shows in the next.
    pub(crate) fn shows_picture(&self) -> bool {
        self.has_picture && (self.part.start > 0 || !begins_anew(self.ops, self.size))
    }

    /// Where to cut the part in two, to be drawn one after the other: with half
    /// of what it draws in each, and no layer in both. `None` if it is one
    /// thing.
    pub fn middle(&self) -> Option<usize> {
        let mut ends = Vec::new();
        // Whether each `Save` that is open is a layer.
        let mut saves = Vec::new();
        for at in self.part.clone() {
            let ends_here = match self.ops.get(at)? {
                PaintOp::Save => {
                    saves.push(false);
                    false
                }
                PaintOp::SaveLayer { .. } | PaintOp::SaveLayerAlpha { .. } => {
                    saves.push(true);
                    false
                }
                PaintOp::Restore => saves.pop().unwrap_or(false),
                op => !is_state(op),
            };
            if ends_here && !saves.contains(&true) {
                ends.push(at.saturating_add(1));
            }
        }
        let half = ends.len() / 2;
        ends.get(half.checked_sub(1)?).copied()
    }

    /// Draws the part here, as [`draw_into`](crate::draw_into) does, over `pixels`: what
    /// the canvas has, or nothing. For what the GPU isn't to draw.
    pub fn draw_into(&self, cache: &RasterCache, pixels: &mut [u8]) {
        let mut list = DisplayItemList::record();
        for op in self.ops.get(..self.part.start).unwrap_or_default() {
            if let Some(op) = left_by(op) {
                list.push(op.into_owned(), None);
            }
        }
        for op in self.ops.get(self.part.clone()).unwrap_or_default() {
            list.push(op.clone(), None);
        }
        list.finalize();
        crate::draw_into(&list, cache, self.size, self.opaque, pixels);
    }
}

/// What `op` leaves to those after it, if it does, but for what it draws.
fn left_by(op: &PaintOp) -> Option<Cow<'_, PaintOp>> {
    match op {
        // Put back empty, one can take away all there is.
        PaintOp::SaveLayer { .. } | PaintOp::SaveLayerAlpha { .. } => {
            Some(Cow::Owned(PaintOp::Save))
        }
        op => is_state(op).then_some(Cow::Borrowed(op)),
    }
}

/// Whether the first thing `ops` draw leaves nothing of what a canvas of `size`
/// had, as an animation's frame begins (Blink's `WillOverwriteCanvas`).
fn begins_anew(ops: &[PaintOp], size: Size) -> bool {
    // A pixel covered but for this much is covered, as coverage is in 255ths.
    const NEAR: f32 = 1.0 / 512.0;
    let (width, height) = (size.to_f32().width, size.to_f32().height);
    let mut matrix = gfx::Affine::IDENTITY;
    for op in ops {
        let rect = match op {
            PaintOp::Save => continue,
            PaintOp::SetMatrix { transform } => {
                matrix = *transform;
                continue;
            }
            PaintOp::ClearRect { rect } => *rect,
            PaintOp::DrawRect { rect, flags }
                if flags.shader.is_none()
                    && flags.color.a == u8::MAX
                    && flags.blur <= 0.0
                    && flags.style == PaintStyle::Fill
                    && flags.blend_mode == BlendMode::SrcOver =>
            {
                *rect
            }
            PaintOp::DrawColor { blend_mode, .. } => return *blend_mode == BlendMode::Src,
            PaintOp::WritePixels {
                x: 0,
                y: 0,
                size: written,
                ..
            } => return *written == size,
            _ => return false,
        };
        let [_, b, c, _, _, _] = matrix.0;
        let covered = matrix.map_rect(rect);
        return b == 0.0
            && c == 0.0
            && covered.x <= NEAR
            && covered.y <= NEAR
            && covered.right() >= width - NEAR
            && covered.bottom() >= height - NEAR;
    }
    false
}

/// How the GPU draws by some mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    /// As it draws.
    Blended,
    /// On a layer that is put back by the mode.
    OnLayer,
    /// In place of what is there.
    Replacing,
    /// Taking away what is there, whatever the color.
    Clearing,
}

fn how(mode: BlendMode) -> How {
    match mode {
        // vello_gpu: these are a pipeline's blend state, any other on a draw
        // is a layer that only it is on.
        BlendMode::SrcOver
        | BlendMode::DstOver
        | BlendMode::DstOut
        | BlendMode::SrcATop
        | BlendMode::Xor
        | BlendMode::Plus
        | BlendMode::Screen => How::Blended,
        // On a layer as they are recorded, for what they take away outside of
        // a draw: on a draw, only a CPU has them.
        BlendMode::SrcIn | BlendMode::DstIn | BlendMode::SrcOut | BlendMode::DstATop => {
            How::Blended
        }
        BlendMode::Src => How::Replacing,
        BlendMode::Clear => How::Clearing,
        BlendMode::Multiply
        | BlendMode::Overlay
        | BlendMode::Darken
        | BlendMode::Lighten
        | BlendMode::ColorDodge
        | BlendMode::ColorBurn
        | BlendMode::HardLight
        | BlendMode::SoftLight
        | BlendMode::Difference
        | BlendMode::Exclusion
        | BlendMode::Hue
        | BlendMode::Saturation
        | BlendMode::Color
        | BlendMode::Luminosity => How::OnLayer,
    }
}

/// The most draws that share a layer: each is held against all before it.
const MOST_ON_A_LAYER: usize = 256;

/// The layer that is open for draws by a mode.
struct Group {
    mode: BlendMode,
    /// Where they are, in the canvas's pixels.
    drawn: Vec<Rect>,
}

impl Group {
    /// Whether a draw by `mode`, `at` that place, joins those that are on it.
    fn takes(&mut self, mode: BlendMode, at: Rect) -> bool {
        let meets = |it: &Rect| it.x0 < at.x1 && at.x0 < it.x1 && it.y0 < at.y1 && at.y0 < it.y1;
        let takes = self.mode == mode
            && self.drawn.len() < MOST_ON_A_LAYER
            && !self.drawn.iter().any(meets);
        if takes {
            self.drawn.push(at);
        }
        takes
    }
}

struct GpuCanvas<'a> {
    player: Player<'a, Scene>,
    group: Option<Group>,
    /// What there is where the canvas is cleared: nothing, or opaque black.
    opaque: bool,
    /// Nothing is there yet to be cleared.
    is_blank: bool,
    /// An opaque canvas isn't, for now, where a clip has its edge.
    lets_through: bool,
}

/// Plays `drawing` on `scene` (empty, of its size), over `picture`, if the one
/// that the canvas has shows. Whether there is something that only a CPU draws,
/// and the scene isn't all.
pub(crate) fn build_canvas_scene(
    scene: &mut Scene,
    on_gpu: &mut OnGpu,
    drawing: &CanvasDrawing<'_>,
    picture: Option<TextureId>,
    cache: &VelloCache,
) -> bool {
    let _scene = trace_event::trace_event!("raster::canvas_scene");
    let mut canvas = GpuCanvas {
        player: Player::new(scene, on_gpu, cache, Affine::IDENTITY),
        group: None,
        opaque: drawing.opaque,
        is_blank: picture.is_none() && !drawing.opaque,
        lets_through: false,
    };
    // In the scene, for the modes that blend with it: what a target is cleared
    // to is behind the scene.
    let all = canvas.player.visible;
    if let Some(picture) = picture {
        let paint = super::texture_paint(picture);
        canvas.player.context.fill(FillDraw::new(all, &paint));
    } else if drawing.opaque {
        canvas.fill(all, Color::BLACK, BlendMode::SrcOver);
    }
    let CanvasDrawing { ops, part, .. } = drawing;
    for op in ops.get(..part.start).unwrap_or_default() {
        if let Some(op) = left_by(op) {
            canvas.player.draw(&op);
        }
    }
    for op in ops.get(part.clone()).unwrap_or_default() {
        canvas.draw(op);
    }
    canvas.player.finish();
    if canvas.lets_through {
        canvas.fill(all, Color::BLACK, BlendMode::DstOver);
    }
    canvas.player.cpu_only
}

impl GpuCanvas<'_> {
    fn draw(&mut self, op: &PaintOp) {
        let flags = match op {
            // The matrix is no layer's.
            PaintOp::SetMatrix { .. } => return self.player.draw(op),
            PaintOp::ClearRect { .. } if self.is_blank => return,
            PaintOp::DrawColor {
                color,
                blend_mode: BlendMode::Src,
            } => return self.replace_all(*color),
            PaintOp::WritePixels { x, y, size, pixels } => {
                return self.write_pixels(*x, *y, *size, pixels);
            }
            // After what took some of an opaque canvas away. In a clip, this puts
            // it back as far as the clip lets it.
            PaintOp::DrawColor {
                blend_mode: BlendMode::DstOver,
                ..
            } => {
                self.lets_through |= self.opaque;
                None
            }
            op => flags(op),
        };
        let mode = flags.map(|flags| flags.blend_mode);
        let how = mode.map_or(How::Blended, how);
        match (how, mode) {
            (How::OnLayer, Some(mode)) => self.begin_group(mode, op),
            _ => self.end_group(),
        }
        let op = match how {
            How::Blended => Cow::Borrowed(op),
            How::OnLayer => Cow::Owned(by_mode(op, BlendMode::SrcOver)),
            How::Replacing => Cow::Owned(self.replacing(op)),
            How::Clearing if self.opaque => Cow::Owned(in_black(op, BlendMode::SrcOver)),
            How::Clearing => Cow::Owned(in_black(op, BlendMode::DstOut)),
        };
        self.player.draw(&op);
        self.is_blank &= is_state(&op);
    }

    /// What `op` is to be drawn as to be there alone, all that is in the clip
    /// being cleared.
    fn replacing(&mut self, op: &PaintOp) -> PaintOp {
        if self.clips() == 0 {
            return by_mode(op, BlendMode::SrcOver);
        }
        // At the clip's edge there is some of what was.
        self.player.draw(&in_black(op, BlendMode::DstOut));
        by_mode(op, BlendMode::Plus)
    }

    /// How many clips there are on the context.
    fn clips(&self) -> usize {
        let pushed = self.player.saves.iter().flat_map(|save| &save.pushed);
        pushed
            .filter(|pushed| matches!(pushed, Pushed::Clip { .. }))
            .count()
    }

    /// Clears `rect`, whose edges are between pixels.
    fn clear(&mut self, rect: Rect) {
        if self.opaque {
            self.fill(rect, Color::BLACK, BlendMode::SrcOver);
        } else if !self.is_blank {
            self.fill(rect, Color::BLACK, BlendMode::DstOut);
        }
    }

    fn fill(&mut self, rect: Rect, fill: Color, mode: BlendMode) {
        let paint = PaintRef::from(color(fill)).with_blend_mode(blend_mode(mode));
        self.player.context.fill(FillDraw::new(rect, paint));
    }

    /// Has a layer to draw `op` on that is put back by `mode`: the one that is
    /// open, if it is, and nothing on it is where `op` draws, as that would be
    /// under it before `mode` has blended it.
    fn begin_group(&mut self, mode: BlendMode, op: &PaintOp) {
        // An empty path is nowhere.
        let bounds = compositor_paint::op_bounds(op).unwrap_or_default();
        let to_canvas = self.player.transform;
        let seen = to_canvas.transform_rect_bbox(super::rect(bounds));
        // Two may share a pixel at their edges.
        let at = seen.inflate(1.0, 1.0);
        let group = self.group.as_mut();
        if group.is_some_and(|group| group.takes(mode, at)) {
            return;
        }
        self.end_group();
        self.player.save_layer(None, 1.0, Some(blend_mode(mode)));
        let drawn = vec![at];
        self.group = Some(Group { mode, drawn });
    }

    /// Puts the layer that is open back, if one is.
    fn end_group(&mut self) {
        if self.group.take().is_some() {
            let transform = self.player.transform;
            self.player.restore();
            self.player.transform = transform;
        }
    }

    /// `color` in place of all that is in the clip.
    fn replace_all(&mut self, color: Color) {
        self.end_group();
        if self.player.hidden > 0 {
            return;
        }
        let all = self.player.visible;
        if !self.is_blank {
            self.fill(all, Color::BLACK, BlendMode::DstOut);
        }
        if color.a > 0 {
            // At the clip's edge there is some of what was.
            self.fill(all, color, BlendMode::Plus);
            self.is_blank = false;
        }
    }

    /// `pixels` in place of what is there, whatever the clip: in order with the
    /// draws, as one more.
    fn write_pixels(&mut self, x: u32, y: u32, size: Size, pixels: &[u8]) {
        self.end_group();
        let mut pushed = self.player.saves.iter().flat_map(|save| &save.pushed);
        if pushed.any(|p| matches!(p, Pushed::Layer | Pushed::ClippedToPaths { .. })) {
            skipped("WritePixels: inside a layer");
            return;
        }
        let (Ok(width), Ok(height)) = (u16::try_from(size.width), u16::try_from(size.height))
        else {
            skipped("pixels with a side over 65535");
            return;
        };
        for _ in 0..self.clips() {
            self.player.context.pop_clip();
        }
        let rect = Rect::from_origin_size(
            (f64::from(x), f64::from(y)),
            (f64::from(width), f64::from(height)),
        );
        self.clear(rect);
        let pixmap = Arc::new(premultiplied_pixmap(pixels.to_vec(), width, height));
        let images = Scene::textures(self.player.resources);
        // With no room for them, the picture isn't recorded.
        if let Some(id) = images.and_then(|images| images.texture_once(&pixmap)) {
            let at = Affine::translate((rect.x0, rect.y0));
            let paint = super::texture_paint(id).with_transform(at);
            self.player.context.fill(FillDraw::new(rect, &paint));
        }
        self.player.push_clips_again();
        self.is_blank = false;
    }
}

/// `op` drawn by `mode`.
fn by_mode(op: &PaintOp, mode: BlendMode) -> PaintOp {
    let mut op = op.clone();
    if let Some(flags) = super::flags_mut(&mut op) {
        flags.blend_mode = mode;
    }
    op
}

/// All that `op` draws on in black, by `mode`.
fn in_black(op: &PaintOp, mode: BlendMode) -> PaintOp {
    if let PaintOp::DrawImage { dst, .. } = op {
        let flags = PaintFlags {
            blend_mode: mode,
            ..PaintFlags::fill(Color::BLACK)
        };
        return PaintOp::DrawRect { rect: *dst, flags };
    }
    let mut op = by_mode(op, mode);
    if let Some(flags) = super::flags_mut(&mut op) {
        flags.color = Color::BLACK;
        flags.shader = None;
    }
    op
}
