//! Shared V8 heap record helpers, per-realm intrinsic registry, brand checks,
//! Promise reaction wrappers, WebIDL conversion helpers, and `QueueWithSizes`
//! (WHATWG Streams Standard §7–§8).

use crate::templates::string as v8_str;

/// The most internal fields an object may carry: V8's
/// `JSObject::kMaxEmbedderFields` with pointer compression (it keeps the
/// offset of an object's first in-object property in 7 bits: `(127 - 12) / 8`).
/// V8 checks it in a debug build only (`ObjectTemplate::SetInternalFieldCount`),
/// so the two places that set a count check it here.
const MAX_RECORD_FIELDS: usize = 14;

/// Exposed interface indices registered lazily onto each JS global object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum InterfaceId {
    ByteLengthQueuingStrategy = 0,
    CountQueuingStrategy = 1,
    ReadableStream = 2,
    ReadableStreamDefaultReader = 3,
    ReadableStreamDefaultController = 4,
    WritableStream = 5,
    WritableStreamDefaultWriter = 6,
    WritableStreamDefaultController = 7,
    TransformStream = 8,
    TransformStreamDefaultController = 9,
    ReadableByteStreamController = 10,
    ReadableStreamBYOBReader = 11,
    ReadableStreamBYOBRequest = 12,
    TextDecoderStream = 13,
    TextEncoderStream = 14,
    CompressionStream = 15,
    DecompressionStream = 16,
}

impl InterfaceId {
    pub(crate) const COUNT: usize = 17;

    pub(crate) const ALL: [(Self, &'static str); Self::COUNT] = [
        (Self::ByteLengthQueuingStrategy, "ByteLengthQueuingStrategy"),
        (Self::CountQueuingStrategy, "CountQueuingStrategy"),
        (Self::ReadableStream, "ReadableStream"),
        (
            Self::ReadableStreamDefaultReader,
            "ReadableStreamDefaultReader",
        ),
        (
            Self::ReadableStreamDefaultController,
            "ReadableStreamDefaultController",
        ),
        (Self::WritableStream, "WritableStream"),
        (
            Self::WritableStreamDefaultWriter,
            "WritableStreamDefaultWriter",
        ),
        (
            Self::WritableStreamDefaultController,
            "WritableStreamDefaultController",
        ),
        (Self::TransformStream, "TransformStream"),
        (
            Self::TransformStreamDefaultController,
            "TransformStreamDefaultController",
        ),
        (
            Self::ReadableByteStreamController,
            "ReadableByteStreamController",
        ),
        (Self::ReadableStreamBYOBReader, "ReadableStreamBYOBReader"),
        (Self::ReadableStreamBYOBRequest, "ReadableStreamBYOBRequest"),
        (Self::TextDecoderStream, "TextDecoderStream"),
        (Self::TextEncoderStream, "TextEncoderStream"),
        (Self::CompressionStream, "CompressionStream"),
        (Self::DecompressionStream, "DecompressionStream"),
    ];

    fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).map(|(id, _)| *id)
    }
}

/// Private brand tag attached to exposed stream objects and async iterators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub(crate) enum Brand {
    ByteLengthQueuingStrategy = 1,
    CountQueuingStrategy = 2,
    ReadableStream = 3,
    ReadableStreamDefaultReader = 4,
    ReadableStreamDefaultController = 5,
    ReadableStreamAsyncIterator = 6,
    WritableStream = 7,
    WritableStreamDefaultWriter = 8,
    WritableStreamDefaultController = 9,
    TransformStream = 10,
    TransformStreamDefaultController = 11,
    ReadableByteStreamController = 12,
    ReadableStreamBYOBReader = 13,
    ReadableStreamBYOBRequest = 14,
    TextDecoderStream = 15,
    TextEncoderStream = 16,
    CompressionStream = 17,
    DecompressionStream = 18,
}

/// Internal field indices on the hidden per-realm registry stored inside
/// `v8::Context::get_extras_binding_object`.
pub(crate) const REALM_PROMISE_CTOR: usize = 0;
pub(crate) const REALM_ASYNC_ITER_PROTO: usize = 1;
pub(crate) const REALM_RS_ASYNC_ITER_PROTO: usize = 2;
pub(crate) const REALM_BYTE_LENGTH_SIZE_FN: usize = 3;
pub(crate) const REALM_COUNT_SIZE_FN: usize = 4;
pub(crate) const REALM_ARRAY_BUFFER_CTOR: usize = 5;
pub(crate) const REALM_FLOAT16_ARRAY_CTOR: usize = 6;
/// The interfaces' constructors and prototypes, two elements an interface
/// (`ensure_interface`): an array, as they are more than an object's internal
/// fields may be.
const REALM_INTERFACES: usize = 7;
const REALM_FIELDS: usize = 8;

const _: () = assert!(REALM_FIELDS <= MAX_RECORD_FIELDS);

/// Isolate-scoped cache of V8 templates and active host-backed stream sources
/// (strong `v8::Global` handles to JS objects/contexts are held solely while an
/// asynchronous remote pull is pending).
pub(crate) struct StreamsCache {
    record_templates: [Option<v8::Global<v8::ObjectTemplate>>; MAX_RECORD_FIELDS + 1],
    ctor_templates: [Option<v8::Global<v8::FunctionTemplate>>; InterfaceId::COUNT],
    next_abort_callback_id: u64,
    pub(super) host_sources: super::source::HostByteSources,
    pub(super) body_collectors: super::fetch_body::BodyCollectors,
    pub(super) transform_codecs: super::encoding_streams::TransformCodecs,
    pub(super) stream_ports: super::transfer::StreamPorts,
}

impl Default for StreamsCache {
    fn default() -> Self {
        Self {
            record_templates: [const { None }; MAX_RECORD_FIELDS + 1],
            ctor_templates: [const { None }; InterfaceId::COUNT],
            next_abort_callback_id: 1,
            host_sources: super::source::HostByteSources::default(),
            body_collectors: super::fetch_body::BodyCollectors::default(),
            transform_codecs: super::encoding_streams::TransformCodecs::default(),
            stream_ports: super::transfer::StreamPorts::default(),
        }
    }
}

impl StreamsCache {
    pub(crate) fn take_in_flight_remote(
        &mut self,
        read_id: u64,
    ) -> Option<super::source::PendingRemotePull> {
        self.host_sources.take_in_flight_remote(read_id)
    }

    pub(crate) fn take_in_flight_fetch(
        &mut self,
        stream_id: u64,
    ) -> Option<super::source::PendingRemotePull> {
        self.host_sources.take_in_flight_fetch(stream_id)
    }

    pub(crate) fn active_transform_codecs(&mut self) -> usize {
        self.transform_codecs.len_after_prune()
    }

    pub(crate) fn drop_stream_port(&mut self, callback_id: u64) {
        self.stream_ports.drop_entry(callback_id);
    }

    pub(crate) fn active_stream_ports(&self) -> usize {
        self.stream_ports.len()
    }

    pub(crate) fn cancel_all_remote(
        &mut self,
        blob_sink: Option<&dyn dom_api::BlobReadSink>,
        fetch_sink: Option<&dyn dom_api::FetchStreamSink>,
    ) {
        self.host_sources.cancel_all(blob_sink, fetch_sink);
        self.body_collectors.clear();
        self.transform_codecs.clear();
        self.stream_ports.clear();
    }
}

fn brand_key<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Private> {
    let name = v8_str(scope, "machopo:WebStreamsBrand");
    v8::Private::for_api(scope, Some(name))
}

fn realm_key<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Private> {
    let name = v8_str(scope, "machopo:WebStreamsRealm");
    v8::Private::for_api(scope, Some(name))
}

pub(crate) fn set_brand(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    brand: Brand,
) {
    let key = brand_key(scope);
    let tag = v8::Integer::new(scope, brand as i32);
    object.set_private(scope, key, tag.into());
}

pub(crate) fn stream_brand(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<Brand> {
    let object = v8::Local::<v8::Object>::try_from(value).ok()?;
    let key = brand_key(scope);
    let raw = object.get_private(scope, key)?.int32_value(scope)?;
    match raw {
        1 => Some(Brand::ByteLengthQueuingStrategy),
        2 => Some(Brand::CountQueuingStrategy),
        3 => Some(Brand::ReadableStream),
        4 => Some(Brand::ReadableStreamDefaultReader),
        5 => Some(Brand::ReadableStreamDefaultController),
        6 => Some(Brand::ReadableStreamAsyncIterator),
        7 => Some(Brand::WritableStream),
        8 => Some(Brand::WritableStreamDefaultWriter),
        9 => Some(Brand::WritableStreamDefaultController),
        10 => Some(Brand::TransformStream),
        11 => Some(Brand::TransformStreamDefaultController),
        12 => Some(Brand::ReadableByteStreamController),
        13 => Some(Brand::ReadableStreamBYOBReader),
        14 => Some(Brand::ReadableStreamBYOBRequest),
        15 => Some(Brand::TextDecoderStream),
        16 => Some(Brand::TextEncoderStream),
        17 => Some(Brand::CompressionStream),
        18 => Some(Brand::DecompressionStream),
        _ => None,
    }
}

pub(crate) fn has_brand(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
    expected: Brand,
) -> bool {
    stream_brand(scope, value) == Some(expected)
}

pub(crate) fn require_brand<'a>(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'a, v8::Value>,
    expected: Brand,
    message: &str,
) -> Option<v8::Local<'a, v8::Object>> {
    if has_brand(scope, value, expected) {
        v8::Local::<v8::Object>::try_from(value).ok()
    } else {
        throw_type_error(scope, message);
        None
    }
}

/// Returns the isolate-cached `ObjectTemplate` carrying `fields` internal slots.
fn record_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fields: usize,
) -> v8::Local<'s, v8::ObjectTemplate> {
    debug_assert!(fields <= MAX_RECORD_FIELDS);
    if let Some(mut s) = crate::state::scope(scope) {
        let (st, mut no_gc) = s.state();
        if let Some(cached) = st
            .caches
            .streams
            .record_templates
            .get(fields)
            .and_then(Option::as_ref)
        {
            return no_gc.local(cached);
        }
    }
    let tmpl = v8::ObjectTemplate::new(scope);
    tmpl.set_internal_field_count(fields);
    let global = v8::Global::new(scope, tmpl);
    if let Some(st) = bindings::isolate_state_mut::<crate::state::State>(scope)
        && let Some(slot) = st.caches.streams.record_templates.get_mut(fields)
    {
        *slot = Some(global);
    }
    tmpl
}

/// Allocates a fresh V8 heap record with `fields` internal slots (initialized
/// to `undefined`). Internal records are only ever accessed through internal
/// field indices so user mutations on `Object.prototype` cannot interfere.
pub(crate) fn new_record<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fields: usize,
) -> Option<v8::Local<'s, v8::Object>> {
    let tmpl = record_template(scope, fields);
    let obj = tmpl.new_instance(scope)?;
    let undef = v8::undefined(scope);
    for idx in 0..fields {
        obj.set_internal_field(idx, undef.into());
    }
    Some(obj)
}

/// Allocates an exposed branded instance in the current realm carrying `fields`
/// internal slots and inheriting from the realm's cached original prototype of
/// `id`.
pub(crate) fn new_branded_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: InterfaceId,
    brand: Brand,
    fields: usize,
) -> Option<v8::Local<'s, v8::Object>> {
    let (_, proto) = ensure_interface(scope, id)?;
    let obj = new_record(scope, fields)?;
    let _ = obj.set_prototype(scope, proto.into());
    set_brand(scope, obj, brand);
    Some(obj)
}

/// Installs lazy WebIDL data properties for Web Streams interface objects on
/// `global` and snapshots the realm's original `%Promise%` and
/// `%AsyncIteratorPrototype%` before page script executes.
pub(crate) fn install(scope: &mut v8::PinScope<'_, '_>, global: v8::Local<'_, v8::Object>) {
    let _ = ensure_realm_record(scope);
    for (id, name) in InterfaceId::ALL {
        let key = v8_str(scope, name);
        let data = v8::Integer::new(scope, i32::try_from(id as usize).unwrap_or(0));
        global.set_lazy_data_property_with_data(
            scope,
            key.into(),
            lazy_interface_getter,
            data.into(),
            v8::PropertyAttribute::DONT_ENUM,
            v8::SideEffectType::HasNoSideEffect,
            v8::SideEffectType::HasSideEffect,
        );
    }
}

fn capture_async_iterator_prototype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    v8::tc_scope!(let tc, scope);
    let source = v8_str(
        tc,
        "Object.getPrototypeOf(Object.getPrototypeOf(async function*(){}).prototype)",
    );
    let script = v8::Script::compile(tc, source, None)?;
    script.run(tc)?.to_object(tc)
}

/// Returns the hidden per-realm registry object for `scope`'s current context,
/// initializing it on first call.
pub(crate) fn ensure_realm_record<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let context = scope.get_current_context();
    let extras = context.get_extras_binding_object(scope);
    let key = realm_key(scope);
    if let Some(existing) = extras.get_private(scope, key)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(existing)
    {
        return Some(obj);
    }
    let record = new_record(scope, REALM_FIELDS)?;
    let global = context.global(scope);
    let promise_key = v8_str(scope, "Promise");
    if let Some(promise_ctor) = global.get(scope, promise_key.into()) {
        set_field(record, REALM_PROMISE_CTOR, promise_ctor);
    }
    let ab_key = v8_str(scope, "ArrayBuffer");
    if let Some(ab_ctor) = global.get(scope, ab_key.into()) {
        set_field(record, REALM_ARRAY_BUFFER_CTOR, ab_ctor);
    }
    let f16_key = v8_str(scope, "Float16Array");
    if let Some(f16_ctor) = global.get(scope, f16_key.into()) {
        set_field(record, REALM_FLOAT16_ARRAY_CTOR, f16_ctor);
    }
    if let Some(async_iter_proto) = capture_async_iterator_prototype(scope) {
        set_field(record, REALM_ASYNC_ITER_PROTO, async_iter_proto.into());
    }
    // Every element its own from the start: a read finds it and never looks
    // at `Array.prototype`, which the page can change.
    let undefined: v8::Local<v8::Value> = v8::undefined(scope).into();
    let interfaces = v8::Array::new_with_elements(scope, &[undefined; InterfaceId::COUNT * 2]);
    set_field(record, REALM_INTERFACES, interfaces.into());
    extras.set_private(scope, key, record.into());
    Some(record)
}

fn lazy_interface_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let raw = v8::Local::<v8::Integer>::try_from(args.data())
        .map(|i| i.value())
        .unwrap_or(-1);
    let Ok(index) = usize::try_from(raw) else {
        return;
    };
    let Some(id) = InterfaceId::from_index(index) else {
        return;
    };
    let Some(context) = args.holder().get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    if let Some((ctor, _)) = ensure_interface(scope, id) {
        rv.set(ctor.into());
    }
}

fn ctor_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: InterfaceId,
) -> v8::Local<'s, v8::FunctionTemplate> {
    let idx = id as usize;
    if let Some(mut s) = crate::state::scope(scope) {
        let (st, mut no_gc) = s.state();
        if let Some(cached) = st
            .caches
            .streams
            .ctor_templates
            .get(idx)
            .and_then(Option::as_ref)
        {
            return no_gc.local(cached);
        }
    }
    let tmpl = match id {
        InterfaceId::ByteLengthQueuingStrategy => super::queuing::make_byte_length_template(scope),
        InterfaceId::CountQueuingStrategy => super::queuing::make_count_template(scope),
        InterfaceId::ReadableStream => super::readable::make_readable_stream_template(scope),
        InterfaceId::ReadableStreamDefaultReader => {
            super::readable::make_default_reader_template(scope)
        }
        InterfaceId::ReadableStreamDefaultController => {
            super::readable::make_default_controller_template(scope)
        }
        InterfaceId::WritableStream => super::writable::make_writable_stream_template(scope),
        InterfaceId::WritableStreamDefaultWriter => {
            super::writable::make_default_writer_template(scope)
        }
        InterfaceId::WritableStreamDefaultController => {
            super::writable::make_default_controller_template(scope)
        }
        InterfaceId::TransformStream => super::transform::make_transform_stream_template(scope),
        InterfaceId::TransformStreamDefaultController => {
            super::transform::make_default_controller_template(scope)
        }
        InterfaceId::ReadableByteStreamController => {
            super::byte::make_byte_controller_template(scope)
        }
        InterfaceId::ReadableStreamBYOBReader => super::byte::make_byob_reader_template(scope),
        InterfaceId::ReadableStreamBYOBRequest => super::byte::make_byob_request_template(scope),
        InterfaceId::TextDecoderStream => {
            super::encoding_streams::make_text_decoder_stream_template(scope)
        }
        InterfaceId::TextEncoderStream => {
            super::encoding_streams::make_text_encoder_stream_template(scope)
        }
        InterfaceId::CompressionStream => {
            super::compression_streams::make_compression_stream_template(scope)
        }
        InterfaceId::DecompressionStream => {
            super::compression_streams::make_decompression_stream_template(scope)
        }
    };
    let global = v8::Global::new(scope, tmpl);
    if let Some(st) = bindings::isolate_state_mut::<crate::state::State>(scope)
        && let Some(slot) = st.caches.streams.ctor_templates.get_mut(idx)
    {
        *slot = Some(global);
    }
    tmpl
}

/// Returns `(constructor, prototype)` for `id` in `scope`'s current realm,
/// initializing and caching both inside the hidden per-realm record.
pub(crate) fn ensure_interface<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: InterfaceId,
) -> Option<(v8::Local<'s, v8::Function>, v8::Local<'s, v8::Object>)> {
    let realm = ensure_realm_record(scope)?;
    let interfaces =
        v8::Local::<v8::Array>::try_from(get_field(scope, realm, REALM_INTERFACES)).ok()?;
    let ctor_slot = u32::try_from((id as usize).saturating_mul(2)).ok()?;
    let proto_slot = ctor_slot.saturating_add(1);
    if let (Some(ctor_val), Some(proto_val)) = (
        interfaces.get_index(scope, ctor_slot),
        interfaces.get_index(scope, proto_slot),
    ) && let Ok(ctor) = v8::Local::<v8::Function>::try_from(ctor_val)
        && let Ok(proto_obj) = v8::Local::<v8::Object>::try_from(proto_val)
    {
        return Some((ctor, proto_obj));
    }
    let tmpl = ctor_template(scope, id);
    let ctor = tmpl.get_function(scope)?;
    let proto_key = v8_str(scope, "prototype");
    let proto = ctor.get(scope, proto_key.into())?.to_object(scope)?;
    set_array_index(scope, interfaces, ctor_slot, ctor.into());
    set_array_index(scope, interfaces, proto_slot, proto.into());
    match id {
        InterfaceId::ByteLengthQueuingStrategy => {
            super::queuing::populate_byte_length_proto(scope, proto);
        }
        InterfaceId::CountQueuingStrategy => {
            super::queuing::populate_count_proto(scope, proto);
        }
        InterfaceId::ReadableStream => {
            super::readable::populate_readable_stream(scope, ctor, proto);
        }
        InterfaceId::ReadableStreamDefaultReader => {
            super::readable::populate_default_reader_proto(scope, proto);
        }
        InterfaceId::ReadableStreamDefaultController => {
            super::readable::populate_default_controller_proto(scope, proto);
        }
        InterfaceId::WritableStream => {
            super::writable::populate_writable_stream_proto(scope, proto);
        }
        InterfaceId::WritableStreamDefaultWriter => {
            super::writable::populate_default_writer_proto(scope, proto);
        }
        InterfaceId::WritableStreamDefaultController => {
            super::writable::populate_default_controller_proto(scope, proto);
        }
        InterfaceId::TransformStream => {
            super::transform::populate_transform_stream_proto(scope, proto);
        }
        InterfaceId::TransformStreamDefaultController => {
            super::transform::populate_default_controller_proto(scope, proto);
        }
        InterfaceId::ReadableByteStreamController => {
            super::byte::populate_byte_controller_proto(scope, proto);
        }
        InterfaceId::ReadableStreamBYOBReader => {
            super::byte::populate_byob_reader_proto(scope, proto);
        }
        InterfaceId::ReadableStreamBYOBRequest => {
            super::byte::populate_byob_request_proto(scope, proto);
        }
        InterfaceId::TextDecoderStream => {
            super::encoding_streams::populate_text_decoder_stream_proto(scope, proto);
        }
        InterfaceId::TextEncoderStream => {
            super::encoding_streams::populate_text_encoder_stream_proto(scope, proto);
        }
        InterfaceId::CompressionStream => {
            super::compression_streams::populate_compression_stream_proto(scope, proto);
        }
        InterfaceId::DecompressionStream => {
            super::compression_streams::populate_decompression_stream_proto(scope, proto);
        }
    }
    Some((ctor, proto))
}

/// Builds the base `FunctionTemplate` for a WebIDL stream interface with
/// non-writable `prototype`, `Symbol.toStringTag`, and `fields` internal slots.
pub(crate) fn base_interface_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
    length: i32,
    fields: usize,
    ctor: impl v8::MapFnTo<v8::FunctionCallback>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    let tmpl = v8::FunctionTemplate::builder(ctor)
        .length(length)
        .build(scope);
    tmpl.set_class_name(v8_str(scope, name));
    tmpl.read_only_prototype();
    debug_assert!(fields <= MAX_RECORD_FIELDS);
    tmpl.instance_template(scope)
        .set_internal_field_count(fields);
    let proto = tmpl.prototype_template(scope);
    crate::templates::to_string_tag(scope, proto, name);
    tmpl
}

/// Creates a non-constructor V8 function carrying `name` and `length`.
pub(crate) fn make_builtin_fn<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
    length: i32,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
) -> Option<v8::Local<'s, v8::Function>> {
    let tmpl = v8::FunctionTemplate::builder(callback)
        .length(length)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    let func = tmpl.get_function(scope)?;
    func.set_name(v8_str(scope, name));
    Some(func)
}

/// Defines a WebIDL enumerable, configurable, writable method on `target`.
pub(crate) fn define_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'_, v8::Object>,
    name: &str,
    length: i32,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
) -> Option<v8::Local<'s, v8::Function>> {
    let func = make_builtin_fn(scope, name, length, callback)?;
    let key = v8_str(scope, name);
    let _ = target.define_own_property(scope, key.into(), func.into(), v8::PropertyAttribute::NONE);
    Some(func)
}

/// Defines a WebIDL enumerable, configurable read-only accessor attribute on
/// `target` whose getter function carries the WebIDL `"get <name>"` name.
pub(crate) fn define_getter(
    scope: &mut v8::PinScope<'_, '_>,
    target: v8::Local<'_, v8::Object>,
    name: &str,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let getter_name = format!("get {name}");
    let Some(getter_fn) = make_builtin_fn(scope, &getter_name, 0, callback) else {
        return;
    };
    let mut desc =
        v8::PropertyDescriptor::new_from_get_set(getter_fn.into(), v8::undefined(scope).into());
    desc.set_enumerable(true);
    desc.set_configurable(true);
    let key = v8_str(scope, name);
    let _ = target.define_property(scope, key.into(), &desc);
}

/// Creates a non-constructor callback bound to `data` (used for Promise
/// reaction handlers and queued microtasks without storing `v8::Global`).
pub(crate) fn make_closure<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'_, v8::Value>,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
) -> Option<v8::Local<'s, v8::Function>> {
    let data = v8::Local::new(scope, data);
    v8::Function::builder(callback)
        .data(data)
        .length(0)
        .build(scope)
}

// --- Internal field accessors ---

pub(crate) fn get_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'_, v8::Object>,
    index: usize,
) -> v8::Local<'s, v8::Value> {
    obj.get_internal_field(scope, index)
        .and_then(|d| v8::Local::<v8::Value>::try_from(d).ok())
        .unwrap_or_else(|| v8::undefined(scope).into())
}

pub(crate) fn get_opt_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'_, v8::Object>,
    index: usize,
) -> Option<v8::Local<'s, v8::Value>> {
    let val = get_field(scope, obj, index);
    (!val.is_undefined()).then_some(val)
}

pub(crate) fn get_opt_obj<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'_, v8::Object>,
    index: usize,
) -> Option<v8::Local<'s, v8::Object>> {
    let val = get_field(scope, obj, index);
    if val.is_undefined() || val.is_null() {
        return None;
    }
    v8::Local::<v8::Object>::try_from(val).ok()
}

pub(crate) fn set_field(
    obj: v8::Local<'_, v8::Object>,
    index: usize,
    value: v8::Local<'_, v8::Value>,
) {
    obj.set_internal_field(index, value.into());
}

pub(crate) fn clear_field(
    scope: &mut v8::PinScope<'_, '_>,
    obj: v8::Local<'_, v8::Object>,
    index: usize,
) {
    obj.set_internal_field(index, v8::undefined(scope).into());
}

pub(crate) fn get_bool(
    scope: &mut v8::PinScope<'_, '_>,
    obj: v8::Local<'_, v8::Object>,
    index: usize,
) -> bool {
    get_field(scope, obj, index).is_true()
}

pub(crate) fn set_bool(
    scope: &mut v8::PinScope<'_, '_>,
    obj: v8::Local<'_, v8::Object>,
    index: usize,
    value: bool,
) {
    set_field(obj, index, v8::Boolean::new(scope, value).into());
}

pub(crate) fn get_i32(
    scope: &mut v8::PinScope<'_, '_>,
    obj: v8::Local<'_, v8::Object>,
    index: usize,
) -> i32 {
    get_field(scope, obj, index).int32_value(scope).unwrap_or(0)
}

pub(crate) fn set_i32(
    scope: &mut v8::PinScope<'_, '_>,
    obj: v8::Local<'_, v8::Object>,
    index: usize,
    value: i32,
) {
    set_field(obj, index, v8::Integer::new(scope, value).into());
}

pub(crate) fn get_f64(
    scope: &mut v8::PinScope<'_, '_>,
    obj: v8::Local<'_, v8::Object>,
    index: usize,
) -> f64 {
    get_field(scope, obj, index)
        .number_value(scope)
        .unwrap_or(0.0)
}

pub(crate) fn set_f64(
    scope: &mut v8::PinScope<'_, '_>,
    obj: v8::Local<'_, v8::Object>,
    index: usize,
    value: f64,
) {
    set_field(obj, index, v8::Number::new(scope, value).into());
}

// --- Error and realm helpers ---

pub(crate) fn relevant_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'_, v8::Object>,
) -> v8::Local<'s, v8::Context> {
    obj.get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context())
}

pub(crate) fn type_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    message: &str,
) -> v8::Local<'s, v8::Value> {
    let msg = v8_str(scope, message);
    v8::Exception::type_error(scope, msg)
}

pub(crate) fn range_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    message: &str,
) -> v8::Local<'s, v8::Value> {
    let msg = v8_str(scope, message);
    v8::Exception::range_error(scope, msg)
}

pub(crate) fn throw_type_error(scope: &mut v8::PinScope<'_, '_>, message: &str) {
    let err = type_error(scope, message);
    scope.throw_exception(err);
}

pub(crate) fn throw_range_error(scope: &mut v8::PinScope<'_, '_>, message: &str) {
    let err = range_error(scope, message);
    scope.throw_exception(err);
}

// --- Promise helpers ---

const RESOLVER_RESOLVE: usize = 0;
const RESOLVER_REJECT: usize = 1;
const RESOLVER_FIELDS: usize = 2;

fn capture_promise_executor_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    if let Ok(record) = v8::Local::<v8::Object>::try_from(args.data()) {
        set_field(record, RESOLVER_RESOLVE, args.get(0));
        set_field(record, RESOLVER_REJECT, args.get(1));
    }
    let _ = scope;
}

/// Creates a `(resolver_record, promise)` pair using the current realm's
/// snapshotted intrinsic `%Promise%` constructor so the resolver handle can be
/// stored directly in a V8 internal field without `v8::Global` or `unsafe`
/// casts (`v8::PromiseResolver` has no safe `TryFrom<v8::Value>`).
pub(crate) fn new_promise_pair<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Promise>)> {
    let realm = ensure_realm_record(scope)?;
    let ctor_val = get_opt_field(scope, realm, REALM_PROMISE_CTOR)?;
    let ctor = v8::Local::<v8::Function>::try_from(ctor_val).ok()?;
    let record = new_record(scope, RESOLVER_FIELDS)?;
    let executor = make_closure(scope, record.into(), capture_promise_executor_cb)?;
    let instance = ctor.new_instance(scope, &[executor.into()])?;
    let promise = v8::Local::<v8::Promise>::try_from(instance).ok()?;
    Some((record, promise))
}

pub(crate) fn resolve_record(
    scope: &mut v8::PinScope<'_, '_>,
    record: v8::Local<'_, v8::Object>,
    value: v8::Local<'_, v8::Value>,
) {
    if let Some(obj) = get_opt_obj(scope, record, RESOLVER_RESOLVE)
        && let Ok(func) = v8::Local::<v8::Function>::try_from(obj)
    {
        let undef = v8::undefined(scope).into();
        let _ = func.call(scope, undef, &[value]);
    }
}

pub(crate) fn reject_record(
    scope: &mut v8::PinScope<'_, '_>,
    record: v8::Local<'_, v8::Object>,
    reason: v8::Local<'_, v8::Value>,
) {
    if let Some(obj) = get_opt_obj(scope, record, RESOLVER_REJECT)
        && let Ok(func) = v8::Local::<v8::Function>::try_from(obj)
    {
        let undef = v8::undefined(scope).into();
        let _ = func.call(scope, undef, &[reason]);
    }
}

/// WebIDL "a promise resolved with `value`" in the current realm: returns
/// `value` unchanged when it is already a Promise from the current realm with
/// an unmodified `constructor` property equal to the realm's initial
/// `%Promise%`.
pub(crate) fn promise_resolve<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let value = v8::Local::new(scope, value);
    if let Ok(promise) = v8::Local::<v8::Promise>::try_from(value)
        && promise.get_creation_context(scope) == Some(scope.get_current_context())
        && let Some(realm) = ensure_realm_record(scope)
        && let Some(initial_ctor) = get_opt_field(scope, realm, REALM_PROMISE_CTOR)
    {
        v8::tc_scope!(let tc, scope);
        let ctor_key = v8_str(tc, "constructor");
        if let Some(ctor) = promise.get(tc, ctor_key.into()) {
            if ctor.same_value(initial_ctor) {
                return Some(promise);
            }
        } else if let Some(exc) = tc.exception() {
            return promise_rejected_with(tc, exc);
        }
    }
    let resolver = v8::PromiseResolver::new(scope)?;
    let _ = resolver.resolve(scope, value);
    Some(resolver.get_promise(scope))
}

pub(crate) fn promise_resolved_undefined<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let resolver = v8::PromiseResolver::new(scope)?;
    let undef = v8::undefined(scope);
    let _ = resolver.resolve(scope, undef.into());
    Some(resolver.get_promise(scope))
}

pub(crate) fn promise_rejected_with<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reason: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let reason = v8::Local::new(scope, reason);
    let resolver = v8::PromiseResolver::new(scope)?;
    let _ = resolver.reject(scope, reason);
    Some(resolver.get_promise(scope))
}

pub(crate) fn promise_rejected_handled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reason: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let promise = promise_rejected_with(scope, reason)?;
    promise.mark_as_handled();
    Some(promise)
}

/// Attaches fulfillment and rejection reactions directly via V8's native
/// `PerformPromiseThen`, bypassing `Promise.prototype.then` and
/// `Symbol.species`, and marks the derived internal promise as handled.
pub(crate) fn upon_promise(
    scope: &mut v8::PinScope<'_, '_>,
    promise: v8::Local<'_, v8::Promise>,
    on_fulfilled: v8::Local<'_, v8::Function>,
    on_rejected: v8::Local<'_, v8::Function>,
) {
    if let Some(derived) = promise.then2(scope, on_fulfilled, on_rejected) {
        derived.mark_as_handled();
    }
}

/// Attaches a fulfillment-only reaction via `PerformPromiseThen` and leaves the
/// original rejection unhandled status undisturbed on the derived promise.
pub(crate) fn upon_rejection(
    scope: &mut v8::PinScope<'_, '_>,
    promise: v8::Local<'_, v8::Promise>,
    on_rejected: v8::Local<'_, v8::Function>,
) {
    let Some(noop) = make_closure(scope, v8::undefined(scope).into(), noop_callback) else {
        return;
    };
    upon_promise(scope, promise, noop, on_rejected);
}

fn noop_callback(
    _: &mut v8::PinScope<'_, '_>,
    _: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
}

pub(crate) fn resolve_stored(
    scope: &mut v8::PinScope<'_, '_>,
    holder: v8::Local<'_, v8::Object>,
    slot: usize,
    value: v8::Local<'_, v8::Value>,
) {
    if let Some(record) = get_opt_obj(scope, holder, slot) {
        resolve_record(scope, record, value);
    }
}

pub(crate) fn reject_stored(
    scope: &mut v8::PinScope<'_, '_>,
    holder: v8::Local<'_, v8::Object>,
    slot: usize,
    reason: v8::Local<'_, v8::Value>,
) {
    if let Some(record) = get_opt_obj(scope, holder, slot) {
        reject_record(scope, record, reason);
    }
}

pub(crate) fn mark_stored_handled(
    scope: &mut v8::PinScope<'_, '_>,
    holder: v8::Local<'_, v8::Object>,
    slot: usize,
) {
    if let Some(obj) = get_opt_obj(scope, holder, slot)
        && let Ok(promise) = v8::Local::<v8::Promise>::try_from(obj)
    {
        promise.mark_as_handled();
    }
}

/// Creates `{ value, done }` using own data properties so setters installed on
/// `Object.prototype` cannot fire (WHATWG Streams `CreateReadResult`).
pub(crate) fn set_array_index(
    scope: &mut v8::PinScope<'_, '_>,
    arr: v8::Local<'_, v8::Array>,
    index: u32,
    value: v8::Local<'_, v8::Value>,
) {
    let key = v8::Integer::new_from_unsigned(scope, index);
    if let Some(name) = key.to_string(scope) {
        let _ = arr.create_data_property(scope, name.into(), value);
    }
}

pub(crate) fn create_iter_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'_, v8::Value>,
    done: bool,
) -> v8::Local<'s, v8::Value> {
    let obj = v8::Object::new(scope);
    let value_key = v8_str(scope, "value");
    let done_key = v8_str(scope, "done");
    let done_val = v8::Boolean::new(scope, done);
    let _ = obj.create_data_property(scope, value_key.into(), value);
    let _ = obj.create_data_property(scope, done_key.into(), done_val.into());
    obj.into()
}

// --- WebIDL dictionary & strategy conversion helpers ---

/// Converted `QueuingStrategy` dictionary (members read in WebIDL
/// lexicographical order: `highWaterMark`, `size`).
pub(crate) struct QueuingStrategyDict<'s> {
    pub(crate) high_water_mark: Option<f64>,
    pub(crate) size: Option<v8::Local<'s, v8::Function>>,
}

pub(crate) fn convert_queuing_strategy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<QueuingStrategyDict<'s>> {
    if value.is_undefined() || value.is_null() {
        return Some(QueuingStrategyDict {
            high_water_mark: None,
            size: None,
        });
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(value) else {
        throw_type_error(
            scope,
            "The provided strategy value is not of type 'QueuingStrategy'.",
        );
        return None;
    };
    let hwm_key = v8_str(scope, "highWaterMark");
    let hwm_val = obj.get(scope, hwm_key.into())?;
    let high_water_mark = if hwm_val.is_undefined() {
        None
    } else {
        let num = hwm_val.to_number(scope)?.value();
        Some(num)
    };
    let size_key = v8_str(scope, "size");
    let size_val = obj.get(scope, size_key.into())?;
    let size = if size_val.is_undefined() {
        None
    } else if let Ok(func) = v8::Local::<v8::Function>::try_from(size_val) {
        Some(func)
    } else {
        throw_type_error(
            scope,
            "Failed to read the 'size' property from 'QueuingStrategy': The provided value is not a function.",
        );
        return None;
    };
    Some(QueuingStrategyDict {
        high_water_mark,
        size,
    })
}

/// WHATWG Streams §7.3 `ExtractHighWaterMark`.
pub(crate) fn extract_high_water_mark(
    scope: &mut v8::PinScope<'_, '_>,
    strategy: &QueuingStrategyDict<'_>,
    default_hwm: f64,
) -> Option<f64> {
    let Some(hwm) = strategy.high_water_mark else {
        return Some(default_hwm);
    };
    if hwm.is_nan() || hwm < 0.0 {
        throw_range_error(
            scope,
            "A queueing strategy's highWaterMark property must be a nonnegative, non-NaN number.",
        );
        return None;
    }
    Some(hwm)
}

/// WHATWG Streams §7.1 `IsNonNegativeNumber`.
pub(crate) fn is_non_negative_number(v: f64) -> bool {
    !v.is_nan() && v >= 0.0
}

/// WebIDL `[EnforceRange] unsigned long long` conversion (used for
/// `UnderlyingSource.autoAllocateChunkSize`).
pub(crate) fn convert_enforce_range_u64(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<u64> {
    let num = value.to_number(scope)?.value();
    if !num.is_finite() {
        throw_type_error(
            scope,
            "Value is outside the 'unsigned long long' value range.",
        );
        return None;
    }
    let truncated = num.trunc();
    // Largest IEEE 754 f64 strictly less than 2^64 is `18446744073709549568.0`.
    const MAX_U64_F64: f64 = 18_446_744_073_709_549_568.0;
    if !(0.0..=MAX_U64_F64).contains(&truncated) {
        throw_type_error(
            scope,
            "Value is outside the 'unsigned long long' value range.",
        );
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "range-checked finite truncated integer within [0, MAX_U64_F64]"
    )]
    Some(truncated as u64)
}

/// Converts a WebIDL optional callback function member (`undefined` -> `None`,
/// anything else non-callable -> `TypeError`).
pub(crate) fn get_optional_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'_, v8::Object>,
    dict_name: &str,
    member: &str,
) -> Option<Option<v8::Local<'s, v8::Function>>> {
    let key = v8_str(scope, member);
    let val = obj.get(scope, key.into())?;
    if val.is_undefined() {
        return Some(None);
    }
    let Ok(func) = v8::Local::<v8::Function>::try_from(val) else {
        throw_type_error(
            scope,
            &format!(
                "Failed to read the '{member}' property from '{dict_name}': The provided value is not a function."
            ),
        );
        return None;
    };
    Some(Some(func))
}

/// ECMA-262 `GetMethod(V, P)`: `undefined` and `null` map to `None`; any other
/// non-callable value throws `TypeError`.
pub(crate) fn get_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    key: v8::Local<'s, v8::Name>,
) -> Option<Option<v8::Local<'s, v8::Function>>> {
    let func = obj.get(scope, key.into())?;
    if func.is_undefined() || func.is_null() {
        return Some(None);
    }
    let Ok(callable) = v8::Local::<v8::Function>::try_from(func) else {
        throw_type_error(scope, "Property is not callable.");
        return None;
    };
    Some(Some(callable))
}

// --- Amortized O(1) FIFO queue backed by a V8 array internal record ---

const Q_ARRAY: usize = 0;
const Q_HEAD: usize = 1;
const Q_TAIL: usize = 2;
const Q_FIELDS: usize = 3;

const PAIR_VALUE: usize = 0;
const PAIR_SIZE: usize = 1;
const PAIR_FIELDS: usize = 2;

pub(crate) fn new_fifo<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    let q = new_record(scope, Q_FIELDS)?;
    let arr = v8::Array::new(scope, 0);
    set_field(q, Q_ARRAY, arr.into());
    set_i32(scope, q, Q_HEAD, 0);
    set_i32(scope, q, Q_TAIL, 0);
    Some(q)
}

pub(crate) fn fifo_len(scope: &mut v8::PinScope<'_, '_>, q: v8::Local<'_, v8::Object>) -> usize {
    let head = get_i32(scope, q, Q_HEAD);
    let tail = get_i32(scope, q, Q_TAIL);
    usize::try_from(tail.saturating_sub(head)).unwrap_or(0)
}

pub(crate) fn fifo_is_empty(
    scope: &mut v8::PinScope<'_, '_>,
    q: v8::Local<'_, v8::Object>,
) -> bool {
    fifo_len(scope, q) == 0
}

pub(crate) fn fifo_push(
    scope: &mut v8::PinScope<'_, '_>,
    q: v8::Local<'_, v8::Object>,
    value: v8::Local<'_, v8::Value>,
) {
    let Some(arr_obj) = get_opt_obj(scope, q, Q_ARRAY) else {
        return;
    };
    let Ok(arr) = v8::Local::<v8::Array>::try_from(arr_obj) else {
        return;
    };
    let tail = get_i32(scope, q, Q_TAIL);
    let Ok(tail_u32) = u32::try_from(tail) else {
        return;
    };
    let Some(next_tail) = tail.checked_add(1) else {
        return;
    };
    set_array_index(scope, arr, tail_u32, value);
    set_i32(scope, q, Q_TAIL, next_tail);
}

pub(crate) fn fifo_peek<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    q: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let head = get_i32(scope, q, Q_HEAD);
    let tail = get_i32(scope, q, Q_TAIL);
    if head >= tail {
        return None;
    }
    let arr_obj = get_opt_obj(scope, q, Q_ARRAY)?;
    let arr = v8::Local::<v8::Array>::try_from(arr_obj).ok()?;
    let head_u32 = u32::try_from(head).ok()?;
    arr.get_index(scope, head_u32)
}

pub(crate) fn fifo_pop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    q: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let head = get_i32(scope, q, Q_HEAD);
    let tail = get_i32(scope, q, Q_TAIL);
    if head >= tail {
        return None;
    }
    let arr_obj = get_opt_obj(scope, q, Q_ARRAY)?;
    let arr = v8::Local::<v8::Array>::try_from(arr_obj).ok()?;
    let head_u32 = u32::try_from(head).ok()?;
    let value = arr.get_index(scope, head_u32)?;
    let undef = v8::undefined(scope);
    set_array_index(scope, arr, head_u32, undef.into());
    let next_head = head.saturating_add(1);
    if next_head >= tail {
        if tail > 64 {
            set_field(q, Q_ARRAY, v8::Array::new(scope, 0).into());
        }
        set_i32(scope, q, Q_HEAD, 0);
        set_i32(scope, q, Q_TAIL, 0);
    } else if next_head >= 64 && next_head.saturating_mul(2) >= tail {
        let remaining = tail.saturating_sub(next_head);
        let fresh = v8::Array::new(scope, remaining);
        for offset in 0..remaining {
            if let (Ok(src), Ok(dst)) = (
                u32::try_from(next_head.saturating_add(offset)),
                u32::try_from(offset),
            ) && let Some(item) = arr.get_index(scope, src)
            {
                set_array_index(scope, fresh, dst, item);
            }
        }
        set_field(q, Q_ARRAY, fresh.into());
        set_i32(scope, q, Q_HEAD, 0);
        set_i32(scope, q, Q_TAIL, remaining);
    } else {
        set_i32(scope, q, Q_HEAD, next_head);
    }
    Some(value)
}

pub(crate) fn fifo_clear(scope: &mut v8::PinScope<'_, '_>, q: v8::Local<'_, v8::Object>) {
    set_field(q, Q_ARRAY, v8::Array::new(scope, 0).into());
    set_i32(scope, q, Q_HEAD, 0);
    set_i32(scope, q, Q_TAIL, 0);
}

/// WHATWG Streams §7.1.3 `EnqueueValueWithSize`.
pub(crate) fn enqueue_value_with_size(
    scope: &mut v8::PinScope<'_, '_>,
    container: v8::Local<'_, v8::Object>,
    queue_slot: usize,
    total_slot: usize,
    value: v8::Local<'_, v8::Value>,
    size: v8::Local<'_, v8::Value>,
) -> Option<()> {
    let size_num = size.to_number(scope)?.value();
    if !is_non_negative_number(size_num) || size_num.is_infinite() {
        throw_range_error(
            scope,
            "The return value of a queueing strategy's size function must be a finite, non-NaN, non-negative number.",
        );
        return None;
    }
    let pair = new_record(scope, PAIR_FIELDS)?;
    set_field(pair, PAIR_VALUE, value);
    set_f64(scope, pair, PAIR_SIZE, size_num);
    let q = get_opt_obj(scope, container, queue_slot)?;
    fifo_push(scope, q, pair.into());
    let total = get_f64(scope, container, total_slot) + size_num;
    set_f64(scope, container, total_slot, total);
    Some(())
}

/// WHATWG Streams §7.1.1 `DequeueValue`.
///
/// Only clamps negative values (and `-0.0`) back to `+0.0`; intentionally keeps
/// small positive floating-point drift until [`reset_queue`] runs per spec.
pub(crate) fn dequeue_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    container: v8::Local<'_, v8::Object>,
    queue_slot: usize,
    total_slot: usize,
) -> Option<v8::Local<'s, v8::Value>> {
    let q = get_opt_obj(scope, container, queue_slot)?;
    let pair_val = fifo_pop(scope, q)?;
    let pair = v8::Local::<v8::Object>::try_from(pair_val).ok()?;
    let value = get_field(scope, pair, PAIR_VALUE);
    let size = get_f64(scope, pair, PAIR_SIZE);
    let mut total = get_f64(scope, container, total_slot) - size;
    if total <= 0.0 {
        total = 0.0;
    }
    set_f64(scope, container, total_slot, total);
    Some(value)
}

/// WHATWG Streams §7.1.4 `PeekQueueValue`.
pub(crate) fn peek_queue_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    container: v8::Local<'_, v8::Object>,
    queue_slot: usize,
) -> Option<v8::Local<'s, v8::Value>> {
    let q = get_opt_obj(scope, container, queue_slot)?;
    let pair_val = fifo_peek(scope, q)?;
    let pair = v8::Local::<v8::Object>::try_from(pair_val).ok()?;
    Some(get_field(scope, pair, PAIR_VALUE))
}

/// WHATWG Streams §7.1.5 `ResetQueue`.
pub(crate) fn reset_queue(
    scope: &mut v8::PinScope<'_, '_>,
    container: v8::Local<'_, v8::Object>,
    queue_slot: usize,
    total_slot: usize,
) {
    if let Some(q) = get_opt_obj(scope, container, queue_slot) {
        fifo_clear(scope, q);
    }
    set_f64(scope, container, total_slot, 0.0);
}

// --- AbortSignal DOM integration helpers ---

/// Allocates a fresh non-aborted DOM `AbortSignal` owned by the current realm's
/// execution context and returns its JS wrapper (bypassing page mutations on
/// `globalThis.AbortController`).
pub(crate) fn create_abort_signal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    let mut s = crate::state::scope(scope)?;
    let root = {
        let (state, mut no_gc) = s.state_mut();
        state.dom.mutate(|cx| {
            let exec = if let Some(window) = no_gc.unwrap::<dom::Window>(cx.gc, global) {
                cx.window_context(window)
            } else {
                let worker = no_gc.unwrap::<dom::WorkerGlobalScope>(cx.gc, global)?;
                cx.worker_global_context(worker)
            };
            let controller = cx.create_abort_controller(exec);
            let signal = cx.abort_controller_signal(controller);
            Some(dom::ObjectRoot::EventTarget(elise::Persistent::new(
                cx.gc, signal,
            )))
        })?
    };
    crate::state::report(&mut s);
    let val = crate::listeners::wrap_object(&mut s, &root)?;
    v8::Local::<v8::Object>::try_from(val).ok()
}

/// Runs DOM's "signal abort" on the wrapped `AbortSignal`, synthesizing a new
/// `AbortError` `DOMException` in the signal's realm when `reason` is
/// `undefined`. Does nothing if the signal is already aborted.
pub(crate) fn abort_signal_with_reason(
    scope: &mut v8::PinScope<'_, '_>,
    signal_obj: v8::Local<'_, v8::Object>,
    reason: v8::Local<'_, v8::Value>,
) {
    let ctx = relevant_context(scope, signal_obj);
    let cs = &mut v8::ContextScope::new(scope, ctx);
    let Some(mut s) = crate::state::scope(cs) else {
        return;
    };
    let signal = {
        let (state, mut no_gc) = s.state();
        state.dom.read(|cx| {
            let target = no_gc.unwrap::<dom::EventTargetImpl>(cx.gc, signal_obj)?;
            if !cx.is_abort_signal(target) || cx.abort_signal_aborted(target) {
                return None;
            }
            Some(elise::Persistent::new(cx.gc, target))
        })
    };
    let Some(signal) = signal else {
        return;
    };
    let stored_reason = if reason.is_undefined() {
        let Some(exc) = crate::exception::new_dom_exception(
            &mut s,
            "AbortError",
            "signal is aborted without reason",
        ) else {
            return;
        };
        exc.into()
    } else {
        v8::Local::new(s.scope(), reason)
    };
    {
        let (state, mut no_gc) = s.state();
        state.dom.read(|cx| {
            no_gc.set_strong_value(cx.abort_reason_edge(signal.get(cx.gc)), stored_reason);
        });
    }
    let mut host = crate::listeners::Host { scope: &mut s };
    dom_api::signal_abort(&mut host, &signal);
    crate::state::report(&mut s);
}

/// Returns `value` as an `Object` when it wraps a DOM `AbortSignal`.
pub(crate) fn is_abort_signal_obj<'a>(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'a, v8::Value>,
) -> Option<v8::Local<'a, v8::Object>> {
    let obj = v8::Local::<v8::Object>::try_from(value).ok()?;
    let mut s = crate::state::scope(scope)?;
    let (state, mut no_gc) = s.state();
    let ok = state.dom.read(|cx| {
        no_gc
            .unwrap::<dom::EventTargetImpl>(cx.gc, obj)
            .is_some_and(|target| cx.is_abort_signal(target))
    });
    ok.then_some(obj)
}

/// Returns the signal's abort reason if it is already aborted, else `None`.
pub(crate) fn abort_signal_reason_if_aborted<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    signal_obj: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let (aborted, reason) = {
        let mut s = crate::state::scope(scope)?;
        let (state, mut no_gc) = s.state();
        state.dom.read(|cx| {
            let target = no_gc.unwrap::<dom::EventTargetImpl>(cx.gc, signal_obj)?;
            if !cx.is_abort_signal(target) || !cx.abort_signal_aborted(target) {
                return Some((false, None));
            }
            let reason = cx.abort_reason(target).and_then(|e| no_gc.strong_value(e));
            Some((true, reason))
        })?
    };
    aborted.then(|| reason.unwrap_or_else(|| v8::undefined(scope).into()))
}

/// Registers an internal abort callback function on a non-aborted DOM
/// `AbortSignal` and returns its non-zero removal token.
pub(crate) fn add_abort_callback(
    scope: &mut v8::PinScope<'_, '_>,
    signal_obj: v8::Local<'_, v8::Object>,
    callback: v8::Local<'_, v8::Function>,
) -> Option<u64> {
    let callback = v8::Local::new(scope, callback);
    let mut s = crate::state::scope(scope)?;
    let id = {
        let (state, mut no_gc) = s.state_mut();
        let id = state.caches.streams.next_abort_callback_id;
        state.caches.streams.next_abort_callback_id = id.checked_add(1)?;
        let registered = state.dom.mutate(|cx| {
            let Some(target) = no_gc.unwrap::<dom::EventTargetImpl>(cx.gc, signal_obj) else {
                return false;
            };
            if !cx.is_abort_signal(target) {
                return false;
            }
            let algorithm = cx.add_callback_abort_algorithm(target, id);
            no_gc.set_strong_value(cx.abort_algorithm_callback_edge(algorithm), callback.into());
            true
        });
        registered.then_some(id)?
    };
    crate::state::report(&mut s);
    Some(id)
}

/// Removes a previously registered internal abort callback from `signal_obj`.
pub(crate) fn remove_abort_callback(
    scope: &mut v8::PinScope<'_, '_>,
    signal_obj: v8::Local<'_, v8::Object>,
    callback_id: u64,
) {
    let Some(mut s) = crate::state::scope(scope) else {
        return;
    };
    let (state, mut no_gc) = s.state_mut();
    state.dom.mutate(|cx| {
        if let Some(target) = no_gc.unwrap::<dom::EventTargetImpl>(cx.gc, signal_obj)
            && cx.is_abort_signal(target)
        {
            cx.remove_callback_abort_algorithm(target, callback_id);
        }
    });
}

/// Registers an internal abort callback directly on a rooted DOM `AbortSignal`
/// without forcing allocation of a JS wrapper (used for internal dependent
/// `fetch()` signals).
pub(super) fn add_abort_callback_target(
    scope: &mut v8::PinScope<'_, '_>,
    signal: &elise::Persistent<dom::EventTargetImpl>,
    callback: v8::Local<'_, v8::Function>,
) -> Option<u64> {
    let callback = v8::Local::new(scope, callback);
    let mut s = crate::state::scope(scope)?;
    let id = {
        let (state, mut no_gc) = s.state_mut();
        let id = state.caches.streams.next_abort_callback_id;
        state.caches.streams.next_abort_callback_id = id.checked_add(1)?;
        let registered = state.dom.mutate(|cx| {
            let target = signal.get(cx.gc);
            if !cx.is_abort_signal(target) || cx.abort_signal_aborted(target) {
                return false;
            }
            let algorithm = cx.add_callback_abort_algorithm(target, id);
            no_gc.set_strong_value(cx.abort_algorithm_callback_edge(algorithm), callback.into());
            true
        });
        registered.then_some(id)?
    };
    crate::state::report(&mut s);
    Some(id)
}

/// Removes a previously registered internal abort callback directly from a
/// rooted DOM `AbortSignal`.
pub(super) fn remove_abort_callback_target(
    dom: &mut dom::Dom,
    signal: &elise::Persistent<dom::EventTargetImpl>,
    callback_id: u64,
) {
    dom.mutate(|cx| {
        let target = signal.get(cx.gc);
        if cx.is_abort_signal(target) {
            cx.remove_callback_abort_algorithm(target, callback_id);
        }
    });
}

/// Copies bytes from a WebIDL `BufferSource` (or `AllowSharedBufferSource` when
/// `allow_shared` is `true`). Detached buffers yield an empty `Vec`; non-buffer
/// values (or shared buffers when `!allow_shared`) return `Err(())`.
pub(super) fn copy_buffer_source(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
    allow_shared: bool,
) -> Result<Vec<u8>, ()> {
    if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(value) {
        let kind = bindings::classify_view(scope, &view);
        if kind.shared && !allow_shared {
            return Err(());
        }
        if kind.detached {
            return Ok(Vec::new());
        }
        let len = view.byte_length();
        if len == 0 {
            return Ok(Vec::new());
        }
        if !view.has_buffer() {
            return bindings::with_view_bytes(&view, |slice| {
                let mut out = Vec::new();
                out.try_reserve_exact(slice.len()).map_err(|_| ())?;
                out.extend_from_slice(slice);
                Ok(out)
            });
        }
        let Some(store) = view.get_backing_store() else {
            return Ok(Vec::new());
        };
        return bindings::copy_backing_store_bytes(&store, view.byte_offset(), len).ok_or(());
    }
    if let Ok(shared) = v8::Local::<v8::SharedArrayBuffer>::try_from(value) {
        if !allow_shared {
            return Err(());
        }
        let store = shared.get_backing_store();
        return bindings::copy_backing_store_bytes(&store, 0, shared.byte_length()).ok_or(());
    }
    if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(value) {
        let kind = bindings::classify_array_buffer(ab);
        if kind.shared && !allow_shared {
            return Err(());
        }
        if kind.detached {
            return Ok(Vec::new());
        }
        let store = ab.get_backing_store();
        return bindings::copy_backing_store_bytes(&store, 0, ab.byte_length()).ok_or(());
    }
    Err(())
}

/// Wraps `bytes` in a freshly allocated `Uint8Array` belonging to `scope`'s
/// current realm without copying the vector payload.
pub(super) fn make_uint8_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: Vec<u8>,
) -> Option<v8::Local<'s, v8::Uint8Array>> {
    let len = bytes.len();
    let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
    let ab = v8::ArrayBuffer::with_backing_store(scope, &store);
    v8::Uint8Array::new(scope, ab, 0, len)
}

/// Installs the `GenericTransformStream` mixin's `readable` and `writable`
/// read-only accessors on `proto`, reading the wrapped `TransformStream` from
/// internal field slot `0` after checking `brand`.
pub(super) fn define_generic_transform_getters(
    scope: &mut v8::PinScope<'_, '_>,
    proto: v8::Local<'_, v8::Object>,
    brand: Brand,
) {
    match brand {
        Brand::TextDecoderStream => {
            define_getter(scope, proto, "readable", generic_get_readable_tds);
            define_getter(scope, proto, "writable", generic_get_writable_tds);
        }
        Brand::TextEncoderStream => {
            define_getter(scope, proto, "readable", generic_get_readable_tes);
            define_getter(scope, proto, "writable", generic_get_writable_tes);
        }
        Brand::CompressionStream => {
            define_getter(scope, proto, "readable", generic_get_readable_cs);
            define_getter(scope, proto, "writable", generic_get_writable_cs);
        }
        Brand::DecompressionStream => {
            define_getter(scope, proto, "readable", generic_get_readable_ds);
            define_getter(scope, proto, "writable", generic_get_writable_ds);
        }
        _ => debug_assert!(false, "unexpected GenericTransformStream brand"),
    }
}

fn generic_get_readable_impl(
    scope: &mut v8::PinScope<'_, '_>,
    this_val: v8::Local<'_, v8::Value>,
    brand: Brand,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(obj) = require_brand(scope, this_val, brand, "Illegal invocation") else {
        return;
    };
    if let Some(ts) = get_opt_obj(scope, obj, 0)
        && let Some(readable) = super::transform::transform_stream_readable(scope, ts)
    {
        rv.set(readable);
    }
}

fn generic_get_writable_impl(
    scope: &mut v8::PinScope<'_, '_>,
    this_val: v8::Local<'_, v8::Value>,
    brand: Brand,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(obj) = require_brand(scope, this_val, brand, "Illegal invocation") else {
        return;
    };
    if let Some(ts) = get_opt_obj(scope, obj, 0)
        && let Some(writable) = super::transform::transform_stream_writable(scope, ts)
    {
        rv.set(writable);
    }
}

fn generic_get_readable_tds(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    rv: v8::ReturnValue<v8::Value>,
) {
    generic_get_readable_impl(scope, args.this().into(), Brand::TextDecoderStream, rv);
}

fn generic_get_writable_tds(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    rv: v8::ReturnValue<v8::Value>,
) {
    generic_get_writable_impl(scope, args.this().into(), Brand::TextDecoderStream, rv);
}

fn generic_get_readable_tes(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    rv: v8::ReturnValue<v8::Value>,
) {
    generic_get_readable_impl(scope, args.this().into(), Brand::TextEncoderStream, rv);
}

fn generic_get_writable_tes(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    rv: v8::ReturnValue<v8::Value>,
) {
    generic_get_writable_impl(scope, args.this().into(), Brand::TextEncoderStream, rv);
}

fn generic_get_readable_cs(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    rv: v8::ReturnValue<v8::Value>,
) {
    generic_get_readable_impl(scope, args.this().into(), Brand::CompressionStream, rv);
}

fn generic_get_writable_cs(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    rv: v8::ReturnValue<v8::Value>,
) {
    generic_get_writable_impl(scope, args.this().into(), Brand::CompressionStream, rv);
}

fn generic_get_readable_ds(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    rv: v8::ReturnValue<v8::Value>,
) {
    generic_get_readable_impl(scope, args.this().into(), Brand::DecompressionStream, rv);
}

fn generic_get_writable_ds(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    rv: v8::ReturnValue<v8::Value>,
) {
    generic_get_writable_impl(scope, args.this().into(), Brand::DecompressionStream, rv);
}
