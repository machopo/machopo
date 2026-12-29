//! Each context draws its own.

use gl_angle::{Context, WebGl, gl};

use crate::angle::{picture, read, with_angle};

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

#[test]
fn none_draws_to_anothers() {
    with_angle(|display| {
        let new = || display.create_context(WebGl::Two).unwrap();
        let mut contexts: Vec<Context> = (0..3).map(|_| new()).collect();
        let gray = |at: usize| [at as u8 * 51 + 51; 4];
        for (at, context) in contexts.iter_mut().enumerate() {
            let mut gl = display.make_current(context).unwrap();
            picture(&mut gl, None);
            let [level, ..] = gray(at).map(|byte| f32::from(byte) / 255.0);
            gl.clear_color(level, level, level, level);
        }
        // Each has kept its own picture and color, in whichever order.
        for at in [1, 0, 2] {
            let mut gl = display.make_current(&mut contexts[at]).unwrap();
            gl.clear(gl::GL_COLOR_BUFFER_BIT);
        }
        for at in [2, 1, 0] {
            let mut gl = display.make_current(&mut contexts[at]).unwrap();
            assert!(read(&mut gl).iter().all(|pixel| *pixel == gray(at)));
        }
    });
}

#[test]
fn one_goes_while_another_draws() {
    with_angle(|display| {
        let mut stays = display.create_context(WebGl::Two).unwrap();
        let mut goes = display.create_context(WebGl::Two).unwrap();
        picture(&mut display.make_current(&mut goes).unwrap(), None);
        let mut gl = display.make_current(&mut stays).unwrap();
        picture(&mut gl, None);
        gl.clear_color(1.0, 0.0, 0.0, 1.0);
        drop(goes);
        gl.clear(gl::GL_COLOR_BUFFER_BIT);
        assert!(read(&mut gl).iter().all(|pixel| *pixel == RED));
    });
}

/// A page's numbers are no way to another page's things.
#[test]
fn a_number_of_anothers_is_an_error() {
    with_angle(|display| {
        let mut one = display.create_context(WebGl::Two).unwrap();
        let mut gl = display.make_current(&mut one).unwrap();
        picture(&mut gl, None);
        gl.clear_color(0.0, 0.0, 1.0, 1.0);
        gl.clear(gl::GL_COLOR_BUFFER_BIT);
        let texture = gl.create_texture();
        gl.bind_texture(gl::GL_TEXTURE_2D, texture);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);

        let mut other = display.create_context(WebGl::Two).unwrap();
        let mut gl = display.make_current(&mut other).unwrap();
        gl.bind_texture(gl::GL_TEXTURE_2D, texture);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);

        let mut gl = display.make_current(&mut one).unwrap();
        assert!(read(&mut gl).iter().all(|pixel| *pixel == BLUE));
    });
}

/// One that is lost alone draws nothing any more, and the others go on: the GPU is there.
#[test]
fn one_that_is_lost_leaves_the_others() {
    with_angle(|display| {
        assert!(!display.is_lost());
        let new = || display.create_context(WebGl::One).unwrap();
        let (mut lost, mut other) = (new(), new());
        let mut gl = display.make_current(&mut lost).unwrap();
        let (right, unknown) = (gl::GL_NO_ERROR, gl::GL_UNKNOWN_CONTEXT_RESET_EXT);
        gl.lose_context(unknown, unknown);
        assert_eq!(gl.get_graphics_reset_status(), right, "it isn't open yet");
        gl.request_extension(c"GL_CHROMIUM_lose_context");
        gl.lose_context(unknown, unknown);
        assert_eq!(gl.get_graphics_reset_status(), unknown);
        assert!(!display.is_lost());
        let mut gl = display.make_current(&mut other).unwrap();
        gl.clear_color(0.0, 1.0, 0.0, 1.0);
        assert_eq!(gl.get_error(), right);
        assert_eq!(gl.get_graphics_reset_status(), right);
    });
}
