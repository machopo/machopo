//! What a vertex shader writes to buffers (transform feedback), which only OpenGL ES 3 has.

use std::ffi::CStr;

use gl_angle::{ActiveInfo, Current, gl};

use crate::angle::{picture, program_of, with_two};

const FEEDBACK: u32 = gl::GL_TRANSFORM_FEEDBACK;
const BUFFER: u32 = gl::GL_TRANSFORM_FEEDBACK_BUFFER;
const WRITTEN: u32 = gl::GL_TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN;
const TOGETHER: u32 = gl::GL_INTERLEAVED_ATTRIBS;
const APART: u32 = gl::GL_SEPARATE_ATTRIBS;
const VEC2: u32 = 0x8B50;
const INT: u32 = 0x1404;

/// Its number and twice that, and the number as a whole one, for each vertex. There is
/// something to draw to, too.
fn writer(gl: &mut Current<'_>) -> u32 {
    picture(gl, None);
    program_of(
        gl,
        "#version 300 es
        out vec2 numbers;
        flat out int whole;
        void main() {
            numbers = vec2(gl_VertexID, 2 * gl_VertexID);
            whole = -gl_VertexID;
            gl_Position = vec4(0, 0, 0, 1);
        }",
        "#version 300 es
        void main() {}",
    )
}

fn link(gl: &mut Current<'_>, program: u32, names: &[&CStr], mode: u32) -> bool {
    gl.transform_feedback_varyings(program, names, mode);
    gl.link_program(program);
    gl.get_program_parameter(program, gl::GL_LINK_STATUS) != 0
}

/// A buffer of so many bytes, which gets what is written as the `index`th.
fn buffer(gl: &mut Current<'_>, index: u32, bytes: usize) -> u32 {
    let buffer = gl.create_buffer();
    gl.bind_buffer_base(BUFFER, index, buffer);
    gl.buffer_data(BUFFER, &vec![0x55; bytes], gl::GL_STATIC_DRAW);
    buffer
}

/// What is in `buffer`, which nothing is written to any more: WebGL reads no other.
fn read<const N: usize>(gl: &mut Current<'_>, buffer: u32) -> [u32; N] {
    for index in 0..2 {
        gl.bind_buffer_base(BUFFER, index, 0);
    }
    gl.bind_buffer(gl::GL_COPY_READ_BUFFER, buffer);
    let mut bytes = vec![0; 4 * N];
    assert!(gl.get_buffer_sub_data(gl::GL_COPY_READ_BUFFER, 0, &mut bytes));
    let numbers = bytes.as_chunks().0.iter().copied().map(u32::from_ne_bytes);
    numbers.collect::<Vec<u32>>().try_into().unwrap()
}

/// As the bits are that a vertex' numbers have.
fn of(vertex: u8) -> [u32; 3] {
    let float = f32::from(vertex);
    let whole = -i32::from(vertex);
    [float.to_bits(), (2.0 * float).to_bits(), whole as u32]
}

const UNTOUCHED: u32 = 0x5555_5555;

#[test]
fn what_a_vertex_shader_writes_is_in_the_buffer() {
    with_two(|gl| {
        let program = writer(gl);
        assert_eq!(gl.get_transform_feedback_varyings(program), []);
        assert!(link(gl, program, &[c"numbers", c"whole"], TOGETHER));
        let varying = |name: &str, kind| ActiveInfo {
            name: name.into(),
            size: 1,
            kind,
            location: -1,
        };
        let all = [varying("numbers", VEC2), varying("whole", INT)];
        assert_eq!(gl.get_transform_feedback_varyings(program), all);
        let mode = gl.get_program_parameter(program, gl::GL_TRANSFORM_FEEDBACK_BUFFER_MODE);
        assert_eq!(mode.cast_unsigned(), TOGETHER);

        gl.use_program(program);
        let into = buffer(gl, 0, 5 * 12);
        let query = gl.create_query();
        gl.enable(gl::GL_RASTERIZER_DISCARD);
        gl.begin_query(WRITTEN, query);
        gl.begin_transform_feedback(gl::GL_POINTS);
        gl.draw_arrays(gl::GL_POINTS, 1, 1);
        gl.pause_transform_feedback();
        gl.draw_arrays(gl::GL_POINTS, 5, 1);
        gl.resume_transform_feedback();
        gl.draw_arrays(gl::GL_POINTS, 2, 2);
        gl.end_transform_feedback();
        gl.end_query(WRITTEN);
        gl.draw_arrays(gl::GL_POINTS, 0, 2);
        let [one, two, three] = [1, 2, 3].map(of);
        let rest = [UNTOUCHED; 6];
        let written = read::<15>(gl, into);
        assert_eq!(written, *[&one[..], &two, &three, &rest].concat());
        assert_eq!(gl.get_query_parameter(query, gl::GL_QUERY_RESULT), 3);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
    });
}

/// Each of its own, and with a feedback that isn't the context's: which keeps its buffers.
#[test]
fn each_is_written_to_a_buffer_of_its_own() {
    with_two(|gl| {
        let program = writer(gl);
        assert!(link(gl, program, &[c"whole", c"numbers"], APART));
        gl.use_program(program);
        gl.enable(gl::GL_RASTERIZER_DISCARD);
        let feedback = gl.create_transform_feedback();
        gl.bind_transform_feedback(FEEDBACK, feedback);
        let [first, second] = [(0, 4), (1, 8)].map(|(index, bytes)| buffer(gl, index, bytes));
        gl.bind_transform_feedback(FEEDBACK, 0);
        gl.bind_buffer(BUFFER, 0);
        gl.begin_transform_feedback(gl::GL_POINTS);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION, "no buffers");
        gl.bind_transform_feedback(FEEDBACK, feedback);
        let is = |gl: &mut Current<'_>, name, wanted: [i32; 1]| {
            let mut value = [7];
            gl.get_integers(name, &mut value);
            assert_eq!(value, wanted);
        };
        is(gl, gl::GL_TRANSFORM_FEEDBACK_ACTIVE, [0]);
        gl.begin_transform_feedback(gl::GL_POINTS);
        is(gl, gl::GL_TRANSFORM_FEEDBACK_ACTIVE, [1]);
        // Another may be bound only while that one pauses, and it can't be deleted.
        gl.bind_transform_feedback(FEEDBACK, 0);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        gl.pause_transform_feedback();
        is(gl, gl::GL_TRANSFORM_FEEDBACK_PAUSED, [1]);
        gl.bind_transform_feedback(FEEDBACK, 0);
        gl.delete_transform_feedback(feedback);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        gl.bind_transform_feedback(FEEDBACK, feedback);
        gl.resume_transform_feedback();
        is(gl, gl::GL_TRANSFORM_FEEDBACK_PAUSED, [0]);
        gl.draw_arrays(gl::GL_POINTS, 3, 1);
        // There is no room for more.
        gl.draw_arrays(gl::GL_POINTS, 4, 1);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        gl.end_transform_feedback();
        let [x, y, whole] = of(3);
        assert_eq!(read(gl, first), [whole]);
        assert_eq!(read(gl, second), [x, y]);
        gl.delete_transform_feedback(feedback);
        gl.bind_transform_feedback(FEEDBACK, feedback);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION, "it is deleted");
    });
}

#[test]
fn what_a_shader_doesnt_write() {
    with_two(|gl| {
        let program = writer(gl);
        for names in [&[c"other"][..], &[c""], &[c"whole", c"whole"]] {
            assert!(!link(gl, program, names, TOGETHER), "{names:?}");
        }
        assert_eq!(gl.get_transform_feedback_varyings(program), []);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        // More than there are buffers.
        gl.transform_feedback_varyings(program, &[c"whole"; 100], APART);
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
        gl.transform_feedback_varyings(program, &[c"whole"], gl::GL_POINTS);
        assert_eq!(gl.get_error(), gl::GL_INVALID_ENUM);
        // The last that were right are what counts.
        assert!(link(gl, program, &[c"whole"], APART));
        assert!(link(gl, program, &[], APART));
        gl.use_program(program);
        gl.begin_transform_feedback(gl::GL_POINTS);
        assert_eq!(
            gl.get_error(),
            gl::GL_INVALID_OPERATION,
            "it writes nothing"
        );
    });
}

/// What is written goes on as it began: without its program, or another, or its buffer, it
/// doesn't.
#[test]
fn it_goes_on_with_its_own_program_and_buffer() {
    with_two(|gl| {
        let program = writer(gl);
        assert!(link(gl, program, &[c"whole"], TOGETHER));
        let other = writer(gl);
        gl.use_program(program);
        gl.enable(gl::GL_RASTERIZER_DISCARD);
        let into = buffer(gl, 0, 4);
        gl.begin_transform_feedback(gl::GL_POINTS);
        gl.pause_transform_feedback();
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        for wrong in [0, other] {
            gl.use_program(wrong);
            assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
            gl.resume_transform_feedback();
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION, "{wrong}");
        }
        gl.use_program(program);
        gl.resume_transform_feedback();
        gl.draw_arrays(gl::GL_POINTS, 2, 1);
        gl.pause_transform_feedback();
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        gl.delete_buffer(into);
        gl.resume_transform_feedback();
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION, "it has no buffer");
        gl.end_transform_feedback();
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
    });
}
