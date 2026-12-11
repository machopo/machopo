//! Strict RFC 7515 unpadded base64url coding and symmetric/asymmetric JSON Web
//! Key (JWK) validation, export, and UTF-8 JSON wire conversion for
//! `wrapKey` / `unwrapKey`.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Serialize;
use serde_json::Value;

use crate::{CryptoError, KeyAlgorithm, KeyUsages};

/// Parsed entry of `JsonWebKey.oth` (`RsaOtherPrimesInfo`, RFC 7518 §6.3.2.7).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RsaOtherPrimesInfo {
    pub r: Option<String>,
    pub d: Option<String>,
    pub t: Option<String>,
}

/// Parsed fields of a WebIDL `JsonWebKey` dictionary (unused extension members
/// are ignored per RFC 7517).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JsonWebKey {
    pub kty: Option<String>,
    pub use_: Option<String>,
    pub key_ops: Option<Vec<String>>,
    pub alg: Option<String>,
    pub ext: Option<bool>,
    pub crv: Option<String>,
    pub x: Option<String>,
    pub y: Option<String>,
    pub d: Option<String>,
    pub n: Option<String>,
    pub e: Option<String>,
    pub p: Option<String>,
    pub q: Option<String>,
    pub dp: Option<String>,
    pub dq: Option<String>,
    pub qi: Option<String>,
    pub oth: Option<Vec<RsaOtherPrimesInfo>>,
    pub k: Option<String>,
}

/// Encodes `bytes` as strict RFC 7515 base64url without `=` padding.
#[must_use]
pub fn encode_base64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Decodes strict RFC 7515 unpadded base64url (rejecting `=`, whitespace,
/// illegal characters, and non-canonical trailing bits with `DataError`).
pub fn decode_base64url(input: &str, field: &str) -> Result<Vec<u8>, CryptoError> {
    URL_SAFE_NO_PAD.decode(input.as_bytes()).map_err(|_| {
        CryptoError::data(format!(
            "The JWK member '{field}' could not be base64url decoded or contained padding."
        ))
    })
}

/// Decodes an RFC 7518 `Base64urlUInt`: non-empty big-endian unsigned integer
/// without redundant leading zero octets (`[0]` encodes zero).
pub fn decode_base64url_uint(input: &str, field: &str) -> Result<Vec<u8>, CryptoError> {
    let bytes = decode_base64url(input, field)?;
    if bytes.is_empty() || (bytes.len() > 1 && bytes[0] == 0) {
        return Err(CryptoError::data(format!(
            "The JWK member '{field}' is not a valid big-endian unsigned integer."
        )));
    }
    Ok(bytes)
}

/// Decodes a fixed-width base64url coordinate or scalar (preserving leading zeros).
pub fn decode_base64url_fixed(
    input: &str,
    expected_len: usize,
    field: &str,
) -> Result<Vec<u8>, CryptoError> {
    let bytes = decode_base64url(input, field)?;
    if bytes.len() != expected_len {
        return Err(CryptoError::data(format!(
            "The JWK member '{field}' does not match the expected byte length."
        )));
    }
    Ok(bytes)
}

/// Validates the common `key_ops`, `use`, and `ext` JWK consistency checks
/// shared across symmetric and asymmetric import procedures.
pub fn validate_common_jwk(
    jwk: &JsonWebKey,
    expected_use: &str,
    extractable: bool,
    usages: KeyUsages,
) -> Result<(), CryptoError> {
    if !usages.is_empty()
        && let Some(use_val) = jwk.use_.as_deref()
        && use_val != expected_use
    {
        return Err(CryptoError::data(format!(
            "The JWK 'use' member could not be parsed (expected '{expected_use}')."
        )));
    }
    if let Some(ops) = &jwk.key_ops {
        // RFC 7517 section 4.3 forbids duplicate values within `key_ops`.
        for (index, op) in ops.iter().enumerate() {
            if ops[index.saturating_add(1)..]
                .iter()
                .any(|other| other == op)
            {
                return Err(CryptoError::data(
                    "The 'key_ops' member of the JWK dictionary contains duplicate usages.",
                ));
            }
        }
        for required in usages.to_canonical_names() {
            if !ops.iter().any(|op| op == required) {
                return Err(CryptoError::data(
                    "The JWK 'key_ops' member was inconsistent with that specified by the Web Crypto call.",
                ));
            }
        }
    }
    if jwk.ext == Some(false) && extractable {
        return Err(CryptoError::data(
            "Data provided to an operation does not meet requirements: JWK 'ext' is false.",
        ));
    }
    Ok(())
}

/// Returns `usages` formatted as owned canonical strings for exported JWKs.
#[must_use]
pub fn canonical_key_ops(usages: KeyUsages) -> Vec<String> {
    usages
        .to_canonical_names()
        .into_iter()
        .map(str::to_owned)
        .collect()
}

/// Extracts and validates the `kty: "oct"` and raw `k` bytes of a symmetric JWK.
pub fn decode_oct_key_bytes(jwk: &JsonWebKey) -> Result<Vec<u8>, CryptoError> {
    if jwk.kty.as_deref() != Some("oct") {
        return Err(CryptoError::data(
            "The required JWK member 'kty' was missing or not 'oct'.",
        ));
    }
    let Some(k) = jwk.k.as_deref() else {
        return Err(CryptoError::data(
            "The required JWK member 'k' was missing.",
        ));
    };
    decode_base64url(k, "k")
}

/// Builds the exported `JsonWebKey` for an extractable symmetric key.
pub fn export_symmetric_jwk(
    algorithm: &KeyAlgorithm,
    usages: KeyUsages,
    raw_bytes: &[u8],
) -> Result<JsonWebKey, CryptoError> {
    let alg = match algorithm {
        KeyAlgorithm::Aes { name, length } => aes_jwk_alg(name, *length)?,
        KeyAlgorithm::Hmac { hash, .. } => match hash {
            crate::HashAlgorithm::Sha1 => "HS1",
            crate::HashAlgorithm::Sha256 => "HS256",
            crate::HashAlgorithm::Sha384 => "HS384",
            crate::HashAlgorithm::Sha512 => "HS512",
        },
        _ => {
            return Err(CryptoError::not_supported(
                "Algorithm does not support JWK export.",
            ));
        }
    };
    Ok(JsonWebKey {
        kty: Some("oct".to_owned()),
        key_ops: Some(canonical_key_ops(usages)),
        alg: Some(alg.to_owned()),
        ext: Some(true),
        k: Some(encode_base64url(raw_bytes)),
        ..Default::default()
    })
}

/// Returns the JWA `alg` identifier for a supported 128- or 256-bit AES key.
pub fn aes_jwk_alg(name: &str, length: u16) -> Result<&'static str, CryptoError> {
    match (name, length) {
        ("AES-CTR", 128) => Ok("A128CTR"),
        ("AES-CTR", 256) => Ok("A256CTR"),
        ("AES-CBC", 128) => Ok("A128CBC"),
        ("AES-CBC", 256) => Ok("A256CBC"),
        ("AES-GCM", 128) => Ok("A128GCM"),
        ("AES-GCM", 256) => Ok("A256GCM"),
        ("AES-KW", 128) => Ok("A128KW"),
        ("AES-KW", 256) => Ok("A256KW"),
        (_, 192) => Err(CryptoError::operation(
            "192-bit AES keys are not supported.",
        )),
        _ => Err(CryptoError::data("Unsupported AES key length.")),
    }
}

#[derive(Serialize)]
struct WireOtherPrime<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    d: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    r: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    t: Option<&'a str>,
}

#[derive(Serialize)]
struct WireJwk<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    alg: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    crv: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    d: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dp: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dq: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    e: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ext: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    k: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    key_ops: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kty: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    n: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    oth: Option<Vec<WireOtherPrime<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    p: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    q: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    qi: Option<&'a str>,
    #[serde(rename = "use", skip_serializing_if = "Option::is_none")]
    use_: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    x: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    y: Option<&'a str>,
}

/// Serializes `jwk` to compact UTF-8 JSON bytes for `SubtleCrypto.wrapKey`.
pub fn serialize_jwk_bytes(jwk: &JsonWebKey) -> Result<Vec<u8>, CryptoError> {
    let oth = jwk.oth.as_ref().map(|items| {
        items
            .iter()
            .map(|entry| WireOtherPrime {
                d: entry.d.as_deref(),
                r: entry.r.as_deref(),
                t: entry.t.as_deref(),
            })
            .collect()
    });
    let wire = WireJwk {
        alg: jwk.alg.as_deref(),
        crv: jwk.crv.as_deref(),
        d: jwk.d.as_deref(),
        dp: jwk.dp.as_deref(),
        dq: jwk.dq.as_deref(),
        e: jwk.e.as_deref(),
        ext: jwk.ext,
        k: jwk.k.as_deref(),
        key_ops: jwk.key_ops.as_deref(),
        kty: jwk.kty.as_deref(),
        n: jwk.n.as_deref(),
        oth,
        p: jwk.p.as_deref(),
        q: jwk.q.as_deref(),
        qi: jwk.qi.as_deref(),
        use_: jwk.use_.as_deref(),
        x: jwk.x.as_deref(),
        y: jwk.y.as_deref(),
    };
    serde_json::to_vec(&wire)
        .map_err(|_| CryptoError::operation("Failed to serialize JWK payload."))
}

fn opt_string(
    map: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<String>, CryptoError> {
    match map.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(CryptoError::data(format!(
            "The JWK member '{key}' must be a string."
        ))),
    }
}

fn opt_bool(map: &serde_json::Map<String, Value>, key: &str) -> Result<Option<bool>, CryptoError> {
    match map.get(key) {
        None => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(CryptoError::data(format!(
            "The JWK member '{key}' must be a boolean."
        ))),
    }
}

fn opt_string_vec(
    map: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<Vec<String>>, CryptoError> {
    let Some(value) = map.get(key) else {
        return Ok(None);
    };
    let Value::Array(items) = value else {
        return Err(CryptoError::data(format!(
            "The JWK member '{key}' must be an array of strings."
        )));
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Value::String(s) = item else {
            return Err(CryptoError::data(format!(
                "The JWK member '{key}' must contain only strings."
            )));
        };
        out.push(s.clone());
    }
    Ok(Some(out))
}

fn opt_other_primes(
    map: &serde_json::Map<String, Value>,
) -> Result<Option<Vec<RsaOtherPrimesInfo>>, CryptoError> {
    let Some(value) = map.get("oth") else {
        return Ok(None);
    };
    let Value::Array(items) = value else {
        return Err(CryptoError::data("The JWK member 'oth' must be an array."));
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Value::Object(obj) = item else {
            return Err(CryptoError::data(
                "The JWK member 'oth' must contain only objects.",
            ));
        };
        out.push(RsaOtherPrimesInfo {
            r: opt_string(obj, "r")?,
            d: opt_string(obj, "d")?,
            t: opt_string(obj, "t")?,
        });
    }
    Ok(Some(out))
}

/// Decodes strict UTF-8 (without BOM) JSON object bytes into a [`JsonWebKey`]
/// for `SubtleCrypto.unwrapKey`. Unknown extension members are ignored; known
/// members with mismatched JSON types fail with `DataError`.
pub fn parse_jwk_bytes(bytes: &[u8]) -> Result<JsonWebKey, CryptoError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| CryptoError::data("Unwrapped JWK is not valid UTF-8."))?;
    let value: Value = serde_json::from_str(text)
        .map_err(|_| CryptoError::data("Unwrapped JWK is not valid JSON."))?;
    let Value::Object(map) = value else {
        return Err(CryptoError::data("Unwrapped JWK must be a JSON object."));
    };
    Ok(JsonWebKey {
        kty: opt_string(&map, "kty")?,
        use_: opt_string(&map, "use")?,
        key_ops: opt_string_vec(&map, "key_ops")?,
        alg: opt_string(&map, "alg")?,
        ext: opt_bool(&map, "ext")?,
        crv: opt_string(&map, "crv")?,
        x: opt_string(&map, "x")?,
        y: opt_string(&map, "y")?,
        d: opt_string(&map, "d")?,
        n: opt_string(&map, "n")?,
        e: opt_string(&map, "e")?,
        p: opt_string(&map, "p")?,
        q: opt_string(&map, "q")?,
        dp: opt_string(&map, "dp")?,
        dq: opt_string(&map, "dq")?,
        qi: opt_string(&map, "qi")?,
        oth: opt_other_primes(&map)?,
        k: opt_string(&map, "k")?,
    })
}
