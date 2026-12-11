//! Strict, bounded ASN.1 DER encoding and decoding for Web Crypto `spki`
//! (RFC 5280), `pkcs8` (RFC 5208 / RFC 5958 / RFC 8410), RSA PKCS#1 (RFC 8017),
//! EC SEC1 private keys (RFC 5915), and ECDSA IEEE P1363-to-DER signature
//! conversion. Mirrors Chromium's use of BoringSSL `CBS`/`CBB` strict DER rules.

use crate::CryptoError;

/// Caps nested ASN.1 traversal so hostile inputs cannot recurse deeply.
const MAX_DEPTH: usize = 16;

const TAG_INTEGER: u8 = 0x02;
const TAG_BIT_STRING: u8 = 0x03;
const TAG_OCTET_STRING: u8 = 0x04;
const TAG_NULL: u8 = 0x05;
const TAG_OID: u8 = 0x06;
const TAG_SEQUENCE: u8 = 0x30;
const TAG_CTX_IMPLICIT_0: u8 = 0x80;
const TAG_CTX_IMPLICIT_1: u8 = 0x81;
const TAG_CTX_EXPLICIT_0: u8 = 0xa0;
const TAG_CTX_EXPLICIT_1: u8 = 0xa1;

/// `rsaEncryption` (`1.2.840.113549.1.1.1`).
pub const OID_RSA_ENCRYPTION: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
/// `id-ecPublicKey` (`1.2.840.10045.2.1`).
pub const OID_EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
/// `id-ecDH` (`1.3.132.1.12`).
pub const OID_EC_DH: &[u8] = &[0x2b, 0x81, 0x04, 0x01, 0x0c];
/// `id-ecMQV` (`1.3.132.1.13`).
pub const OID_EC_MQV: &[u8] = &[0x2b, 0x81, 0x04, 0x01, 0x0d];
/// `secp256r1` / `prime256v1` (`1.2.840.10045.3.1.7`).
pub const OID_SECP256R1: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
/// `secp384r1` (`1.3.132.0.34`).
pub const OID_SECP384R1: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];
/// `secp521r1` (`1.3.132.0.35`).
pub const OID_SECP521R1: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x23];
/// `id-X25519` (`1.3.101.110`).
pub const OID_X25519: &[u8] = &[0x2b, 0x65, 0x6e];
/// `id-Ed25519` (`1.3.101.112`).
pub const OID_ED25519: &[u8] = &[0x2b, 0x65, 0x70];

fn invalid_der(msg: &'static str) -> CryptoError {
    CryptoError::data(msg)
}

/// Cursor enforcing canonical definite-length ASN.1 DER without trailing bytes.
struct DerReader<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> DerReader<'a> {
    const fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            pos: 0,
            depth: 0,
        }
    }

    fn remaining(&self) -> &'a [u8] {
        self.bytes.get(self.pos..).unwrap_or_default()
    }

    fn is_empty(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek_tag(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn read_byte(&mut self) -> Result<u8, CryptoError> {
        let byte = *self
            .bytes
            .get(self.pos)
            .ok_or_else(|| invalid_der("Unexpected end of ASN.1 DER input."))?;
        self.pos = self
            .pos
            .checked_add(1)
            .ok_or_else(|| invalid_der("ASN.1 DER cursor overflow."))?;
        Ok(byte)
    }

    fn read_length(&mut self) -> Result<usize, CryptoError> {
        let first = self.read_byte()?;
        if first < 0x80 {
            return Ok(usize::from(first));
        }
        if first == 0x80 || first == 0xff {
            return Err(invalid_der(
                "ASN.1 DER indefinite or reserved length is not permitted.",
            ));
        }
        let count = usize::from(first & 0x7f);
        if count > 4 {
            return Err(invalid_der("ASN.1 DER length exceeds supported maximum."));
        }
        let mut len = 0usize;
        for i in 0..count {
            let octet = self.read_byte()?;
            if i == 0 && octet == 0 {
                return Err(invalid_der("ASN.1 DER length is not minimally encoded."));
            }
            len = len
                .checked_shl(8)
                .and_then(|v| v.checked_add(usize::from(octet)))
                .ok_or_else(|| invalid_der("ASN.1 DER length overflow."))?;
        }
        if len < 0x80 {
            return Err(invalid_der("ASN.1 DER length must use short form."));
        }
        Ok(len)
    }

    fn read_tlv_any(&mut self) -> Result<(u8, &'a [u8]), CryptoError> {
        if self.depth > MAX_DEPTH {
            return Err(invalid_der("ASN.1 DER nesting depth exceeded."));
        }
        let tag = self.read_byte()?;
        let len = self.read_length()?;
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| invalid_der("ASN.1 DER slice overflow."))?;
        let body = self
            .bytes
            .get(self.pos..end)
            .ok_or_else(|| invalid_der("ASN.1 DER element extends past buffer."))?;
        self.pos = end;
        Ok((tag, body))
    }

    fn read_tlv(&mut self, expected_tag: u8) -> Result<&'a [u8], CryptoError> {
        let (tag, body) = self.read_tlv_any()?;
        if tag != expected_tag {
            return Err(invalid_der("Unexpected ASN.1 DER tag."));
        }
        Ok(body)
    }

    fn nested<T>(
        &mut self,
        expected_tag: u8,
        f: impl FnOnce(&mut DerReader<'a>) -> Result<T, CryptoError>,
    ) -> Result<T, CryptoError> {
        let next_depth = self
            .depth
            .checked_add(1)
            .ok_or_else(|| invalid_der("ASN.1 DER nesting depth exceeded."))?;
        if next_depth > MAX_DEPTH {
            return Err(invalid_der("ASN.1 DER nesting depth exceeded."));
        }
        let body = self.read_tlv(expected_tag)?;
        let mut child = DerReader {
            bytes: body,
            pos: 0,
            depth: next_depth,
        };
        let value = f(&mut child)?;
        child.finish()?;
        Ok(value)
    }

    fn read_sequence<T>(
        &mut self,
        f: impl FnOnce(&mut DerReader<'a>) -> Result<T, CryptoError>,
    ) -> Result<T, CryptoError> {
        self.nested(TAG_SEQUENCE, f)
    }

    fn read_null(&mut self) -> Result<(), CryptoError> {
        let body = self.read_tlv(TAG_NULL)?;
        if !body.is_empty() {
            return Err(invalid_der("ASN.1 DER NULL must have zero length."));
        }
        Ok(())
    }

    fn read_oid(&mut self) -> Result<&'a [u8], CryptoError> {
        let body = self.read_tlv(TAG_OID)?;
        if body.is_empty() {
            return Err(invalid_der("ASN.1 DER OID must not be empty."));
        }
        Ok(body)
    }

    fn read_octet_string(&mut self) -> Result<&'a [u8], CryptoError> {
        self.read_tlv(TAG_OCTET_STRING)
    }

    fn read_bit_string_bytes(&mut self) -> Result<&'a [u8], CryptoError> {
        parse_bit_string_body(self.read_tlv(TAG_BIT_STRING)?)
    }

    /// Reads a canonical non-negative DER `INTEGER`, stripping the single sign
    /// pad `0x00` byte when present. Zero is returned as `&[0]`.
    fn read_unsigned_integer(&mut self) -> Result<&'a [u8], CryptoError> {
        let body = self.read_tlv(TAG_INTEGER)?;
        let (&first, rest) = body
            .split_first()
            .ok_or_else(|| invalid_der("ASN.1 DER INTEGER must not be empty."))?;
        if (first & 0x80) != 0 {
            return Err(invalid_der("ASN.1 DER INTEGER must be non-negative."));
        }
        if first == 0 && !rest.is_empty() {
            let next = *rest.first().unwrap_or(&0);
            if (next & 0x80) == 0 {
                return Err(invalid_der("ASN.1 DER INTEGER has redundant leading zero."));
            }
            return Ok(rest);
        }
        Ok(body)
    }

    fn read_small_uint(&mut self) -> Result<u8, CryptoError> {
        let bytes = self.read_unsigned_integer()?;
        if bytes.len() != 1 {
            return Err(invalid_der("ASN.1 DER integer version is out of range."));
        }
        Ok(bytes[0])
    }

    fn skip_tlv_tree(&mut self) -> Result<(), CryptoError> {
        let (tag, body) = self.read_tlv_any()?;
        // Validate constructed children recursively so malformed optional
        // attributes cannot smuggle invalid lengths past the decoder.
        if (tag & 0x20) != 0 {
            let next_depth = self
                .depth
                .checked_add(1)
                .ok_or_else(|| invalid_der("ASN.1 DER nesting depth exceeded."))?;
            let mut child = DerReader {
                bytes: body,
                pos: 0,
                depth: next_depth,
            };
            while !child.is_empty() {
                child.skip_tlv_tree()?;
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<(), CryptoError> {
        if !self.remaining().is_empty() {
            return Err(invalid_der("Unexpected trailing bytes in ASN.1 DER input."));
        }
        Ok(())
    }
}

fn parse_bit_string_body(body: &[u8]) -> Result<&[u8], CryptoError> {
    let (&unused, rest) = body
        .split_first()
        .ok_or_else(|| invalid_der("ASN.1 DER BIT STRING must not be empty."))?;
    if unused != 0 {
        return Err(invalid_der("ASN.1 DER BIT STRING must have 0 unused bits."));
    }
    Ok(rest)
}

fn write_length(out: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "len was just checked to be strictly less than 0x80"
        )]
        out.push(len as u8);
        return;
    }
    let be = len.to_be_bytes();
    let first_non_zero = be.iter().position(|&b| b != 0).unwrap_or(be.len());
    let slice = &be[first_non_zero..];
    #[expect(
        clippy::cast_possible_truncation,
        reason = "usize::to_be_bytes length is at most 8, well below 0x7f"
    )]
    out.push(0x80 | (slice.len() as u8));
    out.extend_from_slice(slice);
}

fn write_tlv(out: &mut Vec<u8>, tag: u8, body: &[u8]) {
    out.push(tag);
    write_length(out, body.len());
    out.extend_from_slice(body);
}

fn write_sequence(out: &mut Vec<u8>, build: impl FnOnce(&mut Vec<u8>)) {
    let mut body = Vec::new();
    build(&mut body);
    write_tlv(out, TAG_SEQUENCE, &body);
}

fn write_unsigned_integer(out: &mut Vec<u8>, be_bytes: &[u8]) {
    let first_non_zero = be_bytes.iter().position(|&b| b != 0);
    let Some(start) = first_non_zero else {
        write_tlv(out, TAG_INTEGER, &[0]);
        return;
    };
    let trimmed = &be_bytes[start..];
    if (trimmed[0] & 0x80) != 0 {
        out.push(TAG_INTEGER);
        write_length(out, trimmed.len().saturating_add(1));
        out.push(0);
        out.extend_from_slice(trimmed);
    } else {
        write_tlv(out, TAG_INTEGER, trimmed);
    }
}

fn write_bit_string(out: &mut Vec<u8>, bytes: &[u8]) {
    out.push(TAG_BIT_STRING);
    write_length(out, bytes.len().saturating_add(1));
    out.push(0);
    out.extend_from_slice(bytes);
}

fn write_rsa_alg_id(out: &mut Vec<u8>) {
    write_sequence(out, |seq| {
        write_tlv(seq, TAG_OID, OID_RSA_ENCRYPTION);
        write_tlv(seq, TAG_NULL, &[]);
    });
}

fn write_ec_alg_id(out: &mut Vec<u8>, curve_oid: &[u8]) {
    write_sequence(out, |seq| {
        write_tlv(seq, TAG_OID, OID_EC_PUBLIC_KEY);
        write_tlv(seq, TAG_OID, curve_oid);
    });
}

fn write_okp_alg_id(out: &mut Vec<u8>, oid: &[u8]) {
    write_sequence(out, |seq| {
        write_tlv(seq, TAG_OID, oid);
    });
}

fn skip_optional_pkcs8_attributes(reader: &mut DerReader<'_>) -> Result<(), CryptoError> {
    if reader.peek_tag() == Some(TAG_CTX_EXPLICIT_0) {
        reader.nested(TAG_CTX_EXPLICIT_0, |attrs| {
            while !attrs.is_empty() {
                attrs.skip_tlv_tree()?;
            }
            Ok(())
        })?;
    }
    Ok(())
}

/// Borrowed big-endian unsigned components of a DER `RSAPublicKey`.
pub struct RsaPublicDer<'a> {
    pub n: &'a [u8],
    pub e: &'a [u8],
}

/// Borrowed big-endian unsigned components of a two-prime DER `RSAPrivateKey`.
pub struct RsaPrivateDer<'a> {
    pub n: &'a [u8],
    pub e: &'a [u8],
    pub d: &'a [u8],
    pub p: &'a [u8],
    pub q: &'a [u8],
    pub dp: &'a [u8],
    pub dq: &'a [u8],
    pub qi: &'a [u8],
}

/// Parses an X.509 `SubjectPublicKeyInfo` carrying `rsaEncryption` (with
/// required `NULL` parameters) and a DER `RSAPublicKey`.
pub fn parse_rsa_spki(der: &[u8]) -> Result<RsaPublicDer<'_>, CryptoError> {
    let mut reader = DerReader::new(der);
    let key = reader.read_sequence(|seq| {
        seq.read_sequence(|alg| {
            let oid = alg.read_oid()?;
            if oid != OID_RSA_ENCRYPTION {
                return Err(invalid_der("SPKI OID is not rsaEncryption."));
            }
            alg.read_null()
        })?;
        let inner = seq.read_bit_string_bytes()?;
        let mut inner_reader = DerReader::new(inner);
        let parsed = inner_reader.read_sequence(|rsa| {
            let n = rsa.read_unsigned_integer()?;
            let e = rsa.read_unsigned_integer()?;
            Ok(RsaPublicDer { n, e })
        })?;
        inner_reader.finish()?;
        Ok(parsed)
    })?;
    reader.finish()?;
    Ok(key)
}

/// Encodes `(n, e)` into an X.509 `SubjectPublicKeyInfo` DER structure.
#[must_use]
pub fn encode_rsa_spki(n: &[u8], e: &[u8]) -> Vec<u8> {
    let mut inner = Vec::new();
    write_sequence(&mut inner, |rsa| {
        write_unsigned_integer(rsa, n);
        write_unsigned_integer(rsa, e);
    });
    let mut out = Vec::new();
    write_sequence(&mut out, |seq| {
        write_rsa_alg_id(seq);
        write_bit_string(seq, &inner);
    });
    out
}

/// Parses a PKCS#8 `PrivateKeyInfo` (`version = 0`) carrying `rsaEncryption`
/// (with required `NULL` parameters) and a two-prime `RSAPrivateKey`.
pub fn parse_rsa_pkcs8(der: &[u8]) -> Result<RsaPrivateDer<'_>, CryptoError> {
    let mut reader = DerReader::new(der);
    let key = reader.read_sequence(|seq| {
        let version = seq.read_small_uint()?;
        if version != 0 {
            return Err(invalid_der("Unsupported RSA PKCS#8 version."));
        }
        seq.read_sequence(|alg| {
            let oid = alg.read_oid()?;
            if oid != OID_RSA_ENCRYPTION {
                return Err(invalid_der("PKCS#8 OID is not rsaEncryption."));
            }
            alg.read_null()
        })?;
        let inner = seq.read_octet_string()?;
        skip_optional_pkcs8_attributes(seq)?;
        let mut inner_reader = DerReader::new(inner);
        let parsed = inner_reader.read_sequence(|rsa| {
            let rsa_version = rsa.read_small_uint()?;
            if rsa_version != 0 {
                return Err(invalid_der("Multi-prime RSAPrivateKey is not supported."));
            }
            Ok(RsaPrivateDer {
                n: rsa.read_unsigned_integer()?,
                e: rsa.read_unsigned_integer()?,
                d: rsa.read_unsigned_integer()?,
                p: rsa.read_unsigned_integer()?,
                q: rsa.read_unsigned_integer()?,
                dp: rsa.read_unsigned_integer()?,
                dq: rsa.read_unsigned_integer()?,
                qi: rsa.read_unsigned_integer()?,
            })
        })?;
        inner_reader.finish()?;
        Ok(parsed)
    })?;
    reader.finish()?;
    Ok(key)
}

/// Encodes two-prime RSA components as a PKCS#1 `RSAPrivateKey` wrapped inside
/// a PKCS#8 v1 `PrivateKeyInfo`.
#[must_use]
pub fn encode_rsa_pkcs8(parts: &RsaPrivateDer<'_>) -> Vec<u8> {
    let mut inner = Vec::new();
    write_sequence(&mut inner, |rsa| {
        write_unsigned_integer(rsa, &[0]);
        write_unsigned_integer(rsa, parts.n);
        write_unsigned_integer(rsa, parts.e);
        write_unsigned_integer(rsa, parts.d);
        write_unsigned_integer(rsa, parts.p);
        write_unsigned_integer(rsa, parts.q);
        write_unsigned_integer(rsa, parts.dp);
        write_unsigned_integer(rsa, parts.dq);
        write_unsigned_integer(rsa, parts.qi);
    });
    let mut out = Vec::new();
    write_sequence(&mut out, |seq| {
        write_unsigned_integer(seq, &[0]);
        write_rsa_alg_id(seq);
        write_tlv(seq, TAG_OCTET_STRING, &inner);
    });
    out
}

fn check_ec_alg_id(
    alg: &mut DerReader<'_>,
    expected_curve_oid: &[u8],
    allow_ecdh_oids: bool,
) -> Result<(), CryptoError> {
    let oid = alg.read_oid()?;
    let oid_ok =
        oid == OID_EC_PUBLIC_KEY || (allow_ecdh_oids && (oid == OID_EC_DH || oid == OID_EC_MQV));
    if !oid_ok {
        return Err(invalid_der("Unexpected EC AlgorithmIdentifier OID."));
    }
    let curve_oid = alg.read_oid()?;
    if curve_oid != expected_curve_oid {
        return Err(invalid_der("EC key curve OID does not match namedCurve."));
    }
    Ok(())
}

/// Parses an EC X.509 `SubjectPublicKeyInfo` and returns the raw SEC1 public
/// point octets.
pub fn parse_ec_spki<'a>(
    der: &'a [u8],
    expected_curve_oid: &[u8],
    allow_ecdh_oids: bool,
) -> Result<&'a [u8], CryptoError> {
    let mut reader = DerReader::new(der);
    let point = reader.read_sequence(|seq| {
        seq.read_sequence(|alg| check_ec_alg_id(alg, expected_curve_oid, allow_ecdh_oids))?;
        seq.read_bit_string_bytes()
    })?;
    reader.finish()?;
    Ok(point)
}

/// Encodes an uncompressed SEC1 EC public point as an X.509
/// `SubjectPublicKeyInfo`.
#[must_use]
pub fn encode_ec_spki(curve_oid: &[u8], point: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    write_sequence(&mut out, |seq| {
        write_ec_alg_id(seq, curve_oid);
        write_bit_string(seq, point);
    });
    out
}

/// Borrowed slices extracted from an EC PKCS#8 `PrivateKeyInfo` wrapping an
/// RFC 5915 `ECPrivateKey`.
pub struct EcPrivateDer<'a> {
    pub scalar: &'a [u8],
    pub public_point: Option<&'a [u8]>,
}

/// Parses an EC PKCS#8 v1 `PrivateKeyInfo` wrapping an RFC 5915 `ECPrivateKey`.
pub fn parse_ec_pkcs8<'a>(
    der: &'a [u8],
    expected_curve_oid: &[u8],
    coord_len: usize,
    allow_ecdh_oids: bool,
) -> Result<EcPrivateDer<'a>, CryptoError> {
    let mut reader = DerReader::new(der);
    let parsed = reader.read_sequence(|seq| {
        let version = seq.read_small_uint()?;
        if version != 0 {
            return Err(invalid_der("Unsupported EC PKCS#8 version."));
        }
        seq.read_sequence(|alg| check_ec_alg_id(alg, expected_curve_oid, allow_ecdh_oids))?;
        let inner = seq.read_octet_string()?;
        skip_optional_pkcs8_attributes(seq)?;
        let mut inner_reader = DerReader::new(inner);
        let ec = inner_reader.read_sequence(|ec_seq| {
            let ec_version = ec_seq.read_small_uint()?;
            if ec_version != 1 {
                return Err(invalid_der("Unsupported RFC 5915 ECPrivateKey version."));
            }
            let scalar = ec_seq.read_octet_string()?;
            if scalar.len() != coord_len {
                return Err(invalid_der(
                    "EC private key length does not match namedCurve.",
                ));
            }
            if ec_seq.peek_tag() == Some(TAG_CTX_EXPLICIT_0) {
                ec_seq.nested(TAG_CTX_EXPLICIT_0, |params| {
                    let inner_oid = params.read_oid()?;
                    if inner_oid != expected_curve_oid {
                        return Err(invalid_der(
                            "ECPrivateKey parameters OID does not match namedCurve.",
                        ));
                    }
                    Ok(())
                })?;
            }
            let public_point = if ec_seq.peek_tag() == Some(TAG_CTX_EXPLICIT_1) {
                Some(ec_seq.nested(TAG_CTX_EXPLICIT_1, |pub_ctx| {
                    pub_ctx.read_bit_string_bytes()
                })?)
            } else {
                None
            };
            Ok(EcPrivateDer {
                scalar,
                public_point,
            })
        })?;
        inner_reader.finish()?;
        Ok(ec)
    })?;
    reader.finish()?;
    Ok(parsed)
}

/// Encodes a fixed-width EC scalar and uncompressed SEC1 public point into a
/// canonical PKCS#8 v1 `PrivateKeyInfo` (RFC 5915 inner body without redundant
/// `[0] parameters`).
#[must_use]
pub fn encode_ec_pkcs8(curve_oid: &[u8], scalar: &[u8], uncompressed_point: &[u8]) -> Vec<u8> {
    let mut pub_ctx = Vec::new();
    write_bit_string(&mut pub_ctx, uncompressed_point);
    let mut inner = Vec::new();
    write_sequence(&mut inner, |ec_seq| {
        write_unsigned_integer(ec_seq, &[1]);
        write_tlv(ec_seq, TAG_OCTET_STRING, scalar);
        write_tlv(ec_seq, TAG_CTX_EXPLICIT_1, &pub_ctx);
    });
    let mut out = Vec::new();
    write_sequence(&mut out, |seq| {
        write_unsigned_integer(seq, &[0]);
        write_ec_alg_id(seq, curve_oid);
        write_tlv(seq, TAG_OCTET_STRING, &inner);
    });
    out
}

/// Parses an RFC 8410 `SubjectPublicKeyInfo` for Ed25519 or X25519, rejecting
/// any `AlgorithmIdentifier` parameters (including `NULL`).
pub fn parse_okp_spki(der: &[u8], expected_oid: &[u8]) -> Result<[u8; 32], CryptoError> {
    let mut reader = DerReader::new(der);
    let bytes = reader.read_sequence(|seq| {
        seq.read_sequence(|alg| {
            let oid = alg.read_oid()?;
            if oid != expected_oid {
                return Err(invalid_der("SPKI OID does not match curve algorithm."));
            }
            Ok(())
        })?;
        seq.read_bit_string_bytes()
    })?;
    reader.finish()?;
    <[u8; 32]>::try_from(bytes).map_err(|_| invalid_der("OKP public key must be 32 bytes."))
}

/// Encodes a 32-byte Ed25519 or X25519 public key into an RFC 8410
/// `SubjectPublicKeyInfo`.
#[must_use]
pub fn encode_okp_spki(oid: &[u8], public: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::new();
    write_sequence(&mut out, |seq| {
        write_okp_alg_id(seq, oid);
        write_bit_string(seq, public);
    });
    out
}

/// Seed and optional embedded public key decoded from an RFC 8410 PKCS#8 v1/v2
/// `OneAsymmetricKey`.
pub struct OkpPrivateDer {
    pub seed: [u8; 32],
    pub public_key: Option<[u8; 32]>,
}

/// Parses an RFC 8410 PKCS#8 `PrivateKeyInfo` (`version = 0`) or
/// `OneAsymmetricKey` (`version = 1`), rejecting any `AlgorithmIdentifier`
/// parameters and rejecting `[1] publicKey` on `version = 0`.
pub fn parse_okp_pkcs8(der: &[u8], expected_oid: &[u8]) -> Result<OkpPrivateDer, CryptoError> {
    let mut reader = DerReader::new(der);
    let parsed = reader.read_sequence(|seq| {
        let version = seq.read_small_uint()?;
        if version > 1 {
            return Err(invalid_der("Unsupported OKP PKCS#8 version."));
        }
        seq.read_sequence(|alg| {
            let oid = alg.read_oid()?;
            if oid != expected_oid {
                return Err(invalid_der("PKCS#8 OID does not match curve algorithm."));
            }
            Ok(())
        })?;
        let outer_priv = seq.read_octet_string()?;
        let mut inner_reader = DerReader::new(outer_priv);
        let seed_slice = inner_reader.read_octet_string()?;
        inner_reader.finish()?;
        let seed = <[u8; 32]>::try_from(seed_slice)
            .map_err(|_| invalid_der("OKP private key seed must be 32 bytes."))?;
        skip_optional_pkcs8_attributes(seq)?;
        let public_key = if seq.peek_tag() == Some(TAG_CTX_IMPLICIT_1) {
            if version == 0 {
                return Err(invalid_der(
                    "PKCS#8 v1 PrivateKeyInfo must not contain a publicKey field.",
                ));
            }
            let raw_pub = parse_bit_string_body(seq.read_tlv(TAG_CTX_IMPLICIT_1)?)?;
            Some(
                <[u8; 32]>::try_from(raw_pub)
                    .map_err(|_| invalid_der("OKP embedded publicKey must be 32 bytes."))?,
            )
        } else if seq.peek_tag() == Some(TAG_CTX_IMPLICIT_0) {
            return Err(invalid_der("Invalid primitive PKCS#8 attributes encoding."));
        } else {
            None
        };
        Ok(OkpPrivateDer { seed, public_key })
    })?;
    reader.finish()?;
    Ok(parsed)
}

/// Encodes a 32-byte Ed25519 or X25519 private seed as an RFC 8410 PKCS#8 v1
/// `PrivateKeyInfo`.
#[must_use]
pub fn encode_okp_pkcs8(oid: &[u8], seed: &[u8; 32]) -> Vec<u8> {
    let mut inner = Vec::with_capacity(34);
    write_tlv(&mut inner, TAG_OCTET_STRING, seed);
    let mut out = Vec::new();
    write_sequence(&mut out, |seq| {
        write_unsigned_integer(seq, &[0]);
        write_okp_alg_id(seq, oid);
        write_tlv(seq, TAG_OCTET_STRING, &inner);
    });
    out
}

/// Converts a Web Crypto IEEE P1363 fixed-width ECDSA signature (`r || s`,
/// each exactly `coord_len` bytes) into a canonical DER `Ecdsa-Sig-Value`
/// `SEQUENCE { r INTEGER, s INTEGER }`. Returns `None` if `sig.len()` does not
/// equal `2 * coord_len`.
#[must_use]
pub fn ecdsa_p1363_to_der(sig: &[u8], coord_len: usize) -> Option<Vec<u8>> {
    let expected = coord_len.checked_mul(2)?;
    if sig.len() != expected {
        return None;
    }
    let (r, s) = sig.split_at(coord_len);
    let mut out = Vec::with_capacity(expected.saturating_add(10));
    write_sequence(&mut out, |seq| {
        write_unsigned_integer(seq, r);
        write_unsigned_integer(seq, s);
    });
    Some(out)
}
