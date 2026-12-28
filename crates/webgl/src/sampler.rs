//! How textures are read, apart from what they are (Blink's `WebGLSampler`): which unit has
//! which one, the DOM's objects keep.

use protocol::webgl::{Numbers, SamplerId};

use crate::object::Object;
use crate::{Command, Context, Parameter, gl};

/// A `WebGLSampler`.
pub struct Sampler {
    object: Object,
}

impl Sampler {
    fn id(&self) -> SamplerId {
        SamplerId(self.object.number)
    }

    pub fn is_deleted(&self) -> bool {
        self.object.is_deleted()
    }
}

impl Context {
    /// `createSampler`.
    pub fn create_sampler(&mut self) -> Sampler {
        let delete = |number| Command::DeleteSampler {
            sampler: SamplerId(number),
        };
        let sampler = Sampler {
            object: Object::new(self, delete),
        };
        self.run(&Command::CreateSampler {
            sampler: sampler.id(),
        });
        sampler
    }

    /// `deleteSampler`. Whether it is deleted now, and wasn't: no unit has it any more.
    pub fn delete_sampler(&mut self, sampler: &Sampler) -> bool {
        self.delete(&sampler.object)
    }

    /// `isSampler`: it is one as soon as it is made.
    pub fn is_sampler(&self, sampler: &Sampler) -> bool {
        self.has(&sampler.object)
    }

    /// `bindSampler`. Whether the textures of `unit` are read as `sampler` says now, or as
    /// each says itself if there is none.
    pub fn bind_sampler(&mut self, unit: u32, sampler: Option<&Sampler>) -> bool {
        if let Some(sampler) = sampler
            && !self.may_use(&sampler.object, gl::INVALID_OPERATION)
        {
            return false;
        }
        let count = u32::try_from(self.limits.max_combined_texture_image_units).unwrap_or(0);
        if unit >= count {
            self.fail(gl::INVALID_VALUE);
            return false;
        }
        let sampler = sampler.map(Sampler::id);
        self.run(&Command::BindSampler { unit, sampler });
        !self.is_lost()
    }

    /// `samplerParameteri`: which there are, ANGLE knows.
    pub fn sampler_parameter_i(&mut self, sampler: &Sampler, name: u32, value: i32) {
        if self.may_use(&sampler.object, gl::INVALID_OPERATION) {
            let sampler = sampler.id();
            self.run(&Command::SamplerParameteri {
                sampler,
                name,
                value,
            });
        }
    }

    /// `samplerParameterf`.
    pub fn sampler_parameter_f(&mut self, sampler: &Sampler, name: u32, value: f32) {
        if self.may_use(&sampler.object, gl::INVALID_OPERATION) {
            let sampler = sampler.id();
            self.run(&Command::SamplerParameterf {
                sampler,
                name,
                value,
            });
        }
    }

    /// `getSamplerParameter`.
    pub fn sampler_parameter(&mut self, sampler: &Sampler, name: u32) -> Parameter {
        if !self.may_use(&sampler.object, gl::INVALID_OPERATION) {
            return Parameter::None;
        }
        // It has no levels itself, nor stencils.
        let name_of_both = match name {
            gl::DEPTH_STENCIL_TEXTURE_MODE | gl::TEXTURE_BASE_LEVEL | gl::TEXTURE_MAX_LEVEL => 0,
            _ => name,
        };
        let Some(kind) = self.tex_parameter_kind(name_of_both) else {
            return Parameter::None;
        };
        let sampler = sampler.id();
        self.asked(Numbers::OfSampler { sampler, name }, &kind)
    }
}
