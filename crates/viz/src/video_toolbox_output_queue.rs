//! Puts the pictures of a decoder that gives them as they are decoded in the order
//! that they are shown in (Chromium's `media::VideoToolboxOutputQueue`), by when
//! that is, which their packets say.

use std::collections::VecDeque;
use std::time::Duration;

use crate::video_decoders::CantDecode;

/// Pictures, or what they will come of.
pub(crate) struct OutputQueue<T> {
    /// One that is still to come may be shown before these: the first shown is
    /// first.
    waiting: VecDeque<(Duration, T)>,
    /// None may be shown before these, which are in order.
    ready: VecDeque<(Duration, T)>,
    /// When the last that was taken is shown.
    last: Duration,
    late: Late,
}

/// What becomes of a picture that is shown before the last one was: more came before it
/// than was said, or the times are anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Late {
    /// It is an error: another decoder may know better.
    Fails,
    /// It is left out: there is no other.
    IsLeftOut,
}

impl<T> OutputQueue<T> {
    pub(crate) fn new(late: Late) -> Self {
        Self {
            waiting: VecDeque::new(),
            ready: VecDeque::new(),
            last: Duration::ZERO,
            late,
        }
    }

    /// The next one that is decoded, which is shown at `time`. No more than `depth`
    /// come before one that is shown before them all.
    pub(crate) fn push(&mut self, time: Duration, picture: T, depth: usize) {
        // Of two at one time, the first decoded is the first shown.
        let at = self.waiting.partition_point(|(other, _)| *other <= time);
        self.waiting.insert(at, (time, picture));
        while self.waiting.len() > depth {
            self.ready.extend(self.waiting.pop_front());
        }
    }

    /// There are no more.
    pub(crate) fn finish(&mut self) {
        self.ready.append(&mut self.waiting);
    }

    /// The next that is shown, if it is known which.
    pub(crate) fn pop(&mut self) -> Result<Option<T>, CantDecode> {
        while let Some((time, picture)) = self.ready.pop_front() {
            if time >= self.last {
                self.last = time;
                return Ok(Some(picture));
            }
            if self.late == Late::Fails {
                return Err("a picture that is shown before the last one".into());
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What comes out as pictures shown at `times` go in, each the number of its
    /// place; and as there are no more.
    fn shown(times: &[u64], depth: usize) -> Result<Vec<Vec<usize>>, String> {
        shown_if(Late::Fails, times, depth)
    }

    fn shown_if(late: Late, times: &[u64], depth: usize) -> Result<Vec<Vec<usize>>, String> {
        let mut queue = OutputQueue::new(late);
        let all = |queue: &mut OutputQueue<usize>| -> Result<_, String> {
            let mut all = Vec::new();
            while let Some(picture) = queue.pop().map_err(|error| error.to_string())? {
                all.push(picture);
            }
            Ok(all)
        };
        let mut shown = Vec::new();
        for (at, time) in times.iter().enumerate() {
            queue.push(Duration::from_millis(*time), at, depth);
            shown.push(all(&mut queue)?);
        }
        queue.finish();
        shown.push(all(&mut queue)?);
        Ok(shown)
    }

    #[test]
    fn a_picture_is_out_once_none_can_come_before_it() {
        // As they are decoded, if that is as they are shown.
        let as_they_come = shown(&[0, 1, 2], 0).unwrap();
        assert_eq!(as_they_come, [vec![0], vec![1], vec![2], vec![]]);
        // The first is held till two others are there.
        let two = shown(&[0, 4, 2, 1, 3, 5], 2).unwrap();
        let expected = [
            vec![],
            vec![],
            vec![0],
            vec![3],
            vec![2],
            vec![4],
            vec![1, 5],
        ];
        assert_eq!(two, expected);
        assert_eq!(shown(&[], 2).unwrap(), [vec![0; 0]]);
        // More room than it takes changes only how soon they come.
        let more: Vec<_> = shown(&[0, 4, 2, 1, 3, 5], 16).unwrap().concat();
        assert_eq!(more, two.concat());
    }

    #[test]
    fn those_of_one_time_are_shown_as_they_came() {
        assert_eq!(shown(&[3, 3, 3], 2).unwrap().concat(), [0, 1, 2]);
        assert_eq!(shown(&[3, 1, 3, 1], 3).unwrap().concat(), [1, 3, 0, 2]);
    }

    /// Rather than have a video go back and forth.
    #[test]
    fn one_that_should_have_been_out_already_is_an_error() {
        let error = "a picture that is shown before the last one";
        assert_eq!(shown(&[0, 4, 2, 1], 0).unwrap_err(), error);
        assert_eq!(shown(&[0, 4, 2, 1], 1).unwrap_err(), error);
        assert!(shown(&[0, 4, 2, 1], 2).is_ok());
    }

    /// Where no other decoder knows better, the video goes on without it.
    #[test]
    fn one_that_should_have_been_out_already_may_be_left_out() {
        let shown = |times, depth| shown_if(Late::IsLeftOut, times, depth).unwrap().concat();
        assert_eq!(shown(&[0, 4, 2, 1, 5], 0), [0, 1, 4]);
        assert_eq!(shown(&[0, 4, 2, 1, 5], 1), [0, 2, 1, 4]);
        // The last one that is ready may be too late.
        assert_eq!(shown(&[4, 2], 0), [0]);
        assert_eq!(shown(&[0, 4, 2, 1, 5], 2), [0, 3, 2, 1, 4]);
    }

    /// As the stream goes on as another.
    #[test]
    fn how_many_wait_may_change() {
        let mut queue = OutputQueue::new(Late::Fails);
        let at = Duration::from_millis;
        queue.push(at(1), 1, 3);
        queue.push(at(2), 2, 3);
        assert_eq!(queue.pop().unwrap(), None);
        queue.push(at(3), 3, 0);
        assert_eq!(
            [1, 2, 3].map(|_| queue.pop().unwrap()),
            [Some(1), Some(2), Some(3)]
        );
    }
}
