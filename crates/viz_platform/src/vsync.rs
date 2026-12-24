//! Display VSync timing sources (`gfx::VSyncProvider` /
//! `viz::ExternalBeginFrameSource`).

use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;

/// Default 60 Hz refresh interval used by the software fallback timer.
pub const DEFAULT_VSYNC_INTERVAL: Duration = Duration::from_micros(16_667);

/// Lower bound on VSync interval (1000 Hz) so a malformed zero or near-zero
/// interval can never spin-loop the compositor thread.
pub const MIN_VSYNC_INTERVAL: Duration = Duration::from_millis(1);

/// Upper bound on reported or measured hardware VSync interval (20 Hz) so a
/// stalled or malformed OS display timing report cannot freeze animations or
/// surface activation deadlines.
pub const MAX_HARDWARE_VSYNC_INTERVAL: Duration = Duration::from_millis(50);

/// Clamps a reported or measured hardware refresh interval to a sane display
/// range (`[MIN_VSYNC_INTERVAL, MAX_HARDWARE_VSYNC_INTERVAL]`, 20 Hz..1000 Hz).
pub fn clamp_vsync_interval(interval: Duration) -> Duration {
    interval.clamp(MIN_VSYNC_INTERVAL, MAX_HARDWARE_VSYNC_INTERVAL)
}

/// Computes the display refresh interval from Windows `DWM_TIMING_INFO` fields
/// (`qpcRefreshPeriod` against `QueryPerformanceFrequency`, falling back to
/// `rateRefresh = rate_num / rate_den` Hz).
///
/// Returns `None` if neither source produces a finite positive period within
/// `[MIN_VSYNC_INTERVAL, MAX_HARDWARE_VSYNC_INTERVAL]`.
pub fn refresh_interval_from_dwm_timing(
    qpc_refresh_period: u64,
    qpc_frequency: u64,
    rate_num: u32,
    rate_den: u32,
) -> Option<Duration> {
    const NANOS_PER_SEC: u128 = 1_000_000_000;
    let in_range = |d: Duration| d >= MIN_VSYNC_INTERVAL && d <= MAX_HARDWARE_VSYNC_INTERVAL;

    if qpc_refresh_period > 0 && qpc_frequency > 0 {
        let nanos = u128::from(qpc_refresh_period)
            .checked_mul(NANOS_PER_SEC)
            .and_then(|n| n.checked_div(u128::from(qpc_frequency)))
            .and_then(|n| u64::try_from(n).ok());
        if let Some(nanos) = nanos {
            let candidate = Duration::from_nanos(nanos);
            if in_range(candidate) {
                return Some(candidate);
            }
        }
    }

    if rate_num > 0 && rate_den > 0 {
        let nanos = u128::from(rate_den)
            .checked_mul(NANOS_PER_SEC)
            .and_then(|n| n.checked_div(u128::from(rate_num)))
            .and_then(|n| u64::try_from(n).ok());
        if let Some(nanos) = nanos {
            let candidate = Duration::from_nanos(nanos);
            if in_range(candidate) {
                return Some(candidate);
            }
        }
    }

    None
}

/// Computes the display refresh interval from a nominal refresh rate in Hz
/// (e.g. macOS `NSScreen.maximumFramesPerSecond`).
///
/// Returns `None` if `hz` is non-finite, non-positive, or yields an interval
/// outside `[MIN_VSYNC_INTERVAL, MAX_HARDWARE_VSYNC_INTERVAL]`.
pub fn refresh_interval_from_hz(hz: f64) -> Option<Duration> {
    if !hz.is_finite() || hz <= 0.0 {
        return None;
    }
    let secs = 1.0 / hz;
    if !secs.is_finite() || secs <= 0.0 {
        return None;
    }
    let candidate = Duration::try_from_secs_f64(secs).ok()?;
    (candidate >= MIN_VSYNC_INTERVAL && candidate <= MAX_HARDWARE_VSYNC_INTERVAL)
        .then_some(candidate)
}

/// Computes the display refresh interval from macOS `CADisplayLink` timing
/// fields (`targetTimestamp - timestamp` for variable-refresh-rate ProMotion
/// accuracy, falling back to `duration` when the delta is absent or outside
/// the sane display range).
///
/// Returns `None` if neither yields a finite positive period within
/// `[MIN_VSYNC_INTERVAL, MAX_HARDWARE_VSYNC_INTERVAL]`.
pub fn refresh_interval_from_display_link_timestamps(
    timestamp_secs: f64,
    target_timestamp_secs: f64,
    duration_secs: f64,
) -> Option<Duration> {
    let valid_secs = |secs: f64| -> Option<Duration> {
        if !secs.is_finite() || secs <= 0.0 {
            return None;
        }
        let candidate = Duration::try_from_secs_f64(secs).ok()?;
        (candidate >= MIN_VSYNC_INTERVAL && candidate <= MAX_HARDWARE_VSYNC_INTERVAL)
            .then_some(candidate)
    };

    if timestamp_secs.is_finite()
        && target_timestamp_secs.is_finite()
        && let Some(delta) = valid_secs(target_timestamp_secs - timestamp_secs)
    {
        return Some(delta);
    }

    valid_secs(duration_secs)
}

/// Computes the display refresh interval from a Wayland
/// `wp_presentation_feedback.presented` event's `refresh` field (nanoseconds
/// until the output's next refresh; zero when the compositor cannot tell).
///
/// Returns `None` outside `[MIN_VSYNC_INTERVAL, MAX_HARDWARE_VSYNC_INTERVAL]`.
pub fn refresh_interval_from_presentation_feedback(refresh_ns: u32) -> Option<Duration> {
    let candidate = Duration::from_nanos(u64::from(refresh_ns));
    (candidate >= MIN_VSYNC_INTERVAL && candidate <= MAX_HARDWARE_VSYNC_INTERVAL)
        .then_some(candidate)
}

/// Exponentially smooths a measured inter-tick duration (`(previous * 3 + sample) / 4`),
/// ignoring out-of-range spikes (such as idle gaps or system sleep).
pub fn smooth_measured_interval(previous: Duration, sample: Duration) -> Duration {
    if sample < MIN_VSYNC_INTERVAL || sample > MAX_HARDWARE_VSYNC_INTERVAL {
        return clamp_vsync_interval(previous);
    }
    let prev_ns = clamp_vsync_interval(previous).as_nanos();
    let sample_ns = sample.as_nanos();
    let blended = prev_ns
        .saturating_mul(3)
        .saturating_add(sample_ns)
        .checked_div(4)
        .and_then(|n| u64::try_from(n).ok())
        .map_or(DEFAULT_VSYNC_INTERVAL, Duration::from_nanos);
    clamp_vsync_interval(blended)
}

/// A single VSync pulse emitted by a hardware display clock or software timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VSyncTick {
    /// When it came: there is about an `interval` from here to draw in.
    pub timestamp: Instant,
    /// The display's last refresh before it, which is what is as even as
    /// the display: a Wayland compositor's callback comes as long after as
    /// it likes, each time anew. `timestamp` where nothing else is known.
    pub refresh: Instant,
    pub interval: Duration,
}

impl VSyncTick {
    /// One that comes as evenly as the display refreshes.
    pub const fn new(timestamp: Instant, interval: Duration) -> Self {
        Self {
            timestamp,
            refresh: timestamp,
            interval,
        }
    }

    /// Nominal refresh interval in milliseconds for `BeginFrameArgs`.
    pub fn interval_ms(self) -> f64 {
        self.interval.as_secs_f64() * 1000.0
    }
}

/// `instant + by`, where `instant` is near now and `by` is a refresh interval.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "an instant near now plus a display refresh interval (<= 1s) stays within any monotonic clock's range"
)]
pub(crate) fn after(instant: Instant, by: Duration) -> Instant {
    instant + by
}

/// Advances a periodic schedule (`scheduled`) by `interval` without compounding
/// timer overshoots (e.g. Windows' 15.625 ms default timer tick rounding a
/// 16.667 ms wait up to 31.25 ms, which would otherwise lock a 60 Hz cadence
/// to 32 Hz). If the schedule fell more than one interval behind `now` (such as
/// after an idle period), snaps forward to `now + interval` so no catch-up
/// burst fires.
pub fn advance_interval(scheduled: Instant, now: Instant, interval: Duration) -> Instant {
    let next = after(scheduled, interval);
    if next > now {
        next
    } else {
        after(now, interval)
    }
}

/// Source of VSync ticks driving `VizCompositorThread`.
///
/// Supports two delivery mechanisms without forcing an extra timer thread for
/// software/headless fallback:
/// - **Timer-driven** (`external_receiver().is_none()`): `VizCompositorThread`
///   waits until [`Self::next_tick_at`] and consumes ticks via [`Self::poll_tick`].
/// - **Event-driven** (`external_receiver().is_some()`): hardware display sync
///   (Windows Compositor Clock, macOS DisplayLink, Linux Wayland frame
///   callbacks) pushes [`VSyncTick`]s on a channel multiplexed alongside
///   `VizMsg` and `CrGpuMain` acks.
pub trait VSyncSource: Send {
    /// Enables or disables VSync delivery. Implementations should stop
    /// hardware callbacks or timers while inactive (`active == false`) so idle
    /// windows consume zero background power.
    fn set_active(&mut self, active: bool);

    /// Whether VSync delivery is currently enabled.
    fn is_active(&self) -> bool;

    /// Current nominal refresh interval (e.g. 16.667 ms at 60 Hz, 8.333 ms at
    /// 120 Hz).
    fn interval(&self) -> Duration;

    /// Channel delivering push-driven [`VSyncTick`]s for external hardware
    /// sources, or `None` for timer-driven sources.
    fn external_receiver(&self) -> Option<&Receiver<VSyncTick>> {
        None
    }

    /// Next scheduled tick instant for timer-driven sources while active.
    fn next_tick_at(&self) -> Option<Instant> {
        None
    }

    /// Consumes a due tick at `now` for timer-driven sources and advances the
    /// schedule.
    fn poll_tick(&mut self, _now: Instant) -> Option<VSyncTick> {
        None
    }

    /// Has every tick from now on go to `to` instead of
    /// [`Self::external_receiver`], from the thread the source ticks on:
    /// for a display whose ticks Viz in a GPU process takes, the source
    /// staying in the browser's process with the display. False if it
    /// can't: a timer-driven source ticks only as Viz polls it.
    fn forward_ticks(&mut self, _to: ForwardTicks) -> bool {
        false
    }
}

/// Where a source's ticks go instead of its receiver
/// ([`VSyncSource::forward_ticks`]), called on the thread the source ticks
/// on: whether they are still taken, false once what they went to has
/// gone.
pub type ForwardTicks = Box<dyn Fn(VSyncTick) -> bool + Send + Sync>;

/// A display's VSync whose ticks come from another process: Viz's in a GPU
/// process, where the browser has the display and forwards its ticks
/// (Chromium's `ExternalBeginFrameSource`). Turning it on or off is
/// telling that process so, only when it changes: as Viz starts and stops
/// needing `BeginFrame`s, not each frame.
pub struct ForwardedVSyncSource {
    ticks: Receiver<VSyncTick>,
    active: bool,
    tell: Box<dyn FnMut(bool) + Send>,
}

impl ForwardedVSyncSource {
    /// Ticks as they come by `ticks`, which `tell` starts and stops: it is
    /// told whether they are wanted.
    pub fn new(ticks: Receiver<VSyncTick>, tell: Box<dyn FnMut(bool) + Send>) -> Self {
        Self {
            ticks,
            active: false,
            tell,
        }
    }
}

impl VSyncSource for ForwardedVSyncSource {
    fn set_active(&mut self, active: bool) {
        if active != self.active {
            self.active = active;
            (self.tell)(active);
        }
    }

    fn is_active(&self) -> bool {
        self.active
    }

    /// A 60 Hz display's: each tick brings its own.
    fn interval(&self) -> Duration {
        DEFAULT_VSYNC_INTERVAL
    }

    fn external_receiver(&self) -> Option<&Receiver<VSyncTick>> {
        Some(&self.ticks)
    }
}

/// Drift-free fixed-interval software VSync source used for headless runs,
/// tests, and fallback when hardware VSync cannot start.
pub struct SoftwareVSyncSource {
    interval: Duration,
    active: bool,
    /// Next tick instant while active; `None` while inactive so idle windows
    /// do not wake the thread.
    next_tick: Option<Instant>,
    /// Last scheduled deadline kept across idle deactivation so briefly
    /// toggling `set_active(false) -> set_active(true)` within the same frame
    /// interval does not double-fire.
    last_scheduled: Option<Instant>,
}

impl SoftwareVSyncSource {
    /// Creates a software VSync source ticking every `interval` (clamped to at
    /// least [`MIN_VSYNC_INTERVAL`]).
    pub fn new(interval: Duration) -> Self {
        Self {
            interval: interval.max(MIN_VSYNC_INTERVAL),
            active: false,
            next_tick: None,
            last_scheduled: None,
        }
    }

    /// Creates a 60 Hz (`16.667 ms`) software VSync source.
    pub fn default_60hz() -> Self {
        Self::new(DEFAULT_VSYNC_INTERVAL)
    }

    /// Deterministic counterpart to [`VSyncSource::set_active`] taking an
    /// explicit `now` timestamp for unit tests.
    pub fn set_active_at(&mut self, active: bool, now: Instant) {
        if active == self.active {
            return;
        }
        self.active = active;
        if active {
            // Wake immediately after idle, while preserving an in-progress
            // frame cadence if reactivated before the previous deadline passed.
            self.next_tick = Some(match self.last_scheduled {
                Some(prev) if prev > now => prev,
                _ => now,
            });
        } else {
            self.next_tick = None;
        }
    }
}

impl Default for SoftwareVSyncSource {
    fn default() -> Self {
        Self::default_60hz()
    }
}

impl VSyncSource for SoftwareVSyncSource {
    fn set_active(&mut self, active: bool) {
        self.set_active_at(active, Instant::now());
    }

    fn is_active(&self) -> bool {
        self.active
    }

    fn interval(&self) -> Duration {
        self.interval
    }

    fn next_tick_at(&self) -> Option<Instant> {
        self.active.then_some(self.next_tick).flatten()
    }

    fn poll_tick(&mut self, now: Instant) -> Option<VSyncTick> {
        if !self.active {
            return None;
        }
        let scheduled = self.next_tick?;
        if now < scheduled {
            return None;
        }
        let next = advance_interval(scheduled, now, self.interval);
        self.next_tick = Some(next);
        self.last_scheduled = Some(next);
        // When it was due, not when the thread came to it: what is timed by
        // the ticks is as even as they are.
        let due = next.checked_sub(self.interval).unwrap_or(now);
        Some(VSyncTick::new(due, self.interval))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Viz in a GPU process starts and stops the display's ticks by telling
    /// the browser, once each time it changes, and takes them as they come.
    #[test]
    fn a_forwarded_source_tells_only_a_change_and_gives_the_ticks_it_is_sent() {
        let (sent, ticks) = crossbeam_channel::unbounded();
        let (told, heard) = crossbeam_channel::unbounded();
        let mut src = ForwardedVSyncSource::new(ticks, Box::new(move |on| told.send(on).unwrap()));
        assert!(!src.is_active());
        src.set_active(false);
        src.set_active(true);
        src.set_active(true);
        assert!(src.is_active());
        src.set_active(false);
        assert_eq!(heard.try_iter().collect::<Vec<_>>(), [true, false]);

        let tick = VSyncTick::new(Instant::now(), Duration::from_micros(8_333));
        sent.send(tick).unwrap();
        let rx = src.external_receiver().expect("ticks come by a receiver");
        assert_eq!(rx.try_recv(), Ok(tick));
        assert_eq!(src.next_tick_at(), None);
    }

    /// A timer Viz polls has no thread of its own to forward from.
    #[test]
    fn a_software_source_forwards_nothing() {
        let mut src = SoftwareVSyncSource::default_60hz();
        assert!(!src.forward_ticks(Box::new(|_| true)));
    }

    #[test]
    fn advance_interval_absorbs_overshoot_without_drifting_or_bursting() {
        let t0 = Instant::now();
        let interval = DEFAULT_VSYNC_INTERVAL;

        // Exact firing: advances by one interval.
        assert_eq!(advance_interval(t0, t0, interval), t0 + interval);

        // Overshot by 14.5 ms (e.g. Windows 15.625 ms timer tick): stays on
        // the original cadence rather than shifting forward by 14.5 ms.
        let overshot = t0 + Duration::from_micros(14_500);
        assert_eq!(advance_interval(t0, overshot, interval), t0 + interval);

        // Fell more than a full interval behind (idle / stalled): snaps to
        // `now + interval` instead of firing catch-up bursts.
        let stalled = t0 + interval + Duration::from_millis(5);
        assert_eq!(advance_interval(t0, stalled, interval), stalled + interval);
    }

    #[test]
    fn software_vsync_starts_inactive_fires_immediately_on_activate_and_stops_when_idle() {
        let t0 = Instant::now();
        let mut src = SoftwareVSyncSource::default_60hz();
        assert!(!src.is_active());
        assert_eq!(src.next_tick_at(), None);
        assert_eq!(src.poll_tick(t0), None);

        // Activating from idle fires immediately at `t0`.
        src.set_active_at(true, t0);
        assert!(src.is_active());
        assert_eq!(src.next_tick_at(), Some(t0));
        let tick = src.poll_tick(t0).expect("due immediately");
        assert_eq!(tick.timestamp, t0);
        assert_eq!(tick.interval, DEFAULT_VSYNC_INTERVAL);
        assert!((tick.interval_ms() - 16.667).abs() < 0.001);

        // Before the next deadline, poll returns None.
        let mid = t0 + Duration::from_millis(8);
        assert_eq!(src.poll_tick(mid), None);
        assert_eq!(src.next_tick_at(), Some(t0 + DEFAULT_VSYNC_INTERVAL));

        // Deactivating clears next_tick_at so idle threads sleep cleanly.
        src.set_active_at(false, mid);
        assert!(!src.is_active());
        assert_eq!(src.next_tick_at(), None);
        assert_eq!(src.poll_tick(t0 + DEFAULT_VSYNC_INTERVAL), None);

        // Re-activating within the same frame interval preserves the existing
        // cadence instead of firing twice inside 16.667 ms.
        let soon = t0 + Duration::from_millis(10);
        src.set_active_at(true, soon);
        assert_eq!(src.next_tick_at(), Some(t0 + DEFAULT_VSYNC_INTERVAL));
        assert_eq!(src.poll_tick(soon), None);

        // Re-activating after the previous deadline passed fires immediately.
        src.set_active_at(false, soon);
        let later = t0 + Duration::from_millis(50);
        src.set_active_at(true, later);
        assert_eq!(src.next_tick_at(), Some(later));
        assert!(src.poll_tick(later).is_some());
    }

    /// A tick polled late is of when it was due, so that the next is an
    /// interval from it; one more than an interval late starts anew.
    #[test]
    fn a_software_tick_polled_late_is_of_when_it_was_due() {
        let t0 = Instant::now();
        let mut src = SoftwareVSyncSource::default_60hz();
        src.set_active_at(true, t0);
        let mut polled = |at: Instant| src.poll_tick(at).map(|tick| tick.timestamp);
        assert_eq!(polled(t0 + Duration::from_millis(3)), Some(t0));
        let second = t0 + DEFAULT_VSYNC_INTERVAL;
        assert_eq!(polled(second + Duration::from_millis(5)), Some(second));
        let stalled = second + DEFAULT_VSYNC_INTERVAL * 3;
        assert_eq!(polled(stalled), Some(stalled));
    }

    #[test]
    fn software_vsync_clamps_zero_interval_to_minimum() {
        let src = SoftwareVSyncSource::new(Duration::ZERO);
        assert_eq!(src.interval(), MIN_VSYNC_INTERVAL);
    }

    #[test]
    fn refresh_interval_from_dwm_timing_uses_qpc_period_and_rate_fallback() {
        // 10 MHz QPC clock, 60 Hz display -> qpcRefreshPeriod = 166_666.
        let hz60 = refresh_interval_from_dwm_timing(166_666, 10_000_000, 60, 1).unwrap();
        assert_eq!(hz60, Duration::from_nanos(16_666_600));

        // 10 MHz QPC clock, 120 Hz display -> qpcRefreshPeriod = 83_333.
        let hz120 = refresh_interval_from_dwm_timing(83_333, 10_000_000, 120, 1).unwrap();
        assert_eq!(hz120, Duration::from_nanos(8_333_300));

        // 10 MHz QPC clock, 240 Hz display -> qpcRefreshPeriod = 41_666.
        let hz240 = refresh_interval_from_dwm_timing(41_666, 10_000_000, 240, 1).unwrap();
        assert_eq!(hz240, Duration::from_nanos(4_166_600));

        // Missing QPC period falls back to rateRefresh (59.94 Hz = 60000/1001).
        let ntsc = refresh_interval_from_dwm_timing(0, 10_000_000, 60_000, 1001).unwrap();
        assert_eq!(ntsc, Duration::from_nanos(16_683_333));

        // Out-of-range QPC period (> 50 ms) falls through to valid rateRefresh (144 Hz).
        let fallback = refresh_interval_from_dwm_timing(10_000_000, 10_000_000, 144, 1).unwrap();
        assert_eq!(fallback, Duration::from_nanos(6_944_444));

        // Out-of-range QPC period (< 1 ms) and zero rateRefresh -> None.
        assert_eq!(
            refresh_interval_from_dwm_timing(100, 10_000_000, 0, 1),
            None
        );
        assert_eq!(refresh_interval_from_dwm_timing(0, 0, 0, 0), None);
        // Bogus ultra-slow rateRefresh (10 Hz = 100 ms > 50 ms) -> None.
        assert_eq!(refresh_interval_from_dwm_timing(0, 0, 10, 1), None);
        // Bogus ultra-fast rateRefresh (2000 Hz = 0.5 ms < 1 ms) -> None.
        assert_eq!(refresh_interval_from_dwm_timing(0, 0, 2000, 1), None);
    }

    #[test]
    fn smooth_measured_interval_tracks_valid_samples_and_ignores_spikes() {
        let base = Duration::from_millis(16);
        // Valid 8 ms sample moves 25% toward 8 ms -> 14 ms.
        assert_eq!(
            smooth_measured_interval(base, Duration::from_millis(8)),
            Duration::from_millis(14)
        );
        // Idle spike (200 ms) is ignored.
        assert_eq!(
            smooth_measured_interval(base, Duration::from_millis(200)),
            base
        );
        // Sub-millisecond jitter spike (200 us) is ignored.
        assert_eq!(
            smooth_measured_interval(base, Duration::from_micros(200)),
            base
        );
        // Clamps out-of-range previous values as well.
        assert_eq!(
            smooth_measured_interval(Duration::ZERO, Duration::from_millis(200)),
            MIN_VSYNC_INTERVAL
        );
        assert_eq!(
            smooth_measured_interval(Duration::from_secs(1), Duration::from_millis(200)),
            MAX_HARDWARE_VSYNC_INTERVAL
        );
    }

    #[test]
    fn refresh_interval_from_presentation_feedback_takes_display_rates_only() {
        assert_eq!(
            refresh_interval_from_presentation_feedback(16_667_080),
            Some(Duration::from_nanos(16_667_080))
        );
        assert_eq!(
            refresh_interval_from_presentation_feedback(6_944_444),
            Some(Duration::from_nanos(6_944_444))
        );
        // The bounds themselves are display rates (1000 Hz and 20 Hz).
        assert_eq!(
            refresh_interval_from_presentation_feedback(1_000_000),
            Some(MIN_VSYNC_INTERVAL)
        );
        assert_eq!(
            refresh_interval_from_presentation_feedback(50_000_000),
            Some(MAX_HARDWARE_VSYNC_INTERVAL)
        );
        // Zero is "can't tell"; the rest no display's.
        assert_eq!(refresh_interval_from_presentation_feedback(0), None);
        assert_eq!(refresh_interval_from_presentation_feedback(999_999), None);
        assert_eq!(
            refresh_interval_from_presentation_feedback(50_000_001),
            None
        );
        assert_eq!(refresh_interval_from_presentation_feedback(u32::MAX), None);
    }

    #[test]
    fn refresh_interval_from_hz_accepts_display_rates_and_rejects_invalid_values() {
        let hz60 = refresh_interval_from_hz(60.0).unwrap();
        assert!((hz60.as_secs_f64() * 1000.0 - 16.666_667).abs() < 0.01);

        let hz120 = refresh_interval_from_hz(120.0).unwrap();
        assert!((hz120.as_secs_f64() * 1000.0 - 8.333_333).abs() < 0.01);

        let hz144 = refresh_interval_from_hz(144.0).unwrap();
        assert!((hz144.as_secs_f64() * 1000.0 - 6.944_444).abs() < 0.01);

        assert_eq!(refresh_interval_from_hz(0.0), None);
        assert_eq!(refresh_interval_from_hz(-60.0), None);
        assert_eq!(refresh_interval_from_hz(f64::NAN), None);
        assert_eq!(refresh_interval_from_hz(f64::INFINITY), None);
        // Below 20 Hz (> 50 ms) and above 1000 Hz (< 1 ms) are rejected.
        assert_eq!(refresh_interval_from_hz(10.0), None);
        assert_eq!(refresh_interval_from_hz(2000.0), None);
    }

    #[test]
    fn refresh_interval_from_display_link_timestamps_prefers_delta_then_duration() {
        // ProMotion 120 Hz: targetTimestamp - timestamp = 8.333 ms overrides nominal duration.
        let pm120 =
            refresh_interval_from_display_link_timestamps(100.0, 100.0 + 1.0 / 120.0, 1.0 / 60.0)
                .unwrap();
        assert!((pm120.as_secs_f64() * 1000.0 - 8.333_333).abs() < 0.01);

        // 144 Hz external display: targetTimestamp - timestamp = 6.944 ms.
        let hz144 =
            refresh_interval_from_display_link_timestamps(50.0, 50.0 + 1.0 / 144.0, 1.0 / 144.0)
                .unwrap();
        assert!((hz144.as_secs_f64() * 1000.0 - 6.944_444).abs() < 0.01);

        // Out-of-range delta (e.g. target == timestamp on first tick) falls back to duration.
        let fallback =
            refresh_interval_from_display_link_timestamps(10.0, 10.0, 1.0 / 60.0).unwrap();
        assert!((fallback.as_secs_f64() * 1000.0 - 16.666_667).abs() < 0.01);

        // Huge delta (200 ms > 50 ms) falls back to valid duration (80 Hz ProMotion step).
        let clamped_fallback =
            refresh_interval_from_display_link_timestamps(10.0, 10.2, 1.0 / 80.0).unwrap();
        assert!((clamped_fallback.as_secs_f64() * 1000.0 - 12.5).abs() < 0.01);

        // Both delta and duration invalid / out of range -> None.
        assert_eq!(
            refresh_interval_from_display_link_timestamps(10.0, 9.0, 0.0),
            None
        );
        assert_eq!(
            refresh_interval_from_display_link_timestamps(f64::NAN, 10.0, 0.2),
            None
        );
        assert_eq!(
            refresh_interval_from_display_link_timestamps(10.0, 10.0001, 0.0001),
            None
        );
    }
}
