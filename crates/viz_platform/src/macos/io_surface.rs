//! A picture that the system decoded, as textures on the device that Viz draws
//! with: they are the same memory, an `IOSurface`, which any device of the
//! machine reads (Chromium's `gpu::IOSurfaceImageBacking`).

use std::sync::atomic::{AtomicU64, Ordering};

use gfx::Size;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::CFRetained;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetIOSurface, CVPixelBufferGetPixelFormatType,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};
use objc2_io_surface::IOSurfaceRef;
use objc2_metal::{
    MTLDevice as _, MTLPixelFormat, MTLResource as _, MTLTexture, MTLTextureDescriptor,
    MTLTextureType, MTLTextureUsage,
};
use wgpu::hal::DropCallback;
use wgpu::hal::api::Metal;

/// How many bytes Metal says there are that it has said already: to it, each texture of an
/// `IOSurface` is as large as all of that, and a picture is two of the same one.
static SAID_AGAIN: AtomicU64 = AtomicU64::new(0);

pub(super) fn said_again() -> u64 {
    SAID_AGAIN.load(Ordering::Relaxed)
}

/// A texture that is one of those, as long as it is there.
struct SaidAgain(u64);

impl SaidAgain {
    #[expect(
        clippy::disallowed_methods,
        reason = "the sum of what there is, which has an address each"
    )]
    fn new(texture: &ProtocolObject<dyn MTLTexture>) -> Self {
        let bytes = u64::try_from(texture.allocatedSize()).unwrap_or(0);
        SAID_AGAIN.fetch_add(bytes, Ordering::Relaxed);
        Self(bytes)
    }
}

impl Drop for SaidAgain {
    fn drop(&mut self) {
        SAID_AGAIN.fetch_sub(self.0, Ordering::Relaxed);
    }
}

/// A picture whose samples are all there, in memory that the system writes again
/// only once this is dropped.
#[derive(Debug)]
pub struct DecodedImage(pub(super) CFRetained<CVPixelBuffer>);

// SAFETY: Core Foundation counts references on any thread. What is behind this one
// is only read, by the GPU, and asked how large and of what kind it is, which stays
// as it was made.
unsafe impl Send for DecodedImage {}
// SAFETY: as above.
unsafe impl Sync for DecodedImage {}

impl DecodedImage {
    pub(super) fn new(image: CFRetained<CVPixelBuffer>) -> Self {
        Self(image)
    }

    /// The planes as textures of `device`'s, for it to sample: Y as `R8Unorm`, and U
    /// and V, half as wide and as high, as `Rg8Unorm`. Nothing is copied. They are
    /// there as long as anything submitted samples them; what is in them, only as
    /// long as this is.
    pub fn textures(&self, device: &wgpu::Device) -> Result<[wgpu::Texture; 2], String> {
        autoreleasepool(|_| {
            let Self(image) = self;
            #[expect(non_upper_case_globals, reason = "the system's names")]
            let has_both = matches!(
                CVPixelBufferGetPixelFormatType(image),
                kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
                    | kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
            );
            if !has_both {
                return Err("a picture of other samples than were asked for".to_owned());
            }
            let y = self.texture(device, 0, MTLPixelFormat::R8Unorm, 1)?;
            let uv = self.texture(device, 1, MTLPixelFormat::RG8Unorm, 2)?;
            Ok([y, uv])
        })
    }

    /// Its `plane`, whose samples are of so many `bytes`, which `format` is.
    fn texture(
        &self,
        device: &wgpu::Device,
        plane: usize,
        format: MTLPixelFormat,
        bytes: usize,
    ) -> Result<wgpu::Texture, String> {
        let surface = CVPixelBufferGetIOSurface(Some(&self.0)).ok_or("a picture of no surface")?;
        // Asked for one that there isn't, the system ends the process.
        if plane >= surface.plane_count() || surface.bytes_per_element_of_plane(plane) != bytes {
            return Err(format!("no plane {plane} of {bytes} bytes a sample"));
        }
        let size = (
            surface.width_of_plane(plane),
            surface.height_of_plane(plane),
        );
        // SAFETY: the surface has the plane, whose samples are as large as the format's.
        let texture = unsafe {
            SurfaceTexture::new(
                device,
                &surface,
                plane,
                size,
                format,
                MTLTextureUsage::ShaderRead,
            )
        }?;
        let format = if bytes == 1 {
            wgpu::TextureFormat::R8Unorm
        } else {
            wgpu::TextureFormat::Rg8Unorm
        };
        // The first has all of the surface to it.
        let said_again = (plane > 0).then(|| SaidAgain::new(&texture.raw));
        let gone = said_again.map(|said| -> DropCallback { Box::new(move || drop(said)) });
        // SAFETY: it was made for `device`, which `format` is one of the names of, and has
        // its samples: the system says that a picture is there once it wrote it.
        Ok(unsafe { texture.to_sample(device, format, "a decoder's picture", gone) })
    }
}

/// A plane of an `IOSurface` as a texture of Metal's: the same memory, which it holds on
/// to.
pub(super) struct SurfaceTexture {
    pub(super) raw: Retained<ProtocolObject<dyn MTLTexture>>,
    size: Size,
}

impl SurfaceTexture {
    /// `plane` of `surface`, which is of `size`, for `device` to use as `usage` says.
    ///
    /// # Safety
    ///
    /// `surface` has such a plane, and a sample of it is as large as one of `format`: if
    /// not, the system ends the process.
    pub(super) unsafe fn new(
        device: &wgpu::Device,
        surface: &IOSurfaceRef,
        plane: usize,
        (width, height): (usize, usize),
        format: MTLPixelFormat,
        usage: MTLTextureUsage,
    ) -> Result<Self, String> {
        let side = |side: usize| {
            let side = u32::try_from(side).ok();
            side.filter(|side| (1..=device.limits().max_texture_dimension_2d).contains(side))
        };
        let size = side(width).zip(side(height)).ok_or("too large a picture")?;
        // SAFETY: nothing is destroyed through it.
        let hal = unsafe { device.as_hal::<Metal>() }.ok_or("not a device of Metal's")?;
        // SAFETY: `width` and `height` are sides of a texture that there may be.
        let descriptor = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                format, width, height, false,
            )
        };
        descriptor.setUsage(usage);
        // Where it is stays as the system says, which is right for each kind of GPU.
        let raw = hal
            .raw_device()
            .newTextureWithDescriptor_iosurface_plane(&descriptor, surface, plane)
            .ok_or("no texture of a picture")?;
        let size = Size::new(size.0, size.1);
        Ok(Self { raw, size })
    }

    /// As one of `device`'s, for wgpu to sample. `gone` is called once it, and all that
    /// was submitted with it, is done with.
    ///
    /// # Safety
    ///
    /// It was made for `device`, `format` is wgpu's name of its own, and there is
    /// something in it.
    pub(super) unsafe fn to_sample(
        &self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        label: &str,
        gone: Option<DropCallback>,
    ) -> wgpu::Texture {
        let (usage, used) = (
            wgpu::TextureUsages::TEXTURE_BINDING,
            wgpu::TextureUses::RESOURCE,
        );
        // SAFETY: the caller's.
        unsafe { self.to_use(device, format, label, (usage, used), gone) }
    }

    /// As one of `device`'s, for wgpu to use as `usage` says, `initially` as it says; `gone`
    /// as of [`to_sample`](Self::to_sample).
    ///
    /// # Safety
    ///
    /// As of [`to_sample`](Self::to_sample), and it was made for that.
    pub(super) unsafe fn to_use(
        &self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        label: &str,
        (usage, initially): (wgpu::TextureUsages, wgpu::TextureUses),
        gone: Option<DropCallback>,
    ) -> wgpu::Texture {
        let descriptor = wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: self.size.width,
                height: self.size.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        };
        // SAFETY: that is what it was made as (`new`). The reference to it goes with the
        // texture, which wgpu keeps as long as anything submitted uses it.
        let texture = unsafe {
            wgpu::hal::metal::Device::texture_from_raw(
                self.raw.clone(),
                format,
                MTLTextureType::Type2D,
                1,
                1,
                descriptor.size.into(),
                gone,
            )
        };
        // SAFETY: it is of this device, as `descriptor` says, and there is something in
        // it, as the caller says.
        unsafe { device.create_texture_from_hal::<Metal>(texture, &descriptor, initially) }
    }
}

#[cfg(test)]
mod tests {
    use objc2_core_video::{
        kCVPixelFormatType_32BGRA, kCVPixelFormatType_420YpCbCr8Planar,
        kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
        kCVPixelFormatType_422YpCbCr8BiPlanarVideoRange,
    };

    use super::*;
    use crate::macos::test_decoder::of_kind;

    /// One of Metal's whose textures have sides of `max` at most.
    fn device(max: u32) -> wgpu::Device {
        let instance = wgpu::Instance::default();
        let adapter = instance.request_adapter(&wgpu::RequestAdapterOptions::default());
        let adapter = pollster::block_on(adapter).unwrap();
        let descriptor = wgpu::DeviceDescriptor {
            required_limits: wgpu::Limits {
                max_texture_dimension_2d: max,
                ..wgpu::Limits::downlevel_defaults()
            },
            ..wgpu::DeviceDescriptor::default()
        };
        let (device, _) = pollster::block_on(adapter.request_device(&descriptor)).unwrap();
        device
    }

    #[test]
    fn a_picture_is_a_texture_for_each_plane() {
        let device = device(2048);
        for kind in [
            kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
        ] {
            let image = of_kind(kind, Size::new(640, 368)).unwrap();
            let textures = image.textures(&device).unwrap();
            let kinds = textures.map(|texture| {
                assert_eq!(texture.usage(), wgpu::TextureUsages::TEXTURE_BINDING);
                (texture.width(), texture.height(), texture.format())
            });
            let expected = [
                (640, 368, wgpu::TextureFormat::R8Unorm),
                (320, 184, wgpu::TextureFormat::Rg8Unorm),
            ];
            assert_eq!(kinds, expected);
            for (plane, bytes) in [(2, 1), (0, 2), (1, 1)] {
                let error = image.texture(&device, plane, MTLPixelFormat::R8Unorm, bytes);
                assert!(error.is_err(), "{plane}, {bytes}");
            }
        }
    }

    /// Whatever the system decodes to: asked for a texture of what isn't there, it ends
    /// the process.
    #[test]
    fn a_picture_of_another_kind_is_an_error() {
        let device = device(2048);
        for kind in [
            kCVPixelFormatType_32BGRA,
            kCVPixelFormatType_420YpCbCr8Planar,
            kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
            kCVPixelFormatType_422YpCbCr8BiPlanarVideoRange,
        ] {
            let image = of_kind(kind, Size::new(640, 368)).unwrap();
            let error = image.textures(&device).unwrap_err();
            let expected = "a picture of other samples than were asked for";
            assert_eq!(error, expected, "{kind:x}");
        }
    }

    #[test]
    fn a_picture_larger_than_a_texture_may_be_is_an_error() {
        let device = device(2048);
        let kind = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
        for (size, is) in [
            (Size::new(2048, 2048), true),
            (Size::new(2050, 64), false),
            (Size::new(64, 2050), false),
        ] {
            let image = of_kind(kind, size).unwrap();
            assert_eq!(image.textures(&device).is_ok(), is, "{size:?}");
        }
    }
}
