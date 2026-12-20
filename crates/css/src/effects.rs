//! `transform` functions (2D and 3D), individual transform properties
//! (`translate`, `scale`, `rotate`), `transform-origin`, `transform-box`,
//! `transform-style`, `perspective`, `perspective-origin`, and
//! `backface-visibility`.

use std::sync::Arc;

use computed_style::{
    BackfaceVisibility, Rotate, Scale, TransformOperation, TransformStyle, Translate,
};
use cssparser::{Parser, Token, match_ignore_ascii_case};

use crate::background::Angle;
use crate::values::{
    ComputeContext, Length, LengthPercentage, ParseResult, parse_number, write_number,
};

/// One specified transform function as written: lengths may still be in
/// `em`, and the single-axis forms and omitted arguments are kept for
/// serialization.
#[derive(Debug, Clone, PartialEq)]
pub enum TransformFunction {
    /// `translate(x)` (y is 0) or `translate(x, y)`.
    Translate(LengthPercentage, Option<LengthPercentage>),
    TranslateX(LengthPercentage),
    TranslateY(LengthPercentage),
    TranslateZ(Length),
    Translate3d(LengthPercentage, LengthPercentage, Length),
    /// `scale(s)` (both axes) or `scale(x, y)`. Percentages are normalized to
    /// numbers (`250%` -> `2.5`) per CSS Transforms 2.
    Scale(f32, Option<f32>),
    ScaleX(f32),
    ScaleY(f32),
    ScaleZ(f32),
    Scale3d(f32, f32, f32),
    /// `rotate(a)`, or `rotateZ(a)` (`true`), which is the same rotation.
    Rotate(Angle, bool),
    RotateX(Angle),
    RotateY(Angle),
    Rotate3d(f32, f32, f32, Angle),
    /// `skew(x)` (y is 0) or `skew(x, y)`.
    Skew(Angle, Option<Angle>),
    SkewX(Angle),
    SkewY(Angle),
    /// `perspective(<length [0,∞]> | none)`.
    Perspective(Option<Length>),
    Matrix([f32; 6]),
    Matrix3d(Box<[f64; 16]>),
}

impl TransformFunction {
    pub(crate) fn any_unit(&self, pred: fn(crate::values::LengthUnit) -> bool) -> bool {
        match self {
            Self::Translate(x, y) => {
                x.any_unit(pred) || y.as_ref().is_some_and(|v| v.any_unit(pred))
            }
            Self::TranslateX(v) | Self::TranslateY(v) => v.any_unit(pred),
            Self::TranslateZ(v) => v.any_unit(pred),
            Self::Translate3d(x, y, z) => x.any_unit(pred) || y.any_unit(pred) || z.any_unit(pred),
            Self::Perspective(Some(len)) => len.any_unit(pred),
            Self::Scale(..)
            | Self::ScaleX(_)
            | Self::ScaleY(_)
            | Self::ScaleZ(_)
            | Self::Scale3d(..)
            | Self::Rotate(..)
            | Self::RotateX(_)
            | Self::RotateY(_)
            | Self::Rotate3d(..)
            | Self::Skew(..)
            | Self::SkewX(_)
            | Self::SkewY(_)
            | Self::Perspective(None)
            | Self::Matrix(_)
            | Self::Matrix3d(_) => false,
        }
    }

    /// Returns the CSS function spelling preserved for registered custom
    /// properties.
    pub(crate) fn kind(&self) -> computed_style::TransformFunctionKind {
        use computed_style::TransformFunctionKind as K;
        match self {
            Self::Translate(..) => K::Translate,
            Self::TranslateX(_) => K::TranslateX,
            Self::TranslateY(_) => K::TranslateY,
            Self::TranslateZ(_) => K::TranslateZ,
            Self::Translate3d(..) => K::Translate3d,
            Self::Scale(..) => K::Scale,
            Self::ScaleX(_) => K::ScaleX,
            Self::ScaleY(_) => K::ScaleY,
            Self::ScaleZ(_) => K::ScaleZ,
            Self::Scale3d(..) => K::Scale3d,
            Self::Rotate(_, false) => K::Rotate,
            Self::Rotate(_, true) => K::RotateZ,
            Self::RotateX(_) => K::RotateX,
            Self::RotateY(_) => K::RotateY,
            Self::Rotate3d(..) => K::Rotate3d,
            Self::Skew(..) => K::Skew,
            Self::SkewX(_) => K::SkewX,
            Self::SkewY(_) => K::SkewY,
            Self::Perspective(_) => K::Perspective,
            Self::Matrix(_) => K::Matrix,
            Self::Matrix3d(_) => K::Matrix3d,
        }
    }

    /// Computes this single transform function into a [`TransformOperation`].
    pub(crate) fn compute_one(&self, cx: &ComputeContext) -> TransformOperation {
        let translate = |x: &LengthPercentage, y: &LengthPercentage| {
            TransformOperation::Translate(x.compute(cx), y.compute(cx))
        };
        match self {
            Self::Translate(x, y) => translate(x, y.as_ref().unwrap_or(&ZERO)),
            Self::TranslateX(x) => translate(x, &ZERO),
            Self::TranslateY(y) => translate(&ZERO, y),
            Self::TranslateZ(z) => TransformOperation::Translate3d(
                computed_style::LengthPercentage::ZERO,
                computed_style::LengthPercentage::ZERO,
                z.to_px(cx),
            ),
            Self::Translate3d(x, y, z) => {
                TransformOperation::Translate3d(x.compute(cx), y.compute(cx), z.to_px(cx))
            }
            Self::Scale(x, y) => TransformOperation::Scale(*x, y.unwrap_or(*x)),
            Self::ScaleX(x) => TransformOperation::Scale(*x, 1.0),
            Self::ScaleY(y) => TransformOperation::Scale(1.0, *y),
            Self::ScaleZ(z) => TransformOperation::Scale3d(1.0, 1.0, *z),
            Self::Scale3d(x, y, z) => TransformOperation::Scale3d(*x, *y, *z),
            Self::Rotate(a, _) => TransformOperation::Rotate(a.degrees()),
            Self::RotateX(a) => TransformOperation::Rotate3d(1.0, 0.0, 0.0, a.degrees()),
            Self::RotateY(a) => TransformOperation::Rotate3d(0.0, 1.0, 0.0, a.degrees()),
            Self::Rotate3d(x, y, z, a) => TransformOperation::Rotate3d(*x, *y, *z, a.degrees()),
            Self::Skew(x, y) => {
                TransformOperation::Skew(x.degrees(), y.map_or(0.0, Angle::degrees))
            }
            Self::SkewX(x) => TransformOperation::SkewX(x.degrees()),
            Self::SkewY(y) => TransformOperation::SkewY(y.degrees()),
            Self::Perspective(None) => TransformOperation::Perspective(None),
            Self::Perspective(Some(len)) => {
                TransformOperation::Perspective(Some(len.to_px(cx).max(0.0)))
            }
            Self::Matrix(m) => TransformOperation::Matrix(*m),
            Self::Matrix3d(m) => TransformOperation::Matrix3d(m.clone()),
        }
    }

    /// Serializes this function at computed-value time (lengths absolutized to
    /// `px`, angles to `deg`), preserving the CSS function name (`rotateX`,
    /// `translateX`, `scale(4)`, ...) per CSS Properties and Values 1.
    pub(crate) fn to_computed_css(&self, cx: &ComputeContext, dest: &mut String) {
        let lp = |v: &LengthPercentage, dest: &mut String| {
            crate::computed::length_percentage(&v.compute(cx), dest);
        };
        let deg = |a: Angle, dest: &mut String| {
            let d = a.degrees();
            write_number(dest, if d == 0.0 { 0.0 } else { d }.into());
            dest.push_str("deg");
        };
        let num = |n: f32, dest: &mut String| {
            write_number(dest, if n == 0.0 { 0.0 } else { n }.into());
        };
        match self {
            Self::Translate(x, y) => {
                dest.push_str("translate(");
                lp(x, dest);
                if let Some(y) = y {
                    let cy = y.compute(cx);
                    if cy != computed_style::LengthPercentage::ZERO {
                        dest.push_str(", ");
                        crate::computed::length_percentage(&cy, dest);
                    }
                }
                dest.push(')');
            }
            Self::TranslateX(x) => {
                dest.push_str("translateX(");
                lp(x, dest);
                dest.push(')');
            }
            Self::TranslateY(y) => {
                dest.push_str("translateY(");
                lp(y, dest);
                dest.push(')');
            }
            Self::TranslateZ(z) => {
                dest.push_str("translateZ(");
                crate::computed::px_to_css(z.to_px(cx), dest);
                dest.push(')');
            }
            Self::Translate3d(x, y, z) => {
                dest.push_str("translate3d(");
                lp(x, dest);
                dest.push_str(", ");
                lp(y, dest);
                dest.push_str(", ");
                crate::computed::px_to_css(z.to_px(cx), dest);
                dest.push(')');
            }
            Self::Scale(x, y) => {
                dest.push_str("scale(");
                num(*x, dest);
                if let Some(y) = y
                    && *y != *x
                {
                    dest.push_str(", ");
                    num(*y, dest);
                }
                dest.push(')');
            }
            Self::ScaleX(x) => {
                dest.push_str("scaleX(");
                num(*x, dest);
                dest.push(')');
            }
            Self::ScaleY(y) => {
                dest.push_str("scaleY(");
                num(*y, dest);
                dest.push(')');
            }
            Self::ScaleZ(z) => {
                dest.push_str("scaleZ(");
                num(*z, dest);
                dest.push(')');
            }
            Self::Scale3d(x, y, z) => {
                dest.push_str("scale3d(");
                num(*x, dest);
                dest.push_str(", ");
                num(*y, dest);
                dest.push_str(", ");
                num(*z, dest);
                dest.push(')');
            }
            Self::Rotate(a, is_z) => {
                dest.push_str(if *is_z { "rotateZ(" } else { "rotate(" });
                deg(*a, dest);
                dest.push(')');
            }
            Self::RotateX(a) => {
                dest.push_str("rotateX(");
                deg(*a, dest);
                dest.push(')');
            }
            Self::RotateY(a) => {
                dest.push_str("rotateY(");
                deg(*a, dest);
                dest.push(')');
            }
            Self::Rotate3d(x, y, z, a) => {
                dest.push_str("rotate3d(");
                num(*x, dest);
                dest.push_str(", ");
                num(*y, dest);
                dest.push_str(", ");
                num(*z, dest);
                dest.push_str(", ");
                deg(*a, dest);
                dest.push(')');
            }
            Self::Skew(x, y) => {
                dest.push_str("skew(");
                deg(*x, dest);
                if let Some(y) = y
                    && y.degrees() != 0.0
                {
                    dest.push_str(", ");
                    deg(*y, dest);
                }
                dest.push(')');
            }
            Self::SkewX(x) => {
                dest.push_str("skewX(");
                deg(*x, dest);
                dest.push(')');
            }
            Self::SkewY(y) => {
                dest.push_str("skewY(");
                deg(*y, dest);
                dest.push(')');
            }
            Self::Perspective(None) => dest.push_str("perspective(none)"),
            Self::Perspective(Some(len)) => {
                dest.push_str("perspective(");
                crate::computed::px_to_css(len.to_px(cx).max(0.0), dest);
                dest.push(')');
            }
            Self::Matrix(m) => {
                dest.push_str("matrix(");
                for (i, v) in m.iter().enumerate() {
                    if i > 0 {
                        dest.push_str(", ");
                    }
                    num(*v, dest);
                }
                dest.push(')');
            }
            Self::Matrix3d(m) => {
                dest.push_str("matrix3d(");
                for (i, v) in m.iter().enumerate() {
                    if i > 0 {
                        dest.push_str(", ");
                    }
                    write_number(dest, if *v == 0.0 { 0.0 } else { *v });
                }
                dest.push(')');
            }
        }
    }
}

/// Serializes an already-computed or interpolated [`CustomTransformOp`] in
/// canonical CSS computed-value form, preserving its [`TransformFunctionKind`].
pub(crate) fn write_custom_transform_op(op: &computed_style::CustomTransformOp, dest: &mut String) {
    use computed_style::LengthPercentage as Lp;
    use computed_style::TransformFunctionKind as K;
    let deg = |d: f32, dest: &mut String| {
        write_number(dest, if d == 0.0 { 0.0 } else { d }.into());
        dest.push_str("deg");
    };
    let num = |n: f32, dest: &mut String| {
        write_number(dest, if n == 0.0 { 0.0 } else { n }.into());
    };
    let is_zero_lp = |v: &Lp| matches!(v, Lp::Px(p) | Lp::Percent(p) if *p == 0.0);
    match (&op.kind, &op.op) {
        (K::TranslateX, TransformOperation::Translate(x, _)) => {
            dest.push_str("translateX(");
            crate::computed::length_percentage(x, dest);
            dest.push(')');
        }
        (K::TranslateY, TransformOperation::Translate(_, y)) => {
            dest.push_str("translateY(");
            crate::computed::length_percentage(y, dest);
            dest.push(')');
        }
        (_, TransformOperation::Translate(x, y)) => {
            dest.push_str("translate(");
            crate::computed::length_percentage(x, dest);
            if !is_zero_lp(y) {
                dest.push_str(", ");
                crate::computed::length_percentage(y, dest);
            }
            dest.push(')');
        }
        (K::TranslateZ, TransformOperation::Translate3d(_, _, z)) => {
            dest.push_str("translateZ(");
            crate::computed::px_to_css(if *z == 0.0 { 0.0 } else { *z }, dest);
            dest.push(')');
        }
        (_, TransformOperation::Translate3d(x, y, z)) => {
            dest.push_str("translate3d(");
            crate::computed::length_percentage(x, dest);
            dest.push_str(", ");
            crate::computed::length_percentage(y, dest);
            dest.push_str(", ");
            crate::computed::px_to_css(if *z == 0.0 { 0.0 } else { *z }, dest);
            dest.push(')');
        }
        (K::ScaleX, TransformOperation::Scale(x, _)) => {
            dest.push_str("scaleX(");
            num(*x, dest);
            dest.push(')');
        }
        (K::ScaleY, TransformOperation::Scale(_, y)) => {
            dest.push_str("scaleY(");
            num(*y, dest);
            dest.push(')');
        }
        (_, TransformOperation::Scale(x, y)) => {
            dest.push_str("scale(");
            num(*x, dest);
            if *y != *x {
                dest.push_str(", ");
                num(*y, dest);
            }
            dest.push(')');
        }
        (K::ScaleZ, TransformOperation::Scale3d(_, _, z)) => {
            dest.push_str("scaleZ(");
            num(*z, dest);
            dest.push(')');
        }
        (_, TransformOperation::Scale3d(x, y, z)) => {
            dest.push_str("scale3d(");
            num(*x, dest);
            dest.push_str(", ");
            num(*y, dest);
            dest.push_str(", ");
            num(*z, dest);
            dest.push(')');
        }
        (K::RotateZ, TransformOperation::Rotate(a)) => {
            dest.push_str("rotateZ(");
            deg(*a, dest);
            dest.push(')');
        }
        (_, TransformOperation::Rotate(a)) => {
            dest.push_str("rotate(");
            deg(*a, dest);
            dest.push(')');
        }
        (K::RotateX, TransformOperation::Rotate3d(_, _, _, a)) => {
            dest.push_str("rotateX(");
            deg(*a, dest);
            dest.push(')');
        }
        (K::RotateY, TransformOperation::Rotate3d(_, _, _, a)) => {
            dest.push_str("rotateY(");
            deg(*a, dest);
            dest.push(')');
        }
        (_, TransformOperation::Rotate3d(x, y, z, a)) => {
            dest.push_str("rotate3d(");
            num(*x, dest);
            dest.push_str(", ");
            num(*y, dest);
            dest.push_str(", ");
            num(*z, dest);
            dest.push_str(", ");
            deg(*a, dest);
            dest.push(')');
        }
        (_, TransformOperation::Skew(x, y)) => {
            dest.push_str("skew(");
            deg(*x, dest);
            if *y != 0.0 {
                dest.push_str(", ");
                deg(*y, dest);
            }
            dest.push(')');
        }
        (_, TransformOperation::SkewX(x)) => {
            dest.push_str("skewX(");
            deg(*x, dest);
            dest.push(')');
        }
        (_, TransformOperation::SkewY(y)) => {
            dest.push_str("skewY(");
            deg(*y, dest);
            dest.push(')');
        }
        (_, TransformOperation::Perspective(None)) => dest.push_str("perspective(none)"),
        (_, TransformOperation::Perspective(Some(d))) => {
            dest.push_str("perspective(");
            crate::computed::px_to_css(if *d == 0.0 { 0.0 } else { *d }, dest);
            dest.push(')');
        }
        (_, TransformOperation::Matrix(m)) => {
            dest.push_str("matrix(");
            for (i, v) in m.iter().enumerate() {
                if i > 0 {
                    dest.push_str(", ");
                }
                num(*v, dest);
            }
            dest.push(')');
        }
        (_, TransformOperation::Matrix3d(m)) => {
            dest.push_str("matrix3d(");
            for (i, v) in m.iter().enumerate() {
                if i > 0 {
                    dest.push_str(", ");
                }
                write_number(dest, if *v == 0.0 { 0.0 } else { *v });
            }
            dest.push(')');
        }
        (_, TransformOperation::Interpolated { .. }) => {
            dest.push_str("matrix(1, 0, 0, 1, 0, 0)");
        }
    }
}

const ZERO: LengthPercentage = LengthPercentage::Percent(0.0);

/// `<number> | <percentage>` for `scale` and `scale*()` (css-transforms 2:
/// percentages divide by 100 into numbers).
fn parse_scale_factor<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, f32> {
    if let Ok(value) = input.try_parse(parse_number) {
        return Ok(value);
    }
    if let Ok(percent) = input.try_parse(crate::calc::parse_percentage) {
        return Ok(percent / 100.0);
    }
    let location = input.current_source_location();
    match *input.next()? {
        Token::Percentage { unit_value, .. } => Ok(unit_value),
        _ => Err(location.new_custom_error(())),
    }
}

/// `none | <transform-function>+`.
pub(crate) fn parse_transform<'i>(
    input: &mut Parser<'i, '_>,
) -> ParseResult<'i, Arc<[TransformFunction]>> {
    if input.try_parse(|i| i.expect_ident_matching("none")).is_ok() {
        return Ok(Arc::new([]));
    }
    let mut functions = vec![parse_function(input)?];
    while let Ok(function) = input.try_parse(parse_function) {
        functions.push(function);
    }
    Ok(functions.into())
}

pub(crate) fn parse_function<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, TransformFunction> {
    let location = input.current_source_location();
    let name = match input.next()? {
        Token::Function(name) => name.clone(),
        _ => return Err(location.new_custom_error(())),
    };
    input.parse_nested_block(|input| {
        let lp = |i: &mut Parser<'i, '_>| LengthPercentage::parse(i, true);
        let len = |i: &mut Parser<'i, '_>| Length::parse(i, true);
        let comma_then = |i: &mut Parser<'i, '_>| i.try_parse(|i| i.expect_comma()).is_ok();
        match_ignore_ascii_case! { &name,
            "translate" => {
                let x = lp(input)?;
                let y = if comma_then(input) { Some(lp(input)?) } else { None };
                Ok(TransformFunction::Translate(x, y))
            },
            "translatex" => Ok(TransformFunction::TranslateX(lp(input)?)),
            "translatey" => Ok(TransformFunction::TranslateY(lp(input)?)),
            "translatez" => Ok(TransformFunction::TranslateZ(len(input)?)),
            "translate3d" => {
                let x = lp(input)?;
                input.expect_comma()?;
                let y = lp(input)?;
                input.expect_comma()?;
                let z = len(input)?;
                Ok(TransformFunction::Translate3d(x, y, z))
            },
            "scale" => {
                let x = parse_scale_factor(input)?;
                let y = if comma_then(input) { Some(parse_scale_factor(input)?) } else { None };
                Ok(TransformFunction::Scale(x, y))
            },
            "scalex" => Ok(TransformFunction::ScaleX(parse_scale_factor(input)?)),
            "scaley" => Ok(TransformFunction::ScaleY(parse_scale_factor(input)?)),
            "scalez" => Ok(TransformFunction::ScaleZ(parse_scale_factor(input)?)),
            "scale3d" => {
                let x = parse_scale_factor(input)?;
                input.expect_comma()?;
                let y = parse_scale_factor(input)?;
                input.expect_comma()?;
                let z = parse_scale_factor(input)?;
                Ok(TransformFunction::Scale3d(x, y, z))
            },
            "rotate" => Ok(TransformFunction::Rotate(Angle::parse_or_zero(input)?, false)),
            "rotatez" => Ok(TransformFunction::Rotate(Angle::parse_or_zero(input)?, true)),
            "rotatex" => Ok(TransformFunction::RotateX(Angle::parse_or_zero(input)?)),
            "rotatey" => Ok(TransformFunction::RotateY(Angle::parse_or_zero(input)?)),
            "rotate3d" => {
                let x = parse_number(input)?;
                input.expect_comma()?;
                let y = parse_number(input)?;
                input.expect_comma()?;
                let z = parse_number(input)?;
                input.expect_comma()?;
                let angle = Angle::parse_or_zero(input)?;
                Ok(TransformFunction::Rotate3d(x, y, z, angle))
            },
            "skew" => {
                let x = Angle::parse_or_zero(input)?;
                let y = if comma_then(input) { Some(Angle::parse_or_zero(input)?) } else { None };
                Ok(TransformFunction::Skew(x, y))
            },
            "skewx" => Ok(TransformFunction::SkewX(Angle::parse_or_zero(input)?)),
            "skewy" => Ok(TransformFunction::SkewY(Angle::parse_or_zero(input)?)),
            "perspective" => {
                if input.try_parse(|i| i.expect_ident_matching("none")).is_ok() {
                    Ok(TransformFunction::Perspective(None))
                } else {
                    Ok(TransformFunction::Perspective(Some(Length::parse(input, false)?)))
                }
            },
            "matrix" => {
                let mut m = [0.0; 6];
                for (i, value) in m.iter_mut().enumerate() {
                    if i > 0 {
                        input.expect_comma()?;
                    }
                    *value = parse_number(input)?;
                }
                Ok(TransformFunction::Matrix(m))
            },
            "matrix3d" => {
                let mut m = [0.0_f64; 16];
                for (i, value) in m.iter_mut().enumerate() {
                    if i > 0 {
                        input.expect_comma()?;
                    }
                    *value = f64::from(parse_number(input)?);
                }
                Ok(TransformFunction::Matrix3d(Box::new(m)))
            },
            _ => Err(input.new_custom_error(())),
        }
    })
}

pub(crate) fn compute_transform(
    functions: &[TransformFunction],
    cx: &ComputeContext,
) -> Arc<[TransformOperation]> {
    functions.iter().map(|f| f.compute_one(cx)).collect()
}

/// `none`, or the functions separated by spaces, with Chrome's names
/// (`translateX`).
pub(crate) fn transform_to_css(functions: &[TransformFunction], dest: &mut String) {
    if functions.is_empty() {
        dest.push_str("none");
        return;
    }
    for (i, function) in functions.iter().enumerate() {
        if i > 0 {
            dest.push(' ');
        }
        let number = |dest: &mut String, v: f32| write_number(dest, v.into());
        match function {
            TransformFunction::Translate(x, y) => {
                dest.push_str("translate(");
                x.to_css(dest);
                if let Some(y) = y {
                    dest.push_str(", ");
                    y.to_css(dest);
                }
            }
            TransformFunction::TranslateX(x) => {
                dest.push_str("translateX(");
                x.to_css(dest);
            }
            TransformFunction::TranslateY(y) => {
                dest.push_str("translateY(");
                y.to_css(dest);
            }
            TransformFunction::TranslateZ(z) => {
                dest.push_str("translateZ(");
                z.to_css(dest);
            }
            TransformFunction::Translate3d(x, y, z) => {
                dest.push_str("translate3d(");
                x.to_css(dest);
                dest.push_str(", ");
                y.to_css(dest);
                dest.push_str(", ");
                z.to_css(dest);
            }
            TransformFunction::Scale(x, y) => {
                dest.push_str("scale(");
                number(dest, *x);
                if let Some(y) = y {
                    dest.push_str(", ");
                    number(dest, *y);
                }
            }
            TransformFunction::ScaleX(x) => {
                dest.push_str("scaleX(");
                number(dest, *x);
            }
            TransformFunction::ScaleY(y) => {
                dest.push_str("scaleY(");
                number(dest, *y);
            }
            TransformFunction::ScaleZ(z) => {
                dest.push_str("scaleZ(");
                number(dest, *z);
            }
            TransformFunction::Scale3d(x, y, z) => {
                dest.push_str("scale3d(");
                number(dest, *x);
                dest.push_str(", ");
                number(dest, *y);
                dest.push_str(", ");
                number(dest, *z);
            }
            TransformFunction::Rotate(a, z) => {
                dest.push_str(if *z { "rotateZ(" } else { "rotate(" });
                a.to_css(dest);
            }
            TransformFunction::RotateX(a) => {
                dest.push_str("rotateX(");
                a.to_css(dest);
            }
            TransformFunction::RotateY(a) => {
                dest.push_str("rotateY(");
                a.to_css(dest);
            }
            TransformFunction::Rotate3d(x, y, z, a) => {
                dest.push_str("rotate3d(");
                number(dest, *x);
                dest.push_str(", ");
                number(dest, *y);
                dest.push_str(", ");
                number(dest, *z);
                dest.push_str(", ");
                a.to_css(dest);
            }
            TransformFunction::Skew(x, y) => {
                dest.push_str("skew(");
                x.to_css(dest);
                if let Some(y) = y {
                    dest.push_str(", ");
                    y.to_css(dest);
                }
            }
            TransformFunction::SkewX(x) => {
                dest.push_str("skewX(");
                x.to_css(dest);
            }
            TransformFunction::SkewY(y) => {
                dest.push_str("skewY(");
                y.to_css(dest);
            }
            TransformFunction::Perspective(None) => {
                dest.push_str("perspective(none");
            }
            TransformFunction::Perspective(Some(len)) => {
                dest.push_str("perspective(");
                len.to_css(dest);
            }
            TransformFunction::Matrix(m) => {
                dest.push_str("matrix(");
                for (i, v) in m.iter().copied().enumerate() {
                    if i > 0 {
                        dest.push_str(", ");
                    }
                    number(dest, v);
                }
            }
            TransformFunction::Matrix3d(m) => {
                dest.push_str("matrix3d(");
                for (i, v) in m.iter().copied().enumerate() {
                    if i > 0 {
                        dest.push_str(", ");
                    }
                    write_number(dest, v);
                }
            }
        }
        dest.push(')');
    }
}

/// Specified `translate` property (`none` is represented as `None`).
#[derive(Debug, Clone, PartialEq)]
pub struct SpecifiedTranslate {
    pub x: LengthPercentage,
    pub y: Option<LengthPercentage>,
    pub z: Option<Length>,
}

impl SpecifiedTranslate {
    pub(crate) fn any_unit(&self, pred: fn(crate::values::LengthUnit) -> bool) -> bool {
        self.x.any_unit(pred)
            || self.y.as_ref().is_some_and(|v| v.any_unit(pred))
            || self.z.as_ref().is_some_and(|v| v.any_unit(pred))
    }
}

/// `none | <length-percentage> [ <length-percentage> <length>? ]?`.
pub(crate) fn parse_translate<'i>(
    input: &mut Parser<'i, '_>,
) -> ParseResult<'i, Option<SpecifiedTranslate>> {
    if input.try_parse(|i| i.expect_ident_matching("none")).is_ok() {
        return Ok(None);
    }
    let x = LengthPercentage::parse(input, true)?;
    let y = input.try_parse(|i| LengthPercentage::parse(i, true)).ok();
    let z = if y.is_some() {
        input.try_parse(|i| Length::parse(i, true)).ok()
    } else {
        None
    };
    Ok(Some(SpecifiedTranslate { x, y, z }))
}

pub(crate) fn compute_translate(
    value: Option<&SpecifiedTranslate>,
    cx: &ComputeContext,
) -> Option<Translate> {
    let v = value?;
    Some(Translate {
        x: v.x.compute(cx),
        y: v.y
            .as_ref()
            .map_or(computed_style::LengthPercentage::ZERO, |y| y.compute(cx)),
        z: v.z.as_ref().map_or(0.0, |z| z.to_px(cx)),
    })
}

pub(crate) fn specified_translate_to_css(value: Option<&SpecifiedTranslate>, dest: &mut String) {
    let Some(v) = value else {
        dest.push_str("none");
        return;
    };
    v.x.to_css(dest);
    let has_z = v.z.as_ref().is_some_and(|z| !z.is_zero_px());
    if let Some(y) = &v.y
        && (has_z || !y.is_zero_px())
    {
        dest.push(' ');
        y.to_css(dest);
        if has_z && let Some(z) = &v.z {
            dest.push(' ');
            z.to_css(dest);
        }
    }
}

/// Specified `scale` property (`none` is represented as `None`).
#[derive(Debug, Clone, PartialEq)]
pub struct SpecifiedScale {
    pub x: f32,
    pub y: Option<f32>,
    pub z: Option<f32>,
}

/// `none | [ <number> | <percentage> ]{1,3}`.
pub(crate) fn parse_scale<'i>(
    input: &mut Parser<'i, '_>,
) -> ParseResult<'i, Option<SpecifiedScale>> {
    if input.try_parse(|i| i.expect_ident_matching("none")).is_ok() {
        return Ok(None);
    }
    let x = parse_scale_factor(input)?;
    let y = input.try_parse(parse_scale_factor).ok();
    let z = if y.is_some() {
        input.try_parse(parse_scale_factor).ok()
    } else {
        None
    };
    Ok(Some(SpecifiedScale { x, y, z }))
}

pub(crate) fn compute_scale(value: Option<&SpecifiedScale>) -> Option<Scale> {
    let v = value?;
    Some(Scale {
        x: v.x,
        y: v.y.unwrap_or(v.x),
        z: v.z.unwrap_or(1.0),
    })
}

pub(crate) fn specified_scale_to_css(value: Option<&SpecifiedScale>, dest: &mut String) {
    let Some(v) = value else {
        dest.push_str("none");
        return;
    };
    write_number(dest, v.x.into());
    let has_z = v.z.is_some_and(|z| z != 1.0);
    if has_z {
        dest.push(' ');
        write_number(dest, v.y.unwrap_or(v.x).into());
        dest.push(' ');
        write_number(dest, v.z.unwrap_or(1.0).into());
    } else if let Some(y) = v.y
        && y != v.x
    {
        dest.push(' ');
        write_number(dest, y.into());
    }
}

/// Axis specified on the `rotate` property.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RotateAxis {
    X,
    Y,
    Z,
    Vector(f32, f32, f32),
}

/// Specified `rotate` property (`none` is represented as `None`).
#[derive(Debug, Clone, PartialEq)]
pub struct SpecifiedRotate {
    pub axis: Option<RotateAxis>,
    pub angle: Angle,
}

fn parse_rotate_axis<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, RotateAxis> {
    if let Ok(axis) = input.try_parse(|i| {
        let location = i.current_source_location();
        let ident = i.expect_ident()?;
        Ok(match_ignore_ascii_case! { ident,
            "x" => RotateAxis::X,
            "y" => RotateAxis::Y,
            "z" => RotateAxis::Z,
            _ => return Err(location.new_custom_error::<(), ()>(())),
        })
    }) {
        return Ok(axis);
    }
    let x = parse_number(input)?;
    let y = parse_number(input)?;
    let z = parse_number(input)?;
    Ok(RotateAxis::Vector(x, y, z))
}

/// `none | <angle> | [ x | y | z | <number>{3} ] && <angle>`.
pub(crate) fn parse_rotate<'i>(
    input: &mut Parser<'i, '_>,
) -> ParseResult<'i, Option<SpecifiedRotate>> {
    if input.try_parse(|i| i.expect_ident_matching("none")).is_ok() {
        return Ok(None);
    }
    if let Ok(angle) = input.try_parse(Angle::parse) {
        let axis = input.try_parse(parse_rotate_axis).ok();
        return Ok(Some(SpecifiedRotate { axis, angle }));
    }
    let axis = parse_rotate_axis(input)?;
    let angle = Angle::parse(input)?;
    Ok(Some(SpecifiedRotate {
        axis: Some(axis),
        angle,
    }))
}

pub(crate) fn compute_rotate(value: Option<&SpecifiedRotate>) -> Option<Rotate> {
    let v = value?;
    let deg = v.angle.degrees();
    Some(match v.axis {
        None | Some(RotateAxis::Z) => Rotate::z(deg),
        Some(RotateAxis::X) => Rotate {
            axis: [1.0, 0.0, 0.0],
            angle: deg,
        },
        Some(RotateAxis::Y) => Rotate {
            axis: [0.0, 1.0, 0.0],
            angle: deg,
        },
        Some(RotateAxis::Vector(x, y, z)) => Rotate::from_axis_angle(x, y, z, deg),
    })
}

pub(crate) fn specified_rotate_to_css(value: Option<&SpecifiedRotate>, dest: &mut String) {
    let Some(v) = value else {
        dest.push_str("none");
        return;
    };
    let mut angle = v.angle;
    match v.axis {
        None | Some(RotateAxis::Z) => {}
        Some(RotateAxis::X) => dest.push_str("x "),
        Some(RotateAxis::Y) => dest.push_str("y "),
        Some(RotateAxis::Vector(x, y, z)) => {
            if x != 0.0 && y == 0.0 && z == 0.0 {
                dest.push_str("x ");
                if x < 0.0 {
                    angle = angle.negated();
                }
            } else if x == 0.0 && y != 0.0 && z == 0.0 {
                dest.push_str("y ");
                if y < 0.0 {
                    angle = angle.negated();
                }
            } else if x == 0.0 && y == 0.0 && z != 0.0 {
                if z < 0.0 {
                    angle = angle.negated();
                }
            } else {
                write_number(dest, x.into());
                dest.push(' ');
                write_number(dest, y.into());
                dest.push(' ');
                write_number(dest, z.into());
                dest.push(' ');
            }
        }
    }
    angle.to_css(dest);
}

/// `perspective`: `none | <length [0,∞]>`.
pub(crate) fn parse_perspective<'i>(
    input: &mut Parser<'i, '_>,
) -> ParseResult<'i, Option<Box<Length>>> {
    if input.try_parse(|i| i.expect_ident_matching("none")).is_ok() {
        return Ok(None);
    }
    Ok(Some(Box::new(Length::parse(input, false)?)))
}

pub(crate) fn compute_perspective(value: Option<&Length>, cx: &ComputeContext) -> Option<f32> {
    value.map(|len| len.to_px(cx).max(0.0))
}

pub(crate) fn specified_perspective_to_css(value: Option<&Length>, dest: &mut String) {
    match value {
        None => dest.push_str("none"),
        Some(len) => len.to_css(dest),
    }
}

/// `backface-visibility`: `visible | hidden`.
pub(crate) fn parse_backface_visibility<'i>(
    input: &mut Parser<'i, '_>,
) -> ParseResult<'i, BackfaceVisibility> {
    let location = input.current_source_location();
    let ident = input.expect_ident()?;
    Ok(match_ignore_ascii_case! { ident,
        "visible" => BackfaceVisibility::Visible,
        "hidden" => BackfaceVisibility::Hidden,
        _ => return Err(location.new_custom_error(())),
    })
}

pub(crate) fn backface_visibility_name(value: BackfaceVisibility) -> &'static str {
    match value {
        BackfaceVisibility::Visible => "visible",
        BackfaceVisibility::Hidden => "hidden",
    }
}

/// `transform-style`: `flat | preserve-3d`.
pub(crate) fn parse_transform_style<'i>(
    input: &mut Parser<'i, '_>,
) -> ParseResult<'i, TransformStyle> {
    let location = input.current_source_location();
    let ident = input.expect_ident()?;
    Ok(match_ignore_ascii_case! { ident,
        "flat" => TransformStyle::Flat,
        "preserve-3d" => TransformStyle::Preserve3d,
        _ => return Err(location.new_custom_error(())),
    })
}

pub(crate) fn transform_style_name(value: TransformStyle) -> &'static str {
    match value {
        TransformStyle::Flat => "flat",
        TransformStyle::Preserve3d => "preserve-3d",
    }
}

/// One axis of `transform-origin` as written: a keyword or a length.
#[derive(Debug, Clone, PartialEq)]
pub enum OriginComponent {
    Left,
    Center,
    Right,
    Top,
    Bottom,
    Length(LengthPercentage),
}

impl OriginComponent {
    fn parse<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, Self> {
        if let Ok(length) = input.try_parse(|i| LengthPercentage::parse(i, true)) {
            return Ok(Self::Length(length));
        }
        let location = input.current_source_location();
        let ident = input.expect_ident()?;
        Ok(match_ignore_ascii_case! { ident,
            "left" => Self::Left,
            "center" => Self::Center,
            "right" => Self::Right,
            "top" => Self::Top,
            "bottom" => Self::Bottom,
            _ => return Err(location.new_custom_error(())),
        })
    }

    fn is_vertical_keyword(&self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }

    fn is_horizontal_keyword(&self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }

    fn compute(&self, cx: &ComputeContext) -> computed_style::LengthPercentage {
        use computed_style::LengthPercentage::Percent;
        match self {
            Self::Left | Self::Top => Percent(0.0),
            Self::Center => Percent(50.0),
            Self::Right | Self::Bottom => Percent(100.0),
            Self::Length(length) => length.compute(cx),
        }
    }

    fn to_css(&self, dest: &mut String) {
        match self {
            Self::Left => dest.push_str("left"),
            Self::Center => dest.push_str("center"),
            Self::Right => dest.push_str("right"),
            Self::Top => dest.push_str("top"),
            Self::Bottom => dest.push_str("bottom"),
            Self::Length(length) => length.to_css(dest),
        }
    }
}

/// `transform-origin` as written, the keywords put on their axes (`top
/// left` is `x: left, y: top`; a single value's other axis is `center`).
#[derive(Debug, Clone, PartialEq)]
pub struct SpecifiedTransformOrigin {
    pub x: OriginComponent,
    pub y: OriginComponent,
    pub z: Option<Length>,
}

impl SpecifiedTransformOrigin {
    pub(crate) fn any_unit(&self, pred: fn(crate::values::LengthUnit) -> bool) -> bool {
        let comp =
            |c: &OriginComponent| matches!(c, OriginComponent::Length(lp) if lp.any_unit(pred));
        comp(&self.x) || comp(&self.y) || self.z.as_ref().is_some_and(|v| v.any_unit(pred))
    }
}

/// css-transforms 1's grammar: one value; or a horizontal value and a
/// vertical one, the keywords in either order but a length only where
/// its axis is clear, and then a depth.
pub(crate) fn parse_transform_origin<'i>(
    input: &mut Parser<'i, '_>,
) -> ParseResult<'i, SpecifiedTransformOrigin> {
    let first = OriginComponent::parse(input)?;
    let Ok(second) = input.try_parse(OriginComponent::parse) else {
        let (x, y) = if first.is_vertical_keyword() {
            (OriginComponent::Center, first)
        } else {
            (first, OriginComponent::Center)
        };
        return Ok(SpecifiedTransformOrigin { x, y, z: None });
    };
    let location = input.current_source_location();
    let keyword = |c: &OriginComponent| !matches!(c, OriginComponent::Length(_));
    let (x, y) = if first.is_vertical_keyword()
        || (first == OriginComponent::Center && second.is_horizontal_keyword())
    {
        // `top left`, `center left`: the second is the horizontal one,
        // and only a keyword may follow a vertical keyword.
        if !keyword(&second) || second.is_vertical_keyword() {
            return Err(location.new_custom_error(()));
        }
        (second, first)
    } else {
        if second.is_horizontal_keyword() {
            return Err(location.new_custom_error(()));
        }
        (first, second)
    };
    let z = input.try_parse(|i| Length::parse(i, true)).ok();
    Ok(SpecifiedTransformOrigin { x, y, z })
}

pub(crate) fn compute_transform_origin(
    origin: &SpecifiedTransformOrigin,
    cx: &ComputeContext,
) -> computed_style::TransformOrigin {
    computed_style::TransformOrigin {
        x: origin.x.compute(cx),
        y: origin.y.compute(cx),
        z: origin.z.as_ref().map_or(0.0, |z| z.to_px(cx)),
    }
}

/// The horizontal value, the vertical one, and the depth if written, as
/// Chrome writes them.
pub(crate) fn transform_origin_to_css(origin: &SpecifiedTransformOrigin, dest: &mut String) {
    origin.x.to_css(dest);
    dest.push(' ');
    origin.y.to_css(dest);
    if let Some(z) = &origin.z {
        dest.push(' ');
        z.to_css(dest);
    }
}

pub(crate) fn parse_transform_box<'i>(
    input: &mut Parser<'i, '_>,
) -> ParseResult<'i, computed_style::TransformBox> {
    use computed_style::TransformBox;
    let location = input.current_source_location();
    let ident = input.expect_ident()?;
    Ok(match_ignore_ascii_case! { ident,
        "content-box" => TransformBox::ContentBox,
        "border-box" => TransformBox::BorderBox,
        "fill-box" => TransformBox::FillBox,
        "stroke-box" => TransformBox::StrokeBox,
        "view-box" => TransformBox::ViewBox,
        _ => return Err(location.new_custom_error(())),
    })
}

pub(crate) fn transform_box_name(value: computed_style::TransformBox) -> &'static str {
    use computed_style::TransformBox;
    match value {
        TransformBox::ContentBox => "content-box",
        TransformBox::BorderBox => "border-box",
        TransformBox::FillBox => "fill-box",
        TransformBox::StrokeBox => "stroke-box",
        TransformBox::ViewBox => "view-box",
    }
}

/// Absolute CSS length unit factor in `f64` px for `DOMMatrix` CSS string
/// parsing (Geometry Interfaces §4.1: relative units and percentages are
/// rejected because no element or layout context exists).
fn dom_matrix_absolute_px_f64(unit: crate::values::LengthUnit) -> Option<f64> {
    use crate::values::LengthUnit;
    Some(match unit {
        LengthUnit::Px | LengthUnit::Number => 1.0,
        LengthUnit::In => 96.0,
        LengthUnit::Cm => 96.0 / 2.54,
        LengthUnit::Mm => 96.0 / 25.4,
        LengthUnit::Q => 96.0 / 101.6,
        LengthUnit::Pt => 96.0 / 72.0,
        LengthUnit::Pc => 16.0,
        _ => return None,
    })
}

/// `<number>` (or absolute math function of numbers) preserving IEEE-754 `f64`
/// precision for plain numeric tokens (so `new DOMMatrix(m.toString())`
/// round-trips `f64` entries accurately).
fn parse_dom_matrix_number_f64<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, f64> {
    input.skip_whitespace();
    let start = input.position();
    if let Ok(value) = input.try_parse(|i| i.expect_number()) {
        let slice = input.slice_from(start).trim();
        return Ok(slice.parse::<f64>().unwrap_or_else(|_| f64::from(value)));
    }
    crate::calc::parse_number(input).map(f64::from)
}

/// `<number> | <percentage>` for `scale*()` inside `DOMMatrix` transform lists.
fn parse_dom_matrix_scale_factor_f64<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, f64> {
    if let Ok(value) = input.try_parse(parse_dom_matrix_number_f64) {
        return Ok(value);
    }
    if let Ok(percent) = input.try_parse(crate::calc::parse_percentage) {
        return Ok(f64::from(percent) / 100.0);
    }
    let location = input.current_source_location();
    match *input.next()? {
        Token::Percentage { unit_value, .. } => Ok(f64::from(unit_value)),
        _ => Err(location.new_custom_error(())),
    }
}

/// An absolute-only `<length>` (rejecting percentages, font-relative,
/// viewport-relative, and container-relative units, including inside `calc()`
/// such as `calc(10px * sign(1em - 10px))`).
fn parse_dom_matrix_length_px<'i>(
    input: &mut Parser<'i, '_>,
    negative: bool,
) -> ParseResult<'i, f64> {
    let length = Length::parse(input, negative)?;
    if length.any_unit(|u| u.absolute_px().is_none()) {
        return Err(input.new_custom_error(()));
    }
    match length {
        Length::Dimension { value, unit } => {
            let factor =
                dom_matrix_absolute_px_f64(unit).ok_or_else(|| input.new_custom_error(()))?;
            Ok(f64::from(value) * factor)
        }
        Length::Calc(calc) => {
            let cx = ComputeContext::plain(0.0);
            let px = f64::from(calc.compute(&cx).px);
            Ok(if negative { px } else { px.max(0.0) })
        }
    }
}

/// Parses one `<transform-function>` for `DOMMatrix` / `DOMMatrixReadOnly`
/// string initialization, returning `(matrix, is_3d)`.
fn parse_dom_matrix_function<'i>(
    input: &mut Parser<'i, '_>,
) -> ParseResult<'i, (gfx::Transform, bool)> {
    use gfx::Transform;
    let location = input.current_source_location();
    let name = match input.next()? {
        Token::Function(name) => name.clone(),
        _ => return Err(location.new_custom_error(())),
    };
    input.parse_nested_block(|input| {
        let len = |i: &mut Parser<'i, '_>| parse_dom_matrix_length_px(i, true);
        let comma_then = |i: &mut Parser<'i, '_>| i.try_parse(|i| i.expect_comma()).is_ok();
        match_ignore_ascii_case! { &name,
            "translate" => {
                let x = len(input)?;
                let y = if comma_then(input) { len(input)? } else { 0.0 };
                Ok((Transform::translate(x, y), false))
            },
            "translatex" => Ok((Transform::translate(len(input)?, 0.0), false)),
            "translatey" => Ok((Transform::translate(0.0, len(input)?), false)),
            "translatez" => Ok((Transform::translate_3d(0.0, 0.0, len(input)?), true)),
            "translate3d" => {
                let x = len(input)?;
                input.expect_comma()?;
                let y = len(input)?;
                input.expect_comma()?;
                let z = len(input)?;
                Ok((Transform::translate_3d(x, y, z), true))
            },
            "scale" => {
                let x = parse_dom_matrix_scale_factor_f64(input)?;
                let y = if comma_then(input) {
                    parse_dom_matrix_scale_factor_f64(input)?
                } else {
                    x
                };
                Ok((Transform::scale(x, y), false))
            },
            "scalex" => Ok((Transform::scale(parse_dom_matrix_scale_factor_f64(input)?, 1.0), false)),
            "scaley" => Ok((Transform::scale(1.0, parse_dom_matrix_scale_factor_f64(input)?), false)),
            "scalez" => Ok((Transform::scale_3d(1.0, 1.0, parse_dom_matrix_scale_factor_f64(input)?), true)),
            "scale3d" => {
                let x = parse_dom_matrix_scale_factor_f64(input)?;
                input.expect_comma()?;
                let y = parse_dom_matrix_scale_factor_f64(input)?;
                input.expect_comma()?;
                let z = parse_dom_matrix_scale_factor_f64(input)?;
                Ok((Transform::scale_3d(x, y, z), true))
            },
            "rotate" => Ok((Transform::rotate_z(f64::from(Angle::parse_or_zero(input)?.degrees())), false)),
            "rotatez" => Ok((Transform::rotate_z(f64::from(Angle::parse_or_zero(input)?.degrees())), true)),
            "rotatex" => Ok((Transform::rotate_x(f64::from(Angle::parse_or_zero(input)?.degrees())), true)),
            "rotatey" => Ok((Transform::rotate_y(f64::from(Angle::parse_or_zero(input)?.degrees())), true)),
            "rotate3d" => {
                let x = parse_dom_matrix_number_f64(input)?;
                input.expect_comma()?;
                let y = parse_dom_matrix_number_f64(input)?;
                input.expect_comma()?;
                let z = parse_dom_matrix_number_f64(input)?;
                input.expect_comma()?;
                let angle = f64::from(Angle::parse_or_zero(input)?.degrees());
                Ok((Transform::rotate_3d(x, y, z, angle), true))
            },
            "skew" => {
                let x = f64::from(Angle::parse_or_zero(input)?.degrees());
                let y = if comma_then(input) {
                    f64::from(Angle::parse_or_zero(input)?.degrees())
                } else {
                    0.0
                };
                Ok((Transform::skew(x, y), false))
            },
            "skewx" => Ok((Transform::skew(f64::from(Angle::parse_or_zero(input)?.degrees()), 0.0), false)),
            "skewy" => Ok((Transform::skew(0.0, f64::from(Angle::parse_or_zero(input)?.degrees())), false)),
            "perspective" => {
                if input.try_parse(|i| i.expect_ident_matching("none")).is_ok() {
                    Ok((Transform::IDENTITY, true))
                } else {
                    let d = parse_dom_matrix_length_px(input, false)?;
                    Ok((Transform::perspective(d.max(1.0)), true))
                }
            },
            "matrix" => {
                let mut m = [0.0_f64; 6];
                for (i, value) in m.iter_mut().enumerate() {
                    if i > 0 {
                        input.expect_comma()?;
                    }
                    *value = parse_dom_matrix_number_f64(input)?;
                }
                Ok((Transform::from_2d_f64(m[0], m[1], m[2], m[3], m[4], m[5]), false))
            },
            "matrix3d" => {
                let mut m = [0.0_f64; 16];
                for (i, value) in m.iter_mut().enumerate() {
                    if i > 0 {
                        input.expect_comma()?;
                    }
                    *value = parse_dom_matrix_number_f64(input)?;
                }
                Ok((Transform(m), true))
            },
            _ => Err(input.new_custom_error(())),
        }
    })
}

/// Parses a CSS `<transform-list>` string for `DOMMatrix` /
/// `DOMMatrixReadOnly` constructors and `DOMMatrix.setMatrixValue`
/// (W3C Geometry Interfaces §4.1, Blink's `DOMMatrixReadOnly::ParseString`):
///
/// - Only the exact empty string `""` and CSS `none` (with optional leading /
///   trailing whitespace or comments) yield the 2D identity matrix.
/// - Whitespace-only strings, comment-only strings, CSS-wide keywords
///   (`inherit`, `initial`, `unset`, `revert`, `revert-layer`), percentages,
///   relative length units (`em`, `rem`, `vw`, `cq*`, ...), and trailing tokens
///   all return `None` (the caller throws `SyntaxError`).
/// - Returns `(matrix, is_2d)`, where `is_2d` is `true` iff every parsed
///   transform function is a 2D transform function.
pub fn parse_dom_matrix_transform(input: &str) -> Option<(gfx::Transform, bool)> {
    if input.is_empty() {
        return Some((gfx::Transform::IDENTITY, true));
    }
    let mut parser_input = cssparser::ParserInput::new(input);
    let mut parser = Parser::new(&mut parser_input);
    if parser
        .try_parse(|i| {
            i.expect_ident_matching("none")?;
            i.expect_exhausted()?;
            Ok::<_, cssparser::ParseError<'_, ()>>(())
        })
        .is_ok()
    {
        return Some((gfx::Transform::IDENTITY, true));
    }
    let (mut matrix, first_3d) = parse_dom_matrix_function(&mut parser).ok()?;
    let mut is_2d = !first_3d;
    while !parser.is_exhausted() {
        let (next, next_3d) = parse_dom_matrix_function(&mut parser).ok()?;
        if next_3d {
            is_2d = false;
        }
        matrix = matrix.then(&next);
    }
    Some((matrix, is_2d))
}
