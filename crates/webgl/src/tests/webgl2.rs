//! Of what WebGL 2 has besides, or has without asking for an extension.

use super::*;
use crate::object::VertexArray;

const TARGET: u32 = gl::FRAMEBUFFER;
const STORE: u32 = gl::RENDERBUFFER;
const MAX_ELEMENT_INDEX: u32 = 0x8D6B;
const MAX_TEXTURE_LOD_BIAS: u32 = 0x84FD;

#[test]
fn a_context_tells_the_numbers_of_its_version() {
    let (mut one, _) = context();
    let (mut two, gpu) = context_2();
    let text = |text: &'static str| Parameter::Text(text.into());
    let shaders = "WebGL GLSL ES 3.00 (OpenGL ES GLSL ES 3.0 Chromium)";
    for (name, wanted) in [
        (gl::VERSION, text("WebGL 2.0 (OpenGL ES 3.0 Chromium)")),
        (gl::SHADING_LANGUAGE_VERSION, text(shaders)),
    ] {
        assert_eq!(two.parameter(name), wanted);
        assert_ne!(one.parameter(name), wanted);
    }
    gpu.process().integers = vec![-1];
    for (name, wanted) in [
        (gl::MAX_DRAW_BUFFERS, Parameter::Number(4)),
        (MAX_ELEMENT_INDEX, Parameter::Long(1 << 32)),
        (MAX_TEXTURE_LOD_BIAS, Parameter::Float(15.5)),
        (gl::MAX_CLIENT_WAIT_TIMEOUT_WEBGL, Parameter::Long(0)),
        (gl::RASTERIZER_DISCARD, Parameter::Bool(true)),
        (gl::DRAW_BUFFER0, Parameter::Enum(u32::MAX)),
        (gl::DRAW_BUFFER15, Parameter::Enum(u32::MAX)),
        (
            gl::FRAGMENT_SHADER_DERIVATIVE_HINT,
            Parameter::Enum(u32::MAX),
        ),
    ] {
        assert_eq!(two.parameter(name), wanted, "{name:#x}");
        assert_eq!(errors(&mut two), NONE);
        assert_eq!(one.parameter(name), Parameter::None, "{name:#x}");
        assert_eq!(errors(&mut one), [gl::INVALID_ENUM]);
    }
    // What both have, and what neither has.
    assert_eq!(two.parameter(gl::STENCIL_REF), Parameter::Number(-1));
    assert_eq!(two.parameter(0x92E0), Parameter::None);
    assert_eq!(errors(&mut two), [gl::INVALID_ENUM]);
}

#[test]
fn nothing_may_be_drawn_in_webgl_2() {
    let capability = gl::RASTERIZER_DISCARD;
    for ((mut context, gpu), wanted) in [(context(), 0), (context_2(), 1)] {
        let (told, ()) = told(&mut context, &gpu, |context| {
            context.plain(Plain::Enable { capability });
        });
        assert_eq!(told.len(), wanted);
        assert_eq!(errors(&mut context).len(), 1 - wanted);
    }
}

/// A linked program of `uniforms`, in a context of WebGL 2's that was told of it.
fn linked(uniforms: &[(&'static str, u32, i32, i32)]) -> (Context, Fake, Program) {
    let (mut context, gpu) = context_2();
    gpu.process().uniforms = uniforms.to_vec();
    let program = context.create_program();
    context.link_program(&program);
    context.send();
    gpu.told();
    (context, gpu, program)
}

/// What a command has as a uniform's numbers.
fn uniform(kind: &str, is_transposed: bool, bytes: usize) -> String {
    format!(
        "Uniform {{ location: 2, kind: {kind}, is_transposed: {is_transposed}, values: \
         Data({bytes} bytes) }}"
    )
}

#[test]
fn a_matrix_may_be_told_row_by_row() {
    let (mut context, gpu, program) = linked(&[("how", gl::FLOAT_MAT2X3, 1, 2)]);
    let at = context.uniform_location(&program, "how").unwrap();
    let mut set = |values: &[f32], is_transposed| {
        let kind = UniformKind::Matrix2x3;
        context.set_uniform(&program, at, kind, is_transposed, values);
        context.send();
        (gpu.told(), errors(&mut context))
    };
    for by_row in [false, true] {
        let is_set = (vec![uniform("Matrix2x3", by_row, 48)], vec![]);
        assert_eq!(set(&[0.0; 12], by_row), is_set);
        let wrong = (vec![], vec![gl::INVALID_VALUE]);
        assert_eq!(set(&[0.0; 13], by_row), wrong);
    }
}

/// The numbers from an offset on are those, and not the first.
#[test]
fn a_slice_is_of_those_from_its_offset_on() {
    let all = [1, 2, 3, 4];
    let of = |offset, length| Slice { offset, length }.of(&all);
    assert_eq!(of(0, 0), Some(&all[..]));
    assert_eq!(of(1, 0), Some(&all[1..]));
    assert_eq!(of(1, 2), Some(&all[1..3]));
    assert_eq!(of(3, 1), Some(&all[3..]));
    assert_eq!(of(4, 0), None);
    assert_eq!(of(3, 2), None);
    assert_eq!(of(5, 0), None);
    assert_eq!(of(u64::MAX, u32::MAX), None);
    assert_eq!(Slice::ALL.of::<u8>(&[]), None);
}

/// Of an array's bytes, of which none is right as well.
#[test]
fn a_slices_bytes_are_of_whole_elements() {
    let of = |offset, length, element, len| Slice { offset, length }.bytes(element, len);
    assert_eq!(of(0, 0, 4, 12), Some(0..12));
    assert_eq!(of(1, 0, 4, 12), Some(4..12));
    assert_eq!(of(1, 1, 4, 12), Some(4..8));
    assert_eq!(of(2, 1, 4, 12), Some(8..12));
    assert_eq!(of(3, 0, 4, 12), Some(12..12));
    assert_eq!(of(0, 0, 1, 0), Some(0..0));
    for (offset, length, element) in [
        (4, 0, 4),
        (3, 1, 4),
        (2, 2, 4),
        (0, 4, 4),
        (13, 0, 1),
        (u64::MAX, 0, 1),
        (u64::MAX / 4 + 1, 1, 4),
        (u64::MAX / 4, u32::MAX, 4),
    ] {
        assert_eq!(of(offset, length, element, 12), None, "{offset} {length}");
    }
}

#[test]
fn a_uniform_of_webgl_2s_types_is_told_as_such() {
    let types = [
        ("number", gl::UNSIGNED_INT),
        ("numbers", gl::UNSIGNED_INT_VEC3),
        ("matrix", gl::FLOAT_MAT4X2),
        ("volume", gl::SAMPLER_3D),
        ("layers", gl::UNSIGNED_INT_SAMPLER_2D_ARRAY),
    ];
    let uniforms = types.map(|(name, kind)| (name, kind, 1, 2));
    for (index, uniform) in uniforms.into_iter().enumerate() {
        let (mut context, gpu, program) = linked(&[uniform]);
        gpu.process().integers = vec![-1, 7, 8];
        gpu.process().floats = vec![0.5, 1.5];
        let at = context.uniform_location(&program, uniform.0).unwrap();
        gpu.process().asked.clear();
        let (wanted, asked) = match index {
            0 => (Parameter::Enum(u32::MAX), "Integers(OfUnsignedUniform"),
            1 => {
                let numbers = Parameter::Enums(vec![u32::MAX, 7, 8]);
                (numbers, "Integers(OfUnsignedUniform")
            }
            2 => (Parameter::Floats(vec![0.5, 1.5]), "Floats(OfUniform"),
            _ => (Parameter::Number(-1), "Integers(OfUniform"),
        };
        assert_eq!(context.uniform(&program, at), wanted, "{}", uniform.0);
        assert!(gpu.process().asked[0].starts_with(asked));
    }
}

/// An attribute that no buffer is read for is of what it was set to last.
#[test]
fn an_attribute_is_told_as_it_was_set() {
    let (mut context, gpu) = context_2();
    gpu.process().integers = vec![-1, 2, 3, 4];
    gpu.process().floats = vec![0.0, 0.0, 0.0, 1.0];
    let is = |context: &mut Context, index| {
        context.attribute_parameter(index, gl::CURRENT_VERTEX_ATTRIB)
    };
    let floats = Parameter::Floats(vec![0.0, 0.0, 0.0, 1.0]);
    let (x, y, z, w) = (1, 2, 3, 4);
    assert_eq!(is(&mut context, 3), floats);
    let index = 3;
    context.plain(Plain::VertexAttribI4i { index, x, y, z, w });
    let numbers = Parameter::Numbers(vec![-1, 2, 3, 4]);
    assert_eq!(is(&mut context, 3), numbers);
    assert_eq!(is(&mut context, 2), floats);
    let (x, y, z, w) = (1, 2, 3, 4);
    context.plain(Plain::VertexAttribI4ui { index, x, y, z, w });
    let numbers = Parameter::Enums(vec![u32::MAX, 2, 3, 4]);
    assert_eq!(is(&mut context, 3), numbers);
    let (x, y, z, w) = (0.0, 0.0, 0.0, 0.0);
    context.plain(Plain::VertexAttrib4f { index, x, y, z, w });
    assert_eq!(is(&mut context, 3), floats);
    // One that there isn't is remembered by nobody.
    let (x, y, z, w) = (1, 2, 3, 4);
    for index in [16, u32::MAX] {
        context.plain(Plain::VertexAttribI4i { index, x, y, z, w });
    }
    assert!(context.whole_attributes.is_empty());
}

#[test]
fn an_attribute_tells_more_in_webgl_2() {
    for (name, wanted) in [
        (gl::VERTEX_ATTRIB_ARRAY_INTEGER, Parameter::Bool(true)),
        (gl::VERTEX_ATTRIB_ARRAY_DIVISOR, Parameter::Number(1)),
    ] {
        let (mut context, gpu) = context_2();
        gpu.process().integers = vec![1];
        assert_eq!(context.attribute_parameter(0, name), wanted);
        assert_eq!(errors(&mut context), NONE);
        let (mut context, gpu) = super::context();
        gpu.process().integers = vec![1];
        assert_eq!(context.attribute_parameter(0, name), Parameter::None);
        assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    }
}

#[test]
fn where_a_program_has_an_output() {
    let (mut context, gpu, program) = linked(&[]);
    gpu.process().integers = vec![5];
    assert_eq!(context.output_location(&program, "dye"), 5);
    let asked = gpu.process().asked.concat();
    assert_eq!(
        asked,
        "FragDataLocation { program: ProgramId(1), name: BoundedString(\"dye\") }"
    );
    assert_eq!(context.output_location(&program, &"a".repeat(5000)), -1);
    assert_eq!(errors(&mut context), NONE);
    assert_eq!(gpu.process().asked.len(), 1);
    context.delete_program(&program);
    assert_eq!(context.output_location(&program, "dye"), -1);
    assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
    let (mut context, gpu, program) = linked(&[]);
    gpu.process().loss = Some(Loss::Gpu);
    assert_eq!(context.output_location(&program, "dye"), -1);
}

/// WebGL 2 needs no extension for more than one color, and says otherwise what is wrong.
#[test]
fn a_framebuffer_of_webgl_2_has_more_colors() {
    let (mut context, gpu) = context_2();
    let framebuffer = context.create_framebuffer();
    context.bind_framebuffer(TARGET, Some(&framebuffer));
    let first = gl::COLOR_ATTACHMENT0;
    let mut has = |attachment| {
        let is_one = context.framebuffer_renderbuffer(TARGET, attachment, STORE, None);
        (is_one, errors(&mut context))
    };
    assert_eq!(has(first + 3), (true, vec![]));
    let wrong = (false, vec![gl::INVALID_ENUM]);
    for beyond in [first + 4, first - 1, 0, u32::MAX] {
        assert_eq!(has(beyond), wrong, "{beyond:#x}");
    }
    assert!(gpu.process().asked.is_empty());

    let texture = context.create_texture();
    context.bind_texture(gl::TEXTURE_2D, Some(&texture));
    let flat = gl::TEXTURE_2D;
    assert!(context.framebuffer_texture_2d(TARGET, first, flat, Some(&texture), 1));
    context.send();
    gpu.told();

    let draws_to = |context: &mut Context, gpu: &Fake, buffers: &[u32]| {
        context.draw_buffers(buffers);
        context.send();
        (gpu.told().len(), errors(context))
    };
    let goes = (1, vec![]);
    for buffers in [
        &[][..],
        &[gl::NONE, first + 1],
        &[gl::BACK],
        &[first + 3, first],
    ] {
        assert_eq!(draws_to(&mut context, &gpu, buffers), goes);
    }
    for wrong in [first + 4, first - 1, 1, 0x0404] {
        let is_wrong = (0, vec![gl::INVALID_ENUM]);
        let told = draws_to(&mut context, &gpu, &[first, wrong]);
        assert_eq!(told, is_wrong, "{wrong:#x}");
    }
    // The GPU process says what is wrong with WebGL 1's.
    let (mut one, gpu) = super::context();
    assert_eq!(draws_to(&mut one, &gpu, &[1]), goes);
}

#[test]
fn an_array_of_vertices_is_of_its_contexts_version() {
    let (mut one, _) = context();
    let (mut two, _) = context_2();
    let version = |array: VertexArray| array.version();
    assert_eq!(version(one.create_vertex_array()), WebGlVersion::One);
    assert_eq!(version(two.create_vertex_array()), WebGlVersion::Two);
    assert_eq!(version(VertexArray::of_none()), WebGlVersion::One);
}

/// What an extension brings that WebGL 2 hasn't isn't asked for.
#[test]
fn an_extension_of_webgl_2_brings_what_there_is() {
    let (mut context, gpu) = context_2();
    let (told, extension) = told(&mut context, &gpu, |context| {
        context.enable_extension("WEBGL_multi_draw")
    });
    assert_eq!(extension, Some(Extension::WebglMultiDraw));
    assert_eq!(told, ["EnableExtension(WebglMultiDraw)"]);
    assert_eq!(context.enable_extension("ANGLE_instanced_arrays"), None);
    assert_eq!(context.enable_extension("OES_vertex_array_object"), None);
}
