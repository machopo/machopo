//! 4×4 double-precision homogeneous transformation matrix (`gfx::Transform` /
//! `gfx::Matrix44`) and CSS Transforms Level 2 matrix decomposition and
//! quaternion interpolation (`gfx::DecomposedTransform`).
//!
//! Stored in column-major order matching CSS `matrix3d(m11, m12, ..., m44)`:
//! `m[col * 4 + row]`. A column vector `(x, y, z, w)^T` maps to:
//! - `x' = m[0]*x + m[4]*y + m[8]*z  + m[12]*w`
//! - `y' = m[1]*x + m[5]*y + m[9]*z  + m[13]*w`
//! - `z' = m[2]*x + m[6]*y + m[10]*z + m[14]*w`
//! - `w' = m[3]*x + m[7]*y + m[11]*z + m[15]*w`

use base::numerics::f32_from_f64;
use serde::{Deserialize, Serialize};

use crate::{Affine, PointF, RectF, Vector2dF, sin_cos_degrees};

/// Near-plane clipping threshold for homogeneous `w` when projecting quads
/// or bounding boxes (`cc::MathUtil` near-plane epsilon, matching Viz's
/// `f32` clip-space margin).
pub const NEAR_W_EPS: f64 = 1e-4;

/// A 4×4 column-major `f64` transformation matrix (`gfx::Transform`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Transform(pub [f64; 16]);

impl Transform {
    #[rustfmt::skip]
    pub const IDENTITY: Self = Self([
        1.0, 0.0, 0.0, 0.0,
        0.0, 1.0, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        0.0, 0.0, 0.0, 1.0,
    ]);

    /// Entry at `(row, col)` (0-based, matching Chromium's `rc(row, col)`).
    #[inline]
    pub const fn rc(&self, row: usize, col: usize) -> f64 {
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "row and col are matrix indices in 0..4"
        )]
        let index = col * 4 + row;
        self.0[index]
    }

    /// Promotes a 2D affine matrix `matrix(a, b, c, d, e, f)` to 4×4.
    pub fn from_2d(t: Affine) -> Self {
        let [a, b, c, d, e, f] = t.0.map(f64::from);
        Self([
            a, b, 0.0, 0.0, c, d, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, e, f, 0.0, 1.0,
        ])
    }

    /// 2D affine matrix constructed directly in `f64` (`matrix(a, b, c, d, e, f)`).
    pub const fn from_2d_f64(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Self {
        Self([
            a, b, 0.0, 0.0, c, d, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, e, f, 0.0, 1.0,
        ])
    }

    pub const fn translate(x: f64, y: f64) -> Self {
        Self::translate_3d(x, y, 0.0)
    }

    pub const fn translate_3d(x: f64, y: f64, z: f64) -> Self {
        Self([
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, x, y, z, 1.0,
        ])
    }

    pub const fn scale(x: f64, y: f64) -> Self {
        Self::scale_3d(x, y, 1.0)
    }

    pub const fn scale_3d(x: f64, y: f64, z: f64) -> Self {
        Self([
            x, 0.0, 0.0, 0.0, 0.0, y, 0.0, 0.0, 0.0, 0.0, z, 0.0, 0.0, 0.0, 0.0, 1.0,
        ])
    }

    /// Rotation around the X axis by `degrees` (exact at quarter turns).
    pub fn rotate_x(degrees: f64) -> Self {
        let (s, c) = sin_cos_degrees(degrees);
        Self([
            1.0, 0.0, 0.0, 0.0, 0.0, c, s, 0.0, 0.0, -s, c, 0.0, 0.0, 0.0, 0.0, 1.0,
        ])
    }

    /// Rotation around the Y axis by `degrees` (exact at quarter turns).
    pub fn rotate_y(degrees: f64) -> Self {
        let (s, c) = sin_cos_degrees(degrees);
        Self([
            c, 0.0, -s, 0.0, 0.0, 1.0, 0.0, 0.0, s, 0.0, c, 0.0, 0.0, 0.0, 0.0, 1.0,
        ])
    }

    /// Rotation around the Z axis by `degrees`, clockwise on screen (y down),
    /// exact at quarter turns (`gfx::Transform::Rotate`).
    pub fn rotate(degrees: f64) -> Self {
        Self::rotate_z(degrees)
    }

    /// Rotation around the Z axis by `degrees`, clockwise on screen (y down),
    /// exact at quarter turns.
    pub fn rotate_z(degrees: f64) -> Self {
        let (s, c) = sin_cos_degrees(degrees);
        Self([
            c, s, 0.0, 0.0, -s, c, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ])
    }

    /// Rotation around `(x, y, z)` by `degrees` (css-transforms 2 §2.1).
    /// A zero or non-finite direction vector produces the identity matrix.
    pub fn rotate_3d(x: f64, y: f64, z: f64, degrees: f64) -> Self {
        let len_sq = x * x + y * y + z * z;
        if len_sq == 0.0 || !len_sq.is_finite() {
            return Self::IDENTITY;
        }
        let len = len_sq.sqrt();
        let (nx, ny, nz) = (x / len, y / len, z / len);
        let (s, c) = sin_cos_degrees(degrees);
        let t = 1.0 - c;
        Self([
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
        ])
    }

    /// 2D skew by `x` and `y` degrees (css-transforms 1: `skew(x, y)`).
    pub fn skew(x_degrees: f64, y_degrees: f64) -> Self {
        let tx = x_degrees.to_radians().tan();
        let ty = y_degrees.to_radians().tan();
        Self::from_2d_f64(1.0, ty, tx, 1.0, 0.0, 0.0)
    }

    /// Perspective projection matrix with distance `d` (css-transforms 2 §2.1):
    /// `m34 = -1 / d`. Non-positive or infinite `d` yields the identity matrix
    /// (CSS `perspective: none` / `perspective(none)`).
    pub fn perspective(d: f64) -> Self {
        if d <= 0.0 || !d.is_finite() {
            return Self::IDENTITY;
        }
        Self([
            1.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            -1.0 / d,
            0.0,
            0.0,
            0.0,
            1.0,
        ])
    }

    pub fn is_identity(&self) -> bool {
        *self == Self::IDENTITY
    }

    /// Whether this matrix is a pure 2D affine transform (`gfx::Transform::Is2dTransform`),
    /// i.e. serializable as CSS `matrix(a, b, c, d, e, f)` rather than `matrix3d(...)`.
    pub fn is_2d(&self) -> bool {
        let m = &self.0;
        m[2] == 0.0
            && m[3] == 0.0
            && m[6] == 0.0
            && m[7] == 0.0
            && m[8] == 0.0
            && m[9] == 0.0
            && m[10] == 1.0
            && m[11] == 0.0
            && m[14] == 0.0
            && m[15] == 1.0
    }

    /// Whether the bottom row differs from `[0, 0, 0, 1]` (`gfx::Transform::HasPerspective`).
    pub fn has_perspective(&self) -> bool {
        let m = &self.0;
        m[3] != 0.0 || m[7] != 0.0 || m[11] != 0.0 || m[15] != 1.0
    }

    /// Whether all 16 entries are finite.
    pub fn is_finite(&self) -> bool {
        self.0.iter().all(|v| v.is_finite())
    }

    /// Whether projecting points on the `z = 0` plane produces an exact 2D
    /// affine map (no x/y perspective distortion and strictly positive `w`).
    /// When `Some`, `vello_cpu` renders the exact same pixels as a 4×4 quad.
    pub fn to_2d_affine(&self) -> Option<Affine> {
        let m = &self.0;
        if m[3] != 0.0 || m[7] != 0.0 || m[15] <= 0.0 || !m[15].is_finite() {
            return None;
        }
        let inv_w = if m[15] == 1.0 { 1.0 } else { 1.0 / m[15] };
        let max = f64::from(f32::MAX);
        let to_f32 = |v: f64| {
            let scaled = v * inv_w;
            if scaled.is_finite() {
                f32_from_f64(scaled.clamp(-max, max))
            } else {
                f32_from_f64(scaled)
            }
        };
        Some(Affine([
            to_f32(m[0]),
            to_f32(m[1]),
            to_f32(m[4]),
            to_f32(m[5]),
            to_f32(m[12]),
            to_f32(m[13]),
        ]))
    }

    /// The six 2D entries `[a, b, c, d, e, f]` in `f64` for `is_2d()` matrices.
    pub fn to_2d_f64(&self) -> [f64; 6] {
        let m = &self.0;
        [m[0], m[1], m[4], m[5], m[12], m[13]]
    }

    /// Projects the transform onto the `z = 0` plane (`gfx::Transform::Flatten`),
    /// decoupling a child's `z` coordinate from the parent's `(x, y, w)` while
    /// preserving invertibility and the child's local `z` orientation.
    pub fn flatten(&self) -> Self {
        let mut m = self.0;
        // Row 2 = [0, 0, 1, 0], Col 2 = [0, 0, 1, 0].
        m[2] = 0.0;
        m[6] = 0.0;
        m[8] = 0.0;
        m[9] = 0.0;
        m[10] = 1.0;
        m[11] = 0.0;
        m[14] = 0.0;
        Self(m)
    }

    /// Whether [`Self::flatten`] leaves this as it is: its third row and
    /// column are `[0, 0, 1, 0]` (`gfx::Transform::IsFlat`).
    pub fn is_flat(&self) -> bool {
        let m = &self.0;
        m[2] == 0.0
            && m[6] == 0.0
            && m[8] == 0.0
            && m[9] == 0.0
            && m[10] == 1.0
            && m[11] == 0.0
            && m[14] == 0.0
    }

    /// `self` after a 2D translation by `(x, y)`, as
    /// `self.then(&Transform::translate(x, y))` but only the last column
    /// worked out, by eight multiplications for [`Self::then`]'s 64
    /// (`gfx::Transform::Translate`, `Matrix44::PreTranslate`). The same
    /// but for the sign of a zero, and where `self` has an entry that is
    /// not finite, which the product spreads to its column as NaN.
    pub fn then_translate(&self, x: f64, y: f64) -> Self {
        let mut m = self.0;
        m[12] += m[0] * x + m[4] * y;
        m[13] += m[1] * x + m[5] * y;
        m[14] += m[2] * x + m[6] * y;
        m[15] += m[3] * x + m[7] * y;
        Self(m)
    }

    /// `self` followed by a 2D translation by `(x, y)`, as
    /// `Transform::translate(x, y).then(self)` but only the first two rows
    /// worked out, by eight multiplications (`gfx::Transform::PostTranslate`).
    /// The same but for the sign of a zero, and where `self` has an entry
    /// that is not finite.
    pub fn translated(&self, x: f64, y: f64) -> Self {
        let mut m = self.0;
        m[0] += x * m[3];
        m[1] += y * m[3];
        m[4] += x * m[7];
        m[5] += y * m[7];
        m[8] += x * m[11];
        m[9] += y * m[11];
        m[12] += x * m[15];
        m[13] += y * m[15];
        Self(m)
    }

    /// The 2D offset if this is a pure 2D translation.
    pub fn as_translation(&self) -> Option<PointF> {
        self.to_2d_translation()
            .map(|[x, y]| PointF::new(f32_from_f64(x), f32_from_f64(y)))
    }

    /// The 2D offset, unrounded, if this is the identity or a pure 2D
    /// translation (Chromium's `gfx::Transform::IsIdentityOr2dTranslation`
    /// and `To2dTranslation`).
    pub fn to_2d_translation(&self) -> Option<[f64; 2]> {
        let m = &self.0;
        (self.is_2d() && m[0] == 1.0 && m[1] == 0.0 && m[4] == 0.0 && m[5] == 1.0)
            .then_some([m[12], m[13]])
    }

    /// Whether a 2D rect on `z = 0` stays axis-aligned after mapping
    /// (`gfx::Transform::Preserves2dAxisAlignment`).
    pub fn preserves_2d_axis_alignment(&self) -> bool {
        if self.has_perspective() {
            return false;
        }
        let m = &self.0;
        (m[1] == 0.0 && m[4] == 0.0) || (m[0] == 0.0 && m[5] == 0.0)
    }

    /// `self` after `inner` (`self * inner`): maps a point through `inner`, then `self`.
    pub fn then(&self, inner: &Self) -> Self {
        if self.is_identity() {
            return *inner;
        }
        if inner.is_identity() {
            return *self;
        }
        let a = &self.0;
        let b = &inner.0;
        let mut out = [0.0; 16];
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "col and row are in 0..4, so col * 4 + row < 16"
        )]
        for col in 0..4 {
            let b0 = b[col * 4];
            let b1 = b[col * 4 + 1];
            let b2 = b[col * 4 + 2];
            let b3 = b[col * 4 + 3];
            for row in 0..4 {
                out[col * 4 + row] =
                    a[row] * b0 + a[4 + row] * b1 + a[8 + row] * b2 + a[12 + row] * b3;
            }
        }
        Self(out)
    }

    /// Matrix transpose.
    pub fn transpose(&self) -> Self {
        let m = &self.0;
        Self([
            m[0], m[4], m[8], m[12], m[1], m[5], m[9], m[13], m[2], m[6], m[10], m[14], m[3], m[7],
            m[11], m[15],
        ])
    }

    /// 3×3 determinant of the homography formed by dropping row 2 and column 2
    /// (`cofactor(2, 2)` of the 4×4 matrix).
    fn cofactor_22(&self) -> f64 {
        let m = &self.0;
        // | m[0] m[4] m[12] |
        // | m[1] m[5] m[13] |
        // | m[3] m[7] m[15] |
        m[0] * (m[5] * m[15] - m[13] * m[7]) - m[4] * (m[1] * m[15] - m[13] * m[3])
            + m[12] * (m[1] * m[7] - m[5] * m[3])
    }

    /// Determinant of the 4×4 matrix.
    pub fn determinant(&self) -> f64 {
        let m = &self.0;
        let s0 = m[0] * m[5] - m[1] * m[4];
        let s1 = m[0] * m[6] - m[2] * m[4];
        let s2 = m[0] * m[7] - m[3] * m[4];
        let s3 = m[1] * m[6] - m[2] * m[5];
        let s4 = m[1] * m[7] - m[3] * m[5];
        let s5 = m[2] * m[7] - m[3] * m[6];

        let c5 = m[10] * m[15] - m[11] * m[14];
        let c4 = m[9] * m[15] - m[11] * m[13];
        let c3 = m[9] * m[14] - m[10] * m[13];
        let c2 = m[8] * m[15] - m[11] * m[12];
        let c1 = m[8] * m[14] - m[10] * m[12];
        let c0 = m[8] * m[13] - m[9] * m[12];

        s0 * c5 - s1 * c4 + s2 * c3 + s3 * c2 - s4 * c1 + s5 * c0
    }

    pub fn is_invertible(&self) -> bool {
        let det = self.determinant();
        det != 0.0 && det.is_finite()
    }

    /// Whether the 3×3 homography mapping the local `z = 0` plane to screen
    /// `(x, y, w)` is invertible (nonzero finite `cofactor(2, 2)`).
    ///
    /// Unlike [`Self::is_invertible`], this stays `true` for transforms such as
    /// `scaleZ(0)` that collapse `z` while leaving the `z = 0` plane intact,
    /// and returns `false` for edge-on planes such as `rotateY(90deg)`.
    pub fn has_invertible_2d_projection(&self) -> bool {
        let det = self.cofactor_22();
        det != 0.0 && det.is_finite()
    }

    /// Exact 4×4 representation of the inverse 3×3 homography mapping target
    /// screen points `(x, y, 0, 1)` back onto this transform's `z = 0` plane.
    ///
    /// Equivalent to `self.flatten().inverse()`: unlike `self.inverse()`, it
    /// performs ray-plane intersection onto `z = 0` rather than `z_parent = 0`,
    /// handles `scaleZ(0)` cleanly, and composes associatively across nested
    /// flattened surfaces.
    pub fn inverse_2d_projection(&self) -> Option<Self> {
        self.flatten().inverse()
    }

    /// Full 4×4 inverse using Laplace 2×2 sub-determinants (`gfx::Transform::GetInverse`).
    pub fn inverse(&self) -> Option<Self> {
        let m = &self.0;
        let s0 = m[0] * m[5] - m[1] * m[4];
        let s1 = m[0] * m[6] - m[2] * m[4];
        let s2 = m[0] * m[7] - m[3] * m[4];
        let s3 = m[1] * m[6] - m[2] * m[5];
        let s4 = m[1] * m[7] - m[3] * m[5];
        let s5 = m[2] * m[7] - m[3] * m[6];

        let c5 = m[10] * m[15] - m[11] * m[14];
        let c4 = m[9] * m[15] - m[11] * m[13];
        let c3 = m[9] * m[14] - m[10] * m[13];
        let c2 = m[8] * m[15] - m[11] * m[12];
        let c1 = m[8] * m[14] - m[10] * m[12];
        let c0 = m[8] * m[13] - m[9] * m[12];

        let det = s0 * c5 - s1 * c4 + s2 * c3 + s3 * c2 - s4 * c1 + s5 * c0;
        if det == 0.0 || !det.is_finite() {
            return None;
        }
        let inv = 1.0 / det;
        // Adjugate matrix in column-major order.
        let out = [
            (m[5] * c5 - m[6] * c4 + m[7] * c3) * inv,
            (-m[1] * c5 + m[2] * c4 - m[3] * c3) * inv,
            (m[13] * s5 - m[14] * s4 + m[15] * s3) * inv,
            (-m[9] * s5 + m[10] * s4 - m[11] * s3) * inv,
            (-m[4] * c5 + m[6] * c2 - m[7] * c1) * inv,
            (m[0] * c5 - m[2] * c2 + m[3] * c1) * inv,
            (-m[12] * s5 + m[14] * s2 - m[15] * s1) * inv,
            (m[8] * s5 - m[10] * s2 + m[11] * s1) * inv,
            (m[4] * c4 - m[5] * c2 + m[7] * c0) * inv,
            (-m[0] * c4 + m[1] * c2 - m[3] * c0) * inv,
            (m[12] * s4 - m[13] * s2 + m[15] * s0) * inv,
            (-m[8] * s4 + m[9] * s2 - m[11] * s0) * inv,
            (-m[4] * c3 + m[5] * c1 - m[6] * c0) * inv,
            (m[0] * c3 - m[1] * c1 + m[2] * c0) * inv,
            (-m[12] * s3 + m[13] * s1 - m[14] * s0) * inv,
            (m[8] * s3 - m[9] * s1 + m[10] * s0) * inv,
        ];
        out.iter().all(|v| v.is_finite()).then_some(Self(out))
    }

    /// Whether the back face of a `z = 0` plane is facing the viewer
    /// (`gfx::Transform::IsBackFaceVisible`): `inverse.rc(2, 2) < 0`, which
    /// has the sign of `cofactor(2, 2) * det < 0` without a division.
    pub fn is_back_face_visible(&self) -> bool {
        let det = self.determinant();
        if det == 0.0 || !det.is_finite() {
            return false;
        }
        let c22 = self.cofactor_22();
        c22 * det < 0.0
    }

    /// Maps a 2D vector `(v.x, v.y, 0, 0)` through the linear 2×2 upper-left
    /// block (`gfx::Transform::MapVector`, translation omitted).
    pub fn map_vector(&self, v: Vector2dF) -> Vector2dF {
        let m = &self.0;
        let (x, y) = (f64::from(v.x), f64::from(v.y));
        Vector2dF::new(
            f32_from_f64(m[0] * x + m[4] * y),
            f32_from_f64(m[1] * x + m[5] * y),
        )
    }

    /// Maps a homogeneous 4D vector `(x, y, z, w)`.
    pub fn map_point_4d(&self, v: [f64; 4]) -> [f64; 4] {
        let m = &self.0;
        let [x, y, z, w] = v;
        [
            m[0] * x + m[4] * y + m[8] * z + m[12] * w,
            m[1] * x + m[5] * y + m[9] * z + m[13] * w,
            m[2] * x + m[6] * y + m[10] * z + m[14] * w,
            m[3] * x + m[7] * y + m[11] * z + m[15] * w,
        ]
    }

    /// Maps a point `(p.x, p.y, 0, 1)` to screen `(x / w, y / w)`, returning
    /// `None` if `w <= 0` (at or behind the camera plane) or non-finite.
    pub fn map_point_2d(&self, p: PointF) -> Option<PointF> {
        let [x, y, _, w] = self.map_point_4d([f64::from(p.x), f64::from(p.y), 0.0, 1.0]);
        if w <= 0.0 || !w.is_finite() {
            return None;
        }
        let out = PointF::new(f32_from_f64(x / w), f32_from_f64(y / w));
        (out.x.is_finite() && out.y.is_finite()).then_some(out)
    }

    /// Inverse-projects a target/screen point `target_p = (x, y)` back onto the
    /// local `z = 0` plane (`cc::MathUtil::ProjectPoint` / ray-plane
    /// intersection for hit testing), returning both the local `(u, v)` point
    /// and the projected depth `z_out / w_out` in target space (larger is
    /// closer to the viewer, matching Viz's projected BSP space).
    ///
    /// Solves `H * (u, v, 1)^T = w * (x, y, 1)^T` where `H` is the 3×3
    /// homography formed by columns `{0, 1, 3}` and rows `{0, 1, 3}`. Returns
    /// `None` when the plane is edge-on (`det(H) == 0`), the intersection lies
    /// at or behind the camera (`w <= 0`), or any output coordinate is
    /// non-finite.
    pub fn project_point_3d(&self, target_p: PointF) -> Option<(PointF, f64)> {
        let m = &self.0;
        // 3×3 homography H:
        // [ h00 h01 h02 ]   [ m[0] m[4] m[12] ]
        // [ h10 h11 h12 ] = [ m[1] m[5] m[13] ]
        // [ h20 h21 h22 ]   [ m[3] m[7] m[15] ]
        let (h00, h01, h02) = (m[0], m[4], m[12]);
        let (h10, h11, h12) = (m[1], m[5], m[13]);
        let (h20, h21, h22) = (m[3], m[7], m[15]);

        let c00 = h11 * h22 - h12 * h21;
        let c01 = -(h10 * h22 - h12 * h20);
        let c02 = h10 * h21 - h11 * h20;

        let det = h00 * c00 + h01 * c01 + h02 * c02;
        if det == 0.0 || !det.is_finite() {
            return None;
        }

        let c10 = -(h01 * h22 - h02 * h21);
        let c11 = h00 * h22 - h02 * h20;
        let c12 = -(h00 * h21 - h01 * h20);

        let c20 = h01 * h12 - h02 * h11;
        let c21 = -(h00 * h12 - h02 * h10);
        let c22 = h00 * h11 - h01 * h10;

        // Adjugate(H) * [x, y, 1]^T; dividing by det gives H^{-1} * [x, y, 1]^T
        // = (u/w, v/w, 1/w).
        let (x, y) = (f64::from(target_p.x), f64::from(target_p.y));
        let u_num = (c00 * x + c10 * y + c20) / det;
        let v_num = (c01 * x + c11 * y + c21) / det;
        let inv_w = (c02 * x + c12 * y + c22) / det;

        // inv_w = 1 / w must be strictly positive so the intersection is in
        // front of the camera plane.
        if inv_w <= 0.0 || !inv_w.is_finite() {
            return None;
        }
        let u64 = u_num / inv_w;
        let v64 = v_num / inv_w;
        // Projected target-space depth: z_out / w_out = (m[2]*u + m[6]*v + m[14]) * inv_w.
        let depth_z = (m[2] * u64 + m[6] * v64 + m[14]) * inv_w;
        let u = f32_from_f64(u64);
        let v = f32_from_f64(v64);
        (u.is_finite() && v.is_finite() && depth_z.is_finite())
            .then_some((PointF::new(u, v), depth_z))
    }

    /// Inverse-projects a target/screen point `target_p = (x, y)` back onto the
    /// local `z = 0` plane (discarding the projected depth from
    /// [`Self::project_point_3d`]).
    pub fn project_point_2d(&self, target_p: PointF) -> Option<PointF> {
        self.project_point_3d(target_p).map(|(p, _)| p)
    }

    /// The axis-aligned bounding box of `rect` on `z = 0` mapped through this
    /// transform, clipping edges against `w >= NEAR_W_EPS` so corners behind
    /// the camera plane do not flip or blow up the bounding box.
    pub fn map_rect(&self, rect: RectF) -> RectF {
        let (x0, y0) = (f64::from(rect.x), f64::from(rect.y));
        let (x1, y1) = (f64::from(rect.right()), f64::from(rect.bottom()));
        let quad = [
            self.map_point_4d([x0, y0, 0.0, 1.0]),
            self.map_point_4d([x1, y0, 0.0, 1.0]),
            self.map_point_4d([x1, y1, 0.0, 1.0]),
            self.map_point_4d([x0, y1, 0.0, 1.0]),
        ];
        if quad
            .iter()
            .any(|v| !v[0].is_finite() || !v[1].is_finite() || !v[3].is_finite())
        {
            return RectF::default();
        }

        // Fast path when all four corners are cleanly in front of the near plane.
        if quad.iter().all(|v| v[3] > NEAR_W_EPS && v[3].is_finite()) {
            return bbox_from_homogeneous(&quad);
        }
        // All behind camera: empty bounding box.
        if quad.iter().all(|v| v[3] <= NEAR_W_EPS) {
            return RectF::default();
        }

        // Clip the convex quad against w >= NEAR_W_EPS (at most 5 vertices).
        let mut clipped = [[0.0; 4]; 5];
        let mut count = 0usize;
        for i in 0..4 {
            let a = quad[i];
            #[expect(clippy::arithmetic_side_effects, reason = "i < 4, so (i + 1) % 4 < 4")]
            let b = quad[(i + 1) % 4];
            let a_in = a[3] >= NEAR_W_EPS;
            let b_in = b[3] >= NEAR_W_EPS;
            if a_in {
                clipped[count] = a;
                #[expect(
                    clippy::arithmetic_side_effects,
                    reason = "a clipped quad has at most 5 vertices"
                )]
                {
                    count += 1;
                }
            }
            if a_in != b_in {
                let t = (NEAR_W_EPS - a[3]) / (b[3] - a[3]);
                clipped[count] = [
                    a[0] + (b[0] - a[0]) * t,
                    a[1] + (b[1] - a[1]) * t,
                    a[2] + (b[2] - a[2]) * t,
                    NEAR_W_EPS,
                ];
                #[expect(
                    clippy::arithmetic_side_effects,
                    reason = "a clipped quad has at most 5 vertices"
                )]
                {
                    count += 1;
                }
            }
        }
        if count == 0 {
            return RectF::default();
        }
        bbox_from_homogeneous(&clipped[..count])
    }

    /// 2D scale along the x and y axes for non-perspective transforms
    /// (`cc::MathUtil::ComputeTransform2dScaleComponents`).
    pub fn scale_components_2d(&self) -> Option<Vector2dF> {
        if self.has_perspective() {
            return None;
        }
        let m = &self.0;
        let sx = m[0].hypot(m[1]);
        let sy = m[4].hypot(m[5]);
        (sx.is_finite() && sy.is_finite())
            .then(|| Vector2dF::new(f32_from_f64(sx), f32_from_f64(sy)))
    }

    /// Interpolates from `from` to `to` at `progress` using CSS Transforms 2
    /// §2.3 matrix decomposition and quaternion `slerp` (`gfx::Transform::Blend`).
    /// Returns `None` if either matrix cannot be decomposed (singular).
    pub fn blend(from: &Self, to: &Self, progress: f64) -> Option<Self> {
        if from.is_2d() && to.is_2d() {
            let (mut a, b) = (Decomposed3d::of_2d(from)?, Decomposed3d::of_2d(to)?);
            // CSS Transforms 2 §2.3 2D flip-pairing: a flip on opposite axes is
            // a 180° rotation in the XY plane so scale does not pass through 0.
            if (a.scale[0] < 0.0 && b.scale[1] < 0.0) || (a.scale[1] < 0.0 && b.scale[0] < 0.0) {
                a.scale[0] = -a.scale[0];
                a.scale[1] = -a.scale[1];
                // Multiply quaternion `(0, 0, z, w)` by 180° around Z `(0, 0, 1, 0)`:
                // `(0, 0, z, w) * (0, 0, 1, 0) = (0, 0, w, -z)`.
                a.quaternion = [0.0, 0.0, a.quaternion[3], -a.quaternion[2]];
            }
            Some(a.interpolate(&b, progress).compose())
        } else {
            let (a, b) = (Decomposed3d::of_3d(from)?, Decomposed3d::of_3d(to)?);
            Some(a.interpolate(&b, progress).compose())
        }
    }
}

fn bbox_from_homogeneous(verts: &[[f64; 4]]) -> RectF {
    let (mut x0, mut y0) = (f64::INFINITY, f64::INFINITY);
    let (mut x1, mut y1) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for v in verts {
        let px = v[0] / v[3];
        let py = v[1] / v[3];
        if !px.is_finite() || !py.is_finite() {
            return RectF::default();
        }
        x0 = x0.min(px);
        y0 = y0.min(py);
        x1 = x1.max(px);
        y1 = y1.max(py);
    }
    if x0 > x1 || y0 > y1 {
        return RectF::default();
    }
    RectF::new(
        f32_from_f64(x0),
        f32_from_f64(y0),
        f32_from_f64(x1 - x0),
        f32_from_f64(y1 - y0),
    )
}

/// Decomposed 3D matrix components per CSS Transforms Level 2 §2.3
/// (`gfx::DecomposedTransform`).
#[derive(Debug, Clone, Copy)]
pub struct Decomposed3d {
    pub translate: [f64; 3],
    pub scale: [f64; 3],
    /// `[xy, xz, yz]` shear factors.
    pub skew: [f64; 3],
    pub perspective: [f64; 4],
    /// Unit quaternion `[x, y, z, w]`.
    pub quaternion: [f64; 4],
}

impl Decomposed3d {
    /// Decomposes a 2D affine matrix (`Matrix44::Decompose2d`), keeping
    /// reflections in the 2D plane (`scale_z = 1`, Z-axis quaternion) while
    /// using scalar `skew[0]` (`xy`) to match CSS Transforms 2 and Chrome.
    pub fn of_2d(matrix: &Transform) -> Option<Self> {
        let [m00, m10, m01, m11, tx, ty] = matrix.to_2d_f64();
        let det = m00 * m11 - m10 * m01;
        if det == 0.0 || !det.is_finite() {
            return None;
        }
        let mut row0 = [m00, m10];
        let mut row1 = [m01, m11];

        let mut scale_x = row0[0].hypot(row0[1]);
        if scale_x == 0.0 {
            return None;
        }
        row0 = [row0[0] / scale_x, row0[1] / scale_x];

        let mut skew_xy = row0[0] * row1[0] + row0[1] * row1[1];
        row1 = [row1[0] - skew_xy * row0[0], row1[1] - skew_xy * row0[1]];

        let mut scale_y = row1[0].hypot(row1[1]);
        if scale_y == 0.0 {
            return None;
        }
        row1 = [row1[0] / scale_y, row1[1] / scale_y];
        skew_xy /= scale_y;

        // Reflection check: flip one axis scale instead of rotating out of 2D.
        if row0[0] * row1[1] - row0[1] * row1[0] < 0.0 {
            if m00 < m11 {
                scale_x = -scale_x;
                row0 = [-row0[0], -row0[1]];
            } else {
                scale_y = -scale_y;
            }
            skew_xy = -skew_xy;
        }

        let (sz, cz) = if row0[1] == 0.0 && row0[0] < 0.0 {
            (1.0, 0.0)
        } else {
            let half_angle = row0[1].atan2(row0[0]) * 0.5;
            half_angle.sin_cos()
        };

        Some(Self {
            translate: [tx, ty, 0.0],
            scale: [scale_x, scale_y, 1.0],
            skew: [skew_xy, 0.0, 0.0],
            perspective: [0.0, 0.0, 0.0, 1.0],
            quaternion: [0.0, 0.0, sz, cz],
        })
    }

    /// Decomposes an arbitrary 4×4 matrix per CSS Transforms Level 2 §2.3
    /// (`Decomposing a 3D matrix`; Chromium's `gfx::DecomposeTransform`).
    pub fn of_3d(matrix: &Transform) -> Option<Self> {
        let mut m = matrix.0;
        if m[15] == 0.0 || !m[15].is_finite() {
            return None;
        }
        let w = m[15];
        for v in &mut m {
            *v /= w;
            if !v.is_finite() {
                return None;
            }
        }

        // Perspective matrix = normalized matrix with row 3 replaced by [0, 0, 0, 1].
        let mut pm = m;
        pm[3] = 0.0;
        pm[7] = 0.0;
        pm[11] = 0.0;
        pm[15] = 1.0;
        let pmat = Transform(pm);
        if !pmat.is_invertible() {
            return None;
        }

        let perspective = if m[3] != 0.0 || m[7] != 0.0 || m[11] != 0.0 {
            let rhs = [m[3], m[7], m[11], m[15]];
            let inv_t = pmat.inverse()?.transpose();
            inv_t.map_point_4d(rhs)
        } else {
            [0.0, 0.0, 0.0, 1.0]
        };

        let translate = [m[12], m[13], m[14]];

        // Basis column vectors (named `row` in the CSS spec).
        let mut c0 = [m[0], m[1], m[2]];
        let mut c1 = [m[4], m[5], m[6]];
        let mut c2 = [m[8], m[9], m[10]];

        let mut scale = [0.0; 3];
        let mut skew = [0.0; 3];

        scale[0] = vec3_len(c0);
        if scale[0] == 0.0 {
            return None;
        }
        c0 = vec3_scale(c0, 1.0 / scale[0]);

        skew[0] = vec3_dot(c0, c1);
        c1 = vec3_combine(c1, c0, 1.0, -skew[0]);

        scale[1] = vec3_len(c1);
        if scale[1] == 0.0 {
            return None;
        }
        c1 = vec3_scale(c1, 1.0 / scale[1]);
        skew[0] /= scale[1];

        skew[1] = vec3_dot(c0, c2);
        c2 = vec3_combine(c2, c0, 1.0, -skew[1]);
        skew[2] = vec3_dot(c1, c2);
        c2 = vec3_combine(c2, c1, 1.0, -skew[2]);

        scale[2] = vec3_len(c2);
        if scale[2] == 0.0 {
            return None;
        }
        c2 = vec3_scale(c2, 1.0 / scale[2]);
        skew[1] /= scale[2];
        skew[2] /= scale[2];

        // Coordinate system flip check.
        if vec3_dot(c0, vec3_cross(c1, c2)) < 0.0 {
            scale = scale.map(|s| -s);
            c0 = c0.map(|v| -v);
            c1 = c1.map(|v| -v);
            c2 = c2.map(|v| -v);
        }

        let quaternion = rotation_to_quaternion(c0, c1, c2);
        Some(Self {
            translate,
            scale,
            skew,
            perspective,
            quaternion,
        })
    }

    /// Interpolates two decomposed transforms (`gfx::BlendDecomposedTransforms`).
    pub fn interpolate(&self, other: &Self, progress: f64) -> Self {
        let lerp = |a: f64, b: f64| a + (b - a) * progress;
        Self {
            translate: [
                lerp(self.translate[0], other.translate[0]),
                lerp(self.translate[1], other.translate[1]),
                lerp(self.translate[2], other.translate[2]),
            ],
            scale: [
                lerp(self.scale[0], other.scale[0]),
                lerp(self.scale[1], other.scale[1]),
                lerp(self.scale[2], other.scale[2]),
            ],
            skew: [
                lerp(self.skew[0], other.skew[0]),
                lerp(self.skew[1], other.skew[1]),
                lerp(self.skew[2], other.skew[2]),
            ],
            perspective: [
                lerp(self.perspective[0], other.perspective[0]),
                lerp(self.perspective[1], other.perspective[1]),
                lerp(self.perspective[2], other.perspective[2]),
                lerp(self.perspective[3], other.perspective[3]),
            ],
            quaternion: quaternion_slerp(self.quaternion, other.quaternion, progress),
        }
    }

    /// Recomposes back into a 4×4 matrix per CSS Transforms Level 2 §2.3
    /// (`Recomposing to a 3D matrix`).
    pub fn compose(&self) -> Transform {
        let mut matrix = Transform::IDENTITY;
        // 1. Apply perspective.
        matrix.0[3] = self.perspective[0];
        matrix.0[7] = self.perspective[1];
        matrix.0[11] = self.perspective[2];
        matrix.0[15] = self.perspective[3];

        // 2. Apply translation.
        matrix = matrix.then(&Transform::translate_3d(
            self.translate[0],
            self.translate[1],
            self.translate[2],
        ));

        // 3. Apply rotation from quaternion.
        matrix = matrix.then(&quaternion_to_matrix(self.quaternion));

        // 4. Apply skews in order yz, xz, xy.
        if self.skew[2] != 0.0 {
            let mut tmp = Transform::IDENTITY;
            tmp.0[9] = self.skew[2];
            matrix = matrix.then(&tmp);
        }
        if self.skew[1] != 0.0 {
            let mut tmp = Transform::IDENTITY;
            tmp.0[8] = self.skew[1];
            matrix = matrix.then(&tmp);
        }
        if self.skew[0] != 0.0 {
            let mut tmp = Transform::IDENTITY;
            tmp.0[4] = self.skew[0];
            matrix = matrix.then(&tmp);
        }

        // 5. Apply scale.
        matrix.then(&Transform::scale_3d(
            self.scale[0],
            self.scale[1],
            self.scale[2],
        ))
    }
}

fn vec3_dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn vec3_len(v: [f64; 3]) -> f64 {
    vec3_dot(v, v).sqrt()
}

fn vec3_scale(v: [f64; 3], s: f64) -> [f64; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
}

fn vec3_combine(a: [f64; 3], b: [f64; 3], sa: f64, sb: f64) -> [f64; 3] {
    [
        a[0] * sa + b[0] * sb,
        a[1] * sa + b[1] * sb,
        a[2] * sa + b[2] * sb,
    ]
}

fn vec3_cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Extracts a unit quaternion `[x, y, z, w]` from orthonormal column vectors
/// `c0, c1, c2` of a proper 3×3 rotation matrix (Shepperd's method).
fn rotation_to_quaternion(c0: [f64; 3], c1: [f64; 3], c2: [f64; 3]) -> [f64; 4] {
    let (r00, r10, r20) = (c0[0], c0[1], c0[2]);
    let (r01, r11, r21) = (c1[0], c1[1], c1[2]);
    let (r02, r12, r22) = (c2[0], c2[1], c2[2]);
    let trace = r00 + r11 + r22;
    let q = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [(r21 - r12) / s, (r02 - r20) / s, (r10 - r01) / s, 0.25 * s]
    } else if r00 > r11 && r00 > r22 {
        let s = (1.0 + r00 - r11 - r22).sqrt() * 2.0;
        [0.25 * s, (r01 + r10) / s, (r02 + r20) / s, (r21 - r12) / s]
    } else if r11 > r22 {
        let s = (1.0 + r11 - r00 - r22).sqrt() * 2.0;
        [(r01 + r10) / s, 0.25 * s, (r12 + r21) / s, (r02 - r20) / s]
    } else {
        let s = (1.0 + r22 - r00 - r11).sqrt() * 2.0;
        [(r02 + r20) / s, (r12 + r21) / s, 0.25 * s, (r10 - r01) / s]
    };
    let len = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if len == 0.0 || !len.is_finite() {
        [0.0, 0.0, 0.0, 1.0]
    } else {
        q.map(|v| v / len)
    }
}

/// Converts unit quaternion `[x, y, z, w]` to a column-major 4×4 rotation matrix.
pub fn quaternion_to_matrix(q: [f64; 4]) -> Transform {
    let [x, y, z, w] = q;
    let (xx, yy, zz) = (x * x, y * y, z * z);
    let (xy, xz, yz) = (x * y, x * z, y * z);
    let (wx, wy, wz) = (w * x, w * y, w * z);
    Transform([
        1.0 - 2.0 * (yy + zz),
        2.0 * (xy + wz),
        2.0 * (xz - wy),
        0.0,
        2.0 * (xy - wz),
        1.0 - 2.0 * (xx + zz),
        2.0 * (yz + wx),
        0.0,
        2.0 * (xz + wy),
        2.0 * (yz - wx),
        1.0 - 2.0 * (xx + yy),
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
    ])
}

/// Spherical linear interpolation between two unit quaternions along the
/// shortest arc (`gfx::Quaternion::Slerp`), supporting extrapolation for
/// `t < 0` or `t > 1`.
pub fn quaternion_slerp(qa: [f64; 4], mut qb: [f64; 4], t: f64) -> [f64; 4] {
    let mut dot = qa[0] * qb[0] + qa[1] * qb[1] + qa[2] * qb[2] + qa[3] * qb[3];
    if dot < 0.0 {
        dot = -dot;
        qb = qb.map(|v| -v);
    }
    let dot = dot.clamp(-1.0, 1.0);
    if dot > 1.0 - 1e-6 {
        let out = [
            qa[0] + (qb[0] - qa[0]) * t,
            qa[1] + (qb[1] - qa[1]) * t,
            qa[2] + (qb[2] - qa[2]) * t,
            qa[3] + (qb[3] - qa[3]) * t,
        ];
        let len = (out[0] * out[0] + out[1] * out[1] + out[2] * out[2] + out[3] * out[3]).sqrt();
        return if len > 0.0 { out.map(|v| v / len) } else { qa };
    }
    let theta = dot.acos();
    let sin_theta = theta.sin();
    let s0 = ((1.0 - t) * theta).sin() / sin_theta;
    let s1 = (t * theta).sin() / sin_theta;
    [
        qa[0] * s0 + qb[0] * s1,
        qa[1] * s0 + qb[1] * s1,
        qa[2] * s0 + qb[2] * s1,
        qa[3] * s0 + qb[3] * s1,
    ]
}

/// Unit quaternion `[x, y, z, w]` for a rotation of `degrees` around `(x, y, z)`.
/// Returns identity `[0, 0, 0, 1]` for a zero/non-finite axis.
pub fn quaternion_from_axis_angle(x: f64, y: f64, z: f64, degrees: f64) -> [f64; 4] {
    let len_sq = x * x + y * y + z * z;
    if len_sq == 0.0 || !len_sq.is_finite() {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let len = len_sq.sqrt();
    let (s, c) = sin_cos_degrees(degrees * 0.5);
    [x / len * s, y / len * s, z / len * s, c]
}

/// Extracts `(axis_x, axis_y, axis_z, degrees)` from a unit quaternion.
pub fn quaternion_to_axis_angle(q: [f64; 4]) -> ([f64; 3], f64) {
    let w = q[3].clamp(-1.0, 1.0);
    let sin_half = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2]).sqrt();
    if sin_half < 1e-12 {
        return ([0.0, 0.0, 1.0], 0.0);
    }
    let angle = 2.0 * sin_half.atan2(w).to_degrees();
    ([q[0] / sin_half, q[1] / sin_half, q[2] / sin_half], angle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_matrix_near(actual: &Transform, expected: &[f64; 16], eps: f64) {
        for (i, (&a, &e)) in actual.0.iter().zip(expected.iter()).enumerate() {
            assert!(
                (a - e).abs() <= eps,
                "entry {i}: got {a}, expected {e} (diff {})",
                (a - e).abs()
            );
        }
    }

    #[test]
    fn quarter_turns_and_zero_axis_rotations_are_exact() {
        assert_eq!(
            Transform::rotate_3d(0.0, 0.0, 0.0, 45.0),
            Transform::IDENTITY
        );
        assert_eq!(
            Transform::rotate_z(90.0),
            Transform::rotate_3d(0.0, 0.0, 1.0, 90.0)
        );
        assert_eq!(
            Transform::rotate_x(90.0),
            Transform::rotate_3d(1.0, 0.0, 0.0, 90.0)
        );
        assert_eq!(
            Transform::rotate_y(90.0),
            Transform::rotate_3d(0.0, 1.0, 0.0, 90.0)
        );
        assert_eq!(Transform::rotate_x(90.0).rc(2, 1), 1.0);
        assert_eq!(Transform::rotate_x(90.0).rc(1, 2), -1.0);
        assert_eq!(Transform::rotate_y(90.0).rc(2, 0), -1.0);
        assert_eq!(Transform::rotate_y(90.0).rc(0, 2), 1.0);
        assert!(Transform::rotate_z(90.0).is_2d());
        assert!(!Transform::rotate_x(90.0).is_2d());
    }

    #[test]
    fn inverse_undoes_3d_perspective_transform() {
        let m = Transform::translate_3d(50.0, -20.0, 10.0)
            .then(&Transform::perspective(600.0))
            .then(&Transform::rotate_3d(1.0, 2.0, 3.0, 37.0))
            .then(&Transform::scale_3d(1.5, 0.75, 2.0));
        let inv = m.inverse().expect("invertible");
        assert_matrix_near(&m.then(&inv), &Transform::IDENTITY.0, 1e-12);
        assert_matrix_near(&inv.then(&m), &Transform::IDENTITY.0, 1e-12);
        assert!(Transform::scale_3d(1.0, 1.0, 0.0).inverse().is_none());
    }

    #[test]
    fn backface_visibility_matches_blink_for_3d_flips_and_perspective() {
        assert!(!Transform::IDENTITY.is_back_face_visible());
        assert!(!Transform::rotate_z(180.0).is_back_face_visible());
        // 2D horizontal mirror is not a backface flip (`inverse.rc(2, 2) == +1`).
        assert!(!Transform::scale(-1.0, 1.0).is_back_face_visible());
        // Rotating past 90° around X or Y exposes the back face.
        assert!(!Transform::rotate_y(89.0).is_back_face_visible());
        assert!(Transform::rotate_y(91.0).is_back_face_visible());
        assert!(Transform::rotate_y(180.0).is_back_face_visible());
        assert!(Transform::rotate_x(180.0).is_back_face_visible());
        assert!(Transform::scale_3d(1.0, 1.0, -1.0).is_back_face_visible());
        // Off-axis perspective shifts the grazing angle so 80° already shows the back face.
        let shifted = Transform::perspective(500.0)
            .then(&Transform::translate(600.0, 0.0))
            .then(&Transform::rotate_y(80.0));
        assert!(shifted.is_back_face_visible());
        // Flattening a 180° Y-rotated ancestor leaves child's local z facing forward.
        assert!(!Transform::rotate_y(180.0).flatten().is_back_face_visible());
    }

    #[test]
    fn project_point_2d_intersects_rotated_and_perspective_planes() {
        // Non-perspective rotateY(60deg): x' = 0.5 * x on z = 0 plane.
        let rot = Transform::rotate_y(60.0);
        let p = rot.project_point_2d(PointF::new(50.0, 20.0)).expect("hit");
        assert!(
            (p.x - 100.0).abs() < 1e-4 && (p.y - 20.0).abs() < 1e-4,
            "{p:?}"
        );

        // Perspective + 3D rotation round-trips map_point_2d -> project_point_2d.
        let persp = Transform::translate(200.0, 150.0)
            .then(&Transform::perspective(400.0))
            .then(&Transform::rotate_3d(1.0, 2.0, 0.5, 42.0))
            .then(&Transform::translate(-50.0, -40.0));
        let local = PointF::new(73.0, 29.0);
        let screen = persp.map_point_2d(local).expect("in front of camera");
        let back = persp.project_point_2d(screen).expect("ray hits plane");
        assert!(
            (back.x - local.x).abs() < 1e-3 && (back.y - local.y).abs() < 1e-3,
            "got {back:?}, want {local:?}"
        );

        // Edge-on plane (`rotateY(90deg)`) cannot be hit.
        assert_eq!(
            Transform::rotate_y(90.0).project_point_2d(PointF::new(0.0, 0.0)),
            None
        );

        // Singular in Z (`scaleZ(0)`) still projects cleanly on the z = 0 plane.
        let flat_z = Transform::scale_3d(2.0, 3.0, 0.0);
        assert_eq!(
            flat_z.project_point_2d(PointF::new(20.0, 30.0)),
            Some(PointF::new(10.0, 10.0))
        );

        // Point behind camera (`perspective(100) * translateZ(200)`) has w < 0 -> no hit.
        let behind = Transform::perspective(100.0).then(&Transform::translate_3d(0.0, 0.0, 200.0));
        assert_eq!(behind.project_point_2d(PointF::new(10.0, 10.0)), None);
        assert_eq!(behind.to_2d_affine(), None);
    }

    #[test]
    fn map_rect_clips_corners_behind_near_plane() {
        // Entirely behind camera -> empty rect.
        let behind = Transform::perspective(100.0).then(&Transform::translate_3d(0.0, 0.0, 150.0));
        assert!(
            behind
                .map_rect(RectF::new(0.0, 0.0, 100.0, 100.0))
                .is_empty()
        );

        // Partial clip: left edge at x = -200 rotated toward +z by 60° crosses z = 100
        // (`perspective(100)`), while right edge stays in front of camera.
        let partial = Transform::perspective(100.0).then(&Transform::rotate_y(60.0));
        let rect = RectF::new(-200.0, 0.0, 300.0, 100.0);
        let mapped = partial.map_rect(rect);
        assert!(mapped.width.is_finite() && mapped.height.is_finite() && !mapped.is_empty());
        // Unclipped right corner x = +100 has z = -86.6 (w = 1.866 > 0), x' = 50 / 1.866 ≈ 26.8.
        assert!(
            mapped.right() >= 26.0 && mapped.right() <= 27.5,
            "{mapped:?}"
        );
        // Clipped left side extends negative rather than flipping positive.
        assert!(mapped.x < 0.0, "{mapped:?}");
    }

    #[test]
    fn to_2d_affine_handles_non_perspective_3d_and_uniform_translate_z() {
        // translate3d(-100, 0, 50) projects identically to translate(-100, 0).
        let t = Transform::translate_3d(-100.0, 20.0, 50.0);
        assert_eq!(t.to_2d_affine(), Some(Affine::translate(-100.0, 20.0)));

        // perspective(500) * translateZ(100) has constant w = 0.8 on z = 0 -> uniform 1.25x scale.
        let zoom = Transform::perspective(500.0).then(&Transform::translate_3d(0.0, 0.0, 100.0));
        assert!(zoom.has_perspective());
        let affine = zoom.to_2d_affine().expect("uniform w on z = 0");
        assert!((affine.0[0] - 1.25).abs() < 1e-6 && (affine.0[3] - 1.25).abs() < 1e-6);

        // perspective(500) * rotateY(45deg) varies w with x -> no 2D affine.
        let proj = Transform::perspective(500.0).then(&Transform::rotate_y(45.0));
        assert_eq!(proj.to_2d_affine(), None);
    }

    #[test]
    fn blend_matches_wpt_2d_skew_and_3d_perspective_ground_truth() {
        // WPT transform-interpolation-005.html: 2D skew interpolation.
        let a = Transform::from_2d_f64(1.0, 0.0, 0.0, 7.0, 0.0, 0.0);
        let b = Transform::from_2d_f64(7.0, 0.0, 1.0, 1.0, 0.0, 0.0);
        let mid = Transform::blend(&a, &b, 0.5).unwrap();
        assert_matrix_near(
            &mid,
            &Transform::from_2d_f64(4.0, 0.0, 2.0, 4.0, 0.0, 0.0).0,
            1e-10,
        );
        let neg = Transform::blend(&a, &b, -1.0).unwrap();
        assert_matrix_near(
            &neg,
            &Transform::from_2d_f64(-5.0, 0.0, -13.0, 13.0, 0.0, 0.0).0,
            1e-10,
        );

        // WPT transform-interpolation-005.html: full 3D matrix with perspective + rotation + skew.
        let target = Transform([
            0.0,
            0.6875,
            -0.625,
            0.3125,
            -0.6666666666666665,
            -1.0,
            0.8333333333333334,
            0.125,
            -0.6666666666666665,
            0.0,
            0.5,
            1.0625,
            -1.1875,
            -0.0625,
            1.3125,
            1.0,
        ]);
        let at_025 = Transform::blend(&Transform::IDENTITY, &target, 0.25).unwrap();
        assert_matrix_near(
            &at_025,
            &[
                0.9041890962319094,
                0.3522701519297133,
                -0.15240204298176957,
                -0.1428256720529315,
                -0.7579798772527586,
                0.6803606288839232,
                -0.05133336076757235,
                0.37904689530895724,
                -0.1957679784745485,
                0.38554138029509327,
                0.8226186974340638,
                0.3370288143441876,
                -0.296875,
                -0.015625,
                0.328125,
                0.5930529142680923,
            ],
            1e-9,
        );
        let at_2 = Transform::blend(&Transform::IDENTITY, &target, 2.0).unwrap();
        assert_matrix_near(
            &at_2,
            &[
                -0.5844534449366048,
                -0.42278005999296053,
                -0.4650580659922564,
                -0.6817595809063256,
                0.9156938760088464,
                0.3851647027225889,
                0.9244443507516923,
                0.7218225020358241,
                -0.0803568793574344,
                0.1719974850210706,
                -0.49676609633513097,
                -0.25968177786904373,
                -2.375,
                -0.125,
                2.625,
                5.340768914473685,
            ],
            1e-9,
        );

        // WPT transform-interpolation-004.html: translate3d + skewX + perspective -> scaleY + skewX + perspective.
        let from = Transform::translate_3d(8.0, -4.0, 12.0)
            .then(&Transform::skew(1.0_f64.to_degrees(), 0.0))
            .then(&Transform::perspective(400.0));
        let to = Transform::scale(1.0, 2.0)
            .then(&Transform::skew(2.0_f64.to_degrees(), 0.0))
            .then(&Transform::perspective(500.0));
        let at_075 = Transform::blend(&from, &to, 0.75).unwrap();
        assert_matrix_near(
            &at_075,
            &[
                1.0,
                0.0,
                0.0,
                0.0,
                -0.7525665307288518,
                1.75,
                0.0,
                0.0,
                -0.005115979381443298,
                0.002557989690721649,
                0.9924999999999999,
                -0.002128247422680412,
                2.0,
                -1.0,
                3.0,
                1.001298969072165,
            ],
            1e-9,
        );

        // 2D reflection stays in the 2D plane (`scaleX(-1)` -> `identity` at 0.5).
        let flip_mid =
            Transform::blend(&Transform::scale(-1.0, 1.0), &Transform::IDENTITY, 0.5).unwrap();
        assert!(flip_mid.is_2d());
        assert_matrix_near(&flip_mid, &Transform::scale(0.0, 1.0).0, 1e-10);

        // `quaternion_slerp` negates `qb` when `dot < 0` to stay on the shortest arc:
        // +10deg to +350deg (which is -10deg) crosses 0deg at t = 0.5, not 180deg.
        let q10 = quaternion_from_axis_angle(0.0, 0.0, 1.0, 10.0);
        let q350 = quaternion_from_axis_angle(0.0, 0.0, 1.0, 350.0);
        assert!(q10[0] * q350[0] + q10[1] * q350[1] + q10[2] * q350[2] + q10[3] * q350[3] < 0.0);
        let mid = quaternion_to_matrix(quaternion_slerp(q10, q350, 0.5));
        assert_matrix_near(&mid, &Transform::IDENTITY.0, 1e-10);
    }

    #[test]
    fn inverse_2d_projection_handles_rotate_y_scale_z_zero_and_perspective() {
        // `rotateY(45deg)` foreshortens x by cos(45) on z = 0; `inverse_2d_projection`
        // performs ray-plane intersection (x / cos45) rather than 4x4 inverse (x * cos45).
        let rot = Transform::rotate_y(45.0);
        assert!(rot.has_invertible_2d_projection());
        let inv_proj = rot.inverse_2d_projection().expect("invertible homography");
        let screen = rot.map_point_2d(PointF::new(100.0, 20.0)).unwrap();
        let back = inv_proj.map_point_2d(screen).unwrap();
        assert!((back.x - 100.0).abs() < 1e-3 && (back.y - 20.0).abs() < 1e-3);

        // `scaleZ(0)` has 4x4 determinant 0, but its z = 0 projection is invertible.
        let flat_z = Transform::scale_3d(2.0, 3.0, 0.0);
        assert!(!flat_z.is_invertible());
        assert!(flat_z.has_invertible_2d_projection());
        let flat_inv = flat_z.inverse_2d_projection().unwrap();
        assert_eq!(
            flat_inv.map_point_2d(PointF::new(20.0, 30.0)),
            Some(PointF::new(10.0, 10.0))
        );

        // Edge-on `rotateY(90deg)` cannot be projected back.
        let edge_on = Transform::rotate_y(90.0);
        assert!(!edge_on.has_invertible_2d_projection());
        assert!(edge_on.inverse_2d_projection().is_none());

        // Perspective round-trips via `inverse_2d_projection` and rejects behind-camera points.
        let persp = Transform::translate(200.0, 100.0)
            .then(&Transform::perspective(400.0))
            .then(&Transform::rotate_x(45.0));
        let inv_p = persp.inverse_2d_projection().unwrap();
        let pt = persp.map_point_2d(PointF::new(30.0, 60.0)).unwrap();
        let recovered = inv_p.map_point_2d(pt).unwrap();
        assert!((recovered.x - 30.0).abs() < 1e-3 && (recovered.y - 60.0).abs() < 1e-3);
        // Above the vanishing horizon (y = 100 - 400 = -300): behind camera -> None.
        assert_eq!(inv_p.map_point_2d(PointF::new(200.0, -400.0)), None);
    }

    #[test]
    fn project_point_3d_returns_local_point_and_projected_depth() {
        // Pure 3D translations preserve (u, v) and report exact target z.
        let front = Transform::translate_3d(10.0, 20.0, 50.0);
        let back = Transform::translate_3d(10.0, 20.0, -30.0);
        let (p_f, z_f) = front.project_point_3d(PointF::new(35.0, 45.0)).unwrap();
        let (p_b, z_b) = back.project_point_3d(PointF::new(35.0, 45.0)).unwrap();
        assert_eq!(p_f, PointF::new(25.0, 25.0));
        assert_eq!(p_b, PointF::new(25.0, 25.0));
        assert!((z_f - 50.0).abs() < 1e-9);
        assert!((z_b - -30.0).abs() < 1e-9);

        // Two planes intersecting at x = 50 (rotateY(+45deg) vs rotateY(-45deg)):
        // on the left half (x = 30) +45deg is closer; on the right half (x = 70)
        // -45deg is closer.
        let about_center = |deg: f64| {
            Transform::translate(50.0, 50.0)
                .then(&Transform::rotate_y(deg))
                .then(&Transform::translate(-50.0, -50.0))
        };
        let pos45 = about_center(45.0);
        let neg45 = about_center(-45.0);
        let (_, z_pos_left) = pos45.project_point_3d(PointF::new(30.0, 50.0)).unwrap();
        let (_, z_neg_left) = neg45.project_point_3d(PointF::new(30.0, 50.0)).unwrap();
        assert!(z_pos_left > z_neg_left, "{z_pos_left} vs {z_neg_left}");
        let (_, z_pos_right) = pos45.project_point_3d(PointF::new(70.0, 50.0)).unwrap();
        let (_, z_neg_right) = neg45.project_point_3d(PointF::new(70.0, 50.0)).unwrap();
        assert!(z_neg_right > z_pos_right, "{z_neg_right} vs {z_pos_right}");

        // Under perspective(500px), z_out / w_out = z / (1 - z/500) is strictly
        // monotonic with viewer proximity and rejects planes behind the camera.
        let persp_front =
            Transform::perspective(500.0).then(&Transform::translate_3d(0.0, 0.0, 100.0));
        let persp_back =
            Transform::perspective(500.0).then(&Transform::translate_3d(0.0, 0.0, -100.0));
        let (pf, zpf) = persp_front
            .project_point_3d(PointF::new(10.0, 20.0))
            .unwrap();
        let (pb, zpb) = persp_back
            .project_point_3d(PointF::new(10.0, 20.0))
            .unwrap();
        assert!((pf.x - 8.0).abs() < 1e-4 && (pf.y - 16.0).abs() < 1e-4);
        assert!((pb.x - 12.0).abs() < 1e-4 && (pb.y - 24.0).abs() < 1e-4);
        assert!((zpf - 125.0).abs() < 1e-9);
        assert!((zpb - (-100.0 / 1.2)).abs() < 1e-9);
        assert!(zpf > zpb);

        let behind_camera =
            Transform::perspective(500.0).then(&Transform::translate_3d(0.0, 0.0, 600.0));
        assert!(
            behind_camera
                .project_point_3d(PointF::new(10.0, 20.0))
                .is_none()
        );
        assert!(
            Transform::rotate_y(90.0)
                .project_point_3d(PointF::new(0.0, 0.0))
                .is_none()
        );
    }

    #[test]
    fn only_the_identity_and_2d_translations_are_2d_translations() {
        assert_eq!(Transform::IDENTITY.to_2d_translation(), Some([0.0, 0.0]));
        assert_eq!(
            Transform::translate(1.5, -2.0).to_2d_translation(),
            Some([1.5, -2.0])
        );
        let not = [
            Transform::scale(2.0, 1.0),
            Transform::scale(1.0, 2.0),
            Transform::from_2d_f64(1.0, 0.5, 0.0, 1.0, 0.0, 0.0),
            Transform::from_2d_f64(1.0, 0.0, 0.5, 1.0, 0.0, 0.0),
            Transform::translate_3d(1.0, 2.0, 3.0),
        ];
        for t in not {
            assert_eq!(t.to_2d_translation(), None, "{t:?}");
        }
    }

    #[test]
    fn a_translation_and_a_matrix_are_their_product() {
        let matrices = [
            Transform::IDENTITY,
            Transform::rotate(30.0).then(&Transform::scale(2.0, 0.5)),
            Transform::rotate_y(40.0).then(&Transform::translate_3d(1.0, 2.0, 3.0)),
            Transform::perspective(200.0).then(&Transform::rotate_x(20.0)),
            Transform([
                1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 15.0,
                16.0,
            ]),
        ];
        for m in matrices {
            for (x, y) in [(0.0, 0.0), (3.0, -4.5), (-0.25, 1e6)] {
                assert_eq!(
                    m.then_translate(x, y),
                    m.then(&Transform::translate(x, y)),
                    "{m:?} by {x}, {y}"
                );
                assert_eq!(
                    m.translated(x, y),
                    Transform::translate(x, y).then(&m),
                    "{x}, {y} by {m:?}"
                );
            }
        }
    }

    #[test]
    fn a_matrix_is_flat_when_flatten_keeps_it() {
        let flat = [
            Transform::IDENTITY,
            Transform::rotate(30.0).then(&Transform::translate(1.0, 2.0)),
            Transform::from_2d_f64(1.0, 0.5, 0.0, 1.0, 0.0, 0.0),
            // Perspective in x and y keeps the third row and column.
            Transform([
                1.0, 0.0, 0.0, 0.01, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ]),
        ];
        for t in flat {
            assert!(t.is_flat(), "{t:?}");
            assert_eq!(t.flatten(), t);
        }
        for entry in [2, 6, 8, 9, 10, 11, 14] {
            let mut t = Transform::IDENTITY;
            t.0[entry] += 0.5;
            assert!(!t.is_flat(), "entry {entry}");
            assert_ne!(t.flatten(), t);
        }
    }
}
