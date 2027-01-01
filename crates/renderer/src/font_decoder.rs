//! Dedicated lazy background thread for decoding and validating `@font-face`
//! web font containers inside the sandboxed renderer process.
//!
//! Kept separate from `style::StylePool` (so large decompressions never stall
//! parallel style recalc) and from `CanvasEncoder` (whose single FIFO queue
//! performs blocking waits on canvas raster for `toBlob()`). No OS thread is
//! spawned until a document actually triggers a remote web font decode.

use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use base::memory::{self, Part};

use crate::task_queue::MainThreadScheduler;

struct DecodeJob {
    id: u64,
    bytes: Vec<u8>,
    to_main: Arc<MainThreadScheduler>,
}

struct DecoderThread {
    sender: Option<mpsc::Sender<DecodeJob>>,
    handle: Option<JoinHandle<()>>,
}

/// Process-wide lazy web font decoder worker owned by the renderer main thread.
pub(crate) struct FontDecoder {
    to_main: Arc<MainThreadScheduler>,
    thread: Mutex<Option<DecoderThread>>,
}

impl FontDecoder {
    pub(crate) fn new(to_main: Arc<MainThreadScheduler>) -> Self {
        Self {
            to_main,
            thread: Mutex::new(None),
        }
    }

    /// Enqueues raw fetched `bytes` for decoding under `id`, posting
    /// `MainThreadTask::FontDecoded` back to the renderer main thread.
    pub(crate) fn send(&self, id: u64, bytes: Vec<u8>) {
        let job = DecodeJob {
            id,
            bytes,
            to_main: Arc::clone(&self.to_main),
        };
        let mut slot = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
        let thread = slot.get_or_insert_with(spawn_decoder);
        if let Some(sender) = &thread.sender {
            if let Err(mpsc::SendError(job)) = sender.send(job) {
                job.to_main.post_font_decoded(job.id, None);
            }
        } else {
            job.to_main.post_font_decoded(job.id, None);
        }
    }
}

impl Drop for FontDecoder {
    fn drop(&mut self) {
        let mut slot = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(mut thread) = slot.take() {
            thread.sender.take();
            if let Some(handle) = thread.handle.take() {
                drop(handle.join());
            }
        }
    }
}

fn spawn_decoder() -> DecoderThread {
    let (sender, receiver) = mpsc::channel();
    match std::thread::Builder::new()
        .name("FontDecoder".into())
        .spawn(move || {
            let _part = memory::part(Part::Fonts);
            run(&receiver)
        }) {
        Ok(handle) => DecoderThread {
            sender: Some(sender),
            handle: Some(handle),
        },
        Err(_) => DecoderThread {
            sender: None,
            handle: None,
        },
    }
}

fn run(receiver: &Receiver<DecodeJob>) {
    while let Ok(job) = receiver.recv() {
        let decoded = text::decode_web_font(&job.bytes)
            .ok()
            .map(|font| font.bytes);
        job.to_main.post_font_decoded(job.id, decoded);
    }
}
