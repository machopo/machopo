//! A page's WebGL context, as the thread that draws has it (Chromium's
//! `GLES2DecoderPassthroughImpl`): it does what the page's commands say, by the
//! numbers that the page's renderer gave what the context made.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::ffi::CStr;
use std::hash::Hash;
use std::sync::Arc;

use gfx::Size;
use gl_angle::{Current, Display, Fence, WebGl, gl};
use protocol::BoundedBigBuffer;
use protocol::bounded::{BoundedString, BoundedVec, truncate_utf8_bytes};
use protocol::viz::is_video_size;
use protocol::webgl::{
    ActiveInfo, Answer, Awaited, BadCommand, Blocks, BufferId, BytesOf, ClearValues, Command,
    Compiled, Created, DrawingBufferAttributes, Extension, FramebufferId, Limits, Linked, Log,
    MAX_NAME_BYTES, MAX_NUMBERS, MAX_READ_BYTES, MAX_VARYINGS, Numbers, Part, PixelStoreParams,
    Pixels, PixelsOf, Plain, ProgramId, QueryId, Question, ReadLimits, RenderbufferId, SamplerId,
    ShaderId, SyncId, Texels, Text, TextOf, TextureId, TransformFeedbackId, UniformBlock,
    UniformKind, UniformPlace, VertexArrayId, VideoConversion, WebGl2Limits, WebGlVersion,
    commands,
};

use super::Pictures;
use super::drawing_buffer::DrawingBuffer;
use super::extensions::Extensions;
use super::memory::{Change, Memory, Texels as TexelsOf, bound, bound_texture};
use super::videos::{Left, Videos};
use crate::display::SharedImageHandle;
use crate::picture_reader::PictureToRead;
use crate::wgpu_renderer::GpuSharedImages;

/// Why a context can't go on, or not even start.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Over {
    /// What it was sent is no command, which no renderer sends that is what it was.
    Refused,
    /// The driver gave it up, as this says: it, or all that there are.
    GivenUp(String),
    /// Anything else, for the log.
    Lost(String),
}

pub(super) fn lost(why: impl ToString) -> Over {
    Over::Lost(why.to_string())
}

/// What ANGLE's own error is for the context.
fn failed(error: gl_angle::Error) -> Over {
    match error {
        gl_angle::Error::ContextLost => Over::GivenUp(error.to_string()),
        _ => lost(error),
    }
}

/// Whether ANGLE says that it can. An error is the page's to ask for, and nothing here.
fn goes_on(gl: &mut Current<'_>) -> Result<(), Over> {
    match gl.get_graphics_reset_status() {
        gl::GL_NO_ERROR => Ok(()),
        status => Err(Over::GivenUp(format!("ANGLE lost it: {status:#x}"))),
    }
}

pub(super) struct Context {
    context: gl_angle::Context,
    made: Made,
    drawing_buffer: DrawingBuffer,
    extensions: Extensions,
    videos: Videos,
}

/// What the context made for the page, by the renderer's numbers.
#[derive(Default)]
struct Made {
    buffers: Names<BufferId>,
    /// ANGLE has numbers for them as well, none of which is an address.
    fences: Names<SyncId>,
    framebuffers: Names<FramebufferId>,
    programs: Names<ProgramId>,
    queries: Names<QueryId>,
    renderbuffers: Names<RenderbufferId>,
    samplers: Names<SamplerId>,
    shaders: Names<ShaderId>,
    textures: Names<TextureId>,
    transform_feedbacks: Names<TransformFeedbackId>,
    vertex_arrays: Names<VertexArrayId>,
    /// How much all of that has, and the canvas.
    memory: Memory,
    /// Errors that aren't OpenGL's to tell any more, or never were: each once, in the order
    /// they came.
    errors: Vec<u32>,
    /// Nothing was wrong with the first part of what goes in several
    /// ([`Part`]).
    goes_on: bool,
    /// What came of a texture's blocks before the last of them.
    blocks: Vec<u8>,
    /// As many bytes of them as a texture can have, in the format that has the most.
    most_blocks: usize,
    /// Where the numbers of a command are while they are looked at as such.
    floats: Vec<f32>,
    integers: Vec<i32>,
    unsigned: Vec<u32>,
}

impl Context {
    /// One with a canvas of `size`, in pixels, for the Viz that `images` are of to show;
    /// and what its page is to know of it. It may have `room` bytes of the GPU's memory.
    pub(super) fn new(
        display: &mut Display,
        images: Arc<GpuSharedImages>,
        version: WebGlVersion,
        size: Size,
        buffer: DrawingBufferAttributes,
        room: u64,
    ) -> Result<(Self, Created), Over> {
        let webgl = match version {
            WebGlVersion::One => gl_angle::WebGl::One,
            WebGlVersion::Two => gl_angle::WebGl::Two,
        };
        let mut context = display.create_context(webgl).map_err(failed)?;
        let videos = Videos::new(display, Arc::clone(&images));
        let pictures = Pictures::new(display, images, buffer.premultiplied_alpha);
        let mut gl = display.make_current(&mut context).map_err(failed)?;
        let limits = Limits::read(&mut OfContext(&mut gl));
        let webgl_2 = match version {
            WebGlVersion::One => None,
            WebGlVersion::Two => Some(WebGl2Limits::read(&mut OfContext(&mut gl))),
        };
        let extensions = Extensions::of(&mut gl, version);
        let drawing_buffer = DrawingBuffer::new(&mut gl, pictures, buffer, limits, size, room)?;
        // How a page has its rows of pixels is its renderer's to know.
        gl.pixel_store_i(gl::GL_PACK_ALIGNMENT, 1);
        gl.pixel_store_i(gl::GL_UNPACK_ALIGNMENT, 1);
        // What went wrong till here isn't the page's to hear.
        match gl.get_error() {
            gl::GL_NO_ERROR => {}
            error => return Err(lost(format!("it begins with error {error:#x}"))),
        }
        let created = Created {
            limits,
            webgl_2,
            extensions: extensions.supported,
            has_astc_hdr: extensions.has_astc_hdr,
            has_coherent_planes: extensions.has_coherent_planes,
            is_antialiased: drawing_buffer.is_antialiased(),
        };
        let mut memory = Memory::default();
        memory.room = room;
        memory.changed(Change::Canvas(drawing_buffer.bytes()));
        let context = Self {
            context,
            made: Made {
                memory,
                // A byte a pixel.
                most_blocks: usize::try_from(limits.max_texture_size)
                    .unwrap_or(0)
                    .saturating_pow(2),
                ..Made::default()
            },
            drawing_buffer,
            extensions,
            videos,
        };
        Ok((context, created))
    }

    /// How much of the GPU's memory it has, in bytes.
    pub(super) fn bytes(&self) -> u64 {
        self.made.memory.bytes()
    }

    /// It may have as much of that from now on.
    pub(super) fn has_room(&mut self, bytes: u64) {
        self.made.memory.room = bytes;
    }

    /// Does what the commands of `batch` say, in order.
    pub(super) fn run(&mut self, display: &mut Display, batch: &[u8]) -> Result<(), Over> {
        let mut gl = display.make_current(&mut self.context).map_err(failed)?;
        for command in commands(batch) {
            let command = command.map_err(|BadCommand| Over::Refused)?;
            self.made.run(
                &mut gl,
                &mut self.drawing_buffer,
                &mut self.extensions,
                &mut self.videos,
                command,
            )?;
        }
        goes_on(&mut gl)
    }

    /// The picture that a decoder left on the GPU is what textures get that are made of a
    /// video's from now on: none if it isn't there any more.
    pub(super) fn video(
        &mut self,
        display: &mut Display,
        picture: Option<PictureToRead>,
        conversion: &VideoConversion,
    ) -> Result<(), Over> {
        let mut gl = display.make_current(&mut self.context).map_err(failed)?;
        let left = Left::OnGpu(picture);
        self.made
            .convert(&mut gl, &mut self.videos, left, conversion);
        goes_on(&mut gl)
    }

    /// Has the GPU begin with all that it was asked to, and gives what says when it is done.
    pub(super) fn submit(&mut self, display: &mut Display) -> Result<Fence, Over> {
        let mut gl = display.make_current(&mut self.context).map_err(failed)?;
        let fence = gl.submit();
        // The driver may have found only now that it can't.
        goes_on(&mut gl)?;
        Ok(fence)
    }

    /// Has the GPU do all that it was asked to, for ANGLE to see if it no longer does
    /// anything ([`Display::is_lost`]).
    pub(super) fn finish(&mut self, display: &mut Display) {
        if let Ok(mut gl) = display.make_current(&mut self.context) {
            gl.finish();
            // Direct3D's says only as it is asked.
            gl.get_graphics_reset_status();
        }
    }

    /// Loses it, as if the driver had given it up.
    #[cfg(test)]
    pub(super) fn lose(&mut self, display: &mut Display) {
        let mut gl = display.make_current(&mut self.context).unwrap();
        gl.request_extension(c"GL_CHROMIUM_lose_context");
        let why = gl::GL_UNKNOWN_CONTEXT_RESET_EXT;
        gl.lose_context(why, why);
    }

    /// The GPU does what it is asked to from now on once `fence` says so.
    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn wait_for(&mut self, display: &mut Display, fence: std::os::fd::OwnedFd) {
        let mut gl = display.make_current(&mut self.context).unwrap();
        gl.wait_for(fence).unwrap();
    }

    /// What its canvas has, in pixels.
    pub(super) fn size(&self) -> Size {
        self.drawing_buffer.size()
    }

    /// What the page drew till now, for Viz to show: none if Viz has lost what it was
    /// drawn on.
    pub(super) fn show(
        &mut self,
        display: &mut Display,
    ) -> Result<Option<SharedImageHandle>, Over> {
        let mut gl = display.make_current(&mut self.context).map_err(failed)?;
        self.drawing_buffer.show(&mut gl)
    }

    /// The same for who draws with it, and it stays for the page to go on with.
    pub(super) fn copy(
        &mut self,
        display: &mut Display,
    ) -> Result<Option<SharedImageHandle>, Over> {
        let mut gl = display.make_current(&mut self.context).map_err(failed)?;
        self.drawing_buffer.copy(&mut gl)
    }

    pub(super) fn answer(
        &mut self,
        display: &mut Display,
        question: Question,
    ) -> Result<Answer, Over> {
        let mut gl = display.make_current(&mut self.context).map_err(failed)?;
        Ok(match question {
            Question::Error => Answer::Error(self.made.take_error(&mut gl)),
            Question::Integers(which) => {
                let integers = self.made.integers(&mut gl, &self.drawing_buffer, which)?;
                Answer::Integers(BoundedVec::try_new(integers).map_err(lost)?)
            }
            Question::Floats(which) => {
                let floats = self.made.floats(&mut gl, which)?;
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
            Question::Pixels(which) => {
                let drawing_buffer = &self.drawing_buffer;
                Answer::Pixels(pixels(which, |read| drawing_buffer.read(&mut gl, read))?)
            }
            Question::CanvasPixels(which) => {
                let drawing_buffer = &self.drawing_buffer;
                Answer::Pixels(pixels(which, |read| {
                    drawing_buffer.read_canvas(&mut gl, read)
                })?)
            }
            Question::IsCompiled(shader) => {
                let shader = self.made.shaders.name(shader)?;
                let is_done = gl.get_shader_parameter(shader, gl::GL_COMPLETION_STATUS_KHR);
                Answer::IsDone(is_done != 0)
            }
            Question::IsLinked(program) => {
                let program = self.made.programs.name(program)?;
                let is_done = gl.get_program_parameter(program, gl::GL_COMPLETION_STATUS_KHR);
                Answer::IsDone(is_done != 0)
            }
            Question::Text(which) => Answer::Text(Text::new(&match which {
                TextOf::Vendor => gl.vendor(),
                TextOf::Renderer => gl.renderer(),
                TextOf::Shader(shader) => {
                    gl.get_translated_shader_source(self.made.shaders.name(shader)?)
                }
            })),
            Question::FragDataLocation { program, name } => {
                let program = self.made.programs.name(program)?;
                let location = gl.get_frag_data_location(program, &name);
                Answer::Integers(BoundedVec::try_new(vec![location]).map_err(lost)?)
            }
            Question::BufferBytes(which) => Answer::BufferBytes(buffer_bytes(&mut gl, which)?),
            Question::Done(all) => {
                let is_done = |awaited: &Awaited| self.made.is_done(&mut gl, *awaited);
                let all: Result<Vec<_>, Over> = all.iter().map(is_done).collect();
                Answer::Done(BoundedVec::try_new(all?).map_err(lost)?)
            }
        })
    }
}

/// How much room there is for `bytes`, if a page may be told as many at a time.
fn room_for(bytes: u32) -> Result<Vec<u8>, Over> {
    let room = usize::try_from(bytes).unwrap_or(usize::MAX);
    if room > MAX_READ_BYTES {
        return Err(lost("it wants too much at a time"));
    }
    Ok(vec![0; room])
}

/// All of `which`, waiting till the GPU has written them.
fn buffer_bytes(
    gl: &mut Current<'_>,
    which: BytesOf,
) -> Result<Option<BoundedBigBuffer<MAX_READ_BYTES>>, Over> {
    let mut bytes = room_for(which.bytes)?;
    if !gl.get_buffer_sub_data(which.target, which.offset, &mut bytes) {
        return Ok(None);
    }
    BoundedBigBuffer::try_new(bytes).map(Some).map_err(lost)
}

/// Those of `which` that there are of what `of` has bound to be read, waiting for all that is
/// drawn.
fn pixels(
    which: PixelsOf,
    of: impl FnOnce(&mut dyn FnMut(&mut Current<'_>) -> [i32; 2]) -> [i32; 2],
) -> Result<Pixels, Over> {
    let mut bytes = room_for(which.bytes)?;
    let PixelsOf {
        x,
        y,
        width,
        height,
        format,
        kind,
        ..
    } = which;
    let read = of(&mut |gl| gl.read_pixels(x, y, width, height, format, kind, &mut bytes));
    let [columns, rows] = read.map(|count| u32::try_from(count).unwrap_or(0));
    if columns == 0 || rows == 0 {
        bytes.clear();
    }
    Ok(Pixels {
        columns,
        rows,
        bytes: BoundedBigBuffer::try_new(bytes).map_err(lost)?,
    })
}

struct OfContext<'a, 'b>(&'a mut Current<'b>);

impl ReadLimits for OfContext<'_, '_> {
    fn integers(&mut self, name: u32, values: &mut [i32]) {
        self.0.get_integers(name, values);
    }

    fn long_integers(&mut self, name: u32, values: &mut [i64]) {
        self.0.get_long_integers(name, values);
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

/// Something if a fence is done, of which OpenGL says `waited`.
pub(super) fn came_of_waiting(waited: u32) -> Option<u32> {
    matches!(waited, gl::GL_ALREADY_SIGNALED | gl::GL_CONDITION_SATISFIED).then_some(1)
}

/// The names that `names` has, each of which ends with a NUL. No more than one of them more
/// than a program can have: with that it is as wrong as with all.
pub(super) fn varyings(names: &[u8]) -> Vec<&CStr> {
    let names = names.split_inclusive(|byte| *byte == 0);
    let names = names.map_while(|name| CStr::from_bytes_with_nul(name).ok());
    names.take(MAX_VARYINGS.saturating_add(1)).collect()
}

/// How linking went, waiting for it.
fn linked(gl: &mut Current<'_>, program: u32) -> Linked {
    let is_ok = gl.get_program_parameter(program, gl::GL_LINK_STATUS) != 0;
    let (attributes, uniforms) = if is_ok {
        let attributes = active(gl.get_active_attribs(program));
        (attributes, active(gl.get_active_uniforms(program)))
    } else {
        Default::default()
    };
    let (places, blocks, varyings) = if is_ok && gl.webgl() == gl_angle::WebGl::Two {
        let places = gl.get_uniform_places(program).into_iter().map(place);
        let blocks = gl.get_uniform_blocks(program).into_iter().map(block);
        let varyings = active(gl.get_transform_feedback_varyings(program));
        (as_many(places), as_many(blocks), varyings)
    } else {
        Default::default()
    };
    let varyings_mode = match gl.webgl() {
        gl_angle::WebGl::One => 0,
        gl_angle::WebGl::Two => {
            let mode = gl.get_program_parameter(program, gl::GL_TRANSFORM_FEEDBACK_BUFFER_MODE);
            mode.cast_unsigned()
        }
    };
    Linked {
        is_ok,
        is_valid: gl.get_program_parameter(program, gl::GL_VALIDATE_STATUS) != 0,
        log: Log::new(&gl.get_program_info_log(program)),
        attributes,
        uniforms,
        places,
        blocks,
        varyings,
        varyings_mode,
    }
}

/// As many of `all` as there is room for, which are all that there are.
fn as_many<T, const MOST: usize>(all: impl Iterator<Item = T>) -> BoundedVec<T, MOST> {
    BoundedVec::try_new(all.take(MOST).collect()).unwrap_or_default()
}

fn active<const MOST: usize>(all: Vec<gl_angle::ActiveInfo>) -> BoundedVec<ActiveInfo, MOST> {
    as_many(all.into_iter().map(|info| ActiveInfo {
        name: name(&info.name),
        kind: info.kind,
        size: info.size,
        location: info.location,
    }))
}

/// `name`, or its beginning: a member's of a struct may be longer than any that WebGL takes,
/// and others are known by how many come before them.
fn name(name: &str) -> BoundedString<MAX_NAME_BYTES> {
    BoundedString::try_new(truncate_utf8_bytes(name, MAX_NAME_BYTES)).unwrap_or_default()
}

fn place(place: gl_angle::UniformPlace) -> UniformPlace {
    UniformPlace {
        block: place.block,
        offset: place.offset,
        array_stride: place.array_stride,
        matrix_stride: place.matrix_stride,
        is_row_major: place.is_row_major,
    }
}

fn block(block: gl_angle::UniformBlock) -> UniformBlock {
    UniformBlock {
        name: name(&block.name),
        size: block.size,
        in_vertex_shader: block.in_vertex_shader,
        in_fragment_shader: block.in_fragment_shader,
        uniforms: as_many(block.uniforms.into_iter()),
    }
}

/// Has `into` be the numbers of 32 bits that `bytes` are.
fn read_numbers<T>(into: &mut Vec<T>, bytes: &[u8], number: fn([u8; 4]) -> T) {
    into.clear();
    into.extend(bytes.as_chunks().0.iter().copied().map(number));
}

impl Made {
    fn run(
        &mut self,
        gl: &mut Current<'_>,
        drawing_buffer: &mut DrawingBuffer,
        extensions: &mut Extensions,
        videos: &mut Videos,
        command: Command<'_>,
    ) -> Result<(), Over> {
        match command {
            Command::Plain(plain) => match self.change_by(gl, &plain) {
                None => run_plain(gl, plain),
                Some(change) => {
                    self.allocate(gl, change, |gl| run_plain(gl, plain));
                }
            },
            Command::EnableExtension(extension) => {
                extensions.turn_on(gl, extension);
                if extensions.supported.has(extension) {
                    match extension {
                        Extension::OesDrawBuffersIndexed => drawing_buffer.use_masks(),
                        Extension::WebglShaderPixelLocalStorage => {
                            drawing_buffer.use_local_storage();
                        }
                        _ => {}
                    }
                }
            }

            Command::Clear { mask } => gl.clear(mask),
            Command::ClearBuffer {
                buffer,
                index,
                values,
            } => match values {
                ClearValues::Floats(values) => gl.clear_buffer_fv(buffer, index, &values),
                ClearValues::Integers(values) => gl.clear_buffer_iv(buffer, index, &values),
                ClearValues::Unsigned(values) => gl.clear_buffer_uiv(buffer, index, &values),
            },
            Command::DrawingBufferColorSpace(color_space) => {
                drawing_buffer.set_color_space(gl, color_space)?;
            }
            Command::ColorMask(mask) => drawing_buffer.set_color_mask(gl, mask),
            Command::IndexedColorMask { index, mask } => {
                drawing_buffer.set_indexed_color_mask(gl, index, mask);
            }
            Command::DrawArrays { mode, first, count } => gl.draw_arrays(mode, first, count),
            Command::DrawArraysInstanced {
                mode,
                first,
                count,
                instances,
            } => gl.draw_arrays_instanced(mode, first, count, instances),
            Command::DrawBuffers { buffers } => {
                let mut numbers = Vec::new();
                read_numbers(&mut numbers, &buffers, u32::from_ne_bytes);
                let is_set = drawing_buffer.set_draw_buffers(gl, &numbers);
                self.or_fail(is_set);
            }
            Command::DrawElements {
                mode,
                count,
                kind,
                offset,
            } => gl.draw_elements(mode, count, kind, offset_of(offset)),
            Command::DrawElementsInstanced {
                mode,
                count,
                kind,
                offset,
                instances,
            } => gl.draw_elements_instanced(mode, count, kind, offset_of(offset), instances),
            Command::DrawRangeElements {
                mode,
                start,
                end,
                count,
                kind,
                offset,
            } => gl.draw_range_elements(mode, [start, end], count, kind, offset_of(offset)),
            Command::Flush => gl.flush(),
            Command::MultiDraw {
                mode,
                kind,
                is_instanced,
                draws,
            } => self.draw_many(gl, mode, kind, is_instanced, &draws),
            Command::Resize { width, height } => {
                let room = self.memory.room_for_canvas();
                drawing_buffer.resize(gl, Size::new(width, height), room)?;
                self.memory.changed(Change::Canvas(drawing_buffer.bytes()));
            }

            Command::BindBuffer { target, buffer } => {
                gl.bind_buffer(target, self.buffers.name_or_none(buffer)?);
            }
            Command::BindBufferBase {
                target,
                index,
                buffer,
            } => gl.bind_buffer_base(target, index, self.buffers.name_or_none(buffer)?),
            Command::BindBufferRange {
                target,
                index,
                buffer,
                offset,
                size,
            } => {
                let buffer = self.buffers.name_or_none(buffer)?;
                gl.bind_buffer_range(target, index, buffer, offset, size);
            }
            Command::BufferData {
                target,
                size,
                usage,
            } => self.allocate_buffer(gl, target, size, |gl| {
                gl.buffer_data_of_zeros(target, size, usage);
            }),
            Command::BufferDataFrom {
                target,
                data,
                usage,
            } => {
                let size = i64::try_from(data.len()).unwrap_or(i64::MAX);
                self.allocate_buffer(gl, target, size, |gl| gl.buffer_data(target, &data, usage));
            }
            Command::BufferSubData {
                target,
                offset,
                data,
            } => gl.buffer_sub_data(target, offset, &data),
            Command::CreateBuffer { buffer } => self.buffers.add(buffer, gl.create_buffer())?,
            Command::DeleteBuffer { buffer } => {
                let buffer = self.buffers.remove(buffer)?;
                gl.delete_buffer(buffer);
                self.memory.buffer_deleted(buffer);
            }
            Command::BindVertexArray { array } => {
                gl.bind_vertex_array(self.vertex_arrays.name_or_none(array)?);
            }
            Command::CreateVertexArray { array } => {
                self.vertex_arrays.add(array, gl.create_vertex_array())?;
            }
            Command::DeleteVertexArray { array } => {
                gl.delete_vertex_array(self.vertex_arrays.remove(array)?);
            }
            Command::VertexAttribPointer {
                index,
                size,
                kind,
                normalized,
                stride,
                offset,
            } => {
                let offset = offset_of(offset);
                gl.vertex_attrib_pointer(index, size, kind, normalized, stride, offset);
            }
            Command::VertexAttribIPointer {
                index,
                size,
                kind,
                stride,
                offset,
            } => gl.vertex_attrib_i_pointer(index, size, kind, stride, offset_of(offset)),

            Command::AttachShader { program, shader } => {
                gl.attach_shader(self.programs.name(program)?, self.shaders.name(shader)?);
            }
            Command::BindAttribLocation {
                program,
                index,
                name,
            } => gl.bind_attrib_location(self.programs.name(program)?, index, name),
            Command::CompileShader { shader } => gl.compile_shader(self.shaders.name(shader)?),
            Command::CreateProgram { program } => {
                self.programs.add(program, gl.create_program())?
            }
            Command::CreateShader { shader, kind } => {
                self.shaders.add(shader, gl.create_shader(kind))?;
            }
            Command::DeleteProgram { program } => gl.delete_program(self.programs.remove(program)?),
            Command::DeleteShader { shader } => gl.delete_shader(self.shaders.remove(shader)?),
            Command::DetachShader { program, shader } => {
                gl.detach_shader(self.programs.name(program)?, self.shaders.name(shader)?);
            }
            Command::LinkProgram { program } => gl.link_program(self.programs.name(program)?),
            Command::UniformBlockBinding {
                program,
                block,
                binding,
            } => gl.uniform_block_binding(self.programs.name(program)?, block, binding),
            Command::ShaderSource { shader, source } => {
                gl.shader_source(self.shaders.name(shader)?, source);
            }
            Command::Uniform {
                location,
                kind,
                is_transposed,
                values,
            } => self.set_uniform(gl, location, kind, is_transposed, &values),
            Command::TransformFeedbackVaryings {
                program,
                names,
                mode,
            } => {
                let program = self.programs.name(program)?;
                gl.transform_feedback_varyings(program, &varyings(&names), mode);
            }
            Command::UseProgram { program } => {
                gl.use_program(self.programs.name_or_none(program)?);
            }
            Command::ValidateProgram { program } => {
                gl.validate_program(self.programs.name(program)?);
            }

            Command::BeginQuery { target, query } => {
                gl.begin_query(target, self.queries.name(query)?);
            }
            Command::BeginTransformFeedback { mode } => gl.begin_transform_feedback(mode),
            Command::BindTransformFeedback { feedback } => {
                let feedback = self.transform_feedbacks.name_or_none(feedback)?;
                gl.bind_transform_feedback(gl::GL_TRANSFORM_FEEDBACK, feedback);
            }
            Command::CreateQuery { query } => self.queries.add(query, gl.create_query())?,
            Command::CreateTransformFeedback { feedback } => {
                let name = gl.create_transform_feedback();
                self.transform_feedbacks.add(feedback, name)?;
            }
            Command::DeleteQuery { query } => gl.delete_query(self.queries.remove(query)?),
            Command::DeleteSync { fence } => gl.delete_sync(self.fences.remove(fence)?),
            Command::DeleteTransformFeedback { feedback } => {
                gl.delete_transform_feedback(self.transform_feedbacks.remove(feedback)?);
            }
            Command::EndQuery { target } => gl.end_query(target),
            Command::FenceSync { fence } => {
                let name = gl.fence_sync(gl::GL_SYNC_GPU_COMMANDS_COMPLETE, 0);
                self.fences.add(fence, name)?;
            }
            Command::ResumeTransformFeedback => gl.resume_transform_feedback(),

            Command::BindFramebuffer {
                target,
                framebuffer,
            } => {
                let framebuffer =
                    framebuffer.map(|framebuffer| self.framebuffers.name(framebuffer));
                let is_bound =
                    drawing_buffer.bind_framebuffer(gl, target, framebuffer.transpose()?);
                self.or_fail(is_bound);
            }
            Command::BindRenderbuffer { renderbuffer } => {
                let renderbuffer = self.renderbuffers.name_or_none(renderbuffer)?;
                gl.bind_renderbuffer(gl::GL_RENDERBUFFER, renderbuffer);
            }
            Command::BindSampler { unit, sampler } => {
                gl.bind_sampler(unit, self.samplers.name_or_none(sampler)?);
            }
            Command::BindTexture { target, texture } => {
                gl.bind_texture(target, self.textures.name_or_none(texture)?);
            }
            Command::BlitFramebuffer {
                from,
                to,
                mask,
                filter,
            } => drawing_buffer.blit(gl, from, to, mask, filter),
            Command::BlocksBefore(blocks) => {
                if self.blocks.len().saturating_add(blocks.len()) > self.most_blocks {
                    return Err(lost("it has more for a texture than there is in any"));
                }
                self.blocks.extend_from_slice(&blocks);
            }
            Command::CompressedTexImage {
                target,
                level,
                internal_format,
                size,
                border,
                blocks,
            } => {
                let before = std::mem::take(&mut self.blocks);
                let is_there = match blocks {
                    Blocks::Here(_) => true,
                    Blocks::InBuffer { .. } => {
                        let name = gl::GL_PIXEL_UNPACK_BUFFER_BINDING;
                        gl.webgl() == WebGl::Two && bound(gl, name) != 0
                    }
                };
                if !is_there {
                    // Nothing would be done, and no error say so.
                    return Ok(());
                }
                let texels = TexelsOf::of(internal_format, 0);
                let change = self.memory.level(gl, target, level, size, texels);
                self.allocate(gl, change, |gl| {
                    with_blocks(before, blocks, |blocks| {
                        if is_deep(target) {
                            gl.compressed_tex_image_3d(
                                target,
                                level,
                                internal_format,
                                size,
                                border,
                                blocks,
                            );
                        } else {
                            let [width, height, _] = size;
                            gl.compressed_tex_image_2d(
                                target,
                                level,
                                internal_format,
                                width,
                                height,
                                border,
                                blocks,
                            );
                        }
                    });
                });
            }
            Command::CompressedTexSubImage {
                target,
                level,
                at,
                size,
                format,
                blocks,
            } => with_blocks(std::mem::take(&mut self.blocks), blocks, |blocks| {
                if is_deep(target) {
                    gl.compressed_tex_sub_image_3d(target, level, at, size, format, blocks);
                } else {
                    let ([x, y, _], [width, height, _]) = (at, size);
                    gl.compressed_tex_sub_image_2d(
                        target, level, x, y, width, height, format, blocks,
                    );
                }
            }),
            Command::CopyTexImage2D {
                target,
                level,
                internal_format,
                x,
                y,
                width,
                height,
                border,
            } => {
                if drawing_buffer.is_read_without_alpha() && has_alpha(internal_format) {
                    self.fail(gl::GL_INVALID_OPERATION);
                    return Ok(());
                }
                let texels = TexelsOf::of(internal_format, gl::GL_UNSIGNED_BYTE);
                let size = [width, height, 1];
                let change = self.memory.level(gl, target, level, size, texels);
                self.allocate(gl, change, |gl| {
                    drawing_buffer.read(gl, |gl| {
                        gl.copy_tex_image_2d(
                            target,
                            level,
                            internal_format,
                            x,
                            y,
                            width,
                            height,
                            border,
                        );
                    });
                });
            }
            Command::CopyTexSubImage {
                target,
                level,
                to,
                x,
                y,
                width,
                height,
            } => {
                if drawing_buffer.is_read_without_alpha() {
                    let mut size = [0];
                    gl.get_tex_level_integers(target, level, gl::GL_TEXTURE_ALPHA_SIZE, &mut size);
                    if size != [0] {
                        self.fail(gl::GL_INVALID_OPERATION);
                        return Ok(());
                    }
                }
                let [to_x, to_y, to_z] = to;
                drawing_buffer.read(gl, |gl| {
                    if is_deep(target) {
                        gl.copy_tex_sub_image_3d(
                            target, level, to_x, to_y, to_z, x, y, width, height,
                        );
                    } else {
                        gl.copy_tex_sub_image_2d(target, level, to_x, to_y, x, y, width, height);
                    }
                });
            }
            Command::CreateFramebuffer { framebuffer } => {
                self.framebuffers
                    .add(framebuffer, gl.create_framebuffer())?;
            }
            Command::CreateRenderbuffer { renderbuffer } => {
                self.renderbuffers
                    .add(renderbuffer, gl.create_renderbuffer())?;
            }
            Command::CreateSampler { sampler } => {
                self.samplers.add(sampler, gl.create_sampler())?;
            }
            Command::CreateTexture { texture } => {
                self.textures.add(texture, gl.create_texture())?;
            }
            Command::DeleteFramebuffer { framebuffer } => {
                let framebuffer = self.framebuffers.remove(framebuffer)?;
                gl.delete_framebuffer(framebuffer);
                drawing_buffer.framebuffer_deleted(gl, framebuffer);
            }
            Command::DeleteRenderbuffer { renderbuffer } => {
                let renderbuffer = self.renderbuffers.remove(renderbuffer)?;
                gl.delete_renderbuffer(renderbuffer);
                self.memory.renderbuffer_deleted(renderbuffer);
            }
            Command::DeleteSampler { sampler } => {
                gl.delete_sampler(self.samplers.remove(sampler)?);
            }
            Command::DeleteTexture { texture } => {
                let texture = self.textures.remove(texture)?;
                gl.delete_texture(texture);
                self.memory.texture_deleted(texture);
            }
            Command::FramebufferRenderbuffer {
                target,
                attachment,
                renderbuffer,
            } => {
                is_pages(drawing_buffer, target)?;
                let renderbuffer = self.renderbuffers.name_or_none(renderbuffer)?;
                gl.framebuffer_renderbuffer(target, attachment, gl::GL_RENDERBUFFER, renderbuffer);
            }
            Command::FramebufferTexture2D {
                target,
                attachment,
                texture_target,
                texture,
                level,
            } => {
                is_pages(drawing_buffer, target)?;
                let texture = self.textures.name_or_none(texture)?;
                gl.framebuffer_texture_2d(target, attachment, texture_target, texture, level);
            }
            Command::FramebufferTextureLayer {
                target,
                attachment,
                texture,
                level,
                layer,
            } => {
                is_pages(drawing_buffer, target)?;
                let texture = self.textures.name(texture)?;
                gl.framebuffer_texture_layer(target, attachment, texture, level, layer);
            }
            Command::BeginPixelLocalStorage { loads } => {
                is_pages(drawing_buffer, gl::GL_DRAW_FRAMEBUFFER)?;
                let mut numbers = Vec::new();
                read_numbers(&mut numbers, &loads, u32::from_ne_bytes);
                gl.begin_pixel_local_storage(&numbers);
            }
            Command::EndPixelLocalStorage { stores } => {
                is_pages(drawing_buffer, gl::GL_DRAW_FRAMEBUFFER)?;
                let mut numbers = Vec::new();
                read_numbers(&mut numbers, &stores, u32::from_ne_bytes);
                gl.end_pixel_local_storage(&numbers);
            }
            Command::EndPixelLocalStorageImplicit => gl.end_pixel_local_storage_implicit(),
            Command::PixelLocalClearValue { plane, values } => {
                is_pages(drawing_buffer, gl::GL_DRAW_FRAMEBUFFER)?;
                match values {
                    ClearValues::Floats(values) => {
                        gl.framebuffer_pixel_local_clear_value_fv(plane, &values);
                    }
                    ClearValues::Integers(values) => {
                        gl.framebuffer_pixel_local_clear_value_iv(plane, &values);
                    }
                    ClearValues::Unsigned(values) => {
                        gl.framebuffer_pixel_local_clear_value_uiv(plane, &values);
                    }
                }
            }
            Command::PixelLocalStorageBarrier => {
                is_pages(drawing_buffer, gl::GL_DRAW_FRAMEBUFFER)?;
                gl.pixel_local_storage_barrier();
            }
            Command::PixelLocalTexture {
                plane,
                texture,
                level,
                layer,
                usage,
            } => {
                is_pages(drawing_buffer, gl::GL_DRAW_FRAMEBUFFER)?;
                let texture = self.textures.name_or_none(texture)?;
                gl.framebuffer_texture_pixel_local_storage(plane, texture, level, layer, usage);
            }
            Command::InvalidateFramebuffer {
                target,
                attachments,
                area,
            } => {
                let mut numbers = Vec::new();
                read_numbers(&mut numbers, &attachments, u32::from_ne_bytes);
                let is_done = drawing_buffer.invalidate(gl, target, &numbers, area);
                self.or_fail(is_done);
            }
            Command::ReadBuffer { buffer } => {
                let is_set = drawing_buffer.set_read_buffer(gl, buffer);
                self.or_fail(is_set);
            }
            Command::ReadPixelsToBuffer {
                x,
                y,
                width,
                height,
                format,
                kind,
                offset,
                params,
            } => drawing_buffer.read(gl, |gl| {
                with_params(gl, &PACKING, params, |gl| {
                    let offset = offset_of(offset);
                    gl.read_pixels_to_buffer(x, y, width, height, format, kind, offset);
                });
            }),
            Command::SamplerParameterf {
                sampler,
                name,
                value,
            } => gl.sampler_parameter_f(self.samplers.name(sampler)?, name, value),
            Command::SamplerParameteri {
                sampler,
                name,
                value,
            } => gl.sampler_parameter_i(self.samplers.name(sampler)?, name, value),
            Command::TexImage {
                part,
                target,
                level,
                internal_format,
                size,
                border,
                format,
                kind,
                pixels,
            } => {
                let internal_format = extensions.internal_format(internal_format, kind);
                let texels = TexelsOf::of(internal_format.cast_unsigned(), kind);
                let change = self.memory.level(gl, target, level, size, texels);
                let is_video = pixels == Texels::Video;
                let is_made = self.allocate(gl, change, |gl| {
                    with_texels(gl, pixels, |gl, pixels| {
                        if is_deep(target) {
                            gl.tex_image_3d(
                                target,
                                level,
                                internal_format,
                                size,
                                border,
                                format,
                                kind,
                                pixels,
                            );
                        } else {
                            let [width, height, _] = size;
                            gl.tex_image_2d(
                                target,
                                level,
                                internal_format,
                                width,
                                height,
                                border,
                                format,
                                kind,
                                pixels,
                            );
                        }
                    });
                });
                if part == Part::First {
                    self.goes_on = is_made;
                }
                if is_made && is_video {
                    let to = bound_texture(gl, target);
                    let [width, height, _] = size;
                    if !videos.copy_to(gl, to, level, [0; 2], [width, height]) {
                        self.fail(gl::GL_OUT_OF_MEMORY);
                    }
                }
            }
            Command::TexSubImage {
                part: _,
                target,
                level,
                at,
                size,
                format,
                kind,
                pixels: Texels::Video,
            } => {
                let ([x, y, _], [width, height, _]) = (at, size);
                self.take_errors(gl);
                // Of none of its pixels, for what is wrong with the rest of it.
                let none = gl_angle::Texels::Memory(&[]);
                gl.tex_sub_image_2d(target, level, x, y, 0, 0, format, kind, none);
                if !self.take_errors(gl) {
                    let to = bound_texture(gl, target);
                    if !videos.copy_to(gl, to, level, [x, y], [width, height]) {
                        self.fail(gl::GL_OUT_OF_MEMORY);
                    }
                }
            }
            Command::TexSubImage {
                part,
                target,
                level,
                at,
                size,
                format,
                kind,
                pixels,
            } => self.run_part(gl, part, |gl| {
                with_texels(gl, pixels, |gl, pixels| {
                    if is_deep(target) {
                        gl.tex_sub_image_3d(target, level, at, size, format, kind, pixels);
                    } else {
                        let ([x, y, _], [width, height, _]) = (at, size);
                        gl.tex_sub_image_2d(
                            target, level, x, y, width, height, format, kind, pixels,
                        );
                    }
                });
            }),
            Command::VideoRows {
                size,
                plane,
                row,
                samples,
            } => {
                if !is_video_size(size) {
                    return Err(lost("no video is as large"));
                }
                if !videos.has_planes(size) {
                    let change = Change::Videos(videos.bytes_with_planes(size));
                    if self.memory.has_room_for(&change) {
                        videos.make_planes(size);
                    } else {
                        videos.has_no_room_for_planes();
                    }
                    self.memory.changed(Change::Videos(videos.bytes()));
                }
                videos.write_rows(size, plane, row, &samples)?;
            }
            Command::Video(conversion) => self.convert(gl, videos, Left::InPlanes, &conversion),
        }
        Ok(())
    }

    /// What is `left` of a video is the picture that textures get from now on, if there is room
    /// for it.
    fn convert(
        &mut self,
        gl: &mut Current<'_>,
        videos: &mut Videos,
        left: Left,
        conversion: &VideoConversion,
    ) {
        let change = Change::Videos(videos.bytes_with(&left, conversion));
        if self.memory.has_room_for(&change) {
            videos.convert(gl, left, conversion);
        } else {
            videos.has_no_room();
        }
        self.memory.changed(Change::Videos(videos.bytes()));
    }

    /// What there is once `plain` is done, if that takes memory.
    fn change_by(&self, gl: &mut Current<'_>, plain: &Plain) -> Option<Change> {
        Some(match *plain {
            Plain::GenerateMipmap { target } => self.memory.mipmap(gl, target),
            Plain::RenderbufferStorage {
                internal_format,
                width,
                height,
                ..
            } => Change::of_renderbuffer(gl, 0, internal_format, [width, height]),
            Plain::RenderbufferStorageMultisample {
                samples,
                internal_format,
                width,
                height,
                ..
            } => Change::of_renderbuffer(gl, samples, internal_format, [width, height]),
            Plain::TexStorage2D {
                target,
                levels,
                internal_format,
                width,
                height,
            } => {
                let texels = TexelsOf::of(internal_format, 0);
                Memory::storage(gl, target, levels, [width, height, 1], texels)
            }
            Plain::TexStorage3D {
                target,
                levels,
                internal_format,
                width,
                height,
                depth,
            } => {
                let texels = TexelsOf::of(internal_format, 0);
                Memory::storage(gl, target, levels, [width, height, depth], texels)
            }
            _ => return None,
        })
    }

    /// Does `make`, after which there is `change`, if there is room for that. Whether it is
    /// done.
    fn allocate(
        &mut self,
        gl: &mut Current<'_>,
        change: Change,
        make: impl FnOnce(&mut Current<'_>),
    ) -> bool {
        // What can't be isn't, whether there is room or not.
        if !self.memory.has_room_for(&change) && !change.is_impossible(gl) {
            self.fail(gl::GL_OUT_OF_MEMORY);
            return false;
        }
        self.take_errors(gl);
        make(gl);
        let is_made = !self.take_errors(gl);
        if is_made {
            self.memory.changed(change);
        }
        is_made
    }

    /// The same of the buffer that is bound to `target`, which is to have `size` bytes.
    fn allocate_buffer(
        &mut self,
        gl: &mut Current<'_>,
        target: u32,
        size: i64,
        make: impl FnOnce(&mut Current<'_>),
    ) {
        match Change::of_buffer(gl, target, size) {
            // That is an error.
            None => make(gl),
            Some(change) => {
                self.allocate(gl, change, make);
            }
        }
    }

    /// Draws as many as there are numbers for in each of the lists of `draws`, one after
    /// another.
    fn draw_many(
        &mut self,
        gl: &mut Current<'_>,
        mode: u32,
        kind: Option<u32>,
        is_instanced: bool,
        draws: &[u8],
    ) {
        read_numbers(&mut self.integers, draws, i32::from_ne_bytes);
        let all = &self.integers;
        let many = if is_instanced {
            all.len() / 3
        } else {
            all.len() / 2
        };
        let (starts, rest) = all.split_at_checked(many).unwrap_or_default();
        let (counts, instances) = rest.split_at_checked(many).unwrap_or_default();
        let Some(kind) = kind else {
            return if is_instanced {
                gl.multi_draw_arrays_instanced(mode, starts, counts, instances);
            } else {
                gl.multi_draw_arrays(mode, starts, counts);
            };
        };
        let offsets = starts
            .iter()
            .map(|offset| offset_of(offset.cast_unsigned()));
        let offsets: Vec<usize> = offsets.collect();
        if is_instanced {
            gl.multi_draw_elements_instanced(mode, counts, kind, &offsets, instances);
        } else {
            gl.multi_draw_elements(mode, counts, kind, &offsets);
        }
    }

    /// Does `run`, which is `part` of what the page called.
    fn run_part(&mut self, gl: &mut Current<'_>, part: Part, run: impl FnOnce(&mut Current<'_>)) {
        match part {
            Part::All => run(gl),
            Part::First => {
                self.take_errors(gl);
                run(gl);
                self.goes_on = !self.take_errors(gl);
            }
            Part::Next if self.goes_on => run(gl),
            Part::Next => {}
        }
    }

    /// It may be an error that OpenGL didn't find.
    fn or_fail(&mut self, is_done: Result<(), u32>) {
        if let Err(error) = is_done {
            self.fail(error);
        }
    }

    /// The page called something wrongly, which OpenGL didn't find.
    fn fail(&mut self, error: u32) {
        if !self.errors.contains(&error) {
            self.errors.push(error);
        }
    }

    /// OpenGL's errors are kept here from now on. Whether there were any.
    fn take_errors(&mut self, gl: &mut Current<'_>) -> bool {
        let mut any = false;
        // It has one of each kind at most, but gives one of a lost context forever.
        for _ in gl::GL_INVALID_ENUM..=gl::GL_CONTEXT_LOST {
            match gl.get_error() {
                gl::GL_NO_ERROR => break,
                error => self.fail(error),
            }
            any = true;
        }
        any
    }

    /// One of the errors that the page hasn't heard of, or `GL_NO_ERROR`.
    fn take_error(&mut self, gl: &mut Current<'_>) -> u32 {
        // The same one that both have is one: OpenGL has one of a kind till it is heard of.
        self.take_errors(gl);
        if self.errors.is_empty() {
            gl::GL_NO_ERROR
        } else {
            self.errors.remove(0)
        }
    }

    /// What came of `awaited`, if the GPU is done with it. That is begun with, if it wasn't:
    /// else it would never be.
    fn is_done(&self, gl: &mut Current<'_>, awaited: Awaited) -> Result<Option<u32>, Over> {
        Ok(match awaited {
            Awaited::Query(query) => {
                let query = self.queries.name(query)?;
                let is_done = gl.get_query_parameter(query, gl::GL_QUERY_RESULT_AVAILABLE) != 0;
                is_done.then(|| gl.get_query_parameter(query, gl::GL_QUERY_RESULT))
            }
            Awaited::Fence(fence) => {
                let fence = self.fences.name(fence)?;
                came_of_waiting(gl.client_wait_sync(fence, gl::GL_SYNC_FLUSH_COMMANDS_BIT, 0))
            }
        })
    }

    fn integers(
        &self,
        gl: &mut Current<'_>,
        drawing_buffer: &DrawingBuffer,
        which: Numbers,
    ) -> Result<Vec<i32>, Over> {
        let mask = gl::GL_COLOR_WRITEMASK;
        let kept = match which {
            Numbers::OfContext { name } => drawing_buffer.integers(name),
            Numbers::OfIndexed { name, index: 0 } if name == mask => drawing_buffer.integers(mask),
            _ => None,
        };
        if let Some(integers) = kept {
            return Ok(integers);
        }
        let mut integers = vec![0; MAX_NUMBERS];
        let count = match which {
            Numbers::OfContext { name } => gl.get_integers(name, &mut integers),
            Numbers::OfBuffer { target, name } => {
                gl.get_buffer_integers(target, name, &mut integers)
            }
            Numbers::OfAttribute {
                index,
                name: name @ gl::GL_CURRENT_VERTEX_ATTRIB,
            } => gl.get_vertex_attrib_pure_integers(index, name, &mut integers),
            Numbers::OfAttribute { index, name } => {
                gl.get_vertex_attrib_integers(index, name, &mut integers)
            }
            Numbers::OffsetOfAttribute { index, name } => {
                let offset = gl.get_vertex_attrib_offset(index, name);
                // The page's renderer lets it be no more than that.
                let offset = offset.map(|offset| i32::try_from(offset).unwrap_or(i32::MAX));
                return Ok(offset.into_iter().collect());
            }
            Numbers::OfUniform { program, location } => {
                gl.get_uniform_integers(self.programs.name(program)?, location, &mut integers)
            }
            Numbers::OfUnsignedUniform { program, location } => {
                let mut unsigned = [0; MAX_NUMBERS];
                let program = self.programs.name(program)?;
                let count = gl.get_uniform_unsigned_integers(program, location, &mut unsigned);
                let unsigned = unsigned.into_iter().take(count);
                return Ok(unsigned.map(u32::cast_signed).collect());
            }
            Numbers::OfPrecision { shader, precision } => {
                return Ok(gl.get_shader_precision_format(shader, precision).into());
            }
            Numbers::OfSampler { sampler, name } => {
                gl.get_sampler_integers(self.samplers.name(sampler)?, name, &mut integers)
            }
            Numbers::OfTexture { target, name } => gl.get_tex_integers(target, name, &mut integers),
            Numbers::OfRenderbuffer { name } => {
                gl.get_renderbuffer_integers(gl::GL_RENDERBUFFER, name, &mut integers)
            }
            Numbers::OfAttachment {
                target,
                attachment,
                name,
            } => gl.get_framebuffer_attachment_integers(target, attachment, name, &mut integers),
            Numbers::OfPlane {
                plane,
                name:
                    name @ (gl::GL_PIXEL_LOCAL_TEXTURE_NAME_ANGLE
                    | gl::GL_PIXEL_LOCAL_CLEAR_VALUE_UNSIGNED_INT_ANGLE),
            } => {
                let mut unsigned = [0; MAX_NUMBERS];
                let count = gl.get_plane_unsigned_integers(plane, name, &mut unsigned);
                let unsigned = unsigned.into_iter().take(count);
                if name == gl::GL_PIXEL_LOCAL_TEXTURE_NAME_ANGLE {
                    let ids = unsigned.filter_map(|name| self.textures.id(name));
                    return Ok(ids.map(|TextureId(id)| id.cast_signed()).collect());
                }
                return Ok(unsigned.map(u32::cast_signed).collect());
            }
            Numbers::OfPlane { plane, name } => gl.get_plane_integers(plane, name, &mut integers),
            Numbers::StatusOfFramebuffer { target } => {
                return Ok(vec![gl.check_framebuffer_status(target).cast_signed()]);
            }
            Numbers::OfRenderbufferFormat { format, name } => {
                gl.get_internal_format_integers(gl::GL_RENDERBUFFER, format, name, &mut integers)
            }
            Numbers::OfIndexed { name, index } => {
                gl.get_indexed_integers(name, index, &mut integers)
            }
            Numbers::OfUniformBlock {
                program,
                block,
                name,
            } => {
                let program = self.programs.name(program)?;
                gl.get_uniform_block_integers(program, block, name, &mut integers)
            }
        };
        integers.truncate(count);
        Ok(integers)
    }

    fn floats(&self, gl: &mut Current<'_>, which: Numbers) -> Result<Vec<f32>, Over> {
        let mut floats = vec![0.0; MAX_NUMBERS];
        let count = match which {
            Numbers::OfContext { name } => gl.get_floats(name, &mut floats),
            Numbers::OfAttribute { index, name } => {
                gl.get_vertex_attrib_floats(index, name, &mut floats)
            }
            Numbers::OfUniform { program, location } => {
                gl.get_uniform_floats(self.programs.name(program)?, location, &mut floats)
            }
            Numbers::OfSampler { sampler, name } => {
                gl.get_sampler_floats(self.samplers.name(sampler)?, name, &mut floats)
            }
            Numbers::OfTexture { target, name } => gl.get_tex_floats(target, name, &mut floats),
            Numbers::OfPlane { plane, name } => gl.get_plane_floats(plane, name, &mut floats),
            // Those are whole.
            Numbers::OfIndexed { .. }
            | Numbers::OfUniformBlock { .. }
            | Numbers::OfBuffer { .. }
            | Numbers::OffsetOfAttribute { .. }
            | Numbers::OfUnsignedUniform { .. }
            | Numbers::OfPrecision { .. }
            | Numbers::OfRenderbuffer { .. }
            | Numbers::OfRenderbufferFormat { .. }
            | Numbers::OfAttachment { .. }
            | Numbers::StatusOfFramebuffer { .. } => 0,
        };
        floats.truncate(count);
        Ok(floats)
    }

    fn set_uniform(
        &mut self,
        gl: &mut Current<'_>,
        at: i32,
        kind: UniformKind,
        by_row: bool,
        values: &[u8],
    ) {
        let Self {
            floats,
            integers,
            unsigned,
            ..
        } = self;
        match kind {
            UniformKind::Int1 | UniformKind::Int2 | UniformKind::Int3 | UniformKind::Int4 => {
                read_numbers(integers, values, i32::from_ne_bytes);
            }
            UniformKind::Uint1 | UniformKind::Uint2 | UniformKind::Uint3 | UniformKind::Uint4 => {
                read_numbers(unsigned, values, u32::from_ne_bytes);
            }
            _ => read_numbers(floats, values, f32::from_ne_bytes),
        }
        match kind {
            UniformKind::Float1 => gl.uniform_1fv(at, floats.as_chunks().0),
            UniformKind::Float2 => gl.uniform_2fv(at, floats.as_chunks().0),
            UniformKind::Float3 => gl.uniform_3fv(at, floats.as_chunks().0),
            UniformKind::Float4 => gl.uniform_4fv(at, floats.as_chunks().0),
            UniformKind::Int1 => gl.uniform_1iv(at, integers.as_chunks().0),
            UniformKind::Int2 => gl.uniform_2iv(at, integers.as_chunks().0),
            UniformKind::Int3 => gl.uniform_3iv(at, integers.as_chunks().0),
            UniformKind::Int4 => gl.uniform_4iv(at, integers.as_chunks().0),
            UniformKind::Uint1 => gl.uniform_1uiv(at, unsigned.as_chunks().0),
            UniformKind::Uint2 => gl.uniform_2uiv(at, unsigned.as_chunks().0),
            UniformKind::Uint3 => gl.uniform_3uiv(at, unsigned.as_chunks().0),
            UniformKind::Uint4 => gl.uniform_4uiv(at, unsigned.as_chunks().0),
            UniformKind::Matrix2 => gl.uniform_matrix_2fv(at, by_row, floats.as_chunks().0),
            UniformKind::Matrix3 => gl.uniform_matrix_3fv(at, by_row, floats.as_chunks().0),
            UniformKind::Matrix4 => gl.uniform_matrix_4fv(at, by_row, floats.as_chunks().0),
            UniformKind::Matrix2x3 => gl.uniform_matrix_2x3fv(at, by_row, floats.as_chunks().0),
            UniformKind::Matrix2x4 => gl.uniform_matrix_2x4fv(at, by_row, floats.as_chunks().0),
            UniformKind::Matrix3x2 => gl.uniform_matrix_3x2fv(at, by_row, floats.as_chunks().0),
            UniformKind::Matrix3x4 => gl.uniform_matrix_3x4fv(at, by_row, floats.as_chunks().0),
            UniformKind::Matrix4x2 => gl.uniform_matrix_4x2fv(at, by_row, floats.as_chunks().0),
            UniformKind::Matrix4x3 => gl.uniform_matrix_4x3fv(at, by_row, floats.as_chunks().0),
        }
    }
}

/// Whether a texture of the format has an alpha, of those that `copyTexImage2D` takes: ANGLE
/// has no other that has one be a copy of what a canvas is drawn on.
fn has_alpha(internal_format: u32) -> bool {
    matches!(
        internal_format,
        gl::GL_ALPHA | gl::GL_LUMINANCE_ALPHA | gl::GL_RGBA | gl::GL_RGBA8
    )
}

/// Whether what is bound to `target` has layers: OpenGL's functions of those are others.
pub(super) fn is_deep(target: u32) -> bool {
    matches!(target, gl::GL_TEXTURE_3D | gl::GL_TEXTURE_2D_ARRAY)
}

/// Has `run` have `blocks` after those that came `before`.
fn with_blocks(before: Vec<u8>, blocks: Blocks<'_>, run: impl FnOnce(gl_angle::Blocks<'_>)) {
    match blocks {
        Blocks::InBuffer { offset, size } => run(gl_angle::Blocks::Buffer {
            offset: offset_of(offset),
            size,
        }),
        Blocks::Here(last) if before.is_empty() => run(gl_angle::Blocks::Memory(&last)),
        Blocks::Here(last) => {
            let mut all = before;
            all.extend_from_slice(&last);
            run(gl_angle::Blocks::Memory(&all));
        }
    }
}

/// Has `run` have `pixels`. Those of a buffer are where their own command says, and else
/// they have nothing between them.
fn with_texels(
    gl: &mut Current<'_>,
    pixels: Texels<'_>,
    run: impl FnOnce(&mut Current<'_>, gl_angle::Texels<'_>),
) {
    let (offset, params) = match pixels {
        // A video's picture is copied there next.
        Texels::Zeros | Texels::Video => return run(gl, gl_angle::Texels::Zeros),
        Texels::Here(pixels) => return run(gl, gl_angle::Texels::Memory(&pixels)),
        Texels::InBuffer { offset, params } => (offset, params),
    };
    with_params(gl, &UNPACKING, params, |gl| {
        run(gl, gl_angle::Texels::Buffer(offset_of(offset)));
    });
}

/// OpenGL's names for how the rows are of pixels that it reads from a buffer, and of those
/// that it writes to one, as [`PixelStoreParams`] has them.
const UNPACKING: [u32; 6] = [
    gl::GL_UNPACK_ALIGNMENT,
    gl::GL_UNPACK_ROW_LENGTH,
    gl::GL_UNPACK_SKIP_PIXELS,
    gl::GL_UNPACK_SKIP_ROWS,
    gl::GL_UNPACK_IMAGE_HEIGHT,
    gl::GL_UNPACK_SKIP_IMAGES,
];
const PACKING: [u32; 4] = [
    gl::GL_PACK_ALIGNMENT,
    gl::GL_PACK_ROW_LENGTH,
    gl::GL_PACK_SKIP_PIXELS,
    gl::GL_PACK_SKIP_ROWS,
];

/// Does `run` while the rows are as `params` says, by the `names` that there are for that:
/// they have nothing between them otherwise.
fn with_params(
    gl: &mut Current<'_>,
    names: &[u32],
    params: PixelStoreParams,
    run: impl FnOnce(&mut Current<'_>),
) {
    let PixelStoreParams {
        alignment,
        row_length,
        image_height,
        skip_pixels,
        skip_rows,
        skip_images,
    } = params;
    let set = |gl: &mut Current<'_>, values: [i32; 6]| {
        for (name, value) in names.iter().zip(values) {
            gl.pixel_store_i(*name, value);
        }
    };
    let values = [
        alignment,
        row_length,
        skip_pixels,
        skip_rows,
        image_height,
        skip_images,
    ];
    set(gl, values);
    run(gl);
    set(gl, [1, 0, 0, 0, 0, 0]);
}

/// An error if the page has no framebuffer of its own bound to `target`: a renderer has none
/// change what the canvas is drawn on.
fn is_pages(drawing_buffer: &DrawingBuffer, target: u32) -> Result<(), Over> {
    if drawing_buffer.is_bound(target) {
        return Err(lost("it has no framebuffer to change"));
    }
    Ok(())
}

/// Bytes into a buffer.
fn offset_of(offset: u32) -> usize {
    // Nothing is behind the end of the memory that there can be.
    usize::try_from(offset).unwrap_or(usize::MAX)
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

    /// What the renderer calls what ANGLE calls `name`. Only few are ever asked for.
    fn id(&self, name: u32) -> Option<Id> {
        let mut all = self.0.iter();
        all.find_map(|(id, its)| (*its == name).then_some(*id))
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
            let made = Context::new(display, images, version, SIZE, buffer, u64::MAX);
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
            Command::BindBufferBase {
                target: gl::GL_UNIFORM_BUFFER,
                index: 0,
                buffer: Some(BufferId(2)),
            },
            Command::BindBufferRange {
                target: gl::GL_UNIFORM_BUFFER,
                index: 0,
                buffer: Some(BufferId(2)),
                offset: 0,
                size: 4,
            },
            Command::UniformBlockBinding {
                program: ProgramId(1),
                block: 0,
                binding: 0,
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
            Command::DetachShader {
                program: ProgramId(1),
                shader: VERTEX,
            },
            Command::DetachShader {
                program: PROGRAM,
                shader: ShaderId(2),
            },
            Command::BindAttribLocation {
                program: ProgramId(1),
                index: 0,
                name: "at",
            },
            Command::ValidateProgram {
                program: ProgramId(1),
            },
            Command::BindFramebuffer {
                target: gl::GL_FRAMEBUFFER,
                framebuffer: Some(FramebufferId(1)),
            },
            Command::BindRenderbuffer {
                renderbuffer: Some(RenderbufferId(1)),
            },
            Command::BindTexture {
                target: gl::GL_TEXTURE_2D,
                texture: Some(TextureId(1)),
            },
            Command::DeleteFramebuffer {
                framebuffer: FramebufferId(1),
            },
            Command::DeleteRenderbuffer {
                renderbuffer: RenderbufferId(1),
            },
            Command::DeleteTexture {
                texture: TextureId(1),
            },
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
            let uniform = Numbers::OfUniform {
                program: ProgramId(1),
                location: 0,
            };
            for question in [
                Question::Compiled(ShaderId(1)),
                Question::Linked(ProgramId(1)),
                Question::Integers(uniform),
                Question::Floats(uniform),
                Question::Integers(Numbers::OfUniformBlock {
                    program: ProgramId(1),
                    block: 0,
                    name: gl::GL_UNIFORM_BLOCK_BINDING,
                }),
            ] {
                assert_eq!(context.answer(display, question).as_ref(), Err(&gone));
            }
            // All before what is no command is done.
            let mut bad = batch(&[Command::Clear { mask: 1 }]);
            bad.push(0x7F);
            assert_eq!(context.run(display, &bad), Err(Over::Refused));
            let error = context.answer(display, Question::Error);
            assert_eq!(error, Ok(Answer::Error(gl::GL_INVALID_VALUE)));
        });
    }

    fn integers(display: &mut Display, context: &mut Context, which: Numbers) -> Vec<i32> {
        match context.answer(display, Question::Integers(which)) {
            Ok(Answer::Integers(integers)) => integers.to_vec(),
            other => panic!("{which:?}: {other:?}"),
        }
    }

    fn floats(display: &mut Display, context: &mut Context, which: Numbers) -> Vec<f32> {
        match context.answer(display, Question::Floats(which)) {
            Ok(Answer::Floats(floats)) => floats.to_vec(),
            other => panic!("{which:?}: {other:?}"),
        }
    }

    /// [`PROGRAM`] of two shaders, with `before` it is linked, and what is told of it.
    fn link(
        display: &mut Display,
        context: &mut Context,
        [vertex, fragment]: [&str; 2],
        before: &[Command<'_>],
    ) -> Linked {
        let program = PROGRAM;
        let made = [
            shader(VERTEX, gl::GL_VERTEX_SHADER, vertex),
            shader(FRAGMENT, gl::GL_FRAGMENT_SHADER, fragment),
            batch(&[
                Command::CreateProgram { program },
                Command::AttachShader {
                    program,
                    shader: VERTEX,
                },
                Command::AttachShader {
                    program,
                    shader: FRAGMENT,
                },
            ]),
            batch(before),
            batch(&[
                Command::LinkProgram { program },
                Command::UseProgram {
                    program: Some(program),
                },
            ]),
        ];
        context.run(display, &made.concat()).unwrap();
        match context.answer(display, Question::Linked(program)) {
            Ok(Answer::Linked(linked)) if linked.is_ok => linked,
            other => panic!("{other:?}"),
        }
    }

    fn at(all: &[ActiveInfo], name: &str) -> i32 {
        let is_it = |info: &&ActiveInfo| info.name.as_str() == name;
        all.iter().find(is_it).unwrap().location
    }

    /// By indices, turned and dyed by uniforms and by an attribute that no buffer has.
    #[test]
    fn what_a_program_reads_is_told_and_set() {
        let _gpu = drawing_tests::gpu();
        with_context(WebGlVersion::One, |display, context, _| {
            let vertex = "attribute vec2 at; attribute vec4 dye; uniform mat2 turn;
                varying vec4 v;
                void main() { v = dye; gl_Position = vec4(turn * at, 0.0, 1.0); }";
            let fragment = "precision mediump float; varying vec4 v; uniform vec4 part[2];
                uniform int which;
                void main() { gl_FragColor = v * (which == 1 ? part[1] : part[0]); }";
            let bind = |index, name| Command::BindAttribLocation {
                program: PROGRAM,
                index,
                name,
            };
            let before = [bind(3, "at"), bind(1, "dye")];
            let linked = link(display, context, [vertex, fragment], &before);
            assert_eq!(linked.attributes.len(), 2);
            let attributes = ["at", "dye"].map(|name| at(&linked.attributes, name));
            assert_eq!(attributes, [3, 1]);
            let mut uniforms: Vec<_> = linked
                .uniforms
                .iter()
                .map(|info| (info.name.as_str(), info.kind, info.size))
                .collect();
            uniforms.sort_unstable();
            let wanted = [
                ("part[0]", 0x8B52, 2),
                ("turn", 0x8B5A, 1),
                ("which", 0x1404, 1),
            ];
            assert_eq!(uniforms, wanted);
            let [part, turn, which] =
                ["part[0]", "turn", "which"].map(|name| at(&linked.uniforms, name));

            let of_floats = |all: &[f32]| -> Vec<u8> {
                all.iter().flat_map(|number| number.to_ne_bytes()).collect()
            };
            let corners = of_floats(&[-1., -1., 1., -1., -1., 1.]);
            let indices: Vec<u8> = [9u16, 0, 1, 2].map(u16::to_ne_bytes).concat();
            // A quarter turn to the left.
            let turned = of_floats(&[0., 1., -1., 0.]);
            let parts = of_floats(&[1., 1., 1., 1., 0., 1., 1., 1.]);
            let (array, elements) = (gl::GL_ARRAY_BUFFER, gl::GL_ELEMENT_ARRAY_BUFFER);
            let buffer = |target, buffer, data| {
                [
                    Command::CreateBuffer { buffer },
                    Command::BindBuffer {
                        target,
                        buffer: Some(buffer),
                    },
                    Command::BufferDataFrom {
                        target,
                        data: Data(data),
                        usage: gl::GL_STATIC_DRAW,
                    },
                ]
            };
            let uniform = |location, kind, values| Command::Uniform {
                location,
                kind,
                is_transposed: false,
                values: Data(values),
            };
            let one = 1i32.to_ne_bytes();
            let draw = Command::DrawElements {
                mode: gl::GL_TRIANGLES,
                count: 3,
                kind: gl::GL_UNSIGNED_SHORT,
                offset: 2,
            };
            let drawn = [
                batch(&buffer(array, CORNERS, &corners)),
                batch(&buffer(elements, BufferId(8), &indices)),
                batch(&[
                    Command::VertexAttribPointer {
                        index: 3,
                        size: 2,
                        kind: gl::GL_FLOAT,
                        normalized: false,
                        stride: 0,
                        offset: 0,
                    },
                    Command::Plain(Plain::EnableVertexAttribArray { index: 3 }),
                    Command::Plain(Plain::VertexAttrib4f {
                        index: 1,
                        x: 1.,
                        y: 1.,
                        z: 0.,
                        w: 1.,
                    }),
                    uniform(turn, UniformKind::Matrix2, &turned),
                    uniform(part, UniformKind::Float4, &parts),
                    uniform(which, UniformKind::Int1, &one),
                    draw,
                    Command::ValidateProgram { program: PROGRAM },
                ]),
            ];
            context.run(display, &drawn.concat()).unwrap();
            // Its right angle is at the lower right, and it is green.
            for (at, pixel) in pixels(display, context).into_iter().enumerate() {
                let (x, y) = (31 - at % 32, at / 32);
                let is_in = 2 * x + 1 + 2 * (2 * y + 1) < 64;
                let wanted = if is_in { [0, 255, 0, 255] } else { [0; 4] };
                assert_eq!(pixel, wanted, "{x}, {y}");
            }

            let of = |location| Numbers::OfUniform {
                program: PROGRAM,
                location,
            };
            assert_eq!(integers(display, context, of(which)), [1]);
            assert_eq!(floats(display, context, of(part)), [1., 1., 1., 1.]);
            assert_eq!(floats(display, context, of(part + 1)), [0., 1., 1., 1.]);
            assert_eq!(floats(display, context, of(turn)), [0., 1., -1., 0.]);
            let size = |target| Numbers::OfBuffer {
                target,
                name: gl::GL_BUFFER_SIZE,
            };
            assert_eq!(integers(display, context, size(array)), [24]);
            assert_eq!(integers(display, context, size(elements)), [8]);
            let dye = Numbers::OfAttribute {
                index: 1,
                name: gl::GL_CURRENT_VERTEX_ATTRIB,
            };
            assert_eq!(floats(display, context, dye), [1., 1., 0., 1.]);
            let is_on = |index| Numbers::OfAttribute {
                index,
                name: gl::GL_VERTEX_ATTRIB_ARRAY_ENABLED,
            };
            assert_eq!(integers(display, context, is_on(3)), [1]);
            assert_eq!(integers(display, context, is_on(1)), [0]);
            let precision = Numbers::OfPrecision {
                shader: gl::GL_VERTEX_SHADER,
                precision: gl::GL_HIGH_FLOAT,
            };
            assert_eq!(integers(display, context, precision), [127, 127, 23]);
            assert_eq!(floats(display, context, precision), [0.; 0], "it is whole");
            let Ok(Answer::Linked(valid)) = context.answer(display, Question::Linked(PROGRAM))
            else {
                panic!("it is linked")
            };
            assert!(valid.is_valid && valid.uniforms == linked.uniforms);
            assert!(!linked.is_valid, "it wasn't validated yet");
            let error = context.answer(display, Question::Error);
            assert_eq!(error, Ok(Answer::Error(gl::GL_NO_ERROR)));

            // Where it reads them from, and one that isn't.
            let moved = batch(&[Command::VertexAttribPointer {
                index: 3,
                size: 1,
                kind: gl::GL_FLOAT,
                normalized: false,
                stride: 0,
                offset: 4,
            }]);
            context.run(display, &moved).unwrap();
            let offset = |name| Numbers::OffsetOfAttribute { index: 3, name };
            let pointer = offset(gl::GL_VERTEX_ATTRIB_ARRAY_POINTER);
            assert_eq!(integers(display, context, pointer), [4]);
            assert_eq!(integers(display, context, offset(1)), [0; 0]);
            let error = context.answer(display, Question::Error);
            assert_eq!(error, Ok(Answer::Error(gl::GL_INVALID_ENUM)));

            // Without one of its shaders it can't be linked again.
            let detached = batch(&[
                Command::DetachShader {
                    program: PROGRAM,
                    shader: FRAGMENT,
                },
                Command::LinkProgram { program: PROGRAM },
            ]);
            context.run(display, &detached).unwrap();
            let Ok(Answer::Linked(half)) = context.answer(display, Question::Linked(PROGRAM))
            else {
                panic!("it is asked")
            };
            assert!(!half.is_ok && half.uniforms.is_empty());
        });
    }

    #[test]
    fn a_uniform_of_each_kind() {
        let _gpu = drawing_tests::gpu();
        with_context(WebGlVersion::One, |display, context, _| {
            let types = [
                "float", "vec2", "vec3", "vec4", "int", "ivec2", "ivec3", "ivec4", "mat2", "mat3",
                "mat4",
            ];
            let kinds = [
                UniformKind::Float1,
                UniformKind::Float2,
                UniformKind::Float3,
                UniformKind::Float4,
                UniformKind::Int1,
                UniformKind::Int2,
                UniformKind::Int3,
                UniformKind::Int4,
                UniformKind::Matrix2,
                UniformKind::Matrix3,
                UniformKind::Matrix4,
            ];
            let mut source = String::new();
            for (at, kind) in types.iter().enumerate() {
                source.push_str(&format!("uniform {kind} u{at};\n"));
            }
            source.push_str(
                "void main() {
                    gl_Position = vec4(u0) + u1.xyxy + u2.xyzz + u3
                        + vec4(u4) + vec4(u5.xyxy) + vec4(u6.xyzz) + vec4(u7)
                        + u8[0].xyxy + u8[1].xyxy + u9[0].xyzz + u9[1].xyzz + u9[2].xyzz
                        + u10[0] + u10[1] + u10[2] + u10[3];
                }",
            );
            let linked = link(display, context, [&source, "void main() {}"], &[]);
            for (index, kind) in kinds.into_iter().enumerate() {
                let location = at(&linked.uniforms, &format!("u{index}"));
                let count = u8::try_from(kind.numbers()).unwrap();
                let which = Numbers::OfUniform {
                    program: PROGRAM,
                    location,
                };
                let ints: Vec<i32> = (1..=count).map(|number| -i32::from(number)).collect();
                let halves: Vec<f32> = (1..=count).map(|number| f32::from(number) / 2.).collect();
                let is_whole = (4..8).contains(&index);
                let values: Vec<u8> = if is_whole {
                    ints.iter()
                        .flat_map(|number| number.to_ne_bytes())
                        .collect()
                } else {
                    halves
                        .iter()
                        .flat_map(|number| number.to_ne_bytes())
                        .collect()
                };
                let set = batch(&[Command::Uniform {
                    location,
                    kind,
                    is_transposed: false,
                    values: Data(&values),
                }]);
                context.run(display, &set).unwrap();
                if is_whole {
                    assert_eq!(integers(display, context, which), ints, "{kind:?}");
                } else {
                    assert_eq!(floats(display, context, which), halves, "{kind:?}");
                }
            }
            let error = context.answer(display, Question::Error);
            assert_eq!(error, Ok(Answer::Error(gl::GL_NO_ERROR)));
        });
    }

    /// Those that WebGL 2 has besides, and its matrices row by row.
    #[test]
    fn a_uniform_of_each_kind_that_webgl_2_has() {
        let _gpu = drawing_tests::gpu();
        with_context(WebGlVersion::Two, |display, context, _| {
            let unsigned = [
                (UniformKind::Uint1, "uint"),
                (UniformKind::Uint2, "uvec2"),
                (UniformKind::Uint3, "uvec3"),
                (UniformKind::Uint4, "uvec4"),
            ];
            let matrices = [
                (UniformKind::Matrix2, 2, 2),
                (UniformKind::Matrix3, 3, 3),
                (UniformKind::Matrix4, 4, 4),
                (UniformKind::Matrix2x3, 2, 3),
                (UniformKind::Matrix2x4, 2, 4),
                (UniformKind::Matrix3x2, 3, 2),
                (UniformKind::Matrix3x4, 3, 4),
                (UniformKind::Matrix4x2, 4, 2),
                (UniformKind::Matrix4x3, 4, 3),
            ];
            let (mut uniforms, mut sum) = (String::new(), String::from("0."));
            for (index, (_, name)) in unsigned.iter().enumerate() {
                uniforms.push_str(&format!("uniform {name} u{index};\n"));
                let first = if index == 0 { "" } else { ".x" };
                sum.push_str(&format!(" + float(u{index}{first})"));
            }
            for (_, columns, rows) in &matrices {
                uniforms.push_str(&format!("uniform mat{columns}x{rows} m{columns}{rows};\n"));
                sum.push_str(&format!(" + m{columns}{rows}[0].x"));
            }
            let vertex =
                format!("#version 300 es\n{uniforms}void main() {{ gl_Position = vec4({sum}); }}");
            let fragment = "#version 300 es\nvoid main() {}";
            let linked = link(display, context, [&vertex, fragment], &[]);
            let (program, all) = (PROGRAM, &linked.uniforms);
            for (index, (kind, _)) in unsigned.into_iter().enumerate() {
                let location = at(all, &format!("u{index}"));
                let count = u32::try_from(kind.numbers()).unwrap();
                let wanted: Vec<u32> = (0..count).map(|at| u32::MAX - at).collect();
                let values = wanted
                    .iter()
                    .map(|one| one.to_ne_bytes())
                    .collect::<Vec<_>>();
                let set = batch(&[Command::Uniform {
                    location,
                    kind,
                    is_transposed: false,
                    values: Data(values.as_flattened()),
                }]);
                context.run(display, &set).unwrap();
                let which = Numbers::OfUnsignedUniform { program, location };
                let set = integers(display, context, which);
                let set: Vec<u32> = set.into_iter().map(i32::cast_unsigned).collect();
                assert_eq!(set, wanted, "{kind:?}");
                assert_eq!(floats(display, context, which), [0.; 0], "it is whole");
            }
            for (kind, columns, rows) in matrices {
                let location = at(all, &format!("m{columns}{rows}"));
                assert_eq!(kind.numbers(), columns * rows);
                let counted = (0..kind.numbers()).map(|at| at as f32);
                let values = counted.clone().map(f32::to_ne_bytes).collect::<Vec<_>>();
                for is_transposed in [false, true] {
                    let set = batch(&[Command::Uniform {
                        location,
                        kind,
                        is_transposed,
                        values: Data(values.as_flattened()),
                    }]);
                    context.run(display, &set).unwrap();
                    let wanted: Vec<f32> = if is_transposed {
                        let of = |column| (0..rows).map(move |row| (row * columns + column) as f32);
                        (0..columns).flat_map(of).collect()
                    } else {
                        counted.clone().collect()
                    };
                    let set = floats(display, context, Numbers::OfUniform { program, location });
                    assert_eq!(set, wanted, "{kind:?} {is_transposed}");
                }
            }
            let error = context.answer(display, Question::Error);
            assert_eq!(error, Ok(Answer::Error(gl::GL_NO_ERROR)));
        });
    }

    /// From a buffer and without one, by indices of a range, to an output with a name.
    #[test]
    fn a_program_of_webgl_2_reads_whole_numbers() {
        let _gpu = drawing_tests::gpu();
        with_context(WebGlVersion::Two, |display, context, _| {
            let vertex = "#version 300 es
                layout(location = 0) in ivec2 at;
                layout(location = 1) in ivec4 whole;
                layout(location = 2) in uvec4 natural;
                flat out float is_right;
                void main() {
                    bool is_one = whole == ivec4(-1, 2, -3, 4);
                    is_right = float(is_one && natural == uvec4(4294967295u, 2, 3, 4));
                    gl_Position = vec4(at, 0, 1);
                }";
            let fragment = "#version 300 es
                precision mediump float;
                flat in float is_right;
                layout(location = 0) out vec4 dye;
                void main() { dye = vec4(0, 0, is_right, 1); }";
            link(display, context, [vertex, fragment], &[]);
            let corners = [0, 0, -1, -1, 3, -1, -1, 3].map(i32::to_ne_bytes);
            let (array, elements) = (gl::GL_ARRAY_BUFFER, gl::GL_ELEMENT_ARRAY_BUFFER);
            let mut begin = Vec::new();
            for (target, buffer, data) in [
                (array, CORNERS, corners.as_flattened()),
                (elements, BufferId(8), &[9, 0, 1, 2]),
            ] {
                begin.extend([
                    Command::CreateBuffer { buffer },
                    Command::BindBuffer {
                        target,
                        buffer: Some(buffer),
                    },
                    Command::BufferDataFrom {
                        target,
                        data: Data(data),
                        usage: gl::GL_STATIC_DRAW,
                    },
                ]);
            }
            begin.extend([
                Command::VertexAttribIPointer {
                    index: 0,
                    size: 2,
                    // `GL_INT`.
                    kind: 0x1404,
                    stride: 8,
                    offset: 8,
                },
                Command::Plain(Plain::EnableVertexAttribArray { index: 0 }),
                Command::Plain(Plain::VertexAttribI4i {
                    index: 1,
                    x: -1,
                    y: 2,
                    z: -3,
                    w: 4,
                }),
                Command::Plain(Plain::VertexAttribI4ui {
                    index: 2,
                    x: u32::MAX,
                    y: 2,
                    z: 3,
                    w: 4,
                }),
            ]);
            context.run(display, &batch(&begin)).unwrap();
            let draw = |start, end, offset| {
                batch(&[Command::DrawRangeElements {
                    mode: gl::GL_TRIANGLES,
                    start,
                    end,
                    count: 3,
                    kind: gl::GL_UNSIGNED_BYTE,
                    offset,
                }])
            };
            let wrong = gl::GL_INVALID_VALUE;
            for (drawn, wanted, error) in [
                (draw(2, 0, 1), [0; 4], wrong),
                (draw(0, 2, 1), BLUE, gl::GL_NO_ERROR),
            ] {
                context.run(display, &drawn).unwrap();
                let heard = context.answer(display, Question::Error);
                assert_eq!(heard, Ok(Answer::Error(error)));
                assert!(
                    pixels(display, context)
                        .iter()
                        .all(|pixel| *pixel == wanted)
                );
            }
            let name = gl::GL_CURRENT_VERTEX_ATTRIB;
            let current = |index| Numbers::OfAttribute { index, name };
            assert_eq!(integers(display, context, current(1)), [-1, 2, -3, 4]);
            assert_eq!(integers(display, context, current(2)), [-1, 2, 3, 4]);

            let mut location = |program, name: &str| {
                let name = BoundedString::try_new(name.to_owned()).unwrap();
                context.answer(display, Question::FragDataLocation { program, name })
            };
            let of = |location| {
                Ok(Answer::Integers(
                    BoundedVec::try_new(vec![location]).unwrap(),
                ))
            };
            assert_eq!(location(PROGRAM, "dye"), of(0));
            assert_eq!(location(PROGRAM, "is_right"), of(-1));
            assert_eq!(location(ProgramId(1), "dye"), Err(no_such()));
        });
    }

    #[test]
    fn a_buffers_bytes_are_copied_and_told() {
        let _gpu = drawing_tests::gpu();
        with_context(WebGlVersion::Two, |display, context, _| {
            let (from, to) = (gl::GL_COPY_READ_BUFFER, gl::GL_COPY_WRITE_BUFFER);
            let mut begin = Vec::new();
            for (target, buffer, data) in [
                (from, CORNERS, &[1, 2, 3, 4, 5]),
                (to, BufferId(8), &[9; 5]),
            ] {
                begin.extend([
                    Command::CreateBuffer { buffer },
                    Command::BindBuffer {
                        target,
                        buffer: Some(buffer),
                    },
                    Command::BufferDataFrom {
                        target,
                        data: Data(data),
                        usage: gl::GL_STATIC_DRAW,
                    },
                ]);
            }
            begin.push(Command::Plain(Plain::CopyBufferSubData {
                read_target: from,
                write_target: to,
                read_offset: 1,
                write_offset: 2,
                size: 3,
            }));
            context.run(display, &batch(&begin)).unwrap();
            let mut read = |target, offset, bytes| {
                let which = BytesOf {
                    target,
                    offset,
                    bytes,
                };
                let told = context.answer(display, Question::BufferBytes(which));
                let error = context.answer(display, Question::Error);
                let told = told.map(|answer| match answer {
                    Answer::BufferBytes(bytes) => bytes.map(|bytes| bytes.to_vec()),
                    other => panic!("{other:?}"),
                });
                (told, error)
            };
            let error = |error| Ok(Answer::Error(error));
            for (offset, bytes) in [(0, vec![9, 9, 2, 3, 4]), (1, vec![9, 2])] {
                let read = read(to, offset, bytes.len() as u32);
                assert_eq!(read, (Ok(Some(bytes)), error(gl::GL_NO_ERROR)));
            }
            let beyond = error(gl::GL_INVALID_VALUE);
            assert_eq!(read(to, 1, 5), (Ok(None), beyond));
            let unbound = error(gl::GL_INVALID_OPERATION);
            assert_eq!(read(gl::GL_ARRAY_BUFFER, 0, 1), (Ok(None), unbound));
            let most = MAX_READ_BYTES as u32;
            assert_eq!(read(to, 0, most).0, Ok(None));
            for too_many in [most + 1, u32::MAX] {
                let (told, _) = read(to, 0, too_many);
                assert!(matches!(told, Err(Over::Lost(_))), "{told:?}");
            }
        });
    }

    /// The vertices with a matrix of one block's, the color of an array's second, each from a
    /// part of the same buffer.
    #[test]
    fn a_program_of_webgl_2_reads_uniforms_from_buffers() {
        let _gpu = drawing_tests::gpu();
        with_context(WebGlVersion::Two, |display, context, limits| {
            let long = "a".repeat(1000);
            let vertex = format!(
                "#version 300 es
                struct Of {{ vec4 {long}; }};
                layout(std140) uniform Turning {{ float by[2]; layout(row_major) mat4 turned; }};
                uniform Of {long};
                void main() {{
                    vec2 at = vec2(gl_VertexID & 1, gl_VertexID >> 1) * 4.0 - 1.0;
                    gl_Position = turned * vec4(at, 0, by[1]) + {long}.{long};
                }}"
            );
            let fragment = "#version 300 es
                precision mediump float;
                layout(std140) uniform Dye { vec4 dye; } dyes[2];
                out vec4 color;
                void main() { color = dyes[0].dye + dyes[1].dye; }";
            let linked = link(display, context, [&vertex, fragment], &[]);
            let block = |name: &str| {
                let mut blocks = linked.blocks.iter();
                let index = blocks.position(|block| block.name.as_str() == name);
                let index = index.unwrap_or_else(|| panic!("{:?}", linked.blocks));
                (index, &linked.blocks[index])
            };
            let uniform = |name: &str| {
                let mut uniforms = linked.uniforms.iter();
                let index = uniforms.position(|uniform| uniform.name.as_str() == name);
                index.unwrap_or_else(|| panic!("{:?}", linked.uniforms))
            };
            assert_eq!((linked.blocks.len(), linked.places.len()), (3, 4));
            assert_eq!(linked.uniforms.len(), 4);
            let (turning, its) = block("Turning");
            assert_eq!((its.size, its.uniforms.len()), (96, 2));
            assert!(its.in_vertex_shader && !its.in_fragment_shader);
            let (dye, its) = block("Dye[0]");
            assert_eq!(its.uniforms[..], [uniform("Dye.dye") as u32]);
            assert!(!its.in_vertex_shader && its.in_fragment_shader);
            let turned = UniformPlace {
                block: turning as i32,
                offset: 32,
                array_stride: 0,
                matrix_stride: 16,
                is_row_major: true,
            };
            assert_eq!(linked.places[uniform("turned")], turned);
            assert_eq!(linked.places[uniform("Dye.dye")].block, dye as i32);
            // One whose name is too long is where it is, with as much of that as there may be.
            let own = uniform(&format!("{long}.{long}")[..MAX_NAME_BYTES]);
            assert_eq!(linked.places[own].block, -1);
            assert!(linked.uniforms[own].location >= 0);

            // Turned upside down; that is told as the shader has it, by rows.
            let (mut numbers, part) = ([0f32; 192], 64);
            numbers[4] = 1.0;
            for (row, sign) in [1.0, -1.0, 1.0, 1.0].into_iter().enumerate() {
                numbers[8 + row * 5] = sign;
            }
            numbers[part..part + 4].copy_from_slice(&[0.0, 0.0, 1.0, 0.0]);
            numbers[2 * part..2 * part + 4].copy_from_slice(&[1.0, 0.0, 0.0, 1.0]);
            let bytes = numbers.map(f32::to_ne_bytes);
            let target = gl::GL_UNIFORM_BUFFER;
            let (program, buffer) = (PROGRAM, Some(CORNERS));
            let bind = |index, offset, size| Command::BindBufferRange {
                target,
                index,
                buffer,
                offset,
                size,
            };
            let to = |name, binding| Command::UniformBlockBinding {
                program,
                block: block(name).0 as u32,
                binding,
            };
            let draw = [
                Command::Clear {
                    mask: gl::GL_COLOR_BUFFER_BIT,
                },
                Command::DrawArrays {
                    mode: gl::GL_TRIANGLES,
                    first: 0,
                    count: 3,
                },
            ];
            let begin = [
                Command::CreateBuffer { buffer: CORNERS },
                Command::BindBuffer { target, buffer },
                Command::BufferDataFrom {
                    target,
                    data: Data(bytes.as_flattened()),
                    usage: gl::GL_STATIC_DRAW,
                },
                to("Dye[0]", 1),
                to("Dye[1]", 2),
                bind(0, 0, 256),
                bind(1, 256, 16),
                bind(2, 512, 16),
            ];
            context.run(display, &batch(&begin)).unwrap();
            context.run(display, &batch(&draw)).unwrap();
            let none = Ok(Answer::Error(gl::GL_NO_ERROR));
            assert_eq!(context.answer(display, Question::Error), none);
            let magenta = [255, 0, 255, 255];
            let all = pixels(display, context);
            assert!(all.iter().all(|pixel| *pixel == magenta), "{all:?}");
            // Where each is bound is told, and changes without linking the program again.
            let of_block = |name| Numbers::OfUniformBlock {
                program,
                block: block(name).0 as u32,
                name: gl::GL_UNIFORM_BLOCK_BINDING,
            };
            assert_eq!(integers(display, context, of_block("Dye[1]")), [2]);
            assert_eq!(integers(display, context, of_block("Turning")), [0]);
            let mut of = |name, index| {
                let which = Numbers::OfIndexed { name, index };
                integers(display, context, which)
            };
            assert_eq!(of(gl::GL_UNIFORM_BUFFER_START, 2), [512]);
            assert_eq!(of(gl::GL_UNIFORM_BUFFER_SIZE, 1), [16]);
            // All of a buffer, from its beginning on: the second color is the first then.
            let base = [
                to("Dye[1]", 1),
                Command::BindBufferBase {
                    target,
                    index: 0,
                    buffer,
                },
            ];
            context.run(display, &batch(&base)).unwrap();
            context.run(display, &batch(&draw)).unwrap();
            assert_eq!(pixels(display, context)[0], [0, 0, 255, 0]);
            let whole = Numbers::OfIndexed {
                name: gl::GL_UNIFORM_BUFFER_START,
                index: 0,
            };
            assert_eq!(integers(display, context, whole), [0]);
            assert!(limits.max_vertex_attribs > 0);
        });
        let blocks = with_context(WebGlVersion::One, |display, context, _| {
            context.run(display, &program()).unwrap();
            match context.answer(display, Question::Linked(PROGRAM)) {
                Ok(Answer::Linked(linked)) => (linked.places.len(), linked.blocks.len()),
                other => panic!("{other:?}"),
            }
        });
        assert_eq!(blocks, (0, 0));
    }

    /// What one of WebGL 2's has at most besides is told of that alone.
    #[test]
    fn a_version_has_limits_of_its_own() {
        let _gpu = drawing_tests::gpu();
        let of = |version| {
            with_angle(move |display| {
                let images = GpuSharedImages::new();
                let _renderer = WgpuRenderer::offscreen(SIZE, Arc::clone(&images)).unwrap();
                let buffer = DrawingBufferAttributes::default();
                let made = Context::new(display, images, version, SIZE, buffer, u64::MAX);
                let (_, created) = made.map_err(|over| format!("{over:?}")).unwrap();
                created.webgl_2
            })
        };
        assert_eq!(of(WebGlVersion::One), None);
        let limits = of(WebGlVersion::Two).unwrap();
        let least = WebGl2Limits::LEAST;
        assert!(limits.max_draw_buffers >= least.max_draw_buffers);
        // Every GPU has 32 bits for them.
        assert!(limits.max_element_index > least.max_element_index);
        assert!(limits.max_uniform_block_size >= least.max_uniform_block_size);
        assert!(limits.max_texture_lod_bias >= least.max_texture_lod_bias);
        assert!(limits.max_elements_indices > 0, "{limits:?}");
    }

    #[test]
    fn there_is_none_without_a_device_of_vizs() {
        let _gpu = drawing_tests::gpu();
        let made = with_angle(|display| {
            let (images, buffer) = (GpuSharedImages::new(), DrawingBufferAttributes::default());
            let version = WebGlVersion::One;
            Context::new(display, images, version, SIZE, buffer, u64::MAX).map(|_| ())
        });
        assert!(matches!(made, Err(Over::Lost(_))), "{made:?}");
    }
}
