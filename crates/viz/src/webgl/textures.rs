//! What a page draws to of its own beside the canvas, what it gives a texture, and the
//! pixels that it has back.

use gfx::{Color, Size};
use gl_angle::{Display, gl};
use protocol::BoundedBigBuffer;
use protocol::webgl::{
    Answer, Command, Data, DrawingBufferAttributes, FramebufferId, MAX_READ_BYTES, Numbers, Part,
    Pixels, PixelsOf, Plain, Question, RenderbufferId, Texels, TextureId, WebGlVersion, push,
};

use super::context::{Context, Over};
use super::drawing_buffer::tests::{
    CLEAR, clear_color, color, error, integers, new, resize, run, triangle, triangles,
};
use super::pictures::tests::{SIZE, Viz};
use super::tests::with_angle;
use crate::wgpu_renderer::drawing_tests;

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const FLAT: u32 = gl::GL_TEXTURE_2D;

pub(super) const TEXTURE: TextureId = TextureId(3);
pub(super) const FRAMEBUFFER: FramebufferId = FramebufferId(4);
pub(super) const RENDERBUFFER: RenderbufferId = RenderbufferId(5);

/// Has all of what is bound of one color.
pub(super) fn fill(color: [u8; 4]) -> [Command<'static>; 2] {
    [
        clear_color(color.map(|byte| f32::from(byte) / 255.0)),
        CLEAR,
    ]
}

fn draw_to(framebuffer: Option<FramebufferId>) -> Command<'static> {
    Command::BindFramebuffer {
        target: gl::GL_FRAMEBUFFER,
        framebuffer,
    }
}

/// A texture's pixels, each of the bytes that `format` has.
fn tex_image(
    part: Part,
    format: u32,
    [width, height]: [i32; 2],
    pixels: Option<&'static [u8]>,
) -> Command<'static> {
    Command::TexImage {
        part,
        target: FLAT,
        level: 0,
        size: [width, height, 1],
        internal_format: format.cast_signed(),
        border: 0,
        format,
        kind: gl::GL_UNSIGNED_BYTE,
        pixels: pixels.map_or(Texels::Zeros, |pixels| Texels::Here(Data(pixels))),
    }
}

fn tex_sub_image(
    part: Part,
    [x, y]: [i32; 2],
    [width, height]: [i32; 2],
    pixels: &'static [u8],
) -> Command<'static> {
    Command::TexSubImage {
        part,
        target: FLAT,
        level: 0,
        at: [x, y, 0],
        size: [width, height, 1],
        format: gl::GL_RGBA,
        kind: gl::GL_UNSIGNED_BYTE,
        pixels: Texels::Here(Data(pixels)),
    }
}

/// [`FRAMEBUFFER`], bound, which draws to [`TEXTURE`], bound, of 4 by 3 and `format`.
pub(super) fn own(format: u32) -> [Command<'static>; 6] {
    [
        Command::CreateTexture { texture: TEXTURE },
        Command::BindTexture {
            target: FLAT,
            texture: Some(TEXTURE),
        },
        tex_image(Part::All, format, [4, 3], None),
        Command::CreateFramebuffer {
            framebuffer: FRAMEBUFFER,
        },
        draw_to(Some(FRAMEBUFFER)),
        Command::FramebufferTexture2D {
            target: gl::GL_FRAMEBUFFER,
            attachment: gl::GL_COLOR_ATTACHMENT0,
            texture_target: FLAT,
            texture: Some(TEXTURE),
            level: 0,
        },
    ]
}

fn read(display: &mut Display, context: &mut Context, area: [i32; 4]) -> Pixels {
    let [x, y, width, height] = area;
    let which = PixelsOf {
        x,
        y,
        width,
        height,
        format: gl::GL_RGBA,
        kind: gl::GL_UNSIGNED_BYTE,
        bytes: (width * height * 4).cast_unsigned(),
    };
    match context.answer(display, Question::Pixels(which)) {
        Ok(Answer::Pixels(pixels)) => pixels,
        other => panic!("{other:?}"),
    }
}

/// The pixels of all of what is bound, which is that large.
pub(super) fn read_all(
    display: &mut Display,
    context: &mut Context,
    size: [i32; 2],
) -> Vec<[u8; 4]> {
    let [width, height] = size;
    let pixels = read(display, context, [0, 0, width, height]);
    assert_eq!([pixels.columns, pixels.rows].map(u32::cast_signed), size);
    pixels.bytes.as_chunks().0.to_vec()
}

/// The one color of all of what is bound.
pub(super) fn read_one(display: &mut Display, context: &mut Context, size: [i32; 2]) -> [u8; 4] {
    let pixels = read_all(display, context, size);
    assert!(pixels.iter().all(|pixel| *pixel == pixels[0]), "{pixels:?}");
    pixels[0]
}

const OWN: [i32; 2] = [4, 3];
const CANVAS: [i32; 2] = [SIZE.width.cast_signed(), SIZE.height.cast_signed()];

pub(super) fn runs(
    display: &mut Display,
    context: &mut Context,
    command: Command<'_>,
) -> Result<(), Over> {
    let mut batch = Vec::new();
    push(&mut batch, &command).unwrap();
    context.run(display, &batch)
}

/// Neither has any part in the other: not while the canvas is shown, nor when it gets
/// another size, which may be in the middle of what a page draws to its own.
#[test]
fn a_page_draws_to_a_texture_while_its_canvas_is_shown() {
    let _gpu = drawing_tests::gpu();
    with_angle(|display| {
        let mut viz = Viz::new();
        for bits in 0..8 {
            let buffer = DrawingBufferAttributes {
                antialias: bits & 1 != 0,
                is_preserved: bits & 2 != 0,
                ..Default::default()
            };
            let version = if bits & 4 != 0 {
                WebGlVersion::Two
            } else {
                WebGlVersion::One
            };
            let (mut context, _) = new(display, &viz.images, version, SIZE, buffer);
            let context = &mut context;
            run(display, context, &fill(BLUE));
            run(display, context, &own(gl::GL_RGBA));
            run(display, context, &fill(RED));
            let image = context.show(display).unwrap().unwrap();
            assert_eq!(color(&mut viz, &image, Color::WHITE), BLUE, "{buffer:?}");
            assert_eq!(read_one(display, context, OWN), RED);

            run(display, context, &fill(GREEN));
            assert_eq!(read_one(display, context, OWN), GREEN);
            let image = context.show(display).unwrap().unwrap();
            let kept = if buffer.is_preserved { BLUE } else { [255; 4] };
            assert_eq!(color(&mut viz, &image, Color::WHITE), kept, "{buffer:?}");

            run(display, context, &[resize(Size::new(9, 9)), resize(SIZE)]);
            assert_eq!(read_one(display, context, OWN), GREEN);
            run(display, context, &fill(RED));
            assert_eq!(read_one(display, context, OWN), RED);
            run(display, context, &[draw_to(None)]);
            assert_eq!(read_one(display, context, CANVAS), [0; 4], "{buffer:?}");
            run(display, context, &fill(BLUE));
            assert_eq!(read_one(display, context, CANVAS), BLUE, "{buffer:?}");
            run(display, context, &[draw_to(Some(FRAMEBUFFER))]);
            assert_eq!(read_one(display, context, OWN), RED);
            let image = context.show(display).unwrap().unwrap();
            assert_eq!(color(&mut viz, &image, Color::WHITE), BLUE, "{buffer:?}");
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
        }
    });
}

/// What is read of a canvas is what it shows, also where a pixel has several samples, and
/// it can be drawn on after that as before.
#[test]
fn a_canvas_is_read_as_it_will_be_shown() {
    let _gpu = drawing_tests::gpu();
    with_angle(|display| {
        let mut viz = Viz::new();
        for antialias in [false, true] {
            let buffer = DrawingBufferAttributes {
                antialias,
                ..Default::default()
            };
            let (mut context, created) = new(display, &viz.images, WebGlVersion::One, SIZE, buffer);
            assert_eq!(created.is_antialiased, antialias);
            let context = &mut context;
            // The lower left half, then a little in the corner opposite.
            let mut begin = triangles(&[
                [-1., -1., 0., 0.],
                [1., -1., 0., 0.],
                [-1., 1., 0., 0.],
                [1., 1., 0., 1.],
                [0.9, 1., 0., 1.],
                [1., 0.5, 0., 1.],
            ]);
            begin.push(triangle(0));
            run(display, context, &begin);
            let half = read_all(display, context, CANVAS);
            assert_eq!([half[0], half[half.len() - 1]], [BLUE, [0; 4]]);
            let is_between = |pixel: &&[u8; 4]| (1..255).contains(&pixel[3]);
            assert_eq!(half.iter().any(|pixel| is_between(&pixel)), antialias);

            // What the page draws within has no part in what is read.
            let scissors = Command::Plain(Plain::Enable {
                capability: gl::GL_SCISSOR_TEST,
            });
            run(display, context, &[triangle(1), scissors]);
            run(
                display,
                context,
                &[Command::Plain(Plain::Scissor {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                })],
            );
            let both = read_all(display, context, CANVAS);
            assert_eq!([both[0], both[both.len() - 1]], [BLUE, RED]);
            let image = context.show(display).unwrap().unwrap();
            // The highest row is the first that is shown, over what has no color.
            let shown = viz.pixels_over(&image, Color::rgb(0, 0, 0));
            let rows = both.chunks(CANVAS[0].cast_unsigned() as usize).rev();
            for (shown, read) in shown.iter().zip(rows.flatten()) {
                let near = |at: usize| shown[at].abs_diff(read[at]) <= 1;
                assert!((0..3).all(near), "{shown:?} isn't {read:?}");
            }
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
        }
    });
}

/// The canvas' picture always has one, which the page is to know nothing of; what it
/// draws to of its own has what the page gave it.
#[test]
fn a_canvas_without_alpha() {
    let _gpu = drawing_tests::gpu();
    with_angle(|display| {
        let viz = Viz::new();
        for antialias in [false, true] {
            let buffer = DrawingBufferAttributes {
                alpha: false,
                antialias,
                ..Default::default()
            };
            let (mut context, _) = new(display, &viz.images, WebGlVersion::One, SIZE, buffer);
            let context = &mut context;
            let half = [0, 0, 255, 51];
            run(display, context, &fill(half));
            assert_eq!(read_one(display, context, CANVAS), BLUE);
            run(display, context, &own(gl::GL_RGBA));
            run(display, context, &fill(half));
            assert_eq!(read_one(display, context, OWN), half);
            assert_eq!(integers(display, context, gl::GL_ALPHA_BITS), [8]);
            let copy = |format| Command::CopyTexImage2D {
                target: FLAT,
                level: 0,
                internal_format: format,
                x: 1,
                y: 1,
                width: 4,
                height: 3,
                border: 0,
            };
            let copy_part = Command::CopyTexSubImage {
                target: FLAT,
                level: 0,
                to: [1, 1, 0],
                x: 0,
                y: 0,
                width: 2,
                height: 1,
            };
            let (alpha, both) = (gl::GL_ALPHA, gl::GL_LUMINANCE_ALPHA);
            let wrong = gl::GL_INVALID_OPERATION;
            // Of the canvas there is none to copy.
            run(display, context, &[draw_to(None)]);
            assert_eq!(integers(display, context, gl::GL_ALPHA_BITS), [0]);
            for command in [copy(gl::GL_RGBA), copy(alpha), copy(both), copy_part] {
                run(display, context, &[command]);
                assert_eq!(error(display, context), wrong, "{command:?}");
                assert_eq!(error(display, context), gl::GL_NO_ERROR);
            }
            run(display, context, &[draw_to(Some(FRAMEBUFFER))]);
            assert_eq!(read_one(display, context, OWN), half);

            run(display, context, &[draw_to(None), copy(gl::GL_RGB)]);
            run(display, context, &fill(RED));
            run(display, context, &[copy_part, draw_to(Some(FRAMEBUFFER))]);
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
            let mut wanted = [BLUE; 12];
            wanted[5..7].fill(RED);
            assert_eq!(read_all(display, context, OWN), wanted);

            // And of its own to another there is.
            let mut other = own(gl::GL_RGBA);
            for command in &mut other {
                match command {
                    Command::CreateTexture { texture }
                    | Command::BindTexture {
                        texture: Some(texture),
                        ..
                    }
                    | Command::FramebufferTexture2D {
                        texture: Some(texture),
                        ..
                    } => *texture = TextureId(30),
                    Command::CreateFramebuffer { framebuffer }
                    | Command::BindFramebuffer {
                        target: gl::GL_FRAMEBUFFER,
                        framebuffer: Some(framebuffer),
                    } => *framebuffer = FramebufferId(40),
                    _ => {}
                }
            }
            run(display, context, &other);
            run(display, context, &fill(half));
            let of_first = Command::BindTexture {
                target: FLAT,
                texture: Some(TEXTURE),
            };
            run(display, context, &[of_first, copy(gl::GL_RGBA), copy_part]);
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
            run(display, context, &[draw_to(Some(FRAMEBUFFER))]);
            // As it was copied from one behind the first of a side that has 4 by 3.
            let copied = read_all(display, context, OWN);
            assert_eq!([copied[0], copied[5], copied[6]], [half; 3]);
        }
    });
}

/// Where a page's pixels go in several commands, they are one call to it.
#[test]
fn what_goes_in_parts_is_all_done_or_not_at_all() {
    let _gpu = drawing_tests::gpu();
    with_angle(|display| {
        let viz = Viz::new();
        let buffer = DrawingBufferAttributes::default();
        let (mut context, _) = new(display, &viz.images, WebGlVersion::One, SIZE, buffer);
        let context = &mut context;
        run(display, context, &own(gl::GL_RGBA));
        const ROWS: [[u8; 4]; 8] = [BLUE; 8];
        let rows = |part, y| tex_sub_image(part, [0, y], [4, 1], ROWS[..4].as_flattened());
        // The first of them is what may be out of the texture.
        run(
            display,
            context,
            &[rows(Part::First, 3), rows(Part::Next, 0)],
        );
        assert_eq!(error(display, context), gl::GL_INVALID_VALUE);
        assert_eq!(error(display, context), gl::GL_NO_ERROR);
        assert_eq!(read_one(display, context, OWN), [0; 4]);

        // What was wrong before it is as it was, and has no part in it.
        let wrong = Command::Clear { mask: 1 };
        let unknown = Command::Plain(Plain::Enable { capability: 5 });
        let in_two = [rows(Part::First, 2), rows(Part::Next, 1)];
        run(display, context, &[wrong, wrong, unknown]);
        run(display, context, &in_two);
        run(display, context, &[wrong]);
        run(
            display,
            context,
            &[rows(Part::First, 3), rows(Part::Next, 0)],
        );
        let mut errors = [(); 3].map(|()| error(display, context));
        errors.sort_unstable();
        let both = [gl::GL_INVALID_ENUM, gl::GL_INVALID_VALUE];
        assert_eq!(errors, [gl::GL_NO_ERROR, both[0], both[1]]);
        let mut wanted = [BLUE; 12];
        wanted[..4].fill([0; 4]);
        assert_eq!(read_all(display, context, OWN), wanted);

        // A new one too: with its size first.
        let red: &'static [u8] = [RED; 4].as_flattened().to_vec().leak();
        for (width, is_right) in [(4, true), (-1, false)] {
            run(
                display,
                context,
                &[
                    tex_image(Part::First, gl::GL_RGBA, [width, 3], None),
                    tex_sub_image(Part::Next, [0, 0], [4, 1], red),
                    tex_sub_image(Part::Next, [0, 2], [4, 1], red),
                ],
            );
            let wrong = if is_right { 0 } else { gl::GL_INVALID_VALUE };
            assert_eq!(error(display, context), wrong);
            let mut wanted = [RED; 12];
            wanted[4..8].fill([0; 4]);
            assert_eq!(read_all(display, context, OWN), wanted);
        }
        // One in one goes by itself.
        run(
            display,
            context,
            &[rows(Part::First, 3), rows(Part::All, 1)],
        );
        assert_eq!(error(display, context), gl::GL_INVALID_VALUE);
        assert_eq!(read_all(display, context, OWN)[4..8], [BLUE; 4]);
    });
}

/// Rows of pixels have nothing between them, whatever they are of.
#[test]
fn a_row_begins_where_the_one_before_ends() {
    let _gpu = drawing_tests::gpu();
    with_angle(|display| {
        let viz = Viz::new();
        let buffer = DrawingBufferAttributes::default();
        for version in [WebGlVersion::One, WebGlVersion::Two] {
            let (mut context, _) = new(display, &viz.images, version, SIZE, buffer);
            let context = &mut context;
            run(display, context, &own(gl::GL_RGBA));
            let pixels = Some([9, 8, 7, 6, 5, 4].as_slice());
            let size = [1, 2];
            run(
                display,
                context,
                &[tex_image(Part::All, gl::GL_RGB, size, pixels)],
            );
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
            let wanted = [[9, 8, 7, 255], [6, 5, 4, 255]];
            assert_eq!(read_all(display, context, size), wanted);
            // Of two bytes a pixel, which are read as they are kept: some GPUs have them as four.
            let pixels = &[1, 2, 3, 4];
            let kind = 0x8363; // `UNSIGNED_SHORT_5_6_5`
            let mut image = tex_image(Part::All, gl::GL_RGB, size, Some(pixels));
            if let Command::TexImage { kind: of, .. } = &mut image {
                *of = kind;
            }
            run(display, context, &[image]);
            // `IMPLEMENTATION_COLOR_READ_FORMAT` and `IMPLEMENTATION_COLOR_READ_TYPE`.
            let kept_as = [0x8B9B, 0x8B9A].map(|name| integers(display, context, name)[0]);
            if kept_as != [gl::GL_RGB, kind].map(u32::cast_signed) {
                let four = [gl::GL_RGBA, gl::GL_UNSIGNED_BYTE].map(u32::cast_signed);
                assert_eq!(kept_as, four);
                continue;
            }
            let which = PixelsOf {
                x: 0,
                y: 0,
                width: 1,
                height: 2,
                format: gl::GL_RGB,
                kind,
                bytes: 4,
            };
            let answer = context.answer(display, Question::Pixels(which));
            let Ok(Answer::Pixels(read)) = answer else {
                panic!("{answer:?}")
            };
            assert_eq!(error(display, context), gl::GL_NO_ERROR);
            assert_eq!(&read.bytes[..], pixels);
        }
    });
}

/// One that was bound and is deleted leaves the canvas bound, as OpenGL has it: not what
/// OpenGL has for that, which is nothing here.
#[test]
fn a_framebuffer_that_is_deleted() {
    let _gpu = drawing_tests::gpu();
    with_angle(|display| {
        let mut viz = Viz::new();
        let buffer = DrawingBufferAttributes {
            alpha: false,
            ..Default::default()
        };
        let (mut context, _) = new(display, &viz.images, WebGlVersion::One, SIZE, buffer);
        let context = &mut context;
        run(display, context, &own(gl::GL_RGBA));
        let other = FramebufferId(8);
        run(
            display,
            context,
            &[
                Command::CreateFramebuffer { framebuffer: other },
                Command::DeleteFramebuffer { framebuffer: other },
            ],
        );
        run(display, context, &fill(RED));
        assert_eq!(read_one(display, context, OWN), RED);
        let delete = Command::DeleteFramebuffer {
            framebuffer: FRAMEBUFFER,
        };
        run(display, context, &[delete]);
        // With what a canvas without alpha has besides.
        run(display, context, &fill([0, 0, 255, 0]));
        assert_eq!(read_one(display, context, CANVAS), BLUE);
        assert_eq!(integers(display, context, gl::GL_ALPHA_BITS), [0]);
        assert_eq!(error(display, context), gl::GL_NO_ERROR);
        let image = context.show(display).unwrap().unwrap();
        assert_eq!(color(&mut viz, &image, Color::WHITE), BLUE);
        let gone = runs(display, context, draw_to(Some(FRAMEBUFFER)));
        assert!(matches!(gone, Err(Over::Lost(_))), "{gone:?}");
    });
}

/// How many of them there are, or that it was wrong to ask.
#[test]
fn what_is_outside_of_what_is_read() {
    let _gpu = drawing_tests::gpu();
    with_angle(|display| {
        let viz = Viz::new();
        for antialias in [false, true] {
            let buffer = DrawingBufferAttributes {
                antialias,
                ..Default::default()
            };
            let (mut context, _) = new(display, &viz.images, WebGlVersion::One, SIZE, buffer);
            let context = &mut context;
            run(display, context, &fill(RED));
            let [width, height] = CANVAS;
            let edge = read(display, context, [width - 1, height - 2, 2, 3]);
            assert_eq!([edge.columns, edge.rows], [1, 2]);
            let none = [0; 4];
            let wanted = [RED, none, RED, none, none, none];
            assert_eq!(edge.bytes.as_chunks().0, wanted);
            assert_eq!(error(display, context), gl::GL_NO_ERROR);

            let wrong = Pixels {
                columns: 0,
                rows: 0,
                bytes: BoundedBigBuffer::try_new(Vec::new()).unwrap(),
            };
            let mut which = PixelsOf {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
                format: gl::GL_RGBA,
                kind: gl::GL_UNSIGNED_BYTE,
                bytes: 15,
            };
            let answer = context.answer(display, Question::Pixels(which));
            assert_eq!(answer, Ok(Answer::Pixels(wrong)));
            assert_eq!(error(display, context), gl::GL_INVALID_OPERATION);

            // As much as there can be, and more.
            let most = u32::try_from(MAX_READ_BYTES).unwrap();
            which.bytes = most;
            let answer = context.answer(display, Question::Pixels(which));
            let Ok(Answer::Pixels(pixels)) = answer else {
                panic!("{answer:?}")
            };
            assert_eq!([pixels.columns, pixels.rows], [2, 2]);
            assert_eq!(pixels.bytes.len(), MAX_READ_BYTES);
            which.bytes = most + 1;
            let answer = context.answer(display, Question::Pixels(which));
            assert!(matches!(answer, Err(Over::Lost(_))), "{answer:?}");
        }
    });
}

/// What the canvas is drawn on isn't the page's to change: its renderer has it do no such
/// thing.
#[test]
fn a_canvas_is_no_framebuffer_to_change() {
    let _gpu = drawing_tests::gpu();
    with_angle(|display| {
        let viz = Viz::new();
        let attachment = gl::GL_COLOR_ATTACHMENT0;
        for change in [
            Command::FramebufferTexture2D {
                target: gl::GL_FRAMEBUFFER,
                attachment,
                texture_target: FLAT,
                texture: None,
                level: 0,
            },
            Command::FramebufferRenderbuffer {
                target: gl::GL_FRAMEBUFFER,
                attachment,
                renderbuffer: None,
            },
        ] {
            let buffer = DrawingBufferAttributes::default();
            let (mut context, _) = new(display, &viz.images, WebGlVersion::One, SIZE, buffer);
            let context = &mut context;
            run(display, context, &own(gl::GL_RGBA));
            assert_eq!(runs(display, context, change), Ok(()));
            run(display, context, &[draw_to(None)]);
            let over = runs(display, context, change);
            assert!(matches!(over, Err(Over::Lost(_))), "{over:?}");
        }
    });
}

#[test]
fn what_a_page_asks_of_what_is_bound() {
    let _gpu = drawing_tests::gpu();
    with_angle(|display| {
        let viz = Viz::new();
        let buffer = DrawingBufferAttributes::default();
        let (mut context, _) = new(display, &viz.images, WebGlVersion::One, SIZE, buffer);
        let context = &mut context;
        run(display, context, &own(gl::GL_RGBA));
        let mut asked = |context: &mut Context, which| match context
            .answer(display, Question::Integers(which))
        {
            Ok(Answer::Integers(integers)) => integers.to_vec(),
            other => panic!("{other:?}"),
        };
        let complete = gl::GL_FRAMEBUFFER_COMPLETE.cast_signed();
        let status = Numbers::StatusOfFramebuffer {
            target: gl::GL_FRAMEBUFFER,
        };
        assert_eq!(asked(context, status), [complete]);
        let wrap = Numbers::OfTexture {
            target: FLAT,
            name: gl::GL_TEXTURE_WRAP_S,
        };
        let repeat = gl::GL_REPEAT.cast_signed();
        assert_eq!(asked(context, wrap), [repeat]);
        let depth = gl::GL_DEPTH_ATTACHMENT;
        // `FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE`.
        let of = |attachment| Numbers::OfAttachment {
            target: gl::GL_FRAMEBUFFER,
            attachment,
            name: 0x8CD0,
        };
        assert_eq!(asked(context, of(gl::GL_COLOR_ATTACHMENT0)), [0x1702]);
        assert_eq!(asked(context, of(depth)), [0]);

        let mut more = Vec::new();
        for command in [
            Command::Plain(Plain::TexParameteri {
                target: FLAT,
                name: gl::GL_TEXTURE_WRAP_S,
                value: gl::GL_CLAMP_TO_EDGE.cast_signed(),
            }),
            Command::CreateRenderbuffer {
                renderbuffer: RENDERBUFFER,
            },
            Command::BindRenderbuffer {
                renderbuffer: Some(RENDERBUFFER),
            },
            Command::Plain(Plain::RenderbufferStorage {
                target: gl::GL_RENDERBUFFER,
                internal_format: gl::GL_DEPTH_COMPONENT16,
                width: 5,
                height: 3,
            }),
            Command::FramebufferRenderbuffer {
                target: gl::GL_FRAMEBUFFER,
                attachment: depth,
                renderbuffer: Some(RENDERBUFFER),
            },
        ] {
            push(&mut more, &command).unwrap();
        }
        assert_eq!(context.run(display, &more), Ok(()));
        let mut asked = |context: &mut Context, which| match context
            .answer(display, Question::Integers(which))
        {
            Ok(Answer::Integers(integers)) => integers.to_vec(),
            other => panic!("{other:?}"),
        };
        let clamp = gl::GL_CLAMP_TO_EDGE.cast_signed();
        assert_eq!(asked(context, wrap), [clamp]);
        assert_eq!(
            asked(context, of(depth)),
            [gl::GL_RENDERBUFFER.cast_signed()]
        );
        let width = Numbers::OfRenderbuffer {
            name: gl::GL_RENDERBUFFER_WIDTH,
        };
        assert_eq!(asked(context, width), [5]);
        // Of another size than the texture's: `FRAMEBUFFER_INCOMPLETE_DIMENSIONS`.
        assert_eq!(asked(context, status), [0x8CD9]);
        assert_eq!(error(display, context), gl::GL_NO_ERROR);

        // Deleted, it is no more what is drawn to.
        let delete = Command::DeleteRenderbuffer {
            renderbuffer: RENDERBUFFER,
        };
        run(display, context, &[delete]);
        run(display, context, &fill(RED));
        assert_eq!(read_one(display, context, OWN), RED);
        let gone = Command::BindRenderbuffer {
            renderbuffer: Some(RENDERBUFFER),
        };
        assert!(runs(display, context, gone).is_err());
    });
}
