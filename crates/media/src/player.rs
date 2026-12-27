//! Plays a file (Chromium's `media::PipelineImpl` and `AudioRendererImpl`).
//!
//! Up to four threads meet in a player: the page's, which has it play and asks
//! where it is; its `Media` thread ([`MediaThreads`]), which reads the file and
//! decodes the sound ahead, and ends when that is enough for now; the sound's,
//! which takes what is decoded and says when it is heard; and if the file has
//! pictures, their own ([`video_renderer`]). What they share is behind one lock,
//! which none of them keeps while it waits for anything.
//!
//! There is one time for all of it, that of the sound. A file that has none for a
//! while, or none at all, is silent there: its pictures go by what would be heard.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base::numerics::{clamp_ceil, clamp_floor};
use gfx::Size;
use ipc::TimeTicks;
use protocol::audio::{AudioFormat, StopReason};

use crate::audio_clock::{AudioClock, AudioTimeline, duration_of, frames};
use crate::audio_renderer_algorithm::AudioRendererAlgorithm;
use crate::audio_sink::{AudioEvent, AudioSink, AudioSinkFactory, AudioSource, Rendered};
use crate::decoded_audio::DecodedAudio;
use crate::demuxer::{Sought, Tracks};
use crate::packet_times::{ticks_by, time_of};
use crate::track_reader::{Read, Track, TrackReader};
use crate::video::VideoInfo;
use crate::video_frame::VideoFrame;
use crate::video_sink::VideoOutput;
use crate::{ChunkDemuxer, DataSource, Error, MediaThreads};

mod file;
mod video_renderer;

use file::File;
use video_renderer::{Signal, Video};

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
    /// What it is, its first sound and its first picture.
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
    /// guessed; what its pictures are, if it is played with them; and whether it
    /// has sound.
    Metadata {
        duration: Option<f64>,
        video: Option<VideoInfo>,
        has_sound: bool,
    },
    /// It has this many seconds, as has turned out.
    Duration(f64),
    /// The picture that is seen is so large from now on, upright.
    Resized(Size),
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
    /// Of the file `source` has, paused, at full volume. Its pictures are played
    /// only if there is a `video` that they go to: without, what it has of them
    /// doesn't matter.
    pub fn new(
        source: Arc<dyn DataSource>,
        sinks: Arc<dyn AudioSinkFactory>,
        video: Option<VideoOutput>,
        threads: &MediaThreads,
        preload: Preload,
        client: Box<dyn PlayerClient>,
    ) -> Self {
        let origin = Origin::File(File::new(source));
        Self::of(origin, sinks, video, threads, preload, client)
    }

    /// The same, of what a page gives piece by piece. That is in memory already, so there
    /// is nothing to be saved by reading less of it before it plays. Whoever has it given
    /// more, or its end, calls [`loaded`](Self::loaded).
    pub fn of_chunks(
        chunks: ChunkDemuxer,
        sinks: Arc<dyn AudioSinkFactory>,
        video: Option<VideoOutput>,
        threads: &MediaThreads,
        client: Box<dyn PlayerClient>,
    ) -> Self {
        let origin = Origin::Page(chunks);
        Self::of(origin, sinks, video, threads, Preload::Auto, client)
    }

    fn of(
        origin: Origin,
        sinks: Arc<dyn AudioSinkFactory>,
        video: Option<VideoOutput>,
        threads: &MediaThreads,
        preload: Preload,
        client: Box<dyn PlayerClient>,
    ) -> Self {
        let tracks = match &video {
            Some(_) => Tracks::SoundAndPictures,
            None => Tracks::Sound,
        };
        let state = State {
            reader: Some(origin.reader(tracks)),
            origin,
            tracks,
            came: 0,
            lacked: None,
            seeks: 0,
            elsewhere: false,
            about: false,
            looping: false,
            round: 0,
            round_before: 0,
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
            sink: None,
            sinks: 0,
            silent: false,
            clock: None,
            heard: 0.0,
            over: None,
            video: None,
            hold: true,
            waited_for: false,
            ready: Ready::Metadata,
        };
        let shared = Arc::new(Shared {
            sinks,
            video,
            client,
            threads: threads.clone(),
            state: Mutex::new(state),
            sought: Condvar::new(),
            signal: Arc::default(),
        });
        shared.start(&mut shared.lock());
        Self(shared)
    }

    pub fn set_preload(&self, preload: Preload) {
        let mut state = self.0.lock();
        state.preload = preload;
        self.0.start(&mut state);
        self.0.see_to_pictures(&mut state);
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
        self.0.threads.media.hurry(&self.0);
        self.0.threads.pictures.hurry(&self.0);
        self.0.start(&mut state);
        self.0.see_to_pictures(&mut state);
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
            // What is left comes out all the same, and its pictures with it.
            _ if state.over.is_some() => {}
            _ => {
                let from = clamp_floor(state.heard);
                state.close_sink(from);
            }
        }
        self.0.see_to_pictures(&mut state);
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
        state.go_elsewhere();
        state.decoded.restart(from);
        if let Some(video) = &mut state.video {
            video.restart();
        }
        (state.round, state.round_before, state.rounds) = (0, 0, 0);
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
        self.0.see_to_pictures(&mut state);
        self.0.sought.notify_all();
        state.seeks
    }

    /// From where on it can be sent anywhere, and how far it has come, in
    /// seconds; none before it is known what the file has, after an error, and
    /// if it can't be sent anywhere.
    pub fn reach(&self) -> Option<(f64, f64)> {
        let state = self.0.lock();
        state.track.filter(|_| !state.failed)?;
        let from = state.back_to()?;
        let in_seconds = |at| seconds(frames(at), state.rate());
        Some((in_seconds(from), in_seconds(state.reach)))
    }

    /// More has come of what it plays. Of a file that nobody knew the length of,
    /// that may be all, and it may show then how long it is. Or a page says that there
    /// is no more, or that there is after all: it goes on from its end then.
    pub fn loaded(&self) {
        let mut state = self.0.lock();
        let lacked = state.is_dry();
        state.came = state.came.wrapping_add(1);
        if state.is_reopened() {
            self.0.go_on(&mut state);
        } else if state.is_to_measure() {
            self.0.wake(&mut state);
        } else if lacked {
            // Though more than half of enough may be there: if it doesn't play nothing
            // else has it read on, and it would never say that there is enough.
            self.0.wake(&mut state);
            self.0.sought.notify_all();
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
        let turned = time_of(turn, state.rate());
        if let Some(video) = &mut state.video {
            video.pictures.forget_from(turned);
        }
        state.end = Some(turn);
        state.go_elsewhere();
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
        self.0.see_to_pictures(&mut state);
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
            Some(end) if state.is_over(now) => end,
            Some(end) => position.min(end),
            None => position,
        };
        seconds(position, state.rate())
    }
}

/// What somebody has of its pictures who isn't its sink.
impl Player {
    /// The one that is seen `at` that time, now or a little later, by the clock,
    /// whatever the screen has made of that. None if it has none, or if it isn't
    /// known yet which that is.
    ///
    /// Whoever asks is somebody who sees them: while it plays its decoder goes on,
    /// even if they are nowhere on the screen. If that was let go of, as nobody had
    /// asked for so long, this one is the last that anybody could see, and the next
    /// ones are those that are due.
    pub fn picture(&self, at: TimeTicks) -> Option<SeenPicture> {
        let mut state = self.0.lock();
        let now = TimeTicks::now();
        let picture = state.picture_at(at).map(|frame| SeenPicture {
            time: state.in_file(frame.time),
            due: state.due_at(frame.time),
            frame,
        });
        if state.is_looked_at(now) {
            self.0.see_to_pictures(&mut state);
        }
        picture
    }

    /// How many pictures there were until now, and how many of them the screen has left
    /// out while it showed them.
    pub fn quality(&self) -> crate::PlaybackQuality {
        let state = self.0.lock();
        let video = state.video.as_ref();
        video.map_or_else(Default::default, |video| video.pictures.quality())
    }
}

/// What a player has for somebody who asks for its picture.
pub struct SeenPicture {
    pub frame: Arc<VideoFrame>,
    /// When it is seen in its file, in whichever round it is.
    pub time: Duration,
    /// When it is, or was, first seen by the clock, if that is known: one that was
    /// there before it played was at no such time.
    pub due: Option<TimeTicks>,
}

impl Drop for Player {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.closed = true;
        // What it has for a source is this player.
        state.sink = None;
        self.0.close_pictures(&mut state);
        if let Some(file) = state.origin.file() {
            file.source().abort();
        }
        drop(state);
        self.0.threads.media.forget(&self.0);
    }
}

/// What a player's threads have of it.
// An `Arc`, as none of them outlives the others for sure: the `Media` thread
// may be in the middle of a read as the page drops the player.
pub(crate) struct Shared {
    sinks: Arc<dyn AudioSinkFactory>,
    video: Option<VideoOutput>,
    client: Box<dyn PlayerClient>,
    threads: MediaThreads,
    state: Mutex<State>,
    /// It was sent elsewhere, its pictures wait for a packet, or more has come.
    sought: Condvar,
    /// What its `VideoDecoder` thread waits for.
    // An `Arc`, as a decoder has it too, which may do its work after that thread.
    signal: Arc<Signal>,
}

/// What a player plays.
enum Origin {
    File(File),
    /// What a page puts together, piece by piece: it is all there, or isn't there yet.
    Page(ChunkDemuxer),
}

impl Origin {
    /// Reads `tracks` of it from its start.
    fn reader(&self, tracks: Tracks) -> TrackReader {
        match self {
            Self::File(file) => file.reader(tracks),
            Self::Page(chunks) => chunks.reader(tracks),
        }
    }

    fn file(&self) -> Option<&File> {
        match self {
            Self::File(file) => Some(file),
            Self::Page(_) => None,
        }
    }

    fn file_mut(&mut self) -> Option<&mut File> {
        match self {
            Self::File(file) => Some(file),
            Self::Page(_) => None,
        }
    }
}

/// A moment is a frame of the track. One that starts again counts on: they are
/// those of its first round since it was last sent elsewhere, and then those of
/// the next.
struct State {
    /// None while the `Media` thread has it.
    reader: Option<TrackReader>,
    origin: Origin,
    tracks: Tracks,
    /// How many times more has come.
    came: u32,
    /// How many times it had when there was no more to be read, though that isn't
    /// all: there may be since if it has again.
    lacked: Option<u32>,
    /// How many times it was sent elsewhere.
    seeks: u32,
    /// The reader has yet to go there, whatever it reads until then.
    elsewhere: bool,
    /// The file doesn't say where it is by now: about there.
    about: bool,
    /// It is to go on from its start at its end.
    looping: bool,
    /// The moment with which the round began that is heard, and the one before it.
    round: u64,
    round_before: u64,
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

    /// None if there is nothing to be seen, or nobody to see it.
    video: Option<Video>,

    /// It waits until there is more of it.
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
    Read {
        wants_sound: bool,
    },
    /// How long it is may show by now.
    Measure,
    Sleep(Duration),
    /// There is nothing to do for now.
    Rest,
}

impl State {
    fn rate(&self) -> u32 {
        self.track.map_or(1, |track| track.rate)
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

    /// Up to where its pictures have been read.
    fn pictures_end(&self) -> u64 {
        let read_to = self
            .video
            .as_ref()
            .and_then(|video| video.pictures.read_to());
        read_to.map_or(u64::MAX, |read_to| ticks_by(read_to, self.rate()))
    }

    /// Up to where there is all that it takes to play: sound that is decoded, and
    /// pictures that are read. It waits for the file there, but not for those to be
    /// decoded: the sound goes on if that takes too long.
    fn there(&self) -> u64 {
        self.decoded.end().min(self.pictures_end())
    }

    /// How many frames there are that haven't been given.
    fn ahead(&self) -> u64 {
        self.there().saturating_sub(self.given())
    }

    /// How many of them there are to be.
    fn enough(&self) -> u64 {
        match self.preload {
            _ if self.playing => self.frames_for(AHEAD_PLAYING),
            Preload::Auto => self.frames_for(AHEAD_PAUSED),
            Preload::Metadata => 1,
        }
    }

    /// Its file is to come as fast as it plays, on the average, if it plays or is to
    /// be able to at once: one that may never play has the least of it downloaded.
    fn set_file_rate(&self) {
        let is_to_play = self.playing || self.preload == Preload::Auto;
        let track = self.track.filter(|_| is_to_play);
        let count = track.and_then(|track| track.frames);
        if let (Some(file), Some(count)) = (self.origin.file(), count) {
            let speed = self.algorithm.playback_rate().max(1.0);
            file.set_rate(count, f64::from(self.rate()) * speed);
        }
    }

    fn is_over(&self, now: TimeTicks) -> bool {
        self.over.is_some_and(|at| now >= at)
    }

    /// Where what comes out at `now` is from, if anything does.
    fn out_by(&self, now: TimeTicks) -> Option<f64> {
        let clock = self.clock.as_ref()?;
        let position = self.timeline.position_at(clock.frames_at(now))?;
        let most = if self.silent {
            frames(self.there())
        } else {
            self.algorithm.position()
        };
        Some(position.min(most))
    }

    fn position(&mut self, now: TimeTicks) -> f64 {
        if let Some(end) = self.end.filter(|_| self.is_over(now)) {
            self.heard = frames(end);
        } else if let Some(clock) = self.clock.filter(|_| self.playing) {
            // A time that has turned out to be another may be an earlier one.
            let out = self.out_by(now).unwrap_or(0.0);
            self.heard = self.heard.max(out);
            self.timeline.forget_before(clock.frames_at(now));
        }
        // Only once some of the next round is heard: that may be long in coming.
        while let Some(turn) = self.turns.pop_front_if(|turn| frames(*turn) < self.heard) {
            (self.round_before, self.round) = (self.round, turn);
            self.rounds = self.rounds.wrapping_add(1);
        }
        self.heard
    }

    /// The moment with which the round began that is read.
    fn round_read(&self) -> u64 {
        self.turns.back().copied().unwrap_or(self.round)
    }

    /// The track's frame that is decoded next.
    fn next_frame(&self) -> u64 {
        self.decoded.end().saturating_sub(self.round_read())
    }

    /// Whether a picture that is seen soon can't be decoded for want of another
    /// packet: it may take some that are far ahead, however much sound there is.
    fn needs_packet(&self) -> bool {
        let soon = self.given().saturating_add(self.enough());
        let soon = duration_of(frames(soon), self.rate());
        let video = self.video.as_ref();
        video.is_some_and(|video| video.needs_packet_by(soon))
    }

    /// The first frame that it can go back to, if there is one.
    fn back_to(&self) -> Option<u64> {
        let margin = self.frames_in(Duration::from_secs(2));
        let file = self.origin.file();
        file.map_or(Some(0), |file| file.back_to(margin, self.reach))
    }

    /// What is read isn't wanted any more, but something else is.
    fn go_elsewhere(&mut self) {
        self.elsewhere = true;
        self.lacked = None;
        if let Some(file) = self.origin.file() {
            // It may wait for what was to come next.
            file.source().interrupt(true);
        }
    }

    /// All there was has been read, and no more has come since.
    fn is_dry(&self) -> bool {
        self.lacked == Some(self.came)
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

    /// Whether its end isn't that any more, as a page gives more after it.
    fn is_reopened(&self) -> bool {
        let is_waiting = match &self.origin {
            Origin::File(_) => false,
            Origin::Page(chunks) => chunks.is_waiting(),
        };
        is_waiting && self.end.is_some()
    }

    /// Whether there is more after what its sink has got, or may be, though that was
    /// told otherwise: a page has given it since.
    fn goes_on(&self) -> bool {
        let given = self.algorithm.position();
        let is_all = self.end.is_some_and(|end| given >= frames(end));
        self.origin.file().is_none() && !is_all
    }

    /// Whether how long it is can be told now, and couldn't as it was opened.
    fn is_to_measure(&self) -> bool {
        let unknown = self.track.is_some_and(|track| track.frames.is_none());
        // Where it is sent goes first: nothing else can be read till then.
        let may = unknown && !self.elsewhere;
        may && self.origin.file().is_some_and(File::is_to_measure)
    }

    /// Whether more is to be read, for there to be `enough`.
    fn is_short_of(&self, enough: u64) -> bool {
        let little = self.end.is_none() && (self.ahead() < enough || self.needs_packet());
        (self.track.is_none() || little) && !self.is_dry()
    }

    fn has_work(&self) -> bool {
        self.silent || self.is_short_of((self.enough() / 2).max(1))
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
            self.threads.media.start(Arc::clone(self), state.playing);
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
        let sink = track.format.and_then(|format| {
            let source = Arc::new(source);
            self.sinks.create(format, source)
        });
        let Some(sink) = sink else {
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
    fn settle(self: &Arc<Self>, state: &mut State) {
        if state.track.is_none() || state.failed {
            return;
        }
        let now = TimeTicks::now();
        state.see_who_watches(now);
        let ahead = state.ahead();
        let all = state.end.is_some();
        // A picture that has to be decoded first is waited for only here: as it
        // starts, and where it was sent to.
        let start = state.given().saturating_add(state.frames_for(START));
        let start = duration_of(frames(start), state.rate());
        let video = state.video.as_ref();
        let is_seen = video.is_none_or(|video| video.pictures.is_found());
        let can_start = video.is_none_or(|video| {
            // If none are decoded there is nothing to wait for.
            video.pictures.can_start(start) || !state.needs_decoder(video, now)
        });
        if can_start && (all || ahead >= state.frames_for(START)) {
            state.hold = false;
        }
        // All that is to be there before it plays is enough, though it be no
        // more than its first sound: a page may wait for that to have it play
        // (as in Chromium's `WebMediaPlayerImpl`, once it has suspended itself).
        let enough = state.frames_for(AHEAD_PAUSED).min(state.enough());
        let ready = if !is_seen {
            Ready::Metadata
        } else if all || ahead >= enough {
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
                at: now,
                until: None,
            });
            self.see_to_pictures(state);
            // Somebody is to see how its time goes.
            self.start(state);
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

    fn end(self: &Arc<Self>, state: &mut State, at: TimeTicks) {
        state.over = Some(at);
        state.sink = None;
        self.tell(state, PlayerEvent::Ended { at });
        self.see_to_pictures(state);
    }

    /// Its end isn't that any more: it goes on from there, once there is more.
    fn go_on(self: &Arc<Self>, state: &mut State) {
        let Some(end) = state.end.take() else {
            return;
        };
        if state.over.take().is_some() {
            state.heard = frames(end);
            state.close_sink(end);
            if state.playing {
                self.open_sink(state);
            }
            self.starve(state);
        }
        self.start(state);
        // Its thread may sleep until all is over.
        self.sought.notify_all();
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
    fn keep_time(self: &Arc<Self>, state: &mut State, now: TimeTicks) {
        if state.over.is_some() || !state.silent || state.clock.is_none() {
            return;
        }
        let position = self.position(state, now);
        state.algorithm.restart(clamp_floor(position));
        if state.end.is_some_and(|end| position >= frames(end)) {
            self.end(state, now);
        } else if position >= frames(state.there()) {
            state.clock = None;
            self.starve(state);
        }
    }

    /// What there is to do now.
    fn next(self: &Arc<Self>, state: &mut State) -> Next {
        self.keep_time(state, TimeTicks::now());
        if state.closed || state.failed || state.over.is_some() {
            return Next::Rest;
        }
        if state.is_to_measure() {
            return Next::Measure;
        }
        let enough = state.enough();
        if state.is_short_of(enough) {
            let sound = state.decoded.end().saturating_sub(state.given());
            return Next::Read {
                wants_sound: sound < enough,
            };
        }
        let is_dry = state.is_dry();
        if !state.silent || (is_dry && state.clock.is_none()) {
            return Next::Rest;
        }
        // Until there is something to read again, or its end.
        let is_all = state.end.is_some() || is_dry;
        let left = if is_all { 0 } else { enough / 2 };
        let until = state.there().saturating_sub(left);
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
            let wants_sound = match self.next(&mut state) {
                Next::Read { wants_sound } => wants_sound,
                Next::Measure => {
                    let mut again = state.origin.reader(state.tracks);
                    drop(state);
                    let read = again.read(0, true);
                    state = self.lock();
                    // It may have been interrupted.
                    let measured = !state.elsewhere;
                    if let Some(file) = state.origin.file_mut() {
                        file.measured = measured;
                    }
                    if let Ok(Read::Track(track, _)) = read
                        && let Some(frames) = track.frames
                    {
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
            };
            let from = state.next_frame();
            let elsewhere = std::mem::take(&mut state.elsewhere);
            if let Some(file) = state.origin.file().filter(|_| elsewhere) {
                file.source().interrupt(false);
            }
            state.set_file_rate();
            let came = state.came;
            drop(state);
            let read = if elsewhere {
                reader.seek(from)
            } else {
                reader.read(from, wants_sound)
            };
            let (place, video_to) = (reader.place(), reader.video_to());
            state = self.lock();
            if state.closed {
                return;
            }
            if state.elsewhere {
                // It isn't wanted any more, or was interrupted.
                continue;
            }
            if let Ok(Read::NotYet) = read {
                state.lacked = Some(came);
            }
            self.took(&mut state, read, video_to);
            if let Some((file, place)) = state.origin.file_mut().zip(place) {
                file.is_at(place);
            }
            let video = state.video.as_ref();
            if video.is_some_and(|video| video.pictures.is_full()) {
                reader.cut();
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

    /// What a `Media` thread read. From `video_to` on, since the start of the file,
    /// there may be pictures that it hasn't; none if it has them all.
    fn took(
        self: &Arc<Self>,
        state: &mut State,
        read: Result<Read, Error>,
        video_to: Option<Duration>,
    ) {
        // It may have run out as this was read.
        self.keep_time(state, TimeTicks::now());
        let pictures_waited = state.pictures_wait();
        let round = time_of(state.round_read(), state.rate());
        let in_round = |time: Duration| time.saturating_add(round);
        if let Some(video) = &mut state.video {
            video.pictures.set_read_to(video_to.map(in_round));
        }
        match read {
            // Not even its sound: whoever has another file for it is to go on to that.
            Ok(Read::Track(_, Some(pictures))) if !self.can_decode(&pictures) => {
                self.fail(state, Error::NotSupported);
            }
            Ok(Read::Track(track, pictures)) => {
                state.track = Some(track);
                // It keeps the time of one that has no sound, too.
                let format = track.format.unwrap_or(AudioFormat {
                    sample_rate: track.rate,
                    channels: 0,
                });
                state.decoded = DecodedAudio::new(format.channels);
                state.algorithm.set_format(format);
                let video = pictures.as_ref().map(VideoInfo::of);
                state.video = pictures
                    .zip(self.video.as_ref())
                    .map(|(config, output)| Video::new(config, output));
                let duration = track.frames.map(|count| seconds(frames(count), track.rate));
                let metadata = PlayerEvent::Metadata {
                    duration,
                    video,
                    has_sound: track.format.is_some(),
                };
                self.tell(state, metadata);
                if state.playing {
                    self.open_sink(state);
                }
                self.see_to_pictures(state);
            }
            Ok(Read::Sought(sought, frames)) => {
                state.about = sought == Sought::About;
                if let Some(frames) = frames {
                    self.has_frames(state, frames);
                }
            }
            Ok(Read::Samples(samples)) => {
                self.forget_heard(state);
                state.decoded.push(samples);
                state.reach = state.reach.max(state.next_frame());
            }
            Ok(Read::Silence(count)) => {
                self.forget_heard(state);
                state.decoded.push_silence(count);
                state.reach = state.reach.max(state.next_frame());
            }
            Ok(Read::Picture(mut packet)) => {
                packet.time = packet.time.map(in_round);
                if let Some(video) = &mut state.video {
                    video.push(packet);
                }
            }
            Ok(Read::Pictures(config)) => {
                if let Some(video) = &mut state.video {
                    video.pictures.set_config(config);
                }
            }
            Ok(Read::End(shown)) => {
                let end = state.decoded.end();
                if state.origin.file().is_some() {
                    let known = state.track.and_then(|track| track.frames);
                    self.has_frames(state, shown.or(known).unwrap_or(end));
                }
                self.is_decoded_to(state, end);
            }
            Ok(Read::NotYet) => {}
            Err(error) => self.fail(state, error),
        }
        self.settle(state);
        if pictures_waited {
            self.see_to_pictures(state);
        }
    }

    /// There is room again for as much sound as was heard.
    fn forget_heard(&self, state: &mut State) {
        let heard = clamp_floor(self.position(state, TimeTicks::now()));
        let needed = state.algorithm.needs_from();
        state.decoded.forget_before(needed.min(heard));
    }

    /// It goes no further, for what is in its file.
    fn fail(self: &Arc<Self>, state: &mut State, error: Error) {
        state.heard = self.position(state, TimeTicks::now());
        state.close_sink(0);
        state.failed = true;
        self.tell(state, PlayerEvent::Error(error));
        self.see_to_pictures(state);
    }

    /// The track is decoded to its end, which is at `end`: it starts again
    /// there, or that is all.
    fn is_decoded_to(&self, state: &mut State, end: u64) {
        let is_there = frames(end) <= self.position(state, TimeTicks::now());
        let is_short = state.next_frame() < state.frames_for(SHORTEST_ROUND);
        // A page may have taken out any of it.
        let is_gone = state.origin.file().is_none() || state.back_to() != Some(0);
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
        let speed = state.algorithm.playback_rate();
        let to = from + frames(count.into()) * speed;
        let has_pictures = state.end.is_some() || to <= frames(state.pictures_end());
        let spans = state.timeline.spans_begun();
        let is_there = !state.hold
            && has_pictures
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
        if state.timeline.spans_begun() != spans {
            // At another speed, the pictures that follow are seen at other times.
            self.player.see_to_pictures(state);
        }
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
                if state.playing {
                    if let Some(clock) = &mut state.clock {
                        clock.until = Some(frame);
                    }
                    match reason {
                        StopReason::Ended if state.goes_on() => {
                            // Its sink was told so before there was more.
                            let from = clamp_floor(state.algorithm.position());
                            state.heard = self.player.position(&mut state, at);
                            state.close_sink(from);
                            self.player.open_sink(&mut state);
                            self.player.starve(&mut state);
                            self.player.settle(&mut state);
                        }
                        StopReason::Ended => self.player.end(&mut state, at),
                        StopReason::Starved => self.player.starve(&mut state),
                        // And it plays again.
                        StopReason::Paused => {}
                    }
                } else {
                    // The page was told less, and is told no more for now.
                    let position = state.timeline.position_at(frames(frame));
                    let from = position.unwrap_or(0.0).max(state.heard);
                    state.close_sink(clamp_floor(from));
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
                state = self.player.answer(state);
            }
        }
        self.player.see_to_pictures(&mut state);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::audio::{AudioCodec, AudioConfig, AudioTrack};
    use crate::demuxer::{Demuxer, Packet};
    use crate::stream_parser::{CodedFrame, Parsed, TrackKind};
    use crate::{Jumps, ReadError, SourceBufferState, chunk_demuxer};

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
            None,
            &MediaThreads::new(0),
            Preload::Auto,
            Box::new(NoClient),
        );
        player.play();
        player
    }

    /// One that is over, for who only has to tell it from others.
    pub(crate) fn any() -> Arc<Shared> {
        Arc::clone(&playing(1).0)
    }

    /// Does what its `Media` thread would, until that would sleep.
    fn works(player: &Player, reader: &mut TrackReader) -> Duration {
        let mut state = player.0.lock();
        loop {
            match player.0.next(&mut state) {
                Next::Read { wants_sound } => {
                    let read = reader.read(state.decoded.end(), wants_sound);
                    if let Ok(Read::NotYet) = read {
                        state.lacked = Some(state.came);
                    }
                    player.0.took(&mut state, read, None);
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

    /// Sound that a page gives bit by bit, of one channel at 48 kHz.
    struct Given {
        chunks: ChunkDemuxer,
        buffer: SourceBufferState,
        /// How many frames there are, with those that are left out.
        frames: u64,
        /// What comes next doesn't go on after what there is.
        is_first: bool,
    }

    impl Given {
        fn of(chunks: ChunkDemuxer) -> Self {
            let config = AudioConfig {
                codec: AudioCodec::PcmU8,
                sample_rate: 48_000,
                channels: 1,
                extra_data: Box::default(),
            };
            Self {
                buffer: chunk_demuxer::tests::buffer_of(&chunks, Some(config), None),
                chunks,
                frames: 0,
                is_first: false,
            }
        }

        /// `frames` more, in pieces of 480.
        fn give(&mut self, frames: u64) {
            if std::mem::take(&mut self.is_first) {
                self.buffer.reset();
            }
            for _ in 0..frames / 480 {
                let time = i64::try_from(self.frames * 125 / 6).unwrap();
                let frame = CodedFrame {
                    data: vec![0x80; 480].into(),
                    pts: time,
                    dts: time,
                    duration: 10_000,
                    skip_start: 0,
                    skip_end: 0,
                    is_key: true,
                    is_len_guessed: false,
                };
                let frame = Parsed::Frame(TrackKind::Sound, frame);
                self.buffer.take(frame).unwrap();
                self.frames += 480;
            }
        }

        /// The next `frames` are never given.
        fn leave_out(&mut self, frames: u64) {
            self.frames += frames;
            self.is_first = true;
        }
    }

    /// Something happens as somebody has found that there is no more.
    struct Meanwhile(Box<dyn Demuxer>, Option<Box<dyn FnOnce() + Send>>);

    impl Demuxer for Meanwhile {
        fn audio(&self) -> Option<&AudioTrack> {
            self.0.audio()
        }

        fn played_at(&self) -> Option<u32> {
            self.0.played_at()
        }

        fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
            let packet = self.0.next_packet()?;
            if packet.is_none()
                && let Some(meanwhile) = self.1.take()
            {
                meanwhile();
            }
            Ok(packet)
        }

        fn is_waiting(&self) -> bool {
            self.0.is_waiting()
        }

        fn seek(&mut self, to: u64) -> Result<Sought, Error> {
            self.0.seek(to)
        }
    }

    #[derive(Clone, Default)]
    struct Told(Arc<Mutex<Vec<PlayerEvent>>>);

    impl Told {
        fn take(&self) -> Vec<PlayerEvent> {
            std::mem::take(&mut self.0.lock().unwrap())
        }
    }

    impl PlayerClient for Told {
        fn event(&self, _: u32, event: PlayerEvent) {
            self.0.lock().unwrap().push(event);
        }
    }

    /// A player that nobody hears, with no thread but the test's, of what a page
    /// gives.
    fn given() -> (Player, Given, Told) {
        let (given, told) = (Given::of(ChunkDemuxer::new()), Told::default());
        let player = Player::of_chunks(
            given.chunks.clone(),
            Arc::new(NoSinks),
            None,
            &MediaThreads::new(0),
            Box::new(told.clone()),
        );
        (player, given, told)
    }

    /// Whether there is something to do for its `Media` thread, and all of it is
    /// done.
    fn works_now(player: &Player) -> bool {
        let is_to = player.0.lock().working;
        if is_to {
            Arc::clone(&player.0).work();
            assert!(!player.0.lock().working);
        }
        is_to
    }

    const METADATA: PlayerEvent = PlayerEvent::Metadata {
        duration: None,
        video: None,
        has_sound: true,
    };

    #[test]
    fn what_a_page_gives_later_is_not_waited_for() {
        let (player, mut given, told) = given();
        // No thread is kept, nor taken for nothing.
        assert!(works_now(&player));
        assert_eq!(told.take(), [METADATA]);
        player.play();
        assert!(works_now(&player));
        assert!(!works_now(&player));
        assert_eq!(told.take(), []);

        given.give(14_400);
        player.loaded();
        assert!(works_now(&player));
        // It has played for as long as that is.
        assert_eq!(player.position(TimeTicks::now()), 0.3);
        let current = PlayerEvent::Ready(Ready::Current);
        let future = PlayerEvent::Ready(Ready::Future);
        assert_eq!(told.take(), [current, future, current]);
        player.loaded();
        assert!(works_now(&player));
        assert_eq!(told.take(), []);

        // With less than it takes to start it is there, but waits.
        given.give(4_800);
        player.loaded();
        assert!(works_now(&player));
        assert_eq!(player.position(TimeTicks::now()), 0.3);
        assert_eq!(told.take(), []);
        given.chunks.end_of_stream();
        player.loaded();
        assert!(works_now(&player));
        assert_eq!(player.position(TimeTicks::now()), 0.4);
        // How long it is is the page's to say.
        let ready = PlayerEvent::Ready(Ready::Enough);
        let told = told.take();
        assert!(matches!(told[..], [first, PlayerEvent::Ended { .. }] if first == ready));
    }

    /// It doesn't play, so nothing but what comes has it read on.
    #[test]
    fn it_reads_on_though_there_is_half_of_enough() {
        let (player, mut given, told) = given();
        given.give(14_400);
        player.loaded();
        assert!(works_now(&player));
        let future = PlayerEvent::Ready(Ready::Future);
        assert_eq!(told.take().last(), Some(&future));
        given.give(9_600);
        player.loaded();
        assert!(works_now(&player));
        assert_eq!(told.take(), [PlayerEvent::Ready(Ready::Enough)]);
        // It wants no more.
        given.give(4_800);
        player.loaded();
        assert!(!works_now(&player));
    }

    #[test]
    fn what_it_is_is_not_known_before_the_page_says_so() {
        let chunks = ChunkDemuxer::new();
        let told = Told::default();
        let threads = MediaThreads::new(0);
        let client = Box::new(told.clone());
        let player = Player::of_chunks(chunks.clone(), Arc::new(NoSinks), None, &threads, client);
        assert!(works_now(&player));
        // It isn't asked again for nothing.
        player.set_preload(Preload::Auto);
        player.play();
        assert!(!works_now(&player));
        assert_eq!(told.take(), []);
        let mut given = Given::of(chunks);
        given.give(480);
        player.loaded();
        assert!(works_now(&player));
        assert_eq!(told.take(), [METADATA, PlayerEvent::Ready(Ready::Current)]);
    }

    #[test]
    fn a_page_goes_on_after_the_end() {
        let (player, mut given, told) = given();
        let ended = |told: &Told| {
            let is_end = |event: &PlayerEvent| matches!(event, PlayerEvent::Ended { .. });
            told.take().iter().filter(|event| is_end(event)).count()
        };
        given.give(4_800);
        given.chunks.end_of_stream();
        player.play();
        assert!(works_now(&player));
        assert_eq!(ended(&told), 1);
        // That it is told of nothing new changes nothing.
        player.loaded();
        assert!(!works_now(&player));
        assert_eq!((player.position(TimeTicks::now()), ended(&told)), (0.1, 0));

        // It waits there, as it would if it had never been the end.
        given.chunks.reopen();
        player.loaded();
        assert!(works_now(&player));
        assert_eq!(player.position(TimeTicks::now()), 0.1);
        assert_eq!(told.take(), [PlayerEvent::Ready(Ready::Current)]);
        given.give(14_400);
        player.loaded();
        assert!(works_now(&player));
        assert_eq!(player.position(TimeTicks::now()), 0.4);

        // And if the page has it paused by then.
        given.chunks.end_of_stream();
        player.loaded();
        assert!(works_now(&player));
        assert_eq!(ended(&told), 1);
        player.pause();
        given.chunks.reopen();
        player.loaded();
        assert!(works_now(&player));
        assert_eq!(told.take(), [PlayerEvent::Ready(Ready::Current)]);
        given.give(14_400);
        player.loaded();
        assert!(works_now(&player));
        assert_eq!(player.position(TimeTicks::now()), 0.4);
        player.play();
        given.chunks.end_of_stream();
        player.loaded();
        assert!(works_now(&player));
        assert_eq!((player.position(TimeTicks::now()), ended(&told)), (0.7, 1));
    }

    /// Only its end isn't there any more, and it isn't there yet.
    #[test]
    fn a_page_goes_on_before_the_end_is_heard() {
        let (player, mut given, told) = given();
        given.give(9_600);
        given.chunks.end_of_stream();
        assert!(works_now(&player));
        assert_eq!(player.0.lock().end, Some(9_600));
        assert!(told.take().ends_with(&[PlayerEvent::Ready(Ready::Enough)]));
        given.chunks.reopen();
        given.give(480);
        player.loaded();
        assert!(works_now(&player));
        let state = player.0.lock();
        assert_eq!((state.end, state.decoded.end()), (None, 10_080));
        assert_eq!(told.take(), []);
    }

    /// The page seeks: it may have taken out what is there first.
    #[test]
    fn what_a_page_gives_does_not_go_on_from_its_start_by_itself() {
        let (player, mut given, _) = given();
        given.give(9_600);
        given.chunks.end_of_stream();
        player.set_loop(true);
        assert!(works_now(&player));
        assert_eq!(player.0.lock().end, Some(9_600));
        player.set_loop(true);
        assert_eq!(player.0.lock().end, Some(9_600));
    }

    /// Silence is made only of what is missing for less than a frame or two.
    #[test]
    fn it_waits_where_something_is_missing() {
        let (player, mut given, told) = given();
        given.give(14_400);
        given.leave_out(9_600);
        given.give(14_400);
        player.play();
        assert!(works_now(&player));
        assert_eq!(player.position(TimeTicks::now()), 0.3);
        // It doesn't help that there is no more after that.
        given.chunks.end_of_stream();
        player.loaded();
        assert!(works_now(&player));
        assert_eq!(player.position(TimeTicks::now()), 0.3);
        assert!(told.take().ends_with(&[PlayerEvent::Ready(Ready::Current)]));
        given.chunks.reopen();
        (given.frames, given.is_first) = (14_400, true);
        given.give(9_600);
        given.chunks.end_of_stream();
        player.loaded();
        assert!(works_now(&player));
        assert_eq!(player.position(TimeTicks::now()), 0.8);
        assert!(matches!(told.take()[..], [.., PlayerEvent::Ended { .. }]));
    }

    #[test]
    fn what_comes_as_it_is_found_missing_is_there() {
        let (player, mut given, _) = given();
        given.give(480);
        let chunks = given.chunks.clone();
        let (player, given) = (Arc::new(player), Arc::new(Mutex::new(given)));
        let mut meanwhile = Some({
            let (player, given) = (Arc::clone(&player), Arc::clone(&given));
            Box::new(move || {
                given.lock().unwrap().give(960);
                player.loaded();
            }) as Box<dyn FnOnce() + Send>
        });
        player.0.lock().reader = Some(TrackReader::New(Box::new(move || {
            let demuxer = chunks.demuxer(Tracks::Sound)?;
            let meanwhile = meanwhile.take();
            Ok(demuxer.map(|demuxer| Box::new(Meanwhile(demuxer, meanwhile)) as _))
        })));
        assert!(works_now(&player));
        assert_eq!(player.0.lock().decoded.end(), 1_440);
        assert!(player.0.lock().is_dry());
    }

    #[test]
    fn where_it_is_sent_there_may_be_more() {
        let (player, mut given, _) = given();
        given.give(480);
        assert!(works_now(&player));
        assert!(!works_now(&player));
        player.seek(1.0);
        assert!(works_now(&player));
        assert!(!works_now(&player));
        given.leave_out(47_520);
        given.give(480);
        player.loaded();
        assert!(works_now(&player));
        assert_eq!(player.0.lock().decoded.end(), 48_480);
        // That can be anywhere.
        assert_eq!(player.reach(), Some((0.0, 1.01)));
    }

    #[test]
    fn what_is_not_there_yet_is_looked_for_when_the_rest_is_over() {
        let (player, mut given, _) = given();
        given.give(14_400);
        player.play();
        let sleeps = works(&player, &mut reader_of(&player));
        let left = 14_400.0 - player.0.lock().heard;
        assert_eq!(sleeps, duration_of(left, 48_000));
    }

    /// Its time goes on while its thread does nothing but watch it.
    #[test]
    fn what_comes_while_there_is_some_is_read_then() {
        let (player, mut given, _) = given();
        // A bit less than is read ahead.
        given.give(91_200);
        player.play();
        std::thread::scope(|scope| {
            scope.spawn(|| Arc::clone(&player.0).work());
            while !player.0.lock().is_dry() {
                std::thread::yield_now();
            }
            given.give(4_800);
            player.loaded();
            while player.0.lock().decoded.end() < 96_000 {
                std::thread::yield_now();
            }
            // It wasn't left to when all that was there is over.
            assert!(player.position(TimeTicks::now()) < 1.9);
            // It has nothing to watch then.
            player.pause();
            player.seek(0.0);
        });
    }

    /// Nor what comes after it was said that nothing does.
    #[test]
    fn what_comes_after_the_end_is_read_while_there_is_some() {
        let (player, mut given, _) = given();
        given.give(91_200);
        given.chunks.end_of_stream();
        player.play();
        std::thread::scope(|scope| {
            scope.spawn(|| Arc::clone(&player.0).work());
            while player.0.lock().end.is_none() {
                std::thread::yield_now();
            }
            given.chunks.reopen();
            given.give(4_800);
            player.loaded();
            while player.0.lock().decoded.end() < 96_000 {
                std::thread::yield_now();
            }
            assert!(player.position(TimeTicks::now()) < 1.9);
            player.pause();
            player.seek(0.0);
        });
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
