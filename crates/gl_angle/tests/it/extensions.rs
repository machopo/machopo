//! What a context has beyond OpenGL ES, once it was asked for.

use std::ffi::CString;

use gl_angle::{Blocks, Current, Display, WebGl, gl};

use crate::angle::{SIDE, picture, program, program_of, read, with_angle};

const NOTHING: [u8; 4] = [0; 4];
const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

/// Has `test` done in a context of WebGL 1's with those of `extensions`, if the driver has
/// all of them.
fn with(extensions: &'static [&str], test: fn(&mut Current<'_>)) {
    with_angle(move |display| in_context(display, WebGl::One, extensions, test));
}

/// As [`with`], and in one of WebGL 2's with those of `in_two`: what the others bring it has
/// by itself.
fn with_or_in_two(
    extensions: &'static [&str],
    in_two: &'static [&str],
    test: fn(&mut Current<'_>),
) {
    with(extensions, test);
    with_angle(move |display| in_context(display, WebGl::Two, in_two, test));
}

fn in_context(
    display: &mut Display,
    webgl: WebGl,
    extensions: &[&str],
    test: fn(&mut Current<'_>),
) {
    let mut context = display.create_context(webgl).unwrap();
    let mut gl = display.make_current(&mut context).unwrap();
    if extensions.iter().all(|name| request(&mut gl, name)) {
        test(&mut gl);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR, "{extensions:?}");
    } else {
        println!("not here: {extensions:?}");
    }
}

fn has(list: &str, name: &str) -> bool {
    list.split(' ').any(|one| one == name)
}

/// Whether the context has `name` now.
fn request(gl: &mut Current<'_>, name: &str) -> bool {
    gl.request_extension(&CString::new(name).unwrap());
    let [on, _] = gl.extensions();
    let is_on = has(&on, name);
    assert_eq!(gl.get_error() == gl::GL_NO_ERROR, is_on, "{name}");
    is_on
}

/// Each once: a page that never asked draws as WebGL alone does.
#[test]
fn nothing_is_there_before_it_was_asked_for() {
    with_angle(|display| {
        let mut context = display.create_context(WebGl::One).unwrap();
        let mut gl = display.make_current(&mut context).unwrap();
        let name = "GL_ANGLE_instanced_arrays";
        let [on, requestable] = gl.extensions();
        assert!(!has(&on, name) && has(&requestable, name), "{on}");
        let refused: [fn(&mut Current<'_>); 5] = [
            |gl| gl.draw_arrays_instanced(gl::GL_TRIANGLES, 0, 3, 1),
            |gl| gl.vertex_attrib_divisor(0, 1),
            |gl| gl.bind_vertex_array(0),
            |gl| gl.draw_buffers(&[]),
            |gl| gl.multi_draw_arrays(gl::GL_TRIANGLES, &[0], &[3]),
        ];
        for call in refused {
            call(&mut gl);
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        }
        assert_eq!(gl.create_vertex_array(), 0);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        assert!(request(&mut gl, name));
        gl.vertex_attrib_divisor(0, 1);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        // Again is no error, but what no driver has is one.
        assert!(request(&mut gl, name));
        assert!(!request(&mut gl, "GL_EXT_what_nobody_has"));
        assert!(!gl.vendor().is_empty() && gl.vendor() != gl.renderer());
    });
}

/// The corners of the square of 1 pixel in the lower left, in clip space.
fn corner_square(gl: &mut Current<'_>) {
    let side = 2.0 / SIDE as f32 - 1.0;
    let corners = [-1f32, -1., side, -1., -1., side, side, side].map(f32::to_ne_bytes);
    let buffer = gl.create_buffer();
    gl.bind_buffer(gl::GL_ARRAY_BUFFER, buffer);
    gl.buffer_data(
        gl::GL_ARRAY_BUFFER,
        corners.as_flattened(),
        gl::GL_STATIC_DRAW,
    );
    gl.vertex_attrib_pointer(0, 2, gl::GL_FLOAT, false, 0, 0);
    gl.enable_vertex_attrib_array(0);
}

/// The columns of the lowest row that aren't as they were.
fn drawn(gl: &mut Current<'_>) -> Vec<usize> {
    let pixels = read(gl);
    let (lowest, above) = pixels.split_at(SIDE as usize);
    assert!(above.iter().all(|pixel| *pixel == NOTHING));
    let drawn = (0..lowest.len()).filter(|at| lowest[*at] != NOTHING);
    gl.clear(gl::GL_COLOR_BUFFER_BIT);
    drawn.collect()
}

/// Draws a pixel for each time over, as far right as its number: the columns.
fn squares(gl: &mut Current<'_>) {
    picture(gl, None);
    let program = program_of(
        gl,
        "attribute vec2 at; attribute float right;
        void main() { gl_Position = vec4(at + vec2(right / 16.0, 0.0), 0.0, 1.0); }",
        "void main() { gl_FragColor = vec4(1.0); }",
    );
    for name in [c"at", c"right"] {
        gl.bind_attrib_location(program, u32::from(name == c"right"), name.to_str().unwrap());
    }
    gl.link_program(program);
    gl.use_program(program);
    corner_square(gl);
    let columns: Vec<u8> = (0..8).flat_map(|at| (at as f32).to_ne_bytes()).collect();
    let buffer = gl.create_buffer();
    gl.bind_buffer(gl::GL_ARRAY_BUFFER, buffer);
    gl.buffer_data(gl::GL_ARRAY_BUFFER, &columns, gl::GL_STATIC_DRAW);
    gl.vertex_attrib_pointer(1, 1, gl::GL_FLOAT, false, 0, 0);
    gl.enable_vertex_attrib_array(1);
    gl.vertex_attrib_divisor(1, 1);
    let indices = gl.create_buffer();
    gl.bind_buffer(gl::GL_ELEMENT_ARRAY_BUFFER, indices);
    let numbers = [9u16, 0, 1, 2, 3].map(u16::to_ne_bytes);
    let numbers = numbers.as_flattened();
    gl.buffer_data(gl::GL_ELEMENT_ARRAY_BUFFER, numbers, gl::GL_STATIC_DRAW);
}

const STRIP: u32 = gl::GL_TRIANGLE_STRIP;
const SHORT: u32 = gl::GL_UNSIGNED_SHORT;

#[test]
fn a_thing_is_drawn_many_times_over() {
    with_or_in_two(&["GL_ANGLE_instanced_arrays"], &[], |gl| {
        squares(gl);
        gl.draw_arrays_instanced(STRIP, 0, 4, 3);
        assert_eq!(drawn(gl), [0, 1, 2]);
        gl.draw_elements_instanced(STRIP, 4, SHORT, 2, 2);
        assert_eq!(drawn(gl), [0, 1]);
        gl.vertex_attrib_divisor(1, 2);
        gl.draw_arrays_instanced(STRIP, 0, 4, 3);
        assert_eq!(drawn(gl), [0, 1]);
        for instances in [0, -1] {
            gl.draw_elements_instanced(STRIP, 4, SHORT, 2, instances);
            let error = if instances < 0 {
                gl::GL_INVALID_VALUE
            } else {
                gl::GL_NO_ERROR
            };
            assert_eq!(gl.get_error(), error);
            assert!(drawn(gl).is_empty());
        }
        // More than there are numbers for, in the program's own memory or not.
        gl.bind_buffer(gl::GL_ELEMENT_ARRAY_BUFFER, 0);
        gl.draw_elements_instanced(STRIP, 4, SHORT, 2, 2);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        assert!(drawn(gl).is_empty());
    });
}

/// Of lists that aren't as long, no more is read than the shortest has.
#[test]
fn many_are_drawn_at_once() {
    const BOTH: &[&str] = &["GL_ANGLE_instanced_arrays", "GL_ANGLE_multi_draw"];
    with_or_in_two(BOTH, &["GL_ANGLE_multi_draw"], |gl| {
        squares(gl);
        gl.vertex_attrib_divisor(1, 0);
        // A line a pixel long would be another shape: points, each at its own column.
        let points = gl::GL_POINTS;
        let program = program_of(
            gl,
            "attribute vec2 at; attribute float right; void main() {
                gl_PointSize = 1.0;
                gl_Position = vec4((right + 0.5) / 16.0 - 1.0, 0.0 * at.x - 0.97, 0.0, 1.0);
            }",
            "void main() { gl_FragColor = vec4(1.0); }",
        );
        gl.bind_attrib_location(program, 0, "at");
        gl.bind_attrib_location(program, 1, "right");
        gl.link_program(program);
        gl.use_program(program);
        gl.multi_draw_arrays(points, &[0, 3], &[1, 1]);
        assert_eq!(drawn(gl), [0, 3]);
        gl.multi_draw_arrays(points, &[0, 2, 3], &[1]);
        assert_eq!(drawn(gl), [0]);
        gl.multi_draw_arrays(points, &[], &[]);
        assert!(drawn(gl).is_empty());
        gl.multi_draw_elements(points, &[1, 2], SHORT, &[2, 6]);
        assert_eq!(drawn(gl), [0, 2, 3]);
        gl.multi_draw_elements(points, &[1, 2], SHORT, &[4]);
        assert_eq!(drawn(gl), [1]);
        gl.multi_draw_arrays_instanced(points, &[1, 2], &[1, 1], &[1, 0]);
        assert_eq!(drawn(gl), [1]);
        gl.multi_draw_arrays_instanced(points, &[1, 2], &[1, 1], &[1]);
        assert_eq!(drawn(gl), [1]);
        gl.multi_draw_elements_instanced(points, &[1, 1], SHORT, &[2, 8], &[0, 5]);
        assert_eq!(drawn(gl), [3]);
        gl.multi_draw_elements_instanced(points, &[1, 1], SHORT, &[2, 8], &[1]);
        assert_eq!(drawn(gl), [0]);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        // One that is wrong has none drawn.
        gl.multi_draw_arrays(points, &[0, 1], &[1, -1]);
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
        gl.multi_draw_elements(points, &[1, 1], SHORT, &[2, 3]);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        gl.multi_draw_elements_instanced(points, &[1, 1], SHORT, &[2, 2], &[1, -1]);
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
        gl.multi_draw_arrays_instanced(points, &[0, 1], &[1, 1], &[1, -1]);
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
        assert!(drawn(gl).is_empty());
        gl.bind_buffer(gl::GL_ELEMENT_ARRAY_BUFFER, 0);
        gl.multi_draw_elements(points, &[1], SHORT, &[2]);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        assert!(drawn(gl).is_empty());
    });
}

/// Each has its own attributes and indices, and what is bound for others stays.
#[test]
fn an_array_of_vertices_keeps_where_they_are() {
    with_or_in_two(&["GL_OES_vertex_array_object"], &[], |gl| {
        picture(gl, None);
        let white = program(gl, "vec4(1.0)");
        gl.use_program(white);
        corner_square(gl);
        let [one, other] = [(); 2].map(|()| gl.create_vertex_array());
        assert!(one != 0 && other != 0 && one != other);
        let is_on = |gl: &mut Current<'_>| {
            let mut is_on = [7];
            gl.get_vertex_attrib_integers(0, gl::GL_VERTEX_ATTRIB_ARRAY_ENABLED, &mut is_on);
            is_on[0]
        };
        for (array, wanted) in [(one, 0), (0, 1)] {
            gl.bind_vertex_array(array);
            let mut bound = [0];
            gl.get_integers(gl::GL_VERTEX_ARRAY_BINDING_OES, &mut bound);
            assert_eq!((bound[0] as u32, is_on(gl)), (array, wanted));
        }
        gl.draw_arrays(STRIP, 0, 4);
        assert_eq!(drawn(gl), [0]);
        // The one that is bound is gone with it, and the context's own is there again.
        gl.bind_vertex_array(other);
        gl.delete_vertex_array(other);
        assert_eq!(is_on(gl), 1);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        gl.bind_vertex_array(other);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        gl.delete_vertex_array(one);
    });
}

/// A shader's colors go to textures of their own, or nowhere.
#[test]
fn several_pictures_are_drawn_at_once() {
    with(&["GL_EXT_draw_buffers"], |gl| {
        let first = picture(gl, None);
        let second = picture(gl, None);
        let [zeroth, next] = [0, 1].map(|at| gl::GL_COLOR_ATTACHMENT0 + at);
        for (at, texture) in [(zeroth, first), (next, second)] {
            gl.framebuffer_texture_2d(gl::GL_FRAMEBUFFER, at, gl::GL_TEXTURE_2D, texture, 0);
        }
        let vertices = "attribute vec2 at; void main() { gl_Position = vec4(at, 0.0, 1.0); }";
        let both = program_of(
            gl,
            vertices,
            "#extension GL_EXT_draw_buffers : require
            void main() {
                gl_FragData[0] = vec4(1.0, 0.0, 0.0, 1.0);
                gl_FragData[1] = vec4(0.0, 0.0, 1.0, 1.0);
            }",
        );
        gl.use_program(both);
        corner_square(gl);
        let mut of_each = |buffers: &[u32]| {
            gl.draw_buffers(buffers);
            assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
            gl.draw_arrays(STRIP, 0, 4);
            gl.draw_buffers(&[zeroth, next]);
            let of_each = [first, second].map(|texture| {
                let (target, at) = (gl::GL_FRAMEBUFFER, gl::GL_COLOR_ATTACHMENT0);
                gl.framebuffer_texture_2d(target, at, gl::GL_TEXTURE_2D, texture, 0);
                gl.framebuffer_texture_2d(target, next, gl::GL_TEXTURE_2D, 0, 0);
                let pixel = read(gl)[0];
                gl.clear(gl::GL_COLOR_BUFFER_BIT);
                pixel
            });
            for (at, texture) in [(zeroth, first), (next, second)] {
                gl.framebuffer_texture_2d(gl::GL_FRAMEBUFFER, at, gl::GL_TEXTURE_2D, texture, 0);
            }
            of_each
        };
        assert_eq!(of_each(&[zeroth, next]), [RED, BLUE]);
        assert_eq!(of_each(&[gl::GL_NONE, next]), [NOTHING, BLUE]);
        assert_eq!(of_each(&[zeroth]), [RED, NOTHING]);
        assert_eq!(of_each(&[]), [NOTHING, NOTHING]);
        // Each has a place of its own, and there are only so many.
        gl.draw_buffers(&[next]);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        let mut most = [0];
        gl.get_integers(gl::GL_MAX_DRAW_BUFFERS, &mut most);
        assert!(most[0] >= 4);
        gl.draw_buffers(&vec![gl::GL_NONE; most[0] as usize + 1]);
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
    });
}

/// A block of 4 by 4 pixels of one color, as DXT1 has it: that twice, then which of both
/// each is.
fn block([red, green, blue]: [u16; 3]) -> [u8; 8] {
    let color = (red << 11 | green << 5 | blue).to_le_bytes();
    let mut block = [0; 8];
    block[..2].copy_from_slice(&color);
    block[2..4].copy_from_slice(&color);
    block
}

#[test]
fn a_texture_of_blocks() {
    with(&["GL_EXT_texture_compression_dxt1"], |gl| {
        let format = gl::GL_COMPRESSED_RGBA_S3TC_DXT1_EXT;
        let target = gl::GL_TEXTURE_2D;
        picture(gl, None);
        let sampled = program_of(
            gl,
            "attribute vec2 at; varying vec2 from;
            void main() { from = at * 0.5 + 0.5; gl_Position = vec4(at, 0.0, 1.0); }",
            "precision mediump float; varying vec2 from; uniform sampler2D picture;
            void main() { gl_FragColor = texture2D(picture, from); }",
        );
        gl.use_program(sampled);
        let corners = [-1f32, -1., 1., -1., -1., 1., 1., 1.].map(f32::to_ne_bytes);
        let buffer = gl.create_buffer();
        gl.bind_buffer(gl::GL_ARRAY_BUFFER, buffer);
        gl.buffer_data(
            gl::GL_ARRAY_BUFFER,
            corners.as_flattened(),
            gl::GL_STATIC_DRAW,
        );
        gl.vertex_attrib_pointer(0, 2, gl::GL_FLOAT, false, 0, 0);
        gl.enable_vertex_attrib_array(0);
        let texture = gl.create_texture();
        gl.bind_texture(target, texture);
        let nearest = gl::GL_NEAREST.cast_signed();
        for name in [gl::GL_TEXTURE_MIN_FILTER, gl::GL_TEXTURE_MAG_FILTER] {
            gl.tex_parameter_i(target, name, nearest);
        }
        let (red, blue) = (block([31, 0, 0]), block([0, 0, 31]));
        let both = [red, blue].concat();
        gl.compressed_tex_image_2d(target, 0, format, 8, 4, 0, Blocks::Memory(&both));
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        let ends = |gl: &mut Current<'_>| {
            gl.draw_arrays(STRIP, 0, 4);
            let pixels = read(gl);
            [pixels[0], pixels[pixels.len() - 1]]
        };
        assert_eq!(ends(gl), [RED, BLUE]);
        gl.compressed_tex_sub_image_2d(target, 0, 4, 0, 4, 4, format, Blocks::Memory(&red));
        gl.compressed_tex_sub_image_2d(target, 0, 0, 0, 4, 4, format, Blocks::Memory(&blue));
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        assert_eq!(ends(gl), [BLUE, RED]);
        // As long as so many blocks are, neither shorter nor longer, and whole ones.
        for (width, bytes) in [(8, &both[..15]), (8, &both[..0]), (4, &both[..])] {
            gl.compressed_tex_image_2d(target, 0, format, width, 4, 0, Blocks::Memory(bytes));
            assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
            gl.compressed_tex_sub_image_2d(
                target,
                0,
                0,
                0,
                width,
                4,
                format,
                Blocks::Memory(bytes),
            );
            assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
        }
        gl.compressed_tex_sub_image_2d(target, 0, 1, 0, 4, 4, format, Blocks::Memory(&red));
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        assert_eq!(ends(gl), [BLUE, RED]);
    });
}

/// How colors are mixed, and which are written, of one that a shader's go to and of no other.
#[test]
fn each_that_colors_go_to_is_as_it_is_told() {
    with_angle(|display| {
        let extensions = ["GL_OES_draw_buffers_indexed"];
        in_context(display, WebGl::Two, &extensions, |gl| {
            let names = [
                gl::GL_BLEND_EQUATION_RGB,
                gl::GL_BLEND_EQUATION_ALPHA,
                gl::GL_BLEND_SRC_RGB,
                gl::GL_BLEND_DST_RGB,
                gl::GL_BLEND_SRC_ALPHA,
                gl::GL_BLEND_DST_ALPHA,
            ];
            let of = |gl: &mut Current<'_>, index| {
                names.map(|name| {
                    let mut set = [0];
                    assert_eq!(gl.get_indexed_integers(name, index, &mut set), 1);
                    set[0] as u32
                })
            };
            // Adds, and what is there is no more.
            let begin = [0x8006, 0x8006, 1, 0, 1, 0];
            assert_eq!(of(gl, 1), begin);
            // Less, and more.
            gl.blend_equation_indexed(1, 0x8007);
            gl.blend_func_indexed(1, 0x0302, 0x0303);
            assert_eq!(of(gl, 1), [0x8007, 0x8007, 0x0302, 0x0303, 0x0302, 0x0303]);
            gl.blend_equation_separate_indexed(1, 0x8008, 0x800B);
            gl.blend_func_separate_indexed(1, 0x0300, 0x0301, 0x0304, 0x0305);
            assert_eq!(of(gl, 1), [0x8008, 0x800B, 0x0300, 0x0301, 0x0304, 0x0305]);
            assert_eq!(of(gl, 0), begin);

            gl.color_mask_indexed(1, false, true, true, false);
            let mask = |gl: &mut Current<'_>, index| {
                let mut set = [7; 4];
                let count = gl.get_indexed_integers(gl::GL_COLOR_WRITEMASK, index, &mut set);
                assert_eq!(count, 4);
                set
            };
            assert_eq!([mask(gl, 1), mask(gl, 0)], [[0, 1, 1, 0], [1; 4]]);
            gl.color_mask_indexed(2, true, false, false, true);
            assert_eq!(mask(gl, 2), [1, 0, 0, 1]);

            // What a whole context is told is the first's.
            gl.enable_indexed(gl::GL_BLEND, 1);
            assert!(!gl.is_enabled(gl::GL_BLEND));
            gl.enable_indexed(gl::GL_BLEND, 0);
            assert!(gl.is_enabled(gl::GL_BLEND));
            gl.disable_indexed(gl::GL_BLEND, 1);
            assert!(gl.is_enabled(gl::GL_BLEND));
            gl.disable_indexed(gl::GL_BLEND, 0);
            assert!(!gl.is_enabled(gl::GL_BLEND));
            assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
            gl.enable_indexed(gl::GL_BLEND, 1000);
            assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
        });
    });
}

/// Which corner has the color of all of a triangle.
#[test]
fn the_first_or_the_last_corner_says_what_is_flat() {
    with_angle(|display| {
        in_context(display, WebGl::Two, &["GL_ANGLE_provoking_vertex"], |gl| {
            picture(gl, None);
            let vertex = "#version 300 es\nflat out vec4 dye;
                 void main() {
                     vec2 at = vec2(gl_VertexID & 1, gl_VertexID >> 1) * 4.0 - 1.0;
                     dye = gl_VertexID == 0 ? vec4(1, 0, 0, 1) : vec4(0, 0, 1, 1);
                     gl_Position = vec4(at, 0, 1);
                 }";
            let fragment =
                "#version 300 es\nprecision mediump float; flat in vec4 dye; out vec4 color;
                 void main() { color = dye; }";
            let program = program_of(gl, vertex, fragment);
            gl.use_program(program);
            let draw = |gl: &mut Current<'_>| {
                gl.draw_arrays(gl::GL_TRIANGLES, 0, 3);
                read(gl)[0]
            };
            assert_eq!(draw(gl), BLUE);
            gl.provoking_vertex(gl::GL_FIRST_VERTEX_CONVENTION_ANGLE);
            assert_eq!(draw(gl), RED);
            let mut set = [0];
            gl.get_integers(gl::GL_PROVOKING_VERTEX_ANGLE, &mut set);
            assert_eq!(set[0] as u32, gl::GL_FIRST_VERTEX_CONVENTION_ANGLE);
            assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
            gl.provoking_vertex(0);
            assert_eq!(gl.get_error(), gl::GL_INVALID_ENUM);
        });
    });
}

/// What a shader keeps of a pixel is there for the next draw, and rests while another
/// framebuffer is bound for a while.
#[test]
fn planes_keep_what_is_drawn_to_them() {
    let extensions = ["GL_ANGLE_shader_pixel_local_storage"];
    with_angle(move |display| {
        in_context(display, WebGl::Two, &extensions, |gl| {
            let [first, second] = [(); 2].map(|()| {
                let texture = gl.create_texture();
                gl.bind_texture(gl::GL_TEXTURE_2D, texture);
                gl.tex_storage_2d(gl::GL_TEXTURE_2D, 1, gl::GL_RGBA8, SIDE, SIDE);
                texture
            });
            let vertex = "#version 300 es
                 void main() {
                     vec2 at = vec2(gl_VertexID & 1, gl_VertexID >> 1) * 4.0 - 1.0;
                     gl_Position = vec4(at, 0, 1);
                 }";
            let fragment = "#version 300 es
                 #extension GL_ANGLE_shader_pixel_local_storage : require
                 precision mediump float;
                 layout(binding = 0, rgba8) uniform lowp pixelLocalANGLE sum;
                 layout(binding = 1, rgba8, noncoherent) uniform lowp pixelLocalANGLE last;
                 void main() {
                     pixelLocalStoreANGLE(last, pixelLocalLoadANGLE(sum));
                     pixelLocalStoreANGLE(sum, pixelLocalLoadANGLE(sum) + vec4(0.2, 0, 0, 0));
                 }";
            let program = program_of(gl, vertex, fragment);
            gl.use_program(program);
            gl.viewport(0, 0, SIDE, SIDE);
            gl.disable(gl::GL_DITHER);
            let target = gl::GL_FRAMEBUFFER;
            let [planes, other] = [(); 2].map(|()| gl.create_framebuffer());
            gl.bind_framebuffer(target, planes);
            gl.framebuffer_texture_pixel_local_storage(0, first, 0, 0, 0);
            gl.framebuffer_texture_pixel_local_storage(1, second, 0, 0, 1);
            let of = |gl: &mut Current<'_>, plane, name| {
                let mut set = [7; 4];
                let count = gl.get_plane_integers(plane, name, &mut set);
                set[..count].to_vec()
            };
            assert_eq!(of(gl, 0, gl::GL_PIXEL_LOCAL_USAGE_ANGLE), [0]);
            assert_eq!(of(gl, 1, gl::GL_PIXEL_LOCAL_USAGE_ANGLE), [1]);
            let its = of(gl, 1, gl::GL_PIXEL_LOCAL_TEXTURE_NAME_ANGLE);
            assert_eq!(its, [second.cast_signed()]);

            gl.framebuffer_pixel_local_clear_value_fv(0, &[0.0, 0.0, 0.0, 1.0]);
            gl.framebuffer_pixel_local_clear_value_iv(0, &[1, -2, 3, -4]);
            gl.framebuffer_pixel_local_clear_value_uiv(0, &[1, 2, 3, u32::MAX]);
            let name = gl::GL_PIXEL_LOCAL_CLEAR_VALUE_INT_ANGLE;
            assert_eq!(of(gl, 0, name), [1, -2, 3, -4]);
            let mut unsigned = [7; 5];
            let name = gl::GL_PIXEL_LOCAL_CLEAR_VALUE_UNSIGNED_INT_ANGLE;
            assert_eq!(gl.get_plane_unsigned_integers(0, name, &mut unsigned), 4);
            assert_eq!(unsigned, [1, 2, 3, u32::MAX, 7]);
            let mut floats = [7.0; 5];
            let name = gl::GL_PIXEL_LOCAL_CLEAR_VALUE_FLOAT_ANGLE;
            assert_eq!(gl.get_plane_floats(0, name, &mut floats), 4);
            assert_eq!(floats, [0.0, 0.0, 0.0, 1.0, 7.0]);

            let active = |gl: &mut Current<'_>| {
                let mut set = [7];
                gl.get_integers(gl::GL_PIXEL_LOCAL_STORAGE_ACTIVE_PLANES_ANGLE, &mut set);
                set[0]
            };
            let [zero, filled, loaded] = [
                gl::GL_LOAD_OP_ZERO_ANGLE,
                gl::GL_LOAD_OP_CLEAR_ANGLE,
                gl::GL_LOAD_OP_LOAD_ANGLE,
            ];
            let stored = gl::GL_STORE_OP_STORE_ANGLE;
            gl.begin_pixel_local_storage(&[filled, zero]);
            assert_eq!(active(gl), 2);
            gl.draw_arrays(gl::GL_TRIANGLES, 0, 3);
            gl.pixel_local_storage_barrier();
            gl.framebuffer_pixel_local_storage_interrupt();
            gl.bind_framebuffer(target, other);
            assert_eq!(active(gl), 0);
            gl.bind_framebuffer(target, planes);
            gl.framebuffer_pixel_local_storage_restore();
            assert_eq!(active(gl), 2);
            gl.draw_arrays(gl::GL_TRIANGLES, 0, 3);
            gl.end_pixel_local_storage(&[stored, stored]);
            assert_eq!(active(gl), 0);
            gl.begin_pixel_local_storage(&[loaded]);
            assert_eq!(active(gl), 1);
            gl.end_pixel_local_storage_implicit();
            assert_eq!(active(gl), 0);
            assert_eq!(gl.get_error(), gl::GL_NO_ERROR);

            gl.bind_framebuffer(target, other);
            for (texture, wanted) in [(first, [102, 0, 0, 255]), (second, [51, 0, 0, 255])] {
                let (at, flat) = (gl::GL_COLOR_ATTACHMENT0, gl::GL_TEXTURE_2D);
                gl.framebuffer_texture_2d(target, at, flat, texture, 0);
                assert!(read(gl).iter().all(|pixel| *pixel == wanted));
            }
        });
    });
}

/// Of a texture, of a shader, and how what is drawn is clipped and filled.
#[test]
fn what_else_there_is() {
    with(&["GL_EXT_texture_filter_anisotropic"], |gl| {
        picture(gl, None);
        let (target, name) = (gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MAX_ANISOTROPY_EXT);
        gl.tex_parameter_f(target, name, 1.5);
        let mut set = [0.0, 7.0];
        assert_eq!(gl.get_tex_floats(target, name, &mut set), 1);
        assert_eq!(set, [1.5, 7.0]);
        assert_eq!(gl.get_tex_floats(target, name, &mut []), 0);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
    });
    with(&[], |gl| {
        let shader = gl.create_shader(gl::GL_VERTEX_SHADER);
        assert_eq!(gl.get_translated_shader_source(shader), "");
        gl.shader_source(shader, "void main() { gl_Position = vec4(0.5); }");
        gl.compile_shader(shader);
        assert!(!gl.get_translated_shader_source(shader).is_empty());
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        assert_eq!(gl.get_translated_shader_source(77), "");
        // One of how long it is, one of itself.
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
    });
    with(&["GL_EXT_clip_control"], |gl| {
        gl.clip_control(gl::GL_UPPER_LEFT_EXT, gl::GL_ZERO_TO_ONE_EXT);
        let mut set = [0];
        gl.get_integers(gl::GL_CLIP_ORIGIN_EXT, &mut set);
        assert_eq!(set[0] as u32, gl::GL_UPPER_LEFT_EXT);
        gl.clip_control(1, 2);
        assert_eq!(gl.get_error(), gl::GL_INVALID_ENUM);
    });
    with(&["GL_EXT_polygon_offset_clamp"], |gl| {
        gl.polygon_offset_clamp(1.0, 2.0, 0.25);
        let mut set = [0.0];
        gl.get_floats(gl::GL_POLYGON_OFFSET_CLAMP_EXT, &mut set);
        assert_eq!(set, [0.25]);
    });
    with(&["GL_ANGLE_polygon_mode"], |gl| {
        gl.polygon_mode(gl::GL_FRONT_AND_BACK, gl::GL_LINE_ANGLE);
        let mut set = [0];
        gl.get_integers(gl::GL_POLYGON_MODE_ANGLE, &mut set);
        assert_eq!(set[0] as u32, gl::GL_LINE_ANGLE);
    });
}
