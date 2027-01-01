//! Animating computed values (web-animations 1, "Animation types";
//! css-values 4, "Combining Values"; Blink's `CSSInterpolationType`s):
//! each longhand's animation type, whether two styles have the same value
//! of it, and the value at a progress between them.
//!
//! Values are interpolated as computed: lengths in px, percentages kept
//! (a mix of both is a `calc()`), `currentcolor` resolved against each
//! style's own `color`. A pair that can't be interpolated (`auto` and a
//! length, say) is animated as a discrete step: the first value before
//! 50%, the second from then on.

use std::sync::Arc;

use base::numerics::{clamp_floor, clamp_round, f32_from_f64};
use computed_style::{
    BackgroundSize, BoxShadow, ColorSpace, ComputedColor, ComputedCustomValue, ComputedStyle,
    CornerRadius, CustomTransformOp, FlexBasis, HueInterpolationMethod, LengthPercentage,
    LengthPercentageOrAuto, LineHeight, MaxSize, PositionComponent, Size, StyleColor, SvgPaint,
    TransformFunctionKind, TransformOperation, TypedCustomValue, VariableValue, VerticalAlign,
    Visibility,
};
use gfx::Color;

use crate::properties::LonghandId;

/// How a longhand animates (web-animations 1, "Animation types").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimationType {
    /// Never animated: `display`, and the animation properties themselves.
    NotAnimatable,
    /// A discrete step at 50%: transitions only run with
    /// `transition-behavior: allow-discrete`.
    Discrete,
    /// Interpolated as its computed value, when the two values allow it.
    ByComputedValue,
}

impl LonghandId {
    /// Its animation type: as its physical longhand's for a flow-relative
    /// one. machopo's `display` isn't animated (css-display 4 animates it
    /// specially, with `@starting-style`), nor are the grid track lists,
    /// `d` and the background images, which Chrome interpolates in only
    /// some cases.
    pub const fn animation_type(self) -> AnimationType {
        use LonghandId::*;
        match self.physical() {
            Display
            | TransitionProperty
            | TransitionDuration
            | TransitionTimingFunction
            | TransitionDelay
            | TransitionBehavior
            | AnimationDuration
            | AnimationTimingFunction
            | AnimationDelay
            | AnimationIterationCount
            | AnimationDirection
            | AnimationFillMode
            | AnimationPlayState
            | AnimationName
            | AnimationTimeline
            | AnimationRangeStart
            | AnimationRangeEnd
            // css-contain 2 / css-conditional 5: not animatable, so keyframes leave them out.
            | Contain
            | ContainerType
            | ContainerName
            // css-will-change 1: not animatable.
            | WillChange
            // css-writing-modes 4: not animatable.
            | Direction
            | UnicodeBidi => AnimationType::NotAnimatable,
            Top
            | Right
            | Bottom
            | Left
            | Width
            | Height
            | MinWidth
            | MinHeight
            | MaxWidth
            | MaxHeight
            | AspectRatio
            | ContainIntrinsicWidth
            | ContainIntrinsicHeight
            | MarginTop
            | MarginRight
            | MarginBottom
            | MarginLeft
            | PaddingTop
            | PaddingRight
            | PaddingBottom
            | PaddingLeft
            | ScrollMarginTop
            | ScrollMarginRight
            | ScrollMarginBottom
            | ScrollMarginLeft
            | ScrollPaddingTop
            | ScrollPaddingRight
            | ScrollPaddingBottom
            | ScrollPaddingLeft
            | BorderTopWidth
            | BorderRightWidth
            | BorderBottomWidth
            | BorderLeftWidth
            | BorderTopColor
            | BorderRightColor
            | BorderBottomColor
            | BorderLeftColor
            | BorderTopLeftRadius
            | BorderTopRightRadius
            | BorderBottomRightRadius
            | BorderBottomLeftRadius
            | BoxShadow
            | TextDecorationColor
            | TextDecorationThickness
            | TextUnderlineOffset
            | TextShadow
            | WebkitTextFillColor
            | WebkitTextStrokeColor
            | Filter
            | BackdropFilter
            | OutlineColor
            | OutlineWidth
            | OutlineOffset
            | OverflowClipMargin
            | BackgroundColor
            | BackgroundPositionX
            | BackgroundPositionY
            | BackgroundSize
            | WebkitMaskPositionX
            | WebkitMaskPositionY
            | MaskSize
            | Opacity
            | Transform
            | Translate
            | Scale
            | Rotate
            | TransformOrigin
            | Perspective
            | PerspectiveOrigin
            | ObjectPosition
            | Clip
            | ClipPath
            | FlexGrow
            | FlexShrink
            | FlexBasis
            | Order
            | RowGap
            | ColumnGap
            | ZIndex
            | Color
            | FontSize
            | FontWeight
            | LineHeight
            | VerticalAlign
            | LetterSpacing
            | WordSpacing
            | TabSize
            | TextIndent
            | Fill
            | FillOpacity
            | Stroke
            | StrokeOpacity
            | StrokeWidth
            | StrokeMiterlimit
            | StrokeDasharray
            | StrokeDashoffset
            | StopColor
            | StopOpacity
            | Cx
            | Cy
            | R
            | Rx
            | Ry
            | X
            | Y
            | Visibility
            | WebkitBorderHorizontalSpacing
            | WebkitBorderVerticalSpacing
            | WebkitTapHighlightColor
            | CaretColor
            | ScrollbarColor
            | TextSizeAdjust
            | FontStretch
            | FontVariationSettings
            | FontSizeAdjust
            | BorderImageSlice
            | BorderImageWidth
            | BorderImageOutset => AnimationType::ByComputedValue,
            _ => AnimationType::Discrete,
        }
    }
}

/// What [`visit`] does with a longhand's two values.
enum Op<'a> {
    /// Whether they are the same.
    Same,
    /// Whether they interpolate (rather than step).
    Interpolable,
    /// Writes the value at a progress into the style.
    Write(f64, &'a mut ComputedStyle),
}

/// Bitmask of `ComputedStyle` storage groups (`Arc` sub-structs plus inline
/// fields) that may differ between two styles. Used by transitions to skip
/// `same_value` checks for entire pointer-identical `Arc` groups.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StyleGroupMask(u16);

impl StyleGroupMask {
    pub const NONE: Self = Self(0);
    pub const INLINE: Self = Self(1 << 0);
    pub const BOX_DATA: Self = Self(1 << 1);
    pub const SURROUND: Self = Self(1 << 2);
    pub const BORDER: Self = Self(1 << 3);
    pub const FLEX: Self = Self(1 << 4);
    pub const EFFECTS: Self = Self(1 << 5);
    pub const FONT: Self = Self(1 << 6);
    pub const BACKGROUNDS: Self = Self(1 << 7);
    pub const RARE: Self = Self(1 << 8);
    pub const RARE_INHERITED: Self = Self(1 << 9);
    pub const SVG: Self = Self(1 << 10);
    pub const SVG_NON_INHERITED: Self = Self(1 << 11);
    pub const VARIABLES: Self = Self(1 << 12);

    #[inline]
    pub fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    #[inline]
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[inline]
    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }
}

/// Returns a bitmask of `ComputedStyle` storage groups that may hold a
/// different animatable property value between `a` and `b`. Groups whose
/// `Arc` pointers match are guaranteed identical for every property in that
/// group.
#[inline]
pub fn diff_groups(a: &ComputedStyle, b: &ComputedStyle) -> StyleGroupMask {
    if std::ptr::eq(a, b) {
        return StyleGroupMask::NONE;
    }
    let mut mask = 0u16;
    if a.position != b.position
        || a.float != b.float
        || a.clear != b.clear
        || a.background_color != b.background_color
        || a.text_decoration_line != b.text_decoration_line
        || a.opacity != b.opacity
        || a.overflow_x != b.overflow_x
        || a.overflow_y != b.overflow_y
        || a.color != b.color
        || a.line_height != b.line_height
        || a.text_align != b.text_align
        || a.white_space_collapse != b.white_space_collapse
        || a.text_wrap_mode != b.text_wrap_mode
        || a.text_transform != b.text_transform
        || a.text_overflow != b.text_overflow
        || a.appearance != b.appearance
        || a.visibility != b.visibility
        || a.pointer_events != b.pointer_events
        || a.table_layout != b.table_layout
    {
        mask |= StyleGroupMask::INLINE.0;
    }
    #[inline]
    fn arc_ne<T: PartialEq>(x: &Arc<T>, y: &Arc<T>) -> bool {
        !Arc::ptr_eq(x, y) && x != y
    }
    if arc_ne(&a.box_data, &b.box_data) {
        mask |= StyleGroupMask::BOX_DATA.0;
    }
    if arc_ne(&a.surround, &b.surround) {
        mask |= StyleGroupMask::SURROUND.0;
    }
    if arc_ne(&a.border, &b.border) {
        mask |= StyleGroupMask::BORDER.0;
    }
    if arc_ne(&a.flex, &b.flex) {
        mask |= StyleGroupMask::FLEX.0;
    }
    if arc_ne(&a.effects, &b.effects) {
        mask |= StyleGroupMask::EFFECTS.0;
    }
    if arc_ne(&a.font, &b.font) {
        mask |= StyleGroupMask::FONT.0;
    }
    if arc_ne(&a.backgrounds, &b.backgrounds) {
        mask |= StyleGroupMask::BACKGROUNDS.0;
    }
    if arc_ne(&a.rare, &b.rare) {
        mask |= StyleGroupMask::RARE.0;
    }
    if arc_ne(&a.rare_inherited, &b.rare_inherited) {
        mask |= StyleGroupMask::RARE_INHERITED.0;
    }
    if arc_ne(&a.svg, &b.svg) {
        mask |= StyleGroupMask::SVG.0;
    }
    if arc_ne(&a.svg_non_inherited, &b.svg_non_inherited) {
        mask |= StyleGroupMask::SVG_NON_INHERITED.0;
    }
    if !a.variables.same_map(&b.variables)
        || (!Arc::ptr_eq(&a.rare, &b.rare)
            && !a
                .non_inherited_variables()
                .same_map(b.non_inherited_variables()))
    {
        mask |= StyleGroupMask::VARIABLES.0;
    }
    StyleGroupMask(mask)
}

/// Which `ComputedStyle` storage group holds the computed value of `id`.
/// Exhaustive over all physical `LonghandId`s so newly added properties must
/// be classified alongside [`visit`].
#[inline]
pub const fn style_group(id: LonghandId) -> StyleGroupMask {
    use LonghandId::*;
    match id.physical() {
        crate::properties::logical_longhands!() => panic!("mapped to a physical longhand"),
        // Non-animatable or constant-value properties never differ for transitions.
        Display
        | Direction
        | UnicodeBidi
        | Contain
        | ContainerType
        | ContainerName
        | WillChange
        | TransitionProperty
        | TransitionDuration
        | TransitionTimingFunction
        | TransitionDelay
        | TransitionBehavior
        | AnimationDuration
        | AnimationTimingFunction
        | AnimationDelay
        | AnimationIterationCount
        | AnimationDirection
        | AnimationFillMode
        | AnimationPlayState
        | AnimationName
        | AnimationTimeline
        | AnimationRangeStart
        | AnimationRangeEnd => StyleGroupMask::NONE,

        Position | Float | Clear | BackgroundColor | TextDecorationLine | Opacity | OverflowX
        | OverflowY | Color | LineHeight | TextAlign | WhiteSpaceCollapse | TextWrapMode
        | TextTransform | TextOverflow | Appearance | Visibility | PointerEvents | TableLayout => {
            StyleGroupMask::INLINE
        }

        BoxSizing | Width | Height | MinWidth | MinHeight | MaxWidth | MaxHeight | ZIndex
        | VerticalAlign => StyleGroupMask::BOX_DATA,

        Top | Right | Bottom | Left | MarginTop | MarginRight | MarginBottom | MarginLeft
        | PaddingTop | PaddingRight | PaddingBottom | PaddingLeft => StyleGroupMask::SURROUND,

        BorderTopWidth | BorderRightWidth | BorderBottomWidth | BorderLeftWidth
        | BorderTopStyle | BorderRightStyle | BorderBottomStyle | BorderLeftStyle
        | BorderTopColor | BorderRightColor | BorderBottomColor | BorderLeftColor => {
            StyleGroupMask::BORDER
        }

        FlexDirection | FlexWrap | FlexGrow | FlexShrink | FlexBasis | Order | JustifyContent
        | AlignContent | AlignItems | AlignSelf | RowGap | ColumnGap | JustifyItems
        | JustifySelf => StyleGroupMask::FLEX,

        BoxShadow | Transform | Translate | Scale | Rotate | TransformOrigin | TransformBox
        | BackfaceVisibility | TransformStyle => StyleGroupMask::EFFECTS,

        FontFamily
        | FontSize
        | FontWeight
        | FontStyle
        | FontStretch
        | FontVariantLigatures
        | FontVariantNumeric
        | FontVariantEastAsian
        | FontVariantCaps
        | FontVariantAlternates
        | FontVariantPosition
        | FontVariantEmoji
        | FontSizeAdjust
        | FontLanguageOverride
        | WebkitLocale
        | FontKerning
        | FontOpticalSizing
        | FontFeatureSettings
        | FontVariationSettings
        | FontSynthesisWeight
        | FontSynthesisStyle
        | FontSynthesisSmallCaps
        | TextRendering
        | WebkitFontSmoothing => StyleGroupMask::FONT,

        BackgroundImage | BackgroundPositionX | BackgroundPositionY | BackgroundSize
        | BackgroundRepeat | BackgroundAttachment | BackgroundClip | BackgroundOrigin
        | BackgroundBlendMode => StyleGroupMask::BACKGROUNDS,

        Content
        | CounterReset
        | CounterIncrement
        | CounterSet
        | BorderTopLeftRadius
        | BorderTopRightRadius
        | BorderBottomRightRadius
        | BorderBottomLeftRadius
        | OutlineColor
        | OutlineStyle
        | OutlineWidth
        | OutlineOffset
        | TextDecorationStyle
        | TextDecorationColor
        | TextDecorationThickness
        | Filter
        | BackdropFilter
        | Isolation
        | MixBlendMode
        | ObjectFit
        | ObjectPosition
        | Perspective
        | PerspectiveOrigin
        | AspectRatio
        | ContentVisibility
        | ContainIntrinsicWidth
        | ContainIntrinsicHeight
        | Clip
        | ClipPath
        | WebkitBoxOrient
        | WebkitBoxDirection
        | WebkitBoxPack
        | WebkitBoxAlign
        | WebkitBoxFlex
        | WebkitBoxOrdinalGroup
        | WebkitLineClamp
        | GridTemplateColumns
        | GridTemplateRows
        | GridAutoColumns
        | GridAutoRows
        | GridAutoFlow
        | GridTemplateAreas
        | GridRowStart
        | GridRowEnd
        | GridColumnStart
        | GridColumnEnd
        | Resize
        | TouchAction
        | ScrollBehavior
        | OverflowAnchor
        | OverflowClipMargin
        | ScrollMarginTop
        | ScrollMarginRight
        | ScrollMarginBottom
        | ScrollMarginLeft
        | ScrollPaddingTop
        | ScrollPaddingRight
        | ScrollPaddingBottom
        | ScrollPaddingLeft
        | OverscrollBehaviorX
        | OverscrollBehaviorY
        | ScrollbarWidth
        | ScrollbarGutter
        | BorderImageSource
        | BorderImageSlice
        | MaskImage
        | WebkitMaskPositionX
        | WebkitMaskPositionY
        | MaskSize
        | MaskRepeat
        | MaskOrigin
        | MaskClip
        | MaskComposite
        | MaskMode
        | BorderImageWidth
        | BorderImageOutset
        | BorderImageRepeat => StyleGroupMask::RARE,

        TextUnderlineOffset
        | TextUnderlinePosition
        | TextDecorationSkipInk
        | TextShadow
        | WebkitTextFillColor
        | WebkitTextStrokeWidth
        | WebkitTextStrokeColor
        | ListStyleType
        | ListStylePosition
        | ListStyleImage
        | LetterSpacing
        | WordSpacing
        | TabSize
        | TextIndent
        | WordBreak
        | OverflowWrap
        | WebkitTextSecurity
        | BorderCollapse
        | WebkitBorderHorizontalSpacing
        | WebkitBorderVerticalSpacing
        | CaptionSide
        | EmptyCells
        | ImageRendering
        | UserSelect
        | WebkitUserModify
        | Hyphens
        | ForcedColorAdjust
        | PrintColorAdjust
        | ColorScheme
        | WebkitTapHighlightColor
        | CaretColor
        | ScrollbarColor
        | TextSizeAdjust
        | Cursor => StyleGroupMask::RARE_INHERITED,

        Fill | FillOpacity | FillRule | ClipRule | Stroke | StrokeOpacity | StrokeWidth
        | StrokeLinecap | StrokeLinejoin | StrokeMiterlimit | StrokeDasharray
        | StrokeDashoffset | TextAnchor => StyleGroupMask::SVG,

        StopColor | StopOpacity | Cx | Cy | R | Rx | Ry | X | Y | D => {
            StyleGroupMask::SVG_NON_INHERITED
        }
    }
}

const PHYSICAL_ANIMATABLE_COUNT: usize = {
    let mut count = 0usize;
    let mut i = 0usize;
    while i < LonghandId::ALL.len() {
        let id = LonghandId::ALL[i];
        if !id.is_logical() && !matches!(id.animation_type(), AnimationType::NotAnimatable) {
            count = count.saturating_add(1);
        }
        i = i.saturating_add(1);
    }
    count
};

const PHYSICAL_ANIMATABLE_TABLE: [(LonghandId, StyleGroupMask); PHYSICAL_ANIMATABLE_COUNT] = {
    let mut out = [(LonghandId::Display, StyleGroupMask::NONE); PHYSICAL_ANIMATABLE_COUNT];
    let mut i = 0usize;
    let mut dst = 0usize;
    while i < LonghandId::ALL.len() {
        let id = LonghandId::ALL[i];
        if !id.is_logical() && !matches!(id.animation_type(), AnimationType::NotAnimatable) {
            out[dst] = (id, style_group(id));
            dst = dst.saturating_add(1);
        }
        i = i.saturating_add(1);
    }
    out
};

/// All physical animatable longhands in [`LonghandId::ALL`] order paired with
/// their [`StyleGroupMask`]. Precomputed at compile time so
/// `transition-property: all` avoids mapping logical longhands and checking
/// `animation_type` per element without any process-wide mutable static.
#[inline]
pub const fn physical_animatable_all() -> &'static [(LonghandId, StyleGroupMask)] {
    &PHYSICAL_ANIMATABLE_TABLE
}

/// Whether `a` and `b` have the same computed value of `id`.
pub fn same_value(id: LonghandId, a: &ComputedStyle, b: &ComputedStyle) -> bool {
    visit(id, a, b, Op::Same)
}

/// Whether `id`'s values in `from` and `to` interpolate: `false` for a
/// discrete step (one not animated by computed value, or a pair that
/// can't be mixed).
pub fn interpolable(id: LonghandId, from: &ComputedStyle, to: &ComputedStyle) -> bool {
    visit(id, from, to, Op::Interpolable)
}

/// Sets `id` in `out` to its value at `progress` from `from` to `to`
/// (outside 0 to 1 too, as an easing function's output can be), clamped
/// to the values the property takes; a discrete step if they don't
/// interpolate.
pub fn interpolate(
    id: LonghandId,
    from: &ComputedStyle,
    to: &ComputedStyle,
    progress: f64,
    out: &mut ComputedStyle,
) {
    visit(id, from, to, Op::Write(progress, out));
}

/// Whether two computed custom property values are equal.
#[inline]
pub fn same_custom_value(a: Option<&VariableValue>, b: Option<&VariableValue>) -> bool {
    a == b
}

/// Whether two computed custom property values can interpolate smoothly (as
/// opposed to stepping discretely at 50%).
pub fn interpolable_custom_value(
    from: Option<&VariableValue>,
    to: Option<&VariableValue>,
    from_style: &ComputedStyle,
    to_style: &ComputedStyle,
) -> bool {
    let (Some(VariableValue::Typed(a)), Some(VariableValue::Typed(b))) = (from, to) else {
        return false;
    };
    let cx = Context {
        from: &from_style.color,
        to: &to_style.color,
    };
    animate_computed_custom_value(&a.value, &b.value, 0.5, cx).is_some()
}

/// Interpolates two computed custom property values at `progress`, falling
/// back to a discrete 50% step when the pair cannot interpolate smoothly
/// (`Raw`, `None`, `<custom-ident>`, `<url>`, `<image>`, mismatched syntax
/// branches, or mismatched list lengths).
pub fn interpolate_custom_value(
    from: Option<&VariableValue>,
    to: Option<&VariableValue>,
    progress: f64,
    from_style: &ComputedStyle,
    to_style: &ComputedStyle,
) -> Option<VariableValue> {
    let discrete = || {
        if progress < 0.5 {
            from.cloned()
        } else {
            to.cloned()
        }
    };
    let (Some(VariableValue::Typed(a)), Some(VariableValue::Typed(b))) = (from, to) else {
        return discrete();
    };
    let cx = Context {
        from: &from_style.color,
        to: &to_style.color,
    };
    match animate_computed_custom_value(&a.value, &b.value, progress, cx) {
        Some(value) => {
            let css = crate::property_registry::serialize_computed_custom_value(&value);
            Some(VariableValue::Typed(Arc::new(TypedCustomValue::new(
                value, css,
            ))))
        }
        None => discrete(),
    }
}

#[inline]
fn normalize_zero_f32(v: f32) -> f32 {
    if v == 0.0 { 0.0 } else { v }
}

fn promoted_transform_kind(op: &TransformOperation) -> TransformFunctionKind {
    use TransformFunctionKind as K;
    match op {
        TransformOperation::Translate(..) => K::Translate,
        TransformOperation::Translate3d(..) => K::Translate3d,
        TransformOperation::Scale(..) => K::Scale,
        TransformOperation::Scale3d(..) => K::Scale3d,
        TransformOperation::Rotate(_) => K::Rotate,
        TransformOperation::Rotate3d(..) => K::Rotate3d,
        TransformOperation::Skew(..) => K::Skew,
        TransformOperation::SkewX(_) => K::SkewX,
        TransformOperation::SkewY(_) => K::SkewY,
        TransformOperation::Perspective(_) => K::Perspective,
        TransformOperation::Matrix(_) => K::Matrix,
        TransformOperation::Matrix3d(_) | TransformOperation::Interpolated { .. } => K::Matrix3d,
    }
}

fn combine_transform_kind(
    a: TransformFunctionKind,
    b: TransformFunctionKind,
    op: &TransformOperation,
) -> TransformFunctionKind {
    if a == b {
        a
    } else {
        promoted_transform_kind(op)
    }
}

fn blended_matrix_to_custom_op(blended: gfx::Transform) -> CustomTransformOp {
    if blended.is_2d() {
        let m = blended.to_2d_f64();
        CustomTransformOp {
            kind: TransformFunctionKind::Matrix,
            op: TransformOperation::Matrix([
                f32_from_f64(m[0]),
                f32_from_f64(m[1]),
                f32_from_f64(m[2]),
                f32_from_f64(m[3]),
                f32_from_f64(m[4]),
                f32_from_f64(m[5]),
            ]),
        }
    } else {
        CustomTransformOp {
            kind: TransformFunctionKind::Matrix3d,
            op: TransformOperation::Matrix3d(Box::new(blended.0)),
        }
    }
}

fn animate_custom_transform_op(
    a: &CustomTransformOp,
    b: &CustomTransformOp,
    progress: f64,
    cx: Context<'_>,
) -> Option<CustomTransformOp> {
    if same_primitive(&a.op, &b.op) {
        if matches!(
            (&a.op, &b.op),
            (
                TransformOperation::Matrix(_) | TransformOperation::Matrix3d(_),
                TransformOperation::Matrix(_) | TransformOperation::Matrix3d(_),
            )
        ) {
            let zero = gfx::SizeF::default();
            let blended = gfx::Transform::blend(&a.op.matrix(zero), &b.op.matrix(zero), progress)?;
            return Some(blended_matrix_to_custom_op(blended));
        }
        let op = a.op.animate(&b.op, progress, cx)?;
        let kind = combine_transform_kind(a.kind, b.kind, &op);
        return Some(CustomTransformOp { kind, op });
    }
    if depends_on_box(&a.op) || depends_on_box(&b.op) {
        return None;
    }
    let zero = gfx::SizeF::default();
    let blended = gfx::Transform::blend(&a.op.matrix(zero), &b.op.matrix(zero), progress)?;
    Some(blended_matrix_to_custom_op(blended))
}

fn animate_custom_transform_list(
    a: &[CustomTransformOp],
    b: &[CustomTransformOp],
    progress: f64,
    cx: Context<'_>,
) -> Option<Arc<[CustomTransformOp]>> {
    if a.is_empty() && b.is_empty() {
        return Some(Arc::from([]));
    }
    let shorter = a.len().min(b.len());
    let prefix = match (0..shorter).find(|&i| !same_primitive(&a[i].op, &b[i].op)) {
        Some(i) => i,
        None if a
            .iter()
            .chain(b.iter())
            .skip(shorter)
            .all(|item| identity_of(&item.op).is_some()) =>
        {
            a.len().max(b.len())
        }
        None => shorter,
    };
    let mut out = Vec::with_capacity(prefix.saturating_add(1));
    for i in 0..prefix {
        let (left, right) = match (a.get(i), b.get(i)) {
            (Some(x), Some(y)) => (x.clone(), y.clone()),
            (Some(x), None) => (
                x.clone(),
                CustomTransformOp {
                    kind: x.kind,
                    op: identity_of(&x.op)?,
                },
            ),
            (None, Some(y)) => (
                CustomTransformOp {
                    kind: y.kind,
                    op: identity_of(&y.op)?,
                },
                y.clone(),
            ),
            (None, None) => unreachable!("prefix stays within longer transform list"),
        };
        out.push(animate_custom_transform_op(&left, &right, progress, cx)?);
    }
    let rest_a = a.get(prefix..).unwrap_or(&[]);
    let rest_b = b.get(prefix..).unwrap_or(&[]);
    if !rest_a.is_empty() || !rest_b.is_empty() {
        if rest_a
            .iter()
            .chain(rest_b.iter())
            .any(|item| depends_on_box(&item.op))
        {
            return None;
        }
        let zero = gfx::SizeF::default();
        let mut ma = gfx::Transform::IDENTITY;
        for item in rest_a {
            ma = ma.then(&item.op.matrix(zero));
        }
        let mut mb = gfx::Transform::IDENTITY;
        for item in rest_b {
            mb = mb.then(&item.op.matrix(zero));
        }
        let blended = gfx::Transform::blend(&ma, &mb, progress)?;
        out.push(blended_matrix_to_custom_op(blended));
    }
    Some(out.into())
}

fn animate_computed_custom_value(
    a: &ComputedCustomValue,
    b: &ComputedCustomValue,
    progress: f64,
    cx: Context<'_>,
) -> Option<ComputedCustomValue> {
    use ComputedCustomValue as V;
    match (a, b) {
        (V::Length(x), V::Length(y)) => {
            Some(V::Length(normalize_zero_f32(x.animate(y, progress, cx)?)))
        }
        (V::Number(x), V::Number(y)) => {
            Some(V::Number(normalize_zero_f32(x.animate(y, progress, cx)?)))
        }
        (V::Percentage(x), V::Percentage(y)) => Some(V::Percentage(normalize_zero_f32(
            x.animate(y, progress, cx)?,
        ))),
        (V::LengthPercentage(x), V::LengthPercentage(y)) => {
            Some(V::LengthPercentage(x.animate(y, progress, cx)?))
        }
        (V::Color(x), V::Color(y)) => Some(V::Color(x.animate(y, progress, cx)?)),
        (V::Integer(x), V::Integer(y)) => Some(V::Integer(x.animate(y, progress, cx)?)),
        (V::Angle(x), V::Angle(y)) => {
            Some(V::Angle(normalize_zero_f32(x.animate(y, progress, cx)?)))
        }
        (V::Time(x), V::Time(y)) => Some(V::Time(normalize_zero_f32(x.animate(y, progress, cx)?))),
        (V::Resolution(x), V::Resolution(y)) => Some(V::Resolution(normalize_zero_f32(
            x.animate(y, progress, cx)?.max(0.0),
        ))),
        (V::TransformFunction(x), V::TransformFunction(y)) => Some(V::TransformFunction(
            animate_custom_transform_op(x, y, progress, cx)?,
        )),
        (V::TransformList(x), V::TransformList(y)) => Some(V::TransformList(
            animate_custom_transform_list(x, y, progress, cx)?,
        )),
        (V::SpaceList(x), V::SpaceList(y)) if x.len() == y.len() => {
            let mut items = Vec::with_capacity(x.len());
            for (xi, yi) in x.iter().zip(y.iter()) {
                items.push(animate_computed_custom_value(xi, yi, progress, cx)?);
            }
            Some(V::SpaceList(items.into()))
        }
        (V::CommaList(x), V::CommaList(y)) if x.len() == y.len() => {
            let mut items = Vec::with_capacity(x.len());
            for (xi, yi) in x.iter().zip(y.iter()) {
                items.push(animate_computed_custom_value(xi, yi, progress, cx)?);
            }
            Some(V::CommaList(items.into()))
        }
        _ => None,
    }
}

/// The colors `currentcolor` stands for in each style.
#[derive(Clone, Copy)]
struct Context<'a> {
    from: &'a ComputedColor,
    to: &'a ComputedColor,
}

/// A computed value that interpolates with another: `None` if the pair
/// can't (it then steps).
trait Animate: Sized {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self>;
}

/// A value that is only ever a discrete step.
trait Discrete {}

impl<T: Discrete> Animate for T {
    fn animate(&self, _: &Self, _: f64, _: Context<'_>) -> Option<Self> {
        None
    }
}

macro_rules! discrete {
    ($($ty:ty),* $(,)?) => { $(impl Discrete for $ty {})* };
}

discrete!(
    computed_style::Cursor,
    computed_style::BoxSizing,
    computed_style::Position,
    computed_style::Float,
    computed_style::Clear,
    computed_style::Content,
    Arc<[computed_style::CounterReset]>,
    Arc<[computed_style::CounterChange]>,
    computed_style::ListStyleType,
    computed_style::ListStylePosition,
    computed_style::BorderStyle,
    computed_style::OutlineStyle,
    Arc<[computed_style::BackgroundImage]>,
    Arc<
        [(
            computed_style::BackgroundRepeat,
            computed_style::BackgroundRepeat
        )],
    >,
    Arc<[computed_style::BackgroundAttachment]>,
    Arc<[computed_style::BackgroundBox]>,
    Arc<[computed_style::BackgroundClip]>,
    Arc<[computed_style::BlendMode]>,
    Arc<[computed_style::CoordBox]>,
    Arc<[computed_style::MaskClip]>,
    Arc<[computed_style::CompositingOperator]>,
    Arc<[computed_style::MaskMode]>,
    computed_style::TextDecorationLine,
    computed_style::TextDecorationStyle,
    computed_style::TextUnderlinePosition,
    computed_style::TextDecorationSkipInk,
    computed_style::Isolation,
    computed_style::BlendMode,
    computed_style::Overflow,
    computed_style::FlexDirection,
    computed_style::FlexWrap,
    computed_style::ContentAlignment,
    computed_style::ItemAlignment,
    Option<computed_style::ItemAlignment>,
    computed_style::TrackList,
    Option<Arc<computed_style::GridTemplateAreas>>,
    Arc<[computed_style::TrackSize]>,
    computed_style::GridAutoFlow,
    computed_style::GridLine,
    Arc<[computed_style::FontFamily]>,
    computed_style::FontStyle,
    computed_style::TextAlign,
    computed_style::Direction,
    computed_style::UnicodeBidi,
    computed_style::WhiteSpaceCollapse,
    computed_style::TextWrapMode,
    computed_style::TextTransform,
    computed_style::TextOverflow,
    computed_style::Appearance,
    computed_style::TextSecurity,
    computed_style::WordBreak,
    computed_style::OverflowWrap,
    gfx::FillRule,
    computed_style::StrokeLinecap,
    computed_style::StrokeLinejoin,
    computed_style::TextAnchor,
    Option<Arc<[computed_style::PathSegment]>>,
    computed_style::PointerEvents,
    computed_style::Display,
    computed_style::BorderCollapse,
    computed_style::TableLayout,
    computed_style::CaptionSide,
    computed_style::EmptyCells,
    computed_style::ImageRendering,
    computed_style::UserSelect,
    computed_style::UserModify,
    computed_style::Hyphens,
    computed_style::ForcedColorAdjust,
    computed_style::PrintColorAdjust,
    computed_style::TouchAction,
    computed_style::ColorScheme,
    computed_style::TextRendering,
    computed_style::FontSmoothing,
    computed_style::Resize,
    computed_style::ScrollBehavior,
    computed_style::OverflowAnchor,
    computed_style::OverscrollBehavior,
    computed_style::ScrollbarWidth,
    computed_style::ScrollbarGutter,
    Option<Arc<computed_style::WillChange>>,
    computed_style::FontVariantLigatures,
    computed_style::FontVariantNumeric,
    computed_style::FontVariantEastAsian,
    computed_style::FontVariantCaps,
    computed_style::FontVariantAlternates,
    computed_style::FontVariantPosition,
    computed_style::FontVariantEmoji,
    computed_style::FontKerning,
    Option<Arc<str>>,
    Arc<[computed_style::FontFeatureSetting]>,
    bool,
    computed_style::BackgroundImage,
    (
        computed_style::BorderImageRepeat,
        computed_style::BorderImageRepeat
    ),
    computed_style::TransformBox,
    computed_style::BackfaceVisibility,
    computed_style::TransformStyle,
    computed_style::ObjectFit,
    computed_style::BoxOrient,
    computed_style::BoxDirection,
    computed_style::BoxPack,
    computed_style::BoxAlign,
    u32,
    Option<u32>,
    computed_style::Contain,
    computed_style::ContainerType,
    computed_style::ContainerName,
);

fn lerp(a: f64, b: f64, progress: f64) -> f64 {
    a + (b - a) * progress
}

/// From the same box's edges only (css-overflow 4, as in Gecko; Chrome takes
/// every pair in one step).
impl Animate for computed_style::OverflowClipMargin {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        if self.reference_box != other.reference_box {
            return None;
        }
        Some(Self {
            reference_box: self.reference_box,
            margin: self.margin.animate(&other.margin, progress, cx)?,
        })
    }
}

impl Animate for f32 {
    fn animate(&self, other: &Self, progress: f64, _: Context<'_>) -> Option<Self> {
        Some(f32_from_f64(lerp(
            (*self).into(),
            (*other).into(),
            progress,
        )))
    }
}

/// css-values 4: integers interpolate as numbers, rounded to the nearest
/// (halves toward positive infinity).
impl Animate for i32 {
    fn animate(&self, other: &Self, progress: f64, _: Context<'_>) -> Option<Self> {
        Some(clamp_floor(
            lerp((*self).into(), (*other).into(), progress) + 0.5,
        ))
    }
}

/// `z-index`: `auto` doesn't interpolate.
impl Animate for Option<i32> {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        match (self, other) {
            (Some(a), Some(b)) => Some(a.animate(b, progress, cx)),
            _ => None,
        }
    }
}

/// `letter-spacing`: `normal` is 0 (css-text 3), but an end stays as
/// it is (Chrome's: `normal` at 0).
impl Animate for Option<f32> {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        if self.is_none() && other.is_none() {
            return Some(None);
        }
        if progress == 0.0 {
            return Some(*self);
        }
        if progress == 1.0 {
            return Some(*other);
        }
        let (a, b) = (self.unwrap_or(0.0), other.unwrap_or(0.0));
        Some(a.animate(&b, progress, cx))
    }
}

/// `filter` (Blink's `FilterInterpolationFunctions`): function by
/// function, of the same kind in the same order, the shorter list (`none`
/// the empty one) padded with the longer's functions at their initial
/// values (filter-effects 1, "Interpolation of Filters"); each amount at
/// least 0, at most 1 where it stops there.
impl Animate for Arc<[computed_style::FilterFunction]> {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        use computed_style::FilterFunction as F;
        fn initial(function: &F) -> F {
            match function {
                F::Blur(_) => F::Blur(0.0),
                F::Brightness(_) => F::Brightness(1.0),
                F::Contrast(_) => F::Contrast(1.0),
                F::DropShadow(shadow) => F::DropShadow(computed_style::BoxShadow {
                    x: 0.0,
                    y: 0.0,
                    blur: 0.0,
                    spread: shadow.spread,
                    color: StyleColor::Rgba(Color::TRANSPARENT),
                    inset: shadow.inset,
                }),
                F::Grayscale(_) => F::Grayscale(0.0),
                F::HueRotate(_) => F::HueRotate(0.0),
                F::Invert(_) => F::Invert(0.0),
                F::Opacity(_) => F::Opacity(1.0),
                F::Saturate(_) => F::Saturate(1.0),
                F::Sepia(_) => F::Sepia(0.0),
            }
        }
        let n = self.len().max(other.len());
        (0..n)
            .map(|i| {
                let (a, b) = match (self.get(i), other.get(i)) {
                    (Some(a), Some(b)) => (a.clone(), b.clone()),
                    (Some(a), None) => (a.clone(), initial(a)),
                    (None, Some(b)) => (initial(b), b.clone()),
                    (None, None) => unreachable!("within the longer list"),
                };
                let amount =
                    |a: f32, b: f32, max: f32| Some((a.animate(&b, progress, cx)?).clamp(0.0, max));
                Some(match (a, b) {
                    (F::Blur(a), F::Blur(b)) => F::Blur(amount(a, b, f32::INFINITY)?),
                    (F::Brightness(a), F::Brightness(b)) => {
                        F::Brightness(amount(a, b, f32::INFINITY)?)
                    }
                    (F::Contrast(a), F::Contrast(b)) => F::Contrast(amount(a, b, f32::INFINITY)?),
                    (F::Saturate(a), F::Saturate(b)) => F::Saturate(amount(a, b, f32::INFINITY)?),
                    (F::Grayscale(a), F::Grayscale(b)) => F::Grayscale(amount(a, b, 1.0)?),
                    (F::Invert(a), F::Invert(b)) => F::Invert(amount(a, b, 1.0)?),
                    (F::Opacity(a), F::Opacity(b)) => F::Opacity(amount(a, b, 1.0)?),
                    (F::Sepia(a), F::Sepia(b)) => F::Sepia(amount(a, b, 1.0)?),
                    (F::HueRotate(a), F::HueRotate(b)) => {
                        F::HueRotate(a.animate(&b, progress, cx)?)
                    }
                    (F::DropShadow(a), F::DropShadow(b)) => {
                        let (a, b): (Arc<[computed_style::BoxShadow]>, Arc<[_]>) =
                            (Arc::from([a]), Arc::from([b]));
                        let shadows = a.animate(&b, progress, cx)?;
                        F::DropShadow(shadows[0].clone())
                    }
                    _ => return None,
                })
            })
            .collect()
    }
}

/// `text-underline-offset`: `auto` doesn't interpolate.
impl Animate for Option<LengthPercentage> {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        match (self, other) {
            (Some(a), Some(b)) => Some(Some(a.animate(b, progress, cx)?)),
            (None, None) => Some(None),
            _ => None,
        }
    }
}

/// `text-decoration-thickness`: lengths only (Blink's
/// `CSSTextDecorationThicknessInterpolationType` takes `auto` and
/// `from-font` as steps).
impl Animate for computed_style::TextDecorationThickness {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        use computed_style::TextDecorationThickness::Length;
        match (self, other) {
            (Length(a), Length(b)) => Some(Length(a.animate(b, progress, cx)?)),
            _ => None,
        }
    }
}

/// px plus a percentage: the mix of a length and a percentage is a
/// `calc()` of both (`0%` and `20px` make `calc(0% + 20px)`).
impl Animate for LengthPercentage {
    fn animate(&self, other: &Self, progress: f64, _: Context<'_>) -> Option<Self> {
        Some(animate_length_percentage(self, other, progress, false))
    }
}

/// `a` to `b` at `progress`; with `zero_is_length`, a zero percentage is a
/// length (`translate(10px)`'s y is `0%`, and stays a length next to one).
fn animate_length_percentage(
    a: &LengthPercentage,
    b: &LengthPercentage,
    progress: f64,
    zero_is_length: bool,
) -> LengthPercentage {
    type Lp = LengthPercentage;
    // Fast path: neither endpoint holds an expression tree.
    let parts = |v: &Lp| match v {
        Lp::Px(px) => Some((*px, 0.0, true)),
        Lp::Percent(percent) => Some((0.0, *percent, zero_is_length && *percent == 0.0)),
        Lp::Calc { px, percent, .. } => Some((*px, *percent, false)),
        Lp::Expr(_) => None,
    };
    if let (Some((a_px, a_percent, a_is_px)), Some((b_px, b_percent, b_is_px))) =
        (parts(a), parts(b))
    {
        let px = f32_from_f64(lerp(a_px.into(), b_px.into(), progress));
        let percent = f32_from_f64(lerp(a_percent.into(), b_percent.into(), progress));
        // Lengths make a length. A mix whose length comes to 0 is its
        // percentage alone, as Chrome simplifies it (`40%`, not `calc(40% +
        // 0px)`; a zero percentage stays: `calc(0% + 40px)`), which two
        // percentages always are.
        return if a_is_px && b_is_px {
            Lp::Px(px)
        } else if px == 0.0 {
            Lp::Percent(percent)
        } else {
            Lp::Calc {
                px,
                percent,
                non_negative: false,
            }
        };
    }
    if progress == 0.0 || a == b {
        return a.clone();
    }
    if progress == 1.0 {
        return b.clone();
    }
    let left =
        computed_style::CalcExprNode::from_length_percentage(a).scale(f32_from_f64(1.0 - progress));
    let right =
        computed_style::CalcExprNode::from_length_percentage(b).scale(f32_from_f64(progress));
    computed_style::CalcExprNode::sum(vec![left, right]).into_length_percentage(false)
}

impl Animate for LengthPercentageOrAuto {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        match (self, other) {
            (Self::LengthPercentage(a), Self::LengthPercentage(b)) => {
                Some(Self::LengthPercentage(a.animate(b, progress, cx)?))
            }
            _ => None,
        }
    }
}

impl Animate for MaxSize {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        if let (Some(a), Some(b)) = (self.to_length_percentage(), other.to_length_percentage()) {
            return Some(Self::from_length_percentage(a.animate(&b, progress, cx)?));
        }
        match (self, other) {
            (Self::FitContentLimit(a), Self::FitContentLimit(b)) => {
                Some(Self::fit_content_limit(a.animate(b, progress, cx)?))
            }
            _ => None,
        }
    }
}

impl Animate for Size {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        if let (Some(a), Some(b)) = (self.to_length_percentage(), other.to_length_percentage()) {
            return Some(Self::from_length_percentage(a.animate(&b, progress, cx)?));
        }
        match (self, other) {
            (Self::FitContentLimit(a), Self::FitContentLimit(b)) => {
                Some(Self::fit_content_limit(a.animate(b, progress, cx)?))
            }
            _ => None,
        }
    }
}

impl Animate for computed_style::AspectRatio {
    /// Log-space interpolation of non-degenerate ratios with matching `auto`
    /// keyword presence (css-values 4 `#combine-ratio`; Blink's
    /// `CSSAspectRatioInterpolationType`).
    fn animate(&self, other: &Self, progress: f64, _cx: Context<'_>) -> Option<Self> {
        let (has_auto, a, b) = match (*self, *other) {
            (Self::Ratio(aw, ah), Self::Ratio(bw, bh)) => (false, (aw, ah), (bw, bh)),
            (Self::AutoAndRatio(aw, ah), Self::AutoAndRatio(bw, bh)) => (true, (aw, ah), (bw, bh)),
            _ => return None,
        };
        let ratio = |(w, h): (f32, f32)| -> Option<f64> {
            if w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite() {
                let r = f64::from(w) / f64::from(h);
                (r > 0.0 && r.is_finite()).then_some(r)
            } else {
                None
            }
        };
        let (ra, rb) = (ratio(a)?, ratio(b)?);
        #[expect(
            clippy::cast_possible_truncation,
            reason = "computed aspect-ratio stores f32; overflow becomes +infinity (degenerate)"
        )]
        let value = (ra.ln() + (rb.ln() - ra.ln()) * progress).exp() as f32;
        let width = Self::normalize(value.max(0.0));
        Some(if has_auto {
            Self::AutoAndRatio(width, 1.0)
        } else {
            Self::Ratio(width, 1.0)
        })
    }
}

impl Animate for computed_style::ContainIntrinsicSize {
    /// Linear pixel interpolation (clamped to `>= 0`) when both endpoints carry
    /// a length with matching `auto` prefix (css-sizing 4 §5.1).
    fn animate(&self, other: &Self, progress: f64, _cx: Context<'_>) -> Option<Self> {
        let step =
            |a: f32, b: f32| Self::clamp_px(f32_from_f64(lerp(a.into(), b.into(), progress)));
        match (*self, *other) {
            (Self::Length(a), Self::Length(b)) => Some(Self::Length(step(a, b))),
            (Self::AutoLength(a), Self::AutoLength(b)) => Some(Self::AutoLength(step(a, b))),
            _ => None,
        }
    }
}

impl Animate for FlexBasis {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        match (self, other) {
            (Self::Size(a), Self::Size(b)) => Some(Self::Size(a.animate(b, progress, cx)?)),
            _ => None,
        }
    }
}

impl Animate for CornerRadius {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        Some(Self {
            x: self.x.animate(&other.x, progress, cx)?,
            y: self.y.animate(&other.y, progress, cx)?,
        })
    }
}

/// Each side, if every side interpolates.
fn animate_sides<T>(
    a: &computed_style::Sides<T>,
    b: &computed_style::Sides<T>,
    side: impl Fn(&T, &T) -> Option<T>,
) -> Option<computed_style::Sides<T>> {
    Some(computed_style::Sides {
        top: side(&a.top, &b.top)?,
        right: side(&a.right, &b.right)?,
        bottom: side(&a.bottom, &b.bottom)?,
        left: side(&a.left, &b.left)?,
    })
}

/// `border-image-slice`: numbers with numbers and percentages with
/// percentages, side by side, the same `fill` (Blink's
/// `CSSBorderImageLengthBoxInterpolationType` and its kin).
impl Animate for computed_style::BorderImageSlice {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        use computed_style::NumberOrPercentage::*;
        if self.fill != other.fill {
            return None;
        }
        Some(Self {
            sides: animate_sides(&self.sides, &other.sides, |a, b| match (a, b) {
                (Number(a), Number(b)) => Some(Number(a.animate(b, progress, cx)?)),
                (Percent(a), Percent(b)) => Some(Percent(a.animate(b, progress, cx)?)),
                _ => None,
            })?,
            fill: self.fill,
        })
    }
}

/// `border-image-width`: numbers with numbers, lengths and percentages
/// with lengths and percentages, side by side; `auto` only with `auto`.
impl Animate for computed_style::Sides<computed_style::BorderImageWidth> {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        use computed_style::BorderImageWidth::*;
        animate_sides(self, other, |a, b| match (a, b) {
            (Number(a), Number(b)) => Some(Number(a.animate(b, progress, cx)?)),
            (LengthPercentage(a), LengthPercentage(b)) => {
                Some(LengthPercentage(a.animate(b, progress, cx)?))
            }
            (Auto, Auto) => Some(Auto),
            _ => None,
        })
    }
}

/// `border-image-outset`: numbers with numbers, lengths with lengths.
impl Animate for computed_style::Sides<computed_style::BorderImageOutset> {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        use computed_style::BorderImageOutset::*;
        animate_sides(self, other, |a, b| match (a, b) {
            (Number(a), Number(b)) => Some(Number(a.animate(b, progress, cx)?)),
            (Px(a), Px(b)) => Some(Px(a.animate(b, progress, cx)?)),
            _ => None,
        })
    }
}

/// `font-variation-settings`: the same axes, in the same order (Chrome's),
/// each value interpolated; `normal` only steps.
impl Animate for Arc<[computed_style::FontVariationSetting]> {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        if self.len() != other.len()
            || self.is_empty()
            || self.iter().zip(other.iter()).any(|(a, b)| a.tag != b.tag)
        {
            return None;
        }
        self.iter()
            .zip(other.iter())
            .map(|(a, b)| {
                Some(computed_style::FontVariationSetting {
                    tag: a.tag,
                    value: a.value.animate(&b.value, progress, cx)?,
                })
            })
            .collect()
    }
}

/// `font-size-adjust`: numbers for the same metric; `none` and
/// `from-font` only step.
impl Animate for computed_style::FontSizeAdjust {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        use computed_style::FontSizeAdjust::Adjust;
        match (self, other) {
            (Adjust(a_metric, Some(a)), Adjust(b_metric, Some(b))) if a_metric == b_metric => {
                Some(Adjust(*a_metric, Some(a.animate(b, progress, cx)?)))
            }
            _ => None,
        }
    }
}

/// `text-size-adjust`: percentages with percentages; `auto` only steps.
impl Animate for computed_style::TextSizeAdjust {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        use computed_style::TextSizeAdjust::Percent;
        match (self, other) {
            (Percent(a), Percent(b)) => Some(Percent(a.animate(b, progress, cx)?)),
            _ => None,
        }
    }
}

/// `line-height`: numbers with numbers, lengths with lengths.
impl Animate for LineHeight {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        match (self, other) {
            (Self::Number(a), Self::Number(b)) => Some(Self::Number(a.animate(b, progress, cx)?)),
            (Self::Px(a), Self::Px(b)) => Some(Self::Px(a.animate(b, progress, cx)?)),
            _ => None,
        }
    }
}

/// `vertical-align`: lengths and percentages, `baseline` among them as
/// `0px` (Blink's `CSSLengthInterpolationType` for it).
impl Animate for VerticalAlign {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        fn length(v: &VerticalAlign) -> Option<&LengthPercentage> {
            match v {
                VerticalAlign::Length(length) => Some(length),
                VerticalAlign::Baseline => Some(&LengthPercentage::ZERO),
                _ => None,
            }
        }
        let (a, b) = (length(self)?, length(other)?);
        Some(Self::Length(a.animate(b, progress, cx)?))
    }
}

/// Colors mix with premultiplied alpha, in sRGB as Chrome does for the
/// legacy color syntaxes.
fn mix(a: Color, b: Color, progress: f64) -> Color {
    let premultiplied = |c: Color| {
        let alpha = f64::from(c.a) / 255.0;
        [
            f64::from(c.r) * alpha,
            f64::from(c.g) * alpha,
            f64::from(c.b) * alpha,
            alpha,
        ]
    };
    let (a, b) = (premultiplied(a), premultiplied(b));
    let alpha = lerp(a[3], b[3], progress).clamp(0.0, 1.0);
    if alpha == 0.0 {
        return Color::TRANSPARENT;
    }
    let channel = |i: usize| clamp_round::<u8>(lerp(a[i], b[i], progress) / alpha);
    Color {
        r: channel(0),
        g: channel(1),
        b: channel(2),
        a: clamp_round(alpha * 255.0),
    }
}

impl Animate for ComputedColor {
    fn animate(&self, other: &Self, progress: f64, _: Context<'_>) -> Option<Self> {
        match (self, other) {
            (Self::Rgba(a), Self::Rgba(b)) => Some(Self::Rgba(mix(*a, *b, progress))),
            _ => {
                // CSS Color 4 § 12: when either endpoint is non-legacy (or carries
                // `none`), default color interpolation happens in premultiplied
                // `oklab` — even at progress 0 or 1.
                let mixed = self.to_css_color().interpolate(
                    &other.to_css_color(),
                    progress,
                    ColorSpace::Oklab,
                    HueInterpolationMethod::Shorter,
                );
                Some(Self::from_css(mixed))
            }
        }
    }
}

/// `currentcolor` is its style's `color`; two of it stay the keyword
/// (and so follow `color` as it animates).
impl Animate for StyleColor {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        if *self == Self::CurrentColor && *other == Self::CurrentColor {
            return Some(Self::CurrentColor);
        }
        let a = self.resolve_computed(cx.from);
        let b = other.resolve_computed(cx.to);
        let mixed = a.animate(&b, progress, cx)?;
        Some(StyleColor::from_computed(&mixed))
    }
}

/// `caret-color`: colors interpolate as colors; `auto` steps (css-ui 4).
impl Animate for computed_style::CaretColor {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        match (self, other) {
            (Self::Color(a), Self::Color(b)) => Some(Self::Color(a.animate(b, progress, cx)?)),
            _ => None,
        }
    }
}

/// `scrollbar-color`: each of two colors as a color; `auto` steps
/// (css-scrollbars 1).
impl Animate for Option<Arc<computed_style::ScrollbarColor>> {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        let (Some(a), Some(b)) = (self, other) else {
            return None;
        };
        Some(Some(Arc::new(computed_style::ScrollbarColor {
            thumb: a.thumb.animate(&b.thumb, progress, cx)?,
            track: a.track.animate(&b.track, progress, cx)?,
        })))
    }
}

/// `fill`, `stroke`: colors interpolate, the other paints step.
impl Animate for SvgPaint {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        match (self, other) {
            (Self::Color(a), Self::Color(b)) => Some(Self::Color(a.animate(b, progress, cx)?)),
            _ => None,
        }
    }
}

/// `visibility`: `visible` all the way between 0 and 1 if either end is
/// (web-animations 1), else a step.
impl Animate for Visibility {
    fn animate(&self, other: &Self, progress: f64, _: Context<'_>) -> Option<Self> {
        if *self != Self::Visible && *other != Self::Visible {
            return None;
        }
        Some(if progress <= 0.0 {
            *self
        } else if progress >= 1.0 {
            *other
        } else {
            Self::Visible
        })
    }
}

/// `box-shadow`: shadow by shadow, the shorter list padded with
/// transparent zero shadows; one `inset` against one not steps.
impl Animate for Arc<[BoxShadow]> {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        let n = self.len().max(other.len());
        let none = |like: &BoxShadow| BoxShadow {
            x: 0.0,
            y: 0.0,
            blur: 0.0,
            spread: 0.0,
            color: StyleColor::Rgba(Color::TRANSPARENT),
            inset: like.inset,
        };
        (0..n)
            .map(|i| {
                let (a, b) = match (self.get(i), other.get(i)) {
                    (Some(a), Some(b)) => (a.clone(), b.clone()),
                    (Some(a), None) => (a.clone(), none(a)),
                    (None, Some(b)) => (none(b), b.clone()),
                    (None, None) => unreachable!("within the longer list"),
                };
                if a.inset != b.inset {
                    return None;
                }
                Some(BoxShadow {
                    x: a.x.animate(&b.x, progress, cx)?,
                    y: a.y.animate(&b.y, progress, cx)?,
                    blur: a.blur.animate(&b.blur, progress, cx)?.max(0.0),
                    spread: a.spread.animate(&b.spread, progress, cx)?,
                    color: a.color.animate(&b.color, progress, cx)?,
                    inset: a.inset,
                })
            })
            .collect()
    }
}

/// Two lists item by item, each repeated to their least common multiple
/// in length (web-animations 1, "repeatable list"); an empty one doesn't
/// interpolate unless both are.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "both lists have items (checked first), so their gcd isn't 0; their least \
              common multiple is at most the product of two lengths of lists in memory, \
              which a 64-bit usize holds"
)]
fn repeatable_list<T: Animate>(
    a: &[T],
    b: &[T],
    progress: f64,
    cx: Context<'_>,
) -> Option<Arc<[T]>> {
    if a.is_empty() || b.is_empty() {
        return (a.is_empty() && b.is_empty()).then(|| Arc::new([]) as Arc<[T]>);
    }
    let gcd = |mut x: usize, mut y: usize| {
        while y != 0 {
            (x, y) = (y, x % y);
        }
        x
    };
    let n = a.len() / gcd(a.len(), b.len()) * b.len();
    (0..n)
        .map(|i| a[i % a.len()].animate(&b[i % b.len()], progress, cx))
        .collect()
}

/// A `background-position` component, from the end or not: as an
/// offset from the start (`right 10px` is `calc(100% - 10px)`).
impl Animate for PositionComponent {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        let from_start = |c: &Self| {
            if !c.from_end {
                return c.offset.clone();
            }
            match &c.offset {
                LengthPercentage::Px(px) => LengthPercentage::Calc {
                    px: -*px,
                    percent: 100.0,
                    non_negative: false,
                },
                LengthPercentage::Percent(percent) => LengthPercentage::Percent(100.0 - *percent),
                LengthPercentage::Calc { px, percent, .. } => LengthPercentage::Calc {
                    px: -*px,
                    percent: 100.0 - *percent,
                    non_negative: false,
                },
                LengthPercentage::Expr(expr) => computed_style::CalcExprNode::sum(vec![
                    computed_style::CalcExprNode::Percent(100.0),
                    expr.root.clone().negate(),
                ])
                .into_length_percentage(false),
            }
        };
        Some(Self {
            from_end: false,
            offset: from_start(self).animate(&from_start(other), progress, cx)?,
        })
    }
}

impl Animate for BackgroundSize {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        match (self, other) {
            (Self::Explicit(aw, ah), Self::Explicit(bw, bh)) => {
                let axis = |a: &LengthPercentageOrAuto, b: &LengthPercentageOrAuto| match (a, b) {
                    (LengthPercentageOrAuto::Auto, LengthPercentageOrAuto::Auto) => {
                        Some(LengthPercentageOrAuto::Auto)
                    }
                    _ => a.animate(b, progress, cx),
                };
                Some(Self::Explicit(axis(aw, bw)?, axis(ah, bh)?))
            }
            // The same keyword (`contain`, `cover`) on both sides stays:
            // the rest of the list interpolates.
            _ if self == other => Some(self.clone()),
            _ => None,
        }
    }
}

macro_rules! repeatable {
    ($($ty:ty),*) => {$(
        impl Animate for Arc<[$ty]> {
            fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
                repeatable_list(self, other, progress, cx)
            }
        }
    )*};
}

repeatable!(PositionComponent, BackgroundSize, LengthPercentage);

/// `transform` (css-transforms 2, "Interpolation of Transforms"; Blink's
/// `TransformOperations::Blend`): function by function over the longest
/// prefix where both lists have the same primitive (`none`, or the end of
/// the shorter list, stands for the identity of the other's), the rest as
/// one matrix each, decomposed and the parts interpolated. A rest that
/// needs the box for its matrix (a percentage) is kept as
/// `Interpolated`, resolved when the box is known.
impl Animate for Arc<[TransformOperation]> {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        if self.is_empty() && other.is_empty() {
            return Some(self.clone());
        }
        let prefix = matching_prefix(self, other);
        // Only room asked for: the prefix and the interpolated rest.
        let mut out = Vec::with_capacity(prefix.saturating_add(1));
        for i in 0..prefix {
            let (a, b) = match (self.get(i), other.get(i)) {
                (Some(a), Some(b)) => (a.clone(), b.clone()),
                (Some(a), None) => (a.clone(), identity_of(a)?),
                (None, Some(b)) => (identity_of(b)?, b.clone()),
                (None, None) => unreachable!("the prefix is within the longer list"),
            };
            out.push(a.animate(&b, progress, cx)?);
        }
        let (from, to) = (rest(self, prefix), rest(other, prefix));
        if !from.is_empty() || !to.is_empty() {
            if from.iter().chain(to.iter()).any(depends_on_box) {
                out.push(TransformOperation::Interpolated {
                    from: from.into(),
                    to: to.into(),
                    progress: f32_from_f64(progress),
                });
            } else {
                let none = gfx::SizeF::default();
                let (a, b) = (
                    computed_style::transform_list_matrix(from, none),
                    computed_style::transform_list_matrix(to, none),
                );
                let blended = gfx::Transform::blend(&a, &b, progress)?;
                out.push(TransformOperation::Matrix3d(Box::new(blended.0)));
            }
        }
        Some(out.into())
    }
}

/// How many functions from the start interpolate one by one: all of the
/// longer list's if every pair of the shorter list's length has the same
/// primitive (the shorter list's end is then identities), else up to the
/// first pair that doesn't (Blink's `MatchingPrefixLength`).
fn matching_prefix(a: &[TransformOperation], b: &[TransformOperation]) -> usize {
    let shorter = a.len().min(b.len());
    match (0..shorter).find(|&i| !same_primitive(&a[i], &b[i])) {
        Some(i) => i,
        None if a
            .iter()
            .chain(b.iter())
            .skip(shorter)
            .all(|op| identity_of(op).is_some()) =>
        {
            a.len().max(b.len())
        }
        None => shorter,
    }
}

fn rest(list: &[TransformOperation], from: usize) -> &[TransformOperation] {
    list.get(from..).unwrap_or(&[])
}

/// Whether two functions interpolate one by one per CSS Transforms 2 §2.2:
/// `translate*` share the translate3d primitive, `scale*` share scale3d,
/// `rotate*` share rotate3d, `perspective()` pairs with `perspective()`,
/// `matrix`/`matrix3d` pair via 3D matrix decomposition, while `skew`,
/// `skewX`, and `skewY` only match their own kind. An `Interpolated` always
/// goes through a matrix.
fn same_primitive(a: &TransformOperation, b: &TransformOperation) -> bool {
    use TransformOperation as Op;
    matches!(
        (a, b),
        (
            Op::Translate(..) | Op::Translate3d(..),
            Op::Translate(..) | Op::Translate3d(..)
        ) | (
            Op::Scale(..) | Op::Scale3d(..),
            Op::Scale(..) | Op::Scale3d(..)
        ) | (
            Op::Rotate(_) | Op::Rotate3d(..),
            Op::Rotate(_) | Op::Rotate3d(..)
        ) | (Op::Skew(..), Op::Skew(..))
            | (Op::SkewX(_), Op::SkewX(_))
            | (Op::SkewY(_), Op::SkewY(_))
            | (Op::Perspective(_), Op::Perspective(_))
            | (
                Op::Matrix(_) | Op::Matrix3d(_),
                Op::Matrix(_) | Op::Matrix3d(_)
            )
    )
}

/// The identity function of `op`'s primitive, which stands for it where
/// the other list has none; `None` for an `Interpolated`.
fn identity_of(op: &TransformOperation) -> Option<TransformOperation> {
    Some(match op {
        TransformOperation::Translate(..) => {
            TransformOperation::Translate(LengthPercentage::ZERO, LengthPercentage::ZERO)
        }
        TransformOperation::Translate3d(..) => {
            TransformOperation::Translate3d(LengthPercentage::ZERO, LengthPercentage::ZERO, 0.0)
        }
        TransformOperation::Scale(..) => TransformOperation::Scale(1.0, 1.0),
        TransformOperation::Scale3d(..) => TransformOperation::Scale3d(1.0, 1.0, 1.0),
        TransformOperation::Rotate(_) => TransformOperation::Rotate(0.0),
        TransformOperation::Rotate3d(x, y, z, _) => TransformOperation::Rotate3d(*x, *y, *z, 0.0),
        TransformOperation::Skew(..) => TransformOperation::Skew(0.0, 0.0),
        TransformOperation::SkewX(_) => TransformOperation::SkewX(0.0),
        TransformOperation::SkewY(_) => TransformOperation::SkewY(0.0),
        TransformOperation::Perspective(_) => TransformOperation::Perspective(None),
        TransformOperation::Matrix(_) => TransformOperation::Matrix(gfx::Affine::IDENTITY.0),
        TransformOperation::Matrix3d(_) => {
            TransformOperation::Matrix3d(Box::new(gfx::Transform::IDENTITY.0))
        }
        TransformOperation::Interpolated { .. } => return None,
    })
}

/// Whether the function's matrix needs the box (a percentage).
fn depends_on_box(op: &TransformOperation) -> bool {
    let percent = |v: &LengthPercentage| match v {
        LengthPercentage::Px(_) => false,
        LengthPercentage::Percent(p) | LengthPercentage::Calc { percent: p, .. } => *p != 0.0,
        LengthPercentage::Expr(_) => true,
    };
    match op {
        TransformOperation::Translate(x, y) | TransformOperation::Translate3d(x, y, _) => {
            percent(x) || percent(y)
        }
        TransformOperation::Interpolated { from, to, .. } => {
            from.iter().chain(to.iter()).any(depends_on_box)
        }
        _ => false,
    }
}

/// Extracts normalized `(axis, angle_deg)` for a `Rotate`/`Rotate3d` pair.
/// Returns `([0, 0, 0], 0.0)` for a zero-length direction vector.
fn normalized_axis_angle(x: f32, y: f32, z: f32, angle: f32) -> ([f64; 3], f64) {
    let (x, y, z) = (f64::from(x), f64::from(y), f64::from(z));
    let len_sq = x * x + y * y + z * z;
    if len_sq == 0.0 || !len_sq.is_finite() {
        ([0.0, 0.0, 0.0], 0.0)
    } else {
        let len = len_sq.sqrt();
        ([x / len, y / len, z / len], f64::from(angle))
    }
}

/// Interpolates two axis-angle rotations per CSS Transforms 2 §2.2:
/// - If either has angle 0 or a zero axis, adopts the other's axis and linearly
///   interpolates the angle (preserving multi-turn revolutions).
/// - If both share the same unit axis, linearly interpolates the angle.
/// - Otherwise performs quaternion `slerp` along the shortest arc.
fn interpolate_axis_angle(
    a_axis: [f64; 3],
    a_angle: f64,
    b_axis: [f64; 3],
    b_angle: f64,
    progress: f64,
) -> ([f64; 3], f64) {
    let a_zero = a_angle == 0.0 || a_axis == [0.0, 0.0, 0.0];
    let b_zero = b_angle == 0.0 || b_axis == [0.0, 0.0, 0.0];
    if a_zero && b_zero {
        let axis = if b_axis != [0.0, 0.0, 0.0] {
            b_axis
        } else if a_axis != [0.0, 0.0, 0.0] {
            a_axis
        } else {
            [0.0, 0.0, 1.0]
        };
        return (axis, 0.0);
    }
    if a_zero {
        return (b_axis, lerp(0.0, b_angle, progress));
    }
    if b_zero {
        return (a_axis, lerp(a_angle, 0.0, progress));
    }
    let dot = a_axis[0] * b_axis[0] + a_axis[1] * b_axis[1] + a_axis[2] * b_axis[2];
    if dot > 1.0 - 1e-6 {
        return (a_axis, lerp(a_angle, b_angle, progress));
    }
    let qa = gfx::quaternion_from_axis_angle(a_axis[0], a_axis[1], a_axis[2], a_angle);
    let qb = gfx::quaternion_from_axis_angle(b_axis[0], b_axis[1], b_axis[2], b_angle);
    gfx::quaternion_to_axis_angle(gfx::quaternion_slerp(qa, qb, progress))
}

impl Animate for TransformOperation {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        Some(match (self, other) {
            (Self::Translate(ax, ay), Self::Translate(bx, by)) => Self::Translate(
                animate_length_percentage(ax, bx, progress, true),
                animate_length_percentage(ay, by, progress, true),
            ),
            (Self::Translate(ax, ay), Self::Translate3d(bx, by, bz)) => Self::Translate3d(
                animate_length_percentage(ax, bx, progress, true),
                animate_length_percentage(ay, by, progress, true),
                0.0_f32.animate(bz, progress, cx)?,
            ),
            (Self::Translate3d(ax, ay, az), Self::Translate(bx, by)) => Self::Translate3d(
                animate_length_percentage(ax, bx, progress, true),
                animate_length_percentage(ay, by, progress, true),
                az.animate(&0.0_f32, progress, cx)?,
            ),
            (Self::Translate3d(ax, ay, az), Self::Translate3d(bx, by, bz)) => Self::Translate3d(
                animate_length_percentage(ax, bx, progress, true),
                animate_length_percentage(ay, by, progress, true),
                az.animate(bz, progress, cx)?,
            ),
            (Self::Scale(ax, ay), Self::Scale(bx, by)) => {
                Self::Scale(ax.animate(bx, progress, cx)?, ay.animate(by, progress, cx)?)
            }
            (Self::Scale(ax, ay), Self::Scale3d(bx, by, bz)) => Self::Scale3d(
                ax.animate(bx, progress, cx)?,
                ay.animate(by, progress, cx)?,
                1.0_f32.animate(bz, progress, cx)?,
            ),
            (Self::Scale3d(ax, ay, az), Self::Scale(bx, by)) => Self::Scale3d(
                ax.animate(bx, progress, cx)?,
                ay.animate(by, progress, cx)?,
                az.animate(&1.0_f32, progress, cx)?,
            ),
            (Self::Scale3d(ax, ay, az), Self::Scale3d(bx, by, bz)) => Self::Scale3d(
                ax.animate(bx, progress, cx)?,
                ay.animate(by, progress, cx)?,
                az.animate(bz, progress, cx)?,
            ),
            // Angles as angles: a turn is a turn, not the same matrix.
            (Self::Rotate(a), Self::Rotate(b)) => Self::Rotate(a.animate(b, progress, cx)?),
            (Self::Rotate(a), Self::Rotate3d(bx, by, bz, b)) => {
                let (b_axis, b_angle) = normalized_axis_angle(*bx, *by, *bz, *b);
                let (axis, angle) = interpolate_axis_angle(
                    [0.0, 0.0, 1.0],
                    f64::from(*a),
                    b_axis,
                    b_angle,
                    progress,
                );
                Self::Rotate3d(
                    f32_from_f64(axis[0]),
                    f32_from_f64(axis[1]),
                    f32_from_f64(axis[2]),
                    f32_from_f64(angle),
                )
            }
            (Self::Rotate3d(ax, ay, az, a), Self::Rotate(b)) => {
                let (a_axis, a_angle) = normalized_axis_angle(*ax, *ay, *az, *a);
                let (axis, angle) = interpolate_axis_angle(
                    a_axis,
                    a_angle,
                    [0.0, 0.0, 1.0],
                    f64::from(*b),
                    progress,
                );
                Self::Rotate3d(
                    f32_from_f64(axis[0]),
                    f32_from_f64(axis[1]),
                    f32_from_f64(axis[2]),
                    f32_from_f64(angle),
                )
            }
            (Self::Rotate3d(ax, ay, az, a), Self::Rotate3d(bx, by, bz, b)) => {
                let (a_axis, a_angle) = normalized_axis_angle(*ax, *ay, *az, *a);
                let (b_axis, b_angle) = normalized_axis_angle(*bx, *by, *bz, *b);
                let (axis, angle) =
                    interpolate_axis_angle(a_axis, a_angle, b_axis, b_angle, progress);
                Self::Rotate3d(
                    f32_from_f64(axis[0]),
                    f32_from_f64(axis[1]),
                    f32_from_f64(axis[2]),
                    f32_from_f64(angle),
                )
            }
            (Self::Skew(ax, ay), Self::Skew(bx, by)) => {
                Self::Skew(ax.animate(bx, progress, cx)?, ay.animate(by, progress, cx)?)
            }
            (Self::SkewX(a), Self::SkewX(b)) => Self::SkewX(a.animate(b, progress, cx)?),
            (Self::SkewY(a), Self::SkewY(b)) => Self::SkewY(a.animate(b, progress, cx)?),
            // CSS Transforms 2 §2.2: `perspective()` interpolates in `1/d` space,
            // with `perspective(none)` treated as `1/d = 0`; `1/d <= 0` clamps to `none`.
            (Self::Perspective(a), Self::Perspective(b)) => {
                let inv_a = a.map_or(0.0, |d| 1.0 / f64::from(d).max(1.0));
                let inv_b = b.map_or(0.0, |d| 1.0 / f64::from(d).max(1.0));
                let inv = lerp(inv_a, inv_b, progress);
                if inv <= 0.0 || !inv.is_finite() {
                    Self::Perspective(None)
                } else {
                    Self::Perspective(Some(f32_from_f64(1.0 / inv)))
                }
            }
            (Self::Matrix(_) | Self::Matrix3d(_), Self::Matrix(_) | Self::Matrix3d(_)) => {
                let zero = gfx::SizeF::default();
                let a = self.matrix(zero);
                let b = other.matrix(zero);
                let blended = gfx::Transform::blend(&a, &b, progress)?;
                Self::Matrix3d(Box::new(blended.0))
            }
            _ => return None,
        })
    }
}

/// `translate` property (css-transforms 2 §4.1): `none` acts as `0px 0px 0px`
/// when paired with a non-`none` value; `none` to `none` stays `none`.
impl Animate for Option<computed_style::Translate> {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        if self.is_none() && other.is_none() {
            return Some(None);
        }
        let a = self.as_ref().unwrap_or(&computed_style::Translate::ZERO);
        let b = other.as_ref().unwrap_or(&computed_style::Translate::ZERO);
        Some(Some(computed_style::Translate {
            x: animate_length_percentage(&a.x, &b.x, progress, true),
            y: animate_length_percentage(&a.y, &b.y, progress, true),
            z: a.z.animate(&b.z, progress, cx)?,
        }))
    }
}

/// `scale` property (css-transforms 2 §4.1): `none` acts as `1 1 1` when
/// paired with a non-`none` value; `none` to `none` stays `none`.
impl Animate for Option<computed_style::Scale> {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        if self.is_none() && other.is_none() {
            return Some(None);
        }
        let a = self.unwrap_or(computed_style::Scale::ONE);
        let b = other.unwrap_or(computed_style::Scale::ONE);
        Some(Some(computed_style::Scale {
            x: a.x.animate(&b.x, progress, cx)?,
            y: a.y.animate(&b.y, progress, cx)?,
            z: a.z.animate(&b.z, progress, cx)?,
        }))
    }
}

/// `rotate` property (css-transforms 2 §4.1): `none` acts as a `0deg` rotation
/// adopting the other endpoint's axis; mismatched non-zero axes use quaternion
/// `slerp`; `none` to `none` stays `none`.
impl Animate for Option<computed_style::Rotate> {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        let (a_axis, a_angle, b_axis, b_angle) = match (self, other) {
            (None, None) => return Some(None),
            (None, Some(b)) => {
                let (b_axis, b_angle) =
                    normalized_axis_angle(b.axis[0], b.axis[1], b.axis[2], b.angle);
                ([0.0, 0.0, 1.0], 0.0, b_axis, b_angle)
            }
            (Some(a), None) => {
                let (a_axis, a_angle) =
                    normalized_axis_angle(a.axis[0], a.axis[1], a.axis[2], a.angle);
                (a_axis, a_angle, [0.0, 0.0, 1.0], 0.0)
            }
            (Some(a), Some(b)) => {
                let (a_axis, a_angle) =
                    normalized_axis_angle(a.axis[0], a.axis[1], a.axis[2], a.angle);
                let (b_axis, b_angle) =
                    normalized_axis_angle(b.axis[0], b.axis[1], b.axis[2], b.angle);
                (a_axis, a_angle, b_axis, b_angle)
            }
        };
        let _ = cx;
        let (axis, angle) = interpolate_axis_angle(a_axis, a_angle, b_axis, b_angle, progress);
        Some(Some(computed_style::Rotate::from_axis_angle(
            f32_from_f64(axis[0]),
            f32_from_f64(axis[1]),
            f32_from_f64(axis[2]),
            f32_from_f64(angle),
        )))
    }
}

/// `tab-size`: numbers with numbers, lengths with lengths.
impl Animate for computed_style::TabSize {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        use computed_style::TabSize::{Px, Spaces};
        match (self, other) {
            (Spaces(a), Spaces(b)) => Some(Spaces(a.animate(b, progress, cx)?.max(0.0))),
            (Px(a), Px(b)) => Some(Px(a.animate(b, progress, cx)?.max(0.0))),
            _ => None,
        }
    }
}

/// `object-position`: each axis.
impl Animate for computed_style::Position2D {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        Some(Self {
            x: self.x.animate(&other.x, progress, cx)?,
            y: self.y.animate(&other.y, progress, cx)?,
        })
    }
}

/// `clip`: each edge, where both are lengths or both `auto` (Blink's
/// `CSSClipInterpolationType`).
impl Animate for Option<computed_style::ClipRect> {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        let (Some(a), Some(b)) = (self, other) else {
            return (self.is_none() && other.is_none()).then_some(None);
        };
        let mut edges = [None; 4];
        for (edge, (a, b)) in edges.iter_mut().zip(a.iter().zip(b)) {
            *edge = match (a, b) {
                (Some(a), Some(b)) => Some(a.animate(b, progress, cx)?),
                (None, None) => None,
                _ => return None,
            };
        }
        Some(Some(edges))
    }
}

/// `clip-path`: a shape with one of its kind on the same box (Blink's
/// `BasicShapeInterpolationFunctions`); anything else steps.
impl Animate for computed_style::ClipPath {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        use computed_style::ClipPath::*;
        match (self, other) {
            (None, None) => Some(None),
            (Shape(a, a_box), Shape(b, b_box)) if a_box == b_box => {
                Some(Shape(Arc::new(a.animate(b, progress, cx)?), *a_box))
            }
            _ => Option::None,
        }
    }
}

impl Animate for computed_style::BasicShape {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        use computed_style::BasicShape::*;
        let lp = |a: &LengthPercentage, b: &LengthPercentage| {
            animate_length_percentage(a, b, progress, false)
        };
        Some(match (self, other) {
            (
                Inset {
                    insets: a,
                    radii: ar,
                },
                Inset {
                    insets: b,
                    radii: br,
                },
            ) => Inset {
                insets: [0, 1, 2, 3].map(|i| lp(&a[i], &b[i])),
                radii: [0, 1, 2, 3].map(|i| {
                    (
                        non_negative(lp(&ar[i].0, &br[i].0)),
                        non_negative(lp(&ar[i].1, &br[i].1)),
                    )
                }),
            },
            (
                Circle {
                    radius: ar,
                    center: ac,
                },
                Circle {
                    radius: br,
                    center: bc,
                },
            ) => Circle {
                radius: animate_shape_radius(ar, br, progress)?,
                center: animate_center(ac.as_ref(), bc.as_ref(), progress, cx)?,
            },
            (
                Ellipse {
                    radii: ar,
                    center: ac,
                },
                Ellipse {
                    radii: br,
                    center: bc,
                },
            ) => Ellipse {
                radii: (
                    animate_shape_radius(&ar.0, &br.0, progress)?,
                    animate_shape_radius(&ar.1, &br.1, progress)?,
                ),
                center: animate_center(ac.as_ref(), bc.as_ref(), progress, cx)?,
            },
            (
                Polygon {
                    fill_rule: af,
                    round: around,
                    points: ap,
                },
                Polygon {
                    fill_rule: bf,
                    round: bround,
                    points: bp,
                },
            ) if af == bf && ap.len() == bp.len() => Polygon {
                fill_rule: *af,
                round: around.animate(bround, progress, cx)?.max(0.0),
                points: ap
                    .iter()
                    .zip(bp.iter())
                    .map(|((ax, ay), (bx, by))| (lp(ax, bx), lp(ay, by)))
                    .collect(),
            },
            (
                Path {
                    fill_rule: af,
                    segments: a,
                },
                Path {
                    fill_rule: bf,
                    segments: b,
                },
            ) if af == bf => Path {
                fill_rule: *af,
                segments: animate_path_data(a, b, progress)?,
            },
            _ => return Option::None,
        })
    }
}

/// Path data of the same commands, each absolute or relative as the
/// other, an arc's flags as the other's: each number interpolated (Blink's
/// `PathInterpolationFunctions`, whose paths of other shapes step).
fn animate_path_data(
    a: &[computed_style::PathSegment],
    b: &[computed_style::PathSegment],
    progress: f64,
) -> Option<Arc<[computed_style::PathSegment]>> {
    use computed_style::PathSegment::*;
    if a.len() != b.len() {
        return None;
    }
    let l = |a: f32, b: f32| f32_from_f64(lerp(a.into(), b.into(), progress));
    a.iter()
        .zip(b)
        .map(|(a, b)| {
            Some(match (*a, *b) {
                (
                    MoveTo { abs, x, y },
                    MoveTo {
                        abs: b_abs,
                        x: bx,
                        y: by,
                    },
                ) if abs == b_abs => MoveTo {
                    abs,
                    x: l(x, bx),
                    y: l(y, by),
                },
                (
                    LineTo { abs, x, y },
                    LineTo {
                        abs: b_abs,
                        x: bx,
                        y: by,
                    },
                ) if abs == b_abs => LineTo {
                    abs,
                    x: l(x, bx),
                    y: l(y, by),
                },
                (HorizontalLineTo { abs, x }, HorizontalLineTo { abs: b_abs, x: bx })
                    if abs == b_abs =>
                {
                    HorizontalLineTo { abs, x: l(x, bx) }
                }
                (VerticalLineTo { abs, y }, VerticalLineTo { abs: b_abs, y: by })
                    if abs == b_abs =>
                {
                    VerticalLineTo { abs, y: l(y, by) }
                }
                (
                    CurveTo {
                        abs,
                        x1,
                        y1,
                        x2,
                        y2,
                        x,
                        y,
                    },
                    CurveTo {
                        abs: b_abs,
                        x1: bx1,
                        y1: by1,
                        x2: bx2,
                        y2: by2,
                        x: bx,
                        y: by,
                    },
                ) if abs == b_abs => CurveTo {
                    abs,
                    x1: l(x1, bx1),
                    y1: l(y1, by1),
                    x2: l(x2, bx2),
                    y2: l(y2, by2),
                    x: l(x, bx),
                    y: l(y, by),
                },
                (
                    SmoothCurveTo { abs, x2, y2, x, y },
                    SmoothCurveTo {
                        abs: b_abs,
                        x2: bx2,
                        y2: by2,
                        x: bx,
                        y: by,
                    },
                ) if abs == b_abs => SmoothCurveTo {
                    abs,
                    x2: l(x2, bx2),
                    y2: l(y2, by2),
                    x: l(x, bx),
                    y: l(y, by),
                },
                (
                    Quadratic { abs, x1, y1, x, y },
                    Quadratic {
                        abs: b_abs,
                        x1: bx1,
                        y1: by1,
                        x: bx,
                        y: by,
                    },
                ) if abs == b_abs => Quadratic {
                    abs,
                    x1: l(x1, bx1),
                    y1: l(y1, by1),
                    x: l(x, bx),
                    y: l(y, by),
                },
                (
                    SmoothQuadratic { abs, x, y },
                    SmoothQuadratic {
                        abs: b_abs,
                        x: bx,
                        y: by,
                    },
                ) if abs == b_abs => SmoothQuadratic {
                    abs,
                    x: l(x, bx),
                    y: l(y, by),
                },
                (
                    EllipticalArc {
                        abs,
                        rx,
                        ry,
                        x_axis_rotation,
                        large_arc,
                        sweep,
                        x,
                        y,
                    },
                    EllipticalArc {
                        abs: b_abs,
                        rx: brx,
                        ry: bry,
                        x_axis_rotation: brot,
                        large_arc: b_large,
                        sweep: b_sweep,
                        x: bx,
                        y: by,
                    },
                ) if abs == b_abs && large_arc == b_large && sweep == b_sweep => EllipticalArc {
                    abs,
                    rx: l(rx, brx),
                    ry: l(ry, bry),
                    x_axis_rotation: l(x_axis_rotation, brot),
                    large_arc,
                    sweep,
                    x: l(x, bx),
                    y: l(y, by),
                },
                (ClosePath, ClosePath) => ClosePath,
                _ => return None,
            })
        })
        .collect()
}

/// Two centers, one not given the reference box's.
fn animate_center(
    a: Option<&computed_style::Position2D>,
    b: Option<&computed_style::Position2D>,
    progress: f64,
    cx: Context,
) -> Option<Option<computed_style::Position2D>> {
    if a.is_none() && b.is_none() {
        return Some(None);
    }
    let a = a.unwrap_or(&computed_style::Position2D::CENTER);
    let b = b.unwrap_or(&computed_style::Position2D::CENTER);
    Some(Some(a.animate(b, progress, cx)?))
}

/// Two `<shape-radius>`es: lengths interpolate; a keyword steps, even
/// with itself (Blink's `BasicShapeInterpolationFunctions` takes only
/// lengths).
fn animate_shape_radius(
    a: &computed_style::ShapeRadius,
    b: &computed_style::ShapeRadius,
    progress: f64,
) -> Option<computed_style::ShapeRadius> {
    use computed_style::ShapeRadius::Length;
    match (a, b) {
        (Length(a), Length(b)) => Some(Length(non_negative(animate_length_percentage(
            a, b, progress, false,
        )))),
        _ => None,
    }
}

/// `v`, never below 0 (an easing that overshoots can take a radius
/// there).
fn non_negative(v: LengthPercentage) -> LengthPercentage {
    v.into_non_negative()
}

/// `transform-origin`: each length.
impl Animate for computed_style::TransformOrigin {
    fn animate(&self, other: &Self, progress: f64, cx: Context<'_>) -> Option<Self> {
        Some(Self {
            x: animate_length_percentage(&self.x, &other.x, progress, true),
            y: animate_length_percentage(&self.y, &other.y, progress, true),
            z: self.z.animate(&other.z, progress, cx)?,
        })
    }
}

/// The non-negative properties' values below 0 are 0 (an easing function
/// that overshoots can take them there); `opacity` and the like stay in
/// 0 to 1, `font-weight` in 1 to 1000.
fn clamp(id: LonghandId, style: &mut ComputedStyle) {
    use LonghandId::*;
    let lp = |v: &mut LengthPercentage| v.clamp_non_negative();
    let lp_or_auto = |v: &mut LengthPercentageOrAuto| {
        if let LengthPercentageOrAuto::LengthPercentage(v) = v {
            lp(v)
        }
    };
    let clamp_size = |size: &mut Size| size.clamp_non_negative();
    let clamp_max_size = |size: &mut MaxSize| size.clamp_non_negative();
    match id {
        Width => clamp_size(&mut style.box_data_mut().width),
        Height => clamp_size(&mut style.box_data_mut().height),
        FlexBasis => {
            if let computed_style::FlexBasis::Size(size) = &mut style.flex_mut().flex_basis {
                clamp_size(size);
            }
        }
        MinWidth => clamp_size(&mut style.box_data_mut().min_width),
        MinHeight => clamp_size(&mut style.box_data_mut().min_height),
        MaxWidth => clamp_max_size(&mut style.box_data_mut().max_width),
        MaxHeight => clamp_max_size(&mut style.box_data_mut().max_height),
        PaddingTop => lp(&mut style.surround_mut().padding.top),
        PaddingRight => lp(&mut style.surround_mut().padding.right),
        PaddingBottom => lp(&mut style.surround_mut().padding.bottom),
        PaddingLeft => lp(&mut style.surround_mut().padding.left),
        ScrollPaddingTop => lp_or_auto(&mut style.scroll_insets_mut().padding.top),
        ScrollPaddingRight => lp_or_auto(&mut style.scroll_insets_mut().padding.right),
        ScrollPaddingBottom => lp_or_auto(&mut style.scroll_insets_mut().padding.bottom),
        ScrollPaddingLeft => lp_or_auto(&mut style.scroll_insets_mut().padding.left),
        BorderTopWidth => style.border_mut().width.top = style.border.width.top.max(0.0),
        BorderRightWidth => style.border_mut().width.right = style.border.width.right.max(0.0),
        BorderBottomWidth => style.border_mut().width.bottom = style.border.width.bottom.max(0.0),
        BorderLeftWidth => style.border_mut().width.left = style.border.width.left.max(0.0),
        BorderTopLeftRadius
        | BorderTopRightRadius
        | BorderBottomRightRadius
        | BorderBottomLeftRadius => {
            let r = &mut style.rare_mut().border_radius;
            for corner in [
                &mut r.top_left,
                &mut r.top_right,
                &mut r.bottom_right,
                &mut r.bottom_left,
            ] {
                lp(&mut corner.x);
                lp(&mut corner.y);
            }
        }
        OutlineWidth => style.rare_mut().outline_width = style.rare.outline_width.max(0.0),
        WebkitBorderHorizontalSpacing => {
            let spacing = &mut style.rare_inherited_mut().border_spacing;
            spacing.horizontal = spacing.horizontal.max(0.0);
        }
        WebkitBorderVerticalSpacing => {
            let spacing = &mut style.rare_inherited_mut().border_spacing;
            spacing.vertical = spacing.vertical.max(0.0);
        }
        BorderImageSlice | BorderImageWidth | BorderImageOutset => {
            use computed_style::{BorderImageOutset, BorderImageWidth, NumberOrPercentage};
            let image = &mut style.rare_mut().border_image;
            for side in image.slice.sides.iter_mut() {
                match side {
                    NumberOrPercentage::Number(v) | NumberOrPercentage::Percent(v) => {
                        *v = v.max(0.0)
                    }
                }
            }
            for side in image.width.iter_mut() {
                match side {
                    BorderImageWidth::Number(v) => *v = v.max(0.0),
                    BorderImageWidth::LengthPercentage(v) => lp(v),
                    BorderImageWidth::Auto => {}
                }
            }
            for side in image.outset.iter_mut() {
                match side {
                    BorderImageOutset::Number(v) | BorderImageOutset::Px(v) => *v = v.max(0.0),
                }
            }
        }
        TextSizeAdjust => {
            if let computed_style::TextSizeAdjust::Percent(percent) =
                &mut style.rare_inherited_mut().text_size_adjust
            {
                *percent = percent.max(0.0);
            }
        }
        Opacity => style.opacity = style.opacity.clamp(0.0, 1.0),
        FlexGrow => style.flex_mut().flex_grow = style.flex.flex_grow.max(0.0),
        FlexShrink => style.flex_mut().flex_shrink = style.flex.flex_shrink.max(0.0),
        RowGap => lp(&mut style.flex_mut().row_gap),
        ColumnGap => lp(&mut style.flex_mut().column_gap),
        FontSize => style.font_mut().size = style.font.size.max(0.0),
        FontStretch => style.font_mut().stretch = style.font.stretch.max(0.0),
        Perspective => {
            if let Some(d) = style.rare.perspective {
                let clamped = d.max(0.0);
                if clamped != d {
                    style.rare_mut().perspective = Some(clamped);
                }
            }
        }
        FontSizeAdjust => {
            if let computed_style::FontSizeAdjust::Adjust(_, Some(value)) =
                &mut style.font_mut().size_adjust
            {
                *value = value.max(0.0);
            }
        }
        FontWeight => style.font_mut().weight = style.font.weight.clamp(1.0, 1000.0),
        LineHeight => match &mut style.line_height {
            computed_style::LineHeight::Number(v) | computed_style::LineHeight::Px(v) => {
                *v = v.max(0.0)
            }
            computed_style::LineHeight::Normal => {}
        },
        FillOpacity => style.svg_mut().fill_opacity = style.svg.fill_opacity.clamp(0.0, 1.0),
        StrokeOpacity => style.svg_mut().stroke_opacity = style.svg.stroke_opacity.clamp(0.0, 1.0),
        StopOpacity => {
            style.svg_non_inherited_mut().stop_opacity =
                style.svg_non_inherited.stop_opacity.clamp(0.0, 1.0)
        }
        StrokeWidth => lp(&mut style.svg_mut().stroke_width),
        StrokeMiterlimit => {
            style.svg_mut().stroke_miterlimit = style.svg.stroke_miterlimit.max(1.0)
        }
        StrokeDasharray => {
            let mut dashes = style.svg.stroke_dasharray.to_vec();
            dashes.iter_mut().for_each(lp);
            style.svg_mut().stroke_dasharray = dashes.into();
        }
        R => lp(&mut style.svg_non_inherited_mut().r),
        Rx => lp_or_auto(&mut style.svg_non_inherited_mut().rx),
        Ry => lp_or_auto(&mut style.svg_non_inherited_mut().ry),
        id @ (BackgroundSize | MaskSize) => {
            let mut sizes = match id {
                MaskSize => style.rare.masks.size.to_vec(),
                _ => style.backgrounds.background_size.to_vec(),
            };
            for size in &mut sizes {
                if let computed_style::BackgroundSize::Explicit(w, h) = size {
                    lp_or_auto(w);
                    lp_or_auto(h);
                }
            }
            match id {
                MaskSize => style.masks_mut().size = sizes.into(),
                _ => style.backgrounds_mut().background_size = sizes.into(),
            }
        }
        _ => {}
    }
}

/// The two values of `id` in `from` and `to`, as `op` says. A
/// flow-relative longhand is its physical one's.
fn visit(id: LonghandId, from: &ComputedStyle, to: &ComputedStyle, op: Op<'_>) -> bool {
    use LonghandId::*;
    let cx = Context {
        from: &from.color,
        to: &to.color,
    };
    let physical = id.physical();
    // A field in one of the style's shared groups is written through its
    // own copy of the group (`rare_mut` and the like).
    macro_rules! field {
        (@ [$($read:tt)+] [$($write:tt)+]) => {{
            let (a, b) = (&from.$($read)+, &to.$($read)+);
            match op {
                Op::Same => a == b,
                Op::Interpolable => Animate::animate(a, b, 0.5, cx).is_some(),
                Op::Write(progress, out) => {
                    let interpolated = match Animate::animate(a, b, progress, cx) {
                        Some(value) => {
                            out.$($write)+ = value;
                            true
                        }
                        None => {
                            out.$($write)+ = if progress < 0.5 { a.clone() } else { b.clone() };
                            false
                        }
                    };
                    clamp(physical, out);
                    interpolated
                }
            }
        }};
        // A field read/written via accessors on `ComputedStyle` (keeps
        // `EffectsData::individual_transforms` collapse invariant intact).
        (@accessor $get:ident, $set:ident) => {{
            let (a, b) = (from.$get(), to.$get());
            match op {
                Op::Same => a == b,
                Op::Interpolable => Animate::animate(&a, &b, 0.5, cx).is_some(),
                Op::Write(progress, out) => {
                    let interpolated = match Animate::animate(&a, &b, progress, cx) {
                        Some(value) => {
                            out.$set(value);
                            true
                        }
                        None => {
                            out.$set(if progress < 0.5 { a } else { b });
                            false
                        }
                    };
                    clamp(physical, out);
                    interpolated
                }
            }
        }};
        (@accessor_ref $get:ident, $set:ident) => {{
            let (a, b) = (from.$get(), to.$get());
            match op {
                Op::Same => a == b,
                Op::Interpolable => Animate::animate(&a.cloned(), &b.cloned(), 0.5, cx).is_some(),
                Op::Write(progress, out) => {
                    let interpolated =
                        match Animate::animate(&a.cloned(), &b.cloned(), progress, cx) {
                            Some(value) => {
                                out.$set(value);
                                true
                            }
                            None => {
                                out.$set(if progress < 0.5 {
                                    a.cloned()
                                } else {
                                    b.cloned()
                                });
                                false
                            }
                        };
                    clamp(physical, out);
                    interpolated
                }
            }
        }};
        // A value that only steps, whatever its type.
        (@step [$($read:tt)+] [$($write:tt)+]) => {{
            let (a, b) = (&from.$($read)+, &to.$($read)+);
            match op {
                Op::Same => a == b,
                Op::Interpolable => false,
                Op::Write(progress, out) => {
                    out.$($write)+ = if progress < 0.5 { *a } else { *b };
                    false
                }
            }
        }};
        (rare . $($f:tt)+) => { field!(@ [rare . $($f)+] [rare_mut() . $($f)+]) };
        (font . $($f:tt)+) => { field!(@ [font . $($f)+] [font_mut() . $($f)+]) };
        (rare_inherited . $($f:tt)+) => {
            field!(@ [rare_inherited . $($f)+] [rare_inherited_mut() . $($f)+])
        };
        (backgrounds . $($f:tt)+) => {
            field!(@ [backgrounds . $($f)+] [backgrounds_mut() . $($f)+])
        };
        (svg . $($f:tt)+) => { field!(@ [svg . $($f)+] [svg_mut() . $($f)+]) };
        (svg_non_inherited . $($f:tt)+) => {
            field!(@ [svg_non_inherited . $($f)+] [svg_non_inherited_mut() . $($f)+])
        };
        (box_data . $($f:tt)+) => { field!(@ [box_data . $($f)+] [box_data_mut() . $($f)+]) };
        (surround . $($f:tt)+) => { field!(@ [surround . $($f)+] [surround_mut() . $($f)+]) };
        (border . $($f:tt)+) => { field!(@ [border . $($f)+] [border_mut() . $($f)+]) };
        (flex . $($f:tt)+) => { field!(@ [flex . $($f)+] [flex_mut() . $($f)+]) };
        (effects . $($f:tt)+) => { field!(@ [effects . $($f)+] [effects_mut() . $($f)+]) };
        (transitions . $($f:tt)+) => {
            field!(@ [transitions . $($f)+] [transitions_mut() . $($f)+])
        };
        ($($f:tt)+) => { field!(@ [$($f)+] [$($f)+]) };
    }
    match physical {
        crate::properties::logical_longhands!() => unreachable!("mapped to a physical longhand"),
        Display => field!(display),
        BoxSizing => field!(box_data.box_sizing),
        Position => field!(position),
        Float => field!(float),
        Clear => field!(clear),
        Content => field!(rare.content),
        CounterReset => field!(rare.counter_reset),
        CounterIncrement => field!(rare.counter_increment),
        CounterSet => field!(rare.counter_set),
        Top => field!(surround.inset.top),
        Right => field!(surround.inset.right),
        Bottom => field!(surround.inset.bottom),
        Left => field!(surround.inset.left),
        Width => field!(box_data.width),
        Height => field!(box_data.height),
        MinWidth => field!(box_data.min_width),
        MinHeight => field!(box_data.min_height),
        MaxWidth => field!(box_data.max_width),
        MaxHeight => field!(box_data.max_height),
        MarginTop => field!(surround.margin.top),
        MarginRight => field!(surround.margin.right),
        MarginBottom => field!(surround.margin.bottom),
        MarginLeft => field!(surround.margin.left),
        PaddingTop => field!(surround.padding.top),
        PaddingRight => field!(surround.padding.right),
        PaddingBottom => field!(surround.padding.bottom),
        PaddingLeft => field!(surround.padding.left),
        BorderTopWidth => field!(border.width.top),
        BorderRightWidth => field!(border.width.right),
        BorderBottomWidth => field!(border.width.bottom),
        BorderLeftWidth => field!(border.width.left),
        BorderTopStyle => field!(border.style.top),
        BorderRightStyle => field!(border.style.right),
        BorderBottomStyle => field!(border.style.bottom),
        BorderLeftStyle => field!(border.style.left),
        BorderTopColor => field!(border.color.top),
        BorderRightColor => field!(border.color.right),
        BorderBottomColor => field!(border.color.bottom),
        BorderLeftColor => field!(border.color.left),
        BorderTopLeftRadius => field!(rare.border_radius.top_left),
        BorderTopRightRadius => field!(rare.border_radius.top_right),
        BorderBottomRightRadius => field!(rare.border_radius.bottom_right),
        BorderBottomLeftRadius => field!(rare.border_radius.bottom_left),
        BoxShadow => field!(effects.box_shadow),
        OutlineColor => field!(rare.outline_color),
        OutlineStyle => field!(rare.outline_style),
        OutlineWidth => field!(rare.outline_width),
        OutlineOffset => field!(rare.outline_offset),
        BackgroundColor => field!(background_color),
        BackgroundImage => field!(backgrounds.background_image),
        BackgroundPositionX => field!(backgrounds.background_position_x),
        BackgroundPositionY => field!(backgrounds.background_position_y),
        BackgroundSize => field!(backgrounds.background_size),
        BackgroundRepeat => field!(backgrounds.background_repeat),
        BackgroundAttachment => field!(backgrounds.background_attachment),
        BackgroundClip => field!(backgrounds.background_clip),
        BackgroundOrigin => field!(backgrounds.background_origin),
        BackgroundBlendMode => field!(backgrounds.background_blend_mode),
        MaskImage => field!(@ [rare.masks.image] [masks_mut().image]),
        WebkitMaskPositionX => field!(@ [rare.masks.position_x] [masks_mut().position_x]),
        WebkitMaskPositionY => field!(@ [rare.masks.position_y] [masks_mut().position_y]),
        MaskSize => field!(@ [rare.masks.size] [masks_mut().size]),
        MaskRepeat => field!(@ [rare.masks.repeat] [masks_mut().repeat]),
        MaskOrigin => field!(@ [rare.masks.origin] [masks_mut().origin]),
        MaskClip => field!(@ [rare.masks.clip] [masks_mut().clip]),
        MaskComposite => field!(@ [rare.masks.composite] [masks_mut().composite]),
        MaskMode => field!(@ [rare.masks.mode] [masks_mut().mode]),
        TextDecorationLine => field!(text_decoration_line),
        TextDecorationStyle => field!(rare.text_decoration_style),
        TextDecorationColor => field!(rare.text_decoration_color),
        TextDecorationThickness => field!(rare.text_decoration_thickness),
        TextUnderlineOffset => field!(rare_inherited.text_underline_offset),
        TextUnderlinePosition => field!(rare_inherited.text_underline_position),
        TextDecorationSkipInk => field!(rare_inherited.text_decoration_skip_ink),
        TextShadow => field!(rare_inherited.text_shadow),
        WebkitTextFillColor => field!(rare_inherited.text_fill_color),
        // A length, but Blink doesn't interpolate it.
        WebkitTextStrokeWidth => {
            field!(@step [rare_inherited.text_stroke_width]
                [rare_inherited_mut().text_stroke_width])
        }
        WebkitTextStrokeColor => field!(rare_inherited.text_stroke_color),
        Filter => field!(rare.filter),
        BackdropFilter => field!(rare.backdrop_filter),
        Isolation => field!(rare.isolation),
        MixBlendMode => field!(rare.mix_blend_mode),
        Opacity => field!(opacity),
        OverflowX => field!(overflow_x),
        OverflowY => field!(overflow_y),
        Transform => field!(effects.transform),
        Translate => field!(@accessor_ref translate, set_translate),
        Scale => field!(@accessor scale, set_scale),
        Rotate => field!(@accessor rotate, set_rotate),
        TransformOrigin => field!(effects.transform_origin),
        TransformBox => field!(effects.transform_box),
        // CSS Transforms 2 §4.2: `perspective` interpolates linearly between two
        // lengths (clamped >= 0px), and is discrete between `none` and `<length>`.
        Perspective => {
            let (a, b) = (from.rare.perspective, to.rare.perspective);
            match op {
                Op::Same => a == b,
                Op::Interpolable => a.is_some() == b.is_some(),
                Op::Write(progress, out) => match (a, b) {
                    (Some(a), Some(b)) => {
                        let v = f32_from_f64(lerp(f64::from(a), f64::from(b), progress)).max(0.0);
                        if out.rare.perspective != Some(v) {
                            out.rare_mut().perspective = Some(v);
                        }
                        true
                    }
                    (None, None) => {
                        if out.rare.perspective.is_some() {
                            out.rare_mut().perspective = None;
                        }
                        true
                    }
                    _ => {
                        let chosen = if progress < 0.5 { a } else { b };
                        if out.rare.perspective != chosen {
                            out.rare_mut().perspective = chosen;
                        }
                        false
                    }
                },
            }
        }
        // Steps, but its contents show all the way between (css-contain 2,
        // "Animating and Interpolating content-visibility").
        ContentVisibility => {
            use computed_style::ContentVisibility::Visible;
            let (a, b) = (from.rare.content_visibility, to.rare.content_visibility);
            match op {
                Op::Same => a == b,
                Op::Interpolable => false,
                Op::Write(progress, out) => {
                    let value = if a == b || progress <= 0.0 {
                        a
                    } else if progress >= 1.0 {
                        b
                    } else {
                        Visible
                    };
                    if out.rare.content_visibility != value {
                        out.rare_mut().content_visibility = value;
                    }
                    false
                }
            }
        }
        PerspectiveOrigin => field!(rare.perspective_origin),
        BackfaceVisibility => field!(effects.backface_visibility),
        TransformStyle => field!(effects.transform_style),
        ObjectFit => field!(rare.object_fit),
        ObjectPosition => field!(rare.object_position),
        AspectRatio => field!(rare.aspect_ratio),
        Clip => field!(rare.clip),
        ClipPath => field!(rare.clip_path),
        WebkitBoxOrient => field!(rare.box_orient),
        WebkitBoxDirection => field!(rare.box_direction),
        WebkitBoxPack => field!(rare.box_pack),
        WebkitBoxAlign => field!(rare.box_align),
        // A number, but not animatable (Blink's): a discrete step.
        WebkitBoxFlex => field!(@step [rare.box_flex] [rare_mut().box_flex]),
        WebkitBoxOrdinalGroup => field!(rare.box_ordinal_group),
        WebkitLineClamp => field!(rare.line_clamp),
        Contain => field!(rare.contain),
        ContainerType => field!(rare.container_type),
        ContainerName => field!(rare.container_name),
        ContainIntrinsicWidth => field!(rare.contain_intrinsic_width),
        ContainIntrinsicHeight => field!(rare.contain_intrinsic_height),
        FlexDirection => field!(flex.flex_direction),
        FlexWrap => field!(flex.flex_wrap),
        FlexGrow => field!(flex.flex_grow),
        FlexShrink => field!(flex.flex_shrink),
        FlexBasis => field!(flex.flex_basis),
        Order => field!(flex.order),
        JustifyContent => field!(flex.justify_content),
        AlignContent => field!(flex.align_content),
        AlignItems => field!(flex.align_items),
        AlignSelf => field!(flex.align_self),
        RowGap => field!(flex.row_gap),
        ColumnGap => field!(flex.column_gap),
        ZIndex => field!(box_data.z_index),
        GridTemplateColumns => field!(rare.grid_template_columns),
        GridTemplateRows => field!(rare.grid_template_rows),
        GridAutoColumns => field!(rare.grid_auto_columns),
        GridAutoRows => field!(rare.grid_auto_rows),
        GridAutoFlow => field!(rare.grid_auto_flow),
        GridTemplateAreas => field!(rare.grid_template_areas),
        GridRowStart => field!(rare.grid_row_start),
        GridRowEnd => field!(rare.grid_row_end),
        GridColumnStart => field!(rare.grid_column_start),
        GridColumnEnd => field!(rare.grid_column_end),
        JustifyItems => field!(flex.justify_items),
        JustifySelf => field!(flex.justify_self),
        Color => field!(color),
        FontFamily => field!(font.family),
        FontSize => field!(font.size),
        FontWeight => field!(font.weight),
        FontStyle => field!(font.style),
        FontStretch => field!(font.stretch),
        FontVariantLigatures => field!(font.variant_ligatures),
        FontVariantNumeric => field!(font.variant_numeric),
        FontVariantEastAsian => field!(font.variant_east_asian),
        FontVariantCaps => field!(font.variant_caps),
        FontVariantAlternates => field!(font.variant_alternates),
        FontVariantPosition => field!(font.variant_position),
        FontVariantEmoji => field!(font.variant_emoji),
        FontSizeAdjust => field!(font.size_adjust),
        FontLanguageOverride => field!(font.language_override),
        WebkitLocale => field!(font.locale),
        FontKerning => field!(font.kerning),
        FontOpticalSizing => field!(font.optical_sizing),
        FontFeatureSettings => field!(font.feature_settings),
        FontVariationSettings => field!(font.variation_settings),
        FontSynthesisWeight => field!(font.synthesis_weight),
        FontSynthesisStyle => field!(font.synthesis_style),
        FontSynthesisSmallCaps => field!(font.synthesis_small_caps),
        LineHeight => field!(line_height),
        TextAlign => field!(text_align),
        Direction => field!(rare_inherited.direction),
        UnicodeBidi => field!(unicode_bidi),
        VerticalAlign => field!(box_data.vertical_align),
        WhiteSpaceCollapse => field!(white_space_collapse),
        TextWrapMode => field!(text_wrap_mode),
        TextTransform => field!(text_transform),
        ListStyleType => field!(rare_inherited.list_style_type),
        ListStylePosition => field!(rare_inherited.list_style_position),
        ListStyleImage => field!(rare_inherited.list_style_image),
        TextOverflow => field!(text_overflow),
        Appearance => field!(appearance),
        LetterSpacing => field!(rare_inherited.letter_spacing),
        WordSpacing => field!(rare_inherited.word_spacing),
        TabSize => field!(rare_inherited.tab_size),
        TextIndent => field!(rare_inherited.text_indent),
        WordBreak => field!(rare_inherited.word_break),
        OverflowWrap => field!(rare_inherited.overflow_wrap),
        Fill => field!(svg.fill),
        FillOpacity => field!(svg.fill_opacity),
        FillRule => field!(svg.fill_rule),
        ClipRule => field!(svg.clip_rule),
        Stroke => field!(svg.stroke),
        StrokeOpacity => field!(svg.stroke_opacity),
        StrokeWidth => field!(svg.stroke_width),
        StrokeLinecap => field!(svg.stroke_linecap),
        StrokeLinejoin => field!(svg.stroke_linejoin),
        StrokeMiterlimit => field!(svg.stroke_miterlimit),
        StrokeDasharray => field!(svg.stroke_dasharray),
        StrokeDashoffset => field!(svg.stroke_dashoffset),
        TextAnchor => field!(svg.text_anchor),
        StopColor => field!(svg_non_inherited.stop_color),
        StopOpacity => field!(svg_non_inherited.stop_opacity),
        Cx => field!(svg_non_inherited.cx),
        Cy => field!(svg_non_inherited.cy),
        R => field!(svg_non_inherited.r),
        Rx => field!(svg_non_inherited.rx),
        Ry => field!(svg_non_inherited.ry),
        X => field!(svg_non_inherited.x),
        Y => field!(svg_non_inherited.y),
        D => field!(svg_non_inherited.d),
        Visibility => field!(visibility),
        WebkitTextSecurity => field!(rare_inherited.text_security),
        PointerEvents => field!(pointer_events),
        BorderCollapse => field!(rare_inherited.border_collapse),
        WebkitBorderHorizontalSpacing => field!(rare_inherited.border_spacing.horizontal),
        WebkitBorderVerticalSpacing => field!(rare_inherited.border_spacing.vertical),
        TableLayout => field!(table_layout),
        CaptionSide => field!(rare_inherited.caption_side),
        EmptyCells => field!(rare_inherited.empty_cells),
        ImageRendering => field!(rare_inherited.image_rendering),
        UserSelect => field!(rare_inherited.user_select),
        WebkitUserModify => field!(rare_inherited.user_modify),
        Hyphens => field!(rare_inherited.hyphens),
        ForcedColorAdjust => field!(rare_inherited.forced_color_adjust),
        PrintColorAdjust => field!(rare_inherited.print_color_adjust),
        ColorScheme => field!(rare_inherited.color_scheme),
        WebkitTapHighlightColor => field!(rare_inherited.tap_highlight_color),
        CaretColor => field!(rare_inherited.caret_color),
        ScrollbarColor => field!(rare_inherited.scrollbar_color),
        TextSizeAdjust => field!(rare_inherited.text_size_adjust),
        TextRendering => field!(font.text_rendering),
        WebkitFontSmoothing => field!(font.smoothing),
        Resize => field!(rare.resize),
        ScrollBehavior => field!(rare.scroll_behavior),
        OverflowAnchor => field!(rare.overflow_anchor),
        OverflowClipMargin => field!(rare.overflow_clip_margin),
        ScrollMarginTop => {
            field!(@ [rare.scroll_insets.margin.top] [scroll_insets_mut().margin.top])
        }
        ScrollMarginRight => {
            field!(@ [rare.scroll_insets.margin.right] [scroll_insets_mut().margin.right])
        }
        ScrollMarginBottom => {
            field!(@ [rare.scroll_insets.margin.bottom] [scroll_insets_mut().margin.bottom])
        }
        ScrollMarginLeft => {
            field!(@ [rare.scroll_insets.margin.left] [scroll_insets_mut().margin.left])
        }
        ScrollPaddingTop => {
            field!(@ [rare.scroll_insets.padding.top] [scroll_insets_mut().padding.top])
        }
        ScrollPaddingRight => {
            field!(@ [rare.scroll_insets.padding.right] [scroll_insets_mut().padding.right])
        }
        ScrollPaddingBottom => {
            field!(@ [rare.scroll_insets.padding.bottom] [scroll_insets_mut().padding.bottom])
        }
        ScrollPaddingLeft => {
            field!(@ [rare.scroll_insets.padding.left] [scroll_insets_mut().padding.left])
        }
        OverscrollBehaviorX => field!(rare.overscroll_behavior_x),
        OverscrollBehaviorY => field!(rare.overscroll_behavior_y),
        ScrollbarWidth => field!(rare.scrollbar_width),
        ScrollbarGutter => field!(rare.scrollbar_gutter),
        WillChange => field!(rare.will_change),
        TouchAction => field!(rare.touch_action),
        Cursor => field!(rare_inherited.cursor),
        BorderImageSource => field!(rare.border_image.source),
        BorderImageSlice => field!(rare.border_image.slice),
        BorderImageWidth => field!(rare.border_image.width),
        BorderImageOutset => field!(rare.border_image.outset),
        BorderImageRepeat => field!(rare.border_image.repeat),
        TransitionProperty => field!(transitions.property),
        TransitionDuration => field!(transitions.duration),
        TransitionTimingFunction => field!(transitions.timing_function),
        TransitionDelay => field!(transitions.delay),
        TransitionBehavior => field!(transitions.behavior),
        AnimationDuration => field!(rare.animations.duration),
        AnimationTimingFunction => field!(rare.animations.timing_function),
        AnimationDelay => field!(rare.animations.delay),
        AnimationIterationCount => field!(rare.animations.iteration_count),
        AnimationDirection => field!(rare.animations.direction),
        AnimationFillMode => field!(rare.animations.fill_mode),
        AnimationPlayState => field!(rare.animations.play_state),
        AnimationName => field!(rare.animations.name),
        AnimationTimeline => field!(rare.animations.timeline),
        AnimationRangeStart => field!(rare.animations.range_start),
        AnimationRangeEnd => field!(rare.animations.range_end),
    }
}

discrete!(
    Arc<[computed_style::TransitionProperty]>,
    Arc<[computed_style::EasingFunction]>,
    Arc<[computed_style::TransitionBehavior]>,
    Arc<[computed_style::PlaybackDirection]>,
    Arc<[computed_style::FillMode]>,
    Arc<[computed_style::AnimationPlayState]>,
    Arc<[computed_style::AnimationName]>,
    Arc<[computed_style::AnimationTimeline]>,
    Arc<[computed_style::AnimationRangeBoundary]>,
);

/// The `transition-*` and `animation-*` times and counts are never
/// animated.
impl Animate for Arc<[f32]> {
    fn animate(&self, _: &Self, _: f64, _: Context<'_>) -> Option<Self> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_animatable_all_matches_filtered_longhands_in_order() {
        let expected: Vec<LonghandId> = LonghandId::ALL
            .into_iter()
            .filter(|id| !id.is_logical() && id.animation_type() != AnimationType::NotAnimatable)
            .collect();
        let actual: Vec<LonghandId> = physical_animatable_all()
            .iter()
            .map(|&(id, _)| id)
            .collect();
        assert_eq!(actual, expected);
        for &(id, group) in physical_animatable_all() {
            assert_eq!(group, style_group(id));
            assert!(!group.is_empty(), "{id:?} must belong to a style group");
        }
    }

    #[test]
    fn diff_groups_detects_inline_and_every_arc_group_and_skips_shared() {
        let base = ComputedStyle::initial();
        assert_eq!(diff_groups(&base, &base), StyleGroupMask::NONE);

        // Pointer-shared clone has no differing groups.
        let cloned = base.clone();
        assert_eq!(diff_groups(&base, &cloned), StyleGroupMask::NONE);

        // Inline field change sets ONLY INLINE.
        let mut inline_changed = base.clone();
        inline_changed.opacity = 0.5;
        assert_eq!(diff_groups(&base, &inline_changed), StyleGroupMask::INLINE);

        // Each of the 11 Arc groups sets ONLY its own bit when mutated alone.
        let mut cases: Vec<(&str, ComputedStyle, StyleGroupMask, LonghandId)> = Vec::new();

        let mut s = base.clone();
        s.box_data_mut().width = Size::Px(42.0);
        cases.push(("box_data", s, StyleGroupMask::BOX_DATA, LonghandId::Width));

        let mut s = base.clone();
        s.surround_mut().margin.left =
            LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(8.0));
        cases.push((
            "surround",
            s,
            StyleGroupMask::SURROUND,
            LonghandId::MarginLeft,
        ));

        let mut s = base.clone();
        s.border_mut().width.top = 3.0;
        cases.push((
            "border",
            s,
            StyleGroupMask::BORDER,
            LonghandId::BorderTopWidth,
        ));

        let mut s = base.clone();
        s.flex_mut().flex_grow = 2.0;
        cases.push(("flex", s, StyleGroupMask::FLEX, LonghandId::FlexGrow));

        let mut s = base.clone();
        s.effects_mut().transform = Arc::new([TransformOperation::Translate(
            LengthPercentage::Px(10.0),
            LengthPercentage::Px(0.0),
        )]);
        cases.push(("effects", s, StyleGroupMask::EFFECTS, LonghandId::Transform));

        let mut s = base.clone();
        s.rare_mut().backdrop_filter = Arc::new([computed_style::FilterFunction::Blur(4.0)]);
        cases.push((
            "rare.backdrop_filter",
            s,
            StyleGroupMask::RARE,
            LonghandId::BackdropFilter,
        ));

        let mut s = base.clone();
        s.font_mut().size = 24.0;
        cases.push(("font", s, StyleGroupMask::FONT, LonghandId::FontSize));

        let mut s = base.clone();
        s.backgrounds_mut().background_position_x = Arc::new([PositionComponent {
            from_end: false,
            offset: LengthPercentage::Px(5.0),
        }]);
        cases.push((
            "backgrounds",
            s,
            StyleGroupMask::BACKGROUNDS,
            LonghandId::BackgroundPositionX,
        ));

        let mut s = base.clone();
        s.rare_mut().outline_width = 4.0;
        cases.push(("rare", s, StyleGroupMask::RARE, LonghandId::OutlineWidth));

        let mut s = base.clone();
        s.rare_inherited_mut().letter_spacing = Some(2.0);
        cases.push((
            "rare_inherited",
            s,
            StyleGroupMask::RARE_INHERITED,
            LonghandId::LetterSpacing,
        ));

        let mut s = base.clone();
        s.svg_mut().fill_opacity = 0.25;
        cases.push(("svg", s, StyleGroupMask::SVG, LonghandId::FillOpacity));

        let mut s = base.clone();
        s.svg_non_inherited_mut().stop_opacity = 0.5;
        cases.push((
            "svg_non_inherited",
            s,
            StyleGroupMask::SVG_NON_INHERITED,
            LonghandId::StopOpacity,
        ));

        for (label, mutated, expected_mask, id) in cases {
            let diff = diff_groups(&base, &mutated);
            assert_eq!(diff, expected_mask, "diff_groups for {label}");
            assert!(diff.intersects(style_group(id)), "style_group for {id:?}");
            assert!(!same_value(id, &base, &mutated));
        }
    }

    #[test]
    fn custom_property_interpolation_and_diff_groups() {
        use crate::property_registry::{PropertySyntax, SpecifiedCustomValue};
        use crate::values::ComputeContext;

        // `diff_groups` detects inherited and non-inherited variable changes
        // while staying empty for identical styles and unrelated `rare` changes.
        let base = ComputedStyle::initial();
        let mut inh = base.clone();
        inh.variables.set("--a".into(), Some("10px".into()));
        assert_eq!(diff_groups(&base, &inh), StyleGroupMask::VARIABLES);

        let mut non_inh = base.clone();
        non_inh
            .rare_mut()
            .non_inherited_variables
            .set("--b".into(), Some("20px".into()));
        assert_eq!(
            diff_groups(&base, &non_inh),
            StyleGroupMask(StyleGroupMask::RARE.0 | StyleGroupMask::VARIABLES.0)
        );

        let cx = ComputeContext::plain(16.0);
        let parse_val = |syntax: &str, text: &str| -> VariableValue {
            let syn = PropertySyntax::parse(syntax).expect("valid syntax");
            let spec = SpecifiedCustomValue::parse_for_syntax(text, &syn).expect("valid value");
            VariableValue::Typed(Arc::new(spec.compute(&cx)))
        };
        let interp = |syntax: &str, a: &str, b: &str, p: f64| -> (bool, String) {
            let va = parse_val(syntax, a);
            let vb = parse_val(syntax, b);
            let ok = interpolable_custom_value(Some(&va), Some(&vb), &base, &base);
            let out = interpolate_custom_value(Some(&va), Some(&vb), p, &base, &base)
                .expect("interpolated value");
            (ok, out.css_text().to_string())
        };

        assert_eq!(
            interp("<length>", "100px", "200px", 0.5),
            (true, "150px".into())
        );
        assert_eq!(interp("<number>", "10", "30", 0.25), (true, "15".into()));
        assert_eq!(
            interp("<percentage>", "20%", "80%", 0.5),
            (true, "50%".into())
        );
        assert_eq!(
            interp("<length-percentage>", "100px", "100%", 0.5),
            (true, "calc(50% + 50px)".into())
        );
        assert_eq!(
            interp("<color>", "rgb(100, 100, 100)", "rgb(200, 200, 200)", 0.5),
            (true, "rgb(150, 150, 150)".into())
        );
        // Integer rounds halves toward +infinity (1.5 -> 2, -0.5 -> 0).
        assert_eq!(interp("<integer>", "1", "2", 0.5), (true, "2".into()));
        assert_eq!(interp("<integer>", "-1", "0", 0.5), (true, "0".into()));
        assert_eq!(
            interp("<angle>", "0deg", "180deg", 0.5),
            (true, "90deg".into())
        );
        assert_eq!(interp("<time>", "1s", "3s", 0.5), (true, "2s".into()));
        assert_eq!(
            interp("<resolution>", "100dppx", "200dppx", 0.5),
            (true, "150dppx".into())
        );
        // Overshoot below 0 clamps resolution to 0dppx.
        assert_eq!(
            interp("<resolution>", "10dppx", "20dppx", -2.0),
            (true, "0dppx".into())
        );

        // Transform function preserves function spelling when kinds match,
        // promotes when primitives match, and decomposes to matrix3d when mismatched.
        assert_eq!(
            interp(
                "<transform-function>",
                "translateX(100px)",
                "translateX(200px)",
                0.5
            ),
            (true, "translateX(150px)".into())
        );
        assert_eq!(
            interp(
                "<transform-function>",
                "translateX(100px)",
                "translateY(200px)",
                0.5
            ),
            (true, "translate(50px, 100px)".into())
        );
        assert_eq!(
            interp("<transform-function>", "translateZ(100px)", "scale(4)", 0.5),
            (
                true,
                "matrix3d(2.5, 0, 0, 0, 0, 2.5, 0, 0, 0, 0, 1, 0, 0, 0, 50, 1)".into()
            )
        );
        assert_eq!(
            interp(
                "<transform-list>",
                "translateX(100px) scale(2)",
                "translateX(200px) scale(4)",
                0.5
            ),
            (true, "translateX(150px) scale(3)".into())
        );

        // Space (`+`) and comma (`#`) lists interpolate element-wise on equal length,
        // and step discretely at 50% on mismatched length.
        assert_eq!(
            interp("<length>+", "10px 20px", "30px 60px", 0.5),
            (true, "20px 40px".into())
        );
        assert_eq!(
            interp("<angle>#", "10deg, 20deg", "50deg, 60deg", 0.5),
            (true, "30deg, 40deg".into())
        );
        assert_eq!(
            interp("<length>+", "10px 20px", "30px", 0.25),
            (false, "10px 20px".into())
        );
        assert_eq!(
            interp("<length>+", "10px 20px", "30px", 0.5),
            (false, "30px".into())
        );

        // Non-interpolable types (`<custom-ident>`, mismatched union branches, `Raw`) step at 50%.
        assert_eq!(
            interp("<custom-ident>", "alpha", "beta", 0.49),
            (false, "alpha".into())
        );
        assert_eq!(
            interp("<custom-ident>", "alpha", "beta", 0.5),
            (false, "beta".into())
        );
        assert_eq!(
            interp("<number> | <percentage>", "10", "50%", 0.5),
            (false, "50%".into())
        );
        assert_eq!(
            interp(
                "<transform-function> | <transform-list>",
                "translateX(100px)",
                "translateX(200px) rotate(90deg)",
                0.5
            ),
            (false, "translateX(200px) rotate(90deg)".into())
        );
        let raw_a = VariableValue::Raw("one".into());
        let raw_b = VariableValue::Raw("two".into());
        assert!(!interpolable_custom_value(
            Some(&raw_a),
            Some(&raw_b),
            &base,
            &base
        ));
        assert_eq!(
            interpolate_custom_value(Some(&raw_a), Some(&raw_b), 0.25, &base, &base),
            Some(raw_a.clone())
        );
        assert_eq!(
            interpolate_custom_value(Some(&raw_a), Some(&raw_b), 0.5, &base, &base),
            Some(raw_b.clone())
        );

        // `<color>` resolves `currentcolor` against each endpoint style's `color`.
        let mut from_s = base.clone();
        from_s.color = ComputedColor::Rgba(Color::rgb(100, 100, 100));
        let mut to_s = base.clone();
        to_s.color = ComputedColor::Rgba(Color::rgb(100, 100, 100));
        let cc = parse_val("<color>", "currentcolor");
        let c200 = parse_val("<color>", "rgb(200, 200, 200)");
        let mixed = interpolate_custom_value(Some(&cc), Some(&c200), 0.5, &from_s, &to_s)
            .expect("currentcolor mixes");
        assert_eq!(mixed.css_text().as_ref(), "rgb(150, 150, 150)");
    }
}
