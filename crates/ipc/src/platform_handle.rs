//! A handle that crosses with a message to be handed on, never read here
//! (Chromium's `mojo::PlatformHandle`, a mojom `handle<platform>`): what
//! a child gives its host to pass to someone else, as a GPU process gives
//! the browser the buffer it drew a frame into, for the compositor; or a
//! host its child, as the browser gives a GPU process the surfaces its
//! window shows, on Windows, for the system to make a swap chain on. It
//! goes in a message's value as a [`PlatformHandle`]; the codec moves its
//! handle into the message's (the payload holds which of them it is), and
//! the value read back has the handle the receiving end was given.
//!
//! Unlike a [`ReadOnlyFile`](crate::file::ReadOnlyFile), one may come
//! from a peer that isn't trusted: a child, on a channel that lets it
//! attach these
//! ([`Config::child_attaches_platform_handles`](crate::endpoint::Config::child_attaches_platform_handles)).
//! So there is nothing here to read it by, only the handle to hand on,
//! and what it is is whatever the peer made it: a buffer, a socket, a
//! pipe. What the handle is fit for is for the layer above to check.

use std::cell::RefCell;
use std::fmt;
use std::fs::File;

use serde::de::{self, Deserialize, Deserializer};
use serde::ser::{self, Serialize, Serializer};

/// A handle a message may take to the peer, for the peer to hand on. A
/// value sent goes on being this end's: the peer is given a handle of its
/// own to the same thing.
pub struct PlatformHandle(File);

/// What the handle stands for is a file's, a socket's, a buffer's: the
/// standard library holds any of them as a `File`.
impl From<File> for PlatformHandle {
    fn from(file: File) -> Self {
        Self(file)
    }
}

#[cfg(unix)]
impl From<std::os::fd::OwnedFd> for PlatformHandle {
    fn from(fd: std::os::fd::OwnedFd) -> Self {
        Self(fd.into())
    }
}

#[cfg(unix)]
impl From<PlatformHandle> for std::os::fd::OwnedFd {
    fn from(handle: PlatformHandle) -> Self {
        handle.0.into()
    }
}

#[cfg(unix)]
impl std::os::fd::AsFd for PlatformHandle {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.0.as_fd()
    }
}

#[cfg(windows)]
impl From<std::os::windows::io::OwnedHandle> for PlatformHandle {
    fn from(handle: std::os::windows::io::OwnedHandle) -> Self {
        Self(handle.into())
    }
}

#[cfg(windows)]
impl From<PlatformHandle> for std::os::windows::io::OwnedHandle {
    fn from(handle: PlatformHandle) -> Self {
        handle.0.into()
    }
}

impl fmt::Debug for PlatformHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlatformHandle").finish_non_exhaustive()
    }
}

/// What a serializer is told a platform handle is (a newtype struct of
/// this name): how this crate's codec knows one, in a value of any type.
pub(crate) const PLATFORM_HANDLE_NAME: &str = "$ipc::platform_handle::PlatformHandle";

thread_local! {
    /// The handle on its way between a value and the codec, for the
    /// length of one call: serde's data model has no place for a handle,
    /// so it goes beside it. Set and taken on the one thread that is
    /// serializing or deserializing the value. Not the one a
    /// `ReadOnlyFile` crosses by: neither is ever read as the other.
    static CROSSING: RefCell<Option<File>> = const { RefCell::new(None) };
}

/// The handle a value being serialized is sending, for the codec.
pub(crate) fn take_crossing() -> Option<File> {
    CROSSING.with(|crossing| crossing.borrow_mut().take())
}

/// The handle the codec has for the value it is about to hand its
/// visitor.
pub(crate) fn set_crossing(handle: File) {
    CROSSING.with(|crossing| *crossing.borrow_mut() = Some(handle));
}

/// What a serializer that isn't the codec gets to write of a handle:
/// nothing.
struct OnlyInAMessage;

impl Serialize for OnlyInAMessage {
    fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        Err(ser::Error::custom(
            "a platform handle is serialized only into an ipc message",
        ))
    }
}

/// Sends another handle to the same thing, which the codec moves into the
/// message: the value keeps its own. Only this crate's codec serializes
/// one; any other serializer is refused.
impl Serialize for PlatformHandle {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let handle = self
            .0
            .try_clone()
            .map_err(|_| ser::Error::custom("a platform handle that can't be sent"))?;
        set_crossing(handle);
        let written = serializer.serialize_newtype_struct(PLATFORM_HANDLE_NAME, &OnlyInAMessage);
        // Not taken: the serializer wasn't the codec.
        drop(take_crossing());
        written
    }
}

/// The handle the message's sender put there, which only this crate's
/// codec has to give.
impl<'de> Deserialize<'de> for PlatformHandle {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Arrived;

        impl<'de> de::Visitor<'de> for Arrived {
            type Value = PlatformHandle;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a platform handle, in an ipc message")
            }

            fn visit_u32<E: de::Error>(self, _index: u32) -> Result<PlatformHandle, E> {
                take_crossing().map(PlatformHandle).ok_or_else(|| {
                    E::custom("a platform handle is read only out of an ipc message")
                })
            }
        }

        deserializer.deserialize_newtype_struct(PLATFORM_HANDLE_NAME, Arrived)
    }
}
