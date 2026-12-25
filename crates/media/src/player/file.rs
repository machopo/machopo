//! What only a file has of what a player plays: its bytes come as they are waited
//! for, some of them go again, and how many there are may say how long it is.

use std::collections::VecDeque;
use std::sync::Arc;

use base::numerics::clamp_ceil;

use crate::DataSource;
use crate::audio_clock::frames;
use crate::demuxer::Tracks;
use crate::file_cache::BLOCK;
use crate::track_reader::TrackReader;

pub(super) struct File {
    source: Arc<dyn DataSource>,
    tracks: Tracks,
    /// Moments, and the bytes of the file where they are: a block of it apart, for
    /// as long as they are there. For one whose length isn't known.
    places: VecDeque<(u64, u64)>,
    /// It was looked at again for how long it is, as all of it was there.
    pub(super) measured: bool,
}

impl File {
    pub(super) fn new(source: Arc<dyn DataSource>, tracks: Tracks) -> Self {
        Self {
            source,
            tracks,
            places: VecDeque::new(),
            measured: false,
        }
    }

    pub(super) fn source(&self) -> &Arc<dyn DataSource> {
        &self.source
    }

    /// Reads it from its start.
    pub(super) fn reader(&self) -> TrackReader {
        let (source, tracks) = (Arc::clone(&self.source), self.tracks);
        TrackReader::New(Box::new(move || {
            crate::open(Arc::clone(&source), tracks).map(Some)
        }))
    }

    /// `count` moments, of which `rate` go by in a second, are all of it.
    pub(super) fn set_rate(&self, count: u64, rate: f64) {
        let Some(len) = self.source.byte_len() else {
            return;
        };
        let bytes_a_second = len as f64 / frames(count) * rate;
        self.source.set_byte_rate(clamp_ceil(bytes_a_second));
    }

    /// Whether all of it is there, and nobody has looked how long it is since:
    /// it is as if it were opened now, for which it takes its start.
    pub(super) fn is_to_measure(&self) -> bool {
        // Nothing is to be waited for.
        let is_there = |len| self.source.available(0) >= len;
        !self.measured && self.source.byte_len().is_some_and(is_there)
    }

    /// The first moment that it can go back to, if it isn't after `reach`; `margin`
    /// is how much further back a demuxer goes at the most, so that the decoder has
    /// something to start with. What is let go of of one whose length isn't known
    /// doesn't come again.
    pub(super) fn back_to(&self, margin: u64, reach: u64) -> Option<u64> {
        let kept = self.source.kept_from();
        if self.source.byte_len().is_some() || kept == 0 {
            return Some(0);
        }
        // More of it may go until it is read there.
        let safe = kept.saturating_add(2 * BLOCK);
        let (moment, _) = self.places.iter().find(|(_, byte)| *byte >= safe)?;
        let from = moment.saturating_add(margin);
        (from <= reach).then_some(from)
    }

    /// Moment `moment` is at `byte` of it.
    pub(super) fn is_at(&mut self, (moment, byte): (u64, u64)) {
        let last = self.places.back().map(|(_, byte)| *byte);
        if last.is_some_and(|last| byte < last.saturating_add(BLOCK)) {
            return;
        }
        self.places.push_back((moment, byte));
        let kept = self.source.kept_from();
        while self.places.front().is_some_and(|(_, byte)| *byte < kept) {
            self.places.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::{Jumps, ReadError};

    /// One that nobody knows the end of, and what is let go of of it.
    #[derive(Default)]
    struct Endless(Mutex<u64>);

    impl DataSource for Endless {
        fn read(&self, _: u64, _: &mut [u8]) -> Result<usize, ReadError> {
            Err(ReadError::Interrupted)
        }

        fn available(&self, _: u64) -> u64 {
            0
        }

        fn byte_len(&self) -> Option<u64> {
            None
        }

        fn kept_from(&self) -> u64 {
            *self.0.lock().unwrap()
        }

        fn can_jump(&self) -> Jumps {
            Jumps::No
        }

        fn interrupt(&self, _: bool) {}

        fn abort(&self) {}
    }

    /// However long it plays.
    #[test]
    fn a_few_places_are_known() {
        let source = Arc::new(Endless::default());
        let mut file = File::new(Arc::clone(&source) as _, Tracks::Sound);
        // A hundred packets in each block, of which there are four at a time.
        let packet = BLOCK / 100;
        for number in 0..10_000 {
            let byte = number * packet;
            *source.0.lock().unwrap() = byte.saturating_sub(4 * BLOCK);
            file.is_at((number, byte));
            assert!(file.places.len() <= 6, "{number}");
        }
        assert!(file.places.len() >= 4);
    }
}
