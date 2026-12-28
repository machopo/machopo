//! What a page draws to instead of its canvas, and what it reads of what is drawn (Blink's
//! `WebGLFramebuffer` and `WebGLRenderbuffer`).

use std::cell::Cell;

use std::ops::Range;

use protocol::BoundedBigBuffer;
use protocol::webgl::{
    ClearValues, Data, Extension, FramebufferId, MAX_READ_BYTES, Numbers, PixelsOf, RenderbufferId,
    WebGl2Limits,
};

use crate::formats::{ArrayKind, Samples};
use crate::object::Object;
use crate::parameter::Kind;
use crate::pixels::Layout;
use crate::texture::Texture;
use crate::{Answer, Attributes, Command, Context, Parameter, Question, gl};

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

/// What a framebuffer has at one of its places, as the page's object knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attached {
    Nothing,
    Texture,
    Renderbuffer,
    /// One for depths, and another or none for stencils, where both are asked for.
    Unlike,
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

    /// `deleteFramebuffer`. Whether it is deleted now, and wasn't: where it was bound, the
    /// page has its canvas again.
    pub fn delete_framebuffer(&mut self, framebuffer: &Framebuffer) -> bool {
        let is_deleted = self.delete(&framebuffer.object);
        if is_deleted {
            for bound in [&mut self.drawn, &mut self.read] {
                bound.take_if(|bound| *bound == framebuffer.id());
            }
        }
        is_deleted
    }

    /// `isFramebuffer`: it is none before it is bound for the first time.
    pub fn is_framebuffer(&self, framebuffer: &Framebuffer) -> bool {
        self.has(&framebuffer.object) && framebuffer.was_bound.get()
    }

    /// `bindFramebuffer`. Whether `target` has `framebuffer` now, where none is the canvas.
    pub fn bind_framebuffer(&mut self, target: u32, framebuffer: Option<&Framebuffer>) -> bool {
        self.end_local_storage();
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
        if target != gl::READ_FRAMEBUFFER {
            self.drawn = framebuffer;
        }
        if target != gl::DRAW_FRAMEBUFFER {
            self.read = framebuffer;
        }
        self.run(&Command::BindFramebuffer {
            target,
            framebuffer,
        });
        !self.is_lost()
    }

    /// Whether what is drawn is on the canvas.
    pub fn draws_on_canvas(&self) -> bool {
        self.drawn.is_none()
    }

    /// The one that is bound to `target`, where that of both is the one that is drawn to.
    fn framebuffer_of(&self, target: u32) -> Option<FramebufferId> {
        if target == gl::READ_FRAMEBUFFER {
            self.read
        } else {
            self.drawn
        }
    }

    /// Whether a framebuffer can be bound to `target`, which is wrong if not: ANGLE has more.
    fn is_framebuffer_target(&mut self, target: u32) -> bool {
        let is_one = match target {
            gl::FRAMEBUFFER => true,
            gl::DRAW_FRAMEBUFFER | gl::READ_FRAMEBUFFER => self.is_2(),
            _ => false,
        };
        self.is_right(is_one)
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
        if self.framebuffer_of(target).is_none() {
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
        self.end_local_storage();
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
            target,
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
        self.end_local_storage();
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
            None => no_texture(target, attachment),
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
                let has_others = self.is_2() || self.has_extension(Extension::OesFboRenderMipmap);
                if level != 0 && !(has_others && self.is_level(of, level)) {
                    self.fail(gl::INVALID_VALUE);
                    return false;
                }
                Command::FramebufferTexture2D {
                    target,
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

    /// `framebufferTextureLayer`. Whether the framebuffer has that layer of `texture` at
    /// `attachment` now.
    pub fn framebuffer_texture_layer(
        &mut self,
        target: u32,
        attachment: u32,
        texture: Option<&Texture>,
        level: i32,
        layer: i32,
    ) -> bool {
        self.end_local_storage();
        if let Some(texture) = texture
            && !self.may_use(texture.object(), gl::INVALID_OPERATION)
        {
            return false;
        }
        if !self.has_attachment(target, attachment) {
            return false;
        }
        let command = match texture {
            None => no_texture(target, attachment),
            Some(texture) => {
                let of = texture.target().unwrap_or(gl::NONE);
                let layers = self.limits_2.as_ref().and_then(|limits| match of {
                    gl::TEXTURE_2D_ARRAY => Some(limits.max_array_texture_layers),
                    gl::TEXTURE_3D => Some(limits.max_3d_texture_size),
                    _ => None,
                });
                let Some(layers) = layers else {
                    self.fail(gl::INVALID_OPERATION);
                    return false;
                };
                if !(0..layers).contains(&layer) || !self.is_level(of, level) {
                    self.fail(gl::INVALID_VALUE);
                    return false;
                }
                Command::FramebufferTextureLayer {
                    target,
                    attachment,
                    texture: texture.id(),
                    level,
                    layer,
                }
            }
        };
        self.run(&command);
        true
    }

    /// Whether a texture of `target` can have a `level`: each is half as large as the one
    /// before, and the last a pixel.
    fn is_level(&self, target: u32, level: i32) -> bool {
        let largest = match target {
            gl::TEXTURE_CUBE_MAP => self.limits.max_cube_map_texture_size,
            gl::TEXTURE_3D => {
                let limits = self.limits_2.as_ref();
                limits.map_or(0, |limits| limits.max_3d_texture_size)
            }
            _ => self.limits.max_texture_size,
        };
        let last = largest.checked_ilog2().unwrap_or(0);
        u32::try_from(level).is_ok_and(|level| level <= last)
    }

    /// `checkFramebufferStatus`: 0 if it is wrong to ask.
    pub fn framebuffer_status(&mut self, target: u32) -> u32 {
        if self.is_lost() {
            return gl::FRAMEBUFFER_UNSUPPORTED;
        }
        if !self.is_framebuffer_target(target) {
            return 0;
        }
        if self.framebuffer_of(target).is_none() {
            return gl::FRAMEBUFFER_COMPLETE;
        }
        let status = self.integers(Numbers::StatusOfFramebuffer { target });
        let status = status.first().map(|status| status.cast_unsigned());
        status.unwrap_or(gl::FRAMEBUFFER_UNSUPPORTED)
    }

    /// Whether the page may ask what the framebuffer bound to `target` has at `attachment`,
    /// which is wrong if not. Of WebGL 2's canvas it may, by other names.
    pub fn may_ask_of_attachment(&mut self, target: u32, attachment: u32) -> bool {
        if !self.is_2() {
            return self.has_attachment(target, attachment);
        }
        if !self.is_framebuffer_target(target) {
            return false;
        }
        if self.framebuffer_of(target).is_some() {
            return self.has_attachment(target, attachment);
        }
        self.is_right(matches!(attachment, gl::BACK | gl::DEPTH | gl::STENCIL)) && !self.is_lost()
    }

    /// `getFramebufferAttachmentParameter`, but for which object it is, which the page's
    /// framebuffer has. Whether it is right to ask comes first
    /// ([`may_ask_of_attachment`](Self::may_ask_of_attachment)).
    pub fn attachment_parameter(
        &mut self,
        target: u32,
        attachment: u32,
        name: u32,
        attached: Attached,
    ) -> Parameter {
        let parameter = if self.is_2() && self.framebuffer_of(target).is_none() {
            self.canvas_parameter(attachment, name)
        } else {
            match self.kind_of_attachment(attachment, name, attached) {
                Ok(Some(kind)) => {
                    let which = Numbers::OfAttachment {
                        target,
                        attachment,
                        name,
                    };
                    return self.asked(which, &kind);
                }
                Ok(None) if name == gl::FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE => {
                    Ok(Parameter::Enum(match attached {
                        Attached::Texture => gl::TEXTURE,
                        Attached::Renderbuffer => gl::RENDERBUFFER,
                        Attached::Nothing | Attached::Unlike => gl::NONE,
                    }))
                }
                Ok(None) => Ok(Parameter::None),
                Err(error) => Err(error),
            }
        };
        parameter.unwrap_or_else(|error| {
            self.fail(error);
            Parameter::None
        })
    }

    /// As what a page is told `name` of what a framebuffer has at `attachment`, or which
    /// error it is. None if the GPU process needn't be asked.
    fn kind_of_attachment(
        &self,
        attachment: u32,
        name: u32,
        attached: Attached,
    ) -> Result<Option<Kind>, u32> {
        let is_2 = self.is_2();
        let has = |extension| self.has_extension(extension);
        let is_texture = attached == Attached::Texture;
        let kind = match name {
            _ if attached == Attached::Unlike => return Err(gl::INVALID_OPERATION),
            gl::FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE => return Ok(None),
            _ if attached == Attached::Nothing => {
                return match name {
                    _ if !is_2 => Err(gl::INVALID_ENUM),
                    gl::FRAMEBUFFER_ATTACHMENT_OBJECT_NAME => Ok(None),
                    _ => Err(gl::INVALID_OPERATION),
                };
            }
            gl::FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE
            | gl::FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL
                if is_texture =>
            {
                Kind::Number
            }
            gl::FRAMEBUFFER_ATTACHMENT_TEXTURE_LAYER if is_texture && is_2 => Kind::Number,
            gl::FRAMEBUFFER_ATTACHMENT_ALPHA_SIZE
            | gl::FRAMEBUFFER_ATTACHMENT_BLUE_SIZE
            | gl::FRAMEBUFFER_ATTACHMENT_DEPTH_SIZE
            | gl::FRAMEBUFFER_ATTACHMENT_GREEN_SIZE
            | gl::FRAMEBUFFER_ATTACHMENT_RED_SIZE
            | gl::FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE
                if is_2 =>
            {
                Kind::Number
            }
            gl::FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING if is_2 || has(Extension::ExtSrgb) => {
                Kind::Enum
            }
            // A depth is of another than a stencil.
            gl::FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE
                if is_2 && attachment == gl::DEPTH_STENCIL_ATTACHMENT =>
            {
                return Err(gl::INVALID_OPERATION);
            }
            gl::FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE
                if is_2
                    || has(Extension::ExtColorBufferHalfFloat)
                    || has(Extension::WebglColorBufferFloat) =>
            {
                Kind::Enum
            }
            _ => return Err(gl::INVALID_ENUM),
        };
        Ok(Some(kind))
    }

    /// What `getFramebufferAttachmentParameter` tells of the canvas, or which error it is:
    /// what it has is as the page asked for it, whatever it is drawn with.
    fn canvas_parameter(&self, attachment: u32, name: u32) -> Result<Parameter, u32> {
        let Attributes {
            alpha,
            depth,
            stencil,
            ..
        } = self.attributes;
        let is_there = match attachment {
            gl::DEPTH => depth,
            gl::STENCIL => stencil,
            _ => true,
        };
        let bits = |of, bits| Parameter::Number(if of == attachment { bits } else { 0 });
        Ok(match name {
            gl::FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE if !is_there => Parameter::Enum(gl::NONE),
            _ if !is_there => return Err(gl::INVALID_OPERATION),
            gl::FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE => Parameter::Enum(gl::FRAMEBUFFER_DEFAULT),
            gl::FRAMEBUFFER_ATTACHMENT_ALPHA_SIZE => bits(gl::BACK, if alpha { 8 } else { 0 }),
            gl::FRAMEBUFFER_ATTACHMENT_BLUE_SIZE
            | gl::FRAMEBUFFER_ATTACHMENT_GREEN_SIZE
            | gl::FRAMEBUFFER_ATTACHMENT_RED_SIZE => bits(gl::BACK, 8),
            gl::FRAMEBUFFER_ATTACHMENT_DEPTH_SIZE => bits(gl::DEPTH, 24),
            gl::FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE => bits(gl::STENCIL, 8),
            gl::FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING => Parameter::Enum(gl::LINEAR),
            gl::FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE => Parameter::Enum(gl::UNSIGNED_NORMALIZED),
            _ => return Err(gl::INVALID_ENUM),
        })
    }

    /// `invalidateFramebuffer`, or `invalidateSubFramebuffer` of `area`: what the one that is
    /// bound to `target` has at `attachments` is needed no more.
    pub fn invalidate_framebuffer(
        &mut self,
        target: u32,
        attachments: &[u32],
        area: Option<[i32; 4]>,
    ) {
        self.end_local_storage();
        if self.is_framebuffer_target(target) {
            self.run(&Command::InvalidateFramebuffer {
                target,
                attachments: Data(bytemuck::cast_slice(attachments)),
                area,
            });
        }
    }

    /// `clearBufferfv` and those like it, of the first of `list` ([`values_to_clear`]).
    pub fn clear_buffer<T: Copy + Default>(
        &mut self,
        buffer: u32,
        index: i32,
        list: &[T],
        values: fn([T; 4]) -> ClearValues,
    ) {
        if !self.is_right(matches!(buffer, gl::COLOR | gl::DEPTH | gl::STENCIL)) {
            return;
        }
        let mut all = [T::default(); 4];
        let count = usize::try_from(values_to_clear(buffer)).unwrap_or(usize::MAX);
        let (Some(to), Some(list)) = (all.get_mut(..count), list.get(..count)) else {
            return self.fail(gl::INVALID_VALUE);
        };
        to.copy_from_slice(list);
        self.run(&Command::ClearBuffer {
            buffer,
            index,
            values: values(all),
        });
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

    /// Whether the renderbuffer bound to `target` can be of `format` and have so many
    /// `samples` a pixel, which is wrong if not: ANGLE has more. The format is the one that
    /// ANGLE has for it then.
    pub(crate) fn may_store(&mut self, target: u32, format: &mut u32, samples: i32) -> bool {
        let of_format = self.formats().renderbuffer(*format);
        if !self.has_renderbuffer(target) || !self.is_right(of_format.is_some()) {
            return false;
        }
        if of_format == Some(Samples::One) && samples > 0 {
            self.fail(gl::INVALID_OPERATION);
            return false;
        }
        if self.is_2() && *format == gl::DEPTH_STENCIL {
            *format = gl::DEPTH24_STENCIL8;
        }
        true
    }

    /// `getInternalformatParameter`: how many samples a pixel of a renderbuffer of `format`
    /// may have.
    pub fn internal_format_parameter(&mut self, target: u32, format: u32, name: u32) -> Parameter {
        // There is nothing else that a page may ask for.
        let is_one = target == gl::RENDERBUFFER && name == gl::SAMPLES;
        if self.is_lost() || !self.is_right(is_one) {
            return Parameter::None;
        }
        let samples = match format {
            // WebGL 1's name for one of WebGL 2's.
            gl::DEPTH_STENCIL => None,
            // What is drawn to may be of these, if it is a texture.
            gl::RGB | gl::RGBA => Some(Samples::One),
            _ => self.formats().renderbuffer(format),
        };
        match samples {
            Some(Samples::One) => Parameter::Numbers(Vec::new()),
            Some(Samples::Several) => {
                Parameter::Numbers(self.integers(Numbers::OfRenderbufferFormat { format, name }))
            }
            None => {
                self.fail(gl::INVALID_ENUM);
                Parameter::None
            }
        }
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
            gl::RENDERBUFFER_SAMPLES if self.is_2() => Kind::Number,
            _ => {
                self.fail(gl::INVALID_ENUM);
                return Parameter::None;
            }
        };
        self.asked(Numbers::OfRenderbuffer { name }, &kind)
    }

    /// `readPixels` to an array of the page's, of its kind, and to these bytes of it: what
    /// goes where. Where nothing is drawn to, the array stays as it is.
    pub fn read_pixels(
        &mut self,
        area: Area,
        array: Option<(ArrayKind, Range<usize>)>,
    ) -> Vec<ReadBack> {
        self.end_local_storage();
        let mut read = Vec::new();
        if self.is_lost() || !self.has_pixel_buffer(|bound| bound.pack, false) {
            return read;
        }
        let from = array.as_ref().map_or(0, |(_, bytes)| bytes.start);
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
                start: from
                    .saturating_add(layout.start(0, above))
                    .saturating_add(before),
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

    /// `readPixels` to the buffer that is bound for that, from `offset` on.
    pub fn read_pixels_to_buffer(&mut self, area: Area, offset: i64) {
        self.end_local_storage();
        let Some(offset) = self.offset(offset) else {
            return;
        };
        if !self.has_pixel_buffer(|bound| bound.pack, true) {
            return;
        }
        if let Err(error) = self.may_read(&area) {
            return self.fail(error);
        }
        self.run(&Command::ReadPixelsToBuffer {
            x: area.x,
            y: area.y,
            width: area.width,
            height: area.height,
            format: area.format,
            kind: area.kind,
            offset,
            params: self.pixel_store.pack,
        });
    }

    /// Whether a page may have pixels as `area` says, or that this is an error.
    fn may_read(&self, area: &Area) -> Result<(), u32> {
        let formats = self.formats();
        if formats.is_format_to_read(area.format) && formats.is_kind_to_read(area.kind) {
            Ok(())
        } else {
            Err(gl::INVALID_ENUM)
        }
    }

    /// What the canvas has on it, which the next frame would show: rows of RGBA, a byte each,
    /// with nothing between them, the top one first. None if the context is lost, or there is
    /// no memory for them.
    pub fn read_canvas(&mut self) -> Option<Vec<u8>> {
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
            let pixels = self.ask(Question::CanvasPixels(which), |answer| match answer {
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
    fn reading(
        &self,
        area: Area,
        array: Option<(ArrayKind, Range<usize>)>,
    ) -> Result<Reading, u32> {
        let (array, bytes) = array.ok_or(gl::INVALID_VALUE)?;
        self.may_read(&area)?;
        let pixel = self.formats().bytes_of_a_pixel(area.format, area.kind);
        let pixel = pixel.filter(|_| array.holds(area.kind));
        let pixel = pixel.ok_or(gl::INVALID_OPERATION)?;
        let side = |side| usize::try_from(side).map_err(|_| gl::INVALID_VALUE);
        let (width, height) = (side(area.width)?, side(area.height)?);
        let layout = Layout::new(pixel, [width, height, 1], &self.pixel_store.pack);
        // Wherever they aren't, there is no room for them.
        let layout = layout.filter(|layout| layout.len <= bytes.len());
        let layout = layout.ok_or(gl::INVALID_OPERATION)?;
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

/// How many numbers a color has, a depth or a stencil, which `buffer` says it is.
pub fn values_to_clear(buffer: u32) -> u32 {
    if buffer == gl::COLOR { 4 } else { 1 }
}

/// What has a framebuffer have nothing at `attachment`.
fn no_texture(target: u32, attachment: u32) -> Command<'static> {
    Command::FramebufferTexture2D {
        target,
        attachment,
        texture_target: gl::TEXTURE_2D,
        texture: None,
        level: 0,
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
