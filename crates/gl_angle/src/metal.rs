//! Drawing to a texture of Metal's that another made, and saying when that is done
//! (`gl::ScopedEGLImage` of an `EGL_METAL_TEXTURE_ANGLE`,
//! `gl::GLDisplayEGL::CreateMetalSharedEvent`).

use std::ffi::c_void;
use std::ptr::from_ref;

use objc2::runtime::ProtocolObject;
use objc2_metal::{MTLPixelFormat, MTLSharedEvent, MTLTexture, MTLTextureType, MTLTextureUsage};

use crate::current::Current;
use crate::error::Error;
use crate::ffi;

/// What ANGLE does with a texture that is a picture.
const DRAWN_AND_SAMPLED: MTLTextureUsage =
    MTLTextureUsage::ShaderRead.union(MTLTextureUsage::RenderTarget);

impl Current<'_> {
    /// A new texture, which is `texture`, of the GPU that ANGLE draws on: one picture of
    /// 8 bits each of red, green, blue and alpha, to be drawn to and sampled. It holds on
    /// to it. The texture that is bound stays so.
    ///
    /// What is in it is the page's to see: whoever made it has cleared it.
    pub fn create_texture_in(
        &mut self,
        texture: &ProtocolObject<dyn MTLTexture>,
    ) -> Result<u32, Error> {
        if !is_a_picture(texture) {
            return Err(Error::Texture);
        }
        let texture = from_ref(texture).cast::<c_void>().cast_mut();
        // SAFETY: it is a texture of Metal's, borrowed until this returns, and ANGLE
        // retains it. The list is empty.
        unsafe { self.create_texture_of_image(ffi::EGL_METAL_TEXTURE_ANGLE, texture, &[END]) }
    }

    /// Has the GPU begin with what was asked for, as [`flush`](Self::flush), and set
    /// `event` to `value` when it is done: whether it will. If not, it is done already:
    /// this waited for it.
    pub fn flush_and_signal(
        &mut self,
        event: &ProtocolObject<dyn MTLSharedEvent>,
        value: u64,
    ) -> bool {
        let attributes = signal(event, value);
        // SAFETY: the context is current, and so its display is the thread's, and open.
        // The list ends with `EGL_NONE`, and ANGLE reads it only during the call; the
        // event in it is there that long, and ANGLE retains it.
        let (display, sync) = unsafe {
            let display = ffi::eglGetCurrentDisplay();
            let kind = ffi::EGL_SYNC_METAL_SHARED_EVENT_ANGLE;
            (
                display,
                ffi::eglCreateSync(display, kind, attributes.as_ptr()),
            )
        };
        if sync.is_null() {
            self.finish();
            return false;
        }
        // Without it the GPU isn't told of the event.
        self.flush();
        // SAFETY: the display is open, and the sync was made just now and not used after
        // this. What it had the GPU do stays asked for.
        unsafe { ffi::eglDestroySync(display, sync) };
        true
    }

    /// What is asked for from now on the GPU does only once `event` is set to `value`, by
    /// another of its queues: whether it waits.
    pub fn wait_for(&mut self, event: &ProtocolObject<dyn MTLSharedEvent>, value: u64) -> bool {
        let [object, of, low_name, low, high_name, high, end] = signal(event, value);
        // Without this it would be set here.
        let is_set = name(ffi::EGL_SYNC_METAL_SHARED_EVENT_SIGNALED_ANGLE);
        let condition = name(ffi::EGL_SYNC_CONDITION);
        let attributes = [
            object, of, low_name, low, high_name, high, condition, is_set, end,
        ];
        // SAFETY: as in `flush_and_signal`. The sync is not used after this: what is to wait
        // for it still does.
        unsafe {
            let display = ffi::eglGetCurrentDisplay();
            let kind = ffi::EGL_SYNC_METAL_SHARED_EVENT_ANGLE;
            let sync = ffi::eglCreateSync(display, kind, attributes.as_ptr());
            if sync.is_null() {
                return false;
            }
            let waits = ffi::eglWaitSync(display, sync, 0);
            ffi::eglDestroySync(display, sync);
            waits == ffi::EGL_TRUE
        }
    }
}

/// Whether ANGLE can draw to it and sample it: Metal doesn't say, but goes wrong.
fn is_a_picture(texture: &ProtocolObject<dyn MTLTexture>) -> bool {
    let format = texture.pixelFormat();
    texture.textureType() == MTLTextureType::Type2D
        && (format == MTLPixelFormat::BGRA8Unorm || format == MTLPixelFormat::RGBA8Unorm)
        && texture.usage().contains(DRAWN_AND_SAMPLED)
        && texture.mipmapLevelCount() == 1
        && !texture.isFramebufferOnly()
}

/// What EGL is told, for the GPU to set `event` to `value`, or to wait till it is.
fn signal(event: &ProtocolObject<dyn MTLSharedEvent>, value: u64) -> [ffi::EGLAttrib; 7] {
    let [low, high] = halves(value);
    [
        name(ffi::EGL_SYNC_METAL_SHARED_EVENT_OBJECT_ANGLE),
        from_ref(event)
            .cast::<c_void>()
            .expose_provenance()
            .cast_signed(),
        name(ffi::EGL_SYNC_METAL_SHARED_EVENT_SIGNAL_VALUE_LO_ANGLE),
        low,
        name(ffi::EGL_SYNC_METAL_SHARED_EVENT_SIGNAL_VALUE_HI_ANGLE),
        high,
        END,
    ]
}

/// The lower and the upper half, each as the number that it is.
#[expect(
    clippy::cast_possible_truncation,
    reason = "a half is of 32 bits, and an EGLAttrib on macOS of 64"
)]
pub(crate) fn halves(number: u64) -> [ffi::EGLAttrib; 2] {
    const LOWER: u64 = 0xffff_ffff;
    [number & LOWER, number >> 32].map(|half| half.cast_signed() as ffi::EGLAttrib)
}

const END: ffi::EGLAttrib = name(ffi::EGL_NONE);

#[expect(
    clippy::cast_possible_wrap,
    reason = "EGL's own constants, all below 0x10000"
)]
const fn name(number: u32) -> ffi::EGLAttrib {
    number as ffi::EGLAttrib
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_is_told_in_two_halves() {
        assert_eq!(halves(1), [1, 0]);
        assert_eq!(halves(0x1234_5678_9abc_def0), [0x9abc_def0, 0x1234_5678]);
        assert_eq!(halves(u64::MAX), [0xffff_ffff, 0xffff_ffff]);
    }
}
