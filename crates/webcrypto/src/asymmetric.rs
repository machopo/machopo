//! Asymmetric Web Crypto algorithms (`RSASSA-PKCS1-v1_5`, `RSA-PSS`,
//! `RSA-OAEP`, `ECDSA`, `ECDH`, `Ed25519`, `X25519`) built strictly on
//! `aws-lc-rs`'s safe Rust API plus the strict DER codec in [`crate::asn1`].

use std::sync::Arc;

use aws_lc_rs::agreement;
use aws_lc_rs::encoding::{
    AsBigEndian, AsDer, Curve25519SeedBin, EcPrivateKeyBin, EcPublicKeyUncompressedBin, Pkcs8V1Der,
    PublicKeyX509Der,
};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{
    self, KeyPairComponents, KeySize, OaepAlgorithm, OaepPrivateDecryptingKey,
    OaepPublicEncryptingKey, PrivateDecryptingKey, PublicEncryptingKey, PublicKeyComponents,
};
use aws_lc_rs::signature::{
    self, EcdsaKeyPair, EcdsaSigningAlgorithm, EcdsaVerificationAlgorithm, Ed25519KeyPair,
    KeyPair as _, ParsedPublicKey, RsaEncoding, RsaParameters, UnparsedPublicKey,
};
use zeroize::Zeroize as _;

use crate::asn1::{
    self, OID_ED25519, OID_SECP256R1, OID_SECP384R1, OID_SECP521R1, OID_X25519, RsaPrivateDer,
};
use crate::jwk::{
    JsonWebKey, canonical_key_ops, decode_base64url_fixed, decode_base64url_uint, encode_base64url,
    validate_common_jwk,
};
use crate::symmetric::{validate_allowed_usages, validate_non_empty_usages};
use crate::{
    CryptoError, CryptoResult, EcAlgorithm, EcCurve, HashAlgorithm, ImportKeyData, KeyAlgorithm,
    KeyData, KeyFormat, KeyMaterial, KeyType, KeyUsages, OkpAlgorithm, RsaAlgorithm,
};

const MIN_RSA_MODULUS_BITS: u32 = 2048;
const MAX_RSA_MODULUS_BITS: u32 = 8192;
const MAX_RSA_EXPONENT_BITS: u32 = 33;

const RSA_OAEP_PUBLIC_USAGES: KeyUsages = KeyUsages::ENCRYPT.union(KeyUsages::WRAP_KEY);
const RSA_OAEP_PRIVATE_USAGES: KeyUsages = KeyUsages::DECRYPT.union(KeyUsages::UNWRAP_KEY);
const ECDH_PRIVATE_USAGES: KeyUsages = KeyUsages::DERIVE_KEY.union(KeyUsages::DERIVE_BITS);

impl RsaAlgorithm {
    pub(crate) const fn public_usages(self) -> KeyUsages {
        match self {
            Self::RsassaPkcs1v15 | Self::RsaPss => KeyUsages::VERIFY,
            Self::RsaOaep => RSA_OAEP_PUBLIC_USAGES,
        }
    }

    pub(crate) const fn private_usages(self) -> KeyUsages {
        match self {
            Self::RsassaPkcs1v15 | Self::RsaPss => KeyUsages::SIGN,
            Self::RsaOaep => RSA_OAEP_PRIVATE_USAGES,
        }
    }

    const fn jwk_use(self) -> &'static str {
        match self {
            Self::RsassaPkcs1v15 | Self::RsaPss => "sig",
            Self::RsaOaep => "enc",
        }
    }

    const fn jwk_alg(self, hash: HashAlgorithm) -> &'static str {
        match (self, hash) {
            (Self::RsassaPkcs1v15, HashAlgorithm::Sha1) => "RS1",
            (Self::RsassaPkcs1v15, HashAlgorithm::Sha256) => "RS256",
            (Self::RsassaPkcs1v15, HashAlgorithm::Sha384) => "RS384",
            (Self::RsassaPkcs1v15, HashAlgorithm::Sha512) => "RS512",
            (Self::RsaPss, HashAlgorithm::Sha1) => "PS1",
            (Self::RsaPss, HashAlgorithm::Sha256) => "PS256",
            (Self::RsaPss, HashAlgorithm::Sha384) => "PS384",
            (Self::RsaPss, HashAlgorithm::Sha512) => "PS512",
            (Self::RsaOaep, HashAlgorithm::Sha1) => "RSA-OAEP",
            (Self::RsaOaep, HashAlgorithm::Sha256) => "RSA-OAEP-256",
            (Self::RsaOaep, HashAlgorithm::Sha384) => "RSA-OAEP-384",
            (Self::RsaOaep, HashAlgorithm::Sha512) => "RSA-OAEP-512",
        }
    }
}

impl EcCurve {
    pub(crate) const fn oid(self) -> &'static [u8] {
        match self {
            Self::P256 => OID_SECP256R1,
            Self::P384 => OID_SECP384R1,
            Self::P521 => OID_SECP521R1,
        }
    }

    pub(crate) const fn coord_len(self) -> usize {
        match self {
            Self::P256 => 32,
            Self::P384 => 48,
            Self::P521 => 66,
        }
    }

    const fn ecdsa_jwk_alg(self) -> &'static str {
        match self {
            Self::P256 => "ES256",
            Self::P384 => "ES384",
            Self::P521 => "ES512",
        }
    }

    fn aws_lc_agreement(self) -> &'static agreement::Algorithm {
        match self {
            Self::P256 => &agreement::ECDH_P256,
            Self::P384 => &agreement::ECDH_P384,
            Self::P521 => &agreement::ECDH_P521,
        }
    }

    fn canonical_verify_alg(self) -> &'static EcdsaVerificationAlgorithm {
        match self {
            Self::P256 => &signature::ECDSA_P256_SHA256_ASN1,
            Self::P384 => &signature::ECDSA_P384_SHA384_ASN1,
            Self::P521 => &signature::ECDSA_P521_SHA512_ASN1,
        }
    }

    fn signing_alg(
        self,
        hash: HashAlgorithm,
    ) -> Result<&'static EcdsaSigningAlgorithm, CryptoError> {
        match (self, hash) {
            (Self::P256, HashAlgorithm::Sha256) => Ok(&signature::ECDSA_P256_SHA256_FIXED_SIGNING),
            (Self::P384, HashAlgorithm::Sha384) => Ok(&signature::ECDSA_P384_SHA384_FIXED_SIGNING),
            (Self::P521, HashAlgorithm::Sha256) => Ok(&signature::ECDSA_P521_SHA256_FIXED_SIGNING),
            (Self::P521, HashAlgorithm::Sha384) => Ok(&signature::ECDSA_P521_SHA384_FIXED_SIGNING),
            (Self::P521, HashAlgorithm::Sha512) => Ok(&signature::ECDSA_P521_SHA512_FIXED_SIGNING),
            _ => Err(CryptoError::not_supported(format!(
                "ECDSA signing with {} and {} is not supported by aws-lc-rs's safe API.",
                self.as_str(),
                hash.as_str(),
            ))),
        }
    }

    /// Maps `(self, hash)` to `aws-lc-rs`'s ASN.1 ECDSA verifier, covering 11
    /// of 12 Web Crypto pairs (only `P-384` + `SHA-1` lacks a constant).
    fn verify_asn1_alg(
        self,
        hash: HashAlgorithm,
    ) -> Result<&'static EcdsaVerificationAlgorithm, CryptoError> {
        match (self, hash) {
            (Self::P256, HashAlgorithm::Sha1) => Ok(&signature::ECDSA_P256_SHA1_ASN1),
            (Self::P256, HashAlgorithm::Sha256) => Ok(&signature::ECDSA_P256_SHA256_ASN1),
            (Self::P256, HashAlgorithm::Sha384) => Ok(&signature::ECDSA_P256_SHA384_ASN1),
            (Self::P256, HashAlgorithm::Sha512) => Ok(&signature::ECDSA_P256_SHA512_ASN1),
            (Self::P384, HashAlgorithm::Sha256) => Ok(&signature::ECDSA_P384_SHA256_ASN1),
            (Self::P384, HashAlgorithm::Sha384) => Ok(&signature::ECDSA_P384_SHA384_ASN1),
            (Self::P384, HashAlgorithm::Sha512) => Ok(&signature::ECDSA_P384_SHA512_ASN1),
            (Self::P521, HashAlgorithm::Sha1) => Ok(&signature::ECDSA_P521_SHA1_ASN1),
            (Self::P521, HashAlgorithm::Sha256) => Ok(&signature::ECDSA_P521_SHA256_ASN1),
            (Self::P521, HashAlgorithm::Sha384) => Ok(&signature::ECDSA_P521_SHA384_ASN1),
            (Self::P521, HashAlgorithm::Sha512) => Ok(&signature::ECDSA_P521_SHA512_ASN1),
            (Self::P384, HashAlgorithm::Sha1) => Err(CryptoError::not_supported(
                "ECDSA verification with P-384 and SHA-1 is not supported by aws-lc-rs's safe API.",
            )),
        }
    }
}

impl EcAlgorithm {
    pub(crate) const fn public_usages(self) -> KeyUsages {
        match self {
            Self::Ecdsa => KeyUsages::VERIFY,
            Self::Ecdh => KeyUsages::EMPTY,
        }
    }

    pub(crate) const fn private_usages(self) -> KeyUsages {
        match self {
            Self::Ecdsa => KeyUsages::SIGN,
            Self::Ecdh => ECDH_PRIVATE_USAGES,
        }
    }

    const fn jwk_use(self) -> &'static str {
        match self {
            Self::Ecdsa => "sig",
            Self::Ecdh => "enc",
        }
    }
}

impl OkpAlgorithm {
    const fn oid(self) -> &'static [u8] {
        match self {
            Self::Ed25519 => OID_ED25519,
            Self::X25519 => OID_X25519,
        }
    }

    pub(crate) const fn public_usages(self) -> KeyUsages {
        match self {
            Self::Ed25519 => KeyUsages::VERIFY,
            Self::X25519 => KeyUsages::EMPTY,
        }
    }

    pub(crate) const fn private_usages(self) -> KeyUsages {
        match self {
            Self::Ed25519 => KeyUsages::SIGN,
            Self::X25519 => ECDH_PRIVATE_USAGES,
        }
    }

    const fn jwk_use(self) -> &'static str {
        match self {
            Self::Ed25519 => "sig",
            Self::X25519 => "enc",
        }
    }
}

fn oaep_algorithm(hash: HashAlgorithm) -> &'static OaepAlgorithm {
    match hash {
        HashAlgorithm::Sha1 => &rsa::OAEP_SHA1_MGF1SHA1,
        HashAlgorithm::Sha256 => &rsa::OAEP_SHA256_MGF1SHA256,
        HashAlgorithm::Sha384 => &rsa::OAEP_SHA384_MGF1SHA384,
        HashAlgorithm::Sha512 => &rsa::OAEP_SHA512_MGF1SHA512,
    }
}

fn rsa_pkcs1_signing(hash: HashAlgorithm) -> Result<&'static dyn RsaEncoding, CryptoError> {
    match hash {
        HashAlgorithm::Sha256 => Ok(&signature::RSA_PKCS1_SHA256),
        HashAlgorithm::Sha384 => Ok(&signature::RSA_PKCS1_SHA384),
        HashAlgorithm::Sha512 => Ok(&signature::RSA_PKCS1_SHA512),
        HashAlgorithm::Sha1 => Err(CryptoError::not_supported(
            "RSASSA-PKCS1-v1_5 signing with SHA-1 is not supported by aws-lc-rs's safe API.",
        )),
    }
}

fn rsa_pkcs1_verify(hash: HashAlgorithm) -> &'static RsaParameters {
    match hash {
        HashAlgorithm::Sha1 => &signature::RSA_PKCS1_2048_8192_SHA1_FOR_LEGACY_USE_ONLY,
        HashAlgorithm::Sha256 => &signature::RSA_PKCS1_2048_8192_SHA256,
        HashAlgorithm::Sha384 => &signature::RSA_PKCS1_2048_8192_SHA384,
        HashAlgorithm::Sha512 => &signature::RSA_PKCS1_2048_8192_SHA512,
    }
}

fn rsa_pss_signing(hash: HashAlgorithm) -> Result<&'static dyn RsaEncoding, CryptoError> {
    match hash {
        HashAlgorithm::Sha256 => Ok(&signature::RSA_PSS_SHA256),
        HashAlgorithm::Sha384 => Ok(&signature::RSA_PSS_SHA384),
        HashAlgorithm::Sha512 => Ok(&signature::RSA_PSS_SHA512),
        HashAlgorithm::Sha1 => Err(CryptoError::not_supported(
            "RSA-PSS signing with SHA-1 is not supported by aws-lc-rs's safe API.",
        )),
    }
}

fn rsa_pss_verify(hash: HashAlgorithm) -> Result<&'static RsaParameters, CryptoError> {
    match hash {
        HashAlgorithm::Sha256 => Ok(&signature::RSA_PSS_2048_8192_SHA256),
        HashAlgorithm::Sha384 => Ok(&signature::RSA_PSS_2048_8192_SHA384),
        HashAlgorithm::Sha512 => Ok(&signature::RSA_PSS_2048_8192_SHA512),
        HashAlgorithm::Sha1 => Err(CryptoError::not_supported(
            "RSA-PSS verification with SHA-1 is not supported by aws-lc-rs's safe API.",
        )),
    }
}

fn strip_leading_zeros(bytes: &[u8]) -> &[u8] {
    let first = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
    &bytes[first..]
}

fn unsigned_bit_length(trimmed: &[u8]) -> Option<u32> {
    let (&first, rest) = trimmed.split_first()?;
    let rest_bits = u32::try_from(rest.len()).ok()?.checked_mul(8)?;
    let lead_bits = 8u32.saturating_sub(first.leading_zeros());
    rest_bits.checked_add(lead_bits)
}

fn validate_rsa_public_numbers(n: &[u8], e: &[u8]) -> Result<u32, CryptoError> {
    let Some(mod_bits) = unsigned_bit_length(n) else {
        return Err(CryptoError::data("RSA modulus must be positive."));
    };
    let Some(exp_bits) = unsigned_bit_length(e) else {
        return Err(CryptoError::data("RSA public exponent must be positive."));
    };
    let is_odd = (e.last().copied().unwrap_or(0) & 1) == 1;
    if exp_bits < 2 || !is_odd {
        return Err(CryptoError::data(
            "RSA public exponent must be an odd integer greater than or equal to 3.",
        ));
    }
    if !(MIN_RSA_MODULUS_BITS..=MAX_RSA_MODULUS_BITS).contains(&mod_bits) {
        return Err(CryptoError::not_supported(
            "RSA modulus length must be between 2048 and 8192 bits.",
        ));
    }
    if exp_bits > MAX_RSA_EXPONENT_BITS {
        return Err(CryptoError::not_supported(
            "RSA public exponent exceeds the 33-bit limit supported by aws-lc-rs.",
        ));
    }
    Ok(mod_bits)
}

fn require_key_type(key: &KeyData, expected: KeyType) -> Result<(), CryptoError> {
    if key.key_type() != expected {
        return Err(CryptoError::invalid_access(
            "The provided CryptoKey type does not permit this operation.",
        ));
    }
    Ok(())
}

fn check_pss_salt_length(
    modulus_length: u32,
    hash: HashAlgorithm,
    salt_length: u32,
) -> Result<(), CryptoError> {
    let em_bits = modulus_length.saturating_sub(1);
    let em_len = em_bits.div_ceil(8);
    let hash_len = u32::try_from(hash.digest_len_bytes())
        .map_err(|_| CryptoError::operation("Digest length overflow."))?;
    if em_len < hash_len.saturating_add(2)
        || salt_length > em_len.saturating_sub(hash_len).saturating_sub(2)
    {
        return Err(CryptoError::operation(
            "The RSA-PSS saltLength is too large for the key modulus and hash.",
        ));
    }
    if salt_length != hash_len {
        return Err(CryptoError::not_supported(
            "RSA-PSS currently supports only saltLength equal to the hash digest length.",
        ));
    }
    Ok(())
}

fn parse_curve(name: &str) -> Result<EcCurve, CryptoError> {
    EcCurve::from_name(name)
        .ok_or_else(|| CryptoError::not_supported(format!("Unsupported EC namedCurve '{name}'.")))
}

/// Validates a SEC1 uncompressed (`0x04 || x || y`) or compressed
/// (`0x02`/`0x03 || x`) elliptic-curve point on `curve` and normalizes it to
/// the canonical uncompressed form via `aws-lc-rs`.
pub(crate) fn canonicalize_ec_point(curve: EcCurve, point: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let coord = curve.coord_len();
    let uncompressed_len = coord.saturating_mul(2).saturating_add(1);
    let compressed_len = coord.saturating_add(1);
    let valid_form = match point.first().copied() {
        Some(0x04) => point.len() == uncompressed_len,
        Some(0x02 | 0x03) => point.len() == compressed_len,
        _ => false,
    };
    if !valid_form {
        return Err(CryptoError::data(
            "Invalid SEC1 elliptic-curve public point encoding.",
        ));
    }
    let parsed = ParsedPublicKey::new(curve.canonical_verify_alg(), point)
        .map_err(|_| CryptoError::data("EC public point does not lie on the specified curve."))?;
    let spki = AsDer::<PublicKeyX509Der<'static>>::as_der(&parsed)
        .map_err(|_| CryptoError::data("Failed to canonicalize EC public point."))?;
    let uncompressed = asn1::parse_ec_spki(spki.as_ref(), curve.oid(), false)?;
    if uncompressed.len() != uncompressed_len || uncompressed.first().copied() != Some(0x04) {
        return Err(CryptoError::data(
            "Unexpected canonical EC public point encoding.",
        ));
    }
    Ok(uncompressed.to_vec())
}

fn left_pad_scalar(bytes: &[u8], width: usize) -> Result<Vec<u8>, CryptoError> {
    let trimmed = strip_leading_zeros(bytes);
    if trimmed.len() > width {
        return Err(CryptoError::operation(
            "EC private scalar exceeds curve coordinate width.",
        ));
    }
    let mut out = vec![0u8; width];
    let offset = width.saturating_sub(trimmed.len());
    out[offset..].copy_from_slice(trimmed);
    Ok(out)
}

pub(crate) fn derive_ec_public_point(
    curve: EcCurve,
    scalar: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let priv_key = agreement::PrivateKey::from_private_key(curve.aws_lc_agreement(), scalar)
        .map_err(|_| CryptoError::data("Invalid EC private key scalar."))?;
    let pub_key = priv_key
        .compute_public_key()
        .map_err(|_| CryptoError::data("Failed to compute EC public point."))?;
    let raw = AsBigEndian::<EcPublicKeyUncompressedBin<'static>>::as_be_bytes(&pub_key)
        .map_err(|_| CryptoError::data("Failed to encode EC public point."))?;
    Ok(raw.as_ref().to_vec())
}

pub(crate) fn derive_okp_public(
    algorithm: OkpAlgorithm,
    seed: &[u8; 32],
) -> Result<[u8; 32], CryptoError> {
    match algorithm {
        OkpAlgorithm::Ed25519 => {
            let pair = Ed25519KeyPair::from_seed_unchecked(seed)
                .map_err(|_| CryptoError::data("Invalid Ed25519 private key seed."))?;
            <[u8; 32]>::try_from(pair.public_key().as_ref())
                .map_err(|_| CryptoError::operation("Unexpected Ed25519 public key length."))
        }
        OkpAlgorithm::X25519 => {
            let priv_key = agreement::PrivateKey::from_private_key(&agreement::X25519, seed)
                .map_err(|_| CryptoError::data("Invalid X25519 private key."))?;
            let pub_key = priv_key
                .compute_public_key()
                .map_err(|_| CryptoError::data("Failed to compute X25519 public key."))?;
            <[u8; 32]>::try_from(pub_key.as_ref())
                .map_err(|_| CryptoError::operation("Unexpected X25519 public key length."))
        }
    }
}

/// Encrypts `data` using an `RSA-OAEP` public key.
pub fn rsa_oaep_encrypt(key: &KeyData, label: &[u8], data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    require_key_type(key, KeyType::Public)?;
    let KeyAlgorithm::RsaHashed { hash, .. } = key.algorithm() else {
        return Err(CryptoError::invalid_access(
            "The key algorithm does not match RSA-OAEP.",
        ));
    };
    let KeyMaterial::RsaPublic { n, e } = key.material() else {
        return Err(CryptoError::invalid_access("Expected RSA public key."));
    };
    let pub_key: PublicEncryptingKey = PublicKeyComponents { n, e }
        .try_into()
        .map_err(|_| CryptoError::operation("Failed to initialize RSA-OAEP public key."))?;
    let oaep = OaepPublicEncryptingKey::new(pub_key)
        .map_err(|_| CryptoError::operation("Failed to initialize RSA-OAEP cipher."))?;
    let mut out = vec![0u8; oaep.ciphertext_size()];
    let label_opt = (!label.is_empty()).then_some(label);
    let written = oaep
        .encrypt(oaep_algorithm(*hash), data, &mut out, label_opt)
        .map_err(|_| CryptoError::operation("RSA-OAEP encryption failed."))?
        .len();
    out.truncate(written);
    Ok(out)
}

/// Decrypts `data` using an `RSA-OAEP` private key.
pub fn rsa_oaep_decrypt(key: &KeyData, label: &[u8], data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    require_key_type(key, KeyType::Private)?;
    let KeyAlgorithm::RsaHashed { hash, .. } = key.algorithm() else {
        return Err(CryptoError::invalid_access(
            "The key algorithm does not match RSA-OAEP.",
        ));
    };
    let KeyMaterial::RsaPrivatePkcs8(pkcs8) = key.material() else {
        return Err(CryptoError::invalid_access("Expected RSA private key."));
    };
    let priv_key = PrivateDecryptingKey::from_pkcs8(pkcs8)
        .map_err(|_| CryptoError::operation("Failed to initialize RSA-OAEP private key."))?;
    let oaep = OaepPrivateDecryptingKey::new(priv_key)
        .map_err(|_| CryptoError::operation("Failed to initialize RSA-OAEP cipher."))?;
    let mut out = vec![0u8; oaep.min_output_size()];
    let label_opt = (!label.is_empty()).then_some(label);
    let written = oaep
        .decrypt(oaep_algorithm(*hash), data, &mut out, label_opt)
        .map_err(|_| CryptoError::operation("RSA-OAEP decryption failed."))?
        .len();
    out.truncate(written);
    Ok(out)
}

pub fn sign_rsa_pkcs1(key: &KeyData, data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    require_key_type(key, KeyType::Private)?;
    let KeyAlgorithm::RsaHashed { hash, .. } = key.algorithm() else {
        return Err(CryptoError::invalid_access(
            "The key algorithm does not match RSASSA-PKCS1-v1_5.",
        ));
    };
    let encoding = rsa_pkcs1_signing(*hash)?;
    let KeyMaterial::RsaPrivatePkcs8(pkcs8) = key.material() else {
        return Err(CryptoError::invalid_access("Expected RSA private key."));
    };
    let pair = rsa::KeyPair::from_pkcs8(pkcs8)
        .map_err(|_| CryptoError::operation("Failed to initialize RSA signing key."))?;
    let mut sig = vec![0u8; pair.public_modulus_len()];
    pair.sign(encoding, &SystemRandom::new(), data, &mut sig)
        .map_err(|_| CryptoError::operation("RSASSA-PKCS1-v1_5 signing failed."))?;
    Ok(sig)
}

pub fn verify_rsa_pkcs1(
    key: &KeyData,
    signature_bytes: &[u8],
    data: &[u8],
) -> Result<bool, CryptoError> {
    require_key_type(key, KeyType::Public)?;
    let KeyAlgorithm::RsaHashed { hash, .. } = key.algorithm() else {
        return Err(CryptoError::invalid_access(
            "The key algorithm does not match RSASSA-PKCS1-v1_5.",
        ));
    };
    let KeyMaterial::RsaPublic { n, e } = key.material() else {
        return Err(CryptoError::invalid_access("Expected RSA public key."));
    };
    let components = PublicKeyComponents { n, e };
    Ok(components
        .verify(rsa_pkcs1_verify(*hash), data, signature_bytes)
        .is_ok())
}

pub fn sign_rsa_pss(key: &KeyData, salt_length: u32, data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    require_key_type(key, KeyType::Private)?;
    let KeyAlgorithm::RsaHashed {
        modulus_length,
        hash,
        ..
    } = key.algorithm()
    else {
        return Err(CryptoError::invalid_access(
            "The key algorithm does not match RSA-PSS.",
        ));
    };
    check_pss_salt_length(*modulus_length, *hash, salt_length)?;
    let encoding = rsa_pss_signing(*hash)?;
    let KeyMaterial::RsaPrivatePkcs8(pkcs8) = key.material() else {
        return Err(CryptoError::invalid_access("Expected RSA private key."));
    };
    let pair = rsa::KeyPair::from_pkcs8(pkcs8)
        .map_err(|_| CryptoError::operation("Failed to initialize RSA-PSS signing key."))?;
    let mut sig = vec![0u8; pair.public_modulus_len()];
    pair.sign(encoding, &SystemRandom::new(), data, &mut sig)
        .map_err(|_| CryptoError::operation("RSA-PSS signing failed."))?;
    Ok(sig)
}

pub fn verify_rsa_pss(
    key: &KeyData,
    salt_length: u32,
    signature_bytes: &[u8],
    data: &[u8],
) -> Result<bool, CryptoError> {
    require_key_type(key, KeyType::Public)?;
    let KeyAlgorithm::RsaHashed {
        modulus_length,
        hash,
        ..
    } = key.algorithm()
    else {
        return Err(CryptoError::invalid_access(
            "The key algorithm does not match RSA-PSS.",
        ));
    };
    check_pss_salt_length(*modulus_length, *hash, salt_length)?;
    let params = rsa_pss_verify(*hash)?;
    let KeyMaterial::RsaPublic { n, e } = key.material() else {
        return Err(CryptoError::invalid_access("Expected RSA public key."));
    };
    let components = PublicKeyComponents { n, e };
    Ok(components.verify(params, data, signature_bytes).is_ok())
}

pub fn sign_ecdsa(key: &KeyData, hash: HashAlgorithm, data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    require_key_type(key, KeyType::Private)?;
    let KeyAlgorithm::Ec { named_curve, .. } = key.algorithm() else {
        return Err(CryptoError::invalid_access(
            "The key algorithm does not match ECDSA.",
        ));
    };
    let curve = parse_curve(named_curve)?;
    let alg = curve.signing_alg(hash)?;
    let KeyMaterial::EcPrivate { d, public_point } = key.material() else {
        return Err(CryptoError::invalid_access("Expected EC private key."));
    };
    let pair = EcdsaKeyPair::from_private_key_and_public_key(alg, d, public_point)
        .map_err(|_| CryptoError::operation("Failed to initialize ECDSA signing key."))?;
    let sig = pair
        .sign(&SystemRandom::new(), data)
        .map_err(|_| CryptoError::operation("ECDSA signing failed."))?;
    Ok(sig.as_ref().to_vec())
}

pub fn verify_ecdsa(
    key: &KeyData,
    hash: HashAlgorithm,
    signature_bytes: &[u8],
    data: &[u8],
) -> Result<bool, CryptoError> {
    require_key_type(key, KeyType::Public)?;
    let KeyAlgorithm::Ec { named_curve, .. } = key.algorithm() else {
        return Err(CryptoError::invalid_access(
            "The key algorithm does not match ECDSA.",
        ));
    };
    let curve = parse_curve(named_curve)?;
    let alg = curve.verify_asn1_alg(hash)?;
    let KeyMaterial::EcPublic(point) = key.material() else {
        return Err(CryptoError::invalid_access("Expected EC public key."));
    };
    let Some(der_sig) = asn1::ecdsa_p1363_to_der(signature_bytes, curve.coord_len()) else {
        return Ok(false);
    };
    let verifier = UnparsedPublicKey::new(alg, point.as_slice());
    Ok(verifier.verify(data, &der_sig).is_ok())
}

pub fn sign_ed25519(key: &KeyData, data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    require_key_type(key, KeyType::Private)?;
    let KeyMaterial::OkpPrivate { seed, .. } = key.material() else {
        return Err(CryptoError::invalid_access("Expected Ed25519 private key."));
    };
    let pair = Ed25519KeyPair::from_seed_unchecked(seed)
        .map_err(|_| CryptoError::operation("Failed to initialize Ed25519 signing key."))?;
    let sig = pair
        .try_sign(data)
        .map_err(|_| CryptoError::operation("Ed25519 signing failed."))?;
    Ok(sig.as_ref().to_vec())
}

/// The five canonical little-endian `y`-coordinates (with bit 255 cleared) that
/// enumerate the complete 8-element torsion subgroup `E[8]` of Edwards25519:
/// `(0, ±1)`, `(±i, 0)`, and the four order-8 points. Rejecting these on `A`
/// and `R` enforces RFC 8032 / Web Crypto small-order rejection even when
/// `aws-lc-rs` accepts the cofactorless verification equation.
const ED25519_SMALL_ORDER_Y: [[u8; 32]; 5] = [
    [0; 32],
    [
        1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0,
    ],
    [
        0xec, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0x7f,
    ],
    [
        0xc7, 0x17, 0x6a, 0x70, 0x3d, 0x4d, 0xd8, 0x4f, 0xba, 0x3c, 0x0b, 0x76, 0x0d, 0x10, 0x67,
        0x0f, 0x2a, 0x20, 0x53, 0xfa, 0x2c, 0x39, 0xcc, 0xc6, 0x4e, 0xc7, 0xfd, 0x77, 0x92, 0xac,
        0x03, 0x7a,
    ],
    [
        0x26, 0xe8, 0x95, 0x8f, 0xc2, 0xb2, 0x27, 0xb0, 0x45, 0xc3, 0xf4, 0x89, 0xf2, 0xef, 0x98,
        0xf0, 0xd5, 0xdf, 0xac, 0x05, 0xd3, 0xc6, 0x33, 0x39, 0xb1, 0x38, 0x02, 0x88, 0x6d, 0x53,
        0xfc, 0x05,
    ],
];

fn is_ed25519_small_order(encoded: &[u8]) -> bool {
    let Ok(mut y) = <[u8; 32]>::try_from(encoded) else {
        return true;
    };
    y[31] &= 0x7f;
    ED25519_SMALL_ORDER_Y.contains(&y)
}

pub fn verify_ed25519(
    key: &KeyData,
    signature_bytes: &[u8],
    data: &[u8],
) -> Result<bool, CryptoError> {
    require_key_type(key, KeyType::Public)?;
    let KeyMaterial::OkpPublic(public) = key.material() else {
        return Err(CryptoError::invalid_access("Expected Ed25519 public key."));
    };
    if signature_bytes.len() != 64 {
        return Ok(false);
    }
    if is_ed25519_small_order(public) || is_ed25519_small_order(&signature_bytes[..32]) {
        return Ok(false);
    }
    let verifier = UnparsedPublicKey::new(&signature::ED25519, public.as_slice());
    Ok(verifier.verify(data, signature_bytes).is_ok())
}

fn truncate_bits(mut secret: Vec<u8>, length: Option<u32>) -> Result<Vec<u8>, CryptoError> {
    let Some(bits) = length else {
        return Ok(secret);
    };
    let total_bits = u64::try_from(secret.len())
        .ok()
        .and_then(|n| n.checked_mul(8))
        .ok_or_else(|| CryptoError::operation("Shared secret length overflow."))?;
    if u64::from(bits) > total_bits {
        secret.zeroize();
        return Err(CryptoError::operation(
            "Requested derived bit length exceeds the shared secret length.",
        ));
    }
    if bits == 0 {
        secret.zeroize();
        return Ok(Vec::new());
    }
    let byte_len = usize::try_from(bits.div_ceil(8))
        .map_err(|_| CryptoError::operation("Derived bit length overflow."))?;
    secret.truncate(byte_len);
    let remainder = bits % 8;
    if remainder != 0
        && let Some(last) = secret.last_mut()
    {
        *last &= 0xffu8.wrapping_shl(8u32.saturating_sub(remainder));
    }
    Ok(secret)
}

pub fn derive_ecdh(
    base_key: &KeyData,
    peer_public: &KeyData,
    length: Option<u32>,
) -> Result<Vec<u8>, CryptoError> {
    require_key_type(base_key, KeyType::Private)?;
    require_key_type(peer_public, KeyType::Public)?;
    let KeyAlgorithm::Ec {
        named_curve: base_curve_name,
        ..
    } = base_key.algorithm()
    else {
        return Err(CryptoError::invalid_access(
            "The base key algorithm is not ECDH.",
        ));
    };
    if peer_public.algorithm().name() != "ECDH" {
        return Err(CryptoError::invalid_access(
            "The ECDH public parameter key algorithm does not match.",
        ));
    }
    let KeyAlgorithm::Ec {
        named_curve: peer_curve_name,
        ..
    } = peer_public.algorithm()
    else {
        return Err(CryptoError::invalid_access(
            "The ECDH public parameter key algorithm does not match.",
        ));
    };
    if base_curve_name != peer_curve_name {
        return Err(CryptoError::invalid_access(
            "The ECDH public key namedCurve does not match the base key.",
        ));
    }
    let curve = parse_curve(base_curve_name)?;
    let KeyMaterial::EcPrivate { d, .. } = base_key.material() else {
        return Err(CryptoError::invalid_access("Expected EC private key."));
    };
    let KeyMaterial::EcPublic(peer_point) = peer_public.material() else {
        return Err(CryptoError::invalid_access("Expected EC public key."));
    };
    let priv_key = agreement::PrivateKey::from_private_key(curve.aws_lc_agreement(), d)
        .map_err(|_| CryptoError::operation("Failed to initialize ECDH private key."))?;
    let peer = agreement::UnparsedPublicKey::new(curve.aws_lc_agreement(), peer_point.as_slice());
    let secret = agreement::agree(
        &priv_key,
        peer,
        CryptoError::operation("ECDH key agreement failed."),
        |shared| Ok(shared.to_vec()),
    )?;
    truncate_bits(secret, length)
}

pub fn derive_x25519(
    base_key: &KeyData,
    peer_public: &KeyData,
    length: Option<u32>,
) -> Result<Vec<u8>, CryptoError> {
    require_key_type(base_key, KeyType::Private)?;
    require_key_type(peer_public, KeyType::Public)?;
    if peer_public.algorithm().name() != "X25519" {
        return Err(CryptoError::invalid_access(
            "The X25519 public parameter key algorithm does not match.",
        ));
    }
    let KeyMaterial::OkpPrivate { seed, .. } = base_key.material() else {
        return Err(CryptoError::invalid_access("Expected X25519 private key."));
    };
    let KeyMaterial::OkpPublic(peer_bytes) = peer_public.material() else {
        return Err(CryptoError::invalid_access("Expected X25519 public key."));
    };
    let priv_key = agreement::PrivateKey::from_private_key(&agreement::X25519, seed)
        .map_err(|_| CryptoError::operation("Failed to initialize X25519 private key."))?;
    let peer = agreement::UnparsedPublicKey::new(&agreement::X25519, peer_bytes.as_slice());
    let secret = agreement::agree(
        &priv_key,
        peer,
        CryptoError::operation("X25519 key agreement failed."),
        |shared| {
            // RFC 7748 section 6.1 and Web Crypto reject the all-zero output.
            if shared.iter().fold(0u8, |acc, &b| acc | b) == 0 {
                return Err(CryptoError::operation(
                    "X25519 produced the all-zero shared secret.",
                ));
            }
            Ok(shared.to_vec())
        },
    )?;
    truncate_bits(secret, length)
}

fn key_pair_result(public: KeyData, private: KeyData) -> CryptoResult {
    CryptoResult::KeyPair {
        public_key: Arc::new(public),
        private_key: Arc::new(private),
    }
}

pub fn generate_rsa(
    algorithm: RsaAlgorithm,
    modulus_length: u32,
    public_exponent: &[u8],
    hash: HashAlgorithm,
    extractable: bool,
    usages: KeyUsages,
) -> Result<CryptoResult, CryptoError> {
    let allowed = algorithm.public_usages().union(algorithm.private_usages());
    validate_allowed_usages(usages, allowed)?;
    let trimmed_exp = strip_leading_zeros(public_exponent);
    let exp_is_odd = (trimmed_exp.last().copied().unwrap_or(0) & 1) == 1;
    let exp_bits = unsigned_bit_length(trimmed_exp).unwrap_or(0);
    if exp_bits < 2 || !exp_is_odd {
        return Err(CryptoError::operation(
            "RSA publicExponent must be an odd integer greater than or equal to 3.",
        ));
    }
    if trimmed_exp != [0x01, 0x00, 0x01] {
        return Err(CryptoError::not_supported(
            "RSA generateKey currently supports only publicExponent 65537.",
        ));
    }
    let key_size = match modulus_length {
        2048 => KeySize::Rsa2048,
        3072 => KeySize::Rsa3072,
        4096 => KeySize::Rsa4096,
        8192 => KeySize::Rsa8192,
        0..=255 => {
            return Err(CryptoError::operation("RSA modulusLength is too small."));
        }
        n if !n.is_multiple_of(8) || n > 16384 => {
            return Err(CryptoError::operation(
                "RSA modulusLength must be a valid multiple of 8 bits.",
            ));
        }
        _ => {
            return Err(CryptoError::not_supported(
                "RSA generateKey currently supports only modulusLength 2048, 3072, 4096, or 8192.",
            ));
        }
    };
    let private_usages = KeyUsages::from_bits(usages.bits() & algorithm.private_usages().bits());
    let public_usages = KeyUsages::from_bits(usages.bits() & algorithm.public_usages().bits());
    validate_non_empty_usages(private_usages)?;
    let pair = rsa::KeyPair::generate(key_size)
        .map_err(|_| CryptoError::operation("RSA key generation failed."))?;
    let mut pkcs8 = AsDer::<Pkcs8V1Der<'static>>::as_der(&pair)
        .map_err(|_| CryptoError::operation("Failed to export generated RSA private key."))?
        .as_ref()
        .to_vec();
    let parsed = asn1::parse_rsa_pkcs8(&pkcs8)?;
    let n = parsed.n.to_vec();
    let e = parsed.e.to_vec();
    let canonical_pkcs8 = asn1::encode_rsa_pkcs8(&parsed);
    pkcs8.zeroize();
    let key_alg = KeyAlgorithm::RsaHashed {
        name: algorithm.as_str(),
        modulus_length,
        public_exponent: e.clone(),
        hash,
    };
    Ok(key_pair_result(
        KeyData::new_public(
            true,
            key_alg.clone(),
            public_usages,
            KeyMaterial::RsaPublic { n, e },
        ),
        KeyData::new_private(
            extractable,
            key_alg,
            private_usages,
            KeyMaterial::RsaPrivatePkcs8(canonical_pkcs8),
        ),
    ))
}

pub fn generate_ec(
    algorithm: EcAlgorithm,
    named_curve: &str,
    extractable: bool,
    usages: KeyUsages,
) -> Result<CryptoResult, CryptoError> {
    let allowed = algorithm.public_usages().union(algorithm.private_usages());
    validate_allowed_usages(usages, allowed)?;
    let curve = parse_curve(named_curve)?;
    let private_usages = KeyUsages::from_bits(usages.bits() & algorithm.private_usages().bits());
    let public_usages = KeyUsages::from_bits(usages.bits() & algorithm.public_usages().bits());
    validate_non_empty_usages(private_usages)?;
    let priv_key = agreement::PrivateKey::generate(curve.aws_lc_agreement())
        .map_err(|_| CryptoError::operation("EC key generation failed."))?;
    let scalar_bin = AsBigEndian::<EcPrivateKeyBin<'static>>::as_be_bytes(&priv_key)
        .map_err(|_| CryptoError::operation("Failed to extract generated EC private scalar."))?;
    let d = left_pad_scalar(scalar_bin.as_ref(), curve.coord_len())?;
    let pub_key = priv_key
        .compute_public_key()
        .map_err(|_| CryptoError::operation("Failed to derive generated EC public key."))?;
    let public_point = AsBigEndian::<EcPublicKeyUncompressedBin<'static>>::as_be_bytes(&pub_key)
        .map_err(|_| CryptoError::operation("Failed to encode generated EC public key."))?
        .as_ref()
        .to_vec();
    let key_alg = KeyAlgorithm::Ec {
        name: algorithm.as_str(),
        named_curve: curve.as_str(),
    };
    Ok(key_pair_result(
        KeyData::new_public(
            true,
            key_alg.clone(),
            public_usages,
            KeyMaterial::EcPublic(public_point.clone()),
        ),
        KeyData::new_private(
            extractable,
            key_alg,
            private_usages,
            KeyMaterial::EcPrivate { d, public_point },
        ),
    ))
}

pub fn generate_okp(
    algorithm: OkpAlgorithm,
    extractable: bool,
    usages: KeyUsages,
) -> Result<CryptoResult, CryptoError> {
    let allowed = algorithm.public_usages().union(algorithm.private_usages());
    validate_allowed_usages(usages, allowed)?;
    let private_usages = KeyUsages::from_bits(usages.bits() & algorithm.private_usages().bits());
    let public_usages = KeyUsages::from_bits(usages.bits() & algorithm.public_usages().bits());
    validate_non_empty_usages(private_usages)?;
    let (seed, public) = match algorithm {
        OkpAlgorithm::Ed25519 => {
            let pair = Ed25519KeyPair::generate()
                .map_err(|_| CryptoError::operation("Ed25519 key generation failed."))?;
            let seed_obj = pair
                .seed()
                .map_err(|_| CryptoError::operation("Failed to extract Ed25519 seed."))?;
            let seed_bin = AsBigEndian::<Curve25519SeedBin<'static>>::as_be_bytes(&seed_obj)
                .map_err(|_| CryptoError::operation("Failed to encode Ed25519 seed."))?;
            let seed = <[u8; 32]>::try_from(seed_bin.as_ref())
                .map_err(|_| CryptoError::operation("Unexpected Ed25519 seed length."))?;
            let public = <[u8; 32]>::try_from(pair.public_key().as_ref())
                .map_err(|_| CryptoError::operation("Unexpected Ed25519 public key length."))?;
            (seed, public)
        }
        OkpAlgorithm::X25519 => {
            let priv_key = agreement::PrivateKey::generate(&agreement::X25519)
                .map_err(|_| CryptoError::operation("X25519 key generation failed."))?;
            let seed_bin = AsBigEndian::<Curve25519SeedBin<'static>>::as_be_bytes(&priv_key)
                .map_err(|_| CryptoError::operation("Failed to encode X25519 private key."))?;
            let seed = <[u8; 32]>::try_from(seed_bin.as_ref())
                .map_err(|_| CryptoError::operation("Unexpected X25519 private key length."))?;
            let pub_key = priv_key
                .compute_public_key()
                .map_err(|_| CryptoError::operation("Failed to derive X25519 public key."))?;
            let public = <[u8; 32]>::try_from(pub_key.as_ref())
                .map_err(|_| CryptoError::operation("Unexpected X25519 public key length."))?;
            (seed, public)
        }
    };
    let key_alg = KeyAlgorithm::Named(algorithm.as_str());
    Ok(key_pair_result(
        KeyData::new_public(
            true,
            key_alg.clone(),
            public_usages,
            KeyMaterial::OkpPublic(public),
        ),
        KeyData::new_private(
            extractable,
            key_alg,
            private_usages,
            KeyMaterial::OkpPrivate { seed, public },
        ),
    ))
}

pub(crate) fn build_rsa_public_key(
    algorithm: RsaAlgorithm,
    hash: HashAlgorithm,
    n: &[u8],
    e: &[u8],
    extractable: bool,
    usages: KeyUsages,
) -> Result<KeyData, CryptoError> {
    let mod_bits = validate_rsa_public_numbers(n, e)?;
    let _validated: PublicEncryptingKey = PublicKeyComponents { n, e }
        .try_into()
        .map_err(|_| CryptoError::data("Invalid RSA public key parameters."))?;
    Ok(KeyData::new_public(
        extractable,
        KeyAlgorithm::RsaHashed {
            name: algorithm.as_str(),
            modulus_length: mod_bits,
            public_exponent: e.to_vec(),
            hash,
        },
        usages,
        KeyMaterial::RsaPublic {
            n: n.to_vec(),
            e: e.to_vec(),
        },
    ))
}

pub(crate) fn build_rsa_private_key(
    algorithm: RsaAlgorithm,
    hash: HashAlgorithm,
    parts: &RsaPrivateDer<'_>,
    extractable: bool,
    usages: KeyUsages,
) -> Result<KeyData, CryptoError> {
    for component in [parts.d, parts.p, parts.q, parts.dp, parts.dq, parts.qi] {
        if strip_leading_zeros(component).is_empty() {
            return Err(CryptoError::data(
                "RSA private key CRT components must be positive.",
            ));
        }
    }
    let mod_bits = validate_rsa_public_numbers(parts.n, parts.e)?;
    let components = KeyPairComponents {
        public_key: PublicKeyComponents {
            n: parts.n,
            e: parts.e,
        },
        d: parts.d,
        p: parts.p,
        q: parts.q,
        dP: parts.dp,
        dQ: parts.dq,
        qInv: parts.qi,
    };
    let _validated = rsa::KeyPair::from_components(&components)
        .map_err(|_| CryptoError::data("RSA private key components failed consistency check."))?;
    validate_non_empty_usages(usages)?;
    let canonical_pkcs8 = asn1::encode_rsa_pkcs8(parts);
    Ok(KeyData::new_private(
        extractable,
        KeyAlgorithm::RsaHashed {
            name: algorithm.as_str(),
            modulus_length: mod_bits,
            public_exponent: parts.e.to_vec(),
            hash,
        },
        usages,
        KeyMaterial::RsaPrivatePkcs8(canonical_pkcs8),
    ))
}

fn req_jwk_uint(field: Option<&str>, name: &str) -> Result<Vec<u8>, CryptoError> {
    let Some(encoded) = field else {
        return Err(CryptoError::data(format!(
            "The required JWK member '{name}' was missing."
        )));
    };
    decode_base64url_uint(encoded, name)
}

fn req_jwk_fixed(field: Option<&str>, len: usize, name: &str) -> Result<Vec<u8>, CryptoError> {
    let Some(encoded) = field else {
        return Err(CryptoError::data(format!(
            "The required JWK member '{name}' was missing."
        )));
    };
    decode_base64url_fixed(encoded, len, name)
}

pub fn import_rsa(
    algorithm: RsaAlgorithm,
    hash: HashAlgorithm,
    format: KeyFormat,
    data: ImportKeyData,
    extractable: bool,
    usages: KeyUsages,
) -> Result<KeyData, CryptoError> {
    match (format, data) {
        (KeyFormat::Spki, ImportKeyData::Bytes(bytes)) => {
            validate_allowed_usages(usages, algorithm.public_usages())?;
            let parsed = asn1::parse_rsa_spki(&bytes)?;
            build_rsa_public_key(algorithm, hash, parsed.n, parsed.e, extractable, usages)
        }
        (KeyFormat::Pkcs8, ImportKeyData::Bytes(bytes)) => {
            validate_allowed_usages(usages, algorithm.private_usages())?;
            let parsed = asn1::parse_rsa_pkcs8(&bytes)?;
            build_rsa_private_key(algorithm, hash, &parsed, extractable, usages)
        }
        (KeyFormat::Jwk, ImportKeyData::Jwk(jwk)) => {
            let is_private = jwk.d.is_some();
            let allowed = if is_private {
                algorithm.private_usages()
            } else {
                algorithm.public_usages()
            };
            validate_allowed_usages(usages, allowed)?;
            if jwk.kty.as_deref() != Some("RSA") {
                return Err(CryptoError::data(
                    "The required JWK member 'kty' was missing or not 'RSA'.",
                ));
            }
            if let Some(alg) = jwk.alg.as_deref()
                && alg != algorithm.jwk_alg(hash)
            {
                return Err(CryptoError::data(
                    "The JWK 'alg' member does not match the specified RSA algorithm and hash.",
                ));
            }
            validate_common_jwk(&jwk, algorithm.jwk_use(), extractable, usages)?;
            let n = req_jwk_uint(jwk.n.as_deref(), "n")?;
            let e = req_jwk_uint(jwk.e.as_deref(), "e")?;
            if is_private {
                if jwk.oth.is_some() {
                    return Err(CryptoError::data(
                        "Multi-prime RSA JWKs containing 'oth' are not supported.",
                    ));
                }
                let mut d = req_jwk_uint(jwk.d.as_deref(), "d")?;
                let mut p = req_jwk_uint(jwk.p.as_deref(), "p")?;
                let mut q = req_jwk_uint(jwk.q.as_deref(), "q")?;
                let mut dp = req_jwk_uint(jwk.dp.as_deref(), "dp")?;
                let mut dq = req_jwk_uint(jwk.dq.as_deref(), "dq")?;
                let mut qi = req_jwk_uint(jwk.qi.as_deref(), "qi")?;
                let parts = RsaPrivateDer {
                    n: &n,
                    e: &e,
                    d: &d,
                    p: &p,
                    q: &q,
                    dp: &dp,
                    dq: &dq,
                    qi: &qi,
                };
                let result = build_rsa_private_key(algorithm, hash, &parts, extractable, usages);
                d.zeroize();
                p.zeroize();
                q.zeroize();
                dp.zeroize();
                dq.zeroize();
                qi.zeroize();
                result
            } else {
                build_rsa_public_key(algorithm, hash, &n, &e, extractable, usages)
            }
        }
        (KeyFormat::Raw, _) => Err(CryptoError::not_supported(
            "The 'raw' key format is not supported for RSA keys.",
        )),
        _ => Err(CryptoError::new(
            crate::CryptoErrorKind::Type,
            "Key data type does not match the specified KeyFormat.",
        )),
    }
}

pub fn import_ec(
    algorithm: EcAlgorithm,
    named_curve: &str,
    format: KeyFormat,
    data: ImportKeyData,
    extractable: bool,
    usages: KeyUsages,
) -> Result<KeyData, CryptoError> {
    let allow_ecdh_oids = algorithm == EcAlgorithm::Ecdh;
    match (format, data) {
        (KeyFormat::Raw, ImportKeyData::Bytes(bytes)) => {
            validate_allowed_usages(usages, algorithm.public_usages())?;
            let curve = parse_curve(named_curve)?;
            let point = canonicalize_ec_point(curve, &bytes)?;
            Ok(KeyData::new_public(
                extractable,
                KeyAlgorithm::Ec {
                    name: algorithm.as_str(),
                    named_curve: curve.as_str(),
                },
                usages,
                KeyMaterial::EcPublic(point),
            ))
        }
        (KeyFormat::Spki, ImportKeyData::Bytes(bytes)) => {
            validate_allowed_usages(usages, algorithm.public_usages())?;
            let curve = parse_curve(named_curve)?;
            let raw_point = asn1::parse_ec_spki(&bytes, curve.oid(), allow_ecdh_oids)?;
            let point = canonicalize_ec_point(curve, raw_point)?;
            Ok(KeyData::new_public(
                extractable,
                KeyAlgorithm::Ec {
                    name: algorithm.as_str(),
                    named_curve: curve.as_str(),
                },
                usages,
                KeyMaterial::EcPublic(point),
            ))
        }
        (KeyFormat::Pkcs8, ImportKeyData::Bytes(bytes)) => {
            validate_allowed_usages(usages, algorithm.private_usages())?;
            let curve = parse_curve(named_curve)?;
            let parsed =
                asn1::parse_ec_pkcs8(&bytes, curve.oid(), curve.coord_len(), allow_ecdh_oids)?;
            let public_point = derive_ec_public_point(curve, parsed.scalar)?;
            if let Some(embedded) = parsed.public_point {
                let canonical_embedded = canonicalize_ec_point(curve, embedded)?;
                if canonical_embedded != public_point {
                    return Err(CryptoError::data(
                        "Embedded EC public key does not match the private scalar.",
                    ));
                }
            }
            validate_non_empty_usages(usages)?;
            Ok(KeyData::new_private(
                extractable,
                KeyAlgorithm::Ec {
                    name: algorithm.as_str(),
                    named_curve: curve.as_str(),
                },
                usages,
                KeyMaterial::EcPrivate {
                    d: parsed.scalar.to_vec(),
                    public_point,
                },
            ))
        }
        (KeyFormat::Jwk, ImportKeyData::Jwk(jwk)) => {
            let is_private = jwk.d.is_some();
            let allowed = if is_private {
                algorithm.private_usages()
            } else {
                algorithm.public_usages()
            };
            validate_allowed_usages(usages, allowed)?;
            let curve = parse_curve(named_curve)?;
            if jwk.kty.as_deref() != Some("EC") {
                return Err(CryptoError::data(
                    "The required JWK member 'kty' was missing or not 'EC'.",
                ));
            }
            if jwk.crv.as_deref() != Some(curve.as_str()) {
                return Err(CryptoError::data(
                    "The JWK 'crv' member was missing or did not match namedCurve.",
                ));
            }
            if algorithm == EcAlgorithm::Ecdsa
                && let Some(alg) = jwk.alg.as_deref()
                && alg != curve.ecdsa_jwk_alg()
            {
                return Err(CryptoError::data(
                    "The JWK 'alg' member does not match the specified ECDSA curve.",
                ));
            }
            validate_common_jwk(&jwk, algorithm.jwk_use(), extractable, usages)?;
            let coord = curve.coord_len();
            let x = req_jwk_fixed(jwk.x.as_deref(), coord, "x")?;
            let y = req_jwk_fixed(jwk.y.as_deref(), coord, "y")?;
            let mut candidate = Vec::with_capacity(coord.saturating_mul(2).saturating_add(1));
            candidate.push(0x04);
            candidate.extend_from_slice(&x);
            candidate.extend_from_slice(&y);
            let public_point = canonicalize_ec_point(curve, &candidate)?;
            let key_alg = KeyAlgorithm::Ec {
                name: algorithm.as_str(),
                named_curve: curve.as_str(),
            };
            if is_private {
                let d = req_jwk_fixed(jwk.d.as_deref(), coord, "d")?;
                let derived = derive_ec_public_point(curve, &d)?;
                if derived != public_point {
                    return Err(CryptoError::data(
                        "The JWK EC public coordinates do not match the private key 'd'.",
                    ));
                }
                validate_non_empty_usages(usages)?;
                Ok(KeyData::new_private(
                    extractable,
                    key_alg,
                    usages,
                    KeyMaterial::EcPrivate { d, public_point },
                ))
            } else {
                Ok(KeyData::new_public(
                    extractable,
                    key_alg,
                    usages,
                    KeyMaterial::EcPublic(public_point),
                ))
            }
        }
        _ => Err(CryptoError::new(
            crate::CryptoErrorKind::Type,
            "Key data type does not match the specified KeyFormat.",
        )),
    }
}

pub fn import_okp(
    algorithm: OkpAlgorithm,
    format: KeyFormat,
    data: ImportKeyData,
    extractable: bool,
    usages: KeyUsages,
) -> Result<KeyData, CryptoError> {
    let key_alg = KeyAlgorithm::Named(algorithm.as_str());
    match (format, data) {
        (KeyFormat::Raw, ImportKeyData::Bytes(bytes)) => {
            validate_allowed_usages(usages, algorithm.public_usages())?;
            let public = <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| {
                CryptoError::data("The raw Curve25519 public key must be exactly 32 bytes.")
            })?;
            Ok(KeyData::new_public(
                extractable,
                key_alg,
                usages,
                KeyMaterial::OkpPublic(public),
            ))
        }
        (KeyFormat::Spki, ImportKeyData::Bytes(bytes)) => {
            validate_allowed_usages(usages, algorithm.public_usages())?;
            let public = asn1::parse_okp_spki(&bytes, algorithm.oid())?;
            Ok(KeyData::new_public(
                extractable,
                key_alg,
                usages,
                KeyMaterial::OkpPublic(public),
            ))
        }
        (KeyFormat::Pkcs8, ImportKeyData::Bytes(bytes)) => {
            validate_allowed_usages(usages, algorithm.private_usages())?;
            let parsed = asn1::parse_okp_pkcs8(&bytes, algorithm.oid())?;
            let public = derive_okp_public(algorithm, &parsed.seed)?;
            if let Some(embedded) = parsed.public_key
                && embedded != public
            {
                return Err(CryptoError::data(
                    "Embedded Curve25519 public key does not match the private seed.",
                ));
            }
            validate_non_empty_usages(usages)?;
            Ok(KeyData::new_private(
                extractable,
                key_alg,
                usages,
                KeyMaterial::OkpPrivate {
                    seed: parsed.seed,
                    public,
                },
            ))
        }
        (KeyFormat::Jwk, ImportKeyData::Jwk(jwk)) => {
            let is_private = jwk.d.is_some();
            let allowed = if is_private {
                algorithm.private_usages()
            } else {
                algorithm.public_usages()
            };
            validate_allowed_usages(usages, allowed)?;
            if jwk.kty.as_deref() != Some("OKP") {
                return Err(CryptoError::data(
                    "The required JWK member 'kty' was missing or not 'OKP'.",
                ));
            }
            if jwk.crv.as_deref() != Some(algorithm.as_str()) {
                return Err(CryptoError::data(
                    "The JWK 'crv' member was missing or did not match the algorithm.",
                ));
            }
            if algorithm == OkpAlgorithm::Ed25519
                && let Some(alg) = jwk.alg.as_deref()
                && alg != "Ed25519"
                && alg != "EdDSA"
            {
                return Err(CryptoError::data(
                    "The JWK 'alg' member must be 'Ed25519' or 'EdDSA' for Ed25519 keys.",
                ));
            }
            validate_common_jwk(&jwk, algorithm.jwk_use(), extractable, usages)?;
            let x_vec = req_jwk_fixed(jwk.x.as_deref(), 32, "x")?;
            let public = <[u8; 32]>::try_from(x_vec.as_slice())
                .map_err(|_| CryptoError::data("The JWK member 'x' must be 32 bytes."))?;
            if is_private {
                let mut d_vec = req_jwk_fixed(jwk.d.as_deref(), 32, "d")?;
                let seed = <[u8; 32]>::try_from(d_vec.as_slice())
                    .map_err(|_| CryptoError::data("The JWK member 'd' must be 32 bytes."))?;
                d_vec.zeroize();
                let derived = derive_okp_public(algorithm, &seed)?;
                if derived != public {
                    return Err(CryptoError::data(
                        "The JWK Curve25519 public key 'x' does not match private key 'd'.",
                    ));
                }
                validate_non_empty_usages(usages)?;
                Ok(KeyData::new_private(
                    extractable,
                    key_alg,
                    usages,
                    KeyMaterial::OkpPrivate { seed, public },
                ))
            } else {
                Ok(KeyData::new_public(
                    extractable,
                    key_alg,
                    usages,
                    KeyMaterial::OkpPublic(public),
                ))
            }
        }
        _ => Err(CryptoError::new(
            crate::CryptoErrorKind::Type,
            "Key data type does not match the specified KeyFormat.",
        )),
    }
}

fn rsa_jwk_alg_for_key(key: &KeyData) -> Result<&'static str, CryptoError> {
    let KeyAlgorithm::RsaHashed { name, hash, .. } = key.algorithm() else {
        return Err(CryptoError::operation("Expected RSA key algorithm."));
    };
    let alg = RsaAlgorithm::from_name(name)
        .ok_or_else(|| CryptoError::operation("Unknown RSA key algorithm."))?;
    Ok(alg.jwk_alg(*hash))
}

fn ec_curve_for_key(key: &KeyData) -> Result<EcCurve, CryptoError> {
    let KeyAlgorithm::Ec { named_curve, .. } = key.algorithm() else {
        return Err(CryptoError::operation("Expected EC key algorithm."));
    };
    parse_curve(named_curve)
}

fn okp_alg_for_key(key: &KeyData) -> Result<OkpAlgorithm, CryptoError> {
    let KeyAlgorithm::Named(name) = key.algorithm() else {
        return Err(CryptoError::operation("Expected Curve25519 key algorithm."));
    };
    OkpAlgorithm::from_name(name)
        .ok_or_else(|| CryptoError::operation("Unknown Curve25519 key algorithm."))
}

fn ec_xy_jwk(curve: EcCurve, uncompressed: &[u8]) -> Result<(String, String), CryptoError> {
    let coord = curve.coord_len();
    let expected = coord.saturating_mul(2).saturating_add(1);
    if uncompressed.len() != expected || uncompressed.first().copied() != Some(0x04) {
        return Err(CryptoError::operation("Corrupt EC public point material."));
    }
    let x = &uncompressed[1..coord.saturating_add(1)];
    let y = &uncompressed[coord.saturating_add(1)..];
    Ok((encode_base64url(x), encode_base64url(y)))
}

/// Exports an extractable asymmetric key in `raw`, `spki`, `pkcs8`, or `jwk`.
pub fn export_key(format: KeyFormat, key: &KeyData) -> Result<CryptoResult, CryptoError> {
    match (key.material(), format) {
        (KeyMaterial::RsaPublic { n, e }, KeyFormat::Spki) => {
            Ok(CryptoResult::Bytes(asn1::encode_rsa_spki(n, e)))
        }
        (KeyMaterial::RsaPublic { n, e }, KeyFormat::Jwk) => {
            Ok(CryptoResult::Jwk(Box::new(JsonWebKey {
                kty: Some("RSA".to_owned()),
                alg: Some(rsa_jwk_alg_for_key(key)?.to_owned()),
                n: Some(encode_base64url(n)),
                e: Some(encode_base64url(e)),
                key_ops: Some(canonical_key_ops(key.usages())),
                ext: Some(true),
                ..Default::default()
            })))
        }
        (KeyMaterial::RsaPublic { .. }, KeyFormat::Pkcs8) => Err(CryptoError::invalid_access(
            "Cannot export a public key using the 'pkcs8' format.",
        )),
        (KeyMaterial::RsaPublic { .. } | KeyMaterial::RsaPrivatePkcs8(_), KeyFormat::Raw) => Err(
            CryptoError::not_supported("The 'raw' format is not supported for RSA keys."),
        ),
        (KeyMaterial::RsaPrivatePkcs8(pkcs8), KeyFormat::Pkcs8) => {
            Ok(CryptoResult::Bytes(pkcs8.clone()))
        }
        (KeyMaterial::RsaPrivatePkcs8(pkcs8), KeyFormat::Jwk) => {
            let parts = asn1::parse_rsa_pkcs8(pkcs8)?;
            Ok(CryptoResult::Jwk(Box::new(JsonWebKey {
                kty: Some("RSA".to_owned()),
                alg: Some(rsa_jwk_alg_for_key(key)?.to_owned()),
                n: Some(encode_base64url(parts.n)),
                e: Some(encode_base64url(parts.e)),
                d: Some(encode_base64url(parts.d)),
                p: Some(encode_base64url(parts.p)),
                q: Some(encode_base64url(parts.q)),
                dp: Some(encode_base64url(parts.dp)),
                dq: Some(encode_base64url(parts.dq)),
                qi: Some(encode_base64url(parts.qi)),
                key_ops: Some(canonical_key_ops(key.usages())),
                ext: Some(true),
                ..Default::default()
            })))
        }
        (KeyMaterial::RsaPrivatePkcs8(_), KeyFormat::Spki) => Err(CryptoError::invalid_access(
            "Cannot export a private key using the 'spki' format.",
        )),
        (KeyMaterial::EcPublic(point), KeyFormat::Raw) => Ok(CryptoResult::Bytes(point.clone())),
        (KeyMaterial::EcPublic(point), KeyFormat::Spki) => {
            let curve = ec_curve_for_key(key)?;
            Ok(CryptoResult::Bytes(asn1::encode_ec_spki(
                curve.oid(),
                point,
            )))
        }
        (KeyMaterial::EcPublic(point), KeyFormat::Jwk) => {
            let curve = ec_curve_for_key(key)?;
            let (x, y) = ec_xy_jwk(curve, point)?;
            Ok(CryptoResult::Jwk(Box::new(JsonWebKey {
                kty: Some("EC".to_owned()),
                crv: Some(curve.as_str().to_owned()),
                x: Some(x),
                y: Some(y),
                key_ops: Some(canonical_key_ops(key.usages())),
                ext: Some(true),
                ..Default::default()
            })))
        }
        (KeyMaterial::EcPublic(_), KeyFormat::Pkcs8) => Err(CryptoError::invalid_access(
            "Cannot export a public key using the 'pkcs8' format.",
        )),
        (KeyMaterial::EcPrivate { d, public_point }, KeyFormat::Pkcs8) => {
            let curve = ec_curve_for_key(key)?;
            Ok(CryptoResult::Bytes(asn1::encode_ec_pkcs8(
                curve.oid(),
                d,
                public_point,
            )))
        }
        (KeyMaterial::EcPrivate { d, public_point }, KeyFormat::Jwk) => {
            let curve = ec_curve_for_key(key)?;
            let (x, y) = ec_xy_jwk(curve, public_point)?;
            Ok(CryptoResult::Jwk(Box::new(JsonWebKey {
                kty: Some("EC".to_owned()),
                crv: Some(curve.as_str().to_owned()),
                x: Some(x),
                y: Some(y),
                d: Some(encode_base64url(d)),
                key_ops: Some(canonical_key_ops(key.usages())),
                ext: Some(true),
                ..Default::default()
            })))
        }
        (KeyMaterial::EcPrivate { .. }, KeyFormat::Raw | KeyFormat::Spki) => Err(
            CryptoError::invalid_access("Cannot export a private key as 'raw' or 'spki'."),
        ),
        (KeyMaterial::OkpPublic(public), KeyFormat::Raw) => {
            Ok(CryptoResult::Bytes(public.to_vec()))
        }
        (KeyMaterial::OkpPublic(public), KeyFormat::Spki) => {
            let alg = okp_alg_for_key(key)?;
            Ok(CryptoResult::Bytes(asn1::encode_okp_spki(
                alg.oid(),
                public,
            )))
        }
        (KeyMaterial::OkpPublic(public), KeyFormat::Jwk) => {
            let alg = okp_alg_for_key(key)?;
            let jwk_alg = (alg == OkpAlgorithm::Ed25519).then(|| "Ed25519".to_owned());
            Ok(CryptoResult::Jwk(Box::new(JsonWebKey {
                kty: Some("OKP".to_owned()),
                alg: jwk_alg,
                crv: Some(alg.as_str().to_owned()),
                x: Some(encode_base64url(public)),
                key_ops: Some(canonical_key_ops(key.usages())),
                ext: Some(true),
                ..Default::default()
            })))
        }
        (KeyMaterial::OkpPublic(_), KeyFormat::Pkcs8) => Err(CryptoError::invalid_access(
            "Cannot export a public key using the 'pkcs8' format.",
        )),
        (KeyMaterial::OkpPrivate { seed, .. }, KeyFormat::Pkcs8) => {
            let alg = okp_alg_for_key(key)?;
            Ok(CryptoResult::Bytes(asn1::encode_okp_pkcs8(alg.oid(), seed)))
        }
        (KeyMaterial::OkpPrivate { seed, public }, KeyFormat::Jwk) => {
            let alg = okp_alg_for_key(key)?;
            let jwk_alg = (alg == OkpAlgorithm::Ed25519).then(|| "Ed25519".to_owned());
            Ok(CryptoResult::Jwk(Box::new(JsonWebKey {
                kty: Some("OKP".to_owned()),
                alg: jwk_alg,
                crv: Some(alg.as_str().to_owned()),
                x: Some(encode_base64url(public)),
                d: Some(encode_base64url(seed)),
                key_ops: Some(canonical_key_ops(key.usages())),
                ext: Some(true),
                ..Default::default()
            })))
        }
        (KeyMaterial::OkpPrivate { .. }, KeyFormat::Raw | KeyFormat::Spki) => Err(
            CryptoError::invalid_access("Cannot export a private key as 'raw' or 'spki'."),
        ),
        (KeyMaterial::Secret(_), _) => Err(CryptoError::operation(
            "Secret key routed to asymmetric export.",
        )),
    }
}
