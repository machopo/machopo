//! A device of Direct3D 11's beside wgpu's, on the same GPU: what ANGLE draws WebGL by where
//! no video is decoded on one. (In Chromium ANGLE opens it, and all that draws or decodes has
//! it from there: `gl::QueryD3D11DeviceObjectFromANGLE`.)
//!
//! `d3d11.dll` is found as it is needed, not linked: a renderer process, of the same
//! executable, has nothing to do with it.

use std::ffi::c_void;
use std::ptr::null_mut;

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_FLAG, D3D11_SDK_VERSION, ID3D11Device,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{HRESULT, Interface as _, PCWSTR, s, w};

use super::nv12::d3d12_device;

/// `D3D11CreateDevice` (`d3d11.h`).
type CreateDevice = unsafe extern "system" fn(
    adapter: *mut c_void,
    driver_type: D3D_DRIVER_TYPE,
    software: HMODULE,
    flags: D3D11_CREATE_DEVICE_FLAG,
    levels: *const D3D_FEATURE_LEVEL,
    levels_count: u32,
    sdk_version: u32,
    device: *mut *mut c_void,
    level: *mut D3D_FEATURE_LEVEL,
    context: *mut *mut c_void,
) -> HRESULT;

/// Those that whatever Direct3D 12 draws by has, the better one first.
const LEVELS: [D3D_FEATURE_LEVEL; 2] = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];

/// The number of [`LEVELS`].
const LEVELS_COUNT: u32 = 2;

/// Loads what ANGLE compiles a page's shaders by, whichever device it draws on: it looks for
/// that by its name once there is a shader, when the process is in its sandbox and can load
/// nothing. (wgpu may have loaded the same for Viz's, or have another compile them.)
pub fn load_shader_compiler() -> Result<(), String> {
    let loaded = system_library(w!("d3dcompiler_47.dll"));
    loaded
        .map(|_| ())
        .map_err(|error| format!("d3dcompiler_47.dll: {error}"))
}

/// Opens one on the GPU that `device` is on, or on WARP as that is, for ANGLE to draw by. A
/// process that has entered its sandbox can open none, nor another when this one is lost.
pub fn open_d3d11_device(device: &wgpu::Device) -> Result<ID3D11Device, String> {
    let beside = d3d12_device(device)?;
    let failed = |what| move |error: windows::core::Error| format!("{what}: {error}");
    let library = system_library(w!("d3d11.dll")).map_err(failed("d3d11.dll"))?;
    // SAFETY: the library stays loaded, and the name is a constant that ends in a 0.
    let create = unsafe { GetProcAddress(library, s!("D3D11CreateDevice")) };
    let create = create.ok_or("no D3D11CreateDevice")?;
    // SAFETY: `CreateDevice` is the type that the system's header says it has.
    let create: CreateDevice = unsafe { std::mem::transmute(create) };

    // SAFETY: it only says which.
    let adapter = unsafe { beside.GetAdapterLuid() };
    // SAFETY: `CreateDXGIFactory1` is a thread-safe DXGI entry point with no
    // invariants beyond process initialization (delay-loaded via `dxgi.dll`), and the
    // factory is there as it is asked.
    let adapter: windows::core::Result<IDXGIAdapter> = unsafe {
        CreateDXGIFactory1::<IDXGIFactory4>().and_then(|all| all.EnumAdapterByLuid(adapter))
    };
    let adapter = adapter.map_err(failed("Viz's adapter"))?;
    let mut raw = null_mut();
    // SAFETY: the adapter and the list of `LEVELS_COUNT` levels are there for the call. It
    // writes the device to `raw`, with a reference that is then ours; what else it could
    // say isn't asked for.
    let device = unsafe {
        let made = create(
            adapter.as_raw(),
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_FLAG(0),
            LEVELS.as_ptr(),
            LEVELS_COUNT,
            D3D11_SDK_VERSION,
            &raw mut raw,
            null_mut(),
            null_mut(),
        );
        made.ok()
            .map(|()| (!raw.is_null()).then(|| ID3D11Device::from_raw(raw)))
    };
    device
        .map_err(failed("no Direct3D 11 device"))?
        .ok_or_else(|| "Direct3D 11 gave no device".to_owned())
}

/// The system's own library of that name, a constant that ends in a 0. It stays loaded.
fn system_library(name: PCWSTR) -> windows::core::Result<HMODULE> {
    // SAFETY: the name is as above; only the system's folder is looked in.
    unsafe { LoadLibraryExW(name, None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;

    use super::*;
    use crate::windows::nv12::tests::{devices, one_at_a_time};

    #[test]
    fn it_is_on_the_same_gpu() {
        let _alone = one_at_a_time();
        for (device, _) in devices(wgpu::Features::empty()) {
            let opened = open_d3d11_device(&device).unwrap();
            // SAFETY: they only say what they are.
            let (luid, wanted, level) = unsafe {
                let adapter = opened.cast::<IDXGIDevice>().unwrap().GetAdapter().unwrap();
                (
                    adapter.GetDesc().unwrap().AdapterLuid,
                    d3d12_device(&device).unwrap().GetAdapterLuid(),
                    opened.GetFeatureLevel(),
                )
            };
            assert_eq!(luid, wanted);
            assert!(level.0 >= D3D_FEATURE_LEVEL_11_0.0, "{level:?}");
        }
    }
}
