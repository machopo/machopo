//! ANGLE, opened (`gl::GLDisplayEGL`).

use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::context::{Context, WebGl};
use crate::current::Current;
use crate::error::Error;
use crate::ffi;

/// Whether a `Display` was given out.
static OPEN: AtomicBool = AtomicBool::new(false);

/// ANGLE, with this computer's driver: Vulkan's on Linux, Metal on macOS,
/// Direct3D 11 on Windows. A process has one, on the thread that opened it.
///
/// It is never closed, so no context can outlive it. Neither could it be
/// opened again where it is used: the GPU process's sandbox has the driver's
/// files out of reach by then.
pub struct Display {
    pub(crate) display: ffi::EGLDisplay,
}

impl Display {
    /// Opens ANGLE and the driver, which reads files: before the sandbox is
    /// entered, but on macOS.
    pub fn open() -> Result<Self, Error> {
        if OPEN.swap(true, Ordering::Relaxed) {
            return Err(Error::AlreadyOpen);
        }
        let opened = Self::open_once();
        if opened.is_err() {
            OPEN.store(false, Ordering::Relaxed);
        }
        opened
    }

    fn open_once() -> Result<Self, Error> {
        let attributes = platform().map(attribute);
        // SAFETY: the list ends with `EGL_NONE`, and ANGLE reads it only during
        // the call. No native display is given.
        let display = unsafe {
            ffi::eglGetPlatformDisplay(
                ffi::EGL_PLATFORM_ANGLE_ANGLE,
                null_mut(),
                attributes.as_ptr(),
            )
        };
        if display.is_null() {
            return Err(Error::last());
        }
        // SAFETY: the display is ANGLE's, and it needn't say its version.
        if unsafe { ffi::eglInitialize(display, null_mut(), null_mut()) } == ffi::EGL_FALSE {
            return Err(Error::last());
        }
        Ok(Self { display })
    }

    /// A context that takes what WebGL takes and nothing else. It shares nothing
    /// with the others.
    pub fn create_context(&self, webgl: WebGl) -> Result<Context, Error> {
        Context::new(self, webgl)
    }

    /// Has the thread draw with `context` until the [`Current`] is let go of.
    ///
    /// Changing from one context to another costs as much as some dozens of
    /// small draws: give each what there is for it in one go.
    pub fn make_current<'a>(&'a mut self, context: &'a mut Context) -> Result<Current<'a>, Error> {
        context.make_current()?;
        Ok(Current::new(self, context))
    }
}

#[expect(
    clippy::cast_possible_wrap,
    reason = "EGL's own constants, all below 0x10000"
)]
fn attribute(number: u32) -> ffi::EGLAttrib {
    number as ffi::EGLAttrib
}

/// Which of ANGLE's backends, and how it finds the driver.
#[cfg(target_os = "linux")]
fn platform() -> [u32; 5] {
    [
        ffi::EGL_PLATFORM_ANGLE_TYPE_ANGLE,
        ffi::EGL_PLATFORM_ANGLE_TYPE_VULKAN_ANGLE,
        // With no window, and none of the window system's.
        ffi::EGL_PLATFORM_ANGLE_NATIVE_PLATFORM_TYPE_ANGLE,
        ffi::EGL_PLATFORM_SURFACELESS_MESA,
        ffi::EGL_NONE,
    ]
}

#[cfg(target_os = "macos")]
fn platform() -> [u32; 3] {
    [
        ffi::EGL_PLATFORM_ANGLE_TYPE_ANGLE,
        ffi::EGL_PLATFORM_ANGLE_TYPE_METAL_ANGLE,
        ffi::EGL_NONE,
    ]
}

#[cfg(windows)]
fn platform() -> [u32; 3] {
    [
        ffi::EGL_PLATFORM_ANGLE_TYPE_ANGLE,
        ffi::EGL_PLATFORM_ANGLE_TYPE_D3D11_ANGLE,
        ffi::EGL_NONE,
    ]
}
