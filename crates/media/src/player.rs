//! Plays a file (Chromium's `media::PipelineImpl` and `AudioRendererImpl`).
//!
//! Three threads meet in a player: the page's, which has it play and asks where
//! it is; its `Media` thread ([`MediaThreads`]), which reads and decodes ahead,
//! and ends when that is enough for now; and the sound's, which takes what is
//! decoded and says when it is heard. What they share is behind one lock, which
//! none of them keeps while it waits for anything.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base::numerics::{clamp_ceil, clamp_floor};
use ipc::TimeTicks;
use protocol::audio::{AudioFormat, StopReason};

use crate::audio_clock::{AudioClock, AudioTimeline, duration_of, frames};
use crate::audio_renderer_algorithm::AudioRendererAlgorithm;
use crate::audio_sink::{AudioEvent, AudioSink, AudioSinkFactory, AudioSource, Rendered};
use crate::decoded_audio::DecodedAudio;
use crate::demuxer::{Sought, Tracks};
use crate::file_cache::BLOCK;
use crate::track_reader::{Read, Track, TrackReader};
use crate::{DataSource, Error, MediaThreads};

/// How much sound there has to be for it to start, and to go on after there was
/// none: with less it would soon break off again. (Chromium's
/// `AudioRendererAlgorithm` starts with as much.) As long as it is heard, as
/// all of these: at twice the speed that is twice as much of the track.
const START: Duration = Duration::from_millis(200);

/// How much is decoded ahead: for one that may play soon, and for one that
/// plays. The thread starts again when half of that is left, so that there is
/// time for it to.
const AHEAD_PAUSED: Duration = Duration::from_millis(500);
const AHEAD_PLAYING: Duration = Duration::from_secs(2);

/// How many times as much of the track that takes at most, for one that plays
/// that much faster or more: up to 16 times is a lot to keep. (Chromium's keeps
/// no more than at its own speed.)
const MOST_AHEAD: f64 = 4.0;

/// The least that is played round after round without a gap: each one takes a
/// seek.
const SHORTEST_ROUND: Duration = Duration::from_millis(10);

/// How much of a file is read before it plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preload {
    /// What it is, and its first sound.
    Metadata,
    /// So much that it can start at once.
    Auto,
}

/// How much of a file is there, from where it is on (HTML's `readyState`, from
/// `HAVE_METADATA` to `HAVE_ENOUGH_DATA`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Ready {
    Metadata,
    Current,
    Future,
    Enough,
}

/// What becomes of a player.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlayerEvent {
    /// The first: how many seconds the file has, as far as it says or can be
    /// guessed.
    Metadata { duration: Option<f64> },
    /// It has this many, as has turned out.
    Duration(f64),
    /// More is there than was, or it has run out while it played (`Current`).
    /// Where it is sent there is none of it (`Metadata`), which isn't told: the
    /// first of these after that says that it is there, or at the end.
    Ready(Ready),
    /// It goes on from its start by itself ([`Player::set_loop`]), whose first
    /// sound has come out at `at`, a little later than now. If nothing comes in
    /// between, that is: [`Player::rounds`] says then whether it has, and if it
    /// hasn't, this is told again.
    StartsAgain { at: TimeTicks },
    /// The last of it has come out at `at`, which may be a little later than
    /// now.
    Ended { at: TimeTicks },
    /// Nothing comes after it.
    Error(Error),
}

/// Who has a file played.
pub trait PlayerClient: Send + Sync {
    /// Called on any thread, in the order in which things happen, with the
    /// player's lock held: not to call the player back. It happened after
    /// `seeks` calls of [`Player::seek`]: if there have been more by now, how
    /// much is there and that it ended are of where it was before.
    fn event(&self, seeks: u32, event: PlayerEvent);
}

/// A file that plays, or is to. It ends as it is dropped.
pub struct Player(Arc<Shared>);

impl Player {
    /// Of the file `source` has, paused, at full volume.
    pub fn new(
        source: Arc<dyn DataSource>,
        sinks: Arc<dyn AudioSinkFactory>,
        threads: &MediaThreads,
        preload: Preload,
        client: Box<dyn PlayerClient>,
    ) -> Self {
        let state = State {
            reader: Some(TrackReader::New(Arc::clone(&source))),
            seeks: 0,
            elsewhere: false,
            about: false,
            measured: false,
            looping: false,
            round: 0,
            turns: VecDeque::new(),
            rounds: 0,
            working: false,
            closed: false,
            failed: false,
            preload,
            playing: false,
            volume: 1.0,
            track: None,
            decoded: DecodedAudio::new(1),
            algorithm: AudioRendererAlgorithm::new(AudioFormat {
                sample_rate: 1,
                channels: 1,
            }),
            timeline: AudioTimeline::default(),
            end: None,
            reach: 0,
            places: VecDeque::new(),
            sink: None,
            sinks: 0,
            silent: false,
            clock: None,
            heard: 0.0,
            over: None,
            hold: true,
            waited_for: false,
            ready: Ready::Metadata,
        };
        let shared = Arc::new(Shared {
            source,
            sinks,
            client,
            threads: threads.clone(),
            state: Mutex::new(state),
            sought: Condvar::new(),
        });
        shared.start(&mut shared.lock());
        Self(shared)
    }

    pub fn set_preload(&self, preload: Preload) {
        let mut state = self.0.lock();
        state.preload = preload;
        self.0.start(&mut state);
    }

    /// Plays from where it is, as soon as it can.
    pub fn play(&self) {
        let mut state = self.0.lock();
        if state.playing || state.failed || state.over.is_some() {
            return;
        }
        state.playing = true;
        match &state.sink {
            // It was paused a moment ago, and its sound is about to stop.
            Some(sink) => {
                if !sink.sink.play() {
                    state.be_silent(TimeTicks::now());
                }
            }
            None => self.0.open_sink(&mut state),
        }
        self.0.settle(&mut state);
        self.0.threads.hurry(&self.0);
        self.0.start(&mut state);
    }

    pub fn pause(&self) {
        let mut state = self.0.lock();
        if !state.playing {
            return;
        }
        state.heard = self.0.position(&mut state, TimeTicks::now());
        state.playing = false;
        let sounds = state.clock.is_some_and(|clock| clock.until.is_none());
        match &state.sink {
            // It says how far the sound got.
            Some(sink) if sounds && !state.silent => sink.sink.pause(),
            _ => {
                let from = clamp_floor(state.heard);
                state.close_sink(from);
            }
        }
    }

    /// At `rate` times its speed from now on, above 0: with its pitch kept, or
    /// as a tape that runs so much faster. What has been given to its sink by
    /// now is still heard as it was.
    pub fn set_playback_rate(&self, rate: f64, preserves_pitch: bool) {
        let kernel = (!preserves_pitch).then(|| {
            // It takes a while, and only the page changes it.
            let current = self.0.lock().algorithm.kernel();
            AudioRendererAlgorithm::kernel_for(current, rate)
        });
        let mut state = self.0.lock();
        self.0.keep_time(&mut state, TimeTicks::now());
        state.algorithm.set_speed(rate, kernel);
        if state.silent {
            // From where it is by now; and its thread sleeps for as long as it
            // would have taken.
            state.clock = None;
            self.0.sought.notify_all();
        }
        self.0.settle(&mut state);
        self.0.start(&mut state);
        drop(self.0.answer(state));
    }

    /// Goes on from `to`, in seconds, or from the end if that is before it.
    /// Before it is known what the file has, and after an error, it stays where
    /// it is. Returns how many times this was called.
    pub fn seek(&self, to: f64) -> u32 {
        let mut state = self.0.lock();
        let Some(track) = state.track.filter(|_| !state.failed) else {
            return state.seeks;
        };
        let end = track.frames.map_or(f64::INFINITY, frames);
        let to = (to * f64::from(state.rate())).max(0.0).min(end);
        let from = clamp_floor(to);
        state.seeks = state.seeks.wrapping_add(1);
        state.elsewhere = true;
        // It may wait for what was to come next.
        self.0.source.interrupt(true);
        state.decoded.restart(from);
        (state.round, state.rounds) = (0, 0);
        state.turns.clear();
        state.end = None;
        state.over = None;
        state.clock = None;
        state.heard = to;
        state.hold = true;
        state.ready = Ready::Metadata;
        if state.playing {
            state.algorithm.restart(from);
            if state.sink.is_some() {
                state.flush();
            } else {
                self.0.open_sink(&mut state);
            }
        } else {
            state.close_sink(from);
        }
        self.0.start(&mut state);
        self.0.sought.notify_all();
        state.seeks
    }

    /// From where on it can be sent anywhere, and how far it has come, in
    /// seconds; none before it is known what the file has, after an error, and
    /// if it can't be sent anywhere.
    pub fn reach(&self) -> Option<(f64, f64)> {
        let state = self.0.lock();
        state.track.filter(|_| !state.failed)?;
        let from = state.back_to(&*self.0.source)?;
        let in_seconds = |at| seconds(frames(at), state.rate());
        Some((in_seconds(from), in_seconds(state.reach)))
    }

    /// More of the file has come. Of one that nobody knew the length of, that
    /// may be all, and it may show then how long it is.
    pub fn loaded(&self) {
        let mut state = self.0.lock();
        if state.is_to_measure(&*self.0.source) {
            self.0.wake(&mut state);
        }
    }

    /// Whether it goes on from its start when it comes to its end, with nothing
    /// in between, as if that were what follows: it doesn't if the start isn't
    /// to be had again, or if it is too short, and ends.
    pub fn set_loop(&self, looping: bool) {
        let mut state = self.0.lock();
        state.looping = looping;
        self.0.position(&mut state, TimeTicks::now());
        if looping {
            // Its sink may have been told so by now: it ends then.
            if let Some(end) = state.end.take() {
                self.0.is_decoded_to(&mut state, end);
                self.0.start(&mut state);
            }
            return;
        }
        let Some(turn) = state.turns.front().copied() else {
            return;
        };
        // What it was to go on with is of no use, nor what is read by now.
        state.turns.clear();
        state.decoded.forget_from(turn);
        state.end = Some(turn);
        state.elsewhere = true;
        self.0.source.interrupt(true);
        if state.algorithm.position() > frames(turn) {
            let from = clamp_floor(state.heard);
            if state.playing {
                state.algorithm.restart(from);
                state.flush();
            } else {
                state.close_sink(from);
            }
        }
        self.0.settle(&mut state);
        drop(self.0.answer(state));
    }

    /// How many times it has started again by `now`, since it was last sent
    /// elsewhere.
    pub fn rounds(&self, now: TimeTicks) -> u32 {
        let mut state = self.0.lock();
        self.0.position(&mut state, now);
        state.rounds
    }

    /// Between 0 and 1.
    pub fn set_volume(&self, volume: f32) {
        let mut state = self.0.lock();
        state.volume = volume;
        if let Some(sink) = &state.sink {
            sink.sink.set_volume(volume);
        }
    }

    /// Where it is at `now`, in seconds: what is heard then.
    pub fn position(&self, now: TimeTicks) -> f64 {
        let mut state = self.0.lock();
        self.0.keep_time(&mut state, now);
        let position = self.0.position(&mut state, now) - frames(state.round);
        // By a guess it is not exactly known where it is, but that it isn't
        // after the end.
        let end = state.track.and_then(|track| track.frames).map(frames);
        let known = state.about || state.end.is_some() || !state.turns.is_empty();
        let position = match end.filter(|_| known) {
            Some(end) if state.over.is_some_and(|at| now >= at) => end,
            Some(end) => position.min(end),
            None => position,
        };
        seconds(position, state.rate())
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.closed = true;
        // What it has for a source is this player.
        state.sink = None;
        drop(state);
        self.0.source.abort();
        self.0.threads.forget(&self.0);
    }
}

/// What a player's threads have of it.
// An `Arc`, as none of them outlives the others for sure: the `Media` thread
// may be in the middle of a read as the page drops the player.
pub(crate) struct Shared {
    source: Arc<dyn DataSource>,
    sinks: Arc<dyn AudioSinkFactory>,
    client: Box<dyn PlayerClient>,
    threads: MediaThreads,
    state: Mutex<State>,
    /// It was sent elsewhere.
    sought: Condvar,
}

/// A moment is a frame of the track. One that starts again counts on: they are
/// those of its first round since it was last sent elsewhere, and then those of
/// the next.
struct State {
    /// None while the `Media` thread has it.
    reader: Option<TrackReader>,
    /// How many times it was sent elsewhere.
    seeks: u32,
    /// The reader has yet to go there, whatever it reads until then.
    elsewhere: bool,
    /// The file doesn't say where it is by now: about there.
    about: bool,
    /// It was looked at again for how long it is, as all of it was there.
    measured: bool,
    /// It is to go on from its start at its end.
    looping: bool,
    /// The moment with which the round began that is heard.
    round: u64,
    /// And those after it, as far as they are decoded.
    turns: VecDeque<u64>,
    /// How many there have been.
    rounds: u32,
    /// It has a `Media` thread, or waits for one.
    working: bool,
    closed: bool,
    failed: bool,
    preload: Preload,
    /// The page has it play.
    playing: bool,
    volume: f32,

    track: Option<Track>,
    /// From what is heard on: what has been given to the sink too, as it may
    /// stop before that.
    decoded: DecodedAudio,
    /// The track's end, once it is decoded.
    end: Option<u64>,
    /// The track's last frame that ever was.
    reach: u64,
    /// Frames, and the bytes of the file where they are: a block of it apart,
    /// for as long as they are there. For a file whose length isn't known.
    places: VecDeque<(u64, u64)>,
    /// Makes what the sink is given of that, and has the next frame to give.
    algorithm: AudioRendererAlgorithm,
    /// What the sink's frames are of the track, since its last flush, or what
    /// they would be.
    timeline: AudioTimeline,

    /// While it plays, and as its sound stops after that.
    sink: Option<Sink>,
    /// How many there have been: one that is closed may still ask, or tell.
    sinks: u64,
    /// It plays, but nobody hears it: it goes on by the system's clock.
    silent: bool,
    /// Since its sound comes out, or would.
    clock: Option<AudioClock>,
    /// The furthest that was heard.
    heard: f64,
    /// All of it has been heard, at this time.
    over: Option<TimeTicks>,

    /// Its sound waits until there is more of it.
    hold: bool,
    /// The sink asked for sound that wasn't there.
    waited_for: bool,
    ready: Ready,
}

struct Sink {
    sink: Arc<dyn AudioSink>,
    /// Its frames are counted since so many flushes.
    flushes: u32,
}

/// What a `Media` thread does next.
enum Next {
    Read,
    /// How long it is may show by now.
    Measure,
    Sleep(Duration),
    /// There is nothing to do for now.
    Rest,
}

impl State {
    fn rate(&self) -> u32 {
        self.track.map_or(1, |track| track.format.sample_rate)
    }

    /// How many frames `duration` has.
    fn frames_in(&self, duration: Duration) -> u64 {
        clamp_floor(duration.as_secs_f64() * f64::from(self.rate()))
    }

    /// How many it takes to be heard for `duration`; slower than its own speed
    /// as many as at that, as some are looked at that are heard later.
    fn frames_for(&self, duration: Duration) -> u64 {
        let speed = self.algorithm.playback_rate().clamp(1.0, MOST_AHEAD);
        clamp_floor(duration.as_secs_f64() * f64::from(self.rate()) * speed)
    }

    /// The next frame to give to the sink.
    fn given(&self) -> u64 {
        clamp_floor(self.algorithm.position())
    }

    /// How many frames are decoded and not given.
    fn ahead(&self) -> u64 {
        self.decoded.end().saturating_sub(self.given())
    }

    /// How many of them there are to be.
    fn enough(&self) -> u64 {
        match self.preload {
            _ if self.playing => self.frames_for(AHEAD_PLAYING),
            Preload::Auto => self.frames_for(AHEAD_PAUSED),
            Preload::Metadata => 1,
        }
    }

    /// How many bytes of its file it plays in a second, on the average, if it
    /// plays or is to be able to at once: one that may never play has the least
    /// of it downloaded.
    fn byte_rate(&self, source: &dyn DataSource) -> Option<u64> {
        let is_to_play = self.playing || self.preload == Preload::Auto;
        let count = self.track.filter(|_| is_to_play)?.frames?;
        let bytes_a_frame = source.byte_len()? as f64 / frames(count);
        let speed = self.algorithm.playback_rate().max(1.0);
        Some(clamp_ceil(bytes_a_frame * f64::from(self.rate()) * speed))
    }

    fn position(&mut self, now: TimeTicks) -> f64 {
        if let Some(end) = self.end.filter(|_| self.over.is_some_and(|at| now >= at)) {
            self.heard = frames(end);
        } else if let Some(clock) = self.clock.filter(|_| self.playing) {
            let most = if self.silent {
                frames(self.decoded.end())
            } else {
                self.algorithm.position()
            };
            let out = clock.frames_at(now);
            if let Some(position) = self.timeline.position_at(out) {
                // A time that has turned out to be another may be an earlier
                // one.
                self.heard = self.heard.max(position.min(most));
            }
            self.timeline.forget_before(out);
        }
        // Only once some of the next round is heard: that may be long in coming.
        while let Some(turn) = self.turns.pop_front_if(|turn| frames(*turn) < self.heard) {
            self.round = turn;
            self.rounds = self.rounds.wrapping_add(1);
        }
        self.heard
    }

    /// The track's frame that is decoded next.
    fn next_frame(&self) -> u64 {
        let round = self.turns.back().copied().unwrap_or(self.round);
        self.decoded.end().saturating_sub(round)
    }

    /// The first frame that it can go back to, if there is one. Of a file whose
    /// length isn't known, what is let go of doesn't come again.
    fn back_to(&self, source: &dyn DataSource) -> Option<u64> {
        let kept = source.kept_from();
        if source.byte_len().is_some() || kept == 0 {
            return Some(0);
        }
        // More of it may go until it is read there.
        let safe = kept.saturating_add(2 * BLOCK);
        let (frame, _) = self.places.iter().find(|(_, byte)| *byte >= safe)?;
        // A demuxer goes a bit further back, so that the decoder has something
        // to start with.
        let from = frame.saturating_add(self.frames_in(Duration::from_secs(2)));
        (from <= self.reach).then_some(from)
    }

    /// Frame `frame` is at `byte` of the file.
    fn is_at(&mut self, (frame, byte): (u64, u64), source: &dyn DataSource) {
        let last = self.places.back().map(|(_, byte)| *byte);
        if last.is_some_and(|last| byte < last.saturating_add(BLOCK)) {
            return;
        }
        self.places.push_back((frame, byte));
        let kept = source.kept_from();
        while self.places.front().is_some_and(|(_, byte)| *byte < kept) {
            self.places.pop_front();
        }
    }

    /// What its sink has isn't what comes next any more.
    fn flush(&mut self) {
        if let Some(sink) = &mut self.sink {
            sink.flushes = sink.sink.flush();
            self.timeline.clear();
            (self.clock, self.waited_for) = (None, true);
        }
    }

    /// Its sound is over for now: what comes next is from `from`.
    fn close_sink(&mut self, from: u64) {
        self.sink = None;
        self.silent = false;
        self.clock = None;
        self.algorithm.restart(from);
    }

    /// Nobody hears it from now on, but its time goes on.
    fn be_silent(&mut self, now: TimeTicks) {
        self.heard = self.position(now);
        self.clock = None;
        self.silent = true;
    }

    /// Whether how long it is can be told now, and couldn't as it was opened:
    /// it is as if it were opened now, for which it takes its start.
    fn is_to_measure(&self, source: &dyn DataSource) -> bool {
        let unknown = self.track.is_some_and(|track| track.frames.is_none());
        // Where it is sent goes first: nothing else can be read till then.
        let may = unknown && !self.measured && !self.elsewhere;
        // Nothing is to be waited for.
        let is_there = |len| source.available(0) >= len;
        may && source.byte_len().is_some_and(is_there)
    }

    fn has_work(&self) -> bool {
        let little = self.ahead() < (self.enough() / 2).max(1);
        self.track.is_none() || self.silent || (self.end.is_none() && little)
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tell(&self, state: &State, event: PlayerEvent) {
        self.client.event(state.seeks, event);
    }

    /// Has a `Media` thread see to what there is to do.
    fn start(self: &Arc<Self>, state: &mut State) {
        if state.has_work() {
            self.wake(state);
        }
    }

    fn wake(self: &Arc<Self>, state: &mut State) {
        if !state.working {
            state.working = true;
            self.threads.start(Arc::clone(self), state.playing);
        }
    }

    fn open_sink(self: &Arc<Self>, state: &mut State) {
        let Some(track) = state.track else {
            // It is opened as soon as the file is.
            return;
        };
        state.hold = true;
        state.sinks = state.sinks.saturating_add(1);
        let source = Source {
            player: Arc::clone(self),
            sink: state.sinks,
        };
        let Some(sink) = self.sinks.create(track.format, Arc::new(source)) else {
            state.be_silent(TimeTicks::now());
            return;
        };
        sink.set_volume(state.volume);
        // After a flush it fades in: a sound may start as it likes, but not in
        // the middle.
        let from_middle = state.algorithm.position() > 0.0;
        let flushes = if from_middle { sink.flush() } else { 0 };
        let heard = sink.play();
        state.sink = Some(Sink { sink, flushes });
        state.timeline.clear();
        if !heard {
            state.be_silent(TimeTicks::now());
        }
    }

    /// Sees to what follows from how much there is.
    fn settle(&self, state: &mut State) {
        if state.track.is_none() || state.failed {
            return;
        }
        let ahead = state.ahead();
        let all = state.end.is_some();
        if all || ahead >= state.frames_for(START) {
            state.hold = false;
        }
        // All that is to be there before it plays is enough, though it be no
        // more than its first sound: a page may wait for that to have it play
        // (as in Chromium's `WebMediaPlayerImpl`, once it has suspended itself).
        let enough = state.frames_for(AHEAD_PAUSED).min(state.enough());
        let ready = if all || ahead >= enough {
            Ready::Enough
        } else if ahead >= state.frames_for(START) {
            Ready::Future
        } else if ahead > 0 {
            Ready::Current
        } else {
            Ready::Metadata
        };
        if ready > state.ready {
            state.ready = ready;
            self.tell(state, PlayerEvent::Ready(ready));
        }
        if state.silent && !state.hold && state.clock.is_none() {
            // It is as if it came out from here on, all at one speed.
            state.timeline.clear();
            let speed = state.algorithm.playback_rate();
            state.timeline.go_on(state.heard, speed, 0);
            state.clock = Some(AudioClock {
                rate: state.rate(),
                frame: 0,
                at: TimeTicks::now(),
                until: None,
            });
        }
    }

    /// It has run out: it goes on once there is more.
    fn starve(&self, state: &mut State) {
        if state.end.is_some() || state.ahead() >= state.frames_for(START) {
            // There is more: whoever was to give it was late.
            return;
        }
        state.hold = true;
        state.ready = Ready::Current;
        self.tell(state, PlayerEvent::Ready(Ready::Current));
    }

    fn end(&self, state: &mut State, at: TimeTicks) {
        state.over = Some(at);
        state.sink = None;
        self.tell(state, PlayerEvent::Ended { at });
    }

    /// [`State::position`]; and tells of one that nobody hears that it has
    /// started again.
    fn position(&self, state: &mut State, now: TimeTicks) -> f64 {
        let rounds = state.rounds;
        let position = state.position(now);
        if state.silent && state.rounds != rounds {
            self.tell(state, PlayerEvent::StartsAgain { at: now });
        }
        position
    }

    /// Sees to what follows from the time of one that nobody hears, which no
    /// sink tells: whenever somebody asks where it is, too, as its `Media`
    /// thread may wait for the file.
    fn keep_time(&self, state: &mut State, now: TimeTicks) {
        if state.over.is_some() || !state.silent || state.clock.is_none() {
            return;
        }
        let position = self.position(state, now);
        state.algorithm.restart(clamp_floor(position));
        if state.end.is_some_and(|end| position >= frames(end)) {
            self.end(state, now);
        } else if position >= frames(state.decoded.end()) {
            state.clock = None;
            self.starve(state);
        }
    }

    /// What there is to do now.
    fn next(&self, state: &mut State) -> Next {
        self.keep_time(state, TimeTicks::now());
        if state.closed || state.failed || state.over.is_some() {
            return Next::Rest;
        }
        if state.track.is_none() {
            return Next::Read;
        }
        if state.is_to_measure(&*self.source) {
            return Next::Measure;
        }
        let enough = state.enough();
        if state.end.is_none() && state.ahead() < enough {
            return Next::Read;
        }
        if !state.silent {
            return Next::Rest;
        }
        // Until there is something to read again, or its end.
        let left = if state.end.is_some() { 0 } else { enough / 2 };
        let until = state.decoded.end().saturating_sub(left);
        // It is told when it starts again.
        let turn = state.turns.front().map(|turn| turn.saturating_add(1));
        let until = frames(turn.map_or(until, |turn| until.min(turn)));
        let left = (until - state.heard) / state.algorithm.playback_rate();
        Next::Sleep(duration_of(left, state.rate()))
    }

    /// On a `Media` thread: until there is nothing to do for now.
    pub(crate) fn work(self: Arc<Self>) {
        let mut state = self.lock();
        let Some(mut reader) = state.reader.take() else {
            return;
        };
        loop {
            match self.next(&mut state) {
                Next::Read => {}
                Next::Measure => {
                    drop(state);
                    let demuxer = crate::open(Arc::clone(&self.source), Tracks::Sound);
                    state = self.lock();
                    // It may have been interrupted.
                    state.measured = !state.elsewhere;
                    let frames = demuxer.ok().and_then(|new| new.audio()?.frames);
                    if let Some(frames) = frames {
                        self.has_frames(&mut state, frames);
                    }
                    continue;
                }
                Next::Sleep(duration) => {
                    // Not for longer than there is sound, so there is no need
                    // to be woken as it is paused, dropped or heard again. But
                    // where it is sent to there may be none.
                    let slept = self.sought.wait_timeout(state, duration);
                    (state, _) = slept.unwrap_or_else(PoisonError::into_inner);
                    continue;
                }
                Next::Rest => {
                    state.reader = Some(reader);
                    state.working = false;
                    return;
                }
            }
            let from = state.next_frame();
            let elsewhere = std::mem::take(&mut state.elsewhere);
            if elsewhere {
                self.source.interrupt(false);
            }
            if let Some(byte_rate) = state.byte_rate(&*self.source) {
                self.source.set_byte_rate(byte_rate);
            }
            drop(state);
            let read = if elsewhere {
                reader.seek(from)
            } else {
                reader.read(from)
            };
            let place = reader.place();
            state = self.lock();
            if state.closed {
                return;
            }
            if state.elsewhere {
                // It isn't wanted any more, or was interrupted.
                continue;
            }
            self.took(&mut state, read);
            if let Some(place) = place {
                state.is_at(place, &*self.source);
            }
            state = self.answer(state);
        }
    }

    /// Lets its sink have what it waits for, if that is there.
    fn answer<'a>(&'a self, mut state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        if !state.waited_for || state.hold {
            return state;
        }
        state.waited_for = false;
        let sink = state.sink.as_ref().map(|sink| Arc::clone(&sink.sink));
        drop(state);
        if let Some(sink) = sink {
            sink.ready();
        }
        self.lock()
    }

    /// What a `Media` thread read.
    fn took(self: &Arc<Self>, state: &mut State, read: Result<Read, Error>) {
        // It may have run out as this was read.
        self.keep_time(state, TimeTicks::now());
        match read {
            Ok(Read::Track(track)) => {
                let rate = track.format.sample_rate;
                state.track = Some(track);
                state.decoded = DecodedAudio::new(track.format.channels);
                state.algorithm.set_format(track.format);
                let duration = track.frames.map(|count| seconds(frames(count), rate));
                self.tell(state, PlayerEvent::Metadata { duration });
                if state.playing {
                    self.open_sink(state);
                }
            }
            Ok(Read::Sought(sought, frames)) => {
                state.about = sought == Sought::About;
                if let Some(frames) = frames {
                    self.has_frames(state, frames);
                }
            }
            Ok(Read::Samples(samples)) => {
                let heard = clamp_floor(self.position(state, TimeTicks::now()));
                let needed = state.algorithm.needs_from();
                state.decoded.forget_before(needed.min(heard));
                state.decoded.push(samples);
                state.reach = state.reach.max(state.next_frame());
            }
            Ok(Read::End(shown)) => {
                let end = state.decoded.end();
                let known = state.track.and_then(|track| track.frames);
                self.has_frames(state, shown.or(known).unwrap_or(end));
                self.is_decoded_to(state, end);
            }
            Err(error) => {
                state.heard = self.position(state, TimeTicks::now());
                state.close_sink(0);
                state.failed = true;
                self.tell(state, PlayerEvent::Error(error));
            }
        }
        self.settle(state);
    }

    /// The track is decoded to its end, which is at `end`: it starts again
    /// there, or that is all.
    fn is_decoded_to(&self, state: &mut State, end: u64) {
        let is_there = frames(end) <= self.position(state, TimeTicks::now());
        let is_short = state.next_frame() < state.frames_for(SHORTEST_ROUND);
        let is_gone = state.back_to(&*self.source) != Some(0);
        if !state.looping || is_there || is_short || is_gone {
            state.end = Some(end);
            return;
        }
        state.turns.push_back(end);
        state.elsewhere = true;
    }

    /// It is known by now when it starts again, of what was given from `from`
    /// on.
    fn tell_turns(&self, state: &State, from: f64) {
        let Some(clock) = state.clock else {
            return;
        };
        for turn in &state.turns {
            let turn = frames(*turn);
            if turn < from || turn >= state.algorithm.position() {
                continue;
            }
            let Some(frame) = state.timeline.frame_at(turn) else {
                continue;
            };
            let at = clock.time_of(clamp_ceil(frame));
            self.tell(state, PlayerEvent::StartsAgain { at });
        }
    }

    /// The track has so many frames, as far as is known by now.
    fn has_frames(&self, state: &mut State, count: u64) {
        let Some(track) = &mut state.track else {
            return;
        };
        if track.frames.replace(count) != Some(count) {
            let duration = seconds(frames(count), state.rate());
            self.tell(state, PlayerEvent::Duration(duration));
        }
    }
}

/// How many seconds `frames` are.
fn seconds(frames: f64, rate: u32) -> f64 {
    frames / f64::from(rate)
}

/// A player, to one of its sinks.
struct Source {
    player: Arc<Shared>,
    sink: u64,
}

impl Source {
    /// The player, if it still has this sink, and how many flushes of that
    /// there were.
    fn lock(&self) -> Option<(MutexGuard<'_, State>, u32)> {
        let state = self.player.lock();
        let sink = state.sink.as_ref().filter(|_| state.sinks == self.sink)?;
        let flushes = sink.flushes;
        Some((state, flushes))
    }
}

impl AudioSource for Source {
    fn render(&self, flushes: u32, count: u32, samples: &mut Vec<f32>) -> Rendered {
        let Some((mut guard, last_flush)) = self.lock() else {
            return Rendered::NotYet;
        };
        if flushes != last_flush {
            return Rendered::NotYet;
        }
        let state = &mut *guard;
        let from = state.algorithm.position();
        let is_there = !state.hold
            && state.algorithm.fill(
                &state.decoded,
                state.end,
                usize::try_from(count).unwrap_or(usize::MAX),
                &mut state.timeline,
                samples,
            );
        if !is_there {
            state.waited_for = true;
            return Rendered::NotYet;
        }
        self.player.tell_turns(state, from);
        self.player.start(state);
        if state
            .end
            .is_some_and(|end| state.algorithm.position() >= frames(end))
        {
            Rendered::Last
        } else {
            Rendered::All
        }
    }

    fn event(&self, event: AudioEvent) {
        let Some((mut state, last_flush)) = self.lock() else {
            return;
        };
        let rate = state.rate();
        match event {
            AudioEvent::Playing { flushes, frame, at }
                if flushes == last_flush && !state.silent =>
            {
                // What was heard until now was by the last clock.
                state.heard = self.player.position(&mut state, TimeTicks::now());
                state.clock = Some(AudioClock {
                    rate,
                    frame,
                    at,
                    until: None,
                });
                self.player.tell_turns(&state, 0.0);
            }
            AudioEvent::Stopped {
                flushes,
                frame,
                at,
                reason,
            } if flushes == last_flush && !state.silent => {
                if !state.playing {
                    // The page was told less, and is told no more for now.
                    let position = state.timeline.position_at(frames(frame));
                    let from = position.unwrap_or(0.0).max(state.heard);
                    state.close_sink(clamp_floor(from));
                    return;
                }
                if let Some(clock) = &mut state.clock {
                    clock.until = Some(frame);
                }
                match reason {
                    StopReason::Ended => self.player.end(&mut state, at),
                    StopReason::Starved => self.player.starve(&mut state),
                    // And it plays again.
                    StopReason::Paused => {}
                }
            }
            // From before it was flushed, or before nobody heard it.
            AudioEvent::Playing { .. } | AudioEvent::Stopped { .. } => {}
            AudioEvent::NoRoom => {
                if state.playing {
                    state.be_silent(TimeTicks::now());
                    self.player.settle(&mut state);
                    self.player.start(&mut state);
                } else {
                    // Nothing says how far it got.
                    let from = clamp_floor(state.heard);
                    state.close_sink(from);
                }
            }
            AudioEvent::Room => {
                state.heard = self.player.position(&mut state, TimeTicks::now());
                let from = clamp_floor(state.heard);
                state.algorithm.restart(from);
                state.silent = false;
                state.flush();
                drop(self.player.answer(state));
            }
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::{Jumps, ReadError};

    /// A file of one channel at 8 kHz, that has so many frames.
    struct Silence(u32);

    impl DataSource for Silence {
        fn read(&self, position: u64, buffer: &mut [u8]) -> Result<usize, ReadError> {
            let len = self.0 * 2;
            let mut file = b"RIFF".to_vec();
            file.extend((36 + len).to_le_bytes());
            file.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
            file.extend(b"\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data");
            file.extend(len.to_le_bytes());
            file.resize(file.len() + len as usize, 0);
            let rest = &file[position as usize..];
            let read = rest.len().min(buffer.len());
            buffer[..read].copy_from_slice(&rest[..read]);
            Ok(read)
        }

        fn available(&self, position: u64) -> u64 {
            position
        }

        fn byte_len(&self) -> Option<u64> {
            None
        }

        fn can_jump(&self) -> Jumps {
            Jumps::Yes
        }

        fn interrupt(&self, _: bool) {}

        fn abort(&self) {}
    }

    /// There are none.
    struct NoSinks;

    impl AudioSinkFactory for NoSinks {
        fn create(&self, _: AudioFormat, _: Arc<dyn AudioSource>) -> Option<Arc<dyn AudioSink>> {
            None
        }
    }

    struct NoClient;

    impl PlayerClient for NoClient {
        fn event(&self, _: u32, _: PlayerEvent) {}
    }

    /// One that nobody hears, with no thread but the test's.
    fn playing(frames: u32) -> Player {
        let player = Player::new(
            Arc::new(Silence(frames)),
            Arc::new(NoSinks),
            &MediaThreads::new(0),
            Preload::Auto,
            Box::new(NoClient),
        );
        player.play();
        player
    }

    /// Does what its `Media` thread would, until that would sleep.
    fn works(player: &Player, reader: &mut TrackReader) -> Duration {
        let mut state = player.0.lock();
        loop {
            match player.0.next(&mut state) {
                Next::Read => {
                    let read = reader.read(state.decoded.end());
                    player.0.took(&mut state, read);
                }
                Next::Sleep(duration) => return duration,
                Next::Measure | Next::Rest => panic!("nothing to do"),
            }
        }
    }

    fn reader_of(player: &Player) -> TrackReader {
        player.0.lock().reader.take().unwrap()
    }

    #[test]
    fn what_nobody_hears_sleeps_until_there_is_something_to_do() {
        // Until half of what is ahead is left.
        let long = playing(80_000);
        let sleeps = works(&long, &mut reader_of(&long));
        let state = long.0.lock();
        let left = frames(state.decoded.end() - 8_000) - state.heard;
        assert_eq!(sleeps, duration_of(left, 8_000));
        assert!(sleeps > Duration::ZERO, "{sleeps:?}");

        // Until its end.
        let short = playing(8_000);
        let sleeps = works(&short, &mut reader_of(&short));
        let left = 8_000.0 - short.0.lock().heard;
        assert_eq!(sleeps, duration_of(left, 8_000));
    }

    #[test]
    fn what_was_played_is_not_kept() {
        let player = playing(80_000);
        let mut reader = reader_of(&player);
        for _ in 0..4 {
            works(&player, &mut reader);
            let mut state = player.0.lock();
            let mut kept = Vec::new();
            state.decoded.copy(0, u64::MAX, &mut kept);
            // What is ahead, and what is read at once.
            assert!(kept.len() < 20_000, "{}", kept.len());
            // As if 1.25 seconds had passed.
            let clock = state.clock.as_mut().unwrap();
            clock.frame += 10_000;
        }
        assert!(player.0.lock().given() >= 30_000);
    }
}
