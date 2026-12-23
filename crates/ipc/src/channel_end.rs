//! One end of a channel, crossing in a message (Mojo's message pipe
//! handle in a message: a `PendingRemote` or `PendingReceiver`): how a
//! host has two of its peers talk to each other without it in between.
//! The host makes a new channel's two ends ([`Link::channel_ends`]) and
//! sends each to one of the two in a message of its own; each takes the
//! end out of the value it read and makes an endpoint of it, as a child
//! does of the end it inherited. The codec moves the end's handles into
//! the message's (the payload holds which of them they are), and the
//! value read back has the end the receiving process was given. Only the
//! end that may attach handles sends one.
//!
//! A host that is to talk to one peer over two channels keeps an end
//! itself ([`Link::channel_to_peer`]).
//!
//! The new channel is as any other: one of its two ends attaches handles
//! and makes the regions, by its [`Config`](crate::endpoint::Config),
//! and the other doesn't. Which is which is the two receivers' to be
//! told, by whoever sends them their ends. (A channel neither end of
//! which attaches any is a direct one,
//! [`DirectEnd`](crate::endpoint::DirectEnd).)
//!
//! [`Link::channel_ends`]: crate::endpoint::Link::channel_ends
//! [`Link::channel_to_peer`]: crate::endpoint::Link::channel_to_peer

use std::any::Any;
use std::cell::RefCell;
use std::fmt;
use std::sync::{Mutex, PoisonError};

use serde::de::{self, Deserialize, Deserializer};
use serde::ser::{self, Serialize, Serializer};

use crate::endpoint::Platform;

/// An end of a channel on its way to be one, which a message may take to
/// a peer once. Taken there, it is the platform's end of a channel
/// ([`into_channel`](Self::into_channel)), for an endpoint.
// Behind a lock: serializing a value borrows it, and the end leaves the
// value for the message all the same (as a data pipe's consumer does).
// Taken once, by one thread, uncontended.
pub struct ChannelEnd<P: Platform>(Mutex<Option<P::End>>);

impl<P: Platform> ChannelEnd<P> {
    /// `end`, which the platform made: [`Link::channel_ends`] makes a
    /// new channel's two, which is what a host has. One that isn't an
    /// end where it arrives is the receiver's bad message.
    ///
    /// [`Link::channel_ends`]: crate::endpoint::Link::channel_ends
    pub fn new(end: P::End) -> Self {
        Self(Mutex::new(Some(end)))
    }

    fn take(&self) -> Option<P::End> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    /// The end, as the platform's end of a channel: what
    /// [`endpoint`](crate::endpoint::endpoint) makes an endpoint of.
    /// `None` when a message took it.
    pub fn into_channel(self) -> Option<P> {
        let end = self
            .0
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)?;
        Some(P::channel(end))
    }
}

impl<P: Platform> fmt::Debug for ChannelEnd<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChannelEnd").finish_non_exhaustive()
    }
}

/// What a serializer is told an end is (a newtype struct of this name):
/// how this crate's codec knows one, in a value of any type.
pub(crate) const END_NAME: &str = "$ipc::channel_end::ChannelEnd";

/// An end on its way between a value and the codec, and between the
/// codec and what places and resolves its handles: whichever platform's
/// it is (a [`Platform::End`]). The codec is the same for every platform,
/// and a thread-local can't be of a type parameter, so it goes as `Any`,
/// and the endpoint (which knows its platform) takes it back as its own.
pub type Crossing = Box<dyn Any + Send>;

thread_local! {
    /// The end on its way between a value and the codec, for the length
    /// of one call: serde's data model has no place for a handle, so it
    /// goes beside it. Set and taken on the one thread that is
    /// serializing or deserializing the value.
    static CROSSING: RefCell<Option<Crossing>> = const { RefCell::new(None) };
}

/// The end a value being serialized is sending, for the codec.
pub(crate) fn take_crossing() -> Option<Crossing> {
    CROSSING.with(|crossing| crossing.borrow_mut().take())
}

/// The end the codec has for the value it is about to hand its visitor.
pub(crate) fn set_crossing(end: Crossing) {
    CROSSING.with(|crossing| *crossing.borrow_mut() = Some(end));
}

/// What a serializer that isn't the codec gets to write of an end:
/// nothing.
pub(crate) struct OnlyInAMessage;

impl Serialize for OnlyInAMessage {
    fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        Err(ser::Error::custom(
            "a channel's end is serialized only into an ipc message",
        ))
    }
}

/// Takes the end out of the value: it crosses with the message, and the
/// value left behind has none. Only this crate's codec serializes one;
/// any other serializer is refused, and the value keeps its end. A value
/// whose end was taken already is refused too. The codec of an end that
/// attaches no handles takes it and lets it go (the value doesn't
/// serialize): its other end hears it gone.
impl<P: Platform> Serialize for ChannelEnd<P> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Some(end) = self.take() else {
            return Err(ser::Error::custom("a channel's end crosses once"));
        };
        set_crossing(Box::new(end));
        let written = serializer.serialize_newtype_struct(END_NAME, &OnlyInAMessage);
        // Not taken: the serializer wasn't the codec. The end stays the
        // value's (it is the one just put there).
        if let Some(Ok(end)) = take_crossing().map(|end| end.downcast::<P::End>()) {
            *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(*end);
        }
        written
    }
}

/// The end the message's sender put there, which only this crate's codec
/// has to give.
impl<'de, P: Platform> Deserialize<'de> for ChannelEnd<P> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Arrived<P>(std::marker::PhantomData<P>);

        impl<'de, P: Platform> de::Visitor<'de> for Arrived<P> {
            type Value = ChannelEnd<P>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a channel's end, in an ipc message")
            }

            fn visit_u32<E: de::Error>(self, _first: u32) -> Result<ChannelEnd<P>, E> {
                let end = take_crossing().ok_or_else(|| {
                    E::custom("a channel's end is read only out of an ipc message")
                })?;
                // Another platform's: a value whose type names a platform
                // that isn't its channel's. The end goes.
                let end = end
                    .downcast::<P::End>()
                    .map_err(|_| E::custom("a channel's end of another platform"))?;
                Ok(ChannelEnd::new(*end))
            }
        }

        deserializer.deserialize_newtype_struct(END_NAME, Arrived(std::marker::PhantomData))
    }
}
