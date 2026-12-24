//! A Direct3D 11 device beside Viz's 12, on the same GPU, and its textures and fence opened on that one.
use std::collections::HashMap;
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Fence, ID3D12Resource};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{DXGI_SHARED_RESOURCE_READ, DXGI_SHARED_RESOURCE_WRITE, IDXGIAdapter3, IDXGIResource1};
use windows::core::{Interface, PCWSTR, Result};

pub struct Eleven {
    pub device: ID3D11Device,
    context: ID3D11DeviceContext4,
    fence: ID3D11Fence,
    on_12: ID3D12Fence,
    device_12: ID3D12Device,
    value: u64,
    opened: HashMap<usize, ID3D12Resource>,
    copy: Option<(ID3D11Texture2D, ID3D12Resource)>,
}

fn open<T: Interface>(device: &ID3D12Device, handle: HANDLE) -> Result<T> { unsafe {
    let mut opened = None;
    let result = device.OpenSharedHandle(handle, &mut opened);
    CloseHandle(handle)?;
    result.map(|()| opened.unwrap())
} }

pub fn device(adapter: &IDXGIAdapter3) -> Result<ID3D11Device> { unsafe {
    let mut device = None;
    D3D11CreateDevice(adapter, D3D_DRIVER_TYPE_UNKNOWN, Default::default(), D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, None)?;
    let device = device.unwrap();
    let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
    Ok(device)
} }

impl Eleven {
    pub fn new(device: ID3D11Device, device_12: ID3D12Device) -> Result<Self> { unsafe {
        let context: ID3D11DeviceContext4 = device.GetImmediateContext()?.cast()?;
        let mut fence: Option<ID3D11Fence> = None;
        device.cast::<ID3D11Device5>()?.CreateFence(0, D3D11_FENCE_FLAG_SHARED, &mut fence)?;
        let fence = fence.unwrap();
        let on_12 = open(&device_12, fence.CreateSharedHandle(None, GENERIC_ALL.0, PCWSTR::null())?)?;
        Ok(Self { device, context, fence, on_12, device_12, value: 0, opened: HashMap::new(), copy: None })
    } }

    fn signal(&mut self) -> Result<(ID3D12Fence, u64)> { unsafe {
        self.value += 1;
        self.context.Signal(&self.fence, self.value)?;
        self.context.Flush();
        Ok((self.on_12.clone(), self.value))
    } }

    fn handle(texture: &ID3D11Texture2D) -> Result<HANDLE> { unsafe {
        texture.cast::<IDXGIResource1>()?.CreateSharedHandle(None, DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0, PCWSTR::null())
    } }

    /// The decoder's own texture, on Direct3D 12's device.
    pub fn as_is(&mut self, texture: &ID3D11Texture2D) -> Result<(ID3D12Resource, ID3D12Fence, u64)> {
        let key = texture.as_raw() as usize;
        if !self.opened.contains_key(&key) {
            let opened = open(&self.device_12, Self::handle(texture)?)?;
            self.opened.insert(key, opened);
        }
        let (fence, value) = self.signal()?;
        Ok((self.opened[&key].clone(), fence, value))
    }

    /// A copy of the picture in a texture of ours, on Direct3D 12's device.
    pub fn copied(&mut self, texture: &ID3D11Texture2D, slice: u32) -> Result<(ID3D12Resource, ID3D12Fence, u64)> { unsafe {
        if self.copy.is_none() {
            let mut from = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut from);
            let desc = D3D11_TEXTURE2D_DESC {
                Width: from.Width, Height: from.Height, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_NV12, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32, CPUAccessFlags: 0, MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32,
            };
            let mut ours = None;
            self.device.CreateTexture2D(&desc, None, Some(&mut ours))?;
            let ours: ID3D11Texture2D = ours.unwrap();
            let opened = open(&self.device_12, Self::handle(&ours)?)?;
            self.copy = Some((ours, opened));
        }
        let (ours, opened) = self.copy.clone().unwrap();
        self.context.CopySubresourceRegion(&ours, 0, 0, 0, 0, texture, slice, None);
        let (fence, value) = self.signal()?;
        Ok((opened, fence, value))
    } }
}
