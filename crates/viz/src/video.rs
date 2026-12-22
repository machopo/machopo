//! A video's picture as a quad draws it (Chromium's `SkiaRenderer` drawing
//! a multi-planar `TextureDrawQuad` as an `SkYUVATextureInfo`'s image): its
//! three planes are textures of their own, sampled bilinearly where the
//! picture is drawn, and what they stand for is made RGB there, in the
//! quad's shader. The picture is never a texture of RGBA: drawn at the size
//! it is shown, it costs the pixels shown, not its own.

use bytemuck::{Pod, Zeroable};
use gfx::{RectF, Size};
use protocol::viz::{YuvColorSpace, YuvMatrix, YuvRange, chroma_size};

/// The fragment shader of a video's quads: their vertices are those of
/// every quad, and what they share with the rest
/// (`wgpu_renderer::QUAD_WGSL`, and the rounded clips') is added to it.
pub(crate) const VIDEO_WGSL: &str = r#"
@group(0) @binding(0) var y_plane: texture_2d<f32>;
@group(0) @binding(1) var u_plane: texture_2d<f32>;
@group(0) @binding(2) var v_plane: texture_2d<f32>;
@group(0) @binding(3) var plane_sampler: sampler;

// `VideoUniform`.
struct Video {
    to_rgb: array<vec4<f32>, 3>,
    luma: vec4<f32>,
    chroma: vec4<f32>,
    chroma_scale: vec4<f32>,
}
@group(1) @binding(0) var<uniform> video: Video;

@fragment
fn fs_video(in: VsOut) -> @location(0) vec4<f32> {
    let luma = clamp(in.uv, video.luma.xy, video.luma.zw);
    let chroma = clamp(in.uv * video.chroma_scale.xy, video.chroma.xy, video.chroma.zw);
    let yuv = vec4<f32>(
        textureSample(y_plane, plane_sampler, luma).r,
        textureSample(u_plane, plane_sampler, chroma).r,
        textureSample(v_plane, plane_sampler, chroma).r,
        1.0,
    );
    // Samples may stand for colors past what RGB has.
    let rgb = clamp(
        vec3<f32>(
            dot(video.to_rgb[0], yuv),
            dot(video.to_rgb[1], yuv),
            dot(video.to_rgb[2], yuv),
        ),
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
    let coverage = quad_coverage(in.position.xy, in.clip, in.clip_rx, in.clip_ry, in.edges);
    return vec4<f32>(rgb, 1.0) * in.color * coverage;
}
"#;

/// What a quad of a video's picture is drawn by, in the shader.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub(crate) struct VideoUniform {
    /// R, G and B, each of the samples of Y, U and V and 1.
    to_rgb: [[f32; 4]; 3],
    /// The first and last places the quad samples of the plane of Y and of
    /// those of U and V, as (x0, y0, x1, y1) with a plane's sides 1: the
    /// middles of the outermost samples of the part of the picture it
    /// shows, past which a sample of the rest of it would be mixed in.
    luma: [f32; 4],
    chroma: [f32; 4],
    /// Where in the planes of U and V a place in the picture is, times
    /// this (x, y): each sample is two pixels wide and high, also the last
    /// of an odd side, which has a pixel less.
    chroma_scale: [f32; 4],
}

impl VideoUniform {
    /// For the part `uv_rect` (of a whole whose sides are 1) of a picture
    /// of `size`. `None` if it isn't one: a side of infinity, or of NaN.
    pub(crate) fn new(size: Size, color_space: YuvColorSpace, uv_rect: RectF) -> Option<Self> {
        let sides = [uv_rect.x, uv_rect.y, uv_rect.right(), uv_rect.bottom()];
        if size.is_empty() || !sides.iter().all(|side| side.is_finite()) {
            return None;
        }
        let [x0, y0, x1, y1] = sides.map(f64::from);
        let planes = |plane: Size, samples_per_pixel: f64| {
            let across = f64::from(size.width) * samples_per_pixel;
            let down = f64::from(size.height) * samples_per_pixel;
            let (left, right) = sampled(x0 * across, x1 * across, plane.width);
            let (top, bottom) = sampled(y0 * down, y1 * down, plane.height);
            [left, top, right, bottom]
        };
        let of_chroma = chroma_size(size);
        let scale = |side: u32, samples: u32| to_f32(f64::from(side) / (2.0 * f64::from(samples)));
        Some(Self {
            to_rgb: to_rgb(color_space),
            luma: planes(size, 1.0),
            chroma: planes(of_chroma, 0.5),
            chroma_scale: [
                scale(size.width, of_chroma.width),
                scale(size.height, of_chroma.height),
                0.0,
                0.0,
            ],
        })
    }
}

/// The middles of the first and the last of a plane's `samples` that show
/// anything between `from` and `to` (counted in samples), with the plane's
/// side 1.
fn sampled(from: f64, to: f64, samples: u32) -> (f32, f32) {
    let samples = f64::from(samples);
    // A part said to start at a sample starts there, though a third of a
    // side times the side isn't whole.
    let whole = |at: f64| {
        let nearest = at.round();
        if (at - nearest).abs() < 1.0 / 1024.0 {
            nearest
        } else {
            at
        }
    };
    let first = whole(from.min(to)).floor().clamp(0.0, samples - 1.0);
    let end = whole(from.max(to)).ceil().clamp(first + 1.0, samples);
    (
        to_f32((first + 0.5) / samples),
        to_f32((end - 0.5) / samples),
    )
}

fn to_f32(v: f64) -> f32 {
    base::numerics::f32_from_f64(v)
}

/// The rows that make R', G' and B' of Y', Cb and Cr as a texture gives
/// them (a byte's 255 as 1), as ITU-T H.273 has them (`matrix_coefficients`
/// 6 and 1, and `video_full_range_flag`; `gfx::ColorSpace::GetTransferMatrix`
/// and `GetRangeAdjustMatrix`).
fn to_rgb(color_space: YuvColorSpace) -> [[f32; 4]; 3] {
    // How much of Y' is R' and B'; the rest is G'.
    let (kr, kb) = match color_space.matrix {
        YuvMatrix::Bt601 => (0.299, 0.114),
        YuvMatrix::Bt709 => (0.2126, 0.0722),
    };
    let kg = 1.0 - kr - kb;
    // Y' is 0 to 1, Cb and Cr -0.5 to 0.5: a sample times the one, and the
    // other added.
    let ((y, y0), (c, c0)) = match color_space.range {
        YuvRange::Limited => (
            (255.0 / 219.0, -16.0 / 219.0),
            (255.0 / 224.0, -128.0 / 224.0),
        ),
        YuvRange::Full => ((1.0, 0.0), (1.0, -128.0 / 255.0)),
    };
    let row = |cb: f64, cr: f64| [y, cb * c, cr * c, y0 + (cb + cr) * c0].map(to_f32);
    let (cb, cr) = (2.0 * (1.0 - kb), 2.0 * (1.0 - kr));
    [
        row(0.0, cr),
        row(-cb * kb / kg, -cr * kr / kg),
        row(cb, 0.0),
    ]
}

/// A video's picture on the GPU: a texture for each plane, and what a quad
/// samples them with.
#[derive(Clone)]
pub(crate) struct UploadedVideo {
    pub(crate) size: Size,
    /// Y, U and V: kept to be written over when it is used again.
    pub(crate) planes: [wgpu::Texture; 3],
    pub(crate) bind_group: wgpu::BindGroup,
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHOLE: RectF = RectF::new(0.0, 0.0, 1.0, 1.0);

    fn space(matrix: YuvMatrix, range: YuvRange) -> YuvColorSpace {
        YuvColorSpace { matrix, range }
    }

    /// The bytes of R'G'B' for those of Y'CbCr, as the shader works them
    /// out.
    fn rgb(color_space: YuvColorSpace, yuv: [u8; 3]) -> [i32; 3] {
        let [y, u, v] = yuv.map(|v| f32::from(v) / 255.0);
        to_rgb(color_space)
            .map(|row| row[0] * y + row[1] * u + row[2] * v + row[3])
            .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as i32)
    }

    /// The colors of each color space's samples, those of color bars: what
    /// BT.601 and BT.709 have for them, to a byte.
    #[test]
    fn samples_stand_for_the_colors_their_color_space_has() {
        use YuvMatrix::*;
        use YuvRange::*;
        for (color_space, bars) in [
            (
                space(Bt601, Limited),
                [
                    ([235, 128, 128], [255, 255, 255]),
                    ([16, 128, 128], [0, 0, 0]),
                    ([81, 90, 240], [255, 0, 0]),
                    ([145, 54, 34], [0, 255, 0]),
                    ([41, 240, 110], [0, 0, 255]),
                ],
            ),
            (
                space(Bt709, Limited),
                [
                    ([235, 128, 128], [255, 255, 255]),
                    ([16, 128, 128], [0, 0, 0]),
                    ([63, 102, 240], [255, 0, 0]),
                    ([173, 42, 26], [0, 255, 0]),
                    ([32, 240, 118], [0, 0, 255]),
                ],
            ),
            (
                space(Bt601, Full),
                [
                    ([255, 128, 128], [255, 255, 255]),
                    ([0, 128, 128], [0, 0, 0]),
                    ([76, 85, 255], [255, 0, 0]),
                    ([150, 44, 21], [0, 255, 0]),
                    ([29, 255, 107], [0, 0, 255]),
                ],
            ),
            (
                space(Bt709, Full),
                [
                    ([255, 128, 128], [255, 255, 255]),
                    ([0, 128, 128], [0, 0, 0]),
                    ([54, 99, 255], [255, 0, 0]),
                    ([182, 30, 12], [0, 255, 0]),
                    ([18, 255, 116], [0, 0, 255]),
                ],
            ),
        ] {
            for (yuv, expected) in bars {
                let got = rgb(color_space, yuv);
                // The samples are rounded to bytes, and U and V weigh up to
                // 2.1 of one.
                assert!(
                    got.iter().zip(expected).all(|(g, e)| (g - e).abs() <= 2),
                    "{color_space:?} {yuv:?}: {got:?}, not {expected:?}"
                );
            }
        }
    }

    fn close(got: [f32; 4], expected: [f64; 4]) -> bool {
        got.iter()
            .zip(expected)
            .all(|(g, e)| (f64::from(*g) - e).abs() < 1e-6)
    }

    /// A quad samples the middles of the samples its part of the picture
    /// has, not past them, and chroma where its luma is, also in a picture
    /// of odd sides.
    #[test]
    fn a_quad_samples_the_part_of_the_picture_it_shows() {
        let hd = space(YuvMatrix::Bt709, YuvRange::Limited);
        let of = |size, uv| VideoUniform::new(size, hd, uv).unwrap();
        // 5 by 3 pixels: 3 by 2 samples of U and of V, which are 6 by 4
        // pixels wide.
        let whole = of(Size::new(5, 3), WHOLE);
        assert!(close(whole.luma, [0.1, 0.5 / 3.0, 0.9, 2.5 / 3.0]));
        assert!(close(whole.chroma, [0.5 / 3.0, 0.25, 2.5 / 3.0, 0.75]));
        assert!(close(whole.chroma_scale, [5.0 / 6.0, 0.75, 0.0, 0.0]));
        // An even picture's planes are all of the same place.
        let even = of(Size::new(8, 4), WHOLE);
        assert!(close(even.chroma_scale, [1.0, 1.0, 0.0, 0.0]));
        // Pixels 2 to 6 of 8 across, 1 to 3 of 4 down: samples 1 and 2 of
        // U and V across, and 0 and 1 down, which half show.
        let part = of(Size::new(8, 4), RectF::new(0.25, 0.25, 0.5, 0.5));
        assert!(close(
            part.luma,
            [2.5 / 8.0, 1.5 / 4.0, 5.5 / 8.0, 2.5 / 4.0]
        ));
        assert!(close(part.chroma, [1.5 / 4.0, 0.25, 2.5 / 4.0, 0.75]));
        // Turned over, the same.
        let over = of(Size::new(8, 4), RectF::new(0.75, 0.75, -0.5, -0.5));
        assert_eq!((over.luma, over.chroma), (part.luma, part.chroma));
        // A third, which isn't whole times the side.
        let third = of(
            Size::new(1920, 1080),
            RectF::new(1.0 / 3.0, 0.0, 1.0 / 3.0, 1.0),
        );
        assert!(close(
            third.luma,
            [
                640.5 / 1920.0,
                0.5 / 1080.0,
                1279.5 / 1920.0,
                1079.5 / 1080.0
            ],
        ));
        // Less than a sample, and none at all: the one it is in.
        for uv in [
            RectF::new(0.3, 0.3, 0.01, 0.01),
            RectF::new(0.3, 0.3, 0.0, 0.0),
        ] {
            let within = of(Size::new(8, 4), uv);
            assert!(close(
                within.luma,
                [2.5 / 8.0, 1.5 / 4.0, 2.5 / 8.0, 1.5 / 4.0]
            ));
        }
        // Past the picture: its edge.
        let past = of(Size::new(8, 4), RectF::new(-3.0, 2.0, 9.0, 9.0));
        assert!(close(
            past.luma,
            [0.5 / 8.0, 3.5 / 4.0, 7.5 / 8.0, 3.5 / 4.0]
        ));
        // A single pixel has a sample of each.
        let one = of(Size::new(1, 1), WHOLE);
        assert_eq!((one.luma, one.chroma), ([0.5; 4], [0.5; 4]));
    }

    #[test]
    fn a_part_of_no_picture_has_none() {
        let hd = space(YuvMatrix::Bt709, YuvRange::Limited);
        for uv in [
            RectF::new(f32::NAN, 0.0, 1.0, 1.0),
            RectF::new(0.0, f32::INFINITY, 1.0, 1.0),
            RectF::new(0.0, 0.0, f32::NEG_INFINITY, 1.0),
            RectF::new(0.0, 0.0, 1.0, f32::NAN),
            RectF::new(f32::MAX, 0.0, f32::MAX, 1.0),
        ] {
            assert_eq!(VideoUniform::new(Size::new(8, 4), hd, uv), None, "{uv:?}");
        }
        assert_eq!(VideoUniform::new(Size::new(0, 4), hd, WHOLE), None);
        // As far as numbers go: still places in the picture.
        let far = RectF::new(f32::MAX, f32::MIN, 1.0, 1.0);
        let far = VideoUniform::new(Size::new(8, 4), hd, far).unwrap();
        assert!(
            [far.luma, far.chroma]
                .concat()
                .iter()
                .all(|v| (0.0..=1.0).contains(v))
        );
    }

    /// The shader parses and validates as WGSL with what is added to it.
    #[test]
    fn the_shader_is_valid_wgsl() {
        use wgpu::naga;
        let source = crate::gpu_context::video_shader();
        let module = naga::front::wgsl::parse_str(&source).expect("parses");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("validates");
    }
}
