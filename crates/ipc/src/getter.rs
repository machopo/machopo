//! Bytes the peer pulls, as often as it likes (Chromium's
//! `network::mojom::DataPipeGetter`): what the end that attaches no
//! handles (a renderer) sends in place of large bytes it keeps, such as a
//! body it uploads, so the end that makes regions (the browser) holds none
//! of them. A [`Getter`] goes in a message's value; the codec keeps its
//! bytes at the sending end, under a number of the channel's, and the
//! value read at the other end is a getter of the peer's: each
//! [`Getter::read`] of it opens a data pipe the peer writes those bytes
//! into, in a ring the reading end made and reads (each attempt of an
//! upload reads it again). Once the last clone of it goes, the peer is
//! told, and lets the bytes go.
//!
//! Only the end that may attach none sends one: the other pulls, and has
//! nothing to be pulled from.

use std::cell::RefCell;
use std::fmt;
use std::sync::Arc;

use bytes::Bytes;
use serde::de::{self, Deserialize, Deserializer};
use serde::ser::{self, Serialize, Serializer};

use crate::core::getter::part;
use crate::data_pipe::{self, Consumer};

/// Bytes to be read, here or from the peer that sent them. Cloning is
/// cheap: the clones are one getter, let go when the last goes.
// Counted, as a request's body is: each attempt of the request reads it
// again, from whichever thread has the request then, and whoever holds
// it last is the one that tells the peer.
#[derive(Clone)]
pub struct Getter(Arc<Source>);

enum Source {
    /// This end's own: what crosses when the getter is sent, and what a
    /// read here reads.
    Own(Bytes),
    /// The peer's, which it keeps till this end lets it go. `relayed`:
    /// bytes the peer hands on to another peer (`RelayBytes`).
    Peer {
        from: Arc<dyn Pull>,
        number: u32,
        len: u64,
        relayed: bool,
    },
}

impl Drop for Source {
    fn drop(&mut self) {
        if let Self::Peer {
            from,
            number,
            relayed,
            ..
        } = self
        {
            from.release(*number, *relayed);
        }
    }
}

/// The end of a channel a getter of the peer's is pulled through.
pub(crate) trait Pull: Send + Sync {
    /// Opens a pipe the peer writes `len` bytes of getter `getter` into,
    /// from `offset` (all of them its, as asked before): its reading end,
    /// which keeps the end to tell the peer what it read.
    fn pull(self: Arc<Self>, getter: u32, offset: u64, len: u64) -> Result<Consumer, ReadError>;

    /// The getter `getter` is let go (`relayed`: one of bytes the peer
    /// hands on): the peer is told.
    fn release(&self, getter: u32, relayed: bool);

    /// Which end this is, of all the process made (`Link::unique`).
    fn unique(&self) -> u64;
}

/// Why a read opened no pipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    /// The bytes asked for aren't all of them the getter's.
    OutOfRange,
    /// The channel is over, or this end has no room for one more pipe
    /// from the peer.
    Refused,
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::OutOfRange => "bytes past the end of the getter's",
            Self::Refused => "no pipe from the getter's peer now",
        })
    }
}

impl std::error::Error for ReadError {}

impl Getter {
    /// `bytes`, to read here or to send.
    pub fn new(bytes: Bytes) -> Self {
        Self(Arc::new(Source::Own(bytes)))
    }

    /// A getter the peer sent, its number `number` (`relayed`: of bytes
    /// it hands on to another peer).
    pub(crate) fn of_peer(from: Arc<dyn Pull>, number: u32, len: u64, relayed: bool) -> Self {
        Self(Arc::new(Source::Peer {
            from,
            number,
            len,
            relayed,
        }))
    }

    /// How many bytes there are.
    pub fn len(&self) -> u64 {
        match &*self.0 {
            Source::Own(bytes) => u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            Source::Peer { len, .. } => *len,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The end of this process the peer sent it to (`Link::unique`):
    /// `None` for a getter of this end's own.
    pub(crate) fn peer_end(&self) -> Option<u64> {
        match &*self.0 {
            Source::Own(_) => None,
            Source::Peer { from, .. } => Some(from.unique()),
        }
    }

    /// The bytes, if they are this end's own: `None` for a getter of the
    /// peer's, whose bytes are only to be read.
    pub fn own_bytes(&self) -> Option<&Bytes> {
        match &*self.0 {
            Source::Own(bytes) => Some(bytes),
            Source::Peer { .. } => None,
        }
    }

    /// `len` of the bytes, from `offset`: a pipe that has them, read as
    /// they come, which says it will have `len`
    /// ([`Consumer::expected_len`]). From the peer, it is a pipe of its:
    /// it writes them as this end reads, and one that ends short of
    /// `len` is one it stopped (it went, or is not to be believed):
    /// whoever reads counts.
    pub fn read(&self, offset: u64, len: u64) -> Result<Consumer, ReadError> {
        let end = part(self.len(), offset, len).ok_or(ReadError::OutOfRange)?;
        // Nothing to pull: no ring is made for it.
        if len == 0 {
            return Ok(data_pipe::whole(Bytes::new()));
        }
        match &*self.0 {
            Source::Own(bytes) => {
                // No more than the length of `bytes`, a `usize`.
                let (Ok(start), Ok(end)) = (usize::try_from(offset), usize::try_from(end)) else {
                    return Err(ReadError::OutOfRange);
                };
                Ok(data_pipe::whole(bytes.slice(start..end)))
            }
            Source::Peer { from, number, .. } => from.clone().pull(*number, offset, len),
        }
    }
}

/// The same getter: one clone of another. Two getters of the same bytes
/// are two, each let go on its own.
impl PartialEq for Getter {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Getter {}

impl fmt::Debug for Getter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let whose = match &*self.0 {
            Source::Own(_) => "own",
            Source::Peer { .. } => "peer's",
        };
        f.debug_struct("Getter")
            .field("len", &self.len())
            .field("whose", &whose)
            .finish()
    }
}

/// What a serializer is told a getter is (a newtype struct of this name):
/// how this crate's codec knows one, in a value of any type.
pub(crate) const GETTER_NAME: &str = "$ipc::getter::Getter";

thread_local! {
    /// The bytes of a getter on their way from a value to the codec, and
    /// the getter on its way from the codec to a value, each for the
    /// length of one call: serde's data model has no place for either,
    /// so it goes beside it. Set and taken on the one thread that is
    /// serializing or deserializing the value.
    static SENDING: RefCell<Option<Bytes>> = const { RefCell::new(None) };
    static ARRIVING: RefCell<Option<Getter>> = const { RefCell::new(None) };
}

/// The bytes of the getter a value being serialized is sending, for the
/// codec.
pub(crate) fn take_sending() -> Option<Bytes> {
    SENDING.with(|sending| sending.borrow_mut().take())
}

/// The getter the codec has for the value it is about to hand its
/// visitor.
pub(crate) fn set_arriving(getter: Getter) {
    ARRIVING.with(|arriving| *arriving.borrow_mut() = Some(getter));
}

pub(crate) fn take_arriving() -> Option<Getter> {
    ARRIVING.with(|arriving| arriving.borrow_mut().take())
}

/// What a serializer that isn't the codec gets to write of a getter:
/// nothing.
struct OnlyInAMessage;

impl Serialize for OnlyInAMessage {
    fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        Err(ser::Error::custom(
            "a getter is serialized only into an ipc message",
        ))
    }
}

/// Leaves the bytes with the codec, which keeps them at this end for the
/// peer to pull. Only this crate's codec serializes one, and only a
/// getter of this end's own: the peer's isn't sent on.
impl Serialize for Getter {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Source::Own(bytes) = &*self.0 else {
            return Err(ser::Error::custom("a getter of the peer's isn't sent on"));
        };
        SENDING.with(|sending| *sending.borrow_mut() = Some(bytes.clone()));
        let written = serializer.serialize_newtype_struct(GETTER_NAME, &OnlyInAMessage);
        // Not taken: the serializer wasn't the codec.
        drop(take_sending());
        written
    }
}

/// The getter of the peer's the message names, which only this crate's
/// codec has to give.
impl<'de> Deserialize<'de> for Getter {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Arrived;

        impl<'de> de::Visitor<'de> for Arrived {
            type Value = Getter;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a getter, in an ipc message")
            }

            fn visit_u32<E: de::Error>(self, _number: u32) -> Result<Getter, E> {
                take_arriving()
                    .ok_or_else(|| E::custom("a getter is read only out of an ipc message"))
            }
        }

        deserializer.deserialize_newtype_struct(GETTER_NAME, Arrived)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_pipe::Read;

    fn read_all(mut consumer: Consumer) -> Vec<u8> {
        let mut bytes = Vec::new();
        loop {
            match consumer.read(usize::MAX) {
                Read::Data(data) => bytes.extend_from_slice(&data),
                Read::Done => return bytes,
                Read::Empty => panic!("a getter's own bytes are all there"),
            }
        }
    }

    #[test]
    fn a_getter_of_this_ends_own_reads_any_part_of_its_bytes_again_and_again() {
        let getter = Getter::new(Bytes::from_static(b"0123456789"));
        assert_eq!(getter.len(), 10);
        assert_eq!(read_all(getter.read(0, 10).unwrap()), b"0123456789");
        assert_eq!(read_all(getter.read(3, 4).unwrap()), b"3456");
        assert_eq!(read_all(getter.clone().read(10, 0).unwrap()), b"");
        let mut part = getter.read(2, 3).unwrap();
        assert_eq!(part.expected_len(), Some(3));
        assert_eq!(part.read(1), Read::Data(Bytes::from_static(b"2")));
        for (offset, len) in [(0, 11), (11, 0), (6, 5), (u64::MAX, 1)] {
            assert_eq!(getter.read(offset, len).err(), Some(ReadError::OutOfRange));
        }
        assert!(Getter::new(Bytes::new()).is_empty());
    }

    #[test]
    fn a_getter_is_its_clones_and_no_other_and_has_its_own_bytes_at_hand() {
        let bytes = Bytes::from_static(b"body");
        let getter = Getter::new(bytes.clone());
        assert_eq!(getter, getter.clone());
        assert_ne!(getter, Getter::new(bytes.clone()));
        assert_eq!(getter.own_bytes(), Some(&bytes));
    }

    #[test]
    fn a_getter_is_serialized_only_by_the_codec() {
        let getter = Getter::new(Bytes::from_static(b"body"));
        assert!(postcard::to_allocvec(&getter).is_err());
        assert!(
            take_sending().is_none(),
            "nothing is left for the next value"
        );
        assert!(postcard::from_bytes::<Getter>(&[0]).is_err());
    }
}
