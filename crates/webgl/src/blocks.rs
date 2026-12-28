//! Textures whose pixels are in blocks of some bytes each (`compressedTexImage2D`): the GPU
//! reads them as they are, and a page has them so. Each format is an extension's.

use protocol::webgl::{Data, Extension, MAX_DATA_BYTES};

use crate::{Command, Context, gl};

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

    /// What of `blocks`, which a page has for `width` by `height` pixels of `format`, goes in
    /// the command that has them: all before that is sent. None if the format is wrong.
    fn last_blocks<'a>(
        &mut self,
        format: u32,
        [width, height]: [i32; 2],
        blocks: &'a [u8],
    ) -> Option<&'a [u8]> {
        let Some(block) = self.block_of(format) else {
            self.fail(gl::INVALID_ENUM);
            return None;
        };
        let most = usize::try_from(self.limits().max_texture_size).unwrap_or(0);
        let side = |side| usize::try_from(side).ok().filter(|side| *side <= most);
        let bytes = side(width).zip(side(height));
        let bytes = bytes.and_then(|(width, height)| block.bytes_of(width, height));
        if bytes != Some(blocks.len()) {
            // ANGLE has other errors that come before that one. A single byte is wrong for
            // each format.
            return Some(&[0]);
        }
        let mut rest = blocks;
        while let Some((piece, after)) = rest.split_at_checked(MAX_DATA_BYTES)
            && !after.is_empty()
        {
            self.run(&Command::BlocksBefore(Data(piece)));
            rest = after;
        }
        Some(rest)
    }

    /// `compressedTexImage2D`.
    #[expect(clippy::too_many_arguments, reason = "WebGL's")]
    pub fn compressed_tex_image_2d(
        &mut self,
        target: u32,
        level: i32,
        internal_format: u32,
        width: i32,
        height: i32,
        border: i32,
        blocks: &[u8],
    ) {
        if !self.has_image(target) {
            return;
        }
        if let Some(blocks) = self.last_blocks(internal_format, [width, height], blocks) {
            self.run(&Command::CompressedTexImage2D {
                target,
                level,
                internal_format,
                width,
                height,
                border,
                blocks: Data(blocks),
            });
        }
    }

    /// `compressedTexSubImage2D`.
    #[expect(clippy::too_many_arguments, reason = "WebGL's")]
    pub fn compressed_tex_sub_image_2d(
        &mut self,
        target: u32,
        level: i32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        format: u32,
        blocks: &[u8],
    ) {
        if !self.has_image(target) {
            return;
        }
        if let Some(blocks) = self.last_blocks(format, [width, height], blocks) {
            self.run(&Command::CompressedTexSubImage2D {
                target,
                level,
                x,
                y,
                width,
                height,
                format,
                blocks: Data(blocks),
            });
        }
    }
}
