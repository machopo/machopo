//! PROTOTYPE (not merged): what Direct3D 12 still does in a process under
//! sunaba's policy, on this machine's GPU or on WARP. Not machopo: a device,
//! pipelines, swap chains on composition surfaces the parent hands over, as
//! machopo's GPU process has them, before and after the process lowers itself.
//!
//!     cargo run --release -- <policy> <when> <adapter>
//!
//! policy: none, ac-signed (a renderer's, with win32k), ac (and DLLs Microsoft
//! didn't sign), ac-nowin32k. when: late (lowered once drawing), early (before
//! the device), thread (all on another thread), thread-token (on another thread,
//! which is given the first one's token and lowers the process). adapter: gpu, warp. MODULES=1 lists
//! what is loaded.
use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::*;
use windows::core::{s, w};

fn surface() -> OwnedHandle {
    type F = unsafe extern "system" fn(u32, *const c_void, *mut HANDLE) -> i32;
    unsafe {
        let m = LoadLibraryW(w!("dcomp.dll")).unwrap();
        let f: F =
            std::mem::transmute(GetProcAddress(m, s!("DCompositionCreateSurfaceHandle")).unwrap());
        let mut h = HANDLE::default();
        assert_eq!(f(3, std::ptr::null(), &mut h), 0);
        SetHandleInformation(h, 1, HANDLE_FLAG_INHERIT).unwrap();
        OwnedHandle::from_raw_handle(h.0)
    }
}

fn step<T>(
    what: &str,
    f: impl FnOnce() -> Result<T, String> + std::panic::UnwindSafe,
) -> Option<T> {
    let t = Instant::now();
    let r = std::panic::catch_unwind(f).unwrap_or_else(|_| Err("panicked".into()));
    match r {
        Ok(v) => {
            println!("  ok   {what} ({} ms)", t.elapsed().as_millis());
            Some(v)
        }
        Err(e) => {
            println!(
                "  FAIL {what}: {}",
                e.chars().take(300).collect::<String>().replace('\n', " ")
            );
            None
        }
    }
}

struct Gpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

fn gpu(warp: bool) -> Result<Gpu, String> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::DX12,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::DX12));
    let adapter = adapters
        .into_iter()
        .find(|a| (a.get_info().device_type == wgpu::DeviceType::Cpu) == warp)
        .ok_or("no such adapter")?;
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .map_err(|e| e.to_string())?;
    println!("       {}", adapter.get_info().name);
    Ok(Gpu {
        instance,
        adapter,
        device,
        queue,
    })
}

/// A pipeline compiled now (the shader is new each time), drawn and read back.
fn draw(g: &Gpu, n: u32) -> Result<(), String> {
    let src = format!("@vertex fn v(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {{ let p = array(vec2f(-1.,-1.),vec2f(3.,-1.),vec2f(-1.,3.)); return vec4f(p[i], 0., 1.); }}
        @fragment fn f(@builtin(position) p: vec4f) -> @location(0) vec4f {{ var x = 0.; for (var i = 0u; i < {n}u; i++) {{ x += sin(p.x * f32(i)); }} return vec4f(0., 1., step(1e9, x), 1.); }}");
    let m = g.device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(src.into()),
    });
    let p = g
        .device
        .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState {
                module: &m,
                entry_point: None,
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &m,
                entry_point: None,
                compilation_options: Default::default(),
                targets: &[Some(wgpu::TextureFormat::Rgba8Unorm.into())],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
    let size = wgpu::Extent3d {
        width: 64,
        height: 64,
        depth_or_array_layers: 1,
    };
    let t = g.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let b = g.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 256 * 64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut e = g.device.create_command_encoder(&Default::default());
    {
        let v = t.create_view(&Default::default());
        let mut r = e.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &v,
                depth_slice: None,
                resolve_target: None,
                ops: Default::default(),
            })],
            ..Default::default()
        });
        r.set_pipeline(&p);
        r.draw(0..3, 0..1);
    }
    e.copy_texture_to_buffer(
        t.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &b,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: None,
            },
        },
        size,
    );
    g.queue.submit([e.finish()]);
    b.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
    g.device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| e.to_string())?;
    let px: Vec<u8> = b.get_mapped_range(..).unwrap()[..4].to_vec();
    if px == [0, 255, 0, 255] {
        Ok(())
    } else {
        Err(format!("{px:?}"))
    }
}

fn present(g: &Gpu, s: &wgpu::Surface<'static>, w: u32, h: u32) -> Result<(), String> {
    let c = s.get_default_config(&g.adapter, w, h).ok_or("no config")?;
    s.configure(&g.device, &c);
    for _ in 0..20 {
        let f = match s.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f)
            | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            _ => return Err("no texture".into()),
        };
        let v = f.texture.create_view(&Default::default());
        let mut e = g.device.create_command_encoder(&Default::default());
        drop(e.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &v,
                depth_slice: None,
                resolve_target: None,
                ops: Default::default(),
            })],
            ..Default::default()
        }));
        g.queue.submit([e.finish()]);
        g.queue.present(f);
    }
    g.device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn on(g: &Gpu, h: usize) -> Result<wgpu::Surface<'static>, String> {
    unsafe {
        g.instance
            .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::SurfaceHandle(
                std::ptr::with_exposed_provenance_mut(h),
            ))
    }
    .map_err(|e| e.to_string())
}

fn clock() -> Result<(), String> {
    type F = unsafe extern "system" fn(u32, *const HANDLE, u32) -> u32;
    unsafe {
        let m = LoadLibraryW(w!("dcomp.dll")).map_err(|e| e.to_string())?;
        let f: F = std::mem::transmute(
            GetProcAddress(m, s!("DCompositionWaitForCompositorClock")).ok_or("none")?,
        );
        let mut got = vec![];
        for _ in 0..5 {
            got.push(f(0, std::ptr::null(), 100));
        }
        if got.iter().all(|c| *c == 0) {
            Ok(())
        } else {
            Err(format!("{got:?}"))
        }
    }
}

/// What is loaded: the DLLs' paths.
fn modules() -> Vec<String> {
    #[link(name = "kernel32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn K32EnumProcessModules(p: isize, m: *mut isize, len: u32, needed: *mut u32) -> i32;
        fn GetModuleFileNameW(m: isize, name: *mut u16, len: u32) -> u32;
    }
    let (mut m, mut n) = (vec![0isize; 512], 0u32);
    unsafe { K32EnumProcessModules(-1, m.as_mut_ptr(), 4096, &mut n) };
    let mut out: Vec<String> = m[..n as usize / 8]
        .iter()
        .map(|m| {
            let mut b = [0u16; 512];
            let l = unsafe { GetModuleFileNameW(*m, b.as_mut_ptr(), 512) };
            String::from_utf16_lossy(&b[..l as usize])
        })
        .collect();
    out.sort();
    out
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateFileMappingW(
        f: isize,
        a: *const c_void,
        prot: u32,
        hi: u32,
        lo: u32,
        name: *const u16,
    ) -> isize;
    #[link_name = "DuplicateHandle"]
    fn Dup(
        sp: isize,
        s: isize,
        tp: isize,
        t: *mut isize,
        access: u32,
        inherit: i32,
        options: u32,
    ) -> i32;
    #[link_name = "GetProcessId"]
    fn IdOf(p: isize) -> u32;
}
/// A section made here put in the process `peer`; and what `PROCESS_DUP_HANDLE` alone gives of it.
fn dup_into(peer: isize) -> Result<(), String> {
    let e = || std::io::Error::last_os_error().to_string();
    let s = unsafe { CreateFileMappingW(-1, std::ptr::null(), 4, 0, 65536, std::ptr::null()) };
    if s == 0 {
        return Err(format!("no section: {}", e()));
    }
    let mut there = 0;
    if unsafe { Dup(-1, s, peer, &mut there, 0, 0, 2) } == 0 {
        return Err(format!("not put there: {}", e()));
    }
    let mut full = 0;
    let all = unsafe { Dup(peer, -1, -1, &mut full, 0, 0, 2) };
    println!(
        "       a section is {there:#x} there; its pseudo-handle taken back: {} (process {})",
        if all != 0 {
            "a full handle of it"
        } else {
            "refused"
        },
        unsafe { IdOf(full) }
    );
    Ok(())
}

type Lower = Box<dyn FnOnce() -> Result<(), sunaba::windows::Error>>;

/// The process started under the policy: everything on its first thread, or
/// on another, which is given the first's token or isn't.
fn child(args: Vec<String>) {
    use sunaba::windows::{InitialToken, lower};
    let token = match args[0].as_str() {
        "thread-token" => Some(InitialToken::take().unwrap().expect("handed over")),
        "thread" => None,
        _ => return work(args, Box::new(lower)),
    };
    std::thread::spawn(move || {
        let lower: Lower = match token {
            Some(token) => {
                let here = token.give_to_this_thread().unwrap();
                Box::new(move || here.lower())
            }
            None => Box::new(lower),
        };
        work(args, lower);
    })
    .join()
    .unwrap();
}

fn work(args: Vec<String>, lower: Lower) {
    let mut lower = Some(std::panic::AssertUnwindSafe(lower));
    let (when, warp, a, b) = (
        args[0].as_str(),
        args[1] == "warp",
        args[2].parse::<usize>().unwrap(),
        args[3].parse::<usize>().unwrap(),
    );
    let started = Instant::now();
    if when == "early" {
        let lower = lower.take().unwrap();
        step("lower, before anything", || {
            { lower }.0().map_err(|e| e.to_string())
        });
    }
    let g = step("device", || gpu(warp));
    let mut kept = None;
    if let Some(g) = &g {
        let g = std::panic::AssertUnwindSafe(g);
        step("a pipeline, drawn, read back", || draw(&g, 3));
        kept = step("a swap chain on the handle, 20 presents", || {
            let s = on(&g, a)?;
            present(&g, &s, 300, 200)?;
            Ok(s)
        });
        if when != "early" {
            let lower = lower.take().unwrap();
            step("lower, once drawing", || {
                { lower }.0().map_err(|e| e.to_string())
            });
        }
        step("another pipeline", || draw(&g, 5));
        if let Some(s) = &kept {
            let s = std::panic::AssertUnwindSafe(s);
            step("resized, 20 presents", || present(&g, &s, 700, 500));
        }
        step("a second swap chain", || {
            let s = on(&g, b)?;
            present(&g, &s, 100, 100)
        });
    }
    step("another device in this process", || {
        let g = gpu(warp)?;
        draw(&g, 7)
    });
    step("the compositor's clock", clock);
    let peer: isize = args[4].parse().unwrap();
    step("a section put in another process by its handle", || {
        dup_into(peer)
    });
    let own = std::env::current_exe().unwrap().with_extension("d");
    for (what, f) in [
        ("the system's win.ini", "C:\\Windows\\win.ini".into()),
        ("a file beside this program", own),
    ] {
        println!(
            "  {} read {what}",
            if std::fs::read(f).is_ok() {
                "CAN "
            } else {
                "can't"
            }
        );
    }
    let temp = std::env::temp_dir().join("machopo-gpu-sandbox-probe");
    println!(
        "  {} write to the user's temporary directory",
        if std::fs::write(&temp, "x").is_ok() {
            "CAN "
        } else {
            "can't"
        }
    );
    drop(std::fs::remove_file(&temp));
    if std::env::var_os("MODULES").is_some() {
        for m in modules() {
            println!("  MOD {m}");
        }
    }
    println!("  over in {} ms", started.elapsed().as_millis());
    drop(kept);
    use std::io::Write;
    std::io::stdout().flush().unwrap();
    unsafe {
        windows::Win32::System::Threading::TerminateProcess(
            windows::Win32::System::Threading::GetCurrentProcess(),
            0,
        )
        .unwrap()
    };
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args[0] == "child" {
        return child(args[1..].to_vec());
    }
    let (policy, when, adapter) = (args[0].as_str(), args[1].as_str(), args[2].as_str());
    let (a, b) = (surface(), surface());
    let mut c = sunaba::windows::Command::new(std::env::current_exe().unwrap());
    c.arg("child").arg(when).arg(adapter);
    for h in [&a, &b] {
        c.arg((h.as_raw_handle() as usize).to_string());
        c.inherit(unsafe { BorrowedHandle::borrow_raw(h.as_raw_handle()) });
    }
    let mut me = 0isize;
    // This process, with PROCESS_DUP_HANDLE alone, inheritable.
    assert_ne!(unsafe { Dup(-1, -1, -1, &mut me, 0x40, 1, 0) }, 0);
    c.arg(me.to_string());
    c.inherit(unsafe {
        BorrowedHandle::borrow_raw(std::ptr::with_exposed_provenance_mut(me as usize))
    });
    let mut p = sunaba::windows::Policy::new(format!("windows-gpu-sandbox.{}", std::process::id()));
    match policy {
        "none" => {}
        "ac" => {
            p.allow_win32k().allow_third_party_modules();
        }
        "ac-signed" => {
            p.allow_win32k();
        }
        "ac-nowin32k" => {
            p.allow_third_party_modules();
        }
        _ => panic!("which policy?"),
    }
    if when == "thread-token" {
        p.hand_over_initial_token();
    }
    println!("== {policy} {when} {adapter}");
    use std::io::Write;
    std::io::stdout().flush().unwrap();
    let mut child = c.spawn((policy != "none").then_some(&p)).unwrap();
    let t = Instant::now();
    loop {
        if let Some(s) = child.try_wait().unwrap() {
            println!("  exit {s}");
            break;
        }
        if t.elapsed().as_secs() > 40 {
            println!("  HUNG");
            child.kill().unwrap();
            child.wait().unwrap();
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
