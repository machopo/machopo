//! What stands in for the system's decoder in tests, those of the crates above
//! too: a picture with the samples it is given, in memory of the kind that the
//! system's decoder leaves its own in. The product never asks for one.

use std::ptr::NonNull;

use gfx::Size;
use objc2_core_foundation::{CFDictionary, CFRetained, CFString, CFType};
use objc2_core_video::{
    CVPixelBufferCreate, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane,
    CVPixelBufferGetHeightOfPlane, CVPixelBufferGetPlaneCount, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};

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
