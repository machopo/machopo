//! Per-thread renderer `EventSource` stream manager (analogous to Blink's
//! `EventSource` resource client paired with `DataPipeBytesConsumer`).
//!
//! Shared between `CrRendererMain` (`Window` realms) and dedicated/shared
//! worker threads. Drives `RendererHostMsg::FetchResource` with
//! `stream_response: true`, reads bounded chunks (`BYTES_PER_TASK`) from each
//! `ipc::data_pipe::Consumer` so SSE floods cannot starve the thread's event
//! loop, and rendezvous `Read::Done` with `RendererMsg::ResourceComplete` so
//! transport errors are never mistaken for clean EOF.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use bytes::Bytes;
use dom::EventSourceCommand;
use ipc::data_pipe::{Consumer, Read};
use protocol::WorkerToken;
use protocol::control_channel::BrowserSender;
use protocol::network::{
    CompletionStatus, CredentialsMode, EventSourceRequest, LoadFlags, NetError, NetErrorCode,
    RedirectMode, RequestDestination, RequestMode, ResourceRequest, ResponseHead,
};
use protocol::renderer::RendererHostMsg;

use crate::resource_timing::{AskedResource, LoadEnd, LoadTimings};

/// Maximum bytes drained per `EventSourceReadable` turn so a high-throughput
/// stream yields between chunks instead of starving timers and UI tasks.
const BYTES_PER_TASK: usize = 64 * 1024;

/// Single step produced by [`EventSourceManager::drain_step`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum EventSourceDrainEvent {
    Chunk {
        connection_id: u64,
        bytes: Bytes,
    },
    Complete {
        connection_id: u64,
        status: CompletionStatus,
    },
    Pending,
}

struct ActiveEventSource {
    request_id: u64,
    /// Its response's, if that came: what `performance` tells of it as it
    /// ends.
    head: Option<Box<ResponseHead>>,
    body_pipe: Option<Consumer>,
    completion: Option<CompletionStatus>,
}

/// Manages active `EventSource` streams for a single renderer thread (either
/// the main thread or one worker thread). Wrapped in `Rc<RefCell<Self>>` so
/// the synchronous [`dom::DomSink`] installed on the same thread can start and
/// cancel fetches immediately without touching `Dom` re-entrantly.
pub(crate) struct EventSourceManager {
    to_browser: BrowserSender,
    /// `None` on the main thread; `Some((token, creator_loader))` inside workers.
    worker: Option<(WorkerToken, u64)>,
    next_request_id: Box<dyn Fn() -> u64>,
    wake_readable: Arc<dyn Fn(u64) + Send + Sync>,
    wake_local: Box<dyn Fn()>,
    by_connection: HashMap<u64, ActiveEventSource>,
    by_request: HashMap<u64, u64>,
    local_completions: Vec<(u64, CompletionStatus)>,
    local_wake_pending: bool,
    /// The thread's, which each connection is one of.
    loads: LoadTimings,
}

impl EventSourceManager {
    pub(crate) fn new(
        to_browser: BrowserSender,
        worker: Option<(WorkerToken, u64)>,
        next_request_id: Box<dyn Fn() -> u64>,
        wake_readable: Arc<dyn Fn(u64) + Send + Sync>,
        wake_local: Box<dyn Fn()>,
        loads: LoadTimings,
    ) -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            to_browser,
            worker,
            next_request_id,
            wake_readable,
            wake_local,
            by_connection: HashMap::new(),
            by_request: HashMap::new(),
            local_completions: Vec::new(),
            local_wake_pending: false,
            loads,
        }))
    }

    /// Handles an immediate command emitted by the DOM layer. Never re-enters
    /// `Dom`; synthetic local failures are buffered in `local_completions` and
    /// drained via `wake_local`.
    pub(crate) fn handle_command(&mut self, command: EventSourceCommand) {
        match command {
            EventSourceCommand::Connect {
                connection_id,
                document,
                loader,
                url,
                with_credentials,
                last_event_id,
                initiator,
                referrer,
                referrer_policy,
                upgrade_if_insecure,
            } => {
                let Some((resolved_loader, worker)) = (match self.worker {
                    Some((token, worker_loader)) => Some((worker_loader, Some(token))),
                    None => loader
                        .filter(|&doc_loader| doc_loader != 0)
                        .map(|doc_loader| (doc_loader, None)),
                }) else {
                    self.push_local_failure(
                        connection_id,
                        NetError::new(NetErrorCode::Aborted, "EventSource has no active loader"),
                    );
                    return;
                };
                let Ok(mut request) = ResourceRequest::try_new(&url, RequestDestination::Empty)
                else {
                    self.push_local_failure(
                        connection_id,
                        NetError::new(NetErrorCode::InvalidUrl, "URL exceeds maximum length"),
                    );
                    return;
                };
                let request_id = (self.next_request_id)();
                request.method = "GET".to_owned();
                request.mode = RequestMode::Cors;
                request.credentials = if with_credentials {
                    CredentialsMode::Include
                } else {
                    CredentialsMode::SameOrigin
                };
                request.redirect = RedirectMode::Follow;
                request.headers = vec![("Accept".to_owned(), "text/event-stream".to_owned())];
                request.initiator = Some(initiator);
                request.referrer = crate::loader::sanitize_referrer_for_request(
                    referrer.as_deref(),
                    RequestDestination::Empty,
                    request.initiator.as_deref(),
                );
                request.referrer_policy = referrer_policy;
                request.upgrade_if_insecure = upgrade_if_insecure;
                request.load_flags = LoadFlags {
                    disable_cache: true,
                    bypass_cache: true,
                    ..LoadFlags::default()
                };
                request.stream_response = true;
                request.event_source = Some(EventSourceRequest {
                    last_event_id: (!last_event_id.is_empty()
                        && EventSourceRequest::is_valid_last_event_id(&last_event_id))
                    .then_some(last_event_id),
                });
                self.by_connection.insert(
                    connection_id,
                    ActiveEventSource {
                        request_id,
                        head: None,
                        body_pipe: None,
                        completion: None,
                    },
                );
                let earlier = self.by_request.insert(request_id, connection_id);
                debug_assert!(earlier.is_none(), "request {request_id} sent twice");
                let asked = AskedResource::of(document, &url, dom::ResourceInitiator::Other);
                self.loads.sent(request_id, asked);
                let sent = self.to_browser.send(RendererHostMsg::FetchResource {
                    request_id,
                    worker,
                    loader: resolved_loader,
                    request,
                });
                // Not sent: a network error, as the browser's would be
                // (after the task, the connection's own).
                if sent.is_err() {
                    self.by_connection.remove(&connection_id);
                    self.by_request.remove(&request_id);
                    self.loads.ended(request_id, &LoadEnd::stopped(None));
                    self.push_local_failure(
                        connection_id,
                        NetError::new(NetErrorCode::Failed, url),
                    );
                }
            }
            // Its document's policy refused it as it was asked for (told
            // to the console then): it fails, and isn't tried again.
            EventSourceCommand::Refused {
                connection_id,
                document,
                url,
                reason,
            } => {
                let initiator = dom::ResourceInitiator::Other;
                self.loads
                    .refused(AskedResource::of(document, &url, initiator));
                self.push_local_failure(
                    connection_id,
                    NetError::new(crate::loader::refusal_code(reason), ""),
                );
            }
            EventSourceCommand::Cancel { connection_id } => {
                if let Some(entry) = self.by_connection.remove(&connection_id) {
                    self.by_request.remove(&entry.request_id);
                    let end = LoadEnd::stopped(entry.head.as_deref());
                    self.loads.ended(entry.request_id, &end);
                    if entry.completion.is_none() {
                        #[expect(
                            clippy::let_underscore_must_use,
                            reason = "legacy unhandled send result"
                        )]
                        let _ = self.to_browser.send(RendererHostMsg::CancelResource {
                            request_id: entry.request_id,
                            worker: self.worker.map(|(token, _)| token),
                            client_gone: false,
                        });
                    }
                }
            }
        }
    }

    /// Connection `connection_id` ends with `error`, in a task of its own.
    fn push_local_failure(&mut self, connection_id: u64, error: NetError) {
        self.local_completions.push((
            connection_id,
            CompletionStatus {
                error: Some(error),
                encoded_body_length: 0,
                decoded_body_length: 0,
                completion_time: ipc::TimeTicks::now(),
            },
        ));
        if !self.local_wake_pending {
            self.local_wake_pending = true;
            (self.wake_local)();
        }
    }

    /// Drains buffered synthetic local completions (scheduled via `wake_local`).
    pub(crate) fn take_local_completions(&mut self) -> Vec<(u64, CompletionStatus)> {
        self.local_wake_pending = false;
        std::mem::take(&mut self.local_completions)
    }

    /// Whether `request_id` belongs to an active `EventSource` fetch.
    pub(crate) fn owns_request(&self, request_id: u64) -> bool {
        self.by_request.contains_key(&request_id)
    }

    /// The response of request `request_id` came, with `head`: the connection
    /// it is for, if it is one's, to deliver it to outside any `RefCell`
    /// borrow.
    pub(crate) fn respond(&mut self, request_id: u64, head: &ResponseHead) -> Option<u64> {
        let connection_id = self.connection_for_request(request_id)?;
        let entry = self.by_connection.get_mut(&connection_id)?;
        entry.head = Some(Box::new(head.clone()));
        self.loads.responded(request_id, head);
        Some(connection_id)
    }

    /// The connection that request `request_id` is for, if it is one's.
    pub(crate) fn connection_for_request(&self, request_id: u64) -> Option<u64> {
        self.by_request.get(&request_id).copied()
    }

    /// Attaches the response `body_pipe` once `event_source_response_head`
    /// accepts a `200 text/event-stream` response, and registers its
    /// readable waker, which schedules a drain pass at once if the pipe has
    /// something to read (or has ended) already.
    pub(crate) fn attach_pipe(&mut self, connection_id: u64, mut body_pipe: Consumer) {
        let Some(entry) = self.by_connection.get_mut(&connection_id) else {
            return;
        };
        let wake = Arc::clone(&self.wake_readable);
        body_pipe.watch(move || wake(connection_id));
        entry.body_pipe = Some(body_pipe);
    }

    /// Reads at most [`BYTES_PER_TASK`] bytes from `connection_id`'s pipe (or
    /// resolves a completed stream once `Read::Done` and `ResourceComplete`
    /// have both arrived).
    pub(crate) fn drain_step(&mut self, connection_id: u64) -> EventSourceDrainEvent {
        let Some(entry) = self.by_connection.get_mut(&connection_id) else {
            return EventSourceDrainEvent::Pending;
        };
        if let Some(pipe) = entry.body_pipe.as_mut() {
            match pipe.read(BYTES_PER_TASK) {
                Read::Data(bytes) => {
                    // Re-arm a follow-up drain task so buffered bytes or EOF
                    // remaining in the pipe continue draining without needing
                    // another producer write edge.
                    (self.wake_readable)(connection_id);
                    if bytes.is_empty() {
                        EventSourceDrainEvent::Pending
                    } else {
                        EventSourceDrainEvent::Chunk {
                            connection_id,
                            bytes,
                        }
                    }
                }
                Read::Empty => {
                    if entry
                        .completion
                        .as_ref()
                        .is_some_and(|status| status.error.is_some())
                    {
                        let request_id = entry.request_id;
                        let status = entry.completion.take();
                        self.by_connection.remove(&connection_id);
                        self.by_request.remove(&request_id);
                        if let Some(status) = status {
                            return EventSourceDrainEvent::Complete {
                                connection_id,
                                status,
                            };
                        }
                    }
                    EventSourceDrainEvent::Pending
                }
                Read::Done => {
                    entry.body_pipe = None;
                    if let Some(status) = entry.completion.take() {
                        let request_id = entry.request_id;
                        self.by_connection.remove(&connection_id);
                        self.by_request.remove(&request_id);
                        EventSourceDrainEvent::Complete {
                            connection_id,
                            status,
                        }
                    } else {
                        EventSourceDrainEvent::Pending
                    }
                }
            }
        } else if let Some(status) = entry.completion.take() {
            let request_id = entry.request_id;
            self.by_connection.remove(&connection_id);
            self.by_request.remove(&request_id);
            EventSourceDrainEvent::Complete {
                connection_id,
                status,
            }
        } else {
            EventSourceDrainEvent::Pending
        }
    }

    /// Records `RendererMsg::ResourceComplete` for `request_id`. Error
    /// completions tear down any open pipe immediately and return
    /// `Some((connection_id, status))`; clean completions with an active pipe
    /// defer until `drain_step` observes `Read::Done`.
    pub(crate) fn on_complete(
        &mut self,
        request_id: u64,
        status: CompletionStatus,
    ) -> Option<(u64, CompletionStatus)> {
        let connection_id = *self.by_request.get(&request_id)?;
        let entry = self.by_connection.get_mut(&connection_id)?;
        let end = entry
            .head
            .as_deref()
            .map_or(LoadEnd::stopped(None), |head| {
                LoadEnd::of_stream(head, &status)
            });
        self.loads.ended(request_id, &end);
        if status.error.is_some() {
            entry.body_pipe = None;
        }
        if entry.body_pipe.is_none() {
            self.by_connection.remove(&connection_id);
            self.by_request.remove(&request_id);
            return Some((connection_id, status));
        }
        entry.completion = Some(status);
        (self.wake_readable)(connection_id);
        None
    }

    /// Cancels every remaining active `EventSource` fetch (called on worker or
    /// renderer shutdown).
    pub(crate) fn abort_all(&mut self) {
        let worker = self.worker.map(|(token, _)| token);
        for (_, entry) in self.by_connection.drain() {
            if entry.completion.is_none() {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "legacy unhandled send result"
                )]
                let _ = self.to_browser.send(RendererHostMsg::CancelResource {
                    request_id: entry.request_id,
                    worker,
                    client_gone: true,
                });
            }
        }
        self.by_request.clear();
        self.local_completions.clear();
        self.local_wake_pending = false;
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    use dom::{EventSourceCommand, ReferrerPolicy};
    use protocol::network::{
        CompletionStatus, CredentialsMode, NetError, NetErrorCode, RedirectMode,
        RequestDestination, RequestMode,
    };
    use protocol::renderer::RendererHostMsg;

    use super::{BYTES_PER_TASK, EventSourceDrainEvent, EventSourceManager, LoadTimings};

    struct Harness {
        mgr: Rc<RefCell<EventSourceManager>>,
        rx: crossbeam_channel::Receiver<protocol::renderer::Routed<RendererHostMsg>>,
        readable_wakes: Arc<Mutex<Vec<u64>>>,
        local_wakes: Rc<Cell<usize>>,
        loads: LoadTimings,
    }

    impl Harness {
        fn new(worker: Option<(protocol::WorkerToken, u64)>) -> Self {
            let (tx, rx) = crossbeam_channel::unbounded();
            let readable_wakes = Arc::new(Mutex::new(Vec::new()));
            let wakes_bg = Arc::clone(&readable_wakes);
            let local_wakes = Rc::new(Cell::new(0usize));
            let local_bg = Rc::clone(&local_wakes);
            let seq = Cell::new(100u64);
            let loads = LoadTimings::default();
            let mgr = EventSourceManager::new(
                tx.into(),
                worker,
                Box::new(move || {
                    let next = seq.get();
                    seq.set(next.saturating_add(1));
                    next
                }),
                Arc::new(move |id| wakes_bg.lock().unwrap().push(id)),
                Box::new(move || local_bg.set(local_bg.get().saturating_add(1))),
                loads.clone(),
            );
            Self {
                mgr,
                rx,
                readable_wakes,
                local_wakes,
                loads,
            }
        }
    }

    fn connect_cmd(
        connection_id: u64,
        loader: Option<u64>,
        last_event_id: &str,
    ) -> EventSourceCommand {
        EventSourceCommand::Connect {
            connection_id,
            document: None,
            loader,
            url: "https://example.test/events".to_owned(),
            with_credentials: true,
            last_event_id: last_event_id.to_owned(),
            initiator: "https://example.test".to_owned(),
            referrer: Some("https://example.test/index.html".to_owned()),
            referrer_policy: ReferrerPolicy::Default,
            upgrade_if_insecure: false,
        }
    }

    fn ok_status() -> CompletionStatus {
        CompletionStatus {
            error: None,
            encoded_body_length: 0,
            decoded_body_length: 0,
            completion_time: ipc::TimeTicks::now(),
        }
    }

    #[test]
    fn builds_valid_event_source_fetch_request_and_handles_missing_loader() {
        let h = Harness::new(None);
        h.mgr
            .borrow_mut()
            .handle_command(connect_cmd(1, Some(7), "evt-9"));
        let msg = h.rx.try_recv().expect("FetchResource").msg;
        match msg {
            RendererHostMsg::FetchResource {
                request_id,
                worker,
                loader,
                request,
            } => {
                assert_eq!(request_id, 100);
                assert_eq!(worker, None);
                assert_eq!(loader, 7);
                assert_eq!(request.method, "GET");
                assert_eq!(request.mode, RequestMode::Cors);
                assert_eq!(request.credentials, CredentialsMode::Include);
                assert_eq!(request.destination, RequestDestination::Empty);
                assert_eq!(request.redirect, RedirectMode::Follow);
                assert!(request.stream_response);
                assert!(request.load_flags.disable_cache);
                assert!(request.load_flags.bypass_cache);
                assert_eq!(
                    request.headers,
                    vec![("Accept".to_owned(), "text/event-stream".to_owned())]
                );
                assert_eq!(
                    request
                        .event_source
                        .as_ref()
                        .and_then(|e| e.last_event_id.as_deref()),
                    Some("evt-9")
                );
                assert!(request.is_valid_event_source_request());
            }
            other => panic!("unexpected msg: {other:?}"),
        }

        // Missing loader on main thread buffers a local Aborted completion.
        h.mgr.borrow_mut().handle_command(connect_cmd(2, None, ""));
        assert_eq!(h.local_wakes.get(), 1);
        let local = h.mgr.borrow_mut().take_local_completions();
        assert_eq!(local.len(), 1);
        assert_eq!(local[0].0, 2);
        assert_eq!(
            local[0].1.error.as_ref().map(|e| e.code),
            Some(NetErrorCode::Aborted)
        );
    }

    /// A connection whose request isn't sent ends with a network error, in
    /// a task of its own, and leaves nothing waiting.
    #[test]
    fn a_connection_not_sent_ends_with_a_network_error() {
        let Harness {
            mgr,
            rx,
            local_wakes,
            ..
        } = Harness::new(None);
        drop(rx);
        mgr.borrow_mut().handle_command(connect_cmd(1, Some(7), ""));
        assert!(!mgr.borrow().owns_request(100));
        assert_eq!(local_wakes.get(), 1);
        let local = mgr.borrow_mut().take_local_completions();
        assert!(
            matches!(
                local.as_slice(),
                [(1, CompletionStatus { error: Some(error), .. })]
                    if error.code == NetErrorCode::Failed
            ),
            "{local:?}"
        );
    }

    #[test]
    fn drains_bounded_chunks_and_rendezvous_eof_with_complete() {
        let h = Harness::new(None);
        h.mgr
            .borrow_mut()
            .handle_command(connect_cmd(1, Some(7), ""));
        let _ = h.rx.try_recv().unwrap();

        let (mut producer, consumer) = ipc::data_pipe::create(BYTES_PER_TASK * 2);
        let payload = vec![b'x'; BYTES_PER_TASK + 16];
        producer.try_write(bytes::Bytes::from(payload)).unwrap();
        drop(producer);

        h.mgr.borrow_mut().attach_pipe(1, consumer);
        // `ResourceComplete` arriving early defers until the pipe is fully drained.
        assert!(h.mgr.borrow_mut().on_complete(100, ok_status()).is_none());

        let first = h.mgr.borrow_mut().drain_step(1);
        match first {
            EventSourceDrainEvent::Chunk {
                connection_id: 1,
                bytes,
            } => assert_eq!(bytes.len(), BYTES_PER_TASK),
            other => panic!("expected first 64K chunk, got {other:?}"),
        }
        let second = h.mgr.borrow_mut().drain_step(1);
        match second {
            EventSourceDrainEvent::Chunk {
                connection_id: 1,
                bytes,
            } => assert_eq!(bytes.len(), 16),
            other => panic!("expected trailing 16B chunk, got {other:?}"),
        }
        let third = h.mgr.borrow_mut().drain_step(1);
        assert!(matches!(
            third,
            EventSourceDrainEvent::Complete {
                connection_id: 1,
                status: CompletionStatus { error: None, .. },
            }
        ));
        assert!(!h.mgr.borrow().owns_request(100));
        assert!(!h.readable_wakes.lock().unwrap().is_empty());
    }

    #[test]
    fn error_completion_drops_open_pipe_immediately_and_cancel_sends_ipc() {
        let h = Harness::new(None);
        h.mgr
            .borrow_mut()
            .handle_command(connect_cmd(1, Some(7), ""));
        let _ = h.rx.try_recv().unwrap();
        let (_producer, consumer) = ipc::data_pipe::create(1024);
        h.mgr.borrow_mut().attach_pipe(1, consumer);

        let err_status = CompletionStatus {
            error: Some(NetError::new(NetErrorCode::ConnectionReset, "reset")),
            encoded_body_length: 0,
            decoded_body_length: 0,
            completion_time: ipc::TimeTicks::now(),
        };
        assert_eq!(
            h.mgr.borrow_mut().on_complete(100, err_status.clone()),
            Some((1, err_status))
        );
        assert!(!h.mgr.borrow().owns_request(100));

        // Cancel on an active request emits `CancelResource`.
        h.mgr
            .borrow_mut()
            .handle_command(connect_cmd(2, Some(7), ""));
        let _ = h.rx.try_recv().unwrap();
        h.mgr
            .borrow_mut()
            .handle_command(EventSourceCommand::Cancel { connection_id: 2 });
        assert!(matches!(
            h.rx.try_recv().unwrap().msg,
            RendererHostMsg::CancelResource {
                request_id: 101,
                worker: None,
                client_gone: false,
            }
        ));
    }

    #[test]
    fn oversized_url_fails_locally_without_sending_ipc() {
        let h = Harness::new(None);
        let mut cmd = connect_cmd(9, Some(7), "");
        if let EventSourceCommand::Connect { url, .. } = &mut cmd {
            *url = format!("https://a.test/{}", "a".repeat(protocol::MAX_URL_BYTES));
        }
        h.mgr.borrow_mut().handle_command(cmd);
        assert!(
            h.rx.try_recv().is_err(),
            "oversized EventSource URL must not send FetchResource"
        );
        let completed = h.mgr.borrow_mut().take_local_completions();
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].0, 9);
        assert_eq!(
            completed[0].1.error.as_ref().map(|e| e.code),
            Some(NetErrorCode::InvalidUrl)
        );
    }

    /// Each connection is told of once, as it ends: with what came of it if the
    /// browser ended it, with its response alone if script closed it, with
    /// nothing if none had come; one refused, or not sent, too. None is while it
    /// is open.
    #[test]
    fn each_connection_is_told_of_as_it_ends() {
        let h = Harness::new(None);
        let command = |command| h.mgr.borrow_mut().handle_command(command);
        let told = || {
            let ended = h.loads.take_ended().into_iter();
            ended
                .map(|load| {
                    assert_eq!(load.name, "https://example.test/events");
                    assert_eq!(load.timing.initiator, dom::ResourceInitiator::Other);
                    let timing = &load.timing;
                    (timing.response_status, timing.encoded_body_size)
                })
                .collect::<Vec<_>>()
        };
        let mut head = *crate::body_collector::tests::head(&[]);
        head.timing_allow_passed = true;
        let status = |error: Option<NetErrorCode>| CompletionStatus {
            error: error.map(|code| NetError::new(code, "")),
            encoded_body_length: 9,
            ..ok_status()
        };

        // It ended whole, with its pipe unread; and with an error.
        for (connection, error) in [(1, None), (2, Some(NetErrorCode::ConnectionReset))] {
            command(connect_cmd(connection, Some(7), ""));
            let request = h.mgr.borrow().by_connection[&connection].request_id;
            let responded = h.mgr.borrow_mut().respond(request, &head);
            assert_eq!(responded, Some(connection));
            let (_producer, consumer) = ipc::data_pipe::create(64);
            h.mgr.borrow_mut().attach_pipe(connection, consumer);
            assert_eq!(told(), []);
            h.mgr.borrow_mut().on_complete(request, status(error));
            assert_eq!(told(), [(200, 9)]);
            command(EventSourceCommand::Cancel {
                connection_id: connection,
            });
            assert_eq!(told(), [], "once");
        }
        // It ended before its response, and was closed before and after.
        command(connect_cmd(3, Some(7), ""));
        let request = h.mgr.borrow().by_connection[&3].request_id;
        let failed = status(Some(NetErrorCode::Failed));
        h.mgr.borrow_mut().on_complete(request, failed);
        assert_eq!(told(), [(0, 0)]);
        for responds in [false, true] {
            command(connect_cmd(4, Some(7), ""));
            let request = h.mgr.borrow().by_connection[&4].request_id;
            if responds {
                h.mgr.borrow_mut().respond(request, &head);
            }
            command(EventSourceCommand::Cancel { connection_id: 4 });
            assert_eq!(told(), [(0, 0)]);
        }
        command(EventSourceCommand::Refused {
            connection_id: 5,
            document: None,
            url: "https://example.test/events".to_owned(),
            reason: dom::RefusalReason::Csp,
        });
        assert_eq!(told(), [(0, 0)]);
        // Another's response isn't its.
        assert_eq!(h.mgr.borrow_mut().respond(9, &head), None);

        let Harness { mgr, rx, loads, .. } = h;
        drop(rx);
        mgr.borrow_mut().handle_command(connect_cmd(6, Some(7), ""));
        assert_eq!(loads.take_ended().len(), 1, "not sent");
    }

    /// The browser follows a connection's redirects: when it did is known from
    /// its response, which was asked for as they were over.
    #[test]
    fn a_connections_redirects_are_told_of() {
        let h = Harness::new(None);
        let start = ipc::TimeTicks::now();
        h.mgr
            .borrow_mut()
            .handle_command(connect_cmd(1, Some(7), ""));
        let at = |ms| {
            start
                .checked_add(std::time::Duration::from_millis(ms))
                .unwrap()
        };
        let mut head = *crate::body_collector::tests::head(&[]);
        head.timing_allow_passed = true;
        head.redirected = true;
        head.timing = Some(protocol::network::LoadTiming {
            request_start: at(100),
            dns: None,
            connect: None,
            ssl_start: None,
            send_start: at(110),
            receive_headers_end: at(120),
            response_end: at(130),
        });
        h.mgr.borrow_mut().respond(100, &head);
        h.mgr.borrow_mut().on_complete(100, ok_status());
        let [load] = h.loads.take_ended().try_into().unwrap();
        let timing = load.timing;
        assert_eq!(timing.redirect_start, Some(0.0));
        // Asked for a moment after `start`.
        let redirect_end = timing.redirect_end.unwrap();
        assert!((50.0..=100.0).contains(&redirect_end), "{redirect_end}");
        assert_eq!(timing.fetch_start, Some(redirect_end));
    }
}
