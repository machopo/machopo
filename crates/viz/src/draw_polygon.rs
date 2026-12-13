//! 3D convex polygon representation and plane splitting for Viz BSP sorting
//! (Chromium's `components/viz/service/display/draw_polygon.{h,cc}`).
//!
//! Each [`DrawPolygon`] represents a quad (or a BSP-split fragment of one)
//! projected into the render pass's target space after clipping against the
//! camera near plane `w >= NEAR_W_EPS`. Projective transformations map planes
//! in 3D homogeneous space to exact linear planes in `(x/w, y/w, z/w)` space,
//! with projected depth `z/w` increasing monotonically toward the viewer while
//! `w > 0`. Splitting polygons in projected `(x/w, y/w, z/w)` space while
//! carrying perspective-correct homogeneous `(x, y, z, w, lx, ly)` attributes
//! avoids per-vertex matrix inversions and preserves exact per-edge
//! anti-aliasing masks on original outer quad edges.

use gfx::{RectF, Transform};

/// Homogeneous `w` near-plane clipping threshold shared with `wgpu_renderer`:
/// keeps 3 orders of magnitude margin above WGSL `f32` precision so `1 / w`
/// cannot overflow or flip signs behind the camera plane.
pub(crate) const NEAR_W_EPS: f64 = 1e-4;

/// Signed distance tolerance (in projected render-pass pixel units) within
/// which a vertex is considered to lie on a splitting plane.
///
/// Small enough that thin CSS separations (e.g. `translateZ(0.01px)`) remain
/// strictly ordered, yet orders of magnitude above `f64` rounding drift on
/// coplanar tiles or shared 3D cube edges.
pub(crate) const SPLIT_EPS: f64 = 1e-5;

/// Squared projected-space distance below which adjacent split vertices are
/// collapsed into one.
const DEDUP_DIST_SQ: f64 = 1e-18;

/// Minimum projected polygon normal magnitude (2× polygon area) accepted as
/// non-degenerate.
const MIN_NORMAL_LEN: f64 = 1e-12;

/// One vertex of a 3D convex [`DrawPolygon`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PolyVertex {
    /// Homogeneous target-space coordinates `(X, Y, Z, W)` with `W >= NEAR_W_EPS`.
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub w: f64,
    /// Projected 3D target-space coordinates `(X/W, Y/W, Z/W)`.
    pub sx: f64,
    pub sy: f64,
    pub sz: f64,
    /// Local quad coordinates `(lx, ly)` on `z = 0`.
    pub lx: f64,
    pub ly: f64,
    /// Original quad outer edge leaving this vertex (`0 = left`, `1 = top`,
    /// `2 = right`, `3 = bottom`), or `None` for near-plane clip and BSP split
    /// edges (which never receive per-edge AA).
    pub out_edge: Option<u8>,
}

impl PolyVertex {
    fn from_homogeneous(
        x: f64,
        y: f64,
        z: f64,
        w: f64,
        lx: f64,
        ly: f64,
        out_edge: Option<u8>,
    ) -> Option<Self> {
        if !(w >= NEAR_W_EPS
            && x.is_finite()
            && y.is_finite()
            && z.is_finite()
            && w.is_finite()
            && lx.is_finite()
            && ly.is_finite())
        {
            return None;
        }
        let inv_w = 1.0 / w;
        let (sx, sy, sz) = (x * inv_w, y * inv_w, z * inv_w);
        if !(sx.is_finite() && sy.is_finite() && sz.is_finite()) {
            return None;
        }
        Some(Self {
            x,
            y,
            z,
            w,
            sx,
            sy,
            sz,
            lx,
            ly,
            out_edge,
        })
    }

    /// Interpolates along edge `a -> b` at projected-space parameter `t` in
    /// `[0, 1]`, computing the exact perspective-correct homogeneous weight
    /// `s = (t * w_a) / ((1 - t) * w_b + t * w_a)` so `(X/W, Y/W, Z/W)` equals
    /// `(1 - t) * a_proj + t * b_proj` and `(lx, ly)` stays exact on `z = 0`.
    fn lerp_projected(a: Self, b: Self, t: f64, out_edge: Option<u8>) -> Option<Self> {
        let t = t.clamp(0.0, 1.0);
        let one_minus_t = 1.0 - t;
        let denom = one_minus_t * b.w + t * a.w;
        if !(denom > 0.0 && denom.is_finite()) {
            return None;
        }
        let s = (t * a.w / denom).clamp(0.0, 1.0);
        let one_minus_s = 1.0 - s;
        let x = one_minus_s * a.x + s * b.x;
        let y = one_minus_s * a.y + s * b.y;
        let z = one_minus_s * a.z + s * b.z;
        let w = (one_minus_s * a.w + s * b.w).max(NEAR_W_EPS);
        let lx = one_minus_s * a.lx + s * b.lx;
        let ly = one_minus_s * a.ly + s * b.ly;
        Self::from_homogeneous(x, y, z, w, lx, ly, out_edge)
    }

    fn dist_sq_projected(self, other: Self) -> f64 {
        let dx = self.sx - other.sx;
        let dy = self.sy - other.sy;
        let dz = self.sz - other.sz;
        dx * dx + dy * dy + dz * dz
    }
}

/// Which side of a splitting plane a [`DrawPolygon`] lies on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlaneRelation {
    Coplanar,
    Front,
    Back,
    Spanning,
}

/// Outcome of splitting a [`DrawPolygon`] against a plane.
#[derive(Debug)]
pub(crate) enum SplitResult {
    Coplanar(DrawPolygon),
    Front(DrawPolygon),
    Back(DrawPolygon),
    Split {
        front: DrawPolygon,
        back: DrawPolygon,
    },
}

/// A 3D convex polygon in render-pass projected space (`viz::DrawPolygon`).
#[derive(Debug, Clone)]
pub(crate) struct DrawPolygon {
    vertices: Vec<PolyVertex>,
    /// Point lying on the polygon's plane (centroid of the unsplit polygon).
    origin: [f64; 3],
    /// Unit plane normal canonicalized so `normal[2] >= 0.0` (pointing toward
    /// the viewer along `+z`).
    normal: [f64; 3],
    /// Index of the source entry in the caller's sorting-context item table.
    quad_index: usize,
    /// Original back-to-front paint order (`0` = farthest in paint order),
    /// used to preserve deterministic paint order among coplanar polygons.
    order_index: usize,
    /// Whether this polygon was created by at least one BSP split.
    is_split: bool,
}

impl DrawPolygon {
    /// Projects `rect` through `transform`, clips against `w >= NEAR_W_EPS`,
    /// and builds a [`DrawPolygon`]. Returns `None` if the quad is empty,
    /// non-finite, edge-on, or completely behind the near plane.
    pub(crate) fn from_quad(
        rect: RectF,
        transform: &Transform,
        quad_index: usize,
        order_index: usize,
    ) -> Option<Self> {
        if !transform.is_invertible()
            || !transform.has_invertible_2d_projection()
            || !(rect.width > 0.0
                && rect.height > 0.0
                && rect.x.is_finite()
                && rect.y.is_finite()
                && rect.width.is_finite()
                && rect.height.is_finite())
        {
            return None;
        }
        let (rx0, ry0) = (f64::from(rect.x), f64::from(rect.y));
        let (rx1, ry1) = (f64::from(rect.right()), f64::from(rect.bottom()));

        #[derive(Clone, Copy, Default)]
        struct ClipVert {
            x: f64,
            y: f64,
            z: f64,
            w: f64,
            lx: f64,
            ly: f64,
            out_edge: Option<u8>,
        }

        // Cyclic clockwise order matching `wgpu_renderer::project_quad`:
        // top (1), right (2), bottom (3), left (0).
        let corner_spec: [(f64, f64, u8); 4] =
            [(rx0, ry0, 1), (rx1, ry0, 2), (rx1, ry1, 3), (rx0, ry1, 0)];
        let mut quad = [ClipVert::default(); 4];
        for (slot, &(lx, ly, out_edge)) in quad.iter_mut().zip(&corner_spec) {
            let [x, y, z, w] = transform.map_point_4d([lx, ly, 0.0, 1.0]);
            if !(x.is_finite() && y.is_finite() && z.is_finite() && w.is_finite()) {
                return None;
            }
            *slot = ClipVert {
                x,
                y,
                z,
                w,
                lx,
                ly,
                out_edge: Some(out_edge),
            };
        }

        // Sutherland-Hodgman clip against `w >= NEAR_W_EPS` in homogeneous space.
        let mut clipped = Vec::with_capacity(5);
        for i in 0..4 {
            let &a = quad.get(i)?;
            let next_i = match i {
                0 => 1,
                1 => 2,
                2 => 3,
                _ => 0,
            };
            let &b = quad.get(next_i)?;
            let a_in = a.w >= NEAR_W_EPS;
            let b_in = b.w >= NEAR_W_EPS;
            if a_in {
                clipped.push(a);
            }
            if a_in != b_in {
                let denom = b.w - a.w;
                if denom == 0.0 || !denom.is_finite() {
                    continue;
                }
                let t = ((NEAR_W_EPS - a.w) / denom).clamp(0.0, 1.0);
                clipped.push(ClipVert {
                    x: a.x + (b.x - a.x) * t,
                    y: a.y + (b.y - a.y) * t,
                    z: a.z + (b.z - a.z) * t,
                    w: NEAR_W_EPS,
                    lx: a.lx + (b.lx - a.lx) * t,
                    ly: a.ly + (b.ly - a.ly) * t,
                    out_edge: if a_in { None } else { a.out_edge },
                });
            }
        }
        if clipped.len() < 3 {
            return None;
        }

        let mut vertices = Vec::with_capacity(clipped.len());
        for v in clipped {
            vertices.push(PolyVertex::from_homogeneous(
                v.x, v.y, v.z, v.w, v.lx, v.ly, v.out_edge,
            )?);
        }
        dedup_vertices(&mut vertices);
        if vertices.len() < 3 {
            return None;
        }

        let (origin, normal) = compute_plane(&vertices)?;
        Some(Self {
            vertices,
            origin,
            normal,
            quad_index,
            order_index,
            is_split: false,
        })
    }

    pub(crate) fn vertices(&self) -> &[PolyVertex] {
        &self.vertices
    }

    pub(crate) fn origin(&self) -> [f64; 3] {
        self.origin
    }

    pub(crate) fn normal(&self) -> [f64; 3] {
        self.normal
    }

    pub(crate) fn quad_index(&self) -> usize {
        self.quad_index
    }

    pub(crate) fn order_index(&self) -> usize {
        self.order_index
    }

    pub(crate) fn is_split(&self) -> bool {
        self.is_split
    }

    /// Classifies `self` against the plane `(plane_origin, plane_normal)`
    /// without allocating.
    pub(crate) fn classify_against(
        &self,
        plane_origin: [f64; 3],
        plane_normal: [f64; 3],
    ) -> PlaneRelation {
        let mut front = false;
        let mut back = false;
        for v in &self.vertices {
            let d = signed_distance(*v, plane_origin, plane_normal);
            if d > SPLIT_EPS {
                front = true;
            } else if d < -SPLIT_EPS {
                back = true;
            }
            if front && back {
                return PlaneRelation::Spanning;
            }
        }
        match (front, back) {
            (false, false) => PlaneRelation::Coplanar,
            (true, false) => PlaneRelation::Front,
            (false, true) => PlaneRelation::Back,
            (true, true) => PlaneRelation::Spanning,
        }
    }

    /// Splits `self` against `(plane_origin, plane_normal)`, preserving the
    /// exact original plane equation `(origin, normal)` and per-edge AA flags
    /// on both resulting halves.
    pub(crate) fn split_by_plane(
        self,
        plane_origin: [f64; 3],
        plane_normal: [f64; 3],
    ) -> SplitResult {
        match self.classify_against(plane_origin, plane_normal) {
            PlaneRelation::Coplanar => return SplitResult::Coplanar(self),
            PlaneRelation::Front => return SplitResult::Front(self),
            PlaneRelation::Back => return SplitResult::Back(self),
            PlaneRelation::Spanning => {}
        }

        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Side {
            Front,
            On,
            Back,
        }

        let n = self.vertices.len();
        let mut dists = Vec::with_capacity(n);
        let mut sides = Vec::with_capacity(n);
        for &v in &self.vertices {
            let d = signed_distance(v, plane_origin, plane_normal);
            dists.push(d);
            sides.push(if d > SPLIT_EPS {
                Side::Front
            } else if d < -SPLIT_EPS {
                Side::Back
            } else {
                Side::On
            });
        }

        // Track the last strictly non-`On` side so a grazing `On -> On` edge
        // stays attached to the single half-space that actually entered it.
        let mut last_non_on = sides
            .iter()
            .rev()
            .copied()
            .find(|&s| s != Side::On)
            .unwrap_or(Side::Front);

        let mut front_verts = Vec::with_capacity(n.saturating_add(1));
        let mut back_verts = Vec::with_capacity(n.saturating_add(1));

        for i in 0..n {
            let next_i = if i.saturating_add(1) == n {
                0
            } else {
                i.saturating_add(1)
            };
            let (Some(&a), Some(&b), Some(&da), Some(&db), Some(&sa), Some(&sb)) = (
                self.vertices.get(i),
                self.vertices.get(next_i),
                dists.get(i),
                dists.get(next_i),
                sides.get(i),
                sides.get(next_i),
            ) else {
                break;
            };
            if sa != Side::On {
                last_non_on = sa;
            }
            match (sa, sb) {
                (Side::Front, Side::Front) | (Side::Front, Side::On) => {
                    front_verts.push(a);
                }
                (Side::Back, Side::Back) | (Side::Back, Side::On) => {
                    back_verts.push(a);
                }
                (Side::Front, Side::Back) => {
                    front_verts.push(a);
                    let denom = da - db;
                    if denom.abs() > 0.0 && denom.is_finite() {
                        let t = da / denom;
                        if let Some(inter_f) = PolyVertex::lerp_projected(a, b, t, None) {
                            front_verts.push(inter_f);
                            back_verts.push(PolyVertex {
                                out_edge: a.out_edge,
                                ..inter_f
                            });
                        }
                    }
                }
                (Side::Back, Side::Front) => {
                    back_verts.push(a);
                    let denom = da - db;
                    if denom.abs() > 0.0 && denom.is_finite() {
                        let t = da / denom;
                        if let Some(inter_b) = PolyVertex::lerp_projected(a, b, t, None) {
                            back_verts.push(inter_b);
                            front_verts.push(PolyVertex {
                                out_edge: a.out_edge,
                                ..inter_b
                            });
                        }
                    }
                }
                (Side::On, Side::Front) => {
                    // `a` enters `front` along original edge `a -> b`, and
                    // exits `back` along the new BSP cut edge.
                    front_verts.push(a);
                    if last_non_on == Side::Back {
                        back_verts.push(PolyVertex {
                            out_edge: None,
                            ..a
                        });
                    }
                }
                (Side::On, Side::Back) => {
                    // `a` enters `back` along original edge `a -> b`, and
                    // exits `front` along the new BSP cut edge.
                    back_verts.push(a);
                    if last_non_on == Side::Front {
                        front_verts.push(PolyVertex {
                            out_edge: None,
                            ..a
                        });
                    }
                }
                (Side::On, Side::On) => match last_non_on {
                    Side::Front => front_verts.push(a),
                    Side::Back => back_verts.push(a),
                    Side::On => {}
                },
            }
        }

        dedup_vertices(&mut front_verts);
        dedup_vertices(&mut back_verts);

        let front_ok = front_verts.len() >= 3 && has_non_zero_area(&front_verts);
        let back_ok = back_verts.len() >= 3 && has_non_zero_area(&back_verts);

        match (front_ok, back_ok) {
            (true, true) => SplitResult::Split {
                front: DrawPolygon {
                    vertices: front_verts,
                    origin: self.origin,
                    normal: self.normal,
                    quad_index: self.quad_index,
                    order_index: self.order_index,
                    is_split: true,
                },
                back: DrawPolygon {
                    vertices: back_verts,
                    origin: self.origin,
                    normal: self.normal,
                    quad_index: self.quad_index,
                    order_index: self.order_index,
                    is_split: true,
                },
            },
            (true, false) => SplitResult::Front(DrawPolygon {
                vertices: front_verts,
                origin: self.origin,
                normal: self.normal,
                quad_index: self.quad_index,
                order_index: self.order_index,
                is_split: self.is_split,
            }),
            (false, true) => SplitResult::Back(DrawPolygon {
                vertices: back_verts,
                origin: self.origin,
                normal: self.normal,
                quad_index: self.quad_index,
                order_index: self.order_index,
                is_split: self.is_split,
            }),
            (false, false) => SplitResult::Coplanar(self),
        }
    }
}

fn signed_distance(v: PolyVertex, origin: [f64; 3], normal: [f64; 3]) -> f64 {
    (v.sx - origin[0]) * normal[0] + (v.sy - origin[1]) * normal[1] + (v.sz - origin[2]) * normal[2]
}

/// Removes consecutive (and wrap-around) duplicate vertices whose projected 3D
/// distance is below `DEDUP_DIST_SQ`, preserving the outgoing edge tag of the
/// surviving continuation.
fn dedup_vertices(verts: &mut Vec<PolyVertex>) {
    if verts.len() < 2 {
        return;
    }
    let mut write = 0_usize;
    let len = verts.len();
    for read in 0..len {
        let Some(&v) = verts.get(read) else {
            break;
        };
        if write > 0
            && let Some(prev) = verts.get_mut(write.saturating_sub(1))
            && prev.dist_sq_projected(v) <= DEDUP_DIST_SQ
        {
            // Collapse `prev -> v` into `prev`: the edge leaving the collapsed
            // point is now the edge that left `v`.
            prev.out_edge = v.out_edge;
            continue;
        }
        if let Some(slot) = verts.get_mut(write) {
            *slot = v;
            write = write.saturating_add(1);
        }
    }
    verts.truncate(write);
    while verts.len() >= 2 {
        let (Some(&first), Some(&last)) = (verts.first(), verts.last()) else {
            break;
        };
        if first.dist_sq_projected(last) <= DEDUP_DIST_SQ {
            verts.pop();
        } else {
            break;
        }
    }
}

/// Computes the centroid and Newell unit normal (canonicalized with `nz >= 0`)
/// for `vertices` in projected 3D space.
fn compute_plane(vertices: &[PolyVertex]) -> Option<([f64; 3], [f64; 3])> {
    let n = vertices.len();
    if n < 3 {
        return None;
    }
    let (mut cx, mut cy, mut cz) = (0.0_f64, 0.0_f64, 0.0_f64);
    for v in vertices {
        cx += v.sx;
        cy += v.sy;
        cz += v.sz;
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "polygon vertex count is small (3..=5 at construction), exact in f64"
    )]
    let inv_n = 1.0 / (n as f64);
    cx *= inv_n;
    cy *= inv_n;
    cz *= inv_n;

    // Newell's method relative to centroid for shift-invariant numerical stability.
    let (mut nx, mut ny, mut nz) = (0.0_f64, 0.0_f64, 0.0_f64);
    for i in 0..n {
        let next_i = if i.saturating_add(1) == n {
            0
        } else {
            i.saturating_add(1)
        };
        let (Some(a), Some(b)) = (vertices.get(i), vertices.get(next_i)) else {
            return None;
        };
        let (ax, ay, az) = (a.sx - cx, a.sy - cy, a.sz - cz);
        let (bx, by, bz) = (b.sx - cx, b.sy - cy, b.sz - cz);
        nx += (ay - by) * (az + bz);
        ny += (az - bz) * (ax + bx);
        nz += (ax - bx) * (ay + by);
    }
    let len = (nx * nx + ny * ny + nz * nz).sqrt();
    if !(len > MIN_NORMAL_LEN && len.is_finite()) {
        return None;
    }
    let inv_len = 1.0 / len;
    let (mut nx, mut ny, mut nz) = (nx * inv_len, ny * inv_len, nz * inv_len);
    if nz < 0.0 {
        nx = -nx;
        ny = -ny;
        nz = -nz;
    }
    Some(([cx, cy, cz], [nx, ny, nz]))
}

/// Checks whether `vertices` spans non-zero area in 3D projected space.
fn has_non_zero_area(vertices: &[PolyVertex]) -> bool {
    let Some(first) = vertices.first() else {
        return false;
    };
    let mut area2 = 0.0_f64;
    for pair in vertices.get(1..).unwrap_or_default().windows(2) {
        let (Some(a), Some(b)) = (pair.first(), pair.get(1)) else {
            continue;
        };
        let (ux, uy, uz) = (a.sx - first.sx, a.sy - first.sy, a.sz - first.sz);
        let (vx, vy, vz) = (b.sx - first.sx, b.sy - first.sy, b.sz - first.sz);
        let cx = uy * vz - uz * vy;
        let cy = uz * vx - ux * vz;
        let cz = ux * vy - uy * vx;
        area2 += (cx * cx + cy * cy + cz * cz).sqrt();
    }
    area2 > MIN_NORMAL_LEN && area2.is_finite()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit_quad(transform: &Transform) -> DrawPolygon {
        DrawPolygon::from_quad(RectF::new(0.0, 0.0, 100.0, 100.0), transform, 0, 0)
            .expect("valid polygon")
    }

    #[test]
    fn from_quad_computes_canonical_normal_and_preserves_outer_edges() {
        let p = unit_quad(&Transform::translate_3d(10.0, 20.0, 30.0));
        assert_eq!(p.vertices().len(), 4);
        assert!((p.normal()[0]).abs() < 1e-12);
        assert!((p.normal()[1]).abs() < 1e-12);
        assert!((p.normal()[2] - 1.0).abs() < 1e-12);
        assert!((p.origin()[2] - 30.0).abs() < 1e-12);
        let edges: Vec<Option<u8>> = p.vertices().iter().map(|v| v.out_edge).collect();
        assert_eq!(edges, vec![Some(1), Some(2), Some(3), Some(0)]);

        // Flipped winding (scaleX(-1)) still canonicalizes normal to +z.
        let flipped = unit_quad(&Transform::scale(-1.0, 1.0));
        assert!((flipped.normal()[2] - 1.0).abs() < 1e-12);
    }

    #[test]
    fn from_quad_clips_near_plane_and_clears_aa_on_clip_edge() {
        // Perspective d = 100 centered at (50, 50), translated to z = +90 and
        // rotated so z spans [46.7, 133.3] and two corners cross behind w <= 0.
        let pushed = Transform::translate(50.0, 50.0)
            .then(&Transform::perspective(100.0))
            .then(&Transform::translate_3d(0.0, 0.0, 90.0))
            .then(&Transform::rotate_y(60.0))
            .then(&Transform::translate(-50.0, -50.0));
        let poly = unit_quad(&pushed);
        assert!(poly.vertices().len() >= 3);
        assert!(poly.vertices().iter().all(|v| v.w >= NEAR_W_EPS));
        // Synthetic near-plane clip edge has `out_edge == None`.
        assert!(poly.vertices().iter().any(|v| v.out_edge.is_none()));
        // Completely behind camera yields None.
        let behind = Transform::perspective(100.0).then(&Transform::translate_3d(0.0, 0.0, 200.0));
        assert!(
            DrawPolygon::from_quad(RectF::new(0.0, 0.0, 100.0, 100.0), &behind, 0, 0).is_none()
        );
    }

    #[test]
    fn split_by_plane_divides_intersecting_quads_with_exact_perspective_uvs_and_edge_tags() {
        // Two 100x100 quads centered at (50, 50), tilted +45deg and -45deg
        // around Y under perspective(400px). They intersect along x = 50.
        let centered = |deg: f64| {
            Transform::translate(50.0, 50.0)
                .then(&Transform::perspective(400.0))
                .then(&Transform::rotate_y(deg))
                .then(&Transform::translate(-50.0, -50.0))
        };
        let a_tf = centered(45.0);
        let b_tf = centered(-45.0);
        let a = DrawPolygon::from_quad(RectF::new(0.0, 0.0, 100.0, 100.0), &a_tf, 0, 0).unwrap();
        let b = DrawPolygon::from_quad(RectF::new(0.0, 0.0, 100.0, 100.0), &b_tf, 1, 1).unwrap();

        let SplitResult::Split { front, back } = b.split_by_plane(a.origin(), a.normal()) else {
            panic!("expected intersecting quads to split");
        };
        assert!(front.is_split());
        assert!(back.is_split());
        assert_eq!(front.vertices().len(), 4);
        assert_eq!(back.vertices().len(), 4);

        // Every vertex on both halves satisfies b_tf * (lx, ly, 0, 1) == (x, y, z, w)
        // and (x/w, y/w, z/w) == (sx, sy, sz).
        for half in [&front, &back] {
            // Exactly one edge (the BSP split seam) has `out_edge == None`.
            let split_edges = half
                .vertices()
                .iter()
                .filter(|v| v.out_edge.is_none())
                .count();
            assert_eq!(split_edges, 1, "expected exactly 1 split edge without AA");
            for v in half.vertices() {
                let [ex, ey, ez, ew] = b_tf.map_point_4d([v.lx, v.ly, 0.0, 1.0]);
                assert!((ex / ew - v.sx).abs() < 1e-6);
                assert!((ey / ew - v.sy).abs() < 1e-6);
                assert!((ez / ew - v.sz).abs() < 1e-6);
            }
        }
        // The split vertices lie along x = 50, local lx = 50.
        let front_split_xs: Vec<f64> = front
            .vertices()
            .iter()
            .filter(|v| (v.sx - 50.0).abs() < 1e-4)
            .map(|v| v.lx)
            .collect();
        assert_eq!(front_split_xs.len(), 2);
        for lx in front_split_xs {
            assert!((lx - 50.0).abs() < 1e-4, "expected lx=50, got {lx}");
        }
    }

    #[test]
    fn split_through_existing_vertices_marks_diagonal_cut_non_aa() {
        // Square in z=0 plane split diagonally through (0, 0) and (100, 100).
        let sq = unit_quad(&Transform::IDENTITY);
        let inv_s2 = std::f64::consts::FRAC_1_SQRT_2;
        let SplitResult::Split { front, back } =
            sq.split_by_plane([0.0, 0.0, 0.0], [inv_s2, -inv_s2, 0.0])
        else {
            panic!("expected diagonal split");
        };
        assert_eq!(front.vertices().len(), 3);
        assert_eq!(back.vertices().len(), 3);
        assert_eq!(
            front
                .vertices()
                .iter()
                .filter(|v| v.out_edge.is_none())
                .count(),
            1
        );
        assert_eq!(
            back.vertices()
                .iter()
                .filter(|v| v.out_edge.is_none())
                .count(),
            1
        );
    }

    #[test]
    fn touching_cube_faces_do_not_split() {
        // Front face at z = +50, right face at x = +50 spanning z in [-50, +50].
        let front = DrawPolygon::from_quad(
            RectF::new(-50.0, -50.0, 100.0, 100.0),
            &Transform::translate_3d(0.0, 0.0, 50.0),
            0,
            0,
        )
        .unwrap();
        let right = DrawPolygon::from_quad(
            RectF::new(-50.0, -50.0, 100.0, 100.0),
            &Transform::translate_3d(50.0, 0.0, 0.0).then(&Transform::rotate_y(90.0)),
            1,
            1,
        );
        assert!((front.normal()[2] - 1.0).abs() < 1e-12);
        // Exact 90deg rotate_y is edge-on (`has_invertible_2d_projection() == false`) -> None.
        assert!(right.is_none());

        // Under perspective, the right face IS visible and touches the front face along x = 50, z = 50.
        let view = Transform::translate(100.0, 100.0)
            .then(&Transform::perspective(400.0))
            .then(&Transform::rotate_y(20.0));
        let front_p = DrawPolygon::from_quad(
            RectF::new(-50.0, -50.0, 100.0, 100.0),
            &view.then(&Transform::translate_3d(0.0, 0.0, 50.0)),
            0,
            0,
        )
        .unwrap();
        let right_p = DrawPolygon::from_quad(
            RectF::new(-50.0, -50.0, 100.0, 100.0),
            &view
                .then(&Transform::translate_3d(50.0, 0.0, 0.0))
                .then(&Transform::rotate_y(90.0)),
            1,
            1,
        )
        .unwrap();
        assert_eq!(
            right_p.classify_against(front_p.origin(), front_p.normal()),
            PlaneRelation::Back
        );
    }
}
