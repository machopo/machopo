//! The bytes of a message one renderer sends another through the
//! browser, which hands them on without looking inside.

use std::fmt;

use bytes::Bytes;
use ipc::relay_bytes::RelayBytes;
use serde::{Deserialize, Serialize};

/// A message's bytes on their way from one renderer to another. Large
/// ones cross in shared memory when there is room for them: the browser,
/// in between, doesn't copy them out of the region the sender wrote into
/// its own memory, and hands them on by the region itself when the
/// receiver may read it (one the sender wrote for that receiver alone),
/// or with one copy into a region the receiver reads. When there is no
/// room, they wait in no queue of messages: the sender keeps them, and
/// the receiver gets them later (the message says only which
/// [`RendererMsg::RelayContent`](crate::renderer::RendererMsg::RelayContent)
/// brings them), pulled through the browser in a pipe. What a renderer
/// wrote may change under whoever reads it, so there is no slice of it:
/// the receiver copies it out ([`to_vec`](Self::to_vec)).
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RelayBuffer(RelayBytes);

impl RelayBuffer {
    pub fn copy_from_slice(bytes: &[u8]) -> Self {
        Self(Bytes::copy_from_slice(bytes).into())
    }

    /// How many bytes, here or to come. Saturates at `usize::MAX` (a
    /// length a renderer said: the browser checks it).
    pub fn len(&self) -> usize {
        usize::try_from(self.0.len()).unwrap_or(usize::MAX)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The number of the [`RendererMsg::RelayContent`](crate::renderer::RendererMsg::RelayContent)
    /// the bytes come in, at the renderer they are for: `None` when they
    /// are here.
    pub fn pending(&self) -> Option<u64> {
        self.0.pending()
    }

    /// `len` bytes to come in the message numbered `id`: for the tests of
    /// what takes them (`RelayBytes::pending_for_testing`).
    #[doc(hidden)]
    #[must_use]
    pub fn pending_for_testing(id: u64, len: u64) -> Self {
        Self(RelayBytes::pending_for_testing(id, len))
    }

    /// The bytes, copied out. None of them from a buffer that was sent in
    /// a message of this process's since (it is that message's), or of
    /// bytes still to come or to pull (they aren't here).
    pub fn to_vec(&self) -> Vec<u8> {
        let Some(buffer) = self.0.buffer() else {
            return Vec::new();
        };
        let mut bytes = vec![0; buffer.len()];
        if buffer.copy_to(0, &mut bytes) {
            bytes
        } else {
            Vec::new()
        }
    }
}

impl From<Vec<u8>> for RelayBuffer {
    fn from(bytes: Vec<u8>) -> Self {
        Self(Bytes::from(bytes).into())
    }
}

impl fmt::Debug for RelayBuffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0.pending() {
            Some(id) => write!(f, "RelayBuffer({} bytes to come in {id})", self.0.len()),
            None => write!(f, "RelayBuffer({} bytes)", self.0.len()),
        }
    }
}

/// By what they hold (a test's: each is copied out), or which bytes they
/// are to be.
impl PartialEq for RelayBuffer {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len()
            && self.pending() == other.pending()
            && self.0.is_pulled() == other.0.is_pulled()
            && self.to_vec() == other.to_vec()
    }
}

impl Eq for RelayBuffer {}
