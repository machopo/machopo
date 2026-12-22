//! A thread's task queues (Chromium's `base::sequence_manager::
//! SequenceManager`, with its `ThreadController`'s wait): any thread posts,
//! the one thread that owns them takes, a task at a time, the earliest
//! posted among the queues it asks for, those of a higher priority first.
//! Each thread that runs tasks so has one of its own (the renderer's main
//! thread, each dedicated worker's).
//!
//! What a user says of its queues is a [`Spec`]: their kinds, its tasks,
//! the answers its thread's calls wait for ([`SequenceManager::sync_wait`]),
//! and what it keeps of its own under the same lock.
//!
//! The order: tasks are numbered as they are queued, and the earliest
//! numbered among the queues asked for is taken, of those of the highest
//! priority that have one ([`QueuePriority`]): a queue of a lower priority
//! waits for as long as one of a higher has a task, with no bound (Chromium's
//! `TaskQueueSelector` picks so). A task posted for later
//! ([`SequenceManager::post_at`]) is queued once it is due, as the next
//! task is taken, not as it comes due (Chromium moves its ready delayed
//! tasks as it selects the next one): a task posted while another ran past
//! a timer's time comes before the timer.

mod sync_replies;

use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use self::sync_replies::{SyncReplies, Waited};

/// How soon a queue's tasks are taken among the queues asked for
/// (Chromium's `TaskQueue::QueuePriority`, which has more).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum QueuePriority {
    /// Taken only while no queue of a higher priority among those asked for
    /// has a task due (Blink's `kLowPriority`): work to do when there is
    /// time, which whatever else is due comes before.
    Low,
    /// Every other queue's.
    #[default]
    Normal,
}

/// What a [`SequenceManager`]'s user says of it.
pub trait Spec {
    /// Which queue a task is in.
    type Queue: Copy + Eq + 'static;
    /// A task.
    type Task;
    /// An answer a call of the thread's waits for.
    type Reply;
    /// What the user keeps under the queues' lock.
    type Extra: Default;

    /// Every queue.
    const QUEUES: &'static [Self::Queue];

    /// `queue`'s place in [`QUEUES`](Self::QUEUES).
    fn index(queue: Self::Queue) -> usize;

    /// How soon `queue`'s tasks are taken: as any other's, unless said.
    fn priority(queue: Self::Queue) -> QueuePriority {
        let _ = queue;
        QueuePriority::Normal
    }

    /// `task` was taken to run: what `extra` keeps of it may go.
    fn taken(extra: &mut Self::Extra, task: &Self::Task) {
        let _ = (extra, task);
    }
}

/// The thread that took a sequence manager's tasks has gone: nothing is
/// posted any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Closed;

/// A task as queued, and its number.
struct Queued<T> {
    sequence: u64,
    task: T,
}

/// A task posted to come due at `at`, into `queue`; `order` the order it
/// was posted in, for those due at once.
struct Delayed<Q, T> {
    at: Instant,
    order: u64,
    queue: Q,
    task: T,
}

impl<Q, T> PartialEq for Delayed<Q, T> {
    fn eq(&self, other: &Self) -> bool {
        (self.at, self.order) == (other.at, other.order)
    }
}

impl<Q, T> Eq for Delayed<Q, T> {}

impl<Q, T> PartialOrd for Delayed<Q, T> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl<Q, T> Ord for Delayed<Q, T> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.at, self.order).cmp(&(other.at, other.order))
    }
}

struct State<S: Spec> {
    queues: Vec<VecDeque<Queued<S::Task>>>,
    /// The tasks not due yet: each queued as it comes due, numbered then.
    delayed: BinaryHeap<Reverse<Delayed<S::Queue, S::Task>>>,
    /// The last delayed task's place among those due at once.
    delayed_order: u64,
    /// The last task's number: 0 is what was put back first
    /// ([`SequenceManager::put_back`]).
    next: u64,
    /// The thread has gone: nothing is posted any more.
    closed: bool,
    /// The thread's calls that wait ([`SequenceManager::sync_wait`]) and
    /// their answers: not tasks.
    replies: SyncReplies<S::Reply>,
    extra: S::Extra,
}

impl<S: Spec> Default for State<S> {
    fn default() -> Self {
        Self {
            queues: S::QUEUES.iter().map(|_| VecDeque::new()).collect(),
            delayed: BinaryHeap::new(),
            delayed_order: 0,
            next: 0,
            closed: false,
            replies: SyncReplies::default(),
            extra: S::Extra::default(),
        }
    }
}

impl<S: Spec> State<S> {
    /// The next task's number.
    fn next_sequence(&mut self) -> u64 {
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "one per task a thread is given: a u64 lasts centuries"
        )]
        {
            self.next += 1;
        }
        self.next
    }

    fn push(&mut self, queue: S::Queue, task: S::Task) {
        let sequence = self.next_sequence();
        if let Some(queue) = self.queues.get_mut(S::index(queue)) {
            queue.push_back(Queued { sequence, task });
        }
    }

    /// `task` into `queue` as `at` comes.
    fn push_delayed(&mut self, at: Instant, queue: S::Queue, task: S::Task) {
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "one per delayed task a thread is given: a u64 lasts centuries"
        )]
        {
            self.delayed_order += 1;
        }
        let order = self.delayed_order;
        self.delayed.push(Reverse(Delayed {
            at,
            order,
            queue,
            task,
        }));
    }

    /// `task` into `queue`, now or as `at` comes.
    fn push_at(&mut self, queue: S::Queue, task: S::Task, at: Option<Instant>) {
        match at {
            Some(at) if at > Instant::now() => self.push_delayed(at, queue, task),
            _ => self.push(queue, task),
        }
    }

    /// The tasks due by now, queued in their turn: after what was posted
    /// before they were, the earliest due first.
    fn queue_due(&mut self) {
        self.queue_due_by(Instant::now());
    }

    /// The same, as if it were `now`.
    fn queue_due_by(&mut self, now: Instant) {
        while self
            .delayed
            .peek()
            .is_some_and(|Reverse(delayed)| delayed.at <= now)
        {
            let Some(Reverse(delayed)) = self.delayed.pop() else {
                break;
            };
            self.push(delayed.queue, delayed.task);
        }
    }

    /// The queue among those `wanted` whose first task was posted earliest,
    /// of those of the highest priority that have a task.
    fn earliest(&self, wanted: &impl Fn(S::Queue) -> bool) -> Option<S::Queue> {
        S::QUEUES
            .iter()
            .copied()
            .filter(|&queue| wanted(queue))
            .filter_map(|queue| {
                let sequence = self.queues.get(S::index(queue))?.front()?.sequence;
                Some((Reverse(S::priority(queue)), sequence, queue))
            })
            .min_by_key(|&(priority, sequence, _)| (priority, sequence))
            .map(|(_, _, queue)| queue)
    }

    /// `queue`'s first task, taken.
    fn take(&mut self, queue: S::Queue) -> Option<S::Task> {
        let task = self.queues.get_mut(S::index(queue))?.pop_front()?.task;
        S::taken(&mut self.extra, &task);
        Some(task)
    }

    /// When the first of the tasks not due yet of a queue `wanted` is.
    fn next_delayed(&self, wanted: &impl Fn(S::Queue) -> bool) -> Option<Instant> {
        self.delayed
            .iter()
            .filter(|Reverse(delayed)| wanted(delayed.queue))
            .map(|Reverse(delayed)| delayed.at)
            .min()
    }
}

/// A thread's task queues: one lock, one condition for the owning thread's
/// task waits (`ready`), and a separate condition for `[Sync]` reply waiters
/// (`replies_ready`) so concurrent `sync_wait` calls from worker threads never
/// steal a task wakeup or miss a reply notification.
pub struct SequenceManager<S: Spec> {
    state: Mutex<State<S>>,
    ready: Condvar,
    replies_ready: Condvar,
}

impl<S: Spec> Default for SequenceManager<S> {
    fn default() -> Self {
        Self {
            state: Mutex::new(State::default()),
            ready: Condvar::new(),
            replies_ready: Condvar::new(),
        }
    }
}

impl<S: Spec> SequenceManager<S> {
    fn lock(&self) -> MutexGuard<'_, State<S>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Posts `task` to `queue`, after every task posted before.
    pub fn post(&self, queue: S::Queue, task: S::Task) -> Result<(), Closed> {
        {
            let mut state = self.lock();
            if state.closed {
                return Err(Closed);
            }
            state.push(queue, task);
        }
        self.ready.notify_one();
        Ok(())
    }

    /// Posts `task` to `queue` as `at` comes (now, if it has).
    pub fn post_at(&self, queue: S::Queue, task: S::Task, at: Instant) -> Result<(), Closed> {
        {
            let mut state = self.lock();
            if state.closed {
                return Err(Closed);
            }
            state.push_at(queue, task, Some(at));
        }
        self.ready.notify_one();
        Ok(())
    }

    /// Posts what `decide` says, deciding it with the user's state under
    /// the queues' lock: a task, its queue, and when (now, if none), or
    /// nothing. Nothing once the thread has gone.
    pub fn post_with(
        &self,
        decide: impl FnOnce(&mut S::Extra) -> Option<(S::Queue, S::Task, Option<Instant>)>,
    ) {
        {
            let mut state = self.lock();
            if state.closed {
                return;
            }
            let Some((queue, task, at)) = decide(&mut state.extra) else {
                return;
            };
            state.push_at(queue, task, at);
        }
        self.ready.notify_one();
    }

    /// Puts `tasks` first in `queue`, in order, before every task: what
    /// waited for something to end.
    pub fn put_back(&self, queue: S::Queue, tasks: Vec<S::Task>) {
        if tasks.is_empty() {
            return;
        }
        {
            let mut state = self.lock();
            if let Some(queued) = state.queues.get_mut(S::index(queue)) {
                for task in tasks.into_iter().rev() {
                    queued.push_front(Queued { sequence: 0, task });
                }
            }
        }
        self.ready.notify_one();
    }

    /// The tasks of `queue` that `take` says to, taken out in order; the
    /// others stay, in order.
    pub fn take_matching(
        &self,
        queue: S::Queue,
        mut take: impl FnMut(&S::Task) -> bool,
    ) -> Vec<S::Task> {
        let mut state = self.lock();
        let Some(queued) = state.queues.get_mut(S::index(queue)) else {
            return Vec::new();
        };
        let mut taken = Vec::new();
        let mut kept = VecDeque::new();
        for item in queued.drain(..) {
            if take(&item.task) {
                taken.push(item.task);
            } else {
                kept.push_back(item);
            }
        }
        *queued = kept;
        taken
    }

    /// Reads or changes the user's state under the queues' lock.
    pub fn with_extra<R>(&self, f: impl FnOnce(&mut S::Extra) -> R) -> R {
        let result = f(&mut self.lock().extra);
        // Calls waiting in `sync_wait` may give up on what was changed.
        self.ready.notify_one();
        self.replies_ready.notify_all();
        result
    }

    /// The earliest task of the queues `wanted`, waiting for one until
    /// `timeout` has passed (forever if none).
    pub fn next(
        &self,
        wanted: impl Fn(S::Queue) -> bool,
        timeout: Option<Duration>,
    ) -> Option<S::Task> {
        let deadline = timeout.and_then(|timeout| Instant::now().checked_add(timeout));
        let mut state = self.lock();
        loop {
            state.queue_due();
            if let Some(queue) = state.earliest(&wanted) {
                return state.take(queue);
            }
            if timeout.is_some() && deadline.is_some_and(|deadline| deadline <= Instant::now()) {
                return None;
            }
            // Woken for the next delayed task of the queues wanted too.
            let delayed = state.next_delayed(&wanted);
            let wake = match (deadline.filter(|_| timeout.is_some()), delayed) {
                (Some(deadline), Some(delayed)) => Some(deadline.min(delayed)),
                (deadline, delayed) => deadline.or(delayed),
            };
            state = match wake {
                Some(wake) => {
                    let left = wake.saturating_duration_since(Instant::now());
                    self.ready
                        .wait_timeout(state, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                // None, or a wait too long to count: forever.
                None => self
                    .ready
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
            };
        }
    }

    /// The earliest task of the queues `wanted`, if there is one.
    pub fn try_next(&self, wanted: impl Fn(S::Queue) -> bool) -> Option<S::Task> {
        self.try_next_by(wanted, Instant::now())
    }

    /// `try_next`'s, as if it were `now`: those posted for by then are due
    /// (a test's clock, as Chromium's `TaskEnvironment` mocks time; a task
    /// posted for later than the real now waits for it otherwise).
    pub fn try_next_by(&self, wanted: impl Fn(S::Queue) -> bool, now: Instant) -> Option<S::Task> {
        let mut state = self.lock();
        state.queue_due_by(now);
        let queue = state.earliest(&wanted)?;
        state.take(queue)
    }

    /// Which of the queues `wanted` the earliest task is in, waiting for
    /// one; the task left queued. Delayed tasks aren't looked at: only
    /// queues that have none are waited for so.
    pub fn wait_for(&self, wanted: impl Fn(S::Queue) -> bool) -> S::Queue {
        let mut state = self.lock();
        loop {
            if let Some(queue) = state.earliest(&wanted) {
                return queue;
            }
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Whether a task waits in the queues `wanted`.
    pub fn has_task(&self, wanted: impl Fn(S::Queue) -> bool) -> bool {
        let mut state = self.lock();
        state.queue_due();
        state.earliest(&wanted).is_some()
    }

    /// Whether a task was lost: `due` says that work kept elsewhere, which a
    /// task here stands for, was due, and there is no task to run it. For
    /// the thread's own check as it is to wait. The queues are looked at
    /// again after `due`: it reads a later clock, and a delayed task that
    /// came due since the first look (the thread was preempted between the
    /// two) is there, not lost.
    pub fn has_lost_task(&self, due: impl FnOnce() -> bool) -> bool {
        !self.has_task(|_| true) && due() && !self.has_task(|_| true)
    }

    /// The call numbered `id` waits for its answer from now on: what
    /// answers it is kept for [`sync_wait`](Self::sync_wait), whenever it
    /// comes. Before the call is sent, so its answer can't come first.
    pub fn expect_reply(&self, id: u64) {
        self.lock().replies.expect(id);
    }

    /// The call numbered `id` doesn't wait any more (it wasn't sent): an
    /// answer to it is dropped.
    pub fn forget_reply(&self, id: u64) {
        self.lock().replies.forget(id);
    }

    /// Waits for the answer numbered `id` (a mojo `[Sync]` call's,
    /// [`expect_reply`](Self::expect_reply)'s), every task left queued, in
    /// order. None once the thread has gone, or as `give_up` says of the
    /// user's state: nothing will answer, and an answer that comes later is
    /// dropped. Either way the call is over: it waits no more.
    pub fn sync_wait(&self, id: u64, give_up: impl Fn(&S::Extra) -> bool) -> Option<S::Reply> {
        let mut state = self.lock();
        loop {
            match state.replies.take(id) {
                Waited::Answered(reply) => return Some(reply),
                // Not expected: no answer is kept for it.
                Waited::Over => return None,
                Waited::Waiting => {}
            }
            if state.closed || give_up(&state.extra) {
                state.replies.forget(id);
                return None;
            }
            state = self
                .replies_ready
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// The answers no call has waited for yet, taken, by number: for a
    /// test that stands in for the threads that would wait.
    pub fn take_replies(&self) -> Vec<(u64, S::Reply)> {
        self.lock().replies.take_answered()
    }

    /// The answer to the call numbered `id` ([`sync_wait`](Self::sync_wait)),
    /// for that call alone; given back if no call waits for it (given up,
    /// answered already, or not a call: the caller's to deliver or drop).
    pub fn post_reply(&self, id: u64, reply: S::Reply) -> Result<Option<S::Reply>, Closed> {
        {
            let mut state = self.lock();
            if state.closed {
                return Err(Closed);
            }
            if let Err(unwanted) = state.replies.post(id, reply) {
                return Ok(Some(unwanted));
            }
        }
        // Multiple threads (e.g. the main thread and a dedicated worker calling
        // `BrowserFontDataService`) may `sync_wait` concurrently for distinct
        // reply ids, so wake every reply waiter.
        self.replies_ready.notify_all();
        Ok(None)
    }

    /// The thread has gone: what is queued goes, and what is posted from
    /// now on fails. What goes is dropped once the lock is let go of: a
    /// task or an answer may post to this thread as it is dropped (a
    /// message port's end wakes its thread), and that post, which fails,
    /// takes the lock, which isn't reentrant.
    pub fn close(&self) {
        let gone = {
            let mut state = self.lock();
            state.closed = true;
            let queued: Vec<_> = state.queues.iter_mut().map(std::mem::take).collect();
            let replies = std::mem::take(&mut state.replies);
            state.replies.close();
            (queued, replies)
        };
        self.ready.notify_all();
        self.replies_ready.notify_all();
        drop(gone);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Queue {
        A,
        B,
        /// Of a lower priority than the other two.
        Low,
    }

    /// Two queues and one of a lower priority; it counts the tasks taken,
    /// and a call may give up.
    struct Test;

    #[derive(Default)]
    struct Extra {
        taken: Vec<u32>,
        give_up: bool,
    }

    impl Spec for Test {
        type Queue = Queue;
        type Task = u32;
        type Reply = &'static str;
        type Extra = Extra;

        const QUEUES: &'static [Queue] = &[Queue::A, Queue::B, Queue::Low];

        fn index(queue: Queue) -> usize {
            queue as usize
        }

        fn priority(queue: Queue) -> QueuePriority {
            match queue {
                Queue::A | Queue::B => QueuePriority::Normal,
                Queue::Low => QueuePriority::Low,
            }
        }

        fn taken(extra: &mut Extra, task: &u32) {
            extra.taken.push(*task);
        }
    }

    fn all(_: Queue) -> bool {
        true
    }

    fn drain(manager: &SequenceManager<Test>) -> Vec<u32> {
        std::iter::from_fn(|| manager.try_next(all)).collect()
    }

    /// As if it were a time given: what is posted for by then is due, in
    /// its turn after what was posted before it was taken; not later.
    #[test]
    fn tasks_are_taken_as_if_at_a_time() {
        let manager = SequenceManager::<Test>::default();
        let now = Instant::now();
        let hour = Duration::from_secs(3600);
        manager.post_at(Queue::A, 1, now + hour).unwrap();
        manager.post_at(Queue::A, 2, now + 2 * hour).unwrap();
        manager.post(Queue::B, 3).unwrap();
        assert_eq!(manager.try_next_by(all, now + hour), Some(3));
        assert_eq!(manager.try_next_by(all, now + hour), Some(1));
        assert_eq!(manager.try_next_by(all, now + hour), None);
        assert_eq!(manager.try_next(all), None, "not due by the real clock");
        assert_eq!(manager.try_next_by(all, now + 2 * hour), Some(2));
    }

    /// The earliest posted of the queues asked for, whichever queue it is
    /// in; a queue not asked for keeps its tasks, in order.
    #[test]
    fn tasks_are_taken_in_the_order_posted_across_queues() {
        let manager = SequenceManager::<Test>::default();
        for (queue, task) in [(Queue::A, 1), (Queue::B, 2), (Queue::A, 3), (Queue::B, 4)] {
            manager.post(queue, task).unwrap();
        }
        assert_eq!(manager.try_next(|queue| queue == Queue::B), Some(2));
        assert_eq!(drain(&manager), [1, 3, 4]);
        assert_eq!(
            manager.with_extra(|extra| extra.taken.clone()),
            [2, 1, 3, 4]
        );
        assert!(!manager.has_task(all));
    }

    /// A queue of a lower priority gives way to the others' tasks, those
    /// posted after its own too, and keeps the order posted in itself; it
    /// is taken from once the others asked for have none, or are not asked
    /// for.
    #[test]
    fn a_lower_priority_queue_waits_for_the_others() {
        let manager = SequenceManager::<Test>::default();
        for (queue, task) in [
            (Queue::Low, 1),
            (Queue::A, 2),
            (Queue::Low, 3),
            (Queue::B, 4),
        ] {
            manager.post(queue, task).unwrap();
        }
        assert_eq!(manager.wait_for(all), Queue::A);
        assert_eq!(manager.try_next(all), Some(2));
        // The others not asked for: its own first task, with theirs waiting.
        assert_eq!(manager.try_next(|queue| queue == Queue::Low), Some(1));
        manager.post(Queue::A, 5).unwrap();
        assert_eq!(drain(&manager), [4, 5, 3]);
    }

    /// What a lower-priority queue's task waits for is a task due: one of
    /// another queue not due yet does not hold it back, and one that has
    /// come due as the next is taken does. A delayed task of its own is of
    /// its priority still once due.
    #[test]
    fn a_lower_priority_task_waits_for_what_is_due_alone() {
        let manager = SequenceManager::<Test>::default();
        let now = Instant::now();
        let hour = Duration::from_secs(3600);
        manager.post(Queue::Low, 1).unwrap();
        manager.post(Queue::Low, 2).unwrap();
        manager.post_at(Queue::A, 3, now + hour).unwrap();
        manager.post_at(Queue::Low, 4, now + hour).unwrap();
        assert_eq!(
            manager.try_next_by(all, now),
            Some(1),
            "nothing else is due"
        );
        // The timer has come due by the next take: it is first, though the
        // lower-priority task was queued long before it.
        assert_eq!(manager.try_next_by(all, now + hour), Some(3));
        manager.post(Queue::B, 5).unwrap();
        assert_eq!(manager.try_next_by(all, now + hour), Some(5));
        assert_eq!(manager.try_next_by(all, now + hour), Some(2));
        assert_eq!(manager.try_next_by(all, now + hour), Some(4));
        assert_eq!(manager.try_next_by(all, now + hour), None);
    }

    /// A delayed task takes its place as the next task is taken once it is
    /// due, not as it comes due: one posted after its time, before the
    /// take, comes first. Those due at once come in the order posted.
    #[test]
    fn a_delayed_task_takes_its_place_as_the_next_is_taken() {
        let manager = SequenceManager::<Test>::default();
        let at = Instant::now() + Duration::from_millis(20);
        manager.post_at(Queue::A, 1, at).unwrap();
        manager.post_at(Queue::A, 2, at).unwrap();
        assert!(!manager.has_task(all));
        std::thread::sleep(Duration::from_millis(30));
        manager.post(Queue::B, 3).unwrap();
        assert_eq!(drain(&manager), [3, 1, 2]);
        // One already due is posted at once.
        manager.post_at(Queue::A, 4, Instant::now()).unwrap();
        assert_eq!(drain(&manager), [4]);
    }

    /// A wait ends with a delayed task as it comes due, with one posted
    /// from another thread, or at its timeout.
    /// A delayed task that comes due while the work it stands for is asked
    /// about (a thread preempted there) isn't lost: it is there to run it.
    #[test]
    fn a_task_that_comes_due_while_asked_about_is_not_lost() {
        let manager = SequenceManager::<Test>::default();
        let at = Instant::now() + Duration::from_millis(50);
        manager.post_at(Queue::A, 1, at).unwrap();
        let lost = manager.has_lost_task(|| {
            std::thread::sleep(at.saturating_duration_since(Instant::now()));
            true
        });
        assert!(!lost);
        assert_eq!(drain(&manager), [1]);
    }

    /// Work due with no task to run it, now or later, was lost; none is
    /// while nothing is due, or a task waits (what is due isn't asked).
    #[test]
    fn work_due_with_no_task_for_it_is_lost() {
        let manager = SequenceManager::<Test>::default();
        assert!(!manager.has_lost_task(|| false));
        assert!(manager.has_lost_task(|| true));
        let later = Instant::now() + Duration::from_secs(3600);
        manager.post_at(Queue::A, 1, later).unwrap();
        assert!(manager.has_lost_task(|| true));
        manager.post(Queue::Low, 2).unwrap();
        assert!(!manager.has_lost_task(|| unreachable!("a task waits")));
    }

    #[test]
    fn waits_end_as_a_task_comes_or_time_is_up() {
        let manager = Arc::new(SequenceManager::<Test>::default());
        let started = Instant::now();
        manager
            .post_at(Queue::A, 1, started + Duration::from_millis(30))
            .unwrap();
        // Woken as it comes due, not at the wait's end.
        assert_eq!(manager.next(all, Some(Duration::from_secs(1))), Some(1));
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(30), "{waited:?}");
        assert!(waited < Duration::from_millis(500), "{waited:?}");
        let posting = manager.clone();
        let poster = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            posting.post(Queue::B, 2).unwrap();
        });
        assert_eq!(manager.next(all, Some(Duration::from_secs(5))), Some(2));
        poster.join().unwrap();
        assert_eq!(manager.next(all, Some(Duration::from_millis(10))), None);
        // A delayed task of a queue not waited for doesn't end the wait.
        manager
            .post_at(Queue::A, 3, Instant::now() + Duration::from_millis(5))
            .unwrap();
        let waited = Instant::now();
        assert_eq!(
            manager.next(|queue| queue == Queue::B, Some(Duration::from_millis(30))),
            None
        );
        assert!(waited.elapsed() >= Duration::from_millis(30));
        assert_eq!(manager.try_next(all), Some(3));
    }

    /// A call that waits takes its answer alone, the tasks staying queued;
    /// it gives up as the user's state says, or as the thread goes.
    #[test]
    fn a_call_takes_its_answer_alone_or_gives_up() {
        let manager = Arc::new(SequenceManager::<Test>::default());
        manager.post(Queue::A, 1).unwrap();
        manager.expect_reply(7);
        manager.expect_reply(9);
        let answering = manager.clone();
        let answer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            answering.post_reply(8, "other").unwrap();
            answering.post_reply(7, "yes").unwrap();
        });
        assert_eq!(manager.sync_wait(7, |extra| extra.give_up), Some("yes"));
        answer.join().unwrap();
        assert_eq!(drain(&manager), [1]);
        let giving_up = manager.clone();
        let giver = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            giving_up.with_extra(|extra| extra.give_up = true);
        });
        // On a thread of its own: one that doesn't give up fails the test
        // rather than hang it.
        let waiting = manager.clone();
        let (gave, given_up) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = gave.send(waiting.sync_wait(9, |extra| extra.give_up));
        });
        assert_eq!(given_up.recv_timeout(Duration::from_secs(5)), Ok(None));
        giver.join().unwrap();
        manager.with_extra(|extra| extra.give_up = false);
        manager.close();
        assert_eq!(manager.sync_wait(9, |extra| extra.give_up), None);
    }

    /// Answers no call waited for are taken all at once, by number, the
    /// tasks staying queued; a call then has none to take.
    #[test]
    fn answers_no_call_waited_for_are_taken_by_number() {
        let manager = SequenceManager::<Test>::default();
        manager.post(Queue::A, 1).unwrap();
        manager.expect_reply(7);
        manager.expect_reply(8);
        manager.post_reply(8, "eight").unwrap();
        manager.post_reply(7, "seven").unwrap();
        assert_eq!(manager.take_replies(), [(7, "seven"), (8, "eight")]);
        assert_eq!(manager.take_replies(), []);
        assert_eq!(drain(&manager), [1]);
        manager.expect_reply(7);
        manager.post_reply(7, "again").unwrap();
        assert_eq!(manager.take_replies(), [(7, "again")]);
        manager.close();
        assert_eq!(manager.sync_wait(7, |extra| extra.give_up), None);
    }

    /// An answer is kept only for a call that waits for it: one to a call
    /// given up, one not sent, a second one, and one to a number never
    /// asked are dropped as they come, none left behind.
    #[test]
    fn answers_no_call_waits_for_are_given_back() {
        let manager = SequenceManager::<Test>::default();
        manager.expect_reply(1);
        manager.with_extra(|extra| extra.give_up = true);
        assert_eq!(manager.sync_wait(1, |extra| extra.give_up), None);
        manager.with_extra(|extra| extra.give_up = false);
        assert_eq!(manager.post_reply(1, "late"), Ok(Some("late")));
        manager.expect_reply(2);
        manager.forget_reply(2);
        assert_eq!(manager.post_reply(2, "not sent"), Ok(Some("not sent")));
        manager.expect_reply(3);
        assert_eq!(manager.post_reply(3, "first"), Ok(None));
        assert_eq!(manager.post_reply(3, "second"), Ok(Some("second")));
        assert_eq!(
            manager.post_reply(4, "never asked"),
            Ok(Some("never asked"))
        );
        assert_eq!(manager.take_replies(), [(3, "first")]);
        assert!(manager.lock().replies.is_empty());
        // Not expected: nothing to wait for.
        assert_eq!(manager.sync_wait(5, |_| false), None);
    }

    /// The thread gone, no answer is kept.
    #[test]
    fn closing_lets_every_call_go() {
        let manager = SequenceManager::<Test>::default();
        manager.expect_reply(1);
        manager.expect_reply(2);
        manager.post_reply(2, "two").unwrap();
        manager.close();
        assert!(manager.lock().replies.is_empty());
        assert_eq!(manager.post_reply(1, "one"), Err(Closed));
    }

    /// Tasks taken out of a queue come in order, the rest staying in
    /// order; tasks put back come before every other.
    #[test]
    fn tasks_are_taken_out_and_put_back_in_order() {
        let manager = SequenceManager::<Test>::default();
        for task in [1, 2, 3, 4] {
            manager.post(Queue::A, task).unwrap();
        }
        manager.post(Queue::B, 5).unwrap();
        assert_eq!(
            manager.take_matching(Queue::A, |&task| task % 2 == 0),
            [2, 4]
        );
        manager.put_back(Queue::B, vec![6, 7]);
        assert_eq!(drain(&manager), [6, 7, 1, 3, 5]);
    }

    /// What is posted is decided with the user's state under the lock: a
    /// task now, one for later, or none.
    #[test]
    fn a_post_is_decided_under_the_lock() {
        let manager = SequenceManager::<Test>::default();
        manager.post_with(|extra| {
            assert!(extra.taken.is_empty());
            Some((Queue::A, 1, None))
        });
        manager.post_with(|_| None);
        manager.post_with(|_| {
            Some((
                Queue::B,
                2,
                Some(Instant::now() + Duration::from_millis(10)),
            ))
        });
        assert_eq!(drain(&manager), [1]);
        assert_eq!(manager.next(all, Some(Duration::from_secs(1))), Some(2));
    }

    /// Once the thread has gone, what was queued goes and nothing is
    /// posted.
    #[test]
    fn a_closed_manager_takes_nothing() {
        let manager = SequenceManager::<Test>::default();
        manager.post(Queue::A, 1).unwrap();
        manager.close();
        assert!(!manager.has_task(all));
        assert_eq!(manager.post(Queue::A, 2), Err(Closed));
        assert_eq!(manager.post_at(Queue::A, 3, Instant::now()), Err(Closed));
        assert_eq!(manager.post_reply(1, "late"), Err(Closed));
        manager.post_with(|_| Some((Queue::A, 4, None)));
        assert!(!manager.has_task(all));
    }

    /// A task or an answer that posts to its own thread as it is dropped:
    /// as a message port's end does, waking its thread.
    struct PostsAsDropped {
        manager: std::sync::Weak<SequenceManager<Dropping>>,
        posted: std::sync::mpsc::Sender<Result<(), Closed>>,
    }

    impl Drop for PostsAsDropped {
        fn drop(&mut self) {
            if let Some(manager) = self.manager.upgrade() {
                let _ = self.posted.send(manager.post(Queue::A, None));
            }
        }
    }

    /// One queue, whose tasks and answers may post as they are dropped.
    struct Dropping;

    impl Spec for Dropping {
        type Queue = Queue;
        type Task = Option<PostsAsDropped>;
        type Reply = PostsAsDropped;
        type Extra = ();

        const QUEUES: &'static [Queue] = &[Queue::A];

        fn index(_: Queue) -> usize {
            0
        }
    }

    /// Closes `manager` on a thread of its own: whether it was done in
    /// time, as it is at once unless it waits for itself.
    fn closes(manager: &Arc<SequenceManager<Dropping>>) -> bool {
        let manager = Arc::clone(manager);
        let (done, closed) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            manager.close();
            let _ = done.send(());
        });
        closed.recv_timeout(Duration::from_secs(30)).is_ok()
    }

    /// A task still queued as the thread goes is dropped, and what it
    /// posts as it is finds the thread gone, rather than its lock taken.
    #[test]
    fn a_task_dropped_as_its_thread_goes_may_post_to_it() {
        let manager = Arc::new(SequenceManager::<Dropping>::default());
        let (posted, posts) = std::sync::mpsc::channel();
        let task = PostsAsDropped {
            manager: Arc::downgrade(&manager),
            posted,
        };
        manager.post(Queue::A, Some(task)).unwrap();
        assert!(closes(&manager), "the thread waits for itself as it goes");
        assert_eq!(posts.try_recv(), Ok(Err(Closed)));
    }

    /// So is an answer no call took yet.
    #[test]
    fn an_answer_dropped_as_its_thread_goes_may_post_to_it() {
        let manager = Arc::new(SequenceManager::<Dropping>::default());
        let (posted, posts) = std::sync::mpsc::channel();
        manager.expect_reply(1);
        let answer = PostsAsDropped {
            manager: Arc::downgrade(&manager),
            posted,
        };
        assert!(manager.post_reply(1, answer).unwrap().is_none());
        assert!(closes(&manager), "the thread waits for itself as it goes");
        assert_eq!(posts.try_recv(), Ok(Err(Closed)));
    }

    /// Concurrent `sync_wait` callers waiting for distinct reply ids all wake
    /// when replies arrive (no missed wakeup from `notify_one`).
    #[test]
    fn concurrent_sync_waits_receive_their_own_replies() {
        use std::sync::{Arc, Barrier};

        let manager = Arc::new(SequenceManager::<Test>::default());
        const WAITERS: u64 = 4;
        for round in 0..20 {
            let barrier = Arc::new(Barrier::new(usize::try_from(WAITERS).unwrap() + 1));
            let (tx, rx) = std::sync::mpsc::channel();
            let mut handles = Vec::new();
            for offset in 0..WAITERS {
                let id = round * WAITERS + offset + 1;
                manager.expect_reply(id);
                let manager = manager.clone();
                let barrier = barrier.clone();
                let tx = tx.clone();
                handles.push(std::thread::spawn(move || {
                    barrier.wait();
                    let reply = manager.sync_wait(id, |_| false);
                    let _ = tx.send((id, reply));
                }));
            }
            drop(tx);
            barrier.wait();
            // Post in reverse order so a single `notify_one` waking an earlier
            // waiter would stall the intended thread.
            for offset in (0..WAITERS).rev() {
                let id = round * WAITERS + offset + 1;
                let label = match offset {
                    0 => "r0",
                    1 => "r1",
                    2 => "r2",
                    _ => "r3",
                };
                manager.post_reply(id, label).unwrap();
            }
            let mut got = Vec::new();
            for _ in 0..WAITERS {
                got.push(
                    rx.recv_timeout(Duration::from_secs(5))
                        .expect("sync_wait waiter must not stall"),
                );
            }
            got.sort_by_key(|&(id, _)| id);
            assert_eq!(
                got.iter().map(|&(_, r)| r).collect::<Vec<_>>(),
                vec![Some("r0"), Some("r1"), Some("r2"), Some("r3")]
            );
            for handle in handles {
                handle.join().unwrap();
            }
        }
    }

    /// A parked `sync_wait` on another thread cannot steal the `notify_one`
    /// meant for the owning thread waiting in `next`.
    #[test]
    fn task_wakeup_is_not_stolen_by_sync_wait() {
        use std::sync::Barrier;

        let manager = Arc::new(SequenceManager::<Test>::default());
        for round in 0..20 {
            let barrier = Arc::new(Barrier::new(3));
            manager.expect_reply(1000 + round);
            let sync_mgr = manager.clone();
            let sync_bar = barrier.clone();
            let sync_thread = std::thread::spawn(move || {
                sync_bar.wait();
                sync_mgr.sync_wait(1000 + round, |_| false)
            });
            let next_mgr = manager.clone();
            let next_bar = barrier.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            let next_thread = std::thread::spawn(move || {
                next_bar.wait();
                let _ = tx.send(next_mgr.next(all, None));
            });
            barrier.wait();
            let value = u32::try_from(round).unwrap();
            manager.post(Queue::A, value).unwrap();
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(Some(value)));
            manager.post_reply(1000 + round, "ok").unwrap();
            assert_eq!(sync_thread.join().unwrap(), Some("ok"));
            next_thread.join().unwrap();
        }
    }
}
