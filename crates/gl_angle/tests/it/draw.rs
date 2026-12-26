//! What is drawn is what was asked for.

use gl_angle::{WebGl, gl};

use crate::angle::{BYTES, SIDE, picture, program, read, triangle, with_angle};

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

#[test]
fn a_triangle() {
    with_angle(|display| {
        for webgl in [WebGl::One, WebGl::Two] {
            let mut context = display.create_context(webgl).unwrap();
            let mut gl = display.make_current(&mut context).unwrap();
            picture(&mut gl, None);
            let blue = program(&mut gl, "vec4(0.0, 0.0, 1.0, 1.0)");
            triangle(&mut gl);
            gl.clear_color(1.0, 0.0, 0.0, 1.0);
            gl.clear(gl::GL_COLOR_BUFFER_BIT);
            gl.use_program(blue);
            gl.draw_arrays(gl::GL_TRIANGLES, 0, 3);
            for (at, pixel) in read(&mut gl).into_iter().enumerate() {
                let (x, y) = (at as i32 % SIDE, at as i32 / SIDE);
                // The diagonal's own pixels may be either.
                match x + y - (SIDE - 1) {
                    ..0 => assert_eq!(pixel, BLUE, "{webgl:?}: {x}, {y}"),
                    0 => assert!([BLUE, RED].contains(&pixel), "{webgl:?}: {x}, {y}"),
                    1.. => assert_eq!(pixel, RED, "{webgl:?}: {x}, {y}"),
                }
            }
        }
    });
}

#[test]
fn a_texture_holds_the_pixels_it_was_given() {
    with_angle(|display| {
        let mut context = display.create_context(WebGl::Two).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        let pixels: Vec<u8> = (0..BYTES).map(|at| (at * 7 % 251) as u8).collect();
        picture(&mut gl, Some(&pixels));
        assert_eq!(read(&mut gl).as_flattened(), pixels);
    });
}

/// Not what was in that memory before, which may be another page's.
#[test]
fn memory_that_nothing_was_drawn_to_is_zeros() {
    with_angle(|display| {
        for _ in 0..8 {
            let mut before = display.create_context(WebGl::Two).unwrap();
            let mut gl = display.make_current(&mut before).unwrap();
            picture(&mut gl, Some(&[0xAB; BYTES]));
            gl.finish();
            drop(before);
            let mut context = display.create_context(WebGl::Two).unwrap();
            let mut gl = display.make_current(&mut context).unwrap();
            picture(&mut gl, None);
            assert!(read(&mut gl).iter().all(|pixel| *pixel == [0; 4]));
        }
    });
}

#[test]
fn a_shader_that_is_wrong_says_why() {
    with_angle(|display| {
        let mut context = display.create_context(WebGl::Two).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        let shader = gl.create_shader(gl::GL_FRAGMENT_SHADER);
        gl.shader_source(shader, "void main() { what; }");
        gl.compile_shader(shader);
        assert_eq!(gl.get_shader_parameter(shader, gl::GL_COMPILE_STATUS), 0);
        let why = gl.get_shader_info_log(shader);
        assert!(why.contains("'what' : undeclared identifier"), "{why}");
        // Linked without one.
        let program = gl.create_program();
        gl.link_program(program);
        assert_eq!(gl.get_program_parameter(program, gl::GL_LINK_STATUS), 0);
        assert_ne!(gl.get_program_info_log(program), "");
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
    });
}
