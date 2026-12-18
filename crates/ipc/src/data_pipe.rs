//! A data pipe (Mojo's `mojo::DataPipe`, `CreateDataPipe`): a one-way
//! stream of bytes from a [`Producer`] to a [`Consumer`], with at most its
//! capacity of them written and not yet read. A producer that writes more
//! waits (an `async` write: the network service runs on tokio) until the
//! consumer reads. The consumer never waits: it reads what there is, and
//! is told when there is more ([`Consumer::watch`], Mojo's
//! `SimpleWatcher`), so a thread with an event loop of its own (a
//! renderer's main thread) posts itself a task for it.
//!
//! Both ends are in one process: what is written is kept as the `Bytes`
//! it came in, and read out without a copy. Between two processes the
//! bytes go from the one to the other in a ring of shared memory
//! (`core::pipe`): the sending side reads them out of a pipe of its own
//! and writes them into the ring, and the receiving side's consumer reads
//! the ring itself, copying them out on whichever thread reads it
//! ([`Consumer::read_into`] straight onto the end of the reader's own
//! buffer); the receiving end's IO thread is told only how many were
//! written. The ring is sized by the body's length when its writer knows
//! it ([`Consumer::set_expected_len`]).
//!
//! A [`Consumer`] in a message crosses with it: serializing it, which
//! only this crate's codec can, takes the pipe out of the value and opens
//! one over the channel for it, and the value read at the other end is
//! the consumer of the pipe that end made (Mojo's handles in a message).

use std::cell::RefCell;
use std::collections::{TryReserveError, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bytes::Bytes;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser};
use tokio::sync::Notify;

use crate::core::region::{Memory, copy_out_of_ring};
use crate::shared_buffer::SharedBuffer;

/// A pipe that holds at most `capacity` unread bytes (at least one).
pub fn create(capacity: usize) -> (Producer, Consumer) {
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            chunks: VecDeque::new(),
            unread: 0,
            capacity: capacity.max(1),
            producer_closed: false,
            consumer_closed: false,
            on_readable: None,
            armed: false,
        }),
        writable: Notify::new(),
    });
    (
        Producer {
            shared: shared.clone(),
        },
        Consumer::of(Ends {
            pipe: Pipe::Local(shared),
            observer: None,
            expected_len: None,
            kept: None,
        }),
    )
}

/// A pipe that holds `bytes`, all there is (its producer is gone): what
/// a pull of a getter is written from, kept as the `Bytes` it is.
pub(crate) fn whole(bytes: Bytes) -> Consumer {
    let len = bytes.len();
    let mut chunks = VecDeque::new();
    // A chunk is never empty: an empty pipe has none.
    if !bytes.is_empty() {
        chunks.push_back(bytes);
    }
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            chunks,
            unread: len,
            capacity: len.max(1),
            producer_closed: true,
            consumer_closed: false,
            on_readable: None,
            armed: false,
        }),
        writable: Notify::new(),
    });
    let mut consumer = Consumer::of(Ends {
        pipe: Pipe::Local(shared),
        observer: None,
        expected_len: None,
        kept: None,
    });
    consumer.set_expected_len(u64::try_from(len).unwrap_or(u64::MAX));
    consumer
}

/// A pipe that holds `buffer`, all there is, read a part at a time (each
/// copied out as it is read, a region's as any region's is) and holding
/// no more than `capacity` at once as a pipe across a channel: what
/// bytes a peer wrote in a region are handed on from, to a peer that has
/// no region free for them. Let go once read, or once the pipe is.
pub(crate) fn of_buffer(buffer: SharedBuffer, capacity: usize) -> Consumer {
    let len = buffer.len();
    let mut consumer = Consumer::of(Ends {
        pipe: Pipe::Buffer {
            buffer: Some(buffer),
            read: 0,
            capacity: capacity.clamp(1, len.max(1)),
        },
        observer: None,
        expected_len: None,
        kept: None,
    });
    consumer.set_expected_len(u64::try_from(len).unwrap_or(u64::MAX));
    consumer
}

/// A pipe whose bytes the peer writes into `memory`, a ring as long as the
/// most the pipe holds unread: the receiving end of a pipe between
/// processes. The producer is told how many were written; the consumer
/// copies them out of the ring on the thread that reads it.
pub(crate) fn ring(memory: Arc<dyn Memory + Send + Sync>) -> (RingProducer, Consumer) {
    let ring = Arc::new(Ring {
        memory,
        state: Mutex::new(RingState {
            written: 0,
            read: 0,
            producer_closed: false,
            consumer_closed: false,
            on_readable: None,
            armed: false,
        }),
    });
    (
        RingProducer { ring: ring.clone() },
        Consumer::of(Ends {
            pipe: Pipe::Ring(ring),
            observer: None,
            expected_len: None,
            kept: None,
        }),
    )
}

/// The other end of the pipe is gone: a write that can never be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Closed;

impl fmt::Display for Closed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the data pipe's consumer is gone")
    }
}

impl std::error::Error for Closed {}

/// Why [`Producer::try_write`] wrote nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TryWriteError {
    /// There isn't room for all of it.
    Full,
    /// The consumer is gone.
    Closed,
}

/// What [`Consumer::read`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Read {
    /// Bytes, in the order they were written: never empty.
    Data(Bytes),
    /// Nothing yet; the producer may write more.
    Empty,
    /// Nothing more: everything written has been read, and the producer is
    /// gone.
    Done,
}

/// What is told of a consumer's reads ([`Consumer::observe`]): for the
/// receiving end of a pipe between processes, which has to tell the
/// sending end how much was read. Dropped with the consumer: what tells
/// the sending end the consumer let the pipe go.
pub trait ReadObserver: Send {
    /// `count` bytes were read.
    fn read(&mut self, count: usize);
}

/// What [`Consumer::read_into`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadInto {
    /// This many bytes, never 0, went onto the end of the buffer.
    Data(usize),
    /// Nothing yet; the producer may write more.
    Empty,
    /// Nothing more: everything written has been read, and the producer is
    /// gone.
    Done,
}

/// What the consumer gave to be called when the pipe becomes readable.
type OnReadable = Arc<dyn Fn() + Send + Sync>;

/// Both ends' (each on a thread of its own): the state behind one lock,
/// held only for a few field updates, never while calling out.
struct Shared {
    state: Mutex<State>,
    /// Wakes a producer waiting for room, as the consumer reads or goes.
    /// One producer: a wake that comes while it isn't waiting is kept for
    /// its next wait (`notify_one`'s permit), so none is lost.
    writable: Notify,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // Nothing panics while holding it (the watcher is called after it
        // is let go); recover cleanly if poisoned.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct State {
    /// What was written and not yet read, in order, as it came.
    chunks: VecDeque<Bytes>,
    /// Their bytes: at most `capacity`.
    unread: usize,
    capacity: usize,
    producer_closed: bool,
    consumer_closed: bool,
    on_readable: Option<OnReadable>,
    /// The consumer found the pipe empty since it was last told (or since
    /// it began to watch): the next write, or the producer's end, tells it.
    armed: bool,
}

impl State {
    fn readable(&self) -> bool {
        !self.chunks.is_empty() || self.producer_closed
    }

    /// The watcher to call now that the pipe became readable, if the
    /// consumer is waiting to be told.
    fn wake_consumer(&mut self) -> Option<OnReadable> {
        if !std::mem::take(&mut self.armed) {
            return None;
        }
        self.on_readable.clone()
    }

    #[expect(
        clippy::arithmetic_side_effects,
        reason = "`part` is no longer than the room left, `capacity - unread`: `unread` stays at most `capacity`"
    )]
    fn push(&mut self, part: Bytes) {
        self.unread += part.len();
        self.chunks.push_back(part);
    }

    #[expect(
        clippy::arithmetic_side_effects,
        reason = "`part` was taken out of `chunks`, whose bytes `unread` counts"
    )]
    fn taken(&mut self, part: &Bytes) {
        self.unread -= part.len();
    }
}

/// Both ends of a pipe whose bytes are in a ring ([`ring`]): the IO
/// thread's, told how many the peer wrote, and the reader's. Its bytes
/// are never behind the lock: the reader copies out of the ring with the
/// lock let go, as only it moves `read`, and the peer writes no byte it
/// hasn't read (it is told only of reads that are done).
struct Ring {
    memory: Arc<dyn Memory + Send + Sync>,
    state: Mutex<RingState>,
}

impl Ring {
    fn lock(&self) -> MutexGuard<'_, RingState> {
        // Nothing panics while holding it; recover cleanly if poisoned.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Where the next of the unread bytes are, and how many to read of
    /// them, `max` at most (at least one): or, with none, what reading
    /// finds instead, asking to be told of more if it is
    /// [`Read::Empty`].
    fn unread(&self, max: usize) -> Result<(u64, usize), Read> {
        let mut state = self.lock();
        let unread = state.unread();
        if unread == 0 {
            if state.producer_closed {
                return Err(Read::Done);
            }
            state.armed = true;
            return Err(Read::Empty);
        }
        // No more than the ring's length, a `usize`.
        let count = usize::try_from(unread).map_or(max, |unread| unread.min(max));
        Ok((state.read, count))
    }

    /// `count` of the unread bytes were copied out.
    fn read(&self, count: usize) {
        let mut state = self.lock();
        state.read = state
            .read
            .saturating_add(u64::try_from(count).unwrap_or(u64::MAX));
    }
}

struct RingState {
    /// All the bytes the peer said it wrote: those past `read` are in the
    /// ring, unread.
    written: u64,
    /// All the bytes the consumer copied out: never past `written`.
    read: u64,
    producer_closed: bool,
    consumer_closed: bool,
    on_readable: Option<OnReadable>,
    /// As [`State::armed`].
    armed: bool,
}

impl RingState {
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "`read` never passes `written`: a read takes no more than there is unread"
    )]
    fn unread(&self) -> u64 {
        self.written - self.read
    }

    /// As [`State::wake_consumer`].
    fn wake_consumer(&mut self) -> Option<OnReadable> {
        if !std::mem::take(&mut self.armed) {
            return None;
        }
        self.on_readable.clone()
    }
}

/// The receiving IO thread's end of a pipe whose bytes are in a ring
/// ([`ring`]): told how many the peer wrote. Dropping it ends the stream.
pub(crate) struct RingProducer {
    ring: Arc<Ring>,
}

impl RingProducer {
    /// The peer wrote `count` more bytes into the ring.
    /// [`TryWriteError::Full`] if they don't fit beside those not yet
    /// read, which the peer, keeping to the reads it was told of, never
    /// writes: its mistake.
    pub(crate) fn wrote(&self, count: u32) -> Result<(), TryWriteError> {
        let wake = {
            let mut state = self.ring.lock();
            if state.consumer_closed {
                return Err(TryWriteError::Closed);
            }
            if count == 0 {
                return Ok(());
            }
            let len = u64::try_from(self.ring.memory.len()).unwrap_or(u64::MAX);
            // `unread` is never past the ring's length: a room of 0 if it were.
            if u64::from(count) > len.saturating_sub(state.unread()) {
                return Err(TryWriteError::Full);
            }
            let Some(written) = state.written.checked_add(u64::from(count)) else {
                return Err(TryWriteError::Full);
            };
            state.written = written;
            state.wake_consumer()
        };
        if let Some(on_readable) = wake {
            on_readable();
        }
        Ok(())
    }

    /// The consumer is gone: nothing written would be read.
    pub(crate) fn is_closed(&self) -> bool {
        self.ring.lock().consumer_closed
    }

    /// The peer wrote all it will: the consumer reads what is left, then
    /// [`Read::Done`]. What is kept tells when the consumer is gone too,
    /// after which nothing reads the ring.
    pub(crate) fn end(self) -> RingEnded {
        let ring = self.ring.clone();
        drop(self);
        RingEnded { ring }
    }
}

/// A ring whose producer ended, while its consumer may still read.
pub(crate) struct RingEnded {
    ring: Arc<Ring>,
}

impl RingEnded {
    /// The consumer is gone: nothing reads the ring.
    pub(crate) fn is_closed(&self) -> bool {
        self.ring.lock().consumer_closed
    }
}

impl Drop for RingProducer {
    fn drop(&mut self) {
        let wake = {
            let mut state = self.ring.lock();
            state.producer_closed = true;
            state.wake_consumer()
        };
        if let Some(on_readable) = wake {
            on_readable();
        }
    }
}

/// The writing end (Mojo's `DataPipeProducerHandle`). Dropping it ends the
/// stream: the consumer reads what is left, then [`Read::Done`].
pub struct Producer {
    shared: Arc<Shared>,
}

impl Producer {
    /// Writes all of `data`, as much at a time as there is room for,
    /// waiting while the pipe is full. An error once the consumer is gone:
    /// nothing written will be read (the load it was for was cancelled).
    pub async fn write(&mut self, mut data: Bytes) -> Result<(), Closed> {
        while !data.is_empty() {
            let wrote = {
                let mut state = self.shared.lock();
                if state.consumer_closed {
                    return Err(Closed);
                }
                let room = state.capacity.saturating_sub(state.unread);
                if room == 0 {
                    None
                } else {
                    let part = if data.len() > room {
                        data.split_to(room)
                    } else {
                        std::mem::take(&mut data)
                    };
                    state.push(part);
                    Some(state.wake_consumer())
                }
            };
            match wrote {
                Some(wake) => {
                    if let Some(on_readable) = wake {
                        on_readable();
                    }
                }
                None => self.shared.writable.notified().await,
            }
        }
        Ok(())
    }
}

impl Producer {
    /// Writes all of `data` now, or none of it: never waits. For a writer
    /// that knows there is room, as a test filling a pipe does; the
    /// receiving end of a pipe between processes doesn't write here, its
    /// reader reads the ring.
    pub fn try_write(&mut self, data: Bytes) -> Result<(), TryWriteError> {
        let wake = {
            let mut state = self.shared.lock();
            if state.consumer_closed {
                return Err(TryWriteError::Closed);
            }
            if data.is_empty() {
                return Ok(());
            }
            if data.len() > state.capacity.saturating_sub(state.unread) {
                return Err(TryWriteError::Full);
            }
            state.push(data);
            state.wake_consumer()
        };
        if let Some(on_readable) = wake {
            on_readable();
        }
        Ok(())
    }

    /// The consumer is gone: nothing written would be read.
    pub fn is_closed(&self) -> bool {
        self.shared.lock().consumer_closed
    }
}

impl Drop for Producer {
    fn drop(&mut self) {
        let wake = {
            let mut state = self.shared.lock();
            state.producer_closed = true;
            state.wake_consumer()
        };
        if let Some(on_readable) = wake {
            on_readable();
        }
    }
}

impl fmt::Debug for Producer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Producer").finish_non_exhaustive()
    }
}

/// The reading end (Mojo's `DataPipeConsumerHandle`). Dropping it closes
/// the pipe: what is unread is let go, and the producer's writes fail.
pub struct Consumer {
    /// None once the pipe was taken out, to cross a channel: what is left
    /// reads as a pipe that is over, and closes nothing when dropped.
    // A lock only because serializing borrows the value it takes the
    // pipe out of; every other use has the consumer to itself (`&mut`),
    // and locks nothing.
    ends: Mutex<Option<Ends>>,
}

/// A consumer's hold on its pipe.
struct Ends {
    pipe: Pipe,
    observer: Option<Box<dyn ReadObserver>>,
    /// How many bytes the producer will write in all, when it knows.
    expected_len: Option<u64>,
    /// What goes when the pipe does ([`Consumer::keep`]): last, after the
    /// observer has told the peer.
    kept: Option<Box<dyn Send>>,
}

/// Where a consumer's bytes are.
enum Pipe {
    /// In this process, as they were written.
    Local(Arc<Shared>),
    /// In a ring the peer writes.
    Ring(Arc<Ring>),
    /// In a buffer, all of them: `read` of them were, and the rest are
    /// copied out a part at a time. Let go of once read.
    Buffer {
        buffer: Option<SharedBuffer>,
        read: usize,
        capacity: usize,
    },
}

impl Consumer {
    fn of(ends: Ends) -> Self {
        Self {
            ends: Mutex::new(Some(ends)),
        }
    }

    fn ends(&mut self) -> Option<&mut Ends> {
        self.ends
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
    }

    /// The pipe, taken out of this value: none if it was already.
    fn take(&self) -> Option<Self> {
        self.ends
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .map(Self::of)
    }

    /// How many unread bytes the pipe holds at most; 0 once it was taken
    /// out.
    pub fn capacity(&mut self) -> usize {
        self.ends().map_or(0, |ends| match &ends.pipe {
            Pipe::Local(shared) => shared.lock().capacity,
            Pipe::Ring(ring) => ring.memory.len(),
            Pipe::Buffer { capacity, .. } => *capacity,
        })
    }

    /// How many bytes the producer will write in all, if its writer said
    /// ([`Consumer::set_expected_len`]); `None` once the pipe was taken
    /// out.
    pub fn expected_len(&mut self) -> Option<u64> {
        self.ends().and_then(|ends| ends.expected_len)
    }

    /// The producer will write `len` bytes in all (a body whose length
    /// its headers gave, a blob's): what a pipe across a channel sizes its
    /// ring by, so a short body holds less memory. A length that is wrong
    /// costs only room: a ring shorter than the body has its writer wait
    /// for its reader more often.
    pub fn set_expected_len(&mut self, len: u64) {
        if let Some(ends) = self.ends() {
            ends.expected_len = Some(len);
        }
    }

    /// Takes at most `max` bytes (at least one) of what was written, without
    /// waiting: a chunk as it was written, or its first `max` bytes; out of
    /// a ring, as many as there are, copied. [`Read::Empty`] asks for the
    /// watcher to be called once there is more.
    pub fn read(&mut self, max: usize) -> Read {
        let max = max.max(1);
        let Some(ends) = self.ends() else {
            return Read::Done;
        };
        let part = match &mut ends.pipe {
            Pipe::Local(shared) => {
                let part = {
                    let mut state = shared.lock();
                    let Some(mut front) = state.chunks.pop_front() else {
                        if state.producer_closed {
                            return Read::Done;
                        }
                        state.armed = true;
                        return Read::Empty;
                    };
                    let part = if front.len() > max {
                        let head = front.split_to(max);
                        state.chunks.push_front(front);
                        head
                    } else {
                        front
                    };
                    state.taken(&part);
                    part
                };
                shared.writable.notify_one();
                part
            }
            Pipe::Ring(ring) => {
                let (from, count) = match ring.unread(max) {
                    Ok(unread) => unread,
                    Err(found) => return found,
                };
                let mut part = Vec::with_capacity(count);
                // Never false: `count` is unread, so in the ring, and the
                // vector has room for it.
                if !copy_out_of_ring(&*ring.memory, from, count, &mut part) {
                    return Read::Done;
                }
                ring.read(count);
                Bytes::from(part)
            }
            Pipe::Buffer { buffer, read, .. } => {
                let mut part = vec![0; buffer_part(buffer.as_ref(), *read, max)];
                if !read_buffer(buffer, read, &mut part) {
                    return Read::Done;
                }
                Bytes::from(part)
            }
        };
        if let Some(observer) = &mut ends.observer {
            observer.read(part.len());
        }
        Read::Data(part)
    }

    /// Reads at most `max` bytes (at least one) of what was written onto
    /// the end of `into`, without waiting (Mojo's `ReadData`): out of a
    /// ring, copied there once, where [`read`](Self::read) copies them
    /// into bytes of their own first. An error, and nothing read, if
    /// `into` can't grow by them. [`ReadInto::Empty`] asks for the watcher
    /// to be called once there is more.
    pub fn read_into(
        &mut self,
        into: &mut Vec<u8>,
        max: usize,
    ) -> Result<ReadInto, TryReserveError> {
        let max = max.max(1);
        let Some(ends) = self.ends() else {
            return Ok(ReadInto::Done);
        };
        let count = match &mut ends.pipe {
            Pipe::Local(shared) => {
                // What the next read takes: no other reader takes it first.
                let next = shared
                    .lock()
                    .chunks
                    .front()
                    .map(|front| front.len().min(max));
                if let Some(next) = next {
                    into.try_reserve(next)?;
                }
                return Ok(match self.read(next.unwrap_or(max)) {
                    Read::Data(part) => {
                        into.extend_from_slice(&part);
                        ReadInto::Data(part.len())
                    }
                    Read::Empty => ReadInto::Empty,
                    Read::Done => ReadInto::Done,
                });
            }
            Pipe::Ring(ring) => {
                let (from, count) = match ring.unread(max) {
                    Ok(unread) => unread,
                    Err(Read::Empty) => return Ok(ReadInto::Empty),
                    Err(_) => return Ok(ReadInto::Done),
                };
                into.try_reserve(count)?;
                // Never false, as in `read`.
                if !copy_out_of_ring(&*ring.memory, from, count, into) {
                    return Ok(ReadInto::Done);
                }
                ring.read(count);
                count
            }
            Pipe::Buffer { buffer, read, .. } => {
                let count = buffer_part(buffer.as_ref(), *read, max);
                into.try_reserve(count)?;
                let start = into.len();
                into.resize(start.saturating_add(count), 0);
                let copied = into
                    .get_mut(start..)
                    .is_some_and(|part| read_buffer(buffer, read, part));
                if !copied {
                    into.truncate(start);
                    return Ok(ReadInto::Done);
                }
                count
            }
        };
        if let Some(observer) = &mut ends.observer {
            observer.read(count);
        }
        Ok(ReadInto::Data(count))
    }

    /// Has `observer` told of every read from now on, and of the end.
    /// Replaces the one given before.
    pub fn observe(&mut self, observer: Box<dyn ReadObserver>) {
        if let Some(ends) = self.ends() {
            ends.observer = Some(observer);
        }
    }

    /// Keeps `kept` for as long as the pipe is open, wherever it goes (a
    /// pipe across a channel is fed from it), and lets it go with the
    /// pipe: read to its end, or let go before. What tells whoever handed
    /// the pipe on that it is done with, with no part in reading it.
    /// Replaces what was kept before. It may go with a channel's lock
    /// held (the pipe a channel feeds from is let go there): its drop
    /// takes no lock of a channel's.
    pub fn keep(&mut self, kept: Box<dyn Send>) {
        if let Some(ends) = self.ends() {
            ends.kept = Some(kept);
        }
    }

    /// Calls `on_readable` each time the pipe becomes readable after a
    /// [`read`](Self::read) found it empty: at once (here) if it is
    /// readable already, and then, after each read that returns
    /// [`Read::Empty`], once on the next write or the producer's end (on
    /// the producer's thread). Reading until `Empty` or `Done` is what asks
    /// for the next call; a consumer that stops reading earlier (a task
    /// that read its share) reads on without one. Replaces the one given
    /// before.
    pub fn watch(&mut self, on_readable: impl Fn() + Send + Sync + 'static) {
        let Some(ends) = self.ends() else {
            return;
        };
        let on_readable: OnReadable = Arc::new(on_readable);
        let readable = match &ends.pipe {
            Pipe::Local(shared) => {
                let mut state = shared.lock();
                state.on_readable = Some(on_readable.clone());
                let readable = state.readable();
                state.armed = !readable;
                readable
            }
            Pipe::Ring(ring) => {
                let mut state = ring.lock();
                state.on_readable = Some(on_readable.clone());
                let readable = state.unread() > 0 || state.producer_closed;
                state.armed = !readable;
                readable
            }
            // Never empty: whatever is left is there to read, and its end.
            Pipe::Buffer { .. } => true,
        };
        if readable {
            on_readable();
        }
    }
}

impl Drop for Ends {
    // Before the observer goes, which tells the peer the pipe was let go:
    // its ring is the peer's to give another pipe then, and the IO thread
    // knows this pipe is not the one to write it.
    fn drop(&mut self) {
        match &self.pipe {
            Pipe::Local(shared) => {
                {
                    let mut state = shared.lock();
                    state.consumer_closed = true;
                    state.chunks.clear();
                    state.unread = 0;
                    state.on_readable = None;
                }
                shared.writable.notify_one();
            }
            Pipe::Ring(ring) => {
                let mut state = ring.lock();
                state.consumer_closed = true;
                state.on_readable = None;
            }
            Pipe::Buffer { .. } => {}
        }
    }
}

/// How many bytes the next read of a buffer's pipe takes, at most `max`
/// (at least one): none once it was read, or let go.
fn buffer_part(buffer: Option<&SharedBuffer>, read: usize, max: usize) -> usize {
    buffer.map_or(0, |buffer| buffer.len().saturating_sub(read).min(max))
}

/// The buffer's bytes from `read` on, copied into all of `part`, and
/// counted read; the buffer is let go once all of it was. `false`, with
/// nothing copied, when there is nothing more to read (or the buffer is
/// a region this end gave a message, which nothing reads).
fn read_buffer(buffer: &mut Option<SharedBuffer>, read: &mut usize, part: &mut [u8]) -> bool {
    let copied = !part.is_empty()
        && buffer
            .as_ref()
            .is_some_and(|whole| whole.copy_to(*read, part));
    if copied {
        // No more than the buffer's length: `copy_to` copied that much
        // from `read` within it.
        *read = read.saturating_add(part.len());
    }
    if !copied || buffer.as_ref().is_some_and(|whole| *read >= whole.len()) {
        // What the peer wrote is its to write again.
        *buffer = None;
    }
    copied
}

/// What a serializer is told a consumer is (a newtype struct of this
/// name): how this crate's codec knows one, in a value of any type.
pub(crate) const CONSUMER_NAME: &str = "$ipc::data_pipe::Consumer";

thread_local! {
    /// The consumer on its way between a value and the codec, for the
    /// length of one call: serde's data model has no place for a pipe, so
    /// it goes beside it. Set and taken on the one thread that is
    /// serializing or deserializing the value.
    static CROSSING: RefCell<Option<Consumer>> = const { RefCell::new(None) };
}

/// The consumer a value being serialized is giving up, for the codec.
pub(crate) fn take_crossing() -> Option<Consumer> {
    CROSSING.with(|crossing| crossing.borrow_mut().take())
}

/// The consumer the codec has for the value it is about to hand its
/// visitor.
pub(crate) fn set_crossing(consumer: Consumer) {
    CROSSING.with(|crossing| *crossing.borrow_mut() = Some(consumer));
}

/// What a serializer that isn't the codec gets to write of a consumer:
/// nothing.
struct OnlyInAMessage;

impl Serialize for OnlyInAMessage {
    fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        Err(ser::Error::custom(
            "a data pipe's consumer is serialized only into an ipc message",
        ))
    }
}

/// Takes the pipe out of the value: it crosses with the message, and the
/// value left behind is a pipe that is over. Only this crate's codec
/// serializes one; any other serializer is refused, and the value keeps
/// its pipe. A value whose pipe was taken already is refused too.
impl Serialize for Consumer {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Some(pipe) = self.take() else {
            return Err(ser::Error::custom("a data pipe's consumer crosses once"));
        };
        set_crossing(pipe);
        let written = serializer.serialize_newtype_struct(CONSUMER_NAME, &OnlyInAMessage);
        // Not taken: the serializer wasn't the codec. The pipe stays the
        // value's.
        if let Some(pipe) = take_crossing() {
            *self.ends.lock().unwrap_or_else(PoisonError::into_inner) = pipe
                .ends
                .into_inner()
                .unwrap_or_else(PoisonError::into_inner);
        }
        written
    }
}

/// The consumer of the pipe the message's sender put there, which only
/// this crate's codec has to give.
impl<'de> Deserialize<'de> for Consumer {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Arrived;

        impl<'de> de::Visitor<'de> for Arrived {
            type Value = Consumer;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a data pipe's consumer, in an ipc message")
            }

            fn visit_u32<E: de::Error>(self, _number: u32) -> Result<Consumer, E> {
                take_crossing().ok_or_else(|| {
                    E::custom("a data pipe's consumer is read only out of an ipc message")
                })
            }
        }

        deserializer.deserialize_newtype_struct(CONSUMER_NAME, Arrived)
    }
}

impl fmt::Debug for Consumer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Consumer").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;
    use crate::core::region::{HeapMemory, MIN_REGION_LEN, Rings};

    const LEN: usize = MIN_REGION_LEN;

    /// A ring as a peer writes it, and the pipe over it: what the peer
    /// sent, and how much of it the reader has yet to read as the peer
    /// knows (all it sent: the reports aren't followed).
    struct Peer {
        rings: Rings<Arc<HeapMemory>>,
        sent: u64,
        producer: RingProducer,
    }

    impl Peer {
        fn new() -> (Self, Consumer) {
            let mut rings = Rings::new(LEN, 0);
            let memory = Arc::new(HeapMemory::new(LEN));
            rings.add(1, memory.clone()).unwrap();
            assert_eq!(rings.take(LEN), Some((1, LEN)));
            let (producer, consumer) = ring(memory);
            let peer = Self {
                rings,
                sent: 0,
                producer,
            };
            (peer, consumer)
        }

        /// Writes `bytes` after what the reader read (`read` of all
        /// sent), and tells the pipe.
        fn send(&mut self, read: u64, bytes: &[u8]) -> Result<(), TryWriteError> {
            assert!(self.rings.write(1, self.sent, self.sent - read, bytes));
            self.sent += bytes.len() as u64;
            self.producer.wrote(bytes.len() as u32)
        }
    }

    /// `len` bytes that tell `salt`'s apart, and their places.
    fn pattern(len: usize, salt: u8) -> Vec<u8> {
        (0..len)
            .map(|i| ((i as u32).wrapping_mul(0x9E37_79B1) >> 24) as u8 ^ salt)
            .collect()
    }

    /// Tells `reads` how much each read took, and `closed`, as it goes,
    /// whether the ring was already the pipe's no more.
    struct Told {
        reads: mpsc::Sender<usize>,
        closed: Option<(Arc<Ring>, mpsc::Sender<bool>)>,
    }

    impl ReadObserver for Told {
        fn read(&mut self, count: usize) {
            self.reads.send(count).unwrap();
        }
    }

    impl Drop for Told {
        fn drop(&mut self) {
            if let Some((ring, closed)) = &self.closed {
                closed.send(ring.lock().consumer_closed).unwrap();
            }
        }
    }

    fn told(consumer: &mut Consumer) -> mpsc::Receiver<usize> {
        let (reads, told) = mpsc::channel();
        consumer.observe(Box::new(Told {
            reads,
            closed: None,
        }));
        told
    }

    #[test]
    fn a_rings_bytes_are_read_where_they_were_written_however_they_are_read() {
        let (mut peer, mut consumer) = Peer::new();
        let reads = told(&mut consumer);
        assert_eq!(consumer.capacity(), LEN);
        assert_eq!(consumer.read(10), Read::Empty);
        // Most of the ring, read in parts, the first part onto what the
        // buffer had.
        let first = pattern(LEN - 100, 1);
        peer.send(0, &first).unwrap();
        let mut into = b"had".to_vec();
        assert_eq!(
            consumer.read_into(&mut into, 1000),
            Ok(ReadInto::Data(1000))
        );
        assert_eq!(into, [&b"had"[..], &first[..1000]].concat());
        assert_eq!(
            consumer.read(LEN),
            Read::Data(Bytes::copy_from_slice(&first[1000..]))
        );
        // Across the ring's end: read whole, and in parts.
        let second = pattern(300, 2);
        peer.send(LEN as u64 - 100, &second).unwrap();
        assert_eq!(consumer.read(usize::MAX), Read::Data(Bytes::from(second)));
        let third = pattern(LEN, 3);
        peer.send(LEN as u64 + 200, &third).unwrap();
        let mut into = Vec::new();
        assert_eq!(consumer.read_into(&mut into, 0), Ok(ReadInto::Data(1)));
        assert_eq!(
            consumer.read_into(&mut into, LEN - 2),
            Ok(ReadInto::Data(LEN - 2))
        );
        assert_eq!(consumer.read_into(&mut into, LEN), Ok(ReadInto::Data(1)));
        assert_eq!(into, third);
        assert_eq!(consumer.read_into(&mut into, LEN), Ok(ReadInto::Empty));
        // Each read told of, as it was.
        let counts: Vec<usize> = reads.try_iter().collect();
        assert_eq!(counts, [1000, LEN - 1100, 300, 1, LEN - 2, 1]);
        // The end: read after what is left.
        peer.send(2 * LEN as u64 + 200, b"last").unwrap();
        drop(peer);
        assert_eq!(consumer.read(2), Read::Data(Bytes::from_static(b"la")));
        let mut into = Vec::new();
        assert_eq!(consumer.read_into(&mut into, 10), Ok(ReadInto::Data(2)));
        assert_eq!(into, b"st");
        assert_eq!(consumer.read(10), Read::Done);
        assert_eq!(consumer.read_into(&mut into, 10), Ok(ReadInto::Done));
    }

    #[test]
    fn a_ring_takes_no_more_than_it_holds_beside_what_is_unread() {
        let (mut peer, mut consumer) = Peer::new();
        assert_eq!(
            peer.producer.wrote(LEN as u32 + 1),
            Err(TryWriteError::Full)
        );
        peer.send(0, &pattern(LEN - 1, 1)).unwrap();
        assert_eq!(peer.producer.wrote(2), Err(TryWriteError::Full));
        assert_eq!(peer.producer.wrote(0), Ok(()));
        // Room as the reader reads.
        let mut into = Vec::new();
        assert_eq!(consumer.read_into(&mut into, 1), Ok(ReadInto::Data(1)));
        peer.send(1, &[7, 8]).unwrap();
        assert_eq!(peer.producer.wrote(1), Err(TryWriteError::Full));
        assert_eq!(consumer.read_into(&mut into, LEN), Ok(ReadInto::Data(LEN)));
        assert_eq!(into, [pattern(LEN - 1, 1), vec![7, 8]].concat());
    }

    #[test]
    fn a_ring_is_the_pipes_no_more_before_its_reader_tells_it_let_go() {
        let (mut peer, mut consumer) = Peer::new();
        let (reads, _) = mpsc::channel();
        let (closed, was_closed) = mpsc::channel();
        let Some(Ends {
            pipe: Pipe::Ring(ring),
            ..
        }) = consumer.ends()
        else {
            panic!("not a ring's");
        };
        let ring = ring.clone();
        consumer.observe(Box::new(Told {
            reads,
            closed: Some((ring, closed)),
        }));
        peer.send(0, b"unread").unwrap();
        assert!(!peer.producer.is_closed());
        drop(consumer);
        // Closed before the observer went, which tells the peer.
        assert_eq!(was_closed.try_recv(), Ok(true));
        assert!(peer.producer.is_closed());
        assert_eq!(peer.producer.wrote(1), Err(TryWriteError::Closed));
    }

    #[test]
    fn a_ring_wakes_its_reader_once_there_is_more_after_it_found_none() {
        let (mut peer, mut consumer) = Peer::new();
        let (calls, called) = mpsc::channel();
        consumer.watch(move || calls.send(()).unwrap());
        // Nothing to read: not called till there is.
        assert!(called.try_recv().is_err());
        peer.send(0, b"ab").unwrap();
        assert!(called.try_recv().is_ok());
        // Not again till a read found none.
        peer.send(0, b"cd").unwrap();
        assert!(called.try_recv().is_err());
        assert_eq!(consumer.read(10), Read::Data(Bytes::from_static(b"abcd")));
        assert_eq!(consumer.read(10), Read::Empty);
        peer.send(4, b"e").unwrap();
        assert!(called.try_recv().is_ok());
        // Readable already: at once.
        let (calls, called) = mpsc::channel();
        consumer.watch(move || calls.send(()).unwrap());
        assert!(called.try_recv().is_ok());
        let mut into = Vec::new();
        assert_eq!(consumer.read_into(&mut into, 10), Ok(ReadInto::Data(1)));
        assert_eq!(consumer.read_into(&mut into, 10), Ok(ReadInto::Empty));
        // The end wakes it too.
        drop(peer);
        assert!(called.try_recv().is_ok());
        assert_eq!(consumer.read(10), Read::Done);
    }

    #[test]
    fn a_pipe_in_this_process_is_read_onto_a_buffer_as_it_is_read() {
        let (mut producer, mut consumer) = create(16);
        let reads = told(&mut consumer);
        let mut into = b"had".to_vec();
        assert_eq!(consumer.read_into(&mut into, 10), Ok(ReadInto::Empty));
        producer.try_write(Bytes::from_static(b"abcdef")).unwrap();
        producer.try_write(Bytes::from_static(b"gh")).unwrap();
        assert_eq!(consumer.read_into(&mut into, 4), Ok(ReadInto::Data(4)));
        assert_eq!(consumer.read_into(&mut into, 10), Ok(ReadInto::Data(2)));
        drop(producer);
        assert_eq!(consumer.read_into(&mut into, 10), Ok(ReadInto::Data(2)));
        assert_eq!(consumer.read_into(&mut into, 10), Ok(ReadInto::Done));
        assert_eq!(into, b"hadabcdefgh");
        assert_eq!(reads.try_iter().collect::<Vec<_>>(), [4, 2, 2]);
    }

    #[test]
    fn partial_read_preserves_remaining_chunk_bytes() {
        let (mut producer, mut consumer) = create(16);
        producer.try_write(Bytes::from_static(b"abcdef")).unwrap();
        drop(producer);

        assert_eq!(consumer.read(2), Read::Data(Bytes::from_static(b"ab")));
        assert_eq!(consumer.read(3), Read::Data(Bytes::from_static(b"cde")));
        assert_eq!(consumer.read(10), Read::Data(Bytes::from_static(b"f")));
        assert_eq!(consumer.read(10), Read::Done);
    }

    /// Something kept that says when it goes.
    struct Flag(mpsc::Sender<()>);

    impl Drop for Flag {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }

    fn kept(consumer: &mut Consumer) -> mpsc::Receiver<()> {
        let (flag, gone) = mpsc::channel();
        consumer.keep(Box::new(Flag(flag)));
        gone
    }

    #[test]
    fn a_buffers_pipe_is_all_of_it_read_in_parts_no_longer_than_its_capacity() {
        let bytes = Bytes::from_static(b"abcdefghij");
        let mut consumer = of_buffer(bytes.clone().into(), 4);
        let reads = told(&mut consumer);
        assert_eq!(consumer.capacity(), 4);
        assert_eq!(consumer.expected_len(), Some(10));
        // Readable at once: all of it is there.
        let (woken, was_woken) = mpsc::channel();
        consumer.watch(move || woken.send(()).unwrap());
        assert_eq!(was_woken.try_iter().count(), 1);
        assert_eq!(consumer.read(3), Read::Data(Bytes::from_static(b"abc")));
        let mut into = b"had".to_vec();
        assert_eq!(consumer.read_into(&mut into, 5), Ok(ReadInto::Data(5)));
        assert_eq!(into, b"haddefgh");
        assert_eq!(consumer.read(10), Read::Data(Bytes::from_static(b"ij")));
        assert_eq!(consumer.read(10), Read::Done);
        assert_eq!(consumer.read_into(&mut into, 10), Ok(ReadInto::Done));
        assert_eq!(into, b"haddefgh");
        assert_eq!(reads.try_iter().collect::<Vec<_>>(), [3, 5, 2]);
        // Never longer than what there is, nor empty.
        assert_eq!(of_buffer(bytes.clone().into(), 64).capacity(), 10);
        assert_eq!(of_buffer(bytes.into(), 0).capacity(), 1);
        let mut empty = of_buffer(SharedBuffer::default(), 4);
        assert_eq!(empty.capacity(), 1);
        assert_eq!(empty.expected_len(), Some(0));
        assert_eq!(empty.read(10), Read::Done);
    }

    #[test]
    fn what_a_pipe_keeps_goes_with_it_read_to_its_end_or_not() {
        let mut consumer = of_buffer(Bytes::from_static(b"abc").into(), 4);
        let gone = kept(&mut consumer);
        assert_eq!(consumer.read(2), Read::Data(Bytes::from_static(b"ab")));
        assert!(gone.try_recv().is_err());
        drop(consumer);
        assert!(gone.try_recv().is_ok());
        // Kept anew, the first goes at once.
        let (_producer, mut consumer) = create(4);
        let first = kept(&mut consumer);
        let second = kept(&mut consumer);
        assert!(first.try_recv().is_ok());
        assert!(second.try_recv().is_err());
        // Taken out of the value (as a message does), it goes with the
        // pipe, not the value.
        let mut taken = consumer.take().unwrap();
        drop(consumer);
        assert!(second.try_recv().is_err());
        assert_eq!(taken.read(4), Read::Empty);
        drop(taken);
        assert!(second.try_recv().is_ok());
    }
}
