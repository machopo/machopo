//! A file that is downloaded as far as it is needed (Chromium's
//! `MultiBufferDataSource`, and its `ResourceMultiBufferDataProvider`).
//!
//! There is one request for it at a time, or none. It is asked for from its
//! start on, and what comes is kept as far as there is room ([`FileCache`]).
//! When enough is ahead of where it is read, no more is taken of what comes;
//! whoever sends the requests may end that one then. Where something is read
//! that the request doesn't bring, or not for long, another is wanted, for the
//! file from there on.

use std::ops::Range;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use base::budget::Budget;
use ipc::data_pipe::{Consumer, Read};

use crate::file_cache::{FileCache, Filled};
use crate::{DataSource, Jumps, ReadError};

/// How much is downloaded before it is read (Chromium's for a file of a low bit
/// rate): a file that is no longer than that is downloaded by one request,
/// played or not.
const AHEAD: u64 = 2 * 1024 * 1024;

/// More is taken as soon as so much of that was read: every 16 seconds at
/// 128 kbit/s. Servers break off a response of which nothing was taken for a
/// minute (Apache's `Timeout`, nginx's `send_timeout`).
///
/// If it takes another request, it is only when half of it was.
const READ: u64 = 256 * 1024;

/// How much of a longer file is waited for though it isn't wanted, rather than
/// to ask for what comes after it: about as much as comes in the time that takes
/// (Chromium's `kMaxWaitForWriterOffset` is 160 KiB).
const NEAR: u64 = 256 * 1024;

/// What becomes of a download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadEvent {
    /// Whether more of the file is being downloaded: it isn't if there is enough
    /// for now, or it is all there. (That it failed, whoever reads it is told.)
    Loading(bool),
    /// It needs another request: [`Download::next_request`] says for what.
    Wanted,
}

/// Who sends a download's requests.
pub trait DownloadClient: Send + Sync {
    /// Called on any thread, in the order in which things happen, with the
    /// download's lock held: not to call the download back.
    fn event(&self, event: DownloadEvent);
}

/// Whether a file's server sends a part of it if it is asked to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ranges {
    Yes,
    No,
    /// It didn't say.
    Unknown,
}

/// What a file's first response says of it.
#[derive(Debug, Clone, Copy)]
pub struct FileInfo {
    /// How long it is, if that is known.
    pub len: Option<u64>,
    /// It is in this computer: all that is before a place in it comes sooner
    /// than an answer to another request.
    pub local: bool,
}

// Shared by the thread its bytes arrive on, the player's `Media` thread, which
// waits here for them, and the one that sends its requests.
pub struct Download {
    state: Mutex<State>,
    /// There is more to read, or never will be.
    changed: Condvar,
    client: Box<dyn DownloadClient>,
}

struct State {
    cache: FileCache,
    /// Where it is read next, as far as is known.
    position: u64,
    connection: Connection,
    info: FileInfo,
    ranges: Ranges,
    /// There is enough for now. The rest stays in the pipe, and what doesn't fit
    /// there, with the server.
    full: bool,
    /// Why no more comes.
    failed: Option<ReadError>,
    /// Something came since that was last asked.
    progress: bool,
    /// What is read isn't wanted any more.
    interrupted: bool,
}

enum Connection {
    None,
    /// The client was told that one is.
    Wanted,
    /// The file was asked for, from `at` on.
    Asked {
        at: u64,
        /// The first byte that was missing then.
        missing: u64,
    },
    Open {
        /// What the pipe has next.
        at: u64,
        missing: u64,
        /// None once it was read to its end.
        pipe: Option<Consumer>,
        /// The response is over, as was told: whether all of it came.
        end: Option<bool>,
    },
}

impl Download {
    /// Of a file whose first response has just come; the budget is what all that
    /// are kept as a whole have together.
    pub fn new(info: FileInfo, budget: &Arc<Budget>, client: Box<dyn DownloadClient>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                cache: FileCache::new(budget),
                position: 0,
                connection: Connection::Asked { at: 0, missing: 0 },
                info,
                ranges: Ranges::Unknown,
                full: false,
                failed: None,
                progress: false,
                interrupted: false,
            }),
            changed: Condvar::new(),
            client,
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Has `change` done to it, and what follows.
    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        self.follow(&mut self.lock(), change)
    }

    fn follow<T>(&self, state: &mut State, change: impl FnOnce(&mut State) -> T) -> T {
        let before = state.is_loading();
        let result = change(state);
        state.pull();
        if state.needs_another() {
            if state.info.len.is_some() {
                state.connection = Connection::Wanted;
                self.client.event(DownloadEvent::Wanted);
            } else {
                // What a server sends without end isn't there a second time.
                state.connection = Connection::None;
                state.failed = Some(ReadError::Network);
            }
        }
        let loading = state.is_loading();
        if loading != before && state.failed.is_none() {
            self.client.event(DownloadEvent::Loading(loading));
        }
        self.changed.notify_all();
        result
    }

    /// The response to the last request has come: `pipe` has the file from `at`
    /// on.
    pub fn respond(self: &Arc<Self>, mut pipe: Consumer, at: u64, ranges: Ranges) {
        // Weak: the pipe is the download's.
        let to_wake = Arc::downgrade(self);
        // Before the pipe is in: if there is something to read already, it calls
        // at once, and finds nothing. What is there is taken below.
        pipe.watch(move || {
            if let Some(download) = to_wake.upgrade() {
                download.change(|_| ());
            }
        });
        self.change(|state| {
            // Otherwise something else is wanted by now.
            if let Connection::Asked { missing, .. } = state.connection {
                state.connection = Connection::Open {
                    at,
                    missing,
                    pipe: Some(pipe),
                    end: None,
                };
                if ranges != Ranges::Unknown {
                    state.ranges = ranges;
                }
            }
        });
    }

    /// No more comes for the last request: that was all, or it broke off, or
    /// never came, or isn't of the file.
    pub fn end(&self, complete: bool) {
        self.change(|state| match &mut state.connection {
            Connection::Open { end, .. } => {
                *end = Some(complete);
            }
            Connection::Asked { .. } => {
                state.connection = Connection::None;
                state.failed = Some(ReadError::Network);
            }
            Connection::None | Connection::Wanted => {}
        });
    }

    /// From where on the file is to be asked for, if another request is still
    /// wanted: the one before is over then.
    pub fn next_request(&self) -> Option<u64> {
        self.change(|state| {
            if !matches!(state.connection, Connection::Wanted) {
                return None;
            }
            state.connection = Connection::None;
            if !state.needs_another() {
                return None;
            }
            let missing = state.missing();
            let at = if state.ranges == Ranges::No {
                0
            } else {
                missing
            };
            state.connection = Connection::Asked { at, missing };
            Some(at)
        })
    }

    /// Goes on without its request, if there is enough for now and the rest can
    /// be asked for when it is needed. Returns whether it did: the request is to
    /// be ended then.
    pub fn let_go(&self) -> bool {
        self.change(|state| {
            let Connection::Open { at, end: None, .. } = state.connection else {
                return false;
            };
            // One that has it all is over in a moment.
            let more = state.info.len.is_some_and(|len| at < len);
            // A `blob:` URL may be of no more use by then.
            let again = state.ranges == Ranges::Yes && !state.info.local;
            let lets_go = state.full && more && again;
            if lets_go {
                state.connection = Connection::None;
            }
            lets_go
        })
    }

    /// The parts of the file that are there, in order.
    pub fn parts(&self) -> Vec<Range<u64>> {
        self.lock().cache.parts()
    }

    /// Whether something came since this was last asked.
    pub fn take_progress(&self) -> bool {
        std::mem::take(&mut self.lock().progress)
    }
}

impl State {
    /// Where the first byte is that has yet to come, of those that are read
    /// next.
    fn missing(&self) -> u64 {
        self.cache.missing(self.position, AHEAD)
    }

    fn is_loading(&self) -> bool {
        match self.connection {
            Connection::None => false,
            Connection::Wanted | Connection::Asked { .. } => true,
            Connection::Open { .. } => !self.full,
        }
    }

    /// Whether all of it comes by one request, and soon.
    fn comes_soon(&self) -> bool {
        self.info.local || self.info.len.is_some_and(|len| len <= AHEAD)
    }

    /// All of it, whether or not it could be asked for again.
    fn is_there(&self) -> bool {
        let there = self.cache.missing(0, u64::MAX);
        self.info.len.is_some_and(|len| there >= len)
    }

    /// Whether a response that goes on from `at` brings what is missing, and
    /// sooner than another request.
    fn brings(&self, at: u64, missing: u64) -> bool {
        let waits = self.comes_soon() || self.info.len.is_none() || self.ranges == Ranges::No;
        missing
            .checked_sub(at)
            .is_some_and(|before| waits || before <= NEAR)
    }

    fn needs_another(&self) -> bool {
        let missing = self.missing();
        let all = self.info.len.is_some_and(|len| missing >= len);
        if self.failed.is_some() || self.full || all {
            return false;
        }
        match self.connection {
            Connection::None => true,
            Connection::Wanted => false,
            Connection::Asked { at, .. } | Connection::Open { at, .. } => !self.brings(at, missing),
        }
    }

    /// Takes what the pipe has, as far as it is wanted.
    fn pull(&mut self) {
        loop {
            let missing = self.missing();
            let ahead = missing.saturating_sub(self.position);
            let enough = match self.connection {
                Connection::None => AHEAD / 2,
                _ => AHEAD - READ,
            };
            if ahead >= AHEAD {
                self.full = true;
            } else if ahead <= enough {
                self.full = false;
            }
            let Connection::Open { at, .. } = self.connection else {
                return;
            };
            let all = self.info.len.is_some_and(|len| at >= len);
            if !all && (self.full || !self.brings(at, missing)) {
                return;
            }
            let Connection::Open { at, pipe, end, .. } = &mut self.connection else {
                return;
            };
            let filled = match pipe {
                None => Filled::Done,
                Some(pipe) if all => match pipe.read(usize::MAX) {
                    Read::Data(_) => continue,
                    Read::Empty => Filled::Empty,
                    Read::Done => Filled::Done,
                },
                Some(pipe) => self.cache.fill(*at, self.info.len, pipe),
            };
            match filled {
                Filled::With(count) => {
                    *at = at.saturating_add(count);
                    self.progress = true;
                    self.cache.trim(self.position, self.info.len);
                }
                // It calls once it has more.
                Filled::Empty => return,
                Filled::Done => {
                    *pipe = None;
                    let Some(complete) = *end else {
                        return;
                    };
                    self.finish(all, complete);
                    return;
                }
                Filled::NoMemory => {
                    self.connection = Connection::None;
                    self.failed = Some(ReadError::Network);
                    return;
                }
            }
        }
    }

    /// The response was read to its end: whether that is the file's, or else
    /// that of all that was to come.
    fn finish(&mut self, all: bool, complete: bool) {
        let connection = std::mem::replace(&mut self.connection, Connection::None);
        let Connection::Open { at, missing, .. } = connection else {
            return;
        };
        if all {
            return;
        }
        match self.info.len {
            None if complete => self.info.len = Some(at),
            // What is left can be asked for, as long as each time some of it
            // comes.
            Some(_) if at > missing => {}
            _ => self.failed = Some(ReadError::Network),
        }
    }
}

impl DataSource for Download {
    fn read(&self, position: u64, buffer: &mut [u8]) -> Result<usize, ReadError> {
        let mut state = self.lock();
        loop {
            if state.interrupted {
                return Err(ReadError::Interrupted);
            }
            if state.failed == Some(ReadError::Aborted) {
                return Err(ReadError::Aborted);
            }
            if state.info.len.is_some_and(|len| position >= len) {
                return Ok(0);
            }
            let count = state.cache.read(position, buffer);
            let next = position.saturating_add(base::numerics::saturated_cast(count));
            if count > 0 {
                self.follow(&mut state, |state| state.position = next);
                return Ok(count);
            }
            if let Some(error) = state.failed {
                return Err(error);
            }
            if state.position != position {
                self.follow(&mut state, |state| state.position = position);
                continue;
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn available(&self, position: u64) -> u64 {
        self.lock().cache.missing(position, u64::MAX).max(position)
    }

    fn byte_len(&self) -> Option<u64> {
        self.lock().info.len
    }

    fn kept_from(&self) -> u64 {
        self.lock().cache.first()
    }

    fn can_jump(&self) -> Jumps {
        let state = self.lock();
        match state.ranges {
            _ if state.info.len.is_none() => Jumps::No,
            _ if state.comes_soon() => Jumps::Yes,
            Ranges::Yes => Jumps::Yes,
            _ if state.is_there() => Jumps::Yes,
            Ranges::Unknown => Jumps::Perhaps,
            Ranges::No => Jumps::No,
        }
    }

    fn interrupt(&self, interrupted: bool) {
        self.lock().interrupted = interrupted;
        self.changed.notify_all();
    }

    fn abort(&self) {
        let mut state = self.lock();
        state.failed = Some(ReadError::Aborted);
        let connection = std::mem::replace(&mut state.connection, Connection::None);
        drop(state);
        self.changed.notify_all();
        // Its writer stops as it finds the pipe gone.
        drop(connection);
    }
}
