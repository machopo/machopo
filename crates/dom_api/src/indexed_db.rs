//! Engine-independent WebIDL algorithms for W3C IndexedDB 3.0 core interfaces
//! (Blink's `third_party/blink/renderer/modules/indexeddb/`) and `DOMStringList`.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use dom::names::{self, event as event_type};
use dom::{
    DomStringList, Event, EventFlags, EventTargetImpl, ExecutionContext, IdbCursor, IdbCursorDir,
    IdbCursorState, IdbFactory, IdbIndex, IdbIndexMeta, IdbIndexState, IdbKeyRange,
    IdbKeyRangeData, IdbObjectStore, IdbObjectStoreState, IdbPendingBackfill, IdbReadyState,
    IdbRequestResultKind, IdbStoreMeta, IdbTargetKind, IdbTargetState, IdbTxDurability,
    IdbTxLifecycle, IdbTxMode, IdbUpgradeSnapshot, NodeRoot, TargetRoot, Window, WorkerGlobalScope,
};
use elise::{Gc, Persistent};
use protocol::BigBuffer;
use protocol::indexed_db::{
    BoundedIdbName, BoundedIdbOp, BoundedIdbScope, EncodedIdbKey, IdbClientEvent,
    IdbCursorDirection, IdbDatabaseMetadata, IdbHostRequest, IdbIndexMetadata, IdbKeyPath,
    IdbKeyRange as WireKeyRange, IdbObjectStoreMetadata, IdbSource, IdbString, IdbTransactionMode,
    IdbWireError, IdbWireIndexBackfillEntry, IdbWireIndexKeys, IdbWireOp, IdbWireOpResult,
    IdbWireQuerySource, IdbWireResolvedIndexKeys, MAX_IDB_NAME_UTF16_UNITS, MAX_IPC_PAYLOAD_BYTES,
};

use crate::event_target;
use crate::exception::{DomException, ExceptionName};
use crate::interfaces::{
    IDBIndexParameters, IDBObjectStoreParameters, IDBTransactionOptions, IDBVersionChangeEventInit,
};
use crate::typed::{DomStr, OpFront, ScriptHost};
use crate::{ApiCx, ApiError};

/// Outbound IndexedDB request handed from `dom_api` to the renderer transport.
///
/// `SubmitOp` keeps [`IdbWireOp`] decoded alongside its [`dom::BlobData`] side
/// table so the renderer attaches `SerializedBlob` handles and encodes
/// [`BoundedIdbOp`] once right before transmitting over IPC.
#[derive(Debug)]
pub enum OutboundIdbRequest {
    Ready(IdbHostRequest),
    SubmitOp {
        source: IdbSource,
        transaction_id: u64,
        request_id: u64,
        op: IdbWireOp,
        blobs: Vec<dom::BlobData>,
    },
}

impl OutboundIdbRequest {
    /// Converts directly into an [`IdbHostRequest`] without attaching renderer
    /// blob handles (for unit tests without a blob transport).
    pub fn into_wire(self) -> Result<IdbHostRequest, protocol::bounded::WireBudgetError> {
        match self {
            Self::Ready(request) => Ok(request),
            Self::SubmitOp {
                source,
                transaction_id,
                request_id,
                op,
                blobs: _,
            } => Ok(IdbHostRequest::SubmitOp {
                source,
                transaction_id,
                request_id,
                op: BoundedIdbOp::try_encode(&op)?,
            }),
        }
    }
}

/// Process-level outbound IndexedDB sender registered on a main-thread
/// [`crate::ScriptEngine`].
pub trait IndexedDbSink {
    fn send(&self, request: OutboundIdbRequest);
}

/// Where a thread's IndexedDB requests and transactions take their numbers:
/// the renderer's count of the requests it waits on the browser for, which
/// its threads share, so the browser tells one failed by its number alone.
pub type IndexedDbIds = Box<dyn Fn() -> u64>;

/// What tells `context` its request `id` failed: the failure its kind's
/// answer would carry, with `UnknownError` (Chromium's IndexedDB callbacks
/// destroyed unrun answer so); none if `id` isn't one `context` waits on.
/// A `databases()` call rejects, an `open` or `deleteDatabase` fires
/// `error` (the two are handled alike), an operation fires `error` (which
/// aborts its transaction unless the page prevents it), and a transaction
/// aborts.
pub fn request_failure<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
    id: u64,
) -> Option<IdbClientEvent> {
    let error = IdbWireError::unknown_empty;
    if cx.idb_has_databases_promise(context, id) {
        return Some(IdbClientEvent::DatabasesResult {
            request_id: id,
            result: Err(error()),
        });
    }
    if let Some(request) = cx.idb_find_request(context, id) {
        let is_open = cx.with_idb_state(request, |state| {
            matches!(
                state,
                IdbTargetState::Request {
                    is_open_request: true,
                    ..
                }
            )
        })?;
        if is_open {
            return Some(IdbClientEvent::OpenError {
                request_id: id,
                error: error(),
            });
        }
        let transaction = cx.idb_target_transaction(request)?;
        let transaction_id = cx
            .with_idb_state(transaction, |state| match state {
                IdbTargetState::Transaction { transaction_id, .. } => Some(*transaction_id),
                _ => None,
            })
            .flatten()?;
        return Some(IdbClientEvent::OpResult {
            transaction_id,
            request_id: id,
            result: Err(error()),
        });
    }
    cx.idb_find_transaction(context, id)?;
    Some(IdbClientEvent::TransactionAbort {
        transaction_id: id,
        error: error(),
    })
}

/// Decoded event payload carried by [`AdoptedIdbEvent`].
///
/// `OpResult` is decoded once during blob adoption in the renderer so its
/// `BoundedIdbOpResult` buffer is dropped immediately instead of retaining both
/// wire and decoded copies in the task queue.
#[derive(Debug)]
pub enum AdoptedIdbEventKind {
    Wire(IdbClientEvent),
    OpResult {
        transaction_id: u64,
        request_id: u64,
        result: Result<IdbWireOpResult, IdbWireError>,
    },
}

/// Inbound IndexedDB event paired with immediately adopted RAII
/// `dom::BlobData` side tables (one entry per returned record carrying a
/// value), so dropping the event on any early return releases host grants;
/// and, for an event the browser waits on, what answers it.
#[derive(Debug)]
pub struct AdoptedIdbEvent {
    pub event: AdoptedIdbEventKind,
    pub record_blobs: Vec<Vec<dom::BlobData>>,
    pub answer: Option<Box<dyn IdbEventAnswer>>,
}

impl AdoptedIdbEvent {
    /// Wraps an [`IdbClientEvent`] carrying no browser-exported blob grants.
    #[must_use]
    pub fn plain(event: IdbClientEvent) -> Self {
        Self {
            event: AdoptedIdbEventKind::Wire(event),
            record_blobs: Vec::new(),
            answer: None,
        }
    }
}

/// What answers an event that is the browser's request (`VersionChange`,
/// which the browser waits on to open or delete the database), made by
/// the renderer as the event comes: the ack the event's thread sends is
/// the answer, and [`answered`](Self::answered) says it was sent. Dropped
/// unanswered (the event went nowhere: its connection closed, or its
/// context is gone), it tells the browser the request failed, which counts
/// as the connection closed.
pub trait IdbEventAnswer: std::fmt::Debug {
    fn answered(self: Box<Self>);
}

/// One scanned store record paired with its adopted blob side table handed to
/// `ScriptHost::extract_idb_index_backfill`.
pub struct IdbBackfillRecord {
    pub key: EncodedIdbKey,
    pub value: dom::StoredSerializedValue,
}

/// Cached `DOMException` fields returned by `IDBRequest.error` and
/// `IDBTransaction.error` so repeated reads yield the identical JS object.
pub struct IdbDomErrorValue {
    pub target: Persistent<EventTargetImpl>,
    pub name: String,
    pub message: String,
}

/// Serialized record, resolved optional key, and extracted index key
/// expressions prepared by the JS front end for `IDBObjectStore.put` / `add`.
pub struct IdbPreparedPut {
    pub key: Option<EncodedIdbKey>,
    pub value: BigBuffer,
    pub blobs: Vec<dom::BlobData>,
    pub index_keys: Vec<IdbWireIndexKeys>,
}

/// Serialized record and resolved index keys prepared by the JS front end for
/// `IDBCursor.update`.
pub struct IdbPreparedCursorUpdate {
    pub value: BigBuffer,
    pub blobs: Vec<dom::BlobData>,
    pub index_keys: Vec<IdbWireResolvedIndexKeys>,
}

/// Owner passed across `Front::finish_idb_key_path`.
pub enum IdbKeyPathOwner {
    Store(Persistent<IdbObjectStore>),
    Index(Persistent<IdbIndex>),
}

/// Source wrapper passed across `Front::finish_idb_source_object`.
pub enum IdbSourceObject {
    Store(Persistent<IdbObjectStore>),
    Index(Persistent<IdbIndex>),
    Cursor(Persistent<IdbCursor>),
}

/// Cached getter field passed across `Front::finish_idb_cursor_field`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdbCursorField {
    Key,
    PrimaryKey,
    Value,
}

/// Scanned store snapshot handed to `ScriptHost::extract_idb_index_backfill`.
pub struct IdbBackfillInput {
    pub records: Vec<IdbBackfillRecord>,
    pub index_key_path_blob: Vec<u8>,
    pub multi_entry: bool,
    pub store_auto_increment: bool,
    pub store_key_path_blob: Option<Vec<u8>>,
}

/// Synchronous precondition failure detected while preparing `put`, `add`, or
/// `IDBCursor.update`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdbPutFailure {
    Deleted,
    Inactive,
    ReadOnly,
    InvalidState(&'static str),
    Data(&'static str),
    PayloadTooLarge,
}

fn dom_error(name: ExceptionName, message: impl Into<String>) -> ApiError {
    ApiError::Dom(DomException {
        name,
        message: message.into(),
    })
}

fn quota_exceeded_error() -> ApiError {
    dom_error(
        ExceptionName::QuotaExceeded,
        "The serialized IndexedDB payload exceeds the size limit.",
    )
}

fn validate_backfill_entries(entries: &[IdbWireIndexBackfillEntry]) -> bool {
    let mut total_bytes = 0_usize;
    for entry in entries {
        let Some(next) = total_bytes.checked_add(entry.primary_key.as_bytes().len().max(1)) else {
            return false;
        };
        if next > MAX_IPC_PAYLOAD_BYTES {
            return false;
        }
        total_bytes = next;
        for key in &entry.keys {
            let Some(next) = total_bytes.checked_add(key.as_bytes().len().max(1)) else {
                return false;
            };
            if next > MAX_IPC_PAYLOAD_BYTES {
                return false;
            }
            total_bytes = next;
        }
    }
    true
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
    send_outbound_from_op(op, OutboundIdbRequest::Ready(request));
}

fn send_submit_op_from_op<O: OpFront>(
    op: &mut O,
    source: IdbSource,
    transaction_id: u64,
    request_id: u64,
    wire_op: IdbWireOp,
    blobs: Vec<dom::BlobData>,
) {
    send_outbound_from_op(
        op,
        OutboundIdbRequest::SubmitOp {
            source,
            transaction_id,
            request_id,
            op: wire_op,
            blobs,
        },
    );
}

fn send_outbound_from_op<O: OpFront>(op: &mut O, request: OutboundIdbRequest) {
    if let Some(worker_host) = op.worker_global_host() {
        worker_host.send_indexed_db(request);
    } else {
        op.send_indexed_db(request);
    }
}

fn mirror_store_meta(store: IdbObjectStoreMetadata) -> IdbStoreMeta {
    let mut indexes: Vec<IdbIndexMeta> = store.indexes.into_iter().map(mirror_index_meta).collect();
    indexes.sort_by(|a, b| a.name.cmp(&b.name));
    IdbStoreMeta {
        id: store.id,
        name: store.name.0,
        key_path_blob: store.key_path.and_then(|kp| kp.encode_blob().ok()),
        auto_increment: store.auto_increment,
        indexes,
        has_writes: true,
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
    let bounded_name =
        BoundedIdbName::try_new(name.to_vec()).map_err(|_| quota_exceeded_error())?;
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
            name: bounded_name,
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
    let bounded_name =
        BoundedIdbName::try_new(name.to_vec()).map_err(|_| quota_exceeded_error())?;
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
            name: bounded_name,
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
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Option<IdbSourceObject>, ApiError> {
    if let Some(store) = cx.idb_request_source_store(this) {
        return Ok(Some(IdbSourceObject::Store(Persistent::new(cx.gc, store))));
    }
    if let Some(index) = cx.idb_request_source_index(this) {
        return Ok(Some(IdbSourceObject::Index(Persistent::new(cx.gc, index))));
    }
    if let Some(cursor) = cx.idb_request_source_cursor(this) {
        return Ok(Some(IdbSourceObject::Cursor(Persistent::new(
            cx.gc, cursor,
        ))));
    }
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
    let bounded_scope =
        BoundedIdbScope::try_new(store_ids.clone()).map_err(|_| quota_exceeded_error())?;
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
            store_ids,
            pending_requests: 0,
            pending_backfills: Vec::new(),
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
            scope: bounded_scope,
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

pub(crate) fn database_create_object_store<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    name: &[u16],
    options: &IDBObjectStoreParameters,
) -> Result<Gc<'gc, IdbObjectStore>, ApiError> {
    let Some(upgrade_tx) = cx.idb_target_transaction(this) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'createObjectStore' on 'IDBDatabase': The database is not running a version change transaction.",
        ));
    };
    let (transaction_id, scope_id, loader) = require_active_versionchange(
        cx,
        upgrade_tx,
        "Failed to execute 'createObjectStore' on 'IDBDatabase'",
    )?;
    let key_path: Option<IdbKeyPath> = options.keyPath.as_ref().and_then(|kp| kp.0.clone());
    let auto_increment = options.autoIncrement;
    if let Some(ref kp) = key_path
        && !kp.is_valid()
    {
        return Err(dom_error(
            ExceptionName::Syntax,
            "Failed to execute 'createObjectStore' on 'IDBDatabase': The keyPath option is not a valid key path.",
        ));
    }
    if name.len() > MAX_IDB_NAME_UTF16_UNITS
        || key_path.as_ref().is_some_and(|kp| !kp.is_within_bounds())
    {
        return Err(quota_exceeded_error());
    }
    let key_path_blob = key_path
        .as_ref()
        .map(IdbKeyPath::encode_blob)
        .transpose()
        .map_err(|_| {
            dom_error(
                ExceptionName::Syntax,
                "Failed to execute 'createObjectStore' on 'IDBDatabase': The keyPath option is not a valid key path.",
            )
        })?;
    let name_vec = name.to_vec();
    let allocated = cx
        .with_idb_state(this, |state| {
            let IdbTargetState::Database {
                next_store_id,
                stores,
                ..
            } = state
            else {
                return Err(dom_error(ExceptionName::InvalidState, "Invalid database."));
            };
            if stores.iter().any(|store| store.name == name_vec) {
                return Err(dom_error(
                    ExceptionName::Constraint,
                    "Failed to execute 'createObjectStore' on 'IDBDatabase': An object store with the specified name already exists.",
                ));
            }
            if auto_increment
                && let Some(ref kp) = key_path
                && !kp.is_valid_for_auto_increment()
            {
                return Err(dom_error(
                    ExceptionName::InvalidAccess,
                    "Failed to execute 'createObjectStore' on 'IDBDatabase': The autoIncrement option was set but the keyPath option was empty or an array.",
                ));
            }
            let store_id = *next_store_id;
            let bumped = store_id.checked_add(1).ok_or_else(|| {
                dom_error(
                    ExceptionName::Data,
                    "Failed to execute 'createObjectStore' on 'IDBDatabase': Object store id overflow.",
                )
            })?;
            *next_store_id = bumped;
            stores.push(IdbStoreMeta {
                id: store_id,
                name: name_vec.clone(),
                key_path_blob: key_path_blob.clone(),
                auto_increment,
                indexes: Vec::new(),
                has_writes: false,
            });
            stores.sort_by(|a, b| a.name.cmp(&b.name));
            let names: Vec<Vec<u16>> = stores.iter().map(|s| s.name.clone()).collect();
            let ids: Vec<i64> = stores.iter().map(|s| s.id).collect();
            Ok((store_id, names, ids))
        })
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid database."))??;
    let (store_id, sorted_names, store_ids) = allocated;
    cx.with_idb_state(upgrade_tx, |state| {
        if let IdbTargetState::Transaction {
            store_names,
            store_ids: tx_ids,
            ..
        } = state
        {
            *store_names = sorted_names;
            *tx_ids = store_ids;
        }
    });
    if let Some(source) = source_from_op_ids(op, scope_id, loader) {
        send_submit_op_from_op(
            op,
            source,
            transaction_id,
            0,
            IdbWireOp::CreateObjectStore {
                store_id,
                name: IdbString(name_vec.clone()),
                key_path,
                auto_increment,
            },
            Vec::new(),
        );
    }
    let handle = cx.create_idb_object_store(
        upgrade_tx,
        IdbObjectStoreState {
            store_id,
            name: name_vec,
            key_path_blob,
            auto_increment,
            index_names: Vec::new(),
            deleted: false,
            created_in_upgrade: true,
        },
    );
    cx.idb_tx_register_store(upgrade_tx, handle);
    Ok(handle)
}

pub(crate) fn database_delete_object_store<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    name: &[u16],
) -> Result<(), ApiError> {
    let Some(upgrade_tx) = cx.idb_target_transaction(this) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'deleteObjectStore' on 'IDBDatabase': The database is not running a version change transaction.",
        ));
    };
    let (transaction_id, scope_id, loader) = require_active_versionchange(
        cx,
        upgrade_tx,
        "Failed to execute 'deleteObjectStore' on 'IDBDatabase'",
    )?;
    let removed = cx
        .with_idb_state(this, |state| {
            let IdbTargetState::Database { stores, .. } = state else {
                return Err(dom_error(ExceptionName::InvalidState, "Invalid database."));
            };
            let Some(pos) = stores.iter().position(|store| store.name.as_slice() == name) else {
                return Err(dom_error(
                    ExceptionName::NotFound,
                    "Failed to execute 'deleteObjectStore' on 'IDBDatabase': The specified object store was not found.",
                ));
            };
            let store_id = stores.remove(pos).id;
            let names: Vec<Vec<u16>> = stores.iter().map(|s| s.name.clone()).collect();
            let ids: Vec<i64> = stores.iter().map(|s| s.id).collect();
            Ok((store_id, names, ids))
        })
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid database."))??;
    let (store_id, sorted_names, store_ids) = removed;
    cx.with_idb_state(upgrade_tx, |state| {
        if let IdbTargetState::Transaction {
            store_names,
            store_ids: tx_ids,
            ..
        } = state
        {
            *store_names = sorted_names;
            *tx_ids = store_ids;
        }
    });
    if let Some(handle) = cx.idb_tx_find_store(upgrade_tx, store_id) {
        cx.with_idb_object_store(handle, |st| {
            st.deleted = true;
            st.index_names.clear();
        });
    }
    if let Some(source) = source_from_op_ids(op, scope_id, loader) {
        send_submit_op_from_op(
            op,
            source,
            transaction_id,
            0,
            IdbWireOp::DeleteObjectStore { store_id },
            Vec::new(),
        );
    }
    Ok(())
}

fn require_active_versionchange<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    tx: Gc<'gc, EventTargetImpl>,
    prefix: &str,
) -> Result<(u64, u64, u64), ApiError> {
    cx.with_idb_state(tx, |state| {
        let IdbTargetState::Transaction {
            transaction_id,
            scope_id,
            loader,
            mode,
            lifecycle,
            ..
        } = state
        else {
            return Err(dom_error(
                ExceptionName::InvalidState,
                "Invalid transaction.",
            ));
        };
        if *mode != IdbTxMode::VersionChange {
            return Err(dom_error(
                ExceptionName::InvalidState,
                format!("{prefix}: The transaction is not a version change transaction."),
            ));
        }
        if *lifecycle != IdbTxLifecycle::Active {
            return Err(dom_error(
                ExceptionName::TransactionInactive,
                format!("{prefix}: The transaction is not active."),
            ));
        }
        Ok((*transaction_id, *scope_id, *loader))
    })
    .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid transaction."))?
}

pub(crate) fn transaction_object_store<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    name: &[u16],
) -> Result<Gc<'gc, IdbObjectStore>, ApiError> {
    let (mode, allowed_ids) = cx
        .with_idb_state(this, |state| {
            let IdbTargetState::Transaction {
                mode,
                lifecycle,
                store_ids,
                ..
            } = state
            else {
                return Err(dom_error(ExceptionName::InvalidState, "Invalid transaction."));
            };
            if *lifecycle == IdbTxLifecycle::Finished {
                return Err(dom_error(
                    ExceptionName::InvalidState,
                    "Failed to execute 'objectStore' on 'IDBTransaction': The transaction has finished.",
                ));
            }
            Ok((*mode, store_ids.clone()))
        })
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid transaction."))??;
    let Some(db) = cx.idb_target_db(this) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Invalid transaction.",
        ));
    };
    let meta = cx
        .with_idb_state(db, |state| {
            let IdbTargetState::Database { stores, .. } = state else {
                return None;
            };
            stores
                .iter()
                .find(|s| {
                    s.name.as_slice() == name
                        && (mode == IdbTxMode::VersionChange || allowed_ids.contains(&s.id))
                })
                .cloned()
        })
        .flatten()
        .ok_or_else(|| {
            dom_error(
                ExceptionName::NotFound,
                "Failed to execute 'objectStore' on 'IDBTransaction': The specified object store was not found.",
            )
        })?;
    if let Some(existing) = cx.idb_tx_find_store(this, meta.id) {
        return Ok(existing);
    }
    let mut index_names: Vec<Vec<u16>> = meta.indexes.into_iter().map(|i| i.name).collect();
    index_names.sort();
    let handle = cx.create_idb_object_store(
        this,
        IdbObjectStoreState {
            store_id: meta.id,
            name: meta.name,
            key_path_blob: meta.key_path_blob,
            auto_increment: meta.auto_increment,
            index_names,
            deleted: false,
            created_in_upgrade: false,
        },
    );
    cx.idb_tx_register_store(this, handle);
    Ok(handle)
}

pub(crate) fn object_store_name<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
) -> Result<Vec<u16>, ApiError> {
    Ok(cx
        .with_idb_object_store(this, |st| st.name.clone())
        .unwrap_or_default())
}

pub(crate) fn object_store_set_name<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
    new_name: &[u16],
) -> Result<(), ApiError> {
    let Some(tx) = cx.idb_object_store_transaction(this) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Invalid object store.",
        ));
    };
    let (is_upgrade, lifecycle, transaction_id, scope_id, loader) = cx
        .with_idb_state(tx, |state| match state {
            IdbTargetState::Transaction {
                mode,
                lifecycle,
                transaction_id,
                scope_id,
                loader,
                ..
            } => (
                *mode == IdbTxMode::VersionChange,
                *lifecycle,
                *transaction_id,
                *scope_id,
                *loader,
            ),
            _ => (false, IdbTxLifecycle::Finished, 0, 0, 0),
        })
        .unwrap_or((false, IdbTxLifecycle::Finished, 0, 0, 0));
    if !is_upgrade {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to set the 'name' property on 'IDBObjectStore': The object store's transaction is not an upgrade transaction.",
        ));
    }
    let (store_id, deleted, current_name) = cx
        .with_idb_object_store(this, |st| (st.store_id, st.deleted, st.name.clone()))
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid object store."))?;
    if deleted {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to set the 'name' property on 'IDBObjectStore': The object store has been deleted.",
        ));
    }
    if lifecycle != IdbTxLifecycle::Active {
        return Err(dom_error(
            ExceptionName::TransactionInactive,
            "Failed to set the 'name' property on 'IDBObjectStore': The transaction is not active.",
        ));
    }
    if current_name.as_slice() == new_name {
        return Ok(());
    }
    if new_name.len() > MAX_IDB_NAME_UTF16_UNITS {
        return Err(quota_exceeded_error());
    }
    let Some(db) = cx.idb_target_db(tx) else {
        return Err(dom_error(ExceptionName::InvalidState, "Invalid database."));
    };
    let new_vec = new_name.to_vec();
    let updated_names = cx
        .with_idb_state(db, |state| {
            let IdbTargetState::Database { stores, .. } = state else {
                return Err(dom_error(ExceptionName::InvalidState, "Invalid database."));
            };
            if stores.iter().any(|s| s.id != store_id && s.name == new_vec) {
                return Err(dom_error(
                    ExceptionName::Constraint,
                    "Failed to set the 'name' property on 'IDBObjectStore': An object store with the specified name already exists.",
                ));
            }
            let Some(entry) = stores.iter_mut().find(|s| s.id == store_id) else {
                return Err(dom_error(
                    ExceptionName::InvalidState,
                    "Failed to set the 'name' property on 'IDBObjectStore': The object store has been deleted.",
                ));
            };
            entry.name = new_vec.clone();
            stores.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(stores.iter().map(|s| s.name.clone()).collect::<Vec<_>>())
        })
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid database."))??;
    cx.with_idb_object_store(this, |st| {
        st.name = new_vec.clone();
    });
    cx.with_idb_state(tx, |state| {
        if let IdbTargetState::Transaction { store_names, .. } = state {
            *store_names = updated_names;
        }
    });
    if let Some(source) = source_from_op_ids(op, scope_id, loader) {
        send_submit_op_from_op(
            op,
            source,
            transaction_id,
            0,
            IdbWireOp::RenameObjectStore {
                store_id,
                new_name: IdbString(new_vec),
            },
            Vec::new(),
        );
    }
    Ok(())
}

pub(crate) fn object_store_key_path<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
) -> Result<IdbKeyPathOwner, ApiError> {
    Ok(IdbKeyPathOwner::Store(Persistent::new(cx.gc, this)))
}

pub(crate) fn object_store_index_names<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
) -> Result<Gc<'gc, DomStringList>, ApiError> {
    let names = cx
        .with_idb_object_store(this, |st| st.index_names.clone())
        .unwrap_or_default();
    Ok(cx.create_dom_string_list(names))
}

pub(crate) fn object_store_transaction<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    cx.idb_object_store_transaction(this)
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid object store."))
}

pub(crate) fn object_store_auto_increment<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
) -> Result<bool, ApiError> {
    Ok(cx
        .with_idb_object_store(this, |st| st.auto_increment)
        .unwrap_or(false))
}

struct StoreTxContext<'gc> {
    store_id: i64,
    tx: Gc<'gc, EventTargetImpl>,
    context: Gc<'gc, ExecutionContext>,
    transaction_id: u64,
    scope_id: u64,
    loader: u64,
}

fn check_store_request_preconditions<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    store: Gc<'gc, IdbObjectStore>,
    require_write: bool,
    method: &str,
) -> Result<StoreTxContext<'gc>, ApiError> {
    let (store_id, deleted) = cx
        .with_idb_object_store(store, |st| (st.store_id, st.deleted))
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid object store."))?;
    if deleted {
        return Err(dom_error(
            ExceptionName::InvalidState,
            format!(
                "Failed to execute '{method}' on 'IDBObjectStore': The object store has been deleted."
            ),
        ));
    }
    let Some(tx) = cx.idb_object_store_transaction(store) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Invalid object store.",
        ));
    };
    let Some(context) = cx.idb_target_context(tx) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Invalid transaction.",
        ));
    };
    let (transaction_id, scope_id, loader) = cx
        .with_idb_state(tx, |state| {
            let IdbTargetState::Transaction {
                transaction_id,
                scope_id,
                loader,
                mode,
                lifecycle,
                ..
            } = state
            else {
                return Err(dom_error(ExceptionName::InvalidState, "Invalid transaction."));
            };
            if *lifecycle != IdbTxLifecycle::Active {
                return Err(dom_error(
                    ExceptionName::TransactionInactive,
                    format!("Failed to execute '{method}' on 'IDBObjectStore': The transaction is not active."),
                ));
            }
            if require_write && *mode == IdbTxMode::ReadOnly {
                return Err(dom_error(
                    ExceptionName::ReadOnly,
                    format!("Failed to execute '{method}' on 'IDBObjectStore': The transaction is read-only."),
                ));
            }
            Ok((*transaction_id, *scope_id, *loader))
        })
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid transaction."))??;
    Ok(StoreTxContext {
        store_id,
        tx,
        context,
        transaction_id,
        scope_id,
        loader,
    })
}

enum ReqSource<'gc> {
    Store(Gc<'gc, IdbObjectStore>),
    Index(Gc<'gc, IdbIndex>),
    Cursor(Gc<'gc, IdbCursor>),
}

fn mark_store_has_writes<'gc>(cx: &dom::Cx<'_, 'gc>, tx: Gc<'gc, EventTargetImpl>, store_id: i64) {
    let Some(db) = cx.idb_target_db(tx) else {
        return;
    };
    cx.with_idb_state(db, |state| {
        if let IdbTargetState::Database { stores, .. } = state
            && let Some(entry) = stores.iter_mut().find(|s| s.id == store_id)
        {
            entry.has_writes = true;
        }
    });
}

fn enqueue_request<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    req_source: ReqSource<'gc>,
    info: StoreTxContext<'gc>,
    wire_op: IdbWireOp,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    enqueue_request_with_blobs(op, cx, req_source, info, wire_op, Vec::new())
}

fn enqueue_request_with_blobs<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    req_source: ReqSource<'gc>,
    info: StoreTxContext<'gc>,
    wire_op: IdbWireOp,
    blobs: Vec<dom::BlobData>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let Some(source) = source_from_op_ids(op, info.scope_id, info.loader) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "The transaction is no longer attached to an active scope.",
        ));
    };
    let request_id = op.next_idb_id();
    let request = cx.create_idb_target(
        IdbTargetKind::Request,
        info.context,
        IdbTargetState::Request {
            request_id,
            ready_state: IdbReadyState::Pending,
            error: None,
            result_kind: IdbRequestResultKind::Undefined,
            is_open_request: false,
        },
    );
    cx.set_idb_target_db(request, cx.idb_target_db(info.tx));
    cx.set_idb_target_transaction(request, Some(info.tx));
    cx.set_idb_event_parent(request, Some(info.tx));
    match req_source {
        ReqSource::Store(store) => cx.set_idb_request_source_store(request, Some(store)),
        ReqSource::Index(index) => cx.set_idb_request_source_index(request, Some(index)),
        ReqSource::Cursor(cursor) => cx.set_idb_request_source_cursor(request, Some(cursor)),
    }
    cx.idb_register_request(info.context, request);
    cx.idb_tx_push_request(info.tx, request);
    cx.with_idb_state(info.tx, |state| {
        if let IdbTargetState::Transaction {
            pending_requests, ..
        } = state
        {
            *pending_requests = pending_requests.saturating_add(1);
        }
    });
    send_submit_op_from_op(op, source, info.transaction_id, request_id, wire_op, blobs);
    Ok(request)
}

fn map_put_failure(interface: &str, method: &str, failure: IdbPutFailure) -> ApiError {
    match failure {
        IdbPutFailure::Deleted => dom_error(
            ExceptionName::InvalidState,
            format!(
                "Failed to execute '{method}' on '{interface}': The source or object store has been deleted."
            ),
        ),
        IdbPutFailure::Inactive => dom_error(
            ExceptionName::TransactionInactive,
            format!(
                "Failed to execute '{method}' on '{interface}': The transaction is not active."
            ),
        ),
        IdbPutFailure::ReadOnly => dom_error(
            ExceptionName::ReadOnly,
            format!("Failed to execute '{method}' on '{interface}': The transaction is read-only."),
        ),
        IdbPutFailure::InvalidState(msg) => dom_error(
            ExceptionName::InvalidState,
            format!("Failed to execute '{method}' on '{interface}': {msg}"),
        ),
        IdbPutFailure::Data(msg) => dom_error(
            ExceptionName::Data,
            format!("Failed to execute '{method}' on '{interface}': {msg}"),
        ),
        IdbPutFailure::PayloadTooLarge => dom_error(
            ExceptionName::QuotaExceeded,
            "The serialized IndexedDB payload exceeds the size limit.",
        ),
    }
}

fn object_store_write<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
    input: Result<&IdbPreparedPut, IdbPutFailure>,
    no_overwrite: bool,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let method = if no_overwrite { "add" } else { "put" };
    let prepared = input.map_err(|failure| map_put_failure("IDBObjectStore", method, failure))?;
    // Re-check preconditions because JS getters during `StructuredSerializeForStorage`
    // may have deleted the object store or aborted the transaction.
    let info = check_store_request_preconditions(cx, this, true, method)?;
    let store_id = info.store_id;
    mark_store_has_writes(cx, info.tx, store_id);
    enqueue_request_with_blobs(
        op,
        cx,
        ReqSource::Store(this),
        info,
        IdbWireOp::Put {
            store_id,
            key: prepared.key.clone(),
            value: prepared.value.clone(),
            blobs: Vec::new(),
            index_keys: prepared.index_keys.clone(),
            no_overwrite,
        },
        prepared.blobs.clone(),
    )
}

pub(crate) fn object_store_put<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
    input: Result<&IdbPreparedPut, IdbPutFailure>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    object_store_write(op, cx, this, input, false)
}

pub(crate) fn object_store_add<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
    input: Result<&IdbPreparedPut, IdbPutFailure>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    object_store_write(op, cx, this, input, true)
}

fn require_query_on(
    query: Result<&WireKeyRange, ()>,
    interface: &str,
    method: &str,
) -> Result<WireKeyRange, ApiError> {
    let range = query.cloned().map_err(|()| {
        dom_error(
            ExceptionName::Data,
            format!("Failed to execute '{method}' on '{interface}': The parameter is not a valid key or key range."),
        )
    })?;
    if !range.is_within_ipc_limit() {
        return Err(quota_exceeded_error());
    }
    Ok(range)
}

fn parse_cursor_direction(
    direction: Option<&str>,
    interface: &str,
    method: &str,
) -> Result<(IdbCursorDir, IdbCursorDirection), ApiError> {
    match direction.unwrap_or("next") {
        "next" => Ok((IdbCursorDir::Next, IdbCursorDirection::Next)),
        "nextunique" => Ok((IdbCursorDir::NextUnique, IdbCursorDirection::NextUnique)),
        "prev" => Ok((IdbCursorDir::Prev, IdbCursorDirection::Prev)),
        "prevunique" => Ok((IdbCursorDir::PrevUnique, IdbCursorDirection::PrevUnique)),
        other => Err(ApiError::type_error(format!(
            "Failed to execute '{method}' on '{interface}': The direction provided ('{other}') is not one of 'next', 'nextunique', 'prev', or 'prevunique'."
        ))),
    }
}

fn dir_to_wire(dir: IdbCursorDir) -> IdbCursorDirection {
    match dir {
        IdbCursorDir::Next => IdbCursorDirection::Next,
        IdbCursorDir::NextUnique => IdbCursorDirection::NextUnique,
        IdbCursorDir::Prev => IdbCursorDirection::Prev,
        IdbCursorDir::PrevUnique => IdbCursorDirection::PrevUnique,
    }
}

pub(crate) fn object_store_delete<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
    query: Result<&WireKeyRange, ()>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let info = check_store_request_preconditions(cx, this, true, "delete")?;
    let range = require_query_on(query, "IDBObjectStore", "delete")?;
    let store_id = info.store_id;
    enqueue_request(
        op,
        cx,
        ReqSource::Store(this),
        info,
        IdbWireOp::Delete { store_id, range },
    )
}

pub(crate) fn object_store_clear<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let info = check_store_request_preconditions(cx, this, true, "clear")?;
    let store_id = info.store_id;
    enqueue_request(
        op,
        cx,
        ReqSource::Store(this),
        info,
        IdbWireOp::Clear { store_id },
    )
}

pub(crate) fn object_store_get<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
    query: Result<&WireKeyRange, ()>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let info = check_store_request_preconditions(cx, this, false, "get")?;
    let range = require_query_on(query, "IDBObjectStore", "get")?;
    let source = IdbWireQuerySource::ObjectStore {
        store_id: info.store_id,
    };
    enqueue_request(
        op,
        cx,
        ReqSource::Store(this),
        info,
        IdbWireOp::Get { source, range },
    )
}

pub(crate) fn object_store_get_key<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
    query: Result<&WireKeyRange, ()>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let info = check_store_request_preconditions(cx, this, false, "getKey")?;
    let range = require_query_on(query, "IDBObjectStore", "getKey")?;
    let source = IdbWireQuerySource::ObjectStore {
        store_id: info.store_id,
    };
    enqueue_request(
        op,
        cx,
        ReqSource::Store(this),
        info,
        IdbWireOp::GetKey { source, range },
    )
}

pub(crate) fn object_store_get_all<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
    query: Result<&WireKeyRange, ()>,
    count: Option<u32>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let info = check_store_request_preconditions(cx, this, false, "getAll")?;
    let range = require_query_on(query, "IDBObjectStore", "getAll")?;
    let source = IdbWireQuerySource::ObjectStore {
        store_id: info.store_id,
    };
    enqueue_request(
        op,
        cx,
        ReqSource::Store(this),
        info,
        IdbWireOp::GetAll {
            source,
            range,
            count,
        },
    )
}

pub(crate) fn object_store_get_all_keys<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
    query: Result<&WireKeyRange, ()>,
    count: Option<u32>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let info = check_store_request_preconditions(cx, this, false, "getAllKeys")?;
    let range = require_query_on(query, "IDBObjectStore", "getAllKeys")?;
    let source = IdbWireQuerySource::ObjectStore {
        store_id: info.store_id,
    };
    enqueue_request(
        op,
        cx,
        ReqSource::Store(this),
        info,
        IdbWireOp::GetAllKeys {
            source,
            range,
            count,
        },
    )
}

pub(crate) fn object_store_count<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
    query: Result<&WireKeyRange, ()>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let info = check_store_request_preconditions(cx, this, false, "count")?;
    let range = require_query_on(query, "IDBObjectStore", "count")?;
    let source = IdbWireQuerySource::ObjectStore {
        store_id: info.store_id,
    };
    enqueue_request(
        op,
        cx,
        ReqSource::Store(this),
        info,
        IdbWireOp::Count { source, range },
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "shared openCursor/openKeyCursor helper for both IDBObjectStore and IDBIndex"
)]
fn enqueue_open_cursor<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    store: Gc<'gc, IdbObjectStore>,
    index: Option<(Gc<'gc, IdbIndex>, i64)>,
    info: StoreTxContext<'gc>,
    range: WireKeyRange,
    dom_dir: IdbCursorDir,
    wire_dir: IdbCursorDirection,
    key_only: bool,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let (store_auto_increment, store_key_path_blob) = cx
        .with_idb_object_store(store, |st| (st.auto_increment, st.key_path_blob.clone()))
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid object store."))?;
    let cursor_id = op.next_idb_id();
    let (req_source, wire_source, index_id, index_gc) = match index {
        Some((idx_gc, idx_id)) => (
            ReqSource::Index(idx_gc),
            IdbWireQuerySource::Index {
                store_id: info.store_id,
                index_id: idx_id,
            },
            Some(idx_id),
            Some(idx_gc),
        ),
        None => (
            ReqSource::Store(store),
            IdbWireQuerySource::ObjectStore {
                store_id: info.store_id,
            },
            None,
            None,
        ),
    };
    let tx = info.tx;
    let store_id = info.store_id;
    let request = enqueue_request(
        op,
        cx,
        req_source,
        info,
        IdbWireOp::OpenCursor {
            cursor_id,
            source: wire_source,
            range,
            direction: wire_dir,
            key_only,
        },
    )?;
    let cursor = cx.create_idb_cursor(
        tx,
        request,
        store,
        index_gc,
        IdbCursorState {
            cursor_id,
            store_id,
            index_id,
            direction: dom_dir,
            key_only,
            got_value: false,
            key_bytes: Vec::new(),
            primary_key_bytes: Vec::new(),
            value: None,
            store_auto_increment,
            store_key_path_blob,
        },
    );
    cx.set_idb_request_cursor(request, Some(cursor));
    Ok(request)
}

pub(crate) fn object_store_open_cursor<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
    query: Result<&WireKeyRange, ()>,
    direction: Option<&str>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let (dom_dir, wire_dir) = parse_cursor_direction(direction, "IDBObjectStore", "openCursor")?;
    let info = check_store_request_preconditions(cx, this, false, "openCursor")?;
    let range = require_query_on(query, "IDBObjectStore", "openCursor")?;
    enqueue_open_cursor(op, cx, this, None, info, range, dom_dir, wire_dir, false)
}

pub(crate) fn object_store_open_key_cursor<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
    query: Result<&WireKeyRange, ()>,
    direction: Option<&str>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let (dom_dir, wire_dir) = parse_cursor_direction(direction, "IDBObjectStore", "openKeyCursor")?;
    let info = check_store_request_preconditions(cx, this, false, "openKeyCursor")?;
    let range = require_query_on(query, "IDBObjectStore", "openKeyCursor")?;
    enqueue_open_cursor(op, cx, this, None, info, range, dom_dir, wire_dir, true)
}

fn read_tx_upgrade_info<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    tx: Gc<'gc, EventTargetImpl>,
) -> (bool, IdbTxLifecycle, u64, u64, u64) {
    cx.with_idb_state(tx, |state| match state {
        IdbTargetState::Transaction {
            mode,
            lifecycle,
            transaction_id,
            scope_id,
            loader,
            ..
        } => (
            *mode == IdbTxMode::VersionChange,
            *lifecycle,
            *transaction_id,
            *scope_id,
            *loader,
        ),
        _ => (false, IdbTxLifecycle::Finished, 0, 0, 0),
    })
    .unwrap_or((false, IdbTxLifecycle::Finished, 0, 0, 0))
}

pub(crate) fn object_store_create_index<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
    name: &[u16],
    key_path: &IdbKeyPath,
    options: &IDBIndexParameters,
) -> Result<Gc<'gc, IdbIndex>, ApiError> {
    let Some(tx) = cx.idb_object_store_transaction(this) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Invalid object store.",
        ));
    };
    let (is_upgrade, lifecycle, transaction_id, scope_id, loader) = read_tx_upgrade_info(cx, tx);
    if !is_upgrade {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'createIndex' on 'IDBObjectStore': The database is not running a version change transaction.",
        ));
    }
    let (store_id, deleted, store_auto_increment, store_key_path_blob) = cx
        .with_idb_object_store(this, |st| {
            (
                st.store_id,
                st.deleted,
                st.auto_increment,
                st.key_path_blob.clone(),
            )
        })
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid object store."))?;
    if deleted {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'createIndex' on 'IDBObjectStore': The object store has been deleted.",
        ));
    }
    if lifecycle != IdbTxLifecycle::Active {
        return Err(dom_error(
            ExceptionName::TransactionInactive,
            "Failed to execute 'createIndex' on 'IDBObjectStore': The transaction is not active.",
        ));
    }
    if !key_path.is_valid() {
        return Err(dom_error(
            ExceptionName::Syntax,
            "Failed to execute 'createIndex' on 'IDBObjectStore': The keyPath argument contains an invalid key path.",
        ));
    }
    if name.len() > MAX_IDB_NAME_UTF16_UNITS || !key_path.is_within_bounds() {
        return Err(quota_exceeded_error());
    }
    let key_path_blob = key_path.encode_blob().map_err(|_| {
        dom_error(
            ExceptionName::Syntax,
            "Failed to execute 'createIndex' on 'IDBObjectStore': The keyPath argument contains an invalid key path.",
        )
    })?;
    let unique = options.unique;
    let multi_entry = options.multiEntry;
    let Some(db) = cx.idb_target_db(tx) else {
        return Err(dom_error(ExceptionName::InvalidState, "Invalid database."));
    };
    let name_vec = name.to_vec();
    let (index_id, sorted_index_names, needs_backfill) = cx
        .with_idb_state(db, |state| {
            let IdbTargetState::Database {
                next_index_id,
                stores,
                ..
            } = state
            else {
                return Err(dom_error(ExceptionName::InvalidState, "Invalid database."));
            };
            let Some(store_meta) = stores.iter_mut().find(|s| s.id == store_id) else {
                return Err(dom_error(
                    ExceptionName::InvalidState,
                    "Failed to execute 'createIndex' on 'IDBObjectStore': The object store has been deleted.",
                ));
            };
            if store_meta.indexes.iter().any(|idx| idx.name == name_vec) {
                return Err(dom_error(
                    ExceptionName::Constraint,
                    "Failed to execute 'createIndex' on 'IDBObjectStore': An index with the specified name already exists.",
                ));
            }
            if multi_entry && matches!(key_path, IdbKeyPath::Sequence(_)) {
                return Err(dom_error(
                    ExceptionName::InvalidAccess,
                    "Failed to execute 'createIndex' on 'IDBObjectStore': The keyPath argument was an array and the multiEntry option is true.",
                ));
            }
            let index_id = *next_index_id;
            let bumped = index_id.checked_add(1).ok_or_else(|| {
                dom_error(
                    ExceptionName::Data,
                    "Failed to execute 'createIndex' on 'IDBObjectStore': Index id overflow.",
                )
            })?;
            *next_index_id = bumped;
            store_meta.indexes.push(IdbIndexMeta {
                id: index_id,
                name: name_vec.clone(),
                key_path_blob: key_path_blob.clone(),
                unique,
                multi_entry,
            });
            store_meta.indexes.sort_by(|a, b| a.name.cmp(&b.name));
            let names: Vec<Vec<u16>> = store_meta.indexes.iter().map(|i| i.name.clone()).collect();
            Ok((index_id, names, store_meta.has_writes))
        })
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid database."))??;
    cx.with_idb_object_store(this, |st| {
        st.index_names = sorted_index_names;
    });
    if let Some(source) = source_from_op_ids(op, scope_id, loader) {
        send_submit_op_from_op(
            op,
            source,
            transaction_id,
            0,
            IdbWireOp::CreateIndex {
                store_id,
                index_id,
                name: IdbString(name_vec.clone()),
                key_path: key_path.clone(),
                unique,
                multi_entry,
            },
            Vec::new(),
        );
        if needs_backfill {
            let scan_request_id = op.next_idb_id();
            cx.with_idb_state(tx, |state| {
                if let IdbTargetState::Transaction {
                    pending_requests,
                    pending_backfills,
                    ..
                } = state
                {
                    *pending_requests = pending_requests.saturating_add(1);
                    pending_backfills.push(IdbPendingBackfill {
                        request_id: scan_request_id,
                        store_id,
                        index_id,
                        index_key_path_blob: key_path_blob.clone(),
                        multi_entry,
                        store_auto_increment,
                        store_key_path_blob,
                    });
                }
            });
            send_submit_op_from_op(
                op,
                source,
                transaction_id,
                scan_request_id,
                IdbWireOp::ScanStoreRecords { store_id },
                Vec::new(),
            );
        }
    }
    let handle = cx.create_idb_index(
        this,
        IdbIndexState {
            index_id,
            store_id,
            name: name_vec,
            key_path_blob,
            unique,
            multi_entry,
            deleted: false,
            created_in_upgrade: true,
        },
    );
    cx.idb_store_register_index(this, handle);
    Ok(handle)
}

pub(crate) fn object_store_delete_index<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
    name: &[u16],
) -> Result<(), ApiError> {
    let Some(tx) = cx.idb_object_store_transaction(this) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Invalid object store.",
        ));
    };
    let (is_upgrade, lifecycle, transaction_id, scope_id, loader) = read_tx_upgrade_info(cx, tx);
    if !is_upgrade {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'deleteIndex' on 'IDBObjectStore': The database is not running a version change transaction.",
        ));
    }
    let (store_id, deleted) = cx
        .with_idb_object_store(this, |st| (st.store_id, st.deleted))
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid object store."))?;
    if deleted {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'deleteIndex' on 'IDBObjectStore': The object store has been deleted.",
        ));
    }
    if lifecycle != IdbTxLifecycle::Active {
        return Err(dom_error(
            ExceptionName::TransactionInactive,
            "Failed to execute 'deleteIndex' on 'IDBObjectStore': The transaction is not active.",
        ));
    }
    let Some(db) = cx.idb_target_db(tx) else {
        return Err(dom_error(ExceptionName::InvalidState, "Invalid database."));
    };
    let (index_id, sorted_index_names) = cx
        .with_idb_state(db, |state| {
            let IdbTargetState::Database { stores, .. } = state else {
                return Err(dom_error(ExceptionName::InvalidState, "Invalid database."));
            };
            let Some(store_meta) = stores.iter_mut().find(|s| s.id == store_id) else {
                return Err(dom_error(
                    ExceptionName::InvalidState,
                    "Failed to execute 'deleteIndex' on 'IDBObjectStore': The object store has been deleted.",
                ));
            };
            let Some(pos) = store_meta
                .indexes
                .iter()
                .position(|idx| idx.name.as_slice() == name)
            else {
                return Err(dom_error(
                    ExceptionName::NotFound,
                    "Failed to execute 'deleteIndex' on 'IDBObjectStore': The specified index was not found.",
                ));
            };
            let index_id = store_meta.indexes.remove(pos).id;
            let names: Vec<Vec<u16>> = store_meta.indexes.iter().map(|i| i.name.clone()).collect();
            Ok((index_id, names))
        })
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid database."))??;
    cx.with_idb_object_store(this, |st| {
        st.index_names = sorted_index_names;
    });
    if let Some(handle) = cx.idb_store_find_index(this, index_id) {
        cx.with_idb_index(handle, |st| {
            st.deleted = true;
        });
    }
    if let Some(source) = source_from_op_ids(op, scope_id, loader) {
        send_submit_op_from_op(
            op,
            source,
            transaction_id,
            0,
            IdbWireOp::DeleteIndex { store_id, index_id },
            Vec::new(),
        );
    }
    Ok(())
}

pub(crate) fn object_store_index<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbObjectStore>,
    name: &[u16],
) -> Result<Gc<'gc, IdbIndex>, ApiError> {
    let (store_id, deleted) = cx
        .with_idb_object_store(this, |st| (st.store_id, st.deleted))
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid object store."))?;
    if deleted {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'index' on 'IDBObjectStore': The object store has been deleted.",
        ));
    }
    let Some(tx) = cx.idb_object_store_transaction(this) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Invalid object store.",
        ));
    };
    let finished = cx
        .with_idb_state(tx, |state| {
            matches!(
                state,
                IdbTargetState::Transaction {
                    lifecycle: IdbTxLifecycle::Finished,
                    ..
                }
            )
        })
        .unwrap_or(true);
    if finished {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'index' on 'IDBObjectStore': The transaction has finished.",
        ));
    }
    let Some(db) = cx.idb_target_db(tx) else {
        return Err(dom_error(ExceptionName::InvalidState, "Invalid database."));
    };
    let meta = cx
        .with_idb_state(db, |state| {
            let IdbTargetState::Database { stores, .. } = state else {
                return None;
            };
            stores
                .iter()
                .find(|s| s.id == store_id)?
                .indexes
                .iter()
                .find(|idx| idx.name.as_slice() == name)
                .cloned()
        })
        .flatten()
        .ok_or_else(|| {
            dom_error(
                ExceptionName::NotFound,
                "Failed to execute 'index' on 'IDBObjectStore': The specified index was not found.",
            )
        })?;
    if let Some(existing) = cx.idb_store_find_index(this, meta.id) {
        return Ok(existing);
    }
    let handle = cx.create_idb_index(
        this,
        IdbIndexState {
            index_id: meta.id,
            store_id,
            name: meta.name,
            key_path_blob: meta.key_path_blob,
            unique: meta.unique,
            multi_entry: meta.multi_entry,
            deleted: false,
            created_in_upgrade: false,
        },
    );
    cx.idb_store_register_index(this, handle);
    Ok(handle)
}

// --- IDBIndex ---

pub(crate) fn index_name<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbIndex>,
) -> Result<Vec<u16>, ApiError> {
    Ok(cx
        .with_idb_index(this, |st| st.name.clone())
        .unwrap_or_default())
}

pub(crate) fn index_set_name<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbIndex>,
    new_name: &[u16],
) -> Result<(), ApiError> {
    let Some(store) = cx.idb_index_object_store(this) else {
        return Err(dom_error(ExceptionName::InvalidState, "Invalid index."));
    };
    let Some(tx) = cx.idb_object_store_transaction(store) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Invalid object store.",
        ));
    };
    let (is_upgrade, lifecycle, transaction_id, scope_id, loader) = read_tx_upgrade_info(cx, tx);
    if !is_upgrade {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to set the 'name' property on 'IDBIndex': The index's transaction is not an upgrade transaction.",
        ));
    }
    let store_deleted = cx
        .with_idb_object_store(store, |st| st.deleted)
        .unwrap_or(true);
    let (index_id, store_id, deleted, current_name) = cx
        .with_idb_index(this, |st| {
            (st.index_id, st.store_id, st.deleted, st.name.clone())
        })
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid index."))?;
    if deleted || store_deleted {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to set the 'name' property on 'IDBIndex': The index or its object store has been deleted.",
        ));
    }
    if lifecycle != IdbTxLifecycle::Active {
        return Err(dom_error(
            ExceptionName::TransactionInactive,
            "Failed to set the 'name' property on 'IDBIndex': The transaction is not active.",
        ));
    }
    if current_name.as_slice() == new_name {
        return Ok(());
    }
    if new_name.len() > MAX_IDB_NAME_UTF16_UNITS {
        return Err(quota_exceeded_error());
    }
    let Some(db) = cx.idb_target_db(tx) else {
        return Err(dom_error(ExceptionName::InvalidState, "Invalid database."));
    };
    let new_vec = new_name.to_vec();
    let updated_names = cx
        .with_idb_state(db, |state| {
            let IdbTargetState::Database { stores, .. } = state else {
                return Err(dom_error(ExceptionName::InvalidState, "Invalid database."));
            };
            let Some(store_meta) = stores.iter_mut().find(|s| s.id == store_id) else {
                return Err(dom_error(
                    ExceptionName::InvalidState,
                    "Failed to set the 'name' property on 'IDBIndex': The object store has been deleted.",
                ));
            };
            if store_meta
                .indexes
                .iter()
                .any(|idx| idx.id != index_id && idx.name == new_vec)
            {
                return Err(dom_error(
                    ExceptionName::Constraint,
                    "Failed to set the 'name' property on 'IDBIndex': An index with the specified name already exists.",
                ));
            }
            let Some(entry) = store_meta.indexes.iter_mut().find(|idx| idx.id == index_id) else {
                return Err(dom_error(
                    ExceptionName::InvalidState,
                    "Failed to set the 'name' property on 'IDBIndex': The index has been deleted.",
                ));
            };
            entry.name = new_vec.clone();
            store_meta.indexes.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(store_meta
                .indexes
                .iter()
                .map(|i| i.name.clone())
                .collect::<Vec<_>>())
        })
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid database."))??;
    cx.with_idb_index(this, |st| {
        st.name = new_vec.clone();
    });
    cx.with_idb_object_store(store, |st| {
        st.index_names = updated_names;
    });
    if let Some(source) = source_from_op_ids(op, scope_id, loader) {
        send_submit_op_from_op(
            op,
            source,
            transaction_id,
            0,
            IdbWireOp::RenameIndex {
                store_id,
                index_id,
                new_name: IdbString(new_vec),
            },
            Vec::new(),
        );
    }
    Ok(())
}

pub(crate) fn index_object_store<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbIndex>,
) -> Result<Gc<'gc, IdbObjectStore>, ApiError> {
    cx.idb_index_object_store(this)
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid index."))
}

pub(crate) fn index_key_path<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbIndex>,
) -> Result<IdbKeyPathOwner, ApiError> {
    Ok(IdbKeyPathOwner::Index(Persistent::new(cx.gc, this)))
}

pub(crate) fn index_multi_entry<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbIndex>,
) -> Result<bool, ApiError> {
    Ok(cx
        .with_idb_index(this, |st| st.multi_entry)
        .unwrap_or(false))
}

pub(crate) fn index_unique<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbIndex>,
) -> Result<bool, ApiError> {
    Ok(cx.with_idb_index(this, |st| st.unique).unwrap_or(false))
}

fn check_index_request_preconditions<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    index: Gc<'gc, IdbIndex>,
    method: &str,
) -> Result<(Gc<'gc, IdbObjectStore>, i64, StoreTxContext<'gc>), ApiError> {
    let (index_id, deleted) = cx
        .with_idb_index(index, |st| (st.index_id, st.deleted))
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid index."))?;
    let Some(store) = cx.idb_index_object_store(index) else {
        return Err(dom_error(ExceptionName::InvalidState, "Invalid index."));
    };
    let (store_id, store_deleted) = cx
        .with_idb_object_store(store, |st| (st.store_id, st.deleted))
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid object store."))?;
    if deleted || store_deleted {
        return Err(dom_error(
            ExceptionName::InvalidState,
            format!(
                "Failed to execute '{method}' on 'IDBIndex': The index or its object store has been deleted."
            ),
        ));
    }
    let Some(tx) = cx.idb_object_store_transaction(store) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Invalid object store.",
        ));
    };
    let Some(context) = cx.idb_target_context(tx) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Invalid transaction.",
        ));
    };
    let (transaction_id, scope_id, loader) = cx
        .with_idb_state(tx, |state| {
            let IdbTargetState::Transaction {
                transaction_id,
                scope_id,
                loader,
                lifecycle,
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
                    ExceptionName::TransactionInactive,
                    format!(
                        "Failed to execute '{method}' on 'IDBIndex': The transaction is not active."
                    ),
                ));
            }
            Ok((*transaction_id, *scope_id, *loader))
        })
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid transaction."))??;
    Ok((
        store,
        index_id,
        StoreTxContext {
            store_id,
            tx,
            context,
            transaction_id,
            scope_id,
            loader,
        },
    ))
}

pub(crate) fn index_get<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbIndex>,
    query: Result<&WireKeyRange, ()>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let (_, index_id, info) = check_index_request_preconditions(cx, this, "get")?;
    let range = require_query_on(query, "IDBIndex", "get")?;
    let source = IdbWireQuerySource::Index {
        store_id: info.store_id,
        index_id,
    };
    enqueue_request(
        op,
        cx,
        ReqSource::Index(this),
        info,
        IdbWireOp::Get { source, range },
    )
}

pub(crate) fn index_get_key<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbIndex>,
    query: Result<&WireKeyRange, ()>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let (_, index_id, info) = check_index_request_preconditions(cx, this, "getKey")?;
    let range = require_query_on(query, "IDBIndex", "getKey")?;
    let source = IdbWireQuerySource::Index {
        store_id: info.store_id,
        index_id,
    };
    enqueue_request(
        op,
        cx,
        ReqSource::Index(this),
        info,
        IdbWireOp::GetKey { source, range },
    )
}

pub(crate) fn index_get_all<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbIndex>,
    query: Result<&WireKeyRange, ()>,
    count: Option<u32>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let (_, index_id, info) = check_index_request_preconditions(cx, this, "getAll")?;
    let range = require_query_on(query, "IDBIndex", "getAll")?;
    let source = IdbWireQuerySource::Index {
        store_id: info.store_id,
        index_id,
    };
    enqueue_request(
        op,
        cx,
        ReqSource::Index(this),
        info,
        IdbWireOp::GetAll {
            source,
            range,
            count,
        },
    )
}

pub(crate) fn index_get_all_keys<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbIndex>,
    query: Result<&WireKeyRange, ()>,
    count: Option<u32>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let (_, index_id, info) = check_index_request_preconditions(cx, this, "getAllKeys")?;
    let range = require_query_on(query, "IDBIndex", "getAllKeys")?;
    let source = IdbWireQuerySource::Index {
        store_id: info.store_id,
        index_id,
    };
    enqueue_request(
        op,
        cx,
        ReqSource::Index(this),
        info,
        IdbWireOp::GetAllKeys {
            source,
            range,
            count,
        },
    )
}

pub(crate) fn index_count<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbIndex>,
    query: Result<&WireKeyRange, ()>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let (_, index_id, info) = check_index_request_preconditions(cx, this, "count")?;
    let range = require_query_on(query, "IDBIndex", "count")?;
    let source = IdbWireQuerySource::Index {
        store_id: info.store_id,
        index_id,
    };
    enqueue_request(
        op,
        cx,
        ReqSource::Index(this),
        info,
        IdbWireOp::Count { source, range },
    )
}

pub(crate) fn index_open_cursor<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbIndex>,
    query: Result<&WireKeyRange, ()>,
    direction: Option<&str>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let (dom_dir, wire_dir) = parse_cursor_direction(direction, "IDBIndex", "openCursor")?;
    let (store, index_id, info) = check_index_request_preconditions(cx, this, "openCursor")?;
    let range = require_query_on(query, "IDBIndex", "openCursor")?;
    enqueue_open_cursor(
        op,
        cx,
        store,
        Some((this, index_id)),
        info,
        range,
        dom_dir,
        wire_dir,
        false,
    )
}

pub(crate) fn index_open_key_cursor<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbIndex>,
    query: Result<&WireKeyRange, ()>,
    direction: Option<&str>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let (dom_dir, wire_dir) = parse_cursor_direction(direction, "IDBIndex", "openKeyCursor")?;
    let (store, index_id, info) = check_index_request_preconditions(cx, this, "openKeyCursor")?;
    let range = require_query_on(query, "IDBIndex", "openKeyCursor")?;
    enqueue_open_cursor(
        op,
        cx,
        store,
        Some((this, index_id)),
        info,
        range,
        dom_dir,
        wire_dir,
        true,
    )
}

// --- IDBCursor / IDBCursorWithValue ---

pub(crate) fn cursor_source<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbCursor>,
) -> Result<IdbSourceObject, ApiError> {
    if let Some(index) = cx.idb_cursor_source_index(this) {
        return Ok(IdbSourceObject::Index(Persistent::new(cx.gc, index)));
    }
    let store = cx
        .idb_cursor_source_store(this)
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid cursor."))?;
    Ok(IdbSourceObject::Store(Persistent::new(cx.gc, store)))
}

pub(crate) fn cursor_direction<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbCursor>,
) -> Result<DomStr<'static>, ApiError> {
    let dir = cx
        .with_idb_cursor(this, |st| dir_to_wire(st.direction).as_str())
        .unwrap_or("next");
    Ok(DomStr::Fresh(dir.into()))
}

pub(crate) fn cursor_key<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbCursor>,
) -> Result<Persistent<IdbCursor>, ApiError> {
    Ok(Persistent::new(cx.gc, this))
}

pub(crate) fn cursor_primary_key<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbCursor>,
) -> Result<Persistent<IdbCursor>, ApiError> {
    Ok(Persistent::new(cx.gc, this))
}

pub(crate) fn cursor_request<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbCursor>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    cx.idb_cursor_request(this)
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid cursor."))
}

pub(crate) fn cursor_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbCursor>,
) -> Result<Persistent<IdbCursor>, ApiError> {
    Ok(Persistent::new(cx.gc, this))
}

fn is_cursor_source_deleted<'gc>(cx: &dom::Cx<'_, 'gc>, cursor: Gc<'gc, IdbCursor>) -> bool {
    let store_deleted = cx
        .idb_cursor_source_store(cursor)
        .and_then(|store| cx.with_idb_object_store(store, |st| st.deleted))
        .unwrap_or(true);
    let index_deleted = cx
        .idb_cursor_source_index(cursor)
        .and_then(|index| cx.with_idb_index(index, |st| st.deleted))
        .unwrap_or(false);
    store_deleted || index_deleted
}

struct CursorTxContext<'gc> {
    tx: Gc<'gc, EventTargetImpl>,
    request: Gc<'gc, EventTargetImpl>,
    context: Gc<'gc, ExecutionContext>,
    transaction_id: u64,
    scope_id: u64,
    loader: u64,
    cursor_id: u64,
    store_id: i64,
    is_index: bool,
    direction: IdbCursorDir,
    key_only: bool,
    got_value: bool,
    key_bytes: Vec<u8>,
    primary_key_bytes: Vec<u8>,
}

fn check_cursor_base<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    cursor: Gc<'gc, IdbCursor>,
    require_write: bool,
    method: &str,
) -> Result<CursorTxContext<'gc>, ApiError> {
    let Some(tx) = cx.idb_cursor_transaction(cursor) else {
        return Err(dom_error(ExceptionName::InvalidState, "Invalid cursor."));
    };
    let Some(request) = cx.idb_cursor_request(cursor) else {
        return Err(dom_error(ExceptionName::InvalidState, "Invalid cursor."));
    };
    let Some(context) = cx.idb_target_context(tx) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Invalid transaction.",
        ));
    };
    let (transaction_id, scope_id, loader) = cx
        .with_idb_state(tx, |state| {
            let IdbTargetState::Transaction {
                transaction_id,
                scope_id,
                loader,
                mode,
                lifecycle,
                ..
            } = state
            else {
                return Err(dom_error(ExceptionName::InvalidState, "Invalid transaction."));
            };
            if *lifecycle != IdbTxLifecycle::Active {
                return Err(dom_error(
                    ExceptionName::TransactionInactive,
                    format!("Failed to execute '{method}' on 'IDBCursor': The transaction is not active."),
                ));
            }
            if require_write && *mode == IdbTxMode::ReadOnly {
                return Err(dom_error(
                    ExceptionName::ReadOnly,
                    format!("Failed to execute '{method}' on 'IDBCursor': The transaction is read-only."),
                ));
            }
            Ok((*transaction_id, *scope_id, *loader))
        })
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid transaction."))??;
    if is_cursor_source_deleted(cx, cursor) {
        return Err(dom_error(
            ExceptionName::InvalidState,
            format!(
                "Failed to execute '{method}' on 'IDBCursor': The cursor's source or effective object store has been deleted."
            ),
        ));
    }
    let snapshot = cx
        .with_idb_cursor(cursor, |st| {
            (
                st.cursor_id,
                st.store_id,
                st.index_id.is_some(),
                st.direction,
                st.key_only,
                st.got_value,
                st.key_bytes.clone(),
                st.primary_key_bytes.clone(),
            )
        })
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid cursor."))?;
    Ok(CursorTxContext {
        tx,
        request,
        context,
        transaction_id,
        scope_id,
        loader,
        cursor_id: snapshot.0,
        store_id: snapshot.1,
        is_index: snapshot.2,
        direction: snapshot.3,
        key_only: snapshot.4,
        got_value: snapshot.5,
        key_bytes: snapshot.6,
        primary_key_bytes: snapshot.7,
    })
}

fn dispatch_cursor_step<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    cursor: Gc<'gc, IdbCursor>,
    info: CursorTxContext<'gc>,
    wire_op: IdbWireOp,
) -> Result<(), ApiError> {
    let Some(source) = source_from_op_ids(op, info.scope_id, info.loader) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "The transaction is no longer attached to an active scope.",
        ));
    };
    cx.with_idb_cursor(cursor, |st| {
        st.got_value = false;
    });
    let request_id = op.next_idb_id();
    cx.with_idb_state(info.request, |state| {
        if let IdbTargetState::Request {
            request_id: id_slot,
            ready_state,
            error,
            result_kind,
            ..
        } = state
        {
            *id_slot = request_id;
            *ready_state = IdbReadyState::Pending;
            *error = None;
            *result_kind = IdbRequestResultKind::Undefined;
        }
    });
    cx.set_idb_result_cached(info.request, false);
    cx.set_idb_error_cached(info.request, false);
    cx.set_idb_request_cursor(info.request, Some(cursor));
    cx.idb_register_request(info.context, info.request);
    cx.idb_tx_push_request(info.tx, info.request);
    cx.with_idb_state(info.tx, |state| {
        if let IdbTargetState::Transaction {
            pending_requests, ..
        } = state
        {
            *pending_requests = pending_requests.saturating_add(1);
        }
    });
    send_submit_op_from_op(
        op,
        source,
        info.transaction_id,
        request_id,
        wire_op,
        Vec::new(),
    );
    Ok(())
}

pub(crate) fn cursor_advance<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbCursor>,
    count: Option<u32>,
) -> Result<(), ApiError> {
    let Some(count) = count else {
        return Err(ApiError::type_error(
            "Failed to execute 'advance' on 'IDBCursor': Value is outside the 'unsigned long' value range.",
        ));
    };
    if count == 0 {
        return Err(ApiError::type_error(
            "Failed to execute 'advance' on 'IDBCursor': A count argument with value 0 (zero) was supplied, must be greater than 0.",
        ));
    }
    let info = check_cursor_base(cx, this, false, "advance")?;
    if !info.got_value {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'advance' on 'IDBCursor': The cursor is being iterated or has iterated past its end.",
        ));
    }
    let cursor_id = info.cursor_id;
    dispatch_cursor_step(
        op,
        cx,
        this,
        info,
        IdbWireOp::CursorAdvance { cursor_id, count },
    )
}

pub(crate) fn cursor_continue<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbCursor>,
    key: Option<Result<&EncodedIdbKey, ()>>,
) -> Result<(), ApiError> {
    let info = check_cursor_base(cx, this, false, "continue")?;
    if !info.got_value {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'continue' on 'IDBCursor': The cursor is being iterated or has iterated past its end.",
        ));
    }
    let target_key = match key {
        None => None,
        Some(Ok(encoded)) => {
            if encoded.as_bytes().len() > MAX_IPC_PAYLOAD_BYTES {
                return Err(quota_exceeded_error());
            }
            let ascending = matches!(
                info.direction,
                IdbCursorDir::Next | IdbCursorDir::NextUnique
            );
            let target = encoded.as_bytes();
            let current = info.key_bytes.as_slice();
            if (ascending && target <= current) || (!ascending && target >= current) {
                return Err(dom_error(
                    ExceptionName::Data,
                    "Failed to execute 'continue' on 'IDBCursor': The parameter is less than or equal to this cursor's position.",
                ));
            }
            Some(encoded.clone())
        }
        Some(Err(())) => {
            return Err(dom_error(
                ExceptionName::Data,
                "Failed to execute 'continue' on 'IDBCursor': The parameter is not a valid key.",
            ));
        }
    };
    let cursor_id = info.cursor_id;
    dispatch_cursor_step(
        op,
        cx,
        this,
        info,
        IdbWireOp::CursorContinue {
            cursor_id,
            key: target_key,
            primary_key: None,
        },
    )
}

pub(crate) fn cursor_continue_primary_key<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbCursor>,
    key: Result<&EncodedIdbKey, ()>,
    primary_key: Result<&EncodedIdbKey, ()>,
) -> Result<(), ApiError> {
    let info = check_cursor_base(cx, this, false, "continuePrimaryKey")?;
    if !info.is_index {
        return Err(dom_error(
            ExceptionName::InvalidAccess,
            "Failed to execute 'continuePrimaryKey' on 'IDBCursor': The cursor's source is not an index.",
        ));
    }
    if matches!(
        info.direction,
        IdbCursorDir::NextUnique | IdbCursorDir::PrevUnique
    ) {
        return Err(dom_error(
            ExceptionName::InvalidAccess,
            "Failed to execute 'continuePrimaryKey' on 'IDBCursor': The cursor's direction is not 'next' or 'prev'.",
        ));
    }
    if !info.got_value {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'continuePrimaryKey' on 'IDBCursor': The cursor is being iterated or has iterated past its end.",
        ));
    }
    let key = key.map_err(|()| {
        dom_error(
            ExceptionName::Data,
            "Failed to execute 'continuePrimaryKey' on 'IDBCursor': The key parameter is not a valid key.",
        )
    })?;
    let primary_key = primary_key.map_err(|()| {
        dom_error(
            ExceptionName::Data,
            "Failed to execute 'continuePrimaryKey' on 'IDBCursor': The primaryKey parameter is not a valid key.",
        )
    })?;
    if key
        .as_bytes()
        .len()
        .checked_add(primary_key.as_bytes().len())
        .is_none_or(|len| len > MAX_IPC_PAYLOAD_BYTES)
    {
        return Err(quota_exceeded_error());
    }
    let ascending = info.direction == IdbCursorDir::Next;
    let target_pair = (key.as_bytes(), primary_key.as_bytes());
    let current_pair = (info.key_bytes.as_slice(), info.primary_key_bytes.as_slice());
    if (ascending && target_pair <= current_pair) || (!ascending && target_pair >= current_pair) {
        return Err(dom_error(
            ExceptionName::Data,
            "Failed to execute 'continuePrimaryKey' on 'IDBCursor': The target position does not advance the cursor.",
        ));
    }
    let cursor_id = info.cursor_id;
    dispatch_cursor_step(
        op,
        cx,
        this,
        info,
        IdbWireOp::CursorContinue {
            cursor_id,
            key: Some(key.clone()),
            primary_key: Some(primary_key.clone()),
        },
    )
}

pub(crate) fn cursor_update<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbCursor>,
    input: Result<&IdbPreparedCursorUpdate, IdbPutFailure>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let prepared = input.map_err(|failure| map_put_failure("IDBCursor", "update", failure))?;
    // Re-check preconditions because JS getters during `StructuredSerializeForStorage`
    // may have aborted the transaction, deleted the source, or stepped the cursor.
    let info = check_cursor_base(cx, this, true, "update")?;
    if !info.got_value {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'update' on 'IDBCursor': The cursor is being iterated or has iterated past its end.",
        ));
    }
    if info.key_only {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'update' on 'IDBCursor': The cursor is a key cursor.",
        ));
    }
    mark_store_has_writes(cx, info.tx, info.store_id);
    let cursor_id = info.cursor_id;
    enqueue_request_with_blobs(
        op,
        cx,
        ReqSource::Cursor(this),
        StoreTxContext {
            store_id: info.store_id,
            tx: info.tx,
            context: info.context,
            transaction_id: info.transaction_id,
            scope_id: info.scope_id,
            loader: info.loader,
        },
        IdbWireOp::CursorUpdate {
            cursor_id,
            value: prepared.value.clone(),
            blobs: Vec::new(),
            index_keys: prepared.index_keys.clone(),
        },
        prepared.blobs.clone(),
    )
}

pub(crate) fn cursor_delete<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, IdbCursor>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let info = check_cursor_base(cx, this, true, "delete")?;
    if !info.got_value {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'delete' on 'IDBCursor': The cursor is being iterated or has iterated past its end.",
        ));
    }
    if info.key_only {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'delete' on 'IDBCursor': The cursor is a key cursor.",
        ));
    }
    let cursor_id = info.cursor_id;
    enqueue_request(
        op,
        cx,
        ReqSource::Cursor(this),
        StoreTxContext {
            store_id: info.store_id,
            tx: info.tx,
            context: info.context,
            transaction_id: info.transaction_id,
            scope_id: info.scope_id,
            loader: info.loader,
        },
        IdbWireOp::CursorDelete { cursor_id },
    )
}

/// Restores committed schema metadata when a `versionchange` transaction aborts
/// (idempotent once the upgrade snapshot has been taken). Per W3C IndexedDB 3.0
/// §5.5, pre-existing store handles revert to their prior name while stores
/// created inside the aborted upgrade retain their last assigned name.
fn revert_upgrade_metadata<'gc>(cx: &dom::Cx<'_, 'gc>, tx: Gc<'gc, EventTargetImpl>) {
    let Some(db) = cx.idb_target_db(tx) else {
        return;
    };
    let snapshot = cx
        .with_idb_state(db, |state| {
            let IdbTargetState::Database {
                version,
                next_store_id,
                next_index_id,
                stores,
                upgrade_snapshot,
                ..
            } = state
            else {
                return None;
            };
            let snap = upgrade_snapshot.take()?;
            *version = snap.old_version;
            *next_store_id = snap.next_store_id;
            *next_index_id = snap.next_index_id;
            *stores = snap.stores.clone();
            Some(snap)
        })
        .flatten();
    let Some(snap) = snapshot else {
        return;
    };
    let names: Vec<Vec<u16>> = snap.stores.iter().map(|s| s.name.clone()).collect();
    let ids: Vec<i64> = snap.stores.iter().map(|s| s.id).collect();
    cx.with_idb_state(tx, |state| {
        if let IdbTargetState::Transaction {
            store_names,
            store_ids,
            ..
        } = state
        {
            *store_names = names;
            *store_ids = ids;
        }
    });
    for handle in cx.idb_tx_stores(tx) {
        let store_id = cx.with_idb_object_store(handle, |st| {
            if st.created_in_upgrade {
                st.deleted = true;
                st.index_names.clear();
            } else if let Some(orig) = snap.stores.iter().find(|s| s.id == st.store_id) {
                st.name = orig.name.clone();
                let mut index_names: Vec<Vec<u16>> =
                    orig.indexes.iter().map(|i| i.name.clone()).collect();
                index_names.sort();
                st.index_names = index_names;
                st.deleted = false;
            } else {
                st.deleted = true;
            }
            st.store_id
        });
        let orig_store = store_id.and_then(|id| snap.stores.iter().find(|s| s.id == id));
        for idx_handle in cx.idb_store_indexes(handle) {
            cx.with_idb_index(idx_handle, |idx| {
                if idx.created_in_upgrade {
                    idx.deleted = true;
                } else if let Some(orig_idx) =
                    orig_store.and_then(|s| s.indexes.iter().find(|i| i.id == idx.index_id))
                {
                    idx.name = orig_idx.name.clone();
                    idx.deleted = false;
                } else {
                    idx.deleted = true;
                }
            });
        }
    }
}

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
            pending_requests,
            pending_backfills,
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
        if *finish_sent || *pending_requests > 0 || !pending_backfills.is_empty() {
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
    let send_target = send_info
        .ok_or_else(|| dom_error(ExceptionName::InvalidState, "Invalid transaction."))??;
    revert_upgrade_metadata(cx, this);
    if let Some((transaction_id, scope_id, loader)) = send_target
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
    adopted: AdoptedIdbEvent,
) {
    let AdoptedIdbEvent {
        event,
        record_blobs,
        answer,
    } = adopted;
    let event = match event {
        AdoptedIdbEventKind::OpResult {
            transaction_id,
            request_id,
            result,
        } => {
            handle_op_result(
                host,
                context,
                transaction_id,
                request_id,
                result,
                record_blobs,
            );
            return;
        }
        AdoptedIdbEventKind::Wire(event) => event,
    };
    match event {
        IdbClientEvent::DatabasesResult { request_id, result } => {
            let decoded = result.and_then(|wire| {
                wire.decode()
                    .map_err(|_| IdbWireError::unknown("corrupt IndexedDB databases list"))
            });
            let promise_id =
                host.mutate(|cx| cx.idb_take_databases_promise(context.get(cx.gc), request_id));
            if let Some(promise_id) = promise_id {
                host.resolve_idb_databases_promise(promise_id, decoded);
            }
        }
        IdbClientEvent::VersionChange {
            connection_id,
            request_id,
            old_version,
            new_version,
            browser_request_id: _,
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
                    host.send_indexed_db(OutboundIdbRequest::Ready(
                        IdbHostRequest::AckVersionChange {
                            source,
                            connection_id,
                            request_id,
                        },
                    ));
                    if let Some(answer) = answer {
                        answer.answered();
                    }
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
            let Ok(metadata) = metadata.decode() else {
                tracing::warn!("corrupt IndexedDB UpgradeNeeded metadata payload");
                handle_event(
                    host,
                    context,
                    AdoptedIdbEvent::plain(IdbClientEvent::OpenError {
                        request_id,
                        error: IdbWireError::unknown("corrupt IndexedDB metadata"),
                    }),
                );
                return;
            };
            let found = host.mutate(|cx| {
                let ctx = context.get(cx.gc);
                let req = cx.idb_find_request(ctx, request_id)?;
                let scope_id = cx.idb_scope_id(ctx);
                let loader = cx.context_loader_id(ctx).unwrap_or(0);
                let db = create_db_from_meta(cx, ctx, connection_id, scope_id, loader, metadata);
                let (store_names, store_ids) = cx
                    .with_idb_state(db, |state| match state {
                        IdbTargetState::Database {
                            next_store_id,
                            next_index_id,
                            stores,
                            upgrade_snapshot,
                            ..
                        } => {
                            *upgrade_snapshot = Some(IdbUpgradeSnapshot {
                                old_version,
                                next_store_id: *next_store_id,
                                next_index_id: *next_index_id,
                                stores: stores.clone(),
                            });
                            let names: Vec<Vec<u16>> =
                                stores.iter().map(|s| s.name.clone()).collect();
                            let ids: Vec<i64> = stores.iter().map(|s| s.id).collect();
                            (names, ids)
                        }
                        _ => (Vec::new(), Vec::new()),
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
                        store_ids,
                        pending_requests: 0,
                        pending_backfills: Vec::new(),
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
                finish_tx_event_dispatch(host, context, &tx, &ev, None);
            }
        }
        IdbClientEvent::OpenSuccess {
            request_id,
            connection_id,
            metadata,
        } => {
            let Ok(metadata) = metadata.decode() else {
                tracing::warn!("corrupt IndexedDB OpenSuccess metadata payload");
                handle_event(
                    host,
                    context,
                    AdoptedIdbEvent::plain(IdbClientEvent::OpenError {
                        request_id,
                        error: IdbWireError::unknown("corrupt IndexedDB metadata"),
                    }),
                );
                return;
            };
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
        IdbClientEvent::OpResult {
            transaction_id,
            request_id,
            result,
        } => {
            let decoded = result.and_then(|wire| {
                wire.decode()
                    .map_err(|_| IdbWireError::unknown("corrupt IndexedDB result"))
            });
            handle_op_result(
                host,
                context,
                transaction_id,
                request_id,
                decoded,
                record_blobs,
            );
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
            host.send_indexed_db(OutboundIdbRequest::Ready(
                IdbHostRequest::CommitTransaction {
                    source,
                    transaction_id,
                },
            ));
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
        host.send_indexed_db(OutboundIdbRequest::Ready(IdbHostRequest::ForgetScope {
            scope_id,
        }));
    }
}

fn abort_tx_from_internal_error<H: ScriptHost>(
    host: &mut H,
    context: &Persistent<ExecutionContext>,
    transaction_id: u64,
    err: IdbWireError,
) {
    let abort_info = host.mutate(|cx| {
        let ctx = context.get(cx.gc);
        let tx = cx.idb_find_transaction(ctx, transaction_id)?;
        let out = cx
            .with_idb_state(tx, |state| {
                let IdbTargetState::Transaction {
                    scope_id,
                    loader,
                    lifecycle,
                    error,
                    explicit_abort,
                    finish_sent,
                    ..
                } = state
                else {
                    return None;
                };
                if *lifecycle == IdbTxLifecycle::Finished || *explicit_abort || error.is_some() {
                    return None;
                }
                *lifecycle = IdbTxLifecycle::Committing;
                *error = Some((err.dom_name().to_owned(), err.dom_message().to_owned()));
                if *finish_sent {
                    None
                } else {
                    *finish_sent = true;
                    Some((*scope_id, *loader))
                }
            })
            .flatten();
        if out.is_some() {
            cx.set_idb_error_cached(tx, false);
            revert_upgrade_metadata(cx, tx);
        }
        out
    });
    if let Some((scope_id, loader)) = abort_info {
        let worker_token = host.idb_worker_token();
        if let Some(source) = host
            .read(|cx| source_for_context(worker_token, cx, context.get(cx.gc), scope_id, loader))
        {
            host.send_indexed_db(OutboundIdbRequest::Ready(
                IdbHostRequest::AbortTransaction {
                    source,
                    transaction_id,
                    error: err,
                },
            ));
        }
    }
}

fn handle_op_result<H: ScriptHost>(
    host: &mut H,
    context: &Persistent<ExecutionContext>,
    transaction_id: u64,
    request_id: u64,
    result: Result<IdbWireOpResult, IdbWireError>,
    record_blobs: Vec<Vec<dom::BlobData>>,
) {
    if request_id == 0 {
        if let Err(err) = result {
            abort_tx_from_internal_error(host, context, transaction_id, err);
        }
        return;
    }

    let backfill_match = host.mutate(|cx| {
        let ctx = context.get(cx.gc);
        let tx = cx.idb_find_transaction(ctx, transaction_id)?;
        cx.with_idb_state(tx, |state| {
            let IdbTargetState::Transaction {
                scope_id,
                loader,
                lifecycle,
                pending_requests,
                pending_backfills,
                error,
                explicit_abort,
                ..
            } = state
            else {
                return None;
            };
            let pos = pending_backfills
                .iter()
                .position(|entry| entry.request_id == request_id)?;
            let entry = pending_backfills.remove(pos);
            *pending_requests = pending_requests.saturating_sub(1);
            let alive =
                *lifecycle != IdbTxLifecycle::Finished && !*explicit_abort && error.is_none();
            Some((alive, *scope_id, *loader, entry))
        })
        .flatten()
    });
    if let Some((alive, scope_id, loader, entry)) = backfill_match {
        if !alive {
            return;
        }
        match result {
            Ok(IdbWireOpResult::Records(records)) => {
                let mut blob_iter = record_blobs.into_iter();
                let backfill_records = records
                    .into_iter()
                    .map(|rec| IdbBackfillRecord {
                        key: rec.key,
                        value: dom::StoredSerializedValue {
                            bytes: Vec::from(rec.value),
                            blobs: blob_iter.next().unwrap_or_default(),
                        },
                    })
                    .collect();
                let entries = host.extract_idb_index_backfill(
                    context,
                    IdbBackfillInput {
                        records: backfill_records,
                        index_key_path_blob: entry.index_key_path_blob,
                        multi_entry: entry.multi_entry,
                        store_auto_increment: entry.store_auto_increment,
                        store_key_path_blob: entry.store_key_path_blob,
                    },
                );
                if !validate_backfill_entries(&entries) {
                    abort_tx_from_internal_error(
                        host,
                        context,
                        transaction_id,
                        IdbWireError::PayloadTooLarge,
                    );
                    return;
                }
                let worker_token = host.idb_worker_token();
                let source = host.read(|cx| {
                    source_for_context(worker_token, cx, context.get(cx.gc), scope_id, loader)
                });
                if let Some(source) = source {
                    host.send_indexed_db(OutboundIdbRequest::SubmitOp {
                        source,
                        transaction_id,
                        request_id: 0,
                        op: IdbWireOp::PopulateIndex {
                            store_id: entry.store_id,
                            index_id: entry.index_id,
                            entries,
                        },
                        blobs: Vec::new(),
                    });
                    let should_commit = host.mutate(|cx| {
                        let ctx = context.get(cx.gc);
                        let tx = cx.idb_find_transaction(ctx, transaction_id)?;
                        cx.with_idb_state(tx, |state| {
                            let IdbTargetState::Transaction {
                                lifecycle,
                                pending_requests,
                                dispatch_depth,
                                error,
                                explicit_abort,
                                finish_sent,
                                ..
                            } = state
                            else {
                                return false;
                            };
                            let ready = matches!(
                                *lifecycle,
                                IdbTxLifecycle::Inactive | IdbTxLifecycle::Committing
                            ) && *dispatch_depth == 0
                                && *pending_requests == 0;
                            if ready && !*explicit_abort && error.is_none() && !*finish_sent {
                                *lifecycle = IdbTxLifecycle::Committing;
                                *finish_sent = true;
                                true
                            } else {
                                false
                            }
                        })
                    });
                    if should_commit == Some(true) {
                        host.send_indexed_db(OutboundIdbRequest::Ready(
                            IdbHostRequest::CommitTransaction {
                                source,
                                transaction_id,
                            },
                        ));
                    }
                }
            }
            other => {
                let err = match other {
                    Err(err) => err,
                    Ok(_) => IdbWireError::unknown("unexpected index backfill reply"),
                };
                abort_tx_from_internal_error(host, context, transaction_id, err);
            }
        }
        return;
    }

    let prepared = host.mutate(|cx| {
        let ctx = context.get(cx.gc);
        let tx = cx.idb_find_transaction(ctx, transaction_id)?;
        let req = cx.idb_find_request(ctx, request_id)?;
        let can_deliver = cx.with_idb_state(tx, |state| {
            let IdbTargetState::Transaction {
                lifecycle,
                pending_requests,
                dispatch_depth,
                error,
                explicit_abort,
                ..
            } = state
            else {
                return false;
            };
            if *lifecycle == IdbTxLifecycle::Finished || *explicit_abort || error.is_some() {
                return false;
            }
            *pending_requests = pending_requests.saturating_sub(1);
            if *lifecycle == IdbTxLifecycle::Inactive {
                *lifecycle = IdbTxLifecycle::Active;
            }
            *dispatch_depth = dispatch_depth.saturating_add(1);
            true
        })?;
        if !can_deliver {
            return None;
        }
        cx.idb_unregister_request(ctx, req);
        cx.idb_tx_remove_request(tx, req);
        let store_kp_blob = cx
            .idb_request_source_store(req)
            .or_else(|| {
                cx.idb_request_source_index(req)
                    .and_then(|idx| cx.idb_index_object_store(idx))
            })
            .and_then(|store| cx.with_idb_object_store(store, |st| st.key_path_blob.clone()))
            .flatten();
        let req_error = match result {
            Ok(wire_res) => {
                let kind = match wire_res {
                    IdbWireOpResult::Cursor(Some(entry)) => {
                        let blobs = record_blobs.into_iter().next().unwrap_or_default();
                        if let Some(cursor) = cx.idb_request_cursor(req) {
                            cx.with_idb_cursor(cursor, |st| {
                                st.got_value = true;
                                st.key_bytes = Vec::from(entry.key.into_big_buffer());
                                st.primary_key_bytes =
                                    Vec::from(entry.primary_key.into_big_buffer());
                                st.value = entry.value.map(|raw| dom::StoredSerializedValue {
                                    bytes: Vec::from(raw),
                                    blobs,
                                });
                            });
                            cx.clear_idb_cursor_caches(cursor);
                            IdbRequestResultKind::Cursor
                        } else {
                            IdbRequestResultKind::Null
                        }
                    }
                    IdbWireOpResult::Cursor(None) => {
                        if let Some(cursor) = cx.idb_request_cursor(req) {
                            cx.with_idb_cursor(cursor, |st| {
                                st.got_value = false;
                                st.value = None;
                            });
                            cx.set_idb_request_cursor(req, None);
                        }
                        IdbRequestResultKind::Null
                    }
                    other => wire_result_to_kind(other, record_blobs, store_kp_blob),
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
                        *result_kind = kind;
                    }
                });
                None
            }
            Err(err) => {
                cx.with_idb_state(req, |state| {
                    if let IdbTargetState::Request {
                        ready_state,
                        error,
                        result_kind,
                        ..
                    } = state
                    {
                        *ready_state = IdbReadyState::Done;
                        *error = Some((err.dom_name().to_owned(), err.dom_message().to_owned()));
                        *result_kind = IdbRequestResultKind::Undefined;
                    }
                });
                Some(err)
            }
        };
        cx.set_idb_result_cached(req, false);
        cx.set_idb_error_cached(req, false);
        let is_err = req_error.is_some();
        let ev = cx.create_event(
            if is_err {
                event_type::ERROR
            } else {
                event_type::SUCCESS
            },
            EventFlags {
                bubbles: is_err,
                cancelable: is_err,
                composed: false,
                trusted: true,
            },
            Some(ctx),
        );
        Some((
            TargetRoot::EventTarget(Persistent::new(cx.gc, req)),
            Persistent::new(cx.gc, tx),
            Persistent::new(cx.gc, ev),
            req_error,
        ))
    });
    if let Some((target, tx, ev, req_error)) = prepared {
        event_target::dispatch(host, &target, &ev);
        finish_tx_event_dispatch(host, context, &tx, &ev, req_error);
    }
}

fn wire_result_to_kind(
    result: IdbWireOpResult,
    record_blobs: Vec<Vec<dom::BlobData>>,
    store_key_path_blob: Option<Vec<u8>>,
) -> IdbRequestResultKind {
    let mut blob_iter = record_blobs.into_iter();
    match result {
        IdbWireOpResult::Unit
        | IdbWireOpResult::OptionalValue(None)
        | IdbWireOpResult::OptionalRecord(None) => IdbRequestResultKind::Undefined,
        IdbWireOpResult::Key(key) => IdbRequestResultKind::Key(Vec::from(key.into_big_buffer())),
        IdbWireOpResult::OptionalKey(key) => {
            IdbRequestResultKind::OptionalKey(key.map(|k| Vec::from(k.into_big_buffer())))
        }
        IdbWireOpResult::OptionalValue(Some(entry)) => IdbRequestResultKind::Value {
            value: dom::StoredSerializedValue {
                bytes: Vec::from(entry.value),
                blobs: blob_iter.next().unwrap_or_default(),
            },
            inject_key: None,
            inject_key_path_blob: None,
        },
        IdbWireOpResult::OptionalRecord(Some(rec)) => IdbRequestResultKind::Value {
            value: dom::StoredSerializedValue {
                bytes: Vec::from(rec.value),
                blobs: blob_iter.next().unwrap_or_default(),
            },
            inject_key: Some(Vec::from(rec.key.into_big_buffer())),
            inject_key_path_blob: store_key_path_blob,
        },
        IdbWireOpResult::Values(values) => IdbRequestResultKind::Values {
            entries: values
                .into_iter()
                .map(|entry| {
                    (
                        dom::StoredSerializedValue {
                            bytes: Vec::from(entry.value),
                            blobs: blob_iter.next().unwrap_or_default(),
                        },
                        None,
                    )
                })
                .collect(),
            inject_key_path_blob: None,
        },
        IdbWireOpResult::Records(records) => IdbRequestResultKind::Values {
            entries: records
                .into_iter()
                .map(|r| {
                    (
                        dom::StoredSerializedValue {
                            bytes: Vec::from(r.value),
                            blobs: blob_iter.next().unwrap_or_default(),
                        },
                        Some(Vec::from(r.key.into_big_buffer())),
                    )
                })
                .collect(),
            inject_key_path_blob: store_key_path_blob,
        },
        IdbWireOpResult::Keys(keys) => IdbRequestResultKind::Keys(
            keys.into_iter()
                .map(|k| Vec::from(k.into_big_buffer()))
                .collect(),
        ),
        IdbWireOpResult::Count(count) => IdbRequestResultKind::Count(count),
        IdbWireOpResult::Cursor(_) => IdbRequestResultKind::Null,
    }
}

fn finish_tx_event_dispatch<H: ScriptHost>(
    host: &mut H,
    context: &Persistent<ExecutionContext>,
    tx: &Persistent<EventTargetImpl>,
    ev: &Persistent<Event>,
    request_error: Option<IdbWireError>,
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
        let uncanceled_error = request_error.filter(|_| !cx.event_state(ev_gc).canceled);
        let tx_gc = tx.get(cx.gc);
        let mut aborted_now = false;
        let action = cx
            .with_idb_state(tx_gc, |state| {
                let IdbTargetState::Transaction {
                    transaction_id,
                    scope_id,
                    loader,
                    lifecycle,
                    pending_requests,
                    dispatch_depth,
                    error,
                    explicit_abort,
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
                // Per IndexedDB 3.0, throwing inside a callback after an
                // explicit `commit()` does not abort a committing transaction,
                // while an uncanceled request error still does.
                let abort_wire = if threw && *lifecycle != IdbTxLifecycle::Committing {
                    Some(IdbWireError::Abort)
                } else {
                    uncanceled_error
                };
                if let Some(wire) = abort_wire
                    && *lifecycle != IdbTxLifecycle::Finished
                    && !*explicit_abort
                    && !*finish_sent
                {
                    *lifecycle = IdbTxLifecycle::Committing;
                    aborted_now = true;
                    if error.is_none() {
                        *error = Some((wire.dom_name().to_owned(), wire.dom_message().to_owned()));
                    }
                    *finish_sent = true;
                    return Action::Abort {
                        transaction_id: *transaction_id,
                        scope_id: *scope_id,
                        loader: *loader,
                        error: wire,
                    };
                }
                if *lifecycle == IdbTxLifecycle::Active {
                    *lifecycle = IdbTxLifecycle::Inactive;
                }
                if matches!(
                    *lifecycle,
                    IdbTxLifecycle::Inactive | IdbTxLifecycle::Committing
                ) && !*explicit_abort
                    && error.is_none()
                    && *pending_requests == 0
                    && !*finish_sent
                {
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
            .unwrap_or(Action::None);
        if aborted_now {
            cx.set_idb_error_cached(tx_gc, false);
            revert_upgrade_metadata(cx, tx_gc);
        }
        action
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
                host.send_indexed_db(OutboundIdbRequest::Ready(
                    IdbHostRequest::CommitTransaction {
                        source,
                        transaction_id,
                    },
                ));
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
                host.send_indexed_db(OutboundIdbRequest::Ready(
                    IdbHostRequest::AbortTransaction {
                        source,
                        transaction_id,
                        error,
                    },
                ));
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
        let is_abort = abort_error.is_some();
        let mut aborted_requests = Vec::new();
        let pending_reqs = cx.idb_tx_take_requests(tx);
        for req in pending_reqs {
            cx.idb_unregister_request(ctx, req);
            if is_abort {
                let was_pending = cx
                    .with_idb_state(req, |state| {
                        let IdbTargetState::Request {
                            ready_state,
                            error,
                            result_kind,
                            ..
                        } = state
                        else {
                            return false;
                        };
                        if *ready_state != IdbReadyState::Pending {
                            return false;
                        }
                        *ready_state = IdbReadyState::Done;
                        *result_kind = IdbRequestResultKind::Undefined;
                        let wire = IdbWireError::Abort;
                        *error = Some((wire.dom_name().to_owned(), wire.dom_message().to_owned()));
                        true
                    })
                    .unwrap_or(false);
                if was_pending {
                    cx.set_idb_result_cached(req, false);
                    cx.set_idb_error_cached(req, false);
                    let req_ev = cx.create_event(
                        event_type::ERROR,
                        EventFlags {
                            bubbles: true,
                            cancelable: true,
                            composed: false,
                            trusted: true,
                        },
                        Some(ctx),
                    );
                    aborted_requests.push((
                        TargetRoot::EventTarget(Persistent::new(cx.gc, req)),
                        Persistent::new(cx.gc, req_ev),
                    ));
                }
            }
        }
        // Clear `transaction` / propagation parent only on remaining pending
        // `IDBOpenDBRequest` entries after normal transaction requests have
        // been unregistered so their abort `error` events still bubble to the
        // transaction and database.
        cx.idb_clear_request_transaction(ctx, tx);
        if is_abort {
            revert_upgrade_metadata(cx, tx);
        }
        if let Some(db) = cx.idb_target_db(tx) {
            if cx
                .idb_target_transaction(db)
                .is_some_and(|upgrade_tx| Gc::ptr_eq(upgrade_tx, tx))
            {
                cx.set_idb_target_transaction(db, None);
                if !is_abort {
                    cx.with_idb_state(db, |state| {
                        if let IdbTargetState::Database {
                            upgrade_snapshot, ..
                        } = state
                        {
                            *upgrade_snapshot = None;
                        }
                    });
                }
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
            aborted_requests,
            TargetRoot::EventTarget(Persistent::new(cx.gc, tx)),
            Persistent::new(cx.gc, ev),
        ))
    });
    if let Some((aborted_requests, target, ev)) = found {
        for (req_target, req_ev) in aborted_requests {
            event_target::dispatch(host, &req_target, &req_ev);
        }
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
            next_store_id: metadata.next_store_id,
            next_index_id: metadata.next_index_id,
            stores,
            upgrade_snapshot: None,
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
            next_store_id,
            next_index_id,
            stores: slot,
            upgrade_snapshot,
            ..
        } = state
        {
            *version = metadata.version;
            *next_store_id = metadata.next_store_id;
            *next_index_id = metadata.next_index_id;
            *slot = stores;
            *upgrade_snapshot = None;
        }
    });
}
