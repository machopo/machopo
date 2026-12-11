//! WebCrypto's `Crypto` (https://w3c.github.io/webcrypto/#crypto-interface;
//! Blink's `modules/crypto/crypto.cc`): a window's `crypto`, its
//! `getRandomValues()` and `randomUUID()`, from the operating system's
//! random numbers. Not `subtle`. And `structuredClone()` (HTML's), which
//! the window has beside it.

use dom::{Crypto, CryptoKey, SerializedMessage, SubtleCrypto, Window};
use elise::Gc;
use webcrypto::{
    CryptoError, CryptoErrorKind, CryptoOp, DeriveAlgorithm, DerivedKeyAlgorithm, EncryptAlgorithm,
    GenerateAlgorithm, ImportAlgorithm, ImportKeyData, KeyFormat, KeyUsages, SignAlgorithm,
};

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

fn parse_key_format(format: &str, method: &str) -> Result<KeyFormat, ApiError> {
    KeyFormat::from_name(format).ok_or_else(|| {
        ApiError::type_error(format!(
            "Failed to execute '{method}' on 'SubtleCrypto': The provided value '{format}' is not a valid enum value of type KeyFormat."
        ))
    })
}

fn submit_crypto<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, SubtleCrypto>,
    op: CryptoOp,
) -> Result<u64, ApiError> {
    let context = cx.subtle_crypto_context(this).ok_or_else(|| {
        ApiError::Dom(DomException {
            name: ExceptionName::InvalidState,
            message: "The SubtleCrypto object has no associated execution context.".into(),
        })
    })?;
    Ok(cx.request_crypto(context, op))
}

/// `SubtleCrypto.prototype.digest(algorithm, data)`.
pub(crate) fn digest<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, SubtleCrypto>,
    algorithm: String,
    data: Vec<u8>,
) -> Result<u64, ApiError> {
    let hash = webcrypto::normalize_digest_algorithm(&algorithm).map_err(crypto_error_to_api)?;
    submit_crypto(
        cx,
        this,
        CryptoOp::Digest {
            algorithm: hash,
            data,
        },
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "matches WebIDL SubtleCrypto.unwrapKey signature"
)]
pub(crate) fn unwrap_key<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, SubtleCrypto>,
    format: &str,
    wrapped_key: Vec<u8>,
    unwrapping_key: Gc<'gc, CryptoKey>,
    unwrap_algorithm: Result<EncryptAlgorithm, CryptoError>,
    unwrapped_key_algorithm: Result<ImportAlgorithm, CryptoError>,
    extractable: bool,
    usages: KeyUsages,
) -> Result<u64, ApiError> {
    let format = parse_key_format(format, "unwrapKey")?;
    let unwrap_algorithm = unwrap_algorithm.map_err(crypto_error_to_api)?;
    let unwrapped_key_algorithm = unwrapped_key_algorithm.map_err(crypto_error_to_api)?;
    submit_crypto(
        cx,
        this,
        CryptoOp::UnwrapKey {
            format,
            wrapped_key,
            unwrapping_key: cx.crypto_key_data(unwrapping_key),
            unwrap_algorithm,
            unwrapped_key_algorithm,
            extractable,
            usages,
        },
    )
}

pub(crate) fn encrypt<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, SubtleCrypto>,
    algorithm: Result<EncryptAlgorithm, CryptoError>,
    key: Gc<'gc, CryptoKey>,
    data: Vec<u8>,
) -> Result<u64, ApiError> {
    let algorithm = algorithm.map_err(crypto_error_to_api)?;
    submit_crypto(
        cx,
        this,
        CryptoOp::Encrypt {
            algorithm,
            key: cx.crypto_key_data(key),
            data,
        },
    )
}

pub(crate) fn decrypt<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, SubtleCrypto>,
    algorithm: Result<EncryptAlgorithm, CryptoError>,
    key: Gc<'gc, CryptoKey>,
    data: Vec<u8>,
) -> Result<u64, ApiError> {
    let algorithm = algorithm.map_err(crypto_error_to_api)?;
    submit_crypto(
        cx,
        this,
        CryptoOp::Decrypt {
            algorithm,
            key: cx.crypto_key_data(key),
            data,
        },
    )
}

pub(crate) fn sign<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, SubtleCrypto>,
    algorithm: Result<SignAlgorithm, CryptoError>,
    key: Gc<'gc, CryptoKey>,
    data: Vec<u8>,
) -> Result<u64, ApiError> {
    let algorithm = algorithm.map_err(crypto_error_to_api)?;
    submit_crypto(
        cx,
        this,
        CryptoOp::Sign {
            algorithm,
            key: cx.crypto_key_data(key),
            data,
        },
    )
}

pub(crate) fn verify<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, SubtleCrypto>,
    algorithm: Result<SignAlgorithm, CryptoError>,
    key: Gc<'gc, CryptoKey>,
    signature: Vec<u8>,
    data: Vec<u8>,
) -> Result<u64, ApiError> {
    let algorithm = algorithm.map_err(crypto_error_to_api)?;
    submit_crypto(
        cx,
        this,
        CryptoOp::Verify {
            algorithm,
            key: cx.crypto_key_data(key),
            signature,
            data,
        },
    )
}

pub(crate) fn generate_key<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, SubtleCrypto>,
    algorithm: Result<GenerateAlgorithm, CryptoError>,
    extractable: bool,
    usages: KeyUsages,
) -> Result<u64, ApiError> {
    let algorithm = algorithm.map_err(crypto_error_to_api)?;
    submit_crypto(
        cx,
        this,
        CryptoOp::GenerateKey {
            algorithm,
            extractable,
            usages,
        },
    )
}

pub(crate) fn derive_key<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, SubtleCrypto>,
    algorithm: Result<DeriveAlgorithm, CryptoError>,
    base_key: Gc<'gc, CryptoKey>,
    derived_key_type: Result<DerivedKeyAlgorithm, CryptoError>,
    extractable: bool,
    usages: KeyUsages,
) -> Result<u64, ApiError> {
    let algorithm = algorithm.map_err(crypto_error_to_api)?;
    let derived_key_type = derived_key_type.map_err(crypto_error_to_api)?;
    submit_crypto(
        cx,
        this,
        CryptoOp::DeriveKey {
            algorithm,
            base_key: cx.crypto_key_data(base_key),
            derived_key_type,
            extractable,
            usages,
        },
    )
}

pub(crate) fn derive_bits<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, SubtleCrypto>,
    algorithm: Result<DeriveAlgorithm, CryptoError>,
    base_key: Gc<'gc, CryptoKey>,
    length: Option<u32>,
) -> Result<u64, ApiError> {
    let algorithm = algorithm.map_err(crypto_error_to_api)?;
    submit_crypto(
        cx,
        this,
        CryptoOp::DeriveBits {
            algorithm,
            base_key: cx.crypto_key_data(base_key),
            length,
        },
    )
}

pub(crate) fn import_key<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, SubtleCrypto>,
    format: &str,
    data: ImportKeyData,
    algorithm: Result<ImportAlgorithm, CryptoError>,
    extractable: bool,
    usages: KeyUsages,
) -> Result<u64, ApiError> {
    let format = parse_key_format(format, "importKey")?;
    match (format, &data) {
        (KeyFormat::Jwk, ImportKeyData::Jwk(_))
        | (KeyFormat::Raw | KeyFormat::Pkcs8 | KeyFormat::Spki, ImportKeyData::Bytes(_)) => {}
        (KeyFormat::Jwk, ImportKeyData::Bytes(_)) => {
            return Err(ApiError::type_error(
                "Failed to execute 'importKey' on 'SubtleCrypto': The provided value cannot be converted to a JSON web key.",
            ));
        }
        (_, ImportKeyData::Jwk(_)) => {
            return Err(ApiError::type_error(
                "Failed to execute 'importKey' on 'SubtleCrypto': Key data must be a BufferSource for non-JWK formats.",
            ));
        }
    }
    let algorithm = algorithm.map_err(crypto_error_to_api)?;
    submit_crypto(
        cx,
        this,
        CryptoOp::ImportKey {
            format,
            data,
            algorithm,
            extractable,
            usages,
        },
    )
}

pub(crate) fn export_key<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, SubtleCrypto>,
    format: &str,
    key: Gc<'gc, CryptoKey>,
) -> Result<u64, ApiError> {
    let format = parse_key_format(format, "exportKey")?;
    submit_crypto(
        cx,
        this,
        CryptoOp::ExportKey {
            format,
            key: cx.crypto_key_data(key),
        },
    )
}

pub(crate) fn wrap_key<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, SubtleCrypto>,
    format: &str,
    key: Gc<'gc, CryptoKey>,
    wrapping_key: Gc<'gc, CryptoKey>,
    wrap_algorithm: Result<EncryptAlgorithm, CryptoError>,
) -> Result<u64, ApiError> {
    let format = parse_key_format(format, "wrapKey")?;
    let wrap_algorithm = wrap_algorithm.map_err(crypto_error_to_api)?;
    submit_crypto(
        cx,
        this,
        CryptoOp::WrapKey {
            format,
            key: cx.crypto_key_data(key),
            wrapping_key: cx.crypto_key_data(wrapping_key),
            wrap_algorithm,
        },
    )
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
    let mut ends: Vec<_> = value
        .ports
        .iter()
        .map(|&port| cx.ship_message_port(port))
        .collect();
    let mut payload = value
        .payload
        .take()
        .ok_or_else(|| ApiError::type_error("structuredClone: its value is taken"))?;
    ends.append(&mut payload.ports);
    // Received at once, where it was called.
    Ok((payload, cx.receive_message_ports(context, ends)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clone_appends_trailing_internal_stream_ports_after_user_ports() {
        let mut dom = dom::Dom::new();
        dom.mutate(|cx| {
            let api = ApiCx::new(cx);
            let window = cx.create_window(cx.create_document(true));
            let context = cx.window_context(window);
            let (user_peer, user_port) =
                cx.message_channel_ports(cx.create_message_channel(Some(context)));
            let (_stream_local, stream_remote) =
                cx.create_stream_port_pair(Some(context), 19).unwrap();
            let payload = std::cell::Cell::new(Some(SerializedMessage {
                bytes: vec![3, 4],
                transferred: None,
                ports: vec![stream_remote],
                internal_port_count: 1,
                agent_cluster: None,
            }));
            let param = CloneParam {
                payload: &payload,
                ports: vec![user_port],
            };
            let (cloned, received) = clone(&api, context, param).expect("cloned");
            assert_eq!(cloned.internal_port_count, 1);
            assert_eq!(received.len(), 2);
            // Index 0 stays the user port (entangled with `user_peer`), index 1 is the hidden stream port.
            let shipped_user = cx.ship_message_port(received[0]);
            assert!(!shipped_user.is_peer_closed());
            cx.close_message_port(user_peer);
            assert!(shipped_user.is_peer_closed());
        });
    }

    #[test]
    fn uuids() {
        assert_eq!(uuid(&[0; 16]), "00000000-0000-4000-8000-000000000000");
        assert_eq!(uuid(&[0xff; 16]), "ffffffff-ffff-4fff-bfff-ffffffffffff");
        let bytes: Vec<u8> = (0..16).collect();
        assert_eq!(uuid(&bytes), "00010203-0405-4607-8809-0a0b0c0d0e0f");
    }
}
