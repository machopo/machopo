//! On Linux they are dmabufs, laid out by Viz's driver in a way that ANGLE's knows, too.

use gfx::Size;
use gl_angle::{Current, Display, Dmabuf, DmabufPlane};
pub use viz_platform::linux::{AcquiredTexture, SharedTexture};
use viz_platform::linux::{SharedMemory, SharedTextures};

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
