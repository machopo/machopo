//! How the textures' formats have their pixels that are in blocks of some bytes each: the
//! GPU reads them as they are.

use super::Extension;

/// The pixels that have bytes together, and how many.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block {
    width: usize,
    height: usize,
    bytes: usize,
    /// So many of them at least are each side, whatever the texture's is.
    least: usize,
}

const fn block(width: usize, height: usize, bytes: usize) -> Block {
    Block {
        width,
        height,
        bytes,
        least: 1,
    }
}

/// Half a byte a pixel, and a whole one.
const HALF: Block = block(4, 4, 8);
const WHOLE: Block = block(4, 4, 16);

/// The formats of an extension from the first on, by how each has its pixels.
#[derive(Debug, Clone, Copy)]
pub struct BlockFormats {
    pub of: Extension,
    first: u32,
    blocks: &'static [Block],
}

const fn formats(of: Extension, first: u32, blocks: &'static [Block]) -> BlockFormats {
    BlockFormats { of, first, blocks }
}

const ASTC: &[Block] = &[
    WHOLE,
    block(5, 4, 16),
    block(5, 5, 16),
    block(6, 5, 16),
    block(6, 6, 16),
    block(8, 5, 16),
    block(8, 6, 16),
    block(8, 8, 16),
    block(10, 5, 16),
    block(10, 6, 16),
    block(10, 8, 16),
    block(10, 10, 16),
    block(12, 10, 16),
    block(12, 12, 16),
];

/// A PVRTC texture has two blocks a side at least, as each pixel is of the four next to it.
const PVRTC: &[Block] = &[
    Block { least: 2, ..HALF },
    Block {
        width: 8,
        least: 2,
        ..HALF
    },
    Block { least: 2, ..HALF },
    Block {
        width: 8,
        least: 2,
        ..HALF
    },
];

/// Every format of WebGL's extensions.
pub const BLOCK_FORMATS: &[BlockFormats] = &[
    formats(Extension::ExtTextureCompressionBptc, 0x8E8C, &[WHOLE; 4]),
    formats(
        Extension::ExtTextureCompressionRgtc,
        0x8DBB,
        &[HALF, HALF, WHOLE, WHOLE],
    ),
    formats(Extension::WebglCompressedTextureAstc, 0x93B0, ASTC),
    formats(Extension::WebglCompressedTextureAstc, 0x93D0, ASTC),
    formats(
        Extension::WebglCompressedTextureEtc,
        0x9270,
        &[
            HALF, HALF, WHOLE, WHOLE, HALF, HALF, HALF, HALF, WHOLE, WHOLE,
        ],
    ),
    formats(Extension::WebglCompressedTextureEtc1, 0x8D64, &[HALF]),
    formats(Extension::WebglCompressedTexturePvrtc, 0x8C00, PVRTC),
    formats(
        Extension::WebglCompressedTextureS3tc,
        0x83F0,
        &[HALF, HALF, WHOLE, WHOLE],
    ),
    formats(
        Extension::WebglCompressedTextureS3tcSrgb,
        0x8C4C,
        &[HALF, HALF, WHOLE, WHOLE],
    ),
];

impl BlockFormats {
    /// OpenGL's numbers for them.
    pub fn names(&self) -> impl Iterator<Item = u32> + use<> {
        (self.first..).take(self.blocks.len())
    }

    /// How `format` has its pixels, if it is one of them.
    pub fn block(&self, format: u32) -> Option<Block> {
        let index = usize::try_from(format.checked_sub(self.first)?).ok()?;
        self.blocks.get(index).copied()
    }
}

impl Block {
    /// How many bytes a texture of `width` by `height` pixels has, if that can be said.
    pub fn bytes_of(&self, width: usize, height: usize) -> Option<usize> {
        if width == 0 || height == 0 {
            return Some(0);
        }
        let of = |side: usize, of_one: usize| {
            Some(
                side.checked_next_multiple_of(of_one)?
                    .checked_div(of_one)?
                    .max(self.least),
            )
        };
        of(width, self.width)?
            .checked_mul(of(height, self.height)?)?
            .checked_mul(self.bytes)
    }
}
