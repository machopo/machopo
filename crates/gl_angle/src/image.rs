//! Textures whose pixels are in memory that somebody else made, by way of an EGLImage.

use std::ptr::null_mut;

use crate::current::Current;
use crate::error::Error;
use crate::ffi;

impl Current<'_> {
    /// A new texture of the pixels of `buffer`, whatever is in them, or of those that
    /// `attributes` say. It holds on to their memory. The texture that is bound stays so.
    ///
    /// # Safety
    ///
    /// `buffer` and `attributes` are what `eglCreateImage` takes for a `target` of no
    /// context's, `attributes` ends with `EGL_NONE`, and what the two have the address or
    /// the number of is there until this returns.
    pub(crate) unsafe fn create_texture_of_image(
        &mut self,
        target: u32,
        buffer: ffi::EGLClientBuffer,
        attributes: &[ffi::EGLAttrib],
    ) -> Result<u32, Error> {
        let texture = self.create_texture();
        // SAFETY: the caller says so.
        let made = unsafe { self.set_texture_to_image(texture, target, buffer, attributes) };
        if made.is_err() {
            self.delete_texture(texture);
        }
        made.map(|()| texture)
    }

    /// The same for `texture`, which is no longer what it was. It is an error of the
    /// context's if there is no such texture.
    ///
    /// # Safety
    ///
    /// As for [`create_texture_of_image`](Self::create_texture_of_image).
    pub(crate) unsafe fn set_texture_to_image(
        &mut self,
        texture: u32,
        target: u32,
        buffer: ffi::EGLClientBuffer,
        attributes: &[ffi::EGLAttrib],
    ) -> Result<(), Error> {
        self.request_extension(c"GL_OES_EGL_image");
        // SAFETY: it takes nothing. The context is current, and so its display is the
        // thread's.
        let display = unsafe { ffi::eglGetCurrentDisplay() };
        // SAFETY: the display is open; the rest is as the caller says. ANGLE reads the
        // list only during the call, and from then on has what it needs of the buffer.
        let image = unsafe {
            ffi::eglCreateImage(display, null_mut(), target, buffer, attributes.as_ptr())
        };
        if image.is_null() {
            return Err(Error::last());
        }
        let bound = self.bound_texture();
        self.bind_texture(ffi::GL_TEXTURE_2D, texture);
        // SAFETY: the context is current, and the image was made just now. The texture
        // keeps what is in it when the image's own name goes.
        unsafe {
            ffi::glEGLImageTargetTexture2DOES(ffi::GL_TEXTURE_2D, image);
            ffi::eglDestroyImage(display, image);
        }
        self.bind_texture(ffi::GL_TEXTURE_2D, bound);
        Ok(())
    }

    /// What is bound to `GL_TEXTURE_2D`.
    fn bound_texture(&mut self) -> u32 {
        let mut bound = 0;
        // SAFETY: the context is current. ANGLE writes one number, to `bound`.
        unsafe {
            ffi::glGetIntegervRobustANGLE(
                ffi::GL_TEXTURE_BINDING_2D,
                1,
                null_mut(),
                &raw mut bound,
            );
        }
        bound.cast_unsigned()
    }
}
