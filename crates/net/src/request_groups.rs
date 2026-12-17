//! At most six HTTP/1 requests at a time to a scheme, host and port: the
//! groups of Chromium's `ClientSocketPool` (`g_max_sockets_per_group`),
//! counted in requests, as an HTTP/1 connection carries one at a time and
//! reqwest's pool can't say which connections it holds. A group that
//! speaks HTTP/2 isn't limited, its requests sharing one connection, as
//! Chromium's `HttpServerProperties` remembers which servers do.
//!
//! A request holds its turn ([`RequestSlot`]) from before it goes out
//! until its response's body is over or dropped: as long as it holds its
//! connection, which hyper gives back to its pool at the body's end and
//! closes when the body goes unread.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use url::Url;

/// Chromium's `g_max_sockets_per_group` (Firefox's
/// `max-persistent-connections-per-server`, libsoup's `max-conns-per-host`).
pub(crate) const MAX_REQUESTS_PER_GROUP: usize = 6;

/// How many groups are remembered as speaking HTTP/2, the least recently
/// used forgotten first (WebKit's `NetworkLoadScheduler` remembers 128
/// HTTP/1 origins). One forgotten is limited until a connection's
/// handshake or a response says again.
const MAX_HTTP2_GROUPS: usize = 1024;

/// The connections a request may share: Chromium's `GroupId` without the
/// privacy mode and the network partition, as reqwest's pool has neither.
/// `url` has made each the same for the same server (the host lowercase,
/// a default port as none), as hyper-util's pool keys do.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct GroupKey {
    scheme: String,
    host: String,
    port: u16,
}

impl GroupKey {
    /// `None` for a URL with no host or port, which no connection is for.
    pub(crate) fn of(url: &Url) -> Option<Self> {
        Some(Self {
            scheme: url.scheme().to_owned(),
            host: url.host_str()?.to_owned(),
            port: url.port_or_known_default()?,
        })
    }
}

/// The groups of a `NetworkContext`'s transport: shared by every request
/// it sends, each on a task of its own, and by the connections it opens.
#[derive(Default)]
pub(crate) struct RequestGroups {
    table: Mutex<Table>,
}

#[derive(Default)]
struct Table {
    /// Those with a request, and those that speak HTTP/2.
    groups: HashMap<GroupKey, Group>,
    /// How many of them speak HTTP/2.
    http2: usize,
    /// Counts the requests, to tell which group speaking HTTP/2 was used
    /// least recently.
    clock: u64,
}

struct Group {
    /// Requests holding a turn, waiting for one, or gone out without one
    /// (the group speaks HTTP/2).
    requests: usize,
    /// Its turns. Closed while the group speaks HTTP/2: the requests
    /// waiting go out at once, and those after don't wait. Shared with
    /// the turns given out, which outlive the request's task on its body.
    turns: Arc<Semaphore>,
    /// When a request last went to it, if it speaks HTTP/2.
    http2: Option<u64>,
}

impl Group {
    fn limited() -> Self {
        Self {
            requests: 0,
            turns: Arc::new(Semaphore::new(MAX_REQUESTS_PER_GROUP)),
            http2: None,
        }
    }
}

/// What a group is like now: for tests.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GroupState {
    /// Requests holding a turn, waiting for one, or gone out without one.
    pub requests: usize,
    /// Those of them holding a turn.
    pub holding: usize,
    pub http2: bool,
}

impl RequestGroups {
    fn table(&self) -> MutexGuard<'_, Table> {
        // A poisoned table is still consistent: each change to it is one
        // statement that doesn't panic.
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for a turn of `key`'s group, unless it speaks HTTP/2. The
    /// request has its place in the group from the call on, so it is
    /// counted while it waits, and given back if it stops waiting.
    pub(crate) async fn acquire(self: &Arc<Self>, key: GroupKey) -> RequestSlot {
        let turns = {
            let mut table = self.table();
            table.clock = table.clock.saturating_add(1);
            let clock = table.clock;
            let group = table
                .groups
                .entry(key.clone())
                .or_insert_with(Group::limited);
            group.requests = group.requests.saturating_add(1);
            if let Some(used) = &mut group.http2 {
                *used = clock;
            }
            group.turns.clone()
        };
        let mut slot = RequestSlot {
            groups: self.clone(),
            key,
            turn: None,
        };
        // Closed (it speaks HTTP/2, or does now): no turn to hold.
        slot.turn = turns.acquire_owned().await.ok();
        slot
    }

    /// What a connection's handshake (its ALPN) or a response said of the
    /// HTTP `key`'s server speaks. Speaking HTTP/2, the group's waiting
    /// requests go out; no longer, it is limited again, from its next
    /// request (those already out without a turn may open a connection
    /// each).
    pub(crate) fn learn(&self, key: &GroupKey, http2: bool) {
        let mut table = self.table();
        table.clock = table.clock.saturating_add(1);
        let clock = table.clock;
        let Table {
            groups,
            http2: count,
            ..
        } = &mut *table;
        if !http2 {
            Self::limit(groups, count, key);
        } else if let Some(group) = groups.get_mut(key) {
            if group.http2.is_none() {
                group.turns.close();
                *count = count.saturating_add(1);
            }
            group.http2 = Some(clock);
        } else {
            // A connection that finished opening after its request was over.
            let turns = Arc::new(Semaphore::new(0));
            turns.close();
            groups.insert(
                key.clone(),
                Group {
                    requests: 0,
                    turns,
                    http2: Some(clock),
                },
            );
            *count = count.saturating_add(1);
        }
        if *count > MAX_HTTP2_GROUPS
            && let Some(oldest) = groups
                .iter()
                .filter_map(|(key, group)| Some((group.http2?, key)))
                .min_by_key(|(used, _)| *used)
                .map(|(_, key)| key.clone())
        {
            Self::limit(groups, count, &oldest);
        }
    }

    /// Forgets that `key`'s group speaks HTTP/2, if it does: it is limited
    /// again, or forgotten if it has no request.
    fn limit(groups: &mut HashMap<GroupKey, Group>, count: &mut usize, key: &GroupKey) {
        let Some(group) = groups.get_mut(key) else {
            return;
        };
        if group.http2.take().is_none() {
            return;
        }
        *count = count.saturating_sub(1);
        if group.requests == 0 {
            groups.remove(key);
        } else {
            group.turns = Arc::new(Semaphore::new(MAX_REQUESTS_PER_GROUP));
        }
    }

    /// A request of `key`'s group is over: the group is forgotten once it
    /// has none, unless it speaks HTTP/2.
    fn release(&self, key: &GroupKey) {
        let mut table = self.table();
        let Some(group) = table.groups.get_mut(key) else {
            debug_assert!(false, "a request's group outlives it");
            return;
        };
        debug_assert!(group.requests > 0, "a group counts its requests");
        group.requests = group.requests.saturating_sub(1);
        if group.requests == 0 && group.http2.is_none() {
            table.groups.remove(key);
        }
    }

    /// What `key`'s group is like now: for tests.
    pub(crate) fn state(&self, key: &GroupKey) -> GroupState {
        let table = self.table();
        let Some(group) = table.groups.get(key) else {
            return GroupState::default();
        };
        let holding = if group.turns.is_closed() {
            0
        } else {
            MAX_REQUESTS_PER_GROUP.saturating_sub(group.turns.available_permits())
        };
        GroupState {
            requests: group.requests,
            holding,
            http2: group.http2.is_some(),
        }
    }

    /// Forgets which groups speak HTTP/2: for tests.
    pub(crate) fn forget_http2(&self) {
        let mut table = self.table();
        let Table {
            groups,
            http2: count,
            ..
        } = &mut *table;
        let speaking: Vec<GroupKey> = groups
            .iter()
            .filter(|(_, group)| group.http2.is_some())
            .map(|(key, _)| key.clone())
            .collect();
        for key in &speaking {
            Self::limit(groups, count, key);
        }
    }
}

/// A request's place in its group, with its turn if the group is limited:
/// given back as it is dropped, which its response's body does as it ends.
pub(crate) struct RequestSlot {
    groups: Arc<RequestGroups>,
    key: GroupKey,
    turn: Option<OwnedSemaphorePermit>,
}

impl Drop for RequestSlot {
    fn drop(&mut self) {
        // The turn first, so a request waiting for it goes out as soon.
        drop(self.turn.take());
        self.groups.release(&self.key);
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::{Pin, pin};
    use std::task::{Context, Poll, Waker};

    use super::*;

    /// Polls `future` once, as a task would that nothing wakes.
    fn poll_now<F: Future>(future: Pin<&mut F>) -> Poll<F::Output> {
        future.poll(&mut Context::from_waker(Waker::noop()))
    }

    fn key(host: &str) -> GroupKey {
        GroupKey::of(&Url::parse(&format!("http://{host}/")).unwrap()).unwrap()
    }

    /// What `future` gives at once: a request that doesn't wait, failing
    /// (not hanging) if it does.
    fn at_once<F: Future>(future: F) -> F::Output {
        match poll_now(pin!(future)) {
            Poll::Ready(output) => output,
            Poll::Pending => panic!("it waits"),
        }
    }

    #[test]
    fn the_seventh_request_waits_for_one_of_six_to_end() {
        let groups = Arc::new(RequestGroups::default());
        let mut slots = Vec::new();
        for _ in 0..MAX_REQUESTS_PER_GROUP {
            slots.push(at_once(groups.acquire(key("a.test"))));
        }
        let mut seventh = pin!(groups.acquire(key("a.test")));
        assert!(
            poll_now(seventh.as_mut()).is_pending(),
            "six hold the turns"
        );
        assert_eq!(
            groups.state(&key("a.test")),
            GroupState {
                requests: 7,
                holding: 6,
                http2: false
            }
        );
        assert!(
            at_once(groups.acquire(key("b.test"))).turn.is_some(),
            "another group has its own"
        );
        slots.pop();
        let seventh = match poll_now(seventh.as_mut()) {
            Poll::Ready(slot) => slot,
            Poll::Pending => panic!("a turn given back goes to the one waiting"),
        };
        assert!(seventh.turn.is_some());
        drop(slots);
        drop(seventh);
        assert!(
            groups.table().groups.is_empty(),
            "a group with no request is forgotten"
        );
    }

    #[test]
    fn a_request_that_stops_waiting_gives_its_place_back() {
        let groups = Arc::new(RequestGroups::default());
        let mut slots = Vec::new();
        for _ in 0..MAX_REQUESTS_PER_GROUP {
            slots.push(at_once(groups.acquire(key("a.test"))));
        }
        {
            let mut waiting = pin!(groups.acquire(key("a.test")));
            assert!(poll_now(waiting.as_mut()).is_pending());
        }
        assert_eq!(groups.state(&key("a.test")).requests, 6);
    }

    #[test]
    fn a_group_speaking_http2_lets_its_waiting_requests_go_and_isnt_limited() {
        let groups = Arc::new(RequestGroups::default());
        let mut slots = Vec::new();
        for _ in 0..MAX_REQUESTS_PER_GROUP {
            slots.push(at_once(groups.acquire(key("a.test"))));
        }
        let mut seventh = pin!(groups.acquire(key("a.test")));
        assert!(poll_now(seventh.as_mut()).is_pending());
        groups.learn(&key("a.test"), true);
        let Poll::Ready(seventh) = poll_now(seventh.as_mut()) else {
            panic!("it goes out once the group speaks HTTP/2");
        };
        assert!(seventh.turn.is_none());
        for _ in 0..20 {
            slots.push(at_once(groups.acquire(key("a.test"))));
        }
        drop(slots);
        drop(seventh);
        assert_eq!(
            groups.state(&key("a.test")),
            GroupState {
                requests: 0,
                holding: 0,
                http2: true
            },
            "it is remembered with no request"
        );
    }

    #[test]
    fn a_group_no_longer_speaking_http2_is_limited_again() {
        let groups = Arc::new(RequestGroups::default());
        groups.learn(&key("a.test"), true);
        let mut slots = Vec::new();
        for _ in 0..10 {
            slots.push(at_once(groups.acquire(key("a.test"))));
        }
        groups.learn(&key("a.test"), false);
        for _ in 0..MAX_REQUESTS_PER_GROUP {
            slots.push(at_once(groups.acquire(key("a.test"))));
        }
        let mut next = pin!(groups.acquire(key("a.test")));
        assert!(poll_now(next.as_mut()).is_pending(), "six again");
        assert!(!groups.state(&key("a.test")).http2);
    }

    #[test]
    fn the_least_recently_used_group_speaking_http2_is_forgotten_past_the_limit() {
        let groups = Arc::new(RequestGroups::default());
        for n in 0..MAX_HTTP2_GROUPS {
            groups.learn(&key(&format!("h{n}.test")), true);
        }
        // The first two, used again (a connection's handshake, a
        // request), aren't the oldest any more.
        groups.learn(&key("h0.test"), true);
        drop(at_once(groups.acquire(key("h1.test"))));
        groups.learn(&key("new.test"), true);
        let table = groups.table();
        assert_eq!(table.http2, MAX_HTTP2_GROUPS);
        assert_eq!(table.groups.len(), MAX_HTTP2_GROUPS);
        assert!(table.groups.contains_key(&key("h0.test")));
        assert!(table.groups.contains_key(&key("h1.test")));
        assert!(!table.groups.contains_key(&key("h2.test")));
        assert!(table.groups.contains_key(&key("h3.test")));
        assert!(table.groups.contains_key(&key("new.test")));
    }

    #[test]
    fn groups_are_a_scheme_a_host_and_a_port() {
        let of = |url: &str| GroupKey::of(&Url::parse(url).unwrap()).unwrap();
        assert_eq!(of("http://A.test/x"), of("http://a.test:80/y"));
        assert_ne!(of("http://a.test/"), of("https://a.test/"));
        assert_ne!(of("http://a.test/"), of("http://b.a.test/"));
        assert_ne!(of("http://a.test/"), of("http://a.test:8080/"));
    }
}
