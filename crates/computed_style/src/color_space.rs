//! CSS Color 4 color spaces, `f64` conversion matrices, missing/powerless
//! component handling, premultiplied interpolation, and compact 16-byte
//! computed color types (`blink::Color` / `blink::StyleColor`).

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use base::numerics::{clamp_round, f32_from_f64};
use gfx::Color;

/// Bitmask of missing (`none`) components in [`CssColor`].
pub const MISSING_C0: u8 = 1 << 0;
pub const MISSING_C1: u8 = 1 << 1;
pub const MISSING_C2: u8 = 1 << 2;
pub const MISSING_ALPHA: u8 = 1 << 3;

#[inline]
pub const fn missing_bit(index: usize) -> u8 {
    match index {
        0 => MISSING_C0,
        1 => MISSING_C1,
        2 => MISSING_C2,
        3 => MISSING_ALPHA,
        _ => 0,
    }
}

/// Every CSS Color 4 color space (15 distinct spaces plus legacy 8-bit sRGB).
/// `xyz` in `color(xyz ...)` is parsed as [`Self::XyzD65`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ColorSpace {
    SrgbLegacy,
    Srgb,
    SrgbLinear,
    Hsl,
    Hwb,
    Lab,
    Lch,
    Oklab,
    Oklch,
    DisplayP3,
    DisplayP3Linear,
    A98Rgb,
    ProphotoRgb,
    Rec2020,
    XyzD50,
    XyzD65,
}

impl ColorSpace {
    /// Whether this is one of the RGB rectangular spaces whose components are
    /// `[r, g, b]` in `0..=1` (nominal).
    pub const fn is_rgb(self) -> bool {
        matches!(
            self,
            Self::SrgbLegacy
                | Self::Srgb
                | Self::SrgbLinear
                | Self::DisplayP3
                | Self::DisplayP3Linear
                | Self::A98Rgb
                | Self::ProphotoRgb
                | Self::Rec2020
        )
    }

    /// Index of the hue component in polar spaces (`hsl`, `hwb`, `lch`, `oklch`).
    pub const fn hue_index(self) -> Option<usize> {
        match self {
            Self::Hsl | Self::Hwb => Some(0),
            Self::Lch | Self::Oklch => Some(2),
            _ => None,
        }
    }

    /// Whether this space is polar and therefore accepts `<hue-interpolation-method> hue`.
    pub const fn is_polar(self) -> bool {
        self.hue_index().is_some()
    }

    /// Canonical CSS keyword for `<color-interpolation-method>` (`in <space>`),
    /// covering all 15 distinct CSS Color 4 spaces (`xyz` maps to `xyz-d65`).
    pub const fn interpolation_name(self) -> Option<&'static str> {
        match self {
            Self::SrgbLegacy => None,
            Self::Hsl => Some("hsl"),
            Self::Hwb => Some("hwb"),
            Self::Lab => Some("lab"),
            Self::Lch => Some("lch"),
            Self::Oklab => Some("oklab"),
            Self::Oklch => Some("oklch"),
            other => other.color_function_name(),
        }
    }

    /// Parses a CSS `<color-interpolation-method>` color-space keyword, mapping
    /// `xyz` to `XyzD65`.
    pub fn from_interpolation_name(name: &str) -> Option<Self> {
        if let Some(space) = Self::from_color_function_name(name) {
            return Some(space);
        }
        if name.eq_ignore_ascii_case("hsl") {
            Some(Self::Hsl)
        } else if name.eq_ignore_ascii_case("hwb") {
            Some(Self::Hwb)
        } else if name.eq_ignore_ascii_case("lab") {
            Some(Self::Lab)
        } else if name.eq_ignore_ascii_case("lch") {
            Some(Self::Lch)
        } else if name.eq_ignore_ascii_case("oklab") {
            Some(Self::Oklab)
        } else if name.eq_ignore_ascii_case("oklch") {
            Some(Self::Oklch)
        } else {
            None
        }
    }

    /// The CSS keyword inside `color(<space> ...)` for predefined spaces.
    pub const fn color_function_name(self) -> Option<&'static str> {
        match self {
            Self::Srgb => Some("srgb"),
            Self::SrgbLinear => Some("srgb-linear"),
            Self::DisplayP3 => Some("display-p3"),
            Self::DisplayP3Linear => Some("display-p3-linear"),
            Self::A98Rgb => Some("a98-rgb"),
            Self::ProphotoRgb => Some("prophoto-rgb"),
            Self::Rec2020 => Some("rec2020"),
            Self::XyzD50 => Some("xyz-d50"),
            Self::XyzD65 => Some("xyz-d65"),
            _ => None,
        }
    }

    /// Parses the CSS keyword of `color(<space> ...)`, mapping `xyz` to `XyzD65`.
    pub fn from_color_function_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("srgb") {
            Some(Self::Srgb)
        } else if name.eq_ignore_ascii_case("srgb-linear") {
            Some(Self::SrgbLinear)
        } else if name.eq_ignore_ascii_case("display-p3") {
            Some(Self::DisplayP3)
        } else if name.eq_ignore_ascii_case("display-p3-linear") {
            Some(Self::DisplayP3Linear)
        } else if name.eq_ignore_ascii_case("a98-rgb") {
            Some(Self::A98Rgb)
        } else if name.eq_ignore_ascii_case("prophoto-rgb") {
            Some(Self::ProphotoRgb)
        } else if name.eq_ignore_ascii_case("rec2020") {
            Some(Self::Rec2020)
        } else if name.eq_ignore_ascii_case("xyz-d50") {
            Some(Self::XyzD50)
        } else if name.eq_ignore_ascii_case("xyz-d65") || name.eq_ignore_ascii_case("xyz") {
            Some(Self::XyzD65)
        } else {
            None
        }
    }

    /// The four channel keywords (`[c0, c1, c2, "alpha"]`) exposed inside CSS
    /// Color 5 relative color syntax (`from <color>`) for this target space.
    pub const fn relative_channel_names(self) -> [&'static str; 4] {
        match self {
            Self::SrgbLegacy
            | Self::Srgb
            | Self::SrgbLinear
            | Self::DisplayP3
            | Self::DisplayP3Linear
            | Self::A98Rgb
            | Self::ProphotoRgb
            | Self::Rec2020 => ["r", "g", "b", "alpha"],
            Self::XyzD50 | Self::XyzD65 => ["x", "y", "z", "alpha"],
            Self::Hsl => ["h", "s", "l", "alpha"],
            Self::Hwb => ["h", "w", "b", "alpha"],
            Self::Lab | Self::Oklab => ["l", "a", "b", "alpha"],
            Self::Lch | Self::Oklch => ["l", "c", "h", "alpha"],
        }
    }

    /// Analogous component category (CSS Color 4 § 12.2) for missing-component
    /// carry-forward across conversions.
    const fn analogous(self, index: usize) -> Option<Analogous> {
        match (self, index) {
            (_, 3) => Some(Analogous::Alpha),
            (s, 0) if s.is_rgb() || matches!(s, Self::XyzD50 | Self::XyzD65) => {
                Some(Analogous::Red)
            }
            (s, 1) if s.is_rgb() || matches!(s, Self::XyzD50 | Self::XyzD65) => {
                Some(Analogous::Green)
            }
            (s, 2) if s.is_rgb() || matches!(s, Self::XyzD50 | Self::XyzD65) => {
                Some(Analogous::Blue)
            }
            (Self::Lab | Self::Lch | Self::Oklab | Self::Oklch, 0) | (Self::Hsl, 2) => {
                Some(Analogous::Lightness)
            }
            (Self::Hsl | Self::Lch | Self::Oklch, 1) => Some(Analogous::Colorfulness),
            (Self::Hsl | Self::Hwb, 0) | (Self::Lch | Self::Oklch, 2) => Some(Analogous::Hue),
            (Self::Lab | Self::Oklab, 1) => Some(Analogous::OpponentA),
            (Self::Lab | Self::Oklab, 2) => Some(Analogous::OpponentB),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Analogous {
    Red,
    Green,
    Blue,
    Lightness,
    Colorfulness,
    Hue,
    OpponentA,
    OpponentB,
    Alpha,
}

/// Polar hue interpolation direction (CSS Color 4 § 12.4).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum HueInterpolationMethod {
    #[default]
    Shorter,
    Longer,
    Increasing,
    Decreasing,
}

impl HueInterpolationMethod {
    /// Canonical lowercase keyword before `hue`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Shorter => "shorter",
            Self::Longer => "longer",
            Self::Increasing => "increasing",
            Self::Decreasing => "decreasing",
        }
    }
}

/// CSS Color 4 `<color-interpolation-method>`: `in <space> [<hue> hue]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ColorInterpolationMethod {
    pub space: ColorSpace,
    pub hue: HueInterpolationMethod,
}

impl ColorInterpolationMethod {
    pub const SRGB: Self = Self {
        space: ColorSpace::Srgb,
        hue: HueInterpolationMethod::Shorter,
    };

    pub const OKLAB: Self = Self {
        space: ColorSpace::Oklab,
        hue: HueInterpolationMethod::Shorter,
    };
}

/// High-precision computed CSS Color 4 color (20 bytes, `Copy`, `Eq`, `Hash`).
///
/// Missing (`none`) components always store `0.0`, `-0.0` is canonicalized to
/// `0.0`, and `NaN` is canonicalized to `0.0` so bitwise equality and hashing
/// are reflexive and safe for `MatchedPropertiesCache`. Unbounded channels may
/// store `±f32::INFINITY` (serialized as `calc(infinity)` / `calc(-infinity)`).
#[derive(Debug, Clone, Copy)]
pub struct CssColor {
    pub space: ColorSpace,
    pub missing: u8,
    pub components: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<CssColor>() == 20);

/// One of the channels of an sRGB color, or its alpha, as a byte. Its product with
/// 255 is an `f32`, as it is itself: an `f64`'s would tell that the `f32` nearest to
/// 0.9 is a little less, and be rounded down where 0.9 of 255, 229.5, is rounded up.
pub fn srgb_u8(value: f32) -> u8 {
    clamp_round(value.clamp(0.0, 1.0) * 255.0)
}

impl CssColor {
    /// Builds a normalized [`CssColor`], zeroing missing components, converting
    /// `NaN` and `-0.0` to `0.0`, and clamping alpha to `[0.0, 1.0]`.
    pub fn new(space: ColorSpace, mut components: [f32; 4], missing: u8) -> Self {
        let missing = missing & 0b1111;
        for (i, c) in components.iter_mut().enumerate() {
            if missing & missing_bit(i) != 0 || c.is_nan() {
                *c = 0.0;
            } else if *c == 0.0 {
                // Canonicalize -0.0 to +0.0 for deterministic Eq/Hash/serialization.
                *c = 0.0;
            }
        }
        if missing & MISSING_ALPHA == 0 {
            components[3] = components[3].clamp(0.0, 1.0);
        }
        Self {
            space,
            missing,
            components,
        }
    }

    /// Wraps a legacy 8-bit sRGB color.
    pub fn from_legacy_srgb(color: Color) -> Self {
        Self {
            space: ColorSpace::SrgbLegacy,
            missing: 0,
            components: [
                f32::from(color.r) / 255.0,
                f32::from(color.g) / 255.0,
                f32::from(color.b) / 255.0,
                f32::from(color.a) / 255.0,
            ],
        }
    }

    pub const fn is_missing(&self, index: usize) -> bool {
        (self.missing & missing_bit(index)) != 0
    }

    pub const fn is_legacy(&self) -> bool {
        matches!(self.space, ColorSpace::SrgbLegacy) && self.missing == 0
    }

    /// Converts to `target` color space using `f64` math with CSS Color 4 § 4.4
    /// powerless-component and § 12.2 analogous missing-component rules.
    pub fn convert(&self, target: ColorSpace) -> Self {
        if self.space == target {
            return *self;
        }
        let mut c = [
            if self.is_missing(0) {
                0.0
            } else {
                f64::from(self.components[0])
            },
            if self.is_missing(1) {
                0.0
            } else {
                f64::from(self.components[1])
            },
            if self.is_missing(2) {
                0.0
            } else {
                f64::from(self.components[2])
            },
        ];
        // Normalize achromatic polar source colors before cross-space
        // conversion (CSS Color 4 § 4.4 / § 12.1) so near-zero saturation or
        // chroma snaps cleanly to gray instead of leaking spurious hue/tint.
        match self.space {
            ColorSpace::Hsl if c[1].abs() <= HSL_ACHROMATIC_EPS => {
                c[0] = 0.0;
                c[1] = 0.0;
            }
            ColorSpace::Hwb if c[1] + c[2] >= 100.0 - HWB_ACHROMATIC_EPS => {
                let sum = c[1] + c[2];
                let gray = if sum == 0.0 {
                    0.0
                } else {
                    (c[1] / sum) * 100.0
                };
                c = [0.0, gray, 100.0 - gray];
            }
            ColorSpace::Lch if c[1].abs() <= LAB_ACHROMATIC_EPS => {
                c[1] = 0.0;
                c[2] = 0.0;
            }
            ColorSpace::Oklch if c[1].abs() <= OKLAB_ACHROMATIC_EPS => {
                c[1] = 0.0;
                c[2] = 0.0;
            }
            _ => {}
        }
        let alpha = self.components[3];

        let (mut out, mut out_missing) = match (self.space, target) {
            (ColorSpace::SrgbLegacy, ColorSpace::Srgb)
            | (ColorSpace::Srgb, ColorSpace::SrgbLegacy) => (c, 0),
            (ColorSpace::SrgbLegacy | ColorSpace::Srgb, ColorSpace::Hsl) => srgb_to_hsl(c),
            (ColorSpace::Hsl, ColorSpace::SrgbLegacy | ColorSpace::Srgb) => (hsl_to_srgb(c), 0),
            (ColorSpace::SrgbLegacy | ColorSpace::Srgb, ColorSpace::Hwb) => srgb_to_hwb(c),
            (ColorSpace::Hwb, ColorSpace::SrgbLegacy | ColorSpace::Srgb) => (hwb_to_srgb(c), 0),
            (ColorSpace::Hsl, ColorSpace::Hwb) => srgb_to_hwb(hsl_to_srgb(c)),
            (ColorSpace::Hwb, ColorSpace::Hsl) => srgb_to_hsl(hwb_to_srgb(c)),
            (ColorSpace::Lab, ColorSpace::Lch) => rect_to_polar(c, LAB_ACHROMATIC_EPS),
            (ColorSpace::Lch, ColorSpace::Lab) => (polar_to_rect(c), 0),
            (ColorSpace::Oklab, ColorSpace::Oklch) => rect_to_polar(c, OKLAB_ACHROMATIC_EPS),
            (ColorSpace::Oklch, ColorSpace::Oklab) => (polar_to_rect(c), 0),
            (ColorSpace::SrgbLegacy | ColorSpace::Srgb, ColorSpace::SrgbLinear) => {
                ([srgb_to_lin(c[0]), srgb_to_lin(c[1]), srgb_to_lin(c[2])], 0)
            }
            (ColorSpace::SrgbLinear, ColorSpace::SrgbLegacy | ColorSpace::Srgb) => {
                ([lin_to_srgb(c[0]), lin_to_srgb(c[1]), lin_to_srgb(c[2])], 0)
            }
            (ColorSpace::DisplayP3, ColorSpace::DisplayP3Linear) => {
                ([srgb_to_lin(c[0]), srgb_to_lin(c[1]), srgb_to_lin(c[2])], 0)
            }
            (ColorSpace::DisplayP3Linear, ColorSpace::DisplayP3) => {
                ([lin_to_srgb(c[0]), lin_to_srgb(c[1]), lin_to_srgb(c[2])], 0)
            }
            (from, to) if is_d50_space(from) && is_d50_space(to) => {
                from_xyz_d50(to_xyz_d50(from, c), to)
            }
            (from, to) if is_d50_space(from) => {
                let d65 = mul_mat(&D50_TO_D65, to_xyz_d50(from, c));
                from_xyz_d65(d65, to)
            }
            (from, to) if is_d50_space(to) => {
                let d50 = mul_mat(&D65_TO_D50, to_xyz_d65(from, c));
                from_xyz_d50(d50, to)
            }
            (from, to) => from_xyz_d65(to_xyz_d65(from, c), to),
        };

        // Carry forward analogous missing components (CSS Color 4 § 12.2).
        for (dst, slot) in out.iter_mut().enumerate() {
            if let Some(cat) = target.analogous(dst) {
                for src in 0..3 {
                    if self.is_missing(src) && self.space.analogous(src) == Some(cat) {
                        out_missing |= missing_bit(dst);
                        *slot = 0.0;
                    }
                }
            }
        }
        // Carry forward joint analogous sets only when every component in the
        // source set is missing (CSS Color 4 § 12.2):
        //   - all 3 color components -> all 3 color components
        //   - chromaticity: (a, b) in lab/oklab <-> (C, H) in lch/oklch <-> (H, S) in hsl
        //   - lightness + colorfulness: (L, C) in lch/oklch <-> (S, L) in hsl <-> (W, B) in hwb
        const MISSING_COLOR: u8 = MISSING_C0 | MISSING_C1 | MISSING_C2;
        if (self.missing & MISSING_COLOR) == MISSING_COLOR {
            out_missing |= MISSING_COLOR;
            out = [0.0; 3];
        } else {
            let apply_joint = |src_mask: u8, dst_mask: u8, out: &mut [f64; 3], miss: &mut u8| {
                if src_mask != 0 && dst_mask != 0 && (self.missing & src_mask) == src_mask {
                    *miss |= dst_mask;
                    for (i, slot) in out.iter_mut().enumerate() {
                        if (dst_mask & missing_bit(i)) != 0 {
                            *slot = 0.0;
                        }
                    }
                }
            };
            apply_joint(
                chromaticity_mask(self.space),
                chromaticity_mask(target),
                &mut out,
                &mut out_missing,
            );
            apply_joint(
                lightness_chroma_mask(self.space),
                lightness_chroma_mask(target),
                &mut out,
                &mut out_missing,
            );
        }
        if self.is_missing(3) {
            out_missing |= MISSING_ALPHA;
        }

        Self::new(
            target,
            [
                f32_from_f64(out[0]),
                f32_from_f64(out[1]),
                f32_from_f64(out[2]),
                alpha,
            ],
            out_missing,
        )
    }

    /// Converts to clipped 8-bit sRGB for rasterization / canvas bitmaps.
    /// Intermediate and computed values remain unclamped; only final sRGB output
    /// clips channels directly to `[0.0, 1.0]` (matching Blink/Skia and Gecko).
    pub fn to_srgb_u8(&self) -> Color {
        let srgb = match self.space {
            ColorSpace::SrgbLegacy | ColorSpace::Srgb => *self,
            _ => self.convert(ColorSpace::Srgb),
        };
        let chan = |i: usize| -> u8 {
            if srgb.is_missing(i) {
                return 0;
            }
            srgb_u8(srgb.components[i])
        };
        Color::rgba(chan(0), chan(1), chan(2), chan(3))
    }

    /// Premultiplied CSS Color 4 § 12 interpolation between `self` and `other`
    /// at `progress` (which may lie outside `[0, 1]` for easing overshoot).
    pub fn interpolate(
        &self,
        other: &Self,
        progress: f64,
        space: ColorSpace,
        hue_method: HueInterpolationMethod,
    ) -> Self {
        let a = self.convert(space);
        let b = other.convert(space);

        let mut out_missing = 0u8;
        let mut ca = [0.0f64; 4];
        let mut cb = [0.0f64; 4];
        for i in 0..4 {
            match (a.is_missing(i), b.is_missing(i)) {
                (true, true) => {
                    out_missing |= missing_bit(i);
                }
                (true, false) => {
                    let v = f64::from(b.components[i]);
                    ca[i] = v;
                    cb[i] = v;
                }
                (false, true) => {
                    let v = f64::from(a.components[i]);
                    ca[i] = v;
                    cb[i] = v;
                }
                (false, false) => {
                    ca[i] = f64::from(a.components[i]);
                    cb[i] = f64::from(b.components[i]);
                }
            }
        }

        let w1 = 1.0 - progress;
        let w2 = progress;
        let alpha_unclamped = if out_missing & MISSING_ALPHA != 0 {
            1.0
        } else {
            w1 * ca[3] + w2 * cb[3]
        };
        let hue_idx = space.hue_index();
        let mut out = [0.0f64; 4];

        for i in 0..3 {
            if out_missing & missing_bit(i) != 0 {
                continue;
            }
            if hue_idx == Some(i) {
                out[i] = interpolate_hue(ca[i], cb[i], progress, hue_method);
            } else if out_missing & MISSING_ALPHA != 0 {
                out[i] = w1 * ca[i] + w2 * cb[i];
            } else {
                let premul = w1 * (ca[i] * ca[3]) + w2 * (cb[i] * cb[3]);
                // CSS Color 4 § 12.3: if the interpolated alpha is 0, skip
                // un-premultiplication and keep the premultiplied value (`0`
                // whenever both inputs have alpha 0).
                out[i] = if alpha_unclamped == 0.0 {
                    premul
                } else {
                    premul / alpha_unclamped
                };
            }
        }

        clamp_bounded_channels(space, &mut out, out_missing);

        out[3] = if out_missing & MISSING_ALPHA != 0 {
            0.0
        } else {
            alpha_unclamped.clamp(0.0, 1.0)
        };

        Self::new(
            space,
            [
                f32_from_f64(out[0]),
                f32_from_f64(out[1]),
                f32_from_f64(out[2]),
                f32_from_f64(out[3]),
            ],
            out_missing,
        )
    }

    /// Evaluates CSS Color 5 `color-mix()` for 1, 2, or N `(color, weight)` pairs
    /// whose weights are already evaluated percentages in `0.0..=100.0` (with
    /// omitted percentages already filled).
    pub fn mix(
        space: ColorSpace,
        hue_method: HueInterpolationMethod,
        items: &[(CssColor, f64)],
    ) -> Self {
        let space = if space == ColorSpace::SrgbLegacy {
            ColorSpace::Srgb
        } else {
            space
        };
        let Some((first_color, first_weight)) = items.first() else {
            return Self::new(space, [0.0; 4], 0);
        };
        let mut acc = first_color.convert(space);
        if items.len() == 1 {
            let mut vals = [
                f64::from(acc.components[0]),
                f64::from(acc.components[1]),
                f64::from(acc.components[2]),
                f64::from(acc.components[3]),
            ];
            clamp_bounded_channels(space, &mut vals, acc.missing);
            acc = Self::new(
                acc.space,
                [
                    f32_from_f64(vals[0]),
                    f32_from_f64(vals[1]),
                    f32_from_f64(vals[2]),
                    acc.components[3],
                ],
                acc.missing,
            );
        }
        let mut acc_weight = first_weight.clamp(0.0, 100.0);
        for &(color, raw_weight) in &items[1..] {
            let weight = raw_weight.clamp(0.0, 100.0);
            let next_sum = acc_weight + weight;
            // When cumulative weight is 0%, fold equally (CSS Color 5).
            let t = if next_sum == 0.0 {
                0.5
            } else {
                weight / next_sum
            };
            acc = acc.interpolate(&color, t, space, hue_method);
            acc_weight = next_sum;
        }
        if acc_weight < 100.0 && !acc.is_missing(3) {
            let alpha = (f64::from(acc.components[3]) * (acc_weight / 100.0)).clamp(0.0, 1.0);
            acc = Self::new(
                acc.space,
                [
                    acc.components[0],
                    acc.components[1],
                    acc.components[2],
                    f32_from_f64(alpha),
                ],
                acc.missing,
            );
        }
        // `hsl` and `hwb` mixes serialize as `color(srgb ...)` unless any
        // component (including alpha) remains missing.
        if matches!(acc.space, ColorSpace::Hsl | ColorSpace::Hwb) && acc.missing == 0 {
            acc.convert(ColorSpace::Srgb)
        } else {
            acc
        }
    }

    /// Bitmask of powerless color components for CSS Color 4 § 4.4.1 / § 12
    /// color equivalence comparison (inclusive `<=` epsilon thresholds).
    fn powerless_mask(&self) -> u8 {
        match self.space {
            ColorSpace::Lch if !self.is_missing(1) && self.components[1] <= 0.0015_f32 => {
                MISSING_C2
            }
            ColorSpace::Oklch if !self.is_missing(1) && self.components[1] <= 0.000004_f32 => {
                MISSING_C2
            }
            ColorSpace::Hsl => {
                let mut mask = 0u8;
                if !self.is_missing(1) && self.components[1] <= 0.0_f32 {
                    mask |= MISSING_C0;
                }
                if !self.is_missing(2)
                    && (self.components[2] <= 0.0_f32 || self.components[2] >= 100.0_f32)
                {
                    mask |= MISSING_C0 | MISSING_C1;
                }
                mask
            }
            ColorSpace::Hwb
                if !self.is_missing(1)
                    && !self.is_missing(2)
                    && self.components[1] + self.components[2] >= 100.0_f32 =>
            {
                MISSING_C0
            }
            _ => 0,
        }
    }

    /// CSS Color 4 § 12 color equivalence (`Comparing Color Values`) used by
    /// `@container style(...)` for registered `<color>` custom properties.
    pub fn css_color_equal(&self, other: &Self) -> bool {
        const COMPONENT_EPS: f64 = 1e-5;
        const HUE_EPS: f64 = 1e-3;

        let same_space = self.space == other.space
            || (matches!(self.space, ColorSpace::SrgbLegacy | ColorSpace::Srgb)
                && matches!(other.space, ColorSpace::SrgbLegacy | ColorSpace::Srgb));

        if same_space {
            let a_miss = self.missing | self.powerless_mask();
            let b_miss = other.missing | other.powerless_mask();
            if a_miss != b_miss {
                return false;
            }
            let hue_idx = self.space.hue_index();
            for i in 0..4 {
                if a_miss & missing_bit(i) != 0 {
                    continue;
                }
                let a = f64::from(self.components[i]);
                let b = f64::from(other.components[i]);
                if hue_idx == Some(i) {
                    let diff = (normalize_hue(a) - normalize_hue(b)).abs();
                    let dist = diff.min(360.0 - diff);
                    if dist > HUE_EPS || dist.is_nan() {
                        return false;
                    }
                } else if a != b {
                    let delta = (a - b).abs();
                    if delta > COMPONENT_EPS || delta.is_nan() {
                        return false;
                    }
                }
            }
            return true;
        }

        // Cross-space comparison: an explicit `none` component never matches a
        // color in a different color space (CSS Color 4 § 12).
        if self.missing != 0 || other.missing != 0 {
            return false;
        }

        // Convert both concrete colors to Oklab and compare per-component.
        let a = self.convert(ColorSpace::Oklab);
        let b = other.convert(ColorSpace::Oklab);
        if a.missing != b.missing {
            return false;
        }
        for i in 0..4 {
            if a.is_missing(i) {
                continue;
            }
            let ca = f64::from(a.components[i]);
            let cb = f64::from(b.components[i]);
            if ca != cb {
                let delta = (ca - cb).abs();
                if delta > COMPONENT_EPS || delta.is_nan() {
                    return false;
                }
            }
        }
        true
    }
}

impl PartialEq for CssColor {
    fn eq(&self, other: &Self) -> bool {
        self.space == other.space
            && self.missing == other.missing
            && self.components[0].to_bits() == other.components[0].to_bits()
            && self.components[1].to_bits() == other.components[1].to_bits()
            && self.components[2].to_bits() == other.components[2].to_bits()
            && self.components[3].to_bits() == other.components[3].to_bits()
    }
}

impl Eq for CssColor {}

impl Hash for CssColor {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.space.hash(state);
        self.missing.hash(state);
        for c in self.components {
            c.to_bits().hash(state);
        }
    }
}

/// Non-legacy or missing-component resolved color with cached clipped sRGB
/// for O(1) reads during painting and layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExtendedCssColor {
    pub color: CssColor,
    pub srgb: Color,
}

impl ExtendedCssColor {
    pub fn new(color: CssColor) -> Self {
        let srgb = color.to_srgb_u8();
        Self { color, srgb }
    }
}

/// The resolved computed value of the `color` property (`blink::Color`).
///
/// Legacy sRGB colors stay inline (zero allocation); non-legacy color spaces
/// and colors containing `none` live behind an `Arc<ExtendedCssColor>` so
/// `ComputedColor` is always 16 bytes.
#[derive(Debug, Clone)]
pub enum ComputedColor {
    Rgba(Color),
    Extended(Arc<ExtendedCssColor>),
}

const _: () = assert!(std::mem::size_of::<ComputedColor>() == 16);

impl ComputedColor {
    pub const BLACK: Self = Self::Rgba(Color::BLACK);
    pub const WHITE: Self = Self::Rgba(Color::WHITE);
    pub const TRANSPARENT: Self = Self::Rgba(Color::TRANSPARENT);

    /// Wraps `color`, collapsing `SrgbLegacy` with no missing components into
    /// the zero-allocation inline variant.
    pub fn from_css(color: CssColor) -> Self {
        if color.is_legacy() {
            Self::Rgba(color.to_srgb_u8())
        } else {
            Self::Extended(Arc::new(ExtendedCssColor::new(color)))
        }
    }

    /// Clipped 8-bit sRGB value for painting (O(1), never reconverts).
    pub fn to_srgb(&self) -> Color {
        match self {
            Self::Rgba(c) => *c,
            Self::Extended(ext) => ext.srgb,
        }
    }

    pub fn to_css_color(&self) -> CssColor {
        match self {
            Self::Rgba(c) => CssColor::from_legacy_srgb(*c),
            Self::Extended(ext) => ext.color,
        }
    }

    pub const fn is_legacy(&self) -> bool {
        matches!(self, Self::Rgba(_))
    }
}

impl From<Color> for ComputedColor {
    fn from(color: Color) -> Self {
        Self::Rgba(color)
    }
}

impl PartialEq for ComputedColor {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Rgba(a), Self::Rgba(b)) => a == b,
            (Self::Extended(a), Self::Extended(b)) => Arc::ptr_eq(a, b) || a.color == b.color,
            _ => false,
        }
    }
}

impl Eq for ComputedColor {}

/// Exact legacy sRGB equality: an `Extended` color never equals a legacy
/// `gfx::Color` even if clipping maps it to the same 8-bit triple.
impl PartialEq<Color> for ComputedColor {
    fn eq(&self, other: &Color) -> bool {
        matches!(self, Self::Rgba(c) if c == other)
    }
}

impl PartialEq<ComputedColor> for Color {
    fn eq(&self, other: &ComputedColor) -> bool {
        other == self
    }
}

impl Hash for ComputedColor {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Self::Rgba(c) => [c.r, c.g, c.b, c.a].hash(state),
            Self::Extended(ext) => ext.color.hash(state),
        }
    }
}

/// One item inside an unresolved computed [`ColorMix`] (`currentcolor` inside).
#[derive(Debug, Clone)]
pub struct ColorMixItem {
    pub color: StyleColor,
    /// Evaluated percentage weight in `0.0..=100.0`, canonicalized (`NaN`/`-0.0` → `+0.0`).
    pub weight: f32,
}

impl ColorMixItem {
    pub fn new(color: StyleColor, weight: f32) -> Self {
        let clamped = if weight.is_nan() {
            0.0
        } else {
            weight.clamp(0.0, 100.0)
        };
        let weight = if clamped == 0.0 { 0.0 } else { clamped };
        Self { color, weight }
    }
}

impl PartialEq for ColorMixItem {
    fn eq(&self, other: &Self) -> bool {
        self.weight.to_bits() == other.weight.to_bits() && self.color == other.color
    }
}

impl Eq for ColorMixItem {}

impl Hash for ColorMixItem {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.weight.to_bits().hash(state);
        self.color.hash(state);
    }
}

/// Unresolved computed `color-mix()` retained when any descendant references
/// `currentcolor`, so `inherit` keeps the dependency on the child's own `color`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ColorMix {
    pub space: ColorSpace,
    pub hue: HueInterpolationMethod,
    pub items: Box<[ColorMixItem]>,
}

impl ColorMix {
    /// Evaluates this mix recursively against `current`.
    pub fn resolve_css(&self, current: &ComputedColor) -> CssColor {
        let resolved: Vec<(CssColor, f64)> = self
            .items
            .iter()
            .map(|item| (item.color.resolve_css(current), f64::from(item.weight)))
            .collect();
        CssColor::mix(self.space, self.hue, &resolved)
    }

    pub fn uses_current_color(&self) -> bool {
        self.items
            .iter()
            .any(|item| item.color.uses_current_color())
    }
}

/// Fills omitted `color-mix()` percentages according to CSS Color 5 § 3.2:
/// - if all are omitted, distributes `100 / n` to each;
/// - otherwise clamps specified percentages to `[0, 100]` and divides
///   `(100 - sum).max(0)` evenly among the omitted entries.
pub fn fill_mix_weights(raw: &[Option<f64>]) -> Vec<f64> {
    if raw.is_empty() {
        return Vec::new();
    }
    let mut sum = 0.0f64;
    let mut omitted = 0usize;
    for &entry in raw {
        match entry {
            Some(v) => {
                let c = if v.is_nan() { 0.0 } else { v.clamp(0.0, 100.0) };
                sum += c;
            }
            None => omitted = omitted.saturating_add(1),
        }
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "color-mix argument counts are small and exact in f64"
    )]
    let fill = if omitted == raw.len() {
        100.0 / raw.len() as f64
    } else if omitted > 0 {
        (100.0 - sum).max(0.0) / omitted as f64
    } else {
        0.0
    };
    raw.iter()
        .map(|&entry| match entry {
            Some(v) if v.is_nan() => 0.0,
            Some(v) => v.clamp(0.0, 100.0),
            None => fill,
        })
        .collect()
}

/// Rounding mode for [`RelativeMathFn::Round`] (CSS Values 4).
pub type RelativeRounding = crate::calc::CalcRounding;

/// Scalar CSS Values 4 math function retained inside an unresolved
/// [`RelativeColor`] when `origin` references `currentcolor`.
pub type RelativeMathFn = crate::calc::CalcMathFn;

#[inline]
fn canonical_f64_bits(v: f64) -> u64 {
    if v.is_nan() {
        f64::NAN.to_bits()
    } else if v == 0.0 {
        0.0_f64.to_bits()
    } else {
        v.to_bits()
    }
}

/// Element-independent scalar math tree for a CSS Color 5 relative color
/// channel (`em`/`vw` units are already folded to `Const` during cascade).
#[derive(Debug, Clone)]
pub enum RelativeChannelExpr {
    Const(f64),
    /// Origin channel value (`0..=2` target channels, `3` alpha); missing
    /// components evaluate to `0.0` inside math expressions.
    Channel(u8),
    Sum(Box<[Self]>),
    Product(f64, Box<Self>),
    Multiply(Box<[Self]>),
    Divide(Box<[Self; 2]>),
    Negate(Box<Self>),
    Min(Box<[Self]>),
    Max(Box<[Self]>),
    Clamp(Box<[Self; 3]>),
    Call {
        func: RelativeMathFn,
        angle_arg: bool,
        args: Box<[Self]>,
    },
}

impl RelativeChannelExpr {
    pub fn eval(&self, channels: [f64; 4]) -> f64 {
        use crate::calc::{nan_max_f64 as nan_max, nan_min_f64 as nan_min};
        match self {
            Self::Const(v) => *v,
            Self::Channel(idx) => channels.get(usize::from(*idx)).copied().unwrap_or(0.0),
            Self::Sum(terms) => terms.iter().map(|t| t.eval(channels)).sum(),
            Self::Product(k, inner) => k * inner.eval(channels),
            Self::Multiply(factors) => factors.iter().map(|f| f.eval(channels)).product(),
            Self::Divide(pair) => pair[0].eval(channels) / pair[1].eval(channels),
            Self::Negate(inner) => -inner.eval(channels),
            Self::Min(items) => items
                .iter()
                .map(|i| i.eval(channels))
                .reduce(nan_min)
                .unwrap_or(f64::NAN),
            Self::Max(items) => items
                .iter()
                .map(|i| i.eval(channels))
                .reduce(nan_max)
                .unwrap_or(f64::NAN),
            Self::Clamp(triple) => {
                let lo = triple[0].eval(channels);
                let val = triple[1].eval(channels);
                let hi = triple[2].eval(channels);
                nan_max(lo, nan_min(val, hi))
            }
            Self::Call {
                func,
                angle_arg,
                args,
            } => {
                let vals: Vec<f64> = args.iter().map(|a| a.eval(channels)).collect();
                func.apply(*angle_arg, &vals)
            }
        }
    }
}

impl PartialEq for RelativeChannelExpr {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Const(a), Self::Const(b)) => canonical_f64_bits(*a) == canonical_f64_bits(*b),
            (Self::Channel(a), Self::Channel(b)) => a == b,
            (Self::Sum(a), Self::Sum(b))
            | (Self::Multiply(a), Self::Multiply(b))
            | (Self::Min(a), Self::Min(b))
            | (Self::Max(a), Self::Max(b)) => a == b,
            (Self::Product(ka, a), Self::Product(kb, b)) => {
                canonical_f64_bits(*ka) == canonical_f64_bits(*kb) && a == b
            }
            (Self::Divide(a), Self::Divide(b)) => a == b,
            (Self::Negate(a), Self::Negate(b)) => a == b,
            (Self::Clamp(a), Self::Clamp(b)) => a == b,
            (
                Self::Call {
                    func: fa,
                    angle_arg: aa,
                    args: xa,
                },
                Self::Call {
                    func: fb,
                    angle_arg: ab,
                    args: xb,
                },
            ) => fa == fb && aa == ab && xa == xb,
            _ => false,
        }
    }
}

impl Eq for RelativeChannelExpr {}

impl Hash for RelativeChannelExpr {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Self::Const(v) => canonical_f64_bits(*v).hash(state),
            Self::Channel(idx) => idx.hash(state),
            Self::Sum(items) | Self::Multiply(items) | Self::Min(items) | Self::Max(items) => {
                items.hash(state);
            }
            Self::Product(k, inner) => {
                canonical_f64_bits(*k).hash(state);
                inner.hash(state);
            }
            Self::Divide(pair) => pair.hash(state),
            Self::Negate(inner) => inner.hash(state),
            Self::Clamp(triple) => triple.hash(state),
            Self::Call {
                func,
                angle_arg,
                args,
            } => {
                func.hash(state);
                angle_arg.hash(state);
                args.hash(state);
            }
        }
    }
}

/// One resolved channel slot of a CSS Color 5 relative color.
#[derive(Debug, Clone)]
pub enum RelativeChannel {
    /// Explicit `none` keyword.
    None,
    /// Bare origin channel keyword (`0..=2` or `3` for `alpha`): forwards
    /// `none` missingness when the referenced origin component is missing.
    Origin(u8),
    /// Constant numeric value in the target channel's native scale.
    Const(f64),
    /// Math expression involving at least one origin channel keyword (missing
    /// components read as `0.0` and the result is never missing).
    Expr(RelativeChannelExpr),
}

impl PartialEq for RelativeChannel {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::None, Self::None) => true,
            (Self::Origin(a), Self::Origin(b)) => a == b,
            (Self::Const(a), Self::Const(b)) => canonical_f64_bits(*a) == canonical_f64_bits(*b),
            (Self::Expr(a), Self::Expr(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for RelativeChannel {}

impl Hash for RelativeChannel {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Self::None => {}
            Self::Origin(idx) => idx.hash(state),
            Self::Const(v) => canonical_f64_bits(*v).hash(state),
            Self::Expr(expr) => expr.hash(state),
        }
    }
}

/// Unresolved computed CSS Color 5 relative color retained when `origin`
/// references `currentcolor`, so `inherit` tracks the child's own `color`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RelativeColor {
    /// Target color function space (`ColorSpace::SrgbLegacy` marks `rgb()`/`rgba()`).
    pub space: ColorSpace,
    pub origin: StyleColor,
    /// `[c0, c1, c2, alpha]` (omitted `/ <alpha>` lowers to `Origin(3)`).
    pub channels: [RelativeChannel; 4],
}

impl RelativeColor {
    /// Evaluates a relative color expression against a resolved `origin` color
    /// per CSS Color 5 § 3 (always returning a modern, unclamped [`CssColor`]).
    pub fn resolve_from_origin(
        space: ColorSpace,
        origin: &CssColor,
        channels: &[RelativeChannel; 4],
    ) -> CssColor {
        let convert_target = if space == ColorSpace::SrgbLegacy {
            ColorSpace::Srgb
        } else {
            space
        };
        let converted = origin.convert(convert_target);
        let scale = if space == ColorSpace::SrgbLegacy {
            255.0
        } else {
            1.0
        };
        let mut origin_vals = [0.0f64; 4];
        for (i, slot) in origin_vals.iter_mut().enumerate() {
            if !converted.is_missing(i) {
                let v = f64::from(converted.components[i]);
                *slot = if i < 3 { v * scale } else { v };
            }
        }

        let mut out_missing = 0u8;
        let mut out = [0.0f64; 4];
        for i in 0..4 {
            match &channels[i] {
                RelativeChannel::None => out_missing |= missing_bit(i),
                RelativeChannel::Origin(src) => {
                    let s = usize::from(*src);
                    if converted.is_missing(s) {
                        out_missing |= missing_bit(i);
                    } else {
                        out[i] = origin_vals[s];
                    }
                }
                RelativeChannel::Const(v) => out[i] = *v,
                RelativeChannel::Expr(expr) => out[i] = expr.eval(origin_vals),
            }
        }

        let alpha = if out_missing & MISSING_ALPHA != 0 || out[3].is_nan() {
            0.0
        } else {
            out[3].clamp(0.0, 1.0)
        };

        match space {
            ColorSpace::SrgbLegacy => CssColor::new(
                ColorSpace::Srgb,
                [
                    f32_from_f64(out[0] / 255.0),
                    f32_from_f64(out[1] / 255.0),
                    f32_from_f64(out[2] / 255.0),
                    f32_from_f64(alpha),
                ],
                out_missing,
            ),
            ColorSpace::Hsl => {
                // Relative `hsl()` leaves `s` and `l` unclamped (CSS Color 5).
                let c = CssColor::new(
                    ColorSpace::Hsl,
                    [
                        f32_from_f64(normalize_hue(out[0])),
                        f32_from_f64(out[1]),
                        f32_from_f64(out[2]),
                        f32_from_f64(alpha),
                    ],
                    out_missing,
                );
                if c.missing == 0 {
                    c.convert(ColorSpace::Srgb)
                } else {
                    c
                }
            }
            ColorSpace::Hwb => {
                // Relative `hwb()` leaves `w` and `b` unclamped (CSS Color 5).
                let c = CssColor::new(
                    ColorSpace::Hwb,
                    [
                        f32_from_f64(normalize_hue(out[0])),
                        f32_from_f64(out[1]),
                        f32_from_f64(out[2]),
                        f32_from_f64(alpha),
                    ],
                    out_missing,
                );
                if c.missing == 0 {
                    c.convert(ColorSpace::Srgb)
                } else {
                    c
                }
            }
            ColorSpace::Lab => CssColor::new(
                ColorSpace::Lab,
                [
                    f32_from_f64(out[0].clamp(0.0, 100.0)),
                    f32_from_f64(out[1]),
                    f32_from_f64(out[2]),
                    f32_from_f64(alpha),
                ],
                out_missing,
            ),
            ColorSpace::Lch => CssColor::new(
                ColorSpace::Lch,
                [
                    f32_from_f64(out[0].clamp(0.0, 100.0)),
                    f32_from_f64(out[1].max(0.0)),
                    f32_from_f64(normalize_hue(out[2])),
                    f32_from_f64(alpha),
                ],
                out_missing,
            ),
            ColorSpace::Oklab => CssColor::new(
                ColorSpace::Oklab,
                [
                    f32_from_f64(out[0].clamp(0.0, 1.0)),
                    f32_from_f64(out[1]),
                    f32_from_f64(out[2]),
                    f32_from_f64(alpha),
                ],
                out_missing,
            ),
            ColorSpace::Oklch => CssColor::new(
                ColorSpace::Oklch,
                [
                    f32_from_f64(out[0].clamp(0.0, 1.0)),
                    f32_from_f64(out[1].max(0.0)),
                    f32_from_f64(normalize_hue(out[2])),
                    f32_from_f64(alpha),
                ],
                out_missing,
            ),
            other => CssColor::new(
                other,
                [
                    f32_from_f64(out[0]),
                    f32_from_f64(out[1]),
                    f32_from_f64(out[2]),
                    f32_from_f64(alpha),
                ],
                out_missing,
            ),
        }
    }

    pub fn resolve_css(&self, current: &ComputedColor) -> CssColor {
        let origin = self.origin.resolve_css(current);
        Self::resolve_from_origin(self.space, &origin, &self.channels)
    }

    pub fn uses_current_color(&self) -> bool {
        self.origin.uses_current_color()
    }
}

/// Heap-allocated payload for [`StyleColor::Extended`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ExtendedColor {
    Css(ExtendedCssColor),
    ColorMix(ColorMix),
    RelativeColor(Box<RelativeColor>),
}

impl ExtendedColor {
    pub fn resolve_srgb(&self, current: &ComputedColor) -> Color {
        match self {
            Self::Css(ext) => ext.srgb,
            Self::ColorMix(mix) => mix.resolve_css(current).to_srgb_u8(),
            Self::RelativeColor(rel) => rel.resolve_css(current).to_srgb_u8(),
        }
    }

    pub fn resolve_css(&self, current: &ComputedColor) -> CssColor {
        match self {
            Self::Css(ext) => ext.color,
            Self::ColorMix(mix) => mix.resolve_css(current),
            Self::RelativeColor(rel) => rel.resolve_css(current),
        }
    }

    pub fn uses_current_color(&self) -> bool {
        match self {
            Self::Css(_) => false,
            Self::ColorMix(mix) => mix.uses_current_color(),
            Self::RelativeColor(rel) => rel.uses_current_color(),
        }
    }
}

/// A `<color>` property's computed value (`blink::StyleColor`), 16 bytes.
///
/// Legacy sRGB and `currentcolor` are inline with zero allocation.
#[derive(Debug, Clone)]
pub enum StyleColor {
    CurrentColor,
    Rgba(Color),
    Extended(Arc<ExtendedColor>),
}

const _: () = assert!(std::mem::size_of::<StyleColor>() == 16);

impl StyleColor {
    /// Wraps `color`, collapsing `SrgbLegacy` with no missing components into
    /// the zero-allocation inline variant.
    pub fn from_css(color: CssColor) -> Self {
        if color.is_legacy() {
            Self::Rgba(color.to_srgb_u8())
        } else {
            Self::Extended(Arc::new(ExtendedColor::Css(ExtendedCssColor::new(color))))
        }
    }

    pub fn from_computed(color: &ComputedColor) -> Self {
        match color {
            ComputedColor::Rgba(c) => Self::Rgba(*c),
            ComputedColor::Extended(ext) => Self::Extended(Arc::new(ExtendedColor::Css(**ext))),
        }
    }

    /// Resolves `currentcolor` against `current` and returns clipped 8-bit sRGB.
    pub fn resolve_srgb(&self, current: &ComputedColor) -> Color {
        match self {
            Self::CurrentColor => current.to_srgb(),
            Self::Rgba(c) => *c,
            Self::Extended(ext) => ext.resolve_srgb(current),
        }
    }

    /// Resolves `currentcolor` against `current` and returns the full
    /// high-precision [`CssColor`].
    pub fn resolve_css(&self, current: &ComputedColor) -> CssColor {
        match self {
            Self::CurrentColor => current.to_css_color(),
            Self::Rgba(c) => CssColor::from_legacy_srgb(*c),
            Self::Extended(ext) => ext.resolve_css(current),
        }
    }

    /// Whether this color resolves to an opaque or transparent legacy sRGB
    /// value without using an extended color space.
    pub fn as_legacy_rgba(&self) -> Option<Color> {
        match self {
            Self::Rgba(c) => Some(*c),
            _ => None,
        }
    }

    /// Whether resolving this color requires the element's `color` property.
    pub fn uses_current_color(&self) -> bool {
        match self {
            Self::CurrentColor => true,
            Self::Rgba(_) => false,
            Self::Extended(ext) => ext.uses_current_color(),
        }
    }

    /// Resolves `currentcolor` against `current`, preserving legacy inline
    /// representation when applicable.
    pub fn resolve_computed(&self, current: &ComputedColor) -> ComputedColor {
        match self {
            Self::CurrentColor => current.clone(),
            Self::Rgba(c) => ComputedColor::Rgba(*c),
            Self::Extended(ext) => ComputedColor::from_css(ext.resolve_css(current)),
        }
    }

    /// CSS Color 4 § 12 color equivalence for `@container style(...)` queries.
    pub fn style_query_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::CurrentColor, Self::CurrentColor) => true,
            (Self::Rgba(a), Self::Rgba(b)) => a == b,
            (Self::Rgba(a), Self::Extended(ext)) => match ext.as_ref() {
                ExtendedColor::Css(b) => CssColor::from_legacy_srgb(*a).css_color_equal(&b.color),
                _ => false,
            },
            (Self::Extended(ext), Self::Rgba(b)) => match ext.as_ref() {
                ExtendedColor::Css(a) => a.color.css_color_equal(&CssColor::from_legacy_srgb(*b)),
                _ => false,
            },
            (Self::Extended(a), Self::Extended(b)) => {
                if Arc::ptr_eq(a, b) {
                    return true;
                }
                match (a.as_ref(), b.as_ref()) {
                    (ExtendedColor::Css(ca), ExtendedColor::Css(cb)) => {
                        ca.color.css_color_equal(&cb.color)
                    }
                    _ => a == b,
                }
            }
            _ => false,
        }
    }
}

impl PartialEq for StyleColor {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::CurrentColor, Self::CurrentColor) => true,
            (Self::Rgba(a), Self::Rgba(b)) => a == b,
            (Self::Extended(a), Self::Extended(b)) => Arc::ptr_eq(a, b) || a == b,
            _ => false,
        }
    }
}

impl Eq for StyleColor {}

impl Hash for StyleColor {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Self::CurrentColor => {}
            Self::Rgba(c) => [c.r, c.g, c.b, c.a].hash(state),
            Self::Extended(ext) => ext.hash(state),
        }
    }
}

// ---------------------------------------------------------------------------
// CSS Color 4 § 17 conversion matrices and math (`f64` precision)
// ---------------------------------------------------------------------------

const D50: [f64; 3] = [0.9642956764295676, 1.0, 0.8251046025104602];
const LAB_KAPPA: f64 = 24389.0 / 27.0;
const LAB_EPSILON: f64 = 216.0 / 24389.0;

// Achromatic thresholds for marking hue powerless across color-space
// conversions (CSS Color 4 § 4.4 reference epsilons with tiny slack so exact
// threshold literals stored as `f32` in `CssColor` still satisfy `<= eps`).
const LAB_ACHROMATIC_EPS: f64 = 0.0015 + 1e-9;
const OKLAB_ACHROMATIC_EPS: f64 = 0.000004;
const HSL_ACHROMATIC_EPS: f64 = 0.001 + 1e-9;
const HWB_ACHROMATIC_EPS: f64 = 0.001 + 1e-9;
const SRGB_ACHROMATIC_EPS: f64 = 1e-6;

const fn chromaticity_mask(space: ColorSpace) -> u8 {
    match space {
        ColorSpace::Lab | ColorSpace::Oklab | ColorSpace::Lch | ColorSpace::Oklch => {
            MISSING_C1 | MISSING_C2
        }
        ColorSpace::Hsl => MISSING_C0 | MISSING_C1,
        _ => 0,
    }
}

const fn lightness_chroma_mask(space: ColorSpace) -> u8 {
    match space {
        ColorSpace::Lch | ColorSpace::Oklch => MISSING_C0 | MISSING_C1,
        ColorSpace::Hsl | ColorSpace::Hwb => MISSING_C1 | MISSING_C2,
        _ => 0,
    }
}

/// Clamps bounded channels after interpolation or single-argument `color-mix()`
/// (e.g. `lab`/`lch` `L` in `[0, 100]`, `oklab`/`oklch` `L` in `[0, 1]`, chroma `>= 0`).
fn clamp_bounded_channels(space: ColorSpace, out: &mut [f64; 4], missing: u8) {
    match space {
        ColorSpace::Lab | ColorSpace::Lch => {
            if missing & MISSING_C0 == 0 {
                out[0] = out[0].clamp(0.0, 100.0);
            }
            if space == ColorSpace::Lch && missing & MISSING_C1 == 0 {
                out[1] = out[1].max(0.0);
            }
        }
        ColorSpace::Oklab | ColorSpace::Oklch => {
            if missing & MISSING_C0 == 0 {
                out[0] = out[0].clamp(0.0, 1.0);
            }
            if space == ColorSpace::Oklch && missing & MISSING_C1 == 0 {
                out[1] = out[1].max(0.0);
            }
        }
        _ => {}
    }
}

const LIN_SRGB_TO_XYZ: [[f64; 3]; 3] = [
    [0.4123907992659595, 0.35758433938387796, 0.1804807884018343],
    [0.21263900587151036, 0.7151686787677559, 0.07219231536073371],
    [0.01933081871559185, 0.11919477979462599, 0.9505321522496606],
];
const XYZ_TO_LIN_SRGB: [[f64; 3]; 3] = [
    [3.2409699419045213, -1.5373831775700935, -0.4986107602930033],
    [-0.9692436362808798, 1.8759675015077206, 0.04155505740717561],
    [
        0.05563007969699361,
        -0.20397695888897657,
        1.0569715142428786,
    ],
];
const LIN_P3_TO_XYZ: [[f64; 3]; 3] = [
    [0.48657094864821626, 0.26566769316909294, 0.1982172852343625],
    [0.22897456406974884, 0.6917385218365062, 0.079286914093745],
    [0.0, 0.045113381858902575, 1.0439443689009757],
];
const XYZ_TO_LIN_P3: [[f64; 3]; 3] = [
    [
        2.4934969119414245,
        -0.9313836179191236,
        -0.40271078445071684,
    ],
    [-0.829488969561575, 1.7626640603183468, 0.02362468584194359],
    [
        0.035845830243784335,
        -0.07617238926804171,
        0.9568845240076873,
    ],
];
const LIN_A98_TO_XYZ: [[f64; 3]; 3] = [
    [0.5766690429101308, 0.18555823790654627, 0.18822864623499472],
    [0.29734497525053616, 0.627363566255466, 0.07529145849399789],
    [
        0.027031361386412378,
        0.07068885253582714,
        0.9913375368376389,
    ],
];
const XYZ_TO_LIN_A98: [[f64; 3]; 3] = [
    [2.041587903810746, -0.5650069742788596, -0.3447313507783295],
    [-0.9692436362808798, 1.8759675015077206, 0.04155505740717561],
    [
        0.013444280632031024,
        -0.11836239223101824,
        1.0151749943912054,
    ],
];
const LIN_PROPHOTO_TO_XYZ: [[f64; 3]; 3] = [
    [
        0.7977604896723025,
        0.13518583717574034,
        0.031349349581524806,
    ],
    [
        0.28807112822929337,
        0.7118432178101014,
        8.565396060525903e-5,
    ],
    [0.0, 0.0, 0.8251046025104602],
];
const XYZ_TO_LIN_PROPHOTO: [[f64; 3]; 3] = [
    [
        1.3457989731028284,
        -0.2555801000799755,
        -0.05110628506753402,
    ],
    [
        -0.5446224939028348,
        1.5082327413132783,
        0.020536032391479733,
    ],
    [0.0, 0.0, 1.2119675456389452],
];
const LIN_REC2020_TO_XYZ: [[f64; 3]; 3] = [
    [0.6369580483012913, 0.14461690358620838, 0.16888097516417205],
    [0.26270021201126703, 0.677998071518871, 0.059301716469861945],
    [0.0, 0.028072693049087508, 1.0609850577107909],
];
const XYZ_TO_LIN_REC2020: [[f64; 3]; 3] = [
    [1.7166511879712676, -0.3556707837763924, -0.2533662813736598],
    [-0.666684351832489, 1.616481236634939, 0.01576854581391113],
    [
        0.017639857445310915,
        -0.042770613257808655,
        0.942103121235474,
    ],
];
const D50_TO_D65: [[f64; 3]; 3] = [
    [
        0.9554734214880752,
        -0.023098454948764523,
        0.06325924320057066,
    ],
    [
        -0.028369709333863583,
        1.0099953980813041,
        0.021041441191917306,
    ],
    [
        0.012314014864481996,
        -0.02050764929889898,
        1.330365926242124,
    ],
];
const D65_TO_D50: [[f64; 3]; 3] = [
    [
        1.0479297925449966,
        0.022946870601609527,
        -0.050192266289205194,
    ],
    [0.029627808770055674, 0.99043442675388, -0.01707379906341879],
    [
        -0.009243040646204521,
        0.015055191490298164,
        0.751874281428137,
    ],
];

// CSS Color 4 § 9.2 / § 17 updated exact D65 <-> Oklab matrices.
const XYZ_D65_TO_LMS: [[f64; 3]; 3] = [
    [0.819022437996703, 0.3619062600528904, -0.1288737815209879],
    [0.0329836539323885, 0.9292868615863434, 0.0361446663506424],
    [0.0481771893596242, 0.2642395317527308, 0.6335478284694309],
];
const LMS_TO_XYZ_D65: [[f64; 3]; 3] = [
    [1.2268798758459243, -0.5578149944602172, 0.2813910456659647],
    [
        -0.04057574521480089,
        1.1122868032803173,
        -0.07171105806551643,
    ],
    [
        -0.07637293667466004,
        -0.42149333240224324,
        1.5869240198367818,
    ],
];
// Exact f64 row sums (`1.0`, `0.0`, `0.0`) keep D65 white (`lms = [1, 1, 1]`)
// at exact `oklab(1 0 0)` without `1e-16` rounding dust on achromatic axes.
const LMS_TO_OKLAB: [[f64; 3]; 3] = [
    [0.210454268309314, 0.7936177747023054, -0.0040720430116194],
    [1.9779985324311684, -2.42859224204858, 0.4505937096174115],
    [0.0259040424655478, 0.7827717124575296, -0.8086757549230774],
];
const OKLAB_TO_LMS: [[f64; 3]; 3] = [
    [1.0, 0.396337777376175, 0.2158037573099136],
    [1.0, -0.10556134581565856, -0.06385417282581334],
    [1.0, -0.08948417752981182, -1.2914855480194094],
];

#[inline]
fn mul_mat(m: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

const fn is_d50_space(space: ColorSpace) -> bool {
    matches!(
        space,
        ColorSpace::XyzD50 | ColorSpace::Lab | ColorSpace::Lch | ColorSpace::ProphotoRgb
    )
}

fn srgb_to_lin(v: f64) -> f64 {
    let abs = v.abs();
    if abs <= 0.04045 {
        v / 12.92
    } else {
        v.signum() * ((abs + 0.055) / 1.055).powf(2.4)
    }
}

fn lin_to_srgb(v: f64) -> f64 {
    let abs = v.abs();
    if abs > 0.0031308 {
        v.signum() * (1.055 * abs.powf(1.0 / 2.4) - 0.055)
    } else {
        12.92 * v
    }
}

fn a98_to_lin(v: f64) -> f64 {
    v.signum() * v.abs().powf(563.0 / 256.0)
}

fn lin_to_a98(v: f64) -> f64 {
    v.signum() * v.abs().powf(256.0 / 563.0)
}

fn prophoto_to_lin(v: f64) -> f64 {
    let abs = v.abs();
    if abs <= 16.0 / 512.0 {
        v / 16.0
    } else {
        v.signum() * abs.powf(1.8)
    }
}

fn lin_to_prophoto(v: f64) -> f64 {
    let abs = v.abs();
    if abs >= 1.0 / 512.0 {
        v.signum() * abs.powf(1.0 / 1.8)
    } else {
        16.0 * v
    }
}

// Display-referred BT.1886 gamma 2.4 transfer curve for `rec2020` (CSS Color 4).
fn rec2020_to_lin(v: f64) -> f64 {
    v.signum() * v.abs().powf(2.4)
}

fn lin_to_rec2020(v: f64) -> f64 {
    v.signum() * v.abs().powf(1.0 / 2.4)
}

/// Normalizes a hue angle in degrees to `[0.0, 360.0)`, mapping non-finite
/// values (`NaN`, `±inf`) to `0.0`.
pub fn normalize_hue(deg: f64) -> f64 {
    if !deg.is_finite() {
        return 0.0;
    }
    let r = deg.rem_euclid(360.0);
    if r == 360.0 || r == 0.0 { 0.0 } else { r }
}

/// Converts HSL (`h` in degrees, `s` and `l` in `0..=100` nominal) to sRGB
/// (`0..=1` nominal). Handles out-of-gamut `s` and `l` without clamping.
pub fn hsl_to_srgb(c: [f64; 3]) -> [f64; 3] {
    let h = normalize_hue(c[0]);
    let s = c[1] / 100.0;
    let l = c[2] / 100.0;
    let f = |n: f64| {
        let k = (n + h / 30.0) % 12.0;
        let a = s * l.min(1.0 - l);
        l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    [f(0.0), f(8.0), f(4.0)]
}

fn srgb_hue(r: f64, g: f64, b: f64, max: f64, d: f64) -> f64 {
    if d == 0.0 {
        return 0.0;
    }
    let raw = if max == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    normalize_hue(raw * 60.0)
}

fn srgb_to_hsl(c: [f64; 3]) -> ([f64; 3], u8) {
    let [r, g, b] = c;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let l = (min + max) * 0.5;
    if d <= SRGB_ACHROMATIC_EPS {
        return ([0.0, 0.0, l * 100.0], MISSING_C0);
    }
    let mut h = srgb_hue(r, g, b, max, d);
    let mut s = if l == 0.0 || l == 1.0 {
        0.0
    } else {
        (max - l) / l.min(1.0 - l)
    };
    if s < 0.0 {
        h = normalize_hue(h + 180.0);
        s = -s;
    }
    let s_pct = s * 100.0;
    let l_pct = l * 100.0;
    let (s_pct, missing) = if s_pct <= HSL_ACHROMATIC_EPS {
        h = 0.0;
        (0.0, MISSING_C0)
    } else {
        (s_pct, 0)
    };
    ([h, s_pct, l_pct], missing)
}

/// Converts HWB (`h` in degrees, `w` and `b` in `0..=100` nominal) to sRGB
/// (`0..=1` nominal).
pub fn hwb_to_srgb(c: [f64; 3]) -> [f64; 3] {
    let w = c[1];
    let b = c[2];
    let sum = w + b;
    if sum >= 100.0 {
        let gray = w / sum;
        return [gray, gray, gray];
    }
    let rgb = hsl_to_srgb([c[0], 100.0, 50.0]);
    if w == 0.0 && b == 0.0 {
        return rgb;
    }
    // Keep arithmetic on the 0..100 scale before dividing by 100 once so
    // exact integer percentages (e.g. `hwb(120 30% 50%)`) avoid `1 - 0.3 - 0.5`
    // rounding one ULP below `0.5` (which would turn 127.5 into 127).
    let scale = 100.0 - sum;
    [
        (rgb[0] * scale + w) / 100.0,
        (rgb[1] * scale + w) / 100.0,
        (rgb[2] * scale + w) / 100.0,
    ]
}

fn srgb_to_hwb(c: [f64; 3]) -> ([f64; 3], u8) {
    let [r, g, b] = c;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let w = min * 100.0;
    let bl = (1.0 - max) * 100.0;
    let (h, missing) = if d == 0.0 || w + bl >= 100.0 - HWB_ACHROMATIC_EPS {
        (0.0, MISSING_C0)
    } else {
        (srgb_hue(r, g, b, max, d), 0)
    };
    ([h, w, bl], missing)
}

fn rect_to_polar(c: [f64; 3], eps: f64) -> ([f64; 3], u8) {
    let chroma = c[1].hypot(c[2]);
    if chroma <= eps {
        ([c[0], 0.0, 0.0], MISSING_C2)
    } else {
        let hue = normalize_hue(c[2].atan2(c[1]).to_degrees());
        ([c[0], chroma, hue], 0)
    }
}

fn polar_to_rect(c: [f64; 3]) -> [f64; 3] {
    let rad = c[2].to_radians();
    [c[0], c[1] * rad.cos(), c[1] * rad.sin()]
}

fn to_xyz_d50(space: ColorSpace, c: [f64; 3]) -> [f64; 3] {
    match space {
        ColorSpace::XyzD50 => c,
        ColorSpace::ProphotoRgb => mul_mat(
            &LIN_PROPHOTO_TO_XYZ,
            [
                prophoto_to_lin(c[0]),
                prophoto_to_lin(c[1]),
                prophoto_to_lin(c[2]),
            ],
        ),
        ColorSpace::Lab | ColorSpace::Lch => {
            let [l, a, b] = if space == ColorSpace::Lch {
                polar_to_rect(c)
            } else {
                c
            };
            let f1 = (l + 16.0) / 116.0;
            let f0 = a / 500.0 + f1;
            let f2 = f1 - b / 200.0;
            let x = if f0.powi(3) > LAB_EPSILON {
                f0.powi(3)
            } else {
                (116.0 * f0 - 16.0) / LAB_KAPPA
            };
            let y = if l > LAB_KAPPA * LAB_EPSILON {
                ((l + 16.0) / 116.0).powi(3)
            } else {
                l / LAB_KAPPA
            };
            let z = if f2.powi(3) > LAB_EPSILON {
                f2.powi(3)
            } else {
                (116.0 * f2 - 16.0) / LAB_KAPPA
            };
            [x * D50[0], y * D50[1], z * D50[2]]
        }
        _ => mul_mat(&D65_TO_D50, to_xyz_d65(space, c)),
    }
}

fn from_xyz_d50(xyz: [f64; 3], space: ColorSpace) -> ([f64; 3], u8) {
    match space {
        ColorSpace::XyzD50 => (xyz, 0),
        ColorSpace::ProphotoRgb => {
            let lin = mul_mat(&XYZ_TO_LIN_PROPHOTO, xyz);
            (
                [
                    lin_to_prophoto(lin[0]),
                    lin_to_prophoto(lin[1]),
                    lin_to_prophoto(lin[2]),
                ],
                0,
            )
        }
        ColorSpace::Lab | ColorSpace::Lch => {
            let f = |t: f64| {
                if t > LAB_EPSILON {
                    t.cbrt()
                } else {
                    (LAB_KAPPA * t + 16.0) / 116.0
                }
            };
            let fx = f(xyz[0] / D50[0]);
            let fy = f(xyz[1] / D50[1]);
            let fz = f(xyz[2] / D50[2]);
            let lab = [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)];
            if space == ColorSpace::Lch {
                rect_to_polar(lab, LAB_ACHROMATIC_EPS)
            } else {
                (lab, 0)
            }
        }
        _ => from_xyz_d65(mul_mat(&D50_TO_D65, xyz), space),
    }
}

fn to_xyz_d65(space: ColorSpace, c: [f64; 3]) -> [f64; 3] {
    match space {
        ColorSpace::XyzD65 => c,
        ColorSpace::SrgbLegacy | ColorSpace::Srgb => mul_mat(
            &LIN_SRGB_TO_XYZ,
            [srgb_to_lin(c[0]), srgb_to_lin(c[1]), srgb_to_lin(c[2])],
        ),
        ColorSpace::Hsl => {
            let srgb = hsl_to_srgb(c);
            mul_mat(
                &LIN_SRGB_TO_XYZ,
                [
                    srgb_to_lin(srgb[0]),
                    srgb_to_lin(srgb[1]),
                    srgb_to_lin(srgb[2]),
                ],
            )
        }
        ColorSpace::Hwb => {
            let srgb = hwb_to_srgb(c);
            mul_mat(
                &LIN_SRGB_TO_XYZ,
                [
                    srgb_to_lin(srgb[0]),
                    srgb_to_lin(srgb[1]),
                    srgb_to_lin(srgb[2]),
                ],
            )
        }
        ColorSpace::SrgbLinear => mul_mat(&LIN_SRGB_TO_XYZ, c),
        ColorSpace::DisplayP3 => mul_mat(
            &LIN_P3_TO_XYZ,
            [srgb_to_lin(c[0]), srgb_to_lin(c[1]), srgb_to_lin(c[2])],
        ),
        ColorSpace::DisplayP3Linear => mul_mat(&LIN_P3_TO_XYZ, c),
        ColorSpace::A98Rgb => mul_mat(
            &LIN_A98_TO_XYZ,
            [a98_to_lin(c[0]), a98_to_lin(c[1]), a98_to_lin(c[2])],
        ),
        ColorSpace::Rec2020 => mul_mat(
            &LIN_REC2020_TO_XYZ,
            [
                rec2020_to_lin(c[0]),
                rec2020_to_lin(c[1]),
                rec2020_to_lin(c[2]),
            ],
        ),
        ColorSpace::Oklab | ColorSpace::Oklch => {
            let oklab = if space == ColorSpace::Oklch {
                polar_to_rect(c)
            } else {
                c
            };
            let lms_cbrt = mul_mat(&OKLAB_TO_LMS, oklab);
            let lms = [
                lms_cbrt[0].powi(3),
                lms_cbrt[1].powi(3),
                lms_cbrt[2].powi(3),
            ];
            mul_mat(&LMS_TO_XYZ_D65, lms)
        }
        _ => mul_mat(&D50_TO_D65, to_xyz_d50(space, c)),
    }
}

fn from_xyz_d65(xyz: [f64; 3], space: ColorSpace) -> ([f64; 3], u8) {
    match space {
        ColorSpace::XyzD65 => (xyz, 0),
        ColorSpace::SrgbLinear => (mul_mat(&XYZ_TO_LIN_SRGB, xyz), 0),
        ColorSpace::SrgbLegacy | ColorSpace::Srgb => {
            let lin = mul_mat(&XYZ_TO_LIN_SRGB, xyz);
            (
                [
                    lin_to_srgb(lin[0]),
                    lin_to_srgb(lin[1]),
                    lin_to_srgb(lin[2]),
                ],
                0,
            )
        }
        ColorSpace::Hsl => {
            let lin = mul_mat(&XYZ_TO_LIN_SRGB, xyz);
            srgb_to_hsl([
                lin_to_srgb(lin[0]),
                lin_to_srgb(lin[1]),
                lin_to_srgb(lin[2]),
            ])
        }
        ColorSpace::Hwb => {
            let lin = mul_mat(&XYZ_TO_LIN_SRGB, xyz);
            srgb_to_hwb([
                lin_to_srgb(lin[0]),
                lin_to_srgb(lin[1]),
                lin_to_srgb(lin[2]),
            ])
        }
        ColorSpace::DisplayP3 => {
            let lin = mul_mat(&XYZ_TO_LIN_P3, xyz);
            (
                [
                    lin_to_srgb(lin[0]),
                    lin_to_srgb(lin[1]),
                    lin_to_srgb(lin[2]),
                ],
                0,
            )
        }
        ColorSpace::DisplayP3Linear => (mul_mat(&XYZ_TO_LIN_P3, xyz), 0),
        ColorSpace::A98Rgb => {
            let lin = mul_mat(&XYZ_TO_LIN_A98, xyz);
            (
                [lin_to_a98(lin[0]), lin_to_a98(lin[1]), lin_to_a98(lin[2])],
                0,
            )
        }
        ColorSpace::Rec2020 => {
            let lin = mul_mat(&XYZ_TO_LIN_REC2020, xyz);
            (
                [
                    lin_to_rec2020(lin[0]),
                    lin_to_rec2020(lin[1]),
                    lin_to_rec2020(lin[2]),
                ],
                0,
            )
        }
        ColorSpace::Oklab | ColorSpace::Oklch => {
            let lms = mul_mat(&XYZ_D65_TO_LMS, xyz);
            let mut oklab = mul_mat(&LMS_TO_OKLAB, [lms[0].cbrt(), lms[1].cbrt(), lms[2].cbrt()]);
            if space == ColorSpace::Oklch {
                rect_to_polar(oklab, OKLAB_ACHROMATIC_EPS)
            } else {
                // Flush `1e-16` IEEE-754 matrix rounding dust on converted
                // achromatic grays so interpolation and serialization yield
                // exact `0` instead of scientific notation like `-5.55e-17`.
                let eps = 1e-12 * oklab[0].abs().max(1.0);
                if oklab[1].abs() <= eps {
                    oklab[1] = 0.0;
                }
                if oklab[2].abs() <= eps {
                    oklab[2] = 0.0;
                }
                (oklab, 0)
            }
        }
        _ => from_xyz_d50(mul_mat(&D65_TO_D50, xyz), space),
    }
}

/// Interpolates two hue angles in degrees according to CSS Color 4 § 12.4.
pub fn interpolate_hue(h1: f64, h2: f64, progress: f64, method: HueInterpolationMethod) -> f64 {
    let mut a = normalize_hue(h1);
    let mut b = normalize_hue(h2);
    let diff = b - a;
    match method {
        HueInterpolationMethod::Shorter => {
            if diff > 180.0 {
                a += 360.0;
            } else if diff < -180.0 {
                b += 360.0;
            }
        }
        HueInterpolationMethod::Longer => {
            if diff > 0.0 && diff < 180.0 {
                a += 360.0;
            } else if diff > -180.0 && diff <= 0.0 {
                b += 360.0;
            }
        }
        HueInterpolationMethod::Increasing => {
            if b < a {
                b += 360.0;
            }
        }
        HueInterpolationMethod::Decreasing => {
            if a < b {
                a += 360.0;
            }
        }
    }
    normalize_hue(a + (b - a) * progress)
}

#[cfg(test)]
mod tests {
    use std::collections::hash_map::DefaultHasher;

    use super::*;

    fn approx(a: f32, b: f32, eps: f32) {
        assert!(
            (a - b).abs() <= eps,
            "expected {a} ≈ {b} (diff {}, eps {eps})",
            (a - b).abs()
        );
    }

    #[test]
    fn all_color_spaces_round_trip_and_preserve_white() {
        let spaces = [
            ColorSpace::Srgb,
            ColorSpace::SrgbLinear,
            ColorSpace::Hsl,
            ColorSpace::Hwb,
            ColorSpace::Lab,
            ColorSpace::Lch,
            ColorSpace::Oklab,
            ColorSpace::Oklch,
            ColorSpace::DisplayP3,
            ColorSpace::DisplayP3Linear,
            ColorSpace::A98Rgb,
            ColorSpace::ProphotoRgb,
            ColorSpace::Rec2020,
            ColorSpace::XyzD50,
            ColorSpace::XyzD65,
        ];
        // Chromatic test color so polar hue is well-defined across spaces.
        let sample = CssColor::new(ColorSpace::Srgb, [0.75, 0.35, 0.2, 0.8], 0);
        for space in spaces {
            let converted = sample.convert(space);
            let back = converted.convert(ColorSpace::Srgb);
            approx(back.components[0], sample.components[0], 1e-5);
            approx(back.components[1], sample.components[1], 1e-5);
            approx(back.components[2], sample.components[2], 1e-5);
            approx(back.components[3], 0.8, 1e-6);
        }

        // Exact D65 white maps to oklab(1 0 0) and lab(100 0 0) (Bradford D65->D50).
        let white = CssColor::new(ColorSpace::Srgb, [1.0, 1.0, 1.0, 1.0], 0);
        let ok = white.convert(ColorSpace::Oklab);
        approx(ok.components[0], 1.0, 1e-6);
        approx(ok.components[1], 0.0, 1e-6);
        approx(ok.components[2], 0.0, 1e-6);

        let lab = white.convert(ColorSpace::Lab);
        approx(lab.components[0], 100.0, 1e-4);
        approx(lab.components[1], 0.0, 1e-4);
        approx(lab.components[2], 0.0, 1e-4);

        // `display-p3-linear` shares `display-p3` primaries without the transfer curve.
        let p3_lin = CssColor::new(ColorSpace::DisplayP3Linear, [0.5, 0.25, 0.125, 1.0], 0);
        let p3 = p3_lin.convert(ColorSpace::DisplayP3);
        let p3_back = p3.convert(ColorSpace::DisplayP3Linear);
        approx(p3_back.components[0], 0.5, 1e-6);
        approx(p3_back.components[1], 0.25, 1e-6);
        approx(p3_back.components[2], 0.125, 1e-6);
        assert!(p3.components[0] > 0.7);
        assert_eq!(
            ColorSpace::from_color_function_name("xyz"),
            Some(ColorSpace::XyzD65)
        );
        assert_eq!(
            ColorSpace::from_color_function_name("display-p3-linear"),
            Some(ColorSpace::DisplayP3Linear)
        );
        assert_eq!(
            ColorSpace::DisplayP3Linear.color_function_name(),
            Some("display-p3-linear")
        );
    }

    #[test]
    fn powerless_missing_analogous_and_clipping() {
        // Gray converts to powerless (missing) hue in polar spaces.
        let gray = CssColor::new(ColorSpace::Srgb, [0.5, 0.5, 0.5, 1.0], 0);
        assert!(gray.convert(ColorSpace::Hsl).is_missing(0));
        assert!(gray.convert(ColorSpace::Hwb).is_missing(0));
        assert!(gray.convert(ColorSpace::Lch).is_missing(2));
        assert!(gray.convert(ColorSpace::Oklch).is_missing(2));

        // Analogous missing carry-forward: lightness lch(none ...) -> oklab(none ...),
        // hue hsl(none ...) -> oklch(... none), RGB r -> display-p3 r, alpha preserved.
        let lch_miss = CssColor::new(
            ColorSpace::Lch,
            [0.0, 30.0, 120.0, 0.0],
            MISSING_C0 | MISSING_ALPHA,
        );
        let ok = lch_miss.convert(ColorSpace::Oklab);
        assert!(ok.is_missing(0));
        assert!(ok.is_missing(3));
        assert!(!ok.is_missing(1));

        let hsl_miss = CssColor::new(ColorSpace::Hsl, [0.0, 50.0, 50.0, 1.0], MISSING_C0);
        assert!(hsl_miss.convert(ColorSpace::Oklch).is_missing(2));

        let rgb_miss = CssColor::new(ColorSpace::Srgb, [0.0, 0.5, 0.2, 1.0], MISSING_C0);
        assert!(rgb_miss.convert(ColorSpace::DisplayP3).is_missing(0));

        // Out-of-gamut `display-p3` red preserves unclamped channels in CssColor and clips to
        // sRGB [0, 255] only on to_srgb_u8().
        let p3_red = CssColor::new(ColorSpace::DisplayP3, [1.0, 0.0, 0.0, 1.0], 0);
        let srgb = p3_red.convert(ColorSpace::Srgb);
        assert!(srgb.components[0] > 1.0);
        assert!(srgb.components[1] < 0.0);
        assert_eq!(p3_red.to_srgb_u8(), Color::rgb(255, 0, 0));
        // Halves go up, though the `f32`s nearest to these are a little less.
        let halves = CssColor::new(ColorSpace::Srgb, [0.7, 0.9, 0.1, 0.9], 0);
        assert_eq!(halves.to_srgb_u8(), Color::rgba(179, 230, 26, 230));
    }

    #[test]
    fn interpolation_hue_methods_and_canonical_eq_hash() {
        let black = CssColor::from_legacy_srgb(Color::BLACK);
        let white = CssColor::new(ColorSpace::Srgb, [1.0, 1.0, 1.0, 1.0], 0);
        let mid = black.interpolate(
            &white,
            0.3,
            ColorSpace::Oklab,
            HueInterpolationMethod::Shorter,
        );
        approx(mid.components[0], 0.3, 1e-5);
        approx(mid.components[1], 0.0, 1e-5);
        approx(mid.components[2], 0.0, 1e-5);

        // Overshoot clamps oklab L to [0, 1].
        let under = black.interpolate(
            &white,
            -0.3,
            ColorSpace::Oklab,
            HueInterpolationMethod::Shorter,
        );
        assert_eq!(under.components[0], 0.0);
        let over = black.interpolate(
            &white,
            1.5,
            ColorSpace::Oklab,
            HueInterpolationMethod::Shorter,
        );
        assert_eq!(over.components[0], 1.0);

        // Missing hue taken from the other endpoint during interpolation.
        let a = CssColor::new(ColorSpace::Oklch, [0.5, 0.0, 0.0, 1.0], MISSING_C2);
        let b = CssColor::new(ColorSpace::Oklch, [0.7, 0.2, 140.0, 1.0], 0);
        let m = a.interpolate(&b, 0.5, ColorSpace::Oklch, HueInterpolationMethod::Shorter);
        approx(m.components[2], 140.0, 1e-5);
        assert!(!m.is_missing(2));

        // All four polar hue directions between 30deg and 330deg at t = 0.5.
        assert!(
            (interpolate_hue(30.0, 330.0, 0.5, HueInterpolationMethod::Shorter) - 0.0).abs() < 1e-9
        );
        assert!(
            (interpolate_hue(30.0, 330.0, 0.5, HueInterpolationMethod::Longer) - 180.0).abs()
                < 1e-9
        );
        assert!(
            (interpolate_hue(30.0, 330.0, 0.5, HueInterpolationMethod::Increasing) - 180.0).abs()
                < 1e-9
        );
        assert!(
            (interpolate_hue(30.0, 330.0, 0.5, HueInterpolationMethod::Decreasing) - 0.0).abs()
                < 1e-9
        );

        // Negative zero and NaN canonicalize to +0.0 with identical Eq & Hash.
        let c1 = CssColor::new(ColorSpace::Lab, [50.0, -0.0, f32::NAN, 1.0], 0);
        let c2 = CssColor::new(ColorSpace::Lab, [50.0, 0.0, 0.0, 1.0], 0);
        assert_eq!(c1, c2);
        let hash_of = |c: &ComputedColor| {
            let mut h = DefaultHasher::new();
            c.hash(&mut h);
            h.finish()
        };
        assert_eq!(
            hash_of(&ComputedColor::from_css(c1)),
            hash_of(&ComputedColor::from_css(c2))
        );
    }

    #[test]
    fn hwb_exact_percentages_transfer_ramps_and_reference_values() {
        // Exact integer percentage avoids 1-ULP `1.0 - 0.3 - 0.5 < 0.2` drift.
        assert_eq!(hwb_to_srgb([120.0, 30.0, 50.0]), [0.3, 0.5, 0.3]);
        assert_eq!(hwb_to_srgb([120.0, 60.0, 60.0]), [0.5, 0.5, 0.5]);
        assert_eq!(hwb_to_srgb([0.0, 0.0, 0.0]), [1.0, 0.0, 0.0]);
        assert_eq!(
            CssColor::new(ColorSpace::Hwb, [120.0, 30.0, 50.0, 1.0], 0).to_srgb_u8(),
            Color::rgb(77, 128, 77)
        );

        // Extended `color(srgb 1 0 0)` is distinct from legacy `Color::rgb(255, 0, 0)`.
        let legacy_red = ComputedColor::Rgba(Color::rgb(255, 0, 0));
        let ext_red =
            ComputedColor::from_css(CssColor::new(ColorSpace::Srgb, [1.0, 0.0, 0.0, 1.0], 0));
        assert_eq!(legacy_red, Color::rgb(255, 0, 0));
        assert_eq!(Color::rgb(255, 0, 0), legacy_red);
        assert_ne!(ext_red, Color::rgb(255, 0, 0));
        assert_ne!(legacy_red, ext_red);

        // Known CSS Color 4 sRGB red reference points in Lab (Bradford D65->D50),
        // Oklab (exact D65->LMS), and `display-p3`.
        let srgb_red = CssColor::new(ColorSpace::Srgb, [1.0, 0.0, 0.0, 1.0], 0);
        let lab = srgb_red.convert(ColorSpace::Lab);
        approx(lab.components[0], 54.290541, 1e-4);
        approx(lab.components[1], 80.80493, 1e-4);
        approx(lab.components[2], 69.89097, 1e-4);
        let oklab = srgb_red.convert(ColorSpace::Oklab);
        approx(oklab.components[0], 0.627955, 1e-4);
        approx(oklab.components[1], 0.224863, 1e-4);
        approx(oklab.components[2], 0.125846, 1e-4);
        let p3 = srgb_red.convert(ColorSpace::DisplayP3);
        approx(p3.components[0], 0.917487, 1e-4);
        approx(p3.components[1], 0.200287, 1e-4);
        approx(p3.components[2], 0.138561, 1e-4);

        // Low-intensity linear ramp segments & negative values round-trip cleanly
        // across sRGB, `display-p3`, `prophoto-rgb`, `rec2020`, and `a98-rgb`.
        for space in [
            ColorSpace::Srgb,
            ColorSpace::DisplayP3,
            ColorSpace::A98Rgb,
            ColorSpace::ProphotoRgb,
            ColorSpace::Rec2020,
        ] {
            let dim = CssColor::new(space, [0.01, -0.02, 0.8, 0.75], 0);
            let round = dim.convert(ColorSpace::XyzD65).convert(space);
            approx(round.components[0], 0.01, 1e-4);
            approx(round.components[1], -0.02, 1e-4);
            approx(round.components[2], 0.8, 1e-4);
            approx(round.components[3], 0.75, 1e-6);
        }

        // Premultiplied interpolation, zero-alpha unpremultiplied fallback, and
        // Lab/Lch range clamping on overshoot.
        let semi_a = CssColor::new(ColorSpace::Srgb, [1.0, 0.0, 0.0, 0.2], 0);
        let semi_b = CssColor::new(ColorSpace::Srgb, [0.0, 0.0, 1.0, 0.6], 0);
        let semi_mid = semi_a.interpolate(
            &semi_b,
            0.5,
            ColorSpace::Srgb,
            HueInterpolationMethod::Shorter,
        );
        approx(semi_mid.components[0], 0.25, 1e-5);
        approx(semi_mid.components[2], 0.75, 1e-5);
        approx(semi_mid.components[3], 0.4, 1e-5);

        let clear_a = CssColor::new(ColorSpace::Srgb, [1.0, 0.0, 0.0, 0.0], 0);
        let clear_b = CssColor::new(ColorSpace::Srgb, [0.0, 1.0, 0.0, 0.0], 0);
        let clear_mid = clear_a.interpolate(
            &clear_b,
            0.5,
            ColorSpace::Srgb,
            HueInterpolationMethod::Shorter,
        );
        assert_eq!(clear_mid.components[0], 0.0);
        assert_eq!(clear_mid.components[1], 0.0);
        assert_eq!(clear_mid.components[3], 0.0);
        let missing_a = CssColor::new(ColorSpace::Srgb, [1.0, 0.0, 0.0, 0.0], MISSING_ALPHA);
        let missing_b = CssColor::new(ColorSpace::Srgb, [0.0, 1.0, 0.0, 0.0], MISSING_ALPHA);
        let missing_mid = missing_a.interpolate(
            &missing_b,
            0.5,
            ColorSpace::Srgb,
            HueInterpolationMethod::Shorter,
        );
        approx(missing_mid.components[0], 0.5, 1e-5);
        approx(missing_mid.components[1], 0.5, 1e-5);
        assert!(missing_mid.is_missing(3));

        let lch_lo = CssColor::new(ColorSpace::Lch, [10.0, 5.0, 40.0, 1.0], 0);
        let lch_hi = CssColor::new(ColorSpace::Lch, [90.0, 50.0, 80.0, 1.0], 0);
        let lch_under = lch_lo.interpolate(
            &lch_hi,
            -0.5,
            ColorSpace::Lch,
            HueInterpolationMethod::Shorter,
        );
        assert_eq!(lch_under.components[0], 0.0);
        assert_eq!(lch_under.components[1], 0.0);
        let lch_over = lch_lo.interpolate(
            &lch_hi,
            1.5,
            ColorSpace::Lch,
            HueInterpolationMethod::Shorter,
        );
        assert_eq!(lch_over.components[0], 100.0);
    }

    #[test]
    fn color_mix_weights_joint_analogous_and_achromatic_rules() {
        use std::collections::hash_map::DefaultHasher;

        let approx = |a: f32, b: f32, eps: f32| {
            assert!((a - b).abs() <= eps, "expected {b} +/- {eps}, got {a}");
        };
        let hash_of = |v: &StyleColor| {
            let mut h = DefaultHasher::new();
            v.hash(&mut h);
            h.finish()
        };

        // Interpolation space metadata & aliases.
        assert_eq!(
            ColorSpace::from_interpolation_name("xyz"),
            Some(ColorSpace::XyzD65)
        );
        assert_eq!(ColorSpace::XyzD65.interpolation_name(), Some("xyz-d65"));
        assert_eq!(ColorSpace::from_interpolation_name("unknown"), None);
        assert!(ColorSpace::Oklch.is_polar());
        assert!(!ColorSpace::Oklab.is_polar());

        // `fill_mix_weights`: 1, 2, 3, and overflowing explicit sums.
        assert_eq!(fill_mix_weights(&[None]), vec![100.0]);
        assert_eq!(fill_mix_weights(&[Some(25.0)]), vec![25.0]);
        assert_eq!(fill_mix_weights(&[None, None]), vec![50.0, 50.0]);
        assert_eq!(fill_mix_weights(&[Some(25.0), None]), vec![25.0, 75.0]);
        assert_eq!(
            fill_mix_weights(&[Some(40.0), None, None]),
            vec![40.0, 30.0, 30.0]
        );
        assert_eq!(
            fill_mix_weights(&[Some(60.0), Some(60.0), None]),
            vec![60.0, 60.0, 0.0]
        );

        let red = CssColor::from_legacy_srgb(Color::rgb(255, 0, 0));
        let green = CssColor::from_legacy_srgb(Color::rgb(0, 128, 0));
        let blue = CssColor::from_legacy_srgb(Color::rgb(0, 0, 255));

        // 1-arg mix and alpha multiplier (< 100 scales alpha; missing alpha preserved).
        let one = CssColor::mix(
            ColorSpace::Srgb,
            HueInterpolationMethod::Shorter,
            &[(red, 40.0)],
        );
        assert_eq!(one.space, ColorSpace::Srgb);
        approx(one.components[0], 1.0, 1e-6);
        approx(one.components[3], 0.4, 1e-6);

        let miss_a = CssColor::new(ColorSpace::Srgb, [1.0, 0.0, 0.0, 0.0], MISSING_ALPHA);
        let one_miss = CssColor::mix(
            ColorSpace::Srgb,
            HueInterpolationMethod::Shorter,
            &[(miss_a, 40.0)],
        );
        assert!(one_miss.is_missing(3));

        // Sum < 100 scales alpha; sum > 100 keeps alpha at 1.0.
        let sub = CssColor::mix(
            ColorSpace::Srgb,
            HueInterpolationMethod::Shorter,
            &[(red, 20.0), (blue, 20.0)],
        );
        approx(sub.components[0], 0.5, 1e-6);
        approx(sub.components[2], 0.5, 1e-6);
        approx(sub.components[3], 0.4, 1e-6);

        let over = CssColor::mix(
            ColorSpace::Srgb,
            HueInterpolationMethod::Shorter,
            &[(red, 60.0), (blue, 60.0)],
        );
        approx(over.components[0], 0.5, 1e-6);
        approx(over.components[3], 1.0, 1e-6);

        // N-arg sequential pairwise mixing with all-zero and leading-zero weights.
        let all_zero = CssColor::mix(
            ColorSpace::Srgb,
            HueInterpolationMethod::Shorter,
            &[(red, 0.0), (green, 0.0), (blue, 0.0)],
        );
        approx(all_zero.components[0], 0.25, 1e-6);
        approx(all_zero.components[2], 0.5, 1e-6);
        approx(all_zero.components[3], 0.0, 1e-6);

        let lead_zero = CssColor::mix(
            ColorSpace::Srgb,
            HueInterpolationMethod::Shorter,
            &[(red, 0.0), (green, 0.0), (blue, 50.0)],
        );
        approx(lead_zero.components[0], 0.0, 1e-6);
        approx(lead_zero.components[2], 1.0, 1e-6);
        approx(lead_zero.components[3], 0.5, 1e-6);

        // `in hsl` / `in hwb` convert to `srgb` iff `missing == 0`.
        let hsl_full = CssColor::mix(
            ColorSpace::Hsl,
            HueInterpolationMethod::Shorter,
            &[(red, 50.0), (blue, 50.0)],
        );
        assert_eq!(hsl_full.space, ColorSpace::Srgb);
        let hsl_none = CssColor::new(ColorSpace::Hsl, [120.0, 40.0, 40.0, 0.0], MISSING_ALPHA);
        let hsl_none_b = CssColor::new(ColorSpace::Hsl, [0.0, 40.0, 40.0, 0.0], MISSING_ALPHA);
        let hsl_kept = CssColor::mix(
            ColorSpace::Hsl,
            HueInterpolationMethod::Shorter,
            &[(hsl_none, 50.0), (hsl_none_b, 50.0)],
        );
        assert_eq!(hsl_kept.space, ColorSpace::Hsl);
        assert!(hsl_kept.is_missing(3));
        approx(hsl_kept.components[0], 60.0, 1e-5);

        let hwb_none = CssColor::new(ColorSpace::Hwb, [0.0, 20.0, 20.0, 1.0], MISSING_C0);
        let hwb_kept = CssColor::mix(
            ColorSpace::Hwb,
            HueInterpolationMethod::Shorter,
            &[(hwb_none, 100.0)],
        );
        assert_eq!(hwb_kept.space, ColorSpace::Hwb);
        assert!(hwb_kept.is_missing(0));

        // Joint analogous missing-component carry-forward: both missing carries;
        // partial missing does not.
        let ok_both = CssColor::new(
            ColorSpace::Oklab,
            [0.1, 0.0, 0.0, 1.0],
            MISSING_C1 | MISSING_C2,
        )
        .convert(ColorSpace::Oklch);
        assert!(ok_both.is_missing(1) && ok_both.is_missing(2));
        let ok_part = CssColor::new(ColorSpace::Oklab, [0.1, 0.0, 0.3, 1.0], MISSING_C1)
            .convert(ColorSpace::Oklch);
        assert!(!ok_part.is_missing(1) && !ok_part.is_missing(2));
        let lch_both = CssColor::new(
            ColorSpace::Oklch,
            [0.1, 0.0, 0.0, 1.0],
            MISSING_C1 | MISSING_C2,
        )
        .convert(ColorSpace::Oklab);
        assert!(lch_both.is_missing(1) && lch_both.is_missing(2));
        let hsl_all = CssColor::new(
            ColorSpace::Hsl,
            [0.0, 0.0, 0.0, 1.0],
            MISSING_C0 | MISSING_C1 | MISSING_C2,
        )
        .convert(ColorSpace::Hwb);
        assert!(hsl_all.is_missing(0) && hsl_all.is_missing(1) && hsl_all.is_missing(2));

        // Achromatic white from Lch / Oklch -> Hsl marks hue missing and s == 0;
        // gray srgb(0.5) -> Oklab has exact zero a/b (no `1e-17` dust).
        for white in [
            CssColor::new(ColorSpace::Lch, [100.0, 0.0, 0.0, 1.0], 0),
            CssColor::new(ColorSpace::Oklch, [1.0, 0.0, 0.0, 1.0], 0),
        ] {
            let hsl = white.convert(ColorSpace::Hsl);
            assert!(hsl.is_missing(0), "expected powerless hue for {white:?}");
            assert_eq!(hsl.components[1], 0.0);
        }
        let gray_ok =
            CssColor::new(ColorSpace::Srgb, [0.5, 0.5, 0.5, 1.0], 0).convert(ColorSpace::Oklab);
        assert_eq!(gray_ok.components[1], 0.0);
        assert_eq!(gray_ok.components[2], 0.0);

        // `ColorMix` canonical Eq/Hash (`-0.0` == `+0.0`) & recursive `currentcolor`.
        let mk_mix = |w: f32| {
            StyleColor::Extended(Arc::new(ExtendedColor::ColorMix(ColorMix {
                space: ColorSpace::Srgb,
                hue: HueInterpolationMethod::Shorter,
                items: vec![
                    ColorMixItem::new(StyleColor::CurrentColor, w),
                    ColorMixItem::new(StyleColor::Rgba(Color::rgb(255, 255, 255)), 50.0),
                ]
                .into_boxed_slice(),
            })))
        };
        let m_neg = mk_mix(-0.0);
        let m_pos = mk_mix(0.0);
        assert_eq!(m_neg, m_pos);
        assert_eq!(hash_of(&m_neg), hash_of(&m_pos));
        assert!(m_pos.uses_current_color());
        assert!(!StyleColor::Rgba(Color::rgb(0, 0, 0)).uses_current_color());
        let resolved = m_pos.resolve_computed(&ComputedColor::BLACK).to_css_color();
        approx(resolved.components[0], 1.0, 1e-6);
        approx(resolved.components[3], 0.5, 1e-6);
    }

    #[test]
    fn relative_color_resolution_and_missing_components() {
        // Unclamped relative `rgb()` keeps out-of-gamut channels in `color(srgb ...)`.
        let red = CssColor::from_legacy_srgb(Color::rgb(255, 0, 0));
        let rel_rgb = RelativeColor::resolve_from_origin(
            ColorSpace::SrgbLegacy,
            &red,
            &[
                RelativeChannel::Const(300.0),
                RelativeChannel::Const(-50.0),
                RelativeChannel::Origin(0),
                RelativeChannel::Origin(3),
            ],
        );
        assert_eq!(rel_rgb.space, ColorSpace::Srgb);
        approx(rel_rgb.components[0], 300.0 / 255.0, 1e-5);
        approx(rel_rgb.components[1], -50.0 / 255.0, 1e-5);
        approx(rel_rgb.components[2], 1.0, 1e-6);
        approx(rel_rgb.components[3], 1.0, 1e-6);

        // Bare `Origin` forwards `none`; `Expr(Channel)` evaluates `none` to `0.0`.
        let missing_origin = CssColor::new(
            ColorSpace::Srgb,
            [0.0, 0.5, 0.25, 0.0],
            MISSING_C0 | MISSING_ALPHA,
        );
        let forwarded = RelativeColor::resolve_from_origin(
            ColorSpace::Srgb,
            &missing_origin,
            &[
                RelativeChannel::Origin(0),
                RelativeChannel::Expr(RelativeChannelExpr::Channel(0)),
                RelativeChannel::Origin(2),
                RelativeChannel::Origin(3),
            ],
        );
        assert!(forwarded.is_missing(0));
        assert!(!forwarded.is_missing(1));
        assert_eq!(forwarded.components[1], 0.0);
        approx(forwarded.components[2], 0.25, 1e-6);
        assert!(forwarded.is_missing(3));

        // Relative `hsl()` / `hwb()` convert to `color(srgb ...)` when `missing == 0`,
        // stay in space with unclamped channels when `missing != 0`.
        let hsl_full = RelativeColor::resolve_from_origin(
            ColorSpace::Hsl,
            &red,
            &[
                RelativeChannel::Const(120.0),
                RelativeChannel::Const(100.0),
                RelativeChannel::Const(50.0),
                RelativeChannel::Const(0.5),
            ],
        );
        assert_eq!(hsl_full.space, ColorSpace::Srgb);
        approx(hsl_full.components[1], 1.0, 1e-6);
        approx(hsl_full.components[3], 0.5, 1e-6);

        let hsl_miss = RelativeColor::resolve_from_origin(
            ColorSpace::Hsl,
            &red,
            &[
                RelativeChannel::Origin(0),
                RelativeChannel::Const(250.0),
                RelativeChannel::None,
                RelativeChannel::Const(1.0),
            ],
        );
        assert_eq!(hsl_miss.space, ColorSpace::Hsl);
        assert!(hsl_miss.is_missing(2));
        approx(hsl_miss.components[1], 250.0, 1e-5);

        let hwb_miss = RelativeColor::resolve_from_origin(
            ColorSpace::Hwb,
            &red,
            &[
                RelativeChannel::None,
                RelativeChannel::Const(10.0),
                RelativeChannel::Const(20.0),
                RelativeChannel::Const(1.0),
            ],
        );
        assert_eq!(hwb_miss.space, ColorSpace::Hwb);
        assert!(hwb_miss.is_missing(0));

        // Canonical `Eq` / `Hash` (`-0.0 == +0.0`, `NaN == NaN`) and `RelativeChannelExpr::eval`.
        fn hash_of<T: Hash>(value: &T) -> u64 {
            let mut hasher = DefaultHasher::new();
            value.hash(&mut hasher);
            hasher.finish()
        }
        let ch_neg = RelativeChannel::Const(-0.0);
        let ch_pos = RelativeChannel::Const(0.0);
        assert_eq!(ch_neg, ch_pos);
        assert_eq!(hash_of(&ch_neg), hash_of(&ch_pos));
        let e_nan_a = RelativeChannelExpr::Const(f64::NAN);
        let e_nan_b = RelativeChannelExpr::Const(f64::NAN);
        assert_eq!(e_nan_a, e_nan_b);
        assert_eq!(hash_of(&e_nan_a), hash_of(&e_nan_b));

        let expr = RelativeChannelExpr::Sum(
            vec![
                RelativeChannelExpr::Product(2.0, Box::new(RelativeChannelExpr::Channel(0))),
                RelativeChannelExpr::Call {
                    func: RelativeMathFn::Round(RelativeRounding::Up),
                    angle_arg: false,
                    args: vec![
                        RelativeChannelExpr::Const(1.2),
                        RelativeChannelExpr::Const(0.5),
                    ]
                    .into_boxed_slice(),
                },
            ]
            .into_boxed_slice(),
        );
        assert!((expr.eval([10.0, 0.0, 0.0, 1.0]) - 21.5).abs() < 1e-12);

        // Deferred `ExtendedColor::RelativeColor` reports `uses_current_color` and resolves.
        let deferred = StyleColor::Extended(Arc::new(ExtendedColor::RelativeColor(Box::new(
            RelativeColor {
                space: ColorSpace::SrgbLegacy,
                origin: StyleColor::CurrentColor,
                channels: [
                    RelativeChannel::Origin(1),
                    RelativeChannel::Origin(0),
                    RelativeChannel::Origin(2),
                    RelativeChannel::Origin(3),
                ],
            },
        ))));
        assert!(deferred.uses_current_color());
        let swapped = deferred
            .resolve_computed(&ComputedColor::Rgba(Color::rgb(255, 0, 128)))
            .to_css_color();
        assert_eq!(swapped.space, ColorSpace::Srgb);
        approx(swapped.components[0], 0.0, 1e-6);
        approx(swapped.components[1], 1.0, 1e-6);
        approx(swapped.components[2], 128.0 / 255.0, 1e-5);

        // `rec2020` display-referred gamma 2.4 reference conversions (CSS Color 4).
        let rec_to_srgb =
            CssColor::new(ColorSpace::Rec2020, [0.25, 0.5, 0.75, 1.0], 0).convert(ColorSpace::Srgb);
        approx(rec_to_srgb.components[0], -0.328686, 1e-4);
        approx(rec_to_srgb.components[1], 0.491201, 1e-4);
        approx(rec_to_srgb.components[2], 0.761852, 1e-4);
        let srgb_to_rec =
            CssColor::new(ColorSpace::Srgb, [0.25, 0.5, 0.75, 1.0], 0).convert(ColorSpace::Rec2020);
        approx(srgb_to_rec.components[0], 0.420493, 1e-4);
        approx(srgb_to_rec.components[1], 0.518024, 1e-4);
        approx(srgb_to_rec.components[2], 0.741381, 1e-4);

        // `xyz` <-> `srgb` analogous missing carry-forward and joint missing sets.
        let xyz_miss = CssColor::new(
            ColorSpace::XyzD65,
            [0.0, 0.5, 0.0, 1.0],
            MISSING_C0 | MISSING_C2,
        )
        .convert(ColorSpace::Srgb);
        assert!(xyz_miss.is_missing(0) && !xyz_miss.is_missing(1) && xyz_miss.is_missing(2));
        let lab_chrom = CssColor::new(
            ColorSpace::Lab,
            [50.0, 0.0, 0.0, 1.0],
            MISSING_C1 | MISSING_C2,
        )
        .convert(ColorSpace::Hsl);
        assert!(lab_chrom.is_missing(0) && lab_chrom.is_missing(1) && !lab_chrom.is_missing(2));
        let hwb_lc = CssColor::new(
            ColorSpace::Hwb,
            [180.0, 0.0, 0.0, 1.0],
            MISSING_C1 | MISSING_C2,
        )
        .convert(ColorSpace::Lch);
        assert!(hwb_lc.is_missing(0) && hwb_lc.is_missing(1) && !hwb_lc.is_missing(2));
        let rgb_all = CssColor::new(
            ColorSpace::Srgb,
            [0.0, 0.0, 0.0, 1.0],
            MISSING_C0 | MISSING_C1 | MISSING_C2,
        )
        .convert(ColorSpace::Lab);
        assert!(rgb_all.is_missing(0) && rgb_all.is_missing(1) && rgb_all.is_missing(2));

        // Powerless boundary pre-normalization and exact zeroing in `rect_to_polar` / `srgb_to_hsl`.
        let lch_gray =
            CssColor::new(ColorSpace::Lch, [20.0, 0.0015, 180.0, 1.0], 0).convert(ColorSpace::Hsl);
        assert!(lch_gray.is_missing(0));
        assert_eq!(lch_gray.components[1], 0.0);
        let lch_color =
            CssColor::new(ColorSpace::Lch, [20.0, 0.00151, 180.0, 1.0], 0).convert(ColorSpace::Hsl);
        assert!(!lch_color.is_missing(0));

        let ok_gray = CssColor::new(ColorSpace::Oklch, [0.2, 0.000004, 180.0, 1.0], 0)
            .convert(ColorSpace::Hsl);
        assert!(ok_gray.is_missing(0));
        let ok_color = CssColor::new(ColorSpace::Oklch, [0.2, 0.0000041, 180.0, 1.0], 0)
            .convert(ColorSpace::Hsl);
        assert!(!ok_color.is_missing(0));

        // Negative saturation in `hsl` is out-of-gamut, NOT powerless.
        let neg_sat =
            CssColor::new(ColorSpace::Hsl, [0.0, -50.0, 50.0, 1.0], 0).convert(ColorSpace::Srgb);
        approx(neg_sat.components[0], 0.25, 1e-5);
        approx(neg_sat.components[1], 0.75, 1e-5);

        // `rect_to_polar` zeros tiny chroma dust instead of emitting `5.55e-14`.
        let lch_from_gray =
            CssColor::new(ColorSpace::Hsl, [180.0, 0.0, 50.0, 1.0], 0).convert(ColorSpace::Lch);
        assert!(lch_from_gray.is_missing(2));
        assert_eq!(lch_from_gray.components[1], 0.0);

        // Single-argument `color-mix()` clamps negative converted `L` to `0.0`.
        let single_lch = CssColor::mix(
            ColorSpace::Lch,
            HueInterpolationMethod::Shorter,
            &[(
                CssColor::new(ColorSpace::Oklch, [0.0, 0.2, 0.0, 1.0], 0),
                100.0,
            )],
        );
        assert_eq!(single_lch.components[0], 0.0);

        // `ColorScheme::from_tokens` compact variants and `used()` selection.
        use crate::{ColorScheme, ColorSchemeToken as T, UsedColorScheme};
        assert_eq!(ColorScheme::Normal.used(), UsedColorScheme::Light);
        assert_eq!(
            ColorScheme::from_tokens(vec![T::Light], false).used(),
            UsedColorScheme::Light
        );
        assert_eq!(
            ColorScheme::from_tokens(vec![T::Dark], true).used(),
            UsedColorScheme::Dark
        );
        assert_eq!(
            ColorScheme::from_tokens(vec![T::Light, T::Dark], false).used(),
            UsedColorScheme::Light
        );
        assert_eq!(
            ColorScheme::from_tokens(vec![T::Dark, T::Light], false).used(),
            UsedColorScheme::Light
        );
        assert_eq!(
            ColorScheme::from_tokens(vec![T::Custom("brand".into()), T::Dark], false).used(),
            UsedColorScheme::Dark
        );
        assert_eq!(
            ColorScheme::from_tokens(vec![T::Custom("brand".into()), T::Dark, T::Light], false)
                .used(),
            UsedColorScheme::Light
        );
        assert_eq!(
            ColorScheme::from_tokens(vec![T::Custom("brand".into())], false).used(),
            UsedColorScheme::Light
        );
    }

    #[test]
    fn css_color_equal_cross_space_missing_and_powerless_hues() {
        let black = CssColor::from_legacy_srgb(Color::BLACK);
        // Equivalent blacks across color spaces (WPT `query-style-color.html`).
        for equiv in [
            CssColor::new(ColorSpace::Srgb, [0.0, 0.0, 0.0, 1.0], 0),
            CssColor::new(ColorSpace::SrgbLinear, [0.0, 0.0, 0.0, 1.0], 0),
            CssColor::new(ColorSpace::DisplayP3, [0.0, 0.0, 0.0, 1.0], 0),
            CssColor::new(ColorSpace::XyzD65, [0.0, 0.0, 0.0, 1.0], 0),
            CssColor::new(ColorSpace::Lab, [0.0, 0.0, 0.0, 1.0], 0),
            CssColor::new(ColorSpace::Oklch, [0.0, 0.0, 0.0, 1.0], 0),
            CssColor::new(ColorSpace::Oklab, [0.0, 0.0, 0.0, 1.0], 0),
            CssColor::new(ColorSpace::Hsl, [0.0, 0.0, 0.0, 1.0], 0),
            CssColor::new(ColorSpace::Hwb, [0.0, 0.0, 100.0, 1.0], 0),
        ] {
            assert!(black.css_color_equal(&equiv), "expected black == {equiv:?}");
            assert!(equiv.css_color_equal(&black), "expected {equiv:?} == black");
        }

        // Explicit `none` components are NOT equivalent to `black` (WPT `query-style-color.html`).
        for non_equiv in [
            CssColor::new(ColorSpace::Hwb, [0.0, 0.0, 100.0, 1.0], MISSING_C0),
            CssColor::new(ColorSpace::Hsl, [0.0, 0.0, 0.0, 1.0], MISSING_C0),
            CssColor::new(ColorSpace::Srgb, [0.0, 0.0, 0.0, 1.0], MISSING_C0),
            CssColor::new(ColorSpace::SrgbLinear, [0.0, 0.0, 0.0, 1.0], MISSING_C1),
            CssColor::new(ColorSpace::Oklch, [0.0, 0.0, 0.0, 1.0], MISSING_C2),
            CssColor::new(
                ColorSpace::Oklab,
                [0.0, 0.0, 0.0, 1.0],
                MISSING_C1 | MISSING_C2,
            ),
        ] {
            assert!(
                !black.css_color_equal(&non_equiv),
                "expected black != {non_equiv:?}"
            );
            assert!(
                !non_equiv.css_color_equal(&black),
                "expected {non_equiv:?} != black"
            );
        }

        // Powerless hue inclusive epsilon boundaries (WPT `query-style-color-powerless.html`).
        assert!(
            CssColor::new(ColorSpace::Oklch, [0.5, 0.0, 40.0, 1.0], 0)
                .css_color_equal(&CssColor::new(ColorSpace::Oklch, [0.5, 0.0, 200.0, 1.0], 0))
        );
        assert!(
            CssColor::new(ColorSpace::Oklch, [0.5, 0.000004, 40.0, 1.0], 0).css_color_equal(
                &CssColor::new(ColorSpace::Oklch, [0.5, 0.000004, 200.0, 1.0], 0)
            )
        );
        assert!(
            !CssColor::new(ColorSpace::Oklch, [0.5, 0.000005, 40.0, 1.0], 0).css_color_equal(
                &CssColor::new(ColorSpace::Oklch, [0.5, 0.000005, 200.0, 1.0], 0)
            )
        );
        assert!(
            CssColor::new(ColorSpace::Lch, [50.0, 0.001, 30.0, 1.0], 0).css_color_equal(
                &CssColor::new(ColorSpace::Lch, [50.0, 0.001, 200.0, 1.0], 0)
            )
        );
        assert!(
            CssColor::new(ColorSpace::Lch, [50.0, 0.0015, 30.0, 1.0], 0).css_color_equal(
                &CssColor::new(ColorSpace::Lch, [50.0, 0.0015, 200.0, 1.0], 0)
            )
        );
        assert!(
            !CssColor::new(ColorSpace::Lch, [50.0, 0.0016, 30.0, 1.0], 0).css_color_equal(
                &CssColor::new(ColorSpace::Lch, [50.0, 0.0016, 200.0, 1.0], 0)
            )
        );
        assert!(
            CssColor::new(ColorSpace::Hsl, [0.0, 0.0, 50.0, 1.0], 0)
                .css_color_equal(&CssColor::new(ColorSpace::Hsl, [200.0, 0.0, 50.0, 1.0], 0))
        );
        assert!(
            CssColor::new(ColorSpace::Hsl, [0.0, 50.0, 0.0, 1.0], 0)
                .css_color_equal(&CssColor::new(ColorSpace::Hsl, [200.0, 80.0, 0.0, 1.0], 0))
        );
        assert!(
            CssColor::new(ColorSpace::Hwb, [30.0, 60.0, 40.0, 1.0], 0)
                .css_color_equal(&CssColor::new(ColorSpace::Hwb, [200.0, 60.0, 40.0, 1.0], 0))
        );
        assert!(
            !CssColor::new(ColorSpace::Hwb, [30.0, 20.0, 20.0, 1.0], 0)
                .css_color_equal(&CssColor::new(ColorSpace::Hwb, [200.0, 20.0, 20.0, 1.0], 0))
        );

        // Hue wrap-around across 0/360 and alpha inequality.
        assert!(
            CssColor::new(ColorSpace::Oklch, [0.5, 0.2, 359.9999, 1.0], 0)
                .css_color_equal(&CssColor::new(ColorSpace::Oklch, [0.5, 0.2, 0.0, 1.0], 0))
        );
        assert!(
            !CssColor::from_legacy_srgb(Color::rgba(0, 0, 0, 255))
                .css_color_equal(&CssColor::from_legacy_srgb(Color::rgba(0, 0, 0, 128)))
        );

        // StyleColor wrapper delegates across Rgba / Extended / CurrentColor.
        let s_black = StyleColor::Rgba(Color::BLACK);
        let s_p3_black = StyleColor::from_css(CssColor::new(
            ColorSpace::DisplayP3,
            [0.0, 0.0, 0.0, 1.0],
            0,
        ));
        assert!(s_black.style_query_eq(&s_p3_black));
        assert!(s_p3_black.style_query_eq(&s_black));
        assert!(StyleColor::CurrentColor.style_query_eq(&StyleColor::CurrentColor));
        assert!(!StyleColor::CurrentColor.style_query_eq(&s_black));
    }
}
