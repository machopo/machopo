//! Where a page keeps from where its vertices are read (Blink's `WebGLVertexArrayObjectOES`):
//! which buffers those are, the DOM's object has.

use std::cell::Cell;

use protocol::webgl::VertexArrayId;

use crate::object::Object;
use crate::{Command, Context, gl};

/// A `WebGLVertexArrayObjectOES`.
pub struct VertexArray {
    object: Object,
    was_bound: Cell<bool>,
}

impl VertexArray {
    fn id(&self) -> VertexArrayId {
        VertexArrayId(self.object.number)
    }

    pub fn is_deleted(&self) -> bool {
        self.object.is_deleted()
    }
}

impl Context {
    /// `createVertexArrayOES`.
    pub fn create_vertex_array(&mut self) -> Option<VertexArray> {
        if self.is_lost() {
            return None;
        }
        let delete = |number| Command::DeleteVertexArray {
            array: VertexArrayId(number),
        };
        let array = VertexArray {
            object: Object::new(self, delete),
            was_bound: Cell::new(false),
        };
        self.run(&Command::CreateVertexArray { array: array.id() });
        Some(array)
    }

    /// `deleteVertexArrayOES`. Whether it is deleted now, and wasn't: if it was bound, the
    /// context has its own again.
    pub fn delete_vertex_array(&mut self, array: &VertexArray) -> bool {
        self.delete(&array.object)
    }

    /// `isVertexArrayOES`: it is none before it is bound for the first time.
    pub fn is_vertex_array(&self, array: &VertexArray) -> bool {
        self.has(&array.object) && array.was_bound.get()
    }

    /// `bindVertexArrayOES`. Whether vertices are read as `array` says now, where none is the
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
