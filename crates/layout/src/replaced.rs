//! Replaced elements: `<img>` (Blink's `LayoutImage`), `<iframe>`
//! (`LayoutIFrame`, whose content is its child frame's, laid out and
//! painted on its own), `<canvas>` (`LayoutHTMLCanvas`, as big as its
//! bitmap) and an outermost `<svg>` (`LayoutSVGRoot`, whose content is
//! laid out by [`crate::svg`]); and the images of `content` and
//! `list-style-image`, which generate a box of their own or replace an
//! element, and the symbols of counters, which generate one. Layout doesn't
//! load images; the renderer does.

use computed_style::{
    BackgroundImage, BoxSizing, ComputedStyle, CounterSymbol, Direction, Gradient,
    LengthPercentage, LengthPercentageOrAuto, ListStylePosition, MaxSize, ObjectFit,
};
use std::sync::Arc;

use gfx::{ImageData, RectF, Size, SizeF};

use crate::inline::TextLine;
use crate::svg::{SvgNaturalSize, SvgSource};

/// An image element's image as layout sees it (Blink's
/// `ImageResourceContent`, through `LayoutImage`).
#[derive(Debug, Clone, PartialEq)]
pub enum ImageState {
    /// Asked for, not here yet.
    Loading,
    Loaded {
        data: ImageData,
        size: Size,
    },
    /// An SVG image (Blink's `SVGImage`): the renderer's, by number, which
    /// paints it at whatever size it is laid out; its natural dimensions,
    /// each of which it may lack.
    Svg {
        image: u64,
        natural: SvgNaturalSize,
    },
    /// Couldn't be loaded or decoded.
    Failed,
}

/// One replaced element's image, as the box tree keeps it.
#[derive(Debug, Clone)]
pub(crate) struct Replaced {
    /// The image, once loaded.
    pub(crate) image: Option<ImageData>,
    /// A gradient that stands for an image (Blink's `GradientGeneratedImage`):
    /// it has no natural dimensions, nor a default size.
    pub(crate) gradient: Option<Arc<Gradient>>,
    /// A counter's symbol, in a line of its own.
    symbol: Option<SymbolInLine>,
    /// What it shows that isn't layout's.
    kind: Option<ReplacedKind>,
    /// The natural size of an image, of a canvas, its bitmap's, or of a video, its
    /// pictures', in CSS px; of a marker's image, what it is as big as
    /// ([`Replaced::marker`]).
    natural: Option<SizeF>,
    /// What it is sized as where it has no natural size (CSS's default
    /// object size): an iframe's 300×150. An image has none: without one
    /// loaded it takes only the room its style gives.
    default_size: Option<SizeF>,
    /// An outermost `<svg>`'s content.
    pub(crate) svg: Option<Arc<SvgSource>>,
    /// An outermost `<svg>`'s natural dimensions, as an SVG image's.
    svg_natural: Option<SvgNaturalSize>,
    /// An SVG image: the renderer's number for it, and its natural
    /// dimensions, which may be one, a ratio, or none.
    pub(crate) svg_image: Option<(u64, SvgNaturalSize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplacedKind {
    Canvas,
    Video,
    Control,
    /// Generated content as big as the block it is in ([`Replaced::generated`]).
    FillsBlock,
}

/// A counter's symbol in its box, which is as tall as a line of text in its
/// style.
#[derive(Debug, Clone, Copy, PartialEq)]
struct SymbolInLine {
    symbol: CounterSymbol,
    /// Where its shape goes, from the box's corner.
    shape: RectF,
    /// The line's baseline, from the box's top.
    baseline: f32,
}

/// The room between a marker's image or symbol and the list item's content,
/// px (Blink's `kCMarkerPaddingPx`).
pub(crate) const MARKER_PADDING: f32 = 7.0;

/// CSS's default object size (css-images 3, "default sizing algorithm").
const DEFAULT_OBJECT_SIZE: SizeF = SizeF::new(300.0, 150.0);

impl Replaced {
    pub(crate) fn new(state: Option<ImageState>) -> Self {
        let (image, natural, svg_image) = match state {
            Some(ImageState::Loaded { data, size }) => {
                let natural = SizeF::new(size.width as f32, size.height as f32);
                (Some(data), Some(natural), None)
            }
            Some(ImageState::Svg { image, natural }) => (None, None, Some((image, natural))),
            _ => (None, None, None),
        };
        Self {
            image,
            gradient: None,
            symbol: None,
            kind: None,
            natural,
            // An SVG image lacking a natural dimension takes the default
            // object size's there.
            default_size: svg_image.map(|_| DEFAULT_OBJECT_SIZE),
            svg: None,
            svg_natural: None,
            svg_image,
        }
    }

    /// An `<image>` of CSS that is an element's whole `content`, as shown
    /// at `device_scale_factor`: an `<img>`'s image, or a gradient, which
    /// is as big as the style says, 0 on an axis it says nothing of.
    pub(crate) fn styled(image: &BackgroundImage, device_scale_factor: f32) -> Self {
        let none = Self::new(None);
        // An `image-set()` with nothing to show has no size, as a gradient
        // (Blink's `StyleImageSet`).
        let Some((image, resolution)) = image.shown(device_scale_factor) else {
            return none;
        };
        let url = match image {
            BackgroundImage::Url(url) => url,
            BackgroundImage::Gradient(gradient) => {
                return Self {
                    gradient: Some(gradient.clone()),
                    ..none
                };
            }
            BackgroundImage::None | BackgroundImage::Set(_) => return none,
        };
        debug_assert!(
            url.image().is_some(),
            "a shown style's image wasn't loaded: {}",
            url.url
        );
        match url.loaded() {
            None => none,
            Some(gfx::Image::Raster(data, size)) => Self {
                image: Some(data.clone()),
                natural: Some(SizeF::new(
                    size.width as f32 / resolution,
                    size.height as f32 / resolution,
                )),
                ..none
            },
            Some(gfx::Image::Svg(image, natural)) => Self::new(Some(ImageState::Svg {
                image: image.id(),
                natural: SvgNaturalSize {
                    width: natural.width.map(|width| width / resolution),
                    height: natural.height.map(|height| height / resolution),
                    ..*natural
                },
            })),
        }
    }

    /// [`Replaced::styled`] in a pseudo-element: a gradient (what is made,
    /// not loaded) is as big as the block it is in (Blink's `LayoutObject::
    /// SetPseudoElementStyle` with `match_parent_size`).
    pub(crate) fn generated(image: &BackgroundImage, device_scale_factor: f32) -> Self {
        let made = !matches!(
            image.shown(device_scale_factor),
            Some((BackgroundImage::Url(_), _))
        );
        Self {
            kind: made.then_some(ReplacedKind::FillsBlock),
            ..Self::styled(image, device_scale_factor)
        }
    }

    /// A list item's marker's image: what has no size of its own is as if
    /// in a square of half the font's `ascent` (Blink's
    /// `LayoutListMarkerImage`). One that is loading has none.
    pub(crate) fn marker(image: &BackgroundImage, device_scale_factor: f32, ascent: f32) -> Self {
        let mut this = Self::styled(image, device_scale_factor);
        if let Some((BackgroundImage::Url(url), _)) = image.shown(device_scale_factor)
            && url.loaded().is_none()
        {
            return this;
        }
        let side = ascent / 2.0;
        let (width, height) = this.natural_dimensions();
        let size = match (width, height, this.ratio()) {
            (Some(width), Some(height), _) => SizeF::new(width, height),
            (Some(width), None, Some(ratio)) => SizeF::new(width, width / ratio),
            (None, Some(height), Some(ratio)) => SizeF::new(height * ratio, height),
            (None, None, Some(ratio)) if ratio > 1.0 => SizeF::new(side, side / ratio),
            (None, None, Some(ratio)) => SizeF::new(side * ratio, side),
            (width, height, None) => SizeF::new(width.unwrap_or(side), height.unwrap_or(side)),
        };
        this.natural = Some(size);
        this
    }

    /// `symbol` in `style`, whose text's line is `line`: a box as tall as
    /// that line, on its baseline, as Blink lays a symbol out as a character
    /// of its own width (`ListMarker::WidthOfSymbol`) and draws a shape in
    /// it (`ListMarker::RelativeSymbolMarkerRect`). As wide as the symbol
    /// and, in a marker with `marker`'s position, the room around it (its
    /// margins in Blink: `ListMarker::InlineMarginsForInside` and
    /// `InlineMarginsForOutside`); a counter in `content` has none.
    pub(crate) fn symbol(
        symbol: CounterSymbol,
        style: &ComputedStyle,
        line: &TextLine,
        marker: Option<ListStylePosition>,
    ) -> Self {
        let font_size = style.font.size;
        let ascent = line.ascent;
        // Blink's are integers, each division rounding down.
        let of_ascent = (ascent * 2.0 / 3.0).floor();
        // The symbol's width, the shape's side and place in it, from the
        // text's top, and how far an outside marker starts before the room
        // that ends it.
        let (width, side, x, y, offset) = if symbol.is_disclosure() {
            let side = font_size * 0.66;
            (side, side, 0.0, ascent - side, side)
        } else {
            let side = ((of_ascent + 1.0) / 2.0).floor();
            let y = (3.0 * (ascent - of_ascent) / 2.0).floor();
            (side + 2.0, side, 1.0, y, of_ascent)
        };
        // Nothing of a font of no size.
        let width = if font_size == 0.0 { 0.0 } else { width };
        let (before, after) = match marker {
            None => (0.0, 0.0),
            Some(ListStylePosition::Inside) if symbol.is_disclosure() => (0.0, 0.4 * font_size),
            Some(ListStylePosition::Inside) => (-1.0, font_size),
            Some(ListStylePosition::Outside) => (0.0, offset + MARKER_PADDING + 1.0 - width),
        };
        let start = match style.rare_inherited.direction {
            Direction::Ltr => before,
            Direction::Rtl => after,
        };
        Self {
            natural: Some(SizeF::new(before + width + after, line.height)),
            symbol: Some(SymbolInLine {
                symbol,
                shape: RectF::new(start + x, line.baseline - ascent + y, side, side),
                baseline: line.baseline,
            }),
            ..Self::new(None)
        }
    }

    /// The counter's symbol it is, if it is one.
    pub(crate) fn counter_symbol(&self) -> Option<CounterSymbol> {
        self.symbol.map(|of| of.symbol)
    }

    /// Its baseline from its box's top, if it is a symbol, which has one: an
    /// image is on the line by its bottom edge.
    pub(crate) fn baseline(&self) -> Option<f32> {
        self.symbol.map(|of| of.baseline)
    }

    /// Whether it is as big as the block it is in.
    pub(crate) fn fills_block(&self) -> bool {
        self.kind == Some(ReplacedKind::FillsBlock)
    }

    /// A canvas whose bitmap is `width` × `height`: that is its natural
    /// size, and so its ratio (HTML's "intrinsic dimensions" of a canvas;
    /// none for a 0 on either axis, as for an image).
    pub(crate) fn canvas((width, height): (u32, u32)) -> Self {
        Self {
            image: None,
            gradient: None,
            symbol: None,
            kind: Some(ReplacedKind::Canvas),
            natural: Some(SizeF::new(width as f32, height as f32)),
            default_size: None,
            svg: None,
            svg_natural: None,
            svg_image: None,
        }
    }

    /// A video whose pictures are of `size`: without any it has no natural size or
    /// ratio, as an iframe (Blink's `LayoutVideo::GetNaturalDimensions`).
    pub(crate) fn video(size: Option<Size>) -> Self {
        Self {
            image: None,
            gradient: None,
            symbol: None,
            kind: Some(ReplacedKind::Video),
            natural: size.map(|size| SizeF::new(size.width as f32, size.height as f32)),
            default_size: Some(DEFAULT_OBJECT_SIZE),
            svg: None,
            svg_natural: None,
            svg_image: None,
        }
    }

    /// A video that shows its `poster`: an image, as big, but that it is as big as
    /// the video, whose pictures are of `size`, till it is there (as HTML has
    /// it: Blink's takes no room then).
    pub(crate) fn poster(poster: ImageState, size: Option<Size>) -> Self {
        let image = Self::new(Some(poster));
        let is_there = image.image.is_some() || image.svg_image.is_some();
        Self {
            kind: None,
            ..if is_there { image } else { Self::video(size) }
        }
    }

    /// An iframe: no natural size or ratio, so the default object size.
    pub(crate) fn iframe() -> Self {
        Self {
            image: None,
            gradient: None,
            symbol: None,
            kind: None,
            natural: None,
            default_size: Some(DEFAULT_OBJECT_SIZE),
            svg: None,
            svg_natural: None,
            svg_image: None,
        }
    }

    /// A form control's sizing (`crate::control`): `content` where its
    /// style gives no size, as a default object size, with no natural size
    /// or ratio (a width doesn't change its height).
    pub(crate) fn control(content: SizeF) -> Self {
        Self {
            image: None,
            gradient: None,
            symbol: None,
            kind: Some(ReplacedKind::Control),
            natural: None,
            default_size: Some(content),
            svg: None,
            svg_natural: None,
            svg_image: None,
        }
    }

    /// An outermost `<svg>`: its natural dimensions are those of its
    /// `width` and `height` attributes that are lengths, whatever its CSS
    /// says (`natural`, [`crate::svg::svg_natural_size`]: Blink's
    /// `LayoutSVGRoot::UnscaledNaturalSizingInfo` reads
    /// `SVGSVGElement::IntrinsicWidth`), its ratio theirs or its
    /// `viewBox`'s; the default object size where it has neither.
    pub(crate) fn svg(source: SvgSource, natural: SvgNaturalSize) -> Self {
        Self {
            image: None,
            gradient: None,
            symbol: None,
            kind: None,
            natural: None,
            default_size: Some(DEFAULT_OBJECT_SIZE),
            svg: Some(Arc::new(source)),
            svg_natural: Some(natural),
            svg_image: None,
        }
    }

    /// The natural dimensions of an SVG image or an outermost `<svg>`.
    fn svg_dimensions(&self) -> Option<SvgNaturalSize> {
        self.svg_image
            .map(|(_, natural)| natural)
            .or(self.svg_natural)
    }

    /// Whether it is a canvas.
    pub(crate) fn is_canvas(&self) -> bool {
        self.kind == Some(ReplacedKind::Canvas)
    }

    pub(crate) fn is_video(&self) -> bool {
        self.kind == Some(ReplacedKind::Video)
    }

    /// Its natural size, where it has one on both axes.
    pub(crate) fn natural_size(&self) -> Option<SizeF> {
        let svg = || {
            self.svg_dimensions()
                .and_then(|n| Some(SizeF::new(n.width?, n.height?)))
        };
        self.natural.or_else(svg)
    }

    /// Its natural width and height, each where it has one.
    fn natural_dimensions(&self) -> (Option<f32>, Option<f32>) {
        match (self.natural_size(), self.svg_dimensions()) {
            (Some(size), _) => (Some(size.width), Some(size.height)),
            (None, Some(natural)) => (natural.width, natural.height),
            (None, None) => (None, None),
        }
    }

    /// Its size where nothing else gives one (css-images 3's "default
    /// sizing algorithm" with no specified size): each natural dimension,
    /// one missing through the other and the ratio, then the default
    /// object size's. `None` for an image not loaded, which has no default.
    fn sizing_size(&self) -> Option<SizeF> {
        let (width, height) = self.natural_dimensions();
        let ratio = self.ratio();
        let width = width.or_else(|| Some(height? * ratio?));
        let height = height.or_else(|| Some(width? / ratio?));
        match (width, height, self.default_size) {
            (Some(w), Some(h), _) => Some(SizeF::new(w, h)),
            (w, h, Some(default)) => Some(SizeF::new(
                w.unwrap_or(default.width),
                h.unwrap_or(default.height),
            )),
            _ => None,
        }
    }

    /// Where its content goes in `content`, its content box: sized by
    /// `object-fit` and placed by `object-position` (css-images 3, "sizing
    /// objects"; Blink's `LayoutReplaced::ComputeReplacedContentRect`).
    /// Without a natural ratio, `contain` and `cover` fill the box, as
    /// `fill` does. A symbol's shape goes where its line has it.
    pub(crate) fn object_rect(&self, style: &ComputedStyle, content: RectF) -> RectF {
        if let Some(SymbolInLine { shape, .. }) = self.symbol {
            return RectF::new(
                content.x + shape.x,
                content.y + shape.y,
                shape.width,
                shape.height,
            );
        }
        let room = content.size();
        let ratio = self.ratio();
        // The largest size of the ratio inside the box, or the smallest
        // that covers it.
        let fit = |cover: bool| match ratio {
            Some(r) if room.width > 0.0 && room.height > 0.0 => {
                if (room.width / room.height > r) == cover {
                    SizeF::new(room.width, room.width / r)
                } else {
                    SizeF::new(room.height * r, room.height)
                }
            }
            _ => room,
        };
        // Its own size, the box standing for the default object size.
        let natural = || {
            let (width, height) = self.natural_dimensions();
            let width = width.or_else(|| Some(height? * ratio?));
            let height = height.or_else(|| Some(width? / ratio?));
            match (width, height) {
                (Some(w), Some(h)) => SizeF::new(w, h),
                (Some(w), None) => SizeF::new(w, room.height),
                (None, Some(h)) => SizeF::new(room.width, h),
                (None, None) => fit(false),
            }
        };
        let size = match style.rare.object_fit {
            ObjectFit::Fill => room,
            ObjectFit::Contain => fit(false),
            ObjectFit::Cover => fit(true),
            ObjectFit::None => natural(),
            ObjectFit::ScaleDown => {
                let (none, contain) = (natural(), fit(false));
                if none.width <= contain.width {
                    none
                } else {
                    contain
                }
            }
        };
        let position = &style.rare.object_position;
        RectF::new(
            content.x + position.x.resolve(room.width - size.width),
            content.y + position.y.resolve(room.height - size.height),
            size.width,
            size.height,
        )
    }

    /// The natural aspect ratio, width over height.
    pub(crate) fn ratio(&self) -> Option<f32> {
        self.natural_size()
            .filter(|s| s.width > 0.0 && s.height > 0.0)
            .map(|s| s.width / s.height)
            .or_else(|| self.svg_dimensions()?.ratio)
    }

    /// A ratio without a natural dimension (an `<svg>`, or an SVG image, with
    /// only a `viewBox`; an iframe, or a video of which nothing is known, whose
    /// style gives one, as its `width` and `height` attributes do): with no size
    /// given, it fills the containing block's width, its height through the ratio
    /// (CSS 2 § 10.3.2; Blink's `ComputeReplacedSize`). Not an image that isn't
    /// there, which has no size, nor a form control, which isn't a replaced element.
    /// `containing_height` is the containing block's, if definite: a
    /// percentage height is `auto` without one.
    pub(crate) fn fills_width(
        &self,
        style: &ComputedStyle,
        containing_height: Option<f32>,
    ) -> bool {
        use computed_style::Contain;
        let contain = crate::applied_containment(style);
        let takes_given_ratio =
            self.default_size.is_some() && self.kind != Some(ReplacedKind::Control);
        !contain.contains(Contain::INLINE_SIZE)
            && self.natural_dimensions() == (None, None)
            && (self.ratio().is_some() || takes_given_ratio)
            && self.effective_ratio(style).0.is_some()
            && !style.box_data.width.is_length_percentage()
            && specified_size(&style.box_data.height, containing_height).is_none()
    }

    /// Whether its size takes its containing block's height: a percentage
    /// in its `height`, `min-height` or `max-height`.
    pub(crate) fn needs_containing_height(style: &ComputedStyle) -> bool {
        style.box_data.height.has_percent()
            || style.box_data.min_height.has_percent()
            || style.box_data.max_height.has_percent()
    }

    /// The natural size after applying `size` or `inline-size` containment and
    /// any `contain-intrinsic-{width,height}` override (css-contain 2;
    /// css-sizing 4 §5.1). Explicit overrides never synthesize a natural
    /// aspect ratio.
    fn contained_natural_size(&self, style: &ComputedStyle) -> Option<SizeF> {
        use computed_style::Contain;
        let contain = crate::applied_containment(style);
        let ciw = style.rare.contain_intrinsic_width.length().unwrap_or(0.0);
        if contain.contains(Contain::SIZE) {
            let cih = style.rare.contain_intrinsic_height.length().unwrap_or(0.0);
            Some(SizeF::new(ciw, cih))
        } else if contain.contains(Contain::INLINE_SIZE) {
            Some(SizeF::new(
                ciw,
                self.sizing_size().map_or(0.0, |n| n.height),
            ))
        } else {
            self.sizing_size()
        }
    }

    /// A replaced flex or grid item's content size given what is known of it:
    /// the natural size, or the other axis through the effective aspect ratio
    /// (natural or CSS `aspect-ratio`, respecting `box-sizing` when the
    /// preferred ratio applies); 0×0 without an image. taffy resolves the
    /// style's sizes, min and max around it.
    pub(crate) fn measure(
        &self,
        style: &ComputedStyle,
        width: Option<f32>,
        height: Option<f32>,
        extra_horizontal: f32,
        extra_vertical: f32,
    ) -> SizeF {
        let natural = self
            .contained_natural_size(style)
            .unwrap_or(SizeF::new(0.0, 0.0));
        let (ratio, uses_box_sizing) = self.effective_ratio(style);
        let border_box_ratio = uses_box_sizing && style.box_data.box_sizing == BoxSizing::BorderBox;
        match (width, height) {
            (Some(w), Some(h)) => SizeF::new(w, h),
            (Some(w), None) => SizeF::new(
                w,
                ratio.map_or(natural.height, |r| {
                    ratio_height_from_width(
                        w,
                        r,
                        border_box_ratio,
                        extra_horizontal,
                        extra_vertical,
                    )
                }),
            ),
            (None, Some(h)) => SizeF::new(
                ratio.map_or(natural.width, |r| {
                    ratio_width_from_height(
                        h,
                        r,
                        border_box_ratio,
                        extra_horizontal,
                        extra_vertical,
                    )
                }),
                h,
            ),
            (None, None) => natural,
        }
    }

    /// The used content-box size (CSS 2 § 10.3.2 and § 10.6.2), with
    /// percentages of `percent_base`, the containing block's width, and of
    /// `containing_height`, its height. With no definite width (`None`, a
    /// max-content size), a percentage width counts as `auto`, and
    /// percentages in the padding as 0 (css-sizing 3, "cyclic percentage");
    /// with no definite height, a percentage height counts as `auto` (CSS 2
    /// § 10.5), and a percentage `min-height` or `max-height` as none. A
    /// size given on one axis gives the other through the natural aspect
    /// ratio; with neither, the natural size.
    /// Without an image (loading, failed, no `src`) the natural size is
    /// 0×0, so only what the style gives takes room. With a natural ratio,
    /// `min-*` and `max-*` keep it (CSS 2 § 10.4): an `auto` axis follows
    /// the other as they leave it, and with both `auto` the table's
    /// constraints apply to both; without one, each axis on its own.
    ///
    /// With size containment it has no natural size (0×0) and no natural
    /// ratio; with inline-size containment, no natural width (css-contain
    /// 2, "size containment"; Blink's `LayoutReplaced` with
    /// `ShouldApplySizeContainment`).
    pub(crate) fn content_size(
        &self,
        style: &ComputedStyle,
        percent_base: Option<f32>,
        containing_height: Option<f32>,
    ) -> SizeF {
        let size = self.unclamped_content_size(style, percent_base, containing_height);
        let extra = Extra::of(style, percent_base.unwrap_or(0.0));
        let stretch_content_width = percent_base.map(|base| {
            let margin = |side: &LengthPercentageOrAuto| match side {
                LengthPercentageOrAuto::Auto => 0.0,
                LengthPercentageOrAuto::LengthPercentage(v) => v.resolve(base),
            };
            (base
                - margin(&style.surround.margin.left)
                - margin(&style.surround.margin.right)
                - extra.horizontal)
                .max(0.0)
        });
        let width_auto = !(matches!(style.box_data.width, computed_style::Size::Stretch)
            && percent_base.is_some())
            && specified_size(&style.box_data.width, percent_base).is_none();
        let height_auto = specified_size(&style.box_data.height, containing_height).is_none();
        let natural = self.sizing_size();
        // In the content box, as the sizes are (`box-sizing`).
        let bounds = |min: &computed_style::Size,
                      max: &MaxSize,
                      base,
                      stretch: Option<f32>,
                      intrinsic: Option<f32>,
                      to_content: &dyn Fn(f32) -> f32| {
            let min = match min {
                computed_style::Size::Auto => 0.0,
                computed_style::Size::Stretch => stretch.unwrap_or(0.0),
                computed_style::Size::MinContent
                | computed_style::Size::MaxContent
                | computed_style::Size::FitContent
                | computed_style::Size::FitContentLimit(_) => intrinsic.unwrap_or(0.0),
                other => specified_size(other, base).map_or(0.0, to_content),
            };
            let max = match max {
                MaxSize::None => f32::INFINITY,
                MaxSize::Stretch => stretch.unwrap_or(f32::INFINITY),
                MaxSize::MinContent
                | MaxSize::MaxContent
                | MaxSize::FitContent
                | MaxSize::FitContentLimit(_) => intrinsic.unwrap_or(f32::INFINITY),
                other => specified_max_size(other, base).map_or(f32::INFINITY, to_content),
            };
            // A `max-*` below the `min-*` is the `min-*` (§ 10.4).
            (min, max.max(min))
        };
        let contain = crate::applied_containment(style);
        let intrinsic_w = if contain.contains(computed_style::Contain::SIZE)
            || contain.contains(computed_style::Contain::INLINE_SIZE)
        {
            Some(style.rare.contain_intrinsic_width.length().unwrap_or(0.0))
        } else if height_auto {
            natural.map(|n| n.width)
        } else {
            Some(size.width)
        };
        let intrinsic_h = if contain.contains(computed_style::Contain::SIZE) {
            Some(style.rare.contain_intrinsic_height.length().unwrap_or(0.0))
        } else {
            None
        };
        let (min_w, max_w) = bounds(
            &style.box_data.min_width,
            &style.box_data.max_width,
            percent_base,
            stretch_content_width,
            intrinsic_w,
            &|w| extra.to_content_width(w),
        );
        let (min_h, max_h) = bounds(
            &style.box_data.min_height,
            &style.box_data.max_height,
            containing_height,
            None,
            intrinsic_h,
            &|h| extra.to_content_height(h),
        );
        let clamp_w = |w: f32| w.clamp(min_w, max_w);
        let clamp_h = |h: f32| h.clamp(min_h, max_h);
        let (w, h) = (size.width, size.height);
        let (effective_ratio, uses_box_sizing) = self.effective_ratio(style);
        let border_box_ratio = uses_box_sizing && style.box_data.box_sizing == BoxSizing::BorderBox;
        let ratio = effective_ratio.filter(|_| border_box_ratio || (w > 0.0 && h > 0.0));
        let (width, height) = match (width_auto, height_auto, ratio) {
            (false, true, Some(r)) => {
                let w = clamp_w(w);
                (
                    w,
                    clamp_h(ratio_height_from_width(
                        w,
                        r,
                        border_box_ratio,
                        extra.horizontal,
                        extra.vertical,
                    )),
                )
            }
            (true, false, Some(r)) => {
                let h = clamp_h(h);
                (
                    clamp_w(ratio_width_from_height(
                        h,
                        r,
                        border_box_ratio,
                        extra.horizontal,
                        extra.vertical,
                    )),
                    h,
                )
            }
            (true, true, Some(_)) if w > 0.0 && h > 0.0 => {
                // § 10.4's table, by which constraints the size breaks.
                let (over_w, under_w) = (w > max_w, w < min_w);
                let (over_h, under_h) = (h > max_h, h < min_h);
                if over_w && over_h {
                    if max_w / w <= max_h / h {
                        (max_w, (max_w * h / w).max(min_h))
                    } else {
                        ((max_h * w / h).max(min_w), max_h)
                    }
                } else if under_w && under_h {
                    if min_w / w <= min_h / h {
                        ((min_h * w / h).min(max_w), min_h)
                    } else {
                        (min_w, (min_w * h / w).min(max_h))
                    }
                } else if under_w && over_h {
                    (min_w, max_h)
                } else if over_w && under_h {
                    (max_w, min_h)
                } else if over_w {
                    (max_w, (max_w * h / w).max(min_h))
                } else if under_w {
                    (min_w, (min_w * h / w).min(max_h))
                } else if over_h {
                    ((max_h * w / h).max(min_w), max_h)
                } else if under_h {
                    ((min_h * w / h).min(max_w), min_h)
                } else {
                    (w, h)
                }
            }
            _ => (clamp_w(w), clamp_h(h)),
        };
        SizeF::new(width, height).max_zero()
    }

    /// The effective aspect ratio for sizing (combining the natural ratio —
    /// suppressed under `size` or `inline-size` containment — with CSS
    /// `aspect-ratio`), and whether it came from the preferred `<ratio>` (so
    /// `box-sizing: border-box` applies to it).
    pub(crate) fn effective_ratio(&self, style: &ComputedStyle) -> (Option<f32>, bool) {
        use computed_style::Contain;
        let contain = crate::applied_containment(style);
        let natural = if contain.contains(Contain::SIZE) || contain.contains(Contain::INLINE_SIZE) {
            None
        } else {
            self.ratio()
        };
        style.rare.aspect_ratio.resolve_for_replaced(natural)
    }

    /// [`Replaced::content_size`] before `min-*` and `max-*`: for taffy's
    /// block layout, which applies them itself, with percentages of the
    /// containing block it knows.
    pub(crate) fn unclamped_content_size(
        &self,
        style: &ComputedStyle,
        percent_base: Option<f32>,
        containing_height: Option<f32>,
    ) -> SizeF {
        let extra = Extra::of(style, percent_base.unwrap_or(0.0));
        let width = match &style.box_data.width {
            computed_style::Size::Stretch => percent_base.map(|base| {
                let margin = |side: &LengthPercentageOrAuto| match side {
                    LengthPercentageOrAuto::Auto => 0.0,
                    LengthPercentageOrAuto::LengthPercentage(v) => v.resolve(base),
                };
                (base
                    - margin(&style.surround.margin.left)
                    - margin(&style.surround.margin.right)
                    - extra.horizontal)
                    .max(0.0)
            }),
            other => specified_size(other, percent_base).map(|w| extra.to_content_width(w)),
        };
        let height = specified_size(&style.box_data.height, containing_height)
            .map(|h| extra.to_content_height(h));
        let natural = self.contained_natural_size(style);
        let (ratio, uses_box_sizing) = self.effective_ratio(style);
        let border_box_ratio = uses_box_sizing && style.box_data.box_sizing == BoxSizing::BorderBox;
        let (width, height) = match (width, height) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (
                w,
                ratio
                    .map(|r| {
                        ratio_height_from_width(
                            w,
                            r,
                            border_box_ratio,
                            extra.horizontal,
                            extra.vertical,
                        )
                    })
                    .or(natural.map(|n| n.height))
                    .unwrap_or(0.0),
            ),
            (None, Some(h)) => (
                ratio
                    .map(|r| {
                        ratio_width_from_height(
                            h,
                            r,
                            border_box_ratio,
                            extra.horizontal,
                            extra.vertical,
                        )
                    })
                    .or(natural.map(|n| n.width))
                    .unwrap_or(0.0),
                h,
            ),
            (None, None) => match ratio.filter(|_| self.fills_width(style, containing_height)) {
                // With no containing block width (a max-content size), the
                // default object size's width.
                Some(ratio) => {
                    let width = percent_base.map_or(DEFAULT_OBJECT_SIZE.width, |base| {
                        let margin =
                            |m: &LengthPercentageOrAuto| specified(m, Some(base)).unwrap_or(0.0);
                        (base
                            - extra.horizontal
                            - margin(&style.surround.margin.left)
                            - margin(&style.surround.margin.right))
                        .max(0.0)
                    });
                    let height = ratio_height_from_width(
                        width,
                        ratio,
                        border_box_ratio,
                        extra.horizontal,
                        extra.vertical,
                    );
                    (width, height)
                }
                None => natural.map_or((0.0, 0.0), |n| {
                    if uses_box_sizing
                        && n.width > 0.0
                        && let Some(r) = ratio
                    {
                        (
                            n.width,
                            ratio_height_from_width(
                                n.width,
                                r,
                                border_box_ratio,
                                extra.horizontal,
                                extra.vertical,
                            ),
                        )
                    } else {
                        (n.width, n.height)
                    }
                }),
            },
        };
        SizeF::new(width, height).max_zero()
    }
}

fn ratio_height_from_width(
    content_width: f32,
    ratio: f32,
    border_box: bool,
    extra_horizontal: f32,
    extra_vertical: f32,
) -> f32 {
    if border_box {
        ((content_width + extra_horizontal) / ratio - extra_vertical).max(0.0)
    } else {
        content_width / ratio
    }
}

fn ratio_width_from_height(
    content_height: f32,
    ratio: f32,
    border_box: bool,
    extra_horizontal: f32,
    extra_vertical: f32,
) -> f32 {
    if border_box {
        ((content_height + extra_vertical) * ratio - extra_horizontal).max(0.0)
    } else {
        content_height * ratio
    }
}

/// Resolves `size` when it is a length/percentage; intrinsic keywords and
/// `auto` return `None`.
fn specified_size(size: &computed_style::Size, base: Option<f32>) -> Option<f32> {
    if let Some(px) = size.px() {
        return Some(px);
    }
    if size.has_percent() {
        return base.and_then(|base| size.resolve(base));
    }
    None
}

fn specified_max_size(size: &MaxSize, base: Option<f32>) -> Option<f32> {
    if let Some(px) = size.px() {
        return Some(px);
    }
    if size.has_percent() {
        return base.and_then(|base| size.resolve(base));
    }
    None
}

fn specified_lp(v: &LengthPercentage, base: Option<f32>) -> Option<f32> {
    match v.px() {
        Some(px) => Some(px),
        // A percentage, or a `calc()` with one, needs the base.
        None => base.map(|base| v.resolve(base)),
    }
}

/// A length or percentage of `base`; `None` for `auto`, or for a
/// percentage with no base.
fn specified(value: &LengthPercentageOrAuto, base: Option<f32>) -> Option<f32> {
    match value {
        LengthPercentageOrAuto::Auto => None,
        LengthPercentageOrAuto::LengthPercentage(v) => specified_lp(v, base),
    }
}

/// Padding and border, for `box-sizing: border-box` sizes.
struct Extra {
    horizontal: f32,
    vertical: f32,
    border_box: bool,
}

impl Extra {
    fn of(style: &ComputedStyle, percent_base: f32) -> Self {
        let lp = |v: &LengthPercentage| v.resolve(percent_base);
        let (p, b) = (&style.surround.padding, &style.border.width);
        Self {
            horizontal: lp(&p.left) + lp(&p.right) + b.left + b.right,
            vertical: lp(&p.top) + lp(&p.bottom) + b.top + b.bottom,
            border_box: style.box_data.box_sizing == BoxSizing::BorderBox,
        }
    }

    fn to_content_width(&self, width: f32) -> f32 {
        if self.border_box {
            (width - self.horizontal).max(0.0)
        } else {
            width
        }
    }

    fn to_content_height(&self, height: f32) -> f32 {
        if self.border_box {
            (height - self.vertical).max(0.0)
        } else {
            height
        }
    }
}

trait MaxZero {
    fn max_zero(self) -> Self;
}

impl MaxZero for SizeF {
    fn max_zero(self) -> Self {
        SizeF::new(self.width.max(0.0), self.height.max(0.0))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn with(width: LengthPercentageOrAuto, height: LengthPercentageOrAuto) -> Arc<ComputedStyle> {
        let size = |v| match v {
            LengthPercentageOrAuto::Auto => computed_style::Size::Auto,
            LengthPercentageOrAuto::LengthPercentage(v) => {
                computed_style::Size::from_length_percentage(v)
            }
        };
        let mut style = ComputedStyle::initial();
        let box_data = style.box_data_mut();
        box_data.width = size(width);
        box_data.height = size(height);
        Arc::new(style)
    }

    fn px(v: f32) -> LengthPercentageOrAuto {
        LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(v))
    }

    const AUTO: LengthPercentageOrAuto = LengthPercentageOrAuto::Auto;

    fn loaded(w: u32, h: u32) -> Replaced {
        Replaced {
            image: Some(ImageData::new(&b""[..])),
            natural: Some(SizeF::new(w as f32, h as f32)),
            ..Replaced::new(None)
        }
    }

    fn svg_image(width: Option<f32>, height: Option<f32>, ratio: Option<f32>) -> Replaced {
        Replaced::new(Some(ImageState::Svg {
            image: 1,
            natural: SvgNaturalSize {
                width,
                height,
                ratio,
            },
        }))
    }

    /// An SVG image's natural dimensions, each it may lack (Chrome 152's
    /// boxes): one missing through the other and the ratio, else the
    /// default object size's; with a ratio alone, the containing block's
    /// width.
    #[test]
    fn svg_images_size_by_what_they_have() {
        let size = |image: &Replaced, w, h| image.content_size(&with(w, h), Some(400.0), None);
        let both = svg_image(Some(20.0), Some(10.0), Some(2.0));
        assert_eq!(size(&both, AUTO, AUTO), SizeF::new(20.0, 10.0));
        let width_and_ratio = svg_image(Some(40.0), None, Some(2.0));
        assert_eq!(size(&width_and_ratio, AUTO, AUTO), SizeF::new(40.0, 20.0));
        let height_and_ratio = svg_image(None, Some(40.0), Some(2.0));
        assert_eq!(size(&height_and_ratio, AUTO, AUTO), SizeF::new(80.0, 40.0));
        let width = svg_image(Some(40.0), None, None);
        assert_eq!(size(&width, AUTO, AUTO), SizeF::new(40.0, 150.0));
        // No ratio: a width given leaves the default height.
        assert_eq!(size(&width, px(100.0), AUTO), SizeF::new(100.0, 150.0));
        let ratio = svg_image(None, None, Some(2.0));
        assert_eq!(size(&ratio, AUTO, AUTO), SizeF::new(400.0, 200.0));
        assert_eq!(size(&ratio, AUTO, px(10.0)), SizeF::new(20.0, 10.0));
        let none = svg_image(None, None, None);
        assert_eq!(size(&none, AUTO, AUTO), SizeF::new(300.0, 150.0));
        assert_eq!(
            none.measure(&ComputedStyle::initial(), None, Some(15.0), 0.0, 0.0),
            SizeF::new(300.0, 15.0)
        );
    }

    fn missing() -> Replaced {
        Replaced::new(Some(ImageState::Failed))
    }

    #[test]
    fn sizes_follow_the_natural_ratio() {
        let image = loaded(40, 30);
        let size = |w, h| image.content_size(&with(w, h), Some(200.0), None);
        assert_eq!(size(AUTO, AUTO), SizeF::new(40.0, 30.0));
        assert_eq!(size(px(80.0), AUTO), SizeF::new(80.0, 60.0));
        assert_eq!(size(AUTO, px(15.0)), SizeF::new(20.0, 15.0));
        assert_eq!(size(px(10.0), px(10.0)), SizeF::new(10.0, 10.0));
        // A percentage of the containing block's width.
        let half = || LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Percent(50.0));
        assert_eq!(size(half(), AUTO), SizeF::new(100.0, 75.0));
        // A percentage height has nothing to resolve against: auto.
        assert_eq!(size(AUTO, half()), SizeF::new(40.0, 30.0));
        // With no definite width, a percentage width is `auto` too.
        assert_eq!(
            image.content_size(&with(half(), AUTO), None, None),
            SizeF::new(40.0, 30.0)
        );
    }

    #[test]
    fn measure_fills_in_what_isnt_known() {
        let initial = ComputedStyle::initial();
        let m = |r: &Replaced, w, h| r.measure(&initial, w, h, 0.0, 0.0);
        let image = loaded(40, 30);
        assert_eq!(m(&image, None, None), SizeF::new(40.0, 30.0));
        assert_eq!(m(&image, Some(80.0), None), SizeF::new(80.0, 60.0));
        assert_eq!(m(&image, None, Some(15.0)), SizeF::new(20.0, 15.0));
        assert_eq!(m(&image, Some(1.0), Some(2.0)), SizeF::new(1.0, 2.0));
        // No ratio (a 0-high image): the natural size on the other axis.
        let flat = loaded(40, 0);
        assert_eq!(m(&flat, Some(80.0), None), SizeF::new(80.0, 0.0));
        assert_eq!(m(&flat, None, Some(15.0)), SizeF::new(40.0, 15.0));
        assert_eq!(m(&missing(), None, None), SizeF::new(0.0, 0.0));
        assert_eq!(m(&missing(), Some(5.0), None), SizeF::new(5.0, 0.0));
        // Size containment replaces the natural size with `contain-intrinsic-*`
        // without synthesizing a natural aspect ratio.
        let mut contained = ComputedStyle::initial();
        contained.rare_mut().contain = computed_style::Contain::SIZE;
        contained.rare_mut().contain_intrinsic_width =
            computed_style::ContainIntrinsicSize::Length(50.0);
        contained.rare_mut().contain_intrinsic_height =
            computed_style::ContainIntrinsicSize::Length(100.0);
        assert_eq!(
            image.measure(&contained, Some(80.0), None, 0.0, 0.0),
            SizeF::new(80.0, 100.0)
        );
        assert_eq!(
            image.measure(&contained, None, None, 0.0, 0.0),
            SizeF::new(50.0, 100.0)
        );
    }

    #[test]
    fn without_an_image_only_the_style_takes_room() {
        let image = missing();
        let size = |w, h| image.content_size(&with(w, h), Some(200.0), None);
        assert_eq!(size(AUTO, AUTO), SizeF::new(0.0, 0.0));
        assert_eq!(size(px(30.0), px(20.0)), SizeF::new(30.0, 20.0));
        assert_eq!(size(px(30.0), AUTO), SizeF::new(30.0, 0.0));
    }

    #[test]
    fn border_box_sizing_and_min_max() {
        let image = loaded(40, 30);
        let mut style = ComputedStyle::initial();
        let box_data = style.box_data_mut();
        box_data.width = computed_style::Size::Px(60.0);
        box_data.box_sizing = BoxSizing::BorderBox;
        let padding = &mut style.surround_mut().padding;
        padding.left = LengthPercentage::Px(10.0);
        padding.right = LengthPercentage::Px(10.0);
        let style = Arc::new(style);
        // 60px border box, 20px of padding: 40px content, 30px high.
        assert_eq!(
            image.content_size(&style, Some(200.0), None),
            SizeF::new(40.0, 30.0)
        );
        let mut style = ComputedStyle::initial();
        style.box_data_mut().max_width = MaxSize::Px(20.0);
        let style = Arc::new(style);
        assert_eq!(image.content_size(&style, Some(200.0), None).width, 20.0);
    }

    /// `min-*` and `max-*` keep an image's ratio (CSS 2 § 10.4), as
    /// Chrome 152 sizes a 200×100 image: an `auto` height follows the
    /// width they leave, an `auto` width the height, and with both `auto`
    /// the table's cases.
    #[test]
    fn min_and_max_keep_the_ratio() {
        let image = loaded(200, 100);
        let max = |v: f32| MaxSize::Px(v);
        let none = || MaxSize::None;
        let min_px = |v: f32| computed_style::Size::Px(v);
        let size = |width, height, min: [f32; 2], [max_w, max_h]: [MaxSize; 2]| {
            let mut style = (*with(width, height)).clone();
            let box_data = style.box_data_mut();
            box_data.min_width = min_px(min[0]);
            box_data.min_height = min_px(min[1]);
            box_data.max_width = max_w;
            box_data.max_height = max_h;
            let size = image.content_size(&style, Some(500.0), None);
            (size.width, size.height)
        };
        let cases = [
            (AUTO, AUTO, [0.0, 0.0], [max(50.0), none()], (50.0, 25.0)),
            (AUTO, AUTO, [400.0, 0.0], [none(), none()], (400.0, 200.0)),
            (AUTO, AUTO, [0.0, 0.0], [none(), max(20.0)], (40.0, 20.0)),
            (AUTO, AUTO, [0.0, 0.0], [max(50.0), max(10.0)], (20.0, 10.0)),
            (
                px(100.0),
                AUTO,
                [0.0, 0.0],
                [none(), max(20.0)],
                (100.0, 20.0),
            ),
            (
                AUTO,
                AUTO,
                [300.0, 0.0],
                [none(), max(100.0)],
                (300.0, 100.0),
            ),
            (AUTO, AUTO, [300.0, 200.0], [none(), none()], (400.0, 200.0)),
            (AUTO, AUTO, [0.0, 40.0], [max(50.0), none()], (50.0, 40.0)),
            (
                AUTO,
                px(40.0),
                [0.0, 0.0],
                [max(50.0), none()],
                (50.0, 40.0),
            ),
            (
                AUTO,
                AUTO,
                [0.0, 0.0],
                [max(150.0), max(80.0)],
                (150.0, 75.0),
            ),
            (
                AUTO,
                px(300.0),
                [0.0, 0.0],
                [none(), max(100.0)],
                (200.0, 100.0),
            ),
            (AUTO, AUTO, [0.0, 200.0], [none(), none()], (400.0, 200.0)),
            // A `max-width` below the `min-width` is the `min-width`.
            (AUTO, AUTO, [100.0, 0.0], [max(50.0), none()], (100.0, 50.0)),
        ];
        for (width, height, min, max, expected) in cases {
            let label = format!("{min:?} {max:?}");
            assert_eq!(size(width, height, min, max), expected, "{label}");
        }
    }

    /// With `box-sizing: border-box`, `min-*` and `max-*` are of the border
    /// box, as the sizes are: a 200×100 image with 5px of padding and a
    /// `max-width` of 60px has a content box 50px wide (WPT's
    /// `box-sizing-replaced-001`).
    #[test]
    fn min_and_max_of_the_border_box() {
        let image = loaded(200, 100);
        let five = LengthPercentage::Px(5.0);
        let mut style = (*with(AUTO, AUTO)).clone();
        let box_data = style.box_data_mut();
        box_data.box_sizing = BoxSizing::BorderBox;
        box_data.max_width = MaxSize::Px(60.0);
        box_data.min_height = computed_style::Size::Px(40.0);
        style.surround_mut().padding = computed_style::Sides::all_cloned(five);
        let size = image.content_size(&style, Some(500.0), None);
        assert_eq!((size.width, size.height), (50.0, 30.0));
    }
}
