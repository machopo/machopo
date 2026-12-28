//! A page's WebGL context, as the thread that draws has it (Chromium's
//! `GLES2DecoderPassthroughImpl`): it does what the page's commands say, by the
//! numbers that the page's renderer gave what the context made.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::hash::Hash;
use std::sync::Arc;

use gfx::Size;
use gl_angle::{Current, Display, gl};
use protocol::bounded::{BoundedString, BoundedVec};
use protocol::webgl::{
    Answer, Attribute, BadCommand, BufferId, Command, Compiled, Created, DrawingBufferAttributes,
    Limits, Linked, Log, MAX_NUMBERS, Plain, ProgramId, Question, ReadLimits, ShaderId,
    WebGlVersion, commands,
};

use super::Pictures;
use super::drawing_buffer::DrawingBuffer;
use crate::display::SharedImageHandle;
use crate::wgpu_renderer::GpuSharedImages;

/// Why a context can't go on, or not even start.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Over {
    /// What it was sent is no command, which no renderer sends that is what it was.
    Refused,
    /// Anything else, for the log.
    Lost(String),
}

pub(super) fn lost(why: impl ToString) -> Over {
    Over::Lost(why.to_string())
}

pub(super) struct Context {
    context: gl_angle::Context,
    made: Made,
    drawing_buffer: DrawingBuffer,
}

/// What the context made for the page, by the renderer's numbers.
#[derive(Default)]
struct Made {
    buffers: Names<BufferId>,
    programs: Names<ProgramId>,
    shaders: Names<ShaderId>,
}

impl Context {
    /// One with a canvas of `size`, in pixels, for the Viz that `images` are of to show;
    /// and what its page is to know of it.
    pub(super) fn new(
        display: &mut Display,
        images: Arc<GpuSharedImages>,
        version: WebGlVersion,
        size: Size,
        buffer: DrawingBufferAttributes,
    ) -> Result<(Self, Created), Over> {
        let version = match version {
            WebGlVersion::One => gl_angle::WebGl::One,
            WebGlVersion::Two => gl_angle::WebGl::Two,
        };
        let mut context = display.create_context(version).map_err(lost)?;
        let pictures = Pictures::new(display, images, buffer.premultiplied_alpha);
        let mut gl = display.make_current(&mut context).map_err(lost)?;
        let limits = Limits::read(&mut Numbers(&mut gl));
        let drawing_buffer = DrawingBuffer::new(&mut gl, pictures, buffer, limits, size)?;
        // What went wrong till here isn't the page's to hear.
        match gl.get_error() {
            gl::GL_NO_ERROR => {}
            error => return Err(lost(format!("it begins with error {error:#x}"))),
        }
        let created = Created {
            limits,
            is_antialiased: drawing_buffer.is_antialiased(),
        };
        let context = Self {
            context,
            made: Made::default(),
            drawing_buffer,
        };
        Ok((context, created))
    }

    /// Does what the commands of `batch` say, in order.
    pub(super) fn run(&mut self, display: &mut Display, batch: &[u8]) -> Result<(), Over> {
        let mut gl = display.make_current(&mut self.context).map_err(lost)?;
        for command in commands(batch) {
            let command = command.map_err(|BadCommand| Over::Refused)?;
            self.made.run(&mut gl, &mut self.drawing_buffer, command)?;
        }
        // An error is the page's to ask for; this is ANGLE's word that it can't go on.
        match gl.get_graphics_reset_status() {
            gl::GL_NO_ERROR => Ok(()),
            reset => Err(lost(format!("the GPU was reset: {reset:#x}"))),
        }
    }

    /// What the page drew till now, for Viz to show: none if Viz has lost what it was
    /// drawn on.
    pub(super) fn show(
        &mut self,
        display: &mut Display,
    ) -> Result<Option<SharedImageHandle>, Over> {
        let mut gl = display.make_current(&mut self.context).map_err(lost)?;
        self.drawing_buffer.show(&mut gl)
    }

    pub(super) fn answer(
        &mut self,
        display: &mut Display,
        question: Question,
    ) -> Result<Answer, Over> {
        let mut gl = display.make_current(&mut self.context).map_err(lost)?;
        Ok(match question {
            Question::Error => Answer::Error(gl.get_error()),
            Question::Integers(name) => {
                let integers = self.drawing_buffer.integers(name).unwrap_or_else(|| {
                    let mut integers = vec![0; MAX_NUMBERS];
                    let count = gl.get_integers(name, &mut integers);
                    integers.truncate(count);
                    integers
                });
                Answer::Integers(BoundedVec::try_new(integers).map_err(lost)?)
            }
            Question::Floats(name) => {
                let mut floats = vec![0.0; MAX_NUMBERS];
                let count = gl.get_floats(name, &mut floats);
                floats.truncate(count);
                Answer::Floats(BoundedVec::try_new(floats).map_err(lost)?)
            }
            Question::IsEnabled(capability) => Answer::IsEnabled(gl.is_enabled(capability)),
            Question::Compiled(shader) => {
                let shader = self.made.shaders.name(shader)?;
                Answer::Compiled(Compiled {
                    is_ok: gl.get_shader_parameter(shader, gl::GL_COMPILE_STATUS) != 0,
                    log: Log::new(&gl.get_shader_info_log(shader)),
                })
            }
            Question::Linked(program) => {
                Answer::Linked(linked(&mut gl, self.made.programs.name(program)?))
            }
        })
    }
}

struct Numbers<'a, 'b>(&'a mut Current<'b>);

impl ReadLimits for Numbers<'_, '_> {
    fn integers(&mut self, name: u32, values: &mut [i32]) {
        self.0.get_integers(name, values);
    }

    fn floats(&mut self, name: u32, values: &mut [f32]) {
        self.0.get_floats(name, values);
    }
}

macro_rules! run_plain {
    ($($name:ident = $function:ident($($argument:ident: $kind:ty),*);)*) => {
        fn run_plain(gl: &mut Current<'_>, plain: Plain) {
            match plain {
                $(Plain::$name { $($argument),* } => gl.$function($($argument),*),)*
            }
        }
    };
}

protocol::plain_webgl_functions!(run_plain);

/// How linking went, waiting for it.
fn linked(gl: &mut Current<'_>, program: u32) -> Linked {
    let is_ok = gl.get_program_parameter(program, gl::GL_LINK_STATUS) != 0;
    let mut attributes = BoundedVec::new();
    if is_ok {
        let count = gl.get_program_parameter(program, gl::GL_ACTIVE_ATTRIBUTES);
        for index in 0..u32::try_from(count).unwrap_or(0) {
            let Some(info) = gl.get_active_attrib(program, index) else {
                break;
            };
            // A longer one is in no shader that WebGL takes.
            let Ok(name) = BoundedString::try_new(info.name) else {
                continue;
            };
            let attribute = Attribute {
                name,
                kind: info.kind,
                size: info.size,
                location: info.location,
            };
            if attributes.try_push(attribute).is_err() {
                break;
            }
        }
    }
    Linked {
        is_ok,
        log: Log::new(&gl.get_program_info_log(program)),
        attributes,
    }
}

impl Made {
    fn run(
        &mut self,
        gl: &mut Current<'_>,
        drawing_buffer: &mut DrawingBuffer,
        command: Command<'_>,
    ) -> Result<(), Over> {
        match command {
            Command::Plain(plain) => run_plain(gl, plain),

            Command::Clear { mask } => gl.clear(mask),
            Command::ColorMask(mask) => drawing_buffer.set_color_mask(gl, mask),
            Command::DrawArrays { mode, first, count } => gl.draw_arrays(mode, first, count),
            Command::Flush => gl.flush(),
            Command::Resize { width, height } => {
                drawing_buffer.resize(gl, Size::new(width, height))?;
            }

            Command::BindBuffer { target, buffer } => {
                gl.bind_buffer(target, self.buffers.name_or_none(buffer)?);
            }
            Command::BufferData {
                target,
                size,
                usage,
            } => gl.buffer_data_of_zeros(target, size, usage),
            Command::BufferDataFrom {
                target,
                data,
                usage,
            } => gl.buffer_data(target, &data, usage),
            Command::BufferSubData {
                target,
                offset,
                data,
            } => gl.buffer_sub_data(target, offset, &data),
            Command::CreateBuffer { buffer } => self.buffers.add(buffer, gl.create_buffer())?,
            Command::DeleteBuffer { buffer } => gl.delete_buffer(self.buffers.remove(buffer)?),
            Command::VertexAttribPointer {
                index,
                size,
                kind,
                normalized,
                stride,
                offset,
            } => {
                // The page's isn't negative, which its renderer sees to.
                let offset = usize::try_from(offset).map_err(lost)?;
                gl.vertex_attrib_pointer(index, size, kind, normalized, stride, offset);
            }

            Command::AttachShader { program, shader } => {
                gl.attach_shader(self.programs.name(program)?, self.shaders.name(shader)?);
            }
            Command::CompileShader { shader } => gl.compile_shader(self.shaders.name(shader)?),
            Command::CreateProgram { program } => {
                self.programs.add(program, gl.create_program())?
            }
            Command::CreateShader { shader, kind } => {
                self.shaders.add(shader, gl.create_shader(kind))?;
            }
            Command::DeleteProgram { program } => gl.delete_program(self.programs.remove(program)?),
            Command::DeleteShader { shader } => gl.delete_shader(self.shaders.remove(shader)?),
            Command::LinkProgram { program } => gl.link_program(self.programs.name(program)?),
            Command::ShaderSource { shader, source } => {
                gl.shader_source(self.shaders.name(shader)?, source);
            }
            Command::UseProgram { program } => {
                gl.use_program(self.programs.name_or_none(program)?);
            }
        }
        Ok(())
    }
}

/// What ANGLE calls the things of one kind that the renderer has numbers for
/// (Chromium's `ClientServiceMap`). A renderer gives each its own, and names none that
/// it hasn't, or not any more: a context of one that does is of no use to it.
struct Names<Id>(HashMap<Id, u32>);

impl<Id> Default for Names<Id> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<Id: Copy + Eq + Hash> Names<Id> {
    fn add(&mut self, id: Id, name: u32) -> Result<(), Over> {
        match self.0.entry(id) {
            Entry::Vacant(new) => {
                new.insert(name);
                Ok(())
            }
            Entry::Occupied(_) => Err(lost("it has two of one number")),
        }
    }

    fn name(&self, id: Id) -> Result<u32, Over> {
        self.0.get(&id).copied().ok_or_else(no_such)
    }

    /// OpenGL's 0 is none.
    fn name_or_none(&self, id: Option<Id>) -> Result<u32, Over> {
        id.map_or(Ok(0), |id| self.name(id))
    }

    fn remove(&mut self, id: Id) -> Result<u32, Over> {
        self.0.remove(&id).ok_or_else(no_such)
    }
}

fn no_such() -> Over {
    lost("it has nothing of that number")
}

#[cfg(test)]
pub(super) mod tests {
    use protocol::webgl::{Data, push};

    use super::super::tests::with_angle;
    use super::*;
    use crate::wgpu_renderer::{WgpuRenderer, drawing_tests};

    const SIZE: Size = Size::new(32, 16);
    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];

    const PROGRAM: ProgramId = ProgramId(9);
    const VERTEX: ShaderId = ShaderId(1);
    const FRAGMENT: ShaderId = ShaderId(9);
    const CORNERS: BufferId = BufferId(9);

    fn batch(commands: &[Command<'_>]) -> Vec<u8> {
        let mut batch = Vec::new();
        for command in commands {
            push(&mut batch, command).unwrap();
        }
        batch
    }

    /// Has `task` done with a context of `SIZE`, on the thread that has ANGLE.
    fn with_context<R: Send + 'static>(
        version: WebGlVersion,
        task: impl FnOnce(&mut Display, &mut Context, Limits) -> R + Send + 'static,
    ) -> R {
        let images = GpuSharedImages::new();
        let _renderer = WgpuRenderer::offscreen(SIZE, Arc::clone(&images)).unwrap();
        with_angle(move |display| {
            // So that its pixels can be read before they are shown.
            let buffer = DrawingBufferAttributes {
                antialias: false,
                ..Default::default()
            };
            let made = Context::new(display, images, version, SIZE, buffer);
            let (mut context, created) = made.map_err(|over| format!("{over:?}")).unwrap();
            assert!(!created.is_antialiased);
            task(display, &mut context, created.limits)
        })
    }

    /// What the page drew, from the lowest row.
    pub(in crate::webgl) fn pixels(display: &mut Display, context: &mut Context) -> Vec<[u8; 4]> {
        let mut gl = display.make_current(&mut context.context).unwrap();
        let mut pixels = vec![0; 4 * 32 * 16];
        let (format, kind) = (gl::GL_RGBA, gl::GL_UNSIGNED_BYTE);
        gl.read_pixels(0, 0, 32, 16, format, kind, &mut pixels);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        pixels.as_chunks().0.to_vec()
    }

    fn shader(shader: ShaderId, kind: u32, source: &str) -> Vec<u8> {
        batch(&[
            Command::CreateShader { shader, kind },
            Command::ShaderSource { shader, source },
            Command::CompileShader { shader },
        ])
    }

    /// A program that fills its triangles with blue.
    fn program() -> Vec<u8> {
        let corners = "attribute vec2 at; void main() { gl_Position = vec4(at, 0.0, 1.0); }";
        let blue = "void main() { gl_FragColor = vec4(0.0, 0.0, 1.0, 1.0); }";
        let linked = [
            Command::CreateProgram { program: PROGRAM },
            Command::AttachShader {
                program: PROGRAM,
                shader: VERTEX,
            },
            Command::AttachShader {
                program: PROGRAM,
                shader: FRAGMENT,
            },
            Command::LinkProgram { program: PROGRAM },
        ];
        [
            shader(VERTEX, gl::GL_VERTEX_SHADER, corners),
            shader(FRAGMENT, gl::GL_FRAGMENT_SHADER, blue),
            batch(&linked),
        ]
        .concat()
    }

    #[test]
    fn a_triangle_is_drawn_as_the_commands_say() {
        let _gpu = drawing_tests::gpu();
        with_context(WebGlVersion::One, |display, context, limits| {
            assert!(limits.max_texture_size >= 2048, "{limits:?}");
            assert!(limits.max_viewport_dims.iter().all(|dim| *dim >= 2048));
            assert!(limits.max_vertex_attribs >= 8, "as many as OpenGL ES has");
            let transparent = vec![[0; 4]; 32 * 16];
            assert_eq!(pixels(display, context), transparent);
            context.run(display, &program()).unwrap();
            let Ok(Answer::Linked(linked)) = context.answer(display, Question::Linked(PROGRAM))
            else {
                panic!("it is linked")
            };
            assert!(linked.is_ok, "{linked:?}");
            assert_eq!(linked.log.as_str(), "");
            let [at] = &linked.attributes[..] else {
                panic!("{linked:?}")
            };
            // `GL_FLOAT_VEC2`.
            assert_eq!((at.name.as_str(), at.kind, at.size), ("at", 0x8B50, 1));
            let index = u32::try_from(at.location).unwrap();

            // Below the diagonal from the upper left to the lower right, written in two
            // parts.
            let corners = [-1f32, -1., 1., -1., -1., 1.].map(f32::to_ne_bytes);
            let (first, rest) = corners.as_flattened().split_at(4);
            let array = gl::GL_ARRAY_BUFFER;
            let draw = batch(&[
                Command::CreateBuffer { buffer: CORNERS },
                Command::BindBuffer {
                    target: array,
                    buffer: Some(CORNERS),
                },
                Command::BufferData {
                    target: array,
                    size: 32,
                    usage: gl::GL_STATIC_DRAW,
                },
                Command::BufferSubData {
                    target: array,
                    offset: 12,
                    data: Data(rest),
                },
                Command::BufferSubData {
                    target: array,
                    offset: 8,
                    data: Data(first),
                },
                Command::VertexAttribPointer {
                    index,
                    size: 2,
                    kind: gl::GL_FLOAT,
                    normalized: false,
                    stride: 8,
                    offset: 8,
                },
                Command::Plain(Plain::EnableVertexAttribArray { index }),
                Command::Plain(Plain::ClearColor {
                    red: 1.,
                    green: 0.,
                    blue: 0.,
                    alpha: 1.,
                }),
                Command::Clear {
                    mask: gl::GL_COLOR_BUFFER_BIT,
                },
                Command::UseProgram {
                    program: Some(PROGRAM),
                },
                Command::DrawArrays {
                    mode: gl::GL_TRIANGLES,
                    first: 0,
                    count: 3,
                },
                Command::Flush,
            ]);
            context.run(display, &draw).unwrap();
            let is_blue = |x: usize, y: usize| 2 * x + 1 + 2 * (2 * y + 1) < 64;
            for (at, pixel) in pixels(display, context).into_iter().enumerate() {
                let (x, y) = (at % 32, at / 32);
                let wanted = if is_blue(x, y) { BLUE } else { RED };
                assert_eq!(pixel, wanted, "{x}, {y}");
            }
            // In the upper right quarter only, over red.
            let quarter = batch(&[
                Command::Clear {
                    mask: gl::GL_COLOR_BUFFER_BIT,
                },
                Command::Plain(Plain::Viewport {
                    x: 16,
                    y: 8,
                    width: 16,
                    height: 8,
                }),
                Command::BufferDataFrom {
                    target: array,
                    data: Data([[0; 8].as_slice(), corners.as_flattened()].concat().leak()),
                    usage: gl::GL_STATIC_DRAW,
                },
                Command::DrawArrays {
                    mode: gl::GL_TRIANGLES,
                    first: 0,
                    count: 3,
                },
            ]);
            context.run(display, &quarter).unwrap();
            let drawn = pixels(display, context);
            assert_eq!([drawn[0], drawn[8 * 32 + 16]], [RED, BLUE]);
            assert_eq!(drawn[16 * 32 - 1], RED);
            // Neither with all corners in one place, nor with no program, which is wrong.
            for (off, wrong) in [
                (
                    Command::Plain(Plain::DisableVertexAttribArray { index }),
                    gl::GL_NO_ERROR,
                ),
                (
                    Command::UseProgram { program: None },
                    gl::GL_INVALID_OPERATION,
                ),
            ] {
                let nothing = batch(&[
                    Command::Clear {
                        mask: gl::GL_COLOR_BUFFER_BIT,
                    },
                    off,
                    Command::DrawArrays {
                        mode: gl::GL_TRIANGLES,
                        first: 0,
                        count: 3,
                    },
                ]);
                context.run(display, &nothing).unwrap();
                let error = context.answer(display, Question::Error);
                assert_eq!(error, Ok(Answer::Error(wrong)));
                assert!(pixels(display, context).iter().all(|pixel| *pixel == RED));
            }
        });
    }

    #[test]
    fn an_error_is_the_pages_to_ask_for_and_a_wrong_shader_says_why() {
        let _gpu = drawing_tests::gpu();
        with_context(WebGlVersion::Two, |display, context, _| {
            let error = |context: &mut Context, display: &mut Display| {
                let answer = context.answer(display, Question::Error);
                match answer.unwrap() {
                    Answer::Error(error) => error,
                    other => panic!("{other:?}"),
                }
            };
            assert_eq!(error(context, display), gl::GL_NO_ERROR);
            let none_bound = Command::BufferSubData {
                target: gl::GL_ARRAY_BUFFER,
                offset: 0,
                data: Data(&[1]),
            };
            let bad = batch(&[Command::Clear { mask: 1 }, none_bound]);
            context.run(display, &bad).unwrap();
            let mut errors = [error(context, display), error(context, display)];
            errors.sort_unstable();
            assert_eq!(errors, [gl::GL_INVALID_VALUE, gl::GL_INVALID_OPERATION]);
            assert_eq!(error(context, display), gl::GL_NO_ERROR);

            let (vertex, fragment) = (gl::GL_VERTEX_SHADER, gl::GL_FRAGMENT_SHADER);
            let good = "#version 300 es\nvoid main() {}";
            for (id, kind, source, wrong) in [
                (VERTEX, vertex, good, None),
                (FRAGMENT, fragment, "void main() { what; }", Some("'what'")),
            ] {
                context.run(display, &shader(id, kind, source)).unwrap();
                let answer = context.answer(display, Question::Compiled(id)).unwrap();
                let Answer::Compiled(compiled) = answer else {
                    panic!("{answer:?}")
                };
                assert_eq!(compiled.is_ok, wrong.is_none());
                let log = compiled.log.as_str();
                assert!(log.contains(wrong.unwrap_or_default()), "{log}");
            }
            let program = batch(&[
                Command::CreateProgram { program: PROGRAM },
                Command::AttachShader {
                    program: PROGRAM,
                    shader: VERTEX,
                },
                Command::LinkProgram { program: PROGRAM },
            ]);
            context.run(display, &program).unwrap();
            let answer = context.answer(display, Question::Linked(PROGRAM)).unwrap();
            let Answer::Linked(linked) = answer else {
                panic!("{answer:?}")
            };
            assert!(!linked.is_ok && linked.attributes.is_empty());
            assert_ne!(linked.log.as_str(), "");
            assert_eq!(error(context, display), gl::GL_NO_ERROR);
        });
    }

    /// Numbers are a kind's own; what names one that there isn't, or gives one twice, has
    /// no use of its context any more.
    #[test]
    fn a_number_that_the_context_hasnt() {
        let _gpu = drawing_tests::gpu();
        let of = |command: Command<'static>| {
            with_context(WebGlVersion::One, move |display, context, _| {
                context.run(display, &program()).unwrap();
                let begun = batch(&[
                    Command::CreateBuffer {
                        buffer: BufferId(2),
                    },
                    Command::DeleteBuffer {
                        buffer: BufferId(2),
                    },
                ]);
                context.run(display, &begun).unwrap();
                context.run(display, &batch(&[command]))
            })
        };
        let gone = no_such();
        let target = gl::GL_ARRAY_BUFFER;
        let of_two = |program, shader| Command::AttachShader { program, shader };
        for command in [
            Command::BindBuffer {
                target,
                buffer: Some(BufferId(2)),
            },
            Command::BindBuffer {
                target,
                // A shader's.
                buffer: Some(BufferId(1)),
            },
            Command::DeleteBuffer {
                buffer: BufferId(2),
            },
            Command::DeleteProgram {
                program: ProgramId(1),
            },
            Command::DeleteShader {
                shader: ShaderId(2),
            },
            Command::UseProgram {
                program: Some(ProgramId(1)),
            },
            Command::LinkProgram {
                program: ProgramId(1),
            },
            Command::CompileShader {
                shader: ShaderId(2),
            },
            Command::ShaderSource {
                shader: ShaderId(2),
                source: "",
            },
            of_two(ProgramId(1), VERTEX),
            of_two(PROGRAM, ShaderId(2)),
        ] {
            assert_eq!(of(command).as_ref(), Err(&gone), "{command:?}");
        }
        for twice in [
            Command::CreateProgram { program: PROGRAM },
            Command::CreateShader {
                shader: VERTEX,
                kind: gl::GL_VERTEX_SHADER,
            },
        ] {
            let over = of(twice);
            assert!(matches!(over, Err(Over::Lost(_))), "{over:?}");
        }
        // Another than the one that was there.
        let again = Command::CreateBuffer {
            buffer: BufferId(2),
        };
        assert_eq!(of(again), Ok(()));
        let (delete_program, delete_shader) = (
            Command::DeleteProgram { program: PROGRAM },
            Command::DeleteShader { shader: VERTEX },
        );
        assert_eq!([of(delete_program), of(delete_shader)], [Ok(()), Ok(())]);

        with_context(WebGlVersion::One, move |display, context, _| {
            for question in [
                Question::Compiled(ShaderId(1)),
                Question::Linked(ProgramId(1)),
            ] {
                assert_eq!(context.answer(display, question).as_ref(), Err(&gone));
            }
            let before = Command::VertexAttribPointer {
                index: 0,
                size: 1,
                kind: gl::GL_FLOAT,
                normalized: false,
                stride: 0,
                offset: -1,
            };
            let over = context.run(display, &batch(&[before]));
            assert!(matches!(over, Err(Over::Lost(_))), "{over:?}");
            // All before what is no command is done.
            let mut bad = batch(&[Command::Clear { mask: 1 }]);
            bad.push(0x7F);
            assert_eq!(context.run(display, &bad), Err(Over::Refused));
            let error = context.answer(display, Question::Error);
            assert_eq!(error, Ok(Answer::Error(gl::GL_INVALID_VALUE)));
        });
    }

    #[test]
    fn there_is_none_without_a_device_of_vizs() {
        let _gpu = drawing_tests::gpu();
        let made = with_angle(|display| {
            let (images, buffer) = (GpuSharedImages::new(), DrawingBufferAttributes::default());
            Context::new(display, images, WebGlVersion::One, SIZE, buffer).map(|_| ())
        });
        assert!(matches!(made, Err(Over::Lost(_))), "{made:?}");
    }
}
