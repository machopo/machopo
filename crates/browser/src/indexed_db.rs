//! Thin browser-side glue attaching [`indexed_db::IndexedDbContext`] to a
//! [`crate::StoragePartition`] and routing outbound [`IdbEvent`]s straight back
//! to each execution context's [`RendererSender`] without hopping through the
//! browser UI thread.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Instant;

use ::indexed_db::{
    ClientId, ConnectionId, CursorId, IdbError, IdbEvent, IndexBackfillEntry, IndexKeys,
    IndexedDbContext, QuerySource, RecordInput, RequestId, TransactionId, TxOp, TxOpResult,
};
use protocol::BigBuffer;
use protocol::indexed_db::{
    IdbClientEvent, IdbHostRequest, IdbKeyPath, IdbWireCursorEntry, IdbWireError,
    IdbWireIndexBackfillEntry, IdbWireIndexKeys, IdbWireOp, IdbWireOpResult, IdbWireQuerySource,
    IdbWireRecord, IdbWireResolvedIndexKeys, MAX_IPC_PAYLOAD_BYTES,
};
use protocol::renderer::RendererMsg;
use protocol::{SharedWorkerToken, WorkerToken};
use renderer::RendererSender;
use site::StorageKey;

use crate::Profile;

const DIRNAME: &str = "IndexedDB";
const MAX_SCOPE_STORES: usize = 100_000;
const MAX_ERROR_MESSAGE_BYTES: usize = 512;

#[derive(Clone)]
struct ClientRoute {
    renderer_id: u64,
    worker: Option<WorkerToken>,
    scope_id: u64,
    to_renderer: RendererSender,
}

struct RouterState {
    next_client_id: u64,
    clients: HashMap<ClientId, ClientRoute>,
    shared_workers: HashMap<(u64, SharedWorkerToken), ClientId>,
}

impl Default for RouterState {
    fn default() -> Self {
        Self {
            next_client_id: 1,
            clients: HashMap::new(),
            shared_workers: HashMap::new(),
        }
    }
}

/// Per-`StoragePartition` wrapper owning the background [`IndexedDbContext`]
/// thread and the `ClientId -> RendererSender` return table.
#[derive(Clone)]
pub struct IndexedDbHost {
    context: IndexedDbContext,
    router: Arc<RwLock<RouterState>>,
}

impl IndexedDbHost {
    /// Starts the profile's IndexedDB background thread (persisting under
    /// `<profile>/IndexedDB/` for disk profiles, or purely in memory).
    pub fn new(profile: &Profile) -> Self {
        let dir = profile.dir().map(|path| path.join(DIRNAME));
        let router: Arc<RwLock<RouterState>> = Arc::new(RwLock::new(RouterState::default()));
        let event_router = Arc::clone(&router);
        let context = IndexedDbContext::new(
            dir,
            Arc::new(move |client, event| {
                let Some(wire_event) = to_wire_event(event) else {
                    return;
                };
                let route = {
                    let guard = event_router.read().unwrap_or_else(|e| e.into_inner());
                    guard.clients.get(&client).cloned()
                };
                if let Some(route) = route {
                    let _ = route.to_renderer.send(
                        None,
                        RendererMsg::IndexedDb {
                            worker: route.worker,
                            scope_id: route.scope_id,
                            event: wire_event,
                        },
                    );
                }
            }),
        );
        Self { context, router }
    }

    /// Allocates a browser-side [`ClientId`] bound to one document scope or
    /// worker inside `renderer_id`.
    pub(crate) fn register_client(
        &self,
        renderer_id: u64,
        worker: Option<WorkerToken>,
        scope_id: u64,
        to_renderer: RendererSender,
    ) -> Option<ClientId> {
        let mut guard = self.router.write().unwrap_or_else(|e| e.into_inner());
        let raw = guard.next_client_id;
        guard.next_client_id = raw.checked_add(1)?;
        let client = ClientId(raw);
        guard.clients.insert(
            client,
            ClientRoute {
                renderer_id,
                worker,
                scope_id,
                to_renderer,
            },
        );
        if let Some(WorkerToken::Shared(token)) = worker {
            guard.shared_workers.insert((renderer_id, token), client);
        }
        Some(client)
    }

    /// Forwards an already-authorized request for `client` using the trusted
    /// `storage_key` resolved on `IoThreadHost`.
    pub(crate) fn dispatch(
        &self,
        client: ClientId,
        storage_key: StorageKey,
        request: IdbHostRequest,
        reply_to: &(Option<WorkerToken>, u64, &RendererSender),
    ) {
        let max_name_units = MAX_IPC_PAYLOAD_BYTES / 2;
        match request {
            IdbHostRequest::Databases { request_id, .. } => {
                self.context
                    .databases(client, RequestId(request_id), storage_key);
            }
            IdbHostRequest::Open {
                request_id,
                name,
                version,
                ..
            } => {
                if name.len() > max_name_units {
                    send_event(
                        reply_to,
                        IdbClientEvent::OpenError {
                            request_id,
                            error: IdbWireError::PayloadTooLarge,
                        },
                    );
                    return;
                }
                self.context.open_database(
                    client,
                    RequestId(request_id),
                    storage_key,
                    name,
                    version,
                );
            }
            IdbHostRequest::DeleteDatabase {
                request_id, name, ..
            } => {
                if name.len() > max_name_units {
                    send_event(
                        reply_to,
                        IdbClientEvent::DeleteError {
                            request_id,
                            error: IdbWireError::PayloadTooLarge,
                        },
                    );
                    return;
                }
                self.context
                    .delete_database(client, RequestId(request_id), storage_key, name);
            }
            IdbHostRequest::AckVersionChange {
                connection_id,
                request_id,
                ..
            } => {
                self.context.ack_version_change(
                    client,
                    ConnectionId(connection_id),
                    RequestId(request_id),
                );
            }
            IdbHostRequest::CloseConnection { connection_id, .. } => {
                self.context
                    .close_connection(client, ConnectionId(connection_id));
            }
            IdbHostRequest::BeginTransaction {
                connection_id,
                transaction_id,
                mode,
                scope,
                ..
            } => {
                if scope.len() > MAX_SCOPE_STORES {
                    send_event(
                        reply_to,
                        IdbClientEvent::TransactionAbort {
                            transaction_id,
                            error: IdbWireError::PayloadTooLarge,
                        },
                    );
                    return;
                }
                self.context.begin_transaction(
                    client,
                    ConnectionId(connection_id),
                    TransactionId(transaction_id),
                    mode,
                    scope,
                );
            }
            IdbHostRequest::SubmitOp {
                transaction_id,
                request_id,
                op,
                ..
            } => {
                let is_populate = matches!(op, IdbWireOp::PopulateIndex { .. });
                match validate_and_convert_op(op, max_name_units) {
                    Ok(tx_op) => {
                        self.context.submit_op(
                            client,
                            TransactionId(transaction_id),
                            RequestId(request_id),
                            tx_op,
                        );
                    }
                    Err(error) => {
                        if is_populate {
                            // Abort the upgrade transaction so an invalid or
                            // oversized backfill reply never wedges the barrier.
                            self.context.abort_transaction(
                                client,
                                TransactionId(transaction_id),
                                from_wire_error(error),
                            );
                        } else {
                            send_event(
                                reply_to,
                                IdbClientEvent::OpResult {
                                    transaction_id,
                                    request_id,
                                    result: Err(error),
                                },
                            );
                        }
                    }
                }
            }
            IdbHostRequest::CommitTransaction { transaction_id, .. } => {
                self.context
                    .commit_transaction(client, TransactionId(transaction_id));
            }
            IdbHostRequest::AbortTransaction {
                transaction_id,
                error,
                ..
            } => {
                self.context.abort_transaction(
                    client,
                    TransactionId(transaction_id),
                    from_wire_error(error),
                );
            }
            IdbHostRequest::ForgetScope { .. } => {}
        }
    }

    /// Sends an immediate `Abort` reply for factory requests that raced ahead
    /// of loader or worker teardown.
    pub(crate) fn abort_stale_request(
        request: &IdbHostRequest,
        worker: Option<WorkerToken>,
        scope_id: u64,
        to_renderer: &RendererSender,
    ) {
        let event = match request {
            IdbHostRequest::Databases { request_id, .. } => IdbClientEvent::DatabasesResult {
                request_id: *request_id,
                result: Err(IdbWireError::Abort),
            },
            IdbHostRequest::Open { request_id, .. } => IdbClientEvent::OpenError {
                request_id: *request_id,
                error: IdbWireError::Abort,
            },
            IdbHostRequest::DeleteDatabase { request_id, .. } => IdbClientEvent::DeleteError {
                request_id: *request_id,
                error: IdbWireError::Abort,
            },
            IdbHostRequest::BeginTransaction { transaction_id, .. } => {
                IdbClientEvent::TransactionAbort {
                    transaction_id: *transaction_id,
                    error: IdbWireError::Abort,
                }
            }
            IdbHostRequest::SubmitOp {
                transaction_id,
                request_id,
                ..
            } => IdbClientEvent::OpResult {
                transaction_id: *transaction_id,
                request_id: *request_id,
                result: Err(IdbWireError::Abort),
            },
            IdbHostRequest::AckVersionChange { .. }
            | IdbHostRequest::CloseConnection { .. }
            | IdbHostRequest::CommitTransaction { .. }
            | IdbHostRequest::AbortTransaction { .. }
            | IdbHostRequest::ForgetScope { .. } => return,
        };
        send_event(&(worker, scope_id, to_renderer), event);
    }

    /// Unregisters a single document or worker client and releases its locks.
    pub(crate) fn forget_client(&self, client: ClientId) {
        {
            let mut guard = self.router.write().unwrap_or_else(|e| e.into_inner());
            if let Some(route) = guard.clients.remove(&client)
                && let Some(WorkerToken::Shared(token)) = route.worker
            {
                guard.shared_workers.remove(&(route.renderer_id, token));
            }
        }
        self.context.forget_client(client);
    }

    /// Unregisters a shared worker from either the UI or IO thread.
    pub(crate) fn forget_shared_worker(&self, renderer_id: u64, token: SharedWorkerToken) {
        let client = {
            let mut guard = self.router.write().unwrap_or_else(|e| e.into_inner());
            let client = guard.shared_workers.remove(&(renderer_id, token));
            if let Some(id) = client {
                guard.clients.remove(&id);
            }
            client
        };
        if let Some(client) = client {
            self.context.forget_client(client);
        }
    }

    /// Unregisters every execution context owned by `renderer_id`.
    pub(crate) fn forget_renderer(&self, renderer_id: u64) {
        let doomed: Vec<ClientId> = {
            let mut guard = self.router.write().unwrap_or_else(|e| e.into_inner());
            guard
                .shared_workers
                .retain(|(rid, _), _| *rid != renderer_id);
            let mut ids = Vec::new();
            guard.clients.retain(|id, route| {
                if route.renderer_id == renderer_id {
                    ids.push(*id);
                    false
                } else {
                    true
                }
            });
            ids
        };
        for client in doomed {
            self.context.forget_client(client);
        }
    }

    pub(crate) fn close(&self) {
        self.context.close();
    }

    pub(crate) fn closed_by(&self, deadline: Instant) -> bool {
        self.context.closed_by(deadline)
    }
}

fn send_event(target: &(Option<WorkerToken>, u64, &RendererSender), event: IdbClientEvent) {
    let _ = target.2.send(
        None,
        RendererMsg::IndexedDb {
            worker: target.0,
            scope_id: target.1,
            event,
        },
    );
}

fn to_wire_error(err: IdbError) -> IdbWireError {
    match err {
        IdbError::Security => IdbWireError::Security,
        IdbError::Version => IdbWireError::Version,
        IdbError::Abort => IdbWireError::Abort,
        IdbError::Constraint => IdbWireError::Constraint,
        IdbError::Data => IdbWireError::Data,
        IdbError::InvalidAccess => IdbWireError::InvalidAccess,
        IdbError::InvalidState => IdbWireError::InvalidState,
        IdbError::NotFound => IdbWireError::NotFound,
        IdbError::ReadOnly => IdbWireError::ReadOnly,
        IdbError::Syntax => IdbWireError::Syntax,
        IdbError::TransactionInactive => IdbWireError::TransactionInactive,
        IdbError::PayloadTooLarge => IdbWireError::PayloadTooLarge,
        IdbError::Unknown(msg) => IdbWireError::Unknown(msg),
    }
}

fn from_wire_error(err: IdbWireError) -> IdbError {
    match err {
        IdbWireError::Security => IdbError::Security,
        IdbWireError::Version => IdbError::Version,
        IdbWireError::Abort => IdbError::Abort,
        IdbWireError::Constraint => IdbError::Constraint,
        IdbWireError::Data => IdbError::Data,
        IdbWireError::InvalidAccess => IdbError::InvalidAccess,
        IdbWireError::InvalidState => IdbError::InvalidState,
        IdbWireError::NotFound => IdbError::NotFound,
        IdbWireError::ReadOnly => IdbError::ReadOnly,
        IdbWireError::Syntax => IdbError::Syntax,
        IdbWireError::TransactionInactive => IdbError::TransactionInactive,
        IdbWireError::PayloadTooLarge => IdbError::PayloadTooLarge,
        IdbWireError::Unknown(mut msg) => {
            if msg.len() > MAX_ERROR_MESSAGE_BYTES {
                let mut end = MAX_ERROR_MESSAGE_BYTES;
                while end > 0 && !msg.is_char_boundary(end) {
                    end = end.saturating_sub(1);
                }
                msg.truncate(end);
            }
            IdbError::Unknown(msg)
        }
    }
}

fn to_wire_event(event: IdbEvent) -> Option<IdbClientEvent> {
    Some(match event {
        IdbEvent::DatabasesResult { request_id, result } => IdbClientEvent::DatabasesResult {
            request_id: request_id.0,
            result: result.map_err(to_wire_error),
        },
        IdbEvent::VersionChange {
            connection_id,
            request_id,
            old_version,
            new_version,
        } => IdbClientEvent::VersionChange {
            connection_id: connection_id.0,
            request_id: request_id.0,
            old_version,
            new_version,
        },
        IdbEvent::Blocked {
            request_id,
            old_version,
            new_version,
        } => IdbClientEvent::Blocked {
            request_id: request_id.0,
            old_version,
            new_version,
        },
        IdbEvent::UpgradeNeeded {
            request_id,
            connection_id,
            transaction_id,
            old_version,
            new_version,
            metadata,
        } => IdbClientEvent::UpgradeNeeded {
            request_id: request_id.0,
            connection_id: connection_id.0,
            transaction_id: transaction_id.0,
            old_version,
            new_version,
            metadata,
        },
        IdbEvent::OpenSuccess {
            request_id,
            connection_id,
            metadata,
        } => IdbClientEvent::OpenSuccess {
            request_id: request_id.0,
            connection_id: connection_id.0,
            metadata,
        },
        IdbEvent::OpenError { request_id, error } => IdbClientEvent::OpenError {
            request_id: request_id.0,
            error: to_wire_error(error),
        },
        IdbEvent::DeleteSuccess {
            request_id,
            old_version,
        } => IdbClientEvent::DeleteSuccess {
            request_id: request_id.0,
            old_version,
        },
        IdbEvent::DeleteError { request_id, error } => IdbClientEvent::DeleteError {
            request_id: request_id.0,
            error: to_wire_error(error),
        },
        IdbEvent::OpResult {
            transaction_id,
            request_id,
            result,
        } => {
            let wire_result = match result {
                Ok(op_result) => Ok(to_wire_op_result(op_result)?),
                Err(err) => Err(to_wire_error(err)),
            };
            IdbClientEvent::OpResult {
                transaction_id: transaction_id.0,
                request_id: request_id.0,
                result: wire_result,
            }
        }
        IdbEvent::TransactionComplete { transaction_id } => IdbClientEvent::TransactionComplete {
            transaction_id: transaction_id.0,
        },
        IdbEvent::TransactionAbort {
            transaction_id,
            error,
        } => IdbClientEvent::TransactionAbort {
            transaction_id: transaction_id.0,
            error: to_wire_error(error),
        },
        IdbEvent::ConnectionClosed { connection_id } => IdbClientEvent::ConnectionClosed {
            connection_id: connection_id.0,
        },
    })
}

fn validate_key_path_bounds(key_path: &IdbKeyPath, max_units: usize) -> Result<(), IdbWireError> {
    match key_path {
        IdbKeyPath::Single(path) => {
            if path.len() > max_units {
                return Err(IdbWireError::PayloadTooLarge);
            }
        }
        IdbKeyPath::Sequence(paths) => {
            if paths.len() > MAX_SCOPE_STORES {
                return Err(IdbWireError::PayloadTooLarge);
            }
            let mut total: usize = 0;
            for path in paths {
                total = total
                    .checked_add(path.len())
                    .ok_or(IdbWireError::PayloadTooLarge)?;
                if total > max_units {
                    return Err(IdbWireError::PayloadTooLarge);
                }
            }
        }
    }
    Ok(())
}

fn convert_query_source(source: IdbWireQuerySource) -> QuerySource {
    match source {
        IdbWireQuerySource::ObjectStore { store_id } => QuerySource::ObjectStore { store_id },
        IdbWireQuerySource::Index { store_id, index_id } => {
            QuerySource::Index { store_id, index_id }
        }
    }
}

fn validate_wire_index_keys(
    groups: &[IdbWireIndexKeys],
    total_bytes: &mut usize,
) -> Result<(), IdbWireError> {
    if groups.len() > MAX_SCOPE_STORES {
        return Err(IdbWireError::PayloadTooLarge);
    }
    for group in groups {
        *total_bytes = total_bytes
            .checked_add(1)
            .ok_or(IdbWireError::PayloadTooLarge)?;
        if *total_bytes > MAX_IPC_PAYLOAD_BYTES {
            return Err(IdbWireError::PayloadTooLarge);
        }
        for key in &group.keys {
            key.validate_within_budget(total_bytes, MAX_IPC_PAYLOAD_BYTES)?;
        }
    }
    Ok(())
}

fn validate_resolved_index_keys(
    groups: Vec<IdbWireResolvedIndexKeys>,
    total_bytes: &mut usize,
) -> Result<Vec<IndexKeys>, IdbWireError> {
    if groups.len() > MAX_SCOPE_STORES {
        return Err(IdbWireError::PayloadTooLarge);
    }
    let mut out = Vec::with_capacity(groups.len());
    for group in groups {
        *total_bytes = total_bytes
            .checked_add(1)
            .ok_or(IdbWireError::PayloadTooLarge)?;
        if *total_bytes > MAX_IPC_PAYLOAD_BYTES {
            return Err(IdbWireError::PayloadTooLarge);
        }
        for key in &group.keys {
            let cost = key.as_bytes().len().max(1);
            *total_bytes = total_bytes
                .checked_add(cost)
                .ok_or(IdbWireError::PayloadTooLarge)?;
            if *total_bytes > MAX_IPC_PAYLOAD_BYTES {
                return Err(IdbWireError::PayloadTooLarge);
            }
            key.validate().map_err(|_| IdbWireError::Data)?;
        }
        out.push(IndexKeys {
            index_id: group.index_id,
            keys: group.keys,
        });
    }
    Ok(out)
}

fn validate_backfill(
    entries: Vec<IdbWireIndexBackfillEntry>,
) -> Result<Vec<IndexBackfillEntry>, IdbWireError> {
    let mut total_bytes = 0_usize;
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let pk_cost = entry.primary_key.as_bytes().len().max(1);
        total_bytes = total_bytes
            .checked_add(pk_cost)
            .ok_or(IdbWireError::PayloadTooLarge)?;
        if total_bytes > MAX_IPC_PAYLOAD_BYTES {
            return Err(IdbWireError::PayloadTooLarge);
        }
        entry
            .primary_key
            .validate()
            .map_err(|_| IdbWireError::Data)?;
        for key in &entry.keys {
            let cost = key.as_bytes().len().max(1);
            total_bytes = total_bytes
                .checked_add(cost)
                .ok_or(IdbWireError::PayloadTooLarge)?;
            if total_bytes > MAX_IPC_PAYLOAD_BYTES {
                return Err(IdbWireError::PayloadTooLarge);
            }
            key.validate().map_err(|_| IdbWireError::Data)?;
        }
        out.push(IndexBackfillEntry {
            primary_key: entry.primary_key,
            keys: entry.keys,
        });
    }
    Ok(out)
}

fn validate_and_convert_op(op: IdbWireOp, max_name_units: usize) -> Result<TxOp, IdbWireError> {
    Ok(match op {
        IdbWireOp::CreateObjectStore {
            store_id,
            name,
            key_path,
            auto_increment,
        } => {
            if name.len() > max_name_units {
                return Err(IdbWireError::PayloadTooLarge);
            }
            if let Some(ref kp) = key_path {
                validate_key_path_bounds(kp, max_name_units)?;
            }
            TxOp::CreateObjectStore {
                store_id,
                name,
                key_path,
                auto_increment,
            }
        }
        IdbWireOp::DeleteObjectStore { store_id } => TxOp::DeleteObjectStore { store_id },
        IdbWireOp::RenameObjectStore { store_id, new_name } => {
            if new_name.len() > max_name_units {
                return Err(IdbWireError::PayloadTooLarge);
            }
            TxOp::RenameObjectStore { store_id, new_name }
        }
        IdbWireOp::CreateIndex {
            store_id,
            index_id,
            name,
            key_path,
            unique,
            multi_entry,
        } => {
            if name.len() > max_name_units {
                return Err(IdbWireError::PayloadTooLarge);
            }
            validate_key_path_bounds(&key_path, max_name_units)?;
            TxOp::CreateIndex {
                store_id,
                index_id,
                name,
                key_path,
                unique,
                multi_entry,
                backfill: Vec::new(),
            }
        }
        IdbWireOp::PopulateIndex {
            store_id,
            index_id,
            entries,
        } => TxOp::PopulateIndex {
            store_id,
            index_id,
            entries: validate_backfill(entries)?,
        },
        IdbWireOp::DeleteIndex { store_id, index_id } => TxOp::DeleteIndex { store_id, index_id },
        IdbWireOp::RenameIndex {
            store_id,
            index_id,
            new_name,
        } => {
            if new_name.len() > max_name_units {
                return Err(IdbWireError::PayloadTooLarge);
            }
            TxOp::RenameIndex {
                store_id,
                index_id,
                new_name,
            }
        }
        IdbWireOp::Put {
            store_id,
            key,
            value,
            index_keys,
            no_overwrite,
        } => {
            let mut total_bytes = value.len();
            if total_bytes > MAX_IPC_PAYLOAD_BYTES {
                return Err(IdbWireError::PayloadTooLarge);
            }
            if let Some(ref encoded) = key {
                total_bytes = total_bytes
                    .checked_add(encoded.as_bytes().len())
                    .ok_or(IdbWireError::PayloadTooLarge)?;
                if total_bytes > MAX_IPC_PAYLOAD_BYTES {
                    return Err(IdbWireError::PayloadTooLarge);
                }
                encoded.validate().map_err(|_| IdbWireError::Data)?;
            }
            validate_wire_index_keys(&index_keys, &mut total_bytes)?;
            TxOp::Put {
                store_id,
                record: RecordInput {
                    key,
                    value: Vec::from(value),
                    blobs: Vec::new(),
                    index_keys,
                    no_overwrite,
                },
            }
        }
        IdbWireOp::Delete { store_id, range } => {
            range.validate().map_err(|_| IdbWireError::Data)?;
            TxOp::Delete { store_id, range }
        }
        IdbWireOp::Clear { store_id } => TxOp::Clear { store_id },
        IdbWireOp::Get { source, range } => {
            range.validate().map_err(|_| IdbWireError::Data)?;
            TxOp::Get {
                source: convert_query_source(source),
                range,
            }
        }
        IdbWireOp::GetKey { source, range } => {
            range.validate().map_err(|_| IdbWireError::Data)?;
            TxOp::GetKey {
                source: convert_query_source(source),
                range,
            }
        }
        IdbWireOp::GetAll {
            source,
            range,
            count,
        } => {
            range.validate().map_err(|_| IdbWireError::Data)?;
            TxOp::GetAll {
                source: convert_query_source(source),
                range,
                count,
            }
        }
        IdbWireOp::GetAllKeys {
            source,
            range,
            count,
        } => {
            range.validate().map_err(|_| IdbWireError::Data)?;
            TxOp::GetAllKeys {
                source: convert_query_source(source),
                range,
                count,
            }
        }
        IdbWireOp::Count { source, range } => {
            range.validate().map_err(|_| IdbWireError::Data)?;
            TxOp::Count {
                source: convert_query_source(source),
                range,
            }
        }
        IdbWireOp::ScanStoreRecords { store_id } => TxOp::ScanStoreRecords { store_id },
        IdbWireOp::OpenCursor {
            cursor_id,
            source,
            range,
            direction,
            key_only,
        } => {
            range.validate().map_err(|_| IdbWireError::Data)?;
            TxOp::OpenCursor {
                cursor_id: CursorId(cursor_id),
                source: convert_query_source(source),
                range,
                direction,
                key_only,
            }
        }
        IdbWireOp::CursorAdvance { cursor_id, count } => TxOp::CursorAdvance {
            cursor_id: CursorId(cursor_id),
            count,
        },
        IdbWireOp::CursorContinue {
            cursor_id,
            key,
            primary_key,
        } => {
            if let Some(ref k) = key {
                if k.as_bytes().len() > MAX_IPC_PAYLOAD_BYTES {
                    return Err(IdbWireError::PayloadTooLarge);
                }
                k.validate().map_err(|_| IdbWireError::Data)?;
            }
            if let Some(ref pk) = primary_key {
                if pk.as_bytes().len() > MAX_IPC_PAYLOAD_BYTES {
                    return Err(IdbWireError::PayloadTooLarge);
                }
                pk.validate().map_err(|_| IdbWireError::Data)?;
            }
            TxOp::CursorContinue {
                cursor_id: CursorId(cursor_id),
                key,
                primary_key,
            }
        }
        IdbWireOp::CursorUpdate {
            cursor_id,
            value,
            index_keys,
        } => {
            let mut total_bytes = value.len();
            if total_bytes > MAX_IPC_PAYLOAD_BYTES {
                return Err(IdbWireError::PayloadTooLarge);
            }
            let converted = validate_resolved_index_keys(index_keys, &mut total_bytes)?;
            TxOp::CursorUpdate {
                cursor_id: CursorId(cursor_id),
                value: Vec::from(value),
                blobs: Vec::new(),
                index_keys: converted,
            }
        }
        IdbWireOp::CursorDelete { cursor_id } => TxOp::CursorDelete {
            cursor_id: CursorId(cursor_id),
        },
    })
}

fn to_wire_op_result(result: TxOpResult) -> Option<IdbWireOpResult> {
    Some(match result {
        TxOpResult::Unit | TxOpResult::ObjectStoreCreated(_) | TxOpResult::IndexCreated(_) => {
            IdbWireOpResult::Unit
        }
        TxOpResult::Key(key) => IdbWireOpResult::Key(key),
        TxOpResult::OptionalValue(value) => {
            IdbWireOpResult::OptionalValue(value.map(|entry| BigBuffer::from(entry.value)))
        }
        TxOpResult::OptionalRecord(record) => {
            IdbWireOpResult::OptionalRecord(record.map(|r| IdbWireRecord {
                key: r.key,
                value: BigBuffer::from(r.value),
            }))
        }
        TxOpResult::OptionalKey(key) => IdbWireOpResult::OptionalKey(key),
        TxOpResult::Values(values) => IdbWireOpResult::Values(
            values
                .into_iter()
                .map(|entry| BigBuffer::from(entry.value))
                .collect(),
        ),
        TxOpResult::Records(records) => IdbWireOpResult::Records(
            records
                .into_iter()
                .map(|r| IdbWireRecord {
                    key: r.key,
                    value: BigBuffer::from(r.value),
                })
                .collect(),
        ),
        TxOpResult::Keys(keys) => IdbWireOpResult::Keys(keys),
        TxOpResult::Count(count) => IdbWireOpResult::Count(count),
        TxOpResult::Cursor(entry) => IdbWireOpResult::Cursor(entry.map(|c| IdbWireCursorEntry {
            key: c.key,
            primary_key: c.primary_key,
            value: c.value.map(BigBuffer::from),
        })),
    })
}
