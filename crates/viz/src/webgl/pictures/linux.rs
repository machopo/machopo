//! On Linux they are dmabufs, laid out by Viz's driver in a way that ANGLE's knows, too.

use gfx::Size;
use gl_angle::{Current, Display, Dmabuf, DmabufPlane};
pub use viz_platform::linux::{AcquiredTexture, LentTexture, SharedTexture};
use viz_platform::linux::{SharedMemory, SharedTextures, wait_for_sync_file};

use crate::gpu_context::GpuContext;

/// Makes them.
pub struct Maker {
    /// How ANGLE's driver can have them laid out.
    pub modifiers: Vec<u64>,
}

impl Maker {
    pub fn new(display: &Display) -> Self {
        Self {
            modifiers: display.dmabuf_modifiers(),
        }
    }

    /// One of `size` on `gpu`, transparent, and what it is in `gl`'s context: a texture.
    pub fn make(
        &self,
        gl: &mut Current<'_>,
        gpu: &GpuContext,
        size: Size,
    ) -> Result<(SharedTexture, u32), String> {
        let shared = SharedTextures::new(&gpu.device, &gpu.queue, &gpu.submit_lock)?
            .make(size, &self.modifiers)?;
        let memory = shared.memory();
        let texture = gl
            .create_texture_in(&dmabuf_of(&memory, &planes_of(&memory)))
            .map_err(|err| format!("ANGLE: {err}"))?;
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
        let lent = SharedTextures::new(&gpu.device, &gpu.queue, &gpu.submit_lock)?
            .make_lent(size, &self.modifiers)?;
        let memory = lent.memory();
        let texture = gl
            .create_texture_in(&dmabuf_of(&memory, &planes_of(&memory)))
            .map_err(|err| format!("ANGLE: {err}"))?;
        Ok((lent, texture))
    }
}

/// Submits `commands`, which draw to all of `lent`, a texture to `gl`: once `gl` has read of it
/// what it was asked to till now, if it `is_read`. What `gl` is asked to read of it from now on
/// waits for that.
pub fn draw(
    gl: &mut Current<'_>,
    _: &GpuContext,
    (lent, _): (&mut LentTexture, u32),
    is_read: bool,
    commands: wgpu::CommandBuffer,
) -> Result<(), String> {
    let read = if is_read { gl.flush_with_fence() } else { None };
    let drawn = lent.draw(read, commands)?;
    if let Some(fence) = drawn.and_then(|drawn| gl.wait_for(drawn).err()) {
        wait_for_sync_file(&fence);
    }
    Ok(())
}

/// `shared` for Viz to sample, once all is drawn that `gl` was asked to draw till now.
pub fn acquire(gl: &mut Current<'_>, shared: SharedTexture) -> AcquiredTexture {
    shared.acquire(gl.flush_with_fence())
}

/// `memory` as ANGLE is told of it, with its `planes`.
pub fn dmabuf_of<'a>(memory: &SharedMemory<'a>, planes: &'a [DmabufPlane]) -> Dmabuf<'a> {
    Dmabuf {
        memory: memory.dmabuf,
        width: memory.size.width,
        height: memory.size.height,
        modifier: memory.modifier,
        planes,
    }
}

pub fn planes_of(memory: &SharedMemory<'_>) -> Vec<DmabufPlane> {
    let planes = memory.planes.iter();
    let as_angles = planes.map(|plane| DmabufPlane {
        offset: plane.offset,
        stride: plane.stride,
    });
    as_angles.collect()
}
