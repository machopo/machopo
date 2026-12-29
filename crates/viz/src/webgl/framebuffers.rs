//! What only WebGL 2 has of framebuffers: one that is drawn to and another that is read, either
//! of which may be the canvas, pixels that go from one to the other or to a buffer, and those
//! that one is filled with without drawing.

use gfx::Color;
use gl_angle::{Display, gl};
use protocol::webgl::{
    Answer, BufferId, BytesOf, ClearValues, Command, Data, DrawingBufferAttributes, FramebufferId,
    Numbers, PixelStoreParams, PixelsOf, Plain, Question, RenderbufferId, TextureId, WebGlVersion,
    push,
};

use super::context::{Context, Over};
use super::drawing_buffer::tests::{color, error, new, run};
use super::pictures::tests::{SIZE, Viz};
use super::tests::with_angle;
use super::textures::{FRAMEBUFFER, TEXTURE, fill, own, read_all, read_one, runs};
use crate::wgpu_renderer::drawing_tests;

const DRAW: u32 = gl::GL_DRAW_FRAMEBUFFER;
const READ: u32 = gl::GL_READ_FRAMEBUFFER;
const BOTH: u32 = gl::GL_FRAMEBUFFER;
const FIRST: u32 = gl::GL_COLOR_ATTACHMENT0;
const PACK: u32 = gl::GL_PIXEL_PACK_BUFFER;

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const NONE: [u8; 4] = [0; 4];

/// All of the canvas, and of what [`own`] makes.
const CANVAS: [i32; 2] = [SIZE.width.cast_signed(), SIZE.height.cast_signed()];
const OWN: [i32; 2] = [4, 3];

const PLAIN: DrawingBufferAttributes = DrawingBufferAttributes {
    alpha: true,
    depth: false,
    stencil: false,
    antialias: false,
    premultiplied_alpha: true,
    is_preserved: false,
};

/// A context of WebGL 2's with what `own` makes, bound.
fn with_own(
    buffer: DrawingBufferAttributes,
    test: impl FnOnce(&mut Display, &mut Context, &mut Viz) + Send + 'static,
) {
    let _gpu = drawing_tests::gpu();
    with_angle(move |display| {
        let mut viz = Viz::new();
        let (mut context, _) = new(display, &viz.images, WebGlVersion::Two, SIZE, buffer);
        run(display, &mut context, &own(gl::GL_RGBA));
        test(display, &mut context, &mut viz);
    });
}

fn bind(target: u32, framebuffer: Option<FramebufferId>) -> Command<'static> {
    Command::BindFramebuffer {
        target,
        framebuffer,
    }
}

fn clear(color: [u8; 4]) -> Command<'static> {
    Command::ClearBuffer {
        buffer: gl::GL_COLOR,
        index: 0,
        values: ClearValues::Floats(color.map(|byte| f32::from(byte) / 255.0)),
    }
}

/// Of the lower left corner of both, that large.
fn blit([width, height]: [i32; 2], mask: u32) -> Command<'static> {
    let area = [0, 0, width, height];
    Command::BlitFramebuffer {
        from: area,
        to: area,
        mask,
        filter: gl::GL_NEAREST,
    }
}

/// Has a renderbuffer of its number at `attachment` of what is drawn to, that large.
fn stored(number: u32, attachment: u32, format: u32, size: [i32; 2]) -> [Command<'static>; 4] {
    sampled(number, attachment, format, size, 0)
}

/// The same with that many samples a pixel.
fn sampled(
    number: u32,
    attachment: u32,
    format: u32,
    size: [i32; 2],
    samples: i32,
) -> [Command<'static>; 4] {
    let renderbuffer = RenderbufferId(number);
    let [width, height] = size;
    [
        Command::CreateRenderbuffer { renderbuffer },
        Command::BindRenderbuffer {
            renderbuffer: Some(renderbuffer),
        },
        Command::Plain(Plain::RenderbufferStorageMultisample {
            target: gl::GL_RENDERBUFFER,
            samples,
            internal_format: format,
            width,
            height,
        }),
        Command::FramebufferRenderbuffer {
            target: DRAW,
            attachment,
            renderbuffer: Some(renderbuffer),
        },
    ]
}

fn integers(display: &mut Display, context: &mut Context, which: Numbers) -> Vec<i32> {
    match context.answer(display, Question::Integers(which)) {
        Ok(Answer::Integers(integers)) => integers.to_vec(),
        other => panic!("{other:?}"),
    }
}

fn of_context(display: &mut Display, context: &mut Context, name: u32) -> Vec<u32> {
    let integers = integers(display, context, Numbers::OfContext { name });
    integers.into_iter().map(i32::cast_unsigned).collect()
}

/// Which error it is, of nothing before.
fn fails(display: &mut Display, context: &mut Context, command: Command<'_>) -> u32 {
    assert_eq!(error(display, context), gl::GL_NO_ERROR);
    assert_eq!(runs(display, context, command), Ok(()));
    error(display, context)
}

fn buffers() -> impl Iterator<Item = DrawingBufferAttributes> {
    [false, true].into_iter().flat_map(|alpha| {
        [false, true].map(|antialias| DrawingBufferAttributes {
            alpha,
            antialias,
            ..PLAIN
        })
    })
}

/// Either may be the canvas, and what is done to one is not to the other.
#[test]
fn one_is_drawn_to_and_another_is_read() {
    for buffer in buffers() {
        with_own(buffer, move |display, context, _| {
            let texture = TextureId(90);
            run(display, context, &[Command::CreateTexture { texture }]);
            // Which error it is to have a texture with an alpha of what is read, and which
            // colors are drawn to and read.
            let told = |display: &mut Display, context: &mut Context| {
                let bind = |texture| Command::BindTexture {
                    target: gl::GL_TEXTURE_2D,
                    texture: Some(texture),
                };
                let copy = Command::CopyTexImage2D {
                    target: gl::GL_TEXTURE_2D,
                    level: 0,
                    internal_format: gl::GL_RGBA,
                    x: 0,
                    y: 0,
                    width: 2,
                    height: 2,
                    border: 0,
                };
                run(display, context, &[bind(texture)]);
                let copied = fails(display, context, copy);
                run(display, context, &[bind(TEXTURE)]);
                [
                    copied,
                    of_context(display, context, gl::GL_DRAW_BUFFER0)[0],
                    of_context(display, context, gl::GL_READ_BUFFER)[0],
                ]
            };
            // The canvas is drawn to, and the page's is read; then the other way round.
            run(display, context, &[clear(BLUE), bind(DRAW, None)]);
            let wanted = [gl::GL_NO_ERROR, gl::GL_BACK, FIRST];
            assert_eq!(told(display, context), wanted, "{buffer:?}");
            run(display, context, &fill(RED));
            assert_eq!(read_one(display, context, OWN), BLUE, "{buffer:?}");
            let alpha = if buffer.alpha { 8 } else { 0 };
            assert_eq!(of_context(display, context, gl::GL_ALPHA_BITS), [alpha]);
            run(
                display,
                context,
                &[bind(READ, None), bind(DRAW, Some(FRAMEBUFFER))],
            );
            let copied = if buffer.alpha {
                gl::GL_NO_ERROR
            } else {
                gl::GL_INVALID_OPERATION
            };
            let wanted = [copied, FIRST, gl::GL_BACK];
            assert_eq!(told(display, context), wanted, "{buffer:?}");
            run(display, context, &[clear(GREEN)]);
            assert_eq!(read_one(display, context, CANVAS), RED);
            // What is drawn to has an alpha, whether or not what is read has.
            assert_eq!(of_context(display, context, gl::GL_ALPHA_BITS), [8]);
            run(display, context, &[clear(NONE)]);
            run(display, context, &[bind(READ, Some(FRAMEBUFFER))]);
            assert_eq!(read_one(display, context, OWN), NONE);

            // Neither is changed by a name of nothing.
            let framebuffer = None;
            let wrong = Command::BindFramebuffer {
                target: gl::GL_RENDERBUFFER,
                framebuffer,
            };
            assert_eq!(fails(display, context, wrong), gl::GL_INVALID_ENUM);
            assert_eq!(read_one(display, context, OWN), NONE);
            // One that is deleted was bound for one, for the other, or for both.
            for (number, targets) in (50..).zip([[READ].as_slice(), &[DRAW], &[READ, DRAW]]) {
                let framebuffer = FramebufferId(number);
                run(display, context, &[bind(BOTH, Some(FRAMEBUFFER))]);
                run(
                    display,
                    context,
                    &[Command::CreateFramebuffer { framebuffer }],
                );
                for target in targets {
                    run(display, context, &[bind(*target, Some(framebuffer))]);
                }
                for target in [READ, DRAW] {
                    // The new one has nothing there.
                    let kind = if targets.contains(&target) {
                        gl::GL_NONE
                    } else {
                        gl::GL_TEXTURE
                    };
                    let of_first = Numbers::OfAttachment {
                        target,
                        attachment: FIRST,
                        name: gl::GL_FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE,
                    };
                    let told = integers(display, context, of_first);
                    assert_eq!(told, [kind.cast_signed()], "{targets:?}");
                }
                let delete = Command::DeleteFramebuffer { framebuffer };
                run(display, context, &[delete, clear(BLUE)]);
                let seen = if targets.contains(&READ) { CANVAS } else { OWN };
                let is_drawn = targets.len() != 1;
                let wanted = if is_drawn { BLUE } else { NONE };
                let wanted = if number == 50 { RED } else { wanted };
                assert_eq!(read_one(display, context, seen), wanted, "{targets:?}");
                run(
                    display,
                    context,
                    &[bind(DRAW, Some(FRAMEBUFFER)), clear(NONE)],
                );
                run(display, context, &[bind(DRAW, None), clear(RED)]);
            }
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
        });
    }
}

/// None of the canvas is changed, whichever it is bound for.
#[test]
fn a_canvas_is_no_framebuffer_to_change() {
    with_own(PLAIN, |display, context, _| {
        run(display, context, &[bind(READ, None)]);
        let (attachment, texture) = (FIRST, TEXTURE);
        let layer = |target| Command::FramebufferTextureLayer {
            target,
            attachment,
            texture,
            level: 0,
            layer: 0,
        };
        // What the page has is flat.
        assert_eq!(
            fails(display, context, layer(DRAW)),
            gl::GL_INVALID_OPERATION
        );
        let lost = |ran| matches!(ran, Err(Over::Lost(_)));
        assert!(lost(runs(display, context, layer(READ))));
        let none = Command::FramebufferRenderbuffer {
            target: READ,
            attachment,
            renderbuffer: None,
        };
        assert!(lost(runs(display, context, none)));
        run(
            display,
            context,
            &[bind(BOTH, None), bind(READ, Some(FRAMEBUFFER))],
        );
        assert!(lost(runs(display, context, layer(DRAW))));
        assert!(lost(runs(display, context, layer(BOTH))));
        let ran = runs(display, context, layer(READ));
        assert_eq!(ran, Ok(()));
    });
}

#[test]
fn a_layer_of_a_texture_is_drawn_to() {
    with_own(PLAIN, |display, context, _| {
        let (target, texture) = (gl::GL_TEXTURE_2D_ARRAY, TextureId(70));
        run(
            display,
            context,
            &[
                Command::CreateTexture { texture },
                Command::BindTexture {
                    target,
                    texture: Some(texture),
                },
                Command::Plain(Plain::TexStorage3D {
                    target,
                    levels: 2,
                    internal_format: gl::GL_RGBA8,
                    width: 8,
                    height: 6,
                    depth: 3,
                }),
            ],
        );
        let layer = |target, layer| Command::FramebufferTextureLayer {
            target,
            attachment: FIRST,
            texture,
            level: 1,
            layer,
        };
        run(display, context, &[layer(BOTH, 0), clear(RED)]);
        run(display, context, &[layer(BOTH, 2), clear(GREEN)]);
        for (index, color) in [(0, RED), (1, NONE), (2, GREEN)] {
            run(display, context, &[layer(READ, index)]);
            assert_eq!(read_one(display, context, OWN), color, "{index}");
        }
        // `FRAMEBUFFER_ATTACHMENT_TEXTURE_LAYER` and `_LEVEL`.
        for (name, wanted) in [(0x8CD4, 2), (0x8CD2, 1)] {
            let which = Numbers::OfAttachment {
                target: DRAW,
                attachment: FIRST,
                name,
            };
            assert_eq!(integers(display, context, which), [wanted]);
        }
        assert_eq!(error(display, context), gl::GL_NO_ERROR);
    });
}

/// Colors go from one to the other, and leave the alpha of a canvas that has none. One with
/// several samples a pixel takes none.
#[test]
fn pixels_are_copied_to_the_canvas() {
    for buffer in buffers() {
        with_own(buffer, move |display, context, viz| {
            run(display, context, &[clear([255, 0, 0, 0]), bind(DRAW, None)]);
            run(display, context, &[clear(BLUE)]);
            // How the page writes and fills has no part in it.
            let mask = [true, false, false, true];
            let how = [
                Command::ColorMask(mask),
                Command::Plain(Plain::Enable {
                    capability: gl::GL_RASTERIZER_DISCARD,
                }),
            ];
            run(display, context, &how);
            let copied = fails(display, context, blit(OWN, gl::GL_COLOR_BUFFER_BIT));
            let how = [
                Command::ColorMask([true; 4]),
                Command::Plain(Plain::Disable {
                    capability: gl::GL_RASTERIZER_DISCARD,
                }),
                bind(READ, None),
            ];
            let written = of_context(display, context, gl::GL_COLOR_WRITEMASK);
            assert_eq!(written, mask.map(u32::from));
            let is_on = Question::IsEnabled(gl::GL_RASTERIZER_DISCARD);
            assert_eq!(context.answer(display, is_on), Ok(Answer::IsEnabled(true)));
            run(display, context, &how);
            let pixels = read_all(display, context, CANVAS);
            let corner = if buffer.antialias {
                assert_eq!(copied, gl::GL_INVALID_OPERATION);
                BLUE
            } else {
                assert_eq!(copied, gl::GL_NO_ERROR);
                [255, 0, 0, if buffer.alpha { 0 } else { 255 }]
            };
            assert_eq!(pixels[0], corner, "{buffer:?}");
            assert_eq!(pixels[4], BLUE);
            assert_eq!(*pixels.last().unwrap(), BLUE);
            // Nor is any of it written afterwards, and the colors are again.
            run(display, context, &[bind(READ, Some(FRAMEBUFFER))]);
            assert_eq!(
                fails(display, context, blit(OWN, gl::GL_COLOR_BUFFER_BIT)),
                copied
            );
            run(display, context, &[clear(NONE)]);
            let image = context.show(display).unwrap().unwrap();
            let shown = color(viz, &image, Color::WHITE);
            let wanted = if buffer.alpha {
                [255; 4]
            } else {
                [0, 0, 0, 255]
            };
            assert_eq!(shown, wanted);
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
        });
    }
}

/// Several samples a pixel are only copied to what is of their format, and a canvas without
/// alpha is then of one without, whatever its picture is.
#[test]
fn several_samples_are_copied_to_the_canvas() {
    for bits in 0..8 {
        let buffer = DrawingBufferAttributes {
            alpha: bits & 1 != 0,
            depth: bits & 2 != 0,
            ..PLAIN
        };
        let has_alpha = bits & 4 != 0;
        with_own(buffer, move |display, context, _| {
            let [own, other] = [60, 70].map(|number| Some(FramebufferId(number)));
            for framebuffer in [own, other].into_iter().flatten() {
                run(
                    display,
                    context,
                    &[Command::CreateFramebuffer { framebuffer }],
                );
            }
            let (both, format) = (gl::GL_DEPTH_STENCIL_ATTACHMENT, gl::GL_DEPTH24_STENCIL8);
            run(display, context, &[bind(DRAW, other)]);
            run(display, context, &stored(71, FIRST, gl::GL_RGBA8, CANVAS));
            run(display, context, &stored(72, both, format, CANVAS));
            run(display, context, &[bind(BOTH, own)]);
            let colors = if has_alpha { gl::GL_RGBA8 } else { gl::GL_RGB8 };
            run(display, context, &sampled(61, FIRST, colors, OWN, 4));
            let behind = |depth| {
                Command::Plain(Plain::ClearBufferfi {
                    buffer: gl::GL_DEPTH_STENCIL,
                    index: 0,
                    depth,
                    stencil: 0,
                })
            };
            let red = [255, 0, 0, 0];
            run(display, context, &[clear(red), bind(DRAW, None)]);
            run(display, context, &[clear(BLUE), behind(0.25)]);
            let bound = of_context(display, context, gl::GL_RENDERBUFFER_BINDING);
            // Whether the page could read the canvas has no part in it.
            let read = |buffer| Command::ReadBuffer { buffer };
            let unread = [bind(READ, None), read(gl::GL_NONE), bind(READ, own)];
            run(display, context, &unread);

            // Of its lowest row all but the first pixel, and nothing where there is none.
            let scissors = [
                Command::Plain(Plain::Scissor {
                    x: 1,
                    y: 0,
                    width: CANVAS[0],
                    height: 1,
                }),
                Command::Plain(Plain::Enable {
                    capability: gl::GL_SCISSOR_TEST,
                }),
            ];
            run(display, context, &scissors);
            let color = gl::GL_COLOR_BUFFER_BIT;
            let all = color | gl::GL_DEPTH_BUFFER_BIT;
            if buffer.depth {
                // There is no depth to copy, and so nothing is.
                let copied = fails(display, context, blit(CANVAS, all));
                assert_eq!(copied, gl::GL_INVALID_OPERATION, "{buffer:?}");
            }
            let copied = fails(display, context, blit(CANVAS, color));
            let is_copied = has_alpha == buffer.alpha;
            let wanted = if is_copied {
                gl::GL_NO_ERROR
            } else {
                gl::GL_INVALID_OPERATION
            };
            assert_eq!(copied, wanted, "{buffer:?}, {has_alpha}");
            assert_eq!(
                of_context(display, context, gl::GL_RENDERBUFFER_BINDING),
                bound
            );
            // The page has the same bound yet: the canvas to draw to, and its own to read.
            let status = Numbers::StatusOfFramebuffer { target: READ };
            let complete = [gl::GL_FRAMEBUFFER_COMPLETE.cast_signed()];
            assert_eq!(integers(display, context, status), complete);
            let copied = fails(display, context, blit(CANVAS, color));
            assert_eq!(copied, wanted, "{buffer:?}, {has_alpha}");
            // What goes nowhere may be of any format.
            for (buffer, wanted) in [(gl::GL_NONE, gl::GL_NO_ERROR), (gl::GL_BACK, wanted)] {
                let buffer = [buffer];
                let buffers = Data(bytemuck::cast_slice(&buffer));
                run(display, context, &[Command::DrawBuffers { buffers }]);
                let copied = fails(display, context, blit(CANVAS, color));
                assert_eq!(copied, wanted, "{buffer:?}, {has_alpha}");
            }
            run(display, context, &[bind(READ, None), read(gl::GL_BACK)]);
            let off = Command::Plain(Plain::Disable {
                capability: gl::GL_SCISSOR_TEST,
            });
            run(display, context, &[off]);
            let pixels = read_all(display, context, CANVAS);
            let others = match (is_copied, has_alpha) {
                (false, _) => BLUE,
                (true, true) => red,
                (true, false) => RED,
            };
            let lowest = [BLUE, others, others, others];
            assert_eq!(pixels[..4], lowest, "{buffer:?}");
            assert!(pixels[4..].iter().all(|pixel| *pixel == BLUE), "{buffer:?}");

            if is_copied && buffer.depth {
                run(display, context, &[bind(BOTH, own)]);
                run(display, context, &sampled(62, FIRST, colors, CANVAS, 4));
                run(display, context, &sampled(63, both, format, CANVAS, 4));
                run(display, context, &[behind(0.5), bind(DRAW, None)]);
                let copied = fails(display, context, blit(CANVAS, all));
                assert_eq!(copied, gl::GL_NO_ERROR, "{buffer:?}");
                run(display, context, &[bind(READ, None), bind(DRAW, other)]);
                let depth = gl::GL_DEPTH_BUFFER_BIT;
                let copied = fails(display, context, blit(CANVAS, depth));
                assert_eq!(copied, gl::GL_NO_ERROR, "{buffer:?}");
                run(display, context, &[bind(READ, other)]);
                let (depths, _) = behind_of(display, context, buffer);
                assert_eq!(depths, [0.5], "{buffer:?}");
            }
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
        });
    }
}

/// What a page has of its own may have an alpha, whatever its canvas has.
#[test]
fn pixels_are_copied_to_a_pages_own() {
    for buffer in buffers() {
        with_own(buffer, move |display, context, _| {
            let framebuffer = FramebufferId(60);
            run(display, context, &[clear(NONE)]);
            run(
                display,
                context,
                &[
                    Command::CreateFramebuffer { framebuffer },
                    bind(DRAW, Some(framebuffer)),
                ],
            );
            run(display, context, &stored(61, FIRST, gl::GL_RGBA8, OWN));
            run(display, context, &[clear(BLUE)]);
            let copied = fails(display, context, blit(OWN, gl::GL_COLOR_BUFFER_BIT));
            assert_eq!(copied, gl::GL_NO_ERROR);
            run(display, context, &[bind(READ, Some(framebuffer))]);
            assert_eq!(read_one(display, context, OWN), NONE, "{buffer:?}");
        });
    }
}

/// And from the canvas, also what is behind the colors: that is of one format, whichever the
/// page wants of them, and whether or not it has several samples.
#[test]
fn pixels_are_copied_from_the_canvas() {
    for bits in 0..8 {
        let buffer = DrawingBufferAttributes {
            depth: bits & 1 != 0,
            stencil: bits & 2 != 0,
            antialias: bits & 4 != 0,
            ..PLAIN
        };
        with_own(buffer, move |display, context, _| {
            let both = gl::GL_DEPTH_STENCIL_ATTACHMENT;
            let framebuffer = Some(FramebufferId(60));
            run(
                display,
                context,
                &[Command::CreateFramebuffer {
                    framebuffer: FramebufferId(60),
                }],
            );
            run(display, context, &[bind(DRAW, framebuffer)]);
            run(display, context, &stored(61, FIRST, gl::GL_RGBA8, CANVAS));
            let format = gl::GL_DEPTH24_STENCIL8;
            run(display, context, &stored(62, both, format, CANVAS));
            let behind = |depth, stencil| {
                Command::Plain(Plain::ClearBufferfi {
                    buffer: gl::GL_DEPTH_STENCIL,
                    index: 0,
                    depth,
                    stencil,
                })
            };
            run(display, context, &[clear(RED), behind(0.5, 3)]);
            run(display, context, &[bind(BOTH, None)]);
            run(display, context, &[clear(GREEN), behind(0.25, 7)]);
            run(display, context, &[bind(DRAW, framebuffer)]);
            let mut all = gl::GL_COLOR_BUFFER_BIT;
            for (is_there, bit) in [
                (buffer.depth, gl::GL_DEPTH_BUFFER_BIT),
                (buffer.stencil, gl::GL_STENCIL_BUFFER_BIT),
            ] {
                if is_there {
                    all |= bit;
                } else {
                    // What it hasn't goes nowhere.
                    let copied = fails(display, context, blit(CANVAS, bit));
                    assert_eq!(copied, gl::GL_INVALID_OPERATION, "{buffer:?}");
                }
            }
            let copied = fails(display, context, blit(CANVAS, all));
            assert_eq!(copied, gl::GL_NO_ERROR, "{buffer:?}");
            run(display, context, &[bind(READ, framebuffer)]);
            assert_eq!(read_one(display, context, CANVAS), GREEN);
            // Of what wasn't to be copied, Mesa's lavapipe has both all the same.
            let (depth, stencil) = behind_of(display, context, buffer);
            assert!(!buffer.depth || depth == [0.25], "{buffer:?}: {depth:?}");
            assert!(!buffer.stencil || stencil == [7], "{buffer:?}: {stencil:?}");
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
        });
    }
}

/// Which depths and stencils what is drawn to has of a few, where there are to be some: only
/// where they are those does a triangle leave a mark.
fn behind_of(
    display: &mut Display,
    context: &mut Context,
    has: DrawingBufferAttributes,
) -> (Vec<f32>, Vec<i32>) {
    let corners = |z: f32| [[-1., -1., z, 1.], [3., -1., z, 1.], [-1., 3., z, 1.]];
    // A half is in the middle, and a quarter halfway to it.
    let all = [corners(0.0), corners(-0.5)].concat();
    run(
        display,
        context,
        &super::drawing_buffer::tests::triangles(&all),
    );
    let on = |capability| Command::Plain(Plain::Enable { capability });
    let equal = gl::GL_EQUAL;
    if has.depth {
        run(display, context, &[on(gl::GL_DEPTH_TEST)]);
    }
    if has.stencil {
        run(display, context, &[on(gl::GL_STENCIL_TEST)]);
    }
    let sets = [
        Command::Plain(Plain::DepthFunc { function: equal }),
        Command::Plain(Plain::DepthMask { is_written: false }),
        Command::Plain(Plain::Viewport {
            x: 0,
            y: 0,
            width: CANVAS[0],
            height: CANVAS[1],
        }),
    ];
    run(display, context, &sets);
    let mut found = Vec::new();
    for (number, depth) in (0..).zip([0.5, 0.25]) {
        for stencil in [3, 7] {
            let draw = [
                Command::Plain(Plain::StencilFunc {
                    function: equal,
                    reference: stencil,
                    mask: u32::MAX,
                }),
                clear(NONE),
                super::drawing_buffer::tests::triangle(number),
            ];
            run(display, context, &draw);
            if read_one(display, context, CANVAS) != NONE {
                found.push((depth, stencil));
            }
        }
    }
    let (mut depths, mut stencils): (Vec<_>, Vec<_>) = found.into_iter().unzip();
    depths.dedup();
    stencils.dedup();
    (depths, stencils)
}

/// A canvas may be read or not, which is none of its picture's business.
#[test]
fn which_colors_are_read() {
    for antialias in [false, true] {
        for is_preserved in [false, true] {
            let buffer = DrawingBufferAttributes {
                antialias,
                is_preserved,
                ..PLAIN
            };
            with_own(buffer, move |display, context, viz| {
                let read_buffer = |buffer| Command::ReadBuffer { buffer };
                let told = |display: &mut Display, context: &mut Context| {
                    of_context(display, context, gl::GL_READ_BUFFER)
                };
                assert_eq!(told(display, context), [FIRST]);
                run(display, context, &[bind(BOTH, None), clear(GREEN)]);
                assert_eq!(told(display, context), [gl::GL_BACK]);
                run(display, context, &[read_buffer(gl::GL_NONE)]);
                assert_eq!(told(display, context), [gl::GL_NONE]);
                for (wrong, error) in [
                    (FIRST, gl::GL_INVALID_OPERATION),
                    (gl::GL_COLOR_ATTACHMENT31, gl::GL_INVALID_OPERATION),
                    (gl::GL_COLOR_ATTACHMENT31 + 1, gl::GL_INVALID_ENUM),
                    (gl::GL_FRONT, gl::GL_INVALID_ENUM),
                ] {
                    assert_eq!(fails(display, context, read_buffer(wrong)), error);
                }
                assert_eq!(told(display, context), [gl::GL_NONE]);
                let one = PixelsOf {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                    format: gl::GL_RGBA,
                    kind: gl::GL_UNSIGNED_BYTE,
                    bytes: 4,
                };
                let not_read = |display: &mut Display, context: &mut Context| {
                    let answer = context.answer(display, Question::Pixels(one));
                    let Ok(Answer::Pixels(pixels)) = answer else {
                        panic!("{answer:?}")
                    };
                    assert_eq!(pixels.columns, 0);
                    assert_eq!(error(display, context), gl::GL_INVALID_OPERATION);
                };
                not_read(display, context);
                // The page's canvas is read all the same, where it asks for a picture of it.
                assert_eq!(canvas_pixel(display, context), GREEN);
                not_read(display, context);
                for frame in 0..2 {
                    let image = context.show(display).unwrap().unwrap();
                    let shown = color(viz, &image, Color::WHITE);
                    let is_there = frame == 0 || is_preserved;
                    let wanted = if is_there { GREEN } else { [255; 4] };
                    assert_eq!(shown, wanted, "{buffer:?} {frame}");
                }
                assert_eq!(told(display, context), [gl::GL_NONE]);
                run(display, context, &[read_buffer(gl::GL_BACK)]);
                let wanted = if is_preserved { GREEN } else { NONE };
                assert_eq!(read_one(display, context, CANVAS), wanted);
                // Each has its own.
                run(display, context, &[bind(READ, Some(FRAMEBUFFER))]);
                run(display, context, &[read_buffer(gl::GL_NONE)]);
                assert_eq!(told(display, context), [gl::GL_NONE]);
                let back = fails(display, context, read_buffer(gl::GL_BACK));
                assert_eq!(back, gl::GL_INVALID_OPERATION);
                run(display, context, &[bind(READ, None)]);
                assert_eq!(told(display, context), [gl::GL_BACK]);
            });
        }
    }
}

/// The lower left pixel of the canvas, as a picture of it has that.
pub(super) fn canvas_pixel(display: &mut Display, context: &mut Context) -> [u8; 4] {
    let which = PixelsOf {
        x: 0,
        y: 0,
        width: 1,
        height: 1,
        format: gl::GL_RGBA,
        kind: gl::GL_UNSIGNED_BYTE,
        bytes: 4,
    };
    match context.answer(display, Question::CanvasPixels(which)) {
        Ok(Answer::Pixels(pixels)) => pixels.bytes.as_chunks().0[0],
        other => panic!("{other:?}"),
    }
}

/// A picture of the canvas is had whatever is bound, which stays so.
#[test]
fn a_canvas_is_read_whatever_is_bound() {
    for buffer in buffers() {
        with_own(buffer, move |display, context, _| {
            let to = BufferId(80);
            let begin = [
                clear(BLUE),
                bind(DRAW, None),
                clear(RED),
                bind(DRAW, Some(FRAMEBUFFER)),
                Command::CreateBuffer { buffer: to },
                Command::BindBuffer {
                    target: PACK,
                    buffer: Some(to),
                },
                Command::BufferDataFrom {
                    target: PACK,
                    data: Data(&[9; 8]),
                    usage: gl::GL_STATIC_DRAW,
                },
            ];
            run(display, context, &begin);
            assert_eq!(canvas_pixel(display, context), RED, "{buffer:?}");
            // Into the buffer, which is bound yet, and from the page's own.
            let read = Command::ReadPixelsToBuffer {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
                format: gl::GL_RGBA,
                kind: gl::GL_UNSIGNED_BYTE,
                offset: 4,
                params: PACKED,
            };
            run(display, context, &[read]);
            assert_eq!(bytes(display, context, 8), [[9; 4], BLUE].concat());
            // Which is drawn to yet, too.
            let after = [
                clear(GREEN),
                Command::BindBuffer {
                    target: PACK,
                    buffer: None,
                },
            ];
            run(display, context, &after);
            assert_eq!(read_one(display, context, OWN), GREEN);
            assert_eq!(canvas_pixel(display, context), RED);
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
        });
    }
}

const PACKED: PixelStoreParams = PixelStoreParams {
    alignment: 1,
    row_length: 0,
    image_height: 0,
    skip_pixels: 0,
    skip_rows: 0,
    skip_images: 0,
};

/// The first of what is in the buffer that is bound for pixels.
fn bytes(display: &mut Display, context: &mut Context, bytes: u32) -> Vec<u8> {
    let which = BytesOf {
        target: PACK,
        offset: 0,
        bytes,
    };
    match context.answer(display, Question::BufferBytes(which)) {
        Ok(Answer::BufferBytes(Some(bytes))) => bytes.to_vec(),
        other => panic!("{other:?}"),
    }
}

/// The rows are where the page has them, and what is between them is as it was.
#[test]
fn pixels_are_read_to_a_buffer() {
    for buffer in buffers() {
        with_own(buffer, move |display, context, _| {
            let to = BufferId(80);
            let scissor = |x| {
                Command::Plain(Plain::Scissor {
                    x,
                    y: 0,
                    width: 1,
                    height: 9,
                })
            };
            let begin = [
                bind(BOTH, None),
                clear(RED),
                Command::Plain(Plain::Enable {
                    capability: gl::GL_SCISSOR_TEST,
                }),
                scissor(1),
                clear(GREEN),
                Command::CreateBuffer { buffer: to },
                Command::BindBuffer {
                    target: PACK,
                    buffer: Some(to),
                },
                Command::BufferDataFrom {
                    target: PACK,
                    data: Data(&[9; 4 * 13]),
                    usage: gl::GL_STATIC_DRAW,
                },
            ];
            run(display, context, &begin);
            let read = |offset, params| Command::ReadPixelsToBuffer {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
                format: gl::GL_RGBA,
                kind: gl::GL_UNSIGNED_BYTE,
                offset,
                params,
            };
            // Three pixels a row, one of them and one row before.
            let params = PixelStoreParams {
                alignment: 8,
                row_length: 3,
                skip_pixels: 1,
                skip_rows: 1,
                ..PACKED
            };
            run(display, context, &[read(4, params)]);
            let all = bytes(display, context, 4 * 13);
            // Where a pixel has several samples, what is cleared goes half a pixel too far to
            // the left on the lavapipe of Mesa 25.2 (not on 26.3's): what is there, then.
            let red = canvas_pixel(display, context);
            assert!(red == RED || buffer.antialias && red[0] > 100, "{red:?}");
            // A row begins at each 16 bytes.
            let mut wanted = vec![[9; 4]; 13];
            for (at, color) in [(6, red), (7, GREEN), (10, red), (11, GREEN)] {
                wanted[at] = color;
            }
            assert_eq!(all.as_chunks().0, wanted, "{buffer:?}");
            // The next are one after another again.
            run(display, context, &[read(36, PACKED)]);
            for (at, color) in (9..).zip([red, GREEN, red, GREEN]) {
                wanted[at] = color;
            }
            let all = bytes(display, context, 4 * 13);
            assert_eq!(all.as_chunks().0, wanted);
            let beyond = fails(display, context, read(40, PACKED));
            assert_eq!(beyond, gl::GL_INVALID_OPERATION);
        });
    }
}

/// What is shown is still there, and the alpha of what has none.
#[test]
fn what_a_page_needs_no_more_of_its_canvas() {
    for buffer in buffers() {
        let buffer = DrawingBufferAttributes {
            depth: true,
            stencil: true,
            ..buffer
        };
        with_own(buffer, move |display, context, viz| {
            let invalidate = |target, attachments: &'static [u32], area| {
                let attachments = Data(bytemuck::cast_slice(attachments));
                Command::InvalidateFramebuffer {
                    target,
                    attachments,
                    area,
                }
            };
            let all = &[gl::GL_COLOR, gl::GL_DEPTH, gl::GL_STENCIL];
            run(display, context, &[bind(DRAW, None), clear(RED)]);
            for area in [None, Some([1, 2, 3, 4])] {
                for target in [DRAW, BOTH] {
                    let told = fails(display, context, invalidate(target, all, area));
                    assert_eq!(told, gl::GL_NO_ERROR);
                    // Those are what a framebuffer has.
                    let wrong = invalidate(target, &[gl::GL_DEPTH_ATTACHMENT], area);
                    assert_eq!(fails(display, context, wrong), gl::GL_INVALID_ENUM);
                }
                // The page's own is read yet.
                let own = invalidate(READ, &[gl::GL_DEPTH_ATTACHMENT], area);
                assert_eq!(fails(display, context, own), gl::GL_NO_ERROR);
                let wrong = invalidate(READ, all, area);
                assert_eq!(fails(display, context, wrong), gl::GL_INVALID_ENUM);
            }
            let few = invalidate(DRAW, all, Some([0, 0, -1, 1]));
            assert_eq!(fails(display, context, few), gl::GL_INVALID_VALUE);
            let image = context.show(display).unwrap().unwrap();
            assert_eq!(color(viz, &image, Color::WHITE), RED, "{buffer:?}");
        });
    }
}

/// A color that isn't written stays, and so do all if none are drawn to.
#[test]
fn what_a_page_fills() {
    with_own(PLAIN, |display, context, viz| {
        let integers_of = |values| Command::ClearBuffer {
            buffer: gl::GL_COLOR,
            index: 1,
            values,
        };
        let second = FIRST + 1;
        // `RGBA8I` and `RGBA8UI`, whose framebuffer has each beside the texture.
        let draw: &[u32] = &[gl::GL_NONE, second];
        let draw = Command::DrawBuffers {
            buffers: Data(bytemuck::cast_slice(draw)),
        };
        let read = Command::ReadBuffer { buffer: second };
        let wanted: [u32; 4] = [1, 2, 200, 100];
        let signed = wanted.map(|number| number.cast_signed() - 100);
        for (number, format, kind, values) in [
            (90, 0x8D8E, 0x1404, ClearValues::Integers(signed)),
            (91, 0x8D7C, 0x1405, ClearValues::Unsigned(wanted)),
        ] {
            run(display, context, &stored(number, second, format, OWN));
            run(display, context, &[draw, read, integers_of(values)]);
            let which = PixelsOf {
                x: 1,
                y: 1,
                width: 1,
                height: 1,
                // `RGBA_INTEGER`.
                format: 0x8D99,
                kind,
                bytes: 16,
            };
            let answer = context.answer(display, Question::Pixels(which));
            let Ok(Answer::Pixels(pixels)) = answer else {
                panic!("{answer:?}")
            };
            let numbers: &[[u8; 4]] = pixels.bytes.as_chunks().0;
            let numbers: Vec<u32> = numbers.iter().map(|it| u32::from_ne_bytes(*it)).collect();
            let wanted = match values {
                ClearValues::Integers(values) => values.map(i32::cast_unsigned),
                ClearValues::Unsigned(values) => values,
                ClearValues::Floats(_) => unreachable!(),
            };
            assert_eq!(numbers, wanted);
        }
        assert_eq!(error(display, context), gl::GL_NO_ERROR);
        // The canvas has one color, or none that is drawn to.
        let set = |buffer: &'static [u32]| Command::DrawBuffers {
            buffers: Data(bytemuck::cast_slice(buffer)),
        };
        let sets = [bind(BOTH, None), clear(RED), set(&[gl::GL_NONE])];
        run(display, context, &sets);
        run(display, context, &[clear(BLUE)]);
        assert_eq!(read_one(display, context, CANVAS), RED);
        let image = context.show(display).unwrap().unwrap();
        assert_eq!(color(viz, &image, Color::WHITE), RED);
        // The next begins with nothing all the same.
        assert_eq!(read_one(display, context, CANVAS), NONE);
        let told = of_context(display, context, gl::GL_DRAW_BUFFER0);
        assert_eq!(told, [gl::GL_NONE]);
        run(display, context, &[set(&[gl::GL_BACK]), clear(BLUE)]);
        assert_eq!(read_one(display, context, CANVAS), BLUE);
    });
}

#[test]
fn how_many_samples_a_renderbuffer_may_have() {
    with_own(PLAIN, |display, context, _| {
        let of = |format, name| Numbers::OfRenderbufferFormat { format, name };
        let count = of(gl::GL_RGBA8, gl::GL_NUM_SAMPLE_COUNTS);
        let count = integers(display, context, count);
        let samples = integers(display, context, of(gl::GL_RGBA8, gl::GL_SAMPLES));
        assert_eq!(count, [i32::try_from(samples.len()).unwrap()]);
        assert!(samples.contains(&4), "{samples:?}");
        assert_eq!(error(display, context), gl::GL_NO_ERROR);
        let status = |target| Numbers::StatusOfFramebuffer { target };
        run(display, context, &[bind(READ, Some(FRAMEBUFFER))]);
        let framebuffer = FramebufferId(60);
        let empty = [
            Command::CreateFramebuffer { framebuffer },
            bind(DRAW, Some(framebuffer)),
        ];
        run(display, context, &empty);
        let complete = [gl::GL_FRAMEBUFFER_COMPLETE.cast_signed()];
        assert_eq!(integers(display, context, status(READ)), complete);
        assert_ne!(integers(display, context, status(DRAW)), complete);
        assert_ne!(integers(display, context, status(BOTH)), complete);
        let mut batch = Vec::new();
        push(&mut batch, &bind(BOTH, None)).unwrap();
        assert_eq!(context.run(display, &batch), Ok(()));
        assert_eq!(integers(display, context, status(BOTH)), complete);
    });
}
