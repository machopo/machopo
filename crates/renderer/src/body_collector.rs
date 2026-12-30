//! Bodies the renderer collects where their bytes arrive: a load whose
//! body the thread that asked takes whole (a script's, a stylesheet's, an
//! image's, `importScripts`', a sync XHR's, a worker's main script's)
//! comes as its head and the pipe its body comes through
//! (`RendererMsg::ResourceResponseHead` with `collect`, or
//! `SyncResourceResponse`, `DedicatedWorkerScript` or `CreateSharedWorker`
//! with a pipe), then how it ended (`ResourceComplete`). This reads the pipe as it fills, on
//! the thread that writes it, into one buffer, and hands the thread that
//! asked the message it waits for, the body whole, as for a body that came
//! whole: the download doesn't wait for a busy main thread, a sync wait
//! wakes once, and that thread does nothing more than for a body that came
//! whole. Chromium reads a script's or a font's body off
//! the main thread (`BackgroundURLLoader`) and a sync load's on a thread
//! of its own (`SyncLoadContext`), and hands each over once.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use ipc::data_pipe::{Consumer, Read, ReadInto};
use protocol::content_security_policy::WireCspViolations;
use protocol::network::{
    CompletionStatus, NetError, NetErrorCode, RedirectInfo, ResourceResponse, ResponseHead,
};
use protocol::renderer::{RendererMsg, SharedWorkerInit};
use protocol::{DedicatedWorkerToken, WorkerToken};

/// The longest body collected: past it the load is a network error.
/// Above what each of the body's users takes itself (V8's longest string,
/// about 2^29 characters; Chromium's 128 MiB for a font; about 1 GiB for
/// an XHR's text), so a page sees Chromium's behavior below it; a fixed
/// number, not the allocation failing, which Linux's overcommit turns into
/// the process being killed.
pub(crate) const BODY_LIMIT: usize = 1 << 30;

/// A load, as the browser's answers name it: its worker (none: the main
/// thread's) and its request id.
pub(crate) type LoadId = (Option<WorkerToken>, u64);

/// The answer the thread that asked waits for, which hands it the body
/// whole or its failure.
pub(crate) enum Answer {
    /// A `ResourceResponse`.
    Resource,
    /// A `SyncResourceResponse`, with the redirects the browser followed
    /// and what it found of the document's policies at them: the main
    /// thread's sync XHR, which waits for nothing else.
    Sync(Vec<RedirectInfo>, WireCspViolations),
    /// A `DedicatedWorkerScript`, worker `.0`'s main script, which its
    /// thread waits for before it runs anything.
    DedicatedWorkerScript(DedicatedWorkerToken),
    /// A `CreateSharedWorker`, `.0` with its script's `result` set as it is
    /// handed over: the shared worker starts with its script.
    SharedWorker(Box<SharedWorkerInit>),
}

/// The loads whose bodies are being collected.
pub(crate) struct BodyCollector {
    /// Locked, though one thread takes it in a process of its own (the IO
    /// thread, which reads the channel and writes what comes into the
    /// pipes): a pipe tells that it is readable from inside `ipc`, not
    /// through the message's delivery, and a renderer in the browser's
    /// process is delivered to and written on the senders' threads. Never
    /// the main thread's or a worker's: they see only what is handed over.
    loads: Mutex<Loads>,
    limit: usize,
}

#[derive(Default)]
struct Loads {
    collecting: HashMap<LoadId, Collecting>,
    /// The renderer ends: no body is collected from now on.
    closed: bool,
}

enum Collecting {
    Reading(Box<Reading>),
    /// Handed over as failed (past the limit) before the load ended: kept
    /// until its end comes, which is swallowed, not taken for a load of
    /// another kind's (a `fetch()`'s).
    Failed,
}

struct Reading {
    answer: Answer,
    head: Box<ResponseHead>,
    body: Vec<u8>,
    /// None once read to its end.
    pipe: Option<Consumer>,
    /// The load's good end, if it came before the pipe's.
    ended: Option<CompletionStatus>,
}

/// What reading a pipe until it is empty came to.
enum Drained {
    /// More is to come: the pipe calls again.
    Pending,
    /// The pipe's end.
    Ended,
    /// The body can't be kept.
    Failed(NetError),
}

impl Default for BodyCollector {
    fn default() -> Self {
        Self::with_limit(BODY_LIMIT)
    }
}

impl BodyCollector {
    /// One that collects no body longer than `limit`.
    pub(crate) fn with_limit(limit: usize) -> Self {
        Self {
            loads: Mutex::default(),
            limit,
        }
    }

    fn loads(&self) -> MutexGuard<'_, Loads> {
        self.loads.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts collecting load `load`'s body, for `answer`: what comes by
    /// `pipe`. `on_readable` is called (on the thread that writes the
    /// pipe) each time more of it can be read, and is to call
    /// [`read`](Self::read). What to hand over at once, if anything: a
    /// failure, no memory for the body or the body being past the limit
    /// already.
    pub(crate) fn start(
        &self,
        load: LoadId,
        answer: Answer,
        head: Box<ResponseHead>,
        mut pipe: Consumer,
        on_readable: impl Fn() + Send + Sync + 'static,
    ) -> Option<RendererMsg> {
        // Watched before it is in: a pipe readable already calls at once,
        // which mustn't find the loads locked (it finds nothing to read);
        // the read below takes what came, and asks for the next call.
        pipe.watch(on_readable);
        let mut body = Vec::new();
        // Room for all of it at once, as far as its `Content-Length` says.
        let reserved = expected_len(&head).unwrap_or(0).min(self.limit);
        let kept = body.try_reserve(reserved).map_err(|_| no_memory(&head.url));
        let mut loads = self.loads();
        if loads.closed {
            drop(loads);
            // Its writer stops as it finds the pipe gone.
            drop(pipe);
            return None;
        }
        if let Err(error) = kept {
            loads.collecting.insert(load, Collecting::Failed);
            drop(loads);
            drop(pipe);
            return Some(failed(load, answer, error));
        }
        loads.collecting.insert(
            load,
            Collecting::Reading(Box::new(Reading {
                answer,
                head,
                body,
                pipe: Some(pipe),
                ended: None,
            })),
        );
        self.read_locked(loads, load)
    }

    /// Reads what came of load `load`'s pipe: what to hand over, if the
    /// load is over.
    pub(crate) fn read(&self, load: LoadId) -> Option<RendererMsg> {
        self.read_locked(self.loads(), load)
    }

    fn read_locked(&self, mut loads: MutexGuard<'_, Loads>, load: LoadId) -> Option<RendererMsg> {
        let Some(Collecting::Reading(reading)) = loads.collecting.get_mut(&load) else {
            return None;
        };
        match drain(reading, self.limit) {
            Drained::Pending => None,
            Drained::Ended => {
                // Its end is still on its way.
                let status = reading.ended.take()?;
                let Some(Collecting::Reading(reading)) = loads.collecting.remove(&load) else {
                    return None;
                };
                drop(loads);
                let Reading {
                    answer, head, body, ..
                } = *reading;
                Some(whole(load, answer, head, body, status))
            }
            Drained::Failed(error) => {
                let ended = reading.ended.is_some();
                let Some(Collecting::Reading(reading)) = loads.collecting.remove(&load) else {
                    return None;
                };
                // A load whose good end came has nothing more to come.
                if !ended {
                    loads.collecting.insert(load, Collecting::Failed);
                }
                drop(loads);
                // Not locked, as everywhere here: freeing what it collected
                // (up to the limit) mustn't hold up the pipes' writers.
                let Reading { answer, .. } = *reading;
                Some(failed(load, answer, error))
            }
        }
    }

    /// What becomes of `msg`, a message the browser sent: the message to
    /// deliver on (itself, unless it ends a load whose body this collects;
    /// the body whole, or its failure, if it does), or none (this took
    /// it).
    pub(crate) fn on_message(&self, msg: RendererMsg) -> Option<RendererMsg> {
        let load = match &msg {
            RendererMsg::ResourceComplete {
                request_id, worker, ..
            } => (*worker, *request_id),
            RendererMsg::RequestFailed { id, worker, .. } => (*worker, *id),
            RendererMsg::TerminateSharedWorker { worker } => {
                // Its start, waiting here for its script, is let go of:
                // handed over after this, it would start the worker this
                // ends (as Chromium's ending a worker cancels its main
                // script's load). Its pipe going stops the load; the load's
                // end, after, is no one's.
                let worker = Some(WorkerToken::Shared(*worker));
                let gone: Vec<_> = self
                    .loads()
                    .collecting
                    .extract_if(|(of, _), _| *of == worker)
                    .collect();
                // Let go of outside the lock, as `close`'s are.
                drop(gone);
                return Some(msg);
            }
            _ => return Some(msg),
        };
        let mut loads = self.loads();
        let Some(collecting) = loads.collecting.remove(&load) else {
            return Some(msg);
        };
        let Collecting::Reading(mut reading) = collecting else {
            // Its failure was handed over.
            return None;
        };
        match msg {
            RendererMsg::ResourceComplete {
                status: status @ CompletionStatus { error: None, .. },
                ..
            } => {
                if reading.pipe.is_some() {
                    // The pipe's last bytes are still on their way.
                    reading.ended = Some(status);
                    loads.collecting.insert(load, Collecting::Reading(reading));
                    return None;
                }
                drop(loads);
                let Reading {
                    answer, head, body, ..
                } = *reading;
                Some(whole(load, answer, head, body, status))
            }
            RendererMsg::ResourceComplete {
                status:
                    CompletionStatus {
                        error: Some(error), ..
                    },
                ..
            } => {
                drop(loads);
                Some(failed(load, reading.answer, error))
            }
            // The load's failure, as the thread that asked takes it for
            // any load of its.
            msg => {
                drop(loads);
                drop(reading);
                Some(msg)
            }
        }
    }

    /// Lets go of every body, and of each to come: no one is to be handed
    /// one (the renderer ends). Their pipes tell their writers they went.
    pub(crate) fn close(&self) {
        let collecting = {
            let mut loads = self.loads();
            loads.closed = true;
            std::mem::take(&mut loads.collecting)
        };
        drop(collecting);
    }

    #[cfg(test)]
    pub(crate) fn len_for_testing(&self) -> usize {
        self.loads().collecting.len()
    }
}

/// The body's length as the response's `Content-Length` says, if it does:
/// before any `Content-Encoding` is undone, so no more than a hint.
fn expected_len(head: &ResponseHead) -> Option<usize> {
    let (_, value) = head
        .headers
        .iter()
        .find(|(name, _)| name == "content-length")?;
    value.trim().parse().ok()
}

/// The body is longer than `limit`, the most the renderer keeps.
fn too_long(url: &str, limit: usize) -> NetError {
    NetError::new(
        NetErrorCode::InsufficientResources,
        format!("{url}: the body is longer than the renderer keeps ({limit} bytes)"),
    )
}

/// There was no memory for the body.
fn no_memory(url: &str) -> NetError {
    NetError::new(
        NetErrorCode::InsufficientResources,
        format!("{url}: no memory for the body"),
    )
}

/// Reads `reading`'s pipe until it is empty or over, straight onto the
/// end of its body (out of the pipe's ring, with no copy of their own
/// between).
fn drain(reading: &mut Reading, limit: usize) -> Drained {
    loop {
        let Some(pipe) = reading.pipe.as_mut() else {
            return Drained::Ended;
        };
        // `body` is never longer than `limit`.
        let room = limit.saturating_sub(reading.body.len());
        let read = if room == 0 {
            // As much as may be kept: one byte more is one too many. Not
            // read onto the body, which would grow for it.
            match pipe.read(1) {
                Read::Data(_) => return Drained::Failed(too_long(&reading.head.url, limit)),
                Read::Empty => Ok(ReadInto::Empty),
                Read::Done => Ok(ReadInto::Done),
            }
        } else {
            pipe.read_into(&mut reading.body, room)
        };
        match read {
            Ok(ReadInto::Data(_)) => {}
            Ok(ReadInto::Empty) => return Drained::Pending,
            Ok(ReadInto::Done) => reading.pipe = None,
            Err(_) => return Drained::Failed(no_memory(&reading.head.url)),
        }
    }
}

/// The answer of load `load`, whose body was read whole and which ended
/// well, as `status` says: as a body that came whole is.
fn whole(
    load: LoadId,
    answer: Answer,
    mut head: Box<ResponseHead>,
    body: Vec<u8>,
    status: CompletionStatus,
) -> RendererMsg {
    // Timed to the body's end, as a body that came whole is.
    if let Some(timing) = &mut head.timing {
        timing.response_end = status.completion_time;
    }
    let response = ResourceResponse {
        head: *head,
        encoded_body_length: status.encoded_body_length,
        body: bytes::Bytes::from(body).into(),
    };
    answered(load, answer, Ok(response))
}

/// The answer of load `load`, which failed with `error`.
fn failed(load: LoadId, answer: Answer, error: NetError) -> RendererMsg {
    answered(load, answer, Err(error))
}

/// The message `answer` is, with `result`.
fn answered(
    (worker, request_id): LoadId,
    answer: Answer,
    result: Result<ResourceResponse, NetError>,
) -> RendererMsg {
    match answer {
        Answer::Resource => RendererMsg::ResourceResponse {
            request_id,
            worker,
            result,
        },
        Answer::Sync(redirects, violations) => RendererMsg::SyncResourceResponse {
            request_id,
            redirects,
            violations,
            result,
            body_pipe: None,
        },
        Answer::DedicatedWorkerScript(worker) => RendererMsg::DedicatedWorkerScript {
            request_id,
            worker,
            result,
            body_pipe: None,
        },
        Answer::SharedWorker(mut init) => {
            init.result = result;
            init.body_pipe = None;
            RendererMsg::CreateSharedWorker(init)
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Duration;

    use bytes::Bytes;
    use ipc::TimeTicks;
    use ipc::data_pipe::{self, Producer, TryWriteError};
    use protocol::network::{LoadResult, LoadTiming, ResponseTainting};
    use protocol::request::RequestFailure;

    use super::*;

    const LOAD: LoadId = (None, 7);

    pub(crate) fn head(headers: &[(&str, &str)]) -> Box<ResponseHead> {
        let at = TimeTicks::now();
        Box::new(ResponseHead {
            url: "https://a.example/big.js".to_owned(),
            status: 200,
            status_text: "OK".to_owned(),
            redirected: false,
            tainting: ResponseTainting::Basic,
            mime_type: "text/javascript".to_owned(),
            charset: None,
            headers: headers
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
            timing: Some(LoadTiming {
                request_start: at,
                dns: None,
                connect: None,
                ssl_start: None,
                send_start: at,
                receive_headers_end: at,
                response_end: at,
            }),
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

    /// Shared worker `worker`'s start, its request `request`, as the
    /// browser sends it: its script's head, the body to come.
    pub(crate) fn shared_worker_start(
        worker: protocol::SharedWorkerToken,
        request: u64,
        body_pipe: Option<data_pipe::Consumer>,
    ) -> SharedWorkerInit {
        SharedWorkerInit {
            worker,
            browser_request_id: request,
            request_url: "https://a.example/start.js".to_owned(),
            name: "named".to_owned(),
            origin: "https://a.example".to_owned(),
            owner_origin: "https://a.example".to_owned(),
            opaque: false,
            module: false,
            credentials: protocol::network::CredentialsMode::SameOrigin,
            result: Ok(protocol::network::ResourceResponse {
                head: *head(&[]),
                encoded_body_length: 0,
                body: protocol::BigBuffer::default(),
            }),
            body_pipe,
            cross_origin_isolated: false,
            is_secure_context: true,
            prohibits_mixed_security_contexts: true,
            insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            owner_insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            referrer_policy: protocol::network::ReferrerPolicy::Default,
            owner_referrer_policy: protocol::network::ReferrerPolicy::Default,
            response_referrer_policy: None,
            content_security_policies: Default::default(),
            owner_content_security_policies: Default::default(),
        }
    }

    /// A load of `collector`'s started with `first` in its pipe already:
    /// the pipe's writer, and what was handed over at once.
    fn started(
        collector: &BodyCollector,
        load: LoadId,
        first: &'static [u8],
    ) -> (Producer, Option<RendererMsg>) {
        let (mut producer, consumer) = data_pipe::create(64);
        write(&mut producer, first);
        let at_once = collector.start(load, Answer::Resource, head(&[]), consumer, || {});
        (producer, at_once)
    }

    fn write(producer: &mut Producer, bytes: &'static [u8]) {
        producer.try_write(Bytes::from_static(bytes)).unwrap();
    }

    fn complete((worker, request_id): LoadId, error: Option<NetError>) -> RendererMsg {
        RendererMsg::ResourceComplete {
            request_id,
            worker,
            status: CompletionStatus {
                error,
                encoded_body_length: 42,
                decoded_body_length: 42,
                completion_time: TimeTicks::now()
                    .checked_add(Duration::from_secs(1))
                    .unwrap(),
            },
        }
    }

    fn request_failed((worker, id): LoadId) -> RendererMsg {
        RendererMsg::RequestFailed {
            id,
            worker,
            reason: RequestFailure::Dropped,
        }
    }

    /// The result handed over for `load`.
    fn result_of(load: LoadId, msg: Option<RendererMsg>) -> LoadResult {
        match msg {
            Some(RendererMsg::ResourceResponse {
                request_id,
                worker,
                result,
            }) if (worker, request_id) == load => result,
            other => panic!("not load {load:?}'s answer: {other:?}"),
        }
    }

    fn failure_of(load: LoadId, msg: Option<RendererMsg>) -> NetError {
        match result_of(load, msg) {
            Err(error) => error,
            Ok(response) => panic!("not a failure: {:?}", response.body),
        }
    }

    /// The pipe's reader went.
    fn dropped(producer: &mut Producer) -> bool {
        producer.try_write(Bytes::from_static(b"z")) == Err(TryWriteError::Closed)
    }

    #[test]
    fn a_body_read_to_its_end_is_handed_over_as_its_end_comes() {
        let collector = BodyCollector::default();
        let (mut producer, at_once) = started(&collector, LOAD, b"ab");
        assert!(at_once.is_none());
        write(&mut producer, b"cd");
        assert!(collector.read(LOAD).is_none());
        write(&mut producer, b"ef");
        drop(producer);
        // Its end still to come.
        assert!(collector.read(LOAD).is_none());
        let end = complete(LOAD, None);
        let RendererMsg::ResourceComplete { status, .. } = &end else {
            unreachable!()
        };
        let completion_time = status.completion_time;
        let response = result_of(LOAD, collector.on_message(end)).unwrap();
        assert_eq!(&*response.body, b"abcdef");
        assert_eq!(response.encoded_body_length, 42);
        let timing = response.head.timing.unwrap();
        assert_eq!(timing.response_end, completion_time);
        assert_ne!(timing.receive_headers_end, completion_time);
        assert_eq!(collector.len_for_testing(), 0);
    }

    /// A sync load's body, collected, is the main thread's one answer,
    /// with the redirects the browser followed, whichever of its end and
    /// its pipe's comes first; so is its failure, as its end says it or as
    /// the body goes past the limit.
    #[test]
    fn a_sync_loads_body_or_failure_is_its_answer() {
        let redirect = RedirectInfo {
            new_url: "https://a.example/big.js".to_owned(),
            new_method: "GET".to_owned(),
            response: *head(&[]),
            insecure_scheme_was_upgraded: false,
        };
        let sync = |collector: &BodyCollector| {
            let (mut producer, consumer) = data_pipe::create(64);
            write(&mut producer, b"ab");
            let at_once = collector.start(
                LOAD,
                Answer::Sync(vec![redirect.clone()], WireCspViolations::default()),
                head(&[]),
                consumer,
                || {},
            );
            assert!(at_once.is_none());
            producer
        };
        let answer = |msg: Option<RendererMsg>| match msg {
            Some(RendererMsg::SyncResourceResponse {
                request_id: 7,
                redirects,
                result,
                body_pipe: None,
                ..
            }) => {
                assert_eq!(redirects, std::slice::from_ref(&redirect));
                result
            }
            msg => panic!("{msg:?}"),
        };

        let collector = BodyCollector::default();
        let mut producer = sync(&collector);
        write(&mut producer, b"cd");
        drop(producer);
        assert!(collector.read(LOAD).is_none());
        let response = answer(collector.on_message(complete(LOAD, None))).unwrap();
        assert_eq!(&*response.body, b"abcd");

        // Its end first, then the pipe's.
        let mut producer = sync(&collector);
        assert!(collector.on_message(complete(LOAD, None)).is_none());
        write(&mut producer, b"cd");
        drop(producer);
        let response = answer(collector.read(LOAD)).unwrap();
        assert_eq!(&*response.body, b"abcd");

        let mut producer = sync(&collector);
        write(&mut producer, b"cd");
        let error = NetError::new(NetErrorCode::ConnectionReset, "reset");
        let got = answer(collector.on_message(complete(LOAD, Some(error))));
        assert_eq!(got.unwrap_err().code, NetErrorCode::ConnectionReset);

        let collector = BodyCollector::with_limit(3);
        let mut producer = sync(&collector);
        write(&mut producer, b"cd");
        let got = answer(collector.read(LOAD));
        assert_eq!(got.unwrap_err().code, NetErrorCode::InsufficientResources);
    }

    /// A dedicated worker's script, collected, is its thread's one
    /// answer; so is its failure.
    #[test]
    fn a_workers_script_or_failure_is_its_answer() {
        let worker = DedicatedWorkerToken([3; 16]);
        let load = (Some(WorkerToken::Dedicated(worker)), 7);
        let collector = BodyCollector::default();
        let script = || {
            let (mut producer, consumer) = data_pipe::create(64);
            write(&mut producer, b"ab");
            let at_once = collector.start(
                load,
                Answer::DedicatedWorkerScript(worker),
                head(&[]),
                consumer,
                || {},
            );
            assert!(at_once.is_none());
            producer
        };
        let answer = |msg: Option<RendererMsg>| match msg {
            Some(RendererMsg::DedicatedWorkerScript {
                request_id: 7,
                worker: to,
                result,
                body_pipe: None,
            }) if to == worker => result,
            msg => panic!("{msg:?}"),
        };

        let mut producer = script();
        write(&mut producer, b"cd");
        drop(producer);
        assert!(collector.read(load).is_none());
        let response = answer(collector.on_message(complete(load, None))).unwrap();
        assert_eq!(&*response.body, b"abcd");

        let _producer = script();
        let error = NetError::new(NetErrorCode::ConnectionReset, "reset");
        let got = answer(collector.on_message(complete(load, Some(error))));
        assert_eq!(got.unwrap_err().code, NetErrorCode::ConnectionReset);
        assert_eq!(collector.len_for_testing(), 0);
    }

    /// A shared worker's start waits for its script and is handed over
    /// with it whole, or with its failure, the rest of the start as it
    /// came. Ending the worker lets go of the start that waits (its pipe
    /// goes) and of none of another's; the load's end, after, is passed
    /// on as no one's.
    #[test]
    fn a_shared_workers_start_comes_with_its_script_or_goes_with_the_worker() {
        let worker = protocol::SharedWorkerToken([4; 16]);
        let load = (Some(WorkerToken::Shared(worker)), 8);
        let collector = BodyCollector::default();
        let start = || {
            let (mut producer, consumer) = data_pipe::create(64);
            write(&mut producer, b"ab");
            let at_once = collector.start(
                load,
                Answer::SharedWorker(Box::new(shared_worker_start(worker, 8, None))),
                head(&[]),
                consumer,
                || {},
            );
            assert!(at_once.is_none());
            producer
        };
        let answer = |msg: Option<RendererMsg>| match msg {
            Some(RendererMsg::CreateSharedWorker(mut init)) => {
                assert!(init.body_pipe.is_none());
                // The rest of the start as it came (it isn't `PartialEq`:
                // it can carry a pipe).
                let set = || Err(NetError::new(NetErrorCode::Failed, ""));
                let result = std::mem::replace(&mut init.result, set());
                let mut expected = shared_worker_start(worker, 8, None);
                expected.result = set();
                assert_eq!(format!("{init:?}"), format!("{expected:?}"));
                result
            }
            msg => panic!("{msg:?}"),
        };

        let mut producer = start();
        write(&mut producer, b"cd");
        drop(producer);
        assert!(collector.read(load).is_none());
        let response = answer(collector.on_message(complete(load, None))).unwrap();
        assert_eq!(&*response.body, b"abcd");
        assert_eq!(response.head.url, head(&[]).url);

        let _producer = start();
        let error = NetError::new(NetErrorCode::ConnectionReset, "reset");
        let got = answer(collector.on_message(complete(load, Some(error))));
        assert_eq!(got.unwrap_err().code, NetErrorCode::ConnectionReset);
        assert_eq!(collector.len_for_testing(), 0);

        let mut producer = start();
        let other = protocol::SharedWorkerToken([5; 16]);
        let (mut others, _) = started(&collector, (Some(WorkerToken::Shared(other)), 8), b"");
        let terminate = collector.on_message(RendererMsg::TerminateSharedWorker { worker });
        assert!(
            matches!(
                terminate,
                Some(RendererMsg::TerminateSharedWorker { worker: of }) if of == worker
            ),
            "{terminate:?}"
        );
        assert!(dropped(&mut producer));
        assert!(!dropped(&mut others));
        assert_eq!(collector.len_for_testing(), 1);
        let after = collector.on_message(complete(load, None));
        assert!(
            matches!(after, Some(RendererMsg::ResourceComplete { .. })),
            "{after:?}"
        );
    }

    #[test]
    fn an_end_that_comes_first_waits_for_the_pipes() {
        let collector = BodyCollector::default();
        let worker = Some(WorkerToken::Dedicated(protocol::DedicatedWorkerToken(
            [2; 16],
        )));
        let load = (worker, 9);
        let (mut producer, _) = started(&collector, load, b"ab");
        assert!(collector.on_message(complete(load, None)).is_none());
        write(&mut producer, b"cd");
        assert!(collector.read(load).is_none());
        drop(producer);
        let response = result_of(load, collector.read(load)).unwrap();
        assert_eq!(&*response.body, b"abcd");
        assert_eq!(collector.len_for_testing(), 0);
        // Nothing of it is left to take another load's message.
        assert!(collector.read(load).is_none());
        let again = collector.on_message(complete(load, None));
        assert!(matches!(again, Some(RendererMsg::ResourceComplete { .. })));
    }

    #[test]
    fn a_bad_end_fails_the_load_at_once() {
        let collector = BodyCollector::default();
        let (mut producer, _) = started(&collector, LOAD, b"ab");
        write(&mut producer, b"cd");
        let error = NetError::new(NetErrorCode::ConnectionReset, "reset");
        let got = failure_of(LOAD, collector.on_message(complete(LOAD, Some(error))));
        assert_eq!(got.code, NetErrorCode::ConnectionReset);
        assert!(dropped(&mut producer));
        assert_eq!(collector.len_for_testing(), 0);
    }

    #[test]
    fn a_failure_ends_the_load_and_goes_on() {
        let collector = BodyCollector::default();
        let (mut producer, _) = started(&collector, LOAD, b"ab");
        let got = collector.on_message(request_failed(LOAD));
        assert!(matches!(
            got,
            Some(RendererMsg::RequestFailed { id: 7, .. })
        ));
        assert!(dropped(&mut producer));
        assert_eq!(collector.len_for_testing(), 0);
    }

    #[test]
    fn what_ends_another_load_goes_on() {
        let collector = BodyCollector::default();
        let (_producer, _) = started(&collector, LOAD, b"ab");
        let other = (None, 8);
        let got = collector.on_message(complete(other, None));
        assert!(matches!(
            got,
            Some(RendererMsg::ResourceComplete { request_id: 8, .. })
        ));
        let got = collector.on_message(request_failed(other));
        assert!(matches!(
            got,
            Some(RendererMsg::RequestFailed { id: 8, .. })
        ));
        // The same number of a worker's is another load.
        let worker = Some(WorkerToken::Dedicated(protocol::DedicatedWorkerToken(
            [2; 16],
        )));
        let got = collector.on_message(complete((worker, 7), None));
        assert!(matches!(
            got,
            Some(RendererMsg::ResourceComplete { request_id: 7, .. })
        ));
        let got = collector.on_message(RendererMsg::Shutdown);
        assert!(matches!(got, Some(RendererMsg::Shutdown)));
        assert_eq!(collector.len_for_testing(), 1);
    }

    #[test]
    fn a_body_past_the_limit_fails_and_its_end_is_swallowed() {
        let collector = BodyCollector::with_limit(4);
        let (mut producer, _) = started(&collector, LOAD, b"ab");
        write(&mut producer, b"cd");
        assert!(collector.read(LOAD).is_none());
        write(&mut producer, b"e");
        let got = failure_of(LOAD, collector.read(LOAD));
        assert_eq!(got.code, NetErrorCode::InsufficientResources);
        assert!(dropped(&mut producer));
        // Kept until its end comes, which goes no further.
        assert_eq!(collector.len_for_testing(), 1);
        let error = NetError::new(NetErrorCode::Failed, "the body's reader went");
        assert!(collector.on_message(complete(LOAD, Some(error))).is_none());
        assert_eq!(collector.len_for_testing(), 0);
    }

    #[test]
    fn a_failure_after_the_limit_is_swallowed() {
        let collector = BodyCollector::with_limit(4);
        let (mut producer, _) = started(&collector, LOAD, b"abc");
        write(&mut producer, b"de");
        let _ = failure_of(LOAD, collector.read(LOAD));
        assert!(collector.on_message(request_failed(LOAD)).is_none());
        assert_eq!(collector.len_for_testing(), 0);
    }

    #[test]
    fn past_the_limit_after_a_good_end_nothing_is_kept() {
        let collector = BodyCollector::with_limit(4);
        let (mut producer, _) = started(&collector, LOAD, b"ab");
        assert!(collector.on_message(complete(LOAD, None)).is_none());
        write(&mut producer, b"cde");
        let _ = failure_of(LOAD, collector.read(LOAD));
        assert!(dropped(&mut producer));
        assert_eq!(collector.len_for_testing(), 0);
    }

    #[test]
    fn a_body_of_the_limit_is_kept() {
        let collector = BodyCollector::with_limit(4);
        let (mut producer, _) = started(&collector, LOAD, b"ab");
        write(&mut producer, b"cd");
        drop(producer);
        assert!(collector.read(LOAD).is_none());
        let response = result_of(LOAD, collector.on_message(complete(LOAD, None))).unwrap();
        assert_eq!(&*response.body, b"abcd");
    }

    #[test]
    fn a_body_past_the_limit_as_it_starts_fails_at_once() {
        let collector = BodyCollector::with_limit(1);
        let (mut producer, at_once) = started(&collector, LOAD, b"ab");
        let got = failure_of(LOAD, at_once);
        assert_eq!(got.code, NetErrorCode::InsufficientResources);
        assert!(dropped(&mut producer));
        assert_eq!(collector.len_for_testing(), 1);
        assert!(collector.on_message(request_failed(LOAD)).is_none());
        assert_eq!(collector.len_for_testing(), 0);
    }

    #[test]
    fn no_memory_for_the_body_fails_it() {
        let collector = BodyCollector::with_limit(usize::MAX);
        let (mut producer, consumer) = data_pipe::create(64);
        let at_once = collector.start(
            LOAD,
            Answer::Resource,
            head(&[("content-length", &usize::MAX.to_string())]),
            consumer,
            || {},
        );
        let got = failure_of(LOAD, at_once);
        assert_eq!(got.code, NetErrorCode::InsufficientResources);
        assert!(dropped(&mut producer));
    }

    #[test]
    fn room_is_made_as_the_content_length_says() {
        assert_eq!(
            expected_len(&head(&[("content-length", " 300 ")])),
            Some(300)
        );
        assert_eq!(expected_len(&head(&[("content-type", "300")])), None);
        assert_eq!(expected_len(&head(&[("content-length", "x")])), None);
        // Made before the first bytes are read onto it.
        let collector = BodyCollector::default();
        let (mut producer, consumer) = data_pipe::create(64);
        write(&mut producer, b"ab");
        let at_once = collector.start(
            LOAD,
            Answer::Resource,
            head(&[("content-length", "300")]),
            consumer,
            || {},
        );
        assert!(at_once.is_none());
        {
            let loads = collector.loads();
            let Some(Collecting::Reading(reading)) = loads.collecting.get(&LOAD) else {
                panic!("load {LOAD:?} isn't being read");
            };
            assert_eq!(reading.body, b"ab");
            assert!(
                reading.body.capacity() >= 300,
                "{}",
                reading.body.capacity()
            );
        }
        // No more than the limit, whatever it says.
        let collector = BodyCollector::with_limit(1000);
        let (_producer, consumer) = data_pipe::create(64);
        let at_once = collector.start(
            LOAD,
            Answer::Resource,
            head(&[("content-length", &usize::MAX.to_string())]),
            consumer,
            || {},
        );
        assert!(at_once.is_none());
    }

    #[test]
    fn a_pipe_readable_at_once_is_read() {
        let collector = BodyCollector::default();
        let (mut producer, consumer) = data_pipe::create(64);
        write(&mut producer, b"ab");
        write(&mut producer, b"cd");
        drop(producer);
        let (calls, called) = std::sync::mpsc::channel();
        let at_once = collector.start(LOAD, Answer::Resource, head(&[]), consumer, move || {
            calls.send(()).unwrap()
        });
        assert!(at_once.is_none());
        assert_eq!(called.try_iter().count(), 1);
        let response = result_of(LOAD, collector.on_message(complete(LOAD, None))).unwrap();
        assert_eq!(&*response.body, b"abcd");
    }

    #[test]
    fn a_pipe_that_fills_calls_to_be_read() {
        let collector = BodyCollector::default();
        let (mut producer, consumer) = data_pipe::create(64);
        let (calls, called) = std::sync::mpsc::channel();
        let at_once = collector.start(LOAD, Answer::Resource, head(&[]), consumer, move || {
            calls.send(()).unwrap()
        });
        assert!(at_once.is_none());
        assert_eq!(called.try_iter().count(), 0);
        write(&mut producer, b"cd");
        assert_eq!(called.try_iter().count(), 1);
        assert!(collector.read(LOAD).is_none());
        drop(producer);
        assert_eq!(called.try_iter().count(), 1);
    }

    #[test]
    fn closing_lets_go_of_every_body_and_each_to_come() {
        let collector = BodyCollector::default();
        let (mut producer, _) = started(&collector, LOAD, b"ab");
        collector.close();
        assert_eq!(collector.len_for_testing(), 0);
        assert!(dropped(&mut producer));
        let (mut producer, at_once) = started(&collector, (None, 8), b"ab");
        assert!(at_once.is_none());
        assert!(dropped(&mut producer));
        assert_eq!(collector.len_for_testing(), 0);
        let got = collector.on_message(complete(LOAD, None));
        assert!(matches!(got, Some(RendererMsg::ResourceComplete { .. })));
    }
}
