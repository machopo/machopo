//! Engine-independent Web Cryptography API core (Chromium's
//! `components/webcrypto`), built strictly on `aws-lc-rs`'s safe API so
//! renderer crypto shares the AWS-LC (BoringSSL fork) library already pulled
//! by TLS without introducing `unsafe` here.

#![forbid(unsafe_code)]
#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "tests"
    )
)]

use std::sync::Arc;

use aws_lc_rs::digest;
use zeroize::Zeroize;

/// Canonical hash algorithms recognized by Web Crypto (`SHA-1`, `SHA-256`,
/// `SHA-384`, `SHA-512`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HashAlgorithm {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl HashAlgorithm {
    /// Matches a Web Crypto digest identifier strictly ASCII case-insensitively
    /// per the "normalize an algorithm" procedure (so e.g. U+212A Kelvin sign
    /// does not fold to `'k'`).
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("SHA-1") {
            Some(Self::Sha1)
        } else if name.eq_ignore_ascii_case("SHA-256") {
            Some(Self::Sha256)
        } else if name.eq_ignore_ascii_case("SHA-384") {
            Some(Self::Sha384)
        } else if name.eq_ignore_ascii_case("SHA-512") {
            Some(Self::Sha512)
        } else {
            None
        }
    }

    /// Canonical Web Crypto algorithm name string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sha1 => "SHA-1",
            Self::Sha256 => "SHA-256",
            Self::Sha384 => "SHA-384",
            Self::Sha512 => "SHA-512",
        }
    }

    fn aws_lc_algorithm(self) -> &'static digest::Algorithm {
        match self {
            Self::Sha1 => &digest::SHA1_FOR_LEGACY_USE_ONLY,
            Self::Sha256 => &digest::SHA256,
            Self::Sha384 => &digest::SHA384,
            Self::Sha512 => &digest::SHA512,
        }
    }
}

/// Web Crypto's `KeyType` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyType {
    Public,
    Private,
    Secret,
}

impl KeyType {
    /// Canonical lowercase `CryptoKey.type` value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
            Self::Secret => "secret",
        }
    }
}

/// Compact bitset of Web Crypto `KeyUsage` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct KeyUsages(u8);

impl KeyUsages {
    pub const EMPTY: Self = Self(0);
    pub const ENCRYPT: Self = Self(1 << 0);
    pub const DECRYPT: Self = Self(1 << 1);
    pub const SIGN: Self = Self(1 << 2);
    pub const VERIFY: Self = Self(1 << 3);
    pub const DERIVE_KEY: Self = Self(1 << 4);
    pub const DERIVE_BITS: Self = Self(1 << 5);
    pub const WRAP_KEY: Self = Self(1 << 6);
    pub const UNWRAP_KEY: Self = Self(1 << 7);

    /// Canonical ordering defined by Web Crypto for `CryptoKey.usages`.
    const CANONICAL: [(Self, &'static str); 8] = [
        (Self::ENCRYPT, "encrypt"),
        (Self::DECRYPT, "decrypt"),
        (Self::SIGN, "sign"),
        (Self::VERIFY, "verify"),
        (Self::DERIVE_KEY, "deriveKey"),
        (Self::DERIVE_BITS, "deriveBits"),
        (Self::WRAP_KEY, "wrapKey"),
        (Self::UNWRAP_KEY, "unwrapKey"),
    ];

    /// Parses a case-sensitive WebIDL `KeyUsage` enum string.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::CANONICAL
            .iter()
            .find_map(|&(flag, label)| (label == name).then_some(flag))
    }

    /// Returns the raw bitmask stored in compact internal fields.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Reconstructs a bitset from raw bits.
    #[must_use]
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits)
    }

    /// Returns the union of `self` and `other`.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Returns whether every usage bit in `other` is present in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Returns whether no usage bits are set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Emits usage strings in the Web Crypto specification's canonical order.
    #[must_use]
    pub fn to_canonical_names(self) -> Vec<&'static str> {
        Self::CANONICAL
            .iter()
            .filter_map(|&(flag, label)| self.contains(flag).then_some(label))
            .collect()
    }
}

/// Normalized `[[algorithm]]` metadata retained on an immutable [`KeyData`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyAlgorithm {
    Aes {
        name: &'static str,
        length: u16,
    },
    Hmac {
        hash: HashAlgorithm,
        length: u32,
    },
    Hkdf,
    Pbkdf2,
    RsaHashed {
        name: &'static str,
        modulus_length: u32,
        public_exponent: Vec<u8>,
        hash: HashAlgorithm,
    },
    Ec {
        name: &'static str,
        named_curve: &'static str,
    },
    Named(&'static str),
}

/// Underlying cryptographic key bytes; wiped with `zeroize` when dropped.
#[derive(Clone)]
pub enum KeyMaterial {
    Secret(Vec<u8>),
}

impl Drop for KeyMaterial {
    fn drop(&mut self) {
        match self {
            Self::Secret(bytes) => bytes.zeroize(),
        }
    }
}

impl std::fmt::Debug for KeyMaterial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Secret(bytes) => f
                .debug_struct("Secret")
                .field("len", &bytes.len())
                .finish_non_exhaustive(),
        }
    }
}

/// Immutable, thread-safe backing data shared by a `dom::CryptoKey` (Blink's
/// `blink::WebCryptoKey`).
#[derive(Debug)]
pub struct KeyData {
    key_type: KeyType,
    extractable: bool,
    algorithm: KeyAlgorithm,
    usages: KeyUsages,
    material: KeyMaterial,
}

impl KeyData {
    /// Constructs an immutable secret `KeyData`.
    #[must_use]
    pub fn new_secret(
        extractable: bool,
        algorithm: KeyAlgorithm,
        usages: KeyUsages,
        bytes: Vec<u8>,
    ) -> Self {
        Self {
            key_type: KeyType::Secret,
            extractable,
            algorithm,
            usages,
            material: KeyMaterial::Secret(bytes),
        }
    }

    #[must_use]
    pub const fn key_type(&self) -> KeyType {
        self.key_type
    }

    #[must_use]
    pub const fn extractable(&self) -> bool {
        self.extractable
    }

    #[must_use]
    pub const fn algorithm(&self) -> &KeyAlgorithm {
        &self.algorithm
    }

    #[must_use]
    pub const fn usages(&self) -> KeyUsages {
        self.usages
    }

    #[must_use]
    pub const fn material(&self) -> &KeyMaterial {
        &self.material
    }
}

/// Exception kind mapped to a WebIDL `TypeError` or `DOMException` when a
/// `SubtleCrypto` promise rejects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CryptoErrorKind {
    Type,
    NotSupported,
    InvalidAccess,
    Data,
    Operation,
    Syntax,
}

impl CryptoErrorKind {
    /// WebIDL `DOMException` name (`None` for JavaScript `TypeError`).
    #[must_use]
    pub const fn dom_exception_name(self) -> Option<&'static str> {
        match self {
            Self::Type => None,
            Self::NotSupported => Some("NotSupportedError"),
            Self::InvalidAccess => Some("InvalidAccessError"),
            Self::Data => Some("DataError"),
            Self::Operation => Some("OperationError"),
            Self::Syntax => Some("SyntaxError"),
        }
    }
}

/// Failure produced during algorithm normalization or off-thread execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CryptoError {
    pub kind: CryptoErrorKind,
    pub message: String,
}

impl CryptoError {
    #[must_use]
    pub fn new(kind: CryptoErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn not_supported(message: impl Into<String>) -> Self {
        Self::new(CryptoErrorKind::NotSupported, message)
    }
}

/// Normalized, self-contained request sent to the renderer's background
/// `CryptoWorker` after synchronous input validation and buffer snapshotting.
#[derive(Debug)]
pub enum CryptoOp {
    Digest {
        algorithm: HashAlgorithm,
        data: Vec<u8>,
    },
}

/// Successful payload returned by [`execute`].
#[derive(Debug)]
pub enum CryptoResult {
    Bytes(Vec<u8>),
    Bool(bool),
    Key(Arc<KeyData>),
    KeyPair {
        public_key: Arc<KeyData>,
        private_key: Arc<KeyData>,
    },
}

/// Identifier-tagged background crypto request handed off by `dom::Dom`.
#[derive(Debug)]
pub struct CryptoJob {
    pub id: u64,
    pub op: CryptoOp,
}

/// Normalizes a digest `AlgorithmIdentifier`'s `name` member.
pub fn normalize_digest_algorithm(name: &str) -> Result<HashAlgorithm, CryptoError> {
    HashAlgorithm::from_name(name).ok_or_else(|| {
        CryptoError::not_supported(format!("SHA: Unrecognized algorithm name '{name}'"))
    })
}

/// Executes a normalized [`CryptoOp`] synchronously (intended to run on the
/// renderer's dedicated lazy `CryptoWorker` thread).
pub fn execute(op: CryptoOp) -> Result<CryptoResult, CryptoError> {
    match op {
        CryptoOp::Digest { algorithm, data } => {
            let out = digest::digest(algorithm.aws_lc_algorithm(), &data);
            Ok(CryptoResult::Bytes(out.as_ref().to_vec()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            use std::fmt::Write as _;
            let _ = write!(out, "{b:02x}");
        }
        out
    }

    #[test]
    fn digest_name_normalization_is_ascii_case_insensitive() {
        assert_eq!(normalize_digest_algorithm("SHA-1"), Ok(HashAlgorithm::Sha1));
        assert_eq!(normalize_digest_algorithm("sha-1"), Ok(HashAlgorithm::Sha1));
        assert_eq!(
            normalize_digest_algorithm("Sha-256"),
            Ok(HashAlgorithm::Sha256)
        );
        assert_eq!(
            normalize_digest_algorithm("sha-384"),
            Ok(HashAlgorithm::Sha384)
        );
        assert_eq!(
            normalize_digest_algorithm("SHA-512"),
            Ok(HashAlgorithm::Sha512)
        );
        assert_eq!(HashAlgorithm::Sha1.as_str(), "SHA-1");
        assert_eq!(HashAlgorithm::Sha256.as_str(), "SHA-256");
        assert_eq!(HashAlgorithm::Sha384.as_str(), "SHA-384");
        assert_eq!(HashAlgorithm::Sha512.as_str(), "SHA-512");
        let err = normalize_digest_algorithm("SHA256").unwrap_err();
        assert_eq!(err.kind, CryptoErrorKind::NotSupported);
        let err = normalize_digest_algorithm("MD5").unwrap_err();
        assert_eq!(err.kind, CryptoErrorKind::NotSupported);
        // U+017F Latin small letter long s must not fold to ASCII 's'.
        let err = normalize_digest_algorithm("\u{017f}ha-256").unwrap_err();
        assert_eq!(err.kind, CryptoErrorKind::NotSupported);
    }

    #[test]
    fn digest_matches_nist_vectors() {
        let cases = [
            (
                HashAlgorithm::Sha1,
                b"" as &[u8],
                "da39a3ee5e6b4b0d3255bfef95601890afd80709",
            ),
            (
                HashAlgorithm::Sha1,
                b"abc",
                "a9993e364706816aba3e25717850c26c9cd0d89d",
            ),
            (
                HashAlgorithm::Sha256,
                b"",
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                HashAlgorithm::Sha256,
                b"abc",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            (
                HashAlgorithm::Sha384,
                b"abc",
                "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7",
            ),
            (
                HashAlgorithm::Sha512,
                b"abc",
                "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
            ),
        ];
        for (algorithm, input, expected) in cases {
            let CryptoResult::Bytes(got) = execute(CryptoOp::Digest {
                algorithm,
                data: input.to_vec(),
            })
            .expect("digest succeeds") else {
                panic!("expected digest bytes");
            };
            assert_eq!(hex(&got), expected, "mismatch for {}", algorithm.as_str());
        }
    }

    #[test]
    fn key_usages_emit_canonical_order_and_round_trip() {
        let combined = KeyUsages::UNWRAP_KEY
            .union(KeyUsages::SIGN)
            .union(KeyUsages::ENCRYPT)
            .union(KeyUsages::SIGN);
        assert!(!combined.is_empty());
        assert!(KeyUsages::EMPTY.is_empty());
        assert!(combined.contains(KeyUsages::SIGN));
        assert!(!combined.contains(KeyUsages::VERIFY));
        assert_eq!(
            combined.to_canonical_names(),
            vec!["encrypt", "sign", "unwrapKey"]
        );
        assert_eq!(KeyUsages::from_bits(combined.bits()), combined);
        assert_eq!(
            KeyUsages::from_name("deriveBits"),
            Some(KeyUsages::DERIVE_BITS)
        );
        assert_eq!(KeyUsages::from_name("Encrypt"), None);
    }

    #[test]
    fn key_data_exposes_metadata_and_redacts_debug() {
        let key = KeyData::new_secret(
            false,
            KeyAlgorithm::Aes {
                name: "AES-GCM",
                length: 256,
            },
            KeyUsages::ENCRYPT.union(KeyUsages::DECRYPT),
            vec![0xaa; 32],
        );
        assert_eq!(key.key_type(), KeyType::Secret);
        assert_eq!(key.key_type().as_str(), "secret");
        assert!(!key.extractable());
        assert_eq!(
            key.algorithm(),
            &KeyAlgorithm::Aes {
                name: "AES-GCM",
                length: 256,
            }
        );
        let debug = format!("{:?}", key.material());
        assert!(!debug.contains("170"));
        assert!(debug.contains("len: 32"));
    }
}
