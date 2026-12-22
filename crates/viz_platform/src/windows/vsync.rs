//! Windows native display VSync source (`gfx::VSyncProviderWin` /
//! `gl::VSyncThreadWin`).
//!
//! Uses a dedicated worker thread (`VizVSyncWin`) that blocks on Windows 11's
//! `DCompositionWaitForCompositorClock` with a manual-reset Win32 event for
//! zero-CPU idle sleep and immediate shutdown wake. When the compositor clock
//! API is absent or unsupported (Windows 10), falls back to
//! `IDXGIOutput::WaitForVBlank`, and finally to [`SoftwareVSyncSource`] (60 Hz)
//! when neither display sync backend is available (headless / RDP / error).
//!
//! Where Viz is a GPU process, the source stays in the browser's process, as
//! macOS's and Linux's do, and its ticks go from `VizVSyncWin` straight to
//! the GPU process's channel ([`VSyncSource::forward_ticks`]).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};
use windows::Win32::Foundation::{HWND, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Graphics::Dwm::{DWM_TIMING_INFO, DwmGetCompositionTimingInfo};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput};
use windows::Win32::System::Performance::QueryPerformanceFrequency;

use super::{DCompLib, WinEvent};
use crate::vsync::{
    DEFAULT_VSYNC_INTERVAL, ForwardTicks, SoftwareVSyncSource, VSyncSource, VSyncTick,
    clamp_vsync_interval, refresh_interval_from_dwm_timing, smooth_measured_interval,
};

/// Timeout for each `DCompositionWaitForCompositorClock` wait so a locked
/// workstation, powered-off monitor, or headless session never hangs the worker
/// thread indefinitely.
const COMPOSITOR_CLOCK_TIMEOUT_MS: u32 = 100;

/// Re-query `DwmGetCompositionTimingInfo` every N active ticks (~0.5–1 s) to
/// track monitor refresh-rate changes or cross-monitor window moves.
const DWM_TIMING_REFRESH_TICKS: u32 = 60;

/// Consecutive hardware wait failures before the worker exits cleanly so
/// `VizCompositorThread` falls back to software 60 Hz VSync.
const MAX_CONSECUTIVE_WAIT_FAILURES: u32 = 3;

/// Bounded capacity for queued [`VSyncTick`]s; `VizCompositorThread` coalesces
/// queued ticks and the VSync thread never blocks on `try_send`.
const TICK_CHANNEL_CAPACITY: usize = 4;

/// Which Windows display VSync mechanism is actively driving ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsVSyncBackend {
    /// Windows 11+ `DCompositionWaitForCompositorClock`.
    CompositorClock,
    /// Windows 10 fallback `IDXGIOutput::WaitForVBlank`.
    DxgiVBlank,
}

struct SharedState {
    active: AtomicBool,
    shutdown: AtomicBool,
    interval_ns: AtomicU64,
    wake_event: WinEvent,
    /// Where the ticks go instead of the channel Viz reads, once set.
    forward: OnceLock<ForwardTicks>,
}

impl SharedState {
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

/// Hardware display VSync source for Windows backed by a dedicated
/// `VizVSyncWin` worker thread.
pub struct WindowsVSyncSource {
    backend: WindowsVSyncBackend,
    active: bool,
    shared: Arc<SharedState>,
    tick_rx: Receiver<VSyncTick>,
    thread: Option<JoinHandle<()>>,
}

impl WindowsVSyncSource {
    /// Starts a native Windows VSync worker thread, preferring
    /// `DCompositionWaitForCompositorClock` and falling back to
    /// `IDXGIOutput::WaitForVBlank`. Returns `Err` if neither backend can
    /// initialize (callers should fall back to [`SoftwareVSyncSource`]).
    pub fn new() -> Result<Self, String> {
        let wake_event = WinEvent::new_manual_reset()?;
        let qpc_freq = query_qpc_frequency();
        let initial_interval =
            query_dwm_refresh_interval(qpc_freq).unwrap_or(DEFAULT_VSYNC_INTERVAL);
        let initial_ns =
            u64::try_from(clamp_vsync_interval(initial_interval).as_nanos()).unwrap_or(u64::MAX);

        let shared = Arc::new(SharedState {
            active: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            interval_ns: AtomicU64::new(initial_ns),
            wake_event,
            forward: OnceLock::new(),
        });
        let (tick_tx, tick_rx) = bounded::<VSyncTick>(TICK_CHANNEL_CAPACITY);
        let (init_tx, init_rx) = bounded::<Result<WindowsVSyncBackend, String>>(1);

        let worker_shared = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("VizVSyncWin".into())
            .spawn(move || {
                run_vsync_worker(worker_shared, qpc_freq, initial_interval, tick_tx, init_tx);
            })
            .map_err(|err| format!("spawn VizVSyncWin thread: {err}"))?;

        match init_rx.recv() {
            Ok(Ok(backend)) => Ok(Self {
                backend,
                active: false,
                shared,
                tick_rx,
                thread: Some(thread),
            }),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                Err("VizVSyncWin exited during initialization".to_owned())
            }
        }
    }

    /// Returns which Windows VSync backend was selected.
    pub fn backend(&self) -> WindowsVSyncBackend {
        self.backend
    }
}

impl VSyncSource for WindowsVSyncSource {
    fn set_active(&mut self, active: bool) {
        if active == self.active {
            return;
        }
        self.active = active;
        self.shared.active.store(active, Ordering::SeqCst);
        self.shared.wake_event.set();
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

impl Drop for WindowsVSyncSource {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        self.shared.wake_event.set();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Creates the best available Windows [`VSyncSource`] for a real window:
/// `DCompositionWaitForCompositorClock` (Win11+), else
/// `IDXGIOutput::WaitForVBlank` (Win10), else 60 Hz [`SoftwareVSyncSource`].
///
/// The returned `bool` is `true` when backed by a real hardware VSync source
/// (allowing `WindowsDCompPresenter` to use `PresentMode::Mailbox` without
/// double-VSync waiting).
pub fn create_windows_vsync_source() -> (Box<dyn VSyncSource>, bool) {
    match WindowsVSyncSource::new() {
        Ok(src) => {
            tracing::info!(
                backend = ?src.backend(),
                interval_ms = src.interval().as_secs_f64() * 1000.0,
                "viz_platform: started Windows native VSync"
            );
            (Box::new(src), true)
        }
        Err(err) => {
            tracing::warn!(
                %err,
                "viz_platform: Windows native VSync unavailable; falling back to 60 Hz software timer"
            );
            (Box::new(SoftwareVSyncSource::default_60hz()), false)
        }
    }
}

enum WorkerBackend {
    CompositorClock(&'static DCompLib),
    DxgiVBlank(IDXGIOutput),
}

fn select_worker_backend() -> Result<(WorkerBackend, WindowsVSyncBackend), String> {
    if let Some(lib) = DCompLib::load()
        && lib.has_compositor_clock()
    {
        // Zero-timeout probe confirms DWM's compositor clock is operational in
        // this session (returns WAIT_OBJECT_0 or WAIT_TIMEOUT when supported,
        // WAIT_FAILED when DWM / compositor clock is unavailable).
        if let Some(code) = lib.wait_for_compositor_clock(None, 0)
            && (code == WAIT_OBJECT_0.0 || code == WAIT_TIMEOUT.0)
        {
            return Ok((
                WorkerBackend::CompositorClock(lib),
                WindowsVSyncBackend::CompositorClock,
            ));
        }
        tracing::debug!(
            "viz_platform: DCompositionWaitForCompositorClock probe failed; trying DXGI WaitForVBlank"
        );
    }

    match create_primary_dxgi_output() {
        Ok(output) => Ok((
            WorkerBackend::DxgiVBlank(output),
            WindowsVSyncBackend::DxgiVBlank,
        )),
        Err(err) => Err(format!(
            "neither DCompositionWaitForCompositorClock nor IDXGIOutput::WaitForVBlank is available ({err})"
        )),
    }
}

fn create_primary_dxgi_output() -> Result<IDXGIOutput, String> {
    // SAFETY: `CreateDXGIFactory1` is a thread-safe DXGI entry point with no
    // invariants beyond process initialization (delay-loaded via `dxgi.dll`).
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(|err| format!("CreateDXGIFactory1: {err}"))?;
    // SAFETY: `factory` is a valid `IDXGIFactory1` COM object.
    let adapter = unsafe { factory.EnumAdapters1(0) }
        .map_err(|err| format!("IDXGIFactory1::EnumAdapters1(0): {err}"))?;
    // SAFETY: `adapter` is a valid `IDXGIAdapter1` COM object.
    unsafe { adapter.EnumOutputs(0) }.map_err(|err| format!("IDXGIAdapter1::EnumOutputs(0): {err}"))
}

fn query_qpc_frequency() -> u64 {
    let mut freq = 0i64;
    // SAFETY: `QueryPerformanceFrequency` writes a positive `i64` into `&mut freq`.
    if unsafe { QueryPerformanceFrequency(&mut freq) }.is_ok() {
        u64::try_from(freq).unwrap_or(0)
    } else {
        0
    }
}

fn query_dwm_refresh_interval(qpc_freq: u64) -> Option<Duration> {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "size_of::<DWM_TIMING_INFO>() is a small fixed struct (~292 bytes), well below u32::MAX"
    )]
    let cb_size = std::mem::size_of::<DWM_TIMING_INFO>() as u32;
    let mut info = DWM_TIMING_INFO {
        cbSize: cb_size,
        ..Default::default()
    };
    // SAFETY: `HWND::default()` (NULL) is required on Windows 8+ per MSDN, and
    // `info.cbSize` is initialized to `size_of::<DWM_TIMING_INFO>()`.
    unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut info) }.ok()?;
    refresh_interval_from_dwm_timing(
        info.qpcRefreshPeriod,
        qpc_freq,
        info.rateRefresh.uiNumerator,
        info.rateRefresh.uiDenominator,
    )
}

fn run_vsync_worker(
    shared: Arc<SharedState>,
    qpc_freq: u64,
    initial_interval: Duration,
    tick_tx: Sender<VSyncTick>,
    init_tx: Sender<Result<WindowsVSyncBackend, String>>,
) {
    let backend = match select_worker_backend() {
        Ok((backend, kind)) => {
            if init_tx.send(Ok(kind)).is_err() {
                return;
            }
            backend
        }
        Err(err) => {
            let _ = init_tx.send(Err(err));
            return;
        }
    };

    let mut interval = clamp_vsync_interval(initial_interval);
    let mut last_tick: Option<Instant> = None;
    let mut ticks_since_refresh: u32 = 0;
    let mut consecutive_failures: u32 = 0;

    loop {
        if shared.shutdown.load(Ordering::SeqCst) {
            break;
        }

        // Park with zero CPU while inactive. Reset the manual-reset event first,
        // then re-check `shutdown` and `active` under `SeqCst` so no concurrent
        // wake transition can be lost between the check and `WaitForSingleObject`.
        if !shared.active.load(Ordering::SeqCst) {
            last_tick = None;
            ticks_since_refresh = 0;
            shared.wake_event.reset();
            if shared.shutdown.load(Ordering::SeqCst) {
                break;
            }
            if !shared.active.load(Ordering::SeqCst) {
                if !shared.wake_event.wait_infinite() {
                    tracing::warn!("viz_platform: VSync idle WaitForSingleObject failed");
                    break;
                }
                continue;
            }
        }

        // Reset `wake_event` before entering the hardware wait so a concurrent
        // `set_active(false)` or `Drop` immediately interrupts the wait.
        shared.wake_event.reset();
        if shared.shutdown.load(Ordering::SeqCst) {
            break;
        }
        if !shared.active.load(Ordering::SeqCst) {
            continue;
        }

        let ticked = match &backend {
            WorkerBackend::CompositorClock(lib) => {
                match lib.wait_for_compositor_clock(
                    Some(&shared.wake_event),
                    COMPOSITOR_CLOCK_TIMEOUT_MS,
                ) {
                    // `handles[0]` (`wake_event`) signaled: state changed.
                    Some(code) if code == WAIT_OBJECT_0.0 => continue,
                    // `WAIT_OBJECT_0 + count` (1): DWM compositor clock fired.
                    Some(code) if code == WAIT_OBJECT_0.0.saturating_add(1) => {
                        consecutive_failures = 0;
                        true
                    }
                    // Timeout (monitor off / workstation locked / headless): emit
                    // a low-rate heartbeat tick so activation deadlines never stall
                    // indefinitely, while staying ready to resume full rate on wake.
                    Some(code) if code == WAIT_TIMEOUT.0 => {
                        consecutive_failures = 0;
                        last_tick = None;
                        false
                    }
                    other => {
                        consecutive_failures = consecutive_failures.saturating_add(1);
                        tracing::debug!(
                            code = ?other,
                            consecutive_failures,
                            "viz_platform: DCompositionWaitForCompositorClock failed"
                        );
                        if consecutive_failures >= MAX_CONSECUTIVE_WAIT_FAILURES {
                            tracing::warn!(
                                "viz_platform: compositor clock failed repeatedly; exiting worker"
                            );
                            break;
                        }
                        continue;
                    }
                }
            }
            WorkerBackend::DxgiVBlank(output) => {
                // SAFETY: `output` is a valid `IDXGIOutput` owned exclusively by
                // this worker thread.
                match unsafe { output.WaitForVBlank() } {
                    Ok(()) => {
                        consecutive_failures = 0;
                        true
                    }
                    Err(err) => {
                        consecutive_failures = consecutive_failures.saturating_add(1);
                        tracing::debug!(
                            %err,
                            consecutive_failures,
                            "viz_platform: IDXGIOutput::WaitForVBlank failed"
                        );
                        if consecutive_failures >= MAX_CONSECUTIVE_WAIT_FAILURES {
                            tracing::warn!(
                                "viz_platform: DXGI WaitForVBlank failed repeatedly; exiting worker"
                            );
                            break;
                        }
                        continue;
                    }
                }
            }
        };

        if shared.shutdown.load(Ordering::SeqCst) {
            break;
        }
        if !shared.active.load(Ordering::SeqCst) {
            continue;
        }

        let now = Instant::now();
        if ticked {
            if ticks_since_refresh == 0 || ticks_since_refresh >= DWM_TIMING_REFRESH_TICKS {
                ticks_since_refresh = 0;
                if let Some(dwm_interval) = query_dwm_refresh_interval(qpc_freq) {
                    interval = dwm_interval;
                } else if let Some(prev) = last_tick {
                    interval =
                        smooth_measured_interval(interval, now.saturating_duration_since(prev));
                }
                shared.store_interval(interval);
            }
            ticks_since_refresh = ticks_since_refresh.saturating_add(1);
            last_tick = Some(now);
        }

        let tick = VSyncTick {
            timestamp: now,
            interval,
        };
        if !deliver(&shared, &tick_tx, tick) {
            break;
        }
    }
}

/// Gives `tick` to where ticks are forwarded, once that is set, and else to
/// the channel Viz reads: false once neither takes them any more.
fn deliver(shared: &SharedState, tick_tx: &Sender<VSyncTick>, tick: VSyncTick) -> bool {
    match shared.forward.get() {
        Some(forward) => forward(tick),
        None => !matches!(tick_tx.try_send(tick), Err(TrySendError::Disconnected(_))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vsync::{MAX_HARDWARE_VSYNC_INTERVAL, MIN_VSYNC_INTERVAL};

    #[test]
    fn windows_vsync_source_delivers_ticks_stops_when_idle_and_drops_cleanly() {
        let Ok(mut src) = WindowsVSyncSource::new() else {
            // Headless / session without DWM or DXGI outputs: fallback path
            // is tested by `create_windows_vsync_source_always_returns_valid_source`.
            return;
        };

        assert!(!src.is_active());
        let rx = src
            .external_receiver()
            .expect("WindowsVSyncSource is event-driven")
            .clone();

        // Inactive: no unsolicited ticks arrive.
        assert!(rx.recv_timeout(Duration::from_millis(40)).is_err());

        // Activate: receives at least two real ticks with valid interval.
        src.set_active(true);
        assert!(src.is_active());
        let tick1 = rx
            .recv_timeout(Duration::from_millis(500))
            .expect("first VSync tick");
        let tick2 = rx
            .recv_timeout(Duration::from_millis(500))
            .expect("second VSync tick");
        assert!(tick2.timestamp >= tick1.timestamp);
        assert!(tick1.interval >= MIN_VSYNC_INTERVAL);
        assert!(tick1.interval <= MAX_HARDWARE_VSYNC_INTERVAL);
        assert!(src.interval() >= MIN_VSYNC_INTERVAL);
        assert!(src.interval() <= MAX_HARDWARE_VSYNC_INTERVAL);

        // Deactivate: drain any in-flight tick, then verify idle silence.
        src.set_active(false);
        assert!(!src.is_active());
        std::thread::sleep(Duration::from_millis(40));
        while rx.try_recv().is_ok() {}
        assert!(rx.recv_timeout(Duration::from_millis(80)).is_err());

        // Drop joins worker thread promptly (< 200 ms).
        let started = Instant::now();
        drop(src);
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "WindowsVSyncSource::drop took {:?}",
            started.elapsed()
        );
    }

    /// Forwarded, the display's ticks go only there, on the source's thread,
    /// while the source is active: Viz's channel gets none.
    #[test]
    fn forwarded_ticks_go_only_where_they_are_forwarded() {
        let Ok(mut src) = WindowsVSyncSource::new() else {
            return;
        };
        let (to_gpu, forwarded) = crossbeam_channel::unbounded();
        assert!(src.forward_ticks(Box::new(move |tick| to_gpu.send(tick).is_ok())));
        assert!(!src.forward_ticks(Box::new(|_| true)), "once only");
        assert!(forwarded.recv_timeout(Duration::from_millis(40)).is_err());
        src.set_active(true);
        for _ in 0..3 {
            forwarded
                .recv_timeout(Duration::from_secs(30))
                .expect("the display's ticks");
        }
        assert!(src.tick_rx.is_empty(), "a forwarded tick isn't Viz's too");
        // What they went to has gone: the thread ends, and drops its sender.
        drop(forwarded);
        assert_eq!(
            src.tick_rx.recv_timeout(Duration::from_secs(30)),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn windows_vsync_source_drops_promptly_while_active() {
        let Ok(mut src) = WindowsVSyncSource::new() else {
            return;
        };
        src.set_active(true);
        std::thread::sleep(Duration::from_millis(10));
        let started = Instant::now();
        drop(src);
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "dropping active WindowsVSyncSource took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn create_windows_vsync_source_always_returns_valid_source() {
        let (src, _is_hardware) = create_windows_vsync_source();
        assert!(!src.is_active());
        assert!(src.interval() >= MIN_VSYNC_INTERVAL);
        assert!(src.interval() <= MAX_HARDWARE_VSYNC_INTERVAL);
    }
}
