//! `ComputedStyle` (`blink/renderer/core/style`): the computed value of every
//! supported property for one element. `style` produces it, `layout` and
//! `paint` read it, and `dom` stores it on elements.
//!
//! **Plain data only.** `dom` keeps `Arc<ComputedStyle>` on GC nodes
//! in a `elise::External`, so the last `Arc` may be dropped by a GC
//! finalizer, on a sweep's worker thread. Everything here must therefore:
//!
//! - hold no GC pointers or roots, and be `Send + Sync + 'static` (checked
//!   by `External`'s bounds): no `Rc`, `Cell`, `RefCell`, raw pointers;
//! - have no hand-written `Drop`, and no interning or global / thread-local
//!   caches (their `Drop` would lock or touch thread-locals).
//!
//! Changes to these types are reviewed as `External`'s values are; see
//! elise's soundness argument. Once a style needs to hold a GC object,
//! `ComputedStyle` itself becomes a GC object instead. Images don't: a
//! `background-image` is only its URL, and the images, `<img>`'s too, live
//! in the renderer's per-document table.
//!
//! Lengths are in CSS px. Percentages are kept as written (`50%` is
//! `Percent(50.0)`) and resolved by layout. `currentcolor` is kept as
//! [`StyleColor::CurrentColor`] and resolved against `color` where it is
//! used, as Blink's `StyleColor` does, so that `inherit` copies the keyword
//! rather than the parent's color.

#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "tests"
    )
)]

mod animation;
mod calc;
mod color_space;
mod mask;
mod overflow_clip_margin;
mod path_data;
mod scroll_insets;
mod scrollbar;
mod style_image;
mod variables;

use std::sync::Arc;

pub use crate::animation::{
    AnimationName, AnimationPlayState, AnimationRangeBoundary, AnimationTimeline, AnimationTiming,
    Animations, EasingFunction, FillMode, LinearStop, PlaybackDirection, StepPosition,
    TransitionBehavior, TransitionProperty, Transitions,
};
pub use crate::calc::{
    CalcExprNode, CalcExpression, CalcMathFn, CalcRounding, css_modulus, css_round, nan_max_f32,
    nan_max_f64, nan_min_f32, nan_min_f64,
};
pub use crate::color_space::{
    ColorInterpolationMethod, ColorMix, ColorMixItem, ColorSpace, ComputedColor, CssColor,
    ExtendedColor, ExtendedCssColor, HueInterpolationMethod, MISSING_ALPHA, MISSING_C0, MISSING_C1,
    MISSING_C2, RelativeChannel, RelativeChannelExpr, RelativeColor, RelativeMathFn,
    RelativeRounding, StyleColor, fill_mix_weights, hsl_to_srgb, hwb_to_srgb, interpolate_hue,
    missing_bit, normalize_hue, srgb_u8,
};
pub use crate::mask::{CompositingOperator, CoordBox, MaskClip, MaskLayer, MaskMode, Masks};
pub use crate::overflow_clip_margin::OverflowClipMargin;
pub use crate::scroll_insets::{OverscrollBehavior, ScrollInsets};
pub use crate::scrollbar::{ScrollbarColor, ScrollbarGutter, ScrollbarWidth};
pub use crate::style_image::{ImageUrl, ImageUrlData, StyleImage};
pub use crate::variables::{
    ComputedCustomValue, CustomTransformOp, StyleVariables, TransformFunctionKind,
    TypedCustomValue, VariableValue,
};

use gfx::{Affine, Color, FillRule, RectF, SizeF, Transform};

pub use crate::path_data::{PathAbsoluter, absolute_path, append_path_data, segment_is_abs};

/// Compares two `Arc` values with a pointer-equality fast path.
///
/// Standard `Arc::eq` only specializes `Arc::ptr_eq` for `T: Eq`, so groups
/// containing `f32` would otherwise compare every field even when both styles
/// share the same `Arc` (all floats stored in `ComputedStyle` censor `NaN`).
#[inline(always)]
pub(crate) fn arc_eq<T: ?Sized + PartialEq>(a: &Arc<T>, b: &Arc<T>) -> bool {
    Arc::ptr_eq(a, b) || *a == *b
}

/// The longest length a computed value holds, either way, in px: Blink's
/// `kMaxValueForCssLength` (`INT_MAX / 64 - 2`, what its `LayoutUnit`
/// holds) as an f32 has it. Layout, paint and text never get an infinite
/// length, or one whose sum with another is.
pub const MAX_CSS_LENGTH: f32 = 33_554_428.0;

/// The biggest font size, in px (Blink's `kMaximumAllowedFontSize`).
pub const MAX_FONT_SIZE: f32 = 10_000.0;

/// `px` as a computed length holds it (Blink's `ClampToCSSLengthRange`):
/// within [`MAX_CSS_LENGTH`] either way, NaN 0. Percentages too: what they
/// are of is in that range, and taffy multiplies them itself.
pub fn clamp_css_length(px: f32) -> f32 {
    if px.is_nan() {
        0.0
    } else {
        px.clamp(-MAX_CSS_LENGTH, MAX_CSS_LENGTH)
    }
}

/// `<length-percentage>`, computed: absolute lengths in px, within
/// [`clamp_css_length`]'s range. Inline variants cover pure lengths, pure
/// percentages, and linear `px + percent` sums with zero heap allocation;
/// non-linear mixed math functions (`min()`, `max()`, `clamp()`, `round()`,
/// ...) are held behind `Arc` in [`Self::Expr`].
#[derive(Debug, Clone)]
pub enum LengthPercentage {
    Px(f32),
    Percent(f32),
    /// A `calc()` of both: `px` plus `percent` of the basis, which isn't
    /// known until it is used (Blink's `CalculationValue` as
    /// `PixelsAndPercent`). `non_negative` for properties that take no
    /// negative value: the result is clamped to 0 then.
    Calc {
        px: f32,
        percent: f32,
        non_negative: bool,
    },
    /// A computed math expression tree mixing lengths and percentages (Blink's
    /// `CalculationValue` holding a `CalculationExpressionNode` tree).
    Expr(Arc<CalcExpression>),
}

const _: () = assert!(std::mem::size_of::<LengthPercentage>() == 16);

impl PartialEq for LengthPercentage {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Px(a), Self::Px(b)) => a == b,
            (Self::Percent(a), Self::Percent(b)) => a == b,
            (
                Self::Calc {
                    px: ap,
                    percent: apc,
                    non_negative: ann,
                },
                Self::Calc {
                    px: bp,
                    percent: bpc,
                    non_negative: bnn,
                },
            ) => ap == bp && apc == bpc && ann == bnn,
            (Self::Expr(a), Self::Expr(b)) => arc_eq(a, b),
            _ => false,
        }
    }
}

impl LengthPercentage {
    pub const ZERO: Self = Self::Px(0.0);

    /// Its length in px, percentages of `basis`: in the range a computed
    /// length is (Blink's `CalculationValue::Evaluate`, then its
    /// `LayoutUnit`).
    pub fn resolve(&self, basis: f32) -> f32 {
        let v = match self {
            Self::Px(px) => *px,
            Self::Percent(percent) => *percent / 100.0 * basis,
            Self::Calc {
                px,
                percent,
                non_negative,
            } => {
                let v = *px + *percent / 100.0 * basis;
                if *non_negative { v.max(0.0) } else { v }
            }
            Self::Expr(expr) => return expr.evaluate(basis),
        };
        clamp_css_length(v)
    }

    /// Its length in px if it needs no basis: a length, not a percentage
    /// or a `calc()` with one.
    pub fn px(&self) -> Option<f32> {
        match self {
            Self::Px(px) => Some(*px),
            Self::Percent(_) | Self::Calc { .. } | Self::Expr(_) => None,
        }
    }

    /// Whether it depends on a basis (a percentage, or a math expression with
    /// one): what layout treats as `auto` where there is no definite one.
    pub fn has_percent(&self) -> bool {
        !matches!(self, Self::Px(_))
    }

    /// Enforces non-negativity on this value (clamping inline leaves to `>= 0`
    /// and setting `non_negative = true` on `Calc` / `Expr`).
    pub fn clamp_non_negative(&mut self) {
        match self {
            Self::Px(px) => *px = px.max(0.0),
            Self::Percent(percent) => *percent = percent.max(0.0),
            Self::Calc { non_negative, .. } => *non_negative = true,
            Self::Expr(expr) => {
                if !expr.non_negative {
                    Arc::make_mut(expr).non_negative = true;
                }
            }
        }
    }

    /// Returns a copy of `self` with non-negativity enforced.
    pub fn into_non_negative(mut self) -> Self {
        self.clamp_non_negative();
        self
    }
}

/// `auto | <length-percentage>`: `margin-*`, `top`, `right`, `bottom`, `left`.
#[derive(Debug, Clone, PartialEq)]
pub enum LengthPercentageOrAuto {
    Auto,
    LengthPercentage(LengthPercentage),
}

/// `width`, `height`, `min-width`, `min-height` (css-sizing 3/4): `auto`,
/// a length or percentage, an intrinsic size keyword, `fit-content(<lp>)`,
/// or `stretch` (Blink's `Length`).
///
/// Flattens [`LengthPercentage`]'s variants alongside `FitContentLimit` behind
/// an `Arc` so the entire enum stays 16 bytes (instead of 24 bytes when two
/// variants each carried a 16-byte `LengthPercentage`).
#[derive(Debug, Clone)]
pub enum Size {
    Auto,
    MinContent,
    MaxContent,
    FitContent,
    Stretch,
    Px(f32),
    Percent(f32),
    Calc {
        px: f32,
        percent: f32,
        non_negative: bool,
    },
    Expr(Arc<CalcExpression>),
    FitContentLimit(Arc<LengthPercentage>),
}

const _: () = assert!(std::mem::size_of::<Size>() == 16);

impl PartialEq for Size {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Auto, Self::Auto)
            | (Self::MinContent, Self::MinContent)
            | (Self::MaxContent, Self::MaxContent)
            | (Self::FitContent, Self::FitContent)
            | (Self::Stretch, Self::Stretch) => true,
            (Self::Px(a), Self::Px(b)) | (Self::Percent(a), Self::Percent(b)) => a == b,
            (
                Self::Calc {
                    px: ap,
                    percent: apc,
                    non_negative: ann,
                },
                Self::Calc {
                    px: bp,
                    percent: bpc,
                    non_negative: bnn,
                },
            ) => ap == bp && apc == bpc && ann == bnn,
            (Self::Expr(a), Self::Expr(b)) => arc_eq(a, b),
            (Self::FitContentLimit(a), Self::FitContentLimit(b)) => arc_eq(a, b),
            _ => false,
        }
    }
}

impl Size {
    /// Converts a [`LengthPercentage`] into a [`Size`] without heap allocation.
    #[inline]
    pub fn from_length_percentage(lp: LengthPercentage) -> Self {
        match lp {
            LengthPercentage::Px(px) => Self::Px(px),
            LengthPercentage::Percent(percent) => Self::Percent(percent),
            LengthPercentage::Calc {
                px,
                percent,
                non_negative,
            } => Self::Calc {
                px,
                percent,
                non_negative,
            },
            LengthPercentage::Expr(expr) => Self::Expr(expr),
        }
    }

    /// Constructs `fit-content(<length-percentage>)`.
    #[inline]
    pub fn fit_content_limit(lp: LengthPercentage) -> Self {
        Self::FitContentLimit(Arc::new(lp))
    }

    /// Returns this size as a [`LengthPercentage`] if it is one (not a sizing
    /// keyword or `fit-content(<lp>)`).
    #[inline]
    pub fn to_length_percentage(&self) -> Option<LengthPercentage> {
        match self {
            Self::Px(px) => Some(LengthPercentage::Px(*px)),
            Self::Percent(percent) => Some(LengthPercentage::Percent(*percent)),
            Self::Calc {
                px,
                percent,
                non_negative,
            } => Some(LengthPercentage::Calc {
                px: *px,
                percent: *percent,
                non_negative: *non_negative,
            }),
            Self::Expr(expr) => Some(LengthPercentage::Expr(Arc::clone(expr))),
            Self::Auto
            | Self::MinContent
            | Self::MaxContent
            | Self::FitContent
            | Self::FitContentLimit(_)
            | Self::Stretch => None,
        }
    }

    /// Whether this size is a `<length-percentage>` value.
    #[inline]
    pub fn is_length_percentage(&self) -> bool {
        matches!(
            self,
            Self::Px(_) | Self::Percent(_) | Self::Calc { .. } | Self::Expr(_)
        )
    }

    /// Its length in px if it is a basis-independent `<length>`.
    #[inline]
    pub fn px(&self) -> Option<f32> {
        match self {
            Self::Px(px) => Some(*px),
            _ => None,
        }
    }

    /// Whether this size is a `<length-percentage>` that depends on a basis.
    #[inline]
    pub fn has_percent(&self) -> bool {
        matches!(self, Self::Percent(_) | Self::Calc { .. } | Self::Expr(_))
    }

    /// Resolves this size against `basis` if it is a `<length-percentage>`.
    #[inline]
    pub fn resolve(&self, basis: f32) -> Option<f32> {
        let v = match self {
            Self::Px(px) => *px,
            Self::Percent(percent) => *percent / 100.0 * basis,
            Self::Calc {
                px,
                percent,
                non_negative,
            } => {
                let v = *px + *percent / 100.0 * basis;
                if *non_negative { v.max(0.0) } else { v }
            }
            Self::Expr(expr) => return Some(expr.evaluate(basis)),
            Self::Auto
            | Self::MinContent
            | Self::MaxContent
            | Self::FitContent
            | Self::FitContentLimit(_)
            | Self::Stretch => return None,
        };
        Some(clamp_css_length(v))
    }

    /// Enforces non-negativity on `<length-percentage>` and `fit-content(<lp>)`
    /// variants.
    pub fn clamp_non_negative(&mut self) {
        match self {
            Self::Px(px) => *px = px.max(0.0),
            Self::Percent(percent) => *percent = percent.max(0.0),
            Self::Calc { non_negative, .. } => *non_negative = true,
            Self::Expr(expr) => {
                if !expr.non_negative {
                    Arc::make_mut(expr).non_negative = true;
                }
            }
            Self::FitContentLimit(limit) => Arc::make_mut(limit).clamp_non_negative(),
            Self::Auto | Self::MinContent | Self::MaxContent | Self::FitContent | Self::Stretch => {
            }
        }
    }
}

/// `max-width` / `max-height` (css-sizing 3/4): `none`, a length or
/// percentage, an intrinsic size keyword, `fit-content(<lp>)`, or `stretch`.
#[derive(Debug, Clone)]
pub enum MaxSize {
    None,
    MinContent,
    MaxContent,
    FitContent,
    Stretch,
    Px(f32),
    Percent(f32),
    Calc {
        px: f32,
        percent: f32,
        non_negative: bool,
    },
    Expr(Arc<CalcExpression>),
    FitContentLimit(Arc<LengthPercentage>),
}

const _: () = assert!(std::mem::size_of::<MaxSize>() == 16);

impl PartialEq for MaxSize {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::None, Self::None)
            | (Self::MinContent, Self::MinContent)
            | (Self::MaxContent, Self::MaxContent)
            | (Self::FitContent, Self::FitContent)
            | (Self::Stretch, Self::Stretch) => true,
            (Self::Px(a), Self::Px(b)) | (Self::Percent(a), Self::Percent(b)) => a == b,
            (
                Self::Calc {
                    px: ap,
                    percent: apc,
                    non_negative: ann,
                },
                Self::Calc {
                    px: bp,
                    percent: bpc,
                    non_negative: bnn,
                },
            ) => ap == bp && apc == bpc && ann == bnn,
            (Self::Expr(a), Self::Expr(b)) => arc_eq(a, b),
            (Self::FitContentLimit(a), Self::FitContentLimit(b)) => arc_eq(a, b),
            _ => false,
        }
    }
}

impl MaxSize {
    /// Converts a [`LengthPercentage`] into a [`MaxSize`] without heap allocation.
    #[inline]
    pub fn from_length_percentage(lp: LengthPercentage) -> Self {
        match lp {
            LengthPercentage::Px(px) => Self::Px(px),
            LengthPercentage::Percent(percent) => Self::Percent(percent),
            LengthPercentage::Calc {
                px,
                percent,
                non_negative,
            } => Self::Calc {
                px,
                percent,
                non_negative,
            },
            LengthPercentage::Expr(expr) => Self::Expr(expr),
        }
    }

    /// Constructs `fit-content(<length-percentage>)`.
    #[inline]
    pub fn fit_content_limit(lp: LengthPercentage) -> Self {
        Self::FitContentLimit(Arc::new(lp))
    }

    /// Returns this max-size as a [`LengthPercentage`] if it is one (not a
    /// sizing keyword or `fit-content(<lp>)`).
    #[inline]
    pub fn to_length_percentage(&self) -> Option<LengthPercentage> {
        match self {
            Self::Px(px) => Some(LengthPercentage::Px(*px)),
            Self::Percent(percent) => Some(LengthPercentage::Percent(*percent)),
            Self::Calc {
                px,
                percent,
                non_negative,
            } => Some(LengthPercentage::Calc {
                px: *px,
                percent: *percent,
                non_negative: *non_negative,
            }),
            Self::Expr(expr) => Some(LengthPercentage::Expr(Arc::clone(expr))),
            Self::None
            | Self::MinContent
            | Self::MaxContent
            | Self::FitContent
            | Self::FitContentLimit(_)
            | Self::Stretch => None,
        }
    }

    /// Its length in px if it is a basis-independent `<length>`.
    #[inline]
    pub fn px(&self) -> Option<f32> {
        match self {
            Self::Px(px) => Some(*px),
            _ => None,
        }
    }

    /// Whether this max-size is a `<length-percentage>` that depends on a basis.
    #[inline]
    pub fn has_percent(&self) -> bool {
        matches!(self, Self::Percent(_) | Self::Calc { .. } | Self::Expr(_))
    }

    /// Resolves this max-size against `basis` if it is a `<length-percentage>`.
    #[inline]
    pub fn resolve(&self, basis: f32) -> Option<f32> {
        let v = match self {
            Self::Px(px) => *px,
            Self::Percent(percent) => *percent / 100.0 * basis,
            Self::Calc {
                px,
                percent,
                non_negative,
            } => {
                let v = *px + *percent / 100.0 * basis;
                if *non_negative { v.max(0.0) } else { v }
            }
            Self::Expr(expr) => return Some(expr.evaluate(basis)),
            Self::None
            | Self::MinContent
            | Self::MaxContent
            | Self::FitContent
            | Self::FitContentLimit(_)
            | Self::Stretch => return None,
        };
        Some(clamp_css_length(v))
    }

    /// Enforces non-negativity on `<length-percentage>` and `fit-content(<lp>)`
    /// variants.
    pub fn clamp_non_negative(&mut self) {
        match self {
            Self::Px(px) => *px = px.max(0.0),
            Self::Percent(percent) => *percent = percent.max(0.0),
            Self::Calc { non_negative, .. } => *non_negative = true,
            Self::Expr(expr) => {
                if !expr.non_negative {
                    Arc::make_mut(expr).non_negative = true;
                }
            }
            Self::FitContentLimit(limit) => Arc::make_mut(limit).clamp_non_negative(),
            Self::None | Self::MinContent | Self::MaxContent | Self::FitContent | Self::Stretch => {
            }
        }
    }
}

/// `aspect-ratio` (css-sizing 4; Blink's `StyleAspectRatio`): `auto`,
/// `<ratio>`, or `auto <ratio>`. Raw numerator and denominator (including
/// degenerate `0` or `infinity`) are retained for serialization; `NaN` and
/// `-0.0` are normalized to `0.0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AspectRatio {
    Auto,
    Ratio(f32, f32),
    AutoAndRatio(f32, f32),
}

impl AspectRatio {
    /// Normalizes `NaN` and `-0.0` to `0.0` so stored ratios censor `NaN`
    /// (matching `ComputedStyle`'s `PartialEq` invariant) and never serialize
    /// `-0`.
    pub fn normalize(value: f32) -> f32 {
        if value.is_nan() || value == 0.0 {
            0.0
        } else {
            value
        }
    }

    /// The preferred width-over-height ratio for layout, or `None` for `auto`
    /// and degenerate ratios (either side `<= 0`, non-finite, or overflowing /
    /// underflowing quotient).
    pub fn layout_ratio(self) -> Option<f32> {
        let (w, h) = match self {
            Self::Auto => return None,
            Self::Ratio(w, h) | Self::AutoAndRatio(w, h) => (w, h),
        };
        if w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite() {
            let r = w / h;
            (r > 0.0 && r.is_finite()).then_some(r)
        } else {
            None
        }
    }

    /// Whether CSS Sizing 4 §4.1 forces `aspect-ratio` to apply to the content
    /// box even when `box-sizing` is `border-box` (true whenever the `auto`
    /// keyword is present).
    pub fn uses_content_box(self) -> bool {
        matches!(self, Self::Auto | Self::AutoAndRatio(..))
    }

    /// Resolves `aspect-ratio` for a replaced element with optional natural
    /// ratio, returning `(effective_ratio, applies_to_box_sizing)`. Whenever
    /// `auto` is present (or a degenerate `<ratio>` falls back to `auto`), the
    /// ratio applies to the content box; only a standalone non-degenerate
    /// `<ratio>` honors `box-sizing: border-box` (css-sizing 4 §4.1).
    pub fn resolve_for_replaced(self, natural_ratio: Option<f32>) -> (Option<f32>, bool) {
        match self {
            Self::Auto => (natural_ratio, false),
            Self::AutoAndRatio(..) => (natural_ratio.or_else(|| self.layout_ratio()), false),
            Self::Ratio(..) => match self.layout_ratio() {
                Some(r) => (Some(r), true),
                None => (natural_ratio, false),
            },
        }
    }
}

/// One axis of `contain-intrinsic-size` (css-sizing 4; Blink's
/// `StyleIntrinsicLength`): `none`, `auto none`, `<length>`, or
/// `auto <length>`. Stored pixel values are finite, non-negative, and clamped
/// to [`MAX_CSS_LENGTH`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ContainIntrinsicSize {
    None,
    AutoNone,
    Length(f32),
    AutoLength(f32),
}

impl ContainIntrinsicSize {
    /// Normalizes negative, `-0.0`, and out-of-range pixel values into the
    /// finite non-negative CSS length range.
    pub fn clamp_px(px: f32) -> f32 {
        let clamped = clamp_css_length(px).max(0.0);
        if clamped == 0.0 { 0.0 } else { clamped }
    }

    /// The fallback explicit intrinsic inner size in pixels, or `None`.
    /// machopo remembers no last size of a box that skips its contents, so
    /// `auto <length>` and `auto none` (CSS Sizing 4 §5.2) are always this
    /// fallback.
    pub fn length(self) -> Option<f32> {
        match self {
            Self::None | Self::AutoNone => None,
            Self::Length(px) | Self::AutoLength(px) => Some(px),
        }
    }
}

/// `flex-basis`: `content`, or a size as for `width`.
#[derive(Debug, Clone, PartialEq)]
pub enum FlexBasis {
    Content,
    Size(Size),
}

const _: () = assert!(std::mem::size_of::<FlexBasis>() == 16);

/// `<track-breadth>` (css-grid 2): how big a grid track wants to be. `L`
/// is the length type: computed here, as declared in `style`.
#[derive(Debug, Clone, PartialEq)]
pub enum TrackBreadth<L = LengthPercentage> {
    LengthPercentage(L),
    /// `fr`: a share of the free space.
    Flex(f32),
    Auto,
    MinContent,
    MaxContent,
}

/// `<track-size>`: a breadth, `minmax()` or `fit-content()`.
#[derive(Debug, Clone, PartialEq)]
pub enum TrackSize<L = LengthPercentage> {
    Breadth(TrackBreadth<L>),
    MinMax(TrackBreadth<L>, TrackBreadth<L>),
    FitContent(L),
}

/// `repeat()`'s first argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatCount {
    Count(u16),
    AutoFill,
    AutoFit,
}

/// The names of one grid line (`[a b]`); empty for none.
pub type LineNames = Arc<[Arc<str>]>;

/// One entry of `grid-template-columns` / `-rows`: a track, or
/// `repeat()` of some, with the names of the lines around each of its
/// tracks (one more than the tracks, or none at all).
#[derive(Debug, Clone, PartialEq)]
pub enum GridTrack<L = LengthPercentage> {
    Size(TrackSize<L>),
    Repeat(RepeatCount, Arc<[TrackSize<L>]>, Arc<[LineNames]>),
}

/// `grid-template-columns` / `-rows`: the tracks, and the names of the
/// lines before each entry and after the last (one more than the entries,
/// or none at all); a `repeat()`'s last line takes the names after it too.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackList<L = LengthPercentage> {
    /// Empty for `none`.
    pub tracks: Arc<[GridTrack<L>]>,
    pub line_names: Arc<[LineNames]>,
}

impl<L> TrackList<L> {
    /// `none`.
    pub fn none() -> Self {
        Self {
            tracks: Arc::new([]),
            line_names: Arc::new([]),
        }
    }
}

impl<L> TrackList<L> {
    /// The same list with its lengths mapped by `f`.
    pub fn map<M>(&self, f: impl Fn(&L) -> M) -> TrackList<M> {
        TrackList {
            tracks: self.tracks.iter().map(|track| track.map(&f)).collect(),
            line_names: self.line_names.clone(),
        }
    }
}

/// One named area of `grid-template-areas`, between grid lines numbered
/// from 1. As many as the template has, as Blink keeps them (up to its
/// million tracks); layout takes as many as taffy does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridArea {
    pub name: Arc<str>,
    pub row_start: u32,
    pub row_end: u32,
    pub column_start: u32,
    pub column_end: u32,
}

/// `grid-template-areas` (Blink's `NamedGridAreaMap`): the named areas,
/// each a rectangle, and the size of the template, which unnamed cells
/// (`.`) may make larger than the areas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridTemplateAreas {
    pub areas: Arc<[GridArea]>,
    pub rows: u32,
    pub columns: u32,
}

impl<L> TrackBreadth<L> {
    /// The same breadth with its length mapped by `f`.
    pub fn map<M>(&self, f: impl FnOnce(&L) -> M) -> TrackBreadth<M> {
        match self {
            Self::LengthPercentage(v) => TrackBreadth::LengthPercentage(f(v)),
            Self::Flex(v) => TrackBreadth::Flex(*v),
            Self::Auto => TrackBreadth::Auto,
            Self::MinContent => TrackBreadth::MinContent,
            Self::MaxContent => TrackBreadth::MaxContent,
        }
    }
}

impl<L> TrackSize<L> {
    /// The same size with its lengths mapped by `f`.
    pub fn map<M>(&self, f: impl Fn(&L) -> M) -> TrackSize<M> {
        match self {
            Self::Breadth(b) => TrackSize::Breadth(b.map(f)),
            Self::MinMax(min, max) => TrackSize::MinMax(min.map(&f), max.map(&f)),
            Self::FitContent(v) => TrackSize::FitContent(f(v)),
        }
    }
}

impl<L> GridTrack<L> {
    /// The same track with its lengths mapped by `f`.
    pub fn map<M>(&self, f: impl Fn(&L) -> M) -> GridTrack<M> {
        match self {
            Self::Size(size) => GridTrack::Size(size.map(f)),
            Self::Repeat(count, sizes, names) => GridTrack::Repeat(
                *count,
                sizes.iter().map(|size| size.map(&f)).collect(),
                names.clone(),
            ),
        }
    }
}

/// `grid-auto-flow`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridAutoFlow {
    Row,
    Column,
    RowDense,
    ColumnDense,
}

/// `grid-row-start` and the others (`<grid-line>`): `auto`, a line
/// number (not 0; negative from the end), a span of tracks, or the same
/// counting only the lines with a name (an area's name standing for its
/// `-start` or `-end` line).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GridLine {
    Auto,
    Line(i32),
    Span(u32),
    /// A name alone: the same line as `Named(name, 1)`, written without the
    /// number.
    Ident(Arc<str>),
    Named(Arc<str>, i32),
    NamedSpan(Arc<str>, u32),
}

/// `display`, the values laid out so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    Block,
    Inline,
    /// A block container that establishes a block formatting context
    /// (css-display 3, `flow-root`).
    FlowRoot,
    /// A block-level flex container.
    Flex,
    /// A block-level grid container.
    Grid,
    /// An inline-level block container: an atomic inline, laid out as a
    /// whole on a line.
    InlineBlock,
    /// An inline-level flex container, an atomic inline.
    InlineFlex,
    /// An inline-level grid container, an atomic inline.
    InlineGrid,
    /// `-webkit-box`: a block-level flex container with the `-webkit-box-*`
    /// properties for its direction, alignment and items' flexing (Blink's
    /// `EDisplay::kWebkitBox`). With a vertical `-webkit-line-clamp` it is a
    /// `flow-root` instead.
    WebkitBox,
    /// `-webkit-inline-box`: an inline-level `-webkit-box`, an atomic
    /// inline.
    WebkitInlineBox,
    /// `table` and the table-internal values: a table box, or one of its
    /// parts, which the table fixup puts in one.
    Table(TableDisplay),
    /// `inline-table`: an inline-level table box, an atomic inline.
    InlineTable,
    /// A block container with a marker (css-lists 3; Blink's
    /// `LayoutListItem`): block-level, laid out as `block`.
    ListItem,
    /// No box of its own: its children (and `::before`, `::after`) are
    /// laid out as its parent's (css-display 3). It still has a style,
    /// which they inherit. Not blockified; the root element's is `block`.
    Contents,
    None,
}

/// `table` and the table-internal `display` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableDisplay {
    Table,
    RowGroup,
    HeaderGroup,
    FooterGroup,
    Row,
    Cell,
    ColumnGroup,
    Column,
    Caption,
}

impl Display {
    /// Whether the element's box is block-level: a box in the box tree,
    /// not inline content.
    pub fn is_block_level(self) -> bool {
        matches!(
            self,
            Self::Block
                | Self::FlowRoot
                | Self::Flex
                | Self::Grid
                | Self::WebkitBox
                | Self::Table(_)
                | Self::ListItem
        )
    }

    /// Whether its children are flex or grid items (Blink's
    /// `IsDisplayFlexibleOrGridBox`): blockified, in `order`, painted whole,
    /// with their `z-index`.
    pub fn is_flexible_or_grid(self) -> bool {
        self.blockifies_children() || self.is_webkit_box()
    }

    /// Whether its children are blockified (Blink's
    /// `ComputedStyle::BlockifiesChildren`): a flex or grid container's, but
    /// not a `-webkit-box`'s, whose inline children go into anonymous
    /// items as text does.
    pub fn blockifies_children(self) -> bool {
        matches!(
            self,
            Self::Flex | Self::Grid | Self::InlineFlex | Self::InlineGrid
        )
    }

    /// Whether it is a `-webkit-box`, block-level or inline-level.
    pub fn is_webkit_box(self) -> bool {
        matches!(self, Self::WebkitBox | Self::WebkitInlineBox)
    }

    /// Whether the element generates no box at all: `none`, and the table
    /// column values, which aren't rendered (CSS 2 § 17.2; Chrome renders
    /// nothing for them outside a table either).
    pub fn generates_no_box(self) -> bool {
        matches!(
            self,
            Self::None | Self::Table(TableDisplay::Column | TableDisplay::ColumnGroup)
        )
    }

    /// Whether it is a flex container, block-level or inline-level, a
    /// `-webkit-box` too.
    pub fn is_flex(self) -> bool {
        matches!(
            self,
            Self::Flex | Self::InlineFlex | Self::WebkitBox | Self::WebkitInlineBox
        )
    }

    /// Whether it is a grid container, block-level or inline-level.
    pub fn is_grid(self) -> bool {
        matches!(self, Self::Grid | Self::InlineGrid)
    }

    /// Whether the element's box is an atomic inline (css-display): a box
    /// in the box tree, sized and placed as one piece of inline content.
    /// An inline replaced element (`<img>`) is one too, whatever its
    /// `display`: that is the element's, not the style's.
    pub fn is_atomic_inline(self) -> bool {
        matches!(
            self,
            Self::InlineBlock
                | Self::InlineFlex
                | Self::InlineGrid
                | Self::WebkitInlineBox
                | Self::InlineTable
        )
    }

    /// The block-level `display` of an element that has to be one
    /// (css-display, "blockification"; Blink's `EquivalentBlockDisplay`):
    /// a table-internal box becomes a block container.
    pub fn blockified(self) -> Self {
        match self {
            Self::Inline | Self::InlineBlock => Self::Block,
            Self::InlineFlex => Self::Flex,
            Self::InlineGrid => Self::Grid,
            Self::WebkitInlineBox => Self::WebkitBox,
            Self::InlineTable => Self::Table(TableDisplay::Table),
            Self::Table(TableDisplay::Table) => self,
            Self::Table(_) => Self::Block,
            other => other,
        }
    }
}

/// A pseudo-element whose style is computed with its element's
/// (`blink::PseudoId`): its box is part of the element's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PseudoId {
    Before,
    After,
    /// A list item's marker.
    Marker,
    /// A top-layer element's backdrop (`::backdrop`, css-position 4).
    Backdrop,
}

/// The computed styles of an element's pseudo-elements, stored with the
/// element's (Stylo's `EagerPseudoStyles`): one for each that a rule
/// matches, a list item's `::marker`'s (the user-agent stylesheet's
/// rule always matches it), and a top-layer element's `::backdrop`'s.
/// Only a `::before` or `::after` with `content` generates a box, a marker
/// with something to show, and a `::backdrop` on an element in the top layer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PseudoStyles {
    pub before: Option<Arc<ComputedStyle>>,
    pub after: Option<Arc<ComputedStyle>>,
    pub marker: Option<Arc<ComputedStyle>>,
    pub backdrop: Option<Arc<ComputedStyle>>,
}

impl PseudoStyles {
    pub fn get(&self, pseudo: PseudoId) -> Option<&Arc<ComputedStyle>> {
        match pseudo {
            PseudoId::Before => self.before.as_ref(),
            PseudoId::After => self.after.as_ref(),
            PseudoId::Marker => self.marker.as_ref(),
            PseudoId::Backdrop => self.backdrop.as_ref(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.before.is_none()
            && self.after.is_none()
            && self.marker.is_none()
            && self.backdrop.is_none()
    }
}

/// `content` (css-content 3): what a `::before`, `::after` or `::marker`
/// generates, or an image that replaces an element.
#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    /// `none` on `::before` and `::after`; a marker's image or text from its
    /// `list-style-image` and `list-style-type`; an element's own.
    Normal,
    None,
    Items {
        items: Arc<[ContentItem]>,
        /// The alternative text, after a `/`: only for `getComputedStyle`,
        /// as nothing reads a page aloud. Its `attr()`s have no values.
        alt: Arc<[ContentItem]>,
    },
}

impl Content {
    /// The image that is all of it, which replaces an element's content (as
    /// Blink's `LayoutObject::CreateObject` tells).
    pub fn only_image(&self) -> Option<&BackgroundImage> {
        match self {
            Self::Items { items, .. } => match &**items {
                [ContentItem::Image(image)] => Some(image),
                _ => None,
            },
            Self::Normal | Self::None => None,
        }
    }

    /// Its images, in order.
    pub fn images(&self) -> impl Iterator<Item = &BackgroundImage> {
        let items: &[ContentItem] = match self {
            Self::Items { items, .. } => items,
            Self::Normal | Self::None => &[],
        };
        items.iter().filter_map(|item| match item {
            ContentItem::Image(image) => Some(image),
            _ => None,
        })
    }
}

/// One item of `content`'s list.
#[derive(Debug, Clone, PartialEq)]
pub enum ContentItem {
    /// Not `none`, and not in the alternative text.
    Image(BackgroundImage),
    String(Arc<str>),
    /// `attr(name)`: the element's attribute's value, which `style` puts
    /// in, so that a new value is a new style; serialized as the function.
    Attr {
        name: Arc<str>,
        value: Arc<str>,
    },
    /// `counter(name, style)`: the innermost counter of that name's value,
    /// which layout works out.
    Counter {
        name: Arc<str>,
        style: ListStyleType,
    },
    /// `counters(name, separator, style)`: the values of every counter of
    /// that name in the element's set, outermost first.
    Counters {
        name: Arc<str>,
        separator: Arc<str>,
        style: ListStyleType,
    },
}

/// `list-style-type` (css-lists 3), and the counter style of `counter()`
/// and `counters()`: the predefined counter styles machopo has
/// (css-counter-styles 3), `none`, and for a marker a string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListStyleType {
    Disc,
    Circle,
    Square,
    DisclosureOpen,
    DisclosureClosed,
    Decimal,
    DecimalLeadingZero,
    LowerRoman,
    UpperRoman,
    LowerGreek,
    /// `lower-alpha` and `lower-latin` are the same style, each kept as
    /// written.
    LowerAlpha,
    LowerLatin,
    UpperAlpha,
    UpperLatin,
    None,
    /// A counter style machopo doesn't have, by its name as written (a
    /// predefined one, or one `@counter-style` would define): rendered as
    /// `decimal`, the fallback of one that isn't defined.
    Named(Arc<str>),
    /// The marker's text, as is (`list-style-type` only).
    String(Arc<str>),
}

impl ListStyleType {
    /// The symbol it is, the same whatever the counter's value, which a
    /// marker draws as a shape (Blink's `ListMarker::MarkerTextType::
    /// kSymbolValue`).
    pub fn symbol(&self) -> Option<CounterSymbol> {
        match self {
            Self::Disc => Some(CounterSymbol::Disc),
            Self::Circle => Some(CounterSymbol::Circle),
            Self::Square => Some(CounterSymbol::Square),
            Self::DisclosureOpen => Some(CounterSymbol::DisclosureOpen),
            Self::DisclosureClosed => Some(CounterSymbol::DisclosureClosed),
            _ => None,
        }
    }
}

/// A counter style that is a symbol: drawn as a shape of the font's size,
/// not as a character of whichever font has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CounterSymbol {
    Disc,
    Circle,
    Square,
    /// A triangle that points to the block's end.
    DisclosureOpen,
    /// A triangle that points to the line's end, as `direction` has it.
    DisclosureClosed,
}

impl CounterSymbol {
    /// Whether it is one of the two triangles, which Blink draws wherever
    /// a counter shows them, not in a marker alone
    /// (`CounterStyle::IsDisclosureMarker`).
    pub fn is_disclosure(self) -> bool {
        matches!(self, Self::DisclosureOpen | Self::DisclosureClosed)
    }
}

/// `list-style-position`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListStylePosition {
    /// Outside the list item's first line, before its start.
    Outside,
    /// The first inline box of the list item's first line.
    Inside,
}

/// One counter `counter-reset` instantiates (css-lists 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CounterReset {
    pub name: Arc<str>,
    /// `None` for a `reversed()` one without a value: layout works it out
    /// from the counter's increments.
    pub value: Option<i32>,
    pub reversed: bool,
}

/// One counter `counter-increment` or `counter-set` changes, by or to
/// `value`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CounterChange {
    pub name: Arc<str>,
    pub value: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexDirection {
    Row,
    RowReverse,
    Column,
    ColumnReverse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexWrap {
    Nowrap,
    Wrap,
    WrapReverse,
}

/// css-align 3 § 4.4, "Overflow Alignment": where something goes that is
/// larger than what it is aligned in (Blink's `OverflowAlignment`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowAlignment {
    /// Neither is given: `unsafe`, but an out-of-flow box is moved to
    /// overflow as little as it can.
    Default,
    /// Where it is aligned, though that loses its start.
    Unsafe,
    /// At the start.
    Safe,
}

/// `justify-content` / `align-content` (css-align 3): how the free space
/// between and around items or lines is shared (Blink's
/// `StyleContentAlignmentData`). The baseline values are not supported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentAlignment {
    pub position: ContentPosition,
    /// `Default` for `normal` and the distributed values.
    pub overflow: OverflowAlignment,
}

impl ContentAlignment {
    pub const NORMAL: Self = Self {
        position: ContentPosition::Normal,
        overflow: OverflowAlignment::Default,
    };

    /// The computed value: `flex-start` and `flex-end` are legacy names of
    /// `flow-start` and `flow-end`.
    pub fn computed(self) -> Self {
        let position = match self.position {
            ContentPosition::FlexStart => ContentPosition::FlowStart,
            ContentPosition::FlexEnd => ContentPosition::FlowEnd,
            position => position,
        };
        Self { position, ..self }
    }
}

/// [`ContentAlignment`]'s position or distribution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentPosition {
    /// What the layout mode does by default: `flex-start` for
    /// `justify-content`, `stretch` for `align-content` in flex.
    Normal,
    Start,
    End,
    /// As declared only: `FlowStart` and `FlowEnd` in a computed style.
    FlexStart,
    FlexEnd,
    /// The start and end of the way a flex container lays its items or
    /// lines out; elsewhere `Start` and `End`.
    FlowStart,
    FlowEnd,
    Center,
    /// `justify-content` only: `start` if the axis isn't the inline one.
    Left,
    Right,
    Stretch,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// `align-items` / `align-self` and `justify-items` / `justify-self`
/// (css-align 3): where an item goes in the cross axis, or its grid area
/// (Blink's `StyleSelfAlignmentData`). `last baseline` is not supported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemAlignment {
    pub position: ItemPosition,
    /// `Default` for `normal`, `stretch` and `baseline`.
    pub overflow: OverflowAlignment,
}

impl ItemAlignment {
    pub const NORMAL: Self = Self::at(ItemPosition::Normal);

    /// At `position`, without `safe` or `unsafe`.
    pub const fn at(position: ItemPosition) -> Self {
        Self {
            position,
            overflow: OverflowAlignment::Default,
        }
    }

    /// The computed value: `flex-start` and `flex-end` are legacy names of
    /// `flow-start` and `flow-end`.
    pub fn computed(self) -> Self {
        let position = match self.position {
            ItemPosition::FlexStart => ItemPosition::FlowStart,
            ItemPosition::FlexEnd => ItemPosition::FlowEnd,
            position => position,
        };
        Self { position, ..self }
    }
}

/// [`ItemAlignment`]'s position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemPosition {
    /// `stretch` for flex items.
    Normal,
    Stretch,
    Start,
    End,
    /// `self-start` / `self-end`: the start and end in the item's own
    /// direction.
    SelfStart,
    SelfEnd,
    /// As declared only: `FlowStart` and `FlowEnd` in a computed style.
    FlexStart,
    FlexEnd,
    /// The start and end of the way a flex container lays its lines out;
    /// elsewhere `Start` and `End`.
    FlowStart,
    FlowEnd,
    Center,
    /// `justify-items` and `justify-self` only.
    Left,
    Right,
    Baseline,
}

/// `float` (CSS 2 § 9.5.1; css-logical 1 § 2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Float {
    None,
    Left,
    Right,
    /// The start and end in the containing block's direction, not the
    /// element's own ([`physical`](Self::physical)).
    InlineStart,
    InlineEnd,
}

impl Float {
    /// `Left`, `Right` or `None` in a containing block with `direction`
    /// (Blink's `ComputedStyle::Floating(cb_style)`).
    pub fn physical(self, direction: Direction) -> Self {
        match (self, direction) {
            (Self::InlineStart, Direction::Ltr) | (Self::InlineEnd, Direction::Rtl) => Self::Left,
            (Self::InlineEnd, Direction::Ltr) | (Self::InlineStart, Direction::Rtl) => Self::Right,
            (physical, _) => physical,
        }
    }
}

/// `clear` (CSS 2 § 9.5.2; css-logical 1 § 2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clear {
    None,
    Left,
    Right,
    Both,
    /// As [`Float`]'s.
    InlineStart,
    InlineEnd,
}

impl Clear {
    /// `Left`, `Right`, `Both` or `None` in a containing block with
    /// `direction` (Blink's `ComputedStyle::Clear(cb_style)`).
    pub fn physical(self, direction: Direction) -> Self {
        match (self, direction) {
            (Self::InlineStart, Direction::Ltr) | (Self::InlineEnd, Direction::Rtl) => Self::Left,
            (Self::InlineEnd, Direction::Ltr) | (Self::InlineStart, Direction::Rtl) => Self::Right,
            (physical, _) => physical,
        }
    }
}

/// `position` (css-position 3), the values laid out so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Position {
    Static,
    /// In flow, then moved by `top` / `right` / `bottom` / `left`.
    Relative,
    /// Out of flow, laid out against its containing block (the nearest
    /// positioned ancestor's padding box, else the initial containing
    /// block).
    Absolute,
    /// Out of flow, laid out against the viewport of the frame it is in,
    /// and not moved when that viewport scrolls.
    Fixed,
    /// In flow, then moved as its nearest scrollport scrolls to stay
    /// `top` / `right` / `bottom` / `left` inside it, as far as its
    /// containing block lets it.
    Sticky,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxSizing {
    ContentBox,
    BorderBox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderStyle {
    None,
    /// `none`, but for table cells' border conflicts (which machopo doesn't
    /// resolve yet).
    Hidden,
    Solid,
    Dotted,
    Dashed,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

impl BorderStyle {
    /// Whether the side is drawn at all.
    pub fn is_drawn(self) -> bool {
        !matches!(self, Self::None | Self::Hidden)
    }

    /// Whether it covers the whole side, as `solid` does: what a
    /// background under it can't show through (Blink's
    /// `BorderEdge::ObscuresBackgroundEdge`; not the gaps of `dotted`,
    /// `dashed` and `double`).
    pub fn is_filled(self) -> bool {
        matches!(
            self,
            Self::Solid | Self::Groove | Self::Ridge | Self::Inset | Self::Outset
        )
    }
}

/// `outline-style`: `auto` (the platform's focus ring) or a border style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutlineStyle {
    Auto,
    /// `none` and the border styles (not `hidden`, which an outline
    /// doesn't take).
    Line(BorderStyle),
}

impl OutlineStyle {
    /// Whether an outline is drawn at all.
    pub fn is_drawn(self) -> bool {
        match self {
            Self::Auto => true,
            Self::Line(style) => style.is_drawn(),
        }
    }
}

/// One `box-shadow` (Blink's `ShadowData`): its offsets, blur radius and
/// spread distance in px, its color, and whether it is `inset`.
#[derive(Debug, Clone, PartialEq)]
pub struct BoxShadow {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: StyleColor,
    pub inset: bool,
}

/// One `filter` function, computed (Blink's `FilterOperation`): amounts
/// as numbers (1 for 100%), at least 0, at most 1 for `grayscale()`,
/// `invert()`, `opacity()` and `sepia()`.
#[derive(Debug, Clone, PartialEq)]
pub enum FilterFunction {
    /// The standard deviation, in px.
    Blur(f32),
    Brightness(f32),
    Contrast(f32),
    /// No spread, never `inset`; its blur a radius, as `box-shadow`'s.
    DropShadow(BoxShadow),
    Grayscale(f32),
    /// Degrees.
    HueRotate(f32),
    Invert(f32),
    Opacity(f32),
    Saturate(f32),
    Sepia(f32),
}

/// `isolation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Isolation {
    #[default]
    Auto,
    Isolate,
}

/// `mix-blend-mode`, and a layer's `background-blend-mode`: how what is
/// painted is mixed with what is under it (Blink's `BlendMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
    /// `mix-blend-mode`'s alone.
    PlusLighter,
}

/// `overflow-x` / `overflow-y`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Overflow {
    #[default]
    Visible,
    /// Clipped, but not a scroll container (css-overflow 3): no scrolling
    /// at all, no block formatting context of its own, and a flex item
    /// keeps its automatic minimum size. Next to an axis that scrolls it
    /// computes to `hidden`.
    Clip,
    /// Clipped, and scrollable only programmatically (a `#fragment`).
    Hidden,
    /// Scrollable by the user when the content overflows.
    Auto,
    /// Scrollable by the user; without scrollbars, the same as `auto`.
    Scroll,
}

impl Overflow {
    /// Whether the user can scroll this axis (wheel, keys).
    pub fn user_scrollable(self) -> bool {
        matches!(self, Self::Auto | Self::Scroll)
    }
}

/// One function of `transform` (2D and 3D; Blink's `TransformOperation`
/// kinds). Percentages in `Translate`/`Translate3d` are of the reference box
/// (`transform-box`), resolved when the box is known.
#[derive(Debug, Clone, PartialEq)]
pub enum TransformOperation {
    Translate(LengthPercentage, LengthPercentage),
    /// `translate3d(x, y, z)` and `translateZ(z)`: `z` in px.
    Translate3d(LengthPercentage, LengthPercentage, f32),
    Scale(f32, f32),
    /// `scale3d(x, y, z)` and `scaleZ(z)`.
    Scale3d(f32, f32, f32),
    /// `rotate()` and `rotateZ()`, in degrees: kept as an angle, not a
    /// matrix, so that a turn interpolates as a turn.
    Rotate(f32),
    /// `rotate3d(x, y, z, angle)`, `rotateX(angle)`, `rotateY(angle)`:
    /// direction vector as written and angle in degrees.
    Rotate3d(f32, f32, f32, f32),
    /// `skew()`: the x and the y angles in degrees.
    Skew(f32, f32),
    /// `skewX()` and `skewY()`, in degrees: kinds of their own, as each
    /// interpolates only with its own kind (Blink's `kSkewX`, `kSkewY`).
    SkewX(f32),
    SkewY(f32),
    /// `perspective(<length [0,∞]> | none)`: `None` for `none`, else px `>= 0`.
    Perspective(Option<f32>),
    /// `matrix(a, b, c, d, e, f)`.
    Matrix([f32; 6]),
    /// `matrix3d(m11, ..., m44)` in column-major `f64`, boxed to keep
    /// `TransformOperation` compact.
    Matrix3d(Box<[f64; 16]>),
    /// `from` `progress` of the way to `to`, two lists that interpolate
    /// as matrices but need the box for them (a percentage): kept until
    /// it is known (Blink's `InterpolatedTransformOperation`).
    Interpolated {
        from: Arc<[TransformOperation]>,
        to: Arc<[TransformOperation]>,
        progress: f32,
    },
}

impl TransformOperation {
    /// The function as a 4×4 `f64` matrix, percentages against `basis` (the
    /// reference box's size).
    pub fn matrix(&self, basis: SizeF) -> Transform {
        match self {
            Self::Translate(x, y) => Transform::translate(
                f64::from(x.resolve(basis.width)),
                f64::from(y.resolve(basis.height)),
            ),
            Self::Translate3d(x, y, z) => Transform::translate_3d(
                f64::from(x.resolve(basis.width)),
                f64::from(y.resolve(basis.height)),
                f64::from(*z),
            ),
            Self::Scale(x, y) => Transform::scale(f64::from(*x), f64::from(*y)),
            Self::Scale3d(x, y, z) => {
                Transform::scale_3d(f64::from(*x), f64::from(*y), f64::from(*z))
            }
            Self::Rotate(degrees) => Transform::rotate_z(f64::from(*degrees)),
            Self::Rotate3d(x, y, z, degrees) => Transform::rotate_3d(
                f64::from(*x),
                f64::from(*y),
                f64::from(*z),
                f64::from(*degrees),
            ),
            Self::Skew(x, y) => Transform::skew(f64::from(*x), f64::from(*y)),
            Self::SkewX(x) => Transform::skew(f64::from(*x), 0.0),
            Self::SkewY(y) => Transform::skew(0.0, f64::from(*y)),
            // CSS Transforms 2 §4.2: lengths < 1px clamp to 1px when computing the matrix.
            Self::Perspective(None) => Transform::IDENTITY,
            Self::Perspective(Some(d)) => Transform::perspective(f64::from(*d).max(1.0)),
            Self::Matrix(m) => Transform::from_2d(Affine(*m)),
            Self::Matrix3d(m) => Transform(**m),
            Self::Interpolated { from, to, progress } => {
                let (from, to) = (
                    transform_list_matrix(from, basis),
                    transform_list_matrix(to, basis),
                );
                // One that can't be inverted steps at the middle (css-
                // transforms 2, "Interpolation of Matrices").
                Transform::blend(&from, &to, (*progress).into()).unwrap_or(if *progress < 0.5 {
                    from
                } else {
                    to
                })
            }
        }
    }
}

/// `transform`'s functions as one 4×4 `f64` matrix, the first outermost,
/// percentages against `basis` (the reference box's size): identity for none.
pub fn transform_list_matrix(operations: &[TransformOperation], basis: SizeF) -> Transform {
    operations
        .iter()
        .fold(Transform::IDENTITY, |matrix, operation| {
            matrix.then(&operation.matrix(basis))
        })
}

/// `transform`'s functions projected to a 2D affine matrix (for 2D callers such
/// as SVG gradients).
pub fn transform_list_affine(operations: &[TransformOperation], basis: SizeF) -> Affine {
    transform_list_matrix(operations, basis)
        .to_2d_affine()
        .unwrap_or(Affine::IDENTITY)
}

/// `translate` property's computed value (css-transforms 2 §4.1).
#[derive(Debug, Clone, PartialEq)]
pub struct Translate {
    pub x: LengthPercentage,
    pub y: LengthPercentage,
    /// In px.
    pub z: f32,
}

impl Translate {
    pub const ZERO: Self = Self {
        x: LengthPercentage::ZERO,
        y: LengthPercentage::ZERO,
        z: 0.0,
    };

    pub fn matrix(&self, basis: SizeF) -> Transform {
        Transform::translate_3d(
            f64::from(self.x.resolve(basis.width)),
            f64::from(self.y.resolve(basis.height)),
            f64::from(self.z),
        )
    }
}

/// `scale` property's computed value (css-transforms 2 §4.1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scale {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Scale {
    pub const ONE: Self = Self {
        x: 1.0,
        y: 1.0,
        z: 1.0,
    };

    pub fn matrix(self) -> Transform {
        Transform::scale_3d(f64::from(self.x), f64::from(self.y), f64::from(self.z))
    }
}

/// `rotate` property's computed value (css-transforms 2 §4.1): rotation axis
/// (`[0, 0, 1]` for 2D / `z`, `[0, 0, 0]` if a zero vector was specified) and
/// angle in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rotate {
    pub axis: [f32; 3],
    pub angle: f32,
}

impl Rotate {
    pub const fn z(angle: f32) -> Self {
        Self {
            axis: [0.0, 0.0, 1.0],
            angle,
        }
    }

    pub const fn from_axis_angle(x: f32, y: f32, z: f32, angle: f32) -> Self {
        Self {
            axis: [x, y, z],
            angle,
        }
    }

    pub fn matrix(self) -> Transform {
        Transform::rotate_3d(
            f64::from(self.axis[0]),
            f64::from(self.axis[1]),
            f64::from(self.axis[2]),
            f64::from(self.angle),
        )
    }
}

/// `backface-visibility` (css-transforms 2 §4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackfaceVisibility {
    #[default]
    Visible,
    Hidden,
}

/// `transform-style` (css-transforms 2 §6.1; Blink's `ETransformStyle3D`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TransformStyle {
    #[default]
    Flat,
    Preserve3d,
}

/// Individual transform properties (`translate`, `scale`, `rotate`), kept
/// behind `Option<Arc<_>>` inside [`EffectsData`] so elements without them
/// incur only 8 bytes (`None`) and zero heap allocation (Blink stores them
/// behind nullable pointers on its transform group).
///
/// Invariant: when all three fields are `None`, `EffectsData::individual_transforms`
/// is collapsed back to `None` so `has_transform()` and `PartialEq` stay O(1).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IndividualTransforms {
    pub translate: Option<Translate>,
    pub scale: Option<Scale>,
    pub rotate: Option<Rotate>,
}

impl IndividualTransforms {
    pub fn is_empty(&self) -> bool {
        self.translate.is_none() && self.scale.is_none() && self.rotate.is_none()
    }
}

/// `transform-origin`'s computed value: the 3D point in the reference box
/// the transform is about (`x`, `y` relative to reference box; `z` in px).
#[derive(Debug, Clone, PartialEq)]
pub struct TransformOrigin {
    pub x: LengthPercentage,
    pub y: LengthPercentage,
    /// In px.
    pub z: f32,
}

impl TransformOrigin {
    /// `50% 50% 0`.
    pub const CENTER: Self = Self {
        x: LengthPercentage::Percent(50.0),
        y: LengthPercentage::Percent(50.0),
        z: 0.0,
    };
}

/// `tab-size`: tab stops every so many spaces (the space's advance with
/// `letter-spacing` and `word-spacing`), or every so many px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TabSize {
    Spaces(f32),
    Px(f32),
}

/// `clip` (css-masking 1, deprecated, on absolutely positioned boxes): its
/// `rect()`'s edges in px from the border box's top left corner, top,
/// right, bottom, left, each `None` for `auto` (the border box's edge).
pub type ClipRect = [Option<f32>; 4];

/// A `<geometry-box>` (css-masking 1): the box a `clip-path` is laid on.
/// `fill-box`, `stroke-box` and `view-box` are an SVG element's; a CSS
/// box takes them as `border-box`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeometryBox {
    BorderBox,
    PaddingBox,
    ContentBox,
    MarginBox,
    FillBox,
    StrokeBox,
    ViewBox,
}

/// A `<shape-radius>` (css-shapes 1), computed.
#[derive(Debug, Clone, PartialEq)]
pub enum ShapeRadius {
    Length(LengthPercentage),
    ClosestSide,
    FarthestSide,
}

/// A `<basic-shape>` (css-shapes 1), computed: `rect()` and `xywh()` are
/// `inset()` by then (Blink's `BasicShapeInset`).
#[derive(Debug, Clone, PartialEq)]
pub enum BasicShape {
    /// Its insets from the reference box's top, right, bottom and left
    /// edges, and its corners' radii (horizontal, vertical) from the top
    /// left round.
    Inset {
        insets: [LengthPercentage; 4],
        radii: [(LengthPercentage, LengthPercentage); 4],
    },
    /// `None` for a center not given (the reference box's), which stays
    /// unwritten (Chrome's computed value).
    Circle {
        radius: ShapeRadius,
        center: Option<Position2D>,
    },
    Ellipse {
        radii: (ShapeRadius, ShapeRadius),
        center: Option<Position2D>,
    },
    /// Its points, and the radius `round` gives its corners (css-shapes
    /// 2), in px.
    Polygon {
        fill_rule: FillRule,
        round: f32,
        points: Arc<[(LengthPercentage, LengthPercentage)]>,
    },
    /// Its path data as written, in px of the reference box.
    Path {
        fill_rule: FillRule,
        segments: Arc<[PathSegment]>,
    },
}

/// `clip-path` (css-masking 1), computed: a shape on a box, a box's own
/// (rounded) shape, or a `<clipPath>` by `url()` (resolved, or a fragment
/// alone as written: an element of the same document).
#[derive(Debug, Clone, PartialEq)]
pub enum ClipPath {
    None,
    Shape(Arc<BasicShape>, GeometryBox),
    Box(GeometryBox),
    Url(Arc<str>),
}

/// What `will-change` announces, where it isn't `auto` (css-will-change 1;
/// Blink's `StyleWillChangeData`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WillChange {
    /// As written, in order: what `getComputedStyle()` gives.
    pub names: Arc<[Arc<str>]>,
    /// What those that name a property do to the box now.
    pub effects: WillChangeEffects,
}

/// What the properties `will-change` names do to a box before they change:
/// what any value of theirs but the initial one would (css-will-change 1:
/// "If any non-initial value of a property would cause the element to
/// create a stacking context, specifying that property in will-change must
/// cause the element to create a stacking context", and so for containing
/// blocks).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WillChangeEffects(u8);

impl WillChangeEffects {
    pub const NONE: Self = Self(0);
    /// A stacking context, whatever the box.
    pub const STACKING_CONTEXT: Self = Self(1);
    /// `z-index`: a stacking context where `z-index` applies.
    pub const Z_INDEX: Self = Self(2);
    /// `transform` and the properties like it: a box contains the absolute
    /// and the fixed boxes in it, and the fixed backgrounds in it scroll.
    pub const TRANSFORM: Self = Self(4);
    /// `filter` and `backdrop-filter`: any but the root element contains
    /// the absolute and the fixed boxes in it.
    pub const FILTER: Self = Self(8);
    /// `contain`: so does a box that containment applies to.
    pub const CONTAIN: Self = Self(16);
    /// `position`: it contains the absolute boxes in it, not the fixed.
    pub const POSITION: Self = Self(32);
    /// `opacity` and the filters: a `preserve-3d` box is flat.
    pub const FLATTENS: Self = Self(64);
    /// A Backdrop Root (Filter Effects 2 § 4.1).
    pub const BACKDROP_ROOT: Self = Self(128);

    /// Whether it has all of `other`.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// It and `other`.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// `contain` (css-contain 2): the containment a box asks for (Blink's
/// `kContains*` bits). Which of it applies depends on the box: none to a
/// non-atomic inline box, nor size containment to a table or a cell, nor
/// any to a table row, row group or column (Blink's
/// `IsEligibleForSizeContainment` and `IsEligibleForPaintOrLayoutContainment`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Contain(u8);

impl Contain {
    pub const NONE: Self = Self(0);
    pub const INLINE_SIZE: Self = Self(1);
    const BLOCK_SIZE: Self = Self(2);
    pub const SIZE: Self = Self(Self::INLINE_SIZE.0 | Self::BLOCK_SIZE.0);
    pub const LAYOUT: Self = Self(4);
    pub const STYLE: Self = Self(8);
    pub const PAINT: Self = Self(16);
    /// `content`: `layout style paint`.
    pub const CONTENT: Self = Self(Self::LAYOUT.0 | Self::STYLE.0 | Self::PAINT.0);
    /// `strict`: `size` and `content`.
    pub const STRICT: Self = Self(Self::SIZE.0 | Self::CONTENT.0);

    /// Whether it has all of `other`.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// It and `other`.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// `content-visibility` (css-contain 2; Blink's `EContentVisibility`): whether
/// a box's contents show. `auto` isn't parsed: nothing finds out what is
/// relevant to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ContentVisibility {
    #[default]
    Visible,
    Hidden,
}

/// `container-type` (css-conditional 5; Blink's `EContainerType`): whether an
/// element establishes a size query container and along which axes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum ContainerType {
    /// Initial value: not a size query container.
    #[default]
    Normal = 0,
    /// Inline-axis size query container (`inline-size`, `layout`, `style` containment).
    InlineSize = 1,
    /// Two-axis size query container (`size`, `layout`, `style` containment).
    Size = 2,
}

impl ContainerType {
    /// Whether this establishes a size query container (`inline-size` or `size`).
    #[inline]
    pub const fn is_size_container(self) -> bool {
        !matches!(self, Self::Normal)
    }

    /// Whether inline-axis size queries (`width`/`inline-size`, `cqi`/`cqw`) can
    /// query this container.
    #[inline]
    pub const fn queries_inline(self) -> bool {
        matches!(self, Self::InlineSize | Self::Size)
    }

    /// Whether block-axis size queries (`height`/`block-size`, `cqb`/`cqh`) can
    /// query this container.
    #[inline]
    pub const fn queries_block(self) -> bool {
        matches!(self, Self::Size)
    }

    /// Implicit containment applied by `container-type` without mutating
    /// `ComputedStyle`'s `contain` property (CSS Conditional 5 / CSSWG #10544;
    /// Blink's `ShouldApply*Containment`): size/inline-size and style
    /// containment, without full layout containment (an independent formatting
    /// context is established separately in `layout` like `display: flow-root`
    /// so abspos/fixedpos, baselines, and scrollable overflow propagate out).
    #[inline]
    pub const fn implied_contain(self) -> Contain {
        match self {
            Self::Normal => Contain::NONE,
            Self::InlineSize => Contain::INLINE_SIZE.union(Contain::STYLE),
            Self::Size => Contain::SIZE.union(Contain::STYLE),
        }
    }
}

/// `container-name` (css-conditional 5; Blink's `ScopedCSSNameList`): `None`
/// for `none`, or an ordered list of author `<custom-ident>` names (preserving
/// case and duplicates as specified).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ContainerName {
    #[default]
    None,
    Names(Arc<[Arc<str>]>),
}

impl ContainerName {
    #[inline]
    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// Whether `name` appears in this container's name list (case-sensitive).
    #[inline]
    pub fn matches(&self, name: &str) -> bool {
        match self {
            Self::None => false,
            Self::Names(names) => names.iter().any(|candidate| candidate.as_ref() == name),
        }
    }
}

/// `-webkit-box-orient`: a `-webkit-box`'s direction, its flex direction
/// `row` or `column`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxOrient {
    Horizontal,
    Vertical,
}

/// `-webkit-box-direction`: whether a `-webkit-box`'s items go the other
/// way (`row-reverse`, `column-reverse`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxDirection {
    Normal,
    Reverse,
}

/// `-webkit-box-pack`: a `-webkit-box`'s `justify-content`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxPack {
    Start,
    Center,
    End,
    Justify,
}

/// `-webkit-box-align`: the alignment of all of a `-webkit-box`'s items in
/// the cross axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxAlign {
    Stretch,
    Start,
    Center,
    End,
    Baseline,
}

/// `object-fit`: how a replaced element's content is sized in its content
/// box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectFit {
    Fill,
    Contain,
    Cover,
    None,
    ScaleDown,
}

/// `transform-box`: the box `transform-origin` and `translate()`'s
/// percentages are of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransformBox {
    ContentBox,
    BorderBox,
    FillBox,
    StrokeBox,
    ViewBox,
}

/// One entry of `font-family`, and the generic families: the fonts' own
/// types, so that what a style asks for is looked up as it is.
pub use gfx::{FontFamily, GenericFamily};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontStyle {
    Normal,
    Italic,
    Oblique,
}

/// `font-stretch`'s keywords (CSS Fonts 3), as a canvas's `fontStretch`
/// and the `font` shorthand take them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FontStretch {
    UltraCondensed,
    ExtraCondensed,
    Condensed,
    SemiCondensed,
    #[default]
    Normal,
    SemiExpanded,
    Expanded,
    ExtraExpanded,
    UltraExpanded,
}

impl FontStretch {
    /// The width it asks a font for, as a percentage of normal.
    pub fn percentage(self) -> f32 {
        match self {
            Self::UltraCondensed => 50.0,
            Self::ExtraCondensed => 62.5,
            Self::Condensed => 75.0,
            Self::SemiCondensed => 87.5,
            Self::Normal => 100.0,
            Self::SemiExpanded => 112.5,
            Self::Expanded => 125.0,
            Self::ExtraExpanded => 150.0,
            Self::UltraExpanded => 200.0,
        }
    }
}

/// `font-variant-caps`, and a canvas's `fontVariantCaps`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FontVariantCaps {
    #[default]
    Normal,
    SmallCaps,
    AllSmallCaps,
    PetiteCaps,
    AllPetiteCaps,
    Unicase,
    TitlingCaps,
}

/// `font-variant-ligatures`: `none`, or what each kind of ligature is
/// set to (`None` its default); all `None` is `normal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FontVariantLigatures {
    pub none: bool,
    pub common: Option<bool>,
    pub discretionary: Option<bool>,
    pub historical: Option<bool>,
    pub contextual: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumericFigure {
    Lining,
    Oldstyle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumericSpacing {
    Proportional,
    Tabular,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumericFraction {
    Diagonal,
    Stacked,
}

/// `font-variant-numeric`: each part `None` (or `false`) for `normal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FontVariantNumeric {
    pub figure: Option<NumericFigure>,
    pub spacing: Option<NumericSpacing>,
    pub fraction: Option<NumericFraction>,
    pub ordinal: bool,
    pub slashed_zero: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EastAsianVariant {
    Jis78,
    Jis83,
    Jis90,
    Jis04,
    Simplified,
    Traditional,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EastAsianWidth {
    Full,
    Proportional,
}

/// `font-variant-east-asian`: each part `None` (or `false`) for `normal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FontVariantEastAsian {
    pub variant: Option<EastAsianVariant>,
    pub width: Option<EastAsianWidth>,
    pub ruby: bool,
}

/// The functions of `font-variant-alternates`, in css-fonts 4's order
/// (which WPT's parsing tests write them in; Chrome's computed value puts
/// `styleset()` and `character-variant()` last).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AlternatesFunction {
    Stylistic,
    Styleset,
    CharacterVariant,
    Swash,
    Ornaments,
    Annotation,
}

/// `font-variant-alternates`. Its functions name `@font-feature-values`
/// entries, which machopo hasn't: only `historical-forms` takes effect.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FontVariantAlternates {
    pub historical_forms: bool,
    /// Each function and its names, in [`AlternatesFunction`]'s order.
    pub functions: Arc<[(AlternatesFunction, AlternatesNames)]>,
}

/// The `@font-feature-values` names a `font-variant-alternates` function
/// takes.
pub type AlternatesNames = Arc<[Box<str>]>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FontVariantPosition {
    #[default]
    Normal,
    Sub,
    Super,
}

/// `font-variant-emoji`: parsed only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FontVariantEmoji {
    #[default]
    Normal,
    Text,
    Emoji,
    Unicode,
}

/// One of `font-feature-settings`: an OpenType feature tag and its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontFeatureSetting {
    pub tag: [u8; 4],
    pub value: u32,
}

/// One of `font-variation-settings`: an axis tag and its value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontVariationSetting {
    pub tag: [u8; 4],
    pub value: f32,
}

/// `font-size-adjust`'s font metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontSizeAdjustMetric {
    ExHeight,
    CapHeight,
    ChWidth,
    IcWidth,
    IcHeight,
}

/// `font-size-adjust`: parsed only (machopo doesn't scale the font by it).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FontSizeAdjust {
    None,
    /// The metric, and the value: `None` is `from-font`.
    Adjust(FontSizeAdjustMetric, Option<f32>),
}

/// `font-kerning`, and a canvas's `fontKerning`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FontKerning {
    #[default]
    Auto,
    Normal,
    None,
}

/// `text-rendering` (inherited), and a canvas's `textRendering`: neither
/// changes how machopo draws text yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextRendering {
    #[default]
    Auto,
    OptimizeSpeed,
    OptimizeLegibility,
    GeometricPrecision,
}

/// Which way text runs: `direction`'s values (a canvas's comes from its
/// `dir` attributes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Direction {
    #[default]
    Ltr,
    Rtl,
}

/// How an inline element's text takes part in the paragraph's bidi
/// (`unicode-bidi`, css-writing-modes 4 § 2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UnicodeBidi {
    #[default]
    Normal,
    Embed,
    Isolate,
    BidiOverride,
    IsolateOverride,
    Plaintext,
}

/// Which way lines stack and which way they run: `writing-mode`'s values
/// (CSS Writing Modes 4 § 3.1; Blink's `WritingMode`). machopo's pages
/// have only `horizontal-tb` yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WritingMode {
    /// Lines run left to right (for `ltr`) and stack top to bottom.
    #[default]
    HorizontalTb,
    /// Lines run top to bottom and stack right to left.
    VerticalRl,
    /// Lines run top to bottom and stack left to right.
    VerticalLr,
    /// As `vertical-rl`, with all the text set sideways.
    SidewaysRl,
    /// Lines run bottom to top and stack left to right, the text set
    /// sideways.
    SidewaysLr,
}

/// A box's writing mode and direction, which together say where its
/// inline and block directions point physically (Blink's
/// `WritingDirectionMode`): what layout's logical coordinates are turned
/// physical by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WritingDirectionMode {
    pub writing_mode: WritingMode,
    pub direction: Direction,
}

impl WritingDirectionMode {
    pub const fn new(writing_mode: WritingMode, direction: Direction) -> Self {
        Self {
            writing_mode,
            direction,
        }
    }

    /// Its inline direction is horizontal: lines run across, stack down.
    pub fn is_horizontal(self) -> bool {
        self.writing_mode == WritingMode::HorizontalTb
    }

    pub fn is_ltr(self) -> bool {
        self.direction == Direction::Ltr
    }

    /// Its inline direction goes against its axis: leftwards, or upwards.
    pub fn is_flipped_inlines(self) -> bool {
        self.is_ltr() == (self.writing_mode == WritingMode::SidewaysLr)
    }
}

/// A canvas's `textBaseline`: which line of the text is at the `y` it is
/// drawn at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextBaseline {
    Top,
    Hanging,
    Middle,
    #[default]
    Alphabetic,
    Ideographic,
    Bottom,
}

/// What a canvas's text is laid out in: its font, which way it runs, its
/// spacings in px and its kerning.
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasTextStyle {
    pub font: CanvasFont,
    pub direction: Direction,
    pub letter_spacing: f32,
    pub word_spacing: f32,
    pub kerning: FontKerning,
    /// The canvas element's `-webkit-locale` ([`FontDescription::locale`]).
    pub locale: Option<Arc<str>>,
}

/// A canvas's font as its 2D context computes it from `font` (Blink's
/// `FontDescription` for a canvas): the parts of the `font` shorthand
/// that pick and size a font, `line-height` left out.
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasFont {
    pub family: Arc<[FontFamily]>,
    /// In px.
    pub size: f32,
    pub weight: f32,
    pub style: FontStyle,
    pub stretch: FontStretch,
    pub variant_caps: FontVariantCaps,
}

impl Default for CanvasFont {
    /// HTML's default, `10px sans-serif`.
    fn default() -> Self {
        Self {
            family: Arc::new([FontFamily::Generic(GenericFamily::SansSerif)]),
            size: 10.0,
            weight: 400.0,
            style: FontStyle::Normal,
            stretch: FontStretch::Normal,
            variant_caps: FontVariantCaps::Normal,
        }
    }
}

/// `line-height`, computed: a number stays a number (and inherits as
/// one); lengths and percentages become px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineHeight {
    Normal,
    Number(f32),
    Px(f32),
}

impl LineHeight {
    /// A number's line height in px, at `font_size`: in the range a
    /// computed length is (a big number times a big font is past any
    /// float; Blink's `LayoutUnit` saturates it).
    pub fn number_px(number: f32, font_size: f32) -> f32 {
        clamp_css_length(number * font_size)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Start,
    End,
    Left,
    Right,
    Center,
}

/// `white-space-collapse` (`preserve-spaces` and `discard`, in the spec,
/// aren't in Chrome either).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhiteSpaceCollapse {
    Collapse,
    Preserve,
    PreserveBreaks,
    BreakSpaces,
}

impl WhiteSpaceCollapse {
    /// Whether spaces and tabs collapse.
    pub fn collapses_spaces(self) -> bool {
        matches!(self, Self::Collapse | Self::PreserveBreaks)
    }

    /// Whether newlines are kept as forced breaks.
    pub fn preserves_newlines(self) -> bool {
        !matches!(self, Self::Collapse)
    }
}

/// `text-wrap-mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextWrapMode {
    Wrap,
    Nowrap,
}

/// The `white-space` shorthand's keywords, each a `white-space-collapse`
/// and a `text-wrap-mode` (css-text 4); the pairs with no keyword are
/// written as the two longhands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    Pre,
    Nowrap,
    PreWrap,
    PreLine,
    BreakSpaces,
}

impl WhiteSpace {
    pub fn longhands(self) -> (WhiteSpaceCollapse, TextWrapMode) {
        use TextWrapMode::{Nowrap, Wrap};
        use WhiteSpaceCollapse::{BreakSpaces, Collapse, Preserve, PreserveBreaks};
        match self {
            Self::Normal => (Collapse, Wrap),
            Self::Pre => (Preserve, Nowrap),
            Self::Nowrap => (Collapse, Nowrap),
            Self::PreWrap => (Preserve, Wrap),
            Self::PreLine => (PreserveBreaks, Wrap),
            Self::BreakSpaces => (BreakSpaces, Wrap),
        }
    }

    /// The keyword for this pair, if it has one.
    pub fn from_longhands(collapse: WhiteSpaceCollapse, wrap: TextWrapMode) -> Option<Self> {
        [
            Self::Normal,
            Self::Pre,
            Self::Nowrap,
            Self::PreWrap,
            Self::PreLine,
            Self::BreakSpaces,
        ]
        .into_iter()
        .find(|keyword| keyword.longhands() == (collapse, wrap))
    }
}

/// `vertical-align`, for an inline-level box (CSS 2's values).
#[derive(Debug, Clone, PartialEq)]
pub enum VerticalAlign {
    Baseline,
    Sub,
    Super,
    TextTop,
    TextBottom,
    Middle,
    Top,
    Bottom,
    /// The baseline raised by this much; a percentage of the box's own
    /// `line-height`.
    Length(LengthPercentage),
}

/// `text-overflow` (css-overflow 4; the `<string>` value and two values
/// aren't supported, as in Chrome).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextOverflow {
    Clip,
    Ellipsis,
}

/// `appearance` (css-ui 4), with the compat keywords Chrome keeps: whether
/// a form control looks native (`auto`, or the widget a keyword names) or
/// as CSS draws it (`none`). What it is used as also depends on the element
/// and on the author's styles (Blink's `EffectiveAppearance`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    None,
    Auto,
    Checkbox,
    Radio,
    Button,
    Listbox,
    Menulist,
    MenulistButton,
    Meter,
    ProgressBar,
    Searchfield,
    Textarea,
    Textfield,
    BaseSelect,
}

/// The native look a form control has, if any: what `appearance` comes to
/// for the element and the author's styles (Blink's `EffectiveAppearance`,
/// whose parts include ones no keyword names, as `push-button`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EffectiveAppearance {
    None,
    Checkbox,
    Radio,
    PushButton,
    /// `<input type=color>`'s.
    SquareButton,
    Listbox,
    Menulist,
    /// A menu list drawn by CSS, with the arrow.
    MenulistButton,
    Meter,
    ProgressBar,
    /// `<input type=range>`'s.
    SliderHorizontal,
    SearchField,
    TextField,
    TextArea,
    /// A search field's clear button (its UA shadow tree's).
    SearchFieldCancelButton,
    /// A number field's spin button (its UA shadow tree's).
    InnerSpinButton,
    /// A range's thumb (its UA shadow tree's).
    SliderThumbHorizontal,
    /// The icon of an `<img>` without its image (its UA shadow tree's).
    BrokenImage,
}

/// `text-transform` (`full-width` and `full-size-kana` aren't supported).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextTransform {
    None,
    Capitalize,
    Uppercase,
    Lowercase,
}

/// `word-break`; `break-word` is Chrome's legacy value, `normal` plus
/// `overflow-wrap: anywhere`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordBreak {
    Normal,
    BreakAll,
    KeepAll,
    BreakWord,
}

/// `overflow-wrap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowWrap {
    Normal,
    BreakWord,
    Anywhere,
}

/// `text-decoration-line`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TextDecorationLine {
    pub underline: bool,
    pub overline: bool,
    pub line_through: bool,
    /// Kept and written back, never drawn (css-text-decor 3 lets a UA not
    /// blink; Chrome doesn't).
    pub blink: bool,
}

impl TextDecorationLine {
    pub const NONE: Self = Self {
        underline: false,
        overline: false,
        line_through: false,
        blink: false,
    };

    pub fn is_none(self) -> bool {
        self == Self::NONE
    }
}

/// `text-decoration-style`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextDecorationStyle {
    #[default]
    Solid,
    Double,
    Dotted,
    Dashed,
    Wavy,
}

/// `text-decoration-thickness` (Blink's `TextDecorationThickness`).
#[derive(Debug, Clone, PartialEq, Default)]
pub enum TextDecorationThickness {
    /// A tenth of the font size.
    #[default]
    Auto,
    /// The font's underline thickness, else `auto`'s.
    FromFont,
    /// A percentage is of the font size.
    Length(LengthPercentage),
}

/// `text-underline-position`: `auto` is none of them; one of `from_font`
/// and `under`, one of `left` and `right` (for vertical text).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TextUnderlinePosition {
    pub from_font: bool,
    pub under: bool,
    pub left: bool,
    pub right: bool,
}

/// `text-decoration-skip-ink`: whether under- and overlines leave a gap
/// where the text's glyphs cross them (Blink's `ETextDecorationSkipInk`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextDecorationSkipInk {
    /// They do, but at the glyphs of characters that would leave little of
    /// the line (CJK ones, `_`, `/` and `\`).
    #[default]
    Auto,
    None,
    /// At every glyph.
    All,
}

/// What an element with `text-decoration-line` draws on the text in it
/// (css-text-decor 3, "decorating box"; Blink's `AppliedTextDecoration`):
/// its lines in its style, color (`currentcolor` its own `color`) and
/// thickness, and its `text-underline-offset`.
#[derive(Debug, Clone, PartialEq)]
pub struct AppliedTextDecoration {
    pub lines: TextDecorationLine,
    pub style: TextDecorationStyle,
    pub color: Color,
    pub thickness: TextDecorationThickness,
    /// `None` is `auto`; a percentage is of the font size.
    pub underline_offset: Option<LengthPercentage>,
}

/// One layer's `background-image` (css-backgrounds 3; Blink's
/// `StyleImage` on a `FillLayer`), `border-image-source`,
/// `list-style-image` and an image in `content`.
#[derive(Debug, Clone, PartialEq)]
pub enum BackgroundImage {
    None,
    Url(ImageUrl),
    Gradient(Arc<Gradient>),
    /// `image-set()`: every option, the one shown picked for the device
    /// scale factor where it is shown ([`BackgroundImage::shown`]), as
    /// Blink picks it once the style is resolved (`ElementStyleResources`)
    /// and keeps the set for `getComputedStyle` (`StyleImageSet`).
    Set(Arc<[ImageSetOption]>),
}

/// One option of an `image-set()`.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageSetOption {
    /// A `Url` or a `Gradient`.
    pub image: BackgroundImage,
    /// In dppx: the image's natural size is its size divided by this.
    pub resolution: f32,
    /// `type()`'s MIME type, as written.
    pub mime_type: Option<Arc<str>>,
}

impl BackgroundImage {
    /// The image shown at `device_scale_factor`, and its resolution in
    /// dppx: itself at 1 but for an `image-set()`, whose option is (as
    /// Blink's `CSSImageSetValue::GetBestOption`) the one of the lowest
    /// resolution at least `device_scale_factor` among those of a type machopo
    /// decodes, else the one of the highest, the first written of equals;
    /// none if each has an unsupported type, or the one picked is of 0dppx
    /// (which Chrome doesn't paint either).
    pub fn shown(&self, device_scale_factor: f32) -> Option<(&BackgroundImage, f32)> {
        let options = match self {
            Self::None => return None,
            Self::Set(options) => options,
            image => return Some((image, 1.0)),
        };
        let supported = options.iter().filter(|option| {
            option
                .mime_type
                .as_deref()
                .is_none_or(site::image_mime::is_supported_image_resource_mime)
        });
        let mut best: Option<&ImageSetOption> = None;
        for option in supported {
            let better = match best {
                None => true,
                Some(best) => {
                    let (new, old) = (option.resolution, best.resolution);
                    if old >= device_scale_factor {
                        new >= device_scale_factor && new < old
                    } else {
                        new > old
                    }
                }
            };
            if better {
                best = Some(option);
            }
        }
        best.filter(|option| option.resolution > 0.0)
            .map(|option| (&option.image, option.resolution))
    }

    /// Whether it was asked for and won't be there: of an `image-set()`, what
    /// was asked for of it.
    pub fn failed(&self) -> bool {
        match self {
            Self::Url(url) => url.failed(),
            Self::Set(options) => {
                let mut asked = options
                    .iter()
                    .filter_map(|option| match &option.image {
                        Self::Url(url) => url.image(),
                        _ => None,
                    })
                    .peekable();
                asked.peek().is_some() && asked.all(|image| image.failed())
            }
            _ => false,
        }
    }

    /// The URL loaded to show it at `device_scale_factor`, if it is one.
    pub fn shown_url(&self, device_scale_factor: f32) -> Option<&ImageUrl> {
        match self.shown(device_scale_factor)? {
            (Self::Url(url), _) => Some(url),
            _ => None,
        }
    }
}

/// `linear-gradient()` / `radial-gradient()` / `conic-gradient()` and their
/// `repeating-` forms, computed: lengths in px, angles in degrees, colors
/// as for a color property.
#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    pub kind: GradientKind,
    pub repeating: bool,
    /// Author-specified `in <color-space> [<hue-method> hue]`, or `None` when
    /// omitted (defaults to `srgb` for all-legacy stops and `oklab` otherwise).
    pub interpolation: Option<ColorInterpolationMethod>,
    /// The color stops and hints, in order; at least one stop, and a
    /// hint only between two stops.
    pub items: Arc<[GradientItem]>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GradientKind {
    Linear(LinearDirection),
    Radial {
        shape: RadialShape,
        size: RadialSize,
        position: Position2D,
    },
    Conic {
        /// Where the turn starts, in degrees clockwise from "up".
        from: f32,
        position: Position2D,
    },
}

/// Which way a linear gradient's line goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LinearDirection {
    /// Degrees clockwise from "up", as `<angle>` computes.
    Angle(f32),
    /// `to <side-or-corner>`: the horizontal side, the vertical side, at
    /// least one of them. `to bottom` is the default.
    To(Option<HorizontalSide>, Option<VerticalSide>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HorizontalSide {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerticalSide {
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadialShape {
    Circle,
    Ellipse,
}

/// How big a radial gradient's ending shape is.
#[derive(Debug, Clone, PartialEq)]
pub enum RadialSize {
    ClosestSide,
    FarthestSide,
    ClosestCorner,
    FarthestCorner,
    /// A circle's radius.
    Circle(f32),
    /// An ellipse's two radii.
    Ellipse(LengthPercentage, LengthPercentage),
}

/// One color stop (its position `None` where it is to be spread out
/// between its neighbours), or a color hint: where between two stops the
/// color is halfway.
#[derive(Debug, Clone, PartialEq)]
pub enum GradientItem {
    Stop(StyleColor, Option<GradientPosition>),
    Hint(GradientPosition),
}

/// Where a gradient's stop or hint is.
#[derive(Debug, Clone, PartialEq)]
pub enum GradientPosition {
    /// Along the gradient's line; a percentage of the turn in a conic
    /// gradient, which takes no length.
    LengthPercentage(LengthPercentage),
    /// Around a conic gradient's center: degrees from where it starts.
    Angle(f32),
}

impl GradientPosition {
    /// Where it is on a line of `length` px, or in a turn of `length`
    /// degrees.
    pub fn resolve(&self, length: f32) -> f32 {
        match self {
            Self::LengthPercentage(position) => position.resolve(length),
            Self::Angle(degrees) => *degrees,
        }
    }
}

/// A `<position>` component, computed (css-values 4): the offset from the
/// start (left or top) side, or from the end side for a length after
/// `right` / `bottom` (`right 10px` is `calc(100% - 10px)`, which has no
/// other form without `calc()`). Keywords and percentages from the end
/// side come to percentages from the start.
#[derive(Debug, Clone, PartialEq)]
pub struct PositionComponent {
    pub from_end: bool,
    pub offset: LengthPercentage,
}

impl PositionComponent {
    pub const START: Self = Self {
        from_end: false,
        offset: LengthPercentage::Percent(0.0),
    };
    pub const CENTER: Self = Self {
        from_end: false,
        offset: LengthPercentage::Percent(50.0),
    };

    /// Where in `area` px the component puts its point (for
    /// `background-position`, `area` is the room left beside the image).
    pub fn resolve(&self, area: f32) -> f32 {
        let offset = self.offset.resolve(area);
        if self.from_end { area - offset } else { offset }
    }
}

/// A `<position>` (a radial or conic gradient's center), computed.
#[derive(Debug, Clone, PartialEq)]
pub struct Position2D {
    pub x: PositionComponent,
    pub y: PositionComponent,
}

impl Position2D {
    pub const CENTER: Self = Self {
        x: PositionComponent::CENTER,
        y: PositionComponent::CENTER,
    };
}

/// `background-size` for one layer.
#[derive(Debug, Clone, PartialEq)]
pub enum BackgroundSize {
    Cover,
    Contain,
    /// Width and height; `auto` is from the image.
    Explicit(LengthPercentageOrAuto, LengthPercentageOrAuto),
}

impl BackgroundSize {
    pub const AUTO: Self =
        Self::Explicit(LengthPercentageOrAuto::Auto, LengthPercentageOrAuto::Auto);
}

/// `background-repeat` for one axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundRepeat {
    Repeat,
    /// As many whole images as fit, the room left shared between them.
    Space,
    /// As many as fit when each is scaled to fill the area.
    Round,
    NoRepeat,
}

/// `background-attachment`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundAttachment {
    Scroll,
    Fixed,
    Local,
}

/// `background-origin`, and what `background-clip` is unless it is `text`:
/// one of the box's boxes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BackgroundBox {
    BorderBox,
    PaddingBox,
    ContentBox,
}

/// `background-clip`: one of the box's boxes, or the text in it (Blink's
/// `EFillBox`, whose `kBorderArea` this doesn't have).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundClip {
    Box(BackgroundBox),
    Text,
}

/// One background layer, the longhands' values for it put together
/// (Blink's `FillLayer`).
#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundLayer {
    pub image: BackgroundImage,
    pub position_x: PositionComponent,
    pub position_y: PositionComponent,
    pub size: BackgroundSize,
    pub repeat: (BackgroundRepeat, BackgroundRepeat),
    pub attachment: BackgroundAttachment,
    pub clip: BackgroundClip,
    pub origin: BackgroundBox,
    pub blend_mode: BlendMode,
}

impl BackgroundLayer {
    /// Whether it is fixed to its frame's viewport: only an image is (Blink's
    /// `BoxBackgroundPaintContext::ShouldUseFixedAttachment`), a color being
    /// the same wherever it is.
    pub fn is_fixed(&self) -> bool {
        self.attachment == BackgroundAttachment::Fixed && self.image != BackgroundImage::None
    }
}

/// One corner's `border-*-radius`: its horizontal and vertical radii,
/// percentages of the border box's width and height.
#[derive(Debug, Clone, PartialEq)]
pub struct CornerRadius {
    pub x: LengthPercentage,
    pub y: LengthPercentage,
}

impl CornerRadius {
    pub const ZERO: Self = Self {
        x: LengthPercentage::ZERO,
        y: LengthPercentage::ZERO,
    };
}

/// A value per corner, in `border-radius` shorthand order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Corners<T> {
    pub top_left: T,
    pub top_right: T,
    pub bottom_right: T,
    pub bottom_left: T,
}

impl<T: Copy> Corners<T> {
    pub const fn all(value: T) -> Self {
        Self {
            top_left: value,
            top_right: value,
            bottom_right: value,
            bottom_left: value,
        }
    }
}

impl<T: Clone> Corners<T> {
    pub fn all_cloned(value: T) -> Self {
        Self {
            top_left: value.clone(),
            top_right: value.clone(),
            bottom_right: value.clone(),
            bottom_left: value,
        }
    }
}

/// A number or a percentage, as written: `border-image-slice`'s sides.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NumberOrPercentage {
    Number(f32),
    Percent(f32),
}

/// `border-image-slice`: each side's offset into the image, non-negative;
/// `fill` draws the image's middle too.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderImageSlice {
    pub sides: Sides<NumberOrPercentage>,
    pub fill: bool,
}

/// `border-image-width`'s side: a multiple of the border's width, a length
/// or percentage, or the image's own size.
#[derive(Debug, Clone, PartialEq)]
pub enum BorderImageWidth {
    Number(f32),
    LengthPercentage(LengthPercentage),
    Auto,
}

/// `border-image-outset`'s side: a multiple of the border's width, or px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BorderImageOutset {
    Number(f32),
    Px(f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderImageRepeat {
    Stretch,
    Repeat,
    Round,
    Space,
}

/// The `border-image-*` longhands (Blink's `NinePieceImage`).
#[derive(Debug, Clone, PartialEq)]
pub struct BorderImage {
    pub source: BackgroundImage,
    pub slice: BorderImageSlice,
    /// Non-negative.
    pub width: Sides<BorderImageWidth>,
    /// Non-negative.
    pub outset: Sides<BorderImageOutset>,
    /// Horizontal, vertical.
    pub repeat: (BorderImageRepeat, BorderImageRepeat),
}

impl BorderImage {
    pub fn initial() -> Self {
        Self {
            source: BackgroundImage::None,
            slice: BorderImageSlice {
                sides: Sides::all(NumberOrPercentage::Percent(100.0)),
                fill: false,
            },
            width: Sides::all_cloned(BorderImageWidth::Number(1.0)),
            outset: Sides::all(BorderImageOutset::Number(0.0)),
            repeat: (BorderImageRepeat::Stretch, BorderImageRepeat::Stretch),
        }
    }
}

/// A value per physical side, in `margin` / `padding` shorthand order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sides<T> {
    pub top: T,
    pub right: T,
    pub bottom: T,
    pub left: T,
}

impl<T> Sides<T> {
    /// Top, right, bottom, left.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        [
            &mut self.top,
            &mut self.right,
            &mut self.bottom,
            &mut self.left,
        ]
        .into_iter()
    }
}

impl<T: Copy> Sides<T> {
    pub const fn all(value: T) -> Self {
        Self {
            top: value,
            right: value,
            bottom: value,
            left: value,
        }
    }
}

impl<T: Clone> Sides<T> {
    pub fn all_cloned(value: T) -> Self {
        Self {
            top: value.clone(),
            right: value.clone(),
            bottom: value.clone(),
            left: value,
        }
    }
}

/// `visibility` (inherited): a `hidden` or `collapse` box is laid out but
/// not painted or hit, though its descendants may be `visible`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Visible,
    Hidden,
    /// A table row, row group, column or column group takes no room
    /// (layout collapses it); on anything else, as `hidden`.
    Collapse,
}

/// `-webkit-text-security` (inherited): what each character of the text is
/// drawn as, a password field's (Blink's `ETextSecurity`): itself, or a
/// disc, a circle or a square.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextSecurity {
    None,
    Disc,
    Circle,
    Square,
}

impl TextSecurity {
    /// The character drawn for each of the text's (Blink's
    /// `LayoutText::SecureText`): `•`, `◦` or `■`.
    pub fn mask(self) -> Option<char> {
        match self {
            Self::None => None,
            Self::Disc => Some('\u{2022}'),
            Self::Circle => Some('\u{25E6}'),
            Self::Square => Some('\u{25A0}'),
        }
    }
}

/// `cursor`'s keyword (Blink's `ECursor`): what the pointer looks like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorKeyword {
    Auto,
    Default,
    None,
    ContextMenu,
    Help,
    Pointer,
    Progress,
    Wait,
    Cell,
    Crosshair,
    Text,
    VerticalText,
    Alias,
    Copy,
    Move,
    NoDrop,
    NotAllowed,
    Grab,
    Grabbing,
    EResize,
    NResize,
    NeResize,
    NwResize,
    SResize,
    SeResize,
    SwResize,
    WResize,
    EwResize,
    NsResize,
    NeswResize,
    NwseResize,
    ColResize,
    RowResize,
    AllScroll,
    ZoomIn,
    ZoomOut,
}

/// An image in `cursor`'s list: a `Url` or an `image-set()` of `Url`s,
/// each resolved (as written when it is empty or a fragment, as Chrome
/// has it), and its hot spot (Chrome keeps whole numbers).
#[derive(Debug, Clone, PartialEq)]
pub struct CursorImage {
    pub image: BackgroundImage,
    pub hot_spot: Option<(i32, i32)>,
}

/// `cursor` (inherited; Blink's `CursorList` and `ECursor`). machopo loads no
/// cursor images: the keyword after them is the one shown.
#[derive(Debug, Clone, PartialEq)]
pub struct Cursor {
    pub images: Arc<[CursorImage]>,
    pub keyword: CursorKeyword,
}

impl Cursor {
    pub fn initial() -> Self {
        Self {
            images: Arc::new([]),
            keyword: CursorKeyword::Auto,
        }
    }
}

/// `user-select` (inherited, as in Chrome; css-ui 4 has it not inherited,
/// with `auto` looking at the parent's): what the user can select. machopo has
/// no selection of the page's text yet: parsed only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserSelect {
    Auto,
    Text,
    None,
    All,
}

/// `-webkit-user-modify` (inherited): whether the user can edit the
/// element's contents. machopo edits only form controls: parsed only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserModify {
    ReadOnly,
    ReadWrite,
    ReadWritePlaintextOnly,
}

/// `hyphens` (inherited): where a word may break with a hyphen. machopo breaks
/// only at soft hyphens (U+00AD), with a hyphen, unless it is `none`:
/// `auto` finds no other places, as there are no hyphenation dictionaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hyphens {
    None,
    Manual,
    Auto,
}

/// `forced-color-adjust` (inherited). machopo has no forced colors mode:
/// parsed only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForcedColorAdjust {
    Auto,
    None,
    PreserveParentColor,
}

/// `print-color-adjust` (inherited; css-color-adjust 1). machopo doesn't
/// print: parsed only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrintColorAdjust {
    Economy,
    Exact,
}

/// `touch-action` (Pointer Events 3 § 8). machopo has no touch input: parsed
/// only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchAction {
    Auto,
    None,
    Manipulation,
    /// At least one of the three.
    Pan {
        x: Option<TouchPan>,
        y: Option<TouchPan>,
        pinch_zoom: bool,
    },
}

impl TouchAction {
    /// The computed value: `pan-x pan-y pinch-zoom` is all that
    /// `manipulation` allows, and is written so.
    pub fn computed(self) -> Self {
        match self {
            Self::Pan {
                x: Some(TouchPan::Both),
                y: Some(TouchPan::Both),
                pinch_zoom: true,
            } => Self::Manipulation,
            value => value,
        }
    }
}

/// The ways along an axis that `touch-action` lets a pan start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchPan {
    /// `pan-x`, `pan-y`.
    Both,
    /// `pan-left`, `pan-up`.
    Start,
    /// `pan-right`, `pan-down`.
    End,
}

/// Resolved color scheme for evaluating `light-dark()` and system colors
/// (Blink's `mojom::ColorScheme`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum UsedColorScheme {
    #[default]
    Light = 0,
    Dark = 1,
}

/// One token in a non-trivial `color-scheme` list (CSS Color Adjust 1).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ColorSchemeToken {
    Light,
    Dark,
    Custom(Box<str>),
}

/// Heap-allocated token list for `color-scheme` values that contain custom
/// identifiers, duplicates, or three or more tokens.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ColorSchemeList {
    pub tokens: Box<[ColorSchemeToken]>,
    pub only: bool,
}

/// `color-scheme` (inherited, CSS Color Adjust 1; Blink's `ColorScheme`).
///
/// Common keyword combinations stay inline with zero heap allocation; custom
/// identifiers and duplicate/3+ lists share an `Arc<ColorSchemeList>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum ColorScheme {
    #[default]
    Normal,
    Light {
        only: bool,
    },
    Dark {
        only: bool,
    },
    LightDark {
        only: bool,
    },
    DarkLight {
        only: bool,
    },
    Custom(Arc<ColorSchemeList>),
}

const _: () = assert!(std::mem::size_of::<ColorScheme>() <= 16);

impl ColorScheme {
    /// Builds the compact representation for a parsed non-`normal` token list.
    pub fn from_tokens(tokens: Vec<ColorSchemeToken>, only: bool) -> Self {
        use ColorSchemeToken::*;
        match tokens.as_slice() {
            [Light] => Self::Light { only },
            [Dark] => Self::Dark { only },
            [Light, Dark] => Self::LightDark { only },
            [Dark, Light] => Self::DarkLight { only },
            _ => Self::Custom(Arc::new(ColorSchemeList {
                tokens: tokens.into_boxed_slice(),
                only,
            })),
        }
    }

    /// Resolves the element's used color scheme assuming preferred OS scheme is
    /// `Light`: `Dark` only when the list includes `dark` and excludes `light`.
    #[inline]
    pub fn used(&self) -> UsedColorScheme {
        match self {
            Self::Dark { .. } => UsedColorScheme::Dark,
            Self::Normal | Self::Light { .. } | Self::LightDark { .. } | Self::DarkLight { .. } => {
                UsedColorScheme::Light
            }
            Self::Custom(list) => {
                let mut has_light = false;
                let mut has_dark = false;
                for token in &list.tokens {
                    match token {
                        ColorSchemeToken::Light => has_light = true,
                        ColorSchemeToken::Dark => has_dark = true,
                        ColorSchemeToken::Custom(_) => {}
                    }
                }
                if has_dark && !has_light {
                    UsedColorScheme::Dark
                } else {
                    UsedColorScheme::Light
                }
            }
        }
    }
}

/// `text-size-adjust` (inherited): how a mobile browser may enlarge the
/// text. machopo doesn't: parsed only.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TextSizeAdjust {
    Auto,
    /// Non-negative; `none` is 100% (Chrome's computed value).
    Percent(f32),
}

/// `-webkit-font-smoothing` (inherited): how glyphs are antialiased, on
/// macOS in Chrome. Parsed only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontSmoothing {
    Auto,
    None,
    Antialiased,
    SubpixelAntialiased,
}

/// `resize`: which way the user can resize the element. machopo draws no
/// resizer: parsed only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resize {
    None,
    Both,
    Horizontal,
    Vertical,
    Block,
    Inline,
    /// Chrome's `auto`: `both` where text areas can be resized, which they
    /// can in Chrome; its computed value reads back as `both`.
    Auto,
}

/// `scroll-behavior`: whether a script's scroll is smooth. machopo scrolls
/// instantly: parsed only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollBehavior {
    Auto,
    Smooth,
}

/// `overflow-anchor` (css-scroll-anchoring): whether the element and what
/// is in it (but for another scroll container's content) may be a scroll
/// anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowAnchor {
    Auto,
    None,
}

/// `pointer-events` (inherited): what of an element hit testing finds. An
/// HTML box goes by `none` only, every other value as `auto`; an SVG
/// shape by which of its fill and stroke count (`auto` is
/// `VisiblePainted` there).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerEvents {
    Auto,
    None,
    VisiblePainted,
    VisibleFill,
    VisibleStroke,
    Visible,
    Painted,
    Fill,
    Stroke,
    All,
    BoundingBox,
}

/// `border-collapse` (inherited): whether a table's cells have borders of
/// their own, `border-spacing` apart, or share them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderCollapse {
    Separate,
    Collapse,
}

/// `border-spacing` (inherited): px between a separated table's cells,
/// and between them and the table's edges. Non-negative.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderSpacing {
    pub horizontal: f32,
    pub vertical: f32,
}

impl BorderSpacing {
    pub const ZERO: Self = Self {
        horizontal: 0.0,
        vertical: 0.0,
    };
}

/// `table-layout`: whether a table's columns are sized by every cell's
/// content, or by the first row's widths (`fixed`, when the table's
/// `width` isn't `auto`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableLayout {
    Auto,
    Fixed,
}

/// `caption-side` (inherited): which side of a table's grid its captions
/// go on. Chrome has `top` and `bottom` only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptionSide {
    Top,
    Bottom,
}

/// `image-rendering` (inherited): how images are sampled when they are
/// scaled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageRendering {
    Auto,
    /// `-webkit-optimize-contrast`: the four nearest pixels, made smaller
    /// too.
    OptimizeContrast,
    /// The nearest pixel, as `Pixelated` (Blink's
    /// `ComputedStyle::GetInterpolationQuality`).
    CrispEdges,
    Pixelated,
}

/// `empty-cells` (inherited): whether a separated table's cell with no
/// content paints its background and borders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmptyCells {
    Show,
    Hide,
}

/// `fill` and `stroke`: what an SVG shape is painted with (Blink's
/// `SVGPaint`).
#[derive(Debug, Clone, PartialEq)]
pub enum SvgPaint {
    None,
    Color(StyleColor),
    /// A paint server (a gradient, say) by URL, resolved against the
    /// stylesheet's (or the document's) base URL unless it is a fragment
    /// alone, and what to paint if it isn't one.
    Url(Arc<str>, SvgPaintFallback),
}

/// What a `url()` paint falls back to: written as `none` or a color, or
/// nothing, which is `none` for a URL that isn't to a paint server
/// (SVG 2, "Specifying paint").
#[derive(Debug, Clone, PartialEq)]
pub enum SvgPaintFallback {
    Absent,
    None,
    Color(StyleColor),
}

/// `text-anchor`: where a text chunk is placed against its start
/// position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAnchor {
    Start,
    Middle,
    End,
}

/// `stroke-linecap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrokeLinecap {
    Butt,
    Round,
    Square,
}

/// `stroke-linejoin` (Chrome has none of SVG 2's `miter-clip` and `arcs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrokeLinejoin {
    Miter,
    Round,
    Bevel,
}

/// One command of `d`'s path data, as written: relative commands keep
/// their offsets, absolute ones their points (`svgtypes`' segments).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathSegment {
    MoveTo {
        abs: bool,
        x: f32,
        y: f32,
    },
    LineTo {
        abs: bool,
        x: f32,
        y: f32,
    },
    HorizontalLineTo {
        abs: bool,
        x: f32,
    },
    VerticalLineTo {
        abs: bool,
        y: f32,
    },
    CurveTo {
        abs: bool,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        x: f32,
        y: f32,
    },
    SmoothCurveTo {
        abs: bool,
        x2: f32,
        y2: f32,
        x: f32,
        y: f32,
    },
    Quadratic {
        abs: bool,
        x1: f32,
        y1: f32,
        x: f32,
        y: f32,
    },
    SmoothQuadratic {
        abs: bool,
        x: f32,
        y: f32,
    },
    EllipticalArc {
        abs: bool,
        rx: f32,
        ry: f32,
        x_axis_rotation: f32,
        large_arc: bool,
        sweep: bool,
        x: f32,
        y: f32,
    },
    ClosePath,
}

/// The inherited SVG painting properties (Blink's `SVGComputedStyle`
/// inherited group; Stylo's `InheritedSVG`): shared with the parent until one
/// is set (`ComputedStyle::svg_mut`).
#[derive(Debug, Clone, PartialEq)]
pub struct SvgInherited {
    pub fill: SvgPaint,
    /// 0 to 1.
    pub fill_opacity: f32,
    pub fill_rule: FillRule,
    /// How a `<clipPath>`'s shape covers (css-masking 1; inherited).
    pub clip_rule: FillRule,
    pub stroke: SvgPaint,
    /// 0 to 1.
    pub stroke_opacity: f32,
    /// Non-negative; a percentage is of the viewport's normalized
    /// diagonal.
    pub stroke_width: LengthPercentage,
    pub stroke_linecap: StrokeLinecap,
    pub stroke_linejoin: StrokeLinejoin,
    /// Non-negative.
    pub stroke_miterlimit: f32,
    /// Non-negative; empty for `none`.
    pub stroke_dasharray: Arc<[LengthPercentage]>,
    pub stroke_dashoffset: LengthPercentage,
    /// SVG's text (inherited).
    pub text_anchor: TextAnchor,
}

impl SvgInherited {
    pub fn initial() -> Self {
        Self {
            fill: SvgPaint::Color(StyleColor::Rgba(Color::BLACK)),
            fill_opacity: 1.0,
            fill_rule: FillRule::NonZero,
            clip_rule: FillRule::NonZero,
            stroke: SvgPaint::None,
            stroke_opacity: 1.0,
            stroke_width: LengthPercentage::Px(1.0),
            stroke_linecap: StrokeLinecap::Butt,
            stroke_linejoin: StrokeLinejoin::Miter,
            stroke_miterlimit: 4.0,
            stroke_dasharray: Arc::new([]),
            stroke_dashoffset: LengthPercentage::ZERO,
            text_anchor: TextAnchor::Start,
        }
    }
}

/// The non-inherited SVG properties (gradient stops and shape geometry;
/// Blink's `SVGComputedStyle` non-inherited group; Stylo's `SVG`): shared with
/// `INITIAL` until one is set (`ComputedStyle::svg_non_inherited_mut`).
#[derive(Debug, Clone, PartialEq)]
pub struct SvgNonInherited {
    /// A gradient's `<stop>`'s color and opacity (not inherited).
    pub stop_color: StyleColor,
    /// 0 to 1.
    pub stop_opacity: f32,
    pub cx: LengthPercentage,
    pub cy: LengthPercentage,
    /// Non-negative.
    pub r: LengthPercentage,
    /// Non-negative.
    pub rx: LengthPercentageOrAuto,
    pub ry: LengthPercentageOrAuto,
    pub x: LengthPercentage,
    pub y: LengthPercentage,
    /// The path data with every command absolute (Blink's computed `d`);
    /// `None` for `none`.
    pub d: Option<Arc<[PathSegment]>>,
}

impl SvgNonInherited {
    pub fn initial() -> Self {
        Self {
            stop_color: StyleColor::Rgba(Color::BLACK),
            stop_opacity: 1.0,
            cx: LengthPercentage::ZERO,
            cy: LengthPercentage::ZERO,
            r: LengthPercentage::ZERO,
            rx: LengthPercentageOrAuto::Auto,
            ry: LengthPercentageOrAuto::Auto,
            x: LengthPercentage::ZERO,
            y: LengthPercentage::ZERO,
            d: None,
        }
    }
}

/// The inline inherited properties of `ComputedStyle` (`font`,
/// `rare_inherited`, and `svg` are shared whole): one list, so that
/// `inherit` and `same_inherited` can't disagree.
macro_rules! inherited {
    ($then:ident) => {
        $then!(
            color,
            line_height,
            text_align,
            white_space_collapse,
            text_wrap_mode,
            text_transform,
            visibility,
            pointer_events,
            inside_blocking_wheel_event_handler,
            is_inert,
            variables
        )
    };
}

/// Box sizing, dimensions, `vertical-align`, and stacking order
/// (`z-index`), in an `Arc` shared until one is set
/// (`ComputedStyle::box_data_mut`; Blink's `StyleBoxData`).
#[derive(Debug, Clone, PartialEq)]
pub struct BoxData {
    pub box_sizing: BoxSizing,
    pub width: Size,
    pub height: Size,
    pub min_width: Size,
    pub min_height: Size,
    pub max_width: MaxSize,
    pub max_height: MaxSize,
    pub vertical_align: VerticalAlign,
    /// `None` is `auto`.
    pub z_index: Option<i32>,
    /// `z_index` where it applies, `None` elsewhere (Blink's
    /// `EffectiveZIndex`): on positioned boxes, and on flex and grid
    /// items. `auto` is 0 there with `will-change: z-index`, which makes
    /// the box a stacking context. Style sets it, knowing the parent.
    pub effective_z_index: Option<i32>,
}

const _: () = assert!(std::mem::size_of::<BoxData>() <= 136);

impl BoxData {
    pub fn initial() -> Self {
        Self {
            box_sizing: BoxSizing::ContentBox,
            width: Size::Auto,
            height: Size::Auto,
            min_width: Size::Auto,
            min_height: Size::Auto,
            max_width: MaxSize::None,
            max_height: MaxSize::None,
            vertical_align: VerticalAlign::Baseline,
            z_index: None,
            effective_z_index: None,
        }
    }
}

/// Box surround lengths (`margin`, `padding`, `inset`), in an `Arc` shared
/// until one is set (`ComputedStyle::surround_mut`; Blink's
/// `StyleSurroundData`).
#[derive(Debug, Clone, PartialEq)]
pub struct SurroundData {
    pub margin: Sides<LengthPercentageOrAuto>,
    pub padding: Sides<LengthPercentage>,
    /// `top`, `right`, `bottom` and `left`.
    pub inset: Sides<LengthPercentageOrAuto>,
}

impl SurroundData {
    pub fn initial() -> Self {
        Self {
            margin: Sides::all_cloned(LengthPercentageOrAuto::LengthPercentage(
                LengthPercentage::ZERO,
            )),
            padding: Sides::all_cloned(LengthPercentage::ZERO),
            inset: Sides {
                top: LengthPercentageOrAuto::Auto,
                right: LengthPercentageOrAuto::Auto,
                bottom: LengthPercentageOrAuto::Auto,
                left: LengthPercentageOrAuto::Auto,
            },
        }
    }
}

/// Border width, style, and color on all four sides, in an `Arc` shared
/// until one is set (`ComputedStyle::border_mut`; Blink's `BorderData`).
#[derive(Debug, Clone, PartialEq)]
pub struct BorderData {
    /// 0 on every side whose style is `none`.
    pub width: Sides<f32>,
    pub style: Sides<BorderStyle>,
    pub color: Sides<StyleColor>,
}

impl BorderData {
    pub fn initial() -> Self {
        Self {
            // `medium`, computed to 0 because the style is `none`.
            width: Sides::all(0.0),
            style: Sides::all(BorderStyle::None),
            color: Sides::all_cloned(StyleColor::CurrentColor),
        }
    }

    fn cascade_start() -> Self {
        Self {
            // `medium` (3 px): `css::properties::finish` zeroes sides whose
            // style ends up `none` (or swaps back to `initial_arc()` when no
            // border property was written).
            width: Sides::all(3.0),
            style: Sides::all(BorderStyle::None),
            color: Sides::all_cloned(StyleColor::CurrentColor),
        }
    }

    /// Shared initial `BorderData` (`width: 0`, `style: none`), pointer-equal
    /// to `ComputedStyle::initial().border`.
    pub fn initial_arc() -> Arc<Self> {
        INITIAL.with(|initial| initial.border.clone())
    }

    /// Shared cascade-start `BorderData` (`width: 3px`, `style: none`).
    pub fn cascade_start_arc() -> Arc<Self> {
        CASCADE_START_BORDER.with(Arc::clone)
    }

    /// Whether `border` is still the untouched cascade-start singleton.
    pub fn is_cascade_start(border: &Arc<Self>) -> bool {
        CASCADE_START_BORDER.with(|start| Arc::ptr_eq(border, start))
    }
}

/// Flex and grid alignment/gap properties, in an `Arc` shared until one is
/// set (`ComputedStyle::flex_mut`; Blink's `StyleFlexibleBoxData`).
#[derive(Debug, Clone, PartialEq)]
pub struct FlexData {
    pub flex_direction: FlexDirection,
    pub flex_wrap: FlexWrap,
    /// Non-negative.
    pub flex_grow: f32,
    /// Non-negative.
    pub flex_shrink: f32,
    pub flex_basis: FlexBasis,
    /// Where a flex item goes among its siblings: the container lays them
    /// out, and paints them, in `order`-modified document order.
    pub order: i32,
    pub justify_content: ContentAlignment,
    pub align_content: ContentAlignment,
    pub align_items: ItemAlignment,
    /// `None` is `auto`: the parent's `align-items`.
    pub align_self: Option<ItemAlignment>,
    /// Non-negative; `normal` is 0, which it is for flex containers.
    pub row_gap: LengthPercentage,
    pub column_gap: LengthPercentage,
    /// `legacy`, the initial value, is `normal` with no inheritance of
    /// `left` / `right` / `center`, which aren't supported.
    pub justify_items: ItemAlignment,
    /// `None` is `auto`: the parent's `justify-items`.
    pub justify_self: Option<ItemAlignment>,
}

const _: () = assert!(std::mem::size_of::<FlexData>() <= 96);

impl FlexData {
    pub fn initial() -> Self {
        Self {
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Nowrap,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: FlexBasis::Size(Size::Auto),
            order: 0,
            justify_content: ContentAlignment::NORMAL,
            align_content: ContentAlignment::NORMAL,
            align_items: ItemAlignment::NORMAL,
            align_self: None,
            row_gap: LengthPercentage::ZERO,
            column_gap: LengthPercentage::ZERO,
            justify_items: ItemAlignment::NORMAL,
            justify_self: None,
        }
    }
}

/// Transform and box-shadow properties, kept in a lightweight `Arc` group
/// separate from `RareNonInherited` so setting or animating `transform`
/// avoids copying rare data (`ComputedStyle::effects_mut`; Blink's
/// `StyleTransformData`).
#[derive(Debug, Clone)]
pub struct EffectsData {
    /// Empty for `none`.
    pub transform: Arc<[TransformOperation]>,
    /// Individual transform properties (`translate`, `scale`, `rotate`),
    /// `None` when all three are `none`.
    pub individual_transforms: Option<Arc<IndividualTransforms>>,
    pub transform_origin: TransformOrigin,
    pub transform_box: TransformBox,
    pub backface_visibility: BackfaceVisibility,
    pub transform_style: TransformStyle,
    /// `box-shadow`, the first on top; empty for `none`.
    pub box_shadow: Arc<[BoxShadow]>,
}

impl PartialEq for EffectsData {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            transform,
            individual_transforms,
            transform_origin,
            transform_box,
            backface_visibility,
            transform_style,
            box_shadow,
        } = self;
        let individual_eq = match (individual_transforms, &other.individual_transforms) {
            (None, None) => true,
            (Some(a), Some(b)) => arc_eq(a, b),
            _ => false,
        };
        arc_eq(transform, &other.transform)
            && individual_eq
            && *transform_origin == other.transform_origin
            && *transform_box == other.transform_box
            && *backface_visibility == other.backface_visibility
            && *transform_style == other.transform_style
            && arc_eq(box_shadow, &other.box_shadow)
    }
}

impl EffectsData {
    pub fn initial() -> Self {
        Self {
            transform: Arc::new([]),
            individual_transforms: None,
            transform_origin: TransformOrigin::CENTER,
            transform_box: TransformBox::ViewBox,
            backface_visibility: BackfaceVisibility::Visible,
            transform_style: TransformStyle::Flat,
            box_shadow: Arc::new([]),
        }
    }
}

/// `ComputedStyle`'s non-inherited properties most elements leave
/// initial, in an `Arc` it shares (`ComputedStyle::rare_mut` to set one).
#[derive(Debug, Clone, PartialEq)]
pub struct RareNonInherited {
    /// The `animation-*` longhands.
    pub animations: Animations,
    /// Custom properties registered with `inherits: false` (Blink's
    /// `StyleNonInheritedVariables`). Unregistered and `inherits: true`
    /// properties live in `ComputedStyle::variables`.
    pub non_inherited_variables: StyleVariables,
    /// Its `::selection`'s custom properties, if its own `::selection`
    /// rules declare some: its own, then its declarations'. A highlight's
    /// custom properties are its originating element's and its own, never
    /// its parent highlight's (css-pseudo 4, WPT's
    /// `highlight-cascade-009.html`), so they aren't in the
    /// `HighlightStyle` the children share. `None`: its own.
    pub highlight_variables: Option<StyleVariables>,
    pub grid_template_columns: TrackList,
    pub grid_template_rows: TrackList,
    /// `None` for `none`.
    pub grid_template_areas: Option<Arc<GridTemplateAreas>>,
    /// The implicit tracks' sizes, repeated.
    pub grid_auto_columns: Arc<[TrackSize]>,
    pub grid_auto_rows: Arc<[TrackSize]>,
    pub grid_auto_flow: GridAutoFlow,
    pub grid_row_start: GridLine,
    pub grid_row_end: GridLine,
    pub grid_column_start: GridLine,
    pub grid_column_end: GridLine,
    /// `border-top-left-radius` and the others.
    pub border_radius: Corners<CornerRadius>,
    /// Not inherited, as the other two; empty is `none`.
    pub counter_reset: Arc<[CounterReset]>,
    pub counter_increment: Arc<[CounterChange]>,
    pub counter_set: Arc<[CounterChange]>,
    /// Only `::before`'s, `::after`'s and `::marker`'s generate anything.
    pub content: Content,
    pub object_fit: ObjectFit,
    pub object_position: Position2D,
    pub aspect_ratio: AspectRatio,
    pub contain_intrinsic_width: ContainIntrinsicSize,
    pub contain_intrinsic_height: ContainIntrinsicSize,
    /// The `-webkit-box` longhands: they apply to a `-webkit-box` and its
    /// items only.
    pub box_orient: BoxOrient,
    pub box_direction: BoxDirection,
    pub box_pack: BoxPack,
    pub box_align: BoxAlign,
    pub box_flex: f32,
    /// At least 1.
    pub box_ordinal_group: u32,
    /// `-webkit-line-clamp`: `None` is `none`, else at least 1.
    pub line_clamp: Option<u32>,
    pub contain: Contain,
    pub content_visibility: ContentVisibility,
    /// `container-type` (css-conditional 5).
    pub container_type: ContainerType,
    /// `container-name` (css-conditional 5).
    pub container_name: ContainerName,
    /// `clip`: `None` is `auto`.
    pub clip: Option<ClipRect>,
    pub clip_path: ClipPath,
    pub text_decoration_style: TextDecorationStyle,
    pub text_decoration_color: StyleColor,
    pub text_decoration_thickness: TextDecorationThickness,
    /// `filter`, applied in order; empty for `none`.
    pub filter: Arc<[FilterFunction]>,
    /// `backdrop-filter`, applied in order; empty for `none`.
    pub backdrop_filter: Arc<[FilterFunction]>,
    pub isolation: Isolation,
    pub mix_blend_mode: BlendMode,
    /// Its `display` was `-webkit-box` or `-webkit-inline-box`, made
    /// `flow-root` or `inline-block` by a vertical `-webkit-line-clamp`
    /// (Blink's `IsSpecifiedDisplayWebkitBox`): not a property's, set by
    /// the style's adjustment.
    pub specified_display_webkit_box: bool,
    pub resize: Resize,
    pub scroll_behavior: ScrollBehavior,
    pub overflow_anchor: OverflowAnchor,
    pub overflow_clip_margin: OverflowClipMargin,
    pub overscroll_behavior_x: OverscrollBehavior,
    pub overscroll_behavior_y: OverscrollBehavior,
    /// `scroll-margin` and `scroll-padding`, the initial ones shared.
    pub scroll_insets: Arc<ScrollInsets>,
    pub scrollbar_width: ScrollbarWidth,
    pub scrollbar_gutter: ScrollbarGutter,
    /// What its `::-webkit-scrollbar` rules come to, for a container the user
    /// can scroll, the root element and `<body>`: `None` while none of them
    /// matches it.
    pub webkit_scrollbars: Option<Arc<gfx::ScrollbarStyle>>,
    /// The units those rules use: not in `ComputedStyle::unit_flags`, which
    /// an element styled by a worker has before its scrollbars are known.
    pub webkit_scrollbar_units: UnitFlags,
    pub border_image: BorderImage,
    /// The `mask-*` longhands, the initial ones shared.
    pub masks: Arc<Masks>,
    /// As written, whatever the style (css-ui 4: unlike a border's).
    pub outline_width: f32,
    pub outline_style: OutlineStyle,
    pub outline_color: StyleColor,
    pub outline_offset: f32,
    /// `perspective`: `None` for `none`, else px `>= 0` (Blink's rare-non-inherited).
    pub perspective: Option<f32>,
    /// `perspective-origin`, initial `50% 50%` (Blink's rare-non-inherited).
    pub perspective_origin: Position2D,
    /// `will-change`: `None` for `auto`, as nearly every style has it.
    pub will_change: Option<Arc<WillChange>>,
    pub touch_action: TouchAction,
}

/// `ComputedStyle`'s font properties, in an `Arc` it shares with its parent
/// until one is set (`ComputedStyle::font_mut`; Blink's `FontDescription`):
/// the `font` shorthand sets them together.
#[derive(Debug, Clone, PartialEq)]
pub struct FontDescription {
    pub family: Arc<[FontFamily]>,
    /// px.
    pub size: f32,
    /// 1 to 1000; `normal` is 400, `bold` 700.
    pub weight: f32,
    pub style: FontStyle,
    /// `font-stretch`, as a percentage of normal: not negative.
    pub stretch: f32,
    pub variant_caps: FontVariantCaps,
    pub variant_ligatures: FontVariantLigatures,
    pub variant_numeric: FontVariantNumeric,
    pub variant_east_asian: FontVariantEastAsian,
    pub variant_alternates: FontVariantAlternates,
    pub variant_position: FontVariantPosition,
    pub variant_emoji: FontVariantEmoji,
    /// Sorted by tag, one per tag (the last written); empty is `normal`.
    pub feature_settings: Arc<[FontFeatureSetting]>,
    /// Sorted by tag, one per tag (the last written); empty is `normal`.
    pub variation_settings: Arc<[FontVariationSetting]>,
    pub kerning: FontKerning,
    /// `font-optical-sizing: auto`.
    pub optical_sizing: bool,
    pub size_adjust: FontSizeAdjust,
    /// `font-language-override`: `None` is `normal`.
    pub language_override: Option<Arc<str>>,
    /// `-webkit-locale`, which `lang` sets: the language text is written in, a
    /// BCP 47 tag as it is given (Blink's `FontDescription::Locale`). `None` is
    /// `auto`: it isn't said.
    pub locale: Option<Arc<str>>,
    /// `font-synthesis-weight`, `-style` and `-small-caps`: whether a bold,
    /// an italic or small caps may be synthesized (`auto`).
    pub synthesis_weight: bool,
    pub synthesis_style: bool,
    pub synthesis_small_caps: bool,
    pub text_rendering: TextRendering,
    /// `-webkit-font-smoothing`.
    pub smoothing: FontSmoothing,
}

/// `ComputedStyle`'s inherited properties most elements leave as their
/// parent's, in an `Arc` it shares (`ComputedStyle::rare_inherited_mut` to
/// set one): inheriting them is one reference count.
#[derive(Debug, Clone, PartialEq)]
pub struct RareInherited {
    pub list_style_type: ListStyleType,
    pub list_style_position: ListStylePosition,
    pub list_style_image: BackgroundImage,
    /// px; `None` is `normal`, which 0 computes to as well (Chrome).
    pub letter_spacing: Option<f32>,
    /// px; `normal` is 0, as Chrome computes it.
    pub word_spacing: f32,
    pub tab_size: TabSize,
    pub text_indent: LengthPercentage,
    pub word_break: WordBreak,
    pub overflow_wrap: OverflowWrap,
    pub direction: Direction,
    /// The decorations drawn on this element's text: its ancestors', then
    /// its own if it has a `text-decoration-line` (Blink's
    /// `AppliedTextDecorations`).
    pub applied_text_decorations: Arc<[AppliedTextDecoration]>,
    /// `text-shadow`, the first on top (no spread, never `inset`); empty
    /// for `none`.
    pub text_shadow: Arc<[BoxShadow]>,
    /// `-webkit-text-fill-color`: what the text is filled with, `color`
    /// unless set.
    pub text_fill_color: StyleColor,
    /// `-webkit-text-stroke-width`: the width in px of the line drawn along
    /// the text's outlines, half of it outside them; 0 draws none.
    pub text_stroke_width: f32,
    pub text_stroke_color: StyleColor,
    /// `None` is `auto`.
    pub text_underline_offset: Option<LengthPercentage>,
    pub text_underline_position: TextUnderlinePosition,
    pub text_decoration_skip_ink: TextDecorationSkipInk,
    pub text_security: TextSecurity,
    pub border_spacing: BorderSpacing,
    pub border_collapse: BorderCollapse,
    pub caption_side: CaptionSide,
    pub empty_cells: EmptyCells,
    pub image_rendering: ImageRendering,
    pub user_select: UserSelect,
    pub user_modify: UserModify,
    pub hyphens: Hyphens,
    pub forced_color_adjust: ForcedColorAdjust,
    pub print_color_adjust: PrintColorAdjust,
    pub color_scheme: ColorScheme,
    pub tap_highlight_color: StyleColor,
    pub text_size_adjust: TextSizeAdjust,
    pub cursor: Cursor,
    pub caret_color: CaretColor,
    /// `None` is `auto`.
    pub scrollbar_color: Option<Arc<ScrollbarColor>>,
    /// Its `::selection`'s style ([`HighlightStyle`]): `None` while no
    /// `::selection` rule matches it or an ancestor.
    pub highlight: Option<Arc<HighlightStyle>>,
}

/// `caret-color`'s computed value: `auto` is `currentcolor` (Chrome's; the
/// spec lets the UA pick one that contrasts), which `getComputedStyle`
/// reads back as the color.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaretColor {
    Auto,
    Color(StyleColor),
}

const _: () = assert!(std::mem::size_of::<CaretColor>() == 16);

impl CaretColor {
    /// The color the caret is drawn in, for an element whose `color` is
    /// `color`.
    pub fn resolve(&self, color: &ComputedColor) -> Color {
        match self {
            Self::Auto => color.to_srgb(),
            Self::Color(style_color) => style_color.resolve_srgb(color),
        }
    }
}

/// An element's `::selection` style (css-pseudo 4's highlight
/// pseudo-elements; Blink's `HighlightData` keeps a whole style): the
/// properties that apply to a highlight, each from the element's own
/// `::selection` rules or else from its parent's highlight style, as all of
/// them inherit there (highlight inheritance), and the initial values at the
/// root. Kept on the element's style and inherited with it
/// (`RareInherited::highlight`), so an element no rule of its own matches
/// shares its parent's.
#[derive(Debug, Clone, PartialEq)]
pub struct HighlightStyle {
    /// `currentcolor` is the originating element's `color`: kept as the
    /// keyword, which is what inherits (Chrome 152).
    pub color: StyleColor,
    pub background_color: StyleColor,
    pub text_decoration_line: TextDecorationLine,
    pub text_decoration_style: TextDecorationStyle,
    pub text_decoration_color: StyleColor,
    pub text_decoration_thickness: TextDecorationThickness,
    pub text_underline_offset: Option<LengthPercentage>,
    pub text_shadow: Arc<[BoxShadow]>,
    pub fill: SvgPaint,
    pub stroke: SvgPaint,
    pub stroke_width: LengthPercentage,
    /// Whether a rule for it here or for an ancestor's declared `color` or
    /// `background-color` (Blink's `HasAuthorHighlightColors`): without,
    /// it is painted in the default colors, both (css-pseudo 4's paired
    /// cascade; Chrome 152: a rule with only a decoration keeps them).
    pub author_colors: bool,
}

impl HighlightStyle {
    /// The highlight style of the root: the initial values, with `color`
    /// the originating element's.
    pub fn initial() -> Self {
        Self {
            color: StyleColor::CurrentColor,
            ..Self::of(&ComputedStyle::initial())
        }
    }

    /// `style`'s values of the highlight's properties, its `color` as
    /// computed.
    pub fn of(style: &ComputedStyle) -> Self {
        Self {
            color: StyleColor::from_computed(&style.color),
            background_color: style.background_color.clone(),
            text_decoration_line: style.text_decoration_line,
            text_decoration_style: style.rare.text_decoration_style,
            text_decoration_color: style.rare.text_decoration_color.clone(),
            text_decoration_thickness: style.rare.text_decoration_thickness.clone(),
            text_underline_offset: style.rare_inherited.text_underline_offset.clone(),
            text_shadow: style.rare_inherited.text_shadow.clone(),
            fill: style.svg.fill.clone(),
            stroke: style.svg.stroke.clone(),
            stroke_width: style.svg.stroke_width.clone(),
            author_colors: false,
        }
    }

    /// `style`, the originating element's, with this highlight's values:
    /// what `getComputedStyle(element, '::selection')` reads (Chrome's other
    /// `currentcolor`s are this `color`, as they are here).
    pub fn apply_to(&self, style: &mut ComputedStyle) {
        match &self.color {
            StyleColor::CurrentColor => {}
            StyleColor::Rgba(color) => style.color = ComputedColor::Rgba(*color),
            StyleColor::Extended(ext) => {
                style.color = ComputedColor::from_css(ext.resolve_css(&style.color));
            }
        }
        style.background_color = self.background_color.clone();
        style.text_decoration_line = self.text_decoration_line;
        let rare = style.rare_mut();
        rare.text_decoration_style = self.text_decoration_style;
        rare.text_decoration_color = self.text_decoration_color.clone();
        rare.text_decoration_thickness = self.text_decoration_thickness.clone();
        let rare_inherited = style.rare_inherited_mut();
        rare_inherited.text_underline_offset = self.text_underline_offset.clone();
        rare_inherited.text_shadow = self.text_shadow.clone();
        let svg = style.svg_mut();
        svg.fill = self.fill.clone();
        svg.stroke = self.stroke.clone();
        svg.stroke_width = self.stroke_width.clone();
    }
}

/// `ComputedStyle`'s background layers' lists, in an `Arc` it shares
/// (`ComputedStyle::backgrounds_mut` to set one).
#[derive(Debug, Clone, PartialEq)]
pub struct Backgrounds {
    /// The background longhands' lists, each as declared (at least one
    /// item): there are as many layers as images, the other lists
    /// repeated or cut to match ([`Self::background_layers`]).
    pub background_image: Arc<[BackgroundImage]>,
    pub background_position_x: Arc<[PositionComponent]>,
    pub background_position_y: Arc<[PositionComponent]>,
    pub background_size: Arc<[BackgroundSize]>,
    pub background_repeat: Arc<[(BackgroundRepeat, BackgroundRepeat)]>,
    pub background_attachment: Arc<[BackgroundAttachment]>,
    pub background_clip: Arc<[BackgroundClip]>,
    pub background_origin: Arc<[BackgroundBox]>,
    pub background_blend_mode: Arc<[BlendMode]>,
}

/// Packed environment-dependent length unit flags on [`ComputedStyle`]
/// (Blink's `HasViewportUnits` / `HasGlyphRelativeUnits` / `HasRootFontRelativeUnits`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UnitFlags(u8);

impl UnitFlags {
    pub const NONE: Self = Self(0);
    /// Viewport-relative units (`vw`, `vh`, `vmin`, `vmax`, `s`/`l`/`d` variants).
    pub const VIEWPORT: Self = Self(1 << 0);
    /// Element font-metric units (`ex`, `cap`, `ch`, `ic`, or `lh` under
    /// `line-height: normal`).
    pub const FONT_METRIC: Self = Self(1 << 1);
    /// Root font-metric units (`rex`, `rcap`, `rch`, `ric`, `rlh`).
    pub const ROOT_FONT_METRIC: Self = Self(1 << 2);
    /// Query container relative length units (`cqw`, `cqh`, `cqi`, `cqb`,
    /// `cqmin`, `cqmax`).
    pub const CONTAINER_UNITS: Self = Self(1 << 3);

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub const fn has_viewport(self) -> bool {
        self.0 & Self::VIEWPORT.0 != 0
    }

    #[inline]
    pub const fn has_font_metric(self) -> bool {
        self.0 & Self::FONT_METRIC.0 != 0
    }

    #[inline]
    pub const fn has_root_font_metric(self) -> bool {
        self.0 & Self::ROOT_FONT_METRIC.0 != 0
    }

    #[inline]
    pub const fn has_container_units(self) -> bool {
        self.0 & Self::CONTAINER_UNITS.0 != 0
    }
}

/// The computed style of one element: highest-frequency core scalars inline,
/// bulk and rare property groups behind `Arc` (Blink's `ComputedStyleBase`
/// layout).
#[derive(Debug, Clone)]
pub struct ComputedStyle {
    // Inline non-inherited core.
    pub display: Display,
    /// `display` before blockification (Blink's `OriginalDisplay`): an
    /// out-of-flow box's static position is where it would have been as
    /// the inline-level or block-level box it was.
    pub original_display: Display,
    pub position: Position,
    /// `none` for an out-of-flow box (CSS 2 § 9.7).
    pub float: Float,
    pub clear: Clear,
    pub background_color: StyleColor,
    pub text_decoration_line: TextDecorationLine,
    /// 0 to 1.
    pub opacity: f32,
    /// Neither is `visible` unless both are: `visible` next to one that
    /// isn't computes to `auto` (css-overflow).
    pub overflow_x: Overflow,
    pub overflow_y: Overflow,
    pub table_layout: TableLayout,
    /// Not inherited.
    pub text_overflow: TextOverflow,
    /// Not inherited.
    pub appearance: Appearance,
    /// What `appearance` is used as (style's adjustment sets it).
    pub effective_appearance: EffectiveAppearance,
    /// Not in a group: the UA stylesheet sets it on most block elements
    /// (`isolate`), which would copy the group for each.
    pub unicode_bidi: UnicodeBidi,
    /// Environment-dependent length units used while computing this style
    /// (viewport units, element font-metric units, root font-metric units).
    /// Not inherited: a child takes the parent's computed px and is styled
    /// again with it when invalidated.
    pub unit_flags: UnitFlags,
    /// A property that doesn't inherit took its parent's value (`inherit`;
    /// Blink's `HasExplicitInheritance`): the element is styled again when
    /// its parent's non-inherited values change, not only its inherited
    /// ones. Not inherited.
    pub explicit_inheritance: bool,

    // Inline inherited core.
    pub color: ComputedColor,
    pub line_height: LineHeight,
    pub text_align: TextAlign,
    pub white_space_collapse: WhiteSpaceCollapse,
    pub text_wrap_mode: TextWrapMode,
    pub text_transform: TextTransform,
    pub visibility: Visibility,
    pub pointer_events: PointerEvents,
    /// The element, or one around it in the flat tree, has a blocking
    /// `wheel` listener (one that isn't passive; the root element counts its
    /// document's and window's, an element at the top of a shadow tree its
    /// shadow root's): a wheel over its boxes waits for the main thread, as
    /// a listener there may cancel its scrolling. Not a CSS property:
    /// inherited as one, so a listener coming or going styles its element
    /// again and what is below it follows. Blink keeps it on the
    /// `LayoutObject` (`InsideBlockingWheelEventHandler`), which pre-paint
    /// updates down the layout tree; machopo's pre-paint walks fragments by
    /// their containing block.
    pub inside_blocking_wheel_event_handler: bool,
    /// Whether this element is inert (HTML's `inert` attribute on an inclusive
    /// flat-tree HTML ancestor, or blocked by an active modal `<dialog>`; the
    /// topmost modal `<dialog>` itself escapes ancestor inertness unless it
    /// carries `inert` itself). Not a CSS property: inherited as one so hit
    /// testing and `Painter::push_hit` can skip inert boxes without altering
    /// `getComputedStyle(el).pointerEvents` (Blink's `ComputedStyle::IsInert`).
    pub is_inert: bool,
    /// Custom properties, with `var()` substituted; they all inherit.
    pub variables: StyleVariables,

    // Inherited `Arc` groups.
    /// The font properties: shared with the parent until one is set
    /// (Blink's `FontDescription`).
    pub font: Arc<FontDescription>,
    /// The inherited properties most elements leave as their parent's:
    /// shared with it until one is set (Blink's `StyleRareInheritedData`).
    pub rare_inherited: Arc<RareInherited>,
    /// Inherited SVG painting properties, shared with the parent until set.
    pub svg: Arc<SvgInherited>,

    // Non-inherited `Arc` groups.
    /// Box sizing, dimensions, `vertical-align`, and `z-index`.
    pub box_data: Arc<BoxData>,
    /// `margin`, `padding`, and `inset`.
    pub surround: Arc<SurroundData>,
    /// `border-width`, `border-style`, and `border-color`.
    pub border: Arc<BorderData>,
    /// Flex and grid alignment/gap properties.
    pub flex: Arc<FlexData>,
    /// `transform`, `transform-origin`, `transform-box`, and `box-shadow`.
    pub effects: Arc<EffectsData>,
    /// The `transition-*` longhands.
    pub transitions: Arc<Transitions>,
    /// The background layers' lists (`background-color` apart): shared
    /// until one is set (Blink's `StyleBackgroundData`).
    pub backgrounds: Arc<Backgrounds>,
    /// Non-inherited SVG stop and shape geometry properties, shared with
    /// `INITIAL` until set.
    pub svg_non_inherited: Arc<SvgNonInherited>,
    /// The non-inherited properties most elements leave initial (grid,
    /// animations, `border-radius`, `outline`, counters, `content`): one
    /// shared copy until one is set (Blink's `StyleRareNonInheritedData`).
    pub rare: Arc<RareNonInherited>,
}

impl PartialEq for ComputedStyle {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            display,
            original_display,
            position,
            float,
            clear,
            background_color,
            text_decoration_line,
            opacity,
            overflow_x,
            overflow_y,
            table_layout,
            text_overflow,
            appearance,
            effective_appearance,
            unicode_bidi,
            unit_flags,
            explicit_inheritance,
            color,
            line_height,
            text_align,
            white_space_collapse,
            text_wrap_mode,
            text_transform,
            visibility,
            pointer_events,
            inside_blocking_wheel_event_handler,
            is_inert,
            variables,
            font,
            rare_inherited,
            svg,
            box_data,
            surround,
            border,
            flex,
            effects,
            transitions,
            backgrounds,
            svg_non_inherited,
            rare,
        } = self;
        *display == other.display
            && *original_display == other.original_display
            && *position == other.position
            && *float == other.float
            && *clear == other.clear
            && *background_color == other.background_color
            && *text_decoration_line == other.text_decoration_line
            && *opacity == other.opacity
            && *overflow_x == other.overflow_x
            && *overflow_y == other.overflow_y
            && *table_layout == other.table_layout
            && *text_overflow == other.text_overflow
            && *appearance == other.appearance
            && *effective_appearance == other.effective_appearance
            && *unicode_bidi == other.unicode_bidi
            && *unit_flags == other.unit_flags
            && *explicit_inheritance == other.explicit_inheritance
            && *color == other.color
            && *line_height == other.line_height
            && *text_align == other.text_align
            && *white_space_collapse == other.white_space_collapse
            && *text_wrap_mode == other.text_wrap_mode
            && *text_transform == other.text_transform
            && *visibility == other.visibility
            && *pointer_events == other.pointer_events
            && *inside_blocking_wheel_event_handler == other.inside_blocking_wheel_event_handler
            && *is_inert == other.is_inert
            && *variables == other.variables
            && arc_eq(font, &other.font)
            && arc_eq(rare_inherited, &other.rare_inherited)
            && arc_eq(svg, &other.svg)
            && arc_eq(box_data, &other.box_data)
            && arc_eq(surround, &other.surround)
            && arc_eq(border, &other.border)
            && arc_eq(flex, &other.flex)
            && arc_eq(effects, &other.effects)
            && arc_eq(transitions, &other.transitions)
            && arc_eq(backgrounds, &other.backgrounds)
            && arc_eq(svg_non_inherited, &other.svg_non_inherited)
            && arc_eq(rare, &other.rare)
    }
}

thread_local! {
    /// Every property at its initial value, made once for each renderer
    /// thread: its lists are shared (Blink's `ComputedStyle::
    /// GetInitialStyleSingleton`, one in each renderer process).
    static INITIAL: ComputedStyle = ComputedStyle::make_initial();
    /// Border group with initial `medium` (3 px) width and `none` style,
    /// shared as the starting point of `cascade_start` so elements without
    /// border declarations never heap-allocate `BorderData`.
    static CASCADE_START_BORDER: Arc<BorderData> = Arc::new(BorderData::cascade_start());
}

/// Fast copy-on-write for non-inherited `Arc` style groups: when `arc` is still
/// the thread-local initial singleton, builds `initial()` directly so LLVM
/// emits a branchless constant store instead of cloning every `LengthPercentage`
/// / `StyleColor` variant in `T::clone`.
#[inline]
fn make_mut_initial<T: Clone>(
    arc: &mut Arc<T>,
    is_initial: impl FnOnce(&Arc<T>) -> bool,
    initial: impl FnOnce() -> T,
) -> &mut T {
    if Arc::strong_count(arc) > 1 && is_initial(arc) {
        *arc = Arc::new(initial());
    }
    Arc::make_mut(arc)
}

impl ComputedStyle {
    /// Every property at its initial value.
    pub fn initial() -> Self {
        INITIAL.with(Self::clone)
    }

    fn make_initial() -> Self {
        Self {
            display: Display::Inline,
            original_display: Display::Inline,
            position: Position::Static,
            float: Float::None,
            clear: Clear::None,
            background_color: StyleColor::Rgba(Color::TRANSPARENT),
            text_decoration_line: TextDecorationLine::NONE,
            opacity: 1.0,
            overflow_x: Overflow::Visible,
            overflow_y: Overflow::Visible,
            table_layout: TableLayout::Auto,
            text_overflow: TextOverflow::Clip,
            appearance: Appearance::None,
            effective_appearance: EffectiveAppearance::None,
            unicode_bidi: UnicodeBidi::Normal,
            unit_flags: UnitFlags::NONE,
            explicit_inheritance: false,

            // `CanvasText`.
            color: ComputedColor::BLACK,
            line_height: LineHeight::Normal,
            text_align: TextAlign::Start,
            white_space_collapse: WhiteSpaceCollapse::Collapse,
            text_wrap_mode: TextWrapMode::Wrap,
            text_transform: TextTransform::None,
            visibility: Visibility::Visible,
            pointer_events: PointerEvents::Auto,
            inside_blocking_wheel_event_handler: false,
            is_inert: false,
            variables: StyleVariables::new(),

            font: Arc::new(FontDescription {
                // The standard font, as in Chromium.
                family: Arc::new([FontFamily::Generic(GenericFamily::Serif)]),
                size: 16.0,
                weight: 400.0,
                style: FontStyle::Normal,
                stretch: 100.0,
                variant_caps: FontVariantCaps::Normal,
                variant_ligatures: FontVariantLigatures::default(),
                variant_numeric: FontVariantNumeric::default(),
                variant_east_asian: FontVariantEastAsian::default(),
                variant_alternates: FontVariantAlternates::default(),
                variant_position: FontVariantPosition::Normal,
                variant_emoji: FontVariantEmoji::Normal,
                feature_settings: Arc::new([]),
                variation_settings: Arc::new([]),
                kerning: FontKerning::Auto,
                optical_sizing: true,
                size_adjust: FontSizeAdjust::None,
                language_override: None,
                locale: None,
                synthesis_weight: true,
                synthesis_style: true,
                synthesis_small_caps: true,
                text_rendering: TextRendering::Auto,
                smoothing: FontSmoothing::Auto,
            }),
            rare_inherited: Arc::new(RareInherited {
                list_style_type: ListStyleType::Disc,
                list_style_position: ListStylePosition::Outside,
                list_style_image: BackgroundImage::None,
                letter_spacing: None,
                word_spacing: 0.0,
                tab_size: TabSize::Spaces(8.0),
                text_indent: LengthPercentage::Px(0.0),
                word_break: WordBreak::Normal,
                direction: Direction::Ltr,
                overflow_wrap: OverflowWrap::Normal,
                applied_text_decorations: Arc::new([]),
                text_shadow: Arc::new([]),
                text_fill_color: StyleColor::CurrentColor,
                text_stroke_width: 0.0,
                text_stroke_color: StyleColor::CurrentColor,
                text_underline_offset: None,
                text_underline_position: TextUnderlinePosition {
                    from_font: false,
                    under: false,
                    left: false,
                    right: false,
                },
                text_decoration_skip_ink: TextDecorationSkipInk::Auto,
                text_security: TextSecurity::None,
                border_spacing: BorderSpacing::ZERO,
                border_collapse: BorderCollapse::Separate,
                caption_side: CaptionSide::Top,
                empty_cells: EmptyCells::Show,
                image_rendering: ImageRendering::Auto,
                user_select: UserSelect::Auto,
                user_modify: UserModify::ReadOnly,
                hyphens: Hyphens::Manual,
                forced_color_adjust: ForcedColorAdjust::Auto,
                print_color_adjust: PrintColorAdjust::Economy,
                color_scheme: ColorScheme::Normal,
                // Chrome's `LayoutTheme::TapHighlightColor`.
                tap_highlight_color: StyleColor::Rgba(Color::rgba(0, 0, 0, 46)),
                text_size_adjust: TextSizeAdjust::Auto,
                cursor: Cursor::initial(),
                caret_color: CaretColor::Auto,
                scrollbar_color: None,
                highlight: None,
            }),
            svg: Arc::new(SvgInherited::initial()),

            box_data: Arc::new(BoxData::initial()),
            surround: Arc::new(SurroundData::initial()),
            border: Arc::new(BorderData::initial()),
            flex: Arc::new(FlexData::initial()),
            effects: Arc::new(EffectsData::initial()),
            transitions: Arc::new(Transitions::initial()),
            backgrounds: Arc::new(Backgrounds {
                background_image: Arc::new([BackgroundImage::None]),
                background_position_x: Arc::new([PositionComponent::START]),
                background_position_y: Arc::new([PositionComponent::START]),
                background_size: Arc::new([BackgroundSize::AUTO]),
                background_repeat: Arc::new([(BackgroundRepeat::Repeat, BackgroundRepeat::Repeat)]),
                background_attachment: Arc::new([BackgroundAttachment::Scroll]),
                background_clip: Arc::new([BackgroundClip::Box(BackgroundBox::BorderBox)]),
                background_origin: Arc::new([BackgroundBox::PaddingBox]),
                background_blend_mode: Arc::new([BlendMode::Normal]),
            }),
            svg_non_inherited: Arc::new(SvgNonInherited::initial()),
            rare: Arc::new(RareNonInherited {
                animations: Animations::initial(),
                grid_template_columns: TrackList::none(),
                grid_template_rows: TrackList::none(),
                grid_template_areas: None,
                grid_auto_columns: Arc::new([TrackSize::Breadth(TrackBreadth::Auto)]),
                grid_auto_rows: Arc::new([TrackSize::Breadth(TrackBreadth::Auto)]),
                grid_auto_flow: GridAutoFlow::Row,
                grid_row_start: GridLine::Auto,
                grid_row_end: GridLine::Auto,
                grid_column_start: GridLine::Auto,
                grid_column_end: GridLine::Auto,
                border_radius: Corners::all_cloned(CornerRadius::ZERO),
                counter_reset: Arc::new([]),
                counter_increment: Arc::new([]),
                counter_set: Arc::new([]),
                content: Content::Normal,
                object_fit: ObjectFit::Fill,
                object_position: Position2D::CENTER,
                aspect_ratio: AspectRatio::Auto,
                contain_intrinsic_width: ContainIntrinsicSize::None,
                contain_intrinsic_height: ContainIntrinsicSize::None,
                box_orient: BoxOrient::Horizontal,
                box_direction: BoxDirection::Normal,
                box_pack: BoxPack::Start,
                box_align: BoxAlign::Stretch,
                box_flex: 0.0,
                box_ordinal_group: 1,
                line_clamp: None,
                contain: Contain::NONE,
                content_visibility: ContentVisibility::Visible,
                container_type: ContainerType::Normal,
                container_name: ContainerName::None,
                clip: None,
                clip_path: ClipPath::None,
                text_decoration_style: TextDecorationStyle::Solid,
                text_decoration_color: StyleColor::CurrentColor,
                text_decoration_thickness: TextDecorationThickness::Auto,
                non_inherited_variables: StyleVariables::new(),
                highlight_variables: None,
                filter: Arc::new([]),
                backdrop_filter: Arc::new([]),
                isolation: Isolation::Auto,
                mix_blend_mode: BlendMode::Normal,
                specified_display_webkit_box: false,
                resize: Resize::None,
                scroll_behavior: ScrollBehavior::Auto,
                overflow_anchor: OverflowAnchor::Auto,
                overflow_clip_margin: OverflowClipMargin::initial(),
                overscroll_behavior_x: OverscrollBehavior::Auto,
                overscroll_behavior_y: OverscrollBehavior::Auto,
                scroll_insets: Arc::new(ScrollInsets::initial()),
                scrollbar_width: ScrollbarWidth::Auto,
                scrollbar_gutter: ScrollbarGutter::Auto,
                webkit_scrollbars: None,
                webkit_scrollbar_units: UnitFlags::NONE,
                border_image: BorderImage::initial(),
                masks: Arc::new(Masks::initial()),
                outline_width: 3.0,
                outline_style: OutlineStyle::Line(BorderStyle::None),
                outline_color: StyleColor::CurrentColor,
                outline_offset: 0.0,
                perspective: None,
                perspective_origin: Position2D::CENTER,
                will_change: None,
                touch_action: TouchAction::Auto,
            }),
        }
    }

    /// The inherited properties of `parent`, everything else initial.
    pub fn inherit(parent: &Self) -> Self {
        INITIAL.with(|initial| Self::inherit_with_border(parent, initial, initial.border.clone()))
    }

    /// Like [`Self::inherit`], but starts `border` at the cascade-start
    /// singleton (`width: 3px`, `style: none`) without cloning and dropping
    /// the initial border `Arc`.
    pub fn inherit_for_cascade(parent: &Self) -> Self {
        INITIAL.with(|initial| {
            Self::inherit_with_border(parent, initial, BorderData::cascade_start_arc())
        })
    }

    /// Constructs a partial-hit style combining `parent`'s inherited fields
    /// with `source`'s non-inherited fields directly (avoiding cloning and
    /// immediately dropping `INITIAL`'s 9 non-inherited `Arc` groups; Blink's
    /// `ComputedStyleBuilder::CopyNonInheritedFromCached`).
    ///
    /// `unit_flags` starts at `non_inherited_unit_flags`; callers running
    /// inherited declarations OR any inherited unit usage onto it.
    #[allow(clippy::clone_on_copy)]
    pub fn from_inherited_and_non_inherited(
        parent: &Self,
        source: &Self,
        non_inherited_unit_flags: UnitFlags,
    ) -> Self {
        let Self {
            // Non-inherited inline core (copied from `source`).
            display,
            original_display,
            position,
            float,
            clear,
            background_color,
            text_decoration_line,
            opacity,
            overflow_x,
            overflow_y,
            table_layout,
            text_overflow,
            appearance,
            effective_appearance,
            unicode_bidi,
            unit_flags: _,
            explicit_inheritance,
            // Non-inherited `Arc` groups (shared from `source`).
            box_data,
            surround,
            border,
            flex,
            effects,
            transitions,
            backgrounds,
            svg_non_inherited,
            rare,
            // Inherited fields (taken from `parent` below).
            color: _,
            line_height: _,
            text_align: _,
            white_space_collapse: _,
            text_wrap_mode: _,
            text_transform: _,
            visibility: _,
            pointer_events: _,
            inside_blocking_wheel_event_handler: _,
            is_inert: _,
            variables: _,
            font: _,
            rare_inherited: _,
            svg: _,
        } = source;
        macro_rules! from_parent {
            ($($field:ident),*) => {
                Self {
                    display: *display,
                    original_display: *original_display,
                    position: *position,
                    float: *float,
                    clear: *clear,
                    background_color: background_color.clone(),
                    text_decoration_line: *text_decoration_line,
                    opacity: *opacity,
                    overflow_x: *overflow_x,
                    overflow_y: *overflow_y,
                    table_layout: *table_layout,
                    text_overflow: *text_overflow,
                    appearance: *appearance,
                    effective_appearance: *effective_appearance,
                    unicode_bidi: *unicode_bidi,
                    unit_flags: non_inherited_unit_flags,
                    explicit_inheritance: *explicit_inheritance,
                    $($field: parent.$field.clone(),)*
                    font: parent.font.clone(),
                    rare_inherited: parent.rare_inherited.clone(),
                    svg: parent.svg.clone(),
                    box_data: box_data.clone(),
                    surround: surround.clone(),
                    border: border.clone(),
                    flex: flex.clone(),
                    effects: effects.clone(),
                    transitions: transitions.clone(),
                    backgrounds: backgrounds.clone(),
                    svg_non_inherited: svg_non_inherited.clone(),
                    rare: rare.clone(),
                }
            };
        }
        inherited!(from_parent)
    }

    /// Shared empty `applied_text_decorations` slice from `INITIAL`, so
    /// stopping text-decoration propagation avoids allocating a fresh `Arc<[]>`.
    pub fn empty_applied_text_decorations() -> Arc<[AppliedTextDecoration]> {
        INITIAL.with(|initial| initial.rare_inherited.applied_text_decorations.clone())
    }

    #[inline]
    pub const fn has_viewport_units(&self) -> bool {
        self.unit_flags.has_viewport()
    }

    #[inline]
    pub const fn has_font_metric_units(&self) -> bool {
        self.unit_flags.has_font_metric()
    }

    #[inline]
    pub const fn has_root_font_metric_units(&self) -> bool {
        self.unit_flags.has_root_font_metric()
    }

    #[allow(clippy::clone_on_copy)]
    fn inherit_with_border(parent: &Self, initial: &Self, border: Arc<BorderData>) -> Self {
        macro_rules! from_parent {
            ($($field:ident),*) => {
                Self {
                    display: initial.display,
                    original_display: initial.original_display,
                    position: initial.position,
                    float: initial.float,
                    clear: initial.clear,
                    background_color: initial.background_color.clone(),
                    text_decoration_line: initial.text_decoration_line,
                    opacity: initial.opacity,
                    overflow_x: initial.overflow_x,
                    overflow_y: initial.overflow_y,
                    table_layout: initial.table_layout,
                    text_overflow: initial.text_overflow,
                    appearance: initial.appearance,
                    effective_appearance: initial.effective_appearance,
                    unicode_bidi: initial.unicode_bidi,
                    unit_flags: initial.unit_flags,
                    explicit_inheritance: initial.explicit_inheritance,
                    $($field: parent.$field.clone(),)*
                    font: parent.font.clone(),
                    rare_inherited: parent.rare_inherited.clone(),
                    svg: parent.svg.clone(),
                    box_data: initial.box_data.clone(),
                    surround: initial.surround.clone(),
                    border,
                    flex: initial.flex.clone(),
                    effects: initial.effects.clone(),
                    transitions: initial.transitions.clone(),
                    backgrounds: initial.backgrounds.clone(),
                    svg_non_inherited: initial.svg_non_inherited.clone(),
                    rare: initial.rare.clone(),
                }
            };
        }
        inherited!(from_parent)
    }

    /// Box sizing, dimensions, `vertical-align`, and `z-index`, to set one.
    pub fn box_data_mut(&mut self) -> &mut BoxData {
        make_mut_initial(
            &mut self.box_data,
            |arc| INITIAL.with(|i| Arc::ptr_eq(arc, &i.box_data)),
            BoxData::initial,
        )
    }

    /// `margin`, `padding`, and `inset`, to set one.
    pub fn surround_mut(&mut self) -> &mut SurroundData {
        make_mut_initial(
            &mut self.surround,
            |arc| INITIAL.with(|i| Arc::ptr_eq(arc, &i.surround)),
            SurroundData::initial,
        )
    }

    /// `border-width`, `border-style`, and `border-color`, to set one.
    pub fn border_mut(&mut self) -> &mut BorderData {
        make_mut_initial(
            &mut self.border,
            BorderData::is_cascade_start,
            BorderData::cascade_start,
        )
    }

    /// Flex and grid alignment/gap properties, to set one.
    pub fn flex_mut(&mut self) -> &mut FlexData {
        make_mut_initial(
            &mut self.flex,
            |arc| INITIAL.with(|i| Arc::ptr_eq(arc, &i.flex)),
            FlexData::initial,
        )
    }

    /// `transform`, `transform-origin`, `transform-box`, and `box-shadow`, to
    /// set one.
    pub fn effects_mut(&mut self) -> &mut EffectsData {
        make_mut_initial(
            &mut self.effects,
            |arc| INITIAL.with(|i| Arc::ptr_eq(arc, &i.effects)),
            EffectsData::initial,
        )
    }

    /// The `transition-*` longhands, to set one.
    pub fn transitions_mut(&mut self) -> &mut Transitions {
        Arc::make_mut(&mut self.transitions)
    }

    /// The rare non-inherited properties, to set one: this style's own
    /// copy of them (copied if shared).
    pub fn rare_mut(&mut self) -> &mut RareNonInherited {
        if Arc::strong_count(&self.rare) > 1 {
            let cloned_initial = INITIAL.with(|i| {
                Arc::ptr_eq(&self.rare, &i.rare).then(|| {
                    let r = &*i.rare;
                    RareNonInherited {
                        animations: r.animations.clone(),
                        grid_template_columns: TrackList::none(),
                        grid_template_rows: TrackList::none(),
                        grid_template_areas: None,
                        grid_auto_columns: Arc::clone(&r.grid_auto_columns),
                        grid_auto_rows: Arc::clone(&r.grid_auto_rows),
                        grid_auto_flow: GridAutoFlow::Row,
                        grid_row_start: GridLine::Auto,
                        grid_row_end: GridLine::Auto,
                        grid_column_start: GridLine::Auto,
                        grid_column_end: GridLine::Auto,
                        border_radius: Corners::all_cloned(CornerRadius::ZERO),
                        counter_reset: Arc::clone(&r.counter_reset),
                        counter_increment: Arc::clone(&r.counter_increment),
                        counter_set: Arc::clone(&r.counter_set),
                        content: Content::Normal,
                        object_fit: ObjectFit::Fill,
                        object_position: Position2D::CENTER,
                        aspect_ratio: AspectRatio::Auto,
                        contain_intrinsic_width: ContainIntrinsicSize::None,
                        contain_intrinsic_height: ContainIntrinsicSize::None,
                        box_orient: BoxOrient::Horizontal,
                        box_direction: BoxDirection::Normal,
                        box_pack: BoxPack::Start,
                        box_align: BoxAlign::Stretch,
                        box_flex: 0.0,
                        box_ordinal_group: 1,
                        line_clamp: None,
                        contain: Contain::NONE,
                        content_visibility: ContentVisibility::Visible,
                        container_type: ContainerType::Normal,
                        container_name: ContainerName::None,
                        clip: None,
                        clip_path: ClipPath::None,
                        text_decoration_style: TextDecorationStyle::Solid,
                        text_decoration_color: StyleColor::CurrentColor,
                        text_decoration_thickness: TextDecorationThickness::Auto,
                        non_inherited_variables: StyleVariables::new(),
                        highlight_variables: None,
                        filter: Arc::clone(&r.filter),
                        backdrop_filter: Arc::clone(&r.backdrop_filter),
                        isolation: Isolation::Auto,
                        mix_blend_mode: BlendMode::Normal,
                        specified_display_webkit_box: false,
                        resize: Resize::None,
                        scroll_behavior: ScrollBehavior::Auto,
                        overflow_anchor: OverflowAnchor::Auto,
                        overflow_clip_margin: OverflowClipMargin::initial(),
                        overscroll_behavior_x: OverscrollBehavior::Auto,
                        overscroll_behavior_y: OverscrollBehavior::Auto,
                        scroll_insets: Arc::clone(&r.scroll_insets),
                        scrollbar_width: ScrollbarWidth::Auto,
                        scrollbar_gutter: ScrollbarGutter::Auto,
                        webkit_scrollbars: None,
                        webkit_scrollbar_units: UnitFlags::NONE,
                        border_image: BorderImage::initial(),
                        masks: Arc::clone(&r.masks),
                        outline_width: 3.0,
                        outline_style: OutlineStyle::Line(BorderStyle::None),
                        outline_color: StyleColor::CurrentColor,
                        outline_offset: 0.0,
                        perspective: None,
                        perspective_origin: Position2D::CENTER,
                        will_change: None,
                        touch_action: TouchAction::Auto,
                    }
                })
            });
            if let Some(fresh) = cloned_initial {
                self.rare = Arc::new(fresh);
            }
        }
        Arc::make_mut(&mut self.rare)
    }

    /// The font properties, to set one: this style's own copy of them
    /// (copied if shared).
    pub fn font_mut(&mut self) -> &mut FontDescription {
        Arc::make_mut(&mut self.font)
    }

    /// The rare inherited properties, to set one: this style's own copy of
    /// them (copied if shared).
    pub fn rare_inherited_mut(&mut self) -> &mut RareInherited {
        Arc::make_mut(&mut self.rare_inherited)
    }

    /// The background layers' lists, to set one: this style's own copy.
    pub fn backgrounds_mut(&mut self) -> &mut Backgrounds {
        Arc::make_mut(&mut self.backgrounds)
    }

    /// The inherited SVG properties, to set one: this style's own copy.
    pub fn svg_mut(&mut self) -> &mut SvgInherited {
        Arc::make_mut(&mut self.svg)
    }

    /// The non-inherited SVG properties (gradient stops and shape geometry),
    /// to set one: this style's own copy.
    pub fn svg_non_inherited_mut(&mut self) -> &mut SvgNonInherited {
        make_mut_initial(
            &mut self.svg_non_inherited,
            |arc| INITIAL.with(|i| Arc::ptr_eq(arc, &i.svg_non_inherited)),
            SvgNonInherited::initial,
        )
    }

    /// Whether the inherited properties are the same in both: if they are,
    /// a child styled with either as its parent comes out the same, but for
    /// what it takes of the rest (`display`, for blockification, and what
    /// an explicit `inherit` takes: `explicit_inheritance`). Blink's
    /// `ComputedStyle::ComputeDifference` short of `kInherited`.
    pub fn same_inherited(&self, other: &Self) -> bool {
        macro_rules! same {
            ($($field:ident),*) => { true $(&& self.$field == other.$field)* };
        }
        inherited!(same)
            && arc_eq(&self.font, &other.font)
            && arc_eq(&self.rare_inherited, &other.rare_inherited)
            && arc_eq(&self.svg, &other.svg)
    }

    /// Feeds a compact summary of core scalar inherited properties into
    /// `hasher` so caches keyed on a parent's inherited state separate
    /// parents with different colors, font metrics, line-height, alignment,
    /// visibility or direction without depending on `Arc` pointer identity.
    /// Invariant: `a.same_inherited(b)` implies identical bytes are written.
    #[inline]
    pub fn hash_inherited_summary(&self, hasher: &mut impl std::hash::Hasher) {
        #[inline]
        fn f32_bits(value: f32) -> u32 {
            // Normalize `-0.0` to `+0.0` so `==` implies identical bits.
            if value == 0.0 { 0 } else { value.to_bits() }
        }
        let srgb = self.color.to_srgb();
        let color = u32::from_ne_bytes([srgb.r, srgb.g, srgb.b, srgb.a]);
        if let ComputedColor::Extended(ext) = &self.color {
            std::hash::Hash::hash(&ext.color, hasher);
        }
        let font_size = f32_bits(self.font.size);
        let font_weight = f32_bits(self.font.weight);
        let (lh_tag, lh_val) = match self.line_height {
            LineHeight::Normal => (0u64, 0u32),
            LineHeight::Number(value) => (1u64, f32_bits(value)),
            LineHeight::Px(value) => (2u64, f32_bits(value)),
        };
        let word1 = u64::from(color) | u64::from(font_size).wrapping_shl(32);
        let word2 = u64::from(font_weight) | u64::from(lh_val).wrapping_shl(32);
        let word3 = lh_tag
            | u64::from(self.font.style as u8).wrapping_shl(4)
            | u64::from(self.text_align as u8).wrapping_shl(8)
            | u64::from(self.white_space_collapse as u8).wrapping_shl(12)
            | u64::from(self.text_wrap_mode as u8).wrapping_shl(16)
            | u64::from(self.text_transform as u8).wrapping_shl(20)
            | u64::from(self.visibility as u8).wrapping_shl(24)
            | u64::from(self.pointer_events as u8).wrapping_shl(28)
            | u64::from(self.rare_inherited.direction as u8).wrapping_shl(32)
            | u64::from(self.inside_blocking_wheel_event_handler).wrapping_shl(36)
            | u64::from(self.used_color_scheme() as u8).wrapping_shl(37)
            | u64::from(self.is_inert).wrapping_shl(39);
        hasher.write_u64(word1);
        hasher.write_u64(word2);
        hasher.write_u64(word3);
    }

    /// The style of an anonymous block box inside a box with style
    /// `parent`. It keeps `text-indent`: whether its first line is its
    /// element's first formatted line, which is indented, is layout's to
    /// say (Blink's `LayoutBlockFlow::CanContainFirstFormattedLine`).
    pub fn anonymous_block(parent: &Self) -> Self {
        Self {
            display: Display::Block,
            ..Self::inherit(parent)
        }
    }

    /// Its writing mode and direction: its `direction`, in horizontal
    /// writing (there is no `writing-mode`). What layout lays it out by,
    /// and its flow-relative properties (`margin-inline-start` and the
    /// like) map by; the one place either asks.
    pub fn writing_direction(&self) -> WritingDirectionMode {
        WritingDirectionMode::new(WritingMode::HorizontalTb, self.rare_inherited.direction)
    }

    /// Resolved color scheme (`Light` or `Dark`) from the inherited
    /// `color-scheme` property, with preferred color scheme fixed to `Light`.
    #[inline]
    pub fn used_color_scheme(&self) -> UsedColorScheme {
        self.rare_inherited.color_scheme.used()
    }

    /// Non-inherited registered custom properties (`inherits: false`).
    #[inline]
    pub fn non_inherited_variables(&self) -> &StyleVariables {
        &self.rare.non_inherited_variables
    }

    /// Looks up a custom property's stored [`VariableValue`] across both
    /// non-inherited and inherited maps (the two maps are disjoint for a given
    /// registry).
    #[inline]
    pub fn get_custom_property_value(&self, name: &str) -> Option<&VariableValue> {
        if !self.rare.non_inherited_variables.is_empty()
            && let Some(value) = self.rare.non_inherited_variables.get_value(name)
        {
            return Some(value);
        }
        self.variables.get_value(name)
    }

    /// Looks up a custom property's canonical CSS text across both
    /// non-inherited and inherited maps.
    #[inline]
    pub fn get_custom_property(&self, name: &str) -> Option<&Arc<str>> {
        self.get_custom_property_value(name)
            .map(VariableValue::css_text)
    }

    /// Three-state lookup of custom property `name` in the map selected by
    /// `inherits`: `None` if absent (use registered initial value), `Some(None)`
    /// if explicitly guaranteed-invalid, `Some(Some(val))` if concrete.
    #[inline]
    pub fn get_custom_property_state(
        &self,
        name: &str,
        inherits: bool,
    ) -> Option<Option<&VariableValue>> {
        if inherits {
            self.variables.get_state(name)
        } else {
            self.rare.non_inherited_variables.get_state(name)
        }
    }

    /// Whether this element's box is a stacking context (no positioning
    /// yet): `opacity < 1`, a transform, a `clip-path` or a mask (css-masking
    /// 1), a `filter` or `backdrop-filter` (filter-effects 1 and 2), a
    /// `mix-blend-mode` or `isolation: isolate` (compositing 1), a `z-index`
    /// that applies, or layout or paint containment (css-contain 2; on a box
    /// it applies to: not a non-atomic inline one, nor a table row, row group
    /// or column), or a `will-change` that names a property of these. The
    /// root element's is the root stacking context.
    pub fn is_stacking_context(&self) -> bool {
        self.opacity < 1.0
            || self.has_transform()
            || self.has_perspective()
            || (self.has_preserve_3d() && self.display != Display::Inline)
            || self.rare.clip_path != ClipPath::None
            || self.has_mask()
            || !self.rare.filter.is_empty()
            || !self.rare.backdrop_filter.is_empty()
            || self.has_blend_mode()
            || self.rare.isolation == Isolation::Isolate
            // A sticky box moves as a whole as its scrollport scrolls
            // (Blink's `StyleAdjuster` makes it one with `z-index: auto`).
            || self.position == Position::Sticky
            || self.box_data.effective_z_index.is_some()
            || self.contains_layout_or_paint()
            || self.will_change(WillChangeEffects::STACKING_CONTEXT)
    }

    /// Whether it is mixed with what is under it (Blink's
    /// `ComputedStyle::HasBlendMode`).
    pub fn has_blend_mode(&self) -> bool {
        self.rare.mix_blend_mode != BlendMode::Normal
    }

    /// Whether its `will-change` does all of `effects` to its box.
    #[inline]
    pub fn will_change(&self, effects: WillChangeEffects) -> bool {
        self.rare
            .will_change
            .as_ref()
            .is_some_and(|will_change| will_change.effects.contains(effects))
    }

    /// Effective containment combining the `contain` property with any
    /// implicit containment required by `container-type` and
    /// `content-visibility` (Blink's `EffectiveContainment`). Does not alter
    /// the computed `contain` value.
    #[inline]
    pub fn effective_contain(&self) -> Contain {
        let contain = self
            .rare
            .contain
            .union(self.rare.container_type.implied_contain());
        match (self.rare.content_visibility, self.display) {
            (ContentVisibility::Visible, _) => contain,
            // Style containment would be a non-atomic inline box's too, which
            // skips nothing; the others need a box of its own.
            (ContentVisibility::Hidden, Display::Inline) => contain
                .union(Contain::SIZE)
                .union(Contain::LAYOUT)
                .union(Contain::PAINT),
            // A table's as well, though it skips nothing (as in Blink): what
            // containment can apply to it, does.
            (ContentVisibility::Hidden, _) => contain.union(Contain::STRICT),
        }
    }

    /// Whether a box in this style skips its contents (css-contain 2; Blink's
    /// `DisplayLockContext`): laid out in it but not painted, hit, focused or
    /// selected. `content-visibility: hidden` does on what size containment
    /// can apply to: no table, nor a part of one but its caption. An
    /// `inline` one does if it has a box of its own, a replaced element's; a
    /// non-atomic inline box, which the style can't tell from it, doesn't.
    #[inline]
    pub fn skips_contents(&self) -> bool {
        self.rare.content_visibility == ContentVisibility::Hidden
            && !matches!(
                self.display,
                Display::None
                    | Display::Contents
                    | Display::InlineTable
                    | Display::Table(
                        TableDisplay::Table
                            | TableDisplay::Row
                            | TableDisplay::RowGroup
                            | TableDisplay::HeaderGroup
                            | TableDisplay::FooterGroup
                            | TableDisplay::Column
                            | TableDisplay::ColumnGroup
                            | TableDisplay::Cell
                    )
            )
    }

    /// Whether layout or paint containment applies to its box, if it has
    /// one of those it applies to.
    fn contains_layout_or_paint(&self) -> bool {
        let contain = self.effective_contain();
        (contain.contains(Contain::LAYOUT) || contain.contains(Contain::PAINT))
            && self.containment_applies_to_box()
    }

    /// Whether paint containment applies to this box.
    fn contains_paint(&self) -> bool {
        self.effective_contain().contains(Contain::PAINT) && self.containment_applies_to_box()
    }

    fn containment_applies_to_box(&self) -> bool {
        !matches!(
            self.display,
            Display::Inline
                | Display::Table(
                    TableDisplay::Row
                        | TableDisplay::RowGroup
                        | TableDisplay::HeaderGroup
                        | TableDisplay::FooterGroup
                        | TableDisplay::Column
                        | TableDisplay::ColumnGroup
                )
        )
    }

    /// Whether `position` takes the box out of the normal paint order:
    /// anything but `static`.
    pub fn is_positioned(&self) -> bool {
        self.position != Position::Static
    }

    /// Whether the box is out of flow, laid out by its containing block
    /// (Blink's `LayoutObject::IsOutOfFlowPositioned`).
    pub fn is_out_of_flow(&self) -> bool {
        matches!(self.position, Position::Absolute | Position::Fixed)
    }

    /// Whether the box stays where it is when its frame's viewport
    /// scrolls (`position: fixed`).
    pub fn is_fixed(&self) -> bool {
        self.position == Position::Fixed
    }

    /// Whether the box is sticky with an inset to keep (Blink's
    /// `HasStickyConstrainedPosition`): one with all four `auto` stays
    /// where the flow put it, as a relative one that isn't moved.
    pub fn is_sticky_constrained(&self) -> bool {
        let inset = &self.surround.inset;
        self.position == Position::Sticky
            && [&inset.top, &inset.right, &inset.bottom, &inset.left]
                .into_iter()
                .any(|v| *v != LengthPercentageOrAuto::Auto)
    }

    /// Whether the box is the containing block of the absolutely
    /// positioned boxes below it (CSS 2 § 10.1: a positioned ancestor).
    /// The root element's box is one too, as the initial containing block.
    pub fn is_containing_block(&self) -> bool {
        self.is_positioned()
    }

    /// Whether the box is painted apart from the normal flow, in its
    /// stacking context's lists (Blink's `PaintLayer::IsStacked`): a
    /// stacking context, or a positioned box, which with `z-index: auto`
    /// is painted as if it were one (CSS 2 Appendix E step 8).
    pub fn is_stacked(&self) -> bool {
        self.is_stacking_context() || self.is_positioned()
    }

    /// Where a stacking context goes among its siblings (CSS 2 Appendix E):
    /// its `z-index`, 0 for `auto`.
    pub fn stack_level(&self) -> i32 {
        self.box_data.effective_z_index.unwrap_or(0)
    }

    /// Whether the box clips its content to its padding box. Such a box
    /// is a scroll container: its content can be scrolled, by the user
    /// only on an axis that is `auto` or `scroll`.
    pub fn clips_overflow(&self) -> bool {
        self.overflow_x != Overflow::Visible || self.overflow_y != Overflow::Visible
    }

    /// Whether it is a scroll container (css-overflow 3): it clips, and
    /// neither axis is `clip` (which computes to `hidden` next to one that
    /// scrolls).
    pub fn is_scroll_container(&self) -> bool {
        self.clips_overflow()
            && self.overflow_x != Overflow::Clip
            && self.overflow_y != Overflow::Clip
    }

    /// The number of lines its block formatting context is clamped to, if
    /// it is a line clamp container: a `-webkit-box` with a vertical
    /// `-webkit-line-clamp` (Blink's `ComputedStyle::HasLineClamp`).
    pub fn line_clamp(&self) -> Option<u32> {
        self.rare
            .line_clamp
            .filter(|_| self.rare.specified_display_webkit_box)
    }

    /// The background layers, top first: one per `background-image`, each
    /// other longhand's list repeated as needed (css-backgrounds 3 § 2.1;
    /// Blink's `FillLayer::FillUnsetProperties`).
    pub fn background_layers(&self) -> Vec<BackgroundLayer> {
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "each background list has an item at least"
        )]
        fn nth<T: Clone>(list: &[T], i: usize) -> T {
            list[i % list.len()].clone()
        }
        (0..self.backgrounds.background_image.len())
            .map(|i| BackgroundLayer {
                image: self.backgrounds.background_image[i].clone(),
                position_x: nth(&self.backgrounds.background_position_x, i),
                position_y: nth(&self.backgrounds.background_position_y, i),
                size: nth(&self.backgrounds.background_size, i),
                repeat: nth(&self.backgrounds.background_repeat, i),
                attachment: nth(&self.backgrounds.background_attachment, i),
                clip: nth(&self.backgrounds.background_clip, i),
                origin: nth(&self.backgrounds.background_origin, i),
                blend_mode: nth(&self.backgrounds.background_blend_mode, i),
            })
            .collect()
    }

    /// Whether a background layer is clipped to the text: the background
    /// then depends on what is in the box, not on the box alone.
    pub fn has_text_clipped_background(&self) -> bool {
        let clips = &self.backgrounds.background_clip;
        // A longer list than the images' has values for no layer.
        clips
            .iter()
            .take(self.backgrounds.background_image.len())
            .any(|clip| *clip == BackgroundClip::Text)
    }

    /// Whether a background layer has an image fixed to the viewport
    /// ([`BackgroundLayer::is_fixed`]).
    pub fn has_fixed_background_image(&self) -> bool {
        self.backgrounds
            .background_attachment
            .contains(&BackgroundAttachment::Fixed)
            && self
                .background_layers()
                .iter()
                .any(BackgroundLayer::is_fixed)
    }

    /// Whether a background layer moves with the content the box scrolls
    /// (Blink's `FillLayer::AnyLayerHasLocalAttachment`). Or a value past
    /// the last image's says so, which is of no layer: not worth counting.
    pub fn has_local_background(&self) -> bool {
        self.backgrounds
            .background_attachment
            .contains(&BackgroundAttachment::Local)
    }

    /// Whether a background layer is mixed with those under it.
    pub fn has_background_blend_mode(&self) -> bool {
        self.backgrounds
            .background_blend_mode
            .iter()
            .take(self.backgrounds.background_image.len())
            .any(|mode| *mode != BlendMode::Normal)
    }

    /// Whether any layer has an image.
    pub fn has_background_image(&self) -> bool {
        self.backgrounds
            .background_image
            .iter()
            .any(|image| *image != BackgroundImage::None)
    }

    /// The URLs of the images painted behind the box and as its border at
    /// `device_scale_factor` (the option of an `image-set()` that is shown).
    pub fn painted_image_urls(&self, device_scale_factor: f32) -> impl Iterator<Item = &ImageUrl> {
        self.backgrounds
            .background_image
            .iter()
            .chain([&self.rare.border_image.source])
            .filter_map(move |image| image.shown_url(device_scale_factor))
    }

    /// How far out of the border box the border image goes, if it has one:
    /// a number is of the border's width (Blink's
    /// `ComputedStyle::ImageOutsets`).
    pub fn border_image_outsets(&self) -> Sides<f32> {
        let image = &self.rare.border_image;
        if image.source == BackgroundImage::None {
            return Sides::all(0.0);
        }
        let of = |outset: BorderImageOutset, width: f32| match outset {
            BorderImageOutset::Number(number) => number * width,
            BorderImageOutset::Px(px) => px,
        };
        let (outset, width) = (&image.outset, &self.border.width);
        Sides {
            top: of(outset.top, width.top),
            right: of(outset.right, width.right),
            bottom: of(outset.bottom, width.bottom),
            left: of(outset.left, width.left),
        }
    }

    /// Whether any corner is rounded.
    pub fn has_border_radius(&self) -> bool {
        let r = &self.rare.border_radius;
        [&r.top_left, &r.top_right, &r.bottom_right, &r.bottom_left]
            .into_iter()
            .any(|corner| *corner != CornerRadius::ZERO)
    }

    /// `color` with `currentcolor` resolved against this style.
    /// Whether the box paints and is hit (`visibility: visible`); its
    /// descendants decide for themselves.
    pub fn is_visible(&self) -> bool {
        self.visibility == Visibility::Visible
    }

    pub fn resolve(&self, color: &StyleColor) -> Color {
        color.resolve_srgb(&self.color)
    }

    /// Resolves `color` against this style's full-precision `color`.
    pub fn resolve_css(&self, color: &StyleColor) -> CssColor {
        color.resolve_css(&self.color)
    }

    /// The color its text decorations are drawn in: `currentcolor` is what
    /// the text looks like, its stroke's color, else its fill's (Blink's
    /// `ComputedStyle::DecorationColorIncludingFallback`: the stroke's not
    /// when it is `currentcolor` too, or fully transparent).
    fn decoration_color(&self) -> Color {
        let color = &self.rare.text_decoration_color;
        if *color != StyleColor::CurrentColor {
            return self.resolve(color);
        }
        let inherited = &self.rare_inherited;
        if inherited.text_stroke_width > 0.0
            && inherited.text_stroke_color != StyleColor::CurrentColor
        {
            let stroke = self.resolve(&inherited.text_stroke_color);
            if stroke.a > 0 {
                return stroke;
            }
        }
        self.resolve(&inherited.text_fill_color)
    }

    /// The decorations drawn on its text with `parent`'s drawn on the
    /// parent's: those, then its own (Blink's `ComputedStyle::
    /// ApplyTextDecorations`); its own alone for a box they don't go
    /// into (`parent` empty).
    pub fn applied_text_decorations_from(
        &self,
        parent: &Arc<[AppliedTextDecoration]>,
    ) -> Arc<[AppliedTextDecoration]> {
        if self.text_decoration_line.is_none() {
            return parent.clone();
        }
        let own = AppliedTextDecoration {
            lines: self.text_decoration_line,
            style: self.rare.text_decoration_style,
            color: self.decoration_color(),
            thickness: self.rare.text_decoration_thickness.clone(),
            underline_offset: self.rare_inherited.text_underline_offset.clone(),
        };
        parent.iter().cloned().chain([own]).collect()
    }

    /// Whether any transform property (`transform`, `translate`, `scale`,
    /// `rotate`) is non-`none` (Blink's `ComputedStyle::HasTransform`).
    pub fn has_transform(&self) -> bool {
        !self.effects.transform.is_empty() || self.effects.individual_transforms.is_some()
    }

    /// Whether `perspective` is non-`none` (Blink's `ComputedStyle::HasPerspective`).
    pub fn has_perspective(&self) -> bool {
        self.rare.perspective.is_some()
    }

    /// Whether `backface-visibility` is `hidden`.
    pub fn backface_hidden(&self) -> bool {
        self.effects.backface_visibility == BackfaceVisibility::Hidden
    }

    /// Whether the **computed** value of `transform-style` is `preserve-3d`
    /// (Blink's `ComputedStyle::TransformStyle3D() == kPreserve3D`).
    ///
    /// Per CSS Transforms 2 §6.1, computed `preserve-3d` establishes a
    /// stacking context and containing block on transformable elements even
    /// when a grouping property flattens the used value to `flat`.
    pub fn has_preserve_3d(&self) -> bool {
        self.effects.transform_style == TransformStyle::Preserve3d
    }

    /// Whether any CSS Transforms 2 §6.2 grouping property forces the used
    /// value of `transform-style` to `flat` (Blink's
    /// `ComputedStyle::HasGroupingPropertyForUsedTransformStyle3D`).
    pub fn forces_flat_transform_style(&self) -> bool {
        self.overflow_x != Overflow::Visible
            || self.overflow_y != Overflow::Visible
            || self.opacity < 1.0
            || !self.rare.filter.is_empty()
            || !self.rare.backdrop_filter.is_empty()
            || self.rare.clip_path != ClipPath::None
            || self.has_mask()
            || self.has_blend_mode()
            || (self.rare.clip.is_some() && self.is_out_of_flow())
            || self.rare.isolation == Isolation::Isolate
            || self.contains_paint()
            || self.will_change(WillChangeEffects::FLATTENS)
    }

    /// Whether this element establishes a containing block for all descendants
    /// (both `position: absolute` and `position: fixed`), matching Blink's
    /// `ComputedStyle::CanContainFixedPositionObjects`.
    pub fn contains_fixed_position_objects(&self, is_root: bool) -> bool {
        let transformable = self.display != Display::Inline;
        (transformable
            && (self.has_transform()
                || self.has_perspective()
                || self.has_preserve_3d()
                || self.will_change(WillChangeEffects::TRANSFORM)))
            || (!is_root
                && (!self.rare.filter.is_empty()
                    || !self.rare.backdrop_filter.is_empty()
                    || self.will_change(WillChangeEffects::FILTER)))
            || self.contains_layout_or_paint()
            || (self.will_change(WillChangeEffects::CONTAIN) && self.containment_applies_to_box())
    }

    /// Whether this element establishes a containing block for its
    /// `position: absolute` descendants, matching Blink's
    /// `ComputedStyle::CanContainAbsolutePositionObjects`.
    pub fn contains_absolute_position_objects(&self, is_root: bool) -> bool {
        self.is_positioned()
            || self.will_change(WillChangeEffects::POSITION)
            || self.contains_fixed_position_objects(is_root)
    }

    /// Whether the **used** value of `transform-style` is `preserve-3d`
    /// (Blink's `ComputedStyle::UsedTransformStyle3D`).
    pub fn preserves_3d(&self) -> bool {
        self.has_preserve_3d()
            && self.display != Display::Inline
            && !self.forces_flat_transform_style()
    }

    pub fn translate(&self) -> Option<&Translate> {
        self.effects
            .individual_transforms
            .as_deref()
            .and_then(|t| t.translate.as_ref())
    }

    pub fn scale(&self) -> Option<Scale> {
        self.effects
            .individual_transforms
            .as_deref()
            .and_then(|t| t.scale)
    }

    pub fn rotate(&self) -> Option<Rotate> {
        self.effects
            .individual_transforms
            .as_deref()
            .and_then(|t| t.rotate)
    }

    /// Sets `translate`, collapsing `individual_transforms` back to `None` when
    /// all three individual properties are `None`.
    pub fn set_translate(&mut self, value: Option<Translate>) {
        if self.translate() == value.as_ref() {
            return;
        }
        let effects = self.effects_mut();
        match value {
            Some(v) => {
                Arc::make_mut(
                    effects
                        .individual_transforms
                        .get_or_insert_with(|| Arc::new(IndividualTransforms::default())),
                )
                .translate = Some(v);
            }
            None => {
                if let Some(ind) = &mut effects.individual_transforms {
                    Arc::make_mut(ind).translate = None;
                    if ind.is_empty() {
                        effects.individual_transforms = None;
                    }
                }
            }
        }
    }

    /// Sets `scale`, collapsing `individual_transforms` back to `None` when
    /// all three individual properties are `None`.
    pub fn set_scale(&mut self, value: Option<Scale>) {
        if self.scale() == value {
            return;
        }
        let effects = self.effects_mut();
        match value {
            Some(v) => {
                Arc::make_mut(
                    effects
                        .individual_transforms
                        .get_or_insert_with(|| Arc::new(IndividualTransforms::default())),
                )
                .scale = Some(v);
            }
            None => {
                if let Some(ind) = &mut effects.individual_transforms {
                    Arc::make_mut(ind).scale = None;
                    if ind.is_empty() {
                        effects.individual_transforms = None;
                    }
                }
            }
        }
    }

    /// Sets `rotate`, collapsing `individual_transforms` back to `None` when
    /// all three individual properties are `None`.
    pub fn set_rotate(&mut self, value: Option<Rotate>) {
        if self.rotate() == value {
            return;
        }
        let effects = self.effects_mut();
        match value {
            Some(v) => {
                Arc::make_mut(
                    effects
                        .individual_transforms
                        .get_or_insert_with(|| Arc::new(IndividualTransforms::default())),
                )
                .rotate = Some(v);
            }
            None => {
                if let Some(ind) = &mut effects.individual_transforms {
                    Arc::make_mut(ind).rotate = None;
                    if ind.is_empty() {
                        effects.individual_transforms = None;
                    }
                }
            }
        }
    }

    /// The `transform` property's functions alone as a 4×4 `f64` matrix
    /// (excluding `translate`/`scale`/`rotate` and `transform-origin`; Blink's
    /// `ComputedStyleUtils::ComputedTransform`): what `getComputedStyle(el).transform`
    /// resolves to. Identity when `transform: none`.
    pub fn transform_property_matrix(&self, size: SizeF) -> Transform {
        transform_list_matrix(&self.effects.transform, size)
    }

    /// The `transform` functions alone projected to 2D affine.
    pub fn transform_affine(&self, size: SizeF) -> Affine {
        self.transform_property_matrix(size)
            .to_2d_affine()
            .unwrap_or(Affine::IDENTITY)
    }

    /// Combined transform matrix (`translate * rotate * scale * transform`)
    /// without `transform-origin`, per CSS Transforms 2 §4 (Blink's
    /// `ComputedStyle::ApplyTransform` with `kExcludeTransformOrigin`).
    pub fn combined_transform_matrix(&self, size: SizeF) -> Transform {
        let mut matrix = Transform::IDENTITY;
        if let Some(ind) = &self.effects.individual_transforms {
            if let Some(ref t) = ind.translate {
                matrix = matrix.then(&t.matrix(size));
            }
            if let Some(r) = ind.rotate {
                matrix = matrix.then(&r.matrix());
            }
            if let Some(s) = ind.scale {
                matrix = matrix.then(&s.matrix());
            }
        }
        if !self.effects.transform.is_empty() {
            matrix = matrix.then(&transform_list_matrix(&self.effects.transform, size));
        }
        matrix
    }

    /// The combined transform (`translate → rotate → scale → transform`) about
    /// 3D `transform-origin`, `reference` the reference box (`transform-box`)
    /// in the coordinates the transform applies in (Blink's
    /// `ComputedStyle::ApplyTransform` with `kIncludeTransformOrigin`).
    /// `None` when no transform property is set.
    pub fn transform_about_origin(&self, reference: RectF) -> Option<Transform> {
        if !self.has_transform() {
            return None;
        }
        let origin = &self.effects.transform_origin;
        let ox = f64::from(reference.x) + f64::from(origin.x.resolve(reference.width));
        let oy = f64::from(reference.y) + f64::from(origin.y.resolve(reference.height));
        let oz = f64::from(origin.z);
        Some(
            Transform::translate_3d(ox, oy, oz)
                .then(&self.combined_transform_matrix(reference.size()))
                .then(&Transform::translate_3d(-ox, -oy, -oz)),
        )
    }

    /// The 2D affine projection of [`Self::transform_about_origin`], or
    /// `None` when no transform is set or the projection has perspective.
    pub fn transform_about_origin_affine(&self, reference: RectF) -> Option<Affine> {
        self.transform_about_origin(reference)?.to_2d_affine()
    }

    /// The container's `perspective` matrix about `perspective-origin` in the
    /// border box `reference` (Blink's `ObjectPaintProperties::Perspective`).
    /// `None` when `perspective: none`.
    pub fn perspective_matrix(&self, reference: RectF) -> Option<Transform> {
        let d = self.rare.perspective?;
        let px = f64::from(reference.x)
            + f64::from(self.rare.perspective_origin.x.resolve(reference.width));
        let py = f64::from(reference.y)
            + f64::from(self.rare.perspective_origin.y.resolve(reference.height));
        // CSS Transforms 2 §4.2: lengths < 1px clamp to 1px when computing the matrix.
        let d = f64::from(d).max(1.0);
        Some(
            Transform::translate(px, py)
                .then(&Transform::perspective(d))
                .then(&Transform::translate(-px, -py)),
        )
    }
}

impl Default for ComputedStyle {
    fn default() -> Self {
        Self::initial()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `content-visibility: hidden` skips the contents of a box that size
    /// containment can apply to. It contains any in every way, but for the
    /// style of an `inline` one, which would need no box of its own.
    #[test]
    fn what_skips_its_contents() {
        let hidden = |display| {
            let mut style = ComputedStyle::initial();
            style.display = display;
            style.rare_mut().content_visibility = ContentVisibility::Hidden;
            style
        };
        for display in [
            Display::Block,
            Display::FlowRoot,
            Display::ListItem,
            Display::Flex,
            Display::Grid,
            Display::InlineBlock,
            Display::Table(TableDisplay::Caption),
        ] {
            let style = hidden(display);
            assert!(style.skips_contents(), "{display:?}");
            assert_eq!(style.effective_contain(), Contain::STRICT, "{display:?}");
            assert!(style.is_stacking_context(), "{display:?}");
        }
        for display in [
            Display::None,
            Display::Contents,
            Display::InlineTable,
            Display::Table(TableDisplay::Table),
            Display::Table(TableDisplay::RowGroup),
            Display::Table(TableDisplay::HeaderGroup),
            Display::Table(TableDisplay::FooterGroup),
            Display::Table(TableDisplay::Row),
            Display::Table(TableDisplay::Cell),
            Display::Table(TableDisplay::ColumnGroup),
            Display::Table(TableDisplay::Column),
        ] {
            let style = hidden(display);
            assert!(!style.skips_contents(), "{display:?}");
            assert_eq!(style.effective_contain(), Contain::STRICT, "{display:?}");
        }
        let inline = hidden(Display::Inline);
        assert!(inline.skips_contents());
        for (contain, contains) in [
            (Contain::SIZE, true),
            (Contain::LAYOUT, true),
            (Contain::PAINT, true),
            (Contain::STYLE, false),
        ] {
            assert_eq!(inline.effective_contain().contains(contain), contains);
        }
        assert!(!inline.is_stacking_context());
        let mut contained = hidden(Display::Block);
        contained.rare_mut().content_visibility = ContentVisibility::Visible;
        contained.rare_mut().contain = Contain::PAINT;
        assert!(!contained.skips_contents());
        assert_eq!(contained.effective_contain(), Contain::PAINT);
    }

    /// A length-percentage resolved is in the range a computed length is:
    /// a percentage of a big basis, or a big sum, saturates.
    #[test]
    fn resolved_lengths_are_in_range() {
        let max = MAX_CSS_LENGTH;
        assert_eq!(LengthPercentage::Percent(max).resolve(1e30), max);
        assert_eq!(LengthPercentage::Percent(-max).resolve(1e30), -max);
        assert_eq!(LengthPercentage::Percent(50.0).resolve(f32::NAN), 0.0);
        let calc = |px, percent| LengthPercentage::Calc {
            px,
            percent,
            non_negative: false,
        };
        assert_eq!(calc(max, max).resolve(1e6), max);
        assert_eq!(calc(10.0, 50.0).resolve(100.0), 60.0);
        assert_eq!(LineHeight::number_px(f32::MAX, MAX_FONT_SIZE), max);
        assert_eq!(LineHeight::number_px(1.5, 20.0), 30.0);
    }

    /// An image failed once it was asked for and won't be there, an
    /// `image-set()` once what was asked for of it did.
    #[test]
    fn an_image_that_failed() {
        #[derive(Clone, Copy)]
        enum Image {
            NotAsked,
            Loading,
            Failed,
        }
        use Image::*;
        let url = |image| {
            let url = ImageUrl::from("a.png");
            let asked = Arc::new(StyleImage::default());
            if let Failed = image {
                asked.settle(None);
            }
            if !matches!(image, NotAsked) {
                url.set_image(&asked);
            }
            BackgroundImage::Url(url)
        };
        let set = |images: &[Image]| {
            let option = |&image: &Image| ImageSetOption {
                image: url(image),
                resolution: 1.0,
                mime_type: None,
            };
            BackgroundImage::Set(images.iter().map(option).collect())
        };
        assert!(!BackgroundImage::None.failed());
        assert!(!url(NotAsked).failed() && !url(Loading).failed());
        assert!(url(Failed).failed());
        assert!(!set(&[]).failed() && !set(&[NotAsked]).failed());
        assert!(!set(&[Failed, Loading]).failed() && !set(&[Loading, NotAsked]).failed());
        assert!(set(&[Failed]).failed() && set(&[NotAsked, Failed]).failed());
    }

    /// The image an `image-set()` shows at 1x, 2x and 3x, as Chrome 152
    /// picks it: the lowest resolution at least the scale, else the
    /// highest, the first written of equals; an unsupported `type()`
    /// skipped (its MIME type ASCII case-insensitive); none at 0dppx.
    #[test]
    fn an_image_set_shows_the_image_chrome_picks() {
        let set = |options: &[(&str, f32, Option<&str>)]| {
            BackgroundImage::Set(
                options
                    .iter()
                    .map(|&(url, resolution, mime_type)| ImageSetOption {
                        image: BackgroundImage::Url(url.into()),
                        resolution,
                        mime_type: mime_type.map(Into::into),
                    })
                    .collect(),
            )
        };
        let shown = |image: &BackgroundImage, scale| -> Option<(String, f32)> {
            image.shown(scale).map(|(image, resolution)| match image {
                BackgroundImage::Url(url) => (url.url.to_string(), resolution),
                image => panic!("{image:?}"),
            })
        };
        // What shows at 1x, 2x and 3x: the URL and its resolution.
        type Shown = [Option<(&'static str, f32)>; 3];
        let cases: [(BackgroundImage, Shown); 16] = [
            (
                set(&[("a", 1.0, None), ("b", 2.0, None)]),
                [Some(("a", 1.0)), Some(("b", 2.0)), Some(("b", 2.0))],
            ),
            (set(&[("b", 2.0, None)]), [Some(("b", 2.0)); 3]),
            (
                set(&[("a", 1.5, None), ("c", 3.0, None)]),
                [Some(("a", 1.5)), Some(("c", 3.0)), Some(("c", 3.0))],
            ),
            (set(&[("b", 0.5, None)]), [Some(("b", 0.5)); 3]),
            (
                set(&[("a", 1.0, Some("image/x-nope")), ("b", 2.0, None)]),
                [Some(("b", 2.0)); 3],
            ),
            (set(&[("a", 1.0, Some("image/x-nope"))]), [None; 3]),
            (set(&[("a", 1.0, Some("IMAGE/PNG"))]), [Some(("a", 1.0)); 3]),
            // Supported modern and legacy raster MIME types are accepted.
            (
                set(&[("a", 1.0, Some("image/webp")), ("b", 2.0, None)]),
                [Some(("a", 1.0)), Some(("b", 2.0)), Some(("b", 2.0))],
            ),
            (
                set(&[("a", 1.0, Some("image/avif")), ("b", 2.0, None)]),
                [Some(("a", 1.0)), Some(("b", 2.0)), Some(("b", 2.0))],
            ),
            (
                set(&[("a", 1.0, Some("image/bmp")), ("b", 2.0, None)]),
                [Some(("a", 1.0)), Some(("b", 2.0)), Some(("b", 2.0))],
            ),
            (
                set(&[("a", 1.0, Some("image/x-icon")), ("b", 2.0, None)]),
                [Some(("a", 1.0)), Some(("b", 2.0)), Some(("b", 2.0))],
            ),
            (
                set(&[("a", 1.0, Some("image/apng")), ("b", 2.0, None)]),
                [Some(("a", 1.0)), Some(("b", 2.0)), Some(("b", 2.0))],
            ),
            // An unsupported image type is skipped.
            (
                set(&[("a", 1.0, Some("image/tiff")), ("b", 2.0, None)]),
                [Some(("b", 2.0)); 3],
            ),
            (set(&[("a", 0.0, None)]), [None; 3]),
            (
                set(&[("a", 1.0, None), ("b", 1.0, None)]),
                [Some(("a", 1.0)); 3],
            ),
            (
                set(&[("c", 3.0, None), ("b", 2.0, None)]),
                [Some(("b", 2.0)), Some(("b", 2.0)), Some(("c", 3.0))],
            ),
        ];
        for (image, want) in cases {
            for (scale, want) in [1.0, 2.0, 3.0].into_iter().zip(want) {
                let want = want.map(|(url, resolution)| (url.to_owned(), resolution));
                assert_eq!(shown(&image, scale), want, "{image:?} at {scale}x");
            }
        }
        // Not a set: itself, at 1dppx.
        let url = BackgroundImage::Url("u".into());
        assert_eq!(shown(&url, 2.0), Some(("u".to_owned(), 1.0)));
        assert_eq!(BackgroundImage::None.shown(2.0), None);
        let options = set(&[("a", 1.0, None), ("b", 2.0, None)]);
        assert_eq!(options.shown_url(2.0).map(|url| &*url.url), Some("b"));
    }

    #[test]
    fn inherited_summary_hash_respects_same_inherited_and_separates_core_fields() {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::Hasher;

        let hash_of = |style: &ComputedStyle| {
            let mut h = DefaultHasher::new();
            style.hash_inherited_summary(&mut h);
            h.finish()
        };

        let base = ComputedStyle::initial();
        // Distinct `Arc<FontDescription>` with identical content still hashes identically.
        let mut cloned_font = ComputedStyle::initial();
        cloned_font.font_mut().size = base.font.size;
        assert!(!Arc::ptr_eq(&base.font, &cloned_font.font));
        assert!(base.same_inherited(&cloned_font));
        assert_eq!(hash_of(&base), hash_of(&cloned_font));

        // `-0.0` vs `+0.0` normalizes identically.
        let mut neg_zero = ComputedStyle::initial();
        neg_zero.line_height = LineHeight::Px(-0.0);
        let mut pos_zero = ComputedStyle::initial();
        pos_zero.line_height = LineHeight::Px(0.0);
        assert!(neg_zero.same_inherited(&pos_zero));
        assert_eq!(hash_of(&neg_zero), hash_of(&pos_zero));

        // Changing any core scalar inherited property changes the summary hash.
        let mut diff_color = ComputedStyle::initial();
        diff_color.color = ComputedColor::Rgba(Color::rgb(1, 2, 3));
        assert_ne!(hash_of(&base), hash_of(&diff_color));

        let mut diff_size = ComputedStyle::initial();
        diff_size.font_mut().size = 20.0;
        assert_ne!(hash_of(&base), hash_of(&diff_size));

        let mut diff_weight = ComputedStyle::initial();
        diff_weight.font_mut().weight = 700.0;
        assert_ne!(hash_of(&base), hash_of(&diff_weight));

        let mut diff_style = ComputedStyle::initial();
        diff_style.font_mut().style = FontStyle::Italic;
        assert_ne!(hash_of(&base), hash_of(&diff_style));

        let mut diff_lh = ComputedStyle::initial();
        diff_lh.line_height = LineHeight::Number(1.5);
        assert_ne!(hash_of(&base), hash_of(&diff_lh));

        let mut diff_lh2 = ComputedStyle::initial();
        diff_lh2.line_height = LineHeight::Number(2.0);
        assert_ne!(hash_of(&diff_lh), hash_of(&diff_lh2));

        let mut diff_align = ComputedStyle::initial();
        diff_align.text_align = TextAlign::Center;
        assert_ne!(hash_of(&base), hash_of(&diff_align));

        let mut diff_vis = ComputedStyle::initial();
        diff_vis.visibility = Visibility::Hidden;
        assert_ne!(hash_of(&base), hash_of(&diff_vis));

        let mut diff_dir = ComputedStyle::initial();
        diff_dir.rare_inherited_mut().direction = Direction::Rtl;
        assert_ne!(hash_of(&base), hash_of(&diff_dir));

        // `same_inherited` checks SVG changes even with `Arc::ptr_eq` fast path.
        let mut diff_svg = ComputedStyle::initial();
        diff_svg.svg_mut().fill = SvgPaint::None;
        assert!(!base.same_inherited(&diff_svg));
    }

    #[test]
    fn partial_eq_detects_every_arc_group_and_transitions_field() {
        let base = ComputedStyle::initial();
        // Distinct Arc clones with equal values compare equal.
        let mut cloned = base.clone();
        cloned.font_mut();
        cloned.rare_inherited_mut();
        cloned.svg_mut();
        cloned.svg_non_inherited_mut();
        cloned.rare_mut();
        cloned.backgrounds_mut();
        cloned.box_data_mut();
        cloned.surround_mut();
        cloned.border_mut();
        cloned.flex_mut();
        cloned.effects_mut().box_shadow = Arc::new([]);
        cloned.effects_mut().transform = Arc::new([]);
        *cloned.transitions_mut() = Transitions::initial();
        assert!(!Arc::ptr_eq(&base.font, &cloned.font));
        assert!(!Arc::ptr_eq(&base.svg, &cloned.svg));
        assert!(!Arc::ptr_eq(
            &base.svg_non_inherited,
            &cloned.svg_non_inherited
        ));
        assert!(!Arc::ptr_eq(&base.rare, &cloned.rare));
        assert!(!Arc::ptr_eq(&base.backgrounds, &cloned.backgrounds));
        assert!(!Arc::ptr_eq(&base.box_data, &cloned.box_data));
        assert!(!Arc::ptr_eq(&base.surround, &cloned.surround));
        assert!(!Arc::ptr_eq(&base.border, &cloned.border));
        assert!(!Arc::ptr_eq(&base.flex, &cloned.flex));
        assert!(!Arc::ptr_eq(&base.effects, &cloned.effects));
        assert!(!Arc::ptr_eq(&base.transitions, &cloned.transitions));
        assert_eq!(base, cloned);

        // Mutating each Arc group or Transitions slice makes styles unequal.
        let mut s = base.clone();
        s.font_mut().size = 24.0;
        assert_ne!(base, s);

        let mut s = base.clone();
        s.rare_inherited_mut().direction = Direction::Rtl;
        assert_ne!(base, s);

        let mut s = base.clone();
        s.svg_mut().fill = SvgPaint::None;
        assert_ne!(base, s);

        let mut s = base.clone();
        s.svg_non_inherited_mut().x = LengthPercentage::Px(5.0);
        assert_ne!(base, s);

        let mut s = base.clone();
        s.rare_mut().resize = Resize::Both;
        assert_ne!(base, s);

        let mut s = base.clone();
        s.rare_mut().outline_offset = 4.0;
        assert_ne!(base, s);

        let mut s = base.clone();
        s.backgrounds_mut().background_clip =
            Arc::new([BackgroundClip::Box(BackgroundBox::ContentBox)]);
        assert_ne!(base, s);

        let mut s = base.clone();
        s.box_data_mut().width = Size::Px(10.0);
        assert_ne!(base, s);

        let mut s = base.clone();
        s.surround_mut().padding.top = LengthPercentage::Px(4.0);
        assert_ne!(base, s);

        let mut s = base.clone();
        s.border_mut().width.left = 2.0;
        assert_ne!(base, s);

        let mut s = base.clone();
        s.flex_mut().flex_grow = 2.0;
        assert_ne!(base, s);

        let mut s = base.clone();
        s.effects_mut().box_shadow = Arc::new([BoxShadow {
            inset: false,
            x: 1.0,
            y: 2.0,
            blur: 0.0,
            spread: 0.0,
            color: StyleColor::CurrentColor,
        }]);
        assert_ne!(base, s);

        let mut s = base.clone();
        s.effects_mut().transform = Arc::new([TransformOperation::Rotate(1.0)]);
        assert_ne!(base, s);

        let mut s = base.clone();
        s.effects_mut().transform_origin.x = LengthPercentage::Px(12.0);
        assert_ne!(base, s);

        let mut s = base.clone();
        s.effects_mut().transform_box = TransformBox::FillBox;
        assert_ne!(base, s);

        let mut s = base.clone();
        s.transitions_mut().property = Arc::new([TransitionProperty::None]);
        assert_ne!(base, s);

        let mut s = base.clone();
        s.transitions_mut().duration = Arc::new([0.5]);
        assert_ne!(base, s);

        let mut s = base.clone();
        s.transitions_mut().timing_function = Arc::new([EasingFunction::Linear]);
        assert_ne!(base, s);

        let mut s = base.clone();
        s.transitions_mut().delay = Arc::new([0.25]);
        assert_ne!(base, s);

        let mut s = base.clone();
        s.transitions_mut().behavior = Arc::new([TransitionBehavior::AllowDiscrete]);
        assert_ne!(base, s);
    }

    #[test]
    fn computed_style_is_compact_and_shares_border_singletons() {
        assert!(
            std::mem::size_of::<ComputedStyle>() <= 176,
            "ComputedStyle grew to {} bytes",
            std::mem::size_of::<ComputedStyle>()
        );
        assert_eq!(
            std::mem::size_of::<StyleVariables>(),
            std::mem::size_of::<usize>()
        );
        let init = ComputedStyle::initial();
        assert!(Arc::ptr_eq(&init.border, &BorderData::initial_arc()));
        assert!(!BorderData::is_cascade_start(&init.border));

        let mut parent = ComputedStyle::initial();
        parent.font_mut().size = 24.0;
        parent.rare_inherited_mut().border_collapse = BorderCollapse::Collapse;
        parent.svg_mut().fill = SvgPaint::None;
        parent.box_data_mut().width = Size::Px(50.0);
        parent.surround_mut().margin.top =
            LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(8.0));
        parent.border_mut().width.top = 2.0;
        parent.flex_mut().flex_grow = 3.0;
        parent.effects_mut().transform = Arc::new([TransformOperation::Rotate(1.0)]);
        parent.transitions_mut().duration = Arc::new([2.0]);

        let inherited = ComputedStyle::inherit(&parent);
        assert!(Arc::ptr_eq(&inherited.font, &parent.font));
        assert!(Arc::ptr_eq(
            &inherited.rare_inherited,
            &parent.rare_inherited
        ));
        assert!(Arc::ptr_eq(&inherited.svg, &parent.svg));
        assert!(Arc::ptr_eq(&inherited.border, &init.border));
        assert!(!BorderData::is_cascade_start(&inherited.border));
        assert!(Arc::ptr_eq(&inherited.box_data, &init.box_data));
        assert!(Arc::ptr_eq(&inherited.surround, &init.surround));
        assert!(Arc::ptr_eq(&inherited.flex, &init.flex));
        assert!(Arc::ptr_eq(&inherited.effects, &init.effects));
        assert!(Arc::ptr_eq(&inherited.transitions, &init.transitions));

        let started = ComputedStyle::inherit_for_cascade(&parent);
        assert!(Arc::ptr_eq(&started.font, &parent.font));

        // Non-inherited custom properties stay isolated from child inheritance
        // and share the initial `RareNonInherited` singleton when unset.
        let mut with_non_inh = ComputedStyle::initial();
        with_non_inh
            .variables
            .set("--inh".into(), Some("1px".into()));
        with_non_inh.rare_mut().non_inherited_variables.set_typed(
            "--non-inh".into(),
            Arc::new(TypedCustomValue::new(
                ComputedCustomValue::Length(12.0),
                "12px".into(),
            )),
        );
        assert_eq!(
            with_non_inh.get_custom_property("--inh").map(|s| &**s),
            Some("1px")
        );
        assert_eq!(
            with_non_inh.get_custom_property("--non-inh").map(|s| &**s),
            Some("12px")
        );
        let child = ComputedStyle::inherit(&with_non_inh);
        assert_eq!(
            child.get_custom_property("--inh").map(|s| &**s),
            Some("1px")
        );
        assert_eq!(child.get_custom_property("--non-inh"), None);
        assert!(Arc::ptr_eq(&child.rare, &init.rare));
        assert!(Arc::ptr_eq(&started.rare_inherited, &parent.rare_inherited));
        assert!(Arc::ptr_eq(&started.svg, &parent.svg));
        assert!(BorderData::is_cascade_start(&started.border));
        assert_eq!(started.border.width, Sides::all(3.0));
        assert!(Arc::ptr_eq(&started.box_data, &init.box_data));
        assert!(Arc::ptr_eq(&started.surround, &init.surround));
        assert!(Arc::ptr_eq(&started.flex, &init.flex));
        assert!(Arc::ptr_eq(&started.effects, &init.effects));
        assert!(Arc::ptr_eq(&started.transitions, &init.transitions));
        assert!(Arc::ptr_eq(&started.backgrounds, &init.backgrounds));
        assert!(Arc::ptr_eq(
            &started.svg_non_inherited,
            &init.svg_non_inherited
        ));
        assert!(Arc::ptr_eq(&started.rare, &init.rare));
    }

    #[test]
    fn inherit_shares_svg_inherited_and_isolates_svg_non_inherited() {
        let mut parent = ComputedStyle::initial();
        parent.svg_mut().fill = SvgPaint::Color(StyleColor::Rgba(Color::rgb(10, 20, 30)));
        parent.svg_non_inherited_mut().x = LengthPercentage::Px(42.0);
        parent.svg_non_inherited_mut().stop_opacity = 0.5;

        let child = ComputedStyle::inherit(&parent);
        assert!(
            Arc::ptr_eq(&child.svg, &parent.svg),
            "inherited SVG group is shared directly with parent"
        );
        assert!(
            !Arc::ptr_eq(&child.svg_non_inherited, &parent.svg_non_inherited),
            "non-inherited SVG group is not inherited from parent"
        );
        assert_eq!(child.svg_non_inherited.x, LengthPercentage::ZERO);
        assert_eq!(child.svg_non_inherited.stop_opacity, 1.0);
        assert!(child.same_inherited(&parent));
        assert!(
            !parent.same_inherited(&ComputedStyle::initial()),
            "same_inherited detects inherited SVG changes"
        );
    }

    #[test]
    fn from_inherited_and_non_inherited_combines_fields_and_shares_arcs() {
        let mut parent = ComputedStyle::initial();
        parent.color = ComputedColor::Rgba(Color::rgb(1, 2, 3));
        parent.line_height = LineHeight::Px(22.0);
        parent.inside_blocking_wheel_event_handler = true;
        parent.is_inert = true;
        parent.variables.set("--p".into(), Some("1".into()));
        parent.font_mut().size = 20.0;
        parent.rare_inherited_mut().direction = Direction::Rtl;
        parent.svg_mut().fill = SvgPaint::None;

        let mut source = ComputedStyle::initial();
        source.display = Display::Flex;
        source.position = Position::Relative;
        source.opacity = 0.5;
        source.background_color = StyleColor::Rgba(Color::rgb(9, 8, 7));
        source.box_data_mut().width = Size::Px(42.0);
        source.surround_mut().padding.top = LengthPercentage::Px(6.0);
        source.border_mut().width.left = 2.0;
        source.flex_mut().flex_grow = 3.0;
        source.effects_mut().transform = Arc::new([TransformOperation::Rotate(1.0)]);
        source.transitions_mut().duration = Arc::new([0.5]);
        source.backgrounds_mut().background_clip =
            Arc::new([BackgroundClip::Box(BackgroundBox::ContentBox)]);
        source.svg_non_inherited_mut().x = LengthPercentage::Px(11.0);
        source.rare_mut().outline_offset = 4.0;
        source.unit_flags = UnitFlags::VIEWPORT;

        let combined =
            ComputedStyle::from_inherited_and_non_inherited(&parent, &source, UnitFlags::NONE);
        assert_eq!(combined.color, parent.color);
        assert_eq!(combined.line_height, parent.line_height);
        assert!(combined.inside_blocking_wheel_event_handler);
        assert!(combined.is_inert);
        assert!(combined.variables.same_map(&parent.variables));
        assert!(Arc::ptr_eq(&combined.font, &parent.font));
        assert!(Arc::ptr_eq(
            &combined.rare_inherited,
            &parent.rare_inherited
        ));
        assert!(Arc::ptr_eq(&combined.svg, &parent.svg));

        assert_eq!(combined.display, Display::Flex);
        assert_eq!(combined.position, Position::Relative);
        assert_eq!(combined.opacity, 0.5);
        assert_eq!(combined.background_color, source.background_color);
        assert!(!combined.has_viewport_units());
        assert!(Arc::ptr_eq(&combined.box_data, &source.box_data));
        assert!(Arc::ptr_eq(&combined.surround, &source.surround));
        assert!(Arc::ptr_eq(&combined.border, &source.border));
        assert!(Arc::ptr_eq(&combined.flex, &source.flex));
        assert!(Arc::ptr_eq(&combined.effects, &source.effects));
        assert!(Arc::ptr_eq(&combined.transitions, &source.transitions));
        assert!(Arc::ptr_eq(&combined.backgrounds, &source.backgrounds));
        assert!(Arc::ptr_eq(
            &combined.svg_non_inherited,
            &source.svg_non_inherited
        ));
        assert!(Arc::ptr_eq(&combined.rare, &source.rare));

        let with_vw = ComputedStyle::from_inherited_and_non_inherited(
            &parent,
            &source,
            UnitFlags::VIEWPORT.union(UnitFlags::FONT_METRIC),
        );
        assert!(with_vw.has_viewport_units());
        assert!(with_vw.has_font_metric_units());
        assert!(!with_vw.has_root_font_metric_units());
        assert!(Arc::ptr_eq(
            &ComputedStyle::empty_applied_text_decorations(),
            &ComputedStyle::initial()
                .rare_inherited
                .applied_text_decorations
        ));
    }

    #[test]
    fn individual_transforms_perspective_and_3d_composition_order() {
        assert!(
            std::mem::size_of::<EffectsData>() <= 88,
            "EffectsData grew to {} bytes",
            std::mem::size_of::<EffectsData>()
        );
        assert!(
            std::mem::size_of::<TransformOperation>() <= 40,
            "TransformOperation grew to {} bytes",
            std::mem::size_of::<TransformOperation>()
        );

        let base = ComputedStyle::initial();
        assert!(!base.has_transform());
        assert!(!base.has_perspective());
        assert!(!base.backface_hidden());
        assert!(!base.is_stacking_context());

        // Setting then clearing individual transforms collapses the Arc back to None.
        let mut s = base.clone();
        s.set_translate(Some(Translate {
            x: LengthPercentage::Px(10.0),
            y: LengthPercentage::Px(20.0),
            z: 5.0,
        }));
        assert!(s.has_transform());
        assert!(s.is_stacking_context());
        assert_ne!(base, s);
        s.set_translate(None);
        assert!(s.effects.individual_transforms.is_none());
        assert!(!s.has_transform());
        assert_eq!(base, s);

        // `perspective` and `backface-visibility` equality & stacking context rules.
        let mut p = base.clone();
        p.rare_mut().perspective = Some(500.0);
        assert!(p.has_perspective());
        assert!(p.is_stacking_context());
        assert_ne!(base, p);

        let mut bf = base.clone();
        bf.effects_mut().backface_visibility = BackfaceVisibility::Hidden;
        assert!(bf.backface_hidden());
        assert!(!bf.is_stacking_context());
        assert_ne!(base, bf);

        // CSS Transforms 2 §4 order: T(origin) * translate * rotate * scale * transform * T(-origin).
        let mut combo = ComputedStyle::initial();
        combo.effects_mut().transform_origin = TransformOrigin {
            x: LengthPercentage::Px(0.0),
            y: LengthPercentage::Px(0.0),
            z: 10.0,
        };
        combo.set_translate(Some(Translate {
            x: LengthPercentage::Px(100.0),
            y: LengthPercentage::Px(0.0),
            z: 0.0,
        }));
        combo.set_rotate(Some(Rotate::z(90.0)));
        combo.set_scale(Some(Scale {
            x: 2.0,
            y: 3.0,
            z: 1.0,
        }));
        combo.effects_mut().transform = Arc::new([TransformOperation::Translate(
            LengthPercentage::Px(5.0),
            LengthPercentage::ZERO,
        )]);
        let m = combo
            .transform_about_origin(RectF::new(0.0, 0.0, 100.0, 100.0))
            .unwrap();
        // Point (1, 2, 0): -origin -> (1, 2, -10); transform -> (6, 2, -10); scale -> (12, 6, -10);
        // rotateZ(90) -> (-6, 12, -10); translate -> (94, 12, -10); +origin -> (94, 12, 0).
        let pt = m.map_point_4d([1.0, 2.0, 0.0, 1.0]);
        assert!((pt[0] - 94.0).abs() < 1e-6 && (pt[1] - 12.0).abs() < 1e-6 && pt[2].abs() < 1e-6);

        // `perspective: 0px` clamps matrix distance to 1px without modifying the computed value.
        let mut p0 = ComputedStyle::initial();
        p0.rare_mut().perspective = Some(0.0);
        let pm = p0
            .perspective_matrix(RectF::new(0.0, 0.0, 100.0, 50.0))
            .unwrap();
        assert_eq!(pm.rc(3, 2), -1.0);
    }

    #[test]
    fn transform_style_grouping_properties_and_size_budget() {
        assert!(std::mem::size_of::<ComputedStyle>() <= 176);
        assert!(std::mem::size_of::<EffectsData>() <= 88);

        let base = ComputedStyle::initial();
        assert_eq!(base.effects.transform_style, TransformStyle::Flat);
        assert!(!base.has_preserve_3d());
        assert!(!base.preserves_3d());

        let mut p3d = base.clone();
        p3d.display = Display::Block;
        p3d.effects_mut().transform_style = TransformStyle::Preserve3d;
        assert_ne!(base, p3d);
        assert!(p3d.has_preserve_3d());
        assert!(p3d.preserves_3d());
        assert!(p3d.is_stacking_context());
        assert!(p3d.contains_fixed_position_objects(false));

        // Non-atomic inline does not preserve 3D or establish stacking/containing block.
        let mut inline_p3d = p3d.clone();
        inline_p3d.display = Display::Inline;
        assert!(inline_p3d.has_preserve_3d());
        assert!(!inline_p3d.preserves_3d());
        assert!(!inline_p3d.is_stacking_context());
        assert!(!inline_p3d.contains_fixed_position_objects(false));

        // Every CSS Transforms 2 §6.2 grouping property flattens used value
        // while keeping computed `preserve-3d`, stacking context, and fixed CB.
        type GroupingCase = (&'static str, fn(&mut ComputedStyle));
        let grouping_cases: [GroupingCase; 11] = [
            ("overflow-x: hidden", |s| s.overflow_x = Overflow::Hidden),
            ("overflow-y: clip", |s| s.overflow_y = Overflow::Clip),
            ("opacity: 0.5", |s| s.opacity = 0.5),
            ("filter", |s| {
                s.rare_mut().filter = Arc::new([FilterFunction::Blur(1.0)]);
            }),
            ("backdrop-filter", |s| {
                s.rare_mut().backdrop_filter = Arc::new([FilterFunction::Blur(1.0)]);
            }),
            ("clip-path", |s| {
                s.rare_mut().clip_path = ClipPath::Box(GeometryBox::BorderBox);
            }),
            ("mask", |s| {
                s.masks_mut().image = Arc::new([BackgroundImage::Url("a.png".into())]);
            }),
            ("clip on abspos", |s| {
                s.position = Position::Absolute;
                s.rare_mut().clip = Some([Some(0.0), Some(10.0), Some(10.0), Some(0.0)]);
            }),
            ("mix-blend-mode", |s| {
                s.rare_mut().mix_blend_mode = BlendMode::Multiply;
            }),
            ("isolation: isolate", |s| {
                s.rare_mut().isolation = Isolation::Isolate;
            }),
            ("contain: paint", |s| {
                s.rare_mut().contain = Contain::PAINT;
            }),
        ];
        for (name, apply) in grouping_cases {
            let mut s = p3d.clone();
            apply(&mut s);
            assert!(
                s.has_preserve_3d(),
                "{name}: computed value stays preserve-3d"
            );
            assert!(s.forces_flat_transform_style(), "{name}: forces flat");
            assert!(!s.preserves_3d(), "{name}: used value is flat");
            assert!(s.is_stacking_context(), "{name}: keeps stacking context");
            assert!(
                s.contains_fixed_position_objects(false),
                "{name}: keeps containing block"
            );
        }

        // So does a `will-change` that names one of these, but not what only
        // makes a stacking context.
        for (effects, flat) in [
            (WillChangeEffects::FLATTENS, true),
            (WillChangeEffects::STACKING_CONTEXT, false),
        ] {
            let mut s = p3d.clone();
            s.rare_mut().will_change = will_change(effects);
            assert_eq!(s.forces_flat_transform_style(), flat, "{effects:?}");
            assert_eq!(s.preserves_3d(), !flat, "{effects:?}");
        }

        // `clip` on non-out-of-flow elements does NOT flatten `preserve-3d`.
        let mut static_clip = p3d.clone();
        static_clip.rare_mut().clip = Some([Some(0.0), Some(10.0), Some(10.0), Some(0.0)]);
        assert!(static_clip.preserves_3d());

        // `contain: paint` on a table row (where paint containment does not apply)
        // does not flatten `preserve-3d`.
        let mut row_paint = p3d.clone();
        row_paint.display = Display::Table(TableDisplay::Row);
        row_paint.rare_mut().contain = Contain::PAINT;
        assert!(row_paint.preserves_3d());
    }

    fn will_change(effects: WillChangeEffects) -> Option<Arc<WillChange>> {
        Some(Arc::new(WillChange {
            names: Arc::new([]),
            effects,
        }))
    }

    /// What each effect of `will-change` does, and nothing more: a stacking
    /// context, the containing block of the absolute boxes in it, and of
    /// the fixed ones; to a block, the root element's, a table row's and a
    /// non-atomic inline box.
    #[test]
    fn will_change_does_what_its_effects_say() {
        use WillChangeEffects as Effects;
        let block = Display::Block;
        let row = Display::Table(TableDisplay::Row);
        let inline = Display::Inline;
        let (root, not_root) = (true, false);
        let none = (false, false, false);
        for (effects, display, is_root, expected) in [
            (Effects::NONE, block, not_root, none),
            (
                Effects::STACKING_CONTEXT,
                block,
                not_root,
                (true, false, false),
            ),
            (Effects::TRANSFORM, block, not_root, (false, true, true)),
            (Effects::TRANSFORM, block, root, (false, true, true)),
            (Effects::TRANSFORM, row, not_root, (false, true, true)),
            (Effects::TRANSFORM, inline, not_root, none),
            (Effects::FILTER, block, not_root, (false, true, true)),
            (Effects::FILTER, block, root, none),
            (Effects::FILTER, inline, not_root, (false, true, true)),
            (Effects::CONTAIN, block, not_root, (false, true, true)),
            (Effects::CONTAIN, block, root, (false, true, true)),
            (Effects::CONTAIN, row, not_root, none),
            (Effects::CONTAIN, inline, not_root, none),
            (Effects::POSITION, block, not_root, (false, true, false)),
            (Effects::POSITION, inline, not_root, (false, true, false)),
            (Effects::Z_INDEX, block, not_root, none),
            (Effects::FLATTENS, block, not_root, none),
            (Effects::BACKDROP_ROOT, block, not_root, none),
        ] {
            let mut s = ComputedStyle::initial();
            s.display = display;
            s.rare_mut().will_change = will_change(effects);
            assert_eq!(
                (
                    s.is_stacking_context(),
                    s.contains_absolute_position_objects(is_root),
                    s.contains_fixed_position_objects(is_root)
                ),
                expected,
                "{effects:?} of {display:?}, root: {is_root}"
            );
        }
        // All of what is asked for, not some.
        let mut s = ComputedStyle::initial();
        s.rare_mut().will_change = will_change(Effects::FILTER);
        assert!(s.will_change(Effects::FILTER));
        assert!(!s.will_change(Effects::FILTER.union(Effects::CONTAIN)));
    }

    /// What is mixed with what is under it is a stacking context; a
    /// background is mixed if a layer of it is, not for a mode of no layer's.
    #[test]
    fn what_is_mixed_is_a_stacking_context() {
        let mut s = ComputedStyle::initial();
        assert!(!s.has_blend_mode() && !s.has_background_blend_mode());
        s.rare_mut().mix_blend_mode = BlendMode::Hue;
        assert!(s.has_blend_mode() && s.is_stacking_context());
        let mut s = ComputedStyle::initial();
        let image = BackgroundImage::Url("https://a.test/a.png".into());
        let modes: Arc<[BlendMode]> = Arc::new([BlendMode::Normal, BlendMode::Hue]);
        let backgrounds = s.backgrounds_mut();
        backgrounds.background_image = Arc::new([image.clone()]);
        backgrounds.background_blend_mode = modes;
        assert!(!s.has_background_blend_mode());
        s.backgrounds_mut().background_image = Arc::new([image.clone(), image]);
        assert!(s.has_background_blend_mode() && !s.is_stacking_context());
    }
}
