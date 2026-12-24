//! Decoders that behave as those do that another process has for the hardware of
//! a computer. They work on a thread of their own, take a few packets at a time,
//! and answer later. Their pictures aren't in memory, and there are only so many
//! of them. And they may be gone from one moment to the next.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use media::{
    DecodedInfo, Received, Sent, VideoConfig, VideoDecoder, VideoDecoderError, VideoDecoderFactory,
    VideoFrame, VideoPacket, VideoPixels, Wake,
};

/// How many packets are on their way to one at the most.
pub(crate) const ON_THE_WAY: usize = 4;
/// How many of its pictures others may have.
pub(crate) const HELD: usize = 8;
/// How many pictures it keeps back for others to be shown before them.
const REORDERED: usize = 2;

/// What makes them, and what a test tells them.
pub(crate) struct Hardware {
    kind: Kind,
    /// Those that were made.
    made: Mutex<Vec<Arc<Shared>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// It decodes what it is sent.
    Works,
    /// The same, but only when it is told to go on.
    Waits,
    /// It is gone before it does anything.
    Broken,
    /// There is none for any track.
    Missing,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    config: VideoConfig,
    wake: Wake,
}

#[derive(Default)]
struct State {
    /// Those it was sent, up to the one that it is at.
    packets: VecDeque<VideoPacket>,
    /// Pictures that others may be shown before.
    kept_back: BTreeMap<Duration, Box<[u8]>>,
    done: VecDeque<(Duration, Box<[u8]>)>,
    /// How many of its pictures others have.
    held: usize,
    /// How many packets it may still decode; none if as many as there are.
    may: Option<usize>,
    is_finished: bool,
    is_lost: bool,
    is_closed: bool,
}

/// A picture, for those who know what it is: what it was decoded from.
pub(crate) struct Picture {
    pub(crate) data: Box<[u8]>,
    shared: Arc<Shared>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Changes it, and tells its thread.
    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.lock());
        self.changed.notify_all();
    }

    fn work(&self) {
        let mut state = self.lock();
        while !state.is_closed {
            if !state.has_work() {
                state = self.changed.wait(state).unwrap();
                continue;
            }
            state.step();
            // With everything locked, as others may do.
            (self.wake)();
        }
    }
}

impl State {
    fn has_work(&self) -> bool {
        let has_room = self.held + self.done.len() < HELD;
        let has_some = self.packets.front().is_some_and(|_| self.may != Some(0))
            || self.packets.is_empty() && self.is_finished && !self.kept_back.is_empty();
        has_room && has_some && !self.is_lost
    }

    fn step(&mut self) {
        let mut keeps_back = 0;
        if let Some(packet) = self.packets.pop_front() {
            self.may = self.may.map(|count| count - 1);
            if let Some(time) = packet.time {
                self.kept_back.insert(time, packet.data);
            }
            keeps_back = REORDERED;
        }
        if self.kept_back.len() > keeps_back {
            self.done.extend(self.kept_back.pop_first());
        }
    }
}

impl Hardware {
    pub(crate) fn new(kind: Kind) -> Self {
        Self {
            kind,
            made: Mutex::default(),
        }
    }

    fn each(&self, change: impl Fn(&mut State)) {
        for shared in &*self.made.lock().unwrap() {
            shared.change(&change);
            (shared.wake)();
        }
    }

    /// They decode `count` packets more, and wait then.
    pub(crate) fn go_on(&self, count: usize) {
        self.each(|state| state.may = state.may.map(|may| may + count));
    }

    /// All of them are gone.
    pub(crate) fn lose(&self) {
        self.each(|state| state.is_lost = true);
    }

    /// How many pictures of all of them others have.
    pub(crate) fn held(&self) -> usize {
        let made = self.made.lock().unwrap();
        made.iter().map(|shared| shared.lock().held).sum()
    }
}

impl VideoDecoderFactory for Hardware {
    fn create(&self, config: &VideoConfig, wake: Wake) -> Option<Box<dyn VideoDecoder>> {
        if self.kind == Kind::Missing {
            return None;
        }
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                may: (self.kind == Kind::Waits).then_some(0),
                is_lost: self.kind == Kind::Broken,
                ..State::default()
            }),
            changed: Condvar::new(),
            config: config.clone(),
            wake,
        });
        self.made.lock().unwrap().push(shared.clone());
        let its = shared.clone();
        let thread = Some(std::thread::spawn(move || its.work()));
        Some(Box::new(Decoder { shared, thread }))
    }
}

struct Decoder {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl VideoDecoder for Decoder {
    fn send(&mut self, packet: &VideoPacket) -> Result<Sent, VideoDecoderError> {
        let mut state = self.shared.lock();
        assert!(!state.is_finished, "a packet after the last");
        if state.is_lost {
            return Err(VideoDecoderError::Lost);
        }
        if state.packets.len() == ON_THE_WAY {
            return Ok(Sent::Full);
        }
        state.packets.push_back(packet.clone());
        self.shared.changed.notify_all();
        Ok(Sent::Taken)
    }

    fn receive(&mut self) -> Result<Received, VideoDecoderError> {
        let mut state = self.shared.lock();
        if state.is_lost {
            return Err(VideoDecoderError::Lost);
        }
        if let Some((time, data)) = state.done.pop_front() {
            state.held += 1;
            let config = &self.shared.config;
            let info = DecodedInfo {
                size: config.size,
                pixel_aspect: None,
                matrix: 2,
                is_full_range: false,
            };
            let shared = self.shared.clone();
            let pixels = VideoPixels::OnGpu(Box::new(Picture { data, shared }));
            let frame = VideoFrame::new(config, time, &info, pixels);
            return Ok(Received::Picture(frame));
        }
        let has_more = state.is_finished && !state.kept_back.is_empty();
        Ok(if state.packets.is_empty() && !has_more {
            Received::NeedsPacket
        } else {
            Received::Working
        })
    }

    fn finish(&mut self) {
        self.shared.change(|state| state.is_finished = true);
    }

    fn reset(&mut self) {
        self.shared.change(|state| {
            state.packets.clear();
            state.kept_back.clear();
            state.done.clear();
            state.is_finished = false;
        });
    }

    fn most_held(&self) -> usize {
        HELD
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.shared.change(|state| state.is_closed = true);
        self.thread.take().unwrap().join().unwrap();
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        self.shared.change(|state| state.held -= 1);
    }
}
