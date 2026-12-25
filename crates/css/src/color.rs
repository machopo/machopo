//! CSS Color 4 parsing, specified-value representation, computation, and
//! CSSOM serialization (`blink::CSSColor` / `css_parsing_utils::ConsumeColor`).

use std::f64::consts::PI;
use std::sync::Arc;

use base::numerics::{clamp_round, f32_from_f64};
use computed_style::{
    ColorInterpolationMethod, ColorMix, ColorMixItem, ColorSpace, CssColor, ExtendedColor,
    HueInterpolationMethod, RelativeChannel, RelativeColor, StyleColor, UsedColorScheme,
    fill_mix_weights, hsl_to_srgb, hwb_to_srgb, missing_bit, normalize_hue, srgb_u8,
};
use cssparser::{Parser, Token, match_ignore_ascii_case};
use gfx::Color;

use crate::calc::{Calc, Kind, parse_color_calc, parse_relative_color_calc};
use crate::values::{
    ComputeContext, ParseResult, SpecifiedColor, parse_style_color, write_number, write_rgba,
};

/// Heap-allocated payload for [`SpecifiedColor::Extended`].
///
/// Legacy sRGB colors without `none` or element-dependent `calc()` collapse
/// straight into `SpecifiedColor::Rgba(Color)` with zero allocation.
#[derive(Debug, Clone, PartialEq)]
pub enum ExtendedSpecifiedColor {
    /// A fully resolved non-legacy color, or a legacy `hsl`/`hwb`/`rgb` color
    /// containing `none` missing components (no preserved `calc()` terms).
    Resolved(CssColor),
    /// A color function preserving one or more `calc()` expressions for
    /// specified-value serialization and element-time computation.
    Function(SpecifiedColorFunction),
    /// CSS Color 5 `color-mix()` (1, 2, or N arguments; optional `in <space>`
    /// defaulting to `in oklab`).
    ColorMix(SpecifiedColorMix),
    /// CSS Color 5 relative color syntax (`<fn>(from <color> c0 c1 c2 [ / alpha ])`).
    RelativeColor(Box<SpecifiedRelativeColor>),
    /// CSS Color 5 `light-dark(<color>, <color>)`.
    LightDark(Box<SpecifiedLightDark>),
}

/// CSS Color 5 `light-dark(<color>, <color>)` preserving both branches for
/// specified-value serialization and element-time selection by `color-scheme`.
#[derive(Debug, Clone, PartialEq)]
pub struct SpecifiedLightDark {
    pub light: SpecifiedColor,
    pub dark: SpecifiedColor,
}

/// CSS Color 5 relative color expression preserved for specified-value
/// serialization (`blink::CSSRelativeColorValue`).
#[derive(Debug, Clone, PartialEq)]
pub struct SpecifiedRelativeColor {
    /// Target color function space (`ColorSpace::SrgbLegacy` marks `rgb()`/`rgba()`).
    pub space: ColorSpace,
    pub origin: SpecifiedColor,
    pub(crate) channels: [RelativeChannelValue; 3],
    /// `None` when `/ <alpha>` was omitted (inherits origin alpha); `Some` when
    /// explicitly written (always serialized, even `/ 1`).
    pub(crate) alpha: Option<RelativeChannelValue>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RelativeChannelValue {
    None,
    Channel(u8),
    Number(f32),
    /// Literal percentage in `0..100` (preserves `%` in specified serialization).
    Percent(f32),
    /// Literal angle in canonical degrees (preserves `deg` in specified serialization).
    Angle(f32),
    Calc(Calc),
}

impl RelativeChannelValue {
    fn lower(&self, cx: &ComputeContext<'_>, percent_scale: f64) -> RelativeChannel {
        match self {
            Self::None => RelativeChannel::None,
            Self::Channel(idx) => RelativeChannel::Origin(*idx),
            Self::Number(v) | Self::Angle(v) => {
                let n = f64::from(*v);
                RelativeChannel::Const(if n.is_nan() { 0.0 } else { n })
            }
            Self::Percent(p) => {
                let n = f64::from(*p) / 100.0 * percent_scale;
                RelativeChannel::Const(if n.is_nan() { 0.0 } else { n })
            }
            Self::Calc(calc) => calc.lower_relative(cx, percent_scale),
        }
    }

    fn to_css(&self, names: &[&'static str; 4], dest: &mut String) {
        match self {
            Self::None => dest.push_str("none"),
            Self::Channel(idx) => dest.push_str(names[usize::from(*idx)]),
            Self::Number(v) => write_color_number(dest, *v),
            Self::Percent(p) => {
                write_color_number(dest, *p);
                dest.push('%');
            }
            Self::Angle(deg) => {
                write_color_number(dest, *deg);
                dest.push_str("deg");
            }
            Self::Calc(calc) => calc.to_css(dest),
        }
    }
}

impl SpecifiedRelativeColor {
    fn compute(&self, cx: &ComputeContext<'_>) -> StyleColor {
        let origin = match &self.origin {
            SpecifiedColor::Extended(ext) => ext.compute_for_mix(cx),
            other => other.compute(cx),
        };
        let [s0, s1, s2] = percent_scales(self.space);
        let channels = [
            self.channels[0].lower(cx, s0),
            self.channels[1].lower(cx, s1),
            self.channels[2].lower(cx, s2),
            match &self.alpha {
                Some(a) => a.lower(cx, 1.0),
                None => RelativeChannel::Origin(3),
            },
        ];
        if origin.uses_current_color() {
            StyleColor::Extended(Arc::new(ExtendedColor::RelativeColor(Box::new(
                RelativeColor {
                    space: self.space,
                    origin,
                    channels,
                },
            ))))
        } else {
            let origin_css = origin.resolve_css(&computed_style::ComputedColor::BLACK);
            StyleColor::from_css(RelativeColor::resolve_from_origin(
                self.space,
                &origin_css,
                &channels,
            ))
        }
    }

    fn to_css(&self, dest: &mut String) {
        match self.space {
            ColorSpace::SrgbLegacy => dest.push_str("rgb(from "),
            ColorSpace::Hsl => dest.push_str("hsl(from "),
            ColorSpace::Hwb => dest.push_str("hwb(from "),
            ColorSpace::Lab => dest.push_str("lab(from "),
            ColorSpace::Lch => dest.push_str("lch(from "),
            ColorSpace::Oklab => dest.push_str("oklab(from "),
            ColorSpace::Oklch => dest.push_str("oklch(from "),
            _ => dest.push_str("color(from "),
        }
        self.origin.to_css(dest);
        if let Some(space_name) = self.space.color_function_name() {
            dest.push(' ');
            dest.push_str(space_name);
        }
        let names = self.space.relative_channel_names();
        for ch in &self.channels {
            dest.push(' ');
            ch.to_css(&names, dest);
        }
        if let Some(alpha) = &self.alpha {
            dest.push_str(" / ");
            alpha.to_css(&names, dest);
        }
        dest.push(')');
    }
}

impl SpecifiedLightDark {
    fn pick(&self, cx: &ComputeContext<'_>) -> &SpecifiedColor {
        match cx.used_color_scheme() {
            UsedColorScheme::Light => &self.light,
            UsedColorScheme::Dark => &self.dark,
        }
    }

    fn to_css(&self, dest: &mut String) {
        dest.push_str("light-dark(");
        self.light.to_css(dest);
        dest.push_str(", ");
        self.dark.to_css(dest);
        dest.push(')');
    }
}

/// One CSS Color 5 `color-mix()` expression as written (Blink's `CSSColorMixValue`).
#[derive(Debug, Clone, PartialEq)]
pub struct SpecifiedColorMix {
    pub method: ColorInterpolationMethod,
    pub items: Box<[SpecifiedColorMixItem]>,
}

/// One `<color> && <percentage [0,100]>?` argument inside `color-mix()`.
#[derive(Debug, Clone, PartialEq)]
pub struct SpecifiedColorMixItem {
    pub color: SpecifiedColor,
    pub weight: Option<MixWeight>,
}

/// An explicit percentage weight inside `color-mix()`.
#[derive(Debug, Clone, PartialEq)]
pub enum MixWeight {
    Percent(f32),
    Calc(Calc),
}

/// One CSS Color 4 functional color whose channels may contain `calc()`.
#[derive(Debug, Clone, PartialEq)]
pub struct SpecifiedColorFunction {
    pub space: ColorSpace,
    pub(crate) channels: [ChannelValue; 4],
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ChannelValue {
    None,
    Number(f32),
    Calc(Calc),
}

impl ChannelValue {
    fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    fn is_calc(&self) -> bool {
        matches!(self, Self::Calc(_))
    }

    fn needs_element(&self) -> bool {
        matches!(self, Self::Calc(calc) if calc.needs_element_units())
    }

    fn eval(&self, cx: &ComputeContext<'_>, percent_scale: f64) -> Option<f64> {
        match self {
            Self::None => None,
            Self::Number(v) => Some(f64::from(*v)),
            Self::Calc(calc) => {
                let lin = calc.evaluate(cx);
                let raw = match calc.kind {
                    Kind::Percent => f64::from(lin.percent) / 100.0 * percent_scale,
                    _ => f64::from(lin.number),
                };
                Some(if raw.is_nan() { 0.0 } else { raw })
            }
        }
    }
}

impl ExtendedSpecifiedColor {
    pub(crate) fn any_unit(&self, pred: fn(crate::values::LengthUnit) -> bool) -> bool {
        match self {
            Self::Resolved(_) => false,
            Self::Function(func) => func
                .channels
                .iter()
                .any(|c| matches!(c, ChannelValue::Calc(calc) if calc.any_unit(pred))),
            Self::ColorMix(mix) => mix.items.iter().any(|item| {
                item.color.any_unit(pred)
                    || matches!(&item.weight, Some(MixWeight::Calc(calc)) if calc.any_unit(pred))
            }),
            Self::RelativeColor(rel) => {
                rel.origin.any_unit(pred)
                    || rel.channels.iter().any(
                        |c| matches!(c, RelativeChannelValue::Calc(calc) if calc.any_unit(pred)),
                    )
                    || matches!(&rel.alpha, Some(RelativeChannelValue::Calc(calc)) if calc.any_unit(pred))
            }
            Self::LightDark(ld) => ld.light.any_unit(pred) || ld.dark.any_unit(pred),
        }
    }

    pub(crate) fn uses_color_scheme(&self) -> bool {
        match self {
            Self::Resolved(_) | Self::Function(_) => false,
            Self::LightDark(_) => true,
            Self::ColorMix(mix) => mix.items.iter().any(|item| item.color.uses_color_scheme()),
            Self::RelativeColor(rel) => rel.origin.uses_color_scheme(),
        }
    }

    pub(crate) fn compute(&self, cx: &ComputeContext<'_>) -> StyleColor {
        match self {
            Self::Resolved(color)
                if matches!(
                    color.space,
                    ColorSpace::SrgbLegacy | ColorSpace::Hsl | ColorSpace::Hwb
                ) && color.missing == 0 =>
            {
                StyleColor::Rgba(color.to_srgb_u8())
            }
            Self::Resolved(color) => StyleColor::from_css(*color),
            Self::Function(func) => func.compute(cx),
            Self::ColorMix(mix) => mix.compute(cx),
            Self::RelativeColor(rel) => rel.compute(cx),
            Self::LightDark(ld) => ld.pick(cx).compute(cx),
        }
    }

    /// Computes a color used as an argument to `color-mix()`, preserving
    /// unquantized `hsl()` / `hwb()` coordinates and author-specified powerless
    /// hues so mixing in the same space does not convert or mark hue missing.
    fn compute_for_mix(&self, cx: &ComputeContext<'_>) -> StyleColor {
        match self {
            Self::Resolved(color) => StyleColor::from_css(*color),
            Self::Function(func) => func.compute_inner(cx, true),
            Self::ColorMix(mix) => mix.compute(cx),
            Self::RelativeColor(rel) => rel.compute(cx),
            Self::LightDark(ld) => match ld.pick(cx) {
                SpecifiedColor::Extended(ext) => ext.compute_for_mix(cx),
                other => other.compute(cx),
            },
        }
    }

    pub(crate) fn to_css(&self, dest: &mut String) {
        match self {
            Self::Resolved(color)
                if matches!(
                    color.space,
                    ColorSpace::SrgbLegacy | ColorSpace::Hsl | ColorSpace::Hwb
                ) && color.missing == 0 =>
            {
                write_rgba(dest, color.to_srgb_u8());
            }
            Self::Resolved(color) => write_css_color(dest, color),
            Self::Function(func) => func.to_css(dest),
            Self::ColorMix(mix) => mix.to_css(dest),
            Self::RelativeColor(rel) => rel.to_css(dest),
            Self::LightDark(ld) => ld.to_css(dest),
        }
    }

    pub(crate) fn is_legacy(&self) -> bool {
        match self {
            Self::Resolved(color) => {
                color.is_legacy()
                    || (matches!(color.space, ColorSpace::Hsl | ColorSpace::Hwb)
                        && color.missing == 0)
            }
            Self::Function(func) => {
                matches!(
                    func.space,
                    ColorSpace::SrgbLegacy | ColorSpace::Hsl | ColorSpace::Hwb
                ) && !func.channels.iter().any(ChannelValue::is_none)
            }
            Self::ColorMix(_) | Self::RelativeColor(_) | Self::LightDark(_) => false,
        }
    }
}

impl SpecifiedColorMix {
    fn compute(&self, cx: &ComputeContext<'_>) -> StyleColor {
        let colors: Vec<StyleColor> = self
            .items
            .iter()
            .map(|item| match &item.color {
                SpecifiedColor::Extended(ext) => ext.compute_for_mix(cx),
                other => other.compute(cx),
            })
            .collect();
        let raw_weights: Vec<Option<f64>> = self
            .items
            .iter()
            .map(|item| match &item.weight {
                None => None,
                Some(MixWeight::Percent(p)) => Some(f64::from(*p)),
                Some(MixWeight::Calc(calc)) => {
                    let v = f64::from(calc.evaluate(cx).percent);
                    Some(if v.is_nan() { 0.0 } else { v.clamp(0.0, 100.0) })
                }
            })
            .collect();
        let weights = fill_mix_weights(&raw_weights);
        if colors.iter().any(StyleColor::uses_current_color) {
            let items: Box<[ColorMixItem]> = colors
                .into_iter()
                .zip(weights)
                .map(|(color, weight)| ColorMixItem::new(color, f32_from_f64(weight)))
                .collect();
            StyleColor::Extended(Arc::new(ExtendedColor::ColorMix(ColorMix {
                space: self.method.space,
                hue: self.method.hue,
                items,
            })))
        } else {
            let resolved: Vec<(CssColor, f64)> = colors
                .iter()
                .zip(weights)
                .map(|(color, weight)| {
                    (
                        color.resolve_css(&computed_style::ComputedColor::BLACK),
                        weight,
                    )
                })
                .collect();
            StyleColor::from_css(CssColor::mix(self.method.space, self.method.hue, &resolved))
        }
    }

    fn to_css(&self, dest: &mut String) {
        dest.push_str("color-mix(");
        // CSS Color 5 omits the default `in oklab` method during serialization.
        if self.method != ColorInterpolationMethod::OKLAB {
            write_color_interpolation_method(dest, self.method);
            dest.push_str(", ");
        }
        let has_calc = self
            .items
            .iter()
            .any(|item| matches!(item.weight, Some(MixWeight::Calc(_))));
        let all_omitted = self.items.iter().all(|item| item.weight.is_none());
        if has_calc || all_omitted {
            for (i, item) in self.items.iter().enumerate() {
                if i > 0 {
                    dest.push_str(", ");
                }
                item.color.to_css(dest);
                match &item.weight {
                    None => {}
                    Some(MixWeight::Percent(p)) => {
                        dest.push(' ');
                        write_color_number(dest, *p);
                        dest.push('%');
                    }
                    Some(MixWeight::Calc(calc)) => {
                        dest.push(' ');
                        calc.to_css(dest);
                    }
                }
            }
        } else {
            let raw: Vec<Option<f64>> = self
                .items
                .iter()
                .map(|item| match item.weight {
                    Some(MixWeight::Percent(p)) => Some(f64::from(p)),
                    _ => None,
                })
                .collect();
            let filled = fill_mix_weights(&raw);
            #[expect(
                clippy::cast_precision_loss,
                reason = "color-mix argument counts are small and exact in f64"
            )]
            let uniform = 100.0 / self.items.len() as f64;
            let is_uniform = filled.iter().all(|w| (*w - uniform).abs() <= 1e-6);
            for (i, (item, weight)) in self.items.iter().zip(filled).enumerate() {
                if i > 0 {
                    dest.push_str(", ");
                }
                item.color.to_css(dest);
                if !is_uniform {
                    dest.push(' ');
                    write_color_number(dest, f32_from_f64(weight));
                    dest.push('%');
                }
            }
        }
        dest.push(')');
    }
}

/// Parses CSS Color 4 `<color-interpolation-method>`:
/// `in [ <rectangular-color-space> | <polar-color-space> <hue-interpolation-method>? ]`.
pub(crate) fn parse_color_interpolation_method<'i>(
    input: &mut Parser<'i, '_>,
) -> ParseResult<'i, ColorInterpolationMethod> {
    input.expect_ident_matching("in")?;
    let space_ident = input.expect_ident()?.clone();
    let Some(space) = ColorSpace::from_interpolation_name(&space_ident) else {
        return invalid(input);
    };
    let hue = if space.is_polar() {
        let maybe_hue = input.try_parse(|i| {
            let ident = i.expect_ident()?.clone();
            Ok::<_, cssparser::ParseError<'i, ()>>(match_ignore_ascii_case! { &ident,
                "shorter" => HueInterpolationMethod::Shorter,
                "longer" => HueInterpolationMethod::Longer,
                "increasing" => HueInterpolationMethod::Increasing,
                "decreasing" => HueInterpolationMethod::Decreasing,
                _ => return invalid(i),
            })
        });
        match maybe_hue {
            Ok(method) => {
                input.expect_ident_matching("hue")?;
                method
            }
            Err(_) => HueInterpolationMethod::Shorter,
        }
    } else {
        HueInterpolationMethod::Shorter
    };
    Ok(ColorInterpolationMethod { space, hue })
}

/// Serializes `<color-interpolation-method>`, normalizing `xyz` to `xyz-d65`
/// and omitting the default `shorter hue` modifier on polar spaces.
pub(crate) fn write_color_interpolation_method(
    dest: &mut String,
    method: ColorInterpolationMethod,
) {
    dest.push_str("in ");
    dest.push_str(method.space.interpolation_name().unwrap_or("srgb"));
    if method.space.is_polar() && method.hue != HueInterpolationMethod::Shorter {
        dest.push(' ');
        dest.push_str(method.hue.name());
        dest.push_str(" hue");
    }
}

impl SpecifiedColorFunction {
    fn compute(&self, cx: &ComputeContext<'_>) -> StyleColor {
        self.compute_inner(cx, false)
    }

    fn compute_inner(&self, cx: &ComputeContext<'_>, preserve_polar_legacy: bool) -> StyleColor {
        let [s0, s1, s2] = percent_scales(self.space);
        let c0 = self.channels[0].eval(cx, s0);
        let c1 = self.channels[1].eval(cx, s1);
        let c2 = self.channels[2].eval(cx, s2);
        let a = self.channels[3].eval(cx, 1.0);
        let mut missing = 0u8;
        for (i, opt) in [c0, c1, c2, a].iter().enumerate() {
            if opt.is_none() {
                missing |= missing_bit(i);
            }
        }
        let alpha = a.unwrap_or(0.0).clamp(0.0, 1.0);

        match self.space {
            ColorSpace::SrgbLegacy => {
                let r = c0.unwrap_or(0.0).clamp(0.0, 255.0);
                let g = c1.unwrap_or(0.0).clamp(0.0, 255.0);
                let b = c2.unwrap_or(0.0).clamp(0.0, 255.0);
                if missing == 0 {
                    StyleColor::Rgba(Color::rgba(
                        clamp_round(r),
                        clamp_round(g),
                        clamp_round(b),
                        srgb_u8(f32_from_f64(alpha)),
                    ))
                } else {
                    StyleColor::from_css(CssColor::new(
                        ColorSpace::Srgb,
                        [
                            f32_from_f64(r / 255.0),
                            f32_from_f64(g / 255.0),
                            f32_from_f64(b / 255.0),
                            f32_from_f64(alpha),
                        ],
                        missing,
                    ))
                }
            }
            ColorSpace::Hsl => {
                let h = normalize_hue(c0.unwrap_or(0.0));
                // Keep out-of-gamut `s` and `l` unclamped when any component is
                // `none` so computed `hsl(H S% none)` values from cross-space
                // conversions round-trip without losing saturation/lightness.
                let (s, l) = if missing == 0 {
                    (
                        c1.unwrap_or(0.0).clamp(0.0, 100.0),
                        c2.unwrap_or(0.0).clamp(0.0, 100.0),
                    )
                } else {
                    (c1.unwrap_or(0.0), c2.unwrap_or(0.0))
                };
                if missing == 0 && !preserve_polar_legacy {
                    StyleColor::Rgba(srgb_f64_to_u8(hsl_to_srgb([h, s, l]), alpha))
                } else {
                    StyleColor::from_css(CssColor::new(
                        ColorSpace::Hsl,
                        [
                            f32_from_f64(h),
                            f32_from_f64(s),
                            f32_from_f64(l),
                            f32_from_f64(alpha),
                        ],
                        missing,
                    ))
                }
            }
            ColorSpace::Hwb => {
                let h = normalize_hue(c0.unwrap_or(0.0));
                let w = c1.unwrap_or(0.0);
                let b = c2.unwrap_or(0.0);
                if missing == 0 && !preserve_polar_legacy {
                    StyleColor::Rgba(srgb_f64_to_u8(hwb_to_srgb([h, w, b]), alpha))
                } else {
                    StyleColor::from_css(CssColor::new(
                        ColorSpace::Hwb,
                        [
                            f32_from_f64(h),
                            f32_from_f64(w),
                            f32_from_f64(b),
                            f32_from_f64(alpha),
                        ],
                        missing,
                    ))
                }
            }
            ColorSpace::Lab => StyleColor::from_css(CssColor::new(
                ColorSpace::Lab,
                [
                    f32_from_f64(c0.unwrap_or(0.0).clamp(0.0, 100.0)),
                    f32_from_f64(c1.unwrap_or(0.0)),
                    f32_from_f64(c2.unwrap_or(0.0)),
                    f32_from_f64(alpha),
                ],
                missing,
            )),
            ColorSpace::Lch => StyleColor::from_css(CssColor::new(
                ColorSpace::Lch,
                [
                    f32_from_f64(c0.unwrap_or(0.0).clamp(0.0, 100.0)),
                    f32_from_f64(c1.unwrap_or(0.0).max(0.0)),
                    f32_from_f64(normalize_hue(c2.unwrap_or(0.0))),
                    f32_from_f64(alpha),
                ],
                missing,
            )),
            ColorSpace::Oklab => StyleColor::from_css(CssColor::new(
                ColorSpace::Oklab,
                [
                    f32_from_f64(c0.unwrap_or(0.0).clamp(0.0, 1.0)),
                    f32_from_f64(c1.unwrap_or(0.0)),
                    f32_from_f64(c2.unwrap_or(0.0)),
                    f32_from_f64(alpha),
                ],
                missing,
            )),
            ColorSpace::Oklch => StyleColor::from_css(CssColor::new(
                ColorSpace::Oklch,
                [
                    f32_from_f64(c0.unwrap_or(0.0).clamp(0.0, 1.0)),
                    f32_from_f64(c1.unwrap_or(0.0).max(0.0)),
                    f32_from_f64(normalize_hue(c2.unwrap_or(0.0))),
                    f32_from_f64(alpha),
                ],
                missing,
            )),
            space => StyleColor::from_css(CssColor::new(
                space,
                [
                    f32_from_f64(c0.unwrap_or(0.0)),
                    f32_from_f64(c1.unwrap_or(0.0)),
                    f32_from_f64(c2.unwrap_or(0.0)),
                    f32_from_f64(alpha),
                ],
                missing,
            )),
        }
    }

    fn to_css(&self, dest: &mut String) {
        write_function_prefix(self.space, dest);
        for (i, ch) in self.channels[..3].iter().enumerate() {
            if i > 0 {
                dest.push(' ');
            }
            write_channel_value(dest, ch);
        }
        match &self.channels[3] {
            ChannelValue::Number(a) if *a == 1.0 => {}
            other => {
                dest.push_str(" / ");
                write_channel_value(dest, other);
            }
        }
        dest.push(')');
    }
}

fn write_function_prefix(space: ColorSpace, dest: &mut String) {
    match space {
        ColorSpace::SrgbLegacy => dest.push_str("rgb("),
        ColorSpace::Hsl => dest.push_str("hsl("),
        ColorSpace::Hwb => dest.push_str("hwb("),
        ColorSpace::Lab => dest.push_str("lab("),
        ColorSpace::Lch => dest.push_str("lch("),
        ColorSpace::Oklab => dest.push_str("oklab("),
        ColorSpace::Oklch => dest.push_str("oklch("),
        other => {
            dest.push_str("color(");
            dest.push_str(other.color_function_name().unwrap_or("srgb"));
            dest.push(' ');
        }
    }
}

fn write_channel_value(dest: &mut String, ch: &ChannelValue) {
    match ch {
        ChannelValue::None => dest.push_str("none"),
        ChannelValue::Number(v) => write_color_number(dest, *v),
        ChannelValue::Calc(calc) => calc.to_css(dest),
    }
}

/// Serializes one numeric color component, preserving `calc(infinity)` and
/// `calc(-infinity)` for unbounded channels (CSS Color 4 / CSS Values 4).
pub(crate) fn write_color_number(dest: &mut String, value: f32) {
    if value == f32::INFINITY {
        dest.push_str("calc(infinity)");
    } else if value == f32::NEG_INFINITY {
        dest.push_str("calc(-infinity)");
    } else if value.is_nan() || value == 0.0 {
        dest.push('0');
    } else {
        let v = f64::from(value);
        let abs = v.abs();
        // Format small non-zero color components in plain decimal rather than
        // `e-05` scientific notation, matching CSS Color serialization and
        // avoiding scientific exponents on tiny out-of-gamut channels.
        if (1e-12..1e-4).contains(&abs) {
            let rounded = format!("{v:.5e}");
            if let Some((_, exp_str)) = rounded.split_once('e')
                && let Ok(exponent) = exp_str.parse::<i32>()
                && (-12..-4).contains(&exponent)
            {
                #[expect(
                    clippy::arithmetic_side_effects,
                    clippy::cast_sign_loss,
                    reason = "-12 <= exponent < -4: 5 - exponent is in 10..=17"
                )]
                let decimals = (5 - exponent) as usize;
                let formatted = format!("{v:.decimals$}");
                let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
                dest.push_str(if trimmed == "-0" { "0" } else { trimmed });
                return;
            }
        }
        write_number(dest, v);
    }
}

/// Serializes a computed [`StyleColor`] without resolving `currentcolor`
/// against an element's `color`, suitable for `var()` substitution and
/// computed custom property caching.
pub(crate) fn write_style_color_computed(dest: &mut String, color: &StyleColor) {
    match color {
        StyleColor::CurrentColor => dest.push_str("currentcolor"),
        StyleColor::Rgba(rgba) => write_rgba(dest, *rgba),
        StyleColor::Extended(ext) => match ext.as_ref() {
            ExtendedColor::Css(css) => write_css_color(dest, &css.color),
            ExtendedColor::ColorMix(mix) => {
                dest.push_str("color-mix(");
                write_color_interpolation_method(
                    dest,
                    ColorInterpolationMethod {
                        space: mix.space,
                        hue: mix.hue,
                    },
                );
                for item in &mix.items {
                    dest.push_str(", ");
                    write_style_color_computed(dest, &item.color);
                    dest.push(' ');
                    write_color_number(dest, item.weight);
                    dest.push('%');
                }
                dest.push(')');
            }
            ExtendedColor::RelativeColor(rel) => {
                match rel.space {
                    ColorSpace::SrgbLegacy => dest.push_str("rgb(from "),
                    ColorSpace::Hsl => dest.push_str("hsl(from "),
                    ColorSpace::Hwb => dest.push_str("hwb(from "),
                    ColorSpace::Lab => dest.push_str("lab(from "),
                    ColorSpace::Lch => dest.push_str("lch(from "),
                    ColorSpace::Oklab => dest.push_str("oklab(from "),
                    ColorSpace::Oklch => dest.push_str("oklch(from "),
                    _ => dest.push_str("color(from "),
                }
                write_style_color_computed(dest, &rel.origin);
                if let Some(space_name) = rel.space.color_function_name() {
                    dest.push(' ');
                    dest.push_str(space_name);
                }
                let names = rel.space.relative_channel_names();
                for i in 0..3 {
                    dest.push(' ');
                    write_relative_channel_computed(&rel.channels[i], &names, dest);
                }
                if !matches!(rel.channels[3], RelativeChannel::Origin(3)) {
                    dest.push_str(" / ");
                    write_relative_channel_computed(&rel.channels[3], &names, dest);
                }
                dest.push(')');
            }
        },
    }
}

fn write_relative_channel_computed(
    channel: &RelativeChannel,
    names: &[&'static str; 4],
    dest: &mut String,
) {
    match channel {
        RelativeChannel::None => dest.push_str("none"),
        RelativeChannel::Const(v) => write_color_number(dest, f32_from_f64(*v)),
        RelativeChannel::Origin(idx) => dest.push_str(names[usize::from(*idx)]),
        RelativeChannel::Expr(expr) => {
            dest.push_str("calc(");
            write_relative_expr_computed(expr, names, dest);
            dest.push(')');
        }
    }
}

fn write_relative_expr_computed(
    expr: &computed_style::RelativeChannelExpr,
    names: &[&'static str; 4],
    dest: &mut String,
) {
    use computed_style::RelativeChannelExpr;
    match expr {
        RelativeChannelExpr::Const(v) => write_color_number(dest, f32_from_f64(*v)),
        RelativeChannelExpr::Channel(idx) => dest.push_str(names[usize::from(*idx)]),
        RelativeChannelExpr::Negate(inner) => {
            dest.push_str("(-1 * ");
            write_relative_expr_computed(inner, names, dest);
            dest.push(')');
        }
        RelativeChannelExpr::Product(k, inner) => {
            dest.push('(');
            write_color_number(dest, f32_from_f64(*k));
            dest.push_str(" * ");
            write_relative_expr_computed(inner, names, dest);
            dest.push(')');
        }
        RelativeChannelExpr::Sum(items) => {
            dest.push('(');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    dest.push_str(" + ");
                }
                write_relative_expr_computed(item, names, dest);
            }
            dest.push(')');
        }
        RelativeChannelExpr::Multiply(items) => {
            dest.push('(');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    dest.push_str(" * ");
                }
                write_relative_expr_computed(item, names, dest);
            }
            dest.push(')');
        }
        RelativeChannelExpr::Divide(pair) => {
            let [lhs, rhs] = pair.as_ref();
            dest.push('(');
            write_relative_expr_computed(lhs, names, dest);
            dest.push_str(" / ");
            write_relative_expr_computed(rhs, names, dest);
            dest.push(')');
        }
        RelativeChannelExpr::Min(items) => {
            dest.push_str("min(");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    dest.push_str(", ");
                }
                write_relative_expr_computed(item, names, dest);
            }
            dest.push(')');
        }
        RelativeChannelExpr::Max(items) => {
            dest.push_str("max(");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    dest.push_str(", ");
                }
                write_relative_expr_computed(item, names, dest);
            }
            dest.push(')');
        }
        RelativeChannelExpr::Clamp(triple) => {
            dest.push_str("clamp(");
            write_relative_expr_computed(&triple[0], names, dest);
            dest.push_str(", ");
            write_relative_expr_computed(&triple[1], names, dest);
            dest.push_str(", ");
            write_relative_expr_computed(&triple[2], names, dest);
            dest.push(')');
        }
        RelativeChannelExpr::Call { func, args, .. } => {
            dest.push_str(func.name());
            dest.push('(');
            for (i, arg) in args.iter().enumerate() {
                if i > 0 {
                    dest.push_str(", ");
                }
                write_relative_expr_computed(arg, names, dest);
            }
            dest.push(')');
        }
    }
}

/// Serializes a resolved [`CssColor`] per CSS Color 4 § 15.
pub(crate) fn write_css_color(dest: &mut String, color: &CssColor) {
    if color.is_legacy() {
        write_rgba(dest, color.to_srgb_u8());
        return;
    }
    let space = if color.space == ColorSpace::SrgbLegacy {
        ColorSpace::Srgb
    } else {
        color.space
    };
    let append_percent = matches!(space, ColorSpace::Hsl | ColorSpace::Hwb);
    write_function_prefix(space, dest);
    for i in 0..3 {
        if i > 0 {
            dest.push(' ');
        }
        if color.is_missing(i) {
            dest.push_str("none");
        } else {
            write_color_number(dest, color.components[i]);
            if append_percent && i > 0 && color.components[i].is_finite() {
                dest.push('%');
            }
        }
    }
    if color.is_missing(3) {
        dest.push_str(" / none");
    } else if color.components[3] != 1.0 {
        dest.push_str(" / ");
        write_color_number(dest, color.components[3]);
    }
    dest.push(')');
}

fn srgb_f64_to_u8(rgb: [f64; 3], alpha: f64) -> Color {
    let chan = |v: f64| -> u8 {
        if v.is_nan() {
            0
        } else {
            clamp_round(v.clamp(0.0, 1.0) * 255.0)
        }
    };
    let alpha = srgb_u8(f32_from_f64(alpha));
    Color::rgba(chan(rgb[0]), chan(rgb[1]), chan(rgb[2]), alpha)
}

const fn percent_scales(space: ColorSpace) -> [f64; 3] {
    match space {
        ColorSpace::SrgbLegacy => [255.0, 255.0, 255.0],
        ColorSpace::Hsl | ColorSpace::Hwb => [1.0, 100.0, 100.0],
        ColorSpace::Lab => [100.0, 125.0, 125.0],
        ColorSpace::Lch => [100.0, 150.0, 1.0],
        ColorSpace::Oklab => [1.0, 0.4, 0.4],
        ColorSpace::Oklch => [1.0, 0.4, 1.0],
        _ => [1.0, 1.0, 1.0],
    }
}

/// Static evaluation context (promoted to `.rodata`) for math functions with
/// no element-dependent units.
const NO_ELEMENT: ComputeContext<'static> = ComputeContext::plain(0.0);

#[inline]
const fn no_element() -> &'static ComputeContext<'static> {
    &NO_ELEMENT
}

fn invalid<'i, T>(input: &Parser<'i, '_>) -> ParseResult<'i, T> {
    Err(input.new_custom_error(()))
}

/// Converts a CSS `<angle>` dimension token into degrees.
fn angle_degrees(value: f32, unit: &str) -> Option<f64> {
    let v = f64::from(value);
    Some(match_ignore_ascii_case! { unit,
        "deg" => v,
        "grad" => v * 0.9,
        "rad" => v * (180.0 / PI),
        "turn" => v * 360.0,
        _ => return None,
    })
}

/// Parses `<number> | <percentage> | none` (or a math function of those kinds).
/// Returns `(value, was_percentage)`.
fn parse_num_or_pct<'i>(
    input: &mut Parser<'i, '_>,
    percent_scale: f64,
    allow_none: bool,
) -> ParseResult<'i, (ChannelValue, bool)> {
    if allow_none && input.try_parse(|i| i.expect_ident_matching("none")).is_ok() {
        return Ok((ChannelValue::None, false));
    }
    if let Ok(calc) = input.try_parse(|i| parse_color_calc(i, &[Kind::Number, Kind::Percent])) {
        let is_pct = calc.kind == Kind::Percent;
        return Ok((ChannelValue::Calc(calc), is_pct));
    }
    match *input.next()? {
        Token::Number { value, .. } => Ok((ChannelValue::Number(value), false)),
        Token::Percentage { unit_value, .. } => Ok((
            ChannelValue::Number(f32_from_f64(f64::from(unit_value) * percent_scale)),
            true,
        )),
        _ => invalid(input),
    }
}

/// Parses `<percentage>` only (or a math function returning `Kind::Percent`),
/// for legacy comma-separated `hsl(h, s%, l%)`.
fn parse_pct_only<'i>(input: &mut Parser<'i, '_>, scale: f64) -> ParseResult<'i, ChannelValue> {
    if let Ok(calc) = input.try_parse(|i| parse_color_calc(i, &[Kind::Percent])) {
        return Ok(ChannelValue::Calc(calc));
    }
    match *input.next()? {
        Token::Percentage { unit_value, .. } => Ok(ChannelValue::Number(f32_from_f64(
            f64::from(unit_value) * scale,
        ))),
        _ => invalid(input),
    }
}

/// Parses `<hue> | none` (`<number> | <angle> | none`, or math function).
fn parse_hue<'i>(input: &mut Parser<'i, '_>, allow_none: bool) -> ParseResult<'i, ChannelValue> {
    if allow_none && input.try_parse(|i| i.expect_ident_matching("none")).is_ok() {
        return Ok(ChannelValue::None);
    }
    if let Ok(calc) = input.try_parse(|i| parse_color_calc(i, &[Kind::Angle, Kind::Number])) {
        return Ok(ChannelValue::Calc(calc));
    }
    let token = input.next()?.clone();
    match token {
        Token::Number { value, .. } => Ok(ChannelValue::Number(f32_from_f64(normalize_hue(
            f64::from(value),
        )))),
        Token::Dimension {
            value, ref unit, ..
        } => {
            let Some(deg) = angle_degrees(value, unit) else {
                return invalid(input);
            };
            Ok(ChannelValue::Number(f32_from_f64(normalize_hue(deg))))
        }
        _ => invalid(input),
    }
}

/// Parses optional `[ , <alpha> ]` (legacy) or `[ / <alpha> ]` (modern).
fn parse_optional_alpha<'i>(
    input: &mut Parser<'i, '_>,
    legacy: bool,
) -> ParseResult<'i, ChannelValue> {
    if input.is_exhausted() {
        return Ok(ChannelValue::Number(1.0));
    }
    if legacy {
        input.expect_comma()?;
    } else {
        input.expect_delim('/')?;
    }
    let (mut alpha, _) = parse_num_or_pct(input, 1.0, !legacy)?;
    if let ChannelValue::Number(ref mut v) = alpha {
        *v = v.clamp(0.0, 1.0);
    }
    Ok(alpha)
}

fn clamp_literal(ch: &mut ChannelValue, lo: f32, hi: f32) {
    if let ChannelValue::Number(v) = ch {
        *v = if v.is_nan() { 0.0 } else { v.clamp(lo, hi) };
    }
}

/// Parses any CSS Color 4 color function (`rgb`, `rgba`, `hsl`, `hsla`, `hwb`,
/// `lab`, `lch`, `oklab`, `oklch`, `color`).
pub(crate) fn parse_color_function<'i>(
    name: &str,
    input: &mut Parser<'i, '_>,
) -> ParseResult<'i, SpecifiedColor> {
    if name.eq_ignore_ascii_case("rgb") || name.eq_ignore_ascii_case("rgba") {
        input.parse_nested_block(parse_rgb)
    } else if name.eq_ignore_ascii_case("hsl") || name.eq_ignore_ascii_case("hsla") {
        input.parse_nested_block(|i| parse_hsl(i, false))
    } else if name.eq_ignore_ascii_case("hwb") {
        input.parse_nested_block(|i| parse_hwb(i, false))
    } else if name.eq_ignore_ascii_case("lab") {
        input.parse_nested_block(|i| parse_lab(i, ColorSpace::Lab))
    } else if name.eq_ignore_ascii_case("oklab") {
        input.parse_nested_block(|i| parse_lab(i, ColorSpace::Oklab))
    } else if name.eq_ignore_ascii_case("lch") {
        input.parse_nested_block(|i| parse_lch(i, ColorSpace::Lch))
    } else if name.eq_ignore_ascii_case("oklch") {
        input.parse_nested_block(|i| parse_lch(i, ColorSpace::Oklch))
    } else if name.eq_ignore_ascii_case("color") {
        input.parse_nested_block(parse_predefined_color)
    } else if name.eq_ignore_ascii_case("color-mix") {
        input.parse_nested_block(parse_color_mix)
    } else if name.eq_ignore_ascii_case("light-dark") {
        input.parse_nested_block(parse_light_dark)
    } else {
        invalid(input)
    }
}

fn finish_legacy(
    space: ColorSpace,
    channels: [ChannelValue; 4],
    preserve_polar_legacy: bool,
) -> SpecifiedColor {
    let has_elem_calc = channels.iter().any(ChannelValue::needs_element);
    let has_none = channels.iter().any(ChannelValue::is_none);
    if has_elem_calc {
        return SpecifiedColor::extended(ExtendedSpecifiedColor::Function(
            SpecifiedColorFunction { space, channels },
        ));
    }
    let func = SpecifiedColorFunction { space, channels };
    match func.compute_inner(no_element(), preserve_polar_legacy) {
        StyleColor::Rgba(c) if !has_none => SpecifiedColor::Rgba(c),
        StyleColor::Extended(ext) => {
            let css = ext.resolve_css(&computed_style::ComputedColor::BLACK);
            SpecifiedColor::extended(ExtendedSpecifiedColor::Resolved(css))
        }
        StyleColor::Rgba(c) => SpecifiedColor::Rgba(c),
        StyleColor::CurrentColor => SpecifiedColor::CurrentColor,
    }
}

fn finish_modern(space: ColorSpace, channels: [ChannelValue; 4]) -> SpecifiedColor {
    if channels.iter().any(ChannelValue::is_calc) {
        return SpecifiedColor::extended(ExtendedSpecifiedColor::Function(
            SpecifiedColorFunction { space, channels },
        ));
    }
    let func = SpecifiedColorFunction { space, channels };
    let css = func
        .compute(no_element())
        .resolve_css(&computed_style::ComputedColor::BLACK);
    SpecifiedColor::extended(ExtendedSpecifiedColor::Resolved(css))
}

fn parse_rgb<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, SpecifiedColor> {
    if input.try_parse(|i| i.expect_ident_matching("from")).is_ok() {
        return parse_relative_color(input, ColorSpace::SrgbLegacy);
    }
    let (mut r, r_pct) = parse_num_or_pct(input, 255.0, true)?;
    let legacy = input.try_parse(|i| i.expect_comma()).is_ok();
    if legacy && r.is_none() {
        return invalid(input);
    }
    let (mut g, g_pct) = parse_num_or_pct(input, 255.0, !legacy)?;
    if legacy {
        input.expect_comma()?;
    }
    let (mut b, b_pct) = parse_num_or_pct(input, 255.0, !legacy)?;
    if legacy && !(r_pct == g_pct && g_pct == b_pct) {
        return invalid(input);
    }
    let a = parse_optional_alpha(input, legacy)?;
    input.expect_exhausted()?;

    clamp_literal(&mut r, 0.0, 255.0);
    clamp_literal(&mut g, 0.0, 255.0);
    clamp_literal(&mut b, 0.0, 255.0);
    Ok(finish_legacy(ColorSpace::SrgbLegacy, [r, g, b, a], false))
}

fn parse_hsl<'i>(
    input: &mut Parser<'i, '_>,
    preserve_polar_legacy: bool,
) -> ParseResult<'i, SpecifiedColor> {
    if input.try_parse(|i| i.expect_ident_matching("from")).is_ok() {
        return parse_relative_color(input, ColorSpace::Hsl);
    }
    let h = parse_hue(input, true)?;
    let legacy = input.try_parse(|i| i.expect_comma()).is_ok();
    if legacy && h.is_none() {
        return invalid(input);
    }
    let mut s = if legacy {
        parse_pct_only(input, 100.0)?
    } else {
        parse_num_or_pct(input, 100.0, true)?.0
    };
    if legacy {
        input.expect_comma()?;
    }
    let l = if legacy {
        parse_pct_only(input, 100.0)?
    } else {
        parse_num_or_pct(input, 100.0, true)?.0
    };
    let a = parse_optional_alpha(input, legacy)?;
    input.expect_exhausted()?;

    // Specified form clamps saturation below at 0 (CSS Color 4 § 7); upper
    // bounds on `s` and `l` are applied at resolution time.
    if let ChannelValue::Number(ref mut v) = s {
        *v = if v.is_nan() { 0.0 } else { v.max(0.0) };
    }
    Ok(finish_legacy(
        ColorSpace::Hsl,
        [h, s, l, a],
        preserve_polar_legacy,
    ))
}

fn parse_hwb<'i>(
    input: &mut Parser<'i, '_>,
    preserve_polar_legacy: bool,
) -> ParseResult<'i, SpecifiedColor> {
    if input.try_parse(|i| i.expect_ident_matching("from")).is_ok() {
        return parse_relative_color(input, ColorSpace::Hwb);
    }
    let h = parse_hue(input, true)?;
    let (w, _) = parse_num_or_pct(input, 100.0, true)?;
    let (b, _) = parse_num_or_pct(input, 100.0, true)?;
    let a = parse_optional_alpha(input, false)?;
    input.expect_exhausted()?;
    Ok(finish_legacy(
        ColorSpace::Hwb,
        [h, w, b, a],
        preserve_polar_legacy,
    ))
}

fn parse_lab<'i>(input: &mut Parser<'i, '_>, space: ColorSpace) -> ParseResult<'i, SpecifiedColor> {
    if input.try_parse(|i| i.expect_ident_matching("from")).is_ok() {
        return parse_relative_color(input, space);
    }
    let [l_scale, ab_scale, _] = percent_scales(space);
    let (mut l, _) = parse_num_or_pct(input, l_scale, true)?;
    let (a, _) = parse_num_or_pct(input, ab_scale, true)?;
    let (b, _) = parse_num_or_pct(input, ab_scale, true)?;
    let alpha = parse_optional_alpha(input, false)?;
    input.expect_exhausted()?;

    clamp_literal(&mut l, 0.0, f32_from_f64(l_scale));
    Ok(finish_modern(space, [l, a, b, alpha]))
}

fn parse_lch<'i>(input: &mut Parser<'i, '_>, space: ColorSpace) -> ParseResult<'i, SpecifiedColor> {
    if input.try_parse(|i| i.expect_ident_matching("from")).is_ok() {
        return parse_relative_color(input, space);
    }
    let [l_scale, c_scale, _] = percent_scales(space);
    let (mut l, _) = parse_num_or_pct(input, l_scale, true)?;
    let (mut c, _) = parse_num_or_pct(input, c_scale, true)?;
    let h = parse_hue(input, true)?;
    let alpha = parse_optional_alpha(input, false)?;
    input.expect_exhausted()?;

    clamp_literal(&mut l, 0.0, f32_from_f64(l_scale));
    if let ChannelValue::Number(ref mut v) = c {
        *v = if v.is_nan() { 0.0 } else { v.max(0.0) };
    }
    Ok(finish_modern(space, [l, c, h, alpha]))
}

fn parse_predefined_color<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, SpecifiedColor> {
    if input.try_parse(|i| i.expect_ident_matching("from")).is_ok() {
        let origin = parse_mix_color(input)?;
        let ident = input.expect_ident()?.clone();
        let Some(space) = ColorSpace::from_color_function_name(&ident) else {
            return invalid(input);
        };
        return parse_relative_channels(input, space, origin);
    }
    let ident = input.expect_ident()?.clone();
    let Some(space) = ColorSpace::from_color_function_name(&ident) else {
        return invalid(input);
    };
    let (c0, _) = parse_num_or_pct(input, 1.0, true)?;
    let (c1, _) = parse_num_or_pct(input, 1.0, true)?;
    let (c2, _) = parse_num_or_pct(input, 1.0, true)?;
    let alpha = parse_optional_alpha(input, false)?;
    input.expect_exhausted()?;
    Ok(finish_modern(space, [c0, c1, c2, alpha]))
}

fn parse_mix_weight<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, MixWeight> {
    if let Ok(calc) = input.try_parse(|i| parse_color_calc(i, &[Kind::Percent])) {
        return Ok(MixWeight::Calc(calc));
    }
    match *input.next()? {
        Token::Percentage { unit_value, .. } => {
            let pct = f64::from(unit_value) * 100.0;
            if !(0.0..=100.0).contains(&pct) {
                return invalid(input);
            }
            Ok(MixWeight::Percent(f32_from_f64(pct)))
        }
        _ => invalid(input),
    }
}

/// Parses a `<color>` argument inside `color-mix()`, preserving unquantized
/// `hsl()` / `hwb()` coordinates (and author-specified powerless hues) while
/// keeping top-level `hsl()` / `hwb()` inline as `SpecifiedColor::Rgba`.
fn parse_mix_color<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, SpecifiedColor> {
    if let Ok(color) = input.try_parse(|i| {
        let name = i.expect_function()?.clone();
        if name.eq_ignore_ascii_case("hsl") || name.eq_ignore_ascii_case("hsla") {
            i.parse_nested_block(|nested| parse_hsl(nested, true))
        } else if name.eq_ignore_ascii_case("hwb") {
            i.parse_nested_block(|nested| parse_hwb(nested, true))
        } else {
            invalid(i)
        }
    }) {
        return Ok(color);
    }
    parse_style_color(input)
}

fn parse_color_mix_item<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, SpecifiedColorMixItem> {
    if let Ok(weight) = input.try_parse(parse_mix_weight) {
        let color = parse_mix_color(input)?;
        return Ok(SpecifiedColorMixItem {
            color,
            weight: Some(weight),
        });
    }
    let color = parse_mix_color(input)?;
    let weight = input.try_parse(parse_mix_weight).ok();
    Ok(SpecifiedColorMixItem { color, weight })
}

fn parse_color_mix<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, SpecifiedColor> {
    let method = if let Ok(method) = input.try_parse(|i| {
        let method = parse_color_interpolation_method(i)?;
        i.expect_comma()?;
        Ok::<_, cssparser::ParseError<'i, ()>>(method)
    }) {
        method
    } else {
        // Reject malformed `in <space> ...` or missing comma after `in <space>`.
        if input.try_parse(|i| i.expect_ident_matching("in")).is_ok() {
            return invalid(input);
        }
        ColorInterpolationMethod::OKLAB
    };
    let items = input.parse_comma_separated(parse_color_mix_item)?;
    if items.is_empty() {
        return invalid(input);
    }
    input.expect_exhausted()?;
    Ok(SpecifiedColor::extended(ExtendedSpecifiedColor::ColorMix(
        SpecifiedColorMix {
            method,
            items: items.into_boxed_slice(),
        },
    )))
}

fn parse_light_dark<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, SpecifiedColor> {
    let light = parse_mix_color(input)?;
    input.expect_comma()?;
    let dark = parse_mix_color(input)?;
    input.expect_exhausted()?;
    Ok(SpecifiedColor::extended(ExtendedSpecifiedColor::LightDark(
        Box::new(SpecifiedLightDark { light, dark }),
    )))
}

fn parse_relative_channel_keyword<'i>(
    input: &mut Parser<'i, '_>,
    names: &[&'static str; 4],
) -> ParseResult<'i, u8> {
    let ident = input.expect_ident()?.clone();
    let Some(idx) = names
        .iter()
        .position(|name| ident.eq_ignore_ascii_case(name))
    else {
        return invalid(input);
    };
    #[expect(
        clippy::cast_possible_truncation,
        reason = "channel index into a 4-element array is always 0..=3"
    )]
    Ok(idx as u8)
}

fn parse_relative_num_or_pct<'i>(
    input: &mut Parser<'i, '_>,
    names: &[&'static str; 4],
) -> ParseResult<'i, RelativeChannelValue> {
    if input.try_parse(|i| i.expect_ident_matching("none")).is_ok() {
        return Ok(RelativeChannelValue::None);
    }
    if let Ok(idx) = input.try_parse(|i| parse_relative_channel_keyword(i, names)) {
        return Ok(RelativeChannelValue::Channel(idx));
    }
    if let Ok(calc) =
        input.try_parse(|i| parse_relative_color_calc(i, &[Kind::Number, Kind::Percent], names))
    {
        return Ok(RelativeChannelValue::Calc(calc));
    }
    match *input.next()? {
        Token::Number { value, .. } => Ok(RelativeChannelValue::Number(value)),
        Token::Percentage { unit_value, .. } => Ok(RelativeChannelValue::Percent(f32_from_f64(
            f64::from(unit_value) * 100.0,
        ))),
        _ => invalid(input),
    }
}

fn parse_relative_hue<'i>(
    input: &mut Parser<'i, '_>,
    names: &[&'static str; 4],
) -> ParseResult<'i, RelativeChannelValue> {
    if input.try_parse(|i| i.expect_ident_matching("none")).is_ok() {
        return Ok(RelativeChannelValue::None);
    }
    if let Ok(idx) = input.try_parse(|i| parse_relative_channel_keyword(i, names)) {
        return Ok(RelativeChannelValue::Channel(idx));
    }
    if let Ok(calc) =
        input.try_parse(|i| parse_relative_color_calc(i, &[Kind::Angle, Kind::Number], names))
    {
        return Ok(RelativeChannelValue::Calc(calc));
    }
    let token = input.next()?.clone();
    match token {
        Token::Number { value, .. } => Ok(RelativeChannelValue::Number(value)),
        Token::Dimension {
            value, ref unit, ..
        } => {
            let Some(deg) = angle_degrees(value, unit) else {
                return invalid(input);
            };
            Ok(RelativeChannelValue::Angle(f32_from_f64(deg)))
        }
        _ => invalid(input),
    }
}

fn parse_relative_color<'i>(
    input: &mut Parser<'i, '_>,
    space: ColorSpace,
) -> ParseResult<'i, SpecifiedColor> {
    let origin = parse_mix_color(input)?;
    parse_relative_channels(input, space, origin)
}

fn parse_relative_channels<'i>(
    input: &mut Parser<'i, '_>,
    space: ColorSpace,
    origin: SpecifiedColor,
) -> ParseResult<'i, SpecifiedColor> {
    let names = space.relative_channel_names();
    let hue_idx = space.hue_index();
    let parse_slot = |i: usize, input: &mut Parser<'i, '_>| {
        if hue_idx == Some(i) {
            parse_relative_hue(input, &names)
        } else {
            parse_relative_num_or_pct(input, &names)
        }
    };
    let c0 = parse_slot(0, input)?;
    let c1 = parse_slot(1, input)?;
    let c2 = parse_slot(2, input)?;
    let alpha = if input.try_parse(|i| i.expect_delim('/')).is_ok() {
        Some(parse_relative_num_or_pct(input, &names)?)
    } else {
        None
    };
    input.expect_exhausted()?;
    Ok(SpecifiedColor::extended(
        ExtendedSpecifiedColor::RelativeColor(Box::new(SpecifiedRelativeColor {
            space,
            origin,
            channels: [c0, c1, c2],
            alpha,
        })),
    ))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use computed_style::ComputedColor;
    use cssparser::ParserInput;

    use super::*;
    use crate::canvas::{
        CanvasColor, canvas_current_color, parse_canvas_color, serialize_canvas_color,
    };
    use crate::values::{TextLinkColors, parse_color};

    fn parse_specified(css: &str) -> Option<SpecifiedColor> {
        let mut input = ParserInput::new(css);
        let mut parser = Parser::new(&mut input);
        parser.parse_entirely(parse_color).ok()
    }

    fn specified_css(css: &str) -> Option<String> {
        let color = parse_specified(css)?;
        let mut out = String::new();
        color.to_css(&mut out);
        Some(out)
    }

    fn computed_css(css: &str, cx: &ComputeContext<'_>) -> Option<String> {
        let color = parse_specified(css)?;
        let mut out = String::new();
        match color.compute(cx) {
            StyleColor::Rgba(rgba) => write_rgba(&mut out, rgba),
            StyleColor::Extended(ext) => {
                write_css_color(&mut out, &ext.resolve_css(&ComputedColor::BLACK));
            }
            StyleColor::CurrentColor => out.push_str("currentcolor"),
        }
        Some(out)
    }

    #[test]
    fn parses_and_serializes_all_color_spaces_and_aliases() {
        for (input, expected) in [
            ("rgb(10, 20, 30)", "rgb(10, 20, 30)"),
            ("rgba(10 20 30 / 50%)", "rgba(10, 20, 30, 0.5)"),
            ("hsl(120, 100%, 50%)", "rgb(0, 255, 0)"),
            ("hsla(0.5turn 100 50 / 0.5)", "rgba(0, 255, 255, 0.5)"),
            ("hwb(120 30% 50%)", "rgb(77, 128, 77)"),
            ("hwb(200grad 0 0 / 0)", "rgba(0, 255, 255, 0)"),
            ("lab(50% 40 -20)", "lab(50 40 -20)"),
            ("lch(50 30 120deg)", "lch(50 30 120)"),
            ("oklab(50% 0.1 -0.2)", "oklab(0.5 0.1 -0.2)"),
            ("oklch(0.6 50% 180)", "oklch(0.6 0.2 180)"),
            ("color(srgb 1 0.5 0)", "color(srgb 1 0.5 0)"),
            (
                "color(srgb-linear 0.2 0.4 0.6)",
                "color(srgb-linear 0.2 0.4 0.6)",
            ),
            (
                "color(display-p3 1 0 0 / 0.5)",
                "color(display-p3 1 0 0 / 0.5)",
            ),
            (
                "color(display-p3-linear 0.5 0.25 0.125)",
                "color(display-p3-linear 0.5 0.25 0.125)",
            ),
            ("color(a98-rgb 0.1 0.2 0.3)", "color(a98-rgb 0.1 0.2 0.3)"),
            (
                "color(prophoto-rgb 0.1 0.2 0.3)",
                "color(prophoto-rgb 0.1 0.2 0.3)",
            ),
            ("color(rec2020 0.1 0.2 0.3)", "color(rec2020 0.1 0.2 0.3)"),
            ("color(xyz-d50 0.2 0.3 0.4)", "color(xyz-d50 0.2 0.3 0.4)"),
            ("color(xyz-d65 0.2 0.3 0.4)", "color(xyz-d65 0.2 0.3 0.4)"),
            ("color(xyz 0.2 0.3 0.4)", "color(xyz-d65 0.2 0.3 0.4)"),
        ] {
            assert_eq!(specified_css(input).as_deref(), Some(expected), "{input}");
            assert_eq!(
                computed_css(input, no_element()).as_deref(),
                Some(expected),
                "computed {input}"
            );
        }
    }

    #[test]
    fn rejects_invalid_legacy_and_modern_syntax() {
        for invalid in [
            "rgb(255, 0%, 0)",
            "rgb(none, 0, 0)",
            "rgb(0, none, 0)",
            "rgb(0, 0, 0, none)",
            "rgb(1 2 3, 4)",
            "rgb(1, 2, 3 / 0.5)",
            "hsl(120, 100, 50)",
            "hsl(120, 100, 50%)",
            "hsl(120, 100%, 50)",
            "hsl(none, 100%, 50%)",
            "hsl(120, 100%, 50%, none)",
            "hwb(120, 0%, 0%)",
            "lab(50, 10, 20)",
            "lch(50, 10, 20)",
            "oklab(0.5, 0.1, 0.1)",
            "oklch(0.5, 0.1, 120)",
            "color(unknown 0 0 0)",
            "color(srgb 0, 0, 0)",
            "color(srgb 0 0)",
            "color(srgb 0 0 0 1)",
            "lch(50 10 10px)",
        ] {
            assert_eq!(parse_specified(invalid), None, "should reject {invalid}");
        }
    }

    #[test]
    fn missing_components_and_non_finite_calc_serialize_per_spec() {
        assert_eq!(
            specified_css("rgb(128 none none)").as_deref(),
            Some("color(srgb 0.501961 none none)")
        );
        assert_eq!(
            specified_css("hsl(120 none 50)").as_deref(),
            Some("hsl(120 none 50%)")
        );
        assert_eq!(
            specified_css("hwb(120 none 50)").as_deref(),
            Some("hwb(120 none 50%)")
        );
        assert_eq!(
            specified_css("color(srgb 0.5 0.25 0 / none)").as_deref(),
            Some("color(srgb 0.5 0.25 0 / none)")
        );
        assert_eq!(
            specified_css("color(srgb 0 calc(infinity) 0)").as_deref(),
            Some("color(srgb 0 calc(infinity) 0)")
        );
        assert_eq!(
            specified_css("color(srgb calc(0 / 0) 0 0)").as_deref(),
            Some("color(srgb calc(NaN) 0 0)")
        );
        assert_eq!(
            computed_css("lch(50 calc(infinity) 0)", no_element()).as_deref(),
            Some("lch(50 calc(infinity) 0)")
        );
        assert_eq!(
            computed_css("lch(50 10 calc(infinity))", no_element()).as_deref(),
            Some("lch(50 10 0)")
        );
        assert_eq!(
            computed_css(
                "rgb(calc(infinity) calc(-infinity) calc(0 / 0))",
                no_element()
            )
            .as_deref(),
            Some("rgb(255, 0, 0)")
        );
        assert_eq!(
            computed_css(
                "lab(calc(-50) calc(infinity) calc(-infinity))",
                no_element()
            )
            .as_deref(),
            Some("lab(0 calc(infinity) calc(-infinity))")
        );
    }

    #[test]
    fn deferred_calc_tracks_em_and_viewport_dependencies() {
        let expr_em = "rgb(calc(50% + (10% * sign(1em - 10px))) 0 0 / 0.5)";
        assert_eq!(
            specified_css(expr_em).as_deref(),
            Some("rgb(calc(50% + (10% * sign(1em - 10px))) 0 0 / 0.5)")
        );
        let em_used = Cell::new(false);
        let cx_big = ComputeContext {
            font_size: 20.0,
            parent_font_size: 16.0,
            em_used: Some(&em_used),
            ..ComputeContext::plain(16.0)
        };
        assert_eq!(
            computed_css(expr_em, &cx_big).as_deref(),
            Some("rgba(153, 0, 0, 0.5)")
        );
        assert!(em_used.get(), "color calc must flag em_used");

        let expr_vw = "oklch(calc(0.5 + (0.2 * sign(1vw - 10px))) 0.1 120)";
        let vw_used = Cell::new(false);
        let cx_vw = ComputeContext {
            viewport: Some((gfx::SizeF::new(500.0, 400.0), &vw_used)),
            ..ComputeContext::plain(16.0)
        };
        assert_eq!(
            computed_css(expr_vw, &cx_vw).as_deref(),
            Some("oklch(0.3 0.1 120)")
        );
        assert!(vw_used.get(), "color calc must flag viewport_used");
    }

    #[test]
    fn canvas_color_parsing_and_serialization_supports_color_4() {
        let sys = &gfx::SystemColors::DEFAULT;
        let round = |css: &str| match parse_canvas_color(css, sys) {
            Some(CanvasColor::Color(c)) => Some(serialize_canvas_color(&c)),
            _ => None,
        };
        assert_eq!(round("hsl(120, 100%, 50%)").as_deref(), Some("#00ff00"));
        assert_eq!(
            round("hsla(120, 100%, 50%, 0.5)").as_deref(),
            Some("rgba(0, 255, 0, 0.5)")
        );
        assert_eq!(
            round("oklch(0.6 0.2 150)").as_deref(),
            Some("oklch(0.6 0.2 150)")
        );
        assert_eq!(
            round("color(display-p3 1 0 0 / 0.5)").as_deref(),
            Some("color(display-p3 1 0 0 / 0.5)")
        );
        let current = canvas_current_color(Some("color: oklch(0.6 0.2 150)"), sys);
        assert_eq!(serialize_canvas_color(&current), "oklch(0.6 0.2 150)");

        assert_eq!(
            round("color-mix(in srgb, red, blue)").as_deref(),
            Some("color(srgb 0.5 0 0.5)")
        );
        match parse_canvas_color("color-mix(in srgb, black, currentcolor)", sys) {
            Some(CanvasColor::Dynamic(sc)) => {
                let c = sc.resolve_computed(&ComputedColor::Rgba(Color::rgb(255, 0, 0)));
                assert_eq!(serialize_canvas_color(&c), "color(srgb 0.5 0 0)");
            }
            other => panic!("expected CanvasColor::Dynamic, got {other:?}"),
        }
    }

    #[test]
    fn color_mix_parsing_serialization_and_computation() {
        for (input, expected) in [
            ("color-mix(red)", "color-mix(red)"),
            ("color-mix(red 100%)", "color-mix(red)"),
            ("color-mix(in oklab, red, blue)", "color-mix(red, blue)"),
            ("color-mix(in oklab, red 50%, blue)", "color-mix(red, blue)"),
            (
                "color-mix(in srgb, red 25%, blue)",
                "color-mix(in srgb, red 25%, blue 75%)",
            ),
            (
                "color-mix(in srgb, 25% red, blue)",
                "color-mix(in srgb, red 25%, blue 75%)",
            ),
            (
                "color-mix(in xyz, red, green, blue)",
                "color-mix(in xyz-d65, red, green, blue)",
            ),
            (
                "color-mix(in oklch shorter hue, red, blue)",
                "color-mix(in oklch, red, blue)",
            ),
            (
                "color-mix(in oklch longer hue, red, blue)",
                "color-mix(in oklch longer hue, red, blue)",
            ),
            (
                "color-mix(in srgb, red calc(20%), blue)",
                "color-mix(in srgb, red calc(20%), blue)",
            ),
            (
                "color-mix(in hsl, hsl(0 100% 100%), blue)",
                "color-mix(in hsl, rgb(255, 255, 255), blue)",
            ),
        ] {
            assert_eq!(specified_css(input).as_deref(), Some(expected), "{input}");
        }

        for invalid_css in [
            "color-mix()",
            "color-mix(in srgb)",
            "color-mix(in srgb red, blue)",
            "color-mix(in bogus, red, blue)",
            "color-mix(in srgb longer hue, red, blue)",
            "color-mix(in oklch longer, red, blue)",
            "color-mix(in srgb, red -1%, blue)",
            "color-mix(in srgb, red 101%, blue)",
            "color-mix(red, blue, in srgb)",
            "color-mix(in srgb, red 20% 30%, blue)",
        ] {
            assert_eq!(specified_css(invalid_css), None, "{invalid_css}");
        }

        // Author `hsl()`/`hwb()` powerless hues are preserved inside `color-mix()`.
        assert_eq!(
            computed_css("color-mix(in hsl, hsl(0 100% 100%), blue)", no_element()).as_deref(),
            Some("color(srgb 1 0.5 1)")
        );
        assert_eq!(
            computed_css("color-mix(in hwb, hwb(0 50 50), blue)", no_element()).as_deref(),
            Some("color(srgb 0.75 0.25 0.75)")
        );
        // Out-of-range `calc()` weights clamp to `[0%, 100%]` at compute time.
        assert_eq!(
            computed_css(
                "color-mix(in srgb, red calc(150%), blue calc(-20%))",
                no_element()
            )
            .as_deref(),
            Some("color(srgb 1 0 0)")
        );
        // `em` / `vw` inside `color-mix()` percentage weights flag dependencies.
        let em_used = Cell::new(false);
        let cx_em = ComputeContext {
            font_size: 20.0,
            parent_font_size: 16.0,
            em_used: Some(&em_used),
            ..ComputeContext::plain(16.0)
        };
        assert_eq!(
            computed_css(
                "color-mix(in srgb, red calc(50% + (10% * sign(1em - 15px))), blue)",
                &cx_em
            )
            .as_deref(),
            Some("color(srgb 0.6 0 0.4)")
        );
        assert!(em_used.get());

        let vw_used = Cell::new(false);
        let cx_vw = ComputeContext {
            viewport: Some((gfx::SizeF::new(500.0, 400.0), &vw_used)),
            ..ComputeContext::plain(16.0)
        };
        assert_eq!(
            computed_css(
                "color-mix(in srgb, red calc(50% + (10% * sign(1vw - 10px))), blue)",
                &cx_vw
            )
            .as_deref(),
            Some("color(srgb 0.4 0 0.6)")
        );
        assert!(vw_used.get());
    }

    #[test]
    fn light_dark_and_relative_color_parsing_and_computation() {
        // `light-dark()` specified serialization keeps both branches.
        assert_eq!(
            specified_css("light-dark(red, blue)").as_deref(),
            Some("light-dark(red, blue)")
        );
        assert_eq!(
            specified_css("light-dark(light-dark(white, gray), black)").as_deref(),
            Some("light-dark(light-dark(white, gray), black)")
        );
        for bad in [
            "light-dark()",
            "light-dark(red)",
            "light-dark(red blue)",
            "light-dark(red, blue, green)",
            "light-dark(notacolor, blue)",
        ] {
            assert_eq!(specified_css(bad), None, "{bad}");
        }

        // Branch selection & `color_scheme_used` dependency tracking.
        let light_flag = Cell::new(false);
        let cx_light = ComputeContext {
            color_scheme: UsedColorScheme::Light,
            color_scheme_used: Some(&light_flag),
            ..ComputeContext::plain(0.0)
        };
        assert_eq!(
            computed_css("light-dark(rgb(1, 2, 3), rgb(4, 5, 6))", &cx_light).as_deref(),
            Some("rgb(1, 2, 3)")
        );
        assert!(light_flag.get());

        let dark_flag = Cell::new(false);
        let cx_dark = ComputeContext {
            color_scheme: UsedColorScheme::Dark,
            color_scheme_used: Some(&dark_flag),
            ..ComputeContext::plain(0.0)
        };
        assert_eq!(
            computed_css("light-dark(rgb(1, 2, 3), rgb(4, 5, 6))", &cx_dark).as_deref(),
            Some("rgb(4, 5, 6)")
        );
        assert!(dark_flag.get());

        // Dark-mode `-webkit-link` & `-webkit-activelink` use `SystemColors::DARK`
        // unless overridden by `<body link>` / `<body alink>`, and flag `color_scheme_used`.
        let link_flag = Cell::new(false);
        let cx_dark_link = ComputeContext {
            color_scheme: UsedColorScheme::Dark,
            color_scheme_used: Some(&link_flag),
            ..ComputeContext::plain(0.0)
        };
        assert_eq!(
            computed_css("-webkit-link", &cx_dark_link).as_deref(),
            Some("rgb(158, 158, 255)")
        );
        assert!(link_flag.get());
        assert_eq!(
            computed_css("-webkit-activelink", &cx_dark_link).as_deref(),
            Some("rgb(255, 158, 158)")
        );
        let custom_link = TextLinkColors {
            link: Color::rgb(12, 34, 56),
            active_link: Color::rgb(78, 90, 12),
        };
        let cx_custom_link = ComputeContext {
            color_scheme: UsedColorScheme::Dark,
            link_colors: custom_link,
            ..ComputeContext::plain(0.0)
        };
        assert_eq!(
            computed_css("-webkit-link", &cx_custom_link).as_deref(),
            Some("rgb(12, 34, 56)")
        );
        assert_eq!(
            computed_css("-webkit-activelink", &cx_custom_link).as_deref(),
            Some("rgb(78, 90, 12)")
        );

        // Relative color specified serialization (`rgba`/`hsla` normalize, `xyz` -> `xyz-d65`,
        // explicit `/ 1` opaque alpha preserved, non-finite product keeps parens).
        assert_eq!(
            specified_css("rgba(from red r g b / 1)").as_deref(),
            Some("rgb(from red r g b / 1)")
        );
        assert_eq!(
            specified_css("hsla(from red h 50% 25%)").as_deref(),
            Some("hsl(from red h 50% 25%)")
        );
        assert_eq!(
            specified_css("color(from red xyz x y z)").as_deref(),
            Some("color(from red xyz-d65 x y z)")
        );
        assert_eq!(
            specified_css("rgb(from red 300 -10 50%)").as_deref(),
            Some("rgb(from red 300 -10 50%)")
        );
        assert_eq!(
            specified_css("lch(from blue calc((49.44 - l) * infinity) 0 0)").as_deref(),
            Some("lch(from blue calc(infinity * (49.44 - l)) 0 0)")
        );

        // Relative color computation edge cases (`infinity`, angle/angle division,
        // `none` forwarding vs `calc()`, omitted alpha, `hsl` unclamped round-trip,
        // plain decimal `write_color_number` without `e-05`).
        assert_eq!(
            computed_css(
                "lch(from blue calc((49.44 - l) * infinity) 0 0)",
                no_element()
            )
            .as_deref(),
            Some("lch(100 0 0)")
        );
        assert!(
            computed_css(
                "hsl(from hsl(50 50 50) h s calc((sin(l * (50rad / (50deg * (180 / pi)))) + 1) * 50))",
                no_element()
            )
            .is_some()
        );
        assert_eq!(
            computed_css(
                "rgb(from color(srgb none 0.5 0.25 / none) r calc(r + 0) b)",
                no_element()
            )
            .as_deref(),
            Some("color(srgb none 0 0.25 / none)")
        );
        assert_eq!(
            computed_css("rgb(from rgb(255 0 0 / 0.5) b g r)", no_element()).as_deref(),
            Some("color(srgb 0 0 1 / 0.501961)")
        );
        assert_eq!(
            computed_css("rgb(from color(srgb 1 0 0 / 0.5) b g r)", no_element()).as_deref(),
            Some("color(srgb 0 0 1 / 0.5)")
        );
        assert_eq!(
            computed_css("hsl(339.803 266.585% none)", no_element()).as_deref(),
            Some("hsl(339.803 266.585% none)")
        );
        let mut small = String::new();
        write_color_number(&mut small, 6.79592e-5);
        assert!(!small.contains('e'), "{small}");
        assert_eq!(small, "0.0000679592");

        // Invalid relative colors and percentages without context in `<hue>`.
        for bad in [
            "rgb(from red, r, g, b)",
            "rgb(from red l g b)",
            "rgb(0 0 0 / alpha)",
            "rgb(from red calc(r + 1%) g b)",
            "hsl(from red calc(h + 1deg) s l)",
            "hsl(calc(sign(50%) * 1deg) 82% 43%)",
            "hsl(from red calc(sign(50%) * 1deg) s l)",
        ] {
            assert_eq!(specified_css(bad), None, "{bad}");
        }

        // `em` / `vw` dependency tracking inside relative color `calc()` with `currentcolor`.
        let em_flag = Cell::new(false);
        let cx_em = ComputeContext {
            font_size: 20.0,
            em_used: Some(&em_flag),
            ..ComputeContext::plain(0.0)
        };
        assert!(
            computed_css(
                "color(from currentcolor srgb calc(r + sign(1em - 15px)) g b)",
                &cx_em
            )
            .is_some()
        );
        assert!(em_flag.get());

        let vw_flag = Cell::new(false);
        let cx_vw = ComputeContext {
            viewport: Some((gfx::SizeF::new(500.0, 400.0), &vw_flag)),
            ..ComputeContext::plain(0.0)
        };
        assert!(
            computed_css(
                "color(from currentcolor srgb calc(r + sign(1vw - 10px)) g b)",
                &cx_vw
            )
            .is_some()
        );
        assert!(vw_flag.get());

        // Canvas 2D relative `currentcolor` parses to `CanvasColor::Dynamic`.
        let canvas = crate::canvas::parse_canvas_color(
            "rgb(from currentcolor g r b)",
            &gfx::SystemColors::DEFAULT,
        );
        match canvas {
            Some(crate::canvas::CanvasColor::Dynamic(sc)) => {
                let c = sc
                    .resolve_computed(&computed_style::ComputedColor::Rgba(Color::rgb(255, 0, 0)))
                    .to_css_color();
                assert_eq!(c.space, ColorSpace::Srgb);
                assert!((c.components[1] - 1.0).abs() < 1e-6);
            }
            other => panic!("expected CanvasColor::Dynamic, got {other:?}"),
        }
    }
}
