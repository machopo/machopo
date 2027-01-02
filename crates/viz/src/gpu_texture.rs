//! The textures Viz makes, each with what its memory is for ([`Kind`]), which
//! making one asks: nowhere else in Viz is one made.
//!
//! Viz's buffers aren't counted: each is a frame's, or an upload's, and the
//! GPU has it for some milliseconds after Viz let it go.

use std::ops::Deref;
use std::sync::Arc;

use base::memory_dump::{Counted, Kind};
use gfx::Size;

/// A texture of the GPU's, counted as what it is for. wgpu's own is shared by
/// whoever has a clone of it, and its views; these are, too, and it is counted
/// until the last of them goes.
#[derive(Debug, Clone)]
pub(crate) struct Texture {
    texture: wgpu::Texture,
    /// `None` of one that whoever made it counts.
    counted: Option<Arc<Counted>>,
}

impl Texture {
    /// One of `size` for `kind`, of one layer and one level, with nothing in it
    /// yet.
    pub(crate) fn new(
        device: &wgpu::Device,
        kind: Kind,
        label: &'static str,
        size: Size,
        format: wgpu::TextureFormat,
        usage: wgpu::TextureUsages,
    ) -> Self {
        #[expect(
            clippy::disallowed_methods,
            reason = "the one place that makes Viz's, and counts them"
        )]
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size.width,
                height: size.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        });
        let counted = Counted::new(kind, bytes(&texture));
        Self {
            texture,
            counted: Some(Arc::new(counted)),
        }
    }

    /// `texture`, which another made and counts.
    pub(crate) fn of_another(texture: wgpu::Texture) -> Self {
        Self {
            texture,
            counted: None,
        }
    }

    /// The same, which whoever asks for this counts from now on.
    pub(crate) fn uncounted(self) -> Self {
        Self {
            counted: None,
            ..self
        }
    }

    /// It is for `kind` from now on.
    pub(crate) fn is_now(&self, kind: Kind) {
        if let Some(counted) = &self.counted {
            counted.is_now(kind);
        }
    }

    #[cfg(test)]
    pub(crate) fn counted(&self) -> Option<(Kind, u64)> {
        self.counted
            .as_ref()
            .map(|counted| (counted.kind(), counted.bytes()))
    }
}

impl Deref for Texture {
    type Target = wgpu::Texture;

    fn deref(&self) -> &wgpu::Texture {
        &self.texture
    }
}

/// How many bytes `texture`, of one level, has of pixels. What a driver adds,
/// to lay them out, is in what it says it has in all.
pub(crate) fn bytes(texture: &wgpu::Texture) -> u64 {
    let size = texture.size();
    // Of a texture there is: no side is over the device's limit.
    texture
        .format()
        .theoretical_memory_footprint(size)
        .saturating_mul(u64::from(texture.sample_count()))
}
