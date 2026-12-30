//! Per-thread pull-driven manager for streaming `fetch()` response bodies
//! (analogous to Blink's `DataPipeBytesConsumer` paired with
//! `FetchManager::Loader`'s `OnComplete` rendezvous).
//!
//! Shared between `CrRendererMain` and dedicated/shared worker threads. Bytes
//! remain buffered inside each `ipc::data_pipe::Consumer` until script pulls
//! through [`dom_api::StreamSink::pull_fetch_stream`], exerting end-to-end
//! backpressure without risking unbounded heap growth. `Read::Done` waits to
//! rendezvous with `RendererMsg::ResourceComplete` so transport or decoding
//! failures are never reported as a clean EOF.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use bytes::Bytes;
use dom_api::{StreamPullResult, StreamReadEvent};
use ipc::data_pipe::{Consumer, Read};
use protocol::network::{CompletionStatus, ResponseHead};

use crate::resource_timing::LoadEnd;

/// Terminal record emitted at most once per registered stream so callers (such
/// as the main thread's DevTools `NetworkAgent`) can finalize timing and
/// captured body bytes outside any `RefCell` borrow.
#[derive(Debug)]
pub(crate) struct FetchStreamFinished {
    pub(crate) request_id: u64,
    pub(crate) head: Box<ResponseHead>,
    /// `None` when cancelled before `ResourceComplete` arrived.
    pub(crate) status: Option<CompletionStatus>,
    /// Populated solely when `record_for_devtools` was `true` at registration.
    pub(crate) devtools_bytes: Vec<Bytes>,
}

impl FetchStreamFinished {
    /// How its load ended, for `performance`: one that script let go of before
    /// its end ends as it does.
    pub(crate) fn end(&self) -> LoadEnd<'_> {
        match &self.status {
            Some(status) => LoadEnd::of_stream(&self.head, status),
            None => LoadEnd::stopped(Some(&self.head)),
        }
    }
}

/// Outcome of delivering `RendererMsg::ResourceComplete` to
/// [`FetchStreamManager::on_complete`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FetchCompleteOutcome {
    /// `stream_id` is not registered as an active pull-driven fetch stream.
    Unknown,
    /// Status recorded; either no pull is parked yet or unread pipe bytes stay
    /// buffered ahead of a clean EOF.
    Deferred,
    /// Stream reached a terminal state while a pull was parked.
    Ready(StreamReadEvent),
}

enum CompletionState {
    Pending,
    Status(CompletionStatus),
    Reported { ok: bool },
}

struct ActiveFetchStream {
    head: Option<Box<ResponseHead>>,
    body_pipe: Option<Consumer>,
    buffered: VecDeque<Bytes>,
    completion: CompletionState,
    pending_max: Option<usize>,
    devtools_bytes: Vec<Bytes>,
    record_for_devtools: bool,
}

impl ActiveFetchStream {
    fn completion_ok(&self) -> Option<bool> {
        match &self.completion {
            CompletionState::Pending => None,
            CompletionState::Status(status) => Some(status.error.is_none()),
            CompletionState::Reported { ok } => Some(*ok),
        }
    }

    fn is_complete(&self) -> bool {
        !matches!(self.completion, CompletionState::Pending)
    }

    fn take_finished(&mut self, request_id: u64) -> Option<FetchStreamFinished> {
        let head = self.head.take()?;
        let status = match std::mem::replace(&mut self.completion, CompletionState::Pending) {
            CompletionState::Pending => None,
            CompletionState::Status(status) => {
                self.completion = CompletionState::Reported {
                    ok: status.error.is_none(),
                };
                Some(status)
            }
            CompletionState::Reported { ok } => {
                self.completion = CompletionState::Reported { ok };
                return None;
            }
        };
        Some(FetchStreamFinished {
            request_id,
            head,
            status,
            devtools_bytes: std::mem::take(&mut self.devtools_bytes),
        })
    }

    /// Drains an already-completed pipe when DevTools recording is enabled so
    /// `Network.loadingFinished` and `getResponseBody` do not stall waiting for
    /// script to consume an ignored `Response`, while keeping the `Bytes`
    /// handles queued for a subsequent pull.
    fn drain_completed_for_devtools(&mut self) -> bool {
        let Some(ok) = self.completion_ok() else {
            return false;
        };
        if !self.record_for_devtools || self.head.is_none() {
            return false;
        }
        if !ok {
            return true;
        }
        while let Some(pipe) = self.body_pipe.as_mut() {
            match pipe.read(usize::MAX) {
                Read::Data(bytes) => {
                    if !bytes.is_empty() {
                        self.devtools_bytes.push(bytes.clone());
                        self.buffered.push_back(bytes);
                    }
                }
                Read::Empty => return false,
                Read::Done => {
                    self.body_pipe = None;
                }
            }
        }
        true
    }
}

type CancelFn = Rc<dyn Fn(u64)>;
type FinishFn = Rc<dyn Fn(FetchStreamFinished)>;

struct TerminalCallbacks {
    cancel_id: Option<(CancelFn, u64)>,
    finished: Option<(FinishFn, FetchStreamFinished)>,
}

impl TerminalCallbacks {
    const fn none() -> Self {
        Self {
            cancel_id: None,
            finished: None,
        }
    }

    fn run(self) {
        if let Some((cancel, id)) = self.cancel_id {
            cancel(id);
        }
        if let Some((on_finish, record)) = self.finished {
            on_finish(record);
        }
    }
}

/// Single-threaded owner of open pull-driven `fetch()` response body pipes.
/// Wrapped in `Rc<RefCell<_>>` solely so the thread-local [`dom_api::StreamSink`]
/// bridge can synchronously poll and cancel entries; borrows are always dropped
/// before firing cancellation or completion callbacks.
pub(crate) struct FetchStreamManager {
    wake: Arc<dyn Fn(u64) + Send + Sync>,
    cancel_resource: CancelFn,
    on_finish: FinishFn,
    active: HashMap<u64, ActiveFetchStream>,
}

impl FetchStreamManager {
    pub(crate) fn new(
        wake: Arc<dyn Fn(u64) + Send + Sync>,
        cancel_resource: impl Fn(u64) + 'static,
        on_finish: impl Fn(FetchStreamFinished) + 'static,
    ) -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            wake,
            cancel_resource: Rc::new(cancel_resource),
            on_finish: Rc::new(on_finish),
            active: HashMap::new(),
        }))
    }

    /// Registers an open `body_pipe` under `stream_id` without consuming any
    /// buffered bytes until the downstream stream invokes `pull_stream`.
    pub(crate) fn register(
        this: &Rc<RefCell<Self>>,
        stream_id: u64,
        head: Box<ResponseHead>,
        mut body_pipe: Consumer,
        record_for_devtools: bool,
    ) {
        let replaced = {
            let mut mgr = this.borrow_mut();
            let replaced = mgr.cancel_stream_locked(stream_id);
            let wake = Arc::clone(&mgr.wake);
            body_pipe.watch(move || wake(stream_id));
            mgr.active.insert(
                stream_id,
                ActiveFetchStream {
                    head: Some(head),
                    body_pipe: Some(body_pipe),
                    buffered: VecDeque::new(),
                    completion: CompletionState::Pending,
                    pending_max: None,
                    devtools_bytes: Vec::new(),
                    record_for_devtools,
                },
            );
            replaced
        };
        replaced.run();
    }

    /// Returns whether `stream_id` is currently tracked as an active stream.
    pub(crate) fn contains(&self, stream_id: u64) -> bool {
        self.active.contains_key(&stream_id)
    }

    /// Polls up to `max_bytes` for `stream_id`, firing terminal callbacks only
    /// after releasing the internal borrow.
    pub(crate) fn pull_stream(
        this: &Rc<RefCell<Self>>,
        stream_id: u64,
        max_bytes: usize,
    ) -> StreamPullResult {
        let (result, callbacks) = this.borrow_mut().pull_stream_locked(stream_id, max_bytes);
        callbacks.run();
        result
    }

    /// Serves a parked pull when woken by `Consumer::watch`, leaving buffered
    /// bytes untouched while no pull is waiting (except to flush an already
    /// completed stream for DevTools recording).
    pub(crate) fn drain(this: &Rc<RefCell<Self>>, stream_id: u64) -> Option<StreamReadEvent> {
        let (pending_max, callbacks) = {
            let mut mgr = this.borrow_mut();
            let entry = mgr.active.get_mut(&stream_id)?;
            if let Some(max_bytes) = entry.pending_max {
                (Some(max_bytes), TerminalCallbacks::none())
            } else if entry.drain_completed_for_devtools() {
                let finished = entry
                    .take_finished(stream_id)
                    .map(|record| (Rc::clone(&mgr.on_finish), record));
                (
                    None,
                    TerminalCallbacks {
                        cancel_id: None,
                        finished,
                    },
                )
            } else {
                (None, TerminalCallbacks::none())
            }
        };
        callbacks.run();
        StreamReadEvent::from_pull(Self::pull_stream(this, stream_id, pending_max?))
    }

    /// Records `RendererMsg::ResourceComplete` for `stream_id`. Failed loads
    /// drop any unread `body_pipe` immediately so truncation or decode errors
    /// surface without stalling behind incomplete data. `on_finish` is told
    /// now, not when script has read the body.
    pub(crate) fn on_complete(
        this: &Rc<RefCell<Self>>,
        stream_id: u64,
        status: CompletionStatus,
    ) -> FetchCompleteOutcome {
        let (outcome, callbacks) = this.borrow_mut().on_complete_locked(stream_id, status);
        callbacks.run();
        outcome
    }

    /// Cancels `stream_id` immediately, dropping its pipe consumer, issuing
    /// `cancel_resource` if `ResourceComplete` has not yet arrived, and firing
    /// `on_finish` once.
    pub(crate) fn cancel_stream(this: &Rc<RefCell<Self>>, stream_id: u64) {
        let callbacks = this.borrow_mut().cancel_stream_locked(stream_id);
        callbacks.run();
    }

    fn finish_removed(
        &self,
        stream_id: u64,
        mut entry: ActiveFetchStream,
        send_cancel: bool,
    ) -> TerminalCallbacks {
        TerminalCallbacks {
            cancel_id: send_cancel.then(|| (Rc::clone(&self.cancel_resource), stream_id)),
            finished: entry
                .take_finished(stream_id)
                .map(|record| (Rc::clone(&self.on_finish), record)),
        }
    }

    fn pull_stream_locked(
        &mut self,
        stream_id: u64,
        max_bytes: usize,
    ) -> (StreamPullResult, TerminalCallbacks) {
        if max_bytes == 0 {
            return (
                StreamPullResult::Error,
                self.cancel_stream_locked(stream_id),
            );
        }
        enum Step {
            Chunk(Vec<u8>),
            Pending,
            Finish(bool),
        }
        let step = {
            let Some(entry) = self.active.get_mut(&stream_id) else {
                return (StreamPullResult::Error, TerminalCallbacks::none());
            };
            let mut buffered_chunk = None;
            while let Some(front) = entry.buffered.front_mut() {
                if front.is_empty() {
                    entry.buffered.pop_front();
                    continue;
                }
                let take = max_bytes.min(front.len());
                let chunk = front.split_to(take);
                if front.is_empty() {
                    entry.buffered.pop_front();
                }
                buffered_chunk = Some(chunk);
                break;
            }
            if let Some(chunk) = buffered_chunk {
                entry.pending_max = None;
                Step::Chunk(Vec::from(chunk))
            } else if let Some(pipe) = entry.body_pipe.as_mut() {
                match pipe.read(max_bytes) {
                    Read::Data(bytes) => {
                        if entry.record_for_devtools && !bytes.is_empty() {
                            entry.devtools_bytes.push(bytes.clone());
                        }
                        entry.pending_max = None;
                        Step::Chunk(Vec::from(bytes))
                    }
                    Read::Empty => {
                        entry.pending_max = Some(max_bytes);
                        Step::Pending
                    }
                    Read::Done => {
                        entry.body_pipe = None;
                        match entry.completion_ok() {
                            Some(ok) => Step::Finish(ok),
                            None => {
                                entry.pending_max = Some(max_bytes);
                                Step::Pending
                            }
                        }
                    }
                }
            } else {
                match entry.completion_ok() {
                    Some(ok) => Step::Finish(ok),
                    None => {
                        entry.pending_max = Some(max_bytes);
                        Step::Pending
                    }
                }
            }
        };
        match step {
            Step::Chunk(bytes) => (StreamPullResult::Chunk(bytes), TerminalCallbacks::none()),
            Step::Pending => (StreamPullResult::Pending, TerminalCallbacks::none()),
            Step::Finish(ok) => {
                let callbacks = self
                    .active
                    .remove(&stream_id)
                    .map_or_else(TerminalCallbacks::none, |entry| {
                        self.finish_removed(stream_id, entry, false)
                    });
                let result = if ok {
                    StreamPullResult::Eof
                } else {
                    StreamPullResult::Error
                };
                (result, callbacks)
            }
        }
    }

    fn on_complete_locked(
        &mut self,
        stream_id: u64,
        status: CompletionStatus,
    ) -> (FetchCompleteOutcome, TerminalCallbacks) {
        let (failed, ready, finished) = {
            let Some(entry) = self.active.get_mut(&stream_id) else {
                return (FetchCompleteOutcome::Unknown, TerminalCallbacks::none());
            };
            let failed = status.error.is_some();
            if failed {
                entry.body_pipe = None;
                entry.buffered.clear();
            }
            entry.completion = CompletionState::Status(status);
            let ready = entry.pending_max.is_some()
                && (failed || (entry.buffered.is_empty() && entry.body_pipe.is_none()));
            // The load is over whether script reads the body or not: what is
            // left of it is in the pipe (Blink reads an ignored one to its end
            // too, by its `BufferingBytesConsumer`). Only a record for
            // DevTools waits for the body.
            let finished =
                if !ready && (!entry.record_for_devtools || entry.drain_completed_for_devtools()) {
                    entry
                        .take_finished(stream_id)
                        .map(|record| (Rc::clone(&self.on_finish), record))
                } else {
                    None
                };
            (failed, ready, finished)
        };
        if !ready {
            return (
                FetchCompleteOutcome::Deferred,
                TerminalCallbacks {
                    cancel_id: None,
                    finished,
                },
            );
        }
        let callbacks = self
            .active
            .remove(&stream_id)
            .map_or_else(TerminalCallbacks::none, |entry| {
                self.finish_removed(stream_id, entry, false)
            });
        let event = if failed {
            StreamReadEvent::Error
        } else {
            StreamReadEvent::Eof
        };
        (FetchCompleteOutcome::Ready(event), callbacks)
    }

    fn cancel_stream_locked(&mut self, stream_id: u64) -> TerminalCallbacks {
        let Some(entry) = self.active.remove(&stream_id) else {
            return TerminalCallbacks::none();
        };
        let send_cancel = !entry.is_complete();
        self.finish_removed(stream_id, entry, send_cancel)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use ipc::TimeTicks;
    use protocol::network::{NetError, NetErrorCode};

    use super::*;

    fn test_head() -> Box<ResponseHead> {
        Box::new(ResponseHead {
            url: "https://example.test/stream".to_owned(),
            status: 200,
            status_text: "OK".to_owned(),
            redirected: false,
            tainting: protocol::network::ResponseTainting::Basic,
            mime_type: "text/plain".to_owned(),
            charset: None,
            headers: Vec::new(),
            timing: None,
            remote_address: None,
            protocol: "http/1.1".to_owned(),
            encoded_headers_length: 0,
            cache_state: protocol::network::CacheState::NotCached,
            fresh_until: None,
            timing_allow_passed: false,
            effective_referrer: None,
            permanent_redirect_url: None,
            activate_storage_access_load: false,
        })
    }

    fn ok_status() -> CompletionStatus {
        CompletionStatus {
            error: None,
            encoded_body_length: 5,
            decoded_body_length: 5,
            completion_time: TimeTicks::now(),
        }
    }

    fn err_status() -> CompletionStatus {
        CompletionStatus {
            error: Some(NetError::new(NetErrorCode::Failed, "truncated")),
            encoded_body_length: 2,
            decoded_body_length: 2,
            completion_time: TimeTicks::now(),
        }
    }

    struct Harness {
        mgr: Rc<RefCell<FetchStreamManager>>,
        sink: Box<dyn dom_api::StreamSink>,
        woken: Arc<Mutex<Vec<u64>>>,
        cancelled: Rc<RefCell<Vec<u64>>>,
        finished: Rc<RefCell<Vec<FetchStreamFinished>>>,
    }

    impl Harness {
        fn new() -> Self {
            let woken = Arc::new(Mutex::new(Vec::new()));
            let woken_cb = Arc::clone(&woken);
            let cancelled = Rc::new(RefCell::new(Vec::new()));
            let cancelled_cb = Rc::clone(&cancelled);
            let finished = Rc::new(RefCell::new(Vec::new()));
            let finished_cb = Rc::clone(&finished);
            let mgr = FetchStreamManager::new(
                Arc::new(move |id| woken_cb.lock().unwrap().push(id)),
                move |id| cancelled_cb.borrow_mut().push(id),
                move |rec| finished_cb.borrow_mut().push(rec),
            );
            let (tx, _rx) = crossbeam_channel::unbounded();
            let transport = Arc::new(crate::blob::RendererBlobTransport::new(
                tx.into(),
                Arc::default(),
            ));
            let blob_readers = crate::blob::BlobReaderManager::new(
                transport,
                None,
                Arc::new(|_| {}),
                Box::new(|_, _| {}),
            );
            let sink = crate::blob::RendererStreamSink::boxed(
                &blob_readers,
                &mgr,
                &crate::resource_timing::LoadTimings::default(),
            );
            Self {
                mgr,
                sink,
                woken,
                cancelled,
                finished,
            }
        }
    }

    #[test]
    fn backpressure_sync_drain_watch_and_done_before_complete() {
        let h = Harness::new();
        let (mut producer, consumer) = ipc::data_pipe::create(5);
        producer.try_write(Bytes::from_static(b"hello")).unwrap();
        FetchStreamManager::register(&h.mgr, 1, test_head(), consumer, true);

        // Unpulled pipe remains full even if `drain` runs on the initial wake.
        assert_eq!(FetchStreamManager::drain(&h.mgr, 1), None);
        assert_eq!(
            producer.try_write(Bytes::from_static(b"!")),
            Err(ipc::data_pipe::TryWriteError::Full)
        );

        assert_eq!(
            h.sink.pull_fetch_stream(1, 2),
            StreamPullResult::Chunk(b"he".to_vec())
        );
        assert_eq!(FetchStreamManager::drain(&h.mgr, 1), None);
        assert_eq!(
            h.sink.pull_fetch_stream(1, 3),
            StreamPullResult::Chunk(b"llo".to_vec())
        );

        // Pipe empty re-arms `Consumer::watch`; after async `drain` fulfills one
        // pull, excess buffered bytes remain unconsumed until the next pull.
        h.woken.lock().unwrap().clear();
        assert_eq!(h.sink.pull_fetch_stream(1, 1), StreamPullResult::Pending);
        producer.try_write(Bytes::from_static(b"!?")).unwrap();
        assert_eq!(h.woken.lock().unwrap().as_slice(), &[1]);
        assert_eq!(
            FetchStreamManager::drain(&h.mgr, 1),
            Some(StreamReadEvent::Chunk(b"!".to_vec()))
        );
        assert_eq!(FetchStreamManager::drain(&h.mgr, 1), None);
        assert_eq!(
            h.sink.pull_fetch_stream(1, 4),
            StreamPullResult::Chunk(b"?".to_vec())
        );

        // `Read::Done` before `ResourceComplete` parks until completion arrives.
        drop(producer);
        assert_eq!(h.sink.pull_fetch_stream(1, 4), StreamPullResult::Pending);
        assert!(h.finished.borrow().is_empty());
        assert_eq!(
            FetchStreamManager::on_complete(&h.mgr, 1, ok_status()),
            FetchCompleteOutcome::Ready(StreamReadEvent::Eof)
        );
        assert!(h.cancelled.borrow().is_empty());
        let finished = h.finished.borrow();
        assert_eq!(finished.len(), 1);
        assert_eq!(finished[0].request_id, 1);
        assert!(
            finished[0]
                .status
                .as_ref()
                .is_some_and(|s| s.error.is_none())
        );
        let captured: Vec<u8> = finished[0]
            .devtools_bytes
            .iter()
            .flat_map(|b| b.iter().copied())
            .collect();
        assert_eq!(captured, b"hello!?");
        // Removed cleanly after EOF.
        assert_eq!(h.sink.pull_fetch_stream(1, 4), StreamPullResult::Error);
    }

    #[test]
    fn complete_before_done_preserves_buffered_bytes_and_skips_devtools_when_off() {
        let h = Harness::new();
        let (mut producer, consumer) = ipc::data_pipe::create(8);
        producer.try_write(Bytes::from_static(b"abc")).unwrap();
        drop(producer);
        FetchStreamManager::register(&h.mgr, 2, test_head(), consumer, false);

        assert_eq!(
            FetchStreamManager::on_complete(&h.mgr, 2, ok_status()),
            FetchCompleteOutcome::Deferred
        );
        // It is over before script reads it, and only once.
        assert_eq!(h.finished.borrow().len(), 1);
        assert_eq!(
            h.sink.pull_fetch_stream(2, 8),
            StreamPullResult::Chunk(b"abc".to_vec())
        );
        assert_eq!(h.sink.pull_fetch_stream(2, 8), StreamPullResult::Eof);
        let finished = h.finished.borrow();
        assert_eq!(finished.len(), 1);
        assert!(finished[0].devtools_bytes.is_empty());
        drop(finished);

        // Same ordering with a parked pull before `ResourceComplete` lands with an error.
        let (producer2, consumer2) = ipc::data_pipe::create(8);
        FetchStreamManager::register(&h.mgr, 3, test_head(), consumer2, false);
        drop(producer2);
        assert_eq!(h.sink.pull_fetch_stream(3, 4), StreamPullResult::Pending);
        assert_eq!(
            FetchStreamManager::on_complete(&h.mgr, 3, err_status()),
            FetchCompleteOutcome::Ready(StreamReadEvent::Error)
        );
        assert!(h.cancelled.borrow().is_empty());
    }

    #[test]
    fn completion_error_drops_pipe_immediately_whether_parked_or_idle() {
        let h = Harness::new();
        // Idle with unread buffered data: next `pull_stream` immediately errors.
        let (mut p1, c1) = ipc::data_pipe::create(8);
        p1.try_write(Bytes::from_static(b"part")).unwrap();
        FetchStreamManager::register(&h.mgr, 4, test_head(), c1, false);
        assert_eq!(
            FetchStreamManager::on_complete(&h.mgr, 4, err_status()),
            FetchCompleteOutcome::Deferred
        );
        assert_eq!(
            p1.try_write(Bytes::from_static(b"x")),
            Err(ipc::data_pipe::TryWriteError::Closed)
        );
        assert_eq!(h.sink.pull_fetch_stream(4, 4), StreamPullResult::Error);
        assert!(h.cancelled.borrow().is_empty());
        assert_eq!(h.finished.borrow().len(), 1);

        // Parked pull on an open pipe resolves immediately with `Error`.
        let (mut p2, c2) = ipc::data_pipe::create(8);
        FetchStreamManager::register(&h.mgr, 5, test_head(), c2, false);
        assert_eq!(h.sink.pull_fetch_stream(5, 4), StreamPullResult::Pending);
        assert_eq!(
            FetchStreamManager::on_complete(&h.mgr, 5, err_status()),
            FetchCompleteOutcome::Ready(StreamReadEvent::Error)
        );
        assert_eq!(
            p2.try_write(Bytes::from_static(b"x")),
            Err(ipc::data_pipe::TryWriteError::Closed)
        );
        assert_eq!(
            FetchStreamManager::on_complete(&h.mgr, 999, ok_status()),
            FetchCompleteOutcome::Unknown
        );
    }

    #[test]
    fn cancel_zero_max_bytes_and_re_register_emit_single_finish() {
        let h = Harness::new();
        // Cancel before `ResourceComplete` sends IPC cancel and records `status: None`.
        let (mut p1, c1) = ipc::data_pipe::create(8);
        FetchStreamManager::register(&h.mgr, 6, test_head(), c1, false);
        h.sink.cancel_fetch_stream(6);
        assert_eq!(h.cancelled.borrow().as_slice(), &[6]);
        assert_eq!(
            p1.try_write(Bytes::from_static(b"x")),
            Err(ipc::data_pipe::TryWriteError::Closed)
        );
        assert_eq!(h.finished.borrow().len(), 1);
        assert!(h.finished.borrow()[0].status.is_none());
        // Duplicate cancel is a no-op.
        h.sink.cancel_fetch_stream(6);
        assert_eq!(h.finished.borrow().len(), 1);

        // Cancel after clean `ResourceComplete` (unread bytes left) omits redundant IPC cancel.
        let (mut p2, c2) = ipc::data_pipe::create(8);
        p2.try_write(Bytes::from_static(b"xy")).unwrap();
        FetchStreamManager::register(&h.mgr, 7, test_head(), c2, false);
        assert_eq!(
            FetchStreamManager::on_complete(&h.mgr, 7, ok_status()),
            FetchCompleteOutcome::Deferred
        );
        h.sink.cancel_fetch_stream(7);
        assert_eq!(h.cancelled.borrow().as_slice(), &[6]);
        assert_eq!(h.finished.borrow().len(), 2);
        assert!(h.finished.borrow()[1].status.is_some());

        // `max_bytes == 0` cancels an active stream and returns `Error`.
        let (mut p3, c3) = ipc::data_pipe::create(8);
        FetchStreamManager::register(&h.mgr, 8, test_head(), c3, false);
        assert_eq!(h.sink.pull_fetch_stream(8, 0), StreamPullResult::Error);
        assert_eq!(h.cancelled.borrow().as_slice(), &[6, 8]);
        assert_eq!(
            p3.try_write(Bytes::from_static(b"x")),
            Err(ipc::data_pipe::TryWriteError::Closed)
        );
        assert_eq!(h.finished.borrow().len(), 3);

        // Re-registering an active ID cancels the displaced stream first.
        let (mut p4, c4) = ipc::data_pipe::create(8);
        let (_, c5) = ipc::data_pipe::create(8);
        FetchStreamManager::register(&h.mgr, 9, test_head(), c4, false);
        FetchStreamManager::register(&h.mgr, 9, test_head(), c5, false);
        assert_eq!(h.cancelled.borrow().as_slice(), &[6, 8, 9]);
        assert_eq!(
            p4.try_write(Bytes::from_static(b"x")),
            Err(ipc::data_pipe::TryWriteError::Closed)
        );
        assert_eq!(h.finished.borrow().len(), 4);
    }

    #[test]
    fn callbacks_run_without_holding_manager_borrow() {
        let mgr_slot: Rc<RefCell<Option<Rc<RefCell<FetchStreamManager>>>>> =
            Rc::new(RefCell::new(None));
        let slot_cancel = Rc::clone(&mgr_slot);
        let slot_finish = Rc::clone(&mgr_slot);
        let mgr = FetchStreamManager::new(
            Arc::new(|_| {}),
            move |id| {
                // Re-entering `cancel_stream` must not panic with `BorrowMutError`.
                if let Some(m) = slot_cancel.borrow().as_ref() {
                    FetchStreamManager::cancel_stream(m, id);
                }
            },
            move |rec| {
                if let Some(m) = slot_finish.borrow().as_ref() {
                    assert_eq!(
                        FetchStreamManager::pull_stream(m, rec.request_id, 4),
                        StreamPullResult::Error
                    );
                }
            },
        );
        *mgr_slot.borrow_mut() = Some(Rc::clone(&mgr));
        let (_, consumer) = ipc::data_pipe::create(8);
        FetchStreamManager::register(&mgr, 10, test_head(), consumer, false);
        FetchStreamManager::cancel_stream(&mgr, 10);
    }

    #[test]
    fn devtools_reports_completed_unread_stream_once_and_preserves_body() {
        let h = Harness::new();
        // Immediate close before `on_complete`: DevTools finishes immediately,
        // and later pulls still receive the full body respecting `max_bytes`.
        let (mut p1, c1) = ipc::data_pipe::create(16);
        p1.try_write(Bytes::from_static(b"hello")).unwrap();
        drop(p1);
        FetchStreamManager::register(&h.mgr, 11, test_head(), c1, true);
        assert_eq!(
            FetchStreamManager::on_complete(&h.mgr, 11, ok_status()),
            FetchCompleteOutcome::Deferred
        );
        assert_eq!(h.finished.borrow().len(), 1);
        assert_eq!(
            h.finished.borrow()[0].devtools_bytes,
            vec![Bytes::from_static(b"hello")]
        );
        assert_eq!(
            h.sink.pull_fetch_stream(11, 2),
            StreamPullResult::Chunk(b"he".to_vec())
        );
        assert_eq!(
            h.sink.pull_fetch_stream(11, 8),
            StreamPullResult::Chunk(b"llo".to_vec())
        );
        assert_eq!(h.sink.pull_fetch_stream(11, 8), StreamPullResult::Eof);
        assert_eq!(h.finished.borrow().len(), 1);

        // Writer closes after `on_complete`: `drain()` finishes DevTools once.
        let (mut p2, c2) = ipc::data_pipe::create(16);
        p2.try_write(Bytes::from_static(b"ab")).unwrap();
        FetchStreamManager::register(&h.mgr, 12, test_head(), c2, true);
        assert_eq!(
            FetchStreamManager::on_complete(&h.mgr, 12, ok_status()),
            FetchCompleteOutcome::Deferred
        );
        assert_eq!(h.finished.borrow().len(), 1);
        p2.try_write(Bytes::from_static(b"cd")).unwrap();
        drop(p2);
        assert_eq!(FetchStreamManager::drain(&h.mgr, 12), None);
        assert_eq!(h.finished.borrow().len(), 2);
        let combined: Vec<u8> = h.finished.borrow()[1]
            .devtools_bytes
            .iter()
            .flat_map(|b| b.iter().copied())
            .collect();
        assert_eq!(combined, b"abcd");
        // Cancelling after DevTools completion does not emit cancel IPC or duplicate finish.
        h.sink.cancel_fetch_stream(12);
        assert!(h.cancelled.borrow().is_empty());
        assert_eq!(h.finished.borrow().len(), 2);
    }
}
