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

mod command;

use base::numerics::saturated_cast;
use gfx::Size;
use serde::{Deserialize, Serialize};

pub use command::{BadCommand, BufferId, Command, Commands, Data, NoRoom, ProgramId, ShaderId};
pub use command::{commands, push};

use crate::bounded::truncate_utf8_bytes;
use crate::viz::MAX_TEXTURE_SIZE;
use crate::{BoundedBigBuffer, BoundedString, BoundedVec, MaxWireLen};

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

/// What a message with so many bytes of commands counts for, of what may be on the
/// way: a little more than those, as an empty one isn't free.
pub const fn on_the_way(batch: usize) -> usize {
    batch.saturating_add(64)
}

/// What a picture counts for on the way: no page is more than some pictures ahead of the
/// GPU process, however little it takes to say what is in them.
pub const SHOWN_ON_THE_WAY: usize = MAX_BYTES_ON_THE_WAY / 4;

/// The most contexts that a renderer process has at a time.
pub const MAX_CONTEXTS: usize = 32;

/// The most of what compiling or linking said that a page hears.
const MAX_LOG_BYTES: usize = 64 << 10;

/// The most attributes of a program that a page hears of: OpenGL has a driver's
/// limit on them, which is 16 or 32.
const MAX_ATTRIBUTES: usize = 256;

/// As long as a name is in a shader: WebGL 2's limit, and WebGL 1's is 256.
const MAX_NAME_BYTES: usize = 1024;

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
            premultiplied_alpha: true,
            is_preserved: false,
        }
    }
}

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
    /// asked for its [limits](Answer::Created); if there can't be one, it is lost.
    /// @boundary size=fixed; reply=WebGlClientMsg::Answer; retain=webgl-context; auth=none
    Create {
        version: WebGlVersion,
        size: Size,
        buffer: DrawingBufferAttributes,
    },
    /// [Commands], one after another. No more of them than there is room for
    /// ([`MAX_BYTES_ON_THE_WAY`]).
    ///
    /// [Commands]: Command
    /// @boundary size=bounded(8MiB); reply=WebGlClientMsg::Taken; retain=webgl-context; auth=none
    Commands(BoundedBigBuffer<MAX_BATCH_BYTES>),
    /// What it drew till now is its picture of this number, which the renderer makes a
    /// shared image of
    /// ([`CreateWebGlImage`](crate::viz::CompositorFrameSinkMsg::CreateWebGlImage)). It
    /// goes on with another. As much is on the way with it as
    /// [`SHOWN_ON_THE_WAY`] says.
    /// @boundary size=fixed; reply=WebGlClientMsg::Taken; retain=webgl-context; auth=none
    Show(u64),
    /// It is told once all before it is done. Nothing else is asked till it was.
    /// @boundary size=fixed; reply=WebGlClientMsg::Answer; retain=none; auth=none
    Ask(Question),
    /// The renderer has no use for it any more, and hears nothing more of it. Said
    /// once of each, also if it is lost.
    Close,
}

/// What a page waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum Question {
    /// `getError`: one of the errors since it was asked last.
    Error,
    /// How compiling the shader went: that is waited for.
    Compiled(ShaderId),
    /// How linking the program went, and all that a page may ask of it then.
    Linked(ProgramId),
}

/// The GPU process -> a renderer process
/// ([`to_renderer::WEBGL`](crate::frame_sink_channel::to_renderer::WEBGL)): what one
/// of its contexts tells it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct FromWebGl {
    pub context: WebGlContextId,
    pub msg: WebGlClientMsg,
}

/// What a context tells its client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum WebGlClientMsg {
    /// It is done with so much of what was on the way, as [`on_the_way`] counts:
    /// there is room for as much. Not said of every message, but before half of the
    /// room is taken by what it is done with.
    Taken { bytes: u32 },
    /// To the one question that it was asked.
    /// @boundary size=bounded(512KiB); reply=none; retain=none; auth=none
    Answer(Answer),
    /// It draws nothing any more, or there never was one: a GPU was reset, or
    /// what it was sent can't be. It says nothing more, and a question that it was
    /// asked has no answer.
    Lost,
}

/// What a [`Question`] is answered, each by its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum Answer {
    /// There is a context now.
    Created(Limits),
    /// One of OpenGL's errors, or `GL_NO_ERROR`.
    Error(u32),
    Compiled(Compiled),
    Linked(Linked),
}

/// The most pixels that a context draws on: about as many as an 8K monitor has. One that is
/// high or wide may have as many.
const MAX_DRAWING_BUFFER_AREA: f64 = 5760.0 * 5760.0;

/// What there is to know of a context that never changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct Limits {
    pub max_texture_size: i32,
    /// How wide what it draws on is at most, and how high.
    pub max_viewport_dims: [i32; 2],
    /// How many attributes of its vertices a shader may read.
    pub max_vertex_attribs: i32,
}

impl Limits {
    /// How large what it draws on is for a canvas of `canvas`, in pixels: as large, where
    /// that can be, and else smaller, as Chromium has it
    /// (`WebGLRenderingContextBase::Reshape`). Both ends go by it.
    pub fn drawing_buffer(&self, canvas: Size) -> Size {
        let [max_width, max_height] = self.max_viewport_dims.map(|max| {
            let max = u32::try_from(max.min(self.max_texture_size)).unwrap_or(0);
            max.clamp(1, MAX_TEXTURE_SIZE)
        });
        let width = canvas.width.clamp(1, max_width);
        let height = canvas.height.clamp(1, max_height);
        let too_large = f64::from(width) * f64::from(height) / MAX_DRAWING_BUFFER_AREA;
        if too_large <= 1.0 {
            return Size::new(width, height);
        }
        let less = |side: u32| saturated_cast::<u32, f64>(f64::from(side) / too_large.sqrt());
        Size::new(less(width).max(1), less(height).max(1))
    }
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
    pub log: Log,
    /// What its vertex shader reads, in OpenGL's order.
    pub attributes: BoundedVec<Attribute, MAX_ATTRIBUTES>,
}

/// One of a program's attributes (`WebGLActiveInfo`, and where it is).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct Attribute {
    pub name: BoundedString<MAX_NAME_BYTES>,
    /// Its type, by OpenGL's number.
    pub kind: u32,
    /// How many of it there are, if it is an array.
    pub size: i32,
    /// Less than 0 if it is one of OpenGL's own.
    pub location: i32,
}

/// What a compiler said, as much of it as there is room for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct Log(BoundedString<MAX_LOG_BYTES>);

impl Log {
    pub fn new(said: &str) -> Self {
        let beginning = truncate_utf8_bytes(said, MAX_LOG_BYTES);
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

    /// As large as the canvas, but never nothing, longer than there can be, nor so large
    /// that a few take all of the GPU's memory: then its sides keep their proportion.
    #[test]
    fn what_a_canvas_is_drawn_on_has_a_size_that_there_can_be() {
        let limits = |max_texture_size, max_viewport_dims| Limits {
            max_texture_size,
            max_viewport_dims,
            max_vertex_attribs: 16,
        };
        let of = |limits: Limits, width, height| {
            let Size { width, height } = limits.drawing_buffer(Size::new(width, height));
            (width, height)
        };
        let most = MAX_TEXTURE_SIZE;
        let max = i32::try_from(most).unwrap();
        let usual = limits(max, [max; 2]);
        for size in [(300, 150), (1, 1), (7680, 4320), (5760, 5760), (most, 2000)] {
            assert_eq!(of(usual, size.0, size.1), size);
        }
        assert_eq!(of(usual, 0, 0), (1, 1));
        assert_eq!(of(usual, most + 1, 1), (most, 1));
        assert_eq!(of(usual, 1, u32::MAX), (1, most));
        assert_eq!(of(usual, 8192, 8192), (5760, 5760));
        // First as wide as there can be, then smaller either way.
        assert_eq!((most, of(usual, 11520, 5760)), (8192, (6869, 4829)));
        // What the driver has less of counts.
        assert_eq!(of(limits(2048, [4096; 2]), 5000, 5000), (2048, 2048));
        assert_eq!(of(limits(4096, [1000, 500]), 5000, 5000), (1000, 500));
        assert_eq!(of(limits(i32::MAX, [i32::MAX; 2]), u32::MAX, 1), (most, 1));
        assert_eq!(of(limits(-1, [0, 5]), 9, 9), (1, 1));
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
