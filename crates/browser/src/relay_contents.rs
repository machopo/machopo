//! The contents of messages one renderer sends another (`postMessage`'s,
//! a port's, a `BroadcastChannel`'s) that the browser had no region free for as it handed them on
//! (`ipc::relay_bytes`): each is kept here under a number the message
//! names instead, and sent after it in a pipe of its own
//! (`RendererMsg::RelayContent`), which the receiver's IO thread waits
//! for before it hands the message on. No content waits in a queue of
//! messages: what waits here is the sender's getter, or the region it
//! wrote, and each pipe holds no more than a ring. Chromium has nothing
//! like it: its `BigBuffer` crosses in a new region each time, however
//! many there are.
//!
//! Each pair of a sending and a receiving renderer pulls at most
//! [`PULLS_PER_PAIR`] contents at once: a receiver that doesn't read holds
//! no more than that many of its sender's pulls (their rings), and the
//! sender's other receivers go on. A pull the sender's channel has no room
//! for is tried again as one of that sender's pulls ends, or a moment
//! later (its room may be taken by pulls of other kinds, an upload's); a
//! pipe the receiver's channel has none for, a moment later. One of a
//! sender that went before it was pulled comes as none
//! (`messageerror`), but one in a region it wrote comes still (the browser
//! has it mapped). Every number given out is answered, once, unless its
//! receiver goes first.
//!
//! Each pipe holds its content (a share of it) till it is done: read to
//! its end, or let go. Its sender is told it may let go of the bytes only
//! then, so a sender that ends, which waits for that, doesn't cut a pull
//! short.
//!
//! Lock order: the receiver's channel's `out` (as it numbers a content),
//! or its core lock (as a pipe it fed is let go, and its slot) ->
//! `RelayContents`. Nothing here takes a channel's lock with its own held,
//! or lets go of a content under it or a channel's (that tells its
//! sender): pulls are made, contents sent and let go of on the network
//! service's runtime.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use ipc::data_pipe::Consumer;
use ipc::getter::ReadError;
use ipc::relay_bytes::{Pended, Pender};
use protocol::control_channel::SendError;

/// How many contents one renderer pulls from another at once.
pub(crate) const PULLS_PER_PAIR: usize = 2;

/// The longest a content waits to be tried again when its sender's
/// channel had no room for one more pull, or its receiver's for one more
/// pipe: each a limit across the channel's other pulls and pipes too
/// (an upload's, a fetch's), which say nothing here when they end.
const RETRY_AFTER: Duration = Duration::from_millis(50);

/// Sends a renderer `RendererMsg::RelayContent`: the content numbered
/// `id`, or none. Shared: taken out of the lock to send after it.
pub(crate) type SendContent =
    Arc<dyn Fn(u64, Option<Consumer>) -> Result<(), SendError> + Send + Sync>;

/// What is kept of a content: `Pended`, or a test's.
pub(crate) trait Content: Send + 'static {
    /// The browser's end of the channel it came over.
    fn from(&self) -> u64;
    /// Whether its sender has it still (else the browser does).
    fn is_pulled(&self) -> bool;
    fn open(&self) -> Result<Consumer, ReadError>;
    /// A share of it, which a pipe of it holds till it is done.
    fn share(&self) -> Box<dyn Send>;
}

impl Content for Pended {
    fn from(&self) -> u64 {
        Pended::from(self)
    }

    fn is_pulled(&self) -> bool {
        Pended::is_pulled(self)
    }

    fn open(&self) -> Result<Consumer, ReadError> {
        Pended::open(self)
    }

    fn share(&self) -> Box<dyn Send> {
        Box::new(self.clone())
    }
}

/// The contents of a storage partition's renderers' messages that come
/// after them. Shared (an `Arc`) by the pender of each renderer's channel,
/// which any thread sending on it calls, by the network service's tasks
/// that pull them, and by each pipe as long as it is read (its slot).
pub(crate) struct RelayContents<C = Pended>(Arc<Shared<C>>);

impl<C> Clone for RelayContents<C> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

struct Shared<C> {
    state: Mutex<State<C>>,
    runtime: tokio::runtime::Handle,
    /// [`RETRY_AFTER`], but in tests.
    retry_after: Duration,
}

struct State<C> {
    /// The renderers contents go to, by id.
    receivers: HashMap<u64, Receiver<C>>,
    /// The renderers contents come from, by the browser's end of their
    /// channel (what `Content::from` says): those that are still there.
    senders: HashMap<u64, u64>,
    /// How many contents each sender's end pulls for each receiver now.
    pulling: HashMap<(u64, u64), usize>,
    /// When the next pump is set for, if one is.
    retry_at: Option<Instant>,
}

struct Receiver<C> {
    send: SendContent,
    next_id: u64,
    /// In the order they were numbered.
    queued: VecDeque<Queued<C>>,
}

struct Queued<C> {
    id: u64,
    /// The sender's end.
    from: u64,
    /// `None` while a pump has it.
    content: Option<C>,
    /// Its sender went before it was pulled: it comes as none.
    failed: bool,
    /// The message that names it went: it may follow.
    sent: bool,
    /// Not tried again before then.
    not_before: Option<Instant>,
    /// Its sender's channel had no room for its pull: tried again as soon
    /// as one of that sender's pulls ends.
    for_sender: bool,
}

/// What a pump does with one content, after the lock.
enum Work<C> {
    Pull {
        to: u64,
        from: u64,
        id: u64,
        content: C,
        send: SendContent,
    },
    Fail {
        to: u64,
        id: u64,
        content: C,
        send: SendContent,
    },
}

impl<C: Content> RelayContents<C> {
    /// Pulls and sends on `runtime` (the network service's).
    pub(crate) fn new(runtime: tokio::runtime::Handle) -> Self {
        Self::with_retry_after(runtime, RETRY_AFTER)
    }

    fn with_retry_after(runtime: tokio::runtime::Handle, retry_after: Duration) -> Self {
        Self(Arc::new(Shared {
            state: Mutex::new(State {
                receivers: HashMap::new(),
                senders: HashMap::new(),
                pulling: HashMap::new(),
                retry_at: None,
            }),
            runtime,
            retry_after,
        }))
    }

    fn start(&self, renderer: u64, end: u64, send: SendContent) -> ForReceiver<C> {
        let mut state = self.0.lock();
        state.senders.insert(end, renderer);
        state.receivers.insert(
            renderer,
            Receiver {
                send,
                next_id: 0,
                queued: VecDeque::new(),
            },
        );
        ForReceiver {
            contents: Arc::downgrade(&self.0),
            to: renderer,
        }
    }

    /// The renderer is gone: what was kept for it goes (its senders are
    /// told), and what is yet to be pulled from it comes as none.
    pub(crate) fn renderer_gone(&self, renderer: u64) {
        let gone = {
            let mut guard = self.0.lock();
            let state = &mut *guard;
            let gone = state.receivers.remove(&renderer);
            let ends: Vec<u64> = state
                .senders
                .iter()
                .filter(|(_, sender)| **sender == renderer)
                .map(|(end, _)| *end)
                .collect();
            state.senders.retain(|_, sender| *sender != renderer);
            for receiver in state.receivers.values_mut() {
                for queued in &mut receiver.queued {
                    if ends.contains(&queued.from)
                        && queued.content.as_ref().is_some_and(C::is_pulled)
                    {
                        queued.failed = true;
                    }
                }
            }
            state.pulling.retain(|(_, to), _| *to != renderer);
            gone
        };
        // After the lock: each tells its sender.
        drop(gone);
        self.0.spawn_pump();
    }
}

impl RelayContents<Pended> {
    /// A renderer in a process of its own, whose channel's end at the
    /// browser is `end` (`Link::unique`): contents may come from it, and
    /// go to it by `send`. The pender for that end (`Link::set_pender`).
    pub(crate) fn renderer_started(
        &self,
        renderer: u64,
        end: u64,
        send: SendContent,
    ) -> Arc<dyn Pender> {
        Arc::new(self.start(renderer, end, send))
    }
}

impl<C: Content> Shared<C> {
    fn lock(&self) -> Locked<'_, C> {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        #[cfg(test)]
        tests::LOCKED.set(true);
        Locked(guard)
    }

    fn spawn_pump(self: &Arc<Self>) {
        let shared = self.clone();
        // A task: whoever asks may hold a channel's lock.
        drop(self.runtime.spawn(async move { shared.pump() }));
    }

    /// Starts what may start: the contents whose message went, each pair
    /// up to its pulls, in the order they were numbered; those that come
    /// as none. Sets itself to run again when one waits to be tried.
    fn pump(self: &Arc<Self>) {
        loop {
            let now = Instant::now();
            let mut work = Vec::new();
            let mut next_try: Option<Instant> = None;
            {
                let mut guard = self.lock();
                let State {
                    receivers, pulling, ..
                } = &mut *guard;
                for (&to, receiver) in receivers.iter_mut() {
                    for queued in &mut receiver.queued {
                        if !queued.sent {
                            continue;
                        }
                        if queued.failed {
                            if let Some(content) = queued.content.take() {
                                work.push(Work::Fail {
                                    to,
                                    id: queued.id,
                                    content,
                                    send: receiver.send.clone(),
                                });
                            }
                            continue;
                        }
                        if queued.content.is_none() {
                            continue;
                        }
                        if let Some(at) = queued.not_before
                            && at > now
                        {
                            next_try = Some(next_try.map_or(at, |next| next.min(at)));
                            continue;
                        }
                        let pulls = pulling.entry((queued.from, to)).or_insert(0);
                        if *pulls >= PULLS_PER_PAIR {
                            continue;
                        }
                        let Some(content) = queued.content.take() else {
                            continue;
                        };
                        // At most `PULLS_PER_PAIR`: checked just above.
                        *pulls = pulls.saturating_add(1);
                        work.push(Work::Pull {
                            to,
                            from: queued.from,
                            id: queued.id,
                            content,
                            send: receiver.send.clone(),
                        });
                    }
                }
                if work.is_empty() {
                    if let Some(at) = next_try
                        && guard.retry_at.is_none_or(|armed| armed > at)
                    {
                        guard.retry_at = Some(at);
                        drop(guard);
                        self.retry_at(at);
                    }
                    return;
                }
            }
            for work in work {
                self.run(work);
            }
        }
    }

    /// Pumps again at `at`.
    fn retry_at(self: &Arc<Self>, at: Instant) {
        let shared = self.clone();
        drop(self.runtime.spawn(async move {
            tokio::time::sleep_until(at.into()).await;
            {
                let mut state = shared.lock();
                if state.retry_at == Some(at) {
                    state.retry_at = None;
                }
            }
            shared.pump();
        }));
    }

    fn run(self: &Arc<Self>, work: Work<C>) {
        match work {
            Work::Fail {
                to,
                id,
                content,
                send,
            } => {
                log_unsent(send(id, None));
                self.answered(to, id);
                drop(content);
            }
            Work::Pull {
                to,
                from,
                id,
                content,
                send,
            } => match content.open() {
                Ok(mut pipe) => {
                    // Its slot is the pair's, and a share of the content
                    // its, till the pipe is done with: read to its end, or
                    // let go (its receiver gone).
                    pipe.keep(Box::new(Slot {
                        shared: Arc::downgrade(self),
                        runtime: self.runtime.clone(),
                        from,
                        to,
                        share: Some(content.share()),
                    }));
                    match send(id, Some(pipe)) {
                        // The receiver's channel had no ring for it: the
                        // pipe went, and its slot with it.
                        Err(SendError::Refused) => self.put_back(to, id, content, false),
                        Ok(()) | Err(SendError::Gone) => {
                            self.answered(to, id);
                            drop(content);
                        }
                    }
                }
                // The sender's channel has no room for one more pull now,
                // or is over (its renderer gone, which marks it failed).
                Err(ReadError::Refused) => {
                    self.release(from, to);
                    self.put_back(to, id, content, true);
                }
                // All of it is asked for: never out of its range.
                Err(ReadError::OutOfRange) => {
                    self.release(from, to);
                    log_unsent(send(id, None));
                    self.answered(to, id);
                    drop(content);
                }
            },
        }
    }

    /// The content numbered `id` was answered: it is kept no more.
    fn answered(&self, to: u64, id: u64) {
        let mut state = self.lock();
        if let Some(receiver) = state.receivers.get_mut(&to) {
            // Its content is the pump's: nothing is let go here.
            receiver.queued.retain(|queued| queued.id != id);
        }
    }

    /// The content numbered `id` is tried again later (`for_sender`: or
    /// as one of its sender's pulls ends); as none if its sender went
    /// meanwhile.
    fn put_back(&self, to: u64, id: u64, content: C, for_sender: bool) {
        let mut guard = self.lock();
        let state = &mut *guard;
        let live = state.senders.contains_key(&content.from());
        let queued = state
            .receivers
            .get_mut(&to)
            .and_then(|receiver| receiver.queued.iter_mut().find(|queued| queued.id == id));
        let Some(queued) = queued else {
            // Its receiver went: after the lock, it tells its sender.
            drop(guard);
            drop(content);
            return;
        };
        queued.failed = content.is_pulled() && !live;
        queued.for_sender = for_sender;
        let now = Instant::now();
        // An instant past what there is: tried at once.
        queued.not_before = Some(now.checked_add(self.retry_after).unwrap_or(now));
        queued.content = Some(content);
    }

    /// One of the pair's pulls is done, or wasn't made.
    fn release(&self, from: u64, to: u64) {
        let mut state = self.lock();
        release(&mut state, from, to);
    }

    /// One of the pair's pulls ended: the sender's channel has room for
    /// another, which those waiting for it may take. Not as a pull is
    /// refused, which would wake the others refused to be refused in turn,
    /// round and round.
    fn pull_ended(&self, from: u64, to: u64) {
        let mut guard = self.lock();
        let state = &mut *guard;
        release(state, from, to);
        for receiver in state.receivers.values_mut() {
            for queued in &mut receiver.queued {
                if queued.from == from && queued.for_sender {
                    queued.for_sender = false;
                    queued.not_before = None;
                }
            }
        }
    }
}

fn release<C>(state: &mut State<C>, from: u64, to: u64) {
    if let Some(pulls) = state.pulling.get_mut(&(from, to)) {
        *pulls = pulls.saturating_sub(1);
        if *pulls == 0 {
            state.pulling.remove(&(from, to));
        }
    }
}

/// The lock of what is kept: in tests, it says so to a content let go
/// under it.
struct Locked<'a, C>(MutexGuard<'a, State<C>>);

impl<C> std::ops::Deref for Locked<'_, C> {
    type Target = State<C>;

    fn deref(&self) -> &State<C> {
        &self.0
    }
}

impl<C> std::ops::DerefMut for Locked<'_, C> {
    fn deref_mut(&mut self) -> &mut State<C> {
        &mut self.0
    }
}

#[cfg(test)]
impl<C> Drop for Locked<'_, C> {
    fn drop(&mut self) {
        tests::LOCKED.set(false);
    }
}

fn log_unsent(sent: Result<(), SendError>) {
    if let Err(error) = sent {
        tracing::debug!(
            ?error,
            "a message's content wasn't sent: its renderer is gone"
        );
    }
}

/// A pull's place among its pair's, and a share of its content, which its
/// pipe holds: let go (by the channel that feeds it, with that channel's
/// lock held) once it is done.
struct Slot<C: Content> {
    shared: Weak<Shared<C>>,
    runtime: tokio::runtime::Handle,
    from: u64,
    to: u64,
    share: Option<Box<dyn Send>>,
}

impl<C: Content> Drop for Slot<C> {
    fn drop(&mut self) {
        let shared = self.shared.upgrade();
        if let Some(shared) = &shared {
            shared.pull_ended(self.from, self.to);
        }
        // Let go of on the runtime, not here: it tells its sender, on a
        // channel whose lock may be the other way round from the one held
        // here.
        let share = self.share.take();
        drop(self.runtime.spawn(async move {
            drop(share);
            if let Some(shared) = shared {
                shared.pump();
            }
        }));
    }
}

/// The pender of one renderer's channel: numbers the contents for it.
/// Holds the contents weakly: they hold the way to the renderer, which
/// holds this.
struct ForReceiver<C> {
    contents: Weak<Shared<C>>,
    to: u64,
}

impl<C: Content> ForReceiver<C> {
    fn pend(&self, content: C) -> Result<u64, C> {
        let Some(shared) = self.contents.upgrade() else {
            return Err(content);
        };
        let mut guard = shared.lock();
        let state = &mut *guard;
        let from = content.from();
        // Its sender went already: it comes as none, after its message.
        let failed = content.is_pulled() && !state.senders.contains_key(&from);
        let Some(receiver) = state.receivers.get_mut(&self.to) else {
            return Err(content);
        };
        let id = receiver.next_id;
        let Some(next) = id.checked_add(1) else {
            return Err(content);
        };
        receiver.next_id = next;
        receiver.queued.push_back(Queued {
            id,
            from,
            content: Some(content),
            failed,
            sent: false,
            not_before: None,
            for_sender: false,
        });
        Ok(id)
    }

    fn unpend(&self, id: u64) -> Option<C> {
        let shared = self.contents.upgrade()?;
        let mut state = shared.lock();
        let receiver = state.receivers.get_mut(&self.to)?;
        let i = receiver.queued.iter().position(|queued| queued.id == id)?;
        receiver.queued.remove(i)?.content
    }

    fn sent(&self, ids: &[u64]) {
        let Some(shared) = self.contents.upgrade() else {
            return;
        };
        {
            let mut state = shared.lock();
            if let Some(receiver) = state.receivers.get_mut(&self.to) {
                for queued in &mut receiver.queued {
                    if ids.contains(&queued.id) {
                        queued.sent = true;
                    }
                }
            }
        }
        shared.spawn_pump();
    }
}

impl Pender for ForReceiver<Pended> {
    fn pend(&self, bytes: Pended) -> Result<u64, Pended> {
        ForReceiver::pend(self, bytes)
    }

    fn unpend(&self, id: u64) -> Option<Pended> {
        ForReceiver::unpend(self, id)
    }

    fn sent(&self, ids: &[u64]) {
        ForReceiver::sent(self, ids);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicBool, Ordering};

    use bytes::Bytes;
    use crossbeam_channel::Receiver as Got;
    use ipc::data_pipe::{self, Read};

    use super::*;

    thread_local! {
        /// Whether this thread holds the lock of what is kept.
        pub(super) static LOCKED: Cell<bool> = const { Cell::new(false) };
    }

    /// What became of the contents of a test.
    #[derive(Default)]
    struct Drops {
        /// The tags of those let go, in that order.
        tags: Mutex<Vec<u64>>,
        /// The tags of the shares their pipes held, as they were let go,
        /// and on which thread.
        shares: Mutex<Vec<(u64, std::thread::ThreadId)>>,
        /// Whether one was let go with the lock held.
        under_lock: AtomicBool,
    }

    /// A share of a content: let go, its sender would be told.
    struct Share {
        tag: u64,
        drops: Arc<Drops>,
    }

    impl Drop for Share {
        fn drop(&mut self) {
            if LOCKED.get() {
                self.drops.under_lock.store(true, Ordering::Relaxed);
            }
            self.drops
                .shares
                .lock()
                .unwrap()
                .push((self.tag, std::thread::current().id()));
        }
    }

    /// What a content's next open does first, whichever content it is.
    type BeforeOpen = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

    /// A content: its pipe has its tag. Its opens are refused as long as
    /// `refusals` says, and counted in `opens`.
    struct Fake {
        tag: u64,
        from: u64,
        pulled: bool,
        refusals: Arc<Mutex<usize>>,
        opens: Arc<Mutex<usize>>,
        before_open: BeforeOpen,
        drops: Arc<Drops>,
    }

    impl Content for Fake {
        fn from(&self) -> u64 {
            self.from
        }

        fn is_pulled(&self) -> bool {
            self.pulled
        }

        fn open(&self) -> Result<Consumer, ReadError> {
            let before = self.before_open.lock().unwrap().take();
            if let Some(before) = before {
                before();
            }
            let mut opens = self.opens.lock().unwrap();
            *opens = opens.saturating_add(1);
            let mut refusals = self.refusals.lock().unwrap();
            if *refusals > 0 {
                *refusals = refusals.saturating_sub(1);
                return Err(ReadError::Refused);
            }
            let (mut producer, consumer) = data_pipe::create(8);
            producer
                .try_write(Bytes::copy_from_slice(&self.tag.to_le_bytes()))
                .unwrap();
            Ok(consumer)
        }

        fn share(&self) -> Box<dyn Send> {
            Box::new(Share {
                tag: self.tag,
                drops: self.drops.clone(),
            })
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            if LOCKED.get() {
                self.drops.under_lock.store(true, Ordering::Relaxed);
            }
            self.drops.tags.lock().unwrap().push(self.tag);
        }
    }

    struct World {
        contents: RelayContents<Fake>,
        refusals: Arc<Mutex<usize>>,
        opens: Arc<Mutex<usize>>,
        before_open: BeforeOpen,
        drops: Arc<Drops>,
        _network: crate::NetworkContext,
    }

    /// A renderer of a test: what it was sent, by id.
    struct Renderer {
        pender: ForReceiver<Fake>,
        got: Got<(u64, Option<Consumer>)>,
    }

    impl World {
        fn new() -> Self {
            Self::with_retry_after(RETRY_AFTER)
        }

        /// One whose contents refused are tried again no sooner than
        /// `retry_after`, unless something else wakes them.
        fn with_retry_after(retry_after: Duration) -> Self {
            let network =
                crate::NetworkContext::start(crate::NetworkContextParams::default()).unwrap();
            Self {
                contents: RelayContents::with_retry_after(network.runtime_handle(), retry_after),
                refusals: Arc::default(),
                opens: Arc::default(),
                before_open: Arc::default(),
                drops: Arc::default(),
                _network: network,
            }
        }

        /// Renderer `id`, whose channel's end is `id + 10`. Its channel
        /// refuses the first `refused` pipes sent it.
        fn renderer(&self, id: u64, refused: usize) -> Renderer {
            let (tx, got) = crossbeam_channel::unbounded();
            let refused = Mutex::new(refused);
            let send: SendContent = Arc::new(move |id, pipe| {
                let mut refused = refused.lock().unwrap();
                if pipe.is_some() && *refused > 0 {
                    *refused = refused.saturating_sub(1);
                    return Err(SendError::Refused);
                }
                tx.send((id, pipe)).map_err(|_| SendError::Gone)
            });
            Renderer {
                pender: self.contents.start(id, end(id), send),
                got,
            }
        }

        fn content(&self, tag: u64, from: u64, pulled: bool) -> Fake {
            Fake {
                tag,
                from: end(from),
                pulled,
                refusals: self.refusals.clone(),
                opens: self.opens.clone(),
                before_open: self.before_open.clone(),
                drops: self.drops.clone(),
            }
        }

        /// Has the next open of a content do `before` first, the lock not
        /// held (as a pump opens one).
        fn before_next_open(&self, before: impl FnOnce() + Send + 'static) {
            *self.before_open.lock().unwrap() = Some(Box::new(before));
        }

        fn opens(&self) -> usize {
            *self.opens.lock().unwrap()
        }

        /// The contents put back for `to` to be tried again: whether each
        /// waits for its sender.
        fn put_back(&self, to: u64) -> Vec<bool> {
            self.contents
                .0
                .lock()
                .receivers
                .get(&to)
                .map_or_else(Vec::new, |receiver| {
                    receiver
                        .queued
                        .iter()
                        .filter(|queued| queued.content.is_some() && queued.not_before.is_some())
                        .map(|queued| queued.for_sender)
                        .collect()
                })
        }

        fn refuse_opens(&self, refusals: usize) {
            *self.refusals.lock().unwrap() = refusals;
        }

        fn dropped(&self) -> Vec<u64> {
            let mut tags = self.drops.tags.lock().unwrap().clone();
            tags.sort_unstable();
            tags
        }

        /// The shares let go of, and on which thread.
        fn shares(&self) -> Vec<(u64, std::thread::ThreadId)> {
            self.drops.shares.lock().unwrap().clone()
        }

        fn pulling(&self, from: u64, to: u64) -> usize {
            self.contents
                .0
                .lock()
                .pulling
                .get(&(end(from), to))
                .copied()
                .unwrap_or(0)
        }

        fn queued(&self, to: u64) -> usize {
            self.contents
                .0
                .lock()
                .receivers
                .get(&to)
                .map_or(0, |receiver| receiver.queued.len())
        }
    }

    impl Drop for World {
        fn drop(&mut self) {
            if !std::thread::panicking() {
                assert!(
                    !self.drops.under_lock.load(Ordering::Relaxed),
                    "a content was let go with the lock held"
                );
            }
        }
    }

    fn end(renderer: u64) -> u64 {
        renderer + 10
    }

    impl Renderer {
        fn pend(&self, content: Fake) -> u64 {
            let Ok(id) = self.pender.pend(content) else {
                panic!("not pended");
            };
            id
        }

        /// The next it was sent: its id, and the tag its pipe has.
        fn next(&self) -> (u64, Option<u64>, Option<Consumer>) {
            let (id, pipe) = self
                .got
                .recv_timeout(Duration::from_secs(10))
                .expect("a content comes");
            let Some(mut pipe) = pipe else {
                return (id, None, None);
            };
            let mut tag = Vec::new();
            loop {
                match pipe.read(8) {
                    Read::Data(bytes) => tag.extend_from_slice(&bytes),
                    Read::Empty => std::thread::yield_now(),
                    Read::Done => break,
                }
            }
            let tag = u64::from_le_bytes(tag.try_into().unwrap());
            (id, Some(tag), Some(pipe))
        }

        fn nothing_more(&self) {
            assert!(self.got.try_recv().is_err(), "nothing more was sent");
        }
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "{what} never happened");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_content_follows_the_message_that_names_it_and_goes_once() {
        let world = World::new();
        let _a = world.renderer(1, 0);
        let x = world.renderer(2, 0);
        assert_eq!(x.pend(world.content(100, 1, true)), 0);
        assert_eq!(x.pend(world.content(101, 1, false)), 1);
        x.pender.sent(&[1]);
        let (id, tag, _pipe) = x.next();
        assert_eq!((id, tag), (1, Some(101)));
        x.nothing_more();
        x.pender.sent(&[0]);
        let (id, tag, _pipe) = x.next();
        assert_eq!((id, tag), (0, Some(100)));
        wait_until("both let go", || world.dropped() == [100, 101]);
        assert_eq!(world.queued(2), 0);
        x.nothing_more();
    }

    #[test]
    fn its_sender_is_told_once_its_pipe_is_done_and_not_where_the_pipe_went() {
        let world = World::new();
        let _a = world.renderer(1, 0);
        let x = world.renderer(2, 0);
        x.pend(world.content(5, 1, true));
        x.pender.sent(&[0]);
        let (_, _, pipe) = x.next();
        wait_until("the browser's own let go", || world.dropped() == [5]);
        // The pipe's share keeps it at the sender: a sender that ends
        // waits for it, and its pull isn't cut short.
        assert!(world.shares().is_empty());
        // Let go of here, as a channel does with its lock held.
        drop(pipe);
        wait_until("its share let go", || !world.shares().is_empty());
        let shares = world.shares();
        assert_eq!(shares.len(), 1);
        assert_eq!(shares[0].0, 5);
        assert_ne!(shares[0].1, std::thread::current().id());
    }

    #[test]
    fn a_pair_pulls_two_at_once_and_the_senders_others_go_on() {
        let world = World::new();
        let _a = world.renderer(1, 0);
        let _b = world.renderer(3, 0);
        let x = world.renderer(2, 0);
        let y = world.renderer(4, 0);
        for tag in 0..3 {
            x.pend(world.content(tag, 1, true));
        }
        x.pender.sent(&[0, 1, 2]);
        let (first, _, first_pipe) = x.next();
        let (second, _, _second_pipe) = x.next();
        assert_eq!((first, second), (0, 1));
        assert_eq!(world.pulling(1, 2), PULLS_PER_PAIR);
        // Another sender's, and the same sender's for another receiver.
        let from_b = x.pend(world.content(10, 3, true));
        let to_y = y.pend(world.content(11, 1, true));
        x.pender.sent(&[from_b]);
        y.pender.sent(&[to_y]);
        assert_eq!(x.next().1, Some(10));
        assert_eq!(y.next().1, Some(11));
        x.nothing_more();
        // A pipe done with frees its pair's slot.
        drop(first_pipe);
        let (third, tag, _third_pipe) = x.next();
        assert_eq!((third, tag), (2, Some(2)));
        assert_eq!(world.pulling(1, 2), PULLS_PER_PAIR);
    }

    #[test]
    fn a_pull_or_a_pipe_refused_is_tried_again_till_it_goes() {
        let world = World::new();
        let _a = world.renderer(1, 0);
        let x = world.renderer(2, 1);
        world.refuse_opens(2);
        x.pend(world.content(7, 1, true));
        x.pender.sent(&[0]);
        let (id, tag, pipe) = x.next();
        assert_eq!((id, tag), (0, Some(7)));
        assert_eq!(*world.refusals.lock().unwrap(), 0);
        x.nothing_more();
        // The refused pipe's slot went with it.
        assert_eq!(world.pulling(1, 2), 1);
        drop(pipe);
        wait_until("its slot freed", || world.pulling(1, 2) == 0);
    }

    /// Long enough that whatever is tried again sooner was woken.
    const NEVER: Duration = Duration::from_secs(3600);

    #[test]
    fn a_pull_the_sender_had_no_room_for_is_tried_again_as_one_of_its_pulls_ends() {
        let world = World::with_retry_after(NEVER);
        let _a = world.renderer(1, 0);
        let x = world.renderer(2, 0);
        let y = world.renderer(3, 0);
        x.pend(world.content(0, 1, true));
        x.pender.sent(&[0]);
        let (_, _, pulled) = x.next();
        world.refuse_opens(1);
        y.pend(world.content(1, 1, true));
        y.pender.sent(&[0]);
        wait_until("put back for its sender", || world.put_back(3) == [true]);
        // A pull of the sender's for another receiver.
        drop(pulled);
        let (id, tag, _pipe) = y.next();
        assert_eq!((id, tag), (0, Some(1)));
    }

    #[test]
    fn a_pipe_refused_wakes_none_refused_alike() {
        let world = World::with_retry_after(NEVER);
        let _a = world.renderer(1, 0);
        let x = world.renderer(2, usize::MAX);
        x.pend(world.content(0, 1, true));
        x.pend(world.content(1, 1, true));
        x.pender.sent(&[0, 1]);
        // Each pipe refused frees its pull, which wakes those waiting
        // for the sender only: not the other, which would go round.
        wait_until("both put back", || world.put_back(2) == [false, false]);
        assert_eq!(world.opens(), 2);
        assert_eq!(world.pulling(1, 2), 0);
    }

    #[test]
    fn a_senders_content_comes_as_none_once_it_is_gone_but_in_its_region_still() {
        let world = World::new();
        let _a = world.renderer(1, 0);
        let x = world.renderer(2, 0);
        // One it couldn't pull, before and after its sender went.
        world.refuse_opens(usize::MAX);
        let refused = x.pend(world.content(0, 1, true));
        x.pender.sent(&[refused]);
        wait_until("a pull refused", || {
            *world.refusals.lock().unwrap() < usize::MAX
        });
        let pulled = x.pend(world.content(1, 1, true));
        let region = x.pend(world.content(2, 1, false));
        world.contents.renderer_gone(1);
        // Only now: the one refused is tried again as none.
        world.refuse_opens(0);
        let after = x.pend(world.content(3, 1, true));
        x.pender.sent(&[pulled, region, after]);
        let mut got: Vec<(u64, Option<u64>)> = (0..4)
            .map(|_| {
                let (id, tag, _) = x.next();
                (id, tag)
            })
            .collect();
        got.sort_unstable();
        assert_eq!(
            got,
            [
                (refused, None),
                (pulled, None),
                (region, Some(2)),
                (after, None)
            ]
        );
        x.nothing_more();
        wait_until("all let go", || world.dropped() == [0, 1, 2, 3]);
    }

    /// Its sender goes as a pump opens it: what is queued then isn't that
    /// one, which the pump has. Its pull refused (the sender's channel is
    /// over), it comes as none, not tried again and again.
    #[test]
    fn a_content_whose_sender_goes_as_it_is_opened_comes_as_none() {
        let world = World::new();
        let _a = world.renderer(1, 0);
        let x = world.renderer(2, 0);
        world.refuse_opens(usize::MAX);
        let contents = RelayContents(world.contents.0.clone());
        world.before_next_open(move || contents.renderer_gone(1));
        let id = x.pend(world.content(0, 1, true));
        x.pender.sent(&[id]);
        let (got, tag, _) = x.next();
        assert_eq!((got, tag), (id, None));
        assert_eq!(world.opens(), 1);
        x.nothing_more();
        wait_until("let go", || world.dropped() == [0]);
    }

    #[test]
    fn what_is_kept_for_a_receiver_goes_with_it() {
        let world = World::new();
        let _a = world.renderer(1, 0);
        let x = world.renderer(2, 0);
        x.pend(world.content(0, 1, true));
        x.pender.sent(&[0]);
        let (_, _, pipe) = x.next();
        wait_until("a content let go once sent", || world.dropped() == [0]);
        x.pend(world.content(1, 1, true));
        x.pend(world.content(2, 1, false));
        world.contents.renderer_gone(2);
        assert_eq!(world.queued(2), 0);
        assert_eq!(world.pulling(1, 2), 0);
        assert_eq!(world.dropped(), [0, 1, 2]);
        let Err(content) = x.pender.pend(world.content(3, 1, true)) else {
            panic!("pended for a renderer gone");
        };
        drop(content);
        drop(pipe);
        x.pender.sent(&[1, 2]);
        x.nothing_more();
        assert_eq!(world.pulling(1, 2), 0);
    }

    #[test]
    fn a_content_taken_back_is_never_sent_and_its_number_never_given_again() {
        let world = World::new();
        let _a = world.renderer(1, 0);
        let x = world.renderer(2, 0);
        let taken = x.pend(world.content(0, 1, true));
        assert_eq!(x.pender.unpend(taken).map(|content| content.tag), Some(0));
        assert!(x.pender.unpend(taken).is_none());
        let next = x.pend(world.content(1, 1, true));
        assert_ne!(next, taken);
        x.pender.sent(&[taken, next]);
        assert_eq!(x.next().0, next);
        x.nothing_more();
    }
}
