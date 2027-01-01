//! Of programs, and what their shaders read.

use super::*;
use crate::object::UniformLocation;

/// What a program has whose uniforms are of each kind of type.
const UNIFORMS: [(&str, u32, i32, i32); 9] = [
    // OpenGL's own.
    ("gl_DepthRange.near", gl::FLOAT, 1, -1),
    ("list[0]", gl::FLOAT, 3, 0),
    ("lights[1].at", gl::FLOAT_VEC3, 1, 3),
    ("lights[1].bright[0]", gl::INT, 2, 4),
    ("turned", gl::FLOAT_MAT2, 1, 6),
    ("is", gl::BOOL, 1, 7),
    ("are", gl::BOOL_VEC2, 1, 8),
    ("numbers", gl::INT_VEC3, 1, 9),
    ("picture", gl::SAMPLER_2D, 1, 10),
];

/// A linked program of `UNIFORMS`, and what told of it.
fn linked() -> (Context, Fake, Program) {
    let (mut context, gpu) = context();
    gpu.process().uniforms = UNIFORMS.to_vec();
    let program = context.create_program();
    context.link_program(&program);
    context.send();
    gpu.told();
    (context, gpu, program)
}

#[test]
fn a_program_draws_once_it_is_linked() {
    let (mut context, gpu) = context();
    let program = context.create_program();
    gpu.process().fails_to_compile = true;
    context.link_program(&program);
    assert!(!context.use_program(Some(&program), None));
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    gpu.process().fails_to_compile = false;
    context.link_program(&program);
    assert_eq!(context.attribute_location(&program, "at"), 3);
    gpu.told();
    let (told, is_used) = told(&mut context, &gpu, |context| {
        context.use_program(Some(&program), None)
    });
    assert!(is_used);
    assert_eq!(told, ["UseProgram { program: Some(ProgramId(1)) }"]);
    assert_eq!(gpu.process().asked.len(), 2);
}

#[test]
fn an_attribute_is_found_by_its_name() {
    let (mut context, gpu) = context();
    let program = context.create_program();
    context.link_program(&program);
    let mut at = |name: &str| {
        let at = context.attribute_location(&program, name);
        (at, errors(&mut context))
    };
    assert_eq!(at("at"), (3, vec![]));
    assert_eq!(at("a t\t"), (-1, vec![]));
    let invalid = (-1, vec![gl::INVALID_VALUE]);
    for name in ["\u{e9}", "a$", "'", "\"", "\\", "`", "@", "\0", "\u{7f}"] {
        assert_eq!(at(name), invalid, "{name}");
    }
    assert_eq!(at(&"a".repeat(256)), (-1, vec![]));
    assert_eq!(at(&"a".repeat(257)), invalid);
    gpu.process().fails_to_compile = true;
    context.link_program(&program);
    assert_eq!(context.attribute_location(&program, "at"), -1);
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
}

/// They are all known from the first question on, till it is linked again.
#[test]
fn a_programs_uniforms_are_asked_for_once() {
    let (mut context, gpu, program) = linked();
    let count = Parameter::Number(9);
    assert_eq!(
        context.program_parameter(&program, gl::ACTIVE_UNIFORMS, 0),
        count
    );
    for (index, uniform) in UNIFORMS.into_iter().enumerate() {
        let index = index as u32;
        let info = context.active_uniform(&program, index);
        assert_eq!(info, Some(active(uniform)));
    }
    let attribute = active(("at", gl::FLOAT_VEC2, 1, 3));
    assert_eq!(context.active_attribute(&program, 0), Some(attribute));
    assert!(errors(&mut context).is_empty());
    for index in [9, u32::MAX] {
        assert_eq!(context.active_uniform(&program, index), None);
        assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
    }
    assert_eq!(context.active_attribute(&program, 1), None);
    assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
    let asked = "Linked(ProgramId(1))";
    assert_eq!(gpu.process().asked, [asked]);
    context.link_program(&program);
    assert!(context.active_uniform(&program, 0).is_some());
    assert_eq!(gpu.process().asked, [asked; 2]);
}

#[test]
fn a_uniform_is_found_by_its_name() {
    let (mut context, gpu, program) = linked();
    // As `getUniform` says where it is.
    let mut at = |name: &str| {
        let found = context.uniform_location(&program, name)?;
        gpu.process().asked.clear();
        context.uniform(&program, found);
        let asked = gpu.process().asked.concat();
        let (_, location) = asked.rsplit_once("location: ").unwrap();
        let end = location.find(' ').unwrap();
        Some(location[..end].parse::<i32>().unwrap())
    };
    for (name, location) in [
        ("list", 0),
        ("list[0]", 0),
        ("list[1]", 1),
        ("list[2]", 2),
        ("lights[1].at", 3),
        ("lights[1].bright", 4),
        ("lights[1].bright[1]", 5),
        ("turned", 6),
    ] {
        assert_eq!(at(name), Some(location), "{name}");
    }
    for none in [
        "gl_DepthRange.near",
        "list[3]",
        "list[01]",
        "list[00]",
        "list[+1]",
        "list[-1]",
        "list[]",
        "list[4294967296]",
        "list[1",
        "list1]",
        "list[0][0]",
        "lis",
        "lights",
        "lights[1]",
        "lights[0].at",
        "lights[1].at[0]",
        "turned[0]",
        "",
    ] {
        assert_eq!(at(none), None, "{none}");
    }
    assert!(errors(&mut context).is_empty());
    for wrong in ["a$", &"a".repeat(257)] {
        assert_eq!(context.uniform_location(&program, wrong), None);
        assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
    }
    gpu.process().fails_to_compile = true;
    context.link_program(&program);
    assert_eq!(context.uniform_location(&program, "list"), None);
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
}

/// WebGL 2 has longer names.
#[test]
fn a_name_is_as_long_as_its_version_has_it() {
    let (mut context, _) = context_2();
    let program = context.create_program();
    context.link_program(&program);
    for (len, wanted) in [(1024, vec![]), (1025, vec![gl::INVALID_VALUE])] {
        assert_eq!(context.attribute_location(&program, &"a".repeat(len)), -1);
        assert_eq!(errors(&mut context), wanted);
    }
}

#[test]
fn a_uniform_is_set_where_it_was_as_its_program_was_linked() {
    let (mut context, gpu, program) = linked();
    let at = |context: &mut Context, name| context.uniform_location(&program, name).unwrap();
    let list = at(&mut context, "list[1]");
    let turned = at(&mut context, "turned");
    let (told, ()) = told(&mut context, &gpu, |context| {
        context.set_uniform(&program, list, UniformKind::Float1, false, &[1f32, 2.0]);
        context.set_uniform(&program, turned, UniformKind::Matrix2, false, &[0f32; 8]);
        context.set_uniform(&program, list, UniformKind::Int4, false, &[-1; 4]);
    });
    let set = |location, kind, len| {
        format!(
            "Uniform {{ location: {location}, kind: {kind}, is_transposed: false, values: \
             Data({len} bytes) }}"
        )
    };
    let wanted = [
        set(1, "Float1", 8),
        set(6, "Matrix2", 32),
        set(1, "Int4", 16),
    ];
    assert_eq!(told, wanted);
    // Not a whole number of values.
    context.set_uniform(&program, list, UniformKind::Float2, false, &[1f32; 3]);
    context.set_uniform(&program, turned, UniformKind::Matrix3, false, &[1f32; 8]);
    assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
    context.set_uniform(&program, turned, UniformKind::Matrix2, true, &[1f32; 4]);
    assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
    // More than there is room for in a command goes as far as whole values do.
    let long = vec![0f32; (MAX_DATA_BYTES / 4 + 1).next_multiple_of(9)];
    context.set_uniform(&program, turned, UniformKind::Matrix3, false, &long);
    assert!(errors(&mut context).is_empty());
    context.send();
    assert_eq!(gpu.told(), [set(6, "Matrix3", MAX_DATA_BYTES / 576 * 576)]);

    // Linked again, it is another program's, as another program's is.
    let other = context.create_program();
    context.link_program(&other);
    let others = context.uniform_location(&other, "list").unwrap();
    let stale = |context: &mut Context, at: UniformLocation| {
        context.set_uniform(&program, at, UniformKind::Float1, false, &[1f32]);
        let was_set = errors(context).is_empty();
        let value = context.uniform(&program, at);
        assert_eq!(was_set, errors(context).is_empty());
        (was_set, value)
    };
    gpu.process().floats = vec![0.5];
    let half = Parameter::Float(0.5);
    assert_eq!(stale(&mut context, others), (false, Parameter::None));
    assert_eq!(stale(&mut context, list), (true, half.clone()));
    context.link_program(&program);
    assert_eq!(stale(&mut context, list), (false, Parameter::None));
    let list = context.uniform_location(&program, "list[1]").unwrap();
    assert_eq!(stale(&mut context, list), (true, half));
}

/// The bytes that a page's numbers are.
#[test]
fn a_uniforms_numbers_go_as_they_are() {
    struct Bytes(Mutex<Vec<u8>>);
    impl Gpu for Arc<Bytes> {
        fn run(&self, batch: BoundedBigBuffer<MAX_BATCH_BYTES>) {
            for command in commands(&batch) {
                if let Ok(Command::Uniform { values, .. }) = command {
                    self.0.lock().unwrap().extend_from_slice(&values);
                }
            }
        }
        fn show(&self) -> Option<WebGlPictureId> {
            None
        }
        fn present(&self) -> Option<()> {
            None
        }
        fn snapshot(&self, _: Size) -> Option<ImageData> {
            None
        }
        fn submit(&self) {}
        fn video(&self, _: &ImageData, _: VideoConversion) -> bool {
            false
        }
        fn canvas(&self, _: &ImageData, _: CanvasConversion) -> bool {
            false
        }
        fn presented(&self) -> Arc<dyn Presented> {
            unreachable!("nothing is")
        }
        fn is_behind(&self) -> bool {
            false
        }
        fn ask(&self, _: Question) -> Option<Answer> {
            let uniforms = vec![active(("a", gl::FLOAT, 1, 0))];
            Some(Answer::Linked(Linked {
                is_ok: true,
                is_valid: false,
                log: Log::default(),
                attributes: BoundedVec::new(),
                uniforms: BoundedVec::try_new(uniforms).unwrap(),
                places: BoundedVec::new(),
                blocks: BoundedVec::new(),
                varyings: BoundedVec::new(),
                varyings_mode: 0,
            }))
        }
        fn loss(&self) -> Option<Loss> {
            None
        }
    }
    let gpu = Arc::new(Bytes(Mutex::default()));
    let near = Box::new(Arc::clone(&gpu));
    let mut context = Context::new(near, WebGlVersion::One, created(), ATTRIBUTES, CANVAS);
    let program = context.create_program();
    context.link_program(&program);
    let at = context.uniform_location(&program, "a").unwrap();
    context.set_uniform(&program, at, UniformKind::Float2, false, &[0.5f32, -1.0]);
    context.set_uniform(&program, at, UniformKind::Int1, false, &[-2i32]);
    context.send();
    let wanted = [
        0.5f32.to_ne_bytes(),
        (-1f32).to_ne_bytes(),
        (-2i32).to_ne_bytes(),
    ];
    assert_eq!(*gpu.0.lock().unwrap(), wanted.as_flattened());
}

#[test]
fn a_uniforms_value_is_of_its_type() {
    let (mut context, gpu, program) = linked();
    gpu.process().floats = vec![0.5, 1.0, 2.0];
    gpu.process().integers = vec![0, 7, -1];
    for (name, wanted) in [
        ("list[2]", Parameter::Float(0.5)),
        ("lights[1].at", Parameter::Floats(vec![0.5, 1.0, 2.0])),
        ("lights[1].bright[1]", Parameter::Number(0)),
        ("turned", Parameter::Floats(vec![0.5, 1.0, 2.0])),
        ("is", Parameter::Bool(false)),
        ("are", Parameter::Bools(vec![false, true, true])),
        ("numbers", Parameter::Numbers(vec![0, 7, -1])),
        ("picture", Parameter::Number(0)),
    ] {
        let at = context.uniform_location(&program, name).unwrap();
        assert_eq!(context.uniform(&program, at), wanted, "{name}");
    }
    assert!(errors(&mut context).is_empty());
}

#[test]
fn where_an_attribute_is_to_be() {
    let (mut context, gpu, program) = linked();
    let mut bind = |name: &str| {
        let (told, ()) = told(&mut context, &gpu, |context| {
            context.bind_attribute_location(&program, 7, name);
        });
        (told, errors(&mut context))
    };
    let told = "BindAttribLocation { program: ProgramId(1), index: 7, name: \"at\" }";
    assert_eq!(bind("at"), (vec![told.into()], vec![]));
    for (wrong, error) in [
        ("gl_at", gl::INVALID_OPERATION),
        ("webgl_at", gl::INVALID_OPERATION),
        ("_webgl_at", gl::INVALID_OPERATION),
        ("a$", gl::INVALID_VALUE),
        (&"a".repeat(257), gl::INVALID_VALUE),
    ] {
        assert_eq!(bind(wrong), (vec![], vec![error]), "{wrong}");
    }
}

/// What it finds is told with how the program is linked, which is as it was.
#[test]
fn a_program_is_looked_at_again_after_it_was_validated() {
    let (mut context, gpu, program) = linked();
    let at = context.uniform_location(&program, "list").unwrap();
    let is_valid =
        |context: &mut Context| context.program_parameter(&program, gl::VALIDATE_STATUS, 0);
    assert_eq!(is_valid(&mut context), Parameter::Bool(true));
    gpu.process().fails_to_compile = true;
    assert_eq!(is_valid(&mut context), Parameter::Bool(true));
    let (told, ()) = told(&mut context, &gpu, |context| {
        context.validate_program(&program)
    });
    assert_eq!(told, ["ValidateProgram { program: ProgramId(1) }"]);
    assert_eq!(is_valid(&mut context), Parameter::Bool(false));
    context.set_uniform(&program, at, UniformKind::Float1, false, &[1f32]);
    assert!(errors(&mut context).is_empty());
}

#[test]
fn a_shader_that_a_program_loses_goes_if_it_is_deleted() {
    let (mut context, gpu) = context();
    let shader = context.create_shader(gl::VERTEX_SHADER).unwrap();
    let program = context.create_program();
    context.attach_shader(&program, &shader);
    context.delete_shader(&shader);
    context.send();
    gpu.told();
    let (told, ()) = told(&mut context, &gpu, |context| {
        context.detach_shader(&program, &shader);
    });
    let wanted = [
        "DetachShader { program: ProgramId(2), shader: ShaderId(1) }",
        "DeleteShader { shader: ShaderId(1) }",
    ];
    assert_eq!(told, wanted);
    assert!(!context.is_shader(&shader));
}

#[test]
fn an_offset_has_31_bits() {
    let (mut context, _) = context();
    let max = i64::from(i32::MAX);
    for (offset, wanted) in [
        (0, Ok(0)),
        (max, Ok(0x7FFF_FFFF)),
        (max + 1, Err(gl::INVALID_OPERATION)),
        (1 << 32, Err(gl::INVALID_OPERATION)),
        (i64::MAX, Err(gl::INVALID_OPERATION)),
        (-1, Err(gl::INVALID_VALUE)),
        (i64::MIN, Err(gl::INVALID_VALUE)),
    ] {
        let is = context.offset(offset);
        let error = errors(&mut context);
        assert_eq!(is.ok_or_else(|| error[0]), wanted, "{offset}");
    }
}

#[test]
fn what_buffers_attributes_and_shaders_tell() {
    let (mut context, gpu) = context();
    gpu.process().integers = vec![1, 2, 3];
    gpu.process().floats = vec![0.0, 0.0, 0.0, 1.0];
    let array = gl::ARRAY_BUFFER;
    let of = |context: &mut Context, name| context.attribute_parameter(15, name);
    for (told, wanted) in [
        (
            context.buffer_parameter(array, gl::BUFFER_SIZE),
            Parameter::Number(1),
        ),
        (
            context.buffer_parameter(array, gl::BUFFER_USAGE),
            Parameter::Enum(1),
        ),
        (
            of(&mut context, gl::CURRENT_VERTEX_ATTRIB),
            Parameter::Floats(vec![0.0, 0.0, 0.0, 1.0]),
        ),
        (
            of(&mut context, gl::VERTEX_ATTRIB_ARRAY_ENABLED),
            Parameter::Bool(true),
        ),
        (
            of(&mut context, gl::VERTEX_ATTRIB_ARRAY_SIZE),
            Parameter::Number(1),
        ),
        (
            of(&mut context, gl::VERTEX_ATTRIB_ARRAY_STRIDE),
            Parameter::Number(1),
        ),
        (
            of(&mut context, gl::VERTEX_ATTRIB_ARRAY_TYPE),
            Parameter::Enum(1),
        ),
    ] {
        assert_eq!(told, wanted);
    }
    assert_eq!(
        context.attribute_offset(15, gl::VERTEX_ATTRIB_ARRAY_POINTER),
        1
    );
    let precision = context.shader_precision(gl::FRAGMENT_SHADER, gl::HIGH_INT);
    let wanted = crate::ShaderPrecision {
        range_min: 1,
        range_max: 2,
        precision: 3,
    };
    assert_eq!(precision, Some(wanted));
    assert!(errors(&mut context).is_empty());
    let asked = std::mem::take(&mut gpu.process().asked);
    assert_eq!(
        asked[asked.len() - 2..],
        [
            "Integers(OffsetOfAttribute { index: 15, name: 34373 })",
            "Integers(OfPrecision { shader: 35632, precision: 36341 })",
        ]
    );

    let mut wrong = |ask: &dyn Fn(&mut Context) -> bool| {
        assert!(ask(&mut context));
        errors(&mut context)
    };
    let is_none = |parameter| parameter == Parameter::None;
    let pack = 0x88EB;
    let size = gl::BUFFER_SIZE;
    for ask in [
        &|context: &mut Context| is_none(context.buffer_parameter(pack, size)) as _,
        &|context: &mut Context| is_none(context.buffer_parameter(array, 1)),
        &|context: &mut Context| is_none(context.attribute_parameter(0, 1)),
        &|context: &mut Context| context.shader_precision(1, gl::LOW_INT).is_none(),
        &|context: &mut Context| context.shader_precision(gl::VERTEX_SHADER, 1).is_none(),
    ] as [&dyn Fn(&mut Context) -> bool; 5]
    {
        assert_eq!(wrong(ask), [gl::INVALID_ENUM]);
    }
    let no_such =
        wrong(&|context| is_none(context.attribute_parameter(16, gl::VERTEX_ATTRIB_ARRAY_SIZE)));
    assert_eq!(no_such, [gl::INVALID_VALUE]);
    assert!(gpu.process().asked.is_empty());
}
