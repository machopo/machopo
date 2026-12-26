//! PROTOTYPE (not merged): which ways of handing a picture of NV12 to DWM as a
//! layer of its own Windows takes here. Decodes nothing, opens no window.
//!
//! That it takes one does not say that anything shows: `IPresentationManager`
//! on a device of Direct3D 12 is made and takes its textures, and its
//! `Present` is not implemented. `bench` shows them.
use windows::core::{Interface, Result};
use windows::Win32::Foundation::{GENERIC_ALL, HMODULE};
use windows::Win32::Graphics::CompositionSwapchain::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

const ACCESS: u32 = 3; // COMPOSITIONOBJECT_ALL_ACCESS

fn say<T>(what: &str, r: &Result<T>) {
    match r {
        Ok(_) => println!("  yes  {what}"),
        Err(e) => println!("  NO   {what}: {:#010x}", e.code().0),
    }
}

fn swap_desc(format: DXGI_FORMAT, flags: DXGI_SWAP_CHAIN_FLAG) -> DXGI_SWAP_CHAIN_DESC1 {
    DXGI_SWAP_CHAIN_DESC1 {
        Width: 1920,
        Height: 1080,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
        Flags: flags.0 as u32,
        ..Default::default()
    }
}

fn tex12_desc() -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 1920,
        Height: 1080,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        ..Default::default()
    }
}

fn tex11_desc(
    bind: D3D11_BIND_FLAG,
    misc: D3D11_RESOURCE_MISC_FLAG,
    array: u32,
) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: 1920,
        Height: 1080,
        MipLevels: 1,
        ArraySize: array,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: misc.0 as u32,
    }
}

fn main() -> Result<()> {
    unsafe {
        let factory: IDXGIFactory6 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
        let media: IDXGIFactoryMedia = factory.cast()?;
        let adapter: IDXGIAdapter1 =
            factory.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE)?;
        let name = adapter.GetDesc1()?.Description;
        println!("{}", String::from_utf16_lossy(&name).trim_end_matches('\0'));

        let mut d12: Option<ID3D12Device> = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut d12)?;
        let d12 = d12.unwrap();
        let queue: ID3D12CommandQueue = d12.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            ..Default::default()
        })?;
        let mut d11: Option<ID3D11Device> = None;
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT
                | D3D11_CREATE_DEVICE_VIDEO_SUPPORT
                | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS,
            None,
            D3D11_SDK_VERSION,
            Some(&mut d11),
            None,
            None,
        )?;
        let d11 = d11.unwrap();
        let d11_1: ID3D11Device1 = d11.cast()?;

        println!("\noutputs:");
        let mut i = 0;
        while let Ok(output) = adapter.EnumOutputs(i) {
            i += 1;
            let o3: IDXGIOutput3 = output.cast()?;
            for (n, f) in [
                ("BGRA8", DXGI_FORMAT_B8G8R8A8_UNORM),
                ("NV12", DXGI_FORMAT_NV12),
                ("YUY2", DXGI_FORMAT_YUY2),
                ("P010", DXGI_FORMAT_P010),
                ("RGB10A2", DXGI_FORMAT_R10G10B10A2_UNORM),
            ] {
                // 1 direct, 2 scaling
                println!(
                    "  output {i} overlay {n}: {:?}",
                    o3.CheckOverlaySupport(f, &d11).map_err(|e| e.code())
                );
            }
            println!(
                "  output {i} two overlays: {:?}",
                output.cast::<IDXGIOutput2>()?.SupportsOverlays()
            );
            let o6: IDXGIOutput6 = output.cast()?;
            // 1 fullscreen, 2 windowed, 4 cursor stretched
            println!(
                "  output {i} hardware composition: {:?}",
                o6.CheckHardwareCompositionSupport()
            );
            println!("  output {i} color space: {:?}", o6.GetDesc1()?.ColorSpace);
        }

        println!("\nswap chain on a composition surface:");
        let yuv = DXGI_SWAP_CHAIN_FLAG(
            DXGI_SWAP_CHAIN_FLAG_YUV_VIDEO.0 | DXGI_SWAP_CHAIN_FLAG_FULLSCREEN_VIDEO.0,
        );
        let none = DXGI_SWAP_CHAIN_FLAG(0);
        for (n, f, flags) in [
            ("BGRA8", DXGI_FORMAT_B8G8R8A8_UNORM, none),
            ("NV12", DXGI_FORMAT_NV12, none),
            ("NV12, YUV_VIDEO", DXGI_FORMAT_NV12, yuv),
            ("P010, YUV_VIDEO", DXGI_FORMAT_P010, yuv),
        ] {
            let desc = swap_desc(f, flags);
            let s = DCompositionCreateSurfaceHandle(ACCESS, None)?;
            say(
                &format!("D3D12 {n}"),
                &media.CreateSwapChainForCompositionSurfaceHandle(&queue, Some(s), &desc, None),
            );
            let s = DCompositionCreateSurfaceHandle(ACCESS, None)?;
            say(
                &format!("D3D11 {n}"),
                &media.CreateSwapChainForCompositionSurfaceHandle(&d11, Some(s), &desc, None),
            );
        }

        println!("\nsharing NV12 between the two:");
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let mut from12: Option<ID3D11Texture2D> = None;
        for (n, flags) in [
            ("plain", D3D12_RESOURCE_FLAG_NONE),
            (
                "simultaneous",
                D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
            ),
            ("render target", D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET),
            (
                "render target, simultaneous",
                D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
                    | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
            ),
        ] {
            let mut desc = tex12_desc();
            desc.Flags = flags;
            let mut res: Option<ID3D12Resource> = None;
            let made = d12.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_SHARED,
                &desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut res,
            );
            say(&format!("made by D3D12 ({n}), shared"), &made);
            let Some(res) = res else { continue };
            let h = d12.CreateSharedHandle(&res, None, GENERIC_ALL.0, None);
            say("    its handle", &h);
            let Ok(h) = h else { continue };
            let opened = d11_1.OpenSharedResource1::<ID3D11Texture2D>(h);
            say("    opened by D3D11", &opened);
            if let Ok(t) = opened {
                let mut d = D3D11_TEXTURE2D_DESC::default();
                t.GetDesc(&mut d);
                println!("         bind {:#x} misc {:#x}", d.BindFlags, d.MiscFlags);
                from12 = Some(t);
            }
        }
        let shared = D3D11_RESOURCE_MISC_FLAG(
            D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0,
        );
        let displayable =
            D3D11_RESOURCE_MISC_FLAG(shared.0 | D3D11_RESOURCE_MISC_SHARED_DISPLAYABLE.0);
        let sr = D3D11_BIND_SHADER_RESOURCE;
        let srt = D3D11_BIND_FLAG(sr.0 | D3D11_BIND_RENDER_TARGET.0);
        let srd = D3D11_BIND_FLAG(sr.0 | D3D11_BIND_DECODER.0);
        let mut from11 = Vec::new();
        for (n, bind, misc) in [
            ("sampled, shared", sr, shared),
            ("sampled, displayable", sr, displayable),
            ("target, displayable", srt, displayable),
            ("decoder, shared", srd, shared),
            ("decoder, displayable", srd, displayable),
        ] {
            let mut t = None;
            let made = d11.CreateTexture2D(&tex11_desc(bind, misc, 1), None, Some(&mut t));
            say(&format!("made by D3D11 ({n})"), &made);
            let Some(t) = t else { continue };
            let h = t.cast::<IDXGIResource1>()?.CreateSharedHandle(
                None,
                DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0,
                None,
            );
            say("    its handle", &h);
            if let Ok(h) = h {
                let mut r: Option<ID3D12Resource> = None;
                let opened = d12.OpenSharedHandle(h, &mut r);
                say("    opened by D3D12", &opened);
                if let Some(r) = &r {
                    println!("         {:?}", r.GetDesc().Flags);
                }
            }
            from11.push((n, t));
        }

        println!("\ncomposition swapchain API:");
        for (n, dev) in [
            ("D3D12", d12.cast::<windows::core::IUnknown>()?),
            ("D3D11", d11.cast()?),
        ] {
            let f: Result<IPresentationFactory> = CreatePresentationFactory(&dev);
            say(&format!("factory on {n}"), &f);
            let Ok(f) = f else { continue };
            println!(
                "       supported {:?}, with independent flip {:?}",
                f.IsPresentationSupported() != 0,
                f.IsPresentationSupportedWithIndependentFlip() != 0
            );
            let m = f.CreatePresentationManager();
            say("    manager", &m);
            let Ok(m) = m else { continue };
            for (n, t) in &from11 {
                say(
                    &format!("    buffer made by D3D11 ({n})"),
                    &m.AddBufferFromResource(t),
                );
            }
            if let Some(t) = &from12 {
                say(
                    "    buffer made by D3D12, opened by D3D11",
                    &m.AddBufferFromResource(t),
                );
            }
            let s = DCompositionCreateSurfaceHandle(ACCESS, None)?;
            say("    surface", &m.CreatePresentationSurface(s));
        }

        println!("\ncomposition swapchain API, D3D12's own textures:");
        let f: IPresentationFactory = CreatePresentationFactory(&d12)?;
        let m = f.CreatePresentationManager()?;
        for (fname, format) in [
            ("NV12", DXGI_FORMAT_NV12),
            ("P010", DXGI_FORMAT_P010),
            ("BGRA8", DXGI_FORMAT_B8G8R8A8_UNORM),
        ] {
            for (hname, hf) in [
                ("not shared", D3D12_HEAP_FLAG_NONE),
                ("shared", D3D12_HEAP_FLAG_SHARED),
                (
                    "shared, display",
                    D3D12_HEAP_FLAG_SHARED | D3D12_HEAP_FLAG_ALLOW_DISPLAY,
                ),
            ] {
                for (n, flags) in [
                    ("plain", D3D12_RESOURCE_FLAG_NONE),
                    (
                        "simultaneous",
                        D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
                    ),
                    ("target", D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET),
                    (
                        "target, simultaneous",
                        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
                            | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
                    ),
                ] {
                    let mut desc = tex12_desc();
                    desc.Format = format;
                    desc.Flags = flags;
                    let mut res: Option<ID3D12Resource> = None;
                    let made = d12.CreateCommittedResource(
                        &heap,
                        hf,
                        &desc,
                        D3D12_RESOURCE_STATE_COMMON,
                        None,
                        &mut res,
                    );
                    let Some(res) = res else {
                        say(&format!("{fname}, heap {hname}, {n}: make it"), &made);
                        continue;
                    };
                    say(
                        &format!("{fname}, heap {hname}, {n}: add it"),
                        &m.AddBufferFromResource(&res),
                    );
                }
            }
        }

        println!("\ndecode swap chain (zero copy):");
        for (n, misc, array) in [
            ("array of 4", D3D11_RESOURCE_MISC_FLAG(0), 4),
            ("one, shared", shared, 1),
            ("one, displayable", displayable, 1),
        ] {
            let mut t = None;
            let made = d11.CreateTexture2D(
                &tex11_desc(D3D11_BIND_DECODER, misc, array),
                None,
                Some(&mut t),
            );
            say(&format!("texture of a decoder, {n}"), &made);
            let Some(t) = t else { continue };
            let s = DCompositionCreateSurfaceHandle(ACCESS, None)?;
            let desc = DXGI_DECODE_SWAP_CHAIN_DESC {
                Flags: DXGI_SWAP_CHAIN_FLAG_YUV_VIDEO.0 as u32,
            };
            say(
                "    decode swap chain",
                &media.CreateDecodeSwapChainForCompositionSurfaceHandle(
                    &d11,
                    Some(s),
                    &desc,
                    &t.cast::<IDXGIResource>()?,
                    None,
                ),
            );
        }
    }
    Ok(())
}
