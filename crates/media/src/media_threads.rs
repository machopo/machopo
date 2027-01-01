//! The threads that read and decode.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use base::memory::{self, Part};
use ipc::TimeTicks;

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
pub(crate) struct Pool(Arc<Shares>);

/// What those threads share.
struct Shares {
    threads: Mutex<Threads>,
    /// What the one hears that waits.
    changed: Condvar,
}

struct Threads {
    name: &'static str,
    most: usize,
    /// What one does for a player.
    work: fn(Arc<Shared>),
    running: usize,
    playing: VecDeque<Arc<Shared>>,
    others: VecDeque<Arc<Shared>>,
    /// Those that have nothing to do before then.
    later: Vec<(TimeTicks, Arc<Shared>)>,
    /// One of the threads waits for those.
    one_waits: bool,
}

impl Threads {
    /// The player that is to have a thread at `now`, if there is one.
    fn next(&mut self, now: TimeTicks) -> Option<Arc<Shared>> {
        let player = self.playing.pop_front();
        player.or_else(|| self.others.pop_front()).or_else(|| {
            let at = self.later.iter().position(|(at, _)| *at <= now)?;
            Some(self.later.swap_remove(at).1)
        })
    }

    fn forget_later(&mut self, player: &Arc<Shared>) {
        self.later.retain(|(_, other)| !Arc::ptr_eq(other, player));
    }
}

impl Pool {
    fn new(name: &'static str, most: usize, work: fn(Arc<Shared>)) -> Self {
        let threads = Threads {
            name,
            most,
            work,
            running: 0,
            playing: VecDeque::new(),
            others: VecDeque::new(),
            later: Vec::new(),
            one_waits: false,
        };
        Self(Arc::new(Shares {
            threads: Mutex::new(threads),
            changed: Condvar::new(),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, Threads> {
        let threads = self.0.threads.lock();
        threads.unwrap_or_else(PoisonError::into_inner)
    }

    /// Has `player` work, on a thread of its own, as soon as there is one.
    pub(crate) fn start(&self, player: Arc<Shared>, playing: bool) {
        let mut threads = self.lock();
        threads.forget_later(&player);
        if playing {
            threads.playing.push_back(player);
        } else {
            threads.others.push_back(player);
        }
        self.start_thread(&mut threads);
    }

    /// One more, or if there are as many as there may be the one that waits is to
    /// look again.
    fn start_thread(&self, threads: &mut Threads) {
        if threads.running >= threads.most {
            self.0.changed.notify_one();
            return;
        }
        let these = self.clone();
        let work = threads.work;
        let started = std::thread::Builder::new()
            .name(threads.name.into())
            .spawn(move || {
                let _part = memory::part(Part::Media);
                while let Some(player) = these.next() {
                    work(player);
                }
            });
        match started {
            Ok(_) => threads.running = threads.running.saturating_add(1),
            Err(error) => {
                // It gets one of those there are, or the next.
                tracing::warn!(%error, "no thread to play a file");
                self.0.changed.notify_one();
            }
        }
    }

    /// Has `player`, which has nothing to do for now, work `at` a time, if it isn't
    /// started before that.
    pub(crate) fn start_later(&self, player: Arc<Shared>, at: TimeTicks) {
        let mut threads = self.lock();
        threads.forget_later(&player);
        threads.later.push((at, player));
        if threads.one_waits {
            // That may be sooner than what it waits for.
            self.0.changed.notify_one();
        } else {
            self.start_thread(&mut threads);
        }
    }

    /// The next player to work, for a thread that has nothing to do. If there
    /// is none the thread ends, but for one if there are some later: many players
    /// may have something to do then, and one thread is enough to wait.
    fn next(&self) -> Option<Arc<Shared>> {
        let mut threads = self.lock();
        loop {
            let now = TimeTicks::now();
            if let Some(player) = threads.next(now) {
                return Some(player);
            }
            let first = threads.later.iter().map(|(at, _)| *at).min();
            let Some(first) = first.filter(|_| !threads.one_waits) else {
                threads.running = threads.running.saturating_sub(1);
                return None;
            };
            threads.one_waits = true;
            let most = first.saturating_since(now);
            let waited = self.0.changed.wait_timeout(threads, most);
            (threads, _) = waited.unwrap_or_else(PoisonError::into_inner);
            threads.one_waits = false;
        }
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::player::tests::any;

    #[test]
    fn those_that_wait_have_their_turn_when_it_is_time() {
        let pool = MediaThreads::new(0).pictures;
        let now = TimeTicks::now();
        let at = |seconds| now.checked_add(Duration::from_secs(seconds)).unwrap();
        let is_next = |seconds, player: Option<&Arc<Shared>>| {
            let next = pool.lock().next(at(seconds));
            next.as_ref().map(Arc::as_ptr) == player.map(Arc::as_ptr)
        };
        let [one, two, three] = [(); 3].map(|()| any());
        pool.start_later(Arc::clone(&one), at(2));
        pool.start_later(Arc::clone(&two), at(4));
        assert!(is_next(1, None));
        // Another time takes the place of the one before.
        pool.start_later(Arc::clone(&one), at(3));
        assert!(is_next(2, None));
        assert!(is_next(3, Some(&one)));
        assert!(is_next(3, None));
        // Those that don't wait go first, and don't wait any more if they did.
        pool.start_later(Arc::clone(&three), at(1));
        pool.start(Arc::clone(&three), false);
        assert!(is_next(4, Some(&three)));
        assert!(is_next(4, Some(&two)));
        assert!(is_next(4, None));
    }
}
