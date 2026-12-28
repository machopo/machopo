//! Of textures, and how the pixels of a page's arrays go into them.

use super::*;
use crate::object::Texture;

const FLAT: u32 = gl::TEXTURE_2D;
const CUBE: u32 = gl::TEXTURE_CUBE_MAP;
const FACE: u32 = gl::TEXTURE_CUBE_MAP_POSITIVE_X;
const RGBA: i32 = gl::RGBA as i32;

/// A context with a texture bound to `TEXTURE_2D`, of which the GPU process was told.
fn bound() -> (Context, Fake, Texture) {
    let (mut context, gpu) = context();
    let texture = context.create_texture();
    assert!(context.bind_texture(FLAT, Some(&texture)));
    context.send();
    gpu.told();
    (context, gpu, texture)
}

fn image(width: i32, height: i32, format: u32, kind: u32) -> Image {
    Image {
        place: flat(FLAT, 0, width, height),
        format,
        kind,
    }
}

#[test]
fn a_texture_is_of_the_target_that_it_was_bound_to_first() {
    let (mut context, gpu) = context();
    let texture = context.create_texture();
    assert!(!context.is_texture(&texture));
    assert!(!context.bind_texture(FACE, Some(&texture)));
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    assert!(!context.is_texture(&texture));
    assert!(context.bind_texture(CUBE, Some(&texture)));
    assert!(context.is_texture(&texture));
    assert!(!context.bind_texture(FLAT, Some(&texture)));
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    assert!(context.bind_texture(CUBE, None));
    context.send();
    let of = |texture: &str| format!("BindTexture {{ target: {CUBE}, texture: {texture} }}");
    let told = [
        "CreateTexture { texture: TextureId(1) }".to_owned(),
        of("Some(TextureId(1))"),
        of("None"),
    ];
    assert_eq!(gpu.told(), told);

    let (mut other, _) = super::context();
    assert!(!other.bind_texture(CUBE, Some(&texture)));
    assert!(!other.delete_texture(&texture) && !other.is_texture(&texture));
    assert_eq!(errors(&mut other), [gl::INVALID_OPERATION]);
}

/// Each unit has textures of its own, and a page changes those of one.
#[test]
fn what_is_changed_is_bound_in_the_active_unit() {
    let (mut context, gpu, texture) = bound();
    let unit = |unit| Plain::ActiveTexture { unit };
    let mipmap = |target| Plain::GenerateMipmap { target };
    assert_eq!(
        context.parameter(gl::ACTIVE_TEXTURE),
        Parameter::Enum(gl::TEXTURE0)
    );
    context.plain(mipmap(FLAT));
    assert_eq!(errors(&mut context), NONE);
    // It has no cube, nor has another unit anything.
    context.plain(mipmap(CUBE));
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    context.plain(unit(gl::TEXTURE0 + 7));
    assert_eq!(context.active_unit(), 7);
    context.plain(mipmap(FLAT));
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    for beyond in [gl::TEXTURE0 + 8, gl::TEXTURE0 - 1, 0] {
        context.plain(unit(beyond));
        assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    }
    assert_eq!(context.active_unit(), 7);
    assert_eq!(
        context.parameter(gl::ACTIVE_TEXTURE),
        Parameter::Enum(gl::TEXTURE0 + 7)
    );
    assert!(gpu.process().asked.is_empty());
    let cube = context.create_texture();
    context.bind_texture(CUBE, Some(&cube));
    context.bind_texture(FLAT, Some(&texture));
    context.plain(mipmap(CUBE));
    context.plain(mipmap(FLAT));
    context.plain(mipmap(FACE));
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    context.send();
    let told = gpu.told();
    let changed = told.iter().filter(|told| !told.contains("Bind"));
    let changed: Vec<_> = changed.map(String::as_str).collect();
    let cubes = format!("Plain(GenerateMipmap {{ target: {CUBE} }})");
    let flats = format!("Plain(GenerateMipmap {{ target: {FLAT} }})");
    let active = format!("Plain(ActiveTexture {{ unit: {} }})", gl::TEXTURE0 + 7);
    let created = "CreateTexture { texture: TextureId(2) }";
    assert_eq!(changed, [&flats, &active, created, &cubes, &flats]);

    // One that is deleted is in no unit any more.
    assert!(context.delete_texture(&texture) && !context.delete_texture(&texture));
    assert!(texture.is_deleted() && !context.is_texture(&texture));
    for at in [gl::TEXTURE0 + 7, gl::TEXTURE0] {
        context.plain(unit(at));
        context.plain(mipmap(FLAT));
        assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    }
    assert!(!context.bind_texture(FLAT, Some(&texture)));
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    context.plain(unit(gl::TEXTURE0 + 7));
    context.plain(mipmap(CUBE));
    assert_eq!(errors(&mut context), NONE, "the other stays");
}

#[test]
fn a_texture_has_parameters_of_webgls() {
    // ANGLE has it.
    const MAX_ANISOTROPY: u32 = 0x84FE;
    let (mut context, gpu, _its) = bound();
    let set = |context: &mut Context, target, name| {
        let value = 1;
        context.plain(Plain::TexParameteri {
            target,
            name,
            value,
        });
        let value = 1.0;
        context.plain(Plain::TexParameterf {
            target,
            name,
            value,
        });
        context.send();
        (gpu.told().len(), errors(context))
    };
    gpu.process().integers = vec![0x2601];
    for name in [
        gl::TEXTURE_MAG_FILTER,
        gl::TEXTURE_MIN_FILTER,
        gl::TEXTURE_WRAP_S,
        gl::TEXTURE_WRAP_T,
    ] {
        assert_eq!(set(&mut context, FLAT, name), (2, vec![]));
        assert_eq!(context.tex_parameter(FLAT, name), Parameter::Enum(0x2601));
        let target = FLAT;
        let asked = format!("Integers({:?})", Numbers::OfTexture { target, name });
        assert_eq!(gpu.process().asked.pop(), Some(asked));
    }
    let name = MAX_ANISOTROPY;
    assert_eq!(set(&mut context, FLAT, name), (0, vec![gl::INVALID_ENUM]));
    assert_eq!(context.tex_parameter(FLAT, name), Parameter::None);
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    let name = gl::TEXTURE_WRAP_S;
    let none = (0, vec![gl::INVALID_OPERATION]);
    assert_eq!(set(&mut context, CUBE, name), none);
    assert_eq!(context.tex_parameter(CUBE, name), Parameter::None);
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    assert!(gpu.process().asked.is_empty());
}

#[test]
fn how_a_page_has_its_pixels_is_kept_here() {
    let (mut context, gpu) = context();
    let number = Parameter::Number;
    let all = [
        (gl::PACK_ALIGNMENT, number(4), 8, number(8)),
        (gl::UNPACK_ALIGNMENT, number(4), 1, number(1)),
        (
            gl::UNPACK_FLIP_Y_WEBGL,
            Parameter::Bool(false),
            5,
            Parameter::Bool(true),
        ),
        (
            gl::UNPACK_PREMULTIPLY_ALPHA_WEBGL,
            Parameter::Bool(false),
            -1,
            Parameter::Bool(true),
        ),
        (
            gl::UNPACK_COLORSPACE_CONVERSION_WEBGL,
            Parameter::Enum(gl::BROWSER_DEFAULT_WEBGL),
            0,
            Parameter::Enum(gl::NONE),
        ),
    ];
    for (name, before, value, after) in all.clone() {
        assert_eq!(context.parameter(name), before);
        context.pixel_store(name, value);
        assert_eq!(context.parameter(name), after, "{name:#x}");
    }
    assert_eq!(errors(&mut context), NONE);
    for name in [gl::PACK_ALIGNMENT, gl::UNPACK_ALIGNMENT] {
        for wrong in [0, 3, 16, -4] {
            context.pixel_store(name, wrong);
            assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
        }
    }
    context.pixel_store(gl::UNPACK_COLORSPACE_CONVERSION_WEBGL, 1);
    assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
    // It is WebGL 2's.
    context.pixel_store(0x0CF2, 1);
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    for (name, _, _, after) in all {
        assert_eq!(context.parameter(name), after, "{name:#x}");
    }
    context.pixel_store(gl::UNPACK_FLIP_Y_WEBGL, 0);
    assert_eq!(
        context.parameter(gl::UNPACK_FLIP_Y_WEBGL),
        Parameter::Bool(false)
    );
    context.send();
    assert!(gpu.told().is_empty() && gpu.process().asked.is_empty());
}

/// Which formats there are, how their pixels are, and in which arrays.
#[test]
fn pixels_are_of_the_format_that_they_say() {
    let (mut context, gpu, _its) = bound();
    let bytes = [0; 64];
    let mut upload = |internal, format, kind, array, len| {
        let pixels = Some((array, &bytes[..len]));
        context.tex_image(
            image(1, 1, format, kind),
            to_all(internal as i32),
            in_array(pixels),
        );
        let of_all = errors(&mut context);
        context.tex_image(image(1, 1, format, kind), from(0, 0), in_array(pixels));
        context.send();
        (of_all, errors(&mut context), gpu.told().len())
    };
    let fine = (vec![], vec![], 2);
    let wrong = |error| (vec![error], vec![error], 0);
    let byte = gl::UNSIGNED_BYTE;
    let shorts = [
        gl::UNSIGNED_SHORT_4_4_4_4,
        gl::UNSIGNED_SHORT_5_5_5_1,
        gl::UNSIGNED_SHORT_5_6_5,
    ];
    for (format, len, short) in [
        (gl::ALPHA, 1, [false; 3]),
        (gl::LUMINANCE, 1, [false; 3]),
        (gl::LUMINANCE_ALPHA, 2, [false; 3]),
        (gl::RGB, 3, [false, false, true]),
        (gl::RGBA, 4, [true, true, false]),
    ] {
        for array in [ArrayKind::Uint8, ArrayKind::Uint8Clamped] {
            assert_eq!(upload(format, format, byte, array, len), fine);
            let short = upload(format, format, byte, array, len - 1);
            assert_eq!(short, wrong(gl::INVALID_OPERATION), "{format:#x}");
        }
        for array in [ArrayKind::Uint16, ArrayKind::Other] {
            let other = upload(format, format, byte, array, 64);
            assert_eq!(other, wrong(gl::INVALID_OPERATION));
        }
        for (kind, is_one) in shorts.into_iter().zip(short) {
            let its = upload(format, format, kind, ArrayKind::Uint16, 2);
            let of_it = if is_one {
                fine.clone()
            } else {
                wrong(gl::INVALID_OPERATION)
            };
            assert_eq!(its, of_it, "{format:#x} {kind:#x}");
            let other = upload(format, format, kind, ArrayKind::Uint8, 64);
            assert_eq!(other, wrong(gl::INVALID_OPERATION));
        }
    }
    // ANGLE has these.
    let enumerator = wrong(gl::INVALID_ENUM);
    let (float, red) = (gl::FLOAT, 0x1903);
    let array = ArrayKind::Uint8;
    assert_eq!(upload(gl::RGBA, gl::RGBA, float, array, 64), enumerator);
    assert_eq!(upload(gl::RGBA, red, byte, array, 64), enumerator);
    let sized = upload(0x8058, gl::RGBA, byte, array, 64);
    assert_eq!(sized, (vec![gl::INVALID_VALUE], vec![], 1));
}

/// What is wrong before a page's pixels are looked at.
#[test]
fn an_image_is_of_a_texture_that_there_is() {
    let (mut context, gpu, _its) = bound();
    let pixels = Some((ArrayKind::Uint8, &[0; 4][..]));
    for (target, error) in [
        (CUBE, gl::INVALID_ENUM),
        (0, gl::INVALID_ENUM),
        (FACE, gl::INVALID_OPERATION),
        (FACE + 5, gl::INVALID_OPERATION),
        (FACE + 6, gl::INVALID_ENUM),
    ] {
        let of = Image {
            place: flat(target, 0, 1, 1),
            ..image(1, 1, gl::RGBA, gl::UNSIGNED_BYTE)
        };
        context.tex_image(of, to_all(RGBA), in_array(pixels));
        assert_eq!(errors(&mut context), [error], "{target:#x}");
        context.tex_image(of, from(0, 0), in_array(pixels));
        assert_eq!(errors(&mut context), [error], "{target:#x}");
        context.copy_tex_image(flat(target, 0, 1, 1), gl::RGBA, [0, 0], 0);
        assert_eq!(errors(&mut context), [error], "{target:#x}");
        context.copy_tex_sub_image(flat(target, 0, 1, 1), [0, 0, 0], [0, 0]);
        assert_eq!(errors(&mut context), [error], "{target:#x}");
    }
    let of = image(1, 1, gl::RGBA, gl::UNSIGNED_BYTE);
    context.tex_image(of, from(0, 0), in_array(None));
    assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
    for (x, y) in [(-1, 0), (0, -1)] {
        context.tex_image(of, from(x, y), in_array(pixels));
        assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
    }
    context.copy_tex_image(flat(FLAT, 0, 1, 1), 0x8058, [0, 0], 0);
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    context.send();
    assert!(gpu.told().is_empty());

    context.copy_tex_image(flat(FLAT, 1, 4, 5), gl::RGB, [2, 3], 6);
    context.copy_tex_sub_image(flat(FLAT, 1, 6, 7), [2, 3, 0], [4, 5]);
    context.send();
    let told = [
        format!(
            "CopyTexImage2D {{ target: {FLAT}, level: 1, internal_format: {}, x: 2, y: 3, width: 4, height: 5, border: 6 }}",
            gl::RGB
        ),
        format!(
            "CopyTexSubImage {{ target: {FLAT}, level: 1, to: [2, 3, 0], x: 4, y: 5, width: 6, height: 7 }}"
        ),
    ];
    assert_eq!(gpu.told(), told);
}

/// What `texImage2D` and `texSubImage2D` have the GPU process told, of pixels in an array of
/// bytes, or of numbers of 16 bits if they are such.
fn uploaded(context: &mut Context, gpu: &Fake, of: Image, bytes: &[u8]) -> Vec<String> {
    let array = if of.kind == gl::UNSIGNED_BYTE {
        ArrayKind::Uint8
    } else {
        ArrayKind::Uint16
    };
    context.tex_image(of, to_all(of.format as i32), in_array(Some((array, bytes))));
    context.tex_image(of, from(3, 5), in_array(Some((array, bytes))));
    context.send();
    assert_eq!(errors(context), NONE);
    gpu.told()
}

#[test]
fn rows_go_with_nothing_between_them() {
    let (mut context, gpu, _its) = bound();
    let of = image(1, 3, gl::RGB, gl::UNSIGNED_BYTE);
    let bytes: Vec<u8> = (1..=19).collect();
    let mut told = |set: &[(u32, i32)], len: usize| {
        for (name, value) in set {
            context.pixel_store(*name, *value);
        }
        uploaded(&mut context, &gpu, of, &bytes[..len])
    };
    let wanted = |bytes: [u8; 9]| {
        [
            format!("TexImage All [1, 3, 1] {bytes:?}"),
            format!("TexSubImage All [3, 5, 0] [1, 3, 1] {bytes:?}"),
        ]
    };
    // The last row ends where its last pixel does.
    assert_eq!(told(&[], 11), wanted([1, 2, 3, 5, 6, 7, 9, 10, 11]));
    let eight = [(gl::UNPACK_ALIGNMENT, 8)];
    assert_eq!(told(&eight, 19), wanted([1, 2, 3, 9, 10, 11, 17, 18, 19]));
    // Just as they go.
    let one = [(gl::UNPACK_ALIGNMENT, 1)];
    assert_eq!(told(&one, 9), wanted([1, 2, 3, 4, 5, 6, 7, 8, 9]));
    let flipped = [(gl::UNPACK_FLIP_Y_WEBGL, 1)];
    assert_eq!(told(&flipped, 9), wanted([7, 8, 9, 4, 5, 6, 1, 2, 3]));
    let both = [(gl::UNPACK_ALIGNMENT, 4)];
    assert_eq!(told(&both, 11), wanted([9, 10, 11, 5, 6, 7, 1, 2, 3]));
    // It has no alpha.
    let premultiplied = [(gl::UNPACK_PREMULTIPLY_ALPHA_WEBGL, 1)];
    assert_eq!(
        told(&premultiplied, 11),
        wanted([9, 10, 11, 5, 6, 7, 1, 2, 3])
    );
}

/// Each by its alpha, to the nearest.
#[test]
fn colors_are_multiplied_by_their_alpha() {
    let (mut context, gpu, _its) = bound();
    context.pixel_store(gl::UNPACK_ALIGNMENT, 1);
    context.pixel_store(gl::UNPACK_PREMULTIPLY_ALPHA_WEBGL, 1);
    let byte = gl::UNSIGNED_BYTE;
    let shorts = |all: [u16; 3]| all.map(u16::to_ne_bytes).concat();
    for (format, kind, from, to) in [
        (
            gl::RGBA,
            byte,
            vec![255, 128, 1, 128, 9, 200, 255, 255, 255, 254, 0, 0],
            vec![128, 64, 1, 128, 9, 200, 255, 255, 0, 0, 0, 0],
        ),
        (
            gl::LUMINANCE_ALPHA,
            byte,
            vec![255, 128, 200, 100, 7, 0],
            vec![128, 128, 78, 100, 0, 0],
        ),
        (gl::ALPHA, byte, vec![255, 128, 3], vec![255, 128, 3]),
        (gl::LUMINANCE, byte, vec![255, 128, 3], vec![255, 128, 3]),
        (
            gl::RGBA,
            gl::UNSIGNED_SHORT_4_4_4_4,
            shorts([0xF818, 0xFA3F, 0xFFF0]),
            shorts([0x8418, 0xFA3F, 0]),
        ),
        (
            gl::RGBA,
            gl::UNSIGNED_SHORT_5_5_5_1,
            shorts([0xABCD, 0xABCC, 1]),
            shorts([0xABCD, 0, 1]),
        ),
        (
            gl::RGB,
            gl::UNSIGNED_SHORT_5_6_5,
            shorts([0xABCD, 0xABCC, 1]),
            shorts([0xABCD, 0xABCC, 1]),
        ),
    ] {
        let told = uploaded(&mut context, &gpu, image(3, 1, format, kind), &from);
        let wanted = format!("TexImage All [3, 1, 1] {to:?}");
        assert_eq!(told[0], wanted, "{format:#x} {kind:#x}");
        assert_eq!(
            told[1],
            format!("TexSubImage All [3, 5, 0] [3, 1, 1] {to:?}")
        );
    }
}

/// Which ANGLE finds: without pixels, if there can't be any.
#[test]
fn an_image_of_no_size_or_beyond_any_goes_without_pixels() {
    let (mut context, gpu, _its) = bound();
    for (width, height) in [
        (0, 1),
        (1, 0),
        (-1, 1),
        (1, i32::MIN),
        (2049, 1),
        (1, i32::MAX),
    ] {
        let of = image(width, height, gl::RGBA, gl::UNSIGNED_BYTE);
        let told = uploaded(&mut context, &gpu, of, &[0; 4]);
        let size = format!("[{width}, {height}, 1]");
        let wanted = [
            format!("TexImage All {size} Zeros"),
            format!("TexSubImage All [3, 5, 0] {size} []"),
        ];
        assert_eq!(told, wanted);
    }
    // There is room for the largest, but not in this array.
    let of = image(2048, 2048, gl::RGBA, gl::UNSIGNED_BYTE);
    context.tex_image(
        of,
        to_all(RGBA),
        in_array(Some((ArrayKind::Uint8, &[0; 4]))),
    );
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    let by = By::TexImage {
        internal_format: RGBA,
        border: 3,
    };
    context.tex_image(of, by, in_array(None));
    context.send();
    assert_eq!(gpu.told(), ["TexImage All [2048, 2048, 1] Zeros"]);
}

/// Room for all of it is made, or found, before any goes.
#[test]
fn a_large_image_goes_in_pieces() {
    const SIDE: i32 = 512;
    let (mut context, gpu, _its) = bound();
    let of = |height| image(SIDE, height, gl::RGBA, gl::UNSIGNED_BYTE);
    // As many rows as go at a time.
    assert_eq!(MAX_DATA_BYTES, 256 * 512 * 4);
    let bytes: Vec<u8> = (0..514_u32).flat_map(|row| [row as u8; 512 * 4]).collect();
    let part = 512 * 256 * 4;
    let told = uploaded(&mut context, &gpu, of(256), &bytes[..part]);
    let wanted = [
        format!("TexImage All [512, 256, 1] {part} from 0 to 255"),
        format!("TexSubImage All [3, 5, 0] [512, 256, 1] {part} from 0 to 255"),
    ];
    assert_eq!(told, wanted);
    let told = uploaded(&mut context, &gpu, of(514), &bytes);
    let last = 2 * 512 * 4;
    let wanted = [
        "TexImage First [512, 514, 1] Zeros".to_owned(),
        format!("TexSubImage Next [0, 0, 0] [512, 256, 1] {part} from 0 to 255"),
        format!("TexSubImage Next [0, 256, 0] [512, 256, 1] {part} from 0 to 255"),
        format!("TexSubImage Next [0, 512, 0] [512, 2, 1] {last} from 0 to 1"),
        format!("TexSubImage First [3, 517, 0] [512, 2, 1] {last} from 0 to 1"),
        format!("TexSubImage Next [3, 5, 0] [512, 256, 1] {part} from 0 to 255"),
        format!("TexSubImage Next [3, 261, 0] [512, 256, 1] {part} from 0 to 255"),
    ];
    assert_eq!(told, wanted);
    context.pixel_store(gl::UNPACK_FLIP_Y_WEBGL, 1);
    let row = 512 * 4;
    let told = uploaded(&mut context, &gpu, of(257), &bytes[..part + row]);
    let wanted = [
        "TexImage First [512, 257, 1] Zeros".to_owned(),
        format!("TexSubImage Next [0, 0, 0] [512, 256, 1] {part} from 0 to 1"),
        format!("TexSubImage Next [0, 256, 0] [512, 1, 1] {row} from 0 to 0"),
        format!("TexSubImage First [3, 261, 0] [512, 1, 1] {row} from 0 to 0"),
        format!("TexSubImage Next [3, 5, 0] [512, 256, 1] {part} from 0 to 1"),
    ];
    assert_eq!(told, wanted);
}

/// What `context` sends for a source of `pixels`, `of` being as large: by `texImage2D`, and
/// by `texSubImage2D` at 3, 5.
fn uploaded_source(
    context: &mut Context,
    gpu: &Fake,
    of: Image,
    pixels: &[u8],
    is_flipped: bool,
) -> Vec<String> {
    let [width, height, _] = of.place.size;
    let source = Source {
        width,
        height,
        pixels,
        is_flipped,
    };
    context.tex_image_of(of, to_all(RGBA), source);
    context.tex_image_of(of, from(3, 5), source);
    context.send();
    gpu.told()
}

/// Pixels that a page has as an image are had as each format wants them.
#[test]
fn an_image_is_packed_as_its_format() {
    let (mut context, gpu, _its) = bound();
    let short = |packed: u16| packed.to_ne_bytes().to_vec();
    let bytes = gl::UNSIGNED_BYTE;
    // Two rows of one.
    let pixels = [0x81, 0x92, 0xF3, 0xC4, 0x7F, 0x03, 0x08, 0x40];
    for (format, kind, [first, second]) in [
        (gl::ALPHA, bytes, [vec![0xC4], vec![0x40]]),
        (gl::LUMINANCE, bytes, [vec![0x81], vec![0x7F]]),
        (
            gl::LUMINANCE_ALPHA,
            bytes,
            [vec![0x81, 0xC4], vec![0x7F, 0x40]],
        ),
        (
            gl::RGB,
            bytes,
            [vec![0x81, 0x92, 0xF3], vec![0x7F, 0x03, 0x08]],
        ),
        (
            gl::RGBA,
            bytes,
            [pixels[..4].to_vec(), pixels[4..].to_vec()],
        ),
        (
            gl::RGB,
            gl::UNSIGNED_SHORT_5_6_5,
            [short(0x849E), short(0x7801)],
        ),
        (
            gl::RGBA,
            gl::UNSIGNED_SHORT_4_4_4_4,
            [short(0x89FC), short(0x7004)],
        ),
        (
            gl::RGBA,
            gl::UNSIGNED_SHORT_5_5_5_1,
            [short(0x84BD), short(0x7802)],
        ),
    ] {
        let of = image(1, 2, format, kind);
        for is_flipped in [false, true] {
            let told = uploaded_source(&mut context, &gpu, of, &pixels, is_flipped);
            let packed = if is_flipped {
                [&second[..], &first].concat()
            } else {
                [&first[..], &second].concat()
            };
            let wanted = [
                format!("TexImage All [1, 2, 1] {packed:?}"),
                format!("TexSubImage All [3, 5, 0] [1, 2, 1] {packed:?}"),
            ];
            assert_eq!(told, wanted, "{format:#x} {kind:#x} {is_flipped}");
        }
    }
    assert_eq!(errors(&mut context), NONE);
}

/// `pixelStorei` says how it is to be made, and is asked before it is.
#[test]
fn an_image_is_taken_as_the_page_wants() {
    let (mut context, gpu, _its) = bound();
    let of = image(1, 1, gl::RGBA, gl::UNSIGNED_BYTE);
    let takes = |context: &mut Context, by| context.takes_source(&of, by);
    let [as_it_is, both] = [false, true].map(|is| Unpack {
        is_flipped: is,
        is_premultiplied: is,
        color_space: PredefinedColorSpace::Srgb,
        keeps_files_colors: false,
    });
    assert_eq!(takes(&mut context, to_all(RGBA)), Some(as_it_is));
    let its = [gl::NONE, gl::BROWSER_DEFAULT_WEBGL].map(|conversion| {
        let color_space = PredefinedColorSpace::DisplayP3;
        context.set_unpack_color_space(color_space);
        context.pixel_store(gl::UNPACK_COLORSPACE_CONVERSION_WEBGL, conversion as i32);
        let its = Unpack {
            color_space,
            keeps_files_colors: conversion == gl::NONE,
            ..as_it_is
        };
        assert_eq!(takes(&mut context, to_all(RGBA)), Some(its));
        context.set_unpack_color_space(PredefinedColorSpace::Srgb);
        its
    });
    assert_ne!(its[0], its[1]);
    context.pixel_store(gl::UNPACK_FLIP_Y_WEBGL, 1);
    let flipped = Unpack {
        is_flipped: true,
        ..as_it_is
    };
    assert_eq!(takes(&mut context, from(0, 0)), Some(flipped));
    context.pixel_store(gl::UNPACK_PREMULTIPLY_ALPHA_WEBGL, 1);
    assert_eq!(takes(&mut context, from(0, 0)), Some(both));
    // Which is for who makes it: what it is by now is what is uploaded.
    let told = uploaded_source(&mut context, &gpu, of, &[200, 100, 50, 0], false);
    assert_eq!(told[0], "TexImage All [1, 1, 1] [200, 100, 50, 0]");
    assert_eq!(errors(&mut context), NONE);

    let (byte, short) = (gl::UNSIGNED_BYTE, gl::UNSIGNED_SHORT_4_4_4_4);
    let sub = from(0, 0);
    for (target, by, format, kind, error) in [
        (CUBE, sub, gl::RGBA, byte, gl::INVALID_ENUM),
        (FACE, sub, gl::RGBA, byte, gl::INVALID_OPERATION),
        (FLAT, to_all(FLAT as i32), gl::RGBA, byte, gl::INVALID_VALUE),
        (FLAT, sub, FLAT, byte, gl::INVALID_ENUM),
        (FLAT, sub, gl::RGBA, gl::FLOAT, gl::INVALID_ENUM),
        (FLAT, sub, gl::RGB, short, gl::INVALID_OPERATION),
    ] {
        let place = flat(target, 0, 1, 1);
        let of = Image {
            place,
            format,
            kind,
        };
        assert_eq!(context.takes_source(&of, by), None);
        assert_eq!(errors(&mut context), [error], "{target} {format} {kind}");
    }
    context.send();
    gpu.told();
    for (x, y) in [(-1, 0), (0, -1)] {
        let source = Source {
            width: 1,
            height: 1,
            pixels: &[0; 4],
            is_flipped: false,
        };
        context.tex_image_of(of, from(x, y), source);
        assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
    }
    // It isn't as large as it says, or there is nothing of it.
    for (width, height, len) in [(1, 1, 3), (1, 1, 8), (0, 1, 0), (1, 0, 0), (-1, 1, 4)] {
        let of = image(width, height, gl::RGBA, gl::UNSIGNED_BYTE);
        let told = uploaded_source(&mut context, &gpu, of, &[0; 8][..len], false);
        assert_eq!(told, [""; 0], "{width} {height} {len}");
        assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
    }
    gpu.process().loss = Some(Loss::Gpu);
    assert!(context.is_lost_now());
    assert_eq!(takes(&mut context, from(0, 0)), None);
}

/// It goes in pieces as an array does, of as many of its own rows.
#[test]
fn a_large_source_goes_in_pieces() {
    let (mut context, gpu, _its) = bound();
    let pixels: Vec<u8> = (0..257_u32).flat_map(|row| [row as u8; 512 * 4]).collect();
    let of = image(512, 257, gl::ALPHA, gl::UNSIGNED_BYTE);
    let told = uploaded_source(&mut context, &gpu, of, &pixels, true);
    let part = 512 * 256;
    let wanted = [
        "TexImage First [512, 257, 1] Zeros".to_owned(),
        format!("TexSubImage Next [0, 0, 0] [512, 256, 1] {part} from 0 to 1"),
        "TexSubImage Next [0, 256, 0] [512, 1, 1] 512 from 0 to 0".to_owned(),
        "TexSubImage First [3, 261, 0] [512, 1, 1] 512 from 0 to 0".to_owned(),
        format!("TexSubImage Next [3, 5, 0] [512, 256, 1] {part} from 0 to 1"),
    ];
    assert_eq!(told, wanted);
}
