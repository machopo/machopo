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
    Floats([f32; 2]),
}

/// A context's numbers by OpenGL's names, as whoever has it gets them.
pub trait ReadLimits {
    /// Each stays as it is in `values` if there is none of that name.
    fn integers(&mut self, name: u32, values: &mut [i32]);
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

impl From<[f32; 2]> for Limit {
    fn from(value: [f32; 2]) -> Self {
        Self::Floats(value)
    }
}

macro_rules! limits {
    ($($(#[$doc:meta])* $field:ident: $kind:ty = $name:literal, at least $least:expr;)*) => {
        /// What a context has at most, and it doesn't change.
        #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, MaxWireLen)]
        pub struct Limits {
            $($(#[$doc])* pub $field: $kind,)*
        }

        impl Limits {
            /// As little as OpenGL ES 2 lets there be.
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

        fn floats(&mut self, name: u32, values: &mut [f32]) {
            self.0 += 1;
            if name == 0x846D {
                values.copy_from_slice(&[1.0, 255.5]);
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
