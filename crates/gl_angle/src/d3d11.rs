//! ANGLE on a device of Direct3D 11's that another opened, drawing to textures that another
//! made on it, and saying when that is done (`gl::GLDisplayEGL` with an
//! `EGL_PLATFORM_DEVICE_EXT`, `gl::ScopedEGLImage` of an `EGL_D3D11_TEXTURE_ANGLE`,
//! `gfx::D3DSharedFence`).

use std::ptr::{null, with_exposed_provenance_mut};

use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_FENCE_FLAG_NONE,
    D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX, D3D11_TEXTURE2D_DESC, ID3D11Device, ID3D11Device5,
    ID3D11DeviceContext4, ID3D11Fence, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM,
};
use windows::core::Interface as _;

use crate::current::Current;
use crate::error::Error;
use crate::ffi;

/// What EGL gives for a display that draws by `device`, yet to be opened.
pub(crate) fn display_on(device: &ID3D11Device) -> Result<ffi::EGLDisplay, Error> {
    // SAFETY: it is a device of Direct3D 11's, as its type says, and ANGLE has a reference
    // of its own from then on. No list is given.
    let angles = unsafe { ffi::eglCreateDeviceANGLE(DEVICE, device.as_raw(), null()) };
    if angles.is_null() {
        return Err(Error::last());
    }
    // SAFETY: ANGLE made it just now. The display has it from here on, and never goes. The
    // list ends with `EGL_NONE`, and ANGLE reads it only during the call.
    Ok(unsafe { ffi::eglGetPlatformDisplay(ffi::EGL_PLATFORM_DEVICE_EXT, angles, [END].as_ptr()) })
}

impl Current<'_> {
    /// The device that ANGLE draws by: what [`create_texture_in`](Self::create_texture_in)
    /// and [`flush_and_signal`](Self::flush_and_signal) take is made on it, which any
    /// thread may do. Its immediate context is ANGLE's, as [`Gpu::Device`](crate::Gpu::Device)
    /// says.
    pub fn device(&mut self) -> Result<ID3D11Device, Error> {
        let mut angles = 0;
        let mut device = 0;
        // SAFETY: the context is current, and so its display is the thread's, and open.
        // ANGLE writes one number each time, to where it is told to.
        let is_known = unsafe {
            let display = ffi::eglGetCurrentDisplay();
            ffi::eglQueryDisplayAttribEXT(display, ITS_DEVICE, &raw mut angles) == ffi::EGL_TRUE
                && ffi::eglQueryDeviceAttribEXT(address(angles), DEVICE, &raw mut device)
                    == ffi::EGL_TRUE
        };
        if !is_known {
            return Err(Error::last());
        }
        let device = address(device);
        // SAFETY: that is the address of ANGLE's `ID3D11Device`, which it has a reference
        // to as long as the display is there. What is given has one of its own.
        let device = unsafe { ID3D11Device::from_raw_borrowed(&device) };
        device.cloned().ok_or(Error::ContextLost)
    }

    /// A new texture, which is `texture`, of [`device`](Self::device): one picture of 8
    /// bits each of red, green, blue and alpha, to be drawn to and sampled. It holds on to
    /// it. The texture that is bound stays so.
    ///
    /// It is transparent, whatever was in it: that may be what another program drew.
    pub fn create_texture_in(&mut self, texture: &ID3D11Texture2D) -> Result<u32, Error> {
        let device = self.device_of(texture)?;
        clear(&device, texture).map_err(|_| Error::Texture)?;
        let texture = texture.as_raw();
        // SAFETY: it is a texture of Direct3D 11's, borrowed until this returns, and ANGLE
        // takes a reference. The list is empty.
        unsafe { self.create_texture_of_image(ffi::EGL_D3D11_TEXTURE_ANGLE, texture, &[END]) }
    }

    /// `name`, which [`create_texture_in`](Self::create_texture_in) gave for `texture`, has
    /// what was drawn to that since by others than ANGLE, wherever it is read from now on.
    ///
    /// ANGLE copies to some formats, those of sRGB among them, on the CPU, by a copy of what
    /// it copies from. It makes that once, and has it be the texture's pixels from then on.
    pub fn is_drawn_to(&mut self, name: u32, texture: &ID3D11Texture2D) -> Result<(), Error> {
        self.device_of(texture)?;
        let (target, texture) = (ffi::EGL_D3D11_TEXTURE_ANGLE, texture.as_raw());
        // SAFETY: as in `create_texture_in`.
        unsafe { self.set_texture_to_image(name, target, texture, &[END]) }
    }

    /// ANGLE's device, if `texture` is of that, and one that it can draw to.
    fn device_of(&mut self, texture: &ID3D11Texture2D) -> Result<ID3D11Device, Error> {
        let device = self.device()?;
        // SAFETY: it only says which.
        let its = unsafe { texture.GetDevice() };
        let is_right = its.as_ref() == Ok(&device) && is_a_picture(texture);
        is_right.then_some(device).ok_or(Error::Texture)
    }

    /// Has the GPU begin with what was asked for, as [`flush`](Self::flush), and set
    /// `fence`, of [`device`](Self::device), to `value` when it is done: whether it will.
    /// If not, it is done already: this waited for it.
    pub fn flush_and_signal(&mut self, fence: &ID3D11Fence, value: u64) -> bool {
        let is_told = self.signal(fence, value);
        if is_told {
            // Without it the GPU isn't told of any.
            self.flush();
        } else {
            self.finish();
        }
        is_told
    }

    /// What is asked for from now on the GPU does only once `fence`, of
    /// [`device`](Self::device), is set to `value`, by another device on it: whether it
    /// waits.
    pub fn wait_for(&mut self, fence: &ID3D11Fence, value: u64) -> bool {
        self.tell(fence, |context| {
            // SAFETY: the fence is of the context's device, which has a reference to it until
            // the GPU is done with it.
            unsafe { context.Wait(fence, value) }
        })
    }

    fn signal(&mut self, fence: &ID3D11Fence, value: u64) -> bool {
        self.tell(fence, |context| {
            // SAFETY: as in `wait_for`.
            unsafe { context.Signal(fence, value) }
        })
    }

    /// Has the device's immediate context be told something of `fence`: whether it was, which
    /// it isn't if that is another device's. ANGLE has told it of all that it was asked for,
    /// as it was: what that is told now comes after.
    fn tell(
        &mut self,
        fence: &ID3D11Fence,
        what: impl FnOnce(&ID3D11DeviceContext4) -> windows::core::Result<()>,
    ) -> bool {
        let Ok(device) = self.device() else {
            return false;
        };
        // SAFETY: the device's immediate context is this thread's to use, and if it is
        // another's too, Direct3D has one wait for the other.
        let context = unsafe {
            if fence.GetDevice().as_ref() != Ok(&device) {
                return false;
            }
            device.GetImmediateContext()
        };
        context.and_then(|context| what(&context.cast()?)).is_ok()
    }
}

/// A fence of its own, after what the current context asked for: 1 once that is done.
pub(crate) struct Mark(ID3D11Fence);

impl Mark {
    pub(crate) fn new(gl: &mut Current<'_>) -> Option<Self> {
        let device = gl.device().ok()?.cast::<ID3D11Device5>().ok()?;
        let mut fence = None;
        // SAFETY: `fence` is a place for the one that is made.
        unsafe { device.CreateFence(0, D3D11_FENCE_FLAG_NONE, &raw mut fence) }.ok()?;
        let fence = fence?;
        gl.signal(&fence, 1).then_some(Self(fence))
    }

    pub(crate) fn is_done(&self) -> bool {
        // As high as it gets if the device was removed.
        // SAFETY: it only says what it is at.
        unsafe { self.0.GetCompletedValue() >= 1 }
    }
}

/// Has all of `texture` be transparent, before what ANGLE draws to it from here on.
fn clear(device: &ID3D11Device, texture: &ID3D11Texture2D) -> windows::core::Result<()> {
    let mut whole = None;
    // SAFETY: the texture is of this device. `whole` is a place for the one that is made.
    // The device's immediate context is this thread's to use, as in `Current::tell`; that
    // changes nothing of what ANGLE has set there.
    unsafe {
        device.CreateRenderTargetView(texture, None, Some(&raw mut whole))?;
        let whole = whole.ok_or_else(windows::core::Error::empty)?;
        device
            .GetImmediateContext()?
            .ClearRenderTargetView(&whole, &[0.0; 4]);
    }
    Ok(())
}

/// Whether ANGLE can draw to it and sample it, as nothing but a picture.
fn is_a_picture(texture: &ID3D11Texture2D) -> bool {
    let mut made_as = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: it writes what the texture was made as, to `made_as`.
    unsafe { texture.GetDesc(&raw mut made_as) };
    let binds = |to: u32| made_as.BindFlags & to == to;
    let format = made_as.Format;
    (format == DXGI_FORMAT_B8G8R8A8_UNORM || format == DXGI_FORMAT_R8G8B8A8_UNORM)
        && binds(D3D11_BIND_RENDER_TARGET.0.cast_unsigned())
        && binds(D3D11_BIND_SHADER_RESOURCE.0.cast_unsigned())
        && (made_as.MipLevels, made_as.ArraySize) == (1, 1)
        && made_as.SampleDesc.Count == 1
        // One to be locked before each use, which nobody would.
        && made_as.MiscFlags & D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0.cast_unsigned() == 0
}

/// What is at the address that EGL has as a number.
fn address(number: ffi::EGLAttrib) -> *mut std::ffi::c_void {
    with_exposed_provenance_mut(number.cast_unsigned())
}

const DEVICE: ffi::EGLint = name(ffi::EGL_D3D11_DEVICE_ANGLE);
const ITS_DEVICE: ffi::EGLint = name(ffi::EGL_DEVICE_EXT);
const END: ffi::EGLAttrib = name(ffi::EGL_NONE) as ffi::EGLAttrib;

#[expect(
    clippy::cast_possible_wrap,
    reason = "EGL's own constants, all below 0x10000"
)]
const fn name(number: u32) -> ffi::EGLint {
    number as ffi::EGLint
}
