//! A video's picture as a quad draws it (Chromium's `SkiaRenderer` drawing
//! a multi-planar `TextureDrawQuad` as an `SkYUVATextureInfo`'s image): its
//! planes are sampled bilinearly where the picture is drawn, and what they
//! stand for is made RGB there, in the quad's shader. The picture is never a
//! texture of RGBA: drawn at the size it is shown, it costs the pixels shown,
//! not its own.

use bytemuck::{Pod, Zeroable};
use gfx::{Rect, RectF, Size};
use protocol::viz::{YuvColorSpace, chroma_size};

use crate::gpu_texture::Texture;

/// What a video's picture is at a place in it, for the shaders that draw one: a function
/// for each way its planes are laid out ([`PlaneConfig`]).
pub(crate) const PICTURE_WGSL: &str = r#"
@group(0) @binding(0) var y_plane: texture_2d<f32>;
@group(0) @binding(1) var u_plane: texture_2d<f32>;
@group(0) @binding(2) var v_plane: texture_2d<f32>;
@group(0) @binding(3) var plane_sampler: sampler;

// `VideoUniform`.
struct Video {
    to_rgb: array<vec4<f32>, 3>,
    luma: vec4<f32>,
    chroma: vec4<f32>,
    scale: vec4<f32>,
    offset: vec4<f32>,
}
@group(1) @binding(0) var<uniform> video: Video;

// Where the plane of Y (xy) and those of U and V (zw) are sampled for the
// place `uv` in the picture.
fn sampled_at(uv: vec2<f32>) -> vec4<f32> {
    let at = uv.xyxy * video.scale + video.offset;
    return vec4<f32>(
        clamp(at.xy, video.luma.xy, video.luma.zw),
        clamp(at.zw, video.chroma.xy, video.chroma.zw),
    );
}

// What the samples `yuv` stand for.
fn rgb_of(yuv: vec3<f32>) -> vec3<f32> {
    let samples = vec4<f32>(yuv, 1.0);
    // Samples may stand for colors past what RGB has.
    return clamp(
        vec3<f32>(
            dot(video.to_rgb[0], samples),
            dot(video.to_rgb[1], samples),
            dot(video.to_rgb[2], samples),
        ),
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
}

fn i420_at(uv: vec2<f32>) -> vec3<f32> {
    let at = sampled_at(uv);
    return rgb_of(vec3<f32>(
        textureSample(y_plane, plane_sampler, at.xy).r,
        textureSample(u_plane, plane_sampler, at.zw).r,
        textureSample(v_plane, plane_sampler, at.zw).r,
    ));
}

// U and V are both in `u_plane`.
fn nv12_at(uv: vec2<f32>) -> vec3<f32> {
    let at = sampled_at(uv);
    let y = textureSample(y_plane, plane_sampler, at.xy).r;
    let of_colors = textureSample(u_plane, plane_sampler, at.zw).rg;
    return rgb_of(vec3<f32>(y, of_colors));
}
"#;

/// The fragment shader of a video's quads, an entry point for each way its
/// planes are laid out: their vertices are those of every quad, and what they
/// share with the rest (`wgpu_renderer::QUAD_WGSL`, and the rounded clips') is
/// added to it, and [`PICTURE_WGSL`].
pub(crate) const VIDEO_WGSL: &str = r#"
fn drawn(rgb: vec3<f32>, in: VsOut) -> vec4<f32> {
    let coverage = quad_coverage(in.position.xy, in.clip, in.clip_rx, in.clip_ry, in.edges);
    return vec4<f32>(rgb, 1.0) * in.color * coverage;
}

@fragment
fn fs_i420(in: VsOut) -> @location(0) vec4<f32> {
    return drawn(i420_at(in.uv), in);
}

@fragment
fn fs_nv12(in: VsOut) -> @location(0) vec4<f32> {
    return drawn(nv12_at(in.uv), in);
}
"#;

/// How a picture's samples are among its planes (`SkYUVAInfo::PlaneConfig`),
/// each drawn by a shader of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PlaneConfig {
    /// Y, U and V, a plane each (`kY_U_V`): what is decoded on the CPU.
    I420,
    /// Y, and U and V side by side in another (`kY_UV`): what the GPU's
    /// decoder leaves.
    Nv12,
}

impl PlaneConfig {
    /// Every one there is.
    #[cfg(test)]
    pub(crate) const ALL: [Self; 2] = [Self::I420, Self::Nv12];

    /// The entry point that draws it, of [`VIDEO_WGSL`] and of `video_converter`'s shader.
    pub(crate) const fn entry_point(self) -> &'static str {
        match self {
            Self::I420 => "fs_i420",
            Self::Nv12 => "fs_nv12",
        }
    }
}

/// Where a picture is in its planes (a `media::VideoFrame`'s `coded_size`
/// and `visible_rect`). A decoder's textures are as large as the blocks a
/// picture is coded in make it, or larger: what is past the picture in them
/// is anything, and it need not start at their corner either.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PictureArea {
    /// The samples of Y there are.
    coded_size: Size,
    /// Those of them that are the picture's.
    visible_rect: Rect,
}

impl PictureArea {
    /// All of its planes, of `size`.
    pub(crate) const fn whole(size: Size) -> Self {
        Self {
            coded_size: size,
            visible_rect: Rect::new(0, 0, size.width, size.height),
        }
    }

    /// Which of the samples of Y are the picture's.
    pub(crate) const fn visible_rect(self) -> Rect {
        self.visible_rect
    }

    /// `visible_rect` of planes of `coded_size`; `None` if it isn't a part
    /// of them.
    pub(crate) fn within(coded_size: Size, visible_rect: Rect) -> Option<Self> {
        let is_within = |from: i32, length: u32, side: u32| {
            u32::try_from(from)
                .ok()
                .and_then(|from| from.checked_add(length))
                .is_some_and(|to| length > 0 && to <= side)
        };
        let Rect {
            x,
            y,
            width,
            height,
        } = visible_rect;
        (is_within(x, width, coded_size.width) && is_within(y, height, coded_size.height))
            .then_some(Self {
                coded_size,
                visible_rect,
            })
    }
}

/// What a quad of a video's picture is drawn by, in the shader.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub(crate) struct VideoUniform {
    /// R, G and B, each of the samples of Y, U and V and 1.
    to_rgb: [[f32; 4]; 3],
    /// The first and last places the quad samples of the plane of Y and of
    /// those of U and V, as (x0, y0, x1, y1) with a plane's sides 1: the
    /// middles of the outermost samples of the part of the picture it
    /// shows, past which a sample of the rest of it, or of what is around
    /// it in the planes, would be mixed in.
    luma: [f32; 4],
    chroma: [f32; 4],
    /// Where in the plane of Y (x, y) and in those of U and V (z, w) a
    /// place in the picture is: times the one, and the other added.
    scale: [f32; 4],
    offset: [f32; 4],
}

impl VideoUniform {
    /// For the part `uv_rect` (of a whole whose sides are 1) of the picture
    /// at `area` in its planes. `None` if there is none of it: a side of
    /// infinity, or of NaN.
    pub(crate) fn new(
        area: PictureArea,
        color_space: YuvColorSpace,
        uv_rect: RectF,
    ) -> Option<Self> {
        let PictureArea {
            coded_size,
            visible_rect,
        } = area;
        let sides = [uv_rect.x, uv_rect.y, uv_rect.right(), uv_rect.bottom()];
        if visible_rect.is_empty() || !sides.iter().all(|side| side.is_finite()) {
            return None;
        }
        let [x0, y0, x1, y1] = sides.map(f64::from);
        // Each sample of U and of V is two pixels wide and high, also the
        // last of an odd side, which has a pixel less.
        let plane = |size: Size, samples_per_pixel: f64| {
            let side = |from: i32, length: u32, samples: u32| PlaneSide {
                from: f64::from(from) * samples_per_pixel,
                length: f64::from(length) * samples_per_pixel,
                samples: f64::from(samples),
            };
            let across = side(visible_rect.x, visible_rect.width, size.width);
            let down = side(visible_rect.y, visible_rect.height, size.height);
            let (left, right) = across.sampled(x0, x1);
            let (top, bottom) = down.sampled(y0, y1);
            let ((scale_x, offset_x), (scale_y, offset_y)) = (across.place(), down.place());
            (
                [left, top, right, bottom],
                [scale_x, scale_y],
                [offset_x, offset_y],
            )
        };
        let (luma, luma_scale, luma_offset) = plane(coded_size, 1.0);
        let (chroma, chroma_scale, chroma_offset) = plane(chroma_size(coded_size), 0.5);
        let both = |[x, y]: [f32; 2], [z, w]: [f32; 2]| [x, y, z, w];
        Some(Self {
            to_rgb: color_space.to_rgb().map(|row| row.map(to_f32)),
            luma,
            chroma,
            scale: both(luma_scale, chroma_scale),
            offset: both(luma_offset, chroma_offset),
        })
    }
}

/// Where a picture is along a side of one of its planes, counted in the
/// plane's samples: all of it on the plane, and some.
#[derive(Clone, Copy)]
struct PlaneSide {
    from: f64,
    length: f64,
    /// The plane's.
    samples: f64,
}

impl PlaneSide {
    /// What a place in the picture (a side of which is 1) is times, and what
    /// is added to it, for where it is in the plane (a side of which is 1).
    fn place(self) -> (f32, f32) {
        (
            to_f32(self.length / self.samples),
            to_f32(self.from / self.samples),
        )
    }

    /// The middles of the first and the last of the picture's samples that
    /// show anything between `from` and `to` (places in the picture), as
    /// places in the plane.
    fn sampled(self, from: f64, to: f64) -> (f32, f32) {
        // A part said to start at a sample starts there, though a third of a
        // side times the side isn't whole.
        let sample = |place: f64| {
            let at = self.from + place * self.length;
            let nearest = at.round();
            if (at - nearest).abs() < 1.0 / 1024.0 {
                nearest
            } else {
                at
            }
        };
        // One at least, as the picture has some length.
        let (its_first, its_end) = (self.from.floor(), (self.from + self.length).ceil());
        let first = sample(from.min(to)).floor().clamp(its_first, its_end - 1.0);
        let end = sample(from.max(to)).ceil().clamp(first + 1.0, its_end);
        (
            to_f32((first + 0.5) / self.samples),
            to_f32((end - 0.5) / self.samples),
        )
    }
}

fn to_f32(v: f64) -> f32 {
    base::numerics::f32_from_f64(v)
}

/// A picture whose planes Viz copied to the GPU: a texture for each, and
/// what a quad samples them with.
#[derive(Clone)]
pub(crate) struct UploadedVideo {
    pub(crate) size: Size,
    /// Y, U and V: kept to be written over when it is used again.
    pub(crate) planes: [Texture; 3],
    pub(crate) bind_group: wgpu::BindGroup,
}

/// A video's picture on the GPU, whosever its planes are: what a quad draws
/// it by.
#[derive(Clone)]
pub(crate) struct VideoPicture {
    pub(crate) config: PlaneConfig,
    /// The planes, which it holds, and their sampler.
    pub(crate) bind_group: wgpu::BindGroup,
    pub(crate) area: PictureArea,
    pub(crate) color_space: YuvColorSpace,
}

impl VideoPicture {
    /// What the picture in `uploaded`'s planes is drawn by.
    pub(crate) fn uploaded(uploaded: &UploadedVideo, color_space: YuvColorSpace) -> Self {
        Self {
            config: PlaneConfig::I420,
            bind_group: uploaded.bind_group.clone(),
            area: PictureArea::whole(uploaded.size),
            color_space,
        }
    }

    /// What a quad of the part `uv_rect` of it is drawn by
    /// ([`VideoUniform::new`]).
    pub(crate) fn uniform(&self, uv_rect: RectF) -> Option<VideoUniform> {
        VideoUniform::new(self.area, self.color_space, uv_rect)
    }
}

#[cfg(test)]
mod tests {
    use protocol::viz::{YuvMatrix, YuvRange};

    use super::*;

    const WHOLE: RectF = RectF::new(0.0, 0.0, 1.0, 1.0);
    const HD: YuvColorSpace = YuvColorSpace {
        matrix: YuvMatrix::Bt709,
        range: YuvRange::Limited,
    };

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
        let of = |size, uv| VideoUniform::new(PictureArea::whole(size), HD, uv).unwrap();
        // 5 by 3 pixels: 3 by 2 samples of U and of V, which are 6 by 4
        // pixels wide.
        let whole = of(Size::new(5, 3), WHOLE);
        assert!(close(whole.luma, [0.1, 0.5 / 3.0, 0.9, 2.5 / 3.0]));
        assert!(close(whole.chroma, [0.5 / 3.0, 0.25, 2.5 / 3.0, 0.75]));
        assert!(close(whole.scale, [1.0, 1.0, 5.0 / 6.0, 0.75]));
        assert_eq!(whole.offset, [0.0; 4]);
        // An even picture's planes are all of the same place.
        let even = of(Size::new(8, 4), WHOLE);
        assert_eq!((even.scale, even.offset), ([1.0; 4], [0.0; 4]));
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

    /// In planes larger than it, a picture is sampled where it is, and no
    /// sample of what is around it is.
    #[test]
    fn a_picture_is_sampled_where_it_is_in_its_planes() {
        let of = |coded_size, visible_rect, uv| {
            let area = PictureArea::within(coded_size, visible_rect).unwrap();
            VideoUniform::new(area, HD, uv).unwrap()
        };
        // Full HD, whose last blocks are half past it.
        let coded = Size::new(1920, 1088);
        let hd_picture = of(coded, Rect::new(0, 0, 1920, 1080), WHOLE);
        assert!(close(
            hd_picture.luma,
            [0.5 / 1920.0, 0.5 / 1088.0, 1919.5 / 1920.0, 1079.5 / 1088.0],
        ));
        assert!(close(
            hd_picture.chroma,
            [0.5 / 960.0, 0.5 / 544.0, 959.5 / 960.0, 539.5 / 544.0],
        ));
        let down = 1080.0 / 1088.0;
        assert!(close(hd_picture.scale, [1.0, down, 1.0, down]));
        assert_eq!(hd_picture.offset, [0.0; 4]);

        // Away from the corner.
        let coded = Size::new(16, 12);
        let inside = Rect::new(4, 2, 8, 6);
        let whole = of(coded, inside, WHOLE);
        assert!(close(
            whole.luma,
            [4.5 / 16.0, 2.5 / 12.0, 11.5 / 16.0, 7.5 / 12.0]
        ));
        assert!(close(
            whole.chroma,
            [2.5 / 8.0, 1.5 / 6.0, 5.5 / 8.0, 3.5 / 6.0]
        ));
        assert!(close(whole.scale, [0.5; 4]));
        assert!(close(whole.offset, [0.25, 1.0 / 6.0, 0.25, 1.0 / 6.0]));
        // And its right half alone, which places in its planes as it does.
        let right = of(coded, inside, RectF::new(0.5, 0.0, 0.5, 1.0));
        assert!(close(
            right.luma,
            [8.5 / 16.0, 2.5 / 12.0, 11.5 / 16.0, 7.5 / 12.0]
        ));
        assert!(close(
            right.chroma,
            [4.5 / 8.0, 1.5 / 6.0, 5.5 / 8.0, 3.5 / 6.0]
        ));
        assert_eq!((right.scale, right.offset), (whole.scale, whole.offset));
        // Past it is its edge, not what is there in the planes.
        let past = of(coded, inside, RectF::new(-1.0, -1.0, 3.0, 3.0));
        assert_eq!((past.luma, past.chroma), (whole.luma, whole.chroma));

        // From an odd pixel, and an odd number of them: the samples of U and
        // V that are half its own are its too.
        let odd = of(coded, Rect::new(5, 3, 4, 3), WHOLE);
        assert!(close(
            odd.luma,
            [5.5 / 16.0, 3.5 / 12.0, 8.5 / 16.0, 5.5 / 12.0]
        ));
        assert!(close(
            odd.chroma,
            [2.5 / 8.0, 1.5 / 6.0, 4.5 / 8.0, 2.5 / 6.0]
        ));
        assert!(close(odd.scale, [0.25; 4]));
        assert!(close(odd.offset, [5.0 / 16.0, 0.25, 5.0 / 16.0, 0.25]));
    }

    /// A picture is some of its planes' samples, and none past them.
    #[test]
    fn a_picture_is_within_its_planes() {
        let coded = Size::new(16, 12);
        let within = |x, y, width, height| {
            PictureArea::within(coded, Rect::new(x, y, width, height)).is_some()
        };
        assert!(within(0, 0, 16, 12) && within(15, 11, 1, 1) && within(3, 5, 13, 7));
        assert_eq!(
            PictureArea::within(coded, Rect::new(0, 0, 16, 12)),
            Some(PictureArea::whole(coded))
        );
        for (x, y, width, height) in [
            (0, 0, 17, 12),
            (0, 0, 16, 13),
            (1, 0, 16, 12),
            (0, 1, 16, 12),
            (-1, 0, 4, 4),
            (0, -1, 4, 4),
            (4, 4, 0, 4),
            (4, 4, 4, 0),
            (16, 0, 1, 1),
            (i32::MAX, 0, u32::MAX, 1),
            (0, 1, 1, u32::MAX),
        ] {
            assert!(!within(x, y, width, height), "{x} {y} {width} {height}");
        }
    }

    #[test]
    fn a_part_of_no_picture_has_none() {
        let area = PictureArea::whole(Size::new(8, 4));
        for uv in [
            RectF::new(f32::NAN, 0.0, 1.0, 1.0),
            RectF::new(0.0, f32::INFINITY, 1.0, 1.0),
            RectF::new(0.0, 0.0, f32::NEG_INFINITY, 1.0),
            RectF::new(0.0, 0.0, 1.0, f32::NAN),
            RectF::new(f32::MAX, 0.0, f32::MAX, 1.0),
        ] {
            assert_eq!(VideoUniform::new(area, HD, uv), None, "{uv:?}");
        }
        let empty = PictureArea::whole(Size::new(0, 4));
        assert_eq!(VideoUniform::new(empty, HD, WHOLE), None);
        // As far as numbers go: still places in the picture.
        let far = RectF::new(f32::MAX, f32::MIN, 1.0, 1.0);
        let far = VideoUniform::new(area, HD, far).unwrap();
        assert!(
            [far.luma, far.chroma]
                .concat()
                .iter()
                .all(|v| (0.0..=1.0).contains(v))
        );
    }

    /// The shader parses and validates as WGSL with what is added to it,
    /// and has an entry point for each way planes are laid out.
    #[test]
    fn the_shader_is_valid_wgsl() {
        use wgpu::naga;
        let source = crate::gpu_context::video_shader();
        let module = naga::front::wgsl::parse_str(&source).expect("parses");
        for config in PlaneConfig::ALL {
            let mut points = module.entry_points.iter();
            assert!(points.any(|point| point.name == config.entry_point()));
        }
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("validates");
    }
}
