//! OS keyring master key management and AES-256-GCM envelope encryption
//! (Chromium's `//components/os_crypt`, `OSCryptAsync`).
//!
//! A single application master key (KEK) is stored in the operating system's
//! credential store (`machopo Safe Storage` / `machopo`). Each on-disk
//! database generates its own random 256-bit data encryption key (DEK),
//! wrapped by the KEK (`k10` prefix + dedicated AAD) and persisted in that
//! database's `meta` table. Values are encrypted in memory with the unwrapped
//! DEK using `aws-lc-rs` AES-256-GCM (`m10` prefix + random 96-bit nonce +
//! caller-supplied AAD).
//!
//! Pure safe Rust (`#![forbid(unsafe_code)]`) and fail-closed: an unavailable
//! or denied keystore never silently degrades to plaintext or a hardcoded key.

#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    warn(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::unreachable
    )
)]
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

use std::fmt;

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use zeroize::Zeroizing;

/// Symmetric key length in bytes (AES-256).
pub const KEY_LEN: usize = 32;
/// AES-GCM nonce length in bytes (96-bit random IV).
pub const NONCE_LEN: usize = 12;
/// AES-GCM authentication tag length in bytes (128-bit tag).
pub const TAG_LEN: usize = 16;

/// Version prefix for encrypted values (`m10 || nonce[12] || ciphertext || tag[16]`).
pub const CIPHERTEXT_PREFIX: &[u8; 3] = b"m10";
/// Version prefix for a KEK-wrapped per-database DEK (`k10 || nonce[12] || ct[32] || tag[16]`).
pub const WRAPPED_KEY_PREFIX: &[u8; 3] = b"k10";
/// Domain-separated AAD bound to every wrapped profile DEK.
const WRAPPED_KEY_AAD: &[u8] = b"machopo:os_crypt:dek:v1";

/// Exact byte length of a wrapped 256-bit DEK (`3 + 12 + 32 + 16 = 63`).
pub const WRAPPED_KEY_LEN: usize = WRAPPED_KEY_PREFIX.len() + NONCE_LEN + KEY_LEN + TAG_LEN;
/// Minimum byte length of a value ciphertext (`3 + 12 + 0 + 16 = 31`).
pub const MIN_CIPHERTEXT_LEN: usize = CIPHERTEXT_PREFIX.len() + NONCE_LEN + TAG_LEN;

/// Default OS keyring service name (parallels Chromium's `"Chrome Safe Storage"`).
pub const DEFAULT_SERVICE: &str = "machopo Safe Storage";
/// Default OS keyring account name.
pub const DEFAULT_USER: &str = "machopo";

/// Deterministic 256-bit test KEK used by [`MockKeyProvider::default`] and
/// `--use-mock-keychain`. Never used unless explicitly selected.
const MOCK_MASTER_KEY: [u8; KEY_LEN] = [
    0x6d, 0x61, 0x63, 0x68, 0x6f, 0x70, 0x6f, 0x2d, 0x6d, 0x6f, 0x63, 0x6b, 0x2d, 0x6b, 0x65, 0x79,
    0x63, 0x68, 0x61, 0x69, 0x6e, 0x2d, 0x76, 0x31, 0x2d, 0x6b, 0x65, 0x79, 0x2d, 0x30, 0x30, 0x31,
];

/// A 256-bit symmetric key whose memory is zeroed on drop and redacted in
/// [`fmt::Debug`].
#[derive(Clone)]
pub struct SecretKey(Zeroizing<[u8; KEY_LEN]>);

impl SecretKey {
    /// Wraps raw key bytes in a zeroizing container.
    #[must_use]
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    /// Generates a fresh 256-bit key from the operating system CSPRNG.
    pub fn generate() -> Result<Self, CryptoError> {
        let mut bytes = Zeroizing::new([0u8; KEY_LEN]);
        getrandom::fill(bytes.as_mut_slice()).map_err(|_| CryptoError::RandomUnavailable)?;
        Ok(Self(bytes))
    }

    pub(crate) fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretKey([REDACTED])")
    }
}

/// Failure obtaining the application master key from a [`KeyProvider`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyProviderError {
    /// The OS credential store is unavailable, locked, denied access, or
    /// returned a malformed entry. Callers must preserve any existing database
    /// untouched and fall back to in-memory storage.
    Unavailable(String),
}

impl fmt::Display for KeyProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(msg) => write!(f, "OS keystore unavailable: {msg}"),
        }
    }
}

impl std::error::Error for KeyProviderError {}

/// Failure during AEAD encryption or decryption.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CryptoError {
    /// OS CSPRNG failed while generating a key or nonce.
    RandomUnavailable,
    /// Ciphertext prefix or length is invalid.
    InvalidFormat,
    /// AES-256-GCM authentication failed (wrong key, tampered ciphertext, or
    /// mismatched AAD).
    AuthenticationFailed,
    /// Underlying AEAD primitive rejected an operation.
    OperationFailed,
}

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RandomUnavailable => f.write_str("OS random source unavailable"),
            Self::InvalidFormat => f.write_str("invalid ciphertext format"),
            Self::AuthenticationFailed => f.write_str("ciphertext authentication failed"),
            Self::OperationFailed => f.write_str("AEAD operation failed"),
        }
    }
}

impl std::error::Error for CryptoError {}

/// Failure initializing a per-database [`Encryptor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InitError {
    /// The master key could not be obtained from the keystore; callers must
    /// keep any existing database file untouched and fall back to memory.
    Unavailable(String),
    /// The keystore returned a master key, but the previously stored wrapped
    /// DEK failed verification (e.g. keyring entry deleted or profile copied
    /// from another machine).
    KeyMismatch(String),
    /// Random generation or internal AEAD setup failed.
    Crypto(CryptoError),
}

impl fmt::Display for InitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(msg) => write!(f, "keystore unavailable: {msg}"),
            Self::KeyMismatch(msg) => write!(f, "stored key cannot be decrypted: {msg}"),
            Self::Crypto(err) => write!(f, "crypto initialization failed: {err}"),
        }
    }
}

impl std::error::Error for InitError {}

/// Source of the application master key (KEK) used to wrap per-database DEKs
/// (Chromium's `os_crypt_async::KeyProvider`).
pub trait KeyProvider: Send + Sync {
    /// Loads the existing master key, or creates and persists a fresh random
    /// master key if none exists yet.
    fn load_or_create_master_key(&self) -> Result<SecretKey, KeyProviderError>;
}

/// Production [`KeyProvider`] backed by the operating system's credential
/// store via `keyring` (macOS Keychain, Windows Credential Manager, Linux
/// Freedesktop Secret Service).
#[derive(Debug, Clone)]
pub struct SystemKeyProvider {
    service: String,
    user: String,
}

impl Default for SystemKeyProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemKeyProvider {
    /// Uses the default `"machopo Safe Storage"` / `"machopo"` entry.
    #[must_use]
    pub fn new() -> Self {
        Self {
            service: DEFAULT_SERVICE.to_owned(),
            user: DEFAULT_USER.to_owned(),
        }
    }

    /// Uses a custom `(service, user)` pair in the OS keystore.
    #[must_use]
    pub fn with_service_and_user(service: impl Into<String>, user: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            user: user.into(),
        }
    }
}

impl KeyProvider for SystemKeyProvider {
    fn load_or_create_master_key(&self) -> Result<SecretKey, KeyProviderError> {
        let entry = keyring::Entry::new(&self.service, &self.user)
            .map_err(|err| KeyProviderError::Unavailable(err.to_string()))?;
        match entry.get_password() {
            Ok(raw) => {
                let raw = Zeroizing::new(raw);
                decode_master_key_b64(&raw)
            }
            Err(keyring::Error::NoEntry) => {
                let key = SecretKey::generate()
                    .map_err(|err| KeyProviderError::Unavailable(err.to_string()))?;
                let encoded = encode_master_key_b64(&key);
                entry
                    .set_password(&encoded)
                    .map_err(|err| KeyProviderError::Unavailable(err.to_string()))?;
                Ok(key)
            }
            Err(err) => Err(KeyProviderError::Unavailable(err.to_string())),
        }
    }
}

/// Deterministic in-memory [`KeyProvider`] for tests and `--use-mock-keychain`.
/// Never touches the operating system's credential store.
#[derive(Debug, Clone)]
pub struct MockKeyProvider {
    key: SecretKey,
}

impl Default for MockKeyProvider {
    fn default() -> Self {
        Self::from_key(MOCK_MASTER_KEY)
    }
}

impl MockKeyProvider {
    /// Creates a mock provider returning `key` as the master KEK.
    #[must_use]
    pub fn from_key(key: [u8; KEY_LEN]) -> Self {
        Self {
            key: SecretKey::from_bytes(key),
        }
    }
}

impl KeyProvider for MockKeyProvider {
    fn load_or_create_master_key(&self) -> Result<SecretKey, KeyProviderError> {
        Ok(self.key.clone())
    }
}

/// [`KeyProvider`] that always reports [`KeyProviderError::Unavailable`], for
/// testing fail-closed preservation of existing databases.
#[derive(Debug, Clone)]
pub struct FailingKeyProvider {
    reason: String,
}

impl Default for FailingKeyProvider {
    fn default() -> Self {
        Self::new("simulated keystore failure")
    }
}

impl FailingKeyProvider {
    #[must_use]
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

impl KeyProvider for FailingKeyProvider {
    fn load_or_create_master_key(&self) -> Result<SecretKey, KeyProviderError> {
        Err(KeyProviderError::Unavailable(self.reason.clone()))
    }
}

/// Per-database AES-256-GCM encryptor holding an unwrapped 256-bit DEK in
/// memory (Chromium's `os_crypt_async::Encryptor`).
pub struct Encryptor {
    key: LessSafeKey,
}

impl fmt::Debug for Encryptor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Encryptor([REDACTED])")
    }
}

impl Encryptor {
    /// Initializes an [`Encryptor`] from `provider` and an optional wrapped DEK
    /// loaded from the database's `meta` table.
    ///
    /// - When `wrapped_dek` is `Some(blob)`, unwraps it with the master KEK and
    ///   returns `(encryptor, None)`. If authentication or format verification
    ///   fails, returns [`InitError::KeyMismatch`].
    /// - When `wrapped_dek` is `None`, generates a fresh 256-bit DEK, wraps it
    ///   with the master KEK, and returns `(encryptor, Some(wrapped_blob))` for
    ///   the caller to store in `meta`.
    pub fn init(
        provider: &dyn KeyProvider,
        wrapped_dek: Option<&[u8]>,
    ) -> Result<(Self, Option<Vec<u8>>), InitError> {
        let kek = provider
            .load_or_create_master_key()
            .map_err(|KeyProviderError::Unavailable(msg)| InitError::Unavailable(msg))?;
        match wrapped_dek {
            Some(blob) => {
                let dek = unwrap_key(&kek, blob)
                    .map_err(|err| InitError::KeyMismatch(err.to_string()))?;
                let encryptor = Self::from_dek(&dek).map_err(InitError::Crypto)?;
                Ok((encryptor, None))
            }
            None => {
                let dek = SecretKey::generate().map_err(InitError::Crypto)?;
                let wrapped = wrap_key(&kek, &dek).map_err(InitError::Crypto)?;
                let encryptor = Self::from_dek(&dek).map_err(InitError::Crypto)?;
                Ok((encryptor, Some(wrapped)))
            }
        }
    }

    fn from_dek(dek: &SecretKey) -> Result<Self, CryptoError> {
        Ok(Self {
            key: aead_key(dek)?,
        })
    }

    /// Encrypts `plaintext` with a fresh random 96-bit nonce and binds `aad`
    /// into the AES-256-GCM authentication tag.
    ///
    /// Wire format: `b"m10" || nonce[12] || ciphertext[N] || tag[16]`.
    pub fn encrypt(&self, plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>, CryptoError> {
        seal_with_prefix(&self.key, CIPHERTEXT_PREFIX, plaintext, aad)
    }

    /// Verifies the version prefix, GCM tag, and `aad`, returning the decrypted
    /// bytes in a zeroizing buffer.
    pub fn decrypt(
        &self,
        ciphertext: &[u8],
        aad: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
        open_with_prefix(&self.key, CIPHERTEXT_PREFIX, ciphertext, aad)
    }
}

/// Encodes a 32-byte master key as standard base64 for text-based OS keystores.
pub(crate) fn encode_master_key_b64(key: &SecretKey) -> Zeroizing<String> {
    Zeroizing::new(BASE64.encode(key.as_bytes()))
}

/// Decodes a standard base64 master key, rejecting malformed strings or wrong
/// lengths without overwriting the caller's keystore entry.
pub(crate) fn decode_master_key_b64(encoded: &str) -> Result<SecretKey, KeyProviderError> {
    let decoded = Zeroizing::new(BASE64.decode(encoded.trim()).map_err(|_| {
        KeyProviderError::Unavailable("stored master key is not valid base64".to_owned())
    })?);
    let bytes: [u8; KEY_LEN] = decoded.as_slice().try_into().map_err(|_| {
        KeyProviderError::Unavailable("stored master key has unexpected length".to_owned())
    })?;
    Ok(SecretKey::from_bytes(bytes))
}

fn aead_key(secret: &SecretKey) -> Result<LessSafeKey, CryptoError> {
    let unbound = UnboundKey::new(&AES_256_GCM, secret.as_bytes())
        .map_err(|_| CryptoError::OperationFailed)?;
    Ok(LessSafeKey::new(unbound))
}

fn wrap_key(kek: &SecretKey, dek: &SecretKey) -> Result<Vec<u8>, CryptoError> {
    let key = aead_key(kek)?;
    seal_with_prefix(&key, WRAPPED_KEY_PREFIX, dek.as_bytes(), WRAPPED_KEY_AAD)
}

fn unwrap_key(kek: &SecretKey, wrapped: &[u8]) -> Result<SecretKey, CryptoError> {
    if wrapped.len() != WRAPPED_KEY_LEN {
        return Err(CryptoError::InvalidFormat);
    }
    let key = aead_key(kek)?;
    let plain = open_with_prefix(&key, WRAPPED_KEY_PREFIX, wrapped, WRAPPED_KEY_AAD)?;
    let bytes: [u8; KEY_LEN] = plain
        .as_slice()
        .try_into()
        .map_err(|_| CryptoError::InvalidFormat)?;
    Ok(SecretKey::from_bytes(bytes))
}

fn seal_with_prefix(
    key: &LessSafeKey,
    prefix: &[u8; 3],
    plaintext: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::fill(&mut nonce).map_err(|_| CryptoError::RandomUnavailable)?;

    let total = prefix
        .len()
        .saturating_add(NONCE_LEN)
        .saturating_add(plaintext.len())
        .saturating_add(TAG_LEN);
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(prefix);
    out.extend_from_slice(&nonce);
    let body_start = out.len();
    out.extend_from_slice(plaintext);

    let Some(body) = out.get_mut(body_start..) else {
        return Err(CryptoError::OperationFailed);
    };
    let tag = key
        .seal_in_place_separate_tag(Nonce::assume_unique_for_key(nonce), Aad::from(aad), body)
        .map_err(|_| CryptoError::OperationFailed)?;
    out.extend_from_slice(tag.as_ref());
    Ok(out)
}

fn open_with_prefix(
    key: &LessSafeKey,
    prefix: &[u8; 3],
    ciphertext: &[u8],
    aad: &[u8],
) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
    let Some(rest) = ciphertext.strip_prefix(prefix) else {
        return Err(CryptoError::InvalidFormat);
    };
    let Some((nonce_slice, sealed)) = rest.split_at_checked(NONCE_LEN) else {
        return Err(CryptoError::InvalidFormat);
    };
    if sealed.len() < TAG_LEN {
        return Err(CryptoError::InvalidFormat);
    }
    let nonce_bytes: [u8; NONCE_LEN] = nonce_slice
        .try_into()
        .map_err(|_| CryptoError::InvalidFormat)?;

    let mut buf = Zeroizing::new(sealed.to_vec());
    let plain_len = key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(aad),
            buf.as_mut_slice(),
        )
        .map_err(|_| CryptoError::AuthenticationFailed)?
        .len();
    buf.truncate(plain_len);
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_init_encrypt_decrypt_round_trip() {
        let provider = MockKeyProvider::default();
        let (enc1, wrapped) = Encryptor::init(&provider, None).expect("fresh init");
        let wrapped = wrapped.expect("fresh init returns wrapped DEK");
        assert_eq!(wrapped.len(), WRAPPED_KEY_LEN);
        assert!(wrapped.starts_with(WRAPPED_KEY_PREFIX));

        let aad = b"host=example.com;name=sid;path=/";
        for plaintext in [
            b"".as_slice(),
            b"simple-session-token",
            "unicode-\u{4e2d}\u{6587}-value".as_bytes(),
            &vec![b'x'; 4096],
        ] {
            let ct = enc1.encrypt(plaintext, aad).expect("encrypt");
            assert_eq!(ct.len(), MIN_CIPHERTEXT_LEN + plaintext.len());
            assert!(ct.starts_with(CIPHERTEXT_PREFIX));
            if !plaintext.is_empty() {
                assert!(
                    !ct.windows(plaintext.len()).any(|w| w == plaintext),
                    "ciphertext must not contain plaintext verbatim"
                );
            }
            let pt = enc1.decrypt(&ct, aad).expect("decrypt with same encryptor");
            assert_eq!(pt.as_slice(), plaintext);

            // Reopen from wrapped DEK and decrypt.
            let (enc2, none_wrapped) = Encryptor::init(&provider, Some(&wrapped)).expect("reopen");
            assert!(none_wrapped.is_none());
            let pt2 = enc2.decrypt(&ct, aad).expect("decrypt after reopen");
            assert_eq!(pt2.as_slice(), plaintext);
        }
    }

    #[test]
    fn random_nonce_produces_distinct_ciphertexts() {
        let provider = MockKeyProvider::default();
        let (enc, _) = Encryptor::init(&provider, None).expect("init");
        let ct1 = enc.encrypt(b"same-secret", b"aad").expect("enc1");
        let ct2 = enc.encrypt(b"same-secret", b"aad").expect("enc2");
        assert_ne!(ct1, ct2);
        assert_ne!(&ct1[3..15], &ct2[3..15]);
        assert_eq!(
            enc.decrypt(&ct1, b"aad").unwrap().as_slice(),
            b"same-secret"
        );
        assert_eq!(
            enc.decrypt(&ct2, b"aad").unwrap().as_slice(),
            b"same-secret"
        );
    }

    #[test]
    fn tamper_aad_prefix_and_truncation_are_rejected() {
        let provider = MockKeyProvider::default();
        let (enc, _) = Encryptor::init(&provider, None).expect("init");
        let ct = enc.encrypt(b"secret-cookie", b"host-a").expect("encrypt");

        // Wrong AAD (cross-domain / cross-key swap) fails authentication.
        assert_eq!(
            enc.decrypt(&ct, b"host-b").unwrap_err(),
            CryptoError::AuthenticationFailed
        );

        // Wrong prefix fails format validation.
        let mut wrong_prefix = ct.clone();
        wrong_prefix[0] = b'v';
        assert_eq!(
            enc.decrypt(&wrong_prefix, b"host-a").unwrap_err(),
            CryptoError::InvalidFormat
        );

        // Truncated below prefix + nonce + tag fails format validation.
        for short_len in [0, 2, 3, 14, 15, MIN_CIPHERTEXT_LEN - 1] {
            assert_eq!(
                enc.decrypt(&ct[..short_len], b"host-a").unwrap_err(),
                CryptoError::InvalidFormat
            );
        }

        // Flipping any byte in nonce, ciphertext, or tag fails authentication.
        for idx in CIPHERTEXT_PREFIX.len()..ct.len() {
            let mut tampered = ct.clone();
            tampered[idx] ^= 0x01;
            assert_eq!(
                enc.decrypt(&tampered, b"host-a").unwrap_err(),
                CryptoError::AuthenticationFailed,
                "bit flip at index {idx} must fail"
            );
        }
    }

    #[test]
    fn wrong_master_key_or_corrupt_wrapped_dek_reports_key_mismatch() {
        let provider_a = MockKeyProvider::from_key([0x11; KEY_LEN]);
        let provider_b = MockKeyProvider::from_key([0x22; KEY_LEN]);
        let (_, wrapped) = Encryptor::init(&provider_a, None).expect("init a");
        let wrapped = wrapped.expect("wrapped");

        assert!(matches!(
            Encryptor::init(&provider_b, Some(&wrapped)),
            Err(InitError::KeyMismatch(_))
        ));

        // Corrupt wrapped key prefix, length, or payload.
        let mut bad_prefix = wrapped.clone();
        bad_prefix[0] = b'm';
        assert!(matches!(
            Encryptor::init(&provider_a, Some(&bad_prefix)),
            Err(InitError::KeyMismatch(_))
        ));
        assert!(matches!(
            Encryptor::init(&provider_a, Some(&wrapped[..WRAPPED_KEY_LEN - 1])),
            Err(InitError::KeyMismatch(_))
        ));
        // Wrong-length wrapped key is rejected as InvalidFormat before AEAD open.
        let kek_a = provider_a.load_or_create_master_key().unwrap();
        assert_eq!(
            unwrap_key(&kek_a, &wrapped[..WRAPPED_KEY_LEN - 1]).unwrap_err(),
            CryptoError::InvalidFormat
        );
        let mut flipped = wrapped.clone();
        flipped[WRAPPED_KEY_LEN - 1] ^= 0x80;
        assert!(matches!(
            Encryptor::init(&provider_a, Some(&flipped)),
            Err(InitError::KeyMismatch(_))
        ));

        // A cookie ciphertext (`m10`) cannot be substituted as a wrapped DEK (`k10`).
        let (enc, _) = Encryptor::init(&provider_a, None).expect("init");
        let cookie_ct = enc.encrypt(&[0u8; KEY_LEN], WRAPPED_KEY_AAD).expect("ct");
        assert!(matches!(
            Encryptor::init(&provider_a, Some(&cookie_ct)),
            Err(InitError::KeyMismatch(_))
        ));
    }

    #[test]
    fn unavailable_key_provider_propagates_unavailable() {
        let failing = FailingKeyProvider::new("user denied keychain");
        match Encryptor::init(&failing, None) {
            Err(InitError::Unavailable(msg)) => assert!(msg.contains("denied"), "{msg}"),
            other => panic!("expected Unavailable, got {other:?}"),
        }
        match Encryptor::init(&failing, Some(&[0u8; WRAPPED_KEY_LEN])) {
            Err(InitError::Unavailable(msg)) => assert!(msg.contains("denied"), "{msg}"),
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }

    #[test]
    fn master_key_base64_codec_validates_length_and_format() {
        let key = SecretKey::from_bytes([0xAB; KEY_LEN]);
        let encoded = encode_master_key_b64(&key);
        let decoded = decode_master_key_b64(&encoded).expect("decode valid");
        assert_eq!(decoded.as_bytes(), key.as_bytes());

        // Surrounding whitespace is trimmed cleanly.
        let padded = format!("  {} \n", *encoded);
        assert_eq!(
            decode_master_key_b64(&padded).unwrap().as_bytes(),
            key.as_bytes()
        );

        // Invalid base64 rejected.
        assert!(decode_master_key_b64("not!valid!base64").is_err());

        // Valid base64 of wrong byte length rejected.
        let too_short = BASE64.encode([0u8; KEY_LEN - 1]);
        assert!(decode_master_key_b64(&too_short).is_err());
        let too_long = BASE64.encode([0u8; KEY_LEN + 1]);
        assert!(decode_master_key_b64(&too_long).is_err());
    }

    #[test]
    fn secret_key_and_encryptor_debug_redact_key_material() {
        let key = SecretKey::from_bytes([0x42; KEY_LEN]);
        let key_dbg = format!("{key:?}");
        assert_eq!(key_dbg, "SecretKey([REDACTED])");

        let provider = MockKeyProvider::default();
        let (enc, _) = Encryptor::init(&provider, None).expect("init");
        let enc_dbg = format!("{enc:?}");
        assert_eq!(enc_dbg, "Encryptor([REDACTED])");
    }

    #[test]
    fn two_profiles_receive_distinct_wrapped_deks() {
        let provider = MockKeyProvider::default();
        let (enc1, w1) = Encryptor::init(&provider, None).expect("profile 1");
        let (enc2, w2) = Encryptor::init(&provider, None).expect("profile 2");
        assert_ne!(w1, w2);

        let ct = enc1.encrypt(b"cookie-val", b"aad").expect("enc");
        assert_eq!(
            enc2.decrypt(&ct, b"aad").unwrap_err(),
            CryptoError::AuthenticationFailed
        );
    }
}
