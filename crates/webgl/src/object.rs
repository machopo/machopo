//! What a page makes with its context: buffers, shaders, programs (Blink's
//! `WebGLObject`s). Each is one of the GPU process', by a number.
//!
//! The page may delete one, or let go of it, which a GC finds out. A shader or a program
//! that is deleted is there as long as a program has it, or the context draws with it:
//! the GPU process is told once it isn't.

use std::cell::{Cell, RefCell};
use std::iter::repeat_n;
use std::sync::{Arc, Mutex, PoisonError};

use protocol::webgl::{Attribute, BufferId, Command, Compiled, Linked, ProgramId, ShaderId};

use crate::{Answer, Context, Parameter, Question, gl};

/// Those that a page let go of without deleting them, for the context to delete.
// Shared by a context and its objects: a GC frees those on a thread of its own.
#[derive(Default)]
pub(crate) struct LetGo(Mutex<Vec<Command<'static>>>);

impl LetGo {
    pub(crate) fn take(&self) -> Vec<Command<'static>> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// What the kinds have in common.
pub struct Object {
    /// The number of its kind that it has in the GPU process.
    number: u32,
    let_go: Arc<LetGo>,
    /// How the GPU process is told that it is no more.
    delete: fn(u32) -> Command<'static>,
    /// How many have it that keep it though it is deleted.
    held: Cell<u32>,
    /// The page deleted it.
    is_deleted: Cell<bool>,
    /// The GPU process has it no more.
    is_gone: Cell<bool>,
}

impl Object {
    fn new(context: &mut Context, delete: fn(u32) -> Command<'static>) -> Self {
        Self {
            number: context.numbers.get_next(),
            let_go: Arc::clone(&context.let_go),
            delete,
            held: Cell::new(0),
            is_deleted: Cell::new(false),
            is_gone: Cell::new(false),
        }
    }

    pub fn is_deleted(&self) -> bool {
        self.is_deleted.get()
    }

    /// Whether there is none any more, neither for the page nor for whoever had it.
    pub fn is_gone(&self) -> bool {
        self.is_gone.get()
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        if !self.is_gone.get() {
            let command = (self.delete)(self.number);
            let mut let_go = self.let_go.0.lock().unwrap_or_else(PoisonError::into_inner);
            let_go.push(command);
        }
    }
}

impl Context {
    /// Whether the page may use `object`, which has to be this context's: else it is
    /// wrong. Nothing may be used once the context is lost.
    fn may_use(&mut self, object: &Object, if_gone: u32) -> bool {
        if object.is_gone() {
            self.fail(if_gone);
        } else if !self.owns(object) {
            self.fail(gl::INVALID_OPERATION);
        } else {
            return !self.is_lost();
        }
        false
    }

    /// Whether `object` is of this context, and not of another.
    pub fn owns(&self, object: &Object) -> bool {
        Arc::ptr_eq(&self.let_go, &object.let_go)
    }

    /// The page deletes `object`. Whether it did, and hadn't before.
    fn delete(&mut self, object: &Object) -> bool {
        if self.is_lost() {
            return false;
        }
        if !self.owns(object) {
            self.fail(gl::INVALID_OPERATION);
            return false;
        }
        if object.is_deleted.replace(true) {
            return false;
        }
        self.end(object);
        true
    }

    /// Tells the GPU process if `object` is deleted and nobody has it.
    fn end(&mut self, object: &Object) {
        if object.is_deleted.get() && object.held.get() == 0 {
            object.is_gone.set(true);
            self.run(&(object.delete)(object.number));
        }
    }

    fn hold(object: &Object) {
        // By each program, and by the context.
        object.held.set(object.held.get().saturating_add(1));
    }

    fn release(&mut self, object: &Object) {
        object.held.set(object.held.get().saturating_sub(1));
        self.end(object);
    }
}

/// A `WebGLBuffer`.
pub struct Buffer {
    object: Object,
    /// The target that it was first bound to, which stays its own: what indices are read
    /// from is checked, and may be written by nothing else.
    target: Cell<Option<u32>>,
}

impl Buffer {
    fn id(&self) -> BufferId {
        BufferId(self.object.number)
    }

    pub fn is_deleted(&self) -> bool {
        self.object.is_deleted()
    }
}

impl Context {
    /// `createBuffer`. None once the context is lost, as of the others.
    pub fn create_buffer(&mut self) -> Option<Buffer> {
        if self.is_lost() {
            return None;
        }
        let delete = |number| Command::DeleteBuffer {
            buffer: BufferId(number),
        };
        let buffer = Buffer {
            object: Object::new(self, delete),
            target: Cell::new(None),
        };
        self.run(&Command::CreateBuffer {
            buffer: buffer.id(),
        });
        Some(buffer)
    }

    /// `deleteBuffer`. Whether it is deleted now, and wasn't: whoever had it bound has
    /// it no more.
    pub fn delete_buffer(&mut self, buffer: &Buffer) -> bool {
        self.delete(&buffer.object)
    }

    /// `isBuffer`: it is none before it is bound for the first time.
    pub fn is_buffer(&self, buffer: &Buffer) -> bool {
        self.has(&buffer.object) && buffer.target.get().is_some()
    }

    fn has(&self, object: &Object) -> bool {
        !self.is_lost() && self.owns(object) && !object.is_gone()
    }

    /// `bindBuffer`. Whether `target` has `buffer` now.
    pub fn bind_buffer(&mut self, target: u32, buffer: Option<&Buffer>) -> bool {
        if let Some(buffer) = buffer
            && !self.may_use(&buffer.object, gl::INVALID_OPERATION)
        {
            return false;
        }
        if !matches!(target, gl::ARRAY_BUFFER | gl::ELEMENT_ARRAY_BUFFER) {
            self.fail(gl::INVALID_ENUM);
            return false;
        }
        if let Some(buffer) = buffer {
            if buffer.target.get().is_some_and(|first| first != target) {
                self.fail(gl::INVALID_OPERATION);
                return false;
            }
            buffer.target.set(Some(target));
        }
        let buffer = buffer.map(Buffer::id);
        self.run(&Command::BindBuffer { target, buffer });
        !self.is_lost()
    }
}

/// A `WebGLShader`.
pub struct Shader {
    object: Object,
    kind: u32,
    /// As the page gave it.
    // Lent to nobody: set and copied by the calls here.
    source: RefCell<String>,
    /// How compiling it went, once that was asked for.
    compiled: RefCell<Option<Compiled>>,
}

impl Shader {
    fn id(&self) -> ShaderId {
        ShaderId(self.object.number)
    }

    /// `GL_VERTEX_SHADER` or `GL_FRAGMENT_SHADER`.
    pub fn kind(&self) -> u32 {
        self.kind
    }

    pub fn is_deleted(&self) -> bool {
        self.object.is_deleted()
    }
}

impl Context {
    /// `createShader`.
    pub fn create_shader(&mut self, kind: u32) -> Option<Shader> {
        if self.is_lost() {
            return None;
        }
        if !matches!(kind, gl::VERTEX_SHADER | gl::FRAGMENT_SHADER) {
            self.fail(gl::INVALID_ENUM);
            return None;
        }
        let delete = |number| Command::DeleteShader {
            shader: ShaderId(number),
        };
        let shader = Shader {
            object: Object::new(self, delete),
            kind,
            source: RefCell::default(),
            compiled: RefCell::default(),
        };
        self.run(&Command::CreateShader {
            shader: shader.id(),
            kind,
        });
        Some(shader)
    }

    /// `deleteShader`: the programs that have it keep it.
    pub fn delete_shader(&mut self, shader: &Shader) {
        self.delete(&shader.object);
    }

    /// `isShader`.
    pub fn is_shader(&self, shader: &Shader) -> bool {
        self.has(&shader.object)
    }

    /// Whether the page may use `shader`: also one that it deleted, while a program has
    /// it.
    pub fn may_use_shader(&mut self, shader: &Shader) -> bool {
        self.may_use(&shader.object, gl::INVALID_VALUE)
    }

    /// `shaderSource`.
    pub fn shader_source(&mut self, shader: &Shader, source: &str) {
        if !self.may_use_shader(shader) {
            return;
        }
        source.clone_into(&mut shader.source.borrow_mut());
        // OpenGL ES has no letters but ASCII's: each other is a `?`, as in Blink, which the
        // compiler finds unless it is in a comment.
        let ascii = |c: char| repeat_n(if c.is_ascii() { c } else { '?' }, c.len_utf16());
        let replaced: String;
        let source = if source.is_ascii() {
            source
        } else {
            replaced = source.chars().flat_map(ascii).collect();
            &replaced
        };
        let shader = shader.id();
        self.run(&Command::ShaderSource { shader, source });
    }

    /// `getShaderSource`.
    pub fn source_of_shader(&mut self, shader: &Shader) -> Option<String> {
        self.may_use_shader(shader)
            .then(|| shader.source.borrow().clone())
    }

    /// `compileShader`: the page goes on meanwhile.
    pub fn compile_shader(&mut self, shader: &Shader) {
        if self.may_use_shader(shader) {
            shader.compiled.take();
            self.run(&Command::CompileShader {
                shader: shader.id(),
            });
        }
    }

    /// What `of` it is wanted of how compiling `shader` went last, which is waited for the
    /// first time.
    pub fn compiled<T>(&mut self, shader: &Shader, of: impl FnOnce(&Compiled) -> T) -> Option<T> {
        if !self.may_use_shader(shader) {
            return None;
        }
        if shader.compiled.borrow().is_none() {
            let compiled = self.ask(Question::Compiled(shader.id()), |answer| match answer {
                Answer::Compiled(compiled) => Some(compiled),
                _ => None,
            })?;
            shader.compiled.replace(Some(compiled));
        }
        shader.compiled.borrow().as_ref().map(of)
    }
}

impl Context {
    /// `getShaderParameter`.
    pub fn shader_parameter(&mut self, shader: &Shader, name: u32) -> Parameter {
        if !self.may_use_shader(shader) {
            return Parameter::None;
        }
        match name {
            gl::DELETE_STATUS => Parameter::Bool(shader.is_deleted()),
            gl::SHADER_TYPE => Parameter::Enum(shader.kind),
            gl::COMPILE_STATUS => {
                let is_ok = self.compiled(shader, |compiled| compiled.is_ok);
                is_ok.map_or(Parameter::None, Parameter::Bool)
            }
            _ => {
                self.fail(gl::INVALID_ENUM);
                Parameter::None
            }
        }
    }
}

/// A `WebGLProgram`, but for its shaders, which are its owner's to keep.
pub struct Program {
    object: Object,
    /// How linking it went, once that was asked for.
    linked: RefCell<Option<Linked>>,
}

impl Program {
    fn id(&self) -> ProgramId {
        ProgramId(self.object.number)
    }

    pub fn is_deleted(&self) -> bool {
        self.object.is_deleted()
    }

    /// Whether there is none any more: it has no shaders then.
    pub fn is_gone(&self) -> bool {
        self.object.is_gone()
    }
}

impl Context {
    /// `createProgram`.
    pub fn create_program(&mut self) -> Option<Program> {
        if self.is_lost() {
            return None;
        }
        let delete = |number| Command::DeleteProgram {
            program: ProgramId(number),
        };
        let program = Program {
            object: Object::new(self, delete),
            linked: RefCell::default(),
        };
        self.run(&Command::CreateProgram {
            program: program.id(),
        });
        Some(program)
    }

    /// `deleteProgram`: the context goes on drawing with it, if it does.
    pub fn delete_program(&mut self, program: &Program) {
        self.delete(&program.object);
    }

    /// `isProgram`.
    pub fn is_program(&self, program: &Program) -> bool {
        self.has(&program.object)
    }

    /// Whether the page may use `program`: also one that it deleted, while the context
    /// draws with it.
    pub fn may_use_program(&mut self, program: &Program) -> bool {
        self.may_use(&program.object, gl::INVALID_VALUE)
    }

    /// `program` has `shader`, which both may be used. It has none of its kind.
    pub fn attach_shader(&mut self, program: &Program, shader: &Shader) {
        Self::hold(&shader.object);
        self.run(&Command::AttachShader {
            program: program.id(),
            shader: shader.id(),
        });
    }

    /// `program`, which is gone, has `shader` no more.
    pub fn release_shader(&mut self, shader: &Shader) {
        self.release(&shader.object);
    }

    /// `linkProgram`: the page goes on meanwhile.
    pub fn link_program(&mut self, program: &Program) {
        if self.may_use_program(program) {
            program.linked.take();
            self.run(&Command::LinkProgram {
                program: program.id(),
            });
        }
    }

    /// What `of` it is wanted of how linking `program` went last, which is waited for the
    /// first time.
    pub fn linked<T>(&mut self, program: &Program, of: impl FnOnce(&Linked) -> T) -> Option<T> {
        if !self.may_use_program(program) {
            return None;
        }
        if program.linked.borrow().is_none() {
            let linked = self.ask(Question::Linked(program.id()), |answer| match answer {
                Answer::Linked(linked) => Some(linked),
                _ => None,
            })?;
            program.linked.replace(Some(linked));
        }
        program.linked.borrow().as_ref().map(of)
    }

    /// `getProgramParameter` of `program`, which has so many shaders.
    pub fn program_parameter(&mut self, program: &Program, name: u32, shaders: i32) -> Parameter {
        if !self.may_use_program(program) {
            return Parameter::None;
        }
        match name {
            gl::DELETE_STATUS => Parameter::Bool(program.is_deleted()),
            gl::ATTACHED_SHADERS => Parameter::Number(shaders),
            gl::LINK_STATUS => {
                let is_ok = self.linked(program, |linked| linked.is_ok);
                is_ok.map_or(Parameter::None, Parameter::Bool)
            }
            gl::ACTIVE_ATTRIBUTES => {
                let count = self.linked(program, |linked| linked.attributes.len());
                let count = count.map(|count| i32::try_from(count).unwrap_or(i32::MAX));
                count.map_or(Parameter::None, Parameter::Number)
            }
            _ => {
                self.fail(gl::INVALID_ENUM);
                Parameter::None
            }
        }
    }

    /// `getAttribLocation`: -1 if `program` has none that is called `name`.
    pub fn attribute_location(&mut self, program: &Program, name: &str) -> i32 {
        const NONE: i32 = -1;
        if !self.may_use_program(program) {
            return NONE;
        }
        // WebGL 1's.
        const LONGEST: usize = 256;
        if name.len() > LONGEST || !name.bytes().all(is_of_a_shader) {
            self.fail(gl::INVALID_VALUE);
            return NONE;
        }
        let location = self.linked(program, |linked| {
            let is_it = |of: &&Attribute| of.name.as_str() == name;
            let of_it = || linked.attributes.iter().find(is_it);
            linked
                .is_ok
                .then(|| of_it().map_or(NONE, |attribute| attribute.location))
        });
        let Some(location) = location else {
            return NONE;
        };
        location.unwrap_or_else(|| {
            self.fail(gl::INVALID_OPERATION);
            NONE
        })
    }

    /// `useProgram`, in place of `before`. Whether it draws with `program` now.
    pub fn use_program(&mut self, program: Option<&Program>, before: Option<&Program>) -> bool {
        if self.is_lost() {
            return false;
        }
        if let Some(program) = program {
            let Some(is_ok) = self.linked(program, |linked| linked.is_ok) else {
                return false;
            };
            if !is_ok {
                self.fail(gl::INVALID_OPERATION);
                return false;
            }
        }
        // Pages say so again and again.
        if program.map(Program::id) == before.map(Program::id) {
            return true;
        }
        if let Some(program) = program {
            Self::hold(&program.object);
        }
        let id = program.map(Program::id);
        self.run(&Command::UseProgram { program: id });
        if let Some(before) = before {
            self.release(&before.object);
        }
        true
    }
}

/// Whether OpenGL ES has `letter` in a shader.
fn is_of_a_shader(letter: u8) -> bool {
    match letter {
        b'"' | b'$' | b'`' | b'@' | b'\\' | b'\'' => false,
        b' '..=b'~' | b'\t'..=b'\r' => true,
        _ => false,
    }
}
