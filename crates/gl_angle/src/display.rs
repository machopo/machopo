//! ANGLE, opened (`gl::GLDisplayEGL`).

use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(windows)]
use windows::Win32::Graphics::Direct3D11::ID3D11Device;

use crate::context::{Context, WebGl};
use crate::current::Current;
use crate::error::Error;
use crate::ffi;

#[expect(
    clippy::cast_possible_wrap,
    reason = "EGL's own constant, 0x3054, which it takes as an EGLint"
)]
const VERSION: ffi::EGLint = ffi::EGL_VERSION as ffi::EGLint;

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

/// Which of the computer's GPUs ANGLE is to draw with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gpu {
    /// Whichever ANGLE picks.
    Any,
    /// The one whose `VkPhysicalDeviceIDProperties::deviceUUID` this is: what draws the
    /// same memory is to be on the same one. Where there is none such, it is as `Any`.
    #[cfg(target_os = "linux")]
    Uuid([u8; 16]),
    /// The one whose `MTLDevice.registryID` this is, for the same: ANGLE's `MTLDevice` is
    /// then the one that whoever else has of it. Where there is none such, it is as `Any`.
    #[cfg(target_os = "macos")]
    RegistryId(u64),
    /// The one that this device is on, and by it: with a device that is open ANGLE needs no
    /// file. Its immediate context is of one thread at a time: from then on it is ANGLE's
    /// alone, or Direct3D guards it (`ID3D11Multithread::SetMultithreadProtected`), and
    /// whoever else uses it leaves what is set there as it is.
    #[cfg(windows)]
    Device(ID3D11Device),
}

impl Display {
    /// Opens ANGLE and the driver, which reads files: before the sandbox is
    /// entered, but on macOS, or with a device that is open.
    pub fn open(gpu: Gpu) -> Result<Self, Error> {
        if OPEN.swap(true, Ordering::Relaxed) {
            return Err(Error::AlreadyOpen);
        }
        let opened = Self::open_once(gpu);
        if opened.is_err() {
            OPEN.store(false, Ordering::Relaxed);
        }
        opened
    }

    fn open_once(gpu: Gpu) -> Result<Self, Error> {
        #[cfg(windows)]
        if let Gpu::Device(device) = &gpu {
            return Self::initialized(crate::d3d11::display_on(device)?);
        }
        let attributes = platform(&gpu);
        // SAFETY: the list ends with `EGL_NONE`, and ANGLE reads it only during
        // the call, as it does what the list has the address of, which is in `gpu`.
        // No native display is given.
        let display = unsafe {
            ffi::eglGetPlatformDisplay(
                ffi::EGL_PLATFORM_ANGLE_ANGLE,
                null_mut(),
                attributes.as_ptr(),
            )
        };
        Self::initialized(display)
    }

    /// `display` is what EGL gave just now: one that isn't open yet, or null.
    fn initialized(display: ffi::EGLDisplay) -> Result<Self, Error> {
        if display.is_null() {
            return Err(Error::last());
        }
        // SAFETY: the display is ANGLE's, and it needn't say its version.
        if unsafe { ffi::eglInitialize(display, null_mut(), null_mut()) } == ffi::EGL_FALSE {
            return Err(Error::last());
        }
        Ok(Self { display })
    }

    /// Whether the GPU was reset, or its device is gone, as far as ANGLE has seen: then no
    /// context draws any more, nor does another that is created. While it isn't, one that is
    /// lost was [given up](Current::get_graphics_reset_status) alone. Metal has no such thing.
    pub fn is_lost(&self) -> bool {
        // SAFETY: the display is open. The text that it gives is ANGLE's own, and nobody reads
        // it.
        let version = unsafe { ffi::eglQueryString(self.display, VERSION) };
        version.is_null() && Error::last() == Error::ContextLost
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

/// Which of ANGLE's backends, and how it finds the driver. An address among it is in
/// `gpu`.
#[cfg(target_os = "linux")]
fn platform(gpu: &Gpu) -> Vec<ffi::EGLAttrib> {
    let mut attributes = [
        ffi::EGL_PLATFORM_ANGLE_TYPE_ANGLE,
        ffi::EGL_PLATFORM_ANGLE_TYPE_VULKAN_ANGLE,
        // With no window, and none of the window system's.
        ffi::EGL_PLATFORM_ANGLE_NATIVE_PLATFORM_TYPE_ANGLE,
        ffi::EGL_PLATFORM_SURFACELESS_MESA,
    ]
    .map(attribute)
    .to_vec();
    if let Gpu::Uuid(uuid) = gpu {
        attributes.extend([
            attribute(ffi::EGL_PLATFORM_ANGLE_VULKAN_DEVICE_UUID_ANGLE),
            uuid.as_ptr().expose_provenance().cast_signed(),
        ]);
    }
    attributes.push(attribute(ffi::EGL_NONE));
    attributes
}

#[cfg(target_os = "macos")]
fn platform(gpu: &Gpu) -> Vec<ffi::EGLAttrib> {
    let mut attributes = [
        ffi::EGL_PLATFORM_ANGLE_TYPE_ANGLE,
        ffi::EGL_PLATFORM_ANGLE_TYPE_METAL_ANGLE,
    ]
    .map(attribute)
    .to_vec();
    if let Gpu::RegistryId(id) = gpu {
        let [low, high] = crate::metal::halves(*id);
        attributes.extend([
            attribute(ffi::EGL_PLATFORM_ANGLE_DEVICE_ID_HIGH_ANGLE),
            high,
            attribute(ffi::EGL_PLATFORM_ANGLE_DEVICE_ID_LOW_ANGLE),
            low,
        ]);
    }
    attributes.push(attribute(ffi::EGL_NONE));
    attributes
}

#[cfg(windows)]
fn platform(_: &Gpu) -> [ffi::EGLAttrib; 3] {
    [
        ffi::EGL_PLATFORM_ANGLE_TYPE_ANGLE,
        ffi::EGL_PLATFORM_ANGLE_TYPE_D3D11_ANGLE,
        ffi::EGL_NONE,
    ]
    .map(attribute)
}
