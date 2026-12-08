//! The thread canvases' `toBlob` and `OffscreenCanvas.convertToBlob` files are
//! encoded on, off the main and worker threads: one lazy thread shared across
//! the renderer process (Blink's `CanvasAsyncBlobCreator` encodes PNG in main
//! thread idle tasks and JPEG/worker calls on `worker_pool`). Callers capture
//! an immutable bitmap snapshot synchronously; a snapshot the canvas raster
//! thread fills in later is waited for here, never on the caller's thread.
//! Finished bytes are posted back to the requesting thread (`MainThreadTask::
//! CanvasEncoded` or `WorkerTask::CanvasEncoded`).

use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::thread::JoinHandle;

use canvas::export::{ExportBitmap, ImageEncoding};
use dom::CanvasEncode;

use crate::task_queue::MainThreadScheduler;
use crate::worker_thread::{WorkerScheduler, WorkerTask, post_task};

enum EncodeTarget {
    Main(Arc<MainThreadScheduler>),
    Worker(Weak<WorkerScheduler>),
}

impl EncodeTarget {
    fn deliver(self, id: u64, file: Option<Vec<u8>>) {
        match self {
            Self::Main(to_main) => to_main.post_canvas_encoded(id, file),
            Self::Worker(to_worker) => {
                if let Some(tasks) = to_worker.upgrade() {
                    post_task(&tasks, WorkerTask::CanvasEncoded { id, file });
                }
            }
        }
    }
}

struct EncodeJob {
    encode: CanvasEncode,
    target: EncodeTarget,
}

/// The process-wide lazy encoder thread shared by the main thread and workers.
pub(crate) struct CanvasEncoder {
    to_main: Arc<MainThreadScheduler>,
    thread: Mutex<Option<EncoderThread>>,
}

struct EncoderThread {
    sender: Option<mpsc::Sender<EncodeJob>>,
    handle: Option<JoinHandle<()>>,
}

impl CanvasEncoder {
    pub(crate) fn new(to_main: Arc<MainThreadScheduler>) -> Self {
        Self {
            to_main,
            thread: Mutex::new(None),
        }
    }

    /// Sends `encode` on behalf of the main thread (`toBlob` or main-thread
    /// `OffscreenCanvas.convertToBlob`).
    pub(crate) fn send(&self, encode: CanvasEncode) {
        self.send_to(encode, EncodeTarget::Main(self.to_main.clone()));
    }

    /// Sends `encode` on behalf of a worker thread (`convertToBlob`), posting
    /// the result back to `to_worker` if it is still alive.
    pub(crate) fn send_to_worker(&self, encode: CanvasEncode, to_worker: Weak<WorkerScheduler>) {
        self.send_to(encode, EncodeTarget::Worker(to_worker));
    }

    fn send_to(&self, encode: CanvasEncode, target: EncodeTarget) {
        let job = EncodeJob { encode, target };
        let sent = {
            let mut guard = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
            match ensure_thread(&mut guard) {
                Some(sender) => sender.send(job).map_err(|error| error.0),
                None => Err(job),
            }
        };
        if let Err(job) = sent {
            job.target.deliver(job.encode.id, None);
        }
    }
}

fn ensure_thread(slot: &mut Option<EncoderThread>) -> Option<&mpsc::Sender<EncodeJob>> {
    if slot.is_none() {
        let (sender, receiver) = mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("CanvasEncoder".into())
            .spawn(move || run(&receiver));
        let handle = match handle {
            Ok(handle) => handle,
            Err(error) => {
                tracing::error!(%error, "can't start the canvas encoder thread");
                return None;
            }
        };
        *slot = Some(EncoderThread {
            sender: Some(sender),
            handle: Some(handle),
        });
    }
    slot.as_ref()?.sender.as_ref()
}

impl Drop for CanvasEncoder {
    fn drop(&mut self) {
        let Some(mut thread) = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        else {
            return;
        };
        drop(thread.sender.take());
        if let Some(handle) = thread.handle.take() {
            let _ = handle.join();
        }
    }
}

fn run(receiver: &Receiver<EncodeJob>) {
    while let Ok(job) = receiver.recv() {
        let _span = trace_event::trace_event!("CanvasEncoder::encode", id = job.encode.id);
        let file = job
            .encode
            .bitmap
            .as_ref()
            .and_then(|bitmap| encode_bitmap(bitmap, job.encode.encoding));
        // Dropped if the requesting thread is shutting down.
        job.target.deliver(job.encode.id, file);
    }
}

/// `bitmap` as a file of `encoding`, its pixels waited for (Blink's
/// `ImageEncoder`): `None` if they never came, or can't be encoded.
pub(crate) fn encode_bitmap(bitmap: &ExportBitmap, encoding: ImageEncoding) -> Option<Vec<u8>> {
    if !bitmap.pixels.wait_ready() {
        return None;
    }
    let pixels = bitmap.pixels.as_bytes();
    let size = gfx::Size::new(bitmap.size.0, bitmap.size.1);
    match encoding {
        ImageEncoding::Png => raster::encode_png(pixels, size, bitmap.opaque),
        ImageEncoding::Jpeg { quality } => {
            raster::encode_jpeg(pixels, size, bitmap.opaque, quality)
        }
    }
}
