//! WebGL drawn as a page's is to be, and shown by Viz, for the tests that do it in the GPU
//! process's sandbox.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, mpsc};

use gfx::{Color, RectF, Size};
use gl_angle::{Current, gl};
use protocol::viz::{
    CompositorRenderPass, DrawQuad, Mailbox, Material, RenderPassId, ResourceFormat, ResourceId,
    SharedImage, SharedQuadState, TransferableResource,
};
use viz::DirectRenderer as _;

pub(crate) const SIZE: Size = Size::new(64, 48);

/// Has `webgl`, which is open, draw pictures of [`SIZE`], which `renderer` shows: each is
/// there, to the pixel.
pub(crate) fn draws_and_shows(
    webgl: &viz::WebGl,
    images: Arc<viz::GpuSharedImages>,
    renderer: &mut viz::WgpuRenderer,
) {
    let (show, shown) = mpsc::channel();
    assert!(webgl.post(move |display| {
        let pictures = viz::WebGlPictures::new(display, images, true);
        let mut context = display.create_context(gl_angle::WebGl::Two).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        for red in [10, 20, 30] {
            let picture = pictures.next(&mut gl, SIZE).unwrap();
            draw(&mut gl, picture.texture(), SIZE, red);
            show.send((
                red,
                pictures
                    .show(&mut gl, picture, gfx::PredefinedColorSpace::Srgb)
                    .unwrap(),
            ))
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
            backdrop_mask: None,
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
        // OpenGL's first is the lowest.
        let all: Vec<_> = (0..SIZE.height).rev().flat_map(row).collect();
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
