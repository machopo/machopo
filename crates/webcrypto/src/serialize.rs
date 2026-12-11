//! Compact, versioned binary codec for HTML structured serialization of
//! `CryptoKey` (`[Serializable]`, matching Blink's inline `kCryptoKeyTag`
//! representation in `V8ScriptValueSerializerForModules`).

use zeroize::Zeroize as _;

use crate::asymmetric::{
    build_rsa_private_key, build_rsa_public_key, canonicalize_ec_point, derive_ec_public_point,
    derive_okp_public,
};
use crate::symmetric::{
    AES_CIPHER_USAGES, AES_KW_USAGES, HMAC_USAGES, KDF_USAGES, validate_allowed_usages,
    validate_hmac_import_length, validate_non_empty_usages,
};
use crate::{
    AesAlgorithm, EcAlgorithm, EcCurve, HashAlgorithm, KeyAlgorithm, KeyData, KeyMaterial, KeyType,
    KeyUsages, OkpAlgorithm, RsaAlgorithm, asn1,
};

const FORMAT_VERSION: u8 = 1;
const MAX_SECRET_KEY_BYTES: usize = 64 * 1024 * 1024;

const KEY_TYPE_PUBLIC: u8 = 1;
const KEY_TYPE_PRIVATE: u8 = 2;
const KEY_TYPE_SECRET: u8 = 3;

const HASH_SHA1: u8 = 1;
const HASH_SHA256: u8 = 2;
const HASH_SHA384: u8 = 3;
const HASH_SHA512: u8 = 4;

const CURVE_P256: u8 = 1;
const CURVE_P384: u8 = 2;
const CURVE_P521: u8 = 3;

const ALG_AES_CTR: u8 = 1;
const ALG_AES_CBC: u8 = 2;
const ALG_AES_GCM: u8 = 3;
const ALG_AES_KW: u8 = 4;
const ALG_HMAC: u8 = 5;
const ALG_HKDF: u8 = 6;
const ALG_PBKDF2: u8 = 7;
const ALG_RSA_PKCS1: u8 = 8;
const ALG_RSA_PSS: u8 = 9;
const ALG_RSA_OAEP: u8 = 10;
const ALG_ECDSA: u8 = 11;
const ALG_ECDH: u8 = 12;
const ALG_ED25519: u8 = 13;
const ALG_X25519: u8 = 14;

const MAT_SECRET: u8 = 1;
const MAT_RSA_PUBLIC: u8 = 2;
const MAT_RSA_PRIVATE_PKCS8: u8 = 3;
const MAT_EC_PUBLIC: u8 = 4;
const MAT_EC_PRIVATE: u8 = 5;
const MAT_OKP_PUBLIC: u8 = 6;
const MAT_OKP_PRIVATE: u8 = 7;

/// Serialized `CryptoKey` byte buffer that wipes its contents with `zeroize`
/// when dropped and redacts them from `Debug` output.
pub struct EncodedKey(Vec<u8>);

impl AsRef<[u8]> for EncodedKey {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for EncodedKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl std::fmt::Debug for EncodedKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EncodedKey")
            .field("len", &self.0.len())
            .finish_non_exhaustive()
    }
}

const fn encode_hash(hash: HashAlgorithm) -> u8 {
    match hash {
        HashAlgorithm::Sha1 => HASH_SHA1,
        HashAlgorithm::Sha256 => HASH_SHA256,
        HashAlgorithm::Sha384 => HASH_SHA384,
        HashAlgorithm::Sha512 => HASH_SHA512,
    }
}

const fn decode_hash(tag: u8) -> Option<HashAlgorithm> {
    match tag {
        HASH_SHA1 => Some(HashAlgorithm::Sha1),
        HASH_SHA256 => Some(HashAlgorithm::Sha256),
        HASH_SHA384 => Some(HashAlgorithm::Sha384),
        HASH_SHA512 => Some(HashAlgorithm::Sha512),
        _ => None,
    }
}

const fn encode_curve(curve: EcCurve) -> u8 {
    match curve {
        EcCurve::P256 => CURVE_P256,
        EcCurve::P384 => CURVE_P384,
        EcCurve::P521 => CURVE_P521,
    }
}

const fn decode_curve(tag: u8) -> Option<EcCurve> {
    match tag {
        CURVE_P256 => Some(EcCurve::P256),
        CURVE_P384 => Some(EcCurve::P384),
        CURVE_P521 => Some(EcCurve::P521),
        _ => None,
    }
}

fn write_bytes(out: &mut Vec<u8>, bytes: &[u8]) -> Option<()> {
    let len = u32::try_from(bytes.len()).ok()?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(bytes);
    Some(())
}

/// Encodes `key` into the version-1 compact binary wire format, returning
/// `None` only if an internal field length exceeds `u32::MAX`.
#[must_use]
pub fn encode_key_data(key: &KeyData) -> Option<EncodedKey> {
    let mut encoded = EncodedKey(Vec::with_capacity(64));
    let out = &mut encoded.0;
    out.push(FORMAT_VERSION);
    out.push(match key.key_type() {
        KeyType::Public => KEY_TYPE_PUBLIC,
        KeyType::Private => KEY_TYPE_PRIVATE,
        KeyType::Secret => KEY_TYPE_SECRET,
    });
    out.push(u8::from(key.extractable()));
    out.push(key.usages().bits());
    match key.algorithm() {
        KeyAlgorithm::Aes { name, length } => {
            let tag = match AesAlgorithm::from_name(name)? {
                AesAlgorithm::Ctr => ALG_AES_CTR,
                AesAlgorithm::Cbc => ALG_AES_CBC,
                AesAlgorithm::Gcm => ALG_AES_GCM,
                AesAlgorithm::Kw => ALG_AES_KW,
            };
            out.push(tag);
            out.extend_from_slice(&length.to_le_bytes());
        }
        KeyAlgorithm::Hmac { hash, length } => {
            out.push(ALG_HMAC);
            out.push(encode_hash(*hash));
            out.extend_from_slice(&length.to_le_bytes());
        }
        KeyAlgorithm::Hkdf => out.push(ALG_HKDF),
        KeyAlgorithm::Pbkdf2 => out.push(ALG_PBKDF2),
        KeyAlgorithm::RsaHashed {
            name,
            modulus_length,
            public_exponent,
            hash,
        } => {
            let tag = match RsaAlgorithm::from_name(name)? {
                RsaAlgorithm::RsassaPkcs1v15 => ALG_RSA_PKCS1,
                RsaAlgorithm::RsaPss => ALG_RSA_PSS,
                RsaAlgorithm::RsaOaep => ALG_RSA_OAEP,
            };
            out.push(tag);
            out.push(encode_hash(*hash));
            out.extend_from_slice(&modulus_length.to_le_bytes());
            write_bytes(out, public_exponent)?;
        }
        KeyAlgorithm::Ec { name, named_curve } => {
            let tag = match EcAlgorithm::from_name(name)? {
                EcAlgorithm::Ecdsa => ALG_ECDSA,
                EcAlgorithm::Ecdh => ALG_ECDH,
            };
            let curve = EcCurve::from_name(named_curve)?;
            out.push(tag);
            out.push(encode_curve(curve));
        }
        KeyAlgorithm::Named(name) => {
            let tag = match OkpAlgorithm::from_name(name)? {
                OkpAlgorithm::Ed25519 => ALG_ED25519,
                OkpAlgorithm::X25519 => ALG_X25519,
            };
            out.push(tag);
        }
    }
    match key.material() {
        KeyMaterial::Secret(bytes) => {
            out.push(MAT_SECRET);
            write_bytes(out, bytes)?;
        }
        KeyMaterial::RsaPublic { n, e } => {
            out.push(MAT_RSA_PUBLIC);
            write_bytes(out, n)?;
            write_bytes(out, e)?;
        }
        KeyMaterial::RsaPrivatePkcs8(pkcs8) => {
            out.push(MAT_RSA_PRIVATE_PKCS8);
            write_bytes(out, pkcs8)?;
        }
        KeyMaterial::EcPublic(point) => {
            out.push(MAT_EC_PUBLIC);
            write_bytes(out, point)?;
        }
        KeyMaterial::EcPrivate { d, public_point } => {
            out.push(MAT_EC_PRIVATE);
            write_bytes(out, d)?;
            write_bytes(out, public_point)?;
        }
        KeyMaterial::OkpPublic(public) => {
            out.push(MAT_OKP_PUBLIC);
            out.extend_from_slice(public);
        }
        KeyMaterial::OkpPrivate { seed, public } => {
            out.push(MAT_OKP_PRIVATE);
            out.extend_from_slice(seed);
            out.extend_from_slice(public);
        }
    }
    Some(encoded)
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        let slice = self.bytes.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn read_u8(&mut self) -> Option<u8> {
        self.take(1).map(|s| s[0])
    }

    fn read_u16(&mut self) -> Option<u16> {
        let arr = <[u8; 2]>::try_from(self.take(2)?).ok()?;
        Some(u16::from_le_bytes(arr))
    }

    fn read_u32(&mut self) -> Option<u32> {
        let arr = <[u8; 4]>::try_from(self.take(4)?).ok()?;
        Some(u32::from_le_bytes(arr))
    }

    fn read_bytes(&mut self, max_len: usize) -> Option<&'a [u8]> {
        let len = usize::try_from(self.read_u32()?).ok()?;
        if len > max_len {
            return None;
        }
        self.take(len)
    }

    fn read_array_32(&mut self) -> Option<[u8; 32]> {
        <[u8; 32]>::try_from(self.take(32)?).ok()
    }

    fn finish(self) -> Option<()> {
        (self.pos == self.bytes.len()).then_some(())
    }
}

/// Strictly decodes and re-validates a version-1 [`EncodedKey`] payload. Any
/// version mismatch, unknown tag, algorithm/material inconsistency, failed key
/// integrity check, truncation, or trailing byte yields `None`.
#[must_use]
pub fn decode_key_data(bytes: &[u8]) -> Option<KeyData> {
    let mut reader = Reader::new(bytes);
    if reader.read_u8()? != FORMAT_VERSION {
        return None;
    }
    let key_type = match reader.read_u8()? {
        KEY_TYPE_PUBLIC => KeyType::Public,
        KEY_TYPE_PRIVATE => KeyType::Private,
        KEY_TYPE_SECRET => KeyType::Secret,
        _ => return None,
    };
    let extractable = match reader.read_u8()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    let usages = KeyUsages::from_bits(reader.read_u8()?);
    let alg_tag = reader.read_u8()?;
    let key = match alg_tag {
        ALG_AES_CTR | ALG_AES_CBC | ALG_AES_GCM | ALG_AES_KW => {
            if key_type != KeyType::Secret {
                return None;
            }
            let aes = match alg_tag {
                ALG_AES_CTR => AesAlgorithm::Ctr,
                ALG_AES_CBC => AesAlgorithm::Cbc,
                ALG_AES_GCM => AesAlgorithm::Gcm,
                _ => AesAlgorithm::Kw,
            };
            let length = reader.read_u16()?;
            let expected_bytes = match length {
                128 => 16,
                256 => 32,
                _ => return None,
            };
            let allowed = if aes == AesAlgorithm::Kw {
                AES_KW_USAGES
            } else {
                AES_CIPHER_USAGES
            };
            validate_allowed_usages(usages, allowed).ok()?;
            validate_non_empty_usages(usages).ok()?;
            if reader.read_u8()? != MAT_SECRET {
                return None;
            }
            let secret = reader.read_bytes(expected_bytes)?;
            if secret.len() != expected_bytes {
                return None;
            }
            KeyData::new_secret(
                extractable,
                KeyAlgorithm::Aes {
                    name: aes.as_str(),
                    length,
                },
                usages,
                secret.to_vec(),
            )
        }
        ALG_HMAC => {
            if key_type != KeyType::Secret {
                return None;
            }
            let hash = decode_hash(reader.read_u8()?)?;
            let length = reader.read_u32()?;
            validate_allowed_usages(usages, HMAC_USAGES).ok()?;
            validate_non_empty_usages(usages).ok()?;
            if reader.read_u8()? != MAT_SECRET {
                return None;
            }
            let secret = reader.read_bytes(MAX_SECRET_KEY_BYTES)?;
            validate_hmac_import_length(secret.len(), Some(length)).ok()?;
            KeyData::new_secret(
                extractable,
                KeyAlgorithm::Hmac { hash, length },
                usages,
                secret.to_vec(),
            )
        }
        ALG_HKDF | ALG_PBKDF2 => {
            if key_type != KeyType::Secret || extractable {
                return None;
            }
            validate_allowed_usages(usages, KDF_USAGES).ok()?;
            validate_non_empty_usages(usages).ok()?;
            if reader.read_u8()? != MAT_SECRET {
                return None;
            }
            let secret = reader.read_bytes(MAX_SECRET_KEY_BYTES)?;
            let alg = if alg_tag == ALG_HKDF {
                KeyAlgorithm::Hkdf
            } else {
                KeyAlgorithm::Pbkdf2
            };
            KeyData::new_secret(false, alg, usages, secret.to_vec())
        }
        ALG_RSA_PKCS1 | ALG_RSA_PSS | ALG_RSA_OAEP => {
            let rsa_alg = match alg_tag {
                ALG_RSA_PKCS1 => RsaAlgorithm::RsassaPkcs1v15,
                ALG_RSA_PSS => RsaAlgorithm::RsaPss,
                _ => RsaAlgorithm::RsaOaep,
            };
            let hash = decode_hash(reader.read_u8()?)?;
            let modulus_length = reader.read_u32()?;
            let public_exponent = reader.read_bytes(16)?;
            match (key_type, reader.read_u8()?) {
                (KeyType::Public, MAT_RSA_PUBLIC) => {
                    validate_allowed_usages(usages, rsa_alg.public_usages()).ok()?;
                    let n = reader.read_bytes(1024)?;
                    let e = reader.read_bytes(16)?;
                    let built =
                        build_rsa_public_key(rsa_alg, hash, n, e, extractable, usages).ok()?;
                    let KeyAlgorithm::RsaHashed {
                        modulus_length: actual_bits,
                        public_exponent: ref actual_exp,
                        ..
                    } = *built.algorithm()
                    else {
                        return None;
                    };
                    if actual_bits != modulus_length || actual_exp.as_slice() != public_exponent {
                        return None;
                    }
                    built
                }
                (KeyType::Private, MAT_RSA_PRIVATE_PKCS8) => {
                    validate_allowed_usages(usages, rsa_alg.private_usages()).ok()?;
                    validate_non_empty_usages(usages).ok()?;
                    let pkcs8 = reader.read_bytes(16 * 1024)?;
                    let parts = asn1::parse_rsa_pkcs8(pkcs8).ok()?;
                    let built =
                        build_rsa_private_key(rsa_alg, hash, &parts, extractable, usages).ok()?;
                    let KeyAlgorithm::RsaHashed {
                        modulus_length: actual_bits,
                        public_exponent: ref actual_exp,
                        ..
                    } = *built.algorithm()
                    else {
                        return None;
                    };
                    if actual_bits != modulus_length || actual_exp.as_slice() != public_exponent {
                        return None;
                    }
                    built
                }
                _ => return None,
            }
        }
        ALG_ECDSA | ALG_ECDH => {
            let ec_alg = if alg_tag == ALG_ECDSA {
                EcAlgorithm::Ecdsa
            } else {
                EcAlgorithm::Ecdh
            };
            let curve = decode_curve(reader.read_u8()?)?;
            let coord = curve.coord_len();
            let point_len = coord.saturating_mul(2).saturating_add(1);
            let key_alg = KeyAlgorithm::Ec {
                name: ec_alg.as_str(),
                named_curve: curve.as_str(),
            };
            match (key_type, reader.read_u8()?) {
                (KeyType::Public, MAT_EC_PUBLIC) => {
                    validate_allowed_usages(usages, ec_alg.public_usages()).ok()?;
                    let point = reader.read_bytes(point_len)?;
                    if point.first().copied() != Some(0x04) || point.len() != point_len {
                        return None;
                    }
                    let canonical = canonicalize_ec_point(curve, point).ok()?;
                    if canonical.as_slice() != point {
                        return None;
                    }
                    KeyData::new_public(
                        extractable,
                        key_alg,
                        usages,
                        KeyMaterial::EcPublic(canonical),
                    )
                }
                (KeyType::Private, MAT_EC_PRIVATE) => {
                    validate_allowed_usages(usages, ec_alg.private_usages()).ok()?;
                    validate_non_empty_usages(usages).ok()?;
                    let d = reader.read_bytes(coord)?;
                    let point = reader.read_bytes(point_len)?;
                    if d.len() != coord || point.len() != point_len {
                        return None;
                    }
                    let derived = derive_ec_public_point(curve, d).ok()?;
                    if derived.as_slice() != point {
                        return None;
                    }
                    KeyData::new_private(
                        extractable,
                        key_alg,
                        usages,
                        KeyMaterial::EcPrivate {
                            d: d.to_vec(),
                            public_point: derived,
                        },
                    )
                }
                _ => return None,
            }
        }
        ALG_ED25519 | ALG_X25519 => {
            let okp_alg = if alg_tag == ALG_ED25519 {
                OkpAlgorithm::Ed25519
            } else {
                OkpAlgorithm::X25519
            };
            let key_alg = KeyAlgorithm::Named(okp_alg.as_str());
            match (key_type, reader.read_u8()?) {
                (KeyType::Public, MAT_OKP_PUBLIC) => {
                    validate_allowed_usages(usages, okp_alg.public_usages()).ok()?;
                    let public = reader.read_array_32()?;
                    KeyData::new_public(
                        extractable,
                        key_alg,
                        usages,
                        KeyMaterial::OkpPublic(public),
                    )
                }
                (KeyType::Private, MAT_OKP_PRIVATE) => {
                    validate_allowed_usages(usages, okp_alg.private_usages()).ok()?;
                    validate_non_empty_usages(usages).ok()?;
                    let seed = reader.read_array_32()?;
                    let public = reader.read_array_32()?;
                    if derive_okp_public(okp_alg, &seed).ok()? != public {
                        return None;
                    }
                    KeyData::new_private(
                        extractable,
                        key_alg,
                        usages,
                        KeyMaterial::OkpPrivate { seed, public },
                    )
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    reader.finish()?;
    Some(key)
}
