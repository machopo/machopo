//! A context's buffers (Blink's `WebGLBuffer`): what a page fills them with, and reads back.

use std::cell::Cell;
use std::ops::Range;

use protocol::webgl::{BufferId, BytesOf, Data, MAX_DATA_BYTES, MAX_READ_BYTES, Numbers};

use crate::object::Object;
use crate::parameter::Kind;
use crate::{Answer, Command, Context, Parameter, Question, ReadBack, gl};

/// A `WebGLBuffer`.
pub struct Buffer {
    pub(crate) object: Object,
    /// Whether it is one of indices, which what it is first bound to says, and which it stays:
    /// what indices are read from is checked, and may be written as nothing else.
    is_of_indices: Cell<Option<bool>>,
}

impl Buffer {
    pub(crate) fn id(&self) -> BufferId {
        BufferId(self.object.number)
    }

    pub fn is_deleted(&self) -> bool {
        self.object.is_deleted()
    }
}

/// What a page's calls that have pixels in an array would have them in instead, if it is
/// bound: which they are wrong with then (WebGL 2's).
#[derive(Default)]
pub(crate) struct PixelBuffers {
    /// Pixels are read to it.
    pub(crate) pack: Option<BufferId>,
    /// Textures are filled from it.
    pub(crate) unpack: Option<BufferId>,
}

impl PixelBuffers {
    fn of(&mut self, target: u32) -> Option<&mut Option<BufferId>> {
        match target {
            gl::PIXEL_PACK_BUFFER => Some(&mut self.pack),
            gl::PIXEL_UNPACK_BUFFER => Some(&mut self.unpack),
            _ => None,
        }
    }
}

impl Context {
    /// `createBuffer`. There is one also of a context that is lost, as of the other kinds,
    /// for a page that doesn't expect none: it can't be used, also once there is another.
    pub fn create_buffer(&mut self) -> Buffer {
        let delete = |number| Command::DeleteBuffer {
            buffer: BufferId(number),
        };
        let buffer = Buffer {
            object: Object::new(self, delete),
            is_of_indices: Cell::new(None),
        };
        self.run(&Command::CreateBuffer {
            buffer: buffer.id(),
        });
        buffer
    }

    /// `deleteBuffer`. Whether it is deleted now, and wasn't: whoever had it bound has
    /// it no more.
    pub fn delete_buffer(&mut self, buffer: &Buffer) -> bool {
        let is_deleted = self.delete(&buffer.object);
        if is_deleted {
            let PixelBuffers { pack, unpack } = &mut self.pixel_buffers;
            for bound in [pack, unpack] {
                bound.take_if(|bound| *bound == buffer.id());
            }
        }
        is_deleted
    }

    /// `isBuffer`: it is none before it is bound for the first time.
    pub fn is_buffer(&self, buffer: &Buffer) -> bool {
        self.has(&buffer.object) && buffer.is_of_indices.get().is_some()
    }

    /// Whether a buffer can be bound to `target`, which is wrong if not: ANGLE has more.
    pub(crate) fn may_be_target(&mut self, target: u32) -> bool {
        let is_one = match target {
            gl::ARRAY_BUFFER | gl::ELEMENT_ARRAY_BUFFER => true,
            gl::COPY_READ_BUFFER
            | gl::COPY_WRITE_BUFFER
            | gl::PIXEL_PACK_BUFFER
            | gl::PIXEL_UNPACK_BUFFER
            | gl::TRANSFORM_FEEDBACK_BUFFER
            | gl::UNIFORM_BUFFER => self.is_2(),
            _ => false,
        };
        if !is_one {
            self.fail(gl::INVALID_ENUM);
        }
        is_one
    }

    /// Whether the page may bind `buffer`, if it is one at all.
    pub(crate) fn may_bind(&mut self, buffer: Option<&Buffer>) -> bool {
        buffer.is_none_or(|buffer| self.may_use(&buffer.object, gl::INVALID_OPERATION))
    }

    /// Whether `buffer` is of the kind that `target` has, which is wrong if not: it is of
    /// that from now on if it was of none.
    pub(crate) fn may_have(&mut self, target: u32, buffer: Option<&Buffer>) -> bool {
        let Some(buffer) = buffer else {
            return true;
        };
        let is_for_indices = target == gl::ELEMENT_ARRAY_BUFFER;
        let is_right = match buffer.is_of_indices.get() {
            None => {
                buffer.is_of_indices.set(Some(is_for_indices));
                true
            }
            // Copying is for both, if not from one to the other.
            Some(_) if matches!(target, gl::COPY_READ_BUFFER | gl::COPY_WRITE_BUFFER) => true,
            Some(is) => is == is_for_indices,
        };
        if !is_right {
            self.fail(gl::INVALID_OPERATION);
        }
        is_right
    }

    /// `bindBuffer`. Whether `target` has `buffer` now.
    pub fn bind_buffer(&mut self, target: u32, buffer: Option<&Buffer>) -> bool {
        if !self.may_bind(buffer) || !self.may_be_target(target) || !self.may_have(target, buffer) {
            return false;
        }
        let buffer = buffer.map(Buffer::id);
        if let Some(bound) = self.pixel_buffers.of(target) {
            *bound = buffer;
        }
        self.run(&Command::BindBuffer { target, buffer });
        !self.is_lost()
    }

    /// Whether a page may call what has pixels in a buffer, if it `is` one of these, or else
    /// in an array: that is wrong if none is bound for them, or one is.
    pub(crate) fn has_pixel_buffer(
        &mut self,
        of: fn(&PixelBuffers) -> Option<BufferId>,
        is: bool,
    ) -> bool {
        let is_right = of(&self.pixel_buffers).is_some() == is;
        if !is_right {
            self.fail(gl::INVALID_OPERATION);
        }
        is_right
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
        if self.buffer_data_of_size(target, size, usage) {
            self.buffer_sub_data(target, 0, data);
        }
    }

    /// `bufferData` of zeros. False if there can't be so many: 32 bits are to hold it, as
    /// Chromium's client has it. Direct3D has no buffer as large, and the driver would give up
    /// the context rather than say so.
    pub fn buffer_data_of_size(&mut self, target: u32, size: i64, usage: u32) -> bool {
        if size > i64::from(i32::MAX) {
            self.fail(gl::INVALID_OPERATION);
            return false;
        }
        self.run(&Command::BufferData {
            target,
            size,
            usage,
        });
        true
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

    /// `getBufferSubData`: the bytes from `offset` on of `buffer`, which is bound to `target`,
    /// for those of a page's array that are `to`. None of them if they aren't all there.
    pub fn read_buffer(
        &mut self,
        target: u32,
        offset: i64,
        buffer: Option<&Buffer>,
        to: Option<Range<usize>>,
    ) -> Vec<ReadBack> {
        let error = if offset < 0 {
            gl::INVALID_VALUE
        } else if !self.may_be_target(target) {
            return Vec::new();
        } else if buffer.is_none() {
            gl::INVALID_OPERATION
        } else {
            let read = to.map(|to| self.pieces_of_buffer(target, offset, to));
            match read {
                // Nothing of it, if the last of it isn't there: that is told to the page, or
                // the context is lost.
                Some(read) => return read.unwrap_or_default(),
                None => gl::INVALID_VALUE,
            }
        };
        self.fail(error);
        Vec::new()
    }

    fn pieces_of_buffer(
        &mut self,
        target: u32,
        offset: i64,
        to: Range<usize>,
    ) -> Option<Vec<ReadBack>> {
        let starts = to.clone().step_by(MAX_READ_BYTES);
        let mut read = Vec::with_capacity(starts.len());
        // The last first: if that is there, all are.
        for start in starts.rev() {
            let len = to.end.saturating_sub(start).min(MAX_READ_BYTES);
            let before = i64::try_from(start.saturating_sub(to.start)).ok()?;
            let which = BytesOf {
                target,
                // What is beyond 63 bits is beyond each buffer.
                offset: offset.saturating_add(before),
                bytes: u32::try_from(len).ok()?,
            };
            let bytes = self.ask(Question::BufferBytes(which), |answer| match answer {
                Answer::BufferBytes(bytes) => Some(bytes),
                _ => None,
            })??;
            read.push(ReadBack::at(start, bytes));
        }
        Some(read)
    }

    /// `getBufferParameter`.
    pub fn buffer_parameter(&mut self, target: u32, name: u32) -> Parameter {
        if self.is_lost() || !self.may_be_target(target) {
            return Parameter::None;
        }
        let kind = match name {
            gl::BUFFER_SIZE => Kind::Number,
            gl::BUFFER_USAGE => Kind::Enum,
            _ => {
                self.fail(gl::INVALID_ENUM);
                return Parameter::None;
            }
        };
        self.asked(Numbers::OfBuffer { target, name }, &kind)
    }
}
