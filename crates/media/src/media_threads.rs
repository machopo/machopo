//! The threads that read and decode.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::player::Shared;

/// How many files a renderer reads and decodes at once: as many as it may have
/// sinks, twice what is heard at once.
pub const MAX_MEDIA_THREADS: usize = 128;

/// The `Media` threads of a renderer: one for each player that has something
/// to do, as reading a file may wait as long as the network does. The players
/// that have to wait for one, as there are only so many, get theirs in turn,
/// those that play first.
#[derive(Clone)]
pub struct MediaThreads(Arc<Mutex<Threads>>);

struct Threads {
    most: usize,
    running: usize,
    playing: VecDeque<Arc<Shared>>,
    others: VecDeque<Arc<Shared>>,
}

impl MediaThreads {
    /// At most `most` of them at once.
    pub fn new(most: usize) -> Self {
        Self(Arc::new(Mutex::new(Threads {
            most,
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
        let started = std::thread::Builder::new()
            .name("Media".into())
            .spawn(move || {
                while let Some(player) = these.next() {
                    player.work();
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
