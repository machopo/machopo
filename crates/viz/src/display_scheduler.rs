//! Minimal `viz::DisplayScheduler`: bounds in-flight GPU swaps, coordinates
//! when `VizCompositorThread` activates its [`viz_platform::VSyncSource`], and
//! when the next picture is drawn of a video, or of a canvas that is drawn
//! past its page.

use std::time::{Duration, Instant};

use viz_platform::VSyncTick;

/// Default maximum number of swaps in flight on `CrGpuMain` (`1`, matching
/// Chromium desktop `DisplayScheduler`'s default `max_frames_pending = 1` so
/// interactive resizes and scrolls never queue stale intermediate frames).
pub const DEFAULT_MAX_PENDING_SWAPS: usize = 1;

/// Tracks in-flight presentation swaps between `VizCompositorThread` and
/// `CrGpuMain` (`viz::DisplayScheduler`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayScheduler {
    max_pending_swaps: usize,
    pending_swaps: usize,
    /// A video on the screen, or a canvas that WebGL draws on past its page,
    /// has another picture to show, which waits till
    /// then at the latest for the frames its clients are making
    /// ([`Self::pictures_changed`]).
    pictures_by: Option<Instant>,
}

impl DisplayScheduler {
    /// Creates a scheduler with [`DEFAULT_MAX_PENDING_SWAPS`].
    pub const fn new() -> Self {
        Self {
            max_pending_swaps: DEFAULT_MAX_PENDING_SWAPS,
            pending_swaps: 0,
            pictures_by: None,
        }
    }

    /// Creates a scheduler allowing at most `max_pending_swaps` swaps in
    /// flight simultaneously (clamped to at least `1`).
    pub fn with_max_pending_swaps(max_pending_swaps: usize) -> Self {
        Self {
            max_pending_swaps: max_pending_swaps.max(1),
            pending_swaps: 0,
            pictures_by: None,
        }
    }

    /// Maximum number of swaps permitted in flight on `CrGpuMain`.
    pub const fn max_pending_swaps(&self) -> usize {
        self.max_pending_swaps
    }

    /// Number of swaps currently executing on `CrGpuMain`.
    pub const fn pending_swaps(&self) -> usize {
        self.pending_swaps
    }

    /// Whether `CrGpuMain` has capacity to accept another draw right now.
    pub const fn can_draw(&self) -> bool {
        self.pending_swaps < self.max_pending_swaps
    }

    /// Whether `VizCompositorThread` should aggregate and dispatch a draw now.
    pub const fn should_draw(&self, display_needs_draw: bool) -> bool {
        display_needs_draw && self.can_draw()
    }

    /// At `tick`: whether a video on the screen, or a canvas that is drawn
    /// past its page, shows another picture at
    /// the refresh to come (`changed`), and whether clients were asked for
    /// a frame at it (`asked`). Theirs, if they make one in time, is drawn
    /// with the picture, once, not each on its own: two swaps for one
    /// refresh, and the clients would wait for the second. Chromium's
    /// display waits for its surfaces the same way, till a third of the
    /// interval is left to draw in
    /// (`BeginFrameArgs::DefaultEstimatedDisplayDrawTime`).
    pub fn pictures_changed(&mut self, tick: VSyncTick, changed: bool, asked: bool) {
        self.pictures_by = changed.then(|| {
            let wait = if asked {
                let draw = tick.interval.checked_div(3).unwrap_or(Duration::ZERO);
                tick.interval.saturating_sub(draw)
            } else {
                Duration::ZERO
            };
            let by = tick.timestamp.checked_add(wait).unwrap_or(tick.timestamp);
            // One that waited for a swap has waited enough.
            self.pictures_by.map_or(by, |before| before.min(by))
        });
    }

    /// Whether to draw for those pictures now: no client is still
    /// making the frame it was asked for (`drawing`), or it is time.
    pub fn should_draw_pictures(&self, now: Instant, drawing: bool) -> bool {
        self.can_draw() && self.pictures_by.is_some_and(|by| !drawing || now >= by)
    }

    /// When to draw for those pictures at the latest, if there are any
    /// and a draw can start.
    pub fn draw_pictures_by(&self) -> Option<Instant> {
        self.pictures_by.filter(|_| self.can_draw())
    }

    /// The display is drawn, or had nothing to draw: each of them with the
    /// picture it has now.
    pub fn did_draw_pictures(&mut self) {
        self.pictures_by = None;
    }

    /// Whether `VizCompositorThread` should issue a new `BeginFrame` on the
    /// current VSync tick.
    ///
    /// Allows 1-frame CPU/GPU pipelining while a swap is in flight
    /// (`!can_draw() && !display_needs_draw`) and keeps issuing `BeginFrame`
    /// when surfaces are waiting on activation dependencies
    /// (`has_pending_surfaces`), but applies backpressure once an undrawn
    /// frame is already queued behind an in-flight GPU swap so a slow GPU
    /// (e.g. WARP) cannot build up an unbounded backlog of `CreateSharedImage`
    /// and `FlushSharedImages` commands.
    pub const fn should_issue_begin_frame(
        &self,
        display_needs_draw: bool,
        has_pending_surfaces: bool,
    ) -> bool {
        self.can_draw() || !display_needs_draw || has_pending_surfaces
    }

    /// Records that one aggregated frame has been dispatched to `CrGpuMain`.
    pub fn on_swap_submitted(&mut self) {
        self.pending_swaps = self.pending_swaps.saturating_add(1);
    }

    /// Records that `CrGpuMain` finished presenting a frame (`SwapAck`).
    pub fn on_swap_ack(&mut self) {
        self.pending_swaps = self.pending_swaps.saturating_sub(1);
    }

    /// Whether the display's `VSyncSource` should stay active.
    ///
    /// Keeps hardware VSync running steadily whenever any client still has
    /// `SetNeedsBeginFrame(true)` (avoiding per-frame start/stop churn while a
    /// client renders), any surface is waiting on an activation deadline, or
    /// something on the screen has another picture to come, and disables it
    /// completely when idle.
    pub const fn wants_vsync(
        &self,
        has_clients_needing_begin_frame: bool,
        has_pending_surfaces: bool,
        awaits_picture: bool,
    ) -> bool {
        has_clients_needing_begin_frame || has_pending_surfaces || awaits_picture
    }
}

impl Default for DisplayScheduler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_scheduler_allows_one_in_flight_swap_and_coalesces_until_ack() {
        let mut scheduler = DisplayScheduler::new();
        assert_eq!(scheduler.max_pending_swaps(), 1);
        assert_eq!(scheduler.pending_swaps(), 0);
        assert!(scheduler.can_draw());
        assert!(!scheduler.should_draw(false));
        assert!(scheduler.should_draw(true));

        scheduler.on_swap_submitted();
        assert_eq!(scheduler.pending_swaps(), 1);
        assert!(!scheduler.can_draw());
        assert!(!scheduler.should_draw(true));

        scheduler.on_swap_ack();
        assert_eq!(scheduler.pending_swaps(), 0);
        assert!(scheduler.can_draw());
        assert!(scheduler.should_draw(true));

        // Extra ack saturates cleanly at 0.
        scheduler.on_swap_ack();
        assert_eq!(scheduler.pending_swaps(), 0);
    }

    #[test]
    fn custom_max_pending_swaps_clamps_zero_and_honors_cap() {
        let zero = DisplayScheduler::with_max_pending_swaps(0);
        assert_eq!(zero.max_pending_swaps(), 1);
        assert!(zero.can_draw());

        let mut two = DisplayScheduler::with_max_pending_swaps(2);
        assert!(two.can_draw());
        two.on_swap_submitted();
        assert!(two.can_draw());
        two.on_swap_submitted();
        assert!(!two.can_draw());
        two.on_swap_ack();
        assert!(two.can_draw());
    }

    #[test]
    fn wants_vsync_tracks_clients_and_pending_surfaces() {
        let scheduler = DisplayScheduler::new();
        assert!(!scheduler.wants_vsync(false, false, false));
        assert!(scheduler.wants_vsync(true, false, false));
        assert!(scheduler.wants_vsync(false, true, false));
        assert!(scheduler.wants_vsync(false, false, true));
        assert!(scheduler.wants_vsync(true, true, true));
    }

    #[test]
    fn should_issue_begin_frame_throttles_when_undrawn_frame_is_behind_pending_swap() {
        let mut scheduler = DisplayScheduler::new();
        // Idle GPU: always allows BeginFrame.
        assert!(scheduler.should_issue_begin_frame(false, false));
        assert!(scheduler.should_issue_begin_frame(true, false));

        // One swap in flight: allow 1 pipelined frame while nothing else is waiting.
        scheduler.on_swap_submitted();
        assert!(scheduler.should_issue_begin_frame(false, false));
        // Once a newer frame is already queued undrawn behind the in-flight swap,
        // throttle BeginFrame so slow GPUs cannot accumulate an unbounded backlog.
        assert!(!scheduler.should_issue_begin_frame(true, false));
        // Still allow BeginFrame when a surface is waiting on activation dependencies.
        assert!(scheduler.should_issue_begin_frame(true, true));

        // SwapAck lifts backpressure immediately.
        scheduler.on_swap_ack();
        assert!(scheduler.should_issue_begin_frame(true, false));
    }

    /// A video's next picture is drawn at once if no client was asked for
    /// a frame, and else with theirs, when they have answered or two
    /// thirds of the interval have gone; never while a swap is in flight.
    #[test]
    fn a_videos_picture_waits_for_the_clients_frames_but_not_past_its_time() {
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        // A tick's time is what counts, not the refresh before it.
        let tick = |timestamp| VSyncTick {
            refresh: timestamp - Duration::from_millis(4),
            ..VSyncTick::new(timestamp, Duration::from_millis(9))
        };
        let mut scheduler = DisplayScheduler::new();
        assert!(!scheduler.should_draw_pictures(start, false));
        assert_eq!(scheduler.draw_pictures_by(), None);

        // Nobody asked, or none that is still making its frame.
        scheduler.pictures_changed(tick(start), true, false);
        assert_eq!(scheduler.draw_pictures_by(), Some(start));
        assert!(scheduler.should_draw_pictures(start, true));
        scheduler.did_draw_pictures();
        assert!(!scheduler.should_draw_pictures(start, false));
        scheduler.pictures_changed(tick(start), true, true);
        assert!(!scheduler.should_draw_pictures(start, true));
        assert!(scheduler.should_draw_pictures(start, false));
        assert_eq!(scheduler.draw_pictures_by(), Some(ms(6)));
        assert!(!scheduler.should_draw_pictures(ms(5), true));
        assert!(scheduler.should_draw_pictures(ms(6), true));

        // The swap before isn't done: nothing to wake for, till it is.
        scheduler.on_swap_submitted();
        assert!(!scheduler.should_draw_pictures(ms(6), false));
        assert_eq!(scheduler.draw_pictures_by(), None);
        // One waiting since the tick before waits for no other frame.
        scheduler.pictures_changed(tick(ms(9)), true, true);
        scheduler.on_swap_ack();
        assert_eq!(scheduler.draw_pictures_by(), Some(ms(6)));
        // None to draw after all.
        scheduler.pictures_changed(tick(ms(18)), false, true);
        assert_eq!(scheduler.draw_pictures_by(), None);
    }
}
