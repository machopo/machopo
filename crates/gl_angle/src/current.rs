//! OpenGL ES' functions, for the context that is the thread's.

use std::ffi::{CStr, c_char, c_void};
use std::marker::PhantomData;
use std::ptr::{null, null_mut, without_provenance};

use crate::context::Context;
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

numbers! { u32 i32 f32 }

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

/// The functions that make one thing, or have one go, of those that OpenGL ES
/// makes several of at a time.
macro_rules! one_at_a_time {
    ($($create:ident = $gen:ident, $delete:ident = $gl:ident;)*) => {$(
        /// Its number, never 0 unless the context is lost.
        pub fn $create(&mut self) -> u32 {
            let mut name = 0;
            // SAFETY: the context is current. ANGLE writes one number, to `name`.
            unsafe { ffi::$gen(1, &raw mut name) };
            name
        }

        pub fn $delete(&mut self, name: u32) {
            // SAFETY: the context is current. ANGLE reads one number, `name`.
            unsafe { ffi::$gl(1, &raw const name) }
        }
    )*};
}

impl<'a> Current<'a> {
    /// `context` is the thread's current one.
    pub(crate) fn new(_display: &'a mut Display, _context: &'a mut Context) -> Self {
        Self {
            _display: PhantomData,
            _context: PhantomData,
        }
    }

    of_numbers! {
        attach_shader(program: u32, shader: u32) = glAttachShader;
        bind_buffer(target: u32, buffer: u32) = glBindBuffer;
        bind_framebuffer(target: u32, framebuffer: u32) = glBindFramebuffer;
        bind_renderbuffer(target: u32, renderbuffer: u32) = glBindRenderbuffer;
        bind_texture(target: u32, texture: u32) = glBindTexture;
        blend_color(red: f32, green: f32, blue: f32, alpha: f32) = glBlendColor;
        blend_equation(mode: u32) = glBlendEquation;
        blend_equation_separate(rgb: u32, alpha: u32) = glBlendEquationSeparate;
        blend_func(source: u32, destination: u32) = glBlendFunc;
        blend_func_separate(source_rgb: u32, destination_rgb: u32, source_alpha: u32, destination_alpha: u32) = glBlendFuncSeparate;
        check_framebuffer_status(target: u32) -> u32 = glCheckFramebufferStatus;
        clear(mask: u32) = glClear;
        clear_color(red: f32, green: f32, blue: f32, alpha: f32) = glClearColor;
        clear_depth(depth: f32) = glClearDepthf;
        clear_stencil(stencil: i32) = glClearStencil;
        /// Which of the colors are written where something is drawn or cleared.
        color_mask(red: bool, green: bool, blue: bool, alpha: bool) = glColorMask;
        compile_shader(shader: u32) = glCompileShader;
        create_program() -> u32 = glCreateProgram;
        create_shader(kind: u32) -> u32 = glCreateShader;
        cull_face(mode: u32) = glCullFace;
        delete_program(program: u32) = glDeleteProgram;
        delete_shader(shader: u32) = glDeleteShader;
        depth_func(function: u32) = glDepthFunc;
        depth_mask(is_written: bool) = glDepthMask;
        depth_range(near: f32, far: f32) = glDepthRangef;
        disable(capability: u32) = glDisable;
        disable_vertex_attrib_array(index: u32) = glDisableVertexAttribArray;
        draw_arrays(mode: u32, first: i32, count: i32) = glDrawArrays;
        enable(capability: u32) = glEnable;
        enable_vertex_attrib_array(index: u32) = glEnableVertexAttribArray;
        /// Has the GPU do all that was asked for, and waits until it has.
        finish() = glFinish;
        /// Has the GPU begin with what was asked for.
        flush() = glFlush;
        framebuffer_renderbuffer(target: u32, attachment: u32, renderbuffer_target: u32, renderbuffer: u32) = glFramebufferRenderbuffer;
        framebuffer_texture_2d(target: u32, attachment: u32, texture_target: u32, texture: u32, level: i32) = glFramebufferTexture2D;
        front_face(mode: u32) = glFrontFace;
        /// One of the errors since the last time, or `GL_NO_ERROR`.
        get_error() -> u32 = glGetError;
        /// Whether the GPU was reset, and by whom: then the context is lost, and
        /// this isn't `GL_NO_ERROR`.
        get_graphics_reset_status() -> u32 = glGetGraphicsResetStatusEXT;
        hint(target: u32, mode: u32) = glHint;
        line_width(width: f32) = glLineWidth;
        link_program(program: u32) = glLinkProgram;
        polygon_offset(factor: f32, units: f32) = glPolygonOffset;
        sample_coverage(value: f32, inverts: bool) = glSampleCoverage;
        scissor(x: i32, y: i32, width: i32, height: i32) = glScissor;
        stencil_func(function: u32, reference: i32, mask: u32) = glStencilFunc;
        stencil_func_separate(face: u32, function: u32, reference: i32, mask: u32) = glStencilFuncSeparate;
        stencil_mask(mask: u32) = glStencilMask;
        stencil_mask_separate(face: u32, mask: u32) = glStencilMaskSeparate;
        stencil_op(fail: u32, depth_fail: u32, depth_pass: u32) = glStencilOp;
        stencil_op_separate(face: u32, fail: u32, depth_fail: u32, depth_pass: u32) = glStencilOpSeparate;
        use_program(program: u32) = glUseProgram;
        viewport(x: i32, y: i32, width: i32, height: i32) = glViewport;
    }

    one_at_a_time! {
        create_buffer = glGenBuffers, delete_buffer = glDeleteBuffers;
        create_framebuffer = glGenFramebuffers, delete_framebuffer = glDeleteFramebuffers;
        create_renderbuffer = glGenRenderbuffers, delete_renderbuffer = glDeleteRenderbuffers;
        create_texture = glGenTextures, delete_texture = glDeleteTextures;
    }

    /// Whether `capability` is on ([`enable`](Self::enable)).
    pub fn is_enabled(&mut self, capability: u32) -> bool {
        // SAFETY: the context is current. All that is given is a number.
        unsafe { ffi::glIsEnabled(capability) != 0 }
    }

    /// Turns on what a canvas is drawn on takes and WebGL 1 hasn't: one framebuffer to be
    /// read and another to be drawn to (`GL_READ_FRAMEBUFFER`, `GL_DRAW_FRAMEBUFFER`), and
    /// renderbuffers of `GL_RGBA8` and of more than one sample a pixel. The page isn't to
    /// have them; nor `GL_DEPTH_COMPONENT24` and `GL_DEPTH24_STENCIL8`, which are there
    /// unasked.
    pub fn enable_drawing_buffers(&mut self) {
        for name in [
            c"GL_ANGLE_framebuffer_blit",
            c"GL_ANGLE_framebuffer_multisample",
            c"GL_OES_rgb8_rgba8",
        ] {
            self.request_extension(name);
        }
    }

    /// Copies the colors of `width` by `height` pixels from the framebuffer that is read
    /// to the one that is drawn to, each of its samples' mean, where the scissors let it
    /// ([`enable_drawing_buffers`](Self::enable_drawing_buffers)).
    pub fn resolve_framebuffer(&mut self, width: i32, height: i32) {
        // SAFETY: the context is current. All that is given is numbers, which ANGLE checks,
        // also whether it has the function.
        unsafe {
            ffi::glBlitFramebufferANGLE(
                0,
                0,
                width,
                height,
                0,
                0,
                width,
                height,
                ffi::GL_COLOR_BUFFER_BIT,
                ffi::GL_NEAREST,
            );
        }
    }

    /// Gives the renderbuffer that is bound room for so many pixels, with one sample each
    /// if `samples` is 0, and else as many or more
    /// ([`enable_drawing_buffers`](Self::enable_drawing_buffers)).
    pub fn renderbuffer_storage_multisample(
        &mut self,
        target: u32,
        samples: i32,
        internal_format: u32,
        width: i32,
        height: i32,
    ) {
        // SAFETY: as in `resolve_framebuffer`.
        unsafe {
            ffi::glRenderbufferStorageMultisampleANGLE(
                target,
                samples,
                internal_format,
                width,
                height,
            );
        }
    }

    /// Copies all of `from`, a texture of `width` by `height`, over `to`, another that is
    /// as large. Nothing else of the context's has a part in it, nor is changed
    /// (`GL_CHROMIUM_copy_texture`, which ANGLE has in each context).
    pub fn copy_texture(&mut self, from: u32, to: u32, width: i32, height: i32) {
        let (target, as_it_is) = (ffi::GL_TEXTURE_2D, 0);
        // SAFETY: the context is current. All that is given is numbers, which ANGLE checks.
        unsafe {
            ffi::glCopySubTextureCHROMIUM(
                from, 0, target, to, 0, 0, 0, 0, 0, width, height, as_it_is, as_it_is, as_it_is,
            );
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

    /// The program's attribute `index`, of its `GL_ACTIVE_ATTRIBUTES`, and where that is.
    /// None if there aren't so many.
    pub fn get_active_attrib(&mut self, program: u32, index: u32) -> Option<ActiveInfo> {
        let longest = self.get_program_parameter(program, ffi::GL_ACTIVE_ATTRIBUTE_MAX_LENGTH);
        let mut name = vec![0u8; usize::try_from(longest).unwrap_or(0)];
        let (mut size, mut kind) = (0, 0);
        // SAFETY: the context is current. ANGLE writes one number to each of the two,
        // and at most `longest` bytes to `name`, a NUL included.
        unsafe {
            ffi::glGetActiveAttrib(
                program,
                index,
                longest.max(0),
                null_mut(),
                &raw mut size,
                &raw mut kind,
                name.as_mut_ptr().cast(),
            );
        }
        let name = CStr::from_bytes_until_nul(&name).ok()?;
        if name.is_empty() {
            return None;
        }
        // SAFETY: the context is current. ANGLE looks up the name, which ends with a
        // NUL, during the call.
        let location = unsafe { ffi::glGetAttribLocation(program, name.as_ptr()) };
        Some(ActiveInfo {
            name: name.to_string_lossy().into_owned(),
            size,
            kind,
            location,
        })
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

    /// Copies what was drawn to `pixels`, the lowest row first. It is an error if
    /// they don't fit. No buffer is to be bound to `GL_PIXEL_PACK_BUFFER`.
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
    ) {
        // More room than that is no use to it.
        let size = i32::try_from(pixels.len()).unwrap_or(i32::MAX);
        // SAFETY: the context is current. ANGLE writes at most `size` bytes, to
        // `pixels`; with such a buffer it takes the address for a distance into
        // it, and writes nothing beyond its end.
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
                null_mut(),
                null_mut(),
                pixels.as_mut_ptr().cast(),
            );
        }
    }

    /// The GPU and its driver, as ANGLE calls them.
    pub fn renderer(&mut self) -> String {
        // SAFETY: the context is current. It gives null, or a string that ends
        // with a NUL and stays as long as the context.
        let text = unsafe {
            let text = ffi::glGetString(ffi::GL_RENDERER).cast::<c_char>();
            (!text.is_null()).then(|| CStr::from_ptr(text))
        };
        text.unwrap_or_default().to_string_lossy().into_owned()
    }

    /// Turns on what only those who use this crate need of OpenGL ES, and no web page.
    pub(crate) fn request_extension(&mut self, name: &CStr) {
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

    /// Makes the texture's `level` that large. With `pixels` it is filled from
    /// them, which is an error if they are too few; without, with zeros.
    #[expect(clippy::too_many_arguments, reason = "OpenGL's own")]
    pub fn tex_image_2d(
        &mut self,
        target: u32,
        level: i32,
        internal_format: i32,
        width: i32,
        height: i32,
        border: i32,
        format: u32,
        kind: u32,
        pixels: Option<&[u8]>,
    ) {
        let size = pixels.map_or(0, |pixels| i32::try_from(pixels.len()).unwrap_or(i32::MAX));
        let from: *const c_void = pixels.map_or(null(), |pixels| pixels.as_ptr().cast());
        // SAFETY: the context is current. ANGLE reads at most `size` bytes of
        // `pixels`, during the call. With a buffer bound to
        // `GL_PIXEL_UNPACK_BUFFER` it takes the address for a distance into it,
        // and reads there what is before its end.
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
}

/// One of what a program's shaders read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveInfo {
    pub name: String,
    /// How many of it there are, if it is an array.
    pub size: i32,
    pub kind: u32,
    /// Less than 0 if it is one of OpenGL's own.
    pub location: i32,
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
