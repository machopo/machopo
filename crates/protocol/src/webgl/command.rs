//! What a WebGL context is had do, and how that is written one after another
//! (Chromium's `gles2_cmd_format`).

use gfx::{PredefinedColorSpace, Size};
use std::fmt;
use std::iter::FusedIterator;
use std::ops::Deref;

use postcard::ser_flavors::Flavor;
use serde::de::Visitor;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{Extension, MAX_BATCH_BYTES, VideoConversion};
use crate::MaxWireLen;

/// What a function of `WebGLRenderingContext` has done that gives nothing back: named
/// as OpenGL ES' is, with what it takes. Its numbers are as the page gave them, but what
/// the page has as an object is by the number that the renderer gave it.
///
/// A new one goes to the end of its part, and both ends have it: the renderer and the
/// GPU process are always of one build.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Command<'a> {
    /// How things are drawn, for the most part.
    Plain(Plain),

    /// The page has this from now on, too.
    EnableExtension(Extension),

    // What is drawn, and where.
    Clear {
        mask: u32,
    },
    /// `clearBufferfv` and those like it.
    ClearBuffer {
        buffer: u32,
        index: i32,
        values: ClearValues,
    },
    /// What the canvas's colors stand for from now on. There is nothing on it then.
    DrawingBufferColorSpace(PredefinedColorSpace),
    /// Which of the colors are written: of what the canvas shows, not the alpha of one
    /// that has none.
    ColorMask([bool; 4]),
    /// The same of the `index`th that a shader's colors go to, and of no other.
    IndexedColorMask {
        index: u32,
        mask: [bool; 4],
    },
    DrawArrays {
        mode: u32,
        first: i32,
        count: i32,
    },
    DrawArraysInstanced {
        mode: u32,
        first: i32,
        count: i32,
        instances: i32,
    },
    /// Which of what the framebuffer that is bound has a shader's colors go to: numbers of 32
    /// bits, one for each color.
    DrawBuffers {
        #[serde(borrow)]
        buffers: Data<'a>,
    },
    DrawElements {
        mode: u32,
        count: i32,
        kind: u32,
        offset: u32,
    },
    DrawElementsInstanced {
        mode: u32,
        count: i32,
        kind: u32,
        offset: u32,
        instances: i32,
    },
    /// As `DrawElements`, where the page says that each index is one from `start` to `end`.
    DrawRangeElements {
        mode: u32,
        start: u32,
        end: u32,
        count: i32,
        kind: u32,
        offset: u32,
    },
    Flush,
    /// Many of the others that draw at once.
    MultiDraw {
        mode: u32,
        /// Of the indices, if there are some.
        kind: Option<u32>,
        is_instanced: bool,
        /// Numbers of 32 bits: the first or the offset of each, then the count of each, and
        /// then how many instances of each, if they are.
        #[serde(borrow)]
        draws: Data<'a>,
    },
    /// The canvas is of another size, in pixels, with nothing on it: none of OpenGL's.
    Resize {
        width: u32,
        height: u32,
    },

    // Buffers, and how a vertex shader reads them.
    BindBuffer {
        target: u32,
        buffer: Option<BufferId>,
    },
    /// All of the buffer is the target's `index`th, and the target's as `BindBuffer` has it.
    BindBufferBase {
        target: u32,
        index: u32,
        buffer: Option<BufferId>,
    },
    /// As `BindBufferBase`, `size` bytes of it from `offset` on.
    BindBufferRange {
        target: u32,
        index: u32,
        buffer: Option<BufferId>,
        offset: i64,
        size: i64,
    },
    /// Of `size` bytes, which are 0.
    BufferData {
        target: u32,
        size: i64,
        usage: u32,
    },
    /// As long as `data`, which it holds.
    BufferDataFrom {
        target: u32,
        #[serde(borrow)]
        data: Data<'a>,
        usage: u32,
    },
    BufferSubData {
        target: u32,
        offset: i64,
        #[serde(borrow)]
        data: Data<'a>,
    },
    CreateBuffer {
        buffer: BufferId,
    },
    DeleteBuffer {
        buffer: BufferId,
    },
    /// None is the context's own.
    BindVertexArray {
        array: Option<VertexArrayId>,
    },
    CreateVertexArray {
        array: VertexArrayId,
    },
    DeleteVertexArray {
        array: VertexArrayId,
    },
    VertexAttribPointer {
        index: u32,
        size: i32,
        kind: u32,
        normalized: bool,
        stride: i32,
        offset: u32,
    },
    /// As `VertexAttribPointer`, whole numbers for an attribute that is some.
    VertexAttribIPointer {
        index: u32,
        size: i32,
        kind: u32,
        stride: i32,
        offset: u32,
    },

    // Shaders and programs.
    AttachShader {
        program: ProgramId,
        shader: ShaderId,
    },
    BindAttribLocation {
        program: ProgramId,
        index: u32,
        name: &'a str,
    },
    CompileShader {
        shader: ShaderId,
    },
    CreateProgram {
        program: ProgramId,
    },
    CreateShader {
        shader: ShaderId,
        kind: u32,
    },
    DeleteProgram {
        program: ProgramId,
    },
    DeleteShader {
        shader: ShaderId,
    },
    DetachShader {
        program: ProgramId,
        shader: ShaderId,
    },
    LinkProgram {
        program: ProgramId,
    },
    ShaderSource {
        shader: ShaderId,
        source: &'a str,
    },
    /// One of the functions that give a uniform its value, or an array of them theirs: of
    /// the program that is drawn with.
    Uniform {
        location: i32,
        kind: UniformKind,
        /// Matrices are row by row, and else column by column.
        is_transposed: bool,
        /// Numbers of 32 bits each, as many as `kind` says for one value after another.
        #[serde(borrow)]
        values: Data<'a>,
    },
    /// The program's `block`th block of uniforms is what is bound to `GL_UNIFORM_BUFFER` as
    /// its `binding`th.
    UniformBlockBinding {
        program: ProgramId,
        block: u32,
        binding: u32,
    },
    /// What the program's vertex shader writes to buffers, from when it is linked next.
    TransformFeedbackVaryings {
        program: ProgramId,
        /// The names of its outputs, each with a NUL at its end.
        #[serde(borrow)]
        names: Data<'a>,
        /// Whether they go to one buffer, or each to its own.
        mode: u32,
    },
    UseProgram {
        program: Option<ProgramId>,
    },
    ValidateProgram {
        program: ProgramId,
    },

    // What the GPU tells once it is done (`Question::Done`), and what vertex shaders write
    // to buffers.
    BeginQuery {
        target: u32,
        query: QueryId,
    },
    /// What vertex shaders give is written, too, from here on.
    BeginTransformFeedback {
        mode: u32,
    },
    /// None is the context's own.
    BindTransformFeedback {
        feedback: Option<TransformFeedbackId>,
    },
    CreateQuery {
        query: QueryId,
    },
    CreateTransformFeedback {
        feedback: TransformFeedbackId,
    },
    DeleteQuery {
        query: QueryId,
    },
    DeleteSync {
        fence: SyncId,
    },
    DeleteTransformFeedback {
        feedback: TransformFeedbackId,
    },
    EndQuery {
        target: u32,
    },
    /// There is a fence behind all that came before.
    FenceSync {
        fence: SyncId,
    },
    ResumeTransformFeedback,

    // Textures, and what else is drawn to than the canvas. A place in one and a size are
    // across, down and in layers: of what has none that are 0 and 1, and the function that
    // is called is the one of its target.
    /// None is the canvas, which no framebuffer's function has changed.
    BindFramebuffer {
        target: u32,
        framebuffer: Option<FramebufferId>,
    },
    BindRenderbuffer {
        renderbuffer: Option<RenderbufferId>,
    },
    BindSampler {
        unit: u32,
        sampler: Option<SamplerId>,
    },
    BindTexture {
        target: u32,
        texture: Option<TextureId>,
    },
    /// The corners are two each, an x and a y of one and of the one across from it.
    BlitFramebuffer {
        from: [i32; 4],
        to: [i32; 4],
        mask: u32,
        filter: u32,
    },
    /// The next part of what the command after it makes a texture of, which can't be sent in
    /// parts itself: a format of blocks is taken all at once.
    BlocksBefore(#[serde(borrow)] Data<'a>),
    CompressedTexImage {
        target: u32,
        level: i32,
        internal_format: u32,
        size: [i32; 3],
        border: i32,
        #[serde(borrow)]
        blocks: Blocks<'a>,
    },
    CompressedTexSubImage {
        target: u32,
        level: i32,
        at: [i32; 3],
        size: [i32; 3],
        format: u32,
        #[serde(borrow)]
        blocks: Blocks<'a>,
    },
    CopyTexImage2D {
        target: u32,
        level: i32,
        internal_format: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        border: i32,
    },
    CopyTexSubImage {
        target: u32,
        level: i32,
        to: [i32; 3],
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
    CreateFramebuffer {
        framebuffer: FramebufferId,
    },
    CreateRenderbuffer {
        renderbuffer: RenderbufferId,
    },
    CreateSampler {
        sampler: SamplerId,
    },
    CreateTexture {
        texture: TextureId,
    },
    DeleteFramebuffer {
        framebuffer: FramebufferId,
    },
    DeleteRenderbuffer {
        renderbuffer: RenderbufferId,
    },
    DeleteSampler {
        sampler: SamplerId,
    },
    DeleteTexture {
        texture: TextureId,
    },
    FramebufferRenderbuffer {
        target: u32,
        attachment: u32,
        renderbuffer: Option<RenderbufferId>,
    },
    FramebufferTexture2D {
        target: u32,
        attachment: u32,
        texture_target: u32,
        texture: Option<TextureId>,
        level: i32,
    },
    /// Of a texture in space or in layers.
    FramebufferTextureLayer {
        target: u32,
        attachment: u32,
        texture: TextureId,
        level: i32,
        layer: i32,
    },

    // Pixel local storage (`WEBGL_shader_pixel_local_storage`): what the fragment shaders keep
    // of each pixel from one draw to the next, in planes that the framebuffer has which is
    // drawn to. That is one of the page's own.
    BeginPixelLocalStorage {
        /// What each plane begins with, from the first on: OpenGL's numbers, of 32 bits.
        #[serde(borrow)]
        loads: Data<'a>,
    },
    EndPixelLocalStorage {
        /// The same of what becomes of each.
        #[serde(borrow)]
        stores: Data<'a>,
    },
    /// All of them are kept, if it began at all: much of what a page calls ends it, though
    /// that be wrong.
    EndPixelLocalStorageImplicit,
    /// What a plane is filled with where it begins so.
    PixelLocalClearValue {
        plane: i32,
        values: ClearValues,
    },
    PixelLocalStorageBarrier,
    /// The plane is a level of a texture, and of its layers one.
    PixelLocalTexture {
        plane: i32,
        texture: Option<TextureId>,
        level: i32,
        layer: i32,
        usage: u32,
    },

    /// `invalidateFramebuffer`, or `invalidateSubFramebuffer` of an area: its x and y, and how
    /// wide and high it is.
    InvalidateFramebuffer {
        target: u32,
        /// Numbers of 32 bits.
        #[serde(borrow)]
        attachments: Data<'a>,
        area: Option<[i32; 4]>,
    },
    ReadBuffer {
        buffer: u32,
    },
    /// `readPixels` to the buffer that is bound to `GL_PIXEL_PACK_BUFFER`, from `offset` on.
    /// To an array it is a [question](super::Question::Pixels).
    ReadPixelsToBuffer {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        format: u32,
        kind: u32,
        offset: u32,
        params: PixelStoreParams,
    },
    SamplerParameterf {
        sampler: SamplerId,
        name: u32,
        value: f32,
    },
    SamplerParameteri {
        sampler: SamplerId,
        name: u32,
        value: i32,
    },
    TexImage {
        part: Part,
        target: u32,
        level: i32,
        internal_format: i32,
        size: [i32; 3],
        border: i32,
        format: u32,
        kind: u32,
        #[serde(borrow)]
        pixels: Texels<'a>,
    },
    TexSubImage {
        part: Part,
        target: u32,
        level: i32,
        at: [i32; 3],
        size: [i32; 3],
        format: u32,
        kind: u32,
        #[serde(borrow)]
        pixels: Texels<'a>,
    },

    // The picture of a video that a decoder left in the renderer's memory.
    /// Rows of one of its planes, which are those of Y, U and V: from `row` on, one after
    /// another with nothing between them. The picture is of `size`, and the planes have what
    /// they had if the one before was, too.
    VideoRows {
        size: Size,
        plane: u32,
        row: u32,
        #[serde(borrow)]
        samples: Data<'a>,
    },
    /// What the planes have is what textures get that are made of a video's picture from now
    /// on, as with [`WebGlMsg::Video`](super::WebGlMsg::Video).
    Video(VideoConversion),
}

/// What one of the things that a framebuffer has is filled with: a color, or a depth or a
/// stencil, which is the first of the numbers.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum ClearValues {
    Floats([f32; 4]),
    Integers([i32; 4]),
    Unsigned([u32; 4]),
}

/// Whether a command is all of what the page called, or that goes in several: what
/// [`MAX_DATA_BYTES`](super::MAX_DATA_BYTES) doesn't hold does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Part {
    All,
    /// It is wrong if all of it is, and then none of the others is done.
    First,
    Next,
}

/// Where the pixels are that a texture is to have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Texels<'a> {
    /// Nowhere: they are 0.
    Zeros,
    /// One row after another, with nothing between them, however the page has them.
    Here(#[serde(borrow)] Data<'a>),
    /// In the buffer that is bound to `GL_PIXEL_UNPACK_BUFFER`, from `offset` on.
    InBuffer {
        offset: u32,
        params: PixelStoreParams,
    },
    /// The picture that was named last, a video's or a canvas's: a texture of two dimensions
    /// gets all of it, for which the page gives the format of RGB or RGBA, a byte each.
    Picture,
}

/// How rows of pixels are where a page has them: OpenGL's numbers for that, none of which is
/// less than 0 (Chromium's `PixelStoreParams`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PixelStoreParams {
    /// Each begins at a multiple of so many bytes: 1, 2, 4 or 8.
    pub alignment: i32,
    /// How many pixels are from one's beginning to the next one's, and how many rows from one
    /// layer's to the next one's: 0 for as many as the texture is to have.
    pub row_length: i32,
    pub image_height: i32,
    /// What comes before the first pixel that is meant.
    pub skip_pixels: i32,
    pub skip_rows: i32,
    pub skip_images: i32,
}

/// Where the blocks of pixels are that a texture is to have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Blocks<'a> {
    /// These are the last of them ([`Command::BlocksBefore`]).
    Here(#[serde(borrow)] Data<'a>),
    /// So many bytes of the buffer that is bound to `GL_PIXEL_UNPACK_BUFFER`.
    InBuffer { offset: u32, size: i32 },
}

/// What one value is that a function gives a uniform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UniformKind {
    Float1,
    Float2,
    Float3,
    Float4,
    Int1,
    Int2,
    Int3,
    Int4,
    Uint1,
    Uint2,
    Uint3,
    Uint4,
    /// Two columns of two floats each, and so on.
    Matrix2,
    Matrix3,
    Matrix4,
    /// Two columns of three floats each, and so on.
    Matrix2x3,
    Matrix2x4,
    Matrix3x2,
    Matrix3x4,
    Matrix4x2,
    Matrix4x3,
}

impl UniformKind {
    /// How many numbers one value has.
    pub const fn numbers(self) -> usize {
        match self {
            Self::Float1 | Self::Int1 | Self::Uint1 => 1,
            Self::Float2 | Self::Int2 | Self::Uint2 => 2,
            Self::Float3 | Self::Int3 | Self::Uint3 => 3,
            Self::Float4 | Self::Int4 | Self::Uint4 | Self::Matrix2 => 4,
            Self::Matrix2x3 | Self::Matrix3x2 => 6,
            Self::Matrix2x4 | Self::Matrix4x2 => 8,
            Self::Matrix3 => 9,
            Self::Matrix3x4 | Self::Matrix4x3 => 12,
            Self::Matrix4 => 16,
        }
    }
}

/// Has `$with` made of the functions that a page calls and OpenGL ES has just so: numbers
/// alone go in, which ANGLE checks, and nothing comes out. Whoever has to do with all of
/// them makes what it needs of each: `Plain` here, the renderer what a page calls, and the
/// GPU process what is called for it.
#[macro_export]
macro_rules! plain_webgl_functions {
    ($with:ident) => {
        $with! {
            ActiveTexture = active_texture(unit: u32);
            BlendColor = blend_color(red: f32, green: f32, blue: f32, alpha: f32);
            BlendEquation = blend_equation(mode: u32);
            BlendEquationIndexed = blend_equation_indexed(index: u32, mode: u32);
            BlendEquationSeparate = blend_equation_separate(rgb: u32, alpha: u32);
            BlendEquationSeparateIndexed = blend_equation_separate_indexed(
                index: u32,
                rgb: u32,
                alpha: u32
            );
            BlendFunc = blend_func(source: u32, destination: u32);
            BlendFuncIndexed = blend_func_indexed(index: u32, source: u32, destination: u32);
            BlendFuncSeparate = blend_func_separate(
                source_rgb: u32,
                destination_rgb: u32,
                source_alpha: u32,
                destination_alpha: u32
            );
            BlendFuncSeparateIndexed = blend_func_separate_indexed(
                index: u32,
                source_rgb: u32,
                destination_rgb: u32,
                source_alpha: u32,
                destination_alpha: u32
            );
            ClearBufferfi = clear_buffer_fi(buffer: u32, index: i32, depth: f32, stencil: i32);
            ClearColor = clear_color(red: f32, green: f32, blue: f32, alpha: f32);
            ClearDepth = clear_depth(depth: f32);
            ClearStencil = clear_stencil(stencil: i32);
            ClipControl = clip_control(origin: u32, depth: u32);
            CopyBufferSubData = copy_buffer_sub_data(
                read_target: u32,
                write_target: u32,
                read_offset: i64,
                write_offset: i64,
                size: i64
            );
            CullFace = cull_face(mode: u32);
            DepthFunc = depth_func(function: u32);
            DepthMask = depth_mask(is_written: bool);
            DepthRange = depth_range(near: f32, far: f32);
            Disable = disable(capability: u32);
            DisableIndexed = disable_indexed(capability: u32, index: u32);
            DisableVertexAttribArray = disable_vertex_attrib_array(index: u32);
            Enable = enable(capability: u32);
            EnableIndexed = enable_indexed(capability: u32, index: u32);
            EnableVertexAttribArray = enable_vertex_attrib_array(index: u32);
            EndTransformFeedback = end_transform_feedback();
            FrontFace = front_face(mode: u32);
            GenerateMipmap = generate_mipmap(target: u32);
            Hint = hint(target: u32, mode: u32);
            LineWidth = line_width(width: f32);
            PauseTransformFeedback = pause_transform_feedback();
            PolygonMode = polygon_mode(face: u32, mode: u32);
            PolygonOffset = polygon_offset(factor: f32, units: f32);
            PolygonOffsetClamp = polygon_offset_clamp(factor: f32, units: f32, clamp: f32);
            ProvokingVertex = provoking_vertex(mode: u32);
            RenderbufferStorage = renderbuffer_storage(
                target: u32,
                internal_format: u32,
                width: i32,
                height: i32
            );
            RenderbufferStorageMultisample = renderbuffer_storage_multisample(
                target: u32,
                samples: i32,
                internal_format: u32,
                width: i32,
                height: i32
            );
            SampleCoverage = sample_coverage(value: f32, inverts: bool);
            Scissor = scissor(x: i32, y: i32, width: i32, height: i32);
            StencilFunc = stencil_func(function: u32, reference: i32, mask: u32);
            StencilFuncSeparate = stencil_func_separate(
                face: u32,
                function: u32,
                reference: i32,
                mask: u32
            );
            StencilMask = stencil_mask(mask: u32);
            StencilMaskSeparate = stencil_mask_separate(face: u32, mask: u32);
            StencilOp = stencil_op(fail: u32, depth_fail: u32, depth_pass: u32);
            StencilOpSeparate = stencil_op_separate(
                face: u32,
                fail: u32,
                depth_fail: u32,
                depth_pass: u32
            );
            TexParameterf = tex_parameter_f(target: u32, name: u32, value: f32);
            TexParameteri = tex_parameter_i(target: u32, name: u32, value: i32);
            TexStorage2D = tex_storage_2d(
                target: u32,
                levels: i32,
                internal_format: u32,
                width: i32,
                height: i32
            );
            TexStorage3D = tex_storage_3d(
                target: u32,
                levels: i32,
                internal_format: u32,
                width: i32,
                height: i32,
                depth: i32
            );
            VertexAttrib4f = vertex_attrib_4f(index: u32, x: f32, y: f32, z: f32, w: f32);
            VertexAttribDivisor = vertex_attrib_divisor(index: u32, divisor: u32);
            VertexAttribI4i = vertex_attrib_i4i(index: u32, x: i32, y: i32, z: i32, w: i32);
            VertexAttribI4ui = vertex_attrib_i4ui(index: u32, x: u32, y: u32, z: u32, w: u32);
            Viewport = viewport(x: i32, y: i32, width: i32, height: i32);
        }
    };
}

macro_rules! plain_commands {
    ($($name:ident = $function:ident($($argument:ident: $kind:ty),*);)*) => {
        /// The functions of which OpenGL ES has one just so
        /// ([`plain_webgl_functions`]).
        #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
        pub enum Plain {
            $($name { $($argument: $kind),* },)*
        }
    };
}

plain_webgl_functions!(plain_commands);

impl From<Plain> for Command<'_> {
    fn from(plain: Plain) -> Self {
        Self::Plain(plain)
    }
}

/// The kinds of things that a context makes, each by the numbers that the renderer
/// gives them: never the same number for two of a kind.
macro_rules! numbers {
    ($($(#[$doc:meta])* $name:ident;)*) => {$(
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
        pub struct $name(pub u32);
    )*};
}

numbers! {
    /// A `WebGLBuffer`.
    BufferId;
    /// A `WebGLFramebuffer`.
    FramebufferId;
    /// A `WebGLProgram`.
    ProgramId;
    /// A `WebGLQuery`.
    QueryId;
    /// A `WebGLRenderbuffer`.
    RenderbufferId;
    /// A `WebGLSampler`.
    SamplerId;
    /// A `WebGLShader`.
    ShaderId;
    /// A `WebGLSync`.
    SyncId;
    /// A `WebGLTexture`.
    TextureId;
    /// A `WebGLTransformFeedback`.
    TransformFeedbackId;
    /// A `WebGLVertexArrayObject`, or the extension's.
    VertexArrayId;
}

/// What a page has in an array, which a command brings along.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Data<'a>(pub &'a [u8]);

impl Deref for Data<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.0
    }
}

/// How many there are, and no more.
impl fmt::Debug for Data<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Data({} bytes)", self.0.len())
    }
}

/// As one run, not one by one as a slice is.
impl Serialize for Data<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(self.0)
    }
}

impl<'de: 'a, 'a> Deserialize<'de> for Data<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Borrowed;

        impl<'de> Visitor<'de> for Borrowed {
            type Value = Data<'de>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("bytes")
            }

            fn visit_borrowed_bytes<E>(self, bytes: &'de [u8]) -> Result<Self::Value, E> {
                Ok(Data(bytes))
            }
        }

        deserializer.deserialize_bytes(Borrowed)
    }
}

/// The command isn't written: with it there would be more than one message holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoRoom;

/// Writes `command` after the ones that `batch` has, if there is room in a message
/// for it too: `batch` is as it was if there isn't. There is in an empty one, if the
/// command brings along no more than [`MAX_DATA_BYTES`](super::MAX_DATA_BYTES).
pub fn push(batch: &mut Vec<u8>, command: &Command<'_>) -> Result<(), NoRoom> {
    let before = batch.len();
    let written = postcard::serialize_with_flavor(command, Tail(batch));
    if written.is_err() || batch.len() > MAX_BATCH_BYTES {
        batch.truncate(before);
        return Err(NoRoom);
    }
    Ok(())
}

/// The end of a vector, as what postcard writes to.
struct Tail<'a>(&'a mut Vec<u8>);

impl Flavor for Tail<'_> {
    type Output = ();

    fn try_push(&mut self, byte: u8) -> postcard::Result<()> {
        self.0.push(byte);
        Ok(())
    }

    fn try_extend(&mut self, bytes: &[u8]) -> postcard::Result<()> {
        self.0.extend_from_slice(bytes);
        Ok(())
    }

    fn finalize(self) -> postcard::Result<()> {
        Ok(())
    }
}

/// What isn't a command stands where one is to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadCommand;

/// The commands that `batch` holds, in order. After the first bad one there are none.
pub fn commands(batch: &[u8]) -> Commands<'_> {
    Commands(batch)
}

/// See [`commands`].
#[derive(Debug, Clone)]
pub struct Commands<'a>(&'a [u8]);

impl<'a> Iterator for Commands<'a> {
    type Item = Result<Command<'a>, BadCommand>;

    fn next(&mut self) -> Option<Self::Item> {
        let rest = std::mem::take(&mut self.0);
        if rest.is_empty() {
            return None;
        }
        let read = postcard::take_from_bytes(rest).map(|(command, rest)| {
            self.0 = rest;
            command
        });
        Some(read.map_err(|_| BadCommand))
    }
}

impl FusedIterator for Commands<'_> {}

#[cfg(test)]
mod tests {
    use gfx::VideoRotation;

    use super::super::MAX_DATA_BYTES;
    use super::*;
    use crate::viz::{YuvColorSpace, YuvMatrix, YuvRange};

    #[test]
    fn commands_come_as_they_were_written() {
        let (buffer, program, shader) = (BufferId(1), ProgramId(u32::MAX), ShaderId(300));
        let all = [
            Command::Plain(Plain::ClearColor {
                red: 0.5,
                green: f32::MAX,
                blue: -0.0,
                alpha: f32::INFINITY,
            }),
            Command::Plain(Plain::Viewport {
                x: i32::MIN,
                y: -1,
                width: 640,
                height: i32::MAX,
            }),
            Command::ColorMask([true, false, false, true]),
            Command::IndexedColorMask {
                index: 7,
                mask: [false, true, true, false],
            },
            Command::Flush,
            Command::BindBuffer {
                target: 0x8892,
                buffer: Some(buffer),
            },
            Command::BindBuffer {
                target: 0x8892,
                buffer: None,
            },
            Command::BindBufferRange {
                target: 0x8A11,
                index: 71,
                buffer: Some(buffer),
                offset: 1 << 40,
                size: i64::MAX,
            },
            Command::BufferDataFrom {
                target: 0x8892,
                data: Data(&[1, 2, 3]),
                usage: 0x88E4,
            },
            Command::BufferSubData {
                target: 0x8892,
                offset: i64::MIN,
                data: Data(&[]),
            },
            Command::ShaderSource {
                shader,
                source: "// é",
            },
            Command::EnableExtension(Extension::WebglMultiDraw),
            Command::MultiDraw {
                mode: 0,
                kind: Some(0x1403),
                is_instanced: false,
                draws: Data(&[1; 24]),
            },
            Command::AttachShader { program, shader },
            Command::BindAttribLocation {
                program,
                index: 7,
                name: "at",
            },
            Command::TransformFeedbackVaryings {
                program,
                names: Data(b"at\0color\0"),
                mode: 0x8C8C,
            },
            Command::Plain(Plain::EndTransformFeedback {}),
            Command::FenceSync { fence: SyncId(12) },
            Command::Uniform {
                location: -1,
                kind: UniformKind::Matrix2,
                is_transposed: true,
                values: Data(&[7; 16]),
            },
            Command::TexImage {
                part: Part::First,
                target: 0x0DE1,
                level: 0,
                internal_format: -1,
                size: [1 << 14, 1 << 14, 1],
                border: 0,
                format: 0x1908,
                kind: 0x1401,
                pixels: Texels::Zeros,
            },
            Command::TexSubImage {
                part: Part::Next,
                target: 0x806F,
                level: 0,
                at: [0, -1, 7],
                size: [1, 1, 1],
                format: 0x1908,
                kind: 0x1401,
                pixels: Texels::Here(Data(&[1, 2, 3, 4])),
            },
            Command::TexSubImage {
                part: Part::All,
                target: 0x0DE1,
                level: 0,
                at: [0; 3],
                size: [i32::MAX; 3],
                format: 0x1908,
                kind: 0x1401,
                pixels: Texels::InBuffer {
                    offset: u32::MAX,
                    params: PixelStoreParams {
                        alignment: 8,
                        row_length: 2,
                        image_height: 3,
                        skip_pixels: 4,
                        skip_rows: 5,
                        skip_images: i32::MAX,
                    },
                },
            },
            Command::CompressedTexImage {
                target: 0x8C1A,
                level: 1,
                internal_format: 0x83F1,
                size: [4, 4, 2],
                border: 0,
                blocks: Blocks::Here(Data(&[9; 16])),
            },
            Command::CompressedTexSubImage {
                target: 0x8C1A,
                level: 1,
                at: [0, 4, 1],
                size: [4, 4, 1],
                format: 0x83F1,
                blocks: Blocks::InBuffer {
                    offset: 5,
                    size: -8,
                },
            },
            Command::SamplerParameterf {
                sampler: SamplerId(9),
                name: 0x813A,
                value: 0.5,
            },
            Command::VideoRows {
                size: Size::new(4, 2),
                plane: 2,
                row: 0,
                samples: Data(&[128; 2]),
            },
            Command::Video(VideoConversion {
                color_space: YuvColorSpace {
                    matrix: YuvMatrix::Bt601,
                    range: YuvRange::Limited,
                },
                rotation: VideoRotation::Quarter,
                is_flipped: false,
            }),
            Command::TexImage {
                part: Part::All,
                target: 0x0DE1,
                level: 0,
                internal_format: 0x1907,
                size: [2, 4, 1],
                border: 0,
                format: 0x1907,
                kind: 0x1401,
                pixels: Texels::Picture,
            },
        ];
        let mut batch = Vec::new();
        for command in &all {
            push(&mut batch, command).unwrap();
        }
        let read: Result<Vec<_>, _> = commands(&batch).collect();
        assert_eq!(read.unwrap(), all);
        assert_eq!(commands(&[]).next(), None);
    }

    #[test]
    fn nothing_is_read_after_what_is_no_command() {
        let mut batch = Vec::new();
        push(&mut batch, &Command::Flush).unwrap();
        push(&mut batch, &Command::Clear { mask: 1 << 14 }).unwrap();
        let flushed = Some(Ok(Command::Flush));
        // One that ends too early, and a number that no command has.
        let cut = &batch[..batch.len() - 1];
        let unknown = [&batch[..1], &[0x7F], &batch[..1]].concat();
        for bad in [cut, &unknown] {
            let mut read = commands(bad);
            assert_eq!(read.next(), flushed);
            assert_eq!(read.next(), Some(Err(BadCommand)));
            assert_eq!(read.next(), None);
        }
    }

    #[test]
    fn a_message_holds_so_much_and_no_more() {
        // With room for what the command says besides.
        const NEARLY_ALL: usize = MAX_BATCH_BYTES - 64;
        const { assert!(MAX_DATA_BYTES <= NEARLY_ALL) };
        let data = vec![7; MAX_BATCH_BYTES];
        let with = |len| Command::BufferSubData {
            target: u32::MAX,
            offset: i64::MAX,
            data: Data(&data[..len]),
        };
        let mut batch = Vec::new();
        assert_eq!(push(&mut batch, &with(MAX_BATCH_BYTES)), Err(NoRoom));
        assert!(batch.is_empty());
        push(&mut batch, &with(NEARLY_ALL)).unwrap();
        let first = batch.clone();
        let mut flushes = 0;
        while push(&mut batch, &Command::Flush).is_ok() {
            flushes += 1;
        }
        assert_eq!(batch.len(), MAX_BATCH_BYTES);
        assert_eq!(first.len() + flushes, MAX_BATCH_BYTES);
        assert_eq!(push(&mut batch, &with(1)), Err(NoRoom));
        assert_eq!(batch.len(), MAX_BATCH_BYTES, "it is as it was");
        assert_eq!(commands(&batch).filter(Result::is_ok).count(), 1 + flushes);
    }
}
