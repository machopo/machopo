//! macOS native display VSync source (`ui::DisplayLinkMac` /
//! `CADisplayLinkMac`).
//!
//! Creates a macOS 14+ `CADisplayLink` from the window's `NSView` on the UI
//! main thread (so AppKit/Core Animation automatically tracks display moves
//! between 60 Hz built-in panels, 120 Hz ProMotion displays, and 144+ Hz
//! external monitors), then transfers it to a dedicated `VizVSyncMac` thread
//! running its own `CFRunLoop`/`NSRunLoop`.
//!
//! A version-0 `CFRunLoopSource` acts as an edge-latched wake signal (matching
//! Windows' `WinEvent`): while inactive (`set_active(false)`), the display link
//! is paused and `CFRunLoop::run_in_mode` parks at 0% CPU; on `Drop`, the
//! worker invalidates the display link, stops cleanly, and joins without ever
//! touching the UI main thread (avoiding deadlocks with
//! `BrowserWindow::shutdown`).
//!
//! With Viz in a GPU process the display link stays here, with the
//! window's view, and its ticks are forwarded from `VizVSyncMac` straight
//! to the GPU process's channel (`VSyncSource::forward_ticks`), by no
//! other thread.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};
use objc2::rc::{Retained, autoreleasepool};
use objc2::{
    AllocAnyThread as _, DefinedClass as _, MainThreadMarker, available, define_class, msg_send,
    sel,
};
use objc2_core_foundation::{
    CFRetained, CFRunLoop, CFRunLoopRunResult, CFRunLoopSource, CFRunLoopSourceContext,
    kCFRunLoopCommonModes, kCFRunLoopDefaultMode,
};
use objc2_foundation::{NSObject, NSRunLoop, NSRunLoopCommonModes};
use objc2_quartz_core::{CADisplayLink, CAFrameRateRange};

use super::{borrow_ns_view, extract_ns_view_ptr};
use crate::presenter::NativeWindowHandles;
use crate::vsync::{
    DEFAULT_VSYNC_INTERVAL, ForwardTicks, SoftwareVSyncSource, VSyncSource, VSyncTick,
    clamp_vsync_interval, refresh_interval_from_display_link_timestamps, refresh_interval_from_hz,
};

/// Bounded capacity for queued [`VSyncTick`]s; `VizCompositorThread` coalesces
/// queued ticks and the VSync callback never blocks on `try_send`.
const TICK_CHANNEL_CAPACITY: usize = 4;

/// Heartbeat timeout while active when `NSView`'s `CADisplayLink` is suppressed
/// by macOS (window hidden, occluded, off-screen, or display asleep) so surface
/// activation deadlines never stall indefinitely.
const ACTIVE_HEARTBEAT_TIMEOUT_SECS: f64 = 0.1;

/// Distant-future timeout while inactive so `VizVSyncMac` parks in the kernel
/// at 0% CPU until woken by `RunLoopWakeHandle::wake`.
const IDLE_WAIT_TIMEOUT_SECS: f64 = 1.0e9;

/// Minimum frame rate requested while active so ProMotion displays step up to
/// smooth interactive cadence instead of idling at 24/30 Hz during animations.
const MIN_PREFERRED_FPS: f32 = 60.0;

/// Baseline ceiling for `CAFrameRateRange` so a window opened on a 60 Hz panel
/// still ramps automatically to 120/144/240 Hz when dragged onto a higher-rate
/// display (Core Animation clamps the ceiling to the physical display max).
const BASELINE_MAX_PREFERRED_FPS: f32 = 240.0;

/// Upper safety clamp for `CAFrameRateRange` maximum/preferred FPS.
const MAX_PREFERRED_FPS_CAP: f32 = 480.0;

/// Computes `(minimum, maximum, preferred)` Hz for `CADisplayLink`'s
/// `preferredFrameRateRange`.
///
/// Setting `maximum` and `preferred` to at least `240 Hz` lets Core Animation
/// clamp automatically to whichever display hosts the window (60 Hz built-in,
/// 120 Hz ProMotion, or 144/240 Hz external monitor) without reconfiguring on
/// cross-monitor drags.
pub fn preferred_frame_rate_range_values(initial_screen_hz: Option<f64>) -> (f32, f32, f32) {
    let screen_fps = initial_screen_hz
        .filter(|hz| hz.is_finite() && *hz > 0.0)
        .map_or(BASELINE_MAX_PREFERRED_FPS, |hz| {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "display refresh rates are positive finite Hz; f32 precision is ample"
            )]
            let fps = hz as f32;
            fps
        });
    let max_fps = screen_fps.clamp(BASELINE_MAX_PREFERRED_FPS, MAX_PREFERRED_FPS_CAP);
    (MIN_PREFERRED_FPS, max_fps, max_fps)
}

struct SharedState {
    active: AtomicBool,
    shutdown: AtomicBool,
    callback_fired: AtomicBool,
    first_callback_logged: AtomicBool,
    interval_ns: AtomicU64,
    /// Where ticks go instead of the channel, once it is set: set on the
    /// UI thread before the display link is first started, read on
    /// `VizVSyncMac` with each tick, so set once and read without a lock.
    forward: OnceLock<ForwardTicks>,
}

impl SharedState {
    fn new(initial_interval: Duration) -> Self {
        let clamped = clamp_vsync_interval(initial_interval);
        let ns = u64::try_from(clamped.as_nanos()).unwrap_or(u64::MAX);
        Self {
            active: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            callback_fired: AtomicBool::new(false),
            first_callback_logged: AtomicBool::new(false),
            interval_ns: AtomicU64::new(ns),
            forward: OnceLock::new(),
        }
    }

    fn store_interval(&self, interval: Duration) {
        let clamped = clamp_vsync_interval(interval);
        let ns = u64::try_from(clamped.as_nanos()).unwrap_or(u64::MAX);
        self.interval_ns.store(ns, Ordering::Relaxed);
    }

    fn load_interval(&self) -> Duration {
        clamp_vsync_interval(Duration::from_nanos(
            self.interval_ns.load(Ordering::Relaxed),
        ))
    }
}

struct TargetIvars {
    shared: Arc<SharedState>,
    tick_tx: Sender<VSyncTick>,
}

/// Gives `tick` to where ticks are forwarded, once that is set, and
/// otherwise to the channel Viz reads, where it is dropped if Viz hasn't
/// taken the last few (it keeps only the latest anyway). False once
/// neither takes ticks any more.
fn deliver(shared: &SharedState, tick_tx: &Sender<VSyncTick>, tick: VSyncTick) -> bool {
    match shared.forward.get() {
        Some(forward) => forward(tick),
        None => !matches!(tick_tx.try_send(tick), Err(TrySendError::Disconnected(_))),
    }
}

define_class!(
    /// Objective-C target invoked by `CADisplayLink` on the `VizVSyncMac`
    /// thread's `NSRunLoop` at each display refresh.
    //
    // SAFETY:
    // - `NSObject` has no extra subclassing requirements.
    // - `DisplayLinkTarget` holds only `Arc` and `Sender` ivars (dropped cleanly
    //   when `CADisplayLink::invalidate()` releases its target retain).
    #[unsafe(super(NSObject))]
    #[name = "MachopoDisplayLinkTarget"]
    #[ivars = TargetIvars]
    struct DisplayLinkTarget;

    // SAFETY: Matches `-(void)onDisplayLink:(CADisplayLink *)sender` required
    // by `NSView::displayLinkWithTarget:selector:`.
    impl DisplayLinkTarget {
        #[unsafe(method(onDisplayLink:))]
        fn on_display_link(&self, sender: &CADisplayLink) {
            autoreleasepool(|_| {
                let ivars = self.ivars();
                if ivars.shared.shutdown.load(Ordering::SeqCst)
                    || !ivars.shared.active.load(Ordering::SeqCst)
                {
                    return;
                }
                let prev_interval = ivars.shared.load_interval();
                let interval = if let Some(measured) = refresh_interval_from_display_link_timestamps(
                    sender.timestamp(),
                    sender.targetTimestamp(),
                    sender.duration(),
                ) {
                    ivars.shared.store_interval(measured);
                    measured
                } else {
                    prev_interval
                };
                ivars.shared.callback_fired.store(true, Ordering::Relaxed);
                if !ivars.shared.first_callback_logged.swap(true, Ordering::Relaxed) {
                    tracing::info!(
                        interval_ms = interval.as_secs_f64() * 1000.0,
                        "viz_platform: received first macOS CADisplayLink callback"
                    );
                } else if interval.abs_diff(prev_interval) >= Duration::from_micros(500) {
                    tracing::info!(
                        prev_interval_ms = prev_interval.as_secs_f64() * 1000.0,
                        interval_ms = interval.as_secs_f64() * 1000.0,
                        "viz_platform: macOS CADisplayLink refresh interval changed"
                    );
                }
                let tick = VSyncTick {
                    timestamp: Instant::now(),
                    interval,
                };
                // One that isn't taken any more is ended by the loop's next
                // heartbeat, or by the source's drop.
                deliver(&ivars.shared, &ivars.tick_tx, tick);
            });
        }
    }
);

impl DisplayLinkTarget {
    fn new(shared: Arc<SharedState>, tick_tx: Sender<VSyncTick>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(TargetIvars { shared, tick_tx });
        // SAFETY: Sending `-[NSObject init]` initializes freshly allocated
        // subclass storage.
        unsafe { msg_send![super(this), init] }
    }
}

/// Transfers a newly created, paused, unscheduled `CADisplayLink` once from
/// the UI main thread to the dedicated `VizVSyncMac` thread, which owns and
/// invalidates it exclusively on its own `NSRunLoop`.
struct SendDisplayLink(Retained<CADisplayLink>);

// SAFETY: Created paused on the UI main thread before being added to any
// `NSRunLoop`, transferred once to `VizVSyncMac`, and thereafter accessed and
// invalidated solely on `VizVSyncMac`.
unsafe impl Send for SendDisplayLink {}

/// Thread-safe handle used to wake `VizVSyncMac`'s `CFRunLoop` without lost
/// wakeups (`CFRunLoopSourceSignal` latches until handled by `run_in_mode`).
struct RunLoopWakeHandle {
    run_loop: CFRetained<CFRunLoop>,
    source: CFRetained<CFRunLoopSource>,
}

// SAFETY: Apple documents `CFRunLoopSourceSignal` and `CFRunLoopWakeUp` as
// thread-safe across threads; both `CFRetained` references keep the underlying
// CoreFoundation objects alive until after `VizVSyncMac` joins.
unsafe impl Send for RunLoopWakeHandle {}
// SAFETY: Same as above; all methods take `&self` and call only thread-safe
// CoreFoundation signaling APIs.
unsafe impl Sync for RunLoopWakeHandle {}

impl RunLoopWakeHandle {
    fn create_on_current_run_loop() -> Result<Self, String> {
        let run_loop = CFRunLoop::current()
            .ok_or_else(|| "CFRunLoop::current returned null on VizVSyncMac".to_owned())?;
        let mut context = CFRunLoopSourceContext {
            version: 0,
            info: std::ptr::null_mut(),
            retain: None,
            release: None,
            copyDescription: None,
            equal: None,
            hash: None,
            schedule: None,
            cancel: None,
            perform: Some(noop_source_perform),
        };
        // SAFETY: `context` is a valid version-0 `CFRunLoopSourceContext` with
        // null `info` and a valid `noop_source_perform` callback; CoreFoundation
        // copies the struct contents during `CFRunLoopSourceCreate`.
        let source = unsafe { CFRunLoopSource::new(None, 0, &mut context) }
            .ok_or_else(|| "CFRunLoopSourceCreate failed".to_owned())?;
        // SAFETY: `kCFRunLoopCommonModes` is an immutable CoreFoundation global.
        let common_modes = unsafe { kCFRunLoopCommonModes };
        run_loop.add_source(Some(&source), common_modes);
        Ok(Self { run_loop, source })
    }

    fn wake(&self) {
        self.source.signal();
        self.run_loop.wake_up();
    }

    fn invalidate(&self) {
        self.source.invalidate();
    }
}

unsafe extern "C-unwind" fn noop_source_perform(_info: *mut c_void) {}

/// Hardware display VSync source for macOS 14+ backed by `CADisplayLink`
/// running on a dedicated `VizVSyncMac` `CFRunLoop` thread.
pub struct MacOSVSyncSource {
    active: bool,
    shared: Arc<SharedState>,
    wake: RunLoopWakeHandle,
    tick_rx: Receiver<VSyncTick>,
    thread: Option<JoinHandle<()>>,
}

impl MacOSVSyncSource {
    /// Creates a `CADisplayLink` bound to the `NSView` in `handles` on the UI
    /// main thread and starts the `VizVSyncMac` RunLoop worker thread.
    pub fn new(handles: NativeWindowHandles) -> Result<Self, String> {
        if !available!(macos = 14.0) {
            return Err("CADisplayLink requires macOS 14.0 or newer".to_owned());
        }
        let mtm = MainThreadMarker::new()
            .ok_or_else(|| "MacOSVSyncSource::new must be called on the main thread".to_owned())?;
        let ns_view_ptr = extract_ns_view_ptr(handles)?;
        // SAFETY: `handles` borrows a live `NSView` on the UI main thread whose
        // lifetime outlives this VSync source (`BrowserWindow::shutdown` joins
        // `VizCompositorThread` and drops this source before destroying the window).
        let ns_view = unsafe { borrow_ns_view(ns_view_ptr, mtm)? };

        let screen_hz = ns_view
            .window()
            .and_then(|window| window.screen())
            .map(|screen| screen.maximumFramesPerSecond())
            .filter(|&fps| fps > 0)
            .map(|fps| fps as f64);
        let initial_interval = screen_hz
            .and_then(refresh_interval_from_hz)
            .unwrap_or(DEFAULT_VSYNC_INTERVAL);

        let shared = Arc::new(SharedState::new(initial_interval));
        let (tick_tx, tick_rx) = bounded::<VSyncTick>(TICK_CHANNEL_CAPACITY);
        let target = DisplayLinkTarget::new(Arc::clone(&shared), tick_tx.clone());

        // SAFETY: `target` implements `-(void)onDisplayLink:(CADisplayLink *)`
        // matching `sel!(onDisplayLink:)`. `CADisplayLink` retains `target`
        // until `invalidate()` runs on `VizVSyncMac`.
        let display_link =
            unsafe { ns_view.displayLinkWithTarget_selector(&target, sel!(onDisplayLink:)) };
        display_link.setPaused(true);
        let (min_fps, max_fps, pref_fps) = preferred_frame_rate_range_values(screen_hz);
        display_link.setPreferredFrameRateRange(CAFrameRateRange::new(min_fps, max_fps, pref_fps));

        Self::spawn_worker(SendDisplayLink(display_link), shared, tick_tx, tick_rx)
    }

    fn spawn_worker(
        display_link: SendDisplayLink,
        shared: Arc<SharedState>,
        tick_tx: Sender<VSyncTick>,
        tick_rx: Receiver<VSyncTick>,
    ) -> Result<Self, String> {
        let (init_tx, init_rx) = bounded::<Result<RunLoopWakeHandle, String>>(1);
        let worker_shared = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("VizVSyncMac".into())
            .spawn(move || {
                run_vsync_worker(display_link, worker_shared, tick_tx, init_tx);
            })
            .map_err(|err| format!("spawn VizVSyncMac thread: {err}"))?;

        match init_rx.recv() {
            Ok(Ok(wake)) => Ok(Self {
                active: false,
                shared,
                wake,
                tick_rx,
                thread: Some(thread),
            }),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                Err("VizVSyncMac exited during initialization".to_owned())
            }
        }
    }
}

impl VSyncSource for MacOSVSyncSource {
    fn set_active(&mut self, active: bool) {
        if active == self.active {
            return;
        }
        self.active = active;
        self.shared.active.store(active, Ordering::SeqCst);
        self.wake.wake();
    }

    fn is_active(&self) -> bool {
        self.active
    }

    fn interval(&self) -> Duration {
        self.shared.load_interval()
    }

    fn external_receiver(&self) -> Option<&Receiver<VSyncTick>> {
        Some(&self.tick_rx)
    }

    fn forward_ticks(&mut self, to: ForwardTicks) -> bool {
        self.shared.forward.set(to).is_ok()
    }
}

impl Drop for MacOSVSyncSource {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        self.wake.wake();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Creates the best available macOS [`VSyncSource`] for a real window:
/// macOS 14+ `CADisplayLink` on `VizVSyncMac`, falling back to 60 Hz
/// [`SoftwareVSyncSource`] on older macOS or headless environments.
pub fn create_macos_vsync_source(handles: NativeWindowHandles) -> (Box<dyn VSyncSource>, bool) {
    match MacOSVSyncSource::new(handles) {
        Ok(src) => {
            tracing::info!(
                interval_ms = src.interval().as_secs_f64() * 1000.0,
                "viz_platform: started macOS CADisplayLink VSync"
            );
            (Box::new(src), true)
        }
        Err(err) => {
            tracing::warn!(
                %err,
                "viz_platform: macOS CADisplayLink unavailable; falling back to 60 Hz software timer"
            );
            (Box::new(SoftwareVSyncSource::default_60hz()), false)
        }
    }
}

fn run_vsync_worker(
    display_link: SendDisplayLink,
    shared: Arc<SharedState>,
    tick_tx: Sender<VSyncTick>,
    init_tx: Sender<Result<RunLoopWakeHandle, String>>,
) {
    let display_link = display_link.0;
    let wake = match RunLoopWakeHandle::create_on_current_run_loop() {
        Ok(wake) => wake,
        Err(err) => {
            autoreleasepool(|_| display_link.invalidate());
            let _ = init_tx.send(Err(err));
            return;
        }
    };

    let wake_clone = RunLoopWakeHandle {
        run_loop: wake.run_loop.clone(),
        source: wake.source.clone(),
    };

    autoreleasepool(|_| {
        let ns_run_loop = NSRunLoop::currentRunLoop();
        // SAFETY: `NSRunLoopCommonModes` is an immutable Foundation constant;
        // `display_link` was created paused and is exclusively owned and
        // scheduled on this `VizVSyncMac` thread's RunLoop until `invalidate()`.
        unsafe {
            display_link.addToRunLoop_forMode(&ns_run_loop, NSRunLoopCommonModes);
        }
    });

    if init_tx.send(Ok(wake_clone)).is_err() {
        autoreleasepool(|_| {
            display_link.invalidate();
            wake.invalidate();
        });
        return;
    }

    let mut is_running = false;
    loop {
        if shared.shutdown.load(Ordering::SeqCst) {
            break;
        }

        let want_active = shared.active.load(Ordering::SeqCst);
        if want_active != is_running {
            autoreleasepool(|_| {
                display_link.setPaused(!want_active);
            });
            is_running = want_active;
            shared.callback_fired.store(false, Ordering::Relaxed);
        }

        let timeout = if is_running {
            ACTIVE_HEARTBEAT_TIMEOUT_SECS
        } else {
            IDLE_WAIT_TIMEOUT_SECS
        };

        // SAFETY: `kCFRunLoopDefaultMode` is an immutable CoreFoundation global.
        let default_mode = unsafe { kCFRunLoopDefaultMode };
        let result = autoreleasepool(|_| CFRunLoop::run_in_mode(default_mode, timeout, true));

        if shared.shutdown.load(Ordering::SeqCst) || result == CFRunLoopRunResult::Finished {
            break;
        }

        if is_running
            && result == CFRunLoopRunResult::TimedOut
            && !shared.callback_fired.swap(false, Ordering::Relaxed)
            && shared.active.load(Ordering::SeqCst)
        {
            // Window occluded / off-screen / display asleep: emit a low-rate
            // heartbeat tick so activation deadlines never stall indefinitely.
            tracing::debug!("viz_platform: macOS CADisplayLink heartbeat timeout");
            let tick = VSyncTick {
                timestamp: Instant::now(),
                interval: shared.load_interval(),
            };
            if !deliver(&shared, &tick_tx, tick) {
                break;
            }
        }
    }

    autoreleasepool(|_| {
        display_link.invalidate();
        wake.invalidate();
    });
}

#[cfg(test)]
mod tests {
    use std::ptr::NonNull;

    use raw_window_handle::{
        RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
    };

    use super::*;
    use crate::vsync::{MAX_HARDWARE_VSYNC_INTERVAL, MIN_VSYNC_INTERVAL};

    #[test]
    fn preferred_frame_rate_range_values_supports_promotion_and_high_refresh() {
        // 60 Hz initial display still allows ramping up to 240 Hz if moved to a
        // 120 Hz ProMotion or 144 Hz external monitor.
        assert_eq!(
            preferred_frame_rate_range_values(Some(60.0)),
            (60.0, 240.0, 240.0)
        );
        assert_eq!(
            preferred_frame_rate_range_values(Some(120.0)),
            (60.0, 240.0, 240.0)
        );
        assert_eq!(
            preferred_frame_rate_range_values(Some(144.0)),
            (60.0, 240.0, 240.0)
        );
        assert_eq!(
            preferred_frame_rate_range_values(Some(360.0)),
            (60.0, 360.0, 360.0)
        );
        // Invalid or missing screen Hz falls back cleanly to 60..=240.
        assert_eq!(
            preferred_frame_rate_range_values(None),
            (60.0, 240.0, 240.0)
        );
        assert_eq!(
            preferred_frame_rate_range_values(Some(0.0)),
            (60.0, 240.0, 240.0)
        );
        assert_eq!(
            preferred_frame_rate_range_values(Some(f64::NAN)),
            (60.0, 240.0, 240.0)
        );
        // Extreme values clamp at 480 Hz.
        assert_eq!(
            preferred_frame_rate_range_values(Some(1000.0)),
            (60.0, 480.0, 480.0)
        );
    }

    /// Ticks go into the channel Viz reads until they are forwarded, then
    /// only where they are forwarded; once neither takes them, the display
    /// link's thread hears so.
    #[test]
    fn a_tick_goes_where_it_is_forwarded_once_it_is() {
        let shared = SharedState::new(DEFAULT_VSYNC_INTERVAL);
        let (tick_tx, tick_rx) = bounded(TICK_CHANNEL_CAPACITY);
        let tick = VSyncTick {
            timestamp: Instant::now(),
            interval: Duration::from_micros(8_333),
        };
        assert!(deliver(&shared, &tick_tx, tick));
        assert_eq!(tick_rx.try_recv(), Ok(tick));
        // A full channel drops the tick, and goes on.
        for _ in 0..=TICK_CHANNEL_CAPACITY {
            assert!(deliver(&shared, &tick_tx, tick));
        }
        assert_eq!(tick_rx.try_iter().count(), TICK_CHANNEL_CAPACITY);

        let (to_gpu, forwarded) = crossbeam_channel::unbounded();
        let taken = Arc::new(AtomicBool::new(true));
        let still = Arc::clone(&taken);
        assert!(
            shared
                .forward
                .set(Box::new(move |tick| {
                    to_gpu.send(tick).unwrap();
                    still.load(Ordering::SeqCst)
                }))
                .is_ok()
        );
        assert!(deliver(&shared, &tick_tx, tick));
        assert_eq!(forwarded.try_recv(), Ok(tick));
        assert!(tick_rx.is_empty(), "a forwarded tick isn't Viz's too");
        taken.store(false, Ordering::SeqCst);
        assert!(!deliver(&shared, &tick_tx, tick));

        // Not forwarded, and no one reads the channel.
        let alone = SharedState::new(DEFAULT_VSYNC_INTERVAL);
        drop(tick_rx);
        assert!(!deliver(&alone, &tick_tx, tick));
    }

    #[test]
    fn run_loop_wake_handle_wakes_sleeping_background_thread_without_lost_wakeups() {
        let (tx, rx) = bounded::<RunLoopWakeHandle>(1);
        let done = Arc::new(AtomicBool::new(false));
        let done_worker = Arc::clone(&done);

        let worker = std::thread::spawn(move || {
            let wake = RunLoopWakeHandle::create_on_current_run_loop().expect("wake handle");
            let remote = RunLoopWakeHandle {
                run_loop: wake.run_loop.clone(),
                source: wake.source.clone(),
            };
            tx.send(remote).expect("send wake handle");
            // SAFETY: `kCFRunLoopDefaultMode` is an immutable CoreFoundation global.
            let mode = unsafe { kCFRunLoopDefaultMode };
            while !done_worker.load(Ordering::SeqCst) {
                let res = CFRunLoop::run_in_mode(mode, 2.0, true);
                if res == CFRunLoopRunResult::Finished {
                    break;
                }
            }
            wake.invalidate();
        });

        let remote = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("remote handle");
        // Give the worker a moment to enter `run_in_mode`, then wake it.
        std::thread::sleep(Duration::from_millis(15));
        let started = Instant::now();
        done.store(true, Ordering::SeqCst);
        remote.wake();
        worker.join().expect("join worker");
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "RunLoopWakeHandle wake took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn run_loop_wake_handle_latches_signal_sent_before_run_in_mode() {
        let wake = RunLoopWakeHandle::create_on_current_run_loop().expect("wake handle");
        // Signal *before* calling `run_in_mode`: the version-0 source must
        // latch the wakeup and return immediately instead of sleeping.
        wake.wake();
        let started = Instant::now();
        // SAFETY: `kCFRunLoopDefaultMode` is an immutable CoreFoundation global.
        let mode = unsafe { kCFRunLoopDefaultMode };
        let res = CFRunLoop::run_in_mode(mode, 2.0, true);
        assert_eq!(res, CFRunLoopRunResult::HandledSource);
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "pre-signaled RunLoopWakeHandle took {:?}",
            started.elapsed()
        );
        wake.invalidate();
    }

    #[test]
    fn macos_vsync_source_rejects_non_appkit_handle_and_factory_falls_back() {
        let handles = NativeWindowHandles {
            window: RawWindowHandle::Wayland(WaylandWindowHandle::new(NonNull::dangling())),
            display: RawDisplayHandle::Wayland(WaylandDisplayHandle::new(NonNull::dangling())),
        };
        let err = MacOSVSyncSource::new(handles)
            .err()
            .expect("non-AppKit handle or non-main thread must fail cleanly");
        assert!(
            err.contains("AppKit") || err.contains("main thread"),
            "unexpected error: {err}"
        );

        let (src, is_hardware) = create_macos_vsync_source(handles);
        assert!(!is_hardware);
        assert!(!src.is_active());
        assert!(src.interval() >= MIN_VSYNC_INTERVAL);
        assert!(src.interval() <= MAX_HARDWARE_VSYNC_INTERVAL);
    }
}
