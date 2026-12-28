//! Of `WEBGL_shader_pixel_local_storage`.

use protocol::webgl::{ClearValues, Data, FramebufferId, TextureId};

use super::extension::asked;
use super::framebuffer::area;
use super::*;
use crate::object::{Framebuffer, Texture};
use crate::texture::Place;

const NAME: &str = "WEBGL_shader_pixel_local_storage";
const TARGET: u32 = gl::FRAMEBUFFER;
const FLAT: u32 = gl::TEXTURE_2D;
const LOADS: [u32; 2] = [0x96E3, 0x96E5];
const OPERATION: u32 = gl::INVALID_OPERATION;
const VALUE: u32 = gl::INVALID_VALUE;

/// A context that has it, and a framebuffer bound, which may have four planes.
fn bound() -> (Context, Fake, Framebuffer) {
    let (mut context, gpu) = context_2();
    context.enable_extension(NAME).unwrap();
    let framebuffer = context.create_framebuffer();
    assert!(context.bind_framebuffer(TARGET, Some(&framebuffer)));
    context.send();
    gpu.told();
    gpu.process().integers = vec![4];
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

fn ops(numbers: &[u32]) -> Data<'_> {
    Data(bytemuck::cast_slice(numbers))
}

const ENDED: Command<'_> = Command::EndPixelLocalStorageImplicit;

/// It has each color's own state with it, and tells what a page may have.
#[test]
fn it_brings_what_it_is_written_with() {
    use Extension as E;
    let (mut context, gpu) = context_2();
    gpu.process().integers = vec![4];
    let names = [
        gl::MAX_PIXEL_LOCAL_STORAGE_PLANES,
        gl::MAX_COMBINED_DRAW_BUFFERS_AND_PIXEL_LOCAL_STORAGE_PLANES,
        gl::PIXEL_LOCAL_STORAGE_ACTIVE_PLANES,
    ];
    for name in names {
        assert_eq!(context.parameter(name), Parameter::None, "{name:#x}");
        assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    }
    let (its, told) = asked(&mut context, &gpu, NAME);
    let its_own = E::WebglShaderPixelLocalStorage;
    assert_eq!(its, Some(its_own));
    assert_eq!(told, [its_own, E::OesDrawBuffersIndexed]);
    for name in names {
        assert_eq!(context.parameter(name), Parameter::Number(4), "{name:#x}");
    }
    assert_eq!(errors(&mut context), NONE);

    for is_so in [true, false] {
        let created = Created {
            has_coherent_planes: is_so,
            ..created_2()
        };
        let near = Box::new(gpu.clone());
        let context = Context::new(near, WebGlVersion::Two, created, ATTRIBUTES, CANVAS);
        assert_eq!(context.has_coherent_planes(), is_so);
    }
}

/// The canvas has none: there is nobody to ask of what.
#[test]
fn only_a_framebuffer_of_the_pages_has_planes() {
    let (mut context, gpu, _framebuffer) = bound();
    let name = gl::PIXEL_LOCAL_USAGE;
    context.bind_framebuffer(gl::DRAW_FRAMEBUFFER, None);
    told(&mut context, &gpu);
    gpu.process().asked.clear();
    let all: [&dyn Fn(&mut Context); 7] = [
        &|context| assert!(!context.set_plane_texture(9, None, 0, 0, 0)),
        &|context| context.set_plane_clear_value(9, &[0_i32], ClearValues::Integers),
        &|context| context.begin_local_storage(&LOADS),
        &|context| context.finish_local_storage(&LOADS),
        &Context::local_storage_barrier,
        &|context| assert_eq!(context.plane_parameter(9, name), Parameter::None),
        &|context| assert!(!context.is_plane_of(9, None)),
    ];
    for (index, one) in all.iter().enumerate() {
        one(&mut context);
        assert_eq!(told(&mut context, &gpu), wrong(OPERATION), "{index}");
    }
    assert!(gpu.process().asked.is_empty());
}

#[test]
fn a_plane_is_one_of_as_many_as_there_can_be() {
    let (mut context, gpu, _framebuffer) = bound();
    let name = gl::PIXEL_LOCAL_USAGE;
    let values = [1_u32, 2, 3, 4];
    for (plane, is_one) in [(0, true), (3, true), (4, false), (-1, false)] {
        assert_eq!(context.set_plane_texture(plane, None, 0, 0, 0), is_one);
        context.set_plane_clear_value(plane, &values, ClearValues::Unsigned);
        let parameter = context.plane_parameter(plane, name);
        assert_eq!(parameter == Parameter::Number(4), is_one, "{plane}");
        assert!(!context.is_plane_of(plane, None));
        let (errors, told) = told(&mut context, &gpu);
        if is_one {
            assert_eq!((errors, told.len()), (vec![], 2));
        } else {
            // The same is told once till the page asks.
            assert_eq!((errors, told.len()), (vec![VALUE], 0));
        }
    }
    // How many is asked for once.
    let asked = &gpu.process().asked;
    let all = format!(
        "Integers(OfContext {{ name: {} }})",
        gl::MAX_PIXEL_LOCAL_STORAGE_PLANES
    );
    assert_eq!(asked[0], all);
    assert!(!asked[1..].contains(&all), "{asked:?}");
}

#[test]
fn a_plane_is_of_a_texture() {
    let (mut context, gpu, _framebuffer) = bound();
    let texture = context.create_texture();
    told(&mut context, &gpu);
    let command = |texture: Option<&Texture>| Command::PixelLocalTexture {
        plane: 1,
        texture: texture.map(Texture::id),
        level: 2,
        layer: 3,
        usage: 4,
    };
    let set = |context: &mut Context, texture: Option<&Texture>| {
        let is_set = context.set_plane_texture(1, texture, 2, 3, 4);
        (is_set, told(context, &gpu))
    };
    let its = Some(&texture);
    assert_eq!(set(&mut context, its), (true, fine(&command(its))));
    assert_eq!(set(&mut context, None), (true, fine(&command(None))));
    let (mut others, _) = context_2();
    let of_another = others.create_texture();
    assert_eq!(
        set(&mut context, Some(&of_another)),
        (false, wrong(OPERATION))
    );

    // Whether it is of the one that the page knows is asked.
    let TextureId(id) = texture.id();
    for (number, is_it) in [(vec![id], true), (vec![id + 1], false), (vec![], false)] {
        gpu.process().integers = number.into_iter().map(u32::cast_signed).collect();
        assert_eq!(context.is_plane_of(1, its), is_it);
        let name = gl::PIXEL_LOCAL_TEXTURE_NAME;
        let asked = gpu.process().asked.pop().unwrap();
        assert_eq!(
            asked,
            format!("Integers(OfPlane {{ plane: 1, name: {name} }})")
        );
    }
    assert!(context.delete_texture(&texture));
    context.send();
    gpu.told();
    assert_eq!(set(&mut context, its), (false, wrong(OPERATION)));

    gpu.process().loss = Some(Loss::Gpu);
    assert!(context.is_lost_now());
    errors(&mut context);
    assert_eq!(set(&mut context, None), (false, (vec![], vec![])));
    assert!(!context.is_plane_of(1, its));
    assert_eq!(
        context.plane_parameter(1, gl::PIXEL_LOCAL_USAGE),
        Parameter::None
    );
    assert_eq!(errors(&mut context), NONE);
}

#[test]
fn a_plane_is_filled_with_four_numbers() {
    let (mut context, gpu, _framebuffer) = bound();
    context.set_plane_clear_value(1, &[1.5_f32, 2., 3., 4., 5.], ClearValues::Floats);
    let filled = |values| Command::PixelLocalClearValue { plane: 1, values };
    let wanted = filled(ClearValues::Floats([1.5, 2., 3., 4.]));
    assert_eq!(told(&mut context, &gpu), fine(&wanted));
    context.set_plane_clear_value(1, &[-1, 2, 3, 4], ClearValues::Integers);
    let wanted = filled(ClearValues::Integers([-1, 2, 3, 4]));
    assert_eq!(told(&mut context, &gpu), fine(&wanted));
    for few in [&[1_u32, 2, 3][..], &[]] {
        context.set_plane_clear_value(1, few, ClearValues::Unsigned);
        assert_eq!(told(&mut context, &gpu), wrong(VALUE));
    }
}

/// What a page is told of a plane, each as the array or the number that it is.
#[test]
fn a_plane_has_parameters() {
    let (mut context, gpu, _framebuffer) = bound();
    let numbers = [4, -2];
    gpu.process().integers = numbers.to_vec();
    gpu.process().floats = vec![0.5, 1.];
    let unsigned = numbers.map(i32::cast_unsigned).to_vec();
    for (name, wanted) in [
        (
            gl::PIXEL_LOCAL_CLEAR_VALUE_FLOAT,
            Parameter::Floats(vec![0.5, 1.]),
        ),
        (
            gl::PIXEL_LOCAL_CLEAR_VALUE_INT,
            Parameter::Numbers(numbers.to_vec()),
        ),
        (
            gl::PIXEL_LOCAL_CLEAR_VALUE_UNSIGNED_INT,
            Parameter::Enums(unsigned),
        ),
        (gl::PIXEL_LOCAL_INTERNAL_FORMAT, Parameter::Enum(4)),
        (gl::PIXEL_LOCAL_TEXTURE_LAYER, Parameter::Number(4)),
        (gl::PIXEL_LOCAL_TEXTURE_LEVEL, Parameter::Number(4)),
        (gl::PIXEL_LOCAL_USAGE, Parameter::Number(4)),
    ] {
        assert_eq!(context.plane_parameter(3, name), wanted, "{name:#x}");
        let asked = gpu.process().asked.pop().unwrap();
        let which = format!("(OfPlane {{ plane: 3, name: {name} }})");
        assert!(asked.ends_with(&which), "{asked}");
    }
    assert_eq!(errors(&mut context), NONE);
    // The texture is an object of the page's, which this doesn't know.
    for name in [
        gl::PIXEL_LOCAL_TEXTURE_NAME,
        gl::PIXEL_LOCAL_STORAGE_ACTIVE_PLANES,
        5,
    ] {
        assert_eq!(
            context.plane_parameter(3, name),
            Parameter::None,
            "{name:#x}"
        );
        assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    }
}

#[test]
fn it_goes_on_from_its_beginning_to_its_end() {
    let (mut context, gpu, _framebuffer) = bound();
    context.begin_local_storage(&LOADS);
    // How it draws may change meanwhile.
    context.plain(Plain::DepthMask { is_written: false });
    context.local_storage_barrier();
    context.finish_local_storage(&LOADS[..1]);
    let wanted = [
        Command::BeginPixelLocalStorage { loads: ops(&LOADS) },
        Command::Plain(Plain::DepthMask { is_written: false }),
        Command::PixelLocalStorageBarrier,
        Command::EndPixelLocalStorage {
            stores: ops(&LOADS[..1]),
        },
    ];
    let wanted = wanted.map(|command| format!("{command:?}")).to_vec();
    assert_eq!(told(&mut context, &gpu), (vec![], wanted));
}

/// These end it even if they are wrong, of which the GPU process never hears.
#[test]
fn what_is_called_ends_it() {
    let (mut context, gpu, framebuffer) = bound();
    let texture = context.create_texture();
    assert!(context.delete_texture(&texture));
    let gone = Some(&texture);
    let place = Place {
        target: FLAT,
        level: 0,
        size: [1; 3],
        is_deep: false,
    };
    let at = gl::COLOR_ATTACHMENT0;
    // Each is wrong, and says so.
    type Call<'a> = &'a dyn Fn(&mut Context);
    let all: [(&str, Call<'_>); 13] = [
        ("bindFramebuffer", &|context| {
            context.bind_framebuffer(0, None);
        }),
        ("framebufferRenderbuffer", &|context| {
            context.framebuffer_renderbuffer(0, at, 0, None);
        }),
        ("framebufferTexture2D", &|context| {
            context.framebuffer_texture_2d(0, at, 0, None, 0);
        }),
        ("framebufferTextureLayer", &|context| {
            context.framebuffer_texture_layer(TARGET, at, gone, 0, 0);
        }),
        ("invalidateFramebuffer", &|context| {
            context.invalidate_framebuffer(0, &[], None);
        }),
        ("readPixels", &|context| {
            context.read_pixels(area(0, 0, 1, 1), None);
        }),
        ("readPixels to a buffer", &|context| {
            context.read_pixels_to_buffer(area(0, 0, 1, 1), 0);
        }),
        ("copyTexImage2D", &|context| {
            context.copy_tex_image(place, 0, [0; 2], 0);
        }),
        ("copyTexSubImage2D", &|context| {
            context.copy_tex_sub_image(place, [0; 3], [0; 2]);
        }),
        ("drawBuffers", &|context| context.draw_buffers(&[1])),
        ("beginTransformFeedback", &|context| {
            context.begin_transform_feedback(9, None, &[]);
        }),
        ("generateMipmap", &|context| {
            context.plain(Plain::GenerateMipmap { target: FLAT });
        }),
        ("framebufferTexturePixelLocalStorageWEBGL", &|context| {
            context.set_plane_texture(9, None, 0, 0, 0);
        }),
    ];
    for (name, call) in all {
        context.begin_local_storage(&LOADS);
        context.local_storage_barrier();
        told(&mut context, &gpu);
        call(&mut context);
        let (wrong, told_of) = told(&mut context, &gpu);
        assert_eq!(told_of, [format!("{ENDED:?}")], "{name}");
        assert_eq!(wrong.len(), 1, "{name}");
        // It is over once.
        call(&mut context);
        assert_eq!(told(&mut context, &gpu), (wrong, vec![]), "{name}");
    }

    // What is right ends it before.
    context.begin_local_storage(&LOADS);
    told(&mut context, &gpu);
    assert!(context.bind_framebuffer(TARGET, Some(&framebuffer)));
    let bind = Command::BindFramebuffer {
        target: TARGET,
        framebuffer: Some(FramebufferId(1)),
    };
    let wanted = [ENDED, bind].map(|command| format!("{command:?}")).to_vec();
    assert_eq!(told(&mut context, &gpu), (vec![], wanted));
}
