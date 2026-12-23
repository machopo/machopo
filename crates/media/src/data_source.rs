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

    /// Where what has come from `position` on ends: up to there, a read doesn't
    /// wait. `position` itself if there is nothing.
    fn available(&self, position: u64) -> u64;

    /// How long the file is, if that is known before it has all come.
    fn byte_len(&self) -> Option<u64>;

    /// Whether any part of the file may be read next, and takes no longer than
    /// another. If not, all that is before it has to come first: it is better
    /// read in order then.
    fn can_jump(&self) -> bool;

    /// What is read isn't wanted, but something else will be: a read that waits
    /// and each one after fails, until this is over.
    fn interrupt(&self, interrupted: bool);

    /// Nobody wants it any more: a read that waits, and each one after, fails.
    fn abort(&self);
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
