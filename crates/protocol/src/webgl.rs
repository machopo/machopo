//! WebGL's contexts in the GPU process, as a renderer process uses them
//! (Chromium's `gpu.mojom.CommandBuffer` and `CommandBufferClient`). What a
//! web page calls is a [`Command`], many of which go in one message, by the
//! renderer's channel to the GPU process ([`crate::frame_sink_channel`]), as
//! Firefox's `DispatchCommands` sends them: nobody waits for what it only has
//! done. What it asks is a [`Question`], which the renderer waits for.
//!
//! A web page wrote what the commands say, and one that has taken its renderer
//! over what the messages do. ANGLE checks each number and each name's use; that
//! the bytes are commands, and name what there is, the GPU process does before.
//! What waits there is bounded: a renderer sends no more than there is room for,
//! and one that does is ended.

mod blocks;
mod command;
mod extension;
mod limits;

use gfx::{PredefinedColorSpace, Size, VideoRotation};
use serde::{Deserialize, Serialize};

pub use blocks::{BLOCK_FORMATS, Block, BlockFormats};
pub use command::{BadCommand, Blocks, ClearValues, Command, Commands, Data, NoRoom, Part};
pub use command::{BufferId, FramebufferId, ProgramId, QueryId, RenderbufferId, SamplerId};
pub use command::{PixelStoreParams, Plain, Texels, TextureId, UniformKind, VertexArrayId};
pub use command::{ShaderId, SyncId, TransformFeedbackId};
pub use command::{commands, push};
pub use extension::{Extension, Extensions};
pub use limits::{Limit, Limits, ReadLimits, WebGl2Limits};

use crate::bounded::truncate_utf8_bytes;
use crate::viz::{DecodedPictureId, YuvColorSpace};
use crate::{BoundedBigBuffer, BoundedString, BoundedVec, LocalFrameToken, MaxWireLen};

/// The most bytes of commands in one message: no more than half of
/// [`MAX_BYTES_ON_THE_WAY`], so that there is room for one again before the GPU
/// process is done with all that it has.
pub const MAX_BATCH_BYTES: usize = 8 << 20;

/// The most bytes of a buffer's or a picture's that a command brings along: what is longer
/// is several. In pieces of 8 MiB, a lot of data took more than twice as long as in ones of
/// half a MiB, which stay in the CPU's cache on the way; in smaller ones it took longer
/// again.
pub const MAX_DATA_BYTES: usize = 512 << 10;

/// The most that a context is sent which the GPU process hasn't said it took, as
/// [`on_the_way`] counts: whoever has more waits.
pub const MAX_BYTES_ON_THE_WAY: usize = 2 * MAX_BATCH_BYTES;

/// The most bytes of pixels or of a buffer that a page is told at a time, which waits for as
/// many: more are asked for in several.
pub const MAX_READ_BYTES: usize = 8 << 20;

/// What a message with so many bytes of commands counts for, of what may be on the
/// way: a little more than those, as an empty one isn't free.
pub const fn on_the_way(batch: usize) -> usize {
    batch.saturating_add(64)
}

/// What a picture counts for on the way: no page is more than some pictures ahead of the
/// GPU process, however little it takes to say what is in them.
pub const SHOWN_ON_THE_WAY: usize = MAX_BYTES_ON_THE_WAY / 4;

/// What a task of a page's counts for on the way that shows nothing of what it had drawn
/// ([`WebGlMsg::Submit`]), till the GPU has drawn that: there are more of them to a frame than
/// one, but they may be as much to draw.
pub const TASK_ON_THE_WAY: usize = MAX_BYTES_ON_THE_WAY / 16;

/// What a canvas's picture of `size` counts for on the way ([`WebGlMsg::Canvas`]), till
/// textures can have it: as much as its pixels are, as the GPU process keeps it till then, but
/// no more than what is shown does, and not so little that there are any number of them.
pub fn canvas_on_the_way(size: Size) -> usize {
    let bytes = size.checked_byte_size().unwrap_or(usize::MAX);
    bytes.clamp(MAX_BYTES_ON_THE_WAY / 256, SHOWN_ON_THE_WAY)
}

/// The most contexts that a renderer process has at a time: a page's, and those of a dozen
/// workers. Chromium has no such limit, but for how much each thread draws with.
pub const MAX_CONTEXTS: usize = 64;

/// The most of what compiling or linking said that a page hears.
const MAX_LOG_BYTES: usize = 64 << 10;

/// The most attributes of a program that a page hears of: OpenGL has a driver's
/// limit on them, which is 16 or 32.
const MAX_ATTRIBUTES: usize = 256;

/// The most uniforms of a program that a page hears of: more than there are in any, with four
/// numbers in each of the 4096 rows that ANGLE has at most for either shader.
const MAX_UNIFORMS: usize = 32 << 10;

/// The most blocks of uniforms of a program that a page hears of: ANGLE has at most 60 for
/// both shaders.
const MAX_UNIFORM_BLOCKS: usize = 64;

/// The most outputs that a program's vertex shader writes to buffers: as many numbers as
/// ANGLE has go to one, and to several fewer.
pub const MAX_VARYINGS: usize = 128;

/// How many queries and fences are asked for at a time: if a page awaits more, another
/// question is.
pub const MAX_AWAITED: usize = 1024;

/// The most of a text that a page hears that is neither a name nor what was said of its own
/// source: a shader as the driver takes it is several times as long as that was.
const MAX_TEXT_BYTES: usize = 1 << 20;

/// As long as a name is in a shader: WebGL 2's limit, and WebGL 1's is 256.
pub const MAX_NAME_BYTES: usize = 1024;

/// One of a renderer process's contexts, as that numbers them: never the same
/// number for two.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, MaxWireLen,
)]
pub struct WebGlContextId(pub u64);

/// What one of a renderer process's contexts drew till a moment, for the page to show
/// ([`WebGlMsg::Show`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct WebGlPictureId {
    pub context: WebGlContextId,
    /// The context's own, never the same number for two.
    pub number: u64,
}

/// What a page asked `getContext` for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum WebGlVersion {
    One,
    Two,
}

/// What a context draws on while the page has bound no framebuffer of its own, as the page
/// asked for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct DrawingBufferAttributes {
    /// Else what is under the canvas never shows through.
    pub alpha: bool,
    pub depth: bool,
    pub stencil: bool,
    /// Whether what is drawn is to have smooth edges, if it can: several samples a pixel.
    pub antialias: bool,
    /// Whether the page draws colors that are multiplied by their alpha already.
    pub premultiplied_alpha: bool,
    /// Whether what was shown is there still to be drawn over. Else each picture begins
    /// with nothing.
    pub is_preserved: bool,
}

/// Those of a page that says nothing of them.
impl Default for DrawingBufferAttributes {
    fn default() -> Self {
        Self {
            alpha: true,
            depth: true,
            stencil: false,
            antialias: true,
            premultiplied_alpha: true,
            is_preserved: false,
        }
    }
}

/// The number by which the GPU process asks the browser whether there may be a context
/// ([`VizHostMsg::AsksForWebGl`](crate::viz::VizHostMsg::AsksForWebGl)), and both name the
/// context from then on: no other's in that GPU process, ever.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct WebGlAsk(pub u64);

/// The most contexts that there are in the GPU process, those of all renderer processes and
/// what else waits there: Firefox has 1,000 in all.
pub const MAX_CONTEXTS_IN_ALL: usize = 1024;

/// A renderer process -> the GPU process
/// ([`to_gpu::WEBGL`](crate::frame_sink_channel::to_gpu::WEBGL)): what it has one
/// of its contexts do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct ToWebGl {
    pub context: WebGlContextId,
    pub msg: WebGlMsg,
}

/// What a context is to do, each in its turn. Of one that is
/// [lost](WebGlClientMsg::Lost), all but `Close` do nothing; of one that there never
/// was, or that is closed, they are a bad message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum WebGlMsg {
    /// There is one from now on, that draws on a canvas of `size`, in pixels. It is
    /// asked for what there is to know of it ([`Created`]); if there can't be one, it is
    /// lost. The GPU process asks the browser first ([`WebGlAsk`]): if its site may have
    /// none for now, it is [blocked](WebGlClientMsg::Blocked).
    /// @boundary size=fixed; reply=WebGlClientMsg::Answer; retain=webgl-context; auth=none
    Create {
        version: WebGlVersion,
        size: Size,
        buffer: DrawingBufferAttributes,
        /// The local root whose page it is for, by a dedicated worker of the page's as well;
        /// none if it is for a shared worker, which is no page's.
        local_root: Option<LocalFrameToken>,
    },
    /// [Commands], one after another. No more of them than there is room for
    /// ([`MAX_BYTES_ON_THE_WAY`]).
    ///
    /// [Commands]: Command
    /// @boundary size=bounded(8MiB); reply=WebGlClientMsg::Taken; retain=webgl-context; auth=none
    Commands(BoundedBigBuffer<MAX_BATCH_BYTES>),
    /// A video's picture is what textures get that are made of one ([`Texels::Picture`]) from
    /// now on: one that a decoder of the process's left on the GPU, which the renderer may be
    /// done with once it has said this. If it isn't there any more, they are 0.
    /// @boundary size=fixed; reply=WebGlClientMsg::Taken; retain=webgl-context; auth=none
    Video {
        picture: DecodedPictureId,
        conversion: VideoConversion,
    },
    /// As that, a canvas's picture, of `size`, which the GPU process has: it is told of it by
    /// this number next ([`GpuRasterMsg::ForWebGl`](crate::gpu_raster::GpuRasterMsg::ForWebGl)),
    /// and the context does nothing that comes after till that is drawn. As much is on the way
    /// with it as [`canvas_on_the_way`] says.
    /// @boundary size=fixed; reply=WebGlClientMsg::Taken; retain=webgl-context; auth=none
    Canvas {
        picture: CanvasForWebGl,
        size: Size,
        conversion: CanvasConversion,
    },
    /// What it drew till now is its picture of this number, which the renderer makes a
    /// shared image of
    /// ([`CreateWebGlImage`](crate::viz::CompositorFrameSinkMsg::CreateWebGlImage)). It
    /// goes on with another. As much is on the way with it as
    /// [`SHOWN_ON_THE_WAY`] says.
    /// @boundary size=fixed; reply=WebGlClientMsg::Taken; retain=webgl-context; auth=none
    Show(u64),
    /// As [`Show`](Self::Show), but what it drew stays, to go on with: for other canvases to
    /// be drawn with the picture
    /// ([`GpuRasterMsg::WebGl`](crate::gpu_raster::GpuRasterMsg::WebGl)). As much is on the
    /// way with it, till the GPU has drawn it and Viz is done with it: no frame need wait for
    /// it, and so nothing else holds back who draws.
    /// @boundary size=fixed; reply=WebGlClientMsg::Taken; retain=webgl-context; auth=none
    Copy(u64),
    /// What it drew till now is on its canvas from now on, wherever a page's frame has that
    /// ([`Presenter::WebGl`](crate::viz::Presenter::WebGl)), till the next is: no frame of the
    /// page's says so. For a canvas that another thread draws on than the page's. It goes
    /// on with another picture. As much is on the way as with `Show`, till the GPU has drawn
    /// it: no frame waits for it, and so nothing else holds back who draws.
    /// @boundary size=fixed; reply=WebGlClientMsg::Taken; retain=webgl-context; auth=none
    Present,
    /// The GPU begins with what it was asked for till now: nothing of that is shown yet, or
    /// ever, and so nothing else has it begin, nor holds back who draws. As much is on the way
    /// with it as [`TASK_ON_THE_WAY`] says, till the GPU has done it.
    /// @boundary size=fixed; reply=WebGlClientMsg::Taken; retain=webgl-context; auth=none
    Submit,
    /// It is told the rows of what it [presented](Self::Present) last from this one on, the
    /// uppermost first, once all before is done: as many as go into [`MAX_READ_BYTES`]. From
    /// the first row on, that is the picture there is by then, and from another on, the one
    /// whose rows were told before. Nothing else is read till it was told, whatever it is
    /// asked meanwhile: another thread waits for this.
    /// @boundary size=fixed; reply=WebGlClientMsg::Presented; retain=none; auth=none
    ReadPresented { from: u32 },
    /// It is told once all before it is done. Nothing else is asked till it was.
    /// @boundary size=fixed; reply=WebGlClientMsg::Answer; retain=none; auth=none
    Ask(Question),
    /// Nobody draws with it any more, but what it presented last is still to be seen, and to
    /// be read: all else that it has can go. Nothing else is said but `ReadPresented` and
    /// `Close`.
    Finish,
    /// The renderer has no use for it any more, and hears nothing more of it. Said
    /// once of each, also if it is lost.
    Close,
}

/// How the picture of a video that textures get is made of what a decoder left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct VideoConversion {
    /// What its samples stand for: in a texture they are RGB.
    pub color_space: YuvColorSpace,
    /// It is upright once it is turned by this.
    pub rotation: VideoRotation,
    /// The first row that a texture has is then the picture's last.
    pub is_flipped: bool,
}

/// Which canvas's picture a context waits for: no other of its process's, ever.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub struct CanvasForWebGl(pub u64);

/// How the picture of a canvas that textures get is made of what the canvas has, which is
/// upright, and multiplied by its alpha.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct CanvasConversion {
    /// The first row that a texture has is then the picture's last.
    pub is_flipped: bool,
    /// Its colors are as they are without its alpha.
    pub is_unpremultiplied: bool,
}

/// What a page waits for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum Question {
    /// `getError`: one of the errors since it was asked last.
    Error,
    /// Whole numbers: a truth is 0 or 1, and what is less than 0 may be a larger one without
    /// a sign.
    Integers(Numbers),
    /// Those that may not be whole.
    Floats(Numbers),
    /// `isEnabled`.
    IsEnabled(u32),
    /// How compiling the shader went: that is waited for.
    Compiled(ShaderId),
    /// How linking the program went, and all that a page may ask of it then.
    Linked(ProgramId),
    /// `readPixels`: what the page has bound to be read has them, which may be the canvas.
    Pixels(PixelsOf),
    /// The same of the canvas, whatever the page has bound.
    CanvasPixels(PixelsOf),
    /// Whether the shader is compiled by now, which isn't waited for.
    IsCompiled(ShaderId),
    /// Whether the program is linked by now, neither.
    IsLinked(ProgramId),
    Text(TextOf),
    /// `getFragDataLocation`: one whole number, which of the colors the output of this name
    /// is. Less than 0 if the program has none, or isn't linked.
    FragDataLocation {
        program: ProgramId,
        name: BoundedString<MAX_NAME_BYTES>,
    },
    /// `getBufferSubData`: once the GPU has written them.
    BufferBytes(BytesOf),
    /// Which of them the GPU is done with, which isn't waited for.
    Done(BoundedVec<Awaited, MAX_AWAITED>),
}

/// What the GPU is done with at a time that nobody can say before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum Awaited {
    /// One that was ended: what it counted.
    Query(QueryId),
    Fence(SyncId),
}

/// Which bytes a page asks for, of the buffer that is bound to `target`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct BytesOf {
    pub target: u32,
    pub offset: i64,
    /// How many: no more than [`MAX_READ_BYTES`].
    pub bytes: u32,
}

/// What a page asks for that is a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum TextOf {
    /// Who made the GPU.
    Vendor,
    /// The GPU, and its driver.
    Renderer,
    /// What the shader was made to, for the driver.
    Shader(ShaderId),
}

/// Which pixels a page asks for, and what each is to be as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct PixelsOf {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub format: u32,
    pub kind: u32,
    /// How many bytes those are, one row after another with nothing between them: no more
    /// than [`MAX_READ_BYTES`].
    pub bytes: u32,
}

/// The one or several numbers that a page asks for, most by OpenGL's name for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum Numbers {
    /// `getParameter`'s.
    OfContext { name: u32 },
    /// `getBufferParameter`'s.
    OfBuffer { target: u32, name: u32 },
    /// `getVertexAttrib`'s.
    OfAttribute { index: u32, name: u32 },
    /// `getVertexAttribOffset`'s.
    OffsetOfAttribute { index: u32, name: u32 },
    /// `getUniform`'s.
    OfUniform { program: ProgramId, location: i32 },
    /// The same of one that has no sign.
    OfUnsignedUniform { program: ProgramId, location: i32 },
    /// `getShaderPrecisionFormat`'s: the logarithms of the least and of the greatest that
    /// there are, and how many bits those between have.
    OfPrecision { shader: u32, precision: u32 },
    /// `getSamplerParameter`'s.
    OfSampler { sampler: SamplerId, name: u32 },
    /// `getTexParameter`'s.
    OfTexture { target: u32, name: u32 },
    /// `getRenderbufferParameter`'s.
    OfRenderbuffer { name: u32 },
    /// `getFramebufferAttachmentParameter`'s.
    OfAttachment {
        target: u32,
        attachment: u32,
        name: u32,
    },
    /// `getFramebufferPixelLocalStorageParameterWEBGL`'s. A texture is the number that the
    /// page's renderer has for it, or none if there is none.
    OfPlane { plane: i32, name: u32 },
    /// `checkFramebufferStatus`'.
    StatusOfFramebuffer { target: u32 },
    /// `getInternalformatParameter`'s, of a renderbuffer.
    OfRenderbufferFormat { format: u32, name: u32 },
    /// `getIndexedParameter`'s, of the `index`th of what the name says.
    OfIndexed { name: u32, index: u32 },
    /// `getActiveUniformBlockParameter`'s that change after the program is linked.
    OfUniformBlock {
        program: ProgramId,
        block: u32,
        name: u32,
    },
}

/// The GPU process -> a renderer process
/// ([`to_renderer::WEBGL`](crate::frame_sink_channel::to_renderer::WEBGL)): what one
/// of its contexts tells it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub struct FromWebGl {
    pub context: WebGlContextId,
    pub msg: WebGlClientMsg,
}

/// What a context tells its client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum WebGlClientMsg {
    /// It is done with so much of what was on the way, as [`on_the_way`] counts:
    /// there is room for as much. Not said of every message, but before half of the
    /// room is taken by what it is done with.
    Taken { bytes: u32 },
    /// To the one question that it was asked.
    /// @boundary size=bounded(44MiB); reply=none; retain=none; auth=none
    Answer(Answer),
    /// What it was to read of what it presented last: none if there is nothing there, or
    /// no memory for it.
    /// @boundary size=bounded(8MiB); reply=none; retain=none; auth=none
    Presented(Option<PresentedRows>),
    /// It draws nothing any more, or there never was one: a GPU was reset, or
    /// what it was sent can't be. It says nothing more, and a question that it was
    /// asked has no answer.
    Lost,
    /// As `Lost`, and there never was one: its site has broken the GPU too often of late.
    Blocked,
}

/// Some rows of what a context presented, RGBA of a byte each, with nothing between them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct PresentedRows {
    /// The whole picture's.
    pub size: Size,
    /// Whether the colors are multiplied by their alpha.
    pub is_premultiplied: bool,
    /// What they stand for.
    pub color_space: PredefinedColorSpace,
    pub bytes: BoundedBigBuffer<MAX_READ_BYTES>,
}

/// What a [`Question`] is answered, each by its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub enum Answer {
    /// There is a context now.
    Created(Box<Created>),
    /// One of OpenGL's errors, or `GL_NO_ERROR`.
    Error(u32),
    /// None if there are none of that name, or it is wrong to ask for them.
    Integers(BoundedVec<i32, MAX_NUMBERS>),
    Floats(BoundedVec<f32, MAX_NUMBERS>),
    IsEnabled(bool),
    /// To both, whether it is compiled and whether it is linked.
    IsDone(bool),
    Compiled(Compiled),
    Linked(Linked),
    Pixels(Pixels),
    Text(Text),
    /// As many as were asked for ([`BytesOf::bytes`]): none if the buffer hasn't all of
    /// them, or there is no buffer.
    BufferBytes(Option<BoundedBigBuffer<MAX_READ_BYTES>>),
    /// Of each that was asked for, in their order, what a query counted, and of a fence any
    /// number: none if the GPU isn't done with it.
    Done(BoundedVec<Option<u32>, MAX_AWAITED>),
}

/// The pixels that a page asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct Pixels {
    /// So many columns and rows from the first on are there: the others are outside of what
    /// is drawn to. None if it was wrong to ask.
    pub columns: u32,
    pub rows: u32,
    /// As many as were asked for ([`PixelsOf::bytes`]).
    pub bytes: BoundedBigBuffer<MAX_READ_BYTES>,
}

/// The most numbers that there are of one name: a matrix's.
pub const MAX_NUMBERS: usize = 16;

/// What there is to know of a context that never changes, once it is made.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, MaxWireLen)]
pub struct Created {
    pub limits: Limits,
    /// Of one of WebGL 2's.
    pub webgl_2: Option<WebGl2Limits>,
    /// What a page can have turned on ([`Command::EnableExtension`]).
    pub extensions: Extensions,
    /// A texture of [`Extension::WebglCompressedTextureAstc`] may have more than 8 bits a
    /// color.
    pub has_astc_hdr: bool,
    /// By [`Extension::WebglShaderPixelLocalStorage`], what overlaps in one draw is in order
    /// without a barrier.
    pub has_coherent_planes: bool,
    /// What it draws on has several samples a pixel, as it was asked for: not every GPU
    /// has them.
    pub is_antialiased: bool,
}

/// How compiling a shader went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct Compiled {
    pub is_ok: bool,
    pub log: Log,
}

/// How linking a program went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct Linked {
    pub is_ok: bool,
    /// How looking whether it can be drawn with went, if that was asked for
    /// ([`Command::ValidateProgram`]): `log` is of that then.
    pub is_valid: bool,
    pub log: Log,
    /// What its vertex shader reads of each vertex, in OpenGL's order.
    pub attributes: BoundedVec<ActiveInfo, MAX_ATTRIBUTES>,
    /// The same for all vertices, and there for both shaders.
    pub uniforms: BoundedVec<ActiveInfo, MAX_UNIFORMS>,
    /// Where each of `uniforms` is in its block, if the context is one of WebGL 2's: else
    /// there are none.
    pub places: BoundedVec<UniformPlace, MAX_UNIFORMS>,
    /// Uniforms that are read from buffers, neither in WebGL 1.
    pub blocks: BoundedVec<UniformBlock, MAX_UNIFORM_BLOCKS>,
    /// What its vertex shader writes to buffers, nor these
    /// ([`Command::TransformFeedbackVaryings`]). They have no location.
    pub varyings: BoundedVec<ActiveInfo, MAX_VARYINGS>,
    /// Whether that goes to one, or each to its own.
    pub varyings_mode: u32,
}

/// Where a uniform is in the buffer that its block is read from, in bytes. The numbers are -1
/// if it is in no block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct UniformPlace {
    /// Of an array of blocks, the first.
    pub block: i32,
    pub offset: i32,
    /// From one of an array to the next: 0 if it is none.
    pub array_stride: i32,
    /// From a matrix' column to the next, or from its row: 0 if it is none.
    pub matrix_stride: i32,
    pub is_row_major: bool,
}

/// Uniforms that a program reads from a buffer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct UniformBlock {
    /// Each of an array is one, with its index at the end.
    pub name: BoundedString<MAX_NAME_BYTES>,
    /// How many bytes of the buffer it takes.
    pub size: i32,
    pub in_vertex_shader: bool,
    pub in_fragment_shader: bool,
    /// Which of [`Linked::uniforms`] it has.
    pub uniforms: BoundedVec<u32, MAX_UNIFORMS>,
}

/// One of a program's attributes, uniforms or varyings (`WebGLActiveInfo`, and where it is).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct ActiveInfo {
    /// With `[0]` at its end if it is an array.
    pub name: BoundedString<MAX_NAME_BYTES>,
    /// Its type, by OpenGL's number.
    pub kind: u32,
    /// How many of it there are, if it is an array.
    pub size: i32,
    /// Less than 0 if it is one of OpenGL's own, or none that has one. The others of an array
    /// are behind it.
    pub location: i32,
}

/// The beginning of a text, as much of it as there is room for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct Beginning<const MOST: usize>(BoundedString<MOST>);

/// What a compiler said.
pub type Log = Beginning<MAX_LOG_BYTES>;

/// What a page asked for ([`TextOf`]).
pub type Text = Beginning<MAX_TEXT_BYTES>;

impl<const MOST: usize> Beginning<MOST> {
    pub fn new(said: &str) -> Self {
        let beginning = truncate_utf8_bytes(said, MOST);
        Self(BoundedString::try_new(beginning).unwrap_or_default())
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Else as many as one likes would wait to be done.
    #[test]
    fn a_message_without_commands_counts_too() {
        let most = MAX_BYTES_ON_THE_WAY / on_the_way(0);
        assert!((1..=1 << 20).contains(&most), "{most}");
        assert!(on_the_way(MAX_BATCH_BYTES) < MAX_BYTES_ON_THE_WAY);
    }

    /// As much as the GPU process keeps for it, but that a page may always have some on the way,
    /// and never any number.
    #[test]
    fn a_canvas_counts_for_its_pixels() {
        let of = |width, height| canvas_on_the_way(Size::new(width, height));
        assert_eq!(of(300, 200), 300 * 200 * 4);
        for (width, height) in [(1024, 1024), (8192, 8192), (u32::MAX, u32::MAX)] {
            assert_eq!(of(width, height), SHOWN_ON_THE_WAY);
        }
        const { assert!(SHOWN_ON_THE_WAY * 2 <= MAX_BYTES_ON_THE_WAY) };
        let most = MAX_BYTES_ON_THE_WAY / of(1, 1);
        assert!((16..=1 << 10).contains(&most), "{most}");
        assert_eq!(of(0, 1), of(1, 1));
    }

    #[test]
    fn a_long_log_ends_early() {
        assert_eq!(Log::new("0:1: 'x'").as_str(), "0:1: 'x'");
        let mut said = "e".repeat(MAX_LOG_BYTES);
        assert_eq!(Log::new(&said).as_str(), said);
        said.pop();
        said.push('é');
        assert_eq!(Log::new(&said).as_str(), "e".repeat(MAX_LOG_BYTES - 1));
    }
}
