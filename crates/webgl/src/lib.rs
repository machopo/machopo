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

mod awaited;
mod blocks;
mod buffer;
mod extension;
mod feedback;
mod formats;
mod framebuffer;
pub mod gl;
mod local_storage;
mod loss;
pub mod object;
mod parameter;
mod pixels;
mod program;
mod sampler;
mod source;
mod texture;
mod uniform_buffer;
mod vertex_array;

use std::collections::BTreeMap;
use std::sync::Arc;

use base::SequenceNumber;
use gfx::{ImageData, PredefinedColorSpace, Size};
use protocol::BoundedBigBuffer;
pub use protocol::plain_webgl_functions;
pub use protocol::webgl::{
    ActiveInfo, Answer, ClearValues, Command, Compiled, Created, DrawingBufferAttributes,
    Extension, Extensions, Limits, Linked, Plain, PresentedRows, Question, UniformKind,
    WebGl2Limits, WebGlContextId, WebGlPictureId, WebGlVersion,
};
use protocol::webgl::{
    CanvasConversion, FramebufferId, MAX_BATCH_BYTES, RenderbufferId, VideoConversion, push,
};

pub use crate::awaited::Counted;
use crate::awaited::Waiting;
pub use crate::blocks::Blocks;
use crate::buffer::PixelBuffers;
use crate::extension::Has;
pub use crate::extension::List;
use crate::feedback::Writing;
pub use crate::formats::ArrayKind;
pub use crate::framebuffer::{Area, Attached, ReadBack, values_to_clear};
use crate::local_storage::LocalStorage;
pub use crate::local_storage::PLANE_VALUES;
pub use crate::loss::Loss;
use crate::loss::Lost;
use crate::object::LetGo;
use crate::parameter::Kind;
pub use crate::parameter::{Parameter, ShaderPrecision};
pub use crate::program::Slice;
use crate::source::Ready;
pub use crate::source::Video;
pub use crate::texture::{Array, By, Image, Pixels, Place, Source, Unpack};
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
    /// What it drew till now is what it [presents](Presented) from now on, some time later:
    /// for a canvas that no frame of the page's waits for. The context goes on with another
    /// picture. None if it is lost.
    fn present(&self) -> Option<()>;
    /// What it drew till now, which is of `size`, as an image to draw that the GPU process
    /// has: upright, of sRGB, and multiplied by its alpha. What it drew stays, to go on with.
    /// None if there is no room for it there, or it is lost.
    fn snapshot(&self, size: Size) -> Option<ImageData>;
    /// The GPU begins with what it was asked for till now, though nothing of it is shown.
    fn submit(&self);
    /// The video's picture that `image` is, which a decoder left on the GPU, is what textures
    /// get from now on that are made of a video's, once all is done that it was sent before.
    /// False if it isn't there.
    fn video(&self, image: &ImageData, conversion: VideoConversion) -> bool;
    /// The picture that `image` is, which the GPU process has for a canvas, is what textures
    /// get from now on that are made of a canvas's, as with [`video`](Self::video). False if
    /// it isn't there.
    fn canvas(&self, image: &ImageData, conversion: CanvasConversion) -> bool;
    /// For whoever has the canvas.
    fn presented(&self) -> Arc<dyn Presented>;
    /// Whether the GPU is so far behind with what is presented that whoever draws is to skip
    /// a frame.
    fn is_behind(&self) -> bool;
    /// What it answers, once all before is done.
    fn ask(&self, question: Question) -> Option<Answer>;
    /// Why it is lost, once it is.
    fn loss(&self) -> Option<Loss>;
}

/// What a context presents, for another thread than the one that draws: the page's, which has
/// the canvas (Blink's `OffscreenCanvasPlaceholder` has the last frame's image). It is there
/// for as long as anybody has this, though nobody draws with the context any more.
pub trait Presented: std::any::Any + std::fmt::Debug + Send + Sync {
    /// The one that a frame names it by.
    fn context(&self) -> WebGlContextId;
    /// The rows of the last from this one on, as [`PresentedRows`] has them, once all is done
    /// that the context was told till now: of the one that was read before if it isn't the
    /// first row. Waits for them. None if there is nothing, or the context is lost.
    fn read(&self, from: u32) -> Option<PresentedRows>;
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
    /// The page's site has none for now: the GPU broke under it too often.
    Blocked,
}

impl NoContext {
    /// For the page's author (`webglcontextcreationerror`'s `statusMessage`).
    pub fn message(self) -> &'static str {
        match self {
            Self::NoGpu => "WebGL is disabled, or there is no GPU that can draw it.",
            Self::Failed => "Could not create a WebGL context.",
            // Chromium's words.
            Self::Blocked => "Web page caused context loss and was blocked",
        }
    }
}

/// What the page has said that colors stand for.
#[derive(Debug, Clone, Copy, Default)]
struct ColorSpaces {
    drawing_buffer: PredefinedColorSpace,
    unpack: PredefinedColorSpace,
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
    color_spaces: ColorSpaces,
    /// Of what it draws on, in pixels.
    size: Size,
    /// What the page called since the last were sent.
    batch: Vec<u8>,
    /// What is on its canvas, as long as it is asked for nothing more.
    snapshot: Option<ImageData>,
    /// Whether the GPU process was sent some that nothing has the GPU begin with yet.
    is_to_submit: bool,
    /// Its errors that the GPU process doesn't know of, each once, in the order they came.
    errors: Vec<u32>,
    /// Its objects are numbered here, so that a page needn't wait for a new one.
    numbers: SequenceNumber<u32>,
    /// Of the times that programs were linked.
    links: SequenceNumber<u32>,
    let_go: Arc<LetGo>,
    units: Units,
    /// What the page draws to, and none is its canvas.
    drawn: Option<FramebufferId>,
    /// What it reads, which WebGL 1 has no other for.
    read: Option<FramebufferId>,
    renderbuffer: Option<RenderbufferId>,
    pixel_store: PixelStore,
    pixel_buffers: PixelBuffers,
    awaited: Waiting,
    writing: Writing,
    /// Of the attributes that no buffer is read for, those that were set to whole numbers
    /// last, by whether these have a sign.
    whole_attributes: BTreeMap<u32, bool>,
    extensions: Has,
    /// How many colors a framebuffer can have, once a page asked for more than one.
    color_attachments: Option<u32>,
    local_storage: LocalStorage,
    /// None, to begin with and once there is another context in the GPU process.
    ready: Option<Ready>,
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
            has_coherent_planes,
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
            color_spaces: ColorSpaces::default(),
            size: limits.drawing_buffer(canvas),
            batch: Vec::new(),
            snapshot: None,
            is_to_submit: false,
            errors: Vec::new(),
            numbers: SequenceNumber::starting_at(1),
            links: SequenceNumber::starting_at(1),
            let_go: Arc::default(),
            units: Units::default(),
            drawn: None,
            read: None,
            renderbuffer: None,
            pixel_store: PixelStore::default(),
            pixel_buffers: PixelBuffers::default(),
            awaited: Waiting::default(),
            writing: Writing::default(),
            whole_attributes: BTreeMap::new(),
            extensions: Has {
                supported: extensions,
                on: Extensions::NONE,
                astc_hdr: has_astc_hdr,
                coherent_planes: has_coherent_planes,
            },
            color_attachments: None,
            local_storage: LocalStorage::default(),
            ready: None,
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

    /// `drawingBufferColorSpace`: what the canvas's colors stand for. The page has it whether
    /// or not the context is lost, as the next.
    pub fn drawing_buffer_color_space(&self) -> PredefinedColorSpace {
        self.color_spaces.drawing_buffer
    }

    /// They stand for those of `color_space` now. Whether they didn't: there is nothing on
    /// the canvas then.
    pub fn set_drawing_buffer_color_space(&mut self, color_space: PredefinedColorSpace) -> bool {
        let its = &mut self.color_spaces.drawing_buffer;
        let is_new = std::mem::replace(its, color_space) != color_space;
        if is_new {
            self.run(&Command::DrawingBufferColorSpace(color_space));
        }
        is_new
    }

    /// `unpackColorSpace`: what those of an image are to stand for in a texture.
    pub fn unpack_color_space(&self) -> PredefinedColorSpace {
        self.color_spaces.unpack
    }

    pub fn set_unpack_color_space(&mut self, color_space: PredefinedColorSpace) {
        self.color_spaces.unpack = color_space;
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

    /// There is nothing on its canvas any more, whether or not what is drawn is to stay.
    pub fn empty_canvas(&mut self) {
        let Size { width, height } = self.size;
        self.run(&Command::Resize { width, height });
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
        // Most draw, or have something drawn otherwise, and few pages would be the better for
        // telling the others apart.
        self.snapshot = None;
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

    /// A task is over that called it: what it had to do is sent. If nothing of that is shown,
    /// the GPU is told to begin all the same. Else a canvas that isn't on the page would have
    /// it do nothing till something is read, and then more at once than its driver bears.
    pub fn end_task(&mut self) {
        self.send();
        if std::mem::take(&mut self.is_to_submit)
            && let Ok(gpu) = &self.gpu
        {
            gpu.submit();
        }
        self.awaited.end_task();
    }

    /// Sends what it has: before the page waits for something, too.
    pub fn send(&mut self) {
        // What the page can't reach any more can't be used after this.
        for (number, delete) in self.let_go.take() {
            self.forget(number, delete);
        }
        let batch = std::mem::take(&mut self.batch);
        if batch.is_empty() || self.is_lost_now() {
            return;
        }
        match (&self.gpu, BoundedBigBuffer::try_new(batch)) {
            (Ok(gpu), Ok(batch)) => {
                gpu.run(batch);
                self.is_to_submit = true;
            }
            // `push` lets no more in.
            _ => self.lose(Loss::Gpu),
        }
    }

    /// One of the functions that are numbers alone, of which the GPU process looks at most.
    pub fn plain(&mut self, mut plain: Plain) {
        if matches!(plain, Plain::GenerateMipmap { .. }) {
            self.end_local_storage();
        }
        let is_right = match plain {
            Plain::Enable { capability } | Plain::Disable { capability } => {
                self.has_capability(capability)
            }
            Plain::ActiveTexture { unit } => self.set_active_unit(unit),
            Plain::EndTransformFeedback {} => self.end_transform_feedback(),
            Plain::GenerateMipmap { target } => self.has_texture(target),
            Plain::PauseTransformFeedback {} => self.pause_transform_feedback(),
            Plain::RenderbufferStorage {
                target,
                ref mut internal_format,
                ..
            } => self.may_store(target, internal_format, 0),
            Plain::RenderbufferStorageMultisample {
                target,
                samples,
                ref mut internal_format,
                ..
            } => self.may_store(target, internal_format, samples),
            Plain::TexParameterf { target, name, .. }
            | Plain::TexParameteri { target, name, .. } => {
                self.has_texture(target) && self.tex_parameter_kind(name).is_some()
            }
            Plain::TexStorage2D { target, .. } => self.may_have_storage(target, false),
            Plain::TexStorage3D { target, .. } => self.may_have_storage(target, true),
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
            gl::CLIP_DISTANCE0..=gl::CLIP_DISTANCE7 => self.needs(Extension::WebglClipCullDistance),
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
        let shown = self.wait(|gpu| gpu.show());
        self.is_to_submit = false;
        // Its canvas may have nothing on it now.
        self.snapshot = None;
        shown
    }

    /// What is on its canvas, which the next frame would show, as an image to draw that the
    /// GPU process has ([`Gpu::snapshot`]): the same one as before if nothing was asked of it
    /// since (Blink's `WebGLRenderingContextBase::PaintRenderingResultsToSnapshot`). None if
    /// it has to be [read](Self::read_canvas), or it is lost.
    pub fn snapshot(&mut self) -> Option<ImageData> {
        self.snapshot.take_if(|snapshot| snapshot.is_lost());
        if let Some(snapshot) = &self.snapshot {
            return Some(snapshot.clone());
        }
        self.send();
        let snapshot = self.gpu.as_ref().ok()?.snapshot(self.size)?;
        self.is_to_submit = false;
        Some(self.snapshot.insert(snapshot).clone())
    }

    /// What was drawn till now is on the canvas from now on, if `is_new`, which is another
    /// thread's: what that has of it. None if the context is lost.
    pub fn present(&mut self, is_new: bool) -> Option<Arc<dyn Presented>> {
        if is_new {
            let presented = self.wait(|gpu| gpu.present());
            self.is_to_submit = false;
            self.snapshot = None;
            presented?;
        }
        self.gpu.as_ref().ok().map(|gpu| gpu.presented())
    }

    /// Whether whoever draws is to skip a frame, as the GPU is behind.
    pub fn is_behind(&self) -> bool {
        self.gpu.as_ref().is_ok_and(|gpu| gpu.is_behind())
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
        self.wait_for(f)
    }

    /// As [`wait`](Self::wait), of whoever has sent all before.
    fn wait_for<T>(&mut self, f: impl FnOnce(&dyn Gpu) -> Option<T>) -> Option<T> {
        let gpu = self.gpu.as_deref().ok()?;
        let result = f(gpu);
        if result.is_none() {
            let loss = gpu.loss().unwrap_or(Loss::Gpu);
            self.lose(loss);
        }
        result
    }
}

#[cfg(test)]
mod tests;
