//! Compile-time wire-length bounds (`MaxWireLen`) and bounded containers for
//! cross-process IPC messages.
//!
//! Every cross-process message in `protocol` is serialized by `ipc::codec`
//! using `postcard`, wrapping large byte runs (`BigBuffer`, `RelayBuffer`,
//! `SharedBuffer`) in an `enum BigBuffer { Inline(bytes), Region(u32, u32) }`
//! and encoding `ipc::data_pipe::Consumer` / `ipc::ReadOnlyFile` as `u32` IDs.
//! Because shared-memory regions may be exhausted (or a value may be below the
//! region threshold), the worst-case wire length is the length written under
//! `ipc::codec::NoRegions` where every byte run is serialized inline.
//!
//! Two tracks enforce message size bounds at compile time:
//! - **Track 1 (independent per-field bounds)**: [`BoundedString`],
//!   [`BoundedVec`], [`BoundedBigBuffer`], [`BoundedSharedBuffer`] and
//!   [`BoundedRelayBuffer`].
//! - **Track 2 (joint-budget or recursive values)**: [`BoundedWire`] (pre-encoded
//!   wire payload bounded as a whole, e.g. recursive JSON/WebDriver values) or
//!   an audited manual `impl MaxWireLen` backed by a worst-case unit test for
//!   values sent every frame whose lists' limits are the receiver's check's,
//!   counted together (e.g. `CompositorFrame`'s quads, whichever pass).

use std::fmt;
use std::marker::PhantomData;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::num::{NonZeroU32, NonZeroU64, NonZeroUsize};
use std::ops::Deref;
use std::time::Duration;

use bytes::Bytes;
use serde::de::{self, DeserializeOwned, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{BigBuffer, RelayBuffer, SharedBuffer};

/// Worst-case wire length of `Routed<M>`'s envelope (`Option<LocalFrameToken>`
/// = 1-byte discriminant + 16-byte token). `ToSink`'s `FrameSinkId` (10 bytes)
/// is strictly smaller, so reserving this envelope covers both channel wrappers.
pub const ROUTED_ENVELOPE_MAX_LEN: usize = 1 + 16;

/// Maximum wire length allowed for a root cross-process message payload before
/// wrapping in `Routed<M>` or `ToSink`, guaranteeing the framed message fits
/// within `ipc::core::frame::MAX_PAYLOAD_LEN` (128 MiB).
pub const MAX_MESSAGE_WIRE_LEN: usize =
    (ipc::core::frame::MAX_PAYLOAD_LEN as usize).saturating_sub(ROUTED_ENVELOPE_MAX_LEN);

const _: () = assert!(
    MAX_MESSAGE_WIRE_LEN.saturating_add(ROUTED_ENVELOPE_MAX_LEN)
        == ipc::core::frame::MAX_PAYLOAD_LEN as usize
);

/// Maximum number of elements pre-allocated from an untrusted wire size hint
/// when deserializing a [`BoundedVec`] or byte sequence.
const DESERIALIZE_PREALLOC_CAP: usize = 1024;

/// Maximum LEB128 varint byte length for an unsigned integer `<= max_value`.
pub const fn varint_max_len(max_value: usize) -> usize {
    if max_value == 0 {
        return 1;
    }
    let bits = usize::BITS.saturating_sub(max_value.leading_zeros());
    bits.div_ceil(7) as usize
}

/// Compile-time addition that fails compilation on overflow so a huge bound
/// can never wrap around `MAX_MESSAGE_WIRE_LEN`.
#[expect(
    clippy::panic,
    reason = "const evaluation panic intentionally aborts compilation on size overflow"
)]
pub const fn checked_add(a: usize, b: usize) -> usize {
    match a.checked_add(b) {
        Some(sum) => sum,
        None => panic!("MaxWireLen arithmetic overflow in addition"),
    }
}

/// Compile-time multiplication that fails compilation on overflow.
#[expect(
    clippy::panic,
    reason = "const evaluation panic intentionally aborts compilation on size overflow"
)]
pub const fn checked_mul(a: usize, b: usize) -> usize {
    match a.checked_mul(b) {
        Some(product) => product,
        None => panic!("MaxWireLen arithmetic overflow in multiplication"),
    }
}

/// Compile-time maximum of two wire lengths.
pub const fn const_max(a: usize, b: usize) -> usize {
    if a > b { a } else { b }
}

/// Compile-time upper bound on the bytes `ipc::codec::encode` can write for a
/// value of `Self` in the worst case (`ipc::codec::NoRegions`).
///
/// Unbounded standard containers (`String`, `Vec<T>`, `BigBuffer`, `RelayBuffer`)
/// intentionally do **not** implement this trait so new message fields must use
/// a bounded type or joint-budget wrapper.
///
/// # Compile-time guarantees
///
/// A bare `String` field is rejected:
///
/// ```compile_fail,E0277
/// use protocol::MaxWireLen;
///
/// #[derive(MaxWireLen)]
/// struct BadString {
///     name: String,
/// }
/// ```
///
/// A bare `Vec<T>` field is rejected:
///
/// ```compile_fail,E0277
/// use protocol::MaxWireLen;
///
/// #[derive(MaxWireLen)]
/// struct BadVec {
///     ids: Vec<u32>,
/// }
/// ```
///
/// A variant whose combined worst-case fields exceed `MAX_MESSAGE_WIRE_LEN`
/// is rejected when `#[wire_len(check_message_limit)]` is set:
///
/// ```compile_fail,E0080
/// use protocol::{BoundedBigBuffer, BoundedString, MaxWireLen};
///
/// #[derive(MaxWireLen)]
/// #[wire_len(check_message_limit)]
/// enum TooBig {
///     Pair {
///         a: BoundedBigBuffer<{ 64 << 20 }>,
///         b: BoundedBigBuffer<{ 64 << 20 }>,
///         extra: BoundedString<256>,
///     },
/// }
/// ```
///
/// Embedding a `legacy_unbounded` struct inside a new field without marking it
/// fails the transitive `IS_FULLY_BOUNDED` check:
///
/// ```compile_fail,E0080
/// use protocol::MaxWireLen;
///
/// #[derive(MaxWireLen)]
/// struct LegacyInner {
///     #[wire_len(legacy_unbounded)]
///     raw: String,
/// }
///
/// #[derive(MaxWireLen)]
/// struct SneakyOuter {
///     inner: LegacyInner,
/// }
/// ```
///
/// `#[serde(skip)]` fields are rejected on cross-process messages:
///
/// ```compile_fail
/// use protocol::MaxWireLen;
///
/// #[derive(MaxWireLen)]
/// struct SkippedField {
///     #[serde(skip)]
///     local: u32,
/// }
/// ```
///
/// Overflowing size arithmetic fails at compile time instead of wrapping:
///
/// ```compile_fail,E0080
/// use protocol::{BoundedBigBuffer, BoundedVec, MaxWireLen};
///
/// #[derive(MaxWireLen)]
/// #[wire_len(check_message_limit)]
/// struct Overflow {
///     huge: BoundedVec<BoundedBigBuffer<{ 64 << 20 }>, { usize::MAX }>,
/// }
/// ```
pub trait MaxWireLen {
    /// Worst-case wire byte length when serialized through `ipc::codec::encode`
    /// with `NoRegions`.
    const MAX_WIRE_LEN: usize;

    /// `true` unless this type (or one of its fields) still carries a temporary
    /// `#[wire_len(legacy_unbounded)]` exemption.
    const IS_FULLY_BOUNDED: bool = true;
}

macro_rules! impl_fixed_wire_len {
    ($($ty:ty => $bytes:expr),* $(,)?) => {
        $(
            impl MaxWireLen for $ty {
                const MAX_WIRE_LEN: usize = $bytes;
            }
        )*
    };
}

impl_fixed_wire_len! {
    () => 0,
    bool => 1,
    u8 => 1,
    i8 => 1,
    u16 => 3,
    i16 => 3,
    u32 => 5,
    i32 => 5,
    u64 => 10,
    i64 => 10,
    u128 => 19,
    i128 => 19,
    usize => varint_max_len(usize::MAX),
    isize => varint_max_len(usize::MAX),
    NonZeroU32 => 5,
    NonZeroU64 => 10,
    NonZeroUsize => varint_max_len(usize::MAX),
    f32 => 4,
    f64 => 8,
    // Postcard encodes `char` as a UTF-8 string: 1-byte length (1..=4) + <= 4 bytes.
    char => 5,
    // `std::time::Duration` serializes as `{ secs: u64 (10), nanos: u32 (5) }`.
    Duration => 15,
    // Non-human-readable serde encodings of std IP/socket address types.
    Ipv4Addr => 4,
    Ipv6Addr => 16,
    IpAddr => 1 + 16,
    SocketAddr => 1 + 16 + 3,
    // Workspace external fixed-size types (verified against `ipc::codec::encode` in tests).
    gfx::Color => 4,
    gfx::PointF => 8,
    gfx::HanLanguage => 1,
    gfx::PredefinedColorSpace => 1,
    gfx::VideoRotation => 1,
    gfx::Vector2dF => 8,
    gfx::Size => 10,
    gfx::Rect => 20,
    gfx::SizeF => 8,
    gfx::RectF => 16,
    gfx::RRectF => 16 + 4 * 8,
    gfx::Transform => 16 * 8,
    gfx::ScrollAlignment => 1,
    gfx::ScrollBehaviorOption => 1,
    gfx::ScrollIntoViewParams => 4,
    site::PermissionName => 1,
    site::PermissionState => 1,
    site::ReferrerPolicy => 1,
    site::mixed_content::InsecureRequestPolicy => 1,
    site::sandbox::SandboxFlags => 5,
    ipc::TimeTicks => 15,
    ipc::data_pipe::Consumer => 5,
    ipc::file::ReadOnlyFile => 5,
    // Which of the message's handles it is: a `u32`, a varint.
    ipc::platform_handle::PlatformHandle => 5,
    // Its number (a `u32`) and its length (a `u64`), varints.
    ipc::getter::Getter => 5 + 10,
    // In a region, always: which of the two ways a buffer goes (one
    // byte), the region's number and the bytes' length (`u32`s, varints).
    ipc::shared_buffer::RegionBuffer => 1 + 5 + 5,
}

/// Which of the message's handles it is, and how many: `u32`s, varints.
impl<P: ipc::endpoint::Platform> MaxWireLen for ipc::channel_end::ChannelEnd<P> {
    const MAX_WIRE_LEN: usize = 5 + 5;
}

/// As a `ChannelEnd`, then the channel's number (a `u32`, a varint) and
/// which of its two ends it is (one byte).
impl<P: ipc::endpoint::Platform> MaxWireLen for ipc::endpoint::DirectEnd<P> {
    const MAX_WIRE_LEN: usize = 5 + 5 + 5 + 1;
}

impl<T: MaxWireLen> MaxWireLen for Option<T> {
    const MAX_WIRE_LEN: usize = checked_add(1, T::MAX_WIRE_LEN);
    const IS_FULLY_BOUNDED: bool = T::IS_FULLY_BOUNDED;
}

impl<T: MaxWireLen, E: MaxWireLen> MaxWireLen for Result<T, E> {
    const MAX_WIRE_LEN: usize = checked_add(1, const_max(T::MAX_WIRE_LEN, E::MAX_WIRE_LEN));
    const IS_FULLY_BOUNDED: bool = T::IS_FULLY_BOUNDED && E::IS_FULLY_BOUNDED;
}

impl<T: MaxWireLen, const N: usize> MaxWireLen for [T; N] {
    const MAX_WIRE_LEN: usize = checked_mul(N, T::MAX_WIRE_LEN);
    const IS_FULLY_BOUNDED: bool = T::IS_FULLY_BOUNDED;
}

impl<T: MaxWireLen> MaxWireLen for Box<T> {
    const MAX_WIRE_LEN: usize = T::MAX_WIRE_LEN;
    const IS_FULLY_BOUNDED: bool = T::IS_FULLY_BOUNDED;
}

impl<A: MaxWireLen, B: MaxWireLen> MaxWireLen for (A, B) {
    const MAX_WIRE_LEN: usize = checked_add(A::MAX_WIRE_LEN, B::MAX_WIRE_LEN);
    const IS_FULLY_BOUNDED: bool = A::IS_FULLY_BOUNDED && B::IS_FULLY_BOUNDED;
}

impl<A: MaxWireLen, B: MaxWireLen, C: MaxWireLen> MaxWireLen for (A, B, C) {
    const MAX_WIRE_LEN: usize = checked_add(
        checked_add(A::MAX_WIRE_LEN, B::MAX_WIRE_LEN),
        C::MAX_WIRE_LEN,
    );
    const IS_FULLY_BOUNDED: bool =
        A::IS_FULLY_BOUNDED && B::IS_FULLY_BOUNDED && C::IS_FULLY_BOUNDED;
}

/// Value rejected because its length exceeds the container's compile-time bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooLong {
    pub len: usize,
    pub max: usize,
}

impl fmt::Display for TooLong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "value length {} exceeds maximum allowed {}",
            self.len, self.max
        )
    }
}

impl std::error::Error for TooLong {}

/// UTF-8 string whose byte length is at most `MAX_BYTES` on both construction
/// and deserialization. Never silently truncates.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct BoundedString<const MAX_BYTES: usize>(String);

impl<const MAX_BYTES: usize> BoundedString<MAX_BYTES> {
    /// Empty bounded string.
    pub const fn new() -> Self {
        Self(String::new())
    }

    /// Constructs a bounded string if `s.len() <= MAX_BYTES`.
    pub fn try_new(s: impl Into<String>) -> Result<Self, TooLong> {
        let s = s.into();
        if s.len() > MAX_BYTES {
            return Err(TooLong {
                len: s.len(),
                max: MAX_BYTES,
            });
        }
        Ok(Self(s))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_inner(self) -> String {
        self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

impl<const MAX_BYTES: usize> Deref for BoundedString<MAX_BYTES> {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl<const MAX_BYTES: usize> AsRef<str> for BoundedString<MAX_BYTES> {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl<const MAX_BYTES: usize> std::borrow::Borrow<str> for BoundedString<MAX_BYTES> {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl<const MAX_BYTES: usize> From<BoundedString<MAX_BYTES>> for String {
    fn from(value: BoundedString<MAX_BYTES>) -> Self {
        value.0
    }
}

impl<const MAX_BYTES: usize> fmt::Display for BoundedString<MAX_BYTES> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<const MAX_BYTES: usize> PartialEq<str> for BoundedString<MAX_BYTES> {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl<const MAX_BYTES: usize> PartialEq<&str> for BoundedString<MAX_BYTES> {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl<const MAX_BYTES: usize> PartialEq<String> for BoundedString<MAX_BYTES> {
    fn eq(&self, other: &String) -> bool {
        self.0 == *other
    }
}

impl<'de, const MAX_BYTES: usize> Deserialize<'de> for BoundedString<MAX_BYTES> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BoundedStrVisitor<const MAX_BYTES: usize>;

        impl<const MAX_BYTES: usize> Visitor<'_> for BoundedStrVisitor<MAX_BYTES> {
            type Value = BoundedString<MAX_BYTES>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "a UTF-8 string of at most {MAX_BYTES} bytes")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                if v.len() > MAX_BYTES {
                    return Err(E::custom(TooLong {
                        len: v.len(),
                        max: MAX_BYTES,
                    }));
                }
                Ok(BoundedString(v.to_owned()))
            }

            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                BoundedString::try_new(v).map_err(E::custom)
            }
        }

        deserializer.deserialize_str(BoundedStrVisitor::<MAX_BYTES>)
    }
}

impl<const MAX_BYTES: usize> MaxWireLen for BoundedString<MAX_BYTES> {
    const MAX_WIRE_LEN: usize = checked_add(varint_max_len(MAX_BYTES), MAX_BYTES);
}

/// Maximum UTF-8 byte length of a URL crossing the process boundary
/// (Chromium's `url::kMaxURLChars`, 2 MiB).
pub const MAX_URL_BYTES: usize = 2 << 20;

/// Sentinel reported to the browser when a same-document URL update exceeds
/// [`MAX_URL_BYTES`] (Chromium's `content::kBlockedURL`). The browser keeps
/// the frame's existing URL without ending the renderer.
pub const BLOCKED_URL: &str = "about:blank#blocked";

/// Cross-process URL string capped at [`MAX_URL_BYTES`] UTF-8 bytes.
pub type BoundedUrl = BoundedString<MAX_URL_BYTES>;

/// Maximum number of failed subresource URLs reported in `DidFinishLoad`
/// (diagnostic logs and tests).
pub const MAX_FAILED_SUBRESOURCES: usize = 64;

/// Maximum UTF-8 byte length of one failed subresource URL reported in
/// `DidFinishLoad`.
pub const MAX_FAILED_SUBRESOURCE_URL_BYTES: usize = 4096;

/// Bounded list of failed subresource URLs reported in `DidFinishLoad`.
pub type FailedSubresourceList =
    BoundedVec<BoundedString<MAX_FAILED_SUBRESOURCE_URL_BYTES>, MAX_FAILED_SUBRESOURCES>;

/// Maximum number of session history entries retained per tab (Chromium's
/// `content::kMaxSessionHistoryEntries`).
pub const MAX_SESSION_HISTORY_ENTRIES: usize = 50;

/// Maximum serialized byte size of a single `history.state` value (16 MiB,
/// matching Firefox's `browser.history.maxStateObjectSize`).
pub const MAX_HISTORY_STATE_BYTES: usize = 16 << 20;

/// Maximum number of serialized `Blob` / `File` side-table entries carried by
/// a single `history.state` value.
pub const MAX_HISTORY_STATE_BLOBS: usize = 1_024;

/// Cross-process serialized `history.state` payload capped at
/// [`MAX_HISTORY_STATE_BYTES`].
pub type BoundedHistoryState = BoundedBigBuffer<MAX_HISTORY_STATE_BYTES>;

/// Cross-process `history.state` blob side table capped at
/// [`MAX_HISTORY_STATE_BLOBS`] entries.
pub type BoundedHistoryBlobs = BoundedVec<crate::blob::SerializedBlob, MAX_HISTORY_STATE_BLOBS>;

/// Maximum UTF-16 code-unit length of a tab title sent over IPC (Chromium's
/// `content::kMaxTitleChars`).
pub const MAX_TITLE_UTF16_UNITS: usize = 4096;

/// Worst-case UTF-8 byte length of a string with at most
/// [`MAX_TITLE_UTF16_UNITS`] UTF-16 code units (at most 3 UTF-8 bytes per
/// UTF-16 code unit).
pub const MAX_TITLE_UTF8_BYTES: usize = checked_mul(MAX_TITLE_UTF16_UNITS, 3);

/// Cross-process document title string capped at [`MAX_TITLE_UTF8_BYTES`]
/// UTF-8 bytes; the browser additionally verifies [`MAX_TITLE_UTF16_UNITS`]
/// UTF-16 code units.
pub type BoundedTitle = BoundedString<MAX_TITLE_UTF8_BYTES>;

/// Maximum UTF-8 byte length of a browsing context target name (`window.name` /
/// `<iframe name>`) crossing the process boundary (64 KiB).
pub const MAX_FRAME_NAME_BYTES: usize = 64 * 1024;

/// Cross-process browsing context target name capped at
/// [`MAX_FRAME_NAME_BYTES`] UTF-8 bytes.
pub type BoundedFrameName = BoundedString<MAX_FRAME_NAME_BYTES>;

/// Maximum UTF-16 code-unit length of a JavaScript dialog's message, of
/// `prompt()`'s default and of what the user entered in it (Blink's
/// `kMaxMessageLength`, which Chromium has of the message alone).
pub const MAX_DIALOG_TEXT_UTF16_UNITS: usize = 10 * 1024;

/// Worst-case UTF-8 byte length of a string with at most
/// [`MAX_DIALOG_TEXT_UTF16_UNITS`] UTF-16 code units.
const MAX_DIALOG_TEXT_UTF8_BYTES: usize = checked_mul(MAX_DIALOG_TEXT_UTF16_UNITS, 3);

/// Cross-process string of a JavaScript dialog's, capped at the UTF-8 bytes
/// [`MAX_DIALOG_TEXT_UTF16_UNITS`] UTF-16 code units may take.
pub type BoundedDialogText = BoundedString<MAX_DIALOG_TEXT_UTF8_BYTES>;

/// Maximum UTF-8 byte length of an `<iframe srcdoc>` payload crossing the
/// process boundary (16 MiB).
pub const MAX_SRCDOC_BYTES: usize = 16 << 20;

/// Cross-process `<iframe srcdoc>` markup payload capped at
/// [`MAX_SRCDOC_BYTES`] bytes (carried via shared memory above the codec's
/// region threshold).
pub type BoundedSrcdoc = BoundedBigBuffer<MAX_SRCDOC_BYTES>;

/// Worst-case UTF-8 byte length of a single Web Storage key or value that fits
/// within `PER_STORAGE_AREA_QUOTA + PER_STORAGE_AREA_OVER_QUOTA_ALLOWANCE`
/// (each UTF-16 code unit counts as 2 bytes against quota and encodes to at
/// most 3 UTF-8 bytes).
pub const MAX_STORAGE_ENTRY_UTF8_BYTES: usize = checked_mul(
    checked_add(
        crate::renderer::PER_STORAGE_AREA_QUOTA,
        crate::renderer::PER_STORAGE_AREA_OVER_QUOTA_ALLOWANCE,
    )
    .div_ceil(2),
    3,
);

const _: () = assert!(MAX_STORAGE_ENTRY_UTF8_BYTES == 15_882_240);

/// Cross-process Web Storage key or value string capped at
/// [`MAX_STORAGE_ENTRY_UTF8_BYTES`] UTF-8 bytes.
pub type BoundedStorageString = BoundedString<MAX_STORAGE_ENTRY_UTF8_BYTES>;

/// Packs a browsing context target name (`window.name` / `<iframe name>`) for
/// IPC: names within [`MAX_FRAME_NAME_BYTES`] are sent verbatim; oversized
/// names are replaced with `""` so distinct long names never collide on a
/// truncated prefix.
pub fn bounded_frame_name(name: &str) -> BoundedFrameName {
    BoundedFrameName::try_new(name).unwrap_or_default()
}

/// Packs a JavaScript dialog's string for IPC: what is past
/// [`MAX_DIALOG_TEXT_UTF16_UNITS`] is cut off, as Blink does a message
/// (`TrimMessageIfNeeded`): a page doesn't notice, and no one reads that far.
pub fn bounded_dialog_text(text: &str) -> BoundedDialogText {
    BoundedDialogText::try_new(truncate_utf16_units(text, MAX_DIALOG_TEXT_UTF16_UNITS))
        .unwrap_or_default()
}

/// Returns [`BLOCKED_URL`] as a [`BoundedUrl`].
pub fn blocked_url() -> BoundedUrl {
    const _: () = assert!(BLOCKED_URL.len() <= MAX_URL_BYTES);
    BoundedUrl::try_new(BLOCKED_URL).unwrap_or_else(|_| BoundedUrl::new())
}

/// Packs a same-document URL update for IPC: URLs within [`MAX_URL_BYTES`] are
/// sent verbatim; oversized URLs are replaced with [`BLOCKED_URL`] so the
/// browser preserves the frame's existing URL without killing the renderer.
pub fn bounded_same_document_url(url: &str) -> BoundedUrl {
    BoundedUrl::try_new(url).unwrap_or_else(|_| blocked_url())
}

/// Truncates `s` to at most `max_bytes` UTF-8 bytes without splitting a
/// Unicode scalar value.
pub fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let end = s.floor_char_boundary(max_bytes);
    s.get(..end).unwrap_or("")
}

/// Truncates `s` to at most `max_units` UTF-16 code units without splitting a
/// Unicode scalar value (matching Chromium's UTF-16 display/title limits).
pub fn truncate_utf16_units(s: &str, max_units: usize) -> &str {
    let mut units = 0usize;
    for (byte_index, ch) in s.char_indices() {
        let next = units.saturating_add(ch.len_utf16());
        if next > max_units {
            return s.get(..byte_index).unwrap_or("");
        }
        units = next;
    }
    s
}

/// Returns whether `s` has at most `max_units` UTF-16 code units.
pub fn utf16_len_within(s: &str, max_units: usize) -> bool {
    let mut units = 0usize;
    for ch in s.chars() {
        units = units.saturating_add(ch.len_utf16());
        if units > max_units {
            return false;
        }
    }
    true
}

/// Packs diagnostic failed-subresource URLs into [`FailedSubresourceList`],
/// keeping at most [`MAX_FAILED_SUBRESOURCES`] entries and truncating each
/// entry to [`MAX_FAILED_SUBRESOURCE_URL_BYTES`].
pub fn bounded_failed_subresources<I, S>(urls: I) -> FailedSubresourceList
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = FailedSubresourceList::new();
    for url in urls.into_iter().take(MAX_FAILED_SUBRESOURCES) {
        let capped = truncate_utf8_bytes(url.as_ref(), MAX_FAILED_SUBRESOURCE_URL_BYTES);
        if let Ok(item) = BoundedString::try_new(capped)
            && out.try_push(item).is_err()
        {
            break;
        }
    }
    out
}

/// Vector whose element count is at most `MAX_LEN` on both construction and
/// deserialization. Never silently truncates, and caps pre-allocation from
/// untrusted wire length hints to [`DESERIALIZE_PREALLOC_CAP`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct BoundedVec<T, const MAX_LEN: usize>(Vec<T>);

impl<T, const MAX_LEN: usize> Default for BoundedVec<T, MAX_LEN> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, const MAX_LEN: usize> BoundedVec<T, MAX_LEN> {
    /// Empty bounded vector.
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    /// Constructs a bounded vector if `v.len() <= MAX_LEN`.
    pub fn try_new(v: Vec<T>) -> Result<Self, TooLong> {
        if v.len() > MAX_LEN {
            return Err(TooLong {
                len: v.len(),
                max: MAX_LEN,
            });
        }
        Ok(Self(v))
    }

    /// Appends `value` if doing so stays within `MAX_LEN`.
    pub fn try_push(&mut self, value: T) -> Result<(), TooLong> {
        if self.0.len() >= MAX_LEN {
            return Err(TooLong {
                len: self.0.len().saturating_add(1),
                max: MAX_LEN,
            });
        }
        self.0.push(value);
        Ok(())
    }

    pub fn as_slice(&self) -> &[T] {
        &self.0
    }

    pub fn into_inner(self) -> Vec<T> {
        self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

impl<T, const MAX_LEN: usize> Deref for BoundedVec<T, MAX_LEN> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.0
    }
}

impl<T, const MAX_LEN: usize> AsRef<[T]> for BoundedVec<T, MAX_LEN> {
    fn as_ref(&self) -> &[T] {
        &self.0
    }
}

impl<T, const MAX_LEN: usize> IntoIterator for BoundedVec<T, MAX_LEN> {
    type Item = T;
    type IntoIter = std::vec::IntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a, T, const MAX_LEN: usize> IntoIterator for &'a BoundedVec<T, MAX_LEN> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl<'de, T: Deserialize<'de>, const MAX_LEN: usize> Deserialize<'de> for BoundedVec<T, MAX_LEN> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BoundedVecVisitor<T, const MAX_LEN: usize>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>, const MAX_LEN: usize> Visitor<'de>
            for BoundedVecVisitor<T, MAX_LEN>
        {
            type Value = BoundedVec<T, MAX_LEN>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "a sequence of at most {MAX_LEN} elements")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                // Never allocate up to an untrusted wire hint.
                let cap = seq
                    .size_hint()
                    .unwrap_or(0)
                    .min(MAX_LEN)
                    .min(DESERIALIZE_PREALLOC_CAP);
                let mut out = Vec::with_capacity(cap);
                while let Some(elem) = seq.next_element::<T>()? {
                    if out.len() >= MAX_LEN {
                        return Err(de::Error::custom(TooLong {
                            len: out.len().saturating_add(1),
                            max: MAX_LEN,
                        }));
                    }
                    out.push(elem);
                }
                Ok(BoundedVec(out))
            }
        }

        deserializer.deserialize_seq(BoundedVecVisitor(PhantomData))
    }
}

impl<T: MaxWireLen, const MAX_LEN: usize> MaxWireLen for BoundedVec<T, MAX_LEN> {
    const MAX_WIRE_LEN: usize = checked_add(
        varint_max_len(MAX_LEN),
        checked_mul(MAX_LEN, T::MAX_WIRE_LEN),
    );
    const IS_FULLY_BOUNDED: bool = T::IS_FULLY_BOUNDED;
}

/// Worst-case wire length of a byte run wrapped by `ipc::codec`'s
/// `enum BigBuffer { Inline(bytes), Region(u32, u32) }`.
const fn codec_bytes_max_wire_len(max_bytes: usize) -> usize {
    // Region variant: 1-byte tag + 5-byte region number + 5-byte length = 11.
    // Inline variant: 1-byte tag + varint(max_bytes) + max_bytes.
    const_max(
        1 + 5 + 5,
        checked_add(1, checked_add(varint_max_len(max_bytes), max_bytes)),
    )
}

/// [`BigBuffer`] whose byte length is at most `MAX_BYTES` on both construction
/// and deserialization. Preserves shared-memory placement in `ipc::codec`.
#[derive(Clone, Default, PartialEq, Eq, Hash)]
pub struct BoundedBigBuffer<const MAX_BYTES: usize>(BigBuffer);

impl<const MAX_BYTES: usize> BoundedBigBuffer<MAX_BYTES> {
    pub const fn new() -> Self {
        Self(BigBuffer::new())
    }

    pub fn try_new(bytes: impl Into<BigBuffer>) -> Result<Self, TooLong> {
        let buffer = bytes.into();
        if buffer.len() > MAX_BYTES {
            return Err(TooLong {
                len: buffer.len(),
                max: MAX_BYTES,
            });
        }
        Ok(Self(buffer))
    }

    pub fn try_copy_from_slice(bytes: &[u8]) -> Result<Self, TooLong> {
        if bytes.len() > MAX_BYTES {
            return Err(TooLong {
                len: bytes.len(),
                max: MAX_BYTES,
            });
        }
        Ok(Self(BigBuffer::copy_from_slice(bytes)))
    }

    pub fn as_big_buffer(&self) -> &BigBuffer {
        &self.0
    }

    pub fn into_big_buffer(self) -> BigBuffer {
        self.0
    }

    pub fn as_bytes(&self) -> &Bytes {
        self.0.as_bytes()
    }

    pub fn into_bytes(self) -> Bytes {
        self.0.into_bytes()
    }
}

impl<const MAX_BYTES: usize> Deref for BoundedBigBuffer<MAX_BYTES> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl<const MAX_BYTES: usize> AsRef<[u8]> for BoundedBigBuffer<MAX_BYTES> {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl<const MAX_BYTES: usize> fmt::Debug for BoundedBigBuffer<MAX_BYTES> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BoundedBigBuffer({}/{} bytes)", self.0.len(), MAX_BYTES)
    }
}

impl<const MAX_BYTES: usize> Serialize for BoundedBigBuffer<MAX_BYTES> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de, const MAX_BYTES: usize> Deserialize<'de> for BoundedBigBuffer<MAX_BYTES> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BoundedBytesVisitor<const MAX_BYTES: usize>;

        impl<'de, const MAX_BYTES: usize> Visitor<'de> for BoundedBytesVisitor<MAX_BYTES> {
            type Value = BoundedBigBuffer<MAX_BYTES>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "at most {MAX_BYTES} bytes")
            }

            fn visit_bytes<E: de::Error>(self, bytes: &[u8]) -> Result<Self::Value, E> {
                BoundedBigBuffer::try_copy_from_slice(bytes).map_err(E::custom)
            }

            fn visit_byte_buf<E: de::Error>(self, bytes: Vec<u8>) -> Result<Self::Value, E> {
                BoundedBigBuffer::try_new(bytes).map_err(E::custom)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let cap = seq
                    .size_hint()
                    .unwrap_or(0)
                    .min(MAX_BYTES)
                    .min(DESERIALIZE_PREALLOC_CAP);
                let mut bytes = Vec::with_capacity(cap);
                while let Some(byte) = seq.next_element::<u8>()? {
                    if bytes.len() >= MAX_BYTES {
                        return Err(de::Error::custom(TooLong {
                            len: bytes.len().saturating_add(1),
                            max: MAX_BYTES,
                        }));
                    }
                    bytes.push(byte);
                }
                Ok(BoundedBigBuffer(BigBuffer::from(bytes)))
            }
        }

        deserializer.deserialize_byte_buf(BoundedBytesVisitor::<MAX_BYTES>)
    }
}

impl<const MAX_BYTES: usize> MaxWireLen for BoundedBigBuffer<MAX_BYTES> {
    const MAX_WIRE_LEN: usize = codec_bytes_max_wire_len(MAX_BYTES);
}

/// [`SharedBuffer`] whose byte length is at most `MAX_BYTES` on both
/// construction and deserialization: in a region of the channel's when one
/// is free (a region a peer wrote, sent on again, is copied into one of
/// this channel's), in the message otherwise.
#[derive(Clone)]
pub struct BoundedSharedBuffer<const MAX_BYTES: usize>(SharedBuffer);

impl<const MAX_BYTES: usize> BoundedSharedBuffer<MAX_BYTES> {
    pub fn try_new(buffer: impl Into<SharedBuffer>) -> Result<Self, TooLong> {
        let buffer = buffer.into();
        if buffer.len() > MAX_BYTES {
            return Err(TooLong {
                len: buffer.len(),
                max: MAX_BYTES,
            });
        }
        Ok(Self(buffer))
    }

    pub fn as_buffer(&self) -> &SharedBuffer {
        &self.0
    }

    pub fn into_buffer(self) -> SharedBuffer {
        self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<const MAX_BYTES: usize> fmt::Debug for BoundedSharedBuffer<MAX_BYTES> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "BoundedSharedBuffer({}/{} bytes)",
            self.0.len(),
            MAX_BYTES
        )
    }
}

impl<const MAX_BYTES: usize> Serialize for BoundedSharedBuffer<MAX_BYTES> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de, const MAX_BYTES: usize> Deserialize<'de> for BoundedSharedBuffer<MAX_BYTES> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let buffer = SharedBuffer::deserialize(deserializer)?;
        if buffer.len() > MAX_BYTES {
            return Err(de::Error::custom(TooLong {
                len: buffer.len(),
                max: MAX_BYTES,
            }));
        }
        Ok(Self(buffer))
    }
}

impl<const MAX_BYTES: usize> MaxWireLen for BoundedSharedBuffer<MAX_BYTES> {
    const MAX_WIRE_LEN: usize = codec_bytes_max_wire_len(MAX_BYTES);
}

/// [`RelayBuffer`] whose byte length is at most `MAX_BYTES` on both construction
/// and deserialization. Preserves zero-copy lane relay across renderers.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct BoundedRelayBuffer<const MAX_BYTES: usize>(RelayBuffer);

impl<const MAX_BYTES: usize> BoundedRelayBuffer<MAX_BYTES> {
    pub fn try_new(buffer: RelayBuffer) -> Result<Self, TooLong> {
        if buffer.len() > MAX_BYTES {
            return Err(TooLong {
                len: buffer.len(),
                max: MAX_BYTES,
            });
        }
        Ok(Self(buffer))
    }

    pub fn try_copy_from_slice(bytes: &[u8]) -> Result<Self, TooLong> {
        if bytes.len() > MAX_BYTES {
            return Err(TooLong {
                len: bytes.len(),
                max: MAX_BYTES,
            });
        }
        Ok(Self(RelayBuffer::copy_from_slice(bytes)))
    }

    pub fn as_relay_buffer(&self) -> &RelayBuffer {
        &self.0
    }

    pub fn into_relay_buffer(self) -> RelayBuffer {
        self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn to_vec(&self) -> Vec<u8> {
        self.0.to_vec()
    }
}

impl<const MAX_BYTES: usize> fmt::Debug for BoundedRelayBuffer<MAX_BYTES> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "BoundedRelayBuffer({}/{} bytes)",
            self.0.len(),
            MAX_BYTES
        )
    }
}

impl<const MAX_BYTES: usize> Serialize for BoundedRelayBuffer<MAX_BYTES> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de, const MAX_BYTES: usize> Deserialize<'de> for BoundedRelayBuffer<MAX_BYTES> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let buffer = RelayBuffer::deserialize(deserializer)?;
        Self::try_new(buffer).map_err(de::Error::custom)
    }
}

impl<const MAX_BYTES: usize> MaxWireLen for BoundedRelayBuffer<MAX_BYTES> {
    const MAX_WIRE_LEN: usize = codec_bytes_max_wire_len(MAX_BYTES);
}

/// Failure when encoding a value into a [`BoundedWire`] budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireBudgetError {
    /// Underlying `ipc::codec::encode` rejected the value.
    Encode(ipc::codec::EncodeError),
    /// Encoded payload exceeded `MAX_WIRE`.
    TooLong(TooLong),
}

impl fmt::Display for WireBudgetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Encode(err) => err.fmt(f),
            Self::TooLong(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for WireBudgetError {}

/// Track 2a joint-budget / recursive wrapper: holds a value pre-encoded with
/// `ipc::codec::encode(..., NoRegions)` inside a [`BoundedBigBuffer<MAX_WIRE>`].
///
/// Suitable for recursive or compound pure-data types (such as `WebDriverValue`
/// or joint-budget metadata) that cannot express a tight per-field compile-time
/// bound. Types that carry `SharedBuffer` / `Consumer` / `ReadOnlyFile` or must
/// avoid double serialization on hot paths use Track 2b (audited manual
/// `MaxWireLen` implementation) instead.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct BoundedWire<T, const MAX_WIRE: usize> {
    encoded: BoundedBigBuffer<MAX_WIRE>,
    _marker: PhantomData<fn() -> T>,
}

impl<T, const MAX_WIRE: usize> fmt::Debug for BoundedWire<T, MAX_WIRE> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "BoundedWire<{}>({}/{} bytes)",
            std::any::type_name::<T>(),
            self.encoded.len(),
            MAX_WIRE
        )
    }
}

impl<T: Serialize + DeserializeOwned, const MAX_WIRE: usize> BoundedWire<T, MAX_WIRE> {
    /// Serializes `value` and ensures its wire representation fits in
    /// `MAX_WIRE` bytes.
    pub fn try_encode(value: &T) -> Result<Self, WireBudgetError> {
        let mut out = Vec::new();
        ipc::codec::encode(value, &mut ipc::codec::NoRegions, &mut out)
            .map_err(WireBudgetError::Encode)?;
        let encoded = BoundedBigBuffer::try_new(out).map_err(WireBudgetError::TooLong)?;
        Ok(Self {
            encoded,
            _marker: PhantomData,
        })
    }

    /// Decodes the inner value (also enforcing `ipc::codec::MAX_DEPTH`).
    pub fn decode(&self) -> Result<T, ipc::core::frame::BadMessage> {
        ipc::codec::decode(&self.encoded, &mut ipc::codec::NoRegions)
    }

    /// Length in bytes of the pre-encoded payload.
    pub fn wire_len(&self) -> usize {
        self.encoded.len()
    }
}

impl<T, const MAX_WIRE: usize> Serialize for BoundedWire<T, MAX_WIRE> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.encoded.serialize(serializer)
    }
}

impl<'de, T, const MAX_WIRE: usize> Deserialize<'de> for BoundedWire<T, MAX_WIRE> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let encoded = BoundedBigBuffer::<MAX_WIRE>::deserialize(deserializer)?;
        Ok(Self {
            encoded,
            _marker: PhantomData,
        })
    }
}

impl<T, const MAX_WIRE: usize> MaxWireLen for BoundedWire<T, MAX_WIRE> {
    const MAX_WIRE_LEN: usize = BoundedBigBuffer::<MAX_WIRE>::MAX_WIRE_LEN;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded_len<T: Serialize>(value: &T) -> usize {
        let mut out = Vec::new();
        ipc::codec::encode(value, &mut ipc::codec::NoRegions, &mut out).expect("encode");
        out.len()
    }

    fn assert_tight_bound<T: Serialize + MaxWireLen>(name: &str, worst: &T) {
        let actual = encoded_len(worst);
        assert_eq!(
            actual,
            T::MAX_WIRE_LEN,
            "{name}: actual encoded length {actual} != declared MAX_WIRE_LEN {}",
            T::MAX_WIRE_LEN
        );
    }

    /// Destructuring checks ensure that if `gfx` adds a field to any of these
    /// structs, `protocol` fails to compile rather than silently using a stale
    /// `MaxWireLen` constant.
    #[test]
    fn external_struct_shapes_match_wire_bounds() {
        let gfx::Color { r, g, b, a } = gfx::Color::rgba(1, 2, 3, 4);
        let _ = (r, g, b, a);
        let gfx::PointF { x, y } = gfx::PointF::new(1.0, 2.0);
        let _ = (x, y);
        let gfx::Vector2dF { x, y } = gfx::Vector2dF::new(1.0, 2.0);
        let _ = (x, y);
        let gfx::Size { width, height } = gfx::Size::new(1, 2);
        let _ = (width, height);
        let gfx::Rect {
            x,
            y,
            width,
            height,
        } = gfx::Rect::new(1, 2, 3, 4);
        let _ = (x, y, width, height);
        let gfx::SizeF { width, height } = gfx::SizeF::new(1.0, 2.0);
        let _ = (width, height);
        let gfx::RectF {
            x,
            y,
            width,
            height,
        } = gfx::RectF::new(1.0, 2.0, 3.0, 4.0);
        let _ = (x, y, width, height);
        let gfx::RRectF { rect, radii } = gfx::RRectF::new(
            gfx::RectF::new(1.0, 2.0, 3.0, 4.0),
            [gfx::SizeF::new(1.0, 1.0); 4],
        );
        let _ = (rect, radii);
        let gfx::Transform(m) = gfx::Transform::IDENTITY;
        let _ = m;
        let gfx::ScrollIntoViewParams {
            block,
            inline,
            nearest_only,
            behavior,
        } = gfx::ScrollIntoViewParams {
            block: gfx::ScrollAlignment::Start,
            inline: gfx::ScrollAlignment::CenterIfNeeded,
            nearest_only: true,
            behavior: gfx::ScrollBehaviorOption::Smooth,
        };
        let _ = (block, inline, nearest_only, behavior);
    }

    #[test]
    fn primitive_and_external_wire_bounds_match_ipc_codec() {
        assert_tight_bound("()", &());
        assert_tight_bound("bool", &true);
        assert_tight_bound("u8", &u8::MAX);
        assert_tight_bound("i8", &i8::MIN);
        assert_tight_bound("u16", &u16::MAX);
        assert_tight_bound("i16", &i16::MIN);
        assert_tight_bound("u32", &u32::MAX);
        assert_tight_bound("i32", &i32::MIN);
        assert_tight_bound("u64", &u64::MAX);
        assert_tight_bound("i64", &i64::MIN);
        assert_tight_bound("u128", &u128::MAX);
        assert_tight_bound("i128", &i128::MIN);
        assert_tight_bound("usize", &usize::MAX);
        assert_tight_bound("isize", &isize::MIN);
        assert_tight_bound("NonZeroU32", &NonZeroU32::MAX);
        assert_tight_bound("NonZeroU64", &NonZeroU64::MAX);
        assert_tight_bound("NonZeroUsize", &NonZeroUsize::MAX);
        assert_tight_bound("f32", &f32::MAX);
        assert_tight_bound("f64", &f64::MAX);
        assert_tight_bound("char", &'\u{10FFFF}');
        assert_tight_bound("Duration", &Duration::MAX);
        assert_tight_bound("Ipv4Addr", &Ipv4Addr::BROADCAST);
        assert_tight_bound("Ipv6Addr", &Ipv6Addr::from([0xff; 16]));
        assert_tight_bound("IpAddr::V6", &IpAddr::V6(Ipv6Addr::from([0xff; 16])));
        assert_tight_bound(
            "SocketAddr::V6",
            &SocketAddr::new(IpAddr::V6(Ipv6Addr::from([0xff; 16])), u16::MAX),
        );
        assert!(
            encoded_len(&SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), u16::MAX))
                <= SocketAddr::MAX_WIRE_LEN
        );
        assert_tight_bound("Option<u64>", &Some(u64::MAX));
        assert_tight_bound("Result<u64, u32>", &Ok::<u64, u32>(u64::MAX));
        assert_tight_bound("[u8; 16]", &[0xffu8; 16]);
        assert_tight_bound("(u64, u32)", &(u64::MAX, u32::MAX));
        assert_tight_bound("(u64, u32, bool)", &(u64::MAX, u32::MAX, true));
        assert_tight_bound("gfx::Color", &gfx::Color::rgba(255, 255, 255, 255));
        assert_tight_bound("gfx::PointF", &gfx::PointF::new(1.0, 2.0));
        assert_tight_bound("gfx::Vector2dF", &gfx::Vector2dF::new(1.0, 2.0));
        assert_tight_bound("gfx::Size", &gfx::Size::new(u32::MAX, u32::MAX));
        assert_tight_bound(
            "gfx::Rect",
            &gfx::Rect::new(i32::MIN, i32::MIN, u32::MAX, u32::MAX),
        );
        assert_tight_bound("gfx::SizeF", &gfx::SizeF::new(1.0, 2.0));
        assert_tight_bound("gfx::RectF", &gfx::RectF::new(1.0, 2.0, 3.0, 4.0));
        assert_tight_bound(
            "gfx::RRectF",
            &gfx::RRectF::new(
                gfx::RectF::new(1.0, 2.0, 3.0, 4.0),
                [gfx::SizeF::new(1.0, 1.0); 4],
            ),
        );
        assert_tight_bound("gfx::Transform", &gfx::Transform([1.0; 16]));
        assert_tight_bound(
            "gfx::ScrollAlignment",
            &gfx::ScrollAlignment::CenterIfNeeded,
        );
        assert_tight_bound(
            "gfx::ScrollBehaviorOption",
            &gfx::ScrollBehaviorOption::Smooth,
        );
        assert_tight_bound(
            "gfx::ScrollIntoViewParams",
            &gfx::ScrollIntoViewParams {
                block: gfx::ScrollAlignment::CenterIfNeeded,
                inline: gfx::ScrollAlignment::CenterIfNeeded,
                nearest_only: true,
                behavior: gfx::ScrollBehaviorOption::Smooth,
            },
        );
        for name in site::PermissionName::ALL {
            assert_tight_bound("site::PermissionName", name);
        }
        assert_tight_bound("site::PermissionState", &site::PermissionState::Prompt);
        assert_tight_bound("site::ReferrerPolicy", &site::ReferrerPolicy::UnsafeUrl);
        assert_tight_bound(
            "site::mixed_content::InsecureRequestPolicy",
            &(site::mixed_content::InsecureRequestPolicy::BLOCK_ALL_MIXED_CONTENT
                | site::mixed_content::InsecureRequestPolicy::UPGRADE_INSECURE_REQUESTS),
        );
        assert!(
            encoded_len(&site::sandbox::SandboxFlags::ALL)
                <= site::sandbox::SandboxFlags::MAX_WIRE_LEN
        );
        assert!(encoded_len(&ipc::TimeTicks::now()) <= ipc::TimeTicks::MAX_WIRE_LEN);

        // Verify IPC handle/pipe encodings match their 5-byte varint upper bound.
        struct MaxIdPlace;
        impl ipc::codec::Place for MaxIdPlace {
            fn place(&mut self, _: &[u8]) -> Option<u32> {
                None
            }
            fn unplace(&mut self, _: u32) {}
            fn pipe(&mut self, _source: ipc::data_pipe::Consumer) -> Option<u32> {
                Some(u32::MAX)
            }
            fn file(&mut self, _file: std::fs::File) -> Option<u32> {
                Some(u32::MAX)
            }
            fn getter(&mut self, _bytes: bytes::Bytes) -> Option<u32> {
                Some(u32::MAX)
            }
            fn end(&mut self, _end: ipc::channel_end::Crossing) -> Option<(u32, u32)> {
                Some((u32::MAX, u32::MAX))
            }
            fn direct_end(
                &mut self,
                _end: ipc::channel_end::Crossing,
            ) -> Option<(u32, u32, u32, bool)> {
                Some((u32::MAX, u32::MAX, u32::MAX, true))
            }
        }
        let (_producer, consumer) = ipc::data_pipe::create(16);
        let mut pipe_wire = Vec::new();
        ipc::codec::encode(&consumer, &mut MaxIdPlace, &mut pipe_wire).unwrap();
        assert_eq!(pipe_wire.len(), ipc::data_pipe::Consumer::MAX_WIRE_LEN);

        let ro = ipc::file::ReadOnlyFile::open(&std::env::current_exe().unwrap()).unwrap();
        let mut file_wire = Vec::new();
        ipc::codec::encode(&ro, &mut MaxIdPlace, &mut file_wire).unwrap();
        assert_eq!(file_wire.len(), ipc::file::ReadOnlyFile::MAX_WIRE_LEN);

        // A channel's ends, of a host's to its peer and of one between two
        // peers: nothing is read, so nothing turns the channels.
        type Local = ipc::local::Local;
        let (_io, handle) = ipc::endpoint::IoLoop::<Local>::new().unwrap();
        let [writer, reader] = [(); 2].map(|()| ipc::local::Child::new(&handle, None));
        let (_, end) = writer.host().channel_to_peer().unwrap();
        let mut end_wire = Vec::new();
        ipc::codec::encode(&end, &mut MaxIdPlace, &mut end_wire).unwrap();
        assert_eq!(
            end_wire.len(),
            ipc::channel_end::ChannelEnd::<Local>::MAX_WIRE_LEN
        );
        let ends = writer
            .host()
            .direct_channel(reader.host(), crate::frame_sink_channel::REGIONS)
            .unwrap();
        for end in [ends.reader, ends.writer] {
            let mut end_wire = Vec::new();
            ipc::codec::encode(&end, &mut MaxIdPlace, &mut end_wire).unwrap();
            assert_eq!(
                end_wire.len(),
                ipc::endpoint::DirectEnd::<Local>::MAX_WIRE_LEN
            );
        }

        // A getter is its number and its length: the most a length of
        // its bytes here says is less than a `u64`'s 10 bytes.
        let getter = ipc::getter::Getter::new(bytes::Bytes::from(vec![0; 1 << 21]));
        let mut getter_wire = Vec::new();
        ipc::codec::encode(&getter, &mut MaxIdPlace, &mut getter_wire).unwrap();
        assert_eq!(getter_wire.len(), 5 + 4);
        assert!(getter_wire.len() <= ipc::getter::Getter::MAX_WIRE_LEN);

        // A buffer that crosses in a region is the region's number and the
        // length; nothing else of it is sent.
        struct Lends;
        impl ipc::codec::Place for Lends {
            fn place(&mut self, _: &[u8]) -> Option<u32> {
                None
            }
            fn unplace(&mut self, _: u32) {}
            fn lend(&mut self, _owner: usize, _number: u32) -> bool {
                true
            }
        }
        let tile = ipc::shared_buffer::RegionBuffer::from(ipc::local::writer(256 << 10).unwrap());
        let mut region_wire = Vec::new();
        ipc::codec::encode(&tile, &mut Lends, &mut region_wire).unwrap();
        // Region 0, of 256 KiB (a 3-byte varint).
        assert_eq!(region_wire, [1, 0, 0x80, 0x80, 0x10]);
        assert!(region_wire.len() <= ipc::shared_buffer::RegionBuffer::MAX_WIRE_LEN);
        let own = ipc::shared_buffer::RegionBuffer::from(bytes::Bytes::from_static(&[0; 4]));
        assert!(ipc::codec::encode(&own, &mut Lends, &mut Vec::new()).is_err());
    }

    #[test]
    fn varint_max_len_boundaries() {
        assert_eq!(varint_max_len(0), 1);
        assert_eq!(varint_max_len(127), 1);
        assert_eq!(varint_max_len(128), 2);
        assert_eq!(varint_max_len(16_383), 2);
        assert_eq!(varint_max_len(16_384), 3);
        assert_eq!(varint_max_len(u32::MAX as usize), 5);
        assert_eq!(varint_max_len(usize::MAX), 10);
    }

    #[test]
    fn bounded_string_enforces_limit_on_construct_and_decode() {
        let at_limit = BoundedString::<8>::try_new("abcdefgh").unwrap();
        assert_eq!(at_limit.as_str(), "abcdefgh");
        assert_tight_bound("BoundedString<8>", &at_limit);

        let err = BoundedString::<8>::try_new("abcdefghi").unwrap_err();
        assert_eq!(err, TooLong { len: 9, max: 8 });

        let mut wire = Vec::new();
        ipc::codec::encode(
            &"abcdefghi".to_owned(),
            &mut ipc::codec::NoRegions,
            &mut wire,
        )
        .unwrap();
        assert!(ipc::codec::decode::<BoundedString<8>>(&wire, &mut ipc::codec::NoRegions).is_err());

        let mut ok_wire = Vec::new();
        ipc::codec::encode(&at_limit, &mut ipc::codec::NoRegions, &mut ok_wire).unwrap();
        let decoded: BoundedString<8> =
            ipc::codec::decode(&ok_wire, &mut ipc::codec::NoRegions).unwrap();
        assert_eq!(decoded, at_limit);
    }

    #[test]
    fn bounded_vec_enforces_limit_on_construct_push_and_decode() {
        let mut v = BoundedVec::<u32, 3>::new();
        v.try_push(u32::MAX).unwrap();
        v.try_push(u32::MAX).unwrap();
        v.try_push(u32::MAX).unwrap();
        assert_eq!(v.try_push(1), Err(TooLong { len: 4, max: 3 }));
        assert_tight_bound("BoundedVec<u32, 3>", &v);
        assert_eq!(
            BoundedVec::<u32, 3>::try_new(vec![1, 2, 3])
                .unwrap()
                .as_slice(),
            &[1, 2, 3]
        );
        assert_eq!(
            BoundedVec::<u32, 3>::try_new(vec![1, 2, 3, 4]),
            Err(TooLong { len: 4, max: 3 })
        );

        let mut wire = Vec::new();
        ipc::codec::encode(&vec![1u32, 2, 3, 4], &mut ipc::codec::NoRegions, &mut wire).unwrap();
        assert!(
            ipc::codec::decode::<BoundedVec<u32, 3>>(&wire, &mut ipc::codec::NoRegions).is_err()
        );

        // Malicious huge varint length hint followed by EOF must reject cleanly
        // without trying to pre-allocate the claimed capacity.
        let mut malicious = Vec::new();
        ipc::codec::encode(
            &1_000_000_000usize,
            &mut ipc::codec::NoRegions,
            &mut malicious,
        )
        .unwrap();
        assert!(
            ipc::codec::decode::<BoundedVec<u64, { 1 << 30 }>>(
                &malicious,
                &mut ipc::codec::NoRegions
            )
            .is_err()
        );
    }

    #[test]
    fn bounded_shared_buffer_enforces_limits() {
        let at = BoundedSharedBuffer::<16>::try_new(bytes::Bytes::from(vec![9u8; 16])).unwrap();
        assert_tight_bound("BoundedSharedBuffer<16>", &at);
        assert_eq!(
            BoundedSharedBuffer::<16>::try_new(bytes::Bytes::from(vec![9u8; 17])).unwrap_err(),
            TooLong { len: 17, max: 16 }
        );
        let mut over_wire = Vec::new();
        ipc::codec::encode(
            &SharedBuffer::from(bytes::Bytes::from(vec![9u8; 17])),
            &mut ipc::codec::NoRegions,
            &mut over_wire,
        )
        .unwrap();
        assert!(
            ipc::codec::decode::<BoundedSharedBuffer<16>>(&over_wire, &mut ipc::codec::NoRegions)
                .is_err()
        );
        let mut at_wire = Vec::new();
        ipc::codec::encode(&at, &mut ipc::codec::NoRegions, &mut at_wire).unwrap();
        let read =
            ipc::codec::decode::<BoundedSharedBuffer<16>>(&at_wire, &mut ipc::codec::NoRegions)
                .unwrap();
        assert_eq!(read.len(), 16);
    }

    #[test]
    fn bounded_big_buffer_and_relay_buffer_enforce_limits() {
        let bb = BoundedBigBuffer::<16>::try_copy_from_slice(&[9u8; 16]).unwrap();
        assert_tight_bound("BoundedBigBuffer<16>", &bb);
        assert_eq!(
            BoundedBigBuffer::<16>::try_new(vec![9u8; 16])
                .unwrap()
                .len(),
            16
        );
        assert_eq!(
            BoundedBigBuffer::<16>::try_new(vec![9u8; 17]),
            Err(TooLong { len: 17, max: 16 })
        );
        assert_eq!(
            BoundedBigBuffer::<16>::try_copy_from_slice(&[9u8; 17]),
            Err(TooLong { len: 17, max: 16 })
        );

        let mut over_wire = Vec::new();
        ipc::codec::encode(
            &BigBuffer::from(vec![9u8; 17]),
            &mut ipc::codec::NoRegions,
            &mut over_wire,
        )
        .unwrap();
        assert!(
            ipc::codec::decode::<BoundedBigBuffer<16>>(&over_wire, &mut ipc::codec::NoRegions)
                .is_err()
        );

        // JSON sequence fallback also enforces exact and over-limit bounds.
        let json_at = serde_json::to_string(&BigBuffer::from(vec![1u8; 16])).unwrap();
        assert_eq!(
            serde_json::from_str::<BoundedBigBuffer<16>>(&json_at)
                .unwrap()
                .len(),
            16
        );
        let json_over = serde_json::to_string(&BigBuffer::from(vec![1u8; 17])).unwrap();
        assert!(serde_json::from_str::<BoundedBigBuffer<16>>(&json_over).is_err());

        let rb = BoundedRelayBuffer::<16>::try_copy_from_slice(&[5u8; 16]).unwrap();
        assert_eq!(rb.len(), 16);
        assert_eq!(rb.to_vec(), vec![5u8; 16]);
        assert!(encoded_len(&rb) <= BoundedRelayBuffer::<16>::MAX_WIRE_LEN);
        assert_eq!(
            BoundedRelayBuffer::<16>::try_copy_from_slice(&[5u8; 17]),
            Err(TooLong { len: 17, max: 16 })
        );

        let mut rb_over_wire = Vec::new();
        ipc::codec::encode(
            &RelayBuffer::copy_from_slice(&[5u8; 17]),
            &mut ipc::codec::NoRegions,
            &mut rb_over_wire,
        )
        .unwrap();
        assert!(
            ipc::codec::decode::<BoundedRelayBuffer<16>>(&rb_over_wire, &mut ipc::codec::NoRegions)
                .is_err()
        );
    }

    #[test]
    fn bounded_wire_enforces_joint_budget_and_depth() {
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        enum Tree {
            Leaf(String),
            Node(Vec<Tree>),
        }

        let small = Tree::Node(vec![Tree::Leaf("hi".to_owned())]);
        let packed = BoundedWire::<Tree, 64>::try_encode(&small).unwrap();
        assert!(encoded_len(&packed) <= BoundedWire::<Tree, 64>::MAX_WIRE_LEN);
        assert_eq!(packed.decode().unwrap(), small);

        // Round-trip across ipc::codec.
        let mut wire = Vec::new();
        ipc::codec::encode(&packed, &mut ipc::codec::NoRegions, &mut wire).unwrap();
        let unpacked: BoundedWire<Tree, 64> =
            ipc::codec::decode(&wire, &mut ipc::codec::NoRegions).unwrap();
        assert_eq!(unpacked.decode().unwrap(), small);

        // Exceeding budget fails on sender before hitting channel.
        let big = Tree::Leaf("x".repeat(100));
        assert!(matches!(
            BoundedWire::<Tree, 64>::try_encode(&big),
            Err(WireBudgetError::TooLong(TooLong { max: 64, .. }))
        ));

        // Exceeding budget fails on receiver during decode.
        let big_packed = BoundedWire::<Tree, 256>::try_encode(&big).unwrap();
        let mut over_wire = Vec::new();
        ipc::codec::encode(&big_packed, &mut ipc::codec::NoRegions, &mut over_wire).unwrap();
        assert!(
            ipc::codec::decode::<BoundedWire<Tree, 64>>(&over_wire, &mut ipc::codec::NoRegions)
                .is_err()
        );

        // Deeply nested tree exceeding ipc::codec::MAX_DEPTH fails decode.
        let mut deep = Tree::Leaf(String::new());
        for _ in 0..140 {
            deep = Tree::Node(vec![deep]);
        }
        let deep_packed = BoundedWire::<Tree, 4096>::try_encode(&deep).unwrap();
        assert_eq!(
            deep_packed.decode(),
            Err(ipc::core::frame::BadMessage::TooDeep)
        );
    }

    #[test]
    fn url_and_utf16_truncation_helpers_respect_exact_boundaries() {
        // BoundedUrl boundary: MAX_URL_BYTES fits; MAX_URL_BYTES + 1 falls back to BLOCKED_URL.
        let at_limit = "a".repeat(MAX_URL_BYTES);
        assert_eq!(bounded_same_document_url(&at_limit).as_str(), at_limit);
        let over_limit = "a".repeat(MAX_URL_BYTES + 1);
        assert_eq!(bounded_same_document_url(&over_limit).as_str(), BLOCKED_URL);
        assert_eq!(blocked_url().as_str(), BLOCKED_URL);

        // UTF-8 truncation never splits multibyte characters (3-byte CJK, 4-byte emoji).
        assert_eq!(truncate_utf8_bytes("ab中😀", 4), "ab");
        assert_eq!(truncate_utf8_bytes("ab中😀", 5), "ab中");
        assert_eq!(truncate_utf8_bytes("ab中😀", 8), "ab中");
        assert_eq!(truncate_utf8_bytes("ab中😀", 9), "ab中😀");

        // UTF-16 truncation counts non-BMP emoji as 2 code units and never splits a surrogate pair.
        assert_eq!(truncate_utf16_units("a😀b", 0), "");
        assert_eq!(truncate_utf16_units("a😀b", 1), "a");
        assert_eq!(truncate_utf16_units("a😀b", 2), "a");
        assert_eq!(truncate_utf16_units("a😀b", 3), "a😀");
        assert_eq!(truncate_utf16_units("a😀b", 4), "a😀b");
        // A dialog's text, whose every character may take three bytes.
        let longest = "字".repeat(MAX_DIALOG_TEXT_UTF16_UNITS);
        assert_eq!(bounded_dialog_text(&longest).as_str(), longest);
        assert_eq!(
            bounded_dialog_text(&format!("{longest}字")).as_str(),
            longest
        );
        assert!(utf16_len_within("a😀b", 4));
        assert!(!utf16_len_within("a😀b", 3));
        assert!(utf16_len_within("a😀", 3));
        assert!(!utf16_len_within("a😀", 2));

        // FailedSubresourceList caps count at 64 and entry length at 4096 bytes.
        let long = "x".repeat(MAX_FAILED_SUBRESOURCE_URL_BYTES + 50);
        let many: Vec<&str> =
            std::iter::repeat_n(long.as_str(), MAX_FAILED_SUBRESOURCES + 5).collect();
        let packed = bounded_failed_subresources(many);
        assert_eq!(packed.len(), MAX_FAILED_SUBRESOURCES);
        assert_eq!(packed[0].len(), MAX_FAILED_SUBRESOURCE_URL_BYTES);
        assert!(encoded_len(&packed) <= FailedSubresourceList::MAX_WIRE_LEN);
    }

    #[test]
    fn history_and_title_bounds_enforce_exact_limits() {
        assert_eq!(MAX_SESSION_HISTORY_ENTRIES, 50);
        assert_eq!(MAX_TITLE_UTF16_UNITS, 4096);
        assert_eq!(MAX_TITLE_UTF8_BYTES, 12_288);

        // BoundedTitle accepts 4,096 3-byte CJK chars (12,288 UTF-8 bytes) and rejects +1.
        let max_cjk = "中".repeat(MAX_TITLE_UTF16_UNITS);
        assert_eq!(max_cjk.len(), MAX_TITLE_UTF8_BYTES);
        let bounded = BoundedTitle::try_new(max_cjk.clone()).expect("exact title byte limit");
        assert!(encoded_len(&bounded) <= BoundedTitle::MAX_WIRE_LEN);
        assert_eq!(
            BoundedTitle::try_new(format!("{max_cjk}a")).unwrap_err(),
            TooLong {
                len: MAX_TITLE_UTF8_BYTES + 1,
                max: MAX_TITLE_UTF8_BYTES,
            }
        );
        let mut over_title_wire = Vec::new();
        ipc::codec::encode(
            &format!("{max_cjk}a"),
            &mut ipc::codec::NoRegions,
            &mut over_title_wire,
        )
        .unwrap();
        assert!(
            ipc::codec::decode::<BoundedTitle>(&over_title_wire, &mut ipc::codec::NoRegions)
                .is_err()
        );

        // BoundedHistoryState accepts 16 MiB and rejects 16 MiB + 1 on construct and decode.
        let at_state =
            BoundedHistoryState::try_new(vec![0u8; MAX_HISTORY_STATE_BYTES]).expect("exact 16 MiB");
        assert_eq!(at_state.len(), MAX_HISTORY_STATE_BYTES);
        assert_eq!(
            BoundedHistoryState::try_new(vec![0u8; MAX_HISTORY_STATE_BYTES + 1]).unwrap_err(),
            TooLong {
                len: MAX_HISTORY_STATE_BYTES + 1,
                max: MAX_HISTORY_STATE_BYTES,
            }
        );

        // BoundedHistoryBlobs accepts 1,024 entries and rejects 1,025 on construct and decode.
        let dummy_blob = crate::blob::SerializedBlob {
            size: 0,
            content_type: String::new(),
            file: None,
            data: crate::blob::BlobDataWire::Broken,
        };
        let mut blobs =
            BoundedHistoryBlobs::try_new(vec![dummy_blob.clone(); MAX_HISTORY_STATE_BLOBS])
                .expect("exact 1024 blobs");
        assert_eq!(blobs.len(), MAX_HISTORY_STATE_BLOBS);
        assert_eq!(
            blobs.try_push(dummy_blob.clone()),
            Err(TooLong {
                len: MAX_HISTORY_STATE_BLOBS + 1,
                max: MAX_HISTORY_STATE_BLOBS,
            })
        );
        let mut over_blobs_wire = Vec::new();
        ipc::codec::encode(
            &vec![dummy_blob; MAX_HISTORY_STATE_BLOBS + 1],
            &mut ipc::codec::NoRegions,
            &mut over_blobs_wire,
        )
        .unwrap();
        assert!(
            ipc::codec::decode::<BoundedHistoryBlobs>(&over_blobs_wire, &mut ipc::codec::NoRegions)
                .is_err()
        );
        blobs.clear();
        assert!(blobs.is_empty());
    }

    #[test]
    fn frame_name_srcdoc_and_storage_bounds_enforce_exact_limits() {
        assert_eq!(MAX_FRAME_NAME_BYTES, 64 * 1024);
        assert_eq!(MAX_SRCDOC_BYTES, 16 << 20);
        assert_eq!(MAX_STORAGE_ENTRY_UTF8_BYTES, 15_882_240);

        // BoundedFrameName accepts 64 KiB exact; bounded_frame_name maps +1 to "".
        let at_name = "n".repeat(MAX_FRAME_NAME_BYTES);
        assert_eq!(bounded_frame_name(&at_name).as_str(), at_name);
        let over_name = "n".repeat(MAX_FRAME_NAME_BYTES + 1);
        assert_eq!(bounded_frame_name(&over_name).as_str(), "");
        assert_eq!(
            BoundedFrameName::try_new(over_name.clone()).unwrap_err(),
            TooLong {
                len: MAX_FRAME_NAME_BYTES + 1,
                max: MAX_FRAME_NAME_BYTES,
            }
        );
        let mut over_name_wire = Vec::new();
        ipc::codec::encode(&over_name, &mut ipc::codec::NoRegions, &mut over_name_wire).unwrap();
        assert!(
            ipc::codec::decode::<BoundedFrameName>(&over_name_wire, &mut ipc::codec::NoRegions)
                .is_err()
        );

        // BoundedSrcdoc accepts 16 MiB exact and rejects 16 MiB + 1 on construct and decode.
        let at_srcdoc = BoundedSrcdoc::try_new(vec![b'a'; MAX_SRCDOC_BYTES]).expect("exact 16 MiB");
        assert_eq!(at_srcdoc.len(), MAX_SRCDOC_BYTES);
        assert_eq!(
            BoundedSrcdoc::try_new(vec![b'a'; MAX_SRCDOC_BYTES + 1]).unwrap_err(),
            TooLong {
                len: MAX_SRCDOC_BYTES + 1,
                max: MAX_SRCDOC_BYTES,
            }
        );
        let mut over_srcdoc_wire = Vec::new();
        ipc::codec::encode(
            &BigBuffer::from(vec![b'a'; MAX_SRCDOC_BYTES + 1]),
            &mut ipc::codec::NoRegions,
            &mut over_srcdoc_wire,
        )
        .unwrap();
        assert!(
            ipc::codec::decode::<BoundedSrcdoc>(&over_srcdoc_wire, &mut ipc::codec::NoRegions)
                .is_err()
        );

        // BoundedStorageString accepts 15,882,240 bytes (worst-case 3-byte UTF-8 for
        // 10 MiB + 100 KiB UTF-16 quota) and rejects +1 on construct and decode.
        let max_utf16_units = (crate::renderer::PER_STORAGE_AREA_QUOTA
            + crate::renderer::PER_STORAGE_AREA_OVER_QUOTA_ALLOWANCE)
            / 2;
        let max_cjk = "中".repeat(max_utf16_units);
        assert_eq!(max_cjk.len(), MAX_STORAGE_ENTRY_UTF8_BYTES);
        let at_storage =
            BoundedStorageString::try_new(max_cjk.clone()).expect("exact storage byte limit");
        assert_eq!(at_storage.len(), MAX_STORAGE_ENTRY_UTF8_BYTES);
        let over_storage = format!("{max_cjk}a");
        assert_eq!(
            BoundedStorageString::try_new(over_storage.clone()).unwrap_err(),
            TooLong {
                len: MAX_STORAGE_ENTRY_UTF8_BYTES + 1,
                max: MAX_STORAGE_ENTRY_UTF8_BYTES,
            }
        );
        let mut over_storage_wire = Vec::new();
        ipc::codec::encode(
            &over_storage,
            &mut ipc::codec::NoRegions,
            &mut over_storage_wire,
        )
        .unwrap();
        assert!(
            ipc::codec::decode::<BoundedStorageString>(
                &over_storage_wire,
                &mut ipc::codec::NoRegions
            )
            .is_err()
        );
    }
}
