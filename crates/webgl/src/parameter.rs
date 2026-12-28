//! What a page is told of its context's numbers (`getParameter`): most are the GPU
//! process's to say, and here is which type WebGL has for each.

use std::borrow::Cow;

use protocol::webgl::Limit;

use crate::{Answer, Context, Question, gl};

/// What a page is told that has asked for one of the numbers of something, whose types
/// differ (WebIDL's `any`).
#[derive(Debug, Clone, PartialEq)]
pub enum Parameter {
    /// It isn't told: that is `null`.
    None,
    Bool(bool),
    Number(i32),
    /// One of OpenGL's own, or bits.
    Enum(u32),
    Float(f32),
    Text(Cow<'static, str>),
    /// `sequence<GLboolean>`.
    Bools(Vec<bool>),
    /// An `Int32Array`.
    Numbers(Vec<i32>),
    /// A `Uint32Array`.
    Enums(Vec<u32>),
    /// A `Float32Array`.
    Floats(Vec<f32>),
}

/// The types of those that the GPU process is asked for.
enum Kind {
    Bool,
    Bools,
    Number,
    Numbers,
    Enum,
    Float,
    Floats,
}

/// The one of what OpenGL calls `name`, if WebGL has it.
fn kind(name: u32) -> Option<Kind> {
    Some(match name {
        gl::BLEND
        | gl::CULL_FACE
        | gl::DEPTH_TEST
        | gl::DEPTH_WRITEMASK
        | gl::DITHER
        | gl::POLYGON_OFFSET_FILL
        | gl::SAMPLE_ALPHA_TO_COVERAGE
        | gl::SAMPLE_COVERAGE
        | gl::SAMPLE_COVERAGE_INVERT
        | gl::SCISSOR_TEST
        | gl::STENCIL_TEST => Kind::Bool,
        gl::COLOR_WRITEMASK => Kind::Bools,
        gl::ALPHA_BITS
        | gl::BLUE_BITS
        | gl::DEPTH_BITS
        | gl::GREEN_BITS
        | gl::IMPLEMENTATION_COLOR_READ_FORMAT
        | gl::IMPLEMENTATION_COLOR_READ_TYPE
        | gl::PACK_ALIGNMENT
        | gl::RED_BITS
        | gl::SAMPLE_BUFFERS
        | gl::SAMPLES
        | gl::STENCIL_BACK_REF
        | gl::STENCIL_BITS
        | gl::STENCIL_CLEAR_VALUE
        | gl::STENCIL_REF
        | gl::UNPACK_ALIGNMENT => Kind::Number,
        gl::SCISSOR_BOX | gl::VIEWPORT => Kind::Numbers,
        gl::ACTIVE_TEXTURE
        | gl::BLEND_DST_ALPHA
        | gl::BLEND_DST_RGB
        | gl::BLEND_EQUATION_ALPHA
        | gl::BLEND_EQUATION_RGB
        | gl::BLEND_SRC_ALPHA
        | gl::BLEND_SRC_RGB
        | gl::CULL_FACE_MODE
        | gl::DEPTH_FUNC
        | gl::FRONT_FACE
        | gl::GENERATE_MIPMAP_HINT
        | gl::STENCIL_BACK_FAIL
        | gl::STENCIL_BACK_FUNC
        | gl::STENCIL_BACK_PASS_DEPTH_FAIL
        | gl::STENCIL_BACK_PASS_DEPTH_PASS
        | gl::STENCIL_BACK_VALUE_MASK
        | gl::STENCIL_BACK_WRITEMASK
        | gl::STENCIL_FAIL
        | gl::STENCIL_FUNC
        | gl::STENCIL_PASS_DEPTH_FAIL
        | gl::STENCIL_PASS_DEPTH_PASS
        | gl::STENCIL_VALUE_MASK
        | gl::STENCIL_WRITEMASK => Kind::Enum,
        gl::DEPTH_CLEAR_VALUE
        | gl::LINE_WIDTH
        | gl::POLYGON_OFFSET_FACTOR
        | gl::POLYGON_OFFSET_UNITS
        | gl::SAMPLE_COVERAGE_VALUE => Kind::Float,
        gl::BLEND_COLOR | gl::COLOR_CLEAR_VALUE | gl::DEPTH_RANGE => Kind::Floats,
        _ => return None,
    })
}

/// What a page is told of who draws, as Chromium tells it: pages look for these. Which GPU
/// it is, an extension says.
fn text(name: u32) -> Option<&'static str> {
    Some(match name {
        gl::RENDERER => "WebKit WebGL",
        gl::SHADING_LANGUAGE_VERSION => "WebGL GLSL ES 1.0 (OpenGL ES GLSL ES 1.0 Chromium)",
        gl::VENDOR => "WebKit",
        gl::VERSION => "WebGL 1.0 (OpenGL ES 2.0 Chromium)",
        _ => return None,
    })
}

impl Context {
    /// `getParameter`, but for the objects that are bound, which its page has.
    pub fn parameter(&mut self, name: u32) -> Parameter {
        if self.is_lost {
            return Parameter::None;
        }
        if let Some(text) = text(name) {
            return Parameter::Text(text.into());
        }
        if let Some(limit) = self.limits.of_name(name) {
            return match limit {
                Limit::Integer(number) => Parameter::Number(number),
                Limit::Integers(numbers) => Parameter::Numbers(numbers.to_vec()),
                Limit::Floats(floats) => Parameter::Floats(floats.to_vec()),
            };
        }
        if name == gl::COMPRESSED_TEXTURE_FORMATS {
            // Those of extensions.
            return Parameter::Enums(Vec::new());
        }
        let Some(kind) = kind(name) else {
            self.fail(gl::INVALID_ENUM);
            return Parameter::None;
        };
        self.asked(name, &kind).unwrap_or(Parameter::None)
    }

    fn asked(&mut self, name: u32, kind: &Kind) -> Option<Parameter> {
        if matches!(kind, Kind::Float | Kind::Floats) {
            let floats = self.ask(Question::Floats(name), |answer| match answer {
                Answer::Floats(floats) => Some(floats),
                _ => None,
            })?;
            return Some(match kind {
                Kind::Float => Parameter::Float(*floats.first()?),
                _ => Parameter::Floats(floats.to_vec()),
            });
        }
        let numbers = self.ask(Question::Integers(name), |answer| match answer {
            Answer::Integers(numbers) => Some(numbers),
            _ => None,
        })?;
        Some(match kind {
            Kind::Bools => Parameter::Bools(numbers.iter().map(|number| *number != 0).collect()),
            Kind::Numbers => Parameter::Numbers(numbers.to_vec()),
            Kind::Bool => Parameter::Bool(*numbers.first()? != 0),
            Kind::Enum => Parameter::Enum(numbers.first()?.cast_unsigned()),
            _ => Parameter::Number(*numbers.first()?),
        })
    }
}
