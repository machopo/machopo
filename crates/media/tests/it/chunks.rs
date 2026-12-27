//! A player of what a page gives piece by piece, with a speaker, a screen and decoders
//! that do what the test says.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use gfx::Size;
use ipc::TimeTicks;
use media::{
    AudioEvent, ChunkDemuxer, MediaThreads, Player, PlayerEvent, Ready, Rendered,
    SourceBufferState, VideoPixels,
};
use protocol::audio::StopReason;

use crate::files::{File, data, decode};
use crate::hardware::{Hardware, Kind};
use crate::mp3_frames::Random;
use crate::mp4::{RATE, counting};
use crate::mp4_fragments::indexed;
use crate::mp4_pictures::{KIND, Kind as Form, Movie};
use crate::player::{long_ago, playing};
use crate::player_video::{Cinema, Device, FRAMES, LONG, Parts, hardware, times};
use crate::screen::Shown;
use crate::speaker::{Call, Sinks, Speaker, client};
use crate::video_decoder::{HAS_H264, Real, content, is_same};

/// One of a page's `SourceBuffer`s, and what there is to give it.
struct Buffer {
    state: SourceBufferState,
    /// What says what the others are of, and those.
    init: Vec<u8>,
    fragments: Vec<Vec<u8>>,
    /// Of which type they are.
    types: Types,
    /// The same of another file, if there is one, that a page may go on with.
    other: Option<(Types, Vec<u8>, Vec<Vec<u8>>)>,
}

/// What a page says of a file: its type, and its `codecs`.
type Types = (&'static str, &'static str);

const OF_MOVIE: Types = ("video/mp4", "avc1.64000c, flac");
const OF_MP4: Types = ("video/mp4", "avc1.64000c, mp4a.40.2");
const OF_WEBM: Types = ("video/webm", "vp9, opus");

/// What a `file` in fragments starts with, and those; or its clusters, if it is WebM.
fn parts(file: &[u8]) -> (Vec<u8>, Vec<Vec<u8>>) {
    let (name, before) = if file.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        (&[0x1f, 0x43, 0xb6, 0x75], 0)
    } else {
        (b"moof", 4)
    };
    let is_start = |at: &usize| file[*at..].starts_with(name);
    let starts = (before..file.len()).filter(is_start);
    let mut starts: Vec<_> = starts.map(|at| at - before).collect();
    starts.push(file.len());
    let fragments = starts
        .windows(2)
        .map(|part| file[part[0]..part[1]].to_vec());
    (file[..starts[0]].to_vec(), fragments.collect())
}

impl Buffer {
    /// For a `file` in fragments.
    fn of(chunks: &ChunkDemuxer, types: Types, file: &[u8]) -> Self {
        let (init, fragments) = parts(file);
        Self {
            state: chunks.add(types.0, types.1).unwrap(),
            init,
            fragments,
            types,
            other: None,
        }
    }

    /// The first one that has both.
    fn of_movie(chunks: &ChunkDemuxer, movie: &Movie, count: usize) -> Self {
        let file = movie.fragments(Form { count, ..KIND });
        let mut buffer = Self::of(chunks, OF_MOVIE, &file);
        buffer.init();
        buffer
    }

    fn push(&mut self, data: Vec<u8>) {
        self.state.push(data);
        while self.state.parse().unwrap() {}
    }

    fn init(&mut self) {
        self.push(self.init.clone());
    }

    /// It goes on with the other file, which it says; if there is one.
    fn changes(&mut self) {
        if let Some((types, init, fragments)) = &mut self.other {
            if *types != self.types {
                std::mem::swap(types, &mut self.types);
                assert!(self.state.change_type(self.types.0, self.types.1));
            }
            std::mem::swap(init, &mut self.init);
            std::mem::swap(fragments, &mut self.fragments);
            self.init();
        }
    }

    fn give(&mut self, fragments: Range<usize>) {
        for at in fragments {
            self.push(self.fragments[at].clone());
        }
    }

    fn give_all(&mut self) {
        self.give(0..self.fragments.len());
    }
}

/// A movie of `count` pictures, `each` of them in a fragment, and what plays it.
fn cinema(count: usize, each: usize) -> (ChunkDemuxer, Buffer, Cinema) {
    let chunks = ChunkDemuxer::new();
    let buffer = Buffer::of_movie(&chunks, &Movie::new(count), each);
    let cinema = cinema_of(&chunks, count, &hardware(Kind::Works));
    (chunks, buffer, cinema)
}

fn cinema_of(chunks: &ChunkDemuxer, count: usize, hardware: &Arc<Hardware>) -> Cinema {
    let parts = Parts::of(Vec::new(), Some(hardware.clone()));
    parts.plays_from(Some(chunks.clone()), times(count), RATE)
}

/// The sound of a movie from frame `from` on, as a speaker has it.
fn assert_sound(samples: &[i32], from: u64) {
    let expected = (from..).map(|frame| i32::from(frame as i16));
    assert!(
        samples.iter().copied().eq(expected.take(samples.len())),
        "{from}"
    );
}

/// It gives what the movie has next, `count` frames of it or up to its end.
fn gives(cinema: &mut Cinema, count: u64) -> Rendered {
    let from = cinema.at();
    let (rendered, samples) = cinema.give(count);
    assert_sound(&samples, from);
    rendered
}

/// It plays to its end, each picture being seen in its turn, and the sound with them.
fn plays_out(cinema: &mut Cinema, end: u64) {
    while gives(cinema, FRAMES) != Rendered::Last {
        cinema.sees(cinema.is_heard());
    }
    assert_eq!(cinema.at(), end);
    cinema.is_heard();
    cinema.stops(StopReason::Ended);
    cinema.told.until_ended();
    cinema.screen.until_told(*cinema.times.last().unwrap(), &[]);
}

#[test]
fn what_a_page_gives_is_played_as_a_file_is() {
    for (is_apart, each) in [(false, 9), (false, 1), (false, 27), (true, 9), (true, 4)] {
        let chunks = ChunkDemuxer::new();
        let movie = Movie::new(27);
        let mut buffers = Vec::new();
        if is_apart {
            let alone = Movie {
                sound: counting(0),
                ..movie
            };
            let file = alone.fragments(Form {
                count: each,
                ..KIND
            });
            buffers.push(Buffer::of(&chunks, ("video/mp4", "avc1.64000c"), &file));
            let sound = indexed(27 * FRAMES as usize);
            buffers.push(Buffer::of(&chunks, ("audio/mp4", "flac"), &sound));
            for buffer in &mut buffers {
                buffer.init();
            }
        } else {
            buffers.push(Buffer::of_movie(&chunks, &movie, each));
        }
        let mut cinema = cinema_of(&chunks, 27, &hardware(Kind::Works));
        // How long it is is for the page to know.
        assert!(matches!(
            cinema.told.next(),
            PlayerEvent::Metadata {
                duration: None,
                video: Some(_),
                has_sound: true
            }
        ));
        for buffer in &mut buffers {
            buffer.give_all();
            cinema.player.loaded();
        }
        chunks.end_of_stream();
        cinema.player.loaded();
        cinema.told.until(Ready::Enough);
        cinema.sees_one();
        cinema.player.play();
        plays_out(&mut cinema, FRAMES * 27);
        assert_eq!(cinema.screen.seen(), cinema.times);
        assert_eq!(cinema.player.position(TimeTicks::now()), 27.0 / 25.0);
        assert_eq!(chunks.duration(), 27.0 / 25.0);
    }
}

/// It has been played as far as it goes, as its speaker says.
fn starves(cinema: &mut Cinema, frames: u64) {
    while cinema.at() + FRAMES <= frames {
        assert_eq!(gives(cinema, FRAMES), Rendered::All);
        cinema.is_heard();
    }
    cinema.settles();
    let asked = cinema.speaker.ask(0, FRAMES as u32);
    assert_eq!(asked, (Rendered::NotYet, Vec::new()));
    cinema.stops(StopReason::Starved);
    cinema.told.until(Ready::Current);
}

/// Where nothing is yet it stops, and goes on by itself.
#[test]
fn it_goes_on_once_there_is_more() {
    let (chunks, mut buffer, mut cinema) = cinema(99, 9);
    buffer.give(0..2);
    cinema.player.loaded();
    cinema.told.until(Ready::Enough);
    cinema.player.play();
    // All of the sound until the last picture ends.
    starves(&mut cinema, 32_000);
    assert_eq!(cinema.at(), FRAMES * 18);
    assert_eq!(cinema.player.position(TimeTicks::now()), 0.72);

    // It doesn't, if what comes is later.
    buffer.give(3..11);
    chunks.end_of_stream();
    cinema.player.loaded();
    cinema.settles();
    assert!(cinema.told.has_none());
    assert_eq!(cinema.speaker.ask(0, FRAMES as u32).0, Rendered::NotYet);
    chunks.reopen();
    buffer.give(2..3);
    chunks.end_of_stream();
    cinema.player.loaded();
    cinema.told.until(Ready::Enough);
    cinema.catches_up(FRAMES * 36);
    plays_out(&mut cinema, FRAMES * 99);
}

/// A page gives it as it is made, by a clock that began long ago, and takes out what was
/// played.
#[test]
fn it_goes_on_for_ever() {
    const BEGAN: f64 = 1_798_243_200.0;
    let (chunks, mut buffer, mut cinema) = cinema(99, 9);
    assert!(chunks.set_duration(f64::INFINITY));
    buffer.state.set_timestamp_offset(BEGAN);
    let began = Duration::from_secs_f64(BEGAN);
    let movie = cinema.times.iter().map(|time| began + *time);
    let movie: Vec<_> = movie.collect();
    // The next ones are ready, too: its decoder keeps up.
    let sees = |cinema: &Cinema, picture: usize| {
        let ready = movie.len().min(picture + 4) - picture;
        let is_it = |shown: &[Shown]| shown[0].0.time == movie[picture] && shown.len() == ready;
        cinema.screen.until(is_it);
    };
    buffer.give(0..2);
    cinema.player.loaded();
    cinema.told.until_known();
    // It would wait where nothing is.
    assert_eq!(cinema.player.seek(BEGAN), 1);
    cinema.sought(1);
    cinema.screen.until_seen(movie[0]);
    cinema.player.play();
    // In the middle a sink begins as if it was flushed.
    cinema.is_from(1, 0);
    // Seconds are only so exact: a picture may be due a little later than its first frame.
    assert_eq!(gives(&mut cinema, 100), Rendered::All);
    for at in 2..12 {
        for picture in (at - 2) * 9..(at - 1) * 9 {
            assert_eq!(gives(&mut cinema, FRAMES), Rendered::All);
            cinema.is_heard();
            sees(&cinema, picture + 1);
        }
        let now = cinema.player.position(TimeTicks::now());
        let expected = BEGAN + ((at - 1) * 9) as f64 / 25.0;
        assert!((now - expected).abs() < 0.01, "{now} {expected}");
        buffer.state.remove(0.0, now - 0.4);
        if at < 11 {
            buffer.give(at..at + 1);
        }
        cinema.player.loaded();
        let [(first, last)] = chunks.buffered()[..] else {
            panic!("{:?}", chunks.buffered());
        };
        assert!(
            first > now - 0.8 && last < now + 0.8,
            "{first} {now} {last}"
        );
    }
    assert_eq!(chunks.duration(), f64::INFINITY);
    chunks.end_of_stream();
    cinema.player.loaded();
    for picture in 91..99 {
        assert_eq!(gives(&mut cinema, FRAMES), Rendered::All);
        cinema.is_heard();
        sees(&cinema, picture);
    }
    assert_eq!(gives(&mut cinema, FRAMES), Rendered::Last);
    assert_eq!(cinema.at(), FRAMES * 99);
    assert_eq!(cinema.screen.seen(), movie);
}

/// The first fragment has the pictures 0, 1, 2 and 4: the next one is made from the last
/// two of those, which its decoder doesn't have any more.
#[test]
fn it_goes_on_after_the_end() {
    #[derive(Debug, PartialEq)]
    enum When {
        /// It is only known that there is an end.
        Known,
        /// The speaker has been told so, but hasn't come to it.
        Asked,
        /// It has.
        Over,
    }
    // The last picture ends then: the sound before that.
    const END: u64 = FRAMES * 5;
    const CAUGHT_UP: u64 = 27;
    for when in [When::Known, When::Asked, When::Over] {
        let (chunks, mut buffer, mut cinema) = cinema(99, 4);
        buffer.give(0..1);
        chunks.end_of_stream();
        cinema.player.loaded();
        cinema.told.until(Ready::Enough);
        assert_eq!(chunks.duration(), 0.2);
        cinema.player.play();
        if when != When::Known {
            assert_eq!(gives(&mut cinema, 8_000), Rendered::All);
            let (rendered, silence) = cinema.give(FRAMES);
            assert_eq!((rendered, silence), (Rendered::Last, vec![0; 820]));
            cinema.is_heard();
            cinema.screen.until_seen(LONG * 4);
        }
        if when == When::Over {
            cinema.stops(StopReason::Ended);
            cinema.told.until_ended();
            assert_eq!(cinema.player.position(TimeTicks::now()), 0.2);
        }

        chunks.reopen();
        buffer.give(1..25);
        cinema.player.loaded();
        chunks.end_of_stream();
        cinema.player.loaded();
        if when == When::Asked {
            cinema.stops(StopReason::Ended);
        }
        if when != When::Known {
            // It has another one for what follows, which fades in.
            cinema.is_from(1, END);
            cinema.speaker.wait_for(Call::Play);
            assert_eq!(gives(&mut cinema, FRAMES), Rendered::All);
        } else {
            assert_eq!(gives(&mut cinema, 8_000), Rendered::All);
            // What was thought to be silence was decoded as that.
            assert_eq!(cinema.give(820), (Rendered::All, vec![0; 820]));
        }
        cinema.catches_up(FRAMES * CAUGHT_UP);
        plays_out(&mut cinema, FRAMES * 99);
        // None is missing of what follows, though the first may have come too late.
        let seen = cinema.screen.seen();
        assert!(
            seen.ends_with(&cinema.times[CAUGHT_UP as usize..]),
            "{when:?}"
        );
        assert!(seen.is_sorted(), "{when:?}");
    }
}

/// It is known by then where the next end is, which isn't the one that it was told of.
#[test]
fn it_may_have_another_end_by_the_time_it_is_there() {
    let (chunks, mut buffer, mut cinema) = cinema(99, 4);
    buffer.give(0..1);
    chunks.end_of_stream();
    cinema.player.loaded();
    cinema.told.until(Ready::Enough);
    cinema.player.play();
    assert_eq!(gives(&mut cinema, 8_000), Rendered::All);
    assert_eq!(cinema.give(FRAMES), (Rendered::Last, vec![0; 820]));
    // Nothing is new yet.
    chunks.reopen();
    chunks.end_of_stream();
    cinema.player.loaded();
    cinema.settles();
    assert!(cinema.told.has_none());
    // Up to the ninth picture, without the eighth.
    chunks.reopen();
    buffer.give(1..2);
    chunks.end_of_stream();
    cinema.player.loaded();
    cinema.settles();
    cinema.stops(StopReason::Ended);
    cinema.is_from(1, FRAMES * 5);
    cinema.speaker.wait_for(Call::Play);
    assert_eq!(gives(&mut cinema, 15_000 - FRAMES * 5), Rendered::All);
    assert_eq!(cinema.give(FRAMES), (Rendered::Last, vec![0; 876]));
    assert!(!cinema.told.has_ended());
    cinema.is_heard();
    cinema.stops(StopReason::Ended);
    cinema.told.until_ended();
    cinema.screen.until_seen(LONG * 8);
    assert_eq!(cinema.player.position(TimeTicks::now()), 0.36);
}

/// The speaker was told what the last of it is, and says that it has come to that as there
/// may be more, or is.
#[test]
fn it_may_go_on_as_its_speaker_comes_to_the_end() {
    let chunks = ChunkDemuxer::new();
    // Ten blocks of it in each fragment.
    let sound = indexed(40_000);
    let mut buffer = Buffer::of(&chunks, ("audio/mp4", "flac"), &sound);
    buffer.init();
    let speaker = Speaker::new();
    speaker.has_both.store(true, Ordering::Relaxed);
    let (client, told) = client();
    let sinks = Arc::new(Sinks(speaker.clone()));
    let player = Player::of_chunks(chunks.clone(), sinks, None, &MediaThreads::new(1), client);
    let ends_at = |frame| {
        let position = player.position(TimeTicks::now());
        assert_eq!(position, f64::from(frame) / f64::from(RATE));
    };
    let gives = |flushes, from: u64| {
        let samples = loop {
            speaker.calls();
            match speaker.ask(flushes, 9_000) {
                (Rendered::NotYet, _) => speaker.wait_for(Call::Ready),
                (Rendered::All, samples) => break samples,
                (Rendered::Last, _) => panic!("{from}"),
            }
        };
        assert_sound(&samples, from);
        let (rendered, samples) = speaker.ask(flushes, 2_000);
        assert_eq!((rendered, samples.len()), (Rendered::Last, 1_000));
        assert_sound(&samples, from + 9_000);
        speaker.tell(playing(flushes, 0, long_ago()));
    };
    // Nobody has asked where it is since it began.
    let ends = |flushes| {
        speaker.tell(AudioEvent::Stopped {
            flushes,
            frame: 10_000,
            at: TimeTicks::now(),
            reason: StopReason::Ended,
        });
    };

    buffer.give(0..1);
    chunks.end_of_stream();
    player.loaded();
    told.until(Ready::Enough);
    player.play();
    speaker.wait_for_source();
    gives(0, 0);
    // Nothing is there yet.
    chunks.reopen();
    player.loaded();
    assert!(told.has_none());
    ends(0);
    ends_at(10_000);
    let current = PlayerEvent::Ready(Ready::Current);
    assert_eq!(told.rest(), [current]);

    buffer.give(1..2);
    chunks.end_of_stream();
    player.loaded();
    told.until(Ready::Enough);
    gives(1, 10_000);
    // All of what follows is there, and is read by then, most likely.
    chunks.reopen();
    buffer.give(2..3);
    chunks.end_of_stream();
    player.loaded();
    std::thread::sleep(Duration::from_millis(30));
    ends(1);
    ends_at(20_000);
    gives(1, 20_000);

    // It has come to it before there may be more.
    ends(1);
    told.until_ended();
    chunks.reopen();
    player.loaded();
    ends_at(30_000);
    assert_eq!(told.rest(), [current]);
}

/// How large the others are, where some are 320 by 240.
const LARGE: (u32, u32) = (640, 480);

/// `count` pictures and a player for them, eighteen of each size by turns, up to those
/// that are to change `until` last.
fn changing(
    count: usize,
    until: usize,
    hardware: &Arc<Hardware>,
) -> (ChunkDemuxer, Buffer, Cinema) {
    let movie = Movie::new(count);
    let chunks = ChunkDemuxer::new();
    let mut buffer = Buffer::of_movie(&chunks, &movie, 9);
    let other = movie.said_otherwise(LARGE).fragments(KIND);
    let (init, fragments) = parts(&other);
    buffer.other = Some((OF_MOVIE, init, fragments));
    let cinema = cinema_of(&chunks, count, hardware);
    for at in 0..until / 9 {
        if at > 0 && at % 2 == 0 {
            buffer.changes();
        }
        buffer.give(at..at + 1);
    }
    cinema.player.loaded();
    cinema.told.until(Ready::Enough);
    (chunks, buffer, cinema)
}

/// How large each is that is among `pictures`, and when those are seen: by turns.
fn sizes(times: &[Duration], pictures: Range<usize>) -> Vec<(Size, Vec<Duration>)> {
    let size = |at: usize| match at / 18 % 2 {
        0 => Size::new(320, 240),
        _ => Size::new(LARGE.0, LARGE.1),
    };
    let pictures: Vec<_> = pictures.collect();
    let alike = pictures.chunk_by(|one, next| size(*one) == size(*next));
    alike
        .map(|alike| (size(alike[0]), alike.iter().map(|at| times[*at]).collect()))
        .collect()
}

/// Whichever pictures were decoded by each, as they are seen.
fn decoded(hardware: &Hardware) -> Vec<(Size, Vec<Duration>)> {
    let mut decoded = hardware.decoded_by_each();
    decoded.iter_mut().for_each(|(_, times)| times.sort());
    decoded
}

/// Another decoder has those of another size, once the one before has given all it had;
/// none is missing, nor any of the sound, which has another one, too.
#[test]
fn it_may_change_midway() {
    let hardware = hardware(Kind::Works);
    let (chunks, _buffer, mut cinema) = changing(99, 99, &hardware);
    chunks.end_of_stream();
    cinema.player.loaded();
    cinema.player.play();
    let mut resized = Vec::new();
    loop {
        let from = cinema.at() / FRAMES;
        let rendered = gives(&mut cinema, FRAMES);
        if rendered == Rendered::Last {
            break;
        }
        cinema.sees(cinema.is_heard());
        for event in cinema.told.rest() {
            if let PlayerEvent::Resized(size) = event {
                resized.push((from + 1, size));
            }
        }
    }
    assert_eq!(cinema.screen.seen(), cinema.times);
    let expected = sizes(&cinema.times, 0..99);
    assert_eq!(decoded(&hardware), expected);
    assert_eq!(expected.len(), 6);
    let expected = (1..)
        .map(|at| at * 18)
        .zip(expected[1..].iter().map(|(size, _)| *size));
    assert!(resized.into_iter().eq(expected));
    assert_eq!((cinema.player.quality().dropped, hardware.most()), (0, 1));
}

/// The pictures that are lost are of both sizes: it is known of each what it is.
#[test]
fn what_is_decoded_again_is_as_it_was() {
    let hardware = hardware(Kind::Works);
    let (_chunks, _buffer, mut cinema) = changing(99, 99, &hardware);
    cinema.player.play();
    cinema.plays_to(FRAMES * 17);
    // Those that follow the last one are there, of the other size.
    assert_eq!(hardware.made(), 2);
    cinema.screen.lose();
    cinema.catches_up(FRAMES * 30);
    let again = &decoded(&hardware)[2..];
    let expected = sizes(&cinema.times, 9..36);
    assert_eq!(again.len(), 2);
    for ((size, times), (is_of, all)) in again.iter().zip(&expected) {
        // From the last that was due and is made from no other; those that are late by
        // then may be left out.
        assert_eq!((size, times[0]), (is_of, all[0]));
        assert!(times.iter().all(|time| all.contains(time)));
    }
    // And if it is sent back, and on.
    for (at, to) in [(1, 20_u32), (2, 80), (3, 40), (4, 3)] {
        cinema.player.seek(f64::from(to) / 25.0);
        cinema.sought(at);
        let to = FRAMES * u64::from(to);
        cinema.is_from(at, to);
        cinema.plays_to(to + FRAMES * 5);
    }
}

/// What follows is of another type, though that is the same: it starts anew.
#[test]
fn it_may_be_said_to_be_of_another_type() {
    // Nothing reads it meanwhile: some of what is replaced as it is read isn't seen.
    let chunks = ChunkDemuxer::new();
    let mut buffer = Buffer::of_movie(&chunks, &Movie::new(27), 9);
    buffer.give(0..1);
    let len = buffer.fragments[1].len();
    let part = buffer.fragments[1][..len - 9].to_vec();
    buffer.push(part);
    assert!(buffer.state.is_in_segment());
    assert!(buffer.state.change_type(OF_MOVIE.0, OF_MOVIE.1));
    assert!(!buffer.state.is_in_segment());
    // It has to say again what it has.
    buffer.state.push(buffer.fragments[1].clone());
    assert!(buffer.state.parse().is_err());
    buffer.state.reset();
    buffer.init();
    buffer.give(1..3);
    chunks.end_of_stream();
    let mut cinema = cinema_of(&chunks, 27, &hardware(Kind::Works));
    cinema.told.until(Ready::Enough);
    cinema.player.play();
    plays_out(&mut cinema, FRAMES * 27);
    assert_eq!(cinema.screen.seen(), cinema.times);
}

/// Nothing of the next size is there yet but what says so.
#[test]
fn what_changes_may_not_be_there_yet() {
    let hardware = hardware(Kind::Works);
    let (chunks, mut buffer, mut cinema) = changing(36, 18, &hardware);
    buffer.changes();
    cinema.player.loaded();
    cinema.player.play();
    starves(&mut cinema, 32_000);
    assert_eq!(hardware.made(), 1);
    buffer.give(2..4);
    chunks.end_of_stream();
    cinema.player.loaded();
    cinema.told.until(Ready::Enough);
    cinema.catches_up(FRAMES * 21);
    plays_out(&mut cinema, FRAMES * 36);
    let (decoded, expected) = (decoded(&hardware), sizes(&cinema.times, 0..36));
    assert_eq!((decoded.len(), &decoded[1]), (2, &expected[1]));
    // As nobody waited for each, some may have been too late.
    assert_eq!(decoded[0].0, expected[0].0);
}

/// What is seen stays until there is something where it was sent.
#[test]
fn it_waits_where_it_was_sent_until_something_is_there() {
    let (chunks, mut buffer, mut cinema) = cinema(99, 9);
    buffer.give(0..1);
    cinema.player.loaded();
    cinema.sees_one();
    for (seeks, plays) in [(1, false), (3, true)] {
        if plays {
            cinema.player.play();
        }
        cinema.player.seek(2.0);
        cinema.settles();
        cinema.screen.until_told(Duration::ZERO, &[]);
        buffer.give(4..5);
        cinema.player.loaded();
        cinema.settles();
        cinema.screen.until_told(Duration::ZERO, &[]);
        // There is one picture before it that it is made from, and two that follow
        // until the next one that is made from no other.
        buffer.give(5..11);
        cinema.player.loaded();
        cinema.sought(seeks);
        // The sink that it had where it was is flushed.
        cinema.is_from(plays.into(), FRAMES * 50);
        if !plays {
            cinema.sees_one();
            cinema.player.seek(0.0);
            cinema.screen.until_told(Duration::ZERO, &[]);
            buffer.state.remove(1.0, f64::INFINITY);
        }
    }
    assert_eq!(gives(&mut cinema, FRAMES), Rendered::All);
    cinema.sees(cinema.is_heard());
    chunks.end_of_stream();
    cinema.player.loaded();
    plays_out(&mut cinema, FRAMES * 99);
}

/// The page takes the `SourceBuffer` away that has the sound, or the pictures.
#[test]
fn one_of_them_may_be_gone() {
    for is_sound in [true, false] {
        let chunks = ChunkDemuxer::new();
        let alone = Movie {
            sound: counting(0),
            ..Movie::new(99)
        };
        let file = alone.fragments(KIND);
        let mut pictures = Buffer::of(&chunks, ("video/mp4", "avc1.64000c"), &file);
        let file = indexed(99 * FRAMES as usize);
        let mut sound = Buffer::of(&chunks, ("audio/mp4", "flac"), &file);
        for buffer in [&mut pictures, &mut sound] {
            buffer.init();
            buffer.give(0..1);
        }
        let mut cinema = cinema_of(&chunks, 99, &hardware(Kind::Works));
        cinema.sees_one();
        cinema.player.play();
        if is_sound {
            // Ten blocks of it.
            pictures.give(1..11);
            cinema.player.loaded();
            starves(&mut cinema, 10_000);
            drop(sound);
        } else {
            // Nor is there any after the ninth picture ends.
            sound.give_all();
            cinema.player.loaded();
            starves(&mut cinema, 16_000);
            drop(pictures);
        }
        cinema.player.loaded();
        cinema.told.until(Ready::Future);
        chunks.end_of_stream();
        cinema.player.loaded();
        if is_sound {
            assert_eq!(gives(&mut cinema, 10_000 - 5 * FRAMES), Rendered::All);
            assert_eq!(cinema.give(5_000), (Rendered::All, vec![0; 5_000]));
            cinema.catches_up(FRAMES * 27);
            cinema.plays_out();
        } else {
            while gives(&mut cinema, FRAMES) != Rendered::Last {
                cinema.is_heard();
            }
        }
        assert_eq!(cinema.at(), FRAMES * 99);
    }
}

/// What a page does with a player until `seconds`, and with what that plays, in any
/// order. Returns how often it was sent somewhere.
fn does_anything(
    random: &mut Random,
    chunks: &ChunkDemuxer,
    buffer: &mut Buffer,
    cinema: &Cinema,
    (device, seconds): (&mut Device, usize),
) -> u32 {
    let (player, speaker) = (&cinema.player, &cinema.speaker);
    let mut seeks = 0;
    for _ in 0..random.below(80) {
        match random.below(18) {
            0 | 1 => player.play(),
            2 => player.pause(),
            3 | 4 => seeks = player.seek(random.below(seconds * 105) as f64 / 100.0),
            5 => player.set_loop(random.below(2) == 0),
            6 => player.set_playback_rate(random.below(40) as f64 / 10.0 + 0.1, true),
            7 if cinema.screen.is_open() => cinema.screen.lose(),
            8 if device.is_open => speaker.tell(AudioEvent::NoRoom),
            9 if device.is_open => speaker.tell(AudioEvent::Room),
            10 => std::thread::sleep(Duration::from_micros(random.below(3_000) as u64)),
            11 => {
                chunks.end_of_stream();
                player.loaded();
            }
            12 => {
                let from = random.below(seconds * 100) as f64 / 100.0;
                let len = random.below(seconds * 50) as f64 / 100.0;
                chunks.reopen();
                buffer.state.remove(from, from + len);
                player.loaded();
            }
            13 => {
                // It is cut off in the middle.
                let one = &buffer.fragments[random.below(buffer.fragments.len())];
                let part = one[..random.below(one.len())].to_vec();
                chunks.reopen();
                buffer.push(part);
                buffer.state.reset();
                player.loaded();
            }
            14 | 15 => {
                chunks.reopen();
                if random.below(3) == 0 {
                    buffer.changes();
                }
                let from = random.below(buffer.fragments.len());
                let to = buffer.fragments.len().min(from + 1 + random.below(8));
                buffer.give(from..to);
                player.loaded();
            }
            _ => drop(device.play(speaker, random.below(20_000) as u32)),
        }
    }
    seeks
}

/// All that is there to be heard, and the pictures that are seen with it.
fn heard_of(chunks: &ChunkDemuxer, times: Vec<Duration>, count: u64) -> (Vec<i32>, Cinema) {
    let mut cinema = Parts::of(Vec::new(), None).plays_from(Some(chunks.clone()), times, 48_000);
    chunks.end_of_stream();
    cinema.player.loaded();
    cinema.told.until(Ready::Enough);
    cinema.player.play();
    let mut heard = Vec::new();
    loop {
        let (rendered, samples) = cinema.give(count);
        heard.extend(samples);
        if rendered == Rendered::Last {
            return (heard, cinema);
        }
        let at = cinema.is_heard();
        if !cinema.times.is_empty() {
            cinema.sees(at);
        }
    }
}

/// Each picture, and each frame of the sound, just when the file has it.
#[test]
fn webm_is_played_as_the_file_is() {
    let file = data("pictures.webm");
    let decoded = Real::vp9().decoded;
    let chunks = ChunkDemuxer::new();
    let mut buffer = Buffer::of(&chunks, OF_WEBM, &file);
    buffer.init();
    assert_eq!(buffer.fragments.len(), 2);
    buffer.give_all();
    let times: Vec<_> = decoded.iter().map(|(time, _)| *time).collect();
    let (heard, cinema) = heard_of(&chunks, times, 1_000);
    let sound = decode(File::new(file)).unwrap();
    let expected = sound.samples.iter();
    let expected = expected.map(|sample| (sample * 32_768.0) as i32);
    assert_eq!(heard.len(), sound.samples.len());
    let is_off = |(at, (was, found)): &(usize, (i32, &i32))| (was - **found).abs() > 1 && *at > 0;
    assert_eq!(expected.zip(&heard).enumerate().find(is_off), None);
    cinema.screen.until_told(*cinema.times.last().unwrap(), &[]);
    assert_eq!(cinema.screen.seen(), cinema.times);
}

/// Its first packet gives nothing, so it starts with the second one: after 12 ms, which
/// are 265 frames of it.
#[test]
fn vorbis_is_heard_when_its_blocks_say() {
    let (mut webm, _) = crate::webm::of("chirp.oga");
    webm.tick = 1_000_000;
    assert_eq!((webm.packets[1].1 + 500_000) / 1_000_000, 12);
    let chunks = ChunkDemuxer::new();
    let mut buffer = Buffer::of(&chunks, ("audio/webm", "vorbis"), &webm.file());
    buffer.init();
    buffer.give_all();
    let (heard, _cinema) = heard_of(&chunks, Vec::new(), 4_000);
    let len = heard.len() as f64 / 48_000.0;
    assert!((4.99..5.1).contains(&len), "{len}");
    let sound = |frame: usize| {
        let time = frame as f64 / 48_000.0 - 265.0 / 22_050.0;
        let phase = std::f64::consts::TAU * (200.0 + 300.0 * time) * time;
        0.7 * phase.sin()
    };
    // From one second on, and in each tenth of one.
    for (at, part) in heard[..4 * 48_000].chunks(4_800).enumerate().skip(1) {
        let frames = (at * 4_800..).zip(part);
        let off = frames.map(|(frame, found)| (sound(frame) - f64::from(*found) / 32_768.0).abs());
        let off = off.sum::<f64>() / 4_800.0;
        assert!(off < 0.05, "{at}: {off}");
    }
}

/// Whatever the page does, and in which order: in the end it is what it gave last.
#[test]
fn it_comes_through_all_that_a_page_does() {
    const COUNT: usize = 99;
    let movie = Movie::new(COUNT);
    let files = [movie.clone(), movie.said_otherwise(LARGE)].map(|movie| {
        [1, 4, 9, 27].map(|each| {
            movie.fragments(Form {
                count: each,
                ..KIND
            })
        })
    });
    let packets = movie.pictures.packets();
    // Its pictures are none that a decoder in earnest would take: that is only for the
    // others.
    let decoded = [Real::h264(), Real::vp9()].map(|real| [real.decoded, real.sent]);
    let real = [
        (OF_MP4, "pictures-fragments.mp4"),
        (OF_WEBM, "pictures.webm"),
    ];
    let real = real.map(|(types, name)| (types, data(name)));
    for seed in 0..80 {
        let mut random = Random((seed + 1) * 0x9e37_79b9);
        let chunks = ChunkDemuxer::new();
        let hardware = hardware(Kind::Works);
        let is_real = seed % 2 == 0;
        let (count, rate, mut buffer) = if is_real {
            let first = random.below(2);
            let [(types, file), (others, other)] = [&real[first], &real[1 - first]];
            let mut buffer = Buffer::of(&chunks, *types, file);
            let (init, fragments) = parts(other);
            buffer.other = Some((*others, init, fragments));
            (48, 24, buffer)
        } else {
            let mut buffer = Buffer::of(&chunks, OF_MOVIE, &files[0][random.below(4)]);
            let (init, fragments) = parts(&files[1][random.below(4)]);
            buffer.other = Some((OF_MOVIE, init, fragments));
            (COUNT, 25, buffer)
        };
        let cinema = cinema_of(&chunks, COUNT, &hardware);
        let (player, speaker) = (&cinema.player, &cinema.speaker);
        buffer.init();
        player.loaded();
        let mut device = Device::default();
        let mut seeks = 0;
        for _ in 0..2 {
            let device = (&mut device, count / rate + 1);
            let sent = does_anything(&mut random, &chunks, &mut buffer, &cinema, device);
            seeks = seeks.max(sent);
            // This process is to go on then, whichever file it is by now.
            if is_real && HAS_H264 && random.below(2) == 0 {
                hardware.lose();
            }
        }

        // It is sent to one of the pictures.
        chunks.reopen();
        // Or its first pictures may be thought to go on after what it gave last.
        buffer.state.reset();
        buffer.give_all();
        chunks.end_of_stream();
        player.loaded();
        cinema.told.until_known();
        player.pause();
        let decoded = &decoded[usize::from(buffer.types == OF_WEBM)];
        let at = random.below(count);
        let mut to = at as f64 / rate as f64;
        if is_real {
            // One file says it a little too early, the other to the millisecond.
            to = to.max(decoded[0][at].0.as_secs_f64());
        }
        assert_eq!(player.seek(to), seeks + 1, "{seed}");
        cinema.sought(seeks + 1);
        let time = |at: usize| {
            if is_real {
                decoded[0][at].0
            } else {
                LONG * at as u32
            }
        };
        let seen = cinema.screen.until_seen(time(at));
        let is_in_memory = matches!(seen.pixels, VideoPixels::InMemory(_));
        let is_it = if is_real {
            is_same(&content(&seen), &decoded[usize::from(!is_in_memory)][at].1)
        } else {
            let mut packets = packets.iter();
            let packet = packets.find(|packet| packet.time == Some(seen.time));
            content(&seen) == packet.unwrap().data[..]
        };
        assert!(is_it, "{seed}");
        drop(seen);
        assert_eq!(player.position(TimeTicks::now()), to, "{seed}");

        // And plays from there to its end.
        player.set_loop(false);
        player.set_playback_rate(1.0, false);
        // What was asked for before it was sent there is over.
        device.play(speaker, 0);
        player.play();
        let mut heard = Vec::new();
        while !cinema.told.has_ended() {
            heard.extend(device.play(speaker, 4_000));
        }
        cinema.screen.until_seen(time(count - 1));
        if !is_real {
            // The frame that is played then: which one that is may be off by one, as
            // the moment is rounded.
            let from = (to * f64::from(RATE)) as u64;
            assert_sound(&heard, from);
            assert_eq!(heard.len() as u64, COUNT as u64 * FRAMES - from, "{seed}");
        }
    }
}
