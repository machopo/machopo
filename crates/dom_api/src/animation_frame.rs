//! HTML's animation frames (`AnimationFrameProvider`,
//! https://html.spec.whatwg.org/#animation-frames): `requestAnimationFrame`
//! and `cancelAnimationFrame` on `Window` and `DedicatedWorkerGlobalScope`,
//! and "run the animation frame callbacks", which the host runs each frame
//! before updating rendering (Blink's `ScriptedAnimationController` on
//! windows and `WorkerAnimationFrameProvider` on dedicated workers, sharing
//! `FrameRequestCallbackCollection`). Callbacks live on `dom::ExecutionContext`.

use dom::{ExecutionContext, GlobalRoot, Window, WorkerGlobalScope};
use elise::{Gc, Persistent};

use crate::typed::{Callback, OpFront, ScriptHost};
use crate::{ApiCx, ApiError};

fn add_frame<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
    callback: Callback<O::Callback>,
) -> u32 {
    let frame = cx.add_animation_frame(context);
    op.store_callback(cx, cx.animation_frame_callback_edge(frame), callback);
    cx.animation_frame_handle(frame)
}

/// `Window.requestAnimationFrame(callback)`: registers a new callback on the
/// window's execution context and returns its `unsigned long` handle.
pub(crate) fn request_animation_frame<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
    callback: Callback<O::Callback>,
) -> Result<u32, ApiError> {
    Ok(add_frame(op, cx, cx.window_context(this), callback))
}

/// `Window.cancelAnimationFrame(handle)`: removes the window's pending
/// callback with `handle`, if present; a currently running one isn't stopped.
pub(crate) fn cancel_animation_frame<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
    handle: u32,
) -> Result<(), ApiError> {
    cx.take_animation_frame(cx.window_context(this), handle);
    Ok(())
}

/// `DedicatedWorkerGlobalScope.requestAnimationFrame(callback)`: registers a
/// new callback on the dedicated worker's execution context and returns its
/// `unsigned long` handle.
pub(crate) fn worker_request_animation_frame<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, WorkerGlobalScope>,
    callback: Callback<O::Callback>,
) -> Result<u32, ApiError> {
    Ok(add_frame(op, cx, cx.worker_global_context(this), callback))
}

/// `DedicatedWorkerGlobalScope.cancelAnimationFrame(handle)`: removes the
/// dedicated worker's pending callback with `handle`, if present.
pub(crate) fn worker_cancel_animation_frame<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, WorkerGlobalScope>,
    handle: u32,
) -> Result<(), ApiError> {
    cx.take_animation_frame(cx.worker_global_context(this), handle);
    Ok(())
}

/// HTML's "run the animation frame callbacks" of `global` at `now`
/// (milliseconds since its time origin; clamped non-negative and coarsened as
/// `performance.now()` is): the callbacks requested so far, in order, each
/// taken out as it runs, unless an earlier one canceled it; one they request
/// waits for the next frame. Each runs out of any operation and reports what
/// it throws, then a microtask checkpoint.
pub fn run_animation_frame_callbacks<H: ScriptHost>(host: &mut H, global: &GlobalRoot, now: f64) {
    let time = host.read(|cx| {
        let context = cx.global_context(global.get(cx.gc));
        crate::time_clamper::coarsen_in(cx, context, now.max(0.0)).max(0.0)
    });
    let handles = host.read(|cx| cx.animation_frame_handles(cx.global_context(global.get(cx.gc))));
    for handle in handles {
        let Some(frame) = host.mutate(|cx| {
            let context = cx.global_context(global.get(cx.gc));
            cx.take_animation_frame(context, handle)
                .map(|frame| Persistent::new(cx.gc, frame))
        }) else {
            continue;
        };
        // Chrome's trace's span of a callback, its microtasks too.
        let _span = trace_event::trace_event!("FireAnimationFrame");
        host.call_animation_frame(global, &frame, time);
        host.perform_microtask_checkpoint();
    }
}
