//! What a page gave of a track, for as long as it may be played (MSE's "track
//! buffer"; Chromium's `media::SourceBufferStream`).

use std::collections::BTreeMap;
use std::ops::{Bound, RangeBounds};

use crate::stream_parser::{CodedFrame, TrackKind};

/// The least that is taken for the time from one frame to the next, in
/// microseconds (Chromium's `kMinimumInterbufferDistanceInMs`).
const LEAST_APART: i64 = 1_000;

/// If the first there is starts before this, that is where the start is
/// (Chromium's `kSeekToStartFudgeRoom`): nobody has to know that a file's first
/// picture is a bit late.
const LATEST_START: i64 = 1_000_000;

/// Sound that starts so little before the end of what was there doesn't cut it
/// short: it is only that a file's clock is slow. (As in Chromium's
/// `TrimSpliceOverlap`.)
const LEAST_CUT: i64 = 1_000;

/// Its frames are in groups: one that a decoder can start with, and those that
/// come after it and need it. Of sound each frame is a group. All of a group is
/// played before the next one's first frame is.
///
/// Times are microseconds, and at least 0.
#[derive(Debug)]
pub(crate) struct SourceBufferStream {
    kind: TrackKind,
    /// By when the first frame of each is played.
    groups: BTreeMap<i64, Group>,
    /// The group that the last frame went to: one that isn't a key goes there. None
    /// if any of it is gone since.
    appended: Option<i64>,
    /// What those are of that are to come: see [`set_init`](Self::set_init).
    init: usize,
    last_dts: Option<i64>,
    /// The most that there was from one frame to the next: see
    /// [`follows`](Self::follows).
    apart: i64,
    /// How long before the first one of its group a frame is played at most.
    before_key: i64,
    /// How much later than it is decoded any frame is played at least.
    least_offset: i64,
    /// Nothing more is to come after the last there is.
    is_ended: bool,
    /// See [`buffered`](Self::buffered); none if something has changed since: a page
    /// asks far more often than it appends.
    ranges: Option<Vec<(i64, i64)>>,
    cursor: Cursor,
}

/// Those that are decoded one after the other from the first one on. If one is
/// gone, so are all after it.
#[derive(Debug)]
struct Group {
    /// There is one at least.
    frames: Vec<CodedFrame>,
    init: usize,
    /// From when on nothing was missing before the first one as it was put there.
    start: i64,
    /// That, or when the first of them is played if that is before: what is played
    /// before the first one may come after it, or be yet to come.
    from: i64,
    /// When the last of them is played, and until when.
    last: i64,
    end: i64,
}

/// Where a track is read.
#[derive(Debug, Default)]
struct Cursor {
    /// The group of the last that was read, and how many of that were. None if that
    /// is gone, or nothing was read since it was sent somewhere.
    at: Option<(i64, usize)>,
    /// What it is looked for by then: where it was sent, or the last that was read.
    time: i64,
    /// How long before that sound is needed for it to be as it is.
    preroll: i64,
    /// When the last is played of what was read since it was sent somewhere.
    read_to: Option<i64>,
    /// Until when that is played; or where it was sent, if that is later.
    end: i64,
    /// What isn't later than this was read before what it was in was replaced.
    seen_to: Option<i64>,
}

/// Where the next frame is: in which group, and after how many of it. See
/// [`Cursor::seen_to`].
struct Next {
    key: i64,
    read: usize,
    seen_to: Option<i64>,
}

/// What there is of a track after what was read of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ahead {
    /// Something, none of which is played before that.
    From(i64),
    /// Nothing yet: what was read is played until then.
    NotYet(i64),
    /// Nothing, nor is there to be any.
    Over,
}

/// What comes next of a track.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ReadFrame {
    pub(crate) frame: CodedFrame,
    /// It is only for those after it to be decoded: another one was read for its
    /// time before.
    pub(crate) is_seen: bool,
}

impl Group {
    /// How much memory it takes: of sound, what is there besides the data may be more
    /// than that.
    fn bytes(&self) -> usize {
        let data = self.frames.iter().map(|frame| frame.data.len());
        let frames = self
            .frames
            .capacity()
            .saturating_mul(size_of::<CodedFrame>());
        let group = size_of::<(i64, Self)>().saturating_add(frames);
        data.fold(group, usize::saturating_add)
    }

    fn push(&mut self, frame: CodedFrame) {
        self.from = self.from.min(frame.pts);
        self.last = self.last.max(frame.pts);
        self.end = self.end.max(shown_end(&frame));
        self.frames.push(frame);
    }

    fn truncate(&mut self, len: usize) {
        self.frames.truncate(len);
        let times = || self.frames.iter().map(|frame| frame.pts);
        self.from = times().fold(self.start, i64::min);
        self.last = times().max().unwrap_or(0);
        self.end = self.frames.iter().map(shown_end).max().unwrap_or(0);
    }
}

/// Until when `frame` is played: one that takes no time is there, too.
fn shown_end(frame: &CodedFrame) -> i64 {
    frame.pts.saturating_add(frame.duration.max(1))
}

impl SourceBufferStream {
    pub(crate) fn new(kind: TrackKind) -> Self {
        Self {
            kind,
            groups: BTreeMap::new(),
            appended: None,
            init: 0,
            last_dts: None,
            apart: LEAST_APART,
            before_key: 0,
            least_offset: i64::MAX,
            is_ended: false,
            ranges: None,
            cursor: Cursor::default(),
        }
    }

    /// What is appended from now on is of another kind, or another one again: `init` is a
    /// number for it. The first of that is a key.
    pub(crate) fn set_init(&mut self, init: usize) {
        self.init = init;
    }

    /// Of which kind the next one is that is read.
    pub(crate) fn next_init(&self) -> Option<usize> {
        let next = self.next()?;
        self.groups.get(&next.key).map(|group| group.init)
    }

    /// Puts `frame` where it belongs, in place of what was there. It is decoded
    /// after the last one that was appended; `end` is until when those are played
    /// that it goes on after, or none if it is the first of them. One that isn't a
    /// key is dropped if what it needs is gone.
    pub(crate) fn append(&mut self, frame: CodedFrame, end: Option<i64>) {
        self.ranges = None;
        let last_dts = self.last_dts.replace(frame.dts);
        let since = last_dts.filter(|_| end.is_some()).unwrap_or(frame.dts);
        let since = frame.dts.saturating_sub(since);
        self.apart = self.apart.max(frame.duration).max(since);
        let offset = frame.pts.saturating_sub(frame.dts);
        self.least_offset = self.least_offset.min(offset);

        // What is between them was to be replaced, too.
        let from = end.map_or(frame.pts, |end| end.min(frame.pts));
        let to = if frame.is_len_guessed {
            frame.pts.saturating_add(1)
        } else {
            shown_end(&frame)
        };
        let mut start = from;
        let key = if frame.is_key {
            // The one before it takes no time, so it isn't replaced: it is there
            // for the decoder.
            let goes_with = self.appended == Some(frame.pts)
                && end == Some(frame.pts)
                && frame.duration > 0
                && self
                    .groups
                    .get(&frame.pts)
                    .is_some_and(|group| group.init == self.init);
            let goes_on = end.is_none() && self.is_there_until(frame.pts);
            self.take_out(from, to, goes_with.then_some(frame.pts));
            if goes_on && let Some((_, before)) = self.groups.range(..frame.pts).next_back() {
                start = start.min(before.last.saturating_add(1));
            }
            if !goes_with && end.is_none() && self.kind == TrackKind::Sound {
                self.cut_short(frame.pts);
            }
            self.appended = Some(frame.pts);
            frame.pts
        } else {
            let Some(key) = self.appended else {
                return;
            };
            // One that is played before its key replaces nothing: it is likely to
            // need what is there.
            self.take_out(from.max(key), to, Some(key));
            key
        };
        self.before_key = self.before_key.max(key.saturating_sub(frame.pts));
        let group = self.groups.entry(key).or_insert_with(|| Group {
            // Of sound there is no other.
            frames: Vec::with_capacity(1),
            init: self.init,
            start,
            from: start,
            last: frame.pts,
            end: frame.pts,
        });
        group.push(frame);
    }

    /// Takes out what is played from `from` on, but not from `to` on, and what can't
    /// be decoded without it. If that has the last one that was appended, says when
    /// that was to be played.
    pub(crate) fn remove(&mut self, from: i64, to: i64) -> Option<i64> {
        self.ranges = None;
        // Whatever isn't after a key that stays goes, too.
        let Some((&key, _)) = self.groups.range(to..).next() else {
            return self.take_out(from, to, None);
        };
        let last_appended = self.take_out(from, key, None);
        if let Some(group) = self.groups.get_mut(&key) {
            group.start = key;
            group.truncate(group.frames.len());
        }
        last_appended
    }

    /// The same, but nothing of the group `but`; and those that are played later stay
    /// if they can still be decoded, unless their group starts before `from`: it is to
    /// end there.
    fn take_out(&mut self, from: i64, to: i64, but: Option<i64>) -> Option<i64> {
        if from >= to {
            return None;
        }
        let first_of = |(key, group): (&i64, &Group), to: i64| {
            let is_in = |frame: &CodedFrame| (from..to).contains(&frame.pts);
            let is_hit = group.last >= from && Some(*key) != but;
            let at = is_hit.then(|| group.frames.iter().position(is_in));
            at.flatten().map(|at| (*key, at))
        };
        let last = to.saturating_add(self.before_key);
        let before = self.groups.range(..from).next_back();
        let before = before.and_then(|group| first_of(group, i64::MAX));
        let after = self.groups.range(from..last);
        let after = after.filter_map(|group| first_of(group, to));
        let hit: Vec<_> = before.into_iter().chain(after).collect();
        let mut last_appended = None;
        for (key, len) in hit {
            let is_lost = |(at, read)| at == key && read > len;
            self.cursor.at = self.cursor.at.filter(|at| !is_lost(*at));
            let Some(group) = self.groups.get_mut(&key) else {
                continue;
            };
            if self.appended == Some(key) {
                self.appended = None;
                last_appended = group.frames.last().map(|frame| frame.pts);
            }
            if len == 0 {
                self.groups.remove(&key);
            } else {
                group.truncate(len);
            }
        }
        last_appended
    }

    pub(crate) fn kind(&self) -> TrackKind {
        self.kind
    }

    /// How much memory it takes.
    pub(crate) fn bytes(&self) -> usize {
        let groups = self.groups.values().map(Group::bytes);
        groups.fold(0, usize::saturating_add)
    }

    /// Sees to it that there are no more than `most` bytes with `more` that come, while
    /// what is played at `now` is heard or seen: groups that aren't needed for that are
    /// taken out, as many as it takes. Whether that was enough. (Chromium's
    /// `SourceBufferStream::GarbageCollectIfNeeded`.)
    pub(crate) fn make_room(&mut self, more: usize, most: usize, now: i64) -> bool {
        if more > most {
            return false;
        }
        let all = self.bytes().saturating_add(more);
        let mut over = all.saturating_sub(most);
        if over == 0 {
            return true;
        }
        self.ranges = None;
        for key in self.least_needed(now) {
            if over == 0 {
                break;
            }
            if let Some(group) = self.groups.remove(&key) {
                over = over.saturating_sub(group.bytes());
            }
        }
        over == 0
    }

    /// The groups that `now` can be played without, and what was read, and what follows
    /// the last that was appended; those first that are the least likely to be needed.
    fn least_needed(&self, now: i64) -> Vec<i64> {
        fn keys(
            groups: &BTreeMap<i64, Group>,
            range: impl RangeBounds<i64>,
        ) -> impl DoubleEndedIterator<Item = i64> {
            groups.range(range).map(|(key, _)| *key)
        }
        let groups = &self.groups;
        let next = self.next().map(|next| next.key);
        let read = self.cursor.at.map(|(key, _)| key);
        let Some((read, next)) = read.or(next).zip(next.or(read)) else {
            // It waits for what isn't there: nothing that is can be played on from.
            let all = keys(groups, ..now).chain(keys(groups, now..).rev());
            return all.filter(|key| Some(*key) != self.appended).collect();
        };
        let played = keys(groups, ..=now).next_back().unwrap_or(read);
        // Where it was sent may be just before one that nothing leads to.
        let sent = keys(groups, self.cursor.time..).next().unwrap_or(next);
        let (first, last) = (played.min(read), played.max(next).max(sent));
        let appended = self.appended.unwrap_or(first);
        let mut all = Vec::new();
        let mut from = first;
        if appended < first {
            // The page is about to go back to there: it is yet to say so. What comes next
            // is likely to replace what is after that.
            let between = (Bound::Excluded(appended), Bound::Excluded(first));
            all.extend(keys(groups, between));
            from = self.start_of(appended);
        }
        all.extend(keys(groups, ..from));
        all.extend(keys(groups, after_only(last.max(appended))).rev());
        all
    }

    /// Where that starts which group `key` goes on.
    fn start_of(&self, key: i64) -> i64 {
        let mut groups = self.groups.range(..=key).rev();
        let Some(mut first) = groups.next() else {
            return key;
        };
        for before in groups {
            if !self.follows(before.1, first.1) {
                break;
            }
            first = before;
        }
        *first.0
    }

    /// Sound that is there ends at `time`, if it would go on after it.
    fn cut_short(&mut self, time: i64) {
        let Some((_, group)) = self.groups.range_mut(..time).next_back() else {
            return;
        };
        let Some(frame) = group.frames.last_mut() else {
            return;
        };
        let over = frame
            .pts
            .saturating_add(frame.duration)
            .saturating_sub(time);
        if over >= LEAST_CUT {
            frame.skip_end = frame.skip_end.saturating_add(over);
            frame.duration = frame.duration.saturating_sub(over);
            group.end = time;
        }
    }

    /// Whether what there is before `time` goes on until then. What is put there then goes
    /// on after it, even if it takes out some that are played before `time`: they were
    /// decoded after one that it replaces. (Chromium's
    /// `SourceBufferRange::FindHighestBufferedTimestampAtOrBefore`.)
    fn is_there_until(&self, time: i64) -> bool {
        let before = self.groups.range(..time).next_back();
        let after = self.groups.range(time..).next();
        before.is_some_and(|(_, before)| {
            self.is_near(before.last, time)
                || after.is_some_and(|(_, after)| self.follows(before, after))
        })
    }

    /// Whether nothing is taken to be missing between `group` and the `next` one.
    fn follows(&self, group: &Group, next: &Group) -> bool {
        self.is_soon(group.last, next)
    }

    /// Whether `next` is taken for what comes after a frame that is played at `time`:
    /// a file may be wrong about how long one is.
    fn is_soon(&self, time: i64, next: &Group) -> bool {
        self.is_near(time, next.from)
    }

    fn is_near(&self, time: i64, from: i64) -> bool {
        from.saturating_sub(time) <= self.apart.saturating_mul(2)
    }

    /// From when until when there is something, in order.
    pub(crate) fn buffered(&mut self) -> &[(i64, i64)] {
        if self.ranges.is_none() {
            self.ranges = Some(self.ranges());
        }
        self.ranges.as_deref().unwrap_or_default()
    }

    fn ranges(&self) -> Vec<(i64, i64)> {
        let mut ranges: Vec<(i64, i64)> = Vec::new();
        let mut before = None;
        for (key, group) in &self.groups {
            match ranges.last_mut() {
                Some(last) if before.is_some_and(|before| self.follows(before, group)) => {
                    last.1 = last.1.max(group.end);
                }
                _ => ranges.push((*key, group.end)),
            }
            before = Some(group);
        }
        ranges
    }

    /// When the last there is starts.
    pub(crate) fn last(&self) -> Option<i64> {
        self.groups.values().next_back().map(|group| group.last)
    }

    /// What is read next is what is needed for all from `time` on; if there is none
    /// yet, once there is. Sound has to be decoded from `preroll` before that on to be
    /// as it is.
    pub(crate) fn seek(&mut self, time: i64, preroll: i64) {
        self.cursor = Cursor {
            time,
            preroll,
            end: time,
            ..Cursor::default()
        };
    }

    /// The next frame; none if it isn't there.
    pub(crate) fn read(&mut self) -> Option<ReadFrame> {
        let next = self.next()?;
        let frame = self.groups.get(&next.key)?.frames.get(next.read)?.clone();
        let cursor = &mut self.cursor;
        cursor.at = Some((next.key, next.read.saturating_add(1)));
        cursor.time = cursor.time.max(frame.pts);
        cursor.read_to = cursor.read_to.max(Some(frame.pts));
        cursor.end = cursor.end.max(shown_end(&frame));
        cursor.seen_to = next.seen_to;
        let is_seen = next.seen_to.is_some_and(|to| frame.pts <= to);
        Some(ReadFrame { frame, is_seen })
    }

    /// Whether nothing more is to come after the last there is: that goes on for ever
    /// then.
    pub(crate) fn set_ended(&mut self, is_ended: bool) {
        self.is_ended = is_ended;
    }

    /// What there is after what was read.
    pub(crate) fn ahead(&self) -> Ahead {
        if let Some(frame) = self.peek() {
            return Ahead::From(match self.kind {
                TrackKind::Sound => frame.pts,
                // One that is decoded later may be shown before it.
                TrackKind::Pictures => frame.dts.saturating_add(self.least_offset),
            });
        }
        let later = after_only(self.cursor.time);
        if self.is_ended && self.groups.range(later).next().is_none() {
            Ahead::Over
        } else {
            Ahead::NotYet(self.cursor.end)
        }
    }

    /// The one that [`read`](Self::read) is about to give.
    fn peek(&self) -> Option<&CodedFrame> {
        let next = self.next()?;
        self.groups.get(&next.key)?.frames.get(next.read)
    }

    fn next(&self) -> Option<Next> {
        let cursor = &self.cursor;
        let seen_to = cursor.seen_to;
        if let Some((key, read)) = cursor.at {
            let group = self.groups.get(&key)?;
            if read < group.frames.len() {
                return Some(Next { key, read, seen_to });
            }
            let (next, next_group) = self.groups.range(after_only(key)).next()?;
            if self.follows(group, next_group) {
                let (key, read) = (*next, 0);
                return Some(Next { key, read, seen_to });
            }
        }
        // What was read is gone, or some between it and where it was sent.
        let key = self.find(cursor.time)?;
        let is_new = cursor.at.is_none_or(|(at, _)| key > at);
        is_new.then_some(Next {
            key,
            read: 0,
            seen_to: cursor.read_to,
        })
    }

    /// The group to start with for all from `time` on.
    fn find(&self, time: i64) -> Option<i64> {
        let mut before = self.groups.range(..=time).rev();
        let next = self.groups.range(after_only(time)).next();
        let Some((key, group)) = before.next() else {
            // A bit late, or that is where all of it starts.
            let (key, group) = next?;
            return (self.is_soon(time, group) || *key < LATEST_START).then_some(*key);
        };
        if time >= group.end {
            match next {
                Some((next, next_group)) if !self.follows(group, next_group) => {
                    return self.is_soon(time, next_group).then_some(*next);
                }
                None if !self.is_ended => return None,
                _ => {}
            }
        }
        let from = time.saturating_sub(self.cursor.preroll);
        let mut first = (key, group);
        for before in before {
            if *first.0 <= from || !self.follows(before.1, first.1) {
                break;
            }
            first = before;
        }
        Some(*first.0)
    }
}

fn after_only(time: i64) -> (Bound<i64>, Bound<i64>) {
    (Bound::Excluded(time), Bound::Unbounded)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1_000;

    fn frame(pts: i64, duration: i64, is_key: bool) -> CodedFrame {
        CodedFrame {
            data: Box::default(),
            pts,
            dts: pts,
            duration,
            skip_start: 0,
            skip_end: 0,
            is_key,
            is_len_guessed: false,
        }
    }

    /// Frames of 10 ms each, by when they are played, in the order in which they are
    /// decoded: the first one is a key, and so is a negative one.
    fn append(stream: &mut SourceBufferStream, times: &[i64]) {
        let mut end = None;
        for (at, time) in times.iter().enumerate() {
            let pts = time.abs() * MS;
            let is_key = at == 0 || *time < 0;
            end = end.filter(|end| !is_key || *end >= pts);
            let mut frame = frame(pts, 10 * MS, is_key);
            frame.dts = (times[0].abs() + at as i64 * 10) * MS;
            stream.append(frame, end);
            end = end.max(Some(pts + 10 * MS));
        }
    }

    /// All that can be read, and which of it is seen: that is negative.
    fn read(stream: &mut SourceBufferStream, most: usize) -> Vec<i64> {
        let mut all = Vec::new();
        while all.len() < most
            && let Some(peeked) = stream.peek().cloned()
        {
            let read = stream.read().unwrap();
            assert_eq!(read.frame, peeked);
            all.push(read.frame.pts / if read.is_seen { -MS } else { MS });
        }
        all
    }

    const ALL: usize = usize::MAX;

    #[test]
    fn it_starts_where_a_decoder_can() {
        let mut stream = SourceBufferStream::new(TrackKind::Pictures);
        append(&mut stream, &[0, 10, 20, 30, -40, 50, 60, 70, -200, 210]);
        assert_eq!(read(&mut stream, ALL), [0, 10, 20, 30, 40, 50, 60, 70]);
        assert_eq!(stream.ahead(), Ahead::NotYet(80 * MS));
        for (to, all) in [
            (39, &[0, 10, 20, 30, 40, 50, 60, 70][..]),
            (40, &[40, 50, 60, 70]),
            (79, &[40, 50, 60, 70]),
            (80, &[]),
            (179, &[]),
            (180, &[200, 210]),
            (219, &[200, 210]),
            (220, &[]),
        ] {
            stream.seek(to * MS, 0);
            assert_eq!(read(&mut stream, ALL), all, "{to}");
            // There is no more of it until the end of what was read, or where it was
            // sent.
            let end = all.last().map_or(to, |last| last + 10);
            assert_eq!(stream.ahead(), Ahead::NotYet(end * MS), "{to}");
        }
    }

    /// What is put there from the middle on takes out some that are played before it:
    /// they were decoded after one that it replaces. They aren't missing for that.
    #[test]
    fn it_goes_on_with_what_is_put_over_the_middle() {
        let mut stream = SourceBufferStream::new(TrackKind::Pictures);
        let old = [0, 40, 10, 20, 30, -50, 90, 60, 70, 80, -100, 110];
        append(&mut stream, &old);
        append(&mut stream, &[85, 95, 105, 115, 125]);
        assert_eq!(stream.buffered(), [(0, 135 * MS)]);
        let now = [0, 40, 10, 20, 30, 50, 85, 95, 105, 115, 125];
        stream.seek(0, 0);
        assert_eq!(read(&mut stream, ALL), now);
        // Where nothing is, is what is before.
        stream.seek(70 * MS, 0);
        assert_eq!(read(&mut stream, ALL), now[5..]);

        // It still does if that is replaced itself, by one or from the middle on.
        append(&mut stream, &[85, 125, 95, 105, 115]);
        assert_eq!(stream.buffered(), [(0, 135 * MS)]);
        append(&mut stream, &[120, 130]);
        assert_eq!(stream.buffered(), [(0, 140 * MS)]);
        stream.seek(0, 0);
        let now = [0, 40, 10, 20, 30, 50, 85, 120, 130];
        assert_eq!(read(&mut stream, ALL), now);

        // What a page takes out is missing, and what is far from all was before.
        assert_eq!(stream.remove(60 * MS, 61 * MS), None);
        assert_eq!(stream.buffered(), [(0, 60 * MS), (85 * MS, 140 * MS)]);
        append(&mut stream, &[161, 171]);
        let last = (161 * MS, 181 * MS);
        assert_eq!(stream.buffered(), [(0, 60 * MS), (85 * MS, 140 * MS), last]);
    }

    /// It may be thought to be longer than it is; but what a page takes out is all of what it
    /// says.
    #[test]
    fn a_guess_takes_nothing_out() {
        for (is_len_guessed, all) in [(true, &[0, 10, 20, 30][..]), (false, &[0, 10])] {
            let mut stream = SourceBufferStream::new(TrackKind::Pictures);
            append(&mut stream, &[0, 10, -20, 30]);
            stream.append(frame(0, 10 * MS, true), None);
            let last = CodedFrame {
                is_len_guessed,
                ..frame(10 * MS, 11 * MS, false)
            };
            stream.append(last, Some(10 * MS));
            stream.seek(0, 0);
            assert_eq!(read(&mut stream, ALL), all, "{is_len_guessed}");
        }
        // What was there when it is played goes.
        let mut stream = SourceBufferStream::new(TrackKind::Pictures);
        append(&mut stream, &[0, -10, 20]);
        let one = CodedFrame {
            is_len_guessed: true,
            ..frame(10 * MS, 5 * MS, true)
        };
        stream.append(one, None);
        stream.seek(0, 0);
        assert_eq!(read(&mut stream, ALL), [0, 10]);
    }

    /// One of no length and one after it are together, if they are of the same.
    #[test]
    fn it_is_known_of_what_each_is() {
        let mut stream = SourceBufferStream::new(TrackKind::Pictures);
        assert_eq!(stream.next_init(), None);
        append(&mut stream, &[0, 10]);
        stream.set_init(1);
        append(&mut stream, &[20]);
        stream.append(frame(30 * MS, 0, true), Some(30 * MS));
        stream.append(frame(30 * MS, 10 * MS, true), Some(30 * MS));
        stream.append(frame(40 * MS, 0, true), Some(40 * MS));
        stream.set_init(0);
        stream.append(frame(40 * MS, 10 * MS, true), Some(40 * MS));
        stream.seek(0, 0);
        let mut all = Vec::new();
        while let Some(init) = stream.next_init() {
            all.push((init, read(&mut stream, 1)[0]));
        }
        assert_eq!(all, [(0, 0), (0, 10), (1, 20), (1, 30), (1, 30), (0, 40)]);
    }

    #[test]
    fn at_the_end_there_is_the_last_there_is() {
        let mut stream = SourceBufferStream::new(TrackKind::Pictures);
        stream.set_ended(true);
        assert_eq!(stream.ahead(), Ahead::Over);
        append(&mut stream, &[0, 10, -20, 30, -200, 210]);
        for (to, all) in [
            (39, &[20, 30][..]),
            (40, &[]),
            (179, &[]),
            (180, &[200, 210]),
            (220, &[200, 210]),
            (9_000, &[200, 210]),
        ] {
            stream.seek(to * MS, 0);
            assert_eq!(read(&mut stream, ALL), all, "{to}");
            // What is after a gap is still to come.
            let end = all.last().map_or(to, |last| last + 10) * MS;
            let ahead = match to {
                0..180 => Ahead::NotYet(end),
                _ => Ahead::Over,
            };
            assert_eq!(stream.ahead(), ahead, "{to}");
        }
        // It wasn't the end.
        stream.set_ended(false);
        assert_eq!(stream.ahead(), Ahead::NotYet(9_000 * MS));
        stream.seek(220 * MS, 0);
        assert_eq!(stream.ahead(), Ahead::NotYet(220 * MS));
        stream.append(frame(220 * MS, 10 * MS, false), Some(220 * MS));
        assert_eq!(read(&mut stream, ALL), [200, 210, 220]);
        assert_eq!(stream.ahead(), Ahead::NotYet(230 * MS));
    }

    #[test]
    fn what_is_next_may_be_shown_after_what_follows() {
        let mut stream = SourceBufferStream::new(TrackKind::Pictures);
        // They are decoded from 0 on, 10 ms apart.
        append(&mut stream, &[0, 30, 10, 20, 40]);
        let mut ahead = Vec::new();
        while let Ahead::From(time) = stream.ahead() {
            ahead.push(time / MS);
            stream.read();
        }
        assert_eq!(ahead, [-10, 0, 10, 20, 30]);
        assert_eq!(stream.ahead(), Ahead::NotYet(50 * MS));
        // Sound is in its order.
        let mut stream = SourceBufferStream::new(TrackKind::Sound);
        let mut late = frame(20 * MS, 10 * MS, true);
        late.dts = 25 * MS;
        stream.append(late, None);
        assert_eq!(stream.ahead(), Ahead::From(20 * MS));
    }

    #[test]
    fn the_start_may_be_late() {
        for (first, is_near) in [(999, true), (1_000, false), (1_020, false)] {
            let mut stream = SourceBufferStream::new(TrackKind::Pictures);
            append(&mut stream, &[-first]);
            assert_eq!(stream.peek().is_some(), is_near);
            stream.seek((first - 20) * MS, 0);
            assert_eq!(read(&mut stream, ALL), [first]);
            stream.seek((first - 21) * MS, 0);
            assert_eq!(stream.peek().is_some(), is_near);
        }
    }

    #[test]
    fn what_was_not_there_is_read_once_it_is() {
        let mut stream = SourceBufferStream::new(TrackKind::Pictures);
        stream.seek(55 * MS, 0);
        assert!(read(&mut stream, ALL).is_empty());
        append(&mut stream, &[-2_000]);
        assert!(read(&mut stream, ALL).is_empty());
        append(&mut stream, &[-40, 50]);
        assert_eq!(read(&mut stream, ALL), [40, 50]);
        stream.append(frame(60 * MS, 10 * MS, false), Some(60 * MS));
        assert_eq!(read(&mut stream, ALL), [60]);
        append(&mut stream, &[-100, 110]);
        assert!(read(&mut stream, ALL).is_empty());
        append(&mut stream, &[-70, 80, 90]);
        assert_eq!(read(&mut stream, ALL), [70, 80, 90, 100, 110]);
    }

    /// The decoder needs all of a group; it was only to be seen once.
    #[test]
    fn what_was_read_may_be_replaced() {
        let mut stream = SourceBufferStream::new(TrackKind::Pictures);
        append(&mut stream, &[0, 10, 20, 30, 40, 50, -60, 70]);
        assert_eq!(read(&mut stream, 4), [0, 10, 20, 30]);
        // What comes later doesn't matter.
        append(&mut stream, &[-40, 50]);
        assert_eq!(read(&mut stream, 1), [40]);
        append(&mut stream, &[-20, 30, 40, 50]);
        assert_eq!(read(&mut stream, ALL), [-20, -30, -40, 50, 60, 70]);
        // Nothing of it was, where it is sent.
        stream.seek(40 * MS, 0);
        assert_eq!(read(&mut stream, 2), [20, 30]);
        append(&mut stream, &[0, 10, 20, 30, 40, 50]);
        assert_eq!(read(&mut stream, ALL), [0, -10, -20, -30, 40, 50, 60, 70]);
    }

    #[test]
    fn what_was_read_may_be_removed() {
        let mut stream = SourceBufferStream::new(TrackKind::Pictures);
        append(&mut stream, &[0, 10, -20, 30, -40, 50]);
        assert_eq!(read(&mut stream, 4), [0, 10, 20, 30]);
        assert_eq!(stream.remove(0, 40 * MS), None);
        assert_eq!(read(&mut stream, 1), [40]);
        assert_eq!(stream.remove(0, 40 * MS), None);
        assert_eq!(stream.remove(50 * MS, 60 * MS), Some(50 * MS));
        assert_eq!(stream.last(), Some(40 * MS));
        assert!(read(&mut stream, ALL).is_empty());
        // What needs what is gone is, too.
        stream.append(frame(50 * MS, 10 * MS, false), None);
        assert!(read(&mut stream, ALL).is_empty());
        assert_eq!(stream.remove(40 * MS, 50 * MS), None);
        assert_eq!((stream.last(), stream.buffered()), (None, &[][..]));
        append(&mut stream, &[-40, 50, 60]);
        assert_eq!(read(&mut stream, ALL), [-40, 50, 60]);
    }

    /// What is left of it isn't what it was sent to.
    #[test]
    fn what_was_to_be_read_may_be_replaced() {
        let mut stream = SourceBufferStream::new(TrackKind::Pictures);
        append(&mut stream, &[0, 10, 20, 30, 40, 50, 60, 70]);
        stream.seek(65 * MS, 0);
        assert_eq!(read(&mut stream, 2), [0, 10]);
        append(&mut stream, &[-60, 70, -200]);
        assert_eq!(read(&mut stream, 4), [20, 30, 40, 50]);
        assert_eq!(stream.remove(20 * MS, 60 * MS), None);
        stream.seek(65 * MS, 0);
        append(&mut stream, &[-40, 50, 60]);
        assert_eq!(read(&mut stream, 1), [40]);
        assert_eq!(stream.remove(50 * MS, 1_000 * MS), Some(60 * MS));
        assert!(read(&mut stream, ALL).is_empty());
        // Too short, and nothing is after it.
        stream.append(frame(61 * MS, MS, true), None);
        assert!(read(&mut stream, ALL).is_empty());
        assert_eq!(stream.ahead(), Ahead::NotYet(65 * MS));
        append(&mut stream, &[-61, 71]);
        assert_eq!(read(&mut stream, ALL), [61, 71]);
    }

    #[test]
    fn frames_may_be_of_any_length() {
        // One millisecond at least is taken for what is between two.
        let mut stream = SourceBufferStream::new(TrackKind::Pictures);
        for time in [0, 2 * MS, 4 * MS + 1] {
            stream.append(frame(time, 0, true), None);
        }
        assert_eq!(stream.buffered(), [(0, 2_001), (4_001, 4_002)]);
        // One goes on for longer than the one after it.
        let mut stream = SourceBufferStream::new(TrackKind::Pictures);
        stream.append(frame(0, 30 * MS, true), None);
        stream.append(frame(10 * MS, 10 * MS, true), Some(30 * MS));
        assert_eq!(stream.buffered(), [(0, 30 * MS)]);
        let mut stream = SourceBufferStream::new(TrackKind::Sound);
        stream.append(frame(0, 30 * MS, true), None);
        stream.append(frame(10 * MS, 10 * MS, true), None);
        assert_eq!(stream.buffered(), [(0, 20 * MS)]);
    }

    /// Those that are played before a key come after it.
    #[test]
    fn what_came_before_is_not_seen_again_in_another_order() {
        let mut stream = SourceBufferStream::new(TrackKind::Pictures);
        append(&mut stream, &[0, 30, 10, 20]);
        assert_eq!(read(&mut stream, 2), [0, 30]);
        append(&mut stream, &[-10, 20, 30, 40]);
        assert_eq!(read(&mut stream, ALL), [-10, -20, -30, 40]);
    }

    #[test]
    fn sound_is_read_from_a_bit_before() {
        let mut stream = SourceBufferStream::new(TrackKind::Sound);
        append(&mut stream, &[0, -10, -60, -70, -80, -90, -100]);
        for (to, preroll, first) in [
            (100, 0, 100),
            (109, 5, 100),
            (109, 9, 100),
            (109, 10, 90),
            (100, 20, 80),
            (100, 21, 70),
            // No further than it goes together.
            (100, 90, 60),
            (15, 90, 0),
            (45, 90, 60),
        ] {
            stream.seek(to * MS, preroll * MS);
            assert_eq!(read(&mut stream, 1), [first], "{to}, {preroll}");
        }
    }

    /// Six groups of two pictures each, 20 ms apart, of which so many pictures were read
    /// from `at` on; `appended` was the last to come.
    fn six(at: i64, count: usize, appended: i64) -> SourceBufferStream {
        let mut stream = SourceBufferStream::new(TrackKind::Pictures);
        for key in (0..120).step_by(20).filter(|key| *key != appended) {
            append(&mut stream, &[key, key + 10]);
        }
        append(&mut stream, &[appended, appended + 10]);
        stream.seek(at * MS, 0);
        assert_eq!(read(&mut stream, count).len(), count);
        stream
    }

    fn keys(stream: &SourceBufferStream) -> Vec<i64> {
        stream.groups.keys().map(|key| key / MS).collect()
    }

    #[test]
    fn what_is_least_needed_goes_first() {
        for (at, count, appended, now, gone) in [
            // What was played, and no more of what is to come than was appended.
            (40, 2, 100, 50, &[0, 20][..]),
            (0, 8, 100, 45, &[0, 20]),
            (40, 1, 60, 40, &[0, 20, 100, 80]),
            (0, 0, 40, 0, &[100, 80, 60]),
            (35, 0, 0, 20, &[100, 80, 60]),
            // It plays from its start again.
            (0, 2, 60, 110, &[]),
            // It is at the end of what there is.
            (100, 2, 100, 120, &[0, 20, 40, 60, 80]),
            // The page goes on before that.
            (60, 1, 20, 60, &[40, 100, 80]),
            (100, 2, 0, 110, &[20, 40, 60, 80]),
            (40, 1, 20, 40, &[100, 80, 60]),
            // Nothing is there of what it waits for.
            (500, 0, 100, 500, &[0, 20, 40, 60, 80]),
            (500, 0, 60, 60, &[0, 20, 40, 100, 80]),
        ] {
            let case = format!("{at} {count} {appended} {now}");
            let all = keys(&six(at, count, appended));
            for groups in 0..=gone.len() + 1 {
                let mut stream = six(at, count, appended);
                let next = stream.peek().cloned();
                let one = stream.bytes() / 6;
                let is_room = stream.make_room(7, stream.bytes() + 7 - groups * one, now * MS);
                assert_eq!(is_room, groups <= gone.len(), "{case}");
                let gone = &gone[..groups.min(gone.len())];
                let left: Vec<_> = all.iter().filter(|key| !gone.contains(key)).collect();
                assert_eq!(keys(&stream).iter().collect::<Vec<_>>(), left, "{case}");
                assert_eq!(stream.peek().cloned(), next, "{case}");
                let start = stream.buffered().first().map(|range| range.0 / MS);
                assert_eq!(start.as_ref(), left.first().copied(), "{case}");
            }
        }
        // Only what goes with what was appended before that stays, too.
        let mut stream = six(100, 1, 60);
        stream.remove(20 * MS, 40 * MS);
        append(&mut stream, &[60, 70]);
        assert!(!stream.make_room(0, 1, 100 * MS));
        assert_eq!(keys(&stream), [40, 60, 100]);
    }

    #[test]
    fn what_has_no_room_at_all_changes_nothing() {
        let mut stream = six(100, 1, 100);
        let all = stream.bytes();
        assert!(!stream.make_room(all + 1, all, 100 * MS));
        assert_eq!(keys(&stream).len(), 6);
        // One byte too many is a group.
        assert!(stream.make_room(1, all, 100 * MS));
        assert_eq!(keys(&stream).len(), 5);
        assert!(SourceBufferStream::new(TrackKind::Sound).make_room(9, 9, 0));
    }

    /// Of sound there may be less of that than of anything else.
    #[test]
    fn it_takes_as_much_memory_as_it_has_data_and_a_bit() {
        for (kind, most) in [(TrackKind::Sound, 160), (TrackKind::Pictures, 200)] {
            let mut stream = SourceBufferStream::new(kind);
            assert_eq!(stream.bytes(), 0);
            for at in 0..100 {
                let mut frame = frame(at * 10 * MS, 10 * MS, at == 0 || kind == TrackKind::Sound);
                frame.data = vec![1; 1_000].into();
                stream.append(frame, (at > 0).then_some(at * 10 * MS));
            }
            let more = stream.bytes() / 100 - 1_000;
            assert!((72..most).contains(&more), "{kind:?}: {more}");
            assert_eq!(stream.remove(0, i64::MAX), Some(990 * MS));
            assert_eq!(stream.bytes(), 0);
        }
    }

    /// By the same rules, but one frame after the other, of all there are.
    #[derive(Default)]
    struct Model {
        /// Each with a number, and its group's.
        frames: Vec<(u64, u64, CodedFrame)>,
        /// From when on nothing was missing before a group as it was put there.
        start: std::collections::HashMap<u64, i64>,
        appended: Option<u64>,
        apart: i64,
        last_dts: i64,
        /// What was read since it was sent to `time`, and what was appended or
        /// removed since.
        read: Vec<(u64, i64)>,
        time: i64,
    }

    impl Model {
        fn take_out(&mut self, from: i64, to: i64, but: Option<u64>) -> Option<i64> {
            let mut last = None;
            while let Some(at) = self.frames.iter().position(|(_, group, frame)| {
                let is_before = self.key(*group) < from;
                let to = if is_before { i64::MAX } else { to };
                Some(*group) != but && (from..to).contains(&frame.pts)
            }) {
                let group = self.frames[at].1;
                if self.appended == Some(group) {
                    self.appended = None;
                    last = self.group(group).last().map(|(_, frame)| frame.pts);
                }
                let mut number = 0;
                self.frames.retain(|(_, of, _)| {
                    number += 1;
                    *of != group || number <= at
                });
            }
            last
        }

        fn remove(&mut self, from: i64, to: i64) -> Option<i64> {
            let mut later = self.ranges().concat();
            later.retain(|group| self.key(*group) >= to);
            let next = later.first().map(|group| (*group, self.key(*group)));
            if let Some((group, key)) = next {
                self.start.insert(group, key);
            }
            self.take_out(from, next.map_or(i64::MAX, |(_, key)| key), None)
        }

        fn from(&self, group: u64) -> i64 {
            let of_it = self.group(group);
            let first = of_it.iter().map(|(_, frame)| frame.pts).min().unwrap();
            first.min(self.start[&group])
        }

        /// When the last is played that is before `time` in what goes on until then.
        fn there_until(&self, time: i64) -> Option<u64> {
            let ranges = self.ranges();
            let range = ranges.iter().find(|range| {
                let last = range.iter().flat_map(|group| self.group(*group));
                let last = last.map(|(_, frame)| frame.pts).max().unwrap();
                self.key(range[0]) < time && time <= last + 2 * self.apart
            })?;
            let before = range.iter().rev().find(|group| self.key(**group) < time);
            before.copied()
        }

        fn append(&mut self, number: u64, frame: CodedFrame, end: Option<i64>) {
            let since = end.map_or(0, |_| frame.dts - self.last_dts);
            self.last_dts = frame.dts;
            self.apart = self.apart.max(LEAST_APART).max(frame.duration).max(since);
            let from = end.map_or(frame.pts, |end| end.min(frame.pts));
            let to = frame.pts + frame.duration;
            let group = if frame.is_key {
                let before = self.there_until(frame.pts).filter(|_| end.is_none());
                self.take_out(from, to, None);
                self.appended = Some(number);
                let last = before.and_then(|before| {
                    let of_it = self.group(before);
                    of_it.iter().map(|(_, frame)| frame.pts).max()
                });
                self.start
                    .insert(number, last.map_or(from, |last| from.min(last + 1)));
                number
            } else {
                let Some(group) = self.appended else {
                    return;
                };
                let key = self.group(group)[0].1.pts;
                self.take_out(from.max(key), to, Some(group));
                group
            };
            self.frames.push((number, group, frame));
        }

        fn group(&self, group: u64) -> Vec<(u64, &CodedFrame)> {
            let of_it = self.frames.iter().filter(|(_, of, _)| *of == group);
            of_it.map(|(number, _, frame)| (*number, frame)).collect()
        }

        /// The groups, in order, each range of them on its own.
        fn ranges(&self) -> Vec<Vec<u64>> {
            let mut groups: Vec<_> = self.frames.iter().map(|(_, group, _)| *group).collect();
            groups.sort();
            groups.dedup();
            groups.sort_by_key(|group| self.group(*group)[0].1.pts);
            let mut ranges: Vec<Vec<u64>> = Vec::new();
            for group in groups {
                let is_soon = |range: &&mut Vec<u64>| {
                    let before = self.group(*range.last().unwrap());
                    let last = before.iter().map(|(_, frame)| frame.pts).max().unwrap();
                    self.from(group) - last <= 2 * self.apart
                };
                match ranges.last_mut().filter(is_soon) {
                    Some(range) => range.push(group),
                    None => ranges.push(vec![group]),
                }
            }
            ranges
        }

        fn key(&self, group: u64) -> i64 {
            self.group(group)[0].1.pts
        }

        fn end(&self, range: &[u64]) -> i64 {
            let ends = range.iter().flat_map(|group| self.group(*group));
            ends.map(|(_, frame)| frame.pts + frame.duration)
                .max()
                .unwrap()
        }

        fn buffered(&self) -> Vec<(i64, i64)> {
            let ranges = self.ranges();
            let times = ranges
                .iter()
                .map(|range| (self.key(range[0]), self.end(range)));
            times.collect()
        }

        /// The frame that is to be read next.
        fn next(&self) -> Option<u64> {
            let ranges = self.ranges();
            let mut after = None;
            if let Some((last, _)) = self.read.last()
                && let Some((_, group, _)) = self.frames.iter().find(|(one, ..)| one == last)
            {
                let of_it = self.group(*group);
                let at = of_it.iter().position(|(one, _)| one == last).unwrap();
                if let Some((next, _)) = of_it.get(at + 1) {
                    return Some(*next);
                }
                let range = ranges.iter().find(|range| range.contains(group)).unwrap();
                let at = range.iter().position(|one| one == group).unwrap();
                if let Some(next) = range.get(at + 1) {
                    return Some(*next);
                }
                // Where it was sent may be in another range by now.
                after = Some(self.key(*group));
            }
            let time = self.read.iter().map(|(_, pts)| *pts).max();
            let time = self.time.max(time.unwrap_or(0));
            let is_there = |(at, range): &(usize, &Vec<u64>)| {
                let is_late = *at == 0 && self.key(range[0]) < LATEST_START;
                let first = self.from(range[0]);
                time < self.end(range) && (is_late || first - time <= 2 * self.apart)
            };
            let (_, range) = ranges.iter().enumerate().find(is_there)?;
            let before = range.iter().rev().find(|group| self.key(**group) <= time);
            let next = *before.unwrap_or(&range[0]);
            after
                .is_none_or(|after| self.key(next) > after)
                .then_some(next)
        }
    }

    #[test]
    fn it_does_what_a_simple_one_does() {
        let mut random = 7_u32;
        let mut random = |below: i64| {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            i64::from(random >> 8) % below
        };
        let (mut seen, mut nothing, mut number) = (0, 0, 0_u64);
        for _ in 0..300 {
            let mut stream = SourceBufferStream::new(TrackKind::Pictures);
            let mut model = Model::default();
            let mut is_changed = false;
            for _ in 0..60 {
                match random(9) {
                    0..3 => {
                        let mut end = None;
                        let mut start = random(60) * 10 * MS + random(3);
                        for _ in 0..=random(3) {
                            // Some go before the key, and some are in another order.
                            let before = if end.is_some() { random(3) } else { 0 };
                            let len = 1 + random(6);
                            let mut order: Vec<i64> = (0..len).collect();
                            if len > 3 && random(2) == 0 {
                                order.swap(1, 3);
                            }
                            order.extend(-before..0);
                            for (dts, at) in order.iter().enumerate() {
                                let pts = start + (at + before) * 10 * MS;
                                let mut frame = frame(pts, 10 * MS + random(2), dts == 0);
                                frame.dts = start + dts as i64 * 10 * MS;
                                number += 1;
                                frame.data = number.to_le_bytes().into();
                                stream.append(frame.clone(), end);
                                model.append(number, frame.clone(), end);
                                end = end.max(Some(pts + frame.duration));
                            }
                            start += (len + before) * 10 * MS;
                        }
                        is_changed = true;
                    }
                    3 => {
                        let from = random(700) * MS;
                        let to = from + (1 + random(150)) * MS;
                        let last = model.remove(from, to);
                        assert_eq!(stream.remove(from, to), last);
                        is_changed = true;
                    }
                    4 => {
                        model.time = random(700) * MS;
                        model.read.clear();
                        stream.seek(model.time, 0);
                        is_changed = false;
                    }
                    5 => {
                        let most = stream.bytes() * random(100) as usize / 100;
                        let (next, last) = (model.next(), model.appended);
                        let now = random(700) * MS;
                        let is_room = stream.make_room(0, most, now);
                        assert_eq!(is_room, stream.bytes() <= most);
                        let groups = model.frames.iter().map(|(_, group, _)| *group);
                        let is_gone = |group: &u64| !stream.groups.contains_key(&model.key(*group));
                        let gone: Vec<_> = groups.filter(is_gone).collect();
                        model.frames.retain(|(_, group, _)| !gone.contains(group));
                        assert!(last.is_none_or(|last| !gone.contains(&last)));
                        // It is played on.
                        assert!(next.is_none() || model.next() == next);
                    }
                    _ => {
                        for _ in 0..random(30) {
                            let expected = model.next();
                            let found = stream.read();
                            let number = |read: &ReadFrame| {
                                u64::from_le_bytes((*read.frame.data).try_into().unwrap())
                            };
                            assert_eq!(found.as_ref().map(number), expected);
                            let Some(found) = found else {
                                nothing += 1;
                                break;
                            };
                            let (number, pts) = (number(&found), found.frame.pts);
                            let is_again = model.read.iter().any(|(one, _)| *one == number);
                            let is_before = model.read.iter().any(|(_, one)| *one >= pts);
                            assert!(found.is_seen || !is_again);
                            assert!(!found.is_seen || (is_before && is_changed));
                            seen += u32::from(found.is_seen);
                            model.read.push((number, pts));
                        }
                    }
                }
                assert_eq!(stream.buffered(), model.buffered());
                let last = model.frames.iter().map(|(_, _, frame)| frame.pts).max();
                assert_eq!(stream.last(), last);
                let groups: Vec<_> = stream.groups.iter().collect();
                let is_before = |two: &[(&i64, &Group)]| two[0].1.last < *two[1].0;
                assert!(groups.windows(2).all(is_before));
            }
        }
        assert!(seen > 500 && nothing > 500, "{seen}, {nothing}");
    }
}
