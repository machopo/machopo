//! Players whose pictures only another process decodes, which may go, or be yet to come:
//! they wait for the next, and go on from the last key. Their sound goes on meanwhile, but
//! doesn't start without them.

use std::sync::Arc;

use ipc::TimeTicks;
use media::{Error, MediaThreads, PlayerEvent, Ready, Tracks, VideoPixels};

use crate::files::data;
use crate::hardware::{Hardware, Kind};
use crate::mp4::RATE;
use crate::mp4_pictures::Movie;
use crate::player_seek::until_sought;
use crate::player_video::{Cinema, FRAMES, LONG, Parts, hardware, times};
use crate::speaker::Slow;
use crate::video_decoder::{Real, content, is_same};

/// How many pictures it has.
const COUNT: usize = 99;

/// What a player is made of whose pictures `hardware` decodes, and nobody else.
fn parts_of(hardware: &Arc<Hardware>) -> Parts {
    let mut parts = Parts::of_movie(&Movie::new(COUNT), hardware);
    parts.own = crate::player_video::hardware(Kind::Missing);
    parts
}

/// The same, playing, once its first picture is there.
fn plays(hardware: &Arc<Hardware>) -> Cinema {
    let cinema = parts_of(hardware).plays(times(COUNT), RATE);
    cinema.told.until(Ready::Enough);
    cinema.player.play();
    cinema
}

/// It plays one more, and so wants another, for which it waits. Returns when the next
/// frame is heard.
fn misses(cinema: &mut Cinema, hardware: &Hardware) -> TimeTicks {
    cinema.give(FRAMES);
    let at = cinema.is_heard();
    hardware.until_waited_for();
    at
}

fn hears_nothing_but_whether_it_is_ready(cinema: &Cinema) {
    let told = cinema.told.rest();
    let is_fine = |event: &PlayerEvent| matches!(event, PlayerEvent::Ready(_));
    assert!(told.iter().all(is_fine), "{told:?}");
}

/// What the file has is known without: only its first picture waits.
#[test]
fn one_that_is_yet_to_come() {
    let hardware = hardware(Kind::Works);
    hardware.goes();
    let mut cinema = parts_of(&hardware).plays(times(COUNT), RATE);
    cinema.told.until_known();
    hardware.until_waited_for();
    assert_eq!(hardware.made(), 0);
    assert!(cinema.screen.pictures().is_empty());

    hardware.comes();
    cinema.told.until(Ready::Enough);
    cinema.player.play();
    cinema.plays_out();
    assert_eq!(cinema.screen.seen(), cinema.times);
    assert_eq!(hardware.made(), 1);
}

/// Wherever it is by then, no picture is missing, or seen twice.
#[test]
fn the_next_goes_on_from_the_last_key() {
    for gone_at in [1, 5, 24, 25, 26, 60] {
        let hardware = hardware(Kind::Works);
        let mut cinema = plays(&hardware);
        cinema.plays_to(FRAMES * gone_at);
        hardware.goes();
        let at = misses(&mut cinema, &hardware);
        assert_eq!(hardware.count(), 0, "{gone_at}");
        hardware.comes();
        cinema.sees(at);
        cinema.plays_out();
        assert_eq!(cinema.screen.seen(), cinema.times, "{gone_at}");
        assert_eq!(hardware.made(), 2, "{gone_at}");
        hears_nothing_but_whether_it_is_ready(&cinema);
    }
}

#[test]
fn the_sound_goes_on_meanwhile() {
    let hardware = hardware(Kind::Works);
    let mut cinema = plays(&hardware);
    cinema.plays_to(FRAMES * 10);
    hardware.goes();
    misses(&mut cinema, &hardware);
    while cinema.at() < FRAMES * 50 {
        cinema.give(FRAMES);
        cinema.is_heard();
    }
    let last = cinema.screen.pictures().last().unwrap().0.time;
    assert!(last < LONG * 20, "{last:?}");
    // It sleeps until something happens, as it does for each of those frames.
    let asked = hardware.asked_meanwhile();
    assert!(asked < 1_000, "{asked}");
    hardware.comes();
    cinema.catches_up(FRAMES * 60);
    cinema.plays_out();
}

/// Where it is sent meanwhile, it is once there is another.
#[test]
fn it_may_be_sent_elsewhere_meanwhile() {
    let hardware = hardware(Kind::Works);
    let cinema = parts_of(&hardware).plays(times(COUNT), RATE);
    cinema.told.until(Ready::Enough);
    hardware.goes();
    // It may have all that it needs where it is, but has nothing there.
    cinema.player.seek(LONG.as_secs_f64() * 40.0);
    hardware.until_waited_for();
    let seeks = cinema.player.seek(LONG.as_secs_f64() * 70.0);
    hardware.comes();
    until_sought(&cinema.told, seeks, Ready::Enough);
    cinema.screen.until_seen(LONG * 70);
}

/// It may be for what is in the file that the process goes: that is tried again twice in a
/// row, but as often as it likes if there are pictures in between.
#[test]
fn it_is_not_tried_for_ever() {
    let hardware = hardware(Kind::Waits);
    let cinema = parts_of(&hardware).plays(times(COUNT), RATE);
    cinema.told.until_known();
    let goes = |made| {
        hardware.until_made(made);
        hardware.goes();
    };
    let another_comes = || {
        hardware.until_waited_for();
        hardware.comes();
    };
    goes(1);
    another_comes();
    goes(2);
    another_comes();
    hardware.until_made(3);
    // One picture, and those that may have been before it.
    hardware.go_on(3);
    cinema.screen.until_seen(cinema.times[0]);
    goes(3);
    another_comes();
    goes(4);
    another_comes();
    hardware.until_made(5);
    hears_nothing_but_whether_it_is_ready(&cinema);
    goes(5);
    let error = PlayerEvent::Error(Error::NotSupported);
    cinema.told.until_event(error);
    hardware.comes();
    cinema.settles();
    assert_eq!(hardware.made(), 5);
}

#[test]
fn there_may_be_no_other() {
    for goes_as_it_plays in [false, true] {
        let hardware = hardware(Kind::Works);
        let cinema = if goes_as_it_plays {
            let mut cinema = plays(&hardware);
            cinema.plays_to(FRAMES * 10);
            hardware.goes();
            misses(&mut cinema, &hardware);
            cinema
        } else {
            hardware.goes();
            let cinema = parts_of(&hardware).plays(times(COUNT), RATE);
            cinema.told.until_known();
            hardware.until_waited_for();
            cinema
        };
        hears_nothing_but_whether_it_is_ready(&cinema);
        hardware.never_comes();
        let error = PlayerEvent::Error(Error::NotSupported);
        cinema.told.until_event(error);
    }
}

/// Not even its sound is played, for whoever has another file to go on to that.
#[test]
fn there_may_be_none_from_the_start() {
    let hardware = hardware(Kind::Missing);
    let cinema = parts_of(&hardware).plays(times(COUNT), RATE);
    assert_eq!(
        cinema.told.next(),
        PlayerEvent::Error(Error::NotSupported),
        "before what there is"
    );
}

/// What this process decodes too waits for nobody, nor goes on with the next, which may go
/// as well.
#[test]
fn this_process_goes_on_at_once() {
    let Real { name, decoded, .. } = Real::of_this_process();
    let file = media::open(Slow::whole(data(name)), Tracks::Sound).unwrap();
    let is_own = |cinema: &Cinema, at: usize| {
        let seen = cinema.screen.until_seen(decoded[at].0);
        assert!(matches!(seen.pixels, VideoPixels::InMemory(_)), "{at}");
        assert!(is_same(&content(&seen), &decoded[at].1), "{at}");
    };
    let goes: [Option<fn(&Hardware)>; 3] =
        [None, Some(Hardware::goes), Some(Hardware::is_replaced)];
    for goes_as_it_plays in goes {
        let hardware = hardware(Kind::Works);
        if goes_as_it_plays.is_none() {
            hardware.goes();
        }
        let (bytes, rate) = (data(name), file.rate());
        let of = decoded.iter().map(|(time, _)| *time).collect();
        let mut cinema = Parts::of(bytes, Some(hardware.clone())).plays(of, rate);
        cinema.told.until(Ready::Enough);
        cinema.player.play();
        if let Some(goes) = goes_as_it_plays {
            cinema.plays_to(u64::from(rate) / 2);
            goes(&hardware);
        } else {
            is_own(&cinema, 0);
        }
        cinema.plays_out();
        assert_eq!(cinema.screen.seen(), cinema.times);
        is_own(&cinema, 47);
        assert_eq!(hardware.made(), usize::from(goes_as_it_plays.is_some()));
    }
}

/// Nothing is left of one that waits, once it is gone.
#[test]
fn one_that_waits_may_go() {
    let hardware = hardware(Kind::Works);
    hardware.goes();
    let threads = MediaThreads::new(1);
    let mut parts = parts_of(&hardware);
    parts.threads = threads.clone();
    let Cinema { player, screen, .. } = parts.plays(times(COUNT), RATE);
    hardware.until_waited_for();
    drop(player);
    screen.until_closed();
    hardware.comes();
    assert_eq!(hardware.made(), 0);
    // Nor is its thread.
    let another = crate::player_video::hardware(Kind::Works);
    let mut parts = parts_of(&another);
    parts.threads = threads;
    parts.plays(times(COUNT), RATE).told.until(Ready::Enough);
}
