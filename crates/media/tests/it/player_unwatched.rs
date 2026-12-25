//! Players for whose pictures nobody waits: after ten seconds they do without a
//! decoder, and go on with another one as soon as somebody does.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use ipc::TimeTicks;
use media::{MediaThreads, PlayerEvent, ReadError, Ready, Rendered};
use protocol::audio::StopReason;

use crate::hardware::{Hardware, Kind};
use crate::mp4::{Index, RATE};
use crate::mp4_pictures::Movie;
use crate::player_seek::until_sought;
use crate::player_video::{
    Cinema, FRAMES, LONG, Large, Parts, hardware, kept, leaves_nothing, times,
};
use crate::speaker::Slow;

/// For how long nobody waits before the decoder goes.
const LEFT: Duration = Duration::from_secs(10);

/// One of a movie of so many pictures, that is ready to play.
fn cinema(count: usize) -> (Cinema, Arc<Hardware>) {
    let hardware = hardware(Kind::Works);
    let cinema = Parts::of_movie(&Movie::new(count), &hardware).plays(times(count), RATE);
    cinema.told.until(Ready::Enough);
    (cinema, hardware)
}

/// Its decoder goes, which isn't sooner than that long after `since`, and only the
/// picture is left that is seen.
fn rests(hardware: &Hardware, since: Instant) {
    hardware.until_gone(1);
    let after = since.elapsed();
    assert!(after >= LEFT, "{after:?}");
}

/// It is heard until `frame`, whatever is seen.
fn hears_to(cinema: &mut Cinema, frame: u64) {
    while cinema.at() < frame {
        assert_eq!(cinema.give(FRAMES).0, Rendered::All);
        cinema.is_heard();
    }
}

#[test]
fn one_that_never_played() {
    let since = Instant::now();
    let (mut cinema, hardware) = cinema(99);
    rests(&hardware, since);
    cinema.sees_one();
    cinema.settles();
    assert_eq!(hardware.made(), 1);
    // It plays as any other.
    cinema.player.play();
    cinema.plays_out();
    assert_eq!(cinema.screen.seen(), cinema.times);
    assert_eq!(hardware.made(), 2);
}

/// Its sound waits until the pictures are there that go with it.
#[test]
fn one_that_is_paused() {
    let hardware = hardware(Kind::Waits);
    let mut cinema = Parts::of_movie(&Movie::new(99), &hardware).plays(times(99), RATE);
    hardware.until_made(1);
    hardware.go_on(1_000);
    cinema.told.until(Ready::Enough);
    cinema.player.play();
    cinema.plays_to(FRAMES * 25);
    let since = Instant::now();
    cinema.player.pause();
    cinema.stops(StopReason::Paused);
    rests(&hardware, since);
    cinema.sees_one();
    let before = hardware.decoded().len();

    cinema.player.play();
    cinema.is_from(1, FRAMES * 25);
    while hardware.made() < 2 {
        cinema.settles();
    }
    // It is seven pictures from the last key.
    hardware.go_on(6);
    cinema.settles();
    assert_eq!(cinema.speaker.ask(1, 1).0, Rendered::NotYet);
    cinema.sees_one();
    hardware.go_on(1_000);
    cinema.plays_out();
    assert_eq!(cinema.screen.seen(), cinema.times);
    assert_eq!(hardware.decoded()[before], LONG * 18);
}

/// There is nothing more to do for its pictures by then, whether it is seen or not.
#[test]
fn one_that_is_at_its_last_picture() {
    let (mut cinema, hardware) = cinema(27);
    cinema.player.play();
    cinema.plays_to(FRAMES * 26);
    cinema.settles();
    let since = Instant::now();
    cinema.screen.is_seen(false);
    rests(&hardware, since);
    cinema.sees_one();
}

#[test]
fn one_that_has_ended() {
    for is_silent in [false, true] {
        let (mut cinema, hardware) = cinema(9);
        cinema.speaker.none.store(is_silent, Ordering::Relaxed);
        cinema.player.play();
        let since = if is_silent {
            cinema.told.until_ended();
            Instant::now() - LONG * 2
        } else {
            let since = Instant::now();
            cinema.plays_out();
            since
        };
        rests(&hardware, since);
        cinema.screen.until_told(LONG * 8, &[]);
        cinema.player.pause();
        cinema.player.seek(0.0);
        until_sought(&cinema.told, 1, Ready::Enough);
        cinema.screen.until_told(Duration::ZERO, &[]);
    }
}

/// It is heard all the same, and as somebody sees it again it shows what is due.
#[test]
fn one_that_nobody_sees() {
    let (mut cinema, hardware) = cinema(500);
    cinema.player.play();
    cinema.plays_to(FRAMES * 3);
    let since = Instant::now();
    cinema.screen.is_seen(false);
    // Not at once.
    cinema.plays_to(FRAMES * 20);
    rests(&hardware, since);
    cinema.sees_one();
    let before = hardware.decoded().len();
    // What is over doesn't count.
    hears_to(&mut cinema, FRAMES * 382);
    cinema.settles();
    assert_eq!(hardware.decoded().len(), before);
    assert_eq!(hardware.made(), 1);

    cinema.screen.is_seen(true);
    cinema.sees(cinema.is_heard());
    assert_eq!(hardware.decoded()[before], LONG * 378);
    cinema.plays_out();
    let seen = [&cinema.times[..21], &cinema.times[382..]].concat();
    assert_eq!(cinema.screen.seen(), seen);
    assert_eq!(hardware.made(), 2);
}

#[test]
fn one_that_nobody_sees_or_hears() {
    let (cinema, hardware) = cinema(400);
    cinema.speaker.none.store(true, Ordering::Relaxed);
    let since = Instant::now();
    cinema.player.play();
    cinema.screen.is_seen(false);
    rests(&hardware, since);
    let before = hardware.decoded().len();
    let position = cinema.player.position(TimeTicks::now());
    assert!(position > 9.0, "{position}");
    while cinema.player.position(TimeTicks::now()) < 11.0 {
        cinema.settles();
    }
    assert_eq!(hardware.decoded().len(), before);
    cinema.screen.is_seen(true);
    let is_there = |time: Duration| time > Duration::from_millis(10_900);
    cinema
        .screen
        .until(|shown| shown.len() == 4 && is_there(shown[0].0.time));
    let from = hardware.decoded()[before];
    assert!(from > Duration::from_secs(10), "{from:?}");
}

/// What is over is forgotten all the while: all of it would be more than is kept.
#[test]
fn one_without_sound() {
    let since = Instant::now();
    let hardware = hardware(Kind::Works);
    let mut parts = Parts::of_movie(&Movie::new(1), &hardware);
    parts.source = Arc::new(Large::of(450, 900 << 10));
    let cinema = parts.plays(times(450), RATE);
    cinema.told.until(Ready::Enough);
    cinema.screen.is_seen(false);
    cinema.player.play();
    rests(&hardware, since);
    let before = hardware.decoded().len();
    cinema.told.until_ended();
    // Of what isn't read any more nothing would be waited for.
    let after = since.elapsed();
    assert!(after >= LONG * 450, "{after:?}");
    assert_eq!(hardware.decoded().len(), before);
}

/// Its sound waits for them for as long as somebody may come back.
#[test]
fn one_whose_pictures_are_late() {
    let since = Instant::now();
    let hardware = hardware(Kind::Waits);
    let mut cinema = Parts::of_movie(&Movie::new(99), &hardware).plays(times(99), RATE);
    hardware.until_made(1);
    // The first is there, and too few of the next.
    hardware.go_on(4);
    cinema.screen.until(|shown| !shown.is_empty());
    cinema.screen.is_seen(false);
    cinema.player.play();
    cinema.speaker.wait_for_source();
    cinema.settles();
    assert_eq!(cinema.speaker.ask(0, 1).0, Rendered::NotYet);
    rests(&hardware, since);
    hears_to(&mut cinema, FRAMES * 20);
}

/// Whatever is done with it meanwhile.
#[test]
fn one_that_is_played_unseen() {
    let since = Instant::now();
    let (mut cinema, hardware) = cinema(99);
    cinema.screen.is_seen(false);
    rests(&hardware, since);
    // Its sound doesn't wait for pictures.
    cinema.player.play();
    hears_to(&mut cinema, FRAMES * 20);
    cinema.settles();
    assert_eq!(hardware.made(), 1);
    // The one is found that it is sent to.
    cinema.player.seek(2.0);
    until_sought(&cinema.told, 1, Ready::Enough);
    cinema.is_from(1, FRAMES * 50);
    cinema.sees_one();
    assert_eq!(hardware.made(), 2);
    cinema.screen.is_seen(true);
    cinema.plays_out();
    assert_eq!(hardware.made(), 2);
}

/// From the last key on there may be so many pictures that it would take long to
/// catch up.
#[test]
fn one_whose_keys_are_far_apart() {
    let mut movie = Movie::new(500);
    movie.pictures.keys = vec![0, 360];
    let hardware = hardware(Kind::Works);
    let mut cinema = Parts::of_movie(&movie, &hardware).plays(times(500), RATE);
    cinema.told.until(Ready::Enough);
    cinema.player.play();
    cinema.plays_to(FRAMES * 3);
    let since = Instant::now();
    cinema.screen.is_seen(false);
    rests(&hardware, since);
    hears_to(&mut cinema, FRAMES * 299);
    cinema.settles();
    assert_eq!(hardware.made(), 1);

    // It is as if somebody saw it, until there is another key.
    hears_to(&mut cinema, FRAMES * 301);
    cinema.catches_up(FRAMES * 310);
    cinema.plays_to(FRAMES * 359);
    assert_eq!(hardware.count(), 1);
    hears_to(&mut cinema, FRAMES * 360);
    hardware.until_gone(1);
    cinema.sees_one();
    hears_to(&mut cinema, FRAMES * 420);
    cinema.settles();
    assert_eq!(hardware.made(), 2);
    cinema.screen.is_seen(true);
    cinema.sees(cinema.is_heard());
    cinema.plays_out();
    assert_eq!(hardware.made(), 3);
}

/// The time begins again whenever somebody comes back.
#[test]
fn one_that_is_seen_now_and_then() {
    let (mut cinema, hardware) = cinema(99);
    cinema.player.play();
    cinema.plays_to(FRAMES * 3);
    for _ in 0..2 {
        cinema.screen.is_seen(false);
        std::thread::sleep(LEFT / 5 * 3);
        assert_eq!(hardware.count(), 1);
        cinema.screen.is_seen(true);
    }
    cinema.plays_out();
    assert_eq!(cinema.screen.seen(), cinema.times);
    assert_eq!(hardware.made(), 1);
}

/// They aren't on the screen, but somebody asks for them now and then.
#[test]
fn one_whose_pictures_are_asked_for() {
    let (mut cinema, hardware) = cinema(99);
    let asks = |cinema: &Cinema, at| cinema.player.picture(at).unwrap().time;
    cinema.player.play();
    cinema.plays_to(FRAMES * 3);
    cinema.screen.is_seen(false);
    for _ in 0..2 {
        std::thread::sleep(LEFT / 5 * 3);
        asks(&cinema, TimeTicks::now());
        assert_eq!(hardware.count(), 1);
    }
    let since = Instant::now();
    cinema.plays_to(FRAMES * 20);
    rests(&hardware, since);

    // The last that was there, and then those that are due.
    hears_to(&mut cinema, FRAMES * 40);
    cinema.settles();
    assert_eq!(hardware.made(), 1);
    assert_eq!(asks(&cinema, cinema.is_heard()), LONG * 20);
    // Though nothing else happens.
    hardware.until_made(2);
    cinema.sees(cinema.is_heard());
    assert_eq!(asks(&cinema, cinema.is_heard()), LONG * 40);
    assert_eq!(hardware.made(), 2);
    let since = Instant::now();

    // One that is paused stays as it is, whoever asks.
    cinema.player.pause();
    cinema.stops(StopReason::Paused);
    rests(&hardware, since);
    asks(&cinema, TimeTicks::now());
    cinema.settles();
    assert_eq!((hardware.made(), hardware.count()), (2, 0));
}

/// Paused, the decoder stays if it would take long to come back.
#[test]
fn one_that_is_paused_far_from_a_key() {
    let mut movie = Movie::new(400);
    movie.pictures.keys = vec![0];
    let hardware = hardware(Kind::Works);
    let mut cinema = Parts::of_movie(&movie, &hardware).plays(times(400), RATE);
    cinema.told.until(Ready::Enough);
    cinema.player.play();
    cinema.plays_to(FRAMES * 310);
    cinema.player.pause();
    cinema.stops(StopReason::Paused);
    std::thread::sleep(LEFT + LEFT / 10);
    assert_eq!(hardware.count(), 1);
    cinema.player.play();
    cinema.is_from(1, FRAMES * 310);
    cinema.plays_out();
    assert_eq!(cinema.screen.seen(), cinema.times);
    assert_eq!(hardware.made(), 1);
}

/// What it had was only on the GPU.
#[test]
fn one_whose_picture_is_lost() {
    let since = Instant::now();
    let (mut cinema, hardware) = cinema(99);
    cinema.player.seek(1.0);
    until_sought(&cinema.told, 1, Ready::Enough);
    cinema.is_from(1, FRAMES * 25);
    rests(&hardware, since);
    cinema.screen.lose();
    while hardware.made() < 2 {
        cinema.settles();
    }
    cinema.sees_one();
    cinema.player.play();
    cinema.plays_out();
}

/// No thread waits for each of them, and all have theirs in time.
#[test]
fn many_at_once() {
    let threads = MediaThreads::new(2);
    let since = Instant::now();
    let mut all: Vec<_> = (0..9)
        .map(|_| {
            let hardware = hardware(Kind::Works);
            let mut parts = Parts::of_movie(&Movie::new(27), &hardware);
            parts.threads = threads.clone();
            let cinema = parts.plays(times(27), RATE);
            cinema.told.until(Ready::Enough);
            (cinema, hardware)
        })
        .collect();
    // The last one had to wait for those before it, but not for that long.
    assert!(since.elapsed() < LEFT);
    let (playing, others) = all.split_at_mut(1);
    // One of the threads is taken all the while.
    let (cinema, _) = &mut playing[0];
    cinema.player.play();
    cinema.plays_to(FRAMES * 9);
    for (cinema, hardware) in others {
        rests(hardware, since);
        cinema.sees_one();
    }
    assert_eq!(playing[0].1.count(), 1);
}

/// While a thread waits for the time at which it is to look at one, there may be no
/// other for the next.
#[test]
fn one_that_comes_while_another_rests() {
    let threads = MediaThreads::new(1);
    let of_movie = |hardware: &Arc<Hardware>| {
        let mut parts = Parts::of_movie(&Movie::new(27), hardware);
        parts.threads = threads.clone();
        parts.plays(times(27), RATE)
    };
    let hardware = [(); 2].map(|()| hardware(Kind::Works));
    let since = Instant::now();
    let first = of_movie(&hardware[0]);
    first.told.until(Ready::Enough);
    std::thread::sleep(LEFT / 10);
    let next = of_movie(&hardware[1]);
    next.told.until(Ready::Enough);
    assert!(since.elapsed() < LEFT);
    rests(&hardware[0], since);
}

/// Whichever has something to do for longer.
#[test]
fn the_first_goes_first() {
    let threads = MediaThreads::new(2);
    let of_movie = |hardware: &Arc<Hardware>| {
        let mut parts = Parts::of_movie(&Movie::new(27), hardware);
        parts.threads = threads.clone();
        parts.plays(times(27), RATE)
    };
    let (slow, fast) = (hardware(Kind::Waits), hardware(Kind::Works));
    let first = of_movie(&slow);
    slow.until_made(1);
    // Some are there, and there are to be more.
    slow.go_on(4);
    first.screen.until(|shown| !shown.is_empty());
    std::thread::sleep(LEFT / 2);
    let since = Instant::now();
    let next = of_movie(&fast);
    next.told.until(Ready::Enough);
    std::thread::sleep(LEFT / 10);
    slow.go_on(1_000);
    slow.until_gone(1);
    assert!(since.elapsed() < LEFT);
    rests(&fast, since);
}

/// Of a file that can't be read any further nothing follows.
#[test]
fn one_that_has_failed() {
    let bytes = Movie::new(99).file(Index::First);
    let source = Slow::new(bytes.clone(), bytes.len() / 2);
    let hardware = hardware(Kind::Works);
    let mut parts = Parts::of_movie(&Movie::new(99), &hardware);
    parts.source = source.clone();
    let mut cinema = parts.plays(times(99), RATE);
    cinema.told.until(Ready::Enough);
    cinema.player.play();
    cinema.plays_to(FRAMES * 9);
    source.fails(ReadError::Network);
    let is_error = |event: &PlayerEvent| matches!(event, PlayerEvent::Error(_));
    while !is_error(&cinema.told.next()) {}
    hardware.until_gone(1);
}

/// Nothing keeps it until the time has come at which it was to be looked at.
#[test]
fn one_that_is_dropped() {
    let hardware = hardware(Kind::Works);
    let movie = Movie::new(99);
    let mut parts = Parts::of_movie(&movie, &hardware);
    let (source, file) = kept(movie.file(Index::First));
    parts.source = source;
    let cinema = parts.plays(times(99), RATE);
    cinema.told.until(Ready::Enough);
    cinema.settles();
    let since = Instant::now();
    leaves_nothing(cinema, &hardware, &file);
    assert!(since.elapsed() < LEFT / 2);
}
