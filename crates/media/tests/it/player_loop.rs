//! A player that starts again at its end, without a gap.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ipc::TimeTicks;
use media::{
    AudioEvent, DataSource, Error, Jumps, MediaThreads, Player, PlayerEvent, Preload, ReadError,
    Ready, Rendered,
};
use protocol::audio::StopReason;

use crate::files::{File, counting, data, decode};
use crate::mp3_frames::{CD, Random};
use crate::player::{
    RATE, at_rest, counted, frame, has_been_heard, long_ago, player, player_of, playing, stopped,
};
use crate::player_seek::{Station, ask_when_there, moment, until_sought};
use crate::speaker::{Call, Slow, Speaker, Told};

/// So many frames of the test's file are a round.
const ROUND: u16 = 3_000;

/// One that plays round after round, and is enough of it there.
fn looping() -> (Player, Arc<Speaker>, Told) {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, ROUND.into())));
    player.set_loop(true);
    told.until(Ready::Enough);
    player.play();
    (player, speaker, told)
}

fn rounds(player: &Player) -> u32 {
    player.rounds(TimeTicks::now())
}

/// Frame `frames` after `at`, and the next, as it is told.
fn when_heard(at: TimeTicks, frames: u32) -> TimeTicks {
    let nanos = (f64::from(frames + 1) / f64::from(RATE) * 1e9).ceil();
    at.checked_add(Duration::from_nanos(nanos as u64)).unwrap()
}

#[test]
fn it_goes_on_from_its_start() {
    let (player, speaker, told) = looping();
    let mut expected = counted(0, ROUND).into_iter().cycle();
    for asked in 1..=20 {
        let (rendered, samples) = ask_when_there(&speaker, 0, 700);
        assert_eq!(rendered, Rendered::All);
        assert!(expected.by_ref().take(700).eq(samples));
        has_been_heard(&speaker, 0);
        let heard = asked * 700;
        assert_eq!(rounds(&player), heard / u32::from(ROUND));
        let at = f64::from(heard % u32::from(ROUND));
        assert!((frame(&player) - at).abs() < 1e-6, "{asked}");
    }
    // A round later, the same.
    assert_eq!(player.reach(), Some((0.0, moment(ROUND.into()))));
    let told = told.rest();
    let turn = |event: &PlayerEvent| matches!(event, PlayerEvent::StartsAgain { .. });
    assert!(told.iter().all(turn), "{told:?}");
}

/// Of each format, whose decoders have to start anew, and have to leave out what
/// the encoder added.
#[test]
fn it_sounds_the_same_in_each_round() {
    for name in ["no-xing.mp3", "vbr.mp3", "stereo.flac", "stereo.oga"] {
        let all = decode(File::new(data(name))).unwrap();
        let (player, speaker, told) = player(Slow::whole(data(name)));
        player.set_loop(true);
        player.play();
        let mut expected = all.samples.iter().cycle();
        let mut left = all.samples.len() * 7 / 2;
        while left > 0 {
            let (rendered, samples) = speaker.ask_when_there(1_000);
            assert_eq!(rendered, Rendered::All);
            left = left.saturating_sub(samples.len());
            let expected = expected.by_ref().take(samples.len());
            let expected = expected.map(|sample| (sample * 32_768.0) as i32);
            assert!(expected.eq(samples), "{name}");
        }
        // How long it is has shown in the first.
        let lengths = |event: &PlayerEvent| matches!(event, PlayerEvent::Duration(_));
        assert!(told.rest().into_iter().filter(lengths).count() <= 1);
        drop(player);
    }
}

/// As soon as it is known, and whenever that turns out to be another time.
#[test]
fn when_it_starts_again_is_told() {
    let (player, speaker, told) = looping();
    let starts = |at| PlayerEvent::StartsAgain { at };
    ask_when_there(&speaker, 0, 3_000);
    let at = TimeTicks::now();
    speaker.tell(playing(0, 0, at));
    // None of the next round is given.
    assert!(told.has_none());
    ask_when_there(&speaker, 0, 10);
    assert_eq!(told.next(), starts(when_heard(at, 3_000)));
    ask_when_there(&speaker, 0, 100);
    assert!(told.has_none(), "that is of the same round");
    let later = at.checked_add(Duration::from_secs(1)).unwrap();
    speaker.tell(playing(0, 1_000, later));
    assert_eq!(told.next(), starts(when_heard(later, 2_000)));
    assert_eq!(rounds(&player), 0);
    // It sounds since the turn, or soon will.
    speaker.tell(playing(0, 3_000, later));
    assert_eq!(told.next(), starts(when_heard(later, 0)));
    speaker.tell(playing(0, 3_050, later));
    assert_eq!(told.next(), starts(later));
    has_been_heard(&speaker, 0);
    let PlayerEvent::StartsAgain { at } = told.next() else {
        panic!("it isn't told");
    };
    assert!(at < TimeTicks::now());
    assert_eq!(rounds(&player), 1);
    assert!(told.has_none());

    // It has been, since it was sent elsewhere.
    player.seek(moment(100.0));
    assert_eq!(rounds(&player), 0);
    until_sought(&told, 1, Ready::Enough);
    let (_, samples) = ask_when_there(&speaker, 1, 100);
    assert_eq!(samples, counted(100, 200));
}

/// Nobody asked how far it is for some rounds.
#[test]
fn many_rounds_may_be_heard_at_once() {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, 800)));
    player.set_loop(true);
    told.until(Ready::Enough);
    player.play();
    for _ in 0..5 {
        ask_when_there(&speaker, 0, 700);
    }
    has_been_heard(&speaker, 0);
    assert_eq!(rounds(&player), 4);
    assert!((frame(&player) - 300.0).abs() < 1e-6);
}

/// What was to come next doesn't, if it stops before that.
#[test]
fn paused_before_its_end_it_starts_again_later() {
    let (player, speaker, told) = looping();
    ask_when_there(&speaker, 0, 3_200);
    speaker.tell(playing(0, 0, long_ago()));
    assert_eq!(rounds(&player), 1);
    assert_eq!(frame(&player), 200.0);
    speaker.tell(playing(0, 3_200, TimeTicks::now()));
    ask_when_there(&speaker, 0, 3_200);
    player.pause();
    speaker.tell(stopped(0, 6_100, StopReason::Paused));
    assert_eq!(rounds(&player), 1, "the page was told less");
    let _ = told.rest();
    player.play();
    let (_, samples) = ask_when_there(&speaker, 1, 200);
    assert_eq!(samples, counted(100, 300));
    has_been_heard(&speaker, 1);
    assert_eq!(rounds(&player), 2);
    assert_eq!(frame(&player), 300.0);
}

#[test]
fn it_ends_if_it_is_not_to_start_again() {
    // None of the next round is given.
    let (player, speaker, _told) = looping();
    ask_when_there(&speaker, 0, 1_000);
    player.set_loop(false);
    let (rendered, samples) = speaker.ask(0, 2_100);
    assert_eq!((rendered, samples), (Rendered::Last, counted(1_000, ROUND)));
    speaker.tell(stopped(0, ROUND.into(), StopReason::Ended));
    assert_eq!(rounds(&player), 0);
    assert_eq!(frame(&player), f64::from(ROUND));

    // Some is, but it hasn't come out.
    let (player, speaker, told) = looping();
    ask_when_there(&speaker, 0, 3_100);
    let soon = TimeTicks::now()
        .checked_add(Duration::from_secs(60))
        .unwrap();
    speaker.tell(playing(0, 2_000 + 60 * u64::from(RATE), soon));
    let heard = frame(&player);
    assert!((2_000.0..2_900.0).contains(&heard), "{heard}");
    speaker.calls();
    player.set_loop(false);
    assert_eq!(speaker.calls(), [Call::Flush, Call::Ready]);
    let (rendered, samples) = speaker.ask(1, 2_000);
    assert_eq!(rendered, Rendered::Last);
    assert_eq!(samples.last(), Some(&(i32::from(ROUND) - 1)));
    let from = f64::from(samples[0]);
    assert!((heard..heard + 900.0).contains(&(from + 1.0)), "{from}");
    // Till its sound comes out again.
    assert_eq!(frame(&player).floor(), from);
    let _ = told.rest();
    speaker.tell(stopped(1, samples.len() as u64, StopReason::Ended));
    assert!(matches!(told.next(), PlayerEvent::Ended { .. }));
    assert_eq!(frame(&player), f64::from(ROUND));

    // It has: the round is played to its end.
    let (player, speaker, _told) = looping();
    ask_when_there(&speaker, 0, 3_100);
    has_been_heard(&speaker, 0);
    speaker.calls();
    player.set_loop(false);
    assert_eq!(but_ready(speaker.calls()), []);
    assert_eq!(rounds(&player), 1);
    assert_eq!(
        ask_when_there(&speaker, 0, 3_000),
        (Rendered::Last, counted(100, ROUND))
    );
}

/// Which it may be told again and again.
fn but_ready(calls: Vec<Call>) -> Vec<Call> {
    let told = calls.into_iter().filter(|call| *call != Call::Ready);
    told.collect()
}

/// Paused, or as its sound stops: it has less then, or no sink.
#[test]
fn paused_it_ends_once_it_plays_if_it_is_not_to_start_again() {
    for stops in [true, false] {
        let (player, speaker, _told) = looping();
        ask_when_there(&speaker, 0, 3_100);
        speaker.tell(playing(0, 2_000, TimeTicks::now()));
        player.pause();
        let heard = frame(&player);
        assert!(heard < 2_900.0, "{heard}");
        if stops {
            speaker.tell(stopped(0, 3_050, StopReason::Paused));
        }
        player.set_loop(false);
        assert_eq!(frame(&player), heard);
        speaker.calls();
        player.play();
        assert_eq!(but_ready(speaker.calls()), [Call::Flush, Call::Play]);
        assert_eq!(
            speaker.ask(1, 3_000),
            (Rendered::Last, counted(heard as u16, ROUND))
        );
    }
}

/// All of it is decoded by then.
#[test]
fn it_may_be_told_late_to_start_again() {
    let once = || {
        let (player, speaker, told) = player(Slow::whole(counting(RATE, ROUND.into())));
        told.until(Ready::Enough);
        player.play();
        (player, speaker, told)
    };
    let (player, speaker, _told) = once();
    assert_eq!(speaker.ask(0, 2_999).0, Rendered::All);
    player.set_loop(true);
    // Again and again.
    player.set_loop(false);
    player.set_loop(true);
    let (rendered, samples) = ask_when_there(&speaker, 0, 101);
    assert_eq!((rendered, samples[0]), (Rendered::All, 2_999));
    assert_eq!(samples[1..], counted(0, 100));

    // Its sink was told that this is all: that doesn't matter if it stops
    // before that.
    let (player, speaker, _told) = once();
    assert_eq!(speaker.ask(0, 3_000).0, Rendered::Last);
    speaker.tell(playing(0, 0, TimeTicks::now()));
    player.set_loop(true);
    player.pause();
    speaker.tell(stopped(0, 2_900, StopReason::Paused));
    player.play();
    let (rendered, samples) = ask_when_there(&speaker, 1, 200);
    assert_eq!(rendered, Rendered::All);
    assert_eq!(samples[..100], counted(2_900, ROUND));
    assert_eq!(samples[100..], counted(0, 100));

    // Or else it ends.
    let (player, speaker, told) = once();
    assert_eq!(speaker.ask(0, 3_000).0, Rendered::Last);
    player.set_loop(true);
    speaker.tell(stopped(0, ROUND.into(), StopReason::Ended));
    assert!(matches!(told.next(), PlayerEvent::Ended { .. }));
    // Nor once it is over.
    player.set_loop(false);
    player.set_loop(true);
    assert_eq!(frame(&player), f64::from(ROUND));
    assert!(told.has_none());
    // But again after that, from wherever it is sent.
    player.seek(moment(2_000.0));
    let (rendered, samples) = ask_when_there(&speaker, 1, 1_100);
    assert_eq!((rendered, samples[0]), (Rendered::All, 2_000));
    assert_eq!(samples[1_000..], counted(0, 100));
}

#[test]
fn nobody_hears_it_and_it_starts_again_all_the_same() {
    let threads = MediaThreads::new(1);
    let source = Slow::whole(counting(RATE, 800));
    let (player, speaker, told) = player_of(source, &threads, Preload::Auto);
    speaker.none.store(true, Ordering::Relaxed);
    player.set_loop(true);
    told.until(Ready::Enough);
    let start = TimeTicks::now();
    player.play();
    for round in 1..=4 {
        let PlayerEvent::StartsAgain { at } = told.next() else {
            panic!("it ended");
        };
        let took = at.saturating_since(start);
        assert!(took >= Duration::from_millis(100) * round, "{took:?}");
        assert!(rounds(&player) >= round);
        assert!(frame(&player) < 800.0);
    }
    player.set_loop(false);
    told.until_ended();
    assert_eq!(frame(&player), 800.0);
    at_rest(&threads);
}

/// It was heard until then.
#[test]
fn no_room_for_its_sound_it_starts_again_all_the_same() {
    let (player, speaker, told) = looping();
    ask_when_there(&speaker, 0, 2_900);
    has_been_heard(&speaker, 0);
    speaker.tell(AudioEvent::NoRoom);
    assert!(matches!(told.next(), PlayerEvent::StartsAgain { .. }));
    assert_eq!(rounds(&player), 1);
    speaker.calls();
    speaker.tell(AudioEvent::Room);
    let heard = frame(&player);
    let (_, samples) = ask_when_there(&speaker, 1, 200);
    let from = samples[0] as u16;
    assert_eq!(f64::from(from), heard.floor());
    assert_eq!(samples, counted(from, from + 200));
}

#[test]
fn what_is_too_short_or_at_its_end_just_ends() {
    for (frames, again) in [(79, false), (80, true)] {
        let (player, speaker, told) = player(Slow::whole(counting(RATE, frames)));
        player.set_loop(true);
        told.until(Ready::Enough);
        player.play();
        let (rendered, _) = ask_when_there(&speaker, 0, 100);
        assert_eq!(rendered == Rendered::All, again, "{frames}");
    }
    // Its last frame, and what is after that.
    for (to, again) in [(2_999.0, true), (3_000.0, false)] {
        let (player, speaker, told) = looping();
        player.seek(moment(to));
        until_sought(&told, 1, Ready::Enough);
        let (rendered, _) = ask_when_there(&speaker, 1, 100);
        assert_eq!(rendered == Rendered::All, again, "{to}");
        assert_eq!(frame(&player), to);
    }
}

/// The start of a station's file doesn't come again.
#[test]
fn what_has_no_start_any_more_ends() {
    for (gone, last) in [(0, Rendered::All), (1, Rendered::Last)] {
        let station = Station::new(data("no-xing.mp3"));
        let (player, speaker, told) =
            player_of(station.clone(), &MediaThreads::new(1), Preload::Metadata);
        player.set_loop(true);
        told.until(Ready::Enough);
        station.lets_go_before(gone);
        player.play();
        let (rendered, _) = ask_when_there(&speaker, 0, 30_000);
        assert_eq!(rendered, last);
    }
}

/// Where it is about, there may be more of it than until its end.
#[test]
fn where_it_is_about_it_starts_again_after_all_of_it() {
    let frames = CD.stream(&mut Random(1), 3_000, |at| if at < 1_000 { 11 } else { 1 });
    let (player, speaker, told) = player(Slow::whole(frames.concat()));
    let PlayerEvent::Metadata {
        duration: Some(duration),
        ..
    } = told.next()
    else {
        panic!("no duration");
    };
    player.set_loop(true);
    player.seek(28.0);
    until_sought(&told, 1, Ready::Enough);
    player.play();
    let (mut at_end, mut before) = (0, 0.0);
    loop {
        assert_eq!(ask_when_there(&speaker, 1, 22_050).0, Rendered::All);
        has_been_heard(&speaker, 1);
        if rounds(&player) > 0 {
            break;
        }
        let position = player.position(TimeTicks::now());
        assert!((before..=duration).contains(&position), "{position}");
        at_end += u32::from(position == duration);
        before = position;
    }
    assert!(at_end > 2, "{at_end}");
    assert!(player.position(TimeTicks::now()) < 0.5);
}

/// A file whose start can't be read again once its end was: that fails, or
/// waits until it is let or something else is wanted.
struct Once {
    file: Arc<Slow>,
    fails: bool,
    /// Its end was read; its start may be again; not what is read now.
    ended: AtomicBool,
    let_again: AtomicBool,
    interrupted: AtomicBool,
    waits: AtomicBool,
}

impl Once {
    fn new(frames: u32, fails: bool) -> Arc<Self> {
        Arc::new(Self {
            file: Slow::whole(counting(RATE, frames)),
            fails,
            ended: AtomicBool::new(false),
            let_again: AtomicBool::new(false),
            interrupted: AtomicBool::new(false),
            waits: AtomicBool::new(false),
        })
    }

    fn until_it_waits(&self) {
        while !self.waits.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

impl DataSource for Once {
    fn read(&self, position: u64, buffer: &mut [u8]) -> Result<usize, ReadError> {
        while position < 1_000
            && self.ended.load(Ordering::Relaxed)
            && !self.let_again.load(Ordering::Relaxed)
        {
            if self.fails {
                return Err(ReadError::Network);
            }
            if self.interrupted.load(Ordering::Relaxed) {
                return Err(ReadError::Interrupted);
            }
            self.waits.store(true, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(1));
        }
        let read = self.file.read(position, buffer)?;
        let ends = Some(position + read as u64) == self.byte_len();
        self.ended.fetch_or(ends, Ordering::Relaxed);
        Ok(read)
    }

    fn available(&self, position: u64) -> u64 {
        position
    }

    fn byte_len(&self) -> Option<u64> {
        self.file.byte_len()
    }

    fn can_jump(&self) -> Jumps {
        Jumps::Yes
    }

    fn interrupt(&self, interrupted: bool) {
        self.interrupted.store(interrupted, Ordering::Relaxed);
    }

    fn abort(&self) {
        self.interrupted.store(true, Ordering::Relaxed);
    }
}

#[test]
fn what_fails_as_it_starts_again_is_an_error() {
    let (player, _speaker, told) = player(Once::new(60_000, true));
    player.set_loop(true);
    told.until(Ready::Enough);
    player.seek(moment(58_000.0));
    told.until_event(PlayerEvent::Error(Error::Read(ReadError::Network)));
    assert_eq!(frame(&player), 58_000.0);
}

/// It has not started again before there is something of that: it waits at its
/// end.
#[test]
fn it_starts_again_late() {
    for heard in [true, false] {
        let source = Once::new(60_000, false);
        let (player, speaker, told) = player(source.clone());
        speaker.none.store(!heard, Ordering::Relaxed);
        player.set_loop(true);
        told.until(Ready::Enough);
        player.seek(moment(57_000.0));
        until_sought(&told, 1, Ready::Future);
        player.play();
        source.until_it_waits();
        if heard {
            assert_eq!(ask_when_there(&speaker, 1, 3_000).0, Rendered::All);
            assert_eq!(speaker.ask(1, 100), (Rendered::NotYet, vec![]));
            has_been_heard(&speaker, 1);
            speaker.tell(stopped(1, 3_000, StopReason::Starved));
        }
        // Its thread waits for the file: its time goes on as somebody asks.
        while frame(&player) < 60_000.0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        told.until(Ready::Current);
        assert_eq!(rounds(&player), 0, "{heard}");
        assert_eq!(frame(&player), 60_000.0);
        source.let_again.store(true, Ordering::Relaxed);
        if heard {
            assert_eq!(
                ask_when_there(&speaker, 1, 100),
                (Rendered::All, counted(0, 100))
            );
            speaker.tell(playing(1, 3_000, long_ago()));
        }
        while !matches!(told.next(), PlayerEvent::StartsAgain { .. }) {}
        assert_eq!(rounds(&player), 1, "{heard}");
        assert!(frame(&player) < 60_000.0);
    }
}

/// What it waits for isn't waited for if it is not to start again.
#[test]
fn it_ends_though_its_start_does_not_come() {
    for how in ["given all", "run out", "nobody hears"] {
        let source = Once::new(60_000, false);
        let threads = MediaThreads::new(1);
        let (player, speaker, told) = player_of(source.clone(), &threads, Preload::Auto);
        speaker.none.store(how == "nobody hears", Ordering::Relaxed);
        player.set_loop(true);
        told.until(Ready::Enough);
        player.seek(moment(57_000.0));
        until_sought(&told, 1, Ready::Future);
        player.play();
        source.until_it_waits();
        if how == "nobody hears" {
            while frame(&player) < 60_000.0 {
                std::thread::sleep(Duration::from_millis(1));
            }
            // Its thread is let go of the file: it sees to the rest.
            player.set_loop(false);
            told.until_ended();
            continue;
        }
        assert_eq!(ask_when_there(&speaker, 1, 3_000).0, Rendered::All);
        assert_eq!(speaker.ask(1, 100), (Rendered::NotYet, vec![]));
        if how == "run out" {
            speaker.tell(stopped(1, 3_000, StopReason::Starved));
        }
        speaker.calls();
        player.set_loop(false);
        assert_eq!(speaker.calls(), [Call::Ready], "{how}");
        assert_eq!(speaker.ask(1, 100), (Rendered::Last, vec![]), "{how}");
        // Nor is it an error that it didn't come.
        at_rest(&threads);
        let told = told.rest();
        let is_error = |event: &PlayerEvent| matches!(event, PlayerEvent::Error(_));
        assert!(!told.iter().any(is_error), "{how}: {told:?}");
    }
}
