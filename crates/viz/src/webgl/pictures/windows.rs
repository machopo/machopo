//! On Windows they are textures of Direct3D 11's, on the device that ANGLE draws by, which
//! Viz's of Direct3D 12 opens.

use gfx::Size;
use gl_angle::{Current, Display, Error};
use viz_platform::windows::SharedTextures;
pub use viz_platform::windows::{AcquiredTexture, SharedTexture};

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
        let failed = |error: Error| format!("ANGLE: {error}");
        let angles = gl.device().map_err(failed)?;
        let shared = SharedTextures::new(&gpu.device, &gpu.queue, &angles).make(size)?;
        let texture = gl.create_texture_in(shared.memory()).map_err(failed)?;
        Ok((shared, texture))
    }
}

/// `shared` for Viz to sample, once all is drawn that `gl` was asked to draw till now.
pub fn acquire(gl: &mut Current<'_>, shared: SharedTexture) -> AcquiredTexture {
    let (fence, value) = shared.to_signal();
    let is_signalled = gl.flush_and_signal(fence, value);
    shared.acquire(is_signalled)
}
