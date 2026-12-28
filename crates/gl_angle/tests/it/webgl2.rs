//! What only OpenGL ES 3 has, and so WebGL 2.

use gl_angle::{Current, WebGl, gl};

use crate::angle::{SIDE, picture, program_of, read, triangle, with_angle};

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

fn in_two(test: fn(&mut Current<'_>)) {
    with_angle(move |display| {
        let mut context = display.create_context(WebGl::Two).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        test(&mut gl);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
    });
}

/// Draws all of the picture.
const VERTICES: &str = "#version 300 es
    void main() {
        vec2 at = vec2(gl_VertexID == 1 ? 3 : -1, gl_VertexID == 2 ? 3 : -1);
        gl_Position = vec4(at, 0, 1);
    }";

#[test]
fn a_uniform_without_a_sign_or_with_more_columns_than_rows() {
    in_two(|gl| {
        let program = program_of(
            gl,
            VERTICES,
            "#version 300 es
            precision highp float;
            uniform uint u1; uniform uvec2 u2; uniform uvec3 u3; uniform uvec4 u4;
            uniform mat2x3 m2x3; uniform mat2x4 m2x4; uniform mat3x2 m3x2;
            uniform mat3x4 m3x4; uniform mat4x2 m4x2; uniform mat4x3 m4x3;
            out vec4 color;
            void main() {
                color = vec4(u1 + u2.x + u3.x + u4.x)
                    + m2x3[0].x + m2x4[0].x + m3x2[0].x + m3x4[0].x + m4x2[0].x + m4x3[0].x;
            }",
        );
        let all = gl.get_active_uniforms(program);
        let at = |name| all.iter().find(|info| info.name == name).unwrap().location;
        gl.use_program(program);
        gl.uniform_1uiv(at("u1"), &[[u32::MAX]]);
        gl.uniform_2uiv(at("u2"), &[[1, 1 << 31]]);
        gl.uniform_3uiv(at("u3"), &[[2, 3, 4]]);
        gl.uniform_4uiv(at("u4"), &[[5, 6, 7, 8]]);
        let unsigned: [(&str, &[u32]); 4] = [
            ("u1", &[u32::MAX]),
            ("u2", &[1, 1 << 31]),
            ("u3", &[2, 3, 4]),
            ("u4", &[5, 6, 7, 8]),
        ];
        for (name, wanted) in unsigned {
            let mut value = [77; 5];
            let count = gl.get_uniform_unsigned_integers(program, at(name), &mut value);
            assert_eq!(value[..count], *wanted, "{name}");
            assert!(value[count..].iter().all(|other| *other == 77));
            let room = &mut value[..wanted.len() - 1];
            assert_eq!(gl.get_uniform_unsigned_integers(program, at(name), room), 0);
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        }
        let counted: [f32; 12] = std::array::from_fn(|at| at as f32);
        for is_transposed in [false, true] {
            gl.uniform_matrix_2x3fv(at("m2x3"), is_transposed, &counted.as_chunks().0[..1]);
            gl.uniform_matrix_2x4fv(at("m2x4"), is_transposed, &counted.as_chunks().0[..1]);
            gl.uniform_matrix_3x2fv(at("m3x2"), is_transposed, &counted.as_chunks().0[..1]);
            gl.uniform_matrix_3x4fv(at("m3x4"), is_transposed, &[counted]);
            gl.uniform_matrix_4x2fv(at("m4x2"), is_transposed, &counted.as_chunks().0[..1]);
            gl.uniform_matrix_4x3fv(at("m4x3"), is_transposed, &[counted]);
            for [columns, rows] in [[2, 3], [2, 4], [3, 2], [3, 4], [4, 2], [4, 3]] {
                let mut value = [77.0; 13];
                let name = format!("m{columns}x{rows}");
                let at = all.iter().find(|info| info.name == name).unwrap().location;
                let count = gl.get_uniform_floats(program, at, &mut value);
                let wanted: Vec<f32> = (0..columns * rows)
                    .map(|at| {
                        let (column, row) = (at / rows, at % rows);
                        let at = if is_transposed {
                            row * columns + column
                        } else {
                            at
                        };
                        at as f32
                    })
                    .collect();
                assert_eq!(value[..count], wanted, "{name}, {is_transposed}");
            }
        }
    });
}

/// By `GL_INT`, from a buffer and not.
#[test]
fn an_input_of_whole_numbers() {
    const INT: u32 = 0x1404;
    in_two(|gl| {
        picture(gl, None);
        let program = program_of(
            gl,
            "#version 300 es
            layout(location = 0) in vec2 at;
            layout(location = 3) in ivec4 of;
            layout(location = 4) in uvec4 too;
            flat out int is_right;
            void main() {
                gl_Position = vec4(at, 0, 1);
                is_right = int(of == ivec4(-1, 2, -3, 2147483647)
                    && too == uvec4(1, 2, 3, 4294967295u));
            }",
            "#version 300 es
            flat in mediump int is_right;
            out mediump vec4 color;
            void main() { color = vec4(0, 0, is_right, 1); }",
        );
        gl.use_program(program);
        triangle(gl);
        let mut is_right = |change: &mut dyn FnMut(&mut Current<'_>)| {
            change(gl);
            gl.draw_arrays(gl::GL_TRIANGLES, 0, 3);
            assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
            read(gl)[0] == BLUE
        };
        let current = gl::GL_CURRENT_VERTEX_ATTRIB;
        assert!(is_right(&mut |gl| {
            gl.vertex_attrib_i4i(3, -1, 2, -3, i32::MAX);
            gl.vertex_attrib_i4ui(4, 1, 2, 3, u32::MAX);
            let mut value = [7; 5];
            assert_eq!(
                gl.get_vertex_attrib_pure_integers(3, current, &mut value),
                4
            );
            assert_eq!(value, [-1, 2, -3, i32::MAX, 7]);
            // The bits of those without a sign.
            assert_eq!(
                gl.get_vertex_attrib_pure_integers(4, current, &mut value),
                4
            );
            assert_eq!(value, [1, 2, 3, -1, 7]);
            let room = &mut value[..3];
            assert_eq!(gl.get_vertex_attrib_pure_integers(4, current, room), 0);
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        }));
        assert!(!is_right(&mut |gl| gl.vertex_attrib_i4i(3, -1, 2, -3, 4)));
        let read_from_buffer = &mut |gl: &mut Current<'_>| {
            let buffer = gl.create_buffer();
            gl.bind_buffer(gl::GL_ARRAY_BUFFER, buffer);
            let one = [-1, 2, -3, i32::MAX];
            let numbers: Vec<i32> = [0; 2].into_iter().chain([one; 3].concat()).collect();
            let bytes: Vec<u8> = numbers.iter().flat_map(|one| one.to_ne_bytes()).collect();
            gl.buffer_data(gl::GL_ARRAY_BUFFER, &bytes, gl::GL_STATIC_DRAW);
            gl.vertex_attrib_i_pointer(3, 4, INT, 16, 8);
            gl.enable_vertex_attrib_array(3);
        };
        assert!(is_right(read_from_buffer));
        // Of a type that isn't whole.
        gl.vertex_attrib_i_pointer(3, 4, gl::GL_FLOAT, 16, 8);
        assert_eq!(gl.get_error(), gl::GL_INVALID_ENUM);
    });
}

#[test]
fn vertices_are_drawn_from_a_range_of_numbers() {
    in_two(|gl| {
        picture(gl, None);
        let program = program_of(
            gl,
            VERTICES,
            "#version 300 es
            out mediump vec4 color; void main() { color = vec4(0, 0, 1, 1); }",
        );
        gl.use_program(program);
        let (triangles, bytes) = (gl::GL_TRIANGLES, gl::GL_UNSIGNED_BYTE);
        // Without a buffer an offset would be an address.
        for offset in [0, 1 << 20] {
            gl.draw_range_elements(triangles, [0, 2], 3, bytes, offset);
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        }
        let numbers = gl.create_buffer();
        gl.bind_buffer(gl::GL_ELEMENT_ARRAY_BUFFER, numbers);
        let (target, numbers) = (gl::GL_ELEMENT_ARRAY_BUFFER, [9, 0, 1, 2]);
        gl.buffer_data(target, &numbers, gl::GL_STATIC_DRAW);
        for (range, offset, error) in [
            ([2, 0], 1, gl::GL_INVALID_VALUE),
            ([0, 2], 2, gl::GL_INVALID_OPERATION),
        ] {
            gl.draw_range_elements(triangles, range, 3, bytes, offset);
            assert_eq!(gl.get_error(), error);
            assert_eq!(read(gl)[0], [0; 4]);
        }
        gl.draw_range_elements(triangles, [0, 2], 3, bytes, 1);
        assert!(read(gl).iter().all(|pixel| *pixel == BLUE));
    });
}

/// A shader's outputs are by its names, and each goes where `draw_buffers` says.
#[test]
fn a_shaders_outputs() {
    in_two(|gl| {
        let [first, second] = [(); 2].map(|()| picture(gl, None));
        let [zeroth, next] = [0, 1].map(|at| gl::GL_COLOR_ATTACHMENT0 + at);
        for (at, texture) in [(zeroth, first), (next, second)] {
            gl.framebuffer_texture_2d(gl::GL_FRAMEBUFFER, at, gl::GL_TEXTURE_2D, texture, 0);
        }
        let program = program_of(
            gl,
            VERTICES,
            "#version 300 es
            layout(location = 1) out mediump vec4 blue;
            layout(location = 0) out mediump vec4 red;
            void main() { red = vec4(1, 0, 0, 1); blue = vec4(0, 0, 1, 1); }",
        );
        let named = ["red", "blue", "green", "red\0"];
        let locations = named.map(|name| gl.get_frag_data_location(program, name));
        assert_eq!(locations, [0, 1, -1, -1]);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        assert_eq!(gl.get_frag_data_location(77, "red"), -1);
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
        let unlinked = gl.create_program();
        assert_eq!(gl.get_frag_data_location(unlinked, "red"), -1);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);

        gl.use_program(program);
        gl.draw_buffers(&[gl::GL_NONE, next]);
        gl.draw_arrays(gl::GL_TRIANGLES, 0, 3);
        assert_eq!(read(gl)[0], [0; 4]);
        gl.draw_buffers(&[zeroth, next]);
        gl.draw_arrays(gl::GL_TRIANGLES, 0, 3);
        assert_eq!(read(gl)[0], RED);
        let (target, texture) = (gl::GL_FRAMEBUFFER, gl::GL_TEXTURE_2D);
        gl.framebuffer_texture_2d(target, next, texture, 0, 0);
        gl.framebuffer_texture_2d(target, zeroth, texture, second, 0);
        assert!(read(gl).iter().all(|pixel| *pixel == BLUE));
        assert_eq!(read(gl).len(), (SIDE * SIDE) as usize);
    });
}

/// `GL_MAX_ELEMENT_INDEX` is of 64 bits, and the others are told as such, too.
#[test]
fn a_number_of_64_bits() {
    in_two(|gl| {
        let mut most = [7; 2];
        assert_eq!(gl.get_long_integers(0x8D6B, &mut most), 1);
        assert!(most[0] >= (1 << 24) - 1 && most[1] == 7, "{most:?}");
        let mut side = [0];
        gl.get_integers(gl::GL_MAX_TEXTURE_SIZE, &mut side);
        assert_eq!(gl.get_long_integers(gl::GL_MAX_TEXTURE_SIZE, &mut most), 1);
        assert_eq!(most[0], i64::from(side[0]));
        assert_eq!(
            gl.get_long_integers(gl::GL_MAX_VIEWPORT_DIMS, &mut most[..1]),
            0
        );
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        assert_eq!(most, [i64::from(side[0]), 7]);
    });
}

/// In WebGL 1 they are errors, and nothing else.
#[test]
fn webgl_1_has_none_of_them() {
    with_angle(|display| {
        let mut context = display.create_context(WebGl::One).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        let refused: [fn(&mut Current<'_>); 7] = [
            |gl| gl.vertex_attrib_i4i(0, 1, 2, 3, 4),
            |gl| gl.vertex_attrib_i4ui(0, 1, 2, 3, 4),
            |gl| gl.vertex_attrib_i_pointer(0, 1, 0x1404, 0, 0),
            |gl| gl.uniform_1uiv(0, &[[1]]),
            |gl| gl.uniform_matrix_2x3fv(0, false, &[[0.0; 6]]),
            |gl| gl.draw_range_elements(gl::GL_TRIANGLES, [0, 2], 3, gl::GL_UNSIGNED_BYTE, 0),
            |gl| assert_eq!(gl.get_frag_data_location(1, "color"), -1),
        ];
        for call in refused {
            call(&mut gl);
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        }
    });
}
