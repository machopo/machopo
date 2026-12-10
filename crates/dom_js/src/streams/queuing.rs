//! `ByteLengthQueuingStrategy` and `CountQueuingStrategy` (WHATWG Streams
//! Standard §6.1–§6.2).

use super::common::{
    Brand, REALM_BYTE_LENGTH_SIZE_FN, REALM_COUNT_SIZE_FN, base_interface_template, define_getter,
    ensure_realm_record, get_f64, get_opt_field, make_builtin_fn, require_brand, set_brand,
    set_f64, set_field, throw_type_error,
};
use crate::templates::string as v8_str;

const QS_HIGH_WATER_MARK: usize = 0;
const QS_FIELDS: usize = 1;

pub(crate) fn make_byte_length_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    base_interface_template(
        scope,
        "ByteLengthQueuingStrategy",
        1,
        QS_FIELDS,
        construct_byte_length,
    )
}

pub(crate) fn make_count_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    base_interface_template(scope, "CountQueuingStrategy", 1, QS_FIELDS, construct_count)
}

pub(crate) fn populate_byte_length_proto(
    scope: &mut v8::PinScope<'_, '_>,
    proto: v8::Local<'_, v8::Object>,
) {
    define_getter(scope, proto, "highWaterMark", get_byte_length_hwm);
    define_getter(scope, proto, "size", get_byte_length_size);
}

pub(crate) fn populate_count_proto(
    scope: &mut v8::PinScope<'_, '_>,
    proto: v8::Local<'_, v8::Object>,
) {
    define_getter(scope, proto, "highWaterMark", get_count_hwm);
    define_getter(scope, proto, "size", get_count_size);
}

fn read_required_hwm(
    scope: &mut v8::PinScope<'_, '_>,
    ctor_name: &str,
    args: &v8::FunctionCallbackArguments<'_>,
) -> Option<f64> {
    if args.length() < 1 {
        throw_type_error(
            scope,
            &format!("Failed to construct '{ctor_name}': 1 argument required, but only 0 present."),
        );
        return None;
    }
    let init = args.get(0);
    if init.is_undefined() || init.is_null() {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct '{ctor_name}': Failed to read the 'highWaterMark' property from 'QueuingStrategyInit': Required member is undefined."
            ),
        );
        return None;
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(init) else {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct '{ctor_name}': The provided value is not of type 'QueuingStrategyInit'."
            ),
        );
        return None;
    };
    let key = v8_str(scope, "highWaterMark");
    let raw = obj.get(scope, key.into())?;
    if raw.is_undefined() {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct '{ctor_name}': Failed to read the 'highWaterMark' property from 'QueuingStrategyInit': Required member is undefined."
            ),
        );
        return None;
    }
    let num = raw.to_number(scope)?.value();
    Some(num)
}

fn construct_strategy(
    scope: &mut v8::PinScope<'_, '_>,
    name: &str,
    brand: Brand,
    args: v8::FunctionCallbackArguments<'_>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct '{name}': Please use the 'new' operator, this DOM object constructor cannot be called as a function."
            ),
        );
        return;
    }
    let Some(hwm) = read_required_hwm(scope, name, &args) else {
        return;
    };
    let this = args.this();
    set_brand(scope, this, brand);
    set_f64(scope, this, QS_HIGH_WATER_MARK, hwm);
}

fn construct_byte_length(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    construct_strategy(
        scope,
        "ByteLengthQueuingStrategy",
        Brand::ByteLengthQueuingStrategy,
        args,
    );
}

fn construct_count(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    construct_strategy(
        scope,
        "CountQueuingStrategy",
        Brand::CountQueuingStrategy,
        args,
    );
}

fn get_byte_length_hwm(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(this) = require_brand(
        scope,
        args.this().into(),
        Brand::ByteLengthQueuingStrategy,
        "Illegal invocation",
    ) else {
        return;
    };
    rv.set_double(get_f64(scope, this, QS_HIGH_WATER_MARK));
}

fn get_count_hwm(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(this) = require_brand(
        scope,
        args.this().into(),
        Brand::CountQueuingStrategy,
        "Illegal invocation",
    ) else {
        return;
    };
    rv.set_double(get_f64(scope, this, QS_HIGH_WATER_MARK));
}

fn get_cached_size_fn(
    scope: &mut v8::PinScope<'_, '_>,
    slot: usize,
    length: i32,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(realm) = ensure_realm_record(scope) else {
        return;
    };
    if let Some(existing) = get_opt_field(scope, realm, slot) {
        rv.set(existing);
        return;
    }
    let Some(func) = make_builtin_fn(scope, "size", length, callback) else {
        return;
    };
    set_field(realm, slot, func.into());
    rv.set(func.into());
}

fn get_byte_length_size(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    rv: v8::ReturnValue<v8::Value>,
) {
    if require_brand(
        scope,
        args.this().into(),
        Brand::ByteLengthQueuingStrategy,
        "Illegal invocation",
    )
    .is_none()
    {
        return;
    }
    get_cached_size_fn(scope, REALM_BYTE_LENGTH_SIZE_FN, 1, byte_length_size_fn, rv);
}

fn get_count_size(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    rv: v8::ReturnValue<v8::Value>,
) {
    if require_brand(
        scope,
        args.this().into(),
        Brand::CountQueuingStrategy,
        "Illegal invocation",
    )
    .is_none()
    {
        return;
    }
    get_cached_size_fn(scope, REALM_COUNT_SIZE_FN, 0, count_size_fn, rv);
}

fn byte_length_size_fn(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(obj) = args.get(0).to_object(scope) else {
        return;
    };
    let key = v8_str(scope, "byteLength");
    if let Some(len) = obj.get(scope, key.into()) {
        rv.set(len);
    }
}

fn count_size_fn(
    _: &mut v8::PinScope<'_, '_>,
    _: v8::FunctionCallbackArguments<'_>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    rv.set_int32(1);
}
