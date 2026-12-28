//! What a page is told of its context's numbers (`getParameter`): most are the GPU
//! process's to say, and here is which type WebGL has for each.

use std::borrow::Cow;

use protocol::webgl::{Extension, Limit, Numbers, TextOf};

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

/// What a shader's numbers of a precision are like (`WebGLShaderPrecisionFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShaderPrecision {
    /// The logarithms of the least and of the greatest.
    pub range_min: i32,
    pub range_max: i32,
    /// How many bits those between have.
    pub precision: i32,
}

/// The types of those that the GPU process is asked for.
pub(crate) enum Kind {
    Bool,
    Bools,
    Number,
    Numbers,
    Enum,
    Float,
    Floats,
}

impl Kind {
    /// Of what a uniform's value is told as, whose type is `kind`.
    pub(crate) fn of_uniform(kind: u32) -> Option<Self> {
        Some(match kind {
            gl::FLOAT => Self::Float,
            gl::FLOAT_VEC2
            | gl::FLOAT_VEC3
            | gl::FLOAT_VEC4
            | gl::FLOAT_MAT2
            | gl::FLOAT_MAT3
            | gl::FLOAT_MAT4 => Self::Floats,
            gl::INT | gl::SAMPLER_2D | gl::SAMPLER_CUBE => Self::Number,
            gl::INT_VEC2 | gl::INT_VEC3 | gl::INT_VEC4 => Self::Numbers,
            gl::BOOL => Self::Bool,
            gl::BOOL_VEC2 | gl::BOOL_VEC3 | gl::BOOL_VEC4 => Self::Bools,
            _ => return None,
        })
    }

    /// Of what a page is told of a vertex' attribute (whether it is normalized, the DOM
    /// knows).
    fn of_attribute(name: u32) -> Option<Self> {
        Some(match name {
            gl::CURRENT_VERTEX_ATTRIB => Self::Floats,
            gl::VERTEX_ATTRIB_ARRAY_ENABLED => Self::Bool,
            gl::VERTEX_ATTRIB_ARRAY_SIZE | gl::VERTEX_ATTRIB_ARRAY_STRIDE => Self::Number,
            gl::VERTEX_ATTRIB_ARRAY_TYPE => Self::Enum,
            gl::VERTEX_ATTRIB_ARRAY_DIVISOR => Self::Number,
            _ => return None,
        })
    }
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
        | gl::RED_BITS
        | gl::SAMPLE_BUFFERS
        | gl::SAMPLES
        | gl::STENCIL_BACK_REF
        | gl::STENCIL_BITS
        | gl::STENCIL_CLEAR_VALUE
        | gl::STENCIL_REF => Kind::Number,
        gl::SCISSOR_BOX | gl::VIEWPORT => Kind::Numbers,
        gl::BLEND_DST_ALPHA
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

/// The one of what OpenGL calls `name`, and the extension that WebGL has it by.
fn kind_by_extension(name: u32) -> Option<(Kind, Extension)> {
    Some(match name {
        gl::CLIP_DEPTH_MODE | gl::CLIP_ORIGIN => (Kind::Enum, Extension::ExtClipControl),
        gl::DEPTH_CLAMP => (Kind::Bool, Extension::ExtDepthClamp),
        gl::DRAW_BUFFER0..=gl::DRAW_BUFFER15 => (Kind::Enum, Extension::WebglDrawBuffers),
        gl::FRAGMENT_SHADER_DERIVATIVE_HINT => (Kind::Enum, Extension::OesStandardDerivatives),
        gl::MAX_COLOR_ATTACHMENTS | gl::MAX_DRAW_BUFFERS => {
            (Kind::Number, Extension::WebglDrawBuffers)
        }
        gl::MAX_DUAL_SOURCE_DRAW_BUFFERS => (Kind::Number, Extension::WebglBlendFuncExtended),
        gl::MAX_TEXTURE_MAX_ANISOTROPY => (Kind::Float, Extension::ExtTextureFilterAnisotropic),
        gl::POLYGON_MODE => (Kind::Enum, Extension::WebglPolygonMode),
        gl::POLYGON_OFFSET_CLAMP => (Kind::Float, Extension::ExtPolygonOffsetClamp),
        gl::POLYGON_OFFSET_LINE => (Kind::Bool, Extension::WebglPolygonMode),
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
        if self.is_lost() {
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
        if let Some(kept) = self.kept_parameter(name) {
            return kept;
        }
        if name == gl::COMPRESSED_TEXTURE_FORMATS {
            return Parameter::Enums(self.compressed_formats());
        }
        let own = match name {
            gl::UNMASKED_VENDOR => Some(TextOf::Vendor),
            gl::UNMASKED_RENDERER => Some(TextOf::Renderer),
            _ => None,
        };
        if let Some(own) = own {
            if !self.needs(Extension::WebglDebugRendererInfo) {
                return Parameter::None;
            }
            let text = self.text(own);
            return text.map_or(Parameter::None, |text| Parameter::Text(text.into()));
        }
        let by_extension = kind_by_extension(name).filter(|(_, by)| self.has_extension(*by));
        let Some(kind) = by_extension.map(|(kind, _)| kind).or_else(|| kind(name)) else {
            self.fail(gl::INVALID_ENUM);
            return Parameter::None;
        };
        self.asked(Numbers::OfContext { name }, &kind)
    }

    /// What the GPU process says that `which` are, as a page is told what is of `kind`.
    /// None if it says that there are none.
    pub(crate) fn asked(&mut self, which: Numbers, kind: &Kind) -> Parameter {
        if matches!(kind, Kind::Float | Kind::Floats) {
            let floats = self.ask(Question::Floats(which), |answer| match answer {
                Answer::Floats(floats) => Some(floats),
                _ => None,
            });
            let floats = floats.unwrap_or_default();
            return match (kind, floats.first()) {
                (_, None) => Parameter::None,
                (Kind::Float, Some(float)) => Parameter::Float(*float),
                _ => Parameter::Floats(floats.to_vec()),
            };
        }
        let numbers = self.integers(which);
        let Some(first) = numbers.first() else {
            return Parameter::None;
        };
        match kind {
            Kind::Bools => Parameter::Bools(numbers.iter().map(|number| *number != 0).collect()),
            Kind::Numbers => Parameter::Numbers(numbers),
            Kind::Bool => Parameter::Bool(*first != 0),
            Kind::Enum => Parameter::Enum(first.cast_unsigned()),
            _ => Parameter::Number(*first),
        }
    }

    /// The whole numbers that `which` are: none if it is wrong to ask for them, or the
    /// context is lost.
    pub(crate) fn integers(&mut self, which: Numbers) -> Vec<i32> {
        let numbers = self.ask(Question::Integers(which), |answer| match answer {
            Answer::Integers(numbers) => Some(numbers.to_vec()),
            _ => None,
        });
        numbers.unwrap_or_default()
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

    /// Whether a vertex has an attribute `index`, which is wrong if not.
    pub fn has_attribute(&mut self, index: u32) -> bool {
        let count = u32::try_from(self.limits.max_vertex_attribs).unwrap_or(0);
        if index >= count {
            self.fail(gl::INVALID_VALUE);
        }
        index < count
    }

    /// A page's offset into a buffer as OpenGL has it, which one below 0 or beyond 31 bits
    /// is wrong for.
    pub fn offset(&mut self, offset: i64) -> Option<u32> {
        let error = match u32::try_from(offset) {
            Err(_) if offset < 0 => gl::INVALID_VALUE,
            Ok(offset) if offset <= i32::MAX.cast_unsigned() => return Some(offset),
            _ => gl::INVALID_OPERATION,
        };
        self.fail(error);
        None
    }

    /// `getVertexAttrib`, but for the buffer, which its page has.
    pub fn attribute_parameter(&mut self, index: u32, name: u32) -> Parameter {
        if self.is_lost() || !self.has_attribute(index) {
            return Parameter::None;
        }
        let is_there = name != gl::VERTEX_ATTRIB_ARRAY_DIVISOR
            || self.has_extension(Extension::AngleInstancedArrays);
        let Some(kind) = Kind::of_attribute(name).filter(|_| is_there) else {
            self.fail(gl::INVALID_ENUM);
            return Parameter::None;
        };
        self.asked(Numbers::OfAttribute { index, name }, &kind)
    }

    /// `getVertexAttribOffset`: 0 if it is wrong to ask for it.
    pub fn attribute_offset(&mut self, index: u32, name: u32) -> i32 {
        if self.is_lost() {
            return 0;
        }
        let offset = self.integers(Numbers::OffsetOfAttribute { index, name });
        offset.first().copied().unwrap_or(0)
    }

    /// `getShaderPrecisionFormat`.
    pub fn shader_precision(&mut self, shader: u32, precision: u32) -> Option<ShaderPrecision> {
        let is_one = matches!(shader, gl::VERTEX_SHADER | gl::FRAGMENT_SHADER)
            && matches!(precision, gl::LOW_FLOAT..=gl::HIGH_INT);
        if self.is_lost() || !is_one {
            self.fail(gl::INVALID_ENUM);
            return None;
        }
        let numbers = self.integers(Numbers::OfPrecision { shader, precision });
        let &[range_min, range_max, precision] = &numbers[..] else {
            return None;
        };
        Some(ShaderPrecision {
            range_min,
            range_max,
            precision,
        })
    }
}
