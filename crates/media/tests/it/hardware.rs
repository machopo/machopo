//! Decoders that behave as those do that another process has for the hardware of
//! a computer. They work on a thread of their own, take a few packets at a time,
//! and answer later. Their pictures aren't in memory, and there are only so many
//! of them. And they may be gone from one moment to the next.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use gfx::Size;
use media::{
    DecodedInfo, Error, NoDecoder, PictureOnGpu, Received, Sent, VideoConfig, VideoDecoder,
    VideoDecoderError, VideoDecoderFactory, VideoFrame, VideoPacket, VideoPixels, Wake,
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
    changed: Condvar,
    /// How many there were at once.
    most: AtomicUsize,
    process: Mutex<Process>,
}

/// The process that they are in.
enum Process {
    Runs,
    /// There may be another, for which these wait.
    IsAway(Vec<Weak<dyn Fn() + Send + Sync>>),
    /// There is no other.
    IsOver,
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
    /// When those are shown that it decoded.
    decoded: Vec<Duration>,
    /// And those that were copied.
    copied: Vec<Duration>,
    /// How often it was reset.
    resets: usize,
    is_finished: bool,
    /// Why it does no more.
    over: Option<VideoDecoderError>,
    is_closed: bool,
}

/// A picture, for those who know what it is: what it was decoded from.
pub(crate) struct Picture {
    pub(crate) data: Box<[u8]>,
    time: Duration,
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
        has_room && has_some && self.over.is_none()
    }

    fn step(&mut self) {
        let mut keeps_back = 0;
        if let Some(packet) = self.packets.pop_front() {
            self.may = self.may.map(|count| count - 1);
            self.decoded.extend(packet.time);
            if packet.is_key {
                // None is shown before one from before that.
                self.done.extend(std::mem::take(&mut self.kept_back));
            }
            // One whose unit has nothing but its head makes no picture.
            let makes_one = packet.data.len() > 5;
            if let Some(time) = packet.time.filter(|_| makes_one) {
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
            changed: Condvar::new(),
            most: AtomicUsize::new(0),
            process: Mutex::new(Process::Runs),
        }
    }

    /// The process that they are in goes, or isn't there yet, and another may come.
    pub(crate) fn goes(&self) {
        *self.process.lock().unwrap() = Process::IsAway(Vec::new());
        self.each(|state| {
            state.over.get_or_insert(VideoDecoderError::Gone);
        });
    }

    /// It goes, and another is there before anybody asks.
    pub(crate) fn is_replaced(&self) {
        self.each(|state| {
            state.over.get_or_insert(VideoDecoderError::Gone);
        });
    }

    /// Another comes.
    pub(crate) fn comes(&self) {
        self.becomes(Process::Runs);
    }

    /// No other comes any more.
    pub(crate) fn never_comes(&self) {
        self.becomes(Process::IsOver);
    }

    fn becomes(&self, process: Process) {
        let before = std::mem::replace(&mut *self.process.lock().unwrap(), process);
        let Process::IsAway(waiting) = before else {
            panic!("nobody waits for one");
        };
        for wake in waiting.iter().filter_map(Weak::upgrade) {
            wake();
        }
    }

    /// How many times a decoder was asked for since the process went.
    pub(crate) fn asked_meanwhile(&self) -> usize {
        match &*self.process.lock().unwrap() {
            Process::IsAway(waiting) => waiting.len(),
            Process::Runs | Process::IsOver => panic!("it has not gone"),
        }
    }

    /// Waits until someone waits for another process.
    pub(crate) fn until_waited_for(&self) {
        let is_waited_for = || match &*self.process.lock().unwrap() {
            Process::IsAway(waiting) => waiting.iter().any(|wake| wake.strong_count() > 0),
            Process::Runs | Process::IsOver => panic!("nobody has to"),
        };
        while !is_waited_for() {
            std::thread::sleep(Duration::from_millis(1));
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

    /// They wait again until they are told to go on.
    pub(crate) fn each_waits(&self) {
        self.each(|state| state.may = Some(0));
    }

    /// Waits until so many were made.
    pub(crate) fn until_made(&self, count: usize) {
        let made = self.made.lock().unwrap();
        drop(
            self.changed
                .wait_while(made, |made| made.len() < count)
                .unwrap(),
        );
    }

    /// When those are shown that they decoded, one after another.
    pub(crate) fn decoded(&self) -> Vec<Duration> {
        let made = self.made.lock().unwrap();
        let decoded = made.iter().map(|shared| shared.lock().decoded.clone());
        decoded.collect::<Vec<_>>().concat()
    }

    /// The same, of each of them, and how large its pictures are.
    pub(crate) fn decoded_by_each(&self) -> Vec<(Size, Vec<Duration>)> {
        let made = self.made.lock().unwrap();
        let each = made.iter();
        each.map(|shared| (shared.config.size, shared.lock().decoded.clone()))
            .collect()
    }

    /// When those are shown whose pixels were copied, one after another.
    pub(crate) fn copied(&self) -> Vec<Duration> {
        let made = self.made.lock().unwrap();
        let copied = made.iter().map(|shared| shared.lock().copied.clone());
        copied.collect::<Vec<_>>().concat()
    }

    /// Waits until the last one has got as many packets as it takes at a time.
    pub(crate) fn until_full(&self) {
        let made = self.made.lock().unwrap();
        let last = made.last().unwrap();
        let has_room = |state: &mut State| state.packets.len() < ON_THE_WAY;
        drop(last.changed.wait_while(last.lock(), has_room).unwrap());
    }

    /// Waits until the last one was reset so many times.
    pub(crate) fn until_reset(&self, times: usize) {
        let made = self.made.lock().unwrap();
        let last = made.last().unwrap();
        let is_before = |state: &mut State| state.resets < times;
        drop(last.changed.wait_while(last.lock(), is_before).unwrap());
    }

    /// All of them are gone.
    pub(crate) fn lose(&self) {
        self.each(|state| state.over = Some(VideoDecoderError::Lost));
    }

    /// How many pictures of all of them others have.
    pub(crate) fn held(&self) -> usize {
        let made = self.made.lock().unwrap();
        made.iter().map(|shared| shared.lock().held).sum()
    }

    /// Waits until others have so many.
    pub(crate) fn until_held(&self, count: usize) {
        while self.held() < count {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// How many were made.
    pub(crate) fn made(&self) -> usize {
        self.made.lock().unwrap().len()
    }

    /// How many there were at once.
    pub(crate) fn most(&self) -> usize {
        self.most.load(Ordering::Relaxed)
    }

    /// How many there are.
    pub(crate) fn count(&self) -> usize {
        let made = self.made.lock().unwrap();
        made.iter()
            .filter(|shared| !shared.lock().is_closed)
            .count()
    }

    /// Waits until there is none, though others have so many of their pictures.
    pub(crate) fn until_gone(&self, held: usize) {
        while self.count() > 0 || self.held() != held {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Waits until nobody has any of them, or of their pictures.
    pub(crate) fn until_closed(&self) {
        for shared in &*self.made.lock().unwrap() {
            let state = shared.lock();
            let is_used = |state: &mut State| !state.is_closed || state.held > 0;
            drop(shared.changed.wait_while(state, is_used).unwrap());
        }
    }
}

impl VideoDecoderFactory for Hardware {
    fn can_decode(&self, _: &VideoConfig) -> bool {
        let is_over = matches!(*self.process.lock().unwrap(), Process::IsOver);
        matches!(self.kind, Kind::Works | Kind::Waits) && !is_over
    }

    fn create(&self, config: &VideoConfig, wake: Wake) -> Result<Box<dyn VideoDecoder>, NoDecoder> {
        if self.kind == Kind::Missing {
            return Err(NoDecoder::Never(Error::NotSupported));
        }
        match &mut *self.process.lock().unwrap() {
            Process::Runs => {}
            Process::IsAway(waiting) => {
                waiting.push(Arc::downgrade(&wake));
                return Err(NoDecoder::Yet);
            }
            Process::IsOver => return Err(NoDecoder::Never(Error::NotSupported)),
        }
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                may: (self.kind == Kind::Waits).then_some(0),
                over: (self.kind == Kind::Broken).then_some(VideoDecoderError::Lost),
                ..State::default()
            }),
            changed: Condvar::new(),
            config: config.clone(),
            wake,
        });
        self.made.lock().unwrap().push(shared.clone());
        self.most.fetch_max(self.count(), Ordering::Relaxed);
        self.changed.notify_all();
        let its = shared.clone();
        let thread = Some(std::thread::spawn(move || its.work()));
        Ok(Box::new(Decoder { shared, thread }))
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
        if let Some(over) = state.over {
            return Err(over);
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
        if let Some(over) = state.over {
            return Err(over);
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
            let pixels = VideoPixels::OnGpu(Arc::new(Picture { data, time, shared }));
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
            state.resets += 1;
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

/// What it was decoded from isn't its pixels: those are all of one gray ([`gray_of`]).
impl PictureOnGpu for Picture {
    fn copy(&self) -> Option<Box<[u8]>> {
        self.shared.change(|state| state.copied.push(self.time));
        let Size { width, height } = self.shared.config.size;
        let colors = 2 * width.div_ceil(2) * height.div_ceil(2);
        let mut samples = vec![gray_of(self.time); (width * height) as usize];
        samples.resize(samples.len() + colors as usize, 128);
        Some(samples.into())
    }
}

/// How bright the picture is that is shown at `time`, from 16, which is black, on.
pub(crate) fn gray_of(time: Duration) -> u8 {
    16 + (time.as_millis() / 10 % 200) as u8
}

impl Drop for Picture {
    fn drop(&mut self) {
        self.shared.change(|state| state.held -= 1);
    }
}
