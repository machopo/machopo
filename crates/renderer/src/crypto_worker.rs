//! Process-wide lazy background thread executing normalized Web Crypto jobs
//! (`webcrypto::execute`) inside the sandboxed renderer process.
//!
//! Modeled after [`crate::canvas_encoder::CanvasEncoder`]: no OS thread is
//! spawned until a window or worker actually invokes a `crypto.subtle`
//! operation, keeping heavy work (such as PBKDF2 or RSA key generation) off
//! main and worker event loops without competing with `style::StylePool`,
//! compositor raster threads, `FontDecoder`, or `CanvasEncoder`. Finished
//! outcomes are posted straight back to the originating `MainThreadScheduler`
//! or `WorkerScheduler` (silently discarded via `Weak::upgrade()` when a
//! worker has already exited).

use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::thread::JoinHandle;

use dom::{CryptoOutcome, CryptoSubmitter};
use webcrypto::CryptoJob;

use crate::task_queue::MainThreadScheduler;
use crate::worker_thread::{WorkerScheduler, WorkerTask, post_task};

enum CryptoTarget {
    Main(Arc<MainThreadScheduler>),
    Worker(Weak<WorkerScheduler>),
}

impl CryptoTarget {
    fn deliver(self, id: u64, outcome: CryptoOutcome) {
        match self {
            Self::Main(to_main) => to_main.post_crypto_ready(id, outcome),
            Self::Worker(to_worker) => {
                if let Some(tasks) = to_worker.upgrade() {
                    post_task(
                        &tasks,
                        WorkerTask::CryptoReady {
                            id,
                            outcome: Box::new(outcome),
                        },
                    );
                }
            }
        }
    }
}

struct QueuedJob {
    job: CryptoJob,
    target: CryptoTarget,
}

struct WorkerHandle {
    sender: Option<mpsc::Sender<QueuedJob>>,
    handle: Option<JoinHandle<()>>,
}

/// Shared lazy Web Crypto worker owned by the renderer process.
pub(crate) struct CryptoWorker {
    to_main: Arc<MainThreadScheduler>,
    thread: Mutex<Option<WorkerHandle>>,
}

impl CryptoWorker {
    pub(crate) fn new(to_main: Arc<MainThreadScheduler>) -> Self {
        Self {
            to_main,
            thread: Mutex::new(None),
        }
    }

    /// Returns a [`CryptoSubmitter`] callback forwarding jobs from the renderer
    /// main thread straight onto the lazy background thread.
    pub(crate) fn main_submitter(self: &Arc<Self>) -> CryptoSubmitter {
        let worker = Arc::clone(self);
        Box::new(move |job| {
            let target = CryptoTarget::Main(Arc::clone(&worker.to_main));
            worker.enqueue(job, target);
        })
    }

    /// Returns a [`CryptoSubmitter`] callback forwarding jobs from a dedicated
    /// or shared worker thread onto the lazy background thread.
    pub(crate) fn worker_submitter(
        self: &Arc<Self>,
        to_worker: Weak<WorkerScheduler>,
    ) -> CryptoSubmitter {
        let worker = Arc::clone(self);
        Box::new(move |job| {
            worker.enqueue(job, CryptoTarget::Worker(Weak::clone(&to_worker)));
        })
    }

    #[cfg(test)]
    fn is_spawned(&self) -> bool {
        self.thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    fn enqueue(&self, job: CryptoJob, target: CryptoTarget) {
        let queued = QueuedJob { job, target };
        let mut slot = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
        let worker = slot.get_or_insert_with(spawn_worker);
        if let Some(sender) = &worker.sender {
            if let Err(mpsc::SendError(queued)) = sender.send(queued) {
                queued.target.deliver(
                    queued.job.id,
                    Err(webcrypto::CryptoError::new(
                        webcrypto::CryptoErrorKind::Operation,
                        "Web Crypto worker thread stopped unexpectedly.",
                    )),
                );
            }
        } else {
            queued.target.deliver(
                queued.job.id,
                Err(webcrypto::CryptoError::new(
                    webcrypto::CryptoErrorKind::Operation,
                    "Failed to spawn Web Crypto worker thread.",
                )),
            );
        }
    }
}

impl Drop for CryptoWorker {
    fn drop(&mut self) {
        let mut slot = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(mut worker) = slot.take() {
            worker.sender.take();
            if let Some(handle) = worker.handle.take() {
                let _ = handle.join();
            }
        }
    }
}

fn spawn_worker() -> WorkerHandle {
    let (sender, receiver) = mpsc::channel();
    match std::thread::Builder::new()
        .name("CryptoWorker".into())
        .spawn(move || run(&receiver))
    {
        Ok(handle) => WorkerHandle {
            sender: Some(sender),
            handle: Some(handle),
        },
        Err(_) => WorkerHandle {
            sender: None,
            handle: None,
        },
    }
}

fn run(receiver: &Receiver<QueuedJob>) {
    while let Ok(queued) = receiver.recv() {
        let outcome = webcrypto::execute(queued.job.op);
        queued.target.deliver(queued.job.id, outcome);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::task_queue::{MainThreadTask, TaskQueues};

    #[test]
    fn spawns_lazily_and_delivers_digest_to_main_scheduler() {
        let scheduler = Arc::new(MainThreadScheduler::default());
        let worker = Arc::new(CryptoWorker::new(Arc::clone(&scheduler)));
        assert!(!worker.is_spawned());

        let submit = worker.main_submitter();
        submit(CryptoJob {
            id: 7,
            op: webcrypto::CryptoOp::Digest {
                algorithm: webcrypto::HashAlgorithm::Sha256,
                data: b"abc".to_vec(),
            },
        });
        assert!(worker.is_spawned());

        let task = scheduler
            .next(TaskQueues::ALL, Some(Duration::from_secs(5)))
            .expect("crypto result arrives on main scheduler");
        let MainThreadTask::CryptoReady { id, outcome } = task else {
            panic!("expected CryptoReady task");
        };
        assert_eq!(id, 7);
        let Ok(webcrypto::CryptoResult::Bytes(bytes)) = *outcome else {
            panic!("expected digest bytes");
        };
        assert_eq!(bytes.len(), 32);
        assert_eq!(bytes[0], 0xba);
        assert_eq!(bytes[31], 0xad);
    }

    #[test]
    fn worker_submitter_delivers_and_ignores_dropped_scheduler() {
        let main = Arc::new(MainThreadScheduler::default());
        let worker = Arc::new(CryptoWorker::new(main));

        let live = Arc::new(WorkerScheduler::default());
        let submit_live = worker.worker_submitter(Arc::downgrade(&live));
        submit_live(CryptoJob {
            id: 11,
            op: webcrypto::CryptoOp::Digest {
                algorithm: webcrypto::HashAlgorithm::Sha1,
                data: b"abc".to_vec(),
            },
        });
        let got = live
            .next(|_| true, Some(Duration::from_secs(5)))
            .expect("crypto result arrives on worker scheduler");
        let WorkerTask::CryptoReady { id, outcome } = got else {
            panic!("expected worker CryptoReady task");
        };
        assert_eq!(id, 11);
        let Ok(webcrypto::CryptoResult::Bytes(bytes)) = *outcome else {
            panic!("expected SHA-1 bytes");
        };
        assert_eq!(bytes.len(), 20);

        // Dropping the target scheduler before submission/delivery must not panic.
        let dead = Arc::new(WorkerScheduler::default());
        let submit_dead = worker.worker_submitter(Arc::downgrade(&dead));
        drop(dead);
        submit_dead(CryptoJob {
            id: 12,
            op: webcrypto::CryptoOp::Digest {
                algorithm: webcrypto::HashAlgorithm::Sha256,
                data: Vec::new(),
            },
        });
        drop(submit_dead);
        drop(submit_live);
        drop(worker);
    }
}
