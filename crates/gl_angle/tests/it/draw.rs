//! What is drawn is what was asked for.

use gl_angle::{ActiveInfo, Current, WebGl, gl};

use crate::angle::{BYTES, SIDE, picture, program, program_of, read, triangle, with_angle};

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

/// The corners of `triangle`, written in parts to a buffer that was only made as long.
#[test]
fn a_buffer_that_is_filled_later() {
    with_angle(|display| {
        let mut context = display.create_context(WebGl::Two).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        picture(&mut gl, None);
        let blue = program(&mut gl, "vec4(0.0, 0.0, 1.0, 1.0)");
        gl.use_program(blue);
        triangle(&mut gl);
        let mut is_blue = |change: &mut dyn FnMut(&mut Current<'_>)| {
            change(&mut gl);
            gl.clear(gl::GL_COLOR_BUFFER_BIT);
            gl.draw_arrays(gl::GL_TRIANGLES, 0, 3);
            let pixels = read(&mut gl);
            [pixels[0], pixels[pixels.len() - 1]].map(|pixel| pixel == BLUE)
        };
        assert_eq!(is_blue(&mut |_| {}), [true, false]);
        // All three in the middle: there is nothing in between.
        let zeros = &mut |gl: &mut Current<'_>| {
            gl.buffer_data_of_zeros(gl::GL_ARRAY_BUFFER, 24, gl::GL_STATIC_DRAW);
        };
        assert_eq!(is_blue(zeros), [false, false]);
        // The upper right half this time.
        let corners = [1f32, 1., -1., 1., 1., -1.].map(f32::to_ne_bytes);
        let (first, rest) = corners.as_flattened().split_at(8);
        let filled = &mut |gl: &mut Current<'_>| {
            gl.buffer_sub_data(gl::GL_ARRAY_BUFFER, 8, rest);
            gl.buffer_sub_data(gl::GL_ARRAY_BUFFER, 0, first);
        };
        assert_eq!(is_blue(filled), [false, true]);
        // And not if it isn't read.
        let off = &mut |gl: &mut Current<'_>| gl.disable_vertex_attrib_array(0);
        assert_eq!(is_blue(off), [false, false]);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
    });
}

#[test]
fn a_programs_attributes_and_the_contexts_limits() {
    with_angle(|display| {
        let mut context = display.create_context(WebGl::Two).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        let program = program_of(
            &mut gl,
            "attribute vec2 at; attribute mat3 turned; attribute float unused;
            void main() { gl_Position = vec4(turned * vec3(at, 1.0), 1.0); }",
            "void main() {}",
        );
        let count = gl.get_program_parameter(program, gl::GL_ACTIVE_ATTRIBUTES);
        let mut found: Vec<_> = (0..count as u32)
            .map(|index| gl.get_active_attrib(program, index).unwrap())
            .collect();
        found.sort_by(|one, other| one.name.cmp(&other.name));
        let [at, turned] = &found[..] else {
            panic!("{found:?}")
        };
        // By OpenGL's numbers: `GL_FLOAT_VEC2`, `GL_FLOAT_MAT3`.
        let known = |info: &ActiveInfo| (info.name.clone(), info.kind, info.size);
        assert_eq!(known(at), ("at".into(), 0x8B50, 1));
        assert_eq!(known(turned), ("turned".into(), 0x8B5B, 1));
        assert!(at.location >= 0 && turned.location >= 0);
        assert_ne!(at.location, turned.location);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        assert_eq!(gl.get_active_attrib(program, 2), None);
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
        assert_eq!(gl.get_active_attrib(77, 0), None);
        while gl.get_error() != gl::GL_NO_ERROR {}

        let (mut side, mut dims) = ([0], [0; 2]);
        gl.get_integers(gl::GL_MAX_TEXTURE_SIZE, &mut side);
        gl.get_integers(gl::GL_MAX_VIEWPORT_DIMS, &mut dims);
        assert!(side[0] >= 2048 && dims.iter().all(|dim| *dim >= 2048));
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        // Two numbers, where there is room for one.
        let mut one = [77; 2];
        gl.get_integers(gl::GL_MAX_VIEWPORT_DIMS, &mut one[..1]);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        assert_eq!(one, [77; 2]);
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

/// What is masked stays as it was, whether it is drawn or cleared.
#[test]
fn only_the_colors_that_are_asked_for_are_written() {
    with_angle(|display| {
        let mut context = display.create_context(WebGl::One).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        for bits in 0..16u32 {
            picture(&mut gl, Some(&[7; BYTES]));
            let mask = [1, 2, 4, 8].map(|bit| bits & bit != 0);
            gl.color_mask(mask);
            gl.clear_color(1.0, 1.0, 1.0, 1.0);
            gl.clear(gl::GL_COLOR_BUFFER_BIT);
            let wanted = mask.map(|is_written| if is_written { 255 } else { 7 });
            assert!(read(&mut gl).iter().all(|pixel| *pixel == wanted));
        }
    });
}

/// What the page has bound, and how it has things drawn, has no part in it.
#[test]
fn a_texture_is_copied_to_another() {
    with_angle(|display| {
        for webgl in [WebGl::One, WebGl::Two] {
            let mut context = display.create_context(webgl).unwrap();
            let mut gl = display.make_current(&mut context).unwrap();
            let pixels: Vec<u8> = (0..BYTES).map(|at| (at * 7 % 251) as u8).collect();
            let from = picture(&mut gl, Some(&pixels));
            let to = picture(&mut gl, None);
            let bound = gl.create_texture();
            gl.bind_texture(gl::GL_TEXTURE_2D, bound);
            gl.color_mask([false; 4]);
            gl.viewport(0, 0, 1, 1);
            gl.copy_texture(from, to, SIDE, SIDE);
            assert_eq!(read(&mut gl).as_flattened(), pixels, "{webgl:?}");
            // One that isn't there, and more than there is.
            for (from, width) in [(from + 1000, SIDE), (from, SIDE + 1), (from, -1)] {
                gl.copy_texture(from, to, width, SIDE);
                assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE, "{webgl:?}");
            }
            gl.copy_texture(from, from, SIDE, SIDE);
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION, "{webgl:?}");
        }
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
