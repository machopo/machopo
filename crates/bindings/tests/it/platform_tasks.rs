//! V8's foreground tasks by the priority of the runner V8 posts them to
//! (`bindings::PlatformTaskPriority`): what V8 would rather do when its
//! thread has time is kept apart from what is the thread's work, each
//! pumped alone, and the thread is woken for each by its priority.

use std::sync::{Arc, Mutex};

use bindings::{PlatformTaskPriority, ScriptState, V8PerIsolateData};

/// Fills the young generation most of the way without a scavenge of the
/// allocation's own: V8 posts the scavenge it would rather do in a task
/// (`MinorGCJob`, at 80% of the young generation, to the runner of
/// `kUserVisible`). Until one waits: the size of the young generation is
/// V8's to choose.
fn allocate_until_a_scavenge_is_asked_for(data: &mut V8PerIsolateData, state: &ScriptState) {
    for _ in 0..2000 {
        if data.platform_tasks_ready(PlatformTaskPriority::Low) > 0 {
            return;
        }
        state
            .evaluate_classic_script(
                data,
                "for (let i = 0; i < 2000; i++) globalThis.kept = [i, {}, 'x' + i]; 0",
            )
            .expect("the script runs");
    }
    panic!("V8 never posted a task to its lower-priority runner");
}

/// The scavenge V8 asks for ahead of need waits among the lower-priority
/// tasks, and a pump of the thread's own tasks leaves it there; a
/// `FinalizationRegistry`'s cleanup, posted to the runner asked for with
/// no priority, is the thread's own: a pump of the lower-priority tasks
/// leaves it, and its own runs it.
#[test]
fn tasks_wait_and_run_by_the_priority_v8_posted_them_with() {
    if crate::v8_gcs_at_its_own_times() {
        return;
    }
    let mut data = V8PerIsolateData::new();
    let state = ScriptState::new(&mut data);
    // What an earlier GC of the isolate's start left.
    data.pump_all_platform_tasks();

    allocate_until_a_scavenge_is_asked_for(&mut data, &state);
    assert_eq!(data.platform_tasks_ready(PlatformTaskPriority::Normal), 0);
    assert!(
        !data.pump_platform_tasks(PlatformTaskPriority::Normal),
        "nothing of the thread's own to run"
    );
    assert!(data.platform_tasks_ready(PlatformTaskPriority::Low) > 0);

    state
        .evaluate_classic_script(
            &mut data,
            "globalThis.cleaned = 0; \
             globalThis.registry = new FinalizationRegistry(() => { globalThis.cleaned++; }); \
             (() => registry.register({}, 0))(); gc(); 0",
        )
        .expect("the script runs");
    assert!(
        data.platform_tasks_ready(PlatformTaskPriority::Normal) > 0,
        "the cleanup's task is the thread's own"
    );
    let cleaned = |data: &mut V8PerIsolateData| {
        state
            .evaluate_classic_script(data, "String(globalThis.cleaned)")
            .ok()
    };
    // The lower-priority tasks alone: the cleanup still waits.
    while data.pump_platform_tasks(PlatformTaskPriority::Low) {}
    assert_eq!(data.platform_tasks_ready(PlatformTaskPriority::Low), 0);
    assert_eq!(cleaned(&mut data).as_deref(), Some("0"));
    assert!(data.pump_platform_tasks(PlatformTaskPriority::Normal));
    assert_eq!(cleaned(&mut data).as_deref(), Some("1"));
}

/// The thread is woken with the priority of the task posted, for those
/// that waited before it said how as for those posted after.
#[test]
fn the_thread_is_woken_by_priority() {
    if crate::v8_gcs_at_its_own_times() {
        return;
    }
    let mut data = V8PerIsolateData::new();
    let state = ScriptState::new(&mut data);
    data.pump_all_platform_tasks();
    let woken = Arc::new(Mutex::new(Vec::new()));
    let ready = |woken: &Mutex<Vec<(PlatformTaskPriority, bool)>>, priority| {
        woken
            .lock()
            .unwrap()
            .iter()
            .filter(|&&(woken, delayed)| woken == priority && !delayed)
            .count()
    };

    // Posted with no waker yet: told as the waker is set.
    allocate_until_a_scavenge_is_asked_for(&mut data, &state);
    {
        let woken = woken.clone();
        data.set_platform_task_waker(Arc::new(move |priority, at| {
            woken.lock().unwrap().push((priority, at.is_some()));
        }));
    }
    assert!(ready(&woken, PlatformTaskPriority::Low) > 0);
    assert_eq!(ready(&woken, PlatformTaskPriority::Normal), 0);

    // Posted with the waker set: told as it is posted.
    while data.pump_platform_tasks(PlatformTaskPriority::Low) {}
    woken.lock().unwrap().clear();
    state
        .evaluate_classic_script(
            &mut data,
            "globalThis.registry = new FinalizationRegistry(() => {}); \
             (() => registry.register({}, 0))(); gc(); 0",
        )
        .expect("the script runs");
    assert!(ready(&woken, PlatformTaskPriority::Normal) > 0);
    woken.lock().unwrap().clear();
    allocate_until_a_scavenge_is_asked_for(&mut data, &state);
    assert!(ready(&woken, PlatformTaskPriority::Low) > 0);
    assert_eq!(ready(&woken, PlatformTaskPriority::Normal), 0);
    data.pump_all_platform_tasks();
}
