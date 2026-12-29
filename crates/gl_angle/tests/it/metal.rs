//! Textures of Metal's that another made: what is drawn to one is in it, once its event
//! says so.

use std::ptr::NonNull;
use std::time::{Duration, Instant};

use gl_angle::{Current, Display, Error, Gpu, WebGl, gl};
use objc2::rc::{Retained, Weak, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_metal::{
    MTLCreateSystemDefaultDevice, MTLDevice, MTLOrigin, MTLPixelFormat, MTLRegion, MTLSharedEvent,
    MTLSize, MTLStorageMode, MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};

use crate::angle::{SIDE, picture, program, read, triangle, with_angle};

/// Longer than it takes on a machine as busy as it gets.
const TIMEOUT_MS: u64 = 30_000;

/// Who makes the textures: on a computer with one GPU, on the one that ANGLE has.
struct Other(Retained<ProtocolObject<dyn MTLDevice>>);

impl Other {
    fn new() -> Self {
        Self(MTLCreateSystemDefaultDevice().unwrap())
    }

    /// A texture as `change` has it, which would be one to draw to.
    fn texture(
        &self,
        change: impl FnOnce(&MTLTextureDescriptor),
    ) -> Retained<ProtocolObject<dyn MTLTexture>> {
        let side = SIDE as usize;
        // SAFETY: there may be a texture that large.
        let descriptor = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                side,
                side,
                false,
            )
        };
        descriptor.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget);
        // So that `pixels` can look at it.
        descriptor.setStorageMode(MTLStorageMode::Shared);
        change(&descriptor);
        self.0.newTextureWithDescriptor(&descriptor).unwrap()
    }

    fn event(&self) -> Retained<ProtocolObject<dyn MTLSharedEvent>> {
        self.0.newSharedEvent().unwrap()
    }
}

/// What is in `texture`, the first row in memory first: blue, green, red, alpha.
fn pixels(texture: &ProtocolObject<dyn MTLTexture>) -> Vec<[u8; 4]> {
    let side = SIDE as usize;
    let mut pixels = vec![[0x55; 4]; side * side];
    let all = MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width: side,
            height: side,
            depth: 1,
        },
    };
    // SAFETY: there is room for as many rows of as many bytes.
    unsafe {
        let to = NonNull::from(pixels.as_mut_slice()).cast();
        texture.getBytes_bytesPerRow_fromRegion_mipmapLevel(to, side * 4, all, 0);
    }
    pixels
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
        let other = Other::new();
        for (webgl, format) in [
            (WebGl::One, MTLPixelFormat::BGRA8Unorm),
            (WebGl::Two, MTLPixelFormat::BGRA8Unorm),
            (WebGl::Two, MTLPixelFormat::RGBA8Unorm),
        ] {
            let mut context = display.create_context(webgl).unwrap();
            let mut gl = display.make_current(&mut context).unwrap();
            // The page's own, which is bound.
            let own = Some(&[7; SIDE as usize * SIDE as usize * 4][..]);
            picture(&mut gl, own);
            let anothers = other.texture(|texture| texture.setPixelFormat(format));
            let texture = gl.create_texture_in(&anothers).unwrap();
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
            let event = other.event();
            assert!(gl.flush_and_signal(&event, 1));
            assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
            assert!(event.waitUntilSignaledValue_timeoutMS(1, TIMEOUT_MS));
            let red = if format == MTLPixelFormat::BGRA8Unorm {
                [0, 0, 255, 0]
            } else {
                [255, 0, 0, 0]
            };
            let pixels = pixels(&anothers);
            // OpenGL's lowest row is the first.
            for (at, pixel) in pixels.iter().enumerate() {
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

#[test]
fn a_texture_that_no_picture_is_drawn_to() {
    with_angle(|display| {
        let other = Other::new();
        let mut context = display.create_context(WebGl::Two).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        let mut refused = |change: &dyn Fn(&MTLTextureDescriptor)| {
            let texture = other.texture(change);
            gl.create_texture_in(&texture).err()
        };
        assert_eq!(refused(&|_| ()), None);
        let no = Some(Error::Texture);
        for usage in [MTLTextureUsage::ShaderRead, MTLTextureUsage::RenderTarget] {
            assert_eq!(refused(&|texture| texture.setUsage(usage)), no, "{usage:?}");
        }
        for format in [
            MTLPixelFormat::R8Unorm,
            MTLPixelFormat::BGRA8Unorm_sRGB,
            MTLPixelFormat::RGBA16Float,
        ] {
            let error = refused(&|texture| texture.setPixelFormat(format));
            assert_eq!(error, no, "{format:?}");
        }
        for kind in [
            objc2_metal::MTLTextureType::Type2DArray,
            objc2_metal::MTLTextureType::TypeCube,
        ] {
            let error = refused(&|texture| texture.setTextureType(kind));
            assert_eq!(error, no, "{kind:?}");
        }
        // SAFETY: as many levels as such a texture may have.
        let two_levels = refused(&|texture| unsafe { texture.setMipmapLevelCount(2) });
        assert_eq!(two_levels, no);
    });
}

#[test]
fn an_event_is_set_once_what_was_asked_for_is_done() {
    with_angle(|display| {
        let other = Other::new();
        let mut context = display.create_context(WebGl::One).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        picture(&mut gl, None);
        let event = other.event();
        assert_eq!(event.signaledValue(), 0);
        // Also with nothing asked for in between, and past what one half holds.
        let mut value = 0xffff_fffe;
        for drawn in [true, false, true, false] {
            if drawn {
                gl.clear(gl::GL_COLOR_BUFFER_BIT);
            }
            value += 1;
            assert!(gl.flush_and_signal(&event, value));
            assert!(event.waitUntilSignaledValue_timeoutMS(value, TIMEOUT_MS));
            assert_eq!(event.signaledValue(), value);
        }
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
    });
}

/// Neither the texture, once its own is deleted, nor the event.
#[test]
fn nothing_of_anothers_is_kept() {
    with_angle(|display| {
        let mut context = display.create_context(WebGl::One).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        // What the system is yet to let go of goes at the end.
        let (texture, event) = autoreleasepool(|_| {
            let other = Other::new();
            let (anothers, event) = (other.texture(|_| ()), other.event());
            let texture = gl.create_texture_in(&anothers).unwrap();
            onto(&mut gl, texture);
            gl.clear(gl::GL_COLOR_BUFFER_BIT);
            assert!(gl.flush_and_signal(&event, 1));
            assert!(event.waitUntilSignaledValue_timeoutMS(1, TIMEOUT_MS));
            gl.delete_texture(texture);
            (Weak::from_retained(&anothers), Weak::from_retained(&event))
        });
        let asked = Instant::now();
        while autoreleasepool(|_| texture.load().is_some() || event.load().is_some()) {
            assert!(asked.elapsed() < Duration::from_millis(TIMEOUT_MS));
            // It lets go of what the GPU is done with as it is asked for more.
            autoreleasepool(|_| {
                picture(&mut gl, None);
                gl.clear(gl::GL_COLOR_BUFFER_BIT);
                gl.finish();
            });
        }
    });
}

/// In a process of its own, which opens ANGLE for itself.
#[test]
fn a_gpu_is_asked_for_by_its_number() {
    const INSIDE: &str = "GL_ANGLE_TEST_BY_NUMBER";
    if std::env::var_os(INSIDE).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "metal::a_gpu_is_asked_for_by_its_number"])
            .env(INSIDE, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    // No GPU's, which ANGLE is told of all the same.
    let error = Display::open(Gpu::RegistryId(0)).err();
    assert_eq!(error, Some(Error::Egl(0x3004)), "EGL_BAD_ATTRIBUTE");
    let other = Other::new();
    let mut display = Display::open(Gpu::RegistryId(other.0.registryID())).unwrap();
    let mut context = display.create_context(WebGl::Two).unwrap();
    let mut gl = display.make_current(&mut context).unwrap();
    // It takes only those of its own `MTLDevice`.
    gl.create_texture_in(&other.texture(|_| ())).unwrap();
}

#[test]
fn what_is_asked_for_waits_for_an_event() {
    with_angle(|display| {
        let other = Other::new();
        let mut context = display.create_context(WebGl::One).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        picture(&mut gl, None);
        let (event, done) = (other.event(), other.event());
        for (turn, value) in [(1, 0xffff_ffff), (2, 0x1_0000_0000)] {
            assert!(gl.wait_for(&event, value));
            gl.clear(gl::GL_COLOR_BUFFER_BIT);
            assert!(gl.flush_and_signal(&done, turn));
            assert!(!done.waitUntilSignaledValue_timeoutMS(turn, 100));
            // It isn't set here.
            assert!(event.signaledValue() < value);
            event.setSignaledValue(value);
            assert!(done.waitUntilSignaledValue_timeoutMS(turn, TIMEOUT_MS));
        }
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
    });
}
