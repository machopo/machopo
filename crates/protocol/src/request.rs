//! Requests that wait for an answer across the process boundary, and what
//! makes each end in exactly one result: an answer, or a failure the side
//! that asked is told of (Firefox's IPDL resolvers, which reject a promise
//! when they are dropped unanswered, and its `MozPromise`s rejected as an
//! actor goes; Chromium leaves an unanswered mojo callback to the pipe's
//! disconnection, which is one renderer's whole channel here).
//!
//! The side that asks numbers its requests, from one count for all its
//! threads, and tells each a failure ([`RequestFailure`]) when it isn't
//! sent or the other side is gone. The side that answers holds a
//! [`Responder`], which answers once; one refused by the channel, or let go
//! of unanswered, sends [`RequestFailure::ReplyRefused`] or
//! [`RequestFailure::Dropped`] in its place, a message of fixed size, which
//! the channel takes.
//!
//! What this file does is modeled by `crates/protocol/tla/Requests.tla`,
//! which names it with its SHA-256: a change here is a change to the model.

use base::AtomicSequenceNumber;
use serde::{Deserialize, Serialize};

use crate::control_channel::SendError;
use crate::{LocalFrameToken, MaxWireLen, WorkerToken};

/// Why a request ended without its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum RequestFailure {
    /// The channel refused the request (it was longer than a message may
    /// be): nothing was sent.
    NotSent,
    /// The other side has gone, or the side that asked stopped waiting.
    Gone,
    /// The side that answers let the request go without answering.
    Dropped,
    /// The channel refused the answer.
    ReplyRefused,
}

impl From<SendError> for RequestFailure {
    /// A request that wasn't sent so.
    fn from(error: SendError) -> Self {
        match error {
            SendError::Gone => Self::Gone,
            SendError::Refused => Self::NotSent,
        }
    }
}

/// The numbers of one side's requests, from 1, for all its threads (one
/// space for each direction: the renderer's requests and the browser's are
/// numbered apart).
#[derive(Debug)]
pub struct RequestIds(AtomicSequenceNumber<u64>);

impl Default for RequestIds {
    fn default() -> Self {
        Self(AtomicSequenceNumber::<u64>::starting_at(1))
    }
}

impl RequestIds {
    /// The next request's number.
    pub fn next(&self) -> u64 {
        self.0.get_next()
    }
}

/// Where a request came from on the side that asked, for its answer to go
/// back there: the local root it is of (`Routed::local_root`), and the
/// worker whose thread waits, if one does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RequestRoute {
    pub local_root: Option<LocalFrameToken>,
    pub worker: Option<WorkerToken>,
}

/// The way answers go back to the side that asked, and the message that
/// says a request failed on it.
pub trait ReplyWay {
    type Msg;

    /// Sends `msg`, of the local root `local_root`.
    fn send_reply(
        &self,
        local_root: Option<LocalFrameToken>,
        msg: Self::Msg,
    ) -> Result<(), SendError>;

    /// What tells the side that asked that its request `id`, of `worker`'s
    /// thread if a worker's, failed for `reason`.
    fn request_failed(id: u64, worker: Option<WorkerToken>, reason: RequestFailure) -> Self::Msg;
}

/// What answers the request `id` once: with its answer
/// ([`respond`](Self::respond)), or, if the channel refuses that or the
/// responder is dropped unanswered, with a [`RequestFailure`], so the side
/// that asked never waits for an answer that won't come.
#[must_use = "a responder dropped unanswered tells the side that asked its request failed"]
pub struct Responder<W: ReplyWay> {
    /// Taken as it answers.
    way: Option<W>,
    id: u64,
    route: RequestRoute,
}

impl<W: ReplyWay> Responder<W> {
    pub fn new(way: W, id: u64, route: RequestRoute) -> Self {
        Self {
            way: Some(way),
            id,
            route,
        }
    }

    /// The number of the request it answers.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Answers with what `reply` makes of the request's number (made
    /// before it is sent). An answer the channel refuses is told as
    /// [`RequestFailure::ReplyRefused`]; to a side that has gone, nothing.
    pub fn respond(self, reply: impl FnOnce(u64) -> W::Msg) {
        match self.try_respond(reply) {
            // Refused: told already; gone: no one to tell.
            Ok(()) | Err(SendError::Refused | SendError::Gone) => {}
        }
    }

    /// [`respond`](Self::respond), saying if the answer didn't get there:
    /// for an answerer that undoes what the answer gave.
    pub fn try_respond(mut self, reply: impl FnOnce(u64) -> W::Msg) -> Result<(), SendError> {
        let Some(way) = self.way.take() else {
            return Ok(());
        };
        let sent = way.send_reply(self.route.local_root, reply(self.id));
        if sent == Err(SendError::Refused) {
            self.fail(&way, RequestFailure::ReplyRefused);
        }
        sent
    }

    /// Tells the side that asked the request failed for `reason`. A side
    /// that has gone waits for nothing; the failure is of fixed size, so
    /// the channel doesn't refuse it.
    fn fail(&self, way: &W, reason: RequestFailure) {
        let failed = W::request_failed(self.id, self.route.worker, reason);
        if way.send_reply(self.route.local_root, failed) == Err(SendError::Refused) {
            tracing::error!(id = self.id, ?reason, "a request's failure was refused");
        }
    }
}

impl<W: ReplyWay> Drop for Responder<W> {
    fn drop(&mut self) {
        if let Some(way) = self.way.take() {
            self.fail(&way, RequestFailure::Dropped);
        }
    }
}

impl<W: ReplyWay> std::fmt::Debug for Responder<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Responder")
            .field("id", &self.id)
            .field("route", &self.route)
            .field("answered", &self.way.is_none())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;

    #[derive(Debug, PartialEq)]
    enum Msg {
        Answer(u64),
        Failed(u64, Option<WorkerToken>, RequestFailure),
    }

    /// What a [`Way`] refuses.
    #[derive(Clone, Copy)]
    enum Refuse {
        Nothing,
        Answers,
        Everything(SendError),
    }

    /// Sends into `sent`, refusing as `refuse` says; counts in `tried`
    /// every message it is given, refused or not.
    #[derive(Clone, Copy)]
    struct Way<'a> {
        sent: &'a RefCell<Vec<(Option<LocalFrameToken>, Msg)>>,
        tried: &'a Cell<usize>,
        refuse: Refuse,
    }

    impl ReplyWay for Way<'_> {
        type Msg = Msg;

        fn send_reply(
            &self,
            local_root: Option<LocalFrameToken>,
            msg: Msg,
        ) -> Result<(), SendError> {
            self.tried.set(self.tried.get().saturating_add(1));
            match (self.refuse, &msg) {
                (Refuse::Answers, Msg::Answer(_)) => return Err(SendError::Refused),
                (Refuse::Everything(error), _) => return Err(error),
                _ => {}
            }
            self.sent.borrow_mut().push((local_root, msg));
            Ok(())
        }

        fn request_failed(id: u64, worker: Option<WorkerToken>, reason: RequestFailure) -> Msg {
            Msg::Failed(id, worker, reason)
        }
    }

    const ROOT: LocalFrameToken = LocalFrameToken([7; 16]);
    const WORKER: WorkerToken = WorkerToken::Dedicated(crate::DedicatedWorkerToken([3; 16]));
    const ROUTE: RequestRoute = RequestRoute {
        local_root: Some(ROOT),
        worker: Some(WORKER),
    };

    #[test]
    fn an_answer_goes_once_with_the_requests_number_and_route() {
        let (sent, tried) = (RefCell::default(), Cell::default());
        let way = Way {
            sent: &sent,
            tried: &tried,
            refuse: Refuse::Nothing,
        };
        Responder::new(way, 5, ROUTE).respond(Msg::Answer);
        assert_eq!(
            Responder::new(way, 6, ROUTE).try_respond(Msg::Answer),
            Ok(())
        );
        assert_eq!(
            *sent.borrow(),
            [(Some(ROOT), Msg::Answer(5)), (Some(ROOT), Msg::Answer(6))]
        );
    }

    #[test]
    fn a_responder_dropped_unanswered_tells_the_request_failed() {
        let (sent, tried) = (RefCell::default(), Cell::default());
        let way = Way {
            sent: &sent,
            tried: &tried,
            refuse: Refuse::Nothing,
        };
        drop(Responder::new(way, 5, ROUTE));
        assert_eq!(
            *sent.borrow(),
            [(
                Some(ROOT),
                Msg::Failed(5, Some(WORKER), RequestFailure::Dropped)
            )]
        );
    }

    #[test]
    fn a_refused_answer_is_told_as_a_failure() {
        let (sent, tried) = (RefCell::default(), Cell::default());
        let way = Way {
            sent: &sent,
            tried: &tried,
            refuse: Refuse::Answers,
        };
        Responder::new(way, 5, ROUTE).respond(Msg::Answer);
        assert_eq!(
            Responder::new(way, 6, ROUTE).try_respond(Msg::Answer),
            Err(SendError::Refused)
        );
        assert_eq!(
            *sent.borrow(),
            [
                (
                    Some(ROOT),
                    Msg::Failed(5, Some(WORKER), RequestFailure::ReplyRefused)
                ),
                (
                    Some(ROOT),
                    Msg::Failed(6, Some(WORKER), RequestFailure::ReplyRefused)
                )
            ]
        );
    }

    #[test]
    fn to_a_side_that_has_gone_nothing_more_is_sent() {
        let (sent, tried) = (RefCell::default(), Cell::default());
        let way = Way {
            sent: &sent,
            tried: &tried,
            refuse: Refuse::Everything(SendError::Gone),
        };
        assert_eq!(
            Responder::new(way, 5, ROUTE).try_respond(Msg::Answer),
            Err(SendError::Gone)
        );
        drop(Responder::new(way, 6, ROUTE));
        assert!(sent.borrow().is_empty());
        // Each tried once: no failure follows an answer the side that
        // has gone didn't get.
        assert_eq!(tried.get(), 2);
    }

    #[test]
    fn a_request_not_sent_says_why() {
        assert_eq!(
            RequestFailure::from(SendError::Refused),
            RequestFailure::NotSent
        );
        assert_eq!(RequestFailure::from(SendError::Gone), RequestFailure::Gone);
    }

    #[test]
    fn request_numbers_differ_from_1() {
        let ids = RequestIds::default();
        assert_eq!([ids.next(), ids.next(), ids.next()], [1, 2, 3]);
    }
}
