//! The pictures of videos and canvases that a context's textures get: Viz's device makes them
//! what the page asked for, in a texture that ANGLE has as well, and ANGLE copies them from
//! there. None of them is in the memory of the page's process, but for the videos' that are
//! decoded there.

use std::cell::OnceCell;
use std::sync::{Arc, Weak};

use gfx::Size;
use gl_angle::{Current, Display};
use protocol::viz::chroma_size;
use protocol::webgl::{CanvasConversion, VideoConversion};

use super::context::{Over, lost};
use super::pictures::{LentTexture, Maker, draw};
use crate::canvases_for_webgl::AwaitedCanvas;
use crate::gpu_context::GpuContext;
use crate::gpu_texture::Texture;
use crate::picture_reader::PictureToRead;
use crate::video::{UploadedVideo, VideoPicture};
use crate::webgl_converter;
use crate::wgpu_renderer::{GpuSharedImages, UploadedResource, uploaded};

/// One context's.
pub(super) struct Sources {
    images: Arc<GpuSharedImages>,
    maker: Maker,
    /// Viz's device, that all of this is on.
    device: OnceCell<Weak<GpuContext>>,
    /// The planes of a video's that a decoder left in memory.
    planes: Option<UploadedVideo>,
    converted: Option<Converted>,
    /// There was no room for the picture that is meant.
    has_no_room: bool,
}

/// The last picture, as textures get it.
struct Converted {
    lent: LentTexture,
    /// What it is in the context.
    texture: u32,
    size: Size,
    /// ANGLE was asked to read it since it was drawn.
    is_read: bool,
    /// The picture that is meant is in it: else that isn't to be had.
    is_there: bool,
}

/// A picture that a decoder left, on the GPU or in the context's planes, or one that a canvas
/// has, and what is to be made of it.
pub(super) enum Left {
    /// None if it isn't there any more, as the canvas's may not be.
    OnGpu(Option<PictureToRead>, VideoConversion),
    InPlanes(VideoConversion),
    OnCanvas(Arc<AwaitedCanvas>, CanvasConversion),
}

/// The same with what it is drawn by.
enum Picture<'a> {
    Video(VideoPicture, &'a VideoConversion),
    Canvas(&'a UploadedResource, CanvasConversion),
}

impl Picture<'_> {
    /// How large it is as textures get it.
    fn size(&self) -> Size {
        match self {
            Self::Video(picture, conversion) => picture.upright_size(conversion.rotation),
            Self::Canvas(picture, _) => picture.size,
        }
    }

    /// What draws it so over all of `target`. None if there is nothing of it.
    fn converted(&self, gpu: &GpuContext, target: &wgpu::Texture) -> Option<wgpu::CommandBuffer> {
        match self {
            Self::Video(picture, conversion) => picture.converted(gpu, conversion, target),
            Self::Canvas(picture, conversion) => Some(webgl_converter::for_texture(
                gpu,
                picture,
                *conversion,
                target,
            )),
        }
    }
}

impl Sources {
    pub(super) fn new(display: &Display, images: Arc<GpuSharedImages>) -> Self {
        Self {
            images,
            maker: Maker::new(display),
            device: OnceCell::new(),
            planes: None,
            converted: None,
            has_no_room: false,
        }
    }

    /// Viz's device, if it is the one that the first picture was on: else all contexts are
    /// about to be lost.
    fn gpu(&self) -> Option<Arc<GpuContext>> {
        let gpu = self.images.gpu()?;
        let first = self.device.get_or_init(|| Arc::downgrade(&gpu));
        is_same(first, &gpu).then_some(gpu)
    }

    /// How much of the GPU's memory it has, in bytes.
    pub(super) fn bytes(&self) -> u64 {
        let planes = self.planes.as_ref().map_or(0, |its| planes_bytes(its.size));
        planes.saturating_add(self.converted_bytes())
    }

    fn converted_bytes(&self) -> u64 {
        self.converted.as_ref().map_or(0, |its| rgb_bytes(its.size))
    }

    /// The same once there are planes for a picture of `size`.
    pub(super) fn bytes_with_planes(&self, size: Size) -> u64 {
        planes_bytes(size).saturating_add(self.converted_bytes())
    }

    /// The same once textures can have what is `left`.
    pub(super) fn bytes_with(&self, left: &Left) -> u64 {
        let Some((picture, _)) = self.picture(left) else {
            return self.bytes();
        };
        let planes = self.planes.as_ref().map_or(0, |its| planes_bytes(its.size));
        planes.saturating_add(rgb_bytes(picture.size()))
    }

    /// Has planes for a picture of `size`.
    pub(super) fn make_planes(&mut self, size: Size) {
        self.planes = None;
        self.planes = self.gpu().and_then(|gpu| {
            let (video, error) = gpu.scoped("a video for WebGL", || gpu.video(size));
            // The context's memory has them (`Self::bytes`).
            let planes = video.planes.map(Texture::uncounted);
            error.is_none().then_some(UploadedVideo { planes, ..video })
        });
    }

    /// There is no room for those of the picture that comes.
    pub(super) fn has_no_room_for_planes(&mut self) {
        self.planes = None;
        self.has_no_room();
    }

    pub(super) fn has_planes(&self, size: Size) -> bool {
        self.planes.as_ref().is_some_and(|its| its.size == size)
    }

    /// `samples` are the rows from `row` on of one of the planes, of a picture of `size`.
    pub(super) fn write_rows(
        &self,
        size: Size,
        plane: u32,
        row: u32,
        samples: &[u8],
    ) -> Result<(), Over> {
        let side = if plane == 0 { size } else { chroma_size(size) };
        let bytes = u32::try_from(samples.len()).ok();
        let rows = bytes.and_then(|bytes| bytes.checked_div(side.width));
        let is_right = |rows: &u32| {
            let end = row.checked_add(*rows);
            rows.checked_mul(side.width) == bytes && end.is_some_and(|end| end <= side.height)
        };
        let plane = usize::try_from(plane).ok().filter(|plane| *plane < 3);
        let (Some(rows), Some(plane)) = (rows.filter(is_right), plane) else {
            return Err(lost("a video has no such rows"));
        };
        let Some((gpu, planes)) = self.gpu().zip(self.planes.as_ref()) else {
            return Ok(());
        };
        let Some(texture) = planes.planes.get(plane).filter(|_| planes.size == size) else {
            return Ok(());
        };
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y: row, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            samples,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(side.width),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: side.width,
                height: rows,
                depth_or_array_layers: 1,
            },
        );
        Ok(())
    }

    /// The picture that is `left` with what it is drawn by, and its device: none if that is
    /// gone, or no longer Viz's.
    fn picture<'a>(&self, left: &'a Left) -> Option<(Picture<'a>, Arc<GpuContext>)> {
        let gpu = self.gpu()?;
        let picture = match left {
            Left::OnGpu(picture, conversion) => {
                let picture = picture.as_ref()?.on(&gpu, conversion.color_space)?;
                Picture::Video(picture, conversion)
            }
            Left::InPlanes(conversion) => {
                let planes = self.planes.as_ref()?;
                let picture = VideoPicture::uploaded(planes, conversion.color_space);
                Picture::Video(picture, conversion)
            }
            Left::OnCanvas(canvas, conversion) => {
                Picture::Canvas(uploaded(&gpu, canvas.image()?)?, *conversion)
            }
        };
        Some((picture, gpu))
    }

    /// There is no room for what the picture that is meant would be made.
    pub(super) fn has_no_room(&mut self) {
        self.is_not_there();
        self.has_no_room = true;
    }

    fn is_not_there(&mut self) {
        if let Some(converted) = &mut self.converted {
            converted.is_there = false;
        }
    }

    /// What is `left` is the picture that textures get from now on.
    pub(super) fn convert(&mut self, gl: &mut Current<'_>, left: Left) {
        self.is_not_there();
        // It stays so for one that there were no planes for.
        self.has_no_room &= matches!(left, Left::InPlanes(_)) && self.planes.is_none();
        let Some((picture, gpu)) = self.picture(&left) else {
            return;
        };
        let _span = trace_event::trace_event!("WebGl::ConvertSource");
        let size = picture.size();
        if self.converted.as_ref().is_some_and(|its| its.size != size)
            && let Some(before) = self.converted.take()
        {
            gl.delete_texture(before.texture);
        }
        let drawn = self.draw(gl, &gpu, &picture, size);
        if let Err(error) = drawn {
            tracing::warn!(%error, "viz: a video or a canvas isn't made a texture");
        }
        // A canvas's is drawn on again once it is let go of, by what the GPU is asked for after
        // this: there is nothing to wait for.
        if let Left::OnGpu(Some(picture), _) = left {
            // The decoder writes over it once it has it back.
            picture.drop_once_read(&gpu);
        }
    }

    fn draw(
        &mut self,
        gl: &mut Current<'_>,
        gpu: &GpuContext,
        picture: &Picture<'_>,
        size: Size,
    ) -> Result<(), String> {
        let converted = match &mut self.converted {
            Some(converted) => converted,
            none => {
                let (lent, texture) = self.maker.lend(gl, gpu, size)?;
                none.insert(Converted {
                    lent,
                    texture,
                    size,
                    // ANGLE may have cleared it.
                    is_read: true,
                    is_there: false,
                })
            }
        };
        let (drawn, error) = gpu.scoped("a picture for WebGL", || {
            let commands = picture.converted(gpu, converted.lent.target());
            let commands = commands.ok_or("there is nothing of it")?;
            let to = (&mut converted.lent, converted.texture);
            draw(gl, gpu, to, converted.is_read, commands)
        });
        drawn?;
        converted.is_read = false;
        converted.is_there = error.is_none();
        Ok(())
    }

    /// The `level` of `to`, a texture that is large enough, has the picture from `at` on, or
    /// is as it was if there is none. Not if there was no room for that.
    #[must_use]
    pub(super) fn copy_to(
        &mut self,
        gl: &mut Current<'_>,
        to: u32,
        level: i32,
        at: [i32; 2],
        size: [i32; 2],
    ) -> bool {
        if let Some(converted) = self.converted.as_mut().filter(|its| its.is_there) {
            converted.is_read = true;
            gl.copy_sub_texture(converted.texture, to, level, at, size);
        }
        !self.has_no_room
    }
}

fn is_same(one: &Weak<GpuContext>, gpu: &Arc<GpuContext>) -> bool {
    std::ptr::eq(one.as_ptr(), Arc::as_ptr(gpu))
}

/// 4 bytes a pixel.
fn rgb_bytes(size: Size) -> u64 {
    pixels(size).saturating_mul(4)
}

/// A byte for each of Y, and for each of the two colors of four pixels.
fn planes_bytes(size: Size) -> u64 {
    pixels(size).saturating_add(pixels(chroma_size(size)).saturating_mul(2))
}

fn pixels(size: Size) -> u64 {
    u64::from(size.width).saturating_mul(u64::from(size.height))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crossbeam_channel::{TryRecvError, bounded};
    use gfx::{Rect, VideoRotation};
    use gl_angle::gl;
    use protocol::viz::{ChildProcessId, DecodedPictureId, VideoDecoderId};
    use protocol::webgl::{
        Command, Data, DrawingBufferAttributes, Part, Plain, Texels, WebGlVersion,
    };

    #[cfg(target_os = "linux")]
    use viz_platform::linux::test_decoder::SlowWork;

    use super::super::context::Context;
    use super::super::drawing_buffer::tests::{error, new, run};
    use super::super::pictures::tests::Viz;
    use super::super::tests::with_angle;
    use super::super::textures::{own, read_all, read_one};
    use super::*;
    use crate::canvases_for_webgl::CanvasToGive;
    use crate::canvases_for_webgl::tests::{canvas, given};
    use crate::wgpu_renderer::drawing_tests;
    use crate::wgpu_renderer::drawing_tests::video::decoded::{
        Later, Textures, on_gpu_till, surrounded,
    };
    use crate::wgpu_renderer::drawing_tests::video::{
        ALL_COLOR_SPACES, HD, Picture, assert_within,
    };

    const UPRIGHT: VideoConversion = VideoConversion {
        color_space: HD,
        rotation: VideoRotation::None,
        is_flipped: false,
    };
    const ROTATIONS: [VideoRotation; 4] = [
        VideoRotation::None,
        VideoRotation::Quarter,
        VideoRotation::Half,
        VideoRotation::ThreeQuarters,
    ];
    const FLAT: u32 = gl::GL_TEXTURE_2D;
    const PROCESS: ChildProcessId = ChildProcessId(7);
    const PICTURE: DecodedPictureId = DecodedPictureId {
        decoder: VideoDecoderId(1),
        number: 1,
    };

    /// The part `visible` of what a decoder left on the GPU in `textures`.
    fn on_gpu(images: &GpuSharedImages, textures: &Textures, visible: Rect) -> PictureToRead {
        on_gpu_till(images, textures, visible, ())
    }

    /// All rows of `picture`'s planes, so many of each at a time.
    fn rows(picture: &Picture, count: usize) -> Vec<Command<'_>> {
        let mut commands = Vec::new();
        for (plane, its) in (0..).zip(&picture.planes) {
            let pieces = its.samples.chunks(its.size.width as usize * count);
            for (at, samples) in pieces.enumerate() {
                commands.push(Command::VideoRows {
                    size: picture.size(),
                    plane,
                    row: (at * count) as u32,
                    samples: Data(samples),
                });
            }
        }
        commands
    }

    fn tex_image(level: i32, format: u32, [width, height]: [i32; 2]) -> Command<'static> {
        Command::TexImage {
            part: Part::All,
            target: FLAT,
            level,
            internal_format: format.cast_signed(),
            size: [width, height, 1],
            border: 0,
            format: if format == gl::GL_RGB8 {
                gl::GL_RGB
            } else {
                gl::GL_RGBA
            },
            kind: gl::GL_UNSIGNED_BYTE,
            pixels: Texels::Picture,
        }
    }

    fn tex_sub_image(format: u32, [x, y]: [i32; 2], [width, height]: [i32; 2]) -> Command<'static> {
        Command::TexSubImage {
            part: Part::All,
            target: FLAT,
            level: 0,
            at: [x, y, 0],
            size: [width, height, 1],
            format,
            kind: gl::GL_UNSIGNED_BYTE,
            pixels: Texels::Picture,
        }
    }

    fn sides(size: Size) -> [i32; 2] {
        [size.width, size.height].map(u32::cast_signed)
    }

    #[track_caller]
    fn assert_all(actual: &[[u8; 4]], expected: &[[u8; 4]], what: impl std::fmt::Debug) {
        assert_eq!(actual.len(), expected.len());
        for (at, (actual, expected)) in actual.iter().zip(expected).enumerate() {
            assert_within(2, *actual, *expected, (&what, at));
        }
    }

    fn with_context(
        version: WebGlVersion,
        task: impl FnOnce(&mut Display, &mut Context, &Arc<GpuSharedImages>) + Send + 'static,
    ) {
        let viz = Viz::new();
        let images = Arc::clone(&viz.images);
        with_angle(move |display| {
            let buffer = DrawingBufferAttributes::default();
            let (mut context, _) = new(display, &images, version, Size::new(4, 4), buffer);
            run(display, &mut context, &own(gl::GL_RGBA));
            task(display, &mut context, &images);
        });
    }

    /// Whichever way its decoder left it, and however it is to be turned: also one whose
    /// sides are odd, and of another size than the one before.
    #[test]
    fn a_texture_gets_a_videos_picture_upright_or_upside_down() {
        let _gpu = drawing_tests::gpu();
        for version in [WebGlVersion::One, WebGlVersion::Two] {
            with_context(version, move |display, context, images| {
                let sizes = [Size::new(24, 14), Size::new(13, 7)];
                let all = ROTATIONS.into_iter().zip(ALL_COLOR_SPACES);
                for (salt, (rotation, color_space)) in (0..).zip(all) {
                    let picture = Picture::varied(sizes[salt as usize % 2], color_space, salt);
                    let (coded, visible) = surrounded(&picture);
                    let device = images.decoding_device().unwrap();
                    let textures = Textures::each(&device, &coded);
                    let lefts = std::iter::once(None).chain(textures.iter().map(Some));
                    for (left, is_flipped) in lefts.flat_map(|left| [(left, false), (left, true)]) {
                        let conversion = VideoConversion {
                            color_space,
                            rotation,
                            is_flipped,
                        };
                        match left {
                            Some(textures) => {
                                let left = on_gpu(images, textures, visible);
                                context
                                    .takes_picture(display, Left::OnGpu(Some(left), conversion))
                                    .unwrap();
                            }
                            None => {
                                let mut commands = rows(&picture, 3);
                                commands.push(Command::Video(conversion));
                                run(display, context, &commands);
                            }
                        }
                        let size = sides(rotation.turned(picture.size()));
                        run(display, context, &[tex_image(0, gl::GL_RGBA, size)]);
                        let has = read_all(display, context, size);
                        let what = (version, left, conversion);
                        assert_eq!(error(display, context), gl::GL_NO_ERROR, "{what:?}");
                        assert_all(&has, &picture.converted(&conversion), what);
                    }
                }
            });
        }
    }

    #[test]
    fn a_part_of_a_texture_gets_it_and_what_is_wrong_is_told() {
        let _gpu = drawing_tests::gpu();
        with_context(WebGlVersion::Two, |display, context, _| {
            let picture = Picture::varied(Size::new(6, 4), HD, 1);
            let all = picture.converted(&UPRIGHT);
            let mut commands = rows(&picture, 4);
            commands.push(Command::Video(UPRIGHT));
            run(display, context, &commands);
            for (format, of) in [(gl::GL_RGB8, gl::GL_RGB), (gl::GL_RGBA8, gl::GL_RGBA)] {
                let nothing = Command::TexImage {
                    part: Part::All,
                    target: FLAT,
                    level: 0,
                    internal_format: format.cast_signed(),
                    size: [9, 7, 1],
                    border: 0,
                    format: of,
                    kind: gl::GL_UNSIGNED_BYTE,
                    pixels: Texels::Zeros,
                };
                run(display, context, &[nothing]);
                let other = if of == gl::GL_RGB {
                    gl::GL_RGBA
                } else {
                    gl::GL_RGB
                };
                for (wrong, error_is) in [
                    (tex_sub_image(of, [4, 0], [6, 4]), gl::GL_INVALID_VALUE),
                    (tex_sub_image(of, [0, -1], [6, 4]), gl::GL_INVALID_VALUE),
                    (
                        tex_sub_image(other, [0, 0], [6, 4]),
                        gl::GL_INVALID_OPERATION,
                    ),
                    // It is no larger.
                    (tex_sub_image(of, [0, 0], [7, 4]), gl::GL_INVALID_VALUE),
                ] {
                    run(display, context, std::slice::from_ref(&wrong));
                    assert_eq!(error(display, context), error_is, "{wrong:?}");
                    assert_eq!(error(display, context), gl::GL_NO_ERROR, "{wrong:?}");
                }
                let alpha = if of == gl::GL_RGB { 255 } else { 0 };
                let empty = [0, 0, 0, alpha];
                assert_eq!(read_one(display, context, [9, 7]), empty);
                run(display, context, &[tex_sub_image(of, [2, 3], [6, 4])]);
                assert_eq!(error(display, context), gl::GL_NO_ERROR);
                let has = read_all(display, context, [9, 7]);
                for (at, pixel) in has.into_iter().enumerate() {
                    let (x, y) = ((at % 9).checked_sub(2), (at / 9).checked_sub(3));
                    let of_picture = x.filter(|x| *x < 6).zip(y);
                    let is = of_picture.map_or(empty, |(x, y)| all[y * 6 + x]);
                    assert_within(2, pixel, is, (of, at));
                }
                // One that isn't made leaves what is there.
                let mut wrong = tex_image(0, format, [6, 4]);
                if let Command::TexImage { border, .. } = &mut wrong {
                    *border = 1;
                }
                let has = read_all(display, context, [9, 7]);
                run(display, context, &[wrong]);
                assert_eq!(error(display, context), gl::GL_INVALID_VALUE);
                assert_eq!(read_all(display, context, [9, 7]), has);
            }
            // Another of its levels: the first is as it was.
            run(display, context, &[tex_image(1, gl::GL_RGBA8, [6, 4])]);
            let level = Command::FramebufferTexture2D {
                target: gl::GL_FRAMEBUFFER,
                attachment: gl::GL_COLOR_ATTACHMENT0,
                texture_target: FLAT,
                texture: Some(super::super::textures::TEXTURE),
                level: 1,
            };
            let first = tex_image(0, gl::GL_RGBA8, [6, 4]);
            let small = Command::TexImage {
                part: Part::All,
                target: FLAT,
                level: 0,
                internal_format: gl::GL_RGBA8.cast_signed(),
                size: [12, 8, 1],
                border: 0,
                format: gl::GL_RGBA,
                kind: gl::GL_UNSIGNED_BYTE,
                pixels: Texels::Zeros,
            };
            // With all its levels there, or none but the first is to be drawn to.
            let levels = Command::Plain(Plain::TexParameteri {
                target: FLAT,
                name: gl::GL_TEXTURE_MAX_LEVEL,
                value: 1,
            });
            run(display, context, &[small, levels, level]);
            assert_all(
                &read_all(display, context, [6, 4]),
                &all,
                "the second level",
            );
            // One that can't be made gets nothing.
            let wrong = Command::TexImage {
                part: Part::All,
                target: FLAT,
                level: 0,
                internal_format: gl::GL_RGBA8.cast_signed(),
                size: [6, 4, 1],
                border: 1,
                format: gl::GL_RGBA,
                kind: gl::GL_UNSIGNED_BYTE,
                pixels: Texels::Picture,
            };
            run(display, context, &[wrong, first]);
            assert_eq!(error(display, context), gl::GL_INVALID_VALUE);
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
        });
    }

    /// Those of formats that ANGLE copies on the CPU too, as Direct3D's of sRGB, each time
    /// that the picture is another in the same texture of Viz's.
    #[test]
    fn a_texture_of_any_format_gets_each_picture() {
        let _gpu = drawing_tests::gpu();
        with_context(WebGlVersion::Two, |display, context, _| {
            for format in [gl::GL_RGBA8, gl::GL_SRGB8_ALPHA8, gl::GL_RGBA4, gl::GL_RGB8] {
                for salt in 0..4 {
                    let picture = Picture::varied(Size::new(12, 8), HD, salt);
                    let mut commands = rows(&picture, 8);
                    commands.push(Command::Video(UPRIGHT));
                    commands.push(tex_image(0, format, [12, 8]));
                    run(display, context, &commands);
                    assert_eq!(error(display, context), gl::GL_NO_ERROR, "{format:#x}");
                    let has = read_all(display, context, [12, 8]);
                    let of_format = if format == gl::GL_RGBA4 { 17 } else { 2 };
                    for (at, (has, is)) in has.iter().zip(picture.converted(&UPRIGHT)).enumerate() {
                        assert_within(of_format, *has, is, (format, salt, at));
                    }
                }
            }
        });
    }

    /// Nor what there was before.
    #[test]
    fn a_picture_that_isnt_there_any_more_is_nothing() {
        let _gpu = drawing_tests::gpu();
        with_context(WebGlVersion::One, |display, context, images| {
            let size = [8, 8];
            let texture = [tex_image(0, gl::GL_RGBA, size)];
            // Before there was any.
            for conversion in [None, Some(UPRIGHT)] {
                let commands = conversion.map(Command::Video);
                run(display, context, commands.as_slice());
                run(display, context, &texture);
                assert_eq!(read_one(display, context, size), [0; 4]);
            }
            let gray = Picture::solid(Size::new(8, 8), HD, [126, 128, 128]);
            let (coded, visible) = surrounded(&gray);
            let device = images.decoding_device().unwrap();
            let textures = &Textures::each(&device, &coded)[0];
            for _ in 0..2 {
                let left = on_gpu(images, textures, visible);
                context
                    .takes_picture(display, Left::OnGpu(Some(left), UPRIGHT))
                    .unwrap();
                run(display, context, &texture);
                assert_within(
                    2,
                    read_one(display, context, size),
                    [128, 128, 128, 255],
                    "",
                );
                context
                    .takes_picture(display, Left::OnGpu(None, UPRIGHT))
                    .unwrap();
                run(display, context, &texture);
                assert_eq!(read_one(display, context, size), [0; 4]);
            }
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
        });
    }

    /// Planes, and what they are made: of the last picture alone.
    #[test]
    fn videos_have_their_share_of_a_contexts_memory() {
        let _gpu = drawing_tests::gpu();
        with_context(WebGlVersion::Two, |display, context, images| {
            const PLANES: u64 = 16 * 8 + 2 * 8 * 4;
            const RGB: u64 = 16 * 8 * 4;
            let canvas = context.bytes();
            let large = Picture::solid(Size::new(16, 8), HD, [126, 128, 128]);
            let small = Picture::solid(Size::new(4, 2), HD, [235, 128, 128]);
            let shown = |picture| {
                let mut commands = rows(picture, 4);
                commands.push(Command::Video(UPRIGHT));
                commands
            };
            run(display, context, &rows(&large, 4));
            assert_eq!(context.bytes(), canvas + PLANES);
            run(display, context, &shown(&large));
            assert_eq!(context.bytes(), canvas + PLANES + RGB);
            run(display, context, &shown(&large));
            assert_eq!(context.bytes(), canvas + PLANES + RGB);
            run(display, context, &shown(&small));
            assert_eq!(context.bytes(), canvas + (8 + 2 * 2) + 8 * 4);
            // One that a decoder left has its planes elsewhere.
            let (coded, visible) = surrounded(&large);
            let device = images.decoding_device().unwrap();
            let textures = &Textures::each(&device, &coded)[0];
            let left = on_gpu(images, textures, visible);
            context
                .takes_picture(display, Left::OnGpu(Some(left), UPRIGHT))
                .unwrap();
            assert_eq!(context.bytes(), canvas + (8 + 2 * 2) + RGB);

            run(display, context, &shown(&small));
            let texture = [tex_image(0, gl::GL_RGBA8, [4, 2])];
            run(display, context, &texture);
            assert_eq!(read_one(display, context, [4, 2]), [255; 4]);
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
            let has = context.bytes();
            // Neither one's planes, nor what they would be made, nor what another is made.
            for room in [has, has - 12 + PLANES - 1, has - 12 - 32 + PLANES + RGB - 1] {
                context.has_room(room);
                run(display, context, &shown(&large));
                assert!(context.bytes() <= room);
                assert_eq!(error(display, context), gl::GL_NO_ERROR, "{room}");
                // Each texture that is to have it.
                for texture in [&texture[0], &tex_sub_image(gl::GL_RGBA, [0, 0], [4, 2])] {
                    run(display, context, std::slice::from_ref(texture));
                    assert_eq!(error(display, context), gl::GL_OUT_OF_MEMORY, "{room}");
                    assert_eq!(error(display, context), gl::GL_NO_ERROR, "{room}");
                    assert_eq!(read_one(display, context, [4, 2]), [0; 4], "{room}");
                }
                context.has_room(u64::MAX);
                run(display, context, &shown(&small));
                run(display, context, &texture);
                assert_eq!(read_one(display, context, [4, 2]), [255; 4]);
                assert_eq!(error(display, context), gl::GL_NO_ERROR, "{room}");
            }
            context.has_room(has - 32 + RGB - 1);
            let left = on_gpu(images, textures, visible);
            context
                .takes_picture(display, Left::OnGpu(Some(left), UPRIGHT))
                .unwrap();
            assert_eq!(context.bytes(), has);
            run(display, context, &texture);
            assert_eq!(error(display, context), gl::GL_OUT_OF_MEMORY);
            // One that isn't there any more is another matter.
            context
                .takes_picture(display, Left::OnGpu(None, UPRIGHT))
                .unwrap();
            run(display, context, &texture);
            context.has_room(has - 32 + RGB);
            let left = on_gpu(images, textures, visible);
            context
                .takes_picture(display, Left::OnGpu(Some(left), UPRIGHT))
                .unwrap();
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
        });
    }

    const AS_IT_IS: CanvasConversion = CanvasConversion {
        is_flipped: false,
        is_unpremultiplied: false,
    };

    /// What a canvas may have: of each alpha, and no more of a color than that.
    fn varied(size: Size) -> Vec<[u8; 4]> {
        let pixel = |at: u32| {
            let alpha = [255, 128, 0, 51, 254][at as usize % 5];
            let part = |times: u32| (at * times % (alpha + 1)) as u8;
            [part(5), part(11), part(29), alpha as u8]
        };
        (0..size.width * size.height).map(pixel).collect()
    }

    /// Each way that it is to be had: also one whose sides are odd, and of another size than
    /// the one before.
    #[test]
    fn a_texture_gets_what_a_canvas_has() {
        let _gpu = drawing_tests::gpu();
        for version in [WebGlVersion::One, WebGlVersion::Two] {
            with_context(version, move |display, context, images| {
                for size in [Size::new(17, 6), Size::new(5, 9)] {
                    let pixels = varied(size);
                    let image = given(canvas(images, size, pixels.as_flattened()));
                    let all = [(false, false), (false, true), (true, false), (true, true)];
                    for (is_flipped, is_unpremultiplied) in all {
                        let conversion = CanvasConversion {
                            is_flipped,
                            is_unpremultiplied,
                        };
                        let left = Left::OnCanvas(Arc::clone(&image), conversion);
                        context.takes_picture(display, left).unwrap();
                        let texture = tex_image(0, gl::GL_RGBA, sides(size));
                        run(display, context, &[texture]);
                        assert_eq!(error(display, context), gl::GL_NO_ERROR);
                        let mut rows: Vec<_> = pixels.chunks(size.width as usize).collect();
                        if is_flipped {
                            rows.reverse();
                        }
                        let is = |pixel: [u8; 4]| match pixel {
                            [.., 0] => [0; 4],
                            [red, green, blue, alpha] if is_unpremultiplied => {
                                let of_all = |part: u8| {
                                    (f32::from(part) * 255.0 / f32::from(alpha)).round() as u8
                                };
                                [of_all(red), of_all(green), of_all(blue), alpha]
                            }
                            pixel => pixel,
                        };
                        let wanted: Vec<_> = rows.concat().into_iter().map(is).collect();
                        let has = read_all(display, context, sides(size));
                        assert_all(&has, &wanted, (version, size, conversion));
                    }
                }
            });
        }
    }

    /// Nor what there was before: a video's, or another canvas's.
    #[test]
    fn a_canvas_that_isnt_there_is_nothing() {
        let _gpu = drawing_tests::gpu();
        with_context(WebGlVersion::One, |display, context, images| {
            let size = Size::new(8, 8);
            let red = [255, 0, 0, 255];
            let texture = [tex_image(0, gl::GL_RGBA, sides(size))];
            let gray = Picture::solid(size, HD, [126, 128, 128]);
            let mut video = rows(&gray, 8);
            video.push(Command::Video(UPRIGHT));
            for is_video in [true, false] {
                if is_video {
                    run(display, context, &video);
                } else {
                    let image = given(canvas(images, size, &red.repeat(64)));
                    let left = Left::OnCanvas(image, AS_IT_IS);
                    context.takes_picture(display, left).unwrap();
                }
                run(display, context, &texture);
                let had = read_one(display, context, sides(size));
                assert_within(
                    2,
                    had,
                    if is_video { [128, 128, 128, 255] } else { red },
                    "",
                );
                let (_, none) = CanvasToGive::new(|| ());
                let left = Left::OnCanvas(none, AS_IT_IS);
                context.takes_picture(display, left).unwrap();
                run(display, context, &texture);
                assert_eq!(read_one(display, context, sides(size)), [0; 4]);
            }
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
        });
    }

    /// What a canvas's is made counts as a video's does, and the canvas's own doesn't.
    #[test]
    fn a_canvass_picture_has_its_share_of_a_contexts_memory() {
        let _gpu = drawing_tests::gpu();
        with_context(WebGlVersion::Two, |display, context, images| {
            let of = |size: Size| {
                let pixels = [255].repeat(size.checked_byte_size().unwrap());
                Left::OnCanvas(given(canvas(images, size, &pixels)), AS_IT_IS)
            };
            let (large, small) = (Size::new(16, 8), Size::new(4, 2));
            let none = context.bytes();
            context.takes_picture(display, of(large)).unwrap();
            assert_eq!(context.bytes(), none + 16 * 8 * 4);
            context.takes_picture(display, of(small)).unwrap();
            assert_eq!(context.bytes(), none + 4 * 2 * 4);
            let texture = [tex_image(0, gl::GL_RGBA8, [4, 2])];
            run(display, context, &texture);
            assert_eq!(read_one(display, context, [4, 2]), [255; 4]);

            let has = context.bytes();
            let room = has - 4 * 2 * 4 + 16 * 8 * 4;
            context.has_room(room - 1);
            context.takes_picture(display, of(large)).unwrap();
            assert_eq!(context.bytes(), has);
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
            run(display, context, &texture);
            assert_eq!(error(display, context), gl::GL_OUT_OF_MEMORY);
            assert_eq!(read_one(display, context, [4, 2]), [0; 4]);
            context.has_room(room);
            context.takes_picture(display, of(large)).unwrap();
            run(display, context, &texture);
            assert_eq!(read_one(display, context, [4, 2]), [255; 4]);
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
        });
    }

    /// No renderer sends them.
    #[test]
    fn rows_that_no_picture_has() {
        let _gpu = drawing_tests::gpu();
        with_context(WebGlVersion::One, |display, context, _| {
            let size = Size::new(5, 3);
            let mut sent = |size, plane, row, len: usize| {
                let mut batch = Vec::new();
                let samples = Data(&[9; 64][..len]);
                let rows = Command::VideoRows {
                    size,
                    plane,
                    row,
                    samples,
                };
                protocol::webgl::push(&mut batch, &rows).unwrap();
                context.run(display, &batch)
            };
            for (plane, row, len) in [(0, 0, 15), (0, 2, 5), (1, 0, 6), (2, 1, 3), (0, 3, 0)] {
                assert_eq!(sent(size, plane, row, len), Ok(()), "{plane} {row} {len}");
            }
            for (plane, row, len) in [
                (0, 0, 14),
                (0, 1, 15),
                (0, 3, 5),
                (0, u32::MAX, 5),
                (0, 4, 0),
                (1, 0, 9),
                (2, 2, 3),
                (3, 0, 3),
                (u32::MAX, 0, 3),
            ] {
                let is_lost = matches!(sent(size, plane, row, len), Err(Over::Lost(_)));
                assert!(is_lost, "{plane} {row} {len}");
            }
            for size in [
                Size::new(0, 3),
                Size::new(5, 0),
                Size::new(1 << 20, 1 << 20),
            ] {
                assert!(
                    matches!(sent(size, 0, 0, 0), Err(Over::Lost(_))),
                    "{size:?}"
                );
            }
        });
    }

    /// Viz has another device once it lost one, and nothing of the one is of use on the other.
    /// Nothing is left either of what another size was made in.
    #[test]
    fn what_there_was_on_another_device_isnt_there() {
        let _gpu = drawing_tests::gpu();
        with_angle(move |display| {
            let mut viz = Viz::new();
            let mut context = display.create_context(gl_angle::WebGl::Two).unwrap();
            let mut videos = Sources::new(display, Arc::clone(&viz.images));
            let mut next = Sources::new(display, Arc::clone(&viz.images));
            let mut gl = display.make_current(&mut context).unwrap();
            let picture = Picture::solid(Size::new(8, 4), HD, [126, 128, 128]);
            let left = |images: &GpuSharedImages| {
                let device = images.decoding_device().unwrap();
                let whole = Rect::new(0, 0, 8, 4);
                let left = on_gpu(images, &Textures::each(&device, &picture)[0], whole);
                Left::OnGpu(Some(left), UPRIGHT)
            };
            videos.convert(&mut gl, left(&viz.images));
            assert_eq!(videos.bytes(), 8 * 4 * 4);
            let made = videos.converted.as_ref().unwrap().texture;
            let small = Size::new(2, 2);
            videos.make_planes(small);
            assert!(videos.has_planes(small));
            let planes = &videos.planes.as_ref().unwrap().planes;
            let counted = planes.each_ref().map(Texture::counted);
            assert_eq!(counted, [None; 3], "the context's memory has them");
            videos.convert(&mut gl, Left::InPlanes(UPRIGHT));
            assert!(videos.converted.as_ref().unwrap().is_there);
            let has = videos.converted.as_ref().unwrap().texture;
            // Its number is free again: nothing else is bound by one.
            gl.bind_texture(FLAT, made);
            let is_free = gl.get_error() == gl::GL_INVALID_OPERATION;
            assert!(made == has || is_free);

            let of_first = left(&viz.images);
            let canvas_of_first = given(canvas(&viz.images, small, &[255; 16]));
            viz.replace_device();
            next.convert(&mut gl, of_first);
            assert_eq!(next.bytes(), 0);
            next.convert(&mut gl, Left::OnCanvas(canvas_of_first, AS_IT_IS));
            assert_eq!(next.bytes(), 0);
            next.convert(&mut gl, left(&viz.images));
            assert_eq!(next.bytes(), 8 * 4 * 4);
            // One that has begun on the first is about to be lost.
            videos.make_planes(small);
            assert!(!videos.has_planes(small));
            videos.convert(&mut gl, left(&viz.images));
            assert!(!videos.converted.as_ref().unwrap().is_there);
        });
    }

    /// Till then it has nothing else written to it.
    #[test]
    fn a_decoder_has_its_picture_back_once_the_gpu_has_read_it() {
        let _gpu = drawing_tests::gpu();
        with_context(WebGlVersion::Two, |display, context, images| {
            let device = images.decoding_device().unwrap();
            let picture = Picture::solid(Size::new(8, 8), HD, [126, 128, 128]);
            let textures = &Textures::each(&device, &picture)[0];
            let (give_back, given_back) = bounded::<()>(0);
            let whole = Rect::new(0, 0, 8, 8);
            let left = on_gpu_till(images, textures, whole, give_back);
            let gpu = images.gpu().unwrap();
            gpu.finish();
            let later = Later::new(&gpu);
            context
                .takes_picture(display, Left::OnGpu(Some(left), UPRIGHT))
                .unwrap();
            let is_back = given_back.try_recv() == Err(TryRecvError::Disconnected);
            assert!(!is_back || later.is_now());
            gpu.finish();
            assert!(!gpu.still_reads());
            assert_eq!(given_back.try_recv(), Err(TryRecvError::Disconnected));
        });
    }

    /// The page and Viz are done with its image before the GPU has read it for a texture, and
    /// it is Viz that finds it has, in the midst of submitting a frame.
    #[test]
    fn a_picture_whose_image_is_gone_goes_back_as_viz_submits() {
        let _gpu = drawing_tests::gpu();
        with_context(WebGlVersion::Two, |display, context, images| {
            let device = images.decoding_device().unwrap();
            let picture = Picture::solid(Size::new(8, 8), HD, [126, 128, 128]);
            let textures = &Textures::each(&device, &picture)[0];
            let (give_back, given_back) = bounded::<()>(0);
            let whole = Rect::new(0, 0, 8, 8);
            let its = device.picture(textures.planes(), whole, give_back);
            images.add_decoded_picture(PROCESS, PICTURE, its.unwrap());
            let image = images.take_decoded_picture(PROCESS, PICTURE, HD).unwrap();
            let left = images.decoded_picture_to_read(PROCESS, PICTURE).unwrap();
            let gpu = images.gpu().unwrap();
            gpu.finish();
            let later = Later::new(&gpu);
            context
                .takes_picture(display, Left::OnGpu(Some(left), UPRIGHT))
                .unwrap();
            drop(image);
            images.release_decoded_picture(PROCESS, PICTURE);
            let is_back = move || given_back.try_recv() == Err(TryRecvError::Disconnected);
            assert!(!is_back() || later.is_now());
            let (say, said) = bounded(1);
            std::thread::spawn(move || {
                while !is_back() {
                    let _submitting = gpu.submit_lock.lock().unwrap();
                    gpu.queue.submit([]);
                }
                say.send(()).unwrap();
            });
            if said.recv_timeout(Duration::from_secs(30)).is_err() {
                // All that is here waits for that lock too as it goes: no test would end.
                eprintln!("the thread that submits waits for itself");
                std::process::abort();
            }
        });
    }

    /// The GPU begins with the picture only once it is let to: what is copied is what it
    /// draws then.
    #[test]
    fn a_texture_gets_the_picture_once_viz_has_drawn_it() {
        let _gpu = drawing_tests::gpu();
        with_context(WebGlVersion::Two, |display, context, images| {
            let size = [8, 8];
            let of = |y| Picture::solid(Size::new(8, 8), HD, [y, 128, 128]);
            for (y, gray) in [(235, 255), (126, 128)] {
                let picture = of(y);
                run(display, context, &rows(&picture, 8));
                let gpu = images.gpu().unwrap();
                gpu.finish();
                let _later = Later::new(&gpu);
                let texture = tex_image(0, gl::GL_RGBA8, size);
                run(display, context, &[Command::Video(UPRIGHT), texture]);
                let has = read_one(display, context, size);
                assert_within(2, has, [gray, gray, gray, 255], y);
            }
        });
    }

    /// Nor does Viz draw the next one where ANGLE has yet to read this one.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_texture_keeps_the_picture_when_viz_draws_the_next() {
        let _gpu = drawing_tests::gpu();
        with_context(WebGlVersion::Two, |display, context, images| {
            let size = [8, 8];
            let shown = |context: &mut Context, display: &mut Display, y| {
                let picture = Picture::solid(Size::new(8, 8), HD, [y, 128, 128]);
                let mut commands = rows(&picture, 8);
                commands.push(Command::Video(UPRIGHT));
                run(display, context, &commands);
            };
            shown(context, display, 126);
            let gpu = images.gpu().unwrap();
            // Mesa's on the CPU does everything in turn.
            let Some(slow) = SlowWork::new(&gpu.adapter).unwrap() else {
                return;
            };
            context.wait_for(display, slow.fence().unwrap());
            run(display, context, &[tex_image(0, gl::GL_RGBA8, size)]);
            shown(context, display, 235);
            let has = read_one(display, context, size);
            assert!(slow.is_done(), "ANGLE has waited for it");
            assert_within(2, has, [128, 128, 128, 255], "the first");
            run(display, context, &[tex_image(0, gl::GL_RGBA8, size)]);
            assert_eq!(read_one(display, context, size), [255; 4]);
        });
    }
}
