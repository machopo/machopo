//! A window's animation frame callbacks through its members and the
//! host's frame (`run_animation_frame_callbacks`): handles, cancelling,
//! the order, one requested or cancelled while they run, the time, a
//! checkpoint after each.

use std::rc::Rc;

use dom::{ObjectRef, ObjectRoot, QualName};
use dom_api::MemberKind;

use crate::{Arg, Ret, TestDom, This, call_on, with_host};

fn window(dom: &mut TestDom) -> (Rc<ObjectRoot>, elise::Persistent<dom::Window>) {
    dom.mutate(|cx| {
        let document = cx.create_document(true);
        let html = cx.create_element(document, QualName::html("html"));
        cx.append_child(document, html).unwrap();
        let window = cx.create_window(document);
        (
            Rc::new(cx.root_object(ObjectRef::Window(window))),
            elise::Persistent::new(cx.gc, window),
        )
    })
}

fn request(dom: &mut TestDom, window: &Rc<ObjectRoot>, callback: u64) -> u32 {
    match call_on(
        dom,
        This::Object(window.clone()),
        "Window",
        "requestAnimationFrame",
        MemberKind::Method,
        &[Arg::Callback(callback)],
    )
    .0
    .unwrap()
    {
        Ret::U32(handle) => handle,
        other => panic!("{other:?}"),
    }
}

fn cancel(dom: &mut TestDom, window: &Rc<ObjectRoot>, handle: f64) {
    call_on(
        dom,
        This::Object(window.clone()),
        "Window",
        "cancelAnimationFrame",
        MemberKind::Method,
        &[Arg::Number(handle)],
    )
    .0
    .unwrap();
}

/// What a frame at `now` called: callback numbers and times.
fn frame(dom: &TestDom, global: &dom::GlobalRoot, now: f64) -> Vec<(u64, f64)> {
    with_host(dom, |host| {
        dom_api::run_animation_frame_callbacks(host, global, now)
    });
    dom.1.frame_log.borrow_mut().drain(..).collect()
}

#[test]
fn callbacks_run_in_order_once() {
    let mut dom = TestDom::new();
    let (object, window) = window(&mut dom);
    let global = dom::GlobalRoot::Window(window.clone());
    assert_eq!(
        [1, 2, 3].map(|callback| request(&mut dom, &object, callback)),
        [1, 2, 3]
    );
    cancel(&mut dom, &object, 2.0);
    // An unknown handle: nothing.
    cancel(&mut dom, &object, 9.0);
    assert!(dom.read(|cx| cx.has_animation_frames(cx.window_context(window.get(cx.gc)))));
    let checkpoints = dom.1.checkpoints.get();
    // The frame's time, coarsened as `performance.now()` is: the time and
    // the time origin each clamped, each down or up a tick (jitter), so
    // 16.7 or 16.8 (as the origin's remainder is), or a tick either way;
    // the same for each callback.
    let ran = frame(&dom, &global, 16.789);
    assert_eq!(
        ran.iter()
            .map(|(callback, _)| *callback)
            .collect::<Vec<_>>(),
        [1, 3]
    );
    let time = ran[0].1;
    assert!((16.6..=16.9).contains(&time), "{ran:?}");
    assert_eq!((time * 10.0).round() / 10.0, time);
    assert!(ran.iter().all(|(_, each)| *each == time), "{ran:?}");
    assert_eq!(dom.1.checkpoints.get(), checkpoints + 2);
    assert!(
        !dom.read(|cx| cx.has_animation_frames(cx.window_context(window.get(cx.gc)))),
        "each runs once"
    );
    assert!(frame(&dom, &global, 33.0).is_empty());
    // Handles go on from the last.
    assert_eq!(request(&mut dom, &object, 1), 4);
}

/// One requested while they run waits for the next frame; one an earlier
/// callback cancels doesn't run.
#[test]
fn what_callbacks_request_and_cancel() {
    let mut dom = TestDom::new();
    let (object, window) = window(&mut dom);
    let global = dom::GlobalRoot::Window(window);
    // Requests one of number 7.
    request(&mut dom, &object, 107);
    // Cancels handle 3, the next.
    request(&mut dom, &object, 203);
    request(&mut dom, &object, 5);
    // Each frame's time as the whole milliseconds it was, coarsened (a tick
    // either way).
    let frame = |dom: &TestDom, now: f64| -> Vec<(u64, f64)> {
        frame(dom, &global, now)
            .into_iter()
            .map(|(callback, time)| (callback, crate::whole_if_near(time)))
            .collect()
    };
    assert_eq!(frame(&dom, 1.0), [(107, 1.0), (203, 1.0)]);
    assert_eq!(frame(&dom, 2.0), [(7, 2.0)]);
}

#[test]
fn dedicated_worker_animation_frames_clamp_negative_time_and_cancel() {
    let mut dom = TestDom::new();
    let (object, global) = dom.mutate(|cx| {
        let url = url::Url::parse("https://example.test/worker.js").unwrap();
        let origin = url.origin();
        let worker = cx.create_worker_global(url, origin, dom::DomString::new(""));
        (
            Rc::new(cx.root_object(ObjectRef::WorkerGlobal(worker))),
            dom::GlobalRoot::WorkerGlobal(elise::Persistent::new(cx.gc, worker)),
        )
    });
    let req = |dom: &mut TestDom, cb: u64| match call_on(
        dom,
        This::Object(object.clone()),
        "DedicatedWorkerGlobalScope",
        "requestAnimationFrame",
        MemberKind::Method,
        &[Arg::Callback(cb)],
    )
    .0
    .unwrap()
    {
        Ret::U32(handle) => handle,
        other => panic!("{other:?}"),
    };
    assert_eq!(req(&mut dom, 11), 1);
    assert_eq!(req(&mut dom, 22), 2);
    call_on(
        &mut dom,
        This::Object(object.clone()),
        "DedicatedWorkerGlobalScope",
        "cancelAnimationFrame",
        MemberKind::Method,
        &[Arg::Number(1.0)],
    )
    .0
    .unwrap();
    // Negative `now` (e.g. a `BeginFrame` captured moments before the worker's
    // `time_origin` on another thread) clamps to `0.0`.
    let ran = frame(&dom, &global, -5.0);
    assert_eq!(ran, [(22, 0.0)]);
    // WebIDL `unsigned long` wraps negative handles via ToUint32 (no-op when absent).
    assert_eq!(req(&mut dom, 33), 3);
    call_on(
        &mut dom,
        This::Object(object.clone()),
        "DedicatedWorkerGlobalScope",
        "cancelAnimationFrame",
        MemberKind::Method,
        &[Arg::Number(-1.0)],
    )
    .0
    .unwrap();
    assert_eq!(frame(&dom, &global, 4.0)[0].0, 33);
}
