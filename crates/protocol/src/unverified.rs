//! Transparent wrapper for unvalidated renderer-supplied claims across IPC.
//!
//! Mirrors `browser`'s `OriginBound<T>` in the opposite direction: any URL,
//! origin, coordinate, or UI geometry sent by a renderer is wrapped in
//! [`Unverified`] on the wire so browser code cannot accidentally read, clone,
//! or forward it without passing through an explicit verification or clamping
//! function.

use serde::{Deserialize, Serialize};

use crate::MaxWireLen;

/// A renderer-supplied claim that has not yet been validated or clamped by the
/// browser (Rule 8).
///
/// `Unverified<T>` is `#[repr(transparent)]` and `#[serde(transparent)]`: it
/// adds zero runtime or wire-encoding overhead and forwards [`MaxWireLen`]
/// directly from `T`. It deliberately does **not** implement `Deref`, `AsRef`,
/// or expose a bare getter so browser handlers must unpack it through
/// [`Self::verify_with`] or [`Self::verify_ref`].
///
/// # Compile-time guarantees
///
/// A wrapped claim cannot be dereferenced or read directly:
///
/// ```compile_fail,E0616
/// use protocol::Unverified;
///
/// let claim = Unverified::new(42u32);
/// let _ = claim.0;
/// ```
///
/// ```compile_fail,E0614
/// use protocol::Unverified;
///
/// let claim = Unverified::new(42u32);
/// let _: u32 = *claim;
/// ```
#[repr(transparent)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
#[serde(transparent)]
pub struct Unverified<T>(T);

impl<T> Unverified<T> {
    /// Wraps a value sent across the process boundary as an unverified claim.
    #[must_use]
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    /// Consumes the claim and hands the inner value to `check` for browser-side
    /// authorization, sanitization, or viewport clamping.
    pub fn verify_with<R>(self, check: impl FnOnce(T) -> R) -> R {
        check(self.0)
    }

    /// Borrows the inner value inside `check` for browser-side authorization,
    /// sanitization, or viewport clamping.
    pub fn verify_ref<R>(&self, check: impl FnOnce(&T) -> R) -> R {
        check(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bounded::MaxWireLen as _;
    use crate::{BoundedString, BoundedUrl};

    #[test]
    fn transparent_wire_encoding_and_max_wire_len() {
        assert_eq!(
            <Unverified<BoundedUrl> as crate::bounded::MaxWireLen>::MAX_WIRE_LEN,
            BoundedUrl::MAX_WIRE_LEN
        );
        const {
            assert!(<Unverified<BoundedUrl> as crate::bounded::MaxWireLen>::IS_FULLY_BOUNDED);
        }

        let raw = BoundedString::<64>::try_new("https://example.test/path").unwrap();
        let wrapped = Unverified::new(raw.clone());

        let mut raw_bytes = Vec::new();
        let mut wrapped_bytes = Vec::new();
        ipc::codec::encode(&raw, &mut ipc::codec::NoRegions, &mut raw_bytes).unwrap();
        ipc::codec::encode(&wrapped, &mut ipc::codec::NoRegions, &mut wrapped_bytes).unwrap();
        assert_eq!(raw_bytes, wrapped_bytes);

        let decoded: Unverified<BoundedString<64>> =
            ipc::codec::decode(&raw_bytes, &mut ipc::codec::NoRegions).unwrap();
        assert_eq!(decoded.verify_ref(|s| s.as_str().to_owned()), raw.as_str());
        assert_eq!(decoded.verify_with(|s| s.into_inner()), raw.into_inner());
    }
}
