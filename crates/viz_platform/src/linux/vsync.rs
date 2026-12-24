//! Wayland display VSync source: the compositor's `wl_surface.frame`
//! callbacks on the content surface (Chromium's `BeginFrameSourceWayland`;
//! Firefox's `WaylandVsyncSource`).
//!
//! A dedicated worker thread (`VizVSyncWayland`) reads an event queue of its
//! own and asks for the next callback as each one arrives, with a commit
//! that carries nothing else. A compositor sends none to a surface it doesn't
//! show (minimized, on another workspace, not yet mapped): a callback that
//! hasn't come in [`FRAME_CALLBACK_WATCHDOG`] is stood in for by a timer at
//! the last known refresh interval, until callbacks come again.

use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};
use rustix::event::{EventfdFlags, PollFd, PollFlags, eventfd, poll};
use rustix::io::Errno;
use rustix::time::{ClockId, Timespec, clock_gettime};
use wayland_client::EventQueue;
use wayland_client::backend::{ReadEventsGuard, WaylandError};

use super::dmabuf_host::log_protocol_error;
use super::wayland::{Events, WaylandShared};
use crate::vsync::{
    DEFAULT_VSYNC_INTERVAL, ForwardTicks, VSyncSource, VSyncTick, advance_interval, after,
    clamp_vsync_interval, refresh_interval_from_presentation_feedback, smooth_measured_interval,
};

/// How long a requested frame callback may stay unanswered before a timer
/// stands in for it (Chromium's `kFrameCallbackRecoveryTimeout`).
pub(crate) const FRAME_CALLBACK_WATCHDOG: Duration = Duration::from_millis(100);

/// Presentation feedback is asked for with the first request after
/// activation and then with every N-th: it tracks a monitor's rate changing,
/// or the window moving to another monitor.
const FEEDBACK_EVERY_REQUESTS: u32 = 60;

/// Bounded capacity for queued [`VSyncTick`]s; `VizCompositorThread` coalesces
/// queued ticks and the VSync thread never blocks on `try_send`.
const TICK_CHANNEL_CAPACITY: usize = 4;

/// A frame callback to ask the compositor for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameRequest {
    /// Ask for presentation feedback with it (the refresh interval).
    pub with_feedback: bool,
}

/// When ticks are due: one per frame callback while they come, one per
/// refresh interval while they don't. Holds no Wayland object, so every
/// transition is tested with explicit instants.
#[derive(Debug)]
pub(crate) struct CallbackPacer {
    interval: Duration,
    /// `interval` is what the compositor reported, not what was measured
    /// between callbacks.
    reported: bool,
    /// A refresh the compositor reported, from which the others are
    /// counted. It stays good over idle time: the interval is told to the
    /// nanosecond, and the first request after asks anew.
    refresh: Option<Instant>,
    active: bool,
    /// When the callback that hasn't come yet was asked for.
    outstanding: Option<Instant>,
    /// The callback before, to measure the interval from; `None` after
    /// idle time.
    last_callback: Option<Instant>,
    /// The timer's next tick, while it stands in for callbacks.
    software_next: Option<Instant>,
    requests_since_feedback: u32,
}

impl CallbackPacer {
    pub(crate) fn new(interval: Duration) -> Self {
        Self {
            interval: clamp_vsync_interval(interval),
            reported: false,
            refresh: None,
            active: false,
            outstanding: None,
            last_callback: None,
            software_next: None,
            requests_since_feedback: 0,
        }
    }

    pub(crate) fn interval(&self) -> Duration {
        self.interval
    }

    /// The compositor reported that the output refreshed at `at`, and does
    /// every `interval`, as far as it says either.
    pub(crate) fn on_presented(&mut self, at: Option<Instant>, interval: Option<Duration>) {
        // Without an interval there are no others to count from this one.
        self.refresh = interval.and(at);
        if let Some(interval) = interval {
            self.interval = clamp_vsync_interval(interval);
            self.reported = true;
        }
    }

    /// The output's last refresh by `now`.
    fn last_refresh(&self, now: Instant) -> Instant {
        self.refresh
            .and_then(|refresh| {
                let part = |of: Duration| {
                    let nanos = of.as_nanos().checked_rem(self.interval.as_nanos())?;
                    u64::try_from(nanos).ok().map(Duration::from_nanos)
                };
                let past = if refresh <= now {
                    part(now.saturating_duration_since(refresh))?
                } else {
                    self.interval
                        .checked_sub(part(refresh.saturating_duration_since(now))?)?
                };
                now.checked_sub(past)
            })
            .unwrap_or(now)
    }

    fn request(&mut self, now: Instant) -> FrameRequest {
        self.outstanding = Some(now);
        let with_feedback = self.requests_since_feedback == 0;
        self.requests_since_feedback =
            if self.requests_since_feedback >= FEEDBACK_EVERY_REQUESTS.saturating_sub(1) {
                0
            } else {
                self.requests_since_feedback.saturating_add(1)
            };
        FrameRequest { with_feedback }
    }

    fn tick(&self, now: Instant) -> VSyncTick {
        VSyncTick::new(now, self.interval)
    }

    /// Ticks are wanted, or no longer. A callback to ask for, if none is on
    /// its way already.
    pub(crate) fn set_active(&mut self, active: bool, now: Instant) -> Option<FrameRequest> {
        if active == self.active {
            return None;
        }
        self.active = active;
        if !active {
            self.software_next = None;
            self.last_callback = None;
            return None;
        }
        self.requests_since_feedback = 0;
        // One asked for before it went idle is still to come (at once, or
        // not while the window is hidden: the watchdog sees to that).
        self.outstanding.is_none().then(|| self.request(now))
    }

    /// The compositor's callback came: a tick and the next request, while
    /// active.
    pub(crate) fn on_callback(
        &mut self,
        now: Instant,
    ) -> (Option<VSyncTick>, Option<FrameRequest>) {
        self.outstanding = None;
        self.software_next = None;
        if !self.active {
            return (None, None);
        }
        // Across idle time there is no callback before to measure from, and
        // one the timer stood in for came later than any refresh interval,
        // which the smoothing leaves out.
        if !self.reported
            && let Some(previous) = self.last_callback
        {
            self.interval =
                smooth_measured_interval(self.interval, now.saturating_duration_since(previous));
        }
        self.last_callback = Some(now);
        let tick = VSyncTick {
            refresh: self.last_refresh(now),
            ..self.tick(now)
        };
        (Some(tick), Some(self.request(now)))
    }

    /// The timer's tick, if one is due at `now`: the first when the
    /// outstanding callback has gone unanswered for the watchdog's time, then
    /// one per interval.
    pub(crate) fn on_time(&mut self, now: Instant) -> Option<VSyncTick> {
        if !self.active {
            return None;
        }
        if let Some(next) = self.software_next {
            if now < next {
                return None;
            }
            self.software_next = Some(advance_interval(next, now, self.interval));
            return Some(self.tick(now));
        }
        let asked = self.outstanding?;
        if now < after(asked, FRAME_CALLBACK_WATCHDOG) {
            return None;
        }
        self.software_next = Some(after(now, self.interval));
        Some(self.tick(now))
    }

    /// When [`Self::on_time`] next has something to do; `None` while idle.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        if !self.active {
            return None;
        }
        self.software_next.or(self
            .outstanding
            .map(|asked| after(asked, FRAME_CALLBACK_WATCHDOG)))
    }

    /// The timer is standing in for frame callbacks.
    pub(crate) fn is_software(&self) -> bool {
        self.software_next.is_some()
    }
}

/// `at`, a time the compositor told, where our own clock says `clock` at
/// `now`. A compositor may have another clock, whose times are far from ours:
/// feedback comes within a few refreshes of what it is about, on either
/// side. (The kernel's time of a refresh is when its first line is scanned
/// out, up to a millisecond after it tells the compositor.)
fn on_our_clock(at: Duration, now: Instant, clock: Duration) -> Option<Instant> {
    let (ago, ahead) = (clock.saturating_sub(at), at.saturating_sub(clock));
    (ago.max(ahead) < Duration::from_secs(1))
        .then(|| now.checked_sub(ago)?.checked_add(ahead))
        .flatten()
}

/// What `VizCompositorThread` and the worker share.
struct Control {
    active: AtomicBool,
    shutdown: AtomicBool,
    interval_ns: AtomicU64,
    /// The last tick was a frame callback's, not the timer's.
    frame_callbacks: AtomicBool,
    /// Wakes the worker out of its wait on the Wayland socket.
    wake: OwnedFd,
    /// Where the ticks go instead of the source's receiver, once set: Viz
    /// in a GPU process.
    forward: OnceLock<ForwardTicks>,
}

impl Control {
    fn store_interval(&self, interval: Duration) {
        // Clamped where it is read.
        let ns = u64::try_from(interval.as_nanos()).unwrap_or(u64::MAX);
        self.interval_ns.store(ns, Ordering::Relaxed);
    }

    fn load_interval(&self) -> Duration {
        clamp_vsync_interval(Duration::from_nanos(
            self.interval_ns.load(Ordering::Relaxed),
        ))
    }

    fn wake(&self) {
        // An eventfd's counter takes any number of these before it is read.
        let _ = rustix::io::write(&self.wake, &1u64.to_ne_bytes());
    }
}

/// Display VSync source for a Wayland window, backed by a dedicated
/// `VizVSyncWayland` worker thread.
pub struct WaylandVSyncSource {
    active: bool,
    control: Arc<Control>,
    tick_rx: Receiver<VSyncTick>,
    thread: Option<JoinHandle<()>>,
}

impl WaylandVSyncSource {
    /// Starts the worker on `queue`, the queue every object of `shared` was
    /// made on.
    pub(crate) fn start(
        queue: EventQueue<Events>,
        shared: Arc<WaylandShared>,
    ) -> Result<Self, String> {
        let wake = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)
            .map_err(|err| format!("eventfd: {err}"))?;
        let control = Arc::new(Control {
            active: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            interval_ns: AtomicU64::new(0),
            frame_callbacks: AtomicBool::new(false),
            wake,
            forward: OnceLock::new(),
        });
        control.store_interval(DEFAULT_VSYNC_INTERVAL);
        let (tick_tx, tick_rx) = bounded::<VSyncTick>(TICK_CHANNEL_CAPACITY);
        let worker_control = Arc::clone(&control);
        let thread = std::thread::Builder::new()
            .name("VizVSyncWayland".into())
            .spawn(move || run_vsync_worker(queue, &shared, &worker_control, &tick_tx))
            .map_err(|err| format!("spawn VizVSyncWayland thread: {err}"))?;
        Ok(Self {
            active: false,
            control,
            tick_rx,
            thread: Some(thread),
        })
    }

    /// Whether the last tick was the compositor's frame callback: `false`
    /// before any, and while the timer stands in for them (the window
    /// hidden, or not shown yet).
    pub fn ticked_by_frame_callbacks(&self) -> bool {
        self.control.frame_callbacks.load(Ordering::SeqCst)
    }
}

impl VSyncSource for WaylandVSyncSource {
    fn set_active(&mut self, active: bool) {
        if active == self.active {
            return;
        }
        self.active = active;
        self.control.active.store(active, Ordering::SeqCst);
        self.control.wake();
    }

    fn is_active(&self) -> bool {
        self.active
    }

    fn interval(&self) -> Duration {
        self.control.load_interval()
    }

    fn external_receiver(&self) -> Option<&Receiver<VSyncTick>> {
        Some(&self.tick_rx)
    }

    fn forward_ticks(&mut self, to: ForwardTicks) -> bool {
        self.control.forward.set(to).is_ok()
    }
}

impl Drop for WaylandVSyncSource {
    fn drop(&mut self) {
        self.control.shutdown.store(true, Ordering::SeqCst);
        self.control.wake();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Waits until the Wayland socket can be read, the worker is woken, or
/// `timeout` passes. Whether the socket is to be read.
fn wait_for_events(
    guard: &ReadEventsGuard,
    wake: &OwnedFd,
    timeout: Option<Duration>,
) -> Result<bool, Errno> {
    // A second at most: the deadlines are a refresh interval or the
    // watchdog's time away, and a duration that short always converts.
    let timeout = timeout.and_then(|t| Timespec::try_from(t.min(Duration::from_secs(1))).ok());
    let mut fds = [
        PollFd::from_borrowed_fd(guard.connection_fd(), PollFlags::IN),
        PollFd::new(wake, PollFlags::IN),
    ];
    match poll(&mut fds, timeout.as_ref()) {
        Ok(_) => {}
        Err(Errno::INTR) => return Ok(false),
        Err(err) => return Err(err),
    }
    let [socket, woken] = &fds;
    if !woken.revents().is_empty() {
        let mut count = [0u8; 8];
        let _ = rustix::io::read(wake, &mut count);
    }
    // An error or a hang-up too: the read reports it.
    Ok(!socket.revents().is_empty())
}

fn run_vsync_worker(
    mut queue: EventQueue<Events>,
    shared: &WaylandShared,
    control: &Control,
    tick_tx: &Sender<VSyncTick>,
) {
    let mut events = Events::default();
    let mut pacer = CallbackPacer::new(DEFAULT_VSYNC_INTERVAL);
    let mut hardware_logged = false;
    loop {
        if let Err(err) = queue.dispatch_pending(&mut events) {
            if !log_protocol_error(shared) {
                tracing::warn!(%err, "viz_platform: Wayland VSync queue failed; stopping");
            }
            break;
        }
        if control.shutdown.load(Ordering::SeqCst) {
            break;
        }
        let now = Instant::now();
        if let Some(presented) = events.presented.take() {
            let clock = clock_gettime(ClockId::Monotonic);
            pacer.on_presented(
                presented
                    .at
                    .and_then(|at| on_our_clock(at, now, Duration::try_from(clock).ok()?)),
                refresh_interval_from_presentation_feedback(presented.refresh_ns),
            );
        }
        let mut request = pacer.set_active(control.active.load(Ordering::SeqCst), now);
        let mut tick = None;
        if std::mem::take(&mut events.frame_done) {
            let (callback_tick, next) = pacer.on_callback(now);
            tick = callback_tick;
            request = next.or(request);
            if tick.is_some() && !hardware_logged {
                hardware_logged = true;
                tracing::info!(
                    interval_ms = pacer.interval().as_secs_f64() * 1000.0,
                    "viz_platform: Wayland frame callbacks drive VSync"
                );
            }
        }
        if let Some(timer_tick) = pacer.on_time(now) {
            tick = Some(timer_tick);
        }
        control.store_interval(pacer.interval());
        if let Some(tick) = tick {
            control
                .frame_callbacks
                .store(!pacer.is_software(), Ordering::SeqCst);
            if let Some(forward) = control.forward.get() {
                // Whether the GPU process takes them or not, the worker
                // goes on: it hears the compositor's releases of the GPU
                // process's buffers too.
                forward(tick);
            } else if let Err(TrySendError::Disconnected(_)) = tick_tx.try_send(tick) {
                break;
            }
        }
        if let Some(request) = request {
            shared.request_frame(request.with_feedback);
        }
        shared.flush();
        // `None`: events were queued since the dispatch above.
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let timeout = pacer
            .deadline()
            .map(|at| at.saturating_duration_since(Instant::now()));
        match wait_for_events(&guard, &control.wake, timeout) {
            Ok(true) => match guard.read() {
                Ok(_) => {}
                // Another thread of the process read them first.
                Err(WaylandError::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) => {
                    if !log_protocol_error(shared) {
                        tracing::warn!(
                            %err,
                            "viz_platform: Wayland connection failed; stopping VSync"
                        );
                    }
                    break;
                }
            },
            Ok(false) => drop(guard),
            Err(err) => {
                tracing::warn!(%err, "viz_platform: waiting on the Wayland socket failed");
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HZ60: Duration = Duration::from_micros(16_667);

    fn at(start: Instant, micros: u64) -> Instant {
        start + Duration::from_micros(micros)
    }

    #[test]
    fn activation_asks_for_one_callback_with_feedback() {
        let t0 = Instant::now();
        let mut pacer = CallbackPacer::new(HZ60);
        assert_eq!(pacer.deadline(), None, "idle: nothing to wake for");
        assert_eq!(pacer.on_time(at(t0, 1_000_000)), None);

        assert_eq!(
            pacer.set_active(true, t0),
            Some(FrameRequest {
                with_feedback: true
            })
        );
        // Told again, nothing more is asked for.
        assert_eq!(pacer.set_active(true, at(t0, 10)), None);
        assert_eq!(pacer.deadline(), Some(t0 + FRAME_CALLBACK_WATCHDOG));
    }

    #[test]
    fn each_callback_ticks_and_asks_for_the_next() {
        let t0 = Instant::now();
        let mut pacer = CallbackPacer::new(HZ60);
        pacer.set_active(true, t0);

        let t1 = at(t0, 5_000);
        let (tick, request) = pacer.on_callback(t1);
        assert_eq!(tick, Some(VSyncTick::new(t1, HZ60)));
        assert_eq!(
            request,
            Some(FrameRequest {
                with_feedback: false
            })
        );
        // The watchdog now counts from the new request.
        assert_eq!(pacer.deadline(), Some(t1 + FRAME_CALLBACK_WATCHDOG));
        assert_eq!(pacer.on_time(at(t1, 99_999)), None);
        assert!(!pacer.is_software());
    }

    #[test]
    fn feedback_is_asked_for_again_every_sixty_requests_and_on_activation() {
        let t0 = Instant::now();
        let mut pacer = CallbackPacer::new(HZ60);
        assert!(pacer.set_active(true, t0).unwrap().with_feedback);
        let mut with_feedback = Vec::new();
        for i in 1..=130u64 {
            let (_, request) = pacer.on_callback(at(t0, i * 16_667));
            if request.unwrap().with_feedback {
                with_feedback.push(i);
            }
        }
        // The activation's was the first; the 60th and 120th after it.
        assert_eq!(with_feedback, [60, 120]);

        // Idle and active again: the first request asks at once.
        pacer.set_active(false, at(t0, 3_000_000));
        let (tick, request) = pacer.on_callback(at(t0, 3_000_100));
        assert_eq!((tick, request), (None, None));
        assert!(
            pacer
                .set_active(true, at(t0, 4_000_000))
                .unwrap()
                .with_feedback
        );
    }

    #[test]
    fn a_callback_while_idle_neither_ticks_nor_asks_again() {
        let t0 = Instant::now();
        let mut pacer = CallbackPacer::new(HZ60);
        pacer.set_active(true, t0);
        pacer.set_active(false, at(t0, 1_000));
        assert_eq!(pacer.deadline(), None);
        assert_eq!(pacer.on_time(at(t0, 500_000)), None);

        assert_eq!(pacer.on_callback(at(t0, 2_000)), (None, None));
        // Nothing is on its way now: activation asks.
        assert!(pacer.set_active(true, at(t0, 3_000)).is_some());
    }

    #[test]
    fn reactivating_with_a_callback_on_its_way_asks_for_no_second() {
        let t0 = Instant::now();
        let mut pacer = CallbackPacer::new(HZ60);
        pacer.set_active(true, t0);
        pacer.set_active(false, at(t0, 1_000));
        assert_eq!(pacer.set_active(true, at(t0, 2_000)), None);
        // The one from before answers, and the cadence goes on.
        let (tick, request) = pacer.on_callback(at(t0, 3_000));
        assert!(tick.is_some());
        assert!(request.is_some());
    }

    #[test]
    fn an_unanswered_callback_is_stood_in_for_by_a_timer() {
        let t0 = Instant::now();
        let mut pacer = CallbackPacer::new(HZ60);
        pacer.set_active(true, t0);

        assert_eq!(pacer.on_time(at(t0, 99_999)), None);
        let t1 = at(t0, 100_000);
        assert_eq!(pacer.on_time(t1), Some(VSyncTick::new(t1, HZ60)));
        assert!(pacer.is_software());
        assert_eq!(pacer.deadline(), Some(t1 + HZ60));

        // One per interval from then on, none before its time.
        assert_eq!(pacer.on_time(at(t1, 16_666)), None);
        let t2 = at(t1, 16_667);
        assert_eq!(pacer.on_time(t2).map(|t| t.timestamp), Some(t2));
        assert_eq!(pacer.deadline(), Some(t2 + HZ60));
        // Woken late, it doesn't fire the ticks it missed.
        let late = at(t2, 100_000);
        assert_eq!(pacer.on_time(late).map(|t| t.timestamp), Some(late));
        assert_eq!(pacer.deadline(), Some(late + HZ60));
        assert_eq!(pacer.on_time(at(late, 1)), None);
    }

    #[test]
    fn callbacks_coming_again_end_the_timer() {
        let t0 = Instant::now();
        let mut pacer = CallbackPacer::new(HZ60);
        pacer.set_active(true, t0);
        pacer.on_time(at(t0, 100_000));
        assert!(pacer.is_software());

        let shown = at(t0, 250_000);
        let (tick, request) = pacer.on_callback(shown);
        assert_eq!(tick.map(|t| t.timestamp), Some(shown));
        assert!(request.is_some());
        assert!(!pacer.is_software());
        assert_eq!(pacer.deadline(), Some(shown + FRAME_CALLBACK_WATCHDOG));
        // The timer's schedule is gone with it.
        assert_eq!(pacer.on_time(at(shown, 20_000)), None);
        // The hidden time was no refresh interval.
        assert_eq!(pacer.interval(), HZ60);
    }

    #[test]
    fn going_idle_stops_the_timer_and_a_hidden_window_gets_it_back_at_once() {
        let t0 = Instant::now();
        let mut pacer = CallbackPacer::new(HZ60);
        pacer.set_active(true, t0);
        pacer.on_time(at(t0, 100_000));
        pacer.set_active(false, at(t0, 110_000));
        assert!(!pacer.is_software());
        assert_eq!(pacer.deadline(), None);
        assert_eq!(pacer.on_time(at(t0, 500_000)), None);

        // Still hidden: the callback from before is long overdue, so the
        // timer ticks without another watchdog's wait.
        let again = at(t0, 2_000_000);
        assert_eq!(pacer.set_active(true, again), None);
        assert_eq!(pacer.deadline(), Some(t0 + FRAME_CALLBACK_WATCHDOG));
        assert_eq!(pacer.on_time(again).map(|t| t.timestamp), Some(again));
    }

    #[test]
    fn the_interval_is_measured_between_callbacks_until_the_compositor_reports_it() {
        let t0 = Instant::now();
        let mut pacer = CallbackPacer::new(HZ60);
        pacer.set_active(true, t0);
        // 120 Hz callbacks pull the interval down, a quarter of the way each.
        pacer.on_callback(at(t0, 8_333));
        assert_eq!(pacer.interval(), HZ60, "one callback measures nothing");
        let (tick, _) = pacer.on_callback(at(t0, 16_666));
        let expected = smooth_measured_interval(HZ60, Duration::from_micros(8_333));
        assert_eq!(pacer.interval(), expected);
        assert!(expected < HZ60);
        assert_eq!(tick.unwrap().interval, expected);

        // Reported, it is taken as it is and measuring stops.
        let reported = Duration::from_nanos(6_944_444);
        pacer.on_presented(None, Some(reported));
        pacer.on_callback(at(t0, 25_000));
        pacer.on_callback(at(t0, 60_000));
        assert_eq!(pacer.interval(), reported);
        // Out of a display's range, it is clamped.
        pacer.on_presented(None, Some(Duration::from_secs(1)));
        assert_eq!(pacer.interval(), crate::MAX_HARDWARE_VSYNC_INTERVAL);
    }

    /// The compositor's callbacks come as unevenly as they like; the
    /// refreshes their ticks tell are whole intervals from the one it
    /// reported.
    #[test]
    fn a_callbacks_tick_has_the_outputs_last_refresh() {
        let t0 = Instant::now();
        let ten = Duration::from_millis(10);
        let mut pacer = CallbackPacer::new(HZ60);
        pacer.set_active(true, t0);
        let refresh = |pacer: &mut CallbackPacer, micros| {
            let (tick, _) = pacer.on_callback(at(t0, micros));
            let tick = tick.unwrap();
            assert_eq!(tick.timestamp, at(t0, micros));
            tick.refresh
        };
        // None is known.
        assert_eq!(refresh(&mut pacer, 1_000), at(t0, 1_000));
        pacer.on_presented(Some(at(t0, 5_000)), Some(ten));
        for (callback, last) in [
            (5_000, 5_000),
            (14_999, 5_000),
            (15_000, 15_000),
            (26_000, 25_000),
            (44_000, 35_000),
        ] {
            assert_eq!(refresh(&mut pacer, callback), at(t0, last), "{callback}");
        }

        // One may be reported before it comes.
        pacer.on_presented(Some(at(t0, 60_000)), Some(ten));
        for (callback, last) in [(49_000, 40_000), (59_000, 50_000), (60_000, 60_000)] {
            assert_eq!(refresh(&mut pacer, callback), at(t0, last), "{callback}");
        }

        // It is still known after idle time.
        pacer.set_active(false, at(t0, 70_000));
        pacer.on_callback(at(t0, 71_000));
        pacer.set_active(true, at(t0, 900_000));
        assert_eq!(refresh(&mut pacer, 908_000), at(t0, 900_000));

        // The timer that stands in for the callbacks has its own.
        let stood_in = at(t0, 1_009_000);
        assert_eq!(pacer.on_time(stood_in).unwrap().refresh, stood_in);

        // An output that doesn't refresh evenly, and a time of no refresh.
        pacer.on_presented(Some(at(t0, 1_020_000)), None);
        assert_eq!(refresh(&mut pacer, 1_028_000), at(t0, 1_028_000));
        assert_eq!(pacer.interval(), ten);
        pacer.on_presented(Some(at(t0, 1_030_000)), Some(ten));
        assert_eq!(refresh(&mut pacer, 1_038_000), at(t0, 1_030_000));
        pacer.on_presented(None, Some(ten));
        assert_eq!(refresh(&mut pacer, 1_048_000), at(t0, 1_048_000));
    }

    /// A time of the compositor's is as long ago, or to come, as its clock,
    /// which is ours, says; one a second away is another clock's.
    #[test]
    fn a_time_of_another_clock_is_none() {
        let now = Instant::now();
        let clock = Duration::from_secs(100);
        let ago = |ms| on_our_clock(clock - Duration::from_millis(ms), now, clock);
        assert_eq!(ago(0), Some(now));
        assert_eq!(ago(999), Some(now - Duration::from_millis(999)));
        assert_eq!(ago(1000), None);
        let ahead = |ms| on_our_clock(clock + Duration::from_millis(ms), now, clock);
        assert_eq!(ahead(1), Some(now + Duration::from_millis(1)));
        assert_eq!(ahead(1000), None);
    }

    #[test]
    fn the_gap_across_idle_is_not_measured() {
        let t0 = Instant::now();
        // The callback asked for before going idle comes while idle.
        let mut pacer = CallbackPacer::new(HZ60);
        pacer.set_active(true, t0);
        pacer.on_callback(at(t0, 1_000));
        pacer.set_active(false, at(t0, 2_000));
        pacer.on_callback(at(t0, 3_000));
        pacer.set_active(true, at(t0, 30_000));
        // 31 ms since the last one ticked, across the idle time.
        pacer.on_callback(at(t0, 32_000));
        assert_eq!(pacer.interval(), HZ60);

        // Or only once it is active again.
        let mut pacer = CallbackPacer::new(HZ60);
        pacer.set_active(true, t0);
        pacer.on_callback(at(t0, 1_000));
        pacer.set_active(false, at(t0, 2_000));
        assert_eq!(pacer.set_active(true, at(t0, 30_000)), None);
        pacer.on_callback(at(t0, 32_000));
        assert_eq!(pacer.interval(), HZ60);
        // From there on it is measured as ever.
        pacer.on_callback(at(t0, 40_333));
        assert!(pacer.interval() < HZ60);
    }

    #[test]
    fn control_clamps_the_interval_it_shares() {
        let control = Control {
            active: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            interval_ns: AtomicU64::new(0),
            frame_callbacks: AtomicBool::new(false),
            wake: eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).unwrap(),
            forward: OnceLock::new(),
        };
        assert_eq!(control.load_interval(), crate::MIN_VSYNC_INTERVAL);
        control.store_interval(Duration::from_nanos(8_333_333));
        assert_eq!(control.load_interval(), Duration::from_nanos(8_333_333));
        control.store_interval(Duration::from_secs(3));
        assert_eq!(control.load_interval(), crate::MAX_HARDWARE_VSYNC_INTERVAL);

        // Woken any number of times, one read empties it.
        control.wake();
        control.wake();
        let mut count = [0u8; 8];
        assert_eq!(rustix::io::read(&control.wake, &mut count), Ok(8));
        assert_eq!(u64::from_ne_bytes(count), 2);
        assert_eq!(
            rustix::io::read(&control.wake, &mut count),
            Err(Errno::AGAIN)
        );
    }
}
