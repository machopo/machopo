//! Engine-independent WebIDL algorithms for W3C IndexedDB 3.0 core interfaces
//! (Blink's `third_party/blink/renderer/modules/indexeddb/`) and `DOMStringList`.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use dom::names::{self, event as event_type};
use dom::{
    DomStringList, Event, EventFlags, EventTargetImpl, ExecutionContext, IdbFactory, IdbIndexMeta,
    IdbKeyRange, IdbKeyRangeData, IdbReadyState, IdbRequestResultKind, IdbStoreMeta, IdbTargetKind,
    IdbTargetState, IdbTxDurability, IdbTxLifecycle, IdbTxMode, NodeRoot, TargetRef, TargetRoot,
    Window, WorkerGlobalScope,
};
use elise::{Gc, Persistent};
use protocol::indexed_db::{
    EncodedIdbKey, IdbClientEvent, IdbDatabaseMetadata, IdbHostRequest, IdbIndexMetadata,
    IdbKeyRange as WireKeyRange, IdbObjectStoreMetadata, IdbSource, IdbString, IdbTransactionMode,
    IdbWireError,
};

use crate::event_target;
use crate::exception::{DomException, ExceptionName};
use crate::interfaces::{IDBTransactionOptions, IDBVersionChangeEventInit};
use crate::typed::{DomStr, OpFront, ScriptHost};
use crate::{ApiCx, ApiError};

/// Process-level outbound IndexedDB sender registered on a main-thread
/// [`crate::ScriptEngine`].
pub trait IndexedDbSink {
    fn send(&self, request: IdbHostRequest);
}

/// Cached `DOMException` fields returned by `IDBRequest.error` and
/// `IDBTransaction.error` so repeated reads yield the identical JS object.
pub struct IdbDomErrorValue {
    pub target: Persistent<EventTargetImpl>,
    pub name: String,
    pub message: String,
}

fn dom_error(name: ExceptionName, message: impl Into<String>) -> ApiError {
    ApiError::Dom(DomException {
        name,
        message: message.into(),
    })
}

fn to_webidl_u64(value: f64) -> u64 {
    if !value.is_finite() || value == 0.0 {
        return 0;
    }
    let truncated = value.trunc();
    // WebIDL `[Clamp]` is not specified on `IDBVersionChangeEventInit`, so apply
    // modulo 2^64 semantics via IEEE-754 remainder.
    let modulus = 18_446_744_073_709_551_616.0_f64;
    let wrapped = truncated.rem_euclid(modulus);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "wrapped is finite and strictly inside [0.0, 2^64)"
    )]
    {
        wrapped as u64
    }
}

fn u64_to_js_number(value: u64) -> f64 {
    #[expect(
        clippy::cast_precision_loss,
        reason = "IndexedDB versions are bounded by MAX_DB_VERSION (2^53 - 1) except synthetic IDBVersionChangeEventInit values matching WebIDL unsigned long long in JS"
    )]
    {
        value as f64
    }
}

fn context_has_tuple_origin<'gc>(cx: &ApiCx<'_, 'gc>, context: Gc<'gc, ExecutionContext>) -> bool {
    matches!(cx.context_origin(context), Some(url::Origin::Tuple(..)))
}

fn resolve_source_in_op<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
) -> Option<(IdbSource, u64, u64)> {
    if let Some(worker_host) = op.worker_global_host()
        && let Some(token) = worker_host.worker_token()
    {
        let mut scope_id = cx.idb_scope_id(context);
        if scope_id == 0 {
            scope_id = op.register_idb_scope(cx, context);
        }
        return Some((IdbSource::Worker(token), scope_id, 0));
    }
    let loader = cx.context_loader_id(context)?;
    let mut scope_id = cx.idb_scope_id(context);
    if scope_id == 0 {
        scope_id = op.register_idb_scope(cx, context);
    }
    Some((IdbSource::Document { loader, scope_id }, scope_id, loader))
}

fn source_for_context<'gc>(
    worker_token: Option<protocol::WorkerToken>,
    cx: &dom::Cx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
    scope_id: u64,
    loader: u64,
) -> Option<IdbSource> {
    if cx.context_is_worker(context) {
        return worker_token.map(IdbSource::Worker);
    }
    if loader == 0 || scope_id == 0 {
        return None;
    }
    Some(IdbSource::Document { loader, scope_id })
}

fn source_from_op_ids<O: OpFront>(op: &mut O, scope_id: u64, loader: u64) -> Option<IdbSource> {
    if let Some(worker_host) = op.worker_global_host()
        && let Some(token) = worker_host.worker_token()
    {
        return Some(IdbSource::Worker(token));
    }
    if loader == 0 || scope_id == 0 {
        return None;
    }
    Some(IdbSource::Document { loader, scope_id })
}

fn send_from_op<O: OpFront>(op: &mut O, request: IdbHostRequest) {
    if let Some(worker_host) = op.worker_global_host() {
        worker_host.send_indexed_db(request);
    } else {
        op.send_indexed_db(request);
    }
}

fn mirror_store_meta(store: IdbObjectStoreMetadata) -> IdbStoreMeta {
    IdbStoreMeta {
        id: store.id,
        name: store.name.0,
        key_path_blob: store.key_path.and_then(|kp| kp.encode_blob().ok()),
        auto_increment: store.auto_increment,
        indexes: store.indexes.into_iter().map(mirror_index_meta).collect(),
    }
}

fn mirror_index_meta(index: IdbIndexMetadata) -> IdbIndexMeta {
    IdbIndexMeta {
        id: index.id,
        name: index.name.0,
        key_path_blob: index.key_path.encode_blob().unwrap_or_default(),
        unique: index.unique,
        multi_entry: index.multi_entry,
    }
}

fn range_from_dom(data: &IdbKeyRangeData) -> Result<WireKeyRange, ApiError> {
    let lower = data
        .lower
        .as_ref()
        .map(|bytes| EncodedIdbKey::from_validated_bytes(bytes.clone()))
        .transpose()
        .map_err(|_| dom_error(ExceptionName::Data, "Invalid key range lower bound."))?;
    let upper = data
        .upper
        .as_ref()
        .map(|bytes| EncodedIdbKey::from_validated_bytes(bytes.clone()))
        .transpose()
        .map_err(|_| dom_error(ExceptionName::Data, "Invalid key range upper bound."))?;
    Ok(WireKeyRange {
        lower,
        upper,
        lower_open: data.lower_open,
        upper_open: data.upper_open,
    })
}

fn store_range<'gc>(cx: &ApiCx<'_, 'gc>, range: WireKeyRange) -> Gc<'gc, IdbKeyRange> {
    cx.create_idb_key_range(IdbKeyRangeData {
        lower: range.lower.map(|k| k.as_bytes().to_vec()),
        upper: range.upper.map(|k| k.as_bytes().to_vec()),
        lower_open: range.lower_open,
        upper_open: range.upper_open,
    })
}

// --- Global accessors ---

pub(crate) fn window_indexed_db<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
) -> Result<Gc<'gc, IdbFactory>, ApiError> {
    let context = cx.window_context(this);
    Ok(cx.execution_context_indexed_db(context))
}

pub(crate) fn worker_indexed_db<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, WorkerGlobalScope>,
) -> Result<Gc<'gc, IdbFactory>, ApiError> {
    let context = cx.worker_global_context(this);
    Ok(cx.execution_context_indexed_db(context))
}

// --- DOMStringList ---

pub(crate) fn string_list_length<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomStringList>,
) -> Result<u32, ApiError> {
    Ok(cx.dom_string_list_len(this))
}

pub(crate) fn string_list_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomStringList>,
    index: u32,
) -> Result<Option<Vec<u16>>, ApiError> {
    Ok(cx.dom_string_list_item(this, index))
}

pub(crate) fn string_list_contains<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, DomStringList>,
    string: &[u16],
) -> Result<bool, ApiError> {
    Ok(cx.dom_string_list_contains(this, string))
}

// --- IDBVersionChangeEvent ---

pub(crate) fn construct_version_change_event<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    event_type_str: &str,
    init: &IDBVersionChangeEventInit,
) -> Result<Gc<'gc, Event>, ApiError> {
    let event = cx.create_event(
        names::intern(event_type_str),
        EventFlags {
            bubbles: init.bubbles,
            cancelable: init.cancelable,
            composed: init.composed,
            trusted: false,
        },
        op.current_context(cx),
    );
    let old_version = to_webidl_u64(init.oldVersion);
    let new_version = init.newVersion.and_then(|v| v.0).map(to_webidl_u64);
    cx.set_idb_version_change_event_data(event, old_version, new_version);
    Ok(event)
}

pub(crate) fn version_change_old_version<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<f64, ApiError> {
    let old = cx.idb_version_change_event_data(this).map_or(0, |(o, _)| o);
    Ok(u64_to_js_number(old))
}

pub(crate) fn version_change_new_version<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<Option<f64>, ApiError> {
    let new = cx
        .idb_version_change_event_data(this)
        .and_then(|(_, n)| n)
        .map(u64_to_js_number);
    Ok(new)
}

// --- IDBKeyRange ---

pub(crate) fn key_range_only<'gc>(
    cx: &ApiCx<'_, 'gc>,
    value: Result<&EncodedIdbKey, ()>,
) -> Result<Gc<'gc, IdbKeyRange>, ApiError> {
    let key = value.cloned().map_err(|()| {
        dom_error(
            ExceptionName::Data,
            "Failed to execute 'only' on 'IDBKeyRange': The parameter is not a valid key.",
        )
    })?;
    Ok(store_range(cx, WireKeyRange::only(key)))
}

pub(crate) fn key_range_lower_bound<'gc>(
    cx: &ApiCx<'_, 'gc>,
    lower: Result<&EncodedIdbKey, ()>,
    open: bool,
) -> Result<Gc<'gc, IdbKeyRange>, ApiError> {
    let key = lower.cloned().map_err(|()| {
        dom_error(
            ExceptionName::Data,
            "Failed to execute 'lowerBound' on 'IDBKeyRange': The parameter is not a valid key.",
        )
    })?;
    Ok(store_range(cx, WireKeyRange::lower_bound(key, open)))
}

pub(crate) fn key_range_upper_bound<'gc>(
    cx: &ApiCx<'_, 'gc>,
    upper: Result<&EncodedIdbKey, ()>,
    open: bool,
) -> Result<Gc<'gc, IdbKeyRange>, ApiError> {
    let key = upper.cloned().map_err(|()| {
        dom_error(
            ExceptionName::Data,
            "Failed to execute 'upperBound' on 'IDBKeyRange': The parameter is not a valid key.",
        )
    })?;
    Ok(store_range(cx, WireKeyRange::upper_bound(key, open)))
}

pub(crate) fn key_range_bound<'gc>(
    cx: &ApiCx<'_, 'gc>,
    lower: Result<&EncodedIdbKey, ()>,
    upper: Result<&EncodedIdbKey, ()>,
    lower_open: bool,
    upper_open: bool,
) -> Result<Gc<'gc, IdbKeyRange>, ApiError> {
    let lower = lower.cloned().map_err(|()| {
        dom_error(
            ExceptionName::Data,
            "Failed to execute 'bound' on 'IDBKeyRange': The lower key is not a valid key.",
        )
    })?;
    let upper = upper.cloned().map_err(|()| {
        dom_error(
            ExceptionName::Data,
            "Failed to execute 'bound' on 'IDBKeyRange': The upper key is not a valid key.",
        )
    })?;
    let range = WireKeyRange::bound(lower, upper, lower_open, upper_open).ok_or_else(|| {
        dom_error(
            ExceptionName::Data,
            "Failed to execute 'bound' on 'IDBKeyRange': The lower key is greater than the upper key.",
        )
    })?;
    Ok(store_range(cx, range))
}

pub(crate) fn key_range_lower<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbKeyRange>,
) -> Result<(Persistent<IdbKeyRange>, bool), ApiError> {
    Ok((Persistent::new(cx.gc, this), false))
}

pub(crate) fn key_range_upper<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbKeyRange>,
) -> Result<(Persistent<IdbKeyRange>, bool), ApiError> {
    Ok((Persistent::new(cx.gc, this), true))
}

pub(crate) fn key_range_lower_open<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbKeyRange>,
) -> Result<bool, ApiError> {
    // Per W3C IndexedDB 3.0 §5.3, an absent bound exposes its open flag as true.
    Ok(cx
        .with_idb_key_range(this, |r| r.lower.is_none() || r.lower_open)
        .unwrap_or(true))
}

pub(crate) fn key_range_upper_open<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbKeyRange>,
) -> Result<bool, ApiError> {
    // Per W3C IndexedDB 3.0 §5.3, an absent bound exposes its open flag as true.
    Ok(cx
        .with_idb_key_range(this, |r| r.upper.is_none() || r.upper_open)
        .unwrap_or(true))
}

pub(crate) fn key_range_includes<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbKeyRange>,
    key: Result<&EncodedIdbKey, ()>,
) -> Result<bool, ApiError> {
    let key = key.map_err(|()| {
        dom_error(
            ExceptionName::Data,
            "Failed to execute 'includes' on 'IDBKeyRange': The parameter is not a valid key.",
        )
    })?;
    let range = cx
        .with_idb_key_range(this, range_from_dom)
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Key range state unavailable."))??;
    Ok(range.contains(key))
}

// --- IDBFactory ---

pub(crate) fn factory_open<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbFactory>,
    name: &[u16],
    version: Option<u64>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let Some(context) = cx.idb_factory_context(this) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "The IndexedDB factory has no active execution context.",
        ));
    };
    if !context_has_tuple_origin(cx, context) {
        return Err(dom_error(
            ExceptionName::Security,
            "Failed to execute 'open' on 'IDBFactory': access to the Indexed Database API is denied in this context.",
        ));
    }
    if version == Some(0) {
        return Err(ApiError::type_error(
            "Failed to execute 'open' on 'IDBFactory': The version provided must not be 0.",
        ));
    }
    let Some((source, _, _)) = resolve_source_in_op(op, cx, context) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "The document is not fully active.",
        ));
    };
    let request_id = op.next_idb_id();
    let request = cx.create_idb_target(
        IdbTargetKind::OpenDbRequest,
        context,
        IdbTargetState::Request {
            request_id,
            ready_state: IdbReadyState::Pending,
            error: None,
            result_kind: IdbRequestResultKind::Undefined,
            is_open_request: true,
        },
    );
    cx.idb_register_request(context, request);
    send_from_op(
        op,
        IdbHostRequest::Open {
            source,
            request_id,
            name: IdbString(name.to_vec()),
            version,
        },
    );
    Ok(request)
}

pub(crate) fn factory_delete_database<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbFactory>,
    name: &[u16],
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let Some(context) = cx.idb_factory_context(this) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "The IndexedDB factory has no active execution context.",
        ));
    };
    if !context_has_tuple_origin(cx, context) {
        return Err(dom_error(
            ExceptionName::Security,
            "Failed to execute 'deleteDatabase' on 'IDBFactory': access to the Indexed Database API is denied in this context.",
        ));
    }
    let Some((source, _, _)) = resolve_source_in_op(op, cx, context) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "The document is not fully active.",
        ));
    };
    let request_id = op.next_idb_id();
    let request = cx.create_idb_target(
        IdbTargetKind::OpenDbRequest,
        context,
        IdbTargetState::Request {
            request_id,
            ready_state: IdbReadyState::Pending,
            error: None,
            result_kind: IdbRequestResultKind::Undefined,
            is_open_request: true,
        },
    );
    cx.idb_register_request(context, request);
    send_from_op(
        op,
        IdbHostRequest::DeleteDatabase {
            source,
            request_id,
            name: IdbString(name.to_vec()),
        },
    );
    Ok(request)
}

pub(crate) fn factory_databases<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbFactory>,
) -> Result<u64, ApiError> {
    let Some(context) = cx.idb_factory_context(this) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "The IndexedDB factory has no active execution context.",
        ));
    };
    if !context_has_tuple_origin(cx, context) {
        return Err(dom_error(
            ExceptionName::Security,
            "Failed to execute 'databases' on 'IDBFactory': access to the Indexed Database API is denied in this context.",
        ));
    }
    let Some((source, _, _)) = resolve_source_in_op(op, cx, context) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "The document is not fully active.",
        ));
    };
    let request_id = op.next_idb_id();
    let promise_id = cx.new_promise_number();
    cx.idb_register_databases_promise(context, request_id, promise_id);
    send_from_op(op, IdbHostRequest::Databases { source, request_id });
    Ok(promise_id)
}

pub(crate) fn factory_cmp<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, IdbFactory>,
    first: Result<&EncodedIdbKey, ()>,
    second: Result<&EncodedIdbKey, ()>,
) -> Result<i32, ApiError> {
    let first = first.map_err(|()| {
        dom_error(
            ExceptionName::Data,
            "Failed to execute 'cmp' on 'IDBFactory': The first parameter is not a valid key.",
        )
    })?;
    let second = second.map_err(|()| {
        dom_error(
            ExceptionName::Data,
            "Failed to execute 'cmp' on 'IDBFactory': The second parameter is not a valid key.",
        )
    })?;
    Ok(match first.cmp(second) {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    })
}

// --- IDBRequest ---

pub(crate) fn request_result<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Persistent<EventTargetImpl>, ApiError> {
    let ready = cx.with_idb_state(this, |state| match state {
        IdbTargetState::Request { ready_state, .. } => *ready_state,
        _ => IdbReadyState::Pending,
    });
    if ready != Some(IdbReadyState::Done) {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to read the 'result' property from 'IDBRequest': The request has not finished.",
        ));
    }
    Ok(Persistent::new(cx.gc, this))
}

pub(crate) fn request_error<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Option<IdbDomErrorValue>, ApiError> {
    let outcome = cx.with_idb_state(this, |state| match state {
        IdbTargetState::Request {
            ready_state, error, ..
        } => Some((*ready_state, error.clone())),
        _ => None,
    });
    match outcome.flatten() {
        Some((IdbReadyState::Done, Some((name, message)))) => Ok(Some(IdbDomErrorValue {
            target: Persistent::new(cx.gc, this),
            name,
            message,
        })),
        Some((IdbReadyState::Done, None)) => Ok(None),
        _ => Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to read the 'error' property from 'IDBRequest': The request has not finished.",
        )),
    }
}

pub(crate) fn request_source<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, EventTargetImpl>,
) -> Result<Option<TargetRef<'gc>>, ApiError> {
    // Open and delete requests always have a null source per W3C IndexedDB 3.0.
    Ok(None)
}

pub(crate) fn request_transaction<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Option<Gc<'gc, EventTargetImpl>>, ApiError> {
    Ok(cx.idb_target_transaction(this))
}

pub(crate) fn request_ready_state<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomStr<'static>, ApiError> {
    let ready = cx.with_idb_state(this, |state| match state {
        IdbTargetState::Request { ready_state, .. } => *ready_state,
        _ => IdbReadyState::Pending,
    });
    Ok(DomStr::Fresh(
        match ready {
            Some(IdbReadyState::Done) => "done",
            _ => "pending",
        }
        .into(),
    ))
}

// --- IDBDatabase ---

pub(crate) fn database_name<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Vec<u16>, ApiError> {
    Ok(cx
        .with_idb_state(this, |state| match state {
            IdbTargetState::Database { name, .. } => name.clone(),
            _ => Vec::new(),
        })
        .unwrap_or_default())
}

pub(crate) fn database_version<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<f64, ApiError> {
    let version = cx
        .with_idb_state(this, |state| match state {
            IdbTargetState::Database { version, .. } => *version,
            _ => 0,
        })
        .unwrap_or(0);
    Ok(u64_to_js_number(version))
}

pub(crate) fn database_object_store_names<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Gc<'gc, DomStringList>, ApiError> {
    let mut names = cx
        .with_idb_state(this, |state| match state {
            IdbTargetState::Database { stores, .. } => {
                stores.iter().map(|store| store.name.clone()).collect()
            }
            _ => Vec::new(),
        })
        .unwrap_or_default();
    names.sort();
    Ok(cx.create_dom_string_list(names))
}

pub(crate) fn database_transaction<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    store_names: &[Vec<u16>],
    mode: Option<&str>,
    options: &IDBTransactionOptions,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let Some(context) = cx.idb_target_context(this) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "The database connection has no active execution context.",
        ));
    };
    let mode_str = mode.unwrap_or("readonly");
    let (dom_mode, wire_mode) = match mode_str {
        "readonly" => (IdbTxMode::ReadOnly, IdbTransactionMode::ReadOnly),
        "readwrite" => (IdbTxMode::ReadWrite, IdbTransactionMode::ReadWrite),
        _ => {
            return Err(ApiError::type_error(format!(
                "Failed to execute 'transaction' on 'IDBDatabase': The mode provided ('{mode_str}') is not one of 'readonly' or 'readwrite'."
            )));
        }
    };
    let durability_str = options.durability.as_deref().unwrap_or("default");
    let durability = match durability_str {
        "default" => IdbTxDurability::Default,
        "strict" => IdbTxDurability::Strict,
        "relaxed" => IdbTxDurability::Relaxed,
        _ => {
            return Err(ApiError::type_error(format!(
                "Failed to execute 'transaction' on 'IDBDatabase': The durability provided ('{durability_str}') is not one of 'default', 'strict', or 'relaxed'."
            )));
        }
    };
    if cx.idb_target_transaction(this).is_some() {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'transaction' on 'IDBDatabase': A version change transaction is running.",
        ));
    }
    let resolved = cx.with_idb_state(this, |state| {
        let IdbTargetState::Database {
            connection_id,
            scope_id,
            loader,
            stores,
            close_pending,
            closed,
            ..
        } = state
        else {
            return Err(dom_error(ExceptionName::InvalidState, "Invalid database object."));
        };
        if *close_pending || *closed {
            return Err(dom_error(
                ExceptionName::InvalidState,
                "Failed to execute 'transaction' on 'IDBDatabase': The database connection is closing.",
            ));
        }
        if store_names.is_empty() {
            return Err(dom_error(
                ExceptionName::InvalidAccess,
                "Failed to execute 'transaction' on 'IDBDatabase': The storeNames parameter was empty.",
            ));
        }
        let mut unique_stores: BTreeMap<Vec<u16>, i64> = BTreeMap::new();
        for name in store_names {
            let Some(found) = stores.iter().find(|store| store.name == *name) else {
                return Err(dom_error(
                    ExceptionName::NotFound,
                    "Failed to execute 'transaction' on 'IDBDatabase': One of the specified object stores was not found.",
                ));
            };
            unique_stores.insert(found.name.clone(), found.id);
        }
        let sorted_names: Vec<Vec<u16>> = unique_stores.keys().cloned().collect();
        let store_ids: Vec<i64> = unique_stores.values().copied().collect();
        Ok((*connection_id, *scope_id, *loader, sorted_names, store_ids))
    });
    let (connection_id, scope_id, loader, sorted_names, store_ids) =
        resolved.ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid database."))??;
    let Some(source) = source_from_op_ids(op, scope_id, loader) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "The database connection is no longer attached to an active scope.",
        ));
    };
    let transaction_id = op.next_idb_id();
    let tx = cx.create_idb_target(
        IdbTargetKind::Transaction,
        context,
        IdbTargetState::Transaction {
            transaction_id,
            scope_id,
            loader,
            mode: dom_mode,
            durability,
            lifecycle: IdbTxLifecycle::Active,
            store_names: sorted_names,
            store_ids: store_ids.clone(),
            pending_requests: 0,
            dispatch_depth: 0,
            error: None,
            explicit_abort: false,
            finish_sent: false,
        },
    );
    cx.set_idb_target_db(tx, Some(this));
    cx.set_idb_event_parent(tx, Some(this));
    cx.idb_register_transaction(context, tx);
    cx.idb_queue_deactivate(context, tx);
    send_from_op(
        op,
        IdbHostRequest::BeginTransaction {
            source,
            connection_id,
            transaction_id,
            mode: wire_mode,
            scope: store_ids,
        },
    );
    Ok(tx)
}

pub(crate) fn database_close<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<(), ApiError> {
    let info = cx.with_idb_state(this, |state| match state {
        IdbTargetState::Database {
            connection_id,
            scope_id,
            loader,
            close_pending,
            closed,
            ..
        } => {
            if *close_pending || *closed {
                None
            } else {
                *close_pending = true;
                Some((*connection_id, *scope_id, *loader))
            }
        }
        _ => None,
    });
    let Some(Some((connection_id, scope_id, loader))) = info else {
        return Ok(());
    };
    if let Some(context) = cx.idb_target_context(this)
        && !cx.idb_has_active_transactions_for_db(context, this)
    {
        cx.with_idb_state(this, |state| {
            if let IdbTargetState::Database { closed, .. } = state {
                *closed = true;
            }
        });
        cx.idb_unregister_connection(context, this);
    }
    if let Some(source) = source_from_op_ids(op, scope_id, loader) {
        send_from_op(
            op,
            IdbHostRequest::CloseConnection {
                source,
                connection_id,
            },
        );
    }
    Ok(())
}

// --- IDBTransaction ---

pub(crate) fn transaction_object_store_names<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Gc<'gc, DomStringList>, ApiError> {
    let names = cx
        .with_idb_state(this, |state| match state {
            IdbTargetState::Transaction { store_names, .. } => store_names.clone(),
            _ => Vec::new(),
        })
        .unwrap_or_default();
    Ok(cx.create_dom_string_list(names))
}

pub(crate) fn transaction_mode<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomStr<'static>, ApiError> {
    let mode = cx.with_idb_state(this, |state| match state {
        IdbTargetState::Transaction { mode, .. } => *mode,
        _ => IdbTxMode::ReadOnly,
    });
    Ok(DomStr::Fresh(
        match mode {
            Some(IdbTxMode::ReadWrite) => "readwrite",
            Some(IdbTxMode::VersionChange) => "versionchange",
            _ => "readonly",
        }
        .into(),
    ))
}

pub(crate) fn transaction_durability<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomStr<'static>, ApiError> {
    let durability = cx.with_idb_state(this, |state| match state {
        IdbTargetState::Transaction { durability, .. } => *durability,
        _ => IdbTxDurability::Default,
    });
    Ok(DomStr::Fresh(
        match durability {
            Some(IdbTxDurability::Strict) => "strict",
            Some(IdbTxDurability::Relaxed) => "relaxed",
            _ => "default",
        }
        .into(),
    ))
}

pub(crate) fn transaction_db<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    cx.idb_target_db(this).ok_or_else(|| {
        dom_error(
            ExceptionName::InvalidState,
            "The transaction is missing its database connection.",
        )
    })
}

pub(crate) fn transaction_error<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Option<IdbDomErrorValue>, ApiError> {
    let err = cx
        .with_idb_state(this, |state| match state {
            IdbTargetState::Transaction { error, .. } => error.clone(),
            _ => None,
        })
        .flatten();
    Ok(err.map(|(name, message)| IdbDomErrorValue {
        target: Persistent::new(cx.gc, this),
        name,
        message,
    }))
}

pub(crate) fn transaction_commit<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<(), ApiError> {
    let send_info = cx.with_idb_state(this, |state| {
        let IdbTargetState::Transaction {
            transaction_id,
            scope_id,
            loader,
            lifecycle,
            finish_sent,
            ..
        } = state
        else {
            return Err(dom_error(
                ExceptionName::InvalidState,
                "Invalid transaction.",
            ));
        };
        if *lifecycle != IdbTxLifecycle::Active {
            return Err(dom_error(
                ExceptionName::InvalidState,
                "Failed to execute 'commit' on 'IDBTransaction': The transaction is not active.",
            ));
        }
        *lifecycle = IdbTxLifecycle::Committing;
        if *finish_sent {
            Ok(None)
        } else {
            *finish_sent = true;
            Ok(Some((*transaction_id, *scope_id, *loader)))
        }
    });
    if let Some((transaction_id, scope_id, loader)) = send_info
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid transaction."))??
        && let Some(source) = source_from_op_ids(op, scope_id, loader)
    {
        send_from_op(
            op,
            IdbHostRequest::CommitTransaction {
                source,
                transaction_id,
            },
        );
    }
    Ok(())
}

pub(crate) fn transaction_abort<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<(), ApiError> {
    let send_info = cx.with_idb_state(this, |state| {
        let IdbTargetState::Transaction {
            transaction_id,
            scope_id,
            loader,
            lifecycle,
            explicit_abort,
            finish_sent,
            ..
        } = state
        else {
            return Err(dom_error(ExceptionName::InvalidState, "Invalid transaction."));
        };
        if matches!(*lifecycle, IdbTxLifecycle::Committing | IdbTxLifecycle::Finished) {
            return Err(dom_error(
                ExceptionName::InvalidState,
                "Failed to execute 'abort' on 'IDBTransaction': The transaction has already committed or finished.",
            ));
        }
        // Per W3C IndexedDB 3.0 §5.5, explicit `transaction.abort()` aborts with
        // `error = null`.
        *lifecycle = IdbTxLifecycle::Committing;
        *explicit_abort = true;
        if *finish_sent {
            Ok(None)
        } else {
            *finish_sent = true;
            Ok(Some((*transaction_id, *scope_id, *loader)))
        }
    });
    if let Some((transaction_id, scope_id, loader)) = send_info
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid transaction."))??
        && let Some(source) = source_from_op_ids(op, scope_id, loader)
    {
        send_from_op(
            op,
            IdbHostRequest::AbortTransaction {
                source,
                transaction_id,
                error: IdbWireError::Abort,
            },
        );
    }
    Ok(())
}

// --- Inbound event dispatch, microtask deactivation, and document unload ---

/// Delivers one browser-originated [`IdbClientEvent`] to `context`.
pub fn handle_event<H: ScriptHost>(
    host: &mut H,
    context: &Persistent<ExecutionContext>,
    event: IdbClientEvent,
) {
    match event {
        IdbClientEvent::DatabasesResult { request_id, result } => {
            let promise_id =
                host.mutate(|cx| cx.idb_take_databases_promise(context.get(cx.gc), request_id));
            if let Some(promise_id) = promise_id {
                host.resolve_idb_databases_promise(promise_id, result);
            }
        }
        IdbClientEvent::VersionChange {
            connection_id,
            request_id,
            old_version,
            new_version,
        } => {
            let found = host.mutate(|cx| {
                let ctx = context.get(cx.gc);
                let db = cx.idb_find_connection(ctx, connection_id)?;
                let (scope_id, loader, closed) = cx.with_idb_state(db, |state| match state {
                    IdbTargetState::Database {
                        scope_id,
                        loader,
                        closed,
                        ..
                    } => (*scope_id, *loader, *closed),
                    _ => (0, 0, true),
                })?;
                if closed {
                    return None;
                }
                let ev = cx.create_event(
                    event_type::VERSIONCHANGE,
                    EventFlags {
                        bubbles: false,
                        cancelable: false,
                        composed: false,
                        trusted: true,
                    },
                    Some(ctx),
                );
                cx.set_idb_version_change_event_data(ev, old_version, new_version);
                Some((
                    TargetRoot::EventTarget(Persistent::new(cx.gc, db)),
                    Persistent::new(cx.gc, ev),
                    scope_id,
                    loader,
                ))
            });
            if let Some((target, ev, scope_id, loader)) = found {
                event_target::dispatch(host, &target, &ev);
                let worker_token = host.idb_worker_token();
                let source = host.read(|cx| {
                    source_for_context(worker_token, cx, context.get(cx.gc), scope_id, loader)
                });
                if let Some(source) = source {
                    host.send_indexed_db(IdbHostRequest::AckVersionChange {
                        source,
                        connection_id,
                        request_id,
                    });
                }
            }
        }
        IdbClientEvent::Blocked {
            request_id,
            old_version,
            new_version,
        } => {
            let found = host.mutate(|cx| {
                let ctx = context.get(cx.gc);
                let req = cx.idb_find_request(ctx, request_id)?;
                let ev = cx.create_event(
                    event_type::BLOCKED,
                    EventFlags {
                        bubbles: false,
                        cancelable: false,
                        composed: false,
                        trusted: true,
                    },
                    Some(ctx),
                );
                cx.set_idb_version_change_event_data(ev, old_version, new_version);
                Some((
                    TargetRoot::EventTarget(Persistent::new(cx.gc, req)),
                    Persistent::new(cx.gc, ev),
                ))
            });
            if let Some((target, ev)) = found {
                event_target::dispatch(host, &target, &ev);
            }
        }
        IdbClientEvent::UpgradeNeeded {
            request_id,
            connection_id,
            transaction_id,
            old_version,
            new_version,
            metadata,
        } => {
            let found = host.mutate(|cx| {
                let ctx = context.get(cx.gc);
                let req = cx.idb_find_request(ctx, request_id)?;
                let scope_id = cx.idb_scope_id(ctx);
                let loader = cx.context_loader_id(ctx).unwrap_or(0);
                let db = create_db_from_meta(cx, ctx, connection_id, scope_id, loader, metadata);
                let store_names = cx
                    .with_idb_state(db, |state| match state {
                        IdbTargetState::Database { stores, .. } => {
                            let mut names: Vec<Vec<u16>> =
                                stores.iter().map(|s| s.name.clone()).collect();
                            names.sort();
                            names
                        }
                        _ => Vec::new(),
                    })
                    .unwrap_or_default();
                let tx = cx.create_idb_target(
                    IdbTargetKind::Transaction,
                    ctx,
                    IdbTargetState::Transaction {
                        transaction_id,
                        scope_id,
                        loader,
                        mode: IdbTxMode::VersionChange,
                        durability: IdbTxDurability::Default,
                        lifecycle: IdbTxLifecycle::Active,
                        store_names,
                        store_ids: Vec::new(),
                        pending_requests: 0,
                        dispatch_depth: 1,
                        error: None,
                        explicit_abort: false,
                        finish_sent: false,
                    },
                );
                cx.set_idb_target_db(tx, Some(db));
                cx.set_idb_event_parent(tx, Some(db));
                cx.set_idb_target_transaction(db, Some(tx));
                cx.idb_register_connection(ctx, db);
                cx.idb_register_transaction(ctx, tx);

                cx.with_idb_state(req, |state| {
                    if let IdbTargetState::Request {
                        ready_state,
                        error,
                        result_kind,
                        ..
                    } = state
                    {
                        *ready_state = IdbReadyState::Done;
                        *error = None;
                        *result_kind = IdbRequestResultKind::Database;
                    }
                });
                cx.set_idb_error_cached(req, false);
                cx.set_idb_target_db(req, Some(db));
                cx.set_idb_target_transaction(req, Some(tx));
                cx.set_idb_event_parent(req, Some(tx));

                let ev = cx.create_event(
                    event_type::UPGRADENEEDED,
                    EventFlags {
                        bubbles: false,
                        cancelable: false,
                        composed: false,
                        trusted: true,
                    },
                    Some(ctx),
                );
                cx.set_idb_version_change_event_data(ev, old_version, Some(new_version));
                Some((
                    TargetRoot::EventTarget(Persistent::new(cx.gc, req)),
                    Persistent::new(cx.gc, tx),
                    Persistent::new(cx.gc, ev),
                ))
            });
            if let Some((target, tx, ev)) = found {
                event_target::dispatch(host, &target, &ev);
                finish_tx_event_dispatch(host, context, &tx, &ev, false);
            }
        }
        IdbClientEvent::OpenSuccess {
            request_id,
            connection_id,
            metadata,
        } => {
            let found = host.mutate(|cx| {
                let ctx = context.get(cx.gc);
                let req = cx.idb_find_request(ctx, request_id)?;
                cx.idb_unregister_request(ctx, req);
                let db = if let Some(existing) = cx.idb_target_db(req) {
                    update_db_from_meta(cx, existing, metadata);
                    cx.set_idb_target_transaction(existing, None);
                    existing
                } else {
                    let scope_id = cx.idb_scope_id(ctx);
                    let loader = cx.context_loader_id(ctx).unwrap_or(0);
                    let fresh =
                        create_db_from_meta(cx, ctx, connection_id, scope_id, loader, metadata);
                    cx.idb_register_connection(ctx, fresh);
                    fresh
                };
                cx.with_idb_state(req, |state| {
                    if let IdbTargetState::Request {
                        ready_state,
                        error,
                        result_kind,
                        ..
                    } = state
                    {
                        *ready_state = IdbReadyState::Done;
                        *error = None;
                        *result_kind = IdbRequestResultKind::Database;
                    }
                });
                cx.set_idb_error_cached(req, false);
                cx.set_idb_target_db(req, Some(db));
                cx.set_idb_target_transaction(req, None);
                cx.set_idb_event_parent(req, None);
                let ev = cx.create_event(
                    event_type::SUCCESS,
                    EventFlags {
                        bubbles: false,
                        cancelable: false,
                        composed: false,
                        trusted: true,
                    },
                    Some(ctx),
                );
                Some((
                    TargetRoot::EventTarget(Persistent::new(cx.gc, req)),
                    Persistent::new(cx.gc, ev),
                ))
            });
            if let Some((target, ev)) = found {
                event_target::dispatch(host, &target, &ev);
            }
        }
        IdbClientEvent::OpenError { request_id, error }
        | IdbClientEvent::DeleteError { request_id, error } => {
            let found = host.mutate(|cx| {
                let ctx = context.get(cx.gc);
                let req = cx.idb_find_request(ctx, request_id)?;
                cx.idb_unregister_request(ctx, req);
                if let Some(db) = cx.idb_target_db(req) {
                    cx.with_idb_state(db, |state| {
                        if let IdbTargetState::Database { closed, .. } = state {
                            *closed = true;
                        }
                    });
                    cx.set_idb_target_transaction(db, None);
                    cx.idb_unregister_connection(ctx, db);
                }
                cx.with_idb_state(req, |state| {
                    if let IdbTargetState::Request {
                        ready_state,
                        error: slot,
                        result_kind,
                        ..
                    } = state
                    {
                        *ready_state = IdbReadyState::Done;
                        *slot = Some((error.dom_name().to_owned(), error.dom_message().to_owned()));
                        *result_kind = IdbRequestResultKind::Undefined;
                    }
                });
                cx.set_idb_error_cached(req, false);
                cx.set_idb_target_db(req, None);
                cx.set_idb_target_transaction(req, None);
                cx.set_idb_event_parent(req, None);
                let ev = cx.create_event(
                    event_type::ERROR,
                    EventFlags {
                        bubbles: true,
                        cancelable: true,
                        composed: false,
                        trusted: true,
                    },
                    Some(ctx),
                );
                Some((
                    TargetRoot::EventTarget(Persistent::new(cx.gc, req)),
                    Persistent::new(cx.gc, ev),
                ))
            });
            if let Some((target, ev)) = found {
                event_target::dispatch(host, &target, &ev);
            }
        }
        IdbClientEvent::DeleteSuccess {
            request_id,
            old_version,
        } => {
            let found = host.mutate(|cx| {
                let ctx = context.get(cx.gc);
                let req = cx.idb_find_request(ctx, request_id)?;
                cx.idb_unregister_request(ctx, req);
                cx.with_idb_state(req, |state| {
                    if let IdbTargetState::Request {
                        ready_state,
                        error,
                        result_kind,
                        ..
                    } = state
                    {
                        *ready_state = IdbReadyState::Done;
                        *error = None;
                        *result_kind = IdbRequestResultKind::Undefined;
                    }
                });
                cx.set_idb_error_cached(req, false);
                cx.set_idb_target_db(req, None);
                cx.set_idb_target_transaction(req, None);
                cx.set_idb_event_parent(req, None);
                let ev = cx.create_event(
                    event_type::SUCCESS,
                    EventFlags {
                        bubbles: false,
                        cancelable: false,
                        composed: false,
                        trusted: true,
                    },
                    Some(ctx),
                );
                cx.set_idb_version_change_event_data(ev, old_version, None);
                Some((
                    TargetRoot::EventTarget(Persistent::new(cx.gc, req)),
                    Persistent::new(cx.gc, ev),
                ))
            });
            if let Some((target, ev)) = found {
                event_target::dispatch(host, &target, &ev);
            }
        }
        IdbClientEvent::TransactionComplete { transaction_id } => {
            settle_transaction(host, context, transaction_id, None);
        }
        IdbClientEvent::TransactionAbort {
            transaction_id,
            error,
        } => {
            settle_transaction(host, context, transaction_id, Some(error));
        }
        IdbClientEvent::ConnectionClosed { connection_id } => {
            let found = host.mutate(|cx| {
                let ctx = context.get(cx.gc);
                let db = cx.idb_find_connection(ctx, connection_id)?;
                cx.idb_unregister_connection(ctx, db);
                cx.with_idb_state(db, |state| {
                    if let IdbTargetState::Database {
                        close_pending,
                        closed,
                        ..
                    } = state
                    {
                        *close_pending = true;
                        *closed = true;
                    }
                });
                let ev = cx.create_event(
                    event_type::CLOSE,
                    EventFlags {
                        bubbles: false,
                        cancelable: false,
                        composed: false,
                        trusted: true,
                    },
                    Some(ctx),
                );
                Some((
                    TargetRoot::EventTarget(Persistent::new(cx.gc, db)),
                    Persistent::new(cx.gc, ev),
                ))
            });
            if let Some((target, ev)) = found {
                event_target::dispatch(host, &target, &ev);
            }
        }
    }
}

/// Collects `CommitTransaction` messages for newly created `Active`
/// transactions on `context` whose `dispatch_depth == 0`, transitioning them to
/// `Inactive` (or `Committing` when `pending_requests == 0`). Runs directly on
/// `dom::Cx` so engines can invoke it right after `perform_microtask_checkpoint`
/// without entering a per-frame JS context.
pub fn deactivate_context<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
    worker_token: Option<protocol::WorkerToken>,
    out: &mut Vec<IdbHostRequest>,
) {
    let pending = cx.idb_take_pending_deactivate(context);
    for tx in pending {
        let maybe = cx.with_idb_state(tx, |state| {
            let IdbTargetState::Transaction {
                transaction_id,
                scope_id,
                loader,
                lifecycle,
                pending_requests,
                dispatch_depth,
                finish_sent,
                ..
            } = state
            else {
                return None;
            };
            if *dispatch_depth > 0 || *lifecycle != IdbTxLifecycle::Active {
                return None;
            }
            *lifecycle = IdbTxLifecycle::Inactive;
            if *pending_requests == 0 && !*finish_sent {
                *lifecycle = IdbTxLifecycle::Committing;
                *finish_sent = true;
                Some((*transaction_id, *scope_id, *loader))
            } else {
                None
            }
        });
        if let Some(Some((transaction_id, scope_id, loader))) = maybe {
            let source = if cx.context_is_worker(context) {
                worker_token.map(IdbSource::Worker)
            } else if loader != 0 && scope_id != 0 {
                Some(IdbSource::Document { loader, scope_id })
            } else {
                None
            };
            if let Some(source) = source {
                out.push(IdbHostRequest::CommitTransaction {
                    source,
                    transaction_id,
                });
            }
        }
    }
}

/// Deactivates newly created transactions whose microtask checkpoint just
/// drained, committing any transaction with zero pending requests.
pub fn deactivate_pending_transactions<H: ScriptHost>(
    host: &mut H,
    context: &Persistent<ExecutionContext>,
) {
    let to_commit: Vec<(u64, u64, u64)> = host.mutate(|cx| {
        let ctx = context.get(cx.gc);
        let pending = cx.idb_take_pending_deactivate(ctx);
        let mut commits = Vec::new();
        for tx in pending {
            let maybe = cx.with_idb_state(tx, |state| {
                let IdbTargetState::Transaction {
                    transaction_id,
                    scope_id,
                    loader,
                    lifecycle,
                    pending_requests,
                    dispatch_depth,
                    finish_sent,
                    ..
                } = state
                else {
                    return None;
                };
                if *dispatch_depth > 0 || *lifecycle != IdbTxLifecycle::Active {
                    return None;
                }
                *lifecycle = IdbTxLifecycle::Inactive;
                if *pending_requests == 0 && !*finish_sent {
                    *lifecycle = IdbTxLifecycle::Committing;
                    *finish_sent = true;
                    Some((*transaction_id, *scope_id, *loader))
                } else {
                    None
                }
            });
            if let Some(Some(entry)) = maybe {
                commits.push(entry);
            }
        }
        commits
    });
    let worker_token = host.idb_worker_token();
    for (transaction_id, scope_id, loader) in to_commit {
        let source = host
            .read(|cx| source_for_context(worker_token, cx, context.get(cx.gc), scope_id, loader));
        if let Some(source) = source {
            host.send_indexed_db(IdbHostRequest::CommitTransaction {
                source,
                transaction_id,
            });
        }
    }
}

/// Drops an execution context's rooted IndexedDB objects on unload and notifies
/// the browser to release its locks and pending requests.
pub(crate) fn unload_document<H: ScriptHost>(host: &mut H, document: &NodeRoot) {
    let scope_id = host.mutate(|cx| {
        let window = cx.window_of(document.get(cx.gc))?;
        let context = cx.window_context(window);
        cx.clear_execution_context_indexed_db(context)
    });
    if let Some(scope_id) = scope_id {
        host.forget_idb_scope(scope_id);
        host.send_indexed_db(IdbHostRequest::ForgetScope { scope_id });
    }
}

fn finish_tx_event_dispatch<H: ScriptHost>(
    host: &mut H,
    context: &Persistent<ExecutionContext>,
    tx: &Persistent<EventTargetImpl>,
    ev: &Persistent<Event>,
    is_error_event: bool,
) {
    enum Action {
        None,
        Commit {
            transaction_id: u64,
            scope_id: u64,
            loader: u64,
        },
        Abort {
            transaction_id: u64,
            scope_id: u64,
            loader: u64,
            error: IdbWireError,
        },
    }

    let action = host.mutate(|cx| {
        let ev_gc = ev.get(cx.gc);
        let threw = cx.event_listeners_threw(ev_gc);
        let uncanceled_error = is_error_event && !cx.event_state(ev_gc).canceled;
        let tx_gc = tx.get(cx.gc);
        cx.with_idb_state(tx_gc, |state| {
            let IdbTargetState::Transaction {
                transaction_id,
                scope_id,
                loader,
                lifecycle,
                pending_requests,
                dispatch_depth,
                error,
                finish_sent,
                ..
            } = state
            else {
                return Action::None;
            };
            *dispatch_depth = dispatch_depth.saturating_sub(1);
            if *dispatch_depth > 0 {
                return Action::None;
            }
            if (threw || uncanceled_error)
                && !matches!(
                    *lifecycle,
                    IdbTxLifecycle::Committing | IdbTxLifecycle::Finished
                )
            {
                *lifecycle = IdbTxLifecycle::Committing;
                if error.is_none() {
                    let wire = IdbWireError::Abort;
                    *error = Some((wire.dom_name().to_owned(), wire.dom_message().to_owned()));
                }
                if !*finish_sent {
                    *finish_sent = true;
                    return Action::Abort {
                        transaction_id: *transaction_id,
                        scope_id: *scope_id,
                        loader: *loader,
                        error: IdbWireError::Abort,
                    };
                }
                return Action::None;
            }
            if *lifecycle == IdbTxLifecycle::Active {
                *lifecycle = IdbTxLifecycle::Inactive;
            }
            if *lifecycle == IdbTxLifecycle::Inactive && *pending_requests == 0 && !*finish_sent {
                *lifecycle = IdbTxLifecycle::Committing;
                *finish_sent = true;
                return Action::Commit {
                    transaction_id: *transaction_id,
                    scope_id: *scope_id,
                    loader: *loader,
                };
            }
            Action::None
        })
        .unwrap_or(Action::None)
    });

    match action {
        Action::None => {}
        Action::Commit {
            transaction_id,
            scope_id,
            loader,
        } => {
            let worker_token = host.idb_worker_token();
            if let Some(source) = host.read(|cx| {
                source_for_context(worker_token, cx, context.get(cx.gc), scope_id, loader)
            }) {
                host.send_indexed_db(IdbHostRequest::CommitTransaction {
                    source,
                    transaction_id,
                });
            }
        }
        Action::Abort {
            transaction_id,
            scope_id,
            loader,
            error,
        } => {
            let worker_token = host.idb_worker_token();
            if let Some(source) = host.read(|cx| {
                source_for_context(worker_token, cx, context.get(cx.gc), scope_id, loader)
            }) {
                host.send_indexed_db(IdbHostRequest::AbortTransaction {
                    source,
                    transaction_id,
                    error,
                });
            }
        }
    }
}

fn settle_transaction<H: ScriptHost>(
    host: &mut H,
    context: &Persistent<ExecutionContext>,
    transaction_id: u64,
    abort_error: Option<IdbWireError>,
) {
    let found = host.mutate(|cx| {
        let ctx = context.get(cx.gc);
        let tx = cx.idb_find_transaction(ctx, transaction_id)?;
        cx.idb_unregister_transaction(ctx, tx);
        cx.idb_clear_request_transaction(ctx, tx);
        let mut clear_cached_err = false;
        cx.with_idb_state(tx, |state| {
            if let IdbTargetState::Transaction {
                lifecycle,
                error,
                explicit_abort,
                finish_sent,
                ..
            } = state
            {
                *lifecycle = IdbTxLifecycle::Finished;
                *finish_sent = true;
                if let Some(wire) = &abort_error
                    && !*explicit_abort
                    && error.is_none()
                {
                    *error = Some((wire.dom_name().to_owned(), wire.dom_message().to_owned()));
                    clear_cached_err = true;
                }
            }
        });
        if clear_cached_err {
            cx.set_idb_error_cached(tx, false);
        }
        if let Some(db) = cx.idb_target_db(tx) {
            if cx
                .idb_target_transaction(db)
                .is_some_and(|upgrade_tx| Gc::ptr_eq(upgrade_tx, tx))
            {
                cx.set_idb_target_transaction(db, None);
            }
            let close_now = cx
                .with_idb_state(db, |state| {
                    matches!(
                        state,
                        IdbTargetState::Database {
                            close_pending: true,
                            ..
                        }
                    )
                })
                .unwrap_or(false)
                && !cx.idb_has_active_transactions_for_db(ctx, db);
            if close_now {
                cx.with_idb_state(db, |state| {
                    if let IdbTargetState::Database { closed, .. } = state {
                        *closed = true;
                    }
                });
                cx.idb_unregister_connection(ctx, db);
            }
        }
        let is_abort = abort_error.is_some();
        let ev = cx.create_event(
            if is_abort {
                event_type::ABORT
            } else {
                event_type::COMPLETE
            },
            EventFlags {
                bubbles: is_abort,
                cancelable: false,
                composed: false,
                trusted: true,
            },
            Some(ctx),
        );
        Some((
            TargetRoot::EventTarget(Persistent::new(cx.gc, tx)),
            Persistent::new(cx.gc, ev),
        ))
    });
    if let Some((target, ev)) = found {
        event_target::dispatch(host, &target, &ev);
    }
}

fn create_db_from_meta<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    ctx: Gc<'gc, ExecutionContext>,
    connection_id: u64,
    scope_id: u64,
    loader: u64,
    metadata: IdbDatabaseMetadata,
) -> Gc<'gc, EventTargetImpl> {
    let mut stores: Vec<IdbStoreMeta> = metadata
        .object_stores
        .into_iter()
        .map(mirror_store_meta)
        .collect();
    stores.sort_by(|a, b| a.name.cmp(&b.name));
    cx.create_idb_target(
        IdbTargetKind::Database,
        ctx,
        IdbTargetState::Database {
            connection_id,
            scope_id,
            loader,
            name: metadata.name.0,
            version: metadata.version,
            stores,
            close_pending: false,
            closed: false,
        },
    )
}

fn update_db_from_meta<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    db: Gc<'gc, EventTargetImpl>,
    metadata: IdbDatabaseMetadata,
) {
    let mut stores: Vec<IdbStoreMeta> = metadata
        .object_stores
        .into_iter()
        .map(mirror_store_meta)
        .collect();
    stores.sort_by(|a, b| a.name.cmp(&b.name));
    cx.with_idb_state(db, |state| {
        if let IdbTargetState::Database {
            version,
            stores: slot,
            ..
        } = state
        {
            *version = metadata.version;
            *slot = stores;
        }
    });
}
