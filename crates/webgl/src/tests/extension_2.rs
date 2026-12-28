//! Of the extensions that only WebGL 2 has.

use super::extension::asked;
use super::*;

const FLAT: u32 = gl::TEXTURE_2D;

/// A context that has `extensions` on, of which the GPU process was told.
fn with(extensions: &[Extension]) -> (Context, Fake) {
    let (mut context, gpu) = context_2();
    for extension in extensions {
        assert_eq!(context.enable_extension(extension.name()), Some(*extension));
    }
    context.send();
    gpu.told();
    (context, gpu)
}

/// One that has all but `one`, and what brings that.
fn without(one: Extension) -> (Context, Fake) {
    let mut others = all_of(WebGlVersion::Two);
    others.retain(|other| {
        let brings = match other {
            Extension::WebglShaderPixelLocalStorage => Extension::OesDrawBuffersIndexed,
            _ => *other,
        };
        ![*other, brings].contains(&one)
    });
    with(&others)
}

#[test]
fn a_page_of_webgl_2_has_its_own() {
    use Extension as E;
    let (context, _) = context_2();
    let names: Vec<_> = context.supported_extensions().unwrap().collect();
    assert_eq!(names.len(), 36);
    assert_eq!(names[0], "EXT_clip_control");
    for extension in all_of(WebGlVersion::Two) {
        let (mut context, gpu) = context_2();
        let (its, told) = asked(&mut context, &gpu, extension.name());
        assert_eq!(its, Some(extension));
        if extension == E::ExtColorBufferFloat {
            assert_eq!(told, [extension, E::ExtFloatBlend]);
        } else if extension == E::WebglShaderPixelLocalStorage {
            assert_eq!(told, [extension, E::OesDrawBuffersIndexed]);
        } else {
            assert_eq!(told, [extension]);
        }
    }
    let (mut context, _) = super::context();
    assert_eq!(context.enable_extension("EXT_texture_norm16"), None);
}

/// Which each is, once a page has the extension that brings it: before, it is wrong to ask.
#[test]
fn numbers_are_told_with_their_extension() {
    use Extension as E;
    let (number, enumerator) = (Parameter::Number(3), Parameter::Enum(3));
    let (float, bool) = (Parameter::Float(1.5), Parameter::Bool(true));
    let distances = (gl::CLIP_DISTANCE0..=gl::CLIP_DISTANCE7)
        .map(|name| (E::WebglClipCullDistance, name, bool.clone()));
    for (extension, name, wanted) in [
        (E::WebglClipCullDistance, gl::MAX_CLIP_DISTANCES, &number),
        (E::WebglClipCullDistance, gl::MAX_CULL_DISTANCES, &number),
        (
            E::WebglClipCullDistance,
            gl::MAX_COMBINED_CLIP_AND_CULL_DISTANCES,
            &number,
        ),
        (
            E::OesShaderMultisampleInterpolation,
            gl::FRAGMENT_INTERPOLATION_OFFSET_BITS,
            &number,
        ),
        (
            E::OesShaderMultisampleInterpolation,
            gl::MIN_FRAGMENT_INTERPOLATION_OFFSET,
            &float,
        ),
        (
            E::OesShaderMultisampleInterpolation,
            gl::MAX_FRAGMENT_INTERPOLATION_OFFSET,
            &float,
        ),
        (E::WebglProvokingVertex, gl::PROVOKING_VERTEX, &enumerator),
    ]
    .map(|(extension, name, wanted)| (extension, name, wanted.clone()))
    .into_iter()
    .chain(distances)
    {
        let (mut context, gpu) = without(extension);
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

#[test]
fn a_shader_cuts_off_at_distances() {
    let all = gl::CLIP_DISTANCE0..=gl::CLIP_DISTANCE7;
    let (mut context, gpu) = without(Extension::WebglClipCullDistance);
    let enable = |context: &mut Context, capability| {
        context.plain(Plain::Enable { capability });
        context.send();
        (gpu.told().len(), errors(context))
    };
    for one in all.clone() {
        assert_eq!(enable(&mut context, one), (0, vec![gl::INVALID_ENUM]));
    }
    context.enable_extension("WEBGL_clip_cull_distance");
    context.send();
    gpu.told();
    for one in all.clone() {
        assert_eq!(enable(&mut context, one), (1, vec![]));
    }
    for other in [all.start() - 1, all.end() + 1] {
        assert_eq!(enable(&mut context, other), (0, vec![gl::INVALID_ENUM]));
    }
}

#[test]
fn a_texture_shows_its_stencils() {
    const STENCIL_INDEX: u32 = 0x1901;
    let (mut context, gpu) = without(Extension::WebglStencilTexturing);
    let texture = context.create_texture();
    context.bind_texture(FLAT, Some(&texture));
    context.send();
    gpu.told();
    gpu.process().integers = vec![STENCIL_INDEX.cast_signed()];
    let (target, name) = (FLAT, gl::DEPTH_STENCIL_TEXTURE_MODE);
    let set = Plain::TexParameteri {
        target,
        name,
        value: STENCIL_INDEX.cast_signed(),
    };
    context.plain(set);
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    assert_eq!(context.tex_parameter(target, name), Parameter::None);
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    assert_eq!(gpu.told(), [""; 0]);
    context.enable_extension("WEBGL_stencil_texturing");
    context.plain(set);
    let its = context.tex_parameter(target, name);
    assert_eq!(its, Parameter::Enum(STENCIL_INDEX));
    assert_eq!(errors(&mut context), NONE);
    assert_eq!(gpu.told().len(), 2);
    // No sampler has it.
    let sampler = context.create_sampler();
    assert_eq!(context.sampler_parameter(&sampler, name), Parameter::None);
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
}

#[test]
fn colors_are_mixed_and_written_by_the_buffer() {
    let most = WebGl2Limits::LEAST.max_draw_buffers.cast_unsigned();
    let (mut context, gpu) = without(Extension::OesDrawBuffersIndexed);
    gpu.process().integers = vec![1, 0, 1, 0];
    let mask = Parameter::Bools(vec![true, false, true, false]);
    let of = |context: &mut Context, name, index| {
        let told = context.indexed_parameter(name, index);
        (told, errors(context))
    };
    let names = [
        (gl::BLEND_DST_ALPHA, Parameter::Enum(1)),
        (gl::BLEND_DST_RGB, Parameter::Enum(1)),
        (gl::BLEND_EQUATION_ALPHA, Parameter::Enum(1)),
        (gl::BLEND_EQUATION_RGB, Parameter::Enum(1)),
        (gl::BLEND_SRC_ALPHA, Parameter::Enum(1)),
        (gl::BLEND_SRC_RGB, Parameter::Enum(1)),
        (gl::COLOR_WRITEMASK, mask),
    ];
    for (name, _) in &names {
        let wrong = (Parameter::None, vec![gl::INVALID_ENUM]);
        assert_eq!(of(&mut context, *name, 0), wrong, "{name:#x}");
    }
    assert!(gpu.process().asked.is_empty());
    context.enable_extension("OES_draw_buffers_indexed");
    for (name, wanted) in names {
        gpu.process().asked.clear();
        let index = most - 1;
        assert_eq!(of(&mut context, name, index), (wanted, vec![]), "{name:#x}");
        let asked = Question::Integers(Numbers::OfIndexed { name, index });
        assert_eq!(gpu.process().asked, [format!("{asked:?}")]);
        let wrong = (Parameter::None, vec![gl::INVALID_VALUE]);
        assert_eq!(of(&mut context, name, most), wrong, "{name:#x}");
    }
    let wrong = (Parameter::None, vec![gl::INVALID_ENUM]);
    assert_eq!(of(&mut context, gl::BLEND_COLOR, 0), wrong);

    context.send();
    gpu.told();
    context.indexed_color_mask(7, [true, false, false, true]);
    context.send();
    let its = "IndexedColorMask { index: 7, mask: [true, false, false, true] }";
    assert_eq!(gpu.told(), [its]);
}

/// Which renderbuffers there are more of, by what brings them.
#[test]
fn renderbuffers_are_of_more_formats() {
    use Extension as E;
    let halves = [gl::R16F, gl::RG16F, gl::RGBA16F];
    let floats = [gl::R32F, gl::RG32F, gl::RGBA32F, gl::R11F_G11F_B10F];
    let wide = [gl::R16, gl::RG16, gl::RGBA16];
    let signed = [gl::R8_SNORM, gl::RG8_SNORM, gl::RGBA8_SNORM];
    let wide_signed = [gl::R16_SNORM, gl::RG16_SNORM, gl::RGBA16_SNORM];
    let all = [&halves[..], &floats, &wide, &signed, &wide_signed].concat();
    let all = [&all[..], &[gl::RGB9_E5, gl::RGB16F]].concat();
    for (on, wanted) in [
        (&[][..], vec![]),
        (&[E::ExtColorBufferHalfFloat], halves.to_vec()),
        (
            &[E::ExtColorBufferFloat],
            [&halves[..], &floats[..]].concat(),
        ),
        (&[E::ExtTextureNorm16], wide.to_vec()),
        (&[E::ExtRenderSnorm], signed.to_vec()),
        (
            &[E::ExtRenderSnorm, E::ExtTextureNorm16],
            [wide, signed, wide_signed].concat(),
        ),
        (&[E::WebglRenderSharedExponent], vec![gl::RGB9_E5]),
    ] {
        let (mut context, _gpu) = with(on);
        let renderbuffer = context.create_renderbuffer();
        assert!(context.bind_renderbuffer(gl::RENDERBUFFER, Some(&renderbuffer)));
        for format in &all {
            context.plain(Plain::RenderbufferStorageMultisample {
                target: gl::RENDERBUFFER,
                samples: 4,
                internal_format: *format,
                width: 3,
                height: 4,
            });
            let is_one = wanted.contains(format);
            let its = if is_one {
                vec![]
            } else {
                vec![gl::INVALID_ENUM]
            };
            assert_eq!(errors(&mut context), its, "{on:?} {format:#x}");
        }
    }
}

/// Of 16 bits that aren't whole numbers.
#[test]
fn pixels_are_of_shorts() {
    let (mut context, gpu) = without(Extension::ExtTextureNorm16);
    let texture = context.create_texture();
    context.bind_texture(FLAT, Some(&texture));
    context.send();
    gpu.told();
    gpu.process().drawn = Some([1, 1]);
    let every = [ArrayKind::Int16, ArrayKind::Uint16, ArrayKind::Uint8];
    let formats = [gl::RED, gl::RG, gl::RGB, gl::RGBA];
    let kinds = [gl::SHORT, gl::UNSIGNED_SHORT];
    let bytes = [0; 8];
    let its = |context: &mut Context, format, kind, array, len: usize| {
        let image = Image {
            place: flat(FLAT, 0, 1, 1),
            format,
            kind,
        };
        let pixels = Pixels::In((array, &bytes[..len]));
        context.tex_image(image, to_all(0x822A), pixels);
        let first = errors(context);
        let of = Area {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            format,
            kind,
        };
        let is_read = !context.read_pixels(of, Some((array, 0..len))).is_empty();
        let second = errors(context);
        (first, second, is_read)
    };
    let operation = vec![gl::INVALID_OPERATION];
    let wrong = (operation.clone(), operation, false);
    for (format, kind) in formats
        .map(|format| kinds.map(|kind| (format, kind)))
        .concat()
    {
        for array in every {
            assert_eq!(its(&mut context, format, kind, array, 8), wrong);
        }
    }
    context.enable_extension("EXT_texture_norm16");
    for (parts, format) in (1..).zip(formats) {
        for (kind, one) in kinds.into_iter().zip(every) {
            for array in every {
                let wanted = if array == one {
                    (vec![], vec![], true)
                } else {
                    wrong.clone()
                };
                let told = its(&mut context, format, kind, array, 2 * parts);
                assert_eq!(told, wanted, "{format:#x} {kind:#x} {array:?}");
            }
            let short = its(&mut context, format, kind, one, 2 * parts - 1);
            assert_eq!(short, wrong, "{format:#x} {kind:#x}");
        }
    }
    // Of nothing else.
    for format in [gl::LUMINANCE, gl::ALPHA, gl::DEPTH_STENCIL] {
        let (told, ..) = its(&mut context, format, gl::SHORT, ArrayKind::Int16, 8);
        assert_eq!(told, [gl::INVALID_OPERATION], "{format:#x}");
    }
}
