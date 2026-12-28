//! Of what a page draws to instead of its canvas, and of what it reads.

use super::*;
use crate::object::{Framebuffer, Renderbuffer};

const AT: u32 = gl::COLOR_ATTACHMENT0;
const TARGET: u32 = gl::FRAMEBUFFER;
const STORE: u32 = gl::RENDERBUFFER;

/// A context that draws to a framebuffer, of which the GPU process was told.
fn bound() -> (Context, Fake, Framebuffer) {
    let (mut context, gpu) = context();
    let framebuffer = context.create_framebuffer();
    assert!(context.bind_framebuffer(TARGET, Some(&framebuffer)));
    context.send();
    gpu.told();
    (context, gpu, framebuffer)
}

/// One that was bound, and isn't.
fn renderbuffer(context: &mut Context) -> Renderbuffer {
    let renderbuffer = context.create_renderbuffer();
    assert!(context.bind_renderbuffer(STORE, Some(&renderbuffer)));
    assert!(context.bind_renderbuffer(STORE, None));
    renderbuffer
}

#[test]
fn a_page_draws_to_its_canvas_or_to_what_it_bound() {
    let (mut context, gpu) = context();
    let framebuffer = context.create_framebuffer();
    assert!(!context.is_framebuffer(&framebuffer) && context.draws_on_canvas());
    for wrong in [gl::READ_FRAMEBUFFER, gl::DRAW_FRAMEBUFFER, STORE] {
        assert!(!context.bind_framebuffer(wrong, Some(&framebuffer)));
        assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    }
    assert!(!context.is_framebuffer(&framebuffer) && context.draws_on_canvas());
    assert!(context.bind_framebuffer(TARGET, Some(&framebuffer)));
    assert!(context.is_framebuffer(&framebuffer) && !context.draws_on_canvas());
    assert!(context.bind_framebuffer(TARGET, None));
    assert!(context.draws_on_canvas());
    context.bind_framebuffer(TARGET, Some(&framebuffer));
    let other = context.create_framebuffer();
    assert!(context.delete_framebuffer(&other));
    assert!(!context.draws_on_canvas(), "the one that is bound stays");
    assert!(context.delete_framebuffer(&framebuffer) && framebuffer.is_deleted());
    assert!(context.draws_on_canvas());
    assert!(!context.is_framebuffer(&framebuffer));
    assert!(!context.delete_framebuffer(&framebuffer));
    assert!(!context.bind_framebuffer(TARGET, Some(&framebuffer)));
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    context.send();
    let bind = |id| format!("BindFramebuffer {{ target: {TARGET}, framebuffer: {id} }}");
    let told = [
        "CreateFramebuffer { framebuffer: FramebufferId(1) }".to_owned(),
        bind("Some(FramebufferId(1))"),
        bind("None"),
        bind("Some(FramebufferId(1))"),
        "CreateFramebuffer { framebuffer: FramebufferId(2) }".to_owned(),
        "DeleteFramebuffer { framebuffer: FramebufferId(2) }".to_owned(),
        "DeleteFramebuffer { framebuffer: FramebufferId(1) }".to_owned(),
    ];
    assert_eq!(gpu.told(), told);
}

#[test]
fn a_framebuffer_has_textures_and_renderbuffers() {
    let (mut context, gpu, _its) = bound();
    let its = renderbuffer(&mut context);
    let new = context.create_renderbuffer();
    let (flat, cube) = (context.create_texture(), context.create_texture());
    context.bind_texture(gl::TEXTURE_2D, Some(&flat));
    context.bind_texture(gl::TEXTURE_CUBE_MAP, Some(&cube));
    context.send();
    gpu.told();

    let mut store = |target, at, of, renderbuffer| {
        let is_attached = context.framebuffer_renderbuffer(target, at, of, renderbuffer);
        (is_attached, errors(&mut context))
    };
    let enumerator = (false, vec![gl::INVALID_ENUM]);
    let operation = (false, vec![gl::INVALID_OPERATION]);
    let fine = (true, vec![]);
    for at in [
        AT,
        gl::DEPTH_ATTACHMENT,
        gl::STENCIL_ATTACHMENT,
        gl::DEPTH_STENCIL_ATTACHMENT,
    ] {
        assert_eq!(store(TARGET, at, STORE, Some(&its)), fine);
    }
    assert_eq!(store(TARGET, AT, STORE, None), fine);
    assert_eq!(
        store(gl::READ_FRAMEBUFFER, AT, STORE, Some(&its)),
        enumerator
    );
    assert_eq!(store(TARGET, AT + 1, STORE, Some(&its)), enumerator);
    assert_eq!(store(TARGET, AT, TARGET, Some(&its)), enumerator);
    assert_eq!(
        store(TARGET, AT, STORE, Some(&new)),
        operation,
        "never bound"
    );

    let mut draw = |target, at, of, texture, level| {
        let is_attached = context.framebuffer_texture_2d(target, at, of, texture, level);
        (is_attached, errors(&mut context))
    };
    let face = gl::TEXTURE_CUBE_MAP_NEGATIVE_Z;
    assert_eq!(draw(TARGET, AT, gl::TEXTURE_2D, Some(&flat), 0), fine);
    assert_eq!(draw(TARGET, AT, face, Some(&cube), 0), fine);
    // What it would be of doesn't matter.
    assert_eq!(draw(TARGET, AT, 0, None, 9), fine);
    assert_eq!(
        draw(gl::READ_FRAMEBUFFER, AT, face, Some(&cube), 0),
        enumerator
    );
    assert_eq!(draw(TARGET, AT + 1, face, Some(&cube), 0), enumerator);
    for wrong in [gl::TEXTURE_CUBE_MAP, face + 1, 0] {
        assert_eq!(draw(TARGET, AT, wrong, Some(&cube), 0), enumerator);
    }
    assert_eq!(draw(TARGET, AT, face, Some(&flat), 0), operation);
    assert_eq!(draw(TARGET, AT, gl::TEXTURE_2D, Some(&cube), 0), operation);
    let level = draw(TARGET, AT, gl::TEXTURE_2D, Some(&flat), 1);
    assert_eq!(level, (false, vec![gl::INVALID_VALUE]));
    context.send();
    let stored = |at: u32, id: &str| {
        format!(
            "FramebufferRenderbuffer {{ target: {TARGET}, attachment: {at}, renderbuffer: {id} }}"
        )
    };
    let drawn = |of: u32, id: &str| {
        format!(
            "FramebufferTexture2D {{ target: {TARGET}, attachment: {AT}, texture_target: {of}, texture: {id}, level: 0 }}"
        )
    };
    let id = "Some(RenderbufferId(2))";
    let told = [
        stored(AT, id),
        stored(gl::DEPTH_ATTACHMENT, id),
        stored(gl::STENCIL_ATTACHMENT, id),
        stored(gl::DEPTH_STENCIL_ATTACHMENT, id),
        stored(AT, "None"),
        drawn(gl::TEXTURE_2D, "Some(TextureId(4))"),
        drawn(face, "Some(TextureId(5))"),
        drawn(gl::TEXTURE_2D, "None"),
    ];
    assert_eq!(gpu.told(), told);

    // The canvas has what it has.
    context.bind_framebuffer(TARGET, None);
    assert!(!context.framebuffer_renderbuffer(TARGET, AT, STORE, Some(&its)));
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    assert!(!context.framebuffer_texture_2d(TARGET, AT, gl::TEXTURE_2D, None, 0));
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    assert!(!context.may_ask_of_attachment(TARGET, AT));
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);

    let (mut other, _, _) = bound();
    assert!(!other.framebuffer_renderbuffer(TARGET, AT, STORE, Some(&its)));
    assert!(!other.framebuffer_texture_2d(TARGET, AT, gl::TEXTURE_2D, Some(&flat), 0));
    assert_eq!(errors(&mut other), [gl::INVALID_OPERATION]);
}

#[test]
fn a_page_is_told_what_a_framebuffer_has() {
    let (mut context, gpu, _its) = bound();
    assert!(context.may_ask_of_attachment(TARGET, AT));
    assert!(!context.may_ask_of_attachment(gl::READ_FRAMEBUFFER, AT));
    assert!(!context.may_ask_of_attachment(TARGET, 0));
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    let kind = gl::FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE;
    for (attached, wanted) in [
        (Attached::Nothing, gl::NONE),
        (Attached::Texture, gl::TEXTURE),
        (Attached::Renderbuffer, gl::RENDERBUFFER),
    ] {
        let told = context.attachment_parameter(TARGET, AT, kind, attached);
        assert_eq!(told, Parameter::Enum(wanted));
    }
    assert!(gpu.process().asked.is_empty());
    gpu.process().integers = vec![3];
    let name = gl::FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE;
    let told = context.attachment_parameter(TARGET, AT, name, Attached::Texture);
    assert_eq!(told, Parameter::Number(3));
    let level = gl::FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL;
    let told = context.attachment_parameter(TARGET, AT, level, Attached::Texture);
    assert_eq!(told, Parameter::Number(3));
    let asked = [name, level].map(|name| {
        let which = Numbers::OfAttachment {
            target: TARGET,
            attachment: AT,
            name,
        };
        format!("Integers({which:?})")
    });
    assert_eq!(gpu.process().asked, asked);
    for (name, attached) in [
        (level, Attached::Nothing),
        (level, Attached::Renderbuffer),
        (gl::FRAMEBUFFER_ATTACHMENT_OBJECT_NAME, Attached::Nothing),
        // WebGL 2 has these.
        (gl::FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING, Attached::Texture),
        (gl::FRAMEBUFFER_ATTACHMENT_TEXTURE_LAYER, Attached::Texture),
        (gl::FRAMEBUFFER_ATTACHMENT_RED_SIZE, Attached::Texture),
    ] {
        let told = context.attachment_parameter(TARGET, AT, name, attached);
        assert_eq!(told, Parameter::None);
        assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    }
    assert_eq!(gpu.process().asked.len(), 2);
}

#[test]
fn whether_a_framebuffer_can_be_drawn_to_is_asked_for() {
    let (mut context, gpu, _its) = bound();
    gpu.process().integers = vec![0x8CD6];
    assert_eq!(context.framebuffer_status(TARGET), 0x8CD6);
    assert_eq!(
        gpu.process().asked,
        ["Integers(StatusOfFramebuffer { target: 36160 })"]
    );
    assert_eq!(context.framebuffer_status(gl::READ_FRAMEBUFFER), 0);
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    context.bind_framebuffer(TARGET, None);
    // The canvas always can.
    assert_eq!(context.framebuffer_status(TARGET), gl::FRAMEBUFFER_COMPLETE);
    assert_eq!(gpu.process().asked.len(), 1);
    gpu.process().loss = Some(Loss::Gpu);
    context.is_lost_now();
    assert_eq!(
        context.framebuffer_status(TARGET),
        gl::FRAMEBUFFER_UNSUPPORTED
    );
}

#[test]
fn a_renderbuffer_is_of_webgls_formats() {
    let (mut context, gpu) = context();
    let its = context.create_renderbuffer();
    assert!(!context.is_renderbuffer(&its));
    assert!(!context.bind_renderbuffer(TARGET, Some(&its)));
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    assert!(!context.is_renderbuffer(&its));
    let store = |context: &mut Context, target, internal_format| {
        context.plain(Plain::RenderbufferStorage {
            target,
            internal_format,
            width: 3,
            height: 4,
        });
        context.send();
        (gpu.told().len(), errors(context))
    };
    context.send();
    gpu.told();
    let width = gl::RENDERBUFFER_WIDTH;
    let none = (0, vec![gl::INVALID_OPERATION]);
    assert_eq!(store(&mut context, STORE, gl::RGBA4), none);
    assert_eq!(
        context.renderbuffer_parameter(STORE, width),
        Parameter::None
    );
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    assert!(context.bind_renderbuffer(STORE, Some(&its)) && context.is_renderbuffer(&its));
    context.send();
    let told = "BindRenderbuffer { renderbuffer: Some(RenderbufferId(1)) }";
    assert_eq!(gpu.told(), [told]);
    for format in [
        gl::RGBA4,
        gl::RGB5_A1,
        gl::RGB565,
        gl::DEPTH_COMPONENT16,
        gl::STENCIL_INDEX8,
        gl::DEPTH_STENCIL,
    ] {
        assert_eq!(store(&mut context, STORE, format), (1, vec![]));
    }
    // It is told as the page has it, also this, which goes by another name in WebGL 2.
    let internal_format = gl::DEPTH_STENCIL;
    context.plain(Plain::RenderbufferStorage {
        target: STORE,
        internal_format,
        width: 3,
        height: 4,
    });
    context.send();
    assert!(gpu.told()[0].contains(&format!("internal_format: {internal_format},")));
    // WebGL 2 has RGBA8 and DEPTH24_STENCIL8, and with this extension R16F.
    context.enable_extension("EXT_color_buffer_half_float");
    context.send();
    gpu.told();
    let wrong = (0, vec![gl::INVALID_ENUM]);
    for format in [
        gl::RGBA8,
        gl::DEPTH24_STENCIL8,
        gl::R8I,
        gl::RGBA,
        gl::R16F,
        gl::RG16F,
    ] {
        assert_eq!(store(&mut context, STORE, format), wrong);
    }
    assert_eq!(store(&mut context, STORE, gl::RGBA16F), (1, vec![]));
    assert_eq!(store(&mut context, TARGET, gl::RGBA4), wrong);

    gpu.process().integers = vec![5];
    for name in width..=gl::RENDERBUFFER_STENCIL_SIZE {
        let wanted = match name {
            gl::RENDERBUFFER_INTERNAL_FORMAT => Parameter::Enum(5),
            0x8D45..=0x8D4F => Parameter::None,
            _ => Parameter::Number(5),
        };
        let is_one = wanted != Parameter::None;
        let told = context.renderbuffer_parameter(STORE, name);
        assert_eq!(told, wanted, "{name:#x}");
        let wrong = (!is_one).then_some(gl::INVALID_ENUM);
        assert_eq!(errors(&mut context), Vec::from_iter(wrong));
        let asked = is_one.then(|| format!("Integers({:?})", Numbers::OfRenderbuffer { name }));
        assert_eq!(gpu.process().asked.pop(), asked);
    }
    assert_eq!(
        context.renderbuffer_parameter(TARGET, width),
        Parameter::None
    );
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);

    let other = renderbuffer(&mut context);
    context.bind_renderbuffer(STORE, Some(&its));
    assert!(context.delete_renderbuffer(&other));
    context.send();
    gpu.told();
    assert_eq!(
        store(&mut context, STORE, gl::RGBA4),
        (1, vec![]),
        "it stays"
    );
    assert!(context.delete_renderbuffer(&its) && !context.delete_renderbuffer(&its));
    assert!(its.is_deleted() && !context.is_renderbuffer(&its));
    context.send();
    gpu.told();
    assert_eq!(store(&mut context, STORE, gl::RGBA4), none);
    assert!(!context.bind_renderbuffer(STORE, Some(&its)));
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
}

/// An array of the page's with what is read written into it, over 0x77.
pub(super) fn array(read: &[ReadBack], len: usize) -> Vec<u8> {
    let mut array = vec![0x77; len];
    for (start, row) in read.iter().flat_map(ReadBack::rows) {
        array[start..][..row.len()].copy_from_slice(row);
    }
    array
}

pub(super) const fn area(x: i32, y: i32, width: i32, height: i32) -> Area {
    Area {
        x,
        y,
        width,
        height,
        format: gl::RGBA,
        kind: gl::UNSIGNED_BYTE,
    }
}

#[test]
fn what_is_read_goes_where_the_page_has_its_rows() {
    let (mut context, gpu) = context();
    gpu.process().drawn = Some([4, 3]);
    // One pixel of a row is outside, and so is one row, on each side.
    let rgb = |x, y, width, height| Area {
        format: gl::RGB,
        ..area(x, y, width, height)
    };
    let its = |x: i32, y: i32| (0..3).map(move |index| pixel(x, y, index));
    let wanted = |x: i32, y: i32, width: i32, height: i32, stride: usize, len: usize| {
        let mut wanted = vec![0x77; len];
        for row in 0..height {
            for column in 0..width {
                let (x, y) = (x + column, y + row);
                if (0..4).contains(&x) && (0..3).contains(&y) {
                    let start = row as usize * stride + column as usize * 3;
                    wanted[start..start + 3].copy_from_slice(&Vec::from_iter(its(x, y)));
                }
            }
        }
        wanted
    };
    for (alignment, stride) in [(4, 8), (1, 6), (8, 8)] {
        context.pixel_store(gl::PACK_ALIGNMENT, alignment);
        for (x, y) in [
            (1, 0),
            (-1, -1),
            (3, 2),
            (0, 1),
            (-2, 0),
            (4, 0),
            (0, 3),
            (-9, -9),
        ] {
            let len = stride + 6;
            let read = context.read_pixels(rgb(x, y, 2, 2), Some((ArrayKind::Uint8, 0..len)));
            assert_eq!(errors(&mut context), NONE);
            let wanted = wanted(x, y, 2, 2, stride, len + 5);
            assert_eq!(array(&read, len + 5), wanted, "{x} {y} by {alignment}");
        }
    }
    // Far beyond is no error.
    let far = context.read_pixels(
        area(i32::MAX, i32::MIN, 1, 1),
        Some((ArrayKind::Uint8, 0..4)),
    );
    assert_eq!((far, errors(&mut context)), (vec![], vec![]));
    // ANGLE may find something wrong, also with none.
    gpu.process().asked.clear();
    gpu.process().drawn = None;
    for size in [1, 0] {
        let of = area(0, 0, size, size);
        let read = context.read_pixels(of, Some((ArrayKind::Uint8, 0..4)));
        assert!(read.is_empty());
    }
    assert_eq!(gpu.process().asked.len(), 2);
}

#[test]
fn much_is_read_in_pieces() {
    let (mut context, gpu) = context();
    let side = 2048;
    gpu.process().drawn = Some([side, 1030]);
    let len = 2048 * 2048 * 4;
    let read = context.read_pixels(
        area(0, -2, side, side),
        Some((ArrayKind::Uint8Clamped, 0..len)),
    );
    // 1024 rows at a time.
    let asked = |y, height| {
        let which = PixelsOf {
            x: 0,
            y,
            width: side,
            height,
            format: gl::RGBA,
            kind: gl::UNSIGNED_BYTE,
            bytes: u32::try_from(side * height * 4).unwrap(),
        };
        format!("{:?}", Question::Pixels(which))
    };
    assert_eq!(gpu.process().asked, [asked(0, 1024), asked(1024, 1022)]);
    let array = array(&read, len);
    let at = |x: i32, y: i32| {
        let start = (y * side + x) as usize * 4;
        <[u8; 4]>::try_from(&array[start..start + 4]).unwrap()
    };
    for y in [0, 1, 1023, 1024, 1029] {
        for x in [0, side - 1] {
            let wanted = [0, 1, 2, 3].map(|index| pixel(x, y, index));
            assert_eq!(at(x, y + 2), wanted, "{x} {y}");
        }
    }
    assert_eq!([at(0, 1), at(0, 1032)], [[0x77; 4]; 2]);

    // No more are asked for once there are none.
    gpu.process().drawn = Some([side, 1000]);
    gpu.process().asked.clear();
    let all = || Some((ArrayKind::Uint8, 0..len));
    assert_eq!(context.read_pixels(area(0, 0, side, side), all()).len(), 1);
    assert_eq!(gpu.process().asked, [asked(0, 1024)]);

    // It is lost between two.
    gpu.process().loss = Some(Loss::Gpu);
    assert!(
        context
            .read_pixels(area(0, 0, side, side), all())
            .is_empty()
    );
    assert!(context.is_lost());
    let asked = gpu.process().asked.len();
    assert!(context.read_pixels(area(0, 0, 1, 1), all()).is_empty());
    assert_eq!(gpu.process().asked.len(), asked);
}

#[test]
fn an_array_that_pixels_dont_go_into() {
    let (mut context, gpu) = context();
    gpu.process().drawn = Some([4, 4]);
    let mut read = |of: Area, array| {
        let read = context.read_pixels(of, array);
        let errors = errors(&mut context);
        assert!(errors.is_empty() || read.is_empty());
        errors
    };
    let bytes = |len| Some((ArrayKind::Uint8, 0..len));
    let one = area(0, 0, 1, 1);
    assert_eq!(read(one, bytes(4)), NONE);
    assert_eq!(read(one, bytes(3)), [gl::INVALID_OPERATION]);
    assert_eq!(read(area(0, 0, 2, 2), bytes(15)), [gl::INVALID_OPERATION]);
    // It has to have room for what is outside, too.
    assert_eq!(read(area(-1, 0, 2, 2), bytes(15)), [gl::INVALID_OPERATION]);
    assert_eq!(read(one, None), [gl::INVALID_VALUE]);
    for array in [ArrayKind::Uint16, ArrayKind::Other] {
        assert_eq!(read(one, Some((array, 0..9))), [gl::INVALID_OPERATION]);
    }
    assert_eq!(read(area(0, 0, -1, 1), bytes(9)), [gl::INVALID_VALUE]);
    assert_eq!(read(area(0, 0, 1, -1), bytes(9)), [gl::INVALID_VALUE]);
    assert_eq!(read(area(0, 0, 0, 0), bytes(0)), NONE);
    let wrong = |format, kind| Area {
        format,
        kind,
        ..one
    };
    for (format, kind, error) in [
        (gl::LUMINANCE, gl::UNSIGNED_BYTE, gl::INVALID_ENUM),
        (gl::RGBA, gl::FLOAT, gl::INVALID_ENUM),
        (gl::ALPHA, gl::UNSIGNED_SHORT_5_6_5, gl::INVALID_OPERATION),
    ] {
        assert_eq!(read(wrong(format, kind), bytes(9)), [error]);
    }
    let short = wrong(gl::RGB, gl::UNSIGNED_SHORT_5_6_5);
    assert_eq!(read(short, Some((ArrayKind::Uint16, 0..2))), NONE);
    assert_eq!(read(wrong(gl::ALPHA, gl::UNSIGNED_BYTE), bytes(1)), NONE);
}

/// The canvas is read whatever the page draws to, the top row first.
#[test]
fn what_is_on_the_canvas_is_read() {
    let (mut context, gpu, _its) = bound();
    let size = [CANVAS.width, CANVAS.height].map(u32::cast_signed);
    gpu.process().drawn = Some(size);
    let read = context.read_canvas().unwrap();
    assert_eq!(read.len(), 300 * 150 * 4);
    for (at, [x, y]) in [
        (0, [0, 149]),
        (299, [299, 149]),
        (300, [0, 148]),
        (149 * 300, [0, 0]),
    ] {
        let wanted = [0, 1, 2, 3].map(|index| pixel(x, y, index));
        assert_eq!(read[at * 4..][..4], wanted, "{x} {y}");
    }
    let asked = gpu.process().asked.clone();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].starts_with("CanvasPixels("), "{asked:?}");
    context.send();
    assert_eq!(gpu.told(), [""; 0]);
    assert!(!context.draws_on_canvas());

    // More than what is read at a time.
    context.resize(Size::new(2048, 1025));
    gpu.process().drawn = Some([2048, 1025]);
    gpu.process().asked.clear();
    let read = context.read_canvas().unwrap();
    let asked = gpu.process().asked.clone();
    assert_eq!(asked.len(), 2);
    assert!(
        asked[0].contains("y: 0, width: 2048, height: 1024"),
        "{asked:?}"
    );
    assert!(
        asked[1].contains("y: 1024, width: 2048, height: 1,"),
        "{asked:?}"
    );
    for (row, y) in [(0, 1024), (1, 1023), (1024, 0)] {
        let wanted = [0, 1, 2, 3].map(|index| pixel(5, y, index));
        assert_eq!(read[(row * 2048 + 5) * 4..][..4], wanted, "{y}");
    }

    gpu.process().loss = Some(Loss::Gpu);
    assert_eq!(context.read_canvas(), None);
    assert!(context.is_lost());
    assert_eq!(context.read_canvas(), None);
}
