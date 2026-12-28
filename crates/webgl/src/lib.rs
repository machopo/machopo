//! A WebGL context as its page has it, apart from any DOM (Blink's
//! `WebGLRenderingContextBase`; the DOM's GC objects keep it, as they keep a `canvas`
//! crate's 2D context's data): what is drawn is drawn in the GPU process, by commands
//! that are gathered here and go there many at a time.
//!
//! ANGLE checks most of what a page calls, in the GPU process. What is checked here is
//! what it can't know: whose object an argument is, and whether the page deleted it; and
//! what decides which objects are bound, as those are kept here ([`object`]). So there
//! are errors of both, and `getError` gives those of here first.

#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        clippy::cast_sign_loss,
        reason = "tests"
    )
)]

mod blocks;
mod extension;
mod framebuffer;
pub mod gl;
mod loss;
pub mod object;
mod parameter;
mod pixels;
mod program;
mod texture;
mod vertex_array;

use std::collections::BTreeMap;
use std::sync::Arc;

use base::SequenceNumber;
use gfx::Size;
use protocol::BoundedBigBuffer;
pub use protocol::plain_webgl_functions;
pub use protocol::webgl::{
    ActiveInfo, Answer, Command, Compiled, Created, DrawingBufferAttributes, Extension, Extensions,
    Limits, Linked, Plain, Question, UniformKind, WebGl2Limits, WebGlPictureId, WebGlVersion,
};
use protocol::webgl::{Data, FramebufferId, MAX_BATCH_BYTES, MAX_DATA_BYTES, RenderbufferId, push};

use crate::extension::Has;
pub use crate::extension::List;
pub use crate::framebuffer::{Area, ReadPixels};
pub use crate::loss::Loss;
use crate::loss::Lost;
use crate::object::LetGo;
use crate::parameter::Kind;
pub use crate::parameter::{Parameter, ShaderPrecision};
pub use crate::pixels::ArrayKind;
pub use crate::program::Slice;
pub use crate::texture::{Array, Image, Source, Unpack};
use crate::texture::{PixelStore, Units};

/// So many bytes of commands go at once, though the page goes on drawing: the GPU process
/// draws those meanwhile. What most pages draw in a frame is less, and goes in one message.
const SEND_AT: usize = 64 << 10;

/// The context in the GPU process that a page's is the near end of. It may be lost at any
/// time: what it is told goes nowhere then, and what it is asked has no answer.
pub trait Gpu: Send {
    /// Does commands, one after another, once those before are done.
    fn run(&self, batch: BoundedBigBuffer<MAX_BATCH_BYTES>);
    /// What it drew till now, for the page to show: it is drawn some time later. The
    /// context goes on with another picture.
    fn show(&self) -> Option<WebGlPictureId>;
    /// What it answers, once all before is done.
    fn ask(&self, question: Question) -> Option<Answer>;
    /// Why it is lost, once it is.
    fn loss(&self) -> Option<Loss>;
}

/// What a page asked for as it got its context, as far as there is that
/// (`WebGLContextAttributes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "WebGL's dictionary")]
pub struct Attributes {
    pub alpha: bool,
    pub depth: bool,
    pub stencil: bool,
    pub antialias: bool,
    pub premultiplied_alpha: bool,
    pub preserve_drawing_buffer: bool,
    pub power_preference: PowerPreference,
    pub fail_if_major_performance_caveat: bool,
    pub desynchronized: bool,
}

impl Attributes {
    /// What the GPU process is to know of them.
    pub fn drawing_buffer(&self) -> DrawingBufferAttributes {
        DrawingBufferAttributes {
            alpha: self.alpha,
            depth: self.depth,
            stencil: self.stencil,
            antialias: self.antialias,
            premultiplied_alpha: self.premultiplied_alpha,
            is_preserved: self.preserve_drawing_buffer,
        }
    }
}

/// `WebGLPowerPreference`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PowerPreference {
    #[default]
    Default,
    LowPower,
    HighPerformance,
}

/// What a page asks for that wants a context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wanted {
    pub version: WebGlVersion,
    /// Its canvas's.
    pub size: Size,
    pub buffer: DrawingBufferAttributes,
    /// If there are too many, the one that wasn't used for longest is lost for it. Else
    /// there can't be another, and whose it would be is told once there may be.
    pub may_take_place: bool,
}

/// Why there can't be one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoContext {
    /// Nothing draws WebGL.
    NoGpu,
    /// This one wasn't made, though others may be.
    Failed,
}

impl NoContext {
    /// For the page's author (`webglcontextcreationerror`'s `statusMessage`).
    pub fn message(self) -> &'static str {
        match self {
            Self::NoGpu => "WebGL is disabled, or there is no GPU that can draw it.",
            Self::Failed => "Could not create a WebGL context.",
        }
    }
}

/// A page's context.
pub struct Context {
    /// None once it is lost, till there is another.
    gpu: Result<Box<dyn Gpu>, Lost>,
    version: WebGlVersion,
    limits: Limits,
    /// Of WebGL 2's.
    limits_2: Option<WebGl2Limits>,
    attributes: Attributes,
    /// Of what it draws on, in pixels.
    size: Size,
    /// What the page called since the last were sent.
    batch: Vec<u8>,
    /// Its errors that the GPU process doesn't know of, each once, in the order they came.
    errors: Vec<u32>,
    /// Its objects are numbered here, so that a page needn't wait for a new one.
    numbers: SequenceNumber<u32>,
    /// Of the times that programs were linked.
    links: SequenceNumber<u32>,
    let_go: Arc<LetGo>,
    units: Units,
    /// What the page draws to, and none is its canvas.
    framebuffer: Option<FramebufferId>,
    renderbuffer: Option<RenderbufferId>,
    pixel_store: PixelStore,
    /// Of the attributes that no buffer is read for, those that were set to whole numbers
    /// last, by whether these have a sign.
    whole_attributes: BTreeMap<u32, bool>,
    extensions: Has,
    /// How many colors a framebuffer can have, once a page asked for more than one.
    color_attachments: Option<u32>,
}

impl Context {
    /// That of a canvas of the size `canvas`, which was made as `created` says for a page
    /// that asked for `attributes`.
    pub fn new(
        gpu: Box<dyn Gpu>,
        version: WebGlVersion,
        created: Created,
        attributes: Attributes,
        canvas: Size,
    ) -> Self {
        let Created {
            limits,
            webgl_2,
            extensions,
            has_astc_hdr,
            is_antialiased,
        } = created;
        Self {
            gpu: Ok(gpu),
            version,
            limits,
            limits_2: webgl_2,
            attributes: Attributes {
                antialias: is_antialiased,
                ..attributes
            },
            size: limits.drawing_buffer(canvas),
            batch: Vec::new(),
            errors: Vec::new(),
            numbers: SequenceNumber::starting_at(1),
            links: SequenceNumber::starting_at(1),
            let_go: Arc::default(),
            units: Units::default(),
            framebuffer: None,
            renderbuffer: None,
            pixel_store: PixelStore::default(),
            whole_attributes: BTreeMap::new(),
            extensions: Has {
                supported: extensions,
                on: Extensions::NONE,
                astc_hdr: has_astc_hdr,
            },
            color_attachments: None,
        }
    }

    pub fn version(&self) -> WebGlVersion {
        self.version
    }

    /// Whether it is one of WebGL 2's.
    pub(crate) fn is_2(&self) -> bool {
        self.version == WebGlVersion::Two
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// How large what it draws on is, in pixels: nothing once it is lost.
    pub fn size(&self) -> Size {
        if self.is_lost() {
            Size::default()
        } else {
            self.size
        }
    }

    /// Its canvas has the size `canvas` now. Whether it draws on something of another size
    /// for that, with nothing on it yet.
    pub fn resize(&mut self, canvas: Size) -> bool {
        let size = self.limits.drawing_buffer(canvas);
        let is_new = std::mem::replace(&mut self.size, size) != size;
        if is_new {
            let Size { width, height } = size;
            self.run(&Command::Resize { width, height });
        }
        is_new
    }

    /// As it has them, not always as they were asked for. None once it is lost.
    pub fn attributes(&self) -> Option<Attributes> {
        (!self.is_lost()).then_some(self.attributes)
    }

    /// The page called something wrongly, which the GPU process isn't told.
    pub fn fail(&mut self, error: u32) {
        if !self.is_lost() && !self.errors.contains(&error) {
            self.errors.push(error);
        }
    }

    /// `getError`.
    pub fn take_error(&mut self) -> u32 {
        if self.errors.is_empty()
            && let Some(error) = self.ask(Question::Error, |answer| match answer {
                Answer::Error(error) => Some(error),
                _ => None,
            })
        {
            return error;
        }
        // Asking may have found out that it is lost.
        if self.errors.is_empty() {
            gl::NO_ERROR
        } else {
            self.errors.remove(0)
        }
    }

    /// The GPU process does `command` after those before it, unless the context is lost by
    /// the time that they are sent.
    pub fn run(&mut self, command: &Command<'_>) {
        if push(&mut self.batch, command).is_err() {
            self.send();
            // None is longer than a batch on its own, but for a source of a shader.
            if push(&mut self.batch, command).is_err() {
                self.fail(gl::OUT_OF_MEMORY);
            }
        }
        if self.batch.len() >= SEND_AT {
            self.send();
        }
    }

    /// Sends what it has: before the page waits for something, and at the end of a task
    /// that called it.
    pub fn send(&mut self) {
        // What the page can't reach any more can't be used after this.
        for command in self.let_go.take() {
            self.run(&command);
        }
        let batch = std::mem::take(&mut self.batch);
        if batch.is_empty() || self.is_lost_now() {
            return;
        }
        match (&self.gpu, BoundedBigBuffer::try_new(batch)) {
            (Ok(gpu), Ok(batch)) => gpu.run(batch),
            // `push` lets no more in.
            _ => self.lose(Loss::Gpu),
        }
    }

    /// One of the functions that are numbers alone, of which the GPU process looks at most.
    pub fn plain(&mut self, plain: Plain) {
        let is_right = match plain {
            Plain::Enable { capability } | Plain::Disable { capability } => {
                self.has_capability(capability)
            }
            Plain::ActiveTexture { unit } => self.set_active_unit(unit),
            Plain::GenerateMipmap { target } => self.has_texture(target),
            Plain::RenderbufferStorage {
                target,
                internal_format,
                ..
            } => self.may_store(target, internal_format),
            Plain::TexParameterf { target, name, .. }
            | Plain::TexParameteri { target, name, .. } => {
                self.has_texture(target) && self.is_tex_parameter(name)
            }
            _ => true,
        };
        if is_right {
            self.run(&plain.into());
        }
        match plain {
            Plain::VertexAttrib4f { index, .. } => self.set_attribute_kind(index, None),
            Plain::VertexAttribI4i { index, .. } => self.set_attribute_kind(index, Some(true)),
            Plain::VertexAttribI4ui { index, .. } => self.set_attribute_kind(index, Some(false)),
            _ => {}
        }
    }

    /// The attribute `index`, if there is one, is of whole numbers from now on if these
    /// have a sign or haven't, and else of floats.
    fn set_attribute_kind(&mut self, index: u32, has_sign: Option<bool>) {
        match has_sign {
            Some(has_sign) if index < self.attribute_count() => {
                self.whole_attributes.insert(index, has_sign);
            }
            _ => {
                self.whole_attributes.remove(&index);
            }
        }
    }

    /// What a page is told an attribute as that no buffer is read for.
    fn attribute_kind(&self, index: u32) -> Kind {
        match self.whole_attributes.get(&index) {
            None => Kind::Floats,
            Some(true) => Kind::Numbers,
            Some(false) => Kind::Enums,
        }
    }

    /// `isEnabled`.
    pub fn is_enabled(&mut self, capability: u32) -> bool {
        self.has_capability(capability)
            && self
                .ask(Question::IsEnabled(capability), |answer| match answer {
                    Answer::IsEnabled(is) => Some(is),
                    _ => None,
                })
                .unwrap_or(false)
    }

    /// Whether WebGL has `capability`, which is wrong if not: ANGLE has more.
    fn has_capability(&mut self, capability: u32) -> bool {
        match capability {
            gl::BLEND
            | gl::CULL_FACE
            | gl::DEPTH_TEST
            | gl::DITHER
            | gl::POLYGON_OFFSET_FILL
            | gl::SAMPLE_ALPHA_TO_COVERAGE
            | gl::SAMPLE_COVERAGE
            | gl::SCISSOR_TEST
            | gl::STENCIL_TEST => true,
            gl::RASTERIZER_DISCARD if self.is_2() => true,
            gl::DEPTH_CLAMP => self.needs(Extension::ExtDepthClamp),
            gl::POLYGON_OFFSET_LINE => self.needs(Extension::WebglPolygonMode),
            _ => {
                self.fail(gl::INVALID_ENUM);
                false
            }
        }
    }

    /// What was drawn till now, for a frame of the page's to show: the frame waits for it,
    /// and nobody else. None if the context is lost.
    pub fn show(&mut self) -> Option<WebGlPictureId> {
        self.wait(|gpu| gpu.show())
    }

    /// The answer to `question`, of which `wanted` takes what it is. None if the context is
    /// lost: one that answers something else is of no more use.
    fn ask<T>(
        &mut self,
        question: Question,
        wanted: impl FnOnce(Answer) -> Option<T>,
    ) -> Option<T> {
        self.wait(|gpu| gpu.ask(question).and_then(wanted))
    }

    /// What `f` gets of the GPU process, once all before is sent. None if the context is
    /// lost.
    fn wait<T>(&mut self, f: impl FnOnce(&dyn Gpu) -> Option<T>) -> Option<T> {
        self.send();
        let gpu = self.gpu.as_deref().ok()?;
        let result = f(gpu);
        if result.is_none() {
            let loss = gpu.loss().unwrap_or(Loss::Gpu);
            self.lose(loss);
        }
        result
    }

    /// `bufferData` from `data`, and `bufferSubData` of more than a batch holds.
    pub fn buffer_data(&mut self, target: u32, data: &[u8], usage: u32) {
        if data.len() <= MAX_DATA_BYTES {
            let data = Data(data);
            return self.run(&Command::BufferDataFrom {
                target,
                data,
                usage,
            });
        }
        let Ok(size) = i64::try_from(data.len()) else {
            return self.fail(gl::INVALID_VALUE);
        };
        self.run(&Command::BufferData {
            target,
            size,
            usage,
        });
        self.buffer_sub_data(target, 0, data);
    }

    /// `bufferSubData`. More than a batch holds goes in pieces (as Chromium's client
    /// does): if there is no room for all of it, some may have been copied.
    pub fn buffer_sub_data(&mut self, target: u32, offset: i64, data: &[u8]) {
        // That there is nothing to copy may be wrong as well.
        let pieces = data.chunks(MAX_DATA_BYTES);
        let pieces = pieces.chain(data.is_empty().then_some(data));
        let mut offset = Some(offset);
        for piece in pieces {
            let Some(at) = offset else {
                return self.fail(gl::INVALID_VALUE);
            };
            self.run(&Command::BufferSubData {
                target,
                offset: at,
                data: Data(piece),
            });
            offset = i64::try_from(piece.len())
                .ok()
                .and_then(|len| at.checked_add(len));
        }
    }
}

#[cfg(test)]
mod tests;
