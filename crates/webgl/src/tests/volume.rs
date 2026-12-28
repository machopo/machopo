//! What WebGL 2 has besides of textures: those that have layers, more kinds of pixels, what
//! comes from a page's buffers, and samplers.

use half::f16;
use protocol::webgl::PixelStoreParams;

use super::*;
use crate::object::{Sampler, Texture};

const FLAT: u32 = gl::TEXTURE_2D;
const SPACE: u32 = gl::TEXTURE_3D;
const LAYERS: u32 = gl::TEXTURE_2D_ARRAY;
const RGBA: i32 = gl::RGBA as i32;
const BYTES: ArrayKind = ArrayKind::Uint8;

/// A context with a texture at each of these targets, of which the GPU process was told.
fn bound() -> (Context, Fake, [Texture; 3]) {
    let (mut context, gpu) = context_2();
    let textures = [FLAT, SPACE, LAYERS].map(|target| {
        let texture = context.create_texture();
        assert!(context.bind_texture(target, Some(&texture)));
        texture
    });
    context.send();
    gpu.told();
    (context, gpu, textures)
}

const fn deep(target: u32, size: [i32; 3]) -> Place {
    Place {
        target,
        level: 0,
        size,
        is_deep: true,
    }
}

const fn of(place: Place, format: u32, kind: u32) -> Image {
    Image {
        place,
        format,
        kind,
    }
}

const fn from_layer(at: [i32; 3]) -> By {
    By::TexSubImage { at }
}

type InArray<'a> = Pixels<(ArrayKind, &'a [u8])>;

/// What it says to a call, and has the GPU process told.
fn told(context: &mut Context, gpu: &Fake) -> (Vec<u32>, Vec<String>) {
    context.send();
    (errors(context), gpu.told())
}

fn wrong(error: u32) -> (Vec<u32>, Vec<String>) {
    (vec![error], vec![])
}

fn store(context: &mut Context, all: &[(u32, i32)]) {
    for (name, value) in all {
        context.pixel_store(*name, *value);
    }
    assert_eq!(errors(context), NONE);
}

#[test]
fn a_function_is_for_targets_with_layers_or_without() {
    let (mut two, gpu, textures) = bound();
    let bytes = [7; 4];
    let sets = |context: &mut Context, target, is_deep| {
        let place = Place {
            is_deep,
            ..deep(target, [1, 1, 1])
        };
        let (byte, s3tc) = (gl::UNSIGNED_BYTE, 0x83F0);
        let image = of(place, gl::RGBA, byte);
        let mut all = Vec::new();
        context.tex_image(image, to_all(RGBA), Pixels::In((BYTES, &bytes[..])));
        all.push(errors(context));
        context.tex_image(image, from(0, 0), Pixels::In((BYTES, &bytes[..])));
        all.push(errors(context));
        context.takes_source(&image, from(0, 0));
        all.push(errors(context));
        context.copy_tex_sub_image(place, [0; 3], [0; 2]);
        all.push(errors(context));
        context.compressed_tex_image(place, s3tc, 0, in_blocks(&[0; 8]));
        all.push(errors(context));
        context.compressed_tex_sub_image(place, [0; 3], s3tc, in_blocks(&[0; 8]));
        all.push(errors(context));
        context.send();
        (all, !gpu.told().is_empty())
    };
    two.enable_extension("WEBGL_compressed_texture_s3tc");
    let result = |errors: &[u32]| (vec![errors.to_vec(); 6], errors.is_empty());
    for (target, is_deep, wanted) in [
        (FLAT, false, result(&[])),
        (SPACE, true, result(&[])),
        (LAYERS, true, result(&[])),
        (FLAT, true, result(&[gl::INVALID_ENUM])),
        (SPACE, false, result(&[gl::INVALID_ENUM])),
        (LAYERS, false, result(&[gl::INVALID_ENUM])),
        (gl::TEXTURE_CUBE_MAP, false, result(&[gl::INVALID_ENUM])),
        (gl::TEXTURE_CUBE_MAP, true, result(&[gl::INVALID_ENUM])),
        (
            gl::TEXTURE_CUBE_MAP_POSITIVE_X,
            false,
            result(&[gl::INVALID_OPERATION]),
        ),
        (
            gl::TEXTURE_CUBE_MAP_POSITIVE_X,
            true,
            result(&[gl::INVALID_ENUM]),
        ),
    ] {
        let its = sets(&mut two, target, is_deep);
        assert_eq!(its, wanted, "{target:#x} {is_deep}");
    }
    // Each is bound by itself, and what is deleted no more.
    assert!(two.bind_texture(SPACE, None));
    two.send();
    gpu.told();
    assert_eq!(
        sets(&mut two, SPACE, true),
        result(&[gl::INVALID_OPERATION])
    );
    assert_eq!(sets(&mut two, LAYERS, true), result(&[]));
    assert!(two.delete_texture(&textures[2]));
    two.send();
    gpu.told();
    assert_eq!(
        sets(&mut two, LAYERS, true),
        result(&[gl::INVALID_OPERATION])
    );
    assert_eq!(sets(&mut two, FLAT, false), result(&[]));

    // WebGL 1 has none of them.
    let (mut context, _) = context();
    let texture = context.create_texture();
    for target in [SPACE, LAYERS] {
        assert!(!context.bind_texture(target, Some(&texture)));
        assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
        context.plain(Plain::GenerateMipmap { target });
        assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    }
}

#[test]
fn room_for_a_texture_is_made_once() {
    let (mut context, gpu, _its) = bound();
    let (levels, internal_format) = (1, 0x8058);
    let (width, height, depth) = (4, 5, 6);
    let flat = |target| Plain::TexStorage2D {
        target,
        levels,
        internal_format,
        width,
        height,
    };
    let deep = |target| Plain::TexStorage3D {
        target,
        levels,
        internal_format,
        width,
        height,
        depth,
    };
    for (plain, error) in [
        (flat(FLAT), None),
        (deep(SPACE), None),
        (deep(LAYERS), None),
        (flat(gl::TEXTURE_CUBE_MAP), Some(gl::INVALID_OPERATION)),
        (flat(LAYERS), Some(gl::INVALID_ENUM)),
        (deep(FLAT), Some(gl::INVALID_ENUM)),
        (flat(0), Some(gl::INVALID_ENUM)),
        (deep(0), Some(gl::INVALID_ENUM)),
    ] {
        context.plain(plain);
        let wanted = match error {
            Some(error) => wrong(error),
            None => (vec![], vec![format!("{:?}", Command::from(plain))]),
        };
        assert_eq!(told(&mut context, &gpu), wanted, "{plain:?}");
    }
}

/// Those that say how rows and layers are: none is less than 0, and WebGL 1 has none.
#[test]
fn how_layers_are_in_an_array_is_kept_too() {
    let (mut one, _) = context();
    let (mut context, gpu) = context_2();
    for (index, name) in [
        gl::UNPACK_IMAGE_HEIGHT,
        gl::UNPACK_ROW_LENGTH,
        gl::UNPACK_SKIP_IMAGES,
        gl::UNPACK_SKIP_PIXELS,
        gl::UNPACK_SKIP_ROWS,
    ]
    .into_iter()
    .enumerate()
    {
        let value = index as i32 + 5;
        assert_eq!(context.parameter(name), Parameter::Number(0));
        context.pixel_store(name, value);
        context.pixel_store(name, -1);
        assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
        one.pixel_store(name, value);
        assert_eq!(errors(&mut one), [gl::INVALID_ENUM]);
        assert_eq!(one.parameter(name), Parameter::None);
        assert_eq!(errors(&mut one), [gl::INVALID_ENUM]);
    }
    let kept = [
        gl::UNPACK_IMAGE_HEIGHT,
        gl::UNPACK_ROW_LENGTH,
        gl::UNPACK_SKIP_IMAGES,
        gl::UNPACK_SKIP_PIXELS,
        gl::UNPACK_SKIP_ROWS,
    ]
    .map(|name| context.parameter(name));
    assert_eq!(kept, [5, 6, 7, 8, 9].map(Parameter::Number));
    context.pixel_store(gl::UNPACK_ROW_LENGTH, 0);
    let now = context.parameter(gl::UNPACK_ROW_LENGTH);
    assert_eq!(now, Parameter::Number(0));
    assert!(gpu.process().asked.is_empty());
}

/// What is told of pixels of a byte each that are from 0 on in an array.
fn of_bytes(
    context: &mut Context,
    gpu: &Fake,
    place: Place,
    at: [i32; 3],
    len: u8,
) -> (Vec<u32>, Vec<String>) {
    let bytes: Vec<u8> = (0..len).collect();
    let image = of(place, gl::RED, gl::UNSIGNED_BYTE);
    context.tex_image(image, from_layer(at), Pixels::In((BYTES, &bytes[..])));
    told(context, gpu)
}

#[test]
fn rows_and_layers_that_a_page_skips() {
    let (mut context, gpu, _its) = bound();
    let set = |place: Place, at, bytes: &[u8]| {
        let Place { size, .. } = place;
        (
            vec![],
            vec![format!("TexSubImage All {at:?} {size:?} {bytes:?}")],
        )
    };
    let place = deep(LAYERS, [2, 2, 2]);
    // Rows of four bytes.
    let its = of_bytes(&mut context, &gpu, place, [3, 4, 5], 14);
    assert_eq!(its, set(place, [3, 4, 5], &[0, 1, 4, 5, 8, 9, 12, 13]));
    let short = of_bytes(&mut context, &gpu, place, [0; 3], 13);
    assert_eq!(short, wrong(gl::INVALID_OPERATION));

    let one = (gl::UNPACK_ALIGNMENT, 1);
    store(&mut context, &[one]);
    let its = of_bytes(&mut context, &gpu, place, [0; 3], 8);
    assert_eq!(its, set(place, [0; 3], &[0, 1, 2, 3, 4, 5, 6, 7]));

    // Rows of 5 of 3 each: one layer, one row and 2 pixels are before.
    let all = [
        (gl::UNPACK_ROW_LENGTH, 5),
        (gl::UNPACK_IMAGE_HEIGHT, 3),
        (gl::UNPACK_SKIP_IMAGES, 1),
        (gl::UNPACK_SKIP_ROWS, 1),
        (gl::UNPACK_SKIP_PIXELS, 2),
    ];
    store(&mut context, &all);
    let its = of_bytes(&mut context, &gpu, place, [0; 3], 44);
    assert_eq!(its, set(place, [0; 3], &[22, 23, 27, 28, 37, 38, 42, 43]));
    let short = of_bytes(&mut context, &gpu, place, [0; 3], 43);
    assert_eq!(short, wrong(gl::INVALID_OPERATION));
    // One without layers has none to skip.
    let its = of_bytes(&mut context, &gpu, flat(FLAT, 0, 2, 3), [0; 3], 19);
    let wanted = set(flat(FLAT, 0, 2, 3), [0; 3], &[7, 8, 12, 13, 17, 18]);
    assert_eq!(its, wanted);

    // More than a row has, or than a layer: also where nothing is meant.
    for size in [[4, 1, 1], [1, 3, 1], [4, 0, 1], [0, 3, 1], [4, 1, 0]] {
        let its = of_bytes(&mut context, &gpu, deep(SPACE, size), [0; 3], 200);
        assert_eq!(its, wrong(gl::INVALID_OPERATION), "{size:?}");
    }
    for size in [[3, 2, 0], [3, 0, 1], [0, 2, 1]] {
        let its = of_bytes(&mut context, &gpu, deep(SPACE, size), [0; 3], 0);
        assert_eq!(its, set(deep(SPACE, size), [0; 3], &[]), "{size:?}");
    }
    let its = of_bytes(&mut context, &gpu, flat(FLAT, 0, 3, 9), [0; 3], 50);
    assert_eq!(its.0, NONE);
    // Without a number, a layer has as many rows as are meant.
    store(&mut context, &[(gl::UNPACK_IMAGE_HEIGHT, 0)]);
    let its = of_bytes(&mut context, &gpu, place, [0; 3], 200);
    assert_eq!(its, wrong(gl::INVALID_OPERATION));
    store(&mut context, &[(gl::UNPACK_SKIP_ROWS, 0)]);
    let its = of_bytes(&mut context, &gpu, place, [0; 3], 200);
    assert_eq!(its, set(place, [0; 3], &[12, 13, 17, 18, 22, 23, 27, 28]));

    // Nothing is between the rows here, but between the layers.
    let all = [
        (gl::UNPACK_ROW_LENGTH, 0),
        (gl::UNPACK_IMAGE_HEIGHT, 3),
        (gl::UNPACK_SKIP_IMAGES, 0),
        (gl::UNPACK_SKIP_PIXELS, 0),
    ];
    store(&mut context, &all);
    let its = of_bytes(&mut context, &gpu, place, [0; 3], 10);
    assert_eq!(its, set(place, [0; 3], &[0, 1, 2, 3, 6, 7, 8, 9]));

    // What no memory has.
    let most = i32::MAX;
    let all = [
        gl::UNPACK_ROW_LENGTH,
        gl::UNPACK_IMAGE_HEIGHT,
        gl::UNPACK_SKIP_IMAGES,
    ];
    store(&mut context, &all.map(|name| (name, most)));
    let its = of_bytes(&mut context, &gpu, place, [0; 3], 200);
    assert_eq!(its, wrong(gl::INVALID_OPERATION));
}

#[test]
fn a_flat_ones_rows_are_flipped_where_they_are() {
    let (mut context, gpu, _its) = bound();
    let all = [
        (gl::UNPACK_ALIGNMENT, 1),
        (gl::UNPACK_ROW_LENGTH, 4),
        (gl::UNPACK_SKIP_ROWS, 1),
        (gl::UNPACK_SKIP_PIXELS, 1),
        (gl::UNPACK_FLIP_Y_WEBGL, 1),
    ];
    store(&mut context, &all);
    let its = of_bytes(&mut context, &gpu, flat(FLAT, 0, 2, 3), [0; 3], 15);
    let wanted = "TexSubImage All [0, 0, 0] [2, 3, 1] [13, 14, 9, 10, 5, 6]".to_owned();
    assert_eq!(its, (vec![], vec![wanted]));
}

/// Of those with layers, a page's arrays aren't changed as they go, nor what is in its
/// buffers.
#[test]
fn what_isnt_changed_may_not_be_asked_for() {
    for name in [gl::UNPACK_FLIP_Y_WEBGL, gl::UNPACK_PREMULTIPLY_ALPHA_WEBGL] {
        let (mut context, gpu, _its) = bound();
        store(&mut context, &[(name, 1)]);
        let image = of(deep(SPACE, [1, 1, 1]), gl::RGBA, gl::UNSIGNED_BYTE);
        let in_array: InArray = Pixels::In((BYTES, &[1, 2, 3, 4]));
        for by in [to_all(RGBA), from(0, 0)] {
            context.tex_image(image, by, in_array);
            assert_eq!(told(&mut context, &gpu), wrong(gl::INVALID_OPERATION));
        }
        // There is nothing to change.
        context.tex_image(image, to_all(RGBA), InArray::None);
        assert_eq!(told(&mut context, &gpu).0, NONE);
        // An image is.
        assert!(context.takes_source(&image, from(0, 0)).is_some());
        let buffer = context.create_buffer();
        context.bind_buffer(gl::PIXEL_UNPACK_BUFFER, Some(&buffer));
        told(&mut context, &gpu);
        let image = Image {
            place: flat(FLAT, 0, 1, 1),
            ..image
        };
        context.tex_image(image, to_all(RGBA), InArray::InBuffer(0));
        assert_eq!(told(&mut context, &gpu), wrong(gl::INVALID_OPERATION));
    }
}

/// A side of one in space may be shorter than one of the others'. ANGLE is told of more
/// without any pixels.
#[test]
fn no_pixels_are_looked_for_of_what_is_too_large() {
    let (mut context, gpu, _its) = bound();
    for (target, size, is_too_large) in [
        (SPACE, [256, 1, 1], false),
        (SPACE, [257, 1, 1], true),
        (SPACE, [1, 257, 1], true),
        (SPACE, [1, 1, 256], false),
        (SPACE, [1, 1, 257], true),
        (LAYERS, [2048, 1, 1], false),
        (LAYERS, [2049, 1, 1], true),
        (LAYERS, [1, 1, 256], false),
        (LAYERS, [1, 1, 257], true),
    ] {
        let image = of(deep(target, size), gl::RED, gl::UNSIGNED_BYTE);
        let upload = Pixels::In((BYTES, [0; 1].as_slice()));
        context.tex_image(image, to_all(gl::RED as i32), upload);
        let (errors, told) = told(&mut context, &gpu);
        if is_too_large {
            let wanted = vec![format!("TexImage All {size:?} Zeros")];
            assert_eq!((errors, told), (NONE.to_vec(), wanted));
        } else {
            assert_eq!((errors, told), wrong(gl::INVALID_OPERATION), "{size:?}");
        }
    }
}

/// One that is too short from where the page means on, and one that is shorter by the time.
struct NoArray(Option<usize>);

impl Array for NoArray {
    fn kind(&self) -> ArrayKind {
        BYTES
    }

    fn size(&self) -> Option<usize> {
        self.0
    }

    fn lend<T>(self, _: usize, _: impl FnOnce(&[u8]) -> T) -> Option<T> {
        None
    }
}

#[test]
fn a_part_of_an_array_that_there_isnt() {
    let (mut context, gpu, _its) = bound();
    context.enable_extension("EXT_texture_compression_bptc");
    told(&mut context, &gpu);
    let image = of(flat(FLAT, 0, 4, 4), gl::RED, gl::UNSIGNED_BYTE);
    for size in [None, Some(16)] {
        context.tex_image(image, to_all(gl::RED as i32), Pixels::In(NoArray(size)));
        assert_eq!(told(&mut context, &gpu), wrong(gl::INVALID_OPERATION));
        let blocks = Blocks::In(NoArray(size));
        context.compressed_tex_image(flat(FLAT, 0, 4, 4), 0x8E8C, 0, blocks);
        assert_eq!(told(&mut context, &gpu), wrong(gl::INVALID_VALUE));
    }
}

/// As many layers go at once as there is room for, or as many rows of one.
#[test]
fn many_layers_go_in_pieces() {
    let (mut context, gpu, _its) = bound();
    let upload = |context: &mut Context, size: [i32; 3], by| {
        let layer = (size[0] * size[1]) as usize;
        let bytes: Vec<u8> = (0..size[2])
            .flat_map(|index| vec![index as u8; layer])
            .collect();
        let image = of(deep(LAYERS, size), gl::RED, gl::UNSIGNED_BYTE);
        context.tex_image(image, by, Pixels::In((BYTES, &bytes[..])));
        let (errors, told) = told(context, &gpu);
        assert_eq!(errors, NONE);
        told
    };
    let part = MAX_DATA_BYTES;
    assert_eq!(part, 512 * 1024);
    let red = gl::RED as i32;
    let wanted = [format!("TexImage All [1024, 256, 2] {part} from 0 to 1")];
    assert_eq!(upload(&mut context, [1024, 256, 2], to_all(red)), wanted);
    let half = part / 2;
    let wanted = [
        "TexImage First [1024, 256, 5] Zeros".to_owned(),
        format!("TexSubImage Next [0, 0, 0] [1024, 256, 2] {part} from 0 to 1"),
        format!("TexSubImage Next [0, 0, 2] [1024, 256, 2] {part} from 2 to 3"),
        format!("TexSubImage Next [0, 0, 4] [1024, 256, 1] {half} from 4 to 4"),
    ];
    assert_eq!(upload(&mut context, [1024, 256, 5], to_all(red)), wanted);
    let wanted = [
        format!("TexSubImage First [1, 2, 7] [1024, 256, 1] {half} from 4 to 4"),
        format!("TexSubImage Next [1, 2, 3] [1024, 256, 2] {part} from 0 to 1"),
        format!("TexSubImage Next [1, 2, 5] [1024, 256, 2] {part} from 2 to 3"),
    ];
    let to = from_layer([1, 2, 3]);
    assert_eq!(upload(&mut context, [1024, 256, 5], to), wanted);
    let quarter = part / 4;
    let wanted = [
        format!("TexSubImage First [1, 514, 4] [1024, 128, 1] {quarter} from 1 to 1"),
        format!("TexSubImage Next [1, 2, 3] [1024, 512, 1] {part} from 0 to 0"),
        format!("TexSubImage Next [1, 514, 3] [1024, 128, 1] {quarter} from 0 to 0"),
        format!("TexSubImage Next [1, 2, 4] [1024, 512, 1] {part} from 1 to 1"),
    ];
    assert_eq!(upload(&mut context, [1024, 640, 2], to), wanted);
}

/// Which formats and types there are, in which arrays, and how many bytes a pixel has.
#[test]
fn pixels_of_webgl_2s_formats() {
    use ArrayKind as K;
    let (mut context, gpu, _its) = bound();
    let every = [
        K::Int8,
        K::Uint8,
        K::Uint8Clamped,
        K::Int16,
        K::Uint16,
        K::Int32,
        K::Uint32,
        K::Float32,
        K::Other,
    ];
    let whole = [
        gl::RED_INTEGER,
        gl::RG_INTEGER,
        gl::RGB_INTEGER,
        gl::RGBA_INTEGER,
    ];
    let colors = [gl::RED, gl::RG, gl::RGB, gl::RGBA];
    let (byte, half) = (gl::UNSIGNED_BYTE, gl::HALF_FLOAT);
    let mut all = vec![
        (gl::ALPHA, byte, &every[1..3], 1),
        (gl::LUMINANCE, gl::FLOAT, &every[7..8], 4),
        (gl::LUMINANCE_ALPHA, half, &every[4..5], 4),
        (gl::RGB, gl::UNSIGNED_SHORT_5_6_5, &every[4..5], 2),
        (gl::RGBA, gl::UNSIGNED_SHORT_4_4_4_4, &every[4..5], 2),
        (gl::RGBA, gl::UNSIGNED_SHORT_5_5_5_1, &every[4..5], 2),
        (gl::RGBA, gl::UNSIGNED_INT_2_10_10_10_REV, &every[6..7], 4),
        (
            gl::RGBA_INTEGER,
            gl::UNSIGNED_INT_2_10_10_10_REV,
            &every[6..7],
            4,
        ),
        (gl::RGB, gl::UNSIGNED_INT_10F_11F_11F_REV, &every[6..7], 4),
        (gl::RGB, gl::UNSIGNED_INT_5_9_9_9_REV, &every[6..7], 4),
        (gl::DEPTH_COMPONENT, gl::UNSIGNED_SHORT, &every[4..5], 2),
        (gl::DEPTH_COMPONENT, gl::UNSIGNED_INT, &every[6..7], 4),
        (gl::DEPTH_COMPONENT, gl::FLOAT, &every[7..8], 4),
        (gl::DEPTH_STENCIL, gl::UNSIGNED_INT_24_8, &every[6..7], 4),
    ];
    for (parts, (whole, color)) in (1..).zip(whole.into_iter().zip(colors)) {
        all.extend([
            (whole, gl::BYTE, &every[..1], parts),
            (whole, byte, &every[1..3], parts),
            (whole, gl::SHORT, &every[3..4], 2 * parts),
            (whole, gl::UNSIGNED_SHORT, &every[4..5], 2 * parts),
            (whole, gl::INT, &every[5..6], 4 * parts),
            (whole, gl::UNSIGNED_INT, &every[6..7], 4 * parts),
            (color, gl::BYTE, &every[..1], parts),
            (color, byte, &every[1..3], parts),
            (color, half, &every[4..5], 2 * parts),
            (color, gl::FLOAT, &every[7..8], 4 * parts),
        ]);
    }
    let bytes = [0; 16];
    let mut upload = |format, kind, array, len: usize| {
        let image = of(flat(FLAT, 1, 1, 1), format, kind);
        let pixels = Pixels::In((array, &bytes[..len]));
        context.tex_image(image, to_all(RGBA), pixels);
        let first = errors(&mut context);
        context.tex_image(image, from(0, 0), pixels);
        assert_eq!(errors(&mut context), first, "{format:#x} {kind:#x}");
        context.send();
        (first, gpu.told().len())
    };
    let operation = (vec![gl::INVALID_OPERATION], 0);
    for (format, kind, arrays, len) in &all {
        for array in every {
            let wanted = if arrays.contains(&array) {
                (vec![], 2)
            } else {
                operation.clone()
            };
            let its = upload(*format, *kind, array, *len);
            assert_eq!(its, wanted, "{format:#x} {kind:#x} {array:?}");
        }
        let short = upload(*format, *kind, arrays[0], len - 1);
        assert_eq!(short, operation, "{format:#x} {kind:#x}");
    }
    // In no array, but there are such ones.
    let (depth, both) = (gl::DEPTH_STENCIL, gl::FLOAT_32_UNSIGNED_INT_24_8_REV);
    for array in every {
        assert_eq!(upload(depth, both, array, 8), operation);
    }
    for (format, kind) in [
        (gl::RED, gl::UNSIGNED_SHORT),
        (gl::RED, gl::INT),
        (gl::RED_INTEGER, gl::FLOAT),
        (gl::RED_INTEGER, half),
        (gl::RGB, gl::UNSIGNED_INT_2_10_10_10_REV),
        (gl::RGBA, gl::UNSIGNED_INT_5_9_9_9_REV),
        (gl::DEPTH_COMPONENT, byte),
        (gl::DEPTH_STENCIL, gl::FLOAT),
    ] {
        for array in every {
            assert_eq!(upload(format, kind, array, 16), operation);
        }
    }
    // They are extensions' of WebGL 1.
    let enumerator = (vec![gl::INVALID_ENUM], 0);
    for (format, kind) in [
        (gl::SRGB, byte),
        (gl::SRGB_ALPHA, byte),
        (gl::RGBA, gl::HALF_FLOAT_OES),
        (gl::RGBA, gl::RGBA),
    ] {
        assert_eq!(upload(format, kind, K::Uint8, 16), enumerator);
    }

    // And WebGL 1 has none of those that aren't its own, nor with any extension.
    let (mut context, _) = super::context();
    let texture = context.create_texture();
    context.bind_texture(FLAT, Some(&texture));
    for extension in Extension::ALL {
        context.enable_extension(extension.name());
    }
    for (format, kind) in [
        (gl::RED, byte),
        (gl::RG, byte),
        (gl::RED_INTEGER, byte),
        (gl::RG_INTEGER, byte),
        (gl::RGB_INTEGER, byte),
        (gl::RGBA_INTEGER, byte),
        (gl::RGBA, gl::BYTE),
        (gl::RGBA, gl::SHORT),
        (gl::RGBA, gl::INT),
        (gl::RGBA, half),
        (gl::RGBA, gl::UNSIGNED_INT_2_10_10_10_REV),
        (gl::RGB, gl::UNSIGNED_INT_10F_11F_11F_REV),
        (gl::RGB, gl::UNSIGNED_INT_5_9_9_9_REV),
        (depth, both),
    ] {
        let image = of(flat(FLAT, 0, 1, 1), format, kind);
        context.tex_image(image, to_all(RGBA), InArray::None);
        assert_eq!(
            errors(&mut context),
            [gl::INVALID_ENUM],
            "{format:#x} {kind:#x}"
        );
    }
}

/// ANGLE knows WebGL 2's, but for what is of an extension's blocks.
#[test]
fn what_a_texture_is_of_is_not_looked_at() {
    let (mut context, gpu, _its) = bound();
    context.enable_extension("WEBGL_compressed_texture_s3tc");
    told(&mut context, &gpu);
    let place = flat(FLAT, 0, 1, 1);
    let image = of(place, gl::RGBA, gl::UNSIGNED_BYTE);
    for (internal, wanted) in [(0x8058, vec![]), (0x83F0, vec![gl::INVALID_OPERATION])] {
        context.tex_image(image, to_all(internal), InArray::None);
        let (error, sent) = told(&mut context, &gpu);
        assert_eq!((error, sent.len()), (wanted.clone(), 1 - wanted.len()));
    }
    context.copy_tex_image(place, 0x8058, [0; 2], 0);
    let (error, sent) = told(&mut context, &gpu);
    assert_eq!((error, sent.len()), (vec![], 1));
}

/// Only where they are goes, and how.
#[test]
fn pixels_that_are_in_a_buffer_stay_there() {
    let (mut context, gpu, _its) = bound();
    let place = deep(LAYERS, [2, 3, 4]);
    let image = of(place, gl::RGBA, gl::UNSIGNED_BYTE);
    let upload = |context: &mut Context, image, by, offset| {
        context.tex_image(image, by, InArray::InBuffer(offset));
        told(context, &gpu)
    };
    let none = upload(&mut context, image, to_all(RGBA), 0);
    assert_eq!(none, wrong(gl::INVALID_OPERATION));
    let buffer = context.create_buffer();
    context.bind_buffer(gl::PIXEL_UNPACK_BUFFER, Some(&buffer));
    let all = [
        (gl::UNPACK_ALIGNMENT, 2),
        (gl::UNPACK_ROW_LENGTH, 3),
        (gl::UNPACK_IMAGE_HEIGHT, 4),
        (gl::UNPACK_SKIP_PIXELS, 5),
        (gl::UNPACK_SKIP_ROWS, 6),
        (gl::UNPACK_SKIP_IMAGES, 7),
    ];
    store(&mut context, &all);
    told(&mut context, &gpu);
    let params = |of_layers: [i32; 2]| {
        let [image_height, skip_images] = of_layers;
        PixelStoreParams {
            alignment: 2,
            row_length: 3,
            image_height,
            skip_pixels: 5,
            skip_rows: 6,
            skip_images,
        }
    };
    let offset = i32::MAX.cast_unsigned();
    let texels = |params| Texels::InBuffer { offset, params };
    let its = upload(&mut context, image, to_all(RGBA), offset.into());
    let wanted = format!("TexImage All [2, 3, 4] {:?}", texels(params([4, 7])));
    assert_eq!(its, (vec![], vec![wanted]));
    // One without layers has nothing of these.
    let single = of(flat(FLAT, 0, 2, 3), gl::RGBA, gl::UNSIGNED_BYTE);
    let its = upload(&mut context, single, from(8, 9), offset.into());
    let texels = texels(params([0, 0]));
    let wanted = format!("TexSubImage All [8, 9, 0] [2, 3, 1] {texels:?}");
    assert_eq!(its, (vec![], vec![wanted]));

    let beyond = i64::from(offset) + 1;
    for (offset, error) in [
        (-1, gl::INVALID_VALUE),
        (beyond, gl::INVALID_OPERATION),
        (1 << 32, gl::INVALID_OPERATION),
    ] {
        for by in [to_all(RGBA), from(0, 0)] {
            assert_eq!(upload(&mut context, image, by, offset), wrong(error));
        }
    }
    let nowhere = of(place, gl::RGBA, gl::RGBA);
    let its = upload(&mut context, nowhere, to_all(RGBA), 0);
    assert_eq!(its, wrong(gl::INVALID_ENUM));
}

#[test]
fn blocks_in_layers_and_in_a_buffer() {
    const S3TC: u32 = 0x83F0;
    let (mut context, gpu, _its) = bound();
    let place = deep(LAYERS, [4, 8, 3]);
    let blocks = [5; 48];
    let sets = |context: &mut Context, place, blocks: Blocks<(ArrayKind, &[u8])>| {
        context.compressed_tex_image(place, S3TC, 1, blocks);
        context.compressed_tex_sub_image(place, [1, 2, 3], S3TC, blocks);
        told(context, &gpu)
    };
    let set = |size: [i32; 3], blocks: String| {
        let told = [
            format!("CompressedTexImage 0 0x83f0 {size:?} 1 {blocks}"),
            format!("CompressedTexSubImage 0 [1, 2, 3] {size:?} 0x83f0 {blocks}"),
        ];
        (vec![], told.to_vec())
    };
    let its = sets(&mut context, place, in_blocks(&blocks));
    assert_eq!(its, wrong(gl::INVALID_ENUM), "it has no extension");
    context.enable_extension("WEBGL_compressed_texture_s3tc");
    told(&mut context, &gpu);
    let its = sets(&mut context, place, in_blocks(&blocks));
    assert_eq!(its, set([4, 8, 3], format!("{blocks:?}")));
    // Too few are wrong, which ANGLE says.
    let its = sets(&mut context, place, in_blocks(&blocks[..40]));
    assert_eq!(its, set([4, 8, 3], "[0]".to_owned()));
    for size in [[4, 4, -1], [4, 4, 257]] {
        let its = sets(&mut context, deep(LAYERS, size), in_blocks(&[]));
        assert_eq!(its, set(size, "[0]".to_owned()));
    }
    let its = sets(&mut context, deep(LAYERS, [4, 4, 0]), in_blocks(&[]));
    assert_eq!(its, set([4, 4, 0], "[]".to_owned()));

    let from = |offset| Blocks::InBuffer { size: -7, offset };
    let its = sets(&mut context, place, from(9));
    assert_eq!(its, wrong(gl::INVALID_OPERATION), "there is no buffer");
    let buffer = context.create_buffer();
    context.bind_buffer(gl::PIXEL_UNPACK_BUFFER, Some(&buffer));
    told(&mut context, &gpu);
    let its = sets(&mut context, place, from(9));
    let blocks = "InBuffer { offset: 9, size: -7 }".to_owned();
    assert_eq!(its, set([4, 8, 3], blocks));
    let its = sets(&mut context, place, from(-1));
    assert_eq!(its, wrong(gl::INVALID_VALUE));
    let its = sets(&mut context, place, from(1 << 31));
    assert_eq!(its, wrong(gl::INVALID_OPERATION));
    context.compressed_tex_image(place, S3TC + 9, 0, from(0));
    assert_eq!(told(&mut context, &gpu), wrong(gl::INVALID_ENUM));
}

/// It would have more bytes than are kept for one, though not more layers than there are.
#[test]
fn there_is_no_room_for_all_blocks() {
    let (mut context, gpu, _its) = bound();
    context.enable_extension("EXT_texture_compression_bptc");
    told(&mut context, &gpu);
    let blocks = vec![0; 2048 * 1024 * 3];
    let mut upload = |depth: i32| {
        let place = deep(LAYERS, [2048, 1024, depth]);
        let len = 2048 * 1024 * depth as usize;
        context.compressed_tex_image(place, 0x8E8C, 0, in_blocks(&blocks[..len]));
        let (errors, told) = told(&mut context, &gpu);
        (errors, told.len())
    };
    assert_eq!(upload(2), (vec![], 2048 * 2048 / MAX_DATA_BYTES));
    assert_eq!(upload(3), (vec![gl::OUT_OF_MEMORY], 0));
}

/// Three by four pixels, each of which has its place as its red and green.
fn picture() -> Vec<u8> {
    let of_row = |y: u8| (0..3).flat_map(move |x: u8| [x, y, 0, 0]);
    (0..4).flat_map(of_row).collect()
}

/// What `size` pixels of [`picture`] are told as, by their places.
fn part(
    context: &mut Context,
    gpu: &Fake,
    place: Place,
    is_flipped: bool,
) -> Result<Vec<[u8; 2]>, u32> {
    let pixels = picture();
    let source = Source {
        width: 3,
        height: 4,
        pixels: &pixels,
        is_flipped,
    };
    let image = of(place, gl::RG, gl::UNSIGNED_BYTE);
    context.tex_image_of(image, to_all(0x822B), source);
    let (errors, told) = told(context, gpu);
    if let [error] = errors[..] {
        assert_eq!(told, [""; 0]);
        return Err(error);
    }
    let head = format!("TexImage All {:?} [", place.size);
    let bytes = told[0].strip_prefix(&head).unwrap().trim_end_matches(']');
    let bytes: Vec<u8> = bytes.split(", ").map(|one| one.parse().unwrap()).collect();
    Ok(bytes.as_chunks().0.to_vec())
}

#[test]
fn a_part_of_an_image() {
    let (mut context, gpu, _its) = bound();
    let flat = |width, height| flat(FLAT, 0, width, height);
    // The whole, whatever else a page says of its arrays.
    let others = [
        (gl::UNPACK_ALIGNMENT, 8),
        (gl::UNPACK_ROW_LENGTH, 7),
        (gl::UNPACK_IMAGE_HEIGHT, 1),
        (gl::UNPACK_SKIP_IMAGES, 1),
    ];
    store(&mut context, &others);
    let whole = part(&mut context, &gpu, flat(3, 4), false).unwrap();
    let wanted: Vec<[u8; 2]> = (0..4).flat_map(|y| (0..3).map(move |x| [x, y])).collect();
    assert_eq!(whole, wanted);
    let skips = [(gl::UNPACK_SKIP_PIXELS, 1), (gl::UNPACK_SKIP_ROWS, 2)];
    store(&mut context, &skips);
    let its = part(&mut context, &gpu, flat(2, 2), false);
    assert_eq!(its, Ok(vec![[1, 2], [2, 2], [1, 3], [2, 3]]));
    // The image is turned over, and then this is its part.
    let its = part(&mut context, &gpu, flat(2, 2), true);
    assert_eq!(its, Ok(vec![[1, 1], [2, 1], [1, 0], [2, 0]]));
    let its = part(&mut context, &gpu, flat(1, 1), true);
    assert_eq!(its, Ok(vec![[1, 1]]));
    for is_flipped in [false, true] {
        for (width, height) in [(3, 2), (2, 3), (3, 4)] {
            let its = part(&mut context, &gpu, flat(width, height), is_flipped);
            assert_eq!(its, Err(gl::INVALID_OPERATION), "{width} {height}");
        }
        let its = part(&mut context, &gpu, flat(-1, 1), is_flipped);
        assert_eq!(its, Err(gl::INVALID_VALUE));
    }
}

#[test]
fn an_images_layers() {
    let (mut context, gpu, _its) = bound();
    store(&mut context, &[(gl::UNPACK_SKIP_IMAGES, 1)]);
    let two = |height| deep(SPACE, [1, height, 2]);
    let its = part(&mut context, &gpu, two(2), false);
    assert_eq!(its, Ok(vec![[0, 0], [0, 1], [0, 2], [0, 3]]));
    let its = part(&mut context, &gpu, two(2), true);
    assert_eq!(its, Ok(vec![[0, 3], [0, 2], [0, 1], [0, 0]]));
    let its = part(&mut context, &gpu, two(3), false);
    assert_eq!(its, Err(gl::INVALID_OPERATION));
    // Each is three rows after the one before.
    store(&mut context, &[(gl::UNPACK_IMAGE_HEIGHT, 3)]);
    let its = part(&mut context, &gpu, two(1), false);
    assert_eq!(its, Ok(vec![[0, 0], [0, 3]]));
    let its = part(&mut context, &gpu, two(1), true);
    assert_eq!(its, Ok(vec![[0, 3], [0, 0]]));
    let its = part(&mut context, &gpu, two(2), false);
    assert_eq!(its, Err(gl::INVALID_OPERATION));
    store(&mut context, &[(gl::UNPACK_SKIP_ROWS, 1)]);
    let its = part(&mut context, &gpu, two(1), false);
    assert_eq!(its, Err(gl::INVALID_OPERATION));
    let its = part(&mut context, &gpu, deep(SPACE, [1, 1, 0]), false);
    assert_eq!(its, Err(gl::INVALID_OPERATION));
}

fn halves(all: &[f32]) -> Vec<u8> {
    let bytes = |one: &f32| f16::from_f32(*one).to_ne_bytes();
    all.iter().flat_map(bytes).collect()
}

fn floats(all: &[f32]) -> Vec<u8> {
    all.iter().flat_map(|one| one.to_ne_bytes()).collect()
}

/// An image as each format has it: the largest of floats is 1, and of whole numbers 255.
#[test]
fn an_image_as_webgl_2s_formats() {
    let (mut context, gpu, _its) = bound();
    let pixel = [255, 51, 0, 102];
    let parts = [1.0, 0.2, 0.0, 0.4];
    let mut all = Vec::new();
    let whole = [
        gl::RED_INTEGER,
        gl::RG_INTEGER,
        gl::RGB_INTEGER,
        gl::RGBA_INTEGER,
    ];
    let colors = [gl::RED, gl::RG, gl::RGB, gl::RGBA];
    for (count, (whole, color)) in (1..).zip(whole.into_iter().zip(colors)) {
        all.extend([
            (whole, gl::UNSIGNED_BYTE, pixel[..count].to_vec()),
            (color, gl::UNSIGNED_BYTE, pixel[..count].to_vec()),
            (color, gl::FLOAT, floats(&parts[..count])),
            (color, gl::HALF_FLOAT, halves(&parts[..count])),
        ]);
    }
    let packed: u32 = 1023 | 204 << 10 | 1 << 30_u32;
    let kind = gl::UNSIGNED_INT_2_10_10_10_REV;
    all.push((gl::RGBA, kind, packed.to_ne_bytes().to_vec()));
    // Who draws packs these.
    let kind = gl::UNSIGNED_INT_10F_11F_11F_REV;
    all.push((gl::RGB, kind, floats(&parts[..3])));
    let source = Source {
        width: 1,
        height: 1,
        pixels: &pixel,
        is_flipped: false,
    };
    for (format, kind, wanted) in all {
        let image = of(flat(FLAT, 0, 1, 1), format, kind);
        let taken = context.takes_source(&image, to_all(RGBA));
        assert!(taken.is_some(), "{format:#x} {kind:#x}");
        context.tex_image_of(image, to_all(RGBA), source);
        let wanted = format!("TexImage All [1, 1, 1] {wanted:?}");
        let its = told(&mut context, &gpu);
        assert_eq!(its, (vec![], vec![wanted]), "{format:#x} {kind:#x}");
    }
    for (format, kind) in [
        (gl::RED, gl::BYTE),
        (gl::RED_INTEGER, gl::SHORT),
        (gl::RED_INTEGER, gl::UNSIGNED_SHORT),
        (gl::RED_INTEGER, gl::INT),
        (gl::RED_INTEGER, gl::UNSIGNED_INT),
        (gl::RGB, gl::UNSIGNED_INT_5_9_9_9_REV),
        (gl::RGBA, gl::HALF_FLOAT_OES),
        (gl::DEPTH_COMPONENT, gl::UNSIGNED_SHORT),
        (gl::DEPTH_COMPONENT, gl::FLOAT),
        (gl::DEPTH_STENCIL, gl::UNSIGNED_INT_24_8),
        (gl::DEPTH_STENCIL, gl::FLOAT_32_UNSIGNED_INT_24_8_REV),
    ] {
        let image = of(flat(FLAT, 0, 1, 1), format, kind);
        assert_eq!(context.takes_source(&image, to_all(RGBA)), None);
        let its = told(&mut context, &gpu);
        assert_eq!(its, wrong(gl::INVALID_ENUM), "{format:#x} {kind:#x}");
    }
    // An array may be of it, or a part of what is.
    let kind = gl::UNSIGNED_INT_2_10_10_10_REV;
    let image = of(flat(FLAT, 0, 1, 1), gl::RGBA_INTEGER, kind);
    let whole = to_all(gl::RGB10_A2UI.cast_signed());
    assert_eq!(context.takes_source(&image, whole), None);
    assert_eq!(told(&mut context, &gpu), wrong(gl::INVALID_VALUE));
    assert!(context.takes_source(&image, from(0, 0)).is_some());
    context.tex_image(image, whole, in_array(Some((ArrayKind::Uint32, &[0; 4]))));
    assert_eq!(told(&mut context, &gpu).0, NONE);
}

/// `$kind`'s, as bytes.
macro_rules! bytes {
    ($($number:expr),*) => { [$($number.to_ne_bytes()),*].concat() };
}

/// The least of those with a sign is no further from 0 than the greatest.
#[test]
fn whole_numbers_are_multiplied_by_their_alpha() {
    use ArrayKind as K;
    let (mut context, gpu, _its) = bound();
    store(&mut context, &[(gl::UNPACK_PREMULTIPLY_ALPHA_WEBGL, 1)]);
    let packed = |[red, green, blue, alpha]: [u32; 4]| {
        (red | green << 10 | blue << 20 | alpha << 30)
            .to_ne_bytes()
            .to_vec()
    };
    let (whole, color) = (gl::RGBA_INTEGER, gl::RGBA);
    for (format, kind, array, from, to) in [
        (
            whole,
            gl::UNSIGNED_BYTE,
            K::Uint8,
            bytes![255u8, 100u8, 1u8, 128u8],
            bytes![128u8, 50u8, 1u8, 128u8],
        ),
        (
            color,
            gl::BYTE,
            K::Int8,
            bytes![127i8, -128i8, 10i8, 64i8],
            bytes![64i8, -64i8, 5i8, 64i8],
        ),
        (
            whole,
            gl::UNSIGNED_SHORT,
            K::Uint16,
            bytes![65535u16, 40000u16, 3u16, 32768u16],
            bytes![32768u16, 20000u16, 2u16, 32768u16],
        ),
        (
            whole,
            gl::SHORT,
            K::Int16,
            bytes![32767i16, -32768i16, 100i16, -32768i16],
            bytes![-32767i16, 32767i16, -100i16, -32768i16],
        ),
        (
            whole,
            gl::UNSIGNED_INT,
            K::Uint32,
            bytes![u32::MAX, 4_000_000_000u32, 0u32, u32::MAX / 5],
            bytes![u32::MAX / 5, 800_000_000u32, 0u32, u32::MAX / 5],
        ),
        (
            whole,
            gl::INT,
            K::Int32,
            bytes![i32::MAX, i32::MIN, -7i32, i32::MAX],
            bytes![i32::MAX, -i32::MAX, -7i32, i32::MAX],
        ),
        (
            color,
            gl::HALF_FLOAT,
            K::Uint16,
            halves(&[2.0, -1.0, 8.0, 0.5]),
            halves(&[1.0, -0.5, 4.0, 0.5]),
        ),
        (
            color,
            gl::UNSIGNED_INT_2_10_10_10_REV,
            K::Uint32,
            packed([1023, 100, 1, 2]),
            packed([682, 67, 1, 2]),
        ),
        // It has no alpha.
        (
            gl::RGB_INTEGER,
            gl::UNSIGNED_BYTE,
            K::Uint8,
            vec![9, 8, 0],
            vec![9, 8, 0],
        ),
    ] {
        let image = of(flat(FLAT, 0, 1, 1), format, kind);
        context.tex_image(image, to_all(RGBA), Pixels::In((array, &from[..])));
        let wanted = format!("TexImage All [1, 1, 1] {to:?}");
        let its = told(&mut context, &gpu);
        assert_eq!(its, (vec![], vec![wanted]), "{format:#x} {kind:#x}");
    }
}

#[test]
fn what_is_drawn_is_copied_to_a_layer() {
    let (mut context, gpu, _its) = bound();
    let place = Place {
        level: 2,
        ..deep(SPACE, [3, 4, 1])
    };
    context.copy_tex_sub_image(place, [5, 6, 7], [8, 9]);
    let wanted = format!(
        "CopyTexSubImage {{ target: {SPACE}, level: 2, to: [5, 6, 7], x: 8, y: 9, width: 3, height: 4 }}"
    );
    assert_eq!(told(&mut context, &gpu), (vec![], vec![wanted]));
}

/// Those that a sampler has as well are told as the same.
#[test]
fn what_a_texture_and_a_sampler_say_of_reading() {
    let (mut one, _) = context();
    let (mut context, gpu, _its) = bound();
    let of_one = one.create_texture();
    one.bind_texture(FLAT, Some(&of_one));
    let sampler = context.create_sampler();
    told(&mut context, &gpu);
    gpu.process().integers = vec![1];
    gpu.process().floats = vec![1.5];
    let (enumerator, float) = (Parameter::Enum(1), Parameter::Float(1.5));
    for (name, wanted, is_samplers, is_set) in [
        (gl::TEXTURE_BASE_LEVEL, Parameter::Number(1), false, true),
        (gl::TEXTURE_COMPARE_FUNC, enumerator.clone(), true, true),
        (gl::TEXTURE_COMPARE_MODE, enumerator.clone(), true, true),
        (
            gl::TEXTURE_IMMUTABLE_FORMAT,
            Parameter::Bool(true),
            false,
            false,
        ),
        (
            gl::TEXTURE_IMMUTABLE_LEVELS,
            enumerator.clone(),
            false,
            false,
        ),
        (gl::TEXTURE_MAX_LEVEL, Parameter::Number(1), false, true),
        (gl::TEXTURE_MAX_LOD, float.clone(), true, true),
        (gl::TEXTURE_MIN_LOD, float, true, true),
        (gl::TEXTURE_WRAP_R, enumerator, true, true),
    ] {
        assert_eq!(context.tex_parameter(LAYERS, name), wanted, "{name:#x}");
        let of_sampler = context.sampler_parameter(&sampler, name);
        assert_eq!(errors(&mut context) == NONE, is_samplers, "{name:#x}");
        let wanted = if is_samplers { wanted } else { Parameter::None };
        assert_eq!(of_sampler, wanted, "{name:#x}");
        let (target, value) = (LAYERS, 1);
        context.plain(Plain::TexParameteri {
            target,
            name,
            value,
        });
        assert_eq!(told(&mut context, &gpu).0 == NONE, is_set, "{name:#x}");
        assert_eq!(one.tex_parameter(FLAT, name), Parameter::None);
        assert_eq!(errors(&mut one), [gl::INVALID_ENUM], "{name:#x}");
    }
    // As WebGL 1 has them.
    for name in [
        gl::TEXTURE_MAG_FILTER,
        gl::TEXTURE_MIN_FILTER,
        gl::TEXTURE_WRAP_S,
        gl::TEXTURE_WRAP_T,
    ] {
        let told = context.sampler_parameter(&sampler, name);
        assert_eq!(told, Parameter::Enum(1));
    }
    let name = gl::TEXTURE_MAX_ANISOTROPY;
    assert_eq!(context.sampler_parameter(&sampler, name), Parameter::None);
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    context.enable_extension("EXT_texture_filter_anisotropic");
    let told = context.sampler_parameter(&sampler, name);
    assert_eq!(told, Parameter::Float(1.5));
    let which = Numbers::OfSampler {
        sampler: protocol::webgl::SamplerId(4),
        name,
    };
    let asked = gpu.process().asked.pop();
    assert_eq!(asked, Some(format!("Floats({which:?})")));
}

#[test]
fn a_sampler_is_there_from_the_first() {
    let (mut context, gpu) = context_2();
    let sampler = context.create_sampler();
    assert!(context.is_sampler(&sampler));
    let of = |context: &mut Context, unit, sampler: Option<&Sampler>| {
        let is_bound = context.bind_sampler(unit, sampler);
        (is_bound, errors(context))
    };
    assert_eq!(of(&mut context, 7, Some(&sampler)), (true, vec![]));
    assert_eq!(of(&mut context, 7, None), (true, vec![]));
    for sampler in [Some(&sampler), None] {
        let beyond = of(&mut context, 8, sampler);
        assert_eq!(beyond, (false, vec![gl::INVALID_VALUE]));
    }
    // ANGLE knows which there are.
    context.sampler_parameter_i(&sampler, 5, -6);
    context.sampler_parameter_f(&sampler, 7, 8.5);
    let id = "sampler: SamplerId(1)";
    let wanted = [
        format!("CreateSampler {{ {id} }}"),
        "BindSampler { unit: 7, sampler: Some(SamplerId(1)) }".to_owned(),
        "BindSampler { unit: 7, sampler: None }".to_owned(),
        format!("SamplerParameteri {{ {id}, name: 5, value: -6 }}"),
        format!("SamplerParameterf {{ {id}, name: 7, value: 8.5 }}"),
    ];
    assert_eq!(told(&mut context, &gpu), (vec![], wanted.to_vec()));

    let (mut other, _) = context_2();
    assert!(!other.is_sampler(&sampler) && !other.delete_sampler(&sampler));
    assert_eq!(errors(&mut other), [gl::INVALID_OPERATION]);
    let none = (false, vec![gl::INVALID_OPERATION]);
    assert_eq!(of(&mut other, 0, Some(&sampler)), none);

    assert!(context.delete_sampler(&sampler) && !context.delete_sampler(&sampler));
    assert!(sampler.is_deleted() && !context.is_sampler(&sampler));
    let wanted = format!("DeleteSampler {{ {id} }}");
    assert_eq!(told(&mut context, &gpu), (vec![], vec![wanted]));
    assert_eq!(of(&mut context, 0, Some(&sampler)), none);
    context.sampler_parameter_i(&sampler, 5, 6);
    assert_eq!(told(&mut context, &gpu), wrong(gl::INVALID_OPERATION));
    context.sampler_parameter_f(&sampler, 5, 6.0);
    assert_eq!(told(&mut context, &gpu), wrong(gl::INVALID_OPERATION));
    let name = gl::TEXTURE_WRAP_S;
    let of_none = context.sampler_parameter(&sampler, name);
    assert_eq!(of_none, Parameter::None);
    assert_eq!(told(&mut context, &gpu), wrong(gl::INVALID_OPERATION));

    let last = context.create_sampler();
    gpu.process().loss = Some(Loss::Gpu);
    assert!(context.is_lost_now());
    assert_eq!(errors(&mut context), [gl::CONTEXT_LOST_WEBGL]);
    assert!(!context.is_sampler(&last));
    assert_eq!(of(&mut context, 0, Some(&last)), (false, vec![]));
    assert_eq!(of(&mut context, 0, None), (false, vec![]));
}
