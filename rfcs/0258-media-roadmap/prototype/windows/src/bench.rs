//! PROTOTYPE (not merged): one window playing a made-up video, drawn one way
//! or another. Decodes nothing.
//!
//!     bench <mode> <window|full> <video height> <fps> <seconds>
//!
//! mode:
//!   still       the page once, no video
//!   composited  as Viz does today: the page and the video into the window's
//!               one swap chain, for each picture
//!   chain       the page once; the video copied into a swap chain of NV12 of
//!               its own, of Direct3D 11, above the page (Chromium's way)
//!   chainunder  the same, below the page, which has a hole there
//!   overlay     the page once; the video's textures handed to DWM with no
//!               copy (Windows 11's composition swapchain API), above it
//!   underlay    the same, below the page
//!
//! `L3PATH`: whose device presents the video: `shared` (Direct3D 11's own,
//! the textures by a shared handle), `on12` (one over Direct3D 12's: a copy
//! loses the chroma) or, for overlay and underlay, `d3d11` (textures of its
//! own, not Direct3D 12's: they show black here).
//!
//! It prints how each picture got to the screen: "scanned out" (the display
//! hardware took it) or "composed by DWM" (drawn once more, by the GPU).
#![allow(non_upper_case_globals)]

use std::time::{Duration, Instant};
use windows::core::{s, w, Interface, Result, PCSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::CompositionSwapchain::*;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D11on12::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const ACCESS: u32 = 3;
const PICTURES: usize = 6;
/// What Direct3D 11 opens a texture of NV12 with, and nothing less; without
/// them one over Direct3D 12 presents, and nothing shows.
const FLAGS: D3D12_RESOURCE_FLAGS = D3D12_RESOURCE_FLAGS(
    D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0 | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS.0,
);
const SHADER: &str = r#"
cbuffer C : register(b0) { float4 rect; };
Texture2D page : register(t0); Texture2D ty : register(t1); Texture2D tuv : register(t2);
SamplerState near : register(s0); SamplerState lin : register(s1);
struct V { float4 p : SV_Position; float2 uv : UV; };
V vs(uint i : SV_VertexID) {
  float2 q = float2(i & 1, i >> 1);
  V v; v.uv = q; v.p = float4(lerp(rect.x, rect.z, q.x), lerp(rect.y, rect.w, q.y), 0, 1); return v;
}
float4 ps_page(V v) : SV_Target { return page.Sample(near, v.uv); }
float4 ps_video(V v) : SV_Target {
  float y = (ty.Sample(lin, v.uv).r - 16.0/255) * 255.0/219;
  float2 c = (tuv.Sample(lin, v.uv).rg - 128.0/255) * 255.0/224;
  return float4(y + 1.5748*c.y, y - 0.1873*c.x - 0.4681*c.y, y + 1.8556*c.x, 1);
}
float4 ps_hole(V v) : SV_Target { return 0; }
"#;

unsafe extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, wp, lp)
}

fn compile(entry: PCSTR, target: PCSTR) -> Vec<u8> {
    unsafe {
        let (mut code, mut err) = (None, None);
        let r = D3DCompile(
            SHADER.as_ptr().cast(),
            SHADER.len(),
            None,
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut err),
        );
        if let Some(e) = err {
            let e: ID3DBlob = e;
            eprintln!(
                "{}",
                String::from_utf8_lossy(std::slice::from_raw_parts(
                    e.GetBufferPointer().cast(),
                    e.GetBufferSize()
                ))
            );
        }
        r.unwrap();
        let c: ID3DBlob = code.unwrap();
        std::slice::from_raw_parts(c.GetBufferPointer().cast::<u8>(), c.GetBufferSize()).to_vec()
    }
}

/// Picture `n`: a gradient with bars that move. NV12, tightly packed.
fn picture(w: usize, h: usize, n: usize) -> Vec<u8> {
    let mut v = vec![0u8; w * h * 3 / 2];
    for y in 0..h {
        for x in 0..w {
            let bar = ((x + n * w / PICTURES / 4) / (w / 24)) & 1;
            v[y * w + x] = (16 + (x * 150 / w) + bar * 60) as u8;
        }
    }
    for y in 0..h / 2 {
        for x in 0..w / 2 {
            let at = w * h + y * w + x * 2;
            v[at] = (60 + y * 2 * 130 / h) as u8;
            v[at + 1] = (190 - x * 2 * 120 / w) as u8;
        }
    }
    v
}

struct D12 {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
}

impl D12 {
    fn wait(&self) -> Result<()> {
        unsafe {
            let fence: ID3D12Fence = self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            self.queue.Signal(&fence, 1)?;
            while fence.GetCompletedValue() < 1 {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        Ok(())
    }

    /// As a decoder's would be: NV12, that Direct3D 11 can open.
    fn texture(&self, w: usize, h: usize, data: &[u8]) -> Result<ID3D12Resource> {
        unsafe {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: w as u64,
                Height: h as u32,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Flags: FLAGS,
                ..Default::default()
            };
            let heap = |t| D3D12_HEAP_PROPERTIES {
                Type: t,
                ..Default::default()
            };
            let mut tex: Option<ID3D12Resource> = None;
            self.device.CreateCommittedResource(
                &heap(D3D12_HEAP_TYPE_DEFAULT),
                D3D12_HEAP_FLAG_SHARED,
                &desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut tex,
            )?;
            let tex = tex.unwrap();
            let mut prints = [D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); 2];
            let mut total = 0;
            self.device.GetCopyableFootprints(
                &desc,
                0,
                2,
                0,
                Some(prints.as_mut_ptr()),
                None,
                None,
                Some(&mut total),
            );
            let bdesc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: total,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..Default::default()
            };
            let mut up: Option<ID3D12Resource> = None;
            self.device.CreateCommittedResource(
                &heap(D3D12_HEAP_TYPE_UPLOAD),
                D3D12_HEAP_FLAG_NONE,
                &bdesc,
                D3D12_RESOURCE_STATE_GENERIC_READ,
                None,
                &mut up,
            )?;
            let up = up.unwrap();
            let mut p = std::ptr::null_mut();
            up.Map(0, None, Some(&mut p))?;
            for (plane, rows, from) in [(0, h, 0), (1, h / 2, w * h)] {
                let f = prints[plane];
                for r in 0..rows {
                    std::ptr::copy_nonoverlapping(
                        data[from + r * w..].as_ptr(),
                        p.cast::<u8>()
                            .add(f.Offset as usize + r * f.Footprint.RowPitch as usize),
                        w,
                    );
                }
            }
            up.Unmap(0, None);
            let alloc: ID3D12CommandAllocator = self
                .device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList =
                self.device
                    .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)?;
            for plane in 0..2u32 {
                let dst = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&tex),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        SubresourceIndex: plane,
                    },
                };
                let src = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&up),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        PlacedFootprint: prints[plane as usize],
                    },
                };
                list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
            }
            // Back to COMMON of itself, as copied into from there.
            list.Close()?;
            self.queue.ExecuteCommandLists(&[Some(list.cast()?)]);
            self.wait()?;
            Ok(tex)
        }
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let (mode, full, vh, fps, secs) = (
        args[1].as_str(),
        args[2] == "full",
        args[3].parse::<usize>().unwrap(),
        args[4].parse::<u32>().unwrap(),
        args[5].parse::<u64>().unwrap(),
    );
    let vw = vh * 16 / 9;
    let path = std::env::var("L3PATH").unwrap_or("shared".into());
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let (x, y, ww, wh) = if full {
            (0, 0, sw, sh)
        } else {
            ((sw - 2560) / 2, (sh - 1440) / 2, 2560, 1440)
        };
        // Where the video is: all of a full screen, or 1080 high in a page.
        let (rx, ry, rw, rh) = if full {
            (0, 0, ww, wh)
        } else {
            (120, 160, 1920, 1080)
        };
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: w!("l3bench"),
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            w!("l3bench"),
            w!("machopo L3 prototype"),
            WS_POPUP,
            x,
            y,
            ww,
            wh,
            None,
            None,
            Some(inst),
            None,
        )?;
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        let factory: IDXGIFactory6 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
        let media: IDXGIFactoryMedia = factory.cast()?;
        let adapter: IDXGIAdapter1 =
            factory.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE)?;
        let output = adapter.EnumOutputs(0)?;
        let (mut d, mut ctx) = (None, None);
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut d),
            None,
            Some(&mut ctx),
        )?;
        let (d, ctx): (ID3D11Device, ID3D11DeviceContext) = (d.unwrap(), ctx.unwrap());

        // The page: text-like noise on white, one texture as large as the window.
        let page: Vec<u32> = (0..(ww * wh) as u32)
            .map(|i| {
                let (px, py) = (i % ww as u32, i / ww as u32);
                if py % 28 < 14 && (px / 3 ^ py / 2).wrapping_mul(2654435761) >> 30 == 0 {
                    0xff303030
                } else {
                    0xfff4f4f4
                }
            })
            .collect();
        let tex = |w: i32,
                   h: i32,
                   f,
                   data: *const std::ffi::c_void,
                   pitch: u32|
         -> Result<ID3D11Texture2D> {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w as u32,
                Height: h as u32,
                MipLevels: 1,
                ArraySize: 1,
                Format: f,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            };
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: data,
                SysMemPitch: pitch,
                SysMemSlicePitch: 0,
            };
            let mut t = None;
            d.CreateTexture2D(&desc, Some(&init), Some(&mut t))?;
            Ok(t.unwrap())
        };
        let srv = |t: &ID3D11Texture2D, f| -> Result<Option<ID3D11ShaderResourceView>> {
            let desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: f,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                    },
                },
            };
            let mut v = None;
            d.CreateShaderResourceView(t, Some(&desc), Some(&mut v))?;
            Ok(v)
        };
        let page_tex = tex(
            ww,
            wh,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            page.as_ptr().cast(),
            ww as u32 * 4,
        )?;
        let page_srv = srv(&page_tex, DXGI_FORMAT_B8G8R8A8_UNORM)?;

        let shader = |e, t| compile(e, t);
        let (mut vs, mut ps_page, mut ps_video, mut ps_hole) = (None, None, None, None);
        d.CreateVertexShader(&shader(s!("vs"), s!("vs_5_0")), None, Some(&mut vs))?;
        d.CreatePixelShader(
            &shader(s!("ps_page"), s!("ps_5_0")),
            None,
            Some(&mut ps_page),
        )?;
        d.CreatePixelShader(
            &shader(s!("ps_video"), s!("ps_5_0")),
            None,
            Some(&mut ps_video),
        )?;
        d.CreatePixelShader(
            &shader(s!("ps_hole"), s!("ps_5_0")),
            None,
            Some(&mut ps_hole),
        )?;
        let sampler = |f| -> Result<Option<ID3D11SamplerState>> {
            let mut o = None;
            d.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: f,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                },
                Some(&mut o),
            )?;
            Ok(o)
        };
        let samplers = [
            sampler(D3D11_FILTER_MIN_MAG_MIP_POINT)?,
            sampler(D3D11_FILTER_MIN_MAG_MIP_LINEAR)?,
        ];
        let cb = |x: i32, y: i32, w: i32, h: i32| -> Result<Option<ID3D11Buffer>> {
            let n = |v: i32, of: i32| v as f32 / of as f32 * 2.0 - 1.0;
            let r = [n(x, ww), -n(y, wh), n(x + w, ww), -n(y + h, wh)];
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: r.as_ptr().cast(),
                ..Default::default()
            };
            let mut b = None;
            d.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: 16,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                Some(&init),
                Some(&mut b),
            )?;
            Ok(b)
        };
        let (cb_all, cb_video) = (cb(0, 0, ww, wh)?, cb(rx, ry, rw, rh)?);

        // The window's own swap chain, as wgpu makes one.
        let content = DCompositionCreateSurfaceHandle(ACCESS, None)?;
        let sc: IDXGISwapChain3 = media
            .CreateSwapChainForCompositionSurfaceHandle(
                &d,
                Some(content),
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: ww as u32,
                    Height: wh as u32,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 3,
                    Scaling: DXGI_SCALING_STRETCH,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                    AlphaMode: if mode == "underlay" || mode == "chainunder" {
                        DXGI_ALPHA_MODE_PREMULTIPLIED
                    } else {
                        DXGI_ALPHA_MODE_IGNORE
                    },
                    ..Default::default()
                },
                None,
            )?
            .cast()?;

        let dcomp: IDCompositionDevice = DCompositionCreateDevice(None)?;
        let target = dcomp.CreateTargetForHwnd(hwnd, true)?;
        let (root, content_visual, video_visual) = (
            dcomp.CreateVisual()?,
            dcomp.CreateVisual()?,
            dcomp.CreateVisual()?,
        );
        content_visual.SetContent(&dcomp.CreateSurfaceFromHandle(content)?)?;
        root.AddVisual(&content_visual, true, None)?;
        target.SetRoot(&root)?;

        let bg = [0.0f32; 4];
        let draw =
            |video: Option<&[Option<ID3D11ShaderResourceView>; 2]>, hole: bool| -> Result<()> {
                let back: ID3D11Texture2D = sc.GetBuffer(0)?;
                let mut rtv = None;
                d.CreateRenderTargetView(&back, None, Some(&mut rtv))?;
                ctx.OMSetRenderTargets(Some(&[rtv.clone()]), None);
                ctx.ClearRenderTargetView(rtv.as_ref().unwrap(), &bg);
                ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    Width: ww as f32,
                    Height: wh as f32,
                    MaxDepth: 1.0,
                    ..Default::default()
                }]));
                ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                ctx.VSSetShader(vs.as_ref(), None);
                ctx.PSSetSamplers(0, Some(&samplers));
                ctx.VSSetConstantBuffers(0, Some(&[cb_all.clone()]));
                ctx.PSSetShaderResources(0, Some(&[page_srv.clone()]));
                ctx.PSSetShader(ps_page.as_ref(), None);
                ctx.Draw(4, 0);
                if video.is_some() || hole {
                    ctx.VSSetConstantBuffers(0, Some(&[cb_video.clone()]));
                    if let Some(v) = video {
                        ctx.PSSetShaderResources(1, Some(v));
                    }
                    ctx.PSSetShader(
                        if hole {
                            ps_hole.as_ref()
                        } else {
                            ps_video.as_ref()
                        },
                        None,
                    );
                    ctx.Draw(4, 0);
                }
                sc.Present(0, DXGI_PRESENT(0)).ok()
            };

        let pictures: Vec<Vec<u8>> = (0..PICTURES).map(|n| picture(vw, vh, n)).collect();
        let mut drawn = Vec::new();
        let mut layer = None;
        let mut chain: Option<IDXGISwapChain3> = None;
        let mut copied: Vec<ID3D11Texture2D> = Vec::new();
        let mut copier: Option<ID3D11DeviceContext> = None;
        let mut flush: Option<ID3D11DeviceContext> = None;
        match mode {
            "composited" => {
                for p in &pictures {
                    let t = tex(
                        vw as i32,
                        vh as i32,
                        DXGI_FORMAT_NV12,
                        p.as_ptr().cast(),
                        vw as u32,
                    )?;
                    drawn.push([
                        srv(&t, DXGI_FORMAT_R8_UNORM)?,
                        srv(&t, DXGI_FORMAT_R8G8_UNORM)?,
                    ]);
                }
            }
            "chain" | "chainunder" => {
                let mut dev: Option<ID3D12Device> = None;
                D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut dev)?;
                let device = dev.unwrap();
                let queue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })?;
                let d12 = D12 { device, queue };
                let mut on: Option<ID3D11Device> = None;
                D3D11On12CreateDevice(
                    &d12.device,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT.0 as u32,
                    None,
                    Some(&[Some(d12.queue.cast()?)]),
                    0,
                    Some(&mut on),
                    None,
                    None,
                )?;
                // The device its swap chain is of: one over Direct3D 12's, or the page's.
                let d = if path == "on12" {
                    on.unwrap()
                } else {
                    d.clone()
                };
                copier = Some(d.GetImmediateContext()?);
                let handle = DCompositionCreateSurfaceHandle(ACCESS, None)?;
                let c: IDXGISwapChain3 = media
                    .CreateSwapChainForCompositionSurfaceHandle(
                        &d,
                        Some(handle),
                        &DXGI_SWAP_CHAIN_DESC1 {
                            Width: vw as u32,
                            Height: vh as u32,
                            Format: DXGI_FORMAT_NV12,
                            SampleDesc: DXGI_SAMPLE_DESC {
                                Count: 1,
                                Quality: 0,
                            },
                            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                            BufferCount: 2,
                            Scaling: DXGI_SCALING_STRETCH,
                            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                            Flags: (DXGI_SWAP_CHAIN_FLAG_YUV_VIDEO.0
                                | DXGI_SWAP_CHAIN_FLAG_FULLSCREEN_VIDEO.0)
                                as u32,
                            ..Default::default()
                        },
                        None,
                    )?
                    .cast()?;
                c.SetColorSpace1(DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709)?;
                for p in &pictures {
                    if path == "on12" {
                        let t = d12.texture(vw, vh, p)?;
                        let mut w: Option<ID3D11Texture2D> = None;
                        d.cast::<ID3D11On12Device>()?.CreateWrappedResource(
                            &t,
                            &D3D11_RESOURCE_FLAGS {
                                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                                ..Default::default()
                            },
                            D3D12_RESOURCE_STATE_COMMON,
                            D3D12_RESOURCE_STATE_COMMON,
                            &mut w,
                        )?;
                        copied.push(w.unwrap());
                    } else {
                        let t = d12.texture(vw, vh, p)?;
                        copied.push(
                            d.cast::<ID3D11Device1>()?.OpenSharedResource1(
                                d12.device
                                    .CreateSharedHandle(&t, None, GENERIC_ALL.0, None)?,
                            )?,
                        );
                    }
                }
                video_visual.SetContent(&dcomp.CreateSurfaceFromHandle(handle)?)?;
                let t = dcomp.CreateMatrixTransform()?;
                t.SetMatrix(&placed(
                    rw as f32 / vw as f32,
                    rh as f32 / vh as f32,
                    rx as f32,
                    ry as f32,
                ))?;
                video_visual.SetTransform(&t)?;
                video_visual
                    .SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR)?;
                root.AddVisual(&video_visual, mode == "chain", &content_visual)?;
                chain = Some(c);
            }
            "overlay" | "underlay" => {
                let mut dev: Option<ID3D12Device> = None;
                D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut dev)?;
                let device = dev.unwrap();
                let queue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })?;
                let d12 = D12 { device, queue };
                let mut on12: Option<ID3D11Device> = None;
                D3D11On12CreateDevice(
                    &d12.device,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT.0 as u32,
                    None,
                    Some(&[Some(d12.queue.cast()?)]),
                    0,
                    Some(&mut on12),
                    None,
                    None,
                )?;
                let on12: ID3D11On12Device = on12.unwrap().cast()?;
                let mut own: Option<ID3D11Device> = None;
                D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT
                        | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut own),
                    None,
                    None,
                )?;
                let own = own.unwrap();
                let presenting: windows::core::IUnknown = if path == "on12" {
                    on12.cast()?
                } else {
                    own.cast()?
                };
                let f: IPresentationFactory = CreatePresentationFactory(&presenting)?;
                let manager = f.CreatePresentationManager()?;
                let handle = DCompositionCreateSurfaceHandle(ACCESS, None)?;
                let surface = manager.CreatePresentationSurface(handle)?;
                surface.SetTag(7);
                surface.SetAlphaMode(DXGI_ALPHA_MODE_IGNORE)?;
                surface.SetColorSpace(DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709)?;
                surface.SetSourceRect(&RECT {
                    left: 0,
                    top: 0,
                    right: vw as i32,
                    bottom: vh as i32,
                })?;
                manager.EnablePresentStatisticsKind(PresentStatisticsKind_PresentStatus, 1)?;
                manager.EnablePresentStatisticsKind(PresentStatisticsKind_CompositionFrame, 1)?;
                manager
                    .EnablePresentStatisticsKind(PresentStatisticsKind_IndependentFlipFrame, 1)?;
                let mut buffers = Vec::new();
                for p in &pictures {
                    let t = d12.texture(vw, vh, p)?;
                    let mut wrapped: Option<ID3D11Texture2D> = None;
                    let shared = (D3D11_RESOURCE_MISC_SHARED.0
                        | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0)
                        as u32;
                    match path.as_str() {
                        // Direct3D 12's texture, wrapped, on its own device.
                        "on12" => on12.CreateWrappedResource(
                            &t,
                            &D3D11_RESOURCE_FLAGS {
                                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                                MiscFlags: shared,
                                ..Default::default()
                            },
                            D3D12_RESOURCE_STATE_COMMON,
                            D3D12_RESOURCE_STATE_COMMON,
                            &mut wrapped,
                        )?,
                        // Direct3D 12's texture, shared with a device of Direct3D 11.
                        "shared" => {
                            wrapped = Some(
                                own.cast::<ID3D11Device1>()?.OpenSharedResource1(
                                    d12.device
                                        .CreateSharedHandle(&t, None, GENERIC_ALL.0, None)?,
                                )?,
                            )
                        }
                        // Direct3D 11's own.
                        _ => {
                            let init = D3D11_SUBRESOURCE_DATA {
                                pSysMem: p.as_ptr().cast(),
                                SysMemPitch: vw as u32,
                                SysMemSlicePitch: 0,
                            };
                            own.CreateTexture2D(
                                &D3D11_TEXTURE2D_DESC {
                                    Width: vw as u32,
                                    Height: vh as u32,
                                    MipLevels: 1,
                                    ArraySize: 1,
                                    Format: DXGI_FORMAT_NV12,
                                    SampleDesc: DXGI_SAMPLE_DESC {
                                        Count: 1,
                                        Quality: 0,
                                    },
                                    Usage: D3D11_USAGE_DEFAULT,
                                    BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                                    CPUAccessFlags: 0,
                                    MiscFlags: shared,
                                },
                                Some(&init),
                                Some(&mut wrapped),
                            )?;
                        }
                    }
                    let t = wrapped.unwrap();
                    buffers.push(manager.AddBufferFromResource(&t)?);
                }
                video_visual.SetContent(&dcomp.CreateSurfaceFromHandle(handle)?)?;
                let t = dcomp.CreateMatrixTransform()?;
                t.SetMatrix(&placed(
                    rw as f32 / vw as f32,
                    rh as f32 / vh as f32,
                    rx as f32,
                    ry as f32,
                ))?;
                video_visual.SetTransform(&t)?;
                video_visual
                    .SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR)?;
                root.AddVisual(&video_visual, mode == "overlay", &content_visual)?;
                if path == "on12" {
                    // It keeps what the present waits for till it is flushed.
                    flush = Some(on12.cast::<ID3D11Device>()?.GetImmediateContext()?);
                }
                layer = Some((manager, surface, buffers, (d12, on12, own)));
            }
            _ => {}
        }
        dcomp.Commit()?;
        if mode != "composited" {
            draw(None, mode.ends_with("under") || mode == "underlay")?;
        }

        let every = (60 / fps).max(1) as u64;
        let (mut tick, mut n, mut busy) = (0u64, 0usize, 0u64);
        let mut kinds = std::collections::BTreeMap::<String, u64>::new();
        let mut cpu = Duration::ZERO;
        let began = Instant::now();
        while began.elapsed() < Duration::from_secs(secs) {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            output.WaitForVBlank()?;
            tick += 1;
            if tick % every != 0 {
                continue;
            }
            let at = Instant::now();
            if !drawn.is_empty() || chain.is_some() {
                if let Some(c) = &chain {
                    let back: ID3D11Texture2D = c.GetBuffer(0)?;
                    copier
                        .as_ref()
                        .unwrap()
                        .CopyResource(&back, &copied[n % PICTURES]);
                    c.Present(0, DXGI_PRESENT(0)).ok()?;
                } else {
                    draw(Some(&drawn[n % PICTURES]), false)?;
                }
                n += 1;
                let m: IDXGISwapChainMedia = chain.as_ref().unwrap_or(&sc).cast()?;
                let mut st = DXGI_FRAME_STATISTICS_MEDIA::default();
                if m.GetFrameStatisticsMedia(&mut st).is_ok() {
                    let k = match st.CompositionMode {
                        DXGI_FRAME_PRESENTATION_MODE_COMPOSED => "composed by DWM",
                        DXGI_FRAME_PRESENTATION_MODE_OVERLAY => "scanned out",
                        DXGI_FRAME_PRESENTATION_MODE_NONE => "none",
                        _ => "composition failure",
                    };
                    *kinds.entry(k.into()).or_default() += 1;
                }
            } else if let Some((manager, surface, buffers, _)) = &layer {
                let b = &buffers[n % PICTURES];
                if b.IsAvailable()? == 0 {
                    busy += 1;
                } else {
                    surface.SetBuffer(b)?;
                    manager.Present()?;
                    if let Some(c) = &flush {
                        c.Flush();
                    }
                    n += 1;
                }
                let ready = manager.GetPresentStatisticsAvailableEvent()?;
                let _ = WaitForSingleObject(ready, 0);
                while let Ok(st) = manager.GetNextPresentStatistics() {
                    let k = st.GetKind();
                    if k == PresentStatisticsKind_CompositionFrame {
                        let c: ICompositionFramePresentStatistics = st.cast()?;
                        let (mut count, mut array) = (0, std::ptr::null_mut());
                        c.GetDisplayInstanceArray(&mut count, &mut array);
                        for i in 0..count as usize {
                            let k = match (*array.add(i)).instanceKind {
                                CompositionFrameInstanceKind_ComposedOnScreen => "composed by DWM",
                                CompositionFrameInstanceKind_ScanoutOnScreen => "scanned out",
                                _ => "composed to an intermediate",
                            };
                            *kinds.entry(k.into()).or_default() += 1;
                        }
                    } else if k == PresentStatisticsKind_IndependentFlipFrame {
                        *kinds.entry("independent flip".into()).or_default() += 1;
                    } else if let Ok(p) = st.cast::<IPresentStatusPresentStatistics>() {
                        if p.GetPresentStatus() != PresentStatus_Queued {
                            *kinds.entry("not shown".into()).or_default() += 1;
                        }
                    }
                }
                let _ = CloseHandle(ready);
            }
            cpu += at.elapsed();
        }
        println!("{mode} presented {n} in {:.1} s, buffer busy {busy}, {:.0} us each on the CPU; {kinds:?}",
            began.elapsed().as_secs_f32(), cpu.as_micros() as f64 / n.max(1) as f64);
        DestroyWindow(hwnd)?;
    }
    Ok(())
}

fn placed(sx: f32, sy: f32, x: f32, y: f32) -> windows_numerics::Matrix3x2 {
    windows_numerics::Matrix3x2 {
        M11: sx,
        M12: 0.0,
        M21: 0.0,
        M22: sy,
        M31: x,
        M32: y,
    }
}
