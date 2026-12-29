//! Memory that another driver laid out: what is asked for that isn't there. Drawing to
//! some that is there is tested where such memory is made (`viz`).

use std::fs::File;
use std::io::Read as _;
use std::os::fd::AsFd as _;

use gl_angle::{Dmabuf, DmabufPlane, Error, WebGl, gl};

use crate::angle::{picture, read, with_angle};

const LINEAR: u64 = 0;

#[test]
fn a_file_that_is_no_dmabuf() {
    with_angle(|display| {
        let modifiers = display.dmabuf_modifiers();
        assert!(modifiers.contains(&LINEAR), "{modifiers:x?}");
        let mut context = display.create_context(WebGl::Two).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        picture(&mut gl, None);
        gl.clear_color(1.0, 0.0, 0.0, 1.0);
        gl.clear(gl::GL_COLOR_BUFFER_BIT);
        let path = std::env::temp_dir().join(format!("gl_angle-{}", std::process::id()));
        let file = File::create(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        file.set_len(256 * 64).unwrap();
        let picture = Dmabuf {
            memory: file.as_fd(),
            width: 64,
            height: 64,
            modifier: LINEAR,
            planes: &[DmabufPlane {
                offset: 0,
                stride: 256,
            }],
        };
        let mut refused = |picture| gl.create_texture_in(&picture).unwrap_err();
        // ANGLE's driver finds that out.
        assert!(matches!(refused(picture), Error::Egl(_)));
        // Nor does it know such a layout.
        let modifier = 0x00ff_ffff_7fff_fffe;
        let unknown = refused(Dmabuf {
            modifier,
            ..picture
        });
        assert!(matches!(unknown, Error::Egl(_)));
        // It is less than what is asked for: ANGLE is not even told of it.
        let height = 65;
        assert_eq!(refused(Dmabuf { height, ..picture }), Error::Dmabuf);
        // What the texture was before, it still is.
        assert!(read(&mut gl).iter().all(|pixel| *pixel == [255, 0, 0, 255]));
    });
}

#[test]
fn what_was_asked_for_is_done_once_its_fence_says_so() {
    with_angle(|display| {
        let mut context = display.create_context(WebGl::One).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        picture(&mut gl, None);
        gl.clear(gl::GL_COLOR_BUFFER_BIT);
        let is_mesas_on_the_cpu = gl.renderer().contains("llvmpipe");
        let fence = gl.flush_with_fence();
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        assert_eq!(fence.is_none(), is_mesas_on_the_cpu);
        // One each time, also with nothing asked for in between; and nothing is left of
        // those that were let go of.
        let open = || std::fs::read_dir("/proc/self/fd").unwrap().count();
        let before = open();
        for _ in 0..200 {
            assert_eq!(gl.flush_with_fence().is_none(), is_mesas_on_the_cpu);
        }
        let after = open();
        // Other tests have files open meanwhile, a few.
        assert!(after < before + 100, "{before} files, then {after}");
    });
}

/// That the GPU does wait is tested where there is something else for it to do (`viz`).
#[test]
fn a_fence_that_is_waited_for_is_angles() {
    with_angle(|display| {
        let mut context = display.create_context(WebGl::One).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        picture(&mut gl, None);
        let open = || std::fs::read_dir("/proc/self/fd").unwrap().count();
        let before = open();
        for _ in 0..200 {
            gl.clear(gl::GL_COLOR_BUFFER_BIT);
            // Mesa's driver on the CPU has none.
            if let Some(fence) = gl.flush_with_fence() {
                assert!(gl.wait_for(fence).is_ok());
            }
        }
        let after = open();
        assert!(after < before + 100, "{before} files, then {after}");
        gl.clear_color(0.0, 0.0, 1.0, 1.0);
        gl.clear(gl::GL_COLOR_BUFFER_BIT);
        assert!(read(&mut gl).iter().all(|pixel| *pixel == [0, 0, 255, 255]));
        if gl.renderer().contains("llvmpipe") {
            // It is still the caller's, to wait for.
            let (fence, writer) = std::io::pipe().unwrap();
            let fence = gl.wait_for(fence.into()).unwrap_err();
            drop(writer);
            assert_eq!(File::from(fence).read(&mut [0]).unwrap(), 0);
        }
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
    });
}
