//! A Direct3D 11 device beside Viz's 12, on the same GPU. A picture is copied out of the decoder's textures into one of ours, which
//! both devices have open, as Firefox does for a compositor that is on another device than the decoder.
use crate::PATIENCE;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows::Win32::Foundation::{CloseHandle, E_FAIL, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Resource};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{DXGI_SHARED_RESOURCE_READ, DXGI_SHARED_RESOURCE_WRITE, IDXGIAdapter1, IDXGIResource1};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Interface, PCWSTR, Result};

/// A texture of ours on both devices.
struct Ours { size: (u32, u32), on_11: ID3D11Texture2D, on_12: ID3D12Resource }
type Free = Rc<RefCell<Vec<Ours>>>;

/// A picture copied into a texture of ours, which another may have once this is dropped.
pub struct Copied { ours: Option<Ours>, free: Free, value: u64 }
impl Copied {
    pub fn on_12(&self) -> ID3D12Resource { self.ours.as_ref().unwrap().on_12.clone() }
}
impl Drop for Copied {
    fn drop(&mut self) { self.free.borrow_mut().extend(self.ours.take()); }
}

/// One thread's: the device is everybody's, the fence and the textures are its own.
pub struct Eleven { pub device: ID3D11Device, device_12: ID3D12Device, context: ID3D11DeviceContext4, lock: ID3D11Multithread, fence: ID3D11Fence, value: Cell<u64>, event: HANDLE, free: Free, pub made: Cell<usize> }

/// As Firefox makes one that isn't the compositor's.
pub fn device(adapter: &IDXGIAdapter1) -> Result<ID3D11Device> { unsafe {
    let mut device = None;
    let flags = D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS;
    D3D11CreateDevice(adapter, D3D_DRIVER_TYPE_UNKNOWN, Default::default(), flags, None, D3D11_SDK_VERSION, Some(&mut device), None, None)?;
    let device: ID3D11Device = device.ok_or(E_FAIL)?;
    // The decoder uses it from threads of its own.
    let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
    Ok(device)
} }

impl Eleven {
    pub fn on(device: ID3D11Device, device_12: ID3D12Device) -> Result<Self> { unsafe {
        let mut fence = None;
        device.cast::<ID3D11Device5>()?.CreateFence(0, D3D11_FENCE_FLAG_NONE, &mut fence)?;
        Ok(Self {
            context: device.GetImmediateContext()?.cast()?, lock: device.cast()?, fence: fence.ok_or(E_FAIL)?, value: Cell::new(0),
            event: CreateEventW(None, false, false, None)?, free: Free::default(), made: Cell::new(0), device, device_12,
        })
    } }

    fn ours(&self, size: (u32, u32)) -> Result<Ours> { unsafe {
        let mut free = self.free.borrow_mut();
        if let Some(at) = free.iter().position(|ours| ours.size == size) { return Ok(free.swap_remove(at)); }
        // Of a size that was before: nobody asks for those again soon.
        free.clear();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.0, Height: size.1, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_NV12, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32, CPUAccessFlags: 0, MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32,
        };
        let mut on_11 = None;
        self.device.CreateTexture2D(&desc, None, Some(&mut on_11))?;
        let on_11: ID3D11Texture2D = on_11.ok_or(E_FAIL)?;
        let handle = on_11.cast::<IDXGIResource1>()?.CreateSharedHandle(None, DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0, PCWSTR::null())?;
        let mut on_12: Option<ID3D12Resource> = None;
        let opened = self.device_12.OpenSharedHandle(handle, &mut on_12);
        CloseHandle(handle)?;
        opened?;
        self.made.set(self.made.get() + 1);
        Ok(Ours { size, on_11, on_12: on_12.ok_or(E_FAIL)? })
    } }

    /// Has the GPU copy it when it is decoded: the device does one after the other by itself.
    pub fn copy(&self, texture: &ID3D11Texture2D, slice: u32) -> Result<Copied> { unsafe {
        let mut from = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut from);
        let ours = self.ours((from.Width, from.Height))?;
        self.lock.Enter();
        self.context.CopySubresourceRegion(&ours.on_11, 0, 0, 0, 0, texture, slice, None);
        let value = self.value.get() + 1;
        let signalled = self.context.Signal(&self.fence, value);
        self.context.Flush();
        self.lock.Leave();
        self.value.set(value);
        let copied = Copied { ours: Some(ours), free: Rc::clone(&self.free), value };
        signalled.map(|()| copied)
    } }

    /// Whether it is decoded and copied before patience ends.
    pub fn wait(&self, copied: &Copied) -> Result<bool> { unsafe {
        self.fence.SetEventOnCompletion(copied.value, self.event)?;
        Ok(WaitForSingleObject(self.event, PATIENCE) == WAIT_OBJECT_0)
    } }

    /// A picture that no decoder made, to see the way to Direct3D 12 without the GPU's video engine: NV12, `size` of it.
    pub fn uploaded(&self, size: (u32, u32), nv12: &[u8]) -> Result<ID3D11Texture2D> { unsafe {
        let desc = D3D11_TEXTURE2D_DESC { Width: size.0, Height: size.1, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_NV12, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32, ..Default::default() };
        let data = D3D11_SUBRESOURCE_DATA { pSysMem: nv12.as_ptr().cast(), SysMemPitch: size.0, SysMemSlicePitch: 0 };
        let mut texture = None;
        self.device.CreateTexture2D(&desc, Some(&data), Some(&mut texture))?;
        texture.ok_or(E_FAIL.into())
    } }
}
