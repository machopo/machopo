//! OpenGL ES' functions, for the context that is the thread's.

use std::ffi::{CStr, CString, c_char, c_void};
use std::marker::PhantomData;
use std::ptr::{copy_nonoverlapping, null, null_mut, without_provenance, without_provenance_mut};

use crate::context::{Context, WebGl};
use crate::display::Display;
use crate::ffi;

/// The context that the thread draws with. Its functions are OpenGL ES' own, one
/// for one, by their names and with their numbers ([`gl`](crate::gl)).
///
/// Anything may be asked for in any order: what makes no sense does nothing,
/// and [`get_error`](Self::get_error) tells of it. The numbers of textures,
/// buffers and the like are only this context's, and one that isn't there is
/// such an error, too.
pub struct Current<'a> {
    webgl: WebGl,
    /// Borrowed, so that no other context is made the thread's meanwhile.
    _display: PhantomData<&'a mut Display>,
    _context: PhantomData<&'a mut Context>,
}

/// What OpenGL takes as a number, in its own type: no address is among them.
trait Number {
    type Gl;

    fn gl(self) -> Self::Gl;
}

macro_rules! numbers {
    ($($type:ty)*) => {$(
        impl Number for $type {
            type Gl = $type;

            fn gl(self) -> $type {
                self
            }
        }
    )*};
}

numbers! { u32 i32 i64 f32 }

impl Number for bool {
    type Gl = ffi::GLboolean;

    fn gl(self) -> ffi::GLboolean {
        self.into()
    }
}

/// The functions that take numbers, and give one or nothing.
macro_rules! of_numbers {
    ($($(#[$doc:meta])* $name:ident($($argument:ident: $type:ty),*) $(-> $given:ty)? = $gl:ident;)*) => {$(
        $(#[$doc])*
        pub fn $name(&mut self, $($argument: $type),*) $(-> $given)? {
            // SAFETY: the context is current. All that is given is numbers, which
            // ANGLE checks.
            unsafe { ffi::$gl($($argument.gl()),*) }
        }
    )*};
}

/// Which function does it: OpenGL ES 3 has it as its own, and OpenGL ES 2 only by the name
/// of an extension, which the page turned on. Neither version has the other's.
macro_rules! by_version {
    ($webgl:expr, $two:ident, $three:ident) => {
        match $webgl {
            WebGl::One => ffi::$two,
            WebGl::Two => ffi::$three,
        }
    };
}

/// As `of_numbers`, those that each version has by a name of its own ([`by_version`]).
macro_rules! of_numbers_by_version {
    ($($(#[$doc:meta])* $name:ident($($argument:ident: $type:ty),*) = $two:ident or $three:ident;)*) => {$(
        $(#[$doc])*
        /// In OpenGL ES 2, an extension's.
        pub fn $name(&mut self, $($argument: $type),*) {
            let function = by_version!(self.webgl, $two, $three);
            // SAFETY: as in `of_numbers`.
            unsafe { function($($argument.gl()),*) }
        }
    )*};
}

/// The functions that make one thing, or have one go, of those that OpenGL ES
/// makes several of at a time.
macro_rules! one_at_a_time {
    ($($create:ident = $gen:ident, $delete:ident = $gl:ident;)*) => {$(
        /// Its number, never 0 unless the context is lost.
        pub fn $create(&mut self) -> u32 {
            made_by(ffi::$gen)
        }

        pub fn $delete(&mut self, name: u32) {
            // SAFETY: the context is current. ANGLE reads one number, `name`.
            unsafe { ffi::$gl(1, &raw const name) }
        }
    )*};
}

/// The functions that fill one of what the framebuffer that is bound has with one value: the
/// `index`th that a shader's colors go to where `buffer` is `GL_COLOR`, or its depths or its
/// stencils, which are the first number.
macro_rules! clear_buffers {
    ($($name:ident: $type:ty = $gl:ident;)*) => {$(
        pub fn $name(&mut self, buffer: u32, index: i32, values: &[$type; 4]) {
            // SAFETY: the context is current. ANGLE reads as many numbers as a color has,
            // which there are, or one, during the call.
            unsafe { ffi::$gl(buffer, index, values.as_ptr()) }
        }
    )*};
}

/// `GL_ANGLE_shader_pixel_local_storage`'s functions for what the `plane`th of the framebuffer
/// that is drawn to is filled with, if it begins so.
macro_rules! clear_planes {
    ($($name:ident: $type:ty = $gl:ident;)*) => {$(
        pub fn $name(&mut self, plane: i32, values: &[$type; 4]) {
            // SAFETY: the context is current. ANGLE reads four numbers during the call.
            unsafe { ffi::$gl(plane, values.as_ptr()) }
        }
    )*};
}

/// The functions that give uniforms their values, for the program that is drawn with: as
/// many as `values` has, from the one of an array that `location` says.
macro_rules! uniforms {
    ($($name:ident: $type:ty = $gl:ident;)*) => {$(
        pub fn $name(&mut self, location: i32, values: &[$type]) {
            // SAFETY: the context is current. ANGLE reads at most `count` of `values`, during
            // the call.
            unsafe { ffi::$gl(location, count(values), values.as_ptr().cast()) }
        }
    )*};
}

/// Those of matrices ([`uniforms`]).
macro_rules! matrix_uniforms {
    ($($name:ident: $type:ty = $gl:ident;)*) => {$(
        /// Column by column, or row by row if it is `transposed`.
        pub fn $name(&mut self, location: i32, transposed: bool, values: &[$type]) {
            let (count, values) = (count(values), values.as_ptr().cast());
            // SAFETY: as in `uniforms`.
            unsafe { ffi::$gl(location, count, transposed.into(), values) }
        }
    )*};
}

impl<'a> Current<'a> {
    /// `context` is the thread's current one.
    pub(crate) fn new(_display: &'a mut Display, context: &'a mut Context) -> Self {
        Self {
            webgl: context.webgl,
            _display: PhantomData,
            _context: PhantomData,
        }
    }

    /// Which WebGL the context is for.
    pub fn webgl(&self) -> WebGl {
        self.webgl
    }

    of_numbers! {
        active_texture(unit: u32) = glActiveTexture;
        attach_shader(program: u32, shader: u32) = glAttachShader;
        /// The query counts from here on till [`end_query`](Self::end_query), as `target` says.
        begin_query(target: u32, query: u32) = glBeginQuery;
        /// What the vertex shader writes goes to the buffers that are bound to
        /// `GL_TRANSFORM_FEEDBACK_BUFFER`, too, from here on till
        /// [`end_transform_feedback`](Self::end_transform_feedback).
        begin_transform_feedback(mode: u32) = glBeginTransformFeedback;
        bind_buffer(target: u32, buffer: u32) = glBindBuffer;
        /// All of the buffer is the one that is bound to `target` as its `index`, and the one
        /// that is bound to it at all.
        bind_buffer_base(target: u32, index: u32, buffer: u32) = glBindBufferBase;
        /// As `bind_buffer_base`, `size` of its bytes from `offset` on.
        bind_buffer_range(target: u32, index: u32, buffer: u32, offset: i64, size: i64) = glBindBufferRange;
        bind_framebuffer(target: u32, framebuffer: u32) = glBindFramebuffer;
        bind_renderbuffer(target: u32, renderbuffer: u32) = glBindRenderbuffer;
        /// The texture unit `unit` is read as `sampler` says, not as its textures do: 0 is none.
        bind_sampler(unit: u32, sampler: u32) = glBindSampler;
        bind_texture(target: u32, texture: u32) = glBindTexture;
        /// 0 is one as well.
        bind_transform_feedback(target: u32, feedback: u32) = glBindTransformFeedback;
        blend_color(red: f32, green: f32, blue: f32, alpha: f32) = glBlendColor;
        blend_equation(mode: u32) = glBlendEquation;
        /// `GL_OES_draw_buffers_indexed`'s, as all with this ending: what the one without it
        /// says is so of the `index`th alone that a shader's colors go to.
        blend_equation_indexed(index: u32, mode: u32) = glBlendEquationiOES;
        blend_equation_separate(rgb: u32, alpha: u32) = glBlendEquationSeparate;
        blend_equation_separate_indexed(index: u32, rgb: u32, alpha: u32) = glBlendEquationSeparateiOES;
        blend_func(source: u32, destination: u32) = glBlendFunc;
        blend_func_indexed(index: u32, source: u32, destination: u32) = glBlendFunciOES;
        blend_func_separate(source_rgb: u32, destination_rgb: u32, source_alpha: u32, destination_alpha: u32) = glBlendFuncSeparate;
        blend_func_separate_indexed(index: u32, source_rgb: u32, destination_rgb: u32, source_alpha: u32, destination_alpha: u32) = glBlendFuncSeparateiOES;
        check_framebuffer_status(target: u32) -> u32 = glCheckFramebufferStatus;
        clear(mask: u32) = glClear;
        /// Fills the depths and the stencils of the framebuffer that is bound at once: `buffer`
        /// is `GL_DEPTH_STENCIL` and `index` 0.
        clear_buffer_fi(buffer: u32, index: i32, depth: f32, stencil: i32) = glClearBufferfi;
        clear_color(red: f32, green: f32, blue: f32, alpha: f32) = glClearColor;
        clear_depth(depth: f32) = glClearDepthf;
        clear_stencil(stencil: i32) = glClearStencil;
        /// `GL_EXT_clip_control`'s.
        clip_control(origin: u32, depth: u32) = glClipControlEXT;
        /// Which of the colors are written where something is drawn or cleared.
        color_mask(red: bool, green: bool, blue: bool, alpha: bool) = glColorMask;
        color_mask_indexed(index: u32, red: bool, green: bool, blue: bool, alpha: bool) = glColorMaskiOES;
        compile_shader(shader: u32) = glCompileShader;
        #[expect(clippy::too_many_arguments, reason = "OpenGL's own")]
        copy_tex_image_2d(target: u32, level: i32, internal_format: u32, x: i32, y: i32, width: i32, height: i32, border: i32) = glCopyTexImage2D;
        #[expect(clippy::too_many_arguments, reason = "OpenGL's own")]
        copy_tex_sub_image_2d(target: u32, level: i32, to_x: i32, to_y: i32, x: i32, y: i32, width: i32, height: i32) = glCopyTexSubImage2D;
        /// As `copy_tex_sub_image_2d`, to the texture's layer `to_z`.
        #[expect(clippy::too_many_arguments, reason = "OpenGL's own")]
        copy_tex_sub_image_3d(target: u32, level: i32, to_x: i32, to_y: i32, to_z: i32, x: i32, y: i32, width: i32, height: i32) = glCopyTexSubImage3D;
        /// Copies between the buffers that are bound to the two, or within the one that is
        /// bound to both, if what is read isn't what is written.
        copy_buffer_sub_data(read_target: u32, write_target: u32, read_offset: i64, write_offset: i64, size: i64) = glCopyBufferSubData;
        create_program() -> u32 = glCreateProgram;
        create_shader(kind: u32) -> u32 = glCreateShader;
        cull_face(mode: u32) = glCullFace;
        delete_program(program: u32) = glDeleteProgram;
        delete_shader(shader: u32) = glDeleteShader;
        depth_func(function: u32) = glDepthFunc;
        depth_mask(is_written: bool) = glDepthMask;
        depth_range(near: f32, far: f32) = glDepthRangef;
        detach_shader(program: u32, shader: u32) = glDetachShader;
        disable(capability: u32) = glDisable;
        disable_indexed(capability: u32, index: u32) = glDisableiOES;
        disable_vertex_attrib_array(index: u32) = glDisableVertexAttribArray;
        draw_arrays(mode: u32, first: i32, count: i32) = glDrawArrays;
        enable(capability: u32) = glEnable;
        enable_indexed(capability: u32, index: u32) = glEnableiOES;
        enable_vertex_attrib_array(index: u32) = glEnableVertexAttribArray;
        /// As [`end_pixel_local_storage`](Self::end_pixel_local_storage), if it began at all:
        /// every plane is kept.
        end_pixel_local_storage_implicit() = glEndPixelLocalStorageImplicitANGLE;
        end_query(target: u32) = glEndQuery;
        end_transform_feedback() = glEndTransformFeedback;
        /// Has the GPU do all that was asked for, and waits until it has.
        finish() = glFinish;
        /// Has the GPU begin with what was asked for.
        flush() = glFlush;
        /// If the framebuffer that is drawn to has pixel local storage that began, it rests
        /// until [`restore`](Self::framebuffer_pixel_local_storage_restore), with the same
        /// framebuffer bound: whoever has to do with the context between isn't in its way.
        framebuffer_pixel_local_storage_interrupt() = glFramebufferPixelLocalStorageInterruptANGLE;
        framebuffer_pixel_local_storage_restore() = glFramebufferPixelLocalStorageRestoreANGLE;
        framebuffer_renderbuffer(target: u32, attachment: u32, renderbuffer_target: u32, renderbuffer: u32) = glFramebufferRenderbuffer;
        framebuffer_texture_2d(target: u32, attachment: u32, texture_target: u32, texture: u32, level: i32) = glFramebufferTexture2D;
        /// As `framebuffer_texture_2d`, one layer of a texture that has some.
        framebuffer_texture_layer(target: u32, attachment: u32, texture: u32, level: i32, layer: i32) = glFramebufferTextureLayer;
        /// The `plane`th of the framebuffer that is drawn to is of `texture`, or nothing if
        /// that is 0.
        framebuffer_texture_pixel_local_storage(plane: i32, texture: u32, level: i32, layer: i32, usage: u32) = glFramebufferTexturePixelLocalStorageANGLE;
        front_face(mode: u32) = glFrontFace;
        generate_mipmap(target: u32) = glGenerateMipmap;
        /// One of the errors since the last time, or `GL_NO_ERROR`.
        get_error() -> u32 = glGetError;
        /// Whether the context is lost: then this isn't `GL_NO_ERROR`. ANGLE knows of none who
        /// it was: the GPU was reset ([`Display::is_lost`]), or what this one had it do went
        /// wrong, and the others go on.
        get_graphics_reset_status() -> u32 = glGetGraphicsResetStatusEXT;
        hint(target: u32, mode: u32) = glHint;
        line_width(width: f32) = glLineWidth;
        link_program(program: u32) = glLinkProgram;
        /// `GL_CHROMIUM_lose_context`'s: the context is lost as if its status had become
        /// `current`. `other` is for those that share with it, of which there are none.
        lose_context(current: u32, other: u32) = glLoseContextCHROMIUM;
        pause_transform_feedback() = glPauseTransformFeedback;
        /// What is drawn after it has what was stored before it.
        pixel_local_storage_barrier() = glPixelLocalStorageBarrierANGLE;
        /// How rows of pixels are where OpenGL ES reads and writes them.
        pixel_store_i(name: u32, value: i32) = glPixelStorei;
        /// `GL_ANGLE_polygon_mode`'s.
        polygon_mode(face: u32, mode: u32) = glPolygonModeANGLE;
        polygon_offset(factor: f32, units: f32) = glPolygonOffset;
        /// `GL_EXT_polygon_offset_clamp`'s.
        polygon_offset_clamp(factor: f32, units: f32, clamp: f32) = glPolygonOffsetClampEXT;
        /// `GL_ANGLE_provoking_vertex`': which of a triangle's vertices has what all of it is
        /// told alike.
        provoking_vertex(mode: u32) = glProvokingVertexANGLE;
        /// Which of the colors of the framebuffer that is read are read.
        read_buffer(buffer: u32) = glReadBuffer;
        renderbuffer_storage(target: u32, internal_format: u32, width: i32, height: i32) = glRenderbufferStorage;
        sample_coverage(value: f32, inverts: bool) = glSampleCoverage;
        sampler_parameter_f(sampler: u32, name: u32, value: f32) = glSamplerParameterf;
        sampler_parameter_i(sampler: u32, name: u32, value: i32) = glSamplerParameteri;
        scissor(x: i32, y: i32, width: i32, height: i32) = glScissor;
        stencil_func(function: u32, reference: i32, mask: u32) = glStencilFunc;
        stencil_func_separate(face: u32, function: u32, reference: i32, mask: u32) = glStencilFuncSeparate;
        stencil_mask(mask: u32) = glStencilMask;
        stencil_mask_separate(face: u32, mask: u32) = glStencilMaskSeparate;
        stencil_op(fail: u32, depth_fail: u32, depth_pass: u32) = glStencilOp;
        stencil_op_separate(face: u32, fail: u32, depth_fail: u32, depth_pass: u32) = glStencilOpSeparate;
        tex_parameter_f(target: u32, name: u32, value: f32) = glTexParameterf;
        tex_parameter_i(target: u32, name: u32, value: i32) = glTexParameteri;
        /// Gives the texture all of its levels, from the first on, each half as large as the
        /// one before: they stay so. Their pixels are 0.
        tex_storage_2d(target: u32, levels: i32, internal_format: u32, width: i32, height: i32) = glTexStorage2D;
        /// As `tex_storage_2d`, in space or in layers.
        tex_storage_3d(target: u32, levels: i32, internal_format: u32, width: i32, height: i32, depth: i32) = glTexStorage3D;
        /// The program reads its block `index` of uniforms from the buffer that is bound to
        /// `GL_UNIFORM_BUFFER` as its `binding`.
        uniform_block_binding(program: u32, index: u32, binding: u32) = glUniformBlockBinding;
        use_program(program: u32) = glUseProgram;
        validate_program(program: u32) = glValidateProgram;
        /// What a vertex shader reads as its input `index` while that isn't read from a
        /// buffer.
        vertex_attrib_4f(index: u32, x: f32, y: f32, z: f32, w: f32) = glVertexAttrib4f;
        /// As `vertex_attrib_4f`, whole numbers: for an input that is some.
        vertex_attrib_i4i(index: u32, x: i32, y: i32, z: i32, w: i32) = glVertexAttribI4i;
        /// As `vertex_attrib_i4i`, those without a sign.
        vertex_attrib_i4ui(index: u32, x: u32, y: u32, z: u32, w: u32) = glVertexAttribI4ui;
        viewport(x: i32, y: i32, width: i32, height: i32) = glViewport;
    }

    of_numbers_by_version! {
        bind_vertex_array(array: u32) = glBindVertexArrayOES or glBindVertexArray;
        /// Copies pixels from the framebuffer that is read to the one that is drawn to, those
        /// between two corners to those between two others: what `mask` says of them, and as
        /// `filter` says if there aren't as many. Of several samples it is the mean
        /// ([`enable_drawing_buffers`](Self::enable_drawing_buffers)).
        #[expect(clippy::too_many_arguments, reason = "OpenGL's own")]
        blit_framebuffer(from_x0: i32, from_y0: i32, from_x1: i32, from_y1: i32, to_x0: i32, to_y0: i32, to_x1: i32, to_y1: i32, mask: u32, filter: u32) = glBlitFramebufferANGLE or glBlitFramebuffer;
        draw_arrays_instanced(mode: u32, first: i32, count: i32, instances: i32) = glDrawArraysInstancedANGLE or glDrawArraysInstanced;
        /// Gives the renderbuffer that is bound room for so many pixels, with one sample each
        /// if `samples` is 0, and else as many or more
        /// ([`enable_drawing_buffers`](Self::enable_drawing_buffers)).
        renderbuffer_storage_multisample(target: u32, samples: i32, internal_format: u32, width: i32, height: i32) = glRenderbufferStorageMultisampleANGLE or glRenderbufferStorageMultisample;
        vertex_attrib_divisor(index: u32, divisor: u32) = glVertexAttribDivisorANGLE or glVertexAttribDivisor;
    }

    clear_buffers! {
        clear_buffer_fv: f32 = glClearBufferfv;
        clear_buffer_iv: i32 = glClearBufferiv;
        clear_buffer_uiv: u32 = glClearBufferuiv;
    }

    clear_planes! {
        framebuffer_pixel_local_clear_value_fv: f32 = glFramebufferPixelLocalClearValuefvANGLE;
        framebuffer_pixel_local_clear_value_iv: i32 = glFramebufferPixelLocalClearValueivANGLE;
        framebuffer_pixel_local_clear_value_uiv: u32 = glFramebufferPixelLocalClearValueuivANGLE;
    }

    one_at_a_time! {
        create_buffer = glGenBuffers, delete_buffer = glDeleteBuffers;
        create_framebuffer = glGenFramebuffers, delete_framebuffer = glDeleteFramebuffers;
        create_query = glGenQueries, delete_query = glDeleteQueries;
        create_renderbuffer = glGenRenderbuffers, delete_renderbuffer = glDeleteRenderbuffers;
        create_sampler = glGenSamplers, delete_sampler = glDeleteSamplers;
        create_texture = glGenTextures, delete_texture = glDeleteTextures;
        create_transform_feedback = glGenTransformFeedbacks, delete_transform_feedback = glDeleteTransformFeedbacks;
    }

    /// Its number, never 0 unless the context is lost. In OpenGL ES 2, an extension's.
    pub fn create_vertex_array(&mut self) -> u32 {
        made_by(by_version!(
            self.webgl,
            glGenVertexArraysOES,
            glGenVertexArrays
        ))
    }

    pub fn delete_vertex_array(&mut self, name: u32) {
        let delete = by_version!(self.webgl, glDeleteVertexArraysOES, glDeleteVertexArrays);
        // SAFETY: as in `one_at_a_time`.
        unsafe { delete(1, &raw const name) }
    }

    uniforms! {
        uniform_1fv: [f32; 1] = glUniform1fv;
        uniform_2fv: [f32; 2] = glUniform2fv;
        uniform_3fv: [f32; 3] = glUniform3fv;
        uniform_4fv: [f32; 4] = glUniform4fv;
        uniform_1iv: [i32; 1] = glUniform1iv;
        uniform_2iv: [i32; 2] = glUniform2iv;
        uniform_3iv: [i32; 3] = glUniform3iv;
        uniform_4iv: [i32; 4] = glUniform4iv;
        uniform_1uiv: [u32; 1] = glUniform1uiv;
        uniform_2uiv: [u32; 2] = glUniform2uiv;
        uniform_3uiv: [u32; 3] = glUniform3uiv;
        uniform_4uiv: [u32; 4] = glUniform4uiv;
    }

    matrix_uniforms! {
        uniform_matrix_2fv: [f32; 4] = glUniformMatrix2fv;
        uniform_matrix_3fv: [f32; 9] = glUniformMatrix3fv;
        uniform_matrix_4fv: [f32; 16] = glUniformMatrix4fv;
        uniform_matrix_2x3fv: [f32; 6] = glUniformMatrix2x3fv;
        uniform_matrix_2x4fv: [f32; 8] = glUniformMatrix2x4fv;
        uniform_matrix_3x2fv: [f32; 6] = glUniformMatrix3x2fv;
        uniform_matrix_3x4fv: [f32; 12] = glUniformMatrix3x4fv;
        uniform_matrix_4x2fv: [f32; 8] = glUniformMatrix4x2fv;
        uniform_matrix_4x3fv: [f32; 12] = glUniformMatrix4x3fv;
    }

    /// Whether `capability` is on ([`enable`](Self::enable)).
    pub fn is_enabled(&mut self, capability: u32) -> bool {
        // SAFETY: the context is current. All that is given is a number.
        unsafe { ffi::glIsEnabled(capability) != 0 }
    }

    /// Turns on what a canvas is drawn on takes and WebGL 1 hasn't: one framebuffer to be
    /// read and another to be drawn to (`GL_READ_FRAMEBUFFER`, `GL_DRAW_FRAMEBUFFER`),
    /// renderbuffers of `GL_RGBA8` and of more than one sample a pixel, and to be told of a
    /// texture's levels. The page isn't to have them; nor `GL_DEPTH_COMPONENT24` and
    /// `GL_DEPTH24_STENCIL8`, which are there unasked.
    pub fn enable_drawing_buffers(&mut self) {
        for name in [
            c"GL_ANGLE_framebuffer_blit",
            c"GL_ANGLE_framebuffer_multisample",
            c"GL_ANGLE_get_tex_level_parameter",
            c"GL_OES_rgb8_rgba8",
        ] {
            self.request_extension(name);
        }
    }

    /// Copies all of `from`, a texture of `width` by `height`, over `to`, another that is
    /// as large. Nothing else of the context's has a part in it, nor is changed
    /// (`GL_CHROMIUM_copy_texture`, which ANGLE has in each context).
    pub fn copy_texture(&mut self, from: u32, to: u32, width: i32, height: i32) {
        self.copy_sub_texture(from, to, 0, [0, 0], [width, height]);
    }

    /// The same of the lowest rows of `from` and their first pixels, `size` of them, which are
    /// at `at` in the `level` of `to` then.
    pub fn copy_sub_texture(
        &mut self,
        from: u32,
        to: u32,
        level: i32,
        at: [i32; 2],
        size: [i32; 2],
    ) {
        let (target, as_it_is) = (ffi::GL_TEXTURE_2D, 0);
        let ([x, y], [width, height]) = (at, size);
        // SAFETY: the context is current. All that is given is numbers, which ANGLE checks.
        unsafe {
            ffi::glCopySubTextureCHROMIUM(
                from, 0, target, to, level, x, y, 0, 0, width, height, as_it_is, as_it_is, as_it_is,
            );
        }
    }

    /// The program is to have its vertex shader's input `name` at `index`, once it is linked
    /// again. No input has a NUL in its name.
    pub fn bind_attrib_location(&mut self, program: u32, index: u32, name: &str) {
        let Ok(name) = CString::new(name) else {
            return;
        };
        // SAFETY: the context is current. ANGLE copies the name, which ends with a NUL,
        // during the call.
        unsafe { ffi::glBindAttribLocation(program, index, name.as_ptr()) }
    }

    /// The program is to have these of its vertex shader's outputs written to buffers, once it
    /// is linked again: one after another in one buffer, or each in one of its own, as `mode`
    /// says.
    pub fn transform_feedback_varyings(&mut self, program: u32, names: &[&CStr], mode: u32) {
        let names: Vec<*const c_char> = names.iter().map(|name| name.as_ptr()).collect();
        // SAFETY: the context is current. ANGLE copies as many names as there are, each of
        // which ends with a NUL, during the call.
        unsafe {
            ffi::glTransformFeedbackVaryings(program, count(&names), names.as_ptr(), mode);
        }
    }

    /// What the vertex shader writes goes on where it was paused, if the program is in use that
    /// it began with.
    pub fn resume_transform_feedback(&mut self) {
        let mut program = [0];
        self.get_integers(ffi::GL_CURRENT_PROGRAM, &mut program);
        if program == [0] {
            // ANGLE looks at what the program has written before it finds that there is none,
            // and nothing is there to look at. This is as wrong, and does nothing: without a
            // program all that began is paused.
            return self.pause_transform_feedback();
        }
        // SAFETY: the context is current, and it has a program for ANGLE to look at.
        unsafe { ffi::glResumeTransformFeedback() }
    }

    /// The number of a new fence, which the GPU gets to once it did all that was asked for
    /// till here: 0 if there is none. `condition` is `GL_SYNC_GPU_COMMANDS_COMPLETE`, and
    /// `flags` 0.
    pub fn fence_sync(&mut self, condition: u32, flags: u32) -> u32 {
        // SAFETY: the context is current, and what is given is numbers.
        let fence = unsafe { ffi::glFenceSync(condition, flags) };
        // It is a number and no address, of 32 bits as the others.
        u32::try_from(fence.addr()).unwrap_or(0)
    }

    pub fn delete_sync(&mut self, fence: u32) {
        // SAFETY: the context is current. ANGLE looks the number up, and reads nothing there.
        unsafe { ffi::glDeleteSync(fence_of(fence)) }
    }

    /// Whether the GPU got to `fence`: it waits for that as long as `timeout` says, in
    /// nanoseconds. One of OpenGL's four answers.
    pub fn client_wait_sync(&mut self, fence: u32, flags: u32, timeout: u64) -> u32 {
        // SAFETY: as in `delete_sync`.
        unsafe { ffi::glClientWaitSync(fence_of(fence), flags, timeout) }
    }

    /// Draws `count` vertices, whose numbers are in the buffer bound to
    /// `GL_ELEMENT_ARRAY_BUFFER`, from its byte `offset` on.
    pub fn draw_elements(&mut self, mode: u32, count: i32, kind: u32, offset: usize) {
        // SAFETY: the context is current. The address is only a distance into the buffer:
        // without one it is an error, in every context. So is a draw that would read
        // beyond the buffer's end.
        unsafe { ffi::glDrawElements(mode, count, kind, without_provenance(offset)) }
    }

    /// As [`draw_elements`](Self::draw_elements), where the page says that each number is
    /// one from `start` to `end`.
    pub fn draw_range_elements(
        &mut self,
        mode: u32,
        [start, end]: [u32; 2],
        count: i32,
        kind: u32,
        offset: usize,
    ) {
        let offset = without_provenance(offset);
        // SAFETY: as in `draw_elements`. That a number is another than the page says is
        // looked for as if it had said nothing.
        unsafe { ffi::glDrawRangeElements(mode, start, end, count, kind, offset) }
    }

    /// As [`draw_elements`](Self::draw_elements), so many times over. In OpenGL ES 2, an
    /// extension's.
    pub fn draw_elements_instanced(
        &mut self,
        mode: u32,
        count: i32,
        kind: u32,
        offset: usize,
        instances: i32,
    ) {
        let offset = without_provenance(offset);
        let draw = by_version!(
            self.webgl,
            glDrawElementsInstancedANGLE,
            glDrawElementsInstanced
        );
        // SAFETY: as in `draw_elements`.
        unsafe { draw(mode, count, kind, offset, instances) }
    }

    /// As many times [`draw_arrays`](Self::draw_arrays) as there are both a first and a
    /// count, or none if one of them is wrong (`GL_ANGLE_multi_draw`).
    pub fn multi_draw_arrays(&mut self, mode: u32, firsts: &[i32], counts: &[i32]) {
        let draws = count(firsts).min(count(counts));
        // SAFETY: the context is current. ANGLE reads `draws` numbers of each, during the
        // call: none has fewer.
        unsafe { ffi::glMultiDrawArraysANGLE(mode, firsts.as_ptr(), counts.as_ptr(), draws) }
    }

    /// As [`multi_draw_arrays`](Self::multi_draw_arrays), each so many times over.
    pub fn multi_draw_arrays_instanced(
        &mut self,
        mode: u32,
        firsts: &[i32],
        counts: &[i32],
        instances: &[i32],
    ) {
        let draws = count(firsts).min(count(counts)).min(count(instances));
        let (firsts, counts, instances) = (firsts.as_ptr(), counts.as_ptr(), instances.as_ptr());
        // SAFETY: as in `multi_draw_arrays`.
        unsafe {
            ffi::glMultiDrawArraysInstancedANGLE(mode, firsts, counts, instances, draws);
        }
    }

    /// As many times [`draw_elements`](Self::draw_elements) as there are both a count and an
    /// offset, or none if one of them is wrong (`GL_ANGLE_multi_draw`).
    pub fn multi_draw_elements(&mut self, mode: u32, counts: &[i32], kind: u32, offsets: &[usize]) {
        let offsets = addresses(offsets);
        let draws = count(counts).min(count(&offsets));
        // SAFETY: as in `multi_draw_arrays`, and each address is as in `draw_elements`.
        unsafe {
            ffi::glMultiDrawElementsANGLE(mode, counts.as_ptr(), kind, offsets.as_ptr(), draws);
        }
    }

    /// As [`multi_draw_elements`](Self::multi_draw_elements), each so many times over.
    pub fn multi_draw_elements_instanced(
        &mut self,
        mode: u32,
        counts: &[i32],
        kind: u32,
        offsets: &[usize],
        instances: &[i32],
    ) {
        let offsets = addresses(offsets);
        let draws = count(counts).min(count(&offsets)).min(count(instances));
        // SAFETY: as in `multi_draw_elements`.
        unsafe {
            ffi::glMultiDrawElementsInstancedANGLE(
                mode,
                counts.as_ptr(),
                kind,
                offsets.as_ptr(),
                instances.as_ptr(),
                draws,
            );
        }
    }

    /// Which of what the framebuffer that is bound has the colors go to, one for each that a
    /// shader gives. In OpenGL ES 2, an extension's.
    pub fn draw_buffers(&mut self, buffers: &[u32]) {
        let set = by_version!(self.webgl, glDrawBuffersEXT, glDrawBuffers);
        // SAFETY: the context is current. ANGLE reads at most as many numbers as there are,
        // during the call.
        unsafe { set(count(buffers), buffers.as_ptr()) }
    }

    /// `GL_ANGLE_shader_pixel_local_storage`'s: from here on till
    /// [`end_pixel_local_storage`](Self::end_pixel_local_storage), the fragment shaders load
    /// and store what the framebuffer that is drawn to has in its planes, which begin as
    /// `loads` says of each.
    pub fn begin_pixel_local_storage(&mut self, loads: &[u32]) {
        // SAFETY: the context is current. ANGLE reads at most as many numbers as there are,
        // during the call.
        unsafe { ffi::glBeginPixelLocalStorageANGLE(count(loads), loads.as_ptr()) }
    }

    /// `stores` says of each plane what becomes of it.
    pub fn end_pixel_local_storage(&mut self, stores: &[u32]) {
        // SAFETY: as in `begin_pixel_local_storage`.
        unsafe { ffi::glEndPixelLocalStorageANGLE(count(stores), stores.as_ptr()) }
    }

    /// What the framebuffer that is bound to `target` has at `attachments` needn't be kept, as
    /// nothing will read it before it is drawn over: all of it, or `width` by `height` pixels
    /// from `x` and `y` on.
    pub fn invalidate_framebuffer(
        &mut self,
        target: u32,
        attachments: &[u32],
        area: Option<[i32; 4]>,
    ) {
        let (count, attachments) = (count(attachments), attachments.as_ptr());
        // SAFETY: the context is current. ANGLE reads at most `count` of `attachments`, during
        // the call.
        unsafe {
            match area {
                None => ffi::glInvalidateFramebuffer(target, count, attachments),
                Some([x, y, width, height]) => {
                    ffi::glInvalidateSubFramebuffer(target, count, attachments, x, y, width, height)
                }
            }
        }
    }

    /// Makes `target`'s buffer as long as `data`, and copies it there.
    pub fn buffer_data(&mut self, target: u32, data: &[u8], usage: u32) {
        // A slice is never longer.
        let size = ffi::GLsizeiptr::try_from(data.len()).unwrap_or(0);
        // SAFETY: the context is current. ANGLE copies the `size` bytes of `data`
        // during the call.
        unsafe { ffi::glBufferData(target, size, data.as_ptr().cast(), usage) }
    }

    /// Makes `target`'s buffer `size` bytes long, all of them 0.
    pub fn buffer_data_of_zeros(&mut self, target: u32, size: i64, usage: u32) {
        // SAFETY: the context is current. ANGLE checks the size, and has nothing to
        // read: it fills the buffer with zeros itself, as every context asks for.
        unsafe { ffi::glBufferData(target, size, null(), usage) }
    }

    /// Copies `data` to `target`'s buffer, from its byte `offset` on.
    pub fn buffer_sub_data(&mut self, target: u32, offset: i64, data: &[u8]) {
        // A slice is never longer.
        let size = ffi::GLsizeiptr::try_from(data.len()).unwrap_or(0);
        // SAFETY: the context is current. ANGLE copies the `size` bytes of `data`
        // during the call, if there is room for them behind `offset`: else it is an
        // error.
        unsafe { ffi::glBufferSubData(target, offset, size, data.as_ptr().cast()) }
    }

    /// Copies the bytes of `target`'s buffer from `offset` on to `bytes`, once the GPU is
    /// done with them. Whether it did: it is an error if they aren't all there, or `bytes` is
    /// none.
    pub fn get_buffer_sub_data(&mut self, target: u32, offset: i64, bytes: &mut [u8]) -> bool {
        // A slice is never longer.
        let size = ffi::GLsizeiptr::try_from(bytes.len()).unwrap_or(0);
        // SAFETY: the context is current. ANGLE checks that the buffer has these bytes, and
        // else gives no address.
        let from = unsafe { ffi::glMapBufferRange(target, offset, size, ffi::GL_MAP_READ_BIT) };
        if from.is_null() {
            return false;
        }
        // SAFETY: ANGLE gave where the `size` bytes are, which are there till the buffer is
        // unmapped, below. It waited till the GPU had written them, and only this thread has
        // the GPU do anything with the buffer. `bytes` has room for as many, and is none of
        // them.
        unsafe { copy_nonoverlapping(from.cast(), bytes.as_mut_ptr(), bytes.len()) };
        // Nothing was written that could be lost now.
        // SAFETY: the context is current. All that is given is a number.
        unsafe { ffi::glUnmapBuffer(target) };
        true
    }

    /// What the vertex shader of the program, which is linked, reads of each vertex: all of
    /// its `GL_ACTIVE_ATTRIBUTES`, and where they are.
    pub fn get_active_attribs(&mut self, program: u32) -> Vec<ActiveInfo> {
        let count = self.get_program_parameter(program, ffi::GL_ACTIVE_ATTRIBUTES);
        let longest = self.get_program_parameter(program, ffi::GL_ACTIVE_ATTRIBUTE_MAX_LENGTH);
        self.active(program, count, longest, ffi::glGetActiveAttrib, |name| {
            // SAFETY: the context is current. ANGLE looks up the name, which ends with a
            // NUL, during the call.
            unsafe { ffi::glGetAttribLocation(program, name.as_ptr()) }
        })
    }

    /// The uniforms of the program, which is linked: all of its `GL_ACTIVE_UNIFORMS`, and
    /// where they are. The others of an array are at the locations after its first's.
    pub fn get_active_uniforms(&mut self, program: u32) -> Vec<ActiveInfo> {
        let count = self.get_program_parameter(program, ffi::GL_ACTIVE_UNIFORMS);
        let longest = self.get_program_parameter(program, ffi::GL_ACTIVE_UNIFORM_MAX_LENGTH);
        self.active(program, count, longest, ffi::glGetActiveUniform, |name| {
            // SAFETY: as in `get_active_attribs`.
            unsafe { ffi::glGetUniformLocation(program, name.as_ptr()) }
        })
    }

    /// What the program, which is linked, writes to buffers
    /// ([`transform_feedback_varyings`](Self::transform_feedback_varyings)): all of its
    /// `GL_TRANSFORM_FEEDBACK_VARYINGS`. They have no location.
    pub fn get_transform_feedback_varyings(&mut self, program: u32) -> Vec<ActiveInfo> {
        let count = self.get_program_parameter(program, ffi::GL_TRANSFORM_FEEDBACK_VARYINGS);
        let longest = ffi::GL_TRANSFORM_FEEDBACK_VARYING_MAX_LENGTH;
        let longest = self.get_program_parameter(program, longest);
        let get = ffi::glGetTransformFeedbackVarying;
        self.active(program, count, longest, get, |_| -1)
    }

    /// Where each of the program's uniforms is, in the order of
    /// [`get_active_uniforms`](Self::get_active_uniforms): OpenGL ES 3's.
    pub fn get_uniform_places(&mut self, program: u32) -> Vec<UniformPlace> {
        let count = self.get_program_parameter(program, ffi::GL_ACTIVE_UNIFORMS);
        let all: Vec<u32> = (0..u32::try_from(count).unwrap_or(0)).collect();
        let get = |name| {
            let mut numbers = vec![0; all.len()];
            let count = self::count(&all);
            // SAFETY: the context is current. ANGLE reads `count` numbers of `all`, and writes
            // one for each of them to `numbers`, which has room for as many.
            unsafe {
                let (all, numbers) = (all.as_ptr(), numbers.as_mut_ptr());
                ffi::glGetActiveUniformsiv(program, count, all, name, numbers);
            }
            numbers
        };
        let blocks = get(ffi::GL_UNIFORM_BLOCK_INDEX);
        let offsets = get(ffi::GL_UNIFORM_OFFSET);
        let of_arrays = get(ffi::GL_UNIFORM_ARRAY_STRIDE);
        let of_matrices = get(ffi::GL_UNIFORM_MATRIX_STRIDE);
        let by_row = get(ffi::GL_UNIFORM_IS_ROW_MAJOR);
        let numbers = blocks.into_iter().zip(offsets);
        let strides = of_arrays.into_iter().zip(of_matrices);
        let all = numbers.zip(strides).zip(by_row);
        all.map(
            |(((block, offset), (array_stride, matrix_stride)), by_row)| UniformPlace {
                block,
                offset,
                array_stride,
                matrix_stride,
                is_row_major: by_row != 0,
            },
        )
        .collect()
    }

    /// The program's blocks of uniforms: all of its `GL_ACTIVE_UNIFORM_BLOCKS`, once it is
    /// linked. OpenGL ES 3's.
    pub fn get_uniform_blocks(&mut self, program: u32) -> Vec<UniformBlock> {
        let count = self.get_program_parameter(program, ffi::GL_ACTIVE_UNIFORM_BLOCKS);
        let longest = ffi::GL_ACTIVE_UNIFORM_BLOCK_MAX_NAME_LENGTH;
        let longest = self.get_program_parameter(program, longest);
        let all = 0..u32::try_from(count).unwrap_or(0);
        all.map(|block| {
            let mut one = [0];
            let mut number = |name| {
                self.get_uniform_block_integers(program, block, name, &mut one);
                one[0]
            };
            let size = number(ffi::GL_UNIFORM_BLOCK_DATA_SIZE);
            let in_vertex_shader = number(ffi::GL_UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER);
            let in_fragment_shader = number(ffi::GL_UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER);
            let count = number(ffi::GL_UNIFORM_BLOCK_ACTIVE_UNIFORMS);
            let mut uniforms = vec![0; usize::try_from(count).unwrap_or(0)];
            let which = ffi::GL_UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES;
            self.get_uniform_block_integers(program, block, which, &mut uniforms);
            UniformBlock {
                name: log(longest, |size, text| {
                    // SAFETY: the context is current, and `text` has room for `size`.
                    unsafe {
                        ffi::glGetActiveUniformBlockName(program, block, size, null_mut(), text);
                    }
                }),
                size,
                in_vertex_shader: in_vertex_shader != 0,
                in_fragment_shader: in_fragment_shader != 0,
                uniforms: uniforms.into_iter().map(i32::cast_unsigned).collect(),
            }
        })
        .collect()
    }

    /// Which of the colors that are drawn the output `name` of the program's fragment shader
    /// is, once it is linked. Less than 0 if it has none of that name, as none has a NUL.
    pub fn get_frag_data_location(&mut self, program: u32, name: &str) -> i32 {
        let Ok(name) = CString::new(name) else {
            return -1;
        };
        // SAFETY: as in `get_active_attribs`.
        unsafe { ffi::glGetFragDataLocation(program, name.as_ptr()) }
    }

    /// The first `count` that `get` has of the program, no name of which is longer than
    /// `longest`, its NUL included.
    fn active(
        &mut self,
        program: u32,
        count: i32,
        longest: i32,
        get: GetActive,
        location: impl Fn(&CStr) -> i32,
    ) -> Vec<ActiveInfo> {
        let mut text = vec![0u8; usize::try_from(longest).unwrap_or(0)];
        let mut all = Vec::new();
        for index in 0..u32::try_from(count).unwrap_or(0) {
            let (mut size, mut kind) = (0, 0);
            // SAFETY: the context is current. `get` is one of the three that `GetActive` says.
            // ANGLE writes one number to each of the two, and at most `longest` bytes to
            // `text`, a NUL included.
            unsafe {
                get(
                    program,
                    index,
                    longest.max(0),
                    null_mut(),
                    &raw mut size,
                    &raw mut kind,
                    text.as_mut_ptr().cast(),
                );
            }
            let Ok(name) = CStr::from_bytes_until_nul(&text) else {
                break;
            };
            all.push(ActiveInfo {
                name: name.to_string_lossy().into_owned(),
                size,
                kind,
                location: location(name),
            });
        }
        all
    }

    /// Writes the context's numbers that `name` says to `values`, which is an error if
    /// there are more of them. How many there are.
    pub fn get_integers(&mut self, name: u32, values: &mut [i32]) -> usize {
        written(values, |room, count, values| {
            // SAFETY: the context is current. ANGLE writes how many there are to `count`,
            // and at most `room`, for which there is room in `values`.
            unsafe { ffi::glGetIntegervRobustANGLE(name, room, count, values) }
        })
    }

    /// As [`get_integers`](Self::get_integers), those that aren't whole.
    pub fn get_floats(&mut self, name: u32, values: &mut [f32]) -> usize {
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`.
            unsafe { ffi::glGetFloatvRobustANGLE(name, room, count, values) }
        })
    }

    /// As [`get_integers`](Self::get_integers), those that may have more than 32 bits.
    pub fn get_long_integers(&mut self, name: u32, values: &mut [i64]) -> usize {
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`.
            unsafe { ffi::glGetInteger64vRobustANGLE(name, room, count, values) }
        })
    }

    /// As [`get_integers`](Self::get_integers), those of the `index`th of what `name` says.
    pub fn get_indexed_integers(&mut self, name: u32, index: u32, values: &mut [i32]) -> usize {
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`.
            unsafe { ffi::glGetIntegeri_vRobustANGLE(name, index, room, count, values) }
        })
    }

    /// As [`get_integers`](Self::get_integers), those of the program's block `index` of
    /// uniforms.
    pub fn get_uniform_block_integers(
        &mut self,
        program: u32,
        index: u32,
        name: u32,
        values: &mut [i32],
    ) -> usize {
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`.
            unsafe {
                ffi::glGetActiveUniformBlockivRobustANGLE(
                    program, index, name, room, count, values,
                );
            }
        })
    }

    /// As [`get_integers`](Self::get_integers), those of the buffer that is bound to
    /// `target`.
    pub fn get_buffer_integers(&mut self, target: u32, name: u32, values: &mut [i32]) -> usize {
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`.
            unsafe { ffi::glGetBufferParameterivRobustANGLE(target, name, room, count, values) }
        })
    }

    /// As [`get_integers`](Self::get_integers), those of the texture that is bound to
    /// `target`.
    pub fn get_tex_integers(&mut self, target: u32, name: u32, values: &mut [i32]) -> usize {
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`.
            unsafe { ffi::glGetTexParameterivRobustANGLE(target, name, room, count, values) }
        })
    }

    /// As [`get_tex_integers`](Self::get_tex_integers), those that aren't whole.
    pub fn get_tex_floats(&mut self, target: u32, name: u32, values: &mut [f32]) -> usize {
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`.
            unsafe { ffi::glGetTexParameterfvRobustANGLE(target, name, room, count, values) }
        })
    }

    /// As [`get_integers`](Self::get_integers), those of `sampler`.
    pub fn get_sampler_integers(&mut self, sampler: u32, name: u32, values: &mut [i32]) -> usize {
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`.
            unsafe { ffi::glGetSamplerParameterivRobustANGLE(sampler, name, room, count, values) }
        })
    }

    /// As [`get_sampler_integers`](Self::get_sampler_integers), those that aren't whole.
    pub fn get_sampler_floats(&mut self, sampler: u32, name: u32, values: &mut [f32]) -> usize {
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`.
            unsafe { ffi::glGetSamplerParameterfvRobustANGLE(sampler, name, room, count, values) }
        })
    }

    /// As [`get_integers`](Self::get_integers), those of a level of the texture that is bound
    /// to `target` ([`enable_drawing_buffers`](Self::enable_drawing_buffers)).
    pub fn get_tex_level_integers(
        &mut self,
        target: u32,
        level: i32,
        name: u32,
        values: &mut [i32],
    ) -> usize {
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`.
            unsafe {
                ffi::glGetTexLevelParameterivRobustANGLE(target, level, name, room, count, values);
            }
        })
    }

    /// As [`get_integers`](Self::get_integers), those of the `plane`th of the framebuffer that
    /// is drawn to ([`begin_pixel_local_storage`](Self::begin_pixel_local_storage)).
    pub fn get_plane_integers(&mut self, plane: i32, name: u32, values: &mut [i32]) -> usize {
        let get = ffi::glGetFramebufferPixelLocalStorageParameterivRobustANGLE;
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`.
            unsafe { get(plane, name, room, count, values) }
        })
    }

    /// As [`get_plane_integers`](Self::get_plane_integers), those without a sign.
    pub fn get_plane_unsigned_integers(
        &mut self,
        plane: i32,
        name: u32,
        values: &mut [u32],
    ) -> usize {
        let get = ffi::glGetFramebufferPixelLocalStorageParameteruivRobustANGLE;
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`.
            unsafe { get(plane, name, room, count, values) }
        })
    }

    /// As [`get_plane_integers`](Self::get_plane_integers), those that aren't whole.
    pub fn get_plane_floats(&mut self, plane: i32, name: u32, values: &mut [f32]) -> usize {
        let get = ffi::glGetFramebufferPixelLocalStorageParameterfvRobustANGLE;
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`.
            unsafe { get(plane, name, room, count, values) }
        })
    }

    /// As [`get_integers`](Self::get_integers), those of the renderbuffer that is bound.
    pub fn get_renderbuffer_integers(
        &mut self,
        target: u32,
        name: u32,
        values: &mut [i32],
    ) -> usize {
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`.
            unsafe {
                ffi::glGetRenderbufferParameterivRobustANGLE(target, name, room, count, values);
            }
        })
    }

    /// As [`get_integers`](Self::get_integers), those of what the framebuffer that is bound
    /// to `target` has at `attachment`.
    pub fn get_framebuffer_attachment_integers(
        &mut self,
        target: u32,
        attachment: u32,
        name: u32,
        values: &mut [i32],
    ) -> usize {
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`.
            unsafe {
                ffi::glGetFramebufferAttachmentParameterivRobustANGLE(
                    target, attachment, name, room, count, values,
                );
            }
        })
    }

    /// As [`get_integers`](Self::get_integers), those of what is of `internal_format` and would
    /// be bound to `target`.
    pub fn get_internal_format_integers(
        &mut self,
        target: u32,
        internal_format: u32,
        name: u32,
        values: &mut [i32],
    ) -> usize {
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`.
            unsafe {
                ffi::glGetInternalformativRobustANGLE(
                    target,
                    internal_format,
                    name,
                    room,
                    count,
                    values,
                );
            }
        })
    }

    /// As [`get_integers`](Self::get_integers), those of a vertex shader's input `index`.
    pub fn get_vertex_attrib_integers(
        &mut self,
        index: u32,
        name: u32,
        values: &mut [i32],
    ) -> usize {
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`.
            unsafe { ffi::glGetVertexAttribivRobustANGLE(index, name, room, count, values) }
        })
    }

    /// What [`vertex_attrib_i4i`](Self::vertex_attrib_i4i) set input `index` to, which `name`
    /// is to say (`GL_CURRENT_VERTEX_ATTRIB`), or the bits of what the others did.
    pub fn get_vertex_attrib_pure_integers(
        &mut self,
        index: u32,
        name: u32,
        values: &mut [i32],
    ) -> usize {
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`.
            unsafe { ffi::glGetVertexAttribIivRobustANGLE(index, name, room, count, values) }
        })
    }

    /// As [`get_vertex_attrib_integers`](Self::get_vertex_attrib_integers), those that
    /// aren't whole.
    pub fn get_vertex_attrib_floats(&mut self, index: u32, name: u32, values: &mut [f32]) -> usize {
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`.
            unsafe { ffi::glGetVertexAttribfvRobustANGLE(index, name, room, count, values) }
        })
    }

    /// Where in its buffer the vertex shader's input `index` is read from, which `name` is
    /// to say (`GL_VERTEX_ATTRIB_ARRAY_POINTER`): see
    /// [`vertex_attrib_pointer`](Self::vertex_attrib_pointer). None if that is wrong.
    pub fn get_vertex_attrib_offset(&mut self, index: u32, name: u32) -> Option<usize> {
        let (mut count, mut pointer) = (0, null_mut());
        // SAFETY: the context is current. ANGLE writes how many there are to `count`, and
        // one address at most, to `pointer`, which is only looked at as a number.
        unsafe {
            ffi::glGetVertexAttribPointervRobustANGLE(
                index,
                name,
                1,
                &raw mut count,
                &raw mut pointer,
            );
        }
        (count == 1).then(|| pointer.addr())
    }

    /// The value of the program's uniform at `location`, written to `values`, which is an
    /// error if there is no room for it. How many numbers it has.
    pub fn get_uniform_integers(
        &mut self,
        program: u32,
        location: i32,
        values: &mut [i32],
    ) -> usize {
        written(values, |room, count, values| {
            // SAFETY: as in `get_integers`, but that it wants the room in bytes.
            unsafe {
                ffi::glGetUniformivRobustANGLE(program, location, bytes(room), count, values);
            }
        })
    }

    /// As [`get_uniform_integers`](Self::get_uniform_integers), what isn't whole.
    pub fn get_uniform_floats(&mut self, program: u32, location: i32, values: &mut [f32]) -> usize {
        written(values, |room, count, values| {
            // SAFETY: as in `get_uniform_integers`.
            unsafe {
                ffi::glGetUniformfvRobustANGLE(program, location, bytes(room), count, values);
            }
        })
    }

    /// As [`get_uniform_integers`](Self::get_uniform_integers), what has no sign.
    pub fn get_uniform_unsigned_integers(
        &mut self,
        program: u32,
        location: i32,
        values: &mut [u32],
    ) -> usize {
        written(values, |room, count, values| {
            // SAFETY: as in `get_uniform_integers`.
            unsafe {
                ffi::glGetUniformuivRobustANGLE(program, location, bytes(room), count, values);
            }
        })
    }

    /// What numbers of `precision` there are in a shader of `kind`: the logarithms of the
    /// least and of the greatest, and how many bits those between have. All 0 if there are
    /// none.
    pub fn get_shader_precision_format(&mut self, kind: u32, precision: u32) -> [i32; 3] {
        let (mut range, mut bits) = ([0; 2], 0);
        // SAFETY: the context is current. ANGLE writes two numbers to `range` and one to
        // `bits`.
        unsafe {
            ffi::glGetShaderPrecisionFormat(kind, precision, range.as_mut_ptr(), &raw mut bits);
        }
        let [least, greatest] = range;
        [least, greatest, bits]
    }

    /// The program's number that `name` says, or 0.
    pub fn get_program_parameter(&mut self, program: u32, name: u32) -> i32 {
        let mut value = 0;
        // SAFETY: the context is current. ANGLE writes one number at most, to
        // `value`: with room for fewer than `name` has, it is an error.
        unsafe {
            ffi::glGetProgramivRobustANGLE(program, name, 1, null_mut(), &raw mut value);
        }
        value
    }

    /// The query's number that `name` says, or 0: whether its result is there, or what it is,
    /// which is waited for.
    pub fn get_query_parameter(&mut self, query: u32, name: u32) -> u32 {
        let mut value = 0;
        // SAFETY: as in `get_program_parameter`.
        unsafe {
            ffi::glGetQueryObjectuivRobustANGLE(query, name, 1, null_mut(), &raw mut value);
        }
        value
    }

    /// What linking the program said.
    pub fn get_program_info_log(&mut self, program: u32) -> String {
        let length = self.get_program_parameter(program, ffi::GL_INFO_LOG_LENGTH);
        log(length, |size, text| {
            // SAFETY: the context is current, and `text` has room for `size`.
            unsafe { ffi::glGetProgramInfoLog(program, size, null_mut(), text) }
        })
    }

    /// The shader's number that `name` says, or 0.
    pub fn get_shader_parameter(&mut self, shader: u32, name: u32) -> i32 {
        let mut value = 0;
        // SAFETY: as in `get_program_parameter`.
        unsafe {
            ffi::glGetShaderivRobustANGLE(shader, name, 1, null_mut(), &raw mut value);
        }
        value
    }

    /// What compiling the shader said.
    pub fn get_shader_info_log(&mut self, shader: u32) -> String {
        let length = self.get_shader_parameter(shader, ffi::GL_INFO_LOG_LENGTH);
        log(length, |size, text| {
            // SAFETY: the context is current, and `text` has room for `size`.
            unsafe { ffi::glGetShaderInfoLog(shader, size, null_mut(), text) }
        })
    }

    /// What the shader was made to, once it is compiled, in the language that the driver
    /// takes: as numbers in text if that has none of its own
    /// (`GL_ANGLE_translated_shader_source`).
    pub fn get_translated_shader_source(&mut self, shader: u32) -> String {
        let name = ffi::GL_TRANSLATED_SHADER_SOURCE_LENGTH_ANGLE;
        let length = self.get_shader_parameter(shader, name);
        log(length, |size, text| {
            // SAFETY: the context is current, and `text` has room for `size`.
            unsafe { ffi::glGetTranslatedShaderSourceANGLE(shader, size, null_mut(), text) }
        })
    }

    /// Copies what was drawn to `pixels`, the lowest row first, and gives how many columns
    /// and rows of it there were: what is outside the framebuffer isn't written. It is an
    /// error if they don't fit, and then there are none. No buffer is to be bound to
    /// `GL_PIXEL_PACK_BUFFER`.
    #[expect(clippy::too_many_arguments, reason = "OpenGL's own")]
    pub fn read_pixels(
        &mut self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        format: u32,
        kind: u32,
        pixels: &mut [u8],
    ) -> [i32; 2] {
        // More room than that is no use to it.
        let size = i32::try_from(pixels.len()).unwrap_or(i32::MAX);
        let (mut columns, mut rows) = (0, 0);
        // SAFETY: the context is current. ANGLE writes at most `size` bytes, to
        // `pixels`; with such a buffer it takes the address for a distance into
        // it, and writes nothing beyond its end. It writes one number to each of the two.
        unsafe {
            ffi::glReadPixelsRobustANGLE(
                x,
                y,
                width,
                height,
                format,
                kind,
                size,
                null_mut(),
                &raw mut columns,
                &raw mut rows,
                pixels.as_mut_ptr().cast(),
            );
        }
        [columns, rows]
    }

    /// As [`read_pixels`](Self::read_pixels), to the buffer that is bound to
    /// `GL_PIXEL_PACK_BUFFER`, from its byte `offset` on: nothing is done if none is. It
    /// doesn't wait for the GPU.
    #[expect(clippy::too_many_arguments, reason = "OpenGL's own")]
    pub fn read_pixels_to_buffer(
        &mut self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        format: u32,
        kind: u32,
        offset: usize,
    ) {
        if !self.has_buffer(ffi::GL_PIXEL_PACK_BUFFER_BINDING) {
            return;
        }
        let to = without_provenance_mut(offset);
        // SAFETY: the context is current. There is a buffer bound, so ANGLE takes the address
        // for a distance into it, and writes nothing beyond its end.
        unsafe { ffi::glReadPixels(x, y, width, height, format, kind, to) }
    }

    /// The GPU and its driver, as ANGLE calls them.
    pub fn renderer(&mut self) -> String {
        self.string(ffi::GL_RENDERER)
    }

    /// Who made the GPU, as ANGLE has it.
    pub fn vendor(&mut self) -> String {
        self.string(ffi::GL_VENDOR)
    }

    /// The names of what the context has beyond OpenGL ES, and of what it would have if it
    /// were asked for ([`request_extension`](Self::request_extension)): with a space after
    /// each.
    pub fn extensions(&mut self) -> [String; 2] {
        [ffi::GL_EXTENSIONS, ffi::GL_REQUESTABLE_EXTENSIONS_ANGLE].map(|name| self.string(name))
    }

    fn string(&mut self, name: u32) -> String {
        // SAFETY: the context is current. It gives null, or a string that ends
        // with a NUL and stays as long as the context.
        let text = unsafe {
            let text = ffi::glGetString(name).cast::<c_char>();
            (!text.is_null()).then(|| CStr::from_ptr(text))
        };
        text.unwrap_or_default().to_string_lossy().into_owned()
    }

    /// Has the context have what is called `name` from now on, which is an error if it can't
    /// ([`extensions`](Self::extensions)).
    pub fn request_extension(&mut self, name: &CStr) {
        // SAFETY: the context is current. ANGLE looks up the name, which ends with a
        // NUL, during the call.
        unsafe { ffi::glRequestExtensionANGLE(name.as_ptr()) }
    }

    /// Gives the shader its source, of which what is beyond 2 GiB isn't taken.
    pub fn shader_source(&mut self, shader: u32, source: &str) {
        let length = i32::try_from(source.len()).unwrap_or(i32::MAX);
        let text = source.as_ptr().cast::<c_char>();
        // SAFETY: the context is current. ANGLE copies the `length` bytes of
        // the one string during the call. Were the length negative, it would look
        // for a NUL.
        unsafe { ffi::glShaderSource(shader, 1, &raw const text, &raw const length) }
    }

    /// Makes the texture's `level` that large, and fills it with `pixels`, which is an error if
    /// they are too few.
    #[expect(clippy::too_many_arguments, reason = "OpenGL's own")]
    pub fn tex_image_2d<'b>(
        &mut self,
        target: u32,
        level: i32,
        internal_format: i32,
        width: i32,
        height: i32,
        border: i32,
        format: u32,
        kind: u32,
        pixels: impl Into<Texels<'b>>,
    ) {
        let (size, from) = pixels.into().at();
        // SAFETY: the context is current. ANGLE reads at most `size` bytes from there, during
        // the call. With a buffer bound to `GL_PIXEL_UNPACK_BUFFER` it takes the address for a
        // distance into it, and reads there what is before its end; without one, nothing is
        // read where the size is 0.
        unsafe {
            ffi::glTexImage2DRobustANGLE(
                target,
                level,
                internal_format,
                width,
                height,
                border,
                format,
                kind,
                size,
                from,
            );
        }
    }

    /// As [`tex_image_2d`](Self::tex_image_2d), a texture in space or in layers.
    #[expect(clippy::too_many_arguments, reason = "OpenGL's own")]
    pub fn tex_image_3d<'b>(
        &mut self,
        target: u32,
        level: i32,
        internal_format: i32,
        [width, height, depth]: [i32; 3],
        border: i32,
        format: u32,
        kind: u32,
        pixels: impl Into<Texels<'b>>,
    ) {
        let (size, from) = pixels.into().at();
        // SAFETY: as in `tex_image_2d`.
        unsafe {
            ffi::glTexImage3DRobustANGLE(
                target,
                level,
                internal_format,
                width,
                height,
                depth,
                border,
                format,
                kind,
                size,
                from,
            );
        }
    }

    /// Copies `pixels` over so many of the texture's `level`, from `x` and `y` on. It is an
    /// error if they are too few, or there aren't so many.
    #[expect(clippy::too_many_arguments, reason = "OpenGL's own")]
    pub fn tex_sub_image_2d<'b>(
        &mut self,
        target: u32,
        level: i32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        format: u32,
        kind: u32,
        pixels: impl Into<Texels<'b>>,
    ) {
        let (size, from) = pixels.into().at();
        // SAFETY: as in `tex_image_2d`.
        unsafe {
            ffi::glTexSubImage2DRobustANGLE(
                target, level, x, y, width, height, format, kind, size, from,
            );
        }
    }

    /// As [`tex_sub_image_2d`](Self::tex_sub_image_2d), of a texture in space or in layers.
    #[expect(clippy::too_many_arguments, reason = "OpenGL's own")]
    pub fn tex_sub_image_3d<'b>(
        &mut self,
        target: u32,
        level: i32,
        [x, y, z]: [i32; 3],
        [width, height, depth]: [i32; 3],
        format: u32,
        kind: u32,
        pixels: impl Into<Texels<'b>>,
    ) {
        let (size, from) = pixels.into().at();
        // SAFETY: as in `tex_image_2d`.
        unsafe {
            ffi::glTexSubImage3DRobustANGLE(
                target, level, x, y, z, width, height, depth, format, kind, size, from,
            );
        }
    }

    /// Makes the texture's `level` what `blocks` is, in a format that has blocks of pixels. It
    /// is an error if that is of another length than so many pixels have.
    #[expect(clippy::too_many_arguments, reason = "OpenGL's own")]
    pub fn compressed_tex_image_2d(
        &mut self,
        target: u32,
        level: i32,
        internal_format: u32,
        width: i32,
        height: i32,
        border: i32,
        blocks: Blocks<'_>,
    ) {
        let Some((size, from)) = self.blocks_at(blocks) else {
            return;
        };
        // SAFETY: the context is current. ANGLE reads the `size` bytes from there during the
        // call, unless so many are wrong. With a buffer bound to `GL_PIXEL_UNPACK_BUFFER` it
        // takes the address for a distance into it, and reads there what is before its end:
        // `blocks_at` gives one only if there is such a buffer.
        unsafe {
            ffi::glCompressedTexImage2D(
                target,
                level,
                internal_format,
                width,
                height,
                border,
                size,
                from,
            );
        }
    }

    /// As [`compressed_tex_image_2d`](Self::compressed_tex_image_2d), a texture in space or in
    /// layers.
    pub fn compressed_tex_image_3d(
        &mut self,
        target: u32,
        level: i32,
        internal_format: u32,
        [width, height, depth]: [i32; 3],
        border: i32,
        blocks: Blocks<'_>,
    ) {
        let Some((size, from)) = self.blocks_at(blocks) else {
            return;
        };
        // SAFETY: as in `compressed_tex_image_2d`.
        unsafe {
            ffi::glCompressedTexImage3D(
                target,
                level,
                internal_format,
                width,
                height,
                depth,
                border,
                size,
                from,
            );
        }
    }

    /// Copies `blocks` over so many pixels of the texture's `level`, from `x` and `y` on
    /// ([`compressed_tex_image_2d`](Self::compressed_tex_image_2d)).
    #[expect(clippy::too_many_arguments, reason = "OpenGL's own")]
    pub fn compressed_tex_sub_image_2d(
        &mut self,
        target: u32,
        level: i32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        format: u32,
        blocks: Blocks<'_>,
    ) {
        let Some((size, from)) = self.blocks_at(blocks) else {
            return;
        };
        // SAFETY: as in `compressed_tex_image_2d`.
        unsafe {
            ffi::glCompressedTexSubImage2D(target, level, x, y, width, height, format, size, from);
        }
    }

    /// As [`compressed_tex_sub_image_2d`](Self::compressed_tex_sub_image_2d), of a texture in
    /// space or in layers.
    pub fn compressed_tex_sub_image_3d(
        &mut self,
        target: u32,
        level: i32,
        [x, y, z]: [i32; 3],
        [width, height, depth]: [i32; 3],
        format: u32,
        blocks: Blocks<'_>,
    ) {
        let Some((size, from)) = self.blocks_at(blocks) else {
            return;
        };
        // SAFETY: as in `compressed_tex_image_2d`.
        unsafe {
            ffi::glCompressedTexSubImage3D(
                target, level, x, y, z, width, height, depth, format, size, from,
            );
        }
    }

    /// How many bytes of `blocks` there are, and from where on. None if they are to be in the
    /// buffer that is bound and there is none: ANGLE would take the distance for an address,
    /// which these functions have no other to tell the size for.
    fn blocks_at(&mut self, blocks: Blocks<'_>) -> Option<(i32, *const c_void)> {
        match blocks {
            Blocks::Memory(blocks) => Some(Texels::Memory(blocks).at()),
            Blocks::Buffer { offset, size } => self
                .has_buffer(ffi::GL_PIXEL_UNPACK_BUFFER_BINDING)
                .then(|| (size, without_provenance(offset))),
        }
    }

    /// Whether there is a buffer bound where `name` asks for.
    fn has_buffer(&mut self, name: u32) -> bool {
        let mut bound = [0];
        self.get_integers(name, &mut bound);
        bound != [0]
    }

    /// Has the vertex shader's input `index` read from the buffer bound to
    /// `GL_ARRAY_BUFFER`, from `offset` on.
    pub fn vertex_attrib_pointer(
        &mut self,
        index: u32,
        size: i32,
        kind: u32,
        normalized: bool,
        stride: i32,
        offset: usize,
    ) {
        // SAFETY: the context is current. The address is only a distance into the
        // buffer: arrays elsewhere are turned off for every context, and with
        // no buffer bound one that isn't 0 is an error. A draw that would read
        // beyond the buffer's end is one, too.
        unsafe {
            ffi::glVertexAttribPointer(
                index,
                size,
                kind,
                normalized.into(),
                stride,
                without_provenance(offset),
            );
        }
    }

    /// As [`vertex_attrib_pointer`](Self::vertex_attrib_pointer), whole numbers for an input
    /// that is some.
    pub fn vertex_attrib_i_pointer(
        &mut self,
        index: u32,
        size: i32,
        kind: u32,
        stride: i32,
        offset: usize,
    ) {
        let offset = without_provenance(offset);
        // SAFETY: as in `vertex_attrib_pointer`.
        unsafe { ffi::glVertexAttribIPointer(index, size, kind, stride, offset) }
    }
}

/// Where the pixels are that a texture is to have.
#[derive(Debug, Clone, Copy)]
pub enum Texels<'a> {
    /// Nowhere: they are 0. Only a whole level can be made so.
    Zeros,
    /// It is an error to have them there while a buffer is bound to `GL_PIXEL_UNPACK_BUFFER`.
    Memory(&'a [u8]),
    /// In that buffer, from this byte on, which is an error if none is bound.
    Buffer(usize),
}

impl Texels<'_> {
    /// How many bytes ANGLE may read at which address: none are where that isn't one.
    fn at(self) -> (i32, *const c_void) {
        match self {
            Self::Zeros => (0, null()),
            // More than that are no use to it.
            Self::Memory(pixels) => (
                i32::try_from(pixels.len()).unwrap_or(i32::MAX),
                pixels.as_ptr().cast(),
            ),
            Self::Buffer(offset) => (0, without_provenance(offset)),
        }
    }
}

impl<'a> From<&'a [u8]> for Texels<'a> {
    fn from(pixels: &'a [u8]) -> Self {
        Self::Memory(pixels)
    }
}

impl<'a, const N: usize> From<&'a [u8; N]> for Texels<'a> {
    fn from(pixels: &'a [u8; N]) -> Self {
        Self::Memory(pixels)
    }
}

impl<'a> From<Option<&'a [u8]>> for Texels<'a> {
    fn from(pixels: Option<&'a [u8]>) -> Self {
        pixels.map_or(Self::Zeros, Self::Memory)
    }
}

/// Where the blocks of pixels are that a texture is to have.
#[derive(Debug, Clone, Copy)]
pub enum Blocks<'a> {
    /// As [`Texels::Memory`].
    Memory(&'a [u8]),
    /// So many bytes of the buffer that is bound to `GL_PIXEL_UNPACK_BUFFER`: nothing is done
    /// if none is.
    Buffer { offset: usize, size: i32 },
}

/// The number of what `make` makes, which is one of the functions that write as many as they
/// are asked for: none is called with a context that isn't current.
fn made_by(make: Make) -> u32 {
    let mut name = 0;
    // SAFETY: the context is current, as a `Current` calls this. ANGLE writes one number, to
    // `name`.
    unsafe { make(1, &raw mut name) };
    name
}

/// `glGenBuffers`, and the like.
type Make = unsafe extern "C" fn(ffi::GLsizei, *mut ffi::GLuint);

/// `glGetActiveAttrib`, `glGetActiveUniform` or `glGetTransformFeedbackVarying`.
type GetActive = unsafe extern "C" fn(
    ffi::GLuint,
    ffi::GLuint,
    ffi::GLsizei,
    *mut ffi::GLsizei,
    *mut ffi::GLint,
    *mut ffi::GLenum,
    *mut ffi::GLchar,
);

/// One of what a program's shaders read, or write to a buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveInfo {
    pub name: String,
    /// How many of it there are, if it is an array.
    pub size: i32,
    pub kind: u32,
    /// Less than 0 if it is one of OpenGL's own, or none that has one.
    pub location: i32,
}

/// Where a uniform is in the buffer that its block is read from, in bytes. All but
/// `is_row_major` are -1 if it is in none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UniformPlace {
    pub block: i32,
    pub offset: i32,
    /// How far on the next of an array is: 0 if it is none.
    pub array_stride: i32,
    /// How far on a matrix' next column is, or its next row: 0 if it is none.
    pub matrix_stride: i32,
    pub is_row_major: bool,
}

/// Uniforms that a program reads from a buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UniformBlock {
    /// With its index at the end if it is one of an array.
    pub name: String,
    /// How many bytes of the buffer it takes.
    pub size: i32,
    pub in_vertex_shader: bool,
    pub in_fragment_shader: bool,
    /// Which of the program's uniforms are in it: the same ones in each of an array.
    pub uniforms: Vec<u32>,
}

/// The fence of the number `fence`, as OpenGL has it.
fn fence_of(fence: u32) -> ffi::GLsync {
    // No machine that ANGLE is for has shorter ones.
    without_provenance_mut(usize::try_from(fence).unwrap_or(0))
}

/// Distances into a buffer, as OpenGL has them.
fn addresses(offsets: &[usize]) -> Vec<*const c_void> {
    offsets.iter().copied().map(without_provenance).collect()
}

/// How many `values` there are, as OpenGL has it. No use has more than that.
fn count<T>(values: &[T]) -> i32 {
    i32::try_from(values.len()).unwrap_or(i32::MAX)
}

/// How many bytes there are where there is room for so many of OpenGL's numbers, or fewer.
fn bytes(room: i32) -> i32 {
    room.saturating_mul(4)
}

/// How many of `values` that `get` writes, which it tells where its second argument says:
/// it has room for as many as the first.
fn written<T>(values: &mut [T], get: impl FnOnce(i32, *mut i32, *mut T)) -> usize {
    let mut count = 0;
    // More room than that is no use to it.
    let room = i32::try_from(values.len()).unwrap_or(i32::MAX);
    get(room, &raw mut count, values.as_mut_ptr());
    usize::try_from(count).unwrap_or(0).min(values.len())
}

/// The text of `length` bytes, its NUL included, that `get` writes to where
/// there is room for so many.
fn log(length: i32, get: impl FnOnce(i32, *mut c_char)) -> String {
    let mut text = vec![0u8; usize::try_from(length).unwrap_or(0)];
    get(length.max(0), text.as_mut_ptr().cast());
    CStr::from_bytes_until_nul(&text)
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
