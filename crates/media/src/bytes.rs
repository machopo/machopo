//! A file's bytes, looked at in place.

use std::sync::Arc;

use crate::{DataSource, Error, Jumps, ReadError};

/// How much is asked for at once.
const PIECE: usize = 16 * 1024;

/// How much is kept of what was gone past, and how much is gone through rather
/// than left out, though the source can jump: looking a little ahead and coming
/// back is to have it read in order, and once.
const KEPT: usize = 64 * 1024;

/// The most that is read of a part that has to be there as a whole: an index. A
/// film of a day has less.
const MOST: u64 = 64 * 1024 * 1024;

/// What a source has, read a piece at a time.
pub(crate) struct Bytes {
    source: Arc<dyn DataSource>,
    /// Those from `start` on.
    read: Vec<u8>,
    start: u64,
}

impl Bytes {
    pub(crate) fn new(source: Arc<dyn DataSource>) -> Self {
        Self {
            source,
            read: Vec::new(),
            start: 0,
        }
    }

    pub(crate) fn source(&self) -> &Arc<dyn DataSource> {
        &self.source
    }

    /// What there is at `position`, waiting for the first of it: none if the
    /// file ends before.
    pub(crate) fn some_at(&mut self, position: u64) -> Result<&[u8], ReadError> {
        self.at(position, 1)?;
        let skipped = usize::try_from(position.saturating_sub(self.start));
        let rest = skipped.ok().and_then(|skipped| self.read.get(skipped..));
        Ok(rest.unwrap_or_default())
    }

    /// The `count` bytes at `position`, waiting for them: fewer if the file
    /// ends before.
    pub(crate) fn at(&mut self, position: u64, count: usize) -> Result<&[u8], ReadError> {
        let known = position
            .checked_sub(self.start)
            .and_then(|skipped| usize::try_from(skipped).ok())
            .filter(|skipped| {
                *skipped <= self.read.len().saturating_add(KEPT)
                    || self.source.can_jump() == Jumps::No
            });
        let mut skipped = known.unwrap_or_else(|| {
            self.read.clear();
            self.start = position;
            0
        });
        while self.read.len() < skipped.saturating_add(count) {
            let old = skipped.saturating_sub(KEPT).min(self.read.len());
            self.read.drain(..old);
            self.start = self.start.saturating_add(old as u64);
            skipped = skipped.saturating_sub(old);

            let have = self.read.len();
            self.read.resize(have.saturating_add(PIECE), 0);
            let end = self.start.saturating_add(have as u64);
            let room = self.read.get_mut(have..).unwrap_or_default();
            let read = self.source.read(end, room);
            let more = read.unwrap_or(0);
            self.read.truncate(have.saturating_add(more));
            read?;
            if more == 0 {
                break;
            }
        }
        let rest = self.read.get(skipped..).unwrap_or_default();
        Ok(rest.get(..count).unwrap_or(rest))
    }

    /// The same, to be kept: as many as there may be, for nothing is set aside
    /// for them before they come.
    pub(crate) fn copy(&mut self, position: u64, count: u64) -> Result<Vec<u8>, ReadError> {
        let mut copied = Vec::new();
        loop {
            let have = copied.len() as u64;
            let left = usize::try_from(count.saturating_sub(have)).unwrap_or(usize::MAX);
            if left == 0 {
                return Ok(copied);
            }
            let more = self.some_at(position.saturating_add(have))?;
            if more.is_empty() {
                return Ok(copied);
            }
            copied.extend(more.get(..left).unwrap_or(more));
        }
    }

    /// An index that starts at `start` and ends at `end`, or where the file does,
    /// as far as that goes.
    pub(crate) fn part(&mut self, start: u64, end: Option<u64>) -> Result<Vec<u8>, Error> {
        let len = end
            .or(self.source.byte_len())
            .and_then(|end| end.checked_sub(start))
            .filter(|len| *len <= MOST)
            .ok_or(Error::Malformed)?;
        self.copy(start, len).map_err(Error::Read)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// 100,000 bytes, each its position's lowest eight bits, that come 1,000
    /// at a time; and where it was read, and whether it can jump.
    #[derive(Default)]
    struct Positions(Mutex<Vec<u64>>, bool);

    const LEN: u64 = 100_000;

    impl DataSource for Positions {
        fn read(&self, position: u64, buffer: &mut [u8]) -> Result<usize, ReadError> {
            self.0.lock().unwrap().push(position);
            let left = LEN.saturating_sub(position).min(1_000) as usize;
            let count = left.min(buffer.len());
            for (at, byte) in buffer[..count].iter_mut().enumerate() {
                *byte = (position + at as u64) as u8;
            }
            Ok(count)
        }

        fn available(&self, position: u64) -> u64 {
            position
        }

        fn byte_len(&self) -> Option<u64> {
            None
        }

        fn can_jump(&self) -> Jumps {
            if self.1 { Jumps::Perhaps } else { Jumps::No }
        }

        fn interrupt(&self, _: bool) {}

        fn abort(&self) {}
    }

    #[test]
    fn a_copy_is_as_long_as_the_file_goes() {
        let mut bytes = Bytes::new(Arc::new(Positions::default()));
        for (position, count, has) in [
            (5, 3, 3),
            (8, 70_500, 70_500),
            (90_000, u64::MAX, 10_000),
            (LEN, 1, 0),
            (0, 0, 0),
        ] {
            let copied = bytes.copy(position, count).unwrap();
            assert_eq!(copied.len(), has, "{count} at {position}");
            let expected = (position..).map(|position| position as u8);
            assert!(expected.zip(&copied).all(|(one, copied)| one == *copied));
        }
    }

    #[test]
    fn they_are_what_the_file_has_there() {
        for jumps in [true, false] {
            let source = Arc::new(Positions(Mutex::default(), jumps));
            let mut bytes = Bytes::new(Arc::clone(&source) as _);
            // On, back a little, far on, far back, at the end and after it.
            for (position, count, has) in [
                (0, 4, 4),
                (2, 2_500, 2_500),
                (80_000, 5, 5),
                (79_000, 1_100, 1_100),
                (300, 20, 20),
                (300, 60_000, 60_000),
                (99_990, 20, 10),
                (100_000, 4, 0),
                (100_010, 4, 0),
                (1 << 40, 4, 0),
            ] {
                let found = bytes.at(position, count).unwrap();
                assert_eq!(found.len(), has, "{count} at {position}");
                for (at, byte) in found.iter().enumerate() {
                    assert_eq!(*byte, (position + at as u64) as u8);
                }
            }
            // It leaves out what is before only if it can.
            let left_out = |two: &[u64]| two[1] > two[0] + 1_000;
            let reads = source.0.lock().unwrap().clone();
            assert_eq!(reads.windows(2).any(left_out), jumps, "{reads:?}");
        }
    }

    #[test]
    fn a_look_ahead_is_not_read_twice() {
        let source = Arc::new(Positions::default());
        let mut bytes = Bytes::new(Arc::clone(&source) as _);
        for position in (0..90_000).step_by(5_000) {
            bytes.at(position + 60_000, 4).unwrap();
            bytes.at(position, 4).unwrap();
            assert!(bytes.read.len() < 96 * 1024);
        }
        let reads = source.0.lock().unwrap().clone();
        assert!(reads.is_sorted_by(|a, b| a < b || *a >= LEN), "{reads:?}");
    }
}
