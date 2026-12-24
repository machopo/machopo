//! The threads that read and decode.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::player::Shared;

/// How many files a renderer reads and decodes at once: as many as it may have
/// sinks, twice what is heard at once.
pub const MAX_MEDIA_THREADS: usize = 128;

/// The threads of a renderer that see to its players: for each one that has
/// something to do, a `Media` thread, as reading a file may wait as long as the
/// network does; and if it has pictures, a `VideoDecoder` thread, as decoding
/// those takes long.
#[derive(Clone)]
pub struct MediaThreads {
    pub(crate) media: Pool,
    pub(crate) pictures: Pool,
}

impl MediaThreads {
    /// At most `most` of either kind at once.
    pub fn new(most: usize) -> Self {
        Self {
            media: Pool::new("Media", most, Shared::work),
            pictures: Pool::new("VideoDecoder", most, Shared::work_on_pictures),
        }
    }
}

/// Threads of one kind. The players that have to wait for one, as there are only
/// so many, get theirs in turn, those that play first.
#[derive(Clone)]
pub(crate) struct Pool(Arc<Mutex<Threads>>);

struct Threads {
    name: &'static str,
    most: usize,
    /// What one does for a player.
    work: fn(Arc<Shared>),
    running: usize,
    playing: VecDeque<Arc<Shared>>,
    others: VecDeque<Arc<Shared>>,
}

impl Pool {
    fn new(name: &'static str, most: usize, work: fn(Arc<Shared>)) -> Self {
        Self(Arc::new(Mutex::new(Threads {
            name,
            most,
            work,
            running: 0,
            playing: VecDeque::new(),
            others: VecDeque::new(),
        })))
    }

    fn lock(&self) -> MutexGuard<'_, Threads> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Has `player` work, on a thread of its own, as soon as there is one.
    pub(crate) fn start(&self, player: Arc<Shared>, playing: bool) {
        let mut threads = self.lock();
        if playing {
            threads.playing.push_back(player);
        } else {
            threads.others.push_back(player);
        }
        if threads.running >= threads.most {
            return;
        }
        let these = self.clone();
        let work = threads.work;
        let started = std::thread::Builder::new()
            .name(threads.name.into())
            .spawn(move || {
                while let Some(player) = these.next() {
                    work(player);
                }
            });
        match started {
            Ok(_) => threads.running = threads.running.saturating_add(1),
            // It gets one of those there are, or the next.
            Err(error) => tracing::warn!(%error, "no thread to play a file"),
        }
    }

    /// The next player to work, for a thread that has nothing to do. If there
    /// is none the thread ends.
    fn next(&self) -> Option<Arc<Shared>> {
        let mut threads = self.lock();
        let player = threads.playing.pop_front();
        let player = player.or_else(|| threads.others.pop_front());
        if player.is_none() {
            threads.running = threads.running.saturating_sub(1);
        }
        player
    }

    /// `player` plays now: if it still waits, it goes before those that don't.
    pub(crate) fn hurry(&self, player: &Arc<Shared>) {
        let mut threads = self.lock();
        let at = threads
            .others
            .iter()
            .position(|other| Arc::ptr_eq(other, player));
        if let Some(player) = at.and_then(|at| threads.others.remove(at)) {
            threads.playing.push_back(player);
        }
    }

    /// `player` has nothing to do any more.
    pub(crate) fn forget(&self, player: &Arc<Shared>) {
        let mut threads = self.lock();
        threads.playing.retain(|other| !Arc::ptr_eq(other, player));
        threads.others.retain(|other| !Arc::ptr_eq(other, player));
    }
}
