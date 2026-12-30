//! What the images of a renderer process's tiles come to, by what it says of
//! them (`protocol::gpu_raster`): the images themselves are `CrGpuMain`'s
//! (`gpu_raster`), which has only those that were let in here.
//!
//! The process keeps to the same limit, by the same count, and lets go of
//! some before it sends others: one that is past it, or that names an image
//! it hasn't sent, is no renderer of ours.

use std::collections::HashMap;

use gfx::Size;
use protocol::gpu_raster::{BatchImage, ImagePart, MAX_IMAGES};

#[cfg(test)]
mod tests;

/// Why what a process sent isn't let in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImagesRefused {
    /// No renderer sends it.
    Invalid(&'static str),
    /// There is no memory for it, with what all the clients have.
    NoMemory,
}

#[derive(Debug, Default)]
pub(crate) struct RasterImages {
    /// Those all of whose rows have come, and their bytes.
    whole: HashMap<u64, u64>,
    /// The one whose rows are coming.
    coming: Option<Coming>,
    /// What they are together, all of the one that is coming.
    bytes: u64,
}

#[derive(Debug)]
struct Coming {
    image: u64,
    size: Size,
    rows_left: u32,
}

impl RasterImages {
    pub(crate) fn bytes(&self) -> u64 {
        self.bytes
    }

    pub(crate) fn let_go(&mut self, images: &[u64]) -> Result<(), ImagesRefused> {
        for image in images {
            let bytes = self.whole.remove(image);
            let bytes = bytes.ok_or(ImagesRefused::Invalid("an image that isn't there"))?;
            self.bytes = self.bytes.saturating_sub(bytes);
        }
        Ok(())
    }

    /// Lets `parts` in: their images and those there are may be `most` bytes
    /// together, and those that begin with them `room`.
    pub(crate) fn take(
        &mut self,
        parts: &[ImagePart],
        most: u64,
        mut room: u64,
    ) -> Result<(), ImagesRefused> {
        for &ImagePart { image, size, rows } in parts {
            let mut coming = match self.coming.take() {
                Some(coming) if (coming.image, coming.size) == (image, size) => coming,
                Some(_) => return Err(ImagesRefused::Invalid("another before all of the last")),
                None => {
                    self.begin(image, size, most, &mut room)?;
                    let rows_left = size.height;
                    Coming {
                        image,
                        size,
                        rows_left,
                    }
                }
            };
            let left = coming.rows_left.checked_sub(rows);
            coming.rows_left = left.ok_or(ImagesRefused::Invalid("more rows than an image has"))?;
            if coming.rows_left == 0 {
                self.whole.insert(image, bytes_of(size));
            } else {
                self.coming = Some(coming);
            }
        }
        Ok(())
    }

    /// Lets `images` in, which the process's tiles have the GPU draw, as
    /// [`take`](Self::take) does those that come with their pixels.
    pub(crate) fn draw(
        &mut self,
        images: &[BatchImage],
        most: u64,
        mut room: u64,
    ) -> Result<(), ImagesRefused> {
        if self.coming.is_some() && !images.is_empty() {
            return Err(ImagesRefused::Invalid("another before all of the last"));
        }
        for &BatchImage { image, size, .. } in images {
            self.begin(image, size, most, &mut room)?;
            self.whole.insert(image, bytes_of(size));
        }
        Ok(())
    }

    /// `image` takes its room.
    fn begin(
        &mut self,
        image: u64,
        size: Size,
        most: u64,
        room: &mut u64,
    ) -> Result<(), ImagesRefused> {
        let bytes = bytes_of(size);
        if self.whole.contains_key(&image) {
            return Err(ImagesRefused::Invalid("an image called as another is"));
        }
        if self.whole.len() >= MAX_IMAGES || self.bytes.saturating_add(bytes) > most {
            return Err(ImagesRefused::Invalid("images past the client's limit"));
        }
        *room = room.checked_sub(bytes).ok_or(ImagesRefused::NoMemory)?;
        self.bytes = self.bytes.saturating_add(bytes);
        Ok(())
    }
}

fn bytes_of(size: Size) -> u64 {
    let bytes = size.checked_byte_size().map(u64::try_from);
    bytes.and_then(Result::ok).unwrap_or(u64::MAX)
}
