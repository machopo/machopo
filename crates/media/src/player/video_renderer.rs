//! A player's pictures (Chromium's `media::VideoRendererImpl`): a thread of their
//! own has them decoded ahead, and tells the sink which come next and when, by the
//! clock of the sound.
//!
//! Which there are, and which is seen, is behind the player's lock
//! ([`VideoRendererAlgorithm`]). The decoder and the sink are the thread's alone,
//! and it doesn't hold that lock while it waits for them.

use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::time::Duration;

use gfx::Size;
use ipc::TimeTicks;

use super::{PlayerEvent, Preload, Shared, State};
use crate::Error;
use crate::audio_clock::{duration_of, frames};
use crate::packet_times::time_of;
use crate::video::{VideoConfig, VideoInfo, VideoPacket};
use crate::video_decoder::{
    NoDecoder, Received, Sent, VideoDecoder, VideoDecoderError, VideoDecoderFactory, Wake,
};
use crate::video_frame::VideoFrame;
use crate::video_image::GpuImage;
use crate::video_renderer_algorithm::{Coded, MOST_READY, VideoRendererAlgorithm};
use crate::video_sink::{VideoEvent, VideoOutput, VideoSink, VideoSource};

/// A picture, and from when on it is seen.
type Shown = (Arc<VideoFrame>, TimeTicks);

/// Nobody sees whether a picture comes so much sooner or later: a screen shows a
/// new one every few milliseconds at most.
const NEAR: Duration = Duration::from_millis(1);

/// For how long nobody waits for another picture before the decoder is let go of:
/// it may have a lot of memory, and pictures that nobody sees cost as much as
/// others. Who comes back sooner notices nothing. (Chromium keeps one that is
/// paused for 15 seconds, and Firefox for 5.)
const LEFT: Duration = Duration::from_secs(10);

/// How many times in a row the process may go that has the decoder, before that has
/// given a picture, and another is waited for: it may be for what is in the file that
/// it goes. (Firefox's `media.rdd-process.max-crashes`.)
const MOST_GONE: u32 = 2;

/// The pictures of a file that has some, if anybody is to see them.
pub(super) struct Video {
    pub(super) pictures: VideoRendererAlgorithm,
    /// None while its thread has it.
    worker: Option<Worker>,
    /// It has a `VideoDecoder` thread, or waits for one.
    working: bool,
    /// The decoder waits for a packet that hasn't been read.
    needs_packet: bool,
    /// The sink has none of them any more.
    is_lost: bool,
    /// What the sink shows is on the screen.
    is_on_screen: bool,
    /// Since when nobody waits for another picture.
    left_at: Option<TimeTicks>,
    /// How large the one is that is seen, upright.
    size: Size,
}

/// What a `VideoDecoder` thread works with.
struct Worker {
    sink: Option<Box<dyn VideoSink>>,
    /// What the sink was told last.
    told: Vec<Shown>,
    decoder: Option<Box<dyn VideoDecoder>>,
    /// What that one decodes.
    config: Option<Arc<VideoConfig>>,
    /// Of its pictures, and those of others before it, the ones that script may have, the
    /// oldest first.
    given: Vec<Weak<GpuImage>>,
    /// What is tried before the one of this process, in this order.
    decoders: Vec<Arc<dyn VideoDecoderFactory>>,
    /// Which of them the decoder is of, if it is of any.
    made_by: Option<usize>,
    /// What makes the one of this process.
    own: Arc<dyn VideoDecoderFactory>,
    /// There is no decoder till there is a process that has one: this is called once
    /// that may be so, for as long as it is kept.
    waits: Option<Wake>,
    /// How many times such a process has gone since a decoder gave a picture.
    gone: u32,
    answer: Answer,
    /// What the decoder didn't take.
    unsent: Option<Arc<Coded>>,
    /// The decoder takes no packet before it is reset.
    is_finished: bool,
}

/// What a decoder said last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    /// Something that isn't so any more.
    None,
    NeedsPacket,
    /// It wakes its thread once it has another answer.
    Working,
    /// The same, and it takes no packet until then.
    Full,
}

/// What a `VideoDecoder` thread does next.
enum Step {
    OpenSink,
    /// What the sink is told.
    Show(Vec<Shown>),
    OpenDecoder,
    CloseDecoder,
    Reset,
    Receive,
    Send,
    Finish,
    /// Until then, or until it is woken.
    Wait {
        until: Option<TimeTicks>,
        needs_packet: bool,
    },
    /// There is nothing to do for now, or before then.
    Rest {
        until: Option<TimeTicks>,
    },
}

/// Has a player's `VideoDecoder` thread look again at what there is to do.
#[derive(Default)]
pub(super) struct Signal {
    rung: Mutex<bool>,
    changed: Condvar,
}

impl Signal {
    fn ring(&self) {
        *self.rung.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.changed.notify_one();
    }

    /// Until it is rung, if it wasn't since the last time; and no longer than
    /// `most`.
    fn wait(&self, most: Option<Duration>) {
        let rung = self.rung.lock().unwrap_or_else(PoisonError::into_inner);
        let not_yet = |rung: &mut bool| !*rung;
        let mut rung = if let Some(most) = most {
            let waited = self.changed.wait_timeout_while(rung, most, not_yet);
            waited.unwrap_or_else(PoisonError::into_inner).0
        } else {
            let waited = self.changed.wait_while(rung, not_yet);
            waited.unwrap_or_else(PoisonError::into_inner)
        };
        *rung = false;
    }
}

impl Video {
    pub(super) fn new(config: VideoConfig, output: &VideoOutput) -> Self {
        Self {
            size: VideoInfo::of(&config).size,
            pictures: VideoRendererAlgorithm::new(config),
            worker: Some(Worker {
                sink: None,
                told: Vec::new(),
                decoder: None,
                config: None,
                given: Vec::new(),
                decoders: output.decoders.clone(),
                made_by: None,
                own: Arc::clone(&output.own),
                waits: None,
                gone: 0,
                answer: Answer::None,
                unsent: None,
                is_finished: false,
            }),
            working: false,
            needs_packet: false,
            is_lost: false,
            is_on_screen: false,
            left_at: None,
        }
    }

    /// When its decoder is let go of if nobody comes, if that is still to come at
    /// `now`.
    fn rests_at(&self, now: TimeTicks) -> Option<TimeTicks> {
        let at = self.left_at?.checked_add(LEFT);
        at.filter(|at| *at > now)
    }

    /// All that comes from now on is from elsewhere.
    pub(super) fn restart(&mut self) {
        self.pictures.restart();
        self.needs_packet = false;
    }

    /// Whether one that is seen before `time` can't be decoded without a packet
    /// that hasn't been read.
    pub(super) fn needs_packet_by(&self, time: Duration) -> bool {
        let is_there = self.pictures.read_to().is_some();
        let ready_to = self.pictures.ready_to();
        self.needs_packet && is_there && ready_to.is_none_or(|ready_to| ready_to < time)
    }

    pub(super) fn push(&mut self, packet: VideoPacket) {
        self.pictures.push(packet);
        self.needs_packet = false;
    }
}

/// All of this may take as long as it takes to decode a picture, or longer.
impl Worker {
    /// Another decoder. Returns how many of its pictures others may have, and
    /// whether it may be lost; or none, if it has to wait for one.
    fn open_decoder(
        &mut self,
        config: Arc<VideoConfig>,
        signal: &Arc<Signal>,
    ) -> Result<Option<(usize, bool)>, Error> {
        // There may be only so many at a time.
        self.decoder = None;
        let signal = Arc::clone(signal);
        let wake: Wake = Arc::new(move || signal.ring());
        let is_own = self.own.can_decode(&config);
        let mut made = None;
        for (at, factory) in self.decoders.iter().enumerate() {
            match factory.create(&config, Arc::clone(&wake)) {
                Ok(decoder) => {
                    made = Some((at, decoder));
                    break;
                }
                // It isn't waited for where there is one that never goes.
                Err(NoDecoder::Yet) if !is_own => {
                    self.waits = Some(wake);
                    return Ok(None);
                }
                Err(NoDecoder::Yet | NoDecoder::Never(_)) => {}
            }
        }
        self.made_by = made.as_ref().map(|(at, _)| *at);
        let may_be_lost = made.is_some();
        let decoder = match made {
            Some((_, decoder)) => decoder,
            None => self.own.create(&config, wake).map_err(|none| match none {
                NoDecoder::Never(error) => error,
                NoDecoder::Yet => Error::NotSupported,
            })?,
        };
        let most_held = decoder.most_held();
        (self.decoder, self.config) = (Some(decoder), Some(config));
        self.forget();
        Ok(Some((most_held, may_be_lost)))
    }

    /// The decoder has nothing by now.
    fn forget(&mut self) {
        self.answer = Answer::None;
        self.unsent = None;
        self.is_finished = false;
    }

    fn reset(&mut self) {
        self.forget();
        if let Some(decoder) = &mut self.decoder {
            decoder.reset();
        }
    }

    fn receive(&mut self) -> Result<Option<VideoFrame>, VideoDecoderError> {
        self.make_room();
        let received = self.decoder.as_mut().map(|decoder| decoder.receive());
        match received.transpose().map_err(|error| self.failed(error))? {
            Some(Received::Picture(frame)) => {
                self.gone = 0;
                self.given
                    .extend(frame.gpu_image.as_ref().map(Arc::downgrade));
                return Ok(Some(frame));
            }
            Some(Received::NeedsPacket) => self.answer = Answer::NeedsPacket,
            Some(Received::Working) => self.answer = Answer::Working,
            None => {}
        }
        Ok(None)
    }

    /// Sees to it that script leaves the decoder as many pictures as it takes to go
    /// on: of those that only script has any more, and that weren't drawn yet, the
    /// oldest are copied.
    fn make_room(&mut self) {
        let Some(decoder) = &self.decoder else {
            return;
        };
        // Those that are ready, and one that the sink hasn't let go of yet.
        let most = decoder.most_held().saturating_sub(MOST_READY + 1);
        self.given
            .retain(|image| image.upgrade().is_some_and(|image| !image.is_copied()));
        let given = self.given.iter().filter_map(Weak::upgrade);
        let kept: Vec<_> = given.filter(|image| image.is_last()).collect();
        for image in kept.iter().take(kept.len().saturating_sub(most)) {
            if image.copy().is_none() {
                tracing::debug!("a picture that script has is lost");
            }
        }
    }

    fn send(&mut self, packet: Arc<Coded>) -> Result<(), VideoDecoderError> {
        let sent = self.decoder.as_mut().map(|decoder| decoder.send(&packet));
        match sent.transpose().map_err(|error| self.failed(error))? {
            Some(Sent::Taken) => self.answer = Answer::None,
            Some(Sent::Full) => {
                self.unsent = Some(packet);
                self.answer = Answer::Full;
            }
            None => {}
        }
        Ok(())
    }

    fn finish(&mut self) {
        self.is_finished = true;
        self.answer = Answer::None;
        if let Some(decoder) = &mut self.decoder {
            decoder.finish();
        }
    }

    /// The decoder is of no use any more.
    fn failed(&mut self, error: VideoDecoderError) -> VideoDecoderError {
        self.decoder = None;
        let made_by = self.made_by.take();
        match (error, made_by) {
            (VideoDecoderError::Lost, Some(at)) => {
                // Another one of the same would be too, most likely; and those before it
                // had none.
                self.decoders.drain(..=at);
            }
            (VideoDecoderError::Gone, Some(_)) => {
                self.gone = self.gone.saturating_add(1);
                let config = self.config.as_ref();
                let is_own = config.is_some_and(|config| self.own.can_decode(config));
                if is_own || self.gone > MOST_GONE {
                    self.decoders.clear();
                }
            }
            (VideoDecoderError::Lost | VideoDecoderError::Gone, None)
            | (VideoDecoderError::File(_), _) => {}
        }
        error
    }
}

impl State {
    /// Where it is at `now` for those who see it. It is that for those who hear it:
    /// after a pause the sound goes on for a moment, which the page isn't told.
    fn seen_at(&self, now: TimeTicks) -> Duration {
        let position = if let Some(position) = self.out_by(now) {
            position
        } else if self.sink.is_none() {
            // That is where the sound has stopped.
            self.algorithm.position()
        } else {
            self.heard
        };
        duration_of(position.max(self.heard), self.rate())
    }

    /// How many frames of the track there are until `time`.
    fn frames_by(&self, time: Duration) -> f64 {
        time.as_secs_f64() * f64::from(self.rate())
    }

    /// When a picture is seen that is of `time`, if that is known.
    pub(super) fn due_at(&self, time: Duration) -> Option<TimeTicks> {
        let position = self.frames_by(time);
        // From there on it may have to wait for the file.
        if position >= frames(self.there()) {
            return None;
        }
        let frame = self.timeline.frame_at(position)?;
        self.clock.as_ref()?.time_at(frame)
    }

    /// Sees to whether anybody waits for another picture at `now`: while they are
    /// played on the screen, and until the one is there with which it goes on.
    pub(super) fn see_who_watches(&mut self, now: TimeTicks) {
        let is_played = self.playing && self.over.is_none();
        if let Some(video) = &mut self.video {
            let is_watched = is_played && video.is_on_screen || !video.pictures.is_found();
            let left_at = video.left_at.unwrap_or(now);
            video.left_at = (!is_watched).then_some(left_at);
        }
    }

    /// Somebody has a look at the pictures at `now`, who may do so again: if they are
    /// played, they are decoded for as long as if they had been on the screen until
    /// now. Whether they weren't any more.
    pub(super) fn is_looked_at(&mut self, now: TimeTicks) -> bool {
        let is_played = self.playing && self.over.is_none();
        let Some(video) = self.video.as_mut().filter(|_| is_played) else {
            return false;
        };
        let has_rested = video.left_at.is_some() && video.rests_at(now).is_none();
        if let Some(left_at) = &mut video.left_at {
            *left_at = now;
        }
        has_rested
    }

    /// The picture that is seen `at` that time, if it is known.
    pub(super) fn picture_at(&self, at: TimeTicks) -> Option<Arc<VideoFrame>> {
        let time = self.seen_at(at);
        let mut seen = self.video.as_ref()?.pictures.seen();
        // What is due by now, or what the sink was told to show by then: for that
        // the sound needn't have been given out yet.
        let is_due = |one: &&Arc<VideoFrame>| {
            one.time <= time || self.due_at(one.time).is_some_and(|due| due <= at)
        };
        let first = seen.next()?;
        let last = seen.take_while(is_due).last();
        Some(Arc::clone(last.unwrap_or(first)))
    }

    /// When a picture is seen in its file that is of `time`.
    pub(super) fn in_file(&self, time: Duration) -> Duration {
        // The last of a round is seen until the first of the next is there.
        let rounds = [self.round_before, self.round].into_iter();
        let starts = rounds.chain(self.turns.iter().copied());
        let start = starts
            .map(|start| time_of(start, self.rate()))
            .take_while(|start| *start <= time)
            .last();
        time.saturating_sub(start.unwrap_or_default())
    }

    /// Whether pictures are decoded at `now`: for somebody, or since it would take
    /// too long to go on without.
    pub(super) fn needs_decoder(&self, video: &Video, now: TimeTicks) -> bool {
        let is_waited_for = video.left_at.is_none() || video.rests_at(now).is_some();
        is_waited_for || video.pictures.is_far_from_key(self.seen_at(now))
    }

    /// Whether time goes on, whatever pictures are ready.
    fn is_running(&self) -> bool {
        self.playing && !self.hold
    }

    /// Whether it plays, or is to be able to at once.
    fn is_to_play(&self) -> bool {
        self.playing || self.preload == Preload::Auto
    }

    /// Whether the pictures' thread has to look again once there is more of the
    /// file.
    pub(super) fn pictures_wait(&self) -> bool {
        let Some(video) = &self.video else {
            return false;
        };
        let pictures = &video.pictures;
        let is_known = |last| self.frames_by(last) < frames(self.there());
        let are_known = pictures.is_found() && pictures.ready_to().is_none_or(is_known);
        // It may have thought that there are no more. And while it has nothing to do,
        // somebody else has to forget what is over.
        video.needs_packet || pictures.is_over() || !are_known || !video.working
    }
}

impl Shared {
    /// Whether tracks like `config` are decoded, as far as is known before they are.
    pub(super) fn can_decode(&self, config: &VideoConfig) -> bool {
        let output = self.video.as_ref();
        output.is_none_or(|output| output.can_decode(config))
    }

    /// Something has changed that the pictures go by.
    pub(super) fn see_to_pictures(self: &Arc<Self>, state: &mut State) {
        let now = TimeTicks::now();
        state.see_who_watches(now);
        let time = state.seen_at(now);
        let Some(video) = &mut state.video else {
            return;
        };
        if video.working {
            self.signal.ring();
            return;
        }
        video.pictures.forget_passed(time);
        let video = state.video.as_ref();
        let worker = video.and_then(|video| video.worker.as_ref());
        match worker.map(|worker| next_step(state, worker, now)) {
            None | Some(Step::Rest { until: None }) => {}
            Some(Step::Rest { until: Some(until) }) => self.rest_until(until),
            Some(_) => self.start_pictures(state),
        }
    }

    /// The pictures' thread looks again then, whatever happens.
    fn rest_until(self: &Arc<Self>, until: TimeTicks) {
        self.threads.pictures.start_later(Arc::clone(self), until);
    }

    fn start_pictures(self: &Arc<Self>, state: &mut State) {
        if let Some(video) = &mut state.video {
            video.working = true;
            let pool = &self.threads.pictures;
            pool.start(Arc::clone(self), state.playing);
        }
    }

    /// The player is gone. The thread that has the decoder ends it, or another one,
    /// as that may take a while.
    pub(super) fn close_pictures(self: &Arc<Self>, state: &mut State) {
        match &state.video {
            Some(video) if video.working => self.signal.ring(),
            Some(_) => self.start_pictures(state),
            None => {}
        }
    }

    /// On a `VideoDecoder` thread: until there is nothing to do for now.
    pub(crate) fn work_on_pictures(self: Arc<Self>) {
        let mut state = self.lock();
        let Some(mut worker) = state.video.as_mut().and_then(|video| {
            let worker = video.worker.take();
            video.working |= worker.is_some();
            worker
        }) else {
            return;
        };
        while !state.closed {
            let now = TimeTicks::now();
            self.look(&mut state, now);
            state = self.answer(state);
            state = match next_step(&state, &worker, now) {
                Step::OpenSink => {
                    drop(state);
                    let source = Arc::new(Source(Arc::clone(&self)));
                    let output = self.video.as_ref();
                    worker.sink = output.and_then(|output| output.sinks.create(source));
                    let mut state = self.lock();
                    if worker.sink.is_none() {
                        // It is played without them.
                        state.video = None;
                        self.settle(&mut state);
                        drop(self.answer(state));
                        return;
                    }
                    state
                }
                Step::Show(pictures) => {
                    if let Some(video) = &mut state.video {
                        video.is_lost = false;
                    }
                    drop(state);
                    if let Some(sink) = &mut worker.sink {
                        sink.show(&pictures);
                    }
                    worker.told = pictures;
                    self.lock()
                }
                Step::OpenDecoder => {
                    let config = state.video.as_ref();
                    let config = config.map(|video| Arc::clone(video.pictures.config()));
                    drop(state);
                    let opened = config.map(|config| worker.open_decoder(config, &self.signal));
                    let mut state = self.lock();
                    let time = state.seen_at(TimeTicks::now());
                    match (opened, &mut state.video) {
                        (Some(Ok(Some((most_held, may_be_lost)))), Some(video)) => {
                            let pictures = &mut video.pictures;
                            pictures.set_decoder(most_held, may_be_lost, time);
                        }
                        (Some(Err(error)), _) => self.fail(&mut state, error),
                        _ => {}
                    }
                    state
                }
                Step::CloseDecoder => {
                    if let Some(video) = &mut state.video {
                        video.pictures.rest();
                    }
                    drop(state);
                    worker.decoder = None;
                    // The sink may still have others: it is told the one again.
                    worker.told.clear();
                    self.lock()
                }
                Step::Reset => {
                    if let Some(video) = &mut state.video {
                        video.pictures.resets_decoder();
                    }
                    drop(state);
                    worker.reset();
                    self.lock()
                }
                Step::Receive => {
                    drop(state);
                    let received = worker.receive();
                    let mut state = self.lock();
                    self.received(&mut state, &worker, received);
                    state
                }
                Step::Send => {
                    let time = state.seen_at(now);
                    let video = state.video.as_mut();
                    let next = || video?.pictures.next_packet(time);
                    let packet = worker.unsent.take().or_else(next);
                    drop(state);
                    let sent = packet.map_or(Ok(()), |packet| worker.send(packet));
                    let mut state = self.lock();
                    if let Err(error) = sent {
                        self.decoder_failed(&mut state, error);
                    }
                    state
                }
                Step::Finish => {
                    drop(state);
                    worker.finish();
                    self.lock()
                }
                Step::Wait {
                    until,
                    needs_packet,
                } => {
                    if let Some(video) = &mut state.video {
                        video.needs_packet = needs_packet;
                    }
                    if needs_packet && state.working {
                        // It may sleep until less is left of what it has read.
                        self.sought.notify_all();
                    } else if needs_packet {
                        self.start(&mut state);
                    }
                    drop(state);
                    let most = until.map(|until| until.saturating_since(now));
                    self.signal.wait(most);
                    // It may be that which it was woken for.
                    worker.waits = None;
                    if matches!(worker.answer, Answer::Working | Answer::Full) {
                        worker.answer = Answer::None;
                    }
                    self.lock()
                }
                Step::Rest { until } => {
                    if let Some(video) = &mut state.video {
                        video.working = false;
                        video.worker = Some(worker);
                    }
                    if let Some(until) = until {
                        self.rest_until(until);
                    }
                    return;
                }
            };
        }
        // Not with the lock held: a decoder may still be at work.
        let video = state.video.take();
        drop(state);
        drop((worker, video));
    }

    /// Sees to what follows from the time, which is `now`.
    fn look(self: &Arc<Self>, state: &mut State, now: TimeTicks) {
        let (time, is_running) = (state.seen_at(now), state.is_running());
        let Some(video) = &mut state.video else {
            return;
        };
        video.pictures.advance(time, is_running);
        let seen = video.pictures.seen().next();
        let size = seen.map(|one| one.shown_size());
        if let Some(size) = size.filter(|size| *size != video.size) {
            video.size = size;
            self.tell(state, PlayerEvent::Resized(size));
        }
        self.settle(state);
    }

    /// What `worker`'s decoder answered, asked for a picture.
    fn received(
        self: &Arc<Self>,
        state: &mut State,
        worker: &Worker,
        received: Result<Option<VideoFrame>, VideoDecoderError>,
    ) {
        let video = state.video.as_mut();
        // If it was sent elsewhere meanwhile, this is of where it was.
        let video = video.filter(|video| !video.pictures.needs_reset());
        match received {
            Ok(Some(frame)) => {
                if let Some(video) = video {
                    video.pictures.came(frame);
                }
            }
            Ok(None) => {
                let is_drained = worker.is_finished && worker.answer == Answer::NeedsPacket;
                if let Some(video) = video.filter(|_| is_drained) {
                    video.pictures.drained();
                }
            }
            Err(error) => self.decoder_failed(state, error),
        }
    }

    fn decoder_failed(self: &Arc<Self>, state: &mut State, error: VideoDecoderError) {
        let Some(video) = &mut state.video else {
            return;
        };
        match error {
            VideoDecoderError::Lost | VideoDecoderError::Gone => video.pictures.lost(),
            // Where it was sent meanwhile, the file may be as it should.
            VideoDecoderError::File(_) if video.pictures.needs_reset() => {}
            VideoDecoderError::File(error) => self.fail(state, error),
        }
    }
}

/// What there is to do for the pictures.
fn next_step(state: &State, worker: &Worker, now: TimeTicks) -> Step {
    let Some(video) = &state.video else {
        return Step::Rest { until: None };
    };
    if worker.sink.is_none() {
        return Step::OpenSink;
    }
    let pictures = to_show(state, video, &worker.told, now);
    if video.is_lost || !is_told(&pictures, &worker.told) {
        return Step::Show(pictures);
    }
    if state.failed || !state.needs_decoder(video, now) {
        return if worker.decoder.is_some() {
            Step::CloseDecoder
        } else {
            Step::Rest { until: None }
        };
    }
    // Until then it does, if nothing happens.
    let left = video.rests_at(now);
    let pictures = &video.pictures;
    if worker.decoder.is_some() && pictures.needs_reset() {
        return Step::Reset;
    }
    let wants_more = pictures.wants_more(state.is_to_play());
    let mut needs_packet = false;
    if wants_more {
        // What it didn't take is of what it decodes.
        let has_own = worker.unsent.is_some();
        let is_of_another = !has_own && worker.config.as_ref() != Some(pictures.config());
        let has_packet = has_own || (pictures.has_packets() && !is_of_another);
        match worker.answer {
            _ if worker.waits.is_some() => {}
            _ if worker.decoder.is_none() => return Step::OpenDecoder,
            // This one has given all that it had, and is of no more use.
            _ if is_of_another && pictures.is_drained() => return Step::OpenDecoder,
            Answer::None => return Step::Receive,
            // It has given all that it had.
            Answer::NeedsPacket if has_packet && worker.is_finished => return Step::Reset,
            Answer::NeedsPacket | Answer::Working if has_packet && !worker.is_finished => {
                return Step::Send;
            }
            Answer::NeedsPacket if !is_of_another && pictures.read_to().is_some() => {
                needs_packet = true;
            }
            Answer::NeedsPacket if !worker.is_finished => return Step::Finish,
            _ => {}
        }
    }
    let next = pictures.seen().nth(1);
    let is_still = !state.playing && state.clock.is_none();
    if (is_still || next.is_none()) && (!wants_more || pictures.is_over()) {
        return Step::Rest { until: left };
    }
    let until = next.and_then(|next| state.due_at(next.time));
    // If that has come, it waits for its sound, which is late: that isn't for long.
    let until = until.map(|until| until.max(now.checked_add(NEAR).unwrap_or(now)));
    Step::Wait {
        until: until.into_iter().chain(left).min(),
        needs_packet,
    }
}

/// What the sink is to know, which was `told` something by now: the picture that is
/// seen, since when, and those that follow, as far as it is known when.
fn to_show(state: &State, video: &Video, told: &[Shown], now: TimeTicks) -> Vec<Shown> {
    let mut seen = video.pictures.seen();
    let Some(first) = seen.next() else {
        return Vec::new();
    };
    let is_first = |(one, at): &&Shown| Arc::ptr_eq(one, first) && *at <= now;
    let since = told.iter().find(is_first).map_or(now, |(_, at)| *at);
    let next = seen.map_while(|one| Some((Arc::clone(one), state.due_at(one.time)?)));
    std::iter::once((Arc::clone(first), since))
        .chain(next)
        .collect()
}

/// Whether the sink knows of `pictures`, having been `told` the others.
fn is_told(pictures: &[Shown], told: &[Shown]) -> bool {
    if pictures.is_empty() {
        // Nothing may follow the one that is seen.
        return told.len() < 2;
    }
    // Some of those may be over since.
    let over = told.len().saturating_sub(pictures.len());
    let left = told.get(over..).unwrap_or_default();
    let is_same = |((one, at), (told, before)): (&Shown, &Shown)| {
        let off = at
            .saturating_since(*before)
            .max(before.saturating_since(*at));
        Arc::ptr_eq(one, told) && off < NEAR
    };
    left.len() == pictures.len() && pictures.iter().zip(left).all(is_same)
}

/// A player, to its sink.
struct Source(Arc<Shared>);

impl VideoSource for Source {
    fn event(&self, event: VideoEvent) {
        let mut state = self.0.lock();
        match event {
            VideoEvent::Lost => {
                if let Some(video) = &mut state.video {
                    video.is_lost = true;
                    video.pictures.gpu_was_lost();
                }
            }
            VideoEvent::Visible(is_visible) => {
                if let Some(video) = &mut state.video {
                    video.is_on_screen = is_visible;
                    video.pictures.none_follows();
                }
            }
            VideoEvent::Shown(number) => {
                if let Some(video) = &mut state.video {
                    video.pictures.was_shown(number);
                }
                return;
            }
        }
        self.0.see_to_pictures(&mut state);
    }
}
