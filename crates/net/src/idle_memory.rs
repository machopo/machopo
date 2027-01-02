//! When the network service's thread gives back the memory its allocator keeps
//! for it (`memory::collect_thread`): what it read and wrote of a page's loads
//! was largely freed by the threads it went to.

use std::sync::Arc;
use std::time::Duration;

use base::memory;
use tokio::runtime::Handle;
use tokio::sync::Notify;
use tokio::time::timeout;

/// How much the thread may do in [`memory::IDLE`] and be idle: more than its
/// timers take it, far less than a body that comes in.
const NEXT_TO_NOTHING: Duration = Duration::from_millis(1);

/// Has the thread give back its memory once it has been idle, after `worked`
/// has said that it was given something to do. What it does of itself (a
/// socket's message, a connection that closes) doesn't count, so that a thread
/// with nothing to do isn't woken to see whether it has. Runs on the thread's
/// own runtime, until that is dropped.
pub(crate) async fn collect_once_idle(worked: Arc<Notify>) {
    let metrics = Handle::current().metrics();
    loop {
        worked.notified().await;
        loop {
            let before = metrics.worker_total_busy_duration(0);
            let given_more = timeout(memory::IDLE, worked.notified()).await.is_ok();
            if given_more {
                continue;
            }
            // What ran just before this is counted once the runtime has
            // looked for more.
            tokio::task::yield_now().await;
            let busy = metrics.worker_total_busy_duration(0).saturating_sub(before);
            if busy < NEXT_TO_NOTHING {
                break;
            }
        }
        memory::collect_thread();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::thread::{self, ThreadId};
    use std::time::Instant;

    use tokio::time::sleep;

    use super::*;

    static COLLECTED: Mutex<Vec<(ThreadId, Instant)>> = Mutex::new(Vec::new());

    fn collect() {
        let now = (thread::current().id(), Instant::now());
        COLLECTED.lock().unwrap().push(now);
    }

    /// When this thread gave back its memory.
    fn collected() -> Vec<Instant> {
        let this = thread::current().id();
        let all = COLLECTED.lock().unwrap();
        let of_this = all.iter().filter(|(thread, _)| *thread == this);
        of_this.map(|(_, at)| *at).collect()
    }

    async fn once_collected(times: usize) -> Instant {
        loop {
            if let Some(at) = collected().get(times - 1) {
                return *at;
            }
            sleep(Duration::from_millis(100)).await;
        }
    }

    /// Runs `test` on a runtime as the service's, with what says that it
    /// was given something to do.
    fn on_a_service<F: Future>(test: impl FnOnce(Arc<Notify>) -> F) {
        memory::set_collector(collect);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let worked = Arc::new(Notify::new());
            tokio::spawn(collect_once_idle(Arc::clone(&worked)));
            timeout(Duration::from_secs(60), test(worked))
                .await
                .expect("it gives back its memory");
        });
    }

    #[test]
    fn a_service_idle_for_a_while_gives_back_once_for_each_time_it_worked() {
        on_a_service(async |worked| {
            // Given nothing to do, it has nothing to give back.
            sleep(2 * memory::IDLE).await;
            assert_eq!(collected(), []);
            for times in 1..=2 {
                // Several at once, and one while it waits to be idle.
                worked.notify_one();
                sleep(memory::IDLE / 2).await;
                let last = Instant::now();
                worked.notify_one();
                assert!(once_collected(times).await - last >= memory::IDLE);
                sleep(2 * memory::IDLE).await;
                assert_eq!(collected().len(), times);
            }
        });
    }

    /// What goes on of what it was given (a long body) is work too.
    #[test]
    fn a_service_at_work_is_not_idle() {
        on_a_service(async |worked| {
            worked.notify_one();
            let start = Instant::now();
            let mut last = start;
            while last - start < 3 * memory::IDLE {
                sleep(Duration::from_millis(50)).await;
                last = Instant::now();
                while last.elapsed() < 5 * NEXT_TO_NOTHING {}
            }
            assert!(once_collected(1).await - last >= memory::IDLE);
        });
    }
}
