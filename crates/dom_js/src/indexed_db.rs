//! V8-side helpers for IndexedDB: raw UTF-16 `DOMString` conversion preserving
//! unpaired surrogates, iterative JS <-> `IdbKey` conversion (W3C IndexedDB 3.0
//! §5.1–§5.2), `IDBKeyRange`/`IDBRequest`/`DOMException` cached getter
//! materialization, `IDBFactory.databases()` promise resolution, and
//! end-of-microtask-checkpoint transaction deactivation.

use std::collections::HashMap;

use dom::{
    EventTargetImpl, ExecutionContext, IdbKeyRange, IdbRequestResultKind, IdbTargetState, ObjectRef,
};
use elise::{Gc, Persistent};
use protocol::indexed_db::{
    EncodedIdbKey, IdbDatabaseInfo, IdbHostRequest, IdbKey, IdbString, IdbWireError,
    MAX_DB_VERSION, MAX_KEY_DEPTH, decode_key,
};

use crate::state::{Scope, State};

/// Boxed per-isolate IndexedDB host state kept in `state::Caches`.
pub(crate) struct IdbState {
    pub(crate) sink: Option<Box<dyn dom_api::IndexedDbSink>>,
    pub(crate) scopes: HashMap<u64, Persistent<ExecutionContext>>,
    next_scope_id: u64,
    next_id: u64,
}

impl Default for IdbState {
    fn default() -> Self {
        Self {
            sink: None,
            scopes: HashMap::new(),
            next_scope_id: 1,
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
        let id = self.next_id;
        self.next_id = id.saturating_add(1);
        id
    }

    pub(crate) fn send(&self, request: IdbHostRequest) {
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
        if let Some(worker_host) = state.caches.worker_global_host.as_deref() {
            worker_host.send_indexed_db(request);
        } else {
            state.caches.indexed_db.send(request);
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

/// Materializes the settled `IDBRequest.result` value.
pub(crate) fn request_result_value<'s>(
    scope: &mut Scope<'_, 's, '_>,
    request: &Persistent<EventTargetImpl>,
) -> v8::Local<'s, v8::Value> {
    enum ResultSlot<'s> {
        Undefined,
        Edge(v8::Local<'s, v8::Value>),
        Database(dom::ObjectRoot),
    }

    let slot = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let req = request.get(cx.gc);
            let kind = cx.with_idb_state(req, |st| match st {
                IdbTargetState::Request { result_kind, .. } => *result_kind,
                _ => IdbRequestResultKind::Undefined,
            });
            match kind {
                Some(IdbRequestResultKind::Database) => cx
                    .idb_target_db(req)
                    .map(|db| ResultSlot::Database(cx.root_object(ObjectRef::EventTarget(db))))
                    .unwrap_or(ResultSlot::Undefined),
                Some(IdbRequestResultKind::Edge) => cx
                    .idb_result_edge(req)
                    .and_then(|edge| no_gc.strong_value(edge))
                    .map_or(ResultSlot::Undefined, ResultSlot::Edge),
                _ => ResultSlot::Undefined,
            }
        })
    };
    match slot {
        ResultSlot::Undefined => v8::undefined(scope.scope()).into(),
        ResultSlot::Edge(val) => val,
        ResultSlot::Database(root) => {
            let obj = {
                let (state, mut no_gc) = scope.state();
                state
                    .dom
                    .read(|cx| crate::listeners::have(&mut no_gc, cx, root.get(cx.gc)))
            };
            crate::listeners::wrap(scope, obj).into()
        }
    }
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
