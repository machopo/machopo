//! Textures in space and in layers, pixels that come from a buffer, and samplers: what only
//! OpenGL ES 3 has.

use gl_angle::{Blocks, Current, Texels, gl};

use crate::angle::{SIDE, picture, program_of, read, with_two};

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const WHITE: [u8; 4] = [255; 4];
const NONE: [u8; 4] = [0; 4];

const RGBA: u32 = gl::GL_RGBA;
const BYTE: u32 = gl::GL_UNSIGNED_BYTE;
const FROM: u32 = gl::GL_PIXEL_UNPACK_BUFFER;
const VOLUMES: [u32; 2] = [gl::GL_TEXTURE_3D, gl::GL_TEXTURE_2D_ARRAY];

/// Draws all of the picture.
const VERTICES: &str = "#version 300 es
    void main() {
        vec2 at = vec2(gl_VertexID == 1 ? 3 : -1, gl_VertexID == 2 ? 3 : -1);
        gl_Position = vec4(at, 0, 1);
    }";

/// One that is bound to `target`, whose only level is the one that is made of it.
fn texture(gl: &mut Current<'_>, target: u32) {
    let texture = gl.create_texture();
    gl.bind_texture(target, texture);
    for (name, value) in [
        (gl::GL_TEXTURE_MIN_FILTER, gl::GL_NEAREST),
        (gl::GL_TEXTURE_MAG_FILTER, gl::GL_NEAREST),
    ] {
        gl.tex_parameter_i(target, name, value.cast_signed());
    }
}

/// Binds one with `bytes` in it.
fn buffer(gl: &mut Current<'_>, bytes: &[u8]) -> u32 {
    let buffer = gl.create_buffer();
    gl.bind_buffer(FROM, buffer);
    gl.buffer_data(FROM, bytes, gl::GL_STATIC_DRAW);
    buffer
}

/// The pixels of the texture bound to `target`, two in a row and two rows in each layer, of
/// which there are `N` halves.
fn pixels<const N: usize>(gl: &mut Current<'_>, target: u32) -> [[[u8; 4]; 2]; N] {
    let kind = if target == gl::GL_TEXTURE_3D {
        "sampler3D"
    } else {
        "sampler2DArray"
    };
    let program = program_of(
        gl,
        VERTICES,
        &format!(
            "#version 300 es
            precision highp float;
            uniform highp {kind} it;
            out vec4 color;
            void main() {{
                ivec2 at = ivec2(gl_FragCoord.xy);
                color = at.x < 2 ? texelFetch(it, ivec3(at.x, at.y % 2, at.y / 2), 0) : vec4(0);
            }}"
        ),
    );
    gl.use_program(program);
    gl.draw_arrays(gl::GL_TRIANGLES, 0, 3);
    let all = read(gl);
    std::array::from_fn(|row| [0, 1].map(|x| all[row * SIDE as usize + x]))
}

#[test]
fn a_texture_in_space_and_one_in_layers() {
    with_two(|gl| {
        picture(gl, None);
        for target in VOLUMES {
            texture(gl, target);
            let rgba = RGBA as i32;
            let all = [[RED, GREEN], [BLUE, WHITE], [WHITE, BLUE], [GREEN, RED]];
            let bytes = all.as_flattened().as_flattened();
            gl.tex_image_3d(target, 0, rgba, [2, 2, 2], 0, RGBA, BYTE, bytes);
            assert_eq!(pixels(gl, target), all);
            // A column of both layers, and of one only a pixel.
            let column = [NONE, NONE, WHITE, WHITE];
            let column = column.as_flattened();
            gl.tex_sub_image_3d(target, 0, [1, 0, 0], [1, 2, 2], RGBA, BYTE, column);
            gl.tex_sub_image_3d(target, 0, [0, 1, 1], [1, 1, 1], RGBA, BYTE, &NONE);
            let changed = [[RED, NONE], [BLUE, NONE], [WHITE, WHITE], [NONE, WHITE]];
            assert_eq!(pixels(gl, target), changed);
            assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
            // One too few, and beyond its end.
            let few = &bytes[1..];
            gl.tex_image_3d(target, 0, rgba, [2, 2, 2], 0, RGBA, BYTE, few);
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
            gl.tex_sub_image_3d(target, 0, [0; 3], [2, 2, 2], RGBA, BYTE, few);
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
            gl.tex_sub_image_3d(target, 0, [0, 0, 1], [2, 2, 2], RGBA, BYTE, bytes);
            assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
            assert_eq!(pixels(gl, target), changed);
            gl.tex_image_3d(target, 0, rgba, [2, 2, 2], 0, RGBA, BYTE, Texels::Zeros);
            assert_eq!(pixels(gl, target), [[NONE; 2]; 4]);
        }
    });
}

#[test]
fn pixels_come_from_the_buffer_that_is_bound() {
    in_all_ways(|gl, target, whole, part| {
        picture(gl, None);
        texture(gl, target);
        let all = [NONE, RED, GREEN, BLUE, WHITE];
        let own = buffer(gl, all.as_flattened());
        whole(gl, Texels::Buffer(4));
        let layer: [_; 2] = pixels(gl, target);
        assert_eq!(layer, [[RED, GREEN], [BLUE, WHITE]]);
        part(gl, Texels::Buffer(8));
        let after: [_; 2] = pixels(gl, target);
        assert_eq!(after, [[RED, GREEN], [BLUE, GREEN]]);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        // Beyond its end; and what isn't in it isn't looked for elsewhere.
        for wrong in [
            Texels::Buffer(8),
            Texels::Buffer(usize::MAX),
            Texels::Memory(all[1..].as_flattened()),
        ] {
            whole(gl, wrong);
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION, "{wrong:?}");
        }
        for wrong in [Texels::Buffer(20), Texels::Memory(&RED)] {
            part(gl, wrong);
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION, "{wrong:?}");
        }
        // Nor is what is said to be in one, if there is none.
        gl.bind_buffer(FROM, 0);
        for offset in [4, usize::MAX] {
            whole(gl, Texels::Buffer(offset));
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
            part(gl, Texels::Buffer(offset));
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        }
        part(gl, Texels::Buffer(0));
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
        assert_eq!(pixels(gl, target), after);
        gl.delete_buffer(own);
    });
}

type Upload = fn(&mut Current<'_>, Texels<'_>);

/// Has `test` done with what makes four pixels of the texture bound to a target, and then
/// writes the last of them.
fn in_all_ways(test: fn(&mut Current<'_>, u32, Upload, Upload)) {
    const SPACE: u32 = gl::GL_TEXTURE_3D;
    const LAYERS: u32 = gl::GL_TEXTURE_2D_ARRAY;
    let ways: [(u32, Upload, Upload); 2] = [
        (
            SPACE,
            |gl, from| gl.tex_image_3d(SPACE, 0, RGBA as i32, [2, 2, 1], 0, RGBA, BYTE, from),
            |gl, from| gl.tex_sub_image_3d(SPACE, 0, [1, 1, 0], [1; 3], RGBA, BYTE, from),
        ),
        (
            LAYERS,
            |gl, from| gl.tex_image_3d(LAYERS, 0, RGBA as i32, [2, 2, 1], 0, RGBA, BYTE, from),
            |gl, from| gl.tex_sub_image_3d(LAYERS, 0, [1, 1, 0], [1; 3], RGBA, BYTE, from),
        ),
    ];
    with_two(move |gl| {
        for (target, whole, part) in ways {
            test(gl, target, whole, part);
        }
    });
}

/// How they are in it is as `pixel_store_i` says.
#[test]
fn a_flat_textures_pixels_come_from_a_buffer_too() {
    in_two_flat(|gl| {
        // Two images of three rows of three pixels: of the second the last two of the lower
        // rows are meant.
        let mut all = [NONE; 18];
        [all[13], all[14], all[16], all[17]] = [RED, GREEN, BLUE, WHITE];
        buffer(gl, all.as_flattened());
        for (name, value) in [
            (gl::GL_UNPACK_ROW_LENGTH, 3),
            (gl::GL_UNPACK_SKIP_PIXELS, 1),
            (gl::GL_UNPACK_SKIP_ROWS, 1),
        ] {
            gl.pixel_store_i(name, value);
        }
        let (flat, rgba) = (gl::GL_TEXTURE_2D, RGBA as i32);
        gl.tex_image_2d(flat, 0, rgba, 2, 2, 0, RGBA, BYTE, Texels::Buffer(36));
        let corner = |gl: &mut Current<'_>| {
            let mut pixels = [NONE; 4];
            gl.read_pixels(0, 0, 2, 2, RGBA, BYTE, pixels.as_flattened_mut());
            pixels
        };
        assert_eq!(corner(gl), [RED, GREEN, BLUE, WHITE]);
        gl.tex_sub_image_2d(flat, 0, 0, 1, 2, 1, RGBA, BYTE, Texels::Buffer(36));
        assert_eq!(corner(gl), [RED, GREEN, RED, GREEN]);
        gl.tex_image_2d(flat, 0, rgba, 2, 2, 0, RGBA, BYTE, Texels::Buffer(40));
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);

        gl.pixel_store_i(gl::GL_UNPACK_IMAGE_HEIGHT, 3);
        gl.pixel_store_i(gl::GL_UNPACK_SKIP_IMAGES, 1);
        let volume = gl::GL_TEXTURE_3D;
        texture(gl, volume);
        let from = Texels::Buffer(0);
        gl.tex_image_3d(volume, 0, rgba, [2, 2, 1], 0, RGBA, BYTE, from);
        assert_eq!(pixels(gl, volume), [[RED, GREEN], [BLUE, WHITE]]);
    });
}

fn in_two_flat(test: fn(&mut Current<'_>)) {
    with_two(move |gl| {
        picture(gl, None);
        test(gl);
    });
}

/// Four by four pixels of a color of 5, 6 and 5 bits, as S3TC has them.
fn block([red, green, blue]: [u16; 3]) -> [u8; 8] {
    let [low, high] = (red << 11 | green << 5 | blue).to_le_bytes();
    [low, high, 0, 0, 0, 0, 0, 0]
}

#[test]
fn blocks_of_pixels_in_layers_and_from_a_buffer() {
    with_two(|gl| {
        gl.request_extension(c"GL_EXT_texture_compression_dxt1");
        if gl.get_error() != gl::GL_NO_ERROR {
            return;
        }
        picture(gl, None);
        let format = gl::GL_COMPRESSED_RGBA_S3TC_DXT1_EXT;
        let target = gl::GL_TEXTURE_2D_ARRAY;
        let (red, blue) = (block([31, 0, 0]), block([0, 0, 31]));
        let both = [red, blue].concat();
        let layers = |gl: &mut Current<'_>| {
            let all: [_; 4] = pixels(gl, target);
            assert_eq!([all[0], all[2]], [all[1], all[3]]);
            [all[0][0], all[2][0]]
        };
        texture(gl, target);
        let whole = |gl: &mut Current<'_>, from| {
            gl.compressed_tex_image_3d(target, 0, format, [4, 4, 2], 0, from);
        };
        let second = |gl: &mut Current<'_>, from| {
            gl.compressed_tex_sub_image_3d(target, 0, [0, 0, 1], [4, 4, 1], format, from);
        };
        whole(gl, Blocks::Memory(&both));
        assert_eq!(layers(gl), [RED, BLUE]);
        second(gl, Blocks::Memory(&red));
        assert_eq!(layers(gl), [RED, RED]);
        whole(gl, Blocks::Memory(&both[1..]));
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
        second(gl, Blocks::Memory(&both));
        assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);

        let from = |offset, size| Blocks::Buffer { offset, size };
        // There is none: it isn't looked for anywhere.
        for offset in [0, 1 << 40] {
            whole(gl, from(offset, 16));
            second(gl, from(offset, 8));
            gl.compressed_tex_image_2d(gl::GL_TEXTURE_2D, 0, format, 4, 4, 0, from(offset, 8));
            gl.compressed_tex_sub_image_2d(
                gl::GL_TEXTURE_2D,
                0,
                0,
                0,
                4,
                4,
                format,
                from(offset, 8),
            );
        }
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        assert_eq!(layers(gl), [RED, RED]);

        buffer(gl, &[red, blue, red].concat());
        whole(gl, from(8, 16));
        assert_eq!(layers(gl), [BLUE, RED]);
        second(gl, from(8, 8));
        assert_eq!(layers(gl), [BLUE, BLUE]);
        for (offset, size, error) in [
            (16, 16, gl::GL_INVALID_OPERATION),
            (0, 15, gl::GL_INVALID_VALUE),
            (0, -1, gl::GL_INVALID_VALUE),
        ] {
            whole(gl, from(offset, size));
            assert_eq!(gl.get_error(), error, "{offset} {size}");
        }
        second(gl, from(17, 8));
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        // Which is no address in it.
        whole(gl, Blocks::Memory(&both));
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        assert_eq!(layers(gl), [BLUE, BLUE]);

        let flat = gl::GL_TEXTURE_2D;
        texture(gl, flat);
        let rows = |gl: &mut Current<'_>| {
            let program = program_of(
                gl,
                VERTICES,
                "#version 300 es
                uniform mediump sampler2D it;
                out mediump vec4 color;
                void main() { color = texelFetch(it, ivec2(gl_FragCoord.xy) % 8, 0); }",
            );
            gl.use_program(program);
            gl.draw_arrays(gl::GL_TRIANGLES, 0, 3);
            let all = read(gl);
            [all[0], all[4]]
        };
        gl.compressed_tex_image_2d(flat, 0, format, 8, 4, 0, from(0, 16));
        assert_eq!(rows(gl), [RED, BLUE]);
        gl.compressed_tex_sub_image_2d(flat, 0, 4, 0, 4, 4, format, from(16, 8));
        assert_eq!(rows(gl), [RED, RED]);
    });
}

#[test]
fn room_for_all_of_a_textures_levels() {
    with_two(|gl| {
        picture(gl, None);
        gl.clear_color(0.0, 1.0, 0.0, 1.0);
        gl.clear(gl::GL_COLOR_BUFFER_BIT);
        for target in VOLUMES {
            texture(gl, target);
            gl.tex_storage_3d(target, 2, gl::GL_RGBA8, 2, 2, 2);
            let mut levels = [0];
            gl.get_tex_integers(target, gl::GL_TEXTURE_IMMUTABLE_LEVELS, &mut levels);
            assert_eq!(levels, [2]);
            // What is drawn, to its second layer.
            gl.copy_tex_sub_image_3d(target, 0, 1, 0, 1, 3, 3, 1, 2);
            let layers = pixels(gl, target);
            gl.clear_color(0.0, 1.0, 0.0, 1.0);
            gl.clear(gl::GL_COLOR_BUFFER_BIT);
            assert_eq!(layers, [[NONE; 2], [NONE; 2], [NONE, GREEN], [NONE, GREEN]]);
            assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
            // It stays so.
            gl.tex_storage_3d(target, 1, gl::GL_RGBA8, 2, 2, 2);
            assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
            gl.copy_tex_sub_image_3d(target, 0, 0, 0, 2, 0, 0, 1, 1);
            assert_eq!(gl.get_error(), gl::GL_INVALID_VALUE);
        }
        let flat = gl::GL_TEXTURE_2D;
        texture(gl, flat);
        gl.tex_storage_2d(flat, 4, gl::GL_RGBA8, 8, 2);
        let mut levels = [0];
        gl.get_tex_integers(flat, gl::GL_TEXTURE_IMMUTABLE_LEVELS, &mut levels);
        assert_eq!((levels, gl.get_error()), ([4], gl::GL_NO_ERROR));
        // Eight pixels are halved three times.
        texture(gl, flat);
        gl.tex_storage_2d(flat, 5, gl::GL_RGBA8, 8, 2);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
    });
}

/// It says how a texture is read, whatever the texture says.
#[test]
fn a_sampler() {
    with_two(|gl| {
        picture(gl, None);
        let flat = gl::GL_TEXTURE_2D;
        texture(gl, flat);
        let both = [RED, BLUE];
        let both = both.as_flattened();
        gl.tex_image_2d(flat, 0, RGBA as i32, 2, 1, 0, RGBA, BYTE, both);
        // As near the middle as every GPU tells from it: Direct3D's have a texel in 256 parts.
        let program = program_of(
            gl,
            VERTICES,
            "#version 300 es
            uniform mediump sampler2D it;
            out mediump vec4 color;
            void main() { color = texture(it, vec2(0.5 - 1.0 / 256.0, 0.5)); }",
        );
        gl.use_program(program);
        let middle = |gl: &mut Current<'_>| {
            gl.draw_arrays(gl::GL_TRIANGLES, 0, 3);
            read(gl)[0]
        };
        assert_eq!(middle(gl), RED);
        let sampler = gl.create_sampler();
        assert_ne!(sampler, 0);
        let linear = gl::GL_LINEAR.cast_signed();
        gl.sampler_parameter_i(sampler, gl::GL_TEXTURE_MIN_FILTER, linear);
        gl.sampler_parameter_i(sampler, gl::GL_TEXTURE_MAG_FILTER, linear);
        gl.sampler_parameter_f(sampler, gl::GL_TEXTURE_MAX_LOD, 2.5);
        assert_eq!(middle(gl), RED);
        gl.bind_sampler(0, sampler);
        let [red, green, blue, alpha] = middle(gl);
        assert!(
            red.abs_diff(128) < 4 && blue.abs_diff(128) < 4,
            "{red} {blue}"
        );
        assert_eq!([green, alpha], [0, 255]);

        let mut value = [7; 2];
        let name = gl::GL_TEXTURE_MAG_FILTER;
        assert_eq!(gl.get_sampler_integers(sampler, name, &mut value), 1);
        assert_eq!(value, [linear, 7]);
        let mut value = [7.0; 2];
        let name = gl::GL_TEXTURE_MAX_LOD;
        assert_eq!(gl.get_sampler_floats(sampler, name, &mut value), 1);
        assert_eq!(value, [2.5, 7.0]);
        assert_eq!(gl.get_error(), gl::GL_NO_ERROR);
        assert_eq!(gl.get_sampler_floats(sampler, name, &mut []), 0);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
        assert_eq!(gl.get_sampler_integers(sampler + 1, name, &mut [0]), 0);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);

        gl.delete_sampler(sampler);
        assert_eq!(middle(gl), RED);
        gl.bind_sampler(0, sampler);
        assert_eq!(gl.get_error(), gl::GL_INVALID_OPERATION);
    });
}
