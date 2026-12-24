//! The pictures of the pages' videos: which ones come next in each, as its
//! player says (`SetVideoFrames`), and which one it shows as the display
//! refreshes (Firefox's `ImageComposite`; Chromium's video is a sink of its
//! own, and its renderer picks the picture to submit there). What a frame's
//! `Material::Video` draws is looked up here as it is drawn, so a video
//! goes on with no new frame of its page's.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use ipc::TimeTicks;
use protocol::viz::{FrameSinkId, MAX_VIDEO_STREAMS, Mailbox, VIDEO_TIME_BIAS, VideoStreamId};
use viz_platform::{MIN_VSYNC_INTERVAL, VSyncTick};

use crate::display::SharedImageHandle;

/// A picture this close to the refresh it is picked for has the times of
/// those after it moved ([`Bias`]).
const CLOSE: Duration = Duration::from_micros(1500);

/// When the display refreshes: `last` before a tick, and each `interval`
/// from there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Refresh {
    tick: TimeTicks,
    last: TimeTicks,
    interval: Duration,
}

impl Refresh {
    pub(crate) fn new(tick: TimeTicks, last: TimeTicks, interval: Duration) -> Self {
        Self {
            tick,
            last,
            interval: interval.max(MIN_VSYNC_INTERVAL),
        }
    }

    /// As `tick` says, whose time is this process's own alone: `now` and
    /// `now_ticks` are the same moment on both clocks.
    pub(crate) fn of(tick: VSyncTick, now: Instant, now_ticks: TimeTicks) -> Self {
        let ticks = |at| {
            let ago = now.saturating_duration_since(at);
            now_ticks.checked_sub(ago).unwrap_or(now_ticks)
        };
        Self::new(ticks(tick.timestamp), ticks(tick.refresh), tick.interval)
    }

    /// When what is drawn `now` is seen: for an interval from the tick, at
    /// the refresh after `last`, and so on. What is drawn from one tick to
    /// the next is seen at once, wherever in between the display refreshes.
    ///
    /// A window's compositor may take a refresh more to show it, which isn't
    /// counted, as Chromium doesn't: every picture is as much later.
    pub(crate) fn after(self, now: TimeTicks) -> TimeTicks {
        let since = now.saturating_since(self.tick).as_nanos();
        let ahead = since
            .checked_div(self.interval.as_nanos())
            .and_then(|passed| passed.checked_add(1))
            .and_then(|refreshes| refreshes.checked_mul(self.interval.as_nanos()))
            .and_then(|nanos| u64::try_from(nanos).ok());
        // Past half a thousand years of nanoseconds, or the clock's end.
        ahead
            .and_then(|nanos| self.last.checked_add(Duration::from_nanos(nanos)))
            .unwrap_or(now)
    }
}

/// Which way a video's times are moved as its next picture is picked, by
/// [`VIDEO_TIME_BIAS`] (Firefox's `ImageComposite::UpdateBias`). A video of
/// as many pictures a second as the display shows has all its times as far
/// from a refresh as the first; when that is next to nothing, whatever
/// makes one a little late would put it on the refresh's other side, and
/// show the one before twice, or never show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Bias {
    #[default]
    None,
    /// Their times are taken as earlier: the last one picked was due just
    /// as it was seen, and the next is to be in time too.
    Earlier,
    /// As later: the next one was due just after, and is to be the one
    /// picked then, not the one after it.
    Later,
}

impl Bias {
    /// The latest a time may be to have come by `seen`.
    fn latest(self, seen: TimeTicks) -> TimeTicks {
        match self {
            Self::None => Some(seen),
            Self::Earlier => seen.checked_add(VIDEO_TIME_BIAS),
            Self::Later => seen.checked_sub(VIDEO_TIME_BIAS),
        }
        .unwrap_or(seen)
    }

    /// For the refresh after `seen`, for which the picture due at `shown`
    /// was picked, a `new` one or the one before, and `next` is due next.
    fn then(self, seen: TimeTicks, shown: TimeTicks, next: Option<TimeTicks>, new: bool) -> Self {
        let close =
            |at: TimeTicks| at.saturating_since(seen).max(seen.saturating_since(at)) < CLOSE;
        if close(shown) {
            Self::Earlier
        } else if next.is_some_and(close) {
            Self::Later
        } else if new {
            Self::None
        } else {
            // A picture seen for several refreshes: those between say
            // nothing of the next one.
            self
        }
    }
}

/// How many of the pictures due at `times`, in their order, have come by
/// `latest`: the last of them is the one to show. One that hasn't come
/// keeps those after it, whatever their times.
fn come(times: impl IntoIterator<Item = TimeTicks>, latest: TimeTicks) -> usize {
    times.into_iter().take_while(|&at| at <= latest).count()
}

/// A picture of a video's: whose number it is among its client's shared
/// images, and the image, which the client is counted for as long as it is
/// here ([`VideoStreams::image_gone`]).
pub(crate) struct Picture {
    pub(crate) mailbox: Mailbox,
    pub(crate) image: SharedImageHandle,
    pub(crate) show_at: TimeTicks,
}

#[derive(Default)]
struct Stream {
    /// What it shows, till the time of one of `next` comes.
    shown: Option<Picture>,
    next: VecDeque<Picture>,
    bias: Bias,
    /// The refresh `shown` was picked for: once each, however often the
    /// display is drawn for it.
    picked_for: Option<TimeTicks>,
}

impl Stream {
    /// Shows what is to be seen at `seen`.
    fn pick(&mut self, seen: TimeTicks) {
        if self.picked_for == Some(seen) {
            return;
        }
        self.picked_for = Some(seen);
        let come = come(
            self.next.iter().map(|picture| picture.show_at),
            self.bias.latest(seen),
        );
        let picked = self.next.drain(..come).next_back();
        let new = picked.is_some();
        if new {
            self.shown = picked;
        }
        let next = self.next.front().map(|picture| picture.show_at);
        self.bias = match &self.shown {
            Some(shown) => self.bias.then(seen, shown.show_at, next, new),
            None => Bias::None,
        };
    }

    fn is_empty(&self) -> bool {
        self.shown.is_none() && self.next.is_empty()
    }
}

/// The videos of every sink's that have a picture, or one to come.
#[derive(Default)]
pub(crate) struct VideoStreams {
    by_sink: HashMap<FrameSinkId, HashMap<VideoStreamId, Stream>>,
}

/// A sink's stream more than [`MAX_VIDEO_STREAMS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TooManyStreams;

impl VideoStreams {
    /// `next` are what `stream` of `sink` shows next, in place of those it
    /// hadn't come to: it keeps the one that was to be seen at `seen`, the
    /// next refresh, till one of them comes. So the player knows what it
    /// may let go of, though the page isn't on the screen and nothing is
    /// drawn: whatever came before one whose time is past.
    pub(crate) fn set_next(
        &mut self,
        sink: FrameSinkId,
        stream: VideoStreamId,
        next: impl IntoIterator<Item = Picture>,
        seen: TimeTicks,
    ) -> Result<(), TooManyStreams> {
        let next: VecDeque<Picture> = next.into_iter().collect();
        let streams = self.by_sink.entry(sink).or_default();
        if !streams.contains_key(&stream) && !next.is_empty() && streams.len() >= MAX_VIDEO_STREAMS
        {
            return Err(TooManyStreams);
        }
        let entry = streams.entry(stream).or_default();
        entry.pick(seen);
        entry.next = next;
        entry.picked_for = None;
        self.forget_empty(sink);
        Ok(())
    }

    /// `stream` of `sink` is gone.
    pub(crate) fn remove(&mut self, sink: FrameSinkId, stream: VideoStreamId) {
        if let Some(streams) = self.by_sink.get_mut(&sink) {
            streams.remove(&stream);
        }
        self.forget_empty(sink);
    }

    /// `sink` has no image `mailbox` any more: a stream that shows it shows
    /// nothing till its next, and none comes to it. (A frame holds the
    /// tiles it draws; a stream only says which images are its pictures,
    /// so that each on the GPU is one its client is counted for.)
    pub(crate) fn image_gone(&mut self, sink: FrameSinkId, mailbox: Mailbox) {
        for stream in self.by_sink.get_mut(&sink).into_iter().flatten() {
            let stream = stream.1;
            stream.next.retain(|picture| picture.mailbox != mailbox);
            stream.shown.take_if(|picture| picture.mailbox == mailbox);
        }
        self.forget_empty(sink);
    }

    pub(crate) fn sink_gone(&mut self, sink: FrameSinkId) {
        self.by_sink.remove(&sink);
    }

    /// A stream with nothing to show is as one never told of: it takes no
    /// other's room.
    fn forget_empty(&mut self, sink: FrameSinkId) {
        if let Some(streams) = self.by_sink.get_mut(&sink) {
            streams.retain(|_, stream| !stream.is_empty());
            if streams.is_empty() {
                self.by_sink.remove(&sink);
            }
        }
    }

    /// Every video shows what is to be seen at `seen`, the next refresh.
    pub(crate) fn pick(&mut self, seen: TimeTicks) {
        for stream in self.by_sink.values_mut().flat_map(HashMap::values_mut) {
            stream.pick(seen);
        }
    }

    fn stream(&self, sink: FrameSinkId, stream: VideoStreamId) -> Option<&Stream> {
        self.by_sink.get(&sink)?.get(&stream)
    }

    /// The picture `stream` of `sink` shows.
    pub(crate) fn shown(&self, sink: FrameSinkId, stream: VideoStreamId) -> Option<&Picture> {
        self.stream(sink, stream)?.shown.as_ref()
    }

    /// Whether `stream` of `sink` has a picture still to come.
    pub(crate) fn has_next(&self, sink: FrameSinkId, stream: VideoStreamId) -> bool {
        self.stream(sink, stream)
            .is_some_and(|stream| !stream.next.is_empty())
    }

    #[cfg(test)]
    pub(crate) fn of(&self, sink: FrameSinkId) -> Vec<VideoStreamId> {
        let streams = self.by_sink.get(&sink);
        streams.into_iter().flatten().map(|(s, _)| *s).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Weak};

    use super::*;

    const SINK: FrameSinkId = FrameSinkId {
        client_id: 1,
        sink_id: 1,
    };
    const STREAM: VideoStreamId = VideoStreamId(1);
    /// 60 times a second.
    const REFRESH: Duration = Duration::from_nanos(16_666_667);

    /// Times counted from one the clock has gone well past.
    fn at(micros: i64) -> TimeTicks {
        static START: std::sync::OnceLock<TimeTicks> = std::sync::OnceLock::new();
        let start = *START.get_or_init(TimeTicks::now);
        let from = Duration::from_micros(micros.unsigned_abs());
        if micros < 0 {
            start.checked_sub(from)
        } else {
            start.checked_add(from)
        }
        .unwrap()
    }

    fn picture(mailbox: u64, show_at: TimeTicks) -> Picture {
        Picture {
            mailbox: Mailbox(mailbox),
            image: Arc::new(mailbox),
            show_at,
        }
    }

    fn shown(videos: &VideoStreams) -> Option<u64> {
        videos.shown(SINK, STREAM).map(|picture| picture.mailbox.0)
    }

    /// `next`, each by its number and time.
    fn set(videos: &mut VideoStreams, next: &[(u64, i64)], seen: i64) {
        let next = next.iter().map(|&(n, micros)| picture(n, at(micros)));
        videos.set_next(SINK, STREAM, next, at(seen)).unwrap();
    }

    fn pick(videos: &mut VideoStreams, seen: i64) -> Option<u64> {
        videos.pick(at(seen));
        shown(videos)
    }

    /// The refresh after a moment is a whole number of intervals from the
    /// tick, however long ago that was, and never the moment itself.
    #[test]
    fn the_next_refresh_is_intervals_from_the_tick() {
        let refresh = Refresh::new(at(500), at(500), Duration::from_millis(2));
        for (now, next) in [
            (500, 2500),
            (501, 2500),
            (2499, 2500),
            (2500, 4500),
            (9_999_900, 10_000_500),
        ] {
            assert_eq!(refresh.after(at(now)), at(next), "{now}");
        }
        // Where the refreshes aren't at the ticks, what is drawn till the
        // next tick is seen at one, on either side of a refresh between.
        let refresh = Refresh::new(at(500), at(-1000), Duration::from_millis(2));
        for (now, next) in [(500, 1000), (1001, 1000), (2499, 1000), (2500, 3000)] {
            assert_eq!(refresh.after(at(now)), at(next), "{now}");
        }
        // An interval no display has, and a tick of the clock's end.
        let none = Refresh::new(at(0), at(0), Duration::ZERO);
        assert_eq!(none.after(at(0)), at(1000));
        let end = at(0).checked_add(Duration::MAX / 2).unwrap();
        assert_eq!(Refresh::new(at(0), at(0), REFRESH).after(end), end);
        let long = Refresh::new(end, end, Duration::MAX);
        assert_eq!(long.after(end), end);

        // A tick is as long ago on one clock as on the other.
        let (now, ticks) = (Instant::now(), at(5000));
        let tick = VSyncTick {
            timestamp: now - Duration::from_micros(300),
            refresh: now - Duration::from_micros(700),
            interval: Duration::from_micros(1000),
        };
        assert_eq!(
            Refresh::of(tick, now, ticks),
            Refresh::new(at(4700), at(4300), Duration::from_micros(1000))
        );
    }

    /// The last picture whose time has come is shown, however many have,
    /// and none before the first's; those not come to yet stay.
    #[test]
    fn a_video_shows_the_last_picture_whose_time_has_come() {
        let mut videos = VideoStreams::default();
        let next = [(1, 100_000), (2, 200_000), (3, 200_000), (4, 300_000)];
        set(&mut videos, &next, 0);
        for (seen, expected) in [
            (99_999, None),
            (100_000, Some(1)),
            (150_000, Some(1)),
            (200_000, Some(3)),
            (400_000, Some(4)),
            (900_000, Some(4)),
        ] {
            assert_eq!(pick(&mut videos, seen), expected, "{seen}");
            assert_eq!(videos.has_next(SINK, STREAM), seen < 300_000);
        }
        // One that hasn't come keeps those after it.
        let mut videos = VideoStreams::default();
        set(&mut videos, &[(1, 0), (2, 900_000), (3, 100_000)], 0);
        assert_eq!(pick(&mut videos, 500_000), Some(1));
        assert_eq!(pick(&mut videos, 900_000), Some(3));
        // Times past the clock's end never come, and none is before its
        // beginning.
        let mut videos = VideoStreams::default();
        let end = at(0).checked_add(Duration::MAX / 2).unwrap();
        videos
            .set_next(SINK, STREAM, [picture(1, at(0)), picture(2, end)], at(0))
            .unwrap();
        assert_eq!(pick(&mut videos, 0), Some(1));
        assert_eq!(pick(&mut videos, 1_000_000), Some(1));
    }

    /// What is to come takes the place of what was; what is shown stays
    /// till one of them comes: what was to be shown by now, though nothing
    /// was drawn since.
    #[test]
    fn what_comes_next_takes_the_place_of_what_did() {
        let mut videos = VideoStreams::default();
        set(&mut videos, &[(1, 0), (2, 100_000), (3, 200_000)], 0);
        assert_eq!(pick(&mut videos, 0), Some(1));
        set(&mut videos, &[(4, 300_000)], 120_000);
        assert_eq!(shown(&videos), Some(2), "it was to be seen by then");
        assert_eq!(pick(&mut videos, 250_000), Some(2));
        assert_eq!(pick(&mut videos, 300_000), Some(4));
        // None: it stays.
        set(&mut videos, &[], 400_000);
        assert_eq!(pick(&mut videos, 900_000), Some(4));
        // For the refresh it has picked one for already.
        set(&mut videos, &[(5, 800_000)], 900_000);
        assert_eq!(pick(&mut videos, 900_000), Some(5));
    }

    /// However often the display is drawn for a refresh, a video shows one
    /// picture for it, though that moved its times; and the times stay
    /// moved only while they are close to the refreshes.
    #[test]
    fn a_video_shows_one_picture_a_refresh() {
        let mut videos = VideoStreams::default();
        let next = [(1, 0), (2, 800), (3, 40_000), (4, 60_800)];
        set(&mut videos, &next, -100_000);
        assert_eq!(pick(&mut videos, 0), Some(1));
        assert_eq!(pick(&mut videos, 0), Some(1), "again for the same");
        assert_eq!(pick(&mut videos, 20_000), Some(2));
        // Due at 40, seen at 50: nothing is close, so the next, due at
        // 60.8, hasn't come by 60.
        assert_eq!(pick(&mut videos, 50_000), Some(3));
        assert_eq!(pick(&mut videos, 60_000), Some(3));
        assert_eq!(pick(&mut videos, 70_000), Some(4));
    }

    /// How many refreshes each of `pictures` pictures, `interval` apart,
    /// the first due `phase` microseconds from a refresh, is shown for,
    /// where the display's refreshes are told up to `jitter` microseconds
    /// late or early.
    fn refreshes_each(interval: Duration, phase: i64, jitter: i64) -> Vec<usize> {
        const PICTURES: usize = 120;
        let micros = |duration: Duration, n: usize| {
            i64::try_from((duration * u32::try_from(n).unwrap()).as_micros()).unwrap()
        };
        let mut videos = VideoStreams::default();
        let next: Vec<_> = (0..PICTURES)
            .map(|n| (n as u64, micros(interval, n) + phase))
            .collect();
        set(&mut videos, &next, -100_000);
        let mut each = vec![0; PICTURES];
        // As uneven as can be: no two alike, on either side.
        let mut wobble = 1_i64;
        for n in 0.. {
            wobble = (wobble * 48_271) % 2_147_483_647;
            let off = if jitter == 0 {
                0
            } else {
                wobble % (2 * jitter + 1) - jitter
            };
            let shown = pick(&mut videos, micros(REFRESH, n) + off);
            if !videos.has_next(SINK, STREAM) {
                break;
            }
            if let Some(shown) = shown {
                each[shown as usize] += 1;
            }
        }
        // It settles on a side of the refreshes in the first few; the last
        // is there for no known time.
        each[4..PICTURES - 1].to_vec()
    }

    /// A video with the display's own rate shows each picture for one
    /// refresh, whatever its times are to the refreshes', though those are
    /// told unevenly; one of half of it, for two; one of a film's, for two
    /// and three.
    #[test]
    fn each_picture_is_shown_for_as_many_refreshes_as_its_time() {
        for phase in (-9000..9000).step_by(250) {
            for jitter in [0, 200, 400] {
                let what = format!("{phase} {jitter}");
                let each = refreshes_each(REFRESH, phase, jitter);
                assert!(each.iter().all(|&n| n == 1), "{what}: {each:?}");
                let each = refreshes_each(REFRESH * 2, phase, jitter);
                assert!(each.iter().all(|&n| n == 2), "{what}: {each:?}");
            }
            let each = refreshes_each(REFRESH * 5 / 2, phase, 200);
            assert!(each.iter().all(|&n| n == 2 || n == 3), "{phase}: {each:?}");
        }
    }

    /// A stream that has no picture and none to come is none; a client's
    /// are so many at most.
    #[test]
    fn a_stream_with_nothing_to_show_takes_no_room() {
        let mut videos = VideoStreams::default();
        let next = |n| [picture(n, at(0))];
        for n in 0..MAX_VIDEO_STREAMS as u64 {
            videos
                .set_next(SINK, VideoStreamId(n), next(n), at(0))
                .unwrap();
        }
        let more = VideoStreamId(MAX_VIDEO_STREAMS as u64);
        let too_many = Err(TooManyStreams);
        assert_eq!(videos.set_next(SINK, more, next(1), at(0)), too_many);
        assert_eq!(videos.set_next(SINK, more, [], at(0)), Ok(()));
        assert_eq!(videos.of(SINK).len(), MAX_VIDEO_STREAMS);
        videos.image_gone(SINK, Mailbox(7));
        assert_eq!(videos.set_next(SINK, more, next(1), at(0)), Ok(()));
        assert_eq!(
            videos.set_next(SINK, VideoStreamId(7), next(7), at(0)),
            too_many
        );
        videos.remove(SINK, more);
        assert_eq!(
            videos.set_next(SINK, VideoStreamId(7), next(7), at(0)),
            Ok(())
        );
        videos.sink_gone(SINK);
        assert!(videos.of(SINK).is_empty());
        assert!(videos.by_sink.is_empty());
        assert_eq!(videos.set_next(SINK, more, [], at(0)), Ok(()));
        videos.remove(SINK, more);
        assert!(videos.by_sink.is_empty());
    }

    /// An image its client has no more is held by no stream of its, shown
    /// or to come; one of another client's of its number is.
    #[test]
    fn an_image_gone_is_in_no_stream_of_its_clients() {
        const OTHER: FrameSinkId = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let mut videos = VideoStreams::default();
        let image: SharedImageHandle = Arc::new(());
        let held: Weak<_> = Arc::downgrade(&image);
        let of = |mailbox, micros| Picture {
            mailbox: Mailbox(mailbox),
            image: image.clone(),
            show_at: at(micros),
        };
        let later = 900_000;
        videos
            .set_next(SINK, STREAM, [of(1, 0), of(2, later)], at(0))
            .unwrap();
        videos
            .set_next(SINK, VideoStreamId(2), [of(2, 0), of(1, later)], at(0))
            .unwrap();
        videos.set_next(OTHER, STREAM, [of(1, 0)], at(0)).unwrap();
        videos.pick(at(0));
        assert!(videos.shown(OTHER, VideoStreamId(2)).is_none());
        assert_eq!(held.strong_count(), 6);
        videos.image_gone(SINK, Mailbox(1));
        assert_eq!(held.strong_count(), 4);
        assert_eq!(shown(&videos), None);
        assert_eq!(pick(&mut videos, later), Some(2), "it still comes");
        assert!(videos.shown(OTHER, STREAM).is_some());
        videos.image_gone(SINK, Mailbox(2));
        assert!(videos.of(SINK).is_empty());
        assert_eq!(held.strong_count(), 2);
    }
}
