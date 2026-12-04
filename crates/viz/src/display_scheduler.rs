//! Minimal `viz::DisplayScheduler`: bounds in-flight GPU swaps and coordinates
//! when `VizCompositorThread` activates its [`viz_platform::VSyncSource`].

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
}

impl DisplayScheduler {
    /// Creates a scheduler with [`DEFAULT_MAX_PENDING_SWAPS`].
    pub const fn new() -> Self {
        Self {
            max_pending_swaps: DEFAULT_MAX_PENDING_SWAPS,
            pending_swaps: 0,
        }
    }

    /// Creates a scheduler allowing at most `max_pending_swaps` swaps in
    /// flight simultaneously (clamped to at least `1`).
    pub fn with_max_pending_swaps(max_pending_swaps: usize) -> Self {
        Self {
            max_pending_swaps: max_pending_swaps.max(1),
            pending_swaps: 0,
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
    /// client renders) or any surface is waiting on an activation deadline,
    /// and disables it completely when idle.
    pub const fn wants_vsync(
        &self,
        has_clients_needing_begin_frame: bool,
        has_pending_surfaces: bool,
    ) -> bool {
        has_clients_needing_begin_frame || has_pending_surfaces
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
        assert!(!scheduler.wants_vsync(false, false));
        assert!(scheduler.wants_vsync(true, false));
        assert!(scheduler.wants_vsync(false, true));
        assert!(scheduler.wants_vsync(true, true));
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
}
