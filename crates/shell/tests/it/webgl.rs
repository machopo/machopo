//! What draws WebGL, in a whole machopo: its GPU process is in its sandbox.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, mpsc};

use gfx::{Color, RectF, Size};
use gl_angle::{Current, gl};
use protocol::gpu_channel::WebGlDrivers;
use protocol::viz::{
    CompositorRenderPass, DrawQuad, Mailbox, Material, RenderPassId, ResourceFormat, ResourceId,
    SharedImage, SharedQuadState, TransferableResource,
};
use viz::DirectRenderer as _;

use crate::automation_pipe::{Browser, GPU_PROCESS};

/// What is said of ANGLE as machopo starts, if it is to be opened: on macOS it is only
/// once a page draws.
const OPENS: &str = if cfg!(target_os = "macos") {
    "WebGL is opened once there is something to draw"
} else {
    "WebGL can be drawn"
};

/// ANGLE is opened if a switch says so, and machopo goes on in either case.
#[test]
fn webgls_driver_is_opened_if_a_switch_says_so() {
    for (switches, opens) in [(&["--webgl=any"][..], true), (&[], false)] {
        let log = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("shell-webgl-{opens}.log"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_machopo"));
        command
            .args(["--remote-debugging-pipe", "--headless", GPU_PROCESS])
            .arg(shell::DISABLE_ACCELERATED_VIDEO_DECODE_SWITCH)
            .args(switches)
            .env("RUST_LOG", "viz=info")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap());
        let mut browser = Browser::started(&mut command);
        browser.attach();
        browser.capture();
        assert!(browser.end().success());
        let said = std::fs::read_to_string(&log).unwrap();
        assert_eq!(said.contains(OPENS), opens, "{said}");
        let is_open = said.contains("WebGL can be drawn");
        assert_eq!(is_open, opens && !cfg!(target_os = "macos"), "{said}");
        assert!(!said.contains("there is no WebGL"), "{said}");
    }
}

/// On Linux both drivers are open when the process enters its sandbox, on macOS none is.
/// In there WebGL's compiles a shader, makes a context and is given memory of Viz's, and
/// Viz draws what is in it.
#[test]
fn webgl_is_drawn_and_shown_in_the_sandbox() {
    const INSIDE: &str = "MACHOPO_TEST_IN_THE_GPU_SANDBOX";
    if std::env::var_os(INSIDE).is_none() {
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture"])
            .arg("webgl::webgl_is_drawn_and_shown_in_the_sandbox")
            .env(INSIDE, "1")
            .status()
            .unwrap();
        assert!(status.success(), "{status}");
        return;
    }
    #[cfg(target_os = "macos")]
    assert!(matches!(
        shell::gpu_sandbox::enter([]),
        Ok(viz::GpuSandbox::BeforeViz)
    ));
    const SIZE: Size = Size::new(64, 48);
    let images = viz::GpuSharedImages::new();
    let mut renderer = viz::WgpuRenderer::offscreen(SIZE, Arc::clone(&images)).unwrap();
    let webgl = viz::WebGl::new(Arc::clone(&images), viz::WatchedThread::default(), |_| {});
    webgl.open(WebGlDrivers::Any);
    #[cfg(target_os = "linux")]
    shell::gpu_sandbox::linux::enter_or_end();
    assert!(std::fs::File::open("/etc/passwd").is_err(), "it is outside");

    let (show, shown) = mpsc::channel();
    assert!(webgl.post(move |display| {
        let pictures = viz::WebGlPictures::new(display, images);
        let mut context = display.create_context(gl_angle::WebGl::Two).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        for red in [10, 20, 30] {
            let picture = pictures.next(&mut gl, SIZE).unwrap();
            draw(&mut gl, picture.texture(), SIZE, red);
            show.send((red, pictures.show(&mut gl, picture).unwrap()))
                .unwrap();
        }
    }));
    let area = RectF::new(0.0, 0.0, SIZE.width as f32, SIZE.height as f32);
    let mut drawn = 0;
    for (red, image) in shown {
        drawn += 1;
        let id = ResourceId(drawn);
        let quad = DrawQuad {
            rect: area,
            shared_quad_state: 0,
            material: Material::Texture {
                resource_id: id,
                tex_coord_rect: area,
                nearest_neighbor: true,
            },
        };
        let pass = CompositorRenderPass {
            filters: Vec::new(),
            backdrop_filters: Vec::new(),
            backdrop_filter_bounds: None,
            id: RenderPassId(1),
            output_rect: area,
            damage_rect: area,
            shared_quad_state_list: vec![SharedQuadState::default()],
            quad_list: vec![quad],
        };
        let resource = TransferableResource {
            id,
            size: SIZE,
            format: ResourceFormat::Rgba8Premul,
            shared_image: SharedImage::from_mailbox(Mailbox(1)),
        };
        let copy = renderer.draw_frame_and_copy(&viz::AggregatedFrame {
            render_pass_list: vec![pass],
            resources: HashMap::from([(id, &resource)]),
            images: HashMap::from([(id, &image)]),
            videos: HashMap::new(),
            background_color: Color::WHITE,
            size_in_pixels: SIZE,
            embedded: HashSet::new(),
        });
        let pixels = copy.map_err(|_| "no copy").unwrap().pixels;
        let pixels = pixels.as_chunks::<4>().0;
        let row = |y| (0..SIZE.width).map(move |x| [red, x as u8, y as u8, 255]);
        let all: Vec<_> = (0..SIZE.height).flat_map(row).collect();
        assert!(pixels == all, "{:?}", &pixels[..2]);
    }
    assert_eq!(drawn, 3);
}

/// Draws all of `texture`: as red as `red`, the rest by where a pixel is.
fn draw(gl: &mut Current<'_>, texture: u32, size: Size, red: u8) {
    const VERTICES: &str = "#version 300 es
        void main() {
            vec2 at = vec2(gl_VertexID == 1 ? 3 : -1, gl_VertexID == 2 ? 3 : -1);
            gl_Position = vec4(at, 0, 1);
        }";
    let color = format!(
        "#version 300 es
        precision highp float;
        out vec4 color;
        void main() {{
            color = vec4({red}, floor(gl_FragCoord.xy), 255) / 255.0;
        }}"
    );
    let program = gl.create_program();
    for (kind, source) in [
        (gl::GL_VERTEX_SHADER, VERTICES),
        (gl::GL_FRAGMENT_SHADER, &color),
    ] {
        let shader = gl.create_shader(kind);
        gl.shader_source(shader, source);
        gl.compile_shader(shader);
        gl.attach_shader(program, shader);
    }
    gl.link_program(program);
    gl.use_program(program);
    let framebuffer = gl.create_framebuffer();
    gl.bind_framebuffer(gl::GL_FRAMEBUFFER, framebuffer);
    gl.framebuffer_texture_2d(
        gl::GL_FRAMEBUFFER,
        gl::GL_COLOR_ATTACHMENT0,
        gl::GL_TEXTURE_2D,
        texture,
        0,
    );
    gl.viewport(0, 0, size.width as i32, size.height as i32);
    gl.draw_arrays(gl::GL_TRIANGLES, 0, 3);
    assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
}
