//! Of uniforms that are read from buffers.

use super::*;

const TARGET: u32 = gl::UNIFORM_BUFFER;

fn told_of(context: &mut Context, gpu: &Fake) -> (Vec<String>, Vec<u32>) {
    context.send();
    (gpu.told(), errors(context))
}

#[test]
fn a_buffer_is_bound_for_uniforms() {
    let (mut context, gpu) = context_2();
    let (buffer, indices) = (context.create_buffer(), context.create_buffer());
    assert!(context.bind_buffer(gl::ELEMENT_ARRAY_BUFFER, Some(&indices)));
    told_of(&mut context, &gpu);
    let (id, last) = (Some(BufferId(1)), 23);
    let base = |index, buffer| {
        let target = TARGET;
        let command = Command::BindBufferBase {
            target,
            index,
            buffer,
        };
        vec![format!("{command:?}")]
    };
    let range = |buffer, offset, size| {
        let (target, index) = (TARGET, 0);
        let command = Command::BindBufferRange {
            target,
            index,
            buffer,
            offset,
            size,
        };
        vec![format!("{command:?}")]
    };
    // What it is first bound to is this as well.
    assert!(!context.is_buffer(&buffer));
    assert!(context.bind_buffer_base(TARGET, last, Some(&buffer)));
    assert!(context.is_buffer(&buffer));
    assert_eq!(told_of(&mut context, &gpu), (base(last, id), vec![]));
    assert!(context.bind_buffer_base(TARGET, 0, None));
    assert_eq!(told_of(&mut context, &gpu), (base(0, None), vec![]));
    assert!(context.bind_buffer_range(TARGET, 0, Some(&buffer), 256, 1));
    assert_eq!(told_of(&mut context, &gpu), (range(id, 256, 1), vec![]));
    // Of no buffer, no part is wrong.
    assert!(context.bind_buffer_range(TARGET, 0, None, 3, 0));
    assert_eq!(told_of(&mut context, &gpu), (range(None, 3, 0), vec![]));

    let of = |context: &mut Context, buffer, target, index| {
        assert!(!context.bind_buffer_base(target, index, buffer));
        let base = told_of(context, &gpu);
        assert!(!context.bind_buffer_range(target, index, buffer, 0, 4));
        assert_eq!(told_of(context, &gpu), base);
        base
    };
    let its = Some(&buffer);
    for (buffer, target, index, error) in [
        (its, gl::ARRAY_BUFFER, 0, gl::INVALID_ENUM),
        (its, TARGET, last + 1, gl::INVALID_VALUE),
        (None, TARGET, u32::MAX, gl::INVALID_VALUE),
        (Some(&indices), TARGET, 0, gl::INVALID_OPERATION),
    ] {
        let wrong = of(&mut context, buffer, target, index);
        assert_eq!(wrong, (vec![], vec![error]), "{target:#x} {index}");
    }
    for (buffer, offset, size, error) in [
        (None, -1, 4, gl::INVALID_VALUE),
        (None, 0, -1, gl::INVALID_VALUE),
        (its, 0, 0, gl::INVALID_VALUE),
        (its, 4, 4, gl::INVALID_VALUE),
        (its, 1 << 31, 4, gl::INVALID_OPERATION),
        (its, 0, 1 << 31, gl::INVALID_OPERATION),
    ] {
        assert!(!context.bind_buffer_range(TARGET, 0, buffer, offset, size));
        let wrong = told_of(&mut context, &gpu);
        assert_eq!(wrong, (vec![], vec![error]), "{offset} {size}");
    }
    // One that is deleted, and any of a context that is lost.
    let deleted = context.create_buffer();
    assert!(context.delete_buffer(&deleted));
    told_of(&mut context, &gpu);
    let wrong = of(&mut context, Some(&deleted), TARGET, 0);
    assert_eq!(wrong, (vec![], vec![gl::INVALID_OPERATION]));
    gpu.process().loss = Some(Loss::Gpu);
    assert!(context.is_lost_now());
    assert!(!context.bind_buffer_base(TARGET, 0, None));
    assert!(!context.bind_buffer_range(TARGET, 0, None, 0, 1));
}

#[test]
fn which_part_of_a_buffer_is_bound() {
    let (mut context, gpu) = context_2();
    gpu.process().integers = vec![256];
    let mut of = |name, index| {
        let told = context.indexed_parameter(name, index);
        (told, errors(&mut context))
    };
    for name in [gl::UNIFORM_BUFFER_START, gl::UNIFORM_BUFFER_SIZE] {
        gpu.process().asked.clear();
        assert_eq!(of(name, 23), (Parameter::Number(256), vec![]));
        let asked = Question::Integers(Numbers::OfIndexed { name, index: 23 });
        assert_eq!(gpu.process().asked, [format!("{asked:?}")]);
        let wrong = (Parameter::None, vec![gl::INVALID_VALUE]);
        assert_eq!(of(name, 24), wrong);
    }
    let wrong = (Parameter::None, vec![gl::INVALID_ENUM]);
    assert_eq!(of(gl::UNIFORM_BLOCK_DATA_SIZE, 0), wrong);
}

fn place(block: i32, offset: i32, array_stride: i32, matrix_stride: i32) -> UniformPlace {
    UniformPlace {
        block,
        offset,
        array_stride,
        matrix_stride,
        is_row_major: matrix_stride > 0,
    }
}

fn block(name: &str, size: i32, uniforms: &[u32]) -> UniformBlock {
    UniformBlock {
        name: protocol::BoundedString::try_new(name).unwrap(),
        size,
        in_vertex_shader: true,
        in_fragment_shader: false,
        uniforms: BoundedVec::try_new(uniforms.to_vec()).unwrap(),
    }
}

/// A linked program with a uniform of its own and others in blocks.
fn linked() -> (Context, Fake, Program) {
    let (mut context, gpu) = context_2();
    gpu.process().uniforms = vec![
        ("dye", gl::FLOAT_VEC4, 1, 0),
        ("Lights.at[0]", gl::FLOAT_VEC3, 7, -1),
        ("turned", gl::FLOAT_MAT4, 1, -1),
    ];
    gpu.process().places = vec![
        place(-1, -1, -1, -1),
        place(1, 16, 32, 0),
        place(0, 0, 0, 16),
    ];
    gpu.process().blocks = vec![
        block("Turning", 64, &[2]),
        block("Lights[0]", 240, &[1]),
        block("Lights[1]", 240, &[1]),
    ];
    let program = context.create_program();
    context.link_program(&program);
    context.send();
    gpu.told();
    (context, gpu, program)
}

#[test]
fn which_uniforms_have_these_names() {
    let (mut context, gpu, program) = linked();
    let names = [
        "turned",
        "Lights.at",
        "Lights.at[0]",
        "Lights.at[1]",
        "",
        "dye",
    ];
    let names = names.map(str::to_owned);
    let none = gl::INVALID_INDEX;
    let wanted = Some(vec![2, 1, 1, none, none, 0]);
    assert_eq!(context.uniform_indices(&program, &names), wanted);
    assert_eq!(context.uniform_indices(&program, &[]), Some(vec![]));
    assert_eq!(errors(&mut context), NONE);
    context.delete_program(&program);
    assert_eq!(context.uniform_indices(&program, &names), None);
    assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
    let (mut context, _, program) = {
        drop((context, gpu, program));
        linked()
    };
    context.lose(Loss::Page);
    assert_eq!(context.uniform_indices(&program, &names), None);
}

#[test]
fn what_there_is_of_several_uniforms() {
    let (mut context, _, program) = linked();
    let mut of = |indices: &[u32], name| {
        let told = context.active_uniforms(&program, indices, name);
        (told, errors(&mut context))
    };
    let types = [gl::FLOAT_MAT4, gl::FLOAT_VEC4, gl::FLOAT_VEC3].map(i64::from);
    for (name, wanted) in [
        (gl::UNIFORM_TYPE, types),
        (gl::UNIFORM_SIZE, [1, 1, 7]),
        (gl::UNIFORM_BLOCK_INDEX, [0, -1, 1]),
        (gl::UNIFORM_OFFSET, [0, -1, 16]),
        (gl::UNIFORM_ARRAY_STRIDE, [0, -1, 32]),
        (gl::UNIFORM_MATRIX_STRIDE, [16, -1, 0]),
    ] {
        let wanted = Parameter::List(wanted.to_vec());
        assert_eq!(of(&[2, 0, 1], name), (wanted, vec![]), "{name:#x}");
        let none = Parameter::List(vec![]);
        assert_eq!(of(&[], name), (none, vec![]));
        let wrong = (Parameter::None, vec![gl::INVALID_VALUE]);
        assert_eq!(of(&[0, 3], name), wrong, "{name:#x}");
    }
    let by_row = Parameter::Bools(vec![true, false, false]);
    assert_eq!(of(&[2, 0, 1], gl::UNIFORM_IS_ROW_MAJOR), (by_row, vec![]));
    let wrong = (Parameter::None, vec![gl::INVALID_ENUM]);
    assert_eq!(of(&[3], gl::UNIFORM_BLOCK_BINDING), wrong);
    context.delete_program(&program);
    // Which comes before what it is asked for.
    for name in [gl::UNIFORM_SIZE, gl::UNIFORM_BLOCK_BINDING] {
        let deleted = context.active_uniforms(&program, &[], name);
        assert_eq!(deleted, Parameter::None);
        assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
    }
}

#[test]
fn a_program_tells_its_blocks() {
    let (mut context, gpu, program) = linked();
    let count = context.program_parameter(&program, gl::ACTIVE_UNIFORM_BLOCKS, 0);
    assert_eq!(count, Parameter::Number(3));
    for (name, wanted) in [
        ("Turning", 0),
        ("Lights", 1),
        ("Lights[0]", 1),
        ("Lights[1]", 2),
        ("Lights[2]", gl::INVALID_INDEX),
        ("Turn", gl::INVALID_INDEX),
    ] {
        assert_eq!(context.uniform_block_index(&program, name), wanted);
    }
    assert_eq!(context.uniform_block_index(&program, "a$"), 0);
    assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);

    gpu.process().integers = vec![5];
    let mut of = |index, name| {
        let told = context.uniform_block_parameter(&program, index, name);
        (told, errors(&mut context))
    };
    for (name, wanted) in [
        (gl::UNIFORM_BLOCK_BINDING, Parameter::Number(5)),
        (gl::UNIFORM_BLOCK_DATA_SIZE, Parameter::Number(240)),
        (gl::UNIFORM_BLOCK_ACTIVE_UNIFORMS, Parameter::Number(1)),
        (
            gl::UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES,
            Parameter::Enums(vec![1]),
        ),
        (
            gl::UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER,
            Parameter::Bool(true),
        ),
        (
            gl::UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER,
            Parameter::Bool(false),
        ),
    ] {
        assert_eq!(of(2, name), (wanted, vec![]), "{name:#x}");
        let wrong = (Parameter::None, vec![gl::INVALID_VALUE]);
        assert_eq!(of(3, name), wrong, "{name:#x}");
    }
    let wrong = (Parameter::None, vec![gl::INVALID_ENUM]);
    assert_eq!(of(0, gl::UNIFORM_OFFSET), wrong);
    let asked = Question::Integers(Numbers::OfUniformBlock {
        program: ProgramId(1),
        block: 2,
        name: gl::UNIFORM_BLOCK_BINDING,
    });
    assert_eq!(gpu.process().asked.last(), Some(&format!("{asked:?}")));

    let mut name = |index| {
        (
            context.uniform_block_name(&program, index),
            errors(&mut context),
        )
    };
    assert_eq!(name(1), (Some("Lights[0]".into()), vec![]));
    assert_eq!(name(3), (None, vec![gl::INVALID_VALUE]));
}

/// One that isn't linked has none, which is wrong to ask for, but for how many.
#[test]
fn a_program_that_isnt_linked_has_no_blocks() {
    let (mut context, gpu, _) = linked();
    gpu.process().fails_to_compile = true;
    gpu.process().blocks.clear();
    let program = context.create_program();
    context.link_program(&program);
    let count = context.program_parameter(&program, gl::ACTIVE_UNIFORM_BLOCKS, 0);
    assert_eq!(
        (count, errors(&mut context)),
        (Parameter::Number(0), vec![])
    );
    let size = gl::UNIFORM_BLOCK_DATA_SIZE;
    let told = context.uniform_block_parameter(&program, 0, size);
    assert_eq!(told, Parameter::None);
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    assert_eq!(context.uniform_block_name(&program, 0), None);
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    let index = context.uniform_block_index(&program, "Lights");
    assert_eq!((index, errors(&mut context)), (gl::INVALID_INDEX, vec![]));
}

/// ANGLE knows how many of both there are.
#[test]
fn which_buffer_a_block_is_read_from() {
    let (mut context, gpu, program) = linked();
    context.uniform_block_binding(&program, 2, 70);
    let command = Command::UniformBlockBinding {
        program: ProgramId(1),
        block: 2,
        binding: 70,
    };
    let told = vec![format!("{command:?}")];
    assert_eq!(told_of(&mut context, &gpu), (told, vec![]));
    context.delete_program(&program);
    told_of(&mut context, &gpu);
    context.uniform_block_binding(&program, 2, 70);
    let wrong = (vec![], vec![gl::INVALID_VALUE]);
    assert_eq!(told_of(&mut context, &gpu), wrong);
    // Nor is there any of it in WebGL 1.
    let (mut one, _) = super::context();
    let program = one.create_program();
    one.link_program(&program);
    let count = one.program_parameter(&program, gl::ACTIVE_UNIFORM_BLOCKS, 0);
    assert_eq!(count, Parameter::None);
    assert_eq!(errors(&mut one), [gl::INVALID_ENUM]);
}
