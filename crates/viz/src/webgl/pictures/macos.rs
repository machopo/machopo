//! On macOS they are textures of Metal's in `IOSurface`s, of the one `MTLDevice` that
//! ANGLE and Viz both have.

use gfx::Size;
use gl_angle::{Current, Display};
use viz_platform::macos::SharedTextures;
pub use viz_platform::macos::{AcquiredTexture, SharedTexture};

use crate::gpu_context::GpuContext;

/// Makes them.
pub struct Maker;

impl Maker {
    pub fn new(_: &Display) -> Self {
        Self
    }

    /// One of `size` on `gpu`, transparent, and what it is in `gl`'s context: a texture.
    pub fn make(
        &self,
        gl: &mut Current<'_>,
        gpu: &GpuContext,
        size: Size,
    ) -> Result<(SharedTexture, u32), String> {
        let shared = SharedTextures::new(&gpu.device, &gpu.queue).make(size)?;
        let texture = gl
            .create_texture_in(shared.memory())
            .map_err(|err| format!("ANGLE: {err}"))?;
        Ok((shared, texture))
    }
}

/// `shared` for Viz to sample, once all is drawn that `gl` was asked to draw till now.
pub fn acquire(gl: &mut Current<'_>, shared: SharedTexture) -> AcquiredTexture {
    let (event, value) = shared.to_signal();
    let is_signalled = gl.flush_and_signal(event, value);
    shared.acquire(is_signalled)
}
