//! PROTOTYPE (not merged): one window playing a made-up video, drawn one way
//! or another, on Wayland. Decodes nothing.
//!
//!     bench <mode> <window|full|cover> <video height> <fps> <seconds>
//!
//! mode:
//!   still       the page once, no video
//!   composited  as Viz does today: the page and the video into the window's
//!               one buffer, for each picture
//!   layer       the page once; the video on a subsurface of its own above it,
//!               its buffers handed over with no copy
//!   black       as `layer`, with no page: below the video there is only a
//!               pixel of opaque black, as large as the window
//!   beside      for a screenshot: the same still picture twice, on the left as
//!               `composited` draws it, on the right as `layer`
//!   flip        for a person's eyes: the same still picture in one place, two
//!               seconds as `composited` on black, two as `black`, and so on
//!   direct      as `composited`, with no subsurface: on the window's own
//!
//! `window` is 2048 x 1152 of the screen's pixels with the video at 1080p's
//! size in it, `full` a full screen with all of the video in it, `cover` a full
//! screen that the video covers, cut to its shape.
//!
//! The surfaces are machopo's: the window's own has one pixel, the page is a
//! subsurface above it.
//!
//! `L3MOD`: the layout of the video's buffers: `linear`, or a modifier in hex;
//! else what the compositor says that the screen can take, if it says so.
//! `L3KEEP=1`: the page's buffers keep the layout that they were made in, as
//! machopo's do; else they are made again in one that the screen can read, when
//! the compositor says that it could.
//! `L3COLOR=0` doesn't say that they are BT.709 of limited range.
//!
//! It prints how the pictures got to the screen: "zero-copy" (the display
//! hardware read the buffer itself) or "composed" (the compositor drew it once
//! more, with the GPU).

use std::ffi::c_void;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::time::{Duration, Instant};

use glow::HasContext;
use khronos_egl as egl;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{
    wl_buffer::{self, WlBuffer},
    wl_callback::{self, WlCallback},
    wl_compositor::WlCompositor,
    wl_output::{self, WlOutput},
    wl_region::WlRegion,
    wl_registry::WlRegistry,
    wl_subcompositor::WlSubcompositor,
    wl_subsurface::WlSubsurface,
    wl_surface::WlSurface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::color_representation::v1::client::{
    wp_color_representation_manager_v1::{self, WpColorRepresentationManagerV1},
    wp_color_representation_surface_v1::{Coefficients, Range, WpColorRepresentationSurfaceV1},
};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_feedback_v1::{self, ZwpLinuxDmabufFeedbackV1},
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};
use wayland_protocols::wp::presentation_time::client::{
    wp_presentation::WpPresentation,
    wp_presentation_feedback::{self, WpPresentationFeedback},
};
use wayland_protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1;
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};

const PICTURES: usize = 6;
const NV12: u32 = u32::from_le_bytes(*b"NV12");
const XR24: u32 = u32::from_le_bytes(*b"XR24");
const R8: u32 = u32::from_le_bytes(*b"R8  ");
const GR88: u32 = u32::from_le_bytes(*b"GR88");
const LINEAR: u64 = 0;
/// `zwp_linux_dmabuf_feedback_v1`'s tranche flag.
const SCANOUT: u32 = 1;

const VERTEX: &str = "#version 300 es
uniform vec4 rect; out vec2 uv;
void main() {
  vec2 q = vec2(gl_VertexID & 1, gl_VertexID >> 1);
  uv = q; gl_Position = vec4(mix(rect.xy, rect.zw, q), 0, 1);
}";
const COPY: &str = "#version 300 es
precision highp float; uniform sampler2D a; in vec2 uv; out vec4 o;
void main() { o = texture(a, uv); }";
const VIDEO: &str = "#version 300 es
precision highp float; uniform sampler2D a; uniform sampler2D b; uniform vec4 crop; in vec2 uv; out vec4 o;
void main() {
  vec2 at = mix(crop.xy, crop.zw, uv);
  float y = (texture(a, at).r - 16.0/255.0) * 255.0/219.0;
  vec2 c = (texture(b, at).rg - 128.0/255.0) * 255.0/224.0;
  o = vec4(y + 1.5748*c.y, y - 0.1873*c.x - 0.4681*c.y, y + 1.8556*c.x, 1);
}";

/// What the compositor says of buffers for a surface: a tranche's flags, and
/// the modifiers that it takes of NV12 and of XRGB8888.
#[derive(Default, Clone, Debug)]
struct Tranche {
    flags: u32,
    nv12: Vec<u64>,
    xr24: Vec<u64>,
}

#[derive(Default)]
struct State {
    table: Vec<(u32, u64)>,
    reading: Vec<Tranche>,
    tranche: Tranche,
    tranches: Vec<Tranche>,
    size: (i32, i32),
    configured: bool,
    states: Vec<u8>,
    scale: f64,
    screen: (i32, i32),
    closed: bool,
    frame: bool,
    busy: Vec<bool>,
    zero_copy: u32,
    composed: u32,
    /// Of the last few seconds' worth: `z` for each picture that was zero-copy, `.` for others.
    each: String,
    discarded: u32,
    refresh: u32,
    colors: Vec<String>,
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(State: ignore WlCompositor);
delegate_noop!(State: ignore WlRegion);
delegate_noop!(State: ignore WlSubcompositor);
delegate_noop!(State: ignore WlSubsurface);
delegate_noop!(State: ignore WlSurface);
delegate_noop!(State: ignore WpFractionalScaleManagerV1);
delegate_noop!(State: ignore ZwpLinuxDmabufV1);
delegate_noop!(State: ignore WpPresentation);
delegate_noop!(State: ignore WpSinglePixelBufferManagerV1);
delegate_noop!(State: ignore WpViewport);
delegate_noop!(State: ignore WpViewporter);
delegate_noop!(State: ignore WpColorRepresentationSurfaceV1);

impl Dispatch<WpColorRepresentationManagerV1, ()> for State {
    fn event(
        s: &mut Self,
        _: &WpColorRepresentationManagerV1,
        e: wp_color_representation_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_color_representation_manager_v1::Event::SupportedCoefficientsAndRanges {
            coefficients,
            range,
        } = e
        {
            s.colors.push(format!("{coefficients:?}/{range:?}"));
        }
    }
}

impl Dispatch<WlOutput, ()> for State {
    fn event(
        s: &mut Self,
        _: &WlOutput,
        e: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Mode {
            flags: WEnum::Value(f),
            width,
            height,
            ..
        } = e
        {
            if f.contains(wl_output::Mode::Current) {
                s.screen = (width, height);
            }
        }
    }
}

impl Dispatch<WpFractionalScaleV1, ()> for State {
    fn event(
        s: &mut Self,
        _: &WpFractionalScaleV1,
        e: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = e {
            s.scale = f64::from(scale) / 120.0;
        }
    }
}

impl Dispatch<XdgWmBase, ()> for State {
    fn event(
        _: &mut Self,
        b: &XdgWmBase,
        e: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = e {
            b.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for State {
    fn event(
        s: &mut Self,
        x: &XdgSurface,
        e: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = e {
            x.ack_configure(serial);
            s.configured = true;
        }
    }
}

impl Dispatch<XdgToplevel, ()> for State {
    fn event(
        s: &mut Self,
        _: &XdgToplevel,
        e: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            xdg_toplevel::Event::Configure {
                width,
                height,
                states,
            } => {
                s.size = (width, height);
                // By `xdg_toplevel.state`: 2 is fullscreen, 4 activated.
                s.states = states.chunks_exact(4).map(|c| c[0]).collect();
            }
            xdg_toplevel::Event::Close => s.closed = true,
            _ => {}
        }
    }
}

impl Dispatch<WlCallback, ()> for State {
    fn event(
        s: &mut Self,
        _: &WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        s.frame = true;
    }
}

impl Dispatch<WlBuffer, usize> for State {
    fn event(
        s: &mut Self,
        _: &WlBuffer,
        e: wl_buffer::Event,
        at: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = e {
            if let Some(b) = s.busy.get_mut(*at) {
                *b = false;
            }
        }
    }
}

impl Dispatch<ZwpLinuxBufferParamsV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwpLinuxBufferParamsV1,
        _: zwp_linux_buffer_params_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
    wayland_client::event_created_child!(State, ZwpLinuxBufferParamsV1, [
        zwp_linux_buffer_params_v1::EVT_CREATED_OPCODE => (WlBuffer, usize::MAX),
    ]);
}

impl Dispatch<WpPresentationFeedback, bool> for State {
    fn event(
        s: &mut Self,
        _: &WpPresentationFeedback,
        e: wp_presentation_feedback::Event,
        counted: &bool,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if !counted {
            return;
        }
        match e {
            wp_presentation_feedback::Event::Presented { refresh, flags, .. } => {
                s.refresh = refresh;
                match flags {
                    WEnum::Value(f) if f.contains(wp_presentation_feedback::Kind::ZeroCopy) => {
                        s.zero_copy += 1;
                        s.each.push('z');
                    }
                    _ => {
                        s.composed += 1;
                        s.each.push('.');
                    }
                }
            }
            wp_presentation_feedback::Event::Discarded => s.discarded += 1,
            _ => {}
        }
    }
}

impl Dispatch<ZwpLinuxDmabufFeedbackV1, ()> for State {
    fn event(
        s: &mut Self,
        _: &ZwpLinuxDmabufFeedbackV1,
        e: zwp_linux_dmabuf_feedback_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwp_linux_dmabuf_feedback_v1::Event;
        match e {
            Event::FormatTable { fd, size } => {
                let size = size as usize;
                // SAFETY: the compositor's file, `size` long, mapped to be read and let go here.
                unsafe {
                    let at = libc::mmap(
                        std::ptr::null_mut(),
                        size,
                        libc::PROT_READ,
                        libc::MAP_PRIVATE,
                        fd.as_raw_fd(),
                        0,
                    );
                    assert_ne!(at, libc::MAP_FAILED);
                    s.table = std::slice::from_raw_parts(at.cast::<u8>(), size)
                        .chunks_exact(16)
                        .map(|c| {
                            (
                                u32::from_ne_bytes(c[..4].try_into().unwrap()),
                                u64::from_ne_bytes(c[8..].try_into().unwrap()),
                            )
                        })
                        .collect();
                    libc::munmap(at, size);
                }
            }
            Event::TrancheFlags { flags } => s.tranche.flags = flags.into(),
            Event::TrancheFormats { indices } => {
                for i in indices.chunks_exact(2) {
                    let (format, modifier) = s.table[usize::from(u16::from_ne_bytes([i[0], i[1]]))];
                    match format {
                        NV12 => s.tranche.nv12.push(modifier),
                        XR24 => s.tranche.xr24.push(modifier),
                        _ => {}
                    }
                }
            }
            Event::TrancheDone => s.reading.push(std::mem::take(&mut s.tranche)),
            Event::Done => s.tranches = std::mem::take(&mut s.reading),
            _ => {}
        }
    }
}

type Bo = *mut c_void;

/// libgbm, of which there are no headers here.
struct Gbm {
    lib: libloading::Library,
    device: *mut c_void,
    _file: std::fs::File,
}

/// A buffer that the compositor can be given: a plane's file, offset and stride.
struct Dmabuf {
    planes: Vec<(OwnedFd, u32, u32)>,
    modifier: u64,
}

impl Gbm {
    fn open() -> Self {
        let file = std::fs::File::options()
            .read(true)
            .write(true)
            .open("/dev/dri/renderD128")
            .unwrap();
        // SAFETY: libgbm's own functions, by its header's signatures.
        unsafe {
            let lib = libloading::Library::new("libgbm.so.1").unwrap();
            let create: libloading::Symbol<unsafe extern "C" fn(i32) -> *mut c_void> =
                lib.get(b"gbm_create_device").unwrap();
            let device = create(file.as_raw_fd());
            assert!(!device.is_null());
            Self {
                lib,
                device,
                _file: file,
            }
        }
    }

    fn create(&self, w: u32, h: u32, format: u32, modifiers: &[u64]) -> Option<Dmabuf> {
        // SAFETY: as above; `bo` is live until it is destroyed, its files are ours.
        unsafe {
            let create: libloading::Symbol<
                unsafe extern "C" fn(*mut c_void, u32, u32, u32, *const u64, u32, u32) -> Bo,
            > = self.lib.get(b"gbm_bo_create_with_modifiers2").unwrap();
            let bo = create(
                self.device,
                w,
                h,
                format,
                modifiers.as_ptr(),
                modifiers.len() as u32,
                1 | 4,
            );
            if bo.is_null() {
                return None;
            }
            let u64_of = |name: &[u8]| {
                (*self
                    .lib
                    .get::<unsafe extern "C" fn(Bo) -> u64>(name)
                    .unwrap())(bo)
            };
            let i32_of = |name: &[u8]| {
                (*self
                    .lib
                    .get::<unsafe extern "C" fn(Bo) -> i32>(name)
                    .unwrap())(bo)
            };
            let plane_of = |name: &[u8], p: i32| {
                (*self
                    .lib
                    .get::<unsafe extern "C" fn(Bo, i32) -> u32>(name)
                    .unwrap())(bo, p)
            };
            let fd: libloading::Symbol<unsafe extern "C" fn(Bo, i32) -> i32> =
                self.lib.get(b"gbm_bo_get_fd_for_plane").unwrap();
            let planes = (0..i32_of(b"gbm_bo_get_plane_count"))
                .map(|p| {
                    let file = fd(bo, p);
                    assert!(file >= 0);
                    (
                        OwnedFd::from_raw_fd(file),
                        plane_of(b"gbm_bo_get_offset", p),
                        plane_of(b"gbm_bo_get_stride_for_plane", p),
                    )
                })
                .collect();
            let modifier = u64_of(b"gbm_bo_get_modifier");
            (*self
                .lib
                .get::<unsafe extern "C" fn(Bo)>(b"gbm_bo_destroy")
                .unwrap())(bo);
            Some(Dmabuf { planes, modifier })
        }
    }
}

struct Gl {
    egl: egl::DynamicInstance<egl::EGL1_5>,
    display: egl::Display,
    gl: glow::Context,
    target: extern "system" fn(u32, *mut c_void),
    copy: glow::Program,
    video: glow::Program,
}

impl Gl {
    fn new(gbm: &Gbm) -> Self {
        // SAFETY: EGL and GLES, one context, current on this one thread for good.
        unsafe {
            let egl =
                egl::DynamicInstance::<egl::EGL1_5>::load_required_from_filename("libEGL.so.1")
                    .unwrap();
            let display = egl
                .get_platform_display(0x31D7, gbm.device, &[egl::ATTRIB_NONE])
                .unwrap();
            egl.initialize(display).unwrap();
            egl.bind_api(egl::OPENGL_ES_API).unwrap();
            // No config: nothing is drawn but to buffers (EGL_KHR_no_config_context).
            let config = egl::Config::from_ptr(std::ptr::null_mut());
            let context = egl
                .create_context(
                    display,
                    config,
                    None,
                    &[egl::CONTEXT_CLIENT_VERSION, 3, egl::NONE],
                )
                .unwrap();
            egl.make_current(display, None, None, Some(context))
                .unwrap();
            let gl = glow::Context::from_loader_function(|n| {
                egl.get_proc_address(n)
                    .map_or(std::ptr::null(), |f| f as *const c_void)
            });
            let target =
                std::mem::transmute::<extern "system" fn(), extern "system" fn(u32, *mut c_void)>(
                    egl.get_proc_address("glEGLImageTargetTexture2DOES")
                        .unwrap(),
                );
            let program = |fragment: &str| {
                let p = gl.create_program().unwrap();
                for (kind, source) in [
                    (glow::VERTEX_SHADER, VERTEX),
                    (glow::FRAGMENT_SHADER, fragment),
                ] {
                    let s = gl.create_shader(kind).unwrap();
                    gl.shader_source(s, source);
                    gl.compile_shader(s);
                    assert!(
                        gl.get_shader_compile_status(s),
                        "{}",
                        gl.get_shader_info_log(s)
                    );
                    gl.attach_shader(p, s);
                }
                gl.link_program(p);
                assert!(gl.get_program_link_status(p));
                gl.use_program(Some(p));
                gl.uniform_1_i32(gl.get_uniform_location(p, "a").as_ref(), 0);
                gl.uniform_1_i32(gl.get_uniform_location(p, "b").as_ref(), 1);
                p
            };
            let (copy, video) = (program(COPY), program(VIDEO));
            gl.bind_vertex_array(Some(gl.create_vertex_array().unwrap()));
            Self {
                egl,
                display,
                gl,
                target,
                copy,
                video,
            }
        }
    }

    fn filter(&self, filter: u32) {
        // SAFETY: as in `new`.
        unsafe {
            for (what, value) in [
                (glow::TEXTURE_MIN_FILTER, filter),
                (glow::TEXTURE_MAG_FILTER, filter),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                self.gl
                    .tex_parameter_i32(glow::TEXTURE_2D, what, value as i32);
            }
        }
    }

    /// Those of a dmabuf's planes as one texture (more than one: a compressed layout's).
    fn import(
        &self,
        b: &Dmabuf,
        planes: std::ops::Range<usize>,
        format: u32,
        w: u32,
        h: u32,
    ) -> glow::Texture {
        // LINUX_DRM_FOURCC, then each plane's FD, OFFSET, PITCH, MODIFIER_LO, MODIFIER_HI.
        let mut attributes = vec![
            egl::WIDTH as usize,
            w as usize,
            egl::HEIGHT as usize,
            h as usize,
            0x3271,
            format as usize,
        ];
        for ((fd, offset, stride), i) in b.planes[planes].iter().zip(0..) {
            let (at, modifier) = (0x3272 + 3 * i, 0x3443 + 2 * i);
            attributes.extend([
                at,
                fd.as_raw_fd() as usize,
                at + 1,
                *offset as usize,
                at + 2,
                *stride as usize,
            ]);
            attributes.extend([
                modifier,
                (b.modifier & 0xffff_ffff) as usize,
                modifier + 1,
                (b.modifier >> 32) as usize,
            ]);
        }
        attributes.push(egl::ATTRIB_NONE);
        // SAFETY: as in `new`; the image keeps the buffer by itself.
        unsafe {
            let none = egl::Context::from_ptr(egl::NO_CONTEXT);
            let image = self
                .egl
                .create_image(
                    self.display,
                    none,
                    0x3270,
                    egl::ClientBuffer::from_ptr(std::ptr::null_mut()),
                    &attributes,
                )
                .unwrap_or_else(|e| {
                    panic!(
                        "{e}: {:x} {:x}, {} planes",
                        format,
                        b.modifier,
                        b.planes.len()
                    )
                });
            let t = self.gl.create_texture().unwrap();
            self.gl.bind_texture(glow::TEXTURE_2D, Some(t));
            (self.target)(glow::TEXTURE_2D, image.as_ptr());
            assert_eq!(self.gl.get_error(), 0);
            self.filter(glow::LINEAR);
            t
        }
    }

    fn upload(&self, w: u32, h: u32, (inner, outer): (u32, u32), data: &[u8]) -> glow::Texture {
        // SAFETY: as in `new`.
        unsafe {
            let t = self.gl.create_texture().unwrap();
            self.gl.bind_texture(glow::TEXTURE_2D, Some(t));
            self.gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            self.gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                inner as i32,
                w as i32,
                h as i32,
                0,
                outer,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(data)),
            );
            assert_eq!(self.gl.get_error(), 0);
            self.filter(glow::NEAREST);
            t
        }
    }

    fn framebuffer(&self, t: glow::Texture) -> glow::Framebuffer {
        // SAFETY: as in `new`.
        unsafe {
            let f = self.gl.create_framebuffer().unwrap();
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(f));
            self.gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(t),
                0,
            );
            assert_eq!(
                self.gl.check_framebuffer_status(glow::FRAMEBUFFER),
                glow::FRAMEBUFFER_COMPLETE
            );
            f
        }
    }

    /// Draws `textures` into `rect` (x, y, width, height, of `size`) of what is bound.
    fn draw(
        &self,
        program: glow::Program,
        textures: &[glow::Texture],
        rect: [f32; 4],
        size: (u32, u32),
        crop: [f32; 4],
    ) {
        let (w, h) = (size.0 as f32, size.1 as f32);
        let n = |v: f32, of: f32| v / of * 2.0 - 1.0;
        // SAFETY: as in `new`.
        unsafe {
            let gl = &self.gl;
            gl.viewport(0, 0, size.0 as i32, size.1 as i32);
            gl.use_program(Some(program));
            gl.uniform_4_f32(
                gl.get_uniform_location(program, "rect").as_ref(),
                n(rect[0], w),
                n(rect[1], h),
                n(rect[0] + rect[2], w),
                n(rect[1] + rect[3], h),
            );
            gl.uniform_4_f32(
                gl.get_uniform_location(program, "crop").as_ref(),
                crop[0],
                crop[1],
                crop[2],
                crop[3],
            );
            for (i, t) in textures.iter().enumerate() {
                gl.active_texture(glow::TEXTURE0 + i as u32);
                gl.bind_texture(glow::TEXTURE_2D, Some(*t));
            }
            gl.active_texture(glow::TEXTURE0);
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        }
    }
}

/// Picture `n`, as the prototype of Windows makes it: a gradient with bars that
/// move. NV12, tightly packed.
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

/// The page of the prototype of Windows: text-like noise on white.
fn page(w: u32, h: u32) -> Vec<u8> {
    (0..w * h)
        .flat_map(|i| {
            let (x, y) = (i % w, i / w);
            let ink = y % 28 < 14 && (x / 3 ^ y / 2).wrapping_mul(2654435761) >> 30 == 0;
            let v = if ink { 0x30 } else { 0xf4 };
            [v, v, v, 255]
        })
        .collect()
}

struct Surface {
    surface: WlSurface,
    subsurface: Option<WlSubsurface>,
    viewport: WpViewport,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (mode, place) = (args[1].as_str(), args[2].as_str());
    let vh: u32 = args[3].parse().unwrap();
    let fps: u32 = args[4].parse().unwrap();
    let seconds = Duration::from_secs(args[5].parse().unwrap());
    let vw = vh * 16 / 9;
    let modifier = std::env::var("L3MOD").ok();
    let change = std::env::var("L3KEEP").as_deref() != Ok("1");
    let say_color = std::env::var("L3COLOR").as_deref() != Ok("0");

    let conn = Connection::connect_to_env().unwrap();
    let (globals, mut queue) = registry_queue_init::<State>(&conn).unwrap();
    let qh = queue.handle();
    let mut s = State {
        scale: 1.0,
        ..State::default()
    };
    let compositor: WlCompositor = globals.bind(&qh, 1..=6, ()).unwrap();
    let subcompositor: WlSubcompositor = globals.bind(&qh, 1..=1, ()).unwrap();
    let viewporter: WpViewporter = globals.bind(&qh, 1..=1, ()).unwrap();
    let pixels: WpSinglePixelBufferManagerV1 = globals.bind(&qh, 1..=1, ()).unwrap();
    let presentation: WpPresentation = globals.bind(&qh, 1..=1, ()).unwrap();
    let dmabuf: ZwpLinuxDmabufV1 = globals.bind(&qh, 4..=5, ()).unwrap();
    let base: XdgWmBase = globals.bind(&qh, 1..=1, ()).unwrap();
    let scales: WpFractionalScaleManagerV1 = globals.bind(&qh, 1..=1, ()).unwrap();
    let colors: Option<WpColorRepresentationManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
    let _output: WlOutput = globals.bind(&qh, 1..=2, ()).unwrap();

    let root = compositor.create_surface(&qh, ());
    let _scale = scales.get_fractional_scale(&root, &qh, ());
    let window = base.get_xdg_surface(&root, &qh, ());
    let toplevel = window.get_toplevel(&qh, ());
    toplevel.set_title("machopo L3 prototype".into());
    toplevel.set_app_id("machopo-l3".into());
    let full = place != "window";
    if full {
        toplevel.set_fullscreen(None);
    }
    root.commit();
    while !s.configured {
        queue.blocking_dispatch(&mut s).unwrap();
    }
    let _default = dmabuf.get_default_feedback(&qh, ());
    queue.roundtrip(&mut s).unwrap();
    let root = Surface {
        viewport: viewporter.get_viewport(&root, &qh, ()),
        surface: root,
        subsurface: None,
    };
    let above = || {
        let surface = compositor.create_surface(&qh, ());
        let subsurface = subcompositor.get_subsurface(&surface, &root.surface, &qh, ());
        subsurface.set_desync();
        Surface {
            viewport: viewporter.get_viewport(&surface, &qh, ()),
            surface,
            subsurface: Some(subsurface),
        }
    };
    let opaque = |on: &Surface, w: i32, h: i32| {
        let region = compositor.create_region(&qh, ());
        region.add(0, 0, w, h);
        on.surface.set_opaque_region(Some(&region));
        region.destroy();
    };
    // The window's own surface: a pixel. The scale comes once it is on the screen.
    let shade = if mode == "black" || mode == "flip" {
        0
    } else {
        u32::MAX
    };
    let pixel = pixels.create_u32_rgba_buffer(shade, shade, shade, u32::MAX, &qh, usize::MAX);
    let lay_root = |s: &State| {
        let (w, h) = if full {
            s.size
        } else {
            (
                (2048.0 / s.scale).round() as i32,
                (1152.0 / s.scale).round() as i32,
            )
        };
        root.viewport.set_destination(w, h);
        opaque(&root, w, h);
        root.surface.attach(Some(&pixel), 0, 0);
        root.surface.damage_buffer(0, 0, 1, 1);
        root.surface.commit();
        (w, h)
    };
    lay_root(&s);
    let till = Instant::now() + Duration::from_millis(500);
    while Instant::now() < till {
        queue.roundtrip(&mut s).unwrap();
        std::thread::sleep(Duration::from_millis(10));
    }
    let (lw, lh) = lay_root(&s);
    let (ww, wh) = (
        (f64::from(lw) * s.scale).round() as u32,
        (f64::from(lh) * s.scale).round() as u32,
    );
    // Where the video is, in the window's units; and what of the picture is seen.
    let (rx, ry, rw, rh, crop) = match place {
        "window" => (
            (64.0 / s.scale) as i32,
            (36.0 / s.scale) as i32,
            (1920.0 / s.scale).round() as i32,
            (1080.0 / s.scale).round() as i32,
            [0.0, 0.0, 1.0, 1.0],
        ),
        "full" => {
            let h = (lw * 9 + 8) / 16;
            (0, (lh - h) / 2, lw, h, [0.0, 0.0, 1.0, 1.0])
        }
        _ => {
            // As wide as the screen's shape makes it of the picture's whole height.
            let part = f64::from(lw) / f64::from(lh) * 9.0 / 16.0;
            let edge = ((1.0 - part) / 2.0) as f32;
            (0, 0, lw, lh, [edge, 0.0, 1.0 - edge, 1.0])
        }
    };

    let gbm = Gbm::open();
    let gl = Gl::new(&gbm);
    let buffer = |s: &mut State, b: &Dmabuf, format: u32, w: u32, h: u32| {
        let params = dmabuf.create_params(&qh, ());
        for (i, (fd, offset, stride)) in b.planes.iter().enumerate() {
            let fd: BorrowedFd = fd.as_fd();
            params.add(
                fd,
                i as u32,
                *offset,
                *stride,
                (b.modifier >> 32) as u32,
                b.modifier as u32,
            );
        }
        s.busy.push(false);
        params.create_immed(
            w as i32,
            h as i32,
            format,
            zwp_linux_buffer_params_v1::Flags::empty(),
            &qh,
            s.busy.len() - 1,
        )
    };

    // The page's buffers: four of the window's size, in the layout that the GPU's
    // driver likes best of what the compositor takes, or that the screen can read.
    let page_texture = gl.upload(ww, wh, (glow::RGBA8, glow::RGBA), &page(ww, wh));
    let all = [0.0, 0.0, ww as f32, wh as f32];
    let make_windows =
        |s: &mut State, scanned: bool| -> Vec<(WlBuffer, glow::Framebuffer, usize, Dmabuf)> {
            let taken: Vec<u64> = s
                .tranches
                .iter()
                .filter(|t| !scanned || t.flags & SCANOUT != 0)
                .flat_map(|t| t.xr24.clone())
                .collect();
            let made: Vec<_> = (0..4)
                .map(|_| {
                    let b = gbm
                        .create(ww, wh, XR24, &taken)
                        .expect("a buffer for the page");
                    let f = gl.framebuffer(gl.import(&b, 0..b.planes.len(), XR24, ww, wh));
                    (buffer(s, &b, XR24, ww, wh), f, s.busy.len() - 1, b)
                })
                .collect();
            println!("page's buffers: modifier {:#x}", made[0].3.modifier);
            made
        };
    let mut windows = make_windows(&mut s, false);

    // The video's buffers, in a layout that the screen can read if it is known.
    let pictures: Vec<Vec<u8>> = (0..PICTURES)
        .map(|n| picture(vw as usize, vh as usize, n))
        .collect();
    let make_video = |s: &mut State| {
        let scanned: Vec<u64> = s
            .tranches
            .iter()
            .filter(|t| t.flags & SCANOUT != 0)
            .flat_map(|t| t.nv12.clone())
            .collect();
        let drawn: Vec<u64> = s.tranches.iter().flat_map(|t| t.nv12.clone()).collect();
        let (wanted, whose) = match modifier.as_deref() {
            Some("linear") => (vec![LINEAR], "asked for"),
            Some(m) => (vec![u64::from_str_radix(m, 16).unwrap()], "asked for"),
            None if !scanned.is_empty() => (scanned, "the screen's"),
            None => (drawn, "the compositor's"),
        };
        let mut made = Vec::new();
        for p in &pictures {
            let b = gbm.create(vw, vh, NV12, &wanted).unwrap_or_else(|| {
                // One plane of bytes, that has both of NV12's in it.
                let mut one = gbm
                    .create(vw, vh * 3 / 2, R8, &[LINEAR])
                    .expect("a buffer for the video");
                let (fd, offset, stride) = (
                    one.planes[0].0.try_clone().unwrap(),
                    one.planes[0].1,
                    one.planes[0].2,
                );
                one.planes.push((fd, offset + stride * vh, stride));
                one
            });
            assert_eq!(
                b.planes.len(),
                2,
                "a layout with planes of its own: {:x}",
                b.modifier
            );
            let (y, uv) = (
                gl.import(&b, 0..1, R8, vw, vh),
                gl.import(&b, 1..2, GR88, vw / 2, vh / 2),
            );
            let (luma, chroma) = p.split_at((vw * vh) as usize);
            for (to, w, h, format, data) in [
                (y, vw, vh, (glow::R8, glow::RED), luma),
                (uv, vw / 2, vh / 2, (glow::RG8, glow::RG), chroma),
            ] {
                let from = gl.upload(w, h, format, data);
                gl.framebuffer(to);
                gl.draw(
                    gl.copy,
                    &[from],
                    [0.0, 0.0, w as f32, h as f32],
                    (w, h),
                    crop,
                );
            }
            let wl = buffer(s, &b, NV12, vw, vh);
            made.push((wl, [y, uv], s.busy.len() - 1, b));
        }
        // SAFETY: as in `Gl::new`.
        unsafe { gl.gl.finish() };
        println!(
            "video's buffers: modifier {:#x} ({whose})",
            made[0].3.modifier
        );
        made
    };
    let mut video = make_video(&mut s);

    let content = above();
    content.viewport.set_destination(lw, lh);
    opaque(&content, lw, lh);
    let layer = above();
    layer.subsurface.as_ref().unwrap().set_position(rx, ry);
    layer.viewport.set_destination(rw, rh);
    if place == "cover" {
        layer.viewport.set_source(
            f64::from(crop[0]) * f64::from(vw),
            0.0,
            f64::from(crop[2] - crop[0]) * f64::from(vw),
            f64::from(vh),
        );
    }
    opaque(&layer, rw, rh);
    let of_video = matches!(mode, "layer" | "black" | "beside" | "flip")
        .then(|| {
            colors
                .as_ref()
                .map(|c| c.get_surface(&layer.surface, &qh, ()))
        })
        .flatten();
    if let Some(c) = of_video.as_ref().filter(|_| say_color) {
        c.set_coefficients_and_range(Coefficients::Bt709, Range::Limited);
    }
    let shown = match mode {
        "layer" | "black" | "beside" | "flip" => &layer,
        "direct" => &root,
        _ => &content,
    };
    let _feedback = dmabuf.get_surface_feedback(&shown.surface, &qh, ());

    // The page, once, for all but `black`.
    let physical = [
        rx as f32 * s.scale as f32,
        ry as f32 * s.scale as f32,
        rw as f32 * s.scale as f32,
        rh as f32 * s.scale as f32,
    ];
    let paint = |to: &(WlBuffer, glow::Framebuffer, usize, Dmabuf),
                 picture: Option<&[glow::Texture; 2]>| {
        // SAFETY: as in `Gl::new`.
        unsafe { gl.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(to.1)) };
        gl.draw(gl.copy, &[page_texture], all, (ww, wh), crop);
        if let Some(p) = picture {
            gl.draw(gl.video, p, physical, (ww, wh), crop);
        }
        // SAFETY: as in `Gl::new`.
        unsafe { gl.gl.flush() };
    };
    if mode == "beside" || mode == "flip" {
        // One picture, for good: nothing of the loop below.
        let half = [physical[2] / 2.0, physical[3] / 2.0];
        let at = [physical[0], physical[1] + half[1] / 2.0];
        if mode == "beside" {
            // SAFETY: as in `Gl::new`.
            unsafe {
                gl.gl
                    .bind_framebuffer(glow::FRAMEBUFFER, Some(windows[0].1))
            };
            gl.draw(gl.copy, &[page_texture], all, (ww, wh), crop);
            gl.draw(
                gl.video,
                &video[0].1,
                [at[0], at[1], half[0], half[1]],
                (ww, wh),
                crop,
            );
            layer
                .subsurface
                .as_ref()
                .unwrap()
                .set_position(rx + rw / 2, ry + rh / 4);
            layer.viewport.set_destination(rw / 2, rh / 2);
            opaque(&layer, rw / 2, rh / 2);
        } else {
            // SAFETY: as in `Gl::new`.
            unsafe {
                gl.gl
                    .bind_framebuffer(glow::FRAMEBUFFER, Some(windows[0].1));
                gl.gl.clear_color(0.0, 0.0, 0.0, 1.0);
                gl.gl.clear(glow::COLOR_BUFFER_BIT);
            }
            gl.draw(gl.video, &video[0].1, physical, (ww, wh), crop);
        }
        // SAFETY: as in `Gl::new`.
        unsafe { gl.gl.finish() };
        let show = |on: &Surface, b: Option<&WlBuffer>| {
            on.surface.attach(b, 0, 0);
            on.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
            presentation.feedback(&on.surface, &qh, b.is_some());
            on.surface.commit();
        };
        println!(
            "beside: left {at:?}, right {:?}, each {half:?}",
            [at[0] + half[0], at[1]]
        );
        let began = Instant::now();
        let mut turn = 0;
        while began.elapsed() < seconds && !s.closed {
            if mode == "beside" && turn == 0 {
                show(&content, Some(&windows[0].0));
                show(&layer, Some(&video[0].0));
            } else if mode == "flip" && turn % 2 == 0 {
                show(&content, Some(&windows[0].0));
                show(&layer, None);
            } else if mode == "flip" {
                show(&layer, Some(&video[0].0));
                show(&content, None);
            }
            root.surface.commit();
            turn += 1;
            let till = Instant::now() + Duration::from_secs(2);
            while Instant::now() < till {
                queue.roundtrip(&mut s).unwrap();
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        println!("{mode}: by picture {}", s.each);
        return;
    }
    if mode != "black" && mode != "direct" {
        paint(&windows[0], None);
        content.surface.attach(Some(&windows[0].0), 0, 0);
        content.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        content.surface.commit();
        s.busy[windows[0].2] = true;
    }
    root.surface.commit();

    let (warm, period) = (Duration::from_millis(1500), Duration::from_secs(1) / fps);
    let began = Instant::now();
    let (mut n, mut late, mut remade) = (0usize, 0u32, false);
    let mut last = began;
    let (mut counted, mut cpu) = (0u32, Duration::ZERO);
    s.frame = true;
    while began.elapsed() < warm + seconds && !s.closed {
        // What has come, or a wait for more of it.
        queue.dispatch_pending(&mut s).unwrap();
        queue.flush().unwrap();
        let due = s.frame && last.elapsed() + Duration::from_millis(5) >= period && mode != "still";
        if !due {
            if let Some(guard) = queue.prepare_read() {
                let mut poll = libc::pollfd {
                    fd: guard.connection_fd().as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // Till the next picture is due, or for what the compositor says: waking for
                // nothing would cost more than what is measured here.
                let end = (warm + seconds).saturating_sub(began.elapsed());
                let wait = if s.frame && mode != "still" {
                    period.saturating_sub(last.elapsed() + Duration::from_millis(5))
                } else {
                    end
                };
                // SAFETY: one descriptor, live.
                let some =
                    unsafe { libc::poll(&mut poll, 1, wait.min(end).as_millis() as i32 + 1) };
                if some > 0 {
                    let _ = guard.read();
                }
            }
            continue;
        }
        if !remade && began.elapsed() > Duration::from_secs(1) {
            remade = true;
            for t in &s.tranches {
                println!(
                    "for this surface: flags {} NV12 {:x?} XR24 {}",
                    t.flags,
                    t.nv12,
                    t.xr24.len()
                );
            }
            if s.tranches.iter().any(|t| {
                t.flags & SCANOUT != 0
                    && !t.nv12.is_empty()
                    && !t.nv12.contains(&video[0].3.modifier)
            }) && modifier.is_none()
            {
                video = make_video(&mut s);
            }
            let scanned = |t: &Tranche| t.flags & SCANOUT != 0 && !t.xr24.is_empty();
            if change
                && s.tranches.iter().any(scanned)
                && !s
                    .tranches
                    .iter()
                    .any(|t| scanned(t) && t.xr24.contains(&windows[0].3.modifier))
            {
                windows = make_windows(&mut s, true);
            }
        }
        let at = Instant::now();
        let p = &video[n % PICTURES];
        let (wl, id) = if mode == "composited" || mode == "direct" {
            let Some(w) = windows.iter().find(|w| !s.busy[w.2]) else {
                late += 1;
                s.frame = false;
                let _ = queue.blocking_dispatch(&mut s);
                s.frame = true;
                continue;
            };
            paint(w, Some(&p.1));
            (&w.0, w.2)
        } else {
            if s.busy[p.2] {
                late += 1;
                let _ = queue.blocking_dispatch(&mut s);
                s.frame = true;
                continue;
            }
            (&p.0, p.2)
        };
        s.busy[id] = true;
        shown.surface.attach(Some(wl), 0, 0);
        shown.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        s.frame = false;
        shown.surface.frame(&qh, ());
        let count = began.elapsed() > warm;
        presentation.feedback(&shown.surface, &qh, count);
        shown.surface.commit();
        n += 1;
        last = at;
        if count {
            counted += 1;
            cpu += at.elapsed();
        }
    }
    println!(
        "{mode} {place} {vw}x{vh} {fps} fps, window {ww}x{wh} of {:?} at {:.3}, video {rw}x{rh}+{rx}+{ry}; states {:?}; colors {:?}",
        s.screen, s.scale, s.states, s.colors
    );
    // Each second's first picture, enough to see when it changes.
    let seconds_of: String = s.each.chars().step_by(fps as usize).collect();
    println!(
        "{counted} pictures in {:.1} s, {late} waits for a buffer, {:.0} us each on the CPU; zero-copy {}, composed {}, discarded {}; refresh {:.2} ms; by second {seconds_of}",
        seconds.as_secs_f32(),
        cpu.as_micros() as f64 / f64::from(counted.max(1)),
        s.zero_copy,
        s.composed,
        s.discarded,
        f64::from(s.refresh) / 1e6
    );
}
