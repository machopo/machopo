//! Textures whose pixels are in blocks of some bytes each (`compressedTexImage2D`): the GPU
//! reads them as they are, and a page has them so. Each format is an extension's.

use protocol::webgl::{self, BLOCK_FORMATS, Block, BlockFormats, Data, MAX_DATA_BYTES};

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

impl Context {
    /// `getParameter`'s: those that the page can have a texture of.
    pub(crate) fn compressed_formats(&self) -> Vec<u32> {
        let formats = BLOCK_FORMATS.iter();
        let on = formats.filter(|its| self.has_extension(its.of));
        on.flat_map(BlockFormats::names).collect()
    }

    /// How `format` has its pixels, if the page can have a texture of it.
    fn block_of(&self, format: u32) -> Option<Block> {
        let mut formats = BLOCK_FORMATS.iter();
        formats.find_map(|its| its.block(format).filter(|_| self.has_extension(its.of)))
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
