//! What a page's shaders keep of each pixel from one draw to the next
//! (`WEBGL_shader_pixel_local_storage`), which the canvas must not end.

use gfx::{Color, Size};
use gl_angle::{Display, gl};
use protocol::webgl::{
    Answer, ClearValues, Command, Data, DrawingBufferAttributes, Extension, FramebufferId, Numbers,
    Plain, ProgramId, Question, ShaderId, TextureId, WebGlVersion, push,
};

use super::context::{Context, Over};
use super::drawing_buffer::tests::{
    CLEAR, clear_color, color, error, integers, new, pixels, resize, run,
};
use super::framebuffers::canvas_pixel;
use super::pictures::tests::{SIZE, Viz};
use super::tests::with_angle;
use crate::wgpu_renderer::drawing_tests;

const BOTH: u32 = gl::GL_FRAMEBUFFER;
const READ: u32 = gl::GL_READ_FRAMEBUFFER;
const FIRST: u32 = gl::GL_COLOR_ATTACHMENT0;
/// The planes are of the textures, whose numbers ANGLE hasn't.
const PLANES: [TextureId; 2] = [TextureId(41), TextureId(42)];
const FRAMEBUFFER: FramebufferId = FramebufferId(1);
/// It reads the first plane's texture.
const READER: FramebufferId = FramebufferId(2);
const ZERO: u32 = gl::GL_LOAD_OP_ZERO_ANGLE;
const FILL: u32 = gl::GL_LOAD_OP_CLEAR_ANGLE;
const LOAD: u32 = gl::GL_LOAD_OP_LOAD_ANGLE;
const STORE: u32 = gl::GL_STORE_OP_STORE_ANGLE;
const TRIANGLE: Command<'_> = Command::DrawArrays {
    mode: gl::GL_TRIANGLES,
    first: 0,
    count: 3,
};
/// What each draw adds to the first plane, and takes from it to the second.
const ADDED: u8 = 51;

const fn bind(target: u32, framebuffer: Option<FramebufferId>) -> Command<'static> {
    Command::BindFramebuffer {
        target,
        framebuffer,
    }
}

fn begin(loads: &[u32]) -> Command<'_> {
    Command::BeginPixelLocalStorage {
        loads: Data(bytemuck::cast_slice(loads)),
    }
}

fn end(stores: &[u32]) -> Command<'_> {
    Command::EndPixelLocalStorage {
        stores: Data(bytemuck::cast_slice(stores)),
    }
}

/// A context that has the extension, a framebuffer bound with nothing but two planes, and a
/// program in use that adds to them.
fn with_planes(
    buffer: DrawingBufferAttributes,
    test: impl FnOnce(&mut Display, &mut Context, &mut Viz) + Send + 'static,
) {
    let _gpu = drawing_tests::gpu();
    with_angle(move |display| {
        let mut viz = Viz::new();
        let (mut context, created) = new(display, &viz.images, WebGlVersion::Two, SIZE, buffer);
        let its = Extension::WebglShaderPixelLocalStorage;
        assert!(created.extensions.has(its));
        let program = ProgramId(1);
        let mut commands = vec![
            Command::EnableExtension(its),
            Command::CreateProgram { program },
        ];
        let vertex = "#version 300 es
            void main() {
                gl_Position = vec4(gl_VertexID == 1 ? 3 : -1, gl_VertexID == 2 ? 3 : -1, 0, 1);
            }";
        let fragment = "#version 300 es
            #extension GL_ANGLE_shader_pixel_local_storage : require
            precision mediump float;
            layout(binding = 0, rgba8) uniform lowp pixelLocalANGLE sum;
            layout(binding = 1, rgba8) uniform lowp pixelLocalANGLE last;
            void main() {
                vec4 was = pixelLocalLoadANGLE(sum);
                pixelLocalStoreANGLE(last, was + pixelLocalLoadANGLE(last));
                pixelLocalStoreANGLE(sum, was + vec4(0.2, 0, 0, 0));
            }";
        for (shader, kind, source) in [
            (ShaderId(1), gl::GL_VERTEX_SHADER, vertex),
            (ShaderId(2), gl::GL_FRAGMENT_SHADER, fragment),
        ] {
            commands.extend([
                Command::CreateShader { shader, kind },
                Command::ShaderSource { shader, source },
                Command::CompileShader { shader },
                Command::AttachShader { program, shader },
            ]);
        }
        commands.extend([
            Command::LinkProgram { program },
            Command::UseProgram {
                program: Some(program),
            },
            Command::CreateFramebuffer {
                framebuffer: FRAMEBUFFER,
            },
            Command::CreateFramebuffer {
                framebuffer: READER,
            },
        ]);
        for texture in PLANES {
            commands.extend([
                Command::CreateTexture { texture },
                Command::BindTexture {
                    target: gl::GL_TEXTURE_2D,
                    texture: Some(texture),
                },
                Command::Plain(Plain::TexStorage2D {
                    target: gl::GL_TEXTURE_2D,
                    levels: 1,
                    internal_format: gl::GL_RGBA8,
                    width: 4,
                    height: 4,
                }),
            ]);
        }
        commands.extend([
            bind(READ, Some(READER)),
            Command::FramebufferTexture2D {
                target: READ,
                attachment: FIRST,
                texture_target: gl::GL_TEXTURE_2D,
                texture: Some(PLANES[0]),
                level: 0,
            },
            bind(BOTH, Some(FRAMEBUFFER)),
            Command::Plain(Plain::Disable {
                capability: gl::GL_DITHER,
            }),
        ]);
        commands.extend(
            (0..)
                .zip(PLANES)
                .map(|(plane, texture)| plane_of(plane, Some(texture))),
        );
        run(display, &mut context, &commands);
        assert_eq!(error(display, &mut context), gl::GL_NO_ERROR);
        test(display, &mut context, &mut viz);
    });
}

fn plane_of(plane: i32, texture: Option<TextureId>) -> Command<'static> {
    Command::PixelLocalTexture {
        plane,
        texture,
        level: 0,
        layer: 0,
        usage: 0,
    }
}

/// How many planes there are to be drawn to.
fn active(display: &mut Display, context: &mut Context) -> Vec<i32> {
    integers(
        display,
        context,
        gl::GL_PIXEL_LOCAL_STORAGE_ACTIVE_PLANES_ANGLE,
    )
}

/// The first pixel of the first plane's texture.
fn sum(display: &mut Display, context: &mut Context) -> [u8; 4] {
    run(display, context, &[bind(READ, Some(READER))]);
    pixels(display, context)
}

/// What a page draws goes on, whatever is done to its canvas, which begins anew all the same.
#[test]
fn the_canvas_leaves_it_on() {
    let background = Color::rgb(0, 0, 200);
    let red = [255, 0, 0, 255];
    for bits in 0..4 {
        let buffer = DrawingBufferAttributes {
            alpha: true,
            antialias: bits & 1 != 0,
            is_preserved: bits & 2 != 0,
            ..Default::default()
        };
        with_planes(buffer, move |display, context, viz| {
            let commands = [
                bind(BOTH, None),
                clear_color([1.0, 0.0, 0.0, 1.0]),
                CLEAR,
                bind(BOTH, Some(FRAMEBUFFER)),
                begin(&[ZERO, ZERO]),
                TRIANGLE,
                Command::PixelLocalStorageBarrier,
            ];
            run(display, context, &commands);
            assert_eq!(active(display, context), [2]);

            let shown = context.show(display).unwrap().unwrap();
            assert_eq!(color(viz, &shown, background), red);
            assert_eq!(active(display, context), [2], "shown");
            let left = if buffer.is_preserved { red } else { [0; 4] };
            assert_eq!(canvas_pixel(display, context), left);
            assert_eq!(active(display, context), [2], "read");
            let small = Size::new(20, 10);
            run(display, context, &[TRIANGLE, resize(small)]);
            assert_eq!(active(display, context), [2], "resized");
            assert_eq!(canvas_pixel(display, context), [0; 4]);
            let commands = [
                Command::PixelLocalStorageBarrier,
                // One that isn't bound.
                Command::DeleteFramebuffer {
                    framebuffer: READER,
                },
            ];
            run(display, context, &commands);
            assert_eq!(active(display, context), [2], "another is deleted");
            run(display, context, &[TRIANGLE, end(&[STORE, STORE])]);
            assert_eq!(active(display, context), [0]);
            let again = [
                Command::CreateFramebuffer {
                    framebuffer: READER,
                },
                bind(READ, Some(READER)),
                Command::FramebufferTexture2D {
                    target: READ,
                    attachment: FIRST,
                    texture_target: gl::GL_TEXTURE_2D,
                    texture: Some(PLANES[0]),
                    level: 0,
                },
            ];
            run(display, context, &again);
            assert_eq!(pixels(display, context), [3 * ADDED, 0, 0, 0]);
            assert_eq!(error(display, context), gl::GL_NO_ERROR);

            // It is over for good.
            run(display, context, &[bind(BOTH, Some(FRAMEBUFFER))]);
            context.show(display).unwrap().unwrap();
            assert_eq!(active(display, context), [0]);
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
        });
    }
}

/// How each plane begins and what is kept of it is said in its place.
#[test]
fn planes_begin_and_end_as_a_page_says() {
    with_planes(DrawingBufferAttributes::default(), |display, context, _| {
        let filled = Command::PixelLocalClearValue {
            plane: 0,
            values: ClearValues::Floats([0.0, 0.0, 0.0, 1.0]),
        };
        let commands = [
            filled,
            begin(&[FILL, ZERO]),
            TRIANGLE,
            Command::PixelLocalStorageBarrier,
            TRIANGLE,
            end(&[STORE, STORE]),
        ];
        run(display, context, &commands);
        assert_eq!(sum(display, context), [2 * ADDED, 0, 0, 255]);
        // What there is, and what the page calls ends it without a word of how.
        let commands = [
            bind(BOTH, Some(FRAMEBUFFER)),
            begin(&[LOAD, ZERO]),
            TRIANGLE,
        ];
        run(display, context, &commands);
        assert_eq!(active(display, context), [2]);
        run(display, context, &[Command::EndPixelLocalStorageImplicit]);
        assert_eq!(active(display, context), [0]);
        assert_eq!(sum(display, context), [3 * ADDED, 0, 0, 255]);
        assert_eq!(error(display, context), gl::GL_NO_ERROR);
        // One plane alone is one.
        let commands = [bind(BOTH, Some(FRAMEBUFFER)), begin(&[LOAD])];
        run(display, context, &commands);
        assert_eq!(active(display, context), [1]);
        run(display, context, &[end(&[STORE, STORE])]);
        assert_eq!(error(display, context), gl::GL_INVALID_VALUE);
    });
}

#[test]
fn a_plane_is_told_as_it_was_set() {
    with_planes(DrawingBufferAttributes::default(), |display, context, _| {
        let integers = |display: &mut Display, context: &mut Context, plane, name| {
            let which = Numbers::OfPlane { plane, name };
            match context.answer(display, Question::Integers(which)) {
                Ok(Answer::Integers(numbers)) => numbers.to_vec(),
                other => panic!("{other:?}"),
            }
        };
        let name = gl::GL_PIXEL_LOCAL_TEXTURE_NAME_ANGLE;
        for (plane, TextureId(id)) in (0..).zip(PLANES) {
            let its = integers(display, context, plane, name);
            assert_eq!(its, [id.cast_signed()]);
        }
        let format = gl::GL_PIXEL_LOCAL_INTERNAL_FORMAT_ANGLE;
        let wanted = [gl::GL_RGBA8.cast_signed()];
        assert_eq!(integers(display, context, 1, format), wanted);

        let set = |values| Command::PixelLocalClearValue { plane: 1, values };
        let commands = [
            set(ClearValues::Floats([0.5, -2.0, 0.0, 1.0])),
            set(ClearValues::Integers([-5, 6, i32::MIN, 8])),
            set(ClearValues::Unsigned([5, u32::MAX, 7, 1 << 31])),
        ];
        run(display, context, &commands);
        let signed = gl::GL_PIXEL_LOCAL_CLEAR_VALUE_INT_ANGLE;
        let its = integers(display, context, 1, signed);
        assert_eq!(its, [-5, 6, i32::MIN, 8]);
        let unsigned = gl::GL_PIXEL_LOCAL_CLEAR_VALUE_UNSIGNED_INT_ANGLE;
        let its = integers(display, context, 1, unsigned);
        assert_eq!(its, [5, -1, 7, i32::MIN]);
        let name_of_floats = gl::GL_PIXEL_LOCAL_CLEAR_VALUE_FLOAT_ANGLE;
        let which = Numbers::OfPlane {
            plane: 1,
            name: name_of_floats,
        };
        let floats = match context.answer(display, Question::Floats(which)) {
            Ok(Answer::Floats(floats)) => floats.to_vec(),
            other => panic!("{other:?}"),
        };
        assert_eq!(floats, [0.5, -2.0, 0.0, 1.0]);

        // None, and one that isn't there any more.
        let [_, texture] = PLANES;
        let commands = [plane_of(0, None), Command::DeleteTexture { texture }];
        run(display, context, &commands);
        for plane in 0..2 {
            assert_eq!(integers(display, context, plane, name), [0; 0], "{plane}");
        }
        assert_eq!(error(display, context), gl::GL_NO_ERROR);
    });
}

/// The renderer lets no page have planes of the canvas.
#[test]
fn a_canvas_has_no_planes() {
    let filled = Command::PixelLocalClearValue {
        plane: 0,
        values: ClearValues::Floats([0.0; 4]),
    };
    for command in [
        begin(&[ZERO]),
        end(&[STORE]),
        filled,
        Command::PixelLocalStorageBarrier,
        plane_of(0, None),
    ] {
        let mut batch = Vec::new();
        push(&mut batch, &command).unwrap();
        let name = format!("{command:?}");
        with_planes(
            DrawingBufferAttributes::default(),
            move |display, context, _| {
                // That of what is read is one of the page's, which is no help.
                let commands = [
                    Command::EndPixelLocalStorageImplicit,
                    bind(gl::GL_DRAW_FRAMEBUFFER, None),
                    Command::EndPixelLocalStorageImplicit,
                ];
                run(display, context, &commands);
                let ran = context.run(display, &batch);
                assert!(matches!(ran, Err(Over::Lost(_))), "{name}: {ran:?}");
            },
        );
    }
}
