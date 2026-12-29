//! What stands in for the system's decoder in tests, those of the crates above
//! too: a picture with the samples it is given, in memory of the kind that the
//! system's decoder leaves its own in; and what keeps the GPU from being done. The
//! product never asks for any of it.

use std::ptr::NonNull;

use gfx::Size;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::{CFDictionary, CFRetained, CFString, CFType};
use objc2_core_video::{
    CVPixelBufferCreate, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane,
    CVPixelBufferGetHeightOfPlane, CVPixelBufferGetPlaneCount, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};
use objc2_metal::{
    MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandQueue, MTLDevice, MTLSharedEvent,
};
use wgpu::hal::api::Metal;

use super::DecodedImage;

/// A picture of `size` with the samples `y`, and `uv` in turn, row after row.
pub fn decoded_image(size: Size, y: &[u8], uv: &[u8]) -> Result<DecodedImage, String> {
    let image = of_kind(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, size)?;
    let DecodedImage(buffer) = &image;
    if CVPixelBufferGetPlaneCount(buffer) != 2 {
        return Err("not two planes".to_owned());
    }
    // SAFETY: let go of below, by the same flags, once it is written.
    let locked = unsafe { CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::empty()) };
    if locked != 0 {
        return Err(format!("CVPixelBufferLockBaseAddress: {locked}"));
    }
    let row = usize::try_from(size.width.next_multiple_of(2)).unwrap_or(usize::MAX);
    let mut is_whole = true;
    for (plane, samples, row) in [(0, y, size.width as usize), (1, uv, row)] {
        let rows = CVPixelBufferGetHeightOfPlane(buffer, plane);
        let stride = CVPixelBufferGetBytesPerRowOfPlane(buffer, plane);
        let start = CVPixelBufferGetBaseAddressOfPlane(buffer, plane).cast::<u8>();
        is_whole &= samples.len() == rows.saturating_mul(row) && row <= stride && !start.is_null();
        if !is_whole {
            break;
        }
        for (at, samples) in samples.chunks(row).enumerate() {
            // SAFETY: the plane is locked, and has `rows` rows of `stride` bytes, of
            // which `at` is one and `row` are no more; nobody else has it yet.
            unsafe {
                let to = start.add(at.saturating_mul(stride));
                samples.as_ptr().copy_to_nonoverlapping(to, samples.len());
            }
        }
    }
    // SAFETY: locked above.
    unsafe { CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::empty()) };
    if is_whole {
        Ok(image)
    } else {
        Err("other samples than the planes have".to_owned())
    }
}

/// One of samples of a `kind`, by Core Video's number, with anything in it.
pub(super) fn of_kind(kind: u32, size: Size) -> Result<DecodedImage, String> {
    // SAFETY: a constant of the framework's.
    let io_surface = unsafe { kCVPixelBufferIOSurfacePropertiesKey };
    let attributes = CFDictionary::<CFString, CFType>::from_slices(
        &[io_surface],
        &[CFDictionary::<CFString, CFType>::empty().as_ref()],
    );
    let mut image = std::ptr::null_mut();
    // SAFETY: the dictionary has strings for keys, and the value that this one wants;
    // what is written goes where there is a place for it.
    let made = unsafe {
        CVPixelBufferCreate(
            None,
            size.width as usize,
            size.height as usize,
            kind,
            Some(attributes.as_opaque()),
            NonNull::from(&mut image),
        )
    };
    let image = NonNull::new(image).filter(|_| made == 0);
    let image = image.ok_or_else(|| format!("CVPixelBufferCreate: {made}"))?;
    // SAFETY: the call made one, whose reference is ours (`Create`).
    Ok(DecodedImage::new(unsafe { CFRetained::from_raw(image) }))
}

/// Holds a queue of wgpu's: nothing submitted to it from now on is done till
/// this is dropped, or the system has had enough of it, which takes seconds.
pub struct HeldQueue {
    event: Retained<ProtocolObject<dyn MTLSharedEvent>>,
    /// They wait for it.
    commands: Retained<ProtocolObject<dyn MTLCommandBuffer>>,
}

// SAFETY: an event is for any thread, and so is a command buffer once it is committed,
// which it is when this is made: nobody encodes to it any more, but only asks how far the
// GPU is and waits for it, one thread at a time (it isn't `Sync`). wgpu has its own go to
// other threads as well.
unsafe impl Send for HeldQueue {}

impl HeldQueue {
    pub fn new(queue: &wgpu::Queue) -> Result<Self, String> {
        // SAFETY: nothing is destroyed through it.
        let queue = unsafe { queue.as_hal::<Metal>() }.ok_or("not a queue of Metal's")?;
        let event = queue.as_raw().device().newSharedEvent();
        let event = event.ok_or("no event")?;
        let commands = queue.as_raw().commandBuffer().ok_or("no command buffer")?;
        commands.encodeWaitForEvent_value(ProtocolObject::from_ref(&*event), 1);
        commands.commit();
        Ok(Self { event, commands })
    }

    /// Whether it still is.
    pub fn is_held(&self) -> bool {
        self.commands.status() < MTLCommandBufferStatus::Completed
    }
}

impl Drop for HeldQueue {
    fn drop(&mut self) {
        self.event.setSignaledValue(1);
        self.commands.waitUntilCompleted();
    }
}
