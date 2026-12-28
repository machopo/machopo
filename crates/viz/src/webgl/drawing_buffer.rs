//! What a context draws on while its page has bound no framebuffer of its own (Chromium's
//! `DrawingBuffer`, which is in the page's process and has the same done from there).

use std::mem::replace;

use gfx::Size;
use gl_angle::{Current, gl};
use protocol::webgl::{DrawingBufferAttributes, Limits};

use super::context::{Over, lost};
use super::{Picture, Pictures};
use crate::display::SharedImageHandle;

pub(super) struct DrawingBuffer {
    attributes: DrawingBufferAttributes,
    limits: Limits,
    /// Attached to a framebuffer of its own, which is always the one that is bound.
    picture: Picture,
    pictures: Pictures,
    /// What the page clears with.
    clear_color: [f32; 4],
}

impl DrawingBuffer {
    /// For a canvas of `size`, in a context that is `gl`'s and new.
    pub(super) fn new(
        gl: &mut Current<'_>,
        pictures: Pictures,
        attributes: DrawingBufferAttributes,
        limits: Limits,
        size: Size,
    ) -> Result<Self, Over> {
        let size = limits.drawing_buffer(size);
        let picture = pictures.next(gl, size).map_err(lost)?;
        let framebuffer = gl.create_framebuffer();
        gl.bind_framebuffer(gl::GL_FRAMEBUFFER, framebuffer);
        // All of it, as OpenGL begins with what a context is made with.
        gl.viewport(0, 0, side(size.width), side(size.height));
        let this = Self {
            attributes,
            limits,
            picture,
            pictures,
            clear_color: [0.0; 4],
        };
        this.draw_to_picture(gl)?;
        this.clear(gl);
        Ok(this)
    }

    /// The canvas is of `size` now, with nothing on it. The viewport stays as the page has
    /// it.
    pub(super) fn resize(&mut self, gl: &mut Current<'_>, size: Size) -> Result<(), Over> {
        let size = self.limits.drawing_buffer(size);
        let next = self.pictures.next(gl, size).map_err(lost)?;
        // Nobody has seen it.
        let last = replace(&mut self.picture, next);
        gl.delete_texture(last.texture());
        self.draw_to_picture(gl)?;
        self.clear(gl);
        Ok(())
    }

    /// What the page drew till now, for Viz to show, and it goes on with another picture.
    /// None if Viz has lost the device that it is on.
    pub(super) fn show(&mut self, gl: &mut Current<'_>) -> Result<Option<SharedImageHandle>, Over> {
        let size = self.picture.size();
        let next = self.pictures.next(gl, size).map_err(lost)?;
        if self.attributes.is_preserved {
            let (width, height) = (side(size.width), side(size.height));
            gl.copy_texture(self.picture.texture(), next.texture(), width, height);
        }
        let drawn = replace(&mut self.picture, next);
        let shown = self.pictures.show(gl, drawn);
        self.draw_to_picture(gl)?;
        if !self.attributes.is_preserved {
            self.clear(gl);
        }
        Ok(shown)
    }

    /// The page clears with `color` from now on.
    pub(super) fn set_clear_color(&mut self, gl: &mut Current<'_>, color: [f32; 4]) {
        self.clear_color = color;
        let [red, green, blue, alpha] = color;
        gl.clear_color(red, green, blue, alpha);
    }

    fn draw_to_picture(&self, gl: &mut Current<'_>) -> Result<(), Over> {
        gl.framebuffer_texture_2d(
            gl::GL_FRAMEBUFFER,
            gl::GL_COLOR_ATTACHMENT0,
            gl::GL_TEXTURE_2D,
            self.picture.texture(),
            0,
        );
        match gl.check_framebuffer_status(gl::GL_FRAMEBUFFER) {
            gl::GL_FRAMEBUFFER_COMPLETE => Ok(()),
            status => Err(lost(format!("nothing can be drawn: {status:#x}"))),
        }
    }

    /// Has nothing on the picture, whatever the page clears with. All that it can change
    /// of how OpenGL clears is to be set here, and to be as it was afterwards.
    ///
    /// A canvas without alpha has one that is always 1, and that nothing writes: there is
    /// no format without that both devices can have.
    fn clear(&self, gl: &mut Current<'_>) {
        let has_alpha = self.attributes.alpha;
        gl.color_mask([true; 4]);
        gl.clear_color(0.0, 0.0, 0.0, if has_alpha { 0.0 } else { 1.0 });
        gl.clear(gl::GL_COLOR_BUFFER_BIT);
        gl.color_mask([true, true, true, has_alpha]);
        let [red, green, blue, alpha] = self.clear_color;
        gl.clear_color(red, green, blue, alpha);
    }
}

fn side(side: u32) -> i32 {
    i32::try_from(side).unwrap_or(i32::MAX)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gfx::Color;
    use protocol::webgl::{Answer, Data};
    use protocol::webgl::{BufferId, Command, ProgramId, Question, ShaderId, WebGlVersion, push};

    use super::super::context::Context;
    use super::super::pictures::tests::{SIZE, Viz};
    use super::super::tests::with_angle;
    use super::*;
    use crate::wgpu_renderer::drawing_tests;

    const CLEAR: Command<'_> = Command::Clear {
        mask: gl::GL_COLOR_BUFFER_BIT,
    };

    fn clear_color([red, green, blue, alpha]: [f32; 4]) -> Command<'static> {
        Command::ClearColor {
            red,
            green,
            blue,
            alpha,
        }
    }

    fn resize(Size { width, height }: Size) -> Command<'static> {
        Command::Resize { width, height }
    }

    /// What a canvas of `size` shows whose context does each of `frames`.
    fn shown(
        viz: &Viz,
        version: WebGlVersion,
        buffer: DrawingBufferAttributes,
        size: Size,
        frames: Vec<Vec<Command<'static>>>,
    ) -> Vec<SharedImageHandle> {
        let images = Arc::clone(&viz.images);
        with_angle(move |display| {
            let made = Context::new(display, images, version, size, buffer);
            let (mut context, _) = made.map_err(|over| format!("{over:?}")).unwrap();
            let shown = frames.into_iter().enumerate().map(|(frame, commands)| {
                let mut batch = Vec::new();
                for command in &commands {
                    push(&mut batch, command).unwrap();
                }
                context.run(display, &batch).unwrap();
                let shown = context.show(display).unwrap().unwrap();
                let error = context.answer(display, Question::Error);
                let none = Ok(Answer::Error(gl::GL_NO_ERROR));
                assert_eq!(error, none, "{version:?} {buffer:?} {frame}");
                shown
            });
            shown.collect()
        })
    }

    /// The color that all of `image` has over `background`.
    fn color(viz: &mut Viz, image: &SharedImageHandle, background: Color) -> [u8; 4] {
        let pixels = viz.pixels_over(image, background);
        assert!(pixels.iter().all(|pixel| *pixel == pixels[0]));
        pixels[0]
    }

    fn is_near(one: [u8; 4], other: [u8; 4]) -> bool {
        one.iter()
            .zip(other)
            .all(|(one, other)| one.abs_diff(other) <= 1)
    }

    /// With every way that a page may have what it draws on.
    #[test]
    fn a_picture_shows_as_the_page_drew_it_and_the_next_begins_with_nothing_or_that() {
        let _gpu = drawing_tests::gpu();
        let mut viz = Viz::new();
        let background = Color::rgb(0, 0, 200);
        let red = [0.5, 0.0, 0.0, 0.5];
        for bits in 0..8 {
            let buffer = DrawingBufferAttributes {
                alpha: bits & 1 != 0,
                premultiplied_alpha: bits & 2 != 0,
                is_preserved: bits & 4 != 0,
            };
            let first = match (buffer.alpha, buffer.premultiplied_alpha) {
                (true, true) => [128, 0, 100, 255],
                (true, false) => [64, 0, 100, 255],
                (false, _) => [128, 0, 0, 255],
            };
            let nothing = if buffer.alpha {
                [0, 0, 200, 255]
            } else {
                [0, 0, 0, 255]
            };
            let second = if buffer.is_preserved { first } else { nothing };
            for version in [WebGlVersion::One, WebGlVersion::Two] {
                // What the page clears with is as it was, though the picture was cleared.
                let frames = vec![
                    vec![],
                    vec![clear_color(red), CLEAR],
                    vec![],
                    vec![CLEAR],
                    vec![CLEAR, resize(Size::new(20, 10))],
                    vec![CLEAR],
                ];
                let wanted = [nothing, first, second, first, nothing, first];
                let shown = shown(&viz, version, buffer, SIZE, frames);
                for (frame, (image, wanted)) in shown.iter().zip(wanted).enumerate() {
                    let seen = color(&mut viz, image, background);
                    assert!(
                        is_near(seen, wanted),
                        "{version:?} {buffer:?} {frame}: {seen:?} isn't {wanted:?}"
                    );
                }
            }
        }
    }

    /// Of the pictures that it had, only the one that it draws on is in the context: a
    /// texture's number is given again once it is deleted. One that the GPU is to read yet
    /// is there too, so each time it is waited for.
    #[test]
    fn a_context_keeps_no_picture_that_it_drew() {
        let _gpu = drawing_tests::gpu();
        let viz = Viz::new();
        let images = Arc::clone(&viz.images);
        let most = with_angle(move |display| {
            let gpu = images.gpu().unwrap();
            let pictures = Pictures::new(display, images, true);
            let mut context = display.create_context(gl_angle::WebGl::Two).unwrap();
            let mut gl = display.make_current(&mut context).unwrap();
            let limits = Limits {
                max_texture_size: 2048,
                max_viewport_dims: [2048; 2],
                max_vertex_attribs: 16,
            };
            let attributes = DrawingBufferAttributes::default();
            let made = DrawingBuffer::new(&mut gl, pictures, attributes, limits, SIZE);
            let mut buffer = made.map_err(|over| format!("{over:?}")).unwrap();
            let sizes = (1..=20).map(|side| Size::new(side, side));
            let numbers = sizes.map(|size| {
                buffer.resize(&mut gl, size).unwrap();
                let resized = buffer.picture.texture();
                buffer.show(&mut gl).unwrap().unwrap();
                gpu.finish();
                resized.max(buffer.picture.texture())
            });
            numbers.max().unwrap()
        });
        assert!(most < 10, "{most}");
    }

    /// A page draws with its lowest row first, and all of it there is by where it set its
    /// viewport, whatever size the canvas has since.
    #[test]
    fn what_is_drawn_lands_where_the_page_has_it() {
        let _gpu = drawing_tests::gpu();
        let mut viz = Viz::new();
        let (program, vertex, fragment) = (ProgramId(1), ShaderId(1), ShaderId(2));
        let at = "attribute vec2 at; void main() { gl_Position = vec4(at, 0.0, 1.0); }";
        let blue = "void main() { gl_FragColor = vec4(0.0, 0.0, 1.0, 1.0); }";
        let mut begin = vec![Command::CreateProgram { program }];
        for (shader, kind, source) in [
            (vertex, gl::GL_VERTEX_SHADER, at),
            (fragment, gl::GL_FRAGMENT_SHADER, blue),
        ] {
            begin.extend([
                Command::CreateShader { shader, kind },
                Command::ShaderSource { shader, source },
                Command::CompileShader { shader },
                Command::AttachShader { program, shader },
            ]);
        }
        // More than all of what the viewport has.
        let corners = [-1f32, -1., 3., -1., -1., 3.].map(f32::to_ne_bytes);
        let corners = Data(corners.as_flattened().to_vec().leak());
        let (target, buffer) = (gl::GL_ARRAY_BUFFER, BufferId(1));
        begin.extend([
            Command::LinkProgram { program },
            Command::UseProgram {
                program: Some(program),
            },
            Command::CreateBuffer { buffer },
            Command::BindBuffer {
                target,
                buffer: Some(buffer),
            },
            Command::BufferDataFrom {
                target,
                data: corners,
                usage: gl::GL_STATIC_DRAW,
            },
            Command::VertexAttribPointer {
                index: 0,
                size: 2,
                kind: gl::GL_FLOAT,
                normalized: false,
                stride: 0,
                offset: 0,
            },
            Command::EnableVertexAttribArray { index: 0 },
        ]);
        let draw = Command::DrawArrays {
            mode: gl::GL_TRIANGLES,
            first: 0,
            count: 3,
        };
        begin.push(draw);
        // It begins with all of the canvas that it was made with.
        let small = Size::new(20, 10);
        let buffer = DrawingBufferAttributes::default();
        let frames = vec![begin, vec![resize(SIZE), draw], vec![draw]];
        let shown = shown(&viz, WebGlVersion::One, buffer, small, frames);
        let blue = [0, 0, 255, 255];
        assert_eq!(color(&mut viz, &shown[0], Color::WHITE), blue);
        for image in &shown[1..] {
            for (index, pixel) in viz.pixels_over(image, Color::WHITE).iter().enumerate() {
                let index = u32::try_from(index).unwrap();
                let (x, y) = (index % SIZE.width, index / SIZE.width);
                let is_drawn = x < small.width && y >= SIZE.height - small.height;
                let wanted = if is_drawn { blue } else { [255; 4] };
                assert_eq!(*pixel, wanted, "{x}, {y}");
            }
        }
    }

    /// A canvas may be of any size: it has a picture of one that there can be.
    #[test]
    fn a_canvas_of_any_size_has_a_picture() {
        let _gpu = drawing_tests::gpu();
        let mut viz = Viz::new();
        let buffer = DrawingBufferAttributes {
            alpha: false,
            ..Default::default()
        };
        for size in [Size::new(0, 0), Size::new(0, 5), Size::new(u32::MAX, 3)] {
            let frames = vec![vec![], vec![resize(SIZE)], vec![resize(size)]];
            for image in shown(&viz, WebGlVersion::One, buffer, size, frames) {
                assert_eq!(color(&mut viz, &image, Color::WHITE), [0, 0, 0, 255]);
            }
        }
    }

    /// The device that a picture is on may be lost: then it isn't shown, and those after it
    /// are on the next.
    #[test]
    fn it_goes_on_after_vizs_device_is_lost() {
        let _gpu = drawing_tests::gpu();
        let mut viz = Viz::new();
        let images = Arc::clone(&viz.images);
        with_angle(move |display| {
            let buffer = DrawingBufferAttributes {
                is_preserved: true,
                ..Default::default()
            };
            let made = Context::new(display, images, WebGlVersion::One, SIZE, buffer);
            let (mut context, _) = made.map_err(|over| format!("{over:?}")).unwrap();
            let mut batch = Vec::new();
            for command in [clear_color([1.0, 0.0, 0.0, 1.0]), CLEAR] {
                push(&mut batch, &command).unwrap();
            }
            context.run(display, &batch).unwrap();
            let before = context.show(display).unwrap().unwrap();
            viz.lose_device(&before);
            assert!(context.show(display).unwrap().is_none());
            let after = context.show(display).unwrap().unwrap();
            assert_eq!(color(&mut viz, &after, Color::WHITE), [255, 0, 0, 255]);
        });
    }
}
