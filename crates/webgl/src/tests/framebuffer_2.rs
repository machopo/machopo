//! What only WebGL 2 has of framebuffers and renderbuffers, and of what is read.

use protocol::webgl::{Data, PixelStoreParams, TextureId};

use super::framebuffer::{area, array};
use super::*;
use crate::object::{Framebuffer, Texture};

const BOTH: u32 = gl::FRAMEBUFFER;
const DRAW: u32 = gl::DRAW_FRAMEBUFFER;
const READ: u32 = gl::READ_FRAMEBUFFER;
const AT: u32 = gl::COLOR_ATTACHMENT0;
const STORE: u32 = gl::RENDERBUFFER;

/// What a page has that asks for all of it.
const ALL: Attributes = Attributes {
    depth: true,
    stencil: true,
    ..ATTRIBUTES
};

/// A context that has a framebuffer bound for both.
fn bound() -> (Context, Fake, Framebuffer) {
    let (mut context, gpu) = context_2();
    let framebuffer = context.create_framebuffer();
    assert!(context.bind_framebuffer(BOTH, Some(&framebuffer)));
    context.send();
    gpu.told();
    (context, gpu, framebuffer)
}

fn told(context: &mut Context, gpu: &Fake) -> (Vec<u32>, Vec<String>) {
    context.send();
    (errors(context), gpu.told())
}

fn wrong(error: u32) -> (Vec<u32>, Vec<String>) {
    (vec![error], vec![])
}

fn fine(command: &Command<'_>) -> (Vec<u32>, Vec<String>) {
    (vec![], vec![format!("{command:?}")])
}

/// The numbers that a command has as bytes.
fn attachments(numbers: &[u32]) -> Data<'_> {
    Data(bytemuck::cast_slice(numbers))
}

/// Which it is that calls about a target are about.
#[test]
fn a_page_reads_another_than_it_draws_to() {
    let (mut context, gpu) = context_2();
    let one = context.create_framebuffer();
    assert!(!context.bind_framebuffer(STORE, Some(&one)));
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    context.send();
    gpu.told();
    gpu.process().integers = vec![7];
    // Which are the canvas, of what is drawn to and of what is read.
    let on_canvas = |context: &mut Context| {
        let is_on_canvas = |target| context.framebuffer_status(target) == gl::FRAMEBUFFER_COMPLETE;
        let [drawn, both, read] = [DRAW, BOTH, READ].map(is_on_canvas);
        assert_eq!(drawn, both, "that of both is the one that is drawn to");
        assert_eq!(drawn, context.draws_on_canvas());
        (drawn, read)
    };
    let id = Some(FramebufferId(1));
    for (target, framebuffer, wanted) in [
        (DRAW, Some(&one), (false, true)),
        (READ, Some(&one), (false, false)),
        (DRAW, None, (true, false)),
        (BOTH, None, (true, true)),
        (READ, Some(&one), (true, false)),
        (BOTH, Some(&one), (false, false)),
        (READ, None, (false, true)),
    ] {
        assert!(context.bind_framebuffer(target, framebuffer));
        let framebuffer = framebuffer.and(id);
        let bind = Command::BindFramebuffer {
            target,
            framebuffer,
        };
        assert_eq!(told(&mut context, &gpu), fine(&bind));
        assert_eq!(on_canvas(&mut context), wanted, "{target:#x}");
    }
    let asked = gpu.process().asked.pop().unwrap();
    assert_eq!(
        asked,
        format!("Integers(StatusOfFramebuffer {{ target: {BOTH} }})")
    );

    // One that is deleted is nowhere any more, and another stays.
    let other = context.create_framebuffer();
    for (deleted, stays) in [(DRAW, READ), (READ, DRAW)] {
        let its = context.create_framebuffer();
        assert!(context.bind_framebuffer(deleted, Some(&its)));
        assert!(context.bind_framebuffer(stays, Some(&other)));
        assert!(context.delete_framebuffer(&its));
        assert_eq!(on_canvas(&mut context), (deleted == DRAW, deleted == READ));
    }
    assert!(context.bind_framebuffer(BOTH, Some(&other)));
    assert!(context.delete_framebuffer(&other));
    assert_eq!(on_canvas(&mut context), (true, true));
}

#[test]
fn what_is_bound_to_a_target_is_changed() {
    let (mut context, gpu, its) = bound();
    let renderbuffer = context.create_renderbuffer();
    context.bind_renderbuffer(STORE, Some(&renderbuffer));
    let texture = context.create_texture();
    context.bind_texture(gl::TEXTURE_2D, Some(&texture));
    told(&mut context, &gpu);
    let mut all = |bound: [Option<&Framebuffer>; 2], target| {
        context.bind_framebuffer(DRAW, bound[0]);
        context.bind_framebuffer(READ, bound[1]);
        told(&mut context, &gpu);
        let flat = gl::TEXTURE_2D;
        let is_done = [
            context.framebuffer_renderbuffer(target, AT, STORE, Some(&renderbuffer)),
            context.framebuffer_texture_2d(target, AT, flat, Some(&texture), 0),
        ];
        let (errors, told) = told(&mut context, &gpu);
        let target = format!("{{ target: {target}, ");
        assert!(told.iter().all(|told| told.contains(&target)), "{told:?}");
        (is_done, errors, told.len())
    };
    let its = Some(&its);
    let operation = ([false; 2], vec![gl::INVALID_OPERATION], 0);
    for (bound, on_canvas) in [
        ([its, its], &[][..]),
        ([its, None], &[READ]),
        ([None, its], &[DRAW, BOTH]),
    ] {
        for target in [DRAW, READ, BOTH] {
            let wanted = if on_canvas.contains(&target) {
                operation.clone()
            } else {
                ([true; 2], vec![], 2)
            };
            assert_eq!(all(bound, target), wanted, "{target:#x}");
        }
    }
}

/// Such a texture, one in layers and a flat one, each of which has been bound.
fn textures(context: &mut Context) -> [Texture; 3] {
    [gl::TEXTURE_3D, gl::TEXTURE_2D_ARRAY, gl::TEXTURE_2D].map(|target| {
        let texture = context.create_texture();
        assert!(context.bind_texture(target, Some(&texture)));
        texture
    })
}

#[test]
fn a_framebuffer_has_a_layer() {
    let (mut context, gpu, _its) = bound();
    let [deep, layers, flat] = textures(&mut context);
    let new = context.create_texture();
    told(&mut context, &gpu);
    let mut layer = |target, attachment, texture, level, layer| {
        let is_it = context.framebuffer_texture_layer(target, attachment, texture, level, layer);
        let told = told(&mut context, &gpu);
        assert_eq!(is_it, told.0.is_empty());
        told
    };
    let command = |target, attachment, texture, level, layer| Command::FramebufferTextureLayer {
        target,
        attachment,
        texture: TextureId(texture),
        level,
        layer,
    };
    // 256 is as many as there have to be of both, and as large as the first level.
    for (target, attachment, texture, id, level, index) in [
        (BOTH, AT, &deep, 2, 0, 0),
        (READ, AT + 3, &deep, 2, 8, 255),
        (DRAW, gl::DEPTH_ATTACHMENT, &layers, 3, 0, 255),
        // As a flat one, a layer may be larger: 2048 here.
        (DRAW, gl::DEPTH_STENCIL_ATTACHMENT, &layers, 3, 11, 0),
    ] {
        let wanted = fine(&command(target, attachment, id, level, index));
        let told = layer(target, attachment, Some(texture), level, index);
        assert_eq!(told, wanted);
    }
    for (texture, level, index) in [
        (&deep, 0, -1),
        (&deep, 0, 256),
        (&deep, -1, 0),
        (&deep, 9, 0),
        (&layers, 0, 256),
        (&layers, 12, 0),
        (&layers, i32::MIN, 0),
    ] {
        let told = layer(BOTH, AT, Some(texture), level, index);
        assert_eq!(told, wrong(gl::INVALID_VALUE), "{level} {index}");
    }
    for texture in [&flat, &new] {
        let told = layer(BOTH, AT, Some(texture), 0, 0);
        assert_eq!(told, wrong(gl::INVALID_OPERATION));
    }
    assert_eq!(layer(STORE, AT, Some(&deep), 0, 0), wrong(gl::INVALID_ENUM));
    assert_eq!(
        layer(BOTH, AT + 4, Some(&deep), 0, 0),
        wrong(gl::INVALID_ENUM)
    );
    // None is of no level nor layer.
    let none = Command::FramebufferTexture2D {
        target: READ,
        attachment: AT,
        texture_target: gl::TEXTURE_2D,
        texture: None,
        level: 0,
    };
    assert_eq!(layer(READ, AT, None, -1, -1), fine(&none));

    context.bind_framebuffer(BOTH, None);
    assert!(!context.framebuffer_texture_layer(BOTH, AT, Some(&deep), 0, 0));
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    context.delete_texture(&deep);
    assert!(!context.framebuffer_texture_layer(BOTH, AT, Some(&deep), 0, 0));
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
}

/// Those that ANGLE would refuse aren't what the page's framebuffer has.
#[test]
fn a_framebuffer_has_a_level_that_there_is() {
    let (mut context, _gpu, _its) = bound();
    let (flat, cube) = (context.create_texture(), context.create_texture());
    context.bind_texture(gl::TEXTURE_2D, Some(&flat));
    context.bind_texture(gl::TEXTURE_CUBE_MAP, Some(&cube));
    // The largest is of 2048 and of 16 pixels.
    for (of, texture, last) in [
        (gl::TEXTURE_2D, &flat, 11),
        (gl::TEXTURE_CUBE_MAP_POSITIVE_X, &cube, 4),
    ] {
        for (level, is_one) in [(1, true), (last, true), (last + 1, false), (-1, false)] {
            let is_it = context.framebuffer_texture_2d(DRAW, AT, of, Some(texture), level);
            assert_eq!(is_it, is_one, "{of:#x} {level}");
            let wrong = (!is_one).then_some(gl::INVALID_VALUE);
            assert_eq!(errors(&mut context), Vec::from_iter(wrong));
        }
    }
}

const TYPE: u32 = gl::FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE;
const NAME: u32 = gl::FRAMEBUFFER_ATTACHMENT_OBJECT_NAME;
const COMPONENT: u32 = gl::FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE;
const ENCODING: u32 = gl::FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING;

const SIZES: [u32; 6] = [
    gl::FRAMEBUFFER_ATTACHMENT_RED_SIZE,
    gl::FRAMEBUFFER_ATTACHMENT_GREEN_SIZE,
    gl::FRAMEBUFFER_ATTACHMENT_BLUE_SIZE,
    gl::FRAMEBUFFER_ATTACHMENT_ALPHA_SIZE,
    gl::FRAMEBUFFER_ATTACHMENT_DEPTH_SIZE,
    gl::FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE,
];

#[test]
fn a_page_is_told_more_of_what_a_framebuffer_has() {
    let (mut context, gpu, _its) = bound();
    gpu.process().integers = vec![5];
    let mut of = |target, attachment, name, attached| {
        assert!(context.may_ask_of_attachment(target, attachment));
        let told = context.attachment_parameter(target, attachment, name, attached);
        let asked = std::mem::take(&mut gpu.process().asked);
        let which = Numbers::OfAttachment {
            target,
            attachment,
            name,
        };
        if !asked.is_empty() {
            assert_eq!(asked, [format!("Integers({which:?})")]);
        }
        (told, errors(&mut context), !asked.is_empty())
    };
    let (number, value) = (Parameter::Number(5), Parameter::Enum(5));
    let refused = |error| (Parameter::None, vec![error], false);
    let depth = gl::DEPTH_STENCIL_ATTACHMENT;
    for attached in [Attached::Texture, Attached::Renderbuffer] {
        for name in SIZES {
            let wanted = (number.clone(), vec![], true);
            assert_eq!(of(READ, AT + 1, name, attached), wanted, "{name:#x}");
            assert_eq!(of(BOTH, depth, name, attached), wanted);
        }
        let wanted = (value.clone(), vec![], true);
        assert_eq!(of(DRAW, AT, COMPONENT, attached), wanted);
        assert_eq!(of(DRAW, AT, ENCODING, attached), wanted);
        assert_eq!(of(DRAW, depth, ENCODING, attached), wanted);
        let told = of(DRAW, depth, COMPONENT, attached);
        assert_eq!(told, refused(gl::INVALID_OPERATION));
        let layer = gl::FRAMEBUFFER_ATTACHMENT_TEXTURE_LAYER;
        for name in [
            gl::FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL,
            gl::FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE,
            layer,
        ] {
            let wanted = if attached == Attached::Texture {
                (number.clone(), vec![], true)
            } else {
                refused(gl::INVALID_ENUM)
            };
            assert_eq!(of(DRAW, AT, name, attached), wanted);
        }
        assert_eq!(of(DRAW, AT, layer + 1, attached), refused(gl::INVALID_ENUM));
    }
    // Where there is nothing.
    let none = |parameter| (parameter, vec![], false);
    let told = of(DRAW, AT, TYPE, Attached::Nothing);
    assert_eq!(told, none(Parameter::Enum(gl::NONE)));
    let told = of(DRAW, AT, NAME, Attached::Nothing);
    assert_eq!(told, none(Parameter::None));
    for name in [COMPONENT, ENCODING, SIZES[0], 0] {
        let told = of(DRAW, AT, name, Attached::Nothing);
        assert_eq!(told, refused(gl::INVALID_OPERATION));
    }
    for name in [TYPE, NAME, SIZES[0], COMPONENT] {
        let told = of(DRAW, depth, name, Attached::Unlike);
        assert_eq!(told, refused(gl::INVALID_OPERATION));
    }

    for (target, attachment) in [(STORE, AT), (BOTH, AT + 4), (BOTH, gl::BACK), (BOTH, 0)] {
        assert!(!context.may_ask_of_attachment(target, attachment));
        assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    }
}

#[test]
fn a_page_is_told_what_its_canvas_has() {
    let bits = |attributes: Attributes, attachment| {
        let gpu = Fake::default();
        let near = Box::new(gpu.clone());
        let mut context = Context::new(near, WebGlVersion::Two, created_2(), attributes, CANVAS);
        // Of which the other isn't asked.
        let framebuffer = context.create_framebuffer();
        assert!(context.bind_framebuffer(READ, Some(&framebuffer)));
        assert!(context.may_ask_of_attachment(DRAW, attachment));
        let mut of = |name| {
            let nothing = Attached::Nothing;
            let told = context.attachment_parameter(DRAW, attachment, name, nothing);
            (told, errors(&mut context))
        };
        let sizes = SIZES.map(&mut of);
        let others = [TYPE, COMPONENT, ENCODING, NAME].map(of);
        assert!(gpu.process().asked.is_empty());
        (sizes, others)
    };
    let is = |value| (Parameter::Enum(value), vec![]);
    let there = [
        is(gl::FRAMEBUFFER_DEFAULT),
        is(gl::UNSIGNED_NORMALIZED),
        is(gl::LINEAR),
        (Parameter::None, vec![gl::INVALID_ENUM]),
    ];
    let numbers = |numbers: [i32; 6]| numbers.map(|number| (Parameter::Number(number), vec![]));
    let opaque = Attributes {
        alpha: false,
        ..ALL
    };
    for (attributes, attachment, wanted) in [
        (ALL, gl::BACK, [8, 8, 8, 8, 0, 0]),
        (opaque, gl::BACK, [8, 8, 8, 0, 0, 0]),
        (ALL, gl::DEPTH, [0, 0, 0, 0, 24, 0]),
        (ALL, gl::STENCIL, [0, 0, 0, 0, 0, 8]),
        (ATTRIBUTES, gl::BACK, [8, 8, 8, 8, 0, 0]),
    ] {
        let told = bits(attributes, attachment);
        assert_eq!(told, (numbers(wanted), there.clone()), "{attachment:#x}");
    }
    let without = |depth, stencil| Attributes {
        depth,
        stencil,
        ..ALL
    };
    let operation = (Parameter::None, vec![gl::INVALID_OPERATION]);
    for (attributes, attachment) in [
        (without(false, true), gl::DEPTH),
        (without(true, false), gl::STENCIL),
    ] {
        let (sizes, [kind, others @ ..]) = bits(attributes, attachment);
        assert!(sizes.iter().chain(&others).all(|told| *told == operation));
        assert_eq!(kind, is(gl::NONE));
    }

    let (mut context, gpu) = context_2();
    for (target, attachment) in [
        (BOTH, AT),
        (BOTH, gl::DEPTH_ATTACHMENT),
        (BOTH, gl::COLOR),
        (STORE, gl::BACK),
    ] {
        assert!(!context.may_ask_of_attachment(target, attachment));
        assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    }
    gpu.process().loss = Some(Loss::Gpu);
    context.is_lost_now();
    assert!(!context.may_ask_of_attachment(BOTH, gl::BACK));
}

/// How many samples a renderbuffer may have, and whether it may have some.
#[test]
fn renderbuffers_are_of_webgl_2s_formats() {
    let whole = [
        gl::R8I,
        gl::R8UI,
        gl::R16I,
        gl::R16UI,
        gl::R32I,
        gl::R32UI,
        gl::RG8I,
        gl::RG8UI,
        gl::RG16I,
        gl::RG16UI,
        gl::RG32I,
        gl::RG32UI,
        gl::RGBA8I,
        gl::RGBA8UI,
        gl::RGB10_A2UI,
        gl::RGBA16I,
        gl::RGBA16UI,
        gl::RGBA32I,
        gl::RGBA32UI,
    ];
    let others = [
        gl::R8,
        gl::RG8,
        gl::RGB8,
        gl::RGB565,
        gl::RGBA8,
        gl::SRGB8_ALPHA8,
        gl::RGB5_A1,
        gl::RGBA4,
        gl::RGB10_A2,
        gl::DEPTH_COMPONENT16,
        gl::DEPTH_COMPONENT24,
        gl::DEPTH_COMPONENT32F,
        gl::DEPTH24_STENCIL8,
        gl::DEPTH32F_STENCIL8,
        gl::STENCIL_INDEX8,
    ];
    let halves = [gl::R16F, gl::RG16F, gl::RGBA16F];
    // `RGB8I`, `RGB9_E5` and `R8_SNORM` are of textures.
    let none = [
        gl::RGB,
        gl::RGBA,
        gl::RGB16F,
        gl::RGBA32F,
        0x8D8F,
        0x8C3D,
        0x8F94,
    ];
    let of = |context: &mut Context, gpu: &Fake, format| {
        let of_one = Plain::RenderbufferStorage {
            target: STORE,
            internal_format: format,
            width: 3,
            height: 4,
        };
        context.plain(of_one);
        let one = told(context, gpu);
        let of_several = |samples| Plain::RenderbufferStorageMultisample {
            target: STORE,
            samples,
            internal_format: format,
            width: 3,
            height: 4,
        };
        let several = [0, 4, -1].map(|samples| {
            context.plain(of_several(samples));
            told(context, gpu)
        });
        if one.0.is_empty() && format != gl::DEPTH_STENCIL {
            assert_eq!(one, fine(&of_one.into()));
        }
        let is_one = one.0.is_empty();
        assert_eq!(is_one, several[0].0.is_empty());
        // Of less than none, ANGLE knows.
        assert_eq!(is_one, several[2].0.is_empty());
        let [_, (errors, commands), _] = several;
        assert_eq!(commands.len(), usize::from(errors.is_empty()));
        (is_one, errors)
    };
    let (mut context, gpu) = context_2();
    let its = context.create_renderbuffer();
    context.bind_renderbuffer(STORE, Some(&its));
    told(&mut context, &gpu);
    gpu.process().integers = vec![8, 4, 1];
    let samples = |context: &mut Context, format| {
        let told = context.internal_format_parameter(STORE, format, gl::SAMPLES);
        let asked = gpu.process().asked.pop();
        if let Some(asked) = &asked {
            let name = gl::SAMPLES;
            let which = Numbers::OfRenderbufferFormat { format, name };
            assert_eq!(*asked, format!("Integers({which:?})"));
        }
        (told, errors(context), asked.is_some())
    };
    let operation = vec![gl::INVALID_OPERATION];
    let enumerator = (Parameter::None, vec![gl::INVALID_ENUM], false);
    let single = (Parameter::Numbers(vec![]), vec![], false);
    let several = (Parameter::Numbers(vec![8, 4, 1]), vec![], true);
    for format in whole {
        let told = of(&mut context, &gpu, format);
        assert_eq!(told, (true, operation.clone()), "{format:#x}");
        assert_eq!(samples(&mut context, format), single);
    }
    for format in others {
        assert_eq!(
            of(&mut context, &gpu, format),
            (true, vec![]),
            "{format:#x}"
        );
        assert_eq!(samples(&mut context, format), several);
    }
    for format in none.into_iter().chain(halves) {
        let told = of(&mut context, &gpu, format);
        assert_eq!(told, (false, vec![gl::INVALID_ENUM]), "{format:#x}");
        // What is drawn to may be of the first two.
        let is_drawn_to = matches!(format, gl::RGB | gl::RGBA);
        let wanted = if is_drawn_to { &single } else { &enumerator };
        assert_eq!(samples(&mut context, format), *wanted);
    }
    context.enable_extension("EXT_color_buffer_half_float");
    told(&mut context, &gpu);
    for format in halves {
        assert_eq!(
            of(&mut context, &gpu, format),
            (true, vec![]),
            "{format:#x}"
        );
        assert_eq!(samples(&mut context, format), several);
    }
    assert!(!of(&mut context, &gpu, gl::RGB16F).0);

    // One that WebGL 1 has, too, which ANGLE has only of that.
    assert_eq!(samples(&mut context, gl::DEPTH_STENCIL), enumerator);
    assert_eq!(
        of(&mut context, &gpu, gl::DEPTH_STENCIL),
        (true, operation.clone())
    );
    context.plain(Plain::RenderbufferStorage {
        target: STORE,
        internal_format: gl::DEPTH_STENCIL,
        width: 3,
        height: 4,
    });
    let stored = Plain::RenderbufferStorage {
        target: STORE,
        internal_format: gl::DEPTH24_STENCIL8,
        width: 3,
        height: 4,
    };
    assert_eq!(told(&mut context, &gpu), fine(&stored.into()));

    // What else may be asked for: nothing.
    for (format, name) in [
        (gl::R8, gl::RENDERBUFFER_SAMPLES),
        (gl::R8, 0x9380),
        (gl::R8I, 0x9380),
    ] {
        let told = context.internal_format_parameter(STORE, format, name);
        assert_eq!(
            (told, errors(&mut context)),
            (Parameter::None, vec![gl::INVALID_ENUM])
        );
    }
    let told = context.internal_format_parameter(gl::TEXTURE_2D, gl::R8, gl::SAMPLES);
    assert_eq!(
        (told, errors(&mut context)),
        (Parameter::None, vec![gl::INVALID_ENUM])
    );
    let told = context.renderbuffer_parameter(STORE, gl::RENDERBUFFER_SAMPLES);
    assert_eq!(told, Parameter::Number(8));
    context.bind_renderbuffer(STORE, None);
    assert_eq!(of(&mut context, &gpu, gl::R8), (false, operation));
    gpu.process().loss = Some(Loss::Gpu);
    context.is_lost_now();
    gpu.process().asked.clear();
    assert_eq!(errors(&mut context), [gl::CONTEXT_LOST_WEBGL]);
    assert_eq!(
        samples(&mut context, gl::R8I),
        (Parameter::None, vec![], false)
    );
}

/// WebGL 1 has none of these, though its extension has the first.
#[test]
fn a_renderbuffer_of_webgl_1_has_no_samples_to_tell() {
    let (mut context, _gpu) = context();
    let its = context.create_renderbuffer();
    context.bind_renderbuffer(STORE, Some(&its));
    let told = context.renderbuffer_parameter(STORE, gl::RENDERBUFFER_SAMPLES);
    assert_eq!(
        (told, errors(&mut context)),
        (Parameter::None, vec![gl::INVALID_ENUM])
    );
}

#[test]
fn what_is_needed_no_more() {
    let (mut context, gpu, _its) = bound();
    let two = [AT, gl::DEPTH_ATTACHMENT];
    for area in [None, Some([1, -2, 3, 4])] {
        for target in [BOTH, DRAW, READ] {
            context.invalidate_framebuffer(target, &two, area);
            let command = Command::InvalidateFramebuffer {
                target,
                attachments: attachments(&two),
                area,
            };
            assert_eq!(told(&mut context, &gpu), fine(&command));
        }
        context.invalidate_framebuffer(STORE, &two, area);
        assert_eq!(told(&mut context, &gpu), wrong(gl::INVALID_ENUM));
    }
}

#[test]
fn what_a_buffer_is_filled_with() {
    let (mut context, gpu) = context_2();
    let command = |buffer, index, values| {
        fine(&Command::ClearBuffer {
            buffer,
            index,
            values,
        })
    };
    let floats = [0.5, 1.5, 2.5, 3.5, 4.5];
    context.clear_buffer(gl::COLOR, 3, &floats, ClearValues::Floats);
    let wanted = ClearValues::Floats([0.5, 1.5, 2.5, 3.5]);
    assert_eq!(told(&mut context, &gpu), command(gl::COLOR, 3, wanted));
    context.clear_buffer(gl::DEPTH, 0, &floats[1..], ClearValues::Floats);
    let wanted = ClearValues::Floats([1.5, 0.0, 0.0, 0.0]);
    assert_eq!(told(&mut context, &gpu), command(gl::DEPTH, 0, wanted));
    context.clear_buffer(gl::STENCIL, -1, &[-7], ClearValues::Integers);
    let wanted = ClearValues::Integers([-7, 0, 0, 0]);
    assert_eq!(told(&mut context, &gpu), command(gl::STENCIL, -1, wanted));
    context.clear_buffer(gl::COLOR, 0, &[1, 2, 3, u32::MAX], ClearValues::Unsigned);
    let wanted = ClearValues::Unsigned([1, 2, 3, u32::MAX]);
    assert_eq!(told(&mut context, &gpu), command(gl::COLOR, 0, wanted));
    for (buffer, count, error) in [
        (gl::COLOR, 3, gl::INVALID_VALUE),
        (gl::DEPTH, 0, gl::INVALID_VALUE),
        (gl::STENCIL, 0, gl::INVALID_VALUE),
        (gl::DEPTH_STENCIL, 4, gl::INVALID_ENUM),
        (AT, 4, gl::INVALID_ENUM),
    ] {
        context.clear_buffer(buffer, 0, &floats[..count], ClearValues::Floats);
        assert_eq!(told(&mut context, &gpu), wrong(error));
    }
}

/// Between them, and before the first, the array stays as it is.
#[test]
fn rows_are_read_to_where_the_page_has_them() {
    let (mut context, gpu) = context_2();
    gpu.process().drawn = Some([2, 3]);
    for (name, value) in [
        (gl::PACK_ALIGNMENT, 1),
        (gl::PACK_ROW_LENGTH, 5),
        (gl::PACK_SKIP_PIXELS, 2),
        (gl::PACK_SKIP_ROWS, 1),
    ] {
        context.pixel_store(name, value);
        assert_eq!(context.parameter(name), Parameter::Number(value));
        context.pixel_store(name, -1);
        assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
        assert_eq!(context.parameter(name), Parameter::Number(value));
    }
    // Three across, of which one is outside, from the third byte on.
    let of = Area {
        format: gl::RG,
        ..area(0, 1, 3, 2)
    };
    let stride = 5 * 2;
    let first = stride + 2 * 2;
    let len = first + stride + 3 * 2;
    let to = |len| Some((ArrayKind::Uint8, 3..3 + len));
    let read = context.read_pixels(of, to(len));
    assert_eq!(errors(&mut context), NONE);
    let mut wanted = vec![0x77; 60];
    for row in 0..2 {
        for (at, byte) in [(0, 0), (0, 1), (1, 0), (1, 1)].into_iter().enumerate() {
            wanted[3 + first + row * stride + at] = pixel(byte.0, row as i32 + 1, byte.1);
        }
    }
    assert_eq!(array(&read, 60), wanted);
    assert!(context.read_pixels(of, to(len - 1)).is_empty());
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    // More of a row is meant than it has.
    context.pixel_store(gl::PACK_SKIP_PIXELS, 3);
    assert!(context.read_pixels(of, to(60)).is_empty());
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    // What textures are filled from has its own.
    assert_eq!(
        context.parameter(gl::UNPACK_SKIP_PIXELS),
        Parameter::Number(0)
    );
}

#[test]
fn pixels_are_read_to_a_buffer() {
    let (mut context, gpu) = context_2();
    let of = area(-3, 2, 70_000, 5);
    let offset = |context: &mut Context, offset| {
        context.read_pixels_to_buffer(of, offset);
        told(context, &gpu)
    };
    assert_eq!(offset(&mut context, 0), wrong(gl::INVALID_OPERATION));
    let buffer = context.create_buffer();
    assert!(context.bind_buffer(gl::PIXEL_PACK_BUFFER, Some(&buffer)));
    context.pixel_store(gl::PACK_ROW_LENGTH, 9);
    context.pixel_store(gl::PACK_SKIP_ROWS, 2);
    told(&mut context, &gpu);
    // Of what else it is, ANGLE knows whether it is right.
    let wanted = |offset| {
        fine(&Command::ReadPixelsToBuffer {
            x: -3,
            y: 2,
            width: 70_000,
            height: 5,
            format: gl::RGBA,
            kind: gl::UNSIGNED_BYTE,
            offset,
            params: PixelStoreParams {
                alignment: 4,
                row_length: 9,
                image_height: 0,
                skip_pixels: 0,
                skip_rows: 2,
                skip_images: 0,
            },
        })
    };
    let last = i32::MAX.cast_unsigned();
    assert_eq!(offset(&mut context, 5), wanted(5));
    assert_eq!(offset(&mut context, last.into()), wanted(last));
    assert_eq!(offset(&mut context, -1), wrong(gl::INVALID_VALUE));
    let beyond = i64::from(last) + 1;
    assert_eq!(offset(&mut context, beyond), wrong(gl::INVALID_OPERATION));
    let depths = Area {
        format: gl::DEPTH_COMPONENT,
        ..of
    };
    context.read_pixels_to_buffer(depths, 0);
    assert_eq!(told(&mut context, &gpu), wrong(gl::INVALID_ENUM));
    assert!(gpu.process().asked.is_empty());
    gpu.process().loss = Some(Loss::Gpu);
    context.is_lost_now();
    assert_eq!(errors(&mut context), [gl::CONTEXT_LOST_WEBGL]);
    assert_eq!(offset(&mut context, -1), (vec![], vec![]));
}

/// Which formats go with which types, in which array.
#[test]
fn pixels_of_webgl_2s_formats_are_read() {
    use ArrayKind as A;
    let (mut context, gpu) = context_2();
    gpu.process().drawn = Some([1, 1]);
    let mut read = |format, kind, array, len| {
        let of = Area {
            format,
            kind,
            ..area(0, 0, 1, 1)
        };
        let read = context.read_pixels(of, Some((array, 0..len)));
        assert!(read.len() <= 1);
        let len = read.first().map(|read| {
            let mut rows = read.rows();
            rows.next().unwrap().1.len()
        });
        (len, errors(&mut context))
    };
    let half = gl::HALF_FLOAT;
    for (format, kind, array, len) in [
        (gl::RED, gl::UNSIGNED_BYTE, A::Uint8, 1),
        (gl::RED, gl::BYTE, A::Int8, 1),
        (gl::RG, half, A::Uint16, 4),
        (gl::RGB, gl::FLOAT, A::Float32, 12),
        (gl::RED_INTEGER, gl::INT, A::Int32, 4),
        (gl::RG_INTEGER, gl::UNSIGNED_SHORT, A::Uint16, 4),
        (gl::RGB_INTEGER, gl::SHORT, A::Int16, 6),
        (gl::RGBA_INTEGER, gl::UNSIGNED_INT, A::Uint32, 16),
        (gl::RGBA, gl::UNSIGNED_INT_2_10_10_10_REV, A::Uint32, 4),
        (gl::RGB, gl::UNSIGNED_INT_10F_11F_11F_REV, A::Uint32, 4),
        (gl::RGB, gl::UNSIGNED_INT_5_9_9_9_REV, A::Uint32, 4),
        (gl::LUMINANCE, gl::UNSIGNED_BYTE, A::Uint8Clamped, 1),
        (gl::LUMINANCE_ALPHA, gl::UNSIGNED_BYTE, A::Uint8, 2),
        (gl::ALPHA, gl::UNSIGNED_BYTE, A::Uint8, 1),
    ] {
        let told = read(format, kind, array, len);
        assert_eq!(told, (Some(len), vec![]), "{format:#x} {kind:#x}");
        let short = read(format, kind, array, len - 1);
        assert_eq!(short, (None, vec![gl::INVALID_OPERATION]));
        let other = read(format, kind, A::Other, 99);
        assert_eq!(other, (None, vec![gl::INVALID_OPERATION]));
    }
    for (format, kind) in [
        (gl::DEPTH_COMPONENT, gl::UNSIGNED_INT),
        (gl::DEPTH_STENCIL, gl::UNSIGNED_INT_24_8),
        (gl::SRGB, gl::UNSIGNED_BYTE),
        (gl::RGBA, gl::UNSIGNED_INT_24_8),
        (gl::RGBA, gl::FLOAT_32_UNSIGNED_INT_24_8_REV),
        (gl::RGBA, gl::HALF_FLOAT_OES),
        (0, gl::UNSIGNED_BYTE),
    ] {
        let told = read(format, kind, A::Uint32, 99);
        assert_eq!(
            told,
            (None, vec![gl::INVALID_ENUM]),
            "{format:#x} {kind:#x}"
        );
    }
    // That goes with none of them.
    let told = read(gl::RGBA, gl::UNSIGNED_SHORT, A::Uint16, 99);
    assert_eq!(told, (None, vec![gl::INVALID_OPERATION]));
}

#[test]
fn which_colors_are_read_is_asked_for() {
    let (mut context, gpu) = context_2();
    gpu.process().integers = vec![gl::BACK.cast_signed()];
    assert_eq!(
        context.parameter(gl::READ_BUFFER),
        Parameter::Enum(gl::BACK)
    );
    let (mut context, _gpu) = super::context();
    for name in [gl::READ_BUFFER, gl::PACK_ROW_LENGTH, gl::PACK_SKIP_PIXELS] {
        assert_eq!(context.parameter(name), Parameter::None);
        assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
        context.pixel_store(name, 1);
        assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    }
}
