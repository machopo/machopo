//! A track's pictures between the file and the screen: what the decoder gets of
//! them, what is ready, and which is seen (Chromium's
//! `media::VideoRendererAlgorithm`, and the part of its `DecoderStream` that knows
//! what a decoder was sent).
//!
//! A time is since the start of the track's first round.

use std::collections::VecDeque;
use std::ops::Deref;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::track_reader::MOST_KEPT;
use crate::video::{VideoConfig, VideoPacket};
use crate::video_frame::{VideoFrame, VideoPixels};

/// How many pictures are ready at the most, with the one that is seen. That many
/// come through a moment in which the decoder does nothing; more of them didn't
/// help one that is too slow, and each takes a lot of memory. (Chromium has as
/// many, and then up to 8 if it lacks some.)
pub(crate) const MOST_READY: usize = 4;

/// With so many the decoder has caught up.
const CAUGHT_UP: usize = 2;

/// How many pictures another decoder may have to go through to come to the one that
/// is due, for this one to be let go of: at 1920x1080 that takes half a second or
/// so. Most files have a key every 250 at least, as encoders make them if they
/// aren't told anything.
const MOST_BEHIND: usize = 300;

/// How many pictures there were to be seen (HTML's `VideoPlaybackQuality`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PlaybackQuality {
    pub total: u32,
    /// Those of them that nobody has seen, as they came too late, or the screen did
    /// something else.
    pub dropped: u32,
}

/// A packet, and what a decoder has to know for it.
pub(crate) struct Coded {
    packet: VideoPacket,
    config: Arc<VideoConfig>,
}

impl Deref for Coded {
    type Target = VideoPacket;

    fn deref(&self) -> &VideoPacket {
        &self.packet
    }
}

pub(crate) struct VideoRendererAlgorithm {
    /// Of what was read last.
    config: Arc<VideoConfig>,
    /// What was read and the decoder hasn't got yet, in the order in which it gets
    /// it.
    packets: VecDeque<Arc<Coded>>,
    /// What it has got since the last key that is due: another decoder may have to
    /// go on from there.
    sent: VecDeque<Arc<Coded>>,
    /// Whether that is all of it. It isn't if it was too much, until there is
    /// another key.
    keeps_sent: bool,
    /// How many the decoder didn't get, as it could do without, since the last key that
    /// is due.
    left_out: usize,
    /// The decoder is in another process, which may be gone from one moment to the
    /// next, or its pictures.
    may_be_lost: bool,
    /// How many bytes those two have.
    bytes: usize,
    /// From when on pictures may be seen that haven't been read; none if all have
    /// been.
    read_to: Option<Duration>,
    /// What the decoder has, in the order in which it got them.
    in_decoder: Vec<Owed>,
    /// In which part of the pictures those are that it gets next.
    part: u32,
    /// Those that came out of it, as they are seen one after another.
    ready: VecDeque<Arc<VideoFrame>>,
    /// The number of the last one.
    last_number: u32,
    /// That of the last one that was on the screen.
    shown: u32,
    /// The next one there follows that one, or those between them are missing.
    is_followed: bool,
    /// How many of those that came out nobody has seen, though they were to be.
    dropped: u32,
    /// How many didn't, as the decoder was too slow.
    skipped: u32,
    /// How many there may be.
    most_ready: usize,
    /// The first of them is the one that is seen. Until that is known, after it was
    /// sent elsewhere, none of them is.
    is_found: bool,
    /// Where it was as this decoder came: what is before that is over.
    began: Duration,
    /// The decoder is too slow: it doesn't get what it can do without.
    is_skipping: bool,
    /// What the decoder gets next doesn't follow what it has.
    needs_reset: bool,
}

/// A picture that the decoder has.
struct Owed {
    /// Those of a part come out of it as they are seen, and after those of the parts
    /// before. The next one begins when some are read again.
    part: u32,
    time: Duration,
    is_wanted: bool,
    since: Instant,
}

impl VideoRendererAlgorithm {
    pub(crate) fn new(config: VideoConfig) -> Self {
        Self {
            config: Arc::new(config),
            packets: VecDeque::new(),
            sent: VecDeque::new(),
            keeps_sent: true,
            left_out: 0,
            may_be_lost: false,
            bytes: 0,
            read_to: Some(Duration::ZERO),
            in_decoder: Vec::new(),
            part: 0,
            ready: VecDeque::new(),
            last_number: 0,
            shown: 0,
            is_followed: false,
            dropped: 0,
            skipped: 0,
            most_ready: MOST_READY,
            is_found: false,
            began: Duration::ZERO,
            is_skipping: false,
            needs_reset: false,
        }
    }

    /// What the decoder has to know for what it gets next.
    pub(crate) fn config(&self) -> &Arc<VideoConfig> {
        let next = self.packets.front();
        next.map_or(&self.config, |next| &next.config)
    }

    /// What is read from now on is of that, the first of which is a key.
    pub(crate) fn set_config(&mut self, config: VideoConfig) {
        if *self.config != config {
            self.config = Arc::new(config);
        }
    }

    /// There is another decoder from now on, when it is `time`. Others may have so
    /// many of its pictures, and it may be lost or not.
    pub(crate) fn set_decoder(&mut self, most_held: usize, may_be_lost: bool, time: Duration) {
        // Whoever shows them may still have one that is over.
        self.most_ready = most_held.saturating_sub(1).clamp(2, MOST_READY);
        self.may_be_lost = may_be_lost;
        self.began = time;
        // It isn't too slow because there was none.
        self.is_skipping = false;
    }

    /// All that comes from now on is from elsewhere.
    pub(crate) fn restart(&mut self) {
        self.forget_packets();
        self.read_to = Some(Duration::ZERO);
        self.ready.clear();
        self.is_found = false;
        self.began = Duration::ZERO;
        self.none_follows();
    }

    /// What the decoder has, and is to get, is of no use.
    fn forget_packets(&mut self) {
        self.packets.clear();
        self.sent.clear();
        self.keeps_sent = true;
        self.left_out = 0;
        self.bytes = 0;
        self.drained();
        self.is_skipping = false;
        self.needs_reset = true;
    }

    /// Nothing from `time` on is wanted any more, but what is before that is.
    pub(crate) fn forget_from(&mut self, time: Duration) {
        let is_after = |packet: &Arc<Coded>| packet.time.is_some_and(|at| at >= time);
        for packets in [&mut self.sent, &mut self.packets] {
            let from = packets.iter().position(is_after).unwrap_or(packets.len());
            for packet in packets.drain(from..) {
                self.bytes = self.bytes.saturating_sub(packet.data.len());
            }
        }
        let mut is_cut = false;
        for one in &mut self.in_decoder {
            is_cut |= one.is_wanted && one.time >= time;
            one.is_wanted &= one.time < time;
        }
        if is_cut {
            // It has got all that is before that.
            self.part = self.part.saturating_add(1);
        }
        let ready = self.ready.iter().skip(1).take_while(|one| one.time < time);
        let ready = ready.count().saturating_add(1);
        self.ready.truncate(ready);
        self.read_to = None;
        self.none_follows();
    }

    /// `packet` was read, which follows the last one.
    pub(crate) fn push(&mut self, packet: VideoPacket) {
        self.bytes = self.bytes.saturating_add(packet.data.len());
        if self.bytes > MOST_KEPT {
            // A decoder that is lost is rare: it goes on from the next key then.
            self.forget_sent(self.sent.len());
            self.keeps_sent = false;
        }
        let config = Arc::clone(&self.config);
        self.packets.push_back(Arc::new(Coded { packet, config }));
    }

    /// The first `count` that were sent aren't kept any more.
    fn forget_sent(&mut self, count: usize) {
        for packet in self.sent.drain(..count.min(self.sent.len())) {
            self.bytes = self.bytes.saturating_sub(packet.data.len());
        }
    }

    /// There is no room for more of them.
    pub(crate) fn is_full(&self) -> bool {
        debug_assert_eq!(
            self.bytes,
            self.sent
                .iter()
                .chain(&self.packets)
                .map(|packet| packet.data.len())
                .sum::<usize>()
        );
        self.bytes > MOST_KEPT
    }

    pub(crate) fn set_read_to(&mut self, read_to: Option<Duration>) {
        self.read_to = read_to;
    }

    /// From when on pictures may be seen that haven't been read; none if all have
    /// been.
    pub(crate) fn read_to(&self) -> Option<Duration> {
        self.read_to
    }

    /// Whether the decoder can get another packet.
    pub(crate) fn has_packets(&self) -> bool {
        !self.packets.is_empty()
    }

    /// It is `time` by now. While it `is_running`, that goes on whether the
    /// decoder keeps up or not.
    pub(crate) fn advance(&mut self, time: Duration, is_running: bool) {
        // Late ones are seen as long as no later one is there that is due.
        while self.ready.get(1).is_some_and(|next| next.time <= time) {
            self.ready.pop_front();
        }
        self.forget_passed(time);

        self.is_found = self.is_found || self.finds(time);
        let last = self.ready.back().map(|last| last.time);
        let is_late = self
            .to_come()
            .any(|at| at <= time && last.is_none_or(|last| at > last));
        if is_running && is_late && !self.is_on_the_way() {
            self.is_skipping = true;
        } else if !is_running || self.ready.len() >= CAUGHT_UP {
            self.is_skipping = false;
        }
    }

    /// What was read before the last key that is due at `time` is of no use.
    pub(crate) fn forget_passed(&mut self, time: Duration) {
        // What the decoder gets before a key is seen before it: that is too late
        // once the key is due.
        let is_start =
            |packet: &Arc<Coded>| packet.is_key && packet.time.is_some_and(|start| start <= time);
        if let Some(start) = self.packets.iter().rposition(is_start) {
            if start > 0 {
                let packets = self.packets.split_off(start);
                let last = self.ready_to();
                let is_missed = |at: &Duration| last.is_none_or(|last| *at > last);
                self.skip(self.to_come().filter(is_missed).count());
                self.forget_packets();
                self.bytes = packets.iter().map(|packet| packet.data.len()).sum();
                self.packets = packets;
            }
        } else if let Some(start) = self.sent.iter().rposition(is_start)
            && start > 0
        {
            self.forget_sent(start);
            self.left_out = 0;
        }
    }

    /// Whether another decoder would need too long to come to `time`, from the last
    /// key on that is due by then.
    pub(crate) fn is_far_from_key(&self, time: Duration) -> bool {
        let packets = self.sent.iter().chain(&self.packets);
        let due = packets.filter(|packet| packet.time.is_some_and(|at| at <= time));
        // Otherwise it would be nearer the more are left out on the way.
        let due = due.count().saturating_add(self.left_out);
        // There has to be room for what follows, too.
        !self.keeps_sent || self.bytes > MOST_KEPT / 2 || due > MOST_BEHIND
    }

    /// When those are seen that have been read and aren't ready.
    fn to_come(&self) -> impl Iterator<Item = Duration> {
        let packets = self.packets.iter().filter_map(|packet| packet.time);
        let in_decoder = self.in_decoder.iter().filter(|one| one.is_wanted);
        in_decoder.map(|one| one.time).chain(packets)
    }

    /// Whether no other picture is to be seen at `time` than what is ready.
    fn finds(&self, time: Duration) -> bool {
        // Whatever is still to come, it doesn't come before these are let go of.
        if self.ready.len() >= self.most_ready {
            return true;
        }
        let is_read = self.read_to.is_none_or(|read_to| read_to > time);
        // If two are seen from the same moment on, it is the later one.
        let mut ready = self.ready.iter().rev().map(|one| one.time);
        let due = ready.find(|at| *at <= time);
        let is_other = |at: Duration| at <= time && due.is_none_or(|due| at >= due);
        let has_one = !self.ready.is_empty() || self.is_over();
        is_read && has_one && !self.to_come().any(is_other)
    }

    /// Whether all pictures are ready, or were.
    pub(crate) fn is_over(&self) -> bool {
        let has_some = self.in_decoder.iter().any(|one| one.is_wanted);
        self.read_to.is_none() && self.packets.is_empty() && !has_some
    }

    /// The one that is seen, and those that follow; none until that is known.
    pub(crate) fn seen(&self) -> impl Iterator<Item = &Arc<VideoFrame>> {
        let known = if self.is_found { self.ready.len() } else { 0 };
        self.ready.iter().take(known)
    }

    /// Whether the one that is seen is there, if there is one.
    pub(crate) fn is_found(&self) -> bool {
        self.is_found
    }

    /// Whether there is enough for time to go on, if it is `time` in a moment.
    pub(crate) fn can_start(&self, time: Duration) -> bool {
        let is_enough = self.ready.len() >= self.most_ready;
        self.is_found && (is_enough || !self.to_come().any(|at| at <= time))
    }

    /// Whether another one is to be decoded, for one that is to play soon or for
    /// one that may never.
    pub(crate) fn wants_more(&self, is_to_play: bool) -> bool {
        let most = if self.is_found && !is_to_play {
            1
        } else {
            self.most_ready
        };
        self.ready.len() < most
    }

    /// When the last one is seen that is ready.
    pub(crate) fn ready_to(&self) -> Option<Duration> {
        self.ready.back().map(|last| last.time)
    }

    pub(crate) fn needs_reset(&self) -> bool {
        self.needs_reset
    }

    /// The decoder is reset: it starts with a key.
    pub(crate) fn resets_decoder(&mut self) {
        let next = self.packets.front();
        if !self.needs_reset && next.is_some_and(|next| !next.is_key) {
            // It was told that there are no more, but there are, which need what it had.
            self.lost();
        }
        self.needs_reset = false;
    }

    /// What the decoder gets next, which takes it for sure; if there is any of what
    /// it decodes, which is [`Self::config`]. It is `time` by now.
    pub(crate) fn next_packet(&mut self, time: Duration) -> Option<Arc<Coded>> {
        let config = Arc::clone(self.config());
        let is_its = |next: &mut Arc<Coded>| Arc::ptr_eq(&next.config, &config);
        while let Some(packet) = self.packets.pop_front_if(is_its) {
            if self.can_do_without(&packet, time) {
                self.bytes = self.bytes.saturating_sub(packet.data.len());
                self.left_out = self.left_out.saturating_add(1);
                self.skip(usize::from(packet.time.is_some()));
                continue;
            }
            self.in_decoder.extend(packet.time.map(|time| Owed {
                part: self.part,
                time,
                is_wanted: true,
                since: Instant::now(),
            }));
            self.keeps_sent |= packet.is_key;
            if self.keeps_sent {
                self.sent.push_back(Arc::clone(&packet));
            } else {
                self.bytes = self.bytes.saturating_sub(packet.data.len());
            }
            return Some(packet);
        }
        None
    }

    /// Whether nobody misses the picture of `packet`: no other is made from it, and
    /// it would be seen too late, or on the way to where it was sent.
    fn can_do_without(&self, packet: &Coded, time: Duration) -> bool {
        let is_passed = || {
            packet.time.is_none_or(|start| {
                let is_later = |at: Duration| at > start && at <= time;
                self.to_come().any(is_later)
            })
        };
        let is_missed = if self.is_on_the_way() {
            is_passed()
        } else {
            self.is_skipping
        };
        is_missed && !packet.config.is_referred_to(packet)
    }

    /// Whether the decoder hasn't come yet to where it was sent, or to where it was
    /// as it came.
    fn is_on_the_way(&self) -> bool {
        !self.is_found || self.ready_to().is_some_and(|last| last < self.began)
    }

    /// `frame` came out of the decoder.
    pub(crate) fn came(&mut self, mut frame: VideoFrame) {
        let time = frame.time;
        if let Some(place) = self.in_decoder.iter().position(|one| one.time == time) {
            let came = self.in_decoder.remove(place);
            let is_after = |one: &Owed| (one.part, one.time) >= (came.part, time);
            // What is before it doesn't come any more.
            self.in_decoder.retain(is_after);
            if !came.is_wanted {
                return;
            }
            frame.decoding = came.since.elapsed();
        }
        // The one that is seen stays till the decoder has come to where it is.
        let is_passed = |at: Duration| at > time && at <= self.began;
        if self.to_come().any(is_passed) {
            return;
        }
        match self.ready_to() {
            // As in a file whose times are wrong. Or it was there already.
            Some(last) if last > time => return,
            // Of two for the same moment the later one is seen; or it is that again.
            Some(last) if last == time => drop(self.ready.pop_back()),
            _ => self.last_number = self.last_number.saturating_add(1),
        }
        frame.number = self.last_number;
        self.ready.push_back(Arc::new(frame));
    }

    /// The one with this `number` is on the screen, or was.
    pub(crate) fn was_shown(&mut self, number: u32) {
        let Some(missed) = number
            .checked_sub(self.shown)
            .and_then(|to| to.checked_sub(1))
        else {
            return;
        };
        if self.is_followed {
            self.dropped = self.dropped.saturating_add(missed);
        }
        (self.shown, self.is_followed) = (number, true);
    }

    /// Those that came until now aren't missing if they are never on the screen: it is
    /// sent elsewhere, or nobody looks.
    pub(crate) fn none_follows(&mut self) {
        (self.shown, self.is_followed) = (self.last_number, false);
    }

    /// The decoder gets `count` pictures too few for all to be seen.
    fn skip(&mut self, count: usize) {
        // Those on its way to where it was sent are nobody's to see.
        if self.is_followed && !self.is_on_the_way() {
            let count = u32::try_from(count).unwrap_or(u32::MAX);
            self.skipped = self.skipped.saturating_add(count);
        }
    }

    pub(crate) fn quality(&self) -> PlaybackQuality {
        let seen = usize::from(self.is_found);
        let to_come = u32::try_from(self.ready.len().saturating_sub(seen)).unwrap_or(u32::MAX);
        let came = self.last_number.saturating_sub(to_come);
        PlaybackQuality {
            total: came.saturating_add(self.skipped),
            dropped: self.dropped.saturating_add(self.skipped),
        }
    }

    /// Whether it has none that is still to come out of it.
    pub(crate) fn is_drained(&self) -> bool {
        self.in_decoder.is_empty()
    }

    /// The decoder has none left.
    pub(crate) fn drained(&mut self) {
        self.in_decoder.clear();
        self.part = 0;
    }

    /// The decoder is gone: the next one gets what this one got since the last key
    /// that is due, as what came of that is known only as far as it has come.
    pub(crate) fn lost(&mut self) {
        self.drained();
        let mut packets = std::mem::take(&mut self.sent);
        packets.append(&mut self.packets);
        // If it wasn't kept.
        while packets.front().is_some_and(|packet| !packet.is_key) {
            packets.pop_front();
        }
        self.bytes = packets.iter().map(|packet| packet.data.len()).sum();
        self.packets = packets;
        self.keeps_sent = true;
    }

    /// Nobody waits for another picture, so there is no decoder any more; only the
    /// one that is seen stays. The next decoder goes on as if this one was lost.
    pub(crate) fn rest(&mut self) {
        self.lost();
        self.ready.truncate(1);
    }

    /// Pictures that were only on the GPU are gone. They are decoded again, from the
    /// last key that is due on.
    pub(crate) fn gpu_was_lost(&mut self) {
        let is_there = |one: &Arc<VideoFrame>| matches!(one.pixels, VideoPixels::InMemory(_));
        let count = self.ready.len();
        self.ready.retain(is_there);
        if self.ready.is_empty() && count > 0 {
            self.is_found = false;
        }
        // If it isn't, the decoder is another one than theirs by now, which has yet
        // to give those.
        if self.may_be_lost {
            // It may be about to give one that is gone, too.
            self.lost();
            self.needs_reset = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use gfx::{Size, VideoRotation};

    use super::*;
    use crate::video::VideoCodec;
    use crate::video_frame::{DecodedInfo, PictureOnGpu};

    /// What the first slice of a picture starts with: one that is made from no other,
    /// one that others are made from, and one that nobody else needs.
    const KEY: u8 = 0x65;
    const NEEDED: u8 = 0x41;
    const LAST: u8 = 0x01;

    /// When picture `number` is seen.
    fn at(number: u32) -> Duration {
        Duration::from_millis(40) * number
    }

    /// Just before that.
    fn before(number: u32) -> Duration {
        at(number) - Duration::from_micros(1)
    }

    fn packet(kind: u8, number: u32) -> VideoPacket {
        VideoPacket {
            data: [0, 0, 0, 2, kind, 0].into(),
            time: Some(at(number)),
            duration: at(1),
            is_key: kind == KEY,
        }
    }

    struct Nowhere;

    impl PictureOnGpu for Nowhere {
        fn copy(&self) -> Option<Box<[u8]>> {
            None
        }
    }

    fn frame(number: u32) -> VideoFrame {
        let info = DecodedInfo {
            size: Size::new(320, 240),
            pixel_aspect: None,
            matrix: 2,
            is_full_range: false,
        };
        let pixels = VideoPixels::OnGpu(Arc::new(Nowhere));
        VideoFrame::new(&config(), at(number), &info, pixels)
    }

    fn config() -> VideoConfig {
        VideoConfig {
            codec: VideoCodec::H264,
            size: Size::new(320, 240),
            pixel_aspect: None,
            rotation: VideoRotation::None,
            color_space: None,
            is_pushed: false,
            // Lengths are of 4 bytes.
            extra_data: [1, 100, 0, 12, 0xff].into(),
        }
    }

    /// Of which so many groups were read, each decoded in this order: the ninth
    /// picture is made from the first, and so on.
    const GROUP: [(u8, u32); 9] = [
        (KEY, 0),
        (NEEDED, 4),
        (NEEDED, 2),
        (LAST, 1),
        (LAST, 3),
        (NEEDED, 8),
        (NEEDED, 6),
        (LAST, 5),
        (LAST, 7),
    ];

    fn groups(count: u32) -> VideoRendererAlgorithm {
        let mut pictures = VideoRendererAlgorithm::new(config());
        for group in 0..count {
            for (kind, number) in GROUP {
                pictures.push(packet(kind, group * 9 + number));
            }
        }
        pictures.set_read_to(Some(at(count * 9)));
        pictures
    }

    fn number(time: Duration) -> u32 {
        (time.as_micros() / at(1).as_micros()) as u32
    }

    /// What a decoder gets next, if it gets no more than `most`, and it is `time`.
    fn sent(pictures: &mut VideoRendererAlgorithm, most: usize, time: Duration) -> Vec<u32> {
        let next = || Some(number(pictures.next_packet(time)?.time?));
        std::iter::from_fn(next).take(most).collect()
    }

    fn come(pictures: &mut VideoRendererAlgorithm, numbers: impl IntoIterator<Item = u32>) {
        for number in numbers {
            pictures.came(frame(number));
        }
    }

    /// The one that is seen, and those that follow.
    fn seen(pictures: &VideoRendererAlgorithm) -> Vec<u32> {
        pictures.seen().map(|one| number(one.time)).collect()
    }

    #[test]
    fn one_is_seen_until_the_next_is_due_and_there() {
        let mut pictures = groups(1);
        assert_eq!(
            sent(&mut pictures, 9, at(0)),
            GROUP.map(|(_, number)| number)
        );
        assert!(!pictures.has_packets());
        come(&mut pictures, 0..4);
        assert!(seen(&pictures).is_empty());
        for (time, expected) in [
            (at(0), vec![0, 1, 2, 3]),
            (before(1), vec![0, 1, 2, 3]),
            (at(1), vec![1, 2, 3]),
            (before(3), vec![2, 3]),
            (at(7), vec![3]),
            // Whatever time says then: it never goes back.
            (at(0), vec![3]),
        ] {
            pictures.advance(time, true);
            assert_eq!(seen(&pictures), expected, "{time:?}");
        }
        // It comes too late, and the others in time.
        come(&mut pictures, 4..9);
        pictures.advance(at(5), true);
        assert_eq!(seen(&pictures), [5, 6, 7, 8]);
        assert_eq!(pictures.ready_to(), Some(at(8)));
    }

    #[test]
    fn each_has_the_next_number() {
        let mut pictures = groups(1);
        sent(&mut pictures, 9, at(0));
        // Of two for the same moment only one is seen.
        come(&mut pictures, [0, 1, 1, 2]);
        pictures.advance(at(0), true);
        let numbers: Vec<_> = pictures.seen().map(|one| one.number).collect();
        assert_eq!(numbers, [1, 2, 3]);
    }

    fn quality(pictures: &VideoRendererAlgorithm) -> (u32, u32) {
        let PlaybackQuality { total, dropped } = pictures.quality();
        (total, dropped)
    }

    #[test]
    fn those_the_screen_leaves_out_are_missing() {
        let mut pictures = groups(1);
        sent(&mut pictures, 9, at(0));
        assert_eq!(quality(&pictures), (0, 0));
        come(&mut pictures, 0..4);
        assert_eq!(quality(&pictures), (0, 0), "it isn't known yet");
        pictures.advance(at(0), true);
        assert_eq!(quality(&pictures), (1, 0));
        // What was seen of them before it isn't known.
        pictures.was_shown(2);
        pictures.advance(at(3), true);
        assert_eq!(quality(&pictures), (4, 0), "as long as it says nothing");
        pictures.was_shown(4);
        assert_eq!(quality(&pictures), (4, 1));
        for before in [4, 3, 1] {
            pictures.was_shown(before);
        }
        come(&mut pictures, 4..9);
        pictures.advance(at(7), true);
        pictures.was_shown(5);
        assert_eq!(quality(&pictures), (8, 1));

        // Nobody looks at the next ones, or it isn't known who does.
        pictures.none_follows();
        pictures.was_shown(8);
        pictures.was_shown(9);
        assert_eq!(quality(&pictures), (8, 1));
    }

    #[test]
    fn those_before_it_was_sent_elsewhere_are_not_missing() {
        let elsewhere: [fn(&mut VideoRendererAlgorithm); 2] = [
            VideoRendererAlgorithm::restart,
            // It doesn't go round any more, and then it does.
            |pictures| pictures.forget_from(at(2)),
        ];
        for sent_elsewhere in elsewhere {
            let mut pictures = groups(1);
            sent(&mut pictures, 9, at(0));
            come(&mut pictures, 0..4);
            pictures.advance(at(0), true);
            pictures.was_shown(1);
            sent_elsewhere(&mut pictures);
            // It had been told of this one before, and says so later.
            pictures.was_shown(2);
            come(&mut pictures, 9..12);
            pictures.advance(at(9), true);
            pictures.was_shown(5);
            assert_eq!(quality(&pictures).1, 0);
            pictures.was_shown(7);
            assert_eq!(quality(&pictures).1, 1);
        }
    }

    #[test]
    fn those_a_slow_decoder_does_not_get_are_missing() {
        // It is late from the sixth on, and gets no more that no other is made from.
        let late = |is_seen: bool| {
            let mut pictures = groups(3);
            assert_eq!(sent(&mut pictures, 6, at(0)), [0, 4, 2, 1, 3, 8]);
            come(&mut pictures, 0..5);
            pictures.advance(at(0), true);
            if is_seen {
                pictures.was_shown(1);
            }
            pictures.advance(at(5), true);
            assert_eq!(quality(&pictures), (5, 0));
            assert_eq!(sent(&mut pictures, 2, at(6)), [6, 9]);
            pictures
        };
        let mut pictures = late(true);
        assert_eq!(quality(&pictures), (7, 2));
        // One without a time is no picture.
        pictures.push(VideoPacket {
            time: None,
            ..packet(LAST, 0)
        });
        let _ = sent(&mut pictures, 99, at(6));
        assert_eq!(quality(&pictures), (15, 10));
        assert_eq!(quality(&late(false)), (5, 0), "nobody has missed them");

        // It goes on with a key, and never comes to those before it.
        for (is_seen, missing) in [(true, 7), (false, 0)] {
            let mut pictures = groups(3);
            sent(&mut pictures, 4, at(0));
            come(&mut pictures, [0, 1]);
            pictures.advance(at(1), true);
            if is_seen {
                pictures.was_shown(2);
            }
            pictures.advance(at(9), true);
            assert_eq!(quality(&pictures), (2 + missing, missing));
        }
    }

    #[test]
    fn those_that_were_there_before_the_decoder_was_lost_are_not_missing() {
        let lost = || {
            let mut pictures = groups(2);
            sent(&mut pictures, 9, at(0));
            come(&mut pictures, 0..8);
            pictures.advance(at(0), true);
            pictures.advance(at(8), true);
            pictures.was_shown(8);
            assert_eq!(quality(&pictures), (8, 0));
            pictures.lost();
            pictures
        };
        // The next one does without some of them.
        let mut pictures = lost();
        pictures.set_decoder(4, true, at(8));
        assert_eq!(sent(&mut pictures, 5, at(8)), [0, 4, 2, 8, 6]);
        assert_eq!(quality(&pictures), (8, 0));
        // Or it begins with the next key: there is one that nobody has seen.
        let mut pictures = lost();
        pictures.advance(at(9), true);
        assert_eq!(quality(&pictures), (9, 1));
    }

    #[test]
    fn which_is_seen_is_known_once_no_other_can_be() {
        // It was sent to the sixth, of which the first is made from no other.
        let time = at(5);
        let sought = || {
            let mut pictures = groups(1);
            pictures.set_read_to(Some(at(6)));
            pictures.advance(time, false);
            pictures
        };
        let is_found = |pictures: &mut VideoRendererAlgorithm| {
            pictures.advance(time, false);
            assert_eq!(pictures.is_found(), !seen(pictures).is_empty());
            pictures.is_found()
        };
        // As one after another comes out of the decoder.
        let mut pictures = sought();
        assert!(!is_found(&mut pictures));
        sent(&mut pictures, 9, time);
        for number in [0, 2, 4] {
            come(&mut pictures, [number]);
            assert!(!is_found(&mut pictures), "{number}");
        }
        come(&mut pictures, [5]);
        assert!(is_found(&mut pictures));
        assert_eq!(seen(&pictures), [5]);

        // It hasn't been read so far that there can't be another.
        let mut pictures = sought();
        sent(&mut pictures, 9, time);
        come(&mut pictures, [0, 2, 4, 5]);
        pictures.set_read_to(Some(time));
        assert!(!is_found(&mut pictures));
        pictures.set_read_to(None);
        assert!(is_found(&mut pictures));

        // It is read, but the decoder hasn't got it.
        let mut pictures = sought();
        sent(&mut pictures, 7, time);
        come(&mut pictures, [0, 2, 4]);
        assert!(!is_found(&mut pictures));

        // The first one there is may be later.
        let mut pictures = VideoRendererAlgorithm::new(config());
        pictures.push(packet(KEY, 7));
        for read_to in [Some(at(9)), None] {
            pictures.set_read_to(read_to);
            assert!(!is_found(&mut pictures));
        }
        assert_eq!(sent(&mut pictures, 9, time), [7]);
        assert!(!is_found(&mut pictures));
        come(&mut pictures, [7]);
        assert!(is_found(&mut pictures));
        assert_eq!(seen(&pictures), [7]);
    }

    /// As in a file whose edit starts in the middle of one: that starts then, and so
    /// does the next.
    #[test]
    fn of_two_for_the_same_moment_the_later_is_seen() {
        let mut pictures = VideoRendererAlgorithm::new(config());
        for kind in [KEY, NEEDED, NEEDED] {
            pictures.push(packet(kind, 0));
        }
        pictures.push(packet(NEEDED, 1));
        pictures.set_read_to(None);
        assert_eq!(sent(&mut pictures, 9, at(0)), [0, 0, 0, 1]);
        for _ in 0..2 {
            come(&mut pictures, [0]);
            pictures.advance(at(0), false);
            assert!(!pictures.is_found());
        }
        let last = frame(0);
        let size = Size::new(9, 9);
        pictures.came(VideoFrame { size, ..last });
        assert_eq!(pictures.ready.len(), 1, "none has to wait for the others");
        pictures.advance(at(0), false);
        assert!(pictures.seen().map(|one| one.size).eq([size]));
        assert!(!pictures.is_over());
        come(&mut pictures, [1]);
        assert!(pictures.is_over());
        assert_eq!(seen(&pictures), [0, 1]);
    }

    /// If its times are wrong, it is played somehow.
    #[test]
    fn those_that_go_back_are_not_seen() {
        let mut pictures = groups(1);
        sent(&mut pictures, 9, at(0));
        come(&mut pictures, [0, 3, 1, 2, 3, 5]);
        pictures.advance(at(0), false);
        assert_eq!(seen(&pictures), [0, 3, 5]);

        // One is seen though another is before it, if there is no room for that.
        let mut pictures = VideoRendererAlgorithm::new(config());
        pictures.set_decoder(4, false, at(0));
        for (kind, number) in [(KEY, 2), (NEEDED, 3), (NEEDED, 4), (NEEDED, 0)] {
            pictures.push(packet(kind, number));
        }
        pictures.set_read_to(None);
        assert_eq!(sent(&mut pictures, 3, at(0)), [2, 3, 4]);
        come(&mut pictures, [2, 3]);
        pictures.advance(at(0), false);
        assert!(!pictures.is_found());
        come(&mut pictures, [4]);
        pictures.advance(at(0), false);
        assert_eq!(seen(&pictures), [2, 3, 4]);
    }

    #[test]
    fn there_may_be_none() {
        let mut pictures = VideoRendererAlgorithm::new(config());
        pictures.advance(at(0), false);
        assert!(!pictures.is_found() && !pictures.is_over());
        pictures.set_read_to(None);
        pictures.advance(at(0), false);
        assert!(pictures.is_found() && pictures.is_over());
        assert!(seen(&pictures).is_empty());
        assert!(pictures.can_start(at(1_000)));
        assert_eq!(pictures.ready_to(), None);

        // Nor does it matter if the decoder makes none of what it gets.
        let mut pictures = groups(1);
        pictures.set_read_to(None);
        sent(&mut pictures, 9, at(0));
        pictures.advance(at(0), false);
        assert!(!pictures.is_found() && !pictures.is_over());
        pictures.drained();
        pictures.advance(at(0), false);
        assert!(pictures.is_found() && pictures.is_over());
    }

    #[test]
    fn a_slow_decoder_does_not_get_what_nobody_needs() {
        let mut pictures = groups(2);
        assert_eq!(sent(&mut pictures, 1, at(0)), [0]);
        come(&mut pictures, [0]);
        pictures.advance(at(0), true);
        // It isn't late: the second is to be seen now, and is read.
        pictures.advance(before(1), true);
        assert_eq!(sent(&mut pictures, 3, before(1)), [4, 2, 1]);
        pictures.advance(at(1), true);
        assert_eq!(sent(&mut pictures, 3, at(1)), [8, 6, 9]);
        // It has caught up once there are two again.
        come(&mut pictures, [1]);
        pictures.advance(at(1), true);
        assert_eq!(seen(&pictures), [1]);
        assert!(pictures.is_skipping);
        come(&mut pictures, [2]);
        pictures.advance(at(1), true);
        assert!(!pictures.is_skipping);

        // One that doesn't play has all the time.
        let mut pictures = groups(1);
        sent(&mut pictures, 3, at(0));
        come(&mut pictures, [0]);
        pictures.advance(at(0), true);
        pictures.advance(at(2), true);
        assert!(pictures.is_skipping);
        pictures.advance(at(2), false);
        assert_eq!(sent(&mut pictures, 9, at(2)), [1, 3, 8, 6, 5, 7]);
    }

    /// All before it is too late, though it was sent to the decoder.
    #[test]
    fn it_goes_on_with_a_key_that_is_due() {
        let mut pictures = groups(3);
        sent(&mut pictures, 4, at(0));
        come(&mut pictures, [0, 1]);
        pictures.advance(at(0), true);
        pictures.advance(before(9), true);
        assert!(!pictures.needs_reset());
        assert_eq!(seen(&pictures), [1]);
        pictures.advance(at(9), true);
        assert!(pictures.needs_reset());
        assert_eq!(seen(&pictures), [1]);
        pictures.resets_decoder();
        assert!(!pictures.needs_reset());
        // It is late.
        assert_eq!(sent(&mut pictures, 3, at(9)), [9, 13, 11]);
        come(&mut pictures, [9]);
        pictures.advance(at(9), true);
        assert_eq!(seen(&pictures), [9]);

        // The last one, if there are several, wherever that is.
        let mut pictures = groups(4);
        pictures.advance(at(20), false);
        assert_eq!(sent(&mut pictures, 2, at(20)), [18, 22]);
        // It is at that one already.
        pictures.resets_decoder();
        pictures.advance(at(26), false);
        assert!(!pictures.needs_reset());
        assert_eq!(sent(&mut pictures, 2, at(26)), [20, 26]);
    }

    /// A page may give more after it has said that there is none: the decoder was told so,
    /// and starts anew.
    #[test]
    fn after_the_last_one_there_may_be_others_that_need_it() {
        let mut pictures = groups(1);
        sent(&mut pictures, 9, at(0));
        come(&mut pictures, 0..9);
        pictures.drained();
        pictures.advance(at(8), true);
        assert_eq!(seen(&pictures), [8]);
        for (kind, number) in [(LAST, 9), (NEEDED, 10)] {
            pictures.push(packet(kind, number));
        }
        pictures.resets_decoder();
        assert!(!pictures.needs_reset());
        // The one that no other is made from isn't seen again.
        let all = [0, 4, 2, 1, 3, 8, 6, 5, 7, 9, 10];
        assert_eq!(sent(&mut pictures, 99, at(8)), all);
        come(&mut pictures, 0..11);
        assert_eq!(seen(&pictures), [8, 9, 10]);

        // One that needs none of them is all it gets.
        pictures.drained();
        for (kind, number) in [(KEY, 11), (NEEDED, 12)] {
            pictures.push(packet(kind, number));
        }
        pictures.resets_decoder();
        assert_eq!(sent(&mut pictures, 99, at(10)), [11, 12]);
        // Nor is there anything to go back to if there is no other.
        come(&mut pictures, [11, 12]);
        pictures.drained();
        pictures.resets_decoder();
        assert!(sent(&mut pictures, 99, at(12)).is_empty());
    }

    /// Those that are seen before where it was sent, if no other is made from them.
    #[test]
    fn on_its_way_it_leaves_out_what_is_not_seen() {
        for (to, expected) in [
            (0, vec![0, 4, 2, 1, 3, 8, 6, 5, 7]),
            (1, vec![0, 4, 2, 1, 3, 8, 6, 5, 7]),
            (2, vec![0, 4, 2, 3, 8, 6, 5, 7]),
            (3, vec![0, 4, 2, 3, 8, 6, 5, 7]),
            (4, vec![0, 4, 2, 8, 6, 5, 7]),
            (8, vec![0, 4, 2, 8, 6]),
        ] {
            let mut pictures = groups(1);
            pictures.advance(at(to), false);
            assert_eq!(sent(&mut pictures, 9, at(to)), expected, "{to}");
        }
        // One that isn't shown is of no use either, unless others are made from it.
        let mut pictures = VideoRendererAlgorithm::new(config());
        let mut push = |kind, number| {
            let time = None;
            pictures.push(VideoPacket {
                time,
                ..packet(kind, number)
            });
        };
        push(KEY, 0);
        push(LAST, 1);
        push(NEEDED, 2);
        pictures.advance(at(0), false);
        let mut kinds = std::iter::from_fn(|| pictures.next_packet(at(0)));
        assert!(kinds.by_ref().map(|one| one.data[4]).eq([KEY, NEEDED]));
        // Once it is known what is seen, it gets all of them.
        let mut pictures = groups(2);
        sent(&mut pictures, 1, at(0));
        come(&mut pictures, [0]);
        pictures.advance(at(0), false);
        assert!(pictures.is_found());
        assert_eq!(sent(&mut pictures, 8, at(8)), [4, 2, 1, 3, 8, 6, 5, 7]);
    }

    #[test]
    fn sent_elsewhere_it_has_none_from_before() {
        let mut pictures = groups(2);
        pictures.set_decoder(8, true, at(0));
        sent(&mut pictures, 5, at(0));
        come(&mut pictures, [0, 1]);
        pictures.advance(at(1), true);
        pictures.advance(at(3), true);
        assert!(pictures.is_skipping);
        pictures.forget_from(at(5));
        pictures.restart();
        assert!(pictures.needs_reset());
        assert!(!pictures.is_found() && !pictures.has_packets() && !pictures.is_over());
        assert_eq!(pictures.ready_to(), None);
        assert_eq!(pictures.read_to(), Some(at(0)));
        assert_eq!(pictures.bytes, 0);
        // The decoder owes none, either.
        pictures.set_read_to(None);
        assert!(pictures.is_over());
        pictures.lost();
        assert!(!pictures.has_packets());
        for (kind, number) in GROUP {
            pictures.push(packet(kind, number));
        }
        pictures.set_read_to(None);
        pictures.advance(at(6), false);
        assert_eq!(sent(&mut pictures, 9, at(6)), [0, 4, 2, 8, 6, 7]);
        come(&mut pictures, [0, 2, 4, 6, 7, 8]);
        pictures.advance(at(6), false);
        assert_eq!(seen(&pictures), [6, 7, 8]);
        assert!(pictures.is_over());
    }

    /// As it is told not to start again, after some of its next round was read.
    #[test]
    fn what_was_to_follow_may_not() {
        let mut pictures = groups(2);
        pictures.set_decoder(8, false, at(0));
        let len = pictures.bytes;
        sent(&mut pictures, 11, at(0));
        come(&mut pictures, [0, 1]);
        pictures.advance(at(0), true);
        pictures.forget_from(at(9));
        assert_eq!((pictures.read_to(), pictures.bytes), (None, len / 2));
        assert!(len > 0 && !pictures.has_packets());
        // The decoder has some of them all the same.
        come(&mut pictures, (2..10).chain([13]));
        assert!(pictures.is_over());
        assert_eq!(pictures.ready.len(), 9);
        assert_eq!(pictures.ready_to(), Some(at(8)));

        // What is ready is taken back, but not what is seen; and what the file has
        // before that stays.
        for (seen_at, left) in [(7, vec![7, 8]), (10, vec![10])] {
            let mut pictures = groups(3);
            pictures.advance(at(seen_at), false);
            let sought = sent(&mut pictures, 27, at(seen_at));
            come(&mut pictures, 0..14);
            pictures.advance(at(seen_at), false);
            assert_eq!(sought.first(), Some(&(seen_at / 9 * 9)));
            pictures.forget_from(at(9));
            assert_eq!(seen(&pictures), left, "{seen_at}");
        }
        let mut pictures = groups(2);
        sent(&mut pictures, 2, at(0));
        pictures.forget_from(at(9));
        assert_eq!(sent(&mut pictures, 27, at(0)), [2, 1, 3, 8, 6, 5, 7]);
    }

    /// But if it does start again after all, what the decoder has of that comes before
    /// what it gets now.
    #[test]
    fn what_was_not_to_follow_may_all_the_same() {
        for may_be_lost in [false, true] {
            let mut pictures = groups(2);
            pictures.set_decoder(8, may_be_lost, at(0));
            assert_eq!(sent(&mut pictures, 13, at(0))[9..], [9, 13, 11, 10]);
            come(&mut pictures, 0..10);
            pictures.advance(at(7), false);
            pictures.forget_from(at(9));
            assert_eq!(seen(&pictures), [7, 8]);
            for (kind, number) in GROUP {
                pictures.push(packet(kind, 9 + number));
            }
            assert_eq!(sent(&mut pictures, 4, at(0)), [9, 13, 11, 10]);
            if may_be_lost {
                // It has none of it.
                pictures.lost();
                assert_eq!(pictures.packets.len(), 18, "each of them once");
                let again = sent(&mut pictures, 13, at(0));
                assert_eq!(again[8..], [7, 9, 13, 11, 10]);
                come(&mut pictures, 0..9);
            } else {
                come(&mut pictures, [10, 11, 13]);
            }
            assert_eq!(seen(&pictures), [7, 8]);
            come(&mut pictures, 9..14);
            assert_eq!(seen(&pictures), [7, 8, 9, 10, 11, 12, 13]);
            assert!(pictures.in_decoder.is_empty());
        }

        // And again and again.
        let mut pictures = groups(2);
        sent(&mut pictures, 13, at(0));
        come(&mut pictures, 0..11);
        for _ in 0..3 {
            pictures.forget_from(at(9));
            for (kind, number) in GROUP {
                pictures.push(packet(kind, 9 + number));
            }
            assert_eq!(sent(&mut pictures, 2, at(0)), [9, 13]);
        }
        come(&mut pictures, [11, 13]);
        for _ in 0..2 {
            come(&mut pictures, [9, 13]);
        }
        assert_eq!(pictures.ready_to(), Some(at(8)));
        sent(&mut pictures, 9, at(0));
        come(&mut pictures, 9..18);
        assert_eq!(pictures.ready.len(), 18);

        // It may give all it has first, and be reset; or not have made some of them.
        for is_drained in [true, false] {
            let mut pictures = groups(2);
            sent(&mut pictures, 13, at(0));
            come(&mut pictures, 0..9);
            pictures.forget_from(at(9));
            if is_drained {
                pictures.drained();
            } else {
                come(&mut pictures, [13]);
            }
            pictures.push(packet(KEY, 9));
            assert_eq!(sent(&mut pictures, 9, at(0)), [9]);
            come(&mut pictures, [9]);
            assert_eq!(pictures.ready_to(), Some(at(9)), "{is_drained}");
        }
    }

    #[test]
    fn another_decoder_goes_on_from_the_last_key_that_is_due() {
        let mut pictures = groups(3);
        pictures.set_decoder(8, true, at(0));
        let all = pictures.bytes;
        // It has got the second key, but owes some from before that.
        sent(&mut pictures, 12, at(0));
        assert_eq!(pictures.bytes, all);
        come(&mut pictures, 0..5);
        pictures.advance(at(0), false);
        pictures.advance(before(9), false);
        assert_eq!(pictures.bytes, all);
        pictures.lost();
        assert_eq!(pictures.bytes, all);
        let from_first = sent(&mut pictures, 27, at(0));
        assert_eq!(from_first.len(), 27);
        assert_eq!(from_first[..3], [0, 4, 2]);
        // Those that were there before aren't seen again.
        come(&mut pictures, 0..10);
        assert_eq!(seen(&pictures), [4, 5, 6, 7, 8, 9]);

        // Once that is due, what is before it isn't kept.
        pictures.advance(at(9), false);
        assert_eq!(pictures.bytes, all / 3 * 2);
        pictures.lost();
        assert_eq!(sent(&mut pictures, 2, at(9)), [9, 13]);
    }

    /// Nobody waits for another one: only what is seen stays, until the next decoder
    /// has come to where it is by then.
    #[test]
    fn it_goes_on_after_a_rest() {
        // In the middle of a picture, too: that is the one.
        for time in [at(16), before(17)] {
            let mut pictures = groups(3);
            pictures.set_decoder(8, false, at(0));
            sent(&mut pictures, 20, at(0));
            come(&mut pictures, 0..13);
            pictures.advance(at(10), true);
            assert_eq!(seen(&pictures), [10, 11, 12]);
            let bytes = pictures.bytes;
            pictures.rest();
            assert_eq!(seen(&pictures), [10]);
            assert_eq!(pictures.bytes, bytes);
            assert!(pictures.is_found() && !pictures.is_over());

            // It is behind by then, of course.
            pictures.advance(time, true);
            assert!(pictures.is_skipping);
            pictures.set_decoder(8, false, time);
            pictures.advance(time, true);
            assert!(!pictures.is_skipping);
            assert_eq!(sent(&mut pictures, 6, time), [9, 13, 11, 17, 15, 16]);
            for number in [9, 11, 13, 15] {
                come(&mut pictures, [number]);
                pictures.advance(time, true);
                assert_eq!(seen(&pictures), [10], "{number}");
            }
            come(&mut pictures, [16]);
            pictures.advance(time, true);
            assert_eq!(seen(&pictures), [16]);
        }

        // It takes so long that the next one is due: then that one isn't decoded, and
        // the last one before it is seen until it is.
        let mut pictures = groups(2);
        pictures.set_decoder(8, false, at(0));
        sent(&mut pictures, 3, at(0));
        come(&mut pictures, [0]);
        pictures.advance(at(0), true);
        pictures.rest();
        pictures.set_decoder(8, false, at(16));
        pictures.advance(at(16), true);
        assert_eq!(sent(&mut pictures, 5, at(16)), [9, 13, 11, 17, 15]);
        assert!(sent(&mut pictures, 1, at(17)).is_empty());
        come(&mut pictures, [9, 11, 13]);
        assert_eq!(seen(&pictures), [0]);
        come(&mut pictures, [15, 17]);
        assert_eq!(seen(&pictures), [0, 15, 17]);

        // Where it was then doesn't matter any more once it is sent elsewhere.
        let mut pictures = groups(1);
        pictures.set_decoder(8, false, at(9));
        pictures.restart();
        for (kind, number) in GROUP {
            pictures.push(packet(kind, number));
        }
        pictures.set_read_to(None);
        sent(&mut pictures, 9, at(0));
        come(&mut pictures, [0]);
        pictures.advance(at(0), false);
        come(&mut pictures, [1, 2]);
        assert_eq!(seen(&pictures), [0, 1, 2]);
    }

    #[test]
    fn it_may_be_too_far_to_go_back() {
        let long = |count: u32| {
            let mut pictures = VideoRendererAlgorithm::new(config());
            for number in 0..count {
                let kind = if number == 0 { KEY } else { NEEDED };
                pictures.push(packet(kind, number));
            }
            pictures
        };
        let most = MOST_BEHIND as u32;
        let mut pictures = long(most + 10);
        // Whether the decoder has some of them by now or not.
        for count in [0, 100] {
            sent(&mut pictures, count, at(0));
            assert!(!pictures.is_far_from_key(before(most)), "{count}");
            assert!(pictures.is_far_from_key(at(most)), "{count}");
        }
        // It is near again once the next key is due.
        pictures.push(packet(KEY, most + 10));
        pictures.forget_passed(before(most + 10));
        assert!(pictures.is_far_from_key(before(most + 10)));
        pictures.forget_passed(at(most + 10));
        assert!(!pictures.is_far_from_key(at(most + 10)));

        // Or as far as it was, if some are left out on the way.
        let mut pictures = VideoRendererAlgorithm::new(config());
        for number in 0..=most + 1 {
            let kind = [KEY, NEEDED, LAST][number.min(1 + number % 2) as usize];
            pictures.push(packet(kind, number));
        }
        sent(&mut pictures, 1, at(0));
        come(&mut pictures, [0]);
        pictures.advance(at(0), true);
        pictures.set_decoder(4, false, at(most));
        let count = sent(&mut pictures, 1_000, at(most)).len();
        assert!(count < MOST_BEHIND * 2 / 3, "{count}");
        assert!(pictures.is_far_from_key(at(most)));
        pictures.lost();
        assert!(pictures.is_far_from_key(at(most)));
        for (is_sent, number) in [(true, most + 2), (false, most + 3)] {
            pictures.push(packet(KEY, number));
            assert_eq!(
                sent(&mut pictures, usize::from(is_sent) * 1_000, at(0)).is_empty(),
                !is_sent
            );
            pictures.forget_passed(before(number));
            assert!(pictures.is_far_from_key(before(number)) == is_sent);
            pictures.forget_passed(at(number));
            assert!(!pictures.is_far_from_key(at(number)));
            assert_eq!(pictures.left_out, 0);
        }
        pictures.left_out = MOST_BEHIND;
        pictures.restart();
        pictures.push(packet(KEY, 0));
        assert!(!pictures.is_far_from_key(at(0)));

        // Or it is too much.
        let large = |kind, number, len| {
            let mut large = packet(kind, number);
            let mut data = large.data.into_vec();
            data.resize(len, 0);
            large.data = data.into();
            large
        };
        let mut pictures = long(1);
        pictures.push(large(NEEDED, 1, MOST_KEPT / 2 - 6));
        assert!(!pictures.is_far_from_key(at(0)));
        pictures.push(packet(NEEDED, 2));
        assert!(pictures.is_far_from_key(at(0)));

        // Of which not all is kept, up to the next key.
        sent(&mut pictures, 2, at(0));
        pictures.push(large(NEEDED, 3, MOST_KEPT / 2));
        assert!(!pictures.keeps_sent && pictures.sent.is_empty());
        sent(&mut pictures, 2, at(0));
        assert!(pictures.sent.is_empty() && pictures.bytes == 0);
        assert!(pictures.is_far_from_key(at(0)));
        for (kind, number) in [(NEEDED, 4), (KEY, 5), (NEEDED, 6)] {
            pictures.push(packet(kind, number));
            sent(&mut pictures, 1, at(0));
            let kept = pictures.sent.len();
            assert_eq!(kept, number.saturating_sub(4) as usize);
            assert_eq!(pictures.is_far_from_key(at(0)), number < 5);
        }

        // Another decoder starts at the next key then, and so it does if it is sent
        // elsewhere.
        for is_sought in [false, true] {
            let mut pictures = long(1);
            sent(&mut pictures, 1, at(0));
            pictures.push(large(NEEDED, 1, MOST_KEPT));
            for (kind, number) in [(NEEDED, 2), (KEY, 3)] {
                pictures.push(packet(kind, number));
            }
            assert!(pictures.is_far_from_key(at(0)));
            if is_sought {
                pictures.restart();
                assert!(!pictures.has_packets());
            } else {
                pictures.lost();
                assert_eq!(pictures.packets.len(), 1);
            }
            assert!(!pictures.is_far_from_key(at(0)));
        }
    }

    #[test]
    fn what_was_only_on_the_gpu_is_decoded_again() {
        let mut pictures = groups(3);
        pictures.set_decoder(8, true, at(0));
        sent(&mut pictures, 20, at(0));
        come(&mut pictures, 0..13);
        pictures.advance(at(10), false);
        assert_eq!(seen(&pictures), [10, 11, 12]);
        pictures.gpu_was_lost();
        assert!(!pictures.is_found() && pictures.needs_reset());
        pictures.resets_decoder();
        assert_eq!(sent(&mut pictures, 4, at(10)), [9, 13, 11, 10]);
        come(&mut pictures, [9, 10]);
        pictures.advance(at(10), false);
        assert_eq!(seen(&pictures), [10]);

        // None of them is ready, but the decoder may have some.
        let mut pictures = groups(1);
        pictures.set_decoder(8, true, at(0));
        sent(&mut pictures, 5, at(0));
        pictures.gpu_was_lost();
        assert!(pictures.needs_reset());
        assert_eq!(sent(&mut pictures, 9, at(0)).len(), 9);

        // There are none in the file: that is known.
        let mut pictures = VideoRendererAlgorithm::new(config());
        pictures.set_read_to(None);
        pictures.advance(at(0), false);
        pictures.gpu_was_lost();
        assert!(pictures.is_found());

        // They are from a decoder that is lost, too, and the next one is at work on
        // what follows from there on.
        let mut pictures = groups(1);
        pictures.set_decoder(8, true, at(0));
        sent(&mut pictures, 5, at(0));
        come(&mut pictures, [0, 1]);
        pictures.advance(at(0), false);
        pictures.lost();
        pictures.set_decoder(4, false, at(0));
        sent(&mut pictures, 5, at(0));
        pictures.gpu_was_lost();
        assert!(!pictures.is_found() && !pictures.needs_reset());
        come(&mut pictures, [0]);
        pictures.advance(at(0), false);
        assert_eq!(seen(&pictures), [0]);
    }

    #[test]
    fn so_many_are_ready_at_most() {
        for (most_held, most) in [(0, 2), (3, 2), (4, 3), (5, 4), (8, 4), (100, 4)] {
            let mut pictures = groups(1);
            pictures.set_decoder(most_held, false, at(0));
            sent(&mut pictures, 9, at(0));
            let mut count = 0;
            while pictures.wants_more(false) {
                come(&mut pictures, [count]);
                count += 1;
            }
            assert_eq!(count, most, "{most_held}");
            pictures.advance(at(0), false);
            // One that may never play has the one that is seen.
            pictures.advance(at(most - 1), false);
            assert_eq!(seen(&pictures), [most - 1]);
            assert!(!pictures.wants_more(false) && pictures.wants_more(true));
        }
    }

    #[test]
    fn it_can_start_once_those_are_ready_that_are_seen_soon() {
        let mut pictures = groups(1);
        assert!(!pictures.can_start(at(0)));
        sent(&mut pictures, 9, at(0));
        come(&mut pictures, [0]);
        assert!(
            !pictures.can_start(at(0)),
            "it isn't known that it is the one"
        );
        pictures.advance(at(0), false);
        assert!(pictures.can_start(before(1)) && !pictures.can_start(at(1)));
        come(&mut pictures, [1, 2]);
        assert!(pictures.can_start(before(3)) && !pictures.can_start(at(3)));
        // No more fit.
        come(&mut pictures, [3]);
        assert!(pictures.can_start(at(8)));
    }

    #[test]
    fn so_much_is_kept_at_most() {
        let large = |kind, number| VideoPacket {
            data: vec![0; MOST_KEPT / 3].into(),
            ..packet(kind, number)
        };
        let mut pictures = VideoRendererAlgorithm::new(config());
        pictures.set_decoder(8, true, at(0));
        pictures.push(large(KEY, 0));
        pictures.push(large(NEEDED, 1));
        assert_eq!(sent(&mut pictures, 1, at(0)), [0]);
        pictures.push(large(NEEDED, 2));
        assert!(!pictures.is_full());
        // What was sent goes first.
        pictures.push(packet(NEEDED, 3));
        assert!(!pictures.is_full());
        assert!(pictures.sent.is_empty());
        pictures.push(large(NEEDED, 4));
        assert!(pictures.is_full());
        assert_eq!(sent(&mut pictures, 1, at(0)), [1]);
        pictures.lost();
        assert!(!pictures.has_packets() && !pictures.is_full());
    }
}
