//! A player of files that have pictures, with a speaker, a screen and decoders that
//! do what the test says.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use gfx::Size;
use ipc::TimeTicks;
use media::{
    AudioEvent, ChunkDemuxer, DataSource, Error, Jumps, MediaThreads, NoDecoder, Player,
    PlayerEvent, Preload, ReadError, Ready, Received, Rendered, Sent, Tracks, VideoConfig,
    VideoDecoder, VideoDecoderError, VideoDecoderFactory, VideoInfo, VideoPacket, VideoPixels,
    VideoRotation, Wake,
};
use protocol::audio::StopReason;

use crate::files::{Sound, data};
use crate::h264::Gray;
use crate::hardware::{HELD, Hardware, Kind, gray_of};
use crate::mp3_frames::Random;
use crate::mp4::{Index, RATE, counting, entry, mp4_box};
use crate::mp4_forms::place;
use crate::mp4_pictures::{Movie, Pictures, TICKS, look, picture_entry, shown};
use crate::player::{Kept, at_rest, far_off, player_of, playing, stopped};
use crate::player_seek::until_sought;
use crate::screen::{Screen, Shown};
use crate::speaker::{Call, Sinks, Slow, Speaker, Told, client};
use crate::video_decoder::{Ffmpegs, Seen, content, expected, expected_of_vp9, pictures};

/// How long a picture of a [`Movie`] is seen, and how many frames of its sound that
/// is.
pub(crate) const LONG: Duration = Duration::from_millis(40);
pub(crate) const FRAMES: u64 = RATE as u64 / 25;

/// What plays a file, and all that it plays it with.
pub(crate) struct Cinema {
    pub(crate) player: Player,
    pub(crate) speaker: Arc<Speaker>,
    pub(crate) screen: Arc<Screen>,
    pub(crate) told: Told,
    /// When the pictures of the file are seen, one after another.
    pub(crate) times: Vec<Duration>,
    rate: u32,
    /// How often its sound was flushed, from which frame on, and how many were asked
    /// for since.
    flushes: u32,
    from: u64,
    given: u64,
}

pub(crate) type Decoders = Option<Arc<dyn VideoDecoderFactory>>;

/// What it is made of.
pub(crate) struct Parts {
    pub(crate) source: Arc<dyn DataSource>,
    /// What it tries, in this order.
    pub(crate) decoders: Vec<Arc<dyn VideoDecoderFactory>>,
    pub(crate) own: Arc<dyn VideoDecoderFactory>,
    pub(crate) preload: Preload,
    pub(crate) threads: MediaThreads,
    pub(crate) screen: Arc<Screen>,
}

impl Parts {
    pub(crate) fn of(bytes: Vec<u8>, decoders: Decoders) -> Self {
        Self {
            source: Slow::whole(bytes),
            decoders: decoders.into_iter().collect(),
            own: Arc::new(Ffmpegs),
            preload: Preload::Auto,
            threads: MediaThreads::new(4),
            screen: Screen::new(),
        }
    }

    pub(crate) fn of_movie(movie: &Movie, hardware: &Arc<Hardware>) -> Self {
        Self::of(movie.file(Index::First), Some(hardware.clone()))
    }

    pub(crate) fn plays(self, times: Vec<Duration>, rate: u32) -> Cinema {
        self.plays_from(None, times, rate)
    }

    /// The same, of what a page gives, if there are such `chunks`.
    pub(crate) fn plays_from(
        self,
        chunks: Option<ChunkDemuxer>,
        times: Vec<Duration>,
        rate: u32,
    ) -> Cinema {
        let speaker = Speaker::new();
        let of_page = chunks.is_some();
        speaker.has_both.store(of_page, Ordering::Relaxed);
        let (client, told) = client();
        let sinks = Arc::new(Sinks(speaker.clone()));
        let video = Some(self.screen.output(self.decoders, self.own));
        let (threads, preload) = (&self.threads, self.preload);
        let player = match chunks {
            None => Player::new(self.source, sinks, video, threads, preload, client),
            Some(chunks) => Player::of_chunks(chunks, sinks, video, threads, client),
        };
        Cinema {
            player,
            speaker,
            screen: self.screen,
            told,
            times,
            rate,
            flushes: 0,
            from: 0,
            given: 0,
        }
    }
}

pub(crate) fn hardware(kind: Kind) -> Arc<Hardware> {
    Arc::new(Hardware::new(kind))
}

/// When the pictures of a movie are seen that has so many.
pub(crate) fn times(count: usize) -> Vec<Duration> {
    let mut times: Vec<_> = (0..count).map(|at| LONG * shown(at) as u32).collect();
    times.sort();
    times
}

impl Cinema {
    /// One of a movie of so many pictures, that is ready to play, and has them from a
    /// decoder that behaves as hardware does.
    fn of(count: usize) -> Self {
        Self::of_movie(&Movie::new(count))
    }

    fn of_movie(movie: &Movie) -> Self {
        let count = movie.pictures.offsets.len();
        let cinema = Parts::of_movie(movie, &hardware(Kind::Works)).plays(times(count), RATE);
        cinema.told.until(Ready::Enough);
        cinema
    }

    /// One of the file that has pictures in earnest, as `decoded`, which are 24 a
    /// second.
    fn of_file(name: &str, decoders: Decoders, decoded: &[Seen]) -> Self {
        Self::of_file_by(name, decoders.into_iter().collect(), decoded)
    }

    /// The same, where each of `decoders` is tried in turn.
    fn of_file_by(
        name: &str,
        decoders: Vec<Arc<dyn VideoDecoderFactory>>,
        decoded: &[Seen],
    ) -> Self {
        let file = media::open(Slow::whole(data(name)), Tracks::Sound).unwrap();
        let times = decoded.iter().map(|(time, _)| *time).collect();
        let mut parts = Parts::of(data(name), None);
        parts.decoders = decoders;
        let cinema = parts.plays(times, file.rate());
        cinema.told.until(Ready::Enough);
        cinema
    }

    /// Its sink was flushed, or is a new one: its first frame is `from` now.
    pub(crate) fn is_from(&mut self, flushes: u32, from: u64) {
        (self.flushes, self.from, self.given) = (flushes, from, 0);
    }

    /// The first frame that wasn't asked for.
    pub(crate) fn at(&self) -> u64 {
        self.from + self.given
    }

    /// The speaker asks for `frames`, once there are as many or no more. Returns what
    /// it gets.
    pub(crate) fn give(&mut self, frames: u64) -> (Rendered, Vec<i32>) {
        self.speaker.wait_for_source();
        loop {
            self.speaker.calls();
            match self.speaker.ask(self.flushes, frames as u32) {
                (Rendered::NotYet, _) => self.speaker.wait_for(Call::Ready),
                asked => {
                    self.given += asked.1.len() as u64;
                    return asked;
                }
            }
        }
    }

    /// All that was asked for has been heard, and the next frame comes at a time that
    /// is far off, which is returned.
    pub(crate) fn is_heard(&self) -> TimeTicks {
        let at = self.goes_on();
        // As if it were then: it doesn't go back after that.
        self.player.position(at);
        self.speaker.tell(playing(self.flushes, self.given, at));
        at
    }

    /// The next frame that is asked for comes at a time that is far off, which is
    /// returned.
    fn goes_on(&self) -> TimeTicks {
        let at = far_off();
        self.speaker.tell(playing(self.flushes, self.given, at));
        at
    }

    /// Which of its pictures is there after `frame` frames.
    fn number_at(&self, frame: u64) -> usize {
        let nanos = (frame as f64 / f64::from(self.rate) * 1e9).ceil();
        let time = Duration::from_nanos(nanos as u64);
        self.times.partition_point(|at| *at <= time).max(1) - 1
    }

    /// Waits until the picture is seen that is of the next frame, and as many follow
    /// as are ready, each at its time, if that frame comes `at` then.
    pub(crate) fn sees(&self, at: TimeTicks) {
        let seen = self.number_at(self.at());
        let after = |time: &Duration| {
            let after = time.as_secs_f64() - self.at() as f64 / f64::from(self.rate);
            (
                *time,
                at.checked_add(Duration::from_secs_f64(after)).unwrap(),
            )
        };
        let next = self.times[seen + 1..].iter().take(3);
        let next: Vec<_> = next.map(after).collect();
        self.screen.until_told(self.times[seen], &next);
    }

    /// Waits until the picture is seen that is of the next frame, and none follows.
    pub(crate) fn sees_one(&self) {
        let seen = self.times[self.number_at(self.at())];
        self.screen.until_told(seen, &[]);
    }

    /// It plays until all before `frame` is heard, each picture being seen in its
    /// turn.
    pub(crate) fn plays_to(&mut self, frame: u64) {
        while self.at() < frame {
            let step = u64::from(self.rate) / 25;
            let (rendered, _) = self.give(step.min(frame - self.at()));
            assert!(
                rendered == Rendered::All || self.at() == frame,
                "it is over"
            );
            self.sees(self.is_heard());
        }
    }

    /// And until its end.
    pub(crate) fn plays_out(&mut self) {
        while self.give(u64::from(self.rate) / 25).0 != Rendered::Last {
            self.sees(self.is_heard());
        }
        self.is_heard();
        self.stops(StopReason::Ended);
        self.told.until_ended();
        self.screen.until_told(*self.times.last().unwrap(), &[]);
    }

    /// Its decoder fell behind, and has caught up by `frame`. Until then some may be
    /// missing.
    pub(crate) fn catches_up(&mut self, frame: u64) {
        loop {
            self.is_heard();
            let time = self.times[self.number_at(self.at())];
            let has_next = |shown: &[Shown]| shown.len() == 4 && shown[1].0.time > time;
            self.screen.until(has_next);
            if self.at() >= frame {
                break;
            }
            self.give(u64::from(self.rate) / 25);
        }
        self.sees(self.is_heard());
    }

    /// Its threads have done by now, most likely, what they do of themselves: nothing
    /// has them look again but what comes next.
    pub(crate) fn settles(&self) {
        std::thread::sleep(Duration::from_millis(30));
    }

    /// Its sound has stopped, after all that was asked for.
    pub(crate) fn stops(&self, reason: StopReason) {
        self.speaker.tell(stopped(self.flushes, self.given, reason));
    }

    pub(crate) fn sought(&self, seeks: u32) {
        until_sought(&self.told, seeks, Ready::Enough);
    }
}

/// `at`, and so much later.
fn later(at: TimeTicks, by: Duration) -> TimeTicks {
    at.checked_add(by).unwrap()
}

/// Waits until the pictures' thread of each player that has these `threads`, of which
/// there is one of a kind, has nothing to do.
fn pictures_are_at_rest(threads: &MediaThreads) {
    let mut parts = Parts::of_movie(&Movie::new(1), &hardware(Kind::Works));
    (parts.preload, parts.threads) = (Preload::Metadata, threads.clone());
    let other = parts.plays(times(1), RATE);
    other.screen.until_seen(Duration::ZERO);
}

#[test]
fn the_first_picture_is_seen_before_it_plays() {
    for (preload, plays) in [
        (Preload::Metadata, false),
        (Preload::Metadata, true),
        (Preload::Auto, false),
    ] {
        let hardware = hardware(Kind::Works);
        let threads = MediaThreads::new(1);
        let mut parts = Parts::of_movie(&Movie::new(99), &hardware);
        (parts.preload, parts.threads) = (preload, threads.clone());
        let cinema = parts.plays(times(99), RATE);
        let video = VideoInfo {
            size: Size::new(320, 240),
            rotation: VideoRotation::None,
        };
        assert_eq!(
            cinema.told.next(),
            PlayerEvent::Metadata {
                duration: Some(99.0 / 25.0),
                video: Some(video),
                has_sound: true
            }
        );
        cinema.told.until(Ready::Enough);
        cinema.sees_one();
        assert_eq!(cinema.speaker.all_calls(), []);
        // One that may never play has no other decoded, and one that may has some.
        pictures_are_at_rest(&threads);
        let is_ready = if preload == Preload::Auto { 4 } else { 1 };
        assert_eq!(hardware.held(), is_ready);
        if plays {
            cinema.player.play();
            hardware.until_held(4);
        } else {
            cinema.player.set_preload(Preload::Auto);
            pictures_are_at_rest(&threads);
            assert_eq!(hardware.held(), 4);
        }
        assert_eq!(cinema.screen.seen(), [Duration::ZERO]);
    }
}

#[test]
fn each_picture_is_seen_as_its_sound_is_heard() {
    let mut cinema = Cinema::of(27);
    cinema.player.play();
    cinema.plays_out();
    assert_eq!(cinema.screen.seen(), cinema.times);
}

/// Whenever that is told anew.
#[test]
fn it_is_told_when_the_next_ones_are_seen() {
    let mut cinema = Cinema::of(99);
    cinema.player.play();
    cinema.give(FRAMES * 10);
    // Nothing comes out yet: nobody knows when it will.
    cinema.screen.until_told(Duration::ZERO, &[]);
    let next = |at, after| [1, 2, 3].map(|n: u32| (LONG * n, later(at, LONG * (n - 1) + after)));
    let at = far_off();
    cinema.speaker.tell(playing(0, 0, at));
    cinema.screen.until_told(Duration::ZERO, &next(at, LONG));
    // It turns out to be a little later, and then to be that of another frame.
    let before = cinema.screen.tells();
    for micros in 0..50 {
        // Nobody sees that.
        let at = later(at, Duration::from_micros(10 * micros));
        cinema.speaker.tell(playing(0, 0, at));
        std::thread::sleep(Duration::from_micros(100));
    }
    let at = later(at, Duration::from_millis(7));
    cinema.speaker.tell(playing(0, 0, at));
    cinema.screen.until_told(Duration::ZERO, &next(at, LONG));
    assert_eq!(cinema.screen.tells(), before + 1);
    cinema.speaker.tell(playing(0, FRAMES / 2, at));
    cinema
        .screen
        .until_told(Duration::ZERO, &next(at, LONG / 2));
}

#[test]
fn whoever_asks_has_the_picture_that_is_due() {
    let hardware = hardware(Kind::Waits);
    let mut cinema = Parts::of_movie(&Movie::new(27), &hardware).plays(times(27), RATE);
    let asks = |cinema: &Cinema, at| Some(cinema.player.picture(at)?.time);
    let now = TimeTicks::now;
    hardware.until_made(1);
    hardware.until_full();
    assert_eq!(asks(&cinema, now()), None);
    let decoding = Duration::from_millis(20);
    std::thread::sleep(decoding);
    hardware.go_on(1_000);
    cinema.told.until(Ready::Enough);
    let first = cinema.player.picture(now()).unwrap();
    assert_eq!((first.time, first.due), (Duration::ZERO, None));
    assert!(first.frame.decoding >= decoding);

    cinema.player.play();
    cinema.plays_to(FRAMES * 5);
    let at = cinema.is_heard();
    cinema.sees(at);
    // Also a little ahead, of which no sound was given yet.
    for (after, expected) in [(0, 5), (39, 5), (41, 6), (79, 6), (121, 8), (999, 8)] {
        let at = later(at, Duration::from_millis(after));
        assert_eq!(asks(&cinema, at), Some(LONG * expected), "{after}");
    }
    // Of what was heard until now, the last frame came out a frame ago.
    let next = cinema.player.picture(later(at, LONG)).unwrap();
    let due = next.due.unwrap().saturating_since(at);
    assert!(due.abs_diff(LONG) < Duration::from_millis(1), "{due:?}");
    // What was seen by then is over, whatever is asked for.
    assert_eq!(asks(&cinema, now()), Some(LONG * 5));

    // The one it is sent to isn't there yet.
    cinema.player.pause();
    cinema.stops(StopReason::Paused);
    hardware.each_waits();
    cinema.player.seek(0.8);
    assert_eq!(asks(&cinema, now()), None);
    hardware.go_on(1_000);
    cinema.sought(1);
    cinema.is_from(1, FRAMES * 20);
    assert_eq!(asks(&cinema, now()), Some(LONG * 20));
    cinema.player.play();
    cinema.plays_out();
    for at in [now(), far_off()] {
        assert_eq!(asks(&cinema, at), Some(LONG * 26));
    }
}

/// Nobody knows any more when those were due that were heard at another speed.
#[test]
fn what_is_due_after_a_change_of_speed() {
    let mut cinema =
        Parts::of_movie(&Movie::new(27), &hardware(Kind::Works)).plays(times(27), RATE);
    cinema.player.play();
    cinema.plays_to(FRAMES * 5);
    cinema.give(FRAMES * 3 / 2);
    cinema.player.set_playback_rate(2.0, true);
    cinema.give(FRAMES);
    let at = cinema.goes_on();
    let position = cinema.player.position(at);
    assert!((0.33..0.35).contains(&position), "{position}");
    assert_eq!(cinema.player.picture(at).unwrap().time, LONG * 8);
}

#[test]
fn how_many_there_were_and_nobody_has_seen() {
    let mut cinema = Cinema::of(27);
    let quality = |cinema: &Cinema| {
        let media::PlaybackQuality { total, dropped } = cinema.player.quality();
        (total, dropped)
    };
    assert_eq!(quality(&cinema), (1, 0));
    cinema.screen.has_shown(1);
    cinema.player.play();
    cinema.plays_to(FRAMES * 4);
    cinema.screen.has_shown(3);
    assert_eq!(quality(&cinema), (5, 1));

    // Nobody looks, and then somebody does.
    cinema.screen.is_seen(false);
    cinema.plays_to(FRAMES * 8);
    cinema.screen.is_seen(true);
    cinema.plays_to(FRAMES * 15);
    cinema.screen.has_shown(14);
    assert_eq!(quality(&cinema), (16, 1));
    cinema.screen.has_shown(16);
    assert_eq!(quality(&cinema), (16, 2));
}

#[test]
fn a_file_without_pictures_has_none_to_ask_for() {
    let cinema = Parts::of(data("cbr.mp3"), None).plays(Vec::new(), RATE);
    cinema.told.until(Ready::Enough);
    assert!(cinema.player.picture(TimeTicks::now()).is_none());
    assert_eq!(cinema.player.quality(), Default::default());
}

#[test]
fn what_is_seen_is_what_the_file_has() {
    let [decoded, _] = expected(&pictures().1);
    for (name, decoded) in [
        ("pictures.mp4", &decoded),
        ("pictures-fragments.mp4", &decoded),
        ("pictures.webm", &expected_of_vp9()[0]),
    ] {
        // Each one by itself, there and back, from the moment on in which it starts.
        let cinema = Cinema::of_file(name, None, decoded);
        for (seeks, at) in (1..).zip((0..48).map(|at| at * 29 % 48)) {
            let (time, expected) = &decoded[at];
            // One file says it a little too early, the other to the millisecond.
            let seconds = time.as_secs_f64().max(at as f64 / 24.0);
            cinema.player.seek(seconds);
            cinema.sought(seeks);
            let seen = cinema.screen.until_seen(*time);
            assert!(content(&seen) == *expected, "{name}, {at}");
            assert_eq!(cinema.player.position(TimeTicks::now()), seconds);
        }

        // And all of them, as it plays.
        let mut cinema = Cinema::of_file(name, None, decoded);
        cinema.player.play();
        for (time, expected) in decoded {
            cinema.plays_to((time.as_secs_f64() * f64::from(cinema.rate)).ceil() as u64);
            let seen = cinema.screen.until_seen(*time);
            assert!(content(&seen) == *expected, "{name}, {time:?}");
        }
        assert_eq!(cinema.screen.seen(), cinema.times, "{name}");
    }
}

#[test]
fn paused_the_picture_stays_with_which_its_sound_stops() {
    let threads = MediaThreads::new(1);
    let hardware = hardware(Kind::Works);
    let mut parts = Parts::of_movie(&Movie::new(99), &hardware);
    parts.threads = threads.clone();
    let mut cinema = parts.plays(times(99), RATE);
    cinema.told.until(Ready::Enough);
    cinema.player.play();
    cinema.plays_to(FRAMES * 5);
    cinema.player.pause();
    // It goes on until that has.
    cinema.sees(cinema.goes_on());
    cinema.give(FRAMES * 2 + 100);
    cinema.stops(StopReason::Paused);
    cinema.sees_one();
    assert_eq!(cinema.player.position(TimeTicks::now()), 0.2);
    // Its thread does nothing until it plays again.
    pictures_are_at_rest(&threads);
    assert_eq!(hardware.held(), 4);

    cinema.player.play();
    cinema.is_from(1, FRAMES * 7 + 100);
    cinema.plays_out();
    // It came to the seventh at once.
    cinema.times.remove(6);
    assert_eq!(cinema.screen.seen(), cinema.times);
}

/// The sound may be heard for a while yet, as it was given before that.
#[test]
fn paused_the_pictures_go_on_as_long_as_the_sound() {
    for ends in [false, true] {
        let mut cinema = Cinema::of(if ends { 9 } else { 99 });
        cinema.player.play();
        cinema.give(FRAMES * 9);
        let at = later(TimeTicks::now(), LONG * 8);
        cinema.speaker.tell(playing(0, FRAMES * 9, at));
        if ends {
            let reason = StopReason::Ended;
            cinema.speaker.tell(AudioEvent::Stopped {
                flushes: 0,
                frame: FRAMES * 9,
                at,
                reason,
            });
        }
        cinema.player.pause();
        let is_last = |shown: &[Shown]| shown[0].0.time >= LONG * 8;
        cinema.screen.until(is_last);
    }
}

#[test]
fn sent_elsewhere_the_picture_that_is_there_is_seen() {
    let mut cinema = Cinema::of(99);
    // In its middle, just before the next one, and after all of them.
    let places = [(0.5, 12), (0.039_99, 0), (0.04, 1), (3.95, 98), (9.0, 98)];
    for (seeks, (to, number)) in (1..).zip(places) {
        cinema.player.seek(to);
        cinema.sought(seeks);
        cinema.screen.until_told(LONG * number, &[]);
    }
    // As it plays, forwards and back.
    cinema.player.seek(1.0);
    cinema.player.play();
    cinema.is_from(1, FRAMES * 25);
    cinema.plays_to(FRAMES * 27);
    for (flushes, to) in [(2, 50), (3, 11), (4, 96)] {
        cinema.player.seek(to as f64 / 25.0);
        cinema.is_from(flushes, FRAMES * to);
        cinema.sees_one();
        cinema.plays_to(FRAMES * (to + 2));
    }
    cinema.plays_out();
}

/// What is seen stays until the picture is there that it was sent to, and none of
/// those is seen that it is made from.
#[test]
fn sent_elsewhere_it_waits_for_its_picture() {
    let hardware = hardware(Kind::Waits);
    let mut cinema = Parts::of_movie(&Movie::new(99), &hardware).plays(times(99), RATE);
    assert!(matches!(cinema.told.next(), PlayerEvent::Metadata { .. }));
    hardware.until_made(1);
    // It isn't ready for anything before there is one.
    assert!(cinema.told.has_none());
    // Two are kept back, as others may be seen before them.
    hardware.go_on(6);
    cinema.told.until(Ready::Enough);
    cinema.sees_one();
    cinema.player.play();
    cinema.give(FRAMES);
    let at = cinema.is_heard();
    let next = [2, 3].map(|n: u32| (LONG * n, later(at, LONG * (n - 1))));
    cinema.screen.until_told(LONG, &next);

    cinema.player.seek(2.0);
    cinema.screen.until_told(LONG, &[]);
    hardware.until_reset(1);
    cinema.is_from(1, FRAMES * 50);
    assert_eq!(cinema.speaker.ask(1, 1).0, Rendered::NotYet);
    assert!(cinema.told.has_none());
    // Of its group: the first, the fifth, the third, the ninth, the seventh, and the
    // one itself.
    hardware.go_on(6);
    cinema.sought(1);
    cinema.sees_one();
    assert_eq!(cinema.speaker.ask(1, 1).0, Rendered::NotYet, "none follows");
    hardware.go_on(100);
    cinema.plays_to(FRAMES * 53);
    let seen = [0, 1, 50, 51, 52, 53];
    assert_eq!(cinema.screen.seen(), seen.map(|at| LONG * at));
}

/// Whatever its other threads do.
#[test]
fn sent_elsewhere_nothing_follows_from_before() {
    let mut parts = Parts::of_movie(&Movie::new(99), &hardware(Kind::Works));
    let threads = MediaThreads::new(1);
    parts.threads = threads.clone();
    let mut cinema = parts.plays(times(99), RATE);
    cinema.told.until(Ready::Enough);
    cinema.player.play();
    cinema.plays_to(FRAMES * 3);
    at_rest(&threads);
    // All that may read wait for another file.
    let nothing = Slow::new(vec![0; 100], 0);
    let _other = player_of(nothing.clone(), &threads, Preload::Auto);
    nothing.until_waited_for();
    cinema.player.seek(2.0);
    cinema.screen.until_told(LONG * 3, &[]);
}

/// Its pictures come later then, or not at all, until it keeps up again.
#[test]
fn sound_does_not_wait_for_a_slow_decoder() {
    let hardware = hardware(Kind::Waits);
    let mut cinema = Parts::of_movie(&Movie::new(99), &hardware).plays(times(99), RATE);
    hardware.until_made(1);
    // It gets several at once, as it may work on them at the same time.
    hardware.until_full();
    hardware.go_on(6);
    cinema.told.until(Ready::Enough);
    cinema.player.play();
    cinema.give(FRAMES * 8);
    cinema.is_heard();
    cinema.screen.until_told(LONG * 3, &[]);
    hardware.go_on(6);
    cinema.screen.until_seen(LONG * 8);
    // As one is due that is made from no other, it goes on with that: of those before
    // it, it has only got twelve by now and a few more, but others are made from twenty.
    cinema.give(FRAMES * 32);
    cinema.is_heard();
    hardware.go_on(1_000);
    cinema.catches_up(FRAMES * 63);
    let decoded = hardware.decoded();
    let place = decoded.iter().position(|at| *at == LONG * 36);
    assert!(place.is_some_and(|place| place <= 17), "{decoded:?}");
    let seen = cinema.screen.seen();
    assert!(seen.is_sorted(), "{seen:?}");
    // Nothing had to wait for it.
    assert!(cinema.told.has_none());
    cinema.plays_to(FRAMES * 72);
}

#[test]
fn pictures_go_round_with_the_sound() {
    let [decoded, _] = expected(&pictures().1);
    // In each round their decoder has to give all it has, and to start anew.
    let mut cinema = Cinema::of_file("pictures.mp4", None, &decoded);
    cinema.player.set_loop(true);
    cinema.player.play();
    // The sound is a bit longer than they are.
    let file = media::open(Slow::whole(data("pictures.mp4")), Tracks::Sound).unwrap();
    let frames = file.sound().frames.unwrap();
    assert!(frames > u64::from(cinema.rate) * 2);
    let once = std::mem::take(&mut cinema.times);
    let starts = |round| Duration::from_micros(frames * round * 1_000_000 / u64::from(cinema.rate));
    let of_round = |start| once.iter().map(move |time| *time + start);
    cinema.times = (0..4).map(starts).flat_map(of_round).collect();
    for at in 0..144 {
        let time = cinema.times[at];
        cinema.plays_to((time.as_secs_f64() * f64::from(cinema.rate)).ceil() as u64);
        let seen = cinema.screen.until_seen(time);
        assert!(content(&seen) == decoded[at % 48].1, "{at}");
        let asked = cinema.player.picture(TimeTicks::now()).unwrap();
        assert_eq!(asked.frame.number as usize, at + 1);
        // To a microsecond, as the start of a round isn't one.
        let after = asked.time.abs_diff(once[at % 48]);
        assert!(after <= Duration::from_micros(1), "{at}: {:?}", asked.time);
        // None has begun before some of it is heard.
        let rounds = at.saturating_sub(1) / 48;
        assert_eq!(cinema.player.rounds(TimeTicks::now()), rounds as u32);
    }
    assert_eq!(cinema.screen.seen(), cinema.times[..144]);
}

/// And until the first of the next one is there, though its sound is heard.
#[test]
fn the_last_of_a_round_is_seen_in_that() {
    let hardware = hardware(Kind::Waits);
    let mut cinema = Parts::of_movie(&Movie::new(27), &hardware).plays(times(81), RATE);
    hardware.until_made(1);
    cinema.player.set_loop(true);
    // Two of the second round wait for the first of the third, which waits, too.
    hardware.go_on(55);
    cinema.told.until(Ready::Enough);
    cinema.player.play();
    cinema.plays_to(FRAMES * 50);
    cinema.give(FRAMES * 10);
    let at = cinema.is_heard();
    cinema.screen.until_told(LONG * 53, &[]);
    let seen = cinema.player.picture(at).unwrap();
    assert_eq!((seen.frame.time, seen.time), (LONG * 53, LONG * 26));
}

/// They are of the next round, as long as there is one.
#[test]
fn which_ones_follow_the_last_may_change() {
    let mut cinema = Cinema::of(27);
    cinema.player.set_loop(true);
    cinema.player.play();
    cinema.times = times(81);
    cinema.plays_to(FRAMES * 25);
    let at = cinema.is_heard();
    for _ in 0..3 {
        cinema.settles();
        cinema.player.set_loop(false);
        cinema.times = times(27);
        cinema.sees(at);
        cinema.settles();
        cinema.player.set_loop(true);
        cinema.times = times(81);
        cinema.sees(at);
    }
    cinema.plays_to(FRAMES * 40);
    cinema.player.set_loop(false);
    cinema.times = times(54);
    cinema.plays_out();
    assert_eq!(cinema.screen.seen(), cinema.times);

    // Its sink had some of the next round.
    let mut cinema = Cinema::of(27);
    cinema.player.set_loop(true);
    cinema.player.play();
    cinema.times = times(81);
    cinema.plays_to(FRAMES * 25);
    cinema.give(FRAMES * 4);
    cinema.player.set_loop(false);
    cinema.is_from(1, FRAMES * 25);
    cinema.times = times(27);
    cinema.sees_one();
    cinema.plays_out();
    assert_eq!(cinema.screen.seen(), cinema.times);
}

/// What was there in the first one may have to be loaded again.
#[test]
fn each_round_waits_for_the_file() {
    let movie = Movie::new(99);
    let bytes = movie.file(Index::First);
    let source = Slow::whole(bytes.clone());
    source.forgets_from(to_picture(&movie, &bytes, 60));
    let mut parts = Parts::of_movie(&movie, &hardware(Kind::Works));
    parts.source = source;
    let mut cinema = parts.plays(times(99), RATE);
    cinema.told.until(Ready::Enough);
    cinema.player.set_loop(true);
    cinema.player.play();
    let again = LONG * 99;
    cinema
        .times
        .extend(times(99).iter().map(|time| *time + again));
    // There is enough to go on.
    cinema.plays_to(FRAMES * (99 + 45));
    assert_eq!(cinema.screen.seen(), cinema.times[..=99 + 45]);
}

/// With its pitch kept or not: that is about the sound.
#[test]
fn at_another_speed_they_are_seen_at_other_times() {
    for keeps_pitch in [true, false] {
        let mut cinema = Cinema::of(99);
        cinema.player.play();
        cinema.plays_to(FRAMES * 3);
        let at = cinema.is_heard();
        let next = |seen: u32, long: Duration, at| {
            [1, 2, 3].map(|n: u32| (LONG * (seen + n), later(at, long * n)))
        };
        cinema.player.set_playback_rate(2.0, keeps_pitch);
        // From what is given next on it is twice as fast.
        cinema.give(FRAMES);
        cinema.screen.until_told(LONG * 3, &next(3, LONG / 2, at));
        for seen in (5..30).step_by(2) {
            let at = cinema.is_heard();
            cinema
                .screen
                .until_told(LONG * seen, &next(seen, LONG / 2, at));
            cinema.give(FRAMES);
        }
        let at = cinema.is_heard();
        cinema.screen.until_told(LONG * 31, &next(31, LONG / 2, at));
        cinema.settles();
        cinema.player.set_playback_rate(0.5, keeps_pitch);
        cinema.settles();
        for seen in 31..40 {
            let at = cinema.is_heard();
            cinema.give(FRAMES * 2);
            cinema
                .screen
                .until_told(LONG * seen, &next(seen, LONG * 2, at));
        }
    }
}

/// It is silent as long as its pictures go on; or the last of those stays.
#[test]
fn the_sound_may_be_shorter_or_longer() {
    let mut movie = Movie::new(27);
    movie.sound = counting(10 * FRAMES as usize + 77);
    let mut cinema = Cinema::of_movie(&movie);
    cinema.player.play();
    let mut samples = Vec::new();
    for _ in 0..11 {
        samples.extend(cinema.give(FRAMES).1);
        cinema.sees(cinema.is_heard());
    }
    let numbers = 0..10 * FRAMES as i32 + 77;
    let silence = std::iter::repeat_n(0, FRAMES as usize - 77);
    assert!(samples.into_iter().eq(numbers.chain(silence)));
    cinema.plays_out();
    assert_eq!(cinema.given, FRAMES * 27);

    let threads = MediaThreads::new(1);
    let mut movie = Movie::new(9);
    movie.sound = counting(99 * FRAMES as usize);
    let mut parts = Parts::of_movie(&movie, &hardware(Kind::Works));
    parts.threads = threads.clone();
    let mut cinema = parts.plays(times(9), RATE);
    cinema.told.until(Ready::Enough);
    cinema.player.play();
    cinema.plays_to(FRAMES * 20);
    // Nothing is left to do for their thread.
    pictures_are_at_rest(&threads);
    cinema.plays_out();
    assert_eq!(cinema.given, FRAMES * 99);
    assert_eq!(cinema.screen.seen(), cinema.times);
}

/// Though it has nothing to be heard, or nothing that can be.
#[test]
fn pictures_alone_go_by_the_clock_of_the_computer() {
    let mut without = Movie::new(18);
    without.sound.samples.clear();
    let mut unknown = Movie::new(18);
    unknown.sound.entry = entry(b"ac-3", &[]);
    for movie in [without, unknown] {
        let cinema = Parts::of_movie(&movie, &hardware(Kind::Works)).plays(times(18), RATE);
        let PlayerEvent::Metadata { has_sound, .. } = cinema.told.next() else {
            panic!("it is told first");
        };
        assert!(!has_sound);
        cinema.told.until(Ready::Enough);
        let started = Instant::now();
        cinema.player.play();
        cinema.screen.until_seen(LONG * 17);
        assert!(started.elapsed() >= LONG * 17);
        cinema.told.until_ended();
        assert!(started.elapsed() >= LONG * 18);
        assert_eq!(cinema.player.position(TimeTicks::now()), 0.72);
        assert_eq!(cinema.speaker.all_calls(), []);
        let seen = cinema.screen.seen();
        assert!(seen.is_sorted() && seen[0] == Duration::ZERO, "{seen:?}");
        // And from any moment on.
        cinema.player.seek(0.5);
        cinema.screen.until_seen(LONG * 17);
        cinema.told.until_ended();
        let again = cinema.screen.seen().split_off(seen.len());
        assert!(again.is_sorted() && again[0] >= LONG * 12, "{again:?}");
    }
}

/// Nobody may hear it from the start, or from some moment on.
#[test]
fn what_nobody_hears_is_seen_all_the_same() {
    for from in [0, 50] {
        let mut cinema = Cinema::of(99);
        cinema.speaker.none.store(from == 0, Ordering::Relaxed);
        cinema.player.play();
        if from > 0 {
            cinema.plays_to(FRAMES * from);
            cinema.speaker.tell(AudioEvent::NoRoom);
        }
        // Each comes as much later than the last as it would.
        for at in [from as u32 + 5, from as u32 + 10] {
            cinema.screen.until(|shown| {
                for two in shown.windows(2).skip(1) {
                    let after = two[1].1.saturating_since(two[0].1);
                    let off = after.abs_diff(two[1].0.time - two[0].0.time);
                    assert!(off < Duration::from_millis(1), "{after:?}");
                }
                shown.len() == 4 && shown[0].0.time >= LONG * at
            });
        }
        if from > 0 {
            // Somebody does again.
            cinema.speaker.calls();
            cinema.speaker.tell(AudioEvent::Room);
            let position = cinema.player.position(TimeTicks::now());
            assert!(cinema.speaker.calls().contains(&Call::Flush));
            cinema.is_from(1, (position * f64::from(RATE)).round() as u64);
            cinema.give(FRAMES);
            cinema.is_heard();
            cinema.screen.until(|shown| shown.len() == 4);
        }
    }
}

/// It goes on as soon as there is enough of its file.
#[test]
fn what_nobody_hears_waits_for_the_file() {
    let movie = Movie::new(99);
    let bytes = movie.file(Index::First);
    // Four are ready, and it isn't known when the next one is.
    let source = Slow::new(bytes.clone(), to_picture(&movie, &bytes, 6));
    let mut parts = Parts::of_movie(&movie, &hardware(Kind::Works));
    parts.source = source.clone();
    let cinema = parts.plays(times(99), RATE);
    cinema.speaker.none.store(true, Ordering::Relaxed);
    cinema.player.play();
    source.until_waited_for();
    cinema.screen.until_seen(Duration::ZERO);
    cinema.settles();
    source.comes(bytes.len());
    cinema
        .screen
        .until(|shown| shown.first().is_some_and(|(one, _)| one.time >= LONG * 9));
}

/// At once, however long it is until then.
#[test]
fn paused_none_follows_of_what_nobody_hears() {
    let mut movie = Movie::new(9);
    movie.pictures.mp4.clock = TICKS;
    movie.sound = counting(9 * RATE as usize);
    let cinema = Cinema::of_movie(&movie);
    cinema.speaker.none.store(true, Ordering::Relaxed);
    // It takes sixteen seconds to the next one.
    cinema.player.set_playback_rate(1.0 / 16.0, true);
    cinema.player.play();
    cinema.screen.until(|shown| shown.len() > 1);
    cinema.settles();
    cinema.player.pause();
    cinema.screen.until_told(Duration::ZERO, &[]);
    assert_eq!(cinema.screen.seen(), [Duration::ZERO]);
}

/// For which there is no silence to be kept anywhere.
#[test]
fn a_picture_may_be_seen_for_days() {
    let mut movie = Movie::new(1);
    movie.sound.samples.clear();
    movie.pictures.mp4.samples[0].1 = u32::MAX;
    let cinema = Cinema::of_movie(&movie);
    cinema.player.play();
    // It is 335,544.3 seconds long.
    cinema.player.seek(335_544.0);
    cinema.told.until_ended();
    let position = cinema.player.position(TimeTicks::now());
    assert!((335_544.3..335_544.4).contains(&position), "{position}");
    assert_eq!(cinema.screen.seen(), [Duration::ZERO]);
}

#[test]
fn the_first_picture_may_start_later() {
    let mut movie = Movie::new(27);
    let edits = &mut movie.pictures.mp4.edits;
    edits.insert(0, (TICKS * 10, -1));
    let mut cinema = Cinema::of_movie(&movie);
    for time in &mut cinema.times {
        *time += LONG * 10;
    }
    // It is there from the start on.
    cinema.sees_one();
    cinema.player.play();
    cinema.plays_out();
    assert_eq!(cinema.screen.seen(), cinema.times);
}

/// A file may say what its pictures are, and have none.
#[test]
fn there_may_be_no_picture() {
    let mut movie = Movie::new(27);
    movie.pictures = Pictures::new(0);
    let mut cinema = Cinema::of_movie(&movie);
    cinema.player.play();
    while cinema.give(FRAMES).0 != Rendered::Last {}
    assert_eq!(cinema.given, 27 * FRAMES);
    assert!(cinema.screen.seen().is_empty());
}

/// The last ones may be broken off.
#[test]
fn a_decoder_may_make_nothing_of_some() {
    let mut movie = Movie::new(18);
    for at in (0..18).filter(|at| shown(*at) >= 16) {
        let data = &mut movie.pictures.mp4.samples[at].0;
        data.truncate(5);
        data[..4].copy_from_slice(&1_u32.to_be_bytes());
    }
    let mut cinema = Cinema::of_movie(&movie);
    cinema.times.truncate(16);
    cinema.player.play();
    cinema.plays_out();
    assert_eq!(cinema.screen.seen(), cinema.times);
    for (seeks, to) in [(1, 0.7), (2, 0.1), (3, 0.65)] {
        cinema.player.seek(to);
        cinema.sought(seeks);
        cinema
            .screen
            .until_told(LONG * (to * 25.0).min(15.0) as u32, &[]);
    }
}

/// Then its decoder takes some that are far ahead, but no more than have to be.
#[test]
fn pictures_may_be_seconds_apart() {
    let mut movie = Movie::new(9);
    movie.pictures.mp4.clock = TICKS;
    movie.sound = counting(9 * RATE as usize);
    let hardware = hardware(Kind::Works);
    let threads = MediaThreads::new(1);
    let mut parts = Parts::of_movie(&movie, &hardware);
    parts.threads = threads.clone();
    let times = (0..9).map(Duration::from_secs).collect();
    let mut cinema = parts.plays(times, RATE);
    cinema.told.until(Ready::Enough);
    hardware.until_held(2);
    cinema.settles();
    at_rest(&threads);
    // The first, and the one that is seen after that.
    assert_eq!(hardware.held(), 2);
    cinema.player.play();
    while cinema.give(u64::from(RATE) / 4).0 != Rendered::Last {
        cinema.is_heard();
        let number = cinema.number_at(cinema.at());
        // None is left out if the next is there in time.
        let count = if number < 8 { 2 } else { 1 };
        cinema.screen.until(|shown| {
            let first = shown.first();
            first.is_some_and(|(one, _)| one.time == cinema.times[number]) && shown.len() >= count
        });
    }
    assert_eq!(cinema.screen.seen(), cinema.times);
}

/// Where the data of a picture are in a file.
fn to_picture(movie: &Movie, bytes: &[u8], at: usize) -> usize {
    let data = &movie.pictures.mp4.samples[at].0;
    let mut places = bytes.windows(data.len());
    places.position(|bytes| bytes == data).unwrap()
}

/// It isn't known when they are seen: the sound that goes with them may be late.
#[test]
fn pictures_wait_for_their_sound() {
    let mut movie = Movie::new(99);
    // They are most of a second before it in the file.
    movie.later = -900;
    let bytes = movie.file(Index::First);
    // Five hundred frames before picture 12.
    let source = Slow::new(bytes.clone(), {
        let data = &movie.sound.samples[(12 * FRAMES as usize - 500) / 1_000].0;
        let mut places = bytes.windows(data.len());
        places.position(|bytes| bytes == data).unwrap()
    });
    let mut parts = Parts::of_movie(&movie, &hardware(Kind::Works));
    parts.source = source.clone();
    let mut cinema = parts.plays(times(99), RATE);
    cinema.player.play();
    cinema.plays_to(FRAMES * 8);
    cinema.give(FRAMES);
    source.until_waited_for();
    let at = cinema.is_heard();
    let next = [10, 11].map(|n: u32| (LONG * n, later(at, LONG * (n - 9))));
    cinema.screen.until_told(LONG * 9, &next);
    cinema.settles();
    source.comes(bytes.len());
    cinema.sees(at);
}

/// Of sound that is far before its pictures in the file no more is decoded than of
/// any: that takes more room than what the file has.
#[test]
fn sound_that_comes_early_is_kept_as_the_file_has_it() {
    let mut movie = Movie::new(99);
    movie.later = 900;
    let threads = MediaThreads::new(1);
    let mut parts = Parts::of_movie(&movie, &hardware(Kind::Works));
    parts.threads = threads.clone();
    let cinema = parts.plays(times(99), RATE);
    cinema.told.until(Ready::Enough);
    at_rest(&threads);
    let (_, to) = cinema.player.reach().unwrap();
    assert!((0.5..0.6).contains(&to), "{to}");
}

/// Sound isn't heard before the pictures have come that go with it.
#[test]
fn both_wait_for_the_file() {
    // It is most of a second before them in the file.
    let mut movie = Movie::new(99);
    movie.later = 900;
    let bytes = movie.file(Index::First);
    let to_picture = |at| to_picture(&movie, &bytes, at);
    let source = Slow::new(bytes.clone(), to_picture(12));
    let mut parts = Parts::of_movie(&movie, &hardware(Kind::Works));
    parts.source = source.clone();
    let mut cinema = parts.plays(times(99), RATE);
    cinema.player.play();
    // One that is decoded two later may be the next: there are ten for sure.
    cinema.give(FRAMES * 9);
    assert_eq!(cinema.speaker.ask(0, FRAMES as u32 + 1).0, Rendered::NotYet);
    cinema.give(FRAMES);
    cinema.is_heard();
    source.until_waited_for();
    assert_eq!(cinema.speaker.ask(0, 1).0, Rendered::NotYet);
    cinema.told.until(Ready::Future);
    cinema.stops(StopReason::Starved);
    assert_eq!(cinema.told.next(), PlayerEvent::Ready(Ready::Current));
    // A few more aren't enough to go on.
    source.comes(to_picture(16));
    source.until_waited_for();
    // The next one is seen, though it isn't one that others are made from: time
    // doesn't go on without it.
    cinema.screen.until_seen(LONG * 10);
    assert_eq!(cinema.speaker.ask(0, 1).0, Rendered::NotYet);
    source.comes(bytes.len());
    cinema.give(FRAMES);
    cinema.is_heard();
    cinema.screen.until(|shown| shown.len() == 4);
    cinema.told.until(Ready::Enough);
}

/// It is played as if it had none.
#[test]
fn there_may_be_no_screen_to_be_had() {
    let hardware = hardware(Kind::Works);
    let parts = Parts::of_movie(&Movie::new(27), &hardware);
    parts.screen.none.store(true, Ordering::Relaxed);
    let mut cinema = parts.plays(times(27), RATE);
    cinema.told.until(Ready::Enough);
    cinema.player.play();
    while cinema.give(FRAMES).0 != Rendered::Last {}
    assert_eq!(cinema.given, 27 * FRAMES);
    assert_eq!(hardware.made(), 0);

    // That shows only after all is read that is to be there.
    let (gate, threads) = (Gate::shut(), MediaThreads::new(1));
    let bytes = Movie::new(27).file(Index::First);
    let plays = |decoders, is_none| {
        let mut parts = Parts::of(bytes.clone(), decoders);
        (parts.preload, parts.threads) = (Preload::Metadata, threads.clone());
        parts.screen.none.store(is_none, Ordering::Relaxed);
        parts.plays(times(27), RATE)
    };
    let _other = plays(gate.decoders(), false);
    gate.until(|state| state.is_waited_at);
    let cinema = plays(None, true);
    at_rest(&threads);
    gate.opens();
    cinema.told.until(Ready::Enough);
}

/// What an image is all over, if it is that of the picture that is shown at `time`.
fn is_that_of(image: &gfx::ImageData, time: Duration) -> bool {
    let pixels = image.pixels().expect("it is copied");
    let gray = (f64::from(gray_of(time)) - 16.0) * 255.0 / 219.0;
    let is_gray = |pixel: &[u8; 4]| {
        let is_near = |channel: &u8| (f64::from(*channel) - gray).abs() < 1.0;
        pixel[..3].iter().all(is_near) && pixel[3] == 255
    };
    !pixels.is_empty() && pixels.as_chunks().0.iter().all(is_gray)
}

/// A decoder has only so many pictures, and script may keep more: they are copied, but
/// no sooner than that is needed.
#[test]
fn script_may_keep_every_picture() {
    let now = TimeTicks::now;
    for most in [3, 27] {
        let hardware = hardware(Kind::Works);
        let mut cinema = Parts::of_movie(&Movie::new(27), &hardware).plays(times(27), RATE);
        cinema.told.until(Ready::Enough);
        cinema.player.play();
        let mut kept = Vec::new();
        for at in 0..most {
            cinema.plays_to(FRAMES * at);
            let picture = cinema.player.picture(now()).unwrap();
            assert_eq!(picture.time, LONG * at as u32);
            kept.push(picture.frame.image());
        }
        cinema.plays_out();
        let copied = hardware.copied();
        assert_eq!(copied, cinema.times[..copied.len()], "the oldest first");
        assert!(if most == 3 {
            copied.is_empty()
        } else {
            copied.len() >= 27 - HELD
        });

        for (image, time) in kept.iter().zip(&cinema.times) {
            assert!(is_that_of(image, *time), "{time:?}");
        }
        assert_eq!(hardware.copied(), cinema.times[..kept.len()], "each once");
        // Script has the images, and the decoder its pictures.
        drop(cinema);
        hardware.until_closed();
        assert!(kept.iter().all(|image| image.pixels().is_some()));
    }
}

/// As a page does that makes a row of small pictures of a video.
#[test]
fn script_may_keep_one_of_each_place_it_goes_to() {
    let hardware = hardware(Kind::Works);
    let cinema = Parts::of_movie(&Movie::new(27), &hardware).plays(times(27), RATE);
    cinema.told.until(Ready::Enough);
    let kept: Vec<_> = (1..=2 * HELD as u32)
        .map(|at| {
            let time = LONG * at;
            cinema.player.seek(time.as_secs_f64());
            cinema.sought(at);
            let picture = cinema.player.picture(TimeTicks::now()).unwrap();
            assert_eq!(picture.time, time);
            (picture.frame.image(), time)
        })
        .collect();
    assert!(kept.iter().all(|(image, time)| is_that_of(image, *time)));
}

/// Another decoder goes on, and none is missing, wherever that happens.
#[test]
fn a_decoder_may_be_lost_at_any_moment() {
    let [decoded, sent] = expected(&pictures().1);
    for lost_at in [0, 1, 5, 20, 24, 25, 40, 47] {
        let hardware = hardware(Kind::Works);
        let mut cinema = Cinema::of_file("pictures.mp4", Some(hardware.clone()), &decoded);
        cinema.player.play();
        for (at, (time, _)) in decoded.iter().enumerate() {
            let what = format!("{lost_at}, {at}");
            if at == lost_at {
                hardware.lose();
            }
            cinema.plays_to((time.as_secs_f64() * f64::from(cinema.rate)).ceil() as u64);
            let seen = cinema.screen.until_seen(*time);
            let is_in_memory = matches!(seen.pixels, VideoPixels::InMemory(_));
            // Some were ready by then.
            assert!(at >= lost_at || !is_in_memory, "{what}");
            assert!(at < lost_at + 4 || is_in_memory, "{what}");
            let expected = if is_in_memory { &decoded } else { &sent };
            assert!(content(&seen) == expected[at].1, "{what}");
        }
        assert_eq!(cinema.screen.seen(), cinema.times, "{lost_at}");
        assert_eq!(hardware.made(), 1, "it isn't tried again");
        let told = cinema.told.rest();
        let is_fine = |event: &PlayerEvent| matches!(event, PlayerEvent::Ready(_));
        assert!(told.iter().all(is_fine), "{told:?}");
    }
}

/// Each that there is goes on where the one before it was lost, and then this process:
/// none is tried twice, or before it has to be, and no picture is missing.
#[test]
fn whoever_is_next_goes_on() {
    let [decoded, sent] = expected(&pictures().1);
    let [missing, first, second] = [Kind::Missing, Kind::Works, Kind::Works].map(hardware);
    let mut cinema = Cinema::of_file_by(
        "pictures.mp4",
        vec![missing.clone(), first.clone(), second.clone()],
        &decoded,
    );
    let made = || [&missing, &first, &second].map(|hardware| hardware.made());
    assert_eq!(made(), [0, 1, 0]);
    cinema.player.play();
    for (at, (time, _)) in decoded.iter().enumerate() {
        match at {
            10 => first.lose(),
            30 => second.lose(),
            _ => {}
        }
        cinema.plays_to((time.as_secs_f64() * f64::from(cinema.rate)).ceil() as u64);
        let seen = cinema.screen.until_seen(*time);
        let is_in_memory = matches!(seen.pixels, VideoPixels::InMemory(_));
        assert!(at >= 30 || !is_in_memory, "{at}");
        assert!(at < 34 || is_in_memory, "{at}");
        let expected = if is_in_memory { &decoded } else { &sent };
        assert!(content(&seen) == expected[at].1, "{at}");
        // Some were ready by then.
        if (14..30).contains(&at) {
            assert_eq!(made(), [0, 1, 1], "{at}");
            assert_eq!(first.count(), 0, "{at}");
        }
    }
    assert_eq!(cinema.screen.seen(), cinema.times);
    // Whoever plays it again asks no other.
    cinema.plays_out();
    cinema.player.seek(0.0);
    cinema.sought(1);
    assert_eq!(made(), [0, 1, 1]);
}

/// One that turns out not to be for it is as good as none.
#[test]
fn whoever_is_next_does_it_all() {
    let [decoded, sent] = expected(&pictures().1);
    let [broken, works, unused] = [Kind::Broken, Kind::Works, Kind::Works].map(hardware);
    let mut cinema = Cinema::of_file_by(
        "pictures.mp4",
        vec![broken.clone(), works.clone(), unused.clone()],
        &decoded,
    );
    cinema.player.play();
    cinema.plays_out();
    assert_eq!(cinema.screen.seen(), cinema.times);
    let last = cinema.screen.until_seen(sent[47].0);
    assert!(content(&last) == sent[47].1);
    assert_eq!([broken.made(), works.made(), unused.made()], [1, 1, 0]);
}

#[test]
fn there_may_be_no_hardware_that_does_it() {
    let [decoded, _] = expected(&pictures().1);
    for kind in [Kind::Missing, Kind::Broken] {
        let decoders: Decoders = Some(hardware(kind));
        let mut cinema = Cinema::of_file("pictures.mp4", decoders, &decoded);
        let first = cinema.screen.until_seen(Duration::ZERO);
        assert!(content(&first) == decoded[0].1, "{kind:?}");
        cinema.player.play();
        cinema.plays_out();
        assert_eq!(cinema.screen.seen(), cinema.times, "{kind:?}");
    }
}

/// Those that are only there are decoded again.
#[test]
fn a_screen_that_has_lost_its_pictures_gets_them_again() {
    /// It does, if they are in memory; and those that are the same if not.
    fn loses(cinema: &Cinema, are_in_memory: bool) {
        cinema.sees_one();
        let before = cinema.screen.pictures();
        cinema.screen.lose();
        cinema.sees_one();
        let after = cinema.screen.pictures();
        assert_eq!(Arc::ptr_eq(&before[0].0, &after[0].0), are_in_memory);
        assert!(content(&before[0].0) == content(&after[0].0));
    }

    let [decoded, _] = expected(&pictures().1);
    let in_memory = Cinema::of_file("pictures.mp4", None, &decoded);
    for (mut cinema, are_in_memory) in [(Cinema::of(27), false), (in_memory, true)] {
        // Before it plays, paused, where it was sent to, and at its end.
        loses(&cinema, are_in_memory);
        cinema.player.play();
        let second = u64::from(cinema.rate);
        cinema.plays_to(second / 2);
        cinema.player.pause();
        cinema.stops(StopReason::Paused);
        loses(&cinema, are_in_memory);
        cinema.player.seek(0.8);
        cinema.is_from(1, second * 4 / 5);
        loses(&cinema, are_in_memory);
        cinema.player.play();
        cinema.plays_out();
        cinema.is_from(1, second * 9);
        loses(&cinema, are_in_memory);

        // As it plays, and goes on: some may come too late then.
        cinema.player.seek(0.0);
        cinema.is_from(0, 0);
        cinema.plays_to(second / 10);
        let at = cinema.is_heard();
        let before = cinema.screen.pictures();
        cinema.screen.lose();
        if are_in_memory {
            cinema.sees(at);
            let is_same = |(one, other): (&Shown, &Shown)| Arc::ptr_eq(&one.0, &other.0);
            let after = cinema.screen.pictures();
            assert!(before.iter().zip(&after).all(is_same));
        } else {
            cinema.catches_up(FRAMES * 18);
        }
        cinema.plays_out();
    }
}

/// As the process that has them all is gone, in one order or the other.
#[test]
fn the_screen_and_the_decoder_may_be_lost_at_once() {
    let [decoded, _] = expected(&pictures().1);
    for screen_first in [true, false] {
        let hardware = hardware(Kind::Works);
        let mut cinema = Cinema::of_file("pictures.mp4", Some(hardware.clone()), &decoded);
        cinema.player.play();
        cinema.plays_to(u64::from(cinema.rate) * 3 / 2);
        if screen_first {
            cinema.screen.lose();
            hardware.lose();
        } else {
            hardware.lose();
            cinema.screen.lose();
        }
        cinema.catches_up(u64::from(cinema.rate) * 11 / 6);
        for (one, _) in cinema.screen.pictures() {
            assert!(matches!(one.pixels, VideoPixels::InMemory(_)));
            let of_file = decoded.iter().find(|(time, _)| *time == one.time);
            assert!(content(&one) == of_file.unwrap().1, "{:?}", one.time);
        }
        assert_eq!(hardware.held(), 0);
    }
}

/// A decoder may find them to be of another size than the file says, and that may
/// change. It is told as they are seen.
#[test]
fn how_large_it_is_shows_in_its_pictures() {
    let (small, mut wide) = (Gray::new(64, 32), Gray::new(96, 32));
    // Its pixels are twice as high as they are wide.
    wide.aspect = Some((1, 2));
    let mut movie = Movie::new(18);
    let mp4 = &mut movie.pictures.mp4;
    // It is a quarter turned.
    mp4.look = look([0, 1, -1, 0], (64, 48));
    let record = mp4_box(b"avcC", &[&small.record()]);
    mp4.entry = picture_entry(b"avc1", (64, 48), &record);
    mp4.edits.clear();
    for (at, (data, _)) in (0..).zip(&mut mp4.samples) {
        *data = match at {
            0..10 => small.packet(at % 2),
            10 => wide.packet_after_others(0),
            _ => wide.packet(at % 2),
        };
    }
    movie.pictures.offsets = vec![0; 18];
    movie.pictures.keys = (0..18).collect();
    let mut cinema = Parts::of(movie.file(Index::First), None).plays(times(18), RATE);
    let PlayerEvent::Metadata { video, .. } = cinema.told.next() else {
        panic!("it is told first");
    };
    let expected = VideoInfo {
        size: Size::new(48, 64),
        rotation: VideoRotation::Quarter,
    };
    assert_eq!(video, Some(expected));
    let resized = |width, height| PlayerEvent::Resized(Size::new(width, height));
    assert_eq!(cinema.told.next(), resized(32, 64));
    cinema.told.until(Ready::Enough);
    cinema.player.play();
    cinema.plays_to(FRAMES * 9);
    // The next is ready.
    assert!(cinema.told.has_none());
    cinema.plays_to(FRAMES * 10);
    assert_eq!(cinema.told.next(), resized(64, 96));
    cinema.plays_to(FRAMES * 17);
    assert!(cinema.told.has_none());
}

#[test]
fn a_file_may_have_pictures_that_are_broken() {
    // The sound could go on.
    let threads = MediaThreads::new(1);
    let mut parts = Parts::of(Movie::new(99).file(Index::First), None);
    parts.threads = threads.clone();
    let cinema = parts.plays(times(99), RATE);
    assert!(matches!(cinema.told.next(), PlayerEvent::Metadata { .. }));
    assert_eq!(cinema.told.next(), PlayerEvent::Error(Error::Malformed));
    cinema.player.play();
    cinema.player.seek(1.0);
    pictures_are_at_rest(&threads);
    assert!(cinema.told.has_none());
    assert_eq!(cinema.speaker.all_calls(), []);
}

/// A movie without sound, whose pictures are large, with nothing in them.
pub(crate) struct Large {
    head: Vec<u8>,
    len: u64,
}

impl Large {
    /// Of so many, each of which has so many bytes.
    pub(crate) fn of(count: usize, long: usize) -> Self {
        let mut movie = Movie::new(count);
        movie.sound.samples.clear();
        let mut head = movie.file(Index::First);
        let data = place(&head, b"mdat").start;
        head.truncate(data + 8);
        let (sizes, places) = (place(&head, b"stsz").start, place(&head, b"stco").start);
        let mut write = |at: usize, number: usize| {
            head[at..at + 4].copy_from_slice(&(number as u32).to_be_bytes());
        };
        write(data, 8 + count * long);
        for number in 0..count {
            write(sizes + 20 + number * 4, long);
            write(places + 16 + number * 4, data + 8 + number * long);
        }
        let len = (head.len() + count * long) as u64;
        Self { head, len }
    }
}

impl DataSource for Large {
    fn read(&self, position: u64, buffer: &mut [u8]) -> Result<usize, ReadError> {
        let left = self.len.saturating_sub(position);
        let head = &self.head[(position as usize).min(self.head.len())..];
        if head.is_empty() {
            let read = buffer.len().min(left as usize);
            buffer[..read].fill(0);
            return Ok(read);
        }
        let read = buffer.len().min(head.len());
        buffer[..read].copy_from_slice(&head[..read]);
        Ok(read)
    }

    fn available(&self, _: u64) -> u64 {
        self.len
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }

    fn can_jump(&self) -> Jumps {
        Jumps::Yes
    }

    fn interrupt(&self, _: bool) {}

    fn abort(&self) {}
}

/// Of a file that has much more than fits before it can go on, only that is played.
#[test]
fn so_many_pictures_are_kept_at_most() {
    let threads = MediaThreads::new(1);
    // None is decoded for now.
    let hardware = hardware(Kind::Waits);
    let mut parts = Parts::of_movie(&Movie::new(1), &hardware);
    (parts.source, parts.threads) = (Arc::new(Large::of(27, 16 << 20)), threads.clone());
    let cinema = parts.plays(times(27), RATE);
    // It would have two seconds of them before it plays.
    cinema.player.set_playback_rate(4.0, true);
    hardware.until_made(1);
    at_rest(&threads);
    cinema.player.set_playback_rate(1.0, true);
    hardware.go_on(100);
    cinema.player.play();
    cinema.told.until_ended();
    // Ten don't fit. The decoder had got up to five by then.
    let last = *cinema.screen.seen().last().unwrap();
    assert!((LONG * 9..=LONG * 17).contains(&last), "{last:?}");
}

/// What the pictures of a decoder have to come through.
#[derive(Default)]
struct Gate {
    state: Mutex<GateState>,
    changed: Condvar,
}

#[derive(Default)]
struct GateState {
    /// None comes out.
    is_shut: bool,
    /// One waits there.
    is_waited_at: bool,
    /// What the decoder says in place of the one that waits.
    error: Option<Error>,
    /// It can't be closed, which is waited for.
    is_kept: bool,
    is_closing: bool,
    is_closed: bool,
}

struct Gated {
    gate: Arc<Gate>,
    decoder: Box<dyn VideoDecoder>,
}

/// Decoders that have one, and their pictures from hardware.
struct Gateds(Arc<Gate>, Arc<Hardware>);

impl Gate {
    fn shut() -> Arc<Self> {
        let gate = Arc::<Self>::default();
        gate.change(|state| state.is_shut = true);
        gate
    }

    fn change(&self, change: impl FnOnce(&mut GateState)) {
        change(&mut self.state.lock().unwrap());
        self.changed.notify_all();
    }

    fn until(&self, is: impl Fn(&GateState) -> bool) {
        let state = self.state.lock().unwrap();
        drop(self.changed.wait_while(state, |state| !is(state)).unwrap());
    }

    /// A picture comes through, or the error in its place.
    fn pass(&self) -> Option<Error> {
        let mut state = self.state.lock().unwrap();
        state.is_waited_at = state.is_shut;
        self.changed.notify_all();
        let is_shut = |state: &mut GateState| state.is_shut;
        self.changed
            .wait_while(state, is_shut)
            .unwrap()
            .error
            .take()
    }

    fn opens(&self) {
        self.change(|state| (state.is_shut, state.is_waited_at) = (false, false));
    }

    fn decoders(self: &Arc<Self>) -> Decoders {
        Some(Arc::new(Gateds(self.clone(), hardware(Kind::Works))))
    }
}

impl VideoDecoderFactory for Gateds {
    fn can_decode(&self, config: &VideoConfig) -> bool {
        self.1.can_decode(config)
    }

    fn create(&self, config: &VideoConfig, wake: Wake) -> Result<Box<dyn VideoDecoder>, NoDecoder> {
        Ok(Box::new(Gated {
            gate: self.0.clone(),
            decoder: self.1.create(config, wake)?,
        }))
    }
}

impl VideoDecoder for Gated {
    fn send(&mut self, packet: &VideoPacket) -> Result<Sent, VideoDecoderError> {
        self.decoder.send(packet)
    }

    fn receive(&mut self) -> Result<Received, VideoDecoderError> {
        let received = self.decoder.receive()?;
        if matches!(received, Received::Picture(_))
            && let Some(error) = self.gate.pass()
        {
            return Err(error.into());
        }
        Ok(received)
    }

    fn finish(&mut self) {
        self.decoder.finish();
    }

    fn reset(&mut self) {
        self.decoder.reset();
    }

    fn most_held(&self) -> usize {
        self.decoder.most_held()
    }
}

impl Drop for Gated {
    fn drop(&mut self) {
        self.gate.change(|state| state.is_closing = true);
        self.gate.until(|state| !state.is_kept);
        self.gate.change(|state| state.is_closed = true);
    }
}

/// Whatever the page does meanwhile, and as it lets go of the player.
#[test]
fn nobody_waits_for_a_decoder() {
    let gate = Gate::shut();
    gate.change(|state| state.is_kept = true);
    let bytes = Movie::new(99).file(Index::First);
    let cinema = Parts::of(bytes, gate.decoders()).plays(times(99), RATE);
    gate.until(|state| state.is_waited_at);
    cinema.player.play();
    cinema.player.set_playback_rate(2.0, true);
    cinema.player.set_loop(true);
    cinema.player.seek(1.0);
    assert_eq!(cinema.player.position(TimeTicks::now()), 1.0);
    cinema.player.pause();
    cinema.screen.lose();
    cinema.player.play();
    cinema.speaker.wait_for_source();
    let Cinema {
        player,
        screen,
        speaker,
        ..
    } = cinema;
    drop(player);
    assert!(!gate.state.lock().unwrap().is_closing);
    gate.opens();
    // Nor does the speaker, which may ask for more until it knows.
    gate.until(|state| state.is_closing);
    assert_eq!(speaker.ask(0, 1).0, Rendered::NotYet);
    gate.change(|state| state.is_kept = false);
    gate.until(|state| state.is_closed);
    screen.until_closed();
}

/// They have to share the threads that there are.
#[test]
fn one_that_plays_goes_before_those_that_do_not() {
    let threads = MediaThreads::new(1);
    let gates = [(); 3].map(|()| Gate::shut());
    let bytes = Movie::new(99).file(Index::First);
    let [first, _second, third] = gates.each_ref().map(|gate| {
        let mut parts = Parts::of(bytes.clone(), gate.decoders());
        parts.threads = threads.clone();
        let cinema = parts.plays(times(99), RATE);
        // The first one has the thread, and the others wait for it.
        gates[0].until(|state| state.is_waited_at);
        at_rest(&threads);
        cinema
    });
    third.player.play();
    gates[0].opens();
    gates[2].until(|state| state.is_waited_at);
    assert!(!gates[1].state.lock().unwrap().is_waited_at);
    first.told.until(Ready::Enough);
    for gate in &gates {
        gate.opens();
    }
}

/// Nor is it an error of the file where it was sent.
#[test]
fn what_comes_from_where_it_was_is_not_seen() {
    for error in [None, Some(Error::Malformed)] {
        let gate = Arc::<Gate>::default();
        let bytes = Movie::new(99).file(Index::First);
        let cinema = Parts::of(bytes, gate.decoders()).plays(times(99), RATE);
        cinema.told.until(Ready::Enough);
        gate.change(|state| (state.is_shut, state.error) = (true, error));
        cinema.player.seek(3.0);
        gate.until(|state| state.is_waited_at);
        cinema.player.seek(1.0);
        gate.opens();
        cinema.sought(2);
        cinema.screen.until_told(LONG * 25, &[]);
        assert_eq!(cinema.screen.seen(), [0, 25].map(|at| LONG * at));
    }
}

/// A file, and what is told once nobody has it any more.
pub(crate) fn kept(bytes: Vec<u8>) -> (Arc<dyn DataSource>, Receiver<()>) {
    let (dropped, drops) = channel();
    (Arc::new(Kept(Slow::whole(bytes), dropped)), drops)
}

/// The player of `cinema` is dropped, and all goes that it had.
pub(crate) fn leaves_nothing(cinema: Cinema, hardware: &Hardware, file: &Receiver<()>) {
    let Cinema {
        player,
        screen,
        speaker,
        ..
    } = cinema;
    drop(player);
    screen.until_closed();
    hardware.until_closed();
    // The speaker here keeps what it was given, and that is the player.
    speaker.forget_sources();
    file.recv().unwrap();
}

#[test]
fn dropped_it_leaves_nothing() {
    for kind in [Kind::Works, Kind::Waits] {
        for plays in [false, true] {
            let hardware = hardware(kind);
            let movie = Movie::new(99);
            let mut parts = Parts::of_movie(&movie, &hardware);
            let (source, file) = kept(movie.file(Index::First));
            parts.source = source;
            let cinema = parts.plays(times(99), RATE);
            hardware.until_made(1);
            if plays {
                cinema.player.play();
            }
            leaves_nothing(cinema, &hardware, &file);
        }
    }
    // Its threads sleep until the next picture, or have nothing to do.
    for plays in [false, true] {
        let hardware = hardware(Kind::Works);
        let movie = Movie::new(99);
        let mut parts = Parts::of_movie(&movie, &hardware);
        let (source, file) = kept(movie.file(Index::First));
        parts.source = source;
        let mut cinema = parts.plays(times(99), RATE);
        cinema.told.until(Ready::Enough);
        if plays {
            cinema.player.play();
            cinema.plays_to(FRAMES * 3);
        }
        cinema.settles();
        leaves_nothing(cinema, &hardware, &file);
    }
}

/// What the sound's process does of itself, with the last sink that was made.
#[derive(Default)]
pub(crate) struct Device {
    pub(crate) is_open: bool,
    flushes: u32,
    given: u64,
    is_to_pause: bool,
}

impl Device {
    /// Hears what it was told since the last time.
    fn hear(&mut self, speaker: &Speaker) {
        for call in speaker.all_calls() {
            match call {
                Call::Create(_) => {
                    *self = Self::default();
                    self.is_open = true;
                }
                Call::Flush => {
                    self.flushes += 1;
                    self.given = 0;
                }
                Call::Pause => self.is_to_pause = true,
                Call::Play => self.is_to_pause = false,
                Call::Close => self.is_open = false,
                Call::Volume(_) | Call::Ready => {}
            }
        }
    }

    /// Plays on for so many frames, if it can.
    /// Returns what that is.
    pub(crate) fn play(&mut self, speaker: &Speaker, frames: u32) -> Vec<i32> {
        self.hear(speaker);
        if !self.is_open {
            return Vec::new();
        }
        let (rendered, samples) = speaker.ask(self.flushes, frames);
        self.given += samples.len() as u64;
        let reason = match rendered {
            Rendered::Last => Some(StopReason::Ended),
            Rendered::NotYet => Some(StopReason::Starved),
            Rendered::All if self.is_to_pause => Some(StopReason::Paused),
            Rendered::All => None,
        };
        if rendered != Rendered::NotYet {
            // The half of it is out by now.
            let out = self.given - samples.len() as u64 / 2;
            speaker.tell(playing(self.flushes, out, TimeTicks::now()));
        }
        if let Some(reason) = reason {
            speaker.tell(stopped(self.flushes, self.given, reason));
        }
        samples
    }
}

/// Whatever is done to it, and at which moment, it shows what it is to in the end. Every
/// other time, nobody else decodes it when its decoder goes, but another comes.
#[test]
fn it_comes_through_anything() {
    let [decoded, sent] = expected(&pictures().1);
    for seed in 0..60 {
        let mut random = Random((seed + 1) * 0x9e37_79b9);
        let hardware = hardware(Kind::Works);
        let decoders: Decoders = Some(hardware.clone());
        let mut parts = Parts::of(Vec::new(), decoders);
        let (source, file) = kept(data("pictures.mp4"));
        parts.source = source;
        let waits = seed % 2 == 1;
        if waits {
            parts.own = crate::player_video::hardware(Kind::Missing);
        }
        // More may be too often.
        let (mut goes, mut is_away) = (2, false);
        let cinema = parts.plays(Vec::new(), RATE);
        let (player, speaker) = (&cinema.player, &cinema.speaker);
        let mut device = Device::default();
        let mut seeks = 0;
        for _ in 0..random.below(60) {
            match random.below(16) {
                0 | 1 => player.play(),
                2 => player.pause(),
                3 | 4 => seeks = player.seek(random.below(220) as f64 / 100.0),
                5 => player.set_loop(true),
                6 => player.set_loop(false),
                7 => player.set_playback_rate(random.below(40) as f64 / 10.0 + 0.1, true),
                8 if cinema.screen.is_open() => cinema.screen.lose(),
                9 if waits && is_away => {
                    hardware.comes();
                    is_away = false;
                }
                9 if waits && goes > 0 => {
                    hardware.goes();
                    (goes, is_away) = (goes - 1, true);
                }
                9 if !waits && random.below(8) == 0 => hardware.lose(),
                10 if device.is_open => speaker.tell(AudioEvent::NoRoom),
                11 if device.is_open => speaker.tell(AudioEvent::Room),
                12 => std::thread::sleep(Duration::from_micros(random.below(3_000) as u64)),
                _ => drop(device.play(speaker, random.below(20_000) as u32)),
            }
        }

        if is_away {
            hardware.comes();
        }
        // It is sent to one of them.
        cinema.told.until_known();
        player.pause();
        let at = random.below(48);
        let to = at as f64 / 24.0;
        assert_eq!(player.seek(to), seeks + 1, "{seed}");
        cinema.sought(seeks + 1);
        let seen = cinema.screen.until_seen(decoded[at].0);
        let is_in_memory = matches!(seen.pixels, VideoPixels::InMemory(_));
        let expected = if is_in_memory { &decoded } else { &sent };
        assert!(content(&seen) == expected[at].1, "{seed}");
        drop(seen);
        assert_eq!(player.position(TimeTicks::now()), to, "{seed}");

        // And plays from there to its end.
        player.set_loop(false);
        player.set_playback_rate(4.0, false);
        player.play();
        while !cinema.told.has_ended() {
            device.play(speaker, 4_000);
        }
        cinema.screen.until_seen(decoded[47].0);
        leaves_nothing(cinema, &hardware, &file);
    }
}
