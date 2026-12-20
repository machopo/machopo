//! W3C Geometry Interfaces Level 1 (`DOMPointReadOnly`, `DOMPoint`, `DOMQuad`,
//! `DOMMatrixReadOnly`, `DOMMatrix`, Blink's `geometry/`).
//!
//! `DOMRectReadOnly`, `DOMRect` and `DOMRectList` live in `geometry.rs` beside
//! CSSOM View's layout queries; this module implements the remaining geometry
//! interfaces and their pure 2D/3D matrix arithmetic without altering
//! `gfx::Transform`'s rendering semantics.

use dom::{DomMatrix, DomPoint, DomQuad, DomRect};
use elise::Gc;
use gfx::sin_cos_degrees;

use crate::exception::{DomException, ExceptionName};
use crate::interfaces::{DOMMatrixInit, DOMPointInit, DOMQuadInit, DOMRectInit};
use crate::typed::{DictValue, DomMatrixInitValue, DomStr};
use crate::{ApiCx, ApiError};

#[rustfmt::skip]
pub(crate) const IDENTITY_4X4: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0,
    0.0, 1.0, 0.0, 0.0,
    0.0, 0.0, 1.0, 0.0,
    0.0, 0.0, 0.0, 1.0,
];

fn nan_safe_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.min(b)
    }
}

fn nan_safe_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.max(b)
    }
}

fn same_value_zero(a: f64, b: f64) -> bool {
    (a.is_nan() && b.is_nan()) || a == b
}

fn point_init_values(init: &DOMPointInit) -> [f64; 4] {
    [
        init.x.unwrap_or(0.0),
        init.y.unwrap_or(0.0),
        init.z.unwrap_or(0.0),
        init.w.unwrap_or(1.0),
    ]
}

pub(crate) fn matrix_2d_entries(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> [f64; 16] {
    [
        a, b, 0.0, 0.0, c, d, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, e, f, 0.0, 1.0,
    ]
}

// --- DOMPointReadOnly & DOMPoint ---

pub(crate) fn construct_read_only_point<'gc>(
    cx: &ApiCx<'_, 'gc>,
    x: Option<f64>,
    y: Option<f64>,
    z: Option<f64>,
    w: Option<f64>,
) -> Result<Gc<'gc, DomPoint>, ApiError> {
    Ok(cx.new_point_of(
        [
            x.unwrap_or(0.0),
            y.unwrap_or(0.0),
            z.unwrap_or(0.0),
            w.unwrap_or(1.0),
        ],
        true,
    ))
}

pub(crate) fn construct_point<'gc>(
    cx: &ApiCx<'_, 'gc>,
    x: Option<f64>,
    y: Option<f64>,
    z: Option<f64>,
    w: Option<f64>,
) -> Result<Gc<'gc, DomPoint>, ApiError> {
    Ok(cx.new_point_of(
        [
            x.unwrap_or(0.0),
            y.unwrap_or(0.0),
            z.unwrap_or(0.0),
            w.unwrap_or(1.0),
        ],
        false,
    ))
}

pub(crate) fn read_only_point_from_point<'gc>(
    cx: &ApiCx<'_, 'gc>,
    other: &DOMPointInit,
) -> Result<Gc<'gc, DomPoint>, ApiError> {
    Ok(cx.new_point_of(point_init_values(other), true))
}

pub(crate) fn point_from_point<'gc>(
    cx: &ApiCx<'_, 'gc>,
    other: &DOMPointInit,
) -> Result<Gc<'gc, DomPoint>, ApiError> {
    Ok(cx.new_point_of(point_init_values(other), false))
}

pub(crate) fn point_x<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, DomPoint>) -> Result<f64, ApiError> {
    Ok(cx.point(this)[0])
}

pub(crate) fn point_y<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, DomPoint>) -> Result<f64, ApiError> {
    Ok(cx.point(this)[1])
}

pub(crate) fn point_z<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, DomPoint>) -> Result<f64, ApiError> {
    Ok(cx.point(this)[2])
}

pub(crate) fn point_w<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, DomPoint>) -> Result<f64, ApiError> {
    Ok(cx.point(this)[3])
}

pub(crate) fn set_point_x<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomPoint>,
    value: f64,
) -> Result<(), ApiError> {
    cx.set_point_value(this, 0, value);
    Ok(())
}

pub(crate) fn set_point_y<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomPoint>,
    value: f64,
) -> Result<(), ApiError> {
    cx.set_point_value(this, 1, value);
    Ok(())
}

pub(crate) fn set_point_z<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomPoint>,
    value: f64,
) -> Result<(), ApiError> {
    cx.set_point_value(this, 2, value);
    Ok(())
}

pub(crate) fn set_point_w<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomPoint>,
    value: f64,
) -> Result<(), ApiError> {
    cx.set_point_value(this, 3, value);
    Ok(())
}

pub(crate) fn point_matrix_transform<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomPoint>,
    matrix: &DOMMatrixInit,
) -> Result<Gc<'gc, DomPoint>, ApiError> {
    let (entries, _) = validate_and_fixup_matrix(matrix)?;
    let pt = cx.point(this);
    Ok(cx.new_point_of(transform_point_4x4(&entries, pt), false))
}

pub(crate) fn point_to_json<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomPoint>,
) -> Result<Vec<(&'static str, DictValue)>, ApiError> {
    let [x, y, z, w] = cx.point(this);
    Ok(vec![
        ("x", DictValue::Number(x)),
        ("y", DictValue::Number(y)),
        ("z", DictValue::Number(z)),
        ("w", DictValue::Number(w)),
    ])
}

// --- DOMQuad ---

pub(crate) fn construct_quad<'gc>(
    cx: &ApiCx<'_, 'gc>,
    p1: &DOMPointInit,
    p2: &DOMPointInit,
    p3: &DOMPointInit,
    p4: &DOMPointInit,
) -> Result<Gc<'gc, DomQuad>, ApiError> {
    Ok(cx.new_quad([
        point_init_values(p1),
        point_init_values(p2),
        point_init_values(p3),
        point_init_values(p4),
    ]))
}

pub(crate) fn quad_from_rect<'gc>(
    cx: &ApiCx<'_, 'gc>,
    other: &DOMRectInit,
) -> Result<Gc<'gc, DomQuad>, ApiError> {
    let x = other.x.unwrap_or(0.0);
    let y = other.y.unwrap_or(0.0);
    let w = other.width.unwrap_or(0.0);
    let h = other.height.unwrap_or(0.0);
    Ok(cx.new_quad([
        [x, y, 0.0, 1.0],
        [x + w, y, 0.0, 1.0],
        [x + w, y + h, 0.0, 1.0],
        [x, y + h, 0.0, 1.0],
    ]))
}

pub(crate) fn quad_from_quad<'gc>(
    cx: &ApiCx<'_, 'gc>,
    other: &DOMQuadInit,
) -> Result<Gc<'gc, DomQuad>, ApiError> {
    let default_pt = [0.0, 0.0, 0.0, 1.0];
    let pt = |opt: &Option<DOMPointInit>| opt.as_ref().map_or(default_pt, point_init_values);
    Ok(cx.new_quad([pt(&other.p1), pt(&other.p2), pt(&other.p3), pt(&other.p4)]))
}

pub(crate) fn quad_p1<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomQuad>,
) -> Result<Gc<'gc, DomPoint>, ApiError> {
    Ok(cx.quad_points(this)[0])
}

pub(crate) fn quad_p2<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomQuad>,
) -> Result<Gc<'gc, DomPoint>, ApiError> {
    Ok(cx.quad_points(this)[1])
}

pub(crate) fn quad_p3<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomQuad>,
) -> Result<Gc<'gc, DomPoint>, ApiError> {
    Ok(cx.quad_points(this)[2])
}

pub(crate) fn quad_p4<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomQuad>,
) -> Result<Gc<'gc, DomPoint>, ApiError> {
    Ok(cx.quad_points(this)[3])
}

pub(crate) fn quad_get_bounds<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomQuad>,
) -> Result<Gc<'gc, DomRect>, ApiError> {
    let [p1, p2, p3, p4] = cx.quad_points(this).map(|p| cx.point(p));
    let left = nan_safe_min(nan_safe_min(p1[0], p2[0]), nan_safe_min(p3[0], p4[0]));
    let top = nan_safe_min(nan_safe_min(p1[1], p2[1]), nan_safe_min(p3[1], p4[1]));
    let right = nan_safe_max(nan_safe_max(p1[0], p2[0]), nan_safe_max(p3[0], p4[0]));
    let bottom = nan_safe_max(nan_safe_max(p1[1], p2[1]), nan_safe_max(p3[1], p4[1]));
    Ok(cx.new_rect_of([left, top, right - left, bottom - top], false))
}

pub(crate) fn quad_to_json<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomQuad>,
) -> Result<[Gc<'gc, DomPoint>; 4], ApiError> {
    Ok(cx.quad_points(this))
}

// --- DOMMatrixReadOnly & DOMMatrix ---

/// Validates and fixes up a `DOMMatrixInit` dictionary per W3C Geometry §3.1.
pub(crate) fn validate_and_fixup_matrix(
    init: &DOMMatrixInit,
) -> Result<([f64; 16], bool), ApiError> {
    let pair = |short: Option<f64>,
                long: Option<f64>,
                default: f64,
                short_name: &str,
                long_name: &str|
     -> Result<f64, ApiError> {
        match (short, long) {
            (Some(s), Some(l)) => {
                if !same_value_zero(s, l) {
                    return Err(ApiError::type_error(format!(
                        "The '{short_name}' property should equal the '{long_name}' property."
                    )));
                }
                Ok(l)
            }
            (_, Some(l)) => Ok(l),
            (Some(s), None) => Ok(s),
            (None, None) => Ok(default),
        }
    };

    let m11 = pair(init.a, init.m11, 1.0, "a", "m11")?;
    let m12 = pair(init.b, init.m12, 0.0, "b", "m12")?;
    let m21 = pair(init.c, init.m21, 0.0, "c", "m21")?;
    let m22 = pair(init.d, init.m22, 1.0, "d", "m22")?;
    let m41 = pair(init.e, init.m41, 0.0, "e", "m41")?;
    let m42 = pair(init.f, init.m42, 0.0, "f", "m42")?;

    let m13 = init.m13.unwrap_or(0.0);
    let m14 = init.m14.unwrap_or(0.0);
    let m23 = init.m23.unwrap_or(0.0);
    let m24 = init.m24.unwrap_or(0.0);
    let m31 = init.m31.unwrap_or(0.0);
    let m32 = init.m32.unwrap_or(0.0);
    let m33 = init.m33.unwrap_or(1.0);
    let m34 = init.m34.unwrap_or(0.0);
    let m43 = init.m43.unwrap_or(0.0);
    let m44 = init.m44.unwrap_or(1.0);

    let has_3d = m13 != 0.0
        || m14 != 0.0
        || m23 != 0.0
        || m24 != 0.0
        || m31 != 0.0
        || m32 != 0.0
        || m33 != 1.0
        || m34 != 0.0
        || m43 != 0.0
        || m44 != 1.0;

    match init.is2D {
        Some(true) => {
            if has_3d {
                return Err(ApiError::type_error(
                    "The is2D member is set to true but the input matrix is a 3d matrix.",
                ));
            }
            Ok((matrix_2d_entries(m11, m12, m21, m22, m41, m42), true))
        }
        Some(false) => Ok((
            [
                m11, m12, m13, m14, m21, m22, m23, m24, m31, m32, m33, m34, m41, m42, m43, m44,
            ],
            false,
        )),
        None => {
            if has_3d {
                Ok((
                    [
                        m11, m12, m13, m14, m21, m22, m23, m24, m31, m32, m33, m34, m41, m42, m43,
                        m44,
                    ],
                    false,
                ))
            } else {
                Ok((matrix_2d_entries(m11, m12, m21, m22, m41, m42), true))
            }
        }
    }
}

fn matrix_from_slice(values: &[f64]) -> Result<([f64; 16], bool), ApiError> {
    match values {
        [a, b, c, d, e, f] => Ok((matrix_2d_entries(*a, *b, *c, *d, *e, *f), true)),
        _ if values.len() == 16 => {
            let mut entries = [0.0; 16];
            entries.copy_from_slice(values);
            Ok((entries, false))
        }
        _ => Err(ApiError::type_error(format!(
            "Failed to construct 'DOMMatrix': The sequence must contain 6 elements for a 2D matrix or 16 elements for a 3D matrix (got {}).",
            values.len()
        ))),
    }
}

fn parse_transform_string(text: &str) -> Result<([f64; 16], bool), ApiError> {
    css::parse_dom_matrix_transform(text)
        .map(|(transform, is_2d)| (transform.0, is_2d))
        .ok_or_else(|| {
            ApiError::Dom(DomException {
                name: ExceptionName::Syntax,
                message: format!("Failed to parse '{text}' as a transform list."),
            })
        })
}

fn matrix_from_init_value(init: &DomMatrixInitValue) -> Result<([f64; 16], bool), ApiError> {
    match init {
        DomMatrixInitValue::Default => Ok((IDENTITY_4X4, true)),
        DomMatrixInitValue::Sequence(values) => matrix_from_slice(values),
        DomMatrixInitValue::String(text) => parse_transform_string(text),
    }
}

pub(crate) fn construct_read_only_matrix<'gc>(
    cx: &ApiCx<'_, 'gc>,
    init: &DomMatrixInitValue,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = matrix_from_init_value(init)?;
    Ok(cx.new_matrix_of(entries, is_2d, true))
}

pub(crate) fn construct_matrix<'gc>(
    cx: &ApiCx<'_, 'gc>,
    init: &DomMatrixInitValue,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = matrix_from_init_value(init)?;
    Ok(cx.new_matrix_of(entries, is_2d, false))
}

pub(crate) fn read_only_matrix_from_matrix<'gc>(
    cx: &ApiCx<'_, 'gc>,
    other: &DOMMatrixInit,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = validate_and_fixup_matrix(other)?;
    Ok(cx.new_matrix_of(entries, is_2d, true))
}

pub(crate) fn matrix_from_matrix<'gc>(
    cx: &ApiCx<'_, 'gc>,
    other: &DOMMatrixInit,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = validate_and_fixup_matrix(other)?;
    Ok(cx.new_matrix_of(entries, is_2d, false))
}

pub(crate) fn read_only_matrix_from_float32_array<'gc>(
    cx: &ApiCx<'_, 'gc>,
    values: &[f64],
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = matrix_from_slice(values)?;
    Ok(cx.new_matrix_of(entries, is_2d, true))
}

pub(crate) fn matrix_from_float32_array<'gc>(
    cx: &ApiCx<'_, 'gc>,
    values: &[f64],
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = matrix_from_slice(values)?;
    Ok(cx.new_matrix_of(entries, is_2d, false))
}

pub(crate) fn read_only_matrix_from_float64_array<'gc>(
    cx: &ApiCx<'_, 'gc>,
    values: &[f64],
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = matrix_from_slice(values)?;
    Ok(cx.new_matrix_of(entries, is_2d, true))
}

pub(crate) fn matrix_from_float64_array<'gc>(
    cx: &ApiCx<'_, 'gc>,
    values: &[f64],
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = matrix_from_slice(values)?;
    Ok(cx.new_matrix_of(entries, is_2d, false))
}

macro_rules! matrix_2d_accessors {
    ($($get:ident, $set:ident, $index:literal;)*) => {
        $(
            pub(crate) fn $get<'gc>(
                cx: &ApiCx<'_, 'gc>,
                this: Gc<'gc, DomMatrix>,
            ) -> Result<f64, ApiError> {
                Ok(cx.matrix(this).0[$index])
            }

            pub(crate) fn $set<'gc>(
                cx: &ApiCx<'_, 'gc>,
                this: Gc<'gc, DomMatrix>,
                value: f64,
            ) -> Result<(), ApiError> {
                let (mut entries, is_2d) = cx.matrix(this);
                entries[$index] = value;
                cx.set_matrix(this, entries, is_2d);
                Ok(())
            }
        )*
    };
}

macro_rules! matrix_3d_accessors {
    ($($get:ident, $set:ident, $index:literal, $identity_val:literal;)*) => {
        $(
            pub(crate) fn $get<'gc>(
                cx: &ApiCx<'_, 'gc>,
                this: Gc<'gc, DomMatrix>,
            ) -> Result<f64, ApiError> {
                Ok(cx.matrix(this).0[$index])
            }

            pub(crate) fn $set<'gc>(
                cx: &ApiCx<'_, 'gc>,
                this: Gc<'gc, DomMatrix>,
                value: f64,
            ) -> Result<(), ApiError> {
                let (mut entries, mut is_2d) = cx.matrix(this);
                entries[$index] = value;
                if value != $identity_val {
                    is_2d = false;
                }
                cx.set_matrix(this, entries, is_2d);
                Ok(())
            }
        )*
    };
}

matrix_2d_accessors! {
    matrix_m11, set_matrix_m11, 0;
    matrix_m12, set_matrix_m12, 1;
    matrix_m21, set_matrix_m21, 4;
    matrix_m22, set_matrix_m22, 5;
    matrix_m41, set_matrix_m41, 12;
    matrix_m42, set_matrix_m42, 13;
}

matrix_3d_accessors! {
    matrix_m13, set_matrix_m13, 2, 0.0;
    matrix_m14, set_matrix_m14, 3, 0.0;
    matrix_m23, set_matrix_m23, 6, 0.0;
    matrix_m24, set_matrix_m24, 7, 0.0;
    matrix_m31, set_matrix_m31, 8, 0.0;
    matrix_m32, set_matrix_m32, 9, 0.0;
    matrix_m33, set_matrix_m33, 10, 1.0;
    matrix_m34, set_matrix_m34, 11, 0.0;
    matrix_m43, set_matrix_m43, 14, 0.0;
    matrix_m44, set_matrix_m44, 15, 1.0;
}

pub(crate) fn matrix_is_2d<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
) -> Result<bool, ApiError> {
    Ok(cx.matrix(this).1)
}

pub(crate) fn matrix_is_identity<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
) -> Result<bool, ApiError> {
    Ok(is_identity_entries(&cx.matrix(this).0))
}

fn is_identity_entries(m: &[f64; 16]) -> bool {
    m[0] == 1.0
        && m[1] == 0.0
        && m[2] == 0.0
        && m[3] == 0.0
        && m[4] == 0.0
        && m[5] == 1.0
        && m[6] == 0.0
        && m[7] == 0.0
        && m[8] == 0.0
        && m[9] == 0.0
        && m[10] == 1.0
        && m[11] == 0.0
        && m[12] == 0.0
        && m[13] == 0.0
        && m[14] == 0.0
        && m[15] == 1.0
}

// --- Pure 2D / 3D matrix math ---

fn multiply_entries(a: &[f64; 16], a_2d: bool, b: &[f64; 16], b_2d: bool) -> ([f64; 16], bool) {
    if a_2d && b_2d {
        let m11 = a[0] * b[0] + a[4] * b[1];
        let m12 = a[1] * b[0] + a[5] * b[1];
        let m21 = a[0] * b[4] + a[4] * b[5];
        let m22 = a[1] * b[4] + a[5] * b[5];
        let m41 = a[0] * b[12] + a[4] * b[13] + a[12];
        let m42 = a[1] * b[12] + a[5] * b[13] + a[13];
        return (matrix_2d_entries(m11, m12, m21, m22, m41, m42), true);
    }
    let mut out = [0.0; 16];
    for col in 0..4usize {
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "col is in 0..4 so col * 4 + 3 <= 15"
        )]
        let base = col * 4;
        let b0 = b[base];
        let b1 = b[base.saturating_add(1)];
        let b2 = b[base.saturating_add(2)];
        let b3 = b[base.saturating_add(3)];
        for row in 0..4usize {
            let idx = base.saturating_add(row);
            out[idx] = a[row] * b0
                + a[4usize.saturating_add(row)] * b1
                + a[8usize.saturating_add(row)] * b2
                + a[12usize.saturating_add(row)] * b3;
        }
    }
    (out, false)
}

fn apply_translate(
    entries: [f64; 16],
    is_2d: bool,
    tx: f64,
    ty: f64,
    tz: f64,
) -> ([f64; 16], bool) {
    let t_2d = tz == 0.0;
    let t = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, tx, ty, tz, 1.0,
    ];
    multiply_entries(&entries, is_2d, &t, t_2d)
}

fn apply_scale(
    entries: [f64; 16],
    is_2d: bool,
    [sx, sy, sz]: [f64; 3],
    [ox, oy, oz]: [f64; 3],
) -> ([f64; 16], bool) {
    let has_origin = ox != 0.0 || oy != 0.0 || oz != 0.0;
    let (entries, is_2d) = if has_origin {
        apply_translate(entries, is_2d, ox, oy, oz)
    } else {
        (entries, is_2d)
    };
    let s_2d = sz == 1.0;
    let s = [
        sx, 0.0, 0.0, 0.0, 0.0, sy, 0.0, 0.0, 0.0, 0.0, sz, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let (entries, is_2d) = multiply_entries(&entries, is_2d, &s, s_2d);
    if has_origin {
        apply_translate(entries, is_2d, -ox, -oy, -oz)
    } else {
        (entries, is_2d)
    }
}

fn apply_scale_3d(
    entries: [f64; 16],
    is_2d: bool,
    scale: f64,
    origin: [f64; 3],
) -> ([f64; 16], bool) {
    apply_scale(entries, is_2d, [scale, scale, scale], origin)
}

fn rotate_z_entries(degrees: f64) -> [f64; 16] {
    let (s, c) = sin_cos_degrees(degrees);
    matrix_2d_entries(c, s, -s, c, 0.0, 0.0)
}

fn rotate_y_entries(degrees: f64) -> [f64; 16] {
    let (s, c) = sin_cos_degrees(degrees);
    [
        c, 0.0, -s, 0.0, 0.0, 1.0, 0.0, 0.0, s, 0.0, c, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]
}

fn rotate_x_entries(degrees: f64) -> [f64; 16] {
    let (s, c) = sin_cos_degrees(degrees);
    [
        1.0, 0.0, 0.0, 0.0, 0.0, c, s, 0.0, 0.0, -s, c, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]
}

fn apply_rotate(
    mut entries: [f64; 16],
    mut is_2d: bool,
    rot_x: f64,
    rot_y: Option<f64>,
    rot_z: Option<f64>,
) -> ([f64; 16], bool) {
    let (rx, ry, rz) = if rot_y.is_none() && rot_z.is_none() {
        (0.0, 0.0, rot_x)
    } else {
        (rot_x, rot_y.unwrap_or(0.0), rot_z.unwrap_or(0.0))
    };
    if rx != 0.0 || ry != 0.0 {
        is_2d = false;
    }
    if rz != 0.0 {
        let r = rotate_z_entries(rz);
        (entries, is_2d) = multiply_entries(&entries, is_2d, &r, true);
    }
    if ry != 0.0 {
        let r = rotate_y_entries(ry);
        (entries, is_2d) = multiply_entries(&entries, is_2d, &r, false);
    }
    if rx != 0.0 {
        let r = rotate_x_entries(rx);
        (entries, is_2d) = multiply_entries(&entries, is_2d, &r, false);
    }
    (entries, is_2d)
}

fn apply_rotate_from_vector(entries: [f64; 16], is_2d: bool, x: f64, y: f64) -> ([f64; 16], bool) {
    if x == 0.0 && y == 0.0 {
        return (entries, is_2d);
    }
    let angle = y.atan2(x).to_degrees();
    let r = rotate_z_entries(angle);
    multiply_entries(&entries, is_2d, &r, true)
}

fn apply_rotate_axis_angle(
    entries: [f64; 16],
    mut is_2d: bool,
    x: f64,
    y: f64,
    z: f64,
    angle: f64,
) -> ([f64; 16], bool) {
    if x == 0.0 && y == 0.0 {
        if z == 0.0 || !z.is_finite() {
            return (entries, is_2d);
        }
        let signed = if z > 0.0 { angle } else { -angle };
        let r = rotate_z_entries(signed);
        return multiply_entries(&entries, is_2d, &r, true);
    }
    is_2d = false;
    let len_sq = x * x + y * y + z * z;
    if len_sq == 0.0 || !len_sq.is_finite() {
        return (entries, is_2d);
    }
    let len = len_sq.sqrt();
    let (nx, ny, nz) = (x / len, y / len, z / len);
    let (s, c) = sin_cos_degrees(angle);
    let t = 1.0 - c;
    let r = [
        c + nx * nx * t,
        nx * ny * t + nz * s,
        nx * nz * t - ny * s,
        0.0,
        nx * ny * t - nz * s,
        c + ny * ny * t,
        ny * nz * t + nx * s,
        0.0,
        nx * nz * t + ny * s,
        ny * nz * t - nx * s,
        c + nz * nz * t,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
    ];
    multiply_entries(&entries, false, &r, false)
}

fn apply_skew_x(entries: [f64; 16], is_2d: bool, sx: f64) -> ([f64; 16], bool) {
    if sx == 0.0 {
        return (entries, is_2d);
    }
    let t = sx.to_radians().tan();
    let s = matrix_2d_entries(1.0, 0.0, t, 1.0, 0.0, 0.0);
    multiply_entries(&entries, is_2d, &s, true)
}

fn apply_skew_y(entries: [f64; 16], is_2d: bool, sy: f64) -> ([f64; 16], bool) {
    if sy == 0.0 {
        return (entries, is_2d);
    }
    let t = sy.to_radians().tan();
    let s = matrix_2d_entries(1.0, t, 0.0, 1.0, 0.0, 0.0);
    multiply_entries(&entries, is_2d, &s, true)
}

fn apply_invert(m: [f64; 16], is_2d: bool) -> ([f64; 16], bool) {
    if is_2d {
        let a = m[0];
        let b = m[1];
        let c = m[4];
        let d = m[5];
        let e = m[12];
        let f = m[13];
        let det = a * d - b * c;
        if det == 0.0 || !det.is_finite() {
            return ([f64::NAN; 16], false);
        }
        let inv_a = d / det;
        let inv_b = -b / det;
        let inv_c = -c / det;
        let inv_d = a / det;
        let inv_e = (c * f - d * e) / det;
        let inv_f = (b * e - a * f) / det;
        if !inv_a.is_finite()
            || !inv_b.is_finite()
            || !inv_c.is_finite()
            || !inv_d.is_finite()
            || !inv_e.is_finite()
            || !inv_f.is_finite()
        {
            return ([f64::NAN; 16], false);
        }
        return (
            matrix_2d_entries(inv_a, inv_b, inv_c, inv_d, inv_e, inv_f),
            true,
        );
    }

    // 4×4 inverse via 2×2 Laplace expansion (column-major).
    let s0 = m[0] * m[5] - m[4] * m[1];
    let s1 = m[0] * m[9] - m[8] * m[1];
    let s2 = m[0] * m[13] - m[12] * m[1];
    let s3 = m[4] * m[9] - m[8] * m[5];
    let s4 = m[4] * m[13] - m[12] * m[5];
    let s5 = m[8] * m[13] - m[12] * m[9];

    let c5 = m[10] * m[15] - m[14] * m[11];
    let c4 = m[6] * m[15] - m[14] * m[7];
    let c3 = m[6] * m[11] - m[10] * m[7];
    let c2 = m[2] * m[15] - m[14] * m[3];
    let c1 = m[2] * m[11] - m[10] * m[3];
    let c0 = m[2] * m[7] - m[6] * m[3];

    let det = s0 * c5 - s1 * c4 + s2 * c3 + s3 * c2 - s4 * c1 + s5 * c0;
    if det == 0.0 || !det.is_finite() {
        return ([f64::NAN; 16], false);
    }
    let inv_det = 1.0 / det;
    let out = [
        (m[5] * c5 - m[9] * c4 + m[13] * c3) * inv_det,
        (-m[1] * c5 + m[9] * c2 - m[13] * c1) * inv_det,
        (m[1] * c4 - m[5] * c2 + m[13] * c0) * inv_det,
        (-m[1] * c3 + m[5] * c1 - m[9] * c0) * inv_det,
        (-m[4] * c5 + m[8] * c4 - m[12] * c3) * inv_det,
        (m[0] * c5 - m[8] * c2 + m[12] * c1) * inv_det,
        (-m[0] * c4 + m[4] * c2 - m[12] * c0) * inv_det,
        (m[0] * c3 - m[4] * c1 + m[8] * c0) * inv_det,
        (m[7] * s5 - m[11] * s4 + m[15] * s3) * inv_det,
        (-m[3] * s5 + m[11] * s2 - m[15] * s1) * inv_det,
        (m[3] * s4 - m[7] * s2 + m[15] * s0) * inv_det,
        (-m[3] * s3 + m[7] * s1 - m[11] * s0) * inv_det,
        (-m[6] * s5 + m[10] * s4 - m[14] * s3) * inv_det,
        (m[2] * s5 - m[10] * s2 + m[14] * s1) * inv_det,
        (-m[2] * s4 + m[6] * s2 - m[14] * s0) * inv_det,
        (m[2] * s3 - m[6] * s1 + m[10] * s0) * inv_det,
    ];
    if !out.iter().all(|v| v.is_finite()) {
        return ([f64::NAN; 16], false);
    }
    (out, false)
}

fn transform_point_4x4(m: &[f64; 16], [x, y, z, w]: [f64; 4]) -> [f64; 4] {
    [
        x * m[0] + y * m[4] + z * m[8] + w * m[12],
        x * m[1] + y * m[5] + z * m[9] + w * m[13],
        x * m[2] + y * m[6] + z * m[10] + w * m[14],
        x * m[3] + y * m[7] + z * m[11] + w * m[15],
    ]
}

// --- Immutable DOMMatrixReadOnly methods (return fresh mutable DOMMatrix) ---

pub(crate) fn matrix_translate<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    tx: Option<f64>,
    ty: Option<f64>,
    tz: Option<f64>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) = apply_translate(
        entries,
        is_2d,
        tx.unwrap_or(0.0),
        ty.unwrap_or(0.0),
        tz.unwrap_or(0.0),
    );
    Ok(cx.new_matrix_of(entries, is_2d, false))
}

#[expect(
    clippy::too_many_arguments,
    reason = "WebIDL `DOMMatrixReadOnly.scale(scaleX, scaleY, scaleZ, originX, originY, originZ)`"
)]
pub(crate) fn matrix_scale<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    scale_x: Option<f64>,
    scale_y: Option<f64>,
    scale_z: Option<f64>,
    origin_x: Option<f64>,
    origin_y: Option<f64>,
    origin_z: Option<f64>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let sx = scale_x.unwrap_or(1.0);
    let sy = scale_y.unwrap_or(sx);
    let (entries, is_2d) = apply_scale(
        entries,
        is_2d,
        [sx, sy, scale_z.unwrap_or(1.0)],
        [
            origin_x.unwrap_or(0.0),
            origin_y.unwrap_or(0.0),
            origin_z.unwrap_or(0.0),
        ],
    );
    Ok(cx.new_matrix_of(entries, is_2d, false))
}

pub(crate) fn matrix_scale_non_uniform<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    scale_x: Option<f64>,
    scale_y: Option<f64>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) = apply_scale(
        entries,
        is_2d,
        [scale_x.unwrap_or(1.0), scale_y.unwrap_or(1.0), 1.0],
        [0.0, 0.0, 0.0],
    );
    Ok(cx.new_matrix_of(entries, is_2d, false))
}

pub(crate) fn matrix_scale_3d<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    scale: Option<f64>,
    origin_x: Option<f64>,
    origin_y: Option<f64>,
    origin_z: Option<f64>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) = apply_scale_3d(
        entries,
        is_2d,
        scale.unwrap_or(1.0),
        [
            origin_x.unwrap_or(0.0),
            origin_y.unwrap_or(0.0),
            origin_z.unwrap_or(0.0),
        ],
    );
    Ok(cx.new_matrix_of(entries, is_2d, false))
}

pub(crate) fn matrix_rotate<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    rot_x: Option<f64>,
    rot_y: Option<f64>,
    rot_z: Option<f64>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) = apply_rotate(entries, is_2d, rot_x.unwrap_or(0.0), rot_y, rot_z);
    Ok(cx.new_matrix_of(entries, is_2d, false))
}

pub(crate) fn matrix_rotate_from_vector<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    x: Option<f64>,
    y: Option<f64>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) =
        apply_rotate_from_vector(entries, is_2d, x.unwrap_or(0.0), y.unwrap_or(0.0));
    Ok(cx.new_matrix_of(entries, is_2d, false))
}

pub(crate) fn matrix_rotate_axis_angle<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    x: Option<f64>,
    y: Option<f64>,
    z: Option<f64>,
    angle: Option<f64>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) = apply_rotate_axis_angle(
        entries,
        is_2d,
        x.unwrap_or(0.0),
        y.unwrap_or(0.0),
        z.unwrap_or(0.0),
        angle.unwrap_or(0.0),
    );
    Ok(cx.new_matrix_of(entries, is_2d, false))
}

pub(crate) fn matrix_skew_x<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    sx: Option<f64>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) = apply_skew_x(entries, is_2d, sx.unwrap_or(0.0));
    Ok(cx.new_matrix_of(entries, is_2d, false))
}

pub(crate) fn matrix_skew_y<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    sy: Option<f64>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) = apply_skew_y(entries, is_2d, sy.unwrap_or(0.0));
    Ok(cx.new_matrix_of(entries, is_2d, false))
}

pub(crate) fn matrix_multiply<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    other: &DOMMatrixInit,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (other_entries, other_2d) = validate_and_fixup_matrix(other)?;
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) = multiply_entries(&entries, is_2d, &other_entries, other_2d);
    Ok(cx.new_matrix_of(entries, is_2d, false))
}

pub(crate) fn matrix_flip_x<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let flip = matrix_2d_entries(-1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
    let (entries, is_2d) = multiply_entries(&entries, is_2d, &flip, true);
    Ok(cx.new_matrix_of(entries, is_2d, false))
}

pub(crate) fn matrix_flip_y<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let flip = matrix_2d_entries(1.0, 0.0, 0.0, -1.0, 0.0, 0.0);
    let (entries, is_2d) = multiply_entries(&entries, is_2d, &flip, true);
    Ok(cx.new_matrix_of(entries, is_2d, false))
}

pub(crate) fn matrix_inverse<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) = apply_invert(entries, is_2d);
    Ok(cx.new_matrix_of(entries, is_2d, false))
}

pub(crate) fn matrix_transform_point<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    point: &DOMPointInit,
) -> Result<Gc<'gc, DomPoint>, ApiError> {
    let (entries, _) = cx.matrix(this);
    Ok(cx.new_point_of(
        transform_point_4x4(&entries, point_init_values(point)),
        false,
    ))
}

pub(crate) fn matrix_to_float32_array<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
) -> Result<[f32; 16], ApiError> {
    let (entries, _) = cx.matrix(this);
    Ok(entries.map(base::numerics::f32_from_f64))
}

pub(crate) fn matrix_to_float64_array<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
) -> Result<[f64; 16], ApiError> {
    Ok(cx.matrix(this).0)
}

// --- Mutable DOMMatrix `*Self` methods (mutate in place and return `this`) ---

pub(crate) fn matrix_multiply_self<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    other: &DOMMatrixInit,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (other_entries, other_2d) = validate_and_fixup_matrix(other)?;
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) = multiply_entries(&entries, is_2d, &other_entries, other_2d);
    cx.set_matrix(this, entries, is_2d);
    Ok(this)
}

pub(crate) fn matrix_pre_multiply_self<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    other: &DOMMatrixInit,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (other_entries, other_2d) = validate_and_fixup_matrix(other)?;
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) = multiply_entries(&other_entries, other_2d, &entries, is_2d);
    cx.set_matrix(this, entries, is_2d);
    Ok(this)
}

pub(crate) fn matrix_translate_self<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    tx: Option<f64>,
    ty: Option<f64>,
    tz: Option<f64>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) = apply_translate(
        entries,
        is_2d,
        tx.unwrap_or(0.0),
        ty.unwrap_or(0.0),
        tz.unwrap_or(0.0),
    );
    cx.set_matrix(this, entries, is_2d);
    Ok(this)
}

#[expect(
    clippy::too_many_arguments,
    reason = "WebIDL `DOMMatrix.scaleSelf(scaleX, scaleY, scaleZ, originX, originY, originZ)`"
)]
pub(crate) fn matrix_scale_self<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    scale_x: Option<f64>,
    scale_y: Option<f64>,
    scale_z: Option<f64>,
    origin_x: Option<f64>,
    origin_y: Option<f64>,
    origin_z: Option<f64>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let sx = scale_x.unwrap_or(1.0);
    let sy = scale_y.unwrap_or(sx);
    let (entries, is_2d) = apply_scale(
        entries,
        is_2d,
        [sx, sy, scale_z.unwrap_or(1.0)],
        [
            origin_x.unwrap_or(0.0),
            origin_y.unwrap_or(0.0),
            origin_z.unwrap_or(0.0),
        ],
    );
    cx.set_matrix(this, entries, is_2d);
    Ok(this)
}

pub(crate) fn matrix_scale_3d_self<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    scale: Option<f64>,
    origin_x: Option<f64>,
    origin_y: Option<f64>,
    origin_z: Option<f64>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) = apply_scale_3d(
        entries,
        is_2d,
        scale.unwrap_or(1.0),
        [
            origin_x.unwrap_or(0.0),
            origin_y.unwrap_or(0.0),
            origin_z.unwrap_or(0.0),
        ],
    );
    cx.set_matrix(this, entries, is_2d);
    Ok(this)
}

pub(crate) fn matrix_rotate_self<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    rot_x: Option<f64>,
    rot_y: Option<f64>,
    rot_z: Option<f64>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) = apply_rotate(entries, is_2d, rot_x.unwrap_or(0.0), rot_y, rot_z);
    cx.set_matrix(this, entries, is_2d);
    Ok(this)
}

pub(crate) fn matrix_rotate_from_vector_self<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    x: Option<f64>,
    y: Option<f64>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) =
        apply_rotate_from_vector(entries, is_2d, x.unwrap_or(0.0), y.unwrap_or(0.0));
    cx.set_matrix(this, entries, is_2d);
    Ok(this)
}

pub(crate) fn matrix_rotate_axis_angle_self<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    x: Option<f64>,
    y: Option<f64>,
    z: Option<f64>,
    angle: Option<f64>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) = apply_rotate_axis_angle(
        entries,
        is_2d,
        x.unwrap_or(0.0),
        y.unwrap_or(0.0),
        z.unwrap_or(0.0),
        angle.unwrap_or(0.0),
    );
    cx.set_matrix(this, entries, is_2d);
    Ok(this)
}

pub(crate) fn matrix_skew_x_self<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    sx: Option<f64>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) = apply_skew_x(entries, is_2d, sx.unwrap_or(0.0));
    cx.set_matrix(this, entries, is_2d);
    Ok(this)
}

pub(crate) fn matrix_skew_y_self<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    sy: Option<f64>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) = apply_skew_y(entries, is_2d, sy.unwrap_or(0.0));
    cx.set_matrix(this, entries, is_2d);
    Ok(this)
}

pub(crate) fn matrix_invert_self<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = cx.matrix(this);
    let (entries, is_2d) = apply_invert(entries, is_2d);
    cx.set_matrix(this, entries, is_2d);
    Ok(this)
}

pub(crate) fn matrix_set_matrix_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
    transform_list: &str,
) -> Result<Gc<'gc, DomMatrix>, ApiError> {
    let (entries, is_2d) = parse_transform_string(transform_list)?;
    cx.set_matrix(this, entries, is_2d);
    Ok(this)
}

pub(crate) fn matrix_to_json<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
) -> Result<Vec<(&'static str, DictValue)>, ApiError> {
    let (m, is_2d) = cx.matrix(this);
    let is_identity = is_identity_entries(&m);
    Ok(vec![
        ("a", DictValue::Number(m[0])),
        ("b", DictValue::Number(m[1])),
        ("c", DictValue::Number(m[4])),
        ("d", DictValue::Number(m[5])),
        ("e", DictValue::Number(m[12])),
        ("f", DictValue::Number(m[13])),
        ("m11", DictValue::Number(m[0])),
        ("m12", DictValue::Number(m[1])),
        ("m13", DictValue::Number(m[2])),
        ("m14", DictValue::Number(m[3])),
        ("m21", DictValue::Number(m[4])),
        ("m22", DictValue::Number(m[5])),
        ("m23", DictValue::Number(m[6])),
        ("m24", DictValue::Number(m[7])),
        ("m31", DictValue::Number(m[8])),
        ("m32", DictValue::Number(m[9])),
        ("m33", DictValue::Number(m[10])),
        ("m34", DictValue::Number(m[11])),
        ("m41", DictValue::Number(m[12])),
        ("m42", DictValue::Number(m[13])),
        ("m43", DictValue::Number(m[14])),
        ("m44", DictValue::Number(m[15])),
        ("is2D", DictValue::Bool(is_2d)),
        ("isIdentity", DictValue::Bool(is_identity)),
    ])
}

/// `[Exposed=Window] stringifier` (Geometry §3.2): formats as `matrix(...)` or
/// `matrix3d(...)` using ECMAScript `Number::toString` decimal serialization,
/// throwing `InvalidStateError` if any serialized entry is non-finite.
pub(crate) fn matrix_to_string<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomMatrix>,
) -> Result<DomStr<'gc>, ApiError> {
    let (m, is_2d) = cx.matrix(this);
    let mut out = String::new();
    if is_2d {
        let vals = [m[0], m[1], m[4], m[5], m[12], m[13]];
        if vals.iter().any(|v| !v.is_finite()) {
            return Err(ApiError::Dom(DomException {
                name: ExceptionName::InvalidState,
                message: "DOMMatrix contains non-finite values and cannot be serialized."
                    .to_owned(),
            }));
        }
        out.push_str("matrix(");
        for (i, v) in vals.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            push_es_number(&mut out, *v);
        }
        out.push(')');
    } else {
        if m.iter().any(|v| !v.is_finite()) {
            return Err(ApiError::Dom(DomException {
                name: ExceptionName::InvalidState,
                message: "DOMMatrix contains non-finite values and cannot be serialized."
                    .to_owned(),
            }));
        }
        out.push_str("matrix3d(");
        for (i, v) in m.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            push_es_number(&mut out, *v);
        }
        out.push(')');
    }
    Ok(DomStr::Owned(out.into()))
}

/// Formats a finite `f64` identically to ECMAScript §6.1.6.1.20
/// `Number::toString(x, 10)` using Rust's shortest round-trip `{:e}` digits.
pub(crate) fn push_es_number(out: &mut String, value: f64) {
    debug_assert!(value.is_finite());
    if value == 0.0 {
        out.push('0');
        return;
    }
    let abs = if value.is_sign_negative() {
        out.push('-');
        -value
    } else {
        value
    };
    let sci = format!("{abs:e}");
    let Some((mantissa, exp_str)) = sci.split_once('e') else {
        out.push_str(&sci);
        return;
    };
    let Ok(exp) = exp_str.parse::<i32>() else {
        out.push_str(&sci);
        return;
    };
    // Significant digits `s` (length `k`), with decimal point after `n = exp + 1` digits.
    let mut digits = String::with_capacity(mantissa.len());
    for byte in mantissa.bytes() {
        if byte != b'.' {
            digits.push(char::from(byte));
        }
    }
    let k = i32::try_from(digits.len()).unwrap_or(1);
    let n = exp.saturating_add(1);
    if k <= n && n <= 21 {
        out.push_str(&digits);
        let zeros = usize::try_from(n.saturating_sub(k)).unwrap_or(0);
        for _ in 0..zeros {
            out.push('0');
        }
    } else if 0 < n && n <= 21 {
        let split = usize::try_from(n).unwrap_or(0);
        out.push_str(&digits[..split]);
        out.push('.');
        out.push_str(&digits[split..]);
    } else if -6 < n && n <= 0 {
        out.push_str("0.");
        let zeros = usize::try_from(0i32.saturating_sub(n)).unwrap_or(0);
        for _ in 0..zeros {
            out.push('0');
        }
        out.push_str(&digits);
    } else {
        // Exponential notation (`e+...` or `e-...`).
        out.push_str(&digits[..1]);
        if k > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        if exp >= 0 {
            out.push('+');
        }
        let _ = std::fmt::Write::write_fmt(out, format_args!("{exp}"));
    }
}

#[cfg(test)]
mod tests {
    use super::push_es_number;

    fn fmt(v: f64) -> String {
        let mut s = String::new();
        push_es_number(&mut s, v);
        s
    }

    #[test]
    fn es_number_to_string_matches_wpt_precision_cases() {
        assert_eq!(fmt(0.0), "0");
        assert_eq!(fmt(-0.0), "0");
        assert_eq!(fmt(1.0), "1");
        assert_eq!(fmt(-42.5), "-42.5");
        assert_eq!(fmt(1.0 / 3.0), "0.3333333333333333");
        assert_eq!(fmt(1.0 / 300_000.0), "0.0000033333333333333333");
        assert_eq!(fmt(1.0 / 300_000_000.0), "3.3333333333333334e-9");
        assert_eq!(fmt(100_000.0 + 1.0 / 3.0), "100000.33333333333");
        assert_eq!(
            fmt(f64::from(1u32 << 30) * f64::from(1u32 << 23) + 2.0),
            "9007199254740994"
        );
        assert_eq!(fmt(f64::MAX), "1.7976931348623157e+308");
        assert_eq!(fmt(f64::from_bits(1)), "5e-324");
        assert_eq!(fmt(1e20), "100000000000000000000");
        assert_eq!(fmt(1e21), "1e+21");
        assert_eq!(fmt(1e-6), "0.000001");
        assert_eq!(fmt(1e-7), "1e-7");
    }
}
