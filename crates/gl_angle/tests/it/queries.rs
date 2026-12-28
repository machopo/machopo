//! What the GPU tells of what it did, once it has: queries and fences, which only OpenGL ES 3
//! has.

use gl_angle::{Current, gl};

use crate::angle::{picture, program, triangle, with_two};

const ANY: u32 = gl::GL_ANY_SAMPLES_PASSED;
const RESULT: u32 = gl::GL_QUERY_RESULT;
const IS_THERE: u32 = gl::GL_QUERY_RESULT_AVAILABLE;
const FLUSH: u32 = gl::GL_SYNC_FLUSH_COMMANDS_BIT;
/// A minute, in nanoseconds.
const LONG: u64 = 60_000_000_000;

fn draw(gl: &mut Current<'_>, count: i32) {
    gl.draw_arrays(gl::GL_TRIANGLES, 0, count);
}

#[test]
fn whether_anything_was_drawn() {
    with_two(|gl| {
        picture(gl, None);
        let blue = program(gl, "vec4(0.0, 0.0, 1.0, 1.0)");
        gl.use_program(blue);
        triangle(gl);
        let [with, without] = [(); 2].map(|()| gl.create_query());
        assert!(with != 0 && with != without);
        draw(gl, 3);
        for (query, target, count) in [
            (with, ANY, 3),
            (without, gl::GL_ANY_SAMPLES_PASSED_CONSERVATIVE, 0),
        ] {
            gl.begin_query(target, query);
            draw(gl, count);
            // Not while it counts.
            assert_eq!(gl.get_query_parameter(query, IS_THERE), 0);
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
            gl.end_query(target);
        }
        draw(gl, 3);
        // Each is waited for.
        assert_eq!(gl.get_query_parameter(without, RESULT), 0);
        assert_eq!(gl.get_query_parameter(with, RESULT), 1);
        assert_eq!(gl.get_query_parameter(with, IS_THERE), 1);
        assert_eq!(gl.get_query_parameter(without, IS_THERE), 1);
        // It counts from the beginning.
        gl.begin_query(ANY, with);
        gl.end_query(ANY);
        assert_eq!(gl.get_query_parameter(with, RESULT), 0);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
    });
}

#[test]
fn a_query_that_there_isnt() {
    with_two(|gl| {
        let query = gl.create_query();
        gl.begin_query(gl::GL_TRIANGLES, query);
        assert_eq!(gl.get_error(), gl::GL_INVALID_ENUM);
        gl.end_query(ANY);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        gl.begin_query(ANY, query);
        gl.end_query(ANY);
        gl.delete_query(query);
        for gone in [query, 0, u32::MAX] {
            gl.begin_query(ANY, gone);
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
            assert_eq!(gl.get_query_parameter(gone, RESULT), 0);
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        }
    });
}

#[test]
fn the_gpu_gets_to_a_fence() {
    with_two(|gl| {
        picture(gl, None);
        gl.clear(gl::GL_COLOR_BUFFER_BIT);
        let condition = gl::GL_SYNC_GPU_COMMANDS_COMPLETE;
        let [first, second] = [(); 2].map(|()| gl.fence_sync(condition, 0));
        assert!(first != 0 && second != 0 && first != second);
        // The others are done once a later one is.
        let waited = gl.client_wait_sync(second, FLUSH, LONG);
        assert!([gl::GL_ALREADY_SIGNALED, gl::GL_CONDITION_SATISFIED].contains(&waited));
        for fence in [first, second] {
            let is_there = gl.client_wait_sync(fence, 0, 0);
            assert_eq!(is_there, gl::GL_ALREADY_SIGNALED);
        }
        assert_eq!(gl.fence_sync(gl::GL_TRIANGLES, 0), 0);
        assert_eq!(gl.get_error(), gl::GL_INVALID_ENUM);
        assert_eq!(gl.fence_sync(condition, 1), 0);
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
        gl.delete_sync(first);
        gl.delete_sync(0);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        // None is an address: nothing is read there.
        for gone in [first, 0, 1 << 20, u32::MAX] {
            let failed = gl.client_wait_sync(gone, FLUSH, 0);
            assert_eq!(failed, gl::GL_WAIT_FAILED);
            assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
        }
        gl.delete_sync(first);
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
        assert_eq!(gl.client_wait_sync(second, 0, 0), gl::GL_ALREADY_SIGNALED);
    });
}
