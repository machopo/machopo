//! V8's foreground tasks, the embedder's to schedule (Blink's
//! `gin::V8Platform` posts each to the renderer scheduler's task runner
//! for V8): the platform hands every task posted for an isolate to Rust
//! (`v8::PlatformImpl`, on any thread), which keeps it in that isolate's
//! queue and wakes the isolate's thread through the waker its owner set
//! (`V8PerIsolateData::set_platform_task_waker`); the thread runs them as
//! a task of its loop's, from the outermost loop
//! (`V8PerIsolateData::pump_platform_tasks`), as V8's own pump would.
//!
//! V8 posts each to a task runner of a priority (`v8::TaskPriority`), and
//! the tasks are kept apart by it ([`PlatformTaskPriority`]): what V8 would
//! rather do when the thread has nothing else due (a scavenge ahead of the
//! young generation filling up, an incremental marking step, a memory
//! reducer's GC) the thread's scheduler runs after its other work, as
//! Blink's does (`gin::V8Platform` picks the scheduler's runner by the
//! priority: `V8TaskRunner`, or `V8UserVisibleTaskRunner` and
//! `V8BestEffortTaskRunner`, whose queues are of a lower priority).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How soon an isolate's thread is to run a platform task: V8's three
/// priorities as the two a thread's scheduler tells apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlatformTaskPriority {
    /// As the thread's other tasks, in its turn (`kUserBlocking`: what V8
    /// posts with no priority said).
    Normal,
    /// Once the thread has no other task due (`kUserVisible` and
    /// `kBestEffort`; Blink has a queue for each, which nothing of V8's
    /// that reaches a renderer tells apart).
    Low,
}

impl PlatformTaskPriority {
    /// Both, the more urgent first.
    pub const ALL: [Self; 2] = [Self::Normal, Self::Low];

    fn of(priority: v8::TaskPriority) -> Self {
        match priority {
            v8::TaskPriority::UserBlocking => Self::Normal,
            v8::TaskPriority::UserVisible | v8::TaskPriority::BestEffort => Self::Low,
        }
    }
}

/// What wakes an isolate's thread for its platform tasks of a priority:
/// one ready now (`None`), or one delayed till the instant given.
pub type PlatformTaskWaker = Arc<dyn Fn(PlatformTaskPriority, Option<Instant>) + Send + Sync>;

/// An isolate's platform tasks of one priority waiting for its thread.
#[derive(Default)]
struct Waiting {
    ready: VecDeque<v8::Task>,
    /// Those posted with a delay, with when each is due.
    delayed: Vec<(Instant, v8::Task)>,
}

/// An isolate's platform tasks waiting for its thread, and what wakes it.
#[derive(Default)]
struct IsolateTasks {
    normal: Waiting,
    low: Waiting,
    waker: Option<PlatformTaskWaker>,
}

impl IsolateTasks {
    fn waiting(&mut self, priority: PlatformTaskPriority) -> &mut Waiting {
        match priority {
            PlatformTaskPriority::Normal => &mut self.normal,
            PlatformTaskPriority::Low => &mut self.low,
        }
    }
}

/// Every isolate's, by its address (`isolate_key`): one lock, which V8's
/// threads take to post and an isolate's thread to take its tasks.
static TASKS: LazyLock<Mutex<HashMap<usize, IsolateTasks>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn tasks() -> MutexGuard<'static, HashMap<usize, IsolateTasks>> {
    TASKS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The platform's side: each task V8 posts for an isolate, kept for its
/// thread (`post`).
pub(crate) struct EmbedderPlatform;

impl v8::PlatformImpl for EmbedderPlatform {
    /// Every foreground task, with its runner's priority. Whether it may
    /// run nested is not kept: the loop never runs them nested.
    fn post_prioritized_task(
        &self,
        isolate: *mut std::ffi::c_void,
        task: v8::Task,
        priority: v8::TaskPriority,
        _nestable: bool,
        delay: Option<f64>,
    ) {
        post(
            isolate.addr(),
            task,
            PlatformTaskPriority::of(priority),
            delay,
        );
    }

    // The four below are upstream's, which the platform calls no more:
    // every task comes through the one above. Their defaults run the task
    // where it is posted, on whichever thread that is, so each keeps it for
    // the isolate's thread instead, as its own: what a V8 library from
    // before the platform passed priorities, linked by mistake, would call.

    fn post_task(&self, isolate: *mut std::ffi::c_void, task: v8::Task) {
        post(isolate.addr(), task, PlatformTaskPriority::Normal, None);
    }

    fn post_non_nestable_task(&self, isolate: *mut std::ffi::c_void, task: v8::Task) {
        post(isolate.addr(), task, PlatformTaskPriority::Normal, None);
    }

    fn post_delayed_task(&self, isolate: *mut std::ffi::c_void, task: v8::Task, delay: f64) {
        post(
            isolate.addr(),
            task,
            PlatformTaskPriority::Normal,
            Some(delay),
        );
    }

    fn post_non_nestable_delayed_task(
        &self,
        isolate: *mut std::ffi::c_void,
        task: v8::Task,
        delay: f64,
    ) {
        post(
            isolate.addr(),
            task,
            PlatformTaskPriority::Normal,
            Some(delay),
        );
    }

    /// None come: the platform is made without idle tasks (as before); one
    /// that came anyway goes unrun, not run on the posting thread.
    fn post_idle_task(&self, _: *mut std::ffi::c_void, task: v8::IdleTask) {
        drop(task);
    }
}

/// `task` of `priority` for isolate `key`, due after `delay` seconds
/// (none: now), kept for its thread, which is woken.
fn post(key: usize, task: v8::Task, priority: PlatformTaskPriority, delay: Option<f64>) {
    let due = delay
        .filter(|delay| *delay > 0.0)
        .and_then(|delay| Duration::try_from_secs_f64(delay).ok())
        .and_then(|delay| Instant::now().checked_add(delay));
    let waker = {
        let mut tasks = tasks();
        let isolate = tasks.entry(key).or_default();
        let waiting = isolate.waiting(priority);
        match due {
            Some(due) => waiting.delayed.push((due, task)),
            None => waiting.ready.push_back(task),
        }
        isolate.waker.clone()
    };
    // Not under the lock: the waker takes its thread's scheduler's.
    if let Some(waker) = waker {
        waker(priority, due);
    }
}

/// Isolate `key`'s thread is woken by `waker` from now on: at once for
/// the tasks already ready, and for the first delayed one as it is due,
/// of each priority.
pub(crate) fn set_waker(key: usize, waker: PlatformTaskWaker) {
    let waiting = {
        let mut tasks = tasks();
        let isolate = tasks.entry(key).or_default();
        isolate.waker = Some(waker.clone());
        PlatformTaskPriority::ALL.map(|priority| {
            let waiting = isolate.waiting(priority);
            (
                priority,
                !waiting.ready.is_empty(),
                waiting.delayed.iter().map(|(due, _)| *due).min(),
            )
        })
    };
    for (priority, ready, first_delayed) in waiting {
        if ready {
            waker(priority, None);
        }
        if let Some(due) = first_delayed {
            waker(priority, Some(due));
        }
    }
}

/// Wakes isolate `key`'s thread as a task of `priority` posted for it would,
/// with none: it has something else to look at as it comes to them.
pub(crate) fn wake(key: usize, priority: PlatformTaskPriority) {
    let waker = tasks().get(&key).and_then(|isolate| isolate.waker.clone());
    if let Some(waker) = waker {
        waker(priority, None);
    }
}

/// Isolate `key`'s tasks of `priority` to run now: those ready, then the
/// delayed ones due, earliest first, taken out.
pub(crate) fn take_due(key: usize, priority: PlatformTaskPriority) -> Vec<v8::Task> {
    let mut tasks = tasks();
    let Some(isolate) = tasks.get_mut(&key) else {
        return Vec::new();
    };
    let waiting = isolate.waiting(priority);
    let mut due: Vec<v8::Task> = waiting.ready.drain(..).collect();
    let now = Instant::now();
    let mut delayed = std::mem::take(&mut waiting.delayed);
    delayed.sort_by_key(|(at, _)| *at);
    for (at, task) in delayed {
        if at <= now {
            due.push(task);
        } else {
            waiting.delayed.push((at, task));
        }
    }
    due
}

/// How many of isolate `key`'s tasks of `priority` posted with no delay
/// wait: what a test of where V8 posts a task reads.
pub(crate) fn ready(key: usize, priority: PlatformTaskPriority) -> usize {
    tasks()
        .get_mut(&key)
        .map_or(0, |isolate| isolate.waiting(priority).ready.len())
}

/// Isolate `key` has gone: its tasks go unrun (dropped, past the lock).
pub(crate) fn forget(key: usize) {
    let gone = tasks().remove(&key);
    drop(gone);
}
