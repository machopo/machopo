//! A Direct3D 11 device beside the Direct3D 12 one that pictures are drawn with, on the same
//! GPU. Media Foundation decodes on it, into textures that no other device can have; so each
//! picture is copied, by the GPU, to one that both devices have. Firefox does the same where
//! it draws on another device than it decodes on. WebGL is drawn on it as well, as Chromium
//! decodes on ANGLE's.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::fmt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use windows::Win32::Foundation::{HANDLE, HMODULE, LUID, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_FLAG,
    D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_FENCE_FLAG_NONE, D3D11_RESOURCE_MISC_SHARED,
    D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, ID3D11Device, ID3D11Device5, ID3D11DeviceContext4, ID3D11Fence,
    ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Resource};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    DXGI_SHARED_RESOURCE_READ, DXGI_SHARED_RESOURCE_WRITE, IDXGIAdapter, IDXGIFactory4,
    IDXGIResource1,
};
use windows::Win32::Media::MediaFoundation::{
    IMFDXGIBuffer, IMFDXGIDeviceManager, IMFSample, MF_VERSION, MFSTARTUP_NOSOCKET,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{GUID, HRESULT, Interface, PCWSTR, s, w};

use super::h264_decoder::Shape;
use super::library::{Found, dll, find, library, made};

/// How long the GPU is waited for before it is asked whether its device is still there, in
/// milliseconds.
const PATIENCE: u32 = 500;

/// `MFStartup` (`mfapi.h`).
type Start = unsafe extern "system" fn(u32, u32) -> HRESULT;
/// `MFCreateDXGIDeviceManager`.
type CreateManager = unsafe extern "system" fn(*mut u32, *mut *mut c_void) -> HRESULT;
/// `CreateDXGIFactory1` (`dxgi.h`).
type CreateFactory = unsafe extern "system" fn(*const GUID, *mut *mut c_void) -> HRESULT;
/// `D3D11CreateDevice` (`d3d11.h`).
type CreateDevice = unsafe extern "system" fn(
    *mut c_void,
    D3D_DRIVER_TYPE,
    HMODULE,
    D3D11_CREATE_DEVICE_FLAG,
    *const D3D_FEATURE_LEVEL,
    u32,
    u32,
    *mut *mut c_void,
    *mut D3D_FEATURE_LEVEL,
    *mut *mut c_void,
) -> HRESULT;

/// Those that whatever Direct3D 12 draws by has, the better one first: decoding takes either,
/// and WebGL has more of the first.
const LEVELS: [D3D_FEATURE_LEVEL; 2] = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];

/// The number of [`LEVELS`].
const LEVELS_COUNT: u32 = 2;

/// Why the GPU doesn't decode something, for a log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuError {
    what: &'static str,
    /// What the system said.
    code: Option<HRESULT>,
}

impl fmt::Display for GpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.what)?;
        match self.code {
            Some(HRESULT(code)) => write!(f, " ({code:#010x})"),
            None => Ok(()),
        }
    }
}

impl std::error::Error for GpuError {}

impl From<&'static str> for GpuError {
    fn from(what: &'static str) -> Self {
        Self { what, code: None }
    }
}

/// Why, as `what` was asked for.
pub(super) fn failed(what: &'static str) -> impl Fn(windows::core::Error) -> GpuError {
    move |error| GpuError {
        what,
        code: Some(error.code()),
    }
}

/// The device, which any number of decoders use, each on a thread of its own.
pub struct D3d11Device {
    device: ID3D11Device,
    context: ID3D11DeviceContext4,
    /// Taken for more than one call to the context: the decoders use it too, on any thread.
    lock: ID3D11Multithread,
    /// The GPU.
    adapter: LUID,
    create_manager: CreateManager,
}

impl D3d11Device {
    /// Makes one on the GPU that `beside` is on, and has Media Foundation ready for it. No
    /// device can be made once the process has given up what it could do that with, and no
    /// picture would ever come then without what is done here.
    pub fn open(beside: &ID3D12Device) -> Result<Self, GpuError> {
        Self::with(beside, D3D11_CREATE_DEVICE_VIDEO_SUPPORT)
    }

    fn with(beside: &ID3D12Device, flags: D3D11_CREATE_DEVICE_FLAG) -> Result<Self, GpuError> {
        library().ok_or("there is no Media Foundation")?;
        let function = |of: PCWSTR, name| dll(of).and_then(|of| find(of, name));
        let start = function(w!("mfplat.dll"), s!("MFStartup"));
        let manager = function(w!("mfplat.dll"), s!("MFCreateDXGIDeviceManager"));
        let factory = function(w!("dxgi.dll"), s!("CreateDXGIFactory1"));
        let device = function(w!("d3d11.dll"), s!("D3D11CreateDevice"));
        let (start, create_manager) = start.zip(manager).ok_or("no device manager")?;
        let (create_factory, create_device) = factory.zip(device).ok_or("no Direct3D 11")?;
        // SAFETY: the functions of these names have the types that the system's headers say
        // for them (W1).
        let (start, create_manager, create_factory, create_device) = unsafe {
            (
                std::mem::transmute::<Found, Start>(start),
                std::mem::transmute::<Found, CreateManager>(create_manager),
                std::mem::transmute::<Found, CreateFactory>(create_factory),
                std::mem::transmute::<Found, CreateDevice>(create_device),
            )
        };

        // SAFETY: it only says which.
        let adapter = unsafe { beside.GetAdapterLuid() };
        // SAFETY: it makes what it is asked for by its id (W1).
        let factory: Option<IDXGIFactory4> =
            unsafe { made(|to| create_factory(&IDXGIFactory4::IID, to)) };
        let factory = factory.ok_or("no factory of adapters")?;
        // SAFETY: the factory is there; what it gives is what it is asked for.
        let on: IDXGIAdapter =
            unsafe { factory.EnumAdapterByLuid(adapter) }.map_err(failed("no such adapter"))?;
        let flags = flags | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS;
        let mut code = HRESULT(0);
        // SAFETY: the adapter and the list of `LEVELS_COUNT` levels are there for the call, the
        // flags are ones that it has, and what it isn't to say is null. It makes a device (W1).
        let device: Option<ID3D11Device> = unsafe {
            made(|to| {
                code = create_device(
                    on.as_raw(),
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    flags,
                    LEVELS.as_ptr(),
                    LEVELS_COUNT,
                    D3D11_SDK_VERSION,
                    to,
                    null_mut(),
                    null_mut(),
                );
                code
            })
        };
        let device = device.ok_or(GpuError {
            what: "no Direct3D 11 device",
            code: Some(code),
        })?;
        let lock: ID3D11Multithread = device.cast().map_err(failed("a device of one thread"))?;
        // SAFETY: from here on the context may be used on any thread. It only says how it was.
        let _ = unsafe { lock.SetMultithreadProtected(true) };
        // SAFETY: the device is there.
        let context = unsafe { device.GetImmediateContext() }.and_then(|context| context.cast());

        // SAFETY: it takes numbers. It is never told that it is over: that is as the process
        // ends.
        unsafe { start(MF_VERSION, MFSTARTUP_NOSOCKET) }
            .ok()
            .map_err(failed("Media Foundation doesn't start"))?;
        Ok(Self {
            context: context.map_err(failed("a context without fences"))?,
            device,
            lock,
            adapter,
            create_manager,
        })
    }

    /// The device itself, for another to draw by as well. The decoders have the GPU do what they
    /// need by its immediate context, on threads of their own, and leave all that is set there
    /// as it is; Direct3D sees to it that one call to it waits for another.
    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    /// Why it is gone, if it is: nothing more comes of it, or of another made after it.
    fn check(&self) -> Result<(), GpuError> {
        // SAFETY: it only says how the device is, at any time, on any thread.
        unsafe { self.device.GetDeviceRemovedReason() }
            .map_err(failed("the Direct3D 11 device was lost"))
    }

    /// Whether it is gone, as Windows has it when the GPU's driver fails.
    pub fn is_lost(&self) -> bool {
        self.check().is_err()
    }

    /// What a decoder is told of it by.
    pub(super) fn manager(&self) -> Result<IMFDXGIDeviceManager, GpuError> {
        let mut token = 0;
        // SAFETY: it writes a number to `token`, and makes a manager (W1).
        let manager: Option<IMFDXGIDeviceManager> =
            unsafe { made(|to| (self.create_manager)(&raw mut token, to)) };
        let manager = manager.ok_or("no device manager")?;
        // SAFETY: the manager is there, and keeps a reference of its own to the device.
        unsafe { manager.ResetDevice(&self.device, token) }.map_err(failed("ResetDevice"))?;
        Ok(manager)
    }

    /// Waits till the GPU has come to `value` of `fence`: for as long as it takes, if the
    /// device isn't lost.
    fn wait_for(&self, fence: &ID3D11Fence, value: u64) -> Result<(), GpuError> {
        // SAFETY: it only says something, at any time.
        if unsafe { fence.GetCompletedValue() } < value {
            // SAFETY: it makes an event without a name, which is ours to close.
            let event = unsafe { CreateEventW(None, false, false, None) }
                .map(|HANDLE(event)| unsafe { OwnedHandle::from_raw_handle(event) })
                .map_err(failed("no event"))?;
            let event = HANDLE(event.as_raw_handle());
            // SAFETY: the event is there. If it is closed first, as the device is lost, the
            // system has a reference of its own to it (W9).
            unsafe { fence.SetEventOnCompletion(value, event) }
                .map_err(failed("SetEventOnCompletion"))?;
            loop {
                // SAFETY: as above.
                match unsafe { WaitForSingleObject(event, PATIENCE) } {
                    WAIT_OBJECT_0 => break,
                    // Else nobody may ever say that it is there.
                    WAIT_TIMEOUT => self.check()?,
                    _ => return Err("the GPU can't be waited for".into()),
                }
            }
        }
        self.check()
    }
}

/// A texture of ours, of NV12, that both devices have open.
struct Texture {
    size: (u32, u32),
    on_11: ID3D11Texture2D,
    on_12: ID3D12Resource,
}

impl Texture {
    fn new(
        device: &D3d11Device,
        drawn_with: &ID3D12Device,
        size: (u32, u32),
    ) -> windows::core::Result<Self> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0.cast_unsigned(),
            CPUAccessFlags: 0,
            MiscFlags: (D3D11_RESOURCE_MISC_SHARED | D3D11_RESOURCE_MISC_SHARED_NTHANDLE)
                .0
                .cast_unsigned(),
        };
        let access = DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0;
        let (mut on_11, mut on_12) = (None, None::<ID3D12Resource>);
        // SAFETY: `desc` is there for the call, and `on_11` is a place for what is made.
        unsafe { device.device.CreateTexture2D(&desc, None, Some(&mut on_11)) }?;
        let on_11: ID3D11Texture2D = on_11.ok_or_else(windows::core::Error::empty)?;
        let shared: IDXGIResource1 = on_11.cast()?;
        // SAFETY: the texture was made to be shared so. What it makes is a handle without a
        // name, which is ours to close.
        let handle = unsafe {
            let HANDLE(handle) = shared.CreateSharedHandle(None, access, PCWSTR::null())?;
            OwnedHandle::from_raw_handle(handle)
        };
        // SAFETY: the handle is there, and `on_12` is a place for the interface that it is
        // asked for. That has a reference of its own to the memory.
        unsafe { drawn_with.OpenSharedHandle(HANDLE(handle.as_raw_handle()), &mut on_12) }?;
        Ok(Self {
            size,
            on_11,
            on_12: on_12.ok_or_else(windows::core::Error::empty)?,
        })
    }
}

/// Those that pictures were in which nobody has any more, by the last of whose size this is.
#[derive(Default)]
struct FreeTextures(Mutex<Vec<Texture>>);

impl FreeTextures {
    /// One of that `size`.
    fn take(&self, size: (u32, u32)) -> Option<Texture> {
        let mut free = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // Those for pictures of another size aren't of use any more.
        free.retain(|texture| texture.size == size);
        free.pop()
    }

    fn give_back(&self, texture: Texture) {
        let mut free = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        free.push(texture);
    }
}

/// What has the pictures of one decoder copied.
pub(super) struct Copier {
    device: Arc<D3d11Device>,
    drawn_with: ID3D12Device,
    /// Comes to each copy's number once it is done, and what is copied is decoded.
    fence: ID3D11Fence,
    /// The last copy's.
    copies: u64,
    free: Arc<FreeTextures>,
    /// What each copy that the GPU may still be at is made from: the decoder has it again
    /// after that.
    copying: VecDeque<(u64, IMFSample)>,
    most_pixels: u32,
}

impl Copier {
    /// For pictures that are drawn with `drawn_with`, none of more than `most_pixels`.
    pub(super) fn new(
        device: Arc<D3d11Device>,
        drawn_with: &ID3D12Device,
        most_pixels: u32,
    ) -> Result<Self, GpuError> {
        // SAFETY: it only says which.
        let adapter = unsafe { drawn_with.GetAdapterLuid() };
        if adapter != device.adapter {
            return Err("pictures are drawn by another GPU".into());
        }
        let mut fence = None;
        let made = device.device.cast::<ID3D11Device5>().and_then(|device| {
            // SAFETY: `fence` is a place for the interface that it is asked for.
            unsafe { device.CreateFence(0, D3D11_FENCE_FLAG_NONE, &mut fence) }
        });
        made.map_err(failed("no fence"))?;
        Ok(Self {
            drawn_with: drawn_with.clone(),
            fence: fence.ok_or("no fence")?,
            copies: 0,
            free: Arc::default(),
            copying: VecDeque::new(),
            most_pixels,
            device,
        })
    }

    /// Has the GPU copy the picture in `sample`, one of a decoder's on the device, once it
    /// has decoded it. It is of `shape`.
    pub(super) fn copy(
        &mut self,
        sample: IMFSample,
        shape: Shape,
    ) -> Result<UnfinishedPicture, GpuError> {
        // SAFETY: they only say something, or give a reference that is ours.
        let (time, buffer) = unsafe { (sample.GetSampleTime(), sample.GetBufferByIndex(0)) };
        let time = time.map_err(failed("a picture of no packet"))?;
        let buffer = buffer.and_then(|buffer| buffer.cast::<IMFDXGIBuffer>());
        let buffer = buffer.map_err(failed("a picture that isn't in a texture"))?;
        let mut code = HRESULT(0);
        // SAFETY: it gives what it is asked for by its id (W1).
        let texture: Option<ID3D11Texture2D> = unsafe {
            made(|to| {
                let got = buffer.GetResource(&ID3D11Texture2D::IID, to);
                code = got.map_or_else(|error| error.code(), |()| HRESULT(0));
                code
            })
        };
        let texture = texture.ok_or(GpuError {
            what: "a picture that isn't in one of Direct3D 11's textures",
            code: Some(code),
        })?;
        // SAFETY: it only says which.
        let layer =
            unsafe { buffer.GetSubresourceIndex() }.map_err(failed("GetSubresourceIndex"))?;
        let copy = self.copy_layer(&texture, layer, shape)?;
        self.copying.push_back((copy.value, sample));
        let (width, height) = (shape.width, shape.height);
        Ok(UnfinishedPicture {
            picture: D3d11Picture {
                time,
                size: (width, height),
                on_12: copy.texture.on_12.clone(),
                texture: Some(copy.texture),
                free: Arc::downgrade(&self.free),
            },
            value: copy.value,
            fence: self.fence.clone(),
            device: Arc::clone(&self.device),
        })
    }

    /// Has it copy a layer of `from`, a texture of the device's.
    fn copy_layer(
        &mut self,
        from: &ID3D11Texture2D,
        layer: u32,
        shape: Shape,
    ) -> Result<Copy, GpuError> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: it writes what the texture was made as to `desc`.
        unsafe { from.GetDesc(&mut desc) };
        let size = (desc.Width, desc.Height);
        let is_known = desc.Format == DXGI_FORMAT_NV12
            && desc.MipLevels == 1
            && desc.SampleDesc.Count == 1
            && layer < desc.ArraySize;
        let has_it_all = shape.width <= size.0 && shape.height <= size.1;
        let pixels = size.0.checked_mul(size.1);
        if !is_known || !has_it_all || pixels.is_none_or(|pixels| pixels > self.most_pixels) {
            return Err("a texture that no picture is to be in".into());
        }
        let texture = match self.free.take(size) {
            Some(texture) => texture,
            None => Texture::new(&self.device, &self.drawn_with, size)
                .map_err(failed("no texture for both devices"))?,
        };
        // One a picture, for 64 bits.
        let value = self.copies.saturating_add(1);
        let D3d11Device { context, lock, .. } = &*self.device;
        // SAFETY: both are textures of this device's, of one format, and as large; the first
        // has one layer, and the other has that one. The GPU does this after all that the
        // device was told before, among it to decode the picture, and to copy what was there
        // before if nobody waited for that. It is all let go of again below.
        let signaled = unsafe {
            lock.Enter();
            context.CopySubresourceRegion(&texture.on_11, 0, 0, 0, 0, from, layer, None);
            let signaled = context.Signal(&self.fence, value);
            // Or nothing may have it start.
            context.Flush();
            lock.Leave();
            signaled
        };
        signaled.map_err(failed("Signal"))?;
        self.copies = value;
        Ok(Copy { texture, value })
    }

    /// Waits till the GPU is at no more than the last `most` of the copies.
    pub(super) fn wait_till(&mut self, most: usize) -> Result<(), GpuError> {
        while self.copying.len() > most
            && let Some((value, _)) = self.copying.front()
        {
            self.device.wait_for(&self.fence, *value)?;
            self.copying.pop_front();
        }
        Ok(())
    }
}

/// One that the GPU was told to make: into `texture`, which is done once the fence is at
/// `value`.
struct Copy {
    texture: Texture,
    value: u64,
}

/// A picture that the GPU was told to decode, and may still be at. It may be dropped as it
/// is.
pub struct UnfinishedPicture {
    picture: D3d11Picture,
    fence: ID3D11Fence,
    value: u64,
    device: Arc<D3d11Device>,
}

impl UnfinishedPicture {
    /// The picture, once it is there, which this thread waits for.
    pub fn wait(self) -> Result<D3d11Picture, GpuError> {
        self.device.wait_for(&self.fence, self.value)?;
        Ok(self.picture)
    }

    /// Its packet's.
    pub fn time(&self) -> i64 {
        self.picture.time
    }

    /// In pixels, with what the stream says to crop: a multiple of 16.
    pub fn width(&self) -> u32 {
        self.picture.size.0
    }

    pub fn height(&self) -> u32 {
        self.picture.size.1
    }
}

/// A picture, in a texture of NV12 at whose top left it is. No other is written there as
/// long as this is there, which may be kept for as long as it takes, on any thread, after its
/// decoder is gone too.
pub struct D3d11Picture {
    time: i64,
    size: (u32, u32),
    on_12: ID3D12Resource,
    /// Always there till this is dropped.
    texture: Option<Texture>,
    /// Where it goes then, if the decoder is still there.
    free: Weak<FreeTextures>,
}

impl D3d11Picture {
    /// The texture, on the device that it is drawn with, all of whose samples are there, in
    /// `D3D12_RESOURCE_STATE_COMMON`. To be read only as long as this is there.
    pub fn texture(&self) -> &ID3D12Resource {
        &self.on_12
    }
}

impl Drop for D3d11Picture {
    fn drop(&mut self) {
        if let Some((free, texture)) = self.free.upgrade().zip(self.texture.take()) {
            free.give_back(texture);
        }
    }
}

#[cfg(test)]
mod tests;
