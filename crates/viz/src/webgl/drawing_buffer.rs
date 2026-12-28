//! What a context draws on while its page has bound no framebuffer of its own (Chromium's
//! `DrawingBuffer`, which is in the page's process and has the same done from there).

use std::mem::replace;

use gfx::Size;
use gl_angle::{Current, WebGl, gl};
use protocol::webgl::{DrawingBufferAttributes, Limits};

use super::context::{Over, lost};
use super::{Picture, Pictures};
use crate::display::SharedImageHandle;

/// How many samples a pixel has where the page wants smooth edges: as many as with the
/// other engines, or as many as there can be.
const SAMPLES: i32 = 4;

pub(super) struct DrawingBuffer {
    attributes: DrawingBufferAttributes,
    limits: Limits,
    size: Size,
    pictures: Pictures,
    /// Has the colors that are shown next.
    picture: Picture,
    /// What the page draws to, unless it has bound one of its own.
    framebuffer: u32,
    /// The page's own, while that is bound.
    of_page: Option<u32>,
    /// The colors are drawn to these, if the page has several samples a pixel, and else to
    /// the picture.
    samples: Option<Samples>,
    /// A renderbuffer with the depths and the stencils, or the one of them that the page
    /// wants.
    depth_stencil: Option<u32>,
    /// Which of the colors the page has written.
    color_mask: [bool; 4],
    /// Whether a shader's color goes to the canvas at all: else it is as if none of them were
    /// written.
    has_color: bool,
}

/// Several of each pixel, in a renderbuffer. The picture gets their mean once it is to be
/// shown, by a framebuffer of its own.
#[derive(Clone, Copy)]
struct Samples {
    count: i32,
    renderbuffer: u32,
    resolved: u32,
}

/// What decides how OpenGL clears, but for which colors are written.
#[derive(Clone, Copy)]
struct Clearing {
    color: [f32; 4],
    depth: f32,
    stencil: i32,
    is_depth_written: bool,
    stencil_mask: u32,
    has_scissors: bool,
    /// Nothing is drawn, nor cleared: only WebGL 2 can have it so.
    is_discarded: bool,
}

impl Clearing {
    /// As the page has it.
    fn of(gl: &mut Current<'_>) -> Self {
        let mut color = [0.0; 4];
        let mut depth = [0.0];
        gl.get_floats(gl::GL_COLOR_CLEAR_VALUE, &mut color);
        gl.get_floats(gl::GL_DEPTH_CLEAR_VALUE, &mut depth);
        let [depth] = depth;
        let [stencil, is_depth_written, stencil_mask] = [
            gl::GL_STENCIL_CLEAR_VALUE,
            gl::GL_DEPTH_WRITEMASK,
            gl::GL_STENCIL_WRITEMASK,
        ]
        .map(|name| integer(gl, name));
        Self {
            color,
            depth,
            stencil,
            is_depth_written: is_depth_written != 0,
            stencil_mask: stencil_mask.cast_unsigned(),
            has_scissors: gl.is_enabled(gl::GL_SCISSOR_TEST),
            is_discarded: gl.webgl() == WebGl::Two && gl.is_enabled(gl::GL_RASTERIZER_DISCARD),
        }
    }

    fn set(self, gl: &mut Current<'_>) {
        let [red, green, blue, alpha] = self.color;
        gl.clear_color(red, green, blue, alpha);
        gl.clear_depth(self.depth);
        gl.clear_stencil(self.stencil);
        gl.depth_mask(self.is_depth_written);
        // What is cleared goes by this one, whichever way things face.
        gl.stencil_mask_separate(gl::GL_FRONT, self.stencil_mask);
        turn(gl, gl::GL_SCISSOR_TEST, self.has_scissors);
        if gl.webgl() == WebGl::Two {
            turn(gl, gl::GL_RASTERIZER_DISCARD, self.is_discarded);
        }
    }
}

fn turn(gl: &mut Current<'_>, capability: u32, is_on: bool) {
    if is_on {
        gl.enable(capability);
    } else {
        gl.disable(capability);
    }
}

fn integer(gl: &mut Current<'_>, name: u32) -> i32 {
    let mut integer = [0];
    gl.get_integers(name, &mut integer);
    let [integer] = integer;
    integer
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
        gl.enable_drawing_buffers();
        let picture = pictures.next(gl, size).map_err(lost)?;
        let count = if attributes.antialias {
            integer(gl, gl::GL_MAX_SAMPLES).min(SAMPLES)
        } else {
            0
        };
        let samples = (count > 1).then(|| Samples {
            count,
            renderbuffer: gl.create_renderbuffer(),
            resolved: gl.create_framebuffer(),
        });
        let has_more = attributes.depth || attributes.stencil;
        let depth_stencil = has_more.then(|| gl.create_renderbuffer());
        let framebuffer = gl.create_framebuffer();
        gl.bind_framebuffer(gl::GL_FRAMEBUFFER, framebuffer);
        // All of it, as OpenGL begins with what a context is made with.
        gl.viewport(0, 0, side(size.width), side(size.height));
        gl.scissor(0, 0, side(size.width), side(size.height));
        let this = Self {
            attributes,
            limits,
            size,
            pictures,
            picture,
            framebuffer,
            of_page: None,
            samples,
            depth_stencil,
            color_mask: [true; 4],
            has_color: true,
        };
        this.make_room(gl);
        this.draw_to_picture(gl)?;
        this.clear(gl);
        Ok(this)
    }

    /// Whether a pixel has several samples.
    pub(super) fn is_antialiased(&self) -> bool {
        self.samples.is_some()
    }

    /// The page draws to `framebuffer` from now on, and none is the canvas.
    pub(super) fn bind_framebuffer(&mut self, gl: &mut Current<'_>, framebuffer: Option<u32>) {
        self.of_page = framebuffer;
        self.bind_pages(gl);
        self.mask_colors(gl);
    }

    /// The page's `framebuffer` is no more: if it was bound, the canvas is now, where OpenGL
    /// has what isn't there.
    pub(super) fn framebuffer_deleted(&mut self, gl: &mut Current<'_>, framebuffer: u32) {
        if self.of_page == Some(framebuffer) {
            self.bind_framebuffer(gl, None);
        }
    }

    pub(super) fn is_bound(&self) -> bool {
        self.of_page.is_none()
    }

    /// Whether what is read is the canvas and has no alpha: that of the picture is no
    /// business of the page's.
    pub(super) fn is_read_without_alpha(&self) -> bool {
        self.is_bound() && !self.attributes.alpha
    }

    /// Does `read`, which reads the pixels of what is bound. Of the canvas they are the
    /// picture's: OpenGL ES doesn't read where a pixel has several samples.
    pub(super) fn read<T>(
        &self,
        gl: &mut Current<'_>,
        read: impl FnOnce(&mut Current<'_>) -> T,
    ) -> T {
        let Some(samples) = self.samples.filter(|_| self.is_bound()) else {
            return read(gl);
        };
        self.resolve(gl, samples);
        gl.bind_framebuffer(gl::GL_FRAMEBUFFER, samples.resolved);
        let result = read(gl);
        gl.bind_framebuffer(gl::GL_FRAMEBUFFER, self.framebuffer);
        result
    }

    fn bind_pages(&self, gl: &mut Current<'_>) {
        let framebuffer = self.of_page.unwrap_or(self.framebuffer);
        gl.bind_framebuffer(gl::GL_FRAMEBUFFER, framebuffer);
    }

    /// The canvas is of `size` now, with nothing on it. The viewport stays as the page has
    /// it.
    pub(super) fn resize(&mut self, gl: &mut Current<'_>, size: Size) -> Result<(), Over> {
        gl.bind_framebuffer(gl::GL_FRAMEBUFFER, self.framebuffer);
        self.size = self.limits.drawing_buffer(size);
        let next = self.pictures.next(gl, self.size).map_err(lost)?;
        // Nobody has seen it.
        let last = replace(&mut self.picture, next);
        gl.delete_texture(last.texture());
        self.make_room(gl);
        self.draw_to_picture(gl)?;
        self.clear(gl);
        self.bind_pages(gl);
        Ok(())
    }

    /// What the page drew till now, for Viz to show, and it goes on with another picture.
    /// None if Viz has lost the device that it is on.
    pub(super) fn show(&mut self, gl: &mut Current<'_>) -> Result<Option<SharedImageHandle>, Over> {
        let next = self.pictures.next(gl, self.size).map_err(lost)?;
        gl.bind_framebuffer(gl::GL_FRAMEBUFFER, self.framebuffer);
        if let Some(samples) = self.samples {
            self.resolve(gl, samples);
        } else if self.attributes.is_preserved {
            let (width, height) = (side(self.size.width), side(self.size.height));
            gl.copy_texture(self.picture.texture(), next.texture(), width, height);
        }
        let drawn = replace(&mut self.picture, next);
        let shown = self.pictures.show(gl, drawn);
        self.draw_to_picture(gl)?;
        if !self.attributes.is_preserved {
            self.clear(gl);
        }
        self.bind_pages(gl);
        Ok(shown)
    }

    /// The page has `mask` of the colors written from now on.
    pub(super) fn set_color_mask(&mut self, gl: &mut Current<'_>, mask: [bool; 4]) {
        self.color_mask = mask;
        self.mask_colors(gl);
    }

    /// Which of what the page draws to has a shader's colors from now on. The canvas is one,
    /// `GL_BACK`, and it is an error to say anything else but that or nothing then.
    pub(super) fn set_draw_buffers(
        &mut self,
        gl: &mut Current<'_>,
        buffers: &[u32],
    ) -> Result<(), u32> {
        if !self.is_bound() {
            gl.draw_buffers(buffers);
            return Ok(());
        }
        self.has_color = match buffers {
            [gl::GL_BACK] => true,
            [gl::GL_NONE] => false,
            _ => return Err(gl::GL_INVALID_OPERATION),
        };
        self.mask_colors(gl);
        Ok(())
    }

    /// What the page is told `name` is, where what it is here is none of its doing.
    pub(super) fn integers(&self, name: u32) -> Option<Vec<i32>> {
        match name {
            gl::GL_ALPHA_BITS if self.is_read_without_alpha() => Some(vec![0]),
            gl::GL_COLOR_WRITEMASK => Some(self.color_mask.map(i32::from).to_vec()),
            gl::GL_DRAW_BUFFER0 if self.is_bound() => {
                let buffer = if self.has_color {
                    gl::GL_BACK
                } else {
                    gl::GL_NONE
                };
                Some(vec![buffer.cast_signed()])
            }
            _ => None,
        }
    }

    /// Gives the renderbuffers room for as many pixels as there are.
    fn make_room(&self, gl: &mut Current<'_>) {
        let bound = integer(gl, gl::GL_RENDERBUFFER_BINDING).cast_unsigned();
        if let Some(Samples { renderbuffer, .. }) = self.samples {
            self.attach(gl, gl::GL_COLOR_ATTACHMENT0, gl::GL_RGBA8, renderbuffer);
        }
        if let Some(renderbuffer) = self.depth_stencil {
            let (attachment, format) = match self.attributes {
                DrawingBufferAttributes { depth: false, .. } => {
                    (gl::GL_STENCIL_ATTACHMENT, gl::GL_STENCIL_INDEX8)
                }
                DrawingBufferAttributes { stencil: false, .. } => {
                    (gl::GL_DEPTH_ATTACHMENT, gl::GL_DEPTH_COMPONENT24)
                }
                _ => (gl::GL_DEPTH_STENCIL_ATTACHMENT, gl::GL_DEPTH24_STENCIL8),
            };
            self.attach(gl, attachment, format, renderbuffer);
        }
        gl.bind_renderbuffer(gl::GL_RENDERBUFFER, bound);
    }

    fn attach(&self, gl: &mut Current<'_>, attachment: u32, format: u32, renderbuffer: u32) {
        let target = gl::GL_RENDERBUFFER;
        let (width, height) = (side(self.size.width), side(self.size.height));
        let samples = self.samples.map_or(0, |samples| samples.count);
        gl.bind_renderbuffer(target, renderbuffer);
        gl.renderbuffer_storage_multisample(target, samples, format, width, height);
        gl.framebuffer_renderbuffer(gl::GL_FRAMEBUFFER, attachment, target, renderbuffer);
    }

    /// Has what the page draws from now on go to the picture, sooner or later. An error if
    /// it can't draw at all.
    fn draw_to_picture(&self, gl: &mut Current<'_>) -> Result<(), Over> {
        if let Some(Samples { resolved, .. }) = self.samples {
            gl.bind_framebuffer(gl::GL_FRAMEBUFFER, resolved);
        }
        gl.framebuffer_texture_2d(
            gl::GL_FRAMEBUFFER,
            gl::GL_COLOR_ATTACHMENT0,
            gl::GL_TEXTURE_2D,
            self.picture.texture(),
            0,
        );
        is_complete(gl)?;
        if self.samples.is_some() {
            gl.bind_framebuffer(gl::GL_FRAMEBUFFER, self.framebuffer);
            is_complete(gl)?;
        }
        Ok(())
    }

    /// Gives the picture the pixels of what the page drew: the canvas is bound, but not any
    /// more afterwards.
    fn resolve(&self, gl: &mut Current<'_>, Samples { resolved, .. }: Samples) {
        let has_scissors = gl.is_enabled(gl::GL_SCISSOR_TEST);
        gl.disable(gl::GL_SCISSOR_TEST);
        gl.bind_framebuffer(gl::GL_DRAW_FRAMEBUFFER, resolved);
        gl.resolve_framebuffer(side(self.size.width), side(self.size.height));
        turn(gl, gl::GL_SCISSOR_TEST, has_scissors);
    }

    /// Has nothing on the canvas, whatever the page has set for how it draws and clears,
    /// which is as it was afterwards.
    ///
    /// A canvas without alpha has one that is always 1, and that nothing writes: there is
    /// no format without that both devices can have.
    fn clear(&self, gl: &mut Current<'_>) {
        let pages = Clearing::of(gl);
        let nothing = Clearing {
            color: [0.0, 0.0, 0.0, if self.attributes.alpha { 0.0 } else { 1.0 }],
            depth: 1.0,
            stencil: 0,
            is_depth_written: true,
            stencil_mask: u32::MAX,
            has_scissors: false,
            is_discarded: false,
        };
        nothing.set(gl);
        gl.color_mask(true, true, true, true);
        gl.clear(gl::GL_COLOR_BUFFER_BIT | gl::GL_DEPTH_BUFFER_BIT | gl::GL_STENCIL_BUFFER_BIT);
        pages.set(gl);
        self.mask_colors(gl);
    }

    fn mask_colors(&self, gl: &mut Current<'_>) {
        let [red, green, blue, alpha] = self
            .color_mask
            .map(|is_written| is_written && (self.has_color || !self.is_bound()));
        // One of the page's own may have an alpha.
        let has_alpha = self.attributes.alpha || !self.is_bound();
        gl.color_mask(red, green, blue, alpha && has_alpha);
    }
}

/// An error if nothing can be drawn to the framebuffer that is bound.
fn is_complete(gl: &mut Current<'_>) -> Result<(), Over> {
    match gl.check_framebuffer_status(gl::GL_FRAMEBUFFER) {
        gl::GL_FRAMEBUFFER_COMPLETE => Ok(()),
        status => Err(lost(format!("nothing can be drawn: {status:#x}"))),
    }
}

fn side(side: u32) -> i32 {
    i32::try_from(side).unwrap_or(i32::MAX)
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::Arc;

    use gfx::Color;
    use gl_angle::Display;
    use protocol::webgl::{
        Answer, BufferId, Command, Created, Data, Numbers, Plain, ProgramId, Question, ShaderId,
        WebGlVersion, push,
    };

    use super::super::context::Context;
    use super::super::pictures::tests::{SIZE, Viz};
    use super::super::tests::with_angle;
    use super::*;
    use crate::wgpu_renderer::{GpuSharedImages, drawing_tests};

    pub(in crate::webgl) const CLEAR: Command<'_> = Command::Clear {
        mask: gl::GL_COLOR_BUFFER_BIT,
    };

    pub(in crate::webgl) fn clear_color([red, green, blue, alpha]: [f32; 4]) -> Command<'static> {
        Command::Plain(Plain::ClearColor {
            red,
            green,
            blue,
            alpha,
        })
    }

    pub(in crate::webgl) fn resize(Size { width, height }: Size) -> Command<'static> {
        Command::Resize { width, height }
    }

    pub(in crate::webgl) fn new(
        display: &mut Display,
        images: &Arc<GpuSharedImages>,
        version: WebGlVersion,
        size: Size,
        buffer: DrawingBufferAttributes,
    ) -> (Context, Created) {
        let made = Context::new(display, Arc::clone(images), version, size, buffer);
        made.map_err(|over| format!("{over:?}")).unwrap()
    }

    pub(in crate::webgl) fn run(
        display: &mut Display,
        context: &mut Context,
        commands: &[Command<'_>],
    ) {
        let mut batch = Vec::new();
        for command in commands {
            push(&mut batch, command).unwrap();
        }
        context.run(display, &batch).unwrap();
    }

    pub(in crate::webgl) fn error(display: &mut Display, context: &mut Context) -> u32 {
        match context.answer(display, Question::Error) {
            Ok(Answer::Error(error)) => error,
            other => panic!("{other:?}"),
        }
    }

    pub(in crate::webgl) fn integers(
        display: &mut Display,
        context: &mut Context,
        name: u32,
    ) -> Vec<i32> {
        match context.answer(display, Question::Integers(Numbers::OfContext { name })) {
            Ok(Answer::Integers(integers)) => integers.to_vec(),
            other => panic!("{other:?}"),
        }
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
            let (mut context, _) = new(display, &images, version, size, buffer);
            let shown = frames.into_iter().enumerate().map(|(frame, commands)| {
                run(display, &mut context, &commands);
                let shown = context.show(display).unwrap().unwrap();
                let error = error(display, &mut context);
                assert_eq!(error, gl::GL_NO_ERROR, "{version:?} {buffer:?} {frame}");
                shown
            });
            shown.collect()
        })
    }

    /// The color that all of `image` has over `background`.
    pub(in crate::webgl) fn color(
        viz: &mut Viz,
        image: &SharedImageHandle,
        background: Color,
    ) -> [u8; 4] {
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
        for bits in 0..16 {
            let buffer = DrawingBufferAttributes {
                alpha: bits & 1 != 0,
                depth: false,
                stencil: false,
                antialias: bits & 8 != 0,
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
                max_renderbuffer_size: 2048,
                max_viewport_dims: [2048; 2],
                ..Limits::LEAST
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
        let mut begin = triangles(&[[-1., -1., 0., 0.], [3., -1., 0., 0.], [-1., 3., 0., 0.]]);
        let draw = triangle(0);
        begin.push(draw);
        // It begins with all of the canvas that it was made with.
        let small = Size::new(20, 10);
        for antialias in [false, true] {
            let buffer = DrawingBufferAttributes {
                antialias,
                ..Default::default()
            };
            let frames = vec![begin.clone(), vec![resize(SIZE), draw], vec![draw]];
            let shown = shown(&viz, WebGlVersion::One, buffer, small, frames);
            assert_eq!(color(&mut viz, &shown[0], Color::WHITE), BLUE);
            for image in &shown[1..] {
                for (index, pixel) in viz.pixels_over(image, Color::WHITE).iter().enumerate() {
                    let index = u32::try_from(index).unwrap();
                    let (x, y) = (index % SIZE.width, index / SIZE.width);
                    let is_drawn = x < small.width && y >= SIZE.height - small.height;
                    let wanted = if is_drawn { BLUE } else { [255; 4] };
                    assert_eq!(*pixel, wanted, "{x}, {y}");
                }
            }
        }
    }

    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];

    /// Has triangles with these corners, each with its x, y, z and how red it is rather than
    /// blue.
    pub(in crate::webgl) fn triangles(corners: &[[f32; 4]]) -> Vec<Command<'static>> {
        let (program, vertex, fragment) = (ProgramId(1), ShaderId(1), ShaderId(2));
        let at = "attribute vec4 at; varying lowp float red;
            void main() { gl_Position = vec4(at.xyz, 1.0); red = at.w; }";
        let color = "varying lowp float red;
            void main() { gl_FragColor = vec4(red, 0.0, 1.0 - red, 1.0); }";
        let mut begin = vec![Command::CreateProgram { program }];
        for (shader, kind, source) in [
            (vertex, gl::GL_VERTEX_SHADER, at),
            (fragment, gl::GL_FRAGMENT_SHADER, color),
        ] {
            begin.extend([
                Command::CreateShader { shader, kind },
                Command::ShaderSource { shader, source },
                Command::CompileShader { shader },
                Command::AttachShader { program, shader },
            ]);
        }
        let corners: Vec<u8> = corners
            .as_flattened()
            .iter()
            .flat_map(|number| number.to_ne_bytes())
            .collect();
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
                data: Data(corners.leak()),
                usage: gl::GL_STATIC_DRAW,
            },
            Command::VertexAttribPointer {
                index: 0,
                size: 4,
                kind: gl::GL_FLOAT,
                normalized: false,
                stride: 0,
                offset: 0,
            },
            Command::Plain(Plain::EnableVertexAttribArray { index: 0 }),
        ]);
        begin
    }

    /// Draws the one with this number.
    pub(in crate::webgl) fn triangle(number: i32) -> Command<'static> {
        Command::DrawArrays {
            mode: gl::GL_TRIANGLES,
            first: 3 * number,
            count: 3,
        }
    }

    const SAMPLES: u32 = 0x80A9;

    /// A slanting edge has pixels that are partly covered: of a color between, where they
    /// have several samples.
    #[test]
    fn edges_are_smooth_where_the_page_wants_them() {
        let _gpu = drawing_tests::gpu();
        with_angle(|display| {
            let mut viz = Viz::new();
            for (antialias, preserve) in [(false, false), (true, false), (true, true)] {
                let buffer = DrawingBufferAttributes {
                    antialias,
                    is_preserved: preserve,
                    ..Default::default()
                };
                for version in [WebGlVersion::One, WebGlVersion::Two] {
                    let (mut context, created) = new(display, &viz.images, version, SIZE, buffer);
                    assert_eq!(created.is_antialiased, antialias);
                    let samples = integers(display, &mut context, SAMPLES);
                    assert_eq!(samples, [if antialias { 4 } else { 0 }]);
                    let half = [[-1., -1., 0., 0.], [1., -1., 0., 0.], [-1., 1., 0., 0.]];
                    let mut begin = triangles(&half);
                    begin.push(triangle(0));
                    run(display, &mut context, &begin);
                    let image = context.show(display).unwrap().unwrap();
                    let pixels = viz.pixels_over(&image, Color::WHITE);
                    let edge = |pixel: &&[u8; 4]| ![BLUE, [255; 4]].contains(*pixel);
                    let edges = pixels.iter().filter(edge).count();
                    assert_eq!(edges >= 37, antialias, "{edges}");
                    assert!(pixels[36 * 61] == BLUE && pixels[60] == [255; 4]);
                    // A frame that nothing is drawn in has the same or nothing.
                    let image = context.show(display).unwrap().unwrap();
                    let next = viz.pixels_over(&image, Color::WHITE);
                    let nothing = vec![[255; 4]; pixels.len()];
                    assert!(next == if preserve { pixels } else { nothing });
                    assert_eq!(error(display, &mut context), gl::GL_NO_ERROR);
                }
            }
        });
    }

    const DEPTH_TEST: u32 = 0x0B71;
    const STENCIL_TEST: u32 = 0x0B90;

    /// A canvas has a depth and a stencil where the page wants them, and what is in them
    /// goes with the picture, or stays with it.
    #[test]
    fn a_canvas_has_the_depth_and_the_stencil_that_were_asked_for() {
        let _gpu = drawing_tests::gpu();
        with_angle(|display| {
            let mut viz = Viz::new();
            // All of the canvas in red, and in blue behind it.
            let all = |z, red| [[-1., -1., z, red], [3., -1., z, red], [-1., 3., z, red]];
            let mut begin = triangles(&[all(-0.5, 1.), all(0.5, 0.)].concat());
            let on = |capability| Command::Plain(Plain::Enable { capability });
            let off = |capability| Command::Plain(Plain::Disable { capability });
            // What the page has written of them has no part in it.
            let written = |is_written| {
                let mask = if is_written { u32::MAX } else { 0 };
                [
                    Command::Plain(Plain::DepthMask { is_written }),
                    Command::Plain(Plain::StencilMask { mask }),
                ]
            };
            begin.extend([
                // Where nothing is drawn yet, by the stencil.
                Command::Plain(Plain::StencilFunc {
                    function: 0x0202,
                    reference: 0,
                    mask: u32::MAX,
                }),
                Command::Plain(Plain::StencilOp {
                    fail: 0x1E00,
                    depth_fail: 0x1E00,
                    depth_pass: 0x1E02,
                }),
            ]);
            for bits in 0..32 {
                let buffer = DrawingBufferAttributes {
                    depth: bits & 1 != 0,
                    stencil: bits & 2 != 0,
                    antialias: bits & 4 != 0,
                    is_preserved: bits & 8 != 0,
                    ..Default::default()
                };
                let version = if bits & 16 != 0 {
                    WebGlVersion::Two
                } else {
                    WebGlVersion::One
                };
                let (mut context, _) = new(display, &viz.images, version, SIZE, buffer);
                let context = &mut context;
                let mut has = |name| integers(display, context, name);
                // `DEPTH_BITS` and `STENCIL_BITS`.
                assert_eq!(has(0x0D56), [if buffer.depth { 24 } else { 0 }]);
                assert_eq!(has(0x0D57), [if buffer.stencil { 8 } else { 0 }]);
                run(display, context, &begin);
                for (test, is_there) in [(DEPTH_TEST, buffer.depth), (STENCIL_TEST, buffer.stencil)]
                {
                    // Each begins with nothing drawn.
                    run(
                        display,
                        context,
                        &[resize(Size::new(9, 9)), resize(SIZE), on(test)],
                    );
                    run(display, context, &[triangle(0), triangle(1)]);
                    run(display, context, &written(false));
                    let image = context.show(display).unwrap().unwrap();
                    run(display, context, &written(true));
                    let wanted = if is_there { RED } else { BLUE };
                    let seen = color(&mut viz, &image, Color::WHITE);
                    assert_eq!(seen, wanted, "{version:?} {buffer:?} {test:#x}");
                    run(display, context, &[triangle(1), off(test)]);
                    let image = context.show(display).unwrap().unwrap();
                    let is_behind = is_there && buffer.is_preserved;
                    let wanted = if is_behind { RED } else { BLUE };
                    let seen = color(&mut viz, &image, Color::WHITE);
                    assert_eq!(seen, wanted, "{version:?} {buffer:?} {test:#x}, then");
                }
                assert_eq!(error(display, context), gl::GL_NO_ERROR);
            }
        });
    }

    /// Nor has what is done for the canvas any part in how the page draws after it.
    #[test]
    fn how_a_page_draws_has_no_part_in_what_is_done_for_its_canvas() {
        let _gpu = drawing_tests::gpu();
        with_angle(|display| {
            let mut viz = Viz::new();
            let sets = [
                clear_color([1.0, 0.0, 0.0, 0.0]),
                Command::Plain(Plain::ClearDepth { depth: 0.25 }),
                Command::Plain(Plain::ClearStencil { stencil: 3 }),
                CLEAR,
                Command::ColorMask([false, true, false, true]),
                Command::Plain(Plain::DepthMask { is_written: false }),
                // `FRONT` and `BACK`.
                Command::Plain(Plain::StencilMaskSeparate {
                    face: 0x0404,
                    mask: 0x8000_0001,
                }),
                Command::Plain(Plain::StencilMaskSeparate {
                    face: 0x0405,
                    mask: 2,
                }),
                Command::Plain(Plain::Scissor {
                    x: 1,
                    y: 2,
                    width: 3,
                    height: 4,
                }),
                Command::Plain(Plain::Enable {
                    capability: gl::GL_SCISSOR_TEST,
                }),
            ];
            let kept: [(u32, &[i32]); 8] = [
                (gl::GL_COLOR_WRITEMASK, &[0, 1, 0, 1]),
                (gl::GL_DEPTH_WRITEMASK, &[0]),
                (gl::GL_STENCIL_CLEAR_VALUE, &[3]),
                (gl::GL_STENCIL_WRITEMASK, &[0x8000_0001_u32.cast_signed()]),
                // `STENCIL_BACK_WRITEMASK`, `SCISSOR_BOX` and `VIEWPORT`.
                (0x8CA5, &[2]),
                (0x0C10, &[1, 2, 3, 4]),
                (0x0BA2, &[0, 0, 61, 37]),
                (gl::GL_RENDERBUFFER_BINDING, &[0]),
            ];
            for bits in 0..16 {
                let buffer = DrawingBufferAttributes {
                    alpha: bits & 1 != 0,
                    stencil: true,
                    antialias: bits & 2 != 0,
                    is_preserved: bits & 4 != 0,
                    ..Default::default()
                };
                let version = if bits & 8 != 0 {
                    WebGlVersion::Two
                } else {
                    WebGlVersion::One
                };
                let (mut context, _) = new(display, &viz.images, version, SIZE, buffer);
                let context = &mut context;
                assert_eq!(integers(display, context, 0x0C10), [0, 0, 61, 37]);
                run(display, context, &sets);
                let mut on = vec![gl::GL_SCISSOR_TEST];
                if version == WebGlVersion::Two {
                    let capability = gl::GL_RASTERIZER_DISCARD;
                    run(
                        display,
                        context,
                        &[Command::Plain(Plain::Enable { capability })],
                    );
                    on.push(capability);
                }
                let nothing = if buffer.alpha {
                    [255; 4]
                } else {
                    [0, 0, 0, 255]
                };
                // What it cleared with has no alpha, nor has the canvas, or what is over
                // white is.
                let red = if buffer.alpha { [255; 4] } else { RED };
                let after = if buffer.is_preserved { red } else { nothing };
                for (frame, wanted) in [red, after, after].into_iter().enumerate() {
                    let image = context.show(display).unwrap().unwrap();
                    let seen = color(&mut viz, &image, Color::WHITE);
                    assert_eq!(seen, wanted, "{buffer:?} {frame}");
                    for (name, wanted) in kept {
                        assert_eq!(integers(display, context, name), wanted, "{name:#x}");
                    }
                    for capability in &on {
                        let is_on = context.answer(display, Question::IsEnabled(*capability));
                        assert_eq!(is_on, Ok(Answer::IsEnabled(true)), "{capability:#x}");
                    }
                    let mut floats = |name| match context
                        .answer(display, Question::Floats(Numbers::OfContext { name }))
                    {
                        Ok(Answer::Floats(floats)) => floats.to_vec(),
                        other => panic!("{other:?}"),
                    };
                    assert_eq!(floats(gl::GL_COLOR_CLEAR_VALUE), [1.0, 0.0, 0.0, 0.0]);
                    assert_eq!(floats(gl::GL_DEPTH_CLEAR_VALUE), [0.25]);
                }
                // All of another size is clear as well.
                run(display, context, &[resize(Size::new(9, 9)), resize(SIZE)]);
                let image = context.show(display).unwrap().unwrap();
                assert_eq!(color(&mut viz, &image, Color::WHITE), nothing);
                let alpha = integers(display, context, gl::GL_ALPHA_BITS);
                assert_eq!(alpha, [if buffer.alpha { 8 } else { 0 }]);
                assert_eq!(error(display, context), gl::GL_NO_ERROR);
            }
        });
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
            let (mut context, _) = new(display, &images, WebGlVersion::One, SIZE, buffer);
            let red = clear_color([1.0, 0.0, 0.0, 1.0]);
            run(display, &mut context, &[red, CLEAR]);
            let before = context.show(display).unwrap().unwrap();
            viz.lose_device(&before);
            assert!(context.show(display).unwrap().is_none());
            let after = context.show(display).unwrap().unwrap();
            assert_eq!(color(&mut viz, &after, Color::WHITE), [255, 0, 0, 255]);
        });
    }
}
