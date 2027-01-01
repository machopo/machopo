//! GPU `DirectRenderer` on wgpu. Plays the role of Chromium's `SkiaRenderer`
//! plus its output device: every `DrawQuad` becomes a textured quad drawn
//! into a window's swap chain image (`SkiaOutputDevice`), or, with no
//! window (`--headless`, tests), into a texture of its own
//! that frames are read back from (`SkiaOutputDeviceOffscreen`).
//!
//! It draws with the process's one device ([`GpuContext`]). A resource is
//! a shared image a client made on that device ([`GpuSharedImages`]),
//! drawn as it is. Resources a frame no longer references are let go; a
//! shared image lives on while its client holds it.
//!
//! When the device is lost (a driver reset, or `about:gpulost`) the
//! renderer moves to the next one, as Chromium restarts its GPU process,
//! and tells the clients, which make their shared images again; until they
//! do, what was on the old device isn't drawn.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant};

use base::memory_dump::{Counted, Kind};
use base::numerics::{f32_from_f64, saturated_cast};
use crossbeam_channel::Receiver;
use gfx::{PointF, PredefinedColorSpace, RRectF, RectF, Size, Transform};
use protocol::gpu_channel::GpuRasterDrivers;
use protocol::viz::{
    BlendMode, ChildProcessId, CompositorRenderPass, CopyOutputResult, DecodedPictureId, DrawQuad,
    FilterOperation, GpuInfo, MAX_COPY_OUTPUT_BYTES, MAX_TEXTURE_SIZE, Material, RenderPassId,
    ResourceId, SharedImageFormat, SharedQuadState, VideoStreamId, YuvColorSpace, gpu_text,
    is_shared_image,
};
pub use viz_platform::MakeSurface;
#[cfg(test)]
use viz_platform::swap_chain_format;
use viz_platform::{DeviceNeeds, FrameTarget, PlatformPresenter, SurfacePresenter};

use crate::bsp_tree::BspTree;
use crate::decoded_pictures::DecodedPictures;
use crate::display::{
    BeforeTiles, CopyFailure, DirectRenderer, NoMoreTiles, Pixels, RecorderId, SharedImageFailure,
    SharedImageHandle, Tiles, TilesNotDrawn,
};
use crate::draw_polygon::{DrawPolygon, NEAR_W_EPS};
use crate::filters::{
    BackdropUniform, BackdropVertex, EdgeMode, FilterPipelines, FilterTextures, QuadMatrices,
    filter_outset, quad_matrices_at,
};
use crate::gpu_context::{
    GpuContext, GpuError, QUAD_UNIFORM_SIZE, RENDER_PASS_FORMAT, UPLOADED, needs_backdrop,
};
use crate::gpu_raster::GpuRaster;
use crate::gpu_texture::{self, Texture};
use crate::picture_reader::CanvasReading;
use crate::surface_aggregator::AggregatedFrame;
use crate::video::{PlaneConfig, UploadedVideo, VideoPicture};

/// What the shaders of every quad share: what their vertices give a pixel,
/// and how much of it they cover. `rounded_corner::ROUNDED_CLIP_WGSL` is
/// added to it.
pub(crate) const QUAD_WGSL: &str = r#"
struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) clip: vec4<f32>,
    @location(3) @interpolate(flat) clip_rx: vec4<f32>,
    @location(4) @interpolate(flat) clip_ry: vec4<f32>,
    // Linear on the screen, as a distance to a line is (and stays so
    // through a perspective divide, which `perspective` would bring).
    @location(5) @interpolate(linear) edges: vec4<f32>,
};

// A rounded clip takes off what is outside its curves, and an anti-aliased
// edge what of a pixel is past it (its center 0.5 inside covers it whole).
fn quad_coverage(
    position: vec2<f32>,
    clip: vec4<f32>,
    clip_rx: vec4<f32>,
    clip_ry: vec4<f32>,
    edges: vec4<f32>,
) -> f32 {
    let nearest_edge = min(min(edges.x, edges.y), min(edges.z, edges.w));
    let edge_coverage = clamp(nearest_edge + 0.5, 0.0, 1.0);
    return rounded_clip_coverage(position, clip, clip_rx, clip_ry) * edge_coverage;
}
"#;

/// What the shaders share that draw with what WebGL drew.
pub(crate) const DISPLAY_P3_WGSL: &str = r#"
// A color of `display-p3`, as sRGB has it: a more vivid one has more than 1 of something, or
// would have less than nothing.
fn srgb_from_display_p3(color: vec3<f32>) -> vec3<f32> {
    // Both have sRGB's curve.
    let light = select(
        pow((color + 0.055) / 1.055, vec3<f32>(2.4)),
        color / 12.92,
        color <= vec3<f32>(0.04045),
    );
    let of_srgb = max(
        vec3<f32>(
            dot(light, vec3<f32>(1.2249402, -0.22494018, 0.0)),
            dot(light, vec3<f32>(-0.042056955, 1.0420569, 0.0)),
            dot(light, vec3<f32>(-0.019637555, -0.07863605, 1.0982736)),
        ),
        vec3<f32>(0.0),
    );
    return select(
        1.055 * pow(of_srgb, vec3<f32>(1.0 / 2.4)) - 0.055,
        of_srgb * 12.92,
        of_srgb <= vec3<f32>(0.0031308),
    );
}
"#;

/// The quads' shader, of all but videos' (`video::VIDEO_WGSL`):
/// [`QUAD_WGSL`] is added to it.
pub(crate) const SHADER: &str = r#"
@vertex
fn vs_main(
    @location(0) position: vec4<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) clip: vec4<f32>,
    @location(4) clip_rx: vec4<f32>,
    @location(5) clip_ry: vec4<f32>,
    @location(6) edges: vec4<f32>,
) -> VsOut {
    var out: VsOut;
    out.position = position;
    out.uv = uv;
    out.color = color;
    out.clip = clip;
    out.clip_rx = clip_rx;
    out.clip_ry = clip_ry;
    out.edges = edges;
    return out;
}

@group(0) @binding(0) var quad_texture: texture_2d<f32>;
@group(0) @binding(1) var quad_sampler: sampler;

// The color matrices a quad drawing a pass multiplies in (`QuadMatrices`):
// the first `count.x` of `m`, in order; none for other quads. `count.yz`:
// the pixel `backdrop_texture` starts at.
struct QuadMatrices {
    count: vec4<u32>,
    m: array<array<vec4<f32>, 5>, 8>,
}
@group(1) @binding(0) var<uniform> quad_matrices: QuadMatrices;

fn quad_color(in: VsOut) -> vec4<f32> {
    // Texture and color are both premultiplied.
    let coverage = quad_coverage(in.position.xy, in.clip, in.clip_rx, in.clip_ry, in.edges);
    // What is sampled through the matrices before the quad's opacity, as
    // a pass's filters come before its effect's opacity.
    var sampled = textureSample(quad_texture, quad_sampler, in.uv);
    for (var i = 0u; i < min(quad_matrices.count.x, 8u); i++) {
        sampled = color_matrix(sampled, quad_matrices.m[i]);
    }
    return sampled * in.color * coverage;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return quad_color(in);
}

// What the target has where the quad is, before it.
@group(2) @binding(0) var backdrop_texture: texture_2d<f32>;

// How the quad is mixed with it (`Blending::Mixed`).
override mix_mode: u32 = 0u;

// Less than any difference of colors of 8 bits that aren't the same.
const NEAR_ZERO: f32 = 0.00001;

// The blend functions of compositing 1 (section 9), of colors that aren't
// premultiplied: `b` what is there, `s` the quad's. A page may mix with what
// is another site's, and time how long the frame takes: they do the same
// whatever the colors, with `select` and no branches.

fn hard_light(b: vec3<f32>, s: vec3<f32>) -> vec3<f32> {
    let t = 2.0 * s - 1.0;
    return select(b + t - b * t, b * 2.0 * s, s <= vec3<f32>(0.5));
}

fn color_dodge(b: vec3<f32>, s: vec3<f32>) -> vec3<f32> {
    return min(b / max(1.0 - s, vec3<f32>(NEAR_ZERO)), vec3<f32>(1.0));
}

fn color_burn(b: vec3<f32>, s: vec3<f32>) -> vec3<f32> {
    return 1.0 - min((1.0 - b) / max(s, vec3<f32>(NEAR_ZERO)), vec3<f32>(1.0));
}

fn soft_light(b: vec3<f32>, s: vec3<f32>) -> vec3<f32> {
    let d = select(sqrt(b), ((16.0 * b - 12.0) * b + 4.0) * b, b <= vec3<f32>(0.25));
    return select(
        b + (2.0 * s - 1.0) * (d - b),
        b - (1.0 - 2.0 * s) * b * (1.0 - b),
        s <= vec3<f32>(0.5),
    );
}

fn lum(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.3, 0.59, 0.11));
}

fn least(c: vec3<f32>) -> f32 {
    return min(c.r, min(c.g, c.b));
}

fn most(c: vec3<f32>) -> f32 {
    return max(c.r, max(c.g, c.b));
}

// `SetLum`, with its `ClipColor`.
fn set_lum(color: vec3<f32>, l: f32) -> vec3<f32> {
    let c = color + (l - lum(color));
    let n = least(c);
    let x = most(c);
    let up = select(c, l + (c - l) * l / max(l - n, NEAR_ZERO), n < 0.0);
    return select(up, l + (up - l) * (1.0 - l) / max(x - l, NEAR_ZERO), x > 1.0);
}

// `SetSat`: its least 0, its most `s`, the one between them as far between
// as it was.
fn set_sat(c: vec3<f32>, s: f32) -> vec3<f32> {
    return (c - least(c)) * s / max(most(c) - least(c), NEAR_ZERO);
}

fn sat(c: vec3<f32>) -> f32 {
    return most(c) - least(c);
}

fn mix_colors(b: vec3<f32>, s: vec3<f32>) -> vec3<f32> {
    switch mix_mode {
        case 0u: { return b * s; }
        case 1u: { return hard_light(s, b); }
        case 2u: { return min(b, s); }
        case 3u: { return max(b, s); }
        case 4u: { return color_dodge(b, s); }
        case 5u: { return color_burn(b, s); }
        case 6u: { return hard_light(b, s); }
        case 7u: { return soft_light(b, s); }
        case 8u: { return abs(b - s); }
        case 9u: { return b + s - 2.0 * b * s; }
        case 10u: { return set_lum(set_sat(s, sat(b)), lum(b)); }
        case 11u: { return set_lum(set_sat(b, sat(s)), lum(b)); }
        case 12u: { return set_lum(s, lum(b)); }
        default: { return set_lum(b, lum(s)); }
    }
}

fn unpremultiplied(c: vec4<f32>) -> vec3<f32> {
    return min(c.rgb / max(c.a, NEAR_ZERO), vec3<f32>(1.0));
}

// Mixed only as much as there is something to mix with; the pipeline then
// puts it over that.
@fragment
fn fs_mix(in: VsOut) -> @location(0) vec4<f32> {
    let color = quad_color(in);
    let at = vec2<i32>(in.position.xy) - vec2<i32>(quad_matrices.count.yz);
    let backdrop = textureLoad(backdrop_texture, at, 0);
    let s = unpremultiplied(color);
    let mixed = mix(s, mix_colors(unpremultiplied(backdrop), s), backdrop.a);
    return vec4<f32>(mixed * color.a, color.a);
}

@fragment
fn fs_unpremultiplied(in: VsOut) -> @location(0) vec4<f32> {
    let coverage = quad_coverage(in.position.xy, in.clip, in.clip_rx, in.clip_ry, in.edges);
    let sampled = textureSample(quad_texture, quad_sampler, in.uv);
    return vec4<f32>(sampled.rgb * sampled.a, sampled.a) * in.color * coverage;
}

@fragment
fn fs_display_p3(in: VsOut) -> @location(0) vec4<f32> {
    let coverage = quad_coverage(in.position.xy, in.clip, in.clip_rx, in.clip_ry, in.edges);
    let sampled = textureSample(quad_texture, quad_sampler, in.uv);
    // A page may have more of a color than of its alpha, for it to be added to what is
    // under it. It is here too, even where there is no alpha at all.
    let alpha = max(sampled.a, 0.0001);
    let color = srgb_from_display_p3(sampled.rgb / alpha) * alpha;
    return vec4<f32>(color, sampled.a) * in.color * coverage;
}

@fragment
fn fs_unpremultiplied_display_p3(in: VsOut) -> @location(0) vec4<f32> {
    let coverage = quad_coverage(in.position.xy, in.clip, in.clip_rx, in.clip_ry, in.edges);
    let sampled = textureSample(quad_texture, quad_sampler, in.uv);
    let color = srgb_from_display_p3(sampled.rgb);
    return vec4<f32>(color * sampled.a, sampled.a) * in.color * coverage;
}
"#;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Vertex {
    /// Clip space, homogeneous (`w` preserved for perspective-correct UV).
    position: [f32; 4],
    uv: [f32; 2],
    color: [f32; 4],
    /// The quad's rounded clip, in the output's pixels: its rect as (x0,
    /// y0, x1, y1), none when `x1 < x0`, and its corners' radii.
    clip: [f32; 4],
    clip_rx: [f32; 4],
    clip_ry: [f32; 4],
    /// The output's pixels from here to the quad's left, top, right and
    /// bottom edges, inside, where they are anti-aliased; [`NO_EDGE`]
    /// where they aren't.
    edges: [f32; 4],
}

/// The distance to an edge that isn't anti-aliased: far enough that the
/// whole quad is covered.
const NO_EDGE: f32 = 1.0e6;

/// How close two edges are to be one (cc's `kAAEpsilon`, as SkiaRenderer
/// finds a quad's edges on its layer's).
const AA_EPSILON: f32 = 1.0 / 1024.0;

/// Maximum screen-space miter outset (in output pixels) for an AA corner under
/// perspective.
const MAX_AA_MITER: f64 = 2.0;

/// One vertex of a projected, near-plane-clipped quad polygon (3..=5 vertices
/// before fan triangulation).
#[derive(Clone, Copy)]
struct ProjectedVertex {
    /// Homogeneous target pixel coordinates `(X, Y, W)` with `W >= NEAR_W_EPS`.
    x: f64,
    y: f64,
    w: f64,
    /// Local quad coordinate `(lx, ly)` on `z = 0`.
    lx: f64,
    ly: f64,
    /// Signed screen-space pixel distance to the quad's left, top, right, and
    /// bottom edges (`NO_EDGE` where not anti-aliased).
    edges: [f32; 4],
}

impl Default for ProjectedVertex {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            lx: 0.0,
            ly: 0.0,
            edges: [NO_EDGE; 4],
        }
    }
}

/// Projects `rect` through `transform` (4×4 `f64`), clips against the near
/// plane `w >= NEAR_W_EPS`, and applies per-edge anti-aliasing on edges lying
/// on `layer_rect`.
///
/// Returns `([ProjectedVertex; 5], count)` with `count` in `3..=5` in cyclic
/// polygon order, or `None` when the quad is empty, edge-on/non-finite, or
/// completely behind the camera plane.
fn project_quad(
    rect: RectF,
    transform: &Transform,
    layer_rect: Option<RectF>,
) -> Option<([ProjectedVertex; 5], usize)> {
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
    let aa = quad_aa_flags(rect, transform, layer_rect);

    let (rx0, ry0) = (f64::from(rect.x), f64::from(rect.y));
    let (rx1, ry1) = (f64::from(rect.right()), f64::from(rect.bottom()));

    // Fast path: constant positive `w` across `z = 0` (2D affine and
    // non-perspective 3D transforms such as `translate3d`, `rotateY` without
    // perspective, `scaleZ(0)`, or `perspective(d) * translateZ(z < d)`).
    let m = &transform.0;
    if m[3] == 0.0 && m[7] == 0.0 && m[15] > 0.0 && m[15].is_finite() {
        let inv_w = if m[15] == 1.0 { 1.0 } else { 1.0 / m[15] };
        let (a, b, c, d, e, f) = (
            m[0] * inv_w,
            m[1] * inv_w,
            m[4] * inv_w,
            m[5] * inv_w,
            m[12] * inv_w,
            m[13] * inv_w,
        );
        let area = (a * d - b * c).abs();
        let len_x = a.hypot(b);
        let len_y = c.hypot(d);
        if !(area > 0.0 && area.is_finite() && len_x > 0.0 && len_y > 0.0) {
            return None;
        }
        let per_x = area / len_y;
        let per_y = area / len_x;
        let out_x = |enabled: bool| if enabled { 0.5 / per_x } else { 0.0 };
        let out_y = |enabled: bool| if enabled { 0.5 / per_y } else { 0.0 };
        let (x0, x1) = (rx0 - out_x(aa[0]), rx1 + out_x(aa[2]));
        let (y0, y1) = (ry0 - out_y(aa[1]), ry1 + out_y(aa[3]));
        let make = |lx: f64, ly: f64| {
            let edge = |enabled: bool, dist: f64| {
                if enabled { f32_from_f64(dist) } else { NO_EDGE }
            };
            ProjectedVertex {
                x: a * lx + c * ly + e,
                y: b * lx + d * ly + f,
                w: 1.0,
                lx,
                ly,
                edges: [
                    edge(aa[0], (lx - rx0) * per_x),
                    edge(aa[1], (ly - ry0) * per_y),
                    edge(aa[2], (rx1 - lx) * per_x),
                    edge(aa[3], (ry1 - ly) * per_y),
                ],
            }
        };
        let tl = make(x0, y0);
        let tr = make(x1, y0);
        let br = make(x1, y1);
        let bl = make(x0, y1);
        return Some(([tl, tr, br, bl, tl], 4));
    }

    // Projective path: clip the 4-gon against `w >= NEAR_W_EPS` in homogeneous
    // space before any perspective division.
    #[derive(Clone, Copy, Default)]
    struct ClipVert {
        x: f64,
        y: f64,
        w: f64,
        lx: f64,
        ly: f64,
        /// Original quad edge (0=left, 1=top, 2=right, 3=bottom) leaving this
        /// vertex; `None` for the synthetic near-plane clip boundary.
        out_edge: Option<u8>,
    }

    let corner_spec: [(f64, f64, u8); 4] = [
        (rx0, ry0, 1), // top: tl -> tr
        (rx1, ry0, 2), // right: tr -> br
        (rx1, ry1, 3), // bottom: br -> bl
        (rx0, ry1, 0), // left: bl -> tl
    ];
    let mut quad = [ClipVert::default(); 4];
    for (slot, &(lx, ly, out_edge)) in quad.iter_mut().zip(&corner_spec) {
        let [x, y, _, w] = transform.map_point_4d([lx, ly, 0.0, 1.0]);
        if !(x.is_finite() && y.is_finite() && w.is_finite()) {
            return None;
        }
        *slot = ClipVert {
            x,
            y,
            w,
            lx,
            ly,
            out_edge: Some(out_edge),
        };
    }

    // Sutherland-Hodgman clip against the single half-space `w >= NEAR_W_EPS`.
    let mut clipped = [ClipVert::default(); 5];
    let mut count = 0usize;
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
        if a_in && let Some(slot) = clipped.get_mut(count) {
            *slot = a;
            count = count.saturating_add(1);
        }
        if a_in != b_in {
            let denom = b.w - a.w;
            if denom == 0.0 || !denom.is_finite() {
                continue;
            }
            let t = ((NEAR_W_EPS - a.w) / denom).clamp(0.0, 1.0);
            let inter = ClipVert {
                x: a.x + (b.x - a.x) * t,
                y: a.y + (b.y - a.y) * t,
                w: NEAR_W_EPS,
                lx: a.lx + (b.lx - a.lx) * t,
                ly: a.ly + (b.ly - a.ly) * t,
                out_edge: if a_in { None } else { a.out_edge },
            };
            if let Some(slot) = clipped.get_mut(count) {
                *slot = inter;
                count = count.saturating_add(1);
            }
        }
    }
    if count < 3 {
        return None;
    }

    // Screen-space positions and polygon centroid for consistent inward normals
    // regardless of whether the transform flips winding.
    let mut screen = [(0.0_f64, 0.0_f64); 5];
    let (mut sum_x, mut sum_y) = (0.0_f64, 0.0_f64);
    for (s, v) in screen.iter_mut().zip(clipped.iter()).take(count) {
        let sx = v.x / v.w;
        let sy = v.y / v.w;
        if !(sx.is_finite() && sy.is_finite()) {
            return None;
        }
        *s = (sx, sy);
        sum_x += sx;
        sum_y += sy;
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "count is in 3..=5, exact in f64"
    )]
    let inv_n = 1.0 / (count as f64);
    let (cx, cy) = (sum_x * inv_n, sum_y * inv_n);

    // Inward unit normal and anchor point `(nx, ny, px, py)` for each clipped
    // polygon edge, plus the four original quad AA edge equations.
    let mut poly_edges: [Option<(f64, f64, f64, f64)>; 5] = [None; 5];
    let mut aa_lines: [Option<(f64, f64, f64, f64)>; 4] = [None; 4];
    for i in 0..count {
        let next_i = if i.saturating_add(1) == count {
            0
        } else {
            i.saturating_add(1)
        };
        let (Some(&(px, py)), Some(&(qx, qy)), Some(v)) =
            (screen.get(i), screen.get(next_i), clipped.get(i))
        else {
            return None;
        };
        let (ex, ey) = (qx - px, qy - py);
        let len = ex.hypot(ey);
        if len > 1e-6 && len.is_finite() {
            let (mut nx, mut ny) = (-ey / len, ex / len);
            if nx * (cx - px) + ny * (cy - py) < 0.0 {
                nx = -nx;
                ny = -ny;
            }
            if let Some(slot) = poly_edges.get_mut(i) {
                *slot = Some((nx, ny, px, py));
            }
            if let Some(k) = v.out_edge.map(usize::from)
                && aa.get(k).copied().unwrap_or(false)
                && let Some(line_slot) = aa_lines.get_mut(k)
            {
                *line_slot = Some((nx, ny, px, py));
            }
        }
    }

    // Outset AA outer edges by 0.5 screen pixels so fragments spanning
    // [-0.5, 0.0] outside the edge are rasterized for smooth coverage.
    if aa.iter().any(|&enabled| enabled)
        && let Some(inv_h) = transform.inverse_2d_projection()
    {
        let mut outset = clipped;
        for i in 0..count {
            let prev_i = i.checked_sub(1).unwrap_or(count.saturating_sub(1));
            let (Some(&prev_v), Some(&curr_v), Some(&(sx, sy))) =
                (clipped.get(prev_i), clipped.get(i), screen.get(i))
            else {
                continue;
            };
            let s_prev = if prev_v
                .out_edge
                .is_some_and(|k| aa.get(usize::from(k)).copied().unwrap_or(false))
            {
                0.5
            } else {
                0.0
            };
            let s_curr = if curr_v
                .out_edge
                .is_some_and(|k| aa.get(usize::from(k)).copied().unwrap_or(false))
            {
                0.5
            } else {
                0.0
            };
            if s_prev == 0.0 && s_curr == 0.0 {
                continue;
            }
            let delta = match (
                poly_edges.get(prev_i).copied().flatten(),
                poly_edges.get(i).copied().flatten(),
            ) {
                (Some((nx0, ny0, ..)), Some((nx1, ny1, ..))) => {
                    let det = nx0 * ny1 - ny0 * nx1;
                    if det.abs() > 0.1 {
                        let mut dx_s = (-s_prev * ny1 + s_curr * ny0) / det;
                        let mut dy_s = (-nx0 * s_curr + nx1 * s_prev) / det;
                        let len = dx_s.hypot(dy_s);
                        if len > MAX_AA_MITER && len.is_finite() {
                            let scale = MAX_AA_MITER / len;
                            dx_s *= scale;
                            dy_s *= scale;
                        }
                        Some((dx_s, dy_s))
                    } else {
                        let bx = -(nx0 + nx1);
                        let by = -(ny0 + ny1);
                        let blen = bx.hypot(by);
                        let shift = s_prev.max(s_curr);
                        (blen > 1e-6).then(|| (bx / blen * shift, by / blen * shift))
                    }
                }
                (Some((nx, ny, ..)), None) => Some((-nx * s_prev, -ny * s_prev)),
                (None, Some((nx, ny, ..))) => Some((-nx * s_curr, -ny * s_curr)),
                (None, None) => None,
            };
            let Some((dx_s, dy_s)) = delta else {
                continue;
            };
            let (nsx, nsy) = (sx + dx_s, sy + dy_s);
            let [lx_h, ly_h, _, lw_h] = inv_h.map_point_4d([nsx, nsy, 0.0, 1.0]);
            if lw_h > NEAR_W_EPS && lw_h.is_finite() {
                let (nlx, nly) = (lx_h / lw_h, ly_h / lw_h);
                let [nx, ny, _, nw] = transform.map_point_4d([nlx, nly, 0.0, 1.0]);
                if nw >= NEAR_W_EPS
                    && nx.is_finite()
                    && ny.is_finite()
                    && nw.is_finite()
                    && let Some(slot) = outset.get_mut(i)
                {
                    slot.x = nx;
                    slot.y = ny;
                    slot.w = nw;
                    slot.lx = nlx;
                    slot.ly = nly;
                }
            }
        }
        clipped = outset;
    }

    let mut out = [ProjectedVertex::default(); 5];
    for (slot, v) in out.iter_mut().zip(clipped.iter()).take(count) {
        let sx = v.x / v.w;
        let sy = v.y / v.w;
        if !(sx.is_finite() && sy.is_finite()) {
            return None;
        }
        let eval = |line: Option<(f64, f64, f64, f64)>| match line {
            Some((nx, ny, px, py)) => f32_from_f64(nx * (sx - px) + ny * (sy - py)),
            None => NO_EDGE,
        };
        *slot = ProjectedVertex {
            x: v.x,
            y: v.y,
            w: v.w,
            lx: v.lx,
            ly: v.ly,
            edges: [
                eval(aa_lines[0]),
                eval(aa_lines[1]),
                eval(aa_lines[2]),
                eval(aa_lines[3]),
            ],
        };
    }
    Some((out, count))
}

/// Computes per-edge anti-aliasing flags for the four edges of `rect`
/// (`[left, top, right, bottom]`) relative to its layer's `layer_rect`.
fn quad_aa_flags(rect: RectF, transform: &Transform, layer_rect: Option<RectF>) -> [bool; 4] {
    let aligned = transform.as_translation().is_some()
        && [
            transform.map_point_2d(PointF::new(rect.x, rect.y)),
            transform.map_point_2d(PointF::new(rect.right(), rect.bottom())),
        ]
        .iter()
        .all(|p| p.is_some_and(|p| p.x.fract() == 0.0 && p.y.fract() == 0.0));
    let on = |a: f32, b: f32| (a - b).abs() < AA_EPSILON;
    match layer_rect {
        Some(layer) if !aligned => [
            on(rect.x, layer.x),
            on(rect.y, layer.y),
            on(rect.right(), layer.right()),
            on(rect.bottom(), layer.bottom()),
        ],
        _ => [false; 4],
    }
}

/// Converts a BSP-output [`DrawPolygon`] into [`ProjectedVertex`]es ready for
/// fan triangulation, applying 0.5 px per-edge anti-aliasing ONLY to edges
/// that still carry an original outer quad edge tag (`out_edge == Some(k)`
/// with `aa[k]`). BSP split edges and near-plane clip edges stay un-outset
/// and carry [`NO_EDGE`] so adjacent split halves meet seamlessly.
fn project_polygon(
    poly: &DrawPolygon,
    rect: RectF,
    to_target: &Transform,
    layer_rect: Option<RectF>,
) -> Option<Vec<ProjectedVertex>> {
    let verts = poly.vertices();
    let count = verts.len();
    if count < 3 {
        return None;
    }
    let aa = quad_aa_flags(rect, to_target, layer_rect);

    let (mut sum_x, mut sum_y) = (0.0_f64, 0.0_f64);
    for v in verts {
        if !(v.sx.is_finite() && v.sy.is_finite()) {
            return None;
        }
        sum_x += v.sx;
        sum_y += v.sy;
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "polygon vertex count is small relative to 2^53 mantissa"
    )]
    let inv_n = 1.0 / (count as f64);
    let (cx, cy) = (sum_x * inv_n, sum_y * inv_n);

    let mut poly_edges: Vec<Option<(f64, f64, f64, f64)>> = vec![None; count];
    let mut aa_lines: [Option<(f64, f64, f64, f64)>; 4] = [None; 4];
    for i in 0..count {
        let next_i = if i.saturating_add(1) == count {
            0
        } else {
            i.saturating_add(1)
        };
        let (Some(a), Some(b)) = (verts.get(i), verts.get(next_i)) else {
            return None;
        };
        let (ex, ey) = (b.sx - a.sx, b.sy - a.sy);
        let len = ex.hypot(ey);
        if len > 1e-6 && len.is_finite() {
            let (mut nx, mut ny) = (-ey / len, ex / len);
            if nx * (cx - a.sx) + ny * (cy - a.sy) < 0.0 {
                nx = -nx;
                ny = -ny;
            }
            if let Some(slot) = poly_edges.get_mut(i) {
                *slot = Some((nx, ny, a.sx, a.sy));
            }
            if let Some(k) = a.out_edge.map(usize::from)
                && aa.get(k).copied().unwrap_or(false)
                && let Some(line_slot) = aa_lines.get_mut(k)
            {
                *line_slot = Some((nx, ny, a.sx, a.sy));
            }
        }
    }

    let mut working = verts.to_vec();
    if aa_lines.iter().any(Option::is_some)
        && let Some(inv_h) = to_target.inverse_2d_projection()
    {
        for i in 0..count {
            let prev_i = i.checked_sub(1).unwrap_or(count.saturating_sub(1));
            let (Some(prev_v), Some(curr_v)) = (verts.get(prev_i), verts.get(i)) else {
                continue;
            };
            let s_prev = if prev_v
                .out_edge
                .is_some_and(|k| aa.get(usize::from(k)).copied().unwrap_or(false))
            {
                0.5
            } else {
                0.0
            };
            let s_curr = if curr_v
                .out_edge
                .is_some_and(|k| aa.get(usize::from(k)).copied().unwrap_or(false))
            {
                0.5
            } else {
                0.0
            };
            if s_prev == 0.0 && s_curr == 0.0 {
                continue;
            }
            let delta = match (
                poly_edges.get(prev_i).copied().flatten(),
                poly_edges.get(i).copied().flatten(),
            ) {
                (Some((nx0, ny0, ..)), Some((nx1, ny1, ..))) => {
                    let det = nx0 * ny1 - ny0 * nx1;
                    if det.abs() > 0.1 {
                        // When one adjacent edge is a non-AA BSP split edge
                        // (`s = 0`), this solves `n_split · delta = 0`, sliding
                        // the vertex strictly along the split line with zero bleed.
                        let mut dx_s = (-s_prev * ny1 + s_curr * ny0) / det;
                        let mut dy_s = (-nx0 * s_curr + nx1 * s_prev) / det;
                        let len = dx_s.hypot(dy_s);
                        if len > MAX_AA_MITER && len.is_finite() {
                            let scale = MAX_AA_MITER / len;
                            dx_s *= scale;
                            dy_s *= scale;
                        }
                        Some((dx_s, dy_s))
                    } else if s_prev > 0.0 && s_curr > 0.0 {
                        let bx = -(nx0 + nx1);
                        let by = -(ny0 + ny1);
                        let blen = bx.hypot(by);
                        let shift = s_prev.max(s_curr);
                        (blen > 1e-6).then(|| (bx / blen * shift, by / blen * shift))
                    } else {
                        // Grazing split seam nearly parallel to an AA edge:
                        // skip outset so the split edge never shifts across the cut.
                        None
                    }
                }
                (Some((nx, ny, ..)), None) if s_prev > 0.0 => Some((-nx * s_prev, -ny * s_prev)),
                (None, Some((nx, ny, ..))) if s_curr > 0.0 => Some((-nx * s_curr, -ny * s_curr)),
                _ => None,
            };
            let Some((dx_s, dy_s)) = delta else {
                continue;
            };
            let (nsx, nsy) = (curr_v.sx + dx_s, curr_v.sy + dy_s);
            let [lx_h, ly_h, _, lw_h] = inv_h.map_point_4d([nsx, nsy, 0.0, 1.0]);
            if lw_h > NEAR_W_EPS && lw_h.is_finite() {
                let (nlx, nly) = (lx_h / lw_h, ly_h / lw_h);
                let [nx, ny, nz, nw] = to_target.map_point_4d([nlx, nly, 0.0, 1.0]);
                if nw >= NEAR_W_EPS
                    && nx.is_finite()
                    && ny.is_finite()
                    && nz.is_finite()
                    && nw.is_finite()
                    && let Some(slot) = working.get_mut(i)
                {
                    slot.x = nx;
                    slot.y = ny;
                    slot.z = nz;
                    slot.w = nw;
                    slot.sx = nx / nw;
                    slot.sy = ny / nw;
                    slot.sz = nz / nw;
                    slot.lx = nlx;
                    slot.ly = nly;
                }
            }
        }
    }

    let mut out = Vec::with_capacity(count);
    for v in &working {
        if !(v.sx.is_finite() && v.sy.is_finite()) {
            return None;
        }
        let eval = |line: Option<(f64, f64, f64, f64)>| match line {
            Some((nx, ny, px, py)) => f32_from_f64(nx * (v.sx - px) + ny * (v.sy - py)),
            None => NO_EDGE,
        };
        out.push(ProjectedVertex {
            x: v.x,
            y: v.y,
            w: v.w,
            lx: v.lx,
            ly: v.ly,
            edges: [
                eval(aa_lines[0]),
                eval(aa_lines[1]),
                eval(aa_lines[2]),
                eval(aa_lines[3]),
            ],
        });
    }
    Some(out)
}

/// Converts homogeneous target pixel coordinates `(x, y, w)` into normalized
/// WebGPU clip space `[cx, cy, 0, cw]` for an output of `size`, dividing by
/// `max_w` (uniform across a polygon) to keep `f32` precision optimal without
/// altering screen projection or perspective interpolation ratios.
fn to_clip_space(size: Size, x: f64, y: f64, w: f64, max_w: f64) -> Option<[f32; 4]> {
    if size.is_empty() || !(max_w > 0.0 && max_w.is_finite()) {
        return None;
    }
    let scale = 1.0 / max_w;
    let (x, y, w) = (x * scale, y * scale, w * scale);
    let (tw, th) = (f64::from(size.width), f64::from(size.height));
    let cx = f32_from_f64(2.0 * x / tw - w);
    let cy = f32_from_f64(w - 2.0 * y / th);
    let cw = f32_from_f64(w);
    (cx.is_finite() && cy.is_finite() && cw.is_finite() && cw > 0.0).then_some([cx, cy, 0.0, cw])
}

#[cfg(test)]
type Corners = [([f32; 2], [f32; 2], [f32; 4]); 4];

#[cfg(test)]
fn corners(
    rect: RectF,
    uv: RectF,
    transform: &Transform,
    layer_rect: Option<RectF>,
) -> Option<Corners> {
    let (poly, count) = project_quad(rect, transform, layer_rect)?;
    if count != 4 {
        return None;
    }
    let convert = |v: ProjectedVertex| {
        (
            [f32_from_f64(v.x / v.w), f32_from_f64(v.y / v.w)],
            [
                f32_from_f64(
                    f64::from(uv.x)
                        + (v.lx - f64::from(rect.x)) / f64::from(rect.width) * f64::from(uv.width),
                ),
                f32_from_f64(
                    f64::from(uv.y)
                        + (v.ly - f64::from(rect.y)) / f64::from(rect.height)
                            * f64::from(uv.height),
                ),
            ],
            v.edges,
        )
    };
    // Cyclic order [tl, tr, br, bl] -> legacy test order [tl, tr, bl, br].
    Some([
        convert(poly[0]),
        convert(poly[1]),
        convert(poly[3]),
        convert(poly[2]),
    ])
}

/// `texels`, of a picture of `size` as it is to be seen, where its lowest row is the first
/// one: from below, upwards.
fn upside_down(texels: RectF, size: Size) -> RectF {
    let RectF {
        x,
        y,
        width,
        height,
    } = texels;
    RectF::new(x, size.height as f32 - y, width, -height)
}

/// Whether sampling bilinearly would draw `rect` as nearest does: it is
/// only moved, to whole pixels, from whole texels of `tex_coord_rect` of
/// its size, upside down or not (Skia's `FilterAndMipmapHaveNoEffect`,
/// which makes such a draw nearest whatever was asked).
fn filter_has_no_effect(rect: RectF, tex_coord_rect: RectF, transform: &Transform) -> bool {
    let Some(offset) = transform.as_translation() else {
        return false;
    };
    let whole = |v: f32| v.fract() == 0.0;
    whole(rect.x + offset.x)
        && whole(rect.y + offset.y)
        && whole(tex_coord_rect.x)
        && whole(tex_coord_rect.y)
        && rect.width == tex_coord_rect.width
        && rect.height == tex_coord_rect.height.abs()
}

/// Which of its rows a picture's memory has first (Chromium's `GrSurfaceOrigin`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SurfaceOrigin {
    TopLeft,
    /// The lowest, as OpenGL has it.
    BottomLeft,
}

/// Whether a picture's colors are multiplied by their alpha already (Skia's
/// `SkAlphaType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum AlphaType {
    Premultiplied,
    Unpremultiplied,
}

#[derive(Clone)]
pub(crate) struct UploadedResource {
    pub(crate) size: Size,
    pub(crate) origin: SurfaceOrigin,
    pub(crate) alpha_type: AlphaType,
    pub(crate) color_space: PredefinedColorSpace,
    /// Sampled at the nearest texel (a tile), or bilinearly (a canvas's
    /// layer, `nearest_neighbor: false`).
    pub(crate) bind_group: wgpu::BindGroup,
    /// Made when first drawn so: few are (a tile never is), and making
    /// one costs the thread that rasters as much as the other did.
    pub(crate) linear_bind_group: Arc<OnceLock<wgpu::BindGroup>>,
    pub(crate) view: wgpu::TextureView,
    /// Kept for the bind groups, and written over when it is used again.
    pub(crate) texture: Texture,
}

/// What a shared image holds: its texture, and the device it is on.
struct SharedImageBacking {
    generation: u64,
    uploaded: UploadedResource,
    whose: TextureOwner,
}

/// What `image`, which isn't a video's picture, is drawn by on `gpu`: `None` if it is on
/// another device.
pub(crate) fn uploaded<'a>(
    gpu: &GpuContext,
    image: &'a SharedImageHandle,
) -> Option<&'a UploadedResource> {
    let backing = image.downcast_ref::<SharedImageBacking>()?;
    (backing.generation == gpu.generation).then_some(&backing.uploaded)
}

/// `tile`, drawn on `gpu`, as a shared image.
pub(crate) fn shared_image_of_tile(gpu: &GpuContext, tile: UploadedResource) -> SharedImageHandle {
    Arc::new(SharedImageBacking {
        generation: gpu.generation,
        uploaded: tile,
        whose: TextureOwner::Pool(Arc::downgrade(&gpu.pool)),
    })
}

/// `picture`, a canvas's drawn on `gpu`, as a shared image.
pub(crate) fn shared_image_of_canvas(
    gpu: &GpuContext,
    picture: UploadedResource,
) -> SharedImageHandle {
    gpu.pool.add_canvas(&picture);
    Arc::new(SharedImageBacking {
        generation: gpu.generation,
        uploaded: picture,
        whose: TextureOwner::Canvases(Arc::downgrade(&gpu.pool)),
    })
}

/// Who has a shared image's texture again when the image is let go.
enum TextureOwner {
    /// Its device's pool, while there is that device.
    Pool(Weak<crate::gpu_context::TexturePool>),
    /// The pool too, among canvases' pictures.
    Canvases(Weak<crate::gpu_context::TexturePool>),
    /// Another that draws to it, which has it again as this is dropped.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    Another(#[expect(dead_code, reason = "it is dropped")] Box<dyn std::any::Any + Send + Sync>),
}

/// The texture of `drawn_by`, on the device of `generation`, as a shared image: another
/// drew it, and may again once `shown` is dropped, which it is as the image is let go. What
/// was drawn from the image by then may be on its way to the screen yet.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) fn shared_image_of_another(
    generation: u64,
    drawn_by: UploadedResource,
    shown: impl Send + Sync + 'static,
) -> SharedImageHandle {
    Arc::new(SharedImageBacking {
        generation,
        uploaded: drawn_by,
        whose: TextureOwner::Another(Box::new(shown)),
    })
}

/// The last of a shared image is gone: its client's (a tile rastered
/// again, or far from the viewport) and the frames' that drew it. A
/// renderer may still hold the resource for a frame it has drawn, which it
/// forgets at its next; it draws only what a frame holds, so the texture
/// is free to be another shared image's. What was drawn from it and is
/// still on its way to the screen was submitted before the write that
/// follows, and the queue keeps their order.
impl Drop for SharedImageBacking {
    fn drop(&mut self) {
        match &self.whose {
            TextureOwner::Pool(pool) => {
                if let Some(pool) = pool.upgrade() {
                    pool.put(self.uploaded.clone());
                }
            }
            TextureOwner::Canvases(pool) => {
                if let Some(pool) = pool.upgrade() {
                    pool.put_canvas(self.uploaded.clone());
                }
            }
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            TextureOwner::Another(_) => {}
        }
    }
}

/// What a video's picture holds, as [`SharedImageBacking`] does a tile's:
/// what it is drawn by, and its textures. No resource of a frame's is one,
/// nor a tile a video's picture.
pub(crate) struct VideoImageBacking {
    pub(crate) generation: u64,
    pub(crate) picture: VideoPicture,
    pub(crate) textures: VideoTextures,
}

/// Whose a video's picture's textures are, which has them again when its
/// shared image is let go.
#[expect(
    clippy::large_enum_variant,
    reason = "one a picture, on the heap already as its shared image is"
)]
pub(crate) enum VideoTextures {
    /// Viz's, its client's pixels copied into them.
    Uploaded {
        uploaded: UploadedVideo,
        pool: Weak<crate::gpu_context::TexturePool>,
    },
    /// Its decoder's, which writes into them again once `held` is dropped.
    Decoded {
        /// The device they are on.
        gpu: Weak<GpuContext>,
        held: Option<Arc<dyn std::any::Any + Send + Sync>>,
    },
}

impl VideoImageBacking {
    /// The device that its decoder left it on: none if it had none.
    pub(crate) fn gpu(&self) -> Weak<GpuContext> {
        match &self.textures {
            VideoTextures::Uploaded { .. } => Weak::new(),
            VideoTextures::Decoded { gpu, .. } => gpu.clone(),
        }
    }
}

impl Drop for VideoImageBacking {
    fn drop(&mut self) {
        match &mut self.textures {
            // As a [`SharedImageBacking`]'s texture is: free for the next
            // picture.
            VideoTextures::Uploaded { uploaded, pool } => {
                if let Some(pool) = pool.upgrade() {
                    pool.put_video(uploaded.clone());
                }
            }
            // What was drawn of it and is still on its way to the screen may
            // be read yet, and the decoder doesn't write by the queue that
            // would keep the two in order. A device that has gone reads
            // nothing: it waited for the GPU as it went.
            VideoTextures::Decoded { gpu, held } => {
                if let Some((gpu, held)) = gpu.upgrade().zip(held.take()) {
                    gpu.drop_once_read(held);
                }
            }
        }
    }
}

/// How many times, and after how long, a lost device is made again before
/// giving up: there is no software output to fall back to (Chromium's
/// desktop GPU process, crashing 3 times, falls back to software
/// compositing).
const RECREATE_WAITS: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_millis(500),
    Duration::from_secs(2),
];

/// The GPU side of [`SharedImageInterface`] (Chromium's `SharedImageStub`
/// over the `SharedImageManager`): clients put their tiles on the
/// renderer's device from their own thread, as Chromium rasters into GPU
/// memory, and keep no pixels. While the renderer has no device (a lost
/// one not made again yet), it makes none: the clients make theirs again
/// once told the device was lost.
#[derive(Default)]
pub struct GpuSharedImages {
    gpu: RwLock<Option<Arc<GpuContext>>>,
    /// What decoders in this process left on it, for clients to make images
    /// of.
    pub(crate) decoded: DecodedPictures,
    /// Hears that there is another device than before.
    on_new_device: Mutex<Option<OnNewDevice>>,
}

type OnNewDevice = Box<dyn Fn() + Send + Sync>;

impl GpuSharedImages {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn set_gpu(&self, gpu: Option<Arc<GpuContext>>) {
        let is_lost = gpu.is_none();
        *self.gpu.write().unwrap_or_else(|e| e.into_inner()) = gpu;
        if is_lost {
            self.decoded.lose_device();
        } else {
            let hears = self.on_new_device.lock();
            if let Some(hears) = &*hears.unwrap_or_else(|e| e.into_inner()) {
                hears();
            }
        }
    }

    /// `hears` of each device from now on, the first too: once whoever draws may put images
    /// on it. In place of who did before.
    pub(crate) fn on_new_device(&self, hears: impl Fn() + Send + Sync + 'static) {
        let mut on_new_device = self.on_new_device.lock().unwrap_or_else(|e| e.into_inner());
        *on_new_device = Some(Box::new(hears));
    }

    pub(crate) fn gpu(&self) -> Option<Arc<GpuContext>> {
        self.gpu.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// What a shared image not made for `error` is to its client: one the
/// GPU had no memory for is its process's to be told of; one of a device
/// taken as lost is every client's (they hear of the new one), and one
/// Viz should have checked first is machopo's bug.
fn failure_of(error: GpuError) -> SharedImageFailure {
    match error {
        GpuError::OutOfMemory => SharedImageFailure::OutOfMemory,
        GpuError::Validation | GpuError::Internal => SharedImageFailure::NoGpu,
    }
}

impl GpuSharedImages {
    /// `pixels` on the device as a shared image's textures, if there is a
    /// device and they are an image's of `size` it can make.
    fn upload(
        &self,
        size: Size,
        pixels: Pixels<'_>,
    ) -> Result<SharedImageHandle, SharedImageFailure> {
        let gpu = self.gpu().ok_or(SharedImageFailure::NoGpu)?;
        // Not one Viz can make (the GPU process checks a client's too).
        if !is_shared_image(size, pixels.format(), pixels.len()) {
            return Err(SharedImageFailure::NoGpu);
        }
        let _submitting = gpu.submit_lock.lock().unwrap_or_else(|e| e.into_inner());
        let write = trace_event::trace_event!("SharedImage::Write");
        let generation = gpu.generation;
        let pool = Arc::downgrade(&gpu.pool);
        let (made, error): (SharedImageHandle, _) = match pixels.format() {
            SharedImageFormat::Rgba8Premul => {
                let (uploaded, error) = gpu.scoped("a shared image's upload", || {
                    match gpu.pool.take(size, UPLOADED) {
                        Some(texture) => {
                            gpu.write(&texture, pixels);
                            texture
                        }
                        None => gpu.upload(size, pixels),
                    }
                });
                let backing = SharedImageBacking {
                    generation,
                    uploaded,
                    whose: TextureOwner::Pool(pool),
                };
                (Arc::new(backing), error)
            }
            SharedImageFormat::I420(layout) => {
                let (uploaded, error) = gpu.scoped("a video's picture's upload", || {
                    let video = gpu.pool.take_video(size).unwrap_or_else(|| gpu.video(size));
                    gpu.write_video(&video, layout, pixels);
                    video
                });
                let backing = VideoImageBacking {
                    generation,
                    picture: VideoPicture::uploaded(&uploaded, layout.color_space),
                    textures: VideoTextures::Uploaded { uploaded, pool },
                };
                (Arc::new(backing), error)
            }
        };
        drop(write);
        // As one never made: a frame that draws it draws nothing of it.
        match error {
            Some(error) => Err(failure_of(error)),
            None => Ok(made),
        }
    }
}

impl GpuSharedImages {
    /// `pixels` on the device as a shared image, as a renderer keeps one
    /// for its `Display`.
    pub fn create_shared_image<'a>(
        &self,
        size: Size,
        pixels: impl Into<Pixels<'a>>,
    ) -> Result<SharedImageHandle, SharedImageFailure> {
        self.upload(size, pixels.into())
    }

    /// Sends the GPU what the shared images made since the last call were
    /// made from: after those there are to make for now, not each (until
    /// then their pixels are held as copies waiting to go).
    pub fn flush(&self) {
        let Some(gpu) = self.gpu() else {
            return;
        };
        // The writes go out at the next submit, which the renderer doesn't
        // make while it can't draw (an occluded window): send them now, so
        // they don't pile up holding their staging copies.
        let _submitting = gpu.submit_lock.lock().unwrap_or_else(|e| e.into_inner());
        let _submit = trace_event::trace_event!("SharedImage::Submit");
        // What went wrong is handled as it is caught: nothing else of it.
        let ((), _) = gpu.scoped("the shared images' copies", || {
            gpu.queue.submit(gpu.take_staged());
        });
    }
}

/// What a quad samples.
#[derive(Clone, Copy)]
enum Source {
    /// A 1x1 white texture: a solid color quad, its color the vertices'.
    White,
    Resource(ResourceId, AlphaType, PredefinedColorSpace),
    /// The texture a pass drawn before this one in the frame was drawn
    /// into.
    RenderPass(RenderPassId),
    /// A video's picture, by the frame's number for the video, and how its
    /// planes are laid out.
    Video(VideoStreamId, PlaneConfig),
}

/// Which of the quads' shaders one is drawn by: what it is bound to
/// differs with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum QuadShader {
    /// [`SHADER`]: a texture's color, or a solid one.
    Color,
    /// [`SHADER`]: a texture's color, which isn't multiplied by its alpha.
    Unpremultiplied,
    /// [`SHADER`]: a texture's color, which is of `display-p3`.
    DisplayP3(AlphaType),
    /// `video::VIDEO_WGSL`: a video's planes, laid out so, made RGB.
    Video(PlaneConfig),
}

impl Source {
    fn shader(self) -> QuadShader {
        match self {
            Self::Resource(_, alpha_type, PredefinedColorSpace::DisplayP3) => {
                QuadShader::DisplayP3(alpha_type)
            }
            Self::Resource(_, AlphaType::Unpremultiplied, _) => QuadShader::Unpremultiplied,
            Self::White | Self::Resource(..) | Self::RenderPass(_) => QuadShader::Color,
            Self::Video(_, config) => QuadShader::Video(config),
        }
    }
}

/// One draw call's worth of state.
struct DrawCmd {
    source: Source,
    /// Sampled bilinearly rather than at the nearest texel.
    linear: bool,
    scissor: Option<(u32, u32, u32, u32)>,
    /// Which of the frame's vertex buffers, and where in it.
    buffer: usize,
    first_vertex: u32,
    /// Number of vertices (6 for an unclipped quad; 3, 6, or 9 for a
    /// near-plane-clipped polygon triangulated as a fan).
    vertex_count: u32,
    /// Which of the frame's [`QuadUniforms`] it is drawn by: the color
    /// matrices it multiplies in (0: none), or a video's own.
    uniform: u32,
    blend: BlendMode,
    /// The pixels of its target a copy of which its shader mixes it with
    /// ([`needs_backdrop`]).
    backdrop: Option<(u32, u32, u32, u32)>,
}

impl DrawCmd {
    /// The command, which draws in `shown` of the pass's `content` at most,
    /// with what it is mixed with, if a shader does that. `None` if none of
    /// it is seen.
    fn mixed_in(mut self, shown: RectF, content: (u32, u32, u32, u32)) -> Option<Self> {
        if needs_backdrop(self.blend) {
            let (right, bottom) = (shown.right(), shown.bottom());
            self.backdrop = Some(clamp_pixel_rect(shown.x, shown.y, right, bottom, content)?);
        }
        Some(self)
    }
}

/// What the frame's quads are drawn by besides their vertices, each in the
/// shader's group 1 at its multiple of the stride the device aligns a
/// uniform's offset to: the color matrices a quad drawing a pass multiplies
/// in ([`QuadMatrices`]), and how a video's planes are drawn
/// ([`crate::video::VideoUniform`]).
struct QuadUniforms {
    stride: usize,
    bytes: Vec<u8>,
}

impl QuadUniforms {
    /// Which has no color matrices: every quad's that isn't of a pass with
    /// some, or of a video.
    const NO_MATRICES: u32 = 0;

    /// With that of no color matrices, the first.
    fn new(stride: usize) -> Self {
        let mut uniforms = Self {
            stride,
            bytes: Vec::new(),
        };
        uniforms.push(&QuadMatrices::NONE);
        uniforms
    }

    /// Which one `uniform` is. Past what a buffer may hold (which a frame
    /// Viz takes doesn't get to), the first.
    fn push<T: bytemuck::Pod>(&mut self, uniform: &T) -> u32 {
        let uniform = bytemuck::bytes_of(uniform);
        let at = self.bytes.len();
        let (Some(index), Some(end)) = (
            at.checked_div(self.stride)
                .and_then(|index| u32::try_from(index).ok()),
            at.checked_add(self.stride),
        ) else {
            return Self::NO_MATRICES;
        };
        self.bytes.extend_from_slice(uniform);
        self.bytes.resize(end, 0);
        index
    }

    /// The color matrices `uniform`, for a quad mixed with what is at
    /// `backdrop` of its target.
    fn over_backdrop(&mut self, uniform: u32, backdrop: (u32, u32, u32, u32)) -> u32 {
        let matrices = usize::try_from(uniform)
            .ok()
            .and_then(|index| index.checked_mul(self.stride))
            .and_then(|at| self.bytes.get(at..)?.get(..size_of::<QuadMatrices>()))
            .map_or(QuadMatrices::NONE, bytemuck::pod_read_unaligned);
        self.push(&matrices.over_backdrop(backdrop.0, backdrop.1))
    }
}

/// What the frame's quads are drawn from, on the GPU.
struct QuadBuffers {
    vertices: Vec<wgpu::Buffer>,
    /// The frame's [`QuadUniforms`], and how far apart they are.
    uniforms: wgpu::BindGroup,
    stride: u32,
}

/// Where the quads of an open render pass are drawn.
#[derive(Clone, Copy)]
struct QuadTarget<'a> {
    format: wgpu::TextureFormat,
    /// All of it, for a quad with no scissor.
    full: (u32, u32, u32, u32),
    /// Whether a mask or what is mixed is drawn: not in the root, whose quads
    /// are all over what is there.
    allow_blend: bool,
    /// The copy of what is there that the quad is mixed with
    /// ([`DrawCmd::backdrop`]).
    backdrop: Option<&'a UploadedResource>,
}

/// What the quads drawn so far have set in an open render pass, which the
/// next needn't again.
#[derive(Default)]
struct QuadsBound {
    pipeline: Option<(QuadShader, BlendMode)>,
    vertices: Option<usize>,
    uniform: Option<u32>,
}

/// Where a pass is drawn: into a texture of `size`, whose pixel (0, 0) is
/// `origin` in the pass's space (the root: the output, from its origin).
/// `content_size` is the pass's valid area within `size` (smaller when a
/// larger pooled texture is reused), so backdrop snapshots clamp to the
/// pass's true boundary instead of transparent slack.
#[derive(Clone, Copy)]
struct PassTarget {
    origin: PointF,
    size: Size,
    content_size: Size,
}

/// How a non-root render pass is drawn with the backdrop behind it, or is
/// masked after its filters.
#[derive(Clone, Copy)]
struct BackdropSpec<'a> {
    pass_filters: &'a [FilterOperation],
    quad_matrices: QuadMatrices,
    fg_filters: &'a [FilterOperation],
    fg_outset: (f32, f32, f32, f32),
    /// `None`: no backdrop is filtered.
    bounds: Option<RRectF>,
    mask: Option<BackdropMask>,
}

impl BackdropSpec<'_> {
    /// Whether what is drawn of the pass needs a [`BackdropGroup`] even
    /// without a backdrop.
    fn needs_group(&self) -> bool {
        self.mask.is_some() || !self.fg_filters.is_empty()
    }
}

/// The pass that masks another ([`CompositorRenderPass::backdrop_mask`]):
/// where it is in that one's space, and the size of its texture, which may be
/// bigger.
#[derive(Clone, Copy)]
struct BackdropMask {
    id: RenderPassId,
    rect: RectF,
    texture_size: Size,
}

/// Offscreen grouping used when drawing a `backdrop-filter` pass quad with
/// `0 < opacity < 1`, with the element's own `filters`, with a mask or with a
/// blend mode that mixes it with what is under it: the
/// filtered backdrop and unfiltered child foreground compose at full opacity
/// first, then `fg_filters` (if any), `mask` and `opacity` apply to the
/// composite once.
struct BackdropGroup<'a> {
    size: Size,
    fg: Option<DrawCmd>,
    fg_filters: &'a [FilterOperation],
    mask: Option<BackdropMaskDraw>,
    blit: DrawCmd,
}

/// A mask drawn as big as what it masks: the mask's quad, into a clear
/// texture of the group's size, and that texture's, `DstIn` all over the
/// group, which clears it past the mask too.
struct BackdropMaskDraw {
    quad: DrawCmd,
    keep: DrawCmd,
}

/// What a `Material::RenderPass` quad draws whose pass has active
/// `backdrop_filters` or a mask: the backdrop right before the quad, or both
/// grouped (the backdrop then `None` if none of it is there).
struct BackdropDraw<'a> {
    backdrop: Option<BackdropSource<'a>>,
    group: Option<BackdropGroup<'a>>,
}

/// A backdrop's snapshot, its filter chain, and how it is drawn.
struct BackdropSource<'a> {
    snapshot: (u32, u32, u32, u32),
    pass_filters: &'a [FilterOperation],
    scissor: (u32, u32, u32, u32),
    vertices: Vec<BackdropVertex>,
    uniform: BackdropUniform,
}

/// One step recorded for a render pass, in back-to-front draw order.
enum PassStep<'a> {
    Quad(DrawCmd),
    Backdrop(Box<BackdropDraw<'a>>),
}

/// A pass to draw: its id (`None`: the root), where, its draw steps, and
/// what it drew is drawn through before a quad draws it.
struct PassDraw<'a> {
    id: Option<RenderPassId>,
    target: PassTarget,
    steps: Vec<PassStep<'a>>,
    filters: &'a [FilterOperation],
    has_backdrop: bool,
}

/// Whether the root pass must be rendered into a temporary
/// `RENDER_PASS_FORMAT` texture (with `COPY_SRC`) before blitting to the
/// swapchain output so direct `backdrop-filter` reads succeed safely.
fn root_needs_offscreen(
    has_backdrop: bool,
    size: Size,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> bool {
    has_backdrop
        && size.width > 0
        && size.height > 0
        && (format != RENDER_PASS_FORMAT || !usage.contains(wgpu::TextureUsages::COPY_SRC))
}

/// Returns `rrect` with negative radii clamped to zero and overlapping corner
/// radii scaled down per CSS Backgrounds & Borders §4.5, or `None` if `rrect`
/// is empty or contains any non-finite component.
fn sanitize_rrect(rrect: RRectF) -> Option<RRectF> {
    let r = rrect.rect;
    if ![r.x, r.y, r.width, r.height].iter().all(|v| v.is_finite())
        || !(r.width > 0.0 && r.height > 0.0)
    {
        return None;
    }
    let mut radii = rrect.radii;
    for corner in &mut radii {
        if !(corner.width.is_finite() && corner.height.is_finite()) {
            return None;
        }
        corner.width = corner.width.max(0.0);
        corner.height = corner.height.max(0.0);
    }
    let mut scale = 1.0_f32;
    let pairs = [
        (r.width, radii[0].width + radii[1].width),
        (r.width, radii[3].width + radii[2].width),
        (r.height, radii[0].height + radii[3].height),
        (r.height, radii[1].height + radii[2].height),
    ];
    for (side, sum) in pairs {
        if sum > side && sum > 0.0 {
            scale = scale.min(side / sum);
        }
    }
    if scale < 1.0 {
        for corner in &mut radii {
            corner.width *= scale;
            corner.height *= scale;
        }
    }
    Some(RRectF { rect: r, radii })
}

/// Clamps float rect bounds `(x0, y0, x1, y1)` outward to integer pixels
/// within `limit`, returning `(x, y, width, height)` when non-empty.
fn clamp_pixel_rect(
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    limit: (u32, u32, u32, u32),
) -> Option<(u32, u32, u32, u32)> {
    if ![x0, y0, x1, y1].iter().all(|v| v.is_finite()) || limit.2 == 0 || limit.3 == 0 {
        return None;
    }
    let min_x = limit.0;
    let min_y = limit.1;
    let max_x = limit.0.saturating_add(limit.2);
    let max_y = limit.1.saturating_add(limit.3);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "clamped into [min, max] where both endpoints fit in u32 (at most MAX_TEXTURE_SIZE)"
    )]
    let (ix0, iy0, ix1, iy1) = (
        x0.floor().clamp(min_x as f32, max_x as f32) as u32,
        y0.floor().clamp(min_y as f32, max_y as f32) as u32,
        x1.ceil().clamp(min_x as f32, max_x as f32) as u32,
        y1.ceil().clamp(min_y as f32, max_y as f32) as u32,
    );
    let (w, h) = (ix1.saturating_sub(ix0), iy1.saturating_sub(iy0));
    (w > 0 && h > 0).then_some((ix0, iy0, w, h))
}

/// Builds the triangulated vertices of a backdrop polygon from an already
/// projected convex ring `poly`, sampling `snapshot` and writing into a target
/// of `draw_size` whose origin sits at `draw_origin` in the parent target.
fn backdrop_vertices_from_ring(
    poly: &[ProjectedVertex],
    snapshot: (u32, u32, u32, u32),
    draw_origin: (f32, f32),
    draw_size: Size,
) -> Option<Vec<BackdropVertex>> {
    if poly.len() < 3 {
        return None;
    }
    let max_w = poly.iter().fold(0.0_f64, |acc, v| acc.max(v.w));
    let (sx, sy, sw, sh) = (
        f64::from(snapshot.0),
        f64::from(snapshot.1),
        f64::from(snapshot.2),
        f64::from(snapshot.3),
    );
    let (ox, oy) = (f64::from(draw_origin.0), f64::from(draw_origin.1));
    let mut ring = Vec::with_capacity(poly.len());
    for v in poly {
        let px = v.x / v.w;
        let py = v.y / v.w;
        let position = to_clip_space(draw_size, v.x - ox * v.w, v.y - oy * v.w, v.w, max_w)?;
        ring.push(BackdropVertex {
            position,
            uv: [f32_from_f64((px - sx) / sw), f32_from_f64((py - sy) / sh)],
            local: [f32_from_f64(v.lx), f32_from_f64(v.ly)],
        });
    }
    let first = *ring.first()?;
    let mut out = Vec::with_capacity(poly.len().saturating_sub(2).saturating_mul(3));
    for pair in ring.get(1..)?.windows(2) {
        let (Some(&a), Some(&b)) = (pair.first(), pair.get(1)) else {
            continue;
        };
        out.push(first);
        out.push(a);
        out.push(b);
    }
    (!out.is_empty()).then_some(out)
}

/// Builds the triangulated vertices of the backdrop quad for `rect` mapped by
/// `to_target` (clipped against `w >= NEAR_W_EPS`), sampling `snapshot` and
/// writing into a target of `draw_size` whose origin sits at `draw_origin` in
/// the parent target.
fn backdrop_vertices(
    rect: RectF,
    to_target: &Transform,
    anti_alias: bool,
    snapshot: (u32, u32, u32, u32),
    draw_origin: (f32, f32),
    draw_size: Size,
) -> Option<Vec<BackdropVertex>> {
    let (poly, count) = project_quad(rect, to_target, anti_alias.then_some(rect))?;
    backdrop_vertices_from_ring(poly.get(..count)?, snapshot, draw_origin, draw_size)
}

/// Encodes an optional rounded clip rect into the shader's `(rect, rx, ry)`
/// representation (`x1 < x0` disables clipping).
fn encode_rounded_clip(
    rounded: Option<RRectF>,
    dx: f32,
    dy: f32,
) -> ([f32; 4], [f32; 4], [f32; 4]) {
    match rounded {
        Some(rr) => {
            let r = rr.rect.offset(dx, dy);
            (
                [r.x, r.y, r.right(), r.bottom()],
                rr.radii.map(|rad| rad.width),
                rr.radii.map(|rad| rad.height),
            )
        }
        None => ([0.0, 0.0, -1.0, -1.0], [0.0; 4], [0.0; 4]),
    }
}

/// Builds the [`BackdropDraw`] step for one `Material::RenderPass` quad whose
/// child pass has active `backdrop_filters` or a mask. When `split_poly` is
/// `Some`, clips both the backdrop draw and any grouped foreground to that
/// BSP-split polygon; otherwise draws the full quad. `None` if none of what
/// it would draw is seen: then nothing of the pass is, if it
/// [needs a group](BackdropSpec::needs_group).
#[expect(clippy::too_many_arguments, reason = "backdrop quad geometry inputs")]
fn build_backdrop_draw<'a>(
    spec: BackdropSpec<'a>,
    quad_rect: RectF,
    texels: RectF,
    texture_size: Size,
    source: Source,
    fg_uniform: u32,
    sqs: &SharedQuadState,
    target_size: Size,
    content_limit: (u32, u32, u32, u32),
    dx: f32,
    dy: f32,
    scissor: Option<(u32, u32, u32, u32)>,
    split_poly: Option<&DrawPolygon>,
    vertices: &mut Vec<Vec<Vertex>>,
) -> Option<BackdropDraw<'a>> {
    let vis_rect = scissor.unwrap_or((0, 0, target_size.width, target_size.height));
    if vis_rect.2 == 0 || vis_rect.3 == 0 {
        return None;
    }
    let to_target =
        Transform::translate(f64::from(dx), f64::from(dy)).then(&sqs.quad_to_target_transform);
    if !to_target.has_invertible_2d_projection() {
        return None;
    }
    // The backdrop's bounds in the target's pixels, and what is read of them.
    let place = |bounds: RRectF| {
        let rect = bounds.rect;
        let aligned = to_target.as_translation().is_some()
            && [
                to_target.map_point_2d(PointF::new(rect.x, rect.y)),
                to_target.map_point_2d(PointF::new(rect.right(), rect.bottom())),
            ]
            .iter()
            .all(|p| p.is_some_and(|p| p.x.fract() == 0.0 && p.y.fract() == 0.0));
        let has_radii = bounds.radii.iter().any(|r| r.width > 0.0 && r.height > 0.0);
        let mapped = to_target.map_rect(rect);
        // Crop the backdrop readback strictly to `backdrop_filter_bounds` (clamped
        // to valid pass content, without clipping to the scissor) so surrounding
        // colors outside the element never bleed inward through blur kernels while
        // `EdgeMode::Mirror` reflects interior texels across the edges (cc/Viz's
        // `ShouldCropToBackdropBounds` with `SkTileMode::kMirror`).
        let snapshot = clamp_pixel_rect(
            mapped.x,
            mapped.y,
            mapped.right(),
            mapped.bottom(),
            content_limit,
        )?;
        Some(BackdropPlace {
            bounds,
            anti_alias: !aligned || has_radii,
            mapped,
            snapshot,
        })
    };
    let place = spec.bounds.and_then(place);
    let (fg_l, fg_t, fg_r, fg_b) = spec.fg_outset;
    // The backdrop, drawn into a target of `size` from `origin`, cut to
    // `scissor` and `rounded`.
    let backdrop_into = |place: &BackdropPlace,
                         origin: (f32, f32),
                         size: Size,
                         scissor: (u32, u32, u32, u32),
                         rounded: Option<RRectF>| {
        let &BackdropPlace {
            bounds: RRectF { rect, radii },
            anti_alias,
            snapshot,
            ..
        } = place;
        let split_ring = split_poly
            .and_then(|poly| project_polygon(poly, rect, &to_target, anti_alias.then_some(rect)));
        let vertices = match &split_ring {
            Some(ring) => backdrop_vertices_from_ring(ring, snapshot, origin, size)?,
            None => backdrop_vertices(rect, &to_target, anti_alias, snapshot, origin, size)?,
        };
        let (clip_r, clip_rx, clip_ry) = encode_rounded_clip(rounded, dx, dy);
        Some(BackdropSource {
            snapshot,
            pass_filters: spec.pass_filters,
            scissor,
            vertices,
            uniform: BackdropUniform {
                backdrop_r: [rect.x, rect.y, rect.right(), rect.bottom()],
                backdrop_rx: radii.map(|rad| rad.width),
                backdrop_ry: radii.map(|rad| rad.height),
                clip_r,
                clip_rx,
                clip_ry,
                flags: [u32::from(anti_alias), 0, 0, 0],
                matrices: spec.quad_matrices,
            },
        })
    };
    if !spec.needs_group() {
        let place = place.as_ref()?;
        let shown = place.shown();
        let _ = clamp_pixel_rect(shown.x, shown.y, shown.right(), shown.bottom(), vis_rect)?;
        if sqs.opacity >= 1.0 && !sqs.blend_mode.mixes() {
            let backdrop =
                backdrop_into(place, (0.0, 0.0), target_size, vis_rect, sqs.rounded_clip)?;
            return Some(BackdropDraw {
                backdrop: Some(backdrop),
                group: None,
            });
        }
    }
    let mut shown = place.as_ref().map(BackdropPlace::shown);
    let has_fg = quad_rect.width > 0.0 && quad_rect.height > 0.0;
    if has_fg {
        let fg_shown = to_target.map_rect(quad_rect).inset(-1.0);
        shown = Some(shown.map_or(fg_shown, |shown| shown.union(&fg_shown)));
    }
    // What the group is of, with what its filters spread it to.
    let shown = shown?;
    let (x0, y0) = (shown.x - fg_l, shown.y - fg_t);
    let (x1, y1) = (shown.right() + fg_r, shown.bottom() + fg_b);
    let seen = clamp_pixel_rect(x0, y0, x1, y1, vis_rect)?;
    let (gx, gy, gw, gh) = if spec.fg_filters.is_empty() {
        seen
    } else {
        clamp_pixel_rect(x0, y0, x1, y1, content_limit)?
    };
    let group_size = Size::new(gw, gh);
    #[expect(
        clippy::cast_precision_loss,
        reason = "group coordinates fit in MAX_TEXTURE_SIZE"
    )]
    let (gfx, gfy, gfw, gfh) = (gx as f32, gy as f32, gw as f32, gh as f32);
    let backdrop = place.as_ref().and_then(|place| {
        let full = (0, 0, gw, gh);
        backdrop_into(place, (gfx, gfy), group_size, full, None)
    });
    let fg = has_fg
        .then(|| match split_poly {
            Some(poly) => {
                let fg_ring = project_polygon(poly, quad_rect, &to_target, sqs.quad_layer_rect)?;
                let shifted: Vec<ProjectedVertex> = fg_ring
                    .into_iter()
                    .map(|v| ProjectedVertex {
                        x: v.x - f64::from(gfx) * v.w,
                        y: v.y - f64::from(gfy) * v.w,
                        ..v
                    })
                    .collect();
                push_projected_ring(
                    vertices,
                    group_size,
                    0.0,
                    0.0,
                    quad_rect,
                    texels,
                    texture_size,
                    &shifted,
                    None,
                    None,
                    source,
                    false,
                    [1.0; 4],
                    fg_uniform,
                    BlendMode::SrcOver,
                )
            }
            None => push_quad(
                vertices,
                group_size,
                dx - gfx,
                dy - gfy,
                quad_rect,
                texels,
                texture_size,
                &sqs.quad_to_target_transform,
                sqs.quad_layer_rect,
                None,
                None,
                source,
                false,
                [1.0; 4],
                fg_uniform,
                BlendMode::SrcOver,
            ),
        })
        .flatten();
    let local_full = RectF::new(0.0, 0.0, gfw, gfh);
    let mask = match spec.mask {
        Some(mask) => Some(BackdropMaskDraw {
            quad: push_quad(
                vertices,
                group_size,
                dx - gfx,
                dy - gfy,
                mask.rect,
                RectF::new(0.0, 0.0, mask.rect.width, mask.rect.height),
                mask.texture_size,
                &sqs.quad_to_target_transform,
                Some(mask.rect),
                None,
                None,
                Source::RenderPass(mask.id),
                false,
                [1.0; 4],
                QuadUniforms::NO_MATRICES,
                BlendMode::SrcOver,
            )?,
            keep: push_quad(
                vertices,
                group_size,
                0.0,
                0.0,
                local_full,
                local_full,
                group_size,
                &Transform::IDENTITY,
                None,
                None,
                None,
                Source::White,
                true,
                [1.0; 4],
                QuadUniforms::NO_MATRICES,
                BlendMode::DstIn,
            )?,
        }),
        None => None,
    };
    let dst = RectF::new(gfx, gfy, gfw, gfh);
    let blit = push_quad(
        vertices,
        target_size,
        0.0,
        0.0,
        dst,
        local_full,
        group_size,
        &Transform::IDENTITY,
        None,
        sqs.rounded_clip.map(|rr| rr.offset(dx, dy)),
        scissor,
        Source::White,
        true,
        [sqs.opacity; 4],
        QuadUniforms::NO_MATRICES,
        sqs.blend_mode,
    )?
    .mixed_in(dst, content_limit)?;
    Some(BackdropDraw {
        backdrop,
        group: Some(BackdropGroup {
            size: group_size,
            fg,
            fg_filters: spec.fg_filters,
            mask,
            blit,
        }),
    })
}

/// What `target` has at `rect`, drawn so far.
fn snapshot(
    context: &GpuContext,
    textures: &mut FilterTextures,
    encoder: &mut wgpu::CommandEncoder,
    target: &wgpu::Texture,
    (x, y, width, height): (u32, u32, u32, u32),
) -> UploadedResource {
    let snapshot = textures.take(context, Size::new(width, height));
    encoder.copy_texture_to_texture(
        wgpu::TexelCopyTextureInfo {
            texture: target,
            mip_level: 0,
            origin: wgpu::Origin3d { x, y, z: 0 },
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyTextureInfo {
            texture: &snapshot.texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    snapshot
}

/// What `target` has where `backdrop` is, drawn so far, through its
/// filters.
fn filtered_backdrop(
    context: &GpuContext,
    pipelines: &FilterPipelines,
    textures: &mut FilterTextures,
    encoder: &mut wgpu::CommandEncoder,
    target: &wgpu::Texture,
    backdrop: &BackdropSource<'_>,
) -> Option<UploadedResource> {
    let snapshot = snapshot(context, textures, encoder, target, backdrop.snapshot);
    if backdrop.pass_filters.is_empty() {
        return Some(snapshot);
    }
    pipelines.apply(
        context,
        encoder,
        &snapshot,
        backdrop.pass_filters,
        EdgeMode::Mirror,
        textures,
    )
}

/// Opens a pass that draws into `view` and nothing else.
fn begin_color_pass<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    label: &str,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
) -> wgpu::RenderPass<'e> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

/// Where a backdrop is filtered, in the target's pixels.
struct BackdropPlace {
    bounds: RRectF,
    anti_alias: bool,
    mapped: RectF,
    /// What is read of the target for it.
    snapshot: (u32, u32, u32, u32),
}

impl BackdropPlace {
    /// What it draws on, with the pixels its edges are blended into.
    fn shown(&self) -> RectF {
        if self.anti_alias {
            self.mapped.inset(-1.0)
        } else {
            self.mapped
        }
    }
}

/// Appends one textured/colored convex polygon (triangulated as a fan from
/// `poly`) to `vertices` and returns its [`DrawCmd`].
#[expect(
    clippy::too_many_arguments,
    reason = "polygon draw attributes kept explicit"
)]
fn push_projected_ring(
    vertices: &mut Vec<Vec<Vertex>>,
    target_size: Size,
    dx: f32,
    dy: f32,
    rect: RectF,
    texels: RectF,
    texture_size: Size,
    poly: &[ProjectedVertex],
    rounded_clip: Option<RRectF>,
    scissor: Option<(u32, u32, u32, u32)>,
    source: Source,
    linear: bool,
    color: [f32; 4],
    uniform: u32,
    blend: BlendMode,
) -> Option<DrawCmd> {
    let count = poly.len();
    if count < 3 || !(rect.width > 0.0 && rect.height > 0.0) {
        return None;
    }
    let tri_count = count.saturating_sub(2);
    let vert_count = tri_count.saturating_mul(3);
    if vert_count == 0 || vert_count > VERTICES_PER_BUFFER {
        return None;
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "texture dimensions fit in MAX_TEXTURE_SIZE"
    )]
    let (w, h) = (texture_size.width as f32, texture_size.height as f32);
    let uv = RectF::new(
        texels.x / w,
        texels.y / h,
        texels.width / w,
        texels.height / h,
    );
    let max_w = poly.iter().fold(0.0_f64, |acc, v| acc.max(v.w));
    let (clip, clip_rx, clip_ry) = encode_rounded_clip(rounded_clip, dx, dy);
    let (rx0, ry0, rw, rh) = (
        f64::from(rect.x),
        f64::from(rect.y),
        f64::from(rect.width),
        f64::from(rect.height),
    );
    let (uvx, uvy, uvw, uvh) = (
        f64::from(uv.x),
        f64::from(uv.y),
        f64::from(uv.width),
        f64::from(uv.height),
    );
    let mut ring = Vec::with_capacity(count);
    for v in poly {
        let position = to_clip_space(target_size, v.x, v.y, v.w, max_w)?;
        ring.push(Vertex {
            position,
            uv: [
                f32_from_f64(uvx + (v.lx - rx0) / rw * uvw),
                f32_from_f64(uvy + (v.ly - ry0) / rh * uvh),
            ],
            color,
            clip,
            clip_rx,
            clip_ry,
            edges: v.edges,
        });
    }
    if vertices
        .last()
        .is_none_or(|v| v.len().saturating_add(vert_count) > VERTICES_PER_BUFFER)
    {
        vertices.push(Vec::with_capacity(vert_count));
    }
    let buffer = vertices.len().saturating_sub(1);
    let target_buf = vertices.last_mut()?;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "fewer than VERTICES_PER_BUFFER (1.5 million) in a buffer"
    )]
    let first_vertex = target_buf.len() as u32;
    let vertex_count = u32::try_from(vert_count).ok()?;
    let first = *ring.first()?;
    for pair in ring.get(1..)?.windows(2) {
        let (Some(&a), Some(&b)) = (pair.first(), pair.get(1)) else {
            return None;
        };
        target_buf.push(first);
        target_buf.push(a);
        target_buf.push(b);
    }
    Some(DrawCmd {
        source,
        linear,
        scissor,
        buffer,
        first_vertex,
        vertex_count,
        uniform,
        blend,
        backdrop: None,
    })
}

/// Appends one textured/colored quad (up to 5 clipped vertices) to `vertices`
/// and returns its [`DrawCmd`].
#[expect(clippy::too_many_arguments, reason = "quad attributes kept explicit")]
fn push_quad(
    vertices: &mut Vec<Vec<Vertex>>,
    target_size: Size,
    dx: f32,
    dy: f32,
    rect: RectF,
    texels: RectF,
    texture_size: Size,
    transform: &Transform,
    layer_rect: Option<RectF>,
    rounded_clip: Option<RRectF>,
    scissor: Option<(u32, u32, u32, u32)>,
    source: Source,
    nearest: bool,
    color: [f32; 4],
    uniform: u32,
    blend: BlendMode,
) -> Option<DrawCmd> {
    let linear = !nearest && !filter_has_no_effect(rect, texels, transform);
    let to_target = Transform::translate(f64::from(dx), f64::from(dy)).then(transform);
    let (poly, count) = project_quad(rect, &to_target, layer_rect)?;
    push_projected_ring(
        vertices,
        target_size,
        dx,
        dy,
        rect,
        texels,
        texture_size,
        poly.get(..count)?,
        rounded_clip,
        scissor,
        source,
        linear,
        color,
        uniform,
        blend,
    )
}

/// Appends one BSP-sorted convex polygon to `vertices` and returns its
/// [`DrawCmd`], preserving per-edge AA on original outer quad edges and
/// disabling AA on split edges.
#[expect(
    clippy::too_many_arguments,
    reason = "polygon draw attributes kept explicit"
)]
fn push_polygon(
    vertices: &mut Vec<Vec<Vertex>>,
    target_size: Size,
    dx: f32,
    dy: f32,
    rect: RectF,
    texels: RectF,
    texture_size: Size,
    transform: &Transform,
    to_target: &Transform,
    poly: &DrawPolygon,
    layer_rect: Option<RectF>,
    rounded_clip: Option<RRectF>,
    scissor: Option<(u32, u32, u32, u32)>,
    source: Source,
    nearest: bool,
    color: [f32; 4],
    uniform: u32,
    blend: BlendMode,
) -> Option<DrawCmd> {
    let linear = !nearest && !filter_has_no_effect(rect, texels, transform);
    let projected = project_polygon(poly, rect, to_target, layer_rect)?;
    push_projected_ring(
        vertices,
        target_size,
        dx,
        dy,
        rect,
        texels,
        texture_size,
        &projected,
        rounded_clip,
        scissor,
        source,
        linear,
        color,
        uniform,
        blend,
    )
}

/// Where a pass other than the root draws in its own space: the whole
/// pixels its `output_rect` covers, its origin and size, at most `max` a
/// side (Chromium clamps a pass's backing to the largest texture too).
/// `None` for one that draws nothing: empty, or not a rect of finite
/// numbers.
fn pass_area(output_rect: RectF, max: u32) -> Option<(PointF, Size)> {
    let (left, top) = (output_rect.x.floor(), output_rect.y.floor());
    let (right, bottom) = (output_rect.right().ceil(), output_rect.bottom().ceil());
    let finite = [left, top, right, bottom].iter().all(|v| v.is_finite());
    if !(finite && right > left && bottom > top) {
        return None;
    }
    let width = saturated_cast::<u32, f32>(right - left).min(max);
    let height = saturated_cast::<u32, f32>(bottom - top).min(max);
    Some((PointF::new(left, top), Size::new(width, height)))
}

/// The size of the texture a pass of `size` (at most `max` a side) is drawn
/// into: each side up to a multiple of 64, at most `max` (Chromium's
/// `CalculateTextureSizeForRenderPass`: fewer sizes, so a pass that grows
/// or shrinks a little keeps its texture).
fn pass_texture_size(size: Size, max: u32) -> Size {
    let up = |side: u32| {
        side.checked_next_multiple_of(64)
            .map_or(max, |up| up.min(max))
    };
    Size::new(up(size.width), up(size.height))
}

/// The most vertices in one buffer: the most quads a client's frame has,
/// six each (156 MiB, under the 256 MiB a buffer may have on any device
/// Viz takes). A frame aggregated from several clients' is drawn from
/// several.
const VERTICES_PER_BUFFER: usize = protocol::viz::MAX_QUADS * 6;

/// What a renderer draws into.
enum Output {
    /// A window's presentation backend (`viz_platform::PlatformPresenter`).
    Surface {
        presenter: Box<dyn PlatformPresenter>,
        /// The textures the window shows, one after another.
        counted: Counted,
    },
    /// A texture of its own, which copies are always read back from.
    Offscreen { texture: Texture },
}

/// The format an offscreen output is drawn in, and read back as.
const OFFSCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

impl Output {
    fn offscreen(context: &GpuContext, size: Size) -> Self {
        Output::Offscreen {
            texture: Texture::new(
                &context.device,
                Kind::Window,
                "viz offscreen output",
                Size::new(size.width.max(1), size.height.max(1)),
                OFFSCREEN_FORMAT,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            ),
        }
    }

    fn size(&self) -> Size {
        match self {
            Output::Surface { presenter, .. } => presenter.size(),
            Output::Offscreen { texture } => Size::new(texture.width(), texture.height()),
        }
    }

    /// Frames can be read back from it.
    fn readback(&self) -> bool {
        match self {
            Output::Surface { presenter, .. } => presenter.supports_readback(),
            Output::Offscreen { .. } => true,
        }
    }
}

pub struct WgpuRenderer {
    /// `None` only while a lost device's next one is being made, or once
    /// it has failed to be.
    output: Option<Output>,
    shared_images: Arc<GpuSharedImages>,
    context: Arc<GpuContext>,
    resources: HashMap<ResourceId, UploadedResource>,
    /// The pictures the frame's videos show: this frame's alone, as the
    /// numbers are.
    videos: HashMap<VideoStreamId, VideoPicture>,
    /// The textures the frame's passes other than the root are drawn into,
    /// by id, kept while frames have those passes (Chromium's render pass
    /// backings).
    render_passes: HashMap<RenderPassId, UploadedResource>,
    /// What those of them with filters drew, through them, this frame:
    /// what the quads drawing them draw.
    filtered: HashMap<RenderPassId, UploadedResource>,
    /// Made the first time a pass has filters, on this device.
    filter_pipelines: Option<FilterPipelines>,
    filter_textures: FilterTextures,
    /// Why a lost device's next one can't draw, till Viz takes it to tell
    /// the browser ([`DirectRenderer::take_failure`]).
    failure: Option<String>,
    /// That has happened: nothing is drawn any more.
    failed: bool,
    /// It moved to a new device since it was last asked
    /// ([`DirectRenderer::took_new_device`]): the clients' shared images
    /// were on the old one.
    new_device: bool,
    /// A lost device is made again here: not in a process that can no
    /// longer read the driver's files ([`Self::make_no_device_again`]).
    makes_devices_again: bool,
    /// What draws the clients' tiles.
    gpu_raster: GpuRaster,
}

impl WgpuRenderer {
    /// Draws through a platform [`PlatformPresenter`] (native OS compositor
    /// presenter such as `WindowsDCompPresenter`, or the baseline
    /// [`SurfacePresenter`]). Must be called on `CrGpuMain`; blocks while the
    /// process's GPU device is created if it isn't yet.
    pub fn with_presenter(
        mut presenter: Box<dyn PlatformPresenter>,
        shared_images: Arc<GpuSharedImages>,
    ) -> Result<Self, String> {
        let context =
            GpuContext::shared(presenter.compatible_surface(), &presenter.device_needs())?;
        presenter.configure_for_device(
            &context.adapter,
            &context.device,
            &context.queue,
            &context.submit_lock,
        )?;
        Ok(Self::with_output(
            Output::Surface {
                presenter,
                counted: Counted::new(Kind::Window, 0),
            },
            context,
            shared_images,
        ))
    }

    /// Draws into a window's `surface` (made on the process's instance,
    /// `gpu_context::instance_with`); `make_surface` makes another for the
    /// window, when a lost device's next one can't take this one. Must be
    /// called on the thread that will draw (`CrGpuMain`); blocks while
    /// the process's device is made, if it isn't yet. Clients' shared
    /// images go on the device, through `shared_images`. With `readback`,
    /// what it draws can be copied (`CopyOutputRequest`s), if the surface
    /// allows.
    pub fn new(
        surface: wgpu::Surface<'static>,
        make_surface: MakeSurface,
        size: Size,
        shared_images: Arc<GpuSharedImages>,
        readback: bool,
    ) -> Result<Self, String> {
        let presenter =
            SurfacePresenter::unconfigured(surface, Some(make_surface), size, 1.0, readback, false);
        Self::with_presenter(Box::new(presenter), shared_images)
    }

    /// Draws into a texture of its own, `size` physical pixels, which every
    /// copy request reads back from. As [`Self::new`] otherwise.
    pub fn offscreen(size: Size, shared_images: Arc<GpuSharedImages>) -> Result<Self, String> {
        let context = GpuContext::shared(None, &DeviceNeeds::default())?;
        let output = Output::offscreen(&context, size);
        Ok(Self::with_output(output, context, shared_images))
    }

    fn with_output(
        output: Output,
        context: Arc<GpuContext>,
        shared_images: Arc<GpuSharedImages>,
    ) -> Self {
        let renderer = Self {
            output: Some(output),
            shared_images,
            context,
            resources: HashMap::new(),
            videos: HashMap::new(),
            render_passes: HashMap::new(),
            filtered: HashMap::new(),
            filter_pipelines: None,
            filter_textures: FilterTextures::default(),
            failure: None,
            failed: false,
            new_device: false,
            makes_devices_again: true,
            gpu_raster: GpuRaster::default(),
        };
        renderer.share_device();
        renderer
    }

    /// From now on a lost device is the end of drawing here, not made
    /// again (Chromium's `exit_on_context_lost`): for a GPU process in its
    /// sandbox, where the driver can't read what it makes a device with
    /// (on Linux the GPU's files in `/sys` and `/dev`; on Windows a DLL it
    /// hasn't loaded yet). Viz tells the browser it can't draw, and the
    /// browser starts another process.
    pub fn make_no_device_again(&mut self) {
        self.makes_devices_again = false;
    }

    /// Has clients' tiles drawn here if the device is one of `drivers`, once
    /// the shaders for it are compiled ([`DirectRenderer::compiling`]).
    pub fn open_gpu_raster(&mut self, drivers: GpuRasterDrivers) {
        self.gpu_raster.open(&self.context, drivers);
    }

    /// Whether it draws on the CPU because no GPU was found, not because
    /// it was told to (`MACHOPO_GPU_ADAPTER`).
    pub(crate) fn found_no_gpu(&self) -> bool {
        self.context.found_no_gpu
    }

    #[expect(
        clippy::expect_used,
        reason = "None only while `recreate_context` makes the next device's (it puts one \
                  back or fails) and once failed, which every caller returns at first"
    )]
    fn output(&self) -> &Output {
        self.output.as_ref().expect("an output")
    }

    /// The size it draws, in physical pixels (none once it has failed
    /// without one).
    pub fn size(&self) -> Size {
        self.output.as_ref().map_or(Size::default(), Output::size)
    }

    /// Draws no more, and keeps why, once, for Viz to tell the browser: the
    /// device is lost and no next one can draw (none can be made, or the
    /// window's surface can't take it). Chromium's GPU process ends itself
    /// so, and the browser decides what next; here the browser is to end as
    /// closing it does, its profile and trace written.
    fn fail(&mut self, error: String) {
        tracing::error!(%error, "viz: can't draw any more");
        if !std::mem::replace(&mut self.failed, true) {
            self.failure = Some(error);
        }
    }

    /// The adapter it draws with (for logs and reports).
    pub fn adapter_info(&self) -> wgpu::AdapterInfo {
        self.context.adapter.get_info()
    }

    /// Lets clients put shared images on the device.
    fn share_device(&self) {
        self.shared_images.set_gpu(Some(self.context.clone()));
    }

    /// The device was lost: moves to the next one (made now, unless
    /// another renderer has), and keeps that it did, for Viz to tell the
    /// clients, whose shared images were on the old one. An error if it
    /// can't: there is nothing to draw with.
    fn recreate_context(&mut self) -> Result<(), String> {
        if !self.makes_devices_again {
            return Err("the GPU device was lost, and none is made again in this process".into());
        }
        self.shared_images.set_gpu(None);
        self.gpu_raster.lose_device();
        self.resources.clear();
        self.render_passes.clear();
        self.filtered.clear();
        self.filter_pipelines = None;
        self.filter_textures = FilterTextures::default();
        let size = self.output().size();
        // A Direct3D 12 swap chain belongs to its device, and wgpu would
        // resize the old one for the new device, which fails: the presenter
        // drops the old surface(s) first, taking their swap chains with them,
        // and prepares fresh surfaces before the next device is created.
        // Vulkan's and Metal's surfaces take a new device directly.
        if self.context.adapter.get_info().backend == wgpu::Backend::Dx12
            && let Some(Output::Surface { presenter, .. }) = &mut self.output
        {
            presenter.prepare_for_device_lost(&crate::gpu_context::instance())?;
        }
        for (attempt, wait) in RECREATE_WAITS.into_iter().enumerate() {
            std::thread::sleep(wait);
            let (surface, needs) = match self.output() {
                Output::Surface { presenter, .. } => {
                    (presenter.compatible_surface(), presenter.device_needs())
                }
                Output::Offscreen { .. } => (None, DeviceNeeds::default()),
            };
            let context = match GpuContext::replace_lost(&self.context, surface, &needs) {
                Ok(context) => context,
                Err(err) => {
                    tracing::warn!(attempt, %err, "viz: no new GPU device");
                    continue;
                }
            };
            // The old device goes first: what is still on it (a swap
            // chain's buffers, say) keeps its swap chain alive, and a window
            // takes no other while it is.
            self.context = context;
            let configured = match &mut self.output {
                Some(Output::Surface { presenter, .. }) => presenter.configure_for_device(
                    &self.context.adapter,
                    &self.context.device,
                    &self.context.queue,
                    &self.context.submit_lock,
                ),
                Some(Output::Offscreen { .. }) => {
                    self.output = Some(Output::offscreen(&self.context, size));
                    Ok(())
                }
                None => Err("renderer has no output".to_owned()),
            };
            match configured {
                Ok(()) => {
                    tracing::info!(
                        generation = self.context.generation,
                        "viz: moved to a new GPU device"
                    );
                    self.share_device();
                    self.gpu_raster.take_new_device(&self.context);
                    self.new_device = true;
                    return Ok(());
                }
                Err(err) => {
                    return Err(format!(
                        "the new GPU device can't draw to the window: {err}"
                    ));
                }
            }
        }
        Err(format!(
            "the GPU device was lost and no new one could be made in {} attempts",
            RECREATE_WAITS.len()
        ))
    }

    fn sync_resources(&mut self, frame: &AggregatedFrame<'_>) {
        self.resources
            .retain(|id, _| frame.resources.contains_key(id));
        for id in frame.resources.keys() {
            if self.resources.contains_key(id) {
                continue;
            }
            // What the frame holds of Viz's table, if its client made the
            // shared image. One made on a lost device isn't drawn: its
            // client is making it again on this one.
            let image = frame.images.get(id);
            if let Some(uploaded) = image.and_then(|image| uploaded(&self.context, image)) {
                self.resources.insert(*id, uploaded.clone());
            }
        }
        self.videos = frame
            .videos
            .iter()
            .filter_map(|(video, image)| {
                let backing = image.downcast_ref::<VideoImageBacking>()?;
                (backing.generation == self.context.generation)
                    .then(|| (*video, backing.picture.clone()))
            })
            .collect();
    }

    /// The pixels of a target of `size` that `clip` has any of (cc's
    /// `ToEnclosingClipRect`): how much of those at its edges is drawn, the
    /// quad's own edges and its rounded clip say. One it has too little of for
    /// any color to change isn't among them, as an `f32` is off by as much a few
    /// thousand pixels away.
    fn scissor(size: Size, clip: Option<RectF>) -> Option<(u32, u32, u32, u32)> {
        const UNSEEN: f32 = 1.0 / 256.0;
        let c = clip?.intersect(&RectF::new(0.0, 0.0, size.width as f32, size.height as f32));
        let first = |edge: f32| saturated_cast::<u32, _>((edge + UNSEEN).floor());
        let end = |edge: f32| saturated_cast::<u32, _>((edge - UNSEEN).ceil());
        let (x, y) = (first(c.x), first(c.y));
        Some((
            x,
            y,
            end(c.right()).saturating_sub(x),
            end(c.bottom()).saturating_sub(y),
        ))
    }
}

impl DirectRenderer for WgpuRenderer {
    fn resize(&mut self, size: Size, scale: f32) {
        if size.is_empty() || self.failed {
            return; // minimised; keep the old configuration
        }
        #[expect(
            clippy::expect_used,
            reason = "a renderer that hasn't failed has an output: returned above if it has"
        )]
        let output = self.output.as_mut().expect("an output");
        match output {
            Output::Surface { presenter, .. } => presenter.resize(size, scale),
            Output::Offscreen { texture } => {
                if Size::new(texture.width(), texture.height()) != size {
                    self.output = Some(Output::offscreen(&self.context, size));
                }
            }
        }
    }

    fn set_background_color(&mut self, color: gfx::Color) {
        if self.failed {
            return;
        }
        if let Some(Output::Surface { presenter, .. }) = &mut self.output {
            presenter.set_background_color(color);
            if !self.context.is_lost() {
                let context = self.context.clone();
                let _ = context.scoped("background color", || {
                    presenter.flush_background(
                        &self.context.device,
                        &self.context.queue,
                        &self.context.submit_lock,
                    );
                });
            }
        }
    }

    fn create_shared_image(
        &mut self,
        size: Size,
        pixels: Pixels<'_>,
    ) -> Result<SharedImageHandle, SharedImageFailure> {
        self.shared_images.create_shared_image(size, pixels)
    }

    fn create_decoded_image(
        &mut self,
        process: ChildProcessId,
        picture: DecodedPictureId,
        color_space: YuvColorSpace,
    ) -> Result<SharedImageHandle, SharedImageFailure> {
        self.shared_images
            .take_decoded_picture(process, picture, color_space)
            .ok_or(SharedImageFailure::NoPicture)
    }

    fn draw_tiles(
        &mut self,
        tiles: Tiles<'_>,
    ) -> Result<Vec<Option<SharedImageHandle>>, TilesNotDrawn> {
        self.gpu_raster.draw(&self.context, tiles)
    }

    fn draw_webgl(
        &mut self,
        process: ChildProcessId,
        picture: &SharedImageHandle,
        size: Size,
    ) -> Result<Option<SharedImageHandle>, TilesNotDrawn> {
        self.gpu_raster
            .draw_webgl(&self.context, process, picture, size)
    }

    fn before_tiles(&mut self, of: RecorderId, what: BeforeTiles) -> bool {
        self.gpu_raster.before_tiles(&self.context, of, what)
    }

    fn no_more_tiles(&mut self, process: ChildProcessId, why: NoMoreTiles) {
        self.gpu_raster.no_more_tiles(process, why);
    }

    fn read_canvas(&mut self, picture: &SharedImageHandle, reading: CanvasReading) {
        reading.start(&self.context, picture);
    }

    fn compiling(&self) -> Option<&Receiver<Infallible>> {
        self.gpu_raster.compiling()
    }

    fn compiled(&mut self) -> bool {
        self.gpu_raster.compiled()
    }

    fn flush_shared_images(&mut self) {
        self.shared_images.flush();
    }

    fn lose_context(&mut self) {
        tracing::warn!("viz: losing the GPU device on request");
        self.context.lose();
    }

    fn still_reads(&self) -> bool {
        self.context.still_reads()
    }

    fn let_go_of_unused(&self) -> Option<Duration> {
        self.context.pool.let_go_of_unused(Instant::now())
    }

    fn took_new_device(&mut self) -> bool {
        std::mem::take(&mut self.new_device)
    }

    fn take_failure(&mut self) -> Option<String> {
        self.failure.take()
    }

    fn gpu_info(&self) -> Option<GpuInfo> {
        let adapter = self.adapter_info();
        Some(GpuInfo {
            vendor_id: adapter.vendor,
            device_id: adapter.device,
            device_string: gpu_text(&adapter.name),
            driver_vendor: gpu_text(&adapter.driver),
            driver_version: gpu_text(&adapter.driver_info),
            adapter_type: gpu_text(&format!("{:?}", adapter.device_type)),
            backend: gpu_text(&format!("{:?}", adapter.backend)),
        })
    }

    /// Clients put no more shared images on the device, the GPU finishes
    /// what this renderer gave it, and the device is no longer the
    /// process's: it goes when this renderer does, unless another holds it.
    fn shutdown(&mut self) {
        self.shared_images.set_gpu(None);
        self.context.finish();
        GpuContext::release_shared(&self.context);
    }

    fn draw_frame(&mut self, frame: &AggregatedFrame<'_>) {
        drop(self.draw(frame, false));
    }

    fn draw_frame_and_copy(
        &mut self,
        frame: &AggregatedFrame<'_>,
    ) -> Result<CopyOutputResult, CopyFailure> {
        if self.failed {
            return Err(CopyFailure::Unsupported);
        }
        // The device may be made again by the draw, and its output made as
        // it was. An output larger than a copy may be (one message's
        // worth, which only a window past 8K is) has none, in a GPU process
        // or not: read back, it would be thrown away.
        let output = self.output();
        let too_large = output
            .size()
            .checked_byte_size()
            .is_none_or(|bytes| bytes > MAX_COPY_OUTPUT_BYTES);
        if !output.readback() || too_large {
            self.draw_frame(frame);
            return Err(CopyFailure::Unsupported);
        }
        // The device lost while the copy was made (by another renderer
        // too: they share it) fails the copy, not the request: the next
        // draw moves to the new device and copies again, as Chromium's
        // copy requests are made again after its GPU process restarts.
        for _ in 0..RECREATE_WAITS.len() {
            match self.draw(frame, true)? {
                Some(copy) => return Ok(copy),
                None if self.context.is_lost() => continue,
                None => break,
            }
        }
        Err(CopyFailure::Unsupported)
    }
}

impl WgpuRenderer {
    /// The texture to draw the next frame into. `NotDrawn` if a surface has
    /// none: the window hidden or minimised (macOS says so at once), a
    /// timeout...
    fn target(&mut self) -> Result<FrameTarget, CopyFailure> {
        match &mut self.output {
            Some(Output::Surface { presenter, counted }) => {
                let target = presenter
                    .acquire_target(
                        &self.context.device,
                        &self.context.queue,
                        &self.context.submit_lock,
                    )
                    .map_err(|_| CopyFailure::NotDrawn)?;
                let buffers = u64::from(presenter.buffers());
                counted.resize(gpu_texture::bytes(target.texture()).saturating_mul(buffers));
                Ok(target)
            }
            Some(Output::Offscreen { texture }) => {
                Ok(FrameTarget::Texture(wgpu::Texture::clone(texture)))
            }
            None => Err(CopyFailure::NotDrawn),
        }
    }

    /// Draws `frame` (and presents it, to a surface); first copies it, if
    /// `copy` and the output can be copied from. `NotDrawn` if there was
    /// nothing to draw into.
    fn draw(
        &mut self,
        frame: &AggregatedFrame<'_>,
        copy: bool,
    ) -> Result<Option<CopyOutputResult>, CopyFailure> {
        if self.failed {
            return Ok(None);
        }
        if self.context.is_lost()
            && let Err(error) = self.recreate_context()
        {
            self.fail(error);
            return Ok(None);
        }
        // A texture to draw into first: without one the frame is skipped
        // whole, and nothing is uploaded. Uploads wait in wgpu until the
        // next submit, which a skipped frame never makes: uploading a new
        // frame's tiles at every BeginFrame while the window is hidden
        // piles them up, gigabytes a minute with an animation running. The
        // next frame drawn uploads what it needs.
        let target = self.target()?;
        // What wgpu reports of the frame is caught before it is presented:
        // one it reported an error of isn't (the last stays on the screen),
        // nor copied.
        let context = self.context.clone();
        let (readback, error) = context.scoped("a frame", || self.record(frame, &target, copy));
        if error.is_some() {
            return Ok(None);
        }
        if let Some(Output::Surface { presenter, .. }) = &mut self.output {
            presenter.present(&self.context.queue, target, &self.context.submit_lock);
        }
        // wgpu lets go of a texture only once it has seen that the GPU is
        // done with it, and looks only as something is submitted or the
        // device polled. Nothing may be drawn for long after this frame (the
        // last of a tab that is closed): it is looked at till the GPU has
        // drawn this one.
        self.context.drop_once_read(());
        Ok(readback.and_then(|readback| readback.read(&self.context.device)))
    }

    /// Uploads what `frame` needs, draws it into `target` and submits it,
    /// with a copy if `copy` and the output can be copied from. Nothing is
    /// submitted if its vertices have no buffer.
    fn record(
        &mut self,
        frame: &AggregatedFrame<'_>,
        target: &FrameTarget,
        copy: bool,
    ) -> Option<Readback> {
        self.sync_resources(frame);
        self.filtered.clear();
        let size = self.output().size();
        let texture = target.texture();

        // Each pass's draw commands, in the frame's order (a pass before the
        // quads that draw it); the root last, into the output. Vertices go
        // back-to-front (quad lists are front-to-back), in buffers of
        // VERTICES_PER_BUFFER at most.
        let mut vertices: Vec<Vec<Vertex>> = vec![Vec::new()];
        let mut passes: Vec<PassDraw<'_>> = Vec::new();
        // What the quads are drawn by besides: which of it each pass's quads
        // multiply in.
        let mut uniforms = QuadUniforms::new(usize::try_from(self.context.uniform_stride).ok()?);
        let mut matrices_of: HashMap<RenderPassId, u32> = HashMap::new();
        // The passes drawn so far, by id.
        let mut drawn: HashMap<RenderPassId, PassTarget> = HashMap::new();
        // Validated backdrop filters for earlier non-root passes, by id.
        let mut backdrops: HashMap<RenderPassId, BackdropSpec<'_>> = HashMap::new();
        let max = self
            .context
            .device
            .limits()
            .max_texture_dimension_2d
            .min(MAX_TEXTURE_SIZE);
        let last = frame.render_pass_list.len().saturating_sub(1);
        for (index, pass) in frame.render_pass_list.iter().enumerate() {
            let (id, target) = if index == last {
                let origin = PointF::new(0.0, 0.0);
                (
                    None,
                    PassTarget {
                        origin,
                        size,
                        content_size: size,
                    },
                )
            } else {
                // A pass of an id drawn already (which a frame Viz takes
                // hasn't), or of no area, isn't drawn; nor one whose mask
                // isn't, which masks all of it away.
                if drawn.contains_key(&pass.id)
                    || pass.backdrop_mask.is_some_and(|m| !drawn.contains_key(&m))
                {
                    continue;
                }
                let Some((origin, area)) = pass_area(pass.output_rect, max) else {
                    continue;
                };
                let needed = pass_texture_size(area, max);
                let kept = self.render_passes.get(&pass.id).map(|texture| texture.size);
                let size = match kept {
                    Some(kept) if kept.width >= needed.width && kept.height >= needed.height => {
                        kept
                    }
                    _ => {
                        let texture = self.context.render_target(needed);
                        self.render_passes.insert(pass.id, texture);
                        needed
                    }
                };
                // The whole texture: what it has past the pass's area is
                // cleared, and drawn by no quad of the pass.
                (
                    Some(pass.id),
                    PassTarget {
                        origin,
                        size,
                        content_size: area,
                    },
                )
            };
            let steps = self.quads_of(
                pass,
                target,
                &drawn,
                &matrices_of,
                &backdrops,
                &mut vertices,
                &mut uniforms,
            );
            let has_backdrop = steps.iter().any(|s| matches!(s, PassStep::Backdrop(_)));
            let backdrop_bounds = if id.is_some() && !pass.backdrop_filters.is_empty() {
                pass.backdrop_filter_bounds.and_then(sanitize_rrect)
            } else {
                None
            };
            let backdrop_mask = pass.backdrop_mask.and_then(|mask| {
                let PassTarget {
                    origin,
                    size,
                    content_size,
                } = *drawn.get(&mask)?;
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "a pass's area fits in MAX_TEXTURE_SIZE"
                )]
                let (width, height) = (content_size.width as f32, content_size.height as f32);
                Some(BackdropMask {
                    id: mask,
                    rect: RectF::new(origin.x, origin.y, width, height),
                    texture_size: size,
                })
            });
            let has_spec = id.is_some() && (backdrop_bounds.is_some() || backdrop_mask.is_some());
            // Its filters drawn as passes, and the color matrices after
            // them, which the quads drawing it multiply in. When the pass also
            // carries an active `backdrop-filter`, defer `pass.filters` until
            // the backdrop and foreground have been grouped together so
            // `filter` applies to their composite (Filter Effects Level 2 §3),
            // and a mask after it.
            let (filters, quad_filters) = if has_spec {
                (&[][..], &[][..])
            } else {
                pass.filters
                    .split_at_checked(quad_matrices_at(&pass.filters))
                    .unwrap_or((&pass.filters, &[]))
            };
            passes.push(PassDraw {
                id,
                target,
                steps,
                filters,
                has_backdrop,
            });
            if let Some(id) = id {
                drawn.insert(id, target);
                if let Some(quad) = QuadMatrices::of(quad_filters) {
                    matrices_of.insert(id, uniforms.push(&quad));
                }
                if has_spec {
                    let (pass_filters, quad_filters) = pass
                        .backdrop_filters
                        .split_at_checked(quad_matrices_at(&pass.backdrop_filters))
                        .unwrap_or((&pass.backdrop_filters, &[]));
                    backdrops.insert(
                        id,
                        BackdropSpec {
                            pass_filters,
                            quad_matrices: QuadMatrices::of(quad_filters)
                                .unwrap_or(QuadMatrices::NONE),
                            fg_filters: &pass.filters,
                            fg_outset: filter_outset(&pass.filters),
                            bounds: backdrop_bounds,
                            mask: backdrop_mask,
                        },
                    );
                }
            }
        }
        // A frame without a pass still clears the output.
        if frame.render_pass_list.is_empty() {
            let origin = PointF::new(0.0, 0.0);
            passes.push(PassDraw {
                id: None,
                target: PassTarget {
                    origin,
                    size,
                    content_size: size,
                },
                steps: Vec::new(),
                filters: &[],
                has_backdrop: false,
            });
        }
        // Textures of passes this frame hasn't are let go (Chromium's
        // `UpdateRenderPassTextures`).
        self.render_passes.retain(|id, _| drawn.contains_key(id));

        let root_has_backdrop = passes
            .last()
            .is_some_and(|p| p.id.is_none() && p.has_backdrop);
        let root_offscreen =
            root_needs_offscreen(root_has_backdrop, size, texture.format(), texture.usage())
                .then(|| self.filter_textures.take(&self.context, size));
        let root_blit = root_offscreen.as_ref().and_then(|off| {
            #[expect(
                clippy::cast_precision_loss,
                reason = "output dimensions fit in MAX_TEXTURE_SIZE"
            )]
            let full = RectF::new(0.0, 0.0, off.size.width as f32, off.size.height as f32);
            push_quad(
                &mut vertices,
                size,
                0.0,
                0.0,
                full,
                full,
                off.size,
                &Transform::IDENTITY,
                None,
                None,
                None,
                Source::White,
                true,
                [1.0; 4],
                QuadUniforms::NO_MATRICES,
                BlendMode::SrcOver,
            )
        });

        let root_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let buffers = QuadBuffers {
            vertices: vertices
                .iter()
                .filter(|vertices| !vertices.is_empty())
                .map(|vertices| self.vertex_buffer(vertices))
                .collect::<Option<Vec<_>>>()?,
            uniforms: self.uniforms_bind_group(&uniforms)?,
            stride: u32::try_from(uniforms.stride).ok()?,
        };

        let bg = frame.background_color.premultiplied_f32();
        let mut encoder = self
            .context
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("viz") });
        for PassDraw {
            id,
            target,
            steps,
            filters,
            ..
        } in &passes
        {
            let (target_tex, view, format, clear) = match id {
                Some(id) => {
                    let Some(pass_tex) = self.render_passes.get(id) else {
                        continue;
                    };
                    (
                        &*pass_tex.texture,
                        &pass_tex.view,
                        RENDER_PASS_FORMAT,
                        wgpu::Color::TRANSPARENT,
                    )
                }
                None => {
                    let clear = wgpu::Color {
                        r: bg[0] as f64,
                        g: bg[1] as f64,
                        b: bg[2] as f64,
                        a: bg[3] as f64,
                    };
                    match &root_offscreen {
                        Some(off) => (&*off.texture, &off.view, RENDER_PASS_FORMAT, clear),
                        None => (texture, &root_view, texture.format(), clear),
                    }
                }
            };
            let label = if id.is_some() {
                "viz render pass"
            } else {
                "viz root pass"
            };
            let target = QuadTarget {
                format,
                full: (0, 0, target.size.width, target.size.height),
                allow_blend: id.is_some(),
                backdrop: None,
            };
            let mut cleared = false;
            let mut cursor = 0_usize;
            while cursor < steps.len() {
                // What is drawn alone, over what is there.
                let (cmd, source) = match steps.get(cursor) {
                    Some(PassStep::Quad(cmd)) if cmd.backdrop.is_some() => {
                        cursor = cursor.saturating_add(1);
                        if !cleared {
                            cleared = true;
                            let load = wgpu::LoadOp::Clear(clear);
                            drop(begin_color_pass(&mut encoder, label, view, load));
                        }
                        (cmd, None)
                    }
                    Some(PassStep::Quad(_)) => {
                        let start = cursor;
                        while let Some(PassStep::Quad(cmd)) = steps.get(cursor)
                            && cmd.backdrop.is_none()
                        {
                            cursor = cursor.saturating_add(1);
                        }
                        let load = if cleared {
                            wgpu::LoadOp::Load
                        } else {
                            cleared = true;
                            wgpu::LoadOp::Clear(clear)
                        };
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some(label),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load,
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        let mut bound = QuadsBound::default();
                        for step in steps.get(start..cursor).unwrap_or_default() {
                            let PassStep::Quad(cmd) = step else {
                                continue;
                            };
                            self.encode_quad(&mut pass, cmd, None, target, &buffers, &mut bound);
                        }
                        continue;
                    }
                    Some(PassStep::Backdrop(bd)) => {
                        cursor = cursor.saturating_add(1);
                        if !cleared {
                            cleared = true;
                            let _ = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                label: Some(label),
                                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                    view,
                                    depth_slice: None,
                                    resolve_target: None,
                                    ops: wgpu::Operations {
                                        load: wgpu::LoadOp::Clear(clear),
                                        store: wgpu::StoreOp::Store,
                                    },
                                })],
                                depth_stencil_attachment: None,
                                timestamp_writes: None,
                                occlusion_query_set: None,
                                multiview_mask: None,
                            });
                        }
                        let pipelines = self
                            .filter_pipelines
                            .get_or_insert_with(|| FilterPipelines::new(&self.context.device));
                        // What is behind it, filtered.
                        let behind = match &bd.backdrop {
                            Some(backdrop) => {
                                let filtered = filtered_backdrop(
                                    &self.context,
                                    pipelines,
                                    &mut self.filter_textures,
                                    &mut encoder,
                                    target_tex,
                                    backdrop,
                                );
                                let Some(filtered) = filtered else {
                                    continue;
                                };
                                Some((backdrop, filtered))
                            }
                            None => None,
                        };
                        let Some(group) = &bd.group else {
                            if let Some((backdrop, filtered)) = &behind {
                                let _ = pipelines.draw_backdrop(
                                    &self.context,
                                    &mut encoder,
                                    view,
                                    backdrop.scissor,
                                    filtered,
                                    &backdrop.vertices,
                                    &backdrop.uniform,
                                    wgpu::LoadOp::Load,
                                );
                            }
                            continue;
                        };
                        let cleared = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
                        let group_tex = self.filter_textures.take(&self.context, group.size);
                        let group_target = QuadTarget {
                            format: RENDER_PASS_FORMAT,
                            full: (0, 0, group.size.width, group.size.height),
                            allow_blend: false,
                            backdrop: None,
                        };
                        if let Some((backdrop, filtered)) = &behind
                            && pipelines
                                .draw_backdrop(
                                    &self.context,
                                    &mut encoder,
                                    &group_tex.view,
                                    backdrop.scissor,
                                    filtered,
                                    &backdrop.vertices,
                                    &backdrop.uniform,
                                    cleared,
                                )
                                .is_none()
                        {
                            continue;
                        }
                        if group.fg.is_some() || behind.is_none() {
                            let load = if behind.is_some() {
                                wgpu::LoadOp::Load
                            } else {
                                cleared
                            };
                            let mut gpass = begin_color_pass(
                                &mut encoder,
                                "viz backdrop group fg",
                                &group_tex.view,
                                load,
                            );
                            if let Some(fg) = &group.fg {
                                self.encode_quad(
                                    &mut gpass,
                                    fg,
                                    None,
                                    group_target,
                                    &buffers,
                                    &mut QuadsBound::default(),
                                );
                            }
                        }
                        let final_tex = if group.fg_filters.is_empty() {
                            group_tex
                        } else {
                            let pipelines = self
                                .filter_pipelines
                                .get_or_insert_with(|| FilterPipelines::new(&self.context.device));
                            let Some(out_tex) = pipelines.apply(
                                &self.context,
                                &mut encoder,
                                &group_tex,
                                group.fg_filters,
                                EdgeMode::None,
                                &mut self.filter_textures,
                            ) else {
                                continue;
                            };
                            out_tex
                        };
                        if let Some(mask) = &group.mask {
                            let mask_tex = self.filter_textures.take(&self.context, group.size);
                            let mut mpass = begin_color_pass(
                                &mut encoder,
                                "viz backdrop group mask",
                                &mask_tex.view,
                                cleared,
                            );
                            self.encode_quad(
                                &mut mpass,
                                &mask.quad,
                                None,
                                group_target,
                                &buffers,
                                &mut QuadsBound::default(),
                            );
                            drop(mpass);
                            let mut kpass = begin_color_pass(
                                &mut encoder,
                                "viz backdrop group masked",
                                &final_tex.view,
                                wgpu::LoadOp::Load,
                            );
                            self.encode_quad(
                                &mut kpass,
                                &mask.keep,
                                Some(&mask_tex),
                                QuadTarget {
                                    allow_blend: true,
                                    ..group_target
                                },
                                &buffers,
                                &mut QuadsBound::default(),
                            );
                        }
                        (&group.blit, Some(final_tex))
                    }
                    None => break,
                };
                let backdrop = cmd.backdrop.filter(|_| target.allow_blend).map(|at| {
                    let textures = &mut self.filter_textures;
                    snapshot(&self.context, textures, &mut encoder, target_tex, at)
                });
                let mut pass = begin_color_pass(&mut encoder, label, view, wgpu::LoadOp::Load);
                self.encode_quad(
                    &mut pass,
                    cmd,
                    source.as_ref(),
                    QuadTarget {
                        backdrop: backdrop.as_ref(),
                        ..target
                    },
                    &buffers,
                    &mut QuadsBound::default(),
                );
                drop(pass);
                if let Some(backdrop) = &backdrop {
                    self.filter_textures.drawn_from(backdrop);
                }
            }
            if !cleared {
                let _ = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(label),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(clear),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
            }
            // What the pass drew through its filters, which the quads after
            // draw instead.
            if let Some(id) = id
                && !filters.is_empty()
                && let Some(source) = self.render_passes.get(id).cloned()
            {
                let pipelines = self
                    .filter_pipelines
                    .get_or_insert_with(|| FilterPipelines::new(&self.context.device));
                let filtered = pipelines.apply(
                    &self.context,
                    &mut encoder,
                    &source,
                    filters,
                    EdgeMode::None,
                    &mut self.filter_textures,
                );
                if let Some(filtered) = filtered {
                    self.filtered.insert(*id, filtered);
                }
            }
        }
        if let (Some(off), Some(blit)) = (&root_offscreen, &root_blit) {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("viz root backdrop blit"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &root_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let root_target = QuadTarget {
                format: texture.format(),
                full: (0, 0, size.width, size.height),
                allow_blend: false,
                backdrop: None,
            };
            self.encode_quad(
                &mut pass,
                blit,
                Some(off),
                root_target,
                &buffers,
                &mut QuadsBound::default(),
            );
        }
        let readback = (copy && self.output().readback())
            .then(|| Readback::record(&self.context.device, &mut encoder, texture));
        {
            let _submitting = self
                .context
                .submit_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            // What the frame draws may be in pixels staged since the last
            // flush: their copies go first.
            let staged = self.context.take_staged();
            self.context
                .queue
                .submit(staged.into_iter().chain([encoder.finish()]));
        }
        self.filter_textures.end_frame();
        readback
    }

    /// Records a single [`DrawCmd`] into an open render pass, substituting
    /// `override_texture` when blitting a transient offscreen target.
    fn encode_quad(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        cmd: &DrawCmd,
        override_texture: Option<&UploadedResource>,
        target: QuadTarget,
        buffers: &QuadBuffers,
        bound: &mut QuadsBound,
    ) {
        let (x, y, w, h) = cmd.scissor.unwrap_or(target.full);
        if w == 0
            || h == 0
            || (cmd.blend != BlendMode::SrcOver && !target.allow_blend)
            || needs_backdrop(cmd.blend) != target.backdrop.is_some()
        {
            return;
        }
        let texture = match (override_texture, cmd.source) {
            (Some(texture), _) => Some(texture),
            (None, Source::White) => Some(&self.context.white),
            (None, Source::Resource(id, ..)) => self.resources.get(&id),
            (None, Source::RenderPass(id)) => self
                .filtered
                .get(&id)
                .or_else(|| self.render_passes.get(&id)),
            (None, Source::Video(..)) => None,
        };
        let bind_group = match (texture, cmd.source) {
            (Some(texture), _) if cmd.linear => self.context.linear(texture),
            (Some(texture), _) => &texture.bind_group,
            (None, Source::Video(id, _)) => match self.videos.get(&id) {
                Some(picture) => &picture.bind_group,
                None => return,
            },
            (None, _) => return,
        };
        let shader = cmd.source.shader();
        if bound.pipeline != Some((shader, cmd.blend)) {
            pass.set_pipeline(&self.context.pipeline(target.format, shader, cmd.blend));
            bound.pipeline = Some((shader, cmd.blend));
        }
        if bound.vertices != Some(cmd.buffer) {
            let Some(vertices) = buffers.vertices.get(cmd.buffer) else {
                return;
            };
            pass.set_vertex_buffer(0, vertices.slice(..));
            bound.vertices = Some(cmd.buffer);
        }
        pass.set_scissor_rect(x, y, w, h);
        pass.set_bind_group(0, bind_group, &[]);
        if let Some(backdrop) = target.backdrop {
            pass.set_bind_group(2, &backdrop.bind_group, &[]);
        }
        if bound.uniform != Some(cmd.uniform) {
            let Some(offset) = cmd.uniform.checked_mul(buffers.stride) else {
                return;
            };
            pass.set_bind_group(1, &buffers.uniforms, &[offset]);
            bound.uniform = Some(cmd.uniform);
        }
        let vertices = cmd.first_vertex..cmd.first_vertex.saturating_add(cmd.vertex_count);
        pass.draw(vertices, 0..1);
    }

    /// The draw steps of `pass`'s quads into `target`, their vertices appended
    /// to `vertices`. A quad drawing a pass draws one of `drawn` (by id), else
    /// nothing.
    ///
    /// Consecutive quads sharing a non-zero `sorting_context_id` are collected
    /// as [`DrawPolygon`]s, depth-sorted and split along plane intersections
    /// via [`BspTree`], and emitted back-to-front. Quads with
    /// `sorting_context_id == 0` stay on the zero-overhead 2D/perspective path.
    #[expect(
        clippy::too_many_arguments,
        reason = "what earlier passes left, and what the frame's quads are put in"
    )]
    fn quads_of<'a>(
        &self,
        pass: &CompositorRenderPass,
        target: PassTarget,
        drawn: &HashMap<RenderPassId, PassTarget>,
        matrices_of: &HashMap<RenderPassId, u32>,
        backdrops: &HashMap<RenderPassId, BackdropSpec<'a>>,
        vertices: &mut Vec<Vec<Vertex>>,
        uniforms: &mut QuadUniforms,
    ) -> Vec<PassStep<'a>> {
        struct ResolvedQuad<'a> {
            rect: RectF,
            sqs: SharedQuadState,
            scissor: Option<(u32, u32, u32, u32)>,
            source: Source,
            texels: RectF,
            texture_size: Size,
            nearest: bool,
            color: [f32; 4],
            uniform: u32,
            backdrop: Option<BackdropSpec<'a>>,
        }

        let mut steps = Vec::new();
        // Into the target's pixels: what is drawn, clipped and rounded.
        let (dx, dy) = (-target.origin.x, -target.origin.y);
        // Where a quad is drawn at most, its edges anti-aliased in the pixels
        // around it.
        let shown = |item: &ResolvedQuad<'_>| {
            let rect = item.sqs.quad_to_target_transform.map_rect(item.rect);
            let rect = rect.inset(-1.0);
            let rect = item
                .sqs
                .clip_rect
                .map_or(rect, |clip| rect.intersect(&clip));
            rect.offset(dx, dy)
        };
        let content_limit = (0, 0, target.content_size.width, target.content_size.height);

        let mut resolve = |quad: &DrawQuad, sqs: SharedQuadState| -> Option<ResolvedQuad<'a>> {
            let scissor = Self::scissor(target.size, sqs.clip_rect.map(|c| c.offset(dx, dy)));
            let mut uniform = QuadUniforms::NO_MATRICES;
            let mut backdrop = None;
            let (source, texels, texture_size, nearest, color) = match quad.material {
                Material::SolidColor { color } => {
                    let c = color.premultiplied_f32().map(|v| v * sqs.opacity);
                    let unit = RectF::new(0.0, 0.0, 1.0, 1.0);
                    (Source::White, unit, Size::new(1, 1), true, c)
                }
                Material::Texture {
                    resource_id,
                    tex_coord_rect,
                    nearest_neighbor,
                } => {
                    let res = self.resources.get(&resource_id)?;
                    let texels = match res.origin {
                        SurfaceOrigin::TopLeft => tex_coord_rect,
                        SurfaceOrigin::BottomLeft => upside_down(tex_coord_rect, res.size),
                    };
                    (
                        Source::Resource(resource_id, res.alpha_type, res.color_space),
                        texels,
                        res.size,
                        nearest_neighbor,
                        [sqs.opacity; 4],
                    )
                }
                // Its rect is in that pass's space, where its texture starts at
                // the pass's origin.
                Material::RenderPass { render_pass_id } => {
                    let origin = drawn.get(&render_pass_id)?.origin;
                    let texture = self.render_passes.get(&render_pass_id)?;
                    let texels = quad.rect.offset(-origin.x, -origin.y);
                    if let Some(&matrices) = matrices_of.get(&render_pass_id) {
                        uniform = matrices;
                    }
                    if let Some(&spec) = backdrops.get(&render_pass_id) {
                        if !(sqs.opacity > 0.0 && sqs.opacity.is_finite()) {
                            return None;
                        }
                        backdrop = Some(spec);
                    }
                    (
                        Source::RenderPass(render_pass_id),
                        texels,
                        texture.size,
                        false,
                        [sqs.opacity; 4],
                    )
                }
                // Its part of the picture is of a whole whose sides
                // are 1, whatever its size.
                Material::Video { stream, uv_rect } => {
                    let picture = self.videos.get(&stream)?;
                    uniform = uniforms.push(&picture.uniform(uv_rect)?);
                    (
                        Source::Video(stream, picture.config),
                        uv_rect,
                        Size::new(1, 1),
                        false,
                        [sqs.opacity; 4],
                    )
                }
                // The aggregator has replaced them: with the surface's quads,
                // and with a `Texture`.
                Material::Surface { .. } | Material::Presented { .. } => return None,
            };
            Some(ResolvedQuad {
                rect: quad.rect,
                sqs,
                scissor,
                source,
                texels,
                texture_size,
                nearest,
                color,
                uniform,
                backdrop,
            })
        };

        // Walk `pass.quad_list` from back to front (`len - 1` down to `0`).
        let mut cursor = pass.quad_list.len();
        while cursor > 0 {
            cursor = cursor.saturating_sub(1);
            let Some(quad) = pass.quad_list.get(cursor) else {
                break;
            };
            let sqs = pass
                .shared_quad_state_list
                .get(quad.shared_quad_state)
                .copied()
                .unwrap_or_default();
            if sqs.sorting_context_id == 0 {
                let Some(item) = resolve(quad, sqs) else {
                    continue;
                };
                if let Some(spec) = item.backdrop {
                    let step = build_backdrop_draw(
                        spec,
                        item.rect,
                        item.texels,
                        item.texture_size,
                        item.source,
                        item.uniform,
                        &item.sqs,
                        target.size,
                        content_limit,
                        dx,
                        dy,
                        item.scissor,
                        None,
                        vertices,
                    );
                    let whole = spec.needs_group()
                        || step.as_ref().is_some_and(|step| step.group.is_some());
                    steps.extend(step.map(|step| PassStep::Backdrop(Box::new(step))));
                    if whole {
                        continue;
                    }
                }
                if let Some(cmd) = push_quad(
                    vertices,
                    target.size,
                    dx,
                    dy,
                    item.rect,
                    item.texels,
                    item.texture_size,
                    &item.sqs.quad_to_target_transform,
                    item.sqs.quad_layer_rect,
                    item.sqs.rounded_clip,
                    item.scissor,
                    item.source,
                    item.nearest,
                    item.color,
                    item.uniform,
                    item.sqs.blend_mode,
                )
                .and_then(|cmd| cmd.mixed_in(shown(&item), content_limit))
                {
                    steps.push(PassStep::Quad(cmd));
                }
                continue;
            }

            // Collect the entire contiguous back-to-front run sharing `ctx_id`.
            let ctx_id = sqs.sorting_context_id;
            let mut items: Vec<(ResolvedQuad<'a>, Transform)> = Vec::new();
            let mut polygons: Vec<DrawPolygon> = Vec::new();
            let mut run_cursor = cursor;
            while let Some(q) = pass.quad_list.get(run_cursor) {
                let q_sqs = pass
                    .shared_quad_state_list
                    .get(q.shared_quad_state)
                    .copied()
                    .unwrap_or_default();
                if q_sqs.sorting_context_id != ctx_id {
                    break;
                }
                cursor = run_cursor;
                if let Some(item) = resolve(q, q_sqs) {
                    let to_target = Transform::translate(f64::from(dx), f64::from(dy))
                        .then(&item.sqs.quad_to_target_transform);
                    // A `backdrop-filter`-only pass may have an empty foreground
                    // rect while its backdrop bounds remain visible.
                    let poly_rect = if item.rect.width > 0.0 && item.rect.height > 0.0 {
                        item.rect
                    } else if let Some(bounds) = item.backdrop.and_then(|spec| spec.bounds) {
                        bounds.rect
                    } else {
                        item.rect
                    };
                    let item_index = items.len();
                    if let Some(poly) =
                        DrawPolygon::from_quad(poly_rect, &to_target, item_index, item_index)
                    {
                        items.push((item, to_target));
                        polygons.push(poly);
                    }
                }
                if run_cursor == 0 {
                    break;
                }
                run_cursor = run_cursor.saturating_sub(1);
            }

            if polygons.is_empty() {
                continue;
            }
            let emit = |poly: &DrawPolygon,
                        steps: &mut Vec<PassStep<'a>>,
                        vertices: &mut Vec<Vec<Vertex>>| {
                let Some((item, to_target)) = items.get(poly.quad_index()) else {
                    return;
                };
                if let Some(spec) = item.backdrop {
                    let split_arg = poly.is_split().then_some(poly);
                    let step = build_backdrop_draw(
                        spec,
                        item.rect,
                        item.texels,
                        item.texture_size,
                        item.source,
                        item.uniform,
                        &item.sqs,
                        target.size,
                        content_limit,
                        dx,
                        dy,
                        item.scissor,
                        split_arg,
                        vertices,
                    );
                    let whole = spec.needs_group()
                        || step.as_ref().is_some_and(|step| step.group.is_some());
                    steps.extend(step.map(|step| PassStep::Backdrop(Box::new(step))));
                    if whole {
                        return;
                    }
                }
                if let Some(cmd) = push_polygon(
                    vertices,
                    target.size,
                    dx,
                    dy,
                    item.rect,
                    item.texels,
                    item.texture_size,
                    &item.sqs.quad_to_target_transform,
                    to_target,
                    poly,
                    item.sqs.quad_layer_rect,
                    item.sqs.rounded_clip,
                    item.scissor,
                    item.source,
                    item.nearest,
                    item.color,
                    item.uniform,
                    item.sqs.blend_mode,
                )
                .and_then(|cmd| cmd.mixed_in(shown(item), content_limit))
                {
                    steps.push(PassStep::Quad(cmd));
                }
            };

            if polygons.len() == 1 {
                if let Some(poly) = polygons.first() {
                    emit(poly, &mut steps, vertices);
                }
            } else {
                let tree = BspTree::new(polygons);
                tree.traverse_back_to_front(|poly| emit(poly, &mut steps, vertices));
            }
        }
        for step in &mut steps {
            let cmd = match step {
                PassStep::Quad(cmd) => Some(cmd),
                PassStep::Backdrop(draw) => draw.group.as_mut().map(|group| &mut group.blit),
            };
            if let Some(cmd) = cmd
                && let Some(backdrop) = cmd.backdrop
            {
                cmd.uniform = uniforms.over_backdrop(cmd.uniform, backdrop);
            }
        }
        steps
    }

    /// The frame's uniforms, bound a quad's at a time; made as
    /// [`Self::vertex_buffer`] is.
    fn uniforms_bind_group(&self, uniforms: &QuadUniforms) -> Option<wgpu::BindGroup> {
        let bytes = &uniforms.bytes;
        let buffer = self.context.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viz quad uniforms"),
            size: bytes.len() as u64,
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: true,
        });
        let Ok(mut mapped) = buffer.get_mapped_range_mut(..) else {
            tracing::debug!(
                bytes = bytes.len(),
                "viz: no buffer for a frame's quads' uniforms"
            );
            return None;
        };
        mapped.slice(..).copy_from_slice(bytes);
        drop(mapped);
        buffer.unmap();
        Some(
            self.context
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("viz quad uniforms"),
                    layout: &self.context.uniforms_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &buffer,
                            offset: 0,
                            size: wgpu::BufferSize::new(QUAD_UNIFORM_SIZE),
                        }),
                    }],
                }),
        )
    }

    /// A buffer of `vertices` to draw from, made mapped and written into
    /// (as `DeviceExt::create_buffer_init` does, which panics when the
    /// buffer can't be made: past the device's limit, out of memory, a lost
    /// device). `None` then: what went wrong is the frame's error scope's.
    fn vertex_buffer(&self, vertices: &[Vertex]) -> Option<wgpu::Buffer> {
        let bytes: &[u8] = bytemuck::cast_slice(vertices);
        let buffer = self.context.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viz quads"),
            size: bytes.len() as u64,
            usage: wgpu::BufferUsages::VERTEX,
            mapped_at_creation: true,
        });
        // Not mapped, there is nothing to unmap (which wgpu would take as
        // another error).
        let Ok(mut mapped) = buffer.get_mapped_range_mut(..) else {
            tracing::debug!(bytes = bytes.len(), "viz: no buffer for a frame's vertices");
            return None;
        };
        mapped.slice(..).copy_from_slice(bytes);
        drop(mapped);
        buffer.unmap();
        Some(buffer)
    }
}

/// A frame being copied from the surface into a buffer the CPU can map
/// (what Skia's `readPixels` does for a `CopyOutputRequest` in Chromium).
struct Readback {
    buffer: wgpu::Buffer,
    size: Size,
    /// Each row's bytes in the buffer: whole multiples of
    /// `COPY_BYTES_PER_ROW_ALIGNMENT`.
    stride: u32,
    /// The surface is BGRA, not RGBA.
    bgra: bool,
}

impl Readback {
    /// Records copying `texture` (a surface texture, with `COPY_SRC`) to a
    /// new buffer, before the frame is presented.
    fn record(
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
    ) -> Self {
        let size = Size::new(texture.width(), texture.height());
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "a texture's side is at most the device's limit (32768 at the most \
                      any allows): 4 bytes a pixel, rounded up to 256, fit a u32; and two \
                      u32s' product a u64"
        )]
        let (stride, bytes) = {
            let stride = (size.width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
            (stride, u64::from(stride) * u64::from(size.height))
        };
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viz readback"),
            size: bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: Some(size.height),
                },
            },
            texture.size(),
        );
        let bgra = matches!(
            texture.format(),
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
        );
        Self {
            buffer,
            size,
            stride,
            bgra,
        }
    }

    /// Waits for the copy and reads it, once submitted. `None` if the
    /// device failed it (it was lost, say).
    fn read(self, device: &wgpu::Device) -> Option<CopyOutputResult> {
        let (sender, receiver) = std::sync::mpsc::channel();
        self.buffer
            .map_async(wgpu::MapMode::Read, .., move |result| {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "legacy unhandled send result"
                )]
                let _ = sender.send(result);
            });
        if let Err(err) = device.poll(wgpu::PollType::wait_indefinitely()) {
            tracing::warn!(%err, "viz: waiting for a readback");
            return None;
        }
        if let Err(err) = receiver.recv().ok()? {
            tracing::warn!(%err, "viz: mapping a readback");
            return None;
        }
        let view = self.buffer.get_mapped_range(..).ok()?;
        let pixels = tightly_packed_rgba(&view, self.size, self.stride, self.bgra);
        drop(view);
        self.buffer.unmap();
        CopyOutputResult::new(self.size, pixels)
    }
}

/// `size`'s pixels, as RGBA rows with nothing between them, from `rows`
/// that are `stride` bytes apart and BGRA if `bgra`.
fn tightly_packed_rgba(rows: &[u8], size: Size, stride: u32, bgra: bool) -> Vec<u8> {
    let row_bytes = size.width as usize * 4;
    // Only a hint: a size whose bytes don't fit takes none (a texture's do).
    let mut pixels = Vec::with_capacity(size.checked_byte_size().unwrap_or(0));
    for row in rows.chunks(stride as usize).take(size.height as usize) {
        // Each row is `stride` (at least its pixels') bytes but the last,
        // which may end at them.
        let Some(row) = row.get(..row_bytes) else {
            break;
        };
        pixels.extend_from_slice(row);
    }
    if bgra {
        for px in pixels.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    //! What needs no device; drawing is in `drawing_tests`.

    use super::*;

    const UNIT: RectF = RectF {
        x: 0.0,
        y: 0.0,
        width: 1.0,
        height: 1.0,
    };

    #[track_caller]
    fn assert_near(actual: [f32; 2], expected: [f32; 2]) {
        assert!(
            actual
                .iter()
                .zip(expected)
                .all(|(a, e)| (a - e).abs() < 1e-4),
            "{actual:?} is not {expected:?}"
        );
    }

    /// A picture whose lowest row is first is drawn from there up, as sharp as any that is
    /// neither scaled nor turned.
    #[test]
    fn a_picture_that_is_upside_down_is_drawn_from_its_end() {
        let size = Size::new(4, 10);
        let whole = upside_down(RectF::new(0.0, 0.0, 4.0, 10.0), size);
        assert_eq!(whole, RectF::new(0.0, 10.0, 4.0, -10.0));
        let part = upside_down(RectF::new(1.0, 2.0, 3.0, 5.0), size);
        assert_eq!(part, RectF::new(1.0, 8.0, 3.0, -5.0));
        let moved = Transform::translate(3.0, 4.0);
        let has_no_effect = |width, height| {
            let rect = RectF::new(0.0, 0.0, width, height);
            filter_has_no_effect(rect, part, &moved)
        };
        assert!(has_no_effect(3.0, 5.0));
        assert!(!has_no_effect(3.0, 6.0) && !has_no_effect(4.0, 5.0));
    }

    /// A quad moved to whole pixels is drawn as it is, its layer's
    /// edges or not: nothing is anti-aliased.
    #[test]
    fn a_quad_moved_to_whole_pixels_isnt_anti_aliased() {
        let rect = RectF::new(2.0, 3.0, 4.0, 2.0);
        let moved = Transform::translate(5.0, -1.0);
        let whole = corners(rect, UNIT, &moved, Some(rect)).expect("drawn");
        let positions = whole.map(|(p, ..)| p);
        assert_eq!(
            positions,
            [[7.0, 2.0], [11.0, 2.0], [7.0, 4.0], [11.0, 4.0]]
        );
        assert_eq!(
            whole.map(|(_, uv, _)| uv),
            [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]]
        );
        assert!(whole.iter().all(|(.., edges)| *edges == [NO_EDGE; 4]));
        // Moved by a part of a pixel, its layer's edges are.
        let part = Transform::translate(0.5, 0.0);
        let parted = corners(rect, UNIT, &part, Some(rect)).expect("drawn");
        assert!(
            parted
                .iter()
                .all(|(.., edges)| edges.iter().all(|&d| d < NO_EDGE))
        );
    }

    /// A turned quad's edges on its layer's go out half a pixel of the
    /// output, its texture coordinates with them, and are 0.5 from there.
    #[test]
    fn a_turned_quads_outside_edges_go_out_half_a_pixel() {
        let rect = RectF::new(0.0, 0.0, 4.0, 2.0);
        let turned = Transform::translate(10.0, 0.0).then(&Transform::rotate(90.0));
        let [top_left, top_right, bottom_left, bottom_right] =
            corners(rect, UNIT, &turned, Some(rect)).expect("drawn");
        // (x, y) goes to (10 - y, x).
        assert_near(top_left.0, [10.5, -0.5]);
        assert_near(top_right.0, [10.5, 4.5]);
        assert_near(bottom_left.0, [7.5, -0.5]);
        assert_near(bottom_right.0, [7.5, 4.5]);
        assert_near(top_left.1, [-0.125, -0.25]);
        assert_near(bottom_right.1, [1.125, 1.25]);
        assert_eq!(top_left.2, [-0.5, -0.5, 4.5, 2.5]);
        assert_eq!(bottom_right.2, [4.5, 2.5, -0.5, -0.5]);
    }

    /// A tile's edges inside its layer aren't anti-aliased (each tile
    /// would fade, and leave a seam), nor moved; its others are, by half a
    /// pixel of the output whatever the scale.
    #[test]
    fn a_tiles_edges_inside_its_layer_arent_anti_aliased() {
        let layer = RectF::new(0.0, 0.0, 8.0, 4.0);
        let tile = RectF::new(4.0, 0.0, 4.0, 4.0);
        let scaled = Transform::rotate(30.0).then(&Transform::scale(2.0, 2.0));
        let [top_left, top_right, bottom_left, bottom_right] =
            corners(tile, UNIT, &scaled, Some(layer)).expect("drawn");
        for (.., edges) in [top_left, top_right, bottom_left, bottom_right] {
            assert_eq!(edges[0], NO_EDGE, "the left, inside the layer");
        }
        assert!((top_left.2[1] + 0.5).abs() < 1e-4, "{:?}", top_left.2);
        assert!((top_right.2[2] + 0.5).abs() < 1e-4, "{:?}", top_right.2);
        assert!(
            (bottom_right.2[3] + 0.5).abs() < 1e-4,
            "{:?}",
            bottom_right.2
        );
        // The left corners are where the tile's left edge is: not moved
        // along x, only out along y (a quarter of a unit, half a pixel).
        let left = scaled.map_point_2d(PointF::new(4.0, -0.25)).unwrap();
        assert_near(top_left.0, [left.x, left.y]);
        // Not on its layer at all (no layer rect): none is.
        let none = corners(tile, UNIT, &scaled, None).expect("drawn");
        assert!(none.iter().all(|(.., edges)| *edges == [NO_EDGE; 4]));
    }

    /// Scaled more one way than the other, each edge still goes out half
    /// a pixel of the output: a unit of x is 2 pixels from the left and
    /// right edges, a unit of y 4 from the top and bottom.
    #[test]
    fn a_stretched_quads_edges_go_out_half_a_pixel_each_way() {
        let rect = RectF::new(0.0, 0.0, 2.0, 2.0);
        let stretched = Transform::scale(2.0, 4.0);
        let [top_left, .., bottom_right] =
            corners(rect, UNIT, &stretched, Some(rect)).expect("drawn");
        assert_near(top_left.0, [-0.5, -0.5]);
        assert_near(bottom_right.0, [4.5, 8.5]);
        assert_eq!(top_left.2, [-0.5, -0.5, 4.5, 8.5]);
        assert_eq!(bottom_right.2, [4.5, 8.5, -0.5, -0.5]);
    }

    /// One that flattens the quad, or isn't a number, draws nothing.
    #[test]
    fn a_quad_whose_matrix_cant_be_inverted_isnt_drawn() {
        for flat in [
            Transform::scale(0.0, 1.0),
            Transform::scale(f64::NAN, 1.0),
            Transform::scale(f64::INFINITY, 1.0),
        ] {
            assert!(corners(UNIT, UNIT, &flat, None).is_none(), "{flat:?}");
        }
    }

    /// Bilinear sampling draws as nearest does only for a quad moved to
    /// whole pixels, from whole texels, of its own size.
    #[test]
    fn filtering_has_no_effect_only_one_to_one_on_whole_pixels() {
        let rect = RectF::new(0.0, 0.0, 4.0, 2.0);
        let texels = RectF::new(2.0, 0.0, 4.0, 2.0);
        assert!(filter_has_no_effect(
            rect,
            texels,
            &Transform::translate(3.0, 1.0)
        ));
        assert!(filter_has_no_effect(
            rect.offset(0.5, 0.0),
            texels,
            &Transform::translate(0.5, 0.0)
        ));
        for (rect, texels, transform) in [
            (rect, texels, Transform::translate(0.5, 0.0)),
            (rect, texels, Transform::translate(0.0, 0.25)),
            (rect, texels.offset(0.5, 0.0), Transform::IDENTITY),
            (rect, texels.offset(0.0, 0.5), Transform::IDENTITY),
            (rect, RectF::new(0.0, 0.0, 2.0, 2.0), Transform::IDENTITY),
            (rect, RectF::new(0.0, 0.0, 4.0, 1.0), Transform::IDENTITY),
            (rect, texels, Transform::scale(2.0, 2.0)),
            (rect, texels, Transform::rotate(180.0)),
        ] {
            assert!(
                !filter_has_no_effect(rect, texels, &transform),
                "{rect:?} {texels:?} {transform:?}"
            );
        }
    }

    /// The surface is configured with an 8-bit, non-sRGB format wherever
    /// one is offered, whatever the surface puts first.
    #[test]
    fn the_swap_chain_format_has_eight_bits_a_channel() {
        use wgpu::TextureFormat::*;
        // A Wayland surface on Mesa (an AMD laptop, 2026-10-08): a float
        // format comes before the 8-bit ones, and reading it back would
        // need four bytes a pixel to hold eight.
        assert_eq!(
            swap_chain_format(&[
                Bgra8UnormSrgb,
                Rgba8UnormSrgb,
                Rgba16Float,
                Rgba16Unorm,
                Rgb10a2Unorm,
                Bgra8Unorm,
                Rgba8Unorm,
            ]),
            Some(Bgra8Unorm)
        );
        // Where the 8-bit format comes first (macOS), the same one.
        assert_eq!(
            swap_chain_format(&[Bgra8Unorm, Bgra8UnormSrgb]),
            Some(Bgra8Unorm)
        );
        assert_eq!(
            swap_chain_format(&[Rgba8UnormSrgb, Rgba8Unorm]),
            Some(Rgba8Unorm)
        );
        // Without one: anything that isn't sRGB, then the first offered.
        assert_eq!(
            swap_chain_format(&[Bgra8UnormSrgb, Rgba16Float]),
            Some(Rgba16Float)
        );
        assert_eq!(swap_chain_format(&[Bgra8UnormSrgb]), Some(Bgra8UnormSrgb));
        assert_eq!(swap_chain_format(&[]), None);
    }

    /// Rows lose the padding the copy needed, and BGRA becomes RGBA.
    #[test]
    fn readbacks_are_tightly_packed_rgba() {
        // 2x2, rows 12 bytes apart (8 of pixels, 4 of padding).
        let rows = [
            1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 0, 0, //
            9, 10, 11, 12, 13, 14, 15, 16, 0, 0, 0, 0,
        ];
        let size = Size::new(2, 2);
        assert_eq!(
            tightly_packed_rgba(&rows, size, 12, false),
            [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
        );
        assert_eq!(
            tightly_packed_rgba(&rows, size, 12, true),
            [3, 2, 1, 4, 7, 6, 5, 8, 11, 10, 9, 12, 15, 14, 13, 16]
        );
    }

    #[test]
    fn with_no_device_no_shared_image_is_made() {
        let images = GpuSharedImages::new();
        assert!(
            images.create_shared_image(Size::new(1, 1), &[0; 4]).err()
                == Some(SharedImageFailure::NoGpu)
        );
    }

    /// A pass draws the whole pixels its output rect covers, at most the
    /// largest texture a side; one of no area, or not of finite numbers,
    /// draws nothing.
    #[test]
    fn a_pass_draws_the_whole_pixels_its_output_covers() {
        let area = |x, y, w, h| pass_area(RectF::new(x, y, w, h), 100);
        assert_eq!(
            area(10.5, -3.25, 4.0, 2.5),
            Some((PointF::new(10.0, -4.0), Size::new(5, 4)))
        );
        assert_eq!(
            area(0.0, 0.0, 300.0, 7.0),
            Some((PointF::new(0.0, 0.0), Size::new(100, 7)))
        );
        for (x, y, w, h) in [
            (0.0, 0.0, 0.0, 4.0),
            (3.0, 3.0, 4.0, -1.0),
            (f32::NAN, 0.0, 4.0, 4.0),
            (0.0, 0.0, f32::INFINITY, 4.0),
            (f32::NEG_INFINITY, 0.0, 4.0, 4.0),
        ] {
            assert_eq!(area(x, y, w, h), None, "{x} {y} {w} {h}");
        }
    }

    /// Its texture is the next multiple of 64 a side, at most the largest
    /// texture.
    #[test]
    fn a_passs_texture_is_a_multiple_of_64_a_side() {
        assert_eq!(pass_texture_size(Size::new(1, 64), 8192), Size::new(64, 64));
        assert_eq!(
            pass_texture_size(Size::new(65, 129), 8192),
            Size::new(128, 192)
        );
        assert_eq!(
            pass_texture_size(Size::new(99, 100), 100),
            Size::new(100, 100)
        );
    }

    /// Surface resizes update the target dimensions and coalesce swap-chain
    /// reconfiguration onto `needs_reconfigure` instead of reconfiguring
    /// redundantly on identical or queued sizes.
    #[test]
    fn surface_resize_defers_reconfigure_until_draw() {
        let mut config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: wgpu::TextureFormat::Bgra8Unorm,
            width: 800,
            height: 600,
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: Vec::new(),
            color_space: Default::default(),
        };
        let mut needs_reconfigure = false;
        viz_platform::apply_surface_resize(
            &mut config,
            &mut needs_reconfigure,
            Size::new(800, 600),
        );
        assert!(!needs_reconfigure, "unchanged size must not reconfigure");
        viz_platform::apply_surface_resize(
            &mut config,
            &mut needs_reconfigure,
            Size::new(1024, 768),
        );
        assert!(needs_reconfigure, "size change must mark needs_reconfigure");
        assert_eq!((config.width, config.height), (1024, 768));
        viz_platform::apply_surface_resize(
            &mut config,
            &mut needs_reconfigure,
            Size::new(1200, 800),
        );
        assert!(needs_reconfigure, "queued resize keeps needs_reconfigure");
        assert_eq!((config.width, config.height), (1200, 800));
    }
}

#[cfg(test)]
mod shader_tests {
    /// The quads' shader, rounded clip included, parses and validates as
    /// WGSL (the drawing itself needs a GPU, which the tests don't have).
    #[test]
    fn the_shader_is_valid_wgsl() {
        use wgpu::naga;
        let source = crate::gpu_context::quad_shader();
        let module = naga::front::wgsl::parse_str(&source).expect("parses");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("validates");
    }

    /// The filters' shaders too.
    #[test]
    fn the_filters_shaders_are_valid_wgsl() {
        use wgpu::naga;
        let source = format!(
            "{}{}",
            crate::filters::FILTERS_WGSL,
            crate::filters::COLOR_MATRIX_WGSL
        );
        let module = naga::front::wgsl::parse_str(&source).expect("parses");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("validates");
    }
}

#[cfg(test)]
pub(crate) mod drawing_tests {
    //! Drawing on the process's adapter: a GPU where there is one, the CPU
    //! adapter with `MACHOPO_GPU_ADAPTER=cpu`. A pixel that blends or samples
    //! between texels may be 1 off from another adapter's (each rounds its
    //! own way), so those are compared within 1; the rest exactly.

    use std::sync::Mutex;

    use gfx::{Color, PointF, RRectF, Rect, RectF, Size, SizeF, Transform, Vector2dF};
    use protocol::viz::*;

    use super::*;
    use crate::Display;
    use crate::gpu_context::Tolerating;

    mod blending;
    pub(crate) mod video;

    pub(crate) const SINK: FrameSinkId = FrameSinkId {
        client_id: 1,
        sink_id: 1,
    };

    /// Held by each test: one loses the process's device, which the others
    /// draw with.
    static GPU: Mutex<()> = Mutex::new(());

    pub(crate) fn gpu() -> std::sync::MutexGuard<'static, ()> {
        GPU.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn frame(size: Size, sqs: SharedQuadState, quads: Vec<DrawQuad>) -> CompositorFrame {
        let area = RectF::new(0.0, 0.0, size.width as f32, size.height as f32);
        CompositorFrame {
            metadata: CompositorFrameMetadata {
                device_scale_factor: 1.0,
                frame_token: 1,
                root_background_color: Color::WHITE,
                ..Default::default()
            },
            resource_list: Vec::new(),
            render_pass_list: vec![CompositorRenderPass {
                filters: Vec::new(),
                backdrop_filters: Vec::new(),
                backdrop_filter_bounds: None,
                backdrop_mask: None,
                id: RenderPassId(1),
                output_rect: area,
                damage_rect: area,
                shared_quad_state_list: vec![sqs],
                quad_list: quads,
            }],
            hit_test: None,
        }
    }

    fn solid(color: Color, rect: RectF) -> DrawQuad {
        DrawQuad {
            rect,
            shared_quad_state: 0,
            material: Material::SolidColor { color },
        }
    }

    /// A window's, which keeps what it is told, and has one picture to draw on
    /// at most.
    #[derive(Default)]
    struct Told {
        sizes: Arc<Mutex<Vec<(Size, f32)>>>,
        picture: Option<wgpu::Texture>,
        buffers: u32,
    }

    impl PlatformPresenter for Told {
        fn compatible_surface(&self) -> Option<&wgpu::Surface<'static>> {
            None
        }
        fn configure_for_device(
            &mut self,
            _: &wgpu::Adapter,
            _: &wgpu::Device,
            _: &wgpu::Queue,
            _: &Mutex<()>,
        ) -> Result<(), String> {
            Ok(())
        }
        fn resize(&mut self, size: Size, scale: f32) {
            self.sizes.lock().unwrap().push((size, scale));
        }
        fn set_background_color(&mut self, _: Color) {}
        fn size(&self) -> Size {
            Size::new(1, 1)
        }
        fn scale(&self) -> f32 {
            1.0
        }
        fn format(&self) -> wgpu::TextureFormat {
            wgpu::TextureFormat::Bgra8Unorm
        }
        fn supports_readback(&self) -> bool {
            false
        }
        fn buffers(&self) -> u32 {
            self.buffers
        }
        fn acquire_target(
            &mut self,
            _: &wgpu::Device,
            _: &wgpu::Queue,
            _: &Mutex<()>,
        ) -> Result<FrameTarget, viz_platform::PresentError> {
            let picture = self.picture.clone().map(FrameTarget::Texture);
            picture.ok_or(viz_platform::PresentError::SkipFrame)
        }
        fn present(&mut self, _: &wgpu::Queue, _: FrameTarget, _: &Mutex<()>) {}
    }

    /// A window's presenter is told the window's scale with its size: a
    /// layer drawn into in another process is sized by it.
    #[test]
    fn a_presenter_is_told_the_windows_scale_with_its_size() {
        let _gpu = gpu();
        let window = Told::default();
        let told = Arc::clone(&window.sizes);
        let mut renderer = WgpuRenderer::with_presenter(Box::new(window), GpuSharedImages::new())
            .expect("an adapter");
        renderer.resize(Size::new(800, 600), 2.0);
        // Minimized: nothing changes.
        renderer.resize(Size::new(0, 0), 3.0);
        assert_eq!(*told.lock().unwrap(), [(Size::new(800, 600), 2.0)]);
    }

    /// What a window shows is the presenter's, which makes as many as it says:
    /// known once there is one to draw on. Without a window it is the one there
    /// is.
    #[test]
    fn a_windows_pictures_are_counted() {
        let _gpu = gpu();
        let context = GpuContext::shared(None, &DeviceNeeds::default()).expect("an adapter");
        let size = Size::new(40, 30);
        let picture = Texture::new(
            &context.device,
            Kind::Window,
            "a window's",
            size,
            wgpu::TextureFormat::Bgra8Unorm,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let window = Told {
            picture: Some(wgpu::Texture::clone(&picture)),
            buffers: 3,
            ..Told::default()
        };
        let mut renderer = WgpuRenderer::with_presenter(Box::new(window), GpuSharedImages::new())
            .expect("an adapter");
        let counted = |renderer: &WgpuRenderer| match &renderer.output {
            Some(Output::Surface { counted, .. }) => (counted.kind(), counted.bytes()),
            _ => panic!("no window's"),
        };
        assert_eq!(counted(&renderer), (Kind::Window, 0));
        for _ in 0..2 {
            assert!(renderer.target().is_ok());
            assert_eq!(counted(&renderer), (Kind::Window, 40 * 30 * 4 * 3));
        }

        let renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let Some(Output::Offscreen { texture }) = &renderer.output else {
            panic!("a window's");
        };
        assert_eq!(texture.counted(), Some((Kind::Window, 40 * 30 * 4)));
    }

    fn display(size: Size) -> Display<WgpuRenderer> {
        let renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).expect("an adapter");
        let mut display = Display::new(renderer, SINK);
        display.add_frame_sink(SINK, protocol::viz::ChildProcessId::BROWSER);
        display
    }

    /// Draws what `display` has and reads it back.
    pub(crate) fn draw(display: &mut Display<WgpuRenderer>) -> CopyOutputResult {
        display.request_copy_of_output(CopyOutputRequestId(1));
        assert!(display.draw_and_swap());
        let mut answers = display.take_copy_results();
        assert_eq!(answers.len(), 1, "answered once");
        answers.remove(0).1.expect("read back")
    }

    fn px(copy: &CopyOutputResult, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * copy.size.width + x) * 4) as usize;
        copy.pixels[i..i + 4].try_into().unwrap()
    }

    #[track_caller]
    fn assert_within_1(actual: [u8; 4], expected: [u8; 4]) {
        assert!(
            actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 1),
            "{actual:?} is not within 1 of {expected:?}"
        );
    }

    /// A renderer whose lost device's next one can't draw says so, once,
    /// and draws nothing after (machopo then ends as closing it does):
    /// what it is asked then neither draws nor panics, its output gone or
    /// not.
    #[test]
    fn a_renderer_that_cant_draw_says_so_once_and_draws_no_more() {
        let _gpu = gpu();
        let size = Size::new(4, 4);
        let renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).expect("an adapter");
        let mut display = Display::new(renderer, SINK);
        display.add_frame_sink(SINK, protocol::viz::ChildProcessId::BROWSER);
        // A frame with a texture, its shared image made before the renderer
        // failed: drawn, the image would be the renderer's resource.
        display.create_shared_image(
            SINK,
            Mailbox(7),
            Size::new(2, 2),
            &[0, 0, 255, 255].repeat(4),
        );
        display.flush_shared_images();
        assert_eq!(display.take_failure(), None);
        display.renderer_mut().fail("the test's".into());
        display.renderer_mut().fail("again".into());
        assert_eq!(display.take_failure().as_deref(), Some("the test's"));
        assert_eq!(display.take_failure(), None, "once");
        let mut f = frame(
            size,
            SharedQuadState::default(),
            vec![DrawQuad {
                rect: RectF::new(0.0, 0.0, 2.0, 2.0),
                shared_quad_state: 0,
                material: Material::Texture {
                    resource_id: ResourceId(7),
                    tex_coord_rect: RectF::new(0.0, 0.0, 2.0, 2.0),
                    nearest_neighbor: true,
                },
            }],
        );
        f.resource_list.push(TransferableResource {
            id: ResourceId(7),
            size: Size::new(2, 2),
            format: ResourceFormat::Rgba8Premul,
            shared_image: SharedImage::from_mailbox(Mailbox(7)),
        });
        display.submit_compositor_frame(SINK, LocalSurfaceId::default(), f.clone());
        display.draw_and_swap();
        assert!(display.renderer().resources.is_empty());
        // As a failed configuration leaves it.
        display.renderer_mut().output = None;
        assert_eq!(display.renderer().size(), Size::default());
        display.resize(Size::new(8, 8), 1.0);
        display.submit_compositor_frame(SINK, LocalSurfaceId::default(), f);
        display.request_copy_of_output(CopyOutputRequestId(1));
        display.draw_and_swap();
        assert_eq!(
            display.take_copy_results(),
            [(CopyOutputRequestId(1), None)]
        );
    }

    #[test]
    fn draws_texture_and_solid_quads_in_order() {
        let _gpu = gpu();
        let size = Size::new(4, 4);
        // 2x2 blue texture at (0,0); a half-transparent red solid quad on
        // top of it (front-most, so first in the list) covering column 1.
        let mut f = frame(
            size,
            SharedQuadState::default(),
            vec![
                solid(Color::rgba(255, 0, 0, 128), RectF::new(1.0, 0.0, 1.0, 4.0)),
                DrawQuad {
                    rect: RectF::new(0.0, 0.0, 2.0, 2.0),
                    shared_quad_state: 0,
                    material: Material::Texture {
                        resource_id: ResourceId(7),
                        tex_coord_rect: RectF::new(0.0, 0.0, 2.0, 2.0),
                        nearest_neighbor: true,
                    },
                },
            ],
        );
        f.resource_list.push(TransferableResource {
            id: ResourceId(7),
            size: Size::new(2, 2),
            format: ResourceFormat::Rgba8Premul,
            shared_image: SharedImage::from_mailbox(Mailbox(7)),
        });
        let mut display = display(size);
        display.create_shared_image(
            SINK,
            Mailbox(7),
            Size::new(2, 2),
            &[0, 0, 255, 255].repeat(4),
        );
        display.flush_shared_images();
        display.submit_compositor_frame(SINK, LocalSurfaceId::default(), f);
        let copy = draw(&mut display);
        assert_eq!(copy.size, size);
        assert_eq!(px(&copy, 0, 0), [0, 0, 255, 255]); // texture only
        assert_within_1(px(&copy, 1, 0), [128, 0, 127, 255]); // red@50% over blue
        assert_within_1(px(&copy, 1, 3), [255, 127, 127, 255]); // red@50% over white
        assert_eq!(px(&copy, 3, 3), [255, 255, 255, 255]); // background
    }

    /// A shared image a client made by a message is drawn by the frame
    /// that names its mailbox, with no pixels in the frame.
    #[test]
    fn a_shared_image_made_by_a_message_is_drawn() {
        let _gpu = gpu();
        let size = Size::new(2, 2);
        let mut f = frame(
            size,
            SharedQuadState::default(),
            vec![DrawQuad {
                rect: RectF::new(0.0, 0.0, 2.0, 2.0),
                shared_quad_state: 0,
                material: Material::Texture {
                    resource_id: ResourceId(7),
                    tex_coord_rect: RectF::new(0.0, 0.0, 2.0, 2.0),
                    nearest_neighbor: true,
                },
            }],
        );
        f.resource_list.push(TransferableResource {
            id: ResourceId(7),
            size,
            format: ResourceFormat::Rgba8Premul,
            shared_image: SharedImage::from_mailbox(Mailbox(3)),
        });
        let mut display = display(size);
        display.create_shared_image(SINK, Mailbox(3), size, &[0, 0, 255, 255].repeat(4));
        display.flush_shared_images();
        display.submit_compositor_frame(SINK, LocalSurfaceId::default(), f);
        let copy = draw(&mut display);
        assert_eq!(px(&copy, 0, 0), [0, 0, 255, 255]);
        assert_eq!(px(&copy, 1, 1), [0, 0, 255, 255]);
    }

    /// The uppermost row is the first, also of an image that has it first, and there are as
    /// many at a time as there is room for.
    #[test]
    fn an_images_rows_are_read_in_pieces() {
        let _gpu = self::gpu();
        let images = GpuSharedImages::new();
        let _renderer = WgpuRenderer::offscreen(Size::new(1, 1), images.clone()).unwrap();
        let (size, row) = (Size::new(3, 5), 3 * 4);
        let pixels: Vec<u8> = (0..size.height).flat_map(|y| [y as u8 + 1; 12]).collect();
        let image = images.create_shared_image(size, &pixels).unwrap();
        images.flush();
        let gpu = images.gpu().unwrap();
        let read = |from, limit| {
            let rows = crate::picture_reader::read_rows(&gpu, &image, from, limit)?;
            assert_eq!(rows.size, size);
            Some((rows.bytes, rows.are_last))
        };
        let of = |rows: std::ops::Range<usize>| pixels[rows.start * row..rows.end * row].to_vec();
        assert_eq!(read(0, 2 * row), Some((of(0..2), false)));
        assert_eq!(read(2, 3 * row - 1), Some((of(2..4), false)));
        assert_eq!(read(2, 3 * row), Some((of(2..5), true)));
        assert_eq!(read(4, 1000), Some((of(4..5), true)));
        assert_eq!(read(5, 1000), None);
    }

    /// A shared image made on a device since lost isn't drawn (its
    /// texture is the old device's) till its client makes it again on the
    /// new one, which it is told to.
    #[test]
    fn a_shared_image_of_a_lost_device_isnt_drawn_till_made_again() {
        let _gpu = gpu();
        let size = Size::new(2, 2);
        let mut f = frame(
            size,
            SharedQuadState::default(),
            vec![DrawQuad {
                rect: RectF::new(0.0, 0.0, 2.0, 2.0),
                shared_quad_state: 0,
                material: Material::Texture {
                    resource_id: ResourceId(7),
                    tex_coord_rect: RectF::new(0.0, 0.0, 2.0, 2.0),
                    nearest_neighbor: true,
                },
            }],
        );
        f.resource_list.push(TransferableResource {
            id: ResourceId(7),
            size,
            format: ResourceFormat::Rgba8Premul,
            shared_image: SharedImage::from_mailbox(Mailbox(3)),
        });
        let blue = [0, 0, 255, 255].repeat(4);
        let mut display = display(size);
        display.create_shared_image(SINK, Mailbox(3), size, &blue);
        display.flush_shared_images();
        display.submit_compositor_frame(SINK, LocalSurfaceId::default(), f.clone());
        assert_eq!(px(&draw(&mut display), 1, 1), [0, 0, 255, 255]);
        display.lose_context();
        display.submit_compositor_frame(SINK, LocalSurfaceId::default(), f.clone());
        assert_eq!(px(&draw(&mut display), 1, 1), [255, 255, 255, 255]);
        // Made again, as its client does once told.
        display.destroy_shared_image(SINK, Mailbox(3));
        display.create_shared_image(SINK, Mailbox(3), size, &blue);
        display.flush_shared_images();
        display.submit_compositor_frame(SINK, LocalSurfaceId::default(), f);
        assert_eq!(px(&draw(&mut display), 1, 1), [0, 0, 255, 255]);
    }

    /// A resource naming a shared image its client never made draws
    /// nothing (a lost device's, or a renderer's that is wrong).
    #[test]
    fn a_shared_image_nobody_made_isnt_drawn() {
        let _gpu = gpu();
        let size = Size::new(2, 2);
        let mut f = frame(
            size,
            SharedQuadState::default(),
            vec![DrawQuad {
                rect: RectF::new(0.0, 0.0, 2.0, 2.0),
                shared_quad_state: 0,
                material: Material::Texture {
                    resource_id: ResourceId(7),
                    tex_coord_rect: RectF::new(0.0, 0.0, 2.0, 2.0),
                    nearest_neighbor: true,
                },
            }],
        );
        f.resource_list.push(TransferableResource {
            id: ResourceId(7),
            size,
            format: ResourceFormat::Rgba8Premul,
            shared_image: SharedImage::from_mailbox(Mailbox(4)),
        });
        let mut display = display(size);
        display.submit_compositor_frame(SINK, LocalSurfaceId::default(), f);
        let copy = draw(&mut display);
        assert_eq!(px(&copy, 0, 0), [255, 255, 255, 255]);
        assert_eq!(px(&copy, 1, 1), [255, 255, 255, 255]);
    }

    /// Viz doesn't check what it is handed (the IO thread has, of a
    /// renderer process's; the rest are machopo's own compositors'), and
    /// draws what it can of a frame that can't be right, with no wgpu
    /// error (which panics in this debug build): a quad of a state its pass
    /// hasn't is the default state's, one of a resource the frame hasn't
    /// isn't drawn, and a client that isn't the root embedding the root
    /// gets the surface's default background where it would embed itself.
    #[test]
    fn what_cant_be_right_is_drawn_as_far_as_it_can_be() {
        let _gpu = gpu();
        let size = Size::new(4, 4);
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let full = RectF::new(0.0, 0.0, 4.0, 4.0);
        let mut display = display(size);
        display.add_frame_sink(tab, protocol::viz::ChildProcessId(1));
        display.register_frame_sink_hierarchy(SINK, tab);
        display.register_frame_sink_hierarchy(tab, SINK);
        let embeds = |sink| DrawQuad {
            rect: full,
            shared_quad_state: 0,
            material: Material::Surface {
                surface_range: protocol::viz::SurfaceRange::single(SurfaceId {
                    frame_sink_id: sink,
                    local_surface_id: LocalSurfaceId::default(),
                }),
                default_background_color: Color::WHITE,
            },
        };
        let tabs = frame(
            size,
            SharedQuadState::default(),
            vec![
                DrawQuad {
                    material: Material::Texture {
                        resource_id: ResourceId(99),
                        tex_coord_rect: full,
                        nearest_neighbor: true,
                    },
                    ..solid(Color::WHITE, full)
                },
                DrawQuad {
                    shared_quad_state: 5,
                    ..solid(Color::rgb(0, 0, 255), RectF::new(0.0, 0.0, 2.0, 2.0))
                },
                solid(Color::rgb(255, 0, 0), full),
                // Under the rest: the root's, which embeds this one (drawn as
                // its default background, where it would embed itself).
                embeds(SINK),
            ],
        );
        display.submit_compositor_frame(tab, LocalSurfaceId::default(), tabs);
        display.submit_compositor_frame(
            SINK,
            LocalSurfaceId::default(),
            frame(size, SharedQuadState::default(), vec![embeds(tab)]),
        );
        let copy = draw(&mut display);
        assert_eq!(px(&copy, 0, 0), [0, 0, 255, 255], "of the default state");
        assert_eq!(
            px(&copy, 3, 3),
            [255, 0, 0, 255],
            "the resource it hasn't drew nothing"
        );
    }

    /// A texture scaled up is sampled bilinearly (a canvas's), clamped at
    /// its edges, unless it asks for its nearest texel (a tile's).
    #[test]
    fn a_texture_is_sampled_bilinearly_unless_it_asks_for_the_nearest_texel() {
        let _gpu = gpu();
        let size = Size::new(4, 4);
        let draw_row = |nearest_neighbor| {
            let mut f = frame(
                size,
                SharedQuadState::default(),
                vec![DrawQuad {
                    rect: RectF::new(0.0, 0.0, 4.0, 1.0),
                    shared_quad_state: 0,
                    material: Material::Texture {
                        resource_id: ResourceId(7),
                        tex_coord_rect: RectF::new(0.0, 0.0, 2.0, 1.0),
                        nearest_neighbor,
                    },
                }],
            );
            f.resource_list.push(TransferableResource {
                id: ResourceId(7),
                size: Size::new(2, 1),
                format: ResourceFormat::Rgba8Premul,
                shared_image: SharedImage::from_mailbox(Mailbox(7)),
            });
            let mut display = display(size);
            display.create_shared_image(
                SINK,
                Mailbox(7),
                Size::new(2, 1),
                &[255, 0, 0, 255, 0, 0, 255, 255],
            );
            display.flush_shared_images();
            display.submit_compositor_frame(SINK, LocalSurfaceId::default(), f);
            let copy = draw(&mut display);
            [0, 1, 2, 3].map(|x| px(&copy, x, 0))
        };
        let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
        assert_eq!(draw_row(true), [red, red, blue, blue]);
        // A quarter and three quarters of the way between the centres;
        // the outer pixels are past them, at the edge texels.
        let linear = draw_row(false);
        assert_eq!(linear[0], red);
        assert_within_1(linear[1], [191, 0, 64, 255]);
        assert_within_1(linear[2], [64, 0, 191, 255]);
        assert_eq!(linear[3], blue);
    }

    /// A frame of `quads`, each with a state of its own.
    fn frame_of(size: Size, quads: Vec<(SharedQuadState, DrawQuad)>) -> CompositorFrame {
        let mut f = frame(size, SharedQuadState::default(), Vec::new());
        let pass = &mut f.render_pass_list[0];
        pass.shared_quad_state_list.clear();
        for (index, (state, quad)) in quads.into_iter().enumerate() {
            pass.shared_quad_state_list.push(state);
            pass.quad_list.push(DrawQuad {
                shared_quad_state: index,
                ..quad
            });
        }
        f
    }

    fn turned(transform: Transform, layer_rect: Option<RectF>) -> SharedQuadState {
        SharedQuadState {
            quad_to_target_transform: transform,
            quad_layer_rect: layer_rect,
            ..SharedQuadState::default()
        }
    }

    /// A quad is drawn where its matrix puts it, its texture turned with
    /// it.
    #[test]
    fn a_quad_is_drawn_where_its_matrix_puts_it() {
        let _gpu = gpu();
        let size = Size::new(8, 8);
        // (x, y) goes to (6 - y, 1 + x): 4 by 2 becomes 2 by 4 at (4, 1).
        let quarter = Transform::translate(6.0, 1.0).then(&Transform::rotate(90.0));
        let red = solid(Color::rgb(255, 0, 0), RectF::new(0.0, 0.0, 4.0, 2.0));
        // Two texels, blue then green along x, which goes down.
        let texture = DrawQuad {
            rect: RectF::new(0.0, 0.0, 2.0, 1.0),
            shared_quad_state: 0,
            material: Material::Texture {
                resource_id: ResourceId(7),
                tex_coord_rect: RectF::new(0.0, 0.0, 2.0, 1.0),
                nearest_neighbor: true,
            },
        };
        let mut f = frame_of(
            size,
            vec![
                (
                    turned(
                        Transform::translate(1.0, 0.0).then(&Transform::rotate(90.0)),
                        None,
                    ),
                    texture,
                ),
                (turned(quarter, None), red),
            ],
        );
        f.resource_list.push(TransferableResource {
            id: ResourceId(7),
            size: Size::new(2, 1),
            format: ResourceFormat::Rgba8Premul,
            shared_image: SharedImage::from_mailbox(Mailbox(7)),
        });
        let mut display = display(size);
        display.create_shared_image(
            SINK,
            Mailbox(7),
            Size::new(2, 1),
            &[0, 0, 255, 255, 0, 255, 0, 255],
        );
        display.flush_shared_images();
        display.submit_compositor_frame(SINK, LocalSurfaceId::default(), f);
        let copy = draw(&mut display);
        let (red, white) = ([255, 0, 0, 255], [255, 255, 255, 255]);
        for (x, y) in [(4, 1), (5, 1), (4, 4), (5, 4)] {
            assert_eq!(px(&copy, x, y), red, "({x}, {y}) is in it");
        }
        for (x, y) in [(3, 2), (6, 2), (4, 0), (5, 5)] {
            assert_eq!(px(&copy, x, y), white, "({x}, {y}) isn't");
        }
        assert_eq!(px(&copy, 0, 0), [0, 0, 255, 255], "the first texel on top");
        assert_eq!(px(&copy, 0, 1), [0, 255, 0, 255], "the second under it");
        assert_eq!(px(&copy, 1, 0), white);
    }

    /// The edges of a turned layer are anti-aliased: pixels they cross
    /// are part covered. A quad not on its layer's edges has none.
    #[test]
    fn a_turned_layers_edges_are_anti_aliased() {
        let _gpu = gpu();
        let size = Size::new(24, 24);
        let square = RectF::new(0.0, 0.0, 12.0, 12.0);
        let about_the_middle = Transform::translate(12.0, 12.0)
            .then(&Transform::rotate(30.0))
            .then(&Transform::translate(-6.0, -6.0));
        let grays = |layer_rect| {
            let mut display = display(size);
            display.submit_compositor_frame(
                SINK,
                LocalSurfaceId::default(),
                frame_of(
                    size,
                    vec![(
                        turned(about_the_middle, layer_rect),
                        solid(Color::rgb(0, 0, 0), square),
                    )],
                ),
            );
            let copy = draw(&mut display);
            assert_eq!(px(&copy, 12, 12), [0, 0, 0, 255], "inside");
            assert_eq!(px(&copy, 0, 0), [255, 255, 255, 255], "outside");
            (0..24)
                .flat_map(|y| (0..24).map(move |x| (x, y)))
                .filter(|&(x, y)| (8..=247).contains(&px(&copy, x, y)[0]))
                .count()
        };
        assert!(grays(Some(square)) > 40, "the edges are smooth");
        assert_eq!(grays(None), 0, "and without its layer's, hard");
    }

    /// A layer moved by half a pixel covers the pixels its edges cross
    /// by half: its edges are where they are, not moved in or out.
    #[test]
    fn a_layer_moved_by_part_of_a_pixel_covers_the_pixels_it_crosses_in_part() {
        let _gpu = gpu();
        let size = Size::new(4, 1);
        let rect = RectF::new(0.0, 0.0, 2.0, 1.0);
        let mut display = display(size);
        display.submit_compositor_frame(
            SINK,
            LocalSurfaceId::default(),
            frame_of(
                size,
                vec![(
                    turned(Transform::translate(0.5, 0.0), Some(rect)),
                    solid(Color::rgb(0, 0, 0), rect),
                )],
            ),
        );
        let copy = draw(&mut display);
        assert_within_1(px(&copy, 0, 0), [128, 128, 128, 255]);
        assert_eq!(px(&copy, 1, 0), [0, 0, 0, 255]);
        assert_within_1(px(&copy, 2, 0), [128, 128, 128, 255]);
        assert_eq!(px(&copy, 3, 0), [255, 255, 255, 255]);
    }

    /// Two tiles of a turned layer meet without a seam: the edge between
    /// them isn't anti-aliased, so each pixel on it is one tile's.
    #[test]
    fn a_turned_layers_tiles_meet_without_a_seam() {
        let _gpu = gpu();
        let size = Size::new(24, 24);
        let layer = RectF::new(0.0, 0.0, 16.0, 16.0);
        let transform = Transform::translate(12.0, 12.0)
            .then(&Transform::rotate(20.0))
            .then(&Transform::translate(-8.0, -8.0));
        let tile = |x: f32| solid(Color::rgb(0, 0, 0), RectF::new(x, 0.0, 8.0, 16.0));
        let mut display = display(size);
        display.submit_compositor_frame(
            SINK,
            LocalSurfaceId::default(),
            frame_of(
                size,
                vec![
                    (turned(transform, Some(layer)), tile(0.0)),
                    (turned(transform, Some(layer)), tile(8.0)),
                ],
            ),
        );
        let copy = draw(&mut display);
        // The pixels the edge between them goes through, away from the
        // layer's own edges.
        for y in 3..=13 {
            let on = transform.map_point_2d(PointF::new(8.0, y as f32)).unwrap();
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "in the output"
            )]
            let (x, y) = (on.x as u32, on.y as u32);
            assert_eq!(px(&copy, x, y), [0, 0, 0, 255], "({x}, {y})");
        }
    }

    /// A quad whose matrix flattens it, or isn't a number, isn't drawn;
    /// the next is.
    #[test]
    fn a_quad_whose_matrix_cant_be_inverted_isnt_drawn() {
        let _gpu = gpu();
        let size = Size::new(4, 4);
        let all = RectF::new(0.0, 0.0, 4.0, 4.0);
        let mut display = display(size);
        display.submit_compositor_frame(
            SINK,
            LocalSurfaceId::default(),
            frame_of(
                size,
                vec![
                    (
                        turned(Transform::scale(0.0, 1.0), None),
                        solid(Color::rgb(255, 0, 0), all),
                    ),
                    (
                        turned(Transform::scale(f64::NAN, 1.0), None),
                        solid(Color::rgb(255, 0, 0), all),
                    ),
                    (
                        turned(Transform::translate(2.0, 0.0), None),
                        solid(Color::rgb(0, 0, 255), RectF::new(0.0, 0.0, 2.0, 4.0)),
                    ),
                ],
            ),
        );
        let copy = draw(&mut display);
        assert_eq!(px(&copy, 0, 0), [255, 255, 255, 255]);
        assert_eq!(px(&copy, 3, 0), [0, 0, 255, 255]);
    }

    #[test]
    fn a_rounded_clip_leaves_its_corners_out() {
        let _gpu = gpu();
        let size = Size::new(40, 40);
        let area = RectF::new(0.0, 0.0, 40.0, 40.0);
        let sqs = SharedQuadState {
            clip_rect: Some(area),
            rounded_clip: Some(RRectF::new(area, [SizeF::new(20.0, 20.0); 4])),
            ..SharedQuadState::default()
        };
        let mut display = display(size);
        display.submit_compositor_frame(
            SINK,
            LocalSurfaceId::default(),
            frame(size, sqs, vec![solid(Color::rgb(0, 128, 0), area)]),
        );
        let copy = draw(&mut display);
        // A circle: past its curve the background, inside it the quad.
        assert_eq!(px(&copy, 1, 1), [255, 255, 255, 255]);
        assert_eq!(px(&copy, 38, 38), [255, 255, 255, 255]);
        assert_eq!(px(&copy, 20, 20), [0, 128, 0, 255]);
        assert_eq!(px(&copy, 20, 1), [0, 128, 0, 255]);
    }

    /// One between pixels covers a part of those at its edges, on all sides.
    #[test]
    fn a_rounded_clip_between_pixels_covers_a_part_of_them() {
        let _gpu = gpu();
        let size = Size::new(20, 20);
        let clip = RectF::new(2.75, 3.75, 13.5, 12.5);
        let sqs = SharedQuadState {
            clip_rect: Some(clip),
            rounded_clip: Some(RRectF::uniform(clip, 2.0)),
            ..SharedQuadState::default()
        };
        let mut display = display(size);
        display.submit_compositor_frame(
            SINK,
            LocalSurfaceId::default(),
            frame(
                size,
                sqs,
                vec![solid(Color::BLACK, RectF::new(0.0, 0.0, 20.0, 20.0))],
            ),
        );
        let copy = draw(&mut display);
        let [white, quarter, black] = [255, 191, 0].map(|v| [v, v, v, 255]);
        let row = [1, 2, 3, 15, 16, 17].map(|x| px(&copy, x, 10));
        let column = [2, 3, 4, 15, 16, 17].map(|y| px(&copy, 10, y));
        for line in [row, column] {
            let wanted = [white, quarter, black, black, quarter, white];
            for (is, wanted) in line.into_iter().zip(wanted) {
                assert_within_1(is, wanted);
            }
        }
    }

    #[test]
    fn a_scissor_has_every_pixel_its_clip_has_any_of() {
        let of = |x, y, width, height| {
            WgpuRenderer::scissor(Size::new(100, 50), Some(RectF::new(x, y, width, height)))
        };
        assert_eq!(WgpuRenderer::scissor(Size::new(100, 50), None), None);
        assert_eq!(of(10.0, 20.0, 30.0, 10.0), Some((10, 20, 30, 10)));
        // To 40.4 and to 30.8: both parts of a pixel more, on each side.
        assert_eq!(of(10.6, 20.9, 29.8, 9.9), Some((10, 20, 31, 11)));
        // Off by what an `f32` is, either way.
        assert_eq!(of(9.9995, 20.0005, 30.001, 9.999), Some((10, 20, 30, 10)));
        // No more than the target's, and none of what isn't on it.
        assert_eq!(of(-5.5, -5.5, 200.0, 200.0), Some((0, 0, 100, 50)));
        assert_eq!(of(99.5, 49.5, 9.0, 9.0), Some((99, 49, 1, 1)));
        assert_eq!(of(120.5, 10.0, 9.0, 9.0), Some((0, 0, 0, 0)));
        assert_eq!(of(10.5, 10.5, 0.0, 9.0), Some((0, 0, 0, 0)));
    }

    #[test]
    fn a_clip_and_an_opacity_apply_to_their_quads() {
        let _gpu = gpu();
        let size = Size::new(4, 4);
        let sqs = SharedQuadState {
            clip_rect: Some(RectF::new(0.0, 0.0, 2.0, 4.0)),
            opacity: 0.5,
            ..SharedQuadState::default()
        };
        let mut display = display(size);
        display.submit_compositor_frame(
            SINK,
            LocalSurfaceId::default(),
            frame(
                size,
                sqs,
                vec![solid(Color::rgb(0, 0, 0), RectF::new(0.0, 0.0, 4.0, 4.0))],
            ),
        );
        let copy = draw(&mut display);
        assert_within_1(px(&copy, 0, 0), [128, 128, 128, 255]);
        assert_eq!(px(&copy, 3, 0), [255, 255, 255, 255]);
    }

    #[test]
    fn draws_an_embedded_surface() {
        let _gpu = gpu();
        let size = Size::new(4, 4);
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let mut display = display(size);
        let root = frame(
            size,
            SharedQuadState::default(),
            vec![
                solid(Color::rgba(255, 0, 0, 255), RectF::new(0.0, 0.0, 4.0, 1.0)),
                DrawQuad {
                    rect: RectF::new(0.0, 1.0, 4.0, 3.0),
                    shared_quad_state: 0,
                    material: Material::Surface {
                        surface_range: protocol::viz::SurfaceRange::single(SurfaceId {
                            frame_sink_id: tab,
                            local_surface_id: LocalSurfaceId::default(),
                        }),
                        default_background_color: Color::WHITE,
                    },
                },
            ],
        );
        display.add_frame_sink(tab, protocol::viz::ChildProcessId(1));
        display.register_frame_sink_hierarchy(SINK, tab);
        display.submit_compositor_frame(SINK, LocalSurfaceId::default(), root);
        display.submit_compositor_frame(
            tab,
            LocalSurfaceId::default(),
            frame(
                size,
                SharedQuadState::default(),
                vec![solid(
                    Color::rgba(0, 0, 255, 255),
                    RectF::new(0.0, 0.0, 4.0, 4.0),
                )],
            ),
        );
        let copy = draw(&mut display);
        assert_eq!(px(&copy, 0, 0), [255, 0, 0, 255]);
        assert_eq!(px(&copy, 0, 1), [0, 0, 255, 255]);
        assert_eq!(px(&copy, 3, 3), [0, 0, 255, 255]);
    }

    /// A tab's rounded corners cut a layer at them with rounded corners of
    /// its own (a rounded scroller filling the tab): a quad takes one
    /// rounded clip, so the tab is a pass of its own, drawn with its
    /// corners. Once the layer's own corners were kept and the tab's left
    /// out, and the page drew past the tab's corners.
    #[test]
    fn a_tabs_rounded_corners_cut_a_rounded_layer_at_them() {
        let _gpu = gpu();
        let size = Size::new(8, 8);
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let area = RectF::new(0.0, 0.0, 8.0, 8.0);
        let rounded = |radius| SharedQuadState {
            rounded_clip: Some(RRectF::uniform(area, radius)),
            ..SharedQuadState::default()
        };
        let mut display = display(size);
        let root = frame(
            size,
            rounded(4.0),
            vec![DrawQuad {
                rect: area,
                shared_quad_state: 0,
                material: Material::Surface {
                    surface_range: protocol::viz::SurfaceRange::single(SurfaceId {
                        frame_sink_id: tab,
                        local_surface_id: LocalSurfaceId::default(),
                    }),
                    default_background_color: Color::WHITE,
                },
            }],
        );
        display.add_frame_sink(tab, protocol::viz::ChildProcessId(1));
        display.register_frame_sink_hierarchy(SINK, tab);
        display.submit_compositor_frame(SINK, LocalSurfaceId::default(), root);
        display.submit_compositor_frame(
            tab,
            LocalSurfaceId::default(),
            frame(size, rounded(1.0), vec![solid(RED, area)]),
        );
        let copy = draw(&mut display);
        assert_eq!(px(&copy, 0, 0), [255, 255, 255, 255]);
        assert_eq!(px(&copy, 7, 7), [255, 255, 255, 255]);
        assert_eq!(px(&copy, 4, 4), [255, 0, 0, 255]);
        // On the tab's edge, between its corners (the rounded clip's
        // coverage there is 1 off on some adapters).
        assert_within_1(px(&copy, 4, 0), [255, 0, 0, 255]);
    }

    #[test]
    fn a_resized_output_is_read_back_at_its_new_size() {
        let _gpu = gpu();
        let mut display = display(Size::new(4, 4));
        display.submit_compositor_frame(
            SINK,
            LocalSurfaceId::default(),
            frame(Size::new(6, 2), SharedQuadState::default(), vec![]),
        );
        display.resize(Size::new(6, 2), 1.0);
        let copy = draw(&mut display);
        assert_eq!(copy.size, Size::new(6, 2));
        assert_eq!(copy.pixels.len(), 6 * 2 * 4);
        assert_eq!(px(&copy, 5, 1), [255, 255, 255, 255]);
    }

    /// The adapter is the one `MACHOPO_GPU_ADAPTER` asks for (the CPU one with
    /// `cpu`, else a GPU wherever the machine has one), on the platform's
    /// backend.
    #[test]
    fn the_adapter_is_the_one_asked_for() {
        use crate::gpu_context::AdapterPreference;
        let _gpu = gpu();
        let renderer = WgpuRenderer::offscreen(Size::new(1, 1), GpuSharedImages::new()).unwrap();
        let info = renderer.adapter_info();
        // On the platform's own backend.
        #[cfg(windows)]
        assert_eq!(info.backend, wgpu::Backend::Dx12);
        #[cfg(target_os = "macos")]
        assert_eq!(info.backend, wgpu::Backend::Metal);
        #[cfg(not(any(windows, target_os = "macos")))]
        assert!(
            matches!(info.backend, wgpu::Backend::Vulkan | wgpu::Backend::Gl),
            "{:?}",
            info.backend
        );
        let used = info.device_type;
        match AdapterPreference::from_env() {
            AdapterPreference::Cpu => {
                assert_eq!(used, wgpu::DeviceType::Cpu);
                assert!(!renderer.found_no_gpu(), "it was told to");
            }
            AdapterPreference::Gpu => {
                let instance = crate::gpu_context::instance_with(
                    wgpu::InstanceDescriptor::new_without_display_handle,
                );
                let has_gpu =
                    pollster::block_on(instance.enumerate_adapters(crate::gpu_context::BACKENDS))
                        .iter()
                        .any(|a| a.get_info().device_type != wgpu::DeviceType::Cpu);
                assert_eq!(used != wgpu::DeviceType::Cpu, has_gpu, "{used:?}");
                assert_eq!(renderer.found_no_gpu(), !has_gpu, "{used:?}");
            }
        }
    }

    #[test]
    fn renderers_share_the_process_device() {
        let _gpu = gpu();
        let a = WgpuRenderer::offscreen(Size::new(1, 1), GpuSharedImages::new()).unwrap();
        let b = WgpuRenderer::offscreen(Size::new(2, 2), GpuSharedImages::new()).unwrap();
        assert!(Arc::ptr_eq(&a.context, &b.context));
    }

    /// Shut down as Viz ends, a renderer is done with the process's device:
    /// its clients put nothing more on it, the next renderer makes another,
    /// and the device goes with the last renderer that holds it.
    #[test]
    fn a_renderer_shut_down_lets_the_process_device_go() {
        let _gpu = gpu();
        let images = GpuSharedImages::new();
        let mut a = WgpuRenderer::offscreen(Size::new(1, 1), images.clone()).unwrap();
        let b = WgpuRenderer::offscreen(Size::new(1, 1), GpuSharedImages::new()).unwrap();
        let device = Arc::downgrade(&a.context);
        a.shutdown();
        assert!(
            images.create_shared_image(Size::new(1, 1), &[0; 4]).err()
                == Some(SharedImageFailure::NoGpu)
        );
        let c = WgpuRenderer::offscreen(Size::new(1, 1), GpuSharedImages::new()).unwrap();
        assert!(!Arc::ptr_eq(&b.context, &c.context), "a new device");
        drop(a);
        assert!(device.upgrade().is_some(), "the other renderer's still");
        drop(b);
        assert!(device.upgrade().is_none(), "gone with the last renderer");
    }

    /// A lost device is made again once, by the first renderer to draw;
    /// every renderer moves to it, and says so once, for Viz to tell its
    /// clients.
    #[test]
    fn a_lost_device_is_made_again_for_every_renderer() {
        let _gpu = gpu();
        let size = Size::new(2, 2);
        let images = [GpuSharedImages::new(), GpuSharedImages::new()];
        let mut displays = images.clone().map(|images| {
            let mut display = Display::new(WgpuRenderer::offscreen(size, images).unwrap(), SINK);
            display.add_frame_sink(SINK, protocol::viz::ChildProcessId::BROWSER);
            display
        });
        let before = displays[0].renderer().context.generation;
        displays[0].lose_context();
        for display in &mut displays {
            display.submit_compositor_frame(
                SINK,
                LocalSurfaceId::default(),
                frame(
                    size,
                    SharedQuadState::default(),
                    vec![solid(Color::rgb(0, 0, 255), RectF::new(0.0, 0.0, 2.0, 2.0))],
                ),
            );
            assert_eq!(px(&draw(display), 1, 1), [0, 0, 255, 255]);
        }
        let [a, b] = &displays;
        assert_eq!(a.renderer().context.generation, before + 1);
        assert!(Arc::ptr_eq(&a.renderer().context, &b.renderer().context));
        assert!(!a.renderer().context.is_lost());
        for display in &mut displays {
            assert!(display.took_new_device());
            assert!(!display.took_new_device(), "once");
        }
        // Shared images go on the new device.
        assert!(
            images[0]
                .create_shared_image(Size::new(1, 1), &[0; 4])
                .is_ok()
        );
    }
    /// A renderer told to make no device again fails once its device is
    /// lost, and stays on the lost one.
    #[test]
    fn a_lost_device_isnt_made_again_where_none_is_to_be() {
        let _gpu = gpu();
        let size = Size::new(2, 2);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        renderer.make_no_device_again();
        let mut display = Display::new(renderer, SINK);
        display.add_frame_sink(SINK, protocol::viz::ChildProcessId::BROWSER);
        let before = display.renderer().context.generation;
        display.lose_context();
        display.submit_compositor_frame(
            SINK,
            LocalSurfaceId::default(),
            frame(
                size,
                SharedQuadState::default(),
                vec![solid(Color::rgb(0, 0, 255), RectF::new(0.0, 0.0, 2.0, 2.0))],
            ),
        );
        display.request_copy_of_output(CopyOutputRequestId(1));
        display.draw_and_swap();
        let failure = display.take_failure().expect("it can't draw");
        assert!(failure.contains("none is made again"), "{failure}");
        assert_eq!(display.renderer().context.generation, before);
        assert!(display.renderer().context.is_lost());
        assert!(!display.took_new_device());
        // The next renderer here makes a device of its own.
        GpuContext::release_shared(&display.renderer().context);
    }

    /// What draws a texture bilinearly is made the first time it is drawn
    /// so, and kept: a tile, never drawn so, has none.
    #[test]
    fn a_texture_has_what_draws_it_bilinearly_once_it_is_drawn_so() {
        let _gpu = gpu();
        let images = GpuSharedImages::new();
        let renderer = WgpuRenderer::offscreen(Size::new(1, 1), images.clone()).unwrap();
        let image = images
            .create_shared_image(Size::new(1, 1), &[0; 4])
            .unwrap();
        images.flush();
        let uploaded = &image.downcast_ref::<SharedImageBacking>().unwrap().uploaded;
        assert!(uploaded.linear_bind_group.get().is_none());
        let first: *const wgpu::BindGroup = renderer.context.linear(uploaded);
        assert!(uploaded.linear_bind_group.get().is_some());
        // The renderer's own copy of the resource shares it.
        let copy = uploaded.clone();
        assert!(std::ptr::eq(first, renderer.context.linear(&copy)));
    }

    /// A shared image let go by everything that held it leaves its
    /// texture for the next shared image of its size, which is drawn with
    /// its own pixels.
    #[test]
    fn a_shared_image_let_go_gives_its_texture_to_the_next_of_its_size() {
        let _gpu = gpu();
        // A size no other test's shared images have: the device, and so
        // its pool, is the process's.
        let size = Size::new(3, 5);
        let images = GpuSharedImages::new();
        let renderer = WgpuRenderer::offscreen(size, images.clone()).unwrap();
        let pool = renderer.context.pool.clone();
        let pooled = || pool.sizes().iter().filter(|&&s| s == size).count();
        let mut display = Display::new(renderer, SINK);
        display.add_frame_sink(SINK, protocol::viz::ChildProcessId::BROWSER);
        let filled = |color: [u8; 4]| {
            let pixels: Vec<u8> = std::iter::repeat_n(color, 15).flatten().collect();
            let image = images.create_shared_image(size, &pixels).unwrap();
            images.flush();
            image
        };
        let before = pooled();
        let red = filled([255, 0, 0, 255]);
        assert_eq!(pooled(), before);
        drop(red);
        assert_eq!(pooled(), before + 1);
        // One of another size takes none of this size.
        drop(images.create_shared_image(Size::new(5, 3), &[0; 60]));
        assert_eq!(pooled(), before + 1);

        // The next of this size takes it, and is what it was made of.
        let blue: Vec<u8> = std::iter::repeat_n([0, 0, 255, 255], 15)
            .flatten()
            .collect();
        display.create_shared_image(SINK, Mailbox(9), size, &blue);
        display.flush_shared_images();
        assert_eq!(pooled(), before);
        let mut f = frame(
            size,
            SharedQuadState::default(),
            vec![DrawQuad {
                rect: RectF::new(0.0, 0.0, 3.0, 5.0),
                shared_quad_state: 0,
                material: Material::Texture {
                    resource_id: ResourceId(7),
                    tex_coord_rect: RectF::new(0.0, 0.0, 3.0, 5.0),
                    nearest_neighbor: true,
                },
            }],
        );
        f.resource_list.push(TransferableResource {
            id: ResourceId(7),
            size,
            format: ResourceFormat::Rgba8Premul,
            shared_image: SharedImage::from_mailbox(Mailbox(9)),
        });
        display.submit_compositor_frame(SINK, LocalSurfaceId::default(), f);
        let copy = draw(&mut display);
        for (x, y) in [(0, 0), (2, 4), (1, 2)] {
            assert_eq!(px(&copy, x, y), [0, 0, 255, 255], "{x},{y}");
        }
        // The frame still holds it: not let go while anything does.
        display.destroy_shared_image(SINK, Mailbox(9));
        assert_eq!(pooled(), before);
        drop(display);
        assert_eq!(pooled(), before + 1);
    }

    /// A frame has the GPU looked at till it has drawn it, with nothing else
    /// drawn: what only that frame had is given back then.
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    #[test]
    fn the_gpu_is_looked_at_till_it_has_drawn_a_frame() {
        #[cfg(target_os = "linux")]
        use viz_platform::linux::test_decoder::HeldQueue;
        #[cfg(target_os = "macos")]
        use viz_platform::macos::test_decoder::HeldQueue;
        #[cfg(windows)]
        use viz_platform::windows::test_decoder::HeldQueue;
        let _gpu = gpu();
        let size = Size::new(8, 8);
        let mut display = display(size);
        let page = frame(size, SharedQuadState::default(), vec![]);
        display.submit_compositor_frame(SINK, LocalSurfaceId::default(), page);
        // What is uploaded once is, by the first.
        assert!(display.draw_and_swap());
        let gpu = display.renderer().context.clone();
        gpu.finish();
        assert!(!display.renderer().still_reads(), "the first is drawn");
        let held = HeldQueue::new(&gpu.queue).unwrap();
        assert!(display.draw_and_swap());
        assert!(display.renderer().still_reads());
        drop(held);
        let started = Instant::now();
        while display.renderer().still_reads() {
            assert!(started.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Pixels that came in memory shared with whoever drew them are what
    /// is drawn, whatever their rows' length is to the 256 bytes the GPU
    /// copies rows at: a tile's (256 pixels wide, nothing between its
    /// rows), a few pixels', and rows longer than 256 bytes that aren't a
    /// multiple of it. On a texture made for them and on one of the
    /// pool's, as the frame that draws them is submitted and after a
    /// flush. (Sizes no other test's shared images have: the pool is the
    /// process's.)
    #[test]
    fn pixels_in_shared_memory_are_what_is_drawn() {
        let _gpu = gpu();
        // Each pixel says where it is, so one in the wrong place shows.
        let pixels_of = |size: Size, salt: u8| -> Vec<u8> {
            (0..size.height)
                .flat_map(|y| (0..size.width).map(move |x| (x, y)))
                .flat_map(|(x, y)| [x as u8, y as u8, salt, 255])
                .collect()
        };
        for (n, size) in [
            Size::new(256, 3),
            Size::new(7, 3),
            Size::new(70, 2),
            Size::new(1, 6),
        ]
        .into_iter()
        .enumerate()
        {
            let images = GpuSharedImages::new();
            let renderer = WgpuRenderer::offscreen(size, images.clone()).unwrap();
            let pool = renderer.context.pool.clone();
            let pooled = || pool.sizes().iter().filter(|&&s| s == size).count();
            let context = renderer.context.clone();
            let mut display = Display::new(renderer, SINK);
            display.add_frame_sink(SINK, protocol::viz::ChildProcessId::BROWSER);
            // A texture of the size let go: the first image is written
            // over it, and the second (the first's is still drawn) on one
            // made for it.
            let own = vec![9; pixels_of(size, 0).len()];
            drop(images.create_shared_image(size, &own));
            let before = pooled();
            assert!(before > 0);
            for (round, flush) in [(0u8, true), (1, false)] {
                let salt = 40 + round;
                let mailbox = Mailbox(u64::from(round) + 1);
                let pixels = pixels_of(size, salt);
                let shared = ipc::local::shared_buffer(&pixels).unwrap();
                assert!(shared.as_bytes().is_none());
                display.create_shared_image(SINK, mailbox, size, &shared);
                drop(shared);
                assert_eq!(pooled(), before - 1, "round {round}");
                if flush {
                    display.flush_shared_images();
                    // Sent to the GPU now: nothing waits for a frame to
                    // be drawn, holding what it was copied into.
                    assert!(context.take_staged().is_none());
                }
                let (w, h) = (size.width as f32, size.height as f32);
                let mut f = frame(
                    size,
                    SharedQuadState::default(),
                    vec![DrawQuad {
                        rect: RectF::new(0.0, 0.0, w, h),
                        shared_quad_state: 0,
                        material: Material::Texture {
                            resource_id: ResourceId(7 + u64::from(round)),
                            tex_coord_rect: RectF::new(0.0, 0.0, w, h),
                            nearest_neighbor: true,
                        },
                    }],
                );
                f.resource_list.push(TransferableResource {
                    id: ResourceId(7 + u64::from(round)),
                    size,
                    format: ResourceFormat::Rgba8Premul,
                    shared_image: SharedImage::from_mailbox(mailbox),
                });
                display.submit_compositor_frame(SINK, LocalSurfaceId::default(), f);
                let copy = draw(&mut display);
                for y in 0..size.height {
                    for x in 0..size.width {
                        assert_eq!(
                            px(&copy, x, y),
                            [x as u8, y as u8, salt, 255],
                            "size {n}, round {round}: {x},{y}"
                        );
                    }
                }
                display.destroy_shared_image(SINK, mailbox);
            }
        }
        // On a device that was lost nothing is copied and nothing goes
        // wrong, with pixels staged before it was lost or after; the next
        // device draws what is made on it.
        let size = Size::new(9, 2);
        let images = GpuSharedImages::new();
        let renderer = WgpuRenderer::offscreen(size, images.clone()).unwrap();
        let mut display = Display::new(renderer, SINK);
        display.add_frame_sink(SINK, protocol::viz::ChildProcessId::BROWSER);
        let pixels = pixels_of(size, 50);
        let shared = ipc::local::shared_buffer(&pixels).unwrap();
        display.create_shared_image(SINK, Mailbox(1), size, &shared);
        display.lose_context();
        display.create_shared_image(SINK, Mailbox(2), size, &shared);
        display.flush_shared_images();
        let blue = solid(Color::rgb(0, 0, 255), RectF::new(0.0, 0.0, 9.0, 2.0));
        let f = frame(size, SharedQuadState::default(), vec![blue]);
        display.submit_compositor_frame(SINK, LocalSurfaceId::default(), f);
        assert_eq!(px(&draw(&mut display), 1, 1), [0, 0, 255, 255]);
        display.create_shared_image(SINK, Mailbox(3), size, &shared);
        display.flush_shared_images();

        // Pixels that aren't all there make no image, as any that don't
        // fit their size.
        let images = GpuSharedImages::new();
        let _renderer = WgpuRenderer::offscreen(Size::new(2, 2), images.clone()).unwrap();
        let short = ipc::local::shared_buffer(&[0; 15]).unwrap();
        assert!(
            images.create_shared_image(Size::new(2, 2), &short).err()
                == Some(SharedImageFailure::NoGpu)
        );
        let whole = ipc::local::shared_buffer(&[0; 16]).unwrap();
        assert!(images.create_shared_image(Size::new(2, 2), &whole).is_ok());
    }

    /// The pool keeps the textures put last, up to so many and so many
    /// bytes, and none that alone is more than it keeps.
    #[test]
    fn the_texture_pool_keeps_the_newest_within_its_limits() {
        use crate::gpu_context::{POOL_BYTES, POOL_TEXTURES, TexturePool};
        let _gpu = gpu();
        let renderer = WgpuRenderer::offscreen(Size::new(1, 1), GpuSharedImages::new()).unwrap();
        let texture = |size: Size| {
            let pixels = vec![0; size.checked_byte_size().unwrap()];
            renderer.context.upload(size, &pixels)
        };
        // So many: the oldest go.
        let pool = TexturePool::default();
        let count = u32::try_from(POOL_TEXTURES).unwrap();
        for height in 1..=count + 2 {
            pool.put(texture(Size::new(1, height)));
        }
        let sizes = pool.sizes();
        assert_eq!(sizes.len(), POOL_TEXTURES);
        assert_eq!(sizes[0], Size::new(1, 3));
        assert_eq!(sizes.last(), Some(&Size::new(1, count + 2)));
        // Taken: the one put last of that size, and no other.
        assert!(pool.take(Size::new(1, 1), UPLOADED).is_none());
        assert!(pool.take(Size::new(1, 3), UPLOADED).is_some());
        assert!(pool.take(Size::new(1, 3), UPLOADED).is_none());
        assert_eq!(pool.sizes().len(), POOL_TEXTURES - 1);

        // So many bytes: three textures of over a third of them, the first
        // let go when the third comes; room again once one is taken.
        let pool = TexturePool::default();
        let side = 1900;
        let third = Size::new(side, side);
        assert!(third.checked_byte_size().unwrap() * 3 > POOL_BYTES);
        assert!(third.checked_byte_size().unwrap() * 2 <= POOL_BYTES);
        pool.put(texture(Size::new(1, 1)));
        pool.put(texture(third));
        pool.put(texture(third));
        assert_eq!(pool.sizes().len(), 3);
        pool.put(texture(third));
        assert_eq!(pool.sizes(), [third, third]);
        assert!(pool.take(third, UPLOADED).is_some());
        pool.put(texture(Size::new(1, 1)));
        pool.put(texture(third));
        assert_eq!(pool.sizes(), [third, Size::new(1, 1), third]);

        // One larger than all it keeps isn't kept, and pushes nothing out.
        let large = Size::new(2900, 2900);
        assert!(large.checked_byte_size().unwrap() > POOL_BYTES);
        pool.put(texture(large));
        assert_eq!(pool.sizes(), [third, Size::new(1, 1), third]);
        // Of two of a size, the one put last is taken: the other, unused
        // the longest, is the next to go.
        assert!(pool.take(third, UPLOADED).is_some());
        assert_eq!(pool.sizes(), [third, Size::new(1, 1)]);
    }

    /// Canvases' textures are kept as there are pictures of them: three for each, as many
    /// bytes as they are themselves where those are more than 256 MiB, and none without them.
    #[test]
    fn the_texture_pool_keeps_so_many_for_each_picture_of_a_canvas() {
        use crate::gpu_context::TexturePool;
        let _gpu = gpu();
        let renderer = WgpuRenderer::offscreen(Size::new(1, 1), GpuSharedImages::new()).unwrap();
        // Of memory it has as it is drawn on, if at all: nothing is.
        for (size, pictures, kept) in [
            (Size::new(20, 10), 1, 3),
            (Size::new(20, 10), 2, 6),
            (Size::new(4096, 4096), 1, 3),
            (Size::new(4096, 4096), 2, 4),
            (Size::new(4096, 4096), 5, 5),
        ] {
            let pool = TexturePool::default();
            let one = renderer.context.canvas(size);
            let puts = || {
                pool.add_canvas(&one);
                pool.put_canvas(one.clone());
            };
            puts();
            assert_eq!(pool.canvas_sizes(), []);
            for _ in 0..pictures {
                pool.add_canvas(&one);
            }
            for _ in 0..kept + 1 {
                puts();
            }
            assert_eq!(
                pool.canvas_sizes(),
                vec![size; kept],
                "{pictures} of {size:?}"
            );
            for _ in 0..pictures {
                pool.put_canvas(one.clone());
            }
            assert_eq!(pool.canvas_sizes(), []);
        }
    }

    /// Those that no canvas needs for five seconds go, the others stay: how long till the
    /// next is told. One that is used in between is free anew.
    #[test]
    fn a_canvass_texture_that_isnt_used_goes() {
        use crate::gpu_context::TexturePool;
        let _gpu = gpu();
        let renderer = WgpuRenderer::offscreen(Size::new(1, 1), GpuSharedImages::new()).unwrap();
        let pool = TexturePool::default();
        let [large, small] = [Size::new(20, 10), Size::new(10, 10)];
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        assert_eq!(pool.let_go_of_unused(start), None);
        // Of a canvas that stays.
        pool.add_canvas(&renderer.context.canvas(Size::new(99, 99)));
        for (size, seconds) in [(large, 0), (small, 1), (small, 3)] {
            let texture = renderer.context.canvas(size);
            pool.add_canvas(&texture);
            pool.put_canvas_at(texture, after(seconds));
        }
        let left = |seconds| {
            pool.let_go_of_unused(after(seconds))
                .map(|left| left.as_secs())
        };
        assert_eq!(left(3), Some(2));
        assert_eq!(pool.canvas_sizes(), [large, small, small]);
        assert_eq!(left(5), Some(1));
        assert_eq!(pool.canvas_sizes(), [small, small]);
        assert_eq!(left(7), Some(1));
        assert_eq!(pool.canvas_sizes(), [small]);
        assert_eq!(left(20), None);
        assert_eq!(pool.canvas_sizes(), []);
        // Of one that is let go of later than it is asked.
        let texture = renderer.context.canvas(small);
        pool.add_canvas(&texture);
        pool.put_canvas_at(texture, after(30));
        assert_eq!(left(20), Some(5));
        // The renderer's are its device's.
        assert_eq!(renderer.let_go_of_unused(), None);
        let (pool, kept) = (&renderer.context.pool, renderer.context.canvas(large));
        pool.add_canvas(&kept);
        pool.add_canvas(&kept);
        pool.put_canvas(kept);
        assert!(renderer.let_go_of_unused().is_some());
    }

    /// A shared image is made only of pixels that fit its size, no bigger
    /// than a texture Viz takes: as the GPU process checks a client's.
    #[test]
    fn a_shared_image_of_pixels_that_dont_fit_isnt_made() {
        let _gpu = gpu();
        let images = GpuSharedImages::new();
        let _renderer = WgpuRenderer::offscreen(Size::new(1, 1), images.clone()).unwrap();
        let wide = Size::new(MAX_TEXTURE_SIZE + 1, 1);
        assert!(
            images.create_shared_image(Size::new(2, 2), &[0; 15]).err()
                == Some(SharedImageFailure::NoGpu)
        );
        assert!(
            images.create_shared_image(Size::new(2, 2), &[0; 17]).err()
                == Some(SharedImageFailure::NoGpu)
        );
        assert!(
            images
                .create_shared_image(wide, &vec![0; (MAX_TEXTURE_SIZE as usize + 1) * 4])
                .err()
                == Some(SharedImageFailure::NoGpu)
        );
        assert!(
            images
                .create_shared_image(Size::new(2, 2), &[0; 16])
                .is_ok()
        );
        let widest = Size::new(MAX_TEXTURE_SIZE, 1);
        assert!(
            images
                .create_shared_image(widest, &vec![0; MAX_TEXTURE_SIZE as usize * 4])
                .is_ok()
        );
    }

    /// A frame aggregated from several clients' may have more vertices
    /// than a buffer takes: it is drawn from several, in order. Here the
    /// root's quads fill one buffer but for one, and the tab it embeds
    /// draws two over them, the front one from a second buffer.
    #[test]
    fn a_frame_of_more_vertices_than_a_buffer_takes_is_drawn_from_several() {
        let _gpu = gpu();
        let size = Size::new(4, 4);
        let tab = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let full = RectF::new(0.0, 0.0, 4.0, 4.0);
        let mut quads = vec![DrawQuad {
            rect: full,
            shared_quad_state: 0,
            material: Material::Surface {
                surface_range: protocol::viz::SurfaceRange::single(SurfaceId {
                    frame_sink_id: tab,
                    local_surface_id: LocalSurfaceId::default(),
                }),
                default_background_color: Color::WHITE,
            },
        }];
        quads.extend(std::iter::repeat_n(
            solid(Color::rgb(0, 255, 0), full),
            protocol::viz::MAX_QUADS - 1,
        ));
        let mut display = display(size);
        display.add_frame_sink(tab, protocol::viz::ChildProcessId(1));
        display.register_frame_sink_hierarchy(SINK, tab);
        display.submit_compositor_frame(
            tab,
            LocalSurfaceId::default(),
            frame(
                size,
                SharedQuadState::default(),
                vec![
                    solid(Color::rgb(0, 0, 255), RectF::new(0.0, 0.0, 1.0, 1.0)),
                    solid(Color::rgb(255, 0, 0), full),
                ],
            ),
        );
        display.submit_compositor_frame(
            SINK,
            LocalSurfaceId::default(),
            frame(size, SharedQuadState::default(), quads),
        );
        let copy = draw(&mut display);
        assert_eq!(px(&copy, 0, 0), [0, 0, 255, 255], "the second buffer's");
        assert_eq!(
            px(&copy, 2, 2),
            [255, 0, 0, 255],
            "the first's, over the root's"
        );
    }

    /// What wgpu reports is handled by its kind: a validation error is
    /// only told of (and panics in a debug build, unless a test of it
    /// tolerates it); out of memory lets the pool's textures go; an
    /// internal error takes the device as lost.
    #[test]
    fn wgpus_errors_are_handled_by_their_kind() {
        use crate::gpu_context::{GpuError, report};
        let _gpu = gpu();
        let context = GpuContext::shared(None, &DeviceNeeds::default()).expect("a device");
        let source = || -> wgpu::ErrorSource { Box::new(std::io::Error::other("a test's")) };
        let pool = Arc::new(crate::gpu_context::TexturePool::default());
        pool.put(context.upload(Size::new(2, 2), &[0; 16]));
        assert_eq!(pool.sizes(), [Size::new(2, 2)]);
        let lost = std::sync::atomic::AtomicBool::new(false);
        let weak = Arc::downgrade(&pool);

        let tolerating = Tolerating::new();
        let validation = wgpu::Error::Validation {
            source: source(),
            description: "a test's".into(),
        };
        assert_eq!(
            report(&validation, "a test", &lost, &weak),
            GpuError::Validation
        );
        drop(tolerating);
        assert_eq!(pool.sizes().len(), 1);
        assert!(!lost.load(std::sync::atomic::Ordering::Acquire));

        let memory = wgpu::Error::OutOfMemory { source: source() };
        assert_eq!(
            report(&memory, "a test", &lost, &weak),
            GpuError::OutOfMemory
        );
        assert_eq!(pool.sizes(), Vec::<Size>::new());
        assert!(!lost.load(std::sync::atomic::Ordering::Acquire));

        let internal = wgpu::Error::Internal {
            source: source(),
            description: "a test's".into(),
        };
        assert_eq!(
            report(&internal, "a test", &lost, &weak),
            GpuError::Internal
        );
        assert!(lost.load(std::sync::atomic::Ordering::Acquire));
        // Worst last: a scope's caller is told the worst.
        assert!(GpuError::Validation < GpuError::OutOfMemory);
        assert!(GpuError::OutOfMemory < GpuError::Internal);
        // A shared image's client is told of the memory alone.
        assert_eq!(
            super::failure_of(GpuError::OutOfMemory),
            SharedImageFailure::OutOfMemory
        );
        assert_eq!(
            super::failure_of(GpuError::Internal),
            SharedImageFailure::NoGpu
        );
        assert_eq!(
            super::failure_of(GpuError::Validation),
            SharedImageFailure::NoGpu
        );
    }

    /// A debug build panics on a validation error: a check before it is
    /// missing, and every test that gets there says so.
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "a check missing before it")]
    fn a_validation_error_panics_in_a_debug_build() {
        let _gpu = gpu();
        let context = GpuContext::shared(None, &DeviceNeeds::default()).expect("a device");
        let too_large = context.device.limits().max_buffer_size + 4;
        let _ = context.scoped("a test", || {
            context.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("too large"),
                size: too_large,
                usage: wgpu::BufferUsages::VERTEX,
                mapped_at_creation: false,
            })
        });
    }

    /// Error scopes catch what they are around, on the thread they are
    /// on, and only that: the device draws on after.
    #[test]
    fn an_error_scope_catches_what_it_is_around() {
        let _gpu = gpu();
        let context = GpuContext::shared(None, &DeviceNeeds::default()).expect("a device");
        let _tolerating = Tolerating::new();
        let too_large = context.device.limits().max_buffer_size + 4;
        let ((), error) = context.scoped("a test", || {
            let _ = context.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("too large"),
                size: too_large,
                usage: wgpu::BufferUsages::VERTEX,
                mapped_at_creation: false,
            });
        });
        assert_eq!(error, Some(crate::gpu_context::GpuError::Validation));
        let ((), error) = context.scoped("a test", || {
            let _ = context.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("fine"),
                size: 64,
                usage: wgpu::BufferUsages::VERTEX,
                mapped_at_creation: false,
            });
        });
        assert_eq!(error, None);
        assert!(!context.is_lost());
    }

    /// An error no scope is around goes to Viz's handler, as a scope's
    /// would: told of, not wgpu's panic.
    #[test]
    fn an_error_no_scope_is_around_is_handled() {
        let _gpu = gpu();
        let context = GpuContext::shared(None, &DeviceNeeds::default()).expect("a device");
        let _tolerating = Tolerating::new();
        let too_large = context.device.limits().max_buffer_size + 4;
        let _ = context.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("too large, in no scope"),
            size: too_large,
            usage: wgpu::BufferUsages::VERTEX,
            mapped_at_creation: false,
        });
        assert!(!context.is_lost());
    }

    /// A frame wgpu reports an error of (here a shared image whose texture
    /// was destroyed, which nothing of Viz's does to one a frame holds: the
    /// frame goes to the renderer around that) isn't presented, nor
    /// copied, and the frame after is drawn as usual.
    #[test]
    fn a_frame_wgpu_reports_an_error_of_isnt_copied_and_the_next_is_drawn() {
        let _gpu = gpu();
        let _tolerating = Tolerating::new();
        let size = Size::new(2, 2);
        let mut renderer =
            WgpuRenderer::offscreen(size, GpuSharedImages::new()).expect("an adapter");
        let resource = TransferableResource {
            id: ResourceId(1),
            size,
            format: ResourceFormat::Rgba8Premul,
            shared_image: SharedImage::from_mailbox(Mailbox(1)),
        };
        let destroyed = SharedImageBacking {
            generation: renderer.context.generation,
            uploaded: renderer.context.upload(size, &[255; 16][..]),
            whose: TextureOwner::Pool(Weak::new()),
        };
        destroyed.uploaded.texture.destroy();
        let destroyed: SharedImageHandle = Arc::new(destroyed);
        fn aggregated<'a>(
            size: Size,
            quads: Vec<DrawQuad>,
            resources: HashMap<ResourceId, &'a TransferableResource>,
            images: HashMap<ResourceId, &'a SharedImageHandle>,
        ) -> AggregatedFrame<'a> {
            let f = frame(size, SharedQuadState::default(), quads);
            AggregatedFrame {
                render_pass_list: f.render_pass_list,
                resources,
                images,
                videos: HashMap::new(),
                background_color: Color::WHITE,
                size_in_pixels: size,
                embedded: Default::default(),
            }
        }
        let bad = aggregated(
            size,
            vec![DrawQuad {
                rect: RectF::new(0.0, 0.0, 2.0, 2.0),
                shared_quad_state: 0,
                material: Material::Texture {
                    resource_id: ResourceId(1),
                    tex_coord_rect: RectF::new(0.0, 0.0, 2.0, 2.0),
                    nearest_neighbor: true,
                },
            }],
            HashMap::from([(ResourceId(1), &resource)]),
            HashMap::from([(ResourceId(1), &destroyed)]),
        );
        assert_eq!(
            renderer.draw_frame_and_copy(&bad).err(),
            Some(CopyFailure::Unsupported)
        );
        assert!(!renderer.context.is_lost());
        let good = aggregated(
            size,
            vec![solid(Color::rgb(0, 0, 255), RectF::new(0.0, 0.0, 2.0, 2.0))],
            HashMap::new(),
            HashMap::new(),
        );
        let copy = renderer.draw_frame_and_copy(&good).expect("drawn");
        assert_eq!(px(&copy, 1, 1), [0, 0, 255, 255]);
        renderer.shutdown();
    }

    /// A texture's pixels land in the order they come, however they came:
    /// a shared image of pixels in shared memory let go before the next
    /// submit puts its texture in the pool with its copy still waiting,
    /// and the next image of its size, of pixels in memory, gets that
    /// texture. Its pixels are what is drawn, not the first image's (a
    /// copy left waiting by the queue's own writes going first).
    #[test]
    fn pixels_land_in_the_order_they_come() {
        let _gpu = gpu();
        let size = Size::new(2, 2);
        let images = GpuSharedImages::new();
        let renderer = WgpuRenderer::offscreen(size, images.clone()).unwrap();
        let mut display = Display::new(renderer, SINK);
        display.add_frame_sink(SINK, protocol::viz::ChildProcessId::BROWSER);
        let zeros = ipc::local::shared_buffer(&[0; 16]).unwrap();
        // Staged, and let go: its texture to the pool, its copy waiting.
        drop(images.create_shared_image(size, &zeros).expect("made"));
        // That texture again.
        display.create_shared_image(SINK, Mailbox(3), size, &[0, 0, 255, 255].repeat(4));
        display.flush_shared_images();
        let mut f = frame(
            size,
            SharedQuadState::default(),
            vec![DrawQuad {
                rect: RectF::new(0.0, 0.0, 2.0, 2.0),
                shared_quad_state: 0,
                material: Material::Texture {
                    resource_id: ResourceId(7),
                    tex_coord_rect: RectF::new(0.0, 0.0, 2.0, 2.0),
                    nearest_neighbor: true,
                },
            }],
        );
        f.resource_list.push(TransferableResource {
            id: ResourceId(7),
            size,
            format: ResourceFormat::Rgba8Premul,
            shared_image: SharedImage::from_mailbox(Mailbox(3)),
        });
        display.submit_compositor_frame(SINK, LocalSurfaceId::default(), f);
        let copy = draw(&mut display);
        assert_eq!(px(&copy, 0, 0), [0, 0, 255, 255]);
        assert_eq!(px(&copy, 1, 1), [0, 0, 255, 255]);
    }

    /// A pass of `id` drawing `output_rect` of its space, its quads of
    /// `states`.
    fn render_pass(
        id: u64,
        output_rect: RectF,
        states: Vec<SharedQuadState>,
        quads: Vec<DrawQuad>,
    ) -> CompositorRenderPass {
        CompositorRenderPass {
            filters: Vec::new(),
            backdrop_filters: Vec::new(),
            backdrop_filter_bounds: None,
            backdrop_mask: None,
            id: RenderPassId(id),
            output_rect,
            damage_rect: output_rect,
            shared_quad_state_list: states,
            quad_list: quads,
        }
    }

    /// A quad of state `state` drawing `rect` of pass `id`.
    fn draws(id: u64, rect: RectF, state: usize) -> DrawQuad {
        DrawQuad {
            rect,
            shared_quad_state: state,
            material: Material::RenderPass {
                render_pass_id: RenderPassId(id),
            },
        }
    }

    fn of_passes<'a>(size: Size, passes: Vec<CompositorRenderPass>) -> AggregatedFrame<'a> {
        AggregatedFrame {
            render_pass_list: passes,
            resources: HashMap::new(),
            images: HashMap::new(),
            videos: HashMap::new(),
            background_color: Color::WHITE,
            size_in_pixels: size,
            embedded: Default::default(),
        }
    }

    /// `passes` (the root last) drawn and read back.
    fn draw_passes(
        renderer: &mut WgpuRenderer,
        size: Size,
        passes: Vec<CompositorRenderPass>,
    ) -> CopyOutputResult {
        renderer
            .draw_frame_and_copy(&of_passes(size, passes))
            .expect("drawn")
    }

    fn moved(x: f32, y: f32) -> SharedQuadState {
        SharedQuadState {
            quad_to_target_transform: Transform::translate(f64::from(x), f64::from(y)),
            ..SharedQuadState::default()
        }
    }

    const RED: Color = Color::rgb(255, 0, 0);
    const BLUE: Color = Color::rgb(0, 0, 255);

    /// A pass is drawn into a texture of its own, which a quad of a later
    /// pass draws where its matrix puts it, 1:1 at the nearest texel; what
    /// the pass didn't draw is clear.
    #[test]
    fn a_pass_is_drawn_where_the_quad_drawing_it_puts_it() {
        let _gpu = gpu();
        let size = Size::new(8, 8);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let area = RectF::new(0.0, 0.0, 4.0, 4.0);
        let copy = draw_passes(
            &mut renderer,
            size,
            vec![
                render_pass(
                    2,
                    area,
                    vec![SharedQuadState::default()],
                    vec![
                        solid(RED, RectF::new(0.0, 0.0, 2.0, 2.0)),
                        solid(BLUE, RectF::new(2.0, 2.0, 2.0, 2.0)),
                    ],
                ),
                render_pass(
                    1,
                    RectF::new(0.0, 0.0, 8.0, 8.0),
                    vec![moved(3.0, 1.0)],
                    vec![draws(2, area, 0)],
                ),
            ],
        );
        assert_eq!(px(&copy, 3, 1), [255, 0, 0, 255]);
        assert_eq!(px(&copy, 4, 2), [255, 0, 0, 255]);
        assert_eq!(px(&copy, 5, 3), [0, 0, 255, 255]);
        assert_eq!(px(&copy, 6, 4), [0, 0, 255, 255]);
        // The pass's clear corners, and outside it.
        assert_eq!(px(&copy, 5, 1), [255, 255, 255, 255]);
        assert_eq!(px(&copy, 3, 3), [255, 255, 255, 255]);
        assert_eq!(px(&copy, 7, 1), [255, 255, 255, 255]);
        assert_eq!(px(&copy, 2, 1), [255, 255, 255, 255]);
        renderer.shutdown();
    }

    /// A pass drawn with an opacity is faded whole: its quads that overlap
    /// blend once, as a group's (CSS `opacity`), where quads faded each
    /// darken where they overlap.
    #[test]
    fn a_pass_is_faded_whole() {
        let _gpu = gpu();
        let size = Size::new(4, 4);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let green = Color::rgb(0, 128, 0);
        let area = RectF::new(0.0, 0.0, 4.0, 4.0);
        let overlapping = vec![
            solid(green, RectF::new(0.0, 0.0, 4.0, 3.0)),
            solid(green, RectF::new(0.0, 1.0, 4.0, 3.0)),
        ];
        let faded = SharedQuadState {
            opacity: 0.5,
            ..SharedQuadState::default()
        };
        let copy = draw_passes(
            &mut renderer,
            size,
            vec![
                render_pass(
                    2,
                    area,
                    vec![SharedQuadState::default()],
                    overlapping.clone(),
                ),
                render_pass(1, area, vec![faded], vec![draws(2, area, 0)]),
            ],
        );
        for y in 0..4 {
            assert_within_1(px(&copy, 1, y), [128, 192, 128, 255]);
        }
        // Each faded instead: darker where they overlap.
        let copy = draw_passes(
            &mut renderer,
            size,
            vec![render_pass(1, area, vec![faded], overlapping)],
        );
        assert!(px(&copy, 1, 1)[0] < 100, "{:?}", px(&copy, 1, 1));
        renderer.shutdown();
    }

    /// A pass's texture starts where its output rect does, in its own
    /// space: its quads, their clips and their rounded clips are drawn
    /// from there.
    #[test]
    fn a_pass_draws_from_its_own_origin() {
        let _gpu = gpu();
        let size = Size::new(8, 8);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let area = RectF::new(10.0, 20.0, 4.0, 4.0);
        let clipped = SharedQuadState {
            clip_rect: Some(RectF::new(10.0, 20.0, 3.0, 4.0)),
            rounded_clip: Some(RRectF {
                rect: area,
                radii: [SizeF::new(2.0, 2.0); 4],
            }),
            ..SharedQuadState::default()
        };
        let copy = draw_passes(
            &mut renderer,
            size,
            vec![
                render_pass(2, area, vec![clipped], vec![solid(RED, area)]),
                render_pass(
                    1,
                    RectF::new(0.0, 0.0, 8.0, 8.0),
                    vec![moved(-9.0, -19.0)],
                    vec![draws(2, area, 0)],
                ),
            ],
        );
        // The pass's (10, 20) at (1, 1): its rounded corner there.
        assert_ne!(px(&copy, 1, 1), [255, 0, 0, 255]);
        assert_eq!(px(&copy, 2, 2), [255, 0, 0, 255]);
        assert_eq!(px(&copy, 3, 3), [255, 0, 0, 255]);
        // Its clip leaves out the last column.
        assert_eq!(px(&copy, 4, 2), [255, 255, 255, 255]);
        renderer.shutdown();
    }

    /// A pass draws passes drawn before it, which draw others.
    #[test]
    fn passes_draw_passes() {
        let _gpu = gpu();
        let size = Size::new(8, 8);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let area = RectF::new(0.0, 0.0, 2.0, 2.0);
        let copy = draw_passes(
            &mut renderer,
            size,
            vec![
                render_pass(
                    3,
                    area,
                    vec![SharedQuadState::default()],
                    vec![solid(BLUE, area)],
                ),
                render_pass(
                    2,
                    RectF::new(0.0, 0.0, 4.0, 4.0),
                    vec![moved(2.0, 2.0)],
                    vec![draws(3, area, 0)],
                ),
                render_pass(
                    1,
                    RectF::new(0.0, 0.0, 8.0, 8.0),
                    vec![moved(1.0, 1.0)],
                    vec![draws(2, RectF::new(0.0, 0.0, 4.0, 4.0), 0)],
                ),
            ],
        );
        assert_eq!(px(&copy, 3, 3), [0, 0, 255, 255]);
        assert_eq!(px(&copy, 4, 4), [0, 0, 255, 255]);
        assert_eq!(px(&copy, 2, 2), [255, 255, 255, 255]);
        assert_eq!(px(&copy, 5, 5), [255, 255, 255, 255]);
        renderer.shutdown();
    }

    /// A pass's own rounded clip and the one of the quad drawing it both
    /// cut it: a quad takes one, a pass takes another.
    #[test]
    fn a_pass_and_the_quad_drawing_it_are_rounded_each() {
        let _gpu = gpu();
        let size = Size::new(8, 8);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let area = RectF::new(0.0, 0.0, 8.0, 8.0);
        let corner = |at: usize| {
            let mut radii = [SizeF::new(0.0, 0.0); 4];
            radii[at] = SizeF::new(4.0, 4.0);
            Some(RRectF { rect: area, radii })
        };
        let inner = SharedQuadState {
            rounded_clip: corner(0),
            ..SharedQuadState::default()
        };
        let outer = SharedQuadState {
            rounded_clip: corner(2),
            ..SharedQuadState::default()
        };
        let copy = draw_passes(
            &mut renderer,
            size,
            vec![
                render_pass(2, area, vec![inner], vec![solid(RED, area)]),
                render_pass(1, area, vec![outer], vec![draws(2, area, 0)]),
            ],
        );
        assert_eq!(px(&copy, 0, 0), [255, 255, 255, 255]);
        assert_eq!(px(&copy, 7, 7), [255, 255, 255, 255]);
        assert_eq!(px(&copy, 7, 0), [255, 0, 0, 255]);
        assert_eq!(px(&copy, 0, 7), [255, 0, 0, 255]);
        assert_eq!(px(&copy, 4, 4), [255, 0, 0, 255]);
        renderer.shutdown();
    }

    /// A pass turned is sampled bilinearly, its layer's edges anti-aliased
    /// as any quad's.
    #[test]
    fn a_pass_turned_is_drawn_with_smooth_edges() {
        let _gpu = gpu();
        let size = Size::new(16, 16);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let area = RectF::new(0.0, 0.0, 8.0, 8.0);
        let turned = SharedQuadState {
            quad_to_target_transform: Transform::translate(8.0, 2.0).then(&Transform::rotate(45.0)),
            quad_layer_rect: Some(area),
            ..SharedQuadState::default()
        };
        let copy = draw_passes(
            &mut renderer,
            size,
            vec![
                render_pass(
                    2,
                    area,
                    vec![SharedQuadState::default()],
                    vec![solid(BLUE, area)],
                ),
                render_pass(
                    1,
                    RectF::new(0.0, 0.0, 16.0, 16.0),
                    vec![turned],
                    vec![draws(2, area, 0)],
                ),
            ],
        );
        // Inside, and on an edge: in part.
        assert_eq!(px(&copy, 8, 7), [0, 0, 255, 255]);
        let edge = (0..16)
            .map(|x| px(&copy, x, 7))
            .find(|p| p[0] > 10 && p[0] < 245);
        assert!(edge.is_some(), "no pixel covered in part on row 7");
        renderer.shutdown();
    }

    /// A pass scaled is sampled bilinearly: between two of its colors,
    /// some of each.
    #[test]
    fn a_pass_scaled_is_sampled_bilinearly() {
        let _gpu = gpu();
        let size = Size::new(8, 4);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let area = RectF::new(0.0, 0.0, 2.0, 1.0);
        let scaled = SharedQuadState {
            quad_to_target_transform: Transform::scale(4.0, 4.0),
            ..SharedQuadState::default()
        };
        let copy = draw_passes(
            &mut renderer,
            size,
            vec![
                render_pass(
                    2,
                    area,
                    vec![SharedQuadState::default()],
                    vec![
                        solid(RED, RectF::new(0.0, 0.0, 1.0, 1.0)),
                        solid(BLUE, RectF::new(1.0, 0.0, 1.0, 1.0)),
                    ],
                ),
                render_pass(
                    1,
                    RectF::new(0.0, 0.0, 8.0, 4.0),
                    vec![scaled],
                    vec![draws(2, area, 0)],
                ),
            ],
        );
        let [r, _, b, _] = px(&copy, 3, 1);
        assert!(r > 0 && b > 0, "{:?}", px(&copy, 3, 1));
        renderer.shutdown();
    }

    /// A frame without a pass is its background, whatever was drawn
    /// before.
    #[test]
    fn a_frame_without_a_pass_is_its_background() {
        let _gpu = gpu();
        let size = Size::new(4, 4);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let area = RectF::new(0.0, 0.0, 4.0, 4.0);
        let red = render_pass(
            1,
            area,
            vec![SharedQuadState::default()],
            vec![solid(RED, area)],
        );
        let copy = draw_passes(&mut renderer, size, vec![red]);
        assert_eq!(px(&copy, 1, 1), [255, 0, 0, 255]);
        let copy = draw_passes(&mut renderer, size, Vec::new());
        assert_eq!(px(&copy, 1, 1), [255, 255, 255, 255]);
        renderer.shutdown();
    }

    /// A quad drawing a pass the frame hasn't, or one of no area, draws
    /// nothing; nor does a pass of an id drawn already.
    #[test]
    fn a_pass_not_drawn_is_drawn_by_nothing() {
        let _gpu = gpu();
        let size = Size::new(4, 4);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let area = RectF::new(0.0, 0.0, 4.0, 4.0);
        let red = || {
            render_pass(
                2,
                area,
                vec![SharedQuadState::default()],
                vec![solid(RED, area)],
            )
        };
        let mut empty = red();
        empty.output_rect = RectF::new(0.0, 0.0, 0.0, 4.0);
        let mut again = red();
        again.quad_list = vec![solid(BLUE, area)];
        for passes in [
            vec![
                red(),
                render_pass(
                    1,
                    area,
                    vec![SharedQuadState::default()],
                    vec![draws(9, area, 0)],
                ),
            ],
            vec![
                empty,
                render_pass(
                    1,
                    area,
                    vec![SharedQuadState::default()],
                    vec![draws(2, area, 0)],
                ),
            ],
        ] {
            let copy = draw_passes(&mut renderer, size, passes);
            assert_eq!(px(&copy, 1, 1), [255, 255, 255, 255]);
        }
        let copy = draw_passes(
            &mut renderer,
            size,
            vec![
                red(),
                again,
                render_pass(
                    1,
                    area,
                    vec![SharedQuadState::default()],
                    vec![draws(2, area, 0)],
                ),
            ],
        );
        assert_eq!(px(&copy, 1, 1), [255, 0, 0, 255]);
        renderer.shutdown();
    }

    /// A pass's texture is kept from frame to frame while frames have the
    /// pass, and while it is large enough; let go once one hasn't.
    #[test]
    fn a_passs_texture_is_kept_while_frames_have_it() {
        let _gpu = gpu();
        let size = Size::new(4, 4);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let root = || render_pass(1, RectF::new(0.0, 0.0, 4.0, 4.0), Vec::new(), Vec::new());
        let of = |width, height| {
            let area = RectF::new(0.0, 0.0, width, height);
            render_pass(
                2,
                area,
                vec![SharedQuadState::default()],
                vec![solid(RED, area)],
            )
        };
        let texture =
            |renderer: &WgpuRenderer| renderer.render_passes.get(&RenderPassId(2)).map(|t| t.size);
        draw_passes(&mut renderer, size, vec![of(4.0, 4.0), root()]);
        assert_eq!(texture(&renderer), Some(Size::new(64, 64)));
        draw_passes(&mut renderer, size, vec![of(100.0, 10.0), root()]);
        assert_eq!(texture(&renderer), Some(Size::new(128, 64)));
        // Large enough: kept.
        draw_passes(&mut renderer, size, vec![of(4.0, 4.0), root()]);
        assert_eq!(texture(&renderer), Some(Size::new(128, 64)));
        draw_passes(&mut renderer, size, vec![root()]);
        assert_eq!(texture(&renderer), None);
        renderer.shutdown();
    }

    /// `filter` over `rect` of `color` in a texture of `size`, as raster
    /// draws it (vello_cpu, a filter layer), and as Viz draws a pass with
    /// `filters` that draws it, over nothing: their pixels, premultiplied.
    fn filtered_both_ways(
        size: Size,
        rect: RectF,
        color: Color,
        filter: compositor_paint::ImageFilter,
        filters: Vec<FilterOperation>,
    ) -> (raster::Bitmap, CopyOutputResult) {
        use compositor_paint::{DisplayItemList, LayerFlags, PaintFlags, PaintOp};
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::SaveLayer {
            bounds: None,
            flags: LayerFlags {
                image_filter: Some(filter),
                ..LayerFlags::default()
            },
        });
        list.push_op(PaintOp::DrawRect {
            rect,
            flags: PaintFlags::fill(color),
        });
        list.push_op(PaintOp::Restore);
        list.finalize();
        let area = RectF::new(0.0, 0.0, size.width as f32, size.height as f32);
        let rastered = raster::playback(
            &list,
            &raster::PlaybackParams {
                content_rect: area,
                contents_scale: Vector2dF::new(1.0, 1.0),
                clear_color: Color::TRANSPARENT,
            },
            &raster::RasterCache::default(),
        );
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let mut pass = render_pass(
            2,
            area,
            vec![SharedQuadState::default()],
            vec![solid(color, rect)],
        );
        pass.filters = filters;
        let mut frame = of_passes(
            size,
            vec![
                pass,
                render_pass(
                    1,
                    area,
                    vec![SharedQuadState::default()],
                    vec![draws(2, area, 0)],
                ),
            ],
        );
        frame.background_color = Color::TRANSPARENT;
        let drawn = renderer.draw_frame_and_copy(&frame).expect("drawn");
        renderer.shutdown();
        (rastered, drawn)
    }

    /// The largest difference of a channel between the two, and where.
    fn largest_difference(rastered: &raster::Bitmap, drawn: &CopyOutputResult) -> (u8, u32, u32) {
        let mut largest = (0, 0, 0);
        for y in 0..drawn.size.height {
            for x in 0..drawn.size.width {
                let (a, b) = (rastered.pixel(x, y), px(drawn, x, y));
                let d = a
                    .iter()
                    .zip(b)
                    .map(|(a, b)| a.abs_diff(b))
                    .max()
                    .unwrap_or(0);
                if d > largest.0 {
                    largest = (d, x, y);
                }
            }
        }
        largest
    }

    /// A blur is drawn as raster draws it (the same plan, halved and doubled
    /// back as vello does): within a few of each channel, at every size of
    /// blur (one with no halving, one halved twice). A GPU's comes within
    /// 1; the CPU adapter rounds its bilinear weights coarser, 3 off where
    /// a blur is halved twice.
    #[test]
    fn a_blur_is_drawn_as_raster_draws_it() {
        let _gpu = gpu();
        let size = Size::new(64, 64);
        for sigma in [1.0, 3.0, 8.0] {
            let (rastered, drawn) = filtered_both_ways(
                size,
                RectF::new(20.0, 20.0, 24.0, 24.0),
                RED,
                compositor_paint::ImageFilter::Blur { sigma },
                vec![FilterOperation::Blur {
                    sigma: Vector2dF::new(sigma, sigma),
                }],
            );
            let (largest, x, y) = largest_difference(&rastered, &drawn);
            assert!(
                largest <= 3,
                "sigma {sigma}: {largest} at ({x}, {y}): {:?} and {:?}",
                rastered.pixel(x, y),
                px(&drawn, x, y)
            );
            // Blurred: the edge is in between.
            let [r, _, _, a] = px(&drawn, 20, 32);
            assert!(a > 20 && a < 235, "sigma {sigma}: {:?}", px(&drawn, 20, 32));
            assert_eq!(r, a);
        }
    }

    /// What is past a texture's edges is clear to a shadow and a blur, as
    /// raster and Skia's decal have it: what is drawn at the edge isn't
    /// spread from beyond it. A shadow comes from past it as raster draws
    /// it. A blur at the edge is a little fainter than raster's, whose
    /// layer has room around what it blurs: halved, what spreads past the
    /// edge has no texel to go to (the compositor leaves room around a
    /// blurred pass, three sigmas, which only a clip takes away, that far
    /// from what it shows).
    #[test]
    fn what_is_past_a_textures_edges_is_clear() {
        let _gpu = gpu();
        let rect = RectF::new(0.0, 0.0, 24.0, 64.0);
        let (rastered, drawn) = filtered_both_ways(
            Size::new(64, 64),
            rect,
            RED,
            compositor_paint::ImageFilter::DropShadow {
                offset: (8.0, 0.0),
                sigma: 0.0,
                color: Color::rgb(0, 0, 255),
                shadow_only: true,
            },
            vec![FilterOperation::DropShadow {
                offset: Vector2dF::new(8.0, 0.0),
                sigma: Vector2dF::new(0.0, 0.0),
                color: Color::rgb(0, 0, 255),
                shadow_only: true,
            }],
        );
        let (largest, x, y) = largest_difference(&rastered, &drawn);
        assert!(largest <= 1, "{largest} at ({x}, {y})");
        assert_eq!(px(&drawn, 4, 32), [0, 0, 0, 0]);
        // Blurred out of the edge as out of the rect's other edge, or a
        // little fainter (a sampler would have repeated the edge: all of it
        // there).
        for sigma in [1.0, 3.0] {
            let (_, drawn) = filtered_both_ways(
                Size::new(64, 64),
                rect,
                RED,
                compositor_paint::ImageFilter::Blur { sigma },
                vec![FilterOperation::Blur {
                    sigma: Vector2dF::new(sigma, sigma),
                }],
            );
            let edge = px(&drawn, 0, 32)[3];
            let other = px(&drawn, 23, 32)[3];
            assert!(
                edge <= other.saturating_add(3) && edge >= other / 4 * 3 && other < 200,
                "sigma {sigma}: {edge} {other}"
            );
        }
    }

    /// The textures a frame's filters drew into are the next frame's to
    /// draw into, those it didn't take let go; a pass drawn without its
    /// filters after one with them draws what it drew, not what was
    /// filtered the frame before.
    #[test]
    fn filters_draw_into_the_frame_befores_textures() {
        let _gpu = gpu();
        let size = Size::new(64, 64);
        let area = RectF::new(0.0, 0.0, 64.0, 64.0);
        let rect = RectF::new(20.0, 20.0, 24.0, 24.0);
        let frame = |filters: Vec<FilterOperation>| {
            let mut pass = render_pass(
                2,
                area,
                vec![SharedQuadState::default()],
                vec![solid(RED, rect)],
            );
            pass.filters = filters;
            let mut frame = of_passes(
                size,
                vec![
                    pass,
                    render_pass(
                        1,
                        area,
                        vec![SharedQuadState::default()],
                        vec![draws(2, area, 0)],
                    ),
                ],
            );
            frame.background_color = Color::TRANSPARENT;
            frame
        };
        let blur = || {
            vec![FilterOperation::Blur {
                sigma: Vector2dF::new(4.0, 4.0),
            }]
        };
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        renderer.draw_frame_and_copy(&frame(blur())).expect("drawn");
        let made = renderer.filter_textures.made;
        assert!(made > 0);
        renderer.draw_frame_and_copy(&frame(blur())).expect("drawn");
        assert_eq!(renderer.filter_textures.made, made);
        // Sharp, and the textures let go.
        let drawn = renderer
            .draw_frame_and_copy(&frame(Vec::new()))
            .expect("drawn");
        assert_eq!(px(&drawn, 20, 32), px(&drawn, 32, 32));
        renderer
            .draw_frame_and_copy(&frame(Vec::new()))
            .expect("drawn");
        renderer.draw_frame_and_copy(&frame(blur())).expect("drawn");
        assert_eq!(renderer.filter_textures.made, made * 2);
        renderer.shutdown();
    }

    /// A color matrix before a blur is a pass of its own; those after the
    /// last blur are multiplied in by the quad drawing the pass, eight at
    /// most (the rest passes of their own); each clamped before the next,
    /// all as raster draws them.
    #[test]
    fn color_matrices_are_drawn_in_order_before_and_after_a_blur() {
        let _gpu = gpu();
        let brightness = |a: f32| {
            let mut m = [0.0; 20];
            m[0] = a;
            m[6] = a;
            m[12] = a;
            m[18] = 1.0;
            m
        };
        #[rustfmt::skip]
        let to_blue = [
            0.0, 0.0, 0.0, 0.0, 0.0,
            0.0, 0.0, 0.0, 0.0, 0.0,
            1.0, 0.0, 0.0, 0.0, 0.0,
            0.0, 0.0, 0.0, 1.0, 0.0,
        ];
        // Twice as bright, then half, five times: clamped in between, as
        // bright as half (they would be as they were, multiplied into one).
        let pairs: Vec<[f32; 20]> = (0..10)
            .map(|i| brightness(if i % 2 == 0 { 2.0 } else { 0.5 }))
            .collect();
        // A matrix before a blur; ten after one (two passes, eight in
        // the quad); eleven (three passes).
        let eleven = [vec![brightness(1.0)], pairs.clone()].concat();
        let cases = [(vec![to_blue], false), (pairs, true), (eleven, true)];
        for (at, (matrices, blurred_first)) in cases.into_iter().enumerate() {
            let mut filters: Vec<FilterOperation> = matrices
                .iter()
                .map(|m| FilterOperation::ColorMatrix(*m))
                .collect();
            let mut image: Vec<compositor_paint::ImageFilter> = matrices
                .iter()
                .map(|m| compositor_paint::ImageFilter::ColorMatrix(*m))
                .collect();
            let blur_at = if blurred_first { 0 } else { matrices.len() };
            filters.insert(
                blur_at,
                FilterOperation::Blur {
                    sigma: Vector2dF::new(2.0, 2.0),
                },
            );
            image.insert(blur_at, compositor_paint::ImageFilter::Blur { sigma: 2.0 });
            let (rastered, drawn) = filtered_both_ways(
                Size::new(64, 64),
                RectF::new(20.0, 20.0, 24.0, 24.0),
                Color::rgb(192, 64, 0),
                compositor_paint::ImageFilter::Chain(image.into()),
                filters,
            );
            let (largest, x, y) = largest_difference(&rastered, &drawn);
            assert!(
                largest <= 3,
                "case {at}: {largest} at ({x}, {y}): {:?} {:?}",
                rastered.pixel(x, y),
                px(&drawn, x, y)
            );
            if at > 0 {
                // Half as bright, not as it was.
                let [r, g, ..] = px(&drawn, 32, 32);
                assert!(
                    r.abs_diff(128) <= 2 && g.abs_diff(64) <= 2,
                    "case {at}: {r} {g}"
                );
            }
        }
    }

    /// A pass whose filters are color matrices is drawn with them by the
    /// quad that draws it, not into another texture; a quad drawn after
    /// it, of no pass, isn't through them.
    #[test]
    fn a_passs_color_matrices_are_the_quads_drawing_it() {
        let _gpu = gpu();
        let size = Size::new(64, 64);
        let area = RectF::new(0.0, 0.0, 64.0, 64.0);
        #[rustfmt::skip]
        let invert = [
            -1.0, 0.0, 0.0, 0.0, 1.0,
            0.0, -1.0, 0.0, 0.0, 1.0,
            0.0, 0.0, -1.0, 0.0, 1.0,
            0.0, 0.0, 0.0, 1.0, 0.0,
        ];
        let mut pass = render_pass(
            2,
            area,
            vec![SharedQuadState::default()],
            vec![solid(RED, RectF::new(0.0, 0.0, 32.0, 64.0))],
        );
        pass.filters = vec![FilterOperation::ColorMatrix(invert)];
        // Front to back: green over the right half, then the pass.
        let root = render_pass(
            1,
            area,
            vec![SharedQuadState::default()],
            vec![
                solid(Color::rgb(0, 255, 0), RectF::new(32.0, 0.0, 32.0, 64.0)),
                draws(2, area, 0),
            ],
        );
        let mut frame = of_passes(size, vec![pass, root]);
        frame.background_color = Color::TRANSPARENT;
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let drawn = renderer.draw_frame_and_copy(&frame).expect("drawn");
        assert_eq!(px(&drawn, 16, 32), [0, 255, 255, 255]);
        assert_eq!(px(&drawn, 48, 32), [0, 255, 0, 255]);
        assert_eq!(renderer.filter_textures.made, 0);
        renderer.shutdown();
    }

    /// A quad blended `DstIn` (a mask layer's) keeps what the pass drew
    /// under it only as much as it covers it: where it is opaque, all;
    /// where it is half there, half; where it is clear, nothing (where no
    /// quad of it is, what is there stays). Quads after it are drawn over
    /// again.
    #[test]
    fn a_mask_keeps_only_what_it_covers() {
        let _gpu = gpu();
        let size = Size::new(64, 64);
        let area = RectF::new(0.0, 0.0, 64.0, 64.0);
        let mask = SharedQuadState {
            blend_mode: BlendMode::DstIn,
            ..SharedQuadState::default()
        };
        // Front to back: green over the bottom left, after the masks; the
        // masks; red under all of it.
        let pass = render_pass(
            2,
            area,
            vec![SharedQuadState::default(), mask],
            vec![
                solid(Color::rgb(0, 255, 0), RectF::new(0.0, 48.0, 16.0, 16.0)),
                DrawQuad {
                    shared_quad_state: 1,
                    ..solid(Color::BLACK, RectF::new(0.0, 0.0, 32.0, 64.0))
                },
                DrawQuad {
                    shared_quad_state: 1,
                    ..solid(Color::rgba(0, 0, 0, 128), RectF::new(32.0, 0.0, 16.0, 64.0))
                },
                DrawQuad {
                    shared_quad_state: 1,
                    ..solid(Color::TRANSPARENT, RectF::new(48.0, 0.0, 8.0, 64.0))
                },
                solid(RED, area),
            ],
        );
        let root = render_pass(
            1,
            area,
            vec![SharedQuadState::default()],
            vec![draws(2, area, 0)],
        );
        let mut frame = of_passes(size, vec![pass, root]);
        frame.background_color = Color::TRANSPARENT;
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let drawn = renderer.draw_frame_and_copy(&frame).expect("drawn");
        assert_eq!(px(&drawn, 8, 8), [255, 0, 0, 255]);
        let [r, _, _, a] = px(&drawn, 40, 8);
        assert!(
            r.abs_diff(128) <= 1 && a.abs_diff(128) <= 1,
            "{:?}",
            px(&drawn, 40, 8)
        );
        assert_eq!(px(&drawn, 52, 8), [0, 0, 0, 0]);
        assert_eq!(px(&drawn, 60, 8), [255, 0, 0, 255]);
        assert_eq!(px(&drawn, 8, 56), [0, 255, 0, 255]);

        // In the root pass, none is (no frame Viz takes has one there).
        let root = render_pass(
            1,
            area,
            vec![SharedQuadState::default(), mask],
            vec![
                DrawQuad {
                    shared_quad_state: 1,
                    ..solid(Color::TRANSPARENT, area)
                },
                solid(RED, area),
            ],
        );
        let mut frame = of_passes(size, vec![root]);
        frame.background_color = Color::TRANSPARENT;
        let drawn = renderer.draw_frame_and_copy(&frame).expect("drawn");
        assert_eq!(px(&drawn, 8, 8), [255, 0, 0, 255]);
        renderer.shutdown();
    }

    /// A blur larger than the largest is drawn as the largest, as raster
    /// draws it (whose plan, of an infinite variance, would halve forever).
    #[test]
    fn a_blur_past_the_largest_is_the_largest() {
        assert_eq!(
            crate::filters::MAX_BLUR_SIGMA,
            compositor_paint::MAX_BLUR_SIGMA
        );
        let _gpu = gpu();
        let sigma = 1e30;
        let (rastered, drawn) = filtered_both_ways(
            Size::new(64, 64),
            RectF::new(0.0, 0.0, 64.0, 64.0),
            RED,
            compositor_paint::ImageFilter::Blur { sigma },
            vec![FilterOperation::Blur {
                sigma: Vector2dF::new(sigma, sigma),
            }],
        );
        let (largest, x, y) = largest_difference(&rastered, &drawn);
        assert!(largest <= 3, "{largest} at ({x}, {y})");
        // Blurred: spread thin.
        assert!(px(&drawn, 32, 32)[3] < 20, "{:?}", px(&drawn, 32, 32));
    }

    /// A color matrix (grayscale) is drawn as raster draws it.
    #[test]
    fn a_color_matrix_is_drawn_as_raster_draws_it() {
        let _gpu = gpu();
        #[rustfmt::skip]
        let grayscale = [
            0.2126, 0.7152, 0.0722, 0.0, 0.0,
            0.2126, 0.7152, 0.0722, 0.0, 0.0,
            0.2126, 0.7152, 0.0722, 0.0, 0.0,
            0.0, 0.0, 0.0, 1.0, 0.0,
        ];
        let (rastered, drawn) = filtered_both_ways(
            Size::new(64, 64),
            RectF::new(20.0, 20.0, 24.0, 24.0),
            Color::rgba(255, 0, 0, 128),
            compositor_paint::ImageFilter::ColorMatrix(grayscale),
            vec![FilterOperation::ColorMatrix(grayscale)],
        );
        let (largest, x, y) = largest_difference(&rastered, &drawn);
        assert!(largest <= 1, "{largest} at ({x}, {y})");
        let [r, g, b, a] = px(&drawn, 32, 32);
        assert!(
            r == g && g == b && a > 100 && a < 150,
            "{:?}",
            px(&drawn, 32, 32)
        );
        // One that adds (invert): cyan, still half there; clear around.
        #[rustfmt::skip]
        let invert = [
            -1.0, 0.0, 0.0, 0.0, 1.0,
            0.0, -1.0, 0.0, 0.0, 1.0,
            0.0, 0.0, -1.0, 0.0, 1.0,
            0.0, 0.0, 0.0, 1.0, 0.0,
        ];
        let (rastered, drawn) = filtered_both_ways(
            Size::new(64, 64),
            RectF::new(20.0, 20.0, 24.0, 24.0),
            Color::rgba(255, 0, 0, 128),
            compositor_paint::ImageFilter::ColorMatrix(invert),
            vec![FilterOperation::ColorMatrix(invert)],
        );
        let (largest, x, y) = largest_difference(&rastered, &drawn);
        assert!(largest <= 1, "{largest} at ({x}, {y})");
        assert_eq!(px(&drawn, 32, 32), [0, 128, 128, 128]);
        assert_eq!(px(&drawn, 4, 4), [0, 0, 0, 0]);
    }

    /// A drop shadow is drawn as raster draws it: moved, blurred, colored,
    /// under what was drawn; or alone.
    #[test]
    fn a_drop_shadow_is_drawn_as_raster_draws_it() {
        let _gpu = gpu();
        for shadow_only in [false, true] {
            let color = Color::rgb(0, 0, 255);
            let (rastered, drawn) = filtered_both_ways(
                Size::new(64, 64),
                RectF::new(16.0, 16.0, 24.0, 24.0),
                RED,
                compositor_paint::ImageFilter::DropShadow {
                    offset: (4.0, 6.0),
                    sigma: 2.0,
                    color,
                    shadow_only,
                },
                vec![FilterOperation::DropShadow {
                    offset: Vector2dF::new(4.0, 6.0),
                    sigma: Vector2dF::new(2.0, 2.0),
                    color,
                    shadow_only,
                }],
            );
            let (largest, x, y) = largest_difference(&rastered, &drawn);
            assert!(
                largest <= 3,
                "shadow only {shadow_only}: {largest} at ({x}, {y}): {:?} and {:?}",
                rastered.pixel(x, y),
                px(&drawn, x, y)
            );
            // The shadow, past what was drawn, down and right.
            assert!(px(&drawn, 42, 44)[2] > 100, "{:?}", px(&drawn, 42, 44));
            // What was drawn, over it, or not.
            let center = px(&drawn, 28, 28);
            assert_eq!(center[0] > 200, !shadow_only, "{center:?}");
        }
    }

    /// A drop shadow, then a grayscale (the quad's): as raster draws them.
    #[test]
    fn a_drop_shadow_then_a_color_matrix_is_drawn_as_raster_draws_it() {
        let _gpu = gpu();
        #[rustfmt::skip]
        let gray = [
            0.2126, 0.7152, 0.0722, 0.0, 0.0,
            0.2126, 0.7152, 0.0722, 0.0, 0.0,
            0.2126, 0.7152, 0.0722, 0.0, 0.0,
            0.0, 0.0, 0.0, 1.0, 0.0,
        ];
        let blue = Color::rgb(0, 0, 255);
        let (rastered, drawn) = filtered_both_ways(
            Size::new(64, 64),
            RectF::new(16.0, 16.0, 24.0, 24.0),
            RED,
            compositor_paint::ImageFilter::Chain(
                vec![
                    compositor_paint::ImageFilter::DropShadow {
                        offset: (6.0, 4.0),
                        sigma: 2.0,
                        color: blue,
                        shadow_only: false,
                    },
                    compositor_paint::ImageFilter::ColorMatrix(gray),
                ]
                .into(),
            ),
            vec![
                FilterOperation::DropShadow {
                    offset: Vector2dF::new(6.0, 4.0),
                    sigma: Vector2dF::new(2.0, 2.0),
                    color: blue,
                    shadow_only: false,
                },
                FilterOperation::ColorMatrix(gray),
            ],
        );
        let (largest, x, y) = largest_difference(&rastered, &drawn);
        assert!(
            largest <= 3,
            "{largest} at ({x}, {y}): {:?} {:?}",
            rastered.pixel(x, y),
            px(&drawn, x, y)
        );
        assert!(px(&drawn, 44, 40)[3] > 100, "{:?}", px(&drawn, 44, 40));
    }

    /// Filters one after the other: a blur, then a color matrix of what it
    /// made.
    #[test]
    fn filters_go_one_after_the_other() {
        let _gpu = gpu();
        #[rustfmt::skip]
        let to_blue = [
            0.0, 0.0, 0.0, 0.0, 0.0,
            0.0, 0.0, 0.0, 0.0, 0.0,
            1.0, 0.0, 0.0, 0.0, 0.0,
            0.0, 0.0, 0.0, 1.0, 0.0,
        ];
        let (rastered, drawn) = filtered_both_ways(
            Size::new(64, 64),
            RectF::new(20.0, 20.0, 24.0, 24.0),
            RED,
            compositor_paint::ImageFilter::Chain(
                vec![
                    compositor_paint::ImageFilter::Blur { sigma: 3.0 },
                    compositor_paint::ImageFilter::ColorMatrix(to_blue),
                ]
                .into(),
            ),
            vec![
                FilterOperation::Blur {
                    sigma: Vector2dF::new(3.0, 3.0),
                },
                FilterOperation::ColorMatrix(to_blue),
            ],
        );
        let (largest, x, y) = largest_difference(&rastered, &drawn);
        assert!(largest <= 3, "{largest} at ({x}, {y})");
        let [r, _, b, a] = px(&drawn, 20, 32);
        assert!(r == 0 && b == a && a > 20, "{:?}", px(&drawn, 20, 32));
    }

    fn invert_filter() -> FilterOperation {
        FilterOperation::ColorMatrix([
            -1.0, 0.0, 0.0, 0.0, 1.0, // R
            0.0, -1.0, 0.0, 0.0, 1.0, // G
            0.0, 0.0, -1.0, 0.0, 1.0, // B
            0.0, 0.0, 0.0, 1.0, 0.0, // A
        ])
    }

    /// An empty child pass with a pure `ColorMatrix` backdrop filter filters
    /// pixels strictly inside `backdrop_filter_bounds` and folds the matrix
    /// inline without allocating an extra filter pass texture.
    #[test]
    fn backdrop_color_matrix_filters_empty_pass_inline() {
        let _gpu = gpu();
        let size = Size::new(16, 16);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let full = RectF::new(0.0, 0.0, 16.0, 16.0);
        let box_rect = RectF::new(4.0, 4.0, 8.0, 8.0);
        let mut child = render_pass(2, box_rect, vec![], vec![]);
        child.backdrop_filters = vec![invert_filter()];
        child.backdrop_filter_bounds = Some(RRectF::from_rect(box_rect));
        let root = render_pass(
            1,
            full,
            vec![SharedQuadState::default()],
            vec![draws(2, box_rect, 0), solid(RED, full)],
        );
        let copy = draw_passes(&mut renderer, size, vec![child, root]);
        // Only the copied snapshot texture is allocated (no extra ColorMatrix pass).
        assert_eq!(renderer.filter_textures.made, 1);
        assert_eq!(px(&copy, 8, 8), [0, 255, 255, 255]);
        assert_eq!(px(&copy, 2, 2), [255, 0, 0, 255]);
        renderer.shutdown();
    }

    /// Backdrop blur mirrors interior texels across `backdrop_filter_bounds`
    /// (`EdgeMode::Mirror`, neither producing dark edge fringes nor stretching
    /// a 1px edge line outward like clamp-to-edge) and crops its snapshot
    /// strictly to `backdrop_filter_bounds` so exterior pixels do not bleed in.
    #[test]
    fn backdrop_blur_mirrors_edges_and_crops_to_bounds() {
        let _gpu = gpu();
        let size = Size::new(16, 16);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let full = RectF::new(0.0, 0.0, 16.0, 16.0);
        let edge_rect = RectF::new(0.0, 0.0, 8.0, 8.0);
        let blur = vec![FilterOperation::Blur {
            sigma: Vector2dF::new(3.0, 3.0),
        }];
        let mut edge_pass = render_pass(2, edge_rect, vec![], vec![]);
        edge_pass.backdrop_filters = vec![blur[0], invert_filter()];
        edge_pass.backdrop_filter_bounds = Some(RRectF::from_rect(edge_rect));
        let copy = draw_passes(
            &mut renderer,
            size,
            vec![
                edge_pass,
                render_pass(
                    1,
                    full,
                    vec![SharedQuadState::default()],
                    vec![draws(2, edge_rect, 0), solid(RED, full)],
                ),
            ],
        );
        assert_eq!(px(&copy, 0, 0), [0, 255, 255, 255]);
        assert_eq!(px(&copy, 4, 0), [0, 255, 255, 255]);

        let left = RectF::new(0.0, 0.0, 8.0, 16.0);
        let right = RectF::new(8.0, 0.0, 8.0, 16.0);
        let blue = Color::rgba(0, 0, 255, 255);
        let mut right_pass = render_pass(3, right, vec![], vec![]);
        right_pass.backdrop_filters = blur;
        right_pass.backdrop_filter_bounds = Some(RRectF::from_rect(right));
        let split = draw_passes(
            &mut renderer,
            size,
            vec![
                right_pass,
                render_pass(
                    1,
                    full,
                    vec![SharedQuadState::default()],
                    vec![draws(3, right, 0), solid(blue, right), solid(RED, left)],
                ),
            ],
        );
        // Backdrop input is cropped strictly to `backdrop_filter_bounds`, so
        // adjacent red pixels outside `right` must not bleed inward.
        assert_eq!(px(&split, 8, 8), [0, 0, 255, 255]);
        assert_eq!(px(&split, 7, 8), [255, 0, 0, 255]);

        // Mirror-repeat keeps a 1px edge stripe subtle instead of repeating it
        // across the entire exterior half of the kernel (which would drive `r`
        // below 128 at `x = 0`).
        let stripe = RectF::new(0.0, 0.0, 1.0, 16.0);
        let white = Color::rgba(255, 255, 255, 255);
        let mut mirror_pass = render_pass(4, full, vec![], vec![]);
        mirror_pass.backdrop_filters = vec![FilterOperation::Blur {
            sigma: Vector2dF::new(4.0, 0.0),
        }];
        mirror_pass.backdrop_filter_bounds = Some(RRectF::from_rect(full));
        let mirrored = draw_passes(
            &mut renderer,
            size,
            vec![
                mirror_pass,
                render_pass(
                    1,
                    full,
                    vec![SharedQuadState::default()],
                    vec![draws(4, full, 0), solid(blue, stripe), solid(white, full)],
                ),
            ],
        );
        let edge_px = px(&mirrored, 0, 8);
        assert!(edge_px[0] > 180 && edge_px[2] == 255, "{edge_px:?}");
        renderer.shutdown();
    }

    /// When a render pass sets both `backdrop_filters` and `filters`, `filters`
    /// runs after the filtered backdrop and foreground have composited.
    #[test]
    fn backdrop_plus_pass_filter_filters_composite() {
        let _gpu = gpu();
        let size = Size::new(16, 16);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let full = RectF::new(0.0, 0.0, 16.0, 16.0);
        let box_rect = RectF::new(4.0, 4.0, 8.0, 8.0);
        let fg_left = RectF::new(4.0, 4.0, 4.0, 8.0);
        let mut pass = render_pass(
            2,
            box_rect,
            vec![SharedQuadState::default()],
            vec![solid(Color::rgba(0, 0, 255, 255), fg_left)],
        );
        pass.backdrop_filters = vec![FilterOperation::Blur {
            sigma: Vector2dF::new(2.0, 2.0),
        }];
        pass.backdrop_filter_bounds = Some(RRectF::from_rect(box_rect));
        pass.filters = vec![invert_filter()];
        let out = draw_passes(
            &mut renderer,
            size,
            vec![
                pass,
                render_pass(
                    1,
                    full,
                    vec![SharedQuadState::default()],
                    vec![draws(2, box_rect, 0), solid(RED, full)],
                ),
            ],
        );
        // Red backdrop blurred inside `box_rect` and opaque blue foreground on
        // the left half are each inverted once after compositing.
        assert_eq!(px(&out, 10, 8), [0, 255, 255, 255]);
        assert_eq!(px(&out, 5, 8), [255, 255, 0, 255]);
        assert_eq!(px(&out, 1, 1), [255, 0, 0, 255]);
        renderer.shutdown();
    }

    /// Pass-local `backdrop_filter_bounds` clips to rounded corners, leaves
    /// overflowing child foreground visible without enlarging the filtered
    /// region, and rotates cleanly with `quad_to_target_transform`.
    #[test]
    fn backdrop_bounds_clips_rounded_overflow_and_rotation() {
        let _gpu = gpu();
        let size = Size::new(24, 24);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let full = RectF::new(0.0, 0.0, 24.0, 24.0);
        let child_rect = RectF::new(2.0, 2.0, 18.0, 18.0);
        let bounds = RRectF::uniform(RectF::new(2.0, 2.0, 12.0, 12.0), 5.0);
        let green = Color::rgba(0, 255, 0, 255);
        let overflow = RectF::new(15.0, 15.0, 4.0, 4.0);
        let mut child = render_pass(
            2,
            child_rect,
            vec![SharedQuadState::default()],
            vec![solid(green, overflow)],
        );
        child.backdrop_filters = vec![invert_filter()];
        child.backdrop_filter_bounds = Some(bounds);
        let copy = draw_passes(
            &mut renderer,
            size,
            vec![
                child,
                render_pass(
                    1,
                    full,
                    vec![SharedQuadState::default()],
                    vec![draws(2, child_rect, 0), solid(RED, full)],
                ),
            ],
        );
        // Inside rounded bounds: inverted red -> cyan.
        assert_eq!(px(&copy, 8, 8), [0, 255, 255, 255]);
        // Corner cut off by radius 5: stays red.
        assert_eq!(px(&copy, 2, 2), [255, 0, 0, 255]);
        // Outside bounds, inside child_rect without foreground: stays red.
        assert_eq!(px(&copy, 16, 4), [255, 0, 0, 255]);
        // Overflowing child foreground still draws green.
        assert_eq!(px(&copy, 17, 17), [0, 255, 0, 255]);

        // Rotated 45 degrees centered around (12, 12).
        let local = RectF::new(0.0, 0.0, 10.0, 10.0);
        let mut rot_child = render_pass(3, local, vec![], vec![]);
        rot_child.backdrop_filters = vec![invert_filter()];
        rot_child.backdrop_filter_bounds = Some(RRectF::uniform(local, 2.0));
        let rot_sqs = SharedQuadState {
            quad_to_target_transform: Transform::translate(12.0, 12.0)
                .then(&Transform::rotate(45.0))
                .then(&Transform::translate(-5.0, -5.0)),
            ..SharedQuadState::default()
        };
        let rotated = draw_passes(
            &mut renderer,
            size,
            vec![
                rot_child,
                render_pass(
                    1,
                    full,
                    vec![SharedQuadState::default(), rot_sqs],
                    vec![draws(3, local, 1), solid(RED, full)],
                ),
            ],
        );
        assert_eq!(px(&rotated, 12, 12), [0, 255, 255, 255]);
        assert_eq!(px(&rotated, 7, 7), [255, 0, 0, 255]);
        renderer.shutdown();
    }

    /// With `0 < opacity < 1`, the filtered backdrop and child foreground are
    /// composited at full opacity first and then faded together once; `opacity
    /// == 0` leaves the backdrop completely untouched.
    #[test]
    fn backdrop_opacity_modulates_grouped_backdrop_and_foreground_once() {
        let _gpu = gpu();
        let size = Size::new(16, 16);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let full = RectF::new(0.0, 0.0, 16.0, 16.0);
        let box_rect = RectF::new(4.0, 4.0, 8.0, 8.0);
        let half_red = Color::rgba(255, 0, 0, 128);
        let black = Color::rgba(0, 0, 0, 255);
        let render_at = |renderer: &mut WgpuRenderer, opacity: f32| {
            let mut child = render_pass(
                2,
                box_rect,
                vec![SharedQuadState::default()],
                vec![solid(half_red, box_rect)],
            );
            child.backdrop_filters = vec![invert_filter()];
            child.backdrop_filter_bounds = Some(RRectF::from_rect(box_rect));
            let sqs = SharedQuadState {
                opacity,
                ..SharedQuadState::default()
            };
            draw_passes(
                renderer,
                size,
                vec![
                    child,
                    render_pass(
                        1,
                        full,
                        vec![SharedQuadState::default(), sqs],
                        vec![draws(2, box_rect, 1), solid(black, full)],
                    ),
                ],
            )
        };
        let zero = render_at(&mut renderer, 0.0);
        assert_eq!(renderer.filter_textures.made, 0);
        assert_eq!(px(&zero, 8, 8), [0, 0, 0, 255]);
        let half = render_at(&mut renderer, 0.5);
        // Grouped: F = white (1,1,1,1), fg = ~0.5 red over F -> (1, 0.5, 0.5, 1),
        // then 0.5 over black -> ~(128, 64, 64, 255). Separate blending would
        // yield ~(159, 96, 96, 255).
        let [r, g, b, a] = px(&half, 8, 8);
        assert!(
            r.abs_diff(128) <= 3 && g.abs_diff(64) <= 3 && b.abs_diff(64) <= 3 && a == 255,
            "got {:?}",
            [r, g, b, a]
        );
        renderer.shutdown();
    }

    /// A frame of three passes: `mask`, `child` masked by it, and the root,
    /// red under `child`'s quad of `rect` in `state`.
    fn draw_masked(
        renderer: &mut WgpuRenderer,
        mask: CompositorRenderPass,
        mut child: CompositorRenderPass,
        rect: RectF,
        state: SharedQuadState,
    ) -> CopyOutputResult {
        let size = renderer.output().size();
        let full = RectF::new(0.0, 0.0, size.width as f32, size.height as f32);
        child.backdrop_mask = Some(mask.id);
        let quads = vec![draws(child.id.0, rect, 1), solid(RED, full)];
        let states = vec![SharedQuadState::default(), state];
        let root = render_pass(1, full, states, quads);
        draw_passes(renderer, size, vec![mask, child, root])
    }

    /// A pass's mask keeps of the backdrop it filtered, with what it drew over
    /// that, as much as it covers, once: nothing where it is clear or past
    /// it. The quad's opacity is on what is kept.
    #[test]
    fn a_backdrop_mask_is_over_the_backdrop_and_what_is_over_it() {
        let _gpu = gpu();
        let size = Size::new(16, 16);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let blue = Color::rgb(0, 0, 255);
        let area = RectF::new(4.0, 4.0, 8.0, 8.0);
        let plain = || vec![SharedQuadState::default()];
        // All of it in the first two rows, half in the next two, none in the
        // next two, and it ends there.
        let mask = || {
            let quads = vec![
                solid(Color::BLACK, RectF::new(4.0, 4.0, 8.0, 2.0)),
                solid(Color::rgba(0, 0, 0, 128), RectF::new(4.0, 6.0, 8.0, 2.0)),
            ];
            render_pass(2, RectF::new(4.0, 4.0, 8.0, 6.0), plain(), quads)
        };
        // What is behind made cyan, blue over the left half.
        let mut child = render_pass(
            3,
            area,
            plain(),
            vec![solid(blue, RectF::new(4.0, 4.0, 4.0, 8.0))],
        );
        child.backdrop_filters = vec![invert_filter()];
        child.backdrop_filter_bounds = Some(RRectF::from_rect(area));
        let near = |got: [u8; 4], wanted: [u8; 4]| {
            let close = got.iter().zip(wanted).all(|(a, b)| a.abs_diff(b) <= 2);
            assert!(close, "{got:?} is not {wanted:?}");
        };
        let red = [255, 0, 0, 255];
        let state = SharedQuadState::default();
        let copy = draw_masked(&mut renderer, mask(), child.clone(), area, state);
        for (y, over_blue, over_cyan) in [
            (4, [0, 0, 255, 255], [0, 255, 255, 255]),
            (7, [127, 0, 128, 255], [127, 128, 128, 255]),
            (8, red, red),
            (11, red, red),
        ] {
            near(px(&copy, 5, y), over_blue);
            near(px(&copy, 10, y), over_cyan);
        }
        assert_eq!(px(&copy, 2, 5), red);

        let half = SharedQuadState {
            opacity: 0.5,
            ..state
        };
        let copy = draw_masked(&mut renderer, mask(), child.clone(), area, half);
        near(px(&copy, 5, 4), [127, 0, 128, 255]);
        near(px(&copy, 10, 7), [191, 64, 64, 255]);
        near(px(&copy, 10, 11), red);

        // It masks what is drawn without a backdrop too.
        child.backdrop_filters.clear();
        let copy = draw_masked(&mut renderer, mask(), child.clone(), area, state);
        near(px(&copy, 5, 4), [0, 0, 255, 255]);
        near(px(&copy, 5, 7), [127, 0, 128, 255]);
        near(px(&copy, 5, 11), red);
        near(px(&copy, 10, 4), red);

        // One that isn't drawn masks all of it away.
        let none = render_pass(2, RectF::default(), plain(), vec![]);
        let copy = draw_masked(&mut renderer, none, child, area, state);
        near(px(&copy, 5, 4), red);
        renderer.shutdown();
    }

    /// A pass's mask is after its filters: what they spread is cut to it, and
    /// its edge isn't blurred. It turns with the pass.
    #[test]
    fn a_backdrop_mask_is_after_the_filters_and_turns_with_the_pass() {
        let _gpu = gpu();
        let size = Size::new(32, 32);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let plain = || vec![SharedQuadState::default()];
        let red = [255, 0, 0, 255];
        let blue = Color::rgb(0, 0, 255);
        let masks = |rect: RectF| render_pass(2, rect, plain(), vec![solid(Color::BLACK, rect)]);
        // Blue as big as the page, blurred: the same in the middle.
        let all = RectF::new(0.0, 0.0, 32.0, 32.0);
        let mut child = render_pass(3, all, plain(), vec![solid(blue, all)]);
        child.backdrop_filters = vec![invert_filter()];
        child.backdrop_filter_bounds = Some(RRectF::from_rect(all));
        child.filters = vec![FilterOperation::Blur {
            sigma: Vector2dF::new(2.0, 2.0),
        }];
        let mask = masks(RectF::new(12.0, 12.0, 8.0, 8.0));
        let state = SharedQuadState::default();
        let copy = draw_masked(&mut renderer, mask, child, all, state);
        assert_eq!(px(&copy, 12, 16), [0, 0, 255, 255]);
        assert_eq!(px(&copy, 11, 16), red);

        // A square turned to stand on its corner.
        let local = RectF::new(0.0, 0.0, 16.0, 16.0);
        let mut child = render_pass(3, local, plain(), vec![]);
        child.backdrop_filters = vec![invert_filter()];
        child.backdrop_filter_bounds = Some(RRectF::from_rect(local));
        let turned = SharedQuadState {
            quad_to_target_transform: Transform::translate(16.0, 16.0)
                .then(&Transform::rotate(45.0))
                .then(&Transform::translate(-8.0, -8.0)),
            ..state
        };
        // Its left half: up to the left of the page's middle.
        let mask = masks(RectF::new(0.0, 0.0, 8.0, 16.0));
        let copy = draw_masked(&mut renderer, mask, child, local, turned);
        assert_eq!(px(&copy, 12, 16), [0, 255, 255, 255]);
        assert_eq!(px(&copy, 15, 9), [0, 255, 255, 255]);
        assert_eq!(px(&copy, 20, 16), red);
        assert_eq!(px(&copy, 17, 24), red);
        assert_eq!(px(&copy, 5, 5), red);
        renderer.shutdown();
    }

    /// What a pass draws past the backdrop it filters goes through its
    /// filters and its mask, where none of that backdrop is seen too.
    #[test]
    fn a_pass_is_filtered_and_masked_with_its_backdrop_out_of_sight() {
        let _gpu = gpu();
        let size = Size::new(16, 16);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let plain = || vec![SharedQuadState::default()];
        // The backdrop is above the page.
        let area = RectF::new(0.0, -8.0, 16.0, 24.0);
        let mut child = render_pass(3, area, plain(), vec![solid(Color::rgb(0, 0, 255), area)]);
        child.backdrop_filters = vec![invert_filter()];
        child.backdrop_filter_bounds = Some(RRectF::from_rect(RectF::new(0.0, -8.0, 16.0, 8.0)));
        child.filters = vec![invert_filter()];
        let rect = RectF::new(0.0, -8.0, 8.0, 24.0);
        let mask = render_pass(2, rect, plain(), vec![solid(Color::BLACK, rect)]);
        let state = SharedQuadState::default();
        let copy = draw_masked(&mut renderer, mask, child.clone(), area, state);
        assert_eq!(px(&copy, 4, 8), [255, 255, 0, 255]);
        assert_eq!(px(&copy, 12, 8), [255, 0, 0, 255]);

        // Nor is what is under neither.
        let rect = RectF::new(0.0, -8.0, 16.0, 8.0);
        let mask = render_pass(2, rect, plain(), vec![solid(Color::BLACK, rect)]);
        let copy = draw_masked(&mut renderer, mask, child, area, state);
        assert_eq!(px(&copy, 4, 8), [255, 0, 0, 255]);
        renderer.shutdown();
    }

    /// Parent `rounded_clip` intersects with pass-local
    /// `backdrop_filter_bounds`; degenerate bounds are safe no-ops and
    /// negative/overlapping radii normalize cleanly.
    #[test]
    fn backdrop_outer_rounded_clip_and_degenerate_bounds() {
        assert!(sanitize_rrect(RRectF::from_rect(RectF::new(0.0, 0.0, 0.0, 4.0))).is_none());
        assert!(sanitize_rrect(RRectF::from_rect(RectF::new(f32::NAN, 0.0, 4.0, 4.0))).is_none());
        let mut weird = RRectF {
            rect: RectF::new(0.0, 0.0, 10.0, 10.0),
            radii: [gfx::SizeF::new(10.0, 10.0); 4],
        };
        weird.radii[0].width = -3.0;
        let clean = sanitize_rrect(weird).unwrap();
        assert_eq!(clean.radii[0].width, 0.0);
        assert!((clean.radii[1].width - 5.0).abs() < 1e-4);

        let _gpu = gpu();
        let size = Size::new(16, 16);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let full = RectF::new(0.0, 0.0, 16.0, 16.0);
        let mut child = render_pass(2, full, vec![], vec![]);
        child.backdrop_filters = vec![invert_filter()];
        child.backdrop_filter_bounds = Some(RRectF::from_rect(full));
        let outer = SharedQuadState {
            rounded_clip: Some(RRectF::uniform(full, 6.0)),
            ..SharedQuadState::default()
        };
        let clipped = draw_passes(
            &mut renderer,
            size,
            vec![
                child,
                render_pass(
                    1,
                    full,
                    vec![SharedQuadState::default(), outer],
                    vec![draws(2, full, 1), solid(RED, full)],
                ),
            ],
        );
        assert_eq!(px(&clipped, 8, 8), [0, 255, 255, 255]);
        assert_eq!(px(&clipped, 0, 0), [255, 0, 0, 255]);

        // Missing bounds act as a no-op.
        let mut no_bounds = render_pass(3, full, vec![], vec![]);
        no_bounds.backdrop_filters = vec![invert_filter()];
        no_bounds.backdrop_filter_bounds = None;
        let untouched = draw_passes(
            &mut renderer,
            size,
            vec![
                no_bounds,
                render_pass(
                    1,
                    full,
                    vec![SharedQuadState::default()],
                    vec![draws(3, full, 0), solid(RED, full)],
                ),
            ],
        );
        assert_eq!(px(&untouched, 8, 8), [255, 0, 0, 255]);
        renderer.shutdown();
    }

    /// A backdrop quad drawn as the pass's very first step clears the target
    /// before copying, and snapshots of a shrunk pooled parent pass clamp to
    /// its valid `content_size` rather than transparent slack pixels.
    #[test]
    fn backdrop_clears_first_and_clamps_reused_parent_pass() {
        let _gpu = gpu();
        let size = Size::new(32, 32);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let box_rect = RectF::new(2.0, 2.0, 8.0, 8.0);
        let mut child = render_pass(2, box_rect, vec![], vec![]);
        child.backdrop_filters = vec![invert_filter()];
        child.backdrop_filter_bounds = Some(RRectF::from_rect(box_rect));
        let mut frame = of_passes(
            size,
            vec![
                child,
                render_pass(
                    1,
                    RectF::new(0.0, 0.0, 32.0, 32.0),
                    vec![SharedQuadState::default()],
                    vec![draws(2, box_rect, 0)],
                ),
            ],
        );
        frame.background_color = Color::BLACK;
        let first = renderer.draw(&frame, true).unwrap().unwrap();
        assert_eq!(px(&first, 5, 5), [255, 255, 255, 255]);

        // Allocate parent pass 10 at 32x32, then shrink it to 12x12 so its
        // pooled backing texture keeps transparent slack for x >= 12.
        let big = RectF::new(0.0, 0.0, 32.0, 32.0);
        let _ = draw_passes(
            &mut renderer,
            size,
            vec![
                render_pass(
                    10,
                    big,
                    vec![SharedQuadState::default()],
                    vec![solid(RED, big)],
                ),
                render_pass(
                    1,
                    big,
                    vec![SharedQuadState::default()],
                    vec![draws(10, big, 0)],
                ),
            ],
        );
        let small = RectF::new(0.0, 0.0, 12.0, 12.0);
        let edge = RectF::new(4.0, 0.0, 8.0, 12.0);
        let mut inner = render_pass(11, edge, vec![], vec![]);
        inner.backdrop_filters = vec![
            FilterOperation::Blur {
                sigma: Vector2dF::new(3.0, 3.0),
            },
            invert_filter(),
        ];
        inner.backdrop_filter_bounds = Some(RRectF::from_rect(edge));
        let shrunk = draw_passes(
            &mut renderer,
            size,
            vec![
                inner,
                render_pass(
                    10,
                    small,
                    vec![SharedQuadState::default()],
                    vec![draws(11, edge, 0), solid(RED, small)],
                ),
                render_pass(
                    1,
                    big,
                    vec![SharedQuadState::default()],
                    vec![draws(10, small, 0)],
                ),
            ],
        );
        assert_eq!(px(&shrunk, 11, 6), [0, 255, 255, 255]);
        renderer.shutdown();
    }

    /// Root passes whose output format differs from `RENDER_PASS_FORMAT` or
    /// lacks `COPY_SRC` detour through an offscreen `RENDER_PASS_FORMAT`
    /// target when directly drawing a backdrop filter.
    #[test]
    fn backdrop_root_offscreen_fallback_handles_bgra_output() {
        let size = Size::new(16, 16);
        let rw = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC;
        assert!(!root_needs_offscreen(
            false,
            size,
            wgpu::TextureFormat::Bgra8Unorm,
            wgpu::TextureUsages::RENDER_ATTACHMENT
        ));
        assert!(root_needs_offscreen(
            true,
            size,
            RENDER_PASS_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT
        ));
        assert!(root_needs_offscreen(
            true,
            size,
            wgpu::TextureFormat::Bgra8Unorm,
            rw
        ));
        assert!(!root_needs_offscreen(true, size, RENDER_PASS_FORMAT, rw));

        let _gpu = gpu();
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let bgra = Texture::new(
            &renderer.context.device,
            Kind::Window,
            "bgra test output",
            size,
            wgpu::TextureFormat::Bgra8Unorm,
            rw,
        );
        renderer.output = Some(Output::Offscreen { texture: bgra });
        let full = RectF::new(0.0, 0.0, 16.0, 16.0);
        let box_rect = RectF::new(4.0, 4.0, 8.0, 8.0);
        let mut child = render_pass(2, box_rect, vec![], vec![]);
        child.backdrop_filters = vec![invert_filter()];
        child.backdrop_filter_bounds = Some(RRectF::from_rect(box_rect));
        let copy = draw_passes(
            &mut renderer,
            size,
            vec![
                child,
                render_pass(
                    1,
                    full,
                    vec![SharedQuadState::default()],
                    vec![draws(2, box_rect, 0), solid(RED, full)],
                ),
            ],
        );
        // `Readback` converts BGRA8 to RGBA8; `made == 2` confirms both the
        // offscreen root target and the backdrop snapshot were allocated.
        assert_eq!(renderer.filter_textures.made, 2);
        assert_eq!(px(&copy, 2, 2), [255, 0, 0, 255]);
        assert_eq!(px(&copy, 8, 8), [0, 255, 255, 255]);
        renderer.shutdown();
    }

    #[test]
    fn project_quad_clips_near_plane_to_3_4_5_vertices_and_handles_scale_z_zero() {
        let rect = RectF::new(-40.0, -40.0, 80.0, 80.0);
        let tilt = Transform::rotate_x(45.0).then(&Transform::rotate_y(45.0));

        // 1 corner behind camera -> 5-vertex clipped pentagon.
        let clip_one = Transform::perspective(35.0).then(&tilt);
        let (poly5, n5) = project_quad(rect, &clip_one, Some(rect)).expect("pentagon");
        assert_eq!(n5, 5);
        assert!(poly5.iter().take(n5).all(|v| v.w >= NEAR_W_EPS));

        // 2 corners behind camera -> 4-vertex clipped quad.
        let clip_two = Transform::perspective(35.0)
            .then(&Transform::translate_3d(0.0, 0.0, 30.0))
            .then(&tilt);
        let (poly4, n4) = project_quad(rect, &clip_two, None).expect("clipped quad");
        assert_eq!(n4, 4);
        assert!(poly4.iter().take(n4).all(|v| v.w >= NEAR_W_EPS));

        // 3 corners behind camera -> 3-vertex clipped triangle.
        let clip_three = Transform::perspective(35.0)
            .then(&Transform::translate_3d(0.0, 0.0, 50.0))
            .then(&tilt);
        let (poly3, n3) = project_quad(rect, &clip_three, None).expect("clipped triangle");
        assert_eq!(n3, 3);
        assert!(poly3.iter().take(n3).all(|v| v.w >= NEAR_W_EPS));

        // All 4 corners behind camera -> discarded.
        let all_behind =
            Transform::perspective(100.0).then(&Transform::translate_3d(0.0, 0.0, 200.0));
        assert!(project_quad(rect, &all_behind, None).is_none());

        // Non-invertible `scaleZ(0)` and edge-on `rotateY(90deg)` are both discarded
        // per CSS Transforms 1 §5 & 2 §2.
        assert!(project_quad(rect, &Transform::scale_3d(1.0, 1.0, 0.0), None).is_none());
        assert!(project_quad(rect, &Transform::rotate_y(90.0), None).is_none());
    }

    /// Perspective trapezoid shape, per-edge AA, and hardware perspective-correct
    /// UV interpolation (distinguishing true 4x4 homogeneous clip positions from
    /// broken affine UV interpolation).
    #[test]
    fn perspective_quad_renders_trapezoid_with_perspective_correct_uv_and_aa() {
        let _gpu = gpu();
        let size = Size::new(64, 64);
        let tex_size = Size::new(4, 1);
        // Left half (u < 0.5) red, right half (u > 0.5) green.
        let pixels: Vec<u8> = [
            [255, 0, 0, 255],
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 255, 0, 255],
        ]
        .into_iter()
        .flatten()
        .collect();
        let rect = RectF::new(-20.0, -10.0, 40.0, 20.0);
        let persp = Transform::translate(32.0, 32.0)
            .then(&Transform::perspective(40.0))
            .then(&Transform::rotate_y(60.0));
        let mut f = frame(
            size,
            turned(persp, Some(rect)),
            vec![DrawQuad {
                rect,
                shared_quad_state: 0,
                material: Material::Texture {
                    resource_id: ResourceId(1),
                    tex_coord_rect: RectF::new(0.0, 0.0, 4.0, 1.0),
                    nearest_neighbor: true,
                },
            }],
        );
        f.resource_list.push(TransferableResource {
            id: ResourceId(1),
            size: tex_size,
            format: ResourceFormat::Rgba8Premul,
            shared_image: SharedImage::from_mailbox(Mailbox(91)),
        });
        let mut disp = display(size);
        disp.create_shared_image(SINK, Mailbox(91), tex_size, &pixels);
        disp.flush_shared_images();
        disp.submit_compositor_frame(SINK, LocalSurfaceId::default(), f);
        let copy = draw(&mut disp);

        // Near (left) side is taller than far (right) side: at y = 19 and y = 44,
        // x = 18 is inside (red) while x = 36 is outside (white).
        assert_eq!(px(&copy, 18, 19), [255, 0, 0, 255], "near edge top");
        assert_eq!(px(&copy, 18, 44), [255, 0, 0, 255], "near edge bottom");
        assert_eq!(
            px(&copy, 36, 19),
            [255, 255, 255, 255],
            "far edge top outside"
        );
        assert_eq!(
            px(&copy, 36, 44),
            [255, 255, 255, 255],
            "far edge bottom outside"
        );

        // Perspective-correct UV places the u = 0.5 boundary at x = 32 (not the
        // affine midpoint x ≈ 26.7), so (28, 32) is red and (35, 32) is green.
        assert_eq!(
            px(&copy, 28, 32),
            [255, 0, 0, 255],
            "perspective-correct left half"
        );
        assert_eq!(
            px(&copy, 35, 32),
            [0, 255, 0, 255],
            "perspective-correct right half"
        );

        // Sloped top edge around x = 24 is anti-aliased (intermediate pink pixel
        // between white background and solid red).
        let has_aa = (16..24).any(|y| {
            let p = px(&copy, 24, y);
            p[0] == 255 && p[1] > 10 && p[1] < 245 && p[2] == p[1]
        });
        assert!(has_aa, "sloped perspective edge must be anti-aliased");
    }

    /// Near-plane clipping (`w >= 1e-4`) prevents vertices behind the camera from
    /// flipping across the screen, and discards fully-behind-camera quads.
    #[test]
    fn perspective_quad_clips_behind_camera_without_flipping() {
        let _gpu = gpu();
        let size = Size::new(64, 64);
        let rect = RectF::new(-120.0, -10.0, 140.0, 20.0);
        let crossing = Transform::translate(32.0, 32.0)
            .then(&Transform::perspective(50.0))
            .then(&Transform::rotate_y(60.0));
        let mut disp = display(size);
        disp.submit_compositor_frame(
            SINK,
            LocalSurfaceId::default(),
            frame(size, turned(crossing, None), vec![solid(RED, rect)]),
        );
        let copy = draw(&mut disp);
        // Left extension and center are drawn red; right side beyond x = 39.4 stays white
        // (an unclipped w < 0 corner would flip to x ≈ +87 and paint x = 50 red).
        assert_eq!(px(&copy, 5, 32), [255, 0, 0, 255]);
        assert_eq!(px(&copy, 32, 32), [255, 0, 0, 255]);
        assert_eq!(px(&copy, 50, 32), [255, 255, 255, 255]);

        // Fully behind camera: draws nothing, canvas stays white.
        let behind = Transform::translate(32.0, 32.0)
            .then(&Transform::perspective(50.0))
            .then(&Transform::translate_3d(0.0, 0.0, 100.0));
        disp.submit_compositor_frame(
            SINK,
            LocalSurfaceId::default(),
            frame(
                size,
                turned(behind, None),
                vec![solid(RED, RectF::new(-20.0, -20.0, 40.0, 40.0))],
            ),
        );
        let empty = draw(&mut disp);
        assert_eq!(px(&empty, 32, 32), [255, 255, 255, 255]);
    }

    /// Backdrop-filter under 3D perspective uses linear screen UV and
    /// perspective-correct local coordinates.
    #[test]
    fn perspective_backdrop_filter_inverts_trapezoid_cleanly() {
        let _gpu = gpu();
        let size = Size::new(64, 64);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let full = RectF::new(0.0, 0.0, 64.0, 64.0);
        let left_half = RectF::new(0.0, 0.0, 32.0, 64.0);
        let right_half = RectF::new(32.0, 0.0, 32.0, 64.0);
        let local = RectF::new(-20.0, -10.0, 40.0, 20.0);
        let mut child = render_pass(2, local, vec![], vec![]);
        child.backdrop_filters = vec![invert_filter()];
        // Rounded bounds test perspective-correct `local` interpolation as well.
        child.backdrop_filter_bounds = Some(RRectF {
            rect: local,
            radii: [SizeF::new(4.0, 4.0); 4],
        });
        let persp = Transform::translate(32.0, 32.0)
            .then(&Transform::perspective(40.0))
            .then(&Transform::rotate_y(60.0));
        let copy = draw_passes(
            &mut renderer,
            size,
            vec![
                child,
                render_pass(
                    1,
                    full,
                    vec![SharedQuadState::default(), turned(persp, None)],
                    vec![
                        draws(2, local, 1),
                        solid(RED, left_half),
                        solid(BLUE, right_half),
                    ],
                ),
            ],
        );
        // Left of x=32 is red -> inverted to cyan; right of x=32 is blue -> inverted to yellow.
        // Screen-space linear `uv` must keep the red/blue seam aligned at x = 32 (not shifted by w).
        assert_eq!(px(&copy, 18, 22), [0, 255, 255, 255]);
        assert_eq!(px(&copy, 30, 32), [0, 255, 255, 255]);
        assert_eq!(px(&copy, 34, 32), [255, 255, 0, 255]);
        // Far side top outside trapezoid: stays blue [0, 0, 255, 255].
        assert_eq!(px(&copy, 36, 19), [0, 0, 255, 255]);
        renderer.shutdown();
    }

    /// Two intersecting opaque 3D planes in the same sorting context split
    /// cleanly along their intersection line with zero hairline gap and keep
    /// per-edge AA on original outer edges.
    #[test]
    fn bsp_intersecting_x_planes_split_seamlessly_and_preserve_outer_aa() {
        let _gpu = gpu();
        let size = Size::new(96, 96);
        let rect = RectF::new(-30.0, -20.0, 60.0, 40.0);
        let tilt = |deg: f64| {
            Transform::translate(48.0, 48.0)
                .then(&Transform::perspective(300.0))
                .then(&Transform::rotate_y(deg))
        };
        let red_sqs = SharedQuadState {
            quad_to_target_transform: tilt(45.0),
            quad_layer_rect: Some(rect),
            sorting_context_id: 1,
            ..SharedQuadState::default()
        };
        let green_sqs = SharedQuadState {
            quad_to_target_transform: tilt(-45.0),
            quad_layer_rect: Some(rect),
            sorting_context_id: 1,
            ..SharedQuadState::default()
        };
        let green = Color::rgb(0, 255, 0);
        // Submit red first (front in paint order), green second: on the right
        // side (x > 48), green is closer in 3D and must occlude red!
        let f = frame_of(
            size,
            vec![(red_sqs, solid(RED, rect)), (green_sqs, solid(green, rect))],
        );
        let mut disp = display(size);
        disp.submit_compositor_frame(SINK, LocalSurfaceId::default(), f);
        let copy = draw(&mut disp);

        // Left half: red (+45deg) is in front; right half: green (-45deg) is in front.
        assert_eq!(px(&copy, 34, 48), [255, 0, 0, 255], "left half red");
        assert_eq!(px(&copy, 62, 48), [0, 255, 0, 255], "right half green");

        // Seamless split across x = 46..=50: zero white background bleed through the cut.
        for x in 46..=50 {
            let p = px(&copy, x, 48);
            assert_eq!(
                p[2], 0,
                "unexpected background blue bleed at seam x={x}: {p:?}"
            );
            assert!(
                u16::from(p[0]) + u16::from(p[1]) >= 250,
                "dark/gap pixel at BSP seam x={x}: {p:?}"
            );
        }

        // Original sloped outer top edge of the red half keeps per-edge AA.
        let has_outer_aa = (20..36).any(|y| {
            let p = px(&copy, 34, y);
            p[0] == 255 && p[1] > 10 && p[1] < 245 && p[2] == p[1]
        });
        assert!(
            has_outer_aa,
            "original outer edge must remain anti-aliased after BSP split"
        );
    }

    /// Two intersecting semi-transparent 3D planes blend back-to-front cleanly
    /// on both sides of the intersection (impossible with a plain GPU depth buffer).
    #[test]
    fn bsp_semitransparent_intersecting_planes_blend_back_to_front_accurately() {
        let _gpu = gpu();
        let size = Size::new(96, 96);
        let rect = RectF::new(-30.0, -20.0, 60.0, 40.0);
        let tilt = |deg: f64| {
            Transform::translate(48.0, 48.0)
                .then(&Transform::perspective(300.0))
                .then(&Transform::rotate_y(deg))
        };
        let red_sqs = SharedQuadState {
            quad_to_target_transform: tilt(45.0),
            opacity: 0.5,
            sorting_context_id: 1,
            ..SharedQuadState::default()
        };
        let blue_sqs = SharedQuadState {
            quad_to_target_transform: tilt(-45.0),
            opacity: 0.5,
            sorting_context_id: 1,
            ..SharedQuadState::default()
        };
        let f = frame_of(
            size,
            vec![(red_sqs, solid(RED, rect)), (blue_sqs, solid(BLUE, rect))],
        );
        let mut disp = display(size);
        disp.submit_compositor_frame(SINK, LocalSurfaceId::default(), f);
        let copy = draw(&mut disp);

        // Left side: 50% red over 50% blue over white -> ~(191, 64, 128).
        let left = px(&copy, 38, 48);
        assert!(
            (i16::from(left[0]) - 191).abs() <= 4
                && (i16::from(left[1]) - 64).abs() <= 4
                && (i16::from(left[2]) - 128).abs() <= 4,
            "left blend mismatch: {left:?}"
        );
        // Right side: 50% blue over 50% red over white -> ~(128, 64, 191).
        let right = px(&copy, 58, 48);
        assert!(
            (i16::from(right[0]) - 128).abs() <= 4
                && (i16::from(right[1]) - 64).abs() <= 4
                && (i16::from(right[2]) - 191).abs() <= 4,
            "right blend mismatch: {right:?}"
        );
    }

    /// A 3D rotated cube submitted in reverse paint order sorts all faces by
    /// 3D depth, and a textured card split by an intersecting plane retains
    /// perspective-correct UV coordinates across both halves.
    #[test]
    fn bsp_3d_cube_and_split_textured_plane_render_accurately() {
        let _gpu = gpu();
        let size = Size::new(96, 96);
        let face = RectF::new(-20.0, -20.0, 40.0, 40.0);
        let view = Transform::translate(48.0, 48.0)
            .then(&Transform::perspective(300.0))
            .then(&Transform::rotate_x(-25.0))
            .then(&Transform::rotate_y(-30.0));
        let face_sqs = |tf: Transform| SharedQuadState {
            quad_to_target_transform: view.then(&tf),
            sorting_context_id: 1,
            ..SharedQuadState::default()
        };
        let back_tf = Transform::translate_3d(0.0, 0.0, -20.0);
        let front_tf = Transform::translate_3d(0.0, 0.0, 20.0);
        let right_tf = Transform::translate_3d(20.0, 0.0, 0.0).then(&Transform::rotate_y(90.0));
        let top_tf = Transform::translate_3d(0.0, -20.0, 0.0).then(&Transform::rotate_x(90.0));
        let green = Color::rgb(0, 255, 0);
        let yellow = Color::rgba(255, 255, 0, 255);
        // Put the back face FIRST in front-to-back quad_list so naive paint order
        // would paint yellow over the entire cube.
        let cube = frame_of(
            size,
            vec![
                (face_sqs(back_tf), solid(yellow, face)),
                (face_sqs(right_tf), solid(green, face)),
                (face_sqs(top_tf), solid(BLUE, face)),
                (face_sqs(front_tf), solid(RED, face)),
            ],
        );
        let mut disp = display(size);
        disp.submit_compositor_frame(SINK, LocalSurfaceId::default(), cube);
        let copy = draw(&mut disp);

        let sample_center = |tf: Transform| {
            let p = view.then(&tf).map_point_2d(PointF::new(0.0, 0.0)).unwrap();
            px(&copy, p.x.round() as u32, p.y.round() as u32)
        };
        assert_eq!(sample_center(front_tf), [255, 0, 0, 255], "front face red");
        assert_eq!(
            sample_center(right_tf),
            [0, 255, 0, 255],
            "right face green"
        );
        assert_eq!(sample_center(top_tf), [0, 0, 255, 255], "top face blue");

        // Now intersect a textured card (left half red, right half blue) tilted +45deg
        // with a narrow horizontal green bar tilted -45deg across y in [-6, +6].
        let tex_size = Size::new(4, 1);
        let pixels: Vec<u8> = [
            [255, 0, 0, 255],
            [255, 0, 0, 255],
            [0, 0, 255, 255],
            [0, 0, 255, 255],
        ]
        .into_iter()
        .flatten()
        .collect();
        let card_rect = RectF::new(-24.0, -20.0, 48.0, 40.0);
        let bar_rect = RectF::new(-24.0, -6.0, 48.0, 12.0);
        let card_sqs = SharedQuadState {
            quad_to_target_transform: Transform::translate(48.0, 48.0)
                .then(&Transform::perspective(200.0))
                .then(&Transform::rotate_y(45.0)),
            sorting_context_id: 2,
            ..SharedQuadState::default()
        };
        let bar_sqs = SharedQuadState {
            quad_to_target_transform: Transform::translate(48.0, 48.0)
                .then(&Transform::perspective(200.0))
                .then(&Transform::rotate_y(-45.0)),
            sorting_context_id: 2,
            ..SharedQuadState::default()
        };
        let mut tex_frame = frame_of(
            size,
            vec![
                (
                    card_sqs,
                    DrawQuad {
                        rect: card_rect,
                        shared_quad_state: 0,
                        material: Material::Texture {
                            resource_id: ResourceId(1),
                            tex_coord_rect: RectF::new(0.0, 0.0, 4.0, 1.0),
                            nearest_neighbor: true,
                        },
                    },
                ),
                (bar_sqs, solid(green, bar_rect)),
            ],
        );
        tex_frame.resource_list.push(TransferableResource {
            id: ResourceId(1),
            size: tex_size,
            format: ResourceFormat::Rgba8Premul,
            shared_image: SharedImage::from_mailbox(Mailbox(92)),
        });
        disp.create_shared_image(SINK, Mailbox(92), tex_size, &pixels);
        disp.flush_shared_images();
        disp.submit_compositor_frame(SINK, LocalSurfaceId::default(), tex_frame);
        let tex_copy = draw(&mut disp);

        // Above the bar (y = 34): left of x = 48 is red, right of x = 48 is blue (exact perspective UV).
        assert_eq!(
            px(&tex_copy, 40, 34),
            [255, 0, 0, 255],
            "textured left half"
        );
        assert_eq!(
            px(&tex_copy, 54, 34),
            [0, 0, 255, 255],
            "textured right half"
        );
        // Along y = 48: left of x = 48 card is in front (red), right of x = 48 bar is in front (green).
        assert_eq!(
            px(&tex_copy, 40, 48),
            [255, 0, 0, 255],
            "card front of bar on left"
        );
        assert_eq!(
            px(&tex_copy, 56, 48),
            [0, 255, 0, 255],
            "bar front of card on right"
        );
    }

    /// A `backdrop-filter` quad participating in a 3D sorting context sorts by
    /// 3D depth and splits cleanly when intersected by another 3D plane.
    #[test]
    fn bsp_backdrop_filter_sorts_and_splits_in_3d_context() {
        let _gpu = gpu();
        let size = Size::new(96, 96);
        let mut renderer = WgpuRenderer::offscreen(size, GpuSharedImages::new()).unwrap();
        let full = RectF::new(0.0, 0.0, 96.0, 96.0);
        let rect = RectF::new(-30.0, -20.0, 60.0, 40.0);
        let tilt = |deg: f64| {
            Transform::translate(48.0, 48.0)
                .then(&Transform::perspective(300.0))
                .then(&Transform::rotate_y(deg))
        };
        let mut glass_pass = render_pass(2, rect, vec![], vec![]);
        glass_pass.backdrop_filters = vec![invert_filter()];
        glass_pass.backdrop_filter_bounds = Some(RRectF::from_rect(rect));

        let glass_sqs = SharedQuadState {
            quad_to_target_transform: tilt(-45.0),
            sorting_context_id: 1,
            ..SharedQuadState::default()
        };
        let red_sqs = SharedQuadState {
            quad_to_target_transform: tilt(45.0),
            sorting_context_id: 1,
            ..SharedQuadState::default()
        };
        let copy = draw_passes(
            &mut renderer,
            size,
            vec![
                glass_pass,
                render_pass(
                    1,
                    full,
                    vec![SharedQuadState::default(), glass_sqs, red_sqs],
                    vec![
                        // Glass is listed FIRST (top in paint order), red second, white bg last.
                        draws(2, rect, 1),
                        DrawQuad {
                            rect,
                            shared_quad_state: 2,
                            material: Material::SolidColor { color: RED },
                        },
                        solid(Color::WHITE, full),
                    ],
                ),
            ],
        );
        // Left side (x = 34, y = 48): red (+45deg) is IN FRONT of glass (-45deg) -> solid RED.
        assert_eq!(
            px(&copy, 34, 48),
            [255, 0, 0, 255],
            "red occludes glass on left half"
        );
        // Right side (x = 62, y = 48): glass (-45deg) is IN FRONT of red (+45deg) -> inverts red to CYAN!
        assert_eq!(
            px(&copy, 62, 48),
            [0, 255, 255, 255],
            "glass inverts red behind it on right half"
        );
        renderer.shutdown();
    }
}
