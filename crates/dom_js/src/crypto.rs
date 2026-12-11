//! V8 glue for `SubtleCrypto` and `CryptoKey` (Blink's `modules/crypto`):
//! converts WebIDL `AlgorithmIdentifier` dictionaries, `(BufferSource or
//! JsonWebKey)` unions, `[EnforceRange]` integers, and `sequence<KeyUsage>`
//! iterables; lazily caches `CryptoKey.algorithm` (plain JS object) and
//! `CryptoKey.usages` (frozen JS array in canonical order) in their
//! `elise::JsEdge` slots; and settles pending `SubtleCrypto` promises from the
//! shared `when_defined` table.

use dom::{CryptoKey, CryptoOutcome, ObjectRef};
use dom_api::typed::{BufferFlags, TakenCryptoKeyData};
use elise::Persistent;
use webcrypto::{
    AesAlgorithm, CryptoError, CryptoResult, DeriveAlgorithm, DerivedKeyAlgorithm, EcAlgorithm,
    EncryptAlgorithm, GenerateAlgorithm, HashAlgorithm, ImportAlgorithm, JsonWebKey, KeyAlgorithm,
    KeyUsages, OkpAlgorithm, RsaAlgorithm, RsaOtherPrimesInfo, SignAlgorithm,
};

use crate::exception;
use crate::front::{CallArgs, Scoped, copy_validated_buffer_source, validate_buffer_source_arg};
use crate::listeners::{have, wrap};
use crate::state::Scope;

const STRICT_BUFFER: BufferFlags = BufferFlags::new(false, false);

fn read_alg_head<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<(String, Option<v8::Local<'s, v8::Object>>)> {
    if let Ok(object) = v8::Local::<v8::Object>::try_from(value) {
        let key = v8::String::new(scope, "name")?;
        let name_val = object.get(scope, key.into())?;
        if name_val.is_undefined() {
            crate::throw_type_error(
                scope,
                "Failed to read the 'name' property from 'Algorithm': Required member is undefined.",
            );
            return None;
        }
        let name = name_val.to_string(scope)?;
        return Some((name.to_rust_string_lossy(scope), Some(object)));
    }
    let name = value.to_string(scope)?;
    Some((name.to_rust_string_lossy(scope), None))
}

fn get_dict_member<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dict: Option<v8::Local<'s, v8::Object>>,
    member: &str,
) -> Option<Option<v8::Local<'s, v8::Value>>> {
    let Some(object) = dict else {
        return Some(None);
    };
    let key = v8::String::new(scope, member)?;
    let value = object.get(scope, key.into())?;
    if value.is_undefined() {
        Some(None)
    } else {
        Some(Some(value))
    }
}

fn require_dict_member<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dict: Option<v8::Local<'s, v8::Object>>,
    dict_name: &str,
    member: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let value = get_dict_member(scope, dict, member)?;
    if let Some(value) = value {
        return Some(value);
    }
    crate::throw_type_error(
        scope,
        &format!(
            "Failed to read the '{member}' property from '{dict_name}': Required member is undefined."
        ),
    );
    None
}

fn read_enforced_uint(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
    max: u32,
    label: &str,
) -> Option<u32> {
    let number = value.number_value(scope)?;
    if !number.is_finite() {
        crate::throw_type_error(
            scope,
            &format!("{label}: Value is outside the range [0, {max}]."),
        );
        return None;
    }
    let truncated = number.trunc();
    if truncated < 0.0 || truncated > f64::from(max) {
        crate::throw_type_error(
            scope,
            &format!("{label}: Value is outside the range [0, {max}]."),
        );
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "truncated finite f64 was just checked to lie within 0..=u32::MAX"
    )]
    Some(truncated as u32)
}

fn read_required_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dict: Option<v8::Local<'s, v8::Object>>,
    dict_name: &str,
    member: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let value = require_dict_member(scope, dict, dict_name, member)?;
    validate_buffer_source_arg(scope, value, STRICT_BUFFER, 0)
}

fn read_optional_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dict: Option<v8::Local<'s, v8::Object>>,
    member: &str,
) -> Option<Option<v8::Local<'s, v8::Value>>> {
    let Some(value) = get_dict_member(scope, dict, member)? else {
        return Some(None);
    };
    validate_buffer_source_arg(scope, value, STRICT_BUFFER, 0).map(Some)
}

fn read_required_big_integer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dict: Option<v8::Local<'s, v8::Object>>,
    dict_name: &str,
    member: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let value = require_dict_member(scope, dict, dict_name, member)?;
    if !value.is_uint8_array() {
        crate::throw_type_error(
            scope,
            &format!(
                "Failed to read the '{member}' property from '{dict_name}': Failed to convert value to 'Uint8Array'."
            ),
        );
        return None;
    }
    validate_buffer_source_arg(scope, value, STRICT_BUFFER, 0)
}

fn read_required_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dict: Option<v8::Local<'s, v8::Object>>,
    dict_name: &str,
    member: &str,
) -> Option<String> {
    let value = require_dict_member(scope, dict, dict_name, member)?;
    Some(value.to_string(scope)?.to_rust_string_lossy(scope))
}

fn read_optional_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dict: Option<v8::Local<'s, v8::Object>>,
    member: &str,
) -> Option<Option<String>> {
    match get_dict_member(scope, dict, member)? {
        Some(v) => Some(Some(v.to_string(scope)?.to_rust_string_lossy(scope))),
        None => Some(None),
    }
}

fn read_other_primes_info<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<RsaOtherPrimesInfo> {
    if value.is_null_or_undefined() {
        return Some(RsaOtherPrimesInfo::default());
    }
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        crate::throw_type_error(
            scope,
            "The provided value cannot be converted to RsaOtherPrimesInfo.",
        );
        return None;
    };
    let dict = Some(object);
    // RsaOtherPrimesInfo lexicographical order: d, r, t.
    let d = read_optional_string(scope, dict, "d")?;
    let r = read_optional_string(scope, dict, "r")?;
    let t = read_optional_string(scope, dict, "t")?;
    Some(RsaOtherPrimesInfo { r, d, t })
}

fn read_other_primes_sequence(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<Vec<RsaOtherPrimesInfo>> {
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        crate::throw_type_error(
            scope,
            "Failed to convert value to 'sequence<RsaOtherPrimesInfo>': value is not an object.",
        );
        return None;
    };
    let iter_sym = v8::Symbol::get_iterator(scope);
    let method = object.get(scope, iter_sym.into())?;
    let Ok(iter_fn) = v8::Local::<v8::Function>::try_from(method) else {
        crate::throw_type_error(
            scope,
            "Failed to convert value to 'sequence<RsaOtherPrimesInfo>': object is not iterable.",
        );
        return None;
    };
    let iter_val = iter_fn.call(scope, object.into(), &[])?;
    let Ok(iterator) = v8::Local::<v8::Object>::try_from(iter_val) else {
        crate::throw_type_error(
            scope,
            "Failed to convert value to 'sequence<RsaOtherPrimesInfo>': iterator is not an object.",
        );
        return None;
    };
    let next_key = v8::String::new(scope, "next")?;
    let next_val = iterator.get(scope, next_key.into())?;
    let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_val) else {
        crate::throw_type_error(
            scope,
            "Failed to convert value to 'sequence<RsaOtherPrimesInfo>': iterator 'next' is not callable.",
        );
        return None;
    };
    let done_key = v8::String::new(scope, "done")?;
    let value_key = v8::String::new(scope, "value")?;
    let mut items = Vec::new();
    loop {
        let step_val = next_fn.call(scope, iterator.into(), &[])?;
        let Ok(step) = v8::Local::<v8::Object>::try_from(step_val) else {
            crate::throw_type_error(
                scope,
                "Failed to convert value to 'sequence<RsaOtherPrimesInfo>': iterator result is not an object.",
            );
            return None;
        };
        if step.get(scope, done_key.into())?.boolean_value(scope) {
            return Some(items);
        }
        let item_val = step.get(scope, value_key.into())?;
        let Some(entry) = read_other_primes_info(scope, item_val) else {
            close_iterator_on_error(scope, iterator);
            return None;
        };
        items.push(entry);
    }
}

fn read_required_hash<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dict: Option<v8::Local<'s, v8::Object>>,
    dict_name: &str,
) -> Option<Result<HashAlgorithm, CryptoError>> {
    let value = require_dict_member(scope, dict, dict_name, "hash")?;
    let (name, _) = read_alg_head(scope, value)?;
    Some(webcrypto::normalize_digest_algorithm(&name))
}

fn read_required_aes_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dict: Option<v8::Local<'s, v8::Object>>,
    dict_name: &str,
) -> Option<u16> {
    let value = require_dict_member(scope, dict, dict_name, "length")?;
    let raw = read_enforced_uint(scope, value, u32::from(u16::MAX), "length")?;
    u16::try_from(raw).ok()
}

fn read_optional_u32_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dict: Option<v8::Local<'s, v8::Object>>,
) -> Option<Option<u32>> {
    let Some(value) = get_dict_member(scope, dict, "length")? else {
        return Some(None);
    };
    read_enforced_uint(scope, value, u32::MAX, "length").map(Some)
}

pub(crate) fn read_string_sequence(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
    type_name: &str,
) -> Option<Vec<String>> {
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        crate::throw_type_error(
            scope,
            &format!("Failed to convert value to '{type_name}': value is not an object."),
        );
        return None;
    };
    let iter_sym = v8::Symbol::get_iterator(scope);
    let method = object.get(scope, iter_sym.into())?;
    read_string_sequence_with_method(scope, object, method, type_name)
}

pub(crate) fn read_string_sequence_with_method(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    method: v8::Local<'_, v8::Value>,
    type_name: &str,
) -> Option<Vec<String>> {
    let Ok(iter_fn) = v8::Local::<v8::Function>::try_from(method) else {
        crate::throw_type_error(
            scope,
            &format!("Failed to convert value to '{type_name}': object is not iterable."),
        );
        return None;
    };
    let iter_val = iter_fn.call(scope, object.into(), &[])?;
    let Ok(iterator) = v8::Local::<v8::Object>::try_from(iter_val) else {
        crate::throw_type_error(
            scope,
            &format!("Failed to convert value to '{type_name}': iterator is not an object."),
        );
        return None;
    };
    let next_key = v8::String::new(scope, "next")?;
    let next_val = iterator.get(scope, next_key.into())?;
    let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_val) else {
        crate::throw_type_error(
            scope,
            &format!("Failed to convert value to '{type_name}': iterator 'next' is not callable."),
        );
        return None;
    };
    let done_key = v8::String::new(scope, "done")?;
    let value_key = v8::String::new(scope, "value")?;
    let mut items = Vec::new();
    loop {
        let step_val = next_fn.call(scope, iterator.into(), &[])?;
        let Ok(step) = v8::Local::<v8::Object>::try_from(step_val) else {
            crate::throw_type_error(
                scope,
                &format!(
                    "Failed to convert value to '{type_name}': iterator result is not an object."
                ),
            );
            return None;
        };
        let done = step.get(scope, done_key.into())?.boolean_value(scope);
        if done {
            return Some(items);
        }
        let item_val = step.get(scope, value_key.into())?;
        let Some(item_str) = item_val.to_string(scope) else {
            close_iterator_on_error(scope, iterator);
            return None;
        };
        items.push(item_str.to_rust_string_lossy(scope));
    }
}

/// Reads `JsonWebKey` members in strict WebIDL lexicographical order (`alg`,
/// `crv`, `d`, `dp`, `dq`, `e`, `ext`, `k`, `key_ops`, `kty`, `n`, `oth`, `p`,
/// `q`, `qi`, `use`, `x`, `y`).
fn read_json_web_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<JsonWebKey> {
    if value.is_null_or_undefined() {
        return Some(JsonWebKey::default());
    }
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        crate::throw_type_error(
            scope,
            "The provided value cannot be converted to JsonWebKey.",
        );
        return None;
    };
    let dict = Some(object);
    let alg = read_optional_string(scope, dict, "alg")?;
    let crv = read_optional_string(scope, dict, "crv")?;
    let d = read_optional_string(scope, dict, "d")?;
    let dp = read_optional_string(scope, dict, "dp")?;
    let dq = read_optional_string(scope, dict, "dq")?;
    let e = read_optional_string(scope, dict, "e")?;
    let ext = get_dict_member(scope, dict, "ext")?.map(|v| v.boolean_value(scope));
    let k = read_optional_string(scope, dict, "k")?;
    let key_ops = match get_dict_member(scope, dict, "key_ops")? {
        Some(v) => Some(read_string_sequence(scope, v, "sequence<DOMString>")?),
        None => None,
    };
    let kty = read_optional_string(scope, dict, "kty")?;
    let n = read_optional_string(scope, dict, "n")?;
    let oth = match get_dict_member(scope, dict, "oth")? {
        Some(v) => Some(read_other_primes_sequence(scope, v)?),
        None => None,
    };
    let p = read_optional_string(scope, dict, "p")?;
    let q = read_optional_string(scope, dict, "q")?;
    let qi = read_optional_string(scope, dict, "qi")?;
    let use_ = read_optional_string(scope, dict, "use")?;
    let x = read_optional_string(scope, dict, "x")?;
    let y = read_optional_string(scope, dict, "y")?;
    Some(JsonWebKey {
        kty,
        use_,
        key_ops,
        alg,
        ext,
        crv,
        x,
        y,
        d,
        n,
        e,
        p,
        q,
        dp,
        dq,
        qi,
        oth,
        k,
    })
}

fn unrecognized(name: &str) -> CryptoError {
    CryptoError::not_supported(format!("Unrecognized algorithm name '{name}'"))
}

/// Reads a Web Crypto `AlgorithmIdentifier` (`(object or DOMString)`) at
/// `index`, returning its raw `name` without folding case so ASCII-only
/// comparison runs in `webcrypto`.
pub(crate) fn algorithm_name_arg<'s, A: CallArgs<'s>>(
    scoped: &mut Scoped<'_, 's, '_, '_, A>,
    index: usize,
) -> Option<String> {
    let i = i32::try_from(index).ok()?;
    let value = scoped.args.get(i);
    read_alg_head(scoped.scope.scope(), value).map(|(name, _)| name)
}

/// Reads `encrypt`/`decrypt` (`allow_kw = false`) or `wrapKey`/`unwrapKey`
/// (`allow_kw = true`) algorithm dictionaries in WebIDL member order.
pub(crate) fn encrypt_algorithm_arg<'s, A: CallArgs<'s>>(
    scoped: &mut Scoped<'_, 's, '_, '_, A>,
    index: usize,
    allow_kw: bool,
) -> Option<Result<EncryptAlgorithm, CryptoError>> {
    let i = i32::try_from(index).ok()?;
    let value = scoped.args.get(i);
    let scope = scoped.scope.scope();
    let (name, dict) = read_alg_head(scope, value)?;
    if name.eq_ignore_ascii_case("RSA-OAEP") {
        let label = read_optional_buffer(scope, dict, "label")?;
        return Some(Ok(EncryptAlgorithm::RsaOaep {
            label: label.map(copy_validated_buffer_source).unwrap_or_default(),
        }));
    }
    let Some(aes) = AesAlgorithm::from_name(&name) else {
        return Some(Err(unrecognized(&name)));
    };
    match aes {
        AesAlgorithm::Gcm => {
            // AesGcmParams lexicographical order: additionalData, iv, tagLength.
            let aad = read_optional_buffer(scope, dict, "additionalData")?;
            let iv = read_required_buffer(scope, dict, "AesGcmParams", "iv")?;
            let tag_length = match get_dict_member(scope, dict, "tagLength")? {
                Some(v) => {
                    let n = read_enforced_uint(scope, v, u32::from(u8::MAX), "tagLength")?;
                    Some(u8::try_from(n).ok()?)
                }
                None => None,
            };
            Some(Ok(EncryptAlgorithm::AesGcm {
                additional_data: aad.map(copy_validated_buffer_source).unwrap_or_default(),
                iv: copy_validated_buffer_source(iv),
                tag_length,
            }))
        }
        AesAlgorithm::Cbc => {
            let iv = read_required_buffer(scope, dict, "AesCbcParams", "iv")?;
            Some(Ok(EncryptAlgorithm::AesCbc {
                iv: copy_validated_buffer_source(iv),
            }))
        }
        AesAlgorithm::Ctr => {
            // AesCtrParams lexicographical order: counter, length.
            let counter = read_required_buffer(scope, dict, "AesCtrParams", "counter")?;
            let len_val = require_dict_member(scope, dict, "AesCtrParams", "length")?;
            let length = u8::try_from(read_enforced_uint(
                scope,
                len_val,
                u32::from(u8::MAX),
                "length",
            )?)
            .ok()?;
            Some(Ok(EncryptAlgorithm::AesCtr {
                counter: copy_validated_buffer_source(counter),
                length,
            }))
        }
        AesAlgorithm::Kw if allow_kw => Some(Ok(EncryptAlgorithm::AesKw)),
        AesAlgorithm::Kw => Some(Err(unrecognized(&name))),
    }
}

/// Reads `sign` / `verify` algorithm identifiers and dictionaries.
pub(crate) fn sign_algorithm_arg<'s, A: CallArgs<'s>>(
    scoped: &mut Scoped<'_, 's, '_, '_, A>,
    index: usize,
) -> Option<Result<SignAlgorithm, CryptoError>> {
    let i = i32::try_from(index).ok()?;
    let value = scoped.args.get(i);
    let scope = scoped.scope.scope();
    let (name, dict) = read_alg_head(scope, value)?;
    if name.eq_ignore_ascii_case("HMAC") {
        return Some(Ok(SignAlgorithm::Hmac));
    }
    if name.eq_ignore_ascii_case("RSASSA-PKCS1-v1_5") {
        return Some(Ok(SignAlgorithm::RsassaPkcs1v15));
    }
    if name.eq_ignore_ascii_case("RSA-PSS") {
        let salt_val = require_dict_member(scope, dict, "RsaPssParams", "saltLength")?;
        let salt_length = read_enforced_uint(scope, salt_val, u32::MAX, "saltLength")?;
        return Some(Ok(SignAlgorithm::RsaPss { salt_length }));
    }
    if name.eq_ignore_ascii_case("ECDSA") {
        let hash = read_required_hash(scope, dict, "EcdsaParams")?;
        return Some(hash.map(|hash| SignAlgorithm::Ecdsa { hash }));
    }
    if name.eq_ignore_ascii_case("Ed25519") {
        return Some(Ok(SignAlgorithm::Ed25519));
    }
    Some(Err(unrecognized(&name)))
}

/// Reads `generateKey` algorithm dictionaries (`AesKeyGenParams`,
/// `HmacKeyGenParams`, `RsaHashedKeyGenParams`, `EcKeyGenParams`, and OKP).
pub(crate) fn generate_algorithm_arg<'s, A: CallArgs<'s>>(
    scoped: &mut Scoped<'_, 's, '_, '_, A>,
    index: usize,
) -> Option<Result<GenerateAlgorithm, CryptoError>> {
    let i = i32::try_from(index).ok()?;
    let value = scoped.args.get(i);
    let scope = scoped.scope.scope();
    let (name, dict) = read_alg_head(scope, value)?;
    if let Some(algorithm) = AesAlgorithm::from_name(&name) {
        let length = read_required_aes_length(scope, dict, "AesKeyGenParams")?;
        return Some(Ok(GenerateAlgorithm::Aes { algorithm, length }));
    }
    if name.eq_ignore_ascii_case("HMAC") {
        // HmacKeyGenParams lexicographical order: hash, length.
        let hash = read_required_hash(scope, dict, "HmacKeyGenParams")?;
        let length = read_optional_u32_length(scope, dict)?;
        return Some(hash.map(|hash| GenerateAlgorithm::Hmac { hash, length }));
    }
    if let Some(algorithm) = RsaAlgorithm::from_name(&name) {
        // Inherited RsaKeyGenParams members (modulusLength, publicExponent)
        // precede RsaHashedKeyGenParams.hash per WebIDL dictionary ordering.
        let mod_val = require_dict_member(scope, dict, "RsaHashedKeyGenParams", "modulusLength")?;
        let modulus_length = read_enforced_uint(scope, mod_val, u32::MAX, "modulusLength")?;
        let exp_val =
            read_required_big_integer(scope, dict, "RsaHashedKeyGenParams", "publicExponent")?;
        let hash = read_required_hash(scope, dict, "RsaHashedKeyGenParams")?;
        let public_exponent = copy_validated_buffer_source(exp_val);
        return Some(hash.map(|hash| GenerateAlgorithm::RsaHashed {
            algorithm,
            modulus_length,
            public_exponent,
            hash,
        }));
    }
    if let Some(algorithm) = EcAlgorithm::from_name(&name) {
        let named_curve = read_required_string(scope, dict, "EcKeyGenParams", "namedCurve")?;
        return Some(Ok(GenerateAlgorithm::Ec {
            algorithm,
            named_curve,
        }));
    }
    if let Some(algorithm) = OkpAlgorithm::from_name(&name) {
        return Some(Ok(GenerateAlgorithm::Okp(algorithm)));
    }
    Some(Err(unrecognized(&name)))
}

/// Reads `deriveBits` / `deriveKey` base derivation algorithm dictionaries.
pub(crate) fn derive_algorithm_arg<'s, A: CallArgs<'s>>(
    scoped: &mut Scoped<'_, 's, '_, '_, A>,
    index: usize,
) -> Option<Result<DeriveAlgorithm, CryptoError>> {
    let i = i32::try_from(index).ok()?;
    let value = scoped.args.get(i);
    let (name, dict) = read_alg_head(scoped.scope.scope(), value)?;
    if name.eq_ignore_ascii_case("HKDF") {
        let scope = scoped.scope.scope();
        // HkdfParams lexicographical order: hash, info, salt.
        let hash = read_required_hash(scope, dict, "HkdfParams")?;
        let info = read_required_buffer(scope, dict, "HkdfParams", "info")?;
        let salt = read_required_buffer(scope, dict, "HkdfParams", "salt")?;
        let info = copy_validated_buffer_source(info);
        let salt = copy_validated_buffer_source(salt);
        return Some(hash.map(|hash| DeriveAlgorithm::Hkdf { hash, salt, info }));
    }
    if name.eq_ignore_ascii_case("PBKDF2") {
        let scope = scoped.scope.scope();
        // Pbkdf2Params lexicographical order: hash, iterations, salt.
        let hash = read_required_hash(scope, dict, "Pbkdf2Params")?;
        let iter_val = require_dict_member(scope, dict, "Pbkdf2Params", "iterations")?;
        let iterations = read_enforced_uint(scope, iter_val, u32::MAX, "iterations")?;
        let salt = read_required_buffer(scope, dict, "Pbkdf2Params", "salt")?;
        let salt = copy_validated_buffer_source(salt);
        return Some(hash.map(|hash| DeriveAlgorithm::Pbkdf2 {
            hash,
            salt,
            iterations,
        }));
    }
    let is_ecdh = name.eq_ignore_ascii_case("ECDH");
    let is_x25519 = name.eq_ignore_ascii_case("X25519");
    if is_ecdh || is_x25519 {
        let pub_val =
            require_dict_member(scoped.scope.scope(), dict, "EcdhKeyDeriveParams", "public")?;
        let pub_data = v8::Local::<v8::Object>::try_from(pub_val)
            .ok()
            .and_then(|obj| {
                let (state, mut no_gc) = scoped.scope.state();
                state.dom.read(|cx| {
                    no_gc
                        .unwrap::<CryptoKey>(cx.gc, obj)
                        .map(|k| cx.crypto_key_data(k))
                })
            });
        let Some(public) = pub_data else {
            crate::throw_type_error(
                scoped.scope.scope(),
                "Failed to read the 'public' property from 'EcdhKeyDeriveParams': Failed to convert value to 'CryptoKey'.",
            );
            return None;
        };
        return Some(Ok(if is_ecdh {
            DeriveAlgorithm::Ecdh { public }
        } else {
            DeriveAlgorithm::X25519 { public }
        }));
    }
    Some(Err(unrecognized(&name)))
}

/// Reads `deriveKey`'s `derivedKeyType` dictionary.
pub(crate) fn derived_key_algorithm_arg<'s, A: CallArgs<'s>>(
    scoped: &mut Scoped<'_, 's, '_, '_, A>,
    index: usize,
) -> Option<Result<DerivedKeyAlgorithm, CryptoError>> {
    let i = i32::try_from(index).ok()?;
    let value = scoped.args.get(i);
    let scope = scoped.scope.scope();
    let (name, dict) = read_alg_head(scope, value)?;
    if let Some(algorithm) = AesAlgorithm::from_name(&name) {
        let length = read_required_aes_length(scope, dict, "AesDerivedKeyParams")?;
        return Some(Ok(DerivedKeyAlgorithm::Aes { algorithm, length }));
    }
    if name.eq_ignore_ascii_case("HMAC") {
        let hash = read_required_hash(scope, dict, "HmacImportParams")?;
        let length = read_optional_u32_length(scope, dict)?;
        return Some(hash.map(|hash| DerivedKeyAlgorithm::Hmac { hash, length }));
    }
    if name.eq_ignore_ascii_case("HKDF") {
        return Some(Ok(DerivedKeyAlgorithm::Hkdf));
    }
    if name.eq_ignore_ascii_case("PBKDF2") {
        return Some(Ok(DerivedKeyAlgorithm::Pbkdf2));
    }
    Some(Err(unrecognized(&name)))
}

/// Reads `importKey` / `unwrapKey` algorithm identifiers and dictionaries.
pub(crate) fn import_algorithm_arg<'s, A: CallArgs<'s>>(
    scoped: &mut Scoped<'_, 's, '_, '_, A>,
    index: usize,
) -> Option<Result<ImportAlgorithm, CryptoError>> {
    let i = i32::try_from(index).ok()?;
    let value = scoped.args.get(i);
    let scope = scoped.scope.scope();
    let (name, dict) = read_alg_head(scope, value)?;
    if let Some(algorithm) = AesAlgorithm::from_name(&name) {
        return Some(Ok(ImportAlgorithm::Aes(algorithm)));
    }
    if name.eq_ignore_ascii_case("HMAC") {
        let hash = read_required_hash(scope, dict, "HmacImportParams")?;
        let length = read_optional_u32_length(scope, dict)?;
        return Some(hash.map(|hash| ImportAlgorithm::Hmac { hash, length }));
    }
    if name.eq_ignore_ascii_case("HKDF") {
        return Some(Ok(ImportAlgorithm::Hkdf));
    }
    if name.eq_ignore_ascii_case("PBKDF2") {
        return Some(Ok(ImportAlgorithm::Pbkdf2));
    }
    if let Some(algorithm) = RsaAlgorithm::from_name(&name) {
        let hash = read_required_hash(scope, dict, "RsaHashedImportParams")?;
        return Some(hash.map(|hash| ImportAlgorithm::RsaHashed { algorithm, hash }));
    }
    if let Some(algorithm) = EcAlgorithm::from_name(&name) {
        let named_curve = read_required_string(scope, dict, "EcKeyImportParams", "namedCurve")?;
        return Some(Ok(ImportAlgorithm::Ec {
            algorithm,
            named_curve,
        }));
    }
    if let Some(algorithm) = OkpAlgorithm::from_name(&name) {
        return Some(Ok(ImportAlgorithm::Okp(algorithm)));
    }
    Some(Err(unrecognized(&name)))
}

/// Converts `importKey`'s `(BufferSource or JsonWebKey)` union without reading
/// `BufferSource` bytes yet so mutations from `algorithm` getters are visible.
pub(crate) fn key_data_arg<'s, A: CallArgs<'s>>(
    scoped: &mut Scoped<'_, 's, '_, '_, A>,
    index: usize,
) -> Option<TakenCryptoKeyData<v8::Local<'s, v8::Value>>> {
    let i = i32::try_from(index).ok()?;
    let value = scoped.args.get(i);
    let scope = scoped.scope.scope();
    if value.is_array_buffer() || value.is_array_buffer_view() {
        let validated = validate_buffer_source_arg(scope, value, STRICT_BUFFER, index)?;
        return Some(TakenCryptoKeyData::Buffer(validated));
    }
    if value.is_shared_array_buffer() {
        crate::throw_type_error(
            scope,
            "parameter 2 must not be backed by a SharedArrayBuffer.",
        );
        return None;
    }
    if value.is_null_or_undefined() || value.is_object() {
        let jwk = read_json_web_key(scope, value)?;
        return Some(TakenCryptoKeyData::Jwk(Box::new(jwk)));
    }
    crate::throw_type_error(
        scope,
        "parameter 2 is not of type '(ArrayBuffer or ArrayBufferView or JsonWebKey)'.",
    );
    None
}

/// Reads an optional `[EnforceRange] unsigned long?` length argument.
pub(crate) fn optional_length_arg<'s, A: CallArgs<'s>>(
    scoped: &mut Scoped<'_, 's, '_, '_, A>,
    index: usize,
) -> Option<Option<u32>> {
    let i = i32::try_from(index).ok()?;
    let value = scoped.args.get(i);
    let scope = scoped.scope.scope();
    if value.is_null_or_undefined() {
        return Some(None);
    }
    read_enforced_uint(scope, value, u32::MAX, "length").map(Some)
}

/// Reads a Web Crypto `sequence<KeyUsage>` iterable at `index` into a compact
/// bitset, deduplicating repeated valid entries per the Web Crypto spec.
pub(crate) fn key_usages_arg<'s, A: CallArgs<'s>>(
    scoped: &mut Scoped<'_, 's, '_, '_, A>,
    index: usize,
) -> Option<KeyUsages> {
    let i = i32::try_from(index).ok()?;
    let value = scoped.args.get(i);
    let scope = scoped.scope.scope();
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        crate::throw_type_error(
            scope,
            "Failed to convert value to 'sequence<KeyUsage>': value is not an object.",
        );
        return None;
    };
    let iter_sym = v8::Symbol::get_iterator(scope);
    let method = object.get(scope, iter_sym.into())?;
    let Ok(iter_fn) = v8::Local::<v8::Function>::try_from(method) else {
        crate::throw_type_error(
            scope,
            "Failed to convert value to 'sequence<KeyUsage>': object is not iterable.",
        );
        return None;
    };
    let iter_val = iter_fn.call(scope, object.into(), &[])?;
    let Ok(iterator) = v8::Local::<v8::Object>::try_from(iter_val) else {
        crate::throw_type_error(
            scope,
            "Failed to convert value to 'sequence<KeyUsage>': iterator is not an object.",
        );
        return None;
    };
    let next_key = v8::String::new(scope, "next")?;
    let next_val = iterator.get(scope, next_key.into())?;
    let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_val) else {
        crate::throw_type_error(
            scope,
            "Failed to convert value to 'sequence<KeyUsage>': iterator 'next' is not callable.",
        );
        return None;
    };
    let done_key = v8::String::new(scope, "done")?;
    let value_key = v8::String::new(scope, "value")?;
    let mut usages = KeyUsages::EMPTY;
    loop {
        let step_val = next_fn.call(scope, iterator.into(), &[])?;
        let Ok(step) = v8::Local::<v8::Object>::try_from(step_val) else {
            crate::throw_type_error(
                scope,
                "Failed to convert value to 'sequence<KeyUsage>': iterator result is not an object.",
            );
            return None;
        };
        let done = step.get(scope, done_key.into())?.boolean_value(scope);
        if done {
            return Some(usages);
        }
        let item_val = step.get(scope, value_key.into())?;
        let Some(item_str) = item_val.to_string(scope) else {
            close_iterator_on_throw(scope, iterator);
            return None;
        };
        let label = item_str.to_rust_string_lossy(scope);
        let Some(flag) = KeyUsages::from_name(&label) else {
            close_iterator_on_error(scope, iterator);
            crate::throw_type_error(
                scope,
                &format!(
                    "The provided value '{label}' is not a valid enum value of type KeyUsage."
                ),
            );
            return None;
        };
        usages = usages.union(flag);
    }
}

fn close_iterator_on_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iterator: v8::Local<'s, v8::Object>,
) {
    v8::tc_scope!(let tc, scope);
    if let Some(key) = v8::String::new(tc, "return")
        && let Some(ret) = iterator.get(tc, key.into())
        && let Ok(ret_fn) = v8::Local::<v8::Function>::try_from(ret)
    {
        let _ = ret_fn.call(tc, iterator.into(), &[]);
    }
}

fn close_iterator_on_throw<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iterator: v8::Local<'s, v8::Object>,
) {
    // Preserve the original abrupt completion from WebIDL `ToString` while
    // still honoring ECMAScript `IteratorClose`.
    close_iterator_on_error(scope, iterator);
}

/// Returns `key`'s lazily materialized, cached plain JS `algorithm` object.
pub(crate) fn finish_key_algorithm<'s, A: CallArgs<'s>>(
    scoped: &mut Scoped<'_, 's, '_, '_, A>,
    key: Persistent<CryptoKey>,
) {
    let (cached, data, wrapper) = {
        let (state, mut no_gc) = scoped.scope.state();
        state.dom.read(|cx| {
            let key_ref = key.get(cx.gc);
            let cached = no_gc.strong_value(cx.crypto_key_algorithm_edge(key_ref));
            let data = if cached.is_none() {
                Some(cx.crypto_key_data(key_ref))
            } else {
                None
            };
            let wrapper = if cached.is_none() {
                no_gc.wrapper(cx.object_wrapper_edge(ObjectRef::CryptoKey(key_ref)))
            } else {
                None
            };
            (cached, data, wrapper)
        })
    };
    if let Some(value) = cached {
        scoped.rv().set(value);
        return;
    }
    let Some(data) = data else {
        return;
    };
    let built: Option<v8::Local<'s, v8::Value>> = {
        let scope = scoped.scope.scope();
        let realm = wrapper
            .and_then(|obj| obj.get_creation_context(scope))
            .unwrap_or_else(|| scope.get_current_context());
        let scope = &mut v8::ContextScope::new(scope, realm);
        build_key_algorithm(scope, data.algorithm()).map(Into::into)
    };
    let Some(value) = built else {
        return;
    };
    {
        let (state, mut no_gc) = scoped.scope.state();
        state.dom.read(|cx| {
            let edge = cx.crypto_key_algorithm_edge(key.get(cx.gc));
            no_gc.set_strong_value(edge, value);
        });
    }
    scoped.rv().set(value);
}

/// Returns `key`'s lazily materialized, cached frozen JS `usages` array in
/// canonical Web Crypto order.
pub(crate) fn finish_key_usages<'s, A: CallArgs<'s>>(
    scoped: &mut Scoped<'_, 's, '_, '_, A>,
    key: Persistent<CryptoKey>,
) {
    let (cached, usages, wrapper) = {
        let (state, mut no_gc) = scoped.scope.state();
        state.dom.read(|cx| {
            let key_ref = key.get(cx.gc);
            let cached = no_gc.strong_value(cx.crypto_key_usages_edge(key_ref));
            let usages = if cached.is_none() {
                Some(cx.crypto_key_data(key_ref).usages())
            } else {
                None
            };
            let wrapper = if cached.is_none() {
                no_gc.wrapper(cx.object_wrapper_edge(ObjectRef::CryptoKey(key_ref)))
            } else {
                None
            };
            (cached, usages, wrapper)
        })
    };
    if let Some(value) = cached {
        scoped.rv().set(value);
        return;
    }
    let Some(usages) = usages else {
        return;
    };
    let built: Option<v8::Local<'s, v8::Value>> = {
        let scope = scoped.scope.scope();
        let realm = wrapper
            .and_then(|obj| obj.get_creation_context(scope))
            .unwrap_or_else(|| scope.get_current_context());
        let scope = &mut v8::ContextScope::new(scope, realm);
        build_key_usages(scope, usages).map(Into::into)
    };
    let Some(value) = built else {
        return;
    };
    {
        let (state, mut no_gc) = scoped.scope.state();
        state.dom.read(|cx| {
            let edge = cx.crypto_key_usages_edge(key.get(cx.gc));
            no_gc.set_strong_value(edge, value);
        });
    }
    scoped.rv().set(value);
}

fn set_prop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    name: &str,
    value: v8::Local<'s, v8::Value>,
) -> Option<()> {
    let key = v8::String::new(scope, name)?;
    object.create_data_property(scope, key.into(), value)?;
    Some(())
}

fn build_string_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: &[&str],
) -> Option<v8::Local<'s, v8::Array>> {
    let len = i32::try_from(items.len()).ok()?;
    let array = v8::Array::new(scope, len);
    for (index, label) in items.iter().enumerate() {
        let slot = u32::try_from(index).ok()?;
        let val = v8::String::new(scope, label)?;
        let key = v8::Integer::new_from_unsigned(scope, slot).to_string(scope)?;
        array.create_data_property(scope, key.into(), val.into())?;
    }
    Some(array)
}

fn build_hash_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    hash: HashAlgorithm,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = v8::Object::new(scope);
    let name = v8::String::new(scope, hash.as_str())?;
    set_prop(scope, obj, "name", name.into())?;
    Some(obj)
}

fn build_key_algorithm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    algorithm: &KeyAlgorithm,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = v8::Object::new(scope);
    match algorithm {
        KeyAlgorithm::Aes { name, length } => {
            let name_val = v8::String::new(scope, name)?;
            set_prop(scope, obj, "name", name_val.into())?;
            let len_val = v8::Integer::new_from_unsigned(scope, u32::from(*length));
            set_prop(scope, obj, "length", len_val.into())?;
        }
        KeyAlgorithm::Hmac { hash, length } => {
            let name_val = v8::String::new(scope, "HMAC")?;
            let hash_obj = build_hash_object(scope, *hash)?;
            let len_val = v8::Integer::new_from_unsigned(scope, *length);
            set_prop(scope, obj, "name", name_val.into())?;
            set_prop(scope, obj, "hash", hash_obj.into())?;
            set_prop(scope, obj, "length", len_val.into())?;
        }
        KeyAlgorithm::Hkdf => {
            let name_val = v8::String::new(scope, "HKDF")?;
            set_prop(scope, obj, "name", name_val.into())?;
        }
        KeyAlgorithm::Pbkdf2 => {
            let name_val = v8::String::new(scope, "PBKDF2")?;
            set_prop(scope, obj, "name", name_val.into())?;
        }
        KeyAlgorithm::RsaHashed {
            name,
            modulus_length,
            public_exponent,
            hash,
        } => {
            let name_val = v8::String::new(scope, name)?;
            let mod_val = v8::Integer::new_from_unsigned(scope, *modulus_length);
            let len = public_exponent.len();
            let store =
                v8::ArrayBuffer::new_backing_store_from_vec(public_exponent.clone()).make_shared();
            let buf = v8::ArrayBuffer::with_backing_store(scope, &store);
            let exp_val = v8::Uint8Array::new(scope, buf, 0, len)?;
            let hash_obj = build_hash_object(scope, *hash)?;
            set_prop(scope, obj, "name", name_val.into())?;
            set_prop(scope, obj, "modulusLength", mod_val.into())?;
            set_prop(scope, obj, "publicExponent", exp_val.into())?;
            set_prop(scope, obj, "hash", hash_obj.into())?;
        }
        KeyAlgorithm::Ec { name, named_curve } => {
            let name_val = v8::String::new(scope, name)?;
            let curve_val = v8::String::new(scope, named_curve)?;
            set_prop(scope, obj, "name", name_val.into())?;
            set_prop(scope, obj, "namedCurve", curve_val.into())?;
        }
        KeyAlgorithm::Named(name) => {
            let name_val = v8::String::new(scope, name)?;
            set_prop(scope, obj, "name", name_val.into())?;
        }
    }
    Some(obj)
}

fn build_key_usages<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    usages: KeyUsages,
) -> Option<v8::Local<'s, v8::Array>> {
    let names = usages.to_canonical_names();
    let array = build_string_array(scope, &names)?;
    array.set_integrity_level(scope, v8::IntegrityLevel::Frozen)?;
    Some(array)
}

fn set_opt_str<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    name: &str,
    value: Option<&String>,
) -> Option<()> {
    if let Some(text) = value {
        let val = v8::String::new(scope, text)?;
        set_prop(scope, object, name, val.into())?;
    }
    Some(())
}

fn build_jwk_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    jwk: &JsonWebKey,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = v8::Object::new(scope);
    set_opt_str(scope, obj, "alg", jwk.alg.as_ref())?;
    set_opt_str(scope, obj, "crv", jwk.crv.as_ref())?;
    set_opt_str(scope, obj, "d", jwk.d.as_ref())?;
    set_opt_str(scope, obj, "dp", jwk.dp.as_ref())?;
    set_opt_str(scope, obj, "dq", jwk.dq.as_ref())?;
    set_opt_str(scope, obj, "e", jwk.e.as_ref())?;
    if let Some(ext) = jwk.ext {
        let val = v8::Boolean::new(scope, ext);
        set_prop(scope, obj, "ext", val.into())?;
    }
    set_opt_str(scope, obj, "k", jwk.k.as_ref())?;
    if let Some(ops) = &jwk.key_ops {
        let refs: Vec<&str> = ops.iter().map(String::as_str).collect();
        let arr = build_string_array(scope, &refs)?;
        set_prop(scope, obj, "key_ops", arr.into())?;
    }
    set_opt_str(scope, obj, "kty", jwk.kty.as_ref())?;
    set_opt_str(scope, obj, "n", jwk.n.as_ref())?;
    set_opt_str(scope, obj, "p", jwk.p.as_ref())?;
    set_opt_str(scope, obj, "q", jwk.q.as_ref())?;
    set_opt_str(scope, obj, "qi", jwk.qi.as_ref())?;
    set_opt_str(scope, obj, "use", jwk.use_.as_ref())?;
    set_opt_str(scope, obj, "x", jwk.x.as_ref())?;
    set_opt_str(scope, obj, "y", jwk.y.as_ref())?;
    Some(obj)
}

pub(crate) fn wrap_key_data<'s>(
    scope: &mut Scope<'_, 's, '_>,
    data: std::sync::Arc<webcrypto::KeyData>,
) -> v8::Local<'s, v8::Object> {
    let root = scope
        .state_mut()
        .0
        .dom
        .mutate(|cx| Persistent::new(cx.gc, cx.create_crypto_key(data)));
    let target = {
        let (state, mut no_gc) = scope.state();
        state
            .dom
            .read(|cx| have(&mut no_gc, cx, ObjectRef::CryptoKey(root.get(cx.gc))))
    };
    wrap(scope, target)
}

/// Settles the pending `SubtleCrypto` promise numbered `promise` with its
/// finished off-thread `outcome`.
pub(crate) fn settle_promise(scope: &mut Scope<'_, '_, '_>, promise: u64, outcome: CryptoOutcome) {
    let Some(resolver) = scope.state_mut().0.when_defined.remove(&promise) else {
        return;
    };
    match outcome {
        Ok(CryptoResult::Bytes(bytes)) => {
            let s = scope.scope();
            let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
            let buffer = v8::ArrayBuffer::with_backing_store(s, &store);
            let resolver = v8::Local::new(s, resolver);
            resolver.resolve(s, buffer.into());
        }
        Ok(CryptoResult::Bool(flag)) => {
            let s = scope.scope();
            let value = v8::Boolean::new(s, flag);
            let resolver = v8::Local::new(s, resolver);
            resolver.resolve(s, value.into());
        }
        Ok(CryptoResult::Key(data)) => {
            let wrapper = wrap_key_data(scope, data);
            let s = scope.scope();
            let resolver = v8::Local::new(s, resolver);
            resolver.resolve(s, wrapper.into());
        }
        Ok(CryptoResult::KeyPair {
            public_key,
            private_key,
        }) => {
            let public_wrapper = wrap_key_data(scope, public_key);
            let private_wrapper = wrap_key_data(scope, private_key);
            let s = scope.scope();
            let pair = v8::Object::new(s);
            let _ = set_prop(s, pair, "publicKey", public_wrapper.into());
            let _ = set_prop(s, pair, "privateKey", private_wrapper.into());
            let resolver = v8::Local::new(s, resolver);
            resolver.resolve(s, pair.into());
        }
        Ok(CryptoResult::Jwk(jwk)) => {
            let s = scope.scope();
            if let Some(obj) = build_jwk_object(s, &jwk) {
                let resolver = v8::Local::new(s, resolver);
                resolver.resolve(s, obj.into());
            }
        }
        Err(error) => {
            let exc = if let Some(name) = error.kind.dom_exception_name() {
                exception::new_dom_exception(scope, name, &error.message).map(Into::into)
            } else {
                let s = scope.scope();
                v8::String::new(s, &error.message).map(|msg| v8::Exception::type_error(s, msg))
            };
            if let Some(exc) = exc {
                let s = scope.scope();
                let resolver = v8::Local::new(s, resolver);
                resolver.reject(s, exc);
            }
        }
    }
}
