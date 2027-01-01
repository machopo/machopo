//! A video's picture or a canvas's as a texture: which are left to the GPU, and how often it
//! hears of one.

use gfx::VideoRotation;
use protocol::viz::{YuvColorSpace, YuvMatrix, YuvRange};

use super::*;
use crate::object::Texture;

const FLAT: u32 = gl::TEXTURE_2D;
const RGBA: i32 = gl::RGBA as i32;
const COLORS: YuvColorSpace = YuvColorSpace {
    matrix: YuvMatrix::Bt709,
    range: YuvRange::Limited,
};

/// One with a texture of two dimensions bound, of which the GPU process was told.
fn bound((mut context, gpu): (Context, Fake)) -> (Context, Fake, Texture) {
    let texture = context.create_texture();
    assert!(context.bind_texture(FLAT, Some(&texture)));
    context.send();
    gpu.told();
    (context, gpu, texture)
}

fn image([width, height]: [i32; 2]) -> Image {
    Image {
        place: flat(FLAT, 0, width, height),
        format: gl::RGBA,
        kind: gl::UNSIGNED_BYTE,
    }
}

/// Another each time.
fn some_image() -> ImageData {
    ImageData::decoded(Size::new(1, 1), vec![0; 4])
}

/// Of 3 by 5 pixels once it is turned.
fn video<'a>(image: &'a ImageData, planes: Option<[Vec<&'a [u8]>; 3]>) -> Video<'a> {
    Video {
        image,
        size: Size::new(5, 3),
        rotation: VideoRotation::Quarter,
        color_space: COLORS,
        planes,
    }
}

/// The rows of one in memory.
fn planes() -> Option<[Vec<&'static [u8]>; 3]> {
    let luma = vec![&[1, 2, 3, 4, 5][..], &[6; 5], &[7; 5]];
    Some([luma, vec![&[8, 9, 10], &[11; 3]], vec![&[12; 3], &[13; 3]]])
}

fn converted(is_flipped: bool) -> String {
    let rotation = VideoRotation::Quarter;
    let conversion = VideoConversion {
        color_space: COLORS,
        rotation,
        is_flipped,
    };
    format!("{conversion:?}")
}

fn tex_image() -> String {
    "TexImage All [3, 5, 1] Picture".into()
}

/// As the page has it otherwise.
const UPRIGHT: Unpack = Unpack {
    is_flipped: false,
    is_premultiplied: false,
    color_space: PredefinedColorSpace::Srgb,
    keeps_files_colors: false,
};

/// What `f` has the GPU process told.
fn heard(context: &mut Context, gpu: &Fake, f: impl FnOnce(&mut Context)) -> Vec<String> {
    told(context, gpu, f).0
}

/// A page draws more often than its video has another picture, and to several textures.
#[test]
fn the_gpu_hears_of_a_picture_once() {
    let (mut context, gpu, _texture) = bound(context());
    let (one, other) = (some_image(), some_image());
    let on_gpu = |image| video(image, None);
    gpu.process().on_gpu = vec![one.id, other.id];
    let is = |context: &mut Context, video: &Video<'_>| {
        assert!(context.tex_image_of_video(&image([3, 5]), to_all(RGBA), video));
    };
    let ready = |is_flipped| format!("video true {}", converted(is_flipped));
    let first = heard(&mut context, &gpu, |context| {
        // What was called before is about the picture before.
        context.run(&Command::Flush);
        is(context, &on_gpu(&one));
        is(context, &on_gpu(&one));
    });
    assert_eq!(
        first,
        ["Flush".into(), ready(false), tex_image(), tex_image()]
    );
    let next = heard(&mut context, &gpu, |context| {
        is(context, &on_gpu(&one));
        is(context, &on_gpu(&other));
        context.pixel_store(gl::UNPACK_FLIP_Y_WEBGL, 1);
        is(context, &on_gpu(&other));
        is(context, &on_gpu(&other));
        let of = By::TexSubImage { at: [1, 2, 0] };
        assert!(context.tex_image_of_video(&image([3, 5]), of, &on_gpu(&other)));
    });
    let part = "TexSubImage All [1, 2, 0] [3, 5, 1] Picture".into();
    let all = [
        tex_image(),
        ready(false),
        tex_image(),
        ready(true),
        tex_image(),
        tex_image(),
        part,
    ];
    assert_eq!(next, all);
    // One that is new has heard of none.
    context.lose_by_page();
    context.restore(Box::new(gpu.clone()), created(), CANVAS);
    let texture = context.create_texture();
    context.bind_texture(FLAT, Some(&texture));
    gpu.told();
    let again = heard(&mut context, &gpu, |context| is(context, &on_gpu(&other)));
    assert_eq!(again[again.len() - 2..], [ready(false), tex_image()]);
}

/// One that is in memory goes there as it was decoded.
#[test]
fn the_rows_of_a_picture_in_memory_go_once() {
    let (mut context, gpu, _texture) = bound(context());
    let one = some_image();
    let sent = heard(&mut context, &gpu, |context| {
        for _ in 0..2 {
            let video = video(&one, planes());
            assert!(context.tex_image_of_video(&image([3, 5]), to_all(RGBA), &video));
        }
    });
    let all = [
        "5x3 0 from 0: [1, 2, 3, 4, 5, 6, 6, 6, 6, 6, 7, 7, 7, 7, 7]".into(),
        "5x3 1 from 0: [8, 9, 10, 11, 11, 11]".into(),
        "5x3 2 from 0: [12, 12, 12, 13, 13, 13]".into(),
        format!("Video({})", converted(false)),
        tex_image(),
        tex_image(),
    ];
    assert_eq!(sent, all);
}

/// No command has more than so much.
#[test]
fn a_large_picture_goes_in_pieces() {
    let (mut context, gpu, _texture) = bound(context());
    let one = some_image();
    // Of which two and a half times as many as go at a time are there.
    let width = 1000;
    let many = MAX_DATA_BYTES / width;
    let row = vec![3; width];
    let rows = vec![&row[..]; 2 * many + many / 2];
    let half = vec![&row[..width / 2]; rows.len().div_ceil(2)];
    let size = Size::new(width as u32, rows.len() as u32);
    let video = Video {
        size,
        rotation: VideoRotation::None,
        planes: Some([rows, half.clone(), half]),
        ..video(&one, None)
    };
    let of = image([size.width, size.height].map(u32::cast_signed));
    let sent = heard(&mut context, &gpu, |context| {
        assert!(context.tex_image_of_video(&of, to_all(RGBA), &video));
    });
    let (all, colors) = (many * width, size.height.div_ceil(2) as usize * width / 2);
    let of = format!("{width}x{}", size.height);
    let pieces = [
        format!("{of} 0 from 0: {all} from 3 to 3"),
        format!("{of} 0 from {many}: {all} from 3 to 3"),
        format!("{of} 0 from {}: {} from 3 to 3", 2 * many, many / 2 * width),
        format!("{of} 1 from 0: {colors} from 3 to 3"),
        format!("{of} 2 from 0: {colors} from 3 to 3"),
    ];
    assert_eq!(sent[..5], pieces);
}

/// Others are images as any: nothing is sent of them.
#[test]
fn only_what_the_gpu_makes_the_same_is_left_to_it() {
    let one = some_image();
    let takes = |of: Image, by: By, change: &dyn Fn(&mut Context)| {
        let (mut context, gpu, _texture) = bound(context_2());
        change(&mut context);
        context.send();
        gpu.told();
        gpu.process().on_gpu = vec![one.id];
        let mut is_so = [None, planes()].map(|planes| {
            let is_taken = context.tex_image_of_video(&of, by, &video(&one, planes));
            context.send();
            assert_eq!(is_taken, !gpu.told().is_empty());
            is_taken
        });
        assert_eq!(is_so[0], is_so[1]);
        assert!(errors(&mut context).is_empty());
        std::mem::take(&mut is_so[0])
    };
    let right = image([3, 5]);
    let nothing = |_: &mut Context| {};
    assert!(takes(right, to_all(RGBA), &nothing));
    assert!(takes(
        right,
        to_all(gl::SRGB8_ALPHA8.cast_signed()),
        &nothing
    ));
    assert!(takes(right, from(0, 0), &nothing));
    let rgb = Image {
        format: gl::RGB,
        ..right
    };
    assert!(takes(rgb, to_all(gl::RGB as i32), &nothing));

    assert!(!takes(right, from(-1, 0), &nothing));
    for size in [[5, 3], [3, 4], [2, 5]] {
        assert!(!takes(image(size), to_all(RGBA), &nothing), "{size:?}");
    }
    let of = |change: &dyn Fn(&mut Image)| {
        let mut image = right;
        change(&mut image);
        takes(image, to_all(RGBA), &nothing)
    };
    assert!(!of(&|image| image.format = gl::RED));
    assert!(!of(&|image| image.kind = gl::UNSIGNED_SHORT_4_4_4_4));
    assert!(!of(&|image| image.kind = gl::FLOAT));
    assert!(!of(
        &|image| image.place.target = gl::TEXTURE_CUBE_MAP_POSITIVE_X
    ));
    assert!(!of(&|image| image.place.is_deep = true));
    assert!(!of(&|image| image.place.size[2] = 2));

    let store = |name, value| {
        takes(right, to_all(RGBA), &move |context: &mut Context| {
            context.pixel_store(name, value);
        })
    };
    assert!(!store(gl::UNPACK_SKIP_PIXELS, 1));
    assert!(!store(gl::UNPACK_SKIP_ROWS, 1));
    // These are of arrays alone, and a picture has no alpha.
    assert!(store(gl::UNPACK_ALIGNMENT, 8));
    assert!(store(gl::UNPACK_PREMULTIPLY_ALPHA_WEBGL, 1));

    let p3 =
        |context: &mut Context| context.set_unpack_color_space(PredefinedColorSpace::DisplayP3);
    assert!(!takes(right, to_all(RGBA), &p3));
    assert!(takes(right, to_all(RGBA), &|context| {
        p3(context);
        context.pixel_store(gl::UNPACK_COLORSPACE_CONVERSION_WEBGL, gl::NONE as i32);
    }));
}

/// It went with its decoder, or its pixels were read meanwhile: it is one in memory then.
#[test]
fn one_that_the_gpu_hasnt_any_more_is_an_image() {
    let (mut context, gpu, _texture) = bound(context());
    let one = some_image();
    for _ in 0..2 {
        let sent = heard(&mut context, &gpu, |context| {
            let of = image([3, 5]);
            assert!(!context.tex_image_of_video(&of, to_all(RGBA), &video(&one, None)));
        });
        assert_eq!(sent, [format!("video false {}", converted(false))]);
    }
    let loses = |context: &mut Context| {
        let of = image([3, 5]);
        assert!(!context.tex_image_of_video(&of, to_all(RGBA), &video(&one, None)));
    };
    context.lose_by_page();
    assert_eq!(heard(&mut context, &gpu, loses), Vec::<String>::new());
}

/// As with a video's, for each way that it is to be.
#[test]
fn the_gpu_hears_of_a_canvas_once() {
    let (mut context, gpu, _texture) = bound(context());
    let (one, other) = (some_image(), some_image());
    gpu.process().on_gpu = vec![one.id, other.id];
    let is = |context: &mut Context, canvas: &ImageData, unpack: &Unpack| {
        assert!(context.tex_image_of_canvas(&image([1, 1]), to_all(RGBA), canvas, unpack));
    };
    let flipped = Unpack {
        is_flipped: true,
        ..UPRIGHT
    };
    let premultiplied = Unpack {
        is_premultiplied: true,
        ..UPRIGHT
    };
    let all = heard(&mut context, &gpu, |context| {
        // What was called before is about the picture before.
        context.run(&Command::Flush);
        for unpack in [&UPRIGHT, &flipped, &premultiplied] {
            is(context, &one, unpack);
            is(context, &one, unpack);
        }
        is(context, &other, &premultiplied);
        let of = By::TexSubImage { at: [1, 2, 0] };
        let of_part = context.tex_image_of_canvas(&image([1, 1]), of, &other, &premultiplied);
        assert!(of_part);
    });
    let ready = |is_flipped, is_unpremultiplied| {
        let conversion = CanvasConversion {
            is_flipped,
            is_unpremultiplied,
        };
        format!("canvas true {conversion:?}")
    };
    let made = || "TexImage All [1, 1, 1] Picture".to_owned();
    let wanted = [
        "Flush".into(),
        ready(false, true),
        made(),
        made(),
        ready(true, true),
        made(),
        made(),
        ready(false, false),
        made(),
        made(),
        ready(false, false),
        made(),
        "TexSubImage All [1, 2, 0] [1, 1, 1] Picture".into(),
    ];
    assert_eq!(all, wanted);
}

/// It is an image as any other if the GPU can't make it the same, or hasn't it.
#[test]
fn only_a_canvas_that_the_gpu_has_is_left_to_it() {
    let canvas = some_image();
    let takes = |of: Image, by: By, unpack: Unpack, change: &dyn Fn(&mut Context)| {
        let (mut context, gpu, _texture) = bound(context_2());
        change(&mut context);
        context.send();
        gpu.told();
        gpu.process().on_gpu = vec![canvas.id];
        let is_taken = context.tex_image_of_canvas(&of, by, &canvas, &unpack);
        context.send();
        assert_eq!(is_taken, !gpu.told().is_empty());
        assert!(errors(&mut context).is_empty());
        is_taken
    };
    let right = image([1, 1]);
    let nothing = |_: &mut Context| {};
    assert!(takes(right, to_all(RGBA), UPRIGHT, &nothing));
    assert!(takes(right, from(0, 0), UPRIGHT, &nothing));
    assert!(!takes(right, from(0, -1), UPRIGHT, &nothing));
    assert!(!takes(image([1, 2]), to_all(RGBA), UPRIGHT, &nothing));
    let float = Image {
        kind: gl::FLOAT,
        ..right
    };
    assert!(!takes(float, to_all(RGBA), UPRIGHT, &nothing));
    assert!(!takes(right, to_all(RGBA), UPRIGHT, &|context| {
        context.pixel_store(gl::UNPACK_SKIP_ROWS, 1);
    }));
    // Colors of files alone may be left as they are.
    let p3 = Unpack {
        color_space: PredefinedColorSpace::DisplayP3,
        keeps_files_colors: true,
        ..UPRIGHT
    };
    assert!(!takes(right, to_all(RGBA), p3, &nothing));

    let (mut context, gpu, _texture) = bound(context());
    let mut is_taken =
        |canvas: &ImageData| context.tex_image_of_canvas(&right, to_all(RGBA), canvas, &UPRIGHT);
    assert!(!is_taken(&canvas));
    assert!(!is_taken(&canvas), "it is asked for again");
    assert_eq!(gpu.told().len(), 2);
}
