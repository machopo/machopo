//! Engine-independent DOM GC objects for IndexedDB (Blink's
//! `third_party/blink/renderer/modules/indexeddb/`) and `DOMStringList`.
//!
//! All `EventTarget`-derived IndexedDB interfaces (`IDBRequest`,
//! `IDBOpenDBRequest`, `IDBDatabase`, `IDBTransaction`) share a single
//! [`IdbTargetData`] attachment on [`EventTargetImpl`] so non-IndexedDB event
//! targets grow by only one nullable GC edge. Per-realm pending activity lives
//! behind a lazily allocated [`IdbContextData`] on [`ExecutionContext`].

use std::cell::Cell;

use elise::{Gc, GcObject, HeapVector, JsEdge, LocalExternal, Member};

use crate::{Cx, Event, EventTargetImpl, ExecutionContext, sites};

type Utf16List = Vec<Vec<u16>>;
type DatabasesPromiseList = Vec<(u64, u64)>;

/// WebIDL `DOMStringList`, backed by raw UTF-16 code-unit sequences so lone
/// surrogates round-trip losslessly in UTF-16 order.
#[derive(GcObject)]
pub struct DomStringList {
    items: LocalExternal<Cell<Option<Box<Utf16List>>>>,
    wrapper: JsEdge,
}

/// Raw encoded bounds stored inside an [`IdbKeyRange`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdbKeyRangeData {
    pub lower: Option<Vec<u8>>,
    pub upper: Option<Vec<u8>>,
    pub lower_open: bool,
    pub upper_open: bool,
}

/// WebIDL `IDBKeyRange`. Caches materialized lower/upper JS values in `JsEdge`
/// slots so repeated getter reads return the exact same object identity.
#[derive(GcObject)]
pub struct IdbKeyRange {
    data: LocalExternal<Cell<Option<Box<IdbKeyRangeData>>>>,
    lower_edge: JsEdge,
    upper_edge: JsEdge,
    lower_cached: Cell<bool>,
    upper_cached: Cell<bool>,
    wrapper: JsEdge,
}

/// WebIDL `IDBFactory` (`window.indexedDB` / `workerGlobalScope.indexedDB`).
#[derive(GcObject)]
pub struct IdbFactory {
    context: Member<ExecutionContext>,
    wrapper: JsEdge,
}

/// Subclass payload attached to [`Event::data`] for `IDBVersionChangeEvent`.
#[derive(GcObject)]
pub struct IdbVersionChangeEventData {
    old_version: Cell<u64>,
    has_new_version: Cell<bool>,
    new_version: Cell<u64>,
}

/// Discriminant stored in [`IdbTargetData::kind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum IdbTargetKind {
    Request = 1,
    OpenDbRequest = 2,
    Database = 3,
    Transaction = 4,
}

impl IdbTargetKind {
    fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::Request),
            2 => Some(Self::OpenDbRequest),
            3 => Some(Self::Database),
            4 => Some(Self::Transaction),
            _ => None,
        }
    }
}

/// WebIDL `IDBRequestReadyState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdbReadyState {
    Pending,
    Done,
}

/// WebIDL `IDBTransactionMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdbTxMode {
    ReadOnly,
    ReadWrite,
    VersionChange,
}

/// WebIDL `IDBTransactionDurability`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdbTxDurability {
    Default,
    Strict,
    Relaxed,
}

/// Renderer-side lifetime phase of an `IDBTransaction` (W3C IndexedDB 3.0 §2.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdbTxLifecycle {
    Active,
    Inactive,
    Committing,
    Finished,
}

/// Non-GC state backing an `IDBObjectStore` handle scoped to one transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdbObjectStoreState {
    pub store_id: i64,
    pub name: Vec<u16>,
    pub key_path_blob: Option<Vec<u8>>,
    pub auto_increment: bool,
    pub index_names: Vec<Vec<u16>>,
    pub deleted: bool,
    pub created_in_upgrade: bool,
}

/// WebIDL `IDBObjectStore` (Chromium's `blink::IDBObjectStore`).
#[derive(GcObject)]
pub struct IdbObjectStore {
    state: LocalExternal<Cell<Option<Box<IdbObjectStoreState>>>>,
    transaction: Member<EventTargetImpl>,
    indexes: Member<HeapVector<IdbIndex>>,
    key_path_edge: JsEdge,
    key_path_cached: Cell<bool>,
    wrapper: JsEdge,
}

/// Non-GC state backing an `IDBIndex` handle scoped to one `IDBObjectStore`
/// handle (and therefore one transaction).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdbIndexState {
    pub index_id: i64,
    pub store_id: i64,
    pub name: Vec<u16>,
    pub key_path_blob: Vec<u8>,
    pub unique: bool,
    pub multi_entry: bool,
    pub deleted: bool,
    pub created_in_upgrade: bool,
}

/// WebIDL `IDBIndex` (Chromium's `blink::IDBIndex`).
#[derive(GcObject)]
pub struct IdbIndex {
    state: LocalExternal<Cell<Option<Box<IdbIndexState>>>>,
    object_store: Member<IdbObjectStore>,
    key_path_edge: JsEdge,
    key_path_cached: Cell<bool>,
    wrapper: JsEdge,
}

/// Cursor iteration direction stored without coupling `dom` to `protocol`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum IdbCursorDir {
    Next = 0,
    NextUnique = 1,
    Prev = 2,
    PrevUnique = 3,
}

/// Non-GC state backing an `IDBCursor` or `IDBCursorWithValue` handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdbCursorState {
    pub cursor_id: u64,
    pub store_id: i64,
    pub index_id: Option<i64>,
    pub direction: IdbCursorDir,
    pub key_only: bool,
    pub got_value: bool,
    pub key_bytes: Vec<u8>,
    pub primary_key_bytes: Vec<u8>,
    pub value: Option<crate::StoredSerializedValue>,
    pub store_auto_increment: bool,
    pub store_key_path_blob: Option<Vec<u8>>,
}

/// WebIDL `IDBCursor` and `IDBCursorWithValue` (distinguished by `key_only`).
#[derive(GcObject)]
pub struct IdbCursor {
    state: LocalExternal<Cell<Option<Box<IdbCursorState>>>>,
    key_only: Cell<bool>,
    transaction: Member<EventTargetImpl>,
    request: Member<EventTargetImpl>,
    source_store: Member<IdbObjectStore>,
    source_index: Member<IdbIndex>,
    key_edge: JsEdge,
    key_cached: Cell<bool>,
    primary_key_edge: JsEdge,
    primary_key_cached: Cell<bool>,
    value_edge: JsEdge,
    value_cached: Cell<bool>,
    wrapper: JsEdge,
}

/// In-flight internal `ScanStoreRecords` backfill waiting for the renderer to
/// deserialize records and reply with `PopulateIndex`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdbPendingBackfill {
    pub request_id: u64,
    pub store_id: i64,
    pub index_id: i64,
    pub index_key_path_blob: Vec<u8>,
    pub multi_entry: bool,
    pub store_auto_increment: bool,
    pub store_key_path_blob: Option<Vec<u8>>,
}

/// Snapshot of a database's committed schema captured when `upgradeneeded`
/// begins so aborting the `versionchange` transaction restores metadata
/// synchronously (W3C IndexedDB 3.0 §5.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdbUpgradeSnapshot {
    pub old_version: u64,
    pub next_store_id: i64,
    pub next_index_id: i64,
    pub stores: Vec<IdbStoreMeta>,
}

/// Cached index descriptor mirrored from database metadata without coupling
/// `dom` to `protocol`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdbIndexMeta {
    pub id: i64,
    pub name: Vec<u16>,
    pub key_path_blob: Vec<u8>,
    pub unique: bool,
    pub multi_entry: bool,
}

/// Cached object-store descriptor mirrored from database metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdbStoreMeta {
    pub id: i64,
    pub name: Vec<u16>,
    pub key_path_blob: Option<Vec<u8>>,
    pub auto_increment: bool,
    pub indexes: Vec<IdbIndexMeta>,
    /// `false` only for stores created in the current `versionchange` that have
    /// not queued any writes yet, allowing `createIndex` to skip scanning rows.
    pub has_writes: bool,
}

/// Non-GC state payload attached to an [`IdbTargetData`].
#[derive(Debug, Clone)]
pub enum IdbTargetState {
    Request {
        request_id: u64,
        ready_state: IdbReadyState,
        /// `(dom_exception_name, message)` when settled with an error.
        error: Option<(String, String)>,
        result_kind: IdbRequestResultKind,
        /// Whether this request belongs to `IDBFactory.open` / `deleteDatabase`.
        is_open_request: bool,
    },
    Database {
        connection_id: u64,
        scope_id: u64,
        loader: u64,
        name: Vec<u16>,
        version: u64,
        next_store_id: i64,
        next_index_id: i64,
        stores: Vec<IdbStoreMeta>,
        upgrade_snapshot: Option<IdbUpgradeSnapshot>,
        close_pending: bool,
        closed: bool,
    },
    Transaction {
        transaction_id: u64,
        scope_id: u64,
        loader: u64,
        mode: IdbTxMode,
        durability: IdbTxDurability,
        lifecycle: IdbTxLifecycle,
        store_names: Vec<Vec<u16>>,
        store_ids: Vec<i64>,
        pending_requests: usize,
        pending_backfills: Vec<IdbPendingBackfill>,
        dispatch_depth: usize,
        error: Option<(String, String)>,
        explicit_abort: bool,
        finish_sent: bool,
    },
}

/// How an `IDBRequest`'s `result` getter materializes its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdbRequestResultKind {
    Undefined,
    Null,
    Database,
    Cursor,
    Edge,
    Key(Vec<u8>),
    OptionalKey(Option<Vec<u8>>),
    Value {
        value: crate::StoredSerializedValue,
        inject_key: Option<Vec<u8>>,
        inject_key_path_blob: Option<Vec<u8>>,
    },
    Values {
        entries: Vec<(crate::StoredSerializedValue, Option<Vec<u8>>)>,
        inject_key_path_blob: Option<Vec<u8>>,
    },
    Keys(Vec<Vec<u8>>),
    Count(u64),
}

/// Shared GC payload for `IDBRequest`, `IDBOpenDBRequest`, `IDBDatabase`, and
/// `IDBTransaction` attached to [`EventTargetImpl::idb`].
#[derive(GcObject)]
pub struct IdbTargetData {
    kind: Cell<u8>,
    context: Member<ExecutionContext>,
    parent: Member<EventTargetImpl>,
    db: Member<EventTargetImpl>,
    transaction: Member<EventTargetImpl>,
    source_store: Member<IdbObjectStore>,
    source_index: Member<IdbIndex>,
    source_cursor: Member<IdbCursor>,
    request_cursor: Member<IdbCursor>,
    tx_stores: Member<HeapVector<IdbObjectStore>>,
    tx_requests: Member<HeapVector<EventTargetImpl>>,
    result_edge: JsEdge,
    result_cached: Cell<bool>,
    error_edge: JsEdge,
    error_cached: Cell<bool>,
    state: LocalExternal<Cell<Option<Box<IdbTargetState>>>>,
}

/// Per-[`ExecutionContext`] IndexedDB singleton factory and GC keepalive roots.
#[derive(GcObject)]
pub struct IdbContextData {
    scope_id: Cell<u64>,
    factory: Member<IdbFactory>,
    pending_requests: Member<HeapVector<EventTargetImpl>>,
    open_connections: Member<HeapVector<EventTargetImpl>>,
    active_transactions: Member<HeapVector<EventTargetImpl>>,
    pending_deactivate: Member<HeapVector<EventTargetImpl>>,
    /// Pairs of `(request_id, pending_promise_id)` for in-flight
    /// `IDBFactory.databases()` calls.
    databases_promises: LocalExternal<Cell<Option<Box<DatabasesPromiseList>>>>,
}

fn ensure_context_data<'gc>(
    cx: &Cx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
) -> Gc<'gc, IdbContextData> {
    if let Some(existing) = context.indexed_db.get(cx.gc) {
        return existing;
    }
    let data = cx.gc.alloc_in(
        &sites::OTHER,
        IdbContextDataInit {
            scope_id: Cell::new(0),
            factory: None,
            pending_requests: None,
            open_connections: None,
            active_transactions: None,
            pending_deactivate: None,
            databases_promises: LocalExternal::new(Cell::new(None)),
        },
    );
    context.indexed_db.set(cx.gc, Some(data));
    data
}

fn vec_push_unique<'gc>(
    cx: &Cx<'_, 'gc>,
    slot: &Member<HeapVector<EventTargetImpl>>,
    item: Gc<'gc, EventTargetImpl>,
) {
    let list = match slot.get(cx.gc) {
        Some(list) => list,
        None => {
            let list = HeapVector::new(cx.gc, 2);
            slot.set(cx.gc, Some(list));
            list
        }
    };
    for i in 0..list.len() {
        if let Some(existing) = list.get(cx.gc, i)
            && Gc::ptr_eq(existing, item)
        {
            return;
        }
    }
    list.push(cx.gc, item);
}

fn vec_remove<'gc>(
    cx: &Cx<'_, 'gc>,
    slot: &Member<HeapVector<EventTargetImpl>>,
    item: Gc<'gc, EventTargetImpl>,
) {
    let Some(list) = slot.get(cx.gc) else {
        return;
    };
    let mut i = 0;
    while let Some(existing) = list.get(cx.gc, i) {
        if Gc::ptr_eq(existing, item) {
            list.remove(cx.gc, i);
        } else {
            i = i.saturating_add(1);
        }
    }
}

impl<'gc> Cx<'_, 'gc> {
    /// Allocates a new immutable `DOMStringList`.
    pub fn create_dom_string_list(&self, items: Vec<Vec<u16>>) -> Gc<'gc, DomStringList> {
        self.gc.alloc_in(
            &sites::OTHER,
            DomStringListInit {
                items: LocalExternal::new(Cell::new(Some(Box::new(items)))),
                wrapper: (),
            },
        )
    }

    pub fn dom_string_list_len(&self, list: Gc<'gc, DomStringList>) -> u32 {
        let Some(items) = list.items.take() else {
            return 0;
        };
        let len = u32::try_from(items.len()).unwrap_or(u32::MAX);
        list.items.set(Some(items));
        len
    }

    pub fn dom_string_list_item(
        &self,
        list: Gc<'gc, DomStringList>,
        index: u32,
    ) -> Option<Vec<u16>> {
        let items = list.items.take()?;
        let out = usize::try_from(index)
            .ok()
            .and_then(|i| items.get(i).cloned());
        list.items.set(Some(items));
        out
    }

    pub fn dom_string_list_contains(&self, list: Gc<'gc, DomStringList>, needle: &[u16]) -> bool {
        let Some(items) = list.items.take() else {
            return false;
        };
        let found = items.iter().any(|entry| entry.as_slice() == needle);
        list.items.set(Some(items));
        found
    }

    pub(crate) fn dom_string_list_wrapper_edge(&self, list: Gc<'gc, DomStringList>) -> &'gc JsEdge {
        &list.into_ref().wrapper
    }

    /// Allocates a new immutable `IDBKeyRange`.
    pub fn create_idb_key_range(&self, data: IdbKeyRangeData) -> Gc<'gc, IdbKeyRange> {
        self.gc.alloc_in(
            &sites::OTHER,
            IdbKeyRangeInit {
                data: LocalExternal::new(Cell::new(Some(Box::new(data)))),
                lower_edge: (),
                upper_edge: (),
                lower_cached: Cell::new(false),
                upper_cached: Cell::new(false),
                wrapper: (),
            },
        )
    }

    pub fn with_idb_key_range<R>(
        &self,
        range: Gc<'gc, IdbKeyRange>,
        f: impl FnOnce(&IdbKeyRangeData) -> R,
    ) -> Option<R> {
        let data = range.data.take()?;
        let out = f(&data);
        range.data.set(Some(data));
        Some(out)
    }

    pub fn idb_key_range_lower_cache(&self, range: Gc<'gc, IdbKeyRange>) -> (&'gc JsEdge, bool) {
        (&range.into_ref().lower_edge, range.lower_cached.get())
    }

    pub fn mark_idb_key_range_lower_cached(&self, range: Gc<'gc, IdbKeyRange>) {
        range.lower_cached.set(true);
    }

    pub fn idb_key_range_upper_cache(&self, range: Gc<'gc, IdbKeyRange>) -> (&'gc JsEdge, bool) {
        (&range.into_ref().upper_edge, range.upper_cached.get())
    }

    pub fn mark_idb_key_range_upper_cached(&self, range: Gc<'gc, IdbKeyRange>) {
        range.upper_cached.set(true);
    }

    pub(crate) fn idb_key_range_wrapper_edge(&self, range: Gc<'gc, IdbKeyRange>) -> &'gc JsEdge {
        &range.into_ref().wrapper
    }

    /// Returns (lazily allocating) the `[SameObject]` `IDBFactory` for `context`.
    pub fn execution_context_indexed_db(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> Gc<'gc, IdbFactory> {
        let data = ensure_context_data(self, context);
        if let Some(factory) = data.factory.get(self.gc) {
            return factory;
        }
        let factory = self.gc.alloc_in(
            &sites::OTHER,
            IdbFactoryInit {
                context: Some(context),
                wrapper: (),
            },
        );
        data.factory.set(self.gc, Some(factory));
        factory
    }

    pub fn idb_factory_context(
        &self,
        factory: Gc<'gc, IdbFactory>,
    ) -> Option<Gc<'gc, ExecutionContext>> {
        factory.context.get(self.gc)
    }

    pub(crate) fn idb_factory_wrapper_edge(&self, factory: Gc<'gc, IdbFactory>) -> &'gc JsEdge {
        &factory.into_ref().wrapper
    }

    /// Allocates a new transaction-scoped `IDBObjectStore` wrapper object.
    pub fn create_idb_object_store(
        &self,
        transaction: Gc<'gc, EventTargetImpl>,
        state: IdbObjectStoreState,
    ) -> Gc<'gc, IdbObjectStore> {
        self.gc.alloc_in(
            &sites::OTHER,
            IdbObjectStoreInit {
                state: LocalExternal::new(Cell::new(Some(Box::new(state)))),
                transaction: Some(transaction),
                indexes: None,
                key_path_edge: (),
                key_path_cached: Cell::new(false),
                wrapper: (),
            },
        )
    }

    /// Exclusively accesses an `IDBObjectStore`'s mutable metadata state.
    pub fn with_idb_object_store<R>(
        &self,
        store: Gc<'gc, IdbObjectStore>,
        f: impl FnOnce(&mut IdbObjectStoreState) -> R,
    ) -> Option<R> {
        let mut state = store.state.take()?;
        let out = f(&mut state);
        store.state.set(Some(state));
        Some(out)
    }

    pub fn idb_object_store_transaction(
        &self,
        store: Gc<'gc, IdbObjectStore>,
    ) -> Option<Gc<'gc, EventTargetImpl>> {
        store.transaction.get(self.gc)
    }

    pub fn idb_object_store_key_path_cache(
        &self,
        store: Gc<'gc, IdbObjectStore>,
    ) -> (&'gc JsEdge, bool) {
        (&store.into_ref().key_path_edge, store.key_path_cached.get())
    }

    pub fn mark_idb_object_store_key_path_cached(&self, store: Gc<'gc, IdbObjectStore>) {
        store.key_path_cached.set(true);
    }

    pub(crate) fn idb_object_store_wrapper_edge(
        &self,
        store: Gc<'gc, IdbObjectStore>,
    ) -> &'gc JsEdge {
        &store.into_ref().wrapper
    }

    pub fn idb_store_find_index(
        &self,
        store: Gc<'gc, IdbObjectStore>,
        index_id: i64,
    ) -> Option<Gc<'gc, IdbIndex>> {
        let list = store.indexes.get(self.gc)?;
        for i in 0..list.len() {
            let index = list.get(self.gc, i)?;
            let matched = self.with_idb_index(index, |st| st.index_id == index_id)?;
            if matched {
                return Some(index);
            }
        }
        None
    }

    pub fn idb_store_register_index(
        &self,
        store: Gc<'gc, IdbObjectStore>,
        index: Gc<'gc, IdbIndex>,
    ) {
        let list = match store.indexes.get(self.gc) {
            Some(list) => list,
            None => {
                let list = HeapVector::new(self.gc, 2);
                store.indexes.set(self.gc, Some(list));
                list
            }
        };
        for i in 0..list.len() {
            if let Some(existing) = list.get(self.gc, i)
                && Gc::ptr_eq(existing, index)
            {
                return;
            }
        }
        list.push(self.gc, index);
    }

    pub fn idb_store_indexes(&self, store: Gc<'gc, IdbObjectStore>) -> Vec<Gc<'gc, IdbIndex>> {
        let Some(list) = store.indexes.get(self.gc) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(list.len());
        for i in 0..list.len() {
            if let Some(index) = list.get(self.gc, i) {
                out.push(index);
            }
        }
        out
    }

    /// Allocates a new `IDBIndex` handle bound to `object_store`.
    pub fn create_idb_index(
        &self,
        object_store: Gc<'gc, IdbObjectStore>,
        state: IdbIndexState,
    ) -> Gc<'gc, IdbIndex> {
        self.gc.alloc_in(
            &sites::OTHER,
            IdbIndexInit {
                state: LocalExternal::new(Cell::new(Some(Box::new(state)))),
                object_store: Some(object_store),
                key_path_edge: (),
                key_path_cached: Cell::new(false),
                wrapper: (),
            },
        )
    }

    /// Exclusively accesses an `IDBIndex`'s mutable metadata state.
    pub fn with_idb_index<R>(
        &self,
        index: Gc<'gc, IdbIndex>,
        f: impl FnOnce(&mut IdbIndexState) -> R,
    ) -> Option<R> {
        let mut state = index.state.take()?;
        let out = f(&mut state);
        index.state.set(Some(state));
        Some(out)
    }

    pub fn idb_index_object_store(
        &self,
        index: Gc<'gc, IdbIndex>,
    ) -> Option<Gc<'gc, IdbObjectStore>> {
        index.object_store.get(self.gc)
    }

    pub fn idb_index_key_path_cache(&self, index: Gc<'gc, IdbIndex>) -> (&'gc JsEdge, bool) {
        (&index.into_ref().key_path_edge, index.key_path_cached.get())
    }

    pub fn mark_idb_index_key_path_cached(&self, index: Gc<'gc, IdbIndex>) {
        index.key_path_cached.set(true);
    }

    pub(crate) fn idb_index_wrapper_edge(&self, index: Gc<'gc, IdbIndex>) -> &'gc JsEdge {
        &index.into_ref().wrapper
    }

    /// Allocates a new `IDBCursor` (when `state.key_only`) or
    /// `IDBCursorWithValue` handle bound to `transaction` and `request`.
    pub fn create_idb_cursor(
        &self,
        transaction: Gc<'gc, EventTargetImpl>,
        request: Gc<'gc, EventTargetImpl>,
        source_store: Gc<'gc, IdbObjectStore>,
        source_index: Option<Gc<'gc, IdbIndex>>,
        state: IdbCursorState,
    ) -> Gc<'gc, IdbCursor> {
        let key_only = state.key_only;
        self.gc.alloc_in(
            &sites::OTHER,
            IdbCursorInit {
                state: LocalExternal::new(Cell::new(Some(Box::new(state)))),
                key_only: Cell::new(key_only),
                transaction: Some(transaction),
                request: Some(request),
                source_store: Some(source_store),
                source_index,
                key_edge: (),
                key_cached: Cell::new(false),
                primary_key_edge: (),
                primary_key_cached: Cell::new(false),
                value_edge: (),
                value_cached: Cell::new(false),
                wrapper: (),
            },
        )
    }

    pub fn idb_cursor_key_only(&self, cursor: Gc<'gc, IdbCursor>) -> bool {
        cursor.key_only.get()
    }

    /// Exclusively accesses an `IDBCursor`'s mutable state.
    pub fn with_idb_cursor<R>(
        &self,
        cursor: Gc<'gc, IdbCursor>,
        f: impl FnOnce(&mut IdbCursorState) -> R,
    ) -> Option<R> {
        let mut state = cursor.state.take()?;
        let out = f(&mut state);
        cursor.state.set(Some(state));
        Some(out)
    }

    pub fn idb_cursor_transaction(
        &self,
        cursor: Gc<'gc, IdbCursor>,
    ) -> Option<Gc<'gc, EventTargetImpl>> {
        cursor.transaction.get(self.gc)
    }

    pub fn idb_cursor_request(
        &self,
        cursor: Gc<'gc, IdbCursor>,
    ) -> Option<Gc<'gc, EventTargetImpl>> {
        cursor.request.get(self.gc)
    }

    pub fn idb_cursor_source_store(
        &self,
        cursor: Gc<'gc, IdbCursor>,
    ) -> Option<Gc<'gc, IdbObjectStore>> {
        cursor.source_store.get(self.gc)
    }

    pub fn idb_cursor_source_index(&self, cursor: Gc<'gc, IdbCursor>) -> Option<Gc<'gc, IdbIndex>> {
        cursor.source_index.get(self.gc)
    }

    pub fn idb_cursor_key_cache(&self, cursor: Gc<'gc, IdbCursor>) -> (&'gc JsEdge, bool) {
        (&cursor.into_ref().key_edge, cursor.key_cached.get())
    }

    pub fn mark_idb_cursor_key_cached(&self, cursor: Gc<'gc, IdbCursor>) {
        cursor.key_cached.set(true);
    }

    pub fn idb_cursor_primary_key_cache(&self, cursor: Gc<'gc, IdbCursor>) -> (&'gc JsEdge, bool) {
        (
            &cursor.into_ref().primary_key_edge,
            cursor.primary_key_cached.get(),
        )
    }

    pub fn mark_idb_cursor_primary_key_cached(&self, cursor: Gc<'gc, IdbCursor>) {
        cursor.primary_key_cached.set(true);
    }

    pub fn idb_cursor_value_cache(&self, cursor: Gc<'gc, IdbCursor>) -> (&'gc JsEdge, bool) {
        (&cursor.into_ref().value_edge, cursor.value_cached.get())
    }

    pub fn mark_idb_cursor_value_cached(&self, cursor: Gc<'gc, IdbCursor>) {
        cursor.value_cached.set(true);
    }

    pub fn clear_idb_cursor_caches(&self, cursor: Gc<'gc, IdbCursor>) {
        cursor.key_cached.set(false);
        cursor.primary_key_cached.set(false);
        cursor.value_cached.set(false);
    }

    pub(crate) fn idb_cursor_wrapper_edge(&self, cursor: Gc<'gc, IdbCursor>) -> &'gc JsEdge {
        &cursor.into_ref().wrapper
    }

    /// Attaches `IDBVersionChangeEvent` payload fields to `event`.
    pub fn set_idb_version_change_event_data(
        &self,
        event: Gc<'gc, Event>,
        old_version: u64,
        new_version: Option<u64>,
    ) {
        let data = self.gc.alloc_in(
            &sites::OTHER,
            IdbVersionChangeEventDataInit {
                old_version: Cell::new(old_version),
                has_new_version: Cell::new(new_version.is_some()),
                new_version: Cell::new(new_version.unwrap_or(0)),
            },
        );
        event.data.set(self.gc, Some(data.erase()));
    }

    /// Reads `(old_version, new_version)` when `event` is an `IDBVersionChangeEvent`.
    pub fn idb_version_change_event_data(
        &self,
        event: Gc<'gc, Event>,
    ) -> Option<(u64, Option<u64>)> {
        let data = event
            .data
            .get(self.gc)?
            .downcast::<IdbVersionChangeEventData>()?;
        let new_version = data.has_new_version.get().then(|| data.new_version.get());
        Some((data.old_version.get(), new_version))
    }

    /// Allocates an `EventTargetImpl` tagged with an [`IdbTargetData`] payload.
    pub fn create_idb_target(
        &self,
        kind: IdbTargetKind,
        context: Gc<'gc, ExecutionContext>,
        state: IdbTargetState,
    ) -> Gc<'gc, EventTargetImpl> {
        let target = self.create_event_target();
        let data = self.gc.alloc_in(
            &sites::OTHER,
            IdbTargetDataInit {
                kind: Cell::new(kind as u8),
                context: Some(context),
                parent: None,
                db: None,
                transaction: None,
                source_store: None,
                source_index: None,
                source_cursor: None,
                request_cursor: None,
                tx_stores: None,
                tx_requests: None,
                result_edge: (),
                result_cached: Cell::new(false),
                error_edge: (),
                error_cached: Cell::new(false),
                state: LocalExternal::new(Cell::new(Some(Box::new(state)))),
            },
        );
        target.idb.set(self.gc, Some(data));
        target
    }

    pub fn idb_target_kind(&self, target: Gc<'gc, EventTargetImpl>) -> Option<IdbTargetKind> {
        let data = target.idb.get(self.gc)?;
        IdbTargetKind::from_u8(data.kind.get())
    }

    pub fn is_idb_request(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        matches!(
            self.idb_target_kind(target),
            Some(IdbTargetKind::Request | IdbTargetKind::OpenDbRequest)
        )
    }

    pub fn is_idb_open_db_request(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        self.idb_target_kind(target) == Some(IdbTargetKind::OpenDbRequest)
    }

    pub fn is_idb_database(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        self.idb_target_kind(target) == Some(IdbTargetKind::Database)
    }

    pub fn is_idb_transaction(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        self.idb_target_kind(target) == Some(IdbTargetKind::Transaction)
    }

    pub fn idb_target_context(
        &self,
        target: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, ExecutionContext>> {
        target.idb.get(self.gc)?.context.get(self.gc)
    }

    /// Event propagation parent (`IDBRequest -> IDBTransaction -> IDBDatabase`).
    pub fn idb_event_parent(
        &self,
        target: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, EventTargetImpl>> {
        target.idb.get(self.gc)?.parent.get(self.gc)
    }

    pub fn set_idb_event_parent(
        &self,
        target: Gc<'gc, EventTargetImpl>,
        parent: Option<Gc<'gc, EventTargetImpl>>,
    ) {
        if let Some(data) = target.idb.get(self.gc) {
            data.parent.set(self.gc, parent);
        }
    }

    pub fn idb_target_db(
        &self,
        target: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, EventTargetImpl>> {
        target.idb.get(self.gc)?.db.get(self.gc)
    }

    pub fn set_idb_target_db(
        &self,
        target: Gc<'gc, EventTargetImpl>,
        db: Option<Gc<'gc, EventTargetImpl>>,
    ) {
        if let Some(data) = target.idb.get(self.gc) {
            data.db.set(self.gc, db);
        }
    }

    pub fn idb_target_transaction(
        &self,
        target: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, EventTargetImpl>> {
        target.idb.get(self.gc)?.transaction.get(self.gc)
    }

    pub fn set_idb_target_transaction(
        &self,
        target: Gc<'gc, EventTargetImpl>,
        transaction: Option<Gc<'gc, EventTargetImpl>>,
    ) {
        if let Some(data) = target.idb.get(self.gc) {
            data.transaction.set(self.gc, transaction);
        }
    }

    pub fn idb_result_edge(&self, target: Gc<'gc, EventTargetImpl>) -> Option<&'gc JsEdge> {
        Some(&target.idb.get(self.gc)?.into_ref().result_edge)
    }

    pub fn idb_result_cache(
        &self,
        target: Gc<'gc, EventTargetImpl>,
    ) -> Option<(&'gc JsEdge, bool)> {
        let data = target.idb.get(self.gc)?;
        Some((&data.into_ref().result_edge, data.result_cached.get()))
    }

    pub fn set_idb_result_cached(&self, target: Gc<'gc, EventTargetImpl>, cached: bool) {
        if let Some(data) = target.idb.get(self.gc) {
            data.result_cached.set(cached);
        }
    }

    pub fn idb_request_source_store(
        &self,
        target: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, IdbObjectStore>> {
        target.idb.get(self.gc)?.source_store.get(self.gc)
    }

    pub fn set_idb_request_source_store(
        &self,
        target: Gc<'gc, EventTargetImpl>,
        store: Option<Gc<'gc, IdbObjectStore>>,
    ) {
        if let Some(data) = target.idb.get(self.gc) {
            data.source_store.set(self.gc, store);
        }
    }

    pub fn idb_request_source_index(
        &self,
        target: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, IdbIndex>> {
        target.idb.get(self.gc)?.source_index.get(self.gc)
    }

    pub fn set_idb_request_source_index(
        &self,
        target: Gc<'gc, EventTargetImpl>,
        index: Option<Gc<'gc, IdbIndex>>,
    ) {
        if let Some(data) = target.idb.get(self.gc) {
            data.source_index.set(self.gc, index);
        }
    }

    pub fn idb_request_source_cursor(
        &self,
        target: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, IdbCursor>> {
        target.idb.get(self.gc)?.source_cursor.get(self.gc)
    }

    pub fn set_idb_request_source_cursor(
        &self,
        target: Gc<'gc, EventTargetImpl>,
        cursor: Option<Gc<'gc, IdbCursor>>,
    ) {
        if let Some(data) = target.idb.get(self.gc) {
            data.source_cursor.set(self.gc, cursor);
        }
    }

    pub fn idb_request_cursor(
        &self,
        target: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, IdbCursor>> {
        target.idb.get(self.gc)?.request_cursor.get(self.gc)
    }

    pub fn set_idb_request_cursor(
        &self,
        target: Gc<'gc, EventTargetImpl>,
        cursor: Option<Gc<'gc, IdbCursor>>,
    ) {
        if let Some(data) = target.idb.get(self.gc) {
            data.request_cursor.set(self.gc, cursor);
        }
    }

    pub fn idb_tx_find_store(
        &self,
        tx: Gc<'gc, EventTargetImpl>,
        store_id: i64,
    ) -> Option<Gc<'gc, IdbObjectStore>> {
        let list = tx.idb.get(self.gc)?.tx_stores.get(self.gc)?;
        for i in 0..list.len() {
            let store = list.get(self.gc, i)?;
            let matched = self.with_idb_object_store(store, |st| st.store_id == store_id)?;
            if matched {
                return Some(store);
            }
        }
        None
    }

    pub fn idb_tx_register_store(
        &self,
        tx: Gc<'gc, EventTargetImpl>,
        store: Gc<'gc, IdbObjectStore>,
    ) {
        let Some(data) = tx.idb.get(self.gc) else {
            return;
        };
        let list = match data.tx_stores.get(self.gc) {
            Some(list) => list,
            None => {
                let list = HeapVector::new(self.gc, 2);
                data.tx_stores.set(self.gc, Some(list));
                list
            }
        };
        for i in 0..list.len() {
            if let Some(existing) = list.get(self.gc, i)
                && Gc::ptr_eq(existing, store)
            {
                return;
            }
        }
        list.push(self.gc, store);
    }

    pub fn idb_tx_stores(&self, tx: Gc<'gc, EventTargetImpl>) -> Vec<Gc<'gc, IdbObjectStore>> {
        let Some(list) = tx.idb.get(self.gc).and_then(|d| d.tx_stores.get(self.gc)) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(list.len());
        for i in 0..list.len() {
            if let Some(store) = list.get(self.gc, i) {
                out.push(store);
            }
        }
        out
    }

    pub fn idb_tx_push_request(
        &self,
        tx: Gc<'gc, EventTargetImpl>,
        request: Gc<'gc, EventTargetImpl>,
    ) {
        if let Some(data) = tx.idb.get(self.gc) {
            vec_push_unique(self, &data.tx_requests, request);
        }
    }

    pub fn idb_tx_remove_request(
        &self,
        tx: Gc<'gc, EventTargetImpl>,
        request: Gc<'gc, EventTargetImpl>,
    ) {
        if let Some(data) = tx.idb.get(self.gc) {
            vec_remove(self, &data.tx_requests, request);
        }
    }

    pub fn idb_tx_take_requests(
        &self,
        tx: Gc<'gc, EventTargetImpl>,
    ) -> Vec<Gc<'gc, EventTargetImpl>> {
        let Some(list) = tx.idb.get(self.gc).and_then(|d| d.tx_requests.get(self.gc)) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(list.len());
        while let Some(item) = list.get(self.gc, 0) {
            list.remove(self.gc, 0);
            out.push(item);
        }
        out
    }

    pub fn idb_error_cache(&self, target: Gc<'gc, EventTargetImpl>) -> Option<(&'gc JsEdge, bool)> {
        let data = target.idb.get(self.gc)?;
        let cached = data.error_cached.get();
        Some((&data.into_ref().error_edge, cached))
    }

    pub fn set_idb_error_cached(&self, target: Gc<'gc, EventTargetImpl>, cached: bool) {
        if let Some(data) = target.idb.get(self.gc) {
            data.error_cached.set(cached);
        }
    }

    /// Exclusively accesses `target`'s [`IdbTargetState`] via take/put-back.
    pub fn with_idb_state<R>(
        &self,
        target: Gc<'gc, EventTargetImpl>,
        f: impl FnOnce(&mut IdbTargetState) -> R,
    ) -> Option<R> {
        let data = target.idb.get(self.gc)?;
        let mut state = data.state.take()?;
        let out = f(&mut state);
        data.state.set(Some(state));
        Some(out)
    }

    pub fn idb_scope_id(&self, context: Gc<'gc, ExecutionContext>) -> u64 {
        context
            .indexed_db
            .get(self.gc)
            .map_or(0, |data| data.scope_id.get())
    }

    pub fn set_idb_scope_id(&self, context: Gc<'gc, ExecutionContext>, scope_id: u64) {
        ensure_context_data(self, context).scope_id.set(scope_id);
    }

    pub fn idb_register_request(
        &self,
        context: Gc<'gc, ExecutionContext>,
        request: Gc<'gc, EventTargetImpl>,
    ) {
        let data = ensure_context_data(self, context);
        vec_push_unique(self, &data.pending_requests, request);
    }

    pub fn idb_unregister_request(
        &self,
        context: Gc<'gc, ExecutionContext>,
        request: Gc<'gc, EventTargetImpl>,
    ) {
        if let Some(data) = context.indexed_db.get(self.gc) {
            vec_remove(self, &data.pending_requests, request);
        }
    }

    pub fn idb_find_request(
        &self,
        context: Gc<'gc, ExecutionContext>,
        request_id: u64,
    ) -> Option<Gc<'gc, EventTargetImpl>> {
        let list = context
            .indexed_db
            .get(self.gc)?
            .pending_requests
            .get(self.gc)?;
        for i in 0..list.len() {
            let item = list.get(self.gc, i)?;
            let matched = self.with_idb_state(item, |state| {
                matches!(state, IdbTargetState::Request { request_id: id, .. } if *id == request_id)
            })?;
            if matched {
                return Some(item);
            }
        }
        None
    }

    pub fn idb_clear_request_transaction(
        &self,
        context: Gc<'gc, ExecutionContext>,
        tx: Gc<'gc, EventTargetImpl>,
    ) {
        let Some(list) = context
            .indexed_db
            .get(self.gc)
            .and_then(|data| data.pending_requests.get(self.gc))
        else {
            return;
        };
        for i in 0..list.len() {
            if let Some(req) = list.get(self.gc, i)
                && let Some(req_tx) = self.idb_target_transaction(req)
                && Gc::ptr_eq(req_tx, tx)
            {
                self.set_idb_target_transaction(req, None);
                self.set_idb_event_parent(req, None);
            }
        }
    }

    pub fn idb_register_connection(
        &self,
        context: Gc<'gc, ExecutionContext>,
        db: Gc<'gc, EventTargetImpl>,
    ) {
        let data = ensure_context_data(self, context);
        vec_push_unique(self, &data.open_connections, db);
    }

    pub fn idb_unregister_connection(
        &self,
        context: Gc<'gc, ExecutionContext>,
        db: Gc<'gc, EventTargetImpl>,
    ) {
        if let Some(data) = context.indexed_db.get(self.gc) {
            vec_remove(self, &data.open_connections, db);
        }
    }

    pub fn idb_find_connection(
        &self,
        context: Gc<'gc, ExecutionContext>,
        connection_id: u64,
    ) -> Option<Gc<'gc, EventTargetImpl>> {
        let list = context
            .indexed_db
            .get(self.gc)?
            .open_connections
            .get(self.gc)?;
        for i in 0..list.len() {
            let item = list.get(self.gc, i)?;
            let matched = self.with_idb_state(item, |state| {
                matches!(state, IdbTargetState::Database { connection_id: id, .. } if *id == connection_id)
            })?;
            if matched {
                return Some(item);
            }
        }
        None
    }

    pub fn idb_register_transaction(
        &self,
        context: Gc<'gc, ExecutionContext>,
        tx: Gc<'gc, EventTargetImpl>,
    ) {
        let data = ensure_context_data(self, context);
        vec_push_unique(self, &data.active_transactions, tx);
    }

    pub fn idb_unregister_transaction(
        &self,
        context: Gc<'gc, ExecutionContext>,
        tx: Gc<'gc, EventTargetImpl>,
    ) {
        if let Some(data) = context.indexed_db.get(self.gc) {
            vec_remove(self, &data.active_transactions, tx);
            vec_remove(self, &data.pending_deactivate, tx);
        }
    }

    pub fn idb_find_transaction(
        &self,
        context: Gc<'gc, ExecutionContext>,
        transaction_id: u64,
    ) -> Option<Gc<'gc, EventTargetImpl>> {
        let list = context
            .indexed_db
            .get(self.gc)?
            .active_transactions
            .get(self.gc)?;
        for i in 0..list.len() {
            let item = list.get(self.gc, i)?;
            let matched = self.with_idb_state(item, |state| {
                matches!(state, IdbTargetState::Transaction { transaction_id: id, .. } if *id == transaction_id)
            })?;
            if matched {
                return Some(item);
            }
        }
        None
    }

    pub fn idb_has_active_transactions_for_db(
        &self,
        context: Gc<'gc, ExecutionContext>,
        db: Gc<'gc, EventTargetImpl>,
    ) -> bool {
        let Some(list) = context
            .indexed_db
            .get(self.gc)
            .and_then(|data| data.active_transactions.get(self.gc))
        else {
            return false;
        };
        for i in 0..list.len() {
            if let Some(tx) = list.get(self.gc, i)
                && let Some(owner) = self.idb_target_db(tx)
                && Gc::ptr_eq(owner, db)
            {
                return true;
            }
        }
        false
    }

    pub fn idb_queue_deactivate(
        &self,
        context: Gc<'gc, ExecutionContext>,
        tx: Gc<'gc, EventTargetImpl>,
    ) {
        let data = ensure_context_data(self, context);
        vec_push_unique(self, &data.pending_deactivate, tx);
    }

    pub fn idb_take_pending_deactivate(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> Vec<Gc<'gc, EventTargetImpl>> {
        let Some(data) = context.indexed_db.get(self.gc) else {
            return Vec::new();
        };
        let Some(list) = data.pending_deactivate.get(self.gc) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(list.len());
        while let Some(item) = list.get(self.gc, 0) {
            list.remove(self.gc, 0);
            out.push(item);
        }
        out
    }

    pub fn idb_register_databases_promise(
        &self,
        context: Gc<'gc, ExecutionContext>,
        request_id: u64,
        promise_id: u64,
    ) {
        let data = ensure_context_data(self, context);
        let mut map = data.databases_promises.take().unwrap_or_default();
        map.push((request_id, promise_id));
        data.databases_promises.set(Some(map));
    }

    /// Whether `request_id` is a `databases()` call `context` waits on.
    pub fn idb_has_databases_promise(
        &self,
        context: Gc<'gc, ExecutionContext>,
        request_id: u64,
    ) -> bool {
        let Some(data) = context.indexed_db.get(self.gc) else {
            return false;
        };
        let map = data.databases_promises.take().unwrap_or_default();
        let found = map.iter().any(|&(req, _)| req == request_id);
        data.databases_promises.set(Some(map));
        found
    }

    pub fn idb_take_databases_promise(
        &self,
        context: Gc<'gc, ExecutionContext>,
        request_id: u64,
    ) -> Option<u64> {
        let data = context.indexed_db.get(self.gc)?;
        let mut map = data.databases_promises.take()?;
        let found = map
            .iter()
            .position(|&(req, _)| req == request_id)
            .map(|idx| map.swap_remove(idx).1);
        data.databases_promises.set(Some(map));
        found
    }

    /// Clears all rooted IndexedDB requests, connections, transactions, and
    /// pending `databases()` promises for an unloaded execution context,
    /// returning its `scope_id` (if assigned) so the host can notify the
    /// browser with `ForgetScope`.
    pub fn clear_execution_context_indexed_db(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> Option<u64> {
        let data = context.indexed_db.get(self.gc)?;
        let scope_id = data.scope_id.replace(0);
        data.pending_requests.set(self.gc, None);
        data.open_connections.set(self.gc, None);
        data.active_transactions.set(self.gc, None);
        data.pending_deactivate.set(self.gc, None);
        data.databases_promises.set(None);
        (scope_id != 0).then_some(scope_id)
    }

    /// Returns `(pending_requests, open_connections, active_transactions)` for
    /// keepalive diagnostics and tests.
    pub fn idb_counts_for_testing(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> (usize, usize, usize) {
        let Some(data) = context.indexed_db.get(self.gc) else {
            return (0, 0, 0);
        };
        let reqs = data.pending_requests.get(self.gc).map_or(0, |v| v.len());
        let conns = data.open_connections.get(self.gc).map_or(0, |v| v.len());
        let txs = data.active_transactions.get(self.gc).map_or(0, |v| v.len());
        (reqs, conns, txs)
    }
}
