//! What a render pass drew, through its filters (Chromium's `SkiaRenderer`
//! drawing a pass's `cc::FilterOperations` as Skia's image filters): on the
//! GPU, in passes over textures of the pass's texture's size, each from the
//! one before.
//!
//! A blur is drawn as raster's vello_cpu draws one, so the two match
//! (where the compositor draws a layer's filter and where paint draws it
//! into a layer): `vello_common`'s plan, halved with a [1,3,3,1]/8 filter
//! till what is left is a Gaussian of σ ≤ 2 along each axis, blurred with
//! at most 13 taps (read as 7 bilinear ones), and doubled back, each step
//! as vello's GPU filters' shaders draw it, eight bits a channel between
//! the steps as vello_cpu has them. A drop shadow is the alpha moved and
//! colored, blurred, and what was drawn put over it. The color matrices
//! after the last of those (all of them, if there are none; eight at most)
//! are multiplied in by the quad that draws the pass, as it samples it
//! (SkiaRenderer draws a pass whose filters are a color filter with it on
//! the quad's paint); one before is a pass of its own.

use bytemuck::{Pod, Zeroable};
use gfx::{Color, Size, Vector2dF};
use protocol::viz::FilterOperation;
use vello_common::filter::gaussian_blur::{DecimationAxes, GaussianBlur, decimation_levels};
use vello_common::filter_effects::EdgeMode as VelloEdgeMode;

/// How filter sampling resolves texels outside the source texture's bounds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EdgeMode {
    /// Out-of-bounds texels are transparent black (Skia's `kDecal`, CSS `filter`).
    None,
    /// Out-of-bounds texels reflect across `[0, size)` (Skia's `kMirror`, CSS `backdrop-filter`).
    Mirror,
}

use crate::gpu_context::RENDER_PASS_FORMAT;
use crate::rounded_corner::ROUNDED_CLIP_WGSL;
use crate::wgpu_renderer::UploadedResource;

/// A color matrix on a premultiplied color: the color not premultiplied
/// through the rows `m[0..4]`, the last column `m[4]` added, clamped to 0
/// to 1 (each of a list is, so that they can't be multiplied into one
/// before), premultiplied again. The quads' shader and the filters'.
pub(crate) const COLOR_MATRIX_WGSL: &str = r#"
fn color_matrix(c: vec4<f32>, m: array<vec4<f32>, 5>) -> vec4<f32> {
    var color = vec4<f32>(0.0);
    if c.a > 0.0 {
        color = vec4<f32>(c.rgb / c.a, c.a);
    }
    let out = clamp(
        vec4<f32>(dot(m[0], color), dot(m[1], color), dot(m[2], color), dot(m[3], color)) + m[4],
        vec4<f32>(0.0),
        vec4<f32>(1.0),
    );
    return vec4<f32>(out.rgb * out.a, out.a);
}
"#;

/// The most color matrices a quad drawing a pass multiplies in; those of
/// a pass before them are passes of their own. CSS lists rarely have more
/// than a few; each a quad has takes a uniform's 80 bytes.
pub(crate) const MAX_QUAD_MATRICES: usize = 8;

/// The color matrices a quad drawing a pass multiplies in, in the shader:
/// `count.x` of `m`, in order.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct QuadMatrices {
    /// Its `y` and `z`: [`Self::over_backdrop`]'s.
    count: [u32; 4],
    m: [[[f32; 4]; 5]; MAX_QUAD_MATRICES],
}

impl QuadMatrices {
    /// None: what a quad samples as it is.
    pub(crate) const NONE: Self = Self {
        count: [0; 4],
        m: [[[0.0; 4]; 5]; MAX_QUAD_MATRICES],
    };

    /// Those of `filters`, which are color matrices; `None` if there are
    /// none (or too many, which [`quad_matrices_at`] leaves out).
    pub(crate) fn of(filters: &[FilterOperation]) -> Option<Self> {
        if filters.is_empty() || filters.len() > MAX_QUAD_MATRICES {
            return None;
        }
        let mut matrices = Self::NONE;
        for (into, filter) in matrices.m.iter_mut().zip(filters) {
            let FilterOperation::ColorMatrix(m) = filter else {
                return None;
            };
            *into = rows(m);
        }
        #[expect(clippy::cast_possible_truncation, reason = "MAX_QUAD_MATRICES at most")]
        {
            matrices.count[0] = filters.len() as u32;
        }
        Some(matrices)
    }

    /// Those, for a quad that is mixed with what its target has: the
    /// texture that was copied to starts at the target's pixel (`x`, `y`).
    pub(crate) fn over_backdrop(mut self, x: u32, y: u32) -> Self {
        self.count[1] = x;
        self.count[2] = y;
        self
    }
}

/// Where in `filters` the color matrices a quad multiplies in start: past
/// the last filter that isn't one, and past all but the last
/// [`MAX_QUAD_MATRICES`]. Those before are drawn as passes.
pub(crate) fn quad_matrices_at(filters: &[FilterOperation]) -> usize {
    let after_others = filters
        .iter()
        .rposition(|f| !matches!(f, FilterOperation::ColorMatrix(_)))
        .map_or(0, |at| at.saturating_add(1));
    after_others.max(filters.len().saturating_sub(MAX_QUAD_MATRICES))
}

/// A 4×5 matrix, row by row, as the shaders take it: the rows' first four
/// columns, and the last column.
fn rows(m: &[f32; 20]) -> [[f32; 4]; 5] {
    [
        [m[0], m[1], m[2], m[3]],
        [m[5], m[6], m[7], m[8]],
        [m[10], m[11], m[12], m[13]],
        [m[15], m[16], m[17], m[18]],
        [m[4], m[9], m[14], m[19]],
    ]
}

/// The filters' shaders: a triangle over the whole target, and a fragment
/// entry point for each kind of pass. Texels are read where the target's
/// pixel is, the textures' (0, 0) the same point.
pub(crate) const FILTERS_WGSL: &str = r#"
struct Params {
    v: array<vec4<f32>, 5>,
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var linear_sampler: sampler;
@group(0) @binding(2) var<uniform> params: Params;

@vertex
fn vs_full(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let x = f32((index << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(index & 2u) * 2.0 - 1.0;
    return vec4<f32>(x, y, 0.0, 1.0);
}

// The source's texel `at`; past its edges, clear.
fn load_or_clear(at: vec2<i32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(source));
    if any(at < vec2<i32>(0)) || any(at >= size) {
        return vec4<f32>(0.0);
    }
    return textureLoad(source, at, 0);
}

// The source bilinearly at `texel` (its texel (i, j) at (i, j)). When
// `params.v[4].x != 0.0` (`EdgeMode::Mirror`, used by backdrop filters),
// coordinates reflect across `[0, size)` matching Skia's `kMirror` so edge
// panels neither bleed dark fringes nor smear a 1px border across the blur.
// Otherwise what is past the edges is clear, as vello_cpu takes it (Skia's decal).
fn sample_at(texel: vec2<f32>) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(source));
    if params.v[4].x != 0.0 {
        let period = size * 2.0;
        let p = abs(texel + 0.5);
        let m = p - period * floor(p / period);
        let uv = select(period - m, m, m <= size) / size;
        return textureSampleLevel(source, linear_sampler, uv, 0.0);
    }
    if all(texel >= vec2<f32>(0.0)) && all(texel <= size - 1.0) {
        return textureSampleLevel(source, linear_sampler, (texel + 0.5) / size, 0.0);
    }
    let base = floor(texel);
    let f = texel - base;
    let at = vec2<i32>(base);
    let top = mix(load_or_clear(at), load_or_clear(at + vec2<i32>(1, 0)), f.x);
    let bottom = mix(load_or_clear(at + vec2<i32>(0, 1)), load_or_clear(at + vec2<i32>(1, 1)), f.x);
    return mix(top, bottom, f.y);
}

// Halves the axes `params.v[0].xy` (1: halved) with [1,3,3,1]/8, four
// bilinear samples (vello's `downscale`).
@fragment
fn fs_downscale(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let axes = params.v[0].xy;
    let texel = floor(position.xy) * (vec2<f32>(1.0) + axes);
    let lo = axes * -0.25;
    let hi = axes * 1.25;
    let s00 = sample_at(texel + vec2<f32>(lo.x, lo.y));
    let s01 = sample_at(texel + vec2<f32>(lo.x, hi.y));
    let s10 = sample_at(texel + vec2<f32>(hi.x, lo.y));
    let s11 = sample_at(texel + vec2<f32>(hi.x, hi.y));
    return (s00 + s01 + s10 + s11) * 0.25;
}

// Doubles the axes `params.v[0].xy`: 75% of the texel under, 25% of its
// neighbour on the side of the phase (vello's `upscale`).
@fragment
fn fs_upscale(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let axes = params.v[0].xy == vec2<f32>(1.0);
    let at = vec2<i32>(floor(position.xy));
    let factor = vec2<i32>(1) + vec2<i32>(axes);
    let base = vec2<f32>(at / factor);
    let phase = vec2<f32>(at % factor);
    let offset = select(
        vec2<f32>(0.0),
        select(vec2<f32>(-0.25), vec2<f32>(0.25), phase == vec2<f32>(1.0)),
        axes,
    );
    return sample_at(base + offset);
}

// A blur along `params.v[0].xy`: the center texel by `v[0].z`, and
// `v[0].w` bilinear taps each side, `v[2]` away, by `v[1]` (vello's
// `gaussian_blur`).
@fragment
fn fs_blur(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let texel = floor(position.xy);
    let direction = params.v[0].xy;
    let taps = u32(params.v[0].w);
    var color = sample_at(texel) * params.v[0].z;
    for (var i = 0u; i < 3u; i++) {
        if i < taps {
            let away = direction * params.v[2][i];
            color += (sample_at(texel + away) + sample_at(texel - away)) * params.v[1][i];
        }
    }
    return color;
}

// Each texel through the color matrix `params.v`.
@fragment
fn fs_color_matrix(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return color_matrix(textureLoad(source, vec2<i32>(floor(position.xy)), 0), params.v);
}

// The source's alpha `params.v[0].xy` on, colored `v[1]` (premultiplied):
// a drop shadow's, before its blur (vello's `colorize_drop_shadow`).
@fragment
fn fs_shadow(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return params.v[1] * sample_at(floor(position.xy) - params.v[0].xy).a;
}

// The source as it is: over the target, with its blend.
@fragment
fn fs_copy(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return textureLoad(source, vec2<i32>(floor(position.xy)), 0);
}
"#;

/// Draws a filtered backdrop snapshot clipped simultaneously to the child
/// pass's local `backdrop_filter_bounds` (supporting rotated and scaled
/// rounded rectangles) and the parent quad's target-space `rounded_clip`,
/// folding up to [`MAX_QUAD_MATRICES`] trailing color matrices inline.
const BACKDROP_WGSL: &str = r#"
struct BackdropUniform {
    backdrop_r: vec4<f32>,
    backdrop_rx: vec4<f32>,
    backdrop_ry: vec4<f32>,
    clip_r: vec4<f32>,
    clip_rx: vec4<f32>,
    clip_ry: vec4<f32>,
    flags: vec4<u32>,
    matrix_count: vec4<u32>,
    m: array<array<vec4<f32>, 5>, 8>,
}

struct BackdropVsOut {
    @builtin(position) position: vec4<f32>,
    // Screen-space UV into the backdrop snapshot: linear on the screen even
    // under 3D perspective.
    @location(0) @interpolate(linear) uv: vec2<f32>,
    // Element-local coordinates on the z = 0 plane: perspective-correct.
    @location(1) local: vec2<f32>,
}

@vertex
fn vs_backdrop(
    @location(0) position: vec4<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) local: vec2<f32>,
) -> BackdropVsOut {
    var out: BackdropVsOut;
    out.position = position;
    out.uv = uv;
    out.local = local;
    return out;
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var linear_sampler: sampler;
@group(0) @binding(2) var<uniform> u: BackdropUniform;

@fragment
fn fs_backdrop(in: BackdropVsOut) -> @location(0) vec4<f32> {
    let d = rounded_sdf(in.local, u.backdrop_r, u.backdrop_rx, u.backdrop_ry);
    let fw = max(length(vec2<f32>(dpdx(d), dpdy(d))), 1e-4);
    let local_cov = select(1.0, clamp(0.5 - d / fw, 0.0, 1.0), u.flags.x != 0u);
    let outer_cov = rounded_clip_coverage(in.position.xy, u.clip_r, u.clip_rx, u.clip_ry);
    let coverage = local_cov * outer_cov;
    let size = max(vec2<f32>(textureDimensions(source)), vec2<f32>(1.0));
    let half_texel = vec2<f32>(0.5) / size;
    let uv = clamp(in.uv, half_texel, vec2<f32>(1.0) - half_texel);
    var sampled = textureSampleLevel(source, linear_sampler, uv, 0.0);
    for (var i = 0u; i < min(u.matrix_count.x, 8u); i++) {
        sampled = color_matrix(sampled, u.m[i]);
    }
    return sampled * coverage;
}
"#;

/// One vertex of a backdrop quad drawn by [`FilterPipelines::draw_backdrop`].
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct BackdropVertex {
    pub(crate) position: [f32; 4],
    pub(crate) uv: [f32; 2],
    pub(crate) local: [f32; 2],
}

/// Parameters for [`FilterPipelines::draw_backdrop`], matching
/// `BackdropUniform` in `BACKDROP_WGSL`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct BackdropUniform {
    pub(crate) backdrop_r: [f32; 4],
    pub(crate) backdrop_rx: [f32; 4],
    pub(crate) backdrop_ry: [f32; 4],
    pub(crate) clip_r: [f32; 4],
    pub(crate) clip_rx: [f32; 4],
    pub(crate) clip_ry: [f32; 4],
    pub(crate) flags: [u32; 4],
    pub(crate) matrices: QuadMatrices,
}

/// How far past a backdrop region (`left`, `top`, `right`, `bottom`, in
/// pixels) `filters` may read source pixels.
pub(crate) fn filter_outset(filters: &[FilterOperation]) -> (f32, f32, f32, f32) {
    let (mut left, mut top, mut right, mut bottom) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
    for filter in filters {
        match *filter {
            FilterOperation::ColorMatrix(_) => {}
            FilterOperation::Blur { sigma } => {
                let sx = sigma.x.clamp(0.0, MAX_BLUR_SIGMA) * 3.0;
                let sy = sigma.y.clamp(0.0, MAX_BLUR_SIGMA) * 3.0;
                left += sx;
                top += sy;
                right += sx;
                bottom += sy;
            }
            FilterOperation::DropShadow { offset, sigma, .. } => {
                let sx = sigma.x.clamp(0.0, MAX_BLUR_SIGMA) * 3.0;
                let sy = sigma.y.clamp(0.0, MAX_BLUR_SIGMA) * 3.0;
                // `fs_shadow` reads at `position - offset`.
                left += (sx + offset.x).max(0.0);
                right += (sx - offset.x).max(0.0);
                top += (sy + offset.y).max(0.0);
                bottom += (sy - offset.y).max(0.0);
            }
        }
    }
    (left, top, right, bottom)
}

/// The largest sigma a blur is drawn with; one larger is drawn as one of
/// this, as raster draws it (Skia's `SkBlurImageFilter`'s `kMaxSigma`).
/// Past it a blur is spread too thin to tell apart, and its plan's
/// halvings never end at an infinite variance.
pub(crate) const MAX_BLUR_SIGMA: f32 = 532.0;

/// A pass's parameters, `Params` in the shader.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    v: [[f32; 4]; 5],
}

/// The filters' pipelines, on one device.
pub(crate) struct FilterPipelines {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    downscale: wgpu::RenderPipeline,
    upscale: wgpu::RenderPipeline,
    blur: wgpu::RenderPipeline,
    color_matrix: wgpu::RenderPipeline,
    shadow: wgpu::RenderPipeline,
    /// What was drawn over the shadow.
    over: wgpu::RenderPipeline,
    /// Filtered backdrop snapshot clipped to pass-local `RRectF` and outer clip.
    backdrop: wgpu::RenderPipeline,
}

/// The textures one frame's filters draw into, by size: those of the frame
/// before taken first, and kept for the next (Chromium keeps its filters'
/// surfaces in Skia's cache).
#[derive(Default)]
pub(crate) struct FilterTextures {
    /// The frame before's, not taken yet.
    free: Vec<UploadedResource>,
    /// This frame's.
    taken: Vec<UploadedResource>,
    /// This frame's, which it takes again.
    again: Vec<UploadedResource>,
    /// How many were made, for the tests.
    #[cfg(test)]
    pub(crate) made: usize,
}

impl FilterTextures {
    /// One of `size`, one the frame before had or a new one.
    pub(crate) fn take(
        &mut self,
        context: &crate::gpu_context::GpuContext,
        size: Size,
    ) -> UploadedResource {
        let of_size = |kept: &mut Vec<UploadedResource>| {
            let at = kept.iter().position(|t| t.size == size)?;
            Some(kept.swap_remove(at))
        };
        let texture = match of_size(&mut self.again).or_else(|| of_size(&mut self.free)) {
            Some(texture) => texture,
            None => {
                #[cfg(test)]
                {
                    self.made = self.made.saturating_add(1);
                }
                context.render_target(size)
            }
        };
        self.taken.push(texture.clone());
        texture
    }

    /// `texture`, the last taken, has been drawn from for the last time: what
    /// the frame draws next may be into it, as the GPU does one after the
    /// other.
    pub(crate) fn drawn_from(&mut self, texture: &UploadedResource) {
        if let Some(last) = self.taken.pop_if(|last| *last.texture == *texture.texture) {
            self.again.push(last);
        }
    }

    /// The sizes of those the last frame took.
    #[cfg(test)]
    pub(crate) fn sizes(&self) -> Vec<Size> {
        self.free.iter().map(|texture| texture.size).collect()
    }

    /// The frame drawn: what it took is what the next takes from; what it
    /// didn't is let go.
    pub(crate) fn end_frame(&mut self) {
        self.free = std::mem::take(&mut self.taken);
        self.free.append(&mut self.again);
    }
}

/// A discrete kernel read as bilinear taps: the center texel, and pairs of
/// texels each side, each pair one sample between them weighted by the
/// sum (vello_gpu's `LinearKernel`).
struct LinearKernel {
    center: f32,
    weights: [f32; 3],
    offsets: [f32; 3],
    taps: u8,
}

impl LinearKernel {
    fn new(kernel: &[f32]) -> Self {
        let radius = kernel.len() / 2;
        let center = kernel.get(radius).copied().unwrap_or(1.0);
        let mut weights = [0.0; 3];
        let mut offsets = [0.0; 3];
        let mut taps = 0_usize;
        let side = kernel.get(radius.saturating_add(1)..).unwrap_or_default();
        let (pairs, rest) = side.as_chunks::<2>();
        for (k, &[w1, w2]) in pairs.iter().enumerate() {
            let merged = w1 + w2;
            // The pair's first texel: 1, 3, 5 out.
            #[expect(
                clippy::cast_precision_loss,
                reason = "a pair of a kernel of 13 taps at most"
            )]
            let first = 2.0 * k as f32 + 1.0;
            let offset = if merged > 0.0 {
                (w1 * first + w2 * (first + 1.0)) / merged
            } else {
                first
            };
            if let (Some(w), Some(o)) = (weights.get_mut(taps), offsets.get_mut(taps)) {
                *w = merged;
                *o = offset;
                taps = taps.saturating_add(1);
            }
        }
        // A tap left over: sampled on its texel.
        if let ([last], Some(w), Some(o)) = (rest, weights.get_mut(taps), offsets.get_mut(taps)) {
            *w = *last;
            #[expect(clippy::cast_precision_loss, reason = "a kernel of 13 taps at most")]
            {
                *o = radius as f32;
            }
            taps = taps.saturating_add(1);
        }
        Self {
            center,
            weights,
            offsets,
            #[expect(clippy::cast_possible_truncation, reason = "3 at most")]
            taps: taps as u8,
        }
    }
}

impl FilterPipelines {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viz filters"),
            source: wgpu::ShaderSource::Wgsl(format!("{FILTERS_WGSL}{COLOR_MATRIX_WGSL}").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("viz filters bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("viz filters layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str, blend: Option<wgpu::BlendState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_full"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: RENDER_PASS_FORMAT,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        // Only between the texels' centers: `sample_at` reads past them.
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("viz filters linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let backdrop_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viz backdrop"),
            source: wgpu::ShaderSource::Wgsl(
                format!("{BACKDROP_WGSL}{COLOR_MATRIX_WGSL}{ROUNDED_CLIP_WGSL}").into(),
            ),
        });
        let backdrop = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("fs_backdrop"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &backdrop_shader,
                entry_point: Some("vs_backdrop"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<BackdropVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x4,
                        1 => Float32x2,
                        2 => Float32x2,
                    ],
                })],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &backdrop_shader,
                entry_point: Some("fs_backdrop"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: RENDER_PASS_FORMAT,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            downscale: pipeline("fs_downscale", None),
            upscale: pipeline("fs_upscale", None),
            blur: pipeline("fs_blur", None),
            color_matrix: pipeline("fs_color_matrix", None),
            shadow: pipeline("fs_shadow", None),
            over: pipeline(
                "fs_copy",
                Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            ),
            backdrop,
            layout,
            sampler,
        }
    }

    /// `source` through `filters`, each a few passes recorded on `encoder`
    /// into textures from `textures`: the last of them (`source` itself if
    /// there are none). `edge_mode` selects decal (`EdgeMode::None`, CSS
    /// `filter`) or mirror-repeat (`EdgeMode::Mirror`, CSS
    /// `backdrop-filter`). `None` where a pass's parameters had no buffer
    /// (the GPU out of memory: the frame's error scope has it).
    pub(crate) fn apply(
        &self,
        context: &crate::gpu_context::GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        source: &UploadedResource,
        filters: &[FilterOperation],
        edge_mode: EdgeMode,
        textures: &mut FilterTextures,
    ) -> Option<UploadedResource> {
        let edge_flag = if edge_mode == EdgeMode::Mirror {
            1.0
        } else {
            0.0
        };
        let mut current = source.clone();
        for filter in filters {
            current = match *filter {
                FilterOperation::ColorMatrix(ref m) => {
                    let params = Params { v: rows(m) };
                    let into = textures.take(context, current.size);
                    self.pass(
                        context,
                        encoder,
                        &self.color_matrix,
                        &current,
                        &into,
                        params,
                        false,
                    )?;
                    into
                }
                FilterOperation::Blur { sigma } => {
                    self.blur(context, encoder, &current, sigma, edge_mode, textures)?
                }
                FilterOperation::DropShadow {
                    offset,
                    sigma,
                    color,
                    shadow_only,
                } => {
                    let shadow = textures.take(context, current.size);
                    let params = Params {
                        v: [
                            [offset.x, offset.y, 0.0, 0.0],
                            premultiplied(color),
                            [0.0; 4],
                            [0.0; 4],
                            [edge_flag, 0.0, 0.0, 0.0],
                        ],
                    };
                    self.pass(
                        context,
                        encoder,
                        &self.shadow,
                        &current,
                        &shadow,
                        params,
                        false,
                    )?;
                    let blurred =
                        self.blur(context, encoder, &shadow, sigma, edge_mode, textures)?;
                    if !shadow_only {
                        let params = Params { v: [[0.0; 4]; 5] };
                        self.pass(
                            context, encoder, &self.over, &current, &blurred, params, true,
                        )?;
                    }
                    blurred
                }
            };
        }
        Some(current)
    }

    /// Composites a filtered backdrop snapshot `source` into a
    /// `RENDER_PASS_FORMAT` attachment `target_view` using the 6 vertices in
    /// `vertices`, clipped by `scissor`, pass-local `backdrop_filter_bounds`,
    /// and any parent rounded clip encoded in `uniform`.
    #[expect(clippy::too_many_arguments, reason = "backdrop draw parameters")]
    pub(crate) fn draw_backdrop(
        &self,
        context: &crate::gpu_context::GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        scissor: (u32, u32, u32, u32),
        source: &UploadedResource,
        vertices: &[BackdropVertex],
        uniform: &BackdropUniform,
        load: wgpu::LoadOp<wgpu::Color>,
    ) -> Option<()> {
        let vertex_count = u32::try_from(vertices.len()).ok()?;
        if vertex_count == 0 {
            return None;
        }
        let u_bytes = bytemuck::bytes_of(uniform);
        let u_buffer = context.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viz backdrop uniform"),
            size: u_bytes.len() as u64,
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: true,
        });
        let Ok(mut mapped) = u_buffer.get_mapped_range_mut(..) else {
            return None;
        };
        mapped.slice(..).copy_from_slice(u_bytes);
        drop(mapped);
        u_buffer.unmap();

        let v_bytes = bytemuck::cast_slice(vertices);
        let v_buffer = context.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viz backdrop vertices"),
            size: v_bytes.len() as u64,
            usage: wgpu::BufferUsages::VERTEX,
            mapped_at_creation: true,
        });
        let Ok(mut mapped) = v_buffer.get_mapped_range_mut(..) else {
            return None;
        };
        mapped.slice(..).copy_from_slice(v_bytes);
        drop(mapped);
        v_buffer.unmap();

        let bind_group = context
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("viz backdrop"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&source.view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: u_buffer.as_entire_binding(),
                    },
                ],
            });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("viz backdrop pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target_view,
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
        let (x, y, w, h) = scissor;
        pass.set_pipeline(&self.backdrop);
        pass.set_scissor_rect(x, y, w, h);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.set_vertex_buffer(0, v_buffer.slice(..));
        pass.draw(0..vertex_count, 0..1);
        Some(())
    }

    /// `source` blurred by `sigma` along each axis: halved, blurred and
    /// doubled back as `vello_common` plans it.
    fn blur(
        &self,
        context: &crate::gpu_context::GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        source: &UploadedResource,
        sigma: Vector2dF,
        edge_mode: EdgeMode,
        textures: &mut FilterTextures,
    ) -> Option<UploadedResource> {
        let edge = [
            if edge_mode == EdgeMode::Mirror {
                1.0
            } else {
                0.0
            },
            0.0,
            0.0,
            0.0,
        ];
        let vello_edge = match edge_mode {
            EdgeMode::None => VelloEdgeMode::None,
            EdgeMode::Mirror => VelloEdgeMode::Duplicate,
        };
        let plan = GaussianBlur::new(
            sigma.x.min(MAX_BLUR_SIGMA),
            sigma.y.min(MAX_BLUR_SIGMA),
            vello_edge,
        );
        let levels = decimation_levels(plan.n_decimations_x, plan.n_decimations_y);
        let axes_of = |axes: DecimationAxes| {
            let on = |b: bool| if b { 1.0 } else { 0.0 };
            [on(axes.x()), on(axes.y()), 0.0, 0.0]
        };
        // Each level's texture, from the full one.
        let mut sizes = vec![source.size];
        let mut current = source.clone();
        for axes in levels.clone() {
            let size = current.size;
            let halved = Size::new(
                if axes.x() {
                    size.width.div_ceil(2)
                } else {
                    size.width
                },
                if axes.y() {
                    size.height.div_ceil(2)
                } else {
                    size.height
                },
            );
            let into = textures.take(context, halved);
            let params = Params {
                v: [axes_of(axes), [0.0; 4], [0.0; 4], [0.0; 4], edge],
            };
            self.pass(
                context,
                encoder,
                &self.downscale,
                &current,
                &into,
                params,
                false,
            )?;
            sizes.push(halved);
            current = into;
        }
        for (kernel, direction) in [(plan.kernel_x(), [1.0, 0.0]), (plan.kernel_y(), [0.0, 1.0])] {
            if kernel.len() <= 1 {
                continue;
            }
            let linear = LinearKernel::new(kernel);
            let into = textures.take(context, current.size);
            let params = Params {
                v: [
                    [
                        direction[0],
                        direction[1],
                        linear.center,
                        f32::from(linear.taps),
                    ],
                    [linear.weights[0], linear.weights[1], linear.weights[2], 0.0],
                    [linear.offsets[0], linear.offsets[1], linear.offsets[2], 0.0],
                    [0.0; 4],
                    edge,
                ],
            };
            self.pass(context, encoder, &self.blur, &current, &into, params, false)?;
            current = into;
        }
        sizes.pop();
        for axes in levels.rev() {
            let size = sizes.pop().unwrap_or(source.size);
            let into = textures.take(context, size);
            let params = Params {
                v: [axes_of(axes), [0.0; 4], [0.0; 4], [0.0; 4], edge],
            };
            self.pass(
                context,
                encoder,
                &self.upscale,
                &current,
                &into,
                params,
                false,
            )?;
            current = into;
        }
        // Doubled back to the source's size.
        debug_assert!(
            current.size == source.size,
            "{:?} {:?}",
            current.size,
            source.size
        );
        Some(current)
    }

    /// One pass of `pipeline` from `source` into `into` (over what it has,
    /// if `over`, else cleared first), with `params`.
    #[expect(clippy::too_many_arguments, reason = "a pass's parts")]
    fn pass(
        &self,
        context: &crate::gpu_context::GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        source: &UploadedResource,
        into: &UploadedResource,
        params: Params,
        over: bool,
    ) -> Option<()> {
        let bytes: &[u8] = bytemuck::bytes_of(&params);
        let buffer = context.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viz filter params"),
            size: bytes.len() as u64,
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: true,
        });
        // Not mapped, there is nothing to unmap (which wgpu would take as
        // another error).
        let Ok(mut mapped) = buffer.get_mapped_range_mut(..) else {
            return None;
        };
        mapped.slice(..).copy_from_slice(bytes);
        drop(mapped);
        buffer.unmap();
        let bind_group = context
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("viz filter"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&source.view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: buffer.as_entire_binding(),
                    },
                ],
            });
        let load = if over {
            wgpu::LoadOp::Load
        } else {
            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("viz filter pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &into.view,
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
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
        Some(())
    }
}

/// `color`, premultiplied, 0 to 1.
fn premultiplied(color: Color) -> [f32; 4] {
    color.premultiplied_f32()
}

#[cfg(test)]
mod tests {
    use gfx::Vector2dF;
    use protocol::viz::FilterOperation;

    use super::{
        LinearKernel, MAX_BLUR_SIGMA, MAX_QUAD_MATRICES, QuadMatrices, filter_outset,
        quad_matrices_at,
    };

    /// The color matrices a quad multiplies in are those after the last
    /// filter that isn't one, the last eight at most.
    #[test]
    fn a_quad_multiplies_in_the_last_color_matrices() {
        let m = FilterOperation::ColorMatrix([0.5; 20]);
        let blur = FilterOperation::Blur {
            sigma: Vector2dF::new(1.0, 1.0),
        };
        assert_eq!(quad_matrices_at(&[]), 0);
        assert_eq!(quad_matrices_at(&[m]), 0);
        assert_eq!(quad_matrices_at(&[blur, m, m]), 1);
        assert_eq!(quad_matrices_at(&[m, blur]), 2);
        assert_eq!(quad_matrices_at(&[m; 10]), 2);
        assert_eq!(quad_matrices_at(&[[blur].as_slice(), &[m; 9]].concat()), 2);
        let of = |filters: &[FilterOperation]| QuadMatrices::of(filters).map(|q| q.count[0]);
        assert_eq!(of(&[m, m]), Some(2));
        assert_eq!(of(&[m; MAX_QUAD_MATRICES]), Some(8));
        assert_eq!(of(&[m; MAX_QUAD_MATRICES + 1]), None);
        assert_eq!(of(&[]), None);
        assert_eq!(of(&[m, blur]), None);
        let rows = QuadMatrices::of(&[m]).map(|q| q.m[0][4]);
        assert_eq!(rows, Some([0.5; 4]));
    }

    /// A kernel is read as its center and a tap between each pair of
    /// texels out, where the pair's weights balance, weighted by both; a
    /// texel left over is a tap on it.
    #[test]
    fn a_kernel_is_read_in_bilinear_taps() {
        let one = LinearKernel::new(&[1.0]);
        assert_eq!((one.center, one.taps), (1.0, 0));
        let five = LinearKernel::new(&[0.1, 0.2, 0.4, 0.2, 0.1]);
        assert_eq!((five.center, five.taps), (0.4, 1));
        assert!((five.weights[0] - 0.3).abs() < 1e-6);
        assert!((five.offsets[0] - 4.0 / 3.0).abs() < 1e-6);
        let seven = LinearKernel::new(&[0.05, 0.1, 0.2, 0.3, 0.2, 0.1, 0.05]);
        assert_eq!((seven.center, seven.taps), (0.3, 2));
        assert!((seven.offsets[0] - 4.0 / 3.0).abs() < 1e-6);
        assert_eq!((seven.weights[1], seven.offsets[1]), (0.05, 3.0));
    }

    /// `filter_outset` returns how far past each edge (`left`, `top`, `right`,
    /// `bottom`) a filter reads, capping blur sigma and reversing drop-shadow
    /// offset direction because `fs_shadow` reads `position - offset`.
    #[test]
    fn filter_outset_accumulates_blur_and_shadow_direction() {
        let matrix = FilterOperation::ColorMatrix([1.0; 20]);
        assert_eq!(filter_outset(&[matrix]), (0.0, 0.0, 0.0, 0.0));
        let blur = FilterOperation::Blur {
            sigma: Vector2dF::new(2.0, 4.0),
        };
        assert_eq!(filter_outset(&[blur]), (6.0, 12.0, 6.0, 12.0));
        let shadow = FilterOperation::DropShadow {
            offset: Vector2dF::new(10.0, -5.0),
            sigma: Vector2dF::new(1.0, 1.0),
            color: gfx::Color::BLACK,
            shadow_only: false,
        };
        assert_eq!(filter_outset(&[blur, shadow]), (19.0, 12.0, 6.0, 20.0));
        let huge = FilterOperation::Blur {
            sigma: Vector2dF::new(MAX_BLUR_SIGMA * 2.0, 0.0),
        };
        assert_eq!(
            filter_outset(&[huge]),
            (MAX_BLUR_SIGMA * 3.0, 0.0, MAX_BLUR_SIGMA * 3.0, 0.0)
        );
    }
}
