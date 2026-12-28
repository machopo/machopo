//! What a WebGL context has at most: numbers of the driver's, which a page asks for by
//! OpenGL's names (`getParameter`) and which decide some of what it may call.

use base::numerics::saturated_cast;
use gfx::Size;
use serde::{Deserialize, Serialize};

use crate::MaxWireLen;
use crate::viz::MAX_TEXTURE_SIZE;

/// The most pixels that a context draws on: about as many as an 8K monitor has. One that is
/// high or wide may have as many.
const MAX_DRAWING_BUFFER_AREA: f64 = 5760.0 * 5760.0;

/// One of the [`Limits`], as a page is told it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Limit {
    Integer(i32),
    Integers([i32; 2]),
    /// One that may have more than 32 bits.
    Long(i64),
    Float(f32),
    Floats([f32; 2]),
}

/// A context's numbers by OpenGL's names, as whoever has it gets them.
pub trait ReadLimits {
    /// Each stays as it is in `values` if there is none of that name.
    fn integers(&mut self, name: u32, values: &mut [i32]);
    fn long_integers(&mut self, name: u32, values: &mut [i64]);
    fn floats(&mut self, name: u32, values: &mut [f32]);
}

/// What one of them is.
trait Read: Sized + Into<Limit> {
    /// `self` if there is none.
    fn or_read(self, name: u32, from: &mut impl ReadLimits) -> Self;
}

impl Read for i32 {
    fn or_read(self, name: u32, from: &mut impl ReadLimits) -> Self {
        let mut value = [self];
        from.integers(name, &mut value);
        let [value] = value;
        value
    }
}

impl Read for [i32; 2] {
    fn or_read(mut self, name: u32, from: &mut impl ReadLimits) -> Self {
        from.integers(name, &mut self);
        self
    }
}

impl Read for i64 {
    fn or_read(self, name: u32, from: &mut impl ReadLimits) -> Self {
        let mut value = [self];
        from.long_integers(name, &mut value);
        let [value] = value;
        value
    }
}

impl Read for f32 {
    fn or_read(self, name: u32, from: &mut impl ReadLimits) -> Self {
        let mut value = [self];
        from.floats(name, &mut value);
        let [value] = value;
        value
    }
}

impl Read for [f32; 2] {
    fn or_read(mut self, name: u32, from: &mut impl ReadLimits) -> Self {
        from.floats(name, &mut self);
        self
    }
}

impl From<i32> for Limit {
    fn from(value: i32) -> Self {
        Self::Integer(value)
    }
}

impl From<[i32; 2]> for Limit {
    fn from(value: [i32; 2]) -> Self {
        Self::Integers(value)
    }
}

impl From<i64> for Limit {
    fn from(value: i64) -> Self {
        Self::Long(value)
    }
}

impl From<f32> for Limit {
    fn from(value: f32) -> Self {
        Self::Float(value)
    }
}

impl From<[f32; 2]> for Limit {
    fn from(value: [f32; 2]) -> Self {
        Self::Floats(value)
    }
}

macro_rules! limits {
    (
        $(#[$of:meta])*
        $limits:ident {
            $($(#[$doc:meta])* $field:ident: $kind:ty = $name:literal, at least $least:expr;)*
        }
    ) => {
        $(#[$of])*
        #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, MaxWireLen)]
        pub struct $limits {
            $($(#[$doc])* pub $field: $kind,)*
        }

        impl $limits {
            /// As little as OpenGL ES lets there be.
            pub const LEAST: Self = Self { $($field: $least,)* };

            pub fn read(from: &mut impl ReadLimits) -> Self {
                Self { $($field: Self::LEAST.$field.or_read($name, from),)* }
            }

            /// The one that OpenGL calls `name`.
            pub fn of_name(&self, name: u32) -> Option<Limit> {
                Some(match name {
                    $($name => self.$field.into(),)*
                    _ => return None,
                })
            }
        }
    };
}

limits! {
/// What a context has at most, and it doesn't change.
Limits {
    aliased_line_width_range: [f32; 2] = 0x846E, at least [1.0, 1.0];
    aliased_point_size_range: [f32; 2] = 0x846D, at least [1.0, 1.0];
    max_combined_texture_image_units: i32 = 0x8B4D, at least 8;
    max_cube_map_texture_size: i32 = 0x851C, at least 16;
    max_fragment_uniform_vectors: i32 = 0x8DFD, at least 16;
    max_renderbuffer_size: i32 = 0x84E8, at least 1;
    max_texture_image_units: i32 = 0x8872, at least 8;
    max_texture_size: i32 = 0x0D33, at least 64;
    max_varying_vectors: i32 = 0x8DFC, at least 8;
    /// How many attributes of its vertices a shader may read.
    max_vertex_attribs: i32 = 0x8869, at least 8;
    max_vertex_texture_image_units: i32 = 0x8B4C, at least 0;
    max_vertex_uniform_vectors: i32 = 0x8DFB, at least 128;
    /// How wide what it draws on is at most, and how high.
    max_viewport_dims: [i32; 2] = 0x0D3A, at least [64, 64];
    subpixel_bits: i32 = 0x0D50, at least 4;
}
}

limits! {
/// What one of WebGL 2's has besides.
WebGl2Limits {
    max_3d_texture_size: i32 = 0x8073, at least 256;
    max_array_texture_layers: i32 = 0x88FF, at least 256;
    max_color_attachments: i32 = 0x8CDF, at least 4;
    max_combined_fragment_uniform_components: i64 = 0x8A33, at least 50_048;
    max_combined_uniform_blocks: i32 = 0x8A2E, at least 24;
    max_combined_vertex_uniform_components: i64 = 0x8A31, at least 50_176;
    max_draw_buffers: i32 = 0x8824, at least 4;
    max_element_index: i64 = 0x8D6B, at least 0x00FF_FFFF;
    max_elements_indices: i32 = 0x80E9, at least 0;
    max_elements_vertices: i32 = 0x80E8, at least 0;
    max_fragment_input_components: i32 = 0x9125, at least 60;
    max_fragment_uniform_blocks: i32 = 0x8A2D, at least 12;
    max_fragment_uniform_components: i32 = 0x8B49, at least 896;
    max_program_texel_offset: i32 = 0x8905, at least 7;
    max_samples: i32 = 0x8D57, at least 4;
    max_server_wait_timeout: i64 = 0x9111, at least 0;
    max_texture_lod_bias: f32 = 0x84FD, at least 2.0;
    max_transform_feedback_interleaved_components: i32 = 0x8C8A, at least 64;
    max_transform_feedback_separate_attribs: i32 = 0x8C8B, at least 4;
    max_transform_feedback_separate_components: i32 = 0x8C80, at least 4;
    max_uniform_block_size: i64 = 0x8A30, at least 16_384;
    max_uniform_buffer_bindings: i32 = 0x8A2F, at least 24;
    max_varying_components: i32 = 0x8B4B, at least 60;
    max_vertex_output_components: i32 = 0x9122, at least 64;
    max_vertex_uniform_blocks: i32 = 0x8A2B, at least 12;
    max_vertex_uniform_components: i32 = 0x8B4A, at least 1024;
    /// It is negative: as far back as a shader may read.
    min_program_texel_offset: i32 = 0x8904, at least -8;
    /// What a part of a buffer that uniforms are read from begins at a multiple of.
    uniform_buffer_offset_alignment: i32 = 0x8A34, at least 256;
}
}

impl Limits {
    /// How large what it draws on is for a canvas of `canvas`, in pixels: as large, where
    /// that can be, and else smaller, as Chromium has it
    /// (`WebGLRenderingContextBase::Reshape`). Both ends go by it.
    pub fn drawing_buffer(&self, canvas: Size) -> Size {
        let [max_width, max_height] = self.max_viewport_dims.map(|max| {
            let max = max
                .min(self.max_texture_size)
                .min(self.max_renderbuffer_size);
            u32::try_from(max).unwrap_or(0).clamp(1, MAX_TEXTURE_SIZE)
        });
        let width = canvas.width.clamp(1, max_width);
        let height = canvas.height.clamp(1, max_height);
        let too_large = f64::from(width) * f64::from(height) / MAX_DRAWING_BUFFER_AREA;
        if too_large <= 1.0 {
            return Size::new(width, height);
        }
        let less = |side: u32| saturated_cast::<u32, f64>(f64::from(side) / too_large.sqrt());
        Size::new(less(width).max(1), less(height).max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A driver that has few of them, and says how many were asked for.
    struct Driver(usize);

    impl ReadLimits for Driver {
        fn integers(&mut self, name: u32, values: &mut [i32]) {
            self.0 += 1;
            match name {
                0x0D33 => values.fill(4096),
                0x0D3A => values.copy_from_slice(&[8192, 1000]),
                _ => {}
            }
        }

        fn long_integers(&mut self, name: u32, values: &mut [i64]) {
            self.0 += 1;
            if name == 0x8D6B {
                values.fill(0xFFFF_FFFF);
            }
        }

        fn floats(&mut self, name: u32, values: &mut [f32]) {
            self.0 += 1;
            match name {
                0x846D => values.copy_from_slice(&[1.0, 255.5]),
                0x84FD => values.fill(15.5),
                _ => {}
            }
        }
    }

    #[test]
    fn each_is_what_the_driver_says_or_the_least_there_is() {
        let mut driver = Driver(0);
        let limits = Limits::read(&mut driver);
        assert_eq!(driver.0, 14);
        let wanted = Limits {
            aliased_point_size_range: [1.0, 255.5],
            max_texture_size: 4096,
            max_viewport_dims: [8192, 1000],
            ..Limits::LEAST
        };
        assert_eq!(limits, wanted);
        assert_eq!(limits.of_name(0x0D33), Some(Limit::Integer(4096)));
        assert_eq!(limits.of_name(0x0D3A), Some(Limit::Integers([8192, 1000])));
        assert_eq!(limits.of_name(0x846D), Some(Limit::Floats([1.0, 255.5])));
        assert_eq!(limits.of_name(0x8869), Some(Limit::Integer(8)));
        assert_eq!(limits.of_name(0x0D34), None);

        let mut driver = Driver(0);
        let limits = WebGl2Limits::read(&mut driver);
        assert_eq!(driver.0, 28);
        let wanted = WebGl2Limits {
            max_element_index: 0xFFFF_FFFF,
            max_texture_lod_bias: 15.5,
            ..WebGl2Limits::LEAST
        };
        assert_eq!(limits, wanted);
        assert_eq!(limits.of_name(0x8D6B), Some(Limit::Long(0xFFFF_FFFF)));
        assert_eq!(limits.of_name(0x84FD), Some(Limit::Float(15.5)));
        assert_eq!(limits.of_name(0x8904), Some(Limit::Integer(-8)));
        assert_eq!(limits.of_name(0x0D33), None);
    }

    /// As large as the canvas, but never nothing, longer than there can be, nor so large
    /// that a few take all of the GPU's memory: then its sides keep their proportion.
    #[test]
    fn what_a_canvas_is_drawn_on_has_a_size_that_there_can_be() {
        let limits = |max_texture_size, max_viewport_dims| Limits {
            max_texture_size,
            max_viewport_dims,
            max_renderbuffer_size: i32::MAX,
            ..Limits::LEAST
        };
        let of = |limits: Limits, width, height| {
            let Size { width, height } = limits.drawing_buffer(Size::new(width, height));
            (width, height)
        };
        let most = MAX_TEXTURE_SIZE;
        let max = i32::try_from(most).unwrap();
        let usual = limits(max, [max; 2]);
        for size in [(300, 150), (1, 1), (7680, 4320), (5760, 5760), (most, 2000)] {
            assert_eq!(of(usual, size.0, size.1), size);
        }
        assert_eq!(of(usual, 0, 0), (1, 1));
        assert_eq!(of(usual, most + 1, 1), (most, 1));
        assert_eq!(of(usual, 1, u32::MAX), (1, most));
        assert_eq!(of(usual, 8192, 8192), (5760, 5760));
        // First as wide as there can be, then smaller either way.
        assert_eq!((most, of(usual, 11520, 5760)), (8192, (6869, 4829)));
        // What the driver has less of counts.
        assert_eq!(of(limits(2048, [4096; 2]), 5000, 5000), (2048, 2048));
        assert_eq!(of(limits(4096, [1000, 500]), 5000, 5000), (1000, 500));
        let few = Limits {
            max_renderbuffer_size: 700,
            ..usual
        };
        assert_eq!(of(few, 5000, 5000), (700, 700));
        assert_eq!(of(limits(i32::MAX, [i32::MAX; 2]), u32::MAX, 1), (most, 1));
        assert_eq!(of(limits(-1, [0, 5]), 9, 9), (1, 1));
    }
}
