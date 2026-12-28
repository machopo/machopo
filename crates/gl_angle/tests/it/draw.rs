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
        assert_eq!(gl.get_integers(gl::GL_MAX_TEXTURE_SIZE, &mut side), 1);
        assert_eq!(gl.get_integers(gl::GL_MAX_VIEWPORT_DIMS, &mut dims), 2);
        assert!(side[0] >= 2048 && dims.iter().all(|dim| *dim >= 2048));
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        // Two numbers, where there is room for one.
        let mut one = [77; 2];
        let written = gl.get_integers(gl::GL_MAX_VIEWPORT_DIMS, &mut one[..1]);
        assert_eq!(written, 0);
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
            let [red, green, blue, alpha] = mask;
            gl.color_mask(red, green, blue, alpha);
            gl.clear_color(1.0, 1.0, 1.0, 1.0);
            gl.clear(gl::GL_COLOR_BUFFER_BIT);
            let wanted = mask.map(|is_written| if is_written { 255 } else { 7 });
            assert!(read(&mut gl).iter().all(|pixel| *pixel == wanted));
        }
    });
}

/// What is set is told again, in as many numbers as there are, whole or not.
#[test]
fn a_context_tells_what_it_was_told() {
    with_angle(|display| {
        let mut context = display.create_context(WebGl::One).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        gl.clear_color(0.5, -2.0, 0.25, 1.0);
        gl.clear_depth(0.75);
        let mut floats = [7.0; 6];
        let color = gl.get_floats(gl::GL_COLOR_CLEAR_VALUE, &mut floats);
        assert_eq!((color, floats), (4, [0.5, -2.0, 0.25, 1.0, 7.0, 7.0]));
        assert_eq!(gl.get_floats(gl::GL_DEPTH_CLEAR_VALUE, &mut floats), 1);
        assert_eq!(floats[..2], [0.75, -2.0]);
        assert_eq!(gl.get_floats(gl::GL_COLOR_CLEAR_VALUE, &mut floats[..3]), 0);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        gl.stencil_mask_separate(gl::GL_FRONT, 0x8000_0001);
        let mut mask = [0; 4];
        assert_eq!(gl.get_integers(gl::GL_STENCIL_WRITEMASK, &mut mask), 1);
        assert_eq!(mask, [0x8000_0001_u32.cast_signed(), 0, 0, 0]);
        for is_on in [true, false] {
            if is_on {
                gl.enable(gl::GL_SCISSOR_TEST);
            } else {
                gl.disable(gl::GL_SCISSOR_TEST);
            }
            assert_eq!(gl.is_enabled(gl::GL_SCISSOR_TEST), is_on);
            gl.depth_mask(is_on);
            gl.get_integers(gl::GL_DEPTH_WRITEMASK, &mut mask);
            assert_eq!(mask[0], i32::from(is_on));
        }
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        // Nothing is of that name.
        assert_eq!(gl.get_integers(5, &mut mask), 0);
        assert!(!gl.is_enabled(5));
        assert_eq!(gl.get_error(), gl::GL_INVALID_ENUM);
    });
}

/// By a renderbuffer with several samples a pixel, in either version.
#[test]
fn samples_are_resolved() {
    with_angle(|display| {
        for webgl in [WebGl::One, WebGl::Two] {
            let mut context = display.create_context(webgl).unwrap();
            let mut gl = display.make_current(&mut context).unwrap();
            gl.enable_drawing_buffers();
            let texture = picture(&mut gl, Some(&[7; BYTES]));
            let [drawn, resolved] = [(); 2].map(|()| gl.create_framebuffer());
            let (target, color) = (gl::GL_RENDERBUFFER, gl::GL_COLOR_ATTACHMENT0);
            for (at, format) in [
                (color, gl::GL_RGBA8),
                (gl::GL_DEPTH_STENCIL_ATTACHMENT, gl::GL_DEPTH24_STENCIL8),
            ] {
                let samples = gl.create_renderbuffer();
                gl.bind_framebuffer(gl::GL_FRAMEBUFFER, drawn);
                gl.bind_renderbuffer(target, samples);
                gl.renderbuffer_storage_multisample(target, 4, format, SIDE, SIDE);
                gl.framebuffer_renderbuffer(gl::GL_FRAMEBUFFER, at, target, samples);
            }
            let status = gl.check_framebuffer_status(gl::GL_FRAMEBUFFER);
            assert_eq!(status, gl::GL_FRAMEBUFFER_COMPLETE, "{webgl:?}");
            let mut samples = [0];
            gl.get_integers(gl::GL_SAMPLES, &mut samples);
            assert_eq!(samples, [4]);
            gl.clear_color(1.0, 0.0, 1.0, 0.0);
            gl.clear(gl::GL_COLOR_BUFFER_BIT);
            gl.bind_framebuffer(gl::GL_DRAW_FRAMEBUFFER, resolved);
            let texture_2d = gl::GL_TEXTURE_2D;
            gl.framebuffer_texture_2d(gl::GL_DRAW_FRAMEBUFFER, color, texture_2d, texture, 0);
            gl.resolve_framebuffer(SIDE, SIDE);
            gl.bind_framebuffer(gl::GL_FRAMEBUFFER, resolved);
            let pixels = read(&mut gl);
            assert!(pixels.iter().all(|pixel| *pixel == [255, 0, 255, 0]));
            // To itself.
            gl.resolve_framebuffer(SIDE, SIDE);
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION, "{webgl:?}");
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
            gl.color_mask(false, false, false, false);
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
