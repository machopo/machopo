//! V8 glue for `SubtleCrypto` and `CryptoKey` (Blink's `modules/crypto`):
//! parses `AlgorithmIdentifier` and `sequence<KeyUsage>` arguments, lazily
//! caches `CryptoKey.algorithm` (plain JS object) and `CryptoKey.usages`
//! (frozen JS array in canonical order) in their `elise::JsEdge` slots, and
//! settles pending `SubtleCrypto` promises from the shared `when_defined` table.

use dom::{CryptoKey, CryptoOutcome, ObjectRef};
use elise::Persistent;
use webcrypto::{CryptoResult, KeyAlgorithm, KeyUsages};

use crate::exception;
use crate::front::{CallArgs, Scoped};
use crate::listeners::{have, wrap};
use crate::state::Scope;

/// Reads a Web Crypto `AlgorithmIdentifier` (`(object or DOMString)`) at
/// `index`, returning its raw `name` without folding case so ASCII-only
/// comparison runs in `webcrypto`.
pub(crate) fn algorithm_name_arg<'s, A: CallArgs<'s>>(
    scoped: &mut Scoped<'_, 's, '_, '_, A>,
    index: usize,
) -> Option<String> {
    let i = i32::try_from(index).ok()?;
    let value = scoped.args.get(i);
    let scope = scoped.scope.scope();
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
        return Some(name.to_rust_string_lossy(scope));
    }
    let name = value.to_string(scope)?;
    Some(name.to_rust_string_lossy(scope))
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

fn build_hash_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    hash: webcrypto::HashAlgorithm,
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
    let len = i32::try_from(names.len()).ok()?;
    let array = v8::Array::new(scope, len);
    for (index, label) in names.iter().enumerate() {
        let slot = u32::try_from(index).ok()?;
        let val = v8::String::new(scope, label)?;
        let key = v8::Integer::new_from_unsigned(scope, slot).to_string(scope)?;
        array.create_data_property(scope, key.into(), val.into())?;
    }
    array.set_integrity_level(scope, v8::IntegrityLevel::Frozen)?;
    Some(array)
}

fn wrap_key_data<'s>(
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
