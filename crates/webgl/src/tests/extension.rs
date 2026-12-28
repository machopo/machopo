//! Of what a page has only once it asked for it.

use super::*;
use crate::object::{Framebuffer, Texture, VertexArray};

const FLAT: u32 = gl::TEXTURE_2D;
const TARGET: u32 = gl::FRAMEBUFFER;
const STORE: u32 = gl::RENDERBUFFER;

/// A context that has `extensions` on, of which the GPU process was told.
fn with(extensions: &[Extension]) -> (Context, Fake) {
    let (mut context, gpu) = context();
    for extension in extensions {
        assert_eq!(context.enable_extension(extension.name()), Some(*extension));
    }
    context.send();
    gpu.told();
    (context, gpu)
}

/// The same with a texture, which is bound.
fn with_texture(extensions: &[Extension]) -> (Context, Fake, Texture) {
    let (mut context, gpu) = with(extensions);
    let texture = context.create_texture();
    assert!(context.bind_texture(FLAT, Some(&texture)));
    context.send();
    gpu.told();
    (context, gpu, texture)
}

/// The same with a framebuffer and a renderbuffer.
fn with_framebuffer(extensions: &[Extension]) -> (Context, Fake, Framebuffer) {
    let (mut context, gpu, _) = with_texture(extensions);
    let framebuffer = context.create_framebuffer();
    assert!(context.bind_framebuffer(TARGET, Some(&framebuffer)));
    let renderbuffer = context.create_renderbuffer();
    assert!(context.bind_renderbuffer(STORE, Some(&renderbuffer)));
    // It stays, as nothing here is let go.
    std::mem::forget(renderbuffer);
    context.send();
    gpu.told();
    (context, gpu, framebuffer)
}

fn image(width: i32, height: i32, format: u32, kind: u32) -> Image {
    Image {
        place: flat(FLAT, 0, width, height),
        format,
        kind,
    }
}

/// What the GPU process is told as a page asks for `name`, and whether it has that then.
pub(super) fn asked(
    context: &mut Context,
    gpu: &Fake,
    name: &str,
) -> (Option<Extension>, Vec<Extension>) {
    let extension = context.enable_extension(name);
    context.send();
    let is_told =
        |one: &&Extension, told: &String| *told == format!("EnableExtension({:?})", **one);
    let one = |told: String| {
        *Extension::ALL
            .iter()
            .find(|one| is_told(one, &told))
            .unwrap()
    };
    (extension, gpu.told().into_iter().map(one).collect())
}

#[test]
fn a_page_has_an_extension_once_it_asks() {
    let (mut context, gpu) = context();
    let names: Vec<_> = context.supported_extensions().unwrap().collect();
    assert_eq!(names.len(), 38);
    assert_eq!(names[0], "ANGLE_instanced_arrays");
    assert!(!context.has_extension(Extension::ExtSrgb));
    let its = (Some(Extension::ExtSrgb), vec![Extension::ExtSrgb]);
    assert_eq!(asked(&mut context, &gpu, "exT_sRGb"), its);
    assert!(context.has_extension(Extension::ExtSrgb));
    // It is told once.
    let again = (Some(Extension::ExtSrgb), vec![]);
    assert_eq!(asked(&mut context, &gpu, "EXT_sRGB"), again);
    for other in [
        "",
        "EXT_sRG",
        "EXT_sRGBA",
        "GL_EXT_sRGB",
        "EXT_disjoint_timer_query",
    ] {
        assert_eq!(asked(&mut context, &gpu, other), (None, vec![]));
    }
    assert_eq!(errors(&mut context), NONE);
    gpu.process().loss = Some(Loss::Gpu);
    context.is_lost_now();
    assert_eq!(context.enable_extension("EXT_sRGB"), None);
    assert!(context.supported_extensions().is_none());
}

#[test]
fn a_context_has_what_its_gpu_does() {
    let some = [Extension::OesTextureFloat, Extension::ExtFloatBlend];
    let created = Created {
        extensions: some.into_iter().collect(),
        has_astc_hdr: true,
        ..created()
    };
    let gpu = Fake::default();
    let near = Box::new(gpu.clone());
    let mut context = Context::new(near, WebGlVersion::One, created, ATTRIBUTES, CANVAS);
    let names: Vec<_> = context.supported_extensions().unwrap().collect();
    assert_eq!(names, ["EXT_float_blend", "OES_texture_float"]);
    assert_eq!(context.enable_extension("EXT_sRGB"), None);
    // One brings what there is of others.
    let told = asked(&mut context, &gpu, "OES_texture_float");
    assert_eq!(told, (Some(some[0]), some.to_vec()));
    assert!(!context.has_extension(Extension::WebglColorBufferFloat));
    assert!(context.has_astc_hdr() && !super::context().0.has_astc_hdr());
}

#[test]
fn some_bring_others() {
    use Extension as E;
    for (name, all) in [
        (
            "OES_texture_float",
            vec![
                E::OesTextureFloat,
                E::WebglColorBufferFloat,
                E::ExtFloatBlend,
            ],
        ),
        (
            "OES_texture_half_float",
            vec![E::OesTextureHalfFloat, E::ExtColorBufferHalfFloat],
        ),
        (
            "WEBGL_color_buffer_float",
            vec![E::WebglColorBufferFloat, E::ExtFloatBlend],
        ),
        (
            "WEBGL_multi_draw",
            vec![E::WebglMultiDraw, E::AngleInstancedArrays],
        ),
    ] {
        let (mut context, gpu) = context();
        let told = asked(&mut context, &gpu, name);
        assert_eq!(told, (Some(all[0]), all));
    }
    // And each of the rest only itself.
    for extension in all_of(WebGlVersion::One) {
        let (mut context, gpu) = context();
        let (_, told) = asked(&mut context, &gpu, extension.name());
        assert_eq!(told[0], extension);
        let is_more = matches!(
            extension,
            E::OesTextureFloat
                | E::OesTextureHalfFloat
                | E::WebglColorBufferFloat
                | E::WebglMultiDraw
        );
        assert_eq!(told.len() > 1, is_more, "{extension:?}");
    }
}

/// Which each is, once a page has the extension that brings it: before, it is wrong to ask.
#[test]
fn an_extensions_numbers_are_told_with_it() {
    use Extension as E;
    let (number, enumerator) = (Parameter::Number(3), Parameter::Enum(3));
    let (float, bool) = (Parameter::Float(1.5), Parameter::Bool(true));
    for (extension, name, wanted) in [
        (E::ExtClipControl, gl::CLIP_ORIGIN, enumerator.clone()),
        (E::ExtClipControl, gl::CLIP_DEPTH_MODE, enumerator.clone()),
        (E::ExtDepthClamp, gl::DEPTH_CLAMP, bool.clone()),
        (E::WebglDrawBuffers, gl::DRAW_BUFFER0, enumerator.clone()),
        (E::WebglDrawBuffers, gl::DRAW_BUFFER15, enumerator.clone()),
        (
            E::OesStandardDerivatives,
            gl::FRAGMENT_SHADER_DERIVATIVE_HINT,
            enumerator.clone(),
        ),
        (
            E::WebglDrawBuffers,
            gl::MAX_COLOR_ATTACHMENTS,
            number.clone(),
        ),
        (E::WebglDrawBuffers, gl::MAX_DRAW_BUFFERS, number.clone()),
        (
            E::WebglBlendFuncExtended,
            gl::MAX_DUAL_SOURCE_DRAW_BUFFERS,
            number,
        ),
        (
            E::ExtTextureFilterAnisotropic,
            gl::MAX_TEXTURE_MAX_ANISOTROPY,
            float.clone(),
        ),
        (E::WebglPolygonMode, gl::POLYGON_MODE, enumerator),
        (E::ExtPolygonOffsetClamp, gl::POLYGON_OFFSET_CLAMP, float),
        (E::WebglPolygonMode, gl::POLYGON_OFFSET_LINE, bool),
        (
            E::WebglDebugRendererInfo,
            gl::UNMASKED_RENDERER,
            Parameter::Text("Renderer".into()),
        ),
        (
            E::WebglDebugRendererInfo,
            gl::UNMASKED_VENDOR,
            Parameter::Text("Vendor".into()),
        ),
    ] {
        let mut others = all_of(WebGlVersion::One);
        others.retain(|one| *one != extension);
        let (mut context, gpu) = with(&others);
        gpu.process().integers = vec![3];
        gpu.process().floats = vec![1.5];
        assert_eq!(context.parameter(name), Parameter::None, "{name:#x}");
        assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
        assert!(gpu.process().asked.is_empty());
        context.enable_extension(extension.name());
        assert_eq!(context.parameter(name), wanted, "{name:#x}");
        assert_eq!(errors(&mut context), NONE);
    }
}

/// A capability, a texture's parameter and an attribute's.
#[test]
fn an_extensions_states_are_set_with_it() {
    use Extension as E;
    for (extension, capability) in [
        (E::ExtDepthClamp, gl::DEPTH_CLAMP),
        (E::WebglPolygonMode, gl::POLYGON_OFFSET_LINE),
    ] {
        let (mut context, gpu) = with(&[E::ExtSrgb]);
        let enable = |context: &mut Context| {
            context.plain(Plain::Enable { capability });
            context.send();
            (gpu.told().len(), errors(context))
        };
        assert_eq!(enable(&mut context), (0, vec![gl::INVALID_ENUM]));
        context.enable_extension(extension.name());
        assert_eq!(enable(&mut context), (2, vec![]));
    }

    let (mut context, gpu, _its) = with_texture(&[]);
    let name = gl::TEXTURE_MAX_ANISOTROPY;
    let target = FLAT;
    gpu.process().floats = vec![4.0];
    context.enable_extension("EXT_texture_filter_anisotropic");
    let value = 4.0;
    context.plain(Plain::TexParameterf {
        target,
        name,
        value,
    });
    assert_eq!(context.tex_parameter(target, name), Parameter::Float(4.0));
    assert_eq!(gpu.told().len(), 2);
    let asked = format!("Floats({:?})", Numbers::OfTexture { target, name });
    assert_eq!(gpu.process().asked, [asked]);

    gpu.process().integers = vec![2];
    let name = gl::VERTEX_ATTRIB_ARRAY_DIVISOR;
    assert_eq!(context.attribute_parameter(1, name), Parameter::None);
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    context.enable_extension("ANGLE_instanced_arrays");
    let told = context.attribute_parameter(1, name);
    assert_eq!(told, Parameter::Number(2));
    assert_eq!(errors(&mut context), NONE);
}

/// What `texImage2D` and `texSubImage2D` say to pixels of `format` and `kind` in an `array`
/// of so many bytes.
fn uploaded(
    context: &mut Context,
    gpu: &Fake,
    of: Image,
    array: ArrayKind,
    len: usize,
) -> [(Vec<u32>, usize); 2] {
    let bytes = vec![0; len];
    let pixels = Some((array, &bytes[..]));
    let result = |context: &mut Context| {
        context.send();
        (errors(context), gpu.told().len())
    };
    context.tex_image(of, to_all(of.format as i32), in_array(pixels));
    let first = result(context);
    context.tex_image(of, from(0, 0), in_array(pixels));
    [first, result(context)]
}

#[test]
fn pixels_are_of_more_kinds() {
    use Extension as E;
    let (float, half) = (gl::FLOAT, gl::HALF_FLOAT_OES);
    let fine = [(vec![], 1), (vec![], 1)];
    let wrong = |error| [(vec![error], 0), (vec![error], 0)];
    let every = [
        ArrayKind::Uint8,
        ArrayKind::Uint8Clamped,
        ArrayKind::Uint16,
        ArrayKind::Uint32,
        ArrayKind::Float32,
        ArrayKind::Other,
    ];
    let bytes: &[ArrayKind] = &every[..2];
    for (extension, format, kind, arrays, len) in [
        (E::OesTextureFloat, gl::ALPHA, float, &every[4..5], 4),
        (E::OesTextureFloat, gl::LUMINANCE, float, &every[4..5], 4),
        (
            E::OesTextureFloat,
            gl::LUMINANCE_ALPHA,
            float,
            &every[4..5],
            8,
        ),
        (E::OesTextureFloat, gl::RGB, float, &every[4..5], 12),
        (E::OesTextureFloat, gl::RGBA, float, &every[4..5], 16),
        (E::OesTextureHalfFloat, gl::ALPHA, half, &every[2..3], 2),
        (E::OesTextureHalfFloat, gl::LUMINANCE, half, &every[2..3], 2),
        (
            E::OesTextureHalfFloat,
            gl::LUMINANCE_ALPHA,
            half,
            &every[2..3],
            4,
        ),
        (E::OesTextureHalfFloat, gl::RGB, half, &every[2..3], 6),
        (E::OesTextureHalfFloat, gl::RGBA, half, &every[2..3], 8),
        (E::ExtSrgb, gl::SRGB, gl::UNSIGNED_BYTE, bytes, 3),
        (E::ExtSrgb, gl::SRGB_ALPHA, gl::UNSIGNED_BYTE, bytes, 4),
    ] {
        let mut others = all_of(WebGlVersion::One);
        others.retain(|one| *one != extension);
        let (mut context, gpu, _its) = with_texture(&others);
        let of = image(1, 1, format, kind);
        let [first, second] = uploaded(&mut context, &gpu, of, arrays[0], len);
        let as_internal = if extension == E::ExtSrgb {
            gl::INVALID_VALUE
        } else {
            gl::INVALID_ENUM
        };
        assert_eq!(first, (vec![as_internal], 0), "{format:#x} {kind:#x}");
        assert_eq!(second, (vec![gl::INVALID_ENUM], 0), "{format:#x} {kind:#x}");
        context.enable_extension(extension.name());
        context.send();
        gpu.told();
        for array in every {
            let its = uploaded(&mut context, &gpu, of, array, len);
            let wanted = if arrays.contains(&array) {
                fine.clone()
            } else {
                wrong(gl::INVALID_OPERATION)
            };
            assert_eq!(its, wanted, "{format:#x} {kind:#x} {array:?}");
        }
        let short = uploaded(&mut context, &gpu, of, arrays[0], len - 1);
        assert_eq!(short, wrong(gl::INVALID_OPERATION));
        // Nothing is so of several of them.
        let shorts = image(1, 1, format, gl::UNSIGNED_SHORT);
        let its = uploaded(&mut context, &gpu, shorts, ArrayKind::Uint16, 64);
        assert_eq!(its, wrong(gl::INVALID_OPERATION));
    }
    let (mut context, gpu, _its) = with_texture(&[E::ExtSrgb, E::OesTextureFloat]);
    for (format, kind) in [
        (gl::SRGB, float),
        (gl::SRGB_ALPHA, gl::UNSIGNED_SHORT_4_4_4_4),
    ] {
        let of = image(1, 1, format, kind);
        let its = uploaded(&mut context, &gpu, of, ArrayKind::Float32, 64);
        assert_eq!(its, wrong(gl::INVALID_OPERATION));
        // Nor is it copied to from what is drawn.
        context.copy_tex_image(flat(FLAT, 0, 1, 1), format, [0, 0], 0);
        assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    }
}

/// A page has them only to draw to, and to read in a shader.
#[test]
fn a_texture_of_depths_comes_without_pixels() {
    let (mut context, gpu, _its) = with_texture(&[]);
    let depth = image(4, 4, gl::DEPTH_COMPONENT, gl::UNSIGNED_SHORT);
    let told = |context: &mut Context| {
        context.send();
        (errors(context), gpu.told())
    };
    let empty = |context: &mut Context, of: Image| {
        context.tex_image(of, to_all(of.format as i32), in_array(None));
    };
    empty(&mut context, depth);
    assert_eq!(told(&mut context), (vec![gl::INVALID_VALUE], vec![]));
    let as_kind = image(4, 4, gl::RGBA, gl::UNSIGNED_INT);
    empty(&mut context, as_kind);
    assert_eq!(told(&mut context), (vec![gl::INVALID_ENUM], vec![]));
    context.enable_extension("WEBGL_depth_texture");
    told(&mut context);
    let is_made = (vec![], vec!["TexImage All [4, 4, 1] Zeros".to_owned()]);
    let operation = (vec![gl::INVALID_OPERATION], vec![]);
    for (format, kind, array) in [
        (gl::DEPTH_COMPONENT, gl::UNSIGNED_SHORT, ArrayKind::Uint16),
        (gl::DEPTH_COMPONENT, gl::UNSIGNED_INT, ArrayKind::Uint32),
        (gl::DEPTH_STENCIL, gl::UNSIGNED_INT_24_8, ArrayKind::Uint32),
    ] {
        let of = image(4, 4, format, kind);
        empty(&mut context, of);
        assert_eq!(told(&mut context), is_made);
        let bytes = [0; 64];
        let pixels = Some((array, &bytes[..]));
        context.tex_image(of, to_all(format as i32), in_array(pixels));
        assert_eq!(told(&mut context), operation);
        context.tex_image(of, from(0, 0), in_array(pixels));
        assert_eq!(told(&mut context), operation);
        assert_eq!(context.takes_source(&of, from(0, 0)), None);
        assert_eq!(told(&mut context), operation);
        let place = flat(FLAT, 1, 4, 4);
        empty(&mut context, Image { place, ..of });
        assert_eq!(told(&mut context), operation);
        context.copy_tex_image(flat(FLAT, 0, 1, 1), format, [0, 0], 0);
        assert_eq!(told(&mut context), (vec![gl::INVALID_ENUM], vec![]));
    }
    for (format, kind) in [
        (gl::DEPTH_COMPONENT, gl::UNSIGNED_INT_24_8),
        (gl::DEPTH_STENCIL, gl::UNSIGNED_INT),
        (gl::DEPTH_COMPONENT, gl::UNSIGNED_BYTE),
        (gl::RGBA, gl::UNSIGNED_INT),
    ] {
        empty(&mut context, image(4, 4, format, kind));
        assert_eq!(told(&mut context), operation, "{format:#x} {kind:#x}");
    }
    let area = Area {
        x: 0,
        y: 0,
        width: 1,
        height: 1,
        format: gl::RGBA,
        kind: gl::UNSIGNED_SHORT,
    };
    context.read_pixels(area, Some((ArrayKind::Uint16, 0..64)));
    assert_eq!(told(&mut context), (vec![gl::INVALID_ENUM], vec![]));
}

fn halves(all: &[f32]) -> Vec<u8> {
    let bytes = |one: &f32| half::f16::from_f32(*one).to_ne_bytes();
    all.iter().flat_map(bytes).collect()
}

fn floats(all: &[f32]) -> Vec<u8> {
    all.iter().flat_map(|one| one.to_ne_bytes()).collect()
}

/// An image is had as floats up to 1, and as it is where a texture has its colors so.
#[test]
fn an_image_is_packed_as_floats() {
    let (mut context, gpu, _its) = with_texture(&[
        Extension::OesTextureFloat,
        Extension::OesTextureHalfFloat,
        Extension::ExtSrgb,
    ]);
    let pixel = [255, 51, 0, 102];
    let [red, green, blue, alpha] = [1.0, 0.2, 0.0, 0.4];
    for (format, parts) in [
        (gl::ALPHA, vec![alpha]),
        (gl::LUMINANCE, vec![red]),
        (gl::LUMINANCE_ALPHA, vec![red, alpha]),
        (gl::RGB, vec![red, green, blue]),
        (gl::RGBA, vec![red, green, blue, alpha]),
    ] {
        for (kind, wanted) in [
            (gl::FLOAT, floats(&parts)),
            (gl::HALF_FLOAT_OES, halves(&parts)),
        ] {
            let source = Source {
                width: 1,
                height: 1,
                pixels: &pixel,
                is_flipped: false,
            };
            context.tex_image_of(image(1, 1, format, kind), to_all(format as i32), source);
            context.send();
            let wanted = format!("TexImage All [1, 1, 1] {wanted:?}");
            assert_eq!(gpu.told(), [wanted], "{format:#x} {kind:#x}");
        }
    }
    for (format, wanted) in [(gl::SRGB, &pixel[..3]), (gl::SRGB_ALPHA, &pixel[..])] {
        let source = Source {
            width: 1,
            height: 1,
            pixels: &pixel,
            is_flipped: false,
        };
        let of = image(1, 1, format, gl::UNSIGNED_BYTE);
        context.tex_image_of(of, to_all(format as i32), source);
        context.send();
        let wanted = format!("TexImage All [1, 1, 1] {wanted:?}");
        assert_eq!(gpu.told(), [wanted], "{format:#x}");
    }
    assert_eq!(errors(&mut context), NONE);
}

#[test]
fn floats_are_multiplied_by_their_alpha() {
    let (mut context, gpu, _its) = with_texture(&[
        Extension::OesTextureFloat,
        Extension::OesTextureHalfFloat,
        Extension::ExtSrgb,
    ]);
    context.pixel_store(gl::UNPACK_PREMULTIPLY_ALPHA_WEBGL, 1);
    let (four, product) = (&[2.0, -1.0, 8.0, 0.5], &[1.0, -0.5, 4.0, 0.5]);
    let (two, of_two) = (&[4.0, 0.25], &[1.0, 0.25]);
    let array = ArrayKind::Float32;
    for (format, kind, array, from, to) in [
        (gl::RGBA, gl::FLOAT, array, floats(four), floats(product)),
        (
            gl::LUMINANCE_ALPHA,
            gl::FLOAT,
            array,
            floats(two),
            floats(of_two),
        ),
        (gl::ALPHA, gl::FLOAT, array, floats(&[2.0]), floats(&[2.0])),
        (
            gl::RGBA,
            gl::HALF_FLOAT_OES,
            ArrayKind::Uint16,
            halves(four),
            halves(product),
        ),
        (
            gl::LUMINANCE_ALPHA,
            gl::HALF_FLOAT_OES,
            ArrayKind::Uint16,
            halves(two),
            halves(of_two),
        ),
        (
            gl::SRGB_ALPHA,
            gl::UNSIGNED_BYTE,
            ArrayKind::Uint8,
            vec![255, 0, 128, 128],
            vec![128, 0, 64, 128],
        ),
    ] {
        let of = image(1, 1, format, kind);
        context.tex_image(of, to_all(format as i32), in_array(Some((array, &from))));
        context.send();
        let wanted = format!("TexImage All [1, 1, 1] {to:?}");
        assert_eq!(gpu.told(), [wanted], "{format:#x} {kind:#x}");
    }
}

#[test]
fn floats_are_read_as_such() {
    use Extension as E;
    let read = |context: &mut Context, format, kind, array, len| {
        let area = Area {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            format,
            kind,
        };
        let read = context.read_pixels(area, Some((array, 0..len)));
        let len = read.first().map(|read| {
            let mut rows = read.rows();
            rows.next().unwrap().1.len()
        });
        (len, errors(context))
    };
    let enumerator = (None, vec![gl::INVALID_ENUM]);
    let operation = (None, vec![gl::INVALID_OPERATION]);
    let (whole, half) = (ArrayKind::Float32, ArrayKind::Uint16);
    for (on, has_floats, has_halves) in [
        (
            &[E::WebglColorBufferFloat, E::ExtColorBufferHalfFloat][..],
            false,
            false,
        ),
        (&[E::OesTextureFloat], true, false),
        (&[E::OesTextureHalfFloat], true, true),
    ] {
        let (mut context, gpu) = with(on);
        gpu.process().drawn = Some([1, 1]);
        for (kind, has, array, other, len) in [
            (gl::FLOAT, has_floats, whole, half, 16),
            (gl::HALF_FLOAT_OES, has_halves, half, whole, 8),
        ] {
            let its = read(&mut context, gl::RGBA, kind, array, len);
            if has {
                assert_eq!(its, (Some(len), vec![]), "{on:?} {kind:#x}");
                assert_eq!(read(&mut context, gl::RGBA, kind, other, len), operation);
                let short = read(&mut context, gl::RGBA, kind, array, len - 1);
                assert_eq!(short, operation);
                let without = read(&mut context, gl::RGB, kind, array, len);
                assert_eq!(without, (Some(len / 4 * 3), vec![]));
            } else {
                assert_eq!(its, enumerator, "{on:?} {kind:#x}");
            }
        }
    }
}

/// Each format has its pixels in blocks of its own.
#[test]
fn a_texture_has_as_many_blocks_as_its_size_needs() {
    use Extension as E;
    let (mut context, gpu, _its) = with_texture(&[]);
    let mut all = Vec::new();
    // Of each: the first format, and how many bytes each of them has for 36 by 55 pixels: no
    // two sizes of a block, nor one on its side, have as many of those.
    let half = 9 * 14 * 8;
    let whole = 2 * half;
    let astc = |wide: usize, high: usize| 36usize.div_ceil(wide) * 55usize.div_ceil(high) * 16;
    let astcs: Vec<usize> = [
        (4, 4),
        (5, 4),
        (5, 5),
        (6, 5),
        (6, 6),
        (8, 5),
        (8, 6),
        (8, 8),
        (10, 5),
        (10, 6),
        (10, 8),
        (10, 10),
        (12, 10),
        (12, 12),
    ]
    .map(|(wide, high)| astc(wide, high))
    .to_vec();
    for (extension, first, sizes) in [
        (E::ExtTextureCompressionBptc, 0x8E8C, vec![whole; 4]),
        (
            E::ExtTextureCompressionRgtc,
            0x8DBB,
            vec![half, half, whole, whole],
        ),
        (E::WebglCompressedTextureAstc, 0x93B0, astcs.clone()),
        (E::WebglCompressedTextureAstc, 0x93D0, astcs),
        (
            E::WebglCompressedTextureEtc,
            0x9270,
            vec![
                half, half, whole, whole, half, half, half, half, whole, whole,
            ],
        ),
        (E::WebglCompressedTextureEtc1, 0x8D64, vec![half]),
        (
            E::WebglCompressedTexturePvrtc,
            0x8C00,
            vec![half, 5 * 14 * 8, half, 5 * 14 * 8],
        ),
        (
            E::WebglCompressedTextureS3tc,
            0x83F0,
            vec![half, half, whole, whole],
        ),
        (
            E::WebglCompressedTextureS3tcSrgb,
            0x8C4C,
            vec![half, half, whole, whole],
        ),
    ] {
        let formats: Vec<u32> = (first..).take(sizes.len()).collect();
        // One extension has two rows of them here.
        let is_new = !context.has_extension(extension);
        for format in formats.iter().copied().filter(|_| is_new) {
            context.compressed_tex_image(flat(FLAT, 0, 4, 4), format, 0, in_blocks(&[0; 16]));
            assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
            context.compressed_tex_sub_image(
                flat(FLAT, 0, 4, 4),
                [0, 0, 0],
                format,
                in_blocks(&[0; 16]),
            );
            assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
            let of = image(1, 1, gl::RGBA, gl::UNSIGNED_BYTE);
            context.tex_image(of, to_all(format as i32), in_array(None));
            assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
        }
        context.enable_extension(extension.name());
        context.send();
        gpu.told();
        for (format, size) in formats.iter().copied().zip(sizes) {
            let blocks = vec![7; size + 1];
            let seen = |blocks: &[u8]| super::seen(blocks);
            context.compressed_tex_image(
                flat(FLAT, 1, 36, 55),
                format,
                2,
                in_blocks(&blocks[..size]),
            );
            context.compressed_tex_sub_image(
                flat(FLAT, 1, 36, 55),
                [4, 8, 0],
                format,
                in_blocks(&blocks[..size]),
            );
            for wrong in [size - 1, size + 1] {
                let blocks = &blocks[..wrong];
                context.compressed_tex_image(flat(FLAT, 1, 36, 55), format, 2, in_blocks(blocks));
            }
            context.send();
            let its = seen(&blocks[..size]);
            let told = [
                format!("CompressedTexImage 1 {format:#x} [36, 55, 1] 2 {its}"),
                format!("CompressedTexSubImage 1 [4, 8, 0] [36, 55, 1] {format:#x} {its}"),
                format!("CompressedTexImage 1 {format:#x} [36, 55, 1] 2 [0]"),
                format!("CompressedTexImage 1 {format:#x} [36, 55, 1] 2 [0]"),
            ];
            assert_eq!(gpu.told(), told);
            let of = image(1, 1, gl::RGBA, gl::UNSIGNED_BYTE);
            context.tex_image(of, to_all(format as i32), in_array(None));
            assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
        }
        all.extend(&formats);
        if first != 0x93B0 {
            let told = context.parameter(gl::COMPRESSED_TEXTURE_FORMATS);
            let mut wanted = all.clone();
            wanted.sort_unstable();
            let Parameter::Enums(mut told) = told else {
                panic!("{told:?}");
            };
            told.sort_unstable();
            assert_eq!(told, wanted);
        }
        let end = first + u32::try_from(formats.len()).unwrap();
        for beyond in [first - 1, end] {
            if !all.contains(&beyond) {
                context.compressed_tex_image(flat(FLAT, 0, 4, 4), beyond, 0, in_blocks(&[0; 16]));
                assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
            }
        }
    }
    assert_eq!(all.len(), 59);
}

/// ANGLE says what is wrong with them.
#[test]
fn blocks_that_no_texture_has_go_without() {
    let (mut context, gpu, _its) = with_texture(&[
        Extension::WebglCompressedTextureS3tc,
        Extension::WebglCompressedTexturePvrtc,
    ]);
    let blocks = [1; 64];
    let mut told = |format, [width, height]: [i32; 2], len: usize| {
        context.compressed_tex_image(
            flat(FLAT, 0, width, height),
            format,
            0,
            in_blocks(&blocks[..len]),
        );
        context.send();
        assert_eq!(errors(&mut context), NONE);
        let told = gpu.told().pop().unwrap();
        told.split_once("0 [")
            .unwrap()
            .1
            .split_once("] 0 ")
            .unwrap()
            .1
            .to_owned()
    };
    let (s3tc, pvrtc) = (0x83F0, 0x8C00);
    let as_it_is = |len| format!("{:?}", vec![1; len]);
    let none = "[0]";
    assert_eq!(told(s3tc, [0, 4], 0), "[]");
    assert_eq!(told(s3tc, [4, 0], 0), "[]");
    assert_eq!(told(s3tc, [0, 4], 8), none);
    assert_eq!(told(s3tc, [-4, 4], 0), none);
    assert_eq!(told(s3tc, [4, -4], 8), none);
    assert_eq!(told(s3tc, [1, 1], 8), as_it_is(8));
    assert_eq!(told(s3tc, [i32::MAX, i32::MAX], 8), none);
    // At least two a side.
    assert_eq!(told(pvrtc, [1, 1], 32), as_it_is(32));
    assert_eq!(told(pvrtc, [1, 1], 8), none);
    assert_eq!(told(pvrtc, [0, 0], 0), "[]");
    let large = vec![1; 2052 / 4 * 8];
    context.compressed_tex_image(flat(FLAT, 0, 4, 2048), s3tc, 0, in_blocks(&large[8..]));
    context.compressed_tex_image(flat(FLAT, 0, 2048, 4), s3tc, 0, in_blocks(&large[8..]));
    context.send();
    assert!(
        gpu.told()
            .iter()
            .all(|told| told.ends_with("4096 from 1 to 1"))
    );
    context.compressed_tex_image(flat(FLAT, 0, 2052, 4), s3tc, 0, in_blocks(&large));
    context.compressed_tex_image(
        flat(gl::TEXTURE_CUBE_MAP, 0, 4, 4),
        s3tc,
        0,
        in_blocks(&blocks[..8]),
    );
    context.send();
    let told = "CompressedTexImage 0 0x83f0 [2052, 4, 1] 0 [0]";
    assert_eq!(gpu.told(), [told]);
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    context.compressed_tex_sub_image(
        flat(FLAT + 1, 0, 4, 4),
        [0, 0, 0],
        s3tc,
        in_blocks(&blocks[..8]),
    );
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
}

/// Those of a cube may be larger than others, or smaller. ANGLE finds what is wrong with the
/// size, which comes before that there is too much of it.
#[test]
fn a_side_is_as_large_as_there_can_be_of_its_kind() {
    const SIDE: u32 = gl::TEXTURE_CUBE_MAP_NEGATIVE_Z;
    let blocks = vec![1; 4096 / 4 * 8];
    for (of_cubes, wanted) in [(4096, ["[0]", "8192 from 1 to 1"]), (1024, ["[0]", "[0]"])] {
        let mut created = created();
        created.limits.max_cube_map_texture_size = of_cubes;
        let gpu = Fake::default();
        let near = Box::new(gpu.clone());
        let mut context = Context::new(near, WebGlVersion::One, created, ATTRIBUTES, CANVAS);
        let s3tc = Extension::WebglCompressedTextureS3tc;
        assert_eq!(context.enable_extension(s3tc.name()), Some(s3tc));
        let its = [FLAT, gl::TEXTURE_CUBE_MAP].map(|target| {
            let texture = context.create_texture();
            assert!(context.bind_texture(target, Some(&texture)));
            texture
        });
        context.send();
        gpu.told();
        for target in [FLAT, SIDE] {
            let place = flat(target, 0, 4096, 4);
            context.compressed_tex_image(place, 0x83F0, 0, in_blocks(&blocks));
        }
        context.send();
        let wanted =
            wanted.map(|blocks| format!("CompressedTexImage 0 0x83f0 [4096, 4, 1] 0 {blocks}"));
        assert_eq!(gpu.told(), wanted);
        drop(its);
    }
}

#[test]
fn many_blocks_go_in_pieces() {
    let (mut context, gpu, _its) = with_texture(&[Extension::ExtTextureCompressionBptc]);
    let format = 0x8E8C;
    const MOST: usize = MAX_DATA_BYTES;
    // A byte a pixel.
    let mut blocks = vec![1; 1024 * 1028];
    blocks[MOST] = 2;
    blocks[2 * MOST] = 3;
    context.compressed_tex_image(flat(FLAT, 0, 1024, 1028), format, 0, in_blocks(&blocks));
    context.compressed_tex_sub_image(
        flat(FLAT, 0, 1024, 512),
        [0, 0, 0],
        format,
        in_blocks(&blocks[..MOST]),
    );
    context.compressed_tex_sub_image(
        flat(FLAT, 0, 1024, 1024),
        [0, 0, 0],
        format,
        in_blocks(&blocks[..2 * MOST]),
    );
    context.send();
    let whole = |from| format!("{MOST} from {from} to 1");
    let told = [
        format!("BlocksBefore {}", whole(1)),
        format!("BlocksBefore {}", whole(2)),
        "CompressedTexImage 0 0x8e8c [1024, 1028, 1] 0 4096 from 3 to 1".to_owned(),
        format!(
            "CompressedTexSubImage 0 [0, 0, 0] [1024, 512, 1] 0x8e8c {}",
            whole(1)
        ),
        format!("BlocksBefore {}", whole(1)),
        format!(
            "CompressedTexSubImage 0 [0, 0, 0] [1024, 1024, 1] 0x8e8c {}",
            whole(2)
        ),
    ];
    assert_eq!(gpu.told(), told);
}

#[test]
fn many_draws_go_in_one() {
    let (mut context, gpu) = with(&[Extension::WebglMultiDraw]);
    let firsts = [9, 0, 3, -6];
    let counts = [3, 4, 5];
    let instances = [7, 8];
    let list = |numbers, start| List { numbers, start };
    let mut draw = |kind, lists: &[List<'_>], count| {
        context.multi_draw(4, kind, lists, count);
        context.send();
        (errors(&mut context), gpu.told())
    };
    let fine = |told: &str| (vec![], vec![told.to_owned()]);
    let two = [list(&firsts, 1), list(&counts, 0)];
    let three = [two[0], two[1], list(&instances, 0)];
    let elements = Some(gl::UNSIGNED_SHORT);
    assert_eq!(
        draw(None, &two, 2),
        fine("MultiDraw 4 None false [0, 3, 3, 4]")
    );
    // What is wrong with a first vertex, ANGLE says.
    let told = "MultiDraw 4 None false [0, 3, -6, 3, 4, 5]";
    assert_eq!(draw(None, &two, 3), fine(told));
    let told = "MultiDraw 4 None true [0, 3, 3, 4, 7, 8]";
    assert_eq!(draw(None, &three, 2), fine(told));
    let told = "MultiDraw 4 Some(5123) false [0, 3, 3, 4]";
    assert_eq!(draw(elements, &two, 2), fine(told));
    let told = "MultiDraw 4 Some(5123) true [0, 3, 3, 4, 7, 8]";
    assert_eq!(draw(elements, &three, 2), fine(told));
    assert_eq!(draw(None, &two, 0), fine("MultiDraw 4 None false []"));
    let wrong = |error| (vec![error], vec![]);
    assert_eq!(draw(elements, &two, 3), wrong(gl::INVALID_VALUE));
    assert_eq!(draw(None, &two, -1), wrong(gl::INVALID_VALUE));
    assert_eq!(draw(None, &two, 4), wrong(gl::INVALID_OPERATION));
    assert_eq!(draw(None, &three, 3), wrong(gl::INVALID_OPERATION));
    for start in [3, u32::MAX] {
        let beyond = [two[0], list(&counts, start)];
        assert_eq!(draw(None, &beyond, 1), wrong(gl::INVALID_OPERATION));
    }
    // One may begin at its end, where there is nothing.
    let end = [two[0], list(&counts, 3)];
    assert_eq!(draw(None, &end, 0).0, NONE);

    context.draw_buffers(&[gl::NONE, gl::COLOR_ATTACHMENT0 + 1]);
    context.draw_buffers(&[]);
    context.send();
    assert_eq!(gpu.told(), ["DrawBuffers [0, 8ce1]", "DrawBuffers []"]);
}

/// More than a message holds is as if there were no memory for it.
#[test]
fn too_many_draws_go_nowhere() {
    let (mut context, gpu) = with(&[Extension::WebglMultiDraw]);
    let numbers = vec![0; MAX_BATCH_BYTES / 8];
    let list = List {
        numbers: &numbers,
        start: 0,
    };
    context.multi_draw(4, None, &[list; 2], numbers.len() as i32);
    assert_eq!(errors(&mut context), [gl::OUT_OF_MEMORY]);
    context.multi_draw(4, None, &[list; 2], numbers.len() as i32 / 2);
    context.send();
    assert_eq!(errors(&mut context), NONE);
    assert_eq!(gpu.told().len(), 1);
}

#[test]
fn an_array_of_vertices_is_one_once_it_was_bound() {
    let (mut context, gpu) = with(&[Extension::OesVertexArrayObject]);
    let array: VertexArray = context.create_vertex_array();
    assert!(!context.is_vertex_array(&array));
    assert!(context.bind_vertex_array(Some(&array)) && context.is_vertex_array(&array));
    assert!(context.bind_vertex_array(None) && context.is_vertex_array(&array));
    assert!(context.delete_vertex_array(&array) && !context.delete_vertex_array(&array));
    assert!(array.is_deleted() && !context.is_vertex_array(&array));
    assert!(!context.bind_vertex_array(Some(&array)));
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    let (mut other, _) = super::context();
    assert!(!other.bind_vertex_array(Some(&array)) && !other.is_vertex_array(&array));
    assert_eq!(errors(&mut other), [gl::INVALID_OPERATION]);
    drop(context.create_vertex_array());
    context.send();
    let told = [
        "CreateVertexArray { array: VertexArrayId(1) }",
        "BindVertexArray { array: Some(VertexArrayId(1)) }",
        "BindVertexArray { array: None }",
        "DeleteVertexArray { array: VertexArrayId(1) }",
        "CreateVertexArray { array: VertexArrayId(2) }",
        "DeleteVertexArray { array: VertexArrayId(2) }",
    ];
    assert_eq!(gpu.told(), told);
    gpu.process().loss = Some(Loss::Gpu);
    context.is_lost_now();
    let array = context.create_vertex_array();
    for array in [&array, &VertexArray::of_none()] {
        assert!(!context.bind_vertex_array(Some(array)) && !context.is_vertex_array(array));
        assert!(!context.delete_vertex_array(array));
    }
    assert!(!context.bind_vertex_array(None));
}

/// A page needn't wait for a shader or a program, and hears when it is there.
#[test]
fn a_page_asks_whether_it_is_done() {
    let (mut context, gpu) = context();
    let shader = context.create_shader(gl::VERTEX_SHADER).unwrap();
    let program = context.create_program();
    let name = gl::COMPLETION_STATUS;
    let both = |context: &mut Context| {
        let of_shader = context.shader_parameter(&shader, name);
        [of_shader, context.program_parameter(&program, name, 0)]
    };
    let is = |is| [Parameter::Bool(is), Parameter::Bool(is)];
    assert_eq!(both(&mut context), [Parameter::None, Parameter::None]);
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    context.enable_extension("KHR_parallel_shader_compile");
    context.compile_shader(&shader);
    context.link_program(&program);
    assert_eq!(both(&mut context), is(false));
    gpu.process().is_done = true;
    assert_eq!(both(&mut context), is(true));
    let asked = ["IsCompiled(ShaderId(1))", "IsLinked(ProgramId(2))"];
    assert_eq!(gpu.process().asked, [asked, asked].concat());
    // What it knows it doesn't ask for.
    gpu.process().is_done = false;
    context.shader_parameter(&shader, gl::COMPILE_STATUS);
    context.program_parameter(&program, gl::LINK_STATUS, 0);
    gpu.process().asked.clear();
    assert_eq!(both(&mut context), is(true));
    assert!(gpu.process().asked.is_empty());
    // Till it is made anew.
    context.compile_shader(&shader);
    context.link_program(&program);
    assert_eq!(both(&mut context), is(false));
    // One of a lost context is never there, and nobody is to wait for it.
    gpu.process().loss = Some(Loss::Gpu);
    assert_eq!(both(&mut context), is(true));
    assert!(context.is_lost());
    assert_eq!(both(&mut context), is(true));
    let status = context.shader_parameter(&shader, gl::COMPILE_STATUS);
    assert_eq!(status, Parameter::None);
    let status = context.program_parameter(&program, gl::LINK_STATUS, 0);
    assert_eq!(status, Parameter::None);
    // Nor if it never asked for the extension.
    let (mut context, gpu) = super::context();
    let shader = context.create_shader(gl::VERTEX_SHADER).unwrap();
    gpu.process().loss = Some(Loss::Gpu);
    context.is_lost_now();
    let told = context.shader_parameter(&shader, name);
    assert_eq!(told, Parameter::Bool(true));

    let (mut context, _) = with(&[Extension::KhrParallelShaderCompile]);
    let shader = context.create_shader(gl::VERTEX_SHADER).unwrap();
    context.delete_shader(&shader);
    assert_eq!(context.shader_parameter(&shader, name), Parameter::None);
    let program = context.create_program();
    context.delete_program(&program);
    let told = context.program_parameter(&program, name, 0);
    assert_eq!(told, Parameter::None);
    assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
}

#[test]
fn a_shader_is_read_as_the_driver_has_it() {
    let (mut context, gpu) = with(&[Extension::WebglDebugShaders]);
    let shader = context.create_shader(gl::VERTEX_SHADER).unwrap();
    let text = context.translated_source(&shader);
    assert_eq!(text.as_deref(), Some("Shader(ShaderId(1))"));
    context.delete_shader(&shader);
    assert_eq!(context.translated_source(&shader).as_deref(), Some(""));
    assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
    let shader = context.create_shader(gl::VERTEX_SHADER).unwrap();
    gpu.process().loss = Some(Loss::Gpu);
    for _ in 0..2 {
        assert_eq!(context.translated_source(&shader), None);
    }
}

/// How many colors one can have is asked for once.
#[test]
fn a_framebuffer_has_more_colors() {
    let (mut context, gpu, _its) = with_framebuffer(&[]);
    gpu.process().integers = vec![4];
    let first = gl::COLOR_ATTACHMENT0;
    let has = |context: &mut Context, attachment| {
        let is_one = context.framebuffer_renderbuffer(TARGET, attachment, STORE, None);
        (is_one, errors(context))
    };
    let wrong = (false, vec![gl::INVALID_ENUM]);
    assert_eq!(has(&mut context, first + 1), wrong);
    context.enable_extension("WEBGL_draw_buffers");
    assert_eq!(has(&mut context, first), (true, vec![]));
    assert!(gpu.process().asked.is_empty());
    for index in [1, 3] {
        assert_eq!(has(&mut context, first + index), (true, vec![]));
    }
    for beyond in [first + 4, first + 15, first - 1, 0, u32::MAX] {
        assert_eq!(has(&mut context, beyond), wrong, "{beyond:#x}");
    }
    let name = gl::MAX_COLOR_ATTACHMENTS;
    let asked = format!("Integers({:?})", Numbers::OfContext { name });
    assert_eq!(gpu.process().asked, [asked]);
    assert!(context.may_ask_of_attachment(TARGET, first + 3));
}

#[test]
fn a_framebuffer_has_other_levels_and_formats() {
    use Extension as E;
    let first = gl::COLOR_ATTACHMENT0;
    let (mut context, gpu, _its) = with_framebuffer(&[]);
    let texture = context.create_texture();
    context.bind_texture(FLAT, Some(&texture));
    let level = |context: &mut Context, level| {
        let is_one = context.framebuffer_texture_2d(TARGET, first, FLAT, Some(&texture), level);
        (is_one, errors(context))
    };
    assert_eq!(level(&mut context, 1), (false, vec![gl::INVALID_VALUE]));
    context.enable_extension("OES_fbo_render_mipmap");
    assert_eq!(level(&mut context, 1), (true, vec![]));

    gpu.process().integers = vec![3];
    let encoding = gl::FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING;
    let component = gl::FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE;
    for (extension, name) in [
        (E::ExtSrgb, encoding),
        (E::ExtColorBufferHalfFloat, component),
        (E::WebglColorBufferFloat, component),
    ] {
        let (mut context, gpu, _its) = with_framebuffer(&[]);
        gpu.process().integers = vec![3];
        let told = context.attachment_parameter(TARGET, first, name, Attached::Renderbuffer);
        assert_eq!(told, Parameter::None);
        assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
        context.enable_extension(extension.name());
        for attached in [Attached::Renderbuffer, Attached::Texture] {
            let told = context.attachment_parameter(TARGET, first, name, attached);
            assert_eq!(told, Parameter::Enum(3));
        }
        assert_eq!(errors(&mut context), NONE);
        let told = context.attachment_parameter(TARGET, first, name, Attached::Nothing);
        assert_eq!(told, Parameter::None);
        assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    }

    let store = |context: &mut Context, internal_format| {
        context.plain(Plain::RenderbufferStorage {
            target: STORE,
            internal_format,
            width: 3,
            height: 4,
        });
        errors(context)
    };
    for (extension, formats) in [
        (E::ExtSrgb, &[gl::SRGB8_ALPHA8][..]),
        (E::ExtColorBufferHalfFloat, &[gl::RGBA16F, gl::RGB16F]),
        (E::WebglColorBufferFloat, &[gl::RGBA32F]),
    ] {
        let (mut context, _, _its) = with_framebuffer(&[]);
        for format in formats {
            assert_eq!(store(&mut context, *format), [gl::INVALID_ENUM]);
        }
        context.enable_extension(extension.name());
        for format in formats {
            assert_eq!(store(&mut context, *format), NONE);
        }
        let others = [gl::SRGB8_ALPHA8, gl::RGBA16F, gl::RGBA32F];
        let others = others.into_iter().filter(|other| !formats.contains(other));
        for other in others {
            assert_eq!(store(&mut context, other), [gl::INVALID_ENUM]);
        }
    }
}
