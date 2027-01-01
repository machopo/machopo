//! The pictures that WebGL draws and Viz shows, with no copy: memory that ANGLE's device
//! and Viz's both have, one at a time (Chromium's shared images of a `DrawingBuffer`,
//! which are `OzoneImageBacking`s then, on macOS `IOSurfaceImageBacking`s and on Windows
//! `D3DImageBacking`s).

#[cfg(target_os = "linux")]
#[path = "pictures/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "pictures/macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "pictures/windows.rs"]
mod platform;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use gfx::{PredefinedColorSpace, Size};
use gl_angle::{Current, Display};
use platform::{AcquiredTexture, SharedTexture, acquire};
pub(super) use platform::{LentTexture, Maker, draw};

use crate::display::SharedImageHandle;
use crate::gpu_context::GpuContext;
use crate::gpu_texture::Texture;
use crate::wgpu_renderer::{
    AlphaType, GpuSharedImages, SurfaceOrigin, UploadedResource, shared_image_of_another,
};

/// One context's: it draws to one while Viz shows another.
pub struct Pictures {
    images: Arc<GpuSharedImages>,
    /// Whether what is drawn to them is multiplied by its alpha.
    alpha_type: AlphaType,
    maker: Maker,
    done: Arc<DoneWith>,
}

/// What Viz has shown and the GPU reads no more. Whoever finds that it doesn't, on whatever
/// thread, puts it here; the context's thread takes it.
#[derive(Default)]
struct DoneWith(Mutex<Done>);

#[derive(Default)]
struct Done {
    /// To draw to again.
    pictures: Vec<Picture>,
    /// The textures of those that went with Viz's device, which are only to be deleted.
    textures: Vec<u32>,
}

impl DoneWith {
    fn lock(&self) -> MutexGuard<'_, Done> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One that is the context's, to draw to. Its texture goes with the context at the latest.
pub struct Picture {
    shared: SharedTexture,
    texture: u32,
    size: Size,
    /// Of the device of Viz's that it is on.
    generation: u64,
    /// What Viz draws it by: since it first did.
    drawn_by: Option<UploadedResource>,
}

impl Picture {
    /// What it is in the context: a texture.
    pub fn texture(&self) -> u32 {
        self.texture
    }

    pub fn size(&self) -> Size {
        self.size
    }
}

impl Pictures {
    /// None yet, for a context of `display`'s, to be shown by the Viz that `images` are of.
    /// `is_premultiplied` says whether what is drawn to them is multiplied by its alpha.
    pub fn new(display: &Display, images: Arc<GpuSharedImages>, is_premultiplied: bool) -> Self {
        let alpha_type = if is_premultiplied {
            AlphaType::Premultiplied
        } else {
            AlphaType::Unpremultiplied
        };
        Self {
            images,
            alpha_type,
            maker: Maker::new(display),
            done: Arc::default(),
        }
    }

    /// One of `size` to draw to by `gl`, the context's: with what it was shown with, if
    /// Viz is done with one, or else a new one, which is transparent. Those of other sizes
    /// that Viz is done with go.
    pub fn next(&self, gl: &mut Current<'_>, size: Size) -> Result<Picture, String> {
        let gpu = self.images.gpu().ok_or("there is no GPU")?;
        // Nothing may have been submitted since the GPU was done with one.
        gpu.still_reads();
        let (next, others, mut gone) = {
            let mut done = self.done.lock();
            let others = done
                .pictures
                .extract_if(.., |picture| !picture.is_of(size, &gpu));
            let others: Vec<_> = others.collect();
            (
                done.pictures.pop(),
                others,
                std::mem::take(&mut done.textures),
            )
        };
        // Not while `done` is locked: as one goes, this thread may find that the GPU is done
        // with another, and put it there.
        gone.extend(others.into_iter().map(|picture| picture.texture));
        for texture in gone {
            gl.delete_texture(texture);
        }
        match next {
            Some(picture) => Ok(picture),
            None => self.make(gl, &gpu, size),
        }
    }

    fn make(&self, gl: &mut Current<'_>, gpu: &GpuContext, size: Size) -> Result<Picture, String> {
        let (shared, texture) = self.maker.make(gl, gpu, size)?;
        Ok(Picture {
            shared,
            texture,
            size,
            generation: gpu.generation,
            drawn_by: None,
        })
    }

    /// `picture`, whose colors stand for those of `color_space`, for Viz to show, with all that
    /// `gl`, the context's, was asked to draw till now: the GPU sees to it that it is drawn
    /// first. It is the context's to draw to again
    /// once the image is let go and the GPU has read it for the last time.
    ///
    /// None if the device that it is on is gone.
    pub fn show(
        &self,
        gl: &mut Current<'_>,
        picture: Picture,
        color_space: PredefinedColorSpace,
    ) -> Option<SharedImageHandle> {
        let gpu = self.images.gpu();
        let Some(gpu) = gpu.filter(|gpu| gpu.generation == picture.generation) else {
            gl.delete_texture(picture.texture);
            return None;
        };
        let acquired = acquire(gl, picture.shared);
        let drawn_by = picture.drawn_by.unwrap_or_else(|| UploadedResource {
            origin: SurfaceOrigin::BottomLeft,
            alpha_type: self.alpha_type,
            ..gpu.sampled(
                picture.size,
                Texture::of_another(acquired.texture().clone()),
            )
        });
        let drawn_by = UploadedResource {
            color_space,
            ..drawn_by
        };
        let shown = Shown {
            gpu: Arc::downgrade(&gpu),
            done: Arc::downgrade(&self.done),
            texture: picture.texture,
            size: picture.size,
            drawn_by: drawn_by.clone(),
            acquired: Some(acquired),
        };
        Some(shared_image_of_another(gpu.generation, drawn_by, shown))
    }
}

impl Picture {
    fn is_of(&self, size: Size, gpu: &GpuContext) -> bool {
        self.size == size && self.generation == gpu.generation
    }
}

/// One that Viz shows, till this is dropped.
struct Shown {
    gpu: Weak<GpuContext>,
    done: Weak<DoneWith>,
    texture: u32,
    size: Size,
    drawn_by: UploadedResource,
    acquired: Option<AcquiredTexture>,
}

impl Drop for Shown {
    fn drop(&mut self) {
        let Some((gpu, acquired)) = self.gpu.upgrade().zip(self.acquired.take()) else {
            // It goes with its device.
            if let Some(done) = self.done.upgrade() {
                done.lock().textures.push(self.texture);
            }
            return;
        };
        let picture = Picture {
            shared: acquired.release(),
            texture: self.texture,
            size: self.size,
            generation: gpu.generation,
            drawn_by: Some(self.drawn_by.clone()),
        };
        // What was drawn of it, and that it is ANGLE's again, may be yet to be done.
        gpu.drop_once_read(GivenBack {
            picture: Some(picture),
            done: self.done.clone(),
        });
    }
}

/// Puts the picture with those that the context may draw to as it is dropped, if there
/// still is one.
struct GivenBack {
    picture: Option<Picture>,
    done: Weak<DoneWith>,
}

impl Drop for GivenBack {
    fn drop(&mut self) {
        if let Some((done, picture)) = self.done.upgrade().zip(self.picture.take()) {
            done.lock().pictures.push(picture);
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::{HashMap, HashSet};
    use std::time::{Duration, Instant};

    use gfx::{Color, RectF};
    use gl_angle::{WebGl, gl};
    use protocol::viz::{
        DrawQuad, Material, ResourceFormat, ResourceId, SharedImage, SharedQuadState,
        TransferableResource,
    };

    #[cfg(target_os = "linux")]
    use viz_platform::linux::test_decoder::HeldQueue;
    #[cfg(target_os = "macos")]
    use viz_platform::macos::test_decoder::HeldQueue;
    #[cfg(windows)]
    use viz_platform::windows::test_decoder::HeldQueue;

    use super::super::tests::{TIMEOUT, with_angle};
    #[cfg(target_os = "linux")]
    use super::platform::{dmabuf_of, planes_of};
    use super::*;
    use crate::display::DirectRenderer as _;
    use crate::surface_aggregator::AggregatedFrame;
    use crate::wgpu_renderer::{WgpuRenderer, drawing_tests};

    pub(crate) const SIZE: Size = Size::new(61, 37);

    /// Viz, with an output of `SIZE`, whose pixels are what an image is.
    pub(crate) struct Viz {
        pub(crate) images: Arc<GpuSharedImages>,
        renderer: WgpuRenderer,
        /// How many images it drew.
        drawn: u64,
    }

    impl Viz {
        pub(crate) fn new() -> Self {
            let images = GpuSharedImages::new();
            let renderer = WgpuRenderer::offscreen(SIZE, Arc::clone(&images)).unwrap();
            Self {
                images,
                renderer,
                drawn: 0,
            }
        }

        /// The pixels of `image`, the uppermost row first, over `background`.
        pub(crate) fn pixels_over(
            &mut self,
            image: &SharedImageHandle,
            background: Color,
        ) -> Vec<[u8; 4]> {
            // It knows an image by this.
            self.drawn += 1;
            let id = ResourceId(self.drawn);
            let all = RectF::new(0.0, 0.0, SIZE.width as f32, SIZE.height as f32);
            let quad = DrawQuad {
                rect: all,
                shared_quad_state: 0,
                material: Material::Texture {
                    resource_id: id,
                    tex_coord_rect: all,
                    nearest_neighbor: true,
                },
            };
            let frame = drawing_tests::frame(SIZE, SharedQuadState::default(), vec![quad]);
            let resource = TransferableResource {
                id,
                size: SIZE,
                format: ResourceFormat::Rgba8Premul,
                shared_image: SharedImage::from_mailbox(protocol::viz::Mailbox(1)),
            };
            let copy = self.renderer.draw_frame_and_copy(&AggregatedFrame {
                render_pass_list: frame.render_pass_list,
                resources: HashMap::from([(id, &resource)]),
                images: HashMap::from([(id, image)]),
                videos: HashMap::new(),
                background_color: background,
                size_in_pixels: SIZE,
                embedded: HashSet::new(),
            });
            let pixels = copy.map_err(|_| "no copy").unwrap().pixels;
            pixels.as_chunks::<4>().0.to_vec()
        }

        /// It moves to a new one as it is to draw `image`.
        pub(crate) fn lose_device(&mut self, image: &SharedImageHandle) {
            self.renderer.lose_context();
            self.pixels(image);
        }

        /// The same with nothing to draw.
        pub(crate) fn replace_device(&mut self) {
            self.renderer.lose_context();
            let frame = drawing_tests::frame(SIZE, SharedQuadState::default(), Vec::new());
            let copy = self.renderer.draw_frame_and_copy(&AggregatedFrame {
                render_pass_list: frame.render_pass_list,
                resources: HashMap::new(),
                images: HashMap::new(),
                videos: HashMap::new(),
                background_color: Color::WHITE,
                size_in_pixels: SIZE,
                embedded: HashSet::new(),
            });
            assert!(copy.is_ok());
        }

        fn pixels(&mut self, image: &SharedImageHandle) -> Vec<[u8; 4]> {
            self.pixels_over(image, Color::WHITE)
        }
    }

    /// What [`draw`] draws with `blue`, each pixel another color, as Viz has them: the
    /// uppermost row first, which is OpenGL's last.
    fn drawn(blue: u8) -> Vec<[u8; 4]> {
        let row = |y| (0..SIZE.width).map(move |x| [x as u8 * 4, y as u8 * 6, blue, 255]);
        (0..SIZE.height).rev().flat_map(row).collect()
    }

    /// Draws all of `picture`.
    fn draw(gl: &mut Current<'_>, picture: &Picture, blue: u8) {
        let program = gl.create_program();
        for (kind, source) in [
            (
                gl::GL_VERTEX_SHADER,
                "#version 300 es
                void main() {
                    vec2 at = vec2(gl_VertexID == 1 ? 3 : -1, gl_VertexID == 2 ? 3 : -1);
                    gl_Position = vec4(at, 0, 1);
                }"
                .to_owned(),
            ),
            (
                gl::GL_FRAGMENT_SHADER,
                format!(
                    "#version 300 es
                    precision highp float;
                    out vec4 color;
                    void main() {{
                        vec2 at = floor(gl_FragCoord.xy) * vec2(4, 6);
                        color = vec4(at, {blue}, 255) / 255.0;
                    }}"
                ),
            ),
        ] {
            let shader = gl.create_shader(kind);
            gl.shader_source(shader, &source);
            gl.compile_shader(shader);
            gl.attach_shader(program, shader);
            gl.delete_shader(shader);
        }
        gl.link_program(program);
        gl.use_program(program);
        onto(gl, picture.texture());
        gl.viewport(0, 0, SIZE.width as i32, SIZE.height as i32);
        gl.draw_arrays(gl::GL_TRIANGLES, 0, 3);
        gl.delete_program(program);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
    }

    /// Has `gl` draw to `texture` from now on.
    fn onto(gl: &mut Current<'_>, texture: u32) {
        let framebuffer = gl.create_framebuffer();
        gl.bind_framebuffer(gl::GL_FRAMEBUFFER, framebuffer);
        let attachment = gl::GL_COLOR_ATTACHMENT0;
        gl.framebuffer_texture_2d(
            gl::GL_FRAMEBUFFER,
            attachment,
            gl::GL_TEXTURE_2D,
            texture,
            0,
        );
        let status = gl.check_framebuffer_status(gl::GL_FRAMEBUFFER);
        assert_eq!(status, gl::GL_FRAMEBUFFER_COMPLETE);
    }

    /// Whether `texture` is one of the context's.
    fn is_there(gl: &mut Current<'_>, texture: u32) -> bool {
        let framebuffer = gl.create_framebuffer();
        gl.bind_framebuffer(gl::GL_FRAMEBUFFER, framebuffer);
        let attachment = gl::GL_COLOR_ATTACHMENT0;
        gl.framebuffer_texture_2d(
            gl::GL_FRAMEBUFFER,
            attachment,
            gl::GL_TEXTURE_2D,
            texture,
            0,
        );
        gl.delete_framebuffer(framebuffer);
        gl.get_error() == gl::GL_NO_ERROR
    }

    /// Whether `texture` was deleted before `new` was made, which may have its name.
    fn is_gone(gl: &mut Current<'_>, texture: u32, new: &Picture) -> bool {
        texture == new.texture() || !is_there(gl, texture)
    }

    /// In every way that the two drivers can both have a picture laid out.
    #[cfg(target_os = "linux")]
    #[test]
    fn viz_shows_what_webgl_drew() {
        let _gpu = drawing_tests::gpu();
        let mut viz = Viz::new();
        let images = Arc::clone(&viz.images);
        let shown = with_angle(move |display| {
            let all = Pictures::new(display, images, true);
            assert!(!all.maker.modifiers.is_empty());
            let mut context = display.create_context(WebGl::Two).unwrap();
            let mut gl = display.make_current(&mut context).unwrap();
            let mut shown = Vec::new();
            for modifier in &all.maker.modifiers {
                let laid_out_so = Pictures {
                    images: Arc::clone(&all.images),
                    alpha_type: all.alpha_type,
                    maker: Maker {
                        modifiers: vec![*modifier],
                    },
                    done: Arc::default(),
                };
                // Some of ANGLE's Viz's driver doesn't have for this.
                let Ok(picture) = laid_out_so.next(&mut gl, SIZE) else {
                    continue;
                };
                assert_eq!(picture.shared.memory().modifier, *modifier);
                assert_eq!(picture.size(), SIZE);
                draw(&mut gl, &picture, 7);
                shown.push((
                    *modifier,
                    laid_out_so
                        .show(&mut gl, picture, PredefinedColorSpace::Srgb)
                        .unwrap(),
                ));
            }
            shown
        });
        assert!(!shown.is_empty());
        for (modifier, image) in &shown {
            assert!(viz.pixels(image) == drawn(7), "laid out by {modifier:#x}");
        }
        println!("laid out in {} ways", shown.len());
    }

    /// Each time once the GPU has drawn it.
    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn viz_shows_what_webgl_drew() {
        let _gpu = drawing_tests::gpu();
        let mut viz = Viz::new();
        for webgl in [WebGl::One, WebGl::Two] {
            let images = Arc::clone(&viz.images);
            let (nothing, shown, waits) = with_angle(move |display| {
                let pictures = Pictures::new(display, images, true);
                let mut context = display.create_context(webgl).unwrap();
                let mut gl = display.make_current(&mut context).unwrap();
                let nothing = pictures.next(&mut gl, SIZE).unwrap();
                let nothing = pictures
                    .show(&mut gl, nothing, PredefinedColorSpace::Srgb)
                    .unwrap();
                let picture = pictures.next(&mut gl, SIZE).unwrap();
                assert_eq!(picture.size(), SIZE);
                onto(&mut gl, picture.texture());
                gl.clear_color(1.0, 0.0, 51.0 / 255.0, 1.0);
                gl.clear(gl::GL_COLOR_BUFFER_BIT);
                let (_, value) = picture.shared.to_signal();
                let acquired = acquire(&mut gl, picture.shared);
                let shared = acquired.release();
                let waits = shared.to_signal().1 > value;
                let picture = Picture { shared, ..picture };
                (
                    nothing,
                    pictures
                        .show(&mut gl, picture, PredefinedColorSpace::Srgb)
                        .unwrap(),
                    waits,
                )
            });
            assert!(waits, "Viz was told of what is drawn");
            let seen = viz.pixels(&shown);
            assert!(seen.iter().all(|pixel| *pixel == [255, 0, 51, 255]));
            let seen = viz.pixels_over(&nothing, Color::rgb(50, 100, 200));
            assert!(seen.iter().all(|pixel| *pixel == [50, 100, 200, 255]));
        }
    }

    /// It draws to one as Viz shows another, and to the first again after.
    #[test]
    fn a_picture_is_drawn_to_again_once_viz_is_done_with_it() {
        let _gpu = drawing_tests::gpu();
        let mut viz = Viz::new();
        let images = Arc::clone(&viz.images);
        let (to_viz, shown) = crossbeam_channel::bounded(0);
        let (viz_is_done, go_on) = crossbeam_channel::bounded(0);
        std::thread::scope(move |scope| {
            let webgl = scope.spawn(move || {
                with_angle(move |display| {
                    let pictures = Pictures::new(display, images, true);
                    let mut context = display.create_context(WebGl::Two).unwrap();
                    let mut gl = display.make_current(&mut context).unwrap();
                    let mut textures = Vec::new();
                    for blue in 0..12 {
                        let picture = pictures.next(&mut gl, SIZE).unwrap();
                        textures.push(picture.texture());
                        draw(&mut gl, &picture, blue);
                        to_viz
                            .send((
                                blue,
                                pictures
                                    .show(&mut gl, picture, PredefinedColorSpace::Srgb)
                                    .unwrap(),
                            ))
                            .unwrap();
                        go_on.recv().unwrap();
                    }
                    textures
                })
            });
            let mut before: Option<(u8, SharedImageHandle)> = None;
            for (blue, image) in shown {
                assert!(viz.pixels(&image) == drawn(blue), "{blue}");
                // The one before is still as it was, though another was drawn since.
                if let Some((blue, image)) = before.replace((blue, image)) {
                    assert!(viz.pixels(&image) == drawn(blue), "{blue}");
                }
                viz.images.gpu().unwrap().finish();
                viz_is_done.send(()).unwrap();
            }
            let textures = webgl.join().unwrap();
            let (first, second) = (textures[0], textures[1]);
            assert_ne!(first, second);
            let in_turn = textures.chunks(2).all(|two| two == [first, second]);
            assert!(in_turn, "{textures:?}");
        });
    }

    /// Viz let go of it, but what it drew by then is on its way to the screen yet.
    #[test]
    fn a_picture_that_the_gpu_is_to_read_yet_isnt_drawn_to() {
        let _gpu = drawing_tests::gpu();
        let viz = Viz::new();
        let images = Arc::clone(&viz.images);
        with_angle(move |display| {
            let pictures = Pictures::new(display, images, true);
            let mut context = display.create_context(WebGl::Two).unwrap();
            let mut gl = display.make_current(&mut context).unwrap();
            let picture = pictures.next(&mut gl, SIZE).unwrap();
            let texture = picture.texture();
            let shown = pictures
                .show(&mut gl, picture, PredefinedColorSpace::Srgb)
                .unwrap();
            let gpu = pictures.images.gpu().unwrap();
            gpu.finish();
            let held = HeldQueue::new(&gpu.queue).unwrap();
            // As Viz draws something from it. Not on Linux, where to give the picture back is
            // submitted, too: a queue that is held takes one, and has whoever comes with
            // another wait, which is who lets it go on.
            #[cfg(not(target_os = "linux"))]
            {
                let _submitting = gpu.submit_lock.lock().unwrap();
                gpu.queue.submit([]);
            }
            drop(shown);
            assert!(gpu.still_reads());
            let other = pictures.next(&mut gl, SIZE).unwrap();
            assert_ne!(other.texture(), texture);
            drop(held);
            // Nothing else looks at what the GPU has done.
            let started = Instant::now();
            while pictures.next(&mut gl, SIZE).unwrap().texture() != texture {
                assert!(started.elapsed() < TIMEOUT);
                std::thread::sleep(Duration::from_millis(1));
            }
        });
    }

    /// The memory of `shared`, as one that is new to ANGLE.
    #[cfg(target_os = "linux")]
    fn as_new(gl: &mut Current<'_>, shared: &SharedTexture) -> u32 {
        let memory = shared.memory();
        let planes = planes_of(&memory);
        gl.create_texture_in(&dmabuf_of(&memory, &planes)).unwrap()
    }

    #[cfg(windows)]
    fn as_new(gl: &mut Current<'_>, shared: &SharedTexture) -> u32 {
        gl.create_texture_in(shared.memory()).unwrap()
    }

    /// Another program may have left its pixels there: nothing of them is shown, nor drawn
    /// with, if the page draws nothing.
    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn a_new_picture_is_transparent_whatever_its_memory_had() {
        let _gpu = drawing_tests::gpu();
        let mut viz = Viz::new();
        for webgl in [WebGl::One, WebGl::Two] {
            let images = Arc::clone(&viz.images);
            let (before, after) = with_angle(move |display| {
                let pictures = Pictures::new(display, images, true);
                let mut context = display.create_context(webgl).unwrap();
                let mut gl = display.make_current(&mut context).unwrap();
                let [before, mut after] = [7u8, 9].map(|blue| {
                    let picture = pictures.next(&mut gl, SIZE).unwrap();
                    onto(&mut gl, picture.texture());
                    gl.clear_color(1.0, 0.0, f32::from(blue) / 255.0, 1.0);
                    gl.clear(gl::GL_COLOR_BUFFER_BIT);
                    picture
                });
                gl.finish();
                let bound = gl.create_texture();
                gl.bind_texture(gl::GL_TEXTURE_2D, bound);
                after.texture = as_new(&mut gl, &after.shared);
                assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
                // The page's own texture is the one that it still has.
                let (rgba, byte) = (gl::GL_RGBA, gl::GL_UNSIGNED_BYTE);
                let own = Some(&[1, 2, 3, 255][..]);
                gl.tex_image_2d(gl::GL_TEXTURE_2D, 0, rgba as i32, 1, 1, 0, rgba, byte, own);
                assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
                onto(&mut gl, bound);
                let mut pixel = [0; 4];
                gl.read_pixels(0, 0, 1, 1, rgba, byte, &mut pixel);
                assert_eq!(pixel, [1, 2, 3, 255]);
                [before, after]
                    .map(|picture| {
                        pictures
                            .show(&mut gl, picture, PredefinedColorSpace::Srgb)
                            .unwrap()
                    })
                    .into()
            });
            let seen = viz.pixels(&before);
            assert!(seen.iter().all(|pixel| *pixel == [255, 0, 7, 255]));
            let nothing = [50, 100, 200, 255];
            let [red, green, blue, _] = nothing;
            let seen = viz.pixels_over(&after, Color::rgb(red, green, blue));
            assert!(seen.iter().all(|pixel| *pixel == nothing), "{:?}", seen[0]);
        }
    }

    /// As one goes, its thread waits for the GPU, and is told there that the GPU is done
    /// with another. On Windows it may be told as well, but by no wait that this could hold.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_picture_is_given_back_while_another_goes() {
        let _gpu = drawing_tests::gpu();
        let viz = Viz::new();
        let images = Arc::clone(&viz.images);
        with_angle(move |display| {
            let pictures = Pictures::new(display, images, true);
            let mut context = display.create_context(WebGl::Two).unwrap();
            let mut gl = display.make_current(&mut context).unwrap();
            let gpu = pictures.images.gpu().unwrap();
            let [goes, given_back] = [(); 2].map(|()| {
                let picture = pictures.next(&mut gl, SIZE).unwrap();
                (picture.texture(), acquire(&mut gl, picture.shared))
            });
            let released = |(texture, acquired): (u32, AcquiredTexture)| Picture {
                shared: acquired.release(),
                texture,
                size: SIZE,
                generation: gpu.generation,
                drawn_by: None,
            };
            let given_back = released(given_back);
            let texture = given_back.texture();
            gpu.finish();
            let held = HeldQueue::new(&gpu.queue).unwrap();
            let goes = released(goes);
            gpu.drop_once_read(GivenBack {
                picture: Some(given_back),
                done: Arc::downgrade(&pictures.done),
            });
            pictures.done.lock().pictures.push(goes);
            // The GPU goes on once this waits for it. Too early, and nothing is seen here.
            let goes_on = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                drop(held);
            });
            pictures
                .next(&mut gl, Size::new(SIZE.width * 2, SIZE.height))
                .unwrap();
            goes_on.join().unwrap();
            gpu.finish();
            let again = pictures.next(&mut gl, SIZE).unwrap();
            assert_eq!(again.texture(), texture);
        });
    }

    /// Of a size that isn't drawn any more, or of a device that is gone, none is kept.
    #[test]
    fn pictures_that_are_of_no_use_go() {
        let _gpu = drawing_tests::gpu();
        let mut viz = Viz::new();
        let images = Arc::clone(&viz.images);
        let kept = |pictures: &Pictures| pictures.done.lock().pictures.len();
        with_angle(move |display| {
            let pictures = Pictures::new(display, images, true);
            let mut context = display.create_context(WebGl::Two).unwrap();
            let mut gl = display.make_current(&mut context).unwrap();
            let next = |gl: &mut Current<'_>, size| pictures.next(gl, size).unwrap();
            let first = next(&mut gl, SIZE);
            let texture = first.texture();
            let shown = pictures
                .show(&mut gl, first, PredefinedColorSpace::Srgb)
                .unwrap();
            assert_eq!(kept(&pictures), 0, "it is shown");
            drop(shown);
            let lost = pictures.images.gpu().unwrap();
            lost.finish();
            assert!(!lost.still_reads());
            assert_eq!(kept(&pictures), 1);
            let size = Size::new(SIZE.width * 2, SIZE.height);
            let larger = next(&mut gl, size);
            assert_eq!(larger.size(), size);
            assert_eq!(kept(&pictures), 0);
            assert!(is_gone(&mut gl, texture, &larger));
            assert!(pictures.next(&mut gl, Size::new(0, 1)).is_err());

            let [early, late, never] = [(); 3].map(|()| next(&mut gl, SIZE));
            let textures = [&early, &late, &never].map(Picture::texture);
            let [early, late] = [early, late].map(|picture| {
                let shown = pictures
                    .show(&mut gl, picture, PredefinedColorSpace::Srgb)
                    .unwrap();
                viz.pixels(&shown);
                shown
            });
            viz.lose_device(&early);
            assert!(
                pictures
                    .show(&mut gl, never, PredefinedColorSpace::Srgb)
                    .is_none()
            );
            // As one that someone still has the device of when it is let go, and one that
            // nobody has.
            drop(early);
            drop(lost);
            drop(late);
            assert_eq!(kept(&pictures), 1);
            assert_eq!(pictures.done.lock().textures, [textures[1]]);
            assert_eq!(
                textures.map(|texture| is_there(&mut gl, texture)),
                [true, true, false]
            );
            let on_the_new = next(&mut gl, SIZE);
            assert_eq!(kept(&pictures), 0);
            for texture in textures {
                assert!(is_gone(&mut gl, texture, &on_the_new));
            }
            draw(&mut gl, &on_the_new, 5);
            // It is still shown when its context goes, and goes after.
            let shown = pictures
                .show(&mut gl, on_the_new, PredefinedColorSpace::Srgb)
                .unwrap();
            drop((pictures, context));
            assert!(viz.pixels(&shown) == drawn(5));
        });
    }
}
