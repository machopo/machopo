//! Of transform feedback.

use protocol::webgl::{MAX_VARYINGS, TransformFeedbackId};

use super::*;
use crate::object::TransformFeedback;

const TARGET: u32 = gl::TRANSFORM_FEEDBACK;
const BUFFER: u32 = gl::TRANSFORM_FEEDBACK_BUFFER;
const TOGETHER: u32 = gl::INTERLEAVED_ATTRIBS;
const APART: u32 = gl::SEPARATE_ATTRIBS;
const ON: (Parameter, Parameter) = (Parameter::Bool(true), Parameter::Bool(false));
const PAUSED: (Parameter, Parameter) = (Parameter::Bool(true), Parameter::Bool(true));
const OFF: (Parameter, Parameter) = (Parameter::Bool(false), Parameter::Bool(false));

fn text(all: &[Command<'_>]) -> Vec<String> {
    all.iter().map(|one| format!("{one:?}")).collect()
}

fn told_of(context: &mut Context, gpu: &Fake) -> (Vec<String>, Vec<u32>) {
    context.send();
    (gpu.told(), errors(context))
}

/// A program that writes two varyings, `mode` says how, and that is in use.
fn writer(mode: u32) -> (Context, Fake, Program) {
    let (mut context, gpu) = context_2();
    gpu.process().varyings = vec![("numbers", gl::FLOAT_VEC2), ("whole", gl::INT)];
    gpu.process().varyings_mode = mode;
    let program = context.create_program();
    context.link_program(&program);
    assert!(context.use_program(Some(&program), None));
    context.send();
    gpu.told();
    (context, gpu, program)
}

/// Whether it is on, and whether it is paused.
fn state(context: &mut Context) -> (Parameter, Parameter) {
    let active = context.parameter(gl::TRANSFORM_FEEDBACK_ACTIVE);
    (active, context.parameter(gl::TRANSFORM_FEEDBACK_PAUSED))
}

fn pause(context: &mut Context) {
    context.plain(Plain::PauseTransformFeedback {});
}

fn end(context: &mut Context) {
    context.plain(Plain::EndTransformFeedback {});
}

const PAUSE: Command<'_> = Command::Plain(Plain::PauseTransformFeedback {});
const END: Command<'_> = Command::Plain(Plain::EndTransformFeedback {});
const RESUME: Command<'_> = Command::ResumeTransformFeedback;

/// Whoever begins, pauses and ends knows how it is, and nobody is asked.
#[test]
fn what_is_written_goes_on_till_its_end() {
    for mode in [gl::POINTS, gl::LINES, gl::TRIANGLES] {
        let (mut context, gpu, program) = writer(TOGETHER);
        let buffer = context.create_buffer();
        let (its, to) = (Some(&program), [Some(&buffer), None]);
        context.send();
        gpu.told();
        gpu.process().asked.clear();
        assert_eq!(state(&mut context), OFF);
        context.begin_transform_feedback(mode, its, &to);
        assert_eq!(state(&mut context), ON);
        pause(&mut context);
        assert_eq!(state(&mut context), PAUSED);
        context.resume_transform_feedback(its, &to);
        assert_eq!(state(&mut context), ON);
        end(&mut context);
        assert_eq!(state(&mut context), OFF);
        let told = [Command::BeginTransformFeedback { mode }, PAUSE, RESUME, END];
        assert_eq!(told_of(&mut context, &gpu), (text(&told), vec![]));
        assert_eq!(gpu.process().asked, [""; 0]);
        // One that is paused ends as well, and isn't when it begins again.
        context.begin_transform_feedback(mode, its, &to);
        pause(&mut context);
        end(&mut context);
        context.begin_transform_feedback(mode, its, &to);
        assert_eq!(state(&mut context), ON);
        assert!(errors(&mut context).is_empty());
    }
    // WebGL 1 has none.
    let (mut context, _) = context();
    assert_eq!(state(&mut context), (Parameter::None, Parameter::None));
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
}

#[test]
fn it_begins_only_with_all_that_it_needs() {
    let (mut context, gpu, program) = writer(APART);
    let buffers = [(); 2].map(|()| context.create_buffer());
    let [first, second] = [Some(&buffers[0]), Some(&buffers[1])];
    context.send();
    gpu.told();
    let its = Some(&program);
    let points = gl::POINTS;
    for (mode, program, to, error) in [
        (3, its, vec![first, second], gl::INVALID_ENUM),
        (points, None, vec![first, second], gl::INVALID_OPERATION),
        (points, its, vec![first, None], gl::INVALID_OPERATION),
        (
            points,
            its,
            vec![None, second, first],
            gl::INVALID_OPERATION,
        ),
        (points, its, vec![first], gl::INVALID_OPERATION),
        (points, its, vec![], gl::INVALID_OPERATION),
        // None is written to in two places, whether it is needed or not.
        (
            points,
            its,
            vec![first, second, first],
            gl::INVALID_OPERATION,
        ),
        (points, its, vec![first, first], gl::INVALID_OPERATION),
        (
            points,
            its,
            vec![first, second, None, second],
            gl::INVALID_OPERATION,
        ),
    ] {
        context.begin_transform_feedback(mode, program, &to);
        assert_eq!(told_of(&mut context, &gpu), (vec![], vec![error]));
        assert_eq!(state(&mut context), OFF);
    }
    // What isn't on can't go on, be paused or end.
    let wrong = (vec![], vec![gl::INVALID_OPERATION]);
    pause(&mut context);
    assert_eq!(told_of(&mut context, &gpu), wrong);
    end(&mut context);
    assert_eq!(told_of(&mut context, &gpu), wrong);
    context.resume_transform_feedback(its, &[first, second]);
    assert_eq!(told_of(&mut context, &gpu), wrong);

    let begin = Command::BeginTransformFeedback { mode: points };
    let to = [first, second, None, None];
    context.begin_transform_feedback(points, its, &to);
    assert_eq!(told_of(&mut context, &gpu), (text(&[begin]), vec![]));
    context.begin_transform_feedback(points, its, &to);
    assert_eq!(told_of(&mut context, &gpu), wrong);
    context.resume_transform_feedback(its, &to);
    assert_eq!(told_of(&mut context, &gpu), wrong);
    assert_eq!(state(&mut context), ON);
    pause(&mut context);
    context.send();
    gpu.told();
    pause(&mut context);
    assert_eq!(told_of(&mut context, &gpu), wrong);
    // It goes on as it began.
    let other = context.create_program();
    context.link_program(&other);
    context.send();
    gpu.told();
    for (program, to) in [
        (None, vec![first, second]),
        (Some(&other), vec![first, second]),
        (its, vec![first, None]),
        (its, vec![]),
    ] {
        context.resume_transform_feedback(program, &to);
        assert_eq!(told_of(&mut context, &gpu), wrong);
        assert_eq!(state(&mut context), PAUSED);
    }
    end(&mut context);

    // A program that writes nothing begins none.
    gpu.process().varyings.clear();
    context.link_program(&program);
    context.send();
    gpu.told();
    context.begin_transform_feedback(points, its, &to);
    assert_eq!(told_of(&mut context, &gpu), wrong);
}

/// What it began with stays as it is, till the end or a pause.
#[test]
fn what_a_page_may_not_do_meanwhile() {
    let (mut context, gpu, program) = writer(TOGETHER);
    let buffer = context.create_buffer();
    let other = context.create_program();
    context.link_program(&other);
    let feedback = context.create_transform_feedback();
    assert!(!context.is_transform_feedback(&feedback));
    assert!(context.bind_transform_feedback(TARGET, Some(&feedback)));
    assert!(context.is_transform_feedback(&feedback));
    let (its, to) = (Some(&program), [Some(&buffer)]);
    context.begin_transform_feedback(gl::POINTS, its, &to);
    // It stays bound as another is deleted.
    let another = context.create_transform_feedback();
    assert!(context.delete_transform_feedback(&another));
    assert_eq!(state(&mut context), ON);
    // So that the GPU process needn't be asked for it later.
    assert_eq!(context.linked(&other, |linked| linked.is_ok), Some(true));
    context.send();
    gpu.told();
    let wrong = (vec![], vec![gl::INVALID_OPERATION]);
    let bind = |context: &mut Context, index| {
        let base = context.bind_buffer_base(BUFFER, index, Some(&buffer));
        let range = context.bind_buffer_range(BUFFER, index, None, 0, 4);
        assert_eq!(base, range);
        base
    };
    for is_paused in [false, true] {
        if is_paused {
            pause(&mut context);
            context.send();
            gpu.told();
        }
        context.link_program(&program);
        assert_eq!(told_of(&mut context, &gpu), wrong);
        assert!(!bind(&mut context, 0));
        assert_eq!(told_of(&mut context, &gpu), wrong);
        assert!(!context.delete_transform_feedback(&feedback));
        assert_eq!(told_of(&mut context, &gpu), wrong);
        // Another may be linked.
        context.link_program(&other);
        let (told, errors) = told_of(&mut context, &gpu);
        assert_eq!((told.len(), errors), (1, vec![]));
        for program in [None, its, Some(&other)] {
            assert_eq!(context.use_program(program, its), is_paused);
            let (told, errors) = told_of(&mut context, &gpu);
            if is_paused {
                assert_eq!(errors, NONE);
                if program.is_none_or(|program| program.id() != ProgramId(1)) {
                    assert!(context.use_program(its, program));
                }
                context.send();
                gpu.told();
            } else {
                assert_eq!((told, errors), wrong);
            }
        }
        let bound = context.bind_transform_feedback(TARGET, None);
        assert_eq!(bound, is_paused);
        if !is_paused {
            assert_eq!(told_of(&mut context, &gpu), wrong);
        }
    }
    // Of the others, each is on its own: the context's isn't, though that one is.
    let told = Command::BindTransformFeedback { feedback: None };
    assert_eq!(told_of(&mut context, &gpu), (text(&[told]), vec![]));
    assert_eq!(state(&mut context), OFF);
    assert!(bind(&mut context, 0));
    context.link_program(&program);
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    assert!(!context.delete_transform_feedback(&feedback));
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    assert!(context.bind_transform_feedback(TARGET, Some(&feedback)));
    assert_eq!(state(&mut context), PAUSED);
    end(&mut context);
    context.link_program(&program);
    assert!(bind(&mut context, 0));
    context.send();
    gpu.told();
    // One that is deleted isn't bound any more.
    assert!(context.delete_transform_feedback(&feedback));
    let id = TransformFeedbackId(4);
    let told = Command::DeleteTransformFeedback { feedback: id };
    assert_eq!(told_of(&mut context, &gpu), (text(&[told]), vec![]));
    assert!(feedback.is_deleted() && !context.is_transform_feedback(&feedback));
    assert!(!context.delete_transform_feedback(&feedback));
    context.begin_transform_feedback(gl::POINTS, its, &to);
    assert_eq!(state(&mut context), ON);
    // That is the context's own.
    pause(&mut context);
    let another = context.create_transform_feedback();
    assert!(context.bind_transform_feedback(TARGET, Some(&another)));
    assert_eq!(state(&mut context), OFF);
    assert!(context.bind_transform_feedback(TARGET, None));
    assert_eq!(state(&mut context), PAUSED);
}

#[test]
fn one_that_isnt_there_isnt_bound() {
    let (mut context, gpu, _program) = writer(TOGETHER);
    let [first, deleted]: [TransformFeedback; 2] =
        [(); 2].map(|()| context.create_transform_feedback());
    assert!(context.delete_transform_feedback(&deleted));
    let (mut another, _) = context_2();
    let anothers = another.create_transform_feedback();
    context.send();
    let ids = [2, 3].map(TransformFeedbackId);
    let [one, two] = ids.map(|feedback| Command::CreateTransformFeedback { feedback });
    let gone = Command::DeleteTransformFeedback { feedback: ids[1] };
    assert_eq!(gpu.told(), text(&[one, two, gone]));
    let wrong = |context: &mut Context, error| {
        assert_eq!(told_of(context, &gpu), (vec![], vec![error]));
    };
    for gone in [&deleted, &anothers] {
        assert!(!context.bind_transform_feedback(TARGET, Some(gone)));
        wrong(&mut context, gl::INVALID_OPERATION);
    }
    assert!(!context.bind_transform_feedback(BUFFER, Some(&first)));
    wrong(&mut context, gl::INVALID_ENUM);
    assert!(!context.is_transform_feedback(&first));
    assert!(!context.delete_transform_feedback(&anothers));
    wrong(&mut context, gl::INVALID_OPERATION);
    gpu.process().loss = Some(Loss::Gpu);
    assert!(context.is_lost_now());
    assert!(!context.bind_transform_feedback(TARGET, None));
}

/// OpenGL deletes none that didn't end: that would be the page's error, which it didn't make.
#[test]
fn one_that_is_let_go_of_before_its_end_stays() {
    let (mut context, gpu, program) = writer(TOGETHER);
    let buffer = context.create_buffer();
    let its = Some(&program);
    for is_ended in [true, false] {
        let feedback = context.create_transform_feedback();
        assert!(context.bind_transform_feedback(TARGET, Some(&feedback)));
        context.begin_transform_feedback(gl::POINTS, its, &[Some(&buffer)]);
        pause(&mut context);
        if is_ended {
            end(&mut context);
        }
        assert!(context.bind_transform_feedback(TARGET, None));
        context.send();
        gpu.told();
        drop(feedback);
        context.send();
        let deleted = usize::from(is_ended);
        assert_eq!(gpu.told().len(), deleted, "{is_ended}");
    }
    // What it began with can't be linked again, as OpenGL has it.
    context.link_program(&program);
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    // With another context there is nothing of it.
    context.restore(Box::new(gpu.clone()), created_2(), CANVAS);
    let program = context.create_program();
    assert_eq!(program.id(), ProgramId(1), "as the one before");
    context.link_program(&program);
    assert!(errors(&mut context).is_empty());
}

#[test]
fn a_buffer_is_bound_to_be_written_to() {
    let (mut context, gpu) = context_2();
    let (buffer, indices) = (context.create_buffer(), context.create_buffer());
    assert!(context.bind_buffer(gl::ELEMENT_ARRAY_BUFFER, Some(&indices)));
    context.send();
    gpu.told();
    let (id, last) = (Some(BufferId(1)), 3);
    assert!(context.bind_buffer_base(BUFFER, last, Some(&buffer)));
    // At any multiple of 4.
    assert!(context.bind_buffer_range(BUFFER, 0, Some(&buffer), 12, 8));
    assert!(context.bind_buffer_range(BUFFER, 0, None, 3, 1));
    let range = |buffer, offset, size| Command::BindBufferRange {
        target: BUFFER,
        index: 0,
        buffer,
        offset,
        size,
    };
    let base = Command::BindBufferBase {
        target: BUFFER,
        index: last,
        buffer: id,
    };
    let told = [base, range(id, 12, 8), range(None, 3, 1)];
    assert_eq!(told_of(&mut context, &gpu), (text(&told), vec![]));
    let its = Some(&buffer);
    for (index, buffer, offset, size, error) in [
        (last + 1, its, 0, 4, gl::INVALID_VALUE),
        (0, its, 2, 4, gl::INVALID_VALUE),
        (0, its, 4, 6, gl::INVALID_VALUE),
        (0, its, 4, 0, gl::INVALID_VALUE),
        (0, Some(&indices), 0, 4, gl::INVALID_OPERATION),
    ] {
        assert!(!context.bind_buffer_range(BUFFER, index, buffer, offset, size));
        assert_eq!(told_of(&mut context, &gpu), (vec![], vec![error]));
    }
    gpu.process().integers = vec![12];
    let (start, size) = (
        gl::TRANSFORM_FEEDBACK_BUFFER_START,
        gl::TRANSFORM_FEEDBACK_BUFFER_SIZE,
    );
    for name in [start, size] {
        gpu.process().asked.clear();
        assert_eq!(context.indexed_parameter(name, last), Parameter::Number(12));
        let asked = Question::Integers(Numbers::OfIndexed { name, index: last });
        assert_eq!(gpu.process().asked, [format!("{asked:?}")]);
        assert_eq!(context.indexed_parameter(name, last + 1), Parameter::None);
        assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
    }
    assert_eq!(context.feedback_bindings(), last + 1);
    assert_eq!(super::context().0.feedback_bindings(), 0);
}

#[test]
fn which_varyings_a_program_writes() {
    let (mut context, gpu) = context_2();
    let program = context.create_program();
    context.send();
    gpu.told();
    let names = |names: &[&str]| -> Vec<String> { names.iter().map(|&it| it.into()).collect() };
    let four = names(&["a", "b\0c", "", "é"]);
    let told = |names: &str, mode| {
        let id = ProgramId(1);
        vec![format!(
            "TransformFeedbackVaryings {id:?} {names:?} {mode:#x}"
        )]
    };
    for mode in [TOGETHER, APART] {
        context.transform_feedback_varyings(&program, &four, mode);
        let wanted = told("a\0b\0\0é\0", mode);
        assert_eq!(told_of(&mut context, &gpu), (wanted, vec![]));
    }
    // One more than there are buffers for.
    let five = [four, names(&["d"])].concat();
    context.transform_feedback_varyings(&program, &five, APART);
    let wrong = (vec![], vec![gl::INVALID_VALUE]);
    assert_eq!(told_of(&mut context, &gpu), wrong);
    context.transform_feedback_varyings(&program, &five, TOGETHER);
    assert_eq!(told_of(&mut context, &gpu).1, NONE);
    context.transform_feedback_varyings(&program, &five, gl::POINTS);
    let wrong = (vec![], vec![gl::INVALID_ENUM]);
    assert_eq!(told_of(&mut context, &gpu), wrong);
    let many = vec!["n".to_owned(); 5000];
    context.transform_feedback_varyings(&program, &many, TOGETHER);
    let wanted = told(&"n\0".repeat(MAX_VARYINGS + 1), TOGETHER);
    assert_eq!(told_of(&mut context, &gpu), (wanted, vec![]));

    gpu.process().varyings = vec![("a", gl::FLOAT_VEC2), ("b", gl::INT)];
    gpu.process().varyings_mode = APART;
    context.link_program(&program);
    let number = |context: &mut Context, name| context.program_parameter(&program, name, 0);
    let count = gl::TRANSFORM_FEEDBACK_VARYINGS;
    let mode = gl::TRANSFORM_FEEDBACK_BUFFER_MODE;
    assert_eq!(number(&mut context, count), Parameter::Number(2));
    assert_eq!(number(&mut context, mode), Parameter::Enum(APART));
    let varying = context.transform_feedback_varying(&program, 1);
    assert_eq!(varying, Some(active(("b", gl::INT, 1, -1))));
    assert_eq!(context.transform_feedback_varying(&program, 2), None);
    assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
    gpu.process().fails_to_compile = true;
    context.link_program(&program);
    assert_eq!(context.transform_feedback_varying(&program, 0), None);
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
    context.send();
    gpu.told();
    context.delete_program(&program);
    context.send();
    gpu.told();
    context.transform_feedback_varyings(&program, &[], TOGETHER);
    assert_eq!(context.transform_feedback_varying(&program, 0), None);
    let wrong = (vec![], vec![gl::INVALID_VALUE]);
    assert_eq!(told_of(&mut context, &gpu), wrong);

    // WebGL 1 has none of it.
    let (mut context, _) = super::context();
    let program = context.create_program();
    for name in [count, mode] {
        let none = context.program_parameter(&program, name, 0);
        assert_eq!(
            (none, errors(&mut context)),
            (Parameter::None, vec![gl::INVALID_ENUM])
        );
    }
}
