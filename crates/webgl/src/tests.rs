use std::sync::{Mutex, MutexGuard};

use protocol::webgl::{Attribute, BufferId, Log, WebGlContextId, commands};

use super::*;
use crate::object::{Buffer, Program, Shader};

/// What the GPU process was told, each command as text, and what it answers.
#[derive(Default)]
struct Process {
    /// By the batch.
    told: Vec<Vec<String>>,
    asked: Vec<String>,
    errors: Vec<u32>,
    fails_to_compile: bool,
    is_lost: bool,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Process>>);

impl Fake {
    fn process(&self) -> MutexGuard<'_, Process> {
        self.0.lock().unwrap()
    }

    /// What it was told since the last time.
    fn told(&self) -> Vec<String> {
        std::mem::take(&mut self.process().told).concat()
    }
}

impl Gpu for Fake {
    fn run(&self, batch: BoundedBigBuffer<MAX_BATCH_BYTES>) {
        let of_batch = commands(&batch).map(|command| match command.unwrap() {
            Command::BufferDataFrom { data, .. } => format!("BufferDataFrom {}", data.len()),
            Command::BufferSubData { offset, data, .. } => {
                format!("BufferSubData {offset} {}", data.len())
            }
            command => format!("{command:?}"),
        });
        let of_batch = of_batch.collect();
        self.process().told.push(of_batch);
    }

    fn show(&self) -> Option<WebGlPictureId> {
        let mut process = self.process();
        process.asked.push("show".into());
        (!process.is_lost).then_some(PICTURE)
    }

    fn error(&self) -> Option<u32> {
        let mut process = self.process();
        process.asked.push("error".into());
        (!process.is_lost).then(|| process.errors.pop().unwrap_or(gl::NO_ERROR))
    }

    fn compiled(&self, shader: ShaderId) -> Option<Compiled> {
        let mut process = self.process();
        process.asked.push(format!("{shader:?}"));
        (!process.is_lost).then(|| Compiled {
            is_ok: !process.fails_to_compile,
            log: Log::new("said"),
        })
    }

    fn linked(&self, program: ProgramId) -> Option<Linked> {
        let mut process = self.process();
        process.asked.push(format!("{program:?}"));
        let attribute = Attribute {
            name: protocol::BoundedString::try_new("at").unwrap(),
            kind: 0x8B50,
            size: 1,
            location: 3,
        };
        let is_ok = !process.fails_to_compile;
        (!process.is_lost).then(|| Linked {
            is_ok,
            log: Log::default(),
            attributes: protocol::BoundedVec::try_new(vec![attribute]).unwrap(),
        })
    }

    fn is_lost(&self) -> bool {
        self.process().is_lost
    }
}

const PICTURE: WebGlPictureId = WebGlPictureId {
    context: WebGlContextId(1),
    number: 9,
};

const LIMITS: Limits = Limits {
    max_texture_size: 2048,
    max_viewport_dims: [2048; 2],
    max_vertex_attribs: 16,
};

const ATTRIBUTES: Attributes = Attributes {
    alpha: true,
    depth: false,
    stencil: false,
    antialias: false,
    premultiplied_alpha: true,
    preserve_drawing_buffer: false,
    power_preference: PowerPreference::Default,
    fail_if_major_performance_caveat: false,
    desynchronized: false,
};

const CANVAS: Size = Size::new(300, 150);

fn context() -> (Context, Fake) {
    let gpu = Fake::default();
    let near = Box::new(gpu.clone());
    let context = Context::new(near, WebGlVersion::One, LIMITS, ATTRIBUTES, CANVAS);
    (context, gpu)
}

/// What the GPU process is told by `f`, sent as a task ends.
fn told<T>(
    context: &mut Context,
    gpu: &Fake,
    f: impl FnOnce(&mut Context) -> T,
) -> (Vec<String>, T) {
    let result = f(context);
    context.send();
    (gpu.told(), result)
}

/// The errors that `getError` has without asking.
fn errors(context: &mut Context) -> Vec<u32> {
    std::mem::take(&mut context.errors)
}

#[test]
fn commands_go_many_at_a_time_and_before_a_question() {
    let (mut context, gpu) = context();
    context.run(&Command::Flush);
    context.run(&Command::Clear { mask: 1 });
    assert!(gpu.process().told.is_empty(), "the task goes on");
    assert_eq!(context.take_error(), gl::NO_ERROR);
    assert_eq!(gpu.process().told, [["Flush", "Clear { mask: 1 }"]]);
    context.send();
    assert_eq!(gpu.process().told.len(), 1, "there is nothing more");

    // As many as are worth sending go while it draws on.
    gpu.told();
    for _ in 0..SEND_AT + 1 {
        context.run(&Command::Flush);
    }
    let told = gpu.told();
    assert_eq!(told.len(), SEND_AT);
    context.send();
    assert_eq!(gpu.told().len(), 1);
}

#[test]
fn a_frame_shows_all_that_was_called_before() {
    let (mut context, gpu) = context();
    context.run(&Command::Flush);
    assert_eq!(context.show(), Some(PICTURE));
    assert_eq!(gpu.told(), ["Flush"]);
    assert_eq!(gpu.process().asked, ["show"]);
    gpu.process().is_lost = true;
    // It hears so as it asks, and doesn't ask again.
    for _ in 0..2 {
        assert_eq!(context.show(), None);
        assert!(context.is_lost());
        assert_eq!(gpu.process().asked, ["show"; 2]);
    }
}

/// What it draws on is as large as its canvas, where there is that.
#[test]
fn it_is_as_large_as_its_canvas() {
    let (mut context, gpu) = context();
    assert_eq!(context.size(), CANVAS);
    let resized = |context: &mut Context, width, height| {
        let is_new = context.resize(Size::new(width, height));
        context.send();
        (is_new, gpu.told(), context.size())
    };
    let is_now = |width, height| {
        let told = format!("Resize {{ width: {width}, height: {height} }}");
        (true, vec![told], Size::new(width, height))
    };
    assert_eq!(resized(&mut context, 300, 151), is_now(300, 151));
    assert_eq!(resized(&mut context, 0, 151), is_now(1, 151));
    let same = (false, vec![], Size::new(1, 151));
    assert_eq!(resized(&mut context, 1, 151), same);
    assert_eq!(resized(&mut context, 5000, 7), is_now(2048, 7));
    let near = Box::new(gpu.clone());
    let size = Size::new(0, 5000);
    let other = Context::new(near, WebGlVersion::Two, LIMITS, ATTRIBUTES, size);
    assert_eq!(other.size(), Size::new(1, 2048));
    gpu.process().is_lost = true;
    assert!(context.is_lost_now());
    assert_eq!(context.size(), Size::default());
}

#[test]
fn a_lot_of_data_goes_in_pieces() {
    let (mut context, gpu) = context();
    let data = vec![0; MAX_DATA_BYTES + 1];
    let target = gl::ARRAY_BUFFER;
    let mut told = |f: &dyn Fn(&mut Context)| {
        f(&mut context);
        context.send();
        gpu.told()
    };
    let max = MAX_DATA_BYTES;
    let as_much = &data[1..];
    let all = told(&|context| context.buffer_data(target, as_much, 7));
    assert_eq!(all, [format!("BufferDataFrom {max}")]);
    let pieces = [
        format!(
            "BufferData {{ target: {target}, size: {}, usage: 7 }}",
            max + 1
        ),
        format!("BufferSubData 0 {max}"),
        format!("BufferSubData {max} 1"),
    ];
    assert_eq!(
        told(&|context| context.buffer_data(target, &data, 7)),
        pieces
    );
    let pieces = [
        format!("BufferSubData 5 {max}"),
        format!("BufferSubData {} 1", max + 5),
    ];
    assert_eq!(
        told(&|context| context.buffer_sub_data(target, 5, &data)),
        pieces
    );
    // Nothing is copied, but there may be something wrong with it.
    assert_eq!(
        told(&|context| context.buffer_sub_data(target, 9, &[])),
        ["BufferSubData 9 0"]
    );
    let past = told(&|context| context.buffer_sub_data(target, i64::MAX, &data));
    assert_eq!(past, [format!("BufferSubData {} {max}", i64::MAX)]);
    assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
}

/// The page's own errors come first, each once; then those of the GPU process.
#[test]
fn errors_are_of_both() {
    let (mut context, gpu) = context();
    gpu.process().errors = vec![gl::OUT_OF_MEMORY];
    for error in [gl::INVALID_VALUE, gl::INVALID_ENUM, gl::INVALID_VALUE] {
        context.fail(error);
    }
    assert_eq!(context.take_error(), gl::INVALID_VALUE);
    assert_eq!(context.take_error(), gl::INVALID_ENUM);
    assert!(gpu.process().asked.is_empty());
    assert_eq!(context.take_error(), gl::OUT_OF_MEMORY);
    assert_eq!(context.take_error(), gl::NO_ERROR);
}

#[test]
fn a_lost_context_does_nothing() {
    let (mut context, gpu) = context();
    let buffer = context.create_buffer().unwrap();
    let shader = context.create_shader(gl::VERTEX_SHADER).unwrap();
    let program = context.create_program().unwrap();
    context.fail(gl::INVALID_VALUE);
    gpu.process().is_lost = true;
    assert!(!context.is_lost() && context.attributes() == Some(ATTRIBUTES));
    assert!(context.is_lost_now() && context.is_lost());
    assert_eq!(context.attributes(), None);
    // It hears so once, and nothing of what was wrong before.
    context.fail(gl::INVALID_VALUE);
    assert_eq!(context.take_error(), gl::CONTEXT_LOST_WEBGL);
    assert_eq!(context.take_error(), gl::NO_ERROR);
    assert!(context.is_lost_now());
    assert_eq!(context.take_error(), gl::NO_ERROR);

    assert!(context.create_buffer().is_none());
    assert!(context.create_shader(gl::VERTEX_SHADER).is_none());
    assert!(context.create_program().is_none());
    assert!(!context.is_buffer(&buffer) && !context.is_shader(&shader));
    assert!(!context.is_program(&program));
    assert!(!context.bind_buffer(gl::ARRAY_BUFFER, Some(&buffer)));
    assert!(!context.bind_buffer(gl::ARRAY_BUFFER, None));
    assert!(!context.use_program(None, None));
    assert!(!context.delete_buffer(&buffer) && !buffer.is_deleted());
    assert_eq!(context.source_of_shader(&shader), None);
    assert_eq!(context.compiled(&shader, |_| ()), None);
    assert_eq!(context.linked(&program, |_| ()), None);
    context.run(&Command::Flush);
    context.send();
    let process = gpu.process();
    assert!(process.told.is_empty() && process.asked.is_empty());
}

/// It is found out by whatever is asked, or sent.
#[test]
fn a_context_is_lost_as_it_is_asked_or_sent_something() {
    let ask: [fn(&mut Context, &Shader, &Program); 4] = [
        |context, _, _| assert_eq!(context.take_error(), gl::CONTEXT_LOST_WEBGL),
        |context, shader, _| assert_eq!(context.compiled(shader, |_| ()), None),
        |context, _, program| assert_eq!(context.linked(program, |_| ()), None),
        |context, _, _| context.send(),
    ];
    for (ask, has_more) in ask.into_iter().zip([false, false, false, true]) {
        let (mut context, gpu) = context();
        let shader = context.create_shader(gl::VERTEX_SHADER).unwrap();
        let program = context.create_program().unwrap();
        context.send();
        gpu.told();
        if has_more {
            context.run(&Command::Flush);
        }
        gpu.process().is_lost = true;
        ask(&mut context, &shader, &program);
        assert!(context.is_lost());
        assert!(gpu.told().is_empty());
    }
}

#[test]
fn a_buffer_is_there_till_it_is_deleted_or_let_go() {
    let (mut context, gpu) = context();
    let [one, other] = [(); 2].map(|()| context.create_buffer().unwrap());
    let created = |number| format!("CreateBuffer {{ buffer: BufferId({number}) }}");
    context.send();
    assert_eq!(gpu.told(), [created(1), created(2)]);
    assert!(!context.is_buffer(&one), "nothing was bound");
    let bind = |context: &mut Context, target, buffer: &Buffer| {
        let is_bound = context.bind_buffer(target, Some(buffer));
        (is_bound, errors(context))
    };
    assert_eq!(bind(&mut context, gl::ARRAY_BUFFER, &one), (true, vec![]));
    assert!(context.is_buffer(&one));
    // It is for one of the two alone.
    let wrong = |error| (false, vec![error]);
    let indices = bind(&mut context, gl::ELEMENT_ARRAY_BUFFER, &one);
    assert_eq!(indices, wrong(gl::INVALID_OPERATION));
    assert_eq!(bind(&mut context, 1, &one), wrong(gl::INVALID_ENUM));
    assert_eq!(
        bind(&mut context, gl::ELEMENT_ARRAY_BUFFER, &other),
        (true, vec![])
    );
    assert!(context.bind_buffer(gl::ARRAY_BUFFER, None));
    let bound = |target, buffer| format!("{:?}", Command::BindBuffer { target, buffer });
    context.send();
    let all = [
        bound(gl::ARRAY_BUFFER, Some(BufferId(1))),
        bound(gl::ELEMENT_ARRAY_BUFFER, Some(BufferId(2))),
        bound(gl::ARRAY_BUFFER, None),
    ];
    assert_eq!(gpu.told(), all);

    let deleted = |number| format!("DeleteBuffer {{ buffer: BufferId({number}) }}");
    assert!(context.delete_buffer(&one) && !context.delete_buffer(&one));
    assert!(one.is_deleted() && !context.is_buffer(&one));
    assert_eq!(
        bind(&mut context, gl::ARRAY_BUFFER, &one),
        wrong(gl::INVALID_OPERATION)
    );
    drop(one);
    context.send();
    assert_eq!(gpu.told(), [deleted(1)]);
    // A GC found out that the page can't reach it.
    std::thread::spawn(move || drop(other)).join().unwrap();
    context.send();
    assert_eq!(gpu.told(), [deleted(2)]);
}

#[test]
fn an_object_is_of_one_context() {
    let ((mut context, gpu), (mut another, _)) = (context(), self::context());
    let buffer = another.create_buffer().unwrap();
    let shader = another.create_shader(gl::VERTEX_SHADER).unwrap();
    let program = another.create_program().unwrap();
    assert!(another.bind_buffer(gl::ARRAY_BUFFER, Some(&buffer)));
    let wrong: [&dyn Fn(&mut Context) -> bool; 8] = [
        &|context| context.bind_buffer(gl::ARRAY_BUFFER, Some(&buffer)),
        &|context| context.delete_buffer(&buffer),
        &|context| context.may_use_shader(&shader),
        &|context| context.may_use_program(&program),
        &|context| context.use_program(Some(&program), None),
        &|context| context.compiled(&shader, |_| ()).is_some(),
        &|context| {
            context.delete_program(&program);
            context.delete_shader(&shader);
            program.is_deleted() || shader.is_deleted()
        },
        &|context| {
            context.compile_shader(&shader);
            context.shader_source(&shader, "");
            context.link_program(&program);
            context.source_of_shader(&shader).is_some()
        },
    ];
    for (which, wrong) in wrong.iter().enumerate() {
        assert!(!wrong(&mut context), "{which}");
        assert_eq!(errors(&mut context), [gl::INVALID_OPERATION], "{which}");
    }
    assert!(!context.is_buffer(&buffer));
    assert!(!context.is_shader(&shader) && !context.is_program(&program));
    context.send();
    assert!(gpu.told().is_empty());
    assert!(another.is_buffer(&buffer) && another.is_shader(&shader));
}

#[test]
fn a_shader_is_compiled_once_and_how_is_asked_once() {
    let (mut context, gpu) = context();
    assert!(context.create_shader(5).is_none());
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    let shader = context.create_shader(gl::FRAGMENT_SHADER).unwrap();
    assert_eq!(shader.kind(), gl::FRAGMENT_SHADER);
    assert_eq!(context.source_of_shader(&shader).as_deref(), Some(""));
    let source = "// \u{e9}\u{1F600}";
    context.shader_source(&shader, source);
    assert_eq!(context.source_of_shader(&shader).as_deref(), Some(source));
    context.compile_shader(&shader);
    assert!(gpu.process().asked.is_empty());
    let is_ok = |context: &mut Context| context.compiled(&shader, |compiled| compiled.is_ok);
    assert_eq!([(); 2].map(|()| is_ok(&mut context)), [Some(true); 2]);
    assert_eq!(gpu.process().asked, ["ShaderId(1)"]);
    let told = gpu.told();
    assert_eq!(
        told[1],
        "ShaderSource { shader: ShaderId(1), source: \"// ???\" }"
    );
    assert_eq!(told[2..], ["CompileShader { shader: ShaderId(1) }"]);
    // What was called before it goes first, if one message doesn't hold both.
    for _ in 0..64 {
        context.run(&Command::Flush);
    }
    context.shader_source(&shader, &" ".repeat(MAX_BATCH_BYTES - 64));
    context.send();
    let told = gpu.told();
    assert_eq!(told.len(), 65);
    assert!(told[..64].iter().all(|command| command == "Flush"));
    assert!(told[64].starts_with("ShaderSource"));
    assert!(errors(&mut context).is_empty());
    // One that no message holds.
    gpu.told();
    context.shader_source(&shader, &" ".repeat(MAX_BATCH_BYTES));
    context.send();
    assert_eq!(errors(&mut context), [gl::OUT_OF_MEMORY]);
    assert!(gpu.told().is_empty());
    gpu.process().fails_to_compile = true;
    context.compile_shader(&shader);
    assert_eq!(is_ok(&mut context), Some(false));
    let log = context.compiled(&shader, |compiled| compiled.log.as_str().to_owned());
    assert_eq!(log.as_deref(), Some("said"));
    assert_eq!(gpu.process().asked.len(), 2);
}

/// Deleted, a shader is there while a program has it, and a program while the context
/// draws with it.
#[test]
fn what_is_in_use_is_deleted_after() {
    let (mut context, gpu) = context();
    let shader = context.create_shader(gl::VERTEX_SHADER).unwrap();
    let [one, other] = [(); 2].map(|()| context.create_program().unwrap());
    context.attach_shader(&one, &shader);
    context.attach_shader(&other, &shader);
    context.link_program(&one);
    assert!(context.use_program(Some(&one), None));
    let gone = |context: &mut Context, f: &dyn Fn(&mut Context)| {
        context.send();
        gpu.told();
        told(context, &gpu, f).0
    };
    assert!(gone(&mut context, &|context| context.delete_shader(&shader)).is_empty());
    assert!(gone(&mut context, &|context| context.delete_program(&one)).is_empty());
    assert!(shader.is_deleted() && one.is_deleted() && !one.is_gone());
    assert!(context.is_shader(&shader) && context.is_program(&one));
    assert!(context.may_use_shader(&shader) && context.may_use_program(&one));

    // Drawing with it again is no end of it.
    let use_again = gone(&mut context, &|context| {
        assert!(context.use_program(Some(&one), Some(&one)));
    });
    assert!(use_again.is_empty());
    let ended = gone(&mut context, &|context| {
        assert!(context.use_program(None, Some(&one)))
    });
    let deleted = "DeleteProgram { program: ProgramId(2) }";
    assert_eq!(ended, ["UseProgram { program: None }", deleted]);
    assert!(one.is_gone() && !context.is_program(&one));
    assert!(!context.may_use_program(&one));
    assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
    assert!(gone(&mut context, &|context| context.release_shader(&shader)).is_empty());
    let ended = gone(&mut context, &|context| {
        context.delete_program(&other);
        context.release_shader(&shader);
    });
    let deleted = [
        "DeleteProgram { program: ProgramId(3) }",
        "DeleteShader { shader: ShaderId(1) }",
    ];
    assert_eq!(ended, deleted);
    assert!(!context.is_shader(&shader));
    drop((shader, one, other));
    assert!(gone(&mut context, &|_| {}).is_empty());

    // One that isn't deleted stays when it is in use no more.
    let shader = context.create_shader(gl::VERTEX_SHADER).unwrap();
    let program = context.create_program().unwrap();
    context.attach_shader(&program, &shader);
    let ended = gone(&mut context, &|context| {
        context.delete_program(&program);
        context.release_shader(&shader);
    });
    assert_eq!(ended, ["DeleteProgram { program: ProgramId(5) }"]);
    assert!(context.is_shader(&shader));
}

#[test]
fn a_program_draws_once_it_is_linked() {
    let (mut context, gpu) = context();
    let program = context.create_program().unwrap();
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
    let program = context.create_program().unwrap();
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

#[test]
fn shaders_and_programs_tell_their_numbers() {
    let (mut context, gpu) = context();
    let shader = context.create_shader(gl::VERTEX_SHADER).unwrap();
    let program = context.create_program().unwrap();
    context.attach_shader(&program, &shader);
    context.link_program(&program);
    assert!(context.use_program(Some(&program), None));
    let of_shader = |context: &mut Context, name| context.shader_parameter(&shader, name);
    let of_program = |context: &mut Context, name| context.program_parameter(&program, name, 1);
    let is = |is| Parameter::Bool(is);
    for is_ok in [true, false] {
        gpu.process().fails_to_compile = !is_ok;
        context.compile_shader(&shader);
        assert_eq!(of_shader(&mut context, gl::COMPILE_STATUS), is(is_ok));
        context.link_program(&program);
        assert_eq!(of_program(&mut context, gl::LINK_STATUS), is(is_ok));
    }
    for is_deleted in [false, true] {
        if is_deleted {
            context.delete_shader(&shader);
            context.delete_program(&program);
        }
        assert_eq!(of_shader(&mut context, gl::DELETE_STATUS), is(is_deleted));
        assert_eq!(of_program(&mut context, gl::DELETE_STATUS), is(is_deleted));
    }
    let kind = Parameter::Enum(gl::VERTEX_SHADER);
    assert_eq!(of_shader(&mut context, gl::SHADER_TYPE), kind);
    let one = Parameter::Number(1);
    assert_eq!(of_program(&mut context, gl::ATTACHED_SHADERS), one);
    assert_eq!(of_program(&mut context, gl::ACTIVE_ATTRIBUTES), one);
    assert!(errors(&mut context).is_empty());
    assert_eq!(of_shader(&mut context, gl::LINK_STATUS), Parameter::None);
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    assert_eq!(
        of_program(&mut context, gl::COMPILE_STATUS),
        Parameter::None
    );
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    assert!(context.use_program(None, Some(&program)));
    assert_eq!(of_program(&mut context, gl::DELETE_STATUS), Parameter::None);
    assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
}
