//! What a page draws to instead of its canvas, and what it reads of what is drawn (Blink's
//! `WebGLFramebuffer` and `WebGLRenderbuffer`).

use std::cell::Cell;

use protocol::BoundedBigBuffer;
use protocol::webgl::{
    Extension, FramebufferId, MAX_READ_BYTES, Numbers, PixelsOf, RenderbufferId, WebGl2Limits,
};

use crate::formats::{ArrayKind, bytes_of_a_pixel};
use crate::object::Object;
use crate::parameter::Kind;
use crate::pixels::Layout;
use crate::texture::Texture;
use crate::{Answer, Command, Context, Parameter, Question, gl};

/// A `WebGLFramebuffer`. What it has, the DOM's object keeps.
pub struct Framebuffer {
    object: Object,
    was_bound: Cell<bool>,
}

impl Framebuffer {
    fn id(&self) -> FramebufferId {
        FramebufferId(self.object.number)
    }

    pub fn is_deleted(&self) -> bool {
        self.object.is_deleted()
    }
}

/// A `WebGLRenderbuffer`.
pub struct Renderbuffer {
    object: Object,
    was_bound: Cell<bool>,
}

impl Renderbuffer {
    fn id(&self) -> RenderbufferId {
        RenderbufferId(self.object.number)
    }

    pub fn is_deleted(&self) -> bool {
        self.object.is_deleted()
    }
}

/// Which pixels `readPixels` reads, and as what.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub format: u32,
    /// How the parts of a pixel are: WebGL's `type`.
    pub kind: u32,
}

/// Whether a framebuffer of WebGL 2's can have a color at `attachment`.
pub(crate) fn is_color_attachment(limits: &WebGl2Limits, attachment: u32) -> bool {
    let index = attachment.checked_sub(gl::COLOR_ATTACHMENT0);
    let count = u32::try_from(limits.max_color_attachments).unwrap_or(0);
    index.is_some_and(|index| index < count)
}

impl Context {
    /// `createFramebuffer`.
    pub fn create_framebuffer(&mut self) -> Framebuffer {
        let delete = |number| Command::DeleteFramebuffer {
            framebuffer: FramebufferId(number),
        };
        let framebuffer = Framebuffer {
            object: Object::new(self, delete),
            was_bound: Cell::new(false),
        };
        self.run(&Command::CreateFramebuffer {
            framebuffer: framebuffer.id(),
        });
        framebuffer
    }

    /// `deleteFramebuffer`. Whether it is deleted now, and wasn't: if it was bound, the page
    /// draws to its canvas again.
    pub fn delete_framebuffer(&mut self, framebuffer: &Framebuffer) -> bool {
        let is_deleted = self.delete(&framebuffer.object);
        if is_deleted && self.framebuffer == Some(framebuffer.id()) {
            self.framebuffer = None;
        }
        is_deleted
    }

    /// `isFramebuffer`: it is none before it is bound for the first time.
    pub fn is_framebuffer(&self, framebuffer: &Framebuffer) -> bool {
        self.has(&framebuffer.object) && framebuffer.was_bound.get()
    }

    /// `bindFramebuffer`. Whether the page draws to `framebuffer` now, where none is its
    /// canvas.
    pub fn bind_framebuffer(&mut self, target: u32, framebuffer: Option<&Framebuffer>) -> bool {
        if let Some(framebuffer) = framebuffer
            && !self.may_use(&framebuffer.object, gl::INVALID_OPERATION)
        {
            return false;
        }
        if !self.is_framebuffer_target(target) {
            return false;
        }
        if let Some(framebuffer) = framebuffer {
            framebuffer.was_bound.set(true);
        }
        let framebuffer = framebuffer.map(Framebuffer::id);
        self.framebuffer = framebuffer;
        self.run(&Command::BindFramebuffer { framebuffer });
        !self.is_lost()
    }

    /// Whether what is drawn is on the canvas.
    pub fn draws_on_canvas(&self) -> bool {
        self.framebuffer.is_none()
    }

    /// Whether a framebuffer can be bound to `target`, which is wrong if not: ANGLE has more.
    fn is_framebuffer_target(&mut self, target: u32) -> bool {
        self.is_right(target == gl::FRAMEBUFFER)
    }

    fn is_right(&mut self, enumerator: bool) -> bool {
        if !enumerator {
            self.fail(gl::INVALID_ENUM);
        }
        enumerator
    }

    /// Whether the page may change the framebuffer bound to `target`, or be told of it, at
    /// `attachment`: else it is wrong. Its canvas isn't one.
    fn has_attachment(&mut self, target: u32, attachment: u32) -> bool {
        if !self.is_framebuffer_target(target) {
            return false;
        }
        let is_one = match attachment {
            gl::COLOR_ATTACHMENT0
            | gl::DEPTH_ATTACHMENT
            | gl::STENCIL_ATTACHMENT
            | gl::DEPTH_STENCIL_ATTACHMENT => true,
            _ => self.has_color_attachment(attachment),
        };
        if !self.is_right(is_one) {
            return false;
        }
        if self.framebuffer.is_none() {
            self.fail(gl::INVALID_OPERATION);
            return false;
        }
        !self.is_lost()
    }

    /// Whether a framebuffer can have a color at `attachment` besides the first.
    fn has_color_attachment(&mut self, attachment: u32) -> bool {
        if let Some(limits) = &self.limits_2 {
            return is_color_attachment(limits, attachment);
        }
        let Some(index) = attachment.checked_sub(gl::COLOR_ATTACHMENT0) else {
            return false;
        };
        if !self.has_extension(Extension::WebglDrawBuffers) {
            return false;
        }
        let count = self.color_attachments.unwrap_or_else(|| {
            let name = gl::MAX_COLOR_ATTACHMENTS;
            let count = self.integers(Numbers::OfContext { name });
            let count = count.first().and_then(|count| u32::try_from(*count).ok());
            *self.color_attachments.insert(count.unwrap_or(1))
        });
        index < count
    }

    /// `framebufferRenderbuffer`. Whether the framebuffer has `renderbuffer` at `attachment`
    /// now.
    pub fn framebuffer_renderbuffer(
        &mut self,
        target: u32,
        attachment: u32,
        renderbuffer_target: u32,
        renderbuffer: Option<&Renderbuffer>,
    ) -> bool {
        if let Some(renderbuffer) = renderbuffer
            && !self.may_use(&renderbuffer.object, gl::INVALID_OPERATION)
        {
            return false;
        }
        if !self.is_right(renderbuffer_target == gl::RENDERBUFFER)
            || !self.has_attachment(target, attachment)
        {
            return false;
        }
        if renderbuffer.is_some_and(|renderbuffer| !renderbuffer.was_bound.get()) {
            self.fail(gl::INVALID_OPERATION);
            return false;
        }
        self.run(&Command::FramebufferRenderbuffer {
            attachment,
            renderbuffer: renderbuffer.map(Renderbuffer::id),
        });
        true
    }

    /// `framebufferTexture2D`. Whether the framebuffer has `texture` at `attachment` now.
    pub fn framebuffer_texture_2d(
        &mut self,
        target: u32,
        attachment: u32,
        texture_target: u32,
        texture: Option<&Texture>,
        level: i32,
    ) -> bool {
        if let Some(texture) = texture
            && !self.may_use(texture.object(), gl::INVALID_OPERATION)
        {
            return false;
        }
        if !self.has_attachment(target, attachment) {
            return false;
        }
        let command = match texture {
            // The others say nothing then.
            None => Command::FramebufferTexture2D {
                attachment,
                texture_target: gl::TEXTURE_2D,
                texture: None,
                level: 0,
            },
            Some(texture) => {
                let of = match texture_target {
                    gl::TEXTURE_2D => gl::TEXTURE_2D,
                    gl::TEXTURE_CUBE_MAP_POSITIVE_X..=gl::TEXTURE_CUBE_MAP_NEGATIVE_Z => {
                        gl::TEXTURE_CUBE_MAP
                    }
                    _ => return self.is_right(false),
                };
                if texture.target() != Some(of) {
                    self.fail(gl::INVALID_OPERATION);
                    return false;
                }
                // Of the others, ANGLE knows which there are.
                let has_others = self.is_2() || self.has_extension(Extension::OesFboRenderMipmap);
                if level != 0 && !has_others {
                    self.fail(gl::INVALID_VALUE);
                    return false;
                }
                Command::FramebufferTexture2D {
                    attachment,
                    texture_target,
                    texture: Some(texture.id()),
                    level,
                }
            }
        };
        self.run(&command);
        true
    }

    /// `checkFramebufferStatus`: 0 if it is wrong to ask.
    pub fn framebuffer_status(&mut self, target: u32) -> u32 {
        if self.is_lost() {
            return gl::FRAMEBUFFER_UNSUPPORTED;
        }
        if !self.is_framebuffer_target(target) {
            return 0;
        }
        if self.framebuffer.is_none() {
            return gl::FRAMEBUFFER_COMPLETE;
        }
        let status = self.integers(Numbers::StatusOfFramebuffer);
        let status = status.first().map(|status| status.cast_unsigned());
        status.unwrap_or(gl::FRAMEBUFFER_UNSUPPORTED)
    }

    /// `getFramebufferAttachmentParameter`, but for which object it is, which the page's
    /// framebuffer has: `is_texture` says whether that is one, if there is any. Whether it
    /// is right to ask comes first ([`may_ask_of_attachment`](Self::may_ask_of_attachment)).
    pub fn attachment_parameter(
        &mut self,
        attachment: u32,
        name: u32,
        is_texture: Option<bool>,
    ) -> Parameter {
        let kind = match (name, is_texture) {
            (gl::FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE, _) => {
                return Parameter::Enum(match is_texture {
                    None => gl::NONE,
                    Some(true) => gl::TEXTURE,
                    Some(false) => gl::RENDERBUFFER,
                });
            }
            (
                gl::FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL
                | gl::FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE,
                Some(true),
            ) => Kind::Number,
            (gl::FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING, Some(_))
                if self.has_extension(Extension::ExtSrgb) =>
            {
                Kind::Enum
            }
            (gl::FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE, Some(_))
                if self.has_extension(Extension::ExtColorBufferHalfFloat)
                    || self.has_extension(Extension::WebglColorBufferFloat) =>
            {
                Kind::Enum
            }
            _ => {
                self.fail(gl::INVALID_ENUM);
                return Parameter::None;
            }
        };
        self.asked(Numbers::OfAttachment { attachment, name }, &kind)
    }

    /// Whether the page may ask what the framebuffer bound to `target` has at `attachment`,
    /// which is wrong if not.
    pub fn may_ask_of_attachment(&mut self, target: u32, attachment: u32) -> bool {
        self.has_attachment(target, attachment)
    }

    /// `createRenderbuffer`.
    pub fn create_renderbuffer(&mut self) -> Renderbuffer {
        let delete = |number| Command::DeleteRenderbuffer {
            renderbuffer: RenderbufferId(number),
        };
        let renderbuffer = Renderbuffer {
            object: Object::new(self, delete),
            was_bound: Cell::new(false),
        };
        self.run(&Command::CreateRenderbuffer {
            renderbuffer: renderbuffer.id(),
        });
        renderbuffer
    }

    /// `deleteRenderbuffer`. Whether it is deleted now, and wasn't: nothing that is bound has
    /// it any more.
    pub fn delete_renderbuffer(&mut self, renderbuffer: &Renderbuffer) -> bool {
        let is_deleted = self.delete(&renderbuffer.object);
        if is_deleted && self.renderbuffer == Some(renderbuffer.id()) {
            self.renderbuffer = None;
        }
        is_deleted
    }

    /// `isRenderbuffer`: it is none before it is bound for the first time.
    pub fn is_renderbuffer(&self, renderbuffer: &Renderbuffer) -> bool {
        self.has(&renderbuffer.object) && renderbuffer.was_bound.get()
    }

    /// `bindRenderbuffer`. Whether `renderbuffer` is bound now.
    pub fn bind_renderbuffer(&mut self, target: u32, renderbuffer: Option<&Renderbuffer>) -> bool {
        if let Some(renderbuffer) = renderbuffer
            && !self.may_use(&renderbuffer.object, gl::INVALID_OPERATION)
        {
            return false;
        }
        if !self.is_right(target == gl::RENDERBUFFER) {
            return false;
        }
        if let Some(renderbuffer) = renderbuffer {
            renderbuffer.was_bound.set(true);
        }
        let renderbuffer = renderbuffer.map(Renderbuffer::id);
        self.renderbuffer = renderbuffer;
        self.run(&Command::BindRenderbuffer { renderbuffer });
        !self.is_lost()
    }

    /// Whether there is a renderbuffer bound to `target`, which is wrong if not.
    fn has_renderbuffer(&mut self, target: u32) -> bool {
        if !self.is_right(target == gl::RENDERBUFFER) {
            return false;
        }
        if self.renderbuffer.is_none() {
            self.fail(gl::INVALID_OPERATION);
        }
        self.renderbuffer.is_some() && !self.is_lost()
    }

    /// Whether the renderbuffer bound to `target` can be of `format`, which is wrong if not:
    /// ANGLE has more.
    pub(crate) fn may_store(&mut self, target: u32, format: u32) -> bool {
        let is_one = match format {
            gl::DEPTH_COMPONENT16
            | gl::DEPTH_STENCIL
            | gl::RGB565
            | gl::RGB5_A1
            | gl::RGBA4
            | gl::STENCIL_INDEX8 => true,
            gl::SRGB8_ALPHA8 => self.has_extension(Extension::ExtSrgb),
            gl::RGB16F | gl::RGBA16F => self.has_extension(Extension::ExtColorBufferHalfFloat),
            gl::RGBA32F => self.has_extension(Extension::WebglColorBufferFloat),
            _ => false,
        };
        self.has_renderbuffer(target) && self.is_right(is_one)
    }

    /// `getRenderbufferParameter`.
    pub fn renderbuffer_parameter(&mut self, target: u32, name: u32) -> Parameter {
        if !self.has_renderbuffer(target) {
            return Parameter::None;
        }
        let kind = match name {
            gl::RENDERBUFFER_INTERNAL_FORMAT => Kind::Enum,
            gl::RENDERBUFFER_WIDTH
            | gl::RENDERBUFFER_HEIGHT
            | gl::RENDERBUFFER_RED_SIZE
            | gl::RENDERBUFFER_GREEN_SIZE
            | gl::RENDERBUFFER_BLUE_SIZE
            | gl::RENDERBUFFER_ALPHA_SIZE
            | gl::RENDERBUFFER_DEPTH_SIZE
            | gl::RENDERBUFFER_STENCIL_SIZE => Kind::Number,
            _ => {
                self.fail(gl::INVALID_ENUM);
                return Parameter::None;
            }
        };
        self.asked(Numbers::OfRenderbuffer { name }, &kind)
    }

    /// `readPixels` to an array of the page's, of its kind and so many bytes: what goes
    /// where in it. Where nothing is drawn to, the array stays as it is.
    pub fn read_pixels(&mut self, area: Area, array: Option<(ArrayKind, usize)>) -> Vec<ReadBack> {
        let mut read = Vec::new();
        if self.is_lost() || !self.has_pixel_buffer(|bound| bound.pack, false) {
            return read;
        }
        let Reading {
            layout,
            pixel,
            before,
            x,
            columns,
            mut y,
            end,
            at_a_time,
        } = match self.reading(area, array) {
            Ok(reading) => reading,
            Err(error) => {
                self.fail(error);
                return read;
            }
        };
        let row = pixel.saturating_mul(size_of_side(columns));
        loop {
            // Also if there are none: it may be wrong.
            let rows = end.saturating_sub(y).min(at_a_time);
            let which = PixelsOf {
                x,
                y,
                width: columns,
                height: rows,
                format: area.format,
                kind: area.kind,
                bytes: u32::try_from(row.saturating_mul(size_of_side(rows))).unwrap_or(u32::MAX),
            };
            let Some(pixels) = self.ask(Question::Pixels(which), |answer| match answer {
                Answer::Pixels(pixels) => Some(pixels),
                _ => None,
            }) else {
                return read;
            };
            let is_all = i32::try_from(pixels.rows) == Ok(rows);
            let above = size_of_side(y.saturating_sub(area.y));
            y = y.saturating_add(rows);
            if row == 0 || pixels.columns == 0 {
                return read;
            }
            let count = usize::try_from(pixels.columns).unwrap_or(0);
            read.push(ReadBack {
                start: layout.start(0, above).saturating_add(before),
                stride: layout.stride,
                row,
                len: pixel.saturating_mul(count),
                rows: usize::try_from(pixels.rows).unwrap_or(usize::MAX),
                bytes: pixels.bytes,
            });
            if y >= end || !is_all {
                return read;
            }
        }
    }

    /// What the canvas has on it, which the next frame would show: rows of RGBA, a byte each,
    /// with nothing between them, the top one first. None if the context is lost, or there is
    /// no memory for them.
    pub fn read_canvas(&mut self) -> Option<Vec<u8>> {
        let (bound, buffer) = (self.framebuffer, self.pixel_buffers.pack);
        let target = gl::PIXEL_PACK_BUFFER;
        if bound.is_some() {
            self.run(&Command::BindFramebuffer { framebuffer: None });
        }
        if buffer.is_some() {
            let buffer = None;
            self.run(&Command::BindBuffer { target, buffer });
        }
        let read = self.canvas_rows();
        if bound.is_some() {
            self.run(&Command::BindFramebuffer { framebuffer: bound });
        }
        if buffer.is_some() {
            self.run(&Command::BindBuffer { target, buffer });
        }
        read
    }

    fn canvas_rows(&mut self) -> Option<Vec<u8>> {
        let size = self.size();
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size.checked_byte_size()?).ok()?;
        bytes.resize(size.checked_byte_size()?, 0);
        let row = usize::try_from(size.width).ok()?.checked_mul(4)?;
        let [width, height] = [size.width, size.height].map(|side| i32::try_from(side).ok());
        let (width, height) = (width?, height?);
        let at_a_time = i32::try_from(MAX_READ_BYTES.checked_div(row)?).ok()?.max(1);
        // OpenGL has the bottom one first.
        let mut to = bytes.chunks_exact_mut(row).rev();
        let mut y = 0;
        while y < height {
            let rows = height.saturating_sub(y).min(at_a_time);
            let which = PixelsOf {
                x: 0,
                y,
                width,
                height: rows,
                format: gl::RGBA,
                kind: gl::UNSIGNED_BYTE,
                bytes: u32::try_from(row.saturating_mul(size_of_side(rows))).ok()?,
            };
            let pixels = self.ask(Question::Pixels(which), |answer| match answer {
                Answer::Pixels(pixels) => Some(pixels),
                _ => None,
            })?;
            for (from, to) in pixels.bytes.chunks_exact(row).zip(to.by_ref()) {
                to.copy_from_slice(from);
            }
            y = y.saturating_add(rows);
        }
        Some(bytes)
    }

    /// How `area` is read into `array`, or which error it is.
    fn reading(&self, area: Area, array: Option<(ArrayKind, usize)>) -> Result<Reading, u32> {
        let (array, len) = array.ok_or(gl::INVALID_VALUE)?;
        let is_format = matches!(area.format, gl::ALPHA | gl::RGB | gl::RGBA);
        if !is_format || !self.formats().is_kind_to_read(area.kind) {
            return Err(gl::INVALID_ENUM);
        }
        let pixel = bytes_of_a_pixel(area.format, area.kind).filter(|_| array.holds(area.kind));
        let pixel = pixel.ok_or(gl::INVALID_OPERATION)?;
        let side = |side| usize::try_from(side).map_err(|_| gl::INVALID_VALUE);
        let (width, height) = (side(area.width)?, side(area.height)?);
        let layout = Layout::new(pixel, [width, height, 1], &self.pixel_store.pack);
        let layout = layout.ok_or(gl::INVALID_VALUE)?;
        if layout.len > len {
            return Err(gl::INVALID_OPERATION);
        }
        // Nothing is drawn beyond, however far the page asks.
        let limits = &self.limits;
        let most = limits
            .max_texture_size
            .max(limits.max_cube_map_texture_size)
            .max(limits.max_renderbuffer_size);
        let clip = |start: i32, len: i32| {
            let first = start.clamp(0, most);
            let end = start.saturating_add(len).clamp(first, most);
            (first, end)
        };
        let (x, right) = clip(area.x, area.width);
        let (y, end) = clip(area.y, area.height);
        let columns = right.saturating_sub(x);
        let row = pixel.saturating_mul(size_of_side(columns));
        let at_a_time = MAX_READ_BYTES.checked_div(row).unwrap_or(1).max(1);
        Ok(Reading {
            layout,
            pixel,
            before: size_of_side(x.saturating_sub(area.x)).saturating_mul(pixel),
            x,
            columns,
            y,
            end,
            at_a_time: i32::try_from(at_a_time).unwrap_or(i32::MAX),
        })
    }
}

/// Rows of pixels that were read, or the one row that a buffer's bytes are, and where in the
/// page's array they go.
#[derive(Debug, PartialEq, Eq)]
pub struct ReadBack {
    /// Where the first goes, and how far on the next.
    start: usize,
    stride: usize,
    /// How many bytes one has in `bytes`, and how many of them were read.
    row: usize,
    len: usize,
    /// How many of them were read.
    rows: usize,
    bytes: BoundedBigBuffer<MAX_READ_BYTES>,
}

impl ReadBack {
    /// All of `bytes`, which go to `start`.
    pub(crate) fn at(start: usize, bytes: BoundedBigBuffer<MAX_READ_BYTES>) -> Self {
        let len = bytes.len();
        Self {
            start,
            stride: len,
            row: len,
            len,
            rows: 1,
            bytes,
        }
    }

    /// Each row's bytes, and where they go.
    pub fn rows(&self) -> impl Iterator<Item = (usize, &[u8])> {
        let rows = self.bytes.chunks_exact(self.row.max(1)).take(self.rows);
        let starts = (0..).map(|row| self.stride.saturating_mul(row).saturating_add(self.start));
        starts.zip(rows.map(|row| row.get(..self.len).unwrap_or(row)))
    }
}

/// Those pixels of an [`Area`] that there may be.
struct Reading {
    /// How the page has all of it in its array.
    layout: Layout,
    /// How many bytes a pixel has.
    pixel: usize,
    /// How many bytes of a row are left as they are, before those that are read.
    before: usize,
    x: i32,
    columns: i32,
    /// The first row, and the one after the last.
    y: i32,
    end: i32,
    /// How many rows are asked for at once.
    at_a_time: i32,
}

/// One that isn't below 0.
fn size_of_side(side: i32) -> usize {
    usize::try_from(side).unwrap_or(0)
}
