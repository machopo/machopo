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

mod asn1;
mod asymmetric;
mod jwk;
mod serialize;
mod symmetric;

use std::sync::Arc;

use aws_lc_rs::{digest, hkdf, hmac, pbkdf2};
use zeroize::Zeroize;

pub use jwk::{
    JsonWebKey, RsaOtherPrimesInfo, decode_base64url, encode_base64url, parse_jwk_bytes,
    serialize_jwk_bytes,
};
pub use serialize::{EncodedKey, decode_key_data, encode_key_data};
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

/// Supported asymmetric RSA algorithms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RsaAlgorithm {
    RsassaPkcs1v15,
    RsaPss,
    RsaOaep,
}

impl RsaAlgorithm {
    /// Matches an RSA Web Crypto algorithm name strictly ASCII case-insensitively.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("RSASSA-PKCS1-v1_5") {
            Some(Self::RsassaPkcs1v15)
        } else if name.eq_ignore_ascii_case("RSA-PSS") {
            Some(Self::RsaPss)
        } else if name.eq_ignore_ascii_case("RSA-OAEP") {
            Some(Self::RsaOaep)
        } else {
            None
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RsassaPkcs1v15 => "RSASSA-PKCS1-v1_5",
            Self::RsaPss => "RSA-PSS",
            Self::RsaOaep => "RSA-OAEP",
        }
    }
}

/// Supported NIST prime elliptic curves (matched case-sensitively per Web Crypto).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EcCurve {
    P256,
    P384,
    P521,
}

impl EcCurve {
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "P-256" => Some(Self::P256),
            "P-384" => Some(Self::P384),
            "P-521" => Some(Self::P521),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::P256 => "P-256",
            Self::P384 => "P-384",
            Self::P521 => "P-521",
        }
    }
}

/// Supported NIST elliptic-curve algorithms (`ECDSA`, `ECDH`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EcAlgorithm {
    Ecdsa,
    Ecdh,
}

impl EcAlgorithm {
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("ECDSA") {
            Some(Self::Ecdsa)
        } else if name.eq_ignore_ascii_case("ECDH") {
            Some(Self::Ecdh)
        } else {
            None
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ecdsa => "ECDSA",
            Self::Ecdh => "ECDH",
        }
    }
}

/// Supported Curve25519 algorithms (`Ed25519`, `X25519`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OkpAlgorithm {
    Ed25519,
    X25519,
}

impl OkpAlgorithm {
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("Ed25519") {
            Some(Self::Ed25519)
        } else if name.eq_ignore_ascii_case("X25519") {
            Some(Self::X25519)
        } else {
            None
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ed25519 => "Ed25519",
            Self::X25519 => "X25519",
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

/// Underlying cryptographic key bytes; secret and private material are wiped
/// with `zeroize` when dropped.
#[derive(Clone)]
pub enum KeyMaterial {
    Secret(Vec<u8>),
    RsaPublic { n: Vec<u8>, e: Vec<u8> },
    RsaPrivatePkcs8(Vec<u8>),
    EcPublic(Vec<u8>),
    EcPrivate { d: Vec<u8>, public_point: Vec<u8> },
    OkpPublic([u8; 32]),
    OkpPrivate { seed: [u8; 32], public: [u8; 32] },
}

impl Drop for KeyMaterial {
    fn drop(&mut self) {
        match self {
            Self::Secret(bytes) | Self::RsaPrivatePkcs8(bytes) => bytes.zeroize(),
            Self::EcPrivate { d, .. } => d.zeroize(),
            Self::OkpPrivate { seed, .. } => seed.zeroize(),
            Self::RsaPublic { .. } | Self::EcPublic(_) | Self::OkpPublic(_) => {}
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
            Self::RsaPublic { n, e } => f
                .debug_struct("RsaPublic")
                .field("n_len", &n.len())
                .field("e_len", &e.len())
                .finish(),
            Self::RsaPrivatePkcs8(bytes) => f
                .debug_struct("RsaPrivatePkcs8")
                .field("len", &bytes.len())
                .finish_non_exhaustive(),
            Self::EcPublic(bytes) => f
                .debug_struct("EcPublic")
                .field("len", &bytes.len())
                .finish(),
            Self::EcPrivate { d, .. } => f
                .debug_struct("EcPrivate")
                .field("d_len", &d.len())
                .finish_non_exhaustive(),
            Self::OkpPublic(_) => f.debug_struct("OkpPublic").field("len", &32).finish(),
            Self::OkpPrivate { .. } => f
                .debug_struct("OkpPrivate")
                .field("len", &32)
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

    /// Constructs an immutable public `KeyData`.
    #[must_use]
    pub fn new_public(
        extractable: bool,
        algorithm: KeyAlgorithm,
        usages: KeyUsages,
        material: KeyMaterial,
    ) -> Self {
        Self {
            key_type: KeyType::Public,
            extractable,
            algorithm,
            usages,
            material,
        }
    }

    /// Constructs an immutable private `KeyData`.
    #[must_use]
    pub fn new_private(
        extractable: bool,
        algorithm: KeyAlgorithm,
        usages: KeyUsages,
        material: KeyMaterial,
    ) -> Self {
        Self {
            key_type: KeyType::Private,
            extractable,
            algorithm,
            usages,
            material,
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
    RsaOaep {
        label: Vec<u8>,
    },
}

impl EncryptAlgorithm {
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::AesGcm { .. } => "AES-GCM",
            Self::AesCbc { .. } => "AES-CBC",
            Self::AesCtr { .. } => "AES-CTR",
            Self::AesKw => "AES-KW",
            Self::RsaOaep { .. } => "RSA-OAEP",
        }
    }
}

/// Normalized algorithm identifier for `sign` and `verify`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignAlgorithm {
    Hmac,
    RsassaPkcs1v15,
    RsaPss { salt_length: u32 },
    Ecdsa { hash: HashAlgorithm },
    Ed25519,
}

impl SignAlgorithm {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Hmac => "HMAC",
            Self::RsassaPkcs1v15 => "RSASSA-PKCS1-v1_5",
            Self::RsaPss { .. } => "RSA-PSS",
            Self::Ecdsa { .. } => "ECDSA",
            Self::Ed25519 => "Ed25519",
        }
    }
}

/// Normalized parameters for `generateKey`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GenerateAlgorithm {
    Aes {
        algorithm: AesAlgorithm,
        length: u16,
    },
    Hmac {
        hash: HashAlgorithm,
        length: Option<u32>,
    },
    RsaHashed {
        algorithm: RsaAlgorithm,
        modulus_length: u32,
        public_exponent: Vec<u8>,
        hash: HashAlgorithm,
    },
    Ec {
        algorithm: EcAlgorithm,
        named_curve: String,
    },
    Okp(OkpAlgorithm),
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
    Ecdh {
        public: Arc<KeyData>,
    },
    X25519 {
        public: Arc<KeyData>,
    },
}

impl DeriveAlgorithm {
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Hkdf { .. } => "HKDF",
            Self::Pbkdf2 { .. } => "PBKDF2",
            Self::Ecdh { .. } => "ECDH",
            Self::X25519 { .. } => "X25519",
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportAlgorithm {
    Aes(AesAlgorithm),
    Hmac {
        hash: HashAlgorithm,
        length: Option<u32>,
    },
    Hkdf,
    Pbkdf2,
    RsaHashed {
        algorithm: RsaAlgorithm,
        hash: HashAlgorithm,
    },
    Ec {
        algorithm: EcAlgorithm,
        named_curve: String,
    },
    Okp(OkpAlgorithm),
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

/// `data`'s digest by `algorithm`, on the calling thread: for what needs
/// one at once and is short (an inline script's or style's, which a
/// Content Security Policy hash source is compared with: Blink's
/// `ComputeDigest`), not `crypto.subtle`'s, which [`execute`] runs off the
/// main thread.
#[must_use]
pub fn digest(algorithm: HashAlgorithm, data: &[u8]) -> Vec<u8> {
    digest::digest(algorithm.aws_lc_algorithm(), data)
        .as_ref()
        .to_vec()
}

/// Executes a normalized [`CryptoOp`] synchronously (intended to run on the
/// renderer's dedicated lazy `CryptoWorker` thread).
pub fn execute(op: CryptoOp) -> Result<CryptoResult, CryptoError> {
    match op {
        CryptoOp::Digest { algorithm, data } => {
            Ok(CryptoResult::Bytes(self::digest(algorithm, &data)))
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
        let (chunks, rem) = s.as_bytes().as_chunks::<2>();
        assert!(rem.is_empty(), "odd-length hex string: {s}");
        chunks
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
            assert_eq!(
                hex(&digest(algorithm, input)),
                expected,
                "the synchronous digest, for {}",
                algorithm.as_str()
            );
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

    #[test]
    fn asn1_rejects_non_canonical_der_and_forbidden_parameters() {
        let valid_okp = asn1::encode_okp_spki(asn1::OID_ED25519, &[7u8; 32]);
        assert_eq!(
            asn1::parse_okp_spki(&valid_okp, asn1::OID_ED25519).unwrap(),
            [7u8; 32]
        );
        // Trailing byte after complete SPKI.
        let mut with_trailing = valid_okp.clone();
        with_trailing.push(0);
        assert_eq!(
            asn1::parse_okp_spki(&with_trailing, asn1::OID_ED25519)
                .unwrap_err()
                .kind,
            CryptoErrorKind::Data
        );
        // Indefinite length SEQUENCE.
        assert_eq!(
            asn1::parse_okp_spki(&[0x30, 0x80, 0x00, 0x00], asn1::OID_ED25519)
                .unwrap_err()
                .kind,
            CryptoErrorKind::Data
        );
        // Long-form length encoding a valid short body (`0x81, 0x2a`).
        let mut non_minimal_short = vec![0x30, 0x81, u8::try_from(valid_okp.len() - 2).unwrap()];
        non_minimal_short.extend_from_slice(&valid_okp[2..]);
        assert_eq!(
            asn1::parse_okp_spki(&non_minimal_short, asn1::OID_ED25519)
                .unwrap_err()
                .kind,
            CryptoErrorKind::Data
        );
        // Multi-byte length with redundant leading zero wrapping a valid >127-byte RSA SPKI body.
        let sample_spki = asn1::encode_rsa_spki(&vec![0x81u8; 256], &[1, 0, 1]);
        let body = &sample_spki[4..];
        let body_len = u16::try_from(body.len()).unwrap().to_be_bytes();
        let mut bad_len = vec![0x30, 0x83, 0x00, body_len[0], body_len[1]];
        bad_len.extend_from_slice(body);
        assert_eq!(
            asn1::parse_rsa_spki(&bad_len).err().unwrap().kind,
            CryptoErrorKind::Data
        );
        // BIT STRING with non-zero unused-bits octet (index 11 in canonical Ed25519 SPKI).
        let mut bad_unused = valid_okp.clone();
        assert_eq!(bad_unused[9], 0x03);
        assert_eq!(bad_unused[11], 0x00);
        bad_unused[11] = 1;
        assert_eq!(
            asn1::parse_okp_spki(&bad_unused, asn1::OID_ED25519)
                .unwrap_err()
                .kind,
            CryptoErrorKind::Data
        );
        // Ed25519 SPKI carrying forbidden NULL parameter.
        let mut with_null = vec![
            0x30, 0x2c, 0x30, 0x07, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x05, 0x00, 0x03, 0x21, 0x00,
        ];
        with_null.extend_from_slice(&[7u8; 32]);
        assert_eq!(
            asn1::parse_okp_spki(&with_null, asn1::OID_ED25519)
                .unwrap_err()
                .kind,
            CryptoErrorKind::Data
        );
        // PKCS#8 v1 (version = 0) with forbidden `[1]` implicit publicKey.
        let mut v1_with_pub = vec![
            0x30, 0x51, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22,
            0x04, 0x20,
        ];
        v1_with_pub.extend_from_slice(&[3u8; 32]);
        v1_with_pub.extend_from_slice(&[0x81, 0x21, 0x00]);
        v1_with_pub.extend_from_slice(&[4u8; 32]);
        assert_eq!(
            asn1::parse_okp_pkcs8(&v1_with_pub, asn1::OID_ED25519)
                .err()
                .unwrap()
                .kind,
            CryptoErrorKind::Data
        );
        // Negative RSA INTEGER and redundant leading-zero INTEGER.
        let neg_int = [
            0x30, 0x1a, 0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01,
            0x01, 0x05, 0x00, 0x03, 0x09, 0x00, 0x30, 0x06, 0x02, 0x01, 0x80, 0x02, 0x01, 0x03,
        ];
        assert_eq!(
            asn1::parse_rsa_spki(&neg_int).err().unwrap().kind,
            CryptoErrorKind::Data
        );
        let pad_int = [
            0x30, 0x1b, 0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01,
            0x01, 0x05, 0x00, 0x03, 0x0a, 0x00, 0x30, 0x07, 0x02, 0x02, 0x00, 0x01, 0x02, 0x01,
            0x03,
        ];
        assert_eq!(
            asn1::parse_rsa_spki(&pad_int).err().unwrap().kind,
            CryptoErrorKind::Data
        );
        // RSA SPKI omitting required NULL AlgorithmIdentifier parameter.
        let rsa_no_null = [
            0x30, 0x18, 0x30, 0x0b, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01,
            0x01, 0x03, 0x09, 0x00, 0x30, 0x06, 0x02, 0x01, 0x05, 0x02, 0x01, 0x03,
        ];
        assert_eq!(
            asn1::parse_rsa_spki(&rsa_no_null).err().unwrap().kind,
            CryptoErrorKind::Data
        );
        // ECDSA P1363-to-DER trims leading zeros, pads MSB >= 0x80, and rejects bad lengths.
        assert!(asn1::ecdsa_p1363_to_der(&[1u8; 3], 2).is_none());
        let der = asn1::ecdsa_p1363_to_der(&[0x00, 0x81, 0x00, 0x05], 2).unwrap();
        assert_eq!(
            der,
            vec![0x30, 0x07, 0x02, 0x02, 0x00, 0x81, 0x02, 0x01, 0x05]
        );
    }

    #[test]
    fn ec_and_okp_round_trip_cross_hash_verify_truncation_and_small_order() {
        // ECDSA P-256 generate, sign/verify, wrong length -> false, cross-hash verify routed via ASN.1.
        let CryptoResult::KeyPair {
            public_key: ec_pub,
            private_key: ec_priv,
        } = execute(CryptoOp::GenerateKey {
            algorithm: GenerateAlgorithm::Ec {
                algorithm: EcAlgorithm::Ecdsa,
                named_curve: "P-256".into(),
            },
            extractable: true,
            usages: KeyUsages::SIGN.union(KeyUsages::VERIFY),
        })
        .unwrap()
        else {
            panic!("expected key pair");
        };
        assert!(ec_pub.extractable());
        assert_eq!(
            execute(CryptoOp::ExportKey {
                format: KeyFormat::Pkcs8,
                key: Arc::clone(&ec_pub),
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::InvalidAccess
        );
        let CryptoResult::Bytes(sig) = execute(CryptoOp::Sign {
            algorithm: SignAlgorithm::Ecdsa {
                hash: HashAlgorithm::Sha256,
            },
            key: Arc::clone(&ec_priv),
            data: b"ecdsa-msg".to_vec(),
        })
        .unwrap() else {
            panic!("expected signature");
        };
        assert_eq!(sig.len(), 64);
        assert!(matches!(
            execute(CryptoOp::Verify {
                algorithm: SignAlgorithm::Ecdsa {
                    hash: HashAlgorithm::Sha256,
                },
                key: Arc::clone(&ec_pub),
                signature: sig,
                data: b"ecdsa-msg".to_vec(),
            })
            .unwrap(),
            CryptoResult::Bool(true)
        ));
        assert!(matches!(
            execute(CryptoOp::Verify {
                algorithm: SignAlgorithm::Ecdsa {
                    hash: HashAlgorithm::Sha256,
                },
                key: Arc::clone(&ec_pub),
                signature: vec![0u8; 63],
                data: b"ecdsa-msg".to_vec(),
            })
            .unwrap(),
            CryptoResult::Bool(false)
        ));
        // Cross-hash verify (P-256 + SHA-384) is supported via ASN.1 conversion (returns false, not NotSupportedError).
        assert!(matches!(
            execute(CryptoOp::Verify {
                algorithm: SignAlgorithm::Ecdsa {
                    hash: HashAlgorithm::Sha384,
                },
                key: Arc::clone(&ec_pub),
                signature: vec![1u8; 64],
                data: b"ecdsa-msg".to_vec(),
            })
            .unwrap(),
            CryptoResult::Bool(false)
        ));
        // Cross-hash sign (P-256 + SHA-384) reports NotSupportedError.
        assert_eq!(
            execute(CryptoOp::Sign {
                algorithm: SignAlgorithm::Ecdsa {
                    hash: HashAlgorithm::Sha384,
                },
                key: ec_priv,
                data: b"ecdsa-msg".to_vec(),
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::NotSupported
        );

        // ECDH compressed raw public key canonicalizes back to uncompressed, and deriveBits masks trailing bits.
        let CryptoResult::KeyPair {
            public_key: a_pub,
            private_key: a_priv,
        } = execute(CryptoOp::GenerateKey {
            algorithm: GenerateAlgorithm::Ec {
                algorithm: EcAlgorithm::Ecdh,
                named_curve: "P-256".into(),
            },
            extractable: true,
            usages: KeyUsages::DERIVE_BITS,
        })
        .unwrap()
        else {
            panic!("expected key pair");
        };
        let CryptoResult::Bytes(raw_pub) = execute(CryptoOp::ExportKey {
            format: KeyFormat::Raw,
            key: Arc::clone(&a_pub),
        })
        .unwrap() else {
            panic!("expected raw bytes");
        };
        let mut compressed = vec![if raw_pub[64] & 1 == 0 { 0x02 } else { 0x03 }];
        compressed.extend_from_slice(&raw_pub[1..33]);
        let CryptoResult::Key(reimported) = execute(CryptoOp::ImportKey {
            format: KeyFormat::Raw,
            data: ImportKeyData::Bytes(compressed),
            algorithm: ImportAlgorithm::Ec {
                algorithm: EcAlgorithm::Ecdh,
                named_curve: "P-256".into(),
            },
            extractable: true,
            usages: KeyUsages::EMPTY,
        })
        .unwrap() else {
            panic!("expected key");
        };
        let CryptoResult::Bytes(full_secret) = execute(CryptoOp::DeriveBits {
            algorithm: DeriveAlgorithm::Ecdh { public: reimported },
            base_key: Arc::clone(&a_priv),
            length: None,
        })
        .unwrap() else {
            panic!("expected bytes");
        };
        assert_eq!(full_secret.len(), 32);
        let (byte_idx, low_mask) = full_secret
            .iter()
            .enumerate()
            .find_map(|(idx, &b)| (b & 0x07 != 0).then_some((idx, 0xf8u8)))
            .expect("random 32-byte ECDH secret has a nonzero low 3-bit nibble");
        let cut_bits = u32::try_from(byte_idx * 8 + 5).unwrap();
        let CryptoResult::Bytes(truncated) = execute(CryptoOp::DeriveBits {
            algorithm: DeriveAlgorithm::Ecdh { public: a_pub },
            base_key: a_priv,
            length: Some(cut_bits),
        })
        .unwrap() else {
            panic!("expected bytes");
        };
        let mut expected_trunc = full_secret[..=byte_idx].to_vec();
        expected_trunc[byte_idx] &= low_mask;
        assert_eq!(truncated, expected_trunc);

        // Ed25519 exports alg = "Ed25519" and rejects small-order public key A (case 1) and R (case 2).
        let small_order_pub =
            unhex("c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac03fa");
        let small_order_sig = unhex(
            "f7badec5b8abeaf699583992219b7b223f1df3fbbea919844e3f7c554a43dd43\
             a5bb704786be79fc476f91d3f3f89b03984d8068dcf1bb7dfc6637b45450ac04",
        );
        let small_order_msg =
            unhex("9bd9f44f4dcc75bd531b56b2cd280b0bb38fc1cd6d1230e14861d861de092e79");
        let small_key = import_raw(
            ImportAlgorithm::Okp(OkpAlgorithm::Ed25519),
            &small_order_pub,
            true,
            KeyUsages::VERIFY,
        );
        assert!(matches!(
            execute(CryptoOp::Verify {
                algorithm: SignAlgorithm::Ed25519,
                key: Arc::clone(&small_key),
                signature: small_order_sig,
                data: small_order_msg,
            })
            .unwrap(),
            CryptoResult::Bool(false)
        ));
        let mixed_order_pub =
            unhex("f7badec5b8abeaf699583992219b7b223f1df3fbbea919844e3f7c554a43dd43");
        let small_r_sig = unhex(
            "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac03fa\
             8c4bd45aecaca5b24fb97bc10ac27ac8751a7dfe1baff8b953ec9f5833ca260e",
        );
        let small_r_msg = unhex("aebf3f2601a0c8c5d39cc7d8911642f740b78168218da8471772b35f9d35b9ab");
        let mixed_key = import_raw(
            ImportAlgorithm::Okp(OkpAlgorithm::Ed25519),
            &mixed_order_pub,
            false,
            KeyUsages::VERIFY,
        );
        assert!(matches!(
            execute(CryptoOp::Verify {
                algorithm: SignAlgorithm::Ed25519,
                key: mixed_key,
                signature: small_r_sig,
                data: small_r_msg,
            })
            .unwrap(),
            CryptoResult::Bool(false)
        ));
        let CryptoResult::Jwk(ed_jwk) = execute(CryptoOp::ExportKey {
            format: KeyFormat::Jwk,
            key: small_key,
        })
        .unwrap() else {
            panic!("expected jwk");
        };
        assert_eq!(ed_jwk.alg.as_deref(), Some("Ed25519"));

        // X25519 rejects the all-zero low-order peer secret with OperationError and omits JWK alg.
        let CryptoResult::KeyPair {
            public_key: x_pub,
            private_key: x_priv,
        } = execute(CryptoOp::GenerateKey {
            algorithm: GenerateAlgorithm::Okp(OkpAlgorithm::X25519),
            extractable: true,
            usages: KeyUsages::DERIVE_BITS,
        })
        .unwrap()
        else {
            panic!("expected key pair");
        };
        let zero_peer = import_raw(
            ImportAlgorithm::Okp(OkpAlgorithm::X25519),
            &[0u8; 32],
            false,
            KeyUsages::EMPTY,
        );
        assert_eq!(
            execute(CryptoOp::DeriveBits {
                algorithm: DeriveAlgorithm::X25519 { public: zero_peer },
                base_key: x_priv,
                length: Some(256),
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::Operation
        );
        let CryptoResult::Jwk(x_jwk) = execute(CryptoOp::ExportKey {
            format: KeyFormat::Jwk,
            key: x_pub,
        })
        .unwrap() else {
            panic!("expected jwk");
        };
        assert_eq!(x_jwk.alg, None);
    }

    #[test]
    fn rsa_oaep_pkcs1_pss_and_import_validation_rules() {
        let CryptoResult::KeyPair {
            public_key: oaep_pub,
            private_key: oaep_priv,
        } = execute(CryptoOp::GenerateKey {
            algorithm: GenerateAlgorithm::RsaHashed {
                algorithm: RsaAlgorithm::RsaOaep,
                modulus_length: 2048,
                public_exponent: vec![0x01, 0x00, 0x01],
                hash: HashAlgorithm::Sha256,
            },
            extractable: true,
            usages: KeyUsages::ENCRYPT.union(KeyUsages::DECRYPT),
        })
        .unwrap()
        else {
            panic!("expected rsa key pair");
        };
        let CryptoResult::Bytes(ct) = execute(CryptoOp::Encrypt {
            algorithm: EncryptAlgorithm::RsaOaep {
                label: b"ctx".to_vec(),
            },
            key: Arc::clone(&oaep_pub),
            data: b"secret-rsa".to_vec(),
        })
        .unwrap() else {
            panic!("expected ciphertext");
        };
        let CryptoResult::Bytes(pt) = execute(CryptoOp::Decrypt {
            algorithm: EncryptAlgorithm::RsaOaep {
                label: b"ctx".to_vec(),
            },
            key: Arc::clone(&oaep_priv),
            data: ct.clone(),
        })
        .unwrap() else {
            panic!("expected plaintext");
        };
        assert_eq!(pt, b"secret-rsa");
        assert_eq!(
            execute(CryptoOp::Decrypt {
                algorithm: EncryptAlgorithm::RsaOaep {
                    label: b"other".to_vec(),
                },
                key: Arc::clone(&oaep_priv),
                data: ct,
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::Operation
        );
        // Export PKCS#8 and SPKI to reuse the same 2048-bit key with RSA-PSS and RSASSA-PKCS1-v1_5.
        let CryptoResult::Bytes(pkcs8) = execute(CryptoOp::ExportKey {
            format: KeyFormat::Pkcs8,
            key: oaep_priv,
        })
        .unwrap() else {
            panic!("expected pkcs8");
        };
        let CryptoResult::Bytes(spki) = execute(CryptoOp::ExportKey {
            format: KeyFormat::Spki,
            key: Arc::clone(&oaep_pub),
        })
        .unwrap() else {
            panic!("expected spki");
        };
        assert_eq!(
            execute(CryptoOp::ExportKey {
                format: KeyFormat::Raw,
                key: oaep_pub,
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::NotSupported
        );
        let CryptoResult::Key(pss_priv) = execute(CryptoOp::ImportKey {
            format: KeyFormat::Pkcs8,
            data: ImportKeyData::Bytes(pkcs8.clone()),
            algorithm: ImportAlgorithm::RsaHashed {
                algorithm: RsaAlgorithm::RsaPss,
                hash: HashAlgorithm::Sha256,
            },
            extractable: true,
            usages: KeyUsages::SIGN,
        })
        .unwrap() else {
            panic!("expected key");
        };
        let CryptoResult::Key(pss_pub) = execute(CryptoOp::ImportKey {
            format: KeyFormat::Spki,
            data: ImportKeyData::Bytes(spki),
            algorithm: ImportAlgorithm::RsaHashed {
                algorithm: RsaAlgorithm::RsaPss,
                hash: HashAlgorithm::Sha256,
            },
            extractable: true,
            usages: KeyUsages::VERIFY,
        })
        .unwrap() else {
            panic!("expected key");
        };
        let CryptoResult::Bytes(pss_sig) = execute(CryptoOp::Sign {
            algorithm: SignAlgorithm::RsaPss { salt_length: 32 },
            key: Arc::clone(&pss_priv),
            data: b"pss".to_vec(),
        })
        .unwrap() else {
            panic!("expected sig");
        };
        assert!(matches!(
            execute(CryptoOp::Verify {
                algorithm: SignAlgorithm::RsaPss { salt_length: 32 },
                key: pss_pub,
                signature: pss_sig,
                data: b"pss".to_vec(),
            })
            .unwrap(),
            CryptoResult::Bool(true)
        ));
        assert_eq!(
            execute(CryptoOp::Sign {
                algorithm: SignAlgorithm::RsaPss { salt_length: 16 },
                key: Arc::clone(&pss_priv),
                data: b"pss".to_vec(),
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::NotSupported
        );
        assert_eq!(
            execute(CryptoOp::Sign {
                algorithm: SignAlgorithm::RsaPss { salt_length: 300 },
                key: pss_priv,
                data: b"pss".to_vec(),
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::Operation
        );
        // SHA-1 PKCS#1 key import succeeds (3-3A); signing reports NotSupportedError.
        let CryptoResult::Key(sha1_priv) = execute(CryptoOp::ImportKey {
            format: KeyFormat::Pkcs8,
            data: ImportKeyData::Bytes(pkcs8.clone()),
            algorithm: ImportAlgorithm::RsaHashed {
                algorithm: RsaAlgorithm::RsassaPkcs1v15,
                hash: HashAlgorithm::Sha1,
            },
            extractable: false,
            usages: KeyUsages::SIGN,
        })
        .unwrap() else {
            panic!("expected key");
        };
        assert_eq!(
            execute(CryptoOp::Sign {
                algorithm: SignAlgorithm::RsassaPkcs1v15,
                key: sha1_priv,
                data: b"msg".to_vec(),
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::NotSupported
        );
        // generateKey validation: even exponent -> OperationError, e=3 -> NotSupportedError,
        // empty private usages -> SyntaxError, 1024-bit import -> NotSupportedError.
        assert_eq!(
            execute(CryptoOp::GenerateKey {
                algorithm: GenerateAlgorithm::RsaHashed {
                    algorithm: RsaAlgorithm::RsassaPkcs1v15,
                    modulus_length: 1024,
                    public_exponent: vec![2],
                    hash: HashAlgorithm::Sha256,
                },
                extractable: false,
                usages: KeyUsages::SIGN,
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::Operation
        );
        assert_eq!(
            execute(CryptoOp::GenerateKey {
                algorithm: GenerateAlgorithm::RsaHashed {
                    algorithm: RsaAlgorithm::RsassaPkcs1v15,
                    modulus_length: 2048,
                    public_exponent: vec![3],
                    hash: HashAlgorithm::Sha256,
                },
                extractable: false,
                usages: KeyUsages::SIGN,
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::NotSupported
        );
        assert_eq!(
            execute(CryptoOp::GenerateKey {
                algorithm: GenerateAlgorithm::RsaHashed {
                    algorithm: RsaAlgorithm::RsassaPkcs1v15,
                    modulus_length: 2048,
                    public_exponent: vec![1, 0, 1],
                    hash: HashAlgorithm::Sha256,
                },
                extractable: false,
                usages: KeyUsages::VERIFY,
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::Syntax
        );
        let mut small_n = vec![0x80u8];
        small_n.resize(128, 1);
        let small_spki = asn1::encode_rsa_spki(&small_n, &[1, 0, 1]);
        assert_eq!(
            execute(CryptoOp::ImportKey {
                format: KeyFormat::Spki,
                data: ImportKeyData::Bytes(small_spki),
                algorithm: ImportAlgorithm::RsaHashed {
                    algorithm: RsaAlgorithm::RsassaPkcs1v15,
                    hash: HashAlgorithm::Sha256,
                },
                extractable: false,
                usages: KeyUsages::VERIFY,
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::NotSupported
        );
        // Base64urlUInt with redundant leading zero fails with DataError.
        let bad_uint = JsonWebKey {
            kty: Some("RSA".into()),
            n: Some(encode_base64url(&[0, 1])),
            e: Some(encode_base64url(&[1, 0, 1])),
            ..Default::default()
        };
        assert_eq!(
            execute(CryptoOp::ImportKey {
                format: KeyFormat::Jwk,
                data: ImportKeyData::Jwk(Box::new(bad_uint)),
                algorithm: ImportAlgorithm::RsaHashed {
                    algorithm: RsaAlgorithm::RsassaPkcs1v15,
                    hash: HashAlgorithm::Sha256,
                },
                extractable: false,
                usages: KeyUsages::VERIFY,
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::Data
        );
        // RSA private JWK carrying `oth` (on an otherwise complete valid key) fails with DataError.
        let CryptoResult::Key(valid_rsa_priv) = execute(CryptoOp::ImportKey {
            format: KeyFormat::Pkcs8,
            data: ImportKeyData::Bytes(pkcs8.clone()),
            algorithm: ImportAlgorithm::RsaHashed {
                algorithm: RsaAlgorithm::RsassaPkcs1v15,
                hash: HashAlgorithm::Sha256,
            },
            extractable: true,
            usages: KeyUsages::SIGN,
        })
        .unwrap() else {
            panic!("expected key");
        };
        let CryptoResult::Jwk(mut with_oth) = execute(CryptoOp::ExportKey {
            format: KeyFormat::Jwk,
            key: valid_rsa_priv,
        })
        .unwrap() else {
            panic!("expected jwk");
        };
        with_oth.oth = Some(Vec::new());
        assert_eq!(
            execute(CryptoOp::ImportKey {
                format: KeyFormat::Jwk,
                data: ImportKeyData::Jwk(with_oth),
                algorithm: ImportAlgorithm::RsaHashed {
                    algorithm: RsaAlgorithm::RsassaPkcs1v15,
                    hash: HashAlgorithm::Sha256,
                },
                extractable: false,
                usages: KeyUsages::SIGN,
            })
            .unwrap_err()
            .kind,
            CryptoErrorKind::Data
        );
    }

    #[test]
    fn key_data_binary_serialization_round_trips_and_rejects_corruption() {
        let assert_round_trip = |key: &KeyData| -> Vec<u8> {
            let encoded = encode_key_data(key).expect("encode key");
            let debug = format!("{encoded:?}");
            assert!(debug.contains("EncodedKey"));
            assert!(debug.contains(&encoded.as_ref().len().to_string()));
            let decoded = decode_key_data(encoded.as_ref()).expect("decode key");
            assert_eq!(decoded.key_type(), key.key_type());
            assert_eq!(decoded.extractable(), key.extractable());
            assert_eq!(decoded.usages(), key.usages());
            assert_eq!(decoded.algorithm(), key.algorithm());
            assert_eq!(
                encode_key_data(&decoded).expect("re-encode").as_ref(),
                encoded.as_ref()
            );
            encoded.as_ref().to_vec()
        };

        let CryptoResult::Key(aes_key) = execute(CryptoOp::ImportKey {
            format: KeyFormat::Raw,
            data: ImportKeyData::Bytes(vec![0x42; 16]),
            algorithm: ImportAlgorithm::Aes(AesAlgorithm::Gcm),
            extractable: false,
            usages: KeyUsages::ENCRYPT.union(KeyUsages::DECRYPT),
        })
        .unwrap() else {
            panic!("expected AES key");
        };
        let aes_bytes = assert_round_trip(&aes_key);
        // Debug formatting must never leak raw secret bytes (0x42 = 66).
        let encoded_aes = encode_key_data(&aes_key).unwrap();
        assert!(!format!("{encoded_aes:?}").contains("66, 66"));

        // Every truncated prefix and any trailing byte must fail decoding.
        for prefix_len in 0..aes_bytes.len() {
            assert!(decode_key_data(&aes_bytes[..prefix_len]).is_none());
        }
        let mut with_trailing = aes_bytes.clone();
        with_trailing.push(0);
        assert!(decode_key_data(&with_trailing).is_none());

        // Header field mutations on AES key: [version, key_type, extractable, usages, alg, len_lo, len_hi, mat, secret_len(4), secret(16)].
        for (idx, bad) in [
            (0, 2u8),
            (1, 0),
            (1, 4),
            (1, 1),
            (2, 2),
            (3, 0),
            (3, KeyUsages::SIGN.bits()),
            (4, 99),
            (5, 192),
            (7, 2),
        ] {
            let mut mutated = aes_bytes.clone();
            mutated[idx] = bad;
            assert!(
                decode_key_data(&mutated).is_none(),
                "expected rejection at byte {idx} = {bad}"
            );
        }
        // AES secret length mismatch (header says 128 bits = 16 bytes, payload says 15 bytes).
        let mut short_aes_secret = aes_bytes[..aes_bytes.len() - 1].to_vec();
        short_aes_secret[8..12].copy_from_slice(&15u32.to_le_bytes());
        assert!(decode_key_data(&short_aes_secret).is_none());

        // HMAC with non-byte-aligned explicit bit length (12 bits stored in 2 bytes).
        let CryptoResult::Key(hmac_key) = execute(CryptoOp::ImportKey {
            format: KeyFormat::Raw,
            data: ImportKeyData::Bytes(vec![0xAB, 0xCD]),
            algorithm: ImportAlgorithm::Hmac {
                hash: HashAlgorithm::Sha256,
                length: Some(12),
            },
            extractable: true,
            usages: KeyUsages::SIGN,
        })
        .unwrap() else {
            panic!("expected HMAC key");
        };
        let hmac_bytes = assert_round_trip(&hmac_key);
        // [version(0), type(1), ext(2), usages(3), alg(4), hash(5), length(6..10), ...]
        let mut bad_hmac_len = hmac_bytes;
        bad_hmac_len[6..10].copy_from_slice(&8u32.to_le_bytes());
        assert!(decode_key_data(&bad_hmac_len).is_none());

        // HKDF must remain non-extractable.
        let CryptoResult::Key(hkdf_key) = execute(CryptoOp::ImportKey {
            format: KeyFormat::Raw,
            data: ImportKeyData::Bytes(vec![1, 2, 3, 4]),
            algorithm: ImportAlgorithm::Hkdf,
            extractable: false,
            usages: KeyUsages::DERIVE_BITS,
        })
        .unwrap() else {
            panic!("expected HKDF key");
        };
        let mut hkdf_bytes = assert_round_trip(&hkdf_key);
        hkdf_bytes[2] = 1;
        assert!(decode_key_data(&hkdf_bytes).is_none());

        // RSA-2048 public (empty usages allowed) and private (empty usages rejected).
        let CryptoResult::KeyPair {
            public_key: rsa_pub,
            private_key: rsa_priv,
        } = execute(CryptoOp::GenerateKey {
            algorithm: GenerateAlgorithm::RsaHashed {
                algorithm: RsaAlgorithm::RsassaPkcs1v15,
                modulus_length: 2048,
                public_exponent: vec![0x01, 0x00, 0x01],
                hash: HashAlgorithm::Sha256,
            },
            extractable: true,
            usages: KeyUsages::SIGN,
        })
        .unwrap()
        else {
            panic!("expected RSA key pair");
        };
        let rsa_pub_bytes = assert_round_trip(&rsa_pub);
        // [version(0), type(1), ext(2), usages(3), alg(4), hash(5), mod_bits(6..10), exp_len(10..14), exp(14..17), ...]
        let mut bad_rsa_pub_bits = rsa_pub_bytes.clone();
        bad_rsa_pub_bits[6..10].copy_from_slice(&2047u32.to_le_bytes());
        assert!(decode_key_data(&bad_rsa_pub_bits).is_none());
        let mut bad_rsa_pub_exp = rsa_pub_bytes;
        bad_rsa_pub_exp[16] = 0x03;
        assert!(decode_key_data(&bad_rsa_pub_exp).is_none());

        let rsa_priv_bytes = assert_round_trip(&rsa_priv);
        let mut empty_rsa_priv_usages = rsa_priv_bytes.clone();
        empty_rsa_priv_usages[3] = 0;
        assert!(decode_key_data(&empty_rsa_priv_usages).is_none());
        let mut bad_rsa_priv_bits = rsa_priv_bytes.clone();
        bad_rsa_priv_bits[6..10].copy_from_slice(&2047u32.to_le_bytes());
        assert!(decode_key_data(&bad_rsa_priv_bits).is_none());
        let mut bad_rsa_priv_exp = rsa_priv_bytes.clone();
        bad_rsa_priv_exp[16] = 0x03;
        assert!(decode_key_data(&bad_rsa_priv_exp).is_none());
        let mut corrupt_rsa_pkcs8 = rsa_priv_bytes;
        let last = corrupt_rsa_pkcs8.len() - 1;
        corrupt_rsa_pkcs8[last] ^= 0xFF;
        assert!(decode_key_data(&corrupt_rsa_pkcs8).is_none());

        // ECDSA P-256 public and private.
        let CryptoResult::KeyPair {
            public_key: ec_pub,
            private_key: ec_priv,
        } = execute(CryptoOp::GenerateKey {
            algorithm: GenerateAlgorithm::Ec {
                algorithm: EcAlgorithm::Ecdsa,
                named_curve: "P-256".to_owned(),
            },
            extractable: false,
            usages: KeyUsages::SIGN.union(KeyUsages::VERIFY),
        })
        .unwrap()
        else {
            panic!("expected EC key pair");
        };
        let ec_pub_bytes = assert_round_trip(&ec_pub);
        // [version(0), type(1), ext(2), usages(3), alg(4), curve(5), mat(6), len(7..11), 0x04(11), x(32), y(32)]
        let mut bad_ec_prefix = ec_pub_bytes.clone();
        bad_ec_prefix[11] = 0x02;
        assert!(decode_key_data(&bad_ec_prefix).is_none());
        let mut off_curve_ec = ec_pub_bytes;
        let last = off_curve_ec.len() - 1;
        off_curve_ec[last] ^= 0x01;
        assert!(decode_key_data(&off_curve_ec).is_none());

        let mut bad_ec_priv_pub = assert_round_trip(&ec_priv);
        let last = bad_ec_priv_pub.len() - 1;
        bad_ec_priv_pub[last] ^= 0x01;
        assert!(decode_key_data(&bad_ec_priv_pub).is_none());

        // Ed25519 and X25519 public and private.
        for (okp, usages) in [
            (
                OkpAlgorithm::Ed25519,
                KeyUsages::SIGN.union(KeyUsages::VERIFY),
            ),
            (OkpAlgorithm::X25519, KeyUsages::DERIVE_BITS),
        ] {
            let CryptoResult::KeyPair {
                public_key,
                private_key,
            } = execute(CryptoOp::GenerateKey {
                algorithm: GenerateAlgorithm::Okp(okp),
                extractable: false,
                usages,
            })
            .unwrap()
            else {
                panic!("expected OKP key pair");
            };
            assert_round_trip(&public_key);
            let mut bad_priv = assert_round_trip(&private_key);
            let last = bad_priv.len() - 1;
            bad_priv[last] ^= 0x01;
            assert!(decode_key_data(&bad_priv).is_none());
        }
    }
}
