//! V8-side helpers for IndexedDB: raw UTF-16 `DOMString` conversion preserving
//! unpaired surrogates, iterative JS <-> `IdbKey` conversion (W3C IndexedDB 3.0
//! §5.1–§5.2), `IDBKeyRange`/`IDBRequest`/`DOMException` cached getter
//! materialization, `IDBFactory.databases()` promise resolution, and
//! end-of-microtask-checkpoint transaction deactivation.

use std::collections::{HashMap, HashSet};

use dom::{
    EventTargetImpl, ExecutionContext, IdbCursor, IdbKeyRange, IdbObjectStore,
    IdbRequestResultKind, IdbTargetState, IdbTxLifecycle, IdbTxMode, ObjectRef,
};
use dom_api::{
    IdbBackfillInput, IdbCursorField, IdbKeyPathOwner, IdbPreparedCursorUpdate, IdbPreparedPut,
    IdbPutFailure, IdbSourceObject, OutboundIdbRequest,
};
use elise::{Gc, Persistent};
use protocol::BigBuffer;
use protocol::indexed_db::{
    EncodedIdbKey, IdbDatabaseInfo, IdbKey, IdbKeyPath, IdbKeyRange as WireKeyRange, IdbString,
    IdbWireError, IdbWireIndexBackfillEntry, IdbWireIndexKey, IdbWireIndexKeys,
    IdbWireResolvedIndexKeys, MAX_DB_VERSION, MAX_IPC_PAYLOAD_BYTES, MAX_KEY_DEPTH, decode_key,
};

use crate::state::{Scope, State};

/// Boxed per-isolate IndexedDB host state kept in `state::Caches`.
pub(crate) struct IdbState {
    pub(crate) sink: Option<Box<dyn dom_api::IndexedDbSink>>,
    pub(crate) scopes: HashMap<u64, Persistent<ExecutionContext>>,
    next_scope_id: u64,
    /// The renderer's count of requests, once installed; its own from 1
    /// until then (an engine no renderer runs).
    pub(crate) ids: Option<dom_api::IndexedDbIds>,
    next_id: u64,
}

impl Default for IdbState {
    fn default() -> Self {
        Self {
            sink: None,
            scopes: HashMap::new(),
            next_scope_id: 1,
            ids: None,
            next_id: 1,
        }
    }
}

impl IdbState {
    pub(crate) fn register_scope<'gc>(
        &mut self,
        cx: &dom::Cx<'_, 'gc>,
        context: Gc<'gc, ExecutionContext>,
    ) -> u64 {
        let existing = cx.idb_scope_id(context);
        if existing != 0 {
            return existing;
        }
        let id = self.next_scope_id;
        self.next_scope_id = id.saturating_add(1);
        cx.set_idb_scope_id(context, id);
        self.scopes.insert(id, Persistent::new(cx.gc, context));
        id
    }

    pub(crate) fn next_id(&mut self) -> u64 {
        if let Some(ids) = &self.ids {
            return ids();
        }
        let id = self.next_id;
        self.next_id = id.saturating_add(1);
        id
    }

    pub(crate) fn send(&self, request: OutboundIdbRequest) {
        if let Some(sink) = &self.sink {
            sink.send(request);
        }
    }
}

/// Deactivates any newly created IndexedDB transactions on every execution
/// context registered in `state` after a microtask checkpoint finishes.
pub(crate) fn deactivate_all(state: &mut State) {
    if state.caches.indexed_db.scopes.is_empty() {
        return;
    }
    let worker_token = state
        .caches
        .worker_global_host
        .as_deref()
        .and_then(dom_api::WorkerGlobalHost::worker_token);
    let contexts: Vec<Persistent<ExecutionContext>> =
        state.caches.indexed_db.scopes.values().cloned().collect();
    let mut outbound = Vec::new();
    state.dom.mutate(|cx| {
        for context in &contexts {
            dom_api::deactivate_indexed_db_context(
                cx,
                context.get(cx.gc),
                worker_token,
                &mut outbound,
            );
        }
    });
    for request in outbound {
        let outbound = OutboundIdbRequest::Ready(request);
        if let Some(worker_host) = state.caches.worker_global_host.as_deref() {
            worker_host.send_indexed_db(outbound);
        } else {
            state.caches.indexed_db.send(outbound);
        }
    }
}

/// Converts a JS value to raw UTF-16 code units via `ToString` without
/// replacing unpaired surrogates.
pub(crate) fn read_utf16_string(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<Vec<u16>> {
    let string = value.to_string(scope)?;
    let len = string.length();
    let mut buf = vec![0_u16; len];
    if len > 0 {
        string.write_v2(scope, 0, &mut buf, v8::WriteFlags::empty());
    }
    Some(buf)
}

/// Allocates a V8 string directly from raw UTF-16 code units.
pub(crate) fn new_utf16_string<'s>(
    scope: &v8::PinScope<'s, '_>,
    units: &[u16],
) -> Option<v8::Local<'s, v8::String>> {
    v8::String::new_from_two_byte(scope, units, v8::NewStringType::Normal)
}

/// Reads WebIDL `(DOMString or sequence<DOMString>)` preserving lone surrogates.
pub(crate) fn read_store_names(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<Vec<Vec<u16>>> {
    if let Ok(obj) = v8::Local::<v8::Object>::try_from(value) {
        let iter_sym = v8::Symbol::get_iterator(scope);
        let method = obj.get(scope, iter_sym.into())?;
        if !method.is_null_or_undefined() {
            let Ok(func) = v8::Local::<v8::Function>::try_from(method) else {
                crate::throw_type_error(scope, "The storeNames iterator property is not callable.");
                return None;
            };
            let iter_val = func.call(scope, obj.into(), &[])?;
            let Ok(iterator) = v8::Local::<v8::Object>::try_from(iter_val) else {
                crate::throw_type_error(scope, "The storeNames iterator did not return an object.");
                return None;
            };
            let next_key = v8::String::new(scope, "next")?;
            let next_val = iterator.get(scope, next_key.into())?;
            let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_val) else {
                crate::throw_type_error(scope, "The storeNames iterator 'next' is not callable.");
                return None;
            };
            let done_key = v8::String::new(scope, "done")?;
            let value_key = v8::String::new(scope, "value")?;
            let mut names = Vec::new();
            loop {
                v8::tc_scope!(let tc, scope);
                let Some(step_val) = next_fn.call(tc, iterator.into(), &[]) else {
                    if tc.has_terminated() {
                        bindings::stop_again(tc);
                    } else {
                        tc.rethrow();
                    }
                    return None;
                };
                let Ok(step) = v8::Local::<v8::Object>::try_from(step_val) else {
                    crate::throw_type_error(tc, "Iterator result is not an object.");
                    return None;
                };
                let done = step.get(tc, done_key.into())?.boolean_value(tc);
                if done {
                    return Some(names);
                }
                let item = step.get(tc, value_key.into())?;
                names.push(read_utf16_string(tc, item)?);
            }
        }
    }
    Some(vec![read_utf16_string(scope, value)?])
}

/// Reads an optional `(DOMString or sequence<DOMString>)?` dictionary member
/// for `IDBObjectStoreParameters.keyPath` preserving raw UTF-16 code units.
pub(crate) fn read_idb_key_path(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<Option<IdbKeyPath>> {
    if value.is_null() {
        return Some(None);
    }
    if let Ok(obj) = v8::Local::<v8::Object>::try_from(value) {
        let iter_sym = v8::Symbol::get_iterator(scope);
        let method = obj.get(scope, iter_sym.into())?;
        if !method.is_null_or_undefined() {
            let names = read_store_names(scope, value)?;
            return Some(Some(IdbKeyPath::Sequence(
                names.into_iter().map(IdbString).collect(),
            )));
        }
    }
    Some(Some(IdbKeyPath::Single(IdbString(read_utf16_string(
        scope, value,
    )?))))
}

/// Reads a required `(DOMString or sequence<DOMString>)` argument for
/// `IDBObjectStore.createIndex`, converting `null` to `"null"` per WebIDL.
pub(crate) fn read_required_idb_key_path(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<IdbKeyPath> {
    if let Ok(obj) = v8::Local::<v8::Object>::try_from(value) {
        let iter_sym = v8::Symbol::get_iterator(scope);
        let method = obj.get(scope, iter_sym.into())?;
        if !method.is_null_or_undefined() {
            let names = read_store_names(scope, value)?;
            return Some(IdbKeyPath::Sequence(
                names.into_iter().map(IdbString).collect(),
            ));
        }
    }
    Some(IdbKeyPath::Single(IdbString(read_utf16_string(
        scope, value,
    )?)))
}

/// Reads an optional IndexedDB key argument (`undefined` yields `Some(None)`).
pub(crate) fn read_opt_idb_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<Option<Result<EncodedIdbKey, ()>>> {
    if value.is_undefined() {
        return Some(None);
    }
    js_value_to_idb_key(scope, value).map(Some)
}

/// Reads an optional `[EnforceRange] unsigned long` count for `getAll` /
/// `getAllKeys` (`undefined` yields `Some(None)`).
pub(crate) fn read_enforce_range_u32(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<Option<u32>> {
    if value.is_undefined() {
        return Some(None);
    }
    let number = value.to_number(scope)?.value();
    if !number.is_finite() {
        crate::throw_type_error(scope, "Value is outside the 'unsigned long' value range.");
        return None;
    }
    let truncated = number.trunc();
    let normalized = if truncated == 0.0 { 0.0 } else { truncated };
    if normalized < 0.0 || normalized > f64::from(u32::MAX) {
        crate::throw_type_error(scope, "Value is outside the 'unsigned long' value range.");
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "normalized is finite, integral, and within [0.0, u32::MAX]"
    )]
    Some(Some(normalized as u32))
}

/// Converts a JS query parameter to a wire [`WireKeyRange`]. When `optional` is
/// `true`, `null` and `undefined` yield an unbounded range.
pub(crate) fn read_query_arg<'s>(
    scope: &mut Scope<'_, 's, '_>,
    value: v8::Local<'s, v8::Value>,
    optional: bool,
) -> Option<Result<WireKeyRange, ()>> {
    if value.is_null_or_undefined() {
        return Some(if optional {
            Ok(WireKeyRange::unbounded())
        } else {
            Err(())
        });
    }
    if bindings::is_wrapper::<IdbKeyRange>(scope.scope(), value)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(value)
    {
        let (state, mut no_gc) = scope.state();
        let data = state.dom.read(|cx| {
            let range = no_gc.unwrap::<IdbKeyRange>(cx.gc, obj)?;
            cx.with_idb_key_range(range, Clone::clone)
        });
        let Some(data) = data else {
            return Some(Err(()));
        };
        let lower = match data.lower {
            Some(bytes) => match EncodedIdbKey::from_validated_bytes(bytes) {
                Ok(key) => Some(key),
                Err(_) => return Some(Err(())),
            },
            None => None,
        };
        let upper = match data.upper {
            Some(bytes) => match EncodedIdbKey::from_validated_bytes(bytes) {
                Ok(key) => Some(key),
                Err(_) => return Some(Err(())),
            },
            None => None,
        };
        let range = WireKeyRange {
            lower,
            upper,
            lower_open: data.lower_open,
            upper_open: data.upper_open,
        };
        return Some(range.validate().map(|()| range).map_err(|_| ()));
    }
    match js_value_to_idb_key(scope.scope(), value)? {
        Ok(key) => Some(Ok(WireKeyRange::only(key))),
        Err(()) => Some(Err(())),
    }
}

const LENGTH_UTF16: [u16; 6] = [
    b'l' as u16,
    b'e' as u16,
    b'n' as u16,
    b'g' as u16,
    b't' as u16,
    b'h' as u16,
];
const SIZE_UTF16: [u16; 4] = [b's' as u16, b'i' as u16, b'z' as u16, b'e' as u16];
const TYPE_UTF16: [u16; 4] = [b't' as u16, b'y' as u16, b'p' as u16, b'e' as u16];
const NAME_UTF16: [u16; 4] = [b'n' as u16, b'a' as u16, b'm' as u16, b'e' as u16];
const LAST_MODIFIED_UTF16: [u16; 12] = [
    b'l' as u16,
    b'a' as u16,
    b's' as u16,
    b't' as u16,
    b'M' as u16,
    b'o' as u16,
    b'd' as u16,
    b'i' as u16,
    b'f' as u16,
    b'i' as u16,
    b'e' as u16,
    b'd' as u16,
];

enum KeyExtract {
    Found(EncodedIdbKey),
    Missing,
    Invalid,
}

/// Replaces every backing with `BlobBacking::Broken` while keeping `size`,
/// `type`, and optional `FileInfo` intact so short-lived clones materialized
/// solely for key-path evaluation or index backfill never pin browser blob
/// capability grants until V8 GC collects them.
fn metadata_only_blob(blob: &dom::BlobData) -> dom::BlobData {
    let stub = dom::BlobData::broken(blob.size(), blob.type_().to_owned());
    match blob.file() {
        Some(info) => stub.with_file(info.clone()),
        None => stub,
    }
}

fn metadata_only_stored(stored: &dom::StoredSerializedValue) -> dom::StoredSerializedValue {
    dom::StoredSerializedValue {
        bytes: stored.bytes.clone(),
        blobs: stored.blobs.iter().map(metadata_only_blob).collect(),
    }
}

/// Evaluates a single IndexedDB key path string on a freshly deserialized clone
/// (W3C IndexedDB 3.0 §4.7). Returns `None` if V8 threw, `Some(None)` on
/// evaluation failure (missing own property, primitive receiver, or
/// `undefined`), and `Some(Some(value))` otherwise.
fn evaluate_single_key_path<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    root: v8::Local<'s, v8::Value>,
    path: &IdbString,
) -> Option<Option<v8::Local<'s, v8::Value>>> {
    if path.is_empty() {
        return Some(Some(root));
    }
    let mut cur = root;
    for seg in path.as_units().split(|&unit| unit == u16::from(b'.')) {
        if seg == LENGTH_UTF16 {
            if cur.is_string() {
                let s = v8::Local::<v8::String>::try_from(cur).ok()?;
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "V8 string length fits well within IEEE 754 f64 exact integers"
                )]
                let len = s.length() as f64;
                cur = v8::Number::new(scope, len).into();
                continue;
            }
            if cur.is_array() {
                let arr = v8::Local::<v8::Array>::try_from(cur).ok()?;
                cur = v8::Number::new(scope, f64::from(arr.length())).into();
                continue;
            }
        }
        if !cur.is_object() {
            return Some(None);
        }
        let Ok(obj) = v8::Local::<v8::Object>::try_from(cur) else {
            return Some(None);
        };
        if (seg == SIZE_UTF16
            || seg == TYPE_UTF16
            || seg == NAME_UTF16
            || seg == LAST_MODIFIED_UTF16)
            && bindings::is_wrapper::<dom::Blob>(scope, obj.into())
        {
            let meta = crate::state::scope(scope).and_then(|mut dom_scope| {
                let (state, mut no_gc) = dom_scope.state();
                state.dom.read(|cx| {
                    let blob = no_gc.unwrap::<dom::Blob>(cx.gc, obj)?;
                    let data = cx.blob_data(blob);
                    let file = data
                        .file()
                        .map(|info| (info.name.clone(), info.last_modified));
                    Some((data.size(), data.type_().to_owned(), file))
                })
            });
            if let Some((size, content_type, file)) = meta {
                if seg == SIZE_UTF16 {
                    #[expect(
                        clippy::cast_precision_loss,
                        reason = "WebIDL unsigned long long Blob.size converts via IEEE 754 Number"
                    )]
                    let num = size as f64;
                    cur = v8::Number::new(scope, num).into();
                    continue;
                }
                if seg == TYPE_UTF16 {
                    cur = v8::String::new(scope, &content_type)?.into();
                    continue;
                }
                if let Some((name, last_modified)) = file {
                    if seg == NAME_UTF16 {
                        cur = v8::String::new(scope, &name)?.into();
                        continue;
                    }
                    if seg == LAST_MODIFIED_UTF16 {
                        #[expect(
                            clippy::cast_precision_loss,
                            reason = "WebIDL long long File.lastModified converts via IEEE 754 Number"
                        )]
                        let num = last_modified as f64;
                        cur = v8::Number::new(scope, num).into();
                        continue;
                    }
                }
            }
        }
        let key_str = new_utf16_string(scope, seg)?;
        if !obj.has_own_property(scope, key_str.into())? {
            return Some(None);
        }
        let next = obj.get(scope, key_str.into())?;
        if next.is_undefined() {
            return Some(None);
        }
        cur = next;
    }
    Some(Some(cur))
}

fn extract_key_from_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    clone: v8::Local<'s, v8::Value>,
    key_path: &IdbKeyPath,
) -> Option<KeyExtract> {
    match key_path {
        IdbKeyPath::Single(path) => match evaluate_single_key_path(scope, clone, path)? {
            None => Some(KeyExtract::Missing),
            Some(val) => match js_value_to_idb_key(scope, val)? {
                Ok(key) => Some(KeyExtract::Found(key)),
                Err(()) => Some(KeyExtract::Invalid),
            },
        },
        IdbKeyPath::Sequence(paths) => {
            let mut items = Vec::with_capacity(paths.len());
            for path in paths {
                let Some(val) = evaluate_single_key_path(scope, clone, path)? else {
                    return Some(KeyExtract::Missing);
                };
                let Ok(encoded) = js_value_to_idb_key(scope, val)? else {
                    return Some(KeyExtract::Invalid);
                };
                let Ok(decoded) = encoded.decode() else {
                    return Some(KeyExtract::Invalid);
                };
                items.push(decoded);
            }
            match IdbKey::Array(items).encode() {
                Ok(encoded) => Some(KeyExtract::Found(encoded)),
                Err(_) => Some(KeyExtract::Invalid),
            }
        }
    }
}

/// Checks whether a generated numeric key could be injected along `path` into
/// `clone` (W3C IndexedDB 3.0 §4.7).
fn can_inject_key_into_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    clone: v8::Local<'s, v8::Value>,
    path: &IdbString,
) -> Option<bool> {
    if path.is_empty() {
        return Some(false);
    }
    let segments: Vec<&[u16]> = path
        .as_units()
        .split(|&unit| unit == u16::from(b'.'))
        .collect();
    let prefix_len = segments.len().saturating_sub(1);
    let mut cur = clone;
    for seg in segments.iter().take(prefix_len) {
        if !cur.is_object() {
            return Some(false);
        }
        let Ok(obj) = v8::Local::<v8::Object>::try_from(cur) else {
            return Some(false);
        };
        let key_str = new_utf16_string(scope, seg)?;
        if !obj.has_own_property(scope, key_str.into())? {
            return Some(true);
        }
        cur = obj.get(scope, key_str.into())?;
    }
    Some(cur.is_object())
}

/// Injects `key_val` into a freshly deserialized record along `path` when the
/// serialized snapshot did not already hold a valid inline key (W3C IndexedDB
/// 3.0 §4.7).
fn inject_key_if_missing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Value>,
    key_val: v8::Local<'s, v8::Value>,
    path: &IdbString,
) {
    if path.is_empty() || matches!(evaluate_single_key_path(scope, target, path), Some(Some(_))) {
        return;
    }
    let segments: Vec<&[u16]> = path
        .as_units()
        .split(|&unit| unit == u16::from(b'.'))
        .collect();
    let Some((&last, prefix)) = segments.split_last() else {
        return;
    };
    let mut cur = target;
    for &seg in prefix {
        let Ok(obj) = v8::Local::<v8::Object>::try_from(cur) else {
            return;
        };
        let Some(key_str) = new_utf16_string(scope, seg) else {
            return;
        };
        let has_own = obj.has_own_property(scope, key_str.into()).unwrap_or(false);
        cur = if has_own {
            let Some(next) = obj.get(scope, key_str.into()) else {
                return;
            };
            next
        } else {
            let fresh = v8::Object::new(scope);
            obj.create_data_property(scope, key_str.into(), fresh.into());
            fresh.into()
        };
    }
    if let Ok(obj) = v8::Local::<v8::Object>::try_from(cur)
        && let Some(last_str) = new_utf16_string(scope, last)
    {
        obj.create_data_property(scope, last_str.into(), key_val);
    }
}

type IndexDescriptor = (i64, Vec<u8>, bool);

fn single_key_path_from_blob(blob: Option<&[u8]>) -> Option<IdbString> {
    match IdbKeyPath::decode_blob(blob?).ok()? {
        IdbKeyPath::Single(path) => Some(path),
        IdbKeyPath::Sequence(_) => None,
    }
}

fn live_indexes_for_store<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    tx: Gc<'gc, EventTargetImpl>,
    store_id: i64,
) -> Vec<IndexDescriptor> {
    let Some(db) = cx.idb_target_db(tx) else {
        return Vec::new();
    };
    cx.with_idb_state(db, |state| {
        let IdbTargetState::Database { stores, .. } = state else {
            return Vec::new();
        };
        stores
            .iter()
            .find(|s| s.id == store_id)
            .map(|s| {
                s.indexes
                    .iter()
                    .map(|idx| (idx.id, idx.key_path_blob.clone(), idx.multi_entry))
                    .collect()
            })
            .unwrap_or_default()
    })
    .unwrap_or_default()
}

/// Evaluates `key_path` on a deserialized record `clone` according to W3C
/// IndexedDB 3.0 §4.7 / §5.1, silently skipping missing or invalid index keys.
/// When `generated_store_path` matches a missing segment, emits
/// [`IdbWireIndexKey::GeneratedPrimaryKey`]. Returns `None` if V8 threw and
/// `Some(Err(()))` if a compound key exceeds [`MAX_IPC_PAYLOAD_BYTES`].
fn extract_wire_index_keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    clone: v8::Local<'s, v8::Value>,
    key_path: &IdbKeyPath,
    multi_entry: bool,
    generated_store_path: Option<&IdbString>,
) -> Option<Result<Vec<IdbWireIndexKey>, ()>> {
    match key_path {
        IdbKeyPath::Single(path) => match evaluate_single_key_path(scope, clone, path)? {
            None => {
                if generated_store_path.is_some_and(|sp| sp == path) {
                    Some(Ok(vec![IdbWireIndexKey::GeneratedPrimaryKey]))
                } else {
                    Some(Ok(Vec::new()))
                }
            }
            Some(val) if multi_entry && val.is_array() => {
                let Ok(arr) = v8::Local::<v8::Array>::try_from(val) else {
                    return Some(Ok(Vec::new()));
                };
                let len = arr.length();
                let mut seen: HashSet<Vec<u8>> = HashSet::new();
                let mut out = Vec::new();
                for i in 0..len {
                    let key_name = v8::String::new(scope, &i.to_string())?;
                    if !arr.has_own_property(scope, key_name.into())? {
                        continue;
                    }
                    let elem = arr.get_index(scope, i)?;
                    if let Ok(encoded) = js_value_to_idb_key(scope, elem)?
                        && seen.insert(encoded.as_bytes().to_vec())
                    {
                        out.push(IdbWireIndexKey::Exact(encoded));
                    }
                }
                Some(Ok(out))
            }
            Some(val) => match js_value_to_idb_key(scope, val)? {
                Ok(encoded) => Some(Ok(vec![IdbWireIndexKey::Exact(encoded)])),
                Err(()) => Some(Ok(Vec::new())),
            },
        },
        IdbKeyPath::Sequence(paths) => {
            let mut has_placeholder = false;
            let mut parts = Vec::with_capacity(paths.len());
            for path in paths {
                match evaluate_single_key_path(scope, clone, path)? {
                    None if generated_store_path.is_some_and(|sp| sp == path) => {
                        has_placeholder = true;
                        parts.push(IdbWireIndexKey::GeneratedPrimaryKey);
                    }
                    None => return Some(Ok(Vec::new())),
                    Some(val) => match js_value_to_idb_key(scope, val)? {
                        Ok(encoded) => parts.push(IdbWireIndexKey::Exact(encoded)),
                        Err(()) => return Some(Ok(Vec::new())),
                    },
                }
            }
            let expr = IdbWireIndexKey::Array(parts);
            if has_placeholder {
                Some(Ok(vec![expr]))
            } else {
                match expr.resolve(None, MAX_IPC_PAYLOAD_BYTES) {
                    Ok(encoded) => Some(Ok(vec![IdbWireIndexKey::Exact(encoded)])),
                    Err(IdbWireError::PayloadTooLarge) => Some(Err(())),
                    Err(_) => Some(Ok(Vec::new())),
                }
            }
        }
    }
}

/// Validates `IDBObjectStore.put(value, key)` / `add(value, key)` preconditions
/// in W3C step order before running `StructuredSerializeForStorage(value)` and,
/// when the store uses inline keys or has indexes, deserializing the snapshot
/// once without re-invoking input getters.
pub(crate) fn prepare_put_input<'s>(
    scope: &mut Scope<'_, 's, '_>,
    this_obj: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
    key_val: v8::Local<'s, v8::Value>,
) -> Option<Result<IdbPreparedPut, IdbPutFailure>> {
    let meta = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let store = no_gc.unwrap::<IdbObjectStore>(cx.gc, this_obj)?;
            let (store_id, deleted, key_path_blob, auto_increment) =
                cx.with_idb_object_store(store, |st| {
                    (
                        st.store_id,
                        st.deleted,
                        st.key_path_blob.clone(),
                        st.auto_increment,
                    )
                })?;
            let tx = cx.idb_object_store_transaction(store)?;
            let (lifecycle, mode) = cx.with_idb_state(tx, |st| match st {
                IdbTargetState::Transaction {
                    lifecycle, mode, ..
                } => (*lifecycle, *mode),
                _ => (IdbTxLifecycle::Finished, IdbTxMode::ReadOnly),
            })?;
            Some((
                store_id,
                deleted,
                lifecycle,
                mode,
                key_path_blob,
                auto_increment,
            ))
        })
    };
    let Some((store_id, deleted, lifecycle, mode, key_path_blob, auto_increment)) = meta else {
        return Some(Err(IdbPutFailure::Deleted));
    };
    if deleted {
        return Some(Err(IdbPutFailure::Deleted));
    }
    if lifecycle != IdbTxLifecycle::Active {
        return Some(Err(IdbPutFailure::Inactive));
    }
    if mode == IdbTxMode::ReadOnly {
        return Some(Err(IdbPutFailure::ReadOnly));
    }
    let key_path = key_path_blob
        .as_deref()
        .and_then(|blob| IdbKeyPath::decode_blob(blob).ok());
    let has_explicit_key = !key_val.is_undefined();
    if key_path.is_some() && has_explicit_key {
        return Some(Err(IdbPutFailure::Data(
            "The object store uses in-line keys and the key parameter was provided.",
        )));
    }
    if key_path.is_none() && !auto_increment && !has_explicit_key {
        return Some(Err(IdbPutFailure::Data(
            "The object store uses out-of-line keys and has no key generator and the key parameter was not provided.",
        )));
    }
    let mut effective_key = if has_explicit_key {
        match js_value_to_idb_key(scope.scope(), key_val)? {
            Ok(encoded) => Some(encoded),
            Err(()) => {
                return Some(Err(IdbPutFailure::Data(
                    "The parameter is not a valid key.",
                )));
            }
        }
    } else {
        None
    };
    let stored = crate::serialize::serialize_for_storage(scope.scope(), value)?;
    let mut total_bytes = stored.bytes.len();
    if total_bytes > MAX_IPC_PAYLOAD_BYTES {
        return Some(Err(IdbPutFailure::PayloadTooLarge));
    }
    if stored.blobs.len() > protocol::blob::MAX_BLOB_ITEMS {
        return Some(Err(IdbPutFailure::PayloadTooLarge));
    }
    for blob in &stored.blobs {
        if matches!(blob.backing(), dom::BlobBacking::InMemory { .. }) {
            let Ok(blob_len) = usize::try_from(blob.size()) else {
                return Some(Err(IdbPutFailure::PayloadTooLarge));
            };
            let Some(next) = total_bytes.checked_add(blob_len) else {
                return Some(Err(IdbPutFailure::PayloadTooLarge));
            };
            if next > MAX_IPC_PAYLOAD_BYTES {
                return Some(Err(IdbPutFailure::PayloadTooLarge));
            }
            total_bytes = next;
        }
    }
    // Read live indexes after serialization in case a getter during
    // `StructuredSerializeForStorage` mutated upgrade schema.
    let indexes = {
        let (state, mut no_gc) = scope.state();
        state
            .dom
            .read(|cx| {
                let store = no_gc.unwrap::<IdbObjectStore>(cx.gc, this_obj)?;
                let tx = cx.idb_object_store_transaction(store)?;
                Some(live_indexes_for_store(cx, tx, store_id))
            })
            .unwrap_or_default()
    };
    let mut index_keys = Vec::new();
    let v8_scope = scope.scope();
    if key_path.is_some() || !indexes.is_empty() {
        let clone = crate::serialize::deserialize_stored(v8_scope, metadata_only_stored(&stored))?;
        if let Some(ref kp) = key_path {
            match extract_key_from_value(v8_scope, clone, kp)? {
                KeyExtract::Found(encoded) => effective_key = Some(encoded),
                KeyExtract::Invalid => {
                    return Some(Err(IdbPutFailure::Data(
                        "Evaluating the object store's key path yielded a value that is not a valid key.",
                    )));
                }
                KeyExtract::Missing => {
                    let injectable = auto_increment
                        && matches!(kp, IdbKeyPath::Single(path) if can_inject_key_into_value(v8_scope, clone, path) == Some(true));
                    if !injectable {
                        return Some(Err(IdbPutFailure::Data(
                            "Evaluating the object store's key path did not yield a value.",
                        )));
                    }
                    effective_key = None;
                }
            }
        }
        let generated_store_path = if effective_key.is_none() {
            match key_path.as_ref() {
                Some(IdbKeyPath::Single(path)) => Some(path),
                _ => None,
            }
        } else {
            None
        };
        for (index_id, kp_blob, multi_entry) in indexes {
            let Ok(idx_kp) = IdbKeyPath::decode_blob(&kp_blob) else {
                continue;
            };
            let Ok(keys) = extract_wire_index_keys(
                v8_scope,
                clone,
                &idx_kp,
                multi_entry,
                generated_store_path,
            )?
            else {
                return Some(Err(IdbPutFailure::PayloadTooLarge));
            };
            if !keys.is_empty() {
                let Some(next) = total_bytes.checked_add(1) else {
                    return Some(Err(IdbPutFailure::PayloadTooLarge));
                };
                if next > MAX_IPC_PAYLOAD_BYTES {
                    return Some(Err(IdbPutFailure::PayloadTooLarge));
                }
                total_bytes = next;
                for key in &keys {
                    if let Err(IdbWireError::PayloadTooLarge) =
                        key.validate_within_budget(&mut total_bytes, MAX_IPC_PAYLOAD_BYTES)
                    {
                        return Some(Err(IdbPutFailure::PayloadTooLarge));
                    }
                }
                index_keys.push(IdbWireIndexKeys { index_id, keys });
            }
        }
    }
    if let Some(ref k) = effective_key {
        let Some(next) = total_bytes.checked_add(k.as_bytes().len()) else {
            return Some(Err(IdbPutFailure::PayloadTooLarge));
        };
        if next > MAX_IPC_PAYLOAD_BYTES {
            return Some(Err(IdbPutFailure::PayloadTooLarge));
        }
        total_bytes = next;
    }
    let _ = total_bytes;
    Some(Ok(IdbPreparedPut {
        key: effective_key,
        value: BigBuffer::from(stored.bytes),
        blobs: stored.blobs,
        index_keys,
    }))
}

/// Validates `IDBCursor.update(value)` preconditions in W3C step order before
/// serializing `value`, enforcing inline primary-key equality, and extracting
/// resolved index keys.
pub(crate) fn prepare_cursor_update_input<'s>(
    scope: &mut Scope<'_, 's, '_>,
    this_obj: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) -> Option<Result<IdbPreparedCursorUpdate, IdbPutFailure>> {
    let meta = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let cursor = no_gc.unwrap::<IdbCursor>(cx.gc, this_obj)?;
            let tx = cx.idb_cursor_transaction(cursor)?;
            let (lifecycle, mode) = cx.with_idb_state(tx, |st| match st {
                IdbTargetState::Transaction {
                    lifecycle, mode, ..
                } => (*lifecycle, *mode),
                _ => (IdbTxLifecycle::Finished, IdbTxMode::ReadOnly),
            })?;
            let store_deleted = cx
                .idb_cursor_source_store(cursor)
                .and_then(|store| cx.with_idb_object_store(store, |st| st.deleted))
                .unwrap_or(true);
            let index_deleted = cx
                .idb_cursor_source_index(cursor)
                .and_then(|index| cx.with_idb_index(index, |st| st.deleted))
                .unwrap_or(false);
            let (store_id, got_value, key_only, primary_key_bytes, store_key_path_blob) = cx
                .with_idb_cursor(cursor, |st| {
                    (
                        st.store_id,
                        st.got_value,
                        st.key_only,
                        st.primary_key_bytes.clone(),
                        st.store_key_path_blob.clone(),
                    )
                })?;
            Some((
                lifecycle,
                mode,
                store_deleted || index_deleted,
                got_value,
                key_only,
                store_id,
                primary_key_bytes,
                store_key_path_blob,
            ))
        })
    };
    let Some((
        lifecycle,
        mode,
        deleted,
        got_value,
        key_only,
        store_id,
        primary_key_bytes,
        store_key_path_blob,
    )) = meta
    else {
        return Some(Err(IdbPutFailure::Deleted));
    };
    if lifecycle != IdbTxLifecycle::Active {
        return Some(Err(IdbPutFailure::Inactive));
    }
    if mode == IdbTxMode::ReadOnly {
        return Some(Err(IdbPutFailure::ReadOnly));
    }
    if deleted {
        return Some(Err(IdbPutFailure::Deleted));
    }
    if !got_value {
        return Some(Err(IdbPutFailure::InvalidState(
            "The cursor is being iterated or has iterated past its end.",
        )));
    }
    if key_only {
        return Some(Err(IdbPutFailure::InvalidState(
            "The cursor is a key cursor.",
        )));
    }
    let stored = crate::serialize::serialize_for_storage(scope.scope(), value)?;
    let mut total_bytes = stored.bytes.len();
    if total_bytes > MAX_IPC_PAYLOAD_BYTES {
        return Some(Err(IdbPutFailure::PayloadTooLarge));
    }
    if stored.blobs.len() > protocol::blob::MAX_BLOB_ITEMS {
        return Some(Err(IdbPutFailure::PayloadTooLarge));
    }
    for blob in &stored.blobs {
        if matches!(blob.backing(), dom::BlobBacking::InMemory { .. }) {
            let Ok(blob_len) = usize::try_from(blob.size()) else {
                return Some(Err(IdbPutFailure::PayloadTooLarge));
            };
            let Some(next) = total_bytes.checked_add(blob_len) else {
                return Some(Err(IdbPutFailure::PayloadTooLarge));
            };
            if next > MAX_IPC_PAYLOAD_BYTES {
                return Some(Err(IdbPutFailure::PayloadTooLarge));
            }
            total_bytes = next;
        }
    }
    let indexes = {
        let (state, mut no_gc) = scope.state();
        state
            .dom
            .read(|cx| {
                let cursor = no_gc.unwrap::<IdbCursor>(cx.gc, this_obj)?;
                let tx = cx.idb_cursor_transaction(cursor)?;
                Some(live_indexes_for_store(cx, tx, store_id))
            })
            .unwrap_or_default()
    };
    let store_key_path = store_key_path_blob
        .as_deref()
        .and_then(|blob| IdbKeyPath::decode_blob(blob).ok());
    let mut index_keys = Vec::new();
    let v8_scope = scope.scope();
    if store_key_path.is_some() || !indexes.is_empty() {
        let clone = crate::serialize::deserialize_stored(v8_scope, metadata_only_stored(&stored))?;
        if let Some(ref kp) = store_key_path {
            match extract_key_from_value(v8_scope, clone, kp)? {
                KeyExtract::Found(encoded)
                    if encoded.as_bytes() == primary_key_bytes.as_slice() => {}
                KeyExtract::Found(_) => {
                    return Some(Err(IdbPutFailure::Data(
                        "The effective object store of this cursor uses in-line keys and evaluating the key path of the value parameter results in a different value than the cursor's effective key.",
                    )));
                }
                KeyExtract::Missing | KeyExtract::Invalid => {
                    return Some(Err(IdbPutFailure::Data(
                        "Evaluating the object store's key path did not yield a valid key.",
                    )));
                }
            }
        }
        for (index_id, kp_blob, multi_entry) in indexes {
            let Ok(idx_kp) = IdbKeyPath::decode_blob(&kp_blob) else {
                continue;
            };
            let Ok(raw_keys) =
                extract_wire_index_keys(v8_scope, clone, &idx_kp, multi_entry, None)?
            else {
                return Some(Err(IdbPutFailure::PayloadTooLarge));
            };
            let mut resolved = Vec::with_capacity(raw_keys.len());
            for expr in &raw_keys {
                if let IdbWireIndexKey::Exact(enc) = expr {
                    let Some(next) = total_bytes.checked_add(enc.as_bytes().len().max(1)) else {
                        return Some(Err(IdbPutFailure::PayloadTooLarge));
                    };
                    if next > MAX_IPC_PAYLOAD_BYTES {
                        return Some(Err(IdbPutFailure::PayloadTooLarge));
                    }
                    total_bytes = next;
                    resolved.push(enc.clone());
                }
            }
            if !resolved.is_empty() {
                let Some(next) = total_bytes.checked_add(1) else {
                    return Some(Err(IdbPutFailure::PayloadTooLarge));
                };
                if next > MAX_IPC_PAYLOAD_BYTES {
                    return Some(Err(IdbPutFailure::PayloadTooLarge));
                }
                total_bytes = next;
                index_keys.push(IdbWireResolvedIndexKeys {
                    index_id,
                    keys: resolved,
                });
            }
        }
    }
    Some(Ok(IdbPreparedCursorUpdate {
        value: BigBuffer::from(stored.bytes),
        blobs: stored.blobs,
        index_keys,
    }))
}

/// Deserializes scanned records (injecting generated inline primary keys when
/// applicable) and extracts deduplicated index keys for async index backfill.
pub(crate) fn extract_index_backfill(
    scope: &mut Scope<'_, '_, '_>,
    input: IdbBackfillInput,
) -> Vec<IdbWireIndexBackfillEntry> {
    let Ok(index_key_path) = IdbKeyPath::decode_blob(&input.index_key_path_blob) else {
        return Vec::new();
    };
    let inject_path = input
        .store_auto_increment
        .then(|| single_key_path_from_blob(input.store_key_path_blob.as_deref()))
        .flatten();
    let v8_scope = scope.scope();
    let mut out = Vec::new();
    for record in input.records {
        let inject_key = inject_path.as_ref().map(|_| record.key.as_bytes());
        let val = deserialize_record_value(
            v8_scope,
            metadata_only_stored(&record.value),
            inject_key,
            inject_path.as_ref(),
        );
        // Drop any live browser blob handles deterministically before advancing
        // to the next scanned record instead of holding the entire batch.
        drop(record.value);
        let Some(Ok(raw_keys)) =
            extract_wire_index_keys(v8_scope, val, &index_key_path, input.multi_entry, None)
        else {
            continue;
        };
        let keys: Vec<EncodedIdbKey> = raw_keys
            .iter()
            .filter_map(|expr| match expr {
                IdbWireIndexKey::Exact(enc) => Some(enc.clone()),
                IdbWireIndexKey::GeneratedPrimaryKey | IdbWireIndexKey::Array(_) => None,
            })
            .collect();
        if !keys.is_empty() {
            out.push(IdbWireIndexBackfillEntry {
                primary_key: record.key,
                keys,
            });
        }
    }
    out
}

/// Materializes and caches `IDBObjectStore.keyPath` or `IDBIndex.keyPath`
/// (preserving JS `Array` identity across repeated reads of a sequence key
/// path).
pub(crate) fn key_path_value<'s>(
    scope: &mut Scope<'_, 's, '_>,
    owner: &IdbKeyPathOwner,
) -> v8::Local<'s, v8::Value> {
    let cached = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| match owner {
            IdbKeyPathOwner::Store(store) => {
                let s = store.get(cx.gc);
                let (edge, computed) = cx.idb_object_store_key_path_cache(s);
                if computed {
                    Ok(no_gc.strong_value(edge))
                } else {
                    Err(cx
                        .with_idb_object_store(s, |st| st.key_path_blob.clone())
                        .flatten())
                }
            }
            IdbKeyPathOwner::Index(index) => {
                let idx = index.get(cx.gc);
                let (edge, computed) = cx.idb_index_key_path_cache(idx);
                if computed {
                    Ok(no_gc.strong_value(edge))
                } else {
                    Err(cx.with_idb_index(idx, |st| st.key_path_blob.clone()))
                }
            }
        })
    };
    let blob = match cached {
        Ok(Some(val)) => return val,
        Ok(None) | Err(None) => return v8::null(scope.scope()).into(),
        Err(Some(blob)) => blob,
    };
    let v8_scope = scope.scope();
    let val: v8::Local<'s, v8::Value> = match IdbKeyPath::decode_blob(&blob) {
        Ok(IdbKeyPath::Single(path)) => new_utf16_string(v8_scope, path.as_units())
            .map_or_else(|| v8::null(v8_scope).into(), Into::into),
        Ok(IdbKeyPath::Sequence(paths)) => {
            let len = i32::try_from(paths.len()).unwrap_or(i32::MAX);
            let array = v8::Array::new(v8_scope, len);
            for (idx, path) in paths.iter().enumerate() {
                if let (Ok(js_idx), Some(s)) = (
                    u32::try_from(idx),
                    new_utf16_string(v8_scope, path.as_units()),
                ) {
                    array.set_index(v8_scope, js_idx, s.into());
                }
            }
            array.into()
        }
        Err(_) => v8::null(v8_scope).into(),
    };
    let (state, mut no_gc) = scope.state();
    state.dom.read(|cx| match owner {
        IdbKeyPathOwner::Store(store) => {
            let s = store.get(cx.gc);
            let (edge, _) = cx.idb_object_store_key_path_cache(s);
            no_gc.set_strong_value(edge, val);
            cx.mark_idb_object_store_key_path_cached(s);
        }
        IdbKeyPathOwner::Index(index) => {
            let idx = index.get(cx.gc);
            let (edge, _) = cx.idb_index_key_path_cache(idx);
            no_gc.set_strong_value(edge, val);
            cx.mark_idb_index_key_path_cached(idx);
        }
    });
    val
}

/// Wraps an `IDBObjectStore`, `IDBIndex`, or `IDBCursor` returned by
/// `IDBRequest.source` or `IDBCursor.source`.
pub(crate) fn source_object_value<'s>(
    scope: &mut Scope<'_, 's, '_>,
    source: &IdbSourceObject,
) -> v8::Local<'s, v8::Value> {
    let obj = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let object_ref = match source {
                IdbSourceObject::Store(store) => ObjectRef::IdbObjectStore(store.get(cx.gc)),
                IdbSourceObject::Index(index) => ObjectRef::IdbIndex(index.get(cx.gc)),
                IdbSourceObject::Cursor(cursor) => ObjectRef::IdbCursor(cursor.get(cx.gc)),
            };
            crate::listeners::have(&mut no_gc, cx, object_ref)
        })
    };
    crate::listeners::wrap(scope, obj).into()
}

/// Materializes and caches `IDBCursor.key`, `IDBCursor.primaryKey`, or
/// `IDBCursorWithValue.value` (applying read-time primary key injection for
/// `autoIncrement` inline-key stores).
pub(crate) fn cursor_field_value<'s>(
    scope: &mut Scope<'_, 's, '_>,
    cursor: &Persistent<IdbCursor>,
    field: IdbCursorField,
) -> v8::Local<'s, v8::Value> {
    enum RawField<'s> {
        Cached(v8::Local<'s, v8::Value>),
        Key(Vec<u8>),
        Value {
            value: dom::StoredSerializedValue,
            primary_key: Vec<u8>,
            auto_increment: bool,
            store_key_path_blob: Option<Vec<u8>>,
        },
        Undefined,
    }

    let raw = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let c = cursor.get(cx.gc);
            let (edge, computed) = match field {
                IdbCursorField::Key => cx.idb_cursor_key_cache(c),
                IdbCursorField::PrimaryKey => cx.idb_cursor_primary_key_cache(c),
                IdbCursorField::Value => cx.idb_cursor_value_cache(c),
            };
            if computed {
                return no_gc
                    .strong_value(edge)
                    .map_or(RawField::Undefined, RawField::Cached);
            }
            cx.with_idb_cursor(c, |st| match field {
                IdbCursorField::Key => RawField::Key(st.key_bytes.clone()),
                IdbCursorField::PrimaryKey => RawField::Key(st.primary_key_bytes.clone()),
                IdbCursorField::Value => match st.value.clone() {
                    Some(value) => RawField::Value {
                        value,
                        primary_key: st.primary_key_bytes.clone(),
                        auto_increment: st.store_auto_increment,
                        store_key_path_blob: st.store_key_path_blob.clone(),
                    },
                    None => RawField::Undefined,
                },
            })
            .unwrap_or(RawField::Undefined)
        })
    };
    let val: v8::Local<'s, v8::Value> = match raw {
        RawField::Cached(val) => return val,
        RawField::Undefined => return v8::undefined(scope.scope()).into(),
        RawField::Key(bytes) => {
            let v8_scope = scope.scope();
            decode_key(&bytes)
                .ok()
                .and_then(|key| idb_key_to_js_value(v8_scope, &key))
                .unwrap_or_else(|| v8::undefined(v8_scope).into())
        }
        RawField::Value {
            value,
            primary_key,
            auto_increment,
            store_key_path_blob,
        } => {
            let inject_path = auto_increment
                .then(|| single_key_path_from_blob(store_key_path_blob.as_deref()))
                .flatten();
            let inject_key = inject_path.as_ref().map(|_| primary_key.as_slice());
            deserialize_record_value(scope.scope(), value, inject_key, inject_path.as_ref())
        }
    };
    let (state, mut no_gc) = scope.state();
    state.dom.read(|cx| {
        let c = cursor.get(cx.gc);
        let (edge, _) = match field {
            IdbCursorField::Key => cx.idb_cursor_key_cache(c),
            IdbCursorField::PrimaryKey => cx.idb_cursor_primary_key_cache(c),
            IdbCursorField::Value => cx.idb_cursor_value_cache(c),
        };
        no_gc.set_strong_value(edge, val);
        match field {
            IdbCursorField::Key => cx.mark_idb_cursor_key_cached(c),
            IdbCursorField::PrimaryKey => cx.mark_idb_cursor_primary_key_cached(c),
            IdbCursorField::Value => cx.mark_idb_cursor_value_cached(c),
        }
    });
    val
}

/// Reads an optional `[EnforceRange] unsigned long long` bounded to
/// [`MAX_DB_VERSION`] (`2^53 - 1`) for `IDBFactory.open(name, version)`.
pub(crate) fn read_enforce_range_u64(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<Option<u64>> {
    if value.is_undefined() {
        return Some(None);
    }
    let number = value.to_number(scope)?.value();
    if !number.is_finite() {
        crate::throw_type_error(
            scope,
            "Value is outside the 'unsigned long long' value range.",
        );
        return None;
    }
    let truncated = number.trunc();
    let normalized = if truncated == 0.0 { 0.0 } else { truncated };
    #[expect(
        clippy::cast_precision_loss,
        reason = "MAX_DB_VERSION is 2^53 - 1, exact in IEEE 754 f64"
    )]
    let max_f64 = MAX_DB_VERSION as f64;
    if normalized < 0.0 || normalized > max_f64 {
        crate::throw_type_error(
            scope,
            "Value is outside the 'unsigned long long' value range.",
        );
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "normalized is finite, integral, and within [0.0, 2^53 - 1]"
    )]
    Some(Some(normalized as u64))
}

/// Converts a JS value to a canonical encoded IndexedDB key iteratively (W3C
/// IndexedDB 3.0 §5.1). Returns `None` if JS threw an exception, `Some(Err(()))`
/// if the value is not a valid key (`DataError`), and `Some(Ok(key))` otherwise.
pub(crate) fn js_value_to_idb_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    root: v8::Local<'s, v8::Value>,
) -> Option<Result<EncodedIdbKey, ()>> {
    struct ArrayFrame<'s> {
        array: v8::Local<'s, v8::Array>,
        len: u32,
        next_index: u32,
        items: Vec<IdbKey>,
    }

    let mut frames: Vec<ArrayFrame<'s>> = Vec::new();
    let mut current: Option<v8::Local<'s, v8::Value>> = Some(root);

    let root_key = loop {
        let value = if let Some(value) = current.take() {
            value
        } else {
            let Some(frame) = frames.last_mut() else {
                return Some(Err(()));
            };
            if frame.next_index == frame.len {
                let finished = frames.pop()?;
                let key = IdbKey::Array(finished.items);
                if let Some(parent) = frames.last_mut() {
                    parent.items.push(key);
                    continue;
                }
                break key;
            }
            let index = frame.next_index;
            frame.next_index = index.saturating_add(1);
            let array = frame.array;
            let key_name = v8::String::new(scope, &index.to_string())?;
            let has_own = array.has_own_property(scope, key_name.into())?;
            if !has_own {
                return Some(Err(()));
            }
            v8::tc_scope!(let tc, scope);
            let Some(elem) = array.get_index(tc, index) else {
                if tc.has_terminated() {
                    bindings::stop_again(tc);
                } else {
                    tc.rethrow();
                }
                return None;
            };
            elem
        };

        if value.is_array() {
            if frames.len() >= MAX_KEY_DEPTH {
                return Some(Err(()));
            }
            let Ok(array) = v8::Local::<v8::Array>::try_from(value) else {
                return Some(Err(()));
            };
            if frames
                .iter()
                .any(|frame| frame.array.same_value(array.into()))
            {
                return Some(Err(()));
            }
            let len = array.length();
            frames.push(ArrayFrame {
                array,
                len,
                next_index: 0,
                items: Vec::new(),
            });
            continue;
        }

        let scalar = if value.is_number() {
            let num = value.number_value(scope)?;
            match IdbKey::number(num) {
                Ok(key) => key,
                Err(_) => return Some(Err(())),
            }
        } else if value.is_date() {
            let Ok(date) = v8::Local::<v8::Date>::try_from(value) else {
                return Some(Err(()));
            };
            match IdbKey::date(date.value_of()) {
                Ok(key) => key,
                Err(_) => return Some(Err(())),
            }
        } else if value.is_string() {
            IdbKey::String(IdbString(read_utf16_string(scope, value)?))
        } else if value.is_array_buffer() {
            let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(value) else {
                return Some(Err(()));
            };
            if bindings::classify_array_buffer(ab).detached {
                return Some(Err(()));
            }
            let store = ab.get_backing_store();
            let Some(bytes) = bindings::copy_backing_store_bytes(&store, 0, ab.byte_length())
            else {
                return Some(Err(()));
            };
            IdbKey::Binary(bytes)
        } else if value.is_shared_array_buffer() {
            let Ok(sab) = v8::Local::<v8::SharedArrayBuffer>::try_from(value) else {
                return Some(Err(()));
            };
            let store = sab.get_backing_store();
            let Some(bytes) = bindings::copy_backing_store_bytes(&store, 0, sab.byte_length())
            else {
                return Some(Err(()));
            };
            IdbKey::Binary(bytes)
        } else if value.is_array_buffer_view() {
            let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(value) else {
                return Some(Err(()));
            };
            let kind = bindings::classify_view(scope, &view);
            if kind.detached {
                return Some(Err(()));
            }
            let len = view.byte_length();
            let bytes = if kind.shared {
                let Some(buf) = view.buffer(scope) else {
                    return Some(Err(()));
                };
                let store = buf.get_backing_store();
                let Some(bytes) =
                    bindings::copy_backing_store_bytes(&store, view.byte_offset(), len)
                else {
                    return Some(Err(()));
                };
                bytes
            } else {
                let mut buf = vec![0_u8; len];
                if len > 0 {
                    view.copy_contents(&mut buf);
                }
                buf
            };
            IdbKey::Binary(bytes)
        } else {
            return Some(Err(()));
        };

        if let Some(parent) = frames.last_mut() {
            parent.items.push(scalar);
        } else {
            break scalar;
        }
    };

    Some(root_key.encode().map_err(|_| ()))
}

/// Converts a decoded [`IdbKey`] back to a freshly allocated JS value
/// iteratively (W3C IndexedDB 3.0 §5.2).
pub(crate) fn idb_key_to_js_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    root: &IdbKey,
) -> Option<v8::Local<'s, v8::Value>> {
    struct Frame<'a, 's> {
        items: &'a [IdbKey],
        next_index: usize,
        array: v8::Local<'s, v8::Array>,
    }

    let mut frames: Vec<Frame<'_, 's>> = Vec::new();
    let mut current: Option<&IdbKey> = Some(root);

    loop {
        let key = if let Some(key) = current.take() {
            key
        } else {
            let frame = frames.last_mut()?;
            if frame.next_index == frame.items.len() {
                let finished = frames.pop()?;
                let val: v8::Local<'s, v8::Value> = finished.array.into();
                if let Some(parent) = frames.last_mut() {
                    let idx = u32::try_from(parent.next_index.saturating_sub(1)).ok()?;
                    parent.array.set_index(scope, idx, val);
                    continue;
                }
                return Some(val);
            }
            let item = frame.items.get(frame.next_index)?;
            frame.next_index = frame.next_index.saturating_add(1);
            item
        };

        if let IdbKey::Array(items) = key {
            let len = i32::try_from(items.len()).ok()?;
            let array = v8::Array::new(scope, len);
            frames.push(Frame {
                items: items.as_slice(),
                next_index: 0,
                array,
            });
            continue;
        }

        let val: v8::Local<'s, v8::Value> = match key {
            IdbKey::Number(n) => v8::Number::new(scope, *n).into(),
            IdbKey::Date(ms) => v8::Date::new(scope, *ms)?.into(),
            IdbKey::String(s) => new_utf16_string(scope, s.as_units())?.into(),
            IdbKey::Binary(bytes) => {
                let store =
                    v8::ArrayBuffer::new_backing_store_from_vec(bytes.clone()).make_shared();
                v8::ArrayBuffer::with_backing_store(scope, &store).into()
            }
            IdbKey::Array(_) => return None,
        };

        if let Some(parent) = frames.last_mut() {
            let idx = u32::try_from(parent.next_index.saturating_sub(1)).ok()?;
            parent.array.set_index(scope, idx, val);
        } else {
            return Some(val);
        }
    }
}

/// Materializes and caches `IDBKeyRange.lower` (`is_upper = false`) or
/// `upper` (`is_upper = true`).
pub(crate) fn key_range_bound_value<'s>(
    scope: &mut Scope<'_, 's, '_>,
    range: &Persistent<IdbKeyRange>,
    is_upper: bool,
) -> v8::Local<'s, v8::Value> {
    let cached = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let r = range.get(cx.gc);
            let (edge, computed) = if is_upper {
                cx.idb_key_range_upper_cache(r)
            } else {
                cx.idb_key_range_lower_cache(r)
            };
            if computed {
                Ok(no_gc.strong_value(edge))
            } else {
                Err(cx
                    .with_idb_key_range(r, |data| {
                        if is_upper {
                            data.upper.clone()
                        } else {
                            data.lower.clone()
                        }
                    })
                    .flatten())
            }
        })
    };
    let raw = match cached {
        Ok(Some(val)) => return val,
        Ok(None) | Err(None) => return v8::undefined(scope.scope()).into(),
        Err(Some(bytes)) => bytes,
    };
    let val = decode_key(&raw)
        .ok()
        .and_then(|key| idb_key_to_js_value(scope.scope(), &key))
        .unwrap_or_else(|| v8::undefined(scope.scope()).into());
    let (state, mut no_gc) = scope.state();
    state.dom.read(|cx| {
        let r = range.get(cx.gc);
        let (edge, _) = if is_upper {
            cx.idb_key_range_upper_cache(r)
        } else {
            cx.idb_key_range_lower_cache(r)
        };
        no_gc.set_strong_value(edge, val);
        if is_upper {
            cx.mark_idb_key_range_upper_cached(r);
        } else {
            cx.mark_idb_key_range_lower_cached(r);
        }
    });
    val
}

/// Materializes and caches the settled `IDBRequest.result` value (applying
/// read-time primary key injection for `autoIncrement` inline-key stores).
pub(crate) fn request_result_value<'s>(
    scope: &mut Scope<'_, 's, '_>,
    request: &Persistent<EventTargetImpl>,
) -> v8::Local<'s, v8::Value> {
    enum ResultSlot<'s> {
        Cached(v8::Local<'s, v8::Value>),
        Undefined,
        Null,
        Object(dom::ObjectRoot),
        Kind(IdbRequestResultKind),
    }

    let slot = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let req = request.get(cx.gc);
            if let Some((edge, true)) = cx.idb_result_cache(req) {
                return no_gc
                    .strong_value(edge)
                    .map_or(ResultSlot::Undefined, ResultSlot::Cached);
            }
            let kind = cx.with_idb_state(req, |st| match st {
                IdbTargetState::Request { result_kind, .. } => match result_kind {
                    IdbRequestResultKind::Undefined => IdbRequestResultKind::Undefined,
                    IdbRequestResultKind::Null => IdbRequestResultKind::Null,
                    IdbRequestResultKind::Database => IdbRequestResultKind::Database,
                    IdbRequestResultKind::Cursor => IdbRequestResultKind::Cursor,
                    IdbRequestResultKind::Edge => IdbRequestResultKind::Edge,
                    other => std::mem::replace(other, IdbRequestResultKind::Edge),
                },
                _ => IdbRequestResultKind::Undefined,
            });
            match kind {
                Some(IdbRequestResultKind::Database) => cx
                    .idb_target_db(req)
                    .map(|db| ResultSlot::Object(cx.root_object(ObjectRef::EventTarget(db))))
                    .unwrap_or(ResultSlot::Undefined),
                Some(IdbRequestResultKind::Cursor) => cx
                    .idb_request_cursor(req)
                    .map(|cursor| ResultSlot::Object(cx.root_object(ObjectRef::IdbCursor(cursor))))
                    .unwrap_or(ResultSlot::Null),
                Some(IdbRequestResultKind::Null) => ResultSlot::Null,
                Some(IdbRequestResultKind::Edge) => cx
                    .idb_result_edge(req)
                    .and_then(|edge| no_gc.strong_value(edge))
                    .map_or(ResultSlot::Undefined, ResultSlot::Cached),
                Some(IdbRequestResultKind::Undefined) | None => ResultSlot::Undefined,
                Some(other) => ResultSlot::Kind(other),
            }
        })
    };
    let val: v8::Local<'s, v8::Value> =
        match slot {
            ResultSlot::Cached(val) => return val,
            ResultSlot::Undefined => return v8::undefined(scope.scope()).into(),
            ResultSlot::Null => return v8::null(scope.scope()).into(),
            ResultSlot::Object(root) => {
                let obj = {
                    let (state, mut no_gc) = scope.state();
                    state
                        .dom
                        .read(|cx| crate::listeners::have(&mut no_gc, cx, root.get(cx.gc)))
                };
                return crate::listeners::wrap(scope, obj).into();
            }
            ResultSlot::Kind(kind) => {
                let v8_scope = scope.scope();
                match kind {
                    IdbRequestResultKind::Key(raw)
                    | IdbRequestResultKind::OptionalKey(Some(raw)) => decode_key(&raw)
                        .ok()
                        .and_then(|key| idb_key_to_js_value(v8_scope, &key))
                        .unwrap_or_else(|| v8::undefined(v8_scope).into()),
                    IdbRequestResultKind::Null => v8::null(v8_scope).into(),
                    IdbRequestResultKind::OptionalKey(None)
                    | IdbRequestResultKind::Undefined
                    | IdbRequestResultKind::Database
                    | IdbRequestResultKind::Cursor
                    | IdbRequestResultKind::Edge => v8::undefined(v8_scope).into(),
                    IdbRequestResultKind::Value {
                        value,
                        inject_key,
                        inject_key_path_blob,
                    } => deserialize_record_value(
                        v8_scope,
                        value,
                        inject_key.as_deref(),
                        inject_key_path_blob
                            .as_deref()
                            .and_then(|b| match IdbKeyPath::decode_blob(b) {
                                Ok(IdbKeyPath::Single(path)) => Some(path),
                                _ => None,
                            })
                            .as_ref(),
                    ),
                    IdbRequestResultKind::Values {
                        entries,
                        inject_key_path_blob,
                    } => {
                        let single_path = inject_key_path_blob.as_deref().and_then(|b| {
                            match IdbKeyPath::decode_blob(b) {
                                Ok(IdbKeyPath::Single(path)) => Some(path),
                                _ => None,
                            }
                        });
                        let len = i32::try_from(entries.len()).unwrap_or(i32::MAX);
                        let array = v8::Array::new(v8_scope, len);
                        for (idx, (value, key_bytes)) in entries.into_iter().enumerate() {
                            if let Ok(js_idx) = u32::try_from(idx) {
                                let item = deserialize_record_value(
                                    v8_scope,
                                    value,
                                    key_bytes.as_deref(),
                                    single_path.as_ref(),
                                );
                                array.set_index(v8_scope, js_idx, item);
                            }
                        }
                        array.into()
                    }
                    IdbRequestResultKind::Keys(keys) => {
                        let len = i32::try_from(keys.len()).unwrap_or(i32::MAX);
                        let array = v8::Array::new(v8_scope, len);
                        for (idx, raw) in keys.into_iter().enumerate() {
                            if let Ok(js_idx) = u32::try_from(idx)
                                && let Ok(key) = decode_key(&raw)
                                && let Some(item) = idb_key_to_js_value(v8_scope, &key)
                            {
                                array.set_index(v8_scope, js_idx, item);
                            }
                        }
                        array.into()
                    }
                    IdbRequestResultKind::Count(count) => {
                        #[expect(
                            clippy::cast_precision_loss,
                            reason = "WebIDL unsigned long long count converts via IEEE 754 Number"
                        )]
                        let num = count as f64;
                        v8::Number::new(v8_scope, num).into()
                    }
                }
            }
        };
    let (state, mut no_gc) = scope.state();
    state.dom.read(|cx| {
        let req = request.get(cx.gc);
        if let Some(edge) = cx.idb_result_edge(req) {
            no_gc.set_strong_value(edge, val);
            cx.set_idb_result_cached(req, true);
        }
    });
    val
}

fn deserialize_record_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: dom::StoredSerializedValue,
    inject_key: Option<&[u8]>,
    inject_path: Option<&IdbString>,
) -> v8::Local<'s, v8::Value> {
    let Some(val) = crate::serialize::deserialize_stored(scope, value) else {
        return v8::undefined(scope).into();
    };
    if let (Some(raw_key), Some(path)) = (inject_key, inject_path)
        && let Ok(key) = decode_key(raw_key)
        && let Some(key_val) = idb_key_to_js_value(scope, &key)
    {
        inject_key_if_missing(scope, val, key_val, path);
    }
    val
}

/// Materializes and caches a `DOMException` on an `IDBRequest` or
/// `IDBTransaction` so repeated reads yield the exact same JS wrapper.
pub(crate) fn cached_dom_error_value<'s>(
    scope: &mut Scope<'_, 's, '_>,
    target: &Persistent<EventTargetImpl>,
    name: &str,
    message: &str,
) -> v8::Local<'s, v8::Value> {
    let existing = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let (edge, cached) = cx.idb_error_cache(target.get(cx.gc))?;
            if cached {
                no_gc.strong_value(edge)
            } else {
                None
            }
        })
    };
    if let Some(val) = existing {
        return val;
    }
    let Some(exc) = crate::exception::new_dom_exception(scope, name, message) else {
        return v8::null(scope.scope()).into();
    };
    let (state, mut no_gc) = scope.state();
    state.dom.read(|cx| {
        let t = target.get(cx.gc);
        if let Some((edge, _)) = cx.idb_error_cache(t) {
            no_gc.set_strong_value(edge, exc.into());
            cx.set_idb_error_cached(t, true);
        }
    });
    exc.into()
}

/// Resolves or rejects a pending `IDBFactory.databases()` promise.
pub(crate) fn resolve_databases_promise(
    scope: &mut Scope<'_, '_, '_>,
    promise_id: u64,
    result: Result<Vec<IdbDatabaseInfo>, IdbWireError>,
) {
    let Some(resolver) = scope.state_mut().0.when_defined.remove(&promise_id) else {
        return;
    };
    match result {
        Ok(list) => {
            let v8_scope = scope.scope();
            let len = i32::try_from(list.len()).unwrap_or(i32::MAX);
            let array = v8::Array::new(v8_scope, len);
            let Some(name_key) = v8::String::new(v8_scope, "name") else {
                return;
            };
            let Some(version_key) = v8::String::new(v8_scope, "version") else {
                return;
            };
            for (idx, info) in list.into_iter().enumerate() {
                let Ok(js_idx) = u32::try_from(idx) else {
                    break;
                };
                let entry = v8::Object::new(v8_scope);
                let Some(name_val) = new_utf16_string(v8_scope, info.name.as_units()) else {
                    return;
                };
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "committed IndexedDB versions fit within MAX_DB_VERSION (2^53 - 1)"
                )]
                let version_val = v8::Number::new(v8_scope, info.version as f64);
                entry.set(v8_scope, name_key.into(), name_val.into());
                entry.set(v8_scope, version_key.into(), version_val.into());
                array.set_index(v8_scope, js_idx, entry.into());
            }
            let resolver = v8::Local::new(v8_scope, resolver);
            resolver.resolve(v8_scope, array.into());
        }
        Err(error) => {
            let Some(exc) =
                crate::exception::new_dom_exception(scope, error.dom_name(), error.dom_message())
            else {
                return;
            };
            let v8_scope = scope.scope();
            let resolver = v8::Local::new(v8_scope, resolver);
            resolver.reject(v8_scope, exc.into());
        }
    }
}
