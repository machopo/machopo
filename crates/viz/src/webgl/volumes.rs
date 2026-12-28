//! Textures in space and in layers, what comes to them from a page's buffers, and how a
//! sampler has them read: what only WebGL 2 has.

use gfx::Size;
use gl_angle::{Display, gl};
use protocol::webgl::{
    Answer, Blocks, BufferId, Command, Data, DrawingBufferAttributes, Extension, Numbers, Part,
    PixelStoreParams, Plain, ProgramId, Question, SamplerId, ShaderId, Texels, TextureId,
    WebGlVersion, push,
};

use super::context::tests::pixels;
use super::context::{Context, Over};
use super::drawing_buffer::tests::{CLEAR, clear_color, error, new, run};
use super::pictures::tests::Viz;
use super::tests::with_angle;
use crate::wgpu_renderer::drawing_tests;

type Rows<const N: usize> = [[[u8; 4]; 2]; N];

const NONE: [u8; 4] = [0; 4];
const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const WHITE: [u8; 4] = [255; 4];
/// What nothing is to be read of.
const WRONG: [u8; 4] = [1, 2, 3, 4];

const FLAT: u32 = gl::GL_TEXTURE_2D;
const SPACE: u32 = gl::GL_TEXTURE_3D;
const LAYERS: u32 = gl::GL_TEXTURE_2D_ARRAY;

/// As large as what [`pixels`] reads.
const SIZE: Size = Size::new(32, 16);

/// Rows of the pixels that a buffer has, one after another.
const PACKED: PixelStoreParams = PixelStoreParams {
    alignment: 1,
    row_length: 0,
    image_height: 0,
    skip_pixels: 0,
    skip_rows: 0,
    skip_images: 0,
};

/// What is drawn on it is there to be read as it is.
const PLAIN: DrawingBufferAttributes = DrawingBufferAttributes {
    alpha: true,
    depth: false,
    stencil: false,
    antialias: false,
    premultiplied_alpha: true,
    is_preserved: false,
};

/// A context of WebGL 2's.
fn with_context(
    buffer: DrawingBufferAttributes,
    test: impl FnOnce(&mut Display, &mut Context) + Send + 'static,
) {
    let _gpu = drawing_tests::gpu();
    with_angle(move |display| {
        let viz = Viz::new();
        let (mut context, _) = new(display, &viz.images, WebGlVersion::Two, SIZE, buffer);
        test(display, &mut context);
    });
}

/// Makes a program for each target, of the target's own number.
fn programs() -> Vec<Command<'static>> {
    let kinds = [
        (FLAT, "sampler2D", "ivec2(at.x, at.y)"),
        (SPACE, "sampler3D", "ivec3(at.x, at.y % 2, at.y / 2)"),
        (LAYERS, "sampler2DArray", "ivec3(at.x, at.y % 2, at.y / 2)"),
    ];
    let of_each = kinds.into_iter().flat_map(|(target, kind, at)| {
        let vertex = "#version 300 es
            void main() {
                vec2 at = vec2(gl_VertexID == 1 ? 3 : -1, gl_VertexID == 2 ? 3 : -1);
                gl_Position = vec4(at, 0, 1);
            }";
        let fragment = format!(
            "#version 300 es
            precision highp float;
            uniform highp {kind} it;
            out vec4 color;
            void main() {{
                ivec2 at = ivec2(gl_FragCoord.xy);
                color = texelFetch(it, {at}, 0);
            }}"
        );
        let program = ProgramId(target);
        let shaders = [
            (ShaderId(target), gl::GL_VERTEX_SHADER, vertex.to_owned()),
            (ShaderId(target + 1), gl::GL_FRAGMENT_SHADER, fragment),
        ];
        let mut commands = vec![Command::CreateProgram { program }];
        for (shader, kind, source) in shaders {
            commands.extend([
                Command::CreateShader { shader, kind },
                Command::ShaderSource {
                    shader,
                    source: source.leak(),
                },
                Command::CompileShader { shader },
                Command::AttachShader { program, shader },
            ]);
        }
        commands.push(Command::LinkProgram { program });
        commands
    });
    of_each.collect()
}

/// A texture of the target's own number, bound to it, whose only level is its first.
fn texture(target: u32) -> [Command<'static>; 4] {
    let texture = TextureId(target);
    let read_as = |name| {
        Command::Plain(Plain::TexParameteri {
            target,
            name,
            value: gl::GL_NEAREST.cast_signed(),
        })
    };
    [
        Command::CreateTexture { texture },
        Command::BindTexture {
            target,
            texture: Some(texture),
        },
        read_as(gl::GL_TEXTURE_MIN_FILTER),
        read_as(gl::GL_TEXTURE_MAG_FILTER),
    ]
}

/// One that has `data`, bound for pixels to come from.
fn buffer(data: &'static [u8]) -> [Command<'static>; 3] {
    let target = gl::GL_PIXEL_UNPACK_BUFFER;
    let buffer = BufferId(1);
    [
        Command::CreateBuffer { buffer },
        Command::BindBuffer {
            target,
            buffer: Some(buffer),
        },
        Command::BufferDataFrom {
            target,
            data: Data(data),
            usage: gl::GL_STATIC_DRAW,
        },
    ]
}

fn unbind_buffer() -> Command<'static> {
    Command::BindBuffer {
        target: gl::GL_PIXEL_UNPACK_BUFFER,
        buffer: None,
    }
}

fn image<'a>(target: u32, size: [i32; 3], pixels: Texels<'a>) -> Command<'a> {
    Command::TexImage {
        part: Part::All,
        target,
        level: 0,
        internal_format: gl::GL_RGBA.cast_signed(),
        size,
        border: 0,
        format: gl::GL_RGBA,
        kind: gl::GL_UNSIGNED_BYTE,
        pixels,
    }
}

fn sub_image<'a>(target: u32, at: [i32; 3], size: [i32; 3], pixels: Texels<'a>) -> Command<'a> {
    Command::TexSubImage {
        part: Part::All,
        target,
        level: 0,
        at,
        size,
        format: gl::GL_RGBA,
        kind: gl::GL_UNSIGNED_BYTE,
        pixels,
    }
}

/// The first two pixels of the first rows of what is bound to `target`, which has two rows a
/// layer.
fn rows<const N: usize>(display: &mut Display, context: &mut Context, target: u32) -> Rows<N> {
    let draw = [
        Command::UseProgram {
            program: Some(ProgramId(target)),
        },
        Command::DrawArrays {
            mode: gl::GL_TRIANGLES,
            first: 0,
            count: 3,
        },
    ];
    run(display, context, &draw);
    let all = pixels(display, context);
    let width = usize::try_from(SIZE.width).unwrap();
    std::array::from_fn(|row| [0, 1].map(|x| all[row * width + x]))
}

#[test]
fn a_texture_has_the_layers_that_it_is_given() {
    with_context(PLAIN, |display, context| {
        run(display, context, &programs());
        for target in [SPACE, LAYERS] {
            run(display, context, &texture(target));
            let all = [[RED, GREEN], [BLUE, WHITE], [WHITE, BLUE], [GREEN, RED]];
            let pixels = Texels::Here(Data(all.as_flattened().as_flattened()));
            run(display, context, &[image(target, [2, 2, 2], pixels)]);
            assert_eq!(rows(display, context, target), all);
            // The upper right one of the second.
            let pixels = Texels::Here(Data(&BLUE));
            let part = sub_image(target, [1, 1, 1], [1, 1, 1], pixels);
            run(display, context, &[part]);
            let mut changed = all;
            changed[3][1] = BLUE;
            assert_eq!(rows(display, context, target), changed);
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
            run(display, context, &[image(target, [2, 2, 2], Texels::Zeros)]);
            assert_eq!(rows(display, context, target), [[NONE; 2]; 4]);
        }
        assert_eq!(error(display, context), gl::GL_NO_ERROR);
    });
}

/// It says how they are there each time, and what comes along with a command after that has
/// nothing between its rows, as ever.
#[test]
fn pixels_that_are_in_a_buffer() {
    with_context(PLAIN, |display, context| {
        run(display, context, &programs());
        // Two images of three rows of three pixels, after one that isn't meant, and each row
        // has four bytes more than its pixels: of the second the first two are meant of the
        // upper two rows, and one image is before them.
        let mut all = [WRONG; 1 + 4 * 3 * 3];
        let mut set = |image: usize, row: usize, pixels: [[u8; 4]; 2]| {
            let start = 1 + (image * 3 + row) * 4;
            all[start..start + 2].copy_from_slice(&pixels);
        };
        set(1, 1, [RED, GREEN]);
        set(1, 2, [BLUE, WHITE]);
        set(2, 1, [WHITE, BLUE]);
        set(2, 2, [GREEN, RED]);
        let all: &'static [u8] = all.as_flattened().to_vec().leak();
        let wanted = [[RED, GREEN], [BLUE, WHITE], [WHITE, BLUE], [GREEN, RED]];
        let params = PixelStoreParams {
            alignment: 8,
            row_length: 3,
            image_height: 3,
            skip_pixels: 0,
            skip_rows: 1,
            skip_images: 1,
        };
        run(display, context, &buffer(all));
        let from = |offset, params| Texels::InBuffer { offset, params };
        for target in [SPACE, LAYERS] {
            run(display, context, &texture(target));
            run(
                display,
                context,
                &[image(target, [2, 2, 2], from(4, params))],
            );
            assert_eq!(rows(display, context, target), wanted);
            // Rows of four without the alignment, and the pixel after the first.
            let others = PixelStoreParams {
                alignment: 1,
                row_length: 4,
                skip_pixels: 1,
                ..params
            };
            let part = sub_image(target, [0, 1, 0], [1, 1, 2], from(4, others));
            run(display, context, &[part]);
            let mut changed = wanted;
            (changed[1][0], changed[3][0]) = (GREEN, BLUE);
            assert_eq!(rows(display, context, target), changed);
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
            // One too few.
            let beyond = image(target, [2, 2, 2], from(4 + 13 * 4, params));
            run(display, context, &[beyond]);
            assert_eq!(error(display, context), gl::GL_INVALID_OPERATION);
        }

        run(display, context, &texture(FLAT));
        let flat = image(FLAT, [2, 2, 1], from(4 + 12 * 4, params));
        run(display, context, &[flat]);
        assert_eq!(rows(display, context, FLAT), [wanted[0], wanted[1]]);
        let packed = from(4 + 16 * 4, PACKED);
        let part = sub_image(FLAT, [0, 1, 0], [2, 1, 1], packed);
        run(display, context, &[part]);
        assert_eq!(rows(display, context, FLAT), [wanted[0], wanted[0]]);

        // Of three bytes each, two rows of one: nothing is between them, nor skipped.
        let mut own = image(FLAT, [1, 2, 1], Texels::Here(Data(&[9, 8, 7, 6, 5, 4])));
        if let Command::TexImage {
            internal_format,
            format,
            ..
        } = &mut own
        {
            (*internal_format, *format) = (gl::GL_RGB.cast_signed(), gl::GL_RGB);
        }
        let last = image(FLAT, [2, 2, 1], from(4, params));
        run(display, context, &[last, unbind_buffer(), own]);
        assert_eq!(error(display, context), gl::GL_NO_ERROR);
        let [[first, _], [second, _]] = rows(display, context, FLAT);
        assert_eq!([first, second], [[9, 8, 7, 255], [6, 5, 4, 255]]);

        // Without the buffer there are none.
        run(display, context, &[image(FLAT, [1, 1, 1], from(4, PACKED))]);
        assert_eq!(error(display, context), gl::GL_INVALID_OPERATION);
    });
}

/// Four by four pixels of a color of 5, 6 and 5 bits, as S3TC has them.
const fn block(color: u16) -> [u8; 8] {
    let [low, high] = color.to_le_bytes();
    [low, high, low, high, 0, 0, 0, 0]
}

#[test]
fn blocks_of_pixels_in_layers() {
    const RED_BLOCK: [u8; 8] = block(31 << 11);
    const BLUE_BLOCK: [u8; 8] = block(31);
    const FORMAT: u32 = gl::GL_COMPRESSED_RGBA_S3TC_DXT1_EXT;
    let _gpu = drawing_tests::gpu();
    with_angle(|display| {
        let viz = Viz::new();
        let (mut context, created) = new(display, &viz.images, WebGlVersion::Two, SIZE, PLAIN);
        let context = &mut context;
        let extension = Extension::WebglCompressedTextureS3tc;
        if !created.extensions.has(extension) {
            return;
        }
        run(display, context, &programs());
        run(display, context, &[Command::EnableExtension(extension)]);
        run(display, context, &texture(LAYERS));
        let whole = |blocks| Command::CompressedTexImage {
            target: LAYERS,
            level: 0,
            internal_format: FORMAT,
            size: [4, 4, 2],
            border: 0,
            blocks,
        };
        let second = |blocks| Command::CompressedTexSubImage {
            target: LAYERS,
            level: 0,
            at: [0, 0, 1],
            size: [4, 4, 1],
            format: FORMAT,
            blocks,
        };
        // The first of each layer: two of the rows that are drawn are of each.
        let layers = |display: &mut Display, context: &mut Context| {
            let all: Rows<4> = rows(display, context, LAYERS);
            [all[0][0], all[2][0]]
        };
        let both: &'static [u8] = [RED_BLOCK, BLUE_BLOCK].concat().leak();
        run(display, context, &[whole(Blocks::Here(Data(both)))]);
        assert_eq!(layers(display, context), [RED, BLUE]);
        run(display, context, &[second(Blocks::Here(Data(&RED_BLOCK)))]);
        assert_eq!(layers(display, context), [RED, RED]);

        let from = |offset, size| Blocks::InBuffer { offset, size };
        // There is no buffer: nothing is done.
        run(display, context, &[whole(from(0, 16)), second(from(8, 8))]);
        assert_eq!(layers(display, context), [RED, RED]);
        run(display, context, &buffer(both));
        run(display, context, &[second(from(8, 8))]);
        assert_eq!(layers(display, context), [RED, BLUE]);
        // What came before by itself has no part in it, nor in the one after.
        let before = Command::BlocksBefore(Data(&RED_BLOCK));
        run(display, context, &[before, whole(from(0, 16))]);
        assert_eq!(layers(display, context), [RED, BLUE]);
        let last = second(Blocks::Here(Data(&RED_BLOCK)));
        run(display, context, &[unbind_buffer(), last]);
        assert_eq!(layers(display, context), [RED, RED]);
        assert_eq!(error(display, context), gl::GL_NO_ERROR);
        run(display, context, &buffer_again());
        run(display, context, &[whole(from(8, 16))]);
        assert_eq!(error(display, context), gl::GL_INVALID_OPERATION);
    });
}

fn buffer_again() -> [Command<'static>; 1] {
    [Command::BindBuffer {
        target: gl::GL_PIXEL_UNPACK_BUFFER,
        buffer: Some(BufferId(1)),
    }]
}

/// Of a canvas that has no alpha there is none to copy, whatever OpenGL has it drawn on.
#[test]
fn what_is_drawn_is_copied_to_a_layer() {
    for alpha in [true, false] {
        let buffer = DrawingBufferAttributes { alpha, ..PLAIN };
        with_context(buffer, move |display, context| {
            run(display, context, &programs());
            for target in [SPACE, LAYERS] {
                run(display, context, &texture(target));
                let storage = |internal_format| {
                    Command::Plain(Plain::TexStorage3D {
                        target,
                        levels: 1,
                        internal_format,
                        width: 2,
                        height: 2,
                        depth: 2,
                    })
                };
                let copy = Command::CopyTexSubImage {
                    target,
                    level: 0,
                    to: [1, 0, 1],
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 2,
                };
                let green = clear_color([0.0, 1.0, 0.0, 1.0]);
                // `RGB8`, which has an alpha of all.
                run(display, context, &[storage(0x8051), green, CLEAR, copy]);
                let black = [0, 0, 0, 255];
                let wanted = [[black; 2], [black; 2], [black, GREEN], [black, GREEN]];
                assert_eq!(rows(display, context, target), wanted);
                assert_eq!(error(display, context), gl::GL_NO_ERROR);
                let delete = Command::DeleteTexture {
                    texture: TextureId(target),
                };
                run(display, context, &[delete]);
                run(display, context, &texture(target));
                run(display, context, &[storage(gl::GL_RGBA8), copy]);
                let wrong = if alpha { 0 } else { gl::GL_INVALID_OPERATION };
                assert_eq!(error(display, context), wrong);
            }
            run(display, context, &texture(FLAT));
            let copy = Command::CopyTexImage2D {
                target: FLAT,
                level: 0,
                internal_format: gl::GL_RGBA8,
                x: 0,
                y: 0,
                width: 2,
                height: 2,
                border: 0,
            };
            run(display, context, &[copy]);
            let wrong = if alpha { 0 } else { gl::GL_INVALID_OPERATION };
            assert_eq!(error(display, context), wrong);
        });
    }
}

#[test]
fn how_a_sampler_has_a_texture_read() {
    with_context(PLAIN, |display, context| {
        let sampler = SamplerId(5);
        let ints = |display: &mut Display, context: &mut Context, name| match context.answer(
            display,
            Question::Integers(Numbers::OfSampler { sampler, name }),
        ) {
            Ok(Answer::Integers(all)) => all.to_vec(),
            other => panic!("{other:?}"),
        };
        let nearest = gl::GL_NEAREST.cast_signed();
        let (filter, most) = (gl::GL_TEXTURE_MAG_FILTER, gl::GL_TEXTURE_MAX_LOD);
        let bind = |sampler| Command::BindSampler { unit: 1, sampler };
        let begin = [
            Command::CreateSampler { sampler },
            Command::SamplerParameteri {
                sampler,
                name: filter,
                value: nearest,
            },
            Command::SamplerParameterf {
                sampler,
                name: most,
                value: 1.5,
            },
            bind(Some(sampler)),
        ];
        run(display, context, &begin);
        assert_eq!(ints(display, context, filter), [nearest]);
        let floats = Question::Floats(Numbers::OfSampler {
            sampler,
            name: most,
        });
        match context.answer(display, floats) {
            Ok(Answer::Floats(all)) => assert_eq!(all[..], [1.5]),
            other => panic!("{other:?}"),
        }
        let bound = |display: &mut Display, context: &mut Context, unit| {
            let unit = Command::Plain(Plain::ActiveTexture {
                unit: gl::GL_TEXTURE0 + unit,
            });
            run(display, context, &[unit]);
            let name = gl::GL_SAMPLER_BINDING;
            super::drawing_buffer::tests::integers(display, context, name) != [0]
        };
        assert!(bound(display, context, 1) && !bound(display, context, 0));
        run(display, context, &[bind(None)]);
        assert!(!bound(display, context, 1));
        run(display, context, &[Command::DeleteSampler { sampler }]);
        assert_eq!(error(display, context), gl::GL_NO_ERROR);
        let mut batch = Vec::new();
        push(&mut batch, &bind(Some(sampler))).unwrap();
        let gone = context.run(display, &batch);
        assert!(matches!(gone, Err(Over::Lost(_))), "{gone:?}");
    });
}
