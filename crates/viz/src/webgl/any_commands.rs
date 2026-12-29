//! A page may call anything in any order, with any numbers: its context goes on, and no
//! other hears of it. The commands are made at random as [`Command`] says it is made, so
//! that one that is new to it is called here too.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use gfx::{Size, VideoRotation};
use gl_angle::{Display, gl};
use protocol::bounded::{BoundedString, BoundedVec};
use protocol::viz::{YuvColorSpace, YuvMatrix, YuvRange};
use protocol::webgl::{
    Answer, Awaited, BufferId, BytesOf, Command, Data, DrawingBufferAttributes, Extension,
    FramebufferId, Numbers, Part, PixelsOf, Plain, ProgramId, QueryId, Question, SamplerId,
    ShaderId, SyncId, Texels, TextOf, TextureId, TransformFeedbackId, VideoConversion,
    WebGlVersion, push,
};
use serde::de::value::U32Deserializer;
use serde::de::{self, Deserialize, DeserializeSeed, IntoDeserializer, Visitor};

use super::context::tests::pixels;
use super::context::{Context, Over};
use super::tests::with_angle;
use crate::wgpu_renderer::{GpuSharedImages, WgpuRenderer, drawing_tests};

/// Pages in a run: each takes some 10 ms. [`SEED`] runs others.
const PAGES: u64 = 60;

/// The first page's number, where other than the first ones are to be had.
const SEED: &str = "MACHOPO_TEST_SEED";

const SIZE: Size = Size::new(32, 16);

/// Numbers that look random and are the same each run (xorshift64*).
struct Random(u64);

impl Random {
    fn of_page(page: u64) -> Self {
        Self(page.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32
    }

    fn below(&mut self, end: usize) -> usize {
        usize::try_from(self.next()).unwrap() % end
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())]
    }
}

/// What the renderer has numbers for, by the numbers' type.
#[derive(Default)]
struct Things {
    there: HashMap<&'static str, Vec<u32>>,
    made: u32,
}

/// Makes a command, field by field.
struct AnyCommand<'a> {
    random: &'a mut Random,
    things: &'a mut Things,
    /// Which of the commands it is, and what the number that is next is of.
    command: &'static str,
    field: &'static str,
}

/// There is nothing yet that it could be of.
#[derive(Debug)]
struct Nothing;

impl fmt::Display for Nothing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("nothing to name")
    }
}

impl std::error::Error for Nothing {}

impl de::Error for Nothing {
    fn custom<T: fmt::Display>(why: T) -> Self {
        panic!("a command of what isn't made here: {why}")
    }
}

/// What can be turned on and off, the scissors more often than the others, and one that a
/// page isn't to have.
const CAPABILITIES: [u32; 15] = [
    gl::GL_SCISSOR_TEST,
    gl::GL_SCISSOR_TEST,
    0x0B44, // culls what faces away
    0x0B71, // the depths
    0x0B90, // the stencils
    0x0BD0, // dithers
    0x0BE2, // blends
    0x8037, // offsets the depths
    0x809E, // samples by alpha
    0x80A0, // samples covered
    0x864F, // clamps the depths
    gl::GL_RASTERIZER_DISCARD,
    0x2A02, // offsets the depths of lines
    0x3000, // cuts off at a distance
    0x92E0, // tells of errors as they are made: WebGL hasn't it
];

/// Functions, operations and ways to blend.
const HOW: [u32; 21] = [
    0, 1, 0x0200, 0x0201, 0x0203, 0x0207, 0x0300, 0x0302, 0x0303, 0x0306, 0x0308, 0x0404, 0x0405,
    0x1E00, 0x1E01, 0x8003, 0x8006, 0x8007, 0x8008, 0x800B, 0x88F9,
];

/// Which way up, how deep, which side of what is drawn, and as lines or filled.
const CLIPPED: [u32; 7] = [0x8CA1, 0x8CA2, 0x935E, 0x935F, 0x0408, 0x1B01, 0x1B02];

/// What there is to ask for, of whole numbers and of others, and some that there isn't.
const NAMES: [u32; 25] = [
    gl::GL_TRANSFORM_FEEDBACK_ACTIVE,
    gl::GL_TRANSFORM_FEEDBACK_PAUSED,
    0x0B21,
    0x0B45,
    0x0B70,
    0x0B73,
    0x0B98,
    0x0BA2,
    0x0C10,
    0x0C22,
    0x0C23,
    0x0D55,
    0x80A9,
    0x8CA6,
    0x84E8,
    0x0B40,
    0x8824,
    0x8825,
    0x84FF,
    0x85B5,
    0x8E1B,
    0x935C,
    0x8E4F,
    0x82FA,
    5,
];

/// What a buffer is bound to: vertices and their indices more often, what WebGL 2 copies from
/// and to, what it has pixels in, what it reads uniforms from, and what it writes vertices to.
const BUFFERS: [u32; 11] = [
    gl::GL_ARRAY_BUFFER,
    gl::GL_ARRAY_BUFFER,
    gl::GL_ARRAY_BUFFER,
    gl::GL_ELEMENT_ARRAY_BUFFER,
    gl::GL_ELEMENT_ARRAY_BUFFER,
    gl::GL_COPY_READ_BUFFER,
    gl::GL_COPY_WRITE_BUFFER,
    gl::GL_PIXEL_PACK_BUFFER,
    gl::GL_PIXEL_UNPACK_BUFFER,
    gl::GL_UNIFORM_BUFFER,
    gl::GL_TRANSFORM_FEEDBACK_BUFFER,
];

/// What a query counts.
const COUNTED: [u32; 4] = [
    gl::GL_ANY_SAMPLES_PASSED,
    gl::GL_ANY_SAMPLES_PASSED,
    gl::GL_ANY_SAMPLES_PASSED_CONSERVATIVE,
    gl::GL_TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN,
];

/// What a texture is bound to, and what of it an image is.
const TEXTURES: [u32; 5] = [
    gl::GL_TEXTURE_2D,
    gl::GL_TEXTURE_2D,
    0x8513,
    gl::GL_TEXTURE_3D,
    gl::GL_TEXTURE_2D_ARRAY,
];
const DEEP: [u32; 2] = [gl::GL_TEXTURE_3D, gl::GL_TEXTURE_2D_ARRAY];
const IMAGES: [u32; 5] = [
    gl::GL_TEXTURE_2D,
    gl::GL_TEXTURE_2D,
    gl::GL_TEXTURE_2D,
    0x8515,
    0x851A,
];

/// `ALPHA` to `LUMINANCE_ALPHA`, those with most colors more often, a depth, one with a
/// stencil, `SRGB_ALPHA`, `RED` and `RGBA_INTEGER`.
const FORMATS: [u32; 13] = [
    gl::GL_ALPHA,
    gl::GL_RGB,
    gl::GL_RGBA,
    gl::GL_RGBA,
    gl::GL_RGBA,
    gl::GL_RGBA,
    0x1909,
    gl::GL_LUMINANCE_ALPHA,
    0x1902,
    0x84F9,
    0x8C42,
    0x1903,
    0x8D99,
];

/// `RGBA8`, `R8`, `RGBA32F`, `RGBA8UI`, `RGB9_E5`, `DEPTH24_STENCIL8`, `RGBA16` and
/// `RGBA8_SNORM`.
const SIZED: [u32; 9] = [
    gl::GL_RGBA8,
    gl::GL_RGBA8,
    0x8229,
    0x8814,
    0x8D7C,
    0x8C3D,
    0x88F0,
    0x805B,
    0x8F97,
];

/// Of blocks, 8 and 16 bytes each.
const BLOCKS: [u32; 6] = [0x83F0, 0x83F1, 0x83F3, 0x8C4C, 0x8DBB, 0x8E8C];

/// What a pixel's colors are each, `5_6_5`, `4_4_4_4` and `5_5_5_1`, floats, depths, and with
/// a sign.
const PIXELS: [u32; 13] = [
    gl::GL_UNSIGNED_BYTE,
    gl::GL_UNSIGNED_BYTE,
    gl::GL_UNSIGNED_BYTE,
    0x8363,
    0x8033,
    0x8034,
    gl::GL_FLOAT,
    0x8D61,
    gl::GL_UNSIGNED_SHORT,
    0x1405,
    0x84FA,
    0x1400,
    0x1402,
];

/// The color's, twice as often as the others.
const ATTACHMENTS: [u32; 6] = [
    gl::GL_COLOR_ATTACHMENT0,
    gl::GL_COLOR_ATTACHMENT0,
    gl::GL_COLOR_ATTACHMENT0 + 1,
    gl::GL_DEPTH_ATTACHMENT,
    gl::GL_STENCIL_ATTACHMENT,
    gl::GL_DEPTH_STENCIL_ATTACHMENT,
];

/// What a framebuffer is bound to, both that is drawn to and is read more often.
const FRAMEBUFFERS: [u32; 5] = [
    gl::GL_FRAMEBUFFER,
    gl::GL_FRAMEBUFFER,
    gl::GL_DRAW_FRAMEBUFFER,
    gl::GL_READ_FRAMEBUFFER,
    5,
];

/// What a renderbuffer is of: `RGBA4`, `RGB565`, `DEPTH_STENCIL`, `RGBA8UI`, `RGBA16`,
/// `RGBA8_SNORM`, `RGB9_E5` and `R11F_G11F_B10F` among them.
const STORED: [u32; 13] = [
    gl::GL_DEPTH_COMPONENT16,
    gl::GL_STENCIL_INDEX8,
    gl::GL_DEPTH24_STENCIL8,
    gl::GL_RGBA8,
    gl::GL_RGBA8,
    0x8056,
    0x8D62,
    0x84F9,
    0x8D7C,
    0x805B,
    0x8F97,
    0x8C3D,
    0x8C3A,
];

/// How a texture is read: its names and what they may be.
const HOW_READ: [u32; 10] = [
    0x2800,
    0x2801,
    gl::GL_TEXTURE_WRAP_S,
    gl::GL_TEXTURE_WRAP_T,
    gl::GL_TEXTURE_MAX_ANISOTROPY_EXT,
    // Across layers, from which level on, till which, as compared, and which of two.
    0x8072,
    0x813C,
    gl::GL_TEXTURE_MAX_LOD,
    0x884C,
    0x90EA,
];
const READ_SO: [i32; 9] = [
    0x2600, 0x2601, 0x2700, 0x2703, 0x2901, 0x812F, 1, 0x884E, 0x1901,
];

const U32S: [u32; 30] = [
    gl::GL_ARRAY_BUFFER,
    gl::GL_ARRAY_BUFFER + 1,
    gl::GL_STATIC_DRAW,
    gl::GL_STATIC_DRAW + 4,
    gl::GL_VERTEX_SHADER,
    gl::GL_FRAGMENT_SHADER,
    gl::GL_FLOAT,
    gl::GL_UNSIGNED_BYTE,
    gl::GL_UNSIGNED_BYTE + 1,
    gl::GL_COLOR_BUFFER_BIT,
    // With the depth's and the stencil's.
    gl::GL_COLOR_BUFFER_BIT | 0x500,
    gl::GL_COLOR_BUFFER_BIT | 1,
    0,
    1,
    2,
    3,
    4,
    5,
    6,
    7,
    8,
    15,
    16,
    17,
    255,
    256,
    0x7FFF_FFFF,
    0x8000_0000,
    u32::MAX - 1,
    u32::MAX,
];

const I32S: [i32; 16] = [
    0,
    1,
    2,
    3,
    4,
    5,
    8,
    12,
    16,
    31,
    255,
    256,
    -1,
    -2,
    i32::MAX,
    i32::MIN,
];

const I64S: [i64; 15] = [
    0,
    1,
    2,
    4,
    7,
    8,
    12,
    16,
    24,
    1000,
    1 << 20,
    i64::MAX - 1,
    i64::MAX,
    -1,
    i64::MIN,
];

const F32S: [f32; 8] = [
    0.,
    1.,
    0.5,
    -1.,
    1e30,
    f32::MIN_POSITIVE,
    f32::NAN,
    f32::INFINITY,
];

/// Of uniforms: those that there may be, and next to them.
const LOCATIONS: [i32; 9] = [0, 1, 2, 3, 4, 5, 6, 9, -1];

/// Those of the triangle's corners, 16 bits each, as bytes.
const INDICES: [u8; 12] = {
    let mut indices = [0; 12];
    let mut at = 0;
    while at < 6 {
        let index = (at as u16 % 3).to_ne_bytes();
        [indices[at * 2], indices[at * 2 + 1]] = index;
        at += 1;
    }
    indices
};

/// Lists of what many draw at once: where each begins, how many corners each has, and how
/// many times over. None has so many that there is no end to it, whichever way they are cut.
const DRAWS: [[i32; 6]; 4] = [
    [0, 0, 3, 3, 1, 2],
    [2, 0, 1, 3, 3, 3],
    [0, 3, 3, 0, 1, 1],
    [0, 1, 3, -1, 2, 1],
];

/// Where a shader's colors go: `COLOR_ATTACHMENT0` and the next, `BACK` and nothing.
const DRAWN_TO: [&[u32]; 6] = [
    &[gl::GL_COLOR_ATTACHMENT0, gl::GL_COLOR_ATTACHMENT0 + 1],
    &[gl::GL_COLOR_ATTACHMENT0],
    &[gl::GL_BACK],
    &[gl::GL_NONE],
    &[],
    &[7; 40],
];

/// What planes begin with, and what is kept of them: all or nothing.
const LOADS: [&[u32]; 6] = [
    &[gl::GL_LOAD_OP_LOAD_ANGLE],
    &[gl::GL_LOAD_OP_ZERO_ANGLE],
    &[gl::GL_LOAD_OP_CLEAR_ANGLE, gl::GL_LOAD_OP_LOAD_ANGLE],
    &[
        gl::GL_LOAD_OP_LOAD_ANGLE,
        gl::GL_LOAD_OP_ZERO_ANGLE,
        gl::GL_LOAD_OP_CLEAR_ANGLE,
    ],
    &[],
    &[7; 40],
];
const STORES: [&[u32]; 5] = [
    &[0x96E6],
    &[0x1100],
    &[0x96E6, 0x1100],
    &[0x96E6; 3],
    &[7; 40],
];
/// `PIXEL_LOCAL_TEXTURE_NAME`, the format, the usage and what a plane is filled with.
const OF_PLANES: [u32; 7] = [0x96E8, 0x96E8, 0x96E7, 0x96EB, 0x96EC, 0x96EE, 5];

/// What of a framebuffer, or of the canvas, needn't be kept.
const NEEDED_NO_MORE: [&[u32]; 7] = [
    &[gl::GL_COLOR_ATTACHMENT0],
    &[gl::GL_DEPTH_ATTACHMENT, gl::GL_STENCIL_ATTACHMENT],
    &[
        gl::GL_DEPTH_STENCIL_ATTACHMENT,
        gl::GL_COLOR_ATTACHMENT0 + 1,
    ],
    &[gl::GL_COLOR],
    &[gl::GL_COLOR, gl::GL_DEPTH, gl::GL_STENCIL],
    &[],
    &[7; 40],
];

/// The corners of a triangle and more, as bytes.
const DATA: [u8; 100] = {
    let corners = [-1f32, -1., 1., -1., -1., 1.];
    let mut data = [7; 100];
    let mut at = 0;
    while at < corners.len() * 4 {
        data[at] = corners[at / 4].to_ne_bytes()[at % 4];
        at += 1;
    }
    data
};

/// With no uniform set it is the triangle as it is.
const VERTEX: &str = "attribute vec2 at; uniform mat2 turn; uniform vec2 by[2];
    void main() { gl_Position = vec4(at + turn * at + by[1], by[0].x, 1.0); }";

/// It adds to a plane, and to a second if it is written so.
const PLANES: &str = "#version 300 es
    #extension GL_ANGLE_shader_pixel_local_storage : require
    precision highp float; layout(binding = 0, rgba8) uniform lowp pixelLocalANGLE sum;
    void main() { pixelLocalStoreANGLE(sum, pixelLocalLoadANGLE(sum) + vec4(0.2)); }";

const SOURCES: [&str; 21] = [
    VERTEX,
    "attribute vec4 at, too; varying vec4 v; void main() { v = too; gl_Position = at; }",
    "precision mediump float; uniform vec4 dye; uniform ivec3 parts; uniform bool is;
     void main() {
         gl_FragColor = vec4(0.0, 0.0, 1.0, 1.0) + dye;
         if (is) gl_FragColor.rgb = vec3(parts);
     }",
    "precision mediump float; uniform struct { sampler2D from; mat3 how; float by[4]; } it;
     void main() { gl_FragColor = texture2D(it.from, it.how[1].xy) * it.by[2]; }",
    "precision mediump float; varying vec4 v; void main() { gl_FragColor = v; }",
    "#version 300 es\nin vec4 at; void main() { gl_Position = at; gl_PointSize = 9.0; }",
    "#version 300 es\nprecision highp float; out vec4 c; void main() { c = vec4(1); }",
    "#version 300 es
     layout(location = 0) in ivec4 at; in uvec4 too; uniform uvec2 by; uniform mat2x4 how;
     flat out uvec4 of;
     void main() { of = too + by.xyxy; gl_Position = vec4(at) + how[1] + float(gl_InstanceID); }",
    PLANES,
    "#version 300 es
     precision highp float; flat in uvec4 of; uniform mat4x3 what;
     layout(location = 0) out vec4 c; layout(location = 1) out uvec4 dye;
     void main() { c = vec4(what[3], 1); dye = of; }",
    "#version 300 es
     precision highp float; uniform Dye { vec4 dye; mat2 way; } all[2];
     layout(std140) uniform More { float by[3]; }; uniform float alone; out vec4 c;
     void main() { c = all[0].dye * by[2] + all[1].way[1].x + alone; }",
    "#extension GL_ANGLE_multi_draw : require
     attribute vec2 at; void main() { gl_Position = vec4(at, float(gl_DrawID), 1.0); }",
    "#extension GL_EXT_draw_buffers : require
     void main() { gl_FragData[0] = vec4(1.0); gl_FragData[1] = vec4(0.5); }",
    "#extension GL_EXT_frag_depth : enable
     #extension GL_OES_standard_derivatives : enable
     precision mediump float; varying vec4 v;
     void main() { gl_FragColor = dFdx(v) + fwidth(v); gl_FragDepthEXT = 0.5; }",
    "#extension GL_EXT_blend_func_extended : require
     void main() { gl_FragColor = vec4(1.0); gl_SecondaryFragColorEXT = vec4(0.5); }",
    "#version 300 es
     #extension GL_ANGLE_clip_cull_distance : require
     #extension GL_NV_shader_noperspective_interpolation : enable
     in vec4 at; noperspective out vec4 v; out highp float gl_ClipDistance[2];
     void main() { gl_Position = v = at; gl_ClipDistance[0] = at.x; gl_ClipDistance[1] = 1.0; }",
    "#version 300 es
     #extension GL_NV_shader_noperspective_interpolation : enable
     precision highp float; noperspective in vec4 v; out vec4 c; void main() { c = v; }",
    "#version 300 es
     #extension GL_OES_sample_variables : require
     #extension GL_OES_shader_multisample_interpolation : require
     #extension GL_EXT_conservative_depth : enable
     precision highp float; sample in vec4 v; out vec4 c; layout(depth_any) out float gl_FragDepth;
     void main() {
         c = interpolateAtOffset(v, gl_SamplePosition) * float(gl_SampleID);
         gl_SampleMask[0] = gl_SampleMaskIn[0]; gl_FragDepth = 0.5;
     }",
    "void main() {",
    "#extension GL_EXT_nothing : require\n\u{1}\\",
    "",
];

/// What a page may call an attribute.
const ATTRIBUTES: [&str; 5] = ["at", "too", "v", "", "a\0t"];

/// Which of its outputs a page has written to buffers: the last has no end.
const WRITTEN: [&[u8]; 7] = [
    b"gl_Position\0",
    b"gl_Position\0",
    b"gl_Position\0of\0",
    b"v\0",
    b"\0\0",
    b"",
    b"v",
];

impl AnyCommand<'_> {
    /// Of `all`, and now and then what no bits rule out.
    fn number<T: Copy>(&mut self, all: &[T], any: impl Fn(u64) -> T) -> T {
        if self.random.one_in(20) {
            return any(self.random.next());
        }
        self.random.of(all)
    }

    fn u32(&mut self) -> u32 {
        // So that most of what it makes draws, though not all.
        let is_right = !self.random.one_in(12);
        let all: &[u32] = match (self.command, self.field) {
            // As wide as there can be, but not as high too: that takes long to clear.
            ("Resize", "width") => return self.random.of(&[0, 1, 7, 32, 100, u32::MAX]),
            ("Resize", "height") => return self.random.of(&[0, 1, 16, 40]),
            // All rows of a plane are its renderer's to have right.
            ("VideoRows", "width") => return 8,
            ("VideoRows", "height") => return self.random.of(&[4, 4, 6]),
            ("VideoRows", "plane") => return self.random.of(&[0, 1, 2]),
            ("VideoRows", _) => return 0,
            // The renderer lets the page have no other.
            (_, "attachment") => return self.random.of(&ATTACHMENTS),
            ("RenderbufferStorage" | "RenderbufferStorageMultisample", "target") => {
                return gl::GL_RENDERBUFFER;
            }
            (command, "target") if command.contains("Framebuffer") => {
                return self.random.of(&FRAMEBUFFERS);
            }
            ("ReadBuffer", _) if is_right => &[
                gl::GL_BACK,
                gl::GL_NONE,
                gl::GL_COLOR_ATTACHMENT0,
                gl::GL_COLOR_ATTACHMENT0 + 1,
            ],
            ("ClearBuffer", "buffer") if is_right => {
                &[gl::GL_COLOR, gl::GL_COLOR, gl::GL_DEPTH, gl::GL_STENCIL]
            }
            ("ClearBufferfi", _) if is_right => &[gl::GL_DEPTH_STENCIL],
            ("BeginQuery" | "EndQuery", _) if is_right => &COUNTED,
            ("BeginTransformFeedback", _) if is_right => &[gl::GL_TRIANGLES, gl::GL_POINTS],
            ("TransformFeedbackVaryings", _) if is_right => {
                &[gl::GL_INTERLEAVED_ATTRIBS, gl::GL_SEPARATE_ATTRIBS]
            }
            ("BlitFramebuffer", "filter") if is_right => &[gl::GL_NEAREST, gl::GL_LINEAR],
            ("ReadPixelsToBuffer", "kind") if is_right => &PIXELS,
            ("BindTexture" | "GenerateMipmap" | "TexParameterf" | "TexParameteri", "target") => {
                return self.random.of(&TEXTURES);
            }
            ("CopyTexImage2D", "target") | (_, "texture_target") => {
                return self.random.of(&IMAGES);
            }
            ("TexStorage2D", "target") => return self.random.of(&[gl::GL_TEXTURE_2D, 0x8513]),
            ("TexStorage3D", "target") => return self.random.of(&DEEP),
            (command, "target") if command.contains("Tex") => {
                return if self.random.one_in(3) {
                    self.random.of(&DEEP)
                } else {
                    self.random.of(&IMAGES)
                };
            }
            ("RenderbufferStorage" | "RenderbufferStorageMultisample", "internal_format")
                if is_right =>
            {
                &STORED
            }
            ("CompressedTexImage" | "CompressedTexSubImage", "format" | "internal_format")
                if is_right =>
            {
                &BLOCKS
            }
            (_, "format" | "internal_format") if is_right => &FORMATS,
            ("TexStorage2D" | "TexStorage3D", "internal_format") if is_right => &SIZED,
            ("TexImage" | "TexSubImage", "kind") if is_right => &PIXELS,
            (_, "unit") if is_right => &[0, 0, 1],
            ("ActiveTexture", "unit") if is_right => &[gl::GL_TEXTURE0, gl::GL_TEXTURE0 + 1],
            (
                "SamplerParameterf" | "SamplerParameteri" | "TexParameterf" | "TexParameteri",
                "name",
            ) if is_right => &HOW_READ,
            // The renderer lets the page have no other.
            ("CreateShader", "kind") => {
                return self
                    .random
                    .of(&[gl::GL_VERTEX_SHADER, gl::GL_FRAGMENT_SHADER]);
            }
            ("VertexAttribPointer", "kind") if is_right => &[gl::GL_FLOAT],
            // `INT` and `UNSIGNED_INT`.
            ("VertexAttribIPointer", "kind") if is_right => &[0x1404, 0x1405],
            // The renderer lets it have 31 bits.
            (_, "offset") if is_right => &[0, 0, 0, 2, 4, 8],
            (_, "offset") => return self.random.of(&[1, 3, 1000, 1 << 20, 0x7FFF_FFFF]),
            (
                "DrawElements" | "DrawElementsInstanced" | "DrawRangeElements" | "MultiDraw",
                "kind",
            ) if is_right => &[
                gl::GL_UNSIGNED_SHORT,
                gl::GL_UNSIGNED_SHORT,
                gl::GL_UNSIGNED_BYTE,
            ],
            ("BindBufferBase" | "BindBufferRange", "target") if is_right => &[
                gl::GL_UNIFORM_BUFFER,
                gl::GL_UNIFORM_BUFFER,
                gl::GL_TRANSFORM_FEEDBACK_BUFFER,
            ],
            (_, "target" | "read_target" | "write_target") if is_right => &BUFFERS,
            // Whether it is without coherency.
            ("PixelLocalTexture", "usage") if is_right => &[0, 0, 1],
            (_, "usage") if is_right => &[gl::GL_STATIC_DRAW],
            (
                "DrawArrays"
                | "DrawArraysInstanced"
                | "DrawElements"
                | "DrawElementsInstanced"
                | "DrawRangeElements"
                | "MultiDraw",
                "mode",
            ) if is_right => &[gl::GL_POINTS, gl::GL_TRIANGLES],
            ("ClipControl" | "PolygonMode", _) if is_right => &CLIPPED,
            // `FIRST_VERTEX_CONVENTION` and the last.
            ("ProvokingVertex", _) if is_right => &[0x8E4D, 0x8E4E],
            ("DisableIndexed" | "EnableIndexed", "capability") if is_right => &[gl::GL_BLEND],
            (_, "divisor") if is_right => &[0, 0, 1, 2],
            ("Clear" | "BlitFramebuffer", "mask") if is_right => {
                &[gl::GL_COLOR_BUFFER_BIT, gl::GL_COLOR_BUFFER_BIT | 0x500]
            }
            (_, "capability") if is_right => &CAPABILITIES,
            (
                "BlendEquation"
                | "BlendEquationIndexed"
                | "BlendEquationSeparate"
                | "BlendEquationSeparateIndexed"
                | "BlendFunc"
                | "BlendFuncIndexed"
                | "BlendFuncSeparate"
                | "BlendFuncSeparateIndexed"
                | "CullFace"
                | "DepthFunc"
                | "FrontFace"
                | "StencilFunc"
                | "StencilFuncSeparate"
                | "StencilMaskSeparate"
                | "StencilOp"
                | "StencilOpSeparate",
                field,
            ) if is_right && !matches!(field, "index" | "mask") => &HOW,
            (_, "index" | "block" | "binding") if is_right => &[0, 1],
            _ => &U32S,
        };
        self.number(all, |any| u32::try_from(any).unwrap())
    }

    fn i32(&mut self) -> i32 {
        match self.field {
            // There is no end to more of them.
            "count" => self
                .random
                .of(&[0, 1, 2, 3, 3, 3, 4, 64, 300, -1, i32::MIN]),
            "instances" => self.random.of(&[0, 1, 1, 2, 5, -1, i32::MIN]),
            "size" if !self.random.one_in(12) => self.random.of(&[1, 2, 3, 4]),
            "location" if !self.random.one_in(12) => self.random.of(&LOCATIONS),
            // No side is so long that all of them take long to clear.
            "width" | "height" if self.command.starts_with("RenderbufferStorage") => {
                self.random.of(&[0, 1, 4, 32, 100, -1, i32::MAX])
            }
            "samples" => self.random.of(&[0, 1, 4, 4, 5, -1, i32::MAX]),
            "width" | "height" if self.command == "ReadPixelsToBuffer" => {
                self.random.of(&[0, 1, 1, 2, 4, 32, -1, i32::MAX])
            }
            "from" | "to" | "area" if !self.random.one_in(12) => {
                self.random.of(&[0, 0, 1, 4, 16, 32, 40, -3])
            }
            "index" | "layer" | "plane" if !self.random.one_in(12) => self.random.of(&[0, 0, 0, 1]),
            "width" if self.command.contains("Tex") => {
                self.random.of(&[0, 1, 2, 4, 4, 4, 32, 100, -1, i32::MAX])
            }
            // One of a texture's three.
            "side" => self
                .random
                .of(&[0, 1, 1, 1, 2, 2, 4, 4, 4, 16, 40, -1, i32::MAX]),
            "depth" => self.random.of(&[0, 1, 2, 4, 40, -1, i32::MAX]),
            "levels" => self.random.of(&[0, 1, 1, 1, 2, 3, 40, -1]),
            "alignment" => self.random.of(&[1, 1, 2, 4, 8, 3]),
            "row_length" | "image_height" => self.random.of(&[0, 0, 0, 1, 4, 5, -1, i32::MAX]),
            "skip_pixels" | "skip_rows" | "skip_images" => {
                self.random.of(&[0, 0, 0, 0, 1, 2, -1, i32::MAX])
            }
            // How many bytes of blocks a buffer has.
            "size" if self.command.contains("Tex") => self.random.of(&[0, 8, 8, 16, 32, -1]),
            "height" if self.command.contains("Tex") => {
                self.random.of(&[0, 1, 1, 2, 2, 16, 100, -1, i32::MAX])
            }
            "level" | "border" if !self.random.one_in(12) => self.random.of(&[0, 0, 0, 0, 1]),
            "at" | "to" | "x" | "y" if self.command.contains("Tex") && !self.random.one_in(12) => {
                self.random.of(&[0, 0, 0, 1, 2])
            }
            // A texture's format, once it is made.
            "internal_format" if !self.random.one_in(12) => self.random.of(&FORMATS).cast_signed(),
            "value" if !self.random.one_in(12) => self.random.of(&READ_SO),
            // Where ANGLE draws with Metal, one so far on that its place in the buffer that
            // vertices are written to isn't one of 32 bits loses the context, in Chrome too.
            "first" if cfg!(target_os = "macos") => self.any_i32().min(1 << 24),
            _ => self.any_i32(),
        }
    }

    fn any_i32(&mut self) -> i32 {
        self.number(&I32S, |any| {
            i32::from_ne_bytes(u32::try_from(any).unwrap().to_ne_bytes())
        })
    }

    fn i64(&mut self) -> i64 {
        match self.field {
            "offset" | "read_offset" | "write_offset" if !self.random.one_in(12) => {
                self.random.of(&[0, 0, 4, 8])
            }
            // No more than some memory, unless it is more than there is.
            _ => self.random.of(&I64S),
        }
    }

    /// A new number of `kind`, one of a thing that is there, or one that is there no more
    /// after this.
    fn id(&mut self, kind: &'static str) -> Result<u32, Nothing> {
        let there = self.things.there.entry(kind).or_default();
        if self.command.starts_with("Create") || self.command == "FenceSync" {
            self.things.made += 1;
            there.push(self.things.made);
            return Ok(self.things.made);
        }
        if there.is_empty() {
            return Err(Nothing);
        }
        let at = self.random.below(there.len());
        Ok(if self.command.starts_with("Delete") {
            there.swap_remove(at)
        } else {
            there[at]
        })
    }
}

macro_rules! no_command_has {
    ($($kind:ident)*) => {
        serde::forward_to_deserialize_any! { $($kind)* }
    };
}

impl<'de> de::Deserializer<'de> for &mut AnyCommand<'_> {
    type Error = Nothing;

    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Nothing> {
        panic!("{}.{} is of a new type", self.command, self.field)
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Nothing> {
        visitor.visit_bool(self.random.one_in(2))
    }

    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Nothing> {
        visitor.visit_u32(self.u32())
    }

    fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Nothing> {
        visitor.visit_i32(self.i32())
    }

    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Nothing> {
        visitor.visit_i64(self.i64())
    }

    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Nothing> {
        visitor.visit_f32(self.random.of(&F32S))
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Nothing> {
        visitor.visit_borrowed_str(match self.field {
            "name" => self.random.of(&ATTRIBUTES),
            _ => self.random.of(&SOURCES),
        })
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Nothing> {
        let len = match self.field {
            "draws" => {
                let all: &[i32] = &DRAWS[self.random.below(DRAWS.len())];
                let some = &all[..self.random.of(&[6, 6, 6, 4, 3, 2, 0])];
                return visitor.visit_borrowed_bytes(bytemuck::cast_slice(some));
            }
            "loads" => {
                let all = self.random.of(&LOADS);
                return visitor.visit_borrowed_bytes(bytemuck::cast_slice(all));
            }
            "stores" => {
                let all = self.random.of(&STORES);
                return visitor.visit_borrowed_bytes(bytemuck::cast_slice(all));
            }
            "buffers" => {
                let all = self.random.of(&DRAWN_TO);
                return visitor.visit_borrowed_bytes(bytemuck::cast_slice(all));
            }
            "attachments" => {
                let all = self.random.of(&NEEDED_NO_MORE);
                return visitor.visit_borrowed_bytes(bytemuck::cast_slice(all));
            }
            "names" => return visitor.visit_borrowed_bytes(self.random.of(&WRITTEN)),
            "blocks" => self.random.of(&[0, 8, 8, 16, 16, 32, 100]),
            // Of uniforms: what each kind has for one, and more.
            "values" => self.random.of(&[0, 1, 4, 8, 12, 16, 32, 36, 48, 64, 100]),
            "pixels" => self.random.of(&[0, 8, 16, 32, 100, 100, 100]),
            // One row of Y, or two of a color.
            "samples" => 8,
            _ => self.random.of(&[0, 1, 12, 24, 24, 100]),
        };
        visitor.visit_borrowed_bytes(&DATA[..len])
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Nothing> {
        // Often the canvas, or little would be drawn on it.
        let none = if self.field == "framebuffer" { 2 } else { 5 };
        if self.random.one_in(none) {
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        kind: &'static str,
        visitor: V,
    ) -> Result<V::Value, Nothing> {
        let id: U32Deserializer<Nothing> = self.id(kind)?.into_deserializer();
        visitor.visit_newtype_struct(id)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        kind: &'static str,
        commands: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Nothing> {
        let one = self.random.of(commands);
        match kind {
            // What a field is: the command is what it was.
            "Part" | "UniformKind" | "Extension" | "YuvMatrix" | "YuvRange" | "VideoRotation" => {
                return visitor.visit_enum(Field(one));
            }
            "Blocks" | "ClearValues" | "Texels" => {
                return visitor.visit_enum(Within { command: self, one });
            }
            _ => {}
        }
        // One of a kind of them, once `Command` said which kind.
        self.command = one;
        visitor.visit_enum(self)
    }

    no_command_has! {
        i8 i16 i128 u8 u16 u64 u128 f64 char string byte_buf unit unit_struct seq
        tuple_struct map identifier ignored_any
    }

    /// What a field has of its own.
    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Nothing> {
        let command = self;
        visitor.visit_seq(Fields { command, fields })
    }

    /// An array.
    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Nothing> {
        if self.field == "size" {
            self.field = "side";
        }
        visitor.visit_seq(Items { command: self, len })
    }
}

struct Items<'a, 'b> {
    command: &'a mut AnyCommand<'b>,
    len: usize,
}

impl<'de> de::SeqAccess<'de> for Items<'_, '_> {
    type Error = Nothing;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Nothing> {
        if self.len == 0 {
            return Ok(None);
        }
        self.len -= 1;
        seed.deserialize(&mut *self.command).map(Some)
    }
}

impl<'de> de::EnumAccess<'de> for &mut AnyCommand<'_> {
    type Error = Nothing;
    type Variant = Self;

    fn variant_seed<V: DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, Self), Nothing> {
        let command: de::value::StrDeserializer<'_, Nothing> = self.command.into_deserializer();
        Ok((seed.deserialize(command)?, self))
    }
}

/// One of the few that a field may be, which has something in it.
struct Within<'a, 'b> {
    command: &'a mut AnyCommand<'b>,
    one: &'static str,
}

impl<'de, 'a, 'b> de::EnumAccess<'de> for Within<'a, 'b> {
    type Error = Nothing;
    type Variant = &'a mut AnyCommand<'b>;

    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant), Nothing> {
        let one: de::value::StrDeserializer<'_, Nothing> = self.one.into_deserializer();
        Ok((seed.deserialize(one)?, self.command))
    }
}

/// One of the few that a field may be.
struct Field(&'static str);

impl<'de> de::EnumAccess<'de> for Field {
    type Error = Nothing;
    type Variant = Self;

    fn variant_seed<V: DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, Self), Nothing> {
        let field: de::value::StrDeserializer<'_, Nothing> = self.0.into_deserializer();
        Ok((seed.deserialize(field)?, self))
    }
}

impl<'de> de::VariantAccess<'de> for Field {
    type Error = Nothing;

    fn unit_variant(self) -> Result<(), Nothing> {
        Ok(())
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, _: T) -> Result<T::Value, Nothing> {
        panic!("{} has something in it", self.0)
    }

    fn tuple_variant<V: Visitor<'de>>(self, _: usize, _: V) -> Result<V::Value, Nothing> {
        panic!("{} has something in it", self.0)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _: &'static [&'static str],
        _: V,
    ) -> Result<V::Value, Nothing> {
        panic!("{} has something in it", self.0)
    }
}

impl<'de> de::VariantAccess<'de> for &mut AnyCommand<'_> {
    type Error = Nothing;

    fn unit_variant(self) -> Result<(), Nothing> {
        Ok(())
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, Nothing> {
        seed.deserialize(self)
    }

    fn tuple_variant<V: Visitor<'de>>(self, _: usize, _: V) -> Result<V::Value, Nothing> {
        panic!("{} has fields without names", self.command)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Nothing> {
        let command = self;
        visitor.visit_seq(Fields { command, fields })
    }
}

struct Fields<'a, 'b> {
    command: &'a mut AnyCommand<'b>,
    fields: &'static [&'static str],
}

impl<'de> de::SeqAccess<'de> for Fields<'_, '_> {
    type Error = Nothing;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Nothing> {
        let Some((field, rest)) = self.fields.split_first() else {
            return Ok(None);
        };
        self.command.field = field;
        self.fields = rest;
        seed.deserialize(&mut *self.command).map(Some)
    }
}

/// What a page has yet to send, and what it called, for a failure to show.
struct Page {
    random: Random,
    things: Things,
    /// Where it draws, and what it reads: none is the canvas.
    bound: [Option<FramebufferId>; 2],
    /// It has drawn from a vertex that is too far for Direct3D.
    went_too_far: bool,
    called: Vec<String>,
}

/// Whether it draws from a vertex that isn't to be had with 32 bits for how far it is, as
/// Direct3D 11 has: the context that asks for one is given up, and no other.
fn goes_too_far(command: &Command<'_>) -> bool {
    let is_far = |first: i32| first > 1 << 20;
    match command {
        // Of each the first, and then the count, and how many instances if they are.
        Command::MultiDraw {
            kind: None,
            is_instanced,
            draws,
            ..
        } => {
            let numbers = draws.as_chunks().0;
            let firsts = numbers.len() / if *is_instanced { 3 } else { 2 };
            let mut firsts = numbers[..firsts].iter();
            firsts.any(|first| is_far(i32::from_ne_bytes(*first)))
        }
        Command::DrawArrays { first, .. } | Command::DrawArraysInstanced { first, .. } => {
            is_far(*first)
        }
        _ => false,
    }
}

impl Page {
    /// A program that draws, and what it reads: first of all, as few that are made at
    /// random draw.
    fn begin(&mut self, version: WebGlVersion) -> Vec<u8> {
        self.things.made = 3;
        // What only WebGL 2's have.
        let one = if version == WebGlVersion::Two {
            [1].as_slice()
        } else {
            &[]
        };
        for (kind, there) in [
            ("BufferId", [1, 2].as_slice()),
            ("ProgramId", &[1]),
            ("QueryId", one),
            ("SyncId", one),
            ("TransformFeedbackId", one),
            ("ShaderId", &[1, 2]),
            ("TextureId", &[1]),
            ("FramebufferId", &[1]),
            ("SamplerId", &[]),
            ("VertexArrayId", &[]),
        ] {
            self.things.there.insert(kind, there.to_vec());
        }
        let (buffer, program) = (BufferId(1), ProgramId(1));
        let (framebuffer, texture) = (FramebufferId(1), TextureId(1));
        let [vertex, fragment] = [ShaderId(1), ShaderId(2)];
        let target = gl::GL_ARRAY_BUFFER;
        let (indices, elements) = (BufferId(2), gl::GL_ELEMENT_ARRAY_BUFFER);
        let shader = |shader, kind, source| {
            [
                Command::CreateShader { shader, kind },
                Command::ShaderSource { shader, source },
                Command::CompileShader { shader },
                Command::AttachShader { program, shader },
            ]
        };
        let mut batch = Vec::new();
        // Half of the pages have most of what there is to have.
        if self.random.one_in(2) {
            for extension in Extension::ALL.iter().copied() {
                if !self.random.one_in(4) {
                    push(&mut batch, &Command::EnableExtension(extension)).unwrap();
                    self.called.push(format!("{extension:?}"));
                }
            }
        }
        // The triangles may be written to a buffer, too, for a while.
        let (written, target_of_written) = (BufferId(3), gl::GL_TRANSFORM_FEEDBACK_BUFFER);
        let feedback = [
            Command::TransformFeedbackVaryings {
                program,
                names: Data(WRITTEN[0]),
                mode: gl::GL_INTERLEAVED_ATTRIBS,
            },
            Command::CreateBuffer { buffer: written },
            Command::BindBufferBase {
                target: target_of_written,
                index: 0,
                buffer: Some(written),
            },
            Command::BufferData {
                target: target_of_written,
                size: 1 << 14,
                usage: gl::GL_STATIC_DRAW,
            },
            Command::CreateTransformFeedback {
                feedback: TransformFeedbackId(1),
            },
            Command::FenceSync { fence: SyncId(1) },
            Command::CreateQuery { query: QueryId(1) },
        ];
        let begun = [
            Command::BeginQuery {
                target: self.random.of(&COUNTED),
                query: QueryId(1),
            },
            Command::BeginTransformFeedback {
                mode: gl::GL_TRIANGLES,
            },
        ];
        let is_begun = !one.is_empty() && self.random.one_in(2);
        // Or a page has just begun to draw to planes.
        let has_planes = !one.is_empty() && !is_begun && self.random.one_in(2);
        let (planes, plane, adds) = (FramebufferId(2), TextureId(2), ProgramId(2));
        let [corners, adding] = [ShaderId(3), ShaderId(4)];
        let shader_of_planes = |shader, kind, source| {
            [
                Command::CreateShader { shader, kind },
                Command::ShaderSource { shader, source },
                Command::CompileShader { shader },
                Command::AttachShader {
                    program: adds,
                    shader,
                },
            ]
        };
        let on_planes = [
            [
                Command::EnableExtension(Extension::WebglShaderPixelLocalStorage),
                Command::CreateProgram { program: adds },
            ]
            .as_slice(),
            &shader_of_planes(
                corners,
                gl::GL_VERTEX_SHADER,
                "#version 300 es\nin vec4 at; void main() { gl_Position = at; }",
            ),
            &shader_of_planes(adding, gl::GL_FRAGMENT_SHADER, PLANES),
            &[
                Command::LinkProgram { program: adds },
                Command::UseProgram {
                    program: Some(adds),
                },
                Command::CreateTexture { texture: plane },
                Command::BindTexture {
                    target: gl::GL_TEXTURE_2D,
                    texture: Some(plane),
                },
                Command::Plain(Plain::TexStorage2D {
                    target: gl::GL_TEXTURE_2D,
                    levels: 1,
                    internal_format: gl::GL_RGBA8,
                    width: 8,
                    height: 8,
                }),
                Command::CreateFramebuffer {
                    framebuffer: planes,
                },
                Command::BindFramebuffer {
                    target: gl::GL_FRAMEBUFFER,
                    framebuffer: Some(planes),
                },
                Command::PixelLocalTexture {
                    plane: 0,
                    texture: Some(plane),
                    level: 0,
                    layer: 0,
                    usage: 0,
                },
                Command::Plain(Plain::Disable {
                    capability: gl::GL_DITHER,
                }),
                Command::BeginPixelLocalStorage {
                    loads: Data(bytemuck::cast_slice(LOADS[1])),
                },
                TRIANGLE,
            ],
        ]
        .concat();
        if has_planes {
            self.bound = [Some(planes); 2];
            for (kind, more) in [
                ("ProgramId", [2].as_slice()),
                ("ShaderId", &[3, 4]),
                ("TextureId", &[2]),
                ("FramebufferId", &[2]),
            ] {
                let there = self.things.there.get_mut(kind).unwrap();
                there.extend_from_slice(more);
            }
            self.things.made = 4;
        }
        let commands = [
            [Command::CreateProgram { program }].as_slice(),
            &shader(vertex, gl::GL_VERTEX_SHADER, VERTEX),
            &shader(fragment, gl::GL_FRAGMENT_SHADER, SOURCES[2]),
            if one.is_empty() { &[] } else { &feedback },
            &[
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
                    data: Data(&DATA[..24]),
                    usage: gl::GL_STATIC_DRAW,
                },
                Command::CreateBuffer { buffer: indices },
                Command::BindBuffer {
                    target: elements,
                    buffer: Some(indices),
                },
                Command::BufferDataFrom {
                    target: elements,
                    data: Data(&INDICES),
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
                Command::Plain(Plain::EnableVertexAttribArray { index: 0 }),
                TRIANGLE,
            ],
            // And one that draws to a texture.
            &[
                Command::CreateTexture { texture },
                Command::BindTexture {
                    target: gl::GL_TEXTURE_2D,
                    texture: Some(texture),
                },
                Command::TexImage {
                    part: Part::All,
                    target: gl::GL_TEXTURE_2D,
                    level: 0,
                    internal_format: gl::GL_RGBA.cast_signed(),
                    size: [4, 4, 1],
                    border: 0,
                    format: gl::GL_RGBA,
                    kind: gl::GL_UNSIGNED_BYTE,
                    pixels: Texels::Here(Data(&DATA[..64])),
                },
                Command::CreateFramebuffer { framebuffer },
                Command::BindFramebuffer {
                    target: gl::GL_FRAMEBUFFER,
                    framebuffer: Some(framebuffer),
                },
                Command::FramebufferTexture2D {
                    target: gl::GL_FRAMEBUFFER,
                    attachment: gl::GL_COLOR_ATTACHMENT0,
                    texture_target: gl::GL_TEXTURE_2D,
                    texture: Some(texture),
                    level: 0,
                },
                TRIANGLE,
                Command::BindFramebuffer {
                    target: gl::GL_FRAMEBUFFER,
                    framebuffer: None,
                },
            ],
            // And a video, for some of its textures.
            &[
                Command::VideoRows {
                    size: Size::new(8, 4),
                    plane: 0,
                    row: 0,
                    samples: Data(&DATA[..32]),
                },
                Command::Video(VideoConversion {
                    color_space: YuvColorSpace {
                        matrix: YuvMatrix::Bt709,
                        range: YuvRange::Limited,
                    },
                    rotation: VideoRotation::None,
                    is_flipped: false,
                }),
            ],
            if is_begun { &begun } else { &[] },
            if has_planes { &on_planes } else { &[] },
        ]
        .concat();
        for command in &commands {
            push(&mut batch, command).unwrap();
        }
        batch
    }

    /// Some commands more: often so few that none is wrong.
    fn batch(&mut self) -> Vec<u8> {
        let mut batch = Vec::new();
        for _ in 0..self.random.of(&[1, 1, 3, 30]) {
            let mut any = AnyCommand {
                random: &mut self.random,
                things: &mut self.things,
                command: "",
                field: "",
            };
            let Ok(command) = Command::deserialize(&mut any) else {
                continue;
            };
            match command {
                Command::BindFramebuffer {
                    target,
                    framebuffer,
                } => match target {
                    gl::GL_FRAMEBUFFER => self.bound = [framebuffer; 2],
                    gl::GL_DRAW_FRAMEBUFFER => self.bound[0] = framebuffer,
                    gl::GL_READ_FRAMEBUFFER => self.bound[1] = framebuffer,
                    _ => {}
                },
                Command::DeleteFramebuffer { framebuffer } => {
                    for bound in &mut self.bound {
                        bound.take_if(|bound| *bound == framebuffer);
                    }
                }
                // The renderer has none of the canvas changed.
                Command::FramebufferRenderbuffer { target, .. }
                | Command::FramebufferTexture2D { target, .. }
                | Command::FramebufferTextureLayer { target, .. }
                    if self.bound[usize::from(target == gl::GL_READ_FRAMEBUFFER)].is_none() =>
                {
                    continue;
                }
                Command::BeginPixelLocalStorage { .. }
                | Command::EndPixelLocalStorage { .. }
                | Command::PixelLocalClearValue { .. }
                | Command::PixelLocalStorageBarrier
                | Command::PixelLocalTexture { .. }
                    if self.bound[0].is_none() =>
                {
                    continue;
                }
                _ => {}
            }
            push(&mut batch, &command).unwrap();
            self.went_too_far |= cfg!(windows) && goes_too_far(&command);
            self.called.push(format!("{command:?}"));
        }
        batch
    }

    /// Something to ask, if it isn't of what there isn't.
    fn question(&mut self) -> Question {
        let shaders = &self.things.there["ShaderId"];
        let programs = &self.things.there["ProgramId"];
        let queries = &self.things.there["QueryId"];
        let fences = &self.things.there["SyncId"];
        match self.random.below(11) {
            0 if !shaders.is_empty() => Question::Compiled(ShaderId(self.random.of(shaders))),
            1 if !programs.is_empty() => Question::Linked(ProgramId(self.random.of(programs))),
            2 => Question::IsEnabled(self.random.of(&CAPABILITIES)),
            3 => Question::Integers(self.numbers()),
            4 => Question::Floats(self.numbers()),
            5 => {
                let which = PixelsOf {
                    x: self.random.of(&[0, 0, 1, 31, -1, i32::MAX]),
                    y: self.random.of(&[0, 0, 1, 15, -1, i32::MIN]),
                    width: self.random.of(&[0, 1, 4, 32, 40, -1, i32::MAX]),
                    height: self.random.of(&[0, 1, 4, 16, 20, -1, i32::MAX]),
                    format: self.random.of(&FORMATS),
                    kind: self.random.of(&PIXELS),
                    bytes: self.random.of(&[0, 3, 64, 2048, 3200]),
                };
                if self.random.one_in(3) {
                    Question::CanvasPixels(which)
                } else {
                    Question::Pixels(which)
                }
            }
            6 if !shaders.is_empty() => {
                let shader = ShaderId(self.random.of(shaders));
                match self.random.below(3) {
                    0 => Question::Text(TextOf::Shader(shader)),
                    1 => Question::IsCompiled(shader),
                    _ => Question::Text(TextOf::Renderer),
                }
            }
            7 if !programs.is_empty() => {
                let program = ProgramId(self.random.of(programs));
                if self.random.one_in(2) {
                    return Question::IsLinked(program);
                }
                let name = self.random.of(&["c", "dye", "", "gl_FragColor", "c\0"]);
                let name = BoundedString::try_new(name.to_owned()).unwrap();
                Question::FragDataLocation { program, name }
            }
            8 => Question::BufferBytes(BytesOf {
                target: self.random.of(&BUFFERS),
                offset: self.random.of(&[0, 0, 4, 16, -1, i64::MAX]),
                bytes: self.random.of(&[0, 1, 4, 12, 24, 100, 1 << 20]),
            }),
            // The renderer asks of those alone that are ended.
            9 => {
                let queries = queries.iter().map(|query| Awaited::Query(QueryId(*query)));
                let fences = fences.iter().map(|fence| Awaited::Fence(SyncId(*fence)));
                let all: Vec<_> = queries.chain(fences).collect();
                Question::Done(BoundedVec::try_new(all).unwrap())
            }
            _ => Question::Error,
        }
    }

    fn numbers(&mut self) -> Numbers {
        let programs = &self.things.there["ProgramId"];
        let samplers = &self.things.there["SamplerId"];
        let index = self.random.of(&[0, 0, 1, 15, 16, u32::MAX]);
        match self.random.below(15) {
            0 => Numbers::OfBuffer {
                target: self.random.of(&BUFFERS),
                name: self
                    .random
                    .of(&[gl::GL_BUFFER_SIZE, gl::GL_BUFFER_USAGE, 5]),
            },
            1 => Numbers::OfAttribute {
                index,
                name: self.random.of(&[
                    gl::GL_CURRENT_VERTEX_ATTRIB,
                    gl::GL_VERTEX_ATTRIB_ARRAY_ENABLED,
                    gl::GL_VERTEX_ATTRIB_ARRAY_STRIDE,
                    gl::GL_VERTEX_ATTRIB_ARRAY_POINTER,
                    5,
                ]),
            },
            2 => Numbers::OffsetOfAttribute {
                index,
                name: self.random.of(&[
                    gl::GL_VERTEX_ATTRIB_ARRAY_POINTER,
                    gl::GL_VERTEX_ATTRIB_ARRAY_STRIDE,
                ]),
            },
            3 if !programs.is_empty() => {
                let program = ProgramId(self.random.of(programs));
                let location = self.random.of(&LOCATIONS);
                if self.random.one_in(2) {
                    Numbers::OfUniform { program, location }
                } else {
                    Numbers::OfUnsignedUniform { program, location }
                }
            }
            10 => Numbers::OfIndexed {
                name: self.random.of(&[
                    gl::GL_UNIFORM_BUFFER_START,
                    gl::GL_UNIFORM_BUFFER_SIZE,
                    // Where what a vertex shader writes begins, and how much that may be.
                    0x8C84,
                    0x8C85,
                    5,
                ]),
                index,
            },
            11 if !programs.is_empty() => Numbers::OfUniformBlock {
                program: ProgramId(self.random.of(programs)),
                block: index,
                name: self.random.of(&[gl::GL_UNIFORM_BLOCK_BINDING, 5]),
            },
            12 if !samplers.is_empty() => Numbers::OfSampler {
                sampler: SamplerId(self.random.of(samplers)),
                name: self.random.of(&HOW_READ),
            },
            // The renderer lets the page have no others.
            4 => Numbers::OfPrecision {
                shader: self
                    .random
                    .of(&[gl::GL_VERTEX_SHADER, gl::GL_FRAGMENT_SHADER]),
                precision: self.random.of(&[gl::GL_HIGH_FLOAT, gl::GL_LOW_INT]),
            },
            5 => Numbers::OfTexture {
                target: self.random.of(&TEXTURES),
                name: self.random.of(&HOW_READ),
            },
            6 => Numbers::OfRenderbuffer {
                name: self.random.of(&[gl::GL_RENDERBUFFER_WIDTH, 0x8D50, 5]),
            },
            7 => Numbers::OfAttachment {
                target: self.random.of(&FRAMEBUFFERS),
                attachment: self.random.of(&ATTACHMENTS),
                // The object's type, the texture's level and side.
                name: self.random.of(&[0x8CD0, 0x8CD2, 0x8CD3, 5]),
            },
            8 => Numbers::StatusOfFramebuffer {
                target: self.random.of(&FRAMEBUFFERS),
            },
            14 => Numbers::OfPlane {
                plane: self.random.of(&[0, 0, 1, -1, i32::MAX]),
                name: self.random.of(&OF_PLANES),
            },
            13 => Numbers::OfRenderbufferFormat {
                format: self.random.of(&STORED),
                name: self
                    .random
                    .of(&[gl::GL_NUM_SAMPLE_COUNTS, gl::GL_SAMPLES, 5]),
            },
            _ => Numbers::OfContext {
                name: self.random.of(&NAMES),
            },
        }
    }

    /// Bytes that are commands no more, most of them.
    fn broken(&mut self, version: WebGlVersion) -> Vec<u8> {
        let mut batch = [self.begin(version), self.batch()].concat();
        for _ in 0..=self.random.below(3) {
            let at = self.random.below(batch.len());
            batch[at] = u8::try_from(self.random.below(256)).unwrap();
        }
        batch.truncate(batch.len() - self.random.below(2));
        batch
    }
}

const CLEAR: Command<'_> = Command::Clear {
    mask: gl::GL_COLOR_BUFFER_BIT,
};
const TRIANGLE: Command<'_> = Command::DrawArrays {
    mode: gl::GL_TRIANGLES,
    first: 0,
    count: 3,
};

/// What `context` has after it draws its triangle again, on nothing.
fn drawn_again(display: &mut Display, context: &mut Context) -> Vec<[u8; 4]> {
    let mut after = |command| {
        let mut batch = Vec::new();
        push(&mut batch, command).unwrap();
        assert_eq!(context.run(display, &batch), Ok(()));
        pixels(display, context)
    };
    let cleared = after(&CLEAR);
    assert!(
        cleared.iter().all(|pixel| *pixel == [0; 4]),
        "it is cleared"
    );
    after(&TRIANGLE)
}

fn version_of(page: u64) -> WebGlVersion {
    if page.is_multiple_of(2) {
        WebGlVersion::One
    } else {
        WebGlVersion::Two
    }
}

fn new_context(display: &mut Display, images: &Arc<GpuSharedImages>, page: u64) -> Context {
    let buffer = DrawingBufferAttributes {
        alpha: !page.is_multiple_of(3),
        depth: page.is_multiple_of(4),
        stencil: page % 8 > 5,
        // The page beside the others is the first, whose pixels are read.
        antialias: page.is_multiple_of(2),
        premultiplied_alpha: !page.is_multiple_of(5),
        is_preserved: page.is_multiple_of(7),
    };
    let version = version_of(page);
    let made = Context::new(display, Arc::clone(images), version, SIZE, buffer, u64::MAX);
    made.map_err(|over| format!("{over:?}")).unwrap().0
}

/// What a page did, up to `end`.
fn story(page: u64, called: &[String], end: &Over) -> String {
    let last = called.len().saturating_sub(60);
    format!("page {page}: {end:?} after\n{}", called[last..].join("\n"))
}

#[test]
fn a_page_calls_anything_and_only_it_hears_of_it() {
    let first = std::env::var(SEED).map_or(0, |seed| seed.parse().unwrap());
    let _gpu = drawing_tests::gpu();
    let images = GpuSharedImages::new();
    let _renderer = WgpuRenderer::offscreen(SIZE, Arc::clone(&images)).unwrap();
    with_angle(move |display| {
        // With another page beside them all.
        let mut other = new_context(display, &images, 1);
        let mut others = Page {
            random: Random::of_page(0),
            things: Things::default(),
            bound: [None; 2],
            went_too_far: false,
            called: Vec::new(),
        };
        // As one of WebGL 1's: none is written to a buffer.
        let begin = others.begin(WebGlVersion::One);
        assert_eq!(other.run(display, &begin), Ok(()));
        let triangle = drawn_again(display, &mut other);
        assert!(triangle.contains(&[0, 0, 255, 255]) && triangle.contains(&[0; 4]));
        for page in first..first + PAGES {
            let mut context = new_context(display, &images, page);
            let mut calls = Page {
                random: Random::of_page(page),
                things: Things::default(),
                bound: [None; 2],
                went_too_far: false,
                called: Vec::new(),
            };
            let begin = calls.begin(version_of(page));
            assert_eq!(context.run(display, &begin), Ok(()));
            // So that there is something for the others to be about.
            let error = context.answer(display, Question::Error);
            assert_eq!(error, Ok(Answer::Error(0)), "{:?}", calls.called);
            // Some have little memory left, which they never have more than.
            let is_short = page % 5 == 4;
            let room = if is_short {
                context.bytes() + 5000
            } else {
                // Direct3D has room for one buffer or texture of that much, and ANGLE gives up
                // the context that asks for more than there is.
                context.bytes() + (128 << 20)
            };
            context.has_room(room);
            for _ in 0..24 {
                let batch = calls.batch();
                let ran = context.run(display, &batch);
                assert!(context.bytes() <= room, "{:?}", calls.called);
                match ran {
                    Err(Over::Lost(why)) if why.starts_with("its canvas has") => break,
                    Err(Over::GivenUp(_) | Over::Lost(_)) if calls.went_too_far => break,
                    ran => {
                        ran.unwrap_or_else(|over| panic!("{}", story(page, &calls.called, &over)))
                    }
                }
                let question = calls.question();
                let answer = context.answer(display, question);
                let answer =
                    answer.unwrap_or_else(|over| panic!("{}", story(page, &calls.called, &over)));
                if let Answer::Error(error) = answer {
                    // `GL_INVALID_ENUM` to `GL_INVALID_FRAMEBUFFER_OPERATION`.
                    assert!(matches!(error, 0 | 0x500..=0x506), "{error:#x}");
                }
                if calls.random.one_in(3) {
                    let shown = context.show(display);
                    let shown = shown
                        .unwrap_or_else(|over| panic!("{}", story(page, &calls.called, &over)));
                    assert!(shown.is_some());
                }
            }
            // What is no command may end it, and nothing else.
            let _ = context.run(display, &calls.broken(version_of(page)));
            assert!(drawn_again(display, &mut other) == triangle, "page {page}");
        }
    });
}
