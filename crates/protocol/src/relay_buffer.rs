//! The bytes of a message one renderer sends another through the
//! browser, which hands them on without looking inside.

use std::fmt;

use bytes::Bytes;
use serde::{Deserialize, Serialize};

use crate::SharedBuffer;

/// A message's bytes on their way from one renderer to another. Large
/// ones cross in shared memory: the browser, in between, doesn't copy
/// them out of the region the sender wrote into its own memory, and
/// hands them on by the region itself when the receiver may read it (one
/// the sender wrote for that receiver alone), or with one copy into a
/// region the receiver reads. What a renderer wrote may change under
/// whoever reads it, so there is no slice of it: the receiver copies it
/// out ([`to_vec`](Self::to_vec)).
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RelayBuffer(SharedBuffer);

impl RelayBuffer {
    pub fn copy_from_slice(bytes: &[u8]) -> Self {
        Self(Bytes::copy_from_slice(bytes).into())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The bytes, copied out. None of them from a buffer that was sent in
    /// a message of this process's since (it is that message's).
    pub fn to_vec(&self) -> Vec<u8> {
        let mut bytes = vec![0; self.0.len()];
        if self.0.copy_to(0, &mut bytes) {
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
        write!(f, "RelayBuffer({} bytes)", self.0.len())
    }
}

/// By what they hold (a test's: each is copied out).
impl PartialEq for RelayBuffer {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.to_vec() == other.to_vec()
    }
}

impl Eq for RelayBuffer {}
