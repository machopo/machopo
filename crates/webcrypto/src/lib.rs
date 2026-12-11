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

mod jwk;
mod symmetric;

use std::sync::Arc;

use aws_lc_rs::{digest, hkdf, hmac, pbkdf2};
use zeroize::Zeroize;

pub use jwk::{
    JsonWebKey, decode_base64url, encode_base64url, parse_jwk_bytes, serialize_jwk_bytes,
};
pub use symmetric::MAX_GENERATED_HMAC_KEY_BITS;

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

    /// Output digest length in bytes.
    #[must_use]
    pub const fn digest_len_bytes(self) -> usize {
        match self {
            Self::Sha1 => 20,
            Self::Sha256 => 32,
            Self::Sha384 => 48,
            Self::Sha512 => 64,
        }
    }

    /// Compression function block size in bits (default HMAC key length).
    #[must_use]
    pub const fn block_size_bits(self) -> u32 {
        match self {
            Self::Sha1 | Self::Sha256 => 512,
            Self::Sha384 | Self::Sha512 => 1024,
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

    pub(crate) fn aws_lc_hmac(self) -> hmac::Algorithm {
        match self {
            Self::Sha1 => hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
            Self::Sha256 => hmac::HMAC_SHA256,
            Self::Sha384 => hmac::HMAC_SHA384,
            Self::Sha512 => hmac::HMAC_SHA512,
        }
    }

    pub(crate) fn aws_lc_hkdf(self) -> hkdf::Algorithm {
        match self {
            Self::Sha1 => hkdf::HKDF_SHA1_FOR_LEGACY_USE_ONLY,
            Self::Sha256 => hkdf::HKDF_SHA256,
            Self::Sha384 => hkdf::HKDF_SHA384,
            Self::Sha512 => hkdf::HKDF_SHA512,
        }
    }

    pub(crate) fn aws_lc_pbkdf2(self) -> pbkdf2::Algorithm {
        match self {
            Self::Sha1 => pbkdf2::PBKDF2_HMAC_SHA1,
            Self::Sha256 => pbkdf2::PBKDF2_HMAC_SHA256,
            Self::Sha384 => pbkdf2::PBKDF2_HMAC_SHA384,
            Self::Sha512 => pbkdf2::PBKDF2_HMAC_SHA512,
        }
    }
}

/// Supported symmetric AES modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AesAlgorithm {
    Ctr,
    Cbc,
    Gcm,
    Kw,
}

impl AesAlgorithm {
    /// Matches an AES mode name strictly ASCII case-insensitively.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("AES-CTR") {
            Some(Self::Ctr)
        } else if name.eq_ignore_ascii_case("AES-CBC") {
            Some(Self::Cbc)
        } else if name.eq_ignore_ascii_case("AES-GCM") {
            Some(Self::Gcm)
        } else if name.eq_ignore_ascii_case("AES-KW") {
            Some(Self::Kw)
        } else {
            None
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ctr => "AES-CTR",
            Self::Cbc => "AES-CBC",
            Self::Gcm => "AES-GCM",
            Self::Kw => "AES-KW",
        }
    }
}

/// Web Crypto's `KeyFormat` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyFormat {
    Raw,
    Pkcs8,
    Spki,
    Jwk,
}

impl KeyFormat {
    /// Parses a case-sensitive WebIDL `KeyFormat` enum string.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "raw" => Some(Self::Raw),
            "pkcs8" => Some(Self::Pkcs8),
            "spki" => Some(Self::Spki),
            "jwk" => Some(Self::Jwk),
            _ => None,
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

impl KeyAlgorithm {
    /// Canonical Web Crypto algorithm name recorded on the key.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Aes { name, .. }
            | Self::RsaHashed { name, .. }
            | Self::Ec { name, .. }
            | Self::Named(name) => name,
            Self::Hmac { .. } => "HMAC",
            Self::Hkdf => "HKDF",
            Self::Pbkdf2 => "PBKDF2",
        }
    }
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

/// Normalized algorithm parameters for `encrypt`, `decrypt`, `wrapKey`, and `unwrapKey`.
#[derive(Debug, Clone)]
pub enum EncryptAlgorithm {
    AesGcm {
        iv: Vec<u8>,
        additional_data: Vec<u8>,
        tag_length: Option<u8>,
    },
    AesCbc {
        iv: Vec<u8>,
    },
    AesCtr {
        counter: Vec<u8>,
        length: u8,
    },
    AesKw,
}

impl EncryptAlgorithm {
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::AesGcm { .. } => "AES-GCM",
            Self::AesCbc { .. } => "AES-CBC",
            Self::AesCtr { .. } => "AES-CTR",
            Self::AesKw => "AES-KW",
        }
    }
}

/// Normalized algorithm identifier for `sign` and `verify`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignAlgorithm {
    Hmac,
}

/// Normalized parameters for `generateKey`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenerateAlgorithm {
    Aes {
        algorithm: AesAlgorithm,
        length: u16,
    },
    Hmac {
        hash: HashAlgorithm,
        length: Option<u32>,
    },
}

/// Normalized parameters for `deriveBits` and `deriveKey`'s base algorithm.
#[derive(Debug, Clone)]
pub enum DeriveAlgorithm {
    Hkdf {
        hash: HashAlgorithm,
        salt: Vec<u8>,
        info: Vec<u8>,
    },
    Pbkdf2 {
        hash: HashAlgorithm,
        salt: Vec<u8>,
        iterations: u32,
    },
}

impl DeriveAlgorithm {
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Hkdf { .. } => "HKDF",
            Self::Pbkdf2 { .. } => "PBKDF2",
        }
    }
}

/// Normalized `derivedKeyType` parameter for `deriveKey`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DerivedKeyAlgorithm {
    Aes {
        algorithm: AesAlgorithm,
        length: u16,
    },
    Hmac {
        hash: HashAlgorithm,
        length: Option<u32>,
    },
    Hkdf,
    Pbkdf2,
}

/// Normalized algorithm parameters for `importKey` and `unwrapKey`'s target key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportAlgorithm {
    Aes(AesAlgorithm),
    Hmac {
        hash: HashAlgorithm,
        length: Option<u32>,
    },
    Hkdf,
    Pbkdf2,
}

/// Converted `(BufferSource or JsonWebKey)` payload supplied to `importKey`.
#[derive(Debug, Clone)]
pub enum ImportKeyData {
    Bytes(Vec<u8>),
    Jwk(Box<JsonWebKey>),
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

    #[must_use]
    pub fn invalid_access(message: impl Into<String>) -> Self {
        Self::new(CryptoErrorKind::InvalidAccess, message)
    }

    #[must_use]
    pub fn data(message: impl Into<String>) -> Self {
        Self::new(CryptoErrorKind::Data, message)
    }

    #[must_use]
    pub fn operation(message: impl Into<String>) -> Self {
        Self::new(CryptoErrorKind::Operation, message)
    }

    #[must_use]
    pub fn syntax(message: impl Into<String>) -> Self {
        Self::new(CryptoErrorKind::Syntax, message)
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
    Encrypt {
        algorithm: EncryptAlgorithm,
        key: Arc<KeyData>,
        data: Vec<u8>,
    },
    Decrypt {
        algorithm: EncryptAlgorithm,
        key: Arc<KeyData>,
        data: Vec<u8>,
    },
    Sign {
        algorithm: SignAlgorithm,
        key: Arc<KeyData>,
        data: Vec<u8>,
    },
    Verify {
        algorithm: SignAlgorithm,
        key: Arc<KeyData>,
        signature: Vec<u8>,
        data: Vec<u8>,
    },
    GenerateKey {
        algorithm: GenerateAlgorithm,
        extractable: bool,
        usages: KeyUsages,
    },
    DeriveBits {
        algorithm: DeriveAlgorithm,
        base_key: Arc<KeyData>,
        length: Option<u32>,
    },
    DeriveKey {
        algorithm: DeriveAlgorithm,
        base_key: Arc<KeyData>,
        derived_key_type: DerivedKeyAlgorithm,
        extractable: bool,
        usages: KeyUsages,
    },
    ImportKey {
        format: KeyFormat,
        data: ImportKeyData,
        algorithm: ImportAlgorithm,
        extractable: bool,
        usages: KeyUsages,
    },
    ExportKey {
        format: KeyFormat,
        key: Arc<KeyData>,
    },
    WrapKey {
        format: KeyFormat,
        key: Arc<KeyData>,
        wrapping_key: Arc<KeyData>,
        wrap_algorithm: EncryptAlgorithm,
    },
    UnwrapKey {
        format: KeyFormat,
        wrapped_key: Vec<u8>,
        unwrapping_key: Arc<KeyData>,
        unwrap_algorithm: EncryptAlgorithm,
        unwrapped_key_algorithm: ImportAlgorithm,
        extractable: bool,
        usages: KeyUsages,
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
    Jwk(Box<JsonWebKey>),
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
        CryptoOp::Encrypt {
            algorithm,
            key,
            data,
        } => symmetric::encrypt(algorithm, &key, data),
        CryptoOp::Decrypt {
            algorithm,
            key,
            data,
        } => symmetric::decrypt(algorithm, &key, data),
        CryptoOp::Sign {
            algorithm,
            key,
            data,
        } => symmetric::sign(algorithm, &key, &data),
        CryptoOp::Verify {
            algorithm,
            key,
            signature,
            data,
        } => symmetric::verify(algorithm, &key, &signature, &data),
        CryptoOp::GenerateKey {
            algorithm,
            extractable,
            usages,
        } => symmetric::generate_key(algorithm, extractable, usages),
        CryptoOp::DeriveBits {
            algorithm,
            base_key,
            length,
        } => symmetric::derive_bits(algorithm, &base_key, length),
        CryptoOp::DeriveKey {
            algorithm,
            base_key,
            derived_key_type,
            extractable,
            usages,
        } => symmetric::derive_key(algorithm, &base_key, derived_key_type, extractable, usages),
        CryptoOp::ImportKey {
            format,
            data,
            algorithm,
            extractable,
            usages,
        } => symmetric::import_key(format, data, algorithm, extractable, usages),
        CryptoOp::ExportKey { format, key } => symmetric::export_key(format, &key),
        CryptoOp::WrapKey {
            format,
            key,
            wrapping_key,
            wrap_algorithm,
        } => symmetric::wrap_key(format, &key, &wrapping_key, wrap_algorithm),
        CryptoOp::UnwrapKey {
            format,
            wrapped_key,
            unwrapping_key,
            unwrap_algorithm,
            unwrapped_key_algorithm,
            extractable,
            usages,
        } => symmetric::unwrap_key(
            format,
            wrapped_key,
            &unwrapping_key,
            unwrap_algorithm,
            unwrapped_key_algorithm,
            extractable,
            usages,
        ),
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

    fn unhex(s: &str) -> Vec<u8> {
        s.as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    fn import_raw(
        algorithm: ImportAlgorithm,
        bytes: &[u8],
        extractable: bool,
        usages: KeyUsages,
    ) -> Arc<KeyData> {
        let CryptoResult::Key(key) = execute(CryptoOp::ImportKey {
            format: KeyFormat::Raw,
            data: ImportKeyData::Bytes(bytes.to_vec()),
            algorithm,
            extractable,
            usages,
        })
        .expect("import raw") else {
            panic!("expected key");
        };
        key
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
        assert_eq!(
            normalize_digest_algorithm("SHA256").unwrap_err().kind,
            CryptoErrorKind::NotSupported
        );
        assert_eq!(
            normalize_digest_algorithm("MD5").unwrap_err().kind,
            CryptoErrorKind::NotSupported
        );
        assert_eq!(
            normalize_digest_algorithm("\u{017f}ha-256")
                .unwrap_err()
                .kind,
            CryptoErrorKind::NotSupported
        );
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
        let debug = format!("{:?}", key.material());
        assert!(!debug.contains("170"));
        assert!(debug.contains("len: 32"));
    }

    #[test]
    fn aes_ctr_wraps_only_rightmost_length_bits_and_enforces_block_limit() {
        let raw_key = [0x2bu8; 16];
        let key = import_raw(
            ImportAlgorithm::Aes(AesAlgorithm::Ctr),
            &raw_key,
            false,
            KeyUsages::ENCRYPT.union(KeyUsages::DECRYPT),
        );
        // length = 1 allows at most 2 blocks (32 bytes): counter toggles bit 0 only,
        // leaving the upper 127 bits (ending in 0xfe) untouched.
        let initial = unhex("aabbccddeeff001122334455667788ff");
        let wrapped = unhex("aabbccddeeff001122334455667788fe");
        let CryptoResult::Bytes(two_blocks) = execute(CryptoOp::Encrypt {
            algorithm: EncryptAlgorithm::AesCtr {
                counter: initial.clone(),
                length: 1,
            },
            key: Arc::clone(&key),
            data: vec![0u8; 32],
        })
        .expect("2 blocks fit in 1-bit counter") else {
            panic!("expected bytes");
        };
        let CryptoResult::Bytes(block0) = execute(CryptoOp::Encrypt {
            algorithm: EncryptAlgorithm::AesCtr {
                counter: initial.clone(),
                length: 128,
            },
            key: Arc::clone(&key),
            data: vec![0u8; 16],
        })
        .unwrap() else {
            panic!("expected bytes");
        };
        let CryptoResult::Bytes(block1) = execute(CryptoOp::Encrypt {
            algorithm: EncryptAlgorithm::AesCtr {
                counter: wrapped,
                length: 128,
            },
            key: Arc::clone(&key),
            data: vec![0u8; 16],
        })
        .unwrap() else {
            panic!("expected bytes");
        };
        assert_eq!(&two_blocks[..16], block0.as_slice());
        assert_eq!(&two_blocks[16..], block1.as_slice());

        // 33 bytes requires 3 blocks > 2^1 -> OperationError.
        let err = execute(CryptoOp::Encrypt {
            algorithm: EncryptAlgorithm::AesCtr {
                counter: initial.clone(),
                length: 1,
            },
            key: Arc::clone(&key),
            data: vec![0u8; 33],
        })
        .unwrap_err();
        assert_eq!(err.kind, CryptoErrorKind::Operation);

        // Full 128-bit counter wrap from 0xff..ff -> 0x00..00.
        let max_counter = [0xffu8; 16];
        let CryptoResult::Bytes(ct128) = execute(CryptoOp::Encrypt {
            algorithm: EncryptAlgorithm::AesCtr {
                counter: max_counter.to_vec(),
                length: 128,
            },
            key: Arc::clone(&key),
            data: vec![0u8; 32],
        })
        .unwrap() else {
            panic!("expected bytes");
        };
        let CryptoResult::Bytes(zero_block) = execute(CryptoOp::Encrypt {
            algorithm: EncryptAlgorithm::AesCtr {
                counter: vec![0u8; 16],
                length: 128,
            },
            key: Arc::clone(&key),
            data: vec![0u8; 16],
        })
        .unwrap() else {
            panic!("expected bytes");
        };
        assert_eq!(&ct128[16..], zero_block.as_slice());

        // length 0 and 129 are invalid.
        for bad_len in [0u8, 129] {
            let err = execute(CryptoOp::Encrypt {
                algorithm: EncryptAlgorithm::AesCtr {
                    counter: initial.clone(),
                    length: bad_len,
                },
                key: Arc::clone(&key),
                data: vec![1],
            })
            .unwrap_err();
            assert_eq!(err.kind, CryptoErrorKind::Operation);
        }
    }

    #[test]
    fn aes_gcm_cbc_and_kw_vectors_and_limits() {
        let key_bytes = unhex("000102030405060708090a0b0c0d0e0f");
        // RFC 3394 128-bit KEK test vector.
        let kek = import_raw(
            ImportAlgorithm::Aes(AesAlgorithm::Kw),
            &key_bytes,
            false,
            KeyUsages::WRAP_KEY.union(KeyUsages::UNWRAP_KEY),
        );
        let target = import_raw(
            ImportAlgorithm::Aes(AesAlgorithm::Gcm),
            &unhex("00112233445566778899aabbccddeeff"),
            true,
            KeyUsages::ENCRYPT.union(KeyUsages::DECRYPT),
        );
        let CryptoResult::Bytes(wrapped) = execute(CryptoOp::WrapKey {
            format: KeyFormat::Raw,
            key: Arc::clone(&target),
            wrapping_key: Arc::clone(&kek),
            wrap_algorithm: EncryptAlgorithm::AesKw,
        })
        .unwrap() else {
            panic!("expected wrapped bytes");
        };
        assert_eq!(
            hex(&wrapped),
            "1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5"
        );
        // AES-KW rejects direct encrypt.
        assert_eq!(
            execute(CryptoOp::Encrypt {
                algorithm: EncryptAlgorithm::AesKw,
                key: Arc::clone(&kek),
                data: vec![0u8; 16],
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::NotSupported
        );

        // AES-GCM 12-byte IV / 128-bit tag round-trip, tamper detection, and 1A limits.
        let iv = vec![3u8; 12];
        let CryptoResult::Bytes(mut ct) = execute(CryptoOp::Encrypt {
            algorithm: EncryptAlgorithm::AesGcm {
                iv: iv.clone(),
                additional_data: b"aad".to_vec(),
                tag_length: Some(128),
            },
            key: Arc::clone(&target),
            data: b"secret".to_vec(),
        })
        .unwrap() else {
            panic!("expected ciphertext");
        };
        let CryptoResult::Bytes(pt) = execute(CryptoOp::Decrypt {
            algorithm: EncryptAlgorithm::AesGcm {
                iv: iv.clone(),
                additional_data: b"aad".to_vec(),
                tag_length: None,
            },
            key: Arc::clone(&target),
            data: ct.clone(),
        })
        .unwrap() else {
            panic!("expected plaintext");
        };
        assert_eq!(pt, b"secret");
        ct[0] ^= 1;
        assert_eq!(
            execute(CryptoOp::Decrypt {
                algorithm: EncryptAlgorithm::AesGcm {
                    iv,
                    additional_data: b"aad".to_vec(),
                    tag_length: None,
                },
                key: Arc::clone(&target),
                data: ct,
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::Operation
        );
        assert_eq!(
            execute(CryptoOp::Encrypt {
                algorithm: EncryptAlgorithm::AesGcm {
                    iv: vec![0u8; 16],
                    additional_data: Vec::new(),
                    tag_length: None,
                },
                key: Arc::clone(&target),
                data: Vec::new(),
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::NotSupported
        );
        assert_eq!(
            execute(CryptoOp::Encrypt {
                algorithm: EncryptAlgorithm::AesGcm {
                    iv: vec![0u8; 12],
                    additional_data: Vec::new(),
                    tag_length: Some(96),
                },
                key: Arc::clone(&target),
                data: Vec::new(),
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::NotSupported
        );
        assert_eq!(
            execute(CryptoOp::Encrypt {
                algorithm: EncryptAlgorithm::AesGcm {
                    iv: vec![0u8; 12],
                    additional_data: Vec::new(),
                    tag_length: Some(95),
                },
                key: Arc::clone(&target),
                data: Vec::new(),
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::Operation
        );

        // AES-KW rejects inputs shorter than 16 bytes or not divisible by 8 bytes.
        for bad_len in [8usize, 17] {
            let short = import_raw(
                ImportAlgorithm::Hmac {
                    hash: HashAlgorithm::Sha256,
                    length: None,
                },
                &vec![1u8; bad_len],
                true,
                KeyUsages::SIGN,
            );
            assert_eq!(
                execute(CryptoOp::WrapKey {
                    format: KeyFormat::Raw,
                    key: short,
                    wrapping_key: Arc::clone(&kek),
                    wrap_algorithm: EncryptAlgorithm::AesKw,
                })
                .unwrap_err()
                .kind,
                CryptoErrorKind::Operation
            );
        }

        // generateKey checks disallowed usages before invalid length, and empty usages after.
        assert_eq!(
            execute(CryptoOp::GenerateKey {
                algorithm: GenerateAlgorithm::Aes {
                    algorithm: AesAlgorithm::Gcm,
                    length: 64,
                },
                extractable: false,
                usages: KeyUsages::EMPTY,
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::Operation
        );
        assert_eq!(
            execute(CryptoOp::GenerateKey {
                algorithm: GenerateAlgorithm::Aes {
                    algorithm: AesAlgorithm::Gcm,
                    length: 64,
                },
                extractable: false,
                usages: KeyUsages::SIGN,
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::Syntax
        );
        assert_eq!(
            execute(CryptoOp::GenerateKey {
                algorithm: GenerateAlgorithm::Aes {
                    algorithm: AesAlgorithm::Gcm,
                    length: 128,
                },
                extractable: false,
                usages: KeyUsages::EMPTY,
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::Syntax
        );

        // AES-GCM checks short ciphertext against tagLength before rejecting non-128-bit tags.
        assert_eq!(
            execute(CryptoOp::Decrypt {
                algorithm: EncryptAlgorithm::AesGcm {
                    iv: vec![0u8; 12],
                    additional_data: Vec::new(),
                    tag_length: Some(32),
                },
                key: Arc::clone(&target),
                data: vec![0u8; 3],
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::Operation
        );

        // AES-GCM rejects wrong AAD.
        let CryptoResult::Bytes(aad_ct) = execute(CryptoOp::Encrypt {
            algorithm: EncryptAlgorithm::AesGcm {
                iv: vec![4u8; 12],
                additional_data: b"right".to_vec(),
                tag_length: Some(128),
            },
            key: Arc::clone(&target),
            data: b"msg".to_vec(),
        })
        .unwrap() else {
            panic!("expected ciphertext");
        };
        assert_eq!(
            execute(CryptoOp::Decrypt {
                algorithm: EncryptAlgorithm::AesGcm {
                    iv: vec![4u8; 12],
                    additional_data: b"wrong".to_vec(),
                    tag_length: Some(128),
                },
                key: Arc::clone(&target),
                data: aad_ct,
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::Operation
        );

        // AES-192 is rejected with OperationError.
        assert_eq!(
            execute(CryptoOp::GenerateKey {
                algorithm: GenerateAlgorithm::Aes {
                    algorithm: AesAlgorithm::Gcm,
                    length: 192,
                },
                extractable: true,
                usages: KeyUsages::ENCRYPT,
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::Operation
        );

        // AES-CBC round-trip and bad padding rejection.
        let cbc_key = import_raw(
            ImportAlgorithm::Aes(AesAlgorithm::Cbc),
            &key_bytes,
            false,
            KeyUsages::ENCRYPT.union(KeyUsages::DECRYPT),
        );
        let cbc_iv = vec![9u8; 16];
        let CryptoResult::Bytes(mut cbc_ct) = execute(CryptoOp::Encrypt {
            algorithm: EncryptAlgorithm::AesCbc { iv: cbc_iv.clone() },
            key: Arc::clone(&cbc_key),
            data: b"hello cbc".to_vec(),
        })
        .unwrap() else {
            panic!("expected ciphertext");
        };
        let CryptoResult::Bytes(cbc_pt) = execute(CryptoOp::Decrypt {
            algorithm: EncryptAlgorithm::AesCbc { iv: cbc_iv.clone() },
            key: Arc::clone(&cbc_key),
            data: cbc_ct.clone(),
        })
        .unwrap() else {
            panic!("expected plaintext");
        };
        assert_eq!(cbc_pt, b"hello cbc");
        *cbc_ct.last_mut().unwrap() ^= 0xff;
        assert_eq!(
            execute(CryptoOp::Decrypt {
                algorithm: EncryptAlgorithm::AesCbc { iv: cbc_iv },
                key: cbc_key,
                data: cbc_ct,
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::Operation
        );
    }

    #[test]
    fn hmac_bit_length_hkdf_and_pbkdf2_vectors() {
        // Non-byte-aligned HMAC length = 12 matches 2-byte input, rejects 1- or 3-byte input.
        let key = import_raw(
            ImportAlgorithm::Hmac {
                hash: HashAlgorithm::Sha256,
                length: Some(12),
            },
            &[0xab, 0xcd],
            true,
            KeyUsages::SIGN.union(KeyUsages::VERIFY),
        );
        assert_eq!(
            key.algorithm(),
            &KeyAlgorithm::Hmac {
                hash: HashAlgorithm::Sha256,
                length: 12,
            }
        );
        for bad_bits in [0u32, 8, 17] {
            assert_eq!(
                execute(CryptoOp::ImportKey {
                    format: KeyFormat::Raw,
                    data: ImportKeyData::Bytes(vec![0xab, 0xcd]),
                    algorithm: ImportAlgorithm::Hmac {
                        hash: HashAlgorithm::Sha256,
                        length: Some(bad_bits),
                    },
                    extractable: true,
                    usages: KeyUsages::SIGN,
                })
                .unwrap_err()
                .kind,
                CryptoErrorKind::Data
            );
        }
        assert_eq!(
            execute(CryptoOp::GenerateKey {
                algorithm: GenerateAlgorithm::Hmac {
                    hash: HashAlgorithm::Sha256,
                    length: Some(MAX_GENERATED_HMAC_KEY_BITS + 1),
                },
                extractable: true,
                usages: KeyUsages::SIGN,
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::Operation
        );

        // RFC 5869 HKDF-SHA256 Test Case 1.
        let ikm = import_raw(
            ImportAlgorithm::Hkdf,
            &unhex("0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b"),
            false,
            KeyUsages::DERIVE_BITS,
        );
        let CryptoResult::Bytes(okm) = execute(CryptoOp::DeriveBits {
            algorithm: DeriveAlgorithm::Hkdf {
                hash: HashAlgorithm::Sha256,
                salt: unhex("000102030405060708090a0b0c"),
                info: unhex("f0f1f2f3f4f5f6f7f8f9"),
            },
            base_key: Arc::clone(&ikm),
            length: Some(42 * 8),
        })
        .unwrap() else {
            panic!("expected okm");
        };
        assert_eq!(
            hex(&okm),
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
        );
        // HKDF rejects exportKey with NotSupportedError before checking extractable,
        // accepts 0 derived bits, and rejects null, non-multiple-of-8, and > 255 * digest_len.
        assert_eq!(
            execute(CryptoOp::ExportKey {
                format: KeyFormat::Raw,
                key: Arc::clone(&ikm),
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::NotSupported
        );
        let CryptoResult::Bytes(empty_okm) = execute(CryptoOp::DeriveBits {
            algorithm: DeriveAlgorithm::Hkdf {
                hash: HashAlgorithm::Sha256,
                salt: Vec::new(),
                info: Vec::new(),
            },
            base_key: Arc::clone(&ikm),
            length: Some(0),
        })
        .unwrap() else {
            panic!("expected empty bytes");
        };
        assert!(empty_okm.is_empty());
        for bad_len in [None, Some(7), Some(255 * 32 * 8 + 8)] {
            assert_eq!(
                execute(CryptoOp::DeriveBits {
                    algorithm: DeriveAlgorithm::Hkdf {
                        hash: HashAlgorithm::Sha256,
                        salt: Vec::new(),
                        info: Vec::new(),
                    },
                    base_key: Arc::clone(&ikm),
                    length: bad_len,
                })
                .unwrap_err()
                .kind,
                CryptoErrorKind::Operation
            );
        }

        // RFC 6070 PBKDF2-HMAC-SHA1 test vector (password="password", salt="salt", c=1, dkLen=20).
        let pw = import_raw(
            ImportAlgorithm::Pbkdf2,
            b"password",
            false,
            KeyUsages::DERIVE_BITS,
        );
        let CryptoResult::Bytes(dk) = execute(CryptoOp::DeriveBits {
            algorithm: DeriveAlgorithm::Pbkdf2 {
                hash: HashAlgorithm::Sha1,
                salt: b"salt".to_vec(),
                iterations: 1,
            },
            base_key: Arc::clone(&pw),
            length: Some(160),
        })
        .unwrap() else {
            panic!("expected derived key bytes");
        };
        assert_eq!(hex(&dk), "0c60c80f961f0e71f3a9b524af6012062fe037a6");
        assert_eq!(
            execute(CryptoOp::DeriveBits {
                algorithm: DeriveAlgorithm::Pbkdf2 {
                    hash: HashAlgorithm::Sha1,
                    salt: b"salt".to_vec(),
                    iterations: 0,
                },
                base_key: pw,
                length: Some(160),
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::Operation
        );
    }

    #[test]
    fn jwk_rejects_padding_duplicate_key_ops_and_wrong_json_types() {
        assert_eq!(
            decode_base64url("AAAA=", "k").unwrap_err().kind,
            CryptoErrorKind::Data
        );
        assert_eq!(
            decode_base64url("AA AA", "k").unwrap_err().kind,
            CryptoErrorKind::Data
        );
        assert_eq!(
            parse_jwk_bytes(br#"{"kty":"oct","ext":"true"}"#)
                .unwrap_err()
                .kind,
            CryptoErrorKind::Data
        );
        assert_eq!(
            parse_jwk_bytes(b"\xef\xbb\xbf{\"kty\":\"oct\"}")
                .unwrap_err()
                .kind,
            CryptoErrorKind::Data
        );
        let base_k = Some(encode_base64url(&[1u8; 16]));
        for bad_jwk in [
            JsonWebKey {
                kty: Some("oct".into()),
                k: base_k.clone(),
                key_ops: Some(vec!["encrypt".into(), "encrypt".into()]),
                ..Default::default()
            },
            JsonWebKey {
                kty: Some("oct".into()),
                k: base_k.clone(),
                ext: Some(false),
                ..Default::default()
            },
            JsonWebKey {
                kty: Some("oct".into()),
                k: base_k.clone(),
                use_: Some("sig".into()),
                ..Default::default()
            },
            JsonWebKey {
                kty: Some("oct".into()),
                k: base_k,
                key_ops: Some(vec!["decrypt".into()]),
                ..Default::default()
            },
        ] {
            assert_eq!(
                execute(CryptoOp::ImportKey {
                    format: KeyFormat::Jwk,
                    data: ImportKeyData::Jwk(Box::new(bad_jwk)),
                    algorithm: ImportAlgorithm::Aes(AesAlgorithm::Gcm),
                    extractable: true,
                    usages: KeyUsages::ENCRYPT,
                })
                .unwrap_err()
                .kind,
                CryptoErrorKind::Data
            );
        }
    }
}
