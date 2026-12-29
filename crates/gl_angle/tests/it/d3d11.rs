//! Textures of Direct3D 11's that another made: what is drawn to one is in it, once its
//! fence says so.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gl_angle::{Current, Display, Error, Gpu, WebGl, gl};
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HMODULE};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{BOOL, IUnknown, Interface, PCWSTR};

use crate::angle::{SIDE, picture, program, read, triangle, with_angle};

/// Longer than it takes on a machine as busy as it gets.
const TIMEOUT: Duration = Duration::from_secs(30);

/// A device that ANGLE knows nothing of, by the GPU or, where there is none, WARP.
fn device() -> ID3D11Device {
    let made = [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP].map(|by| {
        let mut device = None;
        // SAFETY: `device` is a place for the one that is made.
        let made = unsafe {
            D3D11CreateDevice(
                None,
                by,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&raw mut device),
                None,
                None,
            )
        };
        made.ok().and(device)
    });
    made.into_iter().flatten().next().unwrap()
}

/// A texture of `device`'s as `change` has it, which would be one to draw to, filled with
/// what another program may have left there.
fn texture(
    device: &ID3D11Device,
    change: impl FnOnce(&mut D3D11_TEXTURE2D_DESC),
) -> ID3D11Texture2D {
    let mut desc = D3D11_TEXTURE2D_DESC {
        Width: SIDE as u32,
        Height: SIDE as u32,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    change(&mut desc);
    let is_filled = desc.SampleDesc.Count == 1;
    // As large as any that is made here.
    let pixels = vec![0x5a_u8; SIDE as usize * SIDE as usize * 16];
    let of = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixels.as_ptr().cast(),
        SysMemPitch: SIDE as u32 * 16,
        SysMemSlicePitch: 0,
    };
    let all = vec![of; (desc.MipLevels * desc.ArraySize) as usize];
    let mut texture = None;
    // SAFETY: each level of each picture has rows as long, and as many, as the largest.
    unsafe {
        let filled = is_filled.then_some(all.as_ptr());
        device.CreateTexture2D(&raw const desc, filled, Some(&raw mut texture))
    }
    .unwrap();
    texture.unwrap()
}

/// Has all of `texture` be of `color`, as anyone but ANGLE would.
fn fill(device: &ID3D11Device, texture: &ID3D11Texture2D, color: [u8; 4]) {
    let mut whole = None;
    // SAFETY: the texture is of the device, whose immediate context is this thread's to use.
    // `whole` is a place for the view that is made.
    unsafe {
        device
            .CreateRenderTargetView(texture, None, Some(&raw mut whole))
            .unwrap();
        let color = color.map(|part| f32::from(part) / 255.0);
        let context = device.GetImmediateContext().unwrap();
        context.ClearRenderTargetView(&whole.unwrap(), &color);
    }
}

fn fence(device: &ID3D11Device) -> ID3D11Fence {
    let mut fence = None;
    // SAFETY: `fence` is a place for the one that is made.
    unsafe {
        let device: ID3D11Device5 = device.cast().unwrap();
        device.CreateFence(0, D3D11_FENCE_FLAG_NONE, &raw mut fence)
    }
    .unwrap();
    fence.unwrap()
}

/// One fence, as `its` device has it and as `another` on the same GPU does.
fn shared_fence(its: &ID3D11Device, another: &ID3D11Device) -> (ID3D11Fence, ID3D11Fence) {
    let (mut fence, mut anothers) = (None::<ID3D11Fence>, None);
    // SAFETY: each is a place for the one that is made. The handle is closed once it is
    // opened.
    unsafe {
        let its: ID3D11Device5 = its.cast().unwrap();
        its.CreateFence(0, D3D11_FENCE_FLAG_SHARED, &raw mut fence)
            .unwrap();
        let fence = fence.unwrap();
        let handle = fence
            .CreateSharedHandle(None, GENERIC_ALL.0, PCWSTR::null())
            .unwrap();
        let another: ID3D11Device5 = another.cast().unwrap();
        another.OpenSharedFence(handle, &raw mut anothers).unwrap();
        CloseHandle(handle).unwrap();
        (fence, anothers.unwrap())
    }
}

/// What `fence` is at.
fn at(fence: &ID3D11Fence) -> u64 {
    // SAFETY: any thread may ask.
    unsafe { fence.GetCompletedValue() }
}

/// Waits for `fence` to be at `value`, without having the GPU do anything.
fn wait_for(fence: &ID3D11Fence, value: u64) {
    let asked = Instant::now();
    while at(fence) < value {
        assert!(asked.elapsed() < TIMEOUT, "it is at {}", at(fence));
        std::thread::yield_now();
    }
}

/// What is in `texture`, one of `device`, whose immediate context is this thread's: the
/// first row in memory first.
fn pixels(device: &ID3D11Device, texture: &ID3D11Texture2D) -> Vec<[u8; 4]> {
    let side = SIDE as usize;
    // SAFETY: the copy is one to be read, as large as the texture, and is read only while
    // it is mapped, each row as long as is said.
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&raw mut desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut copy = None;
        device
            .CreateTexture2D(&raw const desc, None, Some(&raw mut copy))
            .unwrap();
        let copy = copy.unwrap();
        let context = device.GetImmediateContext().unwrap();
        context.CopyResource(&copy, texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(&copy, 0, D3D11_MAP_READ, 0, Some(&raw mut mapped))
            .unwrap();
        let rows = (0..side).flat_map(|y| {
            let row = mapped
                .pData
                .cast::<[u8; 4]>()
                .byte_add(y * mapped.RowPitch as usize);
            std::slice::from_raw_parts(row, side).to_vec()
        });
        let pixels = rows.collect();
        context.Unmap(&copy, 0);
        pixels
    }
}

/// How many references there are to `object`.
fn references(object: &impl Interface) -> u32 {
    let object: IUnknown = object.cast().unwrap();
    // SAFETY: the one that is taken is let go of.
    unsafe {
        (object.vtable().AddRef)(object.as_raw());
        // But for `object`.
        (object.vtable().Release)(object.as_raw()) - 1
    }
}

/// Has `gl` draw to `texture` from now on.
fn onto(gl: &mut Current<'_>, texture: u32) {
    let framebuffer = gl.create_framebuffer();
    gl.bind_framebuffer(gl::GL_FRAMEBUFFER, framebuffer);
    let (color, kind) = (gl::GL_COLOR_ATTACHMENT0, gl::GL_TEXTURE_2D);
    gl.framebuffer_texture_2d(gl::GL_FRAMEBUFFER, color, kind, texture, 0);
    let status = gl.check_framebuffer_status(gl::GL_FRAMEBUFFER);
    assert_eq!(status, gl::GL_FRAMEBUFFER_COMPLETE);
    gl.viewport(0, 0, SIDE, SIDE);
}

/// By both WebGLs, and of both kinds of pixels.
#[test]
fn what_is_drawn_to_anothers_texture_is_in_it() {
    with_angle(|display| {
        for (webgl, format) in [
            (WebGl::One, DXGI_FORMAT_B8G8R8A8_UNORM),
            (WebGl::One, DXGI_FORMAT_R8G8B8A8_UNORM),
            (WebGl::Two, DXGI_FORMAT_B8G8R8A8_UNORM),
            (WebGl::Two, DXGI_FORMAT_R8G8B8A8_UNORM),
        ] {
            let mut context = display.create_context(webgl).unwrap();
            let mut gl = display.make_current(&mut context).unwrap();
            let device = gl.device().unwrap();
            // The page's own, which is bound.
            let own = Some(&[7; SIDE as usize * SIDE as usize * 4][..]);
            picture(&mut gl, own);
            let anothers = texture(&device, |desc| desc.Format = format);
            assert!(
                pixels(&device, &anothers)
                    .iter()
                    .all(|pixel| *pixel == [0x5a; 4])
            );
            let texture = gl.create_texture_in(&anothers).unwrap();
            assert!(
                pixels(&device, &anothers)
                    .iter()
                    .all(|pixel| *pixel == [0; 4])
            );
            let (rgba, byte) = (gl::GL_RGBA, gl::GL_UNSIGNED_BYTE);
            gl.tex_image_2d(gl::GL_TEXTURE_2D, 0, rgba as i32, 1, 1, 0, rgba, byte, None);
            assert_eq!(gl.get_error(), gl::GL_NO_ERROR);

            onto(&mut gl, texture);
            gl.clear_color(0.0, 1.0, 0.0, 1.0);
            gl.clear(gl::GL_COLOR_BUFFER_BIT);
            let program = program(&mut gl, "vec4(1.0, 0.0, 0.0, 0.0)");
            gl.use_program(program);
            triangle(&mut gl);
            gl.draw_arrays(gl::GL_TRIANGLES, 0, 3);
            let fence = fence(&device);
            assert!(gl.flush_and_signal(&fence, 1));
            assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
            wait_for(&fence, 1);
            let red = if format == DXGI_FORMAT_B8G8R8A8_UNORM {
                [0, 0, 255, 0]
            } else {
                [255, 0, 0, 0]
            };
            // OpenGL's lowest row is the first.
            for (at, pixel) in pixels(&device, &anothers).iter().enumerate() {
                let (x, y) = (at as i32 % SIDE, at as i32 / SIDE);
                let is_below = x + y < SIDE - 1;
                if x + y != SIDE - 1 {
                    let expected = if is_below { red } else { [0, 255, 0, 255] };
                    assert_eq!(*pixel, expected, "{webgl:?}, {format:?}: {x}, {y}");
                }
            }
            // It holds on to the texture.
            drop(anothers);
            gl.clear(gl::GL_COLOR_BUFFER_BIT);
            let after = read(&mut gl);
            assert!(after.iter().all(|pixel| *pixel == [0, 255, 0, 255]));
        }
    });
}

/// Also by those formats that ANGLE copies to on the CPU, whose copy of the texture is as old
/// as the first time.
#[test]
fn what_others_draw_to_a_texture_is_read() {
    with_angle(|display| {
        let mut context = display.create_context(WebGl::Two).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        let device = gl.device().unwrap();
        let anothers = texture(&device, |_| ());
        let from = gl.create_texture_in(&anothers).unwrap();
        let own = picture(&mut gl, None);
        let (rgba, byte) = (gl::GL_RGBA, gl::GL_UNSIGNED_BYTE);
        let all = [
            gl::GL_SRGB8_ALPHA8,
            gl::GL_RGBA8,
            gl::GL_SRGB8_ALPHA8,
            gl::GL_SRGB8_ALPHA8,
        ];
        for (format, green) in all.into_iter().zip([51, 102, 153, 204]) {
            fill(&device, &anothers, [0, green, 0, 255]);
            gl.is_drawn_to(from, &anothers).unwrap();
            gl.bind_texture(gl::GL_TEXTURE_2D, own);
            let internal = format.cast_signed();
            gl.tex_image_2d(
                gl::GL_TEXTURE_2D,
                0,
                internal,
                SIDE,
                SIDE,
                0,
                rgba,
                byte,
                None,
            );
            gl.copy_texture(from, own, SIDE, SIDE);
            onto(&mut gl, own);
            let has = read(&mut gl);
            assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
            assert!(
                has.iter().all(|pixel| *pixel == [0, green, 0, 255]),
                "{format:#x}: {:?}, which isn't of {green}",
                has[0]
            );
            // Nor did ANGLE write to it what it had had.
            let still = pixels(&device, &anothers);
            assert!(still.iter().all(|pixel| *pixel == [0, green, 0, 255]));
        }
        // The one that is bound stays so.
        gl.bind_texture(gl::GL_TEXTURE_2D, own);
        gl.is_drawn_to(from, &anothers).unwrap();
        let mut bound = [0];
        gl.get_integers(gl::GL_TEXTURE_BINDING_2D, &mut bound);
        assert_eq!(bound, [own.cast_signed()]);

        let error = gl.is_drawn_to(from, &texture(&self::device(), |_| ()));
        assert_eq!(error, Err(Error::Texture), "another device's");
        let error = gl.is_drawn_to(from, &texture(&device, |desc| desc.MipLevels = 2));
        assert_eq!(error, Err(Error::Texture));
    });
}

#[test]
fn a_texture_that_no_picture_is_drawn_to() {
    with_angle(|display| {
        let mut context = display.create_context(WebGl::Two).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        let its = gl.device().unwrap();
        let mut refused = |of: &ID3D11Device, change: &dyn Fn(&mut D3D11_TEXTURE2D_DESC)| {
            gl.create_texture_in(&texture(of, change)).err()
        };
        assert_eq!(refused(&its, &|_| ()), None);
        let no = Some(Error::Texture);
        assert_eq!(refused(&device(), &|_| ()), no, "another device's");
        for bind in [D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE] {
            let error = refused(&its, &|desc| desc.BindFlags = bind.0 as u32);
            assert_eq!(error, no, "{bind:?}");
        }
        for format in [
            DXGI_FORMAT_R8_UNORM,
            DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
            DXGI_FORMAT_R16G16B16A16_FLOAT,
        ] {
            let error = refused(&its, &|desc| desc.Format = format);
            assert_eq!(error, no, "{format:?}");
        }
        assert_eq!(refused(&its, &|desc| desc.MipLevels = 2), no);
        assert_eq!(refused(&its, &|desc| desc.ArraySize = 2), no);
        assert_eq!(refused(&its, &|desc| desc.SampleDesc.Count = 4), no);
        let locked = D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0 as u32;
        assert_eq!(refused(&its, &|desc| desc.MiscFlags = locked), no);
    });
}

#[test]
fn a_fence_is_set_once_what_was_asked_for_is_done() {
    with_angle(|display| {
        let mut context = display.create_context(WebGl::One).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        picture(&mut gl, None);
        let fence = fence(&gl.device().unwrap());
        assert_eq!(at(&fence), 0);
        // Also with nothing asked for in between, and past what 32 bits hold.
        let mut value = 0xffff_fffe;
        for drawn in [true, false, true, false] {
            if drawn {
                gl.clear(gl::GL_COLOR_BUFFER_BIT);
            }
            value += 1;
            assert!(gl.flush_and_signal(&fence, value));
            wait_for(&fence, value);
            assert_eq!(at(&fence), value);
        }
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
    });
}

#[test]
fn what_is_asked_for_waits_for_a_fence() {
    with_angle(|display| {
        let mut context = display.create_context(WebGl::One).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        picture(&mut gl, None);
        let its = gl.device().unwrap();
        let done = fence(&its);
        let another = device();
        let (other, anothers) = shared_fence(&its, &another);
        let set = |value| {
            // SAFETY: the fence is of the device, whose immediate context nobody else uses.
            unsafe {
                let context = another.GetImmediateContext().unwrap();
                let context: ID3D11DeviceContext4 = context.cast().unwrap();
                context.Signal(&anothers, value).unwrap();
                context.Flush();
            }
        };
        for (turn, value) in [(1, 0xffff_ffff), (2, 0x1_0000_0000)] {
            assert!(gl.wait_for(&other, value));
            gl.clear(gl::GL_COLOR_BUFFER_BIT);
            assert!(gl.flush_and_signal(&done, turn));
            std::thread::sleep(std::time::Duration::from_millis(100));
            assert_eq!(at(&done), turn - 1);
            set(value);
            wait_for(&done, turn);
        }
        // Another device's is left alone.
        assert!(!gl.wait_for(&anothers, u64::MAX));
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
    });
}

/// Another device's is left alone.
#[test]
fn a_fence_that_isnt_set_is_waited_for() {
    with_angle(|display| {
        let mut context = display.create_context(WebGl::One).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        picture(&mut gl, None);
        gl.clear(gl::GL_COLOR_BUFFER_BIT);
        let its = gl.device().unwrap();
        let another = device();
        let fence = fence(&another);
        let mut done = None;
        // SAFETY: `done` is a place for the one that is made. This is the thread that uses
        // the immediate context. The last only asks whether the GPU has got there, which it
        // isn't told to do for it.
        let is_done = unsafe {
            let desc = D3D11_QUERY_DESC {
                Query: D3D11_QUERY_EVENT,
                MiscFlags: 0,
            };
            its.CreateQuery(&raw const desc, Some(&raw mut done))
                .unwrap();
            let (context, done) = (its.GetImmediateContext().unwrap(), done.unwrap());
            context.End(&done);
            assert!(!gl.flush_and_signal(&fence, 1));
            let mut is_done = BOOL(0);
            let size = size_of::<BOOL>() as u32;
            let flags = D3D11_ASYNC_GETDATA_DONOTFLUSH.0.cast_unsigned();
            context
                .GetData(&done, Some((&raw mut is_done).cast()), size, flags)
                .unwrap();
            is_done.as_bool()
        };
        assert!(is_done);
        // SAFETY: nobody else has that device.
        unsafe { another.GetImmediateContext().unwrap().Flush() };
        assert_eq!(at(&fence), 0);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
    });
}

/// Neither the texture, once its own is deleted, nor the fence.
#[test]
fn nothing_of_anothers_is_kept() {
    with_angle(|display| {
        let mut context = display.create_context(WebGl::One).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        let device = gl.device().unwrap();
        let (anothers, fence) = (texture(&device, |_| ()), fence(&device));
        assert_eq!((references(&anothers), references(&fence)), (1, 1));
        let texture = gl.create_texture_in(&anothers).unwrap();
        onto(&mut gl, texture);
        gl.clear(gl::GL_COLOR_BUFFER_BIT);
        assert!(gl.flush_and_signal(&fence, 1));
        wait_for(&fence, 1);
        assert!(references(&anothers) > 1);
        gl.delete_texture(texture);
        // It is deleted once it isn't drawn to.
        picture(&mut gl, None);
        gl.clear(gl::GL_COLOR_BUFFER_BIT);
        gl.finish();
        assert_eq!((references(&anothers), references(&fence)), (1, 1));
    });
}

/// Has the GPU copy `from` to `to` over and over, by `device`'s immediate context on this
/// thread, till `is_over`: how often.
fn copy(
    device: &ID3D11Device,
    [from, to]: &[ID3D11Texture2D; 2],
    fence: &ID3D11Fence,
    is_over: &AtomicBool,
) -> u64 {
    let mut copies = 0;
    while !is_over.load(Ordering::Relaxed) {
        copies += 1;
        // SAFETY: the device guards its context, and the textures and the fence are its own.
        unsafe {
            let context = device.GetImmediateContext().unwrap();
            context.CopyResource(to, from);
            let context: ID3D11DeviceContext4 = context.cast().unwrap();
            context.Signal(fence, copies).unwrap();
            context.Flush();
        }
        wait_for(fence, copies);
    }
    copies
}

/// In a process of its own, which opens ANGLE for itself. Another thread uses the device's
/// immediate context too, as what decodes videos does: neither sees anything of it.
#[test]
fn angle_draws_by_the_device_that_it_is_given() {
    const INSIDE: &str = "GL_ANGLE_TEST_BY_A_DEVICE";
    if std::env::var_os(INSIDE).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "d3d11::angle_draws_by_the_device_that_it_is_given",
            ])
            .env(INSIDE, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let device = device();
    let lock: ID3D11Multithread = device.cast().unwrap();
    // SAFETY: nobody uses the context yet.
    let _ = unsafe { lock.SetMultithreadProtected(true) };
    let mut display = Display::open(Gpu::Device(device.clone())).unwrap();
    assert!(references(&device) > 1, "it is ANGLE's too");
    let mut context = display.create_context(WebGl::Two).unwrap();
    let mut gl = display.make_current(&mut context).unwrap();
    assert_eq!(gl.device(), Ok(device.clone()));
    let [anothers, from, to] = [(); 3].map(|()| texture(&device, |_| ()));
    let copied = [from, to];
    let texture = gl.create_texture_in(&anothers).unwrap();
    onto(&mut gl, texture);
    gl.clear_color(1.0, 0.0, 0.0, 1.0);
    gl.clear(gl::GL_COLOR_BUFFER_BIT);
    let red = [0, 0, 255, 255];
    assert!(pixels(&device, &anothers).iter().all(|pixel| *pixel == red));

    // SAFETY: it only says something.
    assert!(unsafe { lock.GetMultithreadProtected() }.as_bool());
    let program = program(&mut gl, "vec4(0.0, 1.0, 0.0, 1.0)");
    gl.use_program(program);
    triangle(&mut gl);
    let mut draw = || {
        gl.clear(gl::GL_COLOR_BUFFER_BIT);
        gl.draw_arrays(gl::GL_TRIANGLES, 0, 3);
        read(&mut gl)
    };
    let alone = draw();
    let has = |color| alone.contains(&color);
    assert!(has([255, 0, 0, 255]) && has([0, 255, 0, 255]));
    let (its_fence, is_over) = (fence(&device), AtomicBool::new(false));
    let copies = std::thread::scope(|threads| {
        let copies = threads.spawn(|| copy(&device, &copied, &its_fence, &is_over));
        for _ in 0..500 {
            assert!(draw() == alone);
        }
        is_over.store(true, Ordering::Relaxed);
        copies.join().unwrap()
    });
    assert!(copies > 10, "{copies}");
    assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
}
