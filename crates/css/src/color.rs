//! CSS Color 4 parsing, specified-value representation, computation, and
//! CSSOM serialization (`blink::CSSColor` / `css_parsing_utils::ConsumeColor`).

use std::f64::consts::PI;

use base::numerics::{clamp_round, f32_from_f64};
use computed_style::{
    ColorSpace, CssColor, StyleColor, hsl_to_srgb, hwb_to_srgb, missing_bit, normalize_hue,
};
use cssparser::{Parser, Token, match_ignore_ascii_case};
use gfx::Color;

use crate::calc::{Calc, Kind, parse_color_calc};
use crate::values::{ComputeContext, ParseResult, SpecifiedColor, write_number, write_rgba};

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
    pub(crate) fn compute(&self, cx: &ComputeContext<'_>) -> StyleColor {
        match self {
            Self::Resolved(color) => StyleColor::from_css(*color),
            Self::Function(func) => func.compute(cx),
        }
    }

    pub(crate) fn to_css(&self, dest: &mut String) {
        match self {
            Self::Resolved(color) => write_css_color(dest, color),
            Self::Function(func) => func.to_css(dest),
        }
    }
}

impl SpecifiedColorFunction {
    fn compute(&self, cx: &ComputeContext<'_>) -> StyleColor {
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
                        clamp_round(alpha * 255.0),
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
                let s = c1.unwrap_or(0.0).clamp(0.0, 100.0);
                let l = c2.unwrap_or(0.0).clamp(0.0, 100.0);
                if missing == 0 {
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
                if missing == 0 {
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
        write_number(dest, f64::from(value));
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
    Color::rgba(chan(rgb[0]), chan(rgb[1]), chan(rgb[2]), chan(alpha))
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

/// Static evaluation context for math functions with no element-dependent units.
const NO_ELEMENT: ComputeContext<'static> = ComputeContext {
    font_size: 0.0,
    parent_font_size: 0.0,
    root_font_size: 0.0,
    em_used: None,
    viewport: None,
    system_colors: &gfx::SystemColors::DEFAULT,
    link_colors: crate::values::TextLinkColors::DEFAULT,
};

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
        input.parse_nested_block(parse_hsl)
    } else if name.eq_ignore_ascii_case("hwb") {
        input.parse_nested_block(parse_hwb)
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
    } else {
        invalid(input)
    }
}

fn finish_legacy(space: ColorSpace, channels: [ChannelValue; 4]) -> SpecifiedColor {
    let has_elem_calc = channels.iter().any(ChannelValue::needs_element);
    let has_none = channels.iter().any(ChannelValue::is_none);
    if has_elem_calc {
        return SpecifiedColor::extended(ExtendedSpecifiedColor::Function(
            SpecifiedColorFunction { space, channels },
        ));
    }
    let func = SpecifiedColorFunction { space, channels };
    match func.compute(&NO_ELEMENT) {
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
        .compute(&NO_ELEMENT)
        .resolve_css(&computed_style::ComputedColor::BLACK);
    SpecifiedColor::extended(ExtendedSpecifiedColor::Resolved(css))
}

fn parse_rgb<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, SpecifiedColor> {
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
    Ok(finish_legacy(ColorSpace::SrgbLegacy, [r, g, b, a]))
}

fn parse_hsl<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, SpecifiedColor> {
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
    Ok(finish_legacy(ColorSpace::Hsl, [h, s, l, a]))
}

fn parse_hwb<'i>(input: &mut Parser<'i, '_>) -> ParseResult<'i, SpecifiedColor> {
    let h = parse_hue(input, true)?;
    let (w, _) = parse_num_or_pct(input, 100.0, true)?;
    let (b, _) = parse_num_or_pct(input, 100.0, true)?;
    let a = parse_optional_alpha(input, false)?;
    input.expect_exhausted()?;
    Ok(finish_legacy(ColorSpace::Hwb, [h, w, b, a]))
}

fn parse_lab<'i>(input: &mut Parser<'i, '_>, space: ColorSpace) -> ParseResult<'i, SpecifiedColor> {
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
                computed_css(input, &NO_ELEMENT).as_deref(),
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
            computed_css("lch(50 calc(infinity) 0)", &NO_ELEMENT).as_deref(),
            Some("lch(50 calc(infinity) 0)")
        );
        assert_eq!(
            computed_css("lch(50 10 calc(infinity))", &NO_ELEMENT).as_deref(),
            Some("lch(50 10 0)")
        );
        assert_eq!(
            computed_css(
                "rgb(calc(infinity) calc(-infinity) calc(0 / 0))",
                &NO_ELEMENT
            )
            .as_deref(),
            Some("rgb(255, 0, 0)")
        );
        assert_eq!(
            computed_css("lab(calc(-50) calc(infinity) calc(-infinity))", &NO_ELEMENT).as_deref(),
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
            root_font_size: 16.0,
            em_used: Some(&em_used),
            viewport: None,
            system_colors: &gfx::SystemColors::DEFAULT,
            link_colors: TextLinkColors::DEFAULT,
        };
        assert_eq!(
            computed_css(expr_em, &cx_big).as_deref(),
            Some("rgba(153, 0, 0, 0.5)")
        );
        assert!(em_used.get(), "color calc must flag em_used");

        let expr_vw = "oklch(calc(0.5 + (0.2 * sign(1vw - 10px))) 0.1 120)";
        let vw_used = Cell::new(false);
        let cx_vw = ComputeContext {
            font_size: 16.0,
            parent_font_size: 16.0,
            root_font_size: 16.0,
            em_used: None,
            viewport: Some((gfx::SizeF::new(500.0, 400.0), &vw_used)),
            system_colors: &gfx::SystemColors::DEFAULT,
            link_colors: TextLinkColors::DEFAULT,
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
    }
}
