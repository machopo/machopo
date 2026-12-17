//! The keepalive requests a network context has going (Chromium's
//! `KeepaliveStatisticsRecorder`, and the limits its `URLLoaderFactory`
//! checks as a load starts). A page's last word as it unloads outlives the
//! page, so how many there are at once is bounded: in all, and under each
//! top-level document. One is counted from when its task starts until
//! that task ends, however it ends: its response read, failed, cancelled,
//! or stopped as its time after its client went was up.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use base::AtomicSequenceNumber;

/// The most keepalive requests a network context has going at once
/// (Chromium's `kMaxKeepaliveConnections`, Firefox's
/// `dom.fetchKeepalive.total_request_limit`).
pub const MAX_KEEPALIVE_LOADS: usize = 2_048;

/// The most of them under one top-level document (Chromium's
/// `kMaxKeepaliveConnectionsPerTopLevelFrame`; Firefox counts as many per
/// origin).
pub const MAX_KEEPALIVE_LOADS_PER_TOP_FRAME: usize = 256;

static NEXT_TOP_FRAME: AtomicSequenceNumber<u64> = AtomicSequenceNumber::<u64>::starting_at(1);

/// A top-level document, under which the keepalive requests of its frames
/// and their dedicated workers are counted; a shared worker, which has
/// none, has one of its own (Chromium's `URLLoaderFactoryParams::
/// top_frame_id`, a worker's factory making one of its own as here).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TopFrameId(u64);

impl TopFrameId {
    /// One unlike any before it.
    #[must_use]
    pub fn unique() -> Self {
        Self(NEXT_TOP_FRAME.get_next())
    }
}

/// How many keepalive loads a network context has going, in all and under
/// each top-level document.
#[derive(Default)]
pub(crate) struct KeepaliveLoads {
    total: usize,
    per_top_frame: HashMap<TopFrameId, usize>,
}

impl KeepaliveLoads {
    /// Counts one more under `top_frame` (none: in the total alone), unless
    /// there are as many as there may be.
    fn try_add(&mut self, top_frame: Option<TopFrameId>) -> bool {
        if self.total >= MAX_KEEPALIVE_LOADS {
            return false;
        }
        if let Some(top_frame) = top_frame {
            let under = self.per_top_frame.entry(top_frame).or_default();
            if *under >= MAX_KEEPALIVE_LOADS_PER_TOP_FRAME {
                return false;
            }
            // Below the limit, checked just above: never saturates.
            *under = under.saturating_add(1);
        }
        self.total = self.total.saturating_add(1);
        true
    }

    /// Counts one under `top_frame` less: it has ended.
    fn remove(&mut self, top_frame: Option<TopFrameId>) {
        self.total = self.total.saturating_sub(1);
        if let Some(top_frame) = top_frame
            && let Some(under) = self.per_top_frame.get_mut(&top_frame)
        {
            *under = under.saturating_sub(1);
            if *under == 0 {
                self.per_top_frame.remove(&top_frame);
            }
        }
    }
}

/// A context's count: the `NetworkService` thread's loop counts a load as
/// it starts it, and the load's task lets it go as it ends, aborted too,
/// so the task holds what lets it go; tasks are spawned, so that is
/// `Send`. Both are on the `NetworkService` thread: the lock is never
/// waited for.
pub(crate) type KeepaliveCounts = Arc<Mutex<KeepaliveLoads>>;

/// How many are counted now.
pub(crate) fn total(counts: &KeepaliveCounts) -> usize {
    counts.lock().unwrap_or_else(PoisonError::into_inner).total
}

/// One keepalive load counted, let go of as it is dropped (with its task).
pub(crate) struct Counted {
    counts: KeepaliveCounts,
    top_frame: Option<TopFrameId>,
}

/// Counts a keepalive load under `top_frame`: none if there are as many as
/// there may be, for it to fail (Chromium's `ERR_INSUFFICIENT_RESOURCES`).
pub(crate) fn count(counts: &KeepaliveCounts, top_frame: Option<TopFrameId>) -> Option<Counted> {
    let added = counts
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .try_add(top_frame);
    added.then(|| Counted {
        counts: Arc::clone(counts),
        top_frame,
    })
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.counts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(self.top_frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 256 under one top-level document, the next under it not; another
    /// document's go on, up to 2,048 in all; one ended makes room again,
    /// under its own document and in all.
    #[test]
    fn keepalive_loads_are_bounded_in_all_and_per_top_level_document() {
        let counts = KeepaliveCounts::default();
        let first = TopFrameId::unique();
        let mut held: Vec<Counted> = (0..MAX_KEEPALIVE_LOADS_PER_TOP_FRAME)
            .map(|_| count(&counts, Some(first)).unwrap())
            .collect();
        assert!(count(&counts, Some(first)).is_none(), "the 257th under one");
        let mut tops = vec![first];
        while held.len() < MAX_KEEPALIVE_LOADS {
            let top = TopFrameId::unique();
            tops.push(top);
            for _ in 0..MAX_KEEPALIVE_LOADS_PER_TOP_FRAME {
                held.push(count(&counts, Some(top)).unwrap());
            }
        }
        let another = TopFrameId::unique();
        assert!(count(&counts, Some(another)).is_none(), "the 2,049th");
        assert!(count(&counts, None).is_none(), "the 2,049th, under none");

        drop(held.pop());
        let last = *tops.last().unwrap();
        assert!(
            count(&counts, Some(first)).is_none(),
            "room in all, not under the first"
        );
        let again = count(&counts, Some(last));
        assert!(again.is_some(), "room under its own document");
        drop(again);
        held.push(count(&counts, None).unwrap());

        drop(held);
        let counted = counts.lock().unwrap();
        assert_eq!(counted.total, 0);
        assert!(
            counted.per_top_frame.is_empty(),
            "nothing kept for documents gone"
        );
    }
}
