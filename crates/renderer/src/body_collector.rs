//! Bodies the renderer collects where their bytes arrive: a load whose
//! body the thread that asked takes whole (a script's, a stylesheet's, an
//! image's, `importScripts`') but whose body went past a data pipe's
//! capacity comes as its head, the body's first part and the pipe the
//! rest comes through (`RendererMsg::ResourceResponseHead` with
//! `collect`), then how it ended (`ResourceComplete`). This reads the pipe as it fills, on the
//! thread that writes it, into one buffer, and hands the thread that asked
//! one `ResourceResponse`, as for a body that came whole: the download
//! doesn't wait for a busy main thread, and that thread does nothing more
//! than for a short body. Chromium reads a script's or a font's body off
//! the main thread (`BackgroundURLLoader`) and a sync load's on a thread
//! of its own (`SyncLoadContext`), and hands each over once.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use ipc::data_pipe::{Consumer, Read};
use protocol::BigBuffer;
use protocol::WorkerToken;
use protocol::network::{CompletionStatus, NetError, NetErrorCode, ResourceResponse, ResponseHead};
use protocol::renderer::RendererMsg;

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

    /// Starts collecting load `load`'s body: `first`, then what comes by
    /// `pipe` (none: nothing more). `on_readable` is called (on the thread
    /// that writes the pipe) each time more of it can be read, and is to
    /// call [`read`](Self::read). What to hand over at once, if anything: a
    /// failure, the body being past the limit already.
    pub(crate) fn start(
        &self,
        load: LoadId,
        head: Box<ResponseHead>,
        first: BigBuffer,
        mut pipe: Option<Consumer>,
        on_readable: impl Fn() + Send + Sync + 'static,
    ) -> Option<RendererMsg> {
        // Watched before it is in: a pipe readable already calls at once,
        // which mustn't find the loads locked (it finds nothing to read);
        // the read below takes what came, and asks for the next call.
        if let Some(pipe) = &mut pipe {
            pipe.watch(on_readable);
        }
        let mut body = Vec::new();
        let reserved = expected_len(&head)
            .unwrap_or(0)
            .min(self.limit)
            .max(first.len());
        let kept = append(&mut body, &first, reserved, self.limit, &head.url);
        drop(first);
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
            return Some(failed(load, error));
        }
        loads.collecting.insert(
            load,
            Collecting::Reading(Box::new(Reading {
                head,
                body,
                pipe,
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
                let Reading { head, body, .. } = *reading;
                Some(whole(load, head, body, status))
            }
            Drained::Failed(error) => {
                // A load whose good end came has nothing more to come.
                let gone = if reading.ended.is_some() {
                    loads.collecting.remove(&load)
                } else {
                    loads.collecting.insert(load, Collecting::Failed)
                };
                drop(loads);
                // Not locked, as everywhere here: freeing what it collected
                // (up to the limit) mustn't hold up the pipes' writers.
                drop(gone);
                Some(failed(load, error))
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
                let Reading { head, body, .. } = *reading;
                Some(whole(load, head, body, status))
            }
            RendererMsg::ResourceComplete {
                status:
                    CompletionStatus {
                        error: Some(error), ..
                    },
                ..
            } => {
                drop(loads);
                drop(reading);
                Some(failed(load, error))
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

/// Appends `part` to `body`, first making room for `reserved` bytes if
/// it has none: past `limit`, or with no memory for it, the body can't be
/// kept.
fn append(
    body: &mut Vec<u8>,
    part: &[u8],
    reserved: usize,
    limit: usize,
    url: &str,
) -> Result<(), NetError> {
    // `body` is never longer than `limit`.
    if part.len() > limit.saturating_sub(body.len()) {
        return Err(NetError::new(
            NetErrorCode::InsufficientResources,
            format!("{url}: the body is longer than the renderer keeps ({limit} bytes)"),
        ));
    }
    let room = if body.capacity() == 0 {
        reserved.max(part.len())
    } else {
        part.len()
    };
    if body.try_reserve(room).is_err() {
        return Err(NetError::new(
            NetErrorCode::InsufficientResources,
            format!("{url}: no memory for the body"),
        ));
    }
    body.extend_from_slice(part);
    Ok(())
}

/// Reads `reading`'s pipe until it is empty or over.
fn drain(reading: &mut Reading, limit: usize) -> Drained {
    loop {
        let Some(pipe) = reading.pipe.as_mut() else {
            return Drained::Ended;
        };
        match pipe.read(usize::MAX) {
            Read::Data(part) => {
                if let Err(error) = append(&mut reading.body, &part, 0, limit, &reading.head.url) {
                    return Drained::Failed(error);
                }
            }
            Read::Empty => return Drained::Pending,
            Read::Done => reading.pipe = None,
        }
    }
}

/// The answer of load `load`, whose body was read whole and which ended
/// well, as `status` says: as a body that came whole is.
fn whole(
    (worker, request_id): LoadId,
    mut head: Box<ResponseHead>,
    body: Vec<u8>,
    status: CompletionStatus,
) -> RendererMsg {
    // Timed to the body's end, as a body that came whole is.
    if let Some(timing) = &mut head.timing {
        timing.response_end = status.completion_time;
    }
    RendererMsg::ResourceResponse {
        request_id,
        worker,
        result: Ok(ResourceResponse {
            head: *head,
            encoded_body_length: status.encoded_body_length,
            body: bytes::Bytes::from(body).into(),
        }),
    }
}

/// The answer of load `load`, which failed with `error`.
fn failed((worker, request_id): LoadId, error: NetError) -> RendererMsg {
    RendererMsg::ResourceResponse {
        request_id,
        worker,
        result: Err(error),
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
                receive_headers_end: at,
                response_end: at,
            }),
            remote_address: None,
            protocol: "http/1.1".to_owned(),
            encoded_headers_length: 0,
            was_fetched_via_cache: false,
            effective_referrer: None,
            permanent_redirect_url: None,
        })
    }

    /// A load of `collector`'s started with `first` and a pipe: its
    /// writer, and what was handed over at once.
    fn started(
        collector: &BodyCollector,
        load: LoadId,
        first: &'static [u8],
    ) -> (Producer, Option<RendererMsg>) {
        let (producer, consumer) = data_pipe::create(64);
        let at_once = collector.start(
            load,
            head(&[]),
            BigBuffer::from_static(first),
            Some(consumer),
            || {},
        );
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
    fn a_first_part_past_the_limit_fails_at_once() {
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
            head(&[("content-length", &usize::MAX.to_string())]),
            BigBuffer::from_static(b"ab"),
            Some(consumer),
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
        let mut body = Vec::new();
        append(&mut body, b"ab", 300, 1000, "u").unwrap();
        assert!(body.capacity() >= 300, "{}", body.capacity());
        append(&mut body, b"cd", 300, 1000, "u").unwrap();
        assert_eq!(body, b"abcd");
        // No more than the limit, whatever it says.
        let collector = BodyCollector::with_limit(1000);
        let (_producer, consumer) = data_pipe::create(64);
        let at_once = collector.start(
            LOAD,
            head(&[("content-length", &usize::MAX.to_string())]),
            BigBuffer::from_static(b"ab"),
            Some(consumer),
            || {},
        );
        assert!(at_once.is_none());
    }

    #[test]
    fn a_pipe_readable_at_once_is_read() {
        let collector = BodyCollector::default();
        let (mut producer, consumer) = data_pipe::create(64);
        write(&mut producer, b"cd");
        drop(producer);
        let (calls, called) = std::sync::mpsc::channel();
        let at_once = collector.start(
            LOAD,
            head(&[]),
            BigBuffer::from_static(b"ab"),
            Some(consumer),
            move || calls.send(()).unwrap(),
        );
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
        let at_once = collector.start(
            LOAD,
            head(&[]),
            BigBuffer::from_static(b"ab"),
            Some(consumer),
            move || calls.send(()).unwrap(),
        );
        assert!(at_once.is_none());
        assert_eq!(called.try_iter().count(), 0);
        write(&mut producer, b"cd");
        assert_eq!(called.try_iter().count(), 1);
        assert!(collector.read(LOAD).is_none());
        drop(producer);
        assert_eq!(called.try_iter().count(), 1);
    }

    #[test]
    fn a_body_without_a_pipe_is_whole_as_its_end_comes() {
        let collector = BodyCollector::default();
        let at_once = collector.start(LOAD, head(&[]), BigBuffer::from_static(b"ab"), None, || {});
        assert!(at_once.is_none());
        let response = result_of(LOAD, collector.on_message(complete(LOAD, None))).unwrap();
        assert_eq!(&*response.body, b"ab");
        assert_eq!(collector.len_for_testing(), 0);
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
