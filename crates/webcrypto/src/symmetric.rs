//! Symmetric Web Crypto algorithms and KDFs (`AES-GCM`, `AES-CBC`, `AES-CTR`,
//! `AES-KW`, `HMAC`, `HKDF`, `PBKDF2`) plus `exportKey`, `wrapKey`, and
//! `unwrapKey` backed strictly by `aws-lc-rs`'s safe API.

use std::num::NonZeroU32;
use std::sync::Arc;

use aws_lc_rs::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::cipher::{
    self, DecryptionContext, EncryptionContext, PaddedBlockDecryptingKey, PaddedBlockEncryptingKey,
    StreamingEncryptingKey, UnboundCipherKey,
};
use aws_lc_rs::iv::FixedLength;
use aws_lc_rs::key_wrap::{self, KeyEncryptionKey, KeyWrap as _};
use aws_lc_rs::{hkdf, hmac, pbkdf2};

use crate::jwk::{
    aes_jwk_alg, decode_oct_key_bytes, export_symmetric_jwk, parse_jwk_bytes, serialize_jwk_bytes,
    validate_common_jwk,
};
use crate::{
    AesAlgorithm, CryptoError, CryptoResult, DeriveAlgorithm, DerivedKeyAlgorithm,
    EncryptAlgorithm, GenerateAlgorithm, HashAlgorithm, ImportAlgorithm, ImportKeyData,
    KeyAlgorithm, KeyData, KeyFormat, KeyMaterial, KeyUsages, SignAlgorithm,
};

/// Upper bound on generated HMAC key sizes (1 MiB in bits) so hostile scripts
/// requesting `0xffff_ffff` bits fail cleanly instead of exhausting memory.
pub const MAX_GENERATED_HMAC_KEY_BITS: u32 = 8 * 1024 * 1024;

/// Upper bound on `PBKDF2` derived output bytes (16 MiB) preventing OOM on
/// huge requested lengths.
const MAX_PBKDF2_DERIVED_BYTES: usize = 16 * 1024 * 1024;

const AES_BLOCK_BYTES: usize = 16;

pub(crate) const AES_CIPHER_USAGES: KeyUsages = KeyUsages::ENCRYPT
    .union(KeyUsages::DECRYPT)
    .union(KeyUsages::WRAP_KEY)
    .union(KeyUsages::UNWRAP_KEY);

pub(crate) const AES_KW_USAGES: KeyUsages = KeyUsages::WRAP_KEY.union(KeyUsages::UNWRAP_KEY);
pub(crate) const HMAC_USAGES: KeyUsages = KeyUsages::SIGN.union(KeyUsages::VERIFY);
pub(crate) const KDF_USAGES: KeyUsages = KeyUsages::DERIVE_KEY.union(KeyUsages::DERIVE_BITS);

fn random_bytes(len: usize) -> Result<Vec<u8>, CryptoError> {
    let mut bytes = vec![0u8; len];
    getrandom::fill(&mut bytes)
        .map_err(|_| CryptoError::operation("Failed to generate random key bytes."))?;
    Ok(bytes)
}

fn secret_bytes(key: &KeyData) -> Result<&[u8], CryptoError> {
    match key.material() {
        KeyMaterial::Secret(bytes) => Ok(bytes.as_slice()),
        _ => Err(CryptoError::invalid_access("Expected a secret CryptoKey.")),
    }
}

fn require_key_match(
    key: &KeyData,
    expected_algorithm: &str,
    required_usage: KeyUsages,
) -> Result<(), CryptoError> {
    if key.algorithm().name() != expected_algorithm {
        return Err(CryptoError::invalid_access(
            "The key algorithm does not match that of operation.",
        ));
    }
    if !key.usages().contains(required_usage) {
        return Err(CryptoError::invalid_access(
            "key.usages does not permit this operation.",
        ));
    }
    Ok(())
}

pub(crate) fn validate_allowed_usages(
    usages: KeyUsages,
    allowed: KeyUsages,
) -> Result<(), CryptoError> {
    if !allowed.contains(usages) {
        return Err(CryptoError::syntax(
            "Cannot create a key using the specified key usages.",
        ));
    }
    Ok(())
}

pub(crate) fn validate_non_empty_usages(usages: KeyUsages) -> Result<(), CryptoError> {
    if usages.is_empty() {
        return Err(CryptoError::syntax(
            "Usages cannot be empty when creating a key.",
        ));
    }
    Ok(())
}

fn validate_aes_gen_length(length: u16) -> Result<usize, CryptoError> {
    match length {
        128 => Ok(16),
        256 => Ok(32),
        192 => Err(CryptoError::operation(
            "192-bit AES keys are not supported.",
        )),
        _ => Err(CryptoError::operation(
            "AES key length must be 128 or 256 bits.",
        )),
    }
}

fn validate_aes_import_bytes(len: usize) -> Result<u16, CryptoError> {
    match len {
        16 => Ok(128),
        32 => Ok(256),
        24 => Err(CryptoError::operation(
            "192-bit AES keys are not supported.",
        )),
        _ => Err(CryptoError::data("AES key data must be 128 or 256 bits.")),
    }
}

pub(crate) fn validate_hmac_import_length(
    byte_len: usize,
    explicit: Option<u32>,
) -> Result<u32, CryptoError> {
    if byte_len == 0 {
        return Err(CryptoError::data("HMAC key data must not be empty."));
    }
    let byte_bits = u64::try_from(byte_len)
        .map_err(|_| CryptoError::data("HMAC key data length overflows."))?
        .checked_mul(8)
        .ok_or_else(|| CryptoError::data("HMAC key data length overflows."))?;
    match explicit {
        None => u32::try_from(byte_bits)
            .map_err(|_| CryptoError::data("HMAC key data exceeds maximum bit length.")),
        Some(length) => {
            let bits = u64::from(length);
            if length == 0 || bits > byte_bits || bits <= byte_bits.saturating_sub(8) {
                return Err(CryptoError::data(
                    "The optional HMAC length parameter does not match the supplied key data length.",
                ));
            }
            Ok(length)
        }
    }
}

fn aes_cipher_alg(key_bytes: &[u8]) -> Result<&'static cipher::Algorithm, CryptoError> {
    match key_bytes.len() {
        16 => Ok(&cipher::AES_128),
        32 => Ok(&cipher::AES_256),
        _ => Err(CryptoError::operation("Unsupported AES key length.")),
    }
}

fn aes_aead_alg(key_bytes: &[u8]) -> Result<&'static aead::Algorithm, CryptoError> {
    match key_bytes.len() {
        16 => Ok(&aead::AES_128_GCM),
        32 => Ok(&aead::AES_256_GCM),
        _ => Err(CryptoError::operation("Unsupported AES key length.")),
    }
}

fn aes_kw_cipher(key_bytes: &[u8]) -> Result<&'static key_wrap::AesBlockCipher, CryptoError> {
    match key_bytes.len() {
        16 => Ok(&key_wrap::AES_128),
        32 => Ok(&key_wrap::AES_256),
        _ => Err(CryptoError::operation("Unsupported AES key length.")),
    }
}

fn validate_gcm_params(
    iv: &[u8],
    tag_length: Option<u8>,
    ciphertext_len: Option<usize>,
) -> Result<[u8; 12], CryptoError> {
    let tag_bits = tag_length.unwrap_or(128);
    if !matches!(tag_bits, 32 | 64 | 96 | 104 | 112 | 120 | 128) {
        return Err(CryptoError::operation(
            "The provided value for 'tagLength' is not valid for AES-GCM.",
        ));
    }
    if let Some(len) = ciphertext_len
        && len < usize::from(tag_bits / 8)
    {
        return Err(CryptoError::operation(
            "The provided data is too small for AES-GCM decryption.",
        ));
    }
    if iv.is_empty() {
        return Err(CryptoError::operation(
            "The provided AES-GCM initialization vector must not be empty.",
        ));
    }
    if tag_bits != 128 {
        return Err(CryptoError::not_supported(
            "AES-GCM currently supports only 128-bit authentication tags.",
        ));
    }
    <[u8; 12]>::try_from(iv).map_err(|_| {
        CryptoError::not_supported("AES-GCM currently supports only 96-bit (12-byte) IVs.")
    })
}

fn run_ctr_segment(
    alg: &'static cipher::Algorithm,
    key_bytes: &[u8],
    counter: [u8; 16],
    input: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), CryptoError> {
    let unbound = UnboundCipherKey::new(alg, key_bytes)
        .map_err(|_| CryptoError::operation("Failed to initialize AES-CTR key."))?;
    let mut encrypting = StreamingEncryptingKey::less_safe_ctr(
        unbound,
        EncryptionContext::Iv128(FixedLength::from(counter)),
    )
    .map_err(|_| CryptoError::operation("Failed to initialize AES-CTR stream."))?;
    let buf_len = input
        .len()
        .checked_add(AES_BLOCK_BYTES)
        .ok_or_else(|| CryptoError::operation("AES-CTR input is too large."))?;
    let mut scratch = vec![0u8; buf_len];
    let updated = encrypting
        .update(input, &mut scratch)
        .map_err(|_| CryptoError::operation("AES-CTR operation failed."))?;
    out.extend_from_slice(updated.written());
    let mut tail = [0u8; AES_BLOCK_BYTES];
    let (_, finished) = encrypting
        .finish(&mut tail)
        .map_err(|_| CryptoError::operation("AES-CTR finalization failed."))?;
    out.extend_from_slice(finished.written());
    Ok(())
}

/// Applies AES-CTR with Web Crypto's rightmost `length`-bit big-endian counter
/// wrap semantics, splitting at the wrap boundary into at most two `aws-lc-rs`
/// CTR runs so carry bits never leak into the leftmost `128 - length` prefix.
fn aes_ctr_xor(
    key_bytes: &[u8],
    counter: &[u8],
    length: u8,
    data: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let counter_arr = <[u8; 16]>::try_from(counter)
        .map_err(|_| CryptoError::operation("The AES-CTR counter must be exactly 16 bytes."))?;
    if length == 0 || length > 128 {
        return Err(CryptoError::operation(
            "The AES-CTR counter length must be between 1 and 128 bits.",
        ));
    }
    let alg = aes_cipher_alg(key_bytes)?;
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let data_len = u128::try_from(data.len())
        .map_err(|_| CryptoError::operation("AES-CTR input is too large."))?;
    let blocks = data_len.div_ceil(16);
    let counter_val = u128::from_be_bytes(counter_arr);
    let (split_bytes, wrapped_counter) = if length == 128 {
        if counter_val == 0 {
            (data.len(), 0u128)
        } else {
            let first_blocks = u128::MAX.wrapping_sub(counter_val).wrapping_add(1);
            let split = usize::try_from(first_blocks.saturating_mul(16))
                .unwrap_or(usize::MAX)
                .min(data.len());
            (split, 0u128)
        }
    } else {
        let space = 1u128 << u32::from(length);
        if blocks > space {
            return Err(CryptoError::operation(
                "The AES-CTR counter length is too small for the message length.",
            ));
        }
        let mask = space.wrapping_sub(1);
        let low = counter_val & mask;
        let first_blocks = space.wrapping_sub(low);
        let prefix = counter_val & !mask;
        let split = usize::try_from(first_blocks.saturating_mul(16))
            .unwrap_or(usize::MAX)
            .min(data.len());
        (split, prefix)
    };
    let mut out = Vec::with_capacity(data.len());
    let (head, tail) = data.split_at(split_bytes);
    run_ctr_segment(alg, key_bytes, counter_arr, head, &mut out)?;
    if !tail.is_empty() {
        run_ctr_segment(
            alg,
            key_bytes,
            wrapped_counter.to_be_bytes(),
            tail,
            &mut out,
        )?;
    }
    Ok(out)
}

fn encrypt_raw(
    algorithm: &EncryptAlgorithm,
    key: &KeyData,
    mut data: Vec<u8>,
) -> Result<Vec<u8>, CryptoError> {
    if let EncryptAlgorithm::RsaOaep { label } = algorithm {
        return crate::asymmetric::rsa_oaep_encrypt(key, label, &data);
    }
    let key_bytes = secret_bytes(key)?;
    match algorithm {
        EncryptAlgorithm::AesGcm {
            iv,
            additional_data,
            tag_length,
        } => {
            let nonce_arr = validate_gcm_params(iv, *tag_length, None)?;
            let unbound = UnboundKey::new(aes_aead_alg(key_bytes)?, key_bytes)
                .map_err(|_| CryptoError::operation("Failed to initialize AES-GCM key."))?;
            let sealing = LessSafeKey::new(unbound);
            sealing
                .seal_in_place_append_tag(
                    Nonce::assume_unique_for_key(nonce_arr),
                    Aad::from(additional_data.as_slice()),
                    &mut data,
                )
                .map_err(|_| CryptoError::operation("AES-GCM encryption failed."))?;
            Ok(data)
        }
        EncryptAlgorithm::AesCbc { iv } => {
            let iv_arr = <[u8; 16]>::try_from(iv.as_slice())
                .map_err(|_| CryptoError::operation("The AES-CBC iv must be exactly 16 bytes."))?;
            let unbound = UnboundCipherKey::new(aes_cipher_alg(key_bytes)?, key_bytes)
                .map_err(|_| CryptoError::operation("Failed to initialize AES-CBC key."))?;
            let encrypting = PaddedBlockEncryptingKey::cbc_pkcs7(unbound)
                .map_err(|_| CryptoError::operation("Failed to initialize AES-CBC cipher."))?;
            encrypting
                .less_safe_encrypt(
                    &mut data,
                    EncryptionContext::Iv128(FixedLength::from(iv_arr)),
                )
                .map_err(|_| CryptoError::operation("AES-CBC encryption failed."))?;
            Ok(data)
        }
        EncryptAlgorithm::AesCtr { counter, length } => {
            aes_ctr_xor(key_bytes, counter, *length, &data)
        }
        EncryptAlgorithm::AesKw => {
            if data.len() < 16 || !data.len().is_multiple_of(8) {
                return Err(CryptoError::operation(
                    "The AES-KW input data length must be a multiple of 8 bytes and at least 16 bytes.",
                ));
            }
            let out_len = data
                .len()
                .checked_add(8)
                .ok_or_else(|| CryptoError::operation("AES-KW input is too large."))?;
            let kek = KeyEncryptionKey::new(aes_kw_cipher(key_bytes)?, key_bytes)
                .map_err(|_| CryptoError::operation("Failed to initialize AES-KW key."))?;
            let mut out = vec![0u8; out_len];
            let written = kek
                .wrap(&data, &mut out)
                .map_err(|_| CryptoError::operation("AES-KW wrap failed."))?
                .len();
            out.truncate(written);
            Ok(out)
        }
        EncryptAlgorithm::RsaOaep { .. } => {
            Err(CryptoError::operation("Unexpected RSA-OAEP dispatch."))
        }
    }
}

fn decrypt_raw(
    algorithm: &EncryptAlgorithm,
    key: &KeyData,
    mut data: Vec<u8>,
) -> Result<Vec<u8>, CryptoError> {
    if let EncryptAlgorithm::RsaOaep { label } = algorithm {
        return crate::asymmetric::rsa_oaep_decrypt(key, label, &data);
    }
    let key_bytes = secret_bytes(key)?;
    match algorithm {
        EncryptAlgorithm::AesGcm {
            iv,
            additional_data,
            tag_length,
        } => {
            let nonce_arr = validate_gcm_params(iv, *tag_length, Some(data.len()))?;
            let unbound = UnboundKey::new(aes_aead_alg(key_bytes)?, key_bytes)
                .map_err(|_| CryptoError::operation("Failed to initialize AES-GCM key."))?;
            let opening = LessSafeKey::new(unbound);
            let plaintext = opening
                .open_in_place(
                    Nonce::assume_unique_for_key(nonce_arr),
                    Aad::from(additional_data.as_slice()),
                    &mut data,
                )
                .map_err(|_| CryptoError::operation("AES-GCM decryption failed."))?;
            let len = plaintext.len();
            data.truncate(len);
            Ok(data)
        }
        EncryptAlgorithm::AesCbc { iv } => {
            let iv_arr = <[u8; 16]>::try_from(iv.as_slice())
                .map_err(|_| CryptoError::operation("The AES-CBC iv must be exactly 16 bytes."))?;
            if data.is_empty() || !data.len().is_multiple_of(AES_BLOCK_BYTES) {
                return Err(CryptoError::operation(
                    "The AES-CBC ciphertext length must be a non-zero multiple of 16 bytes.",
                ));
            }
            let unbound = UnboundCipherKey::new(aes_cipher_alg(key_bytes)?, key_bytes)
                .map_err(|_| CryptoError::operation("Failed to initialize AES-CBC key."))?;
            let decrypting = PaddedBlockDecryptingKey::cbc_pkcs7(unbound)
                .map_err(|_| CryptoError::operation("Failed to initialize AES-CBC cipher."))?;
            let plaintext = decrypting
                .decrypt(
                    &mut data,
                    DecryptionContext::Iv128(FixedLength::from(iv_arr)),
                )
                .map_err(|_| CryptoError::operation("AES-CBC decryption failed."))?;
            let len = plaintext.len();
            data.truncate(len);
            Ok(data)
        }
        EncryptAlgorithm::AesCtr { counter, length } => {
            aes_ctr_xor(key_bytes, counter, *length, &data)
        }
        EncryptAlgorithm::AesKw => {
            if data.len() < 24 || !data.len().is_multiple_of(8) {
                return Err(CryptoError::operation(
                    "The AES-KW ciphertext length must be a multiple of 8 bytes and at least 24 bytes.",
                ));
            }
            let out_len = data.len().saturating_sub(8);
            let kek = KeyEncryptionKey::new(aes_kw_cipher(key_bytes)?, key_bytes)
                .map_err(|_| CryptoError::operation("Failed to initialize AES-KW key."))?;
            let mut out = vec![0u8; out_len];
            let written = kek
                .unwrap(&data, &mut out)
                .map_err(|_| CryptoError::operation("AES-KW unwrap failed."))?
                .len();
            out.truncate(written);
            Ok(out)
        }
        EncryptAlgorithm::RsaOaep { .. } => {
            Err(CryptoError::operation("Unexpected RSA-OAEP dispatch."))
        }
    }
}

pub fn encrypt(
    algorithm: EncryptAlgorithm,
    key: &KeyData,
    data: Vec<u8>,
) -> Result<CryptoResult, CryptoError> {
    if matches!(algorithm, EncryptAlgorithm::AesKw) {
        return Err(CryptoError::not_supported(
            "AES-KW does not support the encrypt operation.",
        ));
    }
    require_key_match(key, algorithm.name(), KeyUsages::ENCRYPT)?;
    encrypt_raw(&algorithm, key, data).map(CryptoResult::Bytes)
}

pub fn decrypt(
    algorithm: EncryptAlgorithm,
    key: &KeyData,
    data: Vec<u8>,
) -> Result<CryptoResult, CryptoError> {
    if matches!(algorithm, EncryptAlgorithm::AesKw) {
        return Err(CryptoError::not_supported(
            "AES-KW does not support the decrypt operation.",
        ));
    }
    require_key_match(key, algorithm.name(), KeyUsages::DECRYPT)?;
    decrypt_raw(&algorithm, key, data).map(CryptoResult::Bytes)
}

fn hmac_algorithm(key: &KeyData) -> Result<hmac::Algorithm, CryptoError> {
    let KeyAlgorithm::Hmac { hash, .. } = key.algorithm() else {
        return Err(CryptoError::invalid_access(
            "The key algorithm does not match that of operation.",
        ));
    };
    Ok(hash.aws_lc_hmac())
}

pub fn sign(
    algorithm: SignAlgorithm,
    key: &KeyData,
    data: &[u8],
) -> Result<CryptoResult, CryptoError> {
    require_key_match(key, algorithm.name(), KeyUsages::SIGN)?;
    match algorithm {
        SignAlgorithm::Hmac => {
            let alg = hmac_algorithm(key)?;
            let signing_key = hmac::Key::new(alg, secret_bytes(key)?);
            Ok(CryptoResult::Bytes(
                hmac::sign(&signing_key, data).as_ref().to_vec(),
            ))
        }
        SignAlgorithm::RsassaPkcs1v15 => {
            crate::asymmetric::sign_rsa_pkcs1(key, data).map(CryptoResult::Bytes)
        }
        SignAlgorithm::RsaPss { salt_length } => {
            crate::asymmetric::sign_rsa_pss(key, salt_length, data).map(CryptoResult::Bytes)
        }
        SignAlgorithm::Ecdsa { hash } => {
            crate::asymmetric::sign_ecdsa(key, hash, data).map(CryptoResult::Bytes)
        }
        SignAlgorithm::Ed25519 => {
            crate::asymmetric::sign_ed25519(key, data).map(CryptoResult::Bytes)
        }
    }
}

pub fn verify(
    algorithm: SignAlgorithm,
    key: &KeyData,
    signature: &[u8],
    data: &[u8],
) -> Result<CryptoResult, CryptoError> {
    require_key_match(key, algorithm.name(), KeyUsages::VERIFY)?;
    match algorithm {
        SignAlgorithm::Hmac => {
            let alg = hmac_algorithm(key)?;
            let verifying_key = hmac::Key::new(alg, secret_bytes(key)?);
            Ok(CryptoResult::Bool(
                hmac::verify(&verifying_key, data, signature).is_ok(),
            ))
        }
        SignAlgorithm::RsassaPkcs1v15 => {
            crate::asymmetric::verify_rsa_pkcs1(key, signature, data).map(CryptoResult::Bool)
        }
        SignAlgorithm::RsaPss { salt_length } => {
            crate::asymmetric::verify_rsa_pss(key, salt_length, signature, data)
                .map(CryptoResult::Bool)
        }
        SignAlgorithm::Ecdsa { hash } => {
            crate::asymmetric::verify_ecdsa(key, hash, signature, data).map(CryptoResult::Bool)
        }
        SignAlgorithm::Ed25519 => {
            crate::asymmetric::verify_ed25519(key, signature, data).map(CryptoResult::Bool)
        }
    }
}

pub fn generate_key(
    algorithm: GenerateAlgorithm,
    extractable: bool,
    usages: KeyUsages,
) -> Result<CryptoResult, CryptoError> {
    let key = match algorithm {
        GenerateAlgorithm::Aes { algorithm, length } => {
            let allowed = if algorithm == AesAlgorithm::Kw {
                AES_KW_USAGES
            } else {
                AES_CIPHER_USAGES
            };
            // Web Crypto validates allowed usages before key length and checks
            // for an empty secret-key usage list only in the outer generateKey step.
            validate_allowed_usages(usages, allowed)?;
            let byte_len = validate_aes_gen_length(length)?;
            validate_non_empty_usages(usages)?;
            let bytes = random_bytes(byte_len)?;
            KeyData::new_secret(
                extractable,
                KeyAlgorithm::Aes {
                    name: algorithm.as_str(),
                    length,
                },
                usages,
                bytes,
            )
        }
        GenerateAlgorithm::Hmac { hash, length } => {
            validate_allowed_usages(usages, HMAC_USAGES)?;
            let bits = length.unwrap_or_else(|| hash.block_size_bits());
            if bits == 0 || bits > MAX_GENERATED_HMAC_KEY_BITS {
                return Err(CryptoError::operation(
                    "HMAC key length is zero or exceeds the supported maximum.",
                ));
            }
            validate_non_empty_usages(usages)?;
            let byte_len = usize::try_from(bits.div_ceil(8))
                .map_err(|_| CryptoError::operation("HMAC key length overflows."))?;
            let bytes = random_bytes(byte_len)?;
            KeyData::new_secret(
                extractable,
                KeyAlgorithm::Hmac { hash, length: bits },
                usages,
                bytes,
            )
        }
        GenerateAlgorithm::RsaHashed {
            algorithm,
            modulus_length,
            public_exponent,
            hash,
        } => {
            return crate::asymmetric::generate_rsa(
                algorithm,
                modulus_length,
                &public_exponent,
                hash,
                extractable,
                usages,
            );
        }
        GenerateAlgorithm::Ec {
            algorithm,
            named_curve,
        } => {
            return crate::asymmetric::generate_ec(algorithm, &named_curve, extractable, usages);
        }
        GenerateAlgorithm::Okp(algorithm) => {
            return crate::asymmetric::generate_okp(algorithm, extractable, usages);
        }
    };
    Ok(CryptoResult::Key(Arc::new(key)))
}

struct OutputLen(usize);

impl hkdf::KeyType for OutputLen {
    fn len(&self) -> usize {
        self.0
    }
}

fn derive_bits_raw(
    algorithm: &DeriveAlgorithm,
    base_key: &KeyData,
    length: Option<u32>,
) -> Result<Vec<u8>, CryptoError> {
    match algorithm {
        DeriveAlgorithm::Ecdh { public } => {
            return crate::asymmetric::derive_ecdh(base_key, public, length);
        }
        DeriveAlgorithm::X25519 { public } => {
            return crate::asymmetric::derive_x25519(base_key, public, length);
        }
        _ => {}
    }
    let key_bytes = secret_bytes(base_key)?;
    match algorithm {
        DeriveAlgorithm::Hkdf { hash, salt, info } => {
            let Some(bits) = length else {
                return Err(CryptoError::operation(
                    "HKDF deriveBits requires a non-null length.",
                ));
            };
            if bits % 8 != 0 {
                return Err(CryptoError::operation(
                    "HKDF deriveBits length must be a multiple of 8 bits.",
                ));
            }
            if bits == 0 {
                return Ok(Vec::new());
            }
            let byte_len = usize::try_from(bits / 8)
                .map_err(|_| CryptoError::operation("HKDF derived length overflows."))?;
            let max_bytes = hash.digest_len_bytes().saturating_mul(255);
            if byte_len > max_bytes {
                return Err(CryptoError::operation(
                    "The length provided for HKDF is too large.",
                ));
            }
            let salt = hkdf::Salt::new(hash.aws_lc_hkdf(), salt);
            let prk = salt.extract(key_bytes);
            let info_slice = [info.as_slice()];
            let okm = prk
                .expand(&info_slice, OutputLen(byte_len))
                .map_err(|_| CryptoError::operation("HKDF expansion failed."))?;
            let mut out = vec![0u8; byte_len];
            okm.fill(&mut out)
                .map_err(|_| CryptoError::operation("HKDF expansion failed."))?;
            Ok(out)
        }
        DeriveAlgorithm::Pbkdf2 {
            hash,
            salt,
            iterations,
        } => {
            let Some(bits) = length else {
                return Err(CryptoError::operation(
                    "PBKDF2 deriveBits requires a non-null length.",
                ));
            };
            if bits % 8 != 0 {
                return Err(CryptoError::operation(
                    "PBKDF2 deriveBits length must be a multiple of 8 bits.",
                ));
            }
            let Some(rounds) = NonZeroU32::new(*iterations) else {
                return Err(CryptoError::operation(
                    "PBKDF2 iterations must be greater than zero.",
                ));
            };
            if bits == 0 {
                return Ok(Vec::new());
            }
            let byte_len = usize::try_from(bits / 8)
                .map_err(|_| CryptoError::operation("PBKDF2 derived length overflows."))?;
            if byte_len > MAX_PBKDF2_DERIVED_BYTES {
                return Err(CryptoError::operation(
                    "PBKDF2 derived length exceeds the supported maximum.",
                ));
            }
            let mut out = vec![0u8; byte_len];
            pbkdf2::derive(hash.aws_lc_pbkdf2(), rounds, salt, key_bytes, &mut out);
            Ok(out)
        }
        DeriveAlgorithm::Ecdh { .. } | DeriveAlgorithm::X25519 { .. } => {
            Err(CryptoError::operation("Unexpected key agreement dispatch."))
        }
    }
}

pub fn derive_bits(
    algorithm: DeriveAlgorithm,
    base_key: &KeyData,
    length: Option<u32>,
) -> Result<CryptoResult, CryptoError> {
    require_key_match(base_key, algorithm.name(), KeyUsages::DERIVE_BITS)?;
    derive_bits_raw(&algorithm, base_key, length).map(CryptoResult::Bytes)
}

fn derived_key_length(
    derived: &DerivedKeyAlgorithm,
) -> Result<(Option<u32>, ImportAlgorithm), CryptoError> {
    match *derived {
        DerivedKeyAlgorithm::Aes { algorithm, length } => {
            let _ = validate_aes_gen_length(length)?;
            Ok((Some(u32::from(length)), ImportAlgorithm::Aes(algorithm)))
        }
        DerivedKeyAlgorithm::Hmac { hash, length } => {
            let bits = match length {
                None => hash.block_size_bits(),
                Some(0) => {
                    return Err(CryptoError::new(
                        crate::CryptoErrorKind::Type,
                        "Cannot get key length for HMAC with length 0.",
                    ));
                }
                Some(n) => n,
            };
            Ok((Some(bits), ImportAlgorithm::Hmac { hash, length }))
        }
        DerivedKeyAlgorithm::Hkdf => Ok((None, ImportAlgorithm::Hkdf)),
        DerivedKeyAlgorithm::Pbkdf2 => Ok((None, ImportAlgorithm::Pbkdf2)),
    }
}

pub fn derive_key(
    algorithm: DeriveAlgorithm,
    base_key: &KeyData,
    derived_key_type: DerivedKeyAlgorithm,
    extractable: bool,
    usages: KeyUsages,
) -> Result<CryptoResult, CryptoError> {
    require_key_match(base_key, algorithm.name(), KeyUsages::DERIVE_KEY)?;
    let (key_length, import_alg) = derived_key_length(&derived_key_type)?;
    let secret = derive_bits_raw(&algorithm, base_key, key_length)?;
    let key = import_key_data(
        KeyFormat::Raw,
        ImportKeyData::Bytes(secret),
        import_alg,
        extractable,
        usages,
    )?;
    Ok(CryptoResult::Key(Arc::new(key)))
}

fn expected_hmac_jwk_alg(hash: HashAlgorithm) -> &'static str {
    match hash {
        HashAlgorithm::Sha1 => "HS1",
        HashAlgorithm::Sha256 => "HS256",
        HashAlgorithm::Sha384 => "HS384",
        HashAlgorithm::Sha512 => "HS512",
    }
}

fn import_key_data(
    format: KeyFormat,
    data: ImportKeyData,
    algorithm: ImportAlgorithm,
    extractable: bool,
    usages: KeyUsages,
) -> Result<KeyData, CryptoError> {
    match algorithm {
        ImportAlgorithm::Aes(aes) => {
            let allowed = if aes == AesAlgorithm::Kw {
                AES_KW_USAGES
            } else {
                AES_CIPHER_USAGES
            };
            let (raw_bytes, length) = match (format, data) {
                (KeyFormat::Raw, ImportKeyData::Bytes(bytes)) => {
                    validate_allowed_usages(usages, allowed)?;
                    let length = validate_aes_import_bytes(bytes.len())?;
                    validate_non_empty_usages(usages)?;
                    (bytes, length)
                }
                (KeyFormat::Jwk, ImportKeyData::Jwk(jwk)) => {
                    validate_allowed_usages(usages, allowed)?;
                    let bytes = decode_oct_key_bytes(&jwk)?;
                    let length = validate_aes_import_bytes(bytes.len())?;
                    if let Some(alg) = jwk.alg.as_deref()
                        && alg != aes_jwk_alg(aes.as_str(), length)?
                    {
                        return Err(CryptoError::data(
                            "The JWK 'alg' member does not match the specified AES algorithm and key length.",
                        ));
                    }
                    validate_common_jwk(&jwk, "enc", extractable, usages)?;
                    validate_non_empty_usages(usages)?;
                    (bytes, length)
                }
                (KeyFormat::Pkcs8 | KeyFormat::Spki, _) => {
                    return Err(CryptoError::not_supported(
                        "Unsupported import key format for AES.",
                    ));
                }
                _ => {
                    return Err(CryptoError::new(
                        crate::CryptoErrorKind::Type,
                        "Key data type does not match the specified KeyFormat.",
                    ));
                }
            };
            Ok(KeyData::new_secret(
                extractable,
                KeyAlgorithm::Aes {
                    name: aes.as_str(),
                    length,
                },
                usages,
                raw_bytes,
            ))
        }
        ImportAlgorithm::Hmac { hash, length } => {
            let (raw_bytes, bit_length) = match (format, data) {
                (KeyFormat::Raw, ImportKeyData::Bytes(bytes)) => {
                    validate_allowed_usages(usages, HMAC_USAGES)?;
                    let bit_length = validate_hmac_import_length(bytes.len(), length)?;
                    validate_non_empty_usages(usages)?;
                    (bytes, bit_length)
                }
                (KeyFormat::Jwk, ImportKeyData::Jwk(jwk)) => {
                    validate_allowed_usages(usages, HMAC_USAGES)?;
                    let bytes = decode_oct_key_bytes(&jwk)?;
                    let bit_length = validate_hmac_import_length(bytes.len(), length)?;
                    if let Some(alg) = jwk.alg.as_deref()
                        && alg != expected_hmac_jwk_alg(hash)
                    {
                        return Err(CryptoError::data(
                            "The JWK 'alg' member does not match the specified HMAC hash algorithm.",
                        ));
                    }
                    validate_common_jwk(&jwk, "sig", extractable, usages)?;
                    validate_non_empty_usages(usages)?;
                    (bytes, bit_length)
                }
                (KeyFormat::Pkcs8 | KeyFormat::Spki, _) => {
                    return Err(CryptoError::not_supported(
                        "Unsupported import key format for HMAC.",
                    ));
                }
                _ => {
                    return Err(CryptoError::new(
                        crate::CryptoErrorKind::Type,
                        "Key data type does not match the specified KeyFormat.",
                    ));
                }
            };
            Ok(KeyData::new_secret(
                extractable,
                KeyAlgorithm::Hmac {
                    hash,
                    length: bit_length,
                },
                usages,
                raw_bytes,
            ))
        }
        ImportAlgorithm::Hkdf | ImportAlgorithm::Pbkdf2 => {
            let KeyFormat::Raw = format else {
                return Err(CryptoError::not_supported(
                    "Only the 'raw' key format is supported for HKDF and PBKDF2.",
                ));
            };
            let ImportKeyData::Bytes(bytes) = data else {
                return Err(CryptoError::new(
                    crate::CryptoErrorKind::Type,
                    "Key data must be a BufferSource for 'raw' import.",
                ));
            };
            if extractable {
                return Err(CryptoError::syntax("KDF keys are not extractable."));
            }
            validate_allowed_usages(usages, KDF_USAGES)?;
            validate_non_empty_usages(usages)?;
            let key_alg = if matches!(algorithm, ImportAlgorithm::Hkdf) {
                KeyAlgorithm::Hkdf
            } else {
                KeyAlgorithm::Pbkdf2
            };
            Ok(KeyData::new_secret(false, key_alg, usages, bytes))
        }
        ImportAlgorithm::RsaHashed { algorithm, hash } => {
            crate::asymmetric::import_rsa(algorithm, hash, format, data, extractable, usages)
        }
        ImportAlgorithm::Ec {
            algorithm,
            named_curve,
        } => {
            crate::asymmetric::import_ec(algorithm, &named_curve, format, data, extractable, usages)
        }
        ImportAlgorithm::Okp(algorithm) => {
            crate::asymmetric::import_okp(algorithm, format, data, extractable, usages)
        }
    }
}

pub fn import_key(
    format: KeyFormat,
    data: ImportKeyData,
    algorithm: ImportAlgorithm,
    extractable: bool,
    usages: KeyUsages,
) -> Result<CryptoResult, CryptoError> {
    let key = import_key_data(format, data, algorithm, extractable, usages)?;
    Ok(CryptoResult::Key(Arc::new(key)))
}

fn export_key_result(format: KeyFormat, key: &KeyData) -> Result<CryptoResult, CryptoError> {
    // Web Crypto checks whether the key's algorithm supports `exportKey`
    // (step 6 / wrapKey step 11) strictly before checking `key.extractable`.
    if matches!(key.algorithm(), KeyAlgorithm::Hkdf | KeyAlgorithm::Pbkdf2) {
        return Err(CryptoError::not_supported(
            "The key's algorithm does not support exportKey.",
        ));
    }
    if !key.extractable() {
        return Err(CryptoError::invalid_access("key is not extractable."));
    }
    if !matches!(key.material(), KeyMaterial::Secret(_)) {
        return crate::asymmetric::export_key(format, key);
    }
    let bytes = secret_bytes(key)?;
    match format {
        KeyFormat::Raw => Ok(CryptoResult::Bytes(bytes.to_vec())),
        KeyFormat::Jwk => export_symmetric_jwk(key.algorithm(), key.usages(), bytes)
            .map(Box::new)
            .map(CryptoResult::Jwk),
        KeyFormat::Pkcs8 | KeyFormat::Spki => Err(CryptoError::not_supported(
            "Unsupported export key format for secret key.",
        )),
    }
}

pub fn export_key(format: KeyFormat, key: &KeyData) -> Result<CryptoResult, CryptoError> {
    export_key_result(format, key)
}

pub fn wrap_key(
    format: KeyFormat,
    key: &KeyData,
    wrapping_key: &KeyData,
    wrap_algorithm: EncryptAlgorithm,
) -> Result<CryptoResult, CryptoError> {
    require_key_match(wrapping_key, wrap_algorithm.name(), KeyUsages::WRAP_KEY)?;
    let exported_bytes = match export_key_result(format, key)? {
        CryptoResult::Bytes(bytes) => bytes,
        CryptoResult::Jwk(jwk) => serialize_jwk_bytes(&jwk)?,
        _ => return Err(CryptoError::operation("Unexpected exportKey payload.")),
    };
    encrypt_raw(&wrap_algorithm, wrapping_key, exported_bytes).map(CryptoResult::Bytes)
}

pub fn unwrap_key(
    format: KeyFormat,
    wrapped_key: Vec<u8>,
    unwrapping_key: &KeyData,
    unwrap_algorithm: EncryptAlgorithm,
    unwrapped_key_algorithm: ImportAlgorithm,
    extractable: bool,
    usages: KeyUsages,
) -> Result<CryptoResult, CryptoError> {
    require_key_match(
        unwrapping_key,
        unwrap_algorithm.name(),
        KeyUsages::UNWRAP_KEY,
    )?;
    let bytes = decrypt_raw(&unwrap_algorithm, unwrapping_key, wrapped_key)?;
    let import_data = match format {
        KeyFormat::Jwk => {
            if matches!(
                unwrapped_key_algorithm,
                ImportAlgorithm::Hkdf | ImportAlgorithm::Pbkdf2
            ) {
                return Err(CryptoError::not_supported(
                    "Only the 'raw' key format is supported for HKDF and PBKDF2.",
                ));
            }
            ImportKeyData::Jwk(Box::new(parse_jwk_bytes(&bytes)?))
        }
        KeyFormat::Raw | KeyFormat::Pkcs8 | KeyFormat::Spki => ImportKeyData::Bytes(bytes),
    };
    let key = import_key_data(
        format,
        import_data,
        unwrapped_key_algorithm,
        extractable,
        usages,
    )?;
    Ok(CryptoResult::Key(Arc::new(key)))
}
