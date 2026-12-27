//! A way out for pictures that says what it was told.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use ipc::TimeTicks;
use media::{
    VideoDecoderFactory, VideoEvent, VideoFrame, VideoOutput, VideoSink, VideoSinkFactory,
    VideoSource,
};

/// A picture, and from when on it is seen.
pub(crate) type Shown = (Arc<VideoFrame>, TimeTicks);

/// Longer than anything takes: what doesn't come until then never does.
const LONG: Duration = Duration::from_secs(60);

/// All sinks there are, one after another.
#[derive(Default)]
pub(crate) struct Screen {
    state: Mutex<State>,
    changed: Condvar,
    /// There are none to be had.
    pub(crate) none: AtomicBool,
}

#[derive(Default)]
struct State {
    /// What it was told last: the one that is seen, and those that follow.
    pictures: VecDeque<Shown>,
    /// How often it was told something.
    tells: usize,
    /// When all are of the file that were seen until now, one after another.
    seen: Vec<Duration>,
    source: Option<Arc<dyn VideoSource>>,
    is_closed: bool,
}

impl State {
    /// Goes on to the one that is seen by now.
    fn look(&mut self) {
        let now = TimeTicks::now();
        while self.pictures.get(1).is_some_and(|(_, at)| *at <= now) {
            self.pictures.pop_front();
            self.sees();
        }
    }

    fn sees(&mut self) {
        let first = self.pictures.front().map(|(one, _)| one.time);
        if first.is_some() && first != self.seen.last().copied() {
            self.seen.extend(first);
        }
    }
}

struct Sink(Arc<Screen>);

/// To make sinks of, which keep it.
struct Sinks(Arc<Screen>);

impl VideoSinkFactory for Sinks {
    fn create(&self, source: Arc<dyn VideoSource>) -> Option<Box<dyn VideoSink>> {
        if self.0.none.load(Ordering::Relaxed) {
            return None;
        }
        // It is watched from the start, whatever else a test does.
        source.event(VideoEvent::Visible(true));
        self.0.change(|state| state.source = Some(source));
        Some(Box::new(Sink(self.0.clone())))
    }
}

impl VideoSink for Sink {
    fn show(&mut self, pictures: &[Shown]) {
        let now = TimeTicks::now();
        let mut last = None;
        for (at, (picture, since)) in pictures.iter().enumerate() {
            assert!(at > 0 || *since <= now, "the first is seen by now");
            assert!(last < Some(picture.time), "one after another");
            last = Some(picture.time);
        }
        self.0.change(|state| {
            state.tells += 1;
            state.look();
            if pictures.is_empty() {
                // The one that is seen stays.
                state.pictures.truncate(1);
            } else {
                state.pictures = pictures.iter().cloned().collect();
                state.sees();
            }
        });
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        self.0.change(|state| {
            state.is_closed = true;
            state.pictures.clear();
            state.source = None;
        });
    }
}

impl Screen {
    pub(crate) fn new() -> Arc<Self> {
        Arc::default()
    }

    /// What a player is given to have its pictures decoded by one of `decoders`, or by
    /// `own`, and seen here.
    pub(crate) fn output(
        self: &Arc<Self>,
        decoders: Vec<Arc<dyn VideoDecoderFactory>>,
        own: Arc<dyn VideoDecoderFactory>,
    ) -> VideoOutput {
        VideoOutput {
            sinks: Arc::new(Sinks(self.clone())),
            decoders,
            own,
        }
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state.lock().unwrap());
        self.changed.notify_all();
    }

    /// Waits until `is` so, as it is told or as time goes on.
    fn wait(&self, what: &str, is: impl Fn(&State) -> bool) {
        let until = Instant::now() + LONG;
        let mut state = self.lock();
        while !is(&state) {
            if Instant::now() > until {
                let told = times(&state.pictures);
                drop(state);
                panic!("{what}: it was told {told:?}");
            }
            let waited = self.changed.wait_timeout(state, Duration::from_millis(1));
            (state, _) = waited.unwrap();
            state.look();
        }
    }

    /// What it is by now.
    fn lock(&self) -> MutexGuard<'_, State> {
        let mut state = self.state.lock().unwrap();
        state.look();
        state
    }

    /// Waits until what it is told `is` something.
    pub(crate) fn until(&self, is: impl Fn(&[Shown]) -> bool) {
        let of = |state: &State| is(&state.pictures.iter().cloned().collect::<Vec<_>>());
        self.wait("something else", of);
    }

    /// Waits until the picture of `time` is seen, and returns it.
    pub(crate) fn until_seen(&self, time: Duration) -> Arc<VideoFrame> {
        let is_seen = |state: &State| {
            let first = state.pictures.front();
            first.is_some_and(|(one, _)| one.time == time)
        };
        self.wait(&format!("{time:?}"), is_seen);
        self.pictures()[0].0.clone()
    }

    /// Waits until the picture of `seen` is, and those of `next` are to follow, each
    /// at its time.
    pub(crate) fn until_told(&self, seen: Duration, next: &[(Duration, TimeTicks)]) {
        let is = |state: &State| {
            let mut told = times(&state.pictures).into_iter();
            let is_seen = told.next().is_some_and(|(time, _)| time == seen);
            is_seen
                && told.len() == next.len()
                && told.zip(next).all(|(told, next)| near(&told, next))
        };
        self.wait(&format!("{seen:?}, {next:?}"), is);
    }

    /// Waits until nothing is seen any more.
    pub(crate) fn until_closed(&self) {
        self.wait("closed", |state| state.is_closed);
    }

    /// What it was told last.
    pub(crate) fn pictures(&self) -> Vec<Shown> {
        self.lock().pictures.iter().cloned().collect()
    }

    /// How often it was told something.
    pub(crate) fn tells(&self) -> usize {
        self.lock().tells
    }

    /// Which were seen until now, one after another.
    pub(crate) fn seen(&self) -> Vec<Duration> {
        self.lock().seen.clone()
    }

    /// Whether there is a sink.
    pub(crate) fn is_open(&self) -> bool {
        self.lock().source.is_some()
    }

    /// It has none of them any more.
    pub(crate) fn lose(&self) {
        self.state.lock().unwrap().pictures.clear();
        self.tell(VideoEvent::Lost);
    }

    /// Somebody sees it, or nobody any more.
    pub(crate) fn is_seen(&self, is_seen: bool) {
        self.tell(VideoEvent::Visible(is_seen));
    }

    /// It has shown the one with this number.
    pub(crate) fn has_shown(&self, number: u32) {
        self.tell(VideoEvent::Shown(number));
    }

    fn tell(&self, event: VideoEvent) {
        let source = self.state.lock().unwrap().source.clone();
        source.unwrap().event(event);
    }
}

/// Which each is, and when it is seen.
fn times(pictures: &VecDeque<Shown>) -> Vec<(Duration, TimeTicks)> {
    pictures.iter().map(|(one, at)| (one.time, *at)).collect()
}

/// It isn't told again if it is off by less.
fn near(one: &(Duration, TimeTicks), other: &(Duration, TimeTicks)) -> bool {
    let off = one
        .1
        .saturating_since(other.1)
        .max(other.1.saturating_since(one.1));
    one.0 == other.0 && off < Duration::from_millis(1)
}
