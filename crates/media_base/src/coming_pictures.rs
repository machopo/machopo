//! What is known of the pictures that a decoder has yet to give.

use std::collections::VecDeque;

/// How many pictures may be coming at once: a decoder holds back fewer, and there is none
/// of a packet that was broken.
const MOST_COMING: usize = 64;

/// What each picture is that is yet to come out of a decoder that says nothing of them but
/// the number that it was given with a packet. They come in another order than the packets,
/// and not all do.
#[derive(Debug)]
pub struct ComingPictures<T> {
    /// By their packets.
    coming: VecDeque<(i64, T)>,
    /// The next packet's.
    number: i64,
}

impl<T> Default for ComingPictures<T> {
    fn default() -> Self {
        Self {
            coming: VecDeque::new(),
            number: 0,
        }
    }
}

impl<T> ComingPictures<T> {
    /// The next packet's picture is `what`: the number to give the decoder with it.
    pub fn push(&mut self, what: T) -> i64 {
        let number = self.number;
        #[expect(clippy::arithmetic_side_effects, reason = "a packet each, for 64 bits")]
        {
            self.number += 1;
        }
        if self.coming.len() == MOST_COMING {
            self.coming.pop_front();
        }
        self.coming.push_back((number, what));
        number
    }

    /// What the picture is that came with `number`. None if that isn't known: it is of what
    /// was missing of a packet, or of the first of more broken ones than are kept, as a
    /// decoder may give the next picture the number of one that never comes.
    pub fn take(&mut self, number: i64) -> Option<T> {
        let at = self.coming.iter().position(|(its, _)| *its == number)?;
        self.coming.remove(at).map(|(_, what)| what)
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.coming.is_empty()
    }

    /// None of them come.
    pub fn clear(&mut self) {
        self.coming.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_is_found_by_its_number_once() {
        let mut coming = ComingPictures::default();
        let numbers = ['a', 'b', 'c'].map(|what| coming.push(what));
        assert_eq!(coming.take(numbers[2]), Some('c'));
        assert_eq!(coming.take(numbers[0]), Some('a'));
        assert_eq!(coming.take(numbers[0]), None);
        assert_eq!(coming.take(numbers[1]), Some('b'));
    }

    /// No number is another's, whatever became of those before.
    #[test]
    fn numbers_go_on_after_all_are_forgotten() {
        let mut coming = ComingPictures::default();
        let first = coming.push('a');
        coming.clear();
        let second = coming.push('b');
        assert_eq!(coming.take(first), None);
        assert_eq!(coming.take(second), Some('b'));
    }

    /// Those that never come don't add up.
    #[test]
    fn the_first_are_forgotten_as_more_come_than_a_decoder_holds() {
        let mut coming = ComingPictures::default();
        let numbers: Vec<_> = (0..=MOST_COMING).map(|what| coming.push(what)).collect();
        assert_eq!(coming.take(numbers[0]), None);
        assert_eq!(coming.take(numbers[1]), Some(1));
        assert_eq!(coming.take(numbers[MOST_COMING]), Some(MOST_COMING));
    }
}
