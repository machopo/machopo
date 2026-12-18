//! Bytes a message carries from one peer of the end that makes regions to
//! another (a `postMessage`'s, which a browser hands from one renderer to
//! another): a [`SharedBuffer`] as far as there is a region for them, and
//! bytes pulled where there is none, so that nothing large waits in a
//! queue of messages. The end that attaches no handles (a renderer) sends
//! what it has no region for as a getter of them ([`crate::getter`]): it
//! keeps them. The end that makes regions (the browser), handing bytes on
//! to a peer it has no region free for them in, hands them to the
//! channel's [`Pender`] instead, and writes the number it gives them: the
//! layer above sends them later, in a pipe of their own, in a message of
//! its own that names that number, and the reading end waits for it.
//! Chromium's `BigBuffer` crosses in a new region each time; this crosses
//! in the channels' regions or not at all, and the bytes that don't wait
//! where they were made.

use std::cell::RefCell;
use std::fmt;

use bytes::Bytes;
use serde::de::{self, Deserialize, Deserializer};
use serde::ser::{self, Serialize, Serializer};

use crate::core::region::MIN_REGION_LEN;
use crate::data_pipe::{self, Consumer};
use crate::getter::{Getter, ReadError};
use crate::shared_buffer::{self, Relayed, SharedBuffer};

/// The most bytes a pipe of pended bytes holds unread across a channel
/// (the ring it is written into): what a pull's ring is at most.
pub(crate) const PENDED_PIPE_LEN: usize = 512 << 10;

/// Bytes a message carries on from one peer to another: in the message,
/// in a region, or to be pulled.
#[derive(Clone)]
pub struct RelayBytes(Repr);

#[derive(Clone)]
enum Repr {
    /// The process's own, or in a region.
    Buffer(SharedBuffer),
    /// The peer's, which it keeps: read through the getter.
    Getter(Getter),
    /// To come in a pipe of their own, in a message that names `id`.
    Pending { id: u64, len: u64 },
}

impl RelayBytes {
    /// How many bytes.
    pub fn len(&self) -> u64 {
        match &self.0 {
            Repr::Buffer(buffer) => u64::try_from(buffer.len()).unwrap_or(u64::MAX),
            Repr::Getter(getter) => getter.len(),
            Repr::Pending { len, .. } => *len,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The bytes, when they are here: in the process's memory or a
    /// region. `None` for bytes to pull, or to come.
    pub fn buffer(&self) -> Option<&SharedBuffer> {
        match &self.0 {
            Repr::Buffer(buffer) => Some(buffer),
            Repr::Getter(_) | Repr::Pending { .. } => None,
        }
    }

    /// The number of the message the bytes are to come in: `None` for
    /// bytes that are here, or to pull.
    pub fn pending(&self) -> Option<u64> {
        match &self.0 {
            Repr::Pending { id, .. } => Some(*id),
            Repr::Buffer(_) | Repr::Getter(_) => None,
        }
    }

    /// Whether the bytes are the peer's, to pull.
    pub fn is_pulled(&self) -> bool {
        matches!(self.0, Repr::Getter(_))
    }

    /// `len` bytes to come in the message numbered `id`, as a channel
    /// decodes them: for the tests of what takes them, which has no
    /// channel to decode them from.
    #[doc(hidden)]
    #[must_use]
    pub fn pending_for_testing(id: u64, len: u64) -> Self {
        Self(Repr::Pending { id, len })
    }
}

impl Default for RelayBytes {
    fn default() -> Self {
        Self(Repr::Buffer(SharedBuffer::default()))
    }
}

impl From<SharedBuffer> for RelayBytes {
    fn from(buffer: SharedBuffer) -> Self {
        Self(Repr::Buffer(buffer))
    }
}

impl From<Bytes> for RelayBytes {
    fn from(bytes: Bytes) -> Self {
        Self(Repr::Buffer(bytes.into()))
    }
}

impl fmt::Debug for RelayBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Repr::Buffer(buffer) => buffer.fmt(f),
            Repr::Getter(getter) => getter.fmt(f),
            Repr::Pending { id, len } => f
                .debug_struct("Pending")
                .field("id", id)
                .field("len", len)
                .finish(),
        }
    }
}

/// What the end that makes regions does with bytes it hands on to a peer
/// it has no region free for them in (the browser's pulls): keeps them,
/// under a number, and has them sent later in a pipe of their own.
/// Called with the channel's lock held, as the message that names them is
/// encoded: nothing here sends on a channel, waits, or lets go of bytes
/// (which tells their peer); it hands back what it doesn't keep.
pub trait Pender: Send + Sync {
    /// `bytes` are to come to this end's peer later: the number the
    /// message names them by, or the bytes back (the message isn't sent).
    fn pend(&self, bytes: Pended) -> Result<u64, Pended>;

    /// The message the number `id` was given for isn't going: what was
    /// kept for it, to be let go once the lock is.
    fn unpend(&self, id: u64) -> Option<Pended>;

    /// The message that names `ids` was sent, and the lock let go: they
    /// may be sent after it from now on.
    fn sent(&self, ids: &[u64]);
}

/// Bytes kept for a message's peer to have later: the peer's of another
/// channel, in a region it wrote or to pull. Cloning is cheap: the clones
/// are the same bytes, which their peer is told it may let go of as the
/// last goes (whoever pulls them holds one till the pull is done).
#[derive(Clone)]
pub struct Pended(Source);

#[derive(Clone)]
enum Source {
    Region(Relayed),
    Getter(Getter),
}

impl Pended {
    /// How many bytes.
    pub fn len(&self) -> u64 {
        match &self.0 {
            Source::Region(relayed) => u64::try_from(relayed.len()).unwrap_or(u64::MAX),
            Source::Getter(getter) => getter.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The end of this process they came to ([`Link::unique`](crate::endpoint::Link::unique)
    /// of its channel): whose they are.
    pub fn from(&self) -> u64 {
        match &self.0 {
            Source::Region(relayed) => relayed.source().0,
            // A getter is pended only once it is a peer's.
            Source::Getter(getter) => getter.peer_end().unwrap_or(u64::MAX),
        }
    }

    /// Whether they are the peer's to pull (else in a region it wrote,
    /// which this end has mapped: there even once that peer is gone).
    pub fn is_pulled(&self) -> bool {
        matches!(self.0, Source::Getter(_))
    }

    /// A pipe of them, to put in a message: read out of the region a part
    /// at a time, or pulled. Each pipe has all of them; what it holds of
    /// them (the region, the pull's own bytes at the peer) it holds
    /// without this. `Refused` when the channel they came over is over,
    /// or has no room for one more pull now.
    pub fn open(&self) -> Result<Consumer, ReadError> {
        match &self.0 {
            Source::Region(relayed) => Ok(data_pipe::of_buffer(
                relayed.clone().into_buffer(),
                PENDED_PIPE_LEN,
            )),
            Source::Getter(getter) => getter.read(0, getter.len()),
        }
    }

    pub(crate) fn region(relayed: Relayed) -> Self {
        Self(Source::Region(relayed))
    }

    /// A getter of the peer's: `None` for one of this end's own, which
    /// nobody here pulls.
    pub(crate) fn getter(getter: Getter) -> Option<Self> {
        getter.peer_end()?;
        Some(Self(Source::Getter(getter)))
    }
}

impl fmt::Debug for Pended {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match &self.0 {
            Source::Region(_) => "a region of the peer's",
            Source::Getter(_) => "a getter of the peer's",
        };
        f.debug_struct("Pended")
            .field("len", &self.len())
            .field("in", &kind)
            .finish()
    }
}

/// What a serializer is told bytes of the process's own are (a newtype
/// struct of this name): bytes the codec puts in a region, or keeps for
/// the peer to pull.
pub(crate) const PULL_NAME: &str = "$ipc::relay_bytes::Pull";
/// What a serializer is told a region of a peer's is: named by its
/// number, copied to a region, or pended.
pub(crate) const HELD_NAME: &str = "$ipc::relay_bytes::Held";
/// What a serializer is told a getter of a peer's is: pended.
pub(crate) const PEND_NAME: &str = "$ipc::relay_bytes::Pend";
/// What a deserializer is asked for these bytes by.
pub(crate) const RELAY_NAME: &str = "$ipc::relay_bytes::RelayBytes";

thread_local! {
    /// The bytes of the process's own a value being serialized is
    /// sending, the getter of the peer's it is pending, and what the
    /// codec has for the value it is reading (a getter or bytes to
    /// come): serde's data model has no place for these, so they go
    /// beside it, for the length of one call on the one thread making it.
    static SENDING: RefCell<Option<Bytes>> = const { RefCell::new(None) };
    static PENDING: RefCell<Option<Getter>> = const { RefCell::new(None) };
    static ARRIVING: RefCell<Option<RelayBytes>> = const { RefCell::new(None) };
}

pub(crate) fn take_sending() -> Option<Bytes> {
    SENDING.with(|sending| sending.borrow_mut().take())
}

pub(crate) fn take_pending() -> Option<Getter> {
    PENDING.with(|pending| pending.borrow_mut().take())
}

/// A getter the codec read, for the value it is about to hand it to.
pub(crate) fn set_arriving_getter(getter: Getter) {
    ARRIVING.with(|arriving| *arriving.borrow_mut() = Some(RelayBytes(Repr::Getter(getter))));
}

/// Bytes to come, as the codec read them, for the value it is about to
/// hand them to.
pub(crate) fn set_arriving_pending(id: u64, len: u64) {
    ARRIVING.with(|arriving| *arriving.borrow_mut() = Some(RelayBytes(Repr::Pending { id, len })));
}

pub(crate) fn take_arriving() -> Option<RelayBytes> {
    ARRIVING.with(|arriving| arriving.borrow_mut().take())
}

/// What a serializer that isn't the codec gets to write of bytes it can't
/// see: nothing.
struct OnlyInAMessage;

impl Serialize for OnlyInAMessage {
    fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        Err(ser::Error::custom(
            "bytes to pull are serialized only into an ipc message",
        ))
    }
}

/// Bytes written as bytes.
struct Raw<'a>(&'a [u8]);

impl Serialize for Raw<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(self.0)
    }
}

/// As a [`SharedBuffer`], but for what has no region: the process's own
/// bytes of a region's length go to the codec, which keeps them for the
/// peer to pull when it has no region for them (written as bytes by any
/// other serializer); a region of a peer's goes on as a buffer's does, or
/// is pended; a getter of a peer's is pended. Bytes still to come aren't
/// sent on: the reading end has them before anything reads them.
impl Serialize for RelayBytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.0 {
            Repr::Buffer(buffer) => {
                if let Some(relayed) = buffer.relayed() {
                    return shared_buffer::serialize_relayed(relayed, serializer, HELD_NAME);
                }
                match buffer.as_bytes() {
                    Some(bytes) if bytes.len() >= MIN_REGION_LEN => {
                        SENDING.with(|sending| *sending.borrow_mut() = Some(bytes.clone()));
                        let written = serializer.serialize_newtype_struct(PULL_NAME, &Raw(bytes));
                        drop(take_sending());
                        written
                    }
                    _ => buffer.serialize(serializer),
                }
            }
            Repr::Getter(getter) => {
                PENDING.with(|pending| *pending.borrow_mut() = Some(getter.clone()));
                let written = serializer.serialize_newtype_struct(PEND_NAME, &OnlyInAMessage);
                drop(take_pending());
                written
            }
            Repr::Pending { .. } => Err(ser::Error::custom("bytes still to come aren't sent on")),
        }
    }
}

impl<'de> Deserialize<'de> for RelayBytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Arrived;

        impl<'de> de::Visitor<'de> for Arrived {
            type Value = RelayBytes;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(
                    "bytes, a region, a getter or bytes to come, as an ipc message names them",
                )
            }

            fn visit_bytes<E: de::Error>(self, bytes: &[u8]) -> Result<RelayBytes, E> {
                Ok(Bytes::copy_from_slice(bytes).into())
            }

            fn visit_byte_buf<E: de::Error>(self, bytes: Vec<u8>) -> Result<RelayBytes, E> {
                Ok(Bytes::from(bytes).into())
            }

            // A region: the codec left it beside its number.
            fn visit_u32<E: de::Error>(self, _number: u32) -> Result<RelayBytes, E> {
                shared_buffer::take_arriving()
                    .map(RelayBytes::from)
                    .ok_or_else(|| E::custom("a region is read only out of an ipc message"))
            }

            // A getter, or bytes to come: the codec left them beside.
            fn visit_u64<E: de::Error>(self, _number: u64) -> Result<RelayBytes, E> {
                take_arriving()
                    .ok_or_else(|| E::custom("bytes to pull are read only out of an ipc message"))
            }

            // A deserializer that isn't the codec: the bytes are there.
            fn visit_newtype_struct<D: Deserializer<'de>>(
                self,
                deserializer: D,
            ) -> Result<RelayBytes, D::Error> {
                deserializer.deserialize_byte_buf(self)
            }
        }

        deserializer.deserialize_newtype_struct(RELAY_NAME, Arrived)
    }
}
