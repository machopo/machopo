//! On Windows they are textures of Direct3D 11's, on the device that ANGLE draws by, which
//! Viz's of Direct3D 12 opens.

use std::sync::PoisonError;

use gfx::Size;
use gl_angle::{Current, Display, Error};
use viz_platform::windows::SharedTextures;
pub use viz_platform::windows::{AcquiredTexture, LentTexture, SharedTexture};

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

    /// One of `size` on `gpu` for that to draw to, and what it is in `gl`'s context: a texture
    /// to be read. It is transparent.
    pub fn lend(
        &self,
        gl: &mut Current<'_>,
        gpu: &GpuContext,
        size: Size,
    ) -> Result<(LentTexture, u32), String> {
        let failed = |error: Error| format!("ANGLE: {error}");
        let angles = gl.device().map_err(failed)?;
        let lent = SharedTextures::new(&gpu.device, &gpu.queue, &angles).make_lent(size)?;
        let texture = gl.create_texture_in(lent.memory()).map_err(failed)?;
        Ok((lent, texture))
    }
}

/// Submits `commands`, which draw to all of `lent`, `texture` to `gl`: once `gl` has read of it
/// what it was asked to till now, if it `is_read`. What `gl` is asked to read of it from now on
/// waits for that.
pub fn draw(
    gl: &mut Current<'_>,
    gpu: &GpuContext,
    (lent, texture): (&mut LentTexture, u32),
    is_read: bool,
    commands: wgpu::CommandBuffer,
) -> Result<(), String> {
    let (fence, value) = lent.to_signal();
    let is_signalled = is_read && gl.flush_and_signal(fence, value);
    let drawn = {
        let _submitting = gpu
            .submit_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        lent.draw(is_signalled, commands)?
    };
    if is_read {
        let read = gl.is_drawn_to(texture, lent.memory());
        read.map_err(|error| format!("ANGLE: {error}"))?;
    }
    let (fence, _) = lent.to_signal();
    if gl.wait_for(fence, drawn) {
        Ok(())
    } else {
        Err("ANGLE doesn't wait for it".into())
    }
}

/// `shared` for Viz to sample, once all is drawn that `gl` was asked to draw till now.
pub fn acquire(gl: &mut Current<'_>, shared: SharedTexture) -> AcquiredTexture {
    let (fence, value) = shared.to_signal();
    let is_signalled = gl.flush_and_signal(fence, value);
    shared.acquire(is_signalled)
}
