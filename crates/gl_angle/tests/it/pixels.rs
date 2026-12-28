//! Pixels that go to textures and come from what is drawn, and what is told of both.

use gl_angle::{Current, gl};

use crate::angle::{SIDE, in_each, picture, read};

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const FLAT: u32 = gl::GL_TEXTURE_2D;
const RGBA: u32 = gl::GL_RGBA;
const BYTE: u32 = gl::GL_UNSIGNED_BYTE;

fn cleared(gl: &mut Current<'_>, [red, green, blue, alpha]: [u8; 4]) {
    let [red, green, blue, alpha] = [red, green, blue, alpha].map(|byte| f32::from(byte) / 255.0);
    gl.clear_color(red, green, blue, alpha);
    gl.clear(gl::GL_COLOR_BUFFER_BIT);
}

/// The one that is bound.
fn framebuffer(gl: &mut Current<'_>) -> u32 {
    let mut bound = [0];
    gl.get_integers(gl::GL_FRAMEBUFFER_BINDING, &mut bound);
    bound[0].cast_unsigned()
}

fn width(gl: &mut Current<'_>, level: i32) -> i32 {
    let mut width = [0];
    gl.get_tex_level_integers(FLAT, level, gl::GL_TEXTURE_WIDTH, &mut width);
    width[0]
}

/// The one that is bound has pixels at `at` that the others haven't.
fn is_red_at(gl: &mut Current<'_>, at: &[[i32; 2]], others: [u8; 4]) {
    for (index, pixel) in read(gl).into_iter().enumerate() {
        let place = [index as i32 % SIDE, index as i32 / SIDE];
        let wanted = if at.contains(&place) { RED } else { others };
        assert_eq!(pixel, wanted, "{place:?}");
    }
}

#[test]
fn a_part_of_a_texture_is_written() {
    in_each(|gl| {
        picture(gl, None);
        cleared(gl, BLUE);
        gl.tex_sub_image_2d(FLAT, 0, 3, 5, 1, 2, RGBA, BYTE, [RED; 2].as_flattened());
        is_red_at(gl, &[[3, 5], [3, 6]], BLUE);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        // Too few, and beyond its end.
        gl.tex_sub_image_2d(FLAT, 0, 0, 0, 2, 2, RGBA, BYTE, &[1; 15]);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        gl.tex_sub_image_2d(FLAT, 0, 0, 0, 1, 1, RGBA, BYTE, &[]);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        gl.tex_sub_image_2d(FLAT, 0, SIDE - 1, 0, 2, 1, RGBA, BYTE, &[1; 8]);
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
        is_red_at(gl, &[[3, 5], [3, 6]], BLUE);
    });
}

#[test]
fn what_is_drawn_is_copied_to_a_texture() {
    in_each(|gl| {
        let one = picture(gl, None);
        cleared(gl, BLUE);
        gl.tex_sub_image_2d(FLAT, 0, 1, 2, 1, 1, RGBA, BYTE, &RED);
        let drawn = framebuffer(gl);
        let other = picture(gl, None);
        assert_ne!(one, other);
        let others = framebuffer(gl);
        // To the texture that is bound, from the framebuffer that is.
        gl.bind_framebuffer(gl::GL_FRAMEBUFFER, drawn);
        gl.copy_tex_sub_image_2d(FLAT, 0, 5, 4, 0, 1, 2, 3);
        gl.bind_framebuffer(gl::GL_FRAMEBUFFER, others);
        let pixels = read(gl);
        let at = |x: i32, y: i32| pixels[(y * SIDE + x) as usize];
        assert_eq!([at(6, 5), at(5, 5), at(6, 6)], [RED, BLUE, BLUE]);
        assert_eq!([at(7, 5), at(6, 7), at(4, 4)], [[0; 4]; 3]);
        gl.bind_framebuffer(gl::GL_FRAMEBUFFER, drawn);
        gl.copy_tex_image_2d(FLAT, 0, RGBA, 0, 0, SIDE, SIDE, 0);
        gl.bind_framebuffer(gl::GL_FRAMEBUFFER, others);
        is_red_at(gl, &[[1, 2]], BLUE);
    });
}

/// What is outside of it is left as it is.
#[test]
fn a_framebuffers_edge() {
    in_each(|gl| {
        picture(gl, None);
        cleared(gl, RED);
        let mut read = |x, y, width, height| {
            let mut pixels = [[7; 4]; 6];
            let bytes = pixels.as_flattened_mut();
            let there = gl.read_pixels(x, y, width, height, RGBA, BYTE, bytes);
            (there, pixels.map(|pixel| pixel == RED))
        };
        let (all, some) = ([true; 6], [true, false, true, false, false, false]);
        assert_eq!(read(0, 0, 2, 3), ([2, 3], all));
        assert_eq!(read(SIDE - 1, SIDE - 2, 2, 3), ([1, 2], some));
        assert_eq!(read(SIDE, 0, 2, 3).1, [false; 6]);
        assert_eq!(read(0, 0, 0, 3).1, [false; 6]);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        // It says that there are none.
        let wrong = gl.read_pixels(0, 0, 2, 2, RGBA, BYTE, &mut [0; 15]);
        assert_eq!((wrong, gl.get_error()), ([0; 2], gl::GL_INVALID_OPERATION));
    });
}

#[test]
fn rows_begin_where_the_alignment_says() {
    in_each(|gl| {
        gl.bind_texture(FLAT, 0);
        let texture = gl.create_texture();
        gl.bind_texture(FLAT, texture);
        let mut upload = |pixels: &[u8]| {
            let rgb = gl::GL_RGB;
            gl.tex_image_2d(FLAT, 0, rgb as i32, 1, 2, 0, rgb, BYTE, Some(pixels));
            gl.get_error()
        };
        // The second begins at the fourth byte.
        assert_eq!(upload(&[1; 6]), gl::GL_INVALID_OPERATION);
        assert_eq!(upload(&[1; 7]), gl::GL_NO_ERROR);
        gl.pixel_store_i(gl::GL_UNPACK_ALIGNMENT, 1);
        let rgb = gl::GL_RGB;
        gl.tex_image_2d(FLAT, 0, rgb as i32, 1, 2, 0, rgb, BYTE, Some(&[1; 6]));
    });
}

/// Halves of halves, each of the one before.
#[test]
fn a_textures_smaller_images() {
    in_each(|gl| {
        gl.enable_drawing_buffers();
        picture(gl, None);
        cleared(gl, RED);
        assert_eq!([0, 1].map(|level| width(gl, level)), [SIDE, 0]);
        gl.generate_mipmap(FLAT);
        assert_eq!(
            [0, 1, 2].map(|level| width(gl, level)),
            [SIDE, SIDE / 2, SIDE / 4]
        );
        let mut size = [0];
        let of_alpha = gl::GL_TEXTURE_ALPHA_SIZE;
        assert_eq!(gl.get_tex_level_integers(FLAT, 0, of_alpha, &mut size), 1);
        assert_eq!(size, [8]);
    });
}

#[test]
fn what_is_told_of_what_is_bound() {
    in_each(|gl| {
        let one = picture(gl, None);
        let mut number = [0];
        for (name, value) in [
            (gl::GL_TEXTURE_WRAP_S, gl::GL_CLAMP_TO_EDGE),
            (gl::GL_TEXTURE_WRAP_T, gl::GL_REPEAT),
        ] {
            if name == gl::GL_TEXTURE_WRAP_S {
                gl.tex_parameter_i(FLAT, name, value.cast_signed());
            } else {
                gl.tex_parameter_f(FLAT, name, value as f32);
            }
            assert_eq!(gl.get_tex_integers(FLAT, name, &mut number), 1);
            assert_eq!(number, [value.cast_signed()]);
        }

        // Another unit has a texture of its own.
        let bound = gl::GL_TEXTURE_BINDING_2D;
        gl.active_texture(gl::GL_TEXTURE0 + 1);
        gl.get_integers(bound, &mut number);
        assert_eq!(number, [0]);
        gl.active_texture(gl::GL_TEXTURE0);
        gl.get_integers(bound, &mut number);
        assert_eq!(number, [one.cast_signed()]);

        let renderbuffer = gl.create_renderbuffer();
        let (target, at) = (gl::GL_RENDERBUFFER, gl::GL_DEPTH_ATTACHMENT);
        gl.bind_renderbuffer(target, renderbuffer);
        gl.renderbuffer_storage(target, gl::GL_DEPTH_COMPONENT16, 3, 7);
        for (name, value) in [
            (gl::GL_RENDERBUFFER_WIDTH, 3),
            (gl::GL_RENDERBUFFER_HEIGHT, 7),
        ] {
            assert_eq!(gl.get_renderbuffer_integers(target, name, &mut number), 1);
            assert_eq!(number, [value]);
        }
        gl.framebuffer_renderbuffer(gl::GL_FRAMEBUFFER, at, target, renderbuffer);
        let name = gl::GL_FRAMEBUFFER_ATTACHMENT_OBJECT_NAME;
        for (at, wanted) in [(gl::GL_COLOR_ATTACHMENT0, one), (at, renderbuffer)] {
            let framebuffer = gl::GL_FRAMEBUFFER;
            let told = gl.get_framebuffer_attachment_integers(framebuffer, at, name, &mut number);
            assert_eq!((told, number), (1, [wanted.cast_signed()]));
        }
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        // Where there is no room, nothing is written.
        assert_eq!(gl.get_tex_integers(FLAT, gl::GL_TEXTURE_WRAP_S, &mut []), 0);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
    });
}
