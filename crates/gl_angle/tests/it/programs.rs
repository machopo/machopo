//! What a program's shaders read: its uniforms, and its inputs.

use gl_angle::{ActiveInfo, Current, WebGl, gl};

use crate::angle::{picture, program, program_of, read, triangle, with_angle};

const BLUE: [u8; 4] = [0, 0, 255, 255];

/// Has `test` done in a context of either version.
fn in_each(test: fn(&mut Current<'_>)) {
    with_angle(move |display| {
        for webgl in [WebGl::One, WebGl::Two] {
            let mut context = display.create_context(webgl).unwrap();
            let mut gl = display.make_current(&mut context).unwrap();
            test(&mut gl);
            assert_eq!(gl.get_error(), gl::GL_NO_ERROR, "{webgl:?}");
        }
    });
}

fn location(all: &[ActiveInfo], name: &str) -> i32 {
    all.iter().find(|info| info.name == name).unwrap().location
}

/// One of each type that there is a function for, and what else they are in.
const UNIFORMS: &str = "precision highp float;
    uniform float f1; uniform vec2 f2; uniform vec3 f3; uniform vec4 f4;
    uniform int i1; uniform ivec2 i2; uniform ivec3 i3; uniform ivec4 i4;
    uniform mat2 m2; uniform mat3 m3; uniform mat4 m4;
    uniform float list[3];
    struct Light { vec3 at; float bright[2]; };
    uniform Light lights[2];
    uniform float unused;
    void main() {
        float sum = f1 + f2.x + f3.x + f4.x + float(i1 + i2.x + i3.x + i4.x)
            + m2[0].x + m3[0].x + m4[0].x + list[0] + list[2]
            + lights[0].at.x + lights[0].bright[1] + lights[1].at.x + lights[1].bright[0];
        gl_FragColor = vec4(sum);
    }";
const CORNER: &str = "void main() { gl_Position = vec4(0.0); }";

#[test]
fn a_programs_uniforms_and_where_they_are() {
    in_each(|gl| {
        let program = program_of(gl, CORNER, UNIFORMS);
        let mut all = gl.get_active_uniforms(program);
        all.sort_by(|one, other| one.name.cmp(&other.name));
        let known: Vec<_> = all
            .iter()
            .map(|info| (info.name.as_str(), info.kind, info.size))
            .collect();
        // By OpenGL's numbers: `GL_FLOAT` and `GL_INT`, and those with several.
        let wanted = [
            ("f1", 0x1406, 1),
            ("f2", 0x8B50, 1),
            ("f3", 0x8B51, 1),
            ("f4", 0x8B52, 1),
            ("i1", 0x1404, 1),
            ("i2", 0x8B53, 1),
            ("i3", 0x8B54, 1),
            ("i4", 0x8B55, 1),
            ("lights[0].at", 0x8B51, 1),
            ("lights[0].bright[0]", 0x1406, 2),
            ("lights[1].at", 0x8B51, 1),
            ("lights[1].bright[0]", 0x1406, 2),
            ("list[0]", 0x1406, 3),
            ("m2", 0x8B5A, 1),
            ("m3", 0x8B5B, 1),
            ("m4", 0x8B5C, 1),
        ];
        assert_eq!(known, wanted);
        // The others of an array are behind its first, and no two at one place.
        let mut places: Vec<_> = all
            .iter()
            .flat_map(|info| info.location..info.location + info.size)
            .collect();
        places.sort_unstable();
        let count: i32 = all.iter().map(|info| info.size).sum();
        assert_eq!(places, (0..count).collect::<Vec<_>>());
        gl.use_program(program);
        let list = location(&all, "list[0]");
        gl.uniform_1fv(list, &[[1.0], [2.0], [3.0], [4.0]]);
        gl.uniform_1fv(list + 1, &[[5.0]]);
        let of = |gl: &mut Current<'_>, at| {
            let mut value = [0.0; 1];
            assert_eq!(gl.get_uniform_floats(program, at, &mut value), 1);
            value[0]
        };
        assert_eq!([0, 1, 2].map(|at| of(gl, list + at)), [1.0, 5.0, 3.0]);
        // The one too many is in nothing else.
        let others = all.iter().filter(|info| info.name.starts_with("lights"));
        for other in others {
            let mut value = [0.0; 3];
            gl.get_uniform_floats(program, other.location, &mut value);
            assert_eq!(value, [0.0; 3]);
        }
    });
}

#[test]
fn a_uniform_is_what_it_was_set_to() {
    in_each(|gl| {
        let program = program_of(gl, CORNER, UNIFORMS);
        let all = gl.get_active_uniforms(program);
        let at = |name| location(&all, name);
        gl.use_program(program);
        gl.uniform_1fv(at("f1"), &[[0.5]]);
        gl.uniform_2fv(at("f2"), &[[1.0, 2.0]]);
        gl.uniform_3fv(at("f3"), &[[3.0, 4.0, 5.0]]);
        gl.uniform_4fv(at("f4"), &[[6.0, 7.0, 8.0, 9.0]]);
        gl.uniform_1iv(at("i1"), &[[-1]]);
        gl.uniform_2iv(at("i2"), &[[2, 3]]);
        gl.uniform_3iv(at("i3"), &[[4, 5, i32::MIN]]);
        gl.uniform_4iv(at("i4"), &[[6, 7, 8, i32::MAX]]);
        let counted: [f32; 16] = std::array::from_fn(|at| at as f32);
        gl.uniform_matrix_2fv(at("m2"), false, &counted.as_chunks().0[..1]);
        gl.uniform_matrix_3fv(at("m3"), false, &counted.as_chunks().0[..1]);
        gl.uniform_matrix_4fv(at("m4"), false, &[counted]);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);

        let floats: [(&str, &[f32]); 7] = [
            ("f1", &[0.5]),
            ("f2", &[1.0, 2.0]),
            ("f3", &[3.0, 4.0, 5.0]),
            ("f4", &[6.0, 7.0, 8.0, 9.0]),
            ("m2", &counted[..4]),
            ("m3", &counted[..9]),
            ("m4", &counted),
        ];
        for (name, wanted) in floats {
            let mut value = [77.0; 17];
            let count = gl.get_uniform_floats(program, at(name), &mut value);
            assert_eq!(value[..count], *wanted, "{name}");
            assert!(value[count..].iter().all(|other| *other == 77.0));
            // With room for one fewer it is wrong, and nothing is written.
            let mut value = [77.0; 16];
            let room = &mut value[..wanted.len() - 1];
            assert_eq!(gl.get_uniform_floats(program, at(name), room), 0);
            assert_eq!(value, [77.0; 16]);
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        }
        let integers: [(&str, &[i32]); 4] = [
            ("i1", &[-1]),
            ("i2", &[2, 3]),
            ("i3", &[4, 5, i32::MIN]),
            ("i4", &[6, 7, 8, i32::MAX]),
        ];
        for (name, wanted) in integers {
            let mut value = [77; 5];
            let count = gl.get_uniform_integers(program, at(name), &mut value);
            assert_eq!(value[..count], *wanted, "{name}");
            assert!(value[count..].iter().all(|other| *other == 77));
        }

        // Of another type, and where there is none.
        gl.uniform_1iv(at("f1"), &[[1]]);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        gl.uniform_2fv(at("f2"), &[[0.0; 2]; 2]);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        gl.uniform_1fv(1000, &[[1.0]]);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        assert_eq!(gl.get_uniform_floats(program, 1000, &mut [0.0; 16]), 0);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        gl.uniform_1fv(at("list[0]"), &[]);
    });
}

/// Row by row there is only in WebGL 2.
#[test]
fn a_matrix_is_transposed_in_webgl_2() {
    with_angle(|display| {
        for (webgl, wanted) in [(WebGl::One, [0.0; 4]), (WebGl::Two, [1.0, 3.0, 2.0, 4.0])] {
            let mut context = display.create_context(webgl).unwrap();
            let mut gl = display.make_current(&mut context).unwrap();
            let program = program_of(&mut gl, CORNER, UNIFORMS);
            let at = location(&gl.get_active_uniforms(program), "m2");
            gl.use_program(program);
            gl.uniform_matrix_2fv(at, true, &[[1.0, 2.0, 3.0, 4.0]]);
            let mut value = [0.0; 4];
            gl.get_uniform_floats(program, at, &mut value);
            assert_eq!(value, wanted, "{webgl:?}");
        }
    });
}

/// The triangle's corners, and one more, by their numbers.
#[test]
fn vertices_are_drawn_by_their_numbers() {
    in_each(|gl| {
        picture(gl, None);
        let blue = program(gl, "vec4(0.0, 0.0, 1.0, 1.0)");
        gl.use_program(blue);
        triangle(gl);
        let mut drawn = |change: &mut dyn FnMut(&mut Current<'_>)| {
            gl.clear(gl::GL_COLOR_BUFFER_BIT);
            change(gl);
            let error = gl.get_error();
            (read(gl)[0] == BLUE, error)
        };
        let (triangles, bytes) = (gl::GL_TRIANGLES, gl::GL_UNSIGNED_BYTE);
        // Without a buffer an offset would be an address.
        for offset in [0, 1 << 20] {
            let without = drawn(&mut |gl| gl.draw_elements(triangles, 3, bytes, offset));
            assert_eq!(without, (false, gl::GL_INVALID_OPERATION));
        }
        let whole = drawn(&mut |gl| {
            let numbers = gl.create_buffer();
            gl.bind_buffer(gl::GL_ELEMENT_ARRAY_BUFFER, numbers);
            let numbers = [0, 0, 0, 0, 1, 2];
            gl.buffer_data(gl::GL_ELEMENT_ARRAY_BUFFER, &numbers, gl::GL_STATIC_DRAW);
            gl.draw_elements(triangles, 3, bytes, 3);
        });
        assert_eq!(whole, (true, gl::GL_NO_ERROR));
        // All of it is at one corner.
        let first = drawn(&mut |gl| gl.draw_elements(triangles, 3, bytes, 0));
        assert_eq!(first, (false, gl::GL_NO_ERROR));
        let shorts = gl::GL_UNSIGNED_SHORT;
        for (kind, offset, error) in [
            (bytes, 4, gl::GL_INVALID_OPERATION),
            (bytes, usize::MAX, gl::GL_INVALID_VALUE),
            (shorts, 1, gl::GL_INVALID_OPERATION),
            (gl::GL_FLOAT, 0, gl::GL_INVALID_ENUM),
        ] {
            let wrong = drawn(&mut |gl| gl.draw_elements(triangles, 3, kind, offset));
            assert_eq!(wrong, (false, error), "{kind:#x} from {offset}");
        }
    });
}

#[test]
fn a_programs_inputs() {
    in_each(|gl| {
        picture(gl, None);
        let given = program_of(
            gl,
            "attribute vec4 at; attribute vec4 color; varying vec4 seen;
            void main() { gl_Position = at; gl_PointSize = 100.0; seen = color; }",
            "precision mediump float; varying vec4 seen; void main() { gl_FragColor = seen; }",
        );
        gl.bind_attrib_location(given, 5, "color");
        gl.bind_attrib_location(given, 6, "at");
        // No input is called so.
        gl.bind_attrib_location(given, 7, "at\0");
        gl.link_program(given);
        let all = gl.get_active_attribs(given);
        assert_eq!([location(&all, "color"), location(&all, "at")], [5, 6]);
        gl.use_program(given);
        gl.vertex_attrib_4f(5, 0.0, 0.0, 1.0, 1.0);
        gl.vertex_attrib_4f(6, 0.0, 0.0, 0.0, 1.0);
        gl.draw_arrays(gl::GL_POINTS, 0, 1);
        assert!(read(gl).iter().all(|pixel| *pixel == BLUE));
        let mut value = [7.0; 5];
        let current = gl::GL_CURRENT_VERTEX_ATTRIB;
        assert_eq!(gl.get_vertex_attrib_floats(5, current, &mut value), 4);
        assert_eq!(value, [0.0, 0.0, 1.0, 1.0, 7.0]);
        assert_eq!(gl.get_vertex_attrib_floats(5, current, &mut value[..3]), 0);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);

        triangle(gl);
        gl.vertex_attrib_pointer(3, 2, gl::GL_FLOAT, false, 12, 8);
        let of = |gl: &mut Current<'_>, index, name| {
            let mut value = [7; 2];
            let count = gl.get_vertex_attrib_integers(index, name, &mut value);
            (count == 1 && value[1] == 7).then_some(value[0])
        };
        let enabled = gl::GL_VERTEX_ATTRIB_ARRAY_ENABLED;
        assert_eq!([0, 3].map(|at| of(gl, at, enabled)), [Some(1), Some(0)]);
        assert_eq!(of(gl, 3, gl::GL_VERTEX_ATTRIB_ARRAY_STRIDE), Some(12));
        let pointer = gl::GL_VERTEX_ATTRIB_ARRAY_POINTER;
        assert_eq!(gl.get_vertex_attrib_offset(3, pointer), Some(8));
        assert_eq!(gl.get_vertex_attrib_offset(0, pointer), Some(0));
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        for (index, name, error) in [
            (1000, pointer, gl::GL_INVALID_VALUE),
            (0, enabled, gl::GL_INVALID_ENUM),
        ] {
            assert_eq!(gl.get_vertex_attrib_offset(index, name), None);
            assert_eq!(gl.get_error(), error);
        }
        assert_eq!(of(gl, 1000, enabled), None);
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);

        let mut size = [0; 1];
        let array = gl::GL_ARRAY_BUFFER;
        assert_eq!(
            gl.get_buffer_integers(array, gl::GL_BUFFER_SIZE, &mut size),
            1
        );
        assert_eq!(size, [24]);
        assert_eq!(
            gl.get_buffer_integers(array, gl::GL_BUFFER_USAGE, &mut size),
            1
        );
        assert_eq!(size, [gl::GL_STATIC_DRAW.cast_signed()]);
    });
}

#[test]
fn a_program_is_looked_at_and_loses_a_shader() {
    in_each(|gl| {
        let blue = program(gl, "vec4(0.0, 0.0, 1.0, 1.0)");
        assert_eq!(gl.get_program_parameter(blue, gl::GL_VALIDATE_STATUS), 0);
        gl.validate_program(blue);
        assert_eq!(gl.get_program_parameter(blue, gl::GL_VALIDATE_STATUS), 1);
        let shader = gl.create_shader(gl::GL_VERTEX_SHADER);
        gl.detach_shader(blue, shader);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION, "it hasn't it");
        let bare = gl.create_program();
        gl.attach_shader(bare, shader);
        gl.detach_shader(bare, shader);
        gl.attach_shader(bare, shader);
    });
}

#[test]
fn what_numbers_a_shader_has() {
    in_each(|gl| {
        let vertex = gl::GL_VERTEX_SHADER;
        // OpenGL ES has them at least so far and so exact.
        let [least, greatest, bits] = gl.get_shader_precision_format(vertex, gl::GL_HIGH_FLOAT);
        assert!(least >= 62 && greatest >= 62 && bits >= 16);
        let [least, greatest, bits] = gl.get_shader_precision_format(vertex, gl::GL_LOW_INT);
        // One more of them is below 0, on every backend.
        assert!(least >= 8 && greatest == least - 1 && bits == 0);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        assert_eq!(gl.get_shader_precision_format(vertex, 5), [0; 3]);
        assert_eq!(gl.get_error(), gl::GL_INVALID_ENUM);
    });
}
