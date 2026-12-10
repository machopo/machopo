//! WebIDL's pair iterator (`iterable<K, V>`: `URLSearchParams`) and value-set
//! iterator (`setlike<V>`: `FontFaceSet`), Blink's `PairSyncIterable` /
//! setlike sync iterable mixin and `SyncIterationSource`: `entries`, `keys`,
//! `values`, `forEach` and `@@iterator` on the interface's prototype, and its
//! default iterator objects. Each step calls the interface's `#[pairs]` (or
//! `#[setlike]`) member's typed path at an index (`[key, value]` or a value,
//! with an empty array or `null` past the last), so `next()` and each step of
//! `forEach` read the live collection at that index.
//!
//! A default iterator object is an ordinary object with private
//! properties: its target, kind and index. Its prototype, the interface's
//! iterator prototype object (`%URLSearchParamsIteratorPrototype%`), whose
//! prototype is `%IteratorPrototype%`, is made once per realm and kept on
//! the global, under a private key, so it lives as long as the realm does.

use std::marker::PhantomData;

use dom_api::{INTERFACES, TypedMember};

use crate::info_front::{InfoFront, Pair, PairInfo};
use crate::state::{Scope, State};
use crate::templates::{self, string};

/// What an iterator yields (WebIDL's "kind").
const KEY: u8 = 0;
const VALUE: u8 = 1;
const KEY_VALUE: u8 = 2;

/// Puts `M`'s interface's pair-iterable methods on its prototype: operations
/// (enumerable), and `@@iterator` the same function as `entries` (not
/// enumerable).
pub(crate) fn install<'s, M: TypedMember>(
    scope: &mut v8::PinScope<'s, '_>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    signature: v8::Local<'s, v8::Signature>,
) {
    let entries = iterator_method::<M, KEY_VALUE, false>(scope, signature);
    for (name, template) in [
        ("entries", entries),
        ("keys", iterator_method::<M, KEY, false>(scope, signature)),
        (
            "values",
            iterator_method::<M, VALUE, false>(scope, signature),
        ),
    ] {
        let key = string(scope, name);
        prototype.set_with_attr(key.into(), template.into(), v8::PropertyAttribute::NONE);
    }
    install_for_each::<M, false>(scope, prototype, signature);
    let iterator = v8::Symbol::get_iterator(scope);
    prototype.set_with_attr(
        iterator.into(),
        entries.into(),
        v8::PropertyAttribute::DONT_ENUM,
    );
}

/// Puts `M`'s interface's `setlike<V>` iteration methods on its prototype:
/// enumerable `entries`, `keys`, `values` (distinct functions so each keeps
/// its WebIDL `.name`), `forEach`, and non-enumerable `@@iterator` referencing
/// the same function as `values`.
pub(crate) fn install_setlike<'s, M: TypedMember>(
    scope: &mut v8::PinScope<'s, '_>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    signature: v8::Local<'s, v8::Signature>,
) {
    let entries = iterator_method::<M, KEY_VALUE, true>(scope, signature);
    let keys = iterator_method::<M, KEY, true>(scope, signature);
    let values = iterator_method::<M, VALUE, true>(scope, signature);
    for (name, template) in [("entries", entries), ("keys", keys), ("values", values)] {
        let key = string(scope, name);
        prototype.set_with_attr(key.into(), template.into(), v8::PropertyAttribute::NONE);
    }
    install_for_each::<M, true>(scope, prototype, signature);
    let iterator = v8::Symbol::get_iterator(scope);
    prototype.set_with_attr(
        iterator.into(),
        values.into(),
        v8::PropertyAttribute::DONT_ENUM,
    );
}

fn install_for_each<'s, M: TypedMember, const SETLIKE: bool>(
    scope: &mut v8::PinScope<'s, '_>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    signature: v8::Local<'s, v8::Signature>,
) {
    let for_each =
        bindings::state_info_function_template::<State, ForEach<M, SETLIKE>>(scope, |builder| {
            builder
                .signature(signature)
                .length(1)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
        });
    templates::checks_receiver(for_each);
    let key = string(scope, "forEach");
    prototype.set_with_attr(key.into(), for_each.into(), v8::PropertyAttribute::NONE);
}

fn iterator_method<'s, M: TypedMember, const KIND: u8, const SETLIKE: bool>(
    scope: &mut v8::PinScope<'s, '_>,
    signature: v8::Local<'s, v8::Signature>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    let template =
        bindings::state_function_template::<State, Iterator<M, KIND, SETLIKE>>(scope, |builder| {
            builder
                .signature(signature)
                .length(0)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
        });
    templates::checks_receiver(template);
    template
}

/// A private key of `M`'s interface's iterators, by name: the same in
/// every context.
fn private<'s, M: TypedMember>(
    scope: &mut v8::PinScope<'s, '_>,
    what: &str,
) -> v8::Local<'s, v8::Private> {
    let name = string(
        scope,
        &format!("machopo:{} Iterator#{what}", INTERFACES[M::INTERFACE].name),
    );
    v8::Private::for_api(scope, Some(name))
}

/// A function's callback info, as a step's callbacks take it.
type Info<'s> = bindings::StateInfo<'s, State, bindings::Unsigned>;

/// Calls `M` at `index` of `target` through the pair callback front end,
/// returning the raw callback return value.
fn step_value<'s, M: TypedMember>(
    info: Info<'s>,
    target: v8::Local<'s, v8::Object>,
    index: u32,
) -> (Info<'s>, v8::Local<'s, v8::Value>) {
    let mut front = InfoFront::<Pair>::new(PairInfo {
        info,
        target,
        index,
    });
    crate::templates::census_label::<M>();
    M::call(&mut front);
    let mut info = front.into_info().info;
    // The member's result is the callback's until the step sets its own.
    let value = info.with_scope(|mut scope, rv| rv.get(scope.scope()));
    (info, value)
}

/// `entries`, `keys`, `values` (and `@@iterator`): a new default iterator
/// object over `this`, at index 0.
struct Iterator<M, const KIND: u8, const SETLIKE: bool>(PhantomData<M>);

impl<M: TypedMember, const KIND: u8, const SETLIKE: bool> bindings::StateCallback<State>
    for Iterator<M, KIND, SETLIKE>
{
    fn call<'s>(
        mut scope: Scope<'_, 's, '_>,
        args: v8::FunctionCallbackArguments<'s>,
        mut rv: v8::ReturnValue<'s>,
    ) {
        let scope = scope.scope();
        let prototype = iterator_prototype::<M, SETLIKE>(scope);
        let iterator = v8::Object::with_prototype_and_properties(scope, prototype.into(), &[], &[]);
        let target = private::<M>(scope, "target");
        iterator.set_private(scope, target, args.this().into());
        let kind = private::<M>(scope, "kind");
        let value = v8::Integer::new_from_unsigned(scope, u32::from(KIND));
        iterator.set_private(scope, kind, value.into());
        let index = private::<M>(scope, "index");
        let zero = v8::Integer::new_from_unsigned(scope, 0);
        iterator.set_private(scope, index, zero.into());
        rv.set(iterator.into());
    }
}

/// `M`'s interface's iterator prototype object in the current realm: made
/// the first time, kept on the realm's global.
fn iterator_prototype<'s, M: TypedMember, const SETLIKE: bool>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::Object> {
    let global = scope.get_current_context().global(scope);
    let key = private::<M>(scope, "prototype");
    if let Some(prototype) = global.get_private(scope, key)
        && let Ok(prototype) = v8::Local::<v8::Object>::try_from(prototype)
    {
        return prototype;
    }
    let prototype = v8::Object::new(scope);
    let intrinsic = iterator_prototype_intrinsic(scope);
    prototype.set_prototype(scope, intrinsic);
    let next =
        bindings::state_info_function_template::<State, Next<M, SETLIKE>>(scope, |builder| {
            builder
                .length(0)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
        })
        .get_function(scope)
        .expect("a function");
    let name = string(scope, "next");
    next.set_name(name);
    prototype.define_own_property(scope, name.into(), next.into(), v8::PropertyAttribute::NONE);
    // WebIDL's class string: not writable, not enumerable, configurable.
    let tag = v8::Symbol::get_to_string_tag(scope);
    let class = string(
        scope,
        &format!("{} Iterator", INTERFACES[M::INTERFACE].name),
    );
    prototype.define_own_property(
        scope,
        tag.into(),
        class.into(),
        v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
    );
    global.set_private(scope, key, prototype.into());
    prototype
}

/// The current realm's `%IteratorPrototype%`: read from V8's intrinsic, not
/// from objects script can change.
fn iterator_prototype_intrinsic<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
    let template = v8::ObjectTemplate::new(scope);
    let name = string(scope, "prototype");
    template.set_intrinsic_data_property(
        name.into(),
        v8::Intrinsic::IteratorPrototype,
        v8::PropertyAttribute::NONE,
    );
    let holder = template.new_instance(scope).expect("an object");
    holder.get(scope, name.into()).expect("the intrinsic")
}

/// A default iterator object's `next()` (WebIDL's): the entry at its index,
/// if the collection has one now, and the index moves on; else done.
struct Next<M, const SETLIKE: bool>(PhantomData<M>);

impl<M: TypedMember, const SETLIKE: bool> bindings::StateInfoFunction<State> for Next<M, SETLIKE> {
    fn call(mut info: Info<'_>) {
        let iterator = info.args().this();
        // What the iterator holds, read in a scope of its own; the member
        // is called out of it, and the result made in another.
        let held = info.with_scope(|mut scope, _| {
            let scope = scope.scope();
            let target_key = private::<M>(scope, "target");
            let target = iterator
                .get_private(scope, target_key)
                .and_then(|target| v8::Local::<v8::Object>::try_from(target).ok());
            let Some(target) = target else {
                let message = format!(
                    "next called on an object that isn't a {} Iterator",
                    INTERFACES[M::INTERFACE].name
                );
                crate::throw_type_error(scope, &message);
                return None;
            };
            let kind_key = private::<M>(scope, "kind");
            let kind = iterator
                .get_private(scope, kind_key)
                .and_then(|kind| kind.uint32_value(scope))
                .unwrap_or(u32::from(KEY_VALUE));
            let index_key = private::<M>(scope, "index");
            let index = iterator
                .get_private(scope, index_key)
                .and_then(|index| index.uint32_value(scope))
                .unwrap_or(0);
            Some((target, kind, index))
        });
        let Some((target, kind, index)) = held else {
            return;
        };
        let (mut info, raw) = step_value::<M>(info, target, index);
        info.with_scope(|mut scope, mut rv| {
            let scope = scope.scope();
            let value = if SETLIKE {
                // `undefined` leaves a pending exception untouched; `null` is `Option::None` past the end.
                if raw.is_undefined() {
                    return;
                }
                if raw.is_null() {
                    let undefined = v8::undefined(scope).into();
                    rv.set(iter_result(scope, undefined, true).into());
                    return;
                }
                match u8::try_from(kind) {
                    Ok(KEY) | Ok(VALUE) => raw,
                    _ => v8::Array::new_with_elements(scope, &[raw, raw]).into(),
                }
            } else {
                let Ok(pair) = v8::Local::<v8::Array>::try_from(raw) else {
                    return;
                };
                if pair.length() < 2 {
                    let undefined = v8::undefined(scope).into();
                    rv.set(iter_result(scope, undefined, true).into());
                    return;
                }
                let entry = match u8::try_from(kind) {
                    Ok(KEY) => pair.get_index(scope, 0),
                    Ok(VALUE) => pair.get_index(scope, 1),
                    _ => Some(pair.into()),
                };
                let Some(entry) = entry else {
                    return;
                };
                entry
            };
            let index_key = private::<M>(scope, "index");
            let next = v8::Integer::new_from_unsigned(scope, index.saturating_add(1));
            iterator.set_private(scope, index_key, next.into());
            rv.set(iter_result(scope, value, false).into());
        });
    }
}

/// ECMAScript's `CreateIterResultObject`.
fn iter_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    done: bool,
) -> v8::Local<'s, v8::Object> {
    let result = v8::Object::new(scope);
    let value_key = string(scope, "value");
    result.create_data_property(scope, value_key.into(), value);
    let done_key = string(scope, "done");
    let done = v8::Boolean::new(scope, done);
    result.create_data_property(scope, done_key.into(), done.into());
    result
}

/// `forEach(callback, thisArg)`: calls `callback` with each entry's `(value,
/// key, this)` (or `(value, value, this)` for `setlike<V>`), reading the
/// collection again after each call.
struct ForEach<M, const SETLIKE: bool>(PhantomData<M>);

impl<M: TypedMember, const SETLIKE: bool> bindings::StateInfoFunction<State>
    for ForEach<M, SETLIKE>
{
    fn call(mut info: Info<'_>) {
        let args = info.args();
        let this = args.this();
        let Ok(callback) = v8::Local::<v8::Function>::try_from(args.get(0)) else {
            info.with_scope(|mut scope, _| {
                let message = format!(
                    "Failed to execute 'forEach' on '{}': The callback provided as parameter 1 is not a function.",
                    INTERFACES[M::INTERFACE].name
                );
                crate::throw_type_error(scope.scope(), &message);
            });
            return;
        };
        let this_arg = args.get(1);
        let mut index = 0u32;
        loop {
            let (back, raw) = step_value::<M>(info, this, index);
            info = back;
            // Whether to go on: not past the last entry, nor once the member
            // or callback threw (which propagates).
            let more = info.with_scope(|mut scope, mut rv| {
                let scope = scope.scope();
                let (first, second) = if SETLIKE {
                    if raw.is_undefined() {
                        return false;
                    }
                    if raw.is_null() {
                        rv.set_undefined();
                        return false;
                    }
                    (raw, raw)
                } else {
                    let Ok(pair) = v8::Local::<v8::Array>::try_from(raw) else {
                        return false;
                    };
                    if pair.length() < 2 {
                        rv.set_undefined();
                        return false;
                    }
                    let (Some(key), Some(value)) =
                        (pair.get_index(scope, 0), pair.get_index(scope, 1))
                    else {
                        return false;
                    };
                    (value, key)
                };
                callback
                    .call(scope, this_arg, &[first, second, this.into()])
                    .is_some()
            });
            if !more {
                return;
            }
            index = index.saturating_add(1);
        }
    }
}
