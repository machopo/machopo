//! Of which formats and types a page may have pixels, for a texture and as it reads them:
//! WebGL's versions have others, and extensions bring some to WebGL 1. Which of them go
//! together, and which a texture can be of, ANGLE knows.

use protocol::webgl::{Extension, Extensions};

use crate::gl;

/// What there is for a page, by its context's version and by what it has turned on.
#[derive(Clone, Copy)]
pub(crate) struct Formats {
    pub(crate) on: Extensions,
    pub(crate) is_2: bool,
}

impl Formats {
    /// Whether `texImage*` may have a texture be of `format`, as far as it is known here.
    pub(crate) fn is_internal(self, format: u32) -> bool {
        self.is_2 || self.is_format(format)
    }

    /// The same of `copyTexImage2D`.
    pub(crate) fn is_to_copy(self, format: u32) -> bool {
        self.is_2 || is_plain(format)
    }

    /// Whether a page may have pixels of `format`.
    pub(crate) fn is_format(self, format: u32) -> bool {
        match format {
            gl::SRGB | gl::SRGB_ALPHA => self.on.has(Extension::ExtSrgb),
            gl::RED
            | gl::RED_INTEGER
            | gl::RG
            | gl::RG_INTEGER
            | gl::RGB_INTEGER
            | gl::RGBA_INTEGER => self.is_2,
            _ if is_depth(format) => self.is_2 || self.on.has(Extension::WebglDepthTexture),
            _ => is_plain(format),
        }
    }

    /// Whether the parts of a pixel may be of `kind`, which WebGL calls its type.
    pub(crate) fn is_kind(self, kind: u32) -> bool {
        match kind {
            gl::UNSIGNED_BYTE
            | gl::UNSIGNED_SHORT_4_4_4_4
            | gl::UNSIGNED_SHORT_5_5_5_1
            | gl::UNSIGNED_SHORT_5_6_5 => true,
            gl::BYTE
            | gl::FLOAT_32_UNSIGNED_INT_24_8_REV
            | gl::HALF_FLOAT
            | gl::INT
            | gl::SHORT
            | gl::UNSIGNED_INT_10F_11F_11F_REV
            | gl::UNSIGNED_INT_2_10_10_10_REV
            | gl::UNSIGNED_INT_5_9_9_9_REV => self.is_2,
            gl::UNSIGNED_INT | gl::UNSIGNED_INT_24_8 | gl::UNSIGNED_SHORT => {
                self.is_2 || self.on.has(Extension::WebglDepthTexture)
            }
            gl::FLOAT => self.is_2 || self.on.has(Extension::OesTextureFloat),
            // WebGL 2's has another number.
            gl::HALF_FLOAT_OES => self.on.has(Extension::OesTextureHalfFloat),
            _ => false,
        }
    }

    /// Whether an image may be had as pixels of `kind`.
    pub(crate) fn is_kind_of_source(self, kind: u32) -> bool {
        let is_one = !matches!(
            kind,
            gl::BYTE
                | gl::FLOAT_32_UNSIGNED_INT_24_8_REV
                | gl::INT
                | gl::SHORT
                | gl::UNSIGNED_INT
                | gl::UNSIGNED_INT_24_8
                | gl::UNSIGNED_INT_5_9_9_9_REV
                | gl::UNSIGNED_SHORT
        );
        // WebGL 1 has these for depths alone, which no image has: that is another error.
        self.is_kind(kind) && (is_one || !self.is_2)
    }

    /// Whether `readPixels` may have pixels of `format`.
    pub(crate) fn is_format_to_read(self, format: u32) -> bool {
        if self.is_2 {
            self.is_format(format) && !is_depth(format)
        } else {
            matches!(format, gl::ALPHA | gl::RGB | gl::RGBA)
        }
    }

    /// The same of their parts, which are of `kind`.
    pub(crate) fn is_kind_to_read(self, kind: u32) -> bool {
        let on = |extension| self.on.has(extension);
        match kind {
            gl::FLOAT_32_UNSIGNED_INT_24_8_REV | gl::UNSIGNED_INT_24_8 => false,
            _ if self.is_2 => self.is_kind(kind),
            gl::UNSIGNED_BYTE
            | gl::UNSIGNED_SHORT_4_4_4_4
            | gl::UNSIGNED_SHORT_5_5_5_1
            | gl::UNSIGNED_SHORT_5_6_5 => true,
            // What is of half floats may be read as whole ones.
            gl::FLOAT => on(Extension::OesTextureFloat) || on(Extension::OesTextureHalfFloat),
            gl::HALF_FLOAT_OES => on(Extension::OesTextureHalfFloat),
            _ => false,
        }
    }

    /// Which renderbuffers of `format` there are, if there are any.
    pub(crate) fn renderbuffer(self, format: u32) -> Option<Samples> {
        let by = |is_there: bool| is_there.then_some(Samples::Several);
        let on = |extension| self.on.has(extension);
        let is_half = on(Extension::ExtColorBufferHalfFloat);
        let is_float = on(Extension::ExtColorBufferFloat);
        match format {
            gl::DEPTH_COMPONENT16 | gl::RGB565 | gl::RGB5_A1 | gl::RGBA4 | gl::STENCIL_INDEX8 => {
                Some(Samples::Several)
            }
            // WebGL 2 has it only as WebGL 1 has.
            gl::DEPTH_STENCIL => Some(Samples::One),
            gl::DEPTH24_STENCIL8
            | gl::DEPTH32F_STENCIL8
            | gl::DEPTH_COMPONENT24
            | gl::DEPTH_COMPONENT32F
            | gl::R8
            | gl::RG8
            | gl::RGB10_A2
            | gl::RGB8
            | gl::RGBA8 => by(self.is_2),
            gl::SRGB8_ALPHA8 => by(self.is_2 || on(Extension::ExtSrgb)),
            gl::RGBA16F => by(is_half || is_float),
            gl::RGB16F => by(!self.is_2 && is_half),
            gl::R16F | gl::RG16F => by(self.is_2 && is_half || is_float),
            gl::RGBA32F => by(on(Extension::WebglColorBufferFloat) || is_float),
            gl::R11F_G11F_B10F | gl::R32F | gl::RG32F => by(is_float),
            gl::RGB9_E5 => by(on(Extension::WebglRenderSharedExponent)),
            gl::R16 | gl::RG16 | gl::RGBA16 => by(on(Extension::ExtTextureNorm16)),
            gl::R8_SNORM | gl::RG8_SNORM | gl::RGBA8_SNORM => by(on(Extension::ExtRenderSnorm)),
            gl::R16_SNORM | gl::RG16_SNORM | gl::RGBA16_SNORM => {
                by(on(Extension::ExtRenderSnorm) && on(Extension::ExtTextureNorm16))
            }
            _ => (self.is_2 && is_whole(format)).then_some(Samples::One),
        }
    }

    /// How many bytes a pixel of `format` has whose parts are of `kind`: none if no pixel is so.
    pub(crate) fn bytes_of_a_pixel(self, format: u32, kind: u32) -> Option<usize> {
        let parts: usize = match format {
            gl::ALPHA | gl::LUMINANCE | gl::RED | gl::RED_INTEGER => 1,
            gl::LUMINANCE_ALPHA | gl::RG | gl::RG_INTEGER => 2,
            gl::RGB | gl::RGB_INTEGER => 3,
            gl::RGBA | gl::RGBA_INTEGER => 4,
            _ => 0,
        };
        let is_whole = matches!(
            format,
            gl::RED_INTEGER | gl::RG_INTEGER | gl::RGB_INTEGER | gl::RGBA_INTEGER
        );
        let part = match (format, kind) {
            (gl::SRGB, gl::UNSIGNED_BYTE) => return Some(3),
            (gl::SRGB_ALPHA, gl::UNSIGNED_BYTE) => return Some(4),
            // One number has all of a pixel.
            (gl::RGB, gl::UNSIGNED_SHORT_5_6_5)
            | (gl::RGBA, gl::UNSIGNED_SHORT_4_4_4_4 | gl::UNSIGNED_SHORT_5_5_5_1)
            | (gl::DEPTH_COMPONENT, gl::UNSIGNED_SHORT) => return Some(2),
            (gl::RGB, gl::UNSIGNED_INT_10F_11F_11F_REV | gl::UNSIGNED_INT_5_9_9_9_REV)
            | (gl::RGBA | gl::RGBA_INTEGER, gl::UNSIGNED_INT_2_10_10_10_REV)
            | (gl::DEPTH_COMPONENT, gl::FLOAT | gl::UNSIGNED_INT)
            | (gl::DEPTH_STENCIL, gl::UNSIGNED_INT_24_8) => return Some(4),
            (gl::DEPTH_STENCIL, gl::FLOAT_32_UNSIGNED_INT_24_8_REV) => return Some(8),
            _ if parts == 0 => return None,
            (_, gl::BYTE | gl::UNSIGNED_BYTE) => 1,
            (_, gl::SHORT | gl::UNSIGNED_SHORT) if is_whole => 2,
            (gl::RED | gl::RG | gl::RGB | gl::RGBA, gl::SHORT | gl::UNSIGNED_SHORT)
                if self.on.has(Extension::ExtTextureNorm16) =>
            {
                2
            }
            (_, gl::INT | gl::UNSIGNED_INT) if is_whole => 4,
            (_, gl::HALF_FLOAT | gl::HALF_FLOAT_OES) if !is_whole => 2,
            (_, gl::FLOAT) if !is_whole => 4,
            _ => return None,
        };
        Some(parts.saturating_mul(part))
    }
}

/// How many samples a pixel of a renderbuffer may have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Samples {
    One,
    /// As many as ANGLE says.
    Several,
}

/// Whether `format` is what a texture or a renderbuffer is of whose colors are whole numbers.
fn is_whole(format: u32) -> bool {
    matches!(
        format,
        gl::R8I
            | gl::R8UI
            | gl::R16I
            | gl::R16UI
            | gl::R32I
            | gl::R32UI
            | gl::RG8I
            | gl::RG8UI
            | gl::RG16I
            | gl::RG16UI
            | gl::RG32I
            | gl::RG32UI
            | gl::RGB10_A2UI
            | gl::RGBA8I
            | gl::RGBA8UI
            | gl::RGBA16I
            | gl::RGBA16UI
            | gl::RGBA32I
            | gl::RGBA32UI
    )
}

/// Whether `format` is one that both versions have without anything more.
fn is_plain(format: u32) -> bool {
    matches!(
        format,
        gl::ALPHA | gl::RGB | gl::RGBA | gl::LUMINANCE | gl::LUMINANCE_ALPHA
    )
}

/// Whether `format` is of depths, or of depths and stencils, and not of colors.
pub(crate) fn is_depth(format: u32) -> bool {
    matches!(format, gl::DEPTH_COMPONENT | gl::DEPTH_STENCIL)
}

/// The arrays that a page has bytes in (`ArrayBufferView`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrayKind {
    Int8,
    Uint8,
    Uint8Clamped,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Float32,
    /// One that no pixels are in.
    Other,
}

impl ArrayKind {
    /// Whether a page has pixels whose parts are of `kind` in it.
    pub(crate) fn holds(self, kind: u32) -> bool {
        match kind {
            gl::BYTE => self == Self::Int8,
            gl::UNSIGNED_BYTE => matches!(self, Self::Uint8 | Self::Uint8Clamped),
            gl::SHORT => self == Self::Int16,
            gl::HALF_FLOAT
            | gl::HALF_FLOAT_OES
            | gl::UNSIGNED_SHORT
            | gl::UNSIGNED_SHORT_4_4_4_4
            | gl::UNSIGNED_SHORT_5_5_5_1
            | gl::UNSIGNED_SHORT_5_6_5 => self == Self::Uint16,
            gl::INT => self == Self::Int32,
            gl::UNSIGNED_INT
            | gl::UNSIGNED_INT_10F_11F_11F_REV
            | gl::UNSIGNED_INT_2_10_10_10_REV
            | gl::UNSIGNED_INT_24_8
            | gl::UNSIGNED_INT_5_9_9_9_REV => self == Self::Uint32,
            gl::FLOAT => self == Self::Float32,
            // A float and a whole number in turn are in none.
            _ => false,
        }
    }
}
