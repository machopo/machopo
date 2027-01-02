//! When the main thread gives back the memory its allocator keeps for it
//! (`memory::collect_thread`; Chromium's `MemoryReclaimer`, which posts its
//! tasks to the main thread too): once no task has run on it for a while, and
//! then not again until one has.

use std::time::Instant;

use base::memory;

#[derive(Default)]
pub(crate) struct IdleCollector {
    /// When the last task ended that did something; `None` once the memory was
    /// given back with none since.
    last_task: Option<Instant>,
    /// The task that runs now only looks whether the thread is idle.
    looking: bool,
}

impl IdleCollector {
    /// A task has ended: when the next is to look ([`look`](Self::look)), if
    /// any is.
    pub(crate) fn task_ended(&mut self, now: Instant) -> Option<Instant> {
        if !std::mem::take(&mut self.looking) {
            self.last_task = Some(now);
        }
        self.last_task?.checked_add(memory::IDLE)
    }

    /// The task posted to look runs: whether the thread has been idle for long
    /// enough to give back its memory.
    pub(crate) fn look(&mut self, now: Instant) -> bool {
        self.looking = true;
        let idle = self
            .last_task
            .is_some_and(|last| now.saturating_duration_since(last) >= memory::IDLE);
        if idle {
            self.last_task = None;
        }
        idle
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_thread_idle_for_a_while_gives_back_once() {
        let mut collector = IdleCollector::default();
        let start = Instant::now();
        let due = start + memory::IDLE;
        assert_eq!(collector.task_ended(start), Some(due));
        assert!(collector.look(due));
        // The task that looked is no work, and nothing is to look again.
        assert_eq!(collector.task_ended(due + MS), None);
        // Until there is.
        let later = due + 50 * memory::IDLE;
        assert_eq!(collector.task_ended(later), Some(later + memory::IDLE));
        assert!(collector.look(later + memory::IDLE));
    }

    #[test]
    fn a_task_in_between_has_it_look_later() {
        let mut collector = IdleCollector::default();
        let start = Instant::now();
        let due = collector.task_ended(start).unwrap();
        let last = start + 300 * MS;
        collector.task_ended(last);
        assert!(!collector.look(due));
        // From the last that did something, not from the look.
        assert_eq!(collector.task_ended(due), Some(last + memory::IDLE));
        assert!(!collector.look(last + memory::IDLE - MS));
        assert_eq!(collector.task_ended(due), Some(last + memory::IDLE));
        assert!(collector.look(last + memory::IDLE));
    }
}
