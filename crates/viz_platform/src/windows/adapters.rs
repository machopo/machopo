//! The GPUs the machine has, as DXGI lists them: whether one is there that
//! Direct3D 12 made no device on, which wgpu passes over without a word.

use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG, DXGI_ADAPTER_FLAG_SOFTWARE,
    IDXGIFactory1,
};

/// Microsoft's vendor id, and of its adapters the Basic Render Driver's
/// (WARP's), which every machine lists, and not always as software.
const BASIC_RENDER_DRIVER: (u32, u32) = (0x1414, 0x8c);

/// The name of the first GPU the machine has, one that isn't WARP, whatever
/// its driver can do; `None` where there is none, or DXGI can't say.
pub fn gpu_listed() -> Option<String> {
    // SAFETY: `CreateDXGIFactory1` is a thread-safe DXGI entry point with no
    // invariants beyond process initialization (delay-loaded via `dxgi.dll`).
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.ok()?;
    let adapters = (0..).map_while(|index| {
        // SAFETY: `factory` is a valid `IDXGIFactory1` COM object; past the
        // last adapter the call is an error.
        unsafe { factory.EnumAdapters1(index) }.ok()
    });
    adapters
        // SAFETY: `adapter` is a valid `IDXGIAdapter1` COM object.
        .filter_map(|adapter| unsafe { adapter.GetDesc1() }.ok())
        .find(is_a_gpu)
        .map(|desc| {
            let name = desc.Description.split(|unit| *unit == 0).next();
            String::from_utf16_lossy(name.unwrap_or_default())
        })
}

/// How much memory `adapter`'s GPU can use well, in bytes: its own, and what the system lets
/// it have of the computer's if that is as good to it. None if it isn't one of Direct3D's.
pub fn gpu_memory(adapter: &wgpu::Adapter) -> Option<u64> {
    // SAFETY: only what the adapter is is asked, which it is alive for.
    let hal = unsafe { adapter.as_hal::<wgpu::hal::api::Dx12>() }?;
    // SAFETY: `raw_adapter` is a valid `IDXGIAdapter` COM object.
    let desc = unsafe { hal.raw_adapter().GetDesc() }.ok()?;
    let is_apart = adapter.get_info().device_type == wgpu::DeviceType::DiscreteGpu;
    let shared = if is_apart { 0 } else { desc.SharedSystemMemory };
    u64::try_from(desc.DedicatedVideoMemory.saturating_add(shared)).ok()
}

fn is_a_gpu(desc: &DXGI_ADAPTER_DESC1) -> bool {
    #[expect(
        clippy::cast_possible_wrap,
        reason = "a word of flags, which DXGI has unsigned here and signed there"
    )]
    let flags = DXGI_ADAPTER_FLAG(desc.Flags as i32);
    !flags.contains(DXGI_ADAPTER_FLAG_SOFTWARE)
        && (desc.VendorId, desc.DeviceId) != BASIC_RENDER_DRIVER
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WARP isn't one, listed as software or not; anything else is.
    #[test]
    fn warp_is_no_gpu() {
        let software = DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32;
        for (vendor, device, flags, gpu) in [
            (0x1414, 0x8c, software, false),
            (0x1414, 0x8c, 0, false),
            (0x1002, 0x744c, software, false),
            (0x1002, 0x744c, 0, true),
            (0x10de, 0x8c, 0, true),
        ] {
            let desc = DXGI_ADAPTER_DESC1 {
                VendorId: vendor,
                DeviceId: device,
                Flags: flags,
                ..Default::default()
            };
            assert_eq!(is_a_gpu(&desc), gpu, "{vendor:#x} {device:#x} {flags}");
        }
    }

    /// This machine's, as wgpu finds them where nothing keeps their drivers
    /// from loading: a GPU listed is one wgpu draws on, and its name is
    /// one's.
    #[test]
    fn the_gpu_listed_is_one_wgpu_finds() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let found: Vec<String> =
            pollster::block_on(instance.enumerate_adapters(wgpu::Backends::DX12))
                .iter()
                .map(wgpu::Adapter::get_info)
                .filter(|info| info.device_type != wgpu::DeviceType::Cpu)
                .map(|info| info.name)
                .collect();
        match gpu_listed() {
            Some(listed) => assert!(found.contains(&listed), "{listed:?}: {found:?}"),
            None => assert!(found.is_empty(), "{found:?}"),
        }
    }

    /// WARP's is the computer's. No GPU has less than 128 MiB, and none a TiB.
    #[test]
    fn a_gpu_has_so_much_memory() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        for adapter in pollster::block_on(instance.enumerate_adapters(wgpu::Backends::DX12)) {
            let memory = gpu_memory(&adapter).unwrap();
            let name = adapter.get_info().name;
            assert!(((1 << 27)..(1 << 40)).contains(&memory), "{name}: {memory}");
        }
    }
}
