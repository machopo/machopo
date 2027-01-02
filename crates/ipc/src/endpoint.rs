//! One end of a channel between two processes, whole (the place of Mojo's
//! `Channel` on its IO thread together with what `mojo/core` does for
//! messages, shared buffers and data pipes): the core's parts put to work
//! over a [`Platform`]. A [`Link`] is what any thread sends with; an
//! [`Endpoint`] is the IO thread's. A process has one IO thread, whose
//! loop is an [`IoLoop`]: it waits on every channel the process has at
//! once (a platform's [`Waiter`]) and turns the endpoint of the one
//! something came for (Chromium's IO thread and its `MessagePumpForIO`).
//!
//! The order of what an endpoint does in a turn is here once, for every
//! platform and for both kinds of process, because the core's guarantees
//! rest on it: a region is told of before a message names it and given
//! back once what named it was read; a pipe is opened before a message
//! names it, its bytes are in its ring before they are told of, and go
//! only as far as its reader has room; its ring is another pipe's only
//! once its reader closed it.
//!
//! Only one end of a channel makes regions (the one that may attach
//! handles, a Browser): the numbers of both directions' regions are its
//! own. It is the one that sends open files and channels' ends too, and
//! the one that opens pipes: their rings are regions of its own. On a
//! channel between two peers that don't trust each other neither end
//! makes any: the host of both does, and gives each its own mapping of
//! them over its channel to it ([`direct`]).

mod direct;

use std::fs::File;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Duration;

use base::AtomicSequenceNumber;
use base::memory::{self, Part};
use base::memory_dump::Kind;
use bytes::Bytes;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::channel_end::{self, ChannelEnd};
use crate::codec::{self, Place, Resolve};
pub use crate::core::channel::Wake;
use crate::core::channel::{self, Gone, Receiver, SendError as ChannelError, Sender, Transport};
use crate::core::control::{CONTROL_DESTINATION, Control};
use crate::core::frame::{BUFFER_KEPT, BadMessage, Message};
use crate::core::getter::part;
use crate::core::pipe::{Incoming, Outgoing, ReadReport};
use crate::core::region::{Given, Memory, Pool, Rings, Table, class_len};
pub use crate::core::region::{LargeRegions, Limits};
use crate::data_pipe::{self, Consumer, Read, ReadObserver, RingProducer, TryWriteError};
use crate::getter::{Getter, Pull, ReadError};
use crate::relay_bytes::{Pended, Pender};
use crate::shared_buffer::{self, Mapped, Owner, Relayed, Writer};
use direct::{Coming, Direct, DirectOp, Directs, Joined};
pub(crate) use direct::{DIRECT_END_NAME, DirectRun};
pub use direct::{DirectChannel, DirectConfig, DirectEnd, DirectEnds};

/// What there is for an endpoint to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Bytes from the peer, and the handles that came with them.
    Read,
    /// The transport has room again.
    Writable,
    /// The end's wake was called ([`Sender::on_wake`]): it has something
    /// to do that nothing came from the peer for (a queue to write, a
    /// pipe to feed, a close).
    Woken,
    /// The peer is gone.
    PeerGone,
}

/// What a platform does for one channel's end, and nothing else: it moves
/// bytes and handles and maps memory. Waiting is not a channel's: a
/// process's one IO thread waits on all its channels together, with the
/// platform's [`Waiter`]. What to make of anything is the endpoint's.
///
/// One thing a platform must see to itself: a handle it hands up is one
/// the kernel moved into this process for the message, never a value the
/// peer wrote. Where handles cross as values in the bytes (a system
/// where the sender duplicates them into the receiver), an end whose
/// peer may attach none looks at no value and hands no handle up, so
/// the core refuses the message that says it has one: a value is a
/// handle of this process's own, of the peer's choosing.
pub trait Platform: Transport<Handle: Send> + Send + Sync + Sized + 'static {
    /// A mapping of shared memory. Shared between the threads of a
    /// process: whoever holds bytes that crossed in a region keeps its
    /// mapping, on a thread of its own.
    type Memory: Memory + Send + Sync + 'static;

    /// What an IO thread waits on this platform's channels with.
    type Waiter: Waiter<Self>;

    /// A lane's region between its making and its reader's being handed
    /// it: what the reader's handle is made of.
    type Lane: Send + 'static;

    /// A peer's end of a new channel, on its way to it in a message
    /// ([`ChannelEnd`], [`DirectEnd`]). It attaches no handles: an end that
    /// does is a host's own, and what it takes to attach them (where the
    /// sender puts them in the receiver, the receiver's process) has no
    /// place in one that goes to a peer.
    type End: Send + 'static;

    /// Whether a child's end attaches
    /// [`PlatformHandle`](crate::platform_handle::PlatformHandle)s for its
    /// host on this platform, where the channel says it may
    /// ([`Config::child_attaches_platform_handles`]). Where it is `false`
    /// the setting is nothing: the child's end attaches none and the
    /// host's takes none, as on a channel without it. Only where the
    /// kernel moves the handles: a value the child wrote is never one.
    const CHILD_ATTACHES_PLATFORM_HANDLES: bool;

    /// Maps `len` bytes of the region a handle from the peer is, to write
    /// when `writable`, counted as `kind`. `None` when the handle isn't such
    /// a region.
    fn map(
        &self,
        handle: Self::Handle,
        len: usize,
        writable: bool,
        kind: Kind,
    ) -> Option<Self::Memory>;

    /// The channel is over at this end: the transport is shut, so the
    /// peer's platform says this end is gone. Called once, by the IO
    /// thread.
    fn shut(&self);

    /// Makes a region of `len` bytes: this end's mapping of it, and the
    /// handle that gives the peer its own, to write when `peer_writes` and
    /// only to read otherwise. This end's is counted as `kind`.
    fn create(
        &self,
        len: usize,
        peer_writes: bool,
        kind: Kind,
    ) -> Option<(Self::Memory, Self::Handle)>;

    /// Makes a region of `len` bytes for the peer to write and the peer
    /// of another channel to read: this end's mapping of it (to read),
    /// the handle that gives the peer its own to write, and what the
    /// reader's handle is made of once the peer has mapped it. `None`
    /// when the platform has no such regions: what would go in one is
    /// copied by this end instead. This end's mapping is counted as `kind`.
    fn create_lane(
        &self,
        len: usize,
        kind: Kind,
    ) -> Option<(Self::Memory, Self::Handle, Self::Lane)>;

    /// The handle that gives this channel's peer its own mapping of a
    /// lane's region, only to read, however the peer holds it. Called
    /// once the peer that writes the region said it mapped it: where
    /// reading only is the object's and not the handle's, nothing maps it
    /// to write after this.
    fn lane_reader(&self, lane: Self::Lane) -> Option<Self::Handle>;

    /// The handle that takes `file` to the peer. `None` when files don't
    /// cross on this platform.
    fn send_file(&self, file: File) -> Option<Self::Handle>;

    /// The file a handle from the peer is. `None` when files don't cross
    /// on this platform, or it isn't one.
    fn file(&self, handle: Self::Handle) -> Option<File>;

    /// Another channel between this end and its own peer: this process's
    /// end of it, which attaches handles as this one does, and the peer's.
    /// What the platform needs to know of the peer (who it is) is on this
    /// channel. `None` when this platform makes none, or this end attaches
    /// none.
    fn channel_to_peer(&self) -> Option<(Self, Self::End)>;

    /// A new channel's two ends, neither of which attaches handles or
    /// takes any ([`DirectEnd`]). Where handles cross as values, neither
    /// reads any of its peer's bytes as one. `None` when this platform
    /// makes none.
    fn direct_ends(&self) -> Option<(Self::End, Self::End)>;

    /// [`end`](Self::end), of a channel [`direct_ends`](Self::direct_ends)
    /// made: the message says which of the two kinds its handles are, as
    /// they alone may not.
    fn direct_end(&self, handles: Vec<Self::Handle>) -> Option<Self::End>;

    /// The handles that take `end` to the peer, which no longer has it
    /// here. `None` when ends don't cross on this platform.
    fn send_end(&self, end: Self::End) -> Option<Vec<Self::Handle>>;

    /// The end handles from the peer are. `None` when ends don't cross on
    /// this platform, or they aren't one.
    fn end(&self, handles: Vec<Self::Handle>) -> Option<Self::End>;

    /// The end of a channel `end` is, for [`endpoint`].
    fn channel(end: Self::End) -> Self;
}

/// Which of an IO thread's channels: the loop's name for one.
pub type Key = u32;

/// What a wait came back with.
pub enum Waited<'a, H> {
    /// The [`Waiter::interrupter`] was called.
    Interrupted,
    /// Something for the channel `key`: [`Event::Read`], with the bytes
    /// lent and the handles that came with them; [`Event::Writable`]; or
    /// [`Event::PeerGone`]. The bytes are lent, not handed over, so a
    /// platform that has them in memory of its own (a message mapped out
    /// of line) copies them nowhere.
    Channel {
        key: Key,
        event: Event,
        bytes: &'a [u8],
        handles: &'a mut Vec<H>,
    },
}

/// What an IO thread waits with: all of a process's channels at once (a
/// port set, an epoll, a completion port), and a way to be woken. One a
/// thread, used by that thread alone.
pub trait Waiter<P: Platform>: Sized {
    /// `None` when the system gives none.
    fn new() -> Option<Self>;

    /// What ends [`Waiter::wait`] from another thread: a wait under way
    /// returns [`Waited::Interrupted`], and so does the next if none is.
    fn interrupter(&self) -> Wake;

    /// `channel` is waited on from now, as `key`. `false` when it can't
    /// be (it is shut already).
    fn add(&mut self, key: Key, channel: &P) -> bool;

    /// The channel `key` is no longer waited on.
    fn remove(&mut self, key: Key);

    /// Waits until there is something to do, then has `then` do it.
    fn wait<R>(&mut self, mut then: impl FnOnce(Waited<'_, P::Handle>) -> R) -> R {
        loop {
            match self.wait_for(None, then) {
                Ok(done) => return done,
                Err(back) => then = back,
            }
        }
    }

    /// [`wait`](Self::wait), until `limit` has passed with nothing to do:
    /// `then` is given back. (A wake that comes to nothing may start the
    /// `limit` over.)
    fn wait_for<R, F>(&mut self, limit: Option<Duration>, then: F) -> Result<R, F>
    where
        F: FnOnce(Waited<'_, P::Handle>) -> R;
}

/// What an endpoint is made with.
#[derive(Debug, Clone, Copy)]
pub struct Config {
    /// How many destinations the layer above has at this end.
    pub destinations: u32,
    /// This end may attach handles, and so is the one that makes regions.
    pub may_attach: bool,
    /// The peer's end may.
    pub peer_may_attach: bool,
    /// The end that attaches no handles (a child's) may still attach one
    /// kind: [`PlatformHandle`](crate::platform_handle::PlatformHandle)s,
    /// which the other end hands on and never reads, so it needn't trust
    /// them. The same at both ends. Only where the platform lets a child
    /// ([`Platform::CHILD_ATTACHES_PLATFORM_HANDLES`]).
    pub child_attaches_platform_handles: bool,
    /// The peer may open pipes to this end. Each is memory this end keeps
    /// for it, so a peer that isn't trusted may open none.
    pub peer_may_open_pipes: bool,
    /// The most bytes of regions this end writes into, but for
    /// [`large_regions`](Self::large_regions).
    pub region_limit: usize,
    /// The most bytes of rings this end writes pipes' bytes into, free or
    /// a pipe's: past it, a pipe isn't opened. Only for the end that
    /// makes regions.
    pub ring_limit: usize,
    /// The most bytes of free rings kept for the pipes to come: past it,
    /// a ring a pipe is done with is let go.
    pub ring_spare: usize,
    /// The most bytes of the rings the getters the peer sent are pulled
    /// through, free or a pipe's: the end that makes regions makes them,
    /// and the peer writes them. Past it, a pull opens no pipe; at the
    /// peer, a ring granted past it is a bad message.
    pub pulled_ring_limit: usize,
    /// The most bytes of free rings for pulls kept for the pulls to come:
    /// past it, a ring a pull is done with is let go. Only for the end
    /// that makes regions.
    pub pulled_ring_spare: usize,
    /// The most bytes of regions this end makes for the peer to write
    /// into, asked for by either end, but for
    /// [`large_regions`](Self::large_regions). Only for the end that
    /// makes regions.
    pub peer_region_limit: usize,
    /// The regions the end that makes none writes its longest data into,
    /// apart from the bytes the two limits above are of: both ends hold it
    /// to them, so say the same here. With some, no region is longer than
    /// they are.
    pub large_regions: Option<LargeRegions>,
    /// The most memory that what waits to be written takes
    /// ([`channel::MAX_QUEUED_BYTES`]).
    pub queue_limit: usize,
}

impl Config {
    /// The regions this end writes into: the large ones are for the end
    /// that makes none.
    const fn limits(&self) -> Limits {
        Limits {
            bytes: self.region_limit,
            large: if self.may_attach {
                None
            } else {
                self.large_regions
            },
        }
    }

    /// The regions this end makes for its peer to write into.
    const fn peer_limits(&self) -> Limits {
        Limits {
            bytes: self.peer_region_limit,
            large: self.large_regions,
        }
    }
}

impl Config {
    /// The end that attaches no handles attaches platform handles, and
    /// its peer takes them: a child's, on a channel that lets it, where
    /// the platform does.
    const fn child_attaches_platform_handles<P: Platform>(&self) -> bool {
        self.child_attaches_platform_handles && P::CHILD_ATTACHES_PLATFORM_HANDLES
    }
}

/// Why something wasn't sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendError {
    /// The channel is over.
    Gone(Gone),
    /// This end's own mistake (a value that doesn't serialize, a message
    /// too long): nothing was sent, and the channel goes on.
    Refused,
}

impl From<ChannelError> for SendError {
    fn from(error: ChannelError) -> Self {
        match error {
            ChannelError::Gone(gone) => Self::Gone(gone),
            ChannelError::Encode(_) | ChannelError::HandlesNotAllowed => Self::Refused,
        }
    }
}

/// What the sending threads and the IO thread share, behind one lock: a
/// message's large bytes are placed, the regions they went in are told
/// of, and the message is sent, with nothing of another thread's between.
struct Out<P: Platform> {
    /// The regions this end writes into. Each mapping is shared with
    /// whoever took the region to write in place, who may hold it past
    /// the channel's end.
    pool: Pool<Arc<P::Memory>>,
    /// The next region's number, when this end makes them.
    next_region: u32,
    /// The pipes this end writes, and where their bytes come from.
    pipes: Outgoing,
    feeding: Vec<(u32, Consumer)>,
    /// The rings the pipes' bytes go in, each mapped by the peer to read.
    rings: Rings<Arc<P::Memory>>,
    /// The rings the getters' bytes are pulled through: at the end that
    /// makes regions, those it made for the peer to write and reads; at
    /// the other, those it was granted, and writes.
    pulled_rings: Rings<Arc<P::Memory>>,
    /// The next pull's pipe, at the end that pulls.
    next_pull: u32,
    /// The pipes opened to pull through, for the IO thread to take: it
    /// hears of their bytes.
    pulls: Vec<(u32, Piped)>,
    /// The bytes of the getters this end sent, by their numbers, kept for
    /// the peer to pull till it lets them go.
    getters: Vec<(u32, Bytes)>,
    /// Which of them are of bytes the peer hands on to another peer:
    /// what a renderer that ends waits to be let go of.
    relay_getters: Vec<u32>,
    /// The next getter's number.
    next_getter: u32,
    /// Regions asked for the peer to write into, for the IO thread to make
    /// (their mappings are its table's).
    to_grant: Vec<usize>,
    /// Where a message is put together, kept from one to the next, but for
    /// a long one's ([`BUFFER_KEPT`]).
    scratch: Vec<u8>,
    /// The regions of the lanes this end writes in: what the peer made
    /// for this end to write and one other peer of its own to read.
    lanes: Vec<LanePool<P>>,
    /// The regions of lanes that lead to this end's peer, by their
    /// numbers here: this end made them for peers of other channels to
    /// write.
    relays: Vec<Relay>,
    /// Lanes to open and to close, for the IO thread.
    lane_ops: Vec<LaneOp<P>>,
    /// The next number of the direct channels this end's peer has an end
    /// of, at the end that makes them.
    next_direct: u32,
    /// Direct channels to open, and regions to make for them, for the IO
    /// thread.
    direct_ops: Vec<DirectOp<P>>,
    /// The direct channels this end's peer, its host, gave this process an
    /// end of, by their numbers here: where the regions it makes for each
    /// go. Not kept by this: each is its end's.
    joined: Vec<(u32, Weak<Coming<P>>)>,
    /// The channel is over, or its IO thread's end is gone: no region
    /// is freed or granted from now on.
    over: bool,
}

/// The regions of one lane, at the end that writes them.
struct LanePool<P: Platform> {
    lane: u32,
    pool: Pool<Arc<P::Memory>>,
    /// The lane is over: nothing more is placed in it, and its regions
    /// go as they are given back.
    closed: bool,
}

/// A region of a lane that leads to this end's peer.
struct Relay {
    /// Its number in this channel.
    number: u32,
    /// The end whose peer writes it, and its number there.
    source: (u64, u32),
    /// A message of this channel names it, and the peer hasn't said it
    /// read it: what keeps its writer from writing it again.
    kept: Option<Relayed>,
    /// Its lane is over: no message names it again, and it goes when the
    /// peer has read it.
    withdrawn: bool,
}

/// What the layer above asks of the lanes this end's peer writes in.
enum LaneOp<P: Platform> {
    Open { lane: u32, reader: Weak<Inner<P>> },
    Close { lane: u32 },
}

struct Inner<P: Platform> {
    sender: Sender<P>,
    out: Mutex<Out<P>>,
    /// What [`Link::wait_region`] waits on, paired with `out`'s lock:
    /// told once a region of `pool` is free again, one more was granted,
    /// or the channel is over. Each is changed under that lock, which the
    /// waiter holds from looking to waiting, so a wait can't begin after
    /// what would end it.
    freed: Condvar,
    config: Config,
    /// Which end this is, of all the process made.
    id: u64,
    /// [`RELAYED`], of this end's messages alone: the process's counts
    /// every end's, which whoever counts for one channel can't tell
    /// apart.
    relayed: AtomicU64,
    /// What keeps bytes this end hands on to its peer with no region free
    /// for them ([`Link::set_pender`]): shared with whoever sends them
    /// later, set once.
    pender: OnceLock<Arc<dyn Pender>>,
    /// How many getters of bytes the peer hands on to another peer this
    /// end holds. Not `out`'s: a getter is let go of anywhere, `out`'s
    /// lock held or not.
    relay_getters_held: Mutex<usize>,
    /// The channel is a direct one: what this end has of the one to its
    /// host, which makes its regions.
    direct: Option<Joined<P>>,
}

/// How many times a message named a lane's region to its reader instead
/// of copying it, in this process.
static RELAYED: AtomicU64 = AtomicU64::new(0);

#[cfg(debug_assertions)]
thread_local! {
    /// This thread is in an endpoint's turn: it is an IO thread, which
    /// must not wait for a region.
    static IN_TURN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// [`IN_TURN`] for as long as it is held.
#[cfg(debug_assertions)]
struct InTurn(bool);

#[cfg(debug_assertions)]
impl InTurn {
    fn enter() -> Self {
        Self(IN_TURN.replace(true))
    }
}

#[cfg(debug_assertions)]
impl Drop for InTurn {
    fn drop(&mut self) {
        IN_TURN.set(self.0);
    }
}

/// How many times a message of this process's named a lane's region to
/// its reader, where it would have copied bytes of no lane: for whoever
/// measures, or checks that what crosses in lanes does.
pub fn relayed() -> u64 {
    RELAYED.load(Ordering::Relaxed)
}

/// The next end's `id`.
static NEXT_ID: AtomicSequenceNumber<u64> = AtomicSequenceNumber::<u64>::starting_at(1);

impl<P: Platform> Inner<P> {
    fn out(&self) -> MutexGuard<'_, Out<P>> {
        // A panic while holding it (an allocation failing) leaves the
        // channel no worse than the panic did.
        self.out
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Wakes whoever waits for a region ([`Link::wait_region`]): the pool
    /// changed, or the channel is over.
    fn freed(&self) {
        self.freed.notify_all();
    }

    fn platform(&self) -> &P {
        self.sender.transport()
    }

    fn control(&self, control: &Control, handles: Vec<P::Handle>) -> Result<(), SendError> {
        let mut payload = Vec::new();
        control.encode(&mut payload);
        Ok(self.sender.send(CONTROL_DESTINATION, &payload, handles)?)
    }

    /// Asks whoever makes the regions this end writes into for one more,
    /// of `len` bytes: the peer, or, of a direct channel, the host. `None`
    /// when there is nobody to ask.
    fn want(&self, len: u32) -> Option<()> {
        match &self.direct {
            Some(joined) => joined.want(len),
            None => self.control(&Control::Wanted { len }, Vec::new()).ok(),
        }
    }
}

impl<P: Platform> Owner for Inner<P> {
    fn give_back(&self, number: u32) {
        self.out().give_back(number);
        self.freed();
    }

    fn read(&self, number: u32) {
        // To a channel that is over there is nobody to tell.
        let _ = self.control(&Control::Released(vec![number]), Vec::new());
    }

    fn unique(&self) -> u64 {
        self.id
    }
}

impl<P: Platform> Out<P> {
    /// A region of this end's that was out is free again, whichever pool
    /// it is of. A lane that is over lets go of it.
    fn give_back(&mut self, number: u32) -> bool {
        if self.pool.give_back(number) {
            return true;
        }
        let Some(i) = self
            .lanes
            .iter_mut()
            .position(|lane| lane.pool.give_back(number))
        else {
            return false;
        };
        if let Some(lane) = self.lanes.get_mut(i)
            && lane.closed
        {
            lane.pool.remove(number);
            if lane.pool.total() == 0 {
                self.lanes.swap_remove(i);
            }
        }
        true
    }
}

/// Takes the region `number` of a lane that leads to `reader`'s peer
/// from it: no message names it after, and the peer unmaps it.
fn withdraw<P: Platform>(reader: &Inner<P>, number: u32) {
    let mut out = reader.out();
    let Some(i) = out.relays.iter().position(|relay| relay.number == number) else {
        return;
    };
    match out.relays.get_mut(i) {
        // The peer has yet to say it read it.
        Some(relay) if relay.kept.is_some() => relay.withdrawn = true,
        _ => {
            out.relays.swap_remove(i);
        }
    }
    // With the lock held: after every message that names it.
    let _ = reader.control(&Control::Withdrawn { number }, Vec::new());
}

/// Which end `inner` is, as a region's taker knows its owner
/// ([`shared_buffer::owner_id`]).
fn id_of<P: Platform>(inner: &Inner<P>) -> usize {
    std::ptr::from_ref(inner).cast::<()>().addr()
}

/// Places a message's large bytes in the pool, making a region for them
/// when no free one is long enough and this end may.
struct Placing<'a, P: Platform> {
    inner: &'a Inner<P>,
    pool: &'a mut Pool<Arc<P::Memory>>,
    next_region: &'a mut u32,
    pipes: &'a mut Outgoing,
    feeding: &'a mut Vec<(u32, Consumer)>,
    rings: &'a mut Rings<Arc<P::Memory>>,
    /// What this message placed, and the pipes opened for it, to take
    /// back if it isn't sent.
    placed: Vec<u32>,
    piped: Vec<u32>,
    /// The handles of the files in it, which go with it.
    handles: Vec<P::Handle>,
    /// The lane the message's large bytes are for, and its regions here.
    lane: Option<u32>,
    lanes: &'a mut Vec<LanePool<P>>,
    relays: &'a mut Vec<Relay>,
    /// What this message named of the regions of lanes to the peer.
    relayed: Vec<u32>,
    /// The channel was found over while a pipe in it was opened: what the
    /// message's sender is told, not that the message was refused.
    gone: Option<Gone>,
    getters: &'a mut Vec<(u32, Bytes)>,
    relay_getters: &'a mut Vec<u32>,
    next_getter: &'a mut u32,
    /// The getters kept for this message, to let go if it isn't sent.
    getters_kept: Vec<u32>,
    /// The numbers the pender gave this message's bytes, and the bytes it
    /// handed back: let go once the lock is (they tell their peer).
    pended: Vec<u64>,
    let_go: Vec<Pended>,
}

/// Opens a pipe to the peer, fed from `source`, its bytes in a ring of
/// this end's: a free one long enough, or one made for it. The ring is as
/// long as `source`'s capacity, or shorter when the body's length is
/// known and shorter (the [`class_len`] of it). Told to the peer now, so
/// before whatever names it. With `out`'s lock held. `Refused` when this
/// end makes no regions, its rings are at their limit, the platform has
/// none to give, or the numbers are spent.
fn open_pipe<P: Platform>(
    inner: &Inner<P>,
    pipes: &mut Outgoing,
    feeding: &mut Vec<(u32, Consumer)>,
    rings: &mut Rings<Arc<P::Memory>>,
    next_region: &mut u32,
    mut source: Consumer,
) -> Result<u32, SendError> {
    let capacity = source.capacity();
    let len = source
        .expected_len()
        .and_then(|len| usize::try_from(len).ok())
        .map_or(capacity, |len| len.min(capacity));
    let class = class_len(len).ok_or(SendError::Refused)?;
    let (ring, ring_len) = match rings.take(class) {
        Some(taken) => taken,
        None => {
            make_ring(inner, rings, next_region, class, false)?;
            rings.take(class).ok_or(SendError::Refused)?
        }
    };
    let Some(pipe) = pipes.open(ring, ring_len) else {
        give_back_ring(inner, rings, ring);
        return Err(SendError::Refused);
    };
    if let Err(error) = inner.control(&Control::PipeOpened { pipe, ring }, Vec::new()) {
        pipes.forget(pipe);
        give_back_ring(inner, rings, ring);
        return Err(error);
    }
    // The IO thread sends what the source has, each time it has more:
    // watching tells at once of what it has already, and the turn that
    // makes waits for `out`, so it finds the source here.
    let sender = inner.sender.clone();
    source.watch(move || sender.wake());
    feeding.push((pipe, source));
    Ok(pipe)
}

/// A ring of `len` bytes (a class) made, told to the peer, and free in
/// `rings`: for the peer only to read, or, `pulled`, to write the bytes
/// of pulls into. With `out`'s lock held: no message of another thread's
/// is numbered between its making and its telling.
fn make_ring<P: Platform>(
    inner: &Inner<P>,
    rings: &mut Rings<Arc<P::Memory>>,
    next_region: &mut u32,
    len: usize,
    pulled: bool,
) -> Result<(), SendError> {
    if !inner.config.may_attach || !rings.admits(len) {
        return Err(SendError::Refused);
    }
    let number = *next_region;
    let after = number.checked_add(1).ok_or(SendError::Refused)?;
    let granted_len = u32::try_from(len).map_err(|_| SendError::Refused)?;
    let (memory, handle) = inner
        .platform()
        .create(len, pulled, Kind::DataPipes)
        .ok_or(SendError::Refused)?;
    let _made = crate::trace::copy_span!("ipc::NewRing", len);
    let granted = if pulled {
        Control::RingGranted {
            number,
            len: granted_len,
        }
    } else {
        Control::Granted {
            number,
            len: granted_len,
            writable: false,
        }
    };
    // Told first: one the peer never heard of (the channel is over, or
    // won't take it) isn't kept, as nothing would let it go before the
    // last `Link` does.
    inner.control(&granted, vec![handle])?;
    *next_region = after;
    if rings.add(number, Arc::new(memory)).is_err() {
        // None is: it is a class, within the limit (as asked above) and
        // its number is new. Were one, the peer lets it go too.
        let _ = inner.control(&Control::Withdrawn { number }, Vec::new());
        return Err(SendError::Refused);
    }
    Ok(())
}

/// A pipe's ring free again, for the next pipe: free rings past the spare
/// are let go, longest first, and the peer told to unmap them. With
/// `out`'s lock held: no message names one after.
fn give_back_ring<P: Platform>(inner: &Inner<P>, rings: &mut Rings<Arc<P::Memory>>, ring: u32) {
    rings.give_back(ring);
    for (number, memory) in rings.trim() {
        let _dropped = crate::trace::copy_span!("ipc::DropRing", memory.len());
        let _ = inner.control(&Control::Withdrawn { number }, Vec::new());
    }
}

impl<P: Platform> Placing<'_, P> {
    /// A new region that holds `len` bytes, told to the peer: `None` when
    /// this end makes none, has its fill, or the platform has none to
    /// give.
    fn grow(&mut self, len: usize) -> Option<()> {
        if !self.inner.config.may_attach {
            return None;
        }
        let class = class_len(len)?;
        if self.pool.total().checked_add(class)? > self.inner.config.region_limit {
            return None;
        }
        let number = *self.next_region;
        let after = number.checked_add(1)?;
        let (memory, handle) = self.inner.platform().create(class, false, Kind::Messages)?;
        self.pool.add(number, Arc::new(memory)).ok()?;
        *self.next_region = after;
        let granted = Control::Granted {
            number,
            len: u32::try_from(class).ok()?,
            writable: false,
        };
        // A channel that is over sends nothing; the message these bytes
        // are for won't go either.
        self.inner.control(&granted, vec![handle]).ok()
    }
}

impl<P: Platform> Placing<'_, P> {
    /// `put` (as `place` does) with a region made, or asked for, when
    /// none is free for `len` bytes.
    fn place_with(
        &mut self,
        len: usize,
        put: impl Fn(&mut Pool<Arc<P::Memory>>) -> Option<u32>,
    ) -> Option<u32> {
        let number = match put(self.pool) {
            Some(number) => number,
            None if self.inner.config.may_attach => {
                self.grow(len)?;
                put(self.pool)?
            }
            None => {
                // These go in the message. The end that makes regions is
                // told there was none free for them: it may grant one
                // more, for the next that long. Nothing waits for it.
                if let Ok(len) = u32::try_from(len) {
                    let _ = self.inner.want(len);
                }
                return None;
            }
        };
        self.placed.push(number);
        Some(number)
    }

    /// `bytes` in a free region of the message's lane. With none, the
    /// end that makes them is asked for one, for the next that long.
    fn place_in_lane(&mut self, bytes: &[u8]) -> Option<u32> {
        let lane = self.lane?;
        let pool = self
            .lanes
            .iter_mut()
            .find(|pool| pool.lane == lane && !pool.closed);
        if let Some(number) = pool.and_then(|pool| pool.pool.put(bytes)) {
            self.placed.push(number);
            return Some(number);
        }
        if let Ok(len) = u32::try_from(bytes.len()) {
            let _ = self
                .inner
                .control(&Control::LaneWanted { len, lane }, Vec::new());
        }
        None
    }

    /// The handles `end` crosses as, with the message's: the first of
    /// them, and how many.
    fn attach_end(&mut self, end: P::End) -> Option<(u32, u32)> {
        let handles = self.inner.platform().send_end(end)?;
        // Past the most a message has, the core refuses the message.
        let first = u32::try_from(self.handles.len()).ok()?;
        let count = u32::try_from(handles.len()).ok()?;
        self.handles.extend(handles);
        Some((first, count))
    }

    fn give_back(&mut self, number: u32) {
        if self.pool.give_back(number) {
            return;
        }
        for lane in self.lanes.iter_mut() {
            if lane.pool.give_back(number) {
                return;
            }
        }
    }
}

impl<P: Platform> Place for Placing<'_, P> {
    fn place(&mut self, bytes: &[u8]) -> Option<u32> {
        // What has no region of its lane goes as bytes of no lane do: the
        // end that reads them copies them on.
        self.place_in_lane(bytes)
            .or_else(|| self.place_with(bytes.len(), |pool| pool.put(bytes)))
    }

    fn unplace(&mut self, number: u32) {
        self.give_back(number);
        self.placed.retain(|placed| *placed != number);
    }

    fn relay(&mut self, to: u64, number: u32, kept: &Relayed) -> bool {
        if to != self.inner.id {
            return false;
        }
        let relay = self.relays.iter_mut().find(|relay| relay.number == number);
        match relay {
            // The region its reader was handed for what this peer wrote,
            // and no other; one a message names already is still being
            // read, and its writer wasn't to write it again.
            Some(relay)
                if relay.source == kept.source() && relay.kept.is_none() && !relay.withdrawn =>
            {
                relay.kept = Some(kept.clone());
                self.relayed.push(number);
                #[expect(
                    clippy::disallowed_methods,
                    reason = "a count for whoever measures: nothing is decided by it, and a                               process doesn't relay 2^64 times"
                )]
                RELAYED.fetch_add(1, Ordering::Relaxed);
                #[expect(
                    clippy::disallowed_methods,
                    reason = "a count for whoever measures: nothing is decided by it, and an \
                              end doesn't relay 2^64 times"
                )]
                self.inner.relayed.fetch_add(1, Ordering::Relaxed);
                true
            }
            _ => false,
        }
    }

    fn unrelay(&mut self, number: u32) {
        self.relayed.retain(|relayed| *relayed != number);
        let Some(i) = self.relays.iter().position(|relay| relay.number == number) else {
            return;
        };
        let withdrawn = self.relays.get_mut(i).is_some_and(|relay| {
            relay.kept = None;
            relay.withdrawn
        });
        if withdrawn {
            self.relays.swap_remove(i);
        }
    }

    fn place_from(&mut self, source: &Relayed) -> Option<u32> {
        let (memory, len) = (source.memory(), source.len());
        self.place_with(len, |pool| pool.put_from(&**memory, len))
    }

    fn lend(&mut self, owner: usize, number: u32) -> bool {
        if owner != id_of(self.inner) || !self.pool.lend(number) {
            return false;
        }
        self.placed.push(number);
        true
    }

    fn pipe(&mut self, source: Consumer) -> Option<u32> {
        let opened = open_pipe(
            self.inner,
            self.pipes,
            self.feeding,
            self.rings,
            self.next_region,
            source,
        );
        let pipe = match opened {
            Ok(pipe) => pipe,
            Err(SendError::Gone(gone)) => {
                self.gone = Some(gone);
                return None;
            }
            Err(SendError::Refused) => return None,
        };
        self.piped.push(pipe);
        Some(pipe)
    }

    fn unpipe(&mut self, number: u32) {
        self.piped.retain(|piped| *piped != number);
        // The peer was told of the pipe: it is told there is nothing to
        // come, and closes it (its ring comes back then). The source
        // goes, and whoever writes it hears.
        self.feeding.retain(|(pipe, _)| *pipe != number);
        if self.pipes.end(number) {
            let _ = self
                .inner
                .control(&Control::PipeEnded { pipe: number }, Vec::new());
        }
    }

    fn file(&mut self, file: File) -> Option<u32> {
        if !self.inner.config.may_attach {
            return None;
        }
        // Past the most a message has, the core refuses the message.
        let index = u32::try_from(self.handles.len()).ok()?;
        self.handles.push(self.inner.platform().send_file(file)?);
        Some(index)
    }

    fn platform_handle(&mut self, handle: File) -> Option<u32> {
        let config = &self.inner.config;
        if !config.may_attach && !config.child_attaches_platform_handles::<P>() {
            return None;
        }
        // Past the most a message has, the core refuses the message.
        let index = u32::try_from(self.handles.len()).ok()?;
        self.handles.push(self.inner.platform().send_file(handle)?);
        Some(index)
    }

    fn end(&mut self, end: channel_end::Crossing) -> Option<(u32, u32)> {
        if !self.inner.config.may_attach {
            return None;
        }
        // Another platform's: not one of this end's to send.
        let end = end.downcast::<P::End>().ok()?;
        self.attach_end(*end)
    }

    fn direct_end(&mut self, end: channel_end::Crossing) -> Option<DirectRun> {
        let direct = end.downcast::<Direct<P>>().ok()?;
        // Only one this end made: it may attach handles, then.
        let (end, channel, writes) = direct.send_over(self.inner)?;
        let (first, count) = self.attach_end(end)?;
        Some((first, count, channel, writes))
    }

    fn getter(&mut self, bytes: Bytes) -> Option<u32> {
        // The end that makes regions pulls: nobody pulls from it, as
        // only it makes the rings to pull through (and nobody on a direct
        // channel, neither end of which makes any).
        if !self.inner.config.peer_may_attach {
            return None;
        }
        let number = *self.next_getter;
        // The last number there is names no getter: nothing is past it
        // for the next to be.
        *self.next_getter = number.checked_add(1)?;
        self.getters.push((number, bytes));
        self.getters_kept.push(number);
        Some(number)
    }

    fn relay_getter(&mut self, bytes: Bytes) -> Option<u32> {
        let number = self.getter(bytes)?;
        self.relay_getters.push(number);
        Some(number)
    }

    fn sends_getters(&self) -> bool {
        self.inner.config.peer_may_attach
    }

    fn ungetter(&mut self, number: u32) {
        self.getters_kept.retain(|kept| *kept != number);
        self.getters.retain(|(kept, _)| *kept != number);
        self.relay_getters.retain(|kept| *kept != number);
    }

    fn pend(&mut self, bytes: Pended) -> Option<u64> {
        let Some(pender) = self.inner.pender.get() else {
            self.let_go.push(bytes);
            return None;
        };
        match pender.pend(bytes) {
            Ok(id) => {
                self.pended.push(id);
                Some(id)
            }
            Err(bytes) => {
                self.let_go.push(bytes);
                None
            }
        }
    }

    fn unpend(&mut self, id: u64) {
        self.pended.retain(|pended| *pended != id);
        if let Some(bytes) = self.inner.pender.get().and_then(|pender| pender.unpend(id)) {
            self.let_go.push(bytes);
        }
    }
}

/// An endpoint's sending side, for any thread.
pub struct Link<P: Platform>(Arc<Inner<P>>);

impl<P: Platform> Clone for Link<P> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

/// What a message was put together in, emptied for the next by who writes
/// it: a long one's is let go of instead.
fn keep_no_long_ones(scratch: &mut Vec<u8>) {
    if scratch.capacity() > BUFFER_KEPT {
        *scratch = Vec::new();
    }
}

impl<P: Platform> Link<P> {
    /// Sends `message` to the peer's `destination`, without waiting. Its
    /// large bytes go by a region when there is one (when there is none,
    /// the end that makes them makes one, and the other asks it for one
    /// for the next time), and the data pipes
    /// in it ([`Consumer`]) go with it: each is opened to the peer before
    /// the message, and fed from then on. A message that isn't sent ends
    /// the pipes it had. So do the open files in it
    /// ([`ReadOnlyFile`](crate::file::ReadOnlyFile)), from the end that
    /// may attach handles: the peer is given handles of its own, at most
    /// [`MAX_HANDLES`](crate::core::frame::MAX_HANDLES) a message.
    pub fn send<T: Serialize + ?Sized>(
        &self,
        destination: u32,
        message: &T,
    ) -> Result<(), SendError> {
        self.send_in(destination, message, None)
    }

    /// [`send`](Self::send), with the message's large bytes in the
    /// regions of `lane`: what the peer made for this end to write and
    /// one other peer of its own to read, to whom it then hands the bytes
    /// without copying them. For a message to that reader and nobody
    /// else: whatever is written in a lane's region, its reader can read.
    /// With no free region of the lane, the bytes go as `send`'s do, and
    /// the peer is asked for one more.
    pub fn send_in_lane<T: Serialize + ?Sized>(
        &self,
        destination: u32,
        message: &T,
        lane: u32,
    ) -> Result<(), SendError> {
        self.send_in(destination, message, Some(lane))
    }

    fn send_in<T: Serialize + ?Sized>(
        &self,
        destination: u32,
        message: &T,
        lane: Option<u32>,
    ) -> Result<(), SendError> {
        let mut out = self.0.out();
        let Out {
            pool,
            next_region,
            pipes,
            feeding,
            rings,
            scratch,
            lanes,
            relays,
            getters,
            relay_getters,
            next_getter,
            ..
        } = &mut *out;
        scratch.clear();
        let mut placing = Placing {
            inner: &self.0,
            pool,
            next_region,
            pipes,
            feeding,
            rings,
            placed: Vec::new(),
            piped: Vec::new(),
            handles: Vec::new(),
            // A direct channel has none: its bytes go to one reader as they
            // are.
            lane: lane.filter(|_| self.0.direct.is_none()),
            lanes,
            relays,
            relayed: Vec::new(),
            gone: None,
            getters,
            relay_getters,
            next_getter,
            getters_kept: Vec::new(),
            pended: Vec::new(),
            let_go: Vec::new(),
        };
        // A pipe that couldn't be opened fails the encoding as anything
        // else does; the channel being over is told as it is.
        let encoded = codec::encode(message, &mut placing, scratch)
            .map_err(|_| placing.gone.map_or(SendError::Refused, SendError::Gone));
        if let Err(error) = encoded {
            // What was placed for it is free again; what was pended for
            // it goes, after the lock.
            let let_go = std::mem::take(&mut placing.let_go);
            keep_no_long_ones(scratch);
            drop(out);
            self.0.freed();
            drop(let_go);
            return Err(error);
        }
        let handles = std::mem::take(&mut placing.handles);
        let sent = self.0.sender.send(destination, scratch, handles);
        keep_no_long_ones(scratch);
        if sent.is_err() {
            // The peer gets no message that names what was placed for
            // this one, or the pipes opened for it: nobody will read
            // them or give them back.
            for number in std::mem::take(&mut placing.placed) {
                placing.unplace(number);
            }
            for number in std::mem::take(&mut placing.piped) {
                placing.unpipe(number);
            }
            for number in std::mem::take(&mut placing.relayed) {
                placing.unrelay(number);
            }
            for number in std::mem::take(&mut placing.getters_kept) {
                placing.ungetter(number);
            }
            for id in std::mem::take(&mut placing.pended) {
                placing.unpend(id);
            }
        }
        let pended = std::mem::take(&mut placing.pended);
        let let_go = std::mem::take(&mut placing.let_go);
        drop(out);
        if sent.is_err() {
            self.0.freed();
        }
        // Each of what was let go tells its peer; and the bytes the
        // message names by number may be sent from now on, after it.
        drop(let_go);
        if !pended.is_empty()
            && let Some(pender) = self.0.pender.get()
        {
            pender.sent(&pended);
        }
        Ok(sent?)
    }

    /// Which end this is, of all the process made: what bytes pended to
    /// a peer of another channel say they came over
    /// ([`Pended::from`]).
    pub fn unique(&self) -> u64 {
        self.0.id
    }

    /// Has `pender` keep the bytes this end hands on to its peer that no
    /// region of this end's is free for (bytes one peer sends another,
    /// [`RelayBytes`](crate::relay_bytes::RelayBytes)): without one they
    /// go in the message, or, a getter, aren't sent. Only for the end
    /// that makes regions, once: `false` if it had one.
    pub fn set_pender(&self, pender: Arc<dyn Pender>) -> bool {
        self.0.pender.set(pender).is_ok()
    }

    /// Another channel between this end and its own peer, for what isn't
    /// to wait behind what this one carries (nor be read by the thread
    /// that reads it): this process's end, and the peer's, to be sent to
    /// it in a message. This process's is the one that attaches handles
    /// there (its endpoint has [`Config::may_attach`]), as on this
    /// channel, and is never one a message takes: two of a host's peers
    /// talk over a channel neither end of which attaches any
    /// ([`direct_channel`](Self::direct_channel)). The two channels are
    /// apart from now on: either may be over with the other going on. Only
    /// for the end that makes regions; `None` when this platform makes
    /// none.
    pub fn channel_to_peer(&self) -> Option<(P, ChannelEnd<P>)> {
        if !self.0.config.may_attach {
            return None;
        }
        let (ours, theirs) = self.0.platform().channel_to_peer()?;
        Some((ours, ChannelEnd::new(theirs)))
    }

    /// Opens `lane`: the peer may ask for regions it writes and
    /// `reader`'s peer reads, for what it sends in the lane
    /// ([`send_in_lane`](Self::send_in_lane)). Only for the end that
    /// makes regions, as `reader` is too. A lane's number is higher than
    /// any this end opened one by before: one that isn't opens nothing.
    pub fn open_lane(&self, lane: u32, reader: &Self) {
        self.0.out().lane_ops.push(LaneOp::Open {
            lane,
            reader: Arc::downgrade(&reader.0),
        });
        self.0.sender.wake();
    }

    /// Closes `lane` (its reader is gone, or will read no more of it):
    /// its regions are nobody's from now, and are never another reader's.
    pub fn close_lane(&self, lane: u32) {
        self.0.out().lane_ops.push(LaneOp::Close { lane });
        self.0.sender.wake();
    }

    /// Opens a pipe to the peer, fed from `source`, in a ring as long as
    /// its capacity (or its expected length, when that is shorter): its
    /// number, for the message that names it, which is to be sent after.
    /// Only for the end that makes regions.
    pub fn open_pipe(&self, source: Consumer) -> Result<u32, SendError> {
        let mut out = self.0.out();
        let Out {
            pipes,
            feeding,
            rings,
            next_region,
            ..
        } = &mut *out;
        open_pipe(&self.0, pipes, feeding, rings, next_region, source)
    }

    /// Asks for a region of `len` bytes or more for the peer to write its
    /// large bytes into. Only for the end that makes regions; one past
    /// what it makes for its peer ([`Config::peer_region_limit`]) isn't
    /// made.
    pub fn grant_to_peer(&self, len: usize) {
        self.0.out().to_grant.push(len);
        self.0.sender.wake();
    }

    /// A free region of this end's to write `len` bytes in place, for a
    /// message of this channel to take to the peer as a
    /// [`SharedBuffer`](shared_buffer::SharedBuffer): nothing is copied
    /// on the way. `None` when no free region is that long; none is made
    /// for it here. What was to be written there is then sent as bytes
    /// of the sender's own, which is what asks for one more.
    pub fn take_region(&self, len: usize) -> Option<Writer> {
        let mut out = self.0.out();
        let number = out.pool.take(len)?;
        let Some(memory) = out.pool.memory(number).cloned() else {
            out.pool.give_back(number);
            return None;
        };
        drop(out);
        let memory: Mapped = memory;
        Some(Writer::new(memory, number, len, self.0.clone()))
    }

    /// [`take_region`](Self::take_region), waiting for one when none is
    /// free, for a writer that would rather wait than have its bytes go
    /// in the message (a tile's pixels): a peer that reads slower than
    /// this end writes slows the writer, and what waits for the peer is
    /// never more than the regions. The end that makes regions is asked
    /// for one more as the wait begins (once: past its limit it makes
    /// none, and the wait is for one to be read), and the wait ends when
    /// one is free, one is granted, or the channel is over. On a direct
    /// channel ([`DirectEnd`]) the host is asked, at the end that writes its
    /// regions, and again each time some region came or was read while none
    /// there is, read or not, is long enough. `None` when
    /// the channel is over, or no region could be `len` bytes long (none
    /// is made that long, or it would be past [`Config::region_limit`] or
    /// longer than [`Config::large_regions`]).
    ///
    /// Not on the IO thread, which frees and grants them: there the wait
    /// would never end. At the end that makes regions it is `take_region`:
    /// nobody there grants it one.
    pub fn wait_region(&self, len: usize) -> Option<Writer> {
        #[cfg(debug_assertions)]
        debug_assert!(
            !IN_TURN.get(),
            "a region is waited for on the IO thread, which frees them"
        );
        if self.0.config.may_attach {
            return self.take_region(len);
        }
        if class_len(len).is_none_or(|class| !self.0.config.limits().could_have(class)) {
            return None;
        }
        let mut out = self.0.out();
        let mut asked = false;
        let mut _waiting = None;
        loop {
            if out.over {
                return None;
            }
            if let Some(number) = out.pool.take(len) {
                let Some(memory) = out.pool.memory(number).cloned() else {
                    out.pool.give_back(number);
                    return None;
                };
                drop(out);
                let memory: Mapped = memory;
                return Some(Writer::new(memory, number, len, self.0.clone()));
            }
            // A host makes no more while too many it made are yet to be
            // mapped: asked in vain, a region that is long enough isn't on
            // its way, but one that isn't is, and wakes this.
            let again = self.0.direct.is_some() && !out.pool.has(len);
            if !asked || again {
                asked = true;
                // In the trace for as long as it waits: how long a
                // writer waited for the peer to read.
                _waiting = crate::trace::copy_span!("ipc::WaitRegion", len);
                let len = u32::try_from(len).ok()?;
                // A channel that is over sends nothing: there is nothing
                // to wait for.
                self.0.want(len)?;
            }
            out = self
                .0
                .freed
                .wait(out)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Closes the channel: the IO thread's loop ends.
    pub fn close(&self) {
        self.0.sender.close();
    }

    /// The bytes of regions this end writes into, and how many of them
    /// are free.
    pub fn regions(&self) -> (usize, usize) {
        let out = self.0.out();
        (out.pool.total(), out.pool.free().map(|(_, len)| len).sum())
    }

    /// The bytes of the rings this end writes pipes' bytes into, and how
    /// many of them are free.
    pub fn rings(&self) -> (usize, usize) {
        let out = self.0.out();
        (
            out.rings.total(),
            out.rings.free().map(|(_, len)| len).sum(),
        )
    }

    /// The bytes of the rings the getters the peer sent are pulled
    /// through (or, at the other end, this end's are), and how many of
    /// them are free.
    pub fn pulled_rings(&self) -> (usize, usize) {
        let out = self.0.out();
        (
            out.pulled_rings.total(),
            out.pulled_rings.free().map(|(_, len)| len).sum(),
        )
    }

    /// How many getters this end sent that the peer hasn't let go of.
    pub fn getters(&self) -> usize {
        self.0.out().getters.len()
    }

    /// How many of [`getters`](Self::getters) are of bytes the peer hands
    /// on to another peer (`RelayBytes` it had no region for).
    pub fn relay_getters(&self) -> usize {
        self.0.out().relay_getters.len()
    }

    /// Waits till the peer let go of every getter of bytes it hands on
    /// ([`relay_getters`](Self::relay_getters)), the channel is over, or
    /// `deadline`: how many it holds still. A renderer that ends waits so,
    /// with its IO thread serving the pulls, for what it posted last to
    /// get there.
    pub fn wait_relay_getters(&self, deadline: std::time::Instant) -> usize {
        let mut out = self.0.out();
        loop {
            if out.over || out.relay_getters.is_empty() {
                return 0;
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return out.relay_getters.len();
            }
            out = self
                .0
                .freed
                .wait_timeout(out, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// How many getters of bytes the peer hands on to another peer this
    /// end holds: the peer's [`relay_getters`](Self::relay_getters), as
    /// far as this end has heard of them.
    pub fn relay_getters_held(&self) -> usize {
        *self
            .0
            .relay_getters_held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The bytes of the regions of `lane` this end writes into, and how
    /// many of them are free.
    pub fn lane_regions(&self, lane: u32) -> (usize, usize) {
        let out = self.0.out();
        out.lanes
            .iter()
            .find(|pool| pool.lane == lane)
            .map_or((0, 0), |pool| {
                (
                    pool.pool.total(),
                    pool.pool.free().map(|(_, len)| len).sum(),
                )
            })
    }

    /// The platform under the channel.
    pub fn platform(&self) -> &P {
        self.0.platform()
    }

    /// How many times a message of this end named a lane's region to the
    /// peer instead of copying it: [`relayed`], of this channel alone.
    pub fn relayed(&self) -> u64 {
        self.0.relayed.load(Ordering::Relaxed)
    }

    /// Has `wake` called when this end has something for its IO thread to
    /// do. A loop does this for the ends it serves; this is for whoever
    /// turns an endpoint by hand in a loop's place.
    pub fn on_wake(&self, wake: Wake) {
        self.0.sender.on_wake(wake);
    }
}

/// Tells a pipe's writer how much of it was read, and, once, that its
/// reader let it go: read to the end or not, nothing more of the pipe's is
/// read from its ring then.
struct Reporter<P: Platform> {
    inner: Arc<Inner<P>>,
    pipe: u32,
    report: ReadReport,
    /// A pull's, whose ring is this end's: what it has [`Pulled::told`] by.
    pulled: Option<Arc<AtomicBool>>,
}

impl<P: Platform> ReadObserver for Reporter<P> {
    fn read(&mut self, count: usize) {
        if let Some(count) = self.report.read(count) {
            // To a channel that is over there is nobody to tell.
            let _ = self.inner.control(
                &Control::PipeRead {
                    pipe: self.pipe,
                    count,
                },
                Vec::new(),
            );
        }
    }
}

impl<P: Platform> Drop for Reporter<P> {
    fn drop(&mut self) {
        // To a channel that is over there is nobody to tell.
        let _ = self
            .inner
            .control(&Control::PipeClosed { pipe: self.pipe }, Vec::new());
        // Nothing reads a pull's ring now: the IO thread lets it go, if
        // the peer ended the pipe.
        if let Some(told) = &self.pulled {
            told.store(true, Ordering::Release);
            self.inner.sender.wake();
        }
    }
}

/// What the reading end keeps for a pipe the peer writes: what its
/// reader is told of the bytes the peer writes into its ring, and which
/// ring that is. The reader has the ring's mapping, and reads it.
struct Piped {
    producer: RingProducer,
    ring: u32,
    pulled: Option<Pulled>,
}

/// What is kept for a pull, whose ring is this end's, besides.
struct Pulled {
    /// How many more bytes the peer may write of what was asked. A peer
    /// that writes past them isn't ours: whoever reads a pull reads no more
    /// than it asked, however long the peer goes on.
    left: u64,
    /// Whether its reader let it go and the peer was told: the peer takes
    /// the ring for the pull's until then, so it isn't named again before.
    /// That the reader has gone isn't enough, as it goes first, on whatever
    /// thread it is.
    // Counted, as the reader and the IO thread each let go of it when they
    // are done, in either order.
    told: Arc<AtomicBool>,
}

/// A message for the layer above, on the IO thread.
pub struct Received<'a, P: Platform> {
    destination: u32,
    payload: &'a [u8],
    inner: &'a Arc<Inner<P>>,
    table: &'a mut Table<Arc<P::Memory>>,
    lanes: &'a Lanes<P>,
    arrived: &'a mut Vec<(u32, Consumer)>,
    /// The handles that came with it, until its value takes them. Those
    /// it doesn't take go with it.
    handles: Vec<Option<P::Handle>>,
    next_getter: &'a mut u32,
}

impl<P: Platform> Received<'_, P> {
    /// Which of this end's destinations it is for.
    pub const fn destination(&self) -> u32 {
        self.destination
    }

    /// The message as the type its destination takes; its large bytes
    /// copied out of the peer's regions, but for those the type takes as
    /// a [`SharedBuffer`](shared_buffer::SharedBuffer), whose regions
    /// are the peer's to write again when the buffers go. An error is a
    /// bad message: the handler returns it, and the channel is closed.
    pub fn decode<T: DeserializeOwned>(&mut self) -> Result<T, BadMessage> {
        codec::decode(
            self.payload,
            &mut Arriving {
                inner: self.inner,
                table: self.table,
                lanes: self.lanes,
                arrived: self.arrived,
                handles: &mut self.handles,
                next_getter: self.next_getter,
            },
        )
    }

    /// The reading end of a pipe the peer opened, by the number a message
    /// names it with. `None` when no such pipe is waiting to be taken: a
    /// bad message.
    pub fn take_pipe(&mut self, pipe: u32) -> Option<Consumer> {
        let i = self
            .arrived
            .iter()
            .position(|(number, _)| *number == pipe)?;
        Some(self.arrived.swap_remove(i).1)
    }
}

/// What a message's value is read out of: the peer's regions, the pipes
/// it opened that no message has named yet, and the handles that came
/// with the message.
struct Arriving<'a, P: Platform> {
    inner: &'a Arc<Inner<P>>,
    table: &'a mut Table<Arc<P::Memory>>,
    lanes: &'a Lanes<P>,
    arrived: &'a mut Vec<(u32, Consumer)>,
    handles: &'a mut [Option<P::Handle>],
    /// The next getter the peer may send: one past the highest it sent.
    next_getter: &'a mut u32,
}

impl<P: Platform> Arriving<'_, P> {
    /// The message's handle `index`, which no part of the value has taken
    /// yet: each is a value's once.
    fn take_handle(&mut self, index: u32) -> Result<P::Handle, BadMessage> {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.handles.get_mut(i))
            .and_then(Option::take)
            .ok_or(BadMessage::UnknownHandle { index })
    }

    /// The getter `number` the peer sent (`relayed`: of bytes it hands on
    /// to another peer).
    fn peer_getter(&mut self, number: u32, len: u64, relayed: bool) -> Result<Getter, BadMessage> {
        // Only the end that makes regions pulls: the rings are its.
        if !self.inner.config.may_attach {
            return Err(BadMessage::Rejected);
        }
        // Each is new: one named again would be let go twice, the second
        // time while another clone of it may still pull.
        if number < *self.next_getter {
            return Err(BadMessage::GetterReused { getter: number });
        }
        *self.next_getter = number
            .checked_add(1)
            .ok_or(BadMessage::GetterReused { getter: number })?;
        let from: Arc<dyn Pull> = self.inner.clone();
        Ok(Getter::of_peer(from, number, len, relayed))
    }

    /// The message's `count` handles from `first`, which a channel's end
    /// crossed as.
    fn take_ends_handles(&mut self, first: u32, count: u32) -> Result<Vec<P::Handle>, BadMessage> {
        // An end is a channel to a peer, which only the end trusted to
        // attach handles gives: not a child that attaches platform
        // handles alone.
        if !self.inner.config.peer_may_attach {
            return Err(BadMessage::Rejected);
        }
        let unknown = BadMessage::UnknownHandle { index: first };
        let run = usize::try_from(first)
            .ok()
            .zip(usize::try_from(count).ok())
            .and_then(|(first, count)| Some(first..first.checked_add(count)?))
            .and_then(|run| self.handles.get_mut(run))
            .ok_or(unknown)?;
        // Each handle is a value's once: one a part of the value took
        // already is no end's.
        if run.iter().any(Option::is_none) {
            return Err(unknown);
        }
        Ok(run.iter_mut().filter_map(Option::take).collect())
    }
}

impl<P: Platform> Resolve for Arriving<'_, P> {
    fn resolve(&mut self, number: u32, len: u32, into: &mut Vec<u8>) -> Result<(), BadMessage> {
        self.table.read(number, len, into)
    }

    fn hold(&mut self, number: u32, len: u32) -> Result<(), BadMessage> {
        let memory: Mapped = self.table.named(number, len)?.clone();
        let len = usize::try_from(len).map_err(|_| BadMessage::OutsideRegion { number, len })?;
        let relay = self.lanes.reader_of(number);
        shared_buffer::set_arriving(memory, number, len, self.inner.clone(), relay);
        Ok(())
    }

    fn pipe(&mut self, number: u32) -> Result<Consumer, BadMessage> {
        let i = self
            .arrived
            .iter()
            .position(|(pipe, _)| *pipe == number)
            .ok_or(BadMessage::UnknownPipe { pipe: number })?;
        Ok(self.arrived.swap_remove(i).1)
    }

    fn file(&mut self, index: u32) -> Result<File, BadMessage> {
        // A file is mapped and read on its sender's word that nobody
        // writes it: only one from the end trusted to attach handles is.
        // A child that may attach platform handles has its handles here
        // too, but none of them is a file to read.
        if !self.inner.config.peer_may_attach {
            return Err(BadMessage::Rejected);
        }
        let handle = self.take_handle(index)?;
        self.inner
            .platform()
            .file(handle)
            .ok_or(BadMessage::Rejected)
    }

    fn platform_handle(&mut self, index: u32) -> Result<File, BadMessage> {
        let config = &self.inner.config;
        if !config.peer_may_attach && !config.child_attaches_platform_handles::<P>() {
            return Err(BadMessage::Rejected);
        }
        let handle = self.take_handle(index)?;
        // Whatever the handle is: it is only handed on.
        self.inner
            .platform()
            .file(handle)
            .ok_or(BadMessage::Rejected)
    }

    fn end(&mut self, first: u32, count: u32) -> Result<channel_end::Crossing, BadMessage> {
        let handles = self.take_ends_handles(first, count)?;
        let end = self
            .inner
            .platform()
            .end(handles)
            .ok_or(BadMessage::Rejected)?;
        Ok(Box::new(end))
    }

    fn direct_end(
        &mut self,
        (first, count, channel, writes): DirectRun,
    ) -> Result<channel_end::Crossing, BadMessage> {
        let handles = self.take_ends_handles(first, count)?;
        let end = self
            .inner
            .platform()
            .direct_end(handles)
            .ok_or(BadMessage::Rejected)?;
        let direct = Direct::arrived(self.inner, end, channel, writes);
        Ok(Box::new(direct.ok_or(BadMessage::Rejected)?))
    }

    fn getter(&mut self, number: u32, len: u64) -> Result<Getter, BadMessage> {
        self.peer_getter(number, len, false)
    }

    fn relay_getter(&mut self, number: u32, len: u64) -> Result<Getter, BadMessage> {
        let getter = self.peer_getter(number, len, true)?;
        let mut held = self
            .inner
            .relay_getters_held
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // Each a number of the peer's, never named twice: no more than
        // `u32::MAX` of them.
        *held = held.saturating_add(1);
        Ok(getter)
    }

    fn pending(&mut self, id: u64, len: u64) -> Result<(), BadMessage> {
        let _ = (id, len);
        // Only the end that makes regions pends bytes: the other, which
        // trusts it, waits for them; it doesn't take them from the other,
        // and nobody does on a direct channel.
        if !self.inner.config.peer_may_attach {
            return Err(BadMessage::Rejected);
        }
        Ok(())
    }
}

/// What the layer above does with a message.
///
/// It runs on the IO thread, which every channel of the process waits
/// behind: it may do work (check a message, hand it on), but it doesn't
/// wait for anything, and what it does for one message doesn't grow
/// without bound with what the peer sent.
pub trait Handler<P: Platform> {
    /// A message from the peer, on the IO thread. An error closes the
    /// channel.
    fn message(&mut self, message: Received<'_, P>) -> Result<(), BadMessage>;

    /// The channel is over, and why: told once, on the IO thread, after
    /// which the handler is dropped.
    fn gone(&mut self, gone: Gone) {
        let _ = gone;
    }
}

/// An endpoint's receiving side: the IO thread's.
pub struct Endpoint<P: Platform> {
    inner: Arc<Inner<P>>,
    receiver: Receiver<P>,
    /// The regions the peer writes into. Each mapping is shared with
    /// whoever holds a buffer a message brought in it.
    table: Table<Arc<P::Memory>>,
    /// The regions this end made for the peer to write into.
    granted: Given,
    /// The pipes the peer writes.
    reading: Reading,
    /// The reading ends of pipes the peer opened, until a message names
    /// them.
    arrived: Vec<(u32, Consumer)>,
    /// The lanes the peer writes in.
    lanes: Lanes<P>,
    /// The next getter the peer may send: one past the highest it sent.
    next_getter: u32,
}

/// An endpoint gone with its channel open (its IO thread's loop gone):
/// nothing frees or grants a region from now on, so whoever waits for one
/// stops.
impl<P: Platform> Drop for Endpoint<P> {
    fn drop(&mut self) {
        let joined = {
            let mut out = self.inner.out();
            out.over = true;
            std::mem::take(&mut out.joined)
        };
        self.inner.freed();
        host_gone(&joined);
    }
}

/// The channel to a host is over: so are the direct ones it gave this
/// process an end of. Not with the lock of the host's channel held.
fn host_gone<P: Platform>(joined: &[(u32, Weak<Coming<P>>)]) {
    for coming in joined.iter().filter_map(|(_, coming)| coming.upgrade()) {
        coming.host_gone();
    }
}

/// The pipes the peer writes: the IO thread's.
struct Reading {
    /// Where their bytes go.
    incoming: Incoming<Piped>,
    /// The rings of pulls the peer ended whose readers may still read, and
    /// [`Pulled::told`]: free again once it is so.
    draining: Vec<(u32, Arc<AtomicBool>)>,
}

/// A lane the peer writes in, at the end that makes its regions.
struct LaneTo<P: Platform> {
    lane: u32,
    /// The end whose peer reads it. Not kept by this: two ends may have
    /// lanes to each other.
    reader: Weak<Inner<P>>,
    reader_id: u64,
    /// The peer was told it is over, and hasn't answered: till then a
    /// message of its may name the lane's regions.
    closing: bool,
}

/// A region of a lane the peer writes in.
struct LaneRegion<P: Platform> {
    number: u32,
    lane: u32,
    len: usize,
    /// What its reader's handle is made of, till the peer mapped it.
    pending: Option<P::Lane>,
    /// Its number in its reader's channel, once the reader was handed
    /// it.
    reader_number: Option<u32>,
}

/// The most regions of lanes a peer may have been granted and not have
/// said it mapped, counting those it asked for that are yet to be made:
/// till it says so, each keeps a handle open at this end for the
/// region's reader (a file descriptor on Linux). An honest peer answers
/// each as it arrives, so it has only the few on their way; what it asks
/// for past them isn't made, and its bytes go as they would with no
/// region of the lane free (`Placing::place`).
const MAX_UNMAPPED_LANE_REGIONS: usize = 16;

/// The lanes an end's peer writes in, and their regions; and the direct
/// channels it writes in, whose regions are other peers' to read as well.
/// The IO thread's.
struct Lanes<P: Platform> {
    lanes: Vec<LaneTo<P>>,
    regions: Vec<LaneRegion<P>>,
    /// Regions the peer asked for: made at the end of the turn.
    wanted: Vec<(u32, usize)>,
    /// The highest number a lane was opened by. A lane's number is used
    /// once: the peer may still hold regions of one that is over.
    last: Option<u32>,
    directs: Directs<P>,
}

impl<P: Platform> Lanes<P> {
    const fn new() -> Self {
        Self {
            lanes: Vec::new(),
            regions: Vec::new(),
            wanted: Vec::new(),
            last: None,
            directs: Directs::new(),
        }
    }

    /// The regions granted that the peer hasn't said it mapped, and those
    /// asked for and yet to be made (at the end of the turn): no more than
    /// [`MAX_UNMAPPED_LANE_REGIONS`], as only what is asked for is made,
    /// and asking past it is let go.
    fn unmapped(&self) -> usize {
        let granted = self
            .regions
            .iter()
            .filter(|region| region.pending.is_some())
            .count();
        granted.saturating_add(self.wanted.len())
    }

    /// The end the region `number` is relayed to and its number there, if
    /// it is a lane's and its reader was handed it.
    fn reader_of(&self, number: u32) -> Option<(u64, u32)> {
        let region = self.regions.iter().find(|region| region.number == number)?;
        let lane = self.lanes.iter().find(|lane| lane.lane == region.lane)?;
        Some((lane.reader_id, region.reader_number?))
    }

    /// Takes every region of `lane` (all of them with `None`) from its
    /// reader.
    fn withdraw(&mut self, lane: Option<u32>) {
        for region in &mut self.regions {
            if lane.is_some_and(|lane| lane != region.lane) {
                continue;
            }
            region.pending = None;
            let Some(number) = region.reader_number.take() else {
                continue;
            };
            let reader = self
                .lanes
                .iter()
                .find(|lane| lane.lane == region.lane)
                .and_then(|lane| lane.reader.upgrade());
            if let Some(reader) = reader {
                withdraw(&reader, number);
            }
        }
    }
}

/// An endpoint over `platform`: its sending side, for any thread, and its
/// receiving side, for the IO thread.
pub fn endpoint<P: Platform>(platform: P, config: Config) -> (Link<P>, Endpoint<P>) {
    build(platform, config, None)
}

/// [`endpoint`], over an end of a direct channel with what it has of its
/// host's (`direct`).
fn build<P: Platform>(
    platform: P,
    config: Config,
    direct: Option<Joined<P>>,
) -> (Link<P>, Endpoint<P>) {
    let (sender, receiver) = channel::channel(
        platform,
        channel::Config {
            destinations: config.destinations,
            // The core lets handles by: which kind each is, this end
            // tells (`Arriving`).
            may_attach: config.may_attach || config.child_attaches_platform_handles::<P>(),
            peer_may_attach: config.peer_may_attach
                || config.child_attaches_platform_handles::<P>(),
            queue_limit: config.queue_limit,
        },
    );
    let inner = Arc::new(Inner {
        sender,
        out: Mutex::new(Out {
            pool: Pool::with_limits(config.limits()),
            next_region: 0,
            pipes: Outgoing::new(),
            feeding: Vec::new(),
            rings: Rings::new(config.ring_limit, config.ring_spare),
            pulled_rings: Rings::new(config.pulled_ring_limit, config.pulled_ring_spare),
            next_pull: 0,
            pulls: Vec::new(),
            getters: Vec::new(),
            relay_getters: Vec::new(),
            next_getter: 0,
            to_grant: Vec::new(),
            scratch: Vec::new(),
            lanes: Vec::new(),
            relays: Vec::new(),
            lane_ops: Vec::new(),
            next_direct: 0,
            direct_ops: Vec::new(),
            joined: Vec::new(),
            over: false,
        }),
        freed: Condvar::new(),
        config,
        id: NEXT_ID.get_next(),
        relayed: AtomicU64::new(0),
        pender: OnceLock::new(),
        relay_getters_held: Mutex::new(0),
        direct,
    });
    let endpoint = Endpoint {
        inner: inner.clone(),
        receiver,
        table: Table::new(),
        granted: Given::default(),
        reading: Reading {
            incoming: Incoming::new(),
            draining: Vec::new(),
        },
        arrived: Vec::new(),
        lanes: Lanes::new(),
        next_getter: 0,
    };
    (Link(inner), endpoint)
}

impl<P: Platform> Endpoint<P> {
    /// The platform's end this endpoint is over.
    pub fn platform(&self) -> &P {
        self.inner.platform()
    }

    /// How many regions the peer writes (or wrote, for another peer) this
    /// end has mapped.
    pub const fn mapped_regions(&self) -> usize {
        self.table.len()
    }

    /// Closes the channel at this end, for a loop that stops with the
    /// channel still open: the peer hears of it.
    fn abandon(&mut self) {
        self.inner.sender.close();
        self.over();
    }

    /// One turn of the loop, for what one wait came back with. `Some` when
    /// the channel is over: the endpoint is done.
    pub fn turn(
        &mut self,
        event: Event,
        bytes: &[u8],
        handles: &mut Vec<P::Handle>,
        handler: &mut (impl Handler<P> + ?Sized),
    ) -> Option<Gone> {
        #[cfg(debug_assertions)]
        let _turn = InTurn::enter();
        let gone = match event {
            Event::Read => self.read(bytes, handles, handler),
            Event::Writable => None,
            Event::Woken => self.receiver.woken(),
            Event::PeerGone => self.receiver.peer_gone(),
        };
        if gone.is_some() {
            self.over();
            return gone;
        }
        self.take_coming();
        self.lane_ops();
        self.grant();
        self.grant_lanes();
        self.lanes.directs.ops(&self.inner);
        self.drain_pulls();
        self.feed_pipes();
        self.inner.sender.flush();
        None
    }

    /// The channel is over: what this end held for it goes.
    fn over(&mut self) {
        let mut out = self.inner.out();
        // The sources' writers see their reader gone.
        out.feeding.clear();
        out.to_grant.clear();
        // Nothing more is sent: the regions kept to send by are unmapped
        // now, not when the last of this end's senders is dropped (a tab
        // keeps the host of a renderer that went until it is loaded
        // again).
        out.pool = Pool::with_limits(self.inner.config.limits());
        out.rings = Rings::new(self.inner.config.ring_limit, self.inner.config.ring_spare);
        out.pulled_rings = Rings::new(
            self.inner.config.pulled_ring_limit,
            self.inner.config.pulled_ring_spare,
        );
        // The pipes the peer wrote end: their readers read what came,
        // then the end (whoever reads a pull checks it has all of it).
        out.pulls.clear();
        self.reading = Reading {
            incoming: Incoming::new(),
            draining: Vec::new(),
        };
        out.lanes.clear();
        out.lane_ops.clear();
        let direct_ops = std::mem::take(&mut out.direct_ops);
        let joined = std::mem::take(&mut out.joined);
        out.over = true;
        self.inner.freed();
        // What the peer was to read of other peers' regions it reads no
        // more: their writers are told they may write them again (not
        // with this end's lock held).
        let relays = std::mem::take(&mut out.relays);
        let getters = std::mem::take(&mut out.getters);
        out.relay_getters.clear();
        drop(out);
        drop(relays);
        drop(getters);
        // The direct channels the peer wrote in are given nothing more, nor
        // are those it gave this process an end of: they are over too. And
        // if this is one, its host hears so.
        drop(direct_ops);
        self.lanes.directs.clear();
        host_gone(&joined);
        if let Some(joined) = &self.inner.direct {
            joined.over();
        }
        // And the regions the peer wrote for the peers of other channels
        // are theirs no more.
        self.lanes.withdraw(None);
        self.lanes.lanes.clear();
        self.lanes.regions.clear();
        self.lanes.wanted.clear();
        self.inner.platform().shut();
    }

    fn read(
        &mut self,
        bytes: &[u8],
        handles: &mut Vec<P::Handle>,
        handler: &mut (impl Handler<P> + ?Sized),
    ) -> Option<Gone> {
        let Self {
            inner,
            receiver,
            table,
            reading,
            arrived,
            lanes,
            granted,
            next_getter,
            ..
        } = self;
        let gone = receiver.feed(bytes, handles.drain(..), |message| {
            if message.destination == CONTROL_DESTINATION {
                return control(inner, table, reading, arrived, lanes, granted, message);
            }
            // Whether it may come with any is the core's to say: only from
            // a peer that may attach them.
            handler.message(Received {
                destination: message.destination,
                payload: message.payload,
                inner,
                table,
                lanes,
                arrived,
                handles: message.handles.into_iter().map(Some).collect(),
                next_getter,
            })
        });
        if gone.is_some() {
            return gone;
        }
        // What this batch read out of the peer's regions may be written
        // again.
        let read = table.take_read();
        if !read.is_empty() {
            let _ = inner.control(&Control::Released(read), Vec::new());
        }
        None
    }

    /// Makes the regions asked for the peer to write into.
    fn grant(&mut self) {
        let lens = std::mem::take(&mut self.inner.out().to_grant);
        for len in lens {
            let _ = self.grant_one(len);
        }
    }

    fn grant_one(&mut self, len: usize) -> Option<()> {
        if !self.inner.config.may_attach {
            return None;
        }
        let class = class_len(len)?;
        let granted_len = u32::try_from(class).ok()?;
        // Whoever asked, the peer has only so much: a peer that asks
        // without end is given no more.
        let granted = self.granted.and(class, &self.inner.config.peer_limits())?;
        let mut out = self.inner.out();
        let number = out.next_region;
        let after = number.checked_add(1)?;
        let (memory, handle) = self.inner.platform().create(class, true, Kind::Messages)?;
        if !self.table.insert(number, Arc::new(memory)) {
            return None;
        }
        self.granted = granted;
        out.next_region = after;
        let granted = Control::Granted {
            number,
            len: granted_len,
            writable: true,
        };
        // Sent with the lock held: no message of another thread's is
        // numbered between a region's making and its telling.
        self.inner.control(&granted, vec![handle]).ok()
    }

    /// Opens and closes the lanes the layer above asked for.
    fn lane_ops(&mut self) {
        let ops = std::mem::take(&mut self.inner.out().lane_ops);
        if !self.inner.config.may_attach {
            return;
        }
        for op in ops {
            match op {
                LaneOp::Open { lane, reader } => {
                    if self.lanes.last.is_some_and(|last| lane <= last) {
                        continue;
                    }
                    let Some(reader_id) = reader.upgrade().map(|reader| reader.id) else {
                        continue;
                    };
                    self.lanes.last = Some(lane);
                    self.lanes.lanes.push(LaneTo {
                        lane,
                        reader,
                        reader_id,
                        closing: false,
                    });
                }
                LaneOp::Close { lane } => {
                    let Some(known) = self
                        .lanes
                        .lanes
                        .iter_mut()
                        .find(|known| known.lane == lane && !known.closing)
                    else {
                        continue;
                    };
                    known.closing = true;
                    self.lanes.wanted.retain(|(wanted, _)| *wanted != lane);
                    self.lanes.withdraw(Some(lane));
                    // The peer names the lane's regions till it answers:
                    // they stay this end's to read till then.
                    let _ = self
                        .inner
                        .control(&Control::LaneClosed { lane }, Vec::new());
                }
            }
        }
    }

    /// Makes the lanes' regions the peer asked for.
    fn grant_lanes(&mut self) {
        for (lane, len) in std::mem::take(&mut self.lanes.wanted) {
            let _ = self.grant_lane(lane, len);
        }
    }

    fn grant_lane(&mut self, lane: u32, len: usize) -> Option<()> {
        let open = self
            .lanes
            .lanes
            .iter()
            .any(|known| known.lane == lane && !known.closing);
        if !open {
            return None;
        }
        let class = class_len(len)?;
        let granted_len = u32::try_from(class).ok()?;
        // Out of what the peer has for all it writes, but for the large
        // ones, which no lane has: one that asks without end is given no
        // more.
        let granted = self.granted.and(
            class,
            &Limits {
                large: None,
                ..self.inner.config.peer_limits()
            },
        )?;
        let mut out = self.inner.out();
        let number = out.next_region;
        let after = number.checked_add(1)?;
        let (memory, handle, pending) = self.inner.platform().create_lane(class, Kind::Messages)?;
        if !self.table.insert(number, Arc::new(memory)) {
            return None;
        }
        self.granted = granted;
        out.next_region = after;
        self.lanes.regions.push(LaneRegion {
            number,
            lane,
            len: class,
            pending: Some(pending),
            reader_number: None,
        });
        let granted = Control::LaneGranted {
            number,
            len: granted_len,
            lane,
        };
        // With the lock held, as any region's telling.
        self.inner.control(&granted, vec![handle]).ok()
    }

    /// The rings of pulls the peer ended whose readers went: free again.
    /// After this turn's messages, so a pull ended in it whose reader went
    /// before is free by the turn's end.
    fn drain_pulls(&mut self) {
        let Self { inner, reading, .. } = self;
        if reading.draining.is_empty() {
            return;
        }
        let mut out = None;
        reading.draining.retain(|(ring, told)| {
            if !told.load(Ordering::Acquire) {
                return true;
            }
            let out = out.get_or_insert_with(|| inner.out());
            give_back_ring(inner, &mut out.pulled_rings, *ring);
            false
        });
    }

    /// Writes what the pipes' sources have into their rings, as far as
    /// their readers have room, and tells each reader how much: once a
    /// pipe a turn.
    fn feed_pipes(&mut self) {
        let mut out = self.inner.out();
        let Out {
            pipes,
            feeding,
            rings,
            pulled_rings,
            ..
        } = &mut *out;
        // The end that makes regions writes its own rings; the other, the
        // rings of the pulls its peer made.
        let rings = if self.inner.config.may_attach {
            rings
        } else {
            pulled_rings
        };
        feeding.retain_mut(|(pipe, source)| {
            let pipe = *pipe;
            // A turn writes no more than the ring holds: no report comes
            // in it.
            let mut written = 0usize;
            let (keep, done) = loop {
                let room = pipes.room(pipe);
                if room == 0 {
                    // Out of room, or closed by its reader.
                    break (pipes.is_open(pipe), false);
                }
                match source.read(room) {
                    Read::Data(bytes) => {
                        let counted = pipes
                            .writing(pipe)
                            .is_some_and(|at| rings.write(at.ring, at.sent, at.unread, &bytes))
                            && pipes.sent(pipe, bytes.len());
                        debug_assert!(counted, "a read of no more than the room");
                        if !counted {
                            // Nothing told can go on from bytes not
                            // written: what was told is the body.
                            break (false, true);
                        }
                        written = written.saturating_add(bytes.len());
                    }
                    Read::Empty => break (true, false),
                    Read::Done => break (false, true),
                }
            };
            if written > 0 {
                let Ok(count) = u32::try_from(written) else {
                    return false;
                };
                if self
                    .inner
                    .control(&Control::PipeData { pipe, count }, Vec::new())
                    .is_err()
                {
                    return false;
                }
            }
            if done {
                pipes.end(pipe);
                let _ = self.inner.control(&Control::PipeEnded { pipe }, Vec::new());
            }
            keep
        });
    }
}

/// An endpoint a loop serves, and what the layer above does with its
/// messages.
struct Served<P: Platform> {
    key: Key,
    endpoint: Endpoint<P>,
    handler: Box<dyn Handler<P> + Send>,
}

/// What other threads leave for a loop.
struct Pending<P: Platform> {
    /// Endpoints to serve from now on.
    joining: Vec<(Endpoint<P>, Box<dyn Handler<P> + Send>)>,
    /// The channels whose ends were woken.
    woken: Vec<Key>,
    stop: bool,
}

struct LoopShared<P: Platform> {
    interrupt: Wake,
    pending: Mutex<Pending<P>>,
}

impl<P: Platform> LoopShared<P> {
    fn pending(&self) -> MutexGuard<'_, Pending<P>> {
        // Held for a push or a take.
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// A process's IO thread's loop: every channel the process has, waited on
/// together.
pub struct IoLoop<P: Platform> {
    waiter: P::Waiter,
    served: Vec<Served<P>>,
    next_key: Key,
    shared: Arc<LoopShared<P>>,
}

/// A loop, for the threads that aren't its own: gives it endpoints to
/// serve, and stops it.
pub struct LoopHandle<P: Platform>(Arc<LoopShared<P>>);

impl<P: Platform> Clone for LoopHandle<P> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<P: Platform> LoopHandle<P> {
    /// Has the loop serve `endpoint` from now on: its messages go to
    /// `handler`, which is told when the channel is over.
    pub fn serve(&self, endpoint: Endpoint<P>, handler: impl Handler<P> + Send + 'static) {
        self.0.pending().joining.push((endpoint, Box::new(handler)));
        (self.0.interrupt)();
    }

    /// Stops the loop: [`IoLoop::run`] returns, the channels it served
    /// closed at this end.
    pub fn stop(&self) {
        self.0.pending().stop = true;
        (self.0.interrupt)();
    }
}

impl<P: Platform> IoLoop<P> {
    /// A loop that serves nothing yet, and its handle. `None` when the
    /// platform has nothing to wait with.
    pub fn new() -> Option<(Self, LoopHandle<P>)> {
        let _part = memory::part(Part::Ipc);
        let waiter = P::Waiter::new()?;
        let shared = Arc::new(LoopShared {
            interrupt: waiter.interrupter(),
            pending: Mutex::new(Pending {
                joining: Vec::new(),
                woken: Vec::new(),
                stop: false,
            }),
        });
        let io = Self {
            waiter,
            served: Vec::new(),
            next_key: 0,
            shared: shared.clone(),
        };
        Some((io, LoopHandle(shared)))
    }

    /// The IO thread's loop, until it is stopped. Once it has had nothing to
    /// do for a while it gives back the memory kept for its thread, and then
    /// waits for as long as it takes.
    pub fn run(mut self) {
        // How long it waits before that: `None` with nothing done since.
        let mut idle_limit = None;
        loop {
            let (joining, woken, stop) = {
                let mut pending = self.shared.pending();
                (
                    std::mem::take(&mut pending.joining),
                    std::mem::take(&mut pending.woken),
                    pending.stop,
                )
            };
            if stop {
                let served = self
                    .served
                    .drain(..)
                    .map(|served| (served.endpoint, served.handler));
                for (mut endpoint, mut handler) in served.chain(joining) {
                    endpoint.abandon();
                    handler.gone(Gone::Closed);
                }
                return;
            }
            let mut turns = woken;
            for (endpoint, handler) in joining {
                turns.extend(self.join(endpoint, handler));
            }
            // An end woken has something to do that nothing came from
            // the peer for (a queue to write, a pipe to feed, a close).
            for key in turns {
                let gone = turn(&mut self.served, key, Event::Woken, &[], &mut Vec::new());
                self.leave(gone);
            }
            let Self { waiter, served, .. } = &mut self;
            let done = waiter.wait_for(idle_limit, |waited| match waited {
                Waited::Interrupted => None,
                Waited::Channel {
                    key,
                    event,
                    bytes,
                    handles,
                } => turn(served, key, event, bytes, handles),
            });
            if let Ok(gone) = done {
                self.leave(gone);
                idle_limit = Some(memory::IDLE);
            } else {
                memory::collect_thread();
                idle_limit = None;
            }
        }
    }

    /// Serves `endpoint` from now: its key, for the turn joining gives it
    /// (what its end did before it joined woke nobody).
    fn join(
        &mut self,
        mut endpoint: Endpoint<P>,
        mut handler: Box<dyn Handler<P> + Send>,
    ) -> Option<Key> {
        let key = self.next_key;
        // Keys aren't used again: a wake for a channel that left names
        // nothing.
        let next = key.checked_add(1);
        let added = next.is_some() && self.waiter.add(key, endpoint.platform());
        let (Some(next), true) = (next, added) else {
            endpoint.abandon();
            handler.gone(Gone::Closed);
            return None;
        };
        self.next_key = next;
        let shared = self.shared.clone();
        endpoint.inner.sender.on_wake(Arc::new(move || {
            shared.pending().woken.push(key);
            (shared.interrupt)();
        }));
        self.served.push(Served {
            key,
            endpoint,
            handler,
        });
        Some(key)
    }

    /// The channel `gone` names is over: it is served no more.
    fn leave(&mut self, gone: Option<Key>) {
        if let Some(key) = gone {
            self.waiter.remove(key);
            self.served.retain(|served| served.key != key);
        }
    }
}

/// Turns the endpoint `key` is, if the loop still serves it: its key
/// again when its channel is over (its handler was told).
fn turn<P: Platform>(
    served: &mut [Served<P>],
    key: Key,
    event: Event,
    bytes: &[u8],
    handles: &mut Vec<P::Handle>,
) -> Option<Key> {
    let served = served.iter_mut().find(|served| served.key == key)?;
    let gone = served
        .endpoint
        .turn(event, bytes, handles, &mut *served.handler)?;
    served.handler.gone(gone);
    Some(key)
}

/// One of the core's own messages from the peer.
fn control<P: Platform>(
    inner: &Arc<Inner<P>>,
    table: &mut Table<Arc<P::Memory>>,
    reading: &mut Reading,
    arrived: &mut Vec<(u32, Consumer)>,
    lanes: &mut Lanes<P>,
    granted: &mut Given,
    mut message: Message<'_, P::Handle>,
) -> Result<(), BadMessage> {
    let control = Control::decode(message.payload)?;
    if message.handles.len() != control.handles() {
        return Err(BadMessage::Rejected);
    }
    // A region is given only by the end trusted to attach handles: a
    // child that attaches platform handles has its handles here too, but
    // none of them is a region of this end's to write or read.
    if control.handles() != 0 && !inner.config.peer_may_attach {
        return Err(BadMessage::Rejected);
    }
    // The peer on a direct channel is neither this end's host nor its
    // child: it says what it has read, and nothing else is its to say.
    if inner.direct.is_some() && !matches!(control, Control::Released(_)) {
        return Err(BadMessage::Rejected);
    }
    match control {
        Control::Released(numbers) => {
            // What kept the regions of other peers from being written
            // goes after the lock: their writers are told.
            let mut read = Vec::new();
            let mut out = inner.out();
            let released = numbers.into_iter().try_for_each(|number| {
                let Some(i) = out.relays.iter().position(|relay| relay.number == number) else {
                    return match out.pool.released(number) {
                        Err(BadMessage::UnknownRegion { .. }) if out.give_back(number) => Ok(()),
                        released => released,
                    };
                };
                let relay = out
                    .relays
                    .get_mut(i)
                    .ok_or(BadMessage::UnknownRegion { number })?;
                let kept = relay
                    .kept
                    .take()
                    .ok_or(BadMessage::RegionNotOut { number })?;
                read.push(kept);
                if relay.withdrawn {
                    out.relays.swap_remove(i);
                }
                Ok(())
            });
            drop(out);
            inner.freed();
            drop(read);
            released
        }
        Control::LaneGranted { number, len, lane } => {
            // The end that makes the regions is handed none.
            if inner.config.may_attach {
                return Err(BadMessage::Rejected);
            }
            let handle = message.handles.pop().ok_or(BadMessage::Rejected)?;
            let len = usize::try_from(len).map_err(|_| BadMessage::Rejected)?;
            let memory = inner
                .platform()
                .map(handle, len, true, Kind::Messages)
                .ok_or(BadMessage::Rejected)?;
            let mut out = inner.out();
            let limit = inner.config.region_limit;
            let i = out
                .lanes
                .iter()
                .position(|pool| pool.lane == lane)
                .unwrap_or_else(|| {
                    out.lanes.push(LanePool {
                        lane,
                        pool: Pool::new(limit),
                        closed: false,
                    });
                    out.lanes.len().saturating_sub(1)
                });
            let pool = out.lanes.get_mut(i).ok_or(BadMessage::Rejected)?;
            // One of a lane that is over meanwhile is let go: nothing is
            // written there.
            if !pool.closed {
                pool.pool
                    .add(number, Arc::new(memory))
                    .map_err(|_| BadMessage::Rejected)?;
            }
            // Mapped: its reader may be handed it. With the lock held, so
            // before any message that names it.
            let _ = inner.control(&Control::Mapped { number }, Vec::new());
            Ok(())
        }
        Control::LaneWanted { len, lane } => {
            if !inner.config.may_attach {
                return Err(BadMessage::Rejected);
            }
            // Made at the end of this turn, if the lane is open (it may
            // have been closed since the peer asked) and the peer may
            // have more. Not asked for at all past the regions it has
            // yet to map: nothing waits for the answer.
            let len = usize::try_from(len).map_err(|_| BadMessage::Rejected)?;
            if lanes.unmapped() < MAX_UNMAPPED_LANE_REGIONS {
                lanes.wanted.push((lane, len));
            }
            Ok(())
        }
        Control::Mapped { number } => {
            if !inner.config.may_attach {
                return Err(BadMessage::Rejected);
            }
            let region = lanes
                .regions
                .iter_mut()
                .find(|region| region.number == number)
                .ok_or(BadMessage::UnknownRegion { number })?;
            // Said once of each: a second would hand its reader nothing.
            let pending = region.pending.take();
            let reader = lanes
                .lanes
                .iter()
                .find(|lane| lane.lane == region.lane && !lane.closing)
                .and_then(|lane| lane.reader.upgrade());
            let (Some(pending), Some(reader)) = (pending, reader) else {
                // Its lane is over, or its reader gone: it is nobody's.
                return if region.reader_number.is_some() {
                    Err(BadMessage::Rejected)
                } else {
                    Ok(())
                };
            };
            let Ok(len) = u32::try_from(region.len) else {
                return Ok(());
            };
            let mut out = reader.out();
            let reader_number = out.next_region;
            let Some(after) = reader_number.checked_add(1) else {
                return Ok(());
            };
            let Some(handle) = reader.platform().lane_reader(pending) else {
                return Ok(());
            };
            out.next_region = after;
            out.relays.push(Relay {
                number: reader_number,
                source: (inner.id, number),
                kept: None,
                withdrawn: false,
            });
            region.reader_number = Some(reader_number);
            let granted = Control::Granted {
                number: reader_number,
                len,
                writable: false,
            };
            // With the reader's lock held, as any region's telling.
            let _ = reader.control(&granted, vec![handle]);
            Ok(())
        }
        Control::LaneClosed { lane } if inner.config.may_attach => {
            // The peer's answer: no message of its names the lane's
            // regions after it.
            let i = lanes
                .lanes
                .iter()
                .position(|known| known.lane == lane && known.closing)
                .ok_or(BadMessage::Rejected)?;
            lanes.lanes.swap_remove(i);
            lanes.regions.retain(|region| {
                if region.lane != lane {
                    return true;
                }
                table.remove(region.number);
                granted.bytes = granted.bytes.saturating_sub(region.len);
                false
            });
            Ok(())
        }
        Control::LaneClosed { lane } => {
            let mut out = inner.out();
            if let Some(i) = out.lanes.iter().position(|pool| pool.lane == lane) {
                let gone = out.lanes.get_mut(i).is_some_and(|pool| {
                    pool.closed = true;
                    // What a message names goes when the peer says it was
                    // read.
                    let free: Vec<u32> = pool.pool.free().map(|(number, _)| number).collect();
                    for number in free {
                        pool.pool.remove(number);
                    }
                    pool.pool.total() == 0
                });
                if gone {
                    out.lanes.swap_remove(i);
                }
            }
            // With the lock held: after every message that names a region
            // of the lane.
            let _ = inner.control(&Control::LaneClosed { lane }, Vec::new());
            Ok(())
        }
        Control::Withdrawn { number } => {
            if inner.config.may_attach {
                return Err(BadMessage::Rejected);
            }
            // Whoever holds what a message brought in it keeps its
            // mapping till they are done.
            if let Some(memory) = table.remove(number) {
                drop(memory);
                return Ok(());
            }
            // Or a ring of pulls, which no pull has: the peer let it go
            // after this end heard its reader close.
            let ring = inner.out().pulled_rings.remove(number);
            ring.map(drop).ok_or(BadMessage::UnknownRegion { number })
        }
        Control::Granted {
            number,
            len,
            writable,
        } => {
            let handle = message.handles.pop().ok_or(BadMessage::Rejected)?;
            let len = usize::try_from(len).map_err(|_| BadMessage::Rejected)?;
            let memory = inner
                .platform()
                .map(handle, len, writable, Kind::Messages)
                .ok_or(BadMessage::Rejected)?;
            let memory = Arc::new(memory);
            let kept = if writable {
                let added = inner.out().pool.add(number, memory).is_ok();
                inner.freed();
                added
            } else {
                table.insert(number, memory)
            };
            if kept {
                Ok(())
            } else {
                Err(BadMessage::Rejected)
            }
        }
        Control::Wanted { len } => {
            // The end that makes the regions asks nobody.
            if !inner.config.may_attach {
                return Err(BadMessage::Rejected);
            }
            // Made at the end of this turn, if the peer may have more.
            let len = usize::try_from(len).map_err(|_| BadMessage::Rejected)?;
            inner.out().to_grant.push(len);
            Ok(())
        }
        Control::PipeOpened { pipe, ring } => {
            if !inner.config.peer_may_open_pipes {
                return Err(BadMessage::Rejected);
            }
            let memory = table.named(ring, 0)?.clone();
            // It came as any region this end reads does, and is a ring for as
            // long as it is there.
            memory.is_now(Kind::DataPipes);
            // A ring is a pipe's till this end closes it: one an open pipe
            // has is the peer's mistake, unless that pipe's reader let it
            // go (the close is what let the peer use the ring again).
            let incoming = &mut reading.incoming;
            let holder = incoming
                .open_pipes()
                .find(|(_, piped)| piped.ring == ring)
                .map(|(held, piped)| (held, piped.producer.is_closed()));
            match holder {
                Some((_, false)) => return Err(BadMessage::RingTaken { number: ring }),
                Some((held, true)) => drop(incoming.cancel(held)),
                None => {}
            }
            let capacity = u32::try_from(memory.len()).map_err(|_| BadMessage::Rejected)?;
            let (producer, mut consumer) = data_pipe::ring(memory);
            incoming.opened(
                pipe,
                Piped {
                    producer,
                    ring,
                    pulled: None,
                },
            )?;
            consumer.observe(Box::new(Reporter {
                inner: inner.clone(),
                pipe,
                report: ReadReport::new(capacity),
                pulled: None,
            }));
            arrived.push((pipe, consumer));
            Ok(())
        }
        Control::PipeData { pipe, count } => {
            take_pulls(inner, &mut reading.incoming);
            let incoming = &mut reading.incoming;
            let Some(piped) = incoming.get(pipe)? else {
                return Ok(());
            };
            if let Some(pulled) = &mut piped.pulled {
                pulled.left = pulled
                    .left
                    .checked_sub(u64::from(count))
                    .ok_or(BadMessage::PipeOverrun { pipe })?;
            }
            // Its reader is told; it copies them out of the ring itself.
            match piped.producer.wrote(count) {
                Ok(()) => Ok(()),
                Err(TryWriteError::Full) => Err(BadMessage::PipeOverrun { pipe }),
                // A pull's reader went: kept for the peer's end, after
                // which its ring, this end's, is another pull's.
                Err(TryWriteError::Closed) if inner.config.may_attach => Ok(()),
                // Its reader went: the close is on its way to the peer,
                // which may give the ring to another pipe once it has it.
                // Nothing more is read out of it for this one.
                Err(TryWriteError::Closed) => {
                    incoming.cancel(pipe);
                    Ok(())
                }
            }
        }
        Control::PipeRead { pipe, count } => inner.out().pipes.peer_read(pipe, count),
        Control::PipeEnded { pipe } => {
            take_pulls(inner, &mut reading.incoming);
            let ended = reading.incoming.ended(pipe)?;
            // Ended with no message having named it (the one it was
            // opened for didn't go): nothing will take it.
            arrived.retain(|(number, _)| *number != pipe);
            // A pull's ring is free once nothing reads it either: the
            // peer writes no more there now. Given back at the end of the
            // turn if nothing does (`drain_pulls`).
            if inner.config.may_attach
                && let Some(Piped {
                    ring,
                    pulled: Some(Pulled { told, .. }),
                    ..
                }) = ended
            {
                reading.draining.push((ring, told));
            }
            Ok(())
        }
        Control::PipeClosed { pipe } if !inner.config.may_attach => {
            // A pull's reader let it go. Its writer stops if it hasn't,
            // and says so: the ring is the peer's to give another pull
            // only once it knows nothing more is written there.
            let mut out = inner.out();
            let open = out.pipes.is_open(pipe);
            let ring = out.pipes.peer_closed(pipe)?;
            if open {
                let _ = inner.control(&Control::PipeEnded { pipe }, Vec::new());
            }
            out.pulled_rings.give_back(ring);
            Ok(())
        }
        Control::PipeClosed { pipe } => {
            let mut out = inner.out();
            // Its source, if it was still open, goes at the feeding that
            // follows: a pipe that isn't open has no room and is let go
            // there. Its ring is free for the next pipe.
            let ring = out.pipes.peer_closed(pipe)?;
            give_back_ring(inner, &mut out.rings, ring);
            Ok(())
        }
        Control::RingGranted { number, len } => {
            // As `Granted`: the end that makes the regions is handed none,
            // as no handle comes from its peer.
            let handle = message.handles.pop().ok_or(BadMessage::Rejected)?;
            let len = usize::try_from(len).map_err(|_| BadMessage::Rejected)?;
            let memory = inner
                .platform()
                .map(handle, len, true, Kind::DataPipes)
                .ok_or(BadMessage::Rejected)?;
            inner
                .out()
                .pulled_rings
                .add(number, Arc::new(memory))
                .map_err(|_| BadMessage::Rejected)
        }
        Control::GetterRead {
            getter,
            pipe,
            ring,
            offset,
            len,
        } => {
            // Only the end that makes regions pulls.
            if inner.config.may_attach {
                return Err(BadMessage::Rejected);
            }
            let mut out = inner.out();
            let Out {
                getters,
                pipes,
                feeding,
                pulled_rings,
                ..
            } = &mut *out;
            let bytes = getters
                .iter()
                .find(|(number, _)| *number == getter)
                .map(|(_, bytes)| bytes)
                .ok_or(BadMessage::UnknownGetter { getter })?;
            let total = u64::try_from(bytes.len()).map_err(|_| BadMessage::Rejected)?;
            let end = part(total, offset, len).ok_or(BadMessage::Rejected)?;
            // `part` proves `offset <= end <= total`, a `usize`.
            let (Ok(start), Ok(end)) = (usize::try_from(offset), usize::try_from(end)) else {
                return Err(BadMessage::Rejected);
            };
            let source = data_pipe::whole(bytes.slice(start..end));
            if !pulled_rings.holds(ring) {
                return Err(BadMessage::UnknownRegion { number: ring });
            }
            let ring_len = pulled_rings
                .take_number(ring)
                .ok_or(BadMessage::RingTaken { number: ring })?;
            pipes.pulled(pipe, ring, ring_len)?;
            // Written from the feeding that follows, as the pipes this
            // end opens are.
            feeding.push((pipe, source));
            Ok(())
        }
        Control::GetterReleased { getter } => {
            if inner.config.may_attach {
                return Err(BadMessage::Rejected);
            }
            let mut out = inner.out();
            let i = out
                .getters
                .iter()
                .position(|(number, _)| *number == getter)
                .ok_or(BadMessage::UnknownGetter { getter })?;
            // A pull of it still being written has its bytes.
            let gone = out.getters.swap_remove(i);
            out.relay_getters.retain(|number| *number != getter);
            drop(out);
            drop(gone);
            // For whoever waits for the relay getters to go.
            inner.freed();
            Ok(())
        }
        Control::DirectGranted {
            number,
            len,
            channel,
            writable,
        } => {
            // The end that makes the regions is handed none.
            if inner.config.may_attach {
                return Err(BadMessage::Rejected);
            }
            let handle = message.handles.pop().ok_or(BadMessage::Rejected)?;
            direct::granted(inner, handle, number, len, channel, writable)
        }
        Control::DirectWanted { len, channel } => lanes.directs.wanted(inner, channel, len),
        Control::DirectMapped { number, channel } => lanes.directs.mapped(inner, channel, number),
        Control::DirectClosed { channel } => lanes.directs.closed(inner, channel),
    }
}

/// The pipes this end opened to pull through since the IO thread last
/// took them, now its to hear of: before the peer's message that names
/// one is read, as the peer heard of each after it was put there.
fn take_pulls<P: Platform>(inner: &Inner<P>, incoming: &mut Incoming<Piped>) {
    if !inner.config.may_attach {
        return;
    }
    let pulls = std::mem::take(&mut inner.out().pulls);
    for (pipe, piped) in pulls {
        // Numbered as they were put there, each past the last.
        let opened = incoming.opened(pipe, piped);
        debug_assert!(opened.is_ok(), "a pull numbered past the last");
    }
}

/// The longest ring a pull is made in. A pull's bytes go through it as
/// its reader reads them, and its reader says what it read each time it
/// has read half: this keeps the writer a reader's report ahead, and a
/// longer ring would hold memory for no faster a pull.
const MAX_PULLED_RING_LEN: usize = 512 << 10;

/// The end that makes regions pulls the getters the peer sent: each read
/// is a pipe the peer writes into a ring of this end's.
impl<P: Platform> Pull for Inner<P> {
    fn pull(self: Arc<Self>, getter: u32, offset: u64, len: u64) -> Result<Consumer, ReadError> {
        let mut guard = self.out();
        let out = &mut *guard;
        let want =
            usize::try_from(len).map_or(MAX_PULLED_RING_LEN, |len| len.min(MAX_PULLED_RING_LEN));
        let class = class_len(want).ok_or(ReadError::Refused)?;
        let (ring, ring_len) = match out.pulled_rings.take(class) {
            Some(taken) => taken,
            None => {
                make_ring(
                    &self,
                    &mut out.pulled_rings,
                    &mut out.next_region,
                    class,
                    true,
                )
                .map_err(|_| ReadError::Refused)?;
                out.pulled_rings.take(class).ok_or(ReadError::Refused)?
            }
        };
        let memory = out.pulled_rings.memory(ring).cloned();
        let capacity = u32::try_from(ring_len).ok();
        let pipe = out.next_pull;
        let after = pipe.checked_add(1);
        let (Some(memory), Some(capacity), Some(after)) = (memory, capacity, after) else {
            give_back_ring(&self, &mut out.pulled_rings, ring);
            return Err(ReadError::Refused);
        };
        let read = Control::GetterRead {
            getter,
            pipe,
            ring,
            offset,
            len,
        };
        // With the lock held: the ring was told of before, and the IO
        // thread finds the pipe here when the peer's answer comes.
        if self.control(&read, Vec::new()).is_err() {
            give_back_ring(&self, &mut out.pulled_rings, ring);
            return Err(ReadError::Refused);
        }
        out.next_pull = after;
        let (producer, mut consumer) = data_pipe::ring(memory);
        let told = Arc::new(AtomicBool::new(false));
        out.pulls.push((
            pipe,
            Piped {
                producer,
                ring,
                pulled: Some(Pulled {
                    left: len,
                    told: told.clone(),
                }),
            },
        ));
        drop(guard);
        consumer.observe(Box::new(Reporter {
            inner: self,
            pipe,
            report: ReadReport::new(capacity),
            pulled: Some(told),
        }));
        consumer.set_expected_len(len);
        Ok(consumer)
    }

    fn release(&self, getter: u32, relayed: bool) {
        if relayed {
            let mut held = self
                .relay_getters_held
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            // Counted as it came.
            *held = held.saturating_sub(1);
        }
        // To a channel that is over there is nobody to tell.
        let _ = self.control(&Control::GetterReleased { getter }, Vec::new());
    }

    fn unique(&self) -> u64 {
        self.id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::channel::MAX_QUEUED_BYTES;
    use crate::local;

    /// The buffer a message is put together in is kept for the next, but
    /// not a long message's, sent or not.
    #[test]
    fn a_long_messages_buffer_isnt_kept() {
        let config = Config {
            peer_may_attach: false,
            ..DirectConfig {
                destinations: 1,
                regions: Limits {
                    bytes: 0,
                    large: None,
                },
                queue_limit: MAX_QUEUED_BYTES,
            }
            .config(false)
        };
        let (this, _peer) = local::pair(None);
        let (link, _endpoint) = endpoint(this, config);
        let kept = || link.0.out().scratch.capacity();
        link.send(0, "a short one").unwrap();
        let short = kept();
        assert!((1..=BUFFER_KEPT).contains(&short));
        link.send(0, &"x".repeat(BUFFER_KEPT * 2)).unwrap();
        assert_eq!(kept(), 0);
        /// As long, and then something that can't be sent.
        struct Fails;
        impl Serialize for Fails {
            fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("fails"))
            }
        }
        link.send(0, &("x".repeat(BUFFER_KEPT * 2), Fails))
            .unwrap_err();
        assert_eq!(kept(), 0);
    }
}
