//! What the GPU tells of what it did, once it has, and what a vertex shader writes to buffers
//! (transform feedback): what only WebGL 2 has.

use std::thread;
use std::time::Duration;

use gfx::Size;
use gl_angle::{Display, gl};
use protocol::webgl::{
    ActiveInfo, Answer, Awaited, BufferId, BytesOf, Command, Data, DrawingBufferAttributes, Linked,
    MAX_VARYINGS, Numbers, Plain, ProgramId, QueryId, Question, ShaderId, SyncId,
    TransformFeedbackId, WebGlVersion,
};
use protocol::{BoundedString, BoundedVec};

use super::context::{Context, Over, came_of_waiting, varyings};
use super::drawing_buffer::tests::{error, new, run};
use super::pictures::tests::Viz;
use super::tests::with_angle;
use crate::wgpu_renderer::drawing_tests;

const SIZE: Size = Size::new(32, 16);
const PROGRAM: ProgramId = ProgramId(1);
const ANY: u32 = gl::GL_ANY_SAMPLES_PASSED;
const WRITTEN: u32 = gl::GL_TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN;
const BUFFER: u32 = gl::GL_TRANSFORM_FEEDBACK_BUFFER;
const FEEDBACK: TransformFeedbackId = TransformFeedbackId(1);

/// A context of WebGL 2's with a program in use that draws points, and has what a vertex
/// shader gives: `numbers` and `whole`.
fn with_context(test: impl FnOnce(&mut Display, &mut Context) + Send + 'static) {
    let _gpu = drawing_tests::gpu();
    with_angle(move |display| {
        let viz = Viz::new();
        let buffer = DrawingBufferAttributes::default();
        let (mut context, _) = new(display, &viz.images, WebGlVersion::Two, SIZE, buffer);
        let mut commands = vec![Command::CreateProgram { program: PROGRAM }];
        let vertex = "#version 300 es
            out vec2 numbers;
            flat out int whole;
            void main() {
                numbers = vec2(gl_VertexID, 2 * gl_VertexID);
                whole = -gl_VertexID;
                gl_Position = vec4(0, 0, 0, 1);
                // Without one, nothing is drawn on Direct3D.
                gl_PointSize = 1.0;
            }";
        let fragment = "#version 300 es
            precision mediump float; out vec4 color; void main() { color = vec4(1); }";
        for (shader, kind, source) in [
            (ShaderId(1), gl::GL_VERTEX_SHADER, vertex),
            (ShaderId(2), gl::GL_FRAGMENT_SHADER, fragment),
        ] {
            commands.extend([
                Command::CreateShader { shader, kind },
                Command::ShaderSource { shader, source },
                Command::CompileShader { shader },
                Command::AttachShader {
                    program: PROGRAM,
                    shader,
                },
            ]);
        }
        run(display, &mut context, &commands);
        test(display, &mut context);
    });
}

/// Links the program again, so that it writes `names`, and has it in use if that went well.
fn link(display: &mut Display, context: &mut Context, names: &[u8], mode: u32) -> Linked {
    let program = PROGRAM;
    let names = Data(names);
    let commands = [
        Command::TransformFeedbackVaryings {
            program,
            names,
            mode,
        },
        Command::LinkProgram { program },
    ];
    run(display, context, &commands);
    let linked = match context.answer(display, Question::Linked(program)) {
        Ok(Answer::Linked(linked)) => linked,
        other => panic!("{other:?}"),
    };
    if linked.is_ok {
        let program = Some(program);
        run(display, context, &[Command::UseProgram { program }]);
    }
    linked
}

fn points(first: i32, count: i32) -> Command<'static> {
    Command::DrawArrays {
        mode: gl::GL_POINTS,
        first,
        count,
    }
}

fn ask(
    display: &mut Display,
    context: &mut Context,
    all: &[Awaited],
) -> Result<Vec<Option<u32>>, Over> {
    let all = BoundedVec::try_new(all.to_vec()).unwrap();
    match context.answer(display, Question::Done(all))? {
        Answer::Done(done) => Ok(done.to_vec()),
        other => panic!("{other:?}"),
    }
}

/// What came of `all`, once the GPU is done with each of them.
fn done(display: &mut Display, context: &mut Context, all: &[Awaited]) -> Vec<u32> {
    loop {
        let done = ask(display, context, all).unwrap();
        assert_eq!(done.len(), all.len());
        if let Some(done) = done.into_iter().collect() {
            return done;
        }
        thread::sleep(Duration::from_millis(1));
    }
}

fn count(target: u32, query: QueryId, drawn: Command<'static>) -> [Command<'static>; 4] {
    [
        Command::CreateQuery { query },
        Command::BeginQuery { target, query },
        drawn,
        Command::EndQuery { target },
    ]
}

#[test]
fn a_fence_is_done_or_not() {
    let waited = [
        gl::GL_ALREADY_SIGNALED,
        gl::GL_CONDITION_SATISFIED,
        gl::GL_TIMEOUT_EXPIRED,
        gl::GL_WAIT_FAILED,
    ];
    assert_eq!(waited.map(came_of_waiting), [Some(1), Some(1), None, None]);
}

/// Nobody has the commands sent to the GPU but who asks whether it is done with them.
#[test]
fn the_gpu_says_what_it_is_done_with() {
    with_context(|display, context| {
        link(display, context, b"", gl::GL_INTERLEAVED_ATTRIBS);
        let [with, without] = [QueryId(5), QueryId(1)];
        let [first, second] = [SyncId(1), SyncId(7)];
        let conservative = gl::GL_ANY_SAMPLES_PASSED_CONSERVATIVE;
        for (target, query, drawn, fence) in
            [(ANY, with, 1, first), (conservative, without, 0, second)]
        {
            run(display, context, &count(target, query, points(0, drawn)));
            run(display, context, &[Command::FenceSync { fence }]);
        }
        assert_eq!(done(display, context, &[Awaited::Fence(first)]), [1]);
        let all = [
            Awaited::Query(without),
            Awaited::Fence(second),
            Awaited::Query(with),
        ];
        // In the order in which they are asked for.
        let came = done(display, context, &all);
        assert!(matches!(came[..], [0, 1, 1]), "{came:?}");
        assert_eq!(ask(display, context, &[]).unwrap(), []);
        assert_eq!(error(display, context), gl::GL_NO_ERROR);
        // Nothing has come of one that counts, and nobody waits for that.
        let (target, query) = (conservative, without);
        run(display, context, &[Command::BeginQuery { target, query }]);
        assert_eq!(ask(display, context, &[all[0]]).unwrap(), [None]);
        assert_eq!(error(display, context), gl::GL_INVALID_OPERATION);
        run(display, context, &[Command::EndQuery { target }]);
        let commands = [
            Command::DeleteQuery { query: with },
            Command::DeleteSync { fence: first },
        ];
        run(display, context, &commands);
        for gone in [Awaited::Query(with), Awaited::Fence(first)] {
            let all = [Awaited::Query(without), gone];
            let asked = ask(display, context, &all);
            assert!(matches!(asked, Err(Over::Lost(_))), "{gone:?}: {asked:?}");
        }
        assert_eq!(error(display, context), gl::GL_NO_ERROR);
    });
}

#[test]
fn a_program_writes_to_a_buffer_what_is_named() {
    with_context(|display, context| {
        let mode = gl::GL_INTERLEAVED_ATTRIBS;
        let linked = link(display, context, b"numbers\0whole\0", mode);
        assert!(linked.is_ok, "{linked:?}");
        let varying = |name: &str, kind| ActiveInfo {
            name: BoundedString::try_new(name.to_owned()).unwrap(),
            kind,
            size: 1,
            location: -1,
        };
        // `FLOAT_VEC2` and `INT`.
        let all = [varying("numbers", 0x8B50), varying("whole", 0x1404)];
        assert_eq!(linked.varyings[..], all);
        assert_eq!(linked.varyings_mode, mode);

        let (query, buffer) = (QueryId(1), Some(BufferId(1)));
        let bind = |feedback| Command::BindTransformFeedback { feedback };
        let commands = [
            Command::CreateBuffer {
                buffer: BufferId(1),
            },
            Command::CreateTransformFeedback { feedback: FEEDBACK },
            bind(Some(FEEDBACK)),
            Command::BindBuffer {
                target: BUFFER,
                buffer,
            },
            Command::BufferDataFrom {
                target: BUFFER,
                data: Data(&[0x55; 48]),
                usage: gl::GL_STATIC_DRAW,
            },
            Command::BindBufferRange {
                target: BUFFER,
                index: 0,
                buffer,
                offset: 0,
                size: 48,
            },
            Command::CreateQuery { query },
            Command::BeginQuery {
                target: WRITTEN,
                query,
            },
            Command::BeginTransformFeedback {
                mode: gl::GL_POINTS,
            },
            points(1, 1),
            Command::Plain(Plain::PauseTransformFeedback {}),
            points(5, 1),
        ];
        run(display, context, &commands);
        let integers = |display: &mut Display, context: &mut Context, which| match context
            .answer(display, Question::Integers(which))
        {
            Ok(Answer::Integers(numbers)) => numbers.to_vec(),
            other => panic!("{other:?}"),
        };
        let size = |display: &mut Display, context: &mut Context| {
            let name = gl::GL_TRANSFORM_FEEDBACK_BUFFER_SIZE;
            integers(display, context, Numbers::OfIndexed { name, index: 0 })
        };
        let state = |display: &mut Display, context: &mut Context| {
            [
                gl::GL_TRANSFORM_FEEDBACK_ACTIVE,
                gl::GL_TRANSFORM_FEEDBACK_PAUSED,
            ]
            .map(|name| integers(display, context, Numbers::OfContext { name }))
        };
        assert_eq!(state(display, context), [[1], [1]]);
        assert_eq!(size(display, context), [48]);
        let commands = [
            Command::ResumeTransformFeedback,
            points(2, 2),
            Command::Plain(Plain::EndTransformFeedback {}),
            Command::EndQuery { target: WRITTEN },
            points(0, 1),
            bind(None),
        ];
        run(display, context, &commands);
        // The buffer is that one's, not the context's own.
        assert_eq!(size(display, context), [0]);
        assert_eq!(state(display, context), [[0], [0]]);
        run(display, context, &[bind(Some(FEEDBACK))]);
        assert_eq!(size(display, context), [48]);
        let delete = Command::DeleteTransformFeedback { feedback: FEEDBACK };
        run(display, context, &[bind(None), delete]);
        assert_eq!(done(display, context, &[Awaited::Query(query)]), [3]);
        let which = BytesOf {
            target: gl::GL_COPY_READ_BUFFER,
            offset: 0,
            bytes: 48,
        };
        let read = Command::BindBuffer {
            target: which.target,
            buffer,
        };
        run(display, context, &[read]);
        let bytes = match context.answer(display, Question::BufferBytes(which)) {
            Ok(Answer::BufferBytes(Some(bytes))) => bytes,
            other => panic!("{other:?}"),
        };
        let of = |vertex: u8| {
            let float = f32::from(vertex);
            let whole = -i32::from(vertex);
            [
                float.to_ne_bytes(),
                (2.0 * float).to_ne_bytes(),
                whole.to_ne_bytes(),
            ]
        };
        let wanted = [of(1), of(2), of(3), [[0x55; 4]; 3]];
        assert_eq!(bytes[..], *wanted.as_flattened().as_flattened());
        assert_eq!(error(display, context), gl::GL_NO_ERROR);
    });
}

#[test]
fn names_are_as_many_as_have_an_end() {
    // One that is too many is told of, and no others.
    let all = b"n\0".repeat(300);
    assert_eq!(varyings(&all).len(), MAX_VARYINGS + 1);
    with_context(|display, context| {
        let mode = gl::GL_SEPARATE_ATTRIBS;
        let linked = link(display, context, b"whole\0numbers\0whole", mode);
        let names: Vec<_> = linked.varyings.iter().map(|it| it.name.as_str()).collect();
        assert_eq!(
            (linked.is_ok, &names[..]),
            (true, &["whole", "numbers"][..])
        );
        assert_eq!(linked.varyings_mode, mode);
        // One without letters is a name, which nothing has.
        assert!(!link(display, context, b"whole\0\0", mode).is_ok);
        assert!(link(display, context, b"", mode).is_ok);
        assert_eq!(error(display, context), gl::GL_NO_ERROR);
        // Those that are too many are all as wrong, however many they are.
        for names in [b"whole\0".repeat(129), b"\0".repeat(1 << 18)] {
            let linked = link(display, context, &names, gl::GL_INTERLEAVED_ATTRIBS);
            assert!(!linked.is_ok && linked.varyings.is_empty(), "{linked:?}");
        }
    });
}

#[test]
fn what_there_isnt_loses_the_context() {
    let feedback = FEEDBACK;
    let query = QueryId(1);
    let fence = SyncId(1);
    for wrong in [
        vec![Command::BeginQuery { target: ANY, query }],
        vec![Command::DeleteQuery { query }],
        vec![Command::CreateQuery { query }; 2],
        vec![Command::DeleteSync { fence }],
        vec![Command::FenceSync { fence }; 2],
        vec![Command::BindTransformFeedback {
            feedback: Some(feedback),
        }],
        vec![Command::DeleteTransformFeedback { feedback }],
        vec![
            Command::CreateTransformFeedback { feedback },
            Command::DeleteTransformFeedback { feedback },
            Command::BindTransformFeedback {
                feedback: Some(feedback),
            },
        ],
        vec![Command::CreateTransformFeedback { feedback }; 2],
        vec![Command::TransformFeedbackVaryings {
            program: ProgramId(2),
            names: Data(b""),
            mode: gl::GL_SEPARATE_ATTRIBS,
        }],
    ] {
        with_context(move |display, context| {
            let mut batch = Vec::new();
            for command in &wrong {
                protocol::webgl::push(&mut batch, command).unwrap();
            }
            let ran = context.run(display, &batch);
            assert!(matches!(ran, Err(Over::Lost(_))), "{wrong:?}: {ran:?}");
        });
    }
}
