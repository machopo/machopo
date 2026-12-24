//! What the GPU says it decodes, by Direct3D 12.
use crate::gpu::Gpu;
use std::time::Instant;
use windows::Win32::Graphics::Direct3D12::ID3D12Device;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_RATIONAL};
use windows::Win32::Media::MediaFoundation::*;
use windows::core::{GUID, Interface};

fn support(device: &ID3D12VideoDevice, profile: GUID, width: u32, height: u32) -> Option<D3D12_FEATURE_DATA_VIDEO_DECODE_SUPPORT> {
    let mut data = D3D12_FEATURE_DATA_VIDEO_DECODE_SUPPORT {
        Configuration: D3D12_VIDEO_DECODE_CONFIGURATION { DecodeProfile: profile, ..Default::default() },
        Width: width, Height: height, DecodeFormat: DXGI_FORMAT_NV12, FrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
        ..Default::default()
    };
    unsafe { device.CheckFeatureSupport(D3D12_FEATURE_VIDEO_DECODE_SUPPORT, (&raw mut data).cast(), size_of_val(&data) as u32) }.ok()?;
    Some(data)
}

pub fn say(gpu: &Gpu) {
    let raw: ID3D12Device = gpu.raw_device();
    let (had, t) = (crate::stats::modules(), Instant::now());
    let device: ID3D12VideoDevice = raw.cast().unwrap();
    println!("  its video device in {:.2} ms", crate::ms(t));
    let sizes = [(16, 16), (32, 32), (48, 48), (64, 64), (80, 80), (96, 96), (128, 128), (132, 132), (178, 146), (256, 144), (320, 240), (1920, 1080), (1920, 1088), (3840, 2160), (4096, 2304), (2304, 4096), (4096, 4096), (7680, 4320), (8192, 4352), (8192, 8192), (16384, 16384)];
    for (name, profile) in [("H.264", D3D12_VIDEO_DECODE_PROFILE_H264), ("VP9", D3D12_VIDEO_DECODE_PROFILE_VP9), ("AV1", D3D12_VIDEO_DECODE_PROFILE_AV1_PROFILE0), ("HEVC", D3D12_VIDEO_DECODE_PROFILE_HEVC_MAIN), ("VP8", D3D12_VIDEO_DECODE_PROFILE_VP8)] {
        let t = Instant::now();
        let found: Vec<_> = sizes.iter().map(|&(w, h)| match support(&device, profile, w, h) {
            Some(d) if d.SupportFlags.0 & D3D12_VIDEO_DECODE_SUPPORT_FLAG_SUPPORTED.0 != 0 => format!("{w}x{h}:tier{}{}", d.DecodeTier.0, if d.ConfigurationFlags.0 != 0 { format!(",flags{:#x}", d.ConfigurationFlags.0) } else { String::new() }),
            Some(_) => format!("{w}x{h}:no"),
            None => format!("{w}x{h}:error"),
        }).collect();
        println!("  {name} ({:.2} ms for {}): {}", crate::ms(t), sizes.len(), found.join(" "));
    }
    println!("  loaded for it: {}", crate::list(&had, &crate::stats::modules()));
}
