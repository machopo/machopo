//! HTML's animation frames (`AnimationFrameProvider`,
//! https://html.spec.whatwg.org/#animation-frames): `requestAnimationFrame`
//! and `cancelAnimationFrame` on `Window` and `DedicatedWorkerGlobalScope`,
//! and "run the animation frame callbacks", which the host runs each frame
//! before updating rendering (Blink's `ScriptedAnimationController` on
//! windows and `WorkerAnimationFrameProvider` on dedicated workers, sharing
//! `FrameRequestCallbackCollection`). Callbacks live on `dom::ExecutionContext`.
//!
//! And those of a `<video>` (https://wicg.github.io/video-rvfc/; Blink's
//! `VideoFrameCallbackRequesterImpl`), which run just before the windows' and live on
//! the element.

use std::time::Instant;

use dom::{ExecutionContext, GlobalRoot, NodeRef, VideoPicture, Window, WorkerGlobalScope};
use elise::{Gc, Persistent};

use crate::typed::{Callback, DictValue, OpFront, ScriptHost};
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
    let time = host.read(|cx| coarse(cx, cx.global_context(global.get(cx.gc)), now));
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

/// `now`, in milliseconds since `context`'s time origin, as a frame's callbacks get it.
fn coarse<'gc>(cx: &ApiCx<'_, 'gc>, context: Gc<'gc, ExecutionContext>, now: f64) -> f64 {
    crate::time_clamper::coarsen_in(cx, context, now.max(0.0)).max(0.0)
}

/// `HTMLVideoElement.requestVideoFrameCallback(callback)`: `callback` is called in the
/// next frame for which the video has another picture.
pub(crate) fn request_video_frame_callback<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    callback: Callback<O::Callback>,
) -> Result<u32, ApiError> {
    let request = cx.add_video_frame_request(this);
    op.store_callback(cx, cx.animation_frame_callback_edge(request), callback);
    Ok(cx.animation_frame_handle(request))
}

/// `HTMLVideoElement.cancelVideoFrameCallback(handle)`.
pub(crate) fn cancel_video_frame_callback<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    handle: u32,
) -> Result<(), ApiError> {
    cx.take_video_frame_request(this, handle);
    Ok(())
}

/// "Run the video frame request callbacks" of each video of `global`'s document that
/// has another picture in the frame that is made at `now`: as the animation frames',
/// before any of those.
pub fn run_video_frame_callbacks<H: ScriptHost>(host: &mut H, global: &GlobalRoot, now: Instant) {
    let videos = host.read(|cx| {
        let videos = cx.videos_that_await(cx.global_context(global.get(cx.gc)));
        videos
            .into_iter()
            .map(|video| cx.root(video))
            .collect::<Vec<_>>()
    });
    for video in videos {
        let told = host.mutate(|cx| {
            let (picture, handles) = cx.next_video_frame(video.get(cx.gc))?;
            let context = cx.global_context(global.get(cx.gc));
            let time = |at| coarse(cx, context, cx.time_at(context, at));
            let seen = time(picture.seen_from.unwrap_or(now));
            Some((time(now), metadata(&picture, time(now), seen), handles))
        });
        let Some((time, metadata, handles)) = told else {
            continue;
        };
        for handle in handles {
            let Some(request) = host.mutate(|cx| {
                let request = cx.take_video_frame_request(video.get(cx.gc), handle)?;
                Some(Persistent::new(cx.gc, request))
            }) else {
                continue;
            };
            host.call_video_frame(&request, time, metadata.clone());
            host.perform_microtask_checkpoint();
        }
    }
}

/// The `VideoFrameCallbackMetadata` of `picture`, which script is told of at `now`, and
/// which is, or was, first seen at `seen`.
fn metadata(picture: &VideoPicture, now: f64, seen: f64) -> Vec<(&'static str, DictValue)> {
    // Its own pixels, whatever they are.
    let size = picture.image.decoded.unwrap_or_default();
    // To 100 µs, as Blink's.
    let decoding = (picture.decoding.as_secs_f64() * 1e4).floor() / 1e4;
    [
        ("expectedDisplayTime", seen),
        ("height", size.height.into()),
        ("mediaTime", picture.time),
        // One that is on the screen by now was given to it before.
        ("presentationTime", now.min(seen)),
        ("presentedFrames", picture.number.into()),
        ("processingDuration", decoding),
        ("width", size.width.into()),
    ]
    .map(|(name, value)| (name, DictValue::Number(value)))
    .into()
}
