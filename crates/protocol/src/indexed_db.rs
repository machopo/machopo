//! Shared IndexedDB data types, order-preserving key encoding, key ranges, and
//! `keyPath` validation (Chromium's `third_party/blink/public/common/indexeddb/`).
//!
//! String keys and database/store/index names keep raw UTF-16 code units via
//! [`IdbString`] so lone surrogates survive round-tripping and sorting matches
//! W3C IndexedDB 3.0's UTF-16 code-unit order rather than UTF-8 scalar order.
//! Encoded keys ([`EncodedIdbKey`]) sort identically under raw unsigned
//! bytewise comparison (`memcmp` / SQLite `BINARY`).

use std::cmp::Ordering;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::bounded::truncate_utf8_bytes;
use crate::{BigBuffer, BoundedString, BoundedVec, BoundedWire, MaxWireLen, WorkerToken};

/// Maximum nesting depth for array keys (matches Blink's
/// `IDBKey::kMaximumDepth`). A scalar key has depth 0; `[1]` has depth 1.
pub const MAX_KEY_DEPTH: usize = 2000;

/// Maximum serialized byte size allowed for a single IndexedDB IPC payload
/// (64 MiB).
pub const MAX_IPC_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;

/// Maximum UTF-16 code-unit length for a single database, object-store, or
/// index name, and for the combined code units of a single `keyPath` (65,536
/// UTF-16 code units).
pub const MAX_IDB_NAME_UTF16_UNITS: usize = 65_536;

/// Maximum number of segments allowed in an `IdbKeyPath::Sequence`.
pub const MAX_IDB_KEY_PATH_ITEMS: usize = 1_024;

/// Maximum number of object stores in one database.
pub const MAX_IDB_OBJECT_STORES: usize = 1_024;

/// Maximum number of indexes in one object store.
pub const MAX_IDB_INDEXES_PER_STORE: usize = 256;

/// Maximum number of IndexedDB databases per `StorageKey`.
pub const MAX_IDB_DATABASES_PER_STORAGE_KEY: usize = 1_024;

/// Maximum number of simultaneously open disk-backed IndexedDB databases per
/// `StoragePartition` (idle databases are evicted first before rejecting opens).
pub const MAX_IDB_OPEN_DISK_DBS: usize = 256;

/// Maximum number of simultaneously active IndexedDB connections per renderer.
pub const MAX_IDB_CONNECTIONS_PER_RENDERER: usize = 256;

/// Maximum number of store IDs in a `BeginTransaction` scope.
pub const MAX_IDB_SCOPE_STORES: usize = 100_000;

/// Maximum UTF-8 byte length of an `IdbWireError::Unknown` diagnostic message.
pub const MAX_IDB_ERROR_MESSAGE_BYTES: usize = 512;

/// Maximum pre-encoded wire byte length for [`IdbDatabaseMetadata`] carried in
/// `UpgradeNeeded` or `OpenSuccess` (4 MiB).
pub const MAX_IDB_METADATA_WIRE_BYTES: usize = 4 * 1024 * 1024;

/// Maximum pre-encoded wire byte length for `Vec<IdbDatabaseInfo>` carried in
/// `DatabasesResult` (4 MiB).
pub const MAX_IDB_DATABASES_WIRE_BYTES: usize = 4 * 1024 * 1024;

/// Maximum pre-encoded wire byte length for [`IdbWireOp`] carried in
/// `SubmitOp` (68 MiB: 64 MiB logical payload plus 4 MiB wire/struct overhead).
pub const MAX_IDB_OP_WIRE_BYTES: usize = 68 * 1024 * 1024;

/// Maximum pre-encoded wire byte length for [`IdbWireOpResult`] carried in
/// `OpResult` (68 MiB: 64 MiB logical payload plus 4 MiB wire/struct overhead).
pub const MAX_IDB_RESULT_WIRE_BYTES: usize = 68 * 1024 * 1024;

/// Per-renderer in-flight IndexedDB result byte window (48 MiB). Combined with
/// `StorageAreaOpened` (`<= 16 MiB` logical quota), IndexedDB and Web Storage
/// stay within the 64 MiB control-channel budget. When `in_flight_bytes == 0`,
/// a single larger result (up to 68 MiB wire / 64 MiB logical payload) is
/// still dispatched so large reads never deadlock.
pub const IDB_RESULT_WINDOW_BYTES: usize = 48 * 1024 * 1024;

/// Renderer IO-thread byte threshold for batching
/// [`IdbHostRequest::AckResults`] replies (1 MiB, strictly below
/// [`IDB_RESULT_WINDOW_BYTES`] so a paused renderer can always drain its window).
pub const IDB_ACK_BATCH_BYTES: usize = 1024 * 1024;

/// Renderer IO-thread message count threshold for batching
/// [`IdbHostRequest::AckResults`] replies for small variable-sized results.
pub const IDB_ACK_BATCH_COUNT: usize = 64;

/// Cross-process IndexedDB database name (raw UTF-16 code units, capped at
/// [`MAX_IDB_NAME_UTF16_UNITS`]).
pub type BoundedIdbName = BoundedVec<u16, MAX_IDB_NAME_UTF16_UNITS>;

/// Cross-process `BeginTransaction` store-ID scope list capped at
/// [`MAX_IDB_SCOPE_STORES`].
pub type BoundedIdbScope = BoundedVec<i64, MAX_IDB_SCOPE_STORES>;

/// Cross-process `IdbWireError::Unknown` diagnostic string capped at
/// [`MAX_IDB_ERROR_MESSAGE_BYTES`] UTF-8 bytes.
pub type BoundedIdbErrorMessage = BoundedString<MAX_IDB_ERROR_MESSAGE_BYTES>;

/// Pre-encoded [`IdbWireOp`] capped at [`MAX_IDB_OP_WIRE_BYTES`].
pub type BoundedIdbOp = BoundedWire<IdbWireOp, MAX_IDB_OP_WIRE_BYTES>;

/// Pre-encoded [`IdbWireOpResult`] capped at [`MAX_IDB_RESULT_WIRE_BYTES`].
pub type BoundedIdbOpResult = BoundedWire<IdbWireOpResult, MAX_IDB_RESULT_WIRE_BYTES>;

/// Pre-encoded [`IdbDatabaseMetadata`] capped at [`MAX_IDB_METADATA_WIRE_BYTES`].
pub type BoundedIdbMetadata = BoundedWire<IdbDatabaseMetadata, MAX_IDB_METADATA_WIRE_BYTES>;

/// Pre-encoded `IDBFactory.databases()` snapshot capped at
/// [`MAX_IDB_DATABASES_WIRE_BYTES`].
pub type BoundedIdbDatabases = BoundedWire<Vec<IdbDatabaseInfo>, MAX_IDB_DATABASES_WIRE_BYTES>;

/// Maximum safe IndexedDB database version (`2^53 - 1`, matching WebIDL
/// `[EnforceRange] unsigned long long` for JS numbers).
pub const MAX_DB_VERSION: u64 = 9_007_199_254_740_991;

/// Largest value an `autoIncrement` key generator may yield (`2^53`, W3C
/// IndexedDB 3.0 §2.10).
pub const MAX_KEY_GENERATOR_VALUE: i64 = 9_007_199_254_740_992;

/// Stored sentinel indicating an `autoIncrement` key generator is exhausted
/// (`2^53 + 1`). Fits comfortably inside SQLite signed 64-bit `INTEGER`.
pub const KEY_GENERATOR_EXHAUSTED: i64 = 9_007_199_254_740_993;

const TAG_ARRAY_END: u8 = 0x00;
const TAG_NUMBER: u8 = 0x10;
const TAG_DATE: u8 = 0x20;
const TAG_STRING: u8 = 0x30;
const TAG_BINARY: u8 = 0x40;
const TAG_ARRAY: u8 = 0x50;

const STRING_END: u8 = 0x00;
const STRING_EXTENDED_LEAD: u8 = 0xFF;
const STRING_SINGLE_BYTE_MAX: u16 = 0x00FD;

const BINARY_ESCAPE: u8 = 0x00;
const BINARY_END_SECOND: u8 = 0x00;
const BINARY_LITERAL_ZERO_SECOND: u8 = 0x01;

const KEY_PATH_TAG_SINGLE: u8 = 0x00;
const KEY_PATH_TAG_SEQUENCE: u8 = 0x01;

/// Raw UTF-16 code-unit string for IndexedDB keys and schema names
/// (`DOMString`, preserving lone surrogates and embedded NUL code units).
#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct IdbString(pub Vec<u16>);

impl IdbString {
    /// Converts a Rust UTF-8 string slice into UTF-16 code units.
    #[must_use]
    pub fn from_utf8(s: &str) -> Self {
        Self(s.encode_utf16().collect())
    }

    /// Returns the underlying UTF-16 code units.
    #[must_use]
    pub fn as_units(&self) -> &[u16] {
        &self.0
    }

    /// Returns the number of UTF-16 code units.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Returns `true` when this string contains zero UTF-16 code units.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Converts to a UTF-8 `String`, replacing any unpaired surrogate with
    /// U+FFFD. For diagnostics only; do not use as a storage key.
    #[must_use]
    pub fn to_string_lossy(&self) -> String {
        String::from_utf16_lossy(&self.0)
    }

    /// Encodes code units into a canonical byte sequence (without terminator)
    /// whose unsigned bytewise order equals UTF-16 code-unit order.
    #[must_use]
    pub fn encode_sortable(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.0.len());
        encode_utf16_units(&self.0, &mut out);
        out
    }

    /// Appends the canonical sortable encoding (without terminator) to `out`.
    pub fn encode_sortable_into(&self, out: &mut Vec<u8>) {
        encode_utf16_units(&self.0, out);
    }

    /// Decodes bytes produced by [`Self::encode_sortable`], rejecting NUL
    /// terminators, truncation, and non-canonical 3-byte sequences.
    pub fn decode_sortable(bytes: &[u8]) -> Result<Self, KeyError> {
        let mut units = Vec::new();
        let mut pos = 0_usize;
        while let Some(&lead) = bytes.get(pos) {
            if lead == STRING_END {
                return Err(KeyError::NonCanonicalString);
            }
            pos = advance_one(pos)?;
            units.push(decode_utf16_unit(lead, bytes, &mut pos)?);
        }
        Ok(Self(units))
    }
}

impl From<&str> for IdbString {
    fn from(value: &str) -> Self {
        Self::from_utf8(value)
    }
}

impl From<Vec<u16>> for IdbString {
    fn from(value: Vec<u16>) -> Self {
        Self(value)
    }
}

impl fmt::Debug for IdbString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.to_string_lossy(), f)
    }
}

/// Failure when validating, encoding, or decoding an IndexedDB key or encoded
/// schema `keyPath`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyError {
    InvalidNumber,
    InvalidDate,
    DepthExceeded,
    UnexpectedEof,
    TrailingBytes,
    InvalidTag(u8),
    NonCanonicalString,
    InvalidBinaryEscape,
    InvalidKeyPath,
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidNumber => f.write_str("invalid IndexedDB numeric key"),
            Self::InvalidDate => f.write_str("invalid IndexedDB date key"),
            Self::DepthExceeded => f.write_str("IndexedDB array key exceeds maximum nesting depth"),
            Self::UnexpectedEof => f.write_str("truncated encoded IndexedDB key"),
            Self::TrailingBytes => f.write_str("trailing bytes after encoded IndexedDB key"),
            Self::InvalidTag(tag) => write!(f, "invalid IndexedDB key tag 0x{tag:02x}"),
            Self::NonCanonicalString => f.write_str("non-canonical encoded IndexedDB string"),
            Self::InvalidBinaryEscape => f.write_str("invalid escape in encoded IndexedDB binary"),
            Self::InvalidKeyPath => f.write_str("invalid encoded IndexedDB keyPath"),
        }
    }
}

impl std::error::Error for KeyError {}

/// Failure when validating an [`IdbKeyRange`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyRangeError {
    InvalidKey(KeyError),
    InvalidBounds,
}

impl fmt::Display for KeyRangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidKey(err) => err.fmt(f),
            Self::InvalidBounds => f.write_str("invalid IndexedDB key range bounds"),
        }
    }
}

impl std::error::Error for KeyRangeError {}

/// Decoded IndexedDB key (Chromium's `blink::IDBKey`).
///
/// Encoding, decoding, validation, comparison, and `Drop` all run iteratively
/// so keys nested up to [`MAX_KEY_DEPTH`] cannot overflow the call stack.
#[derive(Debug, Clone)]
pub enum IdbKey {
    Number(f64),
    Date(f64),
    String(IdbString),
    Binary(Vec<u8>),
    Array(Vec<IdbKey>),
}

impl IdbKey {
    /// Constructs a numeric key, rejecting `NaN` and normalizing `-0.0` to
    /// `+0.0`.
    pub fn number(value: f64) -> Result<Self, KeyError> {
        if value.is_nan() {
            return Err(KeyError::InvalidNumber);
        }
        Ok(Self::Number(normalize_zero(value)))
    }

    /// Constructs a date key (milliseconds since Unix epoch), rejecting
    /// non-finite values and normalizing `-0.0` to `+0.0`.
    pub fn date(ms: f64) -> Result<Self, KeyError> {
        if !ms.is_finite() {
            return Err(KeyError::InvalidDate);
        }
        Ok(Self::Date(normalize_zero(ms)))
    }

    /// Constructs a string key from a UTF-8 slice.
    #[must_use]
    pub fn from_utf8(s: &str) -> Self {
        Self::String(IdbString::from_utf8(s))
    }

    /// Checks recursively (via an explicit stack) that every `Number` is not
    /// `NaN`, every `Date` is finite, and array nesting does not exceed
    /// [`MAX_KEY_DEPTH`].
    pub fn validate(&self) -> Result<(), KeyError> {
        let mut stack = vec![(0_usize, self)];
        while let Some((depth, key)) = stack.pop() {
            match key {
                Self::Number(value) if value.is_nan() => return Err(KeyError::InvalidNumber),
                Self::Date(value) if !value.is_finite() => return Err(KeyError::InvalidDate),
                Self::Number(_) | Self::Date(_) | Self::String(_) | Self::Binary(_) => {}
                Self::Array(items) => {
                    let next_depth = depth.checked_add(1).ok_or(KeyError::DepthExceeded)?;
                    if next_depth > MAX_KEY_DEPTH {
                        return Err(KeyError::DepthExceeded);
                    }
                    for item in items.iter().rev() {
                        stack.push((next_depth, item));
                    }
                }
            }
        }
        Ok(())
    }

    /// Compares two keys according to W3C IndexedDB 3.0 §2.3 after validating
    /// both operands completely.
    pub fn compare(&self, other: &Self) -> Result<Ordering, KeyError> {
        self.validate()?;
        other.validate()?;
        let mut stack = vec![(std::slice::from_ref(self), std::slice::from_ref(other))];
        while let Some((lhs_slice, rhs_slice)) = stack.pop() {
            let (Some((lhs, lhs_rest)), Some((rhs, rhs_rest))) =
                (lhs_slice.split_first(), rhs_slice.split_first())
            else {
                let ord = lhs_slice.len().cmp(&rhs_slice.len());
                if ord != Ordering::Equal {
                    return Ok(ord);
                }
                continue;
            };
            let rank_ord = lhs.type_rank().cmp(&rhs.type_rank());
            if rank_ord != Ordering::Equal {
                return Ok(rank_ord);
            }
            if !lhs_rest.is_empty() || !rhs_rest.is_empty() {
                stack.push((lhs_rest, rhs_rest));
            }
            match (lhs, rhs) {
                (Self::Number(a), Self::Number(b)) | (Self::Date(a), Self::Date(b)) => {
                    let ord = normalize_zero(*a).total_cmp(&normalize_zero(*b));
                    if ord != Ordering::Equal {
                        return Ok(ord);
                    }
                }
                (Self::String(a), Self::String(b)) => {
                    let ord = a.cmp(b);
                    if ord != Ordering::Equal {
                        return Ok(ord);
                    }
                }
                (Self::Binary(a), Self::Binary(b)) => {
                    let ord = a.cmp(b);
                    if ord != Ordering::Equal {
                        return Ok(ord);
                    }
                }
                (Self::Array(a), Self::Array(b)) => {
                    stack.push((a.as_slice(), b.as_slice()));
                }
                // `type_rank` equality above guarantees matching discriminants.
                _ => {}
            }
        }
        Ok(Ordering::Equal)
    }

    /// Encodes this key into a canonical, self-delimiting, bytewise-sortable
    /// [`EncodedIdbKey`].
    pub fn encode(&self) -> Result<EncodedIdbKey, KeyError> {
        enum Step<'a> {
            Key(&'a IdbKey),
            EndArray,
        }

        let mut out = Vec::new();
        let mut stack = vec![Step::Key(self)];
        let mut depth = 0_usize;

        while let Some(step) = stack.pop() {
            match step {
                Step::EndArray => {
                    depth = depth.saturating_sub(1);
                    out.push(TAG_ARRAY_END);
                }
                Step::Key(Self::Number(value)) => {
                    if value.is_nan() {
                        return Err(KeyError::InvalidNumber);
                    }
                    out.push(TAG_NUMBER);
                    encode_f64(*value, &mut out);
                }
                Step::Key(Self::Date(value)) => {
                    if !value.is_finite() {
                        return Err(KeyError::InvalidDate);
                    }
                    out.push(TAG_DATE);
                    encode_f64(*value, &mut out);
                }
                Step::Key(Self::String(s)) => {
                    out.push(TAG_STRING);
                    encode_utf16_units(&s.0, &mut out);
                    out.push(STRING_END);
                }
                Step::Key(Self::Binary(bytes)) => {
                    out.push(TAG_BINARY);
                    encode_binary(bytes, &mut out);
                }
                Step::Key(Self::Array(items)) => {
                    let next_depth = depth.checked_add(1).ok_or(KeyError::DepthExceeded)?;
                    if next_depth > MAX_KEY_DEPTH {
                        return Err(KeyError::DepthExceeded);
                    }
                    depth = next_depth;
                    out.push(TAG_ARRAY);
                    stack.push(Step::EndArray);
                    for item in items.iter().rev() {
                        stack.push(Step::Key(item));
                    }
                }
            }
        }

        Ok(EncodedIdbKey(BigBuffer::from(out)))
    }

    fn type_rank(&self) -> u8 {
        match self {
            Self::Number(_) => TAG_NUMBER,
            Self::Date(_) => TAG_DATE,
            Self::String(_) => TAG_STRING,
            Self::Binary(_) => TAG_BINARY,
            Self::Array(_) => TAG_ARRAY,
        }
    }
}

impl Drop for IdbKey {
    fn drop(&mut self) {
        let Self::Array(root_items) = self else {
            return;
        };
        if root_items.is_empty() {
            return;
        }
        let mut stack = std::mem::take(root_items);
        while let Some(mut item) = stack.pop() {
            if let Self::Array(ref mut children) = item {
                stack.append(children);
            }
        }
    }
}

/// Canonical, self-delimiting, order-preserving binary encoding of an
/// [`IdbKey`]. Backed by [`BigBuffer`] so large binary keys can move to shared
/// memory across IPC; unsigned bytewise order matches IndexedDB key order.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EncodedIdbKey(BigBuffer);

impl PartialOrd for EncodedIdbKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for EncodedIdbKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.as_bytes().cmp(other.as_bytes())
    }
}

impl EncodedIdbKey {
    /// Wraps raw bytes after verifying they are a single canonical encoded key.
    pub fn from_validated_bytes(bytes: impl Into<BigBuffer>) -> Result<Self, KeyError> {
        let buffer = bytes.into();
        validate_encoded_key(&buffer)?;
        Ok(Self(buffer))
    }

    /// Re-validates bytes (for values received over IPC deserialization).
    pub fn validate(&self) -> Result<(), KeyError> {
        validate_encoded_key(&self.0)
    }

    /// Returns the encoded sortable bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Consumes the wrapper and returns the backing [`BigBuffer`].
    #[must_use]
    pub fn into_big_buffer(self) -> BigBuffer {
        self.0
    }

    /// Decodes back into an [`IdbKey`].
    pub fn decode(&self) -> Result<IdbKey, KeyError> {
        decode_key(&self.0)
    }

    /// Returns the numeric value if this encoded key has type `Number`, without
    /// heap allocation. Used to advance `autoIncrement` key generators.
    #[must_use]
    pub fn as_number(&self) -> Option<f64> {
        if self.0.len() != 9 || self.0.first().copied() != Some(TAG_NUMBER) {
            return None;
        }
        let tail = self.0.get(1..9)?;
        let raw: [u8; 8] = tail.try_into().ok()?;
        decode_f64(raw).ok()
    }
}

/// Validates that `bytes` holds exactly one canonical encoded [`IdbKey`] nested
/// no deeper than [`MAX_KEY_DEPTH`], without allocating the decoded tree.
pub fn validate_encoded_key(bytes: &[u8]) -> Result<(), KeyError> {
    let mut depth = 0_usize;
    let mut pos = 0_usize;

    loop {
        if depth > 0 && bytes.get(pos).copied() == Some(TAG_ARRAY_END) {
            pos = advance_one(pos)?;
            depth = depth.saturating_sub(1);
            if depth == 0 {
                break;
            }
            continue;
        }
        let tag = *bytes.get(pos).ok_or(KeyError::UnexpectedEof)?;
        pos = advance_one(pos)?;
        match tag {
            TAG_ARRAY => {
                let next_depth = depth.checked_add(1).ok_or(KeyError::DepthExceeded)?;
                if next_depth > MAX_KEY_DEPTH {
                    return Err(KeyError::DepthExceeded);
                }
                depth = next_depth;
                continue;
            }
            TAG_NUMBER => {
                let raw = read_array_8(bytes, &mut pos)?;
                let _ = decode_f64(raw)?;
            }
            TAG_DATE => {
                let raw = read_array_8(bytes, &mut pos)?;
                let value = decode_f64(raw).map_err(|_| KeyError::InvalidDate)?;
                if !value.is_finite() {
                    return Err(KeyError::InvalidDate);
                }
            }
            TAG_STRING => {
                skip_terminated_utf16(bytes, &mut pos)?;
            }
            TAG_BINARY => {
                skip_encoded_binary(bytes, &mut pos)?;
            }
            _ => return Err(KeyError::InvalidTag(tag)),
        }
        if depth == 0 {
            break;
        }
    }

    if pos != bytes.len() {
        return Err(KeyError::TrailingBytes);
    }
    Ok(())
}

/// Decodes a canonical encoded [`IdbKey`] iteratively, rejecting truncation,
/// trailing bytes, excess nesting depth, non-canonical numbers or strings, and
/// malformed binary escapes.
pub fn decode_key(bytes: &[u8]) -> Result<IdbKey, KeyError> {
    let mut frames: Vec<Vec<IdbKey>> = Vec::new();
    let mut pos = 0_usize;

    let root = loop {
        if !frames.is_empty() && bytes.get(pos).copied() == Some(TAG_ARRAY_END) {
            pos = advance_one(pos)?;
            let Some(items) = frames.pop() else {
                return Err(KeyError::UnexpectedEof);
            };
            let array = IdbKey::Array(items);
            if let Some(parent) = frames.last_mut() {
                parent.push(array);
                continue;
            }
            break array;
        }
        let tag = *bytes.get(pos).ok_or(KeyError::UnexpectedEof)?;
        pos = advance_one(pos)?;
        let value = match tag {
            TAG_ARRAY => {
                if frames.len() >= MAX_KEY_DEPTH {
                    return Err(KeyError::DepthExceeded);
                }
                frames.push(Vec::new());
                continue;
            }
            TAG_NUMBER => IdbKey::Number(decode_f64(read_array_8(bytes, &mut pos)?)?),
            TAG_DATE => {
                let v = decode_f64(read_array_8(bytes, &mut pos)?)
                    .map_err(|_| KeyError::InvalidDate)?;
                if !v.is_finite() {
                    return Err(KeyError::InvalidDate);
                }
                IdbKey::Date(v)
            }
            TAG_STRING => IdbKey::String(read_terminated_utf16(bytes, &mut pos)?),
            TAG_BINARY => IdbKey::Binary(read_encoded_binary(bytes, &mut pos)?),
            _ => return Err(KeyError::InvalidTag(tag)),
        };
        if let Some(parent) = frames.last_mut() {
            parent.push(value);
        } else {
            break value;
        }
    };

    if pos != bytes.len() {
        return Err(KeyError::TrailingBytes);
    }
    Ok(root)
}

/// Computes the next `autoIncrement` key generator current number after storing
/// an explicit numeric key (W3C IndexedDB 3.0 §2.10 "possibly update the key
/// generator"). Never moves backwards and saturates at
/// [`KEY_GENERATOR_EXHAUSTED`].
#[must_use]
pub fn advance_key_generator(current: i64, explicit_number: f64) -> i64 {
    if !explicit_number.is_finite() {
        return if explicit_number.is_sign_positive() && !explicit_number.is_nan() {
            current.max(KEY_GENERATOR_EXHAUSTED)
        } else {
            current
        };
    }
    let floored = explicit_number.floor();
    if floored < 1.0 {
        return current;
    }
    // `MAX_KEY_GENERATOR_VALUE` is `2^53`, which is exactly representable in `f64`.
    #[expect(
        clippy::cast_precision_loss,
        reason = "2^53 is an exact power of two representable without loss in f64"
    )]
    let max_f64 = MAX_KEY_GENERATOR_VALUE as f64;
    if floored >= max_f64 {
        return current.max(KEY_GENERATOR_EXHAUSTED);
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "floored is finite, integral, and strictly within [1.0, 2^53)"
    )]
    let floored_i64 = floored as i64;
    current.max(floored_i64.saturating_add(1))
}

/// Key range over encoded IndexedDB keys (Chromium's `blink::IDBKeyRange`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdbKeyRange {
    pub lower: Option<EncodedIdbKey>,
    pub upper: Option<EncodedIdbKey>,
    pub lower_open: bool,
    pub upper_open: bool,
}

impl IdbKeyRange {
    /// Matches every key.
    #[must_use]
    pub fn unbounded() -> Self {
        Self::default()
    }

    /// Matches only `key`.
    #[must_use]
    pub fn only(key: EncodedIdbKey) -> Self {
        Self {
            lower: Some(key.clone()),
            upper: Some(key),
            lower_open: false,
            upper_open: false,
        }
    }

    /// Matches keys greater than (when `open`) or greater than or equal to
    /// `lower`.
    #[must_use]
    pub fn lower_bound(lower: EncodedIdbKey, open: bool) -> Self {
        Self {
            lower: Some(lower),
            upper: None,
            lower_open: open,
            upper_open: false,
        }
    }

    /// Matches keys less than (when `open`) or less than or equal to `upper`.
    #[must_use]
    pub fn upper_bound(upper: EncodedIdbKey, open: bool) -> Self {
        Self {
            lower: None,
            upper: Some(upper),
            lower_open: false,
            upper_open: open,
        }
    }

    /// Matches keys between `lower` and `upper`, returning `None` when the
    /// bounds are inverted or collapse to an empty point (`DataError`).
    #[must_use]
    pub fn bound(
        lower: EncodedIdbKey,
        upper: EncodedIdbKey,
        lower_open: bool,
        upper_open: bool,
    ) -> Option<Self> {
        match lower.cmp(&upper) {
            Ordering::Greater => None,
            Ordering::Equal if lower_open || upper_open => None,
            Ordering::Less | Ordering::Equal => Some(Self {
                lower: Some(lower),
                upper: Some(upper),
                lower_open,
                upper_open,
            }),
        }
    }

    /// Returns the combined encoded byte length of `lower` and `upper`, or
    /// `None` on overflow.
    #[must_use]
    pub fn encoded_len(&self) -> Option<usize> {
        let lower = self.lower.as_ref().map_or(0, |k| k.as_bytes().len());
        let upper = self.upper.as_ref().map_or(0, |k| k.as_bytes().len());
        lower.checked_add(upper)
    }

    /// Returns `true` when the combined encoded endpoint length fits within
    /// [`MAX_IPC_PAYLOAD_BYTES`].
    #[must_use]
    pub fn is_within_ipc_limit(&self) -> bool {
        self.encoded_len()
            .is_some_and(|len| len <= MAX_IPC_PAYLOAD_BYTES)
    }

    /// Validates encoded endpoints and bound ordering for untrusted ranges.
    pub fn validate(&self) -> Result<(), KeyRangeError> {
        if self.lower.is_none() && self.lower_open {
            return Err(KeyRangeError::InvalidBounds);
        }
        if self.upper.is_none() && self.upper_open {
            return Err(KeyRangeError::InvalidBounds);
        }
        if let Some(lower) = &self.lower {
            lower.validate().map_err(KeyRangeError::InvalidKey)?;
        }
        if let Some(upper) = &self.upper {
            upper.validate().map_err(KeyRangeError::InvalidKey)?;
        }
        if let (Some(lower), Some(upper)) = (&self.lower, &self.upper) {
            match lower.cmp(upper) {
                Ordering::Greater => return Err(KeyRangeError::InvalidBounds),
                Ordering::Equal if self.lower_open || self.upper_open => {
                    return Err(KeyRangeError::InvalidBounds);
                }
                Ordering::Less | Ordering::Equal => {}
            }
        }
        Ok(())
    }

    /// Returns `true` when `key` falls inside this range.
    #[must_use]
    pub fn contains(&self, key: &EncodedIdbKey) -> bool {
        if let Some(lower) = &self.lower {
            match key.cmp(lower) {
                Ordering::Less => return false,
                Ordering::Equal if self.lower_open => return false,
                Ordering::Equal | Ordering::Greater => {}
            }
        }
        if let Some(upper) = &self.upper {
            match key.cmp(upper) {
                Ordering::Greater => return false,
                Ordering::Equal if self.upper_open => return false,
                Ordering::Equal | Ordering::Less => {}
            }
        }
        true
    }
}

/// Object-store or index key path (Chromium's `blink::IDBKeyPath`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdbKeyPath {
    Single(IdbString),
    Sequence(Vec<IdbString>),
}

impl IdbKeyPath {
    /// Returns `true` when this key path satisfies [`MAX_IDB_NAME_UTF16_UNITS`]
    /// (total UTF-16 code units across all segments) and
    /// [`MAX_IDB_KEY_PATH_ITEMS`] (segment count for sequences).
    #[must_use]
    pub fn is_within_bounds(&self) -> bool {
        match self {
            Self::Single(path) => path.len() <= MAX_IDB_NAME_UTF16_UNITS,
            Self::Sequence(paths) => {
                if paths.len() > MAX_IDB_KEY_PATH_ITEMS {
                    return false;
                }
                let mut total: usize = 0;
                for path in paths {
                    let Some(next) = total.checked_add(path.len()) else {
                        return false;
                    };
                    if next > MAX_IDB_NAME_UTF16_UNITS {
                        return false;
                    }
                    total = next;
                }
                true
            }
        }
    }

    /// Returns `true` when this satisfies W3C IndexedDB 3.0's "valid key path"
    /// grammar (an empty string, a dot-separated sequence of identifier names,
    /// or a non-empty list of valid single key paths).
    #[must_use]
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Single(path) => is_valid_key_path_string(path),
            Self::Sequence(paths) => {
                !paths.is_empty() && paths.iter().all(is_valid_key_path_string)
            }
        }
    }

    /// Returns `true` when this key path may be paired with
    /// `autoIncrement: true` on an object store (W3C IndexedDB 3.0 §4.5: must
    /// not be the empty string or a sequence).
    #[must_use]
    pub fn is_valid_for_auto_increment(&self) -> bool {
        matches!(self, Self::Single(path) if !path.is_empty() && is_valid_key_path_string(path))
    }

    /// Encodes the key path into a compact canonical byte blob for SQLite
    /// metadata storage.
    pub fn encode_blob(&self) -> Result<Vec<u8>, KeyError> {
        let mut out = Vec::new();
        match self {
            Self::Single(path) => {
                out.push(KEY_PATH_TAG_SINGLE);
                path.encode_sortable_into(&mut out);
            }
            Self::Sequence(paths) => {
                if paths.is_empty() {
                    return Err(KeyError::InvalidKeyPath);
                }
                let count = u32::try_from(paths.len()).map_err(|_| KeyError::InvalidKeyPath)?;
                out.push(KEY_PATH_TAG_SEQUENCE);
                out.extend_from_slice(&count.to_be_bytes());
                for path in paths {
                    let encoded = path.encode_sortable();
                    let len = u32::try_from(encoded.len()).map_err(|_| KeyError::InvalidKeyPath)?;
                    out.extend_from_slice(&len.to_be_bytes());
                    out.extend_from_slice(&encoded);
                }
            }
        }
        Ok(out)
    }

    /// Decodes a byte blob written by [`Self::encode_blob`].
    pub fn decode_blob(bytes: &[u8]) -> Result<Self, KeyError> {
        let (&tag, rest) = bytes.split_first().ok_or(KeyError::InvalidKeyPath)?;
        match tag {
            KEY_PATH_TAG_SINGLE => Ok(Self::Single(IdbString::decode_sortable(rest)?)),
            KEY_PATH_TAG_SEQUENCE => {
                let mut pos = 0_usize;
                let count_raw =
                    read_array_4(rest, &mut pos).map_err(|_| KeyError::InvalidKeyPath)?;
                let count = usize::try_from(u32::from_be_bytes(count_raw))
                    .map_err(|_| KeyError::InvalidKeyPath)?;
                if count == 0 {
                    return Err(KeyError::InvalidKeyPath);
                }
                let mut paths = Vec::new();
                for _ in 0..count {
                    let len_raw =
                        read_array_4(rest, &mut pos).map_err(|_| KeyError::InvalidKeyPath)?;
                    let len = usize::try_from(u32::from_be_bytes(len_raw))
                        .map_err(|_| KeyError::InvalidKeyPath)?;
                    let end = pos.checked_add(len).ok_or(KeyError::InvalidKeyPath)?;
                    let slice = rest.get(pos..end).ok_or(KeyError::InvalidKeyPath)?;
                    pos = end;
                    paths.push(IdbString::decode_sortable(slice)?);
                }
                if pos != rest.len() {
                    return Err(KeyError::InvalidKeyPath);
                }
                Ok(Self::Sequence(paths))
            }
            _ => Err(KeyError::InvalidKeyPath),
        }
    }
}

/// Validates a single `DOMString` key path: either empty (`""`), or one or more
/// `.`-separated identifier names.
///
/// Uses Rust's Unicode `Alphabetic` / `Alphanumeric` categories plus `$`, `_`,
/// U+200C (ZWNJ), and U+200D (ZWJ), and rejects unpaired UTF-16 surrogates, to
/// approximate ECMAScript `IdentifierName` without pulling in an external table
/// crate.
#[must_use]
pub fn is_valid_key_path_string(path: &IdbString) -> bool {
    let units = path.as_units();
    if units.is_empty() {
        return true;
    }
    for segment in units.split(|&unit| unit == u16::from(b'.')) {
        if segment.is_empty() {
            return false;
        }
        let mut chars = char::decode_utf16(segment.iter().copied());
        let Some(Ok(first)) = chars.next() else {
            return false;
        };
        if !is_identifier_start(first) {
            return false;
        }
        for decoded in chars {
            let Ok(ch) = decoded else {
                return false;
            };
            if !is_identifier_part(ch) {
                return false;
            }
        }
    }
    true
}

fn is_identifier_start(ch: char) -> bool {
    ch == '$' || ch == '_' || ch.is_alphabetic()
}

fn is_identifier_part(ch: char) -> bool {
    ch == '$' || ch == '_' || ch == '\u{200C}' || ch == '\u{200D}' || ch.is_alphanumeric()
}

/// Transaction access mode (WebIDL `IDBTransactionMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum IdbTransactionMode {
    ReadOnly,
    ReadWrite,
    VersionChange,
}

/// Cursor iteration direction (WebIDL `IDBCursorDirection`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum IdbCursorDirection {
    Next,
    NextUnique,
    Prev,
    PrevUnique,
}

impl IdbCursorDirection {
    /// Returns the WebIDL string spelling of this cursor direction.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Next => "next",
            Self::NextUnique => "nextunique",
            Self::Prev => "prev",
            Self::PrevUnique => "prevunique",
        }
    }
}

/// Schema snapshot for one index (Chromium's `blink::IndexedDBIndexMetadata`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdbIndexMetadata {
    pub id: i64,
    pub name: IdbString,
    pub key_path: IdbKeyPath,
    pub unique: bool,
    pub multi_entry: bool,
}

/// Schema snapshot for one object store (Chromium's
/// `blink::IndexedDBObjectStoreMetadata`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdbObjectStoreMetadata {
    pub id: i64,
    pub name: IdbString,
    pub key_path: Option<IdbKeyPath>,
    pub auto_increment: bool,
    pub indexes: Vec<IdbIndexMetadata>,
}

/// Schema snapshot for one open database (Chromium's
/// `blink::IndexedDBDatabaseMetadata`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdbDatabaseMetadata {
    pub name: IdbString,
    pub version: u64,
    pub next_store_id: i64,
    pub next_index_id: i64,
    pub object_stores: Vec<IdbObjectStoreMetadata>,
}

/// Entry returned by `IDBFactory.databases()` (WebIDL `IDBDatabaseInfo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdbDatabaseInfo {
    pub name: IdbString,
    pub version: u64,
}

/// Identifies the requesting renderer execution context without letting the
/// renderer self-report a `StorageKey` (resolved on the browser IO thread from
/// trusted `LoaderParams`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, MaxWireLen)]
pub enum IdbSource {
    /// Window document carrying its browser-assigned `loader` id and a
    /// per-renderer monotonic `scope_id` isolating documents (such as an
    /// initial `about:blank` child iframe) that momentarily share a loader.
    Document { loader: u64, scope_id: u64 },
    /// Dedicated or shared worker execution context.
    Worker(WorkerToken),
}

/// Transaction durability hint reflected back via `IDBTransaction.durability`
/// (WebIDL `IDBTransactionDurability`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum IdbDurability {
    #[default]
    Default,
    Strict,
    Relaxed,
}

impl IdbDurability {
    /// Returns the WebIDL string spelling of this durability hint.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Strict => "strict",
            Self::Relaxed => "relaxed",
        }
    }
}

/// Wire error corresponding to `indexed_db::IdbError` and DOMException names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum IdbWireError {
    Security,
    Version,
    Abort,
    Constraint,
    Data,
    InvalidAccess,
    InvalidState,
    NotFound,
    ReadOnly,
    Syntax,
    TransactionInactive,
    PayloadTooLarge,
    DiskFull,
    Unknown(BoundedIdbErrorMessage),
}

impl IdbWireError {
    /// Builds an [`Self::Unknown`] error, capping `message` at
    /// [`MAX_IDB_ERROR_MESSAGE_BYTES`] UTF-8 bytes without splitting a scalar
    /// value.
    #[must_use]
    pub fn unknown(message: impl AsRef<str>) -> Self {
        let capped = truncate_utf8_bytes(message.as_ref(), MAX_IDB_ERROR_MESSAGE_BYTES);
        Self::Unknown(BoundedIdbErrorMessage::try_new(capped).unwrap_or_default())
    }

    /// Builds an [`Self::Unknown`] error with an empty diagnostic string.
    #[must_use]
    pub const fn unknown_empty() -> Self {
        Self::Unknown(BoundedString::new())
    }

    /// Returns the WebIDL `DOMException` name for this error.
    #[must_use]
    pub const fn dom_name(&self) -> &'static str {
        match self {
            Self::Security => "SecurityError",
            Self::Version => "VersionError",
            Self::Abort => "AbortError",
            Self::Constraint => "ConstraintError",
            Self::Data => "DataError",
            Self::InvalidAccess => "InvalidAccessError",
            Self::InvalidState => "InvalidStateError",
            Self::NotFound => "NotFoundError",
            Self::ReadOnly => "ReadOnlyError",
            Self::Syntax => "SyntaxError",
            Self::TransactionInactive => "TransactionInactiveError",
            Self::PayloadTooLarge | Self::DiskFull => "QuotaExceededError",
            Self::Unknown(_) => "UnknownError",
        }
    }

    /// Returns a human-readable diagnostic message for this error.
    #[must_use]
    pub fn dom_message(&self) -> &str {
        match self {
            Self::Security => "Access to IndexedDB is denied in this context.",
            Self::Version => "The requested version is less than the existing database version.",
            Self::Abort => "The transaction was aborted.",
            Self::Constraint => "A mutation operation in the transaction failed a constraint.",
            Self::Data => "Data provided to an operation does not meet requirements.",
            Self::InvalidAccess => "An invalid operation was performed on an object.",
            Self::InvalidState => "An operation was called on an object in an invalid state.",
            Self::NotFound => "The requested object store or index was not found.",
            Self::ReadOnly => "A mutating operation was attempted in a readonly transaction.",
            Self::Syntax => "The keyPath argument contains an invalid key path.",
            Self::TransactionInactive => "The transaction is not active.",
            Self::PayloadTooLarge => "The serialized IndexedDB payload exceeds the size limit.",
            Self::DiskFull => "There is no room left on the disk.",
            Self::Unknown(msg) if !msg.is_empty() => msg.as_str(),
            Self::Unknown(_) => "An internal IndexedDB error occurred.",
        }
    }
}

/// Opaque serialized IndexedDB value paired with its out-of-band `Blob`/`File`
/// wire side table (`blobs[i]` matches `BLOB_INDEX_TAG` index `i`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdbWireValue {
    pub value: BigBuffer,
    pub blobs: Vec<crate::blob::SerializedBlob>,
}

/// Encoded primary key paired with an opaque serialized record value for
/// read-time key injection on `autoIncrement` stores with an inline `keyPath`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdbWireRecord {
    pub key: EncodedIdbKey,
    pub value: BigBuffer,
    pub blobs: Vec<crate::blob::SerializedBlob>,
}

/// Extracted index key expression sent with `put` / `add`.
///
/// When an `autoIncrement` object store omits its inline primary key
/// (`key: None`), index key-path segments matching that store's `keyPath` emit
/// [`Self::GeneratedPrimaryKey`] (including inside compound [`Self::Array`]
/// keys) so the browser resolves and encodes them atomically once SQLite
/// generates the numeric primary key. Validation, resolution, and `Drop` all
/// run iteratively.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdbWireIndexKey {
    Exact(EncodedIdbKey),
    GeneratedPrimaryKey,
    Array(Vec<IdbWireIndexKey>),
}

impl IdbWireIndexKey {
    /// Validates nesting depth (bounded by [`MAX_KEY_DEPTH`]), canonical
    /// encoded leaves, and cumulative node/byte budget without recursing.
    pub fn validate_within_budget(
        &self,
        total_bytes: &mut usize,
        max_bytes: usize,
    ) -> Result<(), IdbWireError> {
        let mut stack = vec![(0_usize, self)];
        while let Some((depth, node)) = stack.pop() {
            match node {
                Self::Exact(encoded) => {
                    let cost = encoded.as_bytes().len().max(1);
                    *total_bytes = total_bytes
                        .checked_add(cost)
                        .ok_or(IdbWireError::PayloadTooLarge)?;
                    if *total_bytes > max_bytes {
                        return Err(IdbWireError::PayloadTooLarge);
                    }
                    encoded.validate().map_err(|_| IdbWireError::Data)?;
                }
                Self::GeneratedPrimaryKey => {
                    *total_bytes = total_bytes
                        .checked_add(9)
                        .ok_or(IdbWireError::PayloadTooLarge)?;
                    if *total_bytes > max_bytes {
                        return Err(IdbWireError::PayloadTooLarge);
                    }
                }
                Self::Array(items) => {
                    let next_depth = depth.checked_add(1).ok_or(IdbWireError::Data)?;
                    if next_depth > MAX_KEY_DEPTH {
                        return Err(IdbWireError::Data);
                    }
                    *total_bytes = total_bytes
                        .checked_add(2)
                        .ok_or(IdbWireError::PayloadTooLarge)?;
                    if *total_bytes > max_bytes {
                        return Err(IdbWireError::PayloadTooLarge);
                    }
                    for item in items.iter().rev() {
                        stack.push((next_depth, item));
                    }
                }
            }
        }
        Ok(())
    }

    /// Resolves any [`Self::GeneratedPrimaryKey`] leaves into a canonical
    /// [`EncodedIdbKey`]. Pass `None` when the write supplied an explicit key
    /// so unexpected placeholders fail with [`IdbWireError::Data`].
    pub fn resolve(
        &self,
        generated_primary_key: Option<&EncodedIdbKey>,
        max_bytes: usize,
    ) -> Result<EncodedIdbKey, IdbWireError> {
        enum Step<'a> {
            Node(&'a IdbWireIndexKey),
            EndArray,
        }

        if let Self::Exact(encoded) = self {
            if encoded.as_bytes().len() > max_bytes {
                return Err(IdbWireError::PayloadTooLarge);
            }
            encoded.validate().map_err(|_| IdbWireError::Data)?;
            return Ok(encoded.clone());
        }

        let mut out = Vec::new();
        let mut stack = vec![Step::Node(self)];
        let mut depth = 0_usize;
        while let Some(step) = stack.pop() {
            match step {
                Step::EndArray => {
                    depth = depth.saturating_sub(1);
                    if out.len() >= max_bytes {
                        return Err(IdbWireError::PayloadTooLarge);
                    }
                    out.push(TAG_ARRAY_END);
                }
                Step::Node(Self::Exact(encoded)) => {
                    encoded.validate().map_err(|_| IdbWireError::Data)?;
                    let bytes = encoded.as_bytes();
                    let next_len = out
                        .len()
                        .checked_add(bytes.len())
                        .ok_or(IdbWireError::PayloadTooLarge)?;
                    if next_len > max_bytes {
                        return Err(IdbWireError::PayloadTooLarge);
                    }
                    out.extend_from_slice(bytes);
                }
                Step::Node(Self::GeneratedPrimaryKey) => {
                    let pk = generated_primary_key.ok_or(IdbWireError::Data)?;
                    let bytes = pk.as_bytes();
                    let next_len = out
                        .len()
                        .checked_add(bytes.len())
                        .ok_or(IdbWireError::PayloadTooLarge)?;
                    if next_len > max_bytes {
                        return Err(IdbWireError::PayloadTooLarge);
                    }
                    out.extend_from_slice(bytes);
                }
                Step::Node(Self::Array(items)) => {
                    let next_depth = depth.checked_add(1).ok_or(IdbWireError::Data)?;
                    if next_depth > MAX_KEY_DEPTH {
                        return Err(IdbWireError::Data);
                    }
                    if out.len() >= max_bytes {
                        return Err(IdbWireError::PayloadTooLarge);
                    }
                    depth = next_depth;
                    out.push(TAG_ARRAY);
                    stack.push(Step::EndArray);
                    for item in items.iter().rev() {
                        stack.push(Step::Node(item));
                    }
                }
            }
        }
        EncodedIdbKey::from_validated_bytes(out).map_err(|_| IdbWireError::Data)
    }
}

impl Drop for IdbWireIndexKey {
    fn drop(&mut self) {
        let Self::Array(root_items) = self else {
            return;
        };
        if root_items.is_empty() {
            return;
        }
        let mut stack = std::mem::take(root_items);
        while let Some(mut item) = stack.pop() {
            if let Self::Array(ref mut children) = item {
                stack.append(children);
            }
        }
    }
}

/// Extracted index keys targeting one index during `put` / `add`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdbWireIndexKeys {
    pub index_id: i64,
    pub keys: Vec<IdbWireIndexKey>,
}

/// Already-resolved index keys targeting one index during `IDBCursor.update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdbWireResolvedIndexKeys {
    pub index_id: i64,
    pub keys: Vec<EncodedIdbKey>,
}

/// Extracted index keys for one existing record during async index backfill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdbWireIndexBackfillEntry {
    pub primary_key: EncodedIdbKey,
    pub keys: Vec<EncodedIdbKey>,
}

/// Wire query or cursor target (`IDBObjectStore` or `IDBIndex`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum IdbWireQuerySource {
    ObjectStore { store_id: i64 },
    Index { store_id: i64, index_id: i64 },
}

/// Cursor record returned by `OpenCursor`, `CursorAdvance`, or `CursorContinue`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdbWireCursorEntry {
    pub key: EncodedIdbKey,
    pub primary_key: EncodedIdbKey,
    pub value: Option<BigBuffer>,
    pub blobs: Vec<crate::blob::SerializedBlob>,
}

/// Single object-store, index, or cursor operation sent over
/// [`IdbHostRequest::SubmitOp`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdbWireOp {
    CreateObjectStore {
        store_id: i64,
        name: IdbString,
        key_path: Option<IdbKeyPath>,
        auto_increment: bool,
    },
    DeleteObjectStore {
        store_id: i64,
    },
    RenameObjectStore {
        store_id: i64,
        new_name: IdbString,
    },
    CreateIndex {
        store_id: i64,
        index_id: i64,
        name: IdbString,
        key_path: IdbKeyPath,
        unique: bool,
        multi_entry: bool,
    },
    PopulateIndex {
        store_id: i64,
        index_id: i64,
        entries: Vec<IdbWireIndexBackfillEntry>,
    },
    DeleteIndex {
        store_id: i64,
        index_id: i64,
    },
    RenameIndex {
        store_id: i64,
        index_id: i64,
        new_name: IdbString,
    },
    Put {
        store_id: i64,
        key: Option<EncodedIdbKey>,
        value: BigBuffer,
        blobs: Vec<crate::blob::SerializedBlob>,
        index_keys: Vec<IdbWireIndexKeys>,
        no_overwrite: bool,
    },
    Delete {
        store_id: i64,
        range: IdbKeyRange,
    },
    Clear {
        store_id: i64,
    },
    Get {
        source: IdbWireQuerySource,
        range: IdbKeyRange,
    },
    GetKey {
        source: IdbWireQuerySource,
        range: IdbKeyRange,
    },
    GetAll {
        source: IdbWireQuerySource,
        range: IdbKeyRange,
        count: Option<u32>,
    },
    GetAllKeys {
        source: IdbWireQuerySource,
        range: IdbKeyRange,
        count: Option<u32>,
    },
    Count {
        source: IdbWireQuerySource,
        range: IdbKeyRange,
    },
    ScanStoreRecords {
        store_id: i64,
    },
    OpenCursor {
        cursor_id: u64,
        source: IdbWireQuerySource,
        range: IdbKeyRange,
        direction: IdbCursorDirection,
        key_only: bool,
    },
    CursorAdvance {
        cursor_id: u64,
        count: u32,
    },
    CursorContinue {
        cursor_id: u64,
        key: Option<EncodedIdbKey>,
        primary_key: Option<EncodedIdbKey>,
    },
    CursorUpdate {
        cursor_id: u64,
        value: BigBuffer,
        blobs: Vec<crate::blob::SerializedBlob>,
        index_keys: Vec<IdbWireResolvedIndexKeys>,
    },
    CursorDelete {
        cursor_id: u64,
    },
}

/// Successful payload returned inside [`IdbClientEvent::OpResult`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdbWireOpResult {
    Unit,
    Key(EncodedIdbKey),
    OptionalValue(Option<IdbWireValue>),
    OptionalRecord(Option<IdbWireRecord>),
    OptionalKey(Option<EncodedIdbKey>),
    Values(Vec<IdbWireValue>),
    Records(Vec<IdbWireRecord>),
    Keys(Vec<EncodedIdbKey>),
    Count(u64),
    Cursor(Option<IdbWireCursorEntry>),
}

/// Renderer-to-browser IndexedDB request forwarded by `IoThreadHost` directly
/// to the profile's background `indexed_db` thread. A request's
/// `request_id`, and a transaction's `transaction_id`, is its number among
/// the renderer's requests; each ends in its answer or a
/// `RendererMsg::RequestFailed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum IdbHostRequest {
    /// @boundary size=fixed; reply=IdbClientEvent::DatabasesResult; auth=loader-origin
    Databases { source: IdbSource, request_id: u64 },
    /// `Blocked`, `UpgradeNeeded` and its `versionchange` transaction's end
    /// are parts of the answer.
    /// @boundary size=bounded(192KiB); reply=IdbClientEvent::OpenSuccess/OpenError; retain=idb-conn; auth=loader-origin
    Open {
        source: IdbSource,
        request_id: u64,
        name: BoundedIdbName,
        version: Option<u64>,
    },
    /// `Blocked` is a part of the answer.
    /// @boundary size=bounded(192KiB); reply=IdbClientEvent::DeleteSuccess/DeleteError; auth=loader-origin
    DeleteDatabase {
        source: IdbSource,
        request_id: u64,
        name: BoundedIdbName,
    },
    /// @boundary size=fixed; reply=for IdbClientEvent::VersionChange; auth=loader-origin
    AckVersionChange {
        source: IdbSource,
        connection_id: u64,
        request_id: u64,
    },
    CloseConnection {
        source: IdbSource,
        connection_id: u64,
    },
    /// Its end answers it.
    /// @boundary size=bounded(1MiB); reply=IdbClientEvent::TransactionComplete/TransactionAbort; retain=idb-tx; auth=loader-origin
    BeginTransaction {
        source: IdbSource,
        connection_id: u64,
        transaction_id: u64,
        mode: IdbTransactionMode,
        scope: BoundedIdbScope,
    },
    /// Answered by its transaction's abort if that comes first. A
    /// `PopulateIndex` numbered 0 is the renderer's own step, which it
    /// doesn't wait on.
    /// @boundary size=bounded(68MiB); reply=IdbClientEvent::OpResult; retain=idb-tx; auth=loader-origin
    SubmitOp {
        source: IdbSource,
        transaction_id: u64,
        request_id: u64,
        op: BoundedIdbOp,
    },
    CommitTransaction {
        source: IdbSource,
        transaction_id: u64,
    },
    /// @boundary size=bounded(512B); auth=loader-origin
    AbortTransaction {
        source: IdbSource,
        transaction_id: u64,
        error: IdbWireError,
    },
    /// Unregisters one unloaded document scope and aborts its active handles.
    ForgetScope { scope_id: u64 },
    /// Returns in-flight result-window credit to the browser once the renderer
    /// IO thread has read one or more variable-sized [`IdbClientEvent`]s.
    /// @boundary size=fixed; auth=renderer-scope
    AckResults { bytes: u32 },
}

/// Browser-to-renderer asynchronous IndexedDB reply or lifecycle event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum IdbClientEvent {
    /// @boundary size=bounded(4MiB); reply=for IdbHostRequest::Databases; auth=browser->renderer
    DatabasesResult {
        request_id: u64,
        result: Result<BoundedIdbDatabases, IdbWireError>,
    },
    /// @boundary size=fixed; reply=IdbHostRequest::AckVersionChange; auth=browser->renderer
    VersionChange {
        connection_id: u64,
        request_id: u64,
        /// The browser's number for this event, which the renderer's
        /// failure of it names (`RendererHostMsg::RequestFailed`): one that
        /// can't take it has no connection to close, and the browser closes
        /// it for it.
        browser_request_id: u64,
        old_version: u64,
        new_version: Option<u64>,
    },
    /// @boundary size=fixed; reply=for IdbHostRequest::Open/DeleteDatabase; auth=browser->renderer
    Blocked {
        request_id: u64,
        old_version: u64,
        new_version: Option<u64>,
    },
    /// @boundary size=bounded(4MiB); reply=for IdbHostRequest::Open; auth=browser->renderer
    UpgradeNeeded {
        request_id: u64,
        connection_id: u64,
        transaction_id: u64,
        old_version: u64,
        new_version: u64,
        metadata: BoundedIdbMetadata,
    },
    /// @boundary size=bounded(4MiB); reply=for IdbHostRequest::Open; auth=browser->renderer
    OpenSuccess {
        request_id: u64,
        connection_id: u64,
        metadata: BoundedIdbMetadata,
    },
    /// @boundary size=bounded(512B); reply=for IdbHostRequest::Open; auth=browser->renderer
    OpenError {
        request_id: u64,
        error: IdbWireError,
    },
    /// @boundary size=fixed; reply=for IdbHostRequest::DeleteDatabase; auth=browser->renderer
    DeleteSuccess {
        request_id: u64,
        old_version: u64,
    },
    /// @boundary size=bounded(512B); reply=for IdbHostRequest::DeleteDatabase; auth=browser->renderer
    DeleteError {
        request_id: u64,
        error: IdbWireError,
    },
    /// @boundary size=bounded(68MiB); reply=for IdbHostRequest::SubmitOp; auth=browser->renderer
    OpResult {
        transaction_id: u64,
        request_id: u64,
        result: Result<BoundedIdbOpResult, IdbWireError>,
    },
    /// @boundary size=fixed; reply=for IdbHostRequest::BeginTransaction; auth=browser->renderer
    TransactionComplete {
        transaction_id: u64,
    },
    /// @boundary size=bounded(512B); reply=for IdbHostRequest::BeginTransaction; auth=browser->renderer
    TransactionAbort {
        transaction_id: u64,
        error: IdbWireError,
    },
    ConnectionClosed {
        connection_id: u64,
    },
}

impl IdbClientEvent {
    /// Returns the exact wire-payload byte charge counted against the
    /// per-renderer [`IDB_RESULT_WINDOW_BYTES`] flow-control window.
    ///
    /// Both the browser sender and renderer IO-thread receiver call this
    /// function so credit charged on send and credit returned via
    /// [`IdbHostRequest::AckResults`] match 1:1. Fixed-size lifecycle and error
    /// events carry 0 charge.
    #[must_use]
    pub fn window_charge_bytes(&self) -> usize {
        match self {
            Self::OpResult {
                result: Ok(wire), ..
            } => wire.wire_len(),
            Self::OpenSuccess { metadata, .. } | Self::UpgradeNeeded { metadata, .. } => {
                metadata.wire_len()
            }
            Self::DatabasesResult {
                result: Ok(wire), ..
            } => wire.wire_len(),
            Self::OpResult { result: Err(_), .. }
            | Self::DatabasesResult { result: Err(_), .. }
            | Self::VersionChange { .. }
            | Self::Blocked { .. }
            | Self::OpenError { .. }
            | Self::DeleteSuccess { .. }
            | Self::DeleteError { .. }
            | Self::TransactionComplete { .. }
            | Self::TransactionAbort { .. }
            | Self::ConnectionClosed { .. } => 0,
        }
    }
}

fn normalize_zero(value: f64) -> f64 {
    if value == 0.0 { 0.0_f64 } else { value }
}

fn encode_f64(value: f64, out: &mut Vec<u8>) {
    let bits = normalize_zero(value).to_bits();
    let encoded = if (bits >> 63) != 0 {
        !bits
    } else {
        bits ^ (1_u64 << 63)
    };
    out.extend_from_slice(&encoded.to_be_bytes());
}

fn decode_f64(raw: [u8; 8]) -> Result<f64, KeyError> {
    let encoded = u64::from_be_bytes(raw);
    let bits = if (encoded >> 63) != 0 {
        encoded ^ (1_u64 << 63)
    } else {
        !encoded
    };
    // `-0.0` is normalized to `+0.0` during encoding, so reject raw `-0.0`.
    if bits == (1_u64 << 63) {
        return Err(KeyError::InvalidNumber);
    }
    let value = f64::from_bits(bits);
    if value.is_nan() {
        return Err(KeyError::InvalidNumber);
    }
    Ok(value)
}

fn encode_utf16_units(units: &[u16], out: &mut Vec<u8>) {
    for &unit in units {
        if unit <= STRING_SINGLE_BYTE_MAX {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "unit <= 0x00FD so unit + 1 fits in 0x01..=0xFE"
            )]
            let byte = (unit.wrapping_add(1)) as u8;
            out.push(byte);
        } else {
            let [hi, lo] = unit.to_be_bytes();
            out.extend_from_slice(&[STRING_EXTENDED_LEAD, hi, lo]);
        }
    }
}

fn decode_utf16_unit(lead: u8, bytes: &[u8], pos: &mut usize) -> Result<u16, KeyError> {
    if lead < STRING_EXTENDED_LEAD {
        return Ok(u16::from(lead.wrapping_sub(1)));
    }
    let hi = *bytes.get(*pos).ok_or(KeyError::UnexpectedEof)?;
    let next = advance_one(*pos)?;
    let lo = *bytes.get(next).ok_or(KeyError::UnexpectedEof)?;
    *pos = advance_one(next)?;
    let unit = u16::from_be_bytes([hi, lo]);
    if unit <= STRING_SINGLE_BYTE_MAX {
        return Err(KeyError::NonCanonicalString);
    }
    Ok(unit)
}

fn skip_terminated_utf16(bytes: &[u8], pos: &mut usize) -> Result<(), KeyError> {
    loop {
        let lead = *bytes.get(*pos).ok_or(KeyError::UnexpectedEof)?;
        *pos = advance_one(*pos)?;
        if lead == STRING_END {
            return Ok(());
        }
        let _ = decode_utf16_unit(lead, bytes, pos)?;
    }
}

fn read_terminated_utf16(bytes: &[u8], pos: &mut usize) -> Result<IdbString, KeyError> {
    let mut units = Vec::new();
    loop {
        let lead = *bytes.get(*pos).ok_or(KeyError::UnexpectedEof)?;
        *pos = advance_one(*pos)?;
        if lead == STRING_END {
            return Ok(IdbString(units));
        }
        units.push(decode_utf16_unit(lead, bytes, pos)?);
    }
}

fn encode_binary(bytes: &[u8], out: &mut Vec<u8>) {
    out.reserve(bytes.len().saturating_add(2));
    for &byte in bytes {
        if byte == BINARY_ESCAPE {
            out.extend_from_slice(&[BINARY_ESCAPE, BINARY_LITERAL_ZERO_SECOND]);
        } else {
            out.push(byte);
        }
    }
    out.extend_from_slice(&[BINARY_ESCAPE, BINARY_END_SECOND]);
}

fn skip_encoded_binary(bytes: &[u8], pos: &mut usize) -> Result<(), KeyError> {
    loop {
        let byte = *bytes.get(*pos).ok_or(KeyError::UnexpectedEof)?;
        *pos = advance_one(*pos)?;
        if byte == BINARY_ESCAPE {
            let next = *bytes.get(*pos).ok_or(KeyError::UnexpectedEof)?;
            *pos = advance_one(*pos)?;
            match next {
                BINARY_END_SECOND => return Ok(()),
                BINARY_LITERAL_ZERO_SECOND => {}
                _ => return Err(KeyError::InvalidBinaryEscape),
            }
        }
    }
}

fn read_encoded_binary(bytes: &[u8], pos: &mut usize) -> Result<Vec<u8>, KeyError> {
    let mut out = Vec::new();
    loop {
        let byte = *bytes.get(*pos).ok_or(KeyError::UnexpectedEof)?;
        *pos = advance_one(*pos)?;
        if byte == BINARY_ESCAPE {
            let next = *bytes.get(*pos).ok_or(KeyError::UnexpectedEof)?;
            *pos = advance_one(*pos)?;
            match next {
                BINARY_END_SECOND => return Ok(out),
                BINARY_LITERAL_ZERO_SECOND => out.push(0x00),
                _ => return Err(KeyError::InvalidBinaryEscape),
            }
        } else {
            out.push(byte);
        }
    }
}

fn advance_one(pos: usize) -> Result<usize, KeyError> {
    pos.checked_add(1).ok_or(KeyError::UnexpectedEof)
}

fn read_array_4(bytes: &[u8], pos: &mut usize) -> Result<[u8; 4], KeyError> {
    let end = pos.checked_add(4).ok_or(KeyError::UnexpectedEof)?;
    let slice = bytes.get(*pos..end).ok_or(KeyError::UnexpectedEof)?;
    *pos = end;
    slice.try_into().map_err(|_| KeyError::UnexpectedEof)
}

fn read_array_8(bytes: &[u8], pos: &mut usize) -> Result<[u8; 8], KeyError> {
    let end = pos.checked_add(8).ok_or(KeyError::UnexpectedEof)?;
    let slice = bytes.get(*pos..end).ok_or(KeyError::UnexpectedEof)?;
    *pos = end;
    slice.try_into().map_err(|_| KeyError::UnexpectedEof)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(key: IdbKey) -> EncodedIdbKey {
        key.encode().expect("valid key")
    }

    #[test]
    fn key_total_order_matches_encoded_byte_order() {
        let ordered = vec![
            IdbKey::number(f64::NEG_INFINITY).unwrap(),
            IdbKey::number(-1e100).unwrap(),
            IdbKey::number(-1.1).unwrap(),
            IdbKey::number(-f64::MIN_POSITIVE).unwrap(),
            IdbKey::number(0.0).unwrap(),
            IdbKey::number(f64::MIN_POSITIVE).unwrap(),
            IdbKey::number(1.0).unwrap(),
            IdbKey::number(1.01337).unwrap(),
            IdbKey::number(1e100).unwrap(),
            IdbKey::number(f64::INFINITY).unwrap(),
            IdbKey::date(-8.64e15).unwrap(),
            IdbKey::date(-1.0).unwrap(),
            IdbKey::date(0.0).unwrap(),
            IdbKey::date(1.0).unwrap(),
            IdbKey::date(8.64e15).unwrap(),
            IdbKey::from_utf8(""),
            IdbKey::String(IdbString(vec![0x0000])),
            IdbKey::String(IdbString(vec![0x0000, 0x0000])),
            IdbKey::from_utf8("0"),
            IdbKey::from_utf8("A"),
            IdbKey::from_utf8("a"),
            IdbKey::from_utf8("ab"),
            IdbKey::from_utf8("b"),
            IdbKey::String(IdbString(vec![0x00FD])),
            IdbKey::String(IdbString(vec![0x00FE])),
            IdbKey::String(IdbString(vec![0x00FF])),
            IdbKey::String(IdbString(vec![0x0100])),
            IdbKey::from_utf8("中"),
            IdbKey::String(IdbString(vec![0xD800])), // lone lead surrogate
            IdbKey::from_utf8("\u{1D11E}"),          // 0xD834 0xDD1E sorts before 0xE000/0xFFFD
            IdbKey::String(IdbString(vec![0xDC00])), // lone trail surrogate
            IdbKey::String(IdbString(vec![0xE000])),
            IdbKey::from_utf8("\u{FF21}"),
            IdbKey::from_utf8("\u{FFFD}"),
            IdbKey::String(IdbString(vec![0xFFFF])),
            IdbKey::Binary(vec![]),
            IdbKey::Binary(vec![0x00]),
            IdbKey::Binary(vec![0x00, 0x00]),
            IdbKey::Binary(vec![0x00, 0x01]),
            IdbKey::Binary(vec![0x00, 0xFF]),
            IdbKey::Binary(vec![0x01]),
            IdbKey::Binary(vec![0xFF]),
            IdbKey::Array(vec![]),
            IdbKey::Array(vec![IdbKey::number(0.0).unwrap()]),
            IdbKey::Array(vec![
                IdbKey::number(0.0).unwrap(),
                IdbKey::number(0.0).unwrap(),
            ]),
            IdbKey::Array(vec![
                IdbKey::number(0.0).unwrap(),
                IdbKey::Array(vec![IdbKey::number(0.0).unwrap()]),
            ]),
            IdbKey::Array(vec![IdbKey::from_utf8(""), IdbKey::number(1.0).unwrap()]),
            IdbKey::Array(vec![IdbKey::String(IdbString(vec![0x0000]))]),
            IdbKey::Array(vec![IdbKey::Binary(vec![])]),
            IdbKey::Array(vec![IdbKey::Binary(vec![]), IdbKey::number(1.0).unwrap()]),
            IdbKey::Array(vec![IdbKey::Binary(vec![0x00])]),
            IdbKey::Array(vec![
                IdbKey::Binary(vec![0x00]),
                IdbKey::number(1.0).unwrap(),
            ]),
            IdbKey::Array(vec![IdbKey::Binary(vec![0x00, 0x00])]),
            IdbKey::Array(vec![IdbKey::Array(vec![IdbKey::number(0.0).unwrap()])]),
        ];

        let encoded: Vec<EncodedIdbKey> = ordered.iter().map(|k| k.encode().unwrap()).collect();
        for (i, e) in encoded.iter().enumerate() {
            validate_encoded_key(e.as_bytes()).unwrap();
            let decoded = e.decode().unwrap();
            assert_eq!(decoded.compare(&ordered[i]).unwrap(), Ordering::Equal);
            assert_eq!(decoded.encode().unwrap(), *e);
        }
        for i in 0..ordered.len() {
            for j in 0..ordered.len() {
                let expected = i.cmp(&j);
                assert_eq!(
                    ordered[i].compare(&ordered[j]).unwrap(),
                    expected,
                    "{i} vs {j}"
                );
                assert_eq!(encoded[i].cmp(&encoded[j]), expected, "bytes {i} vs {j}");
            }
        }
    }

    #[test]
    fn negative_zero_normalizes_and_raw_negative_zero_rejected() {
        let neg_num = IdbKey::Number(-0.0).encode().unwrap();
        let pos_num = IdbKey::Number(0.0).encode().unwrap();
        assert_eq!(neg_num, pos_num);
        assert_eq!(
            IdbKey::Number(-0.0).compare(&IdbKey::Number(0.0)).unwrap(),
            Ordering::Equal
        );
        assert_eq!(neg_num.as_number(), Some(0.0));
        assert!(neg_num.as_number().unwrap().is_sign_positive());

        let neg_date = IdbKey::Date(-0.0).encode().unwrap();
        let pos_date = IdbKey::Date(0.0).encode().unwrap();
        assert_eq!(neg_date, pos_date);
        assert_eq!(neg_date.as_number(), None);

        let raw_neg_zero = [TAG_NUMBER, 0x7F, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
        assert_eq!(
            validate_encoded_key(&raw_neg_zero),
            Err(KeyError::InvalidNumber)
        );
        assert_eq!(
            decode_key(&raw_neg_zero).unwrap_err(),
            KeyError::InvalidNumber
        );

        let raw_date_neg_zero = [TAG_DATE, 0x7F, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
        assert_eq!(
            validate_encoded_key(&raw_date_neg_zero),
            Err(KeyError::InvalidDate)
        );
        assert_eq!(
            decode_key(&raw_date_neg_zero).unwrap_err(),
            KeyError::InvalidDate
        );
    }

    #[test]
    fn rejects_invalid_scalars_and_malformed_bytes() {
        assert_eq!(
            IdbKey::number(f64::NAN).unwrap_err(),
            KeyError::InvalidNumber
        );
        assert_eq!(
            IdbKey::Number(f64::NAN).encode().unwrap_err(),
            KeyError::InvalidNumber
        );
        assert_eq!(IdbKey::date(f64::NAN).unwrap_err(), KeyError::InvalidDate);
        assert_eq!(
            IdbKey::date(f64::INFINITY).unwrap_err(),
            KeyError::InvalidDate
        );
        assert_eq!(
            IdbKey::Date(f64::NEG_INFINITY).encode().unwrap_err(),
            KeyError::InvalidDate
        );
        assert_eq!(
            IdbKey::Number(1.0).compare(&IdbKey::Array(vec![IdbKey::Number(f64::NAN)])),
            Err(KeyError::InvalidNumber)
        );

        let bad_cases: &[(&[u8], KeyError)] = &[
            (&[], KeyError::UnexpectedEof),
            (&[TAG_ARRAY_END], KeyError::InvalidTag(TAG_ARRAY_END)),
            (&[0x99], KeyError::InvalidTag(0x99)),
            (&[TAG_NUMBER, 0x80, 0x00], KeyError::UnexpectedEof),
            (
                &[TAG_DATE, 0xFF, 0xF0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
                KeyError::InvalidDate,
            ),
            (&[TAG_STRING, 0x42], KeyError::UnexpectedEof),
            (&[TAG_STRING, 0xFF, 0x01], KeyError::UnexpectedEof),
            (
                &[TAG_STRING, 0xFF, 0x00, 0xFD, 0x00],
                KeyError::NonCanonicalString,
            ),
            (&[TAG_BINARY, 0x01], KeyError::UnexpectedEof),
            (&[TAG_BINARY, 0x00], KeyError::UnexpectedEof),
            (
                &[TAG_BINARY, 0x00, 0x02, 0x00, 0x00],
                KeyError::InvalidBinaryEscape,
            ),
            (&[TAG_ARRAY], KeyError::UnexpectedEof),
            (&[TAG_ARRAY, TAG_ARRAY_END, 0x00], KeyError::TrailingBytes),
            (
                &[
                    TAG_NUMBER, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                ],
                KeyError::TrailingBytes,
            ),
        ];
        for (raw, expected) in bad_cases {
            assert_eq!(
                validate_encoded_key(raw),
                Err(expected.clone()),
                "{raw:02x?}"
            );
            assert_eq!(decode_key(raw).unwrap_err(), *expected, "{raw:02x?}");
        }
    }

    #[test]
    fn array_nesting_depth_boundary() {
        let mut at_limit = IdbKey::Number(7.0);
        for _ in 0..MAX_KEY_DEPTH {
            at_limit = IdbKey::Array(vec![at_limit]);
        }
        let encoded = at_limit.encode().unwrap();
        validate_encoded_key(encoded.as_bytes()).unwrap();
        let decoded = encoded.decode().unwrap();
        assert_eq!(decoded.compare(&at_limit).unwrap(), Ordering::Equal);

        let over_limit = IdbKey::Array(vec![at_limit]);
        assert_eq!(over_limit.encode().unwrap_err(), KeyError::DepthExceeded);
        let mut raw_over = vec![TAG_ARRAY; MAX_KEY_DEPTH + 1];
        raw_over.resize((MAX_KEY_DEPTH + 1) * 2, TAG_ARRAY_END);
        assert_eq!(
            validate_encoded_key(&raw_over),
            Err(KeyError::DepthExceeded)
        );
        assert_eq!(decode_key(&raw_over).unwrap_err(), KeyError::DepthExceeded);
    }

    #[test]
    fn idb_string_sortable_encoding_boundaries() {
        let low = IdbString(vec![0x00FD]).encode_sortable();
        assert_eq!(low, vec![0xFE]);
        let high = IdbString(vec![0x00FE]).encode_sortable();
        assert_eq!(high, vec![0xFF, 0x00, 0xFE]);
        assert!(low < high);
        assert_eq!(
            IdbString::decode_sortable(&low).unwrap(),
            IdbString(vec![0x00FD])
        );
        assert_eq!(
            IdbString::decode_sortable(&high).unwrap(),
            IdbString(vec![0x00FE])
        );
        assert_eq!(
            IdbString::decode_sortable(&[0x00]),
            Err(KeyError::NonCanonicalString)
        );
        assert_eq!(
            IdbString::decode_sortable(&[0xFF, 0x00, 0xFD]),
            Err(KeyError::NonCanonicalString)
        );
    }

    #[test]
    fn key_range_bounds_and_contains() {
        let k1 = enc(IdbKey::Number(1.0));
        let k2 = enc(IdbKey::Number(2.0));
        let k3 = enc(IdbKey::Number(3.0));

        assert!(IdbKeyRange::unbounded().contains(&k2));
        let only = IdbKeyRange::only(k2.clone());
        assert!(!only.contains(&k1));
        assert!(only.contains(&k2));
        assert!(!only.contains(&k3));

        let closed = IdbKeyRange::bound(k1.clone(), k3.clone(), false, false).unwrap();
        assert!(closed.contains(&k1) && closed.contains(&k2) && closed.contains(&k3));
        let open = IdbKeyRange::bound(k1.clone(), k3.clone(), true, true).unwrap();
        assert!(!open.contains(&k1) && open.contains(&k2) && !open.contains(&k3));

        assert!(IdbKeyRange::bound(k2.clone(), k2.clone(), false, false).is_some());
        assert!(IdbKeyRange::bound(k2.clone(), k2.clone(), true, false).is_none());
        assert!(IdbKeyRange::bound(k2.clone(), k2.clone(), false, true).is_none());
        assert!(IdbKeyRange::bound(k3, k1.clone(), false, false).is_none());

        let bad_open = IdbKeyRange {
            lower: None,
            upper: Some(k1),
            lower_open: true,
            upper_open: false,
        };
        assert_eq!(bad_open.validate(), Err(KeyRangeError::InvalidBounds));
    }

    #[test]
    fn key_path_validation_and_blob_round_trip() {
        for valid in [
            "",
            "my.key",
            "my.køi",
            "public.key$ya",
            "true.$",
            "my._",
            "delete.a7",
        ] {
            let kp = IdbKeyPath::Single(IdbString::from_utf8(valid));
            assert!(kp.is_valid(), "expected valid: {valid}");
            assert_eq!(kp.is_valid_for_auto_increment(), !valid.is_empty());
            let blob = kp.encode_blob().unwrap();
            assert_eq!(IdbKeyPath::decode_blob(&blob).unwrap(), kp);
        }
        let seq =
            IdbKeyPath::Sequence(vec![IdbString::from_utf8("x"), IdbString::from_utf8("y.z")]);
        assert!(seq.is_valid());
        assert!(!seq.is_valid_for_auto_increment());
        assert_eq!(
            IdbKeyPath::decode_blob(&seq.encode_blob().unwrap()).unwrap(),
            seq
        );

        assert!(!IdbKeyPath::Sequence(vec![]).is_valid());
        assert_eq!(
            IdbKeyPath::Sequence(vec![]).encode_blob(),
            Err(KeyError::InvalidKeyPath)
        );
        for invalid in [
            "j a", ".yo", "yo,lo", "3m", "my.1337", "..yo", "y..o", "y.o.", "m.*", "m/a",
        ] {
            assert!(
                !IdbKeyPath::Single(IdbString::from_utf8(invalid)).is_valid(),
                "expected invalid: {invalid}"
            );
        }
        assert!(!IdbKeyPath::Single(IdbString(vec![0xD800])).is_valid());
    }

    #[test]
    fn key_generator_advancement() {
        assert_eq!(advance_key_generator(1, f64::NEG_INFINITY), 1);
        assert_eq!(advance_key_generator(1, -5.0), 1);
        assert_eq!(advance_key_generator(1, 0.99), 1);
        assert_eq!(advance_key_generator(1, 1.0), 2);
        assert_eq!(advance_key_generator(1, 3.9), 4);
        assert_eq!(advance_key_generator(5, 3.0), 5);
        assert_eq!(
            advance_key_generator(1, (MAX_KEY_GENERATOR_VALUE - 1) as f64),
            MAX_KEY_GENERATOR_VALUE
        );
        assert_eq!(
            advance_key_generator(1, MAX_KEY_GENERATOR_VALUE as f64),
            KEY_GENERATOR_EXHAUSTED
        );
        assert_eq!(
            advance_key_generator(1, f64::INFINITY),
            KEY_GENERATOR_EXHAUSTED
        );
    }

    #[test]
    fn client_event_window_charge_matches_variable_wire_lengths() {
        let op_res =
            BoundedIdbOpResult::try_encode(&IdbWireOpResult::OptionalValue(Some(IdbWireValue {
                value: BigBuffer::from(vec![b'z'; 4_096]),
                blobs: Vec::new(),
            })))
            .unwrap();
        let op_len = op_res.wire_len();
        assert!(op_len >= 4_096);
        assert_eq!(
            IdbClientEvent::OpResult {
                transaction_id: 1,
                request_id: 2,
                result: Ok(op_res),
            }
            .window_charge_bytes(),
            op_len
        );
        assert_eq!(
            IdbClientEvent::OpResult {
                transaction_id: 1,
                request_id: 2,
                result: Err(IdbWireError::NotFound),
            }
            .window_charge_bytes(),
            0
        );

        let meta = BoundedIdbMetadata::try_encode(&IdbDatabaseMetadata {
            name: IdbString::from_utf8("db"),
            version: 1,
            next_store_id: 1,
            next_index_id: 1,
            object_stores: Vec::new(),
        })
        .unwrap();
        let meta_len = meta.wire_len();
        assert!(meta_len > 0);
        assert_eq!(
            IdbClientEvent::OpenSuccess {
                request_id: 1,
                connection_id: 1,
                metadata: meta.clone(),
            }
            .window_charge_bytes(),
            meta_len
        );
        assert_eq!(
            IdbClientEvent::UpgradeNeeded {
                request_id: 1,
                connection_id: 1,
                transaction_id: 2,
                old_version: 0,
                new_version: 1,
                metadata: meta,
            }
            .window_charge_bytes(),
            meta_len
        );

        let dbs = BoundedIdbDatabases::try_encode(&vec![IdbDatabaseInfo {
            name: IdbString::from_utf8("db"),
            version: 1,
        }])
        .unwrap();
        let dbs_len = dbs.wire_len();
        assert!(dbs_len > 0);
        assert_eq!(
            IdbClientEvent::DatabasesResult {
                request_id: 1,
                result: Ok(dbs),
            }
            .window_charge_bytes(),
            dbs_len
        );
        assert_eq!(
            IdbClientEvent::DatabasesResult {
                request_id: 1,
                result: Err(IdbWireError::Security),
            }
            .window_charge_bytes(),
            0
        );
        assert_eq!(
            IdbClientEvent::TransactionComplete { transaction_id: 1 }.window_charge_bytes(),
            0
        );
        assert_eq!(
            IdbClientEvent::ConnectionClosed { connection_id: 1 }.window_charge_bytes(),
            0
        );
    }
}
