//! Strict RFC 7515 unpadded base64url coding and symmetric JSON Web Key (JWK)
//! import/export and UTF-8 JSON wire conversion for `wrapKey` / `unwrapKey`.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Serialize;
use serde_json::Value;

use crate::{CryptoError, KeyAlgorithm, KeyUsages};

/// Parsed fields of a WebIDL `JsonWebKey` dictionary (unused extension members
/// are ignored per RFC 7517).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JsonWebKey {
    pub kty: Option<String>,
    pub use_: Option<String>,
    pub key_ops: Option<Vec<String>>,
    pub alg: Option<String>,
    pub ext: Option<bool>,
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

/// Validates the common `key_ops`, `use`, and `ext` JWK consistency checks
/// shared across symmetric (and later asymmetric) import procedures.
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
        use_: None,
        key_ops: Some(
            usages
                .to_canonical_names()
                .into_iter()
                .map(str::to_owned)
                .collect(),
        ),
        alg: Some(alg.to_owned()),
        ext: Some(true),
        k: Some(encode_base64url(raw_bytes)),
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
struct WireJwk<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    alg: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ext: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    k: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    key_ops: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kty: Option<&'a str>,
    #[serde(rename = "use", skip_serializing_if = "Option::is_none")]
    use_: Option<&'a str>,
}

/// Serializes `jwk` to compact UTF-8 JSON bytes for `SubtleCrypto.wrapKey`.
pub fn serialize_jwk_bytes(jwk: &JsonWebKey) -> Result<Vec<u8>, CryptoError> {
    let wire = WireJwk {
        alg: jwk.alg.as_deref(),
        ext: jwk.ext,
        k: jwk.k.as_deref(),
        key_ops: jwk.key_ops.as_deref(),
        kty: jwk.kty.as_deref(),
        use_: jwk.use_.as_deref(),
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
        k: opt_string(&map, "k")?,
    })
}
