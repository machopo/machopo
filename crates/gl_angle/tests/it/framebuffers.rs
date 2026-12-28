//! Framebuffers that are drawn to and others that are read, and what is done to one without
//! drawing: what only OpenGL ES 3 has.

use gl_angle::{Current, Texels, gl};

use crate::angle::{SIDE, picture, read, with_two};

const DRAW: u32 = gl::GL_DRAW_FRAMEBUFFER;
const READ: u32 = gl::GL_READ_FRAMEBUFFER;
const BOTH: u32 = gl::GL_FRAMEBUFFER;
const FIRST: u32 = gl::GL_COLOR_ATTACHMENT0;
const BUFFER: u32 = gl::GL_RENDERBUFFER;
const PACK: u32 = gl::GL_PIXEL_PACK_BUFFER;
const RGBA: u32 = gl::GL_RGBA;
const BYTE: u32 = gl::GL_UNSIGNED_BYTE;

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const NONE: [u8; 4] = [0; 4];

/// A framebuffer of `SIDE` by `SIDE` pixels, both bound, with a renderbuffer of each format.
fn framebuffer(gl: &mut Current<'_>, samples: i32, has: &[(u32, u32)]) -> u32 {
    let framebuffer = gl.create_framebuffer();
    gl.bind_framebuffer(BOTH, framebuffer);
    for (attachment, format) in has {
        let renderbuffer = gl.create_renderbuffer();
        gl.bind_renderbuffer(BUFFER, renderbuffer);
        gl.renderbuffer_storage_multisample(BUFFER, samples, *format, SIDE, SIDE);
        gl.framebuffer_renderbuffer(BOTH, *attachment, BUFFER, renderbuffer);
    }
    let status = gl.check_framebuffer_status(BOTH);
    assert_eq!(status, gl::GL_FRAMEBUFFER_COMPLETE);
    framebuffer
}

fn clear(gl: &mut Current<'_>, index: i32, color: [u8; 4]) {
    let color = color.map(|byte| f32::from(byte) / 255.0);
    gl.clear_buffer_fv(gl::GL_COLOR, index, &color);
}

/// The one color of all that is read.
fn one(gl: &mut Current<'_>) -> [u8; 4] {
    let all = read(gl);
    assert!(all.iter().all(|pixel| *pixel == all[0]), "{:?}", all[0]);
    all[0]
}

#[test]
fn each_color_is_filled_and_read_by_itself() {
    with_two(|gl| {
        let second = FIRST + 1;
        let formats = [(FIRST, gl::GL_RGBA8), (second, gl::GL_RGBA8)];
        framebuffer(gl, 0, &formats);
        gl.draw_buffers(&[FIRST, second]);
        clear(gl, 0, RED);
        clear(gl, 1, GREEN);
        assert_eq!(one(gl), RED);
        gl.read_buffer(second);
        assert_eq!(one(gl), GREEN);
        let mut read_buffer = [0];
        gl.get_integers(gl::GL_READ_BUFFER, &mut read_buffer);
        assert_eq!(read_buffer, [second.cast_signed()]);
        // None is read, and none that there isn't.
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        gl.read_buffer(gl::GL_NONE);
        gl.read_pixels(0, 0, 1, 1, RGBA, BYTE, &mut [0; 4]);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        gl.read_buffer(gl::GL_COLOR_ATTACHMENT31 + 1);
        assert_eq!(gl.get_error(), gl::GL_INVALID_ENUM);
        clear(gl, 100, RED);
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
    });
}

/// Of whole numbers, and with or without a sign: `RGBA8I` and `RGBA8UI`, whose numbers are
/// read as the widest of the kind.
#[test]
fn a_color_of_whole_numbers_is_filled() {
    with_two(|gl| {
        // `RGBA_INTEGER`, `INT` and `UNSIGNED_INT`.
        let (integers, int, uint) = (0x8D99, 0x1404, 0x1405);
        let mut pixel = [0; 16];
        framebuffer(gl, 0, &[(FIRST, 0x8D8E)]);
        gl.clear_buffer_iv(gl::GL_COLOR, 0, &[-3, 2, 100, -128]);
        gl.read_pixels(5, 6, 1, 1, integers, int, &mut pixel);
        let numbers = pixel
            .as_chunks()
            .0
            .iter()
            .map(|number| i32::from_ne_bytes(*number));
        assert_eq!(numbers.collect::<Vec<_>>(), [-3, 2, 100, -128]);
        framebuffer(gl, 0, &[(FIRST, 0x8D7C)]);
        gl.clear_buffer_uiv(gl::GL_COLOR, 0, &[3, 2, 200, 255]);
        gl.read_pixels(5, 6, 1, 1, integers, uint, &mut pixel);
        let numbers = pixel
            .as_chunks()
            .0
            .iter()
            .map(|number| u32::from_ne_bytes(*number));
        assert_eq!(numbers.collect::<Vec<_>>(), [3, 2, 200, 255]);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        // One of them is no color for the other.
        clear(gl, 0, RED);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
    });
}

/// Copies a quarter of a picture over all of another, and what is behind it with it.
#[test]
fn a_part_is_copied_to_another_framebuffer() {
    with_two(|gl| {
        let depth_stencil = (gl::GL_DEPTH_STENCIL_ATTACHMENT, gl::GL_DEPTH24_STENCIL8);
        let has = [(FIRST, gl::GL_RGBA8), depth_stencil];
        let [from, to] = [(); 2].map(|()| framebuffer(gl, 0, &has));
        let half = SIDE / 2;
        gl.bind_framebuffer(BOTH, from);
        gl.clear_buffer_fi(gl::GL_DEPTH_STENCIL, 0, 0.25, 7);
        clear(gl, 0, RED);
        gl.enable(gl::GL_SCISSOR_TEST);
        gl.scissor(half, 0, half, half);
        clear(gl, 0, GREEN);
        gl.disable(gl::GL_SCISSOR_TEST);
        gl.bind_framebuffer(DRAW, to);
        clear(gl, 0, BLUE);
        let colors = gl::GL_COLOR_BUFFER_BIT;
        // The lower quarter on the right, and to it but upside down.
        gl.blit_framebuffer(
            half,
            0,
            SIDE,
            half,
            0,
            0,
            SIDE,
            half,
            colors,
            gl::GL_NEAREST,
        );
        // What is read is the other one yet.
        assert_eq!(read(gl)[0], RED);
        gl.bind_framebuffer(READ, to);
        let copied = read(gl);
        let rows = copied.chunks(SIDE as usize).enumerate();
        for (row, pixels) in rows {
            let wanted = if row < half as usize { GREEN } else { BLUE };
            assert!(
                pixels.iter().all(|pixel| *pixel == wanted),
                "{row}: {pixels:?}"
            );
        }
        // Those behind the colors go only as they are, and to the same format.
        gl.bind_framebuffer(READ, from);
        let behind = gl::GL_DEPTH_BUFFER_BIT | gl::GL_STENCIL_BUFFER_BIT;
        let (near, linear) = (gl::GL_NEAREST, gl::GL_LINEAR);
        gl.blit_framebuffer(0, 0, SIDE, SIDE, 0, 0, SIDE, SIDE, behind, near);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        gl.blit_framebuffer(0, 0, SIDE, SIDE, 0, 0, SIDE, SIDE, behind, linear);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        // Only where the depth and the stencil are those is anything drawn.
        gl.bind_framebuffer(BOTH, to);
        gl.enable(gl::GL_STENCIL_TEST);
        gl.stencil_func(gl::GL_EQUAL, 7, u32::MAX);
        gl.enable(gl::GL_DEPTH_TEST);
        gl.depth_func(gl::GL_EQUAL);
        // A quarter is so far away.
        all_at(gl, -0.5);
        assert_eq!(one(gl), RED);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        gl.blit_framebuffer(0, 0, 1, 1, i32::MIN, 0, i32::MAX, 1, colors, near);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        gl.blit_framebuffer(0, 0, 1, 1, 0, 0, 1, 1, 5, near);
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
    });
}

/// Fills all of what is drawn to with red, so far away.
fn all_at(gl: &mut Current<'_>, z: f32) {
    let vertices = "#version 300 es
        uniform float z;
        void main() {
            vec2 at = vec2(gl_VertexID == 1 ? 3 : -1, gl_VertexID == 2 ? 3 : -1);
            gl_Position = vec4(at, z, 1);
        }";
    let red = "#version 300 es
        out lowp vec4 color; void main() { color = vec4(1, 0, 0, 1); }";
    let program = crate::angle::program_of(gl, vertices, red);
    gl.use_program(program);
    let at = gl.get_active_uniforms(program)[0].location;
    gl.uniform_1fv(at, &[[z]]);
    gl.viewport(0, 0, SIDE, SIDE);
    gl.draw_arrays(gl::GL_TRIANGLES, 0, 3);
}

#[test]
fn a_layer_of_a_texture_is_drawn_to() {
    with_two(|gl| {
        for target in [gl::GL_TEXTURE_3D, gl::GL_TEXTURE_2D_ARRAY] {
            let texture = gl.create_texture();
            gl.bind_texture(target, texture);
            let (rgba, size) = (RGBA.cast_signed(), [SIDE, SIDE, 3]);
            gl.tex_image_3d(target, 0, rgba, size, 0, RGBA, BYTE, Texels::Zeros);
            let framebuffer = gl.create_framebuffer();
            gl.bind_framebuffer(BOTH, framebuffer);
            for (layer, color) in (0..).zip([RED, GREEN, BLUE]) {
                gl.framebuffer_texture_layer(BOTH, FIRST, texture, 0, layer);
                assert_eq!(one(gl), NONE, "{layer}");
                clear(gl, 0, color);
            }
            for (layer, color) in (0..).zip([RED, GREEN, BLUE]) {
                gl.framebuffer_texture_layer(READ, FIRST, texture, 0, layer);
                assert_eq!(one(gl), color, "{layer}");
            }
            assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
            // One that it hasn't, and one of what has none.
            gl.framebuffer_texture_layer(BOTH, FIRST, texture, 0, 3);
            let status = gl.check_framebuffer_status(BOTH);
            assert_ne!(status, gl::GL_FRAMEBUFFER_COMPLETE);
            gl.framebuffer_texture_layer(BOTH, FIRST, texture, 0, -1);
            assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
            let flat = picture(gl, None);
            gl.framebuffer_texture_layer(BOTH, FIRST, flat, 0, 0);
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        }
    });
}

/// What it has is anything then, but no other's, and there is no less of it.
#[test]
fn what_is_needed_no_more_is_drawn_over() {
    with_two(|gl| {
        let depth = (gl::GL_DEPTH_ATTACHMENT, gl::GL_DEPTH_COMPONENT16);
        framebuffer(gl, 0, &[(FIRST, gl::GL_RGBA8), depth]);
        clear(gl, 0, GREEN);
        gl.invalidate_framebuffer(BOTH, &[FIRST, gl::GL_DEPTH_ATTACHMENT], None);
        gl.invalidate_framebuffer(READ, &[FIRST], Some([1, 2, 3, 4]));
        gl.invalidate_framebuffer(DRAW, &[], None);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        clear(gl, 0, RED);
        assert_eq!(one(gl), RED);
        for (target, attachment, area, error) in [
            (BUFFER, FIRST, None, gl::GL_INVALID_ENUM),
            (BOTH, gl::GL_COLOR, None, gl::GL_INVALID_ENUM),
            (BOTH, FIRST + 31, None, gl::GL_INVALID_OPERATION),
            (BOTH, FIRST, Some([0, 0, -1, 1]), gl::GL_INVALID_VALUE),
        ] {
            gl.invalidate_framebuffer(target, &[attachment], area);
            assert_eq!(
                gl.get_error(),
                error,
                "{target:#x} {attachment:#x} {area:?}"
            );
        }
        assert_eq!(one(gl), RED);
    });
}

#[test]
fn pixels_are_read_to_the_buffer_that_is_bound() {
    with_two(|gl| {
        framebuffer(gl, 0, &[(FIRST, gl::GL_RGBA8)]);
        clear(gl, 0, RED);
        gl.enable(gl::GL_SCISSOR_TEST);
        gl.scissor(1, 0, 1, SIDE);
        clear(gl, 0, GREEN);
        let buffer = gl.create_buffer();
        gl.bind_buffer(PACK, buffer);
        gl.buffer_data(PACK, &[9; 24], gl::GL_STATIC_DRAW);
        gl.read_pixels_to_buffer(0, 0, 2, 2, RGBA, BYTE, 4);
        let mut bytes = [0; 24];
        let mut read = |gl: &mut Current<'_>| {
            assert!(gl.get_buffer_sub_data(PACK, 0, &mut bytes));
            bytes.as_chunks().0.to_vec()
        };
        let wanted = [[9; 4], RED, GREEN, RED, GREEN, [9; 4]];
        assert_eq!(read(gl), wanted);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        // Beyond its end.
        for offset in [12, 24, 1 << 40, usize::MAX - 3] {
            gl.read_pixels_to_buffer(0, 0, 2, 2, RGBA, BYTE, offset);
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION, "{offset}");
        }
        assert_eq!(read(gl), wanted);
        // Where none is bound it is no address, nor is it an error.
        gl.bind_buffer(PACK, 0);
        for offset in [0, 4, 1 << 40] {
            gl.read_pixels_to_buffer(0, 0, 2, 2, RGBA, BYTE, offset);
            assert_eq!(gl.get_error(), gl::GL_NO_ERROR, "{offset}");
        }
    });
}

#[test]
fn how_many_samples_a_format_has() {
    with_two(|gl| {
        let mut count = [0];
        let (name, format) = (gl::GL_NUM_SAMPLE_COUNTS, gl::GL_RGBA8);
        assert_eq!(
            gl.get_internal_format_integers(BUFFER, format, name, &mut count),
            1
        );
        let mut samples = [0; 16];
        let found = gl.get_internal_format_integers(BUFFER, format, gl::GL_SAMPLES, &mut samples);
        assert_eq!(i32::try_from(found), Ok(count[0]));
        // The most come first, and every GPU has four.
        let samples = &samples[..found];
        assert!(samples.is_sorted_by(|one, next| one > next), "{samples:?}");
        assert!(samples.contains(&4), "{samples:?}");
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        // No room for them, and of what there is none.
        let none = gl.get_internal_format_integers(BUFFER, format, gl::GL_SAMPLES, &mut []);
        assert_eq!((none, gl.get_error()), (0, gl::GL_INVALID_OPERATION));
        let none = gl.get_internal_format_integers(BUFFER, 5, name, &mut count);
        assert_eq!((none, gl.get_error()), (0, gl::GL_INVALID_ENUM));
    });
}
