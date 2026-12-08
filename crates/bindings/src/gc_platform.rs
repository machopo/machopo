//! The elise heap's parallel work on V8's platform (`elise::Platform` over the
//! fork's `v8::machopo::post_job`): a heap V8 drives shares V8's workers with
//! V8's and cppgc's own GCs, as cppgc's does in Chrome (gin's
//! `V8Platform`, over `base::ThreadPool`), instead of a pool of its own
//! that doubles the threads while both mark.
//!
//! A job's runs share a `Task`: the job, and its runs' first panic,
//! resumed where `elise::Platform` says (`run`'s return, the handle's
//! `cancel`). A panic never unwinds into V8: a run caught panicking makes
//! the job's later runs return at once and its concurrency 0.

use std::any::Any;
use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Arc, Mutex, PoisonError};

/// The process's V8 platform, as `elise::Platform` (initialising V8 first if
/// needed), for a heap V8 drives.
pub fn gc_platform() -> Arc<dyn elise::Platform> {
    Arc::new(V8GcPlatform(crate::platform()))
}

struct V8GcPlatform(v8::SharedRef<v8::Platform>);

impl elise::Platform for V8GcPlatform {
    /// Posts the job (user-blocking: the heap's thread waits for it), runs
    /// it here as its joining run, and then cancels it, which returns once
    /// every worker's run has. Not V8's `Join`: it runs the job on the
    /// calling thread only while the job asks for a worker, but a job's
    /// first items may be the joining run's alone (its seed), asking for
    /// none.
    fn run(&self, job: &dyn elise::Job) {
        // SAFETY: the reference lives past every run of the job: the
        // cancel below returns once the workers' runs have, and starts no
        // new one; V8 may drop the task (and the `Arc` holding the
        // reference) later, which never reads it.
        let job: &'static dyn elise::Job =
            unsafe { std::mem::transmute::<&dyn elise::Job, _>(job) };
        let task = Arc::new(Task {
            job: Shared::Borrowed(job),
            panic: Mutex::new(None),
        });
        let handle = self.post(&task, true);
        let joining = catch_unwind(AssertUnwindSafe(|| job.run(&Joining(&handle))));
        if let Err(panic) = joining {
            task.panicked(panic);
        }
        handle.stop();
    }

    fn post_job(&self, job: Arc<dyn elise::Job + Send>) -> Option<Box<dyn elise::JobHandle>> {
        let task = Arc::new(Task {
            job: Shared::Owned(job),
            panic: Mutex::new(None),
        });
        let deferred = DEFERRED.with(|slot| {
            let mut slot = slot.borrow_mut();
            let list = slot.as_mut()?;
            let handle = Arc::new(Handle {
                state: Mutex::new(HandleState::Deferred(self.0.clone())),
                task: task.clone(),
            });
            list.push(handle.clone());
            Some(handle)
        });
        let handle = deferred.unwrap_or_else(|| Arc::new(self.post(&task, false)));
        Some(Box::new(PostedHandle(handle)))
    }

    fn posts_jobs(&self) -> bool {
        true
    }

    /// The heap's phases as spans on machopo's trace (`MACHOPO_TRACE`), on the
    /// thread that runs them: inside V8's GC events when V8 drives the
    /// heap (its steps and pause), as cppgc's are; a worker's run of a job
    /// on the worker's track. A load and a branch with no trace.
    fn tracing_controller(&self) -> &'static dyn elise::TracingController {
        crate::trace::gc_tracing_controller()
    }
}

impl V8GcPlatform {
    fn post(&self, task: &Arc<Task>, user_blocking: bool) -> Handle {
        let handle = post_to_v8(&self.0, user_blocking, task);
        Handle {
            state: Mutex::new(HandleState::Posted(handle)),
            task: task.clone(),
        }
    }
}

fn post_to_v8(
    platform: &v8::SharedRef<v8::Platform>,
    user_blocking: bool,
    task: &Arc<Task>,
) -> v8::machopo::JobHandle {
    // SAFETY: the platform lives as long as the process (`PLATFORM`).
    unsafe { v8::machopo::post_job(platform, user_blocking, Box::new(Run(task.clone()))) }
}

thread_local! {
    /// Jobs held back while `defer_post_jobs` runs on the isolate's thread
    /// (`CppHeap::InitializeMarking`, once per major GC): `RefCell` is safe
    /// because only this thread reads/writes it, and borrows never span a
    /// callback.
    static DEFERRED: RefCell<Option<Vec<Arc<Handle>>>> = const { RefCell::new(None) };
}

/// Background jobs captured by `defer_post_jobs` during V8's
/// `CppHeap::InitializeMarking` and released in `CppHeap::StartMarking` once
/// V8's marking worklists, barriers and traced handles are ready.
pub(crate) struct DeferredJobs(Vec<Arc<Handle>>);

impl DeferredJobs {
    /// Whether any deferred job was captured (unit tests).
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Posts every deferred job that was not cancelled or dropped in the
    /// meantime onto V8's worker pool.
    pub(crate) fn flush(self) {
        for handle in self.0 {
            handle.flush();
        }
    }
}

/// Runs `f` while intercepting `V8GcPlatform::post_job` calls on the current
/// thread so they do not start worker threads until the returned
/// `DeferredJobs` is flushed. Synchronous `Platform::run` calls are unaffected.
pub(crate) fn defer_post_jobs<R>(f: impl FnOnce() -> R) -> (R, DeferredJobs) {
    struct Restore(Option<Vec<Arc<Handle>>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            DEFERRED.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let previous = DEFERRED.with(|slot| slot.borrow_mut().replace(Vec::new()));
    let _restore = Restore(previous);
    let result = f();
    let jobs = DEFERRED
        .with(|slot| slot.borrow_mut().take())
        .unwrap_or_default();
    (result, DeferredJobs(jobs))
}

/// What a job's runs share: the job, and the first panic of one.
struct Task {
    job: Shared,
    panic: Mutex<Option<Box<dyn Any + Send>>>,
}

enum Shared {
    /// `run`'s, which outlives the job's runs.
    Borrowed(&'static dyn elise::Job),
    /// A posted job's.
    Owned(Arc<dyn elise::Job + Send>),
}

impl Task {
    fn job(&self) -> &dyn elise::Job {
        match &self.job {
            Shared::Borrowed(job) => *job,
            Shared::Owned(job) => &**job,
        }
    }

    fn kept(&self) -> std::sync::MutexGuard<'_, Option<Box<dyn Any + Send>>> {
        self.panic.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn has_panicked(&self) -> bool {
        self.kept().is_some()
    }

    /// Keeps `panic`, unless one was kept before.
    fn panicked(&self, panic: Box<dyn Any + Send>) {
        self.kept().get_or_insert(panic);
    }

    fn resume_panic(&self) {
        let panic = self.kept().take();
        if let Some(panic) = panic {
            resume_unwind(panic);
        }
    }
}

/// The task V8 runs on its workers.
struct Run(Arc<Task>);

impl v8::machopo::JobTask for Run {
    fn run(&self, delegate: &v8::machopo::JobDelegate) {
        if self.0.has_panicked() {
            return;
        }
        let ran = catch_unwind(AssertUnwindSafe(|| self.0.job().run(&Delegate(delegate))));
        if let Err(panic) = ran {
            self.0.panicked(panic);
        }
    }

    /// Under V8's job's lock.
    fn max_concurrency(&self, worker_count: usize) -> usize {
        if self.0.has_panicked() {
            return 0;
        }
        catch_unwind(AssertUnwindSafe(|| {
            self.0.job().max_concurrency(worker_count)
        }))
        .unwrap_or_else(|panic| {
            self.0.panicked(panic);
            0
        })
    }
}

enum HandleState {
    /// Captured by `defer_post_jobs`; not submitted to V8 yet.
    Deferred(v8::SharedRef<v8::Platform>),
    /// Live on V8's platform.
    Posted(v8::machopo::JobHandle),
    /// Cancelled or dropped; `flush` becomes a no-op.
    Cancelled,
}

/// A posted job's V8 `JobHandle` (or deferred platform reference before
/// `flush`), and its task. Shared via `Arc` only while held by `DeferredJobs`;
/// `PostedHandle`'s `Drop` cancels the job and waits for its runs without
/// resuming a panic (a job isn't left running past its handle, as
/// `elise::ThreadPool`'s).
struct Handle {
    state: Mutex<HandleState>,
    task: Arc<Task>,
}

impl Handle {
    /// Submits a still-deferred job to V8's platform. V8 queries
    /// `max_concurrency` upon posting, so any earlier
    /// `notify_concurrency_increase` is already reflected.
    fn flush(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let HandleState::Deferred(platform) = &*state else {
            return;
        };
        let handle = post_to_v8(platform, false, &self.task);
        *state = HandleState::Posted(handle);
    }

    /// Transitions to `Cancelled` and waits for any posted workers outside the
    /// lock. Returns whether the job had been posted.
    fn cancel_locked(&self) -> bool {
        let previous = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            std::mem::replace(&mut *state, HandleState::Cancelled)
        };
        match previous {
            HandleState::Posted(handle) => {
                handle.cancel();
                true
            }
            HandleState::Deferred(_) | HandleState::Cancelled => false,
        }
    }

    /// Cancels the job, unless it was: its runs yield, and this returns
    /// once they have, resuming a run's panic.
    fn stop(&self) {
        if self.cancel_locked() {
            self.task.resume_panic();
        }
    }
}

impl elise::JobHandle for Handle {
    fn notify_concurrency_increase(&self) {
        if let HandleState::Posted(handle) =
            &*self.state.lock().unwrap_or_else(PoisonError::into_inner)
        {
            handle.notify_concurrency_increase();
        }
    }

    fn cancel(&self) {
        self.stop();
    }
}

/// Owned handle returned to `elise`: cancels the shared `Handle` when dropped
/// even if `DeferredJobs` still holds an `Arc` clone.
struct PostedHandle(Arc<Handle>);

impl elise::JobHandle for PostedHandle {
    fn notify_concurrency_increase(&self) {
        self.0.notify_concurrency_increase();
    }

    fn cancel(&self) {
        self.0.stop();
    }
}

impl Drop for PostedHandle {
    fn drop(&mut self) {
        let _ = self.0.cancel_locked();
    }
}

/// The calling thread's run of `V8GcPlatform::run`'s job.
struct Joining<'a>(&'a Handle);

impl elise::JobDelegate for Joining<'_> {
    fn notify_concurrency_increase(&self) {
        elise::JobHandle::notify_concurrency_increase(self.0);
    }

    fn is_joining_thread(&self) -> bool {
        true
    }
}

/// A run on V8's worker.
struct Delegate<'a>(&'a v8::machopo::JobDelegate);

impl elise::JobDelegate for Delegate<'_> {
    fn notify_concurrency_increase(&self) {
        self.0.notify_concurrency_increase();
    }

    fn is_joining_thread(&self) -> bool {
        // V8 runs it on its workers only: the calling thread of `run` runs
        // it itself, with `Joining`.
        false
    }

    fn should_yield(&self) -> bool {
        self.0.should_yield()
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use elise::{Job, JobDelegate};

    use super::{HandleState, defer_post_jobs, gc_platform};

    struct FlagJob {
        ran: AtomicBool,
    }

    impl FlagJob {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                ran: AtomicBool::new(false),
            })
        }
    }

    impl Job for FlagJob {
        fn run(&self, _delegate: &dyn JobDelegate) {
            self.ran.store(true, Ordering::SeqCst);
        }

        fn max_concurrency(&self, _worker_count: usize) -> usize {
            usize::from(!self.ran.load(Ordering::SeqCst))
        }
    }

    fn wait_for(flag: &AtomicBool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !flag.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "deferred job never ran");
            std::thread::yield_now();
        }
    }

    #[test]
    fn deferred_jobs_run_only_after_flush() {
        let platform = gc_platform();
        let job = FlagJob::new();
        let (handle, deferred) = defer_post_jobs(|| {
            platform
                .post_job(job.clone())
                .expect("V8's platform runs posted jobs")
        });
        assert_eq!(deferred.0.len(), 1);
        assert!(matches!(
            *deferred.0[0].state.lock().unwrap(),
            HandleState::Deferred(_)
        ));
        handle.notify_concurrency_increase();
        assert!(!job.ran.load(Ordering::SeqCst));
        let shared = deferred.0[0].clone();
        deferred.flush();
        assert!(matches!(
            *shared.state.lock().unwrap(),
            HandleState::Posted(_)
        ));
        wait_for(&job.ran);
        handle.cancel();
    }

    #[test]
    fn cancelling_or_dropping_a_deferred_job_prevents_it_from_posting() {
        let platform = gc_platform();
        let cancelled_job = FlagJob::new();
        let dropped_job = FlagJob::new();
        let ((h1, h2), deferred) = defer_post_jobs(|| {
            (
                platform.post_job(cancelled_job.clone()).unwrap(),
                platform.post_job(dropped_job.clone()).unwrap(),
            )
        });
        let s1 = deferred.0[0].clone();
        let s2 = deferred.0[1].clone();
        h1.cancel();
        drop(h2);
        deferred.flush();
        assert!(matches!(*s1.state.lock().unwrap(), HandleState::Cancelled));
        assert!(matches!(*s2.state.lock().unwrap(), HandleState::Cancelled));
        assert!(!cancelled_job.ran.load(Ordering::SeqCst));
        assert!(!dropped_job.ran.load(Ordering::SeqCst));
    }

    #[test]
    fn defer_post_jobs_restores_thread_state_on_panic() {
        let platform = gc_platform();
        let result = catch_unwind(AssertUnwindSafe(|| {
            let _ = defer_post_jobs(|| -> () { panic!("boom") });
        }));
        assert!(result.is_err());
        let job = FlagJob::new();
        let handle = platform.post_job(job.clone()).unwrap();
        wait_for(&job.ran);
        handle.cancel();
    }
}
