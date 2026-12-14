//! Whether a renderer is responding (Chromium's hang monitor,
//! `RenderWidgetHostImpl::RendererIsUnresponsive`): what the browser waits
//! for of it, an input event's ack or a navigation's commit, past its
//! deadline marks it not responding until that answer comes. Nothing is
//! ended or given up on for it (Chromium leaves that to the user, in its
//! dialog); it is logged, and automation tells of it. A renderer whose
//! script is paused at a DevTools breakpoint isn't counted: what it doesn't
//! answer then is the debugger's doing (what Chromium's
//! `ShouldIgnoreUnresponsiveRenderer` means to look at; it looks at whether
//! DevTools is attached, which every automation client is).

use std::time::{Duration, Instant};

use protocol::TabId;

use crate::RendererId;

/// What a renderer hasn't answered in time (Chromium's
/// `RendererIsUnresponsiveReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overdue {
    /// An input event's ack (`kOnInputEventAckTimeout`).
    Input,
    /// A navigation's commit (`kNavigationRequestCommitTimeout`).
    Commit,
}

impl Overdue {
    /// As automation tells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::Commit => "commit",
        }
    }
}

/// How long the browser waits for each before the renderer counts as not
/// responding (Chromium's `kHungRendererDelay` and
/// `kDefaultCommitTimeout`): tests make them shorter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HangTimeouts {
    pub input: Duration,
    pub commit: Duration,
}

impl Default for HangTimeouts {
    fn default() -> Self {
        Self {
            input: Duration::from_secs(15),
            commit: Duration::from_secs(30),
        }
    }
}

impl HangTimeouts {
    pub(crate) fn of(self, kind: Overdue) -> Duration {
        match kind {
            Overdue::Input => self.input,
            Overdue::Commit => self.commit,
        }
    }
}

/// A renderer's side of it, kept by its `RenderProcessHost`: the tabs each
/// work out what of theirs it has left unanswered, and it is not
/// responding while any has something.
#[derive(Debug, Default)]
pub(crate) struct Responsiveness {
    /// What it has left unanswered past the deadline, by tab.
    overdue: Vec<(TabId, Overdue)>,
    /// Its script is paused at a breakpoint, as it last said.
    paused: bool,
    /// When its script last ran again after a pause: what it was asked
    /// before waits from then.
    resumed_at: Option<Instant>,
}

impl Responsiveness {
    /// Why it isn't responding, if it isn't: the first that was overdue.
    pub(crate) fn unresponsive(&self) -> Option<Overdue> {
        self.overdue.first().map(|&(_, kind)| kind)
    }

    pub(crate) fn is_overdue(&self, tab: TabId, kind: Overdue) -> bool {
        self.overdue.contains(&(tab, kind))
    }

    /// When a wait that began at `since` counts from: not at all while its
    /// script is paused, and from when it ran again after one.
    pub(crate) fn counted_from(&self, since: Instant) -> Option<Instant> {
        if self.paused {
            return None;
        }
        Some(self.resumed_at.map_or(since, |resumed| since.max(resumed)))
    }

    /// What of `tab`'s it has left unanswered past the deadline is now
    /// `kinds`: logged as it stops or starts responding. Whether why it
    /// isn't responding changed.
    pub(crate) fn set_overdue(
        &mut self,
        renderer: RendererId,
        tab: TabId,
        kinds: &[Overdue],
    ) -> bool {
        let was = self.unresponsive();
        self.overdue.retain(|&(of, _)| of != tab);
        self.overdue.extend(kinds.iter().map(|&kind| (tab, kind)));
        self.log_change(renderer, was);
        was != self.unresponsive()
    }

    /// Its script paused at a breakpoint, or ran again, at `now`: what it
    /// left unanswered isn't counted while it is paused.
    pub(crate) fn script_paused(&mut self, renderer: RendererId, paused: bool, now: Instant) {
        let was = self.unresponsive();
        self.paused = paused;
        if paused {
            self.overdue.clear();
        } else {
            self.resumed_at = Some(now);
        }
        self.log_change(renderer, was);
    }

    fn log_change(&self, renderer: RendererId, was: Option<Overdue>) {
        match (was, self.unresponsive()) {
            (None, Some(reason)) => {
                tracing::warn!(
                    ?renderer,
                    reason = reason.as_str(),
                    "a renderer isn't responding"
                );
            }
            (Some(_), None) => tracing::info!(?renderer, "a renderer is responding again"),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: RendererId = RendererId(1);

    #[test]
    fn a_renderer_doesnt_respond_while_any_tab_has_something_overdue() {
        let mut state = Responsiveness::default();
        assert_eq!(state.unresponsive(), None);
        state.set_overdue(R, TabId(1), &[Overdue::Commit]);
        state.set_overdue(R, TabId(2), &[Overdue::Input]);
        assert_eq!(state.unresponsive(), Some(Overdue::Commit));
        assert!(state.is_overdue(TabId(2), Overdue::Input));
        assert!(!state.is_overdue(TabId(2), Overdue::Commit));
        state.set_overdue(R, TabId(1), &[]);
        assert_eq!(
            state.unresponsive(),
            Some(Overdue::Input),
            "the other tab's still is"
        );
        state.set_overdue(R, TabId(2), &[]);
        assert_eq!(state.unresponsive(), None);
    }

    #[test]
    fn what_a_paused_renderer_leaves_unanswered_counts_from_when_it_runs_again() {
        let mut state = Responsiveness::default();
        let t0 = Instant::now();
        assert_eq!(state.counted_from(t0), Some(t0));
        state.set_overdue(R, TabId(1), &[Overdue::Input]);
        state.script_paused(R, true, t0);
        assert_eq!(state.unresponsive(), None, "paused, it isn't counted");
        assert_eq!(state.counted_from(t0), None);
        let resumed = t0 + Duration::from_secs(60);
        state.script_paused(R, false, resumed);
        assert_eq!(state.counted_from(t0), Some(resumed));
        let later = resumed + Duration::from_secs(1);
        assert_eq!(state.counted_from(later), Some(later));
    }
}
