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

    /// The same of what `readPixels` may have.
    pub(crate) fn is_kind_to_read(self, kind: u32) -> bool {
        let on = |extension| self.on.has(extension);
        match kind {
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

/// How many bytes a pixel of `format` has whose parts are of `kind`: none if no pixel is so.
pub(crate) fn bytes_of_a_pixel(format: u32, kind: u32) -> Option<usize> {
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
        (_, gl::INT | gl::UNSIGNED_INT) if is_whole => 4,
        (_, gl::HALF_FLOAT | gl::HALF_FLOAT_OES) if !is_whole => 2,
        (_, gl::FLOAT) if !is_whole => 4,
        _ => return None,
    };
    Some(parts.saturating_mul(part))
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
