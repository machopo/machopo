//! PROTOTYPE (not merged): the window and its tree here; the video's pictures, on Direct3D 12, and
//! the swap chain of NV12 they are copied into, on Direct3D 11, in a child
//! under the policy of machopo's GPU process, as the parts of it would be.
//!
//!     sandbox <none|sandbox> <before|after>
//!
//! before, after: when the device of Direct3D 11 is made, of the child lowering
//! itself.
use std::ffi::c_void;
use std::os::windows::io::BorrowedHandle;
use std::time::{Duration, Instant};
use windows::core::{w, Interface, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const ONE: DXGI_SAMPLE_DESC = DXGI_SAMPLE_DESC {
    Count: 1,
    Quality: 0,
};

fn step<T>(what: &str, f: impl FnOnce() -> Result<T>) -> Option<T> {
    let t = Instant::now();
    let r = f();
    match &r {
        Ok(_) => println!("  ok   {what} ({:.1} ms)", t.elapsed().as_secs_f32() * 1e3),
        Err(e) => println!("  FAIL {what}: {:#010x} {}", e.code().0, e.message().trim()),
    }
    r.ok()
}

fn d3d11(adapter: &IDXGIAdapter1) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut d, mut c) = (None, None);
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut d),
            None,
            Some(&mut c),
        )?;
    }
    Ok((d.unwrap(), c.unwrap()))
}

fn adapter() -> Result<(IDXGIFactory6, IDXGIAdapter1)> {
    unsafe {
        let f: IDXGIFactory6 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
        let a = f.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE)?;
        Ok((f, a))
    }
}

fn swap_chain(
    f: &IDXGIFactory6,
    d: &ID3D11Device,
    h: HANDLE,
    (w, hh): (u32, u32),
    format: DXGI_FORMAT,
    flags: i32,
) -> Result<IDXGISwapChain3> {
    unsafe {
        f.cast::<IDXGIFactoryMedia>()?
            .CreateSwapChainForCompositionSurfaceHandle(
                d,
                Some(h),
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: w,
                    Height: hh,
                    Format: format,
                    SampleDesc: ONE,
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 2,
                    Scaling: DXGI_SCALING_STRETCH,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                    AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                    Flags: flags as u32,
                    ..Default::default()
                },
                None,
            )?
            .cast()
    }
}

/// What the GPU process would do.
fn child(sandboxed: bool, before: bool, handle: HANDLE) -> Result<()> {
    let (factory, adapter) = step("adapter", adapter).unwrap();
    let mut d12: Option<ID3D12Device> = None;
    step("Direct3D 12 device", || unsafe {
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut d12)
    });
    let d12 = d12.unwrap();
    let early = if before {
        step("Direct3D 11 device", || d3d11(&adapter))
    } else {
        None
    };
    if sandboxed {
        println!(
            "  lowered: {:?}",
            sunaba::windows::lower().map_err(|e| e.to_string())
        );
    }
    let Some((d, ctx)) =
        early.or_else(|| step("Direct3D 11 device, once lowered", || d3d11(&adapter)))
    else {
        return Ok(());
    };
    unsafe {
        let queue: ID3D12CommandQueue = d12.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            ..Default::default()
        })?;
        let (w, h) = (1920usize, 1080usize);
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: w as u64,
            Height: h as u32,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: ONE,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
                | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
            ..Default::default()
        };
        let mut tex: Option<ID3D12Resource> = None;
        step("a picture's texture, shared", || {
            d12.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_SHARED,
                &desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut tex,
            )
        });
        let tex = tex.unwrap();
        // Filled: luma 180, chroma of an orange.
        let mut prints = [D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); 2];
        let mut total = 0;
        d12.GetCopyableFootprints(
            &desc,
            0,
            2,
            0,
            Some(prints.as_mut_ptr()),
            None,
            None,
            Some(&mut total),
        );
        let mut up: Option<ID3D12Resource> = None;
        d12.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_UPLOAD,
                ..Default::default()
            },
            D3D12_HEAP_FLAG_NONE,
            &D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: total,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: ONE,
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..Default::default()
            },
            D3D12_RESOURCE_STATE_GENERIC_READ,
            None,
            &mut up,
        )?;
        let up = up.unwrap();
        let mut p: *mut c_void = std::ptr::null_mut();
        up.Map(0, None, Some(&mut p))?;
        let bytes = std::slice::from_raw_parts_mut(p.cast::<u8>(), total as usize);
        let split = prints[1].Offset as usize;
        bytes[..split].fill(180);
        for c in bytes[split..].chunks_exact_mut(2) {
            c.copy_from_slice(&[80, 170]);
        }
        up.Unmap(0, None);
        let alloc: ID3D12CommandAllocator =
            d12.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
        let list: ID3D12GraphicsCommandList =
            d12.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)?;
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
        list.Close()?;
        queue.ExecuteCommandLists(&[Some(list.cast()?)]);
        let fence: ID3D12Fence = d12.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        queue.Signal(&fence, 1)?;
        while fence.GetCompletedValue() < 1 {
            std::thread::sleep(Duration::from_millis(1));
        }

        let Some(shared) = step("its handle", || {
            d12.CreateSharedHandle(&tex, None, GENERIC_ALL.0, None)
        }) else {
            return Ok(());
        };
        let Some(opened) = step("opened by Direct3D 11", || {
            d.cast::<ID3D11Device1>()?
                .OpenSharedResource1::<ID3D11Texture2D>(shared)
        }) else {
            return Ok(());
        };
        let yuv = DXGI_SWAP_CHAIN_FLAG_YUV_VIDEO.0 | DXGI_SWAP_CHAIN_FLAG_FULLSCREEN_VIDEO.0;
        let Some(sc) = step("swap chain of NV12 on the window's surface", || {
            swap_chain(
                &factory,
                &d,
                handle,
                (w as u32, h as u32),
                DXGI_FORMAT_NV12,
                yuv,
            )
        }) else {
            return Ok(());
        };
        step("its color space", || {
            sc.SetColorSpace1(DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709)
        });
        let mut kinds = std::collections::BTreeMap::<i32, u32>::new();
        step("180 copied and presented", || {
            for _ in 0..180 {
                ctx.CopyResource(&sc.GetBuffer::<ID3D11Texture2D>(0)?, &opened);
                sc.Present(1, DXGI_PRESENT(0)).ok()?;
                let mut st = DXGI_FRAME_STATISTICS_MEDIA::default();
                if sc
                    .cast::<IDXGISwapChainMedia>()?
                    .GetFrameStatisticsMedia(&mut st)
                    .is_ok()
                {
                    *kinds.entry(st.CompositionMode.0).or_default() += 1;
                }
            }
            Ok(())
        });
        println!("       composed (0), scanned out (1), none (2): {kinds:?}");
    }
    Ok(())
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, wp, lp)
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args[0] == "child" {
        let r = child(
            args[1] == "sandbox",
            args[2] == "before",
            HANDLE(std::ptr::with_exposed_provenance_mut(
                args[3].parse().unwrap(),
            )),
        );
        println!("  child: {r:?}");
        use std::io::Write;
        let _ = std::io::stdout().flush();
        std::process::exit(0);
    }
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: w!("l3sandbox"),
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            w!("l3sandbox"),
            w!("machopo L3 prototype"),
            WS_POPUP,
            640,
            360,
            2560,
            1440,
            None,
            None,
            Some(inst),
            None,
        )?;
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let (factory, a) = adapter()?;
        let (d, ctx) = d3d11(&a)?;
        let (page, video) = (
            DCompositionCreateSurfaceHandle(3, None)?,
            DCompositionCreateSurfaceHandle(3, None)?,
        );
        SetHandleInformation(video, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT)?;
        let sc = swap_chain(
            &factory,
            &d,
            page,
            (2560, 1440),
            DXGI_FORMAT_B8G8R8A8_UNORM,
            0,
        )?;
        let mut rtv = None;
        d.CreateRenderTargetView(&sc.GetBuffer::<ID3D11Texture2D>(0)?, None, Some(&mut rtv))?;
        ctx.ClearRenderTargetView(rtv.as_ref().unwrap(), &[0.9, 0.9, 0.95, 1.0]);
        sc.Present(0, DXGI_PRESENT(0)).ok()?;
        let dcomp: IDCompositionDevice = DCompositionCreateDevice(None)?;
        let target = dcomp.CreateTargetForHwnd(hwnd, true)?;
        let (root, pv, vv) = (
            dcomp.CreateVisual()?,
            dcomp.CreateVisual()?,
            dcomp.CreateVisual()?,
        );
        pv.SetContent(&dcomp.CreateSurfaceFromHandle(page)?)?;
        vv.SetContent(&dcomp.CreateSurfaceFromHandle(video)?)?;
        vv.SetOffsetX2(120.0)?;
        vv.SetOffsetY2(160.0)?;
        root.AddVisual(&pv, true, None)?;
        root.AddVisual(&vv, true, &pv)?;
        target.SetRoot(&root)?;
        dcomp.Commit()?;

        println!("== {} , Direct3D 11 made {} lowering", args[0], args[1]);
        use std::io::Write;
        let _ = std::io::stdout().flush();
        let mut c = sunaba::windows::Command::new(std::env::current_exe().unwrap());
        c.arg("child")
            .arg(&args[0])
            .arg(&args[1])
            .arg((video.0 as usize).to_string());
        c.inherit(BorrowedHandle::borrow_raw(video.0));
        let mut p = sunaba::windows::Policy::new(format!("l3sandbox.{}", std::process::id()));
        p.allow_win32k();
        let mut child = c.spawn((args[0] == "sandbox").then_some(&p)).unwrap();
        let t = Instant::now();
        loop {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            if let Some(s) = child.try_wait().unwrap() {
                println!("  exit {s}");
                break;
            }
            if t.elapsed().as_secs() > 15 {
                println!("  HUNG");
                child.kill().unwrap();
                child.wait().unwrap();
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        DestroyWindow(hwnd)?;
    }
    Ok(())
}
