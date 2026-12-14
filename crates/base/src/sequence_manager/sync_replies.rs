//! The answers a thread's calls that wait (a mojo `[Sync]` call's) are
//! given, by the call's number: kept only for a call that waits for it, from
//! before the call is sent till it is over, so that an answer can't come
//! before its call waits for it, and one that comes after its call gave up
//! (or to a number no call has) isn't kept for good.
//!
//! What this file does is modeled by `crates/protocol/tla/Requests.tla`,
//! which names it with its SHA-256: a change here is a change to the model.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

/// What a call finds as it looks for its answer.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Waited<R> {
    Answered(R),
    /// Not answered yet: it waits on.
    Waiting,
    /// No call of that number waits (it gave up, or never waited).
    Over,
}

/// The calls that wait, by number, and the answer of each answered.
#[derive(Debug)]
pub(super) struct SyncReplies<R> {
    calls: HashMap<u64, Option<R>>,
    /// The thread has gone: no call waits any more.
    closed: bool,
}

impl<R> Default for SyncReplies<R> {
    fn default() -> Self {
        Self {
            calls: HashMap::new(),
            closed: false,
        }
    }
}

impl<R> SyncReplies<R> {
    /// The call `id` waits from now on: before it is sent. Not once the
    /// thread has gone: nothing would answer it.
    pub(super) fn expect(&mut self, id: u64) {
        if !self.closed {
            self.calls.entry(id).or_insert(None);
        }
    }

    /// The call `id` is over (it wasn't sent, or gave up): an answer to it
    /// is dropped as it comes.
    pub(super) fn forget(&mut self, id: u64) {
        self.calls.remove(&id);
    }

    /// The answer `reply` to the call `id`: kept for it if it waits and has
    /// none yet, else given back (for no call: late, or another waiter's).
    pub(super) fn post(&mut self, id: u64, reply: R) -> Result<(), R> {
        match self.calls.get_mut(&id) {
            Some(slot @ None) => {
                *slot = Some(reply);
                Ok(())
            }
            Some(Some(_)) | None => Err(reply),
        }
    }

    /// The call `id`'s answer, taken (the call is over), if it has one.
    pub(super) fn take(&mut self, id: u64) -> Waited<R> {
        match self.calls.entry(id) {
            Entry::Vacant(_) => Waited::Over,
            Entry::Occupied(call) if call.get().is_none() => Waited::Waiting,
            Entry::Occupied(call) => call.remove().map_or(Waited::Over, Waited::Answered),
        }
    }

    /// Every answer no call has taken yet, taken, by number.
    pub(super) fn take_answered(&mut self) -> Vec<(u64, R)> {
        let answered: Vec<u64> = self
            .calls
            .iter()
            .filter_map(|(&id, reply)| reply.is_some().then_some(id))
            .collect();
        let mut replies: Vec<(u64, R)> = answered
            .into_iter()
            .filter_map(|id| Some((id, self.calls.remove(&id).flatten()?)))
            .collect();
        replies.sort_unstable_by_key(|(id, _)| *id);
        replies
    }

    /// Every call over, from now on: the thread has gone.
    pub(super) fn close(&mut self) {
        self.closed = true;
        self.calls.clear();
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An answer is kept for a call that waits for it, once, till the
    /// call takes it; one to a call given up, not sent, answered already
    /// or never asked is dropped, none left behind.
    #[test]
    fn an_answer_is_kept_only_for_a_call_that_waits_for_it() {
        let mut replies = SyncReplies::default();
        replies.expect(1);
        assert_eq!(replies.take(1), Waited::Waiting);
        assert_eq!(replies.post(1, "one"), Ok(()));
        assert_eq!(replies.post(1, "again"), Err("again"));
        assert_eq!(replies.take(1), Waited::Answered("one"));
        assert_eq!(replies.take(1), Waited::Over);
        replies.expect(2);
        replies.forget(2);
        assert_eq!(replies.post(2, "given up"), Err("given up"));
        assert_eq!(replies.post(3, "never asked"), Err("never asked"));
        assert!(replies.is_empty());
        replies.expect(4);
        replies.expect(5);
        assert_eq!(replies.post(5, "five"), Ok(()));
        assert_eq!(replies.take_answered(), [(5, "five")]);
        assert_eq!(replies.take(4), Waited::Waiting);
        replies.close();
        assert!(replies.is_empty());
        replies.expect(6);
        assert!(replies.post(6, "after the thread went").is_err());
        assert_eq!(replies.take(6), Waited::Over);
        assert!(replies.is_empty());
    }
}
