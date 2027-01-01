//! The GPU process's watchdog (Chromium's `gpu::GpuWatchdogThread`): a
//! thread of its own that ends the process when one of Viz's threads has
//! been in one task too long, its GPU driver or Viz itself stuck, for the
//! browser to start another in its place. Only a GPU process has one: Viz
//! stuck in the browser's threads would have nothing to start again.
//!
//! Chromium's watches the GPU main thread (`CrGpuMain`) alone, and leaves
//! the compositor thread to `base::HangWatcher`, which only records a hang;
//! this one watches `VizCompositorThread` too. Viz stuck there freezes the
//! picture as a driver does, and the browser telling a new process all
//! the old one had brings it back the same way.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use base::memory::{self, Part};
use crossbeam_channel::{RecvTimeoutError, Sender, bounded};

/// What the GPU process exits with when its watchdog ends it. Chromium's
/// `RESULT_CODE_HUNG` is 2, which is machopo's for a child process with
/// no channel to its browser, and 4 a renderer's crash.
pub const HUNG_EXIT: i32 = 6;

/// How long a task may take (Chromium's `kGpuWatchdogTimeout`): one that
/// is still running at the check after the one that saw it start is
/// stuck, so it is ended between once and twice that.
#[cfg(target_os = "macos")]
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(25);
#[cfg(windows)]
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
#[cfg(not(any(target_os = "macos", windows)))]
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);

/// A check this much later than it was due (Chromium's
/// `kUnreasonableTimeoutDelay`) isn't counted: the watchdog itself wasn't
/// run, the machine too busy or the process stopped by a debugger, and
/// the threads it watches likely weren't either.
const LATE: Duration = Duration::from_secs(5);

/// More than this between two checks on a clock that counts the machine's
/// sleep than on one that doesn't, and the machine slept between them.
/// The two clocks drift apart by far less in a check's time.
const SLEPT: Duration = Duration::from_secs(1);

/// The check after the machine slept waits this many times as long
/// (Chromium's `kRestartFactor`, after `OnResume`): a driver may be slow
/// to wake.
const AFTER_SLEEP: u32 = 2;

/// The GPU process's watchdog, as its switches say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watchdog {
    /// `--disable-gpu-watchdog`: none, for a GPU process being stepped
    /// through in a debugger.
    Off,
    /// A task may take `timeout` (`--gpu-watchdog-timeout-seconds`,
    /// [`DEFAULT_TIMEOUT`] by default).
    On { timeout: Duration },
}

impl Default for Watchdog {
    fn default() -> Self {
        Watchdog::On {
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

/// A thread as a watchdog watches it: how many times it has gone into a
/// task and out of one (Chromium's `arm_disarm_counter_`), odd while it is
/// in one. None (the default) for a thread no watchdog watches.
///
/// The count is written by the thread and read by the watchdog's, and
/// both outlive whoever starts them: an `Arc`, cloned once as they start.
/// Each task writes it twice; a check reads it once.
#[derive(Clone, Default)]
pub struct WatchedThread(Option<Arc<AtomicU64>>);

impl WatchedThread {
    /// A thread a watchdog is to watch, not yet in a task.
    pub fn watched() -> Self {
        WatchedThread(Some(Arc::new(AtomicU64::new(0))))
    }

    /// Whether a watchdog is to watch it.
    pub fn is_watched(&self) -> bool {
        self.0.is_some()
    }

    /// The thread goes into a task, till the task is dropped (Chromium's
    /// `WillProcessTask` and `DidProcessTask`).
    pub fn task(&self) -> Task<'_> {
        let task = Task(self.0.as_deref());
        task.step();
        task
    }

    /// The count as it is now; zero for a thread not watched.
    pub(crate) fn count(&self) -> u64 {
        self.0
            .as_deref()
            .map_or(0, |count| count.load(Ordering::Relaxed))
    }
}

/// A watched thread's task: it has gone into it, and goes out of it when
/// this is dropped.
pub struct Task<'a>(Option<&'a AtomicU64>);

impl Task<'_> {
    /// `wait` runs outside the task, the thread waiting for what it is to
    /// do next: a thread that has had nothing to do for long isn't stuck.
    pub fn idle<T>(&self, wait: impl FnOnce() -> T) -> T {
        self.step();
        let waited = wait();
        self.step();
        waited
    }

    /// Into a task or out of one. Only the watchdog reads the count, for
    /// whether it is odd and whether it changed: no other memory is to be
    /// seen with it.
    fn step(&self) {
        if let Some(count) = self.0 {
            #[expect(
                clippy::disallowed_methods,
                reason = "wrapping past u64::MAX, after centuries of tasks, is all right: 2^64 \
                          is even, so the count's parity is kept, and it still changes"
            )]
            count.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Drop for Task<'_> {
    fn drop(&mut self) {
        self.step();
    }
}

/// What a check finds.
#[derive(Debug, PartialEq, Eq)]
enum Checked {
    /// Nothing stuck: the next check is after this long.
    Wait(Duration),
    /// The thread of that index is stuck.
    Hung(usize),
}

/// A reading of a clock that counts the time the machine sleeps, to tell
/// against an `ipc::LiveTicks`, which doesn't, that it slept. On macOS
/// `ipc::TimeTicks` is `CLOCK_MONOTONIC`, which counts the sleep, and on
/// Windows `QueryPerformanceCounter`, which does too. On Linux it is
/// `CLOCK_MONOTONIC` as well, which there stops with the machine, so the
/// reading is `CLOCK_BOOTTIME`'s.
#[derive(Debug, Clone, Copy)]
struct CountsSleep(
    #[cfg(target_os = "linux")] Duration,
    #[cfg(not(target_os = "linux"))] ipc::TimeTicks,
);

impl CountsSleep {
    #[cfg(target_os = "linux")]
    fn now() -> Self {
        let now = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
        // The clock's seconds aren't negative, nor its nanoseconds a
        // second or more.
        Self(Duration::new(
            u64::try_from(now.tv_sec).unwrap_or(0),
            u32::try_from(now.tv_nsec).unwrap_or(0),
        ))
    }

    #[cfg(not(target_os = "linux"))]
    fn now() -> Self {
        Self(ipc::TimeTicks::now())
    }

    /// How long after `earlier` this reading is; zero if it isn't after
    /// it.
    fn since(self, earlier: CountsSleep) -> Duration {
        #[cfg(target_os = "linux")]
        return self.0.saturating_sub(earlier.0);
        #[cfg(not(target_os = "linux"))]
        return self.0.saturating_since(earlier.0);
    }
}

/// The checks the watchdog makes (Chromium's `OnWatchdogTimeout`), one
/// each time it wakes: the counts the threads had the check before, and
/// how long a task may take.
struct Checks {
    timeout: Duration,
    counts: Vec<u64>,
}

impl Checks {
    /// A check of the threads' `counts`, read now. `due` is how long the
    /// watchdog was to wait since the check before, `ran` how long it was
    /// on a clock that doesn't count the machine's sleep, `passed` on one
    /// that does.
    ///
    /// A thread in a task, the same as the check before, is stuck: it has
    /// been in it for at least a wait. Not if the machine slept since (the
    /// next wait is longer), nor if the check is late: then what the
    /// threads did is let be.
    fn check(
        &mut self,
        counts: Vec<u64>,
        due: Duration,
        ran: Duration,
        passed: Duration,
    ) -> Checked {
        let before = std::mem::replace(&mut self.counts, counts);
        if passed.saturating_sub(ran) > SLEPT {
            return Checked::Wait(self.timeout.saturating_mul(AFTER_SLEEP));
        }
        if ran.saturating_sub(due) > LATE {
            return Checked::Wait(self.timeout);
        }
        let stuck = self
            .counts
            .iter()
            .zip(&before)
            .position(|(&now, &then)| now % 2 == 1 && now == then);
        match stuck {
            Some(thread) => Checked::Hung(thread),
            None => Checked::Wait(self.timeout),
        }
    }
}

/// The watchdog's thread, watching till this is dropped.
pub struct GpuWatchdog {
    /// Dropped to stop it: its waits end at once.
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl GpuWatchdog {
    /// Starts watching `threads`, each named, every `timeout`. When one is
    /// stuck, `hung` is called with its name on the watchdog's thread, and
    /// the watchdog stops.
    pub fn start(
        timeout: Duration,
        threads: Vec<(&'static str, WatchedThread)>,
        hung: impl FnOnce(&'static str) + Send + 'static,
    ) -> std::io::Result<GpuWatchdog> {
        let (stop, stopped) = bounded::<()>(0);
        let (names, threads): (Vec<_>, Vec<_>) = threads.into_iter().unzip();
        let counts = |threads: &[WatchedThread]| threads.iter().map(WatchedThread::count).collect();
        let mut checks = Checks {
            timeout,
            counts: counts(&threads),
        };
        let thread = std::thread::Builder::new()
            .name("GpuWatchdog".into())
            .spawn(move || {
                let _part = memory::part(Part::Viz);
                let mut wait = timeout;
                let mut then = (ipc::LiveTicks::now(), CountsSleep::now());
                loop {
                    match stopped.recv_timeout(wait) {
                        Err(RecvTimeoutError::Timeout) => {}
                        Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
                    }
                    let now = (ipc::LiveTicks::now(), CountsSleep::now());
                    let ran = now.0.saturating_since(then.0);
                    let passed = now.1.since(then.1);
                    then = now;
                    match checks.check(counts(&threads), wait, ran, passed) {
                        Checked::Wait(next) => wait = next,
                        Checked::Hung(thread) => {
                            hung(names.get(thread).copied().unwrap_or("a thread"));
                            return;
                        }
                    }
                }
            })?;
        Ok(GpuWatchdog {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

impl Drop for GpuWatchdog {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            // One that panicked has stopped all the same.
            drop(thread.join());
        }
    }
}

/// Ends the GPU process, `thread` stuck in a task past `timeout`
/// (Chromium's `DeliberatelyTerminateToRecoverFromHang`, with no dump to
/// write): at once, as its stuck thread may hold what an ordinary exit
/// would wait for. The browser hears its channel close, and starts
/// another.
pub(crate) fn hung(thread: &'static str, timeout: Duration) -> ! {
    tracing::error!(
        thread,
        ?timeout,
        "the GPU process hung: a task has run past its time, and the process ends for another \
         to be started"
    );
    ipc::platform::terminate_current_process_immediately(HUNG_EXIT)
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::time::Instant;

    use crossbeam_channel::unbounded;

    use super::*;

    /// Longer than anything here takes on a machine as busy as it gets.
    const BUSY: Duration = Duration::from_secs(30);

    const T: Duration = Duration::from_secs(25);

    fn checking(counts: Vec<u64>) -> Checks {
        Checks { timeout: T, counts }
    }

    #[test]
    fn a_thread_is_odd_in_a_task_and_even_when_idle_in_it_or_out_of_it() {
        let thread = WatchedThread::watched();
        assert!(thread.is_watched());
        assert_eq!(thread.count(), 0);
        {
            let task = thread.task();
            assert_eq!(thread.count(), 1);
            let waited = task.idle(|| thread.count());
            assert_eq!(waited, 2, "idle while it waits");
            assert_eq!(thread.count(), 3, "back in the task");
        }
        assert_eq!(thread.count(), 4, "out of it once dropped");

        let not = WatchedThread::default();
        assert!(!not.is_watched());
        let task = not.task();
        assert_eq!(task.idle(|| 7), 7);
        assert_eq!(not.count(), 0);
    }

    #[test]
    fn a_thread_in_the_same_task_as_the_check_before_is_hung() {
        let mut checks = checking(vec![0, 0]);
        // The second went into a task since: not for a whole wait yet.
        assert_eq!(checks.check(vec![0, 1], T, T, T), Checked::Wait(T));
        assert_eq!(checks.check(vec![0, 1], T, T, T), Checked::Hung(1));

        let mut checks = checking(vec![1, 2]);
        assert_eq!(checks.check(vec![1, 2], T, T, T), Checked::Hung(0));
    }

    #[test]
    fn a_thread_idle_or_through_tasks_is_not_hung() {
        let mut checks = checking(vec![0, 3]);
        // Idle the whole wait, and another task since.
        assert_eq!(checks.check(vec![0, 5], T, T, T), Checked::Wait(T));
        // Idle, after a task.
        assert_eq!(checks.check(vec![0, 6], T, T, T), Checked::Wait(T));
        assert_eq!(checks.check(vec![0, 6], T, T, T), Checked::Wait(T));
        // In a task, but not the one of the check before.
        assert_eq!(checks.check(vec![2, 7], T, T, T), Checked::Wait(T));
    }

    #[test]
    fn a_check_late_doesnt_count_what_the_threads_did() {
        let late = T + LATE + Duration::from_millis(1);
        let mut checks = checking(vec![1]);
        assert_eq!(checks.check(vec![1], T, late, late), Checked::Wait(T));
        // The next on time does, from the late one on.
        assert_eq!(checks.check(vec![1], T, T, T), Checked::Hung(0));

        // Late, but by less.
        let mut checks = checking(vec![1]);
        assert_eq!(
            checks.check(vec![1], T, T + LATE, T + LATE),
            Checked::Hung(0)
        );
    }

    #[test]
    fn after_the_machine_slept_a_check_waits_twice_as_long() {
        let slept = T + SLEPT + Duration::from_millis(1);
        let mut checks = checking(vec![1]);
        assert_eq!(checks.check(vec![1], T, T, slept), Checked::Wait(T * 2));
        // The next, as long after, does count.
        assert_eq!(checks.check(vec![1], T * 2, T * 2, T * 2), Checked::Hung(0));

        // Less than that apart is the clocks, not a sleep.
        let mut checks = checking(vec![1]);
        assert_eq!(checks.check(vec![1], T, T, T + SLEPT), Checked::Hung(0));
    }

    /// The machine awake, the clock that stands still while it sleeps and
    /// the one that counts the sleep both keep `Instant`'s time: told
    /// apart, they say it didn't sleep.
    #[test]
    fn the_two_clocks_keep_instants_time_while_the_machine_is_awake() {
        // Each reading between two `Instant`s, so however long this thread
        // is kept waiting anywhere, the time between the two readings is
        // no shorter than from after the first to before the second, and
        // no longer than from before the first to after the second.
        let before = Instant::now();
        let then = (ipc::LiveTicks::now(), CountsSleep::now());
        let after = Instant::now();
        std::thread::sleep(Duration::from_millis(50));
        let before_again = Instant::now();
        let now = (ipc::LiveTicks::now(), CountsSleep::now());
        let after_again = Instant::now();

        // The clocks' readings aren't of the same moment to the tick.
        let tick = Duration::from_millis(1);
        for passed in [now.0.saturating_since(then.0), now.1.since(then.1)] {
            assert!(
                passed + tick >= before_again.duration_since(after),
                "{passed:?}"
            );
            assert!(
                passed <= after_again.duration_since(before) + tick,
                "{passed:?}"
            );
        }
        // Nothing before an earlier reading.
        assert_eq!(then.0.saturating_since(now.0), Duration::ZERO);
        assert_eq!(then.1.since(now.1), Duration::ZERO);
    }

    #[test]
    fn the_watchdog_names_a_thread_stuck_in_a_task_and_stops() {
        let idle = WatchedThread::watched();
        let stuck = WatchedThread::watched();
        let (heard, hung) = unbounded();
        let watchdog = GpuWatchdog::start(
            Duration::from_millis(20),
            vec![("idle", idle.clone()), ("stuck", stuck.clone())],
            move |thread| heard.send(thread).unwrap(),
        )
        .unwrap();
        let (go, stop) = bounded::<()>(0);
        let waiting = std::thread::spawn(move || {
            let task = idle.task();
            task.idle(|| stop.recv())
        });
        let _task = stuck.task();
        assert_eq!(hung.recv_timeout(BUSY), Ok("stuck"));
        assert!(hung.try_recv().is_err(), "once");
        drop(go);
        assert!(waiting.join().unwrap().is_err());
        drop(watchdog);
    }

    #[test]
    fn a_watchdog_dropped_stops_at_once() {
        let watchdog = GpuWatchdog::start(BUSY, vec![], |_| {}).unwrap();
        let asked = Instant::now();
        drop(watchdog);
        assert!(asked.elapsed() < BUSY, "not after its wait");
    }

    /// Set in the test run that is to be a process that hangs.
    const HANGS: &str = "MACHOPO_TEST_GPU_WATCHDOG_HANGS";

    /// The process that hangs: a thread stuck in a task, watched as the
    /// GPU process's are. Without `HANGS` (the test run itself) it does
    /// nothing.
    #[test]
    fn hanging() {
        if std::env::var_os(HANGS).is_none() {
            return;
        }
        let stuck = WatchedThread::watched();
        let timeout = Duration::from_millis(50);
        let _watchdog =
            GpuWatchdog::start(timeout, vec![("stuck", stuck.clone())], move |thread| {
                hung(thread, timeout)
            })
            .unwrap();
        let _task = stuck.task();
        std::thread::sleep(BUSY);
        std::process::exit(0);
    }

    #[test]
    fn a_process_stuck_in_a_task_ends_as_hung() {
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "gpu_watchdog::tests::hanging",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(HANGS, "1")
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(HUNG_EXIT));
    }
}
