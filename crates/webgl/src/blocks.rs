//! Textures whose pixels are in blocks of some bytes each (`compressedTexImage2D`): the GPU
//! reads them as they are, and a page has them so. Each format is an extension's.

use protocol::webgl::{self, Data, Extension, MAX_DATA_BYTES};

use crate::parameter::offset_of;
use crate::texture::{Array, Place};
use crate::{Command, Context, gl};

/// Where a page has blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocks<A> {
    In(A),
    /// So many bytes of the buffer that is bound for that, from `offset` on.
    InBuffer {
        size: i32,
        offset: i64,
    },
}

/// How a format has its pixels.
#[derive(Clone, Copy)]
struct Block {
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
struct Formats {
    of: Extension,
    first: u32,
    blocks: &'static [Block],
}

const fn formats(of: Extension, first: u32, blocks: &'static [Block]) -> Formats {
    Formats { of, first, blocks }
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
const ALL: &[Formats] = &[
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

impl Block {
    /// Of a texture of `width` by `height` pixels.
    fn bytes_of(&self, width: usize, height: usize) -> Option<usize> {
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

impl Context {
    /// `getParameter`'s: those that the page can have a texture of.
    pub(crate) fn compressed_formats(&self) -> Vec<u32> {
        let on = ALL.iter().filter(|formats| self.has_extension(formats.of));
        on.flat_map(|formats| (formats.first..).take(formats.blocks.len()))
            .collect()
    }

    /// How `format` has its pixels, if the page can have a texture of it.
    fn block_of(&self, format: u32) -> Option<Block> {
        let mut on = ALL.iter().filter(|formats| self.has_extension(formats.of));
        on.find_map(|formats| {
            let index = usize::try_from(format.checked_sub(formats.first)?).ok()?;
            formats.blocks.get(index).copied()
        })
    }

    pub(crate) fn is_compressed(&self, format: u32) -> bool {
        self.block_of(format).is_some()
    }

    /// Has a texture have `blocks` of `format` at `place`, by the command that `of` makes of
    /// the last of them: all before is sent by itself. Else which error it is.
    fn send_blocks<A: Array>(
        &mut self,
        place: &Place,
        format: u32,
        blocks: Blocks<A>,
        of: impl FnOnce(webgl::Blocks<'_>) -> Command<'_>,
    ) -> Result<(), u32> {
        let block = self.block_of(format).ok_or(gl::INVALID_ENUM)?;
        let array = match blocks {
            Blocks::InBuffer { size, offset } => {
                let offset = offset_of(offset)?;
                self.run(&of(webgl::Blocks::InBuffer { offset, size }));
                return Ok(());
            }
            Blocks::In(array) => array,
        };
        let len = array.size().ok_or(gl::INVALID_VALUE)?;
        let size = self.size_of(place);
        let bytes = size
            .and_then(|[width, height, depth]| block.bytes_of(width, height)?.checked_mul(depth));
        if bytes != Some(len) {
            // ANGLE has other errors that come before that one. A single byte is wrong for
            // each format.
            self.run(&of(webgl::Blocks::Here(Data(&[0]))));
            return Ok(());
        }
        let most = usize::try_from(self.limits.max_texture_size).unwrap_or(0);
        if len > most.saturating_pow(2) {
            // There are layers of that size, but no more of it is kept for one command.
            return Err(gl::OUT_OF_MEMORY);
        }
        let sent = array.lend(len, |blocks| {
            let mut rest = blocks;
            while let Some((piece, after)) = rest.split_at_checked(MAX_DATA_BYTES)
                && !after.is_empty()
            {
                self.run(&Command::BlocksBefore(Data(piece)));
                rest = after;
            }
            self.run(&of(webgl::Blocks::Here(Data(rest))));
        });
        sent.ok_or(gl::INVALID_VALUE)
    }

    /// `compressedTexImage2D`, and `compressedTexImage3D`.
    pub fn compressed_tex_image<A: Array>(
        &mut self,
        place: Place,
        internal_format: u32,
        border: i32,
        blocks: Blocks<A>,
    ) {
        let Place {
            target,
            level,
            size,
            ..
        } = place;
        self.compressed(&place, internal_format, blocks, |blocks| {
            Command::CompressedTexImage {
                target,
                level,
                internal_format,
                size,
                border,
                blocks,
            }
        });
    }

    /// `compressedTexSubImage2D`, and `compressedTexSubImage3D`.
    pub fn compressed_tex_sub_image<A: Array>(
        &mut self,
        place: Place,
        at: [i32; 3],
        format: u32,
        blocks: Blocks<A>,
    ) {
        let Place {
            target,
            level,
            size,
            ..
        } = place;
        self.compressed(&place, format, blocks, |blocks| {
            Command::CompressedTexSubImage {
                target,
                level,
                at,
                size,
                format,
                blocks,
            }
        });
    }

    fn compressed<A: Array>(
        &mut self,
        place: &Place,
        format: u32,
        blocks: Blocks<A>,
        of: impl FnOnce(webgl::Blocks<'_>) -> Command<'_>,
    ) {
        if !self.may_fill(place, matches!(blocks, Blocks::InBuffer { .. })) {
            return;
        }
        if let Err(error) = self.send_blocks(place, format, blocks, of) {
            self.fail(error);
        }
    }
}
