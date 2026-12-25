//! What a page gives piece by piece, as it is taken apart (Chromium's
//! `media::StreamParser`).

use std::time::Duration;

use crate::Error;
use crate::audio::AudioConfig;
use crate::video::VideoConfig;

/// Which of the two tracks that are played.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrackKind {
    Sound,
    Pictures,
}

/// A piece of a track: MSE's "coded frame" (Chromium's `StreamParserBuffer`). Its
/// times are microseconds, and may be before 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CodedFrame {
    pub(crate) data: Box<[u8]>,
    /// When what is played of it is, and when it is decoded.
    pub(crate) pts: i64,
    pub(crate) dts: i64,
    /// How long that is: at least 0.
    pub(crate) duration: i64,
    /// Of sound: how long what isn't played is, at its start and at its end.
    pub(crate) skip_start: i64,
    pub(crate) skip_end: i64,
    /// A decoder can start with it.
    pub(crate) is_key: bool,
    /// Nothing says how long it is: what is there after it isn't to go for it.
    pub(crate) is_len_guessed: bool,
}

/// What the frames that follow are of: MSE's "initialization segment". It has
/// one of the tracks at least.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InitSegment {
    pub(crate) audio: Option<AudioConfig>,
    pub(crate) video: Option<VideoConfig>,
    /// How long all of it is; none if it goes on for nobody knows how long.
    pub(crate) duration: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Parsed {
    Init(InitSegment),
    Frame(TrackKind, CodedFrame),
    /// There is no more of what MSE calls a "media segment".
    SegmentEnd,
}

/// Of files of one type.
pub(crate) trait StreamParser: Send {
    fn push(&mut self, data: Vec<u8>);

    /// What was pushed and didn't come out is forgotten, but for what the tracks are: what
    /// is pushed next starts with something that isn't in anything else.
    fn reset(&mut self);

    /// It is in the middle of what MSE calls a "media segment".
    fn is_in_segment(&self) -> bool;

    /// The next of what was pushed; none until there is more. After an error there is
    /// nothing more.
    fn next(&mut self) -> Result<Option<Parsed>, Error>;
}

/// What was pushed and is still to be read (Chromium's `media::OffsetByteQueue`).
/// A place in it is how many bytes were pushed before.
#[derive(Debug, Default)]
pub(crate) struct ByteQueue {
    data: Vec<u8>,
    /// Where `data` starts.
    start: u64,
    /// What is before that is of no use any more; it may be yet to come.
    needed: u64,
}

impl ByteQueue {
    pub(crate) fn push(&mut self, data: Vec<u8>) {
        if self.data.is_empty() {
            self.data = data;
        } else {
            let gone = self.at(self.needed).unwrap_or(0);
            self.data.drain(..gone);
            self.data.extend(data);
            self.start = self.needed;
        }
        self.skip_to(self.needed);
    }

    /// Where all that has come ends.
    pub(crate) fn end(&self) -> u64 {
        self.start.saturating_add(self.data.len() as u64)
    }

    /// What is before `place` isn't read any more.
    pub(crate) fn skip_to(&mut self, place: u64) {
        self.needed = self.needed.max(place);
        if self.needed >= self.end() {
            self.start = self.end();
            self.data = Vec::new();
        }
    }

    /// Whether what is at `place` can still be read, once it has come.
    pub(crate) fn has_kept(&self, place: u64) -> bool {
        place >= self.needed
    }

    /// All there is from `place` on.
    pub(crate) fn rest(&self, place: u64) -> &[u8] {
        let at = self.at(place);
        at.and_then(|at| self.data.get(at..)).unwrap_or_default()
    }

    /// What is from `place` to `end`; none until all of it has come.
    pub(crate) fn part(&self, place: u64, end: u64) -> Option<&[u8]> {
        self.data.get(self.at(place)?..self.at(end)?)
    }

    fn at(&self, place: u64) -> Option<usize> {
        usize::try_from(place.checked_sub(self.start)?).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::ByteQueue;

    #[test]
    fn what_is_read_is_let_go_of() {
        let mut queue = ByteQueue::default();
        assert_eq!((queue.end(), queue.rest(0)), (0, &[][..]));
        queue.push(vec![0, 1, 2, 3]);
        assert_eq!(queue.end(), 4);
        assert_eq!(queue.part(1, 3), Some(&[1, 2][..]));
        assert_eq!(queue.part(1, 5), None);
        queue.skip_to(3);
        // Never back.
        queue.skip_to(1);
        assert_eq!((queue.has_kept(2), queue.has_kept(3)), (false, true));
        queue.push(vec![4, 5]);
        assert_eq!(queue.rest(3), [3, 4, 5]);
        assert_eq!((queue.data.len(), queue.end()), (3, 6));
        assert!(queue.rest(2).is_empty());
        assert_eq!(queue.part(4, 6), Some(&[4, 5][..]));
        assert_eq!(queue.part(6, 6), Some(&[][..]));
        queue.skip_to(6);
        assert_eq!((queue.data.capacity(), queue.end()), (0, 6));
    }

    #[test]
    fn what_is_yet_to_come_may_be_of_no_use() {
        let mut queue = ByteQueue::default();
        queue.push(vec![0, 1]);
        queue.skip_to(5);
        assert_eq!((queue.data.capacity(), queue.end()), (0, 2));
        queue.push(vec![2, 3]);
        assert_eq!((queue.data.capacity(), queue.end()), (0, 4));
        assert!(!queue.has_kept(4));
        queue.push(vec![4, 5, 6]);
        assert_eq!(queue.rest(5), [5, 6]);
        queue.push(vec![7]);
        assert_eq!((queue.data.len(), queue.rest(5)), (3, &[5, 6, 7][..]));
    }
}
