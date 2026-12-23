//! Where a file's bytes come from.

/// A file's bytes, as they come (Chromium's `media::DataSource`).
// `Sync` is what Symphonia asks of what it reads; one thread has it at a time.
pub trait DataSource: Send + Sync {
    /// The bytes from `position` on: at least one, waiting for it if it hasn't
    /// come, and at most as many as `buffer` holds. None (0) at the file's end.
    /// It is asked for them in order, each read starting where the last ended.
    /// Once it has failed, it fails for good.
    fn read(&mut self, position: u64, buffer: &mut [u8]) -> Result<usize, ReadError>;

    /// How long the file is, if that is known before it has all come.
    fn byte_len(&self) -> Option<u64>;
}

/// Why no more of a file comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    /// It isn't wanted any more: whoever has the source ended the wait.
    Aborted,
    /// It broke off.
    Network,
}
