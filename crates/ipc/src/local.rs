//! A platform within one process: the two ends of a channel on two
//! threads, what one writes handed to the other as it is, and regions
//! that are this process's own memory. It is what the endpoint's tests and
//! fuzzer run on (under Miri too), with nothing of an operating system's
//! under it.

use std::collections::VecDeque;
use std::fs::File;
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use base::memory_dump::Kind;

use crate::core::channel::{MAX_QUEUED_BYTES, Transport, WriteError};
use crate::core::frame::BadMessage;
use crate::core::region::{HeapMemory, Memory, Pool, class_len};
use crate::endpoint::{
    Config, DirectEnd, Event, Handler, Key, Link, LoopHandle, Platform, Received, Waited, Waiter,
    Wake, endpoint,
};
use crate::shared_buffer::{Mapped, Owner, SharedBuffer, Writer};

/// A region, as a handle and as a mapping: the memory itself, shared.
pub type Region = Arc<HeapMemory>;

/// What crosses beside the bytes: a region, an open file, or a channel's
/// end, as they are.
pub enum Handle {
    Region(Region),
    File(File),
    End(Local),
}

impl From<Region> for Handle {
    fn from(region: Region) -> Self {
        Self::Region(region)
    }
}

/// What one end has waiting for it.
#[derive(Default)]
struct Side {
    /// What the peer wrote, a write at a time.
    packets: VecDeque<(Vec<u8>, Vec<Handle>)>,
    /// Their bytes.
    waiting: usize,
    /// The peer's end was shut or dropped.
    peer_gone: bool,
    /// A write to this end was refused for want of room: the peer is told
    /// when there is some.
    writer_waits: bool,
    /// This end was refused, and there is room now.
    writable: bool,
    /// The bytes this end wrote, in all.
    written: usize,
    /// The regions this end made, in all.
    created: usize,
    /// Called when there is something new for this end: what wakes the
    /// thread that waits on it.
    arrived: Option<Wake>,
}

/// Both ends', behind one lock: each end's writes touch the other's.
struct Shared {
    sides: Mutex<[Side; 2]>,
    /// How many bytes may wait unread at an end before a write to it is
    /// refused; `None` for any number.
    room: Option<usize>,
}

/// One end of a channel within a process, as whoever reaches it: the
/// channel's own value, or a waiter's.
#[derive(Clone)]
struct End {
    shared: Arc<Shared>,
    side: usize,
}

/// One end of a channel within a process. Dropped, its peer is told it is
/// gone.
pub struct Local(End);

/// The two ends of a channel. `room` is how many bytes may wait unread
/// at an end before a write to it is refused (`None`: any number); a
/// write to an end with nothing waiting is always taken.
pub fn pair(room: Option<usize>) -> (Local, Local) {
    let shared = Arc::new(Shared {
        sides: Mutex::new([Side::default(), Side::default()]),
        room,
    });
    let end = |side| {
        Local(End {
            shared: shared.clone(),
            side,
        })
    };
    (end(0), end(1))
}

impl End {
    fn sides(&self) -> MutexGuard<'_, [Side; 2]> {
        self.shared
            .sides
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// This end's side and the peer's.
    fn split<'a>(&self, sides: &'a mut [Side; 2]) -> (&'a mut Side, &'a mut Side) {
        let [first, second] = sides;
        if self.side == 0 {
            (first, second)
        } else {
            (second, first)
        }
    }

    /// What there is for this end to do, if anything, and whom to tell
    /// of what taking it changed.
    fn next(
        &self,
        bytes: &mut Vec<u8>,
        handles: &mut Vec<Handle>,
    ) -> (Option<Event>, Option<Wake>) {
        let mut sides = self.sides();
        let (mine, theirs) = self.split(&mut sides);
        if let Some((packet, with)) = mine.packets.pop_front() {
            mine.waiting = mine.waiting.saturating_sub(packet.len());
            bytes.extend_from_slice(&packet);
            handles.extend(with);
            let tell = if std::mem::take(&mut mine.writer_waits) {
                theirs.writable = true;
                theirs.arrived.clone()
            } else {
                None
            };
            return (Some(Event::Read), tell);
        }
        if std::mem::take(&mut mine.writable) {
            return (Some(Event::Writable), None);
        }
        (mine.peer_gone.then_some(Event::PeerGone), None)
    }

    fn shut(&self) {
        let mut sides = self.sides();
        let theirs = self.split(&mut sides).1;
        theirs.peer_gone = true;
        let tell = theirs.arrived.clone();
        drop(sides);
        // Not under the lock: it wakes a thread that takes it.
        if let Some(tell) = tell {
            tell();
        }
    }
}

impl Local {
    /// The bytes this end wrote, in all.
    pub fn written(&self) -> usize {
        let mut sides = self.0.sides();
        self.0.split(&mut sides).0.written
    }

    /// The regions this end made, in all.
    pub fn created(&self) -> usize {
        let mut sides = self.0.sides();
        self.0.split(&mut sides).0.created
    }

    /// What there is for this end to do, if anything, without waiting:
    /// for a test that turns an endpoint by hand.
    pub fn poll(&self, bytes: &mut Vec<u8>, handles: &mut Vec<Handle>) -> Option<Event> {
        let (event, tell) = self.0.next(bytes, handles);
        if let Some(tell) = tell {
            tell();
        }
        event
    }
}

impl Transport for Local {
    type Handle = Handle;

    fn write(&self, bytes: &[u8], handles: &mut Vec<Handle>) -> Result<usize, WriteError> {
        let mut sides = self.0.sides();
        let (mine, theirs) = self.0.split(&mut sides);
        if mine.peer_gone {
            return Err(WriteError::Closed);
        }
        let after = theirs.waiting.saturating_add(bytes.len());
        if theirs.waiting > 0 && self.0.shared.room.is_some_and(|room| after > room) {
            theirs.writer_waits = true;
            return Err(WriteError::WouldBlock);
        }
        theirs.waiting = after;
        mine.written = mine.written.saturating_add(bytes.len());
        theirs
            .packets
            .push_back((bytes.to_vec(), std::mem::take(handles)));
        let tell = theirs.arrived.clone();
        drop(sides);
        if let Some(tell) = tell {
            tell();
        }
        Ok(bytes.len())
    }
}

impl Platform for Local {
    type Memory = Region;
    type Waiter = LocalWaiter;
    type Lane = Region;
    type End = Local;

    // What crosses is the value itself, moved.
    const CHILD_ATTACHES_PLATFORM_HANDLES: bool = true;

    fn map(&self, handle: Handle, len: usize, _writable: bool, _kind: Kind) -> Option<Region> {
        match handle {
            Handle::Region(region) => (region.len() == len).then_some(region),
            Handle::File(_) | Handle::End(_) => None,
        }
    }

    fn create(&self, len: usize, _peer_writes: bool, _kind: Kind) -> Option<(Region, Handle)> {
        let mut sides = self.0.sides();
        let mine = self.0.split(&mut sides).0;
        mine.created = mine.created.saturating_add(1);
        drop(sides);
        let region = Arc::new(HeapMemory::new(len));
        Some((region.clone(), Handle::Region(region)))
    }

    fn create_lane(&self, len: usize, kind: Kind) -> Option<(Region, Handle, Region)> {
        let (region, handle) = self.create(len, true, kind)?;
        Some((region.clone(), handle, region))
    }

    fn lane_reader(&self, lane: Region) -> Option<Handle> {
        Some(Handle::Region(lane))
    }

    fn send_file(&self, file: File) -> Option<Handle> {
        Some(Handle::File(file))
    }

    fn file(&self, handle: Handle) -> Option<File> {
        match handle {
            Handle::File(file) => Some(file),
            Handle::Region(_) | Handle::End(_) => None,
        }
    }

    // The new channel holds as much unread as this one does, and the two
    // ends of any channel here are alike: what one's peer may attach is the
    // core's to say.
    fn channel_to_peer(&self) -> Option<(Local, Local)> {
        Some(pair(self.0.shared.room))
    }

    fn direct_ends(&self) -> Option<(Local, Local)> {
        Some(pair(self.0.shared.room))
    }

    fn direct_end(&self, handles: Vec<Handle>) -> Option<Local> {
        self.end(handles)
    }

    fn send_end(&self, end: Local) -> Option<Vec<Handle>> {
        Some(vec![Handle::End(end)])
    }

    fn end(&self, handles: Vec<Handle>) -> Option<Local> {
        let mut handles = handles.into_iter();
        match (handles.next(), handles.next()) {
            (Some(Handle::End(end)), None) => Some(end),
            _ => None,
        }
    }

    fn channel(end: Local) -> Self {
        end
    }

    fn shut(&self) {
        self.0.shut();
    }
}

/// A host's peer in this process that does nothing but take the ends of
/// direct channels it is given, for a test or a fuzzer of what is over one:
/// an end is one an endpoint is made of ([`DirectEnd::into_endpoint`]) only
/// once it crossed to the peer it is for.
pub struct Child {
    host: Link<Local>,
    ends: mpsc::Receiver<DirectEnd<Local>>,
}

/// The peer's end of its host's channel.
struct Takes(mpsc::Sender<DirectEnd<Local>>);

impl Handler<Local> for Takes {
    fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
        // Whoever was to have it may be gone: then so is the end.
        let _ = self.0.send(message.decode()?);
        Ok(())
    }
}

/// The host's end of it, which the peer says nothing by but what is the
/// endpoint's own.
struct Host;

impl Handler<Local> for Host {
    fn message(&mut self, _: Received<'_, Local>) -> Result<(), BadMessage> {
        Err(BadMessage::Rejected)
    }
}

impl Child {
    /// One whose channel to its host `io` turns both ends of. It, and the
    /// channels made by it, hold `room` bytes unread, as [`pair`]'s do.
    pub fn new(io: &LoopHandle<Local>, room: Option<usize>) -> Self {
        let config = |host| Config {
            destinations: 1,
            may_attach: host,
            peer_may_attach: !host,
            child_attaches_platform_handles: false,
            peer_may_open_pipes: false,
            region_limit: 0,
            ring_limit: 0,
            ring_spare: 0,
            pulled_ring_limit: 0,
            pulled_ring_spare: 0,
            peer_region_limit: 0,
            large_regions: None,
            queue_limit: MAX_QUEUED_BYTES,
        };
        let (hosts, its) = pair(room);
        let (host, hosts) = endpoint(hosts, config(true));
        io.serve(hosts, Host);
        let (_, its) = endpoint(its, config(false));
        let (takes, ends) = mpsc::channel();
        io.serve(its, Takes(takes));
        Self { host, ends }
    }

    /// The host's end of its channel, which makes the direct ones.
    pub const fn host(&self) -> &Link<Local> {
        &self.host
    }

    /// Gives it `end`: the end, as it has it. `None` when the end isn't its
    /// to have. Not on the thread that turns its channel, which brings it.
    pub fn given(&self, end: DirectEnd<Local>) -> Option<DirectEnd<Local>> {
        self.host.send(0, &end).ok()?;
        self.ends.recv().ok()
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        self.0.shut();
    }
}

/// What a waiter's thread sleeps on: set by whatever has something for
/// it.
#[derive(Default)]
struct Signal {
    /// Something arrived at one of the ends waited on.
    arrived: bool,
    /// The interrupter was called.
    interrupted: bool,
}

/// What an IO thread waits on [`Local`] ends with.
pub struct LocalWaiter {
    ends: Vec<(Key, End)>,
    signal: Arc<(Mutex<Signal>, Condvar)>,
    /// Where the last wait found something: the next begins after it, so
    /// one busy channel doesn't keep the others waiting.
    after: usize,
}

fn signal(signal: &(Mutex<Signal>, Condvar), set: impl FnOnce(&mut Signal)) {
    set(&mut signal
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()));
    signal.1.notify_all();
}

impl Waiter<Local> for LocalWaiter {
    fn new() -> Option<Self> {
        Some(Self {
            ends: Vec::new(),
            signal: Arc::default(),
            after: 0,
        })
    }

    fn interrupter(&self) -> Wake {
        let shared = self.signal.clone();
        Arc::new(move || signal(&shared, |signal| signal.interrupted = true))
    }

    fn add(&mut self, key: Key, channel: &Local) -> bool {
        let end = channel.0.clone();
        let shared = self.signal.clone();
        let arrived: Wake = Arc::new(move || signal(&shared, |signal| signal.arrived = true));
        let mut sides = end.sides();
        end.split(&mut sides).0.arrived = Some(arrived);
        drop(sides);
        self.ends.push((key, end));
        // What arrived before it was waited on is there to find.
        signal(&self.signal, |signal| signal.arrived = true);
        true
    }

    fn remove(&mut self, key: Key) {
        self.ends.retain(|(served, end)| {
            if *served == key {
                let mut sides = end.sides();
                end.split(&mut sides).0.arrived = None;
            }
            *served != key
        });
    }

    fn wait_for<R, F>(&mut self, limit: Option<Duration>, then: F) -> Result<R, F>
    where
        F: FnOnce(Waited<'_, Handle>) -> R,
    {
        let mut bytes = Vec::new();
        let mut handles = Vec::new();
        loop {
            {
                let mut signal = self
                    .signal
                    .0
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                while !signal.interrupted && !signal.arrived {
                    let Some(limit) = limit else {
                        signal = self
                            .signal
                            .1
                            .wait(signal)
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        continue;
                    };
                    let (now, waited) = self
                        .signal
                        .1
                        .wait_timeout(signal, limit)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    signal = now;
                    if waited.timed_out() && !signal.interrupted && !signal.arrived {
                        return Err(then);
                    }
                }
                if std::mem::take(&mut signal.interrupted) {
                    return Ok(then(Waited::Interrupted));
                }
                // Cleared before the ends are looked at: what arrives
                // while looking sets it again.
                signal.arrived = false;
            }
            let count = self.ends.len();
            for step in 0..count {
                let at = self
                    .after
                    .wrapping_add(step)
                    .checked_rem(count)
                    .unwrap_or(0);
                let Some((key, end)) = self.ends.get(at) else {
                    continue;
                };
                let (event, tell) = end.next(&mut bytes, &mut handles);
                if let Some(tell) = tell {
                    tell();
                }
                if let Some(event) = event {
                    self.after = at.wrapping_add(1);
                    // There may be more, here or at another end.
                    signal(&self.signal, |signal| signal.arrived = true);
                    return Ok(then(Waited::Channel {
                        key: *key,
                        event,
                        bytes: &bytes,
                        handles: &mut handles,
                    }));
                }
            }
        }
    }
}

/// Regions with no channel under them: nobody to give one back to, and
/// no peer to tell.
struct NoChannel;

impl Owner for NoChannel {
    fn give_back(&self, _: u32) {}

    fn read(&self, _: u32) {}

    fn unique(&self) -> u64 {
        0
    }
}

/// `bytes` as a buffer a message brought in a region its sender wrote,
/// with no channel under it: for the tests of whatever takes such a
/// buffer, which reads it as it would one that crossed. `None` for more
/// bytes than a region holds.
pub fn shared_buffer(bytes: &[u8]) -> Option<SharedBuffer> {
    let len = class_len(bytes.len())?;
    let memory = Arc::new(HeapMemory::new(len));
    let mut pool = Pool::new(len);
    pool.add(0, memory.clone()).ok()?;
    pool.put(bytes)?;
    let memory: Mapped = memory;
    Some(SharedBuffer::held(
        memory,
        0,
        bytes.len(),
        Arc::new(NoChannel),
        None,
    ))
}

/// A region to write `len` bytes in place, with no channel under it:
/// for the tests of whatever draws in one. `None` for more bytes than a
/// region holds.
pub fn writer(len: usize) -> Option<Writer> {
    let memory: Mapped = Arc::new(HeapMemory::new(class_len(len)?));
    Some(Writer::new(memory, 0, len, Arc::new(NoChannel)))
}
