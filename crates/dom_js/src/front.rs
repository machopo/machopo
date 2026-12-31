//! What a member's call does in a scope of V8's: the conversions that
//! may run script (WebIDL's `ToString` of an object), the strings,
//! wrappers and arrays V8 allocates, the exceptions thrown, the custom
//! elements constructed and called back. Blink's generated callbacks call
//! `bindings::` helpers for these with their `ScriptState`.
//!
//! No front end is here: every member's call runs on the one that is
//! V8's callback info (`info_front::InfoFront`), which makes a scope when
//! a call needs one and does that part through `Scoped` (the scope, the
//! arguments and where the result goes), keeping nothing of it. V8 can't
//! allocate in a DOM operation: its allocation may GC, and V8's major GCs
//! mark the DOM, whose operation's nodes are no roots; so what the
//! operation couldn't give (a string V8 has no copy of, a node with no
//! wrapper) is made here after it.

use std::cell::Cell;
use std::ops::Range;

use dom::{
    DomString, EventTargetImpl, NameId, Node, NodeRef, NodeRoot, ObjectRef, ObjectRoot, Window,
    names,
};
use dom_api::typed::{
    BlobPartArg, ListArray, ListNumber, NumberListTaken, Radius, Slice, Uint8ClampedArg,
};
use dom_api::{AnyArg, ApiCx, ApiError, DictFront, FrontTypes};
use elise::{JsEdge, Persistent};

use crate::listeners::{self, ReportAt};
use crate::state::{self, Caches, Scope, State};
use crate::strings::{self, ArgString};
use crate::{exception, templates};

/// What a call's arguments, `this` and `new.target` are read from: a
/// function's callback's (`FunctionCallbackArguments`), or an indexed
/// getter's (`IndexArgs`). The front end is generic over it, so a
/// function's call reads its arguments as before, with no branch.
pub(crate) trait CallArgs<'s> {
    fn length(&self) -> i32;
    fn get(&self, index: i32) -> v8::Local<'s, v8::Value>;
    fn this(&self) -> v8::Local<'s, v8::Object>;
    fn new_target(&self) -> v8::Local<'s, v8::Value>;
}

/// A function's callback's arguments with no word of its receiver: a
/// constructor's, a static member's, a legacy caller's (`Checked` is a
/// call's whose receiver V8 checked).
impl<'s> CallArgs<'s> for v8::FunctionCallbackArguments<'s> {
    #[inline]
    fn length(&self) -> i32 {
        v8::FunctionCallbackArguments::length(self)
    }

    #[inline]
    fn get(&self, index: i32) -> v8::Local<'s, v8::Value> {
        v8::FunctionCallbackArguments::get(self, index)
    }

    #[inline]
    fn this(&self) -> v8::Local<'s, v8::Object> {
        v8::FunctionCallbackArguments::this(self)
    }

    #[inline]
    fn new_target(&self) -> v8::Local<'s, v8::Value> {
        v8::FunctionCallbackArguments::new_target(self)
    }
}

/// A function's callback's arguments and its receiver, which V8 checked
/// against the function's signature (`bindings::StateInfo::receiver`).
pub(crate) struct Checked<'s> {
    pub(crate) args: v8::FunctionCallbackArguments<'s>,
    pub(crate) this: bindings::Receiver<'s>,
}

impl<'s> CallArgs<'s> for Checked<'s> {
    #[inline]
    fn length(&self) -> i32 {
        self.args.length()
    }

    #[inline]
    fn get(&self, index: i32) -> v8::Local<'s, v8::Value> {
        self.args.get(index)
    }

    #[inline]
    fn this(&self) -> v8::Local<'s, v8::Object> {
        self.this.object()
    }

    #[inline]
    fn new_target(&self) -> v8::Local<'s, v8::Value> {
        self.args.new_target()
    }
}

/// An indexed getter's call (`object[i]`): its one argument the index, its
/// `this` the object (the interceptor's holder, or an iterator's target).
pub(crate) struct IndexArgs<'s> {
    pub(crate) index: v8::Local<'s, v8::Value>,
    pub(crate) this: v8::Local<'s, v8::Object>,
    pub(crate) undefined: v8::Local<'s, v8::Value>,
}

impl<'s> CallArgs<'s> for IndexArgs<'s> {
    fn length(&self) -> i32 {
        1
    }

    fn get(&self, index: i32) -> v8::Local<'s, v8::Value> {
        if index == 0 {
            self.index
        } else {
            self.undefined
        }
    }

    fn this(&self) -> v8::Local<'s, v8::Object> {
        self.this
    }

    fn new_target(&self) -> v8::Local<'s, v8::Value> {
        self.undefined
    }
}

/// A named property's special operation's call (`object.name`,
/// `object.name = value`): its arguments the name and (a setter's) the
/// value, its `this` the interceptor's holder.
pub(crate) struct NameArgs<'s> {
    pub(crate) name: v8::Local<'s, v8::Value>,
    pub(crate) value: Option<v8::Local<'s, v8::Value>>,
    pub(crate) this: bindings::Receiver<'s>,
    pub(crate) undefined: v8::Local<'s, v8::Value>,
}

impl<'s> CallArgs<'s> for NameArgs<'s> {
    fn length(&self) -> i32 {
        if self.value.is_some() { 2 } else { 1 }
    }

    fn get(&self, index: i32) -> v8::Local<'s, v8::Value> {
        match (index, self.value) {
            (0, _) => self.name,
            (1, Some(value)) => value,
            _ => self.undefined,
        }
    }

    fn this(&self) -> v8::Local<'s, v8::Object> {
        self.this.object()
    }

    fn new_target(&self) -> v8::Local<'s, v8::Value> {
        self.undefined
    }
}

/// A scope made in a callback, its arguments and where its result goes:
/// what a member's call does that allocates in V8, throws or converts
/// (an argument read whole, a dictionary's member, a result V8 makes),
/// each a function of these alone. Nothing is kept across them: no call's
/// state, nothing to drop.
pub(crate) struct Scoped<'a, 's, 'i, 'r, A: CallArgs<'s> = v8::FunctionCallbackArguments<'s>> {
    pub(crate) scope: Scope<'a, 's, 'i>,
    pub(crate) args: &'a A,
    pub(crate) rv: bindings::ReturnSlot<'r>,
}

impl<'a, 's, 'i, 'r, A: CallArgs<'s>> Scoped<'a, 's, 'i, 'r, A> {
    pub(crate) fn new(
        scope: Scope<'a, 's, 'i>,
        args: &'a A,
        rv: v8::ReturnValue<'r, v8::Value>,
    ) -> Self {
        Self {
            scope,
            args,
            rv: bindings::ReturnSlot::new(rv),
        }
    }

    /// `dict`'s member `member`'s value (its getter may throw).
    pub(crate) fn dict_value(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<v8::Local<'s, v8::Value>> {
        let key = member_key(&mut self.scope, member);
        let scope = self.scope.scope();
        dict.get(scope, key.into())
    }

    /// `value` (not null or undefined) as `BodyInit` (or `XMLHttpRequestBodyInit`
    /// when `allow_stream` is `false`, so `XMLHttpRequest.send(stream)` still
    /// falls through to `USVString` conversion per spec).
    pub(crate) fn body_of(
        &mut self,
        value: v8::Local<'s, v8::Value>,
        allow_stream: bool,
    ) -> Option<dom_api::typed::BodyArg<v8::Local<'s, v8::Object>>> {
        use dom_api::typed::BodyArg;
        let scope = self.scope.scope();
        if allow_stream
            && crate::streams::common::has_brand(
                scope,
                value,
                crate::streams::common::Brand::ReadableStream,
            )
        {
            return v8::Local::<v8::Object>::try_from(value)
                .ok()
                .map(BodyArg::Stream);
        }
        if bindings::is_wrapper::<dom::Blob>(scope, value) {
            return v8::Local::<v8::Object>::try_from(value)
                .ok()
                .map(BodyArg::Blob);
        }
        if bindings::is_wrapper::<dom::FormData>(scope, value) {
            return v8::Local::<v8::Object>::try_from(value)
                .ok()
                .map(BodyArg::FormData);
        }
        if bindings::is_wrapper::<dom::UrlSearchParams>(scope, value) {
            return v8::Local::<v8::Object>::try_from(value)
                .ok()
                .map(BodyArg::SearchParams);
        }
        // A copy of a buffer's or a view's bytes, as they are now.
        if let Some(bytes) =
            try_copy_buffer_source(scope, value, dom_api::typed::BufferFlags::DEFAULT)?
        {
            return Some(BodyArg::Bytes(bytes));
        }
        let string = value.to_string(scope)?;
        Some(BodyArg::String(string.to_rust_string_lossy(scope)))
    }

    /// Whether the call's `new.target` is `interface`'s interface object
    /// in the current context.
    #[cold]
    #[inline(never)]
    pub(crate) fn is_own_constructor(&mut self, interface: usize) -> bool {
        let new_target = self.args.new_target();
        templates::template(&mut self.scope, interface)
            .get_function(self.scope.scope())
            .is_some_and(|function| v8::Local::<v8::Value>::from(function) == new_target)
    }

    /// A `DOMRectInit` (Geometry's), member `name` of an
    /// `IntersectionObserverEntryInit`: `[x, y, width, height]`, each
    /// unrestricted and 0 if missing; null an empty one. Not an object: a
    /// `TypeError`, thrown.
    pub(crate) fn rect_init(
        &mut self,
        value: v8::Local<'s, v8::Value>,
        name: &str,
    ) -> Option<[f64; 4]> {
        if value.is_null() {
            return Some([0.0; 4]);
        }
        let Ok(dict) = v8::Local::<v8::Object>::try_from(value) else {
            self.throw_type_error(&format!(
                "Failed to construct 'IntersectionObserverEntry': Failed to read the '{name}' property from 'IntersectionObserverEntryInit': The provided value is not of type 'DOMRectInit'."
            ));
            return None;
        };
        let scope = self.scope.scope();
        let mut rect = [0.0; 4];
        // By name: `height`, `width`, `x`, `y`.
        for (member, index) in [("height", 3), ("width", 2), ("x", 0), ("y", 1)] {
            let key = templates::string(scope, member);
            let value = dict.get(scope, key.into())?;
            if !value.is_undefined() {
                rect[index] = value.number_value(scope)?;
            }
        }
        Some(rect)
    }

    /// The result whole, out of the operation.
    pub(crate) fn rv(&mut self) -> &mut v8::ReturnValue<'r, v8::Value> {
        self.rv.full(self.scope.scope())
    }

    pub(crate) fn throw_type_error(&mut self, message: &str) {
        crate::throw_type_error(self.scope.scope(), message);
    }

    /// The call's result a new promise resolved with `value`.
    pub(crate) fn resolve(&mut self, value: v8::Local<'s, v8::Value>) {
        let scope = self.scope.scope();
        let Some(resolver) = v8::PromiseResolver::new(scope) else {
            return;
        };
        resolver.resolve(scope, value);
        let promise = resolver.get_promise(scope);
        self.rv().set(promise.into());
    }

    #[inline]
    pub(crate) fn has_args(&mut self, name: &str, required: usize) -> bool {
        let given = usize::try_from(self.args.length()).unwrap_or(0);
        if given >= required {
            return true;
        }
        self.throw_type_error(&format!(
            "Failed to execute '{name}': {required} argument{} required, but only {given} present.",
            if required == 1 { "" } else { "s" }
        ));
        false
    }

    pub(crate) fn string_arg(&mut self, index: usize) -> Option<ArgString<'s>> {
        strings::arg_string(self.scope.scope(), arg(self.args, index))
    }

    pub(crate) fn node_or_long_arg(
        &mut self,
        index: usize,
    ) -> Option<Option<dom_api::typed::NodeOrLong<v8::Local<'s, v8::Object>>>> {
        let value = arg(self.args, index);
        if value.is_null_or_undefined() {
            return Some(None);
        }
        if bindings::is_wrapper::<Node>(self.scope.scope(), value) {
            return v8::Local::<v8::Object>::try_from(value)
                .ok()
                .map(|node| Some(dom_api::typed::NodeOrLong::Node(node)));
        }
        value
            .int32_value(self.scope.scope())
            .map(|long| Some(dom_api::typed::NodeOrLong::Long(long)))
    }

    pub(crate) fn node_arg(&mut self, index: usize) -> Option<Option<v8::Local<'s, v8::Object>>> {
        let value = arg(self.args, index);
        if value.is_null_or_undefined() {
            return Some(None);
        }
        if bindings::is_wrapper::<Node>(self.scope.scope(), value) {
            return v8::Local::<v8::Object>::try_from(value).ok().map(Some);
        }
        self.throw_type_error(&format!(
            "parameter {} is not of type 'Node'.",
            index.saturating_add(1)
        ));
        None
    }

    pub(crate) fn dict_arg(
        &mut self,
        index: usize,
        name: &str,
    ) -> Option<Option<v8::Local<'s, v8::Object>>> {
        let value = arg(self.args, index);
        if value.is_null_or_undefined() {
            return Some(None);
        }
        if let Ok(object) = v8::Local::<v8::Object>::try_from(value) {
            return Some(Some(object));
        }
        self.throw_type_error(&format!("The provided value is not of type '{name}'."));
        None
    }

    /// The member's value (a getter may run, and throw: V8 has the
    /// exception pending then), `ToBoolean`ed.
    pub(crate) fn dict_bool(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<bool>> {
        let key = member_key(&mut self.scope, member);
        let scope = self.scope.scope();
        let value = dict.get(scope, key.into())?;
        if value.is_undefined() {
            return Some(None);
        }
        Some(Some(value.boolean_value(scope)))
    }

    pub(crate) fn dict_number(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<f64>> {
        let key = member_key(&mut self.scope, member);
        let scope = self.scope.scope();
        let value = dict.get(scope, key.into())?;
        if value.is_undefined() {
            return Some(None);
        }
        Some(Some(value.number_value(scope)?))
    }

    #[cold]
    pub(crate) fn dict_dictionary(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<v8::Local<'s, v8::Object>>> {
        let key = member_key(&mut self.scope, member);
        let scope = self.scope.scope();
        let value = dict.get(scope, key.into())?;
        if value.is_null_or_undefined() {
            return Some(None);
        }
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(value) {
            return Some(Some(obj));
        }
        self.throw_type_error("The provided value is not of type 'Object'.");
        None
    }

    #[cold]
    pub(crate) fn dict_nullable_bool(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<Option<bool>>> {
        let key = member_key(&mut self.scope, member);
        let scope = self.scope.scope();
        let value = dict.get(scope, key.into())?;
        if value.is_undefined() {
            return Some(None);
        }
        Some(Some((!value.is_null()).then(|| value.boolean_value(scope))))
    }

    pub(crate) fn dict_numbers(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<Vec<f64>>> {
        let key = member_key(&mut self.scope, member);
        let scope = self.scope.scope();
        let value = dict.get(scope, key.into())?;
        if value.is_undefined() {
            return Some(None);
        }
        // WebIDL's union: a sequence for an object that is iterable.
        if let Ok(object) = v8::Local::<v8::Object>::try_from(value) {
            let iterator = v8::Symbol::get_iterator(scope);
            if !object.get(scope, iterator.into())?.is_null_or_undefined() {
                let mut numbers = Vec::new();
                crate::observable_array::for_each_item(scope, value, |scope, item| {
                    numbers.push(item.number_value(scope)?);
                    Some(())
                })?;
                return Some(Some(numbers));
            }
        }
        Some(Some(vec![value.number_value(scope)?]))
    }

    pub(crate) fn dict_nullable_number(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<Option<f64>>> {
        let key = member_key(&mut self.scope, member);
        let scope = self.scope.scope();
        let value = dict.get(scope, key.into())?;
        if value.is_undefined() {
            return Some(None);
        }
        if value.is_null() {
            return Some(Some(None));
        }
        Some(Some(Some(value.number_value(scope)?)))
    }

    #[cold]
    pub(crate) fn dict_idb_key_path(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<Option<protocol::indexed_db::IdbKeyPath>>> {
        let key = member_key(&mut self.scope, member);
        let scope = self.scope.scope();
        let value = dict.get(scope, key.into())?;
        if value.is_undefined() {
            return Some(None);
        }
        Some(Some(crate::indexed_db::read_idb_key_path(scope, value)?))
    }

    /// Cold: only a constructor's dictionary reads one (`KeyboardEvent`'s),
    /// and placed among the hot calls it made `appendChild` and
    /// `dispatchEvent` a third slower (the same instructions).
    #[cold]
    pub(crate) fn dict_string(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<String>> {
        let key = member_key(&mut self.scope, member);
        let scope = self.scope.scope();
        let value = dict.get(scope, key.into())?;
        if value.is_undefined() {
            return Some(None);
        }
        let string = value.to_string(scope)?;
        Some(Some(string.to_rust_string_lossy(scope)))
    }

    /// Cold, as `dict_string`: only `InputEvent`'s constructor reads one.
    #[cold]
    pub(crate) fn dict_nullable_string(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<String>> {
        let key = member_key(&mut self.scope, member);
        let scope = self.scope.scope();
        let value = dict.get(scope, key.into())?;
        if value.is_null_or_undefined() {
            return Some(None);
        }
        let string = value.to_string(scope)?;
        Some(Some(string.to_rust_string_lossy(scope)))
    }

    pub(crate) fn dict_serialized(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<dom::StoredSerializedValue>> {
        let key = member_key(&mut self.scope, member);
        let scope = self.scope.scope();
        let value = dict.get(scope, key.into())?;
        if value.is_undefined() {
            return Some(None);
        }
        crate::serialize::serialize_for_storage(scope, value).map(Some)
    }

    pub(crate) fn dict_string_or_number(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<dom_api::typed::StringOrNumber>> {
        let key = member_key(&mut self.scope, member);
        let scope = self.scope.scope();
        let value = dict.get(scope, key.into())?;
        if value.is_undefined() {
            return Some(None);
        }
        if value.is_number() {
            return Some(Some(dom_api::typed::StringOrNumber::Number(
                value.number_value(scope)?,
            )));
        }
        let string = value.to_string(scope)?.to_rust_string_lossy(scope);
        Some(Some(dom_api::typed::StringOrNumber::String(string)))
    }

    pub(crate) fn dict_any(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<AnyArg<v8::Local<'s, v8::Value>>>> {
        let key = member_key(&mut self.scope, member);
        let scope = self.scope.scope();
        let value = dict.get(scope, key.into())?;
        if value.is_undefined() {
            return Some(None);
        }
        Some(Some(AnyArg(value)))
    }

    pub(crate) fn any_arg(&mut self, index: usize) -> AnyArg<v8::Local<'s, v8::Value>> {
        let mut value = arg(self.args, index);
        if value.is_undefined() {
            value = v8::null(self.scope.scope()).into();
        }
        AnyArg(value)
    }

    pub(crate) fn target_arg(
        &mut self,
        index: usize,
        interface: &str,
    ) -> Option<Option<v8::Local<'s, v8::Object>>> {
        let value = arg(self.args, index);
        if value.is_null_or_undefined() {
            return Some(None);
        }
        let scope = self.scope.scope();
        if bindings::is_wrapper::<Node>(scope, value)
            || bindings::is_wrapper::<Window>(scope, value)
            || bindings::is_wrapper::<EventTargetImpl>(scope, value)
        {
            return v8::Local::<v8::Object>::try_from(value).ok().map(Some);
        }
        self.throw_type_error(&format!(
            "parameter {} is not of type '{interface}'.",
            index.saturating_add(1)
        ));
        None
    }

    /// An array's elements, each `ToString`ed (WebIDL's `sequence`
    /// conversion of an array; another iterable is a `TypeError` here).
    pub(crate) fn dict_strings(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<Vec<String>>> {
        let key = member_key(&mut self.scope, member);
        let scope = self.scope.scope();
        let value = dict.get(scope, key.into())?;
        if value.is_undefined() {
            return Some(None);
        }
        let Ok(array) = v8::Local::<v8::Array>::try_from(value) else {
            self.throw_type_error(&format!(
                "The provided value for '{member}' is not a sequence."
            ));
            return None;
        };
        let mut strings = Vec::new();
        for index in 0..array.length() {
            let element = array.get_index(self.scope.scope(), index)?;
            strings.push(
                element
                    .to_string(self.scope.scope())?
                    .to_rust_string_lossy(self.scope.scope()),
            );
        }
        Some(Some(strings))
    }

    pub(crate) fn uint8_clamped_arg(
        &mut self,
        index: usize,
    ) -> Option<Uint8ClampedArg<v8::Local<'s, v8::Value>>> {
        let value = arg(self.args, index);
        let Ok(array) = v8::Local::<v8::Uint8ClampedArray>::try_from(value) else {
            self.throw_type_error(&format!(
                "parameter {} is not of type 'Uint8ClampedArray'.",
                index.saturating_add(1)
            ));
            return None;
        };
        check_view(
            self.scope.scope(),
            &array,
            dom_api::typed::BufferFlags::DEFAULT,
            "Uint8ClampedArray",
        )?;
        Some(Uint8ClampedArg {
            array: value,
            len: array.byte_length(),
        })
    }

    pub(crate) fn uint8_array_arg(
        &mut self,
        index: usize,
        flags: dom_api::typed::BufferFlags,
    ) -> Option<usize> {
        let value = arg(self.args, index);
        if !value.is_uint8_array() {
            self.throw_type_error(&format!(
                "parameter {} is not of type 'Uint8Array'.",
                index.saturating_add(1)
            ));
            return None;
        }
        let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(value) else {
            self.throw_type_error(&format!(
                "parameter {} is not of type 'Uint8Array'.",
                index.saturating_add(1)
            ));
            return None;
        };
        check_view(self.scope.scope(), &view, flags, "Uint8Array")?;
        Some(view.byte_length())
    }

    pub(crate) fn dom_matrix_init_arg(
        &mut self,
        index: usize,
    ) -> Option<dom_api::typed::DomMatrixInitValue> {
        use dom_api::typed::DomMatrixInitValue;

        let value = arg(self.args, index);
        if value.is_undefined() {
            return Some(DomMatrixInitValue::Default);
        }
        let scope = self.scope.scope();
        if let Ok(object) = v8::Local::<v8::Object>::try_from(value) {
            let symbol = v8::Symbol::get_iterator(scope);
            let method = object.get(scope, symbol.into())?;
            if !method.is_null_or_undefined() {
                let Ok(method) = v8::Local::<v8::Function>::try_from(method) else {
                    crate::throw_type_error(
                        scope,
                        "The provided value cannot be converted to a sequence.",
                    );
                    return None;
                };
                let iterator = method.call(scope, object.into(), &[])?;
                let Ok(iterator) = v8::Local::<v8::Object>::try_from(iterator) else {
                    crate::throw_type_error(scope, "The iterator is not an object.");
                    return None;
                };
                let next_key = templates::string(scope, "next");
                let next = iterator.get(scope, next_key.into())?;
                let Ok(next) = v8::Local::<v8::Function>::try_from(next) else {
                    crate::throw_type_error(scope, "The iterator's next is not a function.");
                    return None;
                };
                let done_key = templates::string(scope, "done");
                let value_key = templates::string(scope, "value");
                let mut numbers = Vec::new();
                loop {
                    let result = next.call(scope, iterator.into(), &[])?;
                    let Ok(result) = v8::Local::<v8::Object>::try_from(result) else {
                        crate::throw_type_error(scope, "Iterator result is not an object.");
                        return None;
                    };
                    if result.get(scope, done_key.into())?.boolean_value(scope) {
                        break;
                    }
                    let item = result.get(scope, value_key.into())?;
                    numbers.push(item.number_value(scope)?);
                }
                return Some(DomMatrixInitValue::Sequence(numbers));
            }
        }
        let string = value.to_string(scope)?;
        let global = scope.get_current_context().global(scope);
        if !bindings::is_wrapper::<dom::Window>(scope, global.into()) {
            crate::throw_type_error(
                scope,
                "Failed to construct 'DOMMatrix': String argument is not supported in workers.",
            );
            return None;
        }
        Some(DomMatrixInitValue::String(
            string.to_rust_string_lossy(scope),
        ))
    }

    pub(crate) fn float32_array_arg(&mut self, index: usize) -> Option<Vec<f64>> {
        let value = arg(self.args, index);
        if !value.is_float32_array() {
            self.throw_type_error(&format!(
                "parameter {} is not of type 'Float32Array'.",
                index.saturating_add(1)
            ));
            return None;
        }
        let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(value) else {
            self.throw_type_error(&format!(
                "parameter {} is not of type 'Float32Array'.",
                index.saturating_add(1)
            ));
            return None;
        };
        check_view(
            self.scope.scope(),
            &view,
            dom_api::typed::BufferFlags::DEFAULT,
            "Float32Array",
        )?;
        let byte_len = view.byte_length();
        if byte_len != 24 && byte_len != 64 {
            self.throw_type_error(&format!(
                "Failed to execute 'fromFloat32Array': The Float32Array must contain 6 or 16 elements (got {}).",
                byte_len.checked_div(4).unwrap_or(0)
            ));
            return None;
        }
        let mut bytes = vec![0u8; byte_len];
        view.copy_contents(&mut bytes);
        Some(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| f64::from(f32::from_ne_bytes(*c)))
                .collect(),
        )
    }

    pub(crate) fn float64_array_arg(&mut self, index: usize) -> Option<Vec<f64>> {
        let value = arg(self.args, index);
        if !value.is_float64_array() {
            self.throw_type_error(&format!(
                "parameter {} is not of type 'Float64Array'.",
                index.saturating_add(1)
            ));
            return None;
        }
        let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(value) else {
            self.throw_type_error(&format!(
                "parameter {} is not of type 'Float64Array'.",
                index.saturating_add(1)
            ));
            return None;
        };
        check_view(
            self.scope.scope(),
            &view,
            dom_api::typed::BufferFlags::DEFAULT,
            "Float64Array",
        )?;
        let byte_len = view.byte_length();
        if byte_len != 48 && byte_len != 128 {
            self.throw_type_error(&format!(
                "Failed to execute 'fromFloat64Array': The Float64Array must contain 6 or 16 elements (got {}).",
                byte_len.checked_div(8).unwrap_or(0)
            ));
            return None;
        }
        let mut bytes = vec![0u8; byte_len];
        view.copy_contents(&mut bytes);
        Some(
            bytes
                .as_chunks::<8>()
                .0
                .iter()
                .map(|c| f64::from_ne_bytes(*c))
                .collect(),
        )
    }

    pub(crate) fn array_view_arg(&mut self, index: usize) -> Option<dom_api::typed::ArrayViewArg> {
        let value = arg(self.args, index);
        let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(value) else {
            self.throw_type_error(&format!(
                "parameter {} is not of type 'ArrayBufferView'.",
                index.saturating_add(1)
            ));
            return None;
        };
        check_view(
            self.scope.scope(),
            &view,
            dom_api::typed::BufferFlags::DEFAULT,
            "ArrayBufferView",
        )?;
        let integer = [
            ("Int8Array", value.is_int8_array()),
            ("Uint8Array", value.is_uint8_array()),
            ("Uint8ClampedArray", value.is_uint8_clamped_array()),
            ("Int16Array", value.is_int16_array()),
            ("Uint16Array", value.is_uint16_array()),
            ("Int32Array", value.is_int32_array()),
            ("Uint32Array", value.is_uint32_array()),
            ("BigInt64Array", value.is_big_int64_array()),
            ("BigUint64Array", value.is_big_uint64_array()),
        ];
        let other = [
            ("Float32Array", value.is_float32_array()),
            ("Float64Array", value.is_float64_array()),
            ("DataView", value.is_data_view()),
        ];
        let (name, integer) = match integer.iter().find(|(_, is)| *is) {
            Some((name, _)) => (*name, true),
            // A `Float16Array`'s too.
            None => (
                other
                    .iter()
                    .find(|(_, is)| *is)
                    .map_or("Float16Array", |(name, _)| *name),
                false,
            ),
        };
        let byte_length = view.byte_length();
        Some(dom_api::typed::ArrayViewArg {
            name,
            integer,
            byte_length,
        })
    }

    pub(crate) fn array_buffer_arg(
        &mut self,
        index: usize,
        flags: dom_api::typed::BufferFlags,
    ) -> Option<Vec<u8>> {
        let value = arg(self.args, index);
        copy_array_buffer_arg(self.scope.scope(), value, flags, index)
    }

    pub(crate) fn array_buffer_view_bytes_arg(
        &mut self,
        index: usize,
        flags: dom_api::typed::BufferFlags,
    ) -> Option<Vec<u8>> {
        let value = arg(self.args, index);
        copy_array_buffer_view_arg(self.scope.scope(), value, flags, index)
    }

    pub(crate) fn buffer_source_arg(
        &mut self,
        index: usize,
        flags: dom_api::typed::BufferFlags,
    ) -> Option<v8::Local<'s, v8::Value>> {
        let value = arg(self.args, index);
        validate_buffer_source_arg(self.scope.scope(), value, flags, index)
    }

    pub(crate) fn number_list_arg<T: ListNumber>(
        &mut self,
        index: usize,
    ) -> Option<NumberListTaken<v8::Local<'s, v8::Value>, T>> {
        let scope = self.scope.scope();
        let value = arg(self.args, index);
        let (is_array, name) = match T::ARRAY {
            ListArray::Float32 => (value.is_float32_array(), "Float32Array"),
            ListArray::Int32 => (value.is_int32_array(), "Int32Array"),
            ListArray::Uint32 => (value.is_uint32_array(), "Uint32Array"),
        };
        if is_array && let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(value) {
            let flags = dom_api::typed::BufferFlags::new(true, false);
            check_view(scope, &view, flags, name)?;
            return Some(NumberListTaken::Array(value));
        }
        let mut numbers = dom_api::typed::NumberVec::new();
        crate::observable_array::for_each_item(scope, value, |scope, item| {
            numbers.push(T::of_number(item.number_value(scope)?));
            Some(())
        })?;
        Some(NumberListTaken::Sequence(numbers))
    }

    pub(crate) fn view_arg(
        &mut self,
        index: usize,
    ) -> Option<dom_api::typed::ViewTaken<v8::Local<'s, v8::Value>>> {
        use dom_api::typed::ArrayKind;

        let array = arg(self.args, index);
        let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(array) else {
            self.throw_type_error(&format!(
                "parameter {} is not of type 'ArrayBufferView'.",
                index.saturating_add(1)
            ));
            return None;
        };
        let flags = dom_api::typed::BufferFlags::new(true, false);
        check_view(self.scope.scope(), &view, flags, "ArrayBufferView")?;
        let kind = if array.is_int8_array() {
            ArrayKind::Int8
        } else if array.is_uint8_array() {
            ArrayKind::Uint8
        } else if array.is_uint8_clamped_array() {
            ArrayKind::Uint8Clamped
        } else if array.is_int16_array() {
            ArrayKind::Int16
        } else if array.is_uint16_array() {
            ArrayKind::Uint16
        } else if array.is_int32_array() {
            ArrayKind::Int32
        } else if array.is_uint32_array() {
            ArrayKind::Uint32
        } else if array.is_float32_array() {
            ArrayKind::Float32
        } else {
            ArrayKind::Other
        };
        let length = v8::Local::<v8::TypedArray>::try_from(array).map(|array| array.length());
        let element = length
            .ok()
            .and_then(|len| view.byte_length().checked_div(len));
        Some(dom_api::typed::ViewTaken {
            view: array,
            kind,
            // Of one that is empty no part is there, however large an element is.
            element: element.unwrap_or(1),
        })
    }

    pub(crate) fn font_face_source_arg(
        &mut self,
        index: usize,
    ) -> Option<dom_api::typed::FontFaceSourceTaken<v8::Local<'s, v8::Value>>> {
        let scope = self.scope.scope();
        let value = arg(self.args, index);
        if value.is_array_buffer() || value.is_shared_array_buffer() || value.is_array_buffer_view()
        {
            let checked = validate_buffer_source_arg(
                scope,
                value,
                dom_api::typed::BufferFlags::new(false, false),
                index,
            )?;
            return Some(dom_api::typed::FontFaceSourceTaken::Buffer(checked));
        }
        let text = value.to_string(scope)?;
        Some(dom_api::typed::FontFaceSourceTaken::Text(
            text.to_rust_string_lossy(scope),
        ))
    }

    pub(crate) fn clone_arg(
        &mut self,
        index: usize,
    ) -> Option<(dom::SerializedMessage, Vec<v8::Local<'s, v8::Object>>)> {
        let value = arg(self.args, index);
        let options = arg(self.args, index.saturating_add(1));
        crate::serialize::serialize_message(
            &mut self.scope,
            value,
            options,
            crate::serialize::TransferForm::Options,
            None,
        )
    }

    pub(crate) fn string_pairs_arg(&mut self, index: usize) -> Option<dom_api::StringPairsArg> {
        let value = arg(self.args, index);
        string_pairs(self.scope.scope(), value, false)
    }

    pub(crate) fn byte_string_pairs_arg(
        &mut self,
        index: usize,
    ) -> Option<dom_api::StringPairsArg> {
        let value = arg(self.args, index);
        if !value.is_object() {
            self.throw_type_error(
                "The provided value is not of type '(record<ByteString, ByteString> or sequence<sequence<ByteString>>)'.",
            );
            return None;
        }
        string_pairs(self.scope.scope(), value, true)
    }

    /// The value, or a new `AbortError` of the current realm for
    /// undefined (Blink's `AbortController::abort` makes it then).
    pub(crate) fn abort_reason_arg(
        &mut self,
        index: usize,
    ) -> Option<AnyArg<v8::Local<'s, v8::Value>>> {
        let mut value = arg(self.args, index);
        if value.is_undefined() {
            value = exception::new_dom_exception(
                &mut self.scope,
                "AbortError",
                "signal is aborted without reason",
            )?
            .into();
        }
        Some(AnyArg(value))
    }

    pub(crate) fn objects_arg<T: elise::HeapType>(
        &mut self,
        index: usize,
        interface: &str,
    ) -> Option<Vec<v8::Local<'s, v8::Object>>> {
        let value = arg(self.args, index);
        let values = crate::observable_array::sequence(self.scope.scope(), value)?;
        let mut objects = Vec::with_capacity(values.len());
        for value in values {
            match v8::Local::<v8::Object>::try_from(value) {
                Ok(object) if bindings::is_wrapper::<T>(self.scope.scope(), value) => {
                    objects.push(object)
                }
                _ => {
                    self.throw_type_error(&format!(
                        "parameter {}: Failed to convert value to '{interface}'.",
                        index.saturating_add(1)
                    ));
                    return None;
                }
            }
        }
        Some(objects)
    }

    /// The member's value as a `sequence<T>` iterable (`PointerEventInit`'s
    /// `coalescedEvents` and `predictedEvents`).
    pub(crate) fn dict_objects<T: elise::HeapType>(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
        interface: &str,
    ) -> Option<Option<Vec<v8::Local<'s, v8::Object>>>> {
        let value = self.dict_value(dict, member)?;
        if value.is_undefined() {
            return Some(None);
        }
        let values = crate::observable_array::sequence(self.scope.scope(), value)?;
        let mut objects = Vec::with_capacity(values.len());
        for value in values {
            match v8::Local::<v8::Object>::try_from(value) {
                Ok(object) if bindings::is_wrapper::<T>(self.scope.scope(), value) => {
                    objects.push(object);
                }
                _ => {
                    self.throw_type_error(&format!(
                        "Failed to read the '{member}' property: Failed to convert value to '{interface}'."
                    ));
                    return None;
                }
            }
        }
        Some(Some(objects))
    }

    /// The member's value itself (`addEventListener`'s `signal`).
    pub(crate) fn dict_object<T: elise::HeapType>(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
        interface: &str,
    ) -> Option<Option<v8::Local<'s, v8::Object>>> {
        let key = member_key(&mut self.scope, member);
        let scope = self.scope.scope();
        let value = dict.get(scope, key.into())?;
        if value.is_undefined() {
            return Some(None);
        }
        if !bindings::is_wrapper::<T>(self.scope.scope(), value) {
            self.throw_type_error(&format!(
                "Failed to read the '{member}' property: Failed to convert value to '{interface}'."
            ));
            return None;
        }
        Some(v8::Local::<v8::Object>::try_from(value).ok())
    }

    pub(crate) fn dict_nullable_object<T: elise::HeapType>(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
        interface: &str,
    ) -> Option<Option<v8::Local<'s, v8::Object>>> {
        let value = self.dict_value(dict, member)?;
        if value.is_null_or_undefined() {
            return Some(None);
        }
        if !bindings::is_wrapper::<T>(self.scope.scope(), value) {
            self.throw_type_error(&format!(
                "Failed to read the '{member}' property: Failed to convert value to '{interface}'."
            ));
            return None;
        }
        Some(v8::Local::<v8::Object>::try_from(value).ok())
    }

    pub(crate) fn dict_nullable_target(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<v8::Local<'s, v8::Object>>> {
        let value = self.dict_value(dict, member)?;
        if value.is_null_or_undefined() {
            return Some(None);
        }
        let scope = self.scope.scope();
        if !(bindings::is_wrapper::<Node>(scope, value)
            || bindings::is_wrapper::<Window>(scope, value)
            || bindings::is_wrapper::<EventTargetImpl>(scope, value))
        {
            self.throw_type_error(&format!(
                "Failed to read the '{member}' property: Failed to convert value to 'EventTarget'."
            ));
            return None;
        }
        Some(v8::Local::<v8::Object>::try_from(value).ok())
    }

    pub(crate) fn body_arg(
        &mut self,
        index: usize,
    ) -> Option<Option<dom_api::typed::BodyArg<v8::Local<'s, v8::Object>>>> {
        let value = arg(self.args, index);
        if value.is_null_or_undefined() {
            return Some(None);
        }
        self.body_of(value, true).map(Some)
    }

    pub(crate) fn xhr_body_arg(
        &mut self,
        index: usize,
    ) -> Option<Option<dom_api::typed::XhrBodyArg<v8::Local<'s, v8::Object>>>> {
        let value = arg(self.args, index);
        if value.is_null_or_undefined() {
            return Some(None);
        }
        // WebIDL `BufferSource` rejects `SharedArrayBuffer` (views backed by
        // one are rejected inside `try_copy_buffer_source`, while a bare
        // `SharedArrayBuffer` would otherwise fall through to `USVString`).
        if value.is_shared_array_buffer() {
            self.throw_type_error(
                "Failed to execute 'send' on 'XMLHttpRequest': The provided ArrayBuffer value must not be shared.",
            );
            return None;
        }
        if bindings::is_wrapper::<Node>(self.scope.scope(), value)
            && let Ok(object) = v8::Local::<v8::Object>::try_from(value)
        {
            let is_document = {
                let (state, mut no_gc) = self.scope.state();
                state.dom.read(|cx| {
                    no_gc
                        .unwrap::<Node>(cx.gc, object)
                        .is_some_and(|node| cx.kind(node) == dom::NodeKind::Document)
                })
            };
            if is_document {
                return Some(Some(dom_api::typed::XhrBodyArg::Document(object)));
            }
        }
        self.body_of(value, false)
            .map(dom_api::typed::XhrBodyArg::Body)
            .map(Some)
    }

    pub(crate) fn websocket_protocols_arg(&mut self, index: usize) -> Option<Vec<String>> {
        let value = arg(self.args, index);
        if value.is_undefined() {
            return Some(Vec::new());
        }
        let scope = self.scope.scope();
        if let Ok(object) = v8::Local::<v8::Object>::try_from(value)
            && value.is_object()
        {
            let iter_sym = v8::Symbol::get_iterator(scope);
            let method = object.get(scope, iter_sym.into())?;
            if !method.is_null_or_undefined() {
                return crate::crypto::read_string_sequence_with_method(
                    scope,
                    object,
                    method,
                    "sequence<DOMString>",
                );
            }
        }
        let string = value.to_string(scope)?;
        Some(vec![string.to_rust_string_lossy(scope)])
    }

    pub(crate) fn websocket_send_arg(
        &mut self,
        index: usize,
    ) -> Option<dom_api::typed::WebSocketSendArg<v8::Local<'s, v8::Object>>> {
        use dom_api::typed::WebSocketSendArg;
        let value = arg(self.args, index);
        if value.is_shared_array_buffer() {
            self.throw_type_error(
                "Failed to execute 'send' on 'WebSocket': The provided ArrayBuffer value must not be shared.",
            );
            return None;
        }
        let scope = self.scope.scope();
        if bindings::is_wrapper::<dom::Blob>(scope, value) {
            return v8::Local::<v8::Object>::try_from(value)
                .ok()
                .map(WebSocketSendArg::Blob);
        }
        if let Some(bytes) =
            try_copy_buffer_source(scope, value, dom_api::typed::BufferFlags::DEFAULT)?
        {
            return Some(WebSocketSendArg::Binary(bytes));
        }
        let string = value.to_string(scope)?;
        Some(WebSocketSendArg::Text(string.to_rust_string_lossy(scope)))
    }

    pub(crate) fn dict_body(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<dom_api::typed::BodyMember<v8::Local<'s, v8::Object>>>> {
        let value = self.dict_value(dict, member)?;
        if value.is_undefined() {
            return Some(None);
        }
        if value.is_null() {
            return Some(Some(dom_api::typed::BodyMember::Null));
        }
        Some(Some(dom_api::typed::BodyMember::Body(
            self.body_of(value, true)?,
        )))
    }

    pub(crate) fn dict_headers(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<dom_api::StringPairsArg>> {
        let value = self.dict_value(dict, member)?;
        if value.is_undefined() {
            return Some(None);
        }
        if !value.is_object() {
            self.throw_type_error(&format!(
                "Failed to read the '{member}' property: The provided value is not of type '(record<ByteString, ByteString> or sequence<sequence<ByteString>>)'."
            ));
            return None;
        }
        string_pairs(self.scope.scope(), value, true).map(Some)
    }

    pub(crate) fn dict_signal(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<dom_api::typed::SignalMember<v8::Local<'s, v8::Object>>>> {
        let value = self.dict_value(dict, member)?;
        if value.is_undefined() {
            return Some(None);
        }
        if value.is_null() {
            return Some(Some(dom_api::typed::SignalMember::Null));
        }
        if !bindings::is_wrapper::<dom::EventTargetImpl>(self.scope.scope(), value) {
            self.throw_type_error(&format!(
                "Failed to read the '{member}' property: Failed to convert value to 'AbortSignal'."
            ));
            return None;
        }
        Some(
            v8::Local::<v8::Object>::try_from(value)
                .ok()
                .map(dom_api::typed::SignalMember::Signal),
        )
    }

    pub(crate) fn dict_is_null(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<bool>> {
        let value = self.dict_value(dict, member)?;
        Some((!value.is_undefined()).then(|| value.is_null()))
    }

    pub(crate) fn json_arg(&mut self, index: usize) -> Option<String> {
        let value = arg(self.args, index);
        let scope = self.scope.scope();
        let json = v8::json::stringify(scope, value)?.to_rust_string_lossy(scope);
        // What `JSON.stringify` gives undefined for (undefined, a
        // function, a symbol), V8's API gives as this, which no JSON text
        // is.
        if json == "undefined" {
            self.throw_type_error("The data is not JSON serializable");
            return None;
        }
        Some(json)
    }

    /// WebIDL's sequence conversion, each item as a `BlobPart` union is:
    /// a blob's wrapper, else a buffer or a view of one (its bytes copied
    /// now, as File API's "process blob parts" takes them), else a string.
    pub(crate) fn blob_parts_arg(
        &mut self,
        index: usize,
    ) -> Option<Option<Vec<BlobPartArg<v8::Local<'s, v8::Object>>>>> {
        let value = arg(self.args, index);
        if value.is_undefined() {
            return Some(None);
        }
        let mut parts = Vec::new();
        crate::observable_array::for_each_item(self.scope.scope(), value, |scope, value| {
            let part = if bindings::is_wrapper::<dom::Blob>(scope, value) {
                BlobPartArg::Blob(v8::Local::<v8::Object>::try_from(value).ok()?)
            } else if let Some(bytes) =
                try_copy_buffer_source(scope, value, dom_api::typed::BufferFlags::DEFAULT)?
            {
                BlobPartArg::Bytes(bytes)
            } else {
                BlobPartArg::String(value.to_string(scope)?.to_rust_string_lossy(scope))
            };
            parts.push(part);
            Some(())
        })?;
        Some(Some(parts))
    }

    pub(crate) fn message_arg(
        &mut self,
        index: usize,
        transfer: dom_api::TransferArg,
        from_port: bool,
    ) -> Option<(dom::SerializedMessage, Vec<v8::Local<'s, v8::Object>>)> {
        let value = arg(self.args, index);
        let (at, form) = match transfer {
            dom_api::TransferArg::Sequence(at) => (at, crate::serialize::TransferForm::Sequence),
            dom_api::TransferArg::Options(at) => (at, crate::serialize::TransferForm::Options),
            dom_api::TransferArg::SequenceOrOptions(at) => {
                (at, crate::serialize::TransferForm::SequenceOrOptions)
            }
        };
        let transfer = arg(self.args, at);
        let source = from_port.then(|| self.args.this());
        crate::serialize::serialize_message(&mut self.scope, value, transfer, form, source)
    }

    pub(crate) fn broadcast_message_arg(
        &mut self,
        index: usize,
    ) -> Option<std::sync::Arc<dom::BroadcastMessageData>> {
        let this = self.args.this();
        // HTML §9.5 `postMessage`: step 1 checks messaging eligibility before
        // step 2 (`closed` -> `InvalidStateError`) and step 3
        // (`StructuredSerialize`).
        enum PreCheck {
            ActiveOpen,
            Inactive,
            Closed,
        }
        let pre = {
            let (state, mut no_gc) = self.scope.state();
            state.dom.read(|cx| {
                let Some(bc) = no_gc
                    .unwrap::<dom::EventTargetImpl>(cx.gc, this)
                    .filter(|&target| cx.is_broadcast_channel(target))
                else {
                    return PreCheck::ActiveOpen;
                };
                let active = cx
                    .broadcast_channel_context(bc)
                    .is_some_and(|context| cx.context_active_for_broadcast_channel(context));
                if !active {
                    return PreCheck::Inactive;
                }
                if cx.broadcast_channel_closed(bc) {
                    PreCheck::Closed
                } else {
                    PreCheck::ActiveOpen
                }
            })
        };
        match pre {
            PreCheck::Inactive => {
                // Skip `StructuredSerialize` on an ineligible channel;
                // `dom_api::broadcast_channel::post_message` drops silently
                // after seeing the same inactive context.
                return Some(std::sync::Arc::new(
                    dom::BroadcastMessageData::message_error(),
                ));
            }
            PreCheck::Closed => {
                crate::exception::throw_dom_exception(
                    &mut self.scope,
                    "InvalidStateError",
                    "Failed to execute 'postMessage' on 'BroadcastChannel': Channel is closed",
                );
                return None;
            }
            PreCheck::ActiveOpen => {}
        }
        let value = arg(self.args, index);
        crate::serialize::serialize_broadcast_message(&mut self.scope, value)
            .map(std::sync::Arc::new)
    }

    pub(crate) fn serialized_state_arg(
        &mut self,
        index: usize,
    ) -> Option<dom::StoredSerializedValue> {
        let value = arg(self.args, index);
        crate::serialize::serialize_for_storage(self.scope.scope(), value)
    }

    pub(crate) fn animation_options_arg(
        &mut self,
        index: usize,
    ) -> Option<dom_api::typed::AnimationOptions> {
        let value = arg(self.args, index);
        crate::keyframes::read_options(self.scope.scope(), value, true)
    }

    pub(crate) fn effect_options_arg(
        &mut self,
        index: usize,
    ) -> Option<dom_api::typed::AnimationOptions> {
        let value = arg(self.args, index);
        crate::keyframes::read_options(self.scope.scope(), value, false)
    }

    pub(crate) fn optional_timing_arg(
        &mut self,
        index: usize,
    ) -> Option<animation::OptionalTiming> {
        let value = arg(self.args, index);
        crate::keyframes::read_optional_timing(self.scope.scope(), value)
    }

    pub(crate) fn timeline_arg(&mut self, index: usize) -> Option<bool> {
        let value = arg(self.args, index);
        crate::keyframes::read_timeline(self.scope.scope(), value)
    }

    pub(crate) fn keyframes_arg(
        &mut self,
        index: usize,
    ) -> Option<Option<animation::ScriptKeyframes>> {
        let value = arg(self.args, index);
        if value.is_null_or_undefined() {
            return Some(None);
        }
        Some(Some(crate::keyframes::read(self.scope.scope(), value)?))
    }

    pub(crate) fn round_rect_radii_arg(&mut self, index: usize) -> Option<Vec<Radius>> {
        let value = arg(self.args, index);
        if value.is_undefined() {
            return Some(vec![Radius::Both(0.0)]);
        }
        let scope = self.scope.scope();
        if let Ok(object) = v8::Local::<v8::Object>::try_from(value) {
            let symbol = v8::Symbol::get_iterator(scope);
            if !object.get(scope, symbol.into())?.is_undefined() {
                let mut radii = Vec::new();
                crate::observable_array::for_each_item(scope, value, |scope, item| {
                    radii.push(radius(scope, item)?);
                    Some(())
                })?;
                return Some(radii);
            }
        }
        Some(vec![radius(scope, value)?])
    }

    pub(crate) fn number_if(&mut self, index: usize) -> Option<f64> {
        let value = arg(self.args, index);
        value
            .is_number()
            .then(|| value.number_value(self.scope.scope()))
            .flatten()
    }

    pub(crate) fn doubles_arg(&mut self, index: usize) -> Option<Vec<f64>> {
        let value = arg(self.args, index);
        let values = crate::observable_array::sequence(self.scope.scope(), value)?;
        values
            .into_iter()
            .map(|value| value.number_value(self.scope.scope()))
            .collect()
    }

    pub(crate) fn bool_arg(&mut self, index: usize) -> bool {
        arg(self.args, index).boolean_value(self.scope.scope())
    }

    pub(crate) fn i32_arg(&mut self, index: usize) -> Option<i32> {
        arg(self.args, index).int32_value(self.scope.scope())
    }

    pub(crate) fn u32_arg(&mut self, index: usize) -> Option<u32> {
        to_uint32(self.scope.scope(), arg(self.args, index))
    }

    pub(crate) fn f64_arg(&mut self, index: usize, finite: bool) -> Option<f64> {
        let value = arg(self.args, index).number_value(self.scope.scope())?;
        if finite && !value.is_finite() {
            self.throw_type_error("The provided double value is non-finite.");
            return None;
        }
        Some(value)
    }

    /// A new array, made before the operation (the engine's heap isn't
    /// touched in one).
    pub(crate) fn rest_arg(&mut self, index: usize) -> Option<v8::Local<'s, v8::Array>> {
        let len = usize::try_from(self.args.length()).unwrap_or(0);
        if len <= index {
            return None;
        }
        let values: Vec<_> = (index..len).map(|index| arg(self.args, index)).collect();
        Some(v8::Array::new_with_elements(self.scope.scope(), &values))
    }

    pub(crate) fn object_arg<T: elise::HeapType>(
        &mut self,
        index: usize,
        interface: &str,
    ) -> Option<Option<v8::Local<'s, v8::Object>>> {
        let value = arg(self.args, index);
        if value.is_null_or_undefined() {
            return Some(None);
        }
        if bindings::is_wrapper::<T>(self.scope.scope(), value) {
            return v8::Local::<v8::Object>::try_from(value).ok().map(Some);
        }
        self.throw_type_error(&format!(
            "parameter {} is not of type '{interface}'.",
            index.saturating_add(1)
        ));
        None
    }

    pub(crate) fn construct(&mut self, interface: usize, required: usize) -> bool {
        let name = dom_api::INTERFACES[interface].name;
        if self.args.new_target().is_undefined() {
            self.throw_type_error(&format!(
                "Failed to construct '{name}': Please use the 'new' operator, this DOM object constructor cannot be called as a function."
            ));
            return false;
        }
        // `[HTMLConstructor]`: `new.target` is `HTMLElement` itself (its
        // own constructor, or one defined with it), as Blink compares it
        // with its realm's interface object.
        if interface == const { dom_api::declare::interface_index("HTMLElement") }
            && self.is_own_constructor(interface)
        {
            self.throw_type_error("Illegal constructor");
            return false;
        }
        let given = usize::try_from(self.args.length()).unwrap_or(0);
        if given >= required {
            return true;
        }
        self.throw_type_error(&format!(
            "Failed to construct '{name}': {required} argument{} required, but only {given} present.",
            if required == 1 { "" } else { "s" }
        ));
        false
    }

    /// The current context's global, whose window (if it is one of the new
    /// DOM's: its global proxy wraps it) the operation reads.
    pub(crate) fn get_html_options(
        &mut self,
        index: usize,
    ) -> Option<(bool, Vec<v8::Local<'s, v8::Object>>)> {
        let value = arg(self.args, index);
        if value.is_null_or_undefined() {
            return Some((false, Vec::new()));
        }
        let Ok(dict) = v8::Local::<v8::Object>::try_from(value) else {
            self.throw_type_error(
                "Failed to execute 'getHTML': The provided value is not of type 'GetHTMLOptions'.",
            );
            return None;
        };
        let scope = self.scope.scope();
        let key = templates::string(scope, "serializableShadowRoots");
        let serializable = dict.get(scope, key.into())?.boolean_value(scope);
        let key = templates::string(scope, "shadowRoots");
        let listed = dict.get(scope, key.into())?;
        if listed.is_undefined() {
            return Some((serializable, Vec::new()));
        }
        let mut nodes = Vec::new();
        for item in crate::observable_array::sequence(scope, listed)? {
            match v8::Local::<v8::Object>::try_from(item) {
                Ok(object) if bindings::is_wrapper::<Node>(scope, item) => nodes.push(object),
                _ => {
                    self.throw_type_error("Failed to execute 'getHTML': Failed to read the 'shadowRoots' property from 'GetHTMLOptions': Failed to convert value to 'ShadowRoot'.");
                    return None;
                }
            }
        }
        Some((serializable, nodes))
    }

    pub(crate) fn intersection_observer_init(
        &mut self,
        index: usize,
    ) -> Option<(
        dom_api::typed::IntersectionInit,
        Option<v8::Local<'s, v8::Object>>,
    )> {
        const NAME: &str = "Failed to construct 'IntersectionObserver'";
        let mut init = dom_api::typed::IntersectionInit::default();
        let mut root_node = None;
        let value = arg(self.args, index);
        if value.is_null_or_undefined() {
            return Some((init, None));
        }
        let Ok(dict) = v8::Local::<v8::Object>::try_from(value) else {
            self.throw_type_error(&format!(
                "{NAME}: The provided value is not of type 'IntersectionObserverInit'."
            ));
            return None;
        };
        // The members in the order WebIDL reads them: by name.
        let scope = self.scope.scope();
        let member = |scope: &mut v8::PinScope<'s, '_>, name: &str| {
            let key = templates::string(scope, name);
            dict.get(scope, key.into())
        };
        let number = |scope: &mut v8::PinScope<'s, '_>, value: v8::Local<'s, v8::Value>| {
            value.number_value(scope)
        };
        let delay = member(scope, "delay")?;
        if !delay.is_undefined() {
            init.delay = number(scope, delay)?;
            if !init.delay.is_finite() {
                self.throw_type_error(&format!(
                    "{NAME}: Failed to read the 'delay' property from 'IntersectionObserverInit': The provided double value is non-finite."
                ));
                return None;
            }
        }
        let scope = self.scope.scope();
        let root = member(scope, "root")?;
        if !root.is_null_or_undefined() {
            match v8::Local::<v8::Object>::try_from(root) {
                Ok(object) if bindings::is_wrapper::<Node>(scope, root) => {
                    root_node = Some(object);
                }
                _ => {
                    self.throw_type_error(&format!(
                        "{NAME}: Failed to read the 'root' property from 'IntersectionObserverInit': The provided value is not of type '(Element or Document)'."
                    ));
                    return None;
                }
            }
        }
        for (name, out) in [
            ("rootMargin", &mut init.root_margin),
            ("scrollMargin", &mut init.scroll_margin),
        ] {
            let scope = self.scope.scope();
            let value = member(scope, name)?;
            if !value.is_undefined() {
                *out = value.to_string(scope)?.to_rust_string_lossy(scope);
            }
        }
        let scope = self.scope.scope();
        let threshold = member(scope, "threshold")?;
        if !threshold.is_undefined() {
            // `(double or sequence<double>)`: an object is the sequence.
            let values = if threshold.is_object() {
                crate::observable_array::sequence(scope, threshold)?
            } else {
                vec![threshold]
            };
            init.thresholds.clear();
            for value in values {
                let value = number(self.scope.scope(), value)?;
                if !value.is_finite() {
                    self.throw_type_error(&format!(
                        "{NAME}: Failed to read the 'threshold' property from 'IntersectionObserverInit': The provided double value is non-finite."
                    ));
                    return None;
                }
                init.thresholds.push(value);
            }
        }
        let scope = self.scope.scope();
        let track = member(scope, "trackVisibility")?;
        init.track_visibility = track.boolean_value(scope);
        Some((init, root_node))
    }

    pub(crate) fn intersection_entry_init(
        &mut self,
        index: usize,
    ) -> Option<(
        dom_api::typed::IntersectionEntryInitValues,
        v8::Local<'s, v8::Object>,
    )> {
        const NAME: &str = "Failed to construct 'IntersectionObserverEntry'";
        let mut target = None;
        const INIT: &str = "IntersectionObserverEntryInit";
        let value = arg(self.args, index);
        // A dictionary: undefined and null are an empty one, whose
        // required members are missing.
        let dict = if value.is_null_or_undefined() {
            v8::Object::new(self.scope.scope())
        } else if let Ok(dict) = v8::Local::<v8::Object>::try_from(value) {
            dict
        } else {
            self.throw_type_error(&format!(
                "{NAME}: The provided value is not of type '{INIT}'."
            ));
            return None;
        };
        // The members in the order WebIDL reads them: by name; each one
        // required.
        let mut values = Vec::with_capacity(8);
        for name in [
            "boundingClientRect",
            "intersectionRatio",
            "intersectionRect",
            "isIntersecting",
            "isVisible",
            "rootBounds",
            "target",
            "time",
        ] {
            let scope = self.scope.scope();
            let key = templates::string(scope, name);
            let value = dict.get(scope, key.into())?;
            if value.is_undefined() {
                self.throw_type_error(&format!(
                    "{NAME}: Failed to read the '{name}' property from '{INIT}': Required member is undefined."
                ));
                return None;
            }
            let converted = match name {
                "boundingClientRect" | "intersectionRect" | "rootBounds" => {
                    if name == "rootBounds" && value.is_null() {
                        Init::Rect(None)
                    } else {
                        Init::Rect(Some(self.rect_init(value, name)?))
                    }
                }
                "isIntersecting" | "isVisible" => {
                    Init::Bool(value.boolean_value(self.scope.scope()))
                }
                "target" => {
                    let scope = self.scope.scope();
                    match v8::Local::<v8::Object>::try_from(value) {
                        Ok(object) if bindings::is_wrapper::<Node>(scope, value) => {
                            target = Some(object);
                            Init::Bool(true)
                        }
                        _ => {
                            self.throw_type_error(&format!(
                                "{NAME}: Failed to read the 'target' property from '{INIT}': Failed to convert value to 'Element'."
                            ));
                            return None;
                        }
                    }
                }
                _ => {
                    let number = value.number_value(self.scope.scope())?;
                    if !number.is_finite() {
                        self.throw_type_error(&format!(
                            "{NAME}: Failed to read the '{name}' property from '{INIT}': The provided double value is non-finite."
                        ));
                        return None;
                    }
                    Init::Number(number)
                }
            };
            values.push(converted);
        }
        let [
            Init::Rect(Some(bounding_client_rect)),
            Init::Number(intersection_ratio),
            Init::Rect(Some(intersection_rect)),
            Init::Bool(is_intersecting),
            Init::Bool(is_visible),
            Init::Rect(root_bounds),
            Init::Bool(_),
            Init::Number(time),
        ] = values[..]
        else {
            unreachable!("each member converted as its type")
        };
        Some((
            dom_api::typed::IntersectionEntryInitValues {
                time,
                root_bounds,
                bounding_client_rect,
                intersection_rect,
                is_intersecting,
                is_visible,
                intersection_ratio,
            },
            target.expect("a required member, converted"),
        ))
    }

    pub(crate) fn static_range_init(
        &mut self,
        index: usize,
    ) -> Option<[(v8::Local<'s, v8::Object>, u32); 2]> {
        const NAME: &str = "Failed to construct 'StaticRange'";
        const INIT: &str = "StaticRangeInit";
        let value = arg(self.args, index);
        // A dictionary: undefined and null are an empty one, whose
        // required members are missing.
        let dict = if value.is_null_or_undefined() {
            v8::Object::new(self.scope.scope())
        } else if let Ok(dict) = v8::Local::<v8::Object>::try_from(value) {
            dict
        } else {
            self.throw_type_error(&format!(
                "{NAME}: The provided value is not of type '{INIT}'."
            ));
            return None;
        };
        // The members in the order WebIDL reads them: by name; each one
        // required.
        let mut nodes = Vec::with_capacity(2);
        let mut offsets = Vec::with_capacity(2);
        for name in ["endContainer", "endOffset", "startContainer", "startOffset"] {
            let scope = self.scope.scope();
            let key = templates::string(scope, name);
            let value = dict.get(scope, key.into())?;
            if value.is_undefined() {
                self.throw_type_error(&format!(
                    "{NAME}: Failed to read the '{name}' property from '{INIT}': Required member is undefined."
                ));
                return None;
            }
            if name.ends_with("Offset") {
                offsets.push(to_uint32(scope, value)?);
                continue;
            }
            match v8::Local::<v8::Object>::try_from(value) {
                Ok(object) if bindings::is_wrapper::<Node>(scope, value) => nodes.push(object),
                _ => {
                    self.throw_type_error(&format!(
                        "{NAME}: Failed to read the '{name}' property from '{INIT}': Failed to convert value to 'Node'."
                    ));
                    return None;
                }
            }
        }
        // Read end first: the start's are the second.
        Some([(nodes[1], offsets[1]), (nodes[0], offsets[0])])
    }

    pub(crate) fn compile_event_handler(
        &mut self,
        target: &dom::TargetRoot,
        event_type: dom::NameId,
    ) {
        crate::handlers::compile_event_handler(&mut self.scope, target, event_type);
    }

    /// The pixels made the `ImageData`'s array: its buffer's bytes.
    pub(crate) fn finish_image_data_pixels(
        &mut self,
        image_data: Persistent<dom::ImageData>,
        bytes: Vec<u8>,
    ) {
        let len = bytes.len();
        let scope = self.scope.scope();
        let buffer = bindings::new_array_buffer(scope, &bytes);
        let array = v8::Uint8ClampedArray::new(scope, buffer, 0, len)
            .expect("an array of a buffer's length");
        let (state, mut no_gc) = self.scope.state();
        state.dom.read(|cx| {
            let edge = cx.image_data_array_edge(image_data.get(cx.gc));
            no_gc.set_strong_value(edge, array.into());
        });
    }

    /// The element's wrapper given the call's new object's prototype
    /// (`new.target`'s), and the call's result (`[[SetPrototypeOf]]`: V8
    /// gives what an API constructor returns as `new`'s).
    pub(crate) fn finish_upgrading(&mut self, root: NodeRoot) {
        let scope = self.scope.scope();
        let prototype = self.args.this().get_prototype(scope);
        let (state, mut no_gc) = self.scope.state();
        let wrapper = state
            .dom
            .read(|cx| no_gc.wrapper(cx.wrapper_edge(root.get(cx.gc))))
            .expect("an element kept for its wrapper");
        if let Some(prototype) = prototype {
            wrapper.set_prototype(self.scope.scope(), prototype);
        }
        self.rv().set(wrapper.into());
    }

    #[cold]
    pub(crate) fn idb_utf16_arg(&mut self, index: usize) -> Option<Vec<u16>> {
        crate::indexed_db::read_utf16_string(self.scope.scope(), arg(self.args, index))
    }

    #[cold]
    pub(crate) fn idb_store_names_arg(&mut self, index: usize) -> Option<Vec<Vec<u16>>> {
        crate::indexed_db::read_store_names(self.scope.scope(), arg(self.args, index))
    }

    #[cold]
    pub(crate) fn idb_key_arg(
        &mut self,
        index: usize,
    ) -> Option<Result<protocol::indexed_db::EncodedIdbKey, ()>> {
        crate::indexed_db::js_value_to_idb_key(self.scope.scope(), arg(self.args, index))
    }

    #[cold]
    pub(crate) fn idb_enforce_range_u64_arg(&mut self, index: usize) -> Option<Option<u64>> {
        crate::indexed_db::read_enforce_range_u64(self.scope.scope(), arg(self.args, index))
    }

    #[cold]
    pub(crate) fn idb_query_arg(
        &mut self,
        index: usize,
        optional: bool,
    ) -> Option<Result<protocol::indexed_db::IdbKeyRange, ()>> {
        let value = arg(self.args, index);
        crate::indexed_db::read_query_arg(&mut self.scope, value, optional)
    }

    #[cold]
    pub(crate) fn idb_enforce_range_u32_arg(&mut self, index: usize) -> Option<Option<u32>> {
        crate::indexed_db::read_enforce_range_u32(self.scope.scope(), arg(self.args, index))
    }

    #[cold]
    pub(crate) fn idb_put_input_arg(
        &mut self,
        value_index: usize,
        key_index: usize,
    ) -> Option<Result<dom_api::IdbPreparedPut, dom_api::IdbPutFailure>> {
        let this_obj = self.args.this();
        let value = arg(self.args, value_index);
        let key_val = arg(self.args, key_index);
        crate::indexed_db::prepare_put_input(&mut self.scope, this_obj, value, key_val)
    }

    #[cold]
    pub(crate) fn idb_required_key_path_arg(
        &mut self,
        index: usize,
    ) -> Option<protocol::indexed_db::IdbKeyPath> {
        crate::indexed_db::read_required_idb_key_path(self.scope.scope(), arg(self.args, index))
    }

    #[cold]
    pub(crate) fn idb_opt_key_arg(
        &mut self,
        index: usize,
    ) -> Option<Option<Result<protocol::indexed_db::EncodedIdbKey, ()>>> {
        crate::indexed_db::read_opt_idb_key(self.scope.scope(), arg(self.args, index))
    }

    #[cold]
    pub(crate) fn idb_cursor_update_input_arg(
        &mut self,
        value_index: usize,
    ) -> Option<Result<dom_api::IdbPreparedCursorUpdate, dom_api::IdbPutFailure>> {
        let this_obj = self.args.this();
        let value = arg(self.args, value_index);
        crate::indexed_db::prepare_cursor_update_input(&mut self.scope, this_obj, value)
    }

    #[cold]
    pub(crate) fn finish_idb_key_path(&mut self, owner: dom_api::IdbKeyPathOwner) {
        let value = crate::indexed_db::key_path_value(&mut self.scope, &owner);
        self.rv().set(value);
    }

    #[cold]
    pub(crate) fn finish_idb_source_object(&mut self, source: dom_api::IdbSourceObject) {
        let value = crate::indexed_db::source_object_value(&mut self.scope, &source);
        self.rv().set(value);
    }

    #[cold]
    pub(crate) fn finish_idb_cursor_field(
        &mut self,
        cursor: Persistent<dom::IdbCursor>,
        field: dom_api::IdbCursorField,
    ) {
        let value = crate::indexed_db::cursor_field_value(&mut self.scope, &cursor, field);
        self.rv().set(value);
    }

    #[cold]
    pub(crate) fn finish_idb_utf16(&mut self, units: Vec<u16>) {
        if let Some(string) = crate::indexed_db::new_utf16_string(self.scope.scope(), &units) {
            self.rv().set(string.into());
        }
    }

    #[cold]
    pub(crate) fn finish_idb_opt_utf16(&mut self, units: Option<Vec<u16>>) {
        match units {
            Some(units) => self.finish_idb_utf16(units),
            None => self.rv().set_null(),
        }
    }

    #[cold]
    pub(crate) fn finish_idb_key_range_bound(
        &mut self,
        range: Persistent<dom::IdbKeyRange>,
        is_upper: bool,
    ) {
        let value = crate::indexed_db::key_range_bound_value(&mut self.scope, &range, is_upper);
        self.rv().set(value);
    }

    #[cold]
    pub(crate) fn finish_idb_request_result(&mut self, request: Persistent<dom::EventTargetImpl>) {
        let value = crate::indexed_db::request_result_value(&mut self.scope, &request);
        self.rv().set(value);
    }

    #[cold]
    pub(crate) fn finish_idb_dom_error(
        &mut self,
        target: Persistent<dom::EventTargetImpl>,
        name: String,
        message: String,
    ) {
        let value =
            crate::indexed_db::cached_dom_error_value(&mut self.scope, &target, &name, &message);
        self.rv().set(value);
    }

    /// A new promise, its resolver kept by its number; or the one whose
    /// resolver is kept by it already.
    #[cold]
    pub(crate) fn finish_pending_promise(&mut self, id: u64, existing: bool) {
        let resolver = if existing {
            let (state, _) = self.scope.state_mut();
            let kept = state
                .when_defined
                .get(&id)
                .cloned()
                .expect("the promise kept by its number");
            v8::Local::new(self.scope.scope(), kept)
        } else {
            let Some(resolver) = v8::PromiseResolver::new(self.scope.scope()) else {
                return;
            };
            let global = v8::Global::new(self.scope.scope(), resolver);
            let (state, _) = self.scope.state_mut();
            state.when_defined.insert(id, global);
            resolver
        };
        let promise = resolver.get_promise(self.scope.scope());
        self.rv().set(promise.into());
    }

    #[cold]
    pub(crate) fn finish_resolved_constructor(
        &mut self,
        definition: Persistent<dom::CustomElementDefinition>,
    ) {
        let (state, mut no_gc) = self.scope.state();
        // Allocates nothing: a read.
        let constructor = state
            .dom
            .read(|cx| no_gc.strong_value(cx.definition_edges(definition.get(cx.gc)).constructor))
            .expect("a definition's constructor, stored as it was added");
        self.resolve(constructor);
    }

    pub(crate) fn finish_objects(&mut self, objects: Vec<(ObjectRoot, usize)>) {
        let wrappers: Vec<v8::Local<'_, v8::Value>> = objects
            .iter()
            .map(|(object, interface)| wrapper_of(&mut self.scope, object, *interface).into())
            .collect();
        let array = v8::Array::new_with_elements(self.scope.scope(), &wrappers);
        self.rv().set(array.into());
    }

    pub(crate) fn finish_frozen_objects(&mut self, objects: Vec<(ObjectRoot, usize)>) {
        let wrappers: Vec<v8::Local<'_, v8::Value>> = objects
            .iter()
            .map(|(object, interface)| wrapper_of(&mut self.scope, object, *interface).into())
            .collect();
        let this = self.args.this();
        let array = frozen_array(self.scope.scope(), this, &wrappers);
        self.rv().set(array.into());
    }

    /// A name of the table is its V8 string of the isolate's cache, by
    /// its number (made the first time, as a name returned is): no string
    /// of the DOM's and no V8 string made for it.
    pub(crate) fn finish_names(&mut self, names: Vec<dom_api::typed::NameOrText>) {
        use dom_api::typed::NameOrText;
        let mut values: Vec<v8::Local<'_, v8::Value>> = Vec::with_capacity(names.len());
        for name in &names {
            let value = match name {
                NameOrText::Name(id) => {
                    let cached = {
                        let (state, mut no_gc) = self.scope.state();
                        usize::try_from(*id)
                            .ok()
                            .and_then(|index| state.caches.names.get(index))
                            .and_then(Option::as_ref)
                            .map(|name| no_gc.local(name))
                    };
                    match cached {
                        Some(string) => Some(string),
                        None => make_name(&mut self.scope, *id, &names::get(*id)),
                    }
                }
                NameOrText::Text(text) => v8::String::new_from_utf8(
                    self.scope.scope(),
                    text.as_bytes(),
                    v8::NewStringType::Normal,
                ),
            };
            let Some(value) = value else {
                exception::throw_range_error(self.scope.scope(), "Invalid string length");
                return;
            };
            values.push(value.into());
        }
        let array = v8::Array::new_with_elements(self.scope.scope(), &values);
        self.rv().set(array.into());
    }

    pub(crate) fn finish_strings(&mut self, strings: Vec<DomString>) {
        let mut values: Vec<v8::Local<'_, v8::Value>> = Vec::with_capacity(strings.len());
        for string in &strings {
            let Some(value) = strings::new_string(self.scope.scope(), string) else {
                exception::throw_range_error(self.scope.scope(), "Invalid string length");
                return;
            };
            values.push(value.into());
        }
        let array = v8::Array::new_with_elements(self.scope.scope(), &values);
        self.rv().set(array.into());
    }

    pub(crate) fn finish_frozen_strings(&mut self, strings: Vec<DomString>) {
        let this = self.args.this();
        let mut values: Vec<v8::Local<'_, v8::Value>> = Vec::with_capacity(strings.len());
        for string in &strings {
            let Some(value) = strings::new_string(self.scope.scope(), string) else {
                exception::throw_range_error(self.scope.scope(), "Invalid string length");
                return;
            };
            values.push(value.into());
        }
        let array = frozen_array(self.scope.scope(), this, &values);
        self.rv().set(array.into());
    }

    pub(crate) fn finish_doubles(&mut self, numbers: Vec<f64>) {
        let scope = self.scope.scope();
        let values: Vec<v8::Local<'_, v8::Value>> = numbers
            .iter()
            .map(|&number| v8::Number::new(scope, number).into())
            .collect();
        let array = v8::Array::new_with_elements(scope, &values);
        self.rv().set(array.into());
    }

    pub(crate) fn finish_numbers(&mut self, numbers: Vec<f64>) {
        let this = self.args.this();
        let scope = self.scope.scope();
        let values: Vec<v8::Local<'_, v8::Value>> = numbers
            .iter()
            .map(|&number| v8::Number::new(scope, number).into())
            .collect();
        let array = frozen_array(scope, this, &values);
        self.rv().set(array.into());
    }

    pub(crate) fn string_sequence_arg(&mut self, index: usize) -> Option<Vec<String>> {
        let value = arg(self.args, index);
        let scope = self.scope.scope();
        let mut out = Vec::new();
        crate::observable_array::for_each_item(scope, value, |scope, item| {
            let item_str = item.to_string(scope)?;
            out.push(item_str.to_rust_string_lossy(scope));
            Some(())
        })?;
        Some(out)
    }

    pub(crate) fn finish_ua_brands(&mut self, brands: Vec<dom_api::typed::BrandVersion>) {
        let this = self.args.this();
        let scope = self.scope.scope();
        let key_name = templates::string(scope, "machopo:ua-brands");
        let key = v8::Private::for_api(scope, Some(key_name));
        if let Some(cached) = this
            .get_private(scope, key)
            .and_then(|val| v8::Local::<v8::Array>::try_from(val).ok())
        {
            self.rv().set(cached.into());
            return;
        }
        let array = build_ua_brand_list(scope, &brands);
        array.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
        this.set_private(scope, key, array.into());
        self.rv().set(array.into());
    }

    pub(crate) fn finish_container_conditions(
        &mut self,
        conditions: Vec<dom_api::typed::ContainerConditionItem>,
    ) {
        let this = self.args.this();
        let scope = self.scope.scope();
        let key_name = templates::string(scope, "machopo:container-conditions");
        let key = v8::Private::for_api(scope, Some(key_name));
        if let Some(cached) = this
            .get_private(scope, key)
            .and_then(|val| v8::Local::<v8::Array>::try_from(val).ok())
        {
            self.rv().set(cached.into());
            return;
        }
        let len = i32::try_from(conditions.len()).unwrap_or(i32::MAX);
        let array = v8::Array::new(scope, len);
        let name_key = templates::string(scope, "name");
        let query_key = templates::string(scope, "query");
        for (i, item) in conditions.iter().enumerate() {
            let entry = v8::Object::new(scope);
            let name_val = templates::string(scope, &item.name);
            let query_val = templates::string(scope, &item.query);
            entry.create_data_property(scope, name_key.into(), name_val.into());
            entry.create_data_property(scope, query_key.into(), query_val.into());
            if let Ok(index) = u32::try_from(i) {
                array.set_index(scope, index, entry.into());
            }
        }
        array.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
        this.set_private(scope, key, array.into());
        self.rv().set(array.into());
    }

    pub(crate) fn finish_ua_data_values(
        &mut self,
        values: dom_api::typed::UaDataValues,
        as_promise: bool,
    ) {
        let scope = self.scope.scope();
        let object = v8::Object::new(scope);
        let brands = build_ua_brand_list(scope, &values.brands);
        let key = templates::string(scope, "brands");
        object.create_data_property(scope, key.into(), brands.into());
        let key = templates::string(scope, "mobile");
        let mobile = v8::Boolean::new(scope, values.mobile);
        object.create_data_property(scope, key.into(), mobile.into());
        let key = templates::string(scope, "platform");
        let platform = templates::string(scope, &values.platform);
        object.create_data_property(scope, key.into(), platform.into());

        if let Some(arch) = &values.architecture {
            let key = templates::string(scope, "architecture");
            let val = templates::string(scope, arch);
            object.create_data_property(scope, key.into(), val.into());
        }
        if let Some(bitness) = &values.bitness {
            let key = templates::string(scope, "bitness");
            let val = templates::string(scope, bitness);
            object.create_data_property(scope, key.into(), val.into());
        }
        if let Some(form_factors) = &values.form_factors {
            let items: Vec<v8::Local<'_, v8::Value>> = form_factors
                .iter()
                .map(|item| templates::string(scope, item).into())
                .collect();
            let arr = v8::Array::new_with_elements(scope, &items);
            let key = templates::string(scope, "formFactors");
            object.create_data_property(scope, key.into(), arr.into());
        }
        if let Some(full_list) = &values.full_version_list {
            let arr = build_ua_brand_list(scope, full_list);
            let key = templates::string(scope, "fullVersionList");
            object.create_data_property(scope, key.into(), arr.into());
        }
        if let Some(model) = &values.model {
            let key = templates::string(scope, "model");
            let val = templates::string(scope, model);
            object.create_data_property(scope, key.into(), val.into());
        }
        if let Some(platform_version) = &values.platform_version {
            let key = templates::string(scope, "platformVersion");
            let val = templates::string(scope, platform_version);
            object.create_data_property(scope, key.into(), val.into());
        }
        if let Some(ua_full_version) = &values.ua_full_version {
            let key = templates::string(scope, "uaFullVersion");
            let val = templates::string(scope, ua_full_version);
            object.create_data_property(scope, key.into(), val.into());
        }
        if let Some(wow64) = values.wow64 {
            let key = templates::string(scope, "wow64");
            let val = v8::Boolean::new(scope, wow64);
            object.create_data_property(scope, key.into(), val.into());
        }

        if as_promise {
            let Some(resolver) = v8::PromiseResolver::new(scope) else {
                return;
            };
            resolver.resolve(scope, object.into());
            let promise = resolver.get_promise(scope);
            self.rv().set(promise.into());
        } else {
            self.rv().set(object.into());
        }
    }

    pub(crate) fn finish_dictionary(
        &mut self,
        members: Vec<(&'static str, dom_api::typed::DictValue)>,
    ) {
        let object = dictionary(self.scope.scope(), members);
        self.rv().set(object);
    }

    pub(crate) fn finish_records(
        &mut self,
        records: Vec<Vec<(String, dom_api::typed::DictValue)>>,
    ) {
        let scope = self.scope.scope();
        let array = v8::Array::new(scope, 0);
        for (index, record) in (0u32..).zip(records) {
            let object = v8::Object::new(scope);
            for (name, value) in record {
                let key = templates::string(scope, &name);
                let value = dict_value(scope, value);
                object.create_data_property(scope, key.into(), value);
            }
            array.set_index(scope, index, object.into());
        }
        self.rv().set(array.into());
    }

    pub(crate) fn finish_entry_detail(&mut self, entry: Persistent<dom::PerformanceEntry>) {
        let detail = entry_detail(&mut self.scope, &entry);
        self.rv().set(detail);
    }

    pub(crate) fn finish_notification_data(
        &mut self,
        notification: Persistent<dom::EventTargetImpl>,
    ) {
        let data = notification_data(&mut self.scope, &notification);
        self.rv().set(data);
    }

    pub(crate) fn finish_reader_error(&mut self, reader: Persistent<dom::EventTargetImpl>) {
        let error = reader_error(&mut self.scope, &reader);
        self.rv().set(error);
    }

    pub(crate) fn finish_reader_buffer(&mut self, reader: Persistent<dom::EventTargetImpl>) {
        let buffer = reader_buffer(&mut self.scope, &reader);
        self.rv().set(buffer);
    }

    pub(crate) fn finish_xhr_response(&mut self, xhr: Persistent<dom::EventTargetImpl>) {
        let value = xhr_response_value(&mut self.scope, &xhr);
        self.rv().set(value);
    }

    pub(crate) fn finish_history_state(&mut self, history: Persistent<dom::History>) {
        let state = history_state(&mut self.scope, &history);
        self.rv().set(state);
    }

    pub(crate) fn finish_filled_view(&mut self, bytes: Vec<u8>) {
        let view = v8::Local::<v8::ArrayBufferView>::try_from(arg(self.args, 0))
            .expect("a view, checked as it was taken");
        if !bytes.is_empty() {
            let scope = self.scope.scope();
            let offset = view.byte_offset();
            if let Some(buffer) = view.buffer(scope) {
                let store = backing_store_of_view_buffer(buffer);
                let _ = bindings::write_backing_store_bytes(&store, offset, &bytes);
            }
        }
        self.rv().set(view.into());
    }

    pub(crate) fn finish_new_uint8_array(&mut self, bytes: Vec<u8>) {
        let len = bytes.len();
        let scope = self.scope.scope();
        let buffer = bindings::new_array_buffer(scope, &bytes);
        let array = v8::Uint8Array::new(scope, buffer, 0, len)
            .expect("a Uint8Array of its backing buffer's length");
        self.rv().set(array.into());
    }

    pub(crate) fn finish_new_typed_array(&mut self, array: dom_api::typed::NewTypedArray) {
        use dom_api::typed::NewTypedArray;
        let (bytes, len): (Vec<u8>, _) = match &array {
            NewTypedArray::Float32(all) => (
                all.iter().flat_map(|n| n.to_ne_bytes()).collect(),
                all.len(),
            ),
            NewTypedArray::Int32(all) => (
                all.iter().flat_map(|n| n.to_ne_bytes()).collect(),
                all.len(),
            ),
            NewTypedArray::Uint32(all) => (
                all.iter().flat_map(|n| n.to_ne_bytes()).collect(),
                all.len(),
            ),
        };
        let scope = self.scope.scope();
        let buffer = bindings::new_array_buffer(scope, &bytes);
        let array: Option<v8::Local<'_, v8::Value>> = match array {
            NewTypedArray::Float32(_) => {
                v8::Float32Array::new(scope, buffer, 0, len).map(Into::into)
            }
            NewTypedArray::Int32(_) => v8::Int32Array::new(scope, buffer, 0, len).map(Into::into),
            NewTypedArray::Uint32(_) => v8::Uint32Array::new(scope, buffer, 0, len).map(Into::into),
        };
        self.rv()
            .set(array.expect("an array of its backing buffer's length"));
    }

    pub(crate) fn finish_booleans(&mut self, booleans: Vec<bool>) {
        let scope = self.scope.scope();
        let values: Vec<v8::Local<'_, v8::Value>> = booleans
            .iter()
            .map(|&is| v8::Boolean::new(scope, is).into())
            .collect();
        let array = v8::Array::new_with_elements(scope, &values);
        self.rv().set(array.into());
    }

    pub(crate) fn finish_new_float32_array(&mut self, values: [f32; 16]) {
        let mut bytes = Vec::with_capacity(64);
        for v in values {
            bytes.extend_from_slice(&v.to_ne_bytes());
        }
        let scope = self.scope.scope();
        let buffer = bindings::new_array_buffer(scope, &bytes);
        let array = v8::Float32Array::new(scope, buffer, 0, 16)
            .expect("a Float32Array of its backing buffer's length");
        self.rv().set(array.into());
    }

    pub(crate) fn finish_new_float64_array(&mut self, values: [f64; 16]) {
        let mut bytes = Vec::with_capacity(128);
        for v in values {
            bytes.extend_from_slice(&v.to_ne_bytes());
        }
        let scope = self.scope.scope();
        let buffer = bindings::new_array_buffer(scope, &bytes);
        let array = v8::Float64Array::new(scope, buffer, 0, 16)
            .expect("a Float64Array of its backing buffer's length");
        self.rv().set(array.into());
    }

    pub(crate) fn finish_json_object(
        &mut self,
        members: Vec<(&'static str, dom_api::typed::PendingJson)>,
    ) {
        use dom_api::typed::PendingJson;
        let object = v8::Object::new(self.scope.scope());
        for (name, member) in members {
            let value = match member {
                PendingJson::Value(value) => dict_value(self.scope.scope(), value),
                PendingJson::Object(root, interface) => {
                    wrapper_of(&mut self.scope, &root, interface).into()
                }
                PendingJson::Objects(objects) => self.new_frozen_objects(&objects).into(),
            };
            let scope = self.scope.scope();
            let key = templates::string(scope, name);
            object.create_data_property(scope, key.into(), value);
        }
        self.rv().set(object.into());
    }

    /// A new frozen array of the wrappers of `objects`.
    fn new_frozen_objects(&mut self, objects: &[(ObjectRoot, usize)]) -> v8::Local<'s, v8::Array> {
        let wrappers: Vec<v8::Local<'_, v8::Value>> = objects
            .iter()
            .map(|(object, interface)| wrapper_of(&mut self.scope, object, *interface).into())
            .collect();
        let scope = self.scope.scope();
        let array = v8::Array::new_with_elements(scope, &wrappers);
        array.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
        array
    }

    pub(crate) fn finish_new_frozen_objects(&mut self, objects: Vec<(ObjectRoot, usize)>) {
        let array = self.new_frozen_objects(&objects);
        self.rv().set(array.into());
    }

    pub(crate) fn finish_quad_json(&mut self, points: [ObjectRoot; 4]) {
        let point_iface = const { dom_api::declare::interface_index("DOMPoint") };
        let wrappers = points.map(|pt| wrapper_of(&mut self.scope, &pt, point_iface));
        let scope = self.scope.scope();
        let object = v8::Object::new(scope);
        for (name, wrapper) in ["p1", "p2", "p3", "p4"].into_iter().zip(wrappers) {
            let key = templates::string(scope, name);
            let _ = object.create_data_property(scope, key.into(), wrapper.into());
        }
        self.rv().set(object.into());
    }

    pub(crate) fn finish_form_data_value(
        &mut self,
        value: Option<dom_api::typed::PendingFormDataValue>,
    ) {
        use dom_api::typed::PendingFormDataValue;
        match value {
            None => self.rv().set_null(),
            Some(PendingFormDataValue::String(text)) => {
                let Some(string) = strings::new_string(self.scope.scope(), &text) else {
                    exception::throw_range_error(self.scope.scope(), "Invalid string length");
                    return;
                };
                self.rv().set(string.into());
            }
            Some(PendingFormDataValue::File(object, interface)) => {
                let wrapper = wrapper_of(&mut self.scope, &object, interface);
                self.rv().set(wrapper.into());
            }
        }
    }

    pub(crate) fn finish_form_data_values(
        &mut self,
        values: Vec<dom_api::typed::PendingFormDataValue>,
    ) {
        use dom_api::typed::PendingFormDataValue;
        let mut items: Vec<v8::Local<'_, v8::Value>> = Vec::with_capacity(values.len());
        for value in values {
            let item: v8::Local<'_, v8::Value> = match value {
                PendingFormDataValue::String(text) => {
                    let Some(string) = strings::new_string(self.scope.scope(), &text) else {
                        exception::throw_range_error(self.scope.scope(), "Invalid string length");
                        return;
                    };
                    string.into()
                }
                PendingFormDataValue::File(object, interface) => {
                    wrapper_of(&mut self.scope, &object, interface).into()
                }
            };
            items.push(item);
        }
        let array = v8::Array::new_with_elements(self.scope.scope(), &items);
        self.rv().set(array.into());
    }

    pub(crate) fn finish_encode_into(&mut self, result: dom_api::typed::EncodeIntoResult) {
        let scope = self.scope.scope();
        if !result.bytes.is_empty() {
            let view = v8::Local::<v8::ArrayBufferView>::try_from(arg(self.args, 1))
                .expect("a Uint8Array view, checked as it was taken");
            let offset = view.byte_offset();
            if let Some(buffer) = view.buffer(scope) {
                let store = backing_store_of_view_buffer(buffer);
                let _ = bindings::write_backing_store_bytes(&store, offset, &result.bytes);
            }
        }
        let object = v8::Object::new(scope);
        #[expect(
            clippy::cast_precision_loss,
            reason = "V8 string and TypedArray lengths are strictly below 2^53"
        )]
        let read = v8::Number::new(scope, result.read as f64);
        #[expect(
            clippy::cast_precision_loss,
            reason = "V8 string and TypedArray lengths are strictly below 2^53"
        )]
        let written = v8::Number::new(scope, result.written as f64);
        let read_key = templates::string(scope, "read");
        let written_key = templates::string(scope, "written");
        object.create_data_property(scope, read_key.into(), read.into());
        object.create_data_property(scope, written_key.into(), written.into());
        self.rv().set(object.into());
    }

    pub(crate) fn finish_read_back(&mut self, index: usize, read: Vec<dom_api::typed::ReadBack>) {
        if read.is_empty() {
            return;
        }
        let array = arg(self.args, index);
        let view = v8::Local::<v8::ArrayBufferView>::try_from(array)
            .expect("a view, checked as it was taken");
        let Some(buffer) = view.buffer(self.scope.scope()) else {
            return;
        };
        let store = backing_store_of_view_buffer(buffer);
        for (start, row) in read.iter().flat_map(|read| read.rows()) {
            let start = view.byte_offset().saturating_add(start);
            let is_there = bindings::write_backing_store_bytes(&store, start, row);
            debug_assert!(is_there, "a row beyond the array that there was room in");
        }
    }

    pub(crate) fn finish_cloned(
        &mut self,
        payload: dom::SerializedMessage,
        ports: Vec<(ObjectRoot, usize)>,
    ) {
        // In `this`'s relevant realm (the window's), its ports'
        // wrappers too.
        let this = self.args.this();
        let value = {
            let scope = self.scope.scope();
            let context = this
                .get_creation_context(scope)
                .unwrap_or_else(|| scope.get_current_context());
            let scope = &mut v8::ContextScope::new(scope, context);
            let mut realm = state::scope(scope).expect("the isolate's state");
            let user_port_count = ports.len().saturating_sub(payload.internal_port_count);
            let (user_ports, raw_hidden) = ports.split_at(user_port_count);
            let ports: Vec<_> = user_ports
                .iter()
                .map(|(port, interface)| {
                    let wrapper = wrapper_of(&mut realm, port, *interface);
                    v8::Global::new(realm.scope(), wrapper)
                })
                .collect();
            let hidden_ports: Vec<_> = raw_hidden
                .iter()
                .filter_map(|(port, _)| match port {
                    ObjectRoot::EventTarget(target) => Some(target.clone()),
                    _ => None,
                })
                .collect();
            crate::serialize::deserialize_message(realm.scope(), payload, ports, hidden_ports)
                .map(|value| v8::Global::new(realm.scope(), value))
        };
        match value {
            Some(value) => {
                let value = v8::Local::new(self.scope.scope(), value);
                self.rv().set(value);
            }
            None => exception::throw_dom_exception(
                &mut self.scope,
                "DataCloneError",
                "Failed to execute 'structuredClone' on 'Window': Unable to deserialize cloned data.",
            ),
        }
    }

    pub(crate) fn finish_resolved(&mut self, object: ObjectRoot, interface: usize) {
        let wrapper = wrapper_of(&mut self.scope, &object, interface);
        let scope = self.scope.scope();
        let Some(resolver) = v8::PromiseResolver::new(scope) else {
            return;
        };
        resolver.resolve(scope, wrapper.into());
        let promise = resolver.get_promise(scope);
        self.rv().set(promise.into());
    }

    pub(crate) fn finish_font_faces_load(
        &mut self,
        faces: Vec<(Persistent<dom::FontFace>, usize)>,
    ) {
        if let Some(promise) = font_faces_load_promise(&mut self.scope, &faces) {
            self.rv().set(promise.into());
        }
    }

    pub(crate) fn finish_resolved_string(&mut self, string: DomString) {
        let scope = self.scope.scope();
        let Some(string) = strings::new_string(scope, &string) else {
            exception::throw_range_error(scope, "Invalid string length");
            return;
        };
        self.resolve(string.into());
    }

    pub(crate) fn finish_resolved_json(&mut self, text: DomString) {
        let scope = self.scope.scope();
        let Some(resolver) = v8::PromiseResolver::new(scope) else {
            return;
        };
        let Some(string) = strings::new_string(scope, &text) else {
            exception::throw_range_error(scope, "Invalid string length");
            return;
        };
        // Parsed, or what parsing threw (a `SyntaxError`), caught.
        let parsed = {
            v8::tc_scope!(let tc, scope);
            match v8::json::parse(tc, string) {
                Some(value) => Ok(value),
                // Stopped (`TerminateExecution`): nothing to reject with,
                // and the stop asked for again for script under this.
                None if tc.has_terminated() => {
                    bindings::stop_again(tc);
                    Err(None)
                }
                None => Err(tc.exception()),
            }
        };
        let scope = self.scope.scope();
        match parsed {
            Ok(value) => {
                resolver.resolve(scope, value);
            }
            Err(Some(thrown)) => {
                resolver.reject(scope, thrown);
            }
            Err(None) => {}
        }
        let promise = resolver.get_promise(scope);
        self.rv().set(promise.into());
    }

    pub(crate) fn finish_resolved_undefined(&mut self) {
        let undefined = v8::undefined(self.scope.scope());
        self.resolve(undefined.into());
    }

    pub(crate) fn finish_resolved_bool(&mut self, value: bool) {
        let boolean = v8::Boolean::new(self.scope.scope(), value);
        self.resolve(boolean.into());
    }

    pub(crate) fn finish_resolved_bytes(&mut self, bytes: Vec<u8>, view: bool) {
        let len = bytes.len();
        let scope = self.scope.scope();
        let buffer = bindings::new_array_buffer(scope, &bytes);
        let value: v8::Local<'_, v8::Value> = if view {
            v8::Uint8Array::new(scope, buffer, 0, len)
                .expect("an array of a buffer's length")
                .into()
        } else {
            buffer.into()
        };
        self.resolve(value);
    }

    pub(crate) fn finish_animation_promise(
        &mut self,
        object: Persistent<dom::EventTargetImpl>,
        interface: usize,
        ready: bool,
        resolved: bool,
    ) {
        if let Some(promise) =
            animation_promise(&mut self.scope, &object, interface, ready, resolved)
        {
            self.rv().set(promise.into());
        }
    }

    pub(crate) fn finish_font_face_promise(
        &mut self,
        face: Persistent<dom::FontFace>,
        interface: usize,
    ) {
        if let Some(promise) = font_face_promise(&mut self.scope, &face, interface) {
            self.rv().set(promise.into());
        }
    }

    pub(crate) fn finish_font_face_set_ready(
        &mut self,
        set: Persistent<dom::EventTargetImpl>,
        interface: usize,
    ) {
        if let Some(promise) = font_face_set_ready_promise(&mut self.scope, &set, interface) {
            self.rv().set(promise.into());
        }
    }
}

impl<'s, A: CallArgs<'s>> Scoped<'_, 's, '_, '_, A> {
    /// A `TypeError`: argument `index` isn't a `name` (a callback's, a
    /// function's).
    pub(crate) fn throw_not_of_type(&mut self, index: usize, name: &str) {
        self.throw_type_error(&format!(
            "parameter {} is not of type '{name}'.",
            index.saturating_add(1)
        ));
    }

    /// Throws `error`, as the exception it is.
    pub(crate) fn throw_error(&mut self, error: ApiError) {
        match error {
            ApiError::Type(message) => self.throw_type_error(&message),
            ApiError::Range(message) => {
                crate::strings::throw_range_error(self.scope.scope(), &message)
            }
            ApiError::Dom(exception) => exception::throw_dom_exception(
                &mut self.scope,
                exception.name.name(),
                &exception.message,
            ),
            ApiError::Aborted(signal) => throw_abort_reason(&mut self.scope, &signal.0),
            // V8 holds what script threw: it is the member's as it is.
            ApiError::Thrown => {}
        }
    }

    /// The result `object`'s wrapper, made now if it has none.
    pub(crate) fn finish_object_root(&mut self, object: &ObjectRoot, interface: usize) {
        let wrapper = wrapper_of(&mut self.scope, object, interface);
        self.rv().set(wrapper.into());
    }

    /// The result `root`'s wrapper, made now (in its realm) if it has
    /// none.
    pub(crate) fn finish_node_root(&mut self, root: &dom::NodeRoot, interface: usize) {
        let made = new_wrapper_in_realm(&mut self.scope, interface, |cx| {
            ObjectRef::Node(root.get(cx.gc))
        });
        let (state, mut no_gc) = self.scope.state();
        // Allocates nothing: a read.
        let wrapper = state.dom.read(|cx| {
            let node = root.get(cx.gc);
            // Nothing made it one since (no script ran).
            match no_gc.wrapper(cx.wrapper_edge(node)) {
                Some(wrapper) => wrapper,
                None => {
                    wrap_new(&mut no_gc, cx, made, node);
                    count(&state.caches.wrappers_made);
                    made
                }
            }
        });
        self.rv().set(wrapper.into());
    }
}

impl<'s, A: CallArgs<'s>> Scoped<'_, 's, '_, '_, A> {
    /// `createElement`'s custom element: its definition's constructor
    /// constructed, in a `TryCatch`, and what it made checked
    /// (`dom_api::check_created_custom_element`); what it threw, or
    /// the check's error, reported at the constructor's realm and a
    /// failed element given instead (HTML's "create an element").
    #[cold]
    #[inline(never)]
    pub(crate) fn finish_construct(
        &mut self,
        definition: &Persistent<dom::CustomElementDefinition>,
        document: &NodeRoot,
    ) {
        if let Some(made) = construct_custom_element(&mut self.scope, definition, document) {
            self.rv().set(made.into());
        }
    }
}

/// HTML's "create an element" with a definition and the synchronous custom
/// elements flag (`createElement`'s, the parser's that will execute
/// script): the definition's constructor constructed, in a `TryCatch`, and
/// what it made checked (`dom_api::check_created_custom_element`);
/// what it threw, or the check's error, reported at the constructor's realm
/// and a failed element made instead. The element's wrapper (none only
/// if the definition has no constructor).
pub(crate) fn construct_custom_element<'s>(
    scope: &mut Scope<'_, 's, '_>,
    definition: &Persistent<dom::CustomElementDefinition>,
    document: &NodeRoot,
) -> Option<v8::Local<'s, v8::Object>> {
    let constructor = constructor_of(scope, definition)?;
    // `HTMLElement`'s constructor finds the definition by it, whichever
    // realm's registry it is of.
    {
        let (state, _) = scope.state_mut();
        state
            .dom
            .mutate(|cx| cx.push_active_constructor(definition.get(cx.gc)));
    }
    let given = {
        v8::tc_scope!(let tc, scope.scope());
        let checked = constructor.new_instance(tc, &[]).and_then(|made| {
            let mut scope = state::scope(tc)?;
            let (state, mut no_gc) = scope.state();
            let checked = state.dom.read(|cx| {
                let api = ApiCx::new(cx);
                let node = no_gc.unwrap::<Node>(cx.gc, made);
                dom_api::check_created_custom_element(
                    &api,
                    node,
                    definition.get(cx.gc),
                    document.get(cx.gc),
                )
                .map(|_| ())
            });
            match checked {
                Ok(()) => Some(made),
                Err(error) => {
                    throw_in(tc, error);
                    None
                }
            }
        });
        if checked.is_none() {
            listeners::report_caught(tc, ReportAt::RealmOf(constructor.into()));
        }
        checked.map(|made| v8::Global::new(tc, made))
    };
    {
        let (state, _) = scope.state_mut();
        state.dom.mutate(|cx| cx.pop_active_constructor());
    }
    if let Some(made) = given {
        return Some(v8::Local::new(scope.scope(), made));
    }
    // Stopped in its constructor: no failed element either (its wrapper's
    // instance template would run V8's API that clears the termination).
    if crate::listeners::stopped(scope.scope()) {
        return None;
    }
    let (state, _) = scope.state_mut();
    let (root, interface) = state.dom.mutate(|cx| {
        let element = dom_api::failed_custom_element(
            &ApiCx::new(cx),
            definition.get(cx.gc),
            document.get(cx.gc),
        );
        (cx.root(element), interface_of(cx, element))
    });
    let made = templates::new_wrapper(scope, interface);
    let (state, mut no_gc) = scope.state();
    state.dom.read(|cx| {
        wrap_new(&mut no_gc, cx, made, root.get(cx.gc));
        count(&state.caches.wrappers_made);
    });
    Some(made)
}

/// A dictionary's member's value made a JS value.
fn build_ua_brand_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    brands: &[dom_api::typed::BrandVersion],
) -> v8::Local<'s, v8::Array> {
    let brand_key = templates::string(scope, "brand");
    let version_key = templates::string(scope, "version");
    let elements: Vec<v8::Local<'s, v8::Value>> = brands
        .iter()
        .map(|entry| {
            let obj = v8::Object::new(scope);
            let brand = templates::string(scope, &entry.brand);
            let version = templates::string(scope, &entry.version);
            obj.create_data_property(scope, brand_key.into(), brand.into());
            obj.create_data_property(scope, version_key.into(), version.into());
            obj.into()
        })
        .collect();
    v8::Array::new_with_elements(scope, &elements)
}

fn dict_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: dom_api::typed::DictValue,
) -> v8::Local<'s, v8::Value> {
    match value {
        dom_api::typed::DictValue::Bool(value) => v8::Boolean::new(scope, value).into(),
        dom_api::typed::DictValue::String(value) => templates::string(scope, &value).into(),
        dom_api::typed::DictValue::Number(value) => v8::Number::new(scope, value).into(),
        dom_api::typed::DictValue::Null => v8::null(scope).into(),
        dom_api::typed::DictValue::Object(members) => dictionary(scope, members),
    }
}

/// A new object with `members`, a dictionary's.
pub(crate) fn dictionary<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    members: Vec<(&'static str, dom_api::typed::DictValue)>,
) -> v8::Local<'s, v8::Value> {
    let object = v8::Object::new(scope);
    for (name, value) in members {
        let key = templates::string(scope, name);
        let value = dict_value(scope, value);
        object.create_data_property(scope, key.into(), value);
    }
    object.into()
}

/// The value an `ApiError` rejects a promise with, made in `scope`.
pub(crate) fn rejection<'s>(
    scope: &mut Scope<'_, 's, '_>,
    error: &ApiError,
) -> Option<v8::Local<'s, v8::Value>> {
    v8::tc_scope!(let tc, scope.scope());
    {
        let mut inner = crate::state::scope(tc)?;
        match error {
            ApiError::Type(message) => crate::throw_type_error(inner.scope(), message),
            ApiError::Range(message) => crate::strings::throw_range_error(inner.scope(), message),
            ApiError::Dom(exception) => exception::throw_dom_exception(
                &mut inner,
                exception.name.name(),
                &exception.message,
            ),
            ApiError::Aborted(signal) => throw_abort_reason(&mut inner, &signal.0),
            ApiError::Thrown => throw_script_threw(inner.scope()),
        }
    }
    tc.exception()
}

/// The notices queued for `object`'s promises, applied in order
/// (`dom_api::notice_steps`): to its `ready` or `finished` resolver
/// (`bindings::strong_resolver`), resolved with `object`'s wrapper (of
/// `interface`) or rejected; let go of (written `undefined`) when the next
/// one asked for is new.
pub(crate) fn settle_animation_notices(
    scope: &mut Scope<'_, '_, '_>,
    object: &Persistent<dom::EventTargetImpl>,
) {
    let (notices, interface) = {
        let (state, _) = scope.state();
        state.dom.read(|cx| {
            let target = object.get(cx.gc);
            let interface = dom_api::interface_of(&ApiCx::new(cx), ObjectRef::EventTarget(target));
            (cx.take_animation_notices(target), interface)
        })
    };
    for notice in notices {
        let Some((ready, outcome, forget)) = dom_api::notice_steps(notice) else {
            continue;
        };
        let resolver = {
            let (state, mut no_gc) = scope.state();
            state.dom.read(|cx| {
                let edge = cx.animation_promise_edge(object.get(cx.gc), ready)?;
                no_gc.strong_resolver(edge)
            })
        };
        if let (Some(resolver), Some(outcome)) = (resolver, outcome) {
            match outcome {
                None => {
                    let wrapper =
                        wrapper_of(scope, &ObjectRoot::EventTarget(object.clone()), interface);
                    resolver.resolve(scope.scope(), wrapper.into());
                }
                Some(error) => {
                    if let Some(reason) = rejection(scope, &error) {
                        resolver.reject(scope.scope(), reason);
                    }
                }
            }
        }
        if forget {
            let undefined = v8::undefined(scope.scope());
            let (state, mut no_gc) = scope.state();
            state.dom.read(|cx| {
                if let Some(edge) = cx.animation_promise_edge(object.get(cx.gc), ready) {
                    no_gc.set_strong_value(edge, undefined.into());
                }
            });
        }
    }
}

/// `object`'s animation's `ready` (or `finished`) promise, its notices
/// settled first: the one kept, or a new one kept on it, resolved with its
/// wrapper at once if `resolved`.
fn animation_promise<'s>(
    scope: &mut Scope<'_, 's, '_>,
    object: &Persistent<dom::EventTargetImpl>,
    interface: usize,
    ready: bool,
    resolved: bool,
) -> Option<v8::Local<'s, v8::Promise>> {
    settle_animation_notices(scope, object);
    let kept = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let edge = cx.animation_promise_edge(object.get(cx.gc), ready)?;
            no_gc.strong_resolver(edge)
        })
    };
    if let Some(resolver) = kept {
        return Some(resolver.get_promise(scope.scope()));
    }
    let resolver = v8::PromiseResolver::new(scope.scope())?;
    {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            if let Some(edge) = cx.animation_promise_edge(object.get(cx.gc), ready) {
                no_gc.set_strong(edge, resolver.into());
            }
        });
    }
    let promise = resolver.get_promise(scope.scope());
    // web-animations 1: an animation's promises are marked as handled
    // (rejected, they report no unhandled rejection).
    promise.mark_as_handled();
    if resolved {
        let wrapper = wrapper_of(scope, &ObjectRoot::EventTarget(object.clone()), interface);
        resolver.resolve(scope.scope(), wrapper.into());
    }
    Some(resolver.get_promise(scope.scope()))
}

/// Settles `resolver` to reflect `status`/`error_kind` when its promise is
/// still pending; returns whether a transition occurred.
fn settle_font_face_resolver<'s>(
    scope: &mut Scope<'_, 's, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    face: &Persistent<dom::FontFace>,
    interface: usize,
    status: dom::FontFaceLoadStatus,
    error_kind: Option<dom::FontFaceErrorKind>,
) -> bool {
    if resolver.get_promise(scope.scope()).state() != v8::PromiseState::Pending {
        return false;
    }
    match status {
        dom::FontFaceLoadStatus::Loaded => {
            let wrapper = wrapper_of(scope, &ObjectRoot::FontFace(face.clone()), interface);
            resolver.resolve(scope.scope(), wrapper.into());
            true
        }
        dom::FontFaceLoadStatus::Error => {
            let name = match error_kind {
                Some(dom::FontFaceErrorKind::NetworkError) => dom_api::ExceptionName::Network,
                Some(dom::FontFaceErrorKind::SyntaxError) | None => dom_api::ExceptionName::Syntax,
            };
            if let Some(reason) = rejection(scope, &ApiError::dom(name)) {
                resolver.reject(scope.scope(), reason);
                return true;
            }
            false
        }
        dom::FontFaceLoadStatus::Unloaded | dom::FontFaceLoadStatus::Loading => false,
    }
}

/// Resolves or rejects `face`'s already-materialized `loaded` promise without
/// eagerly allocating one when script has never observed `.loaded`.
pub(crate) fn settle_font_face_promise(
    scope: &mut Scope<'_, '_, '_>,
    face: &Persistent<dom::FontFace>,
) -> bool {
    let interface = const { dom_api::declare::interface_index("FontFace") };
    let (kept, status, error_kind) = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let target = face.get(cx.gc);
            let edge = cx.font_face_loaded_promise_edge(target);
            (
                no_gc.strong_resolver(edge),
                cx.font_face_status(target),
                cx.font_face_rejection(target),
            )
        })
    };
    let Some(resolver) = kept else {
        return false;
    };
    settle_font_face_resolver(scope, resolver, face, interface, status, error_kind)
}

/// Resolves `set`'s currently cached `ready` promise (if one exists for the
/// current generation and is still pending).
pub(crate) fn settle_font_face_set_ready(
    scope: &mut Scope<'_, '_, '_>,
    set: &Persistent<dom::EventTargetImpl>,
) {
    let interface = const { dom_api::declare::interface_index("FontFaceSet") };
    let (kept, status) = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let target = set.get(cx.gc);
            let current_gen = cx.font_face_set_ready_generation(target);
            let stored_gen = cx.font_face_set_ready_promise_generation(target);
            let resolver = (current_gen == stored_gen)
                .then(|| no_gc.strong_resolver(cx.font_face_set_ready_promise_edge(target)))
                .flatten();
            (resolver, cx.font_face_set_status(target))
        })
    };
    if let Some(resolver) = kept
        && status == dom::FontFaceSetLoadStatus::Loaded
        && resolver.get_promise(scope.scope()).state() == v8::PromiseState::Pending
    {
        let wrapper = wrapper_of(scope, &ObjectRoot::EventTarget(set.clone()), interface);
        resolver.resolve(scope.scope(), wrapper.into());
    }
}

fn font_load_private<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &'static str,
) -> v8::Local<'s, v8::Private> {
    let key = templates::string(scope, name);
    v8::Private::for_api(scope, Some(key))
}

fn take_font_load_resolver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    promise_id: u64,
) -> Option<v8::Local<'s, v8::PromiseResolver>> {
    let global = {
        let mut dom_scope = crate::state::scope(scope)?;
        let (state, _) = dom_scope.state_mut();
        state.font_load_promises.remove(&promise_id)?
    };
    Some(v8::Local::new(scope, global))
}

fn font_face_load_fulfilled(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok(entry) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let shared_key = font_load_private(scope, "machopo:font-load-shared");
    let index_key = font_load_private(scope, "machopo:font-load-index");
    let resolver_key = font_load_private(scope, "machopo:font-load-resolver");
    let results_key = font_load_private(scope, "machopo:font-load-results");
    let remaining_key = font_load_private(scope, "machopo:font-load-remaining");
    let Some(shared) = entry
        .get_private(scope, shared_key)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let Some(index) = entry
        .get_private(scope, index_key)
        .and_then(|value| value.uint32_value(scope))
    else {
        return;
    };
    let Some(promise_id) = shared
        .get_private(scope, resolver_key)
        .and_then(|value| v8::Local::<v8::BigInt>::try_from(value).ok())
        .map(|value| value.u64_value().0)
    else {
        return;
    };
    let Some(results) = shared
        .get_private(scope, results_key)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
    else {
        return;
    };
    let Some(remaining) = shared
        .get_private(scope, remaining_key)
        .and_then(|value| value.uint32_value(scope))
    else {
        return;
    };
    let Some(next) = remaining.checked_sub(1) else {
        return;
    };
    let next_value = v8::Integer::new_from_unsigned(scope, next);
    shared.set_private(scope, remaining_key, next_value.into());
    if let Some(key) = v8::Integer::new_from_unsigned(scope, index).to_string(scope) {
        results.create_data_property(scope, key.into(), args.get(0));
    }
    if next == 0
        && let Some(resolver) = take_font_load_resolver(scope, promise_id)
    {
        resolver.resolve(scope, results.into());
    }
}

fn font_face_load_rejected(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok(promise_id) = v8::Local::<v8::BigInt>::try_from(args.data()) else {
        return;
    };
    if let Some(resolver) = take_font_load_resolver(scope, promise_id.u64_value().0) {
        resolver.reject(scope, args.get(0));
    }
}

/// Combines every matched face's `loaded` promise using native `then2` handlers
/// and null-prototype private-slot state so page overrides of `Promise.all` or
/// `Array.prototype` cannot interfere (WebIDL "wait for all").
fn font_faces_load_promise<'s>(
    scope: &mut Scope<'_, 's, '_>,
    faces: &[(Persistent<dom::FontFace>, usize)],
) -> Option<v8::Local<'s, v8::Promise>> {
    let (Ok(len_i32), Ok(len_u32)) = (i32::try_from(faces.len()), u32::try_from(faces.len()))
    else {
        exception::throw_range_error(scope.scope(), "Too many matched font faces");
        return None;
    };
    let mut inner_promises = Vec::with_capacity(faces.len());
    for (face, interface) in faces {
        inner_promises.push(font_face_promise(scope, face, *interface)?);
    }
    let (promise_id, promise) = {
        let v8_scope = scope.scope();
        let results = v8::Array::new(v8_scope, len_i32);
        let resolver = v8::PromiseResolver::new(v8_scope)?;
        let promise = resolver.get_promise(v8_scope);
        if inner_promises.is_empty() {
            resolver.resolve(v8_scope, results.into());
            return Some(promise);
        }
        let global_resolver = v8::Global::new(v8_scope, resolver);
        let promise_id = {
            let (state, _) = scope.state_mut();
            let id = state.next_font_load_promise.get_next();
            state.font_load_promises.insert(id, global_resolver);
            id
        };
        let v8_scope = scope.scope();
        let promise_id_value = v8::BigInt::new_from_u64(v8_scope, promise_id);
        let null = v8::null(v8_scope);
        let shared = v8::Object::with_prototype_and_properties(v8_scope, null.into(), &[], &[]);
        let shared_key = font_load_private(v8_scope, "machopo:font-load-shared");
        let index_key = font_load_private(v8_scope, "machopo:font-load-index");
        let resolver_key = font_load_private(v8_scope, "machopo:font-load-resolver");
        let results_key = font_load_private(v8_scope, "machopo:font-load-results");
        let remaining_key = font_load_private(v8_scope, "machopo:font-load-remaining");
        let remaining_value = v8::Integer::new_from_unsigned(v8_scope, len_u32);
        shared.set_private(v8_scope, resolver_key, promise_id_value.into());
        shared.set_private(v8_scope, results_key, results.into());
        shared.set_private(v8_scope, remaining_key, remaining_value.into());
        let Some(on_reject) = v8::Function::builder(font_face_load_rejected)
            .data(promise_id_value.into())
            .build(v8_scope)
        else {
            let _ = take_font_load_resolver(v8_scope, promise_id);
            return None;
        };
        for (index, inner) in inner_promises.into_iter().enumerate() {
            let Ok(index_u32) = u32::try_from(index) else {
                let _ = take_font_load_resolver(v8_scope, promise_id);
                return None;
            };
            let entry = v8::Object::with_prototype_and_properties(v8_scope, null.into(), &[], &[]);
            let index_value = v8::Integer::new_from_unsigned(v8_scope, index_u32);
            entry.set_private(v8_scope, shared_key, shared.into());
            entry.set_private(v8_scope, index_key, index_value.into());
            let Some(on_fulfill) = v8::Function::builder(font_face_load_fulfilled)
                .data(entry.into())
                .build(v8_scope)
            else {
                let _ = take_font_load_resolver(v8_scope, promise_id);
                return None;
            };
            if inner.then2(v8_scope, on_fulfill, on_reject).is_none() {
                let _ = take_font_load_resolver(v8_scope, promise_id);
                return None;
            }
        }
        (promise_id, promise)
    };
    let _ = promise_id;
    Some(promise)
}

/// Returns `face`'s cached `[SameObject]` `loaded` promise, creating and
/// settling it to match `face`'s current status when still pending.
fn font_face_promise<'s>(
    scope: &mut Scope<'_, 's, '_>,
    face: &Persistent<dom::FontFace>,
    interface: usize,
) -> Option<v8::Local<'s, v8::Promise>> {
    let (kept, status, error_kind) = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let target = face.get(cx.gc);
            let edge = cx.font_face_loaded_promise_edge(target);
            (
                no_gc.strong_resolver(edge),
                cx.font_face_status(target),
                cx.font_face_rejection(target),
            )
        })
    };
    let resolver = match kept {
        Some(resolver) => resolver,
        None => {
            let resolver = v8::PromiseResolver::new(scope.scope())?;
            {
                let (state, mut no_gc) = scope.state();
                state.dom.read(|cx| {
                    let edge = cx.font_face_loaded_promise_edge(face.get(cx.gc));
                    no_gc.set_strong(edge, resolver.into());
                });
            }
            // Match Blink's `ScriptPromisePropertyBase` so inspecting `.loaded`
            // identity on a rejected `FontFace` without a handler does not fire
            // a spurious unhandled rejection while callers awaiting it still
            // observe the rejection reason.
            resolver.get_promise(scope.scope()).mark_as_handled();
            resolver
        }
    };
    let promise = resolver.get_promise(scope.scope());
    settle_font_face_resolver(scope, resolver, face, interface, status, error_kind);
    Some(promise)
}

/// Returns `set`'s `ready` promise for its current `ready_generation`, minting
/// a fresh promise whenever `status` has cycled from `"loaded"` to `"loading"`.
fn font_face_set_ready_promise<'s>(
    scope: &mut Scope<'_, 's, '_>,
    set: &Persistent<dom::EventTargetImpl>,
    interface: usize,
) -> Option<v8::Local<'s, v8::Promise>> {
    let (kept, current_gen, status) = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let target = set.get(cx.gc);
            let current_gen = cx.font_face_set_ready_generation(target);
            let stored_gen = cx.font_face_set_ready_promise_generation(target);
            let resolver = (current_gen == stored_gen)
                .then(|| no_gc.strong_resolver(cx.font_face_set_ready_promise_edge(target)))
                .flatten();
            (resolver, current_gen, cx.font_face_set_status(target))
        })
    };
    let resolver = match kept {
        Some(resolver) => resolver,
        None => {
            let resolver = v8::PromiseResolver::new(scope.scope())?;
            {
                let (state, mut no_gc) = scope.state();
                state.dom.read(|cx| {
                    let target = set.get(cx.gc);
                    let edge = cx.font_face_set_ready_promise_edge(target);
                    no_gc.set_strong(edge, resolver.into());
                    cx.set_font_face_set_ready_promise_generation(target, current_gen);
                });
            }
            resolver
        }
    };
    let promise = resolver.get_promise(scope.scope());
    if status == dom::FontFaceSetLoadStatus::Loaded && promise.state() == v8::PromiseState::Pending
    {
        let wrapper = wrapper_of(scope, &ObjectRoot::EventTarget(set.clone()), interface);
        resolver.resolve(scope.scope(), wrapper.into());
    }
    Some(promise)
}

/// `history`'s state (`history.state`): the deserialization its edge
/// keeps, or, if it is stale, the state deserialized in the current
/// context (`null` for none, or one that doesn't deserialize) and kept
/// there: the same object until the state changes.
pub(crate) fn history_state<'s>(
    scope: &mut Scope<'_, 's, '_>,
    history: &Persistent<dom::History>,
) -> v8::Local<'s, v8::Value> {
    let kept = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let history = history.get(cx.gc);
            let (edge, fresh) = cx.history_state_edge(history);
            if fresh {
                Ok(no_gc.strong_value(edge))
            } else {
                Err(cx.history_serialized_state(history))
            }
        })
    };
    let serialized = match kept {
        Ok(Some(value)) => return value,
        Ok(None) => return v8::null(scope.scope()).into(),
        Err(serialized) => serialized,
    };
    let value = serialized
        .and_then(|stored| crate::serialize::deserialize_stored(scope.scope(), stored))
        .unwrap_or_else(|| v8::null(scope.scope()).into());
    let (state, mut no_gc) = scope.state();
    state.dom.read(|cx| {
        let history = history.get(cx.gc);
        no_gc.set_strong_value(cx.history_state_edge(history).0, value);
        cx.set_history_state_fresh(history);
    });
    value
}

/// `entry`'s `detail`: the deserialization its edge keeps, or, if it is
/// none yet, its serialization deserialized in the current context (`null`
/// for none) and kept there: the same object each time.
fn entry_detail<'s>(
    scope: &mut Scope<'_, 's, '_>,
    entry: &Persistent<dom::PerformanceEntry>,
) -> v8::Local<'s, v8::Value> {
    let kept = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let entry = entry.get(cx.gc);
            let (edge, fresh) = cx.performance_entry_detail_edge(entry);
            if fresh {
                Ok(no_gc.strong_value(edge))
            } else {
                Err(cx.performance_entry_detail(entry).cloned())
            }
        })
    };
    let value = match kept {
        Ok(value) => return value.unwrap_or_else(|| v8::null(scope.scope()).into()),
        Err(serialized) => deserialized_or_null(scope, serialized),
    };
    let (state, mut no_gc) = scope.state();
    state.dom.read(|cx| {
        let entry = entry.get(cx.gc);
        no_gc.set_strong_value(cx.performance_entry_detail_edge(entry).0, value);
        cx.set_performance_entry_detail_fresh(entry);
    });
    value
}

/// `notification`'s `data`, as `entry_detail`.
fn notification_data<'s>(
    scope: &mut Scope<'_, 's, '_>,
    notification: &Persistent<dom::EventTargetImpl>,
) -> v8::Local<'s, v8::Value> {
    let kept = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let notification = notification.get(cx.gc);
            let (edge, fresh) = cx.notification_data_edge(notification);
            if fresh {
                Ok(no_gc.strong_value(edge))
            } else {
                Err(cx.notification_values(notification).data.clone())
            }
        })
    };
    let value = match kept {
        Ok(value) => return value.unwrap_or_else(|| v8::null(scope.scope()).into()),
        Err(serialized) => deserialized_or_null(scope, serialized),
    };
    let (state, mut no_gc) = scope.state();
    state.dom.read(|cx| {
        let notification = notification.get(cx.gc);
        no_gc.set_strong_value(cx.notification_data_edge(notification).0, value);
        cx.set_notification_data_fresh(notification);
    });
    value
}

/// `serialized` deserialized in the current context; `null` for none, or
/// one that can't be.
fn deserialized_or_null<'s>(
    scope: &mut Scope<'_, 's, '_>,
    serialized: Option<dom::StoredSerializedValue>,
) -> v8::Local<'s, v8::Value> {
    serialized
        .and_then(|stored| crate::serialize::deserialize_stored(scope.scope(), stored))
        .unwrap_or_else(|| v8::null(scope.scope()).into())
}

/// `reader`'s `ArrayBuffer` result: the buffer its edge keeps, or, if it
/// is stale, one made of the result's bytes in the current context and kept
/// there: the same one for the read. `null` if the result is none.
fn reader_error<'s>(
    scope: &mut Scope<'_, 's, '_>,
    reader: &Persistent<dom::EventTargetImpl>,
) -> v8::Local<'s, v8::Value> {
    let kept = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let reader = reader.get(cx.gc);
            if !cx.file_reader_has_error(reader) {
                return Ok(None);
            }
            let (edge, fresh) = cx.file_reader_error_edge(reader);
            if fresh {
                Ok(no_gc.strong_value(edge))
            } else {
                Err(())
            }
        })
    };
    match kept {
        Ok(Some(value)) => return value,
        Ok(None) => return v8::null(scope.scope()).into(),
        Err(()) => {}
    }
    let Some(exc) = exception::new_dom_exception(
        scope,
        "NotReadableError",
        "The requested file could not be read.",
    ) else {
        return v8::null(scope.scope()).into();
    };
    let value: v8::Local<'s, v8::Value> = exc.into();
    let (state, mut no_gc) = scope.state();
    state.dom.read(|cx| {
        let reader = reader.get(cx.gc);
        no_gc.set_strong_value(cx.file_reader_error_edge(reader).0, value);
        cx.set_file_reader_error_fresh(reader);
    });
    value
}

fn reader_buffer<'s>(
    scope: &mut Scope<'_, 's, '_>,
    reader: &Persistent<dom::EventTargetImpl>,
) -> v8::Local<'s, v8::Value> {
    let kept = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let reader = reader.get(cx.gc);
            let (edge, fresh) = cx.file_reader_buffer_edge(reader);
            if fresh {
                Ok(no_gc.strong_value(edge))
            } else {
                Err(cx.file_reader_result(reader))
            }
        })
    };
    let bytes = match kept {
        Ok(Some(value)) => return value,
        Err(dom::FileReaderResult::Bytes(bytes)) => bytes,
        Ok(None) | Err(_) => return v8::null(scope.scope()).into(),
    };
    let buffer: v8::Local<'s, v8::Value> = bindings::new_array_buffer(scope.scope(), &bytes).into();
    let (state, mut no_gc) = scope.state();
    state.dom.read(|cx| {
        let reader = reader.get(cx.gc);
        no_gc.set_strong_value(cx.file_reader_buffer_edge(reader).0, buffer);
        cx.set_file_reader_buffer_fresh(reader);
    });
    buffer
}

/// `xhr`'s cached `ArrayBuffer` or parsed JSON response (`responseType == "arraybuffer"`
/// or `"json"`): materialized once per completed request and reused across reads.
fn xhr_response_value<'s>(
    scope: &mut Scope<'_, 's, '_>,
    xhr: &Persistent<dom::EventTargetImpl>,
) -> v8::Local<'s, v8::Value> {
    let cached = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let xhr = xhr.get(cx.gc);
            let (edge, computed, is_null) = cx.xhr_response_js_edge(xhr);
            if computed {
                Ok((!is_null).then(|| no_gc.strong_value(edge)).flatten())
            } else {
                // Taken: the request is done, and the value made of them is
                // kept, so nothing reads them again (Blink lets go of them too).
                Err(cx.with_xhr_state(xhr, |s| {
                    (s.response_type, std::mem::take(&mut s.received_bytes))
                }))
            }
        })
    };
    let (response_type, bytes) = match cached {
        Ok(Some(value)) => return value,
        Ok(None) => return v8::null(scope.scope()).into(),
        Err(pair) => pair,
    };
    let value: Option<v8::Local<'s, v8::Value>> = match response_type {
        dom::XhrResponseType::ArrayBuffer => {
            Some(bindings::new_array_buffer(scope.scope(), &bytes).into())
        }
        dom::XhrResponseType::Json => {
            let trimmed = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
            let text = String::from_utf8_lossy(trimmed);
            let v8_scope = scope.scope();
            let Some(string) = v8::String::new(v8_scope, &text) else {
                return v8::null(v8_scope).into();
            };
            let mut terminated = false;
            let parsed = {
                v8::tc_scope!(let tc, v8_scope);
                match v8::json::parse(tc, string) {
                    Some(parsed) => Some(parsed),
                    None if tc.has_terminated() => {
                        bindings::stop_again(tc);
                        terminated = true;
                        None
                    }
                    None => None,
                }
            };
            if terminated {
                return v8::null(scope.scope()).into();
            }
            parsed
        }
        _ => None,
    };
    match value {
        Some(val) => {
            let (state, mut no_gc) = scope.state();
            state.dom.read(|cx| {
                let xhr = xhr.get(cx.gc);
                no_gc.set_strong_value(cx.xhr_response_js_edge(xhr).0, val);
                cx.with_xhr_state(xhr, |s| {
                    s.response_object_computed = true;
                    s.response_object_is_null = false;
                });
            });
            val
        }
        None => {
            let (state, _) = scope.state();
            state.dom.read(|cx| {
                cx.with_xhr_state(xhr.get(cx.gc), |s| {
                    s.response_object_computed = true;
                    s.response_object_is_null = true;
                });
            });
            v8::null(scope.scope()).into()
        }
    }
}

/// `value` as `(sequence<sequence<S>> or record<S, S> or S)`, `S` a
/// `USVString`, or with `bytes` a `ByteString` (no string branch: the
/// caller checked it is an object; a string with a character past U+00FF
/// a `TypeError`, thrown).
fn string_pairs<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    bytes: bool,
) -> Option<dom_api::StringPairsArg> {
    let convert = |scope: &mut v8::PinScope<'s, '_>,
                   value: v8::Local<'s, v8::Value>|
     -> Option<String> {
        let string = value.to_string(scope)?.to_rust_string_lossy(scope);
        if bytes && string.chars().any(|c| u32::from(c) > 0xFF) {
            crate::throw_type_error(
                scope,
                "Cannot convert to a ByteString because it contains a character outside the range 0-255.",
            );
            return None;
        }
        Some(string)
    };
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        return Some(dom_api::StringPairsArg::String(convert(scope, value)?));
    };
    // WebIDL's union: an object with an `@@iterator` method is the
    // sequence's.
    let symbol = v8::Symbol::get_iterator(scope);
    let method = object.get(scope, symbol.into())?;
    if !method.is_null_or_undefined() {
        let mut items = Vec::new();
        crate::observable_array::for_each_item(scope, value, |scope, item| {
            let mut strings = Vec::new();
            crate::observable_array::for_each_item(scope, item, |scope, string| {
                strings.push(convert(scope, string)?);
                Some(())
            })?;
            items.push(strings);
            Some(())
        })?;
        return Some(dom_api::StringPairsArg::Sequences(items));
    }
    // A record (WebIDL's conversion): for each of its own keys, in order,
    // its property's descriptor read; an enumerable one's key converted (a
    // symbol's a `TypeError`), then its value read and converted.
    let keys = object.get_own_property_names(
        scope,
        v8::GetPropertyNamesArgs {
            mode: v8::KeyCollectionMode::OwnOnly,
            property_filter: v8::PropertyFilter::ALL_PROPERTIES,
            index_filter: v8::IndexFilter::IncludeIndices,
            key_conversion: v8::KeyConversionMode::ConvertToString,
        },
    )?;
    let mut entries = Vec::new();
    for at in 0..keys.length() {
        let key = keys.get_index(scope, at)?;
        let Ok(property) = v8::Local::<v8::Name>::try_from(key) else {
            continue;
        };
        let descriptor = object.get_own_property_descriptor(scope, property)?;
        // Gone since the keys were read.
        let Ok(descriptor) = v8::Local::<v8::Object>::try_from(descriptor) else {
            continue;
        };
        let enumerable = crate::templates::string(scope, "enumerable");
        if !descriptor
            .get(scope, enumerable.into())?
            .boolean_value(scope)
        {
            continue;
        }
        if key.is_symbol() {
            crate::throw_type_error(scope, "Cannot convert a Symbol value to a string");
            return None;
        }
        let name = convert(scope, key)?;
        let item = object.get(scope, key)?;
        let value = convert(scope, item)?;
        // Two keys the same once lone surrogates are replaced: WebIDL's
        // record sets the first's value.
        match entries.iter_mut().find(|(other, _)| *other == name) {
            Some((_, old)) => *old = value,
            None => entries.push((name, value)),
        }
    }
    Some(dom_api::StringPairsArg::Record(entries))
}

/// The DOM's pending promises numbered `promises` (their resolvers kept in
/// the state) resolved with undefined, or rejected with `error` made a
/// JS value once (`ScriptHost::settle_promises`).
/// The DOM's pending promise numbered `promise` (a blob read's, kept by the
/// engine) resolved with `read`'s string, or a new buffer of its bytes
/// (a `Uint8Array` of it for `bytes()`); nothing if its resolver is gone.
pub(crate) fn resolve_promise_with_read(
    scope: &mut Scope<'_, '_, '_>,
    promise: u64,
    read: dom::BlobRead,
) {
    let Some(resolver) = scope.state_mut().0.when_defined.remove(&promise) else {
        return;
    };
    if matches!(read, dom::BlobRead::Error) {
        if let Some(exc) = exception::new_dom_exception(
            scope,
            "NotReadableError",
            "The requested file could not be read.",
        ) {
            let scope = scope.scope();
            let resolver = v8::Local::new(scope, resolver);
            resolver.reject(scope, exc.into());
        }
        return;
    }
    let scope = scope.scope();
    let value: v8::Local<'_, v8::Value> = match read {
        dom::BlobRead::Text(text) => match strings::new_string(scope, &text) {
            Some(string) => string.into(),
            None => {
                let resolver = v8::Local::new(scope, resolver);
                let message =
                    v8::String::new(scope, "Invalid string length").expect("a short string");
                let error = v8::Exception::range_error(scope, message);
                resolver.reject(scope, error);
                return;
            }
        },
        dom::BlobRead::Json(text) => {
            let Some(string) = strings::new_string(scope, &text) else {
                let resolver = v8::Local::new(scope, resolver);
                let message =
                    v8::String::new(scope, "Invalid string length").expect("a short string");
                let error = v8::Exception::range_error(scope, message);
                resolver.reject(scope, error);
                return;
            };
            let parsed = {
                v8::tc_scope!(let tc, scope);
                match v8::json::parse(tc, string) {
                    Some(value) => Ok(value),
                    None => match tc.exception() {
                        Some(exc) => Err(exc),
                        None => return,
                    },
                }
            };
            let resolver = v8::Local::new(scope, resolver);
            match parsed {
                Ok(value) => {
                    resolver.resolve(scope, value);
                }
                Err(exc) => {
                    resolver.reject(scope, exc);
                }
            }
            return;
        }
        dom::BlobRead::Error => return,
        dom::BlobRead::Bytes { bytes, view } => {
            let len = bytes.len();
            let buffer = bindings::new_array_buffer(scope, &bytes);
            if view {
                v8::Uint8Array::new(scope, buffer, 0, len)
                    .expect("an array of a buffer's length")
                    .into()
            } else {
                buffer.into()
            }
        }
    };
    let resolver = v8::Local::new(scope, resolver);
    resolver.resolve(scope, value);
}

fn build_rejection_reason<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    error: &ApiError,
) -> Option<v8::Local<'s, v8::Value>> {
    v8::tc_scope!(let tc, scope);
    {
        let mut inner = crate::state::scope(tc)?;
        match error {
            ApiError::Type(message) => crate::throw_type_error(inner.scope(), message),
            ApiError::Range(message) => crate::strings::throw_range_error(inner.scope(), message),
            ApiError::Dom(exception) => exception::throw_dom_exception(
                &mut inner,
                exception.name.name(),
                &exception.message,
            ),
            ApiError::Aborted(signal) => throw_abort_reason(&mut inner, &signal.0),
            ApiError::Thrown => throw_script_threw(inner.scope()),
        }
    }
    tc.exception()
}

pub(crate) fn resolve_promise_bool(scope: &mut Scope<'_, '_, '_>, promise: u64, value: bool) {
    if crate::listeners::stopped(scope.scope()) {
        return;
    }
    let Some(resolver) = scope.state_mut().0.when_defined.remove(&promise) else {
        return;
    };
    let scope = scope.scope();
    let resolver = v8::Local::new(scope, resolver);
    let val = v8::Boolean::new(scope, value);
    resolver.resolve(scope, val.into());
}

/// The DOM's pending promise numbered `promise` resolved with the string
/// `value`.
pub(crate) fn resolve_promise_string(scope: &mut Scope<'_, '_, '_>, promise: u64, value: &str) {
    if crate::listeners::stopped(scope.scope()) {
        return;
    }
    let Some(resolver) = scope.state_mut().0.when_defined.remove(&promise) else {
        return;
    };
    let scope = scope.scope();
    let resolver = v8::Local::new(scope, resolver);
    let value = v8::String::new(scope, value).expect("shorter than a string may be");
    resolver.resolve(scope, value.into());
}

/// The DOM's pending promise numbered `promise` resolved with a new object
/// with `members`, a dictionary's.
pub(crate) fn resolve_promise_with_dictionary(
    scope: &mut Scope<'_, '_, '_>,
    promise: u64,
    members: Vec<(&'static str, dom_api::typed::DictValue)>,
) {
    if crate::listeners::stopped(scope.scope()) {
        return;
    }
    let Some(resolver) = scope.state_mut().0.when_defined.remove(&promise) else {
        return;
    };
    let scope = scope.scope();
    let resolver = v8::Local::new(scope, resolver);
    let object = dictionary(scope, members);
    resolver.resolve(scope, object);
}

pub(crate) fn settle_promises(
    scope: &mut Scope<'_, '_, '_>,
    promises: &[u64],
    error: Option<&ApiError>,
) {
    if crate::listeners::stopped(scope.scope()) {
        return;
    }
    let resolvers: Vec<v8::Global<v8::PromiseResolver>> = {
        let (state, _) = scope.state_mut();
        promises
            .iter()
            .filter_map(|id| state.when_defined.remove(id))
            .collect()
    };
    if resolvers.is_empty() {
        return;
    }
    let scope = scope.scope();
    let current_ctx = scope.get_current_context();
    let mut cached_reason: Option<Option<v8::Local<'_, v8::Value>>> = None;
    for resolver in resolvers {
        let resolver = v8::Local::new(scope, resolver);
        match error {
            Some(err) => {
                let target_ctx = resolver.get_creation_context(scope).unwrap_or(current_ctx);
                if target_ctx == current_ctx {
                    let reason =
                        *cached_reason.get_or_insert_with(|| build_rejection_reason(scope, err));
                    if let Some(reason) = reason {
                        resolver.reject(scope, reason);
                    }
                } else {
                    let target_scope = &mut v8::ContextScope::new(scope, target_ctx);
                    if let Some(reason) = build_rejection_reason(target_scope, err) {
                        resolver.reject(target_scope, reason);
                    }
                }
            }
            None => {
                let undefined = v8::undefined(scope);
                resolver.resolve(scope, undefined.into());
            }
        }
    }
}

/// An upgrade's construction (`ScriptHost::upgrade_element`): the
/// constructor constructed, in a `TryCatch`: what it threw, or a
/// `TypeError` if it gave another object than `element`'s wrapper,
/// reported at its realm.
pub(crate) fn upgrade_element(
    scope: &mut Scope<'_, '_, '_>,
    definition: &Persistent<dom::CustomElementDefinition>,
    element: &Persistent<Node>,
) -> bool {
    if crate::listeners::stopped(scope.scope()) {
        return false;
    }
    let Some(constructor) = constructor_of(scope, definition) else {
        return false;
    };
    let upgradable = {
        let (state, _) = scope.state();
        state.dom.read(|cx| {
            dom_api::check_custom_element_upgradable(
                &ApiCx::new(cx),
                definition.get(cx.gc),
                element.get(cx.gc),
            )
        })
    };
    v8::tc_scope!(let tc, scope.scope());
    if let Err(error) = upgradable {
        throw_in(tc, error);
        listeners::report_caught(tc, ReportAt::RealmOf(constructor.into()));
        return false;
    }
    let Some(made) = constructor.new_instance(tc, &[]) else {
        listeners::report_caught(tc, ReportAt::RealmOf(constructor.into()));
        return false;
    };
    let Some(mut scope) = state::scope(tc) else {
        return false;
    };
    let (state, mut no_gc) = scope.state();
    let same = state
        .dom
        .read(|cx| no_gc.wrapper(cx.wrapper_edge(element.get(cx.gc))))
        .is_some_and(|wrapper| wrapper == made);
    if !same {
        crate::throw_type_error(
            tc,
            "Failed to upgrade: the custom element's constructor did not produce the element being upgraded",
        );
        listeners::report_caught(tc, ReportAt::RealmOf(constructor.into()));
    }
    same
}

/// A lifecycle callback's call (`ScriptHost::call_lifecycle_callback`):
/// the definition's function, `this` the element (its wrapper made if it
/// has none), its arguments (`adoptedCallback`'s documents,
/// `attributeChangedCallback`'s name, values and namespace, null for
/// none), in a `TryCatch`: what it throws reported at its realm.
pub(crate) fn call_lifecycle_callback(
    scope: &mut Scope<'_, '_, '_>,
    element: &Persistent<Node>,
    definition: &Persistent<dom::CustomElementDefinition>,
    callback: dom_api::LifecycleCallback,
) {
    if crate::listeners::stopped(scope.scope()) {
        return;
    }
    use dom_api::LifecycleCallback as Which;
    let (function, this, documents) = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let edges = cx.definition_edges(definition.get(cx.gc));
            let edge = match &callback {
                Which::Connected => edges.connected,
                Which::Disconnected => edges.disconnected,
                Which::Adopted(..) => edges.adopted,
                Which::AttributeChanged { .. } => edges.attribute_changed,
            };
            let function = no_gc.strong_value(edge);
            let this = listeners::have(&mut no_gc, cx, ObjectRef::Node(element.get(cx.gc)));
            let documents = match &callback {
                Which::Adopted(old, new) => Some((
                    listeners::have(&mut no_gc, cx, ObjectRef::Node(old.get(cx.gc))),
                    listeners::have(&mut no_gc, cx, ObjectRef::Node(new.get(cx.gc))),
                )),
                _ => None,
            };
            (function, this, documents)
        })
    };
    let Some(function) =
        function.and_then(|function| v8::Local::<v8::Function>::try_from(function).ok())
    else {
        return;
    };
    let this = listeners::wrap(scope, this);
    let mut arguments: Vec<v8::Local<'_, v8::Value>> = Vec::new();
    match callback {
        Which::Connected | Which::Disconnected => {}
        Which::Adopted(..) => {
            let (old, new) = documents.expect("an adoption's documents");
            arguments.push(listeners::wrap(scope, old).into());
            arguments.push(listeners::wrap(scope, new).into());
        }
        Which::AttributeChanged {
            name,
            old,
            new,
            namespace,
        } => {
            for value in [Some(name), old, new, namespace] {
                let value = match value {
                    Some(string) => match strings::new_string(scope.scope(), &string) {
                        Some(string) => string.into(),
                        None => return,
                    },
                    None => v8::null(scope.scope()).into(),
                };
                arguments.push(value);
            }
        }
    }
    listeners::in_realm_of(scope, function.into(), |scope| {
        v8::tc_scope!(let tc, scope.scope());
        if function.call(tc, this.into(), &arguments).is_none() {
            listeners::report_caught(tc, ReportAt::RealmOf(function.into()));
        }
    });
}

/// `definition`'s constructor, as a function.
fn constructor_of<'s>(
    scope: &mut Scope<'_, 's, '_>,
    definition: &Persistent<dom::CustomElementDefinition>,
) -> Option<v8::Local<'s, v8::Function>> {
    let (state, mut no_gc) = scope.state();
    let value = state
        .dom
        .read(|cx| no_gc.strong_value(cx.definition_edges(definition.get(cx.gc)).constructor))?;
    v8::Local::<v8::Function>::try_from(value).ok()
}

/// What `error` throws, thrown in `tc` (to be caught there).
fn throw_in(tc: &mut v8::PinnedRef<'_, v8::TryCatch<v8::HandleScope>>, error: ApiError) {
    let Some(mut inner) = state::scope(tc) else {
        return;
    };
    match error {
        ApiError::Type(message) => crate::throw_type_error(inner.scope(), &message),
        ApiError::Range(message) => crate::strings::throw_range_error(inner.scope(), &message),
        ApiError::Dom(exception) => {
            exception::throw_dom_exception(&mut inner, exception.name.name(), &exception.message)
        }
        ApiError::Aborted(signal) => throw_abort_reason(&mut inner, &signal.0),
        ApiError::Thrown => throw_script_threw(inner.scope()),
    }
}

/// `ApiError::Thrown` where a reason is made of an error in a `TryCatch`
/// of its own (a promise's rejection), which what script threw outside
/// it isn't in: a `TypeError`. No member that rejects a promise runs the
/// script that gives the error (`define`'s reads, a traversal's filter).
fn throw_script_threw(scope: &mut v8::PinScope<'_, '_>) {
    crate::throw_type_error(scope, "script threw");
}

/// An aborted signal's reason (`ApiError::Aborted`) thrown in `scope`:
/// what its edge holds, read in an operation of its own (the member's is
/// over); undefined if it holds nothing.
pub(crate) fn throw_abort_reason(
    scope: &mut Scope<'_, '_, '_>,
    signal: &Persistent<dom::EventTargetImpl>,
) {
    let reason = {
        let (state, mut no_gc) = scope.state();
        // Allocates nothing: a read.
        state.dom.read(|cx| {
            cx.abort_reason(signal.get(cx.gc))
                .and_then(|edge| no_gc.strong_value(edge))
        })
    };
    let reason = reason.unwrap_or_else(|| v8::undefined(scope.scope()).into());
    bindings::throw(scope.scope(), reason);
}

/// The engine's number for `object` (V8's identity hash, as Blink's
/// `V8CustomElementConstructorHashTraits`), its bits.
pub(crate) fn number(object: v8::Local<'_, v8::Object>) -> u32 {
    u32::from_ne_bytes(object.get_identity_hash().get().to_ne_bytes())
}

/// One more wrapper made, for the tests.
pub(crate) fn count(wrappers_made: &Cell<u64>) {
    wrappers_made.set(wrappers_made.get().wrapping_add(1));
}

/// How many slots the names told by identity have (`Caches::name_slots`,
/// `Caches::attribute_slots`).
pub(crate) const NAME_SLOTS: usize = 1024;

/// What a name told by its string's identity names: each has its own
/// slots, and its own rule of which names are told so.
#[derive(Clone, Copy)]
pub(crate) enum NameUse {
    /// `createElement`'s local name (`dom_api::typed::is_plain_element_name`).
    Element,
    /// An attribute's qualified name
    /// (`dom_api::typed::is_plain_attribute_name`).
    Attribute,
}

impl NameUse {
    #[inline(always)]
    fn slots(self, caches: &Caches) -> &[Cell<u32>; NAME_SLOTS] {
        match self {
            Self::Element => &caches.name_slots,
            Self::Attribute => &caches.attribute_slots,
        }
    }
}

/// The slot of an internalized string's hash field: past its two type
/// bits (`Name::HashFieldTypeBits`), the hash's low bits.
#[inline(always)]
fn name_slot(hash: u32) -> usize {
    (hash >> 2) as usize & (NAME_SLOTS - 1)
}

/// The plain name (an element's, an attribute's: `named`) `string` is, told by its identity: a literal
/// is internalized, the one object of its characters in the isolate, and
/// so is the string the names' cache holds for the name. Its text isn't
/// read. None for a string that isn't internalized, or whose name wasn't
/// told by its text yet (`remember_name`).
#[inline(always)]
pub(crate) fn name_by_identity<'s>(
    caches: &Caches,
    no_gc: &mut bindings::InfoNoGc<'_, 's>,
    string: v8::Local<'s, v8::String>,
    named: NameUse,
) -> Option<NameId> {
    let hash = v8::machopo::internalized_hash(string)?;
    let id = named.slots(caches)[name_slot(hash)].get().checked_sub(1)?;
    let held = caches.names.get(usize::try_from(id).ok()?)?.as_ref()?;
    if !no_gc.same_object(string, held) {
        return None;
    }
    #[cfg(debug_assertions)]
    NAMES_BY_IDENTITY.set(NAMES_BY_IDENTITY.get().wrapping_add(1));
    Some(id)
}

#[cfg(debug_assertions)]
thread_local! {
    /// The names told by their strings' identity on this thread
    /// (`name_by_identity`), for the tests.
    static NAMES_BY_IDENTITY: Cell<u64> = const { Cell::new(0) };
}

/// How many names this thread's member calls told by their strings'
/// identity, the text not read. `None` in release builds. For tests.
pub fn names_by_identity_for_testing() -> Option<u64> {
    #[cfg(debug_assertions)]
    return Some(NAMES_BY_IDENTITY.get());
    #[cfg(not(debug_assertions))]
    None
}

/// `string` (internalized) remembered as the plain name `id` (`named`), for
/// `name_by_identity`: the names' cache holds it (it is the name's V8
/// string: the one of its characters), and its hash's slot the number.
#[cold]
#[inline(never)]
pub(crate) fn remember_name<'s>(
    state: &mut State,
    no_gc: &mut bindings::InfoNoGc<'_, 's>,
    string: v8::Local<'s, v8::String>,
    id: NameId,
    named: NameUse,
) {
    let Some(hash) = v8::machopo::internalized_hash(string) else {
        return;
    };
    let held = usize::try_from(id)
        .ok()
        .and_then(|index| state.caches.names.get(index))
        .is_some_and(Option::is_some);
    if !held {
        keep_name(state, id, no_gc.global(string));
    }
    named.slots(&state.caches)[name_slot(hash)].set(id.saturating_add(1));
}

/// What an attribute's qualified name is (`dom_api::Front::
/// look_up_attribute_name`), its text read in place: one with no ASCII
/// uppercase letter and no colon is looked up here, so that the operation
/// needn't again. The name only peeked at: nothing is made.
#[inline]
pub(crate) fn look_up_attribute_name(
    isolate: &v8::Isolate,
    name: &ArgString<'_>,
) -> dom_api::typed::AttributeLookup {
    use dom_api::typed::AttributeLookup;
    let text = name.peek(isolate);
    if text
        .bytes()
        .any(|byte| byte.is_ascii_uppercase() || byte == b':')
    {
        AttributeLookup::Unread
    } else {
        AttributeLookup::Lowercase(dom::names::find(text))
    }
}

/// What `createElement`'s local name says of its element in an HTML
/// document (`dom_api::Front::foresee_element`): by the name's number if
/// it is lowercase ASCII (as most are) and a name already (the element's,
/// lowercased in an HTML document); else `HTMLElement`'s, the wrapper
/// made again after if that isn't it. The name only peeked at: nothing is
/// made (V8 may collect as the wrapper is, after). The name's number a
/// word (`usize::MAX` for none):
/// two words come back in registers, where an `Option` of a number beside
/// a word is written to the caller's stack in halves, which it then reads
/// whole (a read the CPU can't forward from the two writes).
pub(crate) fn foresee_element_words(isolate: &v8::Isolate, name: &ArgString<'_>) -> (usize, usize) {
    let (id, interface) = foresee_element_parts(isolate, name);
    (
        id.map_or(usize::MAX, |id| usize::try_from(id).unwrap_or(usize::MAX)),
        interface,
    )
}

#[inline(always)]
fn foresee_element_parts(
    isolate: &v8::Isolate,
    name: &ArgString<'_>,
) -> (Option<dom::NameId>, usize) {
    let text = name.peek(isolate);
    if text.bytes().any(|byte| byte.is_ascii_uppercase()) {
        return (None, dom_api::declare::HTML_ELEMENT);
    }
    match dom::names::find(text) {
        Some(id) => (Some(id), dom_api::html_element_interface(id)),
        // A name no element had yet: as `html_element_interface` says of
        // one past the fixed ones.
        None if dom::is_valid_custom_element_name(text) => (None, dom_api::declare::HTML_ELEMENT),
        None => (None, dom_api::declare::HTML_UNKNOWN_ELEMENT),
    }
}

/// The name `id`'s V8 string (`text`), made now and kept in the isolate's
/// cache by the name's number; none if it is too long for V8.
/// Internalized: a name is a property's key too (a dictionary's member),
/// which V8 would internalize each time it looked one up.
fn make_name<'s>(
    scope: &mut Scope<'_, 's, '_>,
    id: NameId,
    text: &str,
) -> Option<v8::Local<'s, v8::String>> {
    let string = v8::String::new_from_utf8(
        scope.scope(),
        text.as_bytes(),
        v8::NewStringType::Internalized,
    )?;
    let global = v8::Global::new(scope.scope(), string);
    keep_name(scope.state_mut().0, id, global);
    Some(string)
}

/// The name `id`'s V8 string, kept in the isolate's cache by the name's
/// number and counted.
pub(crate) fn keep_name(state: &mut State, id: NameId, string: v8::Global<v8::String>) {
    let index = usize::try_from(id).expect("a name's number");
    let names = &mut state.caches.names;
    if names.len() <= index {
        names.resize_with(index.checked_add(1).expect("a name's number"), || None);
    }
    names[index] = Some(string);
    state.names_made = state.names_made.wrapping_add(1);
}

/// A dictionary's member's name as a property's key: the name's V8
/// string from the isolate's cache, by its number (no string made, none
/// looked up in V8's table), made the first time (Blink's bindings keep a
/// dictionary's keys an isolate).
pub(crate) fn member_key<'s>(
    scope: &mut Scope<'_, 's, '_>,
    member: dom_api::typed::MemberName,
) -> v8::Local<'s, v8::String> {
    {
        let (state, mut no_gc) = scope.state();
        if let Some(name) = usize::try_from(member.id())
            .ok()
            .and_then(|index| state.caches.names.get(index))
            .and_then(Option::as_ref)
        {
            return no_gc.local(name);
        }
    }
    make_name(scope, member.id(), member.name()).expect("a short name")
}

/// The interface a node's wrapper is of: its kind's most derived one, an
/// HTML element's by its local name.
#[inline]
pub(crate) fn interface_of<'gc>(cx: &dom::Cx<'_, 'gc>, node: NodeRef<'gc>) -> usize {
    dom_api::node_interface_of(cx, node)
}

/// What an operation's holder makes a new wrapper an object's with:
/// either of `bindings`' handles of what V8 may be asked in one (a
/// scope's, a callback's info's).
pub(crate) trait WrapsNew<'s> {
    fn wrap<'gc, T: elise::HeapType>(
        &mut self,
        cx: &elise::Mutation<'gc>,
        wrapper: v8::Local<'s, v8::Object>,
        object: elise::Gc<'gc, T>,
    );
    fn set_wrapper(&mut self, edge: &JsEdge, wrapper: v8::Local<'s, v8::Object>);
}

impl<'s> WrapsNew<'s> for bindings::NoGc<'_, 's, '_> {
    #[inline(always)]
    fn wrap<'gc, T: elise::HeapType>(
        &mut self,
        cx: &elise::Mutation<'gc>,
        wrapper: v8::Local<'s, v8::Object>,
        object: elise::Gc<'gc, T>,
    ) {
        bindings::NoGc::wrap(self, cx, wrapper, object);
    }

    #[inline(always)]
    fn set_wrapper(&mut self, edge: &JsEdge, wrapper: v8::Local<'s, v8::Object>) {
        bindings::NoGc::set_wrapper(self, edge, wrapper);
    }
}

impl<'s> WrapsNew<'s> for bindings::InfoNoGc<'_, 's> {
    #[inline(always)]
    fn wrap<'gc, T: elise::HeapType>(
        &mut self,
        cx: &elise::Mutation<'gc>,
        wrapper: v8::Local<'s, v8::Object>,
        object: elise::Gc<'gc, T>,
    ) {
        bindings::InfoNoGc::wrap(self, cx, wrapper, object);
    }

    #[inline(always)]
    fn set_wrapper(&mut self, edge: &JsEdge, wrapper: v8::Local<'s, v8::Object>) {
        bindings::InfoNoGc::set_wrapper(self, edge, wrapper);
    }
}

/// `wrapper` (new, wrapping nothing) made `object`'s, in an operation: it
/// holds the object's address, the object holds it.
pub(crate) fn wrap_new_object<'gc, 's, N: WrapsNew<'s>>(
    no_gc: &mut N,
    cx: &dom::Cx<'_, 'gc>,
    wrapper: v8::Local<'s, v8::Object>,
    object: ObjectRef<'gc>,
) {
    match object {
        ObjectRef::Node(node) => no_gc.wrap(cx.gc, wrapper, node),
        ObjectRef::Event(event) => no_gc.wrap(cx.gc, wrapper, event),
        ObjectRef::EventTarget(target) => no_gc.wrap(cx.gc, wrapper, target),
        ObjectRef::Window(window) => no_gc.wrap(cx.gc, wrapper, window),
        ObjectRef::RemoteWindow(window) => no_gc.wrap(cx.gc, wrapper, window),
        ObjectRef::WorkerGlobal(global) => no_gc.wrap(cx.gc, wrapper, global),
        ObjectRef::Location(location) => no_gc.wrap(cx.gc, wrapper, location),
        ObjectRef::History(history) => no_gc.wrap(cx.gc, wrapper, history),
        ObjectRef::Navigator(navigator) => no_gc.wrap(cx.gc, wrapper, navigator),
        ObjectRef::UserActivation(activation) => no_gc.wrap(cx.gc, wrapper, activation),
        ObjectRef::Url(url) => no_gc.wrap(cx.gc, wrapper, url),
        ObjectRef::UrlSearchParams(params) => no_gc.wrap(cx.gc, wrapper, params),
        ObjectRef::Crypto(crypto) => no_gc.wrap(cx.gc, wrapper, crypto),
        ObjectRef::SubtleCrypto(subtle) => no_gc.wrap(cx.gc, wrapper, subtle),
        ObjectRef::CryptoKey(key) => no_gc.wrap(cx.gc, wrapper, key),
        ObjectRef::IdleDeadline(deadline) => no_gc.wrap(cx.gc, wrapper, deadline),
        ObjectRef::AbortController(controller) => no_gc.wrap(cx.gc, wrapper, controller),
        ObjectRef::Headers(headers) => no_gc.wrap(cx.gc, wrapper, headers),
        ObjectRef::Request(request) => no_gc.wrap(cx.gc, wrapper, request),
        ObjectRef::Response(response) => no_gc.wrap(cx.gc, wrapper, response),
        ObjectRef::Geolocation(geolocation) => no_gc.wrap(cx.gc, wrapper, geolocation),
        ObjectRef::GeolocationPositionError(error) => no_gc.wrap(cx.gc, wrapper, error),
        ObjectRef::WakeLock(wake_lock) => no_gc.wrap(cx.gc, wrapper, wake_lock),
        ObjectRef::Permissions(permissions) => no_gc.wrap(cx.gc, wrapper, permissions),
        ObjectRef::StorageManager(storage) => no_gc.wrap(cx.gc, wrapper, storage),
        ObjectRef::Scheduling(scheduling) => no_gc.wrap(cx.gc, wrapper, scheduling),
        ObjectRef::NavigatorUAData(data) => no_gc.wrap(cx.gc, wrapper, data),
        ObjectRef::PluginArray(array) => no_gc.wrap(cx.gc, wrapper, array),
        ObjectRef::MimeTypeArray(array) => no_gc.wrap(cx.gc, wrapper, array),
        ObjectRef::Plugin(plugin) => no_gc.wrap(cx.gc, wrapper, plugin),
        ObjectRef::MimeType(mime_type) => no_gc.wrap(cx.gc, wrapper, mime_type),
        ObjectRef::Screen(screen) => no_gc.wrap(cx.gc, wrapper, screen),
        ObjectRef::BarProp(bar_prop) => no_gc.wrap(cx.gc, wrapper, bar_prop),
        ObjectRef::Storage(storage) => no_gc.wrap(cx.gc, wrapper, storage),
        ObjectRef::PerformanceEntry(entry) => no_gc.wrap(cx.gc, wrapper, entry),
        ObjectRef::PerformanceObserver(observer) => no_gc.wrap(cx.gc, wrapper, observer),
        ObjectRef::PerformanceObserverEntryList(list) => no_gc.wrap(cx.gc, wrapper, list),
        ObjectRef::ReportingObserver(observer) => no_gc.wrap(cx.gc, wrapper, observer),
        ObjectRef::Report(report) => no_gc.wrap(cx.gc, wrapper, report),
        ObjectRef::ReportBody(body) => no_gc.wrap(cx.gc, wrapper, body),
        ObjectRef::PerformanceTiming(timing) => no_gc.wrap(cx.gc, wrapper, timing),
        ObjectRef::PerformanceServerTiming(timing) => no_gc.wrap(cx.gc, wrapper, timing),
        ObjectRef::HtmlCollection(collection) => no_gc.wrap(cx.gc, wrapper, collection),
        ObjectRef::NodeList(list) => no_gc.wrap(cx.gc, wrapper, list),
        ObjectRef::DomTokenList(list) => no_gc.wrap(cx.gc, wrapper, list),
        ObjectRef::DomStringMap(map) => no_gc.wrap(cx.gc, wrapper, map),
        ObjectRef::ValidityState(state) => no_gc.wrap(cx.gc, wrapper, state),
        ObjectRef::PermissionsPolicy(policy) => no_gc.wrap(cx.gc, wrapper, policy),
        ObjectRef::MediaError(error) => no_gc.wrap(cx.gc, wrapper, error),
        ObjectRef::TimeRanges(ranges) => no_gc.wrap(cx.gc, wrapper, ranges),
        ObjectRef::TextTrackCueList(cues) => no_gc.wrap(cx.gc, wrapper, cues),
        ObjectRef::VideoPlaybackQuality(quality) => no_gc.wrap(cx.gc, wrapper, quality),
        ObjectRef::NamedNodeMap(map) => no_gc.wrap(cx.gc, wrapper, map),
        ObjectRef::DomParser(parser) => no_gc.wrap(cx.gc, wrapper, parser),
        ObjectRef::XmlSerializer(serializer) => no_gc.wrap(cx.gc, wrapper, serializer),
        ObjectRef::TextDecoder(decoder) => no_gc.wrap(cx.gc, wrapper, decoder),
        ObjectRef::TextEncoder(encoder) => no_gc.wrap(cx.gc, wrapper, encoder),
        ObjectRef::Range(range) => no_gc.wrap(cx.gc, wrapper, range),
        ObjectRef::NodeIterator(iterator) => no_gc.wrap(cx.gc, wrapper, iterator),
        ObjectRef::TreeWalker(walker) => no_gc.wrap(cx.gc, wrapper, walker),
        ObjectRef::XPathEvaluator(evaluator) => no_gc.wrap(cx.gc, wrapper, evaluator),
        ObjectRef::XPathExpression(expression) => no_gc.wrap(cx.gc, wrapper, expression),
        ObjectRef::XPathResult(result) => no_gc.wrap(cx.gc, wrapper, result),
        ObjectRef::Selection(selection) => no_gc.wrap(cx.gc, wrapper, selection),
        ObjectRef::CssStyleDeclaration(declaration) => no_gc.wrap(cx.gc, wrapper, declaration),
        ObjectRef::MutationObserver(observer) => no_gc.wrap(cx.gc, wrapper, observer),
        ObjectRef::MutationRecord(record) => no_gc.wrap(cx.gc, wrapper, record),
        ObjectRef::IntersectionObserver(observer) => no_gc.wrap(cx.gc, wrapper, observer),
        ObjectRef::IntersectionObserverEntry(entry) => no_gc.wrap(cx.gc, wrapper, entry),
        ObjectRef::ResizeObserver(observer) => no_gc.wrap(cx.gc, wrapper, observer),
        ObjectRef::ResizeObserverEntry(entry) => no_gc.wrap(cx.gc, wrapper, entry),
        ObjectRef::ResizeObserverSize(size) => no_gc.wrap(cx.gc, wrapper, size),
        ObjectRef::CanvasRenderingContext2d(context) => no_gc.wrap(cx.gc, wrapper, context),
        ObjectRef::OffscreenCanvasRenderingContext2d(context) => {
            no_gc.wrap(cx.gc, wrapper, context)
        }
        ObjectRef::ImageBitmap(bitmap) => no_gc.wrap(cx.gc, wrapper, bitmap),
        ObjectRef::ImageBitmapRenderingContext(context) => no_gc.wrap(cx.gc, wrapper, context),
        ObjectRef::WebGlRenderingContext(context) => no_gc.wrap(cx.gc, wrapper, context),
        ObjectRef::WebGlObject(object) => no_gc.wrap(cx.gc, wrapper, object),
        ObjectRef::WebGlExtension(object) => no_gc.wrap(cx.gc, wrapper, object),
        ObjectRef::WebGlUniformLocation(object) => no_gc.wrap(cx.gc, wrapper, object),
        ObjectRef::WebGlActiveInfo(object) => no_gc.wrap(cx.gc, wrapper, object),
        ObjectRef::WebGlShaderPrecisionFormat(object) => no_gc.wrap(cx.gc, wrapper, object),
        ObjectRef::CanvasGradient(gradient) => no_gc.wrap(cx.gc, wrapper, gradient),
        ObjectRef::CanvasPattern(pattern) => no_gc.wrap(cx.gc, wrapper, pattern),
        ObjectRef::ImageData(image_data) => no_gc.wrap(cx.gc, wrapper, image_data),
        ObjectRef::Blob(blob) => no_gc.wrap(cx.gc, wrapper, blob),
        ObjectRef::FormData(form_data) => no_gc.wrap(cx.gc, wrapper, form_data),
        ObjectRef::FontFace(font_face) => no_gc.wrap(cx.gc, wrapper, font_face),
        ObjectRef::Path2d(path) => no_gc.wrap(cx.gc, wrapper, path),
        ObjectRef::TextMetrics(metrics) => no_gc.wrap(cx.gc, wrapper, metrics),
        ObjectRef::MessageChannel(channel) => no_gc.wrap(cx.gc, wrapper, channel),
        ObjectRef::SvgAnimatedString(animated) => no_gc.wrap(cx.gc, wrapper, animated),
        ObjectRef::SvgMatrix(matrix) => no_gc.wrap(cx.gc, wrapper, matrix),
        ObjectRef::SvgPoint(point) => no_gc.wrap(cx.gc, wrapper, point),
        ObjectRef::SvgRect(rect) => no_gc.wrap(cx.gc, wrapper, rect),
        ObjectRef::DomPoint(point) => no_gc.wrap(cx.gc, wrapper, point),
        ObjectRef::DomQuad(quad) => no_gc.wrap(cx.gc, wrapper, quad),
        ObjectRef::DomMatrix(matrix) => no_gc.wrap(cx.gc, wrapper, matrix),
        ObjectRef::DomRect(rect) => no_gc.wrap(cx.gc, wrapper, rect),
        ObjectRef::DomRectList(list) => no_gc.wrap(cx.gc, wrapper, list),
        ObjectRef::CaretPosition(position) => no_gc.wrap(cx.gc, wrapper, position),
        ObjectRef::DomImplementation(implementation) => no_gc.wrap(cx.gc, wrapper, implementation),
        ObjectRef::CssStyleSheet(sheet) => no_gc.wrap(cx.gc, wrapper, sheet),
        ObjectRef::CssRule(rule) => no_gc.wrap(cx.gc, wrapper, rule),
        ObjectRef::CssRuleList(list) => no_gc.wrap(cx.gc, wrapper, list),
        ObjectRef::MediaList(list) => no_gc.wrap(cx.gc, wrapper, list),
        ObjectRef::StyleSheetList(list) => no_gc.wrap(cx.gc, wrapper, list),
        ObjectRef::CustomElementRegistry(registry) => no_gc.wrap(cx.gc, wrapper, registry),
        ObjectRef::KeyframeEffect(effect) => no_gc.wrap(cx.gc, wrapper, effect),
        ObjectRef::DocumentTimeline(timeline) => no_gc.wrap(cx.gc, wrapper, timeline),
        ObjectRef::DomStringList(list) => no_gc.wrap(cx.gc, wrapper, list),
        ObjectRef::IdbKeyRange(range) => no_gc.wrap(cx.gc, wrapper, range),
        ObjectRef::IdbFactory(factory) => no_gc.wrap(cx.gc, wrapper, factory),
        ObjectRef::IdbObjectStore(store) => no_gc.wrap(cx.gc, wrapper, store),
        ObjectRef::IdbIndex(index) => no_gc.wrap(cx.gc, wrapper, index),
        ObjectRef::IdbCursor(cursor) => no_gc.wrap(cx.gc, wrapper, cursor),
        ObjectRef::DataTransfer(dt) => no_gc.wrap(cx.gc, wrapper, dt),
    }
    no_gc.set_wrapper(cx.object_wrapper_edge(object), wrapper);
}

/// A new wrapper of `interface` for `object` (as `object` finds it), in
/// its realm (`dom_api::realm_document`'s document's: a node another
/// window's script reaches first is still an instance of its own window's
/// interfaces, as Chrome's). The current realm's if that
/// is its document's (most: the one comparison) or no frame shows it (a
/// document of `createHTMLDocument` or `DOMParser`). Blink's
/// `V8WrapperInstantiationScope` enters another context only if it isn't
/// the current one, too.
fn new_wrapper_in_realm<'s>(
    scope: &mut Scope<'_, 's, '_>,
    interface: usize,
    object: impl for<'gc> FnOnce(&dom::Cx<'_, 'gc>) -> ObjectRef<'gc>,
) -> v8::Local<'s, v8::Object> {
    match other_realm(scope, object) {
        Some(context) => {
            let scope = &mut v8::ContextScope::new(scope.scope(), context);
            let mut scope = crate::state::scope(scope).expect("the isolate's state");
            templates::new_wrapper(&mut scope, interface)
        }
        None => templates::new_wrapper(scope, interface),
    }
}

/// The context of `object`'s realm, if it isn't the current one and a
/// frame shows its document.
fn other_realm<'s>(
    scope: &mut Scope<'_, 's, '_>,
    object: impl for<'gc> FnOnce(&dom::Cx<'_, 'gc>) -> ObjectRef<'gc>,
) -> Option<v8::Local<'s, v8::Context>> {
    let global = scope.scope().get_current_context().global(scope.scope());
    let (state, mut no_gc) = scope.state();
    // Allocates nothing: a read. The frame that shows its document, asked
    // of the tree while it is open.
    let frame = state.dom.read(|cx| {
        let document = dom_api::realm_document(cx, object(cx))?;
        let current = no_gc
            .unwrap::<dom::Window>(cx.gc, global)
            .map(|window| cx.window_document(window));
        if current.is_some_and(|current| elise::Gc::ptr_eq(current, document)) {
            return None;
        }
        dom_api::frame_tree::of_document(cx, document)
    })?;
    let context = &state.frames.get(frame)?.engine.context;
    Some(no_gc.local(context))
}

/// `object`'s wrapper (kept with its interface), made after the operation
/// unless something made it since.
pub(crate) fn wrapper_of<'s>(
    scope: &mut Scope<'_, 's, '_>,
    object: &ObjectRoot,
    interface: usize,
) -> v8::Local<'s, v8::Object> {
    let made = new_wrapper_in_realm(scope, interface, |cx| object.get(cx.gc));
    let (state, mut no_gc) = scope.state();
    // Allocates nothing: a read.
    state.dom.read(|cx| {
        let object = object.get(cx.gc);
        match no_gc.wrapper(cx.object_wrapper_edge(object)) {
            Some(wrapper) => wrapper,
            None => {
                wrap_new_object(&mut no_gc, cx, made, object);
                count(&state.caches.wrappers_made);
                made
            }
        }
    })
}

/// `wrapper` (new, wrapping nothing) made `node`'s, in an operation: it
/// holds the node's address, the node holds it.
pub(crate) fn wrap_new<'gc, 's>(
    no_gc: &mut bindings::NoGc<'_, 's, '_>,
    cx: &dom::Cx<'_, 'gc>,
    wrapper: v8::Local<'s, v8::Object>,
    node: NodeRef<'gc>,
) {
    no_gc.wrap(cx.gc, wrapper, node);
    no_gc.set_wrapper(cx.wrapper_edge(node), wrapper);
}

/// Argument `index`, undefined past the last.
#[inline]
/// WebIDL's `unsigned long` of `value`: `ToNumber`, then its integer part
/// modulo 2^32 (`NaN` and the infinities 0); `None` if it threw. A number
/// is V8's `Uint32Value`'s; anything else spelled out: V8's doesn't wrap a
/// string's negative number (`"-1"` is 0).
pub(crate) fn to_uint32(
    scope: &v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<u32> {
    if value.is_number() {
        return value.uint32_value(scope);
    }
    let number = value.number_value(scope)?;
    Some(if number.is_finite() {
        base::numerics::saturated_cast(number.trunc().rem_euclid(4_294_967_296.0))
    } else {
        0
    })
}

pub(crate) fn arg<'s>(args: &impl CallArgs<'s>, index: usize) -> v8::Local<'s, v8::Value> {
    args.get(i32::try_from(index).unwrap_or(i32::MAX))
}

/// The types a dictionary's members are read as: the callback's own
/// handles, as every front end of V8's has them.
impl<'s, A: CallArgs<'s>> FrontTypes for Scoped<'_, 's, '_, '_, A> {
    // Every member is called through it: no method is left a stub.
    const STUBS: bool = false;
    type Str = ArgString<'s>;
    type Node = v8::Local<'s, v8::Object>;
    type Dict = v8::Local<'s, v8::Object>;
    type PendingString = std::convert::Infallible;
    type PendingNode = std::convert::Infallible;
    type PendingNumber = std::convert::Infallible;
    type PendingObject = std::convert::Infallible;
    type PreparedNode = ();
    type Callback = v8::Local<'s, v8::Value>;
    type Any = v8::Local<'s, v8::Value>;
    type Rest = v8::Local<'s, v8::Array>;
}

/// A dictionary's members read in the scope: what `Front::reading` runs
/// a dictionary's reads on, for a front end that has no scope of its own.
impl<'a, 's, 'i, 'r, A: CallArgs<'s>> DictFront for Scoped<'a, 's, 'i, 'r, A> {
    /// The member's value (a getter may run, and throw: V8 has the
    /// exception pending then), `ToBoolean`ed.
    #[inline]
    fn dict_bool(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<bool>> {
        Scoped::dict_bool(self, dict, member)
    }

    #[inline]
    fn dict_number(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<f64>> {
        Scoped::dict_number(self, dict, member)
    }

    #[cold]
    fn dict_dictionary(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<v8::Local<'s, v8::Object>>> {
        Scoped::dict_dictionary(self, dict, member)
    }

    #[cold]
    fn dict_nullable_bool(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<Option<bool>>> {
        Scoped::dict_nullable_bool(self, dict, member)
    }

    fn dict_numbers(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<Vec<f64>>> {
        Scoped::dict_numbers(self, dict, member)
    }

    fn dict_nullable_number(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<Option<f64>>> {
        Scoped::dict_nullable_number(self, dict, member)
    }

    #[cold]
    fn dict_idb_key_path(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<Option<protocol::indexed_db::IdbKeyPath>>> {
        Scoped::dict_idb_key_path(self, dict, member)
    }

    /// Cold: only a constructor's dictionary reads one (`KeyboardEvent`'s),
    /// and placed among the hot calls it made `appendChild` and
    /// `dispatchEvent` a third slower (the same instructions).
    #[inline]
    fn dict_string(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<String>> {
        Scoped::dict_string(self, dict, member)
    }

    /// Cold, as `dict_string`: only `InputEvent`'s constructor reads one.
    #[inline]
    fn dict_nullable_string(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<String>> {
        Scoped::dict_nullable_string(self, dict, member)
    }

    #[inline]
    fn dict_serialized(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<dom::StoredSerializedValue>> {
        Scoped::dict_serialized(self, dict, member)
    }

    #[inline]
    fn dict_string_or_number(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<dom_api::typed::StringOrNumber>> {
        Scoped::dict_string_or_number(self, dict, member)
    }

    #[inline]
    fn dict_any(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<AnyArg<v8::Local<'s, v8::Value>>>> {
        Scoped::dict_any(self, dict, member)
    }

    /// An array's elements, each `ToString`ed (WebIDL's `sequence`
    /// conversion of an array; another iterable is a `TypeError` here).
    #[inline]
    fn dict_strings(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<Vec<String>>> {
        Scoped::dict_strings(self, dict, member)
    }

    #[inline]
    fn dict_objects<T: elise::HeapType>(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
        interface: &str,
    ) -> Option<Option<Vec<v8::Local<'s, v8::Object>>>> {
        Scoped::dict_objects::<T>(self, dict, member, interface)
    }

    /// The member's value itself (`addEventListener`'s `signal`).
    #[inline]
    fn dict_object<T: elise::HeapType>(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
        interface: &str,
    ) -> Option<Option<v8::Local<'s, v8::Object>>> {
        Scoped::dict_object::<T>(self, dict, member, interface)
    }

    #[inline]
    fn dict_nullable_object<T: elise::HeapType>(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
        interface: &str,
    ) -> Option<Option<v8::Local<'s, v8::Object>>> {
        Scoped::dict_nullable_object::<T>(self, dict, member, interface)
    }

    #[inline]
    fn dict_nullable_target(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<v8::Local<'s, v8::Object>>> {
        Scoped::dict_nullable_target(self, dict, member)
    }

    #[inline]
    fn dict_body(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<dom_api::typed::BodyMember<v8::Local<'s, v8::Object>>>> {
        Scoped::dict_body(self, dict, member)
    }

    #[inline]
    fn dict_headers(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<dom_api::StringPairsArg>> {
        Scoped::dict_headers(self, dict, member)
    }

    #[inline]
    fn dict_signal(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<dom_api::typed::SignalMember<v8::Local<'s, v8::Object>>>> {
        Scoped::dict_signal(self, dict, member)
    }

    #[inline]
    fn dict_is_null(
        &mut self,
        dict: &v8::Local<'s, v8::Object>,
        member: dom_api::typed::MemberName,
    ) -> Option<Option<bool>> {
        Scoped::dict_is_null(self, dict, member)
    }

    /// Out of line: the members' calls mostly don't throw, and its
    /// registers saved inline would cost each.
    #[cold]
    #[inline(never)]
    fn throw(&mut self, error: ApiError) {
        self.throw_error(error);
    }
}

/// A member of an `IntersectionObserverEntryInit`, converted.
#[derive(Clone, Copy)]
enum Init {
    Rect(Option<[f64; 4]>),
    Number(f64),
    Bool(bool),
}

/// How many frozen arrays a wrapper keeps (`frozen_array`): more than
/// any interface's `FrozenArray` attributes.
const FROZEN_ARRAYS: u32 = 8;

/// A `FrozenArray<T>` attribute's array (WebIDL's) of `values`: one
/// `holder` was given before if it has the same values (SameValue, in
/// order), so that reading twice gives the same array while nothing
/// changed (Blink's attributes keep their `FrozenArray`); a
/// new one frozen otherwise, kept with the wrapper's others (the last
/// `FROZEN_ARRAYS`). An attribute's values are its own (the thresholds, an
/// entry's sizes), so another's never match, but for two that are empty.
fn frozen_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
    values: &[v8::Local<'s, v8::Value>],
) -> v8::Local<'s, v8::Array> {
    let key = templates::string(scope, "machopo:frozen-arrays");
    let key = v8::Private::for_api(scope, Some(key));
    let kept = holder
        .get_private(scope, key)
        .and_then(|kept| v8::Local::<v8::Array>::try_from(kept).ok());
    let same = |scope: &mut v8::PinScope<'s, '_>, array: v8::Local<'s, v8::Array>| {
        u32::try_from(values.len()).is_ok_and(|length| length == array.length())
            && values.iter().enumerate().all(|(index, value)| {
                u32::try_from(index).is_ok_and(|index| {
                    array
                        .get_index(scope, index)
                        .is_some_and(|cached| cached.same_value(*value))
                })
            })
    };
    if let Some(kept) = kept {
        for index in 0..kept.length() {
            if let Some(array) = kept.get_index(scope, index)
                && let Ok(array) = v8::Local::<v8::Array>::try_from(array)
                && same(scope, array)
            {
                return array;
            }
        }
    }
    let array = v8::Array::new_with_elements(scope, values);
    array.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
    // The kept ones, the oldest dropped past `FROZEN_ARRAYS`, and this one.
    let mut list: Vec<v8::Local<'_, v8::Value>> = Vec::new();
    if let Some(kept) = kept {
        let start = kept.length().saturating_sub(FROZEN_ARRAYS - 1);
        for index in start..kept.length() {
            if let Some(value) = kept.get_index(scope, index) {
                list.push(value);
            }
        }
    }
    list.push(array.into());
    let list = v8::Array::new_with_elements(scope, &list);
    holder.set_private(scope, key, list.into());
    array
}

/// One of `roundRect`'s radii (WebIDL's `(unrestricted double or
/// DOMPointInit)`): an object, null or undefined a `DOMPointInit` (its
/// members read in their names' order, `x` and `y` kept), anything else
/// `ToNumber`; `None` if it threw.
fn radius<'s>(scope: &mut v8::PinScope<'s, '_>, value: v8::Local<'s, v8::Value>) -> Option<Radius> {
    if !value.is_null_or_undefined() && !value.is_object() {
        return Some(Radius::Both(value.number_value(scope)?));
    }
    let mut point = [0.0, 0.0, 0.0, 1.0];
    if let Ok(object) = v8::Local::<v8::Object>::try_from(value) {
        // `w`, `x`, `y`, `z`: WebIDL reads a dictionary's members sorted.
        for (name, at) in [("w", 3), ("x", 0), ("y", 1), ("z", 2)] {
            let key = templates::string(scope, name);
            let member = object.get(scope, key.into())?;
            if !member.is_undefined() {
                point[at] = member.number_value(scope)?;
            }
        }
    }
    Some(Radius::Point {
        x: point[0],
        y: point[1],
    })
}

/// Validates a classified WebIDL buffer against `flags`, throwing `TypeError`
/// on disallowed shared (`[AllowShared]`) or resizable (`[AllowResizable]`)
/// buffers in WebIDL's step order (shared before resizable).
fn check_buffer_kind(
    scope: &mut v8::PinScope<'_, '_>,
    kind: bindings::BufferKind,
    flags: dom_api::typed::BufferFlags,
    type_name: &str,
) -> Option<()> {
    if kind.shared && !flags.allow_shared {
        crate::throw_type_error(
            scope,
            &format!("The provided {type_name} value must not be shared."),
        );
        return None;
    }
    if kind.resizable && !flags.allow_resizable {
        crate::throw_type_error(
            scope,
            &format!("The provided {type_name} value must not be resizable."),
        );
        return None;
    }
    Some(())
}

/// Validates `view`'s underlying buffer against `flags`, throwing `TypeError`
/// if disallowed, and returns its [`bindings::BufferKind`].
fn check_view(
    scope: &mut v8::PinScope<'_, '_>,
    view: &v8::ArrayBufferView,
    flags: dom_api::typed::BufferFlags,
    type_name: &str,
) -> Option<bindings::BufferKind> {
    let kind = bindings::classify_view(scope, view);
    check_buffer_kind(scope, kind, flags, type_name)?;
    Some(kind)
}

/// Extracts the `BackingStore` from `v8::ArrayBufferView::buffer()`, routing
/// through `v8::SharedArrayBuffer` when the handle is an uncast SAB.
fn backing_store_of_view_buffer(
    buffer: v8::Local<'_, v8::ArrayBuffer>,
) -> v8::SharedRef<v8::BackingStore> {
    let value: v8::Local<'_, v8::Value> = buffer.into();
    if let Ok(shared) = v8::Local::<v8::SharedArrayBuffer>::try_from(value) {
        return shared.get_backing_store();
    }
    buffer.get_backing_store()
}

/// Copies `view`'s bytes after `check_view` succeeds; uses relaxed `AtomicU8`
/// loads for shared views so no Rust slice aliases shared memory.
fn copy_view_bytes(
    scope: &v8::PinScope<'_, '_, ()>,
    view: &v8::ArrayBufferView,
    kind: bindings::BufferKind,
) -> Vec<u8> {
    let len = view.byte_length();
    if len == 0 {
        return Vec::new();
    }
    if kind.shared {
        let Some(buffer) = view.buffer(scope) else {
            return Vec::new();
        };
        let store = backing_store_of_view_buffer(buffer);
        return bindings::copy_backing_store_bytes(&store, view.byte_offset(), len)
            .unwrap_or_default();
    }
    let mut bytes = vec![0; len];
    let copied = view.copy_contents(&mut bytes);
    bytes.truncate(copied);
    bytes
}

/// Matches and copies a WebIDL `BufferSource` (`AllowSharedBufferSource` when
/// `flags.allow_shared`) for union conversions (`BlobPart`, `BodyInit`):
/// - `Some(Some(bytes))`: matched and valid.
/// - `Some(None)`: did not match a buffer type (caller falls through to e.g.
///   `USVString`; in particular, a bare `SharedArrayBuffer` returns
///   `Some(None)` when `!flags.allow_shared`).
/// - `None`: matched a buffer type, failed `flags`, and threw `TypeError`
///   (caller must NOT fall through to `USVString`).
pub(crate) fn try_copy_buffer_source(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
    flags: dom_api::typed::BufferFlags,
) -> Option<Option<Vec<u8>>> {
    if let Ok(buffer) = v8::Local::<v8::ArrayBuffer>::try_from(value) {
        let kind = bindings::classify_array_buffer(buffer);
        check_buffer_kind(scope, kind, flags, "ArrayBuffer")?;
        if kind.detached {
            return Some(Some(Vec::new()));
        }
        let store = buffer.get_backing_store();
        return Some(Some(
            bindings::copy_backing_store_bytes(&store, 0, buffer.byte_length()).unwrap_or_default(),
        ));
    }
    if flags.allow_shared
        && let Ok(shared) = v8::Local::<v8::SharedArrayBuffer>::try_from(value)
    {
        let kind = bindings::classify_shared_array_buffer(&shared);
        check_buffer_kind(scope, kind, flags, "SharedArrayBuffer")?;
        let store = shared.get_backing_store();
        return Some(Some(
            bindings::copy_backing_store_bytes(&store, 0, shared.byte_length()).unwrap_or_default(),
        ));
    }
    if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(value) {
        let kind = check_view(scope, &view, flags, "ArrayBufferView")?;
        return Some(Some(copy_view_bytes(scope, &view, kind)));
    }
    Some(None)
}

/// Standalone WebIDL `ArrayBuffer` (or `SharedArrayBuffer` when
/// `flags.allow_shared`) argument conversion.
pub(crate) fn copy_array_buffer_arg(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
    flags: dom_api::typed::BufferFlags,
    index: usize,
) -> Option<Vec<u8>> {
    if let Ok(buffer) = v8::Local::<v8::ArrayBuffer>::try_from(value) {
        let kind = bindings::classify_array_buffer(buffer);
        check_buffer_kind(scope, kind, flags, "ArrayBuffer")?;
        if kind.detached {
            return Some(Vec::new());
        }
        let store = buffer.get_backing_store();
        return Some(
            bindings::copy_backing_store_bytes(&store, 0, buffer.byte_length()).unwrap_or_default(),
        );
    }
    if flags.allow_shared
        && let Ok(shared) = v8::Local::<v8::SharedArrayBuffer>::try_from(value)
    {
        let kind = bindings::classify_shared_array_buffer(&shared);
        check_buffer_kind(scope, kind, flags, "SharedArrayBuffer")?;
        let store = shared.get_backing_store();
        return Some(
            bindings::copy_backing_store_bytes(&store, 0, shared.byte_length()).unwrap_or_default(),
        );
    }
    crate::throw_type_error(
        scope,
        &format!(
            "parameter {} is not of type 'ArrayBuffer'.",
            index.saturating_add(1)
        ),
    );
    None
}

/// Standalone WebIDL `ArrayBufferView` argument conversion.
pub(crate) fn copy_array_buffer_view_arg(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
    flags: dom_api::typed::BufferFlags,
    index: usize,
) -> Option<Vec<u8>> {
    let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(value) else {
        crate::throw_type_error(
            scope,
            &format!(
                "parameter {} is not of type 'ArrayBufferView'.",
                index.saturating_add(1)
            ),
        );
        return None;
    };
    let kind = check_view(scope, &view, flags, "ArrayBufferView")?;
    Some(copy_view_bytes(scope, &view, kind))
}

/// Standalone WebIDL `BufferSource` (`AllowSharedBufferSource` when
/// `flags.allow_shared`) validation without copying bytes yet.
pub(crate) fn validate_buffer_source_arg<'s>(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'s, v8::Value>,
    flags: dom_api::typed::BufferFlags,
    index: usize,
) -> Option<v8::Local<'s, v8::Value>> {
    if let Ok(buffer) = v8::Local::<v8::ArrayBuffer>::try_from(value) {
        let kind = bindings::classify_array_buffer(buffer);
        check_buffer_kind(scope, kind, flags, "ArrayBuffer")?;
        return Some(value);
    }
    if flags.allow_shared
        && let Ok(shared) = v8::Local::<v8::SharedArrayBuffer>::try_from(value)
    {
        let kind = bindings::classify_shared_array_buffer(&shared);
        check_buffer_kind(scope, kind, flags, "SharedArrayBuffer")?;
        return Some(value);
    }
    if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(value) {
        check_view(scope, &view, flags, "ArrayBufferView")?;
        return Some(value);
    }
    let expected = if flags.allow_shared {
        "AllowSharedBufferSource"
    } else {
        "BufferSource"
    };
    crate::throw_type_error(
        scope,
        &format!(
            "parameter {} is not of type '{expected}'.",
            index.saturating_add(1)
        ),
    );
    None
}

/// Copies the current bytes of a value already validated by
/// [`validate_buffer_source_arg`]. Needs no `PinScope`, so it can run inside
/// `OpFront` after later WebIDL argument conversions finish.
pub(crate) fn copy_validated_buffer_source(value: v8::Local<'_, v8::Value>) -> Vec<u8> {
    if let Ok(buffer) = v8::Local::<v8::ArrayBuffer>::try_from(value) {
        if buffer.was_detached() {
            return Vec::new();
        }
        let store = buffer.get_backing_store();
        return bindings::copy_backing_store_bytes(&store, 0, buffer.byte_length())
            .unwrap_or_default();
    }
    if let Ok(shared) = v8::Local::<v8::SharedArrayBuffer>::try_from(value) {
        let store = shared.get_backing_store();
        return bindings::copy_backing_store_bytes(&store, 0, shared.byte_length())
            .unwrap_or_default();
    }
    if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(value) {
        if view.byte_length() == 0 {
            return Vec::new();
        }
        return bindings::with_view_bytes(&view, <[u8]>::to_vec);
    }
    Vec::new()
}

/// Those numbers of an array that `number_list_arg` took which are `which`: none if there
/// aren't as many, or it is detached.
pub(crate) fn copy_number_list<T: ListNumber>(
    array: v8::Local<'_, v8::Value>,
    which: Slice,
) -> dom_api::typed::NumberVec<T> {
    let range = which.bytes(size_of::<T>(), view_len(array));
    let numbers = range.and_then(|range| {
        with_view_range(array, range, |bytes| {
            let (numbers, _) = bytes.as_chunks();
            numbers.iter().copied().map(T::of_bytes).collect()
        })
    });
    numbers.unwrap_or_default()
}

/// `f` of those bytes of an array that `view_arg` took which are `range`: none if there
/// aren't as many.
pub(crate) fn with_view_range<R>(
    view: v8::Local<'_, v8::Value>,
    range: Range<usize>,
    f: impl FnOnce(&[u8]) -> R,
) -> Option<R> {
    let view = v8::Local::<v8::ArrayBufferView>::try_from(view).ok()?;
    bindings::with_view_range(&view, range, f)
}

/// How many bytes an array has that `view_arg` took.
pub(crate) fn view_len(view: v8::Local<'_, v8::Value>) -> usize {
    let view = v8::Local::<v8::ArrayBufferView>::try_from(view);
    view.map_or(0, |view| view.byte_length())
}

/// Standalone WebIDL `BufferSource` (`AllowSharedBufferSource` when
/// `flags.allow_shared`) validation and immediate copy (used by unit tests).
#[cfg(test)]
pub(crate) fn copy_buffer_source_arg(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
    flags: dom_api::typed::BufferFlags,
    index: usize,
) -> Option<Vec<u8>> {
    validate_buffer_source_arg(scope, value, flags, index).map(copy_validated_buffer_source)
}

#[cfg(test)]
mod buffer_tests {
    use dom_api::typed::BufferFlags;

    use super::*;

    fn with_context(f: impl FnOnce(&mut v8::PinScope<'_, '_>)) {
        bindings::initialize();
        let mut data = bindings::V8PerIsolateData::new();
        let state = bindings::ScriptState::new(&mut data);
        v8::scope!(let scope, data.isolate());
        let context = v8::Local::new(scope, state.context());
        let scope = &mut v8::ContextScope::new(scope, context);
        f(scope);
    }

    fn eval<'s>(scope: &mut v8::PinScope<'s, '_>, source: &str) -> v8::Local<'s, v8::Value> {
        let code = v8::String::new(scope, source).expect("script string");
        let script = v8::Script::compile(scope, code, None).expect("script compiles");
        script.run(scope).expect("eval ok")
    }

    fn is_type_error(scope: &mut v8::PinScope<'_, '_>, exc: v8::Local<'_, v8::Value>) -> bool {
        exc.to_string(scope)
            .is_some_and(|s| s.to_rust_string_lossy(scope).starts_with("TypeError:"))
    }

    #[test]
    fn buffer_flags_matrix_covers_shared_resizable_and_detached() {
        with_context(|scope| {
            let fixed = eval(scope, "new Uint8Array([1, 2, 3]).buffer");
            let detached_fixed = eval(
                scope,
                "(() => { const b = new Uint8Array([1, 2]).buffer; b.transfer(); return b; })()",
            );
            let rab = eval(
                scope,
                "(() => { const b = new ArrayBuffer(3, { maxByteLength: 8 }); new Uint8Array(b).set([4, 5, 6]); return b; })()",
            );
            let detached_rab = eval(
                scope,
                "(() => { const b = new ArrayBuffer(3, { maxByteLength: 8 }); b.transfer(); return b; })()",
            );
            let rab_view = eval(
                scope,
                "(() => { const b = new ArrayBuffer(4, { maxByteLength: 8 }); new Uint8Array(b).set([7, 8, 9, 10]); return new Uint8Array(b, 1, 2); })()",
            );
            let detached_rab_view = eval(
                scope,
                "(() => { const b = new ArrayBuffer(4, { maxByteLength: 8 }); const v = new Uint8Array(b); b.transfer(); return v; })()",
            );
            let sab = eval(
                scope,
                "(() => { const SAB = new WebAssembly.Memory({ shared: true, initial: 0, maximum: 0 }).buffer.constructor; const s = new SAB(3); new Uint8Array(s).set([11, 12, 13]); return s; })()",
            );
            let sab_view = eval(
                scope,
                "(() => { const SAB = new WebAssembly.Memory({ shared: true, initial: 0, maximum: 0 }).buffer.constructor; const s = new SAB(4); new Uint8Array(s).set([21, 22, 23, 24]); return new Uint8Array(s, 1, 2); })()",
            );
            let gsab = eval(
                scope,
                "(() => { const SAB = new WebAssembly.Memory({ shared: true, initial: 0, maximum: 0 }).buffer.constructor; const s = new SAB(2, { maxByteLength: 16 }); new Uint8Array(s).set([31, 32]); return s; })()",
            );
            let gsab_view = eval(
                scope,
                "(() => { const SAB = new WebAssembly.Memory({ shared: true, initial: 0, maximum: 0 }).buffer.constructor; const s = new SAB(3, { maxByteLength: 16 }); new Uint8Array(s).set([41, 42, 43]); return new DataView(s, 1, 2); })()",
            );
            let on_heap = eval(scope, "new Uint8Array([51, 52])");
            let text = eval(scope, "'hello'");

            let strict = BufferFlags::DEFAULT;
            let allow_shared = BufferFlags::new(true, false);
            let allow_resizable = BufferFlags::new(false, true);
            let allow_both = BufferFlags::new(true, true);

            // Fixed, detached fixed, and on-heap succeed under strict flags.
            assert_eq!(
                copy_buffer_source_arg(scope, fixed, strict, 0),
                Some(vec![1, 2, 3])
            );
            assert_eq!(
                copy_array_buffer_arg(scope, detached_fixed, strict, 0),
                Some(vec![])
            );
            let had_buffer = v8::Local::<v8::ArrayBufferView>::try_from(on_heap)
                .unwrap()
                .has_buffer();
            assert_eq!(
                copy_array_buffer_view_arg(scope, on_heap, strict, 0),
                Some(vec![51, 52])
            );
            assert_eq!(
                v8::Local::<v8::ArrayBufferView>::try_from(on_heap)
                    .unwrap()
                    .has_buffer(),
                had_buffer
            );

            // Union mismatch (`Some(None)`) for bare SAB under strict flags and for strings.
            assert_eq!(try_copy_buffer_source(scope, sab, strict), Some(None));
            assert_eq!(try_copy_buffer_source(scope, text, allow_both), Some(None));

            // Strict rejects RAB, detached RAB, RAB view, detached RAB view, SAB view, GSAB view.
            for rejected in [
                rab,
                detached_rab,
                rab_view,
                detached_rab_view,
                sab_view,
                gsab_view,
            ] {
                v8::tc_scope!(let tc, scope);
                assert_eq!(try_copy_buffer_source(tc, rejected, strict), None);
                let exc = tc.exception().expect("TypeError thrown");
                assert!(is_type_error(tc, exc));
            }
            // Standalone strict BufferSource also rejects bare SAB and strings.
            for rejected in [sab, text] {
                v8::tc_scope!(let tc, scope);
                assert_eq!(copy_buffer_source_arg(tc, rejected, strict, 0), None);
                let exc = tc.exception().expect("TypeError thrown");
                assert!(is_type_error(tc, exc));
            }
            // Standalone strict ArrayBuffer rejects bare SAB and views.
            for rejected in [sab, on_heap, rab, detached_rab] {
                v8::tc_scope!(let tc, scope);
                assert_eq!(copy_array_buffer_arg(tc, rejected, strict, 0), None);
                let exc = tc.exception().expect("TypeError thrown");
                assert!(is_type_error(tc, exc));
            }
            // Standalone strict ArrayBufferView rejects bare ArrayBuffer.
            {
                v8::tc_scope!(let tc, scope);
                assert_eq!(copy_array_buffer_view_arg(tc, fixed, strict, 0), None);
                let exc = tc.exception().expect("TypeError thrown");
                assert!(is_type_error(tc, exc));
            }

            // [AllowShared] allows fixed SAB and SAB view, rejects RAB, GSAB, and GSAB view.
            assert_eq!(
                copy_buffer_source_arg(scope, sab, allow_shared, 0),
                Some(vec![11, 12, 13])
            );
            assert_eq!(
                copy_array_buffer_arg(scope, sab, allow_shared, 0),
                Some(vec![11, 12, 13])
            );
            assert_eq!(
                copy_array_buffer_view_arg(scope, sab_view, allow_shared, 0),
                Some(vec![22, 23])
            );
            for rejected in [rab, detached_rab, gsab, gsab_view] {
                v8::tc_scope!(let tc, scope);
                assert_eq!(copy_buffer_source_arg(tc, rejected, allow_shared, 0), None);
                let exc = tc.exception().expect("TypeError thrown");
                assert!(is_type_error(tc, exc));
            }

            // [AllowResizable] allows RAB, detached RAB, RAB view, detached RAB view; rejects SAB/GSAB.
            assert_eq!(
                copy_buffer_source_arg(scope, rab, allow_resizable, 0),
                Some(vec![4, 5, 6])
            );
            assert_eq!(
                copy_array_buffer_arg(scope, detached_rab, allow_resizable, 0),
                Some(vec![])
            );
            assert_eq!(
                copy_array_buffer_view_arg(scope, rab_view, allow_resizable, 0),
                Some(vec![8, 9])
            );
            assert_eq!(
                copy_array_buffer_view_arg(scope, detached_rab_view, allow_resizable, 0),
                Some(vec![])
            );
            assert_eq!(
                try_copy_buffer_source(scope, sab, allow_resizable),
                Some(None)
            );
            for rejected in [sab_view, gsab_view] {
                v8::tc_scope!(let tc, scope);
                assert_eq!(try_copy_buffer_source(tc, rejected, allow_resizable), None);
                let exc = tc.exception().expect("TypeError thrown");
                assert!(is_type_error(tc, exc));
            }

            // [AllowShared, AllowResizable] accepts all of SAB, GSAB, GSAB view, RAB, RAB view.
            assert_eq!(
                copy_buffer_source_arg(scope, gsab, allow_both, 0),
                Some(vec![31, 32])
            );
            assert_eq!(
                copy_array_buffer_view_arg(scope, gsab_view, allow_both, 0),
                Some(vec![42, 43])
            );
            assert_eq!(
                copy_buffer_source_arg(scope, rab, allow_both, 0),
                Some(vec![4, 5, 6])
            );
        });
    }
}
