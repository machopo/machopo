//! A program, and what its shaders read (Blink's `WebGLProgram`, and Chromium's
//! `ProgramInfoManager`): that is told all at once, when a page asks for the first of it
//! after the program is linked, as pages ask for each uniform.

use std::cell::{Cell, RefCell};
use std::ops::Range;

use bytemuck::NoUninit;
use protocol::BoundedString;
use protocol::webgl::{ActiveInfo, Data, Linked, MAX_DATA_BYTES, Numbers, ProgramId, UniformKind};

use crate::object::{Object, Shader};
use crate::parameter::Kind;
use crate::{Answer, Command, Context, Parameter, Question, WebGlVersion, gl};

/// A `WebGLProgram`, but for its shaders, which are its owner's to keep.
pub struct Program {
    object: Object,
    /// How linking it went, once that was asked for.
    // Lent to nobody: set and looked at by the calls here.
    linked: RefCell<Option<Linked>>,
    /// Which linking was the last, by a number that no other of the context's has: each has
    /// uniforms of its own.
    link: Cell<u32>,
}

/// Where a program has a uniform, from one linking of it to the next (`WebGLUniformLocation`,
/// but for the program, which is its owner's to keep).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UniformLocation {
    link: u32,
    location: i32,
}

/// Which of an array's numbers a page means: those from `offset` on, so many of them, or
/// all if `length` is 0. WebGL 1 has no other than all. An offset that is less than 0 is
/// beyond each array, as the page gave it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Slice {
    pub offset: u64,
    pub length: u32,
}

impl Slice {
    pub const ALL: Self = Self {
        offset: 0,
        length: 0,
    };

    /// Those of `all`. None if there aren't as many, or none at all.
    pub fn of<T>(self, all: &[T]) -> Option<&[T]> {
        let rest = all.get(usize::try_from(self.offset).ok()?..)?;
        let some = match self.length {
            0 => rest,
            length => rest.get(..usize::try_from(length).ok()?)?,
        };
        (!some.is_empty()).then_some(some)
    }

    /// Which bytes those are of an array that has `len`, `element` each: also if there are
    /// none. None if there aren't as many.
    pub fn bytes(self, element: usize, len: usize) -> Option<Range<usize>> {
        let of = |count: usize| count.checked_mul(element);
        let start = of(usize::try_from(self.offset).ok()?)?;
        let end = match self.length {
            0 => len,
            length => start.checked_add(of(usize::try_from(length).ok()?)?)?,
        };
        (start <= end && end <= len).then_some(start..end)
    }
}

impl Program {
    pub(crate) fn id(&self) -> ProgramId {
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
    pub fn create_program(&mut self) -> Program {
        let delete = |number| Command::DeleteProgram {
            program: ProgramId(number),
        };
        let program = Program {
            object: Object::new(self, delete),
            linked: RefCell::default(),
            link: Cell::default(),
        };
        self.run(&Command::CreateProgram {
            program: program.id(),
        });
        program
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

    /// `program` has `shader`, which both may be used, no more.
    pub fn detach_shader(&mut self, program: &Program, shader: &Shader) {
        self.run(&Command::DetachShader {
            program: program.id(),
            shader: shader.id(),
        });
        self.release_shader(shader);
    }

    /// `program`, which is gone, has `shader` no more.
    pub fn release_shader(&mut self, shader: &Shader) {
        self.release(&shader.object);
    }

    /// `linkProgram`: the page goes on meanwhile.
    pub fn link_program(&mut self, program: &Program) {
        if self.may_use_program(program) && self.may_link(program.id()) {
            program.linked.take();
            program.link.set(self.links.get_next());
            self.run(&Command::LinkProgram {
                program: program.id(),
            });
        }
    }

    /// `validateProgram`.
    pub fn validate_program(&mut self, program: &Program) {
        if self.may_use_program(program) {
            // It is linked as it was, but that is told together with what this finds.
            program.linked.take();
            self.run(&Command::ValidateProgram {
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
        // That one is told of a context that is lost, too.
        let is_right = self.may_use_program(program);
        if !is_right && (!self.is_lost() || name != gl::COMPLETION_STATUS) {
            return Parameter::None;
        }
        match name {
            gl::COMPLETION_STATUS => {
                let is_known = program.linked.borrow().is_some();
                self.completion(is_known, Question::IsLinked(program.id()))
            }
            gl::DELETE_STATUS => Parameter::Bool(program.is_deleted()),
            gl::ATTACHED_SHADERS => Parameter::Number(shaders),
            gl::LINK_STATUS => {
                let is_ok = self.linked(program, |linked| linked.is_ok);
                is_ok.map_or(Parameter::None, Parameter::Bool)
            }
            gl::VALIDATE_STATUS => {
                let is_valid = self.linked(program, |linked| linked.is_valid);
                is_valid.map_or(Parameter::None, Parameter::Bool)
            }
            gl::ACTIVE_ATTRIBUTES => self.count(program, |linked| linked.attributes.len()),
            gl::ACTIVE_UNIFORMS => self.count(program, |linked| linked.uniforms.len()),
            gl::ACTIVE_UNIFORM_BLOCKS if self.is_2() => {
                self.count(program, |linked| linked.blocks.len())
            }
            gl::TRANSFORM_FEEDBACK_VARYINGS if self.is_2() => {
                self.count(program, |linked| linked.varyings.len())
            }
            gl::TRANSFORM_FEEDBACK_BUFFER_MODE if self.is_2() => {
                let mode = self.linked(program, |linked| linked.varyings_mode);
                mode.map_or(Parameter::None, Parameter::Enum)
            }
            _ => {
                self.fail(gl::INVALID_ENUM);
                Parameter::None
            }
        }
    }

    fn count(&mut self, program: &Program, count: fn(&Linked) -> usize) -> Parameter {
        let count = self.linked(program, count);
        let count = count.map(|count| i32::try_from(count).unwrap_or(i32::MAX));
        count.map_or(Parameter::None, Parameter::Number)
    }

    /// `getActiveAttrib`.
    pub fn active_attribute(&mut self, program: &Program, index: u32) -> Option<ActiveInfo> {
        self.active(program, index, |linked| &linked.attributes)
    }

    /// `getActiveUniform`.
    pub fn active_uniform(&mut self, program: &Program, index: u32) -> Option<ActiveInfo> {
        self.active(program, index, |linked| &linked.uniforms)
    }

    pub(crate) fn active(
        &mut self,
        program: &Program,
        index: u32,
        all: fn(&Linked) -> &[ActiveInfo],
    ) -> Option<ActiveInfo> {
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        let info = self.linked(program, |linked| all(linked).get(index).cloned())?;
        if info.is_none() {
            self.fail(gl::INVALID_VALUE);
        }
        info
    }

    /// Whether a shader may have something that is called `name`, which is wrong if not.
    pub(crate) fn may_be_name(&mut self, name: &str) -> bool {
        let longest = match self.version {
            WebGlVersion::One => 256,
            WebGlVersion::Two => 1024,
        };
        let is_one = name.len() <= longest && name.bytes().all(is_of_a_shader);
        if !is_one {
            self.fail(gl::INVALID_VALUE);
        }
        is_one
    }

    /// `bindAttribLocation`, from when it is linked next.
    pub fn bind_attribute_location(&mut self, program: &Program, index: u32, name: &str) {
        if !self.may_use_program(program) || !self.may_be_name(name) {
            return;
        }
        if ["gl_", "webgl_", "_webgl_"]
            .iter()
            .any(|own| name.starts_with(own))
        {
            return self.fail(gl::INVALID_OPERATION);
        }
        self.run(&Command::BindAttribLocation {
            program: program.id(),
            index,
            name,
        });
    }

    /// `getAttribLocation`: -1 if `program` has none that is called `name`.
    pub fn attribute_location(&mut self, program: &Program, name: &str) -> i32 {
        let location = self.location(program, name, |linked| {
            let is_it = |attribute: &&ActiveInfo| attribute.name.as_str() == name;
            Some(linked.attributes.iter().find(is_it)?.location)
        });
        location.unwrap_or(-1)
    }

    /// `getUniformLocation`. None as well if `program` has none that is called `name`, or
    /// it is one of OpenGL's own.
    pub fn uniform_location(&mut self, program: &Program, name: &str) -> Option<UniformLocation> {
        let of = |linked: &Linked| location_of_uniform(&linked.uniforms, name);
        let location = self.location(program, name, of)?;
        (location >= 0).then(|| UniformLocation {
            link: program.link.get(),
            location,
        })
    }

    /// `getFragDataLocation`: -1 if `program` has no output that is called `name`.
    pub fn output_location(&mut self, program: &Program, name: &str) -> i32 {
        if !self.may_use_program(program) {
            return -1;
        }
        // Nothing has a longer one.
        let Ok(name) = BoundedString::try_new(name) else {
            return -1;
        };
        let program = program.id();
        let location = self.ask(
            Question::FragDataLocation { program, name },
            |answer| match answer {
                Answer::Integers(location) => location.first().copied(),
                _ => None,
            },
        );
        location.unwrap_or(-1)
    }

    /// Where `of` finds what is called `name`, if `program` is linked, which is wrong if
    /// not.
    fn location(
        &mut self,
        program: &Program,
        name: &str,
        of: impl FnOnce(&Linked) -> Option<i32>,
    ) -> Option<i32> {
        if !self.may_use_program(program) || !self.may_be_name(name) {
            return None;
        }
        let location = self.linked(program, |linked| linked.is_ok.then(|| of(linked)))?;
        location.unwrap_or_else(|| {
            self.fail(gl::INVALID_OPERATION);
            None
        })
    }

    /// Whether `of` is a uniform of `program`, as that is linked now: else it is wrong.
    fn may_use_location(&mut self, program: &Program, of: UniformLocation) -> bool {
        let is_its = program.link.get() == of.link;
        if !is_its {
            self.fail(gl::INVALID_OPERATION);
        }
        is_its
    }

    /// One of the `uniform` functions: `program`, which is drawn with, has `values` at `of`
    /// from now on. A matrix is told row by row if it `is_transposed`, which WebGL 1
    /// hasn't.
    pub fn set_uniform<T: NoUninit>(
        &mut self,
        program: &Program,
        of: UniformLocation,
        kind: UniformKind,
        is_transposed: bool,
        values: &[T],
    ) {
        const { assert!(size_of::<T>() == 4, "a float or a whole number of 32 bits") };
        if !self.may_use_location(program, of) {
            return;
        }
        let is_right = !is_transposed || self.is_2();
        if !is_right || !values.len().is_multiple_of(kind.numbers()) {
            return self.fail(gl::INVALID_VALUE);
        }
        // What is beyond an array's end goes nowhere, and none is as long as this: a whole
        // number of values, of whichever kind.
        const MOST: usize = MAX_DATA_BYTES / 4 / 144 * 144;
        let values = &values[..values.len().min(MOST)];
        self.run(&Command::Uniform {
            location: of.location,
            kind,
            is_transposed,
            values: Data(bytemuck::cast_slice(values)),
        });
    }

    /// `getUniform`: what `program` has at `of`.
    pub fn uniform(&mut self, program: &Program, of: UniformLocation) -> Parameter {
        if !self.may_use_program(program) || !self.may_use_location(program, of) {
            return Parameter::None;
        }
        let location = of.location;
        let kind = self.linked(program, |linked| {
            let is_it = |uniform: &&ActiveInfo| {
                let end = uniform.location.saturating_add(uniform.size);
                (uniform.location..end).contains(&location)
            };
            linked.uniforms.iter().find(is_it).map(|found| found.kind)
        });
        let Some(kind) = kind.flatten().and_then(Kind::of_uniform) else {
            return Parameter::None;
        };
        let program = program.id();
        let which = match kind {
            Kind::Enum | Kind::Enums => Numbers::OfUnsignedUniform { program, location },
            _ => Numbers::OfUniform { program, location },
        };
        self.asked(which, &kind)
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
        if !self.may_change_program() {
            return false;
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

/// Where the uniform is that a page calls `name`: an array, with or without the `[0]` of its
/// first, or another of its own.
fn location_of_uniform(uniforms: &[ActiveInfo], name: &str) -> Option<i32> {
    let (array, index) = one_of_array(name).unwrap_or((name, 0));
    uniforms.iter().find_map(|uniform| {
        if uniform.name.as_str() == name {
            return Some(uniform.location);
        }
        let is_it = uniform.name.as_str().strip_suffix("[0]") == Some(array);
        (is_it && index < uniform.size).then(|| uniform.location.saturating_add(index))
    })
}

/// The array of which `name` is one, and which: `a[3]`. None with another number than OpenGL
/// writes.
fn one_of_array(name: &str) -> Option<(&str, i32)> {
    let (array, index) = name.strip_suffix(']')?.rsplit_once('[')?;
    let is_number = index.bytes().all(|digit| digit.is_ascii_digit());
    let is_plain = is_number && (index == "0" || !index.starts_with('0'));
    Some((array, index.parse().ok().filter(|_| is_plain)?))
}

/// Whether OpenGL ES has `letter` in a shader.
fn is_of_a_shader(letter: u8) -> bool {
    match letter {
        b'"' | b'$' | b'`' | b'@' | b'\\' | b'\'' => false,
        b' '..=b'~' | b'\t'..=b'\r' => true,
        _ => false,
    }
}
