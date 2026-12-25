//! What a decoder of H.264 would take of the GPU's memory, as the driver says. Asks alone: nothing
//! is made but a device, and nothing is decoded.
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::Interface;

const MIB: f64 = 1048576.0;

fn heap(device: &ID3D12VideoDevice, width: u32, height: u32, pictures: u32) -> Option<(u64, u64)> {
    let mut data = D3D12_FEATURE_DATA_VIDEO_DECODER_HEAP_SIZE {
        VideoDecoderHeapDesc: D3D12_VIDEO_DECODER_HEAP_DESC {
            NodeMask: 0,
            Configuration: D3D12_VIDEO_DECODE_CONFIGURATION { DecodeProfile: D3D12_VIDEO_DECODE_PROFILE_H264, ..Default::default() },
            DecodeWidth: width,
            DecodeHeight: height,
            Format: DXGI_FORMAT_NV12,
            FrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
            BitRate: 0,
            MaxDecodePictureBufferCount: pictures,
        },
        ..Default::default()
    };
    unsafe { device.CheckFeatureSupport(D3D12_FEATURE_VIDEO_DECODER_HEAP_SIZE, (&raw mut data).cast(), size_of_val(&data) as u32) }.ok()?;
    Some((data.MemoryPoolL0Size, data.MemoryPoolL1Size))
}

fn texture(device: &ID3D12Device, width: u32, height: u32, flags: D3D12_RESOURCE_FLAGS) -> u64 {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Alignment: 0,
        Width: u64::from(width),
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: flags,
    };
    unsafe { device.GetResourceAllocationInfo(0, &[desc]) }.SizeInBytes
}

fn main() -> windows::core::Result<()> {
    let factory: IDXGIFactory6 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }?;
    let adapter: IDXGIAdapter1 = unsafe { factory.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE) }?;
    let named = unsafe { adapter.GetDesc1() }?;
    println!("{}, {:.0} MiB of its own", String::from_utf16_lossy(&named.Description).trim_end_matches('\0'), named.DedicatedVideoMemory as f64 / MIB);
    let mut device: Option<ID3D12Device> = None;
    unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device) }?;
    let device = device.unwrap();
    let video: ID3D12VideoDevice = device.cast()?;
    println!("{:>12} {:>9} {:>9} | heap, MiB, for 1, 2, 3, 4, 5, 6, 8, 9, 12, 16, 17 pictures", "size", "picture", "reference");
    for (width, height) in [(640, 368), (1280, 720), (1920, 1088), (2560, 1440), (3840, 2160), (4096, 2304), (4096, 4096)] {
        let picture = texture(&device, width, height, D3D12_RESOURCE_FLAG_NONE);
        let reference = texture(&device, width, height, D3D12_RESOURCE_FLAG_VIDEO_DECODE_REFERENCE_ONLY | D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE);
        let heaps: Vec<_> = [1, 2, 3, 4, 5, 6, 8, 9, 12, 16, 17]
            .iter()
            .map(|&n| heap(&video, width, height, n).map_or("no".into(), |(l0, l1)| if l1 > 0 { format!("{:.1}+{:.1}", l0 as f64 / MIB, l1 as f64 / MIB) } else { format!("{:.1}", l0 as f64 / MIB) }))
            .collect();
        println!("{:>12} {:>9.2} {:>9.2} | {}", format!("{width}x{height}"), picture as f64 / MIB, reference as f64 / MIB, heaps.join(" "));
    }
    Ok(())
}
