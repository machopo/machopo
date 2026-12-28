//! One page's drawing: OpenGL's state and what was made with it
//! (`gl::GLContextEGL`).

use std::ptr::null_mut;

use crate::display::Display;
use crate::error::Error;
use crate::ffi;

/// Which WebGL a context is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebGl {
    /// WebGL 1: OpenGL ES 2.0.
    One,
    /// WebGL 2: OpenGL ES 3.0.
    Two,
}

/// The textures, buffers, programs and settings of one `<canvas>`. Dropped, all of
/// them go.
pub struct Context {
    display: ffi::EGLDisplay,
    context: ffi::EGLContext,
    pub(crate) webgl: WebGl,
}

impl Context {
    pub(crate) fn new(display: &Display, webgl: WebGl) -> Result<Self, Error> {
        let display = display.display;
        let attributes = attributes(webgl);
        // SAFETY: the display is open, and stays so; no configuration, as it
        // draws to no surface of EGL's; it shares with no other context; the
        // list ends with `EGL_NONE`, and ANGLE reads it only during the call.
        let context =
            unsafe { ffi::eglCreateContext(display, null_mut(), null_mut(), attributes.as_ptr()) };
        if context.is_null() {
            return Err(Error::last());
        }
        Ok(Self {
            display,
            context,
            webgl,
        })
    }

    pub(crate) fn make_current(&mut self) -> Result<(), Error> {
        // SAFETY: the display is open, and the context is there until `drop`.
        let made =
            unsafe { ffi::eglMakeCurrent(self.display, null_mut(), null_mut(), self.context) };
        if made == ffi::EGL_FALSE {
            return Err(Error::last());
        }
        Ok(())
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: as in `make_current`, and nothing uses the context after this:
        // a `Current` of it would have it borrowed.
        unsafe {
            // Else it would only be marked, and go when another is made
            // current, which may be never.
            if ffi::eglGetCurrentContext() == self.context {
                ffi::eglMakeCurrent(self.display, null_mut(), null_mut(), null_mut());
            }
            ffi::eglDestroyContext(self.display, self.context);
        }
    }
}

#[expect(
    clippy::cast_possible_wrap,
    reason = "EGL's own constants, all below 0x10000"
)]
fn attributes(webgl: WebGl) -> [ffi::EGLint; 17] {
    let version = match webgl {
        WebGl::One => 2,
        WebGl::Two => 3,
    };
    [
        ffi::EGL_CONTEXT_CLIENT_VERSION,
        version,
        // What WebGL has beyond OpenGL ES' rules, and that version and no later.
        ffi::EGL_CONTEXT_WEBGL_COMPATIBILITY_ANGLE,
        ffi::EGL_TRUE,
        // An array is always in a buffer, never at an address: `soundness.md`
        // counts on it.
        ffi::EGL_CONTEXT_CLIENT_ARRAYS_ENABLED_ANGLE,
        ffi::EGL_FALSE,
        // Memory that nothing was drawn or copied to holds zeros, not what
        // another page left.
        ffi::EGL_ROBUST_RESOURCE_INITIALIZATION_ANGLE,
        ffi::EGL_TRUE,
        // A number is a texture's only once `create_texture` gave it, and so for
        // the others.
        ffi::EGL_CONTEXT_BIND_GENERATES_RESOURCE_CHROMIUM,
        ffi::EGL_FALSE,
        // A page asks for each extension.
        ffi::EGL_EXTENSIONS_ENABLED_ANGLE,
        ffi::EGL_FALSE,
        // What a draw or a shader reads beyond a buffer's end is zeros, or what
        // is elsewhere in that buffer: the driver sees to it where it can (Vulkan's
        // `robustBufferAccess`, Direct3D), else ANGLE refuses the draw.
        ffi::EGL_CONTEXT_OPENGL_ROBUST_ACCESS_EXT,
        ffi::EGL_TRUE,
        // A GPU that was reset is told of.
        ffi::EGL_CONTEXT_OPENGL_RESET_NOTIFICATION_STRATEGY_EXT,
        ffi::EGL_LOSE_CONTEXT_ON_RESET_EXT,
        ffi::EGL_NONE,
    ]
    .map(|number| number as ffi::EGLint)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Gpu;

    /// What the driver sees to is asked for: that isn't seen from outside.
    fn is_robust() {
        for (name, wanted) in [
            (ffi::GL_CONTEXT_ROBUST_ACCESS_EXT, ffi::GL_TRUE),
            (
                ffi::GL_RESET_NOTIFICATION_STRATEGY_EXT,
                ffi::GL_LOSE_CONTEXT_ON_RESET_EXT,
            ),
        ] {
            let mut value = 0;
            // SAFETY: a context is current, and each of the two is one number.
            unsafe { ffi::glGetIntegerv(name, &raw mut value) };
            assert_eq!(u32::try_from(value), Ok(wanted), "{name:#x}");
        }
    }

    /// The one test here that opens ANGLE, which a process does once.
    #[test]
    fn a_context_that_goes_is_gone_and_no_longer_the_threads() {
        // SAFETY: it takes nothing.
        let current = || unsafe { ffi::eglGetCurrentContext() };
        let mut display = Display::open(Gpu::Any).unwrap();
        let [mut one, mut other] =
            [WebGl::One, WebGl::Two].map(|webgl| display.create_context(webgl).unwrap());
        let gone = one.context;
        // ANGLE knows the displays it gave, and this is none.
        let none = Display {
            display: null_mut(),
        };
        let error = none.create_context(WebGl::One).err();
        assert_eq!(error, Some(Error::Egl(0x3008)), "EGL_BAD_DISPLAY");
        display.make_current(&mut one).unwrap();
        assert_eq!(current(), gone);
        is_robust();
        display.make_current(&mut other).unwrap();
        is_robust();
        drop(one);
        assert_eq!(current(), other.context, "another's going changes nothing");
        let egl = other.display;
        // SAFETY: ANGLE looks the context up among the ones it has.
        let made = unsafe { ffi::eglMakeCurrent(egl, null_mut(), null_mut(), gone) };
        assert_eq!(made, ffi::EGL_FALSE, "it is no more");
        let mut gone = Context {
            display: egl,
            context: gone,
            webgl: WebGl::One,
        };
        let error = display.make_current(&mut gone).err();
        assert_eq!(error, Some(Error::Egl(0x3006)), "EGL_BAD_CONTEXT");
        drop(other);
        assert!(current().is_null());
    }
}
