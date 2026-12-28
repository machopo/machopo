//! Where a page keeps from where its vertices are read (Blink's
//! `WebGLVertexArrayObjectBase`): which buffers those are, the DOM's object has.

use std::cell::Cell;

use protocol::webgl::VertexArrayId;

use crate::object::Object;
use crate::{Command, Context, WebGlVersion, gl};

/// A `WebGLVertexArrayObject`, or in WebGL 1 the extension's `WebGLVertexArrayObjectOES`.
pub struct VertexArray {
    object: Object,
    version: WebGlVersion,
    was_bound: Cell<bool>,
}

impl VertexArray {
    fn id(&self) -> VertexArrayId {
        VertexArrayId(self.object.number)
    }

    pub fn is_deleted(&self) -> bool {
        self.object.is_deleted()
    }

    /// Of the context that made it.
    pub fn version(&self) -> WebGlVersion {
        self.version
    }

    /// One that can't be used: what an extension makes that a page has of a context that was
    /// lost since.
    pub fn of_none() -> Self {
        Self {
            object: Object::of_none(delete),
            version: WebGlVersion::One,
            was_bound: Cell::new(false),
        }
    }
}

fn delete(number: u32) -> Command<'static> {
    let array = VertexArrayId(number);
    Command::DeleteVertexArray { array }
}

impl Context {
    /// `createVertexArray`.
    pub fn create_vertex_array(&mut self) -> VertexArray {
        let array = VertexArray {
            object: Object::new(self, delete),
            version: self.version,
            was_bound: Cell::new(false),
        };
        self.run(&Command::CreateVertexArray { array: array.id() });
        array
    }

    /// `deleteVertexArray`. Whether it is deleted now, and wasn't: if it was bound, the
    /// context has its own again.
    pub fn delete_vertex_array(&mut self, array: &VertexArray) -> bool {
        self.delete(&array.object)
    }

    /// `isVertexArray`: it is none before it is bound for the first time.
    pub fn is_vertex_array(&self, array: &VertexArray) -> bool {
        self.has(&array.object) && array.was_bound.get()
    }

    /// `bindVertexArray`. Whether vertices are read as `array` says now, where none is the
    /// context's own.
    pub fn bind_vertex_array(&mut self, array: Option<&VertexArray>) -> bool {
        if let Some(array) = array {
            if !self.may_use(&array.object, gl::INVALID_OPERATION) {
                return false;
            }
            array.was_bound.set(true);
        }
        self.run(&Command::BindVertexArray {
            array: array.map(VertexArray::id),
        });
        !self.is_lost()
    }
}
