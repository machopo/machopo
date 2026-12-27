//! Whether a renderer is responding (Chromium's hang monitor,
//! `RenderWidgetHostImpl::RendererIsUnresponsive`): what the browser waits
//! for of it, an input event's ack or a navigation's commit, past its
//! deadline marks it not responding until that answer comes. Nothing is
//! ended or given up on for it (Chromium leaves that to the user, in its
//! dialog); it is logged, and automation tells of it. A renderer whose
//! script is paused at a DevTools breakpoint isn't counted: what it doesn't
//! answer then is the debugger's doing (what Chromium's
//! `ShouldIgnoreUnresponsiveRenderer` means to look at; it looks at whether
//! DevTools is attached, which every automation client is). Nor is one
//! whose script waits for the user to answer its dialog.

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
    /// The renderer's DevTools detach epoch at the moment it was allowed to
    /// pause script. While `Some(epoch)` matches the host's current detach
    /// epoch and at least one DevTools session remains attached, waits are
    /// not counted; once the last DevTools session detaches (bumping the
    /// epoch), the pause expires even if the renderer never sends
    /// `ScriptPaused { paused: false }`.
    paused_epoch: Option<u64>,
    /// The tab whose dialog (`alert()`) its script waits for the user to
    /// close: one at most, its script waiting in it.
    dialog_of: Option<TabId>,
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
    /// script waits in a dialog, or is paused under a live DevTools session of the same attachment
    /// epoch, and from when it ran again (or when the last DevTools session
    /// detached) after a pause.
    pub(crate) fn counted_from_with_session(
        &self,
        since: Instant,
        has_devtools_session: bool,
        current_detach_epoch: u64,
        last_devtools_detached_at: Option<Instant>,
    ) -> Option<Instant> {
        if self.dialog_of.is_some() {
            return None;
        }
        if let Some(paused_epoch) = self.paused_epoch {
            if has_devtools_session && paused_epoch == current_detach_epoch {
                return None;
            }
            let effective_resume = match (self.resumed_at, last_devtools_detached_at) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
            return Some(effective_resume.map_or(since, |resumed| since.max(resumed)));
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

    /// Its script paused at a breakpoint (under DevTools `detach_epoch`), or
    /// ran again, at `now`: what it left unanswered isn't counted while it is
    /// paused.
    pub(crate) fn script_paused(
        &mut self,
        renderer: RendererId,
        paused: bool,
        detach_epoch: u64,
        now: Instant,
    ) {
        let was = self.unresponsive();
        if paused {
            self.paused_epoch = Some(detach_epoch);
            self.overdue.clear();
        } else {
            self.paused_epoch = None;
            self.resumed_at = Some(now);
        }
        self.log_change(renderer, was);
    }

    /// Its script waits in a dialog of `tab`, or no longer does, at `now`:
    /// what it left unanswered isn't counted while it waits.
    pub(crate) fn dialog_open(
        &mut self,
        renderer: RendererId,
        tab: TabId,
        open: bool,
        now: Instant,
    ) {
        let was = self.unresponsive();
        if open {
            self.dialog_of = Some(tab);
            self.overdue.clear();
        } else if self.dialog_of == Some(tab) {
            self.dialog_of = None;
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
    fn what_a_renderer_in_a_dialog_leaves_unanswered_counts_from_its_close() {
        let mut state = Responsiveness::default();
        let t0 = Instant::now();
        let counted =
            |state: &Responsiveness, since| state.counted_from_with_session(since, false, 0, None);
        state.set_overdue(R, TabId(1), &[Overdue::Input]);
        state.dialog_open(R, TabId(2), true, t0);
        assert_eq!(state.unresponsive(), None);
        assert_eq!(counted(&state, t0), None);
        // A tab with none says so too.
        let closed = t0 + Duration::from_secs(60);
        state.dialog_open(R, TabId(1), false, closed);
        assert_eq!(counted(&state, t0), None, "the other's is still open");
        state.dialog_open(R, TabId(2), false, closed);
        assert_eq!(counted(&state, t0), Some(closed));
        state.dialog_open(R, TabId(2), false, closed + Duration::from_secs(1));
        assert_eq!(counted(&state, t0), Some(closed), "it had closed");
    }

    #[test]
    fn what_a_paused_renderer_leaves_unanswered_counts_from_when_it_runs_again() {
        let mut state = Responsiveness::default();
        let t0 = Instant::now();
        assert_eq!(state.counted_from_with_session(t0, true, 0, None), Some(t0));
        state.set_overdue(R, TabId(1), &[Overdue::Input]);
        state.script_paused(R, true, 0, t0);
        assert_eq!(state.unresponsive(), None, "paused, it isn't counted");
        assert_eq!(state.counted_from_with_session(t0, true, 0, None), None);
        // If the last DevTools session detaches without ScriptPaused(false),
        // hang detection resumes from the detach instant (and stays resumed
        // even if a new session later attaches at the bumped epoch).
        let detached = t0 + Duration::from_secs(30);
        assert_eq!(
            state.counted_from_with_session(t0, false, 1, Some(detached)),
            Some(detached)
        );
        assert_eq!(
            state.counted_from_with_session(t0, true, 1, Some(detached)),
            Some(detached)
        );
        let resumed = t0 + Duration::from_secs(60);
        state.script_paused(R, false, 0, resumed);
        assert_eq!(
            state.counted_from_with_session(t0, true, 0, None),
            Some(resumed)
        );
        let later = resumed + Duration::from_secs(1);
        assert_eq!(
            state.counted_from_with_session(later, true, 0, None),
            Some(later)
        );
    }
}
