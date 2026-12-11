//! WebCrypto's `Crypto` (https://w3c.github.io/webcrypto/#crypto-interface;
//! Blink's `modules/crypto/crypto.cc`): a window's `crypto`, its
//! `getRandomValues()` and `randomUUID()`, from the operating system's
//! random numbers. Not `subtle`. And `structuredClone()` (HTML's), which
//! the window has beside it.

use dom::{Crypto, CryptoKey, SerializedMessage, SubtleCrypto, Window};
use elise::Gc;
use webcrypto::{CryptoError, CryptoErrorKind, CryptoOp, KeyUsages};

use crate::typed::{ArrayViewArg, CloneParam, ScriptHost};
use crate::{ApiCx, ApiError, DomException, DomStr, ExceptionName};

/// How many bytes `getRandomValues()` fills at most (WebCrypto's limit).
const MAX_BYTES: usize = 65536;

/// `n` random bytes from the operating system (Blink's `crypto::RandBytes`).
pub(crate) fn random_bytes(n: usize) -> Vec<u8> {
    let mut bytes = vec![0; n];
    // Chromium can't go on without them either (BoringSSL aborts).
    getrandom::fill(&mut bytes).expect("the operating system gives random numbers");
    bytes
}

/// `crypto`: the same object each time, kept by the window.
pub(crate) fn window_crypto<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
) -> Result<Gc<'gc, Crypto>, ApiError> {
    Ok(cx.context_crypto(cx.window_context(this)))
}

/// A worker's global's `crypto`: its execution context's, as a window's.
pub(crate) fn worker_crypto<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, dom::WorkerGlobalScope>,
) -> Result<Gc<'gc, Crypto>, ApiError> {
    Ok(cx.context_crypto(cx.worker_global_context(this)))
}

/// `getRandomValues(array)`: fills an integer typed array with random
/// numbers, in place, and gives it back. A float array or a `DataView` is
/// a `TypeMismatchError`, more than 65536 bytes a `QuotaExceededError` (the
/// messages are Chrome's).
pub(crate) fn get_random_values<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, Crypto>,
    array: ArrayViewArg,
) -> Result<Vec<u8>, ApiError> {
    if !array.integer {
        return Err(ApiError::Dom(DomException {
            name: ExceptionName::TypeMismatch,
            message: format!(
                "Failed to execute 'getRandomValues' on 'Crypto': The provided ArrayBufferView is of type '{}', which is not an integer array type.",
                array.name
            ),
        }));
    }
    if array.byte_length > MAX_BYTES {
        return Err(ApiError::Dom(DomException {
            name: ExceptionName::QuotaExceeded,
            message: format!(
                "Failed to execute 'getRandomValues' on 'Crypto': The ArrayBufferView's byte length ({}) exceeds the number of bytes of entropy available via this API ({MAX_BYTES}).",
                array.byte_length
            ),
        }));
    }
    Ok(random_bytes(array.byte_length))
}

/// `randomUUID()`: a version 4 UUID (RFC 9562), its hex digits lowercase.
pub(crate) fn random_uuid<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, Crypto>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(new_uuid()))
}

/// `crypto.subtle`: `[SameObject]` `SubtleCrypto` exposed in secure contexts.
pub(crate) fn subtle<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Crypto>,
) -> Result<Gc<'gc, SubtleCrypto>, ApiError> {
    cx.crypto_subtle(this).ok_or_else(|| {
        ApiError::Dom(DomException {
            name: ExceptionName::InvalidState,
            message: "The Crypto object has no associated execution context.".into(),
        })
    })
}

/// Maps a `webcrypto::CryptoError` into a `TypeError` or Web Crypto
/// `DOMException` for promise rejection.
pub fn crypto_error_to_api(error: CryptoError) -> ApiError {
    let name = match error.kind {
        CryptoErrorKind::Type => return ApiError::type_error(error.message),
        CryptoErrorKind::NotSupported => ExceptionName::NotSupported,
        CryptoErrorKind::InvalidAccess => ExceptionName::InvalidAccess,
        CryptoErrorKind::Data => ExceptionName::Data,
        CryptoErrorKind::Operation => ExceptionName::Operation,
        CryptoErrorKind::Syntax => ExceptionName::Syntax,
    };
    ApiError::Dom(DomException {
        name,
        message: error.message,
    })
}

fn validate_key_format(format: &str, method: &str) -> Result<(), ApiError> {
    match format {
        "raw" | "pkcs8" | "spki" | "jwk" => Ok(()),
        _ => Err(ApiError::type_error(format!(
            "Failed to execute '{method}' on 'SubtleCrypto': The provided value '{format}' is not a valid enum value of type KeyFormat."
        ))),
    }
}

fn unimplemented_subtle(method: &str) -> ApiError {
    crypto_error_to_api(CryptoError::not_supported(format!(
        "SubtleCrypto.{method}() is not supported yet."
    )))
}

/// `SubtleCrypto.prototype.digest(algorithm, data)`.
pub(crate) fn digest<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, SubtleCrypto>,
    algorithm: String,
    data: Vec<u8>,
) -> Result<u64, ApiError> {
    let hash = webcrypto::normalize_digest_algorithm(&algorithm).map_err(crypto_error_to_api)?;
    let context = cx.subtle_crypto_context(this).ok_or_else(|| {
        ApiError::Dom(DomException {
            name: ExceptionName::InvalidState,
            message: "The SubtleCrypto object has no associated execution context.".into(),
        })
    })?;
    Ok(cx.request_crypto(
        context,
        CryptoOp::Digest {
            algorithm: hash,
            data,
        },
    ))
}

#[expect(
    clippy::too_many_arguments,
    reason = "matches WebIDL SubtleCrypto.unwrapKey signature"
)]
pub(crate) fn unwrap_key<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, SubtleCrypto>,
    format: &str,
    _wrapped_key: Vec<u8>,
    _unwrapping_key: Gc<'gc, CryptoKey>,
    _unwrap_algorithm: String,
    _unwrapped_key_algorithm: String,
    _extractable: bool,
    _key_usages: KeyUsages,
) -> Result<u64, ApiError> {
    validate_key_format(format, "unwrapKey")?;
    Err(unimplemented_subtle("unwrapKey"))
}

pub(crate) fn encrypt<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, SubtleCrypto>,
    _algorithm: String,
    _key: Gc<'gc, CryptoKey>,
    _data: Vec<u8>,
) -> Result<u64, ApiError> {
    Err(unimplemented_subtle("encrypt"))
}

pub(crate) fn decrypt<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, SubtleCrypto>,
    _algorithm: String,
    _key: Gc<'gc, CryptoKey>,
    _data: Vec<u8>,
) -> Result<u64, ApiError> {
    Err(unimplemented_subtle("decrypt"))
}

pub(crate) fn sign<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, SubtleCrypto>,
    _algorithm: String,
    _key: Gc<'gc, CryptoKey>,
    _data: Vec<u8>,
) -> Result<u64, ApiError> {
    Err(unimplemented_subtle("sign"))
}

pub(crate) fn verify<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, SubtleCrypto>,
    _algorithm: String,
    _key: Gc<'gc, CryptoKey>,
    _signature: Vec<u8>,
    _data: Vec<u8>,
) -> Result<u64, ApiError> {
    Err(unimplemented_subtle("verify"))
}

pub(crate) fn generate_key<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, SubtleCrypto>,
    _algorithm: String,
    _extractable: bool,
    _key_usages: KeyUsages,
) -> Result<u64, ApiError> {
    Err(unimplemented_subtle("generateKey"))
}

pub(crate) fn derive_key<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, SubtleCrypto>,
    _algorithm: String,
    _base_key: Gc<'gc, CryptoKey>,
    _derived_key_type: String,
    _extractable: bool,
    _key_usages: KeyUsages,
) -> Result<u64, ApiError> {
    Err(unimplemented_subtle("deriveKey"))
}

pub(crate) fn derive_bits<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, SubtleCrypto>,
    _algorithm: String,
    _base_key: Gc<'gc, CryptoKey>,
    _length: Option<u32>,
) -> Result<u64, ApiError> {
    Err(unimplemented_subtle("deriveBits"))
}

pub(crate) fn import_key<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, SubtleCrypto>,
    format: &str,
    _key_data: (),
    _algorithm: String,
    _extractable: bool,
    _key_usages: KeyUsages,
) -> Result<u64, ApiError> {
    validate_key_format(format, "importKey")?;
    Err(unimplemented_subtle("importKey"))
}

pub(crate) fn export_key<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, SubtleCrypto>,
    format: &str,
    _key: Gc<'gc, CryptoKey>,
) -> Result<u64, ApiError> {
    validate_key_format(format, "exportKey")?;
    Err(unimplemented_subtle("exportKey"))
}

pub(crate) fn wrap_key<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, SubtleCrypto>,
    format: &str,
    _key: Gc<'gc, CryptoKey>,
    _wrapping_key: Gc<'gc, CryptoKey>,
    _wrap_algorithm: String,
) -> Result<u64, ApiError> {
    validate_key_format(format, "wrapKey")?;
    Err(unimplemented_subtle("wrapKey"))
}

/// `CryptoKey.prototype.type`.
pub(crate) fn key_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CryptoKey>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(cx.crypto_key_data(this).key_type().as_str()))
}

/// `CryptoKey.prototype.extractable`.
pub(crate) fn key_extractable<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CryptoKey>,
) -> Result<bool, ApiError> {
    Ok(cx.crypto_key_data(this).extractable())
}

/// `CryptoKey.prototype.algorithm` (lazily materialized and cached on the key).
pub(crate) fn key_algorithm<'gc>(
    _: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CryptoKey>,
) -> Result<Gc<'gc, CryptoKey>, ApiError> {
    Ok(this)
}

/// `CryptoKey.prototype.usages` (lazily materialized frozen array cached on the key).
pub(crate) fn key_usages<'gc>(
    _: &ApiCx<'_, 'gc>,
    this: Gc<'gc, CryptoKey>,
) -> Result<Gc<'gc, CryptoKey>, ApiError> {
    Ok(this)
}

/// Executes `ElementTaskKind::Crypto(id)` on the originating context's task
/// queue, settling its pending promise if still present.
pub(crate) fn run_crypto_task(host: &mut impl ScriptHost, id: u64) {
    let finished = host.read(|cx| cx.take_crypto_result(id));
    if let Some((promise, outcome)) = finished {
        host.settle_crypto_promise(promise, outcome);
    }
}

/// A new version 4 UUID (WebCrypto's "generate a random UUID"), which a
/// blob URL's path is too.
pub(crate) fn new_uuid() -> String {
    uuid(&random_bytes(16))
}

/// The version 4 UUID of 16 random bytes: the version (4) and the variant
/// (`10`) set in them.
fn uuid(random: &[u8]) -> String {
    let mut bytes = random.to_vec();
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// `structuredClone(value, options)`: the value serialized (with its
/// transfer list) by the front end, its ports shipped and received at once
/// (new ones of the current realm take their places, as a message's),
/// deserialized in the current realm.
pub(crate) fn structured_clone<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
    value: CloneParam<'_, 'gc>,
) -> Result<(SerializedMessage, Vec<Gc<'gc, dom::EventTargetImpl>>), ApiError> {
    clone(cx, cx.window_context(this), value)
}

/// A worker's global's `structuredClone`, as a window's.
pub(crate) fn worker_structured_clone<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, dom::WorkerGlobalScope>,
    value: CloneParam<'_, 'gc>,
) -> Result<(SerializedMessage, Vec<Gc<'gc, dom::EventTargetImpl>>), ApiError> {
    clone(cx, cx.worker_global_context(this), value)
}

fn clone<'gc>(
    cx: &ApiCx<'_, 'gc>,
    context: Gc<'gc, dom::ExecutionContext>,
    value: CloneParam<'_, 'gc>,
) -> Result<(SerializedMessage, Vec<Gc<'gc, dom::EventTargetImpl>>), ApiError> {
    let ends: Vec<_> = value
        .ports
        .iter()
        .map(|&port| cx.ship_message_port(port))
        .collect();
    let payload = value
        .payload
        .take()
        .ok_or_else(|| ApiError::type_error("structuredClone: its value is taken"))?;
    // Received at once, where it was called.
    Ok((payload, cx.receive_message_ports(context, ends)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuids() {
        assert_eq!(uuid(&[0; 16]), "00000000-0000-4000-8000-000000000000");
        assert_eq!(uuid(&[0xff; 16]), "ffffffff-ffff-4fff-bfff-ffffffffffff");
        let bytes: Vec<u8> = (0..16).collect();
        assert_eq!(uuid(&bytes), "00010203-0405-4607-8809-0a0b0c0d0e0f");
    }
}
