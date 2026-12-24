//! Where a file's bytes come from.

/// A file's bytes, as they come (Chromium's `media::DataSource`).
///
/// The thread that plays the file reads it; whoever has it played ends that
/// thread's wait, so it is shared by the two.
pub trait DataSource: Send + Sync {
    /// The bytes from `position` on: at least one, waiting for it if it hasn't
    /// come, and at most as many as `buffer` holds. None (0) at the file's end.
    /// Once it has failed, it fails for good, but for
    /// [`Interrupted`](ReadError::Interrupted).
    fn read(&self, position: u64, buffer: &mut [u8]) -> Result<usize, ReadError>;

    /// So many bytes of it are read in a second as it plays, on the average, for
    /// as long as nothing else is said: so much more has to be there before it is
    /// read.
    fn set_byte_rate(&self, _bytes_a_second: u64) {}

    /// Where what has come from `position` on ends: up to there, a read doesn't
    /// wait. `position` itself if there is nothing.
    fn available(&self, position: u64) -> u64;

    /// How long the file is, if that is known before it has all come.
    fn byte_len(&self) -> Option<u64>;

    /// Where what there is starts, of a file whose length isn't known: what was
    /// before it doesn't come again.
    fn kept_from(&self) -> u64 {
        0
    }

    /// Whether what is far on in the file may be read next, without all that is
    /// before it having to come first, or not for long.
    fn can_jump(&self) -> Jumps;

    /// What is read isn't wanted, but something else will be: a read that waits
    /// and each one after fails, until this is over.
    fn interrupt(&self, interrupted: bool);

    /// Nobody wants it any more: a read that waits, and each one after, fails.
    fn abort(&self);
}

/// Whether a file's parts can be read in any order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Jumps {
    Yes,
    /// It shows as one is read that is far on: it may take as long as all that
    /// is before it.
    Perhaps,
    /// It is better read in order.
    No,
}

/// Why no more of a file comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    /// Something else is wanted first.
    Interrupted,
    /// It isn't wanted any more.
    Aborted,
    /// It broke off.
    Network,
}
