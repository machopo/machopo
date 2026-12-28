//! Uniforms that a program reads from buffers, a block of them from each (WebGL 2's): where
//! each is in its block is told with the program's other numbers.

use protocol::webgl::{Extension, Linked, Numbers, UniformBlock, UniformPlace, WebGl2Limits};

use crate::object::{Buffer, Program};
use crate::parameter::Kind;
use crate::{ActiveInfo, Command, Context, Parameter, gl};

impl Context {
    /// `bindBufferBase`. Whether `target` has `buffer` now, both as its `index`th and as the
    /// one that is bound to it.
    pub fn bind_buffer_base(&mut self, target: u32, index: u32, buffer: Option<&Buffer>) -> bool {
        if !self.may_bind(buffer) || !self.may_bind_indexed(target, index, buffer) {
            return false;
        }
        let buffer = buffer.map(Buffer::id);
        self.run(&Command::BindBufferBase {
            target,
            index,
            buffer,
        });
        !self.is_lost()
    }

    /// `bindBufferRange`. As [`bind_buffer_base`](Self::bind_buffer_base), `size` bytes of
    /// `buffer` from `offset` on.
    pub fn bind_buffer_range(
        &mut self,
        target: u32,
        index: u32,
        buffer: Option<&Buffer>,
        offset: i64,
        size: i64,
    ) -> bool {
        if !self.may_bind(buffer) || self.offset(offset).is_none() || self.offset(size).is_none() {
            return false;
        }
        let is_aligned = if target == gl::TRANSFORM_FEEDBACK_BUFFER {
            offset % 4 == 0 && size % 4 == 0
        } else {
            let limits = self.limits_2.as_ref();
            let alignment = limits.map_or(1, |limits| limits.uniform_buffer_offset_alignment);
            offset.checked_rem(alignment.into()) == Some(0)
        };
        if buffer.is_some() && (!is_aligned || size == 0) {
            self.fail(gl::INVALID_VALUE);
            return false;
        }
        if !self.may_bind_indexed(target, index, buffer) {
            return false;
        }
        let buffer = buffer.map(Buffer::id);
        self.run(&Command::BindBufferRange {
            target,
            index,
            buffer,
            offset,
            size,
        });
        !self.is_lost()
    }

    fn may_bind_indexed(&mut self, target: u32, index: u32, buffer: Option<&Buffer>) -> bool {
        let is_right = match target {
            gl::TRANSFORM_FEEDBACK_BUFFER => self.may_bind_for_feedback(index),
            gl::UNIFORM_BUFFER => self.has_uniform_binding(index),
            _ => {
                self.fail(gl::INVALID_ENUM);
                false
            }
        };
        is_right && self.may_have(target, buffer)
    }

    /// Whether a buffer can be bound for uniforms as the `index`th, which is wrong if not.
    pub fn has_uniform_binding(&mut self, index: u32) -> bool {
        let limits = self.limits_2.as_ref();
        self.is_below(
            index,
            limits.map(|limits| limits.max_uniform_buffer_bindings),
        )
    }

    /// Whether `index` is one of so many, which is wrong if not. WebGL 1 has none.
    pub(crate) fn is_below(&mut self, index: u32, count: Option<i32>) -> bool {
        let count = count.unwrap_or(0);
        let is_one = i32::try_from(index).is_ok_and(|index| index < count);
        if !is_one {
            self.fail(gl::INVALID_VALUE);
        }
        is_one
    }

    /// `getIndexedParameter`, but for the buffer, which its page has.
    pub fn indexed_parameter(&mut self, name: u32, index: u32) -> Parameter {
        let is_each = self.has_extension(Extension::OesDrawBuffersIndexed);
        let mut kind = Kind::Number;
        let is_one = match name {
            gl::BLEND_DST_ALPHA
            | gl::BLEND_DST_RGB
            | gl::BLEND_EQUATION_ALPHA
            | gl::BLEND_EQUATION_RGB
            | gl::BLEND_SRC_ALPHA
            | gl::BLEND_SRC_RGB
                if is_each =>
            {
                kind = Kind::Enum;
                self.has_draw_buffer(index)
            }
            gl::COLOR_WRITEMASK if is_each => {
                kind = Kind::Bools;
                self.has_draw_buffer(index)
            }
            gl::TRANSFORM_FEEDBACK_BUFFER_SIZE | gl::TRANSFORM_FEEDBACK_BUFFER_START => {
                self.has_feedback_binding(index)
            }
            gl::UNIFORM_BUFFER_SIZE | gl::UNIFORM_BUFFER_START => self.has_uniform_binding(index),
            _ => {
                self.fail(gl::INVALID_ENUM);
                false
            }
        };
        if !is_one {
            return Parameter::None;
        }
        self.asked(Numbers::OfIndexed { name, index }, &kind)
    }

    /// Whether a shader's colors can go to an `index`th, which is wrong if not.
    fn has_draw_buffer(&mut self, index: u32) -> bool {
        let count = |limits: &WebGl2Limits| u32::try_from(limits.max_draw_buffers).unwrap_or(0);
        let is_one = index < self.limits_2.as_ref().map_or(0, count);
        if !is_one {
            self.fail(gl::INVALID_VALUE);
        }
        is_one
    }

    /// `getUniformIndices`: which of `program`'s uniforms each of `names` is, `INVALID_INDEX`
    /// for what is none.
    pub fn uniform_indices(&mut self, program: &Program, names: &[String]) -> Option<Vec<u32>> {
        let index = |linked: &Linked, name: &str| {
            let is_it = |uniform: &ActiveInfo| {
                let uniform = uniform.name.as_str();
                uniform == name || uniform.strip_suffix("[0]") == Some(name)
            };
            index_of(&linked.uniforms, is_it)
        };
        self.linked(program, |linked| {
            names.iter().map(|name| index(linked, name)).collect()
        })
    }

    /// `getActiveUniforms`: what `name` says of each of the uniforms `indices`.
    pub fn active_uniforms(&mut self, program: &Program, indices: &[u32], name: u32) -> Parameter {
        if !self.may_use_program(program) {
            return Parameter::None;
        }
        let of_place = |of: fn(&UniformPlace) -> i32| Some(OfUniform::Place(of));
        let of = match name {
            gl::UNIFORM_TYPE => Some(OfUniform::Info(|uniform| uniform.kind.into())),
            gl::UNIFORM_SIZE => Some(OfUniform::Info(|uniform| uniform.size.into())),
            gl::UNIFORM_BLOCK_INDEX => of_place(|place| place.block),
            gl::UNIFORM_OFFSET => of_place(|place| place.offset),
            gl::UNIFORM_ARRAY_STRIDE => of_place(|place| place.array_stride),
            gl::UNIFORM_MATRIX_STRIDE => of_place(|place| place.matrix_stride),
            gl::UNIFORM_IS_ROW_MAJOR => of_place(|place| place.is_row_major.into()),
            _ => None,
        };
        let Some(of) = of else {
            self.fail(gl::INVALID_ENUM);
            return Parameter::None;
        };
        let all = self.linked(program, |linked| {
            let number = |index: &u32| of.number(linked, usize::try_from(*index).ok()?);
            indices.iter().map(number).collect::<Option<Vec<i64>>>()
        });
        let Some(all) = all else {
            return Parameter::None;
        };
        match all {
            None => {
                self.fail(gl::INVALID_VALUE);
                Parameter::None
            }
            Some(all) if name == gl::UNIFORM_IS_ROW_MAJOR => {
                Parameter::Bools(all.into_iter().map(|is| is != 0).collect())
            }
            Some(all) => Parameter::List(all),
        }
    }

    /// `getUniformBlockIndex`: `INVALID_INDEX` if `program` has none that is called `name`,
    /// and 0 if it is wrong to ask.
    pub fn uniform_block_index(&mut self, program: &Program, name: &str) -> u32 {
        if !self.may_use_program(program) || !self.may_be_name(name) {
            return 0;
        }
        let index = self.linked(program, |linked| {
            index_of(&linked.blocks, |block: &UniformBlock| {
                let block = block.name.as_str();
                block == name || block.strip_suffix("[0]") == Some(name)
            })
        });
        index.unwrap_or(0)
    }

    /// What `of` it is wanted of `program`'s block `index`. None if there isn't that one,
    /// which is wrong.
    fn uniform_block<T>(
        &mut self,
        program: &Program,
        index: u32,
        of: impl FnOnce(&UniformBlock) -> T,
    ) -> Option<T> {
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        let found = self.linked(program, |linked| {
            if !linked.is_ok {
                return Err(gl::INVALID_OPERATION);
            }
            linked.blocks.get(index).map(of).ok_or(gl::INVALID_VALUE)
        })?;
        found.map_err(|error| self.fail(error)).ok()
    }

    /// `getActiveUniformBlockParameter`.
    pub fn uniform_block_parameter(
        &mut self,
        program: &Program,
        index: u32,
        name: u32,
    ) -> Parameter {
        let told = self.uniform_block(program, index, |block| {
            Some(match name {
                gl::UNIFORM_BLOCK_DATA_SIZE => Parameter::Number(block.size),
                gl::UNIFORM_BLOCK_ACTIVE_UNIFORMS => {
                    let count = i32::try_from(block.uniforms.len()).unwrap_or(i32::MAX);
                    Parameter::Number(count)
                }
                gl::UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES => {
                    Parameter::Enums(block.uniforms.to_vec())
                }
                gl::UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER => {
                    Parameter::Bool(block.in_vertex_shader)
                }
                gl::UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER => {
                    Parameter::Bool(block.in_fragment_shader)
                }
                _ => return None,
            })
        });
        match told {
            None => Parameter::None,
            Some(Some(told)) => told,
            // That changes without linking the program again.
            Some(None) if name == gl::UNIFORM_BLOCK_BINDING => {
                let which = Numbers::OfUniformBlock {
                    program: program.id(),
                    block: index,
                    name,
                };
                self.asked(which, &Kind::Number)
            }
            Some(None) => {
                self.fail(gl::INVALID_ENUM);
                Parameter::None
            }
        }
    }

    /// `getActiveUniformBlockName`.
    pub fn uniform_block_name(&mut self, program: &Program, index: u32) -> Option<String> {
        self.uniform_block(program, index, |block| block.name.as_str().to_owned())
    }

    /// `uniformBlockBinding`: `program` reads its block `index` from what is bound for
    /// uniforms as the `binding`th.
    pub fn uniform_block_binding(&mut self, program: &Program, index: u32, binding: u32) {
        if self.may_use_program(program) {
            self.run(&Command::UniformBlockBinding {
                program: program.id(),
                block: index,
                binding,
            });
        }
    }
}

/// One of the numbers that there are of a uniform.
enum OfUniform {
    Info(fn(&ActiveInfo) -> i64),
    Place(fn(&UniformPlace) -> i32),
}

impl OfUniform {
    fn number(&self, linked: &Linked, index: usize) -> Option<i64> {
        match self {
            Self::Info(of) => linked.uniforms.get(index).map(of),
            Self::Place(of) => linked.places.get(index).map(|place| of(place).into()),
        }
    }
}

/// Which of `all` is the one that `is_it`.
fn index_of<T>(all: &[T], is_it: impl Fn(&T) -> bool) -> u32 {
    let index = all.iter().position(is_it);
    index
        .and_then(|index| u32::try_from(index).ok())
        .unwrap_or(gl::INVALID_INDEX)
}
