//! What the thread that mixes gives ahead of time to the system's callback,
//! which mustn't wait for anything: no lock, and no memory to allocate.
//!
//! One end writes and the other reads, each a value of its own that only one
//! thread has, so atomics are enough: a frame is written before `written`
//! says so, and read before `read` does.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use ipc::TimeTicks;

use crate::StereoFrame;
use crate::device::AHEAD;
use crate::output_stream::{FADE, Ramp, after, duration_of, frames_in};

/// How much there is room for. A callback takes 10 ms or so, but another
/// program may have set the device to many times that.
const CAPACITY: Duration = Duration::from_millis(500);

/// How long the callback may stay away before the device is given up: longer
/// than any takes to start. Not every system says when a device is no more.
const SILENT: Duration = Duration::from_secs(5);

/// How many callbacks in a row that say their sound is heard at once are not
/// believed: some systems say so until they have found out, and for once
/// after a sleep.
const NOT_BELIEVED: u32 = 20;

/// `first_heard` while it isn't known.
const UNKNOWN: u64 = u64::MAX;

struct Shared {
    sample_rate: u32,
    opened: TimeTicks,
    /// Each sample by its bits.
    frames: Box<[[AtomicU32; 2]]>,
    /// How many frames there were since the opening.
    written: AtomicU64,
    read: AtomicU64,
    /// In nanoseconds since `opened`: when the first frame would have been
    /// heard, had they all played without a break up to the last callback;
    /// and when that was.
    first_heard: AtomicU64,
    called: AtomicU64,
    /// The system said that no more will come of it.
    lost: AtomicBool,
}

impl Shared {
    fn since_opened(&self, at: TimeTicks) -> u64 {
        nanos(at.saturating_since(self.opened))
    }
}

fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

/// Both ends of a ring for a device opened at `now`.
pub(crate) fn ring(sample_rate: u32, now: TimeTicks) -> (RingWriter, RingReader) {
    let frames = frames_in(CAPACITY, sample_rate).max(1);
    let shared = Arc::new(Shared {
        sample_rate,
        opened: now,
        frames: (0..frames).map(|_| Default::default()).collect(),
        written: AtomicU64::new(0),
        read: AtomicU64::new(0),
        first_heard: AtomicU64::new(UNKNOWN),
        called: AtomicU64::new(0),
        lost: AtomicBool::new(false),
    });
    let reader = RingReader {
        shared: Arc::clone(&shared),
        at: 0,
        at_once: 0,
        fade: Ramp::new(sample_rate),
    };
    (RingWriter { shared, at: 0 }, reader)
}

/// The place in the ring after `at`.
fn next_place(at: usize, places: usize) -> usize {
    let next = at.saturating_add(1);
    if next < places { next } else { 0 }
}

/// The end of the thread that mixes.
pub(crate) struct RingWriter {
    shared: Arc<Shared>,
    /// The place of the next frame.
    at: usize,
}

impl RingWriter {
    pub(crate) fn sample_rate(&self) -> u32 {
        self.shared.sample_rate
    }

    /// It began to call the callback only now: opening it took a while.
    pub(crate) fn started(&self, now: TimeTicks) {
        let now = self.shared.since_opened(now);
        self.shared.called.fetch_max(now, Ordering::Relaxed);
    }

    /// How long ago the callback was.
    fn since_called(&self, now: TimeTicks) -> Duration {
        let called = Duration::from_nanos(self.shared.called.load(Ordering::Relaxed));
        now.saturating_since(after(self.shared.opened, called))
    }

    pub(crate) fn is_lost(&self, now: TimeTicks) -> bool {
        self.shared.lost.load(Ordering::Relaxed) || self.since_called(now) >= SILENT
    }

    /// How many frames it hasn't read yet.
    fn unread(&self) -> usize {
        let written = self.shared.written.load(Ordering::Relaxed);
        let read = self.shared.read.load(Ordering::Acquire);
        usize::try_from(written.saturating_sub(read)).unwrap_or(usize::MAX)
    }

    /// How many more frames to write now. What the callback takes at once,
    /// however much, is made up for as time goes, so that the renderers are
    /// asked for a little at a time: when it comes again there is as much
    /// more as what makes up for this end being late. None until it is known
    /// when one is heard.
    pub(crate) fn room(&self, now: TimeTicks) -> usize {
        if self.shared.first_heard.load(Ordering::Relaxed) == UNKNOWN {
            return 0;
        }
        let unread = self.unread();
        let ahead = AHEAD.saturating_add(self.since_called(now));
        frames_in(ahead, self.shared.sample_rate)
            .min(self.shared.frames.len())
            .saturating_sub(unread)
    }

    /// When the next frame written is heard.
    pub(crate) fn next_heard(&self) -> TimeTicks {
        let written = self.shared.written.load(Ordering::Relaxed);
        let first = Duration::from_nanos(self.shared.first_heard.load(Ordering::Relaxed));
        let played = duration_of(written, self.shared.sample_rate);
        after(self.shared.opened, first.saturating_add(played))
    }

    /// Those there is no place for are dropped; there are none if there were
    /// no more than `room`.
    pub(crate) fn write(&mut self, frames: &[StereoFrame]) {
        let places = self.shared.frames.len();
        let free = places.saturating_sub(self.unread());
        let mut written = self.shared.written.load(Ordering::Relaxed);
        for frame in frames.iter().take(free) {
            if let Some([left, right]) = self.shared.frames.get(self.at) {
                left.store(frame[0].to_bits(), Ordering::Relaxed);
                right.store(frame[1].to_bits(), Ordering::Relaxed);
            }
            self.at = next_place(self.at, places);
            written = written.saturating_add(1);
        }
        self.shared.written.store(written, Ordering::Release);
    }
}

/// The end of the system's callback.
pub(crate) struct RingReader {
    shared: Arc<Shared>,
    at: usize,
    /// How many callbacks in a row said that theirs is heard at once.
    at_once: u32,
    /// Silent once it has nothing to play.
    fade: Ramp,
}

impl RingReader {
    /// One callback, at `now`, for `frames` frames, the first of which is
    /// heard after `delay`: gives `play` each of them.
    pub(crate) fn call(
        &mut self,
        now: TimeTicks,
        delay: Duration,
        frames: usize,
        mut play: impl FnMut(StereoFrame),
    ) {
        let shared = &*self.shared;
        let places = shared.frames.len();
        let written = shared.written.load(Ordering::Acquire);
        let mut read = shared.read.load(Ordering::Relaxed);
        let fade = frames_in(FADE, shared.sample_rate) as u64;
        for _ in 0..frames {
            let unread = written.saturating_sub(read);
            // Before the first there was nothing to break off, and it is to
            // be as loud as it is.
            if written > 0 {
                self.fade.toward(if unread > fade { 1.0 } else { 0.0 });
            }
            let mut frame = [0.0; 2];
            if unread > 0 {
                if let Some([left, right]) = shared.frames.get(self.at) {
                    frame = [left, right].map(|sample| {
                        f32::from_bits(sample.load(Ordering::Relaxed)) * self.fade.volume
                    });
                }
                self.at = next_place(self.at, places);
                read = read.saturating_add(1);
            }
            play(frame);
        }
        // Before `read`: who sees that these are gone sees since when.
        shared
            .called
            .store(shared.since_opened(now), Ordering::Relaxed);
        shared.read.store(read, Ordering::Release);

        let took = frames as u64;
        self.at_once = if delay.is_zero() {
            self.at_once.saturating_add(1)
        } else {
            0
        };
        if self.at_once == 0 || self.at_once > NOT_BELIEVED {
            // The next one is heard as the last of these was: whether they
            // were from the ring or there was too little in it.
            let next = shared
                .since_opened(now)
                .saturating_add(nanos(delay))
                .saturating_add(nanos(duration_of(took, shared.sample_rate)));
            let played = nanos(duration_of(read, shared.sample_rate));
            shared
                .first_heard
                .store(next.saturating_sub(played), Ordering::Relaxed);
        }
    }

    /// What says that the device is lost.
    pub(crate) fn loser(&self) -> impl Fn() + Send + 'static {
        let shared = Arc::clone(&self.shared);
        move || shared.lost.store(true, Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    /// What a callback takes: 10 ms.
    const CALL: usize = 480;
    const DELAY: Duration = Duration::from_millis(30);

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn call(reader: &mut RingReader, now: TimeTicks, delay: Duration) -> Vec<StereoFrame> {
        let mut played = Vec::new();
        reader.call(now, delay, CALL, |frame| played.push(frame));
        assert_eq!(played.len(), CALL);
        played
    }

    fn numbered(from: usize, frames: usize) -> Vec<StereoFrame> {
        (from..from + frames)
            .map(|n| [(n + 1) as f32, -((n + 1) as f32)])
            .collect()
    }

    #[test]
    fn frames_come_out_as_they_went_in_and_when_it_said() {
        let start = TimeTicks::now();
        let (mut writer, mut reader) = ring(RATE, start);
        assert_eq!(writer.sample_rate(), RATE);
        // Nothing is taken before it is known when it is heard.
        assert_eq!(writer.room(start), 0);
        assert_eq!(call(&mut reader, start, DELAY), [[0.0; 2]; CALL]);
        assert_eq!(writer.room(start), 1_920);

        // More times around the ring than one.
        let (mut wrote, mut played) = (0, Vec::new());
        for n in 1..200 {
            let now = after(start, ms(10 * n));
            // As much as it is about to take, and 40 ms.
            let room = writer.room(now);
            writer.write(&numbered(wrote, room));
            assert_eq!([writer.room(now), writer.unread()], [0, CALL + 1_920]);
            wrote += room;
            let next = duration_of(writer.unread() as u64, RATE);
            played.extend(call(&mut reader, now, DELAY));
            assert_eq!(writer.next_heard(), after(now, DELAY + next), "at {n}");
            assert_eq!(writer.room(now), 0);
        }
        assert_eq!(played, numbered(0, played.len()));

        // What there is no place for doesn't take that of what is there.
        let (mut writer, mut reader) = ring(RATE, start);
        writer.write(&numbered(0, 30_000));
        assert_eq!(writer.unread(), 24_000);
        assert_eq!(call(&mut reader, start, DELAY), numbered(0, CALL));
    }

    #[test]
    fn a_ring_that_runs_out_fades_and_says_when_it_goes_on() {
        let start = TimeTicks::now();
        let (mut writer, mut reader) = ring(RATE, start);
        call(&mut reader, start, DELAY);
        writer.write(&[[1.0; 2]; 700]);
        let first = call(&mut reader, start, DELAY);
        assert_eq!(first[0], [1.0; 2]);
        let last = call(&mut reader, after(start, ms(10)), DELAY);
        // 220 were left, which is within the fade.
        assert!(last[219][0] < 0.1 && last[220..].iter().all(|frame| *frame == [0.0; 2]));
        for pair in first.iter().chain(&last).collect::<Vec<_>>().windows(2) {
            assert!((pair[0][0] - pair[1][0]).abs() < 0.1);
        }
        // What comes next is after the silence.
        assert_eq!(writer.unread(), 0);
        assert_eq!(writer.next_heard(), after(start, ms(20) + DELAY));
        writer.write(&[[1.0; 2]; 960]);
        let again = call(&mut reader, after(start, ms(20)), DELAY);
        assert!(again[0][0] < 0.01 && again[CALL - 1] == [1.0; 2]);
    }

    /// Some systems say 0 at first, or for once; one says nothing else.
    #[test]
    fn a_delay_of_nothing_is_not_believed_at_first() {
        let start = TimeTicks::now();
        let (mut writer, mut reader) = ring(RATE, start);
        call(&mut reader, start, Duration::ZERO);
        assert_eq!(writer.room(start), 0);
        call(&mut reader, after(start, ms(10)), DELAY);
        let heard = writer.next_heard();
        assert_eq!(heard, after(start, ms(20) + DELAY));
        // However long it went on before.
        for n in 2..50 {
            writer.write(&[[1.0; 2]; CALL]);
            call(&mut reader, after(start, ms(10 * n)), DELAY);
        }
        let heard = writer.next_heard();
        assert_eq!(heard, after(start, ms(500) + DELAY));
        writer.write(&[[1.0; 2]; CALL]);
        call(&mut reader, after(start, ms(500)), Duration::ZERO);
        assert_eq!(writer.next_heard(), after(heard, ms(10)));

        let (writer, mut reader) = ring(RATE, start);
        for n in 0..u64::from(NOT_BELIEVED) {
            call(&mut reader, after(start, ms(10 * n)), Duration::ZERO);
            assert_eq!(writer.room(after(start, ms(10 * n))), 0);
        }
        call(&mut reader, after(start, ms(200)), Duration::ZERO);
        assert!(writer.room(after(start, ms(200))) > 0);
        assert_eq!(writer.next_heard(), after(start, ms(210)));
    }

    /// A device set to a long buffer takes more at once than is otherwise
    /// kept ahead: that is there by then, a little at a time.
    #[test]
    fn a_long_callback_has_enough() {
        let start = TimeTicks::now();
        let (mut writer, mut reader) = ring(RATE, start);
        let (mut wrote, mut played) = (0, Vec::new());
        for n in 0..200 {
            let now = after(start, ms(10 * n));
            if n % 16 == 0 {
                reader.call(now, DELAY, 16 * CALL, |frame| played.push(frame));
            }
            let room = writer.room(now);
            // The first is what it never has less than.
            assert!(room == CALL || n % 16 == 0 && room == if n == 0 { 1_920 } else { 0 });
            writer.write(&numbered(wrote, room));
            wrote += room;
        }
        let sound = &played[16 * CALL..];
        assert!(sound.len() > 80_000 && sound == numbered(0, sound.len()));
        // It stays away: never more than there are places for.
        assert_eq!(
            writer.unread() + writer.room(after(start, ms(4_000))),
            24_000
        );
    }

    #[test]
    fn it_is_lost_when_told_so_and_when_the_callback_stays_away() {
        let start = TimeTicks::now();
        let (writer, _reader) = ring(RATE, start);
        assert!(!writer.is_lost(after(start, ms(4_900))));
        assert!(writer.is_lost(after(start, ms(5_100))));
        // Opening it took longer than that.
        writer.started(after(start, ms(7_000)));
        assert!(!writer.is_lost(after(start, ms(11_900))));
        assert!(writer.is_lost(after(start, ms(12_100))));

        let (writer, mut reader) = ring(RATE, start);
        call(&mut reader, after(start, ms(3_000)), DELAY);
        assert!(!writer.is_lost(after(start, ms(7_900))));
        assert!(writer.is_lost(after(start, ms(8_100))));

        let (writer, reader) = ring(RATE, start);
        let lose = reader.loser();
        assert!(!writer.is_lost(start));
        lose();
        assert!(writer.is_lost(start));
    }

    /// Each end on a thread of its own, neither waiting for the other.
    #[test]
    fn two_threads_lose_nothing() {
        // Miri sees a frame that is read before it is there, as processors
        // other than x86 have it, but is slow.
        const FRAMES: usize = if cfg!(miri) { 2_000 } else { 300_000 };
        // A small ring, to go around it often.
        const RATE: u32 = 1_000;
        const FADE: usize = 5;
        let start = TimeTicks::now();
        let (mut writer, mut reader) = ring(RATE, start);
        // It is loud all the while: what is fewer than a fade isn't read.
        call(&mut reader, start, DELAY);
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let mut wrote = 0;
                while wrote < FRAMES {
                    let frames = writer.room(start).min(FRAMES - wrote);
                    writer.write(&numbered(wrote, frames));
                    wrote += frames;
                    std::thread::yield_now();
                }
            });
            let mut played = 0;
            while played < FRAMES - FADE {
                // Not `Acquire`: the callback is to do it itself.
                let written = reader.shared.written.load(Ordering::Relaxed);
                let unread = (written - reader.shared.read.load(Ordering::Relaxed)) as usize;
                let frames = unread.saturating_sub(FADE).min(CALL);
                reader.call(start, DELAY, frames, |frame| {
                    assert_eq!(frame, numbered(played, 1)[0]);
                    played += 1;
                });
                std::thread::yield_now();
            }
        });
    }
}
