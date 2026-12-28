//! What makes no sense is an error, does nothing, and touches no memory that
//! isn't its own.

use gl_angle::{Context, Current, Display, WebGl, gl};

use crate::angle::{BYTES, SIDE, picture, program, program_of, read, triangle, with_angle};

/// `GL_INT`.
const INT: u32 = 0x1404;

fn webgl2(display: &Display) -> Context {
    display.create_context(WebGl::Two).unwrap()
}

fn read_to(gl: &mut Current<'_>, pixels: &mut [u8]) {
    let (format, kind) = (gl::GL_RGBA, gl::GL_UNSIGNED_BYTE);
    gl.read_pixels(0, 0, SIDE, SIDE, format, kind, pixels);
}

#[test]
fn a_slice_that_is_too_short() {
    with_angle(|display| {
        let mut context = webgl2(display);
        let mut gl = display.make_current(&mut context).unwrap();
        picture(&mut gl, None);
        let mut pixels = vec![0x55; BYTES];
        read_to(&mut gl, &mut pixels[..BYTES - 1]);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        read_to(&mut gl, &mut []);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        assert!(pixels.iter().all(|byte| *byte == 0x55));

        for pixels in [&pixels[..BYTES - 1], &[]] {
            gl.tex_image_2d(
                gl::GL_TEXTURE_2D,
                0,
                gl::GL_RGBA as i32,
                SIDE,
                SIDE,
                0,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
                Some(pixels),
            );
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        }
        assert!(read(&mut gl).iter().all(|pixel| *pixel == [0; 4]));
    });
}

/// With a buffer bound for pixels, an address is a distance into it.
#[test]
fn a_slice_while_a_buffer_is_bound_for_pixels() {
    with_angle(|display| {
        let mut context = webgl2(display);
        let mut gl = display.make_current(&mut context).unwrap();
        picture(&mut gl, None);
        let mut pixels = vec![0x55; BYTES];
        for target in [gl::GL_PIXEL_PACK_BUFFER, gl::GL_PIXEL_UNPACK_BUFFER] {
            let buffer = gl.create_buffer();
            gl.bind_buffer(target, buffer);
            gl.buffer_data(target, &vec![0; BYTES], gl::GL_STATIC_DRAW);
        }
        read_to(&mut gl, &mut pixels);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        assert!(pixels.iter().all(|byte| *byte == 0x55));
        gl.tex_image_2d(
            gl::GL_TEXTURE_2D,
            0,
            gl::GL_RGBA as i32,
            SIDE,
            SIDE,
            0,
            gl::GL_RGBA,
            gl::GL_UNSIGNED_BYTE,
            Some(&pixels),
        );
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
    });
}

#[test]
fn an_array_that_is_in_no_buffer() {
    with_angle(|display| {
        for webgl in [WebGl::One, WebGl::Two] {
            let mut context = display.create_context(webgl).unwrap();
            let mut gl = display.make_current(&mut context).unwrap();
            let array = [0f32; 6];
            let address = array.as_ptr().addr();
            gl.vertex_attrib_pointer(0, 2, gl::GL_FLOAT, false, 0, address);
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION, "{webgl:?}");
        }
        // One of whole numbers may be set, but nothing is drawn by it.
        let mut context = webgl2(display);
        let mut gl = display.make_current(&mut context).unwrap();
        picture(&mut gl, None);
        let program = program_of(
            &mut gl,
            "#version 300 es
            in ivec2 at; void main() { gl_Position = vec4(at, 0, 1); }",
            "#version 300 es
            out mediump vec4 color; void main() { color = vec4(1.0); }",
        );
        gl.use_program(program);
        let array = [-1, -1, 3, -1, -1, 3];
        let address = array.as_ptr().addr();
        gl.vertex_attrib_i_pointer(0, 2, INT, 0, address);
        gl.enable_vertex_attrib_array(0);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        gl.draw_arrays(gl::GL_TRIANGLES, 0, 3);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        assert!(read(&mut gl).iter().all(|pixel| *pixel == [0; 4]));
        // Nor is it set in an array of the page's.
        let own = gl.create_vertex_array();
        gl.bind_vertex_array(own);
        gl.vertex_attrib_i_pointer(0, 2, INT, 0, address);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        // The same numbers from a buffer are drawn.
        let buffer = gl.create_buffer();
        gl.bind_buffer(gl::GL_ARRAY_BUFFER, buffer);
        let numbers = array.map(i32::to_ne_bytes);
        gl.buffer_data(
            gl::GL_ARRAY_BUFFER,
            numbers.as_flattened(),
            gl::GL_STATIC_DRAW,
        );
        gl.vertex_attrib_i_pointer(0, 2, INT, 0, 0);
        gl.enable_vertex_attrib_array(0);
        gl.draw_arrays(gl::GL_TRIANGLES, 0, 3);
        assert!(read(&mut gl).iter().all(|pixel| *pixel == [255; 4]));
    });
}

/// The numbers of the page's own buffer, in 255ths, and another page's.
const OWN: [u8; 3] = [51, 102, 153];
const ANOTHERS: u8 = 204;

fn numbers(of: &[u8]) -> Vec<u8> {
    of.iter()
        .flat_map(|byte| (f32::from(*byte) / 255.0).to_ne_bytes())
        .collect()
}

/// A picture, and a buffer of `OWN`'s numbers, each vertex a point of its own whose color
/// is its number.
fn points(display: &mut Display) -> Context {
    let mut context = webgl2(display);
    let mut gl = display.make_current(&mut context).unwrap();
    picture(&mut gl, None);
    let program = program_of(
        &mut gl,
        &format!(
            "#version 300 es
            layout(location = 0) in float number;
            out float shown;
            void main() {{
                ivec2 at = ivec2(gl_VertexID % {SIDE}, gl_VertexID / {SIDE} % {SIDE});
                gl_Position = vec4((vec2(at) + 0.5) / {SIDE}.0 * 2.0 - 1.0, 0.0, 1.0);
                gl_PointSize = 1.0;
                shown = number;
            }}"
        ),
        "#version 300 es
        precision highp float;
        in float shown;
        out vec4 color;
        void main() { color = vec4(shown); }",
    );
    gl.use_program(program);
    let buffer = gl.create_buffer();
    gl.bind_buffer(gl::GL_ARRAY_BUFFER, buffer);
    gl.buffer_data(gl::GL_ARRAY_BUFFER, &numbers(&OWN), gl::GL_STATIC_DRAW);
    gl.enable_vertex_attrib_array(0);
    context
}

/// Either nothing is drawn, or what the shader is given for the vertices
/// beyond the end is zeros, ones, or from elsewhere in the same buffer:
/// WebGL allows both, and which it is depends on the driver.
///
/// On Direct3D 11, which has 32 bits for how far a vertex is, ANGLE gives up the context
/// that asks for one beyond that, and no other: on purpose, as for all that goes wrong in
/// a WebGL's context and no page should bring about.
#[test]
fn a_draw_beyond_the_buffers_end_sees_nothing_of_anothers() {
    with_angle(|display| {
        // Another page's numbers, before and after.
        let mut others: Vec<Context> = (0..2)
            .map(|_| {
                let mut context = webgl2(display);
                let mut gl = display.make_current(&mut context).unwrap();
                for length in [4, 64, 1024, 65536] {
                    let buffer = gl.create_buffer();
                    gl.bind_buffer(gl::GL_ARRAY_BUFFER, buffer);
                    let numbers = numbers(&vec![ANOTHERS; length]);
                    gl.buffer_data(gl::GL_ARRAY_BUFFER, &numbers, gl::GL_STATIC_DRAW);
                }
                gl.finish();
                context
            })
            .collect();
        let mut context = points(display);
        for offset in [0, 8, 12, 4096] {
            for first in [0, 1, 1024, 65536, i32::MAX - SIDE * SIDE] {
                let mut gl = display.make_current(&mut context).unwrap();
                gl.vertex_attrib_pointer(0, 1, gl::GL_FLOAT, false, 0, offset);
                gl.clear(gl::GL_COLOR_BUFFER_BIT);
                gl.draw_arrays(gl::GL_POINTS, first, SIDE * SIDE);
                if gl.get_graphics_reset_status() != gl::GL_NO_ERROR {
                    let from = first as u64 * 4 + offset as u64;
                    let is_too_far = u32::try_from(from).is_err();
                    assert!(cfg!(windows) && is_too_far, "vertex {first} at {offset}");
                    context = points(display);
                    continue;
                }
                let error = gl.get_error();
                assert!([gl::GL_NO_ERROR, gl::GL_INVALID_OPERATION].contains(&error));
                for (at, [shown, ..]) in read(&mut gl).into_iter().enumerate() {
                    assert!(
                        [0, 255].contains(&shown) || OWN.contains(&shown),
                        "{shown} at {at}, from vertex {first} at {offset}"
                    );
                }
            }
        }
        // And the ones that are there are what they are.
        let mut gl = display.make_current(&mut context).unwrap();
        let mut shown = |kind, normalized, stride, offset, count| {
            gl.vertex_attrib_pointer(0, 1, kind, normalized, stride, offset);
            gl.clear(gl::GL_COLOR_BUFFER_BIT);
            gl.draw_arrays(gl::GL_POINTS, 0, count);
            let [a, b, c, d, ..] = read(&mut gl)[..] else {
                unreachable!("a picture is larger")
            };
            [a, b, c, d].map(|[byte, ..]| byte)
        };
        let [first, second, third] = OWN;
        assert_eq!(
            shown(gl::GL_FLOAT, false, 0, 0, 3),
            [first, second, third, 0]
        );
        assert_eq!(shown(gl::GL_FLOAT, false, 0, 4, 2), [second, third, 0, 0]);
        assert_eq!(shown(gl::GL_FLOAT, false, 8, 0, 2), [first, third, 0, 0]);
        // The bytes of the first: 0.2 is 0x3E4CCCCD.
        let bytes = 0.2f32.to_ne_bytes();
        assert_eq!(shown(gl::GL_UNSIGNED_BYTE, true, 0, 0, 4), bytes);
        assert_eq!(shown(gl::GL_UNSIGNED_BYTE, false, 0, 0, 4), [255; 4]);
        for context in &mut others {
            let mut gl = display.make_current(context).unwrap();
            picture(&mut gl, None);
            gl.clear_color(1.0, 0.0, 0.0, 1.0);
            gl.clear(gl::GL_COLOR_BUFFER_BIT);
            assert!(read(&mut gl).iter().all(|pixel| *pixel == [255, 0, 0, 255]));
        }
    });
}

#[test]
fn a_draw_that_makes_no_sense() {
    with_angle(|display| {
        let mut context = webgl2(display);
        let mut gl = display.make_current(&mut context).unwrap();
        picture(&mut gl, None);
        let program = program(&mut gl, "vec4(1.0)");
        gl.use_program(program);
        triangle(&mut gl);
        let mut draw = |mode, first, count| {
            gl.draw_arrays(mode, first, count);
            gl.get_error()
        };
        assert_eq!(draw(gl::GL_TRIANGLES, -1, 3), gl::GL_INVALID_VALUE);
        assert_eq!(draw(gl::GL_TRIANGLES, 0, -3), gl::GL_INVALID_VALUE);
        assert_eq!(draw(77, 0, 3), gl::GL_INVALID_ENUM);
        assert!(read(&mut gl).iter().all(|pixel| *pixel == [0; 4]));
        // An array turned on with no buffer behind it.
        gl.enable_vertex_attrib_array(1);
        gl.draw_arrays(gl::GL_TRIANGLES, 0, 3);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
    });
}

#[test]
fn a_number_that_was_not_given() {
    with_angle(|display| {
        let mut context = webgl2(display);
        let mut gl = display.make_current(&mut context).unwrap();
        gl.bind_texture(gl::GL_TEXTURE_2D, 77);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        gl.bind_buffer(gl::GL_ARRAY_BUFFER, 77);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        gl.use_program(77);
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
        gl.shader_source(77, "");
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
        assert_eq!(gl.get_shader_info_log(77), "");
        assert_eq!(gl.get_program_info_log(77), "");
        assert_ne!(gl.get_error(), gl::GL_NO_ERROR);
        // Deleting what isn't there is no error.
        while gl.get_error() != gl::GL_NO_ERROR {}
        gl.delete_texture(77);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
    });
}

#[test]
fn what_was_deleted_is_gone() {
    with_angle(|display| {
        let mut context = webgl2(display);
        let mut gl = display.make_current(&mut context).unwrap();
        let (buffer, texture) = (gl.create_buffer(), gl.create_texture());
        let framebuffer = gl.create_framebuffer();
        let program = program(&mut gl, "vec4(1.0)");
        let shader = gl.create_shader(gl::GL_VERTEX_SHADER);
        for (gone, wanted) in [
            (false, [gl::GL_NO_ERROR; 5]),
            (
                true,
                [
                    gl::GL_INVALID_OPERATION,
                    gl::GL_INVALID_OPERATION,
                    gl::GL_INVALID_OPERATION,
                    gl::GL_INVALID_VALUE,
                    gl::GL_INVALID_VALUE,
                ],
            ),
        ] {
            if gone {
                gl.use_program(0);
                gl.delete_buffer(buffer);
                gl.delete_texture(texture);
                gl.delete_framebuffer(framebuffer);
                gl.delete_program(program);
                gl.delete_shader(shader);
                assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
            }
            gl.bind_buffer(gl::GL_ARRAY_BUFFER, buffer);
            let of_buffer = gl.get_error();
            gl.bind_texture(gl::GL_TEXTURE_2D, texture);
            let of_texture = gl.get_error();
            gl.bind_framebuffer(gl::GL_FRAMEBUFFER, framebuffer);
            let of_framebuffer = gl.get_error();
            gl.use_program(program);
            let of_program = gl.get_error();
            gl.compile_shader(shader);
            let of_shader = gl.get_error();
            let found = [of_buffer, of_texture, of_framebuffer, of_program, of_shader];
            assert_eq!(found, wanted, "deleted: {gone}");
        }
    });
}

#[test]
fn a_parameter_that_webgl_has_not() {
    with_angle(|display| {
        let mut context = webgl2(display);
        let mut gl = display.make_current(&mut context).unwrap();
        let program = program(&mut gl, "vec4(1.0)");
        // Three numbers, where it has room for one.
        let size = gl.get_program_parameter(program, gl::GL_COMPUTE_WORK_GROUP_SIZE);
        assert_eq!(size, 0);
        assert_ne!(gl.get_error(), gl::GL_NO_ERROR);
    });
}

/// By WebGL's rules, and only what its version has.
#[test]
fn what_opengl_es_has_and_webgl_has_not() {
    with_angle(|display| {
        let mut context = webgl2(display);
        let mut gl = display.make_current(&mut context).unwrap();
        triangle(&mut gl);
        gl.vertex_attrib_pointer(0, 2, gl::GL_FLOAT, false, 256, 0);
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);

        let mut context = display.create_context(WebGl::One).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        let shader = gl.create_shader(gl::GL_VERTEX_SHADER);
        gl.shader_source(
            shader,
            "#version 300 es\nvoid main() { gl_Position = vec4(1.0); }",
        );
        gl.compile_shader(shader);
        assert_eq!(gl.get_shader_parameter(shader, gl::GL_COMPILE_STATUS), 0);
        // An extension that no one asked for.
        let shader = gl.create_shader(gl::GL_FRAGMENT_SHADER);
        gl.shader_source(
            shader,
            "#extension GL_OES_standard_derivatives : require\nvoid main() {}",
        );
        gl.compile_shader(shader);
        assert_eq!(gl.get_shader_parameter(shader, gl::GL_COMPILE_STATUS), 0);
    });
}
