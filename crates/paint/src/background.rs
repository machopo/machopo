//! A background layer's geometry (Blink's `BackgroundImageGeometry`) and
//! its gradient as a shader (`CSSGradientValue`'s color stop resolution and
//! `Gradient`): where the image's first tile goes, how big it is, whether
//! it repeats, and what area the layer fills.

use std::sync::Arc;

use base::numerics::clamp_round;
use compositor_paint::{
    ColorInterpolation, DisplayItemList, FilterQuality, GradientShader, GradientShaderKind,
    GradientStop, ShaderImage, TileMode, TiledShader,
};
use computed_style::{
    BackgroundImage, BackgroundLayer, BackgroundRepeat, BackgroundSize, ColorInterpolationMethod,
    ColorSpace, ComputedStyle, CssColor, Gradient, GradientItem, GradientKind, HorizontalSide,
    ImageRendering, ImageUrl, LengthPercentage, LengthPercentageOrAuto, LinearDirection,
    RadialShape, RadialSize, VerticalSide,
};
use gfx::{Affine, Color, Image, ImageData, PointF, RectF, SizeF};

/// The part of a text node's data drawn as selected (Blink's
/// `LayoutSelection` state of its `LayoutText`), UTF-16 (an end past the
/// data's: the selection goes on after it); and whether in the active
/// colors (its frame has the focus on a page that has, Blink's
/// `FrameSelection::FrameIsFocusedAndActive`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSelection {
    pub range: std::ops::Range<u32>,
    pub active: bool,
}

/// Active IME composition underline on a text node (Blink's
/// `DocumentMarker::kComposition` / `ImeTextSpan`), in UTF-16 code-unit
/// offsets into the text node's data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositionUnderline {
    /// Full preedit range drawn with a 1 CSS px solid underline.
    pub range: std::ops::Range<u32>,
    /// Optional active clause subrange drawn with a 2 CSS px thick underline.
    pub thick: Option<std::ops::Range<u32>>,
}

/// The colors selected text with no `::selection` style is drawn in, its
/// background and its text (Blink's `LayoutTheme::
/// ActiveSelectionBackgroundColor` and the like): the active ones while
/// the page has the focus, else the inactive.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SelectionColors {
    pub background: Color,
    pub text: Color,
}

impl SelectionColors {
    /// The active ones of `colors`.
    pub fn active(colors: &gfx::SystemColors) -> Self {
        Self {
            background: colors.highlight,
            text: colors.highlight_text,
        }
    }

    /// The inactive ones of `colors`.
    pub fn inactive(colors: &gfx::SystemColors) -> Self {
        Self {
            background: colors.inactive_highlight,
            text: colors.inactive_highlight_text,
        }
    }
}

/// Where the caret is drawn (Blink's `FrameCaret`, which paints it with
/// its block's foreground, `CaretDisplayItemClient`), while it is shown:
/// `block` is the element of the box whose lines it is on (the box's
/// parent's for an anonymous block's), or that holds it with none.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Caret {
    pub at: CaretPosition,
    pub block: gfx::NodeId,
}

/// Where a caret is (Blink's `PositionWithAffinity`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CaretPosition {
    /// Before the UTF-16 code unit `offset` of text node `text`'s data
    /// (at its end: after it), with `affinity` breaking soft-wrap ties.
    Text {
        text: gfx::NodeId,
        offset: u32,
        affinity: gfx::CaretAffinity,
    },
    /// At a `<br>`, where its line's text ends.
    Break(gfx::NodeId),
    /// In an empty editable element, where its line would start (Blink's
    /// `LocalCaretRectForEmptyElement`): its first available font's
    /// ascent and descent, in a line `line_height` high. When painting over a
    /// text control's visible placeholder, `allow_lines` lets the caret land on
    /// the placeholder fragment's first line and `color` overrides the
    /// placeholder's color with the editor's `caret-color`.
    Empty {
        element: gfx::NodeId,
        ascent: f32,
        descent: f32,
        line_height: f32,
        color: Option<gfx::Color>,
        allow_lines: bool,
    },
}

/// How an out-of-process `<iframe>` (`blink::RemoteFrameView`) paints in
/// its parent document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteFramePaint {
    /// Live child process: emits a foreign-layer `DisplayItemKind::RemoteFrame`
    /// chunk that the compositor turns into a `SurfaceLayer`.
    Live,
    /// Child process crashed: parent paints a sad frame placeholder inside the
    /// iframe's content box (`ChildFrameCompositingHelper::ChildFrameGone`).
    Crashed,
}

/// What paint draws from the document rather than from the fragments and
/// their styles: SVG images' paint, the frames animations are at, canvases'
/// bitmaps, the selection.
pub trait PaintImages {
    /// A style that is painted shows an image that nobody asked for, which
    /// so never comes: the host's mistake, if it loads images.
    fn image_not_asked_for(&self, url: &ImageUrl) {
        let _ = url;
    }

    /// Current animation frame index for raster image `image_id` (`0` for
    /// still images or animations on their first frame).
    fn image_frame(&self, image_id: u64) -> u32 {
        let _ = image_id;
        0
    }

    /// The snapshot of the canvas `element`'s bitmap (Blink's
    /// `HTMLCanvasElement::Snapshot`), decoded pixels; `None` if it shows
    /// nothing (no context, or nothing drawn on a transparent one). The
    /// same `ImageData` (by id) while the bitmap doesn't change. None by
    /// default: no canvas has anything.
    fn canvas(&self, element: gfx::NodeId) -> Option<ImageData> {
        let _ = element;
        None
    }

    /// Out-of-process `<iframe>` state for `element`, if it hosts a remote
    /// frame (`None` for local iframes and other elements).
    fn remote_frame(&self, element: gfx::NodeId) -> Option<RemoteFramePaint> {
        let _ = element;
        None
    }

    /// Whether the canvas `element` has pictures that the GPU draws, by WebGL or as a 2D
    /// context's: they are shown in a layer of its own.
    fn canvas_layer(&self, element: gfx::NodeId) -> bool {
        let _ = element;
        false
    }

    /// Whether the video `element` has something that shows its pictures.
    fn video(&self, element: gfx::NodeId) -> bool {
        let _ = element;
        false
    }

    /// SVG image `image` (layout's number for it) painted to be drawn into
    /// a box `size` big, CSS px (Blink's `SVGImageForContainer`): its paint,
    /// the one list, and the size of the space it is in, which the box
    /// scales to. `None` by default, and for a size not painted yet: the
    /// renderer paints it then, and `client`'s items again.
    fn svg_image(
        &self,
        image: u64,
        size: SizeF,
        client: Option<gfx::NodeId>,
    ) -> Option<(Arc<DisplayItemList>, SizeF)> {
        let _ = (image, size, client);
        None
    }

    /// What of text node `text` is drawn as selected, if any. None by
    /// default.
    fn selection(&self, text: gfx::NodeId) -> Option<TextSelection> {
        let _ = text;
        None
    }

    /// Active IME composition underline on text node `text`, if any. None by
    /// default.
    fn composition(&self, text: gfx::NodeId) -> Option<CompositionUnderline> {
        let _ = text;
        None
    }

    /// How far the animation of `bar`, a `<progress>` whose position isn't
    /// known, is: from 0 to where it starts again, 1 (Blink's
    /// `LayoutProgress::AnimationProgress`). At its start by default.
    fn progress_animation(&self, bar: gfx::NodeId) -> f64 {
        let _ = bar;
        0.0
    }

    /// The caret, while it is shown. None by default.
    fn caret(&self) -> Option<Caret> {
        None
    }

    /// The colors selected text with no `::selection` style is drawn in,
    /// the active or the inactive ones: by default the default system
    /// colors'.
    fn selection_colors(&self, active: bool) -> SelectionColors {
        let colors = gfx::SystemColors::DEFAULT;
        if active {
            SelectionColors::active(&colors)
        } else {
            SelectionColors::inactive(&colors)
        }
    }
}

/// Nothing but what the fragments and their styles have.
impl PaintImages for () {}

/// What one layer draws: `rect` filled with `shader`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LayerPaint {
    pub(crate) rect: RectF,
    pub(crate) shader: TiledShader,
}

/// `length`, against `basis` for a percentage.
fn resolve(length: &LengthPercentage, basis: f32) -> f32 {
    length.resolve(basis)
}

/// What a background image has of a natural size: each dimension, and a
/// ratio (width over height), any of which it may lack (an SVG image; a
/// gradient has none).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Natural {
    width: Option<f32>,
    height: Option<f32>,
    ratio: Option<f32>,
}

impl Natural {
    /// A bitmap's: none if it is empty on an axis, which then sizes as a
    /// gradient does.
    fn of_size(size: SizeF) -> Self {
        if size.width <= 0.0 || size.height <= 0.0 {
            return Self::default();
        }
        Self {
            width: Some(size.width),
            height: Some(size.height),
            ratio: Some(size.width / size.height),
        }
    }
}

/// The size of the layer's tile (css-backgrounds 3, "background-size",
/// with css-images 3's default sizing algorithm), before `round`: what
/// `background-size` gives, an axis it leaves `auto` through the natural
/// ratio, else the natural dimension, else the positioning area's; `cover`
/// and `contain` scale the ratio to the area, without one the area.
pub(crate) fn tile_size(size: &BackgroundSize, natural: Natural, area: SizeF) -> SizeF {
    let ratio = natural.ratio.filter(|r| *r > 0.0 && r.is_finite());
    match size {
        BackgroundSize::Cover | BackgroundSize::Contain => {
            let Some(r) = ratio else {
                return area;
            };
            // The natural size scaled, or a box of the ratio.
            let n = match (natural.width, natural.height) {
                (Some(w), Some(h)) if w > 0.0 && h > 0.0 => SizeF::new(w, h),
                _ => SizeF::new(r, 1.0),
            };
            let (sx, sy) = (area.width / n.width, area.height / n.height);
            let scale = if *size == BackgroundSize::Cover {
                sx.max(sy)
            } else {
                sx.min(sy)
            };
            SizeF::new(n.width * scale, n.height * scale)
        }
        BackgroundSize::Explicit(width, height) => {
            let length = |v: &LengthPercentageOrAuto, basis: f32| match v {
                LengthPercentageOrAuto::Auto => None,
                LengthPercentageOrAuto::LengthPercentage(v) => Some(resolve(v, basis).max(0.0)),
            };
            match (length(width, area.width), length(height, area.height)) {
                (Some(w), Some(h)) => SizeF::new(w, h),
                (Some(w), None) => SizeF::new(
                    w,
                    ratio.map_or(natural.height.unwrap_or(area.height), |r| w / r),
                ),
                (None, Some(h)) => SizeF::new(
                    ratio.map_or(natural.width.unwrap_or(area.width), |r| h * r),
                    h,
                ),
                (None, None) => match (natural.width, natural.height, ratio) {
                    (Some(w), Some(h), _) => SizeF::new(w, h),
                    (Some(w), None, Some(r)) => SizeF::new(w, w / r),
                    (None, Some(h), Some(r)) => SizeF::new(h * r, h),
                    // A ratio alone: contained in the area.
                    (None, None, Some(_)) => tile_size(&BackgroundSize::Contain, natural, area),
                    (w, h, None) => SizeF::new(w.unwrap_or(area.width), h.unwrap_or(area.height)),
                },
            }
        }
    }
}

/// How one axis tiles: the tile's size and start on it, the gap after
/// each tile, and whether it repeats.
struct Axis {
    size: f32,
    start: f32,
    spacing: f32,
    repeats: bool,
}

/// The tiles on one axis of the positioning area (`origin`, `extent`) for
/// a tile of `size`: `round` has already resized it; `space` places as
/// many as fit edge to edge, or one where `background-position` says if
/// fewer than two do.
fn axis(
    repeat: BackgroundRepeat,
    size: f32,
    origin: f32,
    extent: f32,
    position: &computed_style::PositionComponent,
) -> Axis {
    let positioned = origin + position.resolve(extent - size);
    match repeat {
        BackgroundRepeat::Space => {
            let count = (extent / size).floor();
            if count >= 2.0 {
                return Axis {
                    size,
                    start: origin,
                    spacing: (extent - count * size) / (count - 1.0),
                    repeats: true,
                };
            }
            Axis {
                size,
                start: positioned,
                spacing: 0.0,
                repeats: false,
            }
        }
        BackgroundRepeat::NoRepeat => Axis {
            size,
            start: positioned,
            spacing: 0.0,
            repeats: false,
        },
        BackgroundRepeat::Repeat | BackgroundRepeat::Round => Axis {
            size,
            start: positioned,
            spacing: 0.0,
            repeats: true,
        },
    }
}

/// `round`: the tile resized to fit a whole number of times, at least
/// once (css-backgrounds 3, "background-repeat").
fn rounded(size: f32, extent: f32) -> f32 {
    if size <= 0.0 || extent <= 0.0 {
        return size;
    }
    extent / (extent / size).round().max(1.0)
}

/// How `style`'s `image-rendering` samples an image that is scaled
/// (Blink's `ComputedStyle::GetInterpolationQuality`).
pub(crate) fn image_filter(style: &ComputedStyle) -> FilterQuality {
    match style.rare_inherited.image_rendering {
        ImageRendering::Auto => FilterQuality::Medium,
        ImageRendering::OptimizeContrast => FilterQuality::Low,
        ImageRendering::CrispEdges | ImageRendering::Pixelated => FilterQuality::None,
    }
}

/// `image` at the frame its animation is at.
pub(crate) fn at_its_frame(image: &ImageData, images: &dyn PaintImages) -> ImageData {
    match images.image_frame(image.id) {
        frame if frame == image.frame_index => image.clone(),
        frame => image.with_frame_index(frame),
    }
}

/// What `image` shows at `dsf` device pixels per CSS px, its natural size in
/// CSS px, and how many of its pixels there are for each of those (more
/// than one in an `image-set()`: Blink's `StyleImage::ImageScaleFactor`).
/// `None` if there is nothing to show yet, or at all.
pub(crate) fn find_image<'a>(
    image: &'a BackgroundImage,
    images: &dyn PaintImages,
    dsf: f32,
) -> Option<(Source<'a>, Natural, f32)> {
    let (shown, resolution) = image.shown(dsf)?;
    let (source, natural) = match shown {
        BackgroundImage::None | BackgroundImage::Set(_) => return None,
        BackgroundImage::Url(url) => match url
            .image()
            .or_else(|| {
                images.image_not_asked_for(url);
                None
            })?
            .loaded()?
        {
            Image::Raster(data, size) => (
                Source::Image(at_its_frame(data, images)),
                Natural::of_size(SizeF::new(size.width as f32, size.height as f32)),
            ),
            Image::Svg(image, natural) => {
                let natural = Natural {
                    width: natural.width,
                    height: natural.height,
                    ratio: match (natural.width, natural.height) {
                        (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some(w / h),
                        _ => natural.ratio,
                    },
                };
                (Source::Svg(image.id()), natural)
            }
        },
        BackgroundImage::Gradient(gradient) => (Source::Gradient(gradient), Natural::default()),
    };
    let natural = Natural {
        width: natural.width.map(|w| w / resolution),
        height: natural.height.map(|h| h / resolution),
        ratio: natural.ratio,
    };
    Some((source, natural, resolution))
}

/// What `layer` draws: its tile in `positioning` (the `background-origin`
/// box), filling `painting` (the `background-clip` box, or the canvas),
/// snapped to device pixels, `dsf` of them per CSS px. `None` if it draws
/// nothing: no image yet, an empty tile or area.
pub(crate) fn layer_paint(
    style: &ComputedStyle,
    layer: &BackgroundLayer,
    images: &dyn PaintImages,
    client: Option<gfx::NodeId>,
    painting: RectF,
    positioning: RectF,
    dsf: f32,
) -> Option<LayerPaint> {
    let snap = |v: f32| (v * dsf).round() / dsf;
    let (image, natural, _) = find_image(&layer.image, images, dsf)?;
    if painting.width <= 0.0 || painting.height <= 0.0 {
        return None;
    }
    let area = SizeF::new(positioning.width, positioning.height);
    let mut tile = tile_size(&layer.size, natural, area);
    let (repeat_x, repeat_y) = layer.repeat;
    let auto = |v: &LengthPercentageOrAuto| *v == LengthPercentageOrAuto::Auto;
    let (auto_width, auto_height) = match &layer.size {
        BackgroundSize::Explicit(w, h) => (auto(w), auto(h)),
        _ => (false, false),
    };
    if repeat_x == BackgroundRepeat::Round {
        let width = rounded(tile.width, area.width);
        // `round` on one axis only, with `auto` on the other: the other
        // keeps the ratio.
        if repeat_y != BackgroundRepeat::Round && auto_height && tile.width > 0.0 {
            tile.height *= width / tile.width;
        }
        tile.width = width;
    }
    if repeat_y == BackgroundRepeat::Round {
        let height = rounded(tile.height, area.height);
        if repeat_x != BackgroundRepeat::Round && auto_width && tile.height > 0.0 {
            tile.width *= height / tile.height;
        }
        tile.height = height;
    }
    // Blink sizes the tile in `LayoutUnit`s, 1/64 px: one smaller on an
    // axis is empty (an extreme ratio's, `contain`ed).
    if tile.width < 1.0 / 64.0 || tile.height < 1.0 / 64.0 {
        return None;
    }
    // Whole device pixels, at least one, as Blink snaps the tile size
    // (`BackgroundImageGeometry`): a fractional tile repeated would blend
    // its neighbours' edges into each other.
    let length = |v: f32| (v * dsf).round().max(1.0) / dsf;
    tile = SizeF::new(length(tile.width), length(tile.height));
    let x = axis(
        repeat_x,
        tile.width,
        positioning.x,
        area.width,
        &layer.position_x,
    );
    let y = axis(
        repeat_y,
        tile.height,
        positioning.y,
        area.height,
        &layer.position_y,
    );
    // The tile starts on a device pixel, as Blink snaps the phase.
    let tile_rect = RectF::new(snap(x.start), snap(y.start), x.size, y.size);
    // On an axis that doesn't repeat, only the tile's band is drawn.
    let mut rect = painting;
    if !x.repeats {
        rect = intersect_x(rect, tile_rect.x, tile_rect.right());
    }
    if !y.repeats {
        rect = intersect_y(rect, tile_rect.y, tile_rect.bottom());
    }
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return None;
    }
    // One tile covers all there is to fill: it is drawn once, not repeated
    // (Blink's `DrawTiledBackground`). `repeat` is the initial value, so
    // that is most gradients, and raster draws one that repeats into a
    // bitmap of its whole tile first, every time. The tile's far edges are
    // a sum, a little off the area's at a scale such as 1.5: nothing of a
    // gap that small would show.
    let slack = 1.0 / 64.0;
    let once = tile_rect.x <= rect.x + slack
        && tile_rect.y <= rect.y + slack
        && tile_rect.right() >= rect.right() - slack
        && tile_rect.bottom() >= rect.bottom() - slack;
    let image = match image {
        Source::Image(data) => ShaderImage::Image(data),
        // Painted for the tile's size, or the layer waits for it.
        Source::Svg(image) => {
            let (record, size) = images.svg_image(image, tile_rect.size(), client)?;
            ShaderImage::Record { record, size }
        }
        Source::Gradient(gradient) => ShaderImage::Gradient(gradient_shader(
            style,
            gradient,
            SizeF::new(tile_rect.width, tile_rect.height),
        )),
    };
    Some(LayerPaint {
        rect,
        shader: TiledShader {
            image,
            tile: tile_rect,
            spacing: SizeF::new(x.spacing, y.spacing),
            repeat_x: x.repeats && !once,
            repeat_y: y.repeats && !once,
            transform: Affine::IDENTITY,
            filter: image_filter(style),
            decal: false,
        },
    })
}

pub(crate) enum Source<'a> {
    Image(ImageData),
    /// An SVG image, by layout's number for it.
    Svg(u64),
    Gradient(&'a Gradient),
}

fn intersect_x(rect: RectF, x0: f32, x1: f32) -> RectF {
    let (a, b) = (rect.x.max(x0), rect.right().min(x1));
    RectF::new(a, rect.y, (b - a).max(0.0), rect.height)
}

fn intersect_y(rect: RectF, y0: f32, y1: f32) -> RectF {
    let (a, b) = (rect.y.max(y0), rect.bottom().min(y1));
    RectF::new(rect.x, a, rect.width, (b - a).max(0.0))
}

// --- gradients -------------------------------------------------------------

/// `gradient` as an image as big as `rect`, there.
pub(crate) fn one_tile(style: &ComputedStyle, gradient: &Gradient, rect: RectF) -> TiledShader {
    TiledShader {
        image: ShaderImage::Gradient(gradient_shader(style, gradient, rect.size())),
        tile: rect,
        spacing: SizeF::new(0.0, 0.0),
        repeat_x: false,
        repeat_y: false,
        transform: Affine::IDENTITY,
        filter: image_filter(style),
        decal: false,
    }
}

/// The gradient in a tile of `size` (css-images 3): its line or rays, and
/// its stops placed along them, ready for Skia.
pub(crate) fn gradient_shader(
    style: &ComputedStyle,
    gradient: &Gradient,
    size: SizeF,
) -> GradientShader {
    let (w, h) = (size.width, size.height);
    match &gradient.kind {
        GradientKind::Linear(direction) => {
            // The direction as an angle, clockwise from up: a corner's is
            // perpendicular to the diagonal between the two corners next
            // to it, into its quadrant (Blink turns it into an angle too,
            // so a corner and its angle draw the same pixels).
            let degrees = match *direction {
                LinearDirection::Angle(degrees) => f64::from(degrees),
                LinearDirection::To(x, y) => {
                    let sx = match x {
                        Some(HorizontalSide::Left) => -1.0,
                        Some(HorizontalSide::Right) => 1.0,
                        None => 0.0,
                    };
                    let sy = match y {
                        Some(VerticalSide::Top) => -1.0,
                        Some(VerticalSide::Bottom) => 1.0,
                        None => 0.0,
                    };
                    let (vx, vy) = if sx != 0.0 && sy != 0.0 {
                        (sx * f64::from(h), sy * f64::from(w))
                    } else {
                        (sx, sy)
                    };
                    vx.atan2(-vy).to_degrees()
                }
            };
            let radians = degrees.to_radians();
            #[expect(
                clippy::cast_possible_truncation,
                reason = "a sine and a cosine, within ±1: an f32 holds them"
            )]
            let (dx, dy) = (radians.sin() as f32, -radians.cos() as f32);
            // The line through the center, as long as it takes for the
            // perpendiculars at its ends to touch the corners.
            let length = (w * dx).abs() + (h * dy).abs();
            let center = PointF::new(w / 2.0, h / 2.0);
            let start = PointF::new(center.x - dx * length / 2.0, center.y - dy * length / 2.0);
            let (stops, from, to) = place_stops(style, gradient, length, false);
            let at = |t: f32| PointF::new(start.x + dx * t, start.y + dy * t);
            GradientShader {
                kind: GradientShaderKind::Linear {
                    start: at(from),
                    end: at(to),
                },
                stops,
                tile_mode: tile_mode(gradient),
                transform: Affine::IDENTITY,
                interpolation: ColorInterpolation::Premultiplied,
            }
        }
        GradientKind::Radial {
            shape,
            size: extent,
            position,
        } => {
            let center = PointF::new(position.x.resolve(w), position.y.resolve(h));
            let (rx, ry) = radii(*shape, extent, center, size);
            // A degenerate shape is drawn as a tiny one: the last color
            // everywhere, as css-images asks.
            const TINY: f32 = 1e-3;
            let (rx, ry) = (rx.max(TINY), ry.max(TINY));
            let (stops, from, to) = place_stops(style, gradient, rx, true);
            // An ellipse: the circle scaled vertically about its center.
            let ellipse = Affine::translate(center.x, center.y)
                .then(&Affine::scale(1.0, ry / rx))
                .then(&Affine::translate(-center.x, -center.y));
            GradientShader {
                kind: GradientShaderKind::TwoPointConical {
                    start: center,
                    start_radius: from,
                    end: center,
                    end_radius: to,
                },
                stops,
                tile_mode: tile_mode(gradient),
                transform: ellipse,
                interpolation: ColorInterpolation::Premultiplied,
            }
        }
        GradientKind::Conic { from, position } => {
            let center = PointF::new(position.x.resolve(w), position.y.resolve(h));
            // A turn is a line of 360 degrees: its stops can be before it
            // or past it, which only the ones between show.
            let (stops, start, end) = place_stops(style, gradient, 360.0, false);
            GradientShader {
                kind: GradientShaderKind::Sweep {
                    center,
                    start_angle: start,
                    end_angle: end,
                },
                stops,
                tile_mode: tile_mode(gradient),
                // The backend's angles are from the x axis and within one
                // turn, CSS's from "up": the whole of it is rotated
                // (Blink's `ConicGradient::CreateShader`).
                transform: Affine::translate(center.x, center.y)
                    .then(&Affine::rotate(from - 90.0))
                    .then(&Affine::translate(-center.x, -center.y)),
                interpolation: ColorInterpolation::Premultiplied,
            }
        }
    }
}

/// `repeating-*`'s stops repeat; the others' end colors extend.
fn tile_mode(gradient: &Gradient) -> TileMode {
    if gradient.repeating {
        TileMode::Repeat
    } else {
        TileMode::Clamp
    }
}

/// A radial gradient's ending shape's radii (css-images 3, "radial-size").
fn radii(shape: RadialShape, size: &RadialSize, center: PointF, area: SizeF) -> (f32, f32) {
    let (w, h) = (area.width, area.height);
    let (left, right, top, bottom) = (
        center.x.abs(),
        (w - center.x).abs(),
        center.y.abs(),
        (h - center.y).abs(),
    );
    let side = |closest: bool| {
        let pick = |a: f32, b: f32| if closest { a.min(b) } else { a.max(b) };
        (pick(left, right), pick(top, bottom))
    };
    match size {
        RadialSize::Circle(r) => (*r, *r),
        RadialSize::Ellipse(x, y) => (resolve(x, w), resolve(y, h)),
        RadialSize::ClosestSide | RadialSize::FarthestSide => {
            let (x, y) = side(*size == RadialSize::ClosestSide);
            match shape {
                RadialShape::Circle => {
                    let r = if *size == RadialSize::ClosestSide {
                        x.min(y)
                    } else {
                        x.max(y)
                    };
                    (r, r)
                }
                RadialShape::Ellipse => (x, y),
            }
        }
        RadialSize::ClosestCorner | RadialSize::FarthestCorner => {
            let closest = *size == RadialSize::ClosestCorner;
            // The corner's offsets from the center: the nearest (or
            // farthest) side on each axis.
            let (dx, dy) = side(closest);
            match shape {
                RadialShape::Circle => {
                    let r = (dx * dx + dy * dy).sqrt();
                    (r, r)
                }
                // Through the corner, with the ratio the same keyword's
                // side would give.
                RadialShape::Ellipse => {
                    if dx == 0.0 || dy == 0.0 {
                        return (0.0, 0.0);
                    }
                    let scale = std::f32::consts::SQRT_2;
                    (dx * scale, dy * scale)
                }
            }
        }
    }
}

/// The stops placed along a line of `length` px, or around a turn of
/// `length` degrees (css-images 4, "color stop fixup"), hints and non-sRGB
/// interpolation turned into stops, and offsets made 0 to 1 for the backend:
/// returns them with where on the line offsets 0 and 1 are. A radial
/// gradient (`radial`) can't start before its center: a non-repeating one
/// starts at the color there.
fn place_stops(
    style: &ComputedStyle,
    gradient: &Gradient,
    length: f32,
    radial: bool,
) -> (Vec<GradientStop>, f32, f32) {
    // Each stop's color and position, `None` until fixed up; each hint
    // after the stop before it.
    let mut stops: Vec<(CssColor, Option<f32>)> = Vec::new();
    let mut hints: Vec<(usize, f32)> = Vec::new();
    for item in gradient.items.iter() {
        match item {
            GradientItem::Stop(color, position) => {
                stops.push((
                    style.resolve_css(color),
                    position.as_ref().map(|p| p.resolve(length)),
                ));
            }
            GradientItem::Hint(position) => {
                #[expect(
                    clippy::arithmetic_side_effects,
                    reason = "a hint comes after a stop (the gradient's grammar)"
                )]
                let after = stops.len() - 1;
                hints.push((after, position.resolve(length)))
            }
        }
    }
    // CSS Images 4 allows a single color stop, which paints a solid color
    // everywhere (even with `longer hue` or `repeating-*`).
    if stops.len() == 1 {
        let color = stops[0].0.to_srgb_u8();
        return (
            vec![
                GradientStop { offset: 0.0, color },
                GradientStop { offset: 1.0, color },
            ],
            0.0,
            length.max(1e-3),
        );
    }
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "single-stop gradients returned above, and the grammar requires at least one stop"
    )]
    let last = stops.len() - 1;
    if stops[0].1.is_none() {
        stops[0].1 = Some(0.0);
    }
    if stops[last].1.is_none() {
        stops[last].1 = Some(length);
    }
    // Never before an earlier one.
    let mut max = f32::MIN;
    for stop in &mut stops {
        if let Some(p) = &mut stop.1 {
            *p = p.max(max);
            max = *p;
        }
    }
    spread_evenly(&mut stops);

    let all_legacy = stops.iter().all(|(c, _)| c.is_legacy());
    let method = gradient.interpolation.unwrap_or(if all_legacy {
        ColorInterpolationMethod::SRGB
    } else {
        ColorInterpolationMethod::OKLAB
    });

    let mut placed: Vec<(f32, Color)> = Vec::new();
    if method.space == ColorSpace::Srgb && all_legacy {
        // Zero-subdivision fast path for legacy 8-bit sRGB gradients.
        for (i, &(color, position)) in stops.iter().enumerate() {
            let pos = position.unwrap();
            let srgb = color.to_srgb_u8();
            placed.push((pos, srgb));
            if let Some(&(_, hint)) = hints.iter().find(|(after, _)| *after == i) {
                #[expect(
                    clippy::arithmetic_side_effects,
                    reason = "a hint is between two stops (the gradient's grammar)"
                )]
                let next = i + 1;
                let (next_color, next_pos) = (stops[next].0.to_srgb_u8(), stops[next].1.unwrap());
                placed.extend(hint_stops(pos, srgb, next_pos, next_color, hint));
            }
        }
    } else {
        // Non-sRGB, out-of-gamut, or missing-component gradients: evaluate in
        // `method` using adaptive recursive subdivision into premultiplied sRGB
        // stops so `GradientShader` stays 8-bit sRGB across process boundaries.
        for i in 0..last {
            #[expect(
                clippy::arithmetic_side_effects,
                reason = "i < last == stops.len() - 1"
            )]
            let next = i + 1;
            let (c0, p0) = (stops[i].0, stops[i].1.unwrap());
            let (c1, p1) = (stops[next].0, stops[next].1.unwrap());
            let hint = hints.iter().find(|(after, _)| *after == i).map(|&(_, h)| h);
            if i == 0 && !gradient.repeating && p0 > 0.0 && c0.missing != 0 {
                push_stop_dedup(&mut placed, p0, c0.to_srgb_u8());
            }
            if p1 <= p0 {
                if i == 0 {
                    push_stop_dedup(&mut placed, p0, c0.to_srgb_u8());
                }
                push_stop_dedup(&mut placed, p1, c1.to_srgb_u8());
                continue;
            }
            subdivide_gradient_segment(&mut placed, p0, c0, p1, c1, hint, method);
        }
        let (last_color, last_pos) = (stops[last].0, stops[last].1.unwrap());
        if !gradient.repeating && last_pos < length && last_color.missing != 0 {
            push_stop_dedup(&mut placed, last_pos, last_color.to_srgb_u8());
        }
    }
    normalize(placed, length, gradient.repeating, radial)
}

/// Premultiplied sRGB midpoint error tolerance for adaptive gradient
/// subdivision (sub-half-LSB in 8-bit sRGB).
const SUBDIV_TOL: f64 = 0.4 / 255.0;

/// Caps adaptive subdivision at `2^8 = 256` intervals per adjacent stop pair
/// (smooth segments stop much earlier; depth 8 only fires on steep sRGB gamma
/// knees or gamut-clipping corners).
const MAX_SUBDIV_DEPTH: u8 = 8;

fn push_stop_dedup(placed: &mut Vec<(f32, Color)>, pos: f32, color: Color) {
    if placed.last() != Some(&(pos, color)) {
        placed.push((pos, color));
    }
}

fn css_to_clipped_srgb_f64(c: &CssColor) -> [f64; 4] {
    let srgb = match c.space {
        ColorSpace::SrgbLegacy | ColorSpace::Srgb => *c,
        _ => c.convert(ColorSpace::Srgb),
    };
    let mut out = [0.0f64; 4];
    for (i, slot) in out.iter_mut().enumerate() {
        if !srgb.is_missing(i) {
            let v = f64::from(srgb.components[i]);
            if !v.is_nan() {
                *slot = v.clamp(0.0, 1.0);
            }
        }
    }
    out
}

fn srgb_f64_to_u8(c: [f64; 4]) -> Color {
    Color::rgba(
        clamp_round(c[0] * 255.0),
        clamp_round(c[1] * 255.0),
        clamp_round(c[2] * 255.0),
        clamp_round(c[3] * 255.0),
    )
}

/// True when the midpoint `cm` deviates from the premultiplied linear sRGB
/// midpoint of `c0` and `c1` by more than [`SUBDIV_TOL`].
fn premul_midpoint_exceeds_tol(c0: [f64; 4], cm: [f64; 4], c1: [f64; 4]) -> bool {
    let a0 = c0[3];
    let am = cm[3];
    let a1 = c1[3];
    if (am - 0.5 * (a0 + a1)).abs() > SUBDIV_TOL {
        return true;
    }
    for i in 0..3 {
        let lin = 0.5 * (c0[i] * a0 + c1[i] * a1);
        if (cm[i] * am - lin).abs() > SUBDIV_TOL {
            return true;
        }
    }
    false
}

/// Samples a single segment `(p0, c0) -> (p1, c1)` (with `p1 > p0`) in
/// `method`'s color space (applying any CSS Images 4 color hint in that space)
/// via adaptive recursive subdivision into premultiplied 8-bit sRGB stops.
fn subdivide_gradient_segment(
    placed: &mut Vec<(f32, Color)>,
    p0: f32,
    c0: CssColor,
    p1: f32,
    c1: CssColor,
    hint: Option<f32>,
    method: ColorInterpolationMethod,
) {
    let span = p1 - p0;
    let eval_t = |t: f64| -> [f64; 4] {
        css_to_clipped_srgb_f64(&c0.interpolate(&c1, t, method.space, method.hue))
    };
    let s0 = eval_t(0.0);
    let s1 = eval_t(1.0);
    let hint_exponent = if let Some(hint) = hint {
        let h = ((f64::from(hint) - f64::from(p0)) / f64::from(span)).clamp(0.0, 1.0);
        if h <= 0.0 {
            push_stop_dedup(placed, p0, srgb_f64_to_u8(s0));
            push_stop_dedup(placed, p0, srgb_f64_to_u8(s1));
            push_stop_dedup(placed, p1, srgb_f64_to_u8(s1));
            return;
        }
        if h >= 1.0 {
            push_stop_dedup(placed, p0, srgb_f64_to_u8(s0));
            push_stop_dedup(placed, p1, srgb_f64_to_u8(s0));
            push_stop_dedup(placed, p1, srgb_f64_to_u8(s1));
            return;
        }
        if (h - 0.5).abs() >= 1e-6 {
            Some(0.5_f64.ln() / h.ln())
        } else {
            None
        }
    } else {
        None
    };

    // Polar spaces (e.g. `longer hue` where endpoints match at 0° and 360°) and
    // skewed color hints need at least 4 initial intervals so identical end or
    // midpoint colors cannot short-circuit subdivision.
    let min_depth = if method.space.is_polar() || hint_exponent.is_some() {
        2
    } else {
        1
    };

    let eval_x = |x: f64| -> [f64; 4] {
        let t = match hint_exponent {
            Some(exp) => x.powf(exp),
            None => x,
        };
        eval_t(t)
    };

    #[expect(clippy::too_many_arguments, reason = "internal recursive helper")]
    fn recurse(
        interior: &mut Vec<(f64, [f64; 4])>,
        x0: f64,
        c0: [f64; 4],
        x1: f64,
        c1: [f64; 4],
        depth: u8,
        min_depth: u8,
        eval_x: &dyn Fn(f64) -> [f64; 4],
    ) -> bool {
        let xm = 0.5 * (x0 + x1);
        let cm = eval_x(xm);
        let mid_needed = premul_midpoint_exceeds_tol(c0, cm, c1);
        if depth < MAX_SUBDIV_DEPTH && (depth < min_depth || mid_needed) {
            let start_len = interior.len();
            #[expect(
                clippy::arithmetic_side_effects,
                reason = "guarded by depth < MAX_SUBDIV_DEPTH (8)"
            )]
            let next_depth = depth + 1;
            let left_split = recurse(interior, x0, c0, xm, cm, next_depth, min_depth, eval_x);
            interior.push((xm, cm));
            let right_split = recurse(interior, xm, cm, x1, c1, next_depth, min_depth, eval_x);
            if !mid_needed && !left_split && !right_split {
                // Probing down to `min_depth` confirmed the whole span is
                // linear within tolerance; drop the forced probe midpoint so
                // straight segments (e.g. HSL edges) avoid 8-bit rounding drift.
                interior.truncate(start_len);
                return false;
            }
            return true;
        }
        false
    }

    let mut interior = Vec::new();
    recurse(&mut interior, 0.0, s0, 1.0, s1, 0, min_depth, &eval_x);
    push_stop_dedup(placed, p0, srgb_f64_to_u8(s0));
    for (x, color) in interior {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "normalized gradient segment offset in [0.0, 1.0]"
        )]
        let pos = p0 + (x as f32) * span;
        push_stop_dedup(placed, pos, srgb_f64_to_u8(color));
    }
    push_stop_dedup(placed, p1, srgb_f64_to_u8(s1));
}

/// The stops a color hint between `(p0, c0)` and `(p1, c1)` at `hint`
/// stands for: the curve css-images gives (the color halfway at the hint)
/// sampled at nine points, as Blink approximates it
/// (`CSSGradientValue::ReplaceColorHintsWithColorStops`).
fn hint_stops(p0: f32, c0: Color, p1: f32, c1: Color, hint: f32) -> Vec<(f32, Color)> {
    let span = p1 - p0;
    if span <= 0.0 {
        return Vec::new();
    }
    let h = ((hint - p0) / span).clamp(0.0, 1.0);
    if h <= 0.0 {
        // The next color from the start.
        return vec![(p0, c1)];
    }
    if h >= 1.0 {
        return vec![(p1, c0)];
    }
    if (h - 0.5).abs() < 1e-6 {
        return Vec::new();
    }
    let exponent = 0.5f32.ln() / h.ln();
    (1..8)
        .map(|k| {
            let x = k as f32 / 8.0;
            (p0 + x * span, mix(c0, c1, x.powf(exponent)))
        })
        .collect()
}

/// `a` to `b` at `t`, premultiplied, as the gradient itself interpolates.
fn mix(a: Color, b: Color, t: f32) -> Color {
    let premul = |c: Color| {
        let alpha = c.a as f32 / 255.0;
        [
            c.r as f32 * alpha,
            c.g as f32 * alpha,
            c.b as f32 * alpha,
            c.a as f32,
        ]
    };
    let (pa, pb) = (premul(a), premul(b));
    let v: Vec<f32> = (0..4).map(|i| pa[i] + (pb[i] - pa[i]) * t).collect();
    let alpha = v[3] / 255.0;
    let channel = |x: f32| {
        if alpha > 0.0 {
            clamp_round::<u8>(x / alpha)
        } else {
            0
        }
    };
    Color::rgba(
        channel(v[0]),
        channel(v[1]),
        channel(v[2]),
        clamp_round::<u8>(v[3]),
    )
}

/// The stops with no position spread evenly between their neighbours: the
/// first and the last have one.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "indices into `stops`: the first and the last stops have positions, so a run \
              without one has a stop before it (start >= 0) and after it (end < len)"
)]
fn spread_evenly<T>(stops: &mut [(T, Option<f32>)]) {
    let mut i = 0;
    while i < stops.len() {
        if stops[i].1.is_some() {
            i += 1;
            continue;
        }
        let start = i - 1;
        let mut end = i;
        while stops[end].1.is_none() {
            end += 1;
        }
        let (a, b) = (stops[start].1.unwrap(), stops[end].1.unwrap());
        let steps = (end - start) as f32;
        for (k, stop) in stops[start + 1..end].iter_mut().enumerate() {
            stop.1 = Some(a + (b - a) * (k + 1) as f32 / steps);
        }
        i = end;
    }
}

/// Placed stops (in order) as Skia takes them: offsets 0 to 1 between the
/// first and the last, with where those are on the line.
fn normalize(
    mut placed: Vec<(f32, Color)>,
    length: f32,
    repeating: bool,
    radial: bool,
) -> (Vec<GradientStop>, f32, f32) {
    let first = placed[0].0;
    let (last, last_color) = *placed.last().expect("a gradient has stops");
    let span = last - first;
    if repeating && span <= 1e-4 {
        // Nothing to repeat: the last color everywhere (css-images 4,
        // "color stop fixup"; WPT's `normalization-*-degenerate`).
        let color = last_color;
        let stops = vec![
            GradientStop { offset: 0.0, color },
            GradientStop { offset: 1.0, color },
        ];
        return (stops, 0.0, 1.0);
    }
    if radial {
        if repeating {
            // Rings can't start inside the center: move the pattern out
            // by whole periods, which repeats it the same.
            if first < 0.0 {
                let shift = (-first / span).ceil() * span;
                for stop in &mut placed {
                    stop.0 += shift;
                }
            }
        } else if first < 0.0 {
            // What is before the center isn't seen: start at its color.
            let at_center = color_at(&placed, 0.0);
            placed.retain(|(p, _)| *p > 0.0);
            placed.insert(0, (0.0, at_center));
            if placed.len() == 1 {
                placed.push((0.0, at_center));
            }
        }
    }
    // A repeating gradient's line is its period, from the first stop to
    // the last. Another's is its own line, longer if the stops are
    // outside it: never shorter, as a line much shorter than a pixel (the
    // stops all at one place) makes the side of a sharp edge a pixel is
    // on a matter of rounding.
    let (mut first, mut last) = (placed[0].0, placed.last().expect("a gradient has stops").0);
    if !repeating {
        first = first.min(0.0);
        last = last.max(length);
    }
    let span = (last - first).max(1e-3);
    let stops = placed
        .iter()
        .map(|&(p, color)| GradientStop {
            offset: ((p - first) / span).clamp(0.0, 1.0),
            color,
        })
        .collect();
    (stops, first, first + span)
}

/// The color the placed stops give at `position`.
fn color_at(placed: &[(f32, Color)], position: f32) -> Color {
    let after = placed.iter().position(|(p, _)| *p >= position);
    match after {
        None => placed.last().expect("a gradient has stops").1,
        Some(0) => placed[0].1,
        Some(i) => {
            #[expect(clippy::arithmetic_side_effects, reason = "i > 0: matched above")]
            let before = i - 1;
            let (p0, c0) = placed[before];
            let (p1, c1) = placed[i];
            if p1 <= p0 {
                c1
            } else {
                mix(c0, c1, (position - p0) / (p1 - p0))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use computed_style::{GradientPosition, PositionComponent, StyleColor};

    use super::*;

    fn px(v: f32) -> LengthPercentageOrAuto {
        LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(v))
    }

    #[test]
    fn sizes_keep_the_ratio_unless_both_are_given() {
        let natural = Natural::of_size(SizeF::new(40.0, 20.0));
        let area = SizeF::new(100.0, 100.0);
        let auto = || LengthPercentageOrAuto::Auto;
        let size = |w, h| tile_size(&BackgroundSize::Explicit(w, h), natural, area);
        assert_eq!(size(auto(), auto()), SizeF::new(40.0, 20.0));
        assert_eq!(size(px(80.0), auto()), SizeF::new(80.0, 40.0));
        assert_eq!(size(auto(), px(10.0)), SizeF::new(20.0, 10.0));
        assert_eq!(size(px(10.0), px(30.0)), SizeF::new(10.0, 30.0));
        assert_eq!(
            tile_size(&BackgroundSize::Cover, natural, area),
            SizeF::new(200.0, 100.0)
        );
        assert_eq!(
            tile_size(&BackgroundSize::Contain, natural, area),
            SizeF::new(100.0, 50.0)
        );
        // A gradient has no natural size: the area's.
        assert_eq!(
            tile_size(
                &BackgroundSize::Explicit(px(10.0), auto()),
                Natural::default(),
                area
            ),
            SizeF::new(10.0, 100.0)
        );
        assert_eq!(
            tile_size(&BackgroundSize::Cover, Natural::default(), area),
            area
        );
    }

    /// An SVG image's: one natural dimension, a ratio, or neither (css-images
    /// 3's default sizing algorithm, as Chrome 152 sizes them).
    #[test]
    fn sizes_from_what_an_svg_image_has() {
        let area = SizeF::new(60.0, 30.0);
        let auto = || LengthPercentageOrAuto::Auto;
        let natural = |width, height, ratio| Natural {
            width,
            height,
            ratio,
        };
        let size = |n, w, h| tile_size(&BackgroundSize::Explicit(w, h), n, area);
        // A ratio alone: contained.
        let square = natural(None, None, Some(1.0));
        assert_eq!(size(square, auto(), auto()), SizeF::new(30.0, 30.0));
        assert_eq!(size(square, px(10.0), auto()), SizeF::new(10.0, 10.0));
        // Neither: the area's, or what is given of it.
        let none = natural(None, None, None);
        assert_eq!(size(none, auto(), auto()), area);
        assert_eq!(size(none, px(10.0), auto()), SizeF::new(10.0, 30.0));
        // One dimension: the other through the ratio, else the area's.
        assert_eq!(
            size(natural(Some(20.0), None, Some(2.0)), auto(), auto()),
            SizeF::new(20.0, 10.0)
        );
        assert_eq!(
            size(natural(None, Some(20.0), Some(2.0)), auto(), auto()),
            SizeF::new(40.0, 20.0)
        );
        assert_eq!(
            size(natural(Some(20.0), None, None), auto(), auto()),
            SizeF::new(20.0, 30.0)
        );
        assert_eq!(
            tile_size(&BackgroundSize::Cover, square, area),
            SizeF::new(60.0, 60.0)
        );
    }

    #[test]
    fn space_and_round_fit_whole_tiles() {
        let start = PositionComponent::START;
        let space = axis(BackgroundRepeat::Space, 30.0, 5.0, 100.0, &start);
        // Three fit: 10px left over, shared by the two gaps.
        assert_eq!(
            (space.start, space.spacing, space.repeats),
            (5.0, 5.0, true)
        );
        let one = axis(
            BackgroundRepeat::Space,
            60.0,
            0.0,
            100.0,
            &PositionComponent::CENTER,
        );
        assert_eq!((one.start, one.repeats), (20.0, false));
        assert_eq!(rounded(30.0, 100.0), 100.0 / 3.0);
        // 2.5 tiles: three, not two.
        assert_eq!(rounded(40.0, 100.0), 100.0 / 3.0);
        assert_eq!(rounded(80.0, 100.0), 100.0);
        assert_eq!(rounded(300.0, 100.0), 100.0);
    }

    /// An image that is 20x10.
    fn image() -> BackgroundImage {
        let image = computed_style::StyleImage::default();
        let size = gfx::Size::new(20, 10);
        image.settle(Some(Image::Raster(ImageData::new(&b"x"[..]), size)));
        let url = ImageUrl::from("i");
        url.set_image(&image.into());
        BackgroundImage::Url(url)
    }

    fn image_layer(
        size: BackgroundSize,
        repeat: (BackgroundRepeat, BackgroundRepeat),
    ) -> BackgroundLayer {
        BackgroundLayer {
            image: image(),
            position_x: PositionComponent::START,
            position_y: PositionComponent::START,
            size,
            repeat,
            attachment: computed_style::BackgroundAttachment::Scroll,
            clip: computed_style::BackgroundClip::Box(computed_style::BackgroundBox::BorderBox),
            origin: computed_style::BackgroundBox::PaddingBox,
            blend_mode: computed_style::BlendMode::Normal,
        }
    }

    #[test]
    fn tiles_are_whole_device_pixels() {
        let area = RectF::new(0.0, 0.0, 66.0, 10.0);
        let paint = |layer: &BackgroundLayer, dsf: f32| {
            layer_paint(&style(), layer, &(), None, area, area, dsf).unwrap()
        };
        use BackgroundRepeat::*;
        // `round` across, the height kept in ratio: 22x11.
        let round = paint(&image_layer(BackgroundSize::AUTO, (Round, NoRepeat)), 1.0);
        assert_eq!(round.shader.tile, RectF::new(0.0, 0.0, 22.0, 11.0));
        // A fractional size: whole pixels, at least one.
        let thin = image_layer(
            BackgroundSize::Explicit(px(10.4), px(0.3)),
            (Repeat, Repeat),
        );
        assert_eq!(paint(&thin, 1.0).shader.tile.size(), SizeF::new(10.0, 1.0));
        // At 2x, half pixels.
        assert_eq!(paint(&thin, 2.0).shader.tile.size(), SizeF::new(10.5, 0.5));
    }

    /// Repeated only where one tile leaves some of the area to fill: past
    /// any one of its edges.
    #[test]
    fn a_tile_that_covers_the_area_is_drawn_once() {
        let positioning = RectF::new(10.0, 10.0, 100.0, 50.0);
        let mut layer = image_layer(
            BackgroundSize::AUTO,
            (BackgroundRepeat::Repeat, BackgroundRepeat::Repeat),
        );
        layer.image = BackgroundImage::Gradient(
            gradient(
                GradientKind::Linear(LinearDirection::Angle(0.0)),
                vec![stop(RED, None), stop(BLUE, None)],
                false,
            )
            .into(),
        );
        let repeats = |painting: RectF| {
            let paint =
                layer_paint(&style(), &layer, &(), None, painting, positioning, 1.0).unwrap();
            assert_eq!(paint.rect, painting);
            assert_eq!(paint.shader.tile, positioning);
            (paint.shader.repeat_x, paint.shader.repeat_y)
        };
        assert_eq!(repeats(positioning), (false, false));
        assert_eq!(repeats(positioning.inset(5.0)), (false, false));
        for past in [
            RectF::new(9.0, 10.0, 101.0, 50.0),
            RectF::new(10.0, 9.0, 100.0, 51.0),
            RectF::new(10.0, 10.0, 101.0, 50.0),
            RectF::new(10.0, 10.0, 100.0, 51.0),
        ] {
            assert_eq!(repeats(past), (true, true), "{past:?}");
        }
    }

    fn style() -> ComputedStyle {
        ComputedStyle::initial()
    }

    fn gradient(kind: GradientKind, items: Vec<GradientItem>, repeating: bool) -> Gradient {
        Gradient {
            kind,
            interpolation: None,
            repeating,
            items: items.into(),
        }
    }

    const RED: Color = Color::rgb(255, 0, 0);
    const BLUE: Color = Color::rgb(0, 0, 255);

    fn stop(color: Color, at: Option<LengthPercentage>) -> GradientItem {
        GradientItem::Stop(
            StyleColor::Rgba(color),
            at.map(GradientPosition::LengthPercentage),
        )
    }

    fn hint(at: LengthPercentage) -> GradientItem {
        GradientItem::Hint(GradientPosition::LengthPercentage(at))
    }

    /// A conic gradient's turn is a line of 360 degrees, turned about its
    /// center to start up plus `from`; stops outside the turn make the line
    /// longer, and repeating ones make their period the line.
    #[test]
    fn conic_gradients_go_round_their_center() {
        let conic = |from, items, repeating| {
            let kind = GradientKind::Conic {
                from,
                position: computed_style::Position2D {
                    x: PositionComponent {
                        from_end: false,
                        offset: LengthPercentage::Percent(25.0),
                    },
                    y: PositionComponent {
                        from_end: true,
                        offset: LengthPercentage::Px(10.0),
                    },
                },
            };
            let gradient = gradient(kind, items, repeating);
            gradient_shader(&style(), &gradient, SizeF::new(100.0, 60.0))
        };
        let sweep = |start_angle, end_angle| GradientShaderKind::Sweep {
            center: PointF::new(25.0, 50.0),
            start_angle,
            end_angle,
        };
        let at = |color, degrees| {
            GradientItem::Stop(
                StyleColor::Rgba(color),
                Some(GradientPosition::Angle(degrees)),
            )
        };
        let shader = conic(0.0, vec![stop(RED, None), stop(BLUE, None)], false);
        assert_eq!(shader.kind, sweep(0.0, 360.0));
        assert_eq!(shader.tile_mode, TileMode::Clamp);
        // The center stays; right of it, the x axis, comes to be up.
        let map = |x, y| shader.transform.map_point(PointF::new(x, y));
        assert_eq!(map(25.0, 50.0), PointF::new(25.0, 50.0));
        assert_eq!(map(35.0, 50.0), PointF::new(25.0, 40.0));
        // `from`: clockwise from there, so to the right.
        let shader = conic(90.0, vec![stop(RED, None), stop(BLUE, None)], false);
        let map = |x, y| shader.transform.map_point(PointF::new(x, y));
        assert_eq!(map(35.0, 50.0), PointF::new(35.0, 50.0));
        // An angle and a percentage of the turn, a hint between.
        let shader = conic(
            0.0,
            vec![
                at(RED, 90.0),
                GradientItem::Hint(GradientPosition::Angle(135.0)),
                stop(BLUE, Some(LengthPercentage::Percent(50.0))),
            ],
            false,
        );
        assert_eq!(shader.kind, sweep(0.0, 360.0));
        let offsets = |shader: &GradientShader| {
            let last = shader.stops.last().unwrap();
            (shader.stops[0].offset, last.offset)
        };
        assert_eq!(offsets(&shader), (0.25, 0.5));
        // Past the turn both ways.
        let shader = conic(0.0, vec![at(RED, -90.0), at(BLUE, 450.0)], false);
        assert_eq!(shader.kind, sweep(-90.0, 450.0));
        assert_eq!(offsets(&shader), (0.0, 1.0));
        let shader = conic(0.0, vec![at(RED, -30.0), at(BLUE, 60.0)], true);
        assert_eq!(shader.kind, sweep(-30.0, 60.0));
        assert_eq!(shader.tile_mode, TileMode::Repeat);
    }

    #[test]
    fn linear_gradients_reach_the_corners() {
        let to = |x, y| GradientKind::Linear(LinearDirection::To(x, y));
        let items = vec![stop(RED, None), stop(BLUE, None)];
        let size = SizeF::new(200.0, 100.0);
        let shader = gradient_shader(
            &style(),
            &gradient(to(None, Some(VerticalSide::Bottom)), items.clone(), false),
            size,
        );
        assert_eq!(
            shader.kind,
            GradientShaderKind::Linear {
                start: PointF::new(100.0, 0.0),
                end: PointF::new(100.0, 100.0)
            }
        );
        // CSS's gradients mix premultiplied, along their line as it is.
        assert_eq!(shader.interpolation, ColorInterpolation::Premultiplied);
        assert!(shader.transform.is_identity());
        assert_eq!(shader.tile_mode, TileMode::Clamp);
        let shader = gradient_shader(
            &style(),
            &gradient(
                GradientKind::Linear(LinearDirection::Angle(90.0)),
                items.clone(),
                false,
            ),
            size,
        );
        let GradientShaderKind::Linear { start, end } = shader.kind else {
            panic!()
        };
        assert!((start.x - 0.0).abs() < 1e-3 && (end.x - 200.0).abs() < 1e-3);
        // To a corner: the line is perpendicular to the other diagonal, so
        // the corner itself is where it ends.
        let shader = gradient_shader(
            &style(),
            &gradient(
                to(Some(HorizontalSide::Right), Some(VerticalSide::Bottom)),
                items,
                false,
            ),
            size,
        );
        let GradientShaderKind::Linear { start, end } = shader.kind else {
            panic!()
        };
        let (dx, dy) = (end.x - start.x, end.y - start.y);
        // Perpendicular to (200, -100).
        assert!((dx * 200.0 - dy * 100.0).abs() < 1e-2);
        // The corner (200, 100) projects onto the end.
        let along = |p: PointF| ((p.x - start.x) * dx + (p.y - start.y) * dy) / (dx * dx + dy * dy);
        assert!((along(PointF::new(200.0, 100.0)) - 1.0).abs() < 1e-4);
        assert!(along(PointF::new(0.0, 0.0)).abs() < 1e-4);
    }

    #[test]
    fn stops_are_fixed_up() {
        let pct = |v| Some(LengthPercentage::Percent(v));
        let green = Color::rgb(0, 128, 0);
        let g = gradient(
            GradientKind::Linear(LinearDirection::To(None, Some(VerticalSide::Bottom))),
            vec![
                stop(RED, pct(20.0)),
                stop(green, None),
                stop(green, None),
                // Before the one before it: moved up to it.
                stop(BLUE, pct(10.0)),
                stop(RED, None),
            ],
            false,
        );
        let (stops, from, to) = place_stops(&style(), &g, 100.0, false);
        let offsets: Vec<f32> = stops.iter().map(|s| s.offset).collect();
        // 20, 20, 20, 20, 100 px, on the gradient's own line.
        assert_eq!((from, to), (0.0, 100.0));
        assert_eq!(offsets, [0.2, 0.2, 0.2, 0.2, 1.0]);
        // Stops past the line's ends make it longer.
        let g = gradient(
            GradientKind::Linear(LinearDirection::To(None, Some(VerticalSide::Bottom))),
            vec![
                stop(RED, Some(LengthPercentage::Px(-50.0))),
                stop(BLUE, pct(150.0)),
            ],
            false,
        );
        let (stops, from, to) = place_stops(&style(), &g, 100.0, false);
        assert_eq!((from, to), (-50.0, 150.0));
        assert_eq!((stops[0].offset, stops[1].offset), (0.0, 1.0));
        let g = gradient(
            GradientKind::Linear(LinearDirection::To(None, Some(VerticalSide::Bottom))),
            vec![
                stop(RED, None),
                stop(Color::rgb(0, 0, 0), None),
                stop(BLUE, None),
            ],
            false,
        );
        let (stops, ..) = place_stops(&style(), &g, 100.0, false);
        assert_eq!(stops[1].offset, 0.5);
        // A hint off the middle becomes stops between its two.
        let g = gradient(
            GradientKind::Linear(LinearDirection::To(None, Some(VerticalSide::Bottom))),
            vec![
                stop(RED, None),
                hint(LengthPercentage::Percent(25.0)),
                stop(BLUE, None),
            ],
            false,
        );
        let (stops, ..) = place_stops(&style(), &g, 100.0, false);
        assert_eq!(stops.len(), 9);
        // Halfway at the hint: the stop at 25% is half red, half blue.
        let quarter = stops
            .iter()
            .find(|s| (s.offset - 0.25).abs() < 1e-6)
            .unwrap();
        assert_eq!(quarter.color, Color::rgb(128, 0, 128));
    }

    #[test]
    fn repeating_gradients_repeat_their_stops() {
        let px = |v| Some(LengthPercentage::Px(v));
        let g = gradient(
            GradientKind::Radial {
                shape: RadialShape::Circle,
                size: RadialSize::Circle(50.0),
                position: computed_style::Position2D::CENTER,
            },
            vec![stop(RED, px(-10.0)), stop(BLUE, px(10.0))],
            true,
        );
        let shader = gradient_shader(&style(), &g, SizeF::new(100.0, 100.0));
        // Moved out by one period (20px).
        assert_eq!(
            shader.kind,
            GradientShaderKind::TwoPointConical {
                start: PointF::new(50.0, 50.0),
                start_radius: 10.0,
                end: PointF::new(50.0, 50.0),
                end_radius: 30.0,
            }
        );
        assert_eq!(shader.tile_mode, TileMode::Repeat);
        assert!(shader.transform.is_identity(), "a circle");
        // Stops all at one place: the last color.
        let g = gradient(
            GradientKind::Linear(LinearDirection::To(None, Some(VerticalSide::Bottom))),
            vec![stop(RED, px(10.0)), stop(BLUE, px(10.0))],
            true,
        );
        let (stops, ..) = place_stops(&style(), &g, 100.0, false);
        assert!(stops.iter().all(|s| s.color == BLUE));
    }

    #[test]
    fn adaptive_gradient_subdivision_and_single_stop() {
        use computed_style::HueInterpolationMethod;

        let to_bottom = GradientKind::Linear(LinearDirection::To(None, Some(VerticalSide::Bottom)));
        let with_method = |items: Vec<GradientItem>,
                           method: Option<ColorInterpolationMethod>,
                           repeating: bool| Gradient {
            kind: to_bottom.clone(),
            interpolation: method,
            repeating,
            items: items.into(),
        };
        let hsl_longer = ColorInterpolationMethod {
            space: ColorSpace::Hsl,
            hue: HueInterpolationMethod::Longer,
        };
        let oklch = ColorInterpolationMethod {
            space: ColorSpace::Oklch,
            hue: HueInterpolationMethod::Shorter,
        };

        // Single stop paints a solid color even with `longer hue` or `repeating-*`.
        for repeating in [false, true] {
            let g = with_method(vec![stop(RED, None)], Some(hsl_longer), repeating);
            let (stops, from, to) = place_stops(&style(), &g, 100.0, false);
            assert_eq!((from, to), (0.0, 100.0));
            assert_eq!(stops.len(), 2);
            assert!(stops.iter().all(|s| s.color == RED));
        }

        // Legacy sRGB without hints stays on the zero-subdivision 2-stop fast path.
        let legacy = with_method(vec![stop(RED, None), stop(BLUE, None)], None, false);
        let (stops, ..) = place_stops(&style(), &legacy, 100.0, false);
        assert_eq!(stops.len(), 2);

        // Piecewise-linear HSL `red -> blue` (`longer hue`) prunes forced probe
        // midpoints and emits the 5 exact corner stops.
        let hsl_g = with_method(
            vec![stop(RED, None), stop(BLUE, None)],
            Some(hsl_longer),
            false,
        );
        let (stops, ..) = place_stops(&style(), &hsl_g, 100.0, false);
        assert_eq!(stops.len(), 5);
        assert_eq!(stops[1].color, Color::rgb(255, 255, 0));
        assert_eq!(stops[2].color, Color::rgb(0, 255, 0));
        assert_eq!(stops[3].color, Color::rgb(0, 255, 255));

        // Identical endpoints (`red -> red`) with `longer hue` must sweep 360°
        // through cyan at the midpoint instead of collapsing to solid red.
        let rainbow = with_method(
            vec![stop(RED, None), stop(RED, None)],
            Some(hsl_longer),
            false,
        );
        let (stops, ..) = place_stops(&style(), &rainbow, 100.0, false);
        let mid = stops
            .iter()
            .find(|s| (s.offset - 0.5).abs() < 1e-6)
            .expect("midpoint stop");
        assert_eq!(mid.color, Color::rgb(0, 255, 255));

        // Non-sRGB (`oklch`) subdivides within the depth cap and matches exact
        // `CssColor::interpolate` at offset 0.5 within 1 LSB.
        let ok_g = with_method(vec![stop(RED, None), stop(BLUE, None)], Some(oklch), false);
        let (stops, ..) = place_stops(&style(), &ok_g, 100.0, false);
        assert!(stops.len() > 2 && stops.len() <= 257);
        let expected_mid = CssColor::from_legacy_srgb(RED)
            .interpolate(
                &CssColor::from_legacy_srgb(BLUE),
                0.5,
                ColorSpace::Oklch,
                HueInterpolationMethod::Shorter,
            )
            .to_srgb_u8();
        let placed_pairs: Vec<(f32, Color)> = stops.iter().map(|s| (s.offset, s.color)).collect();
        let sampled_mid = color_at(&placed_pairs, 0.5);
        assert!(sampled_mid.r.abs_diff(expected_mid.r) <= 1);
        assert!(sampled_mid.g.abs_diff(expected_mid.g) <= 1);
        assert!(sampled_mid.b.abs_diff(expected_mid.b) <= 1);

        // Color hint inside `in oklch` puts the Oklch 50/50 color at 25%.
        let hinted = with_method(
            vec![
                stop(RED, None),
                hint(LengthPercentage::Percent(25.0)),
                stop(BLUE, None),
            ],
            Some(oklch),
            false,
        );
        let (stops, ..) = place_stops(&style(), &hinted, 100.0, false);
        let placed_pairs: Vec<(f32, Color)> = stops.iter().map(|s| (s.offset, s.color)).collect();
        let sampled_q = color_at(&placed_pairs, 0.25);
        assert!(sampled_q.r.abs_diff(expected_mid.r) <= 1);
        assert!(sampled_q.g.abs_diff(expected_mid.g) <= 1);
        assert!(sampled_q.b.abs_diff(expected_mid.b) <= 1);

        // Edge hints (0% / 100%) in non-sRGB produce hard transitions.
        let h0 = with_method(
            vec![
                stop(RED, None),
                hint(LengthPercentage::Percent(0.0)),
                stop(BLUE, None),
            ],
            Some(oklch),
            false,
        );
        let (stops, ..) = place_stops(&style(), &h0, 100.0, false);
        assert_eq!(stops[0].color, RED);
        assert_eq!(stops[1].offset, 0.0);
        assert_eq!(stops[1].color, BLUE);

        let h1 = with_method(
            vec![
                stop(RED, None),
                hint(LengthPercentage::Percent(100.0)),
                stop(BLUE, None),
            ],
            Some(oklch),
            false,
        );
        let (stops, ..) = place_stops(&style(), &h1, 100.0, false);
        assert_eq!(stops[1].offset, 1.0);
        assert_eq!(stops[1].color, RED);
        assert_eq!(stops[2].color, BLUE);

        // Missing hue on stop 0 carries forward from stop 1 at offset 0.
        let miss_hue = CssColor::new(ColorSpace::Oklch, [0.7, 0.2, 0.0, 1.0], 1 << 2);
        let green_hue = CssColor::new(ColorSpace::Oklch, [0.7, 0.2, 140.0, 1.0], 0);
        let carry_g = with_method(
            vec![
                GradientItem::Stop(StyleColor::from_css(miss_hue), None),
                GradientItem::Stop(StyleColor::from_css(green_hue), None),
            ],
            Some(oklch),
            false,
        );
        let (stops, ..) = place_stops(&style(), &carry_g, 100.0, false);
        assert_eq!(stops[0].color, green_hue.to_srgb_u8());

        // Piecewise-linear HSL `red -> lime` (`shorter hue`) probes 0.25/0.75
        // below `min_depth = 2`, then prunes those collinear midpoints so exact
        // straight edges emit only the 3 corner stops (`red`, `yellow`, `lime`).
        let lime = Color::rgb(0, 255, 0);
        let hsl_shorter = ColorInterpolationMethod {
            space: ColorSpace::Hsl,
            hue: HueInterpolationMethod::Shorter,
        };
        let hsl_half = with_method(
            vec![stop(RED, None), stop(lime, None)],
            Some(hsl_shorter),
            false,
        );
        let (stops, ..) = place_stops(&style(), &hsl_half, 100.0, false);
        assert_eq!(stops.len(), 3);
        assert_eq!(stops[1].color, Color::rgb(255, 255, 0));

        // Symmetric out-of-gamut S-curve (`2 -> -1` in sRGB) hits the exact
        // midpoint `0.5` at `x = 0.5`; `min_depth >= 1` is required so the
        // clipping knees at `x = 1/3` and `x = 2/3` are still probed and kept.
        let sym_oog = with_method(
            vec![
                GradientItem::Stop(
                    StyleColor::from_css(CssColor::new(ColorSpace::Srgb, [2.0, 0.0, 0.0, 1.0], 0)),
                    None,
                ),
                GradientItem::Stop(
                    StyleColor::from_css(CssColor::new(ColorSpace::Srgb, [-1.0, 0.0, 0.0, 1.0], 0)),
                    None,
                ),
            ],
            Some(ColorInterpolationMethod::SRGB),
            false,
        );
        let (stops, ..) = place_stops(&style(), &sym_oog, 100.0, false);
        let placed_pairs: Vec<(f32, Color)> = stops.iter().map(|s| (s.offset, s.color)).collect();
        assert_eq!(color_at(&placed_pairs, 0.25).r, 255);
        assert_eq!(color_at(&placed_pairs, 0.75).r, 0);

        // Out-of-gamut sRGB (`color(srgb 2 0 0) -> color(srgb 0 0 1)`) stays
        // clipped at r = 255 halfway across (t = 0.5 => r = 1.0, b = 0.5).
        let oog = with_method(
            vec![
                GradientItem::Stop(
                    StyleColor::from_css(CssColor::new(ColorSpace::Srgb, [2.0, 0.0, 0.0, 1.0], 0)),
                    None,
                ),
                GradientItem::Stop(
                    StyleColor::from_css(CssColor::new(ColorSpace::Srgb, [0.0, 0.0, 1.0, 1.0], 0)),
                    None,
                ),
            ],
            Some(ColorInterpolationMethod::SRGB),
            false,
        );
        let (stops, ..) = place_stops(&style(), &oog, 100.0, false);
        let placed_pairs: Vec<(f32, Color)> = stops.iter().map(|s| (s.offset, s.color)).collect();
        let mid_oog = color_at(&placed_pairs, 0.5);
        assert_eq!(mid_oog.r, 255);
        assert!(mid_oog.b.abs_diff(128) <= 1);
    }

    #[test]
    fn radial_sizes() {
        let center = PointF::new(20.0, 30.0);
        let area = SizeF::new(100.0, 50.0);
        assert_eq!(
            radii(RadialShape::Ellipse, &RadialSize::ClosestSide, center, area),
            (20.0, 20.0)
        );
        assert_eq!(
            radii(RadialShape::Circle, &RadialSize::FarthestSide, center, area),
            (80.0, 80.0)
        );
        assert_eq!(
            radii(
                RadialShape::Circle,
                &RadialSize::ClosestCorner,
                center,
                area
            ),
            (800.0f32.sqrt(), 800.0f32.sqrt())
        );
        let (rx, ry) = radii(
            RadialShape::Ellipse,
            &RadialSize::FarthestCorner,
            center,
            area,
        );
        assert!((rx - 80.0 * std::f32::consts::SQRT_2).abs() < 1e-3);
        assert!((ry - 30.0 * std::f32::consts::SQRT_2).abs() < 1e-3);
        assert_eq!(
            radii(
                RadialShape::Ellipse,
                &RadialSize::Ellipse(LengthPercentage::Percent(50.0), LengthPercentage::Px(5.0)),
                center,
                area
            ),
            (50.0, 5.0)
        );
    }

    /// An ellipse is its circle (of the horizontal radius) scaled
    /// vertically about the center, by the gradient's transform.
    #[test]
    fn an_ellipse_is_a_scaled_circle() {
        let g = gradient(
            GradientKind::Radial {
                shape: RadialShape::Ellipse,
                size: RadialSize::FarthestSide,
                position: computed_style::Position2D::CENTER,
            },
            vec![stop(RED, None), stop(BLUE, None)],
            false,
        );
        let shader = gradient_shader(&style(), &g, SizeF::new(100.0, 50.0));
        let center = PointF::new(50.0, 25.0);
        assert_eq!(
            shader.kind,
            GradientShaderKind::TwoPointConical {
                start: center,
                start_radius: 0.0,
                end: center,
                end_radius: 50.0,
            }
        );
        assert_eq!(shader.transform.map_point(center), center);
        assert_eq!(
            shader.transform.map_point(PointF::new(50.0, 75.0)),
            PointF::new(50.0, 50.0)
        );
        assert_eq!(
            shader.transform.map_point(PointF::new(100.0, 25.0)),
            PointF::new(100.0, 25.0)
        );
        assert_eq!(shader.tile_mode, TileMode::Clamp);
        assert_eq!(shader.interpolation, ColorInterpolation::Premultiplied);
    }
}
