//! Of queries and fences.

use protocol::webgl::{MAX_AWAITED, QueryId, SyncId};

use super::*;
use crate::object::{FenceSync, Query};

const ANY: u32 = gl::ANY_SAMPLES_PASSED;
const ABOUT: u32 = gl::ANY_SAMPLES_PASSED_CONSERVATIVE;
const WRITTEN: u32 = gl::TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN;
const COMPLETE: u32 = gl::SYNC_GPU_COMMANDS_COMPLETE;

fn told_of(context: &mut Context, gpu: &Fake) -> (Vec<String>, Vec<u32>) {
    context.send();
    (gpu.told(), errors(context))
}

fn text<T: std::fmt::Debug>(all: &[T]) -> Vec<String> {
    all.iter().map(|one| format!("{one:?}")).collect()
}

/// Which it was asked for since the last time, each time.
fn asked(gpu: &Fake) -> Vec<String> {
    std::mem::take(&mut gpu.process().asked)
}

fn question(all: &[Awaited]) -> String {
    let all = BoundedVec::try_new(all.to_vec()).unwrap();
    format!("{:?}", Question::Done(all))
}

fn fence(context: &mut Context) -> FenceSync {
    context.fence_sync(COMPLETE, 0).unwrap()
}

/// One that counted what `target` does.
fn counted(context: &mut Context, target: u32) -> Query {
    let query = context.create_query();
    assert!(context.begin_query(target, &query, None));
    assert!(context.end_query(target, Some(&query)));
    query
}

fn is_there(context: &mut Context, query: &Query) -> bool {
    match context.query_parameter(query, gl::QUERY_RESULT_AVAILABLE) {
        Parameter::Bool(is_there) => is_there,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_query_counts_from_its_beginning_to_its_end() {
    let (mut context, gpu) = context_2();
    let query = context.create_query();
    let id = QueryId(1);
    assert!(!context.is_query(&query));
    assert!(context.begin_query(ANY, &query, None));
    assert!(context.is_query(&query));
    assert!(context.is_current_query(ANY, gl::CURRENT_QUERY, Some(&query)));
    assert!(context.end_query(ANY, Some(&query)));
    assert!(context.delete_query(&query));
    assert!(!context.is_query(&query) && query.is_deleted());
    assert!(!context.delete_query(&query));
    let commands = [
        Command::CreateQuery { query: id },
        Command::BeginQuery {
            target: ANY,
            query: id,
        },
        Command::EndQuery { target: ANY },
        Command::DeleteQuery { query: id },
    ];
    let told = told_of(&mut context, &gpu);
    assert_eq!(told, (text(&commands), vec![]));

    // It counts no more once it is deleted.
    let query = context.create_query();
    assert!(context.begin_query(WRITTEN, &query, None));
    context.send();
    gpu.told();
    assert!(context.delete_query(&query));
    let commands = [
        Command::EndQuery { target: WRITTEN },
        Command::DeleteQuery { query: QueryId(2) },
    ];
    let told = told_of(&mut context, &gpu);
    assert_eq!(told, (text(&commands), vec![]));
}

#[test]
fn a_query_that_is_wrong() {
    let (mut context, gpu) = context_2();
    let [query, other] = [(); 2].map(|()| context.create_query());
    context.send();
    gpu.told();
    let wrong = |context: &mut Context, error| {
        assert_eq!(told_of(context, &gpu), (vec![], vec![error]));
    };
    assert!(!context.begin_query(gl::ARRAY_BUFFER, &query, None));
    wrong(&mut context, gl::INVALID_ENUM);
    for target in [ANY, WRITTEN] {
        assert!(!context.end_query(target, None));
        wrong(&mut context, gl::INVALID_OPERATION);
    }
    assert!(!context.end_query(gl::ARRAY_BUFFER, None));
    wrong(&mut context, gl::INVALID_ENUM);
    // Not one that never began, nor one that didn't end.
    let of = |context: &mut Context, query: &Query, name| {
        assert_eq!(context.query_parameter(query, name), Parameter::None);
    };
    of(&mut context, &query, gl::QUERY_RESULT);
    wrong(&mut context, gl::INVALID_OPERATION);
    assert!(context.begin_query(ANY, &query, None));
    context.send();
    gpu.told();
    of(&mut context, &query, gl::QUERY_RESULT_AVAILABLE);
    wrong(&mut context, gl::INVALID_OPERATION);
    // One at a time, and none is of two kinds.
    assert!(!context.begin_query(ABOUT, &other, Some(&query)));
    wrong(&mut context, gl::INVALID_OPERATION);
    assert!(!context.end_query(ABOUT, Some(&query)));
    wrong(&mut context, gl::INVALID_OPERATION);
    assert!(context.end_query(ANY, Some(&query)));
    context.send();
    gpu.told();
    for target in [ABOUT, WRITTEN, gl::ARRAY_BUFFER] {
        assert!(!context.begin_query(target, &query, None));
        wrong(&mut context, gl::INVALID_OPERATION);
    }
    of(&mut context, &query, gl::CURRENT_QUERY);
    wrong(&mut context, gl::INVALID_ENUM);
    assert_eq!(asked(&gpu), text::<u32>(&[]));

    // Of what counts, a page is told only by its own target.
    let its = Some(&query);
    for (target, name, current, wanted, error) in [
        (ANY, gl::CURRENT_QUERY, its, true, None),
        (ABOUT, gl::CURRENT_QUERY, its, false, None),
        (ANY, gl::CURRENT_QUERY, None, false, None),
        (ANY, gl::QUERY_RESULT, its, false, Some(gl::INVALID_ENUM)),
        (
            gl::ARRAY_BUFFER,
            gl::CURRENT_QUERY,
            None,
            false,
            Some(gl::INVALID_ENUM),
        ),
    ] {
        let is = context.is_current_query(target, name, current);
        assert_eq!((is, errors(&mut context)), (wanted, Vec::from_iter(error)));
    }

    // One that is deleted, though it counted, and one of another context.
    let (mut another, _) = context_2();
    let anothers = another.create_query();
    assert!(another.begin_query(ANY, &anothers, None));
    let counted = counted(&mut context, ANY);
    assert!(context.delete_query(&other) && context.delete_query(&counted));
    context.send();
    gpu.told();
    for gone in [&other, &counted, &anothers] {
        assert!(!context.begin_query(ANY, gone, None));
        wrong(&mut context, gl::INVALID_OPERATION);
        of(&mut context, gone, gl::QUERY_RESULT);
        wrong(&mut context, gl::INVALID_OPERATION);
    }
    // That one counts on.
    assert!(!context.delete_query(&anothers));
    wrong(&mut context, gl::INVALID_OPERATION);
    assert!(another.end_query(ANY, Some(&anothers)));
    gpu.process().loss = Some(Loss::Gpu);
    assert!(context.is_lost_now());
    assert!(!context.begin_query(ANY, &query, None));
    assert!(!context.end_query(ANY, Some(&query)));
    assert!(!context.is_current_query(ANY, gl::CURRENT_QUERY, Some(&query)));
}

/// Nothing new is told while a task goes on, and all is asked for at once.
#[test]
fn what_is_done_is_asked_for_once_in_a_task() {
    let (mut context, gpu) = context_2();
    let [first, second] = [ANY, WRITTEN].map(|target| counted(&mut context, target));
    let sync = fence(&mut context);
    let [one, two] = [QueryId(1), QueryId(2)].map(Awaited::Query);
    let three = Awaited::Fence(SyncId(3));
    gpu.process().done = vec![(one, 7), (two, 9), (three, 1)];
    // Not in the task that they ended in, however often one asks.
    for _ in 0..2 {
        assert!(!is_there(&mut context, &first));
        let result = context.query_parameter(&first, gl::QUERY_RESULT);
        assert_eq!(result, Parameter::Enum(0));
        let waited = context.client_wait_sync(&sync, 0, 0);
        assert_eq!(waited, gl::TIMEOUT_EXPIRED);
        context.send();
    }
    assert_eq!(asked(&gpu), text::<u32>(&[]));
    context.end_task();
    gpu.process().done = vec![(one, 7)];
    // The one that the page wants to know of comes first.
    assert!(!is_there(&mut context, &second));
    assert_eq!(asked(&gpu), [question(&[two, one, three])]);
    gpu.process().done = vec![(two, 9), (three, 1)];
    assert!(is_there(&mut context, &first));
    assert!(!is_there(&mut context, &second));
    let status = |context: &mut Context, sync: &FenceSync| {
        let status = context.sync_parameter(sync, gl::SYNC_STATUS);
        assert_eq!(context.take_loss(), None);
        status
    };
    assert_eq!(status(&mut context, &sync), Parameter::Enum(gl::UNSIGNALED));
    assert_eq!(asked(&gpu), text::<u32>(&[]));
    context.end_task();
    // What is known isn't asked for again.
    let result = context.query_parameter(&first, gl::QUERY_RESULT);
    assert_eq!(result, Parameter::Enum(7));
    assert_eq!(asked(&gpu), text::<u32>(&[]));
    let waited = context.client_wait_sync(&sync, gl::SYNC_FLUSH_COMMANDS_BIT, 0);
    assert_eq!(waited, gl::CONDITION_SATISFIED);
    assert_eq!(asked(&gpu), [question(&[three, two])]);
    let waited = context.client_wait_sync(&sync, 0, 0);
    assert_eq!(waited, gl::ALREADY_SIGNALED);
    assert_eq!(status(&mut context, &sync), Parameter::Enum(gl::SIGNALED));
    let result = context.query_parameter(&second, gl::QUERY_RESULT);
    assert_eq!(result, Parameter::Enum(9));
    context.end_task();
    assert!(is_there(&mut context, &second));
    assert_eq!(asked(&gpu), text::<u32>(&[]));

    // It counts again, and what it did before is no more.
    assert!(context.begin_query(ANY, &first, None));
    context.end_task();
    assert!(context.end_query(ANY, Some(&first)));
    context.end_task();
    // OpenGL tells nothing of one that counts, though it wasn't asked before.
    assert!(context.begin_query(ANY, &first, None));
    let last = fence(&mut context);
    context.end_task();
    let waited = context.client_wait_sync(&last, 0, 0);
    assert_eq!(waited, gl::TIMEOUT_EXPIRED);
    assert_eq!(asked(&gpu), [question(&[Awaited::Fence(SyncId(4))])]);
    context.delete_sync(&last);
    assert!(context.end_query(ANY, Some(&first)));
    assert!(!is_there(&mut context, &first));
    gpu.process().done = vec![(one, 8)];
    context.end_task();
    let result = context.query_parameter(&first, gl::QUERY_RESULT);
    assert_eq!(result, Parameter::Enum(8));
    assert!(errors(&mut context).is_empty());
}

/// What a page deletes, or lets go of, isn't awaited any more: the GPU process has it no more.
#[test]
fn what_is_no_more_isnt_asked_for() {
    let (mut context, gpu) = context_2();
    let all = [(); 4].map(|()| fence(&mut context));
    let [first, second, third, fourth] = all;
    let ids = [1, 2, 3, 4].map(|number| Awaited::Fence(SyncId(number)));
    context.delete_sync(&second);
    drop(third);
    context.end_task();
    gpu.told();
    // Also one that goes just as the page asks: it is known by the time that is sent.
    let waited = context.client_wait_sync(&first, 0, 0);
    assert_eq!(waited, gl::TIMEOUT_EXPIRED);
    assert_eq!(asked(&gpu), [question(&[ids[0], ids[3]])]);
    context.end_task();
    drop(fourth);
    let waited = context.client_wait_sync(&first, 0, 0);
    assert_eq!(waited, gl::TIMEOUT_EXPIRED);
    assert_eq!(asked(&gpu), [question(&[ids[0]])]);
    let deleted = Command::DeleteSync { fence: SyncId(4) };
    assert_eq!(gpu.told(), text(&[deleted]));
}

/// As many as there is room for in a message, and the page's own among them.
#[test]
fn more_than_can_be_asked_for_at_once() {
    let (mut context, gpu) = context_2();
    let all: Vec<_> = (0..MAX_AWAITED + 3).map(|_| fence(&mut context)).collect();
    context.end_task();
    let last = MAX_AWAITED as u32 + 3;
    let id = |number| Awaited::Fence(SyncId(number));
    gpu.process().done = vec![(id(last), 1)];
    let done = context.client_wait_sync(all.last().unwrap(), 0, 0);
    assert_eq!(done, gl::CONDITION_SATISFIED);
    let first: Vec<_> = [last].into_iter().chain(1..).take(MAX_AWAITED).collect();
    let first: Vec<_> = first.into_iter().map(id).collect();
    assert_eq!(asked(&gpu), [question(&first)]);
    // The others are another question.
    let done = context.client_wait_sync(&all[MAX_AWAITED], 0, 0);
    assert_eq!(done, gl::TIMEOUT_EXPIRED);
    let [one, two, three] = [1, 0, 2].map(|more| id(MAX_AWAITED as u32 + more));
    assert_eq!(asked(&gpu), [question(&[one, two, three])]);
}

#[test]
fn a_fence_that_is_wrong() {
    let (mut context, gpu) = context_2();
    let sync = fence(&mut context);
    assert!(context.is_sync(&sync));
    let told = Command::FenceSync { fence: SyncId(1) };
    assert_eq!(told_of(&mut context, &gpu), (text(&[told]), vec![]));
    let wrong = |context: &mut Context, error| {
        assert_eq!(told_of(context, &gpu), (vec![], vec![error]));
    };
    assert!(context.fence_sync(gl::SIGNALED, 1).is_none());
    wrong(&mut context, gl::INVALID_ENUM);
    assert!(context.fence_sync(COMPLETE, 1).is_none());
    wrong(&mut context, gl::INVALID_VALUE);
    context.end_task();
    for (flags, timeout, error) in [
        (0, 1, gl::INVALID_OPERATION),
        (2, u64::MAX, gl::INVALID_OPERATION),
        (2, 0, gl::INVALID_VALUE),
        (3, 0, gl::INVALID_VALUE),
    ] {
        let waited = context.client_wait_sync(&sync, flags, timeout);
        assert_eq!(waited, gl::WAIT_FAILED);
        wrong(&mut context, error);
    }
    context.wait_sync(&sync, 0, -1);
    assert_eq!(told_of(&mut context, &gpu), (vec![], vec![]));
    for (flags, timeout) in [(1, -1), (0, 0), (0, -2)] {
        context.wait_sync(&sync, flags, timeout);
        wrong(&mut context, gl::INVALID_VALUE);
    }
    for (name, wanted) in [
        (gl::OBJECT_TYPE, gl::SYNC_FENCE),
        (gl::SYNC_CONDITION, COMPLETE),
        (gl::SYNC_FLAGS, 0),
    ] {
        let told = context.sync_parameter(&sync, name);
        assert_eq!(told, Parameter::Enum(wanted));
    }
    assert_eq!(asked(&gpu), text::<u32>(&[]));
    let told = context.sync_parameter(&sync, COMPLETE);
    assert_eq!(told, Parameter::None);
    wrong(&mut context, gl::INVALID_ENUM);

    let (mut another, _) = context_2();
    let anothers = fence(&mut another);
    assert!(!context.is_sync(&anothers));
    context.delete_sync(&sync);
    context.send();
    gpu.told();
    for gone in [&sync, &anothers] {
        assert!(!context.is_sync(gone));
        assert_eq!(context.client_wait_sync(gone, 0, 0), gl::WAIT_FAILED);
        wrong(&mut context, gl::INVALID_OPERATION);
        context.wait_sync(gone, 0, -1);
        wrong(&mut context, gl::INVALID_OPERATION);
        let told = context.sync_parameter(gone, gl::OBJECT_TYPE);
        assert_eq!(told, Parameter::None);
        wrong(&mut context, gl::INVALID_OPERATION);
    }
}

/// Also if that is found out only as the page asks.
#[test]
fn a_context_that_is_lost_is_done_with_nothing() {
    for is_known in [true, false] {
        let (mut context, gpu) = context_2();
        let query = counted(&mut context, ANY);
        let sync = fence(&mut context);
        context.end_task();
        gpu.process().loss = Some(Loss::Gpu);
        assert!(!context.is_lost());
        if is_known {
            assert!(context.is_lost_now());
        }
        let result = context.query_parameter(&query, gl::QUERY_RESULT);
        assert_eq!(result, Parameter::None);
        assert!(context.is_lost());
        let (mut context, gpu) = context_2();
        let other = fence(&mut context);
        context.end_task();
        gpu.process().loss = Some(Loss::Gpu);
        if is_known {
            assert!(context.is_lost_now());
        }
        assert_eq!(context.client_wait_sync(&other, 0, 0), gl::WAIT_FAILED);
        assert!(context.is_lost());
        // There is one still, that is of no use once there is another context.
        let new = fence(&mut context);
        context.wait_sync(&new, 1, 0);
        assert_eq!(errors(&mut context), [gl::CONTEXT_LOST_WEBGL]);
        let gpu = Fake::default();
        context.restore(Box::new(gpu.clone()), created_2(), CANVAS);
        assert!(!context.is_sync(&new));
        context.end_task();
        let next = fence(&mut context);
        context.end_task();
        context.client_wait_sync(&next, 0, 0);
        let alone = question(&[Awaited::Fence(SyncId(1))]);
        assert_eq!(asked(&gpu), [alone]);
        drop(sync);
    }
    let (mut context, gpu) = context_2();
    let sync = fence(&mut context);
    context.end_task();
    gpu.process().loss = Some(Loss::Gpu);
    let status = context.sync_parameter(&sync, gl::SYNC_STATUS);
    assert_eq!(status, Parameter::None);
}
